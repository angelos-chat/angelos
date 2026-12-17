package tech.route.angelos.android.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch9OpsImportTests.swift`: Command Center (status, logs, analytics, system stats;
 * the curator is Settings ▸ Memory & curator on Android) and Session Import (`session.foreign.*`).
 *
 * On Android the Command Center is a destination, not a sheet, so where the Swift suite checks
 * `hasOpenSheet` around it, this port checks `shown`; Session Import is still an overlay, and its
 * test checks that it counts as an open sheet.
 */
class Batch9OpsImportTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun commandCenterLoadsAllConnectorTabsAndExcludesDroppedHostOps() {
        opsWithModel(directory) { _, _, _, model ->
            val cc = model.commandCenter
            cc.showCommandCenter()
            assertTrue(cc.commandCenter.value.shown)
            assertFalse(model.chat.hasOpenSheet)

            eventually("status loaded") { cc.commandCenter.value.status?.value != null }
            assertEquals("1.9.0", cc.commandCenter.value.status?.value?.version)
            assertFalse(CommandCenterState.droppedCapabilities.isEmpty())

            cc.setLogLevel("ERROR")
            cc.setLogSearch("timeout")
            cc.selectCommandCenterTab(CommandCenterTab.Logs)
            eventually("logs loaded") { cc.commandCenter.value.logs?.value != null }
            assertEquals(listOf("ERROR upstream timeout"), cc.commandCenter.value.logs?.value?.lines)
            assertEquals(true, cc.commandCenter.value.logs?.value?.exists)

            cc.setLogFile("missing")
            cc.setLogLevel("ALL")
            cc.setLogSearch("")
            cc.refreshCommandCenterLogs()
            assertEquals(emptyList<String>(), cc.commandCenter.value.logs?.value?.lines)
            assertEquals(false, cc.commandCenter.value.logs?.value?.exists)

            cc.selectCommandCenterTab(CommandCenterTab.Usage)
            eventually("analytics loaded") { cc.commandCenter.value.analytics?.value != null }
            assertEquals(4uL, cc.commandCenter.value.analytics?.value?.totals?.totalSessions)

            cc.loadCommandCenterAnalytics(90u, force = true)
            assertEquals(90u, cc.commandCenter.value.analytics?.value?.periodDays)

            cc.selectCommandCenterTab(CommandCenterTab.System)
            eventually("system stats loaded") { cc.commandCenter.value.systemStats?.value != null }
            assertEquals("hermes-box", cc.commandCenter.value.systemStats?.value?.hostname)

            // The curator moved to Settings ▸ Memory & curator (SettingsCuratorTests).
            assertEquals(
                listOf(CommandCenterTab.Overview, CommandCenterTab.Logs, CommandCenterTab.Usage, CommandCenterTab.System),
                CommandCenterTab.entries,
            )

            cc.closeCommandCenter()
            assertFalse(cc.commandCenter.value.shown)
            assertFalse(model.chat.hasOpenSheet)
        }
    }

    @Test
    fun sessionImportFiltersPreviewsImportsAndOpensSession() {
        opsWithModel(directory) { _, _, fake, model ->
            val cc = model.commandCenter
            cc.showSessionImport()
            assertTrue(cc.sessionImport.value.shown)
            assertTrue(model.chat.hasOpenSheet)

            eventually("foreign sessions loaded") { cc.sessionImport.value.rows.size == 2 }
            assertEquals("hermes-box", cc.sessionImport.value.host)

            cc.setSessionImportSource(ForeignSessionSourceFilter.Claude)
            eventually("filtered to claude") {
                cc.sessionImport.value.rows.size == 1 && cc.sessionImport.value.rows.first().source == "claude"
            }

            cc.selectForeignSession("claude:1")
            eventually("preview loaded") { cc.sessionImport.value.preview?.value != null }
            assertEquals(2, cc.sessionImport.value.preview?.value?.messages?.size)
            assertNull(cc.sessionImport.value.preview?.value?.alreadyImported)

            cc.importOrOpenSelectedForeignSession()
            assertFalse(cc.sessionImport.value.shown)
            assertFalse(model.chat.hasOpenSheet)
            assertEquals("imported-1", fake.importedIds["claude:1"])
            assertEquals(SessionRef("g1", "imported-1"), model.chat.selected.value?.ref)
            assertEquals("Imported “Debug build”.", model.chat.lastNotice.value)

            // Opening an already-imported row does not re-import; it opens the existing session directly.
            cc.showSessionImport()
            eventually("reopened rows") { cc.sessionImport.value.rows.size == 2 }
            cc.selectForeignSession("claude:1")
            eventually("preview shows alreadyImported") {
                cc.sessionImport.value.preview?.value?.alreadyImported == "imported-1"
            }
            val callsBefore = fake.calls("sessionForeignImport").size
            cc.importOrOpenSelectedForeignSession()
            assertEquals(callsBefore, fake.calls("sessionForeignImport").size)
            assertEquals(SessionRef("g1", "imported-1"), model.chat.selected.value?.ref)
        }
    }
}
