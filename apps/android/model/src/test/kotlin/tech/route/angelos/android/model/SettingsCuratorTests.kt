package tech.route.angelos.android.model

import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Settings ▸ Memory & curator: the skill curator, once a Command Center tab, now reads and writes
 * the Settings scope's gateway profile, as every scoped pane does.
 */
class SettingsCuratorTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun theCuratorLoadsPausesAndRunsForTheSettingsScope() = opsWithModel(directory) { _, _, fake, model ->
        val settings = model.settings
        val curator = settings.curator
        settingsEventually("g1 profiles") { model.chat.profiles("g1").isNotEmpty() }
        settings.openPane(SettingsPaneId.Curator)
        assertEquals(SettingsPage.MemoryAndCurator, settings.shell.value.page)

        curator.load()
        assertEquals(ProfileScope("g1", "default"), settings.scope)
        assertEquals(false, curator.state.value.status?.value?.paused)
        assertEquals(listOf("curatorStatus g1"), fake.calls("curatorStatus"))

        // Loaded once; only a forced read asks again.
        curator.load()
        assertEquals(1, fake.calls("curatorStatus").size)
        curator.load(force = true)
        assertEquals(2, fake.calls("curatorStatus").size)

        curator.setPaused(true)
        assertEquals(true, curator.state.value.status?.value?.paused)
        assertEquals("Memory curator paused.", curator.state.value.notice)
        assertEquals(listOf("curatorSetPaused g1 true"), fake.calls("curatorSetPaused"))
        assertFalse(curator.state.value.busy)

        curator.run()
        assertTrue(curator.state.value.notice?.contains("Started curator run (PID 4242)") == true)
        assertEquals(listOf("curatorRun g1"), fake.calls("curatorRun"))
    }

    /**
     * A write still in flight on the scope left behind ends without touching the new scope's
     * state: its answer, its error and the end of its busy state belong to the old scope.
     */
    @Test
    fun aWriteLeftBehindByAScopeSwitchDoesNotEndTheNewScopesWrite() = opsWithModel(
        directory,
        configure = { it.sidebarProfiles = listOf("default", "work") },
    ) { _, _, fake, model ->
        val settings = model.settings
        val curator = settings.curator
        settingsEventually("g1 profiles") { model.chat.profiles("g1").size == 2 }
        settings.selectScope(ProfileScope("g1", "default"))
        curator.load()

        val left = CompletableDeferred<Unit>()
        val current = CompletableDeferred<Unit>()
        fake.curatorWriteGates.addAll(listOf(left, current))
        val leftWrite = curator.launchSetPaused(true)
        eventually("default's write in flight") { fake.calls("curatorSetPaused").size == 1 }
        assertTrue(curator.state.value.busy)

        settings.selectScope(ProfileScope("g1", "work"))
        assertFalse("the switch starts the new scope's state afresh", curator.state.value.busy)
        curator.load()
        val currentWrite = curator.launchRun()
        eventually("work's write in flight") { fake.calls("curatorRun").size == 1 }
        assertTrue(curator.state.value.busy)

        // default's write answers now: work's run is still under way and says so.
        left.complete(Unit)
        leftWrite.join()
        assertTrue("the old scope's write leaves the new one busy", curator.state.value.busy)
        assertNull("nor does its answer land here", curator.state.value.notice)
        assertEquals(false, curator.state.value.status?.value?.paused)

        current.complete(Unit)
        currentWrite.join()
        assertFalse(curator.state.value.busy)
        assertTrue(curator.state.value.notice?.startsWith("Started curator run") == true)
    }

    @Test
    fun aScopeSwitchDropsWhatTheCuratorShowedAndAWriteNeedsAConnectedScope() = opsWithModel(directory) { _, _, fake, model ->
        val settings = model.settings
        val curator = settings.curator
        settingsEventually("g1 profiles") { model.chat.profiles("g1").isNotEmpty() }
        curator.load()
        assertTrue(curator.state.value.status is LoadState.Loaded)

        settings.selectScope(ProfileScope("g1", "work"))
        assertNull("another profile's curator is not shown", curator.state.value.status)

        // "work" is not a connected profile: a write goes nowhere and says so.
        curator.setPaused(true)
        assertEquals(SettingsController.WRITE_SCOPE_LOST, curator.state.value.notice)
        assertTrue(fake.calls("curatorSetPaused").isEmpty())
    }
}
