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

/** Settings ▸ Delegation: the delegation cases of `Batch8MemoryDelegationTests.swift`, and its scope guards. */
class SettingsDelegationTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val default = ProfileScope("g1", "default")
    private val work = ProfileScope("g1", "work")

    @Test
    fun backendPauseRoutesRenameKeepThePreviewAndDeleteAsksFirst() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val delegation = settings.delegation
        settings.openPane(SettingsPaneId.Delegation)
        assertEquals(SettingsPage.Delegation, settings.shell.value.page)
        settings.selectScope(default)
        delegation.load()
        assertEquals("builtin", delegation.state.value.routing?.value?.configured)
        assertEquals(false, delegation.state.value.liveStatus?.value?.paused)
        assertEquals(listOf("researcher"), delegation.state.value.profileRoutesDraft.map { it.name })

        assertTrue(delegation.selectBackend("crew"))
        assertEquals("crew", delegation.state.value.routing?.value?.configured)
        assertEquals("Delegation backend set to crew.", delegation.state.value.notice)
        assertTrue(delegation.setPaused(true))
        assertEquals(true, delegation.state.value.liveStatus?.value?.paused)

        // An invalid route fails the core's check before any request.
        val before = fake.calls.size
        delegation.beginCreateRoute()
        assertFalse(delegation.saveRouteDraft())
        assertNotNull(delegation.state.value.error)
        assertEquals(before, fake.calls.size)
        delegation.dismissRouteEditor()

        // Renaming keeps the key preview, the extra JSON and the default pointer.
        val existing = delegation.state.value.routing?.value?.modelOptions?.first()!!
        delegation.beginEditRoute(existing)
        delegation.updateRoute { it.copy(name = "turbo-worker") }
        assertTrue(delegation.saveRouteDraft())
        assertNull(delegation.state.value.editingRoute)
        val renamed = delegation.state.value.routing?.value!!
        assertEquals("turbo-worker", renamed.modelDefault)
        val turbo = renamed.modelOptions.single { it.name == "turbo-worker" }
        assertEquals("sk-••••99", turbo.apiKeyPreview)
        assertEquals("{\"plugin_flag\":true}", turbo.preservedExtraJson)
        assertEquals("fast-worker", fake.lastSavedRoutes.single().originalName)

        // A new route's key is write-only: it goes to the gateway, never back, never printed or logged.
        delegation.beginCreateRoute()
        delegation.updateRoute {
            it.copy(name = "deep-reasoner", description = "Deep reasoning", provider = "anthropic", model = "sonnet", newApiKey = "sk-brandnew-42")
        }
        assertFalse(delegation.state.value.toString().contains("brandnew"))
        assertTrue(delegation.saveRouteDraft())
        assertEquals("sk-brandnew-42", fake.lastSavedRoutes.single { it.name == "deep-reasoner" }.newApiKey)
        val added = delegation.state.value.routing?.value?.modelOptions?.single { it.name == "deep-reasoner" }!!
        assertEquals("sk-••••42", added.apiKeyPreview)
        assertNull(added.newApiKey)
        assertTrue(fake.calls.none { it.contains("brandnew") })

        // Default route, then delete after the confirmation.
        assertTrue(delegation.setDefaultRoute("deep-reasoner"))
        assertEquals("Default model route set to “deep-reasoner”.", delegation.state.value.notice)
        val saves = fake.calls("delegationSaveModelMap").size
        delegation.requestDeleteRoute("turbo-worker")
        assertEquals("turbo-worker", delegation.state.value.pendingDeleteModelRouteName)
        assertEquals("nothing is sent before the confirmation", saves, fake.calls("delegationSaveModelMap").size)
        delegation.cancelDeleteRoute()
        assertTrue(delegation.confirmDeleteRoute("turbo-worker"))
        assertEquals(listOf("deep-reasoner"), delegation.state.value.routing?.value?.modelOptions?.map { it.name })
        assertEquals("deep-reasoner", delegation.state.value.routing?.value?.modelDefault)
        assertTrue(delegation.confirmDeleteRoute("deep-reasoner"))
        assertNull("deleting the default clears it", delegation.state.value.routing?.value?.modelDefault)
    }

    @Test
    fun profileRoutesAreADraftUntilSaved() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val delegation = settings.delegation
        settings.selectScope(default)
        delegation.load()
        assertEquals(listOf("reviewer", "writer"), delegation.state.value.profilesToRoute)

        delegation.addProfileRoute(" reviewer ", " Code reviewer ")
        delegation.addProfileRoute("reviewer", "twice")
        assertEquals(listOf("researcher", "reviewer"), delegation.state.value.profileRoutesDraft.map { it.name })
        assertEquals(listOf("writer"), delegation.state.value.profilesToRoute)
        assertTrue(delegation.state.value.profileRoutesDirty)

        // Removal asks first, then leaves the draft (nothing is sent until Save).
        delegation.requestRemoveProfileRoute("researcher")
        assertEquals("researcher", delegation.state.value.pendingDeleteProfileRouteName)
        delegation.confirmRemoveProfileRoute("researcher")
        assertNull("the removed default goes too", delegation.state.value.profileDefaultDraft)
        delegation.setProfileDefault("reviewer")
        delegation.updateProfileRoute("reviewer", "Reviews code")
        assertTrue(fake.calls("delegationSaveProfileRoutes").isEmpty())

        // A reload keeps unsaved edits.
        delegation.load(force = true)
        assertEquals(listOf("reviewer"), delegation.state.value.profileRoutesDraft.map { it.name })

        assertTrue(delegation.saveProfileRoutes())
        assertEquals(listOf("delegationSaveProfileRoutes g1 default reviewer default=reviewer"), fake.calls("delegationSaveProfileRoutes"))
        assertFalse(delegation.state.value.profileRoutesDirty)
        assertEquals("Reviews code", delegation.state.value.routing?.value?.profileRoutes?.single()?.description)

        // Discard goes back to what was saved.
        delegation.addProfileRoute("writer", "")
        delegation.discardProfileRoutes()
        assertEquals(listOf("reviewer"), delegation.state.value.profileRoutesDraft.map { it.name })
        assertFalse(delegation.state.value.profileRoutesDirty)
    }

    @Test
    fun leavingThePaneOrClosingSettingsDropsTheEditorAndItsKey() = settingsPagesWithModel(directory) { _, model ->
        val settings = model.settings
        val delegation = settings.delegation
        settings.openPane(SettingsPaneId.Delegation)
        delegation.load()
        delegation.beginCreateRoute()
        delegation.updateRoute { it.copy(newApiKey = "sk-typed") }
        settings.openPane(SettingsPaneId.Webhooks)
        assertNull(delegation.state.value.editingRoute)

        settings.openPane(SettingsPaneId.Delegation)
        delegation.beginCreateRoute()
        delegation.updateRoute { it.copy(newApiKey = "sk-typed") }
        settings.handleClosed()
        assertNull(delegation.state.value.editingRoute)
    }

    @Test
    fun aFailedPartShowsItsErrorAndTheOtherStillLoads() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val delegation = settings.delegation
        settings.selectScope(default)
        fake.fail["delegationStatus"] = HermesException.Unavailable("status route missing")
        delegation.load()
        assertTrue(delegation.state.value.routing is LoadState.Loaded)
        assertEquals("status route missing", delegation.state.value.liveStatus?.error)

        fake.fail.clear()
        fake.fail["delegationSetBackend"] = HermesException.Unavailable("backend refused")
        assertFalse(delegation.selectBackend("crew"))
        assertEquals("backend refused", delegation.state.value.error)
        assertFalse(delegation.state.value.busy)
    }

    /** Answers that started on another scope never land, nor end the new scope's busy state. */
    @Test
    fun aScopeSwitchDropsInFlightReadsAndWrites() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val delegation = settings.delegation
        settings.selectScope(default)
        val gate = CompletableDeferred<Unit>()
        fake.delegationReadGate = gate
        val read = settings.launch { delegation.load(force = true) }
        settingsEventually("read in flight") { fake.calls("delegationRouting").size == 1 }
        settings.selectScope(work)
        gate.complete(Unit)
        read.join()
        assertNull("default's routing is not shown on work", delegation.state.value.routing)
        fake.delegationReadGate = null

        delegation.load()
        val writeGate = CompletableDeferred<Unit>()
        fake.writeGates.add(writeGate)
        val write = delegation.launchSelectBackend("crew")
        settingsEventually("write in flight") { fake.calls("delegationSetBackend").size == 1 }
        assertTrue(delegation.state.value.busy)
        settings.selectScope(default)
        assertFalse(delegation.state.value.busy)
        writeGate.complete(Unit)
        write.join()
        assertNull(delegation.state.value.notice)
        assertNull(delegation.state.value.routing)

        settings.selectScope(ProfileScope("g1", "ghost"))
        assertFalse(delegation.setPaused(true))
        assertEquals(SettingsController.WRITE_SCOPE_LOST, delegation.state.value.error)
        assertTrue(fake.calls("delegationSetPaused").isEmpty())
    }
}
