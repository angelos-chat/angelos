package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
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
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.ClarifyPrompt
import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.core.approvalCommandFoldedLines
import tech.route.angelos.android.designsystem.JetBrainsMonoFontFamily
import tech.route.angelos.android.model.ApprovalRequest
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.ClarifyRequest
import tech.route.angelos.android.model.PromptAnswer
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.StreamingMessage
import tech.route.angelos.android.model.TimelineEntry
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatPromptCardsTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val ref = SessionRef("g1", "s1")

    // MARK: - Through the model

    @Test
    fun anApprovalIsAnsweredFromTheChatOnceWithTheTappedChoice() = withApp { gateway ->
        gateway.emit(SessionEvent.ApprovalRequested(
            ApprovalPrompt("p1", 1, "rm -rf build", "Clean the build folder", listOf("once", "session", "always", "deny"), false),
        ))
        waitForText("Approval required")
        compose.onNodeWithText("Clean the build folder").assertIsDisplayed()
        // README §2: the command reads `$ …`.
        assertCode(compose.onNodeWithText("$ rm -rf build", useUnmergedTree = true))
        // One button per choice, in the phones' 2 × 2 grid order (core rule R8): Reject · Allow once /
        // Allow for session · Always allow.
        val choices = compose.onAllNodes(tagPrefix("approval-choice-")).fetchSemanticsNodes()
        assertEquals(listOf("deny", "once", "session", "always"), choices.map { it.config[SemanticsProperties.TestTag].removePrefix("approval-choice-") })
        assertEquals(
            listOf("Reject", "Allow once", "Allow for session", "Always allow"),
            choices.map { node -> node.config[SemanticsProperties.Text].joinToString { it.text } },
        )

        val gate = CompletableDeferred<Unit>()
        gateway.gate = gate
        compose.onNodeWithTag("approval-choice-session").performClick()
        compose.waitForModel { gateway.approvals.isNotEmpty() }
        // While it is on its way the card waits: no second answer can go.
        compose.onNodeWithText("Sending your answer…").assertIsDisplayed()
        listOf("once", "session", "always", "deny").forEach { compose.onNodeWithTag("approval-choice-$it").assertIsNotEnabled() }
        compose.onNodeWithTag("approval-choice-once").performClick()

        gate.complete(Unit)
        waitForText("Allowed for this session")
        assertEquals(listOf("p1 session"), gateway.approvals)
        assertEquals(0, compose.onAllNodes(tagPrefix("approval-choice-")).fetchSemanticsNodes().size)
    }

    @Test
    fun aClarifyCardSendsEachQuestionsAnswerAndAQuickPickAtOnce() = withApp { gateway ->
        gateway.emit(SessionEvent.ClarifyRequested(ClarifyPrompt(
            "c1",
            listOf(
                ClarifyQuestion("region", "Which region?", listOf("eu", "us"), false),
                ClarifyQuestion("note", "Anything else?", emptyList(), false),
                ClarifyQuestion("parts", "What to clear?", listOf("logs", "cache", "tmp"), true),
            ),
            true, emptyMap(), false,
        )))
        waitForText("Hermes needs more information")
        compose.onNodeWithText("3 questions").assertIsDisplayed()
        compose.onNodeWithTag("clarify-submit").assertIsNotEnabled()
        compose.onNodeWithTag("clarify-choice-region-eu").performClick()
        compose.onNodeWithTag("clarify-text-note").performTextInput("Keep the database")
        compose.onNodeWithText("cache").performClick()
        compose.onNodeWithText("logs").performClick()
        compose.onNodeWithTag("clarify-submit").assertIsEnabled().performClick()
        compose.waitForModel { gateway.clarifies.isNotEmpty() }
        // Multi-select answers keep the gateway's order.
        assertEquals(listOf("c1 {region=eu, note=Keep the database, parts=logs, cache}"), gateway.clarifies)
        waitForText("Answered: eu; Keep the database; logs, cache")

        // One single-choice question: the chip is the answer.
        gateway.emit(SessionEvent.ClarifyRequested(ClarifyPrompt(
            "c2", listOf(ClarifyQuestion("go", "Deploy now?", listOf("yes", "no"), false)), false, emptyMap(), false,
        )))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("clarify-choice-go-yes").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(0, compose.onAllNodesWithTag("clarify-submit").fetchSemanticsNodes().size)
        compose.onNodeWithTag("clarify-choice-go-yes").performClick()
        compose.waitForModel { gateway.clarifies.size == 2 }
        assertEquals("c2 {go=yes}", gateway.clarifies.last())

        // "Other…" takes a typed answer instead.
        gateway.emit(SessionEvent.ClarifyRequested(ClarifyPrompt(
            "c3", listOf(ClarifyQuestion("when", "When?", listOf("now", "later"), false)), false, emptyMap(), false,
        )))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("clarify-other-when").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("clarify-other-when").performClick()
        compose.onNodeWithTag("clarify-text-when").performTextInput("After the backup")
        compose.onNodeWithTag("clarify-submit").performClick()
        compose.waitForModel { gateway.clarifies.size == 3 }
        assertEquals("c3 {when=After the backup}", gateway.clarifies.last())

        // Skip answers nothing.
        gateway.emit(SessionEvent.ClarifyRequested(ClarifyPrompt(
            "c4", listOf(ClarifyQuestion("why", "Why?", emptyList(), false)), false, emptyMap(), false,
        )))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("clarify-text-why").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("clarify-skip").performClick()
        compose.waitForModel { gateway.clarifies.size == 4 }
        assertEquals("c4 null", gateway.clarifies.last())
        waitForText("Skipped")
    }

    // MARK: - The cards alone

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun longClarifyAnswerEllipsizesInsideTheCard() {
        val answer = "Hermes agent/profile (bot interno) · " + "development scheme ".repeat(12).trim()
        val request = ClarifyRequest(
            ref, "c1", listOf(ClarifyQuestion("note", "Which profile?", emptyList(), false)),
            batch = false, resolution = ClarifyRequest.Resolution.Submitted(mapOf("note" to answer)),
        )
        show(listOf(request), TimelineActions())
        val node = compose.onNodeWithText("Answered: $answer", useUnmergedTree = true).fetchSemanticsNode()
        val layouts = mutableListOf<TextLayoutResult>()
        compose.runOnIdle { assertTrue(node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
        assertEquals(1, layouts.single().lineCount)
        assertTrue(layouts.single().isLineEllipsized(0))
        assertNoOverflow("settled answer")
    }

    @Test
    fun aFailedAnswerSaysSoAndRetriesTheSameChoice() {
        val approved = CopyOnWriteArrayList<String>()
        val answers = MutableStateFlow<Map<String, PromptAnswer>>(mapOf("approval-p1" to PromptAnswer.Failed("Timed out", choice = "once")))
        val actions = TimelineActions(promptAnswers = answers, onApprove = { _, choice -> approved += choice })
        show(listOf(approval("p1")), actions)
        compose.onNodeWithText("Your answer was not sent. Timed out").assertIsDisplayed()
        compose.onNodeWithTag("approval-choice-once").assertIsEnabled()
        compose.onNodeWithTag("prompt-retry").performClick()
        assertEquals(listOf("once"), approved)
    }

    @Test
    fun answersTheGatewayHoldsAreReadOnlyAndNothingAnswersOffline() {
        val sent = CopyOnWriteArrayList<Map<String, String>?>()
        val actions = TimelineActions(onClarify = { _, answers -> sent += answers })
        val clarify = ClarifyRequest(
            ref, "c1",
            listOf(
                ClarifyQuestion("region", "Which region?", listOf("eu", "us"), false),
                ClarifyQuestion("note", "Anything else?", emptyList(), false),
            ),
            batch = true, locked = mapOf("region" to "us"),
        )
        show(listOf(clarify, approval("p1")), actions)
        compose.onNodeWithText("us").assertIsDisplayed()
        assertEquals(0, compose.onAllNodesWithTag("clarify-choice-region-eu").fetchSemanticsNodes().size)
        compose.onNodeWithTag("clarify-text-note").performTextInput("No")
        compose.onNodeWithTag("clarify-submit").performClick()
        assertEquals(listOf(mapOf("region" to "us", "note" to "No")), sent.toList())

        compose.runOnIdle { actions.connected = false }
        compose.onNodeWithTag("approval-choice-once").assertIsNotEnabled()
        compose.onNodeWithTag("clarify-skip").assertIsNotEnabled()
    }

    @Test
    fun aWaitingPromptScrolledAwayDotsTheScrollArrow() {
        // No bar over the composer any more; the scroll arrow wears an amber dot
        // while one of the chat's own prompts is out of view (vector 7).
        val history = (1..30).map { ChatMessage(ChatMessage.Role.Assistant, "Line $it of a long reply", id = "a$it") }
        show(listOf(ChatMessage(ChatMessage.Role.User, "Clean up", id = "u1"), approval("p1")) + history, TimelineActions())
        // The chat follows its end, so the card is out of view; a slow, short drag leaves the end.
        compose.onNodeWithTag("chat-timeline").performTouchInput {
            swipeDown(startY = centerY, endY = centerY + 120f, durationMillis = 800)
        }
        compose.waitForIdle()
        assertTrue(compose.onAllNodesWithTag("approval-card").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
        compose.onNodeWithTag("scroll-prompt-dot").assertIsDisplayed()

        compose.onNodeWithTag("chat-timeline").performScrollToNode(hasTestTag("approval-card"))
        compose.waitForIdle()
        compose.onNodeWithTag("approval-card").assertIsDisplayed()
        compose.onNodeWithTag("scroll-prompt-dot").assertDoesNotExist()
    }

    @Test
    fun aChatOpenedFromItsNoticeBringsThePromptIntoView() {
        // A tap on another chat's notice opens it at the prompt.
        val history = (1..30).map { ChatMessage(ChatMessage.Role.Assistant, "Line $it of a long reply", id = "a$it") }
        val entries = listOf(ChatMessage(ChatMessage.Role.User, "Clean up", id = "u1"), approval("p1")) + history
        var revealed = 0
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        var row by remember { mutableStateOf<String?>("approval-p1") }
                        FollowingTimeline(
                            streaming = MutableStateFlow(StreamingMessage()),
                            transcript = ChatTranscript(entries),
                            secureInput = null,
                            modifier = Modifier.fillMaxSize(),
                            revealRow = row,
                            onRevealed = { revealed++; row = null },
                        )
                    }
                }
            })
        }
        compose.waitForIdle()
        compose.onNodeWithTag("approval-card").assertIsDisplayed()
        assertEquals(1, revealed)
        // It stays where the reader was brought: the thread no longer follows its end.
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
    }

    @Test
    fun aChatOpenedFromItsNoticeAtTheBottomKeepsFollowing() {
        val history = (1..30).map { ChatMessage(ChatMessage.Role.Assistant, "Line $it of a long reply", id = "a$it") }
        val entries = history + listOf(approval("p1"))
        var revealed = 0
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        var row by remember { mutableStateOf<String?>("approval-p1") }
                        FollowingTimeline(
                            streaming = MutableStateFlow(StreamingMessage()),
                            transcript = ChatTranscript(entries),
                            secureInput = null,
                            modifier = Modifier.fillMaxSize(),
                            revealRow = row,
                            onRevealed = { revealed++; row = null },
                        )
                    }
                }
            })
        }
        compose.waitForIdle()
        compose.onNodeWithTag("approval-card").assertIsDisplayed()
        assertEquals(1, revealed)
        // Prompt is at the bottom: auto-follow stays enabled and the scroll arrow stays hidden.
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "w320dp-h720dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun theCardsFitANarrowPhoneAtDoubleTextSizeAndRightToLeft() {
        var direction by mutableStateOf(LayoutDirection.Ltr)
        var scale by mutableStateOf(1f)
        val clarify = ClarifyRequest(
            ref, "c1",
            listOf(
                ClarifyQuestion("region", "Which region should the new deployment use?", listOf("eu-west-1", "us-east-1", "ap-south-1"), false),
                ClarifyQuestion("parts", "What to clear?", listOf("logs", "cache"), true),
                ClarifyQuestion("note", "Anything else?", emptyList(), false),
            ),
            batch = true,
        )
        val long = "find / -name '*.log' -mtime +30 -exec rm -f {} + && " + "x".repeat(120)
        show(
            listOf(approval("p1", command = long), clarify, approval("p2").copy(resolution = "deny")),
            TimelineActions(),
            wrap = { content ->
                val density = LocalDensity.current.density
                CompositionLocalProvider(
                    LocalLayoutDirection provides direction,
                    LocalDensity provides Density(density, fontScale = scale),
                ) { content() }
            },
        )
        assertNoOverflow("LTR 1×")
        compose.runOnIdle { scale = 2f }
        assertNoOverflow("LTR 2×")
        compose.runOnIdle { direction = LayoutDirection.Rtl }
        assertNoOverflow("RTL 2×")
        compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasTestTag("clarify-submit"))
        assertNoOverflow("RTL 2×, the form")
        compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasTestTag("approval-choice-deny"))
        assertNoOverflow("RTL 2×, the choices")
        compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasText("Rejected"))
        compose.onNodeWithText("Rejected").assertIsDisplayed()
    }

    // MARK: - A long command (320dp phone)

    /** 60 lines, one of them very long, ending in a line that only the whole command has. */
    private val longCommand = (1..59).joinToString("\n") { n ->
        "step-$n --target /srv/app/releases/$n " + if (n == 7) "x".repeat(300) else "--verbose"
    } + "\nrm -rf /srv/app/cache # the last line of the command"

    private val longReason =
        "This command deletes files under /srv/app and rewrites the permissions of every directory it touches, " +
            "which cannot be undone, and it runs with the gateway's own privileges on the host."

    private fun str(id: Int, vararg args: Any): String = compose.activity.getString(id, *args)

    private fun bounds(tag: String) = compose.onNodeWithTag(tag).assertIsDisplayed().fetchSemanticsNode().boundsInRoot

    private fun textLayout(tag: String): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        val node = compose.onNodeWithTag(tag, useUnmergedTree = true).fetchSemanticsNode()
        compose.runOnIdle { assertTrue(node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
        return layouts.single()
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aLongCommandIsBoundedAtFirstAndTheReasonTheWholeCommandAndEveryChoiceStayWithinReach() {
        show(listOf(approval("p1", command = longCommand, reason = longReason)), TimelineActions())
        val density = compose.density.density
        val window = compose.onRoot(useUnmergedTree = true).fetchSemanticsNode().size

        // Folded, the card fits the window, header to last choice, with nothing scrolled.
        val card = bounds("approval-card")
        assertTrue("the card $card fits the ${window.height}px window", card.top >= -0.5f && card.bottom <= window.height + 0.5f)
        for (choice in listOf("once", "session", "always", "deny")) {
            val button = bounds("approval-choice-$choice")
            assertTrue("$choice $button is not clipped", button.left >= -0.5f && button.right <= window.width + 0.5f && button.bottom <= window.height + 0.5f)
        }
        val preview = bounds("approval-command").height / density
        val cardDp = card.height / density
        assertTrue("the folded command is bounded and leaves room around the card: command ${preview}dp, card ${cardDp}dp",
            // 460 dp: Google Sans (AngelosTheme) sets the card's text a few dp taller than Roboto did.
            preview <= 160f && cardDp <= 460f)
        compose.onNodeWithText("Approval required").assertIsDisplayed()
        compose.onNodeWithTag("approval-reason", useUnmergedTree = true).assertIsDisplayed()

        // What is shown is the command as sent, not a shortened one; the fold is in the drawing only.
        compose.onNodeWithTag("approval-command-text", useUnmergedTree = true).assertTextEquals("$ $longCommand")
        val folded = textLayout("approval-command-text")
        assertTrue("the command is cut short on screen", folded.hasVisualOverflow)
        assertTrue("to the core's four lines", folded.lineCount <= approvalCommandFoldedLines().toInt())
        compose.onNodeWithTag("approval-expand").assertIsDisplayed()
            .assert(hasText(str(R.string.chat_approval_expand)))
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, str(R.string.chat_approval_state_collapsed)))

        // Expanded, the whole command is laid out, wrapped so no end of a line is out of sight, in a bounded box.
        compose.onNodeWithTag("approval-expand").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("approval-expand")
            .assert(hasText(str(R.string.chat_approval_collapse)))
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, str(R.string.chat_approval_state_expanded)))
        compose.onNodeWithTag("approval-command-text", useUnmergedTree = true).assertTextEquals("$ $longCommand")
        val open = textLayout("approval-command-text")
        assertFalse("nothing of it is cut", open.hasVisualOverflow)
        assertTrue("every line of it is laid out: ${open.lineCount}", open.lineCount >= 60)
        assertTrue("in a box of a bounded height", bounds("approval-command").height <= 320 * density)
        compose.onNodeWithTag("approval-command-box").assert(hasScrollAction())
        compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasTestTag("approval-choice-deny"))
        val deny = bounds("approval-choice-deny")
        assertTrue("Reject $deny is reachable inside the window", deny.bottom <= window.height + 0.5f && deny.top >= -0.5f)

        compose.onNodeWithTag("approval-expand").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("approval-expand").assert(hasText(str(R.string.chat_approval_expand)))
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun everyExplicitChoiceStillAnswersItsOwnRequestAndFoldingAnswersNothing() {
        val approved = CopyOnWriteArrayList<String>()
        val actions = TimelineActions(onApprove = { request, choice -> approved += "${request.promptId} $choice" })
        show(listOf(approval("p1", command = longCommand, reason = longReason)), actions)

        // Neither the fold, the unfold, nor a tap on the command answers: only a tapped choice does.
        // (A long press would start text selection, whose magnifier needs a Surface Robolectric does not give.)
        compose.onNodeWithTag("approval-expand").performClick()
        compose.onNodeWithTag("approval-expand").performClick()
        compose.onNodeWithTag("approval-command-text", useUnmergedTree = true).performClick()
        assertEquals(emptyList<String>(), approved.toList())
        // The strongest options are not what the card leans on: nothing is focused, the first allowing choice is the prominent one.
        for (choice in listOf("once", "session", "always", "deny")) compose.onNodeWithTag("approval-choice-$choice").assertIsNotFocused()

        // Each button answers once, with its own word, in the gateway's order.
        for (choice in listOf("once", "session", "always", "deny")) {
            compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasTestTag("approval-choice-$choice"))
            compose.onNodeWithTag("approval-choice-$choice").assertHasClickAction().performClick()
        }
        assertEquals(listOf("p1 once", "p1 session", "p1 always", "p1 deny"), approved.toList())
        // Words as the gateway offered them, in the phones' grid order (core rule R8).
        assertEquals(
            listOf("Reject", "Allow once", "Allow for session", "Always allow"),
            compose.onAllNodes(tagPrefix("approval-choice-")).fetchSemanticsNodes()
                .map { node -> node.config[SemanticsProperties.Text].joinToString { it.text } },
        )
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aShortCommandHasNothingToFoldAndKeepsItsLook() {
        show(listOf(approval("p1")), TimelineActions())
        assertEquals("nothing to unfold", 0, compose.onAllNodesWithTag("approval-expand").fetchSemanticsNodes().size)
        compose.onNodeWithTag("approval-command-text", useUnmergedTree = true).assertTextEquals("$ rm -rf build")
        assertCode(compose.onNodeWithText("$ rm -rf build", useUnmergedTree = true))
        listOf("once", "session", "always", "deny").forEach { compose.onNodeWithTag("approval-choice-$it").assertIsDisplayed() }
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aLongCommandAtDoubleTextSizeNeverRunsPastTheEdgeFoldedOrOpenLeftToRightOrRightToLeft() {
        var direction by mutableStateOf(LayoutDirection.Ltr)
        show(
            listOf(approval("p1", command = longCommand, reason = longReason)),
            TimelineActions(),
            wrap = { content ->
                val density = LocalDensity.current.density
                CompositionLocalProvider(
                    LocalLayoutDirection provides direction,
                    LocalDensity provides Density(density, fontScale = 2f),
                ) { content() }
            },
        )
        assertNoOverflow("folded, LTR, 2×")
        compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasTestTag("approval-expand"))
        compose.onNodeWithTag("approval-expand").performClick()
        assertNoOverflow("open, LTR, 2×")
        compose.runOnIdle { direction = LayoutDirection.Rtl }
        assertNoOverflow("open, RTL, 2×")
        compose.onNode(hasTestTag("chat-timeline")).performScrollToNode(hasTestTag("approval-choice-deny"))
        val window = compose.onRoot(useUnmergedTree = true).fetchSemanticsNode().size
        val deny = bounds("approval-choice-deny")
        assertTrue("Reject $deny inside the ${window.width}x${window.height} window", deny.right <= window.width + 0.5f && deny.left >= -0.5f)
    }

    // MARK: - Harness

    private fun approval(id: String, command: String = "rm -rf build", reason: String = "Clean the build") =
        ApprovalRequest(ref, id, command, reason, listOf("once", "session", "always", "deny"))

    private fun tagPrefix(prefix: String) = SemanticsMatcher("tag starts with $prefix") {
        it.config.getOrElseNullable(SemanticsProperties.TestTag) { null }?.startsWith(prefix) == true
    }

    private fun waitForText(text: String) = compose.waitUntil(5_000) {
        compose.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().isNotEmpty()
    }

    private fun assertCode(node: SemanticsNodeInteraction) {
        val layouts = mutableListOf<TextLayoutResult>()
        val semantics = node.assertIsDisplayed().fetchSemanticsNode()
        compose.runOnIdle { assertTrue(semantics.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
        val input = layouts.single().layoutInput
        // README §1: commands are set in JetBrains Mono.
        assertEquals(JetBrainsMonoFontFamily, input.style.fontFamily)
        assertEquals(TextDirection.Ltr, input.style.textDirection)
    }

    private fun show(
        entries: List<TimelineEntry>,
        actions: TimelineActions,
        wrap: @Composable (@Composable () -> Unit) -> Unit = { it() },
    ) {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        wrap {
                            FollowingTimeline(
                                streaming = MutableStateFlow(StreamingMessage()),
                                transcript = ChatTranscript(entries),
                                secureInput = null,
                                modifier = Modifier.fillMaxSize(),
                                actions = actions,
                            )
                        }
                    }
                }
            })
        }
        compose.waitForIdle()
    }

    /** Every node lies within the screen's width, except what scrolls sideways on purpose (code). */
    private fun assertNoOverflow(label: String) {
        compose.waitForIdle()
        val root = compose.onRoot(useUnmergedTree = true).fetchSemanticsNode()
        val width = root.size.width
        fun visit(node: SemanticsNode) {
            val left = node.positionInRoot.x
            val right = left + node.size.width
            assertTrue("$label: ${node.config} spans $left..$right of $width", left >= -1f && right <= width + 1f)
            if (SemanticsProperties.HorizontalScrollAxisRange in node.config) return
            node.children.forEach(::visit)
        }
        visit(root)
    }

    private fun withApp(block: (PromptGateway) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = PromptGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty() }
                    compose.runOnUiThread { model.chat.openSession("g1", "new", "default") }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
                    gateway.emit(SessionEvent.MessageStart("turn"))
                    block(gateway)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class PromptGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val approvals = CopyOnWriteArrayList<String>()
        val clarifies = CopyOnWriteArrayList<String>()
        @Volatile var gate: CompletableDeferred<Unit>? = null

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

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean) =
            SessionSnapshot(
                sessionId, sessionId, profile ?: "default", false, 1, 1, 0u, emptyList(), emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, null, null, null, null, null),
            )

        override suspend fun respondApproval(gatewayId: String, sessionId: String, promptId: String, choice: String, executionGeneration: Long?): String {
            approvals += "$promptId $choice"
            gate?.await()
            return "resolved"
        }

        override suspend fun respondClarify(gatewayId: String, sessionId: String, requestId: String, answers: Map<String, String>?) {
            clarifies += "$requestId $answers"
            gate?.await()
        }

        fun emit(event: SessionEvent) = listener.onSessionEvent("g1", "new", event)
    }
}
