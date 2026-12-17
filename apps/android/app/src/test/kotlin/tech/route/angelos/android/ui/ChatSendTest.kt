package tech.route.angelos.android.ui

import android.app.Activity
import android.content.ClipboardManager
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Intent
import android.content.pm.ProviderInfo
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Settings
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.ComposeView
import tech.route.angelos.android.model.SubagentRow
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performScrollToKey
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.CompressOutcome
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSearchHit
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AppNavigationSuite
import tech.route.angelos.android.designsystem.NavigationDestination
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BackgroundActivity
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.FileSaveOutcome
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.StreamingMessage
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.abs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.shadows.ShadowContentResolver
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatSendTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun turnFailureShowsResetAndSwitchModel() {
        var switched = false
        val card = tech.route.angelos.android.core.turnFailure(
            "rate_limit", null, null, "Limit resets at 19:23 (in 1h 27m).",
        )
        val notice = tech.route.angelos.android.model.Notice(
            tech.route.angelos.android.model.Notice.Kind.Error, card.title, failure = card,
        )
        val actions = TimelineActions(onSwitchModel = { switched = true }).apply { idle = true }
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        CompositionLocalProvider(LocalTimelineActions provides actions) {
                            NoticeCapsule(notice)
                        }
                    }
                }
            })
        }
        compose.onNodeWithText("Usage limit reached").assertIsDisplayed()
        compose.onNodeWithText("Resets at", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Retry").assertDoesNotExist()
        compose.onNodeWithText("Switch model").performClick()
        compose.runOnIdle { assertTrue(switched) }
    }

    @Test
    fun sentUserMessagesRenderAttachmentNamesWithAndWithoutText() {
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        FollowingTimeline(
                            streaming = MutableStateFlow(StreamingMessage()),
                            transcript = ChatTranscript(entries = listOf(
                                ChatMessage(ChatMessage.Role.User, "", attachments = listOf("notes.txt")),
                                ChatMessage(ChatMessage.Role.User, "See this", attachments = listOf("diagram.png")),
                            )),
                            secureInput = null,
                            modifier = Modifier,
                        )
                    }
                }
            })
        }
        compose.onNodeWithText("notes.txt").assertIsDisplayed()
        compose.onNodeWithText("See this").assertIsDisplayed()
        compose.onNodeWithText("diagram.png").assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "w320dp-h720dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun narrowBottomBarNamesAllFiveDestinationsWithoutCuttingAWord() {
        val english = listOf("Chats", "Bots", "Capabilities", "Command Center", "Settings")
        val arabic = listOf("المحادثات", "الروبوتات", "المهارات", "مركز الأوامر", "الإعدادات")
        val names = mutableStateOf(english)
        val scale = mutableStateOf(1f)
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    val density = LocalDensity.current.density
                    CompositionLocalProvider(LocalDensity provides Density(density, scale.value)) {
                        AngelosTheme {
                            AppNavigationSuite(
                                destinations = names.value.map { NavigationDestination(it, it, Icons.Filled.Settings) },
                                selected = names.value[2],
                                onSelect = {},
                            ) {}
                        }
                    }
                }
            })
        }
        for (labels in listOf(english, arabic)) {
            compose.runOnIdle { names.value = labels }
            for (name in labels) assertReadsWhole(name)
        }
        // Text twice as large cannot name five items in 320 dp: no label is cut, every icon keeps its name.
        compose.runOnIdle {
            names.value = english
            scale.value = 2f
        }
        compose.waitForIdle()
        for (name in english) {
            if (compose.onAllNodesWithText(name).fetchSemanticsNodes().isEmpty()) {
                compose.onNodeWithContentDescription(name).assertIsDisplayed()
            } else {
                assertReadsWhole(name)
            }
        }
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aCommonPhoneNamesAllFiveDestinationsAtTheBarsOwnSize() {
        val names = listOf("Chats", "Bots", "Capabilities", "Command Center", "Settings")
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        AppNavigationSuite(names.map { NavigationDestination(it, it, Icons.Filled.Settings) }, "Chats", {}) {}
                    }
                }
            })
        }
        for (name in names) assertReadsWhole(name)
    }

    /** [name] is shown on at most two lines broken between words, none cut, inside its bar item. */
    private fun assertReadsWhole(name: String) {
        val item = compose.onNodeWithText(name).assertIsDisplayed().fetchSemanticsNode()
        val text = compose.onNodeWithText(name, useUnmergedTree = true).fetchSemanticsNode()
        val layouts = mutableListOf<TextLayoutResult>()
        compose.runOnIdle { assertTrue(text.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
        val layout = layouts.single()
        val inside = item.boundsInRoot
        assertTrue("$name takes ${layout.lineCount} lines", layout.lineCount <= 2)
        for (line in 0 until layout.lineCount) {
            assertTrue("$name is ellipsized", !layout.isLineEllipsized(line))
            val width = layout.getLineRight(line) - layout.getLineLeft(line)
            assertTrue("$name is $width wide in a ${inside.width} item", width <= inside.width + 1)
            val end = layout.getLineEnd(line)
            if (line < layout.lineCount - 1) assertTrue("$name breaks inside a word", name[end - 1] == ' ' || name[end] == ' ')
        }
        assertTrue("$name's last line is cut", layout.getLineEnd(layout.lineCount - 1) == name.length)
        val bounds = text.boundsInRoot
        assertTrue("$name spills out of its item: $bounds in $inside", bounds.top >= inside.top - 1 && bounds.bottom <= inside.bottom + 1)
    }

    @Test
    fun backgroundCardOpensToItsRowsAndStopsOne() {
        val stopped = mutableListOf<String>()
        val opened = mutableListOf<Unit>()
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        ComposerBackgroundBar(
                            activity = BackgroundActivity(
                                subagents = listOf(SubagentRow(id = "a1", goal = "Run the tests", status = "running", currentTool = "terminal")),
                            ),
                            onOpenWorkspace = { opened += Unit },
                            onStopProcess = {},
                            onStopSubagent = { stopped += it.id },
                        )
                    }
                }
            })
        }
        // README §2 Processes row: "1 agent running" (the core's summary); a tap opens the sheet.
        compose.onNodeWithText("1 agent running").assertIsDisplayed()
        compose.onNodeWithTag("background-agent-a1").assertDoesNotExist()
        compose.onNodeWithTag("composer-background-bar").assertHeightIsAtLeast(48.dp)
        compose.onNodeWithText("1 agent running").performClick()
        compose.onNodeWithTag("processes-sheet").assertIsDisplayed()
        compose.onNodeWithText("Agents & processes").assertIsDisplayed()
        compose.onNodeWithText("Run the tests").assertIsDisplayed()
        compose.onNodeWithContentDescription("Stop subagent: Run the tests").performClick()
        compose.onNodeWithTag("composer-background-open").performClick()
        compose.runOnIdle {
            assertEquals(listOf("a1"), stopped)
            assertEquals(1, opened.size)
        }
    }

    @Test
    fun otherChatsPillListsOnlyOtherBusyChatsAndOpensOne() {
        val current = SessionRef("g1", "current")
        val work = mutableStateOf(BackgroundWorkSummary(runningRefs = listOf(current)))
        val opened = mutableListOf<SessionRef>()
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        Column {
                            OtherChatsPill(
                                chats = otherChats(work.value, current) { "Chat ${it.sessionId}" },
                                onOpen = { opened += it },
                            )
                            ComposerBackgroundBar(
                                activity = BackgroundActivity(),
                                onOpenWorkspace = {},
                                onStopProcess = {},
                                onStopSubagent = {},
                            )
                        }
                    }
                }
            })
        }
        // Only this chat runs: no pill, and no card without this chat's own background work.
        compose.onNodeWithTag("other-chats-pill").assertDoesNotExist()
        compose.onNodeWithTag("composer-background-bar").assertDoesNotExist()
        compose.runOnIdle {
            work.value = BackgroundWorkSummary(
                runningRefs = listOf(current, SessionRef("g1", "build")),
                waitingRefs = listOf(SessionRef("g1", "deploy")),
            )
        }
        compose.onNodeWithText("1 other chat running · 1 waiting for you").assertIsDisplayed().performClick()
        compose.onNodeWithText("Chat deploy").assertIsDisplayed()
        compose.onNodeWithText("Waiting for you").assertIsDisplayed()
        compose.onNodeWithText("Chat build").assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals(listOf(SessionRef("g1", "build")), opened) }
    }

    @Test
    fun disposingSavePickerResolvesThePendingSave() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            HermesClient(manager).use { core ->
                val model = AppModel(manager, StreamingGateway(core), hostResolver = { emptyArray() })
                val bound = mutableStateOf(true)
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { if (bound.value) BindSafFileSaver(model.chat) }
                        })
                    }
                    compose.waitForIdle()
                    val pending = compose.runOnIdle {
                        val saver = requireNotNull(model.chat.fileSaver)
                        CoroutineScope(Dispatchers.Main.immediate).async {
                            saver.save(byteArrayOf(1), "fixture.json", "application/json")
                        }
                    }
                    compose.runOnIdle {
                        assertEquals(Intent.ACTION_CREATE_DOCUMENT, Shadows.shadowOf(compose.activity)
                            .nextStartedActivityForResult.intent.action)
                        bound.value = false
                    }
                    compose.waitForModel(timeoutMillis = 1_000) { pending.isCompleted }
                    assertEquals(FileSaveOutcome.Cancelled, runBlocking { pending.await() })
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /**
     * The owner's "saving files is not available here": on a phone the list leaves when a chat
     * opens. The first screen's saver won, and its leaving cleared the chat's saver while the
     * thread, still showing files, had bound one too.
     */
    @Test
    fun aScreenLeavingHandsSavingToTheOneStillShown() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            HermesClient(manager).use { core ->
                val model = AppModel(manager, StreamingGateway(core), hostResolver = { emptyArray() })
                val list = mutableStateOf(true)
                val thread = mutableStateOf(false)
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent {
                                if (list.value) { BindSafFileSaver(model.chat); BindFileSharer(model.chat) }
                                if (thread.value) { BindSafFileSaver(model.chat); BindFileSharer(model.chat) }
                            }
                        })
                    }
                    compose.waitForIdle()
                    val first = compose.runOnIdle { requireNotNull(model.chat.fileSaver) }
                    compose.runOnIdle { thread.value = true }
                    compose.waitForIdle()
                    compose.runOnIdle { list.value = false }
                    compose.waitForIdle()
                    compose.runOnIdle {
                        val saver = requireNotNull(model.chat.fileSaver) { "saving must stay available in the thread" }
                        assertTrue("the thread's own saver", saver !== first)
                        requireNotNull(model.chat.fileSharer) { "sharing must stay available in the thread" }
                        thread.value = false
                    }
                    compose.waitForIdle()
                    compose.runOnIdle { assertEquals(null, model.chat.fileSaver) }
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun newSessionSendsAComposerPromptAndRendersTheStream() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = StreamingGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithContentDescription("New Session").performClick()
                    compose.onNodeWithText("Message Hermes").assertIsDisplayed()
                    compose.onNodeWithTag("chat-composer").performTextInput("Hello there")
                    compose.onNodeWithContentDescription("Send").performClick()
                    compose.waitForModel { gateway.sent.get() != null }
                    assertEquals("Hello there", gateway.sent.get())

                    gateway.emit(SessionEvent.MessageStart("turn"))
                    gateway.emit(SessionEvent.Reasoning("thinking", "Checking"))
                    gateway.emit(SessionEvent.MessageDelta("Hello"))
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Hello").fetchSemanticsNodes().isNotEmpty()
                    }
                    // Reasoning starts collapsed and expands from its labelled toggle; once the reply
                    // streams it is a finished "Thought", no longer "Thinking…".
                    assertTrue(compose.onAllNodesWithText("Checking").fetchSemanticsNodes().isEmpty())
                    compose.onNodeWithText("Thought").assertIsDisplayed().assert(hasStateDescription("Collapsed"))
                        .performClick()
                    compose.onNodeWithText("Checking").assertIsDisplayed()
                    compose.onNodeWithContentDescription("Stop").assertIsDisplayed()
                    // The running turn has one status: no Send beside Stop for a plain draft.
                    assertTrue(compose.onAllNodesWithContentDescription("Send").fetchSemanticsNodes().isEmpty())
                    gateway.emit(SessionEvent.MessageDelta(" back"))
                    gateway.emit(SessionEvent.ToolStart("c1", "terminal", null, """{"command":"pwd"}""", null))
                    gateway.emit(SessionEvent.ToolComplete("c1", "terminal", """{"output":"/workspace","exit_code":0}""", null, null, 0.1, null))
                    gateway.emit(SessionEvent.ApprovalRequested(
                        ApprovalPrompt("approve", 1, "echo done", "Review command", listOf("once", "deny"), false),
                    ))
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Ran a command", substring = true).fetchSemanticsNodes().isNotEmpty()
                    }
                    // A tool call is one collapsed card, showing what it ran, until the reader expands it.
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("$ pwd", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                    }
                    assertTrue(compose.onAllNodesWithText("/workspace", substring = true).fetchSemanticsNodes().isEmpty())
                    compose.onNodeWithText("Ran a command", substring = true).assertIsDisplayed().performClick()
                    compose.onNodeWithText("/workspace", substring = true).assertIsDisplayed()
                    compose.onNodeWithText("Review command", substring = true).assertIsDisplayed()
                    gateway.emit(SessionEvent.PromptSettled("approve"))
                    gateway.emit(SessionEvent.MessageComplete("Hello back", "complete", null, null, null, null, null))
                    compose.onNodeWithText("Hello back").assertIsDisplayed()
                    assertEquals(1, compose.onAllNodesWithText("Hello back").fetchSemanticsNodes().size)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    @Config(qualifiers = "w320dp-h720dp")
    fun narrowComposerRestoresScopedPickerResultAndRemovesItsTemporaryCopy() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Fixture", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Fixture", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val model = AppModel(manager, StreamingGateway(core), hostResolver = { emptyArray() })
                try {
                    val restoration = StateRestorationTester(compose)
                    compose.runOnUiThread {
                        compose.activity.findViewById<android.view.ViewGroup>(android.R.id.content).removeAllViews()
                    }
                    restoration.setContent { AngelosTheme { AngelosApp(model) } }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithContentDescription("New Session").performClick()
                    compose.onNodeWithContentDescription("Add attachment").assertIsDisplayed().performClick()
                    compose.onNodeWithText("Choose a document").assertIsDisplayed()
                    compose.onNodeWithText("Choose a photo").assertIsDisplayed()
                    val file = directory.newFile().apply { writeText("fixture") }
                    compose.runOnUiThread {
                        val provider = DocumentFixture(file)
                        provider.attachInfo(compose.activity, ProviderInfo().apply { authority = "chat.fixture" })
                        ShadowContentResolver.registerProviderInternal("chat.fixture", provider)
                    }
                    compose.onNodeWithText("Choose a document").performClick()
                    val requestCode = compose.runOnIdle {
                        val launched = Shadows.shadowOf(compose.activity).nextStartedActivityForResult
                        assertEquals(Intent.ACTION_OPEN_DOCUMENT, launched.intent.action)
                        launched.requestCode
                    }
                    restoration.emulateSavedInstanceStateRestore()
                    compose.runOnUiThread {
                        compose.activity.activityResultRegistry.dispatchResult(
                            requestCode, Activity.RESULT_OK, Intent().setData(Uri.parse("content://chat.fixture/notes")),
                        )
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("notes.txt").fetchSemanticsNodes().isNotEmpty()
                    }
                    // The document card names the file; its stage is the card's state, read aloud.
                    compose.onNode(hasText("notes.txt") and hasStateDescription("Ready to send")).assertIsDisplayed()
                    compose.onNodeWithContentDescription("Remove notes.txt").performClick()
                    compose.waitForModel {
                        java.io.File(compose.activity.cacheDir, "chat-attachments").listFiles().isNullOrEmpty()
                    }
                    compose.onNodeWithContentDescription("Send").assertIsNotEnabled()
                    compose.onNodeWithTag("chat-composer").assertIsDisplayed()
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun sidebarRendersProfileSectionsPinnedUnreadMessagingCronAndProjectsAndOpensOnTap() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = SidebarGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Pinned architecture").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Pinned architecture").assertIsDisplayed()
                    // No Pinned heading any more: the pin beside the time marks the row, and says so.
                    assertEquals(0, compose.onAllNodesWithText("Pinned").fetchSemanticsNodes().size)
                    compose.onNode(hasText("Pinned architecture") and hasContentDescription("Pinned", substring = true)).assertExists()
                    // The unread chat stays in the list, marked with its dot; there is no Needs you section.
                    assertEquals(0, compose.onAllNodesWithTag("needs-you-header").fetchSemanticsNodes().size)
                    compose.onNodeWithText("Unread review").assertIsDisplayed()
                    compose.onNodeWithContentDescription("Unread").assertIsDisplayed()

                    // Secondary sections start collapsed, keep their real counts, and read only when opened.
                    val list = compose.onNodeWithTag("recent-sessions-list")
                    assertTrue(compose.onAllNodesWithText("Telegram DM").fetchSemanticsNodes().isEmpty())
                    assertTrue(compose.onAllNodesWithText("Android Port").fetchSemanticsNodes().isEmpty())
                    assertEquals(0, gateway.projectReads.get())
                    // Messaging chats have a tab of their own.
                    compose.onNodeWithTag("chat-tab-telegram").performClick()
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Telegram DM").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Telegram DM").assertIsDisplayed()
                    compose.onNodeWithTag("chat-tab-chats").performClick()
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Telegram DM").fetchSemanticsNodes().isEmpty()
                    }
                    list.performScrollToNode(hasText("Cron Jobs"))
                    compose.onNodeWithText("Cron Jobs").performClick()
                    list.performScrollToNode(hasText("Nov 11 20:10"))
                    compose.onNodeWithText("Price watch").assertIsDisplayed()
                    compose.onNodeWithText("Nov 11 20:10").assertIsDisplayed()
                    assertEquals(0, gateway.projectReads.get())
                    compose.onNodeWithTag("chat-tab-projects").performClick()
                    compose.waitForModel {
                        model.chat.recent.value["g1"]?.profiles?.any { it.projects.isNotEmpty() } == true
                    }
                    list.performScrollToNode(hasText("Android Port"))
                    compose.onNodeWithText("Android Port").assertIsDisplayed()
                    assertEquals(1, gateway.projectReads.get())

                    compose.onNodeWithTag("chat-tab-chats").performClick()
                    list.performScrollToNode(hasText("Unread review"))
                    compose.onNodeWithText("Unread review").performClick()
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Opened unread session").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Opened unread session").assertIsDisplayed()
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @OptIn(ExperimentalTestApi::class, ExperimentalComposeUiApi::class)
    @Test
    fun returnConfirmsOnlyNonDestructiveActionsInConfirmDialogAndSessionMenuWorks() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = "token",
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = SidebarGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Unread review").fetchSemanticsNodes().isNotEmpty()
                    }

                    // 1. Destructive confirmation (Delete Session): Enter must NOT confirm; explicit tap required.
                    compose.onNodeWithContentDescription("Actions for Unread review").performClick()
                    compose.onNodeWithText("Delete…").performClick()
                    compose.onNodeWithText("Delete “Unread review”?").assertIsDisplayed()

                    compose.onNodeWithText("Delete").performKeyInput {
                        pressKey(Key.Enter)
                    }
                    compose.waitForIdle()
                    assertTrue("Enter must not confirm a destructive dialog", gateway.deleted.isEmpty())
                    compose.onNodeWithText("Delete “Unread review”?").assertIsDisplayed()

                    compose.onNodeWithText("Delete").performClick()
                    compose.waitForModel { gateway.deleted.contains("s-unread") }
                    assertEquals(listOf("s-unread"), gateway.deleted)
                    compose.onNodeWithText("Deleted “Unread review”.").assertIsDisplayed()

                    // 2. Non-destructive confirmation (Compress Context): Enter DOES confirm.
                    compose.onNodeWithContentDescription("Actions for Pinned architecture").performClick()
                    compose.onNodeWithText("Compress Context…").performClick()
                    compose.onNodeWithText("Compress “Pinned architecture”?").assertIsDisplayed()
                    compose.onNodeWithText("Focus (optional)").performTextInput("API design")
                    compose.onNodeWithText("Focus (optional)").performKeyInput {
                        pressKey(Key.Enter)
                    }
                    compose.waitForModel { gateway.compressed.isNotEmpty() }
                    assertEquals(listOf("s-pinned:API design"), gateway.compressed)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    fun searchAndArchivedChatsRenderInComposeUi() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = "token",
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = SidebarGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Pinned architecture").fetchSemanticsNodes().isNotEmpty()
                    }

                    val title = compose.onAllNodesWithText("Chats", useUnmergedTree = true)
                        .fetchSemanticsNodes().minBy { it.positionInRoot.y }.config[SemanticsActions.GetTextLayoutResult]
                    val layouts = mutableListOf<TextLayoutResult>()
                    compose.runOnIdle { assertTrue(title.action?.invoke(layouts) == true) }
                    assertEquals("Chats must fit on one line at 320dp", 1, layouts.single().lineCount)
                    // Legacy Robolectric uses placeholder font metrics. Reserve at least four ems
                    // for the title instead of relying on its synthetic glyph-overflow result.
                    val layout = layouts.single()
                    val requiredWidth = with(layout.layoutInput.density) { layout.layoutInput.style.fontSize.toPx() * 4 }
                    assertTrue("Title slot has only ${layout.layoutInput.constraints.maxWidth}px", layout.layoutInput.constraints.maxWidth >= requiredWidth)

                    // Search opens on demand, searches across profiles, and dismisses back to the list.
                    assertTrue(compose.onAllNodesWithTag("search-sessions-field").fetchSemanticsNodes().isEmpty())
                    compose.onNodeWithContentDescription("Search chats").performClick()
                    compose.onNodeWithTag("search-sessions-field").performTextInput("deploy")
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Deploy checklist").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Deploy checklist").assertIsDisplayed()
                    compose.onNodeWithText("matched in a user message", substring = true).assertIsDisplayed()
                    compose.onNodeWithContentDescription("Clear search").performClick()
                    compose.onNodeWithContentDescription("Close search").performClick()
                    assertTrue(compose.onAllNodesWithTag("search-sessions-field").fetchSemanticsNodes().isEmpty())
                    compose.onNodeWithText("Pinned architecture").assertIsDisplayed()

                    // Open Archived Chats dialog and restore an archived session.
                    compose.onNodeWithContentDescription("Chat list actions").performClick()
                    compose.onNodeWithText("Archived Chats").performClick()
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Archived roadmap").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Archived roadmap").assertIsDisplayed()
                    compose.onNodeWithText("Unarchive").performClick()
                    compose.waitForModel { gateway.unarchived.contains("s-arch") }
                    assertEquals(listOf("s-arch"), gateway.unarchived)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun backReturnsToTheSameScrolledSessionAndKeepsItsDraft() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = SidebarGateway(core, extraRows = 24)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("Pinned architecture").fetchSemanticsNodes().isNotEmpty()
                    }
                    val anchor = compose.onNodeWithText("Fixture chat 16")
                    compose.onNodeWithTag("recent-sessions-list").performScrollToKey("gw-g1-prof-work-row-extra-16")
                    val before = anchor.fetchSemanticsNode().positionInRoot.y
                    compose.waitForModel { model.chat.recent.value["g1"]?.loading == false }
                    val refreshGate = CompletableDeferred<Unit>()
                    val readsBeforeRefresh = gateway.sidebarReads.get()
                    gateway.sidebarGate.set(refreshGate)
                    val refresh = model.chat.refresh("g1")
                    try {
                        compose.waitForModel { gateway.sidebarReads.get() > readsBeforeRefresh }
                        anchor.assertIsDisplayed()
                        assertTrue(abs(anchor.fetchSemanticsNode().positionInRoot.y - before) < 1f)
                    } finally {
                        refreshGate.complete(Unit)
                    }
                    compose.waitForModel { refresh.isCompleted }
                    val readsBeforeOpen = gateway.sidebarReads.get()
                    anchor.performClick()
                    compose.onNodeWithTag("chat-composer").performTextInput("Unsent fixture")
                    compose.onNodeWithContentDescription("Back to sessions").performClick()
                    anchor.assertIsDisplayed()
                    assertTrue(abs(anchor.fetchSemanticsNode().positionInRoot.y - before) < 1f)
                    // Warm Back redraws the cached list without reading it or its optional sections again.
                    compose.waitForIdle()
                    assertEquals(readsBeforeOpen, gateway.sidebarReads.get())
                    assertEquals(0, gateway.projectReads.get())
                    anchor.performClick()
                    compose.onNodeWithText("Unsent fixture").assertIsDisplayed()
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun streamedMarkdownSettlesIntoOneReplyAndCopyKeepsTheCodeWhitespace() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = StreamingGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithContentDescription("New Session").performClick()
                    compose.onNodeWithTag("chat-composer").performTextInput("Show a code example")
                    compose.onNodeWithContentDescription("Send").performClick()
                    compose.waitForModel { gateway.sent.get() != null }

                    val code = "  println(42)\n"
                    val partial = "# Example\n\n**Formatted**\n\n```kotlin\n$code"
                    val close = "```\n"
                    gateway.emit(SessionEvent.MessageStart("markdown-turn"))
                    gateway.emit(SessionEvent.MessageDelta(partial))
                    // README §2: the code block's header has its language and Copy ("Copy code" to TalkBack).
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithContentDescription("Copy code").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Example").assertIsDisplayed()
                    compose.onNodeWithText("Formatted").assertIsDisplayed()
                    compose.onNodeWithText("kotlin", useUnmergedTree = true).assertIsDisplayed()
                    compose.onNodeWithContentDescription("Copy code").assertIsNotEnabled()

                    gateway.emit(SessionEvent.MessageDelta(close))
                    compose.waitForModel { model.chat.selected.value?.streaming?.value?.text == partial + close }
                    compose.onNodeWithContentDescription("Copy code").performClick()
                    val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
                    compose.runOnIdle {
                        assertEquals(code, clipboard.primaryClip?.getItemAt(0)?.text?.toString())
                    }

                    gateway.emit(SessionEvent.MessageComplete(partial + close, "complete", null, null, null, null, null))
                    compose.waitForModel {
                        model.chat.selected.value?.transcript?.value?.entries?.any {
                            it is ChatMessage && it.text == partial + close
                        } == true
                    }
                    assertEquals(1, compose.onAllNodesWithText("Example").fetchSemanticsNodes().size)
                    compose.onNodeWithText("Formatted").assertIsDisplayed()
                    compose.runOnIdle { clipboard.clearPrimaryClip() }
                    compose.onNodeWithContentDescription("Copy code").performClick()
                    compose.runOnIdle {
                        assertEquals(code, clipboard.primaryClip?.getItemAt(0)?.text?.toString())
                    }
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun aReplyStreamedWithoutItsNewlinesSettlesAsTheGatewayStoredIt() {
        // As the gateway stored it (state.db, a history load): every newline is there.
        val stored = listOf("../../../core", "core")
            .map { java.io.File(it, "tests/fixtures/streamed-reply-stored.md").canonicalFile }
            .first { it.isFile }.readText().trim()
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = StreamingGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(timeoutMillis = 5_000) {
                        compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithContentDescription("New Session").performClick()
                    compose.onNodeWithTag("chat-composer").performTextInput("Is the merge request ready?")
                    compose.onNodeWithContentDescription("Send").performClick()
                    compose.waitForModel { gateway.sent.get() != null }

                    // No delta that was only newlines came: the gateway sends none while no viewer has
                    // taken a delta (`agent/stream_delivery.py` `_fire_stream_delta`).
                    gateway.emit(SessionEvent.MessageStart("table-turn"))
                    stored.split('\n').filter { it.isNotEmpty() }.forEach { gateway.emit(SessionEvent.MessageDelta(it)) }
                    val streamed = stored.replace("\n", "")
                    compose.waitForModel { model.chat.selected.value?.streaming?.value?.text == streamed }
                    assertTrue(ChatMarkdown().update(streamed, final = true).none { it.kind == MarkdownKind.Table })

                    gateway.emit(SessionEvent.MessageComplete(stored, "complete", null, null, null, null, null))
                    compose.waitForModel {
                        model.chat.selected.value?.transcript?.value?.entries?.any { it is ChatMessage && it.text == stored } == true
                    }
                    val blocks = ChatMarkdown().update(stored, final = true)
                    assertEquals(2, blocks.count { it.kind == MarkdownKind.ListItem })
                    assertEquals(6, blocks.single { it.kind == MarkdownKind.Table }.table?.rows?.size)
                    assertEquals(1, compose.onAllNodesWithText("Bindings").fetchSemanticsNodes().size)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class DocumentFixture(private val file: java.io.File) : ContentProvider() {
        override fun onCreate() = true
        override fun getType(uri: Uri) = "text/plain"
        override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?) =
            MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)).apply {
                addRow(arrayOf<Any>("notes.txt", file.length()))
            }

        override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor =
            ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)

        override fun insert(uri: Uri, values: ContentValues?): Uri? = error("Read-only fixture")
        override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int =
            error("Read-only fixture")

        override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = error("Read-only fixture")
    }

    private class SidebarGateway(core: HermesClientInterface, private val extraRows: Int = 0) : HermesClientInterface by core {
        val deleted = CopyOnWriteArrayList<String>()
        val compressed = CopyOnWriteArrayList<String>()
        val unarchived = CopyOnWriteArrayList<String>()
        val sidebarReads = AtomicInteger()
        val projectReads = AtomicInteger()
        val sidebarGate = AtomicReference<CompletableDeferred<Unit>?>()

        override fun setListener(listener: GatewayListener) = Unit
        override fun hasRestAccess(gatewayId: String): Boolean = true
        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun deleteSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
        ): SessionEditOutcome {
            deleted += sessionId
            return SessionEditOutcome(sessionId, null, null, null, listOf(sessionId), false)
        }

        override suspend fun compressSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            focus: String?,
        ): CompressOutcome {
            compressed += "$sessionId:${focus.orEmpty()}"
            return CompressOutcome(sessionId, sessionId, "compressed", 3u, emptyList())
        }

        override suspend fun searchSessions(
            gatewayId: String,
            profile: String?,
            query: String,
            limit: UInt,
        ): List<SessionSearchHit> = listOf(
            SessionSearchHit(
                sessionId = "s-hit",
                profile = profile ?: "work",
                title = "Deploy checklist",
                snippet = "Run the deploy script",
                role = "user",
                lastActive = 500uL,
                startedAt = 400uL,
                model = null,
                source = "gui",
                messageCount = 4u,
                archived = false,
            ),
        )

        override suspend fun archivedSessions(gatewayId: String, profile: String): List<SessionSummary> = listOf(
            SessionSummary(
                sessionId = "s-arch", profile = profile, title = "Archived roadmap",
                updatedAt = 100u, startedAt = 90u, messageCount = 5u, running = false,
                preview = "old notes", model = null, source = "gui", archived = true,
            ),
        )

        override suspend fun setSessionArchived(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            archived: Boolean,
        ): SessionEditOutcome {
            if (!archived) unarchived += sessionId
            return SessionEditOutcome(sessionId, 1, null, archived, emptyList(), false)
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            sidebarReads.incrementAndGet()
            sidebarGate.get()?.await()
            return sidebarRows()
        }

        private fun sidebarRows(): List<ProfileSessions> = listOf(
            ProfileSessions(
                profile = ProfileSummary("work", "Work Profile", true, null, null),
                sessions = listOf(
                    SessionSummary(
                        sessionId = "s-pinned", profile = "work", title = "Pinned architecture",
                        updatedAt = 300u, startedAt = 100u, messageCount = 2u, running = false,
                        preview = "notes", model = null, source = "gui", pinned = true, unread = false,
                    ),
                    SessionSummary(
                        sessionId = "s-unread", profile = "work", title = "Unread review",
                        updatedAt = 200u, startedAt = 100u, messageCount = 3u, running = false,
                        preview = "waiting", model = null, source = "gui", pinned = false, unread = true,
                    ),
                    SessionSummary(
                        sessionId = "s-cron", profile = "work", title = "Price watch · Nov 11 20:10",
                        updatedAt = 150u, startedAt = 150u, messageCount = 1u, running = false,
                        preview = "ok", model = null, source = "cron", pinned = false, unread = false,
                    ),
                ) + List(extraRows) { index ->
                    SessionSummary(
                        "extra-$index", "work", "Fixture chat $index", (90 - index).toULong(),
                        null, 1u, false, null, null, "gui",
                    )
                },
                error = null,
                messaging = listOf(
                    SessionSummary(
                        sessionId = "s-tg", profile = "work", title = "Telegram DM",
                        updatedAt = 250u, startedAt = 100u, messageCount = 1u, running = false,
                        preview = "hi", model = null, source = "telegram",
                    ),
                ),
            ),
        )

        override suspend fun listProjects(gatewayId: String, profile: String?): List<ProjectInfo> {
            projectReads.incrementAndGet()
            return listOf(ProjectInfo("p1", "Android Port", "/srv/android", false, listOf("/srv/android")))
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot = SessionSnapshot(
            sessionId, sessionId, profile ?: "work", false, 1, 1, 1u,
            listOf(TranscriptMessage("assistant", "Opened unread session", null, null, null, null, null, 1, null)),
            emptyList(),
            SessionInfoUpdate(
                null, null, null, null, null, null, null, false,
                if (sessionId.startsWith("extra-")) "Fixture chat ${sessionId.substringAfter('-')}" else "Unread review",
                null, null, null,
            ),
        )
    }

    private class StreamingGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val sent = AtomicReference<String>()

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

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            assertEquals("g1", gatewayId)
            assertEquals("new", sessionId)
            sent.set(text)
            return SubmitReceipt("admission", "queued", "submission", 1)
        }

        fun emit(event: SessionEvent) = listener.onSessionEvent("g1", "new", event)
    }
}
