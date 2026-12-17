package tech.route.angelos.android.ui

import android.content.ClipboardManager
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatTranscript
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

/**
 * Message actions on a phone (README owner decision, toggle 3): a long press on the owner's bubble
 * opens Copy · Rewind to here… · Branch from here; the reply that ends a turn has an action row,
 * Copy · Retry (newest only) · Branch and its time; no message has an always-visible ⋮.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h720dp")
class ChatMessageMenuTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val mine = ChatMessage(ChatMessage.Role.User, "Plan the move", rowId = 11, id = "mine")
    private val reply = ChatMessage(ChatMessage.Role.Assistant, "Here is the plan", rowId = 12, id = "reply")
    private val rewound = mutableListOf<ChatMessage>()
    private val branched = mutableListOf<ChatMessage>()
    private val retried = mutableListOf<ChatMessage>()

    private fun show(idle: Boolean, vararg entries: TimelineEntry, connected: Boolean = true, working: Boolean = false) {
        val actions = TimelineActions(
            onRewind = { rewound += it },
            onBranch = { branched += it },
            onRetry = { retried += it },
        )
        actions.idle = idle
        actions.connected = connected
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        FollowingTimeline(
                            streaming = MutableStateFlow(StreamingMessage()),
                            transcript = ChatTranscript(entries.toList()),
                            secureInput = null,
                            modifier = Modifier.fillMaxSize(),
                            actions = actions,
                            working = working,
                        )
                    }
                }
            })
        }
        compose.waitForIdle()
    }

    private fun longPressBubble(index: Int = 0) {
        compose.onAllNodesWithTag("user-bubble")[index].performTouchInput { longClick() }
        compose.waitForIdle()
    }

    private fun absent(text: String) = assertTrue("$text is shown", compose.onAllNodesWithText(text).fetchSemanticsNodes().isEmpty())

    private fun count(tag: String) = compose.onAllNodesWithTag(tag).fetchSemanticsNodes().size

    @Test
    fun aLongPressOnTheOwnersBubbleOffersCopyRewindAndBranch() {
        show(true, mine, reply)
        // No always-visible ⋮ on any message.
        assertEquals(0, count("message-menu"))
        longPressBubble()
        compose.onNodeWithTag("message-menu-copy").assertIsDisplayed()
        compose.onNodeWithText("Branch from here").assertIsDisplayed()
        compose.onNodeWithText("Rewind to here…").assertIsDisplayed().performClick()
        assertEquals(listOf(mine), rewound)
        assertTrue(branched.isEmpty())
    }

    @Test
    fun theReplyThatEndsTheTurnHasCopyRetryAndBranchUnderIt() {
        show(true, mine, reply)
        compose.onNodeWithTag("reply-actions").assertIsDisplayed()
        compose.onNodeWithTag("reply-retry").performClick()
        compose.onNodeWithTag("reply-branch").performClick()
        compose.onNodeWithTag("reply-copy").performClick()
        compose.onNodeWithText("Copied").assertIsDisplayed()
        val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
        compose.runOnIdle {
            assertEquals(listOf(reply), retried)
            assertEquals(listOf(reply), branched)
            assertEquals("Here is the plan", clipboard.primaryClip?.getItemAt(0)?.text?.toString())
        }
    }

    @Test
    fun onlyTheNewestReplyOffersRetryAndAReplyMidTurnHasNoRow() {
        val first = reply.copy(id = "first", rowId = 5)
        val midTurn = reply.copy(id = "mid", text = "Let me check", rowId = 7)
        val tool = ToolCall("tool-1", "1", "terminal", """{"command":"ls"}""", status = ToolCall.Status.Completed, reportedDuration = 0.2)
        show(true, mine, first, mine.copy(id = "mine-2", rowId = 6), midTurn, tool, reply)
        // Two turns ended: two rows; the reply before a tool did not end its turn.
        assertEquals(2, count("reply-actions"))
        assertEquals(1, count("reply-retry"))
        assertEquals(2, count("reply-branch"))
    }

    @Test
    fun onlyCopyWhenTheChatIsBusyOrDisconnectedOrTheMessageHasNoRow() {
        show(false, mine, reply)
        longPressBubble()
        compose.onNodeWithTag("message-menu-copy").assertIsDisplayed()
        absent("Rewind to here…")
        absent("Branch from here")
        assertEquals(0, count("reply-retry"))
        assertEquals(0, count("reply-branch"))
        assertEquals(1, count("reply-copy"))
    }

    @Test
    fun disconnectedTheReplyOffersOnlyCopy() {
        show(true, mine, reply, connected = false)
        assertEquals(1, count("reply-copy"))
        assertEquals(0, count("reply-retry"))
        assertEquals(0, count("reply-branch"))
    }

    @Test
    fun aMessageWithoutARowOffersOnlyCopyAndTheNewestReplyStillRetries() {
        show(true, mine.copy(rowId = null), reply.copy(rowId = null))
        longPressBubble()
        compose.onNodeWithTag("message-menu-copy").assertIsDisplayed()
        absent("Rewind to here…")
        absent("Branch from here")
        assertEquals(1, count("reply-retry"))
        assertEquals(0, count("reply-branch"))
    }

    @Test
    fun theLiveTurnHasNoActionRowUntilItEnds() {
        show(true, mine, reply, working = true)
        assertEquals(0, count("reply-actions"))
    }

    @Test
    fun theActionWordsAreAFingerTallAndFitANarrowPhone() {
        show(true, mine, reply)
        for (tag in listOf("reply-copy", "reply-retry", "reply-branch")) {
            val bounds = compose.onNodeWithTag(tag).getBoundsInRoot()
            assertTrue("$tag height ${bounds.height}", bounds.height >= 48.dp)
            assertTrue("$tag inside the 320 dp screen", bounds.right <= 320.dp)
        }
    }
}
