package tech.route.angelos.android.model

import tech.route.angelos.android.core.CronJobAction
import tech.route.angelos.android.core.HermesException
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** Settings ▸ Scheduled jobs: the cases of `Batch8CronManageTests.swift` and its scope guards. */
class SettingsCronTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun createEditOnlyWhatChangedPauseAndDeleteAfterAConfirmation() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val cron = settings.cron
        settings.openPane(SettingsPaneId.Cron)
        assertEquals(SettingsPage.ScheduledJobs, settings.shell.value.page)
        settings.selectScope(ProfileScope("g1", "default"))
        cron.load()
        assertEquals(emptyList<String>(), cron.state.value.allJobs.map { it.id })
        assertEquals(listOf("local", "telegram"), cron.state.value.targets.map { it.id })
        assertEquals(listOf("daily-digest"), cron.state.value.blueprints.map { it.key })

        // The core's check runs first: nothing is sent without a prompt or a script.
        assertNotNull(CronJobDraft(prompt = "").validationError)
        assertFalse(cron.create(CronJobDraft(prompt = "")))
        assertTrue(fake.calls("cronJobCreate").isEmpty())
        assertTrue(cron.create(CronJobDraft(name = "Morning", prompt = "Summarise the news")))
        val job = cron.state.value.allJobs.single()
        assertEquals("Created cron job “Morning”.", cron.state.value.notice)
        assertTrue("the sidebar's Scheduled section is read again", fake.calls("cronJobs").isNotEmpty())

        // An edit sends only what changed: here the name and a cleared model.
        val draft = CronJobDraft.from(job).copy(name = "Mornings", model = "")
        assertTrue(cron.update(job, draft))
        val patch = fake.cronPatches.single()
        assertEquals("Mornings", patch.name)
        assertNull(patch.prompt)
        assertNull(patch.schedule)
        assertNull(patch.deliver)
        assertTrue(patch.clearModel)
        assertNull(patch.script)
        assertFalse(patch.clearScript)
        assertNull(patch.enabled)

        cron.perform(cron.state.value.allJobs.single(), CronJobAction.PAUSE)
        assertEquals(false, cron.state.value.allJobs.single().enabled)
        assertEquals("Paused “Mornings”.", cron.state.value.notice)

        // Delete (as an action too) asks first; cancelling sends nothing.
        settings.openDetail(job.id)
        cron.perform(cron.state.value.allJobs.single(), CronJobAction.DELETE)
        assertEquals(job.id, cron.state.value.pendingDelete?.id)
        cron.cancelDelete()
        assertTrue(fake.calls("cronJobAction").none { it.endsWith("DELETE") })
        cron.confirmDelete(cron.state.value.allJobs.single())
        assertEquals("cronJobAction g1 default ${job.id} DELETE", fake.calls("cronJobAction").last())
        assertTrue(cron.state.value.allJobs.isEmpty())
        assertNull(settings.shell.value.detail)
    }

    @Test
    fun runNowIsLiveUntilItAnswersAndStopSettlesOnceTheRunLeaves() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val cron = settings.cron
        fake.cronJobsOf("g1") += SettingsPagesFakeGateway.cronJob("j9", "Digest", "default")
        cron.load()
        assertFalse(cron.state.value.pollsLiveRuns)

        val gate = CompletableDeferred<Unit>()
        fake.runNowGate = gate
        val job = cron.state.value.allJobs.single()
        val run = cron.launchPerform(job, CronJobAction.RUN_NOW)
        settingsEventually("run under way") { fake.calls("cronJobAction").isNotEmpty() }
        assertTrue(cron.state.value.runIsLive(job))
        assertTrue(cron.state.value.pollsLiveRuns)

        // While it runs, the list read shows its live execution; Stop holds until it leaves.
        cron.poll()
        assertTrue(cron.state.value.allJobs.single().liveExecution != null)
        cron.cancelRun(job)
        assertTrue(job.id in cron.state.value.stoppingJobIds)
        assertEquals("Stop requested for “Digest”.", cron.state.value.notice)
        gate.complete(Unit)
        run.join()
        cron.poll()
        assertTrue(cron.state.value.stoppingJobIds.isEmpty())
        assertFalse(cron.state.value.pollsLiveRuns)
        assertEquals("Triggered “Digest”.", cron.state.value.notice)

        // Following live runs ends at once when nothing runs.
        val reads = fake.calls("cronManageJobs").size
        cron.followLiveRuns(intervalMs = 10)
        assertEquals(reads, fake.calls("cronManageJobs").size)

        cron.loadRuns(job.id)
        assertEquals(listOf("r1"), cron.state.value.runsByJob[job.id]?.value?.map { it.id })
    }

    @Test
    fun blueprintsNeedTheirRequiredFieldsAndAFieldErrorShowsInline() = settingsPagesWithModel(directory) { fake, model ->
        val cron = model.settings.cron
        cron.load()
        val blueprint = cron.state.value.blueprints.single()
        val initial = CronBlueprints.initial(blueprint.fields)
        assertEquals("9", initial["hour"])
        assertEquals(listOf("Topic"), CronBlueprints.missing(blueprint.fields, initial))

        fake.fail["cronBlueprintInstantiate"] = HermesException.Rpc(422L, "topic: field required")
        assertFalse(cron.instantiate(blueprint, initial + ("topic" to "AI")))
        assertNotNull(cron.state.value.blueprintError)
        assertFalse(cron.state.value.saving)

        fake.fail.clear()
        assertTrue(cron.instantiate(blueprint, initial + ("topic" to "AI")))
        assertNull(cron.state.value.blueprintError)
        assertEquals("cronBlueprintInstantiate g1 default daily-digest topic=AI,hour=9", fake.calls("cronBlueprintInstantiate").last())
        assertEquals("Created cron job “Daily digest” from blueprint.", cron.state.value.notice)
    }

    @Test
    fun everyProfilesJobsOrTheScopesAndALateAnswerNeverLands() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val cron = settings.cron
        fake.cronJobsOf("g1") += SettingsPagesFakeGateway.cronJob("a", "Default job", "default")
        fake.cronJobsOf("g1") += SettingsPagesFakeGateway.cronJob("b", "Work job", "work")
        settings.selectScope(ProfileScope("g1", "default"))
        cron.load()
        assertEquals(listOf("a"), cron.state.value.allJobs.map { it.id })
        cron.setShowAllProfiles(true)
        assertEquals(listOf("a", "b"), cron.state.value.allJobs.map { it.id })
        assertEquals("cronManageJobs g1 all", fake.calls("cronManageJobs").last())

        // A job of another profile is acted on in its own profile.
        cron.perform(cron.state.value.allJobs.first { it.id == "b" }, CronJobAction.PAUSE)
        assertEquals("cronJobAction g1 work b PAUSE", fake.calls("cronJobAction").last())

        val gate = CompletableDeferred<Unit>()
        fake.writeGates.add(gate)
        val write = settings.launch { cron.create(CronJobDraft(prompt = "late")) }
        settingsEventually("create in flight") { fake.calls("cronJobCreate").size == 1 }
        settings.selectScope(ProfileScope("g1", "work"))
        assertFalse(cron.state.value.saving)
        assertTrue("the choice of every profile stays", cron.state.value.showAllProfiles)
        gate.complete(Unit)
        write.join()
        assertNull(cron.state.value.notice)
        assertNull(cron.state.value.jobs)

        settings.selectScope(ProfileScope("g1", "ghost"))
        assertFalse(cron.create(CronJobDraft(prompt = "x")))
        assertEquals(SettingsController.WRITE_SCOPE_LOST, cron.state.value.error)
    }
}
