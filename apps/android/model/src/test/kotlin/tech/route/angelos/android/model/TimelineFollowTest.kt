package tech.route.angelos.android.model

import tech.route.angelos.android.core.TimelineFollowState
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.core.SessionEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TimelineFollowTest {
    private val following = TimelineFollowState(following = true, unseenRows = false)
    private val away = TimelineFollowState(following = false, unseenRows = false)

    private fun scrolled(state: TimelineFollowState, towardEarlier: Boolean, atEnd: Boolean) =
        TimelineFollow.afterUserScroll(state, towardEarlier, atEnd).following

    @Test
    fun anyScrollTowardEarlierMessagesLetsGoEvenNearTheEnd() {
        assertFalse(scrolled(following, towardEarlier = true, atEnd = true))
        assertFalse(scrolled(following, towardEarlier = true, atEnd = false))
        assertFalse(scrolled(away, towardEarlier = true, atEnd = false))
    }

    @Test
    fun onlyAUserScrollThatReachesTheEndTakesFollowingUpAgain() {
        assertFalse(scrolled(away, towardEarlier = false, atEnd = false))
        assertTrue(scrolled(away, towardEarlier = false, atEnd = true))
        assertTrue(scrolled(following, towardEarlier = false, atEnd = false))
    }

    @Test
    fun rowsThatArriveWhileAwayAreUnseenUntilTheReaderComesBack() {
        // Following: new rows are seen as they come.
        assertEquals(following, TimelineFollow.rowsAdded(following))
        // Away: they turn the button into "New messages", and never pull the thread down.
        val unseen = TimelineFollow.rowsAdded(away)
        assertEquals(TimelineFollowState(following = false, unseenRows = true), unseen)
        assertEquals(unseen, TimelineFollow.afterUserScroll(unseen, towardEarlier = true, atEnd = false))
        // The pill, the reader's own scroll to the end or their own message takes them back.
        assertEquals(following, TimelineFollow.jumpedToLatest(unseen))
        assertEquals(following, TimelineFollow.afterUserScroll(unseen, towardEarlier = false, atEnd = true))
        assertEquals(following, TimelineFollow.ownMessageAdded(unseen))
    }

    @Test
    fun theUsersOwnNewMessageIsOwnMessageAddedButNothingElseIs() {
        val state = SessionState(SessionRef("g", "s"), "default")
        assertEquals(null, state.lastLocalPromptId)
        state.apply(SessionEvent.MessageComplete("hi", "complete", null, null, null, null, null))
        state.appendNotice("Queued")
        state.apply(SessionEvent.OtherClientPrompt("peer", "question"))
        assertEquals(null, state.lastLocalPromptId)

        val mine = state.appendUserMessage("question", null)
        assertEquals(mine.id, state.lastLocalPromptId)
        state.prepend(listOf(TranscriptMessage("user", "earlier", null, null, null, null, null, 1, null)), null)
        assertEquals(mine.id, state.lastLocalPromptId)
        state.apply(SessionEvent.MessageComplete("reply", "complete", null, null, null, null, null))
        assertEquals(mine.id, state.lastLocalPromptId)
        state.removeUserMessage(mine)
        assertEquals(null, state.lastLocalPromptId)
    }
}
