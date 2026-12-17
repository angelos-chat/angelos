package tech.route.angelos.android.ui

import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.KeyInjectionScope
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.test.withKeysDown
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.CommandEntry
import tech.route.angelos.android.core.CompressOutcome
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.SessionRef
import java.util.concurrent.CopyOnWriteArrayList
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The §4.6 hardware-keyboard shortcuts, the Ctrl+K palette and the Ctrl+Shift+K switcher, driven
 * with key events as a hardware keyboard sends them (Robolectric). `keysexposed-qwerty` is a
 * device with a hardware keyboard attached.
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp-keysexposed-qwerty")
class KeyboardShortcutsUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun everyShortcutRunsFromAHardwareKeyboard() = withApp { gateway, model ->
        // Nothing has focus yet on the Chats list: the shortcuts still arrive.
        ctrl(Key.K)
        compose.onNodeWithTag("command-palette").assertIsDisplayed()
        compose.onNodeWithText("Ctrl+K").assertIsDisplayed()
        compose.onNodeWithTag("command-palette-search").performKeyInput { pressKey(Key.Escape) }
        waitGone("command-palette")

        ctrl(Key.K, shift = true)
        compose.onNodeWithTag("gateway-switcher").assertIsDisplayed()
        compose.onNodeWithText("Ctrl+Shift+K").assertIsDisplayed()
        ctrl(Key.W)
        waitGone("gateway-switcher")

        val sidebarReads = gateway.calls("sidebar").size
        ctrl(Key.R)
        compose.waitForModel { gateway.calls("sidebar").size > sidebarReads }
        val connects = gateway.calls("connect").size
        ctrl(Key.R, shift = true)
        compose.waitForModel { gateway.calls("connect").size > connects }

        ctrl(Key.N)
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(model.chat.selected.value?.isLocalDraft == true)
        assertTrue(gateway.calls("createSession").isEmpty())

        // Enter sends; Shift+Enter starts a new line.
        val composer = compose.onNodeWithTag("chat-composer")
        composer.performClick()
        composer.performTextInput("first line")
        composer.performKeyInput { withKeyDown(Key.ShiftLeft) { pressKey(Key.Enter) } }
        compose.waitForIdle()
        assertEquals("first line\n", model.chat.selected.value?.draft?.value)
        composer.performTextInput("second")
        composer.performKeyInput { pressKey(Key.Enter) }
        compose.waitForModel { gateway.submitted.isNotEmpty() }
        assertEquals(listOf("createSession g1"), gateway.calls("createSession"))
        assertEquals(listOf("first line\nsecond"), gateway.submitted.toList())

        // Shortcuts reach the app while the composer has focus, without typing into it.
        ctrl(Key.I, alt = true, on = composer)
        compose.waitForModel { model.chat.rail.railPreferences.value.inspectorVisible }
        ctrl(Key.I, alt = true, on = composer)
        compose.waitUntil(5_000) { !model.chat.rail.railPreferences.value.inspectorVisible }

        gateway.emit(SessionRef("g1", "new"), SessionEvent.MessageStart("turn"))
        compose.waitForModel { model.chat.selected.value?.marks?.value?.isRunning == true }
        ctrl(Key.Period, on = composer)
        compose.waitForModel { gateway.calls("interrupt").isNotEmpty() }

        ctrl(Key.Backslash, on = composer)
        compose.waitForModel { model.chat.lastNotice.value == "Split view isn't available in this app yet." }
        assertEquals("", model.chat.selected.value?.draft?.value)

        ctrl(Key.W, on = composer)
        compose.waitForModel { model.chat.selected.value == null }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isEmpty() }

        // The focused composer has gone with its chat: the root takes focus back, so keys still arrive.
        ctrl(Key.K)
        compose.onNodeWithTag("command-palette").assertIsDisplayed()
        ctrl(Key.Comma)
        waitGone("command-palette")
        val settings = hasText(compose.activity.getString(R.string.destination_settings)) and hasClickAction()
        compose.waitUntil(5_000) { compose.onAllNodes(settings and isSelected()).fetchSemanticsNodes().isNotEmpty() }
    }

    @Test
    fun thePaletteFiltersMovesAndRunsWithTheKeyboard() = withApp { gateway, model ->
        ctrl(Key.K)
        val search = compose.onNodeWithTag("command-palette-search")
        search.performTextInput("s1 default")
        compose.onNodeWithText("Home · default").assertIsDisplayed()
        search.performKeyInput { pressKey(Key.Enter) }
        compose.waitForModel { model.chat.selected.value?.ref == SessionRef("g1", "s1") }
        waitGone("command-palette")

        // ↓ moves the highlight; Enter runs the highlighted row, not the first.
        ctrl(Key.K)
        compose.onNodeWithTag("command-palette-search").performTextInput("session")
        compose.onNodeWithTag("command-palette-search").performKeyInput {
            pressKey(Key.DirectionDown)
            pressKey(Key.DirectionDown)
            pressKey(Key.DirectionUp)
            pressKey(Key.DirectionDown)
            pressKey(Key.Enter)
        }
        // "New Session", "Rename Session…", "Branch Session": the third row is Branch.
        compose.waitForModel { gateway.calls("branchSession").isNotEmpty() }
        assertTrue(gateway.calls("createSession").isEmpty())
    }

    @Test
    fun enterDoesNotConfirmADestructivePaletteActionButConfirmsCompress() = withApp { gateway, model ->
        model.chat.openSession("g1", "s1", "default", "S1")
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }

        ctrl(Key.K)
        compose.onNodeWithTag("command-palette-search").performTextInput("delete session")
        compose.onNodeWithTag("command-palette-search").performKeyInput { pressKey(Key.Enter) }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("confirm-action-dialog").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Delete “S1”?").assertIsDisplayed()
        compose.onNodeWithText("Delete").performKeyInput { pressKey(Key.Enter) }
        compose.waitForIdle()
        assertTrue("Enter must not confirm a destructive dialog", gateway.calls("deleteSession").isEmpty())
        compose.onNodeWithTag("confirm-action-dialog").assertIsDisplayed()
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForModel { model.chat.pendingConfirmation.value == null }

        ctrl(Key.K)
        compose.onNodeWithTag("command-palette-search").performTextInput("compress")
        compose.onNodeWithTag("command-palette-search").performKeyInput { pressKey(Key.Enter) }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("confirm-action-dialog").fetchSemanticsNodes().isNotEmpty() }
        assertTrue("nothing runs before the dialog is answered", gateway.calls("compressSession").isEmpty())
        compose.onNodeWithText("Focus (optional)").performKeyInput { pressKey(Key.Enter) }
        compose.waitForModel { gateway.calls("compressSession").isNotEmpty() }
        assertTrue(gateway.calls("deleteSession").isEmpty())
    }

    @Test
    fun aSlashCommandTypedInTheComposerRunsInTheApp() = withApp { gateway, model ->
        model.chat.openSession("g1", "s1", "default", "S1")
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
        val composer = compose.onNodeWithTag("chat-composer")
        composer.performTextInput("/skin")
        composer.performKeyInput { pressKey(Key.Enter) }
        compose.waitUntil(5_000) {
            compose.onAllNodesWithText("/skin isn't available in this app yet.").fetchSemanticsNodes().isNotEmpty()
        }
        composer.performTextInput("/palette")
        compose.onNodeWithContentDescription("Send").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("command-palette").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(gateway.submitted.isEmpty())
        assertTrue(gateway.calls("slashExec").isEmpty())
    }

    // MARK: - Harness

    private fun ctrl(
        key: Key,
        shift: Boolean = false,
        alt: Boolean = false,
        on: SemanticsNodeInteraction = compose.onRoot(),
    ) {
        val held = listOfNotNull(Key.CtrlLeft, Key.ShiftLeft.takeIf { shift }, Key.AltLeft.takeIf { alt })
        on.performKeyInput { withKeysDown(held) { pressKey(key) } }
        compose.waitForIdle()
    }

    private fun waitGone(tag: String) {
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isEmpty() }
    }

    private fun withApp(block: (ShortcutGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = ShortcutGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("S1").fetchSemanticsNodes().isNotEmpty()
                    }
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    class ShortcutGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val callLog = CopyOnWriteArrayList<String>()
        val submitted = CopyOnWriteArrayList<String>()

        fun calls(prefix: String): List<String> = callLog.filter { it == prefix || it.startsWith("$prefix ") }

        fun emit(ref: SessionRef, event: SessionEvent) = listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            callLog += "connect $gatewayId"
        }

        override suspend fun closeSession(gatewayId: String, sessionId: String) {
            callLog += "closeSession $sessionId"
        }

        override suspend fun commandsCatalog(gatewayId: String, sessionId: String?, profile: String?): List<CommandEntry> =
            emptyList()

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            callLog += "sidebar $gatewayId"
            return listOf(
                ProfileSessions(
                    ProfileSummary("default", null, true, null, null),
                    sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
                    error = null,
                ),
            )
        }

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot {
            callLog += "createSession $gatewayId"
            return snapshot("new", profile ?: "default")
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            callLog += "resumeSession $sessionId"
            return snapshot(sessionId, profile ?: "default").copy(
                messages = listOf(TranscriptMessage("user", "History", null, null, null, null, null, 1L, null)),
                messageCount = 1u,
                info = emptyInfo.copy(title = sessionId.uppercase()),
            )
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            callLog += "submitPrompt $sessionId"
            submitted += text
            return SubmitReceipt("admission", "started", "submission", 1)
        }

        override suspend fun interrupt(gatewayId: String, sessionId: String, profile: String?) {
            callLog += "interrupt $sessionId"
        }

        override suspend fun deleteSession(gatewayId: String, sessionId: String, profile: String?): SessionEditOutcome {
            callLog += "deleteSession $sessionId"
            return SessionEditOutcome(sessionId, null, null, null, listOf(sessionId), false)
        }

        override suspend fun compressSession(gatewayId: String, sessionId: String, profile: String?, focus: String?): CompressOutcome {
            callLog += "compressSession $sessionId"
            return CompressOutcome(sessionId, sessionId, "compressed", 4u, emptyList())
        }

        override suspend fun branchSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            throughMessageId: Long?,
            title: String?,
        ): tech.route.angelos.android.core.BranchOutcome {
            callLog += "branchSession $sessionId"
            return tech.route.angelos.android.core.BranchOutcome(sessionId, "branch-1", "Branch", 2u)
        }

        private fun snapshot(id: String, profile: String) =
            SessionSnapshot(id, id, profile, false, 1, 1, 0u, emptyList(), emptyList(), emptyInfo)

        private companion object {
            val emptyInfo = SessionInfoUpdate(null, null, null, null, null, null, null, null, null, null, null, null)
        }
    }
}

/**
 * Without a hardware keyboard the palette shows no key hints (§4.6); it still opens by touch.
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp-keyssoft-nokeys")
class PaletteWithoutKeyboardUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun keyHintsShowOnlyWithAHardwareKeyboard() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = KeyboardShortcutsUiTest.ShortcutGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("S1").fetchSemanticsNodes().isNotEmpty() }
                    // Without a keyboard, the palette is one tap away in the list's overflow menu.
                    compose.onNodeWithContentDescription("Chat list actions").performClick()
                    compose.onNodeWithTag("open-command-palette").performClick()
                    compose.onNodeWithTag("command-palette").assertIsDisplayed()
                    assertTrue(compose.onAllNodesWithText("Ctrl+K").fetchSemanticsNodes().isEmpty())
                    assertTrue(compose.onAllNodesWithText("navigate").fetchSemanticsNodes().isEmpty())
                    compose.onNodeWithText("Switch Gateway…").performClick()
                    compose.onNodeWithTag("gateway-switcher").assertIsDisplayed()
                    assertTrue(compose.onAllNodesWithText("Ctrl+Shift+K").fetchSemanticsNodes().isEmpty())
                    compose.onNodeWithText("Manage Gateways…").assertIsDisplayed()
                    compose.onNodeWithTag("gateway-row-g1").performClick()
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("gateway-switcher").fetchSemanticsNodes().isEmpty() }
                    assertFalse(model.chat.gatewaySwitcherPresented.value)
                    assertNull(model.chat.selected.value)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }
}
