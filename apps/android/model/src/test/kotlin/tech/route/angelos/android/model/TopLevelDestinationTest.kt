package tech.route.angelos.android.model

import tech.route.angelos.android.model.AppDestination.Bots
import tech.route.angelos.android.model.AppDestination.Capabilities
import tech.route.angelos.android.model.AppDestination.Chats
import tech.route.angelos.android.model.AppDestination.CommandCenter
import tech.route.angelos.android.model.AppDestination.Settings
import org.junit.Assert.assertEquals
import org.junit.Test

class TopLevelDestinationTest {
    @Test
    fun theBarHasTwoTabsAndTheAppOpensOnChats() {
        assertEquals(
            listOf(TopLevelDestination.Chats, TopLevelDestination.Settings),
            TopLevelDestination.entries,
        )
        assertEquals(TopLevelDestination.Chats, TopLevelDestination.start)
        assertEquals(listOf(Chats, Settings), TopLevelDestination.entries.map { it.destination })
    }

    @Test
    fun backFromAnyTabReturnsToChatsFirst() {
        assertEquals(listOf(Chats), AppDestination.backStackTo(Chats))
        assertEquals(listOf(Chats, Bots), AppDestination.backStackTo(Bots))
        assertEquals(listOf(Chats, Settings), AppDestination.backStackTo(Settings))
        for (tab in TopLevelDestination.entries) {
            assertEquals(AppDestination.backStackTo(tab.destination), AppDestination.backStackTo(tab))
        }
    }

    /** Capabilities and Command Center open from Settings ▸ Tools: Back returns to Settings, whose tab stays selected. */
    @Test
    fun capabilitiesAndCommandCenterSitUnderSettings() {
        assertEquals(listOf(Capabilities, CommandCenter), AppDestination.underSettings)
        for (screen in AppDestination.underSettings) {
            assertEquals(listOf(Chats, Settings, screen), AppDestination.backStackTo(screen))
            assertEquals(TopLevelDestination.Settings, screen.tab)
            assertEquals(Settings, screen.parent)
        }
        assertEquals(TopLevelDestination.Chats, Bots.tab)
        assertEquals(TopLevelDestination.Chats, Chats.tab)
    }

    /** A stack saved before the bar shrank (enum names) restores without a crash, in the new shape. */
    @Test
    fun anOldSavedBackStackRestoresUnderSettings() {
        assertEquals(listOf(Chats, Settings, CommandCenter), AppDestination.restoreBackStack(listOf("Chats", "CommandCenter")))
        assertEquals(listOf(Chats, Settings, Capabilities), AppDestination.restoreBackStack(listOf("Chats", "Capabilities")))
        assertEquals(listOf(Chats, Settings), AppDestination.restoreBackStack(listOf("Chats", "Settings")))
        assertEquals(listOf(Chats, Bots), AppDestination.restoreBackStack(listOf("Chats", "Bots")))
        // Names this build does not know are skipped; nothing usable falls back to the start.
        assertEquals(listOf(Chats, Bots), AppDestination.restoreBackStack(listOf("Chats", "Bots", "StarMap")))
        assertEquals(listOf(Chats), AppDestination.restoreBackStack(listOf("Gone")))
        assertEquals(listOf(Chats), AppDestination.restoreBackStack(emptyList()))
        // Every stack this build saves comes back as it was.
        for (destination in AppDestination.entries) {
            val stack = AppDestination.backStackTo(destination)
            assertEquals(stack, AppDestination.restoreBackStack(stack.map { it.name }))
        }
    }
}
