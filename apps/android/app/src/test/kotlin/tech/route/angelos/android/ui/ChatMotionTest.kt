package tech.route.angelos.android.ui

import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.Notice
import tech.route.angelos.android.model.TimelineEntry
import tech.route.angelos.android.model.ToolCall
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Spec §7.6, §7.7, §7.9: what moves in the thread, once, and what never does. */
class ChatMotionTest {
    private fun user(id: String) = ChatMessage(ChatMessage.Role.User, "hi", id = id)
    private fun reply(id: String) = ChatMessage(ChatMessage.Role.Assistant, "hello", id = id)
    private fun tool(id: String) = ToolCall(id, id, "terminal", "{}")

    @Test
    fun theHistoryTheChatOpensWithArrivesStill() {
        val arrivals = TimelineArrivals()
        arrivals.update(listOf(user("u1"), reply("a1"), tool("t1")))
        assertNull(arrivals.take("u1"))
        assertNull(arrivals.take("a1"))
        assertNull(arrivals.take("t1"))
    }

    @Test
    fun aSentMessageSpringsUpAndHermesWorkRisesOnce() {
        val arrivals = TimelineArrivals()
        val history = listOf<TimelineEntry>(user("u1"), reply("a1"))
        arrivals.update(history)
        arrivals.update(history + user("u2"))
        assertEquals(Arrival.Sent, arrivals.take("u2"))
        assertNull("taken once: scrolled back into view it stays still", arrivals.take("u2"))

        arrivals.update(history + user("u2") + tool("t2") + Notice(Notice.Kind.Info, "note", id = "n2"))
        assertEquals(Arrival.Rise, arrivals.take("t2"))
        assertEquals(Arrival.Rise, arrivals.take("n2"))
    }

    @Test
    fun aReplyThatStreamedIsAlreadyOnScreen() {
        val arrivals = TimelineArrivals()
        arrivals.update(listOf(user("u1")))
        arrivals.update(listOf(user("u1"), reply("a1")))
        assertNull(arrivals.take("a1"))
    }

    @Test
    fun aReloadARewindOrALateHistoryMovesNothing() {
        val arrivals = TimelineArrivals()
        arrivals.update(listOf(user("u1"), reply("a1")))
        // Replaced, not appended: a reload with other ids.
        arrivals.update(listOf(user("x1"), reply("x2"), user("x3")))
        assertNull(arrivals.take("x3"))
        // A rewind shortens the list.
        arrivals.update(listOf(user("x1")))
        // The live history landing after an empty or cached copy: many rows at once.
        arrivals.update(listOf(user("x1"), reply("y1"), user("y2"), reply("y3"), user("y4")))
        assertNull(arrivals.take("y2"))
        assertNull(arrivals.take("y4"))
    }

    @Test
    fun anArrivalNoRowTookIsDroppedOnceNewerRowsComeOrTheListIsReplaced() {
        val arrivals = TimelineArrivals()
        arrivals.update(listOf(user("u1")))
        // Two calls in one run: the run's row claims its calls, but a call joining a run already
        // drawn has no row of its own to take it.
        arrivals.update(listOf(user("u1"), tool("t1"), tool("t2")))
        arrivals.update(listOf(user("u1"), tool("t1"), tool("t2"), user("u2"), reply("a2"), tool("t3")))
        assertNull("no longer among the newest rows", arrivals.take("t1"))
        assertNull(arrivals.take("t2"))
        assertEquals(Arrival.Sent, arrivals.take("u2"))
        assertEquals(Arrival.Rise, arrivals.take("t3"))

        // A reload replaces the list: what waited goes with it.
        arrivals.update(listOf(user("u1"), tool("t1"), tool("t2"), user("u2"), reply("a2"), tool("t3"), user("u3")))
        arrivals.update(listOf(user("x1"), reply("x2")))
        assertNull(arrivals.take("u3"))
    }

    @Test
    fun aThoughtTimedLiveKeepsItsDurationForTheFinishedMessage() {
        val times = ThoughtTimes()
        assertNull(times.of("Check the router log"))
        times.record("Check the router log", 4_200)
        assertEquals(4_200L, times.of("Check the router log"))
        assertNull(times.of("Check the router logs"))
        times.record("", 1_000)
        assertNull(times.of(""))
    }

    @Test
    fun textOnScreenBeforeTheBlockCameIsShownInFull() {
        val reveal = StreamReveal(initialLength = 40, animateInitial = false)
        assertTrue(reveal.chunks.isEmpty())
        assertFalse(reveal.advance(0))
    }

    @Test
    fun eachChunkFadesInFromTheFrameItWasFirstDrawn() {
        val reveal = StreamReveal(initialLength = 10, animateInitial = false)
        reveal.update(16)
        val chunk = reveal.chunks.single()
        assertEquals(10, chunk.start)
        assertEquals(16, chunk.end)
        // Hidden until a frame draws it.
        assertEquals(0f, reveal.opacity(chunk, 1_000))
        assertTrue(reveal.advance(1_000))
        assertEquals(0f, reveal.opacity(chunk, 1_000))
        val half = reveal.opacity(chunk, 1_000L + Motion.WORD_MS / 2)
        assertEquals(Motion.SmoothEasing.transform(0.5f), half, 1e-4f)
        assertTrue("smooth is an ease-out: past half way at half time", half > 0.5f)

        reveal.update(20)
        assertTrue(reveal.advance(1_100))
        assertEquals(2, reveal.chunks.size)
        // The first chunk is done and goes; the second keeps fading from its own frame.
        assertTrue(reveal.advance(1_000L + Motion.WORD_MS))
        assertEquals(16, reveal.chunks.single().start)
        assertFalse(reveal.advance(1_100L + Motion.WORD_MS))
        assertTrue(reveal.chunks.isEmpty())
    }

    @Test
    fun aBlockThatComesMidReplyFadesInWholeAndTextTakenBackGoes() {
        val reveal = StreamReveal(initialLength = 12, animateInitial = true)
        assertEquals(0, reveal.chunks.single().start)
        assertEquals(12, reveal.chunks.single().end)
        // A re-parse shortens the shown text (`**bo` became bold "bo"): nothing past it fades.
        reveal.update(30)
        reveal.update(8)
        assertEquals(listOf(0 to 12), reveal.chunks.map { it.start to it.end })
        reveal.update(8)
        assertEquals(1, reveal.chunks.size)
    }
}
