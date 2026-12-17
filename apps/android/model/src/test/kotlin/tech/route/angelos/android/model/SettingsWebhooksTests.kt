package tech.route.angelos.android.model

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

/** Settings ▸ Webhooks: the Webhooks case of `Batch8MessagingWebhooksTests.swift`, and its scope guards. */
class SettingsWebhooksTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val default = ProfileScope("g1", "default")
    private val work = ProfileScope("g1", "work")

    @Test
    fun webhooksTurnOnCreateShowTheSecretOnceToggleAndDeleteAfterAConfirmation() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val webhooks = settings.webhooks
        settings.openPane(SettingsPaneId.Webhooks)
        assertEquals(SettingsPage.Webhooks, settings.shell.value.page)
        settings.selectScope(default)

        webhooks.load()
        assertEquals(false, webhooks.state.value.webhooks?.value?.enabled)
        assertEquals(listOf("webhooksList g1 default"), fake.calls("webhooksList"))
        webhooks.load()
        assertEquals("loaded once; only a forced read asks again", 1, fake.calls("webhooksList").size)

        assertTrue(webhooks.enable())
        assertEquals(true, webhooks.state.value.webhooks?.value?.enabled)
        assertTrue(webhooks.state.value.notice!!.contains("Restart the gateway manually"))

        // The core's check: a prompt, unless it delivers without the agent. Nothing is sent before.
        webhooks.presentCreateForm()
        assertEquals("log", webhooks.state.value.createDraft.deliver)
        webhooks.updateDraft { it.copy(name = "github-ci", prompt = "") }
        assertFalse(webhooks.create())
        assertNotNull(webhooks.state.value.error)
        assertTrue(fake.calls("webhookCreate").isEmpty())
        assertTrue(webhooks.state.value.isCreateFormPresented)

        webhooks.updateDraft { it.copy(eventsText = "push, pull_request", prompt = "Summarise {{payload.ref}}") }
        assertTrue(webhooks.create())
        assertFalse(webhooks.state.value.isCreateFormPresented)
        assertEquals(listOf("webhookCreate g1 default github-ci deliver=log events=push,pull_request"), fake.calls("webhookCreate"))
        assertEquals(listOf("github-ci"), webhooks.state.value.webhooks?.value?.subscriptions?.map { it.name })

        // The signing secret shows once, never prints, and goes when the pane is left.
        val created = webhooks.state.value.createdSecret!!
        assertEquals("whsec_one_time_secret_777", created.secret)
        assertFalse(created.toString().contains("whsec"))
        assertFalse(webhooks.state.value.toString().contains("whsec"))
        assertTrue(fake.calls.none { it.contains("whsec") })
        settings.openPane(SettingsPaneId.Vault)
        assertNull(webhooks.state.value.createdSecret)

        settings.openPane(SettingsPaneId.Webhooks)
        assertTrue(webhooks.setEnabled("github-ci", false))
        assertEquals(false, webhooks.state.value.webhooks?.value?.subscriptions?.single()?.enabled)
        assertEquals("Disabled webhook \"github-ci\".", webhooks.state.value.notice)

        // Delete asks first; cancelling deletes nothing.
        settings.openDetail("github-ci")
        webhooks.requestDelete("github-ci")
        assertEquals("github-ci", webhooks.state.value.pendingDeleteName)
        assertTrue(fake.calls("webhookDelete").isEmpty())
        webhooks.cancelDelete()
        assertNull(webhooks.state.value.pendingDeleteName)
        assertTrue(fake.calls("webhookDelete").isEmpty())
        webhooks.requestDelete("github-ci")
        webhooks.cancelDelete() // the dialog clears the target as it closes
        assertTrue(webhooks.confirmDelete("github-ci"))
        assertEquals(listOf("webhookDelete g1 default github-ci"), fake.calls("webhookDelete"))
        assertEquals(emptyList<String>(), webhooks.state.value.webhooks?.value?.subscriptions?.map { it.name })
        assertNull("the deleted route's detail closes", settings.shell.value.detail)
    }

    @Test
    fun aRouteFlaggedDeliverOnlyNeedsNoPromptAndAHotReloadNeedsNoRestart() = settingsPagesWithModel(
        directory,
        configure = { it.webhookNeedsRestart = false },
    ) { fake, model ->
        val settings = model.settings
        val webhooks = settings.webhooks
        settings.selectScope(default)
        webhooks.load()
        webhooks.enable()
        assertEquals("Webhooks enabled.", webhooks.state.value.notice)

        webhooks.presentCreateForm()
        webhooks.updateDraft { it.copy(name = " relay ", deliver = " telegram ", deliverOnly = true, skillsText = "a, b") }
        assertNull(webhooks.state.value.createDraft.validationError)
        assertTrue(webhooks.create())
        val route = fake.webhookRoutes["g1/default"]!!.single()
        assertEquals("relay", route.name)
        assertEquals("telegram", route.deliver)
        assertEquals(listOf("a", "b"), route.skills)
    }

    @Test
    fun aFailedReadShowsItsErrorAndAFailedWriteKeepsTheList() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val webhooks = settings.webhooks
        settings.selectScope(default)
        fake.fail["webhooksList"] = HermesException.Unavailable("webhooks route not found")
        webhooks.load()
        assertTrue(webhooks.state.value.webhooks is LoadState.Failed)
        assertTrue(webhooks.state.value.error!!.contains("webhooks route not found"))

        fake.fail.clear()
        fake.webhooksEnabled["g1/default"] = true
        fake.webhookRoutes["g1/default"] = mutableListOf(SettingsPagesFakeGateway.route("ci"))
        webhooks.load()
        assertEquals(listOf("ci"), webhooks.state.value.webhooks?.value?.subscriptions?.map { it.name })
        assertNull(webhooks.state.value.error)

        fake.fail["webhookSetEnabled"] = HermesException.Unavailable("refused")
        assertFalse(webhooks.setEnabled("ci", false))
        assertTrue(webhooks.state.value.error!!.contains("refused"))
        assertFalse(webhooks.state.value.busy)
        assertEquals(true, webhooks.state.value.webhooks?.value?.subscriptions?.single()?.enabled)
    }

    /** A write on the scope left behind never lands on, nor ends the busy state of, the new scope. */
    @Test
    fun aScopeSwitchDropsTheListTheSecretAndALateAnswer() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val webhooks = settings.webhooks
        fake.webhooksEnabled["g1/default"] = true
        fake.webhooksEnabled["g1/work"] = true
        fake.webhookRoutes["g1/work"] = mutableListOf(SettingsPagesFakeGateway.route("work-hook"))
        settings.selectScope(default)
        webhooks.load()
        webhooks.presentCreateForm()
        webhooks.updateDraft { it.copy(name = "late", prompt = "p") }

        val gate = CompletableDeferred<Unit>()
        fake.writeGates.add(gate)
        val write = webhooks.launchCreate()
        settingsEventually("create in flight") { fake.calls("webhookCreate").size == 1 }
        assertTrue(webhooks.state.value.busy)

        settings.selectScope(work)
        assertFalse("the switch starts the new scope's state afresh", webhooks.state.value.busy)
        webhooks.load()
        assertEquals(listOf("work-hook"), webhooks.state.value.webhooks?.value?.subscriptions?.map { it.name })

        gate.complete(Unit)
        write.join()
        assertNull("default's secret is not shown on work", webhooks.state.value.createdSecret)
        assertNull(webhooks.state.value.notice)
        assertEquals(listOf("work-hook"), webhooks.state.value.webhooks?.value?.subscriptions?.map { it.name })
        assertEquals("only work was read after the switch", 1, fake.calls("webhooksList g1 work").size)

        // A scope no longer connected takes no write.
        settings.selectScope(ProfileScope("g1", "ghost"))
        assertFalse(webhooks.confirmDelete("work-hook"))
        assertEquals(SettingsController.WRITE_SCOPE_LOST, webhooks.state.value.error)
        assertTrue(fake.calls("webhookDelete").isEmpty())
    }

    /** Back closes an open item before the page, and leaving the page or the scope drops it. */
    @Test
    fun backClosesTheOpenRouteBeforeThePage() = settingsPagesWithModel(directory) { _, model ->
        val settings = model.settings
        settings.openPage(SettingsPage.Webhooks)
        settings.openDetail("ci")
        assertEquals("ci", settings.shell.value.detail)
        assertTrue(settings.back())
        assertNull(settings.shell.value.detail)
        assertTrue(settings.shell.value.pageOpen)
        assertTrue(settings.back())
        assertFalse(settings.shell.value.pageOpen)
        assertFalse(settings.back())

        settings.openPage(SettingsPage.Webhooks)
        settings.openDetail("ci")
        settings.selectScope(work)
        assertNull(settings.shell.value.detail)
        settings.openDetail("ci")
        settings.openPage(SettingsPage.Vault)
        assertNull(settings.shell.value.detail)
    }
}
