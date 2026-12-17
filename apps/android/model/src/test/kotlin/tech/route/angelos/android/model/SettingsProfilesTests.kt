package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** Settings ▸ Profiles: the cases of `Batch8ProfilesTests.swift` and its gateway-scope guards. */
class SettingsProfilesTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun aProfileOpensWithItsFilesAndItsEditsSave() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val profiles = settings.profiles
        settings.openPane(SettingsPaneId.Profiles)
        assertEquals(SettingsPage.Profiles, settings.shell.value.page)
        assertTrue(SettingsPage.Profiles.picksGatewayOnly)
        fake.souls["g1/work"] = "You are the work agent."
        profiles.load()
        assertEquals(listOf("default", "work"), profiles.state.value.profiles.map { it.name })
        assertEquals("default", profiles.state.value.selectedProfile?.name)

        profiles.select("work")
        val state = profiles.state.value
        assertEquals("You are the work agent.", state.soulDraft)
        assertEquals("hermes -p work", state.setupCommand)
        assertEquals("Work agent", state.descriptionDraft)
        assertTrue(state.unsavedEdits.isEmpty())

        profiles.updateDrafts { it.copy(descriptionDraft = "Does the work", soulDraft = "You work.") }
        assertEquals(listOf(ProfileEdit.Description, ProfileEdit.Soul), profiles.state.value.unsavedEdits)
        assertTrue(profiles.saveDescription())
        assertEquals("Does the work", profiles.state.value.selectedProfile?.description)
        assertEquals("a reload keeps the SOUL.md still being edited", "You work.", profiles.state.value.soulDraft)
        assertTrue(profiles.saveSoul())
        assertEquals("You work.", fake.souls["g1/work"])
        assertFalse(profiles.state.value.isSoulDirty)

        profiles.updateDrafts { it.copy(providerDraft = " openai ", modelDraft = "gpt-5") }
        assertTrue(profiles.saveModel())
        assertEquals(listOf("profileModelSet g1 work openai/gpt-5"), fake.calls("profileModelSet"))
        profiles.updateDrafts { it.copy(providerDraft = "", modelDraft = "") }
        assertTrue(profiles.saveModel())
        assertEquals("profileModelSet g1 work null/null", fake.calls("profileModelSet").last())

        // Hermes writes a description only over an existing one when asked to.
        assertFalse(profiles.autoDescribe(overwrite = false))
        assertEquals("Profile already has a description; enable overwrite to replace it.", profiles.state.value.error)
        assertTrue(profiles.autoDescribe(overwrite = true))
        assertEquals("Written by Hermes", profiles.state.value.descriptionDraft)

        assertTrue(profiles.export("work", " "))
        assertEquals("profileExport g1 work null", fake.calls("profileExport").single())
        assertEquals("/home/h/work.tar.gz", profiles.state.value.lastExportArchive)
    }

    @Test
    fun createImportRenameAndDeleteAfterAConfirmation() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val profiles = settings.profiles
        profiles.load()

        assertEquals(ProfileCreateDraft.NameProblem.Empty, ProfileCreateDraft().nameProblem)
        assertEquals(ProfileCreateDraft.NameProblem.Taken, ProfileCreateDraft(name = "default").nameProblem)
        assertEquals(ProfileCreateDraft.NameProblem.Invalid, ProfileCreateDraft(name = "Bad Name").nameProblem)
        assertFalse(profiles.create(ProfileCreateDraft(name = "Bad Name")))
        assertTrue(fake.calls("profileCreateRest").isEmpty())
        assertTrue(profiles.create(ProfileCreateDraft(name = " research ", cloneFrom = "work", soul = "Reads.")))
        assertEquals(listOf("profileCreateRest g1 research clone=work config=true"), fake.calls("profileCreateRest"))
        assertEquals("research", profiles.state.value.selectedName)
        assertEquals("Reads.", profiles.state.value.soulDraft)

        assertTrue(profiles.import("/tmp/a.tar.gz", " "))
        assertEquals("profileImport g1 /tmp/a.tar.gz null", fake.calls("profileImport").single())
        assertEquals("imported", profiles.state.value.selectedName)

        // A custom profile is renamed; the default one only gets a shown name.
        settings.openDetail("research")
        assertTrue(profiles.rename("research", "scholar"))
        assertEquals("Renamed “research” to “scholar”.", profiles.state.value.notice)
        assertEquals("scholar", settings.shell.value.detail)
        assertTrue(profiles.state.value.profiles.any { it.name == "scholar" })
        assertTrue(profiles.rename("default", "Home"))
        assertEquals("Updated default display name to “Home”.", profiles.state.value.notice)
        assertTrue(profiles.state.value.profiles.any { it.name == "default" })

        // The default profile can't be deleted; another asks first.
        profiles.requestDelete(profiles.state.value.profiles.first { it.isDefault })
        assertEquals("Cannot delete the default profile.", profiles.state.value.error)
        assertNull(profiles.state.value.pendingDelete)
        val scholar = profiles.state.value.profiles.first { it.name == "scholar" }
        profiles.requestDelete(scholar)
        assertEquals(scholar, profiles.state.value.pendingDelete)
        assertTrue(fake.calls("deleteProfile").isEmpty())
        profiles.cancelDelete()
        assertTrue(profiles.confirmDelete(scholar))
        assertEquals(listOf("deleteProfile g1 scholar"), fake.calls("deleteProfile"))
        assertNull(settings.shell.value.detail)
        assertTrue(profiles.state.value.profiles.none { it.name == "scholar" })
    }

    @Test
    fun deletingTheScopedProfileMovesSettingsToTheDefault() = settingsPagesWithModel(directory) { _, model ->
        val settings = model.settings
        settings.selectScope(ProfileScope("g1", "work"))
        settings.profiles.load()
        assertTrue(settings.profiles.confirmDelete(settings.profiles.state.value.profiles.first { it.name == "work" }))
        assertEquals(ProfileScope("g1", "default"), settings.scope)
    }

    @Test
    fun anotherGatewayDropsTheListAnotherProfileKeepsIt() = settingsPagesWithModel(
        directory,
        gateways = listOf(settingsTestGateway("g1"), settingsTestGateway("g2", isActive = false)),
        profiles = mapOf("g1" to listOf("default", "work"), "g2" to listOf("default")),
    ) { fake, model ->
        val settings = model.settings
        val profiles = settings.profiles
        settings.selectScope(ProfileScope("g1", "default"))
        profiles.load()
        assertEquals(listOf("g1", "g2"), settings.gatewayOptions.map { it.first })

        settings.selectScope(ProfileScope("g1", "work"))
        assertEquals("the same gateway's list stays", 2, profiles.state.value.profiles.size)

        // Picking a gateway keeps the profile name where it exists there, else its first.
        settings.selectGateway("g2")
        assertEquals(ProfileScope("g2", "default"), settings.scope)
        assertNull(profiles.state.value.list)
        profiles.load()
        assertEquals(listOf("profilesListRest g1", "profilesListRest g2"), fake.calls("profilesListRest"))

        // A write left behind on g1 never lands on g2.
        settings.selectGateway("g1")
        assertEquals(ProfileScope("g1", "default"), settings.scope)
        profiles.load()
        profiles.select("work")
        val gate = CompletableDeferred<Unit>()
        fake.writeGates.add(gate)
        val write = settings.launch { profiles.saveDescription() }
        settingsEventually("save in flight") { fake.calls("profileDescriptionSet").size == 1 }
        settings.selectGateway("g2")
        assertFalse(profiles.state.value.saving)
        gate.complete(Unit)
        write.join()
        assertNull(profiles.state.value.notice)
        assertNull(profiles.state.value.list)
    }

    @Test
    fun aFailedReadShowsItsErrorAndAFailedWriteEndsItsBusyState() = settingsPagesWithModel(directory) { fake, model ->
        val profiles = model.settings.profiles
        fake.fail["profilesListRest"] = HermesException.Unavailable("profiles route missing")
        profiles.load()
        assertEquals("profiles route missing", profiles.state.value.list?.error)
        fake.fail.clear()
        profiles.load()
        fake.fail["profileSoulSet"] = HermesException.Unavailable("disk full")
        profiles.updateDrafts { it.copy(soulDraft = "x") }
        assertFalse(profiles.saveSoul())
        assertEquals("disk full", profiles.state.value.error)
        assertFalse(profiles.state.value.soulSaving)
        assertTrue(profiles.state.value.isSoulDirty)
    }
}
