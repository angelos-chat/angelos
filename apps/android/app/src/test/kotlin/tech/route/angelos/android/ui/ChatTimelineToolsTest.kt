package tech.route.angelos.android.ui

import androidx.compose.ui.test.getUnclippedBoundsInRoot
import android.content.ClipboardManager
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.toolPresentation
import tech.route.angelos.android.designsystem.JetBrainsMonoFontFamily
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.SettingsJson
import tech.route.angelos.android.model.StreamingMessage
import tech.route.angelos.android.model.TimelineEntry
import tech.route.angelos.android.model.ToolCall
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatTimelineToolsTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val user = ChatMessage(ChatMessage.Role.User, "Check the server", id = "u1")
    private val reply = ChatMessage(ChatMessage.Role.Assistant, "All done.", id = "a1")

    private fun shell(
        id: String,
        command: String,
        output: String? = """{"output":"ok","exit_code":0}""",
        status: ToolCall.Status = ToolCall.Status.Completed,
        background: Boolean = false,
    ) = ToolCall(
        "tool-$id", id, "terminal",
        """{"command":${SettingsJson.string(command)}${if (background) ""","background":true""" else ""}}""",
        output = output, status = status, reportedDuration = 0.4.takeIf { status == ToolCall.Status.Completed },
    )

    private fun generic(id: String, name: String, arguments: String, output: String?) =
        ToolCall("tool-$id", id, name, arguments, output = output, status = ToolCall.Status.Completed, reportedDuration = 1.2)

    private fun thought(id: String, text: String = "Next, read the file") =
        ChatMessage(ChatMessage.Role.Assistant, "", reasoning = text, id = id)

    private fun show(
        entries: MutableState<List<TimelineEntry>>,
        streaming: StreamingMessage = StreamingMessage(),
        working: Boolean = false,
        statusLine: String? = null,
        wrap: @Composable (@Composable () -> Unit) -> Unit = { it() },
    ) {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        wrap {
                            FollowingTimeline(
                                streaming = MutableStateFlow(streaming),
                                transcript = ChatTranscript(entries.value, statusLine = statusLine),
                                secureInput = null,
                                modifier = Modifier.fillMaxSize(),
                                working = working,
                            )
                        }
                    }
                }
            })
        }
    }

    private fun show(vararg entries: TimelineEntry, streaming: StreamingMessage = StreamingMessage(), working: Boolean = false) =
        show(mutableStateOf(entries.toList()), streaming, working)

    // The core's presentations are made off the main thread.
    private fun waitForText(text: String) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitFor(matcher: SemanticsMatcher, unmerged: Boolean = false) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodes(matcher, useUnmergedTree = unmerged).fetchSemanticsNodes().isNotEmpty()
    }

    private fun count(tag: String) = compose.onAllNodesWithTag(tag).fetchSemanticsNodes().size

    private fun absent(text: String) =
        compose.onAllNodesWithText(text, substring = true, useUnmergedTree = true).fetchSemanticsNodes().isEmpty()

    private fun layout(node: SemanticsNodeInteraction): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        val semantics = node.fetchSemanticsNode()
        compose.runOnIdle { assertTrue(semantics.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
        return layouts.single()
    }

    private fun assertCode(node: SemanticsNodeInteraction) {
        val input = layout(node.assertIsDisplayed()).layoutInput
        // Markdown code is set in the bundled JetBrains Mono; tool cards keep the platform monospace.
        assertTrue(
            "code is monospaced: ${input.style.fontFamily}",
            input.style.fontFamily == JetBrainsMonoFontFamily || input.style.fontFamily == FontFamily.Monospace,
        )
        assertEquals(TextDirection.Ltr, input.style.textDirection)
    }

    @Test
    fun aUsersMessageIsPlainTextAsTypedAndARepliesCodeIsMonospaced() {
        // README §2 User message: what the owner typed is what they see (no Markdown).
        val typed = "**Mon 23 Nov, 14:30**\nSee `[BLOG LINK]`"
        val pasted = ChatMessage(ChatMessage.Role.User, typed, id = "u-md")
        val answer = ChatMessage(ChatMessage.Role.Assistant, "Run it:\n```sh\nls -la\n```", id = "a-md")
        show(pasted, answer)
        waitForText(typed)
        compose.onNodeWithTag("user-bubble").assertIsDisplayed()
        // The reply's code block: its language and Copy in the header, the code in JetBrains Mono.
        assertCode(compose.onNodeWithText("ls -la", useUnmergedTree = true))
        compose.onNodeWithTag("markdown-code-language", useUnmergedTree = true).assertTextEquals("sh")
        compose.onNodeWithContentDescription("Copy code").assertIsDisplayed()
    }

    @Test
    fun aRunShowsItsStepCountAndOpensToEveryStepInTheSameCard() {
        show(
            user,
            shell("1", "ls /srv"), thought("r1"), shell("2", "cat /srv/a"),
            generic("3", "read_file", """{"path":"/srv/b"}""", """{"content":"b"}"""),
            reply,
        )
        waitForText("3 steps")

        // Collapsed: the latest step's title and what it worked on, no rows.
        val header = compose.onNodeWithText("3 steps")
        header.assert(hasText("Read file")).assert(hasText("/srv/b")).assert(hasStateDescription("Collapsed"))
            .assertHeightIsAtLeast(48.dp)
        assertEquals(0, count("tool-step"))

        header.performClick()
        header.assert(hasStateDescription("Expanded"))
        // Every call is a row of the one card, with the thought between them as a row too.
        assertEquals(3, count("tool-step"))
        assertEquals(1, count("tool-step-thought"))
        assertEquals(1, count("tool-group"))
        assertEquals(0, count("tool-card"))
        compose.onNodeWithText("Thought").assertIsDisplayed()
        assertTrue(absent("Next, read the file"))
    }

    @Test
    fun aLoneCallIsOneCardThatOpensToItsMonospacedCommandAndOutput() {
        show(user, shell("1", "ls -la /srv/app", """{"output":"total 8\na.txt","exit_code":0}"""))
        waitFor(hasText("$ ls -la /srv/app"), unmerged = true)
        assertEquals(1, count("tool-card"))
        assertEquals(0, count("tool-group"))
        // Collapsed: the command as a monospaced line, not the output.
        assertCode(compose.onNodeWithText("$ ls -la /srv/app", useUnmergedTree = true))
        assertTrue(absent("a.txt"))

        compose.onNodeWithText("Ran a command").assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithTag("tool-command").assertIsDisplayed()
        // README §2: the command block reads `$ …`.
        assertCode(compose.onNodeWithText("$ ls -la /srv/app", useUnmergedTree = true))
        assertCode(compose.onNodeWithText("total 8\na.txt", useUnmergedTree = true))
        // The command shows once, and a command is never repeated as raw arguments.
        assertEquals(
            1, compose.onAllNodesWithText("ls -la /srv/app", substring = true, useUnmergedTree = true).fetchSemanticsNodes().size,
        )
        assertTrue(compose.onAllNodesWithText("Arguments").fetchSemanticsNodes().isEmpty())

        compose.onNodeWithContentDescription("Copy Output").performClick()
        val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
        compose.runOnIdle { assertEquals("total 8\na.txt", clipboard.primaryClip?.getItemAt(0)?.text?.toString()) }
    }

    @Test
    fun aGenericToolReadsAsWordsAndShowsItsArgumentsOnceBehindTheirRow() {
        show(
            user,
            generic(
                "1", "vision_analyze", """{"image_url":"/tmp/shot.png","question":"What is on screen?"}""",
                """{"success":true,"analysis":"A chat thread"}""",
            ),
        )
        waitForText("Analyze image")
        assertTrue(absent("vision_analyze"))
        compose.onNodeWithText("/tmp/shot.png · What is on screen?", useUnmergedTree = true).assertIsDisplayed()

        compose.onNodeWithText("Analyze image").performClick()
        waitFor(hasTestTag("tool-output"))
        compose.onNodeWithTag("tool-output").assertIsDisplayed()
        assertCode(compose.onNodeWithText("A chat thread", substring = true, useUnmergedTree = true))
        val raw = "\"image_url\" : \"/tmp/shot.png\""
        assertTrue(absent(raw))
        compose.onNodeWithText("Arguments").assert(hasStateDescription("Collapsed")).assertHeightIsAtLeast(48.dp)
            .performClick()
        assertEquals(1, compose.onAllNodesWithText(raw, substring = true, useUnmergedTree = true).fetchSemanticsNodes().size)
    }

    @Test
    fun reasoningIsFoldedAndShowsOnlyItsLatestLineWhileItStreams() {
        show(
            user,
            ChatMessage(ChatMessage.Role.Assistant, "Done.", reasoning = "Plan the change\nCheck the tests", id = "a1"),
            user.copy(id = "u2"),
            streaming = StreamingMessage(reasoning = "First look at the files\nThen compare outputs"),
            working = true,
        )
        compose.onNodeWithText("Thought").assert(hasStateDescription("Collapsed"))
        assertTrue(absent("Plan the change"))


        // Each response has its own owner header. Streaming reasoning keeps its label.
        compose.onNodeWithText("Thinking").assertIsDisplayed()
        compose.onNodeWithTag("reasoning-latest", useUnmergedTree = true).assertTextEquals("Then compare outputs")
        assertTrue(absent("First look at the files"))
        assertTrue(absent("typing…"))
        assertEquals(2, count("turn-header"))
        assertEquals(0, count("thinking-row"))

        compose.onNodeWithText("Thought").performClick()
        compose.onNodeWithText("Plan the change\nCheck the tests").assertIsDisplayed()
    }

    @Test
    fun assistantTextStartsAtTheOwnerHeaderMargin() {
        show(user, reply)
        val header = compose.onNodeWithTag("turn-header").getUnclippedBoundsInRoot()
        val body = compose.onNodeWithText("All done.", useUnmergedTree = true).getUnclippedBoundsInRoot()
        assertTrue(body.top >= header.bottom)
        assertEquals(header.left.value, body.left.value, 1f)
    }

    @Test
    fun theTurnShowsThinkingUntilARunOfToolsStandsForIt() {
        val entries = mutableStateOf<List<TimelineEntry>>(listOf(user))
        show(entries, working = true, statusLine = "Preparing terminal…")
        // Loading and the elapsed clock share the owner header.
        compose.onNodeWithTag("thinking-row").assertIsDisplayed()
        compose.onNodeWithContentDescription("Thinking").assertIsDisplayed()
        compose.onNodeWithText("Preparing terminal…", useUnmergedTree = true).assertIsDisplayed()
        assertEquals(1, count("turn-header"))

        compose.runOnIdle { entries.value = listOf(user, shell("1", "ls"), shell("2", "pwd")) }
        waitForText("2 steps")
        assertEquals(0, count("thinking-row"))
        // The run the turn ends on stays live and carries the status line in place of its title.
        compose.onNode(hasText("2 steps") and hasText("Preparing terminal…")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Running"), useUnmergedTree = true).assertExists()
        // One header above the entire tool run.
        assertEquals(1, count("turn-header"))
    }

    @Test
    fun failedAndInterruptedCallsSayWhatHappened() {
        show(
            user,
            shell("1", "false", """{"output":"","exit_code":2,"error":null}"""),
            reply,
            shell("2", "sleep 100", null, status = ToolCall.Status.Interrupted),
            reply.copy(id = "a2"),
            shell("3", "true"), shell("4", "grep x f", """{"output":"","exit_code":1}"""),
        )
        // README §2: failed "exit 2 · 0.4s" by the WARNING triangle; stopped, "Stopped" and no tint; a run
        // with a failed step, "1 failed" and its total.
        val failed = hasText("exit 2", substring = true) and hasContentDescription("Failed")
        val interrupted = hasText("$ sleep 100") and hasContentDescription("Stopped")
        val withErrors = hasText("2 steps") and hasText("1 failed", substring = true) and hasContentDescription("1 failed")
        listOf(failed, interrupted, withErrors).forEach { waitFor(it) }

        compose.onNode(failed).assertIsDisplayed().performClick()
        compose.onNodeWithText("Exited with code 2.", useUnmergedTree = true).assertIsDisplayed()
        compose.onNode(interrupted).assertExists()
        compose.onNode(withErrors).assertExists()
    }

    @Test
    fun aRunGrowsInPlaceWithoutFoldingWhatTheReaderOpened() {
        val entries = mutableStateOf<List<TimelineEntry>>(listOf(user, shell("1", "ls")))
        show(entries, working = true)
        waitFor(hasText("$ ls"))
        compose.onNodeWithText("Ran a command").performClick()
        compose.onNodeWithTag("tool-command").assertIsDisplayed()

        compose.runOnIdle {
            entries.value = entries.value + thought("r1") + shell("2", "pwd", null, ToolCall.Status.Running)
        }
        waitForText("2 steps")
        compose.onNodeWithText("2 steps").assert(hasStateDescription("Expanded"))
        compose.onNodeWithTag("tool-command").assertIsDisplayed()

        compose.runOnIdle { entries.value = entries.value + shell("3", "whoami", null, ToolCall.Status.Running) }
        waitForText("3 steps")
        compose.onNodeWithText("3 steps").assert(hasStateDescription("Expanded"))
        assertEquals(3, count("tool-step"))
        assertEquals(1, count("tool-group"))
    }

    @Test
    @Config(qualifiers = "w320dp-h720dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun nothingOverflowsANarrowPhoneAtDoubleTextSizeOrRightToLeft() {
        var direction by mutableStateOf(LayoutDirection.Ltr)
        var scale by mutableStateOf(1f)
        val long = "set -u; N=\"\$HOME/.hermes/cache/scratch/chat-layout/emulator-node.py\"; " + "x".repeat(160)
        val entries = mutableStateOf<List<TimelineEntry>>(
            listOf(
                user,
                shell("1", long, """{"output":${SettingsJson.string("line ".repeat(80))},"exit_code":3}"""),
                generic("2", "mcp_an_extremely_long_tool_identifier_for_titles", """{"q":"${"word ".repeat(40)}"}""", null),
                shell("3", "npm run dev", """{"output":"started","session_id":"proc_42","exit_code":0}""", background = true),
            ),
        )
        show(entries, wrap = { content ->
            val density = LocalDensity.current.density
            CompositionLocalProvider(
                LocalLayoutDirection provides direction,
                LocalDensity provides Density(density, fontScale = scale),
            ) { content() }
        })
        waitFor(hasText("3 steps") and hasText("Started a background command"))
        compose.onNodeWithText("3 steps").performClick()
        compose.onNodeWithText("Ran a command").performClick()
        compose.onNodeWithTag("tool-command").assertIsDisplayed()

        assertNoOverflow("LTR 1×")
        compose.runOnIdle { scale = 2f }
        assertNoOverflow("LTR 2×")
        compose.runOnIdle { direction = LayoutDirection.Rtl }
        assertNoOverflow("RTL 2×")
        // The code keeps reading left to right in a right-to-left interface.
        val code = layout(compose.onNodeWithText("$ $long", useUnmergedTree = true)).layoutInput
        assertEquals(LayoutDirection.Ltr, code.layoutDirection)
        assertEquals(TextDirection.Ltr, code.style.textDirection)
    }

    @Test
    fun localizedTitlesKeepTheCoresEnglish() {
        val resources = compose.activity.resources
        fun core(name: String, arguments: String, output: String?, running: Boolean) =
            toolPresentation(name, arguments, null, output, running).title

        assertEquals(core("terminal", "{}", null, true), resources.getString(R.string.chat_tool_running_command))
        assertEquals(core("terminal", "{}", """{"output":"x"}""", false), resources.getString(R.string.chat_tool_ran_command))
        assertEquals(
            core("terminal", """{"background":true}""", """{"session_id":"p1"}""", false),
            resources.getString(R.string.chat_tool_started_background),
        )
        assertEquals(core("execute_code", "{}", null, true), resources.getString(R.string.chat_tool_running_code))
        assertEquals(core("execute_code", "{}", null, false), resources.getString(R.string.chat_tool_ran_code))
    }

    /** Every node lies within the screen's width, except what scrolls sideways on purpose (code). */
    private fun assertNoOverflow(label: String) {
        compose.waitForIdle()
        val root = compose.onRoot(useUnmergedTree = true).fetchSemanticsNode()
        val width = root.size.width
        fun visit(node: SemanticsNode) {
            val left = node.positionInRoot.x
            val right = left + node.size.width
            assertTrue(
                "$label: ${node.config} spans $left..$right of $width",
                left >= -1f && right <= width + 1f,
            )
            if (SemanticsProperties.HorizontalScrollAxisRange in node.config) return
            node.children.forEach(::visit)
        }
        visit(root)
    }
}
