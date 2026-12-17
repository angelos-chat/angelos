package tech.route.angelos.android.ui

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.CompletionItem
import tech.route.angelos.android.core.CompletionResult
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatAttachmentChip
import tech.route.angelos.android.model.ChatAttachmentChip.Stage
import tech.route.angelos.android.model.ChatAttachmentDraft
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
 * The ChatGPT/Claude-style composer: one rounded container with the field on top and the attach
 * and send controls below it, Build 5's send/stop rules, staged attachment tiles, and the
 * completion popup docked directly above the container. Narrow phone (320dp) throughout.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h740dp")
class ChatComposerTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun composerActionsKeepBuild5SendAndStopRules() {
        val none = ChatAttachmentDraft()
        fun actions(
            draft: String,
            attachments: ChatAttachmentDraft = none,
            connected: Boolean = true,
            running: Boolean = false,
            awaiting: Boolean = false,
            sending: Boolean = false,
        ) = composerActions(draft, attachments, connected, transcriptReady = true, running, awaiting, sending)

        // Nothing to send: Send shows, dimmed.
        actions("").let { assertTrue(it.showSend && !it.canSend && !it.showStop && !it.showCancelUpload) }
        actions("   ").let { assertFalse(it.canSend) }
        actions("Hi").let { assertTrue(it.showSend && it.canSend && it.send == ComposerActions.SendKind.Send) }
        // A running turn keeps Stop. An empty draft has nothing else; a text draft can be steered
        // into the turn or queued behind it (macOS's Steer and Send); staged files wait for the turn.
        actions("", running = true).let { assertTrue(it.showStop && !it.showSend && !it.showSteer) }
        actions("Hi", running = true).let {
            assertTrue(it.showStop && it.showSend && it.canSend && it.showSteer && it.steerEnabled)
            assertEquals(ComposerActions.SendKind.Queue, it.send)
        }
        composerActions("Hi", none, true, true, running = true, awaitingTurn = false, sending = false, steering = true)
            .let { assertTrue("one steer at a time", it.showSteer && !it.steerEnabled) }
        val staged = ChatAttachmentDraft(listOf(ChatAttachmentChip("a", "notes.txt", Stage.Ready, 0, 1)))
        actions("Hi", staged, running = true).let { assertTrue(it.showStop && !it.showSend && !it.showSteer) }
        actions("Hi", awaiting = true).let { assertTrue("a turn not started yet has nothing to steer", it.showStop && !it.showSend && !it.showSteer) }
        actions("", awaiting = true).let { assertTrue(it.showStop && !it.showSend) }
        // …but a /command stays sendable beside Stop.
        actions("/compress", running = true).let { assertTrue(it.showStop && it.showSend && it.canSend) }
        // Attachments preparing: one Cancel control replaces both.
        actions("Hi", ChatAttachmentDraft(preparingSend = true)).let {
            assertTrue(it.showCancelUpload && it.cancelEnabled && !it.showStop && !it.showSend)
        }
        actions("Hi", ChatAttachmentDraft(preparingSend = true, cancelling = true)).let { assertFalse(it.cancelEnabled) }
        actions("Hi", sending = true).let { assertTrue(it.send == ComposerActions.SendKind.Sending && !it.canSend && !it.attachEnabled) }
        val failed = ChatAttachmentDraft(listOf(ChatAttachmentChip("a", "big.pdf", Stage.Failed, 1, 2, "Upload failed")))
        actions("", failed).let { assertTrue(it.send == ComposerActions.SendKind.Retry && it.canSend) }
        actions("Hi", connected = false).let { assertTrue(!it.canSend && !it.showStop && !it.attachEnabled) }
        actions("", ChatAttachmentDraft(listOf(ChatAttachmentChip("a", "notes.txt", Stage.Ready, 0, 1)))).let { assertTrue(it.canSend) }
    }

    @Test
    fun whileNewMessagesLoadTheLoadingMarkStandsInSendsPlace() {
        val none = ChatAttachmentDraft()
        fun loading(draft: String, running: Boolean = false) =
            composerActions(draft, none, connected = true, transcriptReady = false, running, awaitingTurn = false, sending = false, loading = true)
        loading("Ship it").let {
            assertTrue(it.showSend && !it.canSend && !it.attachEnabled)
            assertEquals(ComposerActions.SendKind.Loading, it.send)
        }
        loading("").let { assertTrue(it.showSend && it.send == ComposerActions.SendKind.Loading) }
        // A turn running under the reload keeps Stop; the mark still stands where Send would.
        loading("", running = true).let { assertTrue(it.showStop && it.showSend && !it.canSend && it.send == ComposerActions.SendKind.Loading) }
        loading("Hi", running = true).let { assertTrue(it.showSteer && !it.steerEnabled) }
        // A failed read is not loading: its Send is the dimmed Send it was.
        composerActions("Hi", none, true, transcriptReady = false, running = false, awaitingTurn = false, sending = false)
            .let { assertTrue(it.send == ComposerActions.SendKind.Send && !it.canSend) }

        var draft by mutableStateOf("")
        val calls = mutableListOf<String>()
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        ChatComposerBox(
                            draft = draft,
                            onDraftChange = { draft = it },
                            actions = loading(draft),
                            onSend = { calls += "send" },
                            onStop = {},
                            onCancelUpload = {},
                            attachButton = { IconButton(onClick = {}) { Icon(Icons.Filled.Add, "Add attachment") } },
                        )
                    }
                }
            })
        }
        compose.onNodeWithContentDescription("Loading new messages").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithContentDescription("Send").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithTag("chat-composer").performTextInput("Hello")
        compose.runOnIdle { assertEquals("typing works", "Hello", draft) }
        compose.onNodeWithTag("composer-send-loading").performClick()
        compose.runOnIdle { assertTrue("the mark sends nothing", calls.isEmpty()) }
    }

    @Test
    fun theFieldSitsAboveTheAttachAndSendRowInOneContainer() {
        var draft by mutableStateOf("")
        var running by mutableStateOf(false)
        var preparing by mutableStateOf(false)
        val calls = mutableListOf<String>()
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        ChatComposerBox(
                            draft = draft,
                            onDraftChange = { draft = it },
                            actions = composerActions(
                                draft, ChatAttachmentDraft(preparingSend = preparing), connected = true,
                                transcriptReady = true, running = running, awaitingTurn = false, sending = false,
                            ),
                            onSend = { calls += "send" },
                            onStop = { calls += "stop" },
                            onCancelUpload = { calls += "cancel" },
                            attachButton = { IconButton(onClick = {}) { Icon(Icons.Filled.Add, "Add attachment") } },
                        )
                    }
                }
            })
        }
        compose.onNodeWithText("Message Hermes").assertIsDisplayed()
        compose.onNodeWithContentDescription("Send").assertIsDisplayed().assertIsNotEnabled()
        assertLayout(rtl = false)

        compose.onNodeWithTag("chat-composer").performTextInput("Hello")
        // The keyboard starts each sentence with a capital, as a messaging app's does.
        val editor = android.view.inputmethod.EditorInfo()
        compose.runOnIdle {
            val focused = compose.activity.window.decorView.findFocus()
            checkNotNull(focused?.onCreateInputConnection(editor)) { "the composer takes keyboard input" }
        }
        assertTrue(
            "capitalises sentences (inputType ${editor.inputType})",
            editor.inputType and android.text.InputType.TYPE_TEXT_FLAG_CAP_SENTENCES != 0,
        )
        assertTrue("multi-line", editor.inputType and android.text.InputType.TYPE_TEXT_FLAG_MULTI_LINE != 0)
        compose.onNodeWithContentDescription("Send").assertIsEnabled().performClick()
        assertEquals(listOf("send"), calls)

        running = true
        compose.runOnIdle { draft = "" }
        compose.onNodeWithContentDescription("Stop").assertIsDisplayed().performClick()
        assertTrue(compose.onAllNodesWithContentDescription("Send").fetchSemanticsNodes().isEmpty())
        assertEquals(listOf("send", "stop"), calls)
        compose.runOnIdle { draft = "/compress" }
        compose.onNodeWithContentDescription("Stop").assertIsDisplayed()
        compose.onNodeWithContentDescription("Send").assertIsDisplayed().assertIsEnabled()

        running = false
        preparing = true
        compose.onNodeWithContentDescription("Cancel upload").assertIsDisplayed().performClick()
        assertEquals(listOf("send", "stop", "cancel"), calls)
        assertTrue(compose.onAllNodesWithContentDescription("Send").fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun rightToLeftAtDoubleFontScaleStillFitsTheNarrowComposer() {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        val density = LocalDensity.current
                        CompositionLocalProvider(
                            LocalLayoutDirection provides LayoutDirection.Rtl,
                            LocalDensity provides Density(density.density, fontScale = 2f),
                        ) {
                            ChatComposerBox(
                                draft = "",
                                onDraftChange = {},
                                actions = composerActions("", ChatAttachmentDraft(), true, true, false, false, false),
                                onSend = {},
                                onStop = {},
                                onCancelUpload = {},
                                attachButton = { IconButton(onClick = {}) { Icon(Icons.Filled.Add, "Add attachment") } },
                            )
                        }
                    }
                }
            })
        }
        assertLayout(rtl = true)
    }

    @Test
    fun attachmentTilesRemoveFromAFullTouchTargetAndRetryAFailedUpload() {
        val calls = mutableListOf<String>()
        var editable by mutableStateOf(true)
        val draft = ChatAttachmentDraft(listOf(
            ChatAttachmentChip("photo", "photo.png", Stage.Ready, 0, 1, mime = "image/png", bytes = 4_096),
            ChatAttachmentChip("notes", "notes.txt", Stage.Ready, 0, 1, mime = "text/plain", bytes = 2_048),
            ChatAttachmentChip("report", "report.pdf", Stage.Ready, 0, 2, mime = "application/pdf", bytes = 9_000, pages = 2),
            ChatAttachmentChip("slides", "slides.pdf", Stage.Uploading, 1, 2, mime = "application/pdf", bytes = 9_000, pages = 2),
            ChatAttachmentChip("big", "big.pdf", Stage.Failed, 1, 3, "Upload failed", "application/pdf", 9_000, 3),
        ))
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        ChatAttachmentTiles(
                            draft = draft,
                            editable = editable,
                            connected = true,
                            chooseAgain = false,
                            onRemove = { calls += "remove $it" },
                            onRetry = { calls += "retry" },
                        )
                    }
                }
            })
        }
        // Documents are compact cards that name the file and say what it holds; images are tiles.
        compose.onNodeWithContentDescription("photo.png").assertIsDisplayed()
        compose.onNode(hasText("notes.txt") and hasStateDescription("Ready to send")).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("PDF · 2 pages", substring = true).assertExists()
        compose.onNodeWithText("Uploading (1/2)…", substring = true).assertExists()
        compose.onNode(hasProgressBarRangeInfo(ProgressBarRangeInfo(0.5f, 0f..1f))).assertExists()

        compose.onNodeWithContentDescription("Remove photo.png").assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
        compose.onNodeWithContentDescription("Remove notes.txt").performScrollTo()
            .assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithText("Upload failed", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Retry").assertIsDisplayed().performClick()
        assertEquals(listOf("remove notes", "retry"), calls)

        editable = false
        compose.onNodeWithContentDescription("Remove notes.txt").assertIsNotEnabled()
    }

    @Test
    fun completionsDockDirectlyAboveTheComposer() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val model = AppModel(manager, CompletionGateway(core), hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithContentDescription("New Session").performClick()
                    compose.onNodeWithTag("chat-composer").performTextInput("Read @no")
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithTag("composer-completions").fetchSemanticsNodes().isNotEmpty()
                    }
                    val popup = compose.onNodeWithTag("composer-completions").assertIsDisplayed().fetchSemanticsNode().boundsInRoot
                    val box = compose.onNodeWithTag("chat-composer-box").assertIsDisplayed().fetchSemanticsNode().boundsInRoot
                    assertTrue("popup $popup must end above the composer $box", popup.bottom <= box.top + 0.5f)
                    assertTrue("popup $popup must sit close to the composer $box", box.top - popup.bottom < 24 * compose.density.density)
                    assertTrue(popup.left >= box.left - 0.5f && popup.right <= box.right + 0.5f)
                    compose.onNodeWithText("notes.md").performClick()
                    compose.waitForModel { model.chat.selected.value?.draft?.value == "Read @notes.md" }
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** Field above the controls row, everything inside the container, attach and send on opposite ends. */
    private fun assertLayout(rtl: Boolean) {
        val box = bounds { compose.onNodeWithTag("chat-composer-box") }
        val field = bounds { compose.onNodeWithTag("chat-composer") }
        val send = bounds { compose.onNodeWithContentDescription("Send") }
        val attach = bounds { compose.onNodeWithContentDescription("Add attachment") }
        val width = 320 * compose.density.density
        assertTrue("composer $box must fit a 320dp screen", box.left >= 0f && box.right <= width + 0.5f)
        for (part in listOf(field, send, attach)) assertTrue("$part must be inside $box", box.contains(part))
        assertTrue("field $field must sit above send $send", field.bottom <= send.top + 0.5f)
        assertTrue("field $field must sit above attach $attach", field.bottom <= attach.top + 0.5f)
        if (rtl) assertTrue(attach.left > send.right) else assertTrue(attach.right < send.left)
    }

    private fun bounds(node: () -> androidx.compose.ui.test.SemanticsNodeInteraction): Rect =
        node().assertIsDisplayed().fetchSemanticsNode().boundsInRoot

    private fun Rect.contains(other: Rect) =
        other.left >= left - 0.5f && other.right <= right + 0.5f && other.top >= top - 0.5f && other.bottom <= bottom + 0.5f

    private class CompletionGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), sessions = emptyList(), error = null))

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions) =
            SessionSnapshot(
                "new", "new", "default", false, 1, 1, 0u, emptyList(), emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, null, null, null, null, null),
            )

        override suspend fun completePath(gatewayId: String, sessionId: String?, profile: String?, word: String) =
            CompletionResult(listOf(CompletionItem("notes.md", null, "file", "file"), CompletionItem("notebook/", null, "folder", "dir")), null)
    }
}
