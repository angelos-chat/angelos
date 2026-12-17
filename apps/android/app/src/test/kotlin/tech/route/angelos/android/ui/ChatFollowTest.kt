package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ApprovalRequest
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.StreamingMessage
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatFollowTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val history = (1..30).map { ChatMessage(ChatMessage.Role.Assistant, "History $it", id = "history-$it") }

    private fun showTimeline(streaming: MutableStateFlow<StreamingMessage>, transcript: () -> ChatTranscript) {
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        FollowingTimeline(
                            streaming, transcript(), null,
                            Modifier.fillMaxWidth().height(400.dp).testTag("timeline"),
                        )
                    }
                }
            })
        }
    }

    private fun scrollToTheEnd() {
        // A fling may stop short of the end on another density: the user swipes again.
        repeat(4) {
            if (compose.onNodeWithTag("scroll-to-bottom").isDisplayed()) {
                compose.onNodeWithTag("timeline").performTouchInput { swipeUp(durationMillis = 400) }
                compose.waitForIdle()
            }
        }
    }

    @Test
    fun followsNewChunksUntilScrolledUpAndOnlyScrollingBackToTheEndFollowsAgain() {
        val streaming = MutableStateFlow(StreamingMessage("first chunk"))
        showTimeline(streaming) { ChatTranscript(history) }
        compose.onNodeWithText("first chunk").assertIsDisplayed()
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()

        val timeline = compose.onNodeWithTag("timeline")
        timeline.performTouchInput { swipeDown(durationMillis = 450) }
        assertFalse(compose.onNodeWithText("first chunk").isDisplayed())
        streaming.value = StreamingMessage("second chunk")
        compose.waitForIdle()
        assertFalse(compose.onNodeWithText("second chunk").isDisplayed())

        scrollToTheEnd()
        compose.onNodeWithText("second chunk").assertIsDisplayed()
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()
        streaming.value = StreamingMessage("A growing reply\n".repeat(70) + "last chunk")
        compose.onNodeWithText("last chunk", substring = true).assertIsDisplayed()
        assertFalse(compose.onNodeWithText("History 30").isDisplayed())
    }

    @Test
    fun whileFollowingTheNewestTextStaysOnTheSameEdgeAsTheReplyGrows() {
        val streaming = MutableStateFlow(StreamingMessage("paragraph 1"))
        showTimeline(streaming) { ChatTranscript(history) }
        compose.onNodeWithText("paragraph 1").assertIsDisplayed()
        val edge = compose.onNodeWithText("paragraph 1").getBoundsInRoot().bottom
        for (count in 2..14) {
            streaming.value = StreamingMessage((1..count).joinToString("\n\n") { "paragraph $it" })
            compose.waitForIdle()
            compose.onNodeWithText("paragraph $count").assertIsDisplayed()
            assertEquals(edge, compose.onNodeWithText("paragraph $count").getBoundsInRoot().bottom)
        }
    }

    @Test
    fun aShortUpwardDragLetsGoSoTheNextChunkMovesNothingTheUserIsReading() {
        val streaming = MutableStateFlow(StreamingMessage("first chunk"))
        showTimeline(streaming) { ChatTranscript(history) }
        compose.onNodeWithText("first chunk").assertIsDisplayed()

        // About 30 dp up (the touch slop comes off it), slowly and without a fling: well inside the
        // old 72 dp slack that pulled the thread straight back down.
        compose.onNodeWithTag("timeline").performTouchInput {
            down(center)
            repeat(3) { moveBy(Offset(0f, 12.dp.toPx()), delayMillis = 60) }
            advanceEventTime(200)
            up()
        }
        compose.waitForIdle()
        val reading = compose.onNodeWithText("History 30").getBoundsInRoot()

        streaming.value = StreamingMessage("first chunk\nand a second line\nand a third line")
        compose.waitForIdle()
        assertEquals(reading, compose.onNodeWithText("History 30").getBoundsInRoot())
        streaming.value = StreamingMessage("first chunk\n".repeat(30))
        compose.waitForIdle()
        assertEquals(reading, compose.onNodeWithText("History 30").getBoundsInRoot())
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
    }

    @Test
    fun theScrollToBottomButtonShowsOnlyWhenNotFollowingAndFollowsAgainFromTheLastChunk() {
        val streaming = MutableStateFlow(StreamingMessage("first chunk"))
        showTimeline(streaming) { ChatTranscript(history) }
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()

        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
        streaming.value = StreamingMessage("A growing reply\n".repeat(70) + "last chunk")
        compose.waitForIdle()
        assertFalse(compose.onNodeWithText("last chunk", substring = true).isDisplayed())

        compose.onNodeWithTag("scroll-to-bottom").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("last chunk", substring = true).assertIsDisplayed()
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()

        streaming.value = StreamingMessage("A growing reply\n".repeat(70) + "last chunk\n" + "more\n".repeat(20) + "newest chunk")
        compose.onNodeWithText("newest chunk", substring = true).assertIsDisplayed()
    }

    @Test
    fun theUsersOwnMessageBringsThePageBackDownButAReplyDoesNot() {
        val streaming = MutableStateFlow(StreamingMessage())
        var transcript by mutableStateOf(ChatTranscript(history))
        showTimeline(streaming) { transcript }
        compose.onNodeWithText("History 30").assertIsDisplayed()

        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
        val reply = ChatMessage(ChatMessage.Role.Assistant, "Another reply", id = "reply")
        transcript = ChatTranscript(history + reply)
        compose.waitForIdle()
        // A row that arrived while the reader was away turns the arrow into "New messages" (README §2),
        // and never moves the thread.
        compose.onNodeWithTag("new-messages-pill").assertIsDisplayed()
        compose.onNodeWithText("New messages").assertIsDisplayed()
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()
        assertFalse(compose.onNodeWithText("Another reply").isDisplayed())

        transcript = ChatTranscript(history + reply + ChatMessage(ChatMessage.Role.User, "my question", id = "mine"), lastLocalPromptId = "mine")
        compose.waitForIdle()
        compose.onNodeWithText("my question").assertIsDisplayed()
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()
        compose.onNodeWithTag("new-messages-pill").assertDoesNotExist()
    }

    @Test
    fun theNewMessagesPillTakesTheReaderToTheNewestRow() {
        val streaming = MutableStateFlow(StreamingMessage())
        var transcript by mutableStateOf(ChatTranscript(history))
        showTimeline(streaming) { transcript }
        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
        transcript = ChatTranscript(history + ChatMessage(ChatMessage.Role.Assistant, "Fresh reply", id = "fresh"))
        compose.waitForIdle()
        compose.onNodeWithTag("new-messages-pill").assertIsDisplayed().performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Fresh reply").assertIsDisplayed()
        compose.onNodeWithTag("new-messages-pill").assertDoesNotExist()
        compose.onNodeWithTag("scroll-to-bottom").assertDoesNotExist()
    }

    @Test
    fun aHistoryRefreshEndingInSomeoneElsesQuestionDoesNotPullTheReaderAway() {
        val streaming = MutableStateFlow(StreamingMessage())
        var transcript by mutableStateOf(ChatTranscript(history))
        showTimeline(streaming) { transcript }
        compose.onNodeWithText("History 30").assertIsDisplayed()
        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()

        val restored = ChatMessage(ChatMessage.Role.User, "restored question", rowId = 31, id = "restored")
        transcript = ChatTranscript(history + restored)
        compose.onNodeWithTag("new-messages-pill").assertIsDisplayed()
        assertFalse(compose.onNodeWithText("restored question").isDisplayed())
        compose.onNodeWithTag("new-messages-pill").performClick()
        compose.onNodeWithText("restored question").assertIsDisplayed()
        streaming.value = StreamingMessage("Reply\n".repeat(70) + "Last part")
        compose.onNodeWithText("Last part", substring = true).assertIsDisplayed()
    }

    @Test
    fun reopeningAnAlreadyRunningTurnDoesNotReplayTheSendScroll() {
        val streaming = MutableStateFlow(StreamingMessage("Already streaming"))
        val prompt = ChatMessage(ChatMessage.Role.User, "an existing prompt", id = "mine")
        var transcript by mutableStateOf(ChatTranscript(history + prompt, sending = true, lastLocalPromptId = prompt.id))
        showTimeline(streaming) { transcript }
        compose.onNodeWithText("Already streaming").assertIsDisplayed()
        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
        transcript = transcript.copy(entries = transcript.entries + ChatMessage(ChatMessage.Role.User, "peer", id = "other"))
        compose.onNodeWithTag("new-messages-pill").assertIsDisplayed()
        assertFalse(compose.onNodeWithText("peer").isDisplayed())
    }

    private fun showWithComposer(transcript: ChatTranscript, strip: () -> androidx.compose.ui.unit.Dp) {
        val latest = LatestButtonSlot()
        val streaming = MutableStateFlow(StreamingMessage())
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        Column(Modifier.fillMaxSize()) {
                            FollowingTimeline(streaming, transcript, null,
                                Modifier.weight(1f).testTag("timeline"), composerButton = latest)
                            Box(Modifier.fillMaxWidth().height(strip()).testTag("strip"))
                            latest.Overlay(Modifier.align(androidx.compose.ui.Alignment.CenterHorizontally))
                            Box(Modifier.height(ComposerTopInset))
                            Box(Modifier.fillMaxWidth().height(56.dp).testTag("composer"))
                        }
                    }
                }
            })
        }
    }

    @Test
    fun latestButtonShowsPromptDotAndJumpsToOffscreenApproval() {
        val approval = ApprovalRequest(SessionRef("g1", "s1"), "p1", "pwd", "Check folder", listOf("once", "deny"))
        showWithComposer(ChatTranscript(history + approval)) { 0.dp }
        val top = compose.onNodeWithTag("composer").getBoundsInRoot().top
        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        val arrow = compose.onNodeWithTag("scroll-to-bottom").assertIsDisplayed()
        compose.onNodeWithTag("scroll-prompt-dot").assertIsDisplayed()
        assertEquals(top, arrow.getBoundsInRoot().bottom)
        arrow.performTouchInput { click() }
        compose.onNodeWithTag("approval-card").assertIsDisplayed()
    }

    @Test
    fun latestButtonTouchesComposerWithoutMovingTheStripOrComposer() {
        var strip by mutableStateOf(24.dp)
        showWithComposer(ChatTranscript(history)) { strip }
        val top = compose.onNodeWithTag("composer").getBoundsInRoot().top
        val before = compose.onNodeWithTag("strip").getBoundsInRoot()
        compose.onNodeWithTag("timeline").performTouchInput { swipeDown(durationMillis = 450) }
        val button = compose.onNodeWithTag("scroll-to-bottom")
        assertEquals(before, compose.onNodeWithTag("strip").getBoundsInRoot())
        assertEquals(top, compose.onNodeWithTag("composer").getBoundsInRoot().top)
        assertEquals(top, button.assertIsDisplayed().getBoundsInRoot().bottom)
        strip = 0.dp
        assertEquals(top, button.getBoundsInRoot().bottom)
        button.performTouchInput { click() }
        button.assertDoesNotExist()
    }

    @Test
    fun keepsTheEndInViewWhenTheComposerBelowGrows() {
        val streaming = MutableStateFlow(StreamingMessage("newest words"))
        var composer by mutableStateOf(56.dp)
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply {
                setContent {
                    AngelosTheme {
                        Column(Modifier.fillMaxSize()) {
                            FollowingTimeline(streaming, ChatTranscript(history), null, Modifier.weight(1f))
                            Box(Modifier.fillMaxWidth().height(composer))
                        }
                    }
                }
            })
        }
        compose.onNodeWithText("newest words").assertIsDisplayed()
        // A six-line draft, attachments or the keyboard take the space from the timeline.
        composer = 360.dp
        compose.onNodeWithText("newest words").assertIsDisplayed()
    }
}
