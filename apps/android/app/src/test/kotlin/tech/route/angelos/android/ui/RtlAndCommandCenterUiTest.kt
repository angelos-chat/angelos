package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.CommandEntry
import tech.route.angelos.android.core.ForeignSessionImportOutcome
import tech.route.angelos.android.core.ForeignSessionPage
import tech.route.angelos.android.core.ForeignSessionPreview
import tech.route.angelos.android.core.ForeignSessionRow
import tech.route.angelos.android.core.ForeignTurn
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.GatewayPlatformStatus
import tech.route.angelos.android.core.GatewayStatusSummary
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.InMemoryPreferences
import tech.route.angelos.android.model.PaletteItem
import tech.route.angelos.android.model.SessionRef
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Right to left (ANDROID-PLAN A12 Accept: "Arabic mirrors the layout") and the Command Center
 * screen (Settings ▸ Tools) with its Session Import overlay, end to end over a fake gateway (Robolectric).
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class RtlAndCommandCenterUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun text(id: Int) = compose.activity.getString(id)

    private fun navItem(id: Int) = compose.onNode(hasText(text(id)) and hasClickAction())

    private fun waitForText(value: String) = compose.waitUntil(10_000) {
        compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty()
    }

    /** Chats is the first navigation item: on the start side, so left in LTR and right in RTL. */
    private fun chatsIsRightOfSettings(): Boolean {
        val chats = navItem(R.string.destination_chats).fetchSemanticsNode().boundsInRoot
        val settings = navItem(R.string.destination_settings).fetchSemanticsNode().boundsInRoot
        assertEquals("the bar's items share a row", chats.top, settings.top, 1f)
        return chats.left > settings.left
    }

    @Test
    @Config(qualifiers = "ar-w411dp-h891dp")
    fun anArabicDeviceShowsArabicStringsAndMirrorsTheShell() {
        // The Arabic resources resolve (values-ar), and the model takes Arabic as the app language.
        assertEquals("المحادثات", text(R.string.destination_chats))
        waitForText(text(R.string.destination_chats))
        val model = runBlocking { (compose.activity.application as HermesApplication).appModel.await() }
        assertEquals("ar", model.i18n.state.value.selectedLocale)
        assertTrue(model.i18n.state.value.isRTL)

        assertTrue("Chats should sit at the right edge in Arabic", chatsIsRightOfSettings())
        compose.onNodeWithText(text(R.string.empty_chats)).assertIsDisplayed()
    }

    @Test
    fun anEnglishDeviceLaysOutLeftToRight() {
        waitForText(text(R.string.destination_chats))
        assertEquals("Chats", text(R.string.destination_chats))
        assertFalse(chatsIsRightOfSettings())
    }

    @Test
    fun choosingArabicInTheAppMirrorsTheLayoutAtOnce() = withApp { _, model ->
        assertFalse(chatsIsRightOfSettings())
        compose.runOnUiThread { model.i18n.selectAppLocale("ar-EG") }
        compose.waitForIdle()
        assertTrue(model.i18n.state.value.isRTL)
        assertTrue(chatsIsRightOfSettings())

        compose.runOnUiThread { model.i18n.selectAppLocale("en") }
        compose.waitForIdle()
        assertFalse(chatsIsRightOfSettings())
    }

    @Test
    fun commandCenterShowsGatewayStatusAndImportsAnExternalSession() = withApp { gateway, model ->
        // Settings ▸ Status & usage opens the Command Center.
        navItem(R.string.destination_settings).performClick()
        compose.onNodeWithTag(settingsRowTag(SettingsPageId.STATUS_AND_USAGE)).performScrollTo().performClick()
        waitForText("1.9.0 (2026-11-12)")
        compose.onNodeWithText("Host Actions Omitted (Connector Policy)").assertIsDisplayed()
        compose.onNode(hasText("Telegram") and !hasTestTag("chat-tab-telegram")).assertIsDisplayed()

        compose.onNodeWithTag("command-center-tab-System").performClick()
        compose.waitForModel { gateway.calls("systemStats").isNotEmpty() }

        compose.onNodeWithTag("command-center-import").performClick()
        compose.onNodeWithTag("session-import").assertIsDisplayed()
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag("session-import-row-claude:1").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Reading from hermes-box · Importing into profile “default”").assertIsDisplayed()
        compose.onNodeWithTag("session-import-row-claude:1").performClick()
        waitForText("Running offline tests")
        compose.onNodeWithText("Import Session").performClick()

        // The imported session opens in Chats and the overlay and Command Center close.
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(listOf("sessionForeignImport claude:1"), gateway.calls("sessionForeignImport"))
        compose.runOnIdle {
            assertEquals(SessionRef("g1", "imported-1"), model.chat.selected.value?.ref)
            assertFalse(model.commandCenter.sessionImport.value.shown)
            assertFalse(model.commandCenter.commandCenter.value.shown)
        }
    }

    /**
     * The palette still opens Command Center, under Settings' Status & usage row: its screen polls
     * while it is up, Settings' tab is selected, and Back steps up to the main page, then Chats.
     */
    @Test
    fun thePaletteOpensCommandCenterUnderSettingsAndBackStepsUp() = withApp { gateway, model ->
        compose.runOnUiThread { model.palette.perform(PaletteItem.Action.OpenCommandCenter) }
        waitForText("1.9.0 (2026-11-12)")
        assertTrue(model.commandCenter.commandCenter.value.shown)
        assertTrue(gateway.calls("gatewayStatus").isNotEmpty())
        navItem(R.string.destination_settings).assertIsSelected()

        back()
        compose.onNodeWithTag(SETTINGS_MAIN_PAGE_TAG).assertIsDisplayed()
        compose.onNodeWithTag(settingsRowTag(SettingsPageId.STATUS_AND_USAGE)).performScrollTo().assertIsDisplayed()
        assertFalse("leaving the screen closes it", model.commandCenter.commandCenter.value.shown)
        compose.onNodeWithTag("destination-title").assertTextEquals(text(R.string.destination_settings))
        back()
        navItem(R.string.destination_chats).assertIsSelected()

        // Settings' tab opens the main page afresh.
        compose.runOnUiThread { model.palette.perform(PaletteItem.Action.OpenCommandCenter) }
        waitForText("1.9.0 (2026-11-12)")
        navItem(R.string.destination_settings).performClick()
        compose.onNodeWithTag(SETTINGS_MAIN_PAGE_TAG).assertIsDisplayed()
    }

    private fun back() {
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    private fun withApp(block: (OpsGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = OpsGateway(core)
                val model = AppModel(manager, gateway, preferences = InMemoryPreferences(), hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    waitForText(text(R.string.destination_chats))
                    compose.waitForModel { gateway.calls("sidebar").isNotEmpty() }
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    class OpsGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        private val callLog = CopyOnWriteArrayList<String>()
        private val imported = mutableMapOf<String, String>()

        fun calls(prefix: String): List<String> = callLog.filter { it == prefix || it.startsWith("$prefix ") }

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            callLog += "connect $gatewayId"
        }

        override suspend fun commandsCatalog(gatewayId: String, sessionId: String?, profile: String?): List<CommandEntry> =
            emptyList()

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            callLog += "sidebar $gatewayId"
            return listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot = SessionSnapshot(
            sessionId = sessionId, storedSessionId = sessionId, profile = profile ?: "default", running = false,
            revision = 1, executionGeneration = 1, messageCount = 0u, pending = emptyList(), messages = emptyList(),
            info = SessionInfoUpdate(
                model = null, provider = null, reasoningEffort = null, fast = null, serviceTier = null,
                approvalMode = null, yolo = null, running = null, title = "Debug build", cwd = null,
                profileName = profile ?: "default", contextLength = null,
            ),
        )

        override suspend fun gatewayStatus(gatewayId: String, profile: String?): GatewayStatusSummary {
            callLog += "gatewayStatus $gatewayId"
            return GatewayStatusSummary(
                version = "1.9.0", releaseDate = "2026-11-12", activeSessions = 2u, gatewayRunning = true,
                gatewayState = "running", gatewayPid = 4242u, gatewayExitReason = null, gatewayHealthUrl = null,
                gatewayHeartbeatStaleS = null, gatewayUpdatedAt = null, sharedProfileWarning = false,
                gatewaySharedWith = emptyList(),
                platforms = listOf(GatewayPlatformStatus("telegram", "connected", null, null, "2026-11-14T00:00:00Z")),
                hermesHome = "/srv/hermes", configPath = "/srv/hermes/config.yaml", configVersion = 12u, latestConfigVersion = 12u,
            )
        }

        override suspend fun systemStats(gatewayId: String, profile: String?): tech.route.angelos.android.core.GatewaySystemStats {
            callLog += "systemStats $gatewayId"
            throw tech.route.angelos.android.core.HermesException.Unavailable("No psutil")
        }

        override suspend fun sessionForeignList(
            gatewayId: String,
            profile: String?,
            source: String?,
            offset: UInt?,
            limit: UInt?,
        ): ForeignSessionPage {
            callLog += "sessionForeignList ${source ?: "all"}"
            val rows = listOf(
                ForeignSessionRow("claude:1", "claude", "Claude Code · repo-a", "Debug build", "/srv/repo-a", 1.0, 4u, "Check cargo"),
            )
            return ForeignSessionPage(rows.filter { source == null || it.source == source }, null, "hermes-box", 0u)
        }

        override suspend fun sessionForeignPreview(gatewayId: String, profile: String?, id: String): ForeignSessionPreview =
            ForeignSessionPreview(
                listOf(ForeignTurn("user", "Check cargo"), ForeignTurn("assistant", "Running offline tests")),
                2u, false, imported[id], "/srv/repo-a",
            )

        override suspend fun sessionForeignImport(gatewayId: String, profile: String?, id: String): ForeignSessionImportOutcome {
            callLog += "sessionForeignImport $id"
            val sid = imported.getOrPut(id) { "imported-${imported.size + 1}" }
            return ForeignSessionImportOutcome(sid, false)
        }
    }
}
