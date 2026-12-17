package tech.route.angelos.android.model

import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.ToolCallState
import tech.route.angelos.android.core.ToolRunState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TimelineGroupingTest {
    private val ref = SessionRef("g1", "s1")
    private val user = ChatMessage(ChatMessage.Role.User, "run commands", id = "u1")
    private val reply = ChatMessage(ChatMessage.Role.Assistant, "all done", id = "a1")
    private fun thought(id: String, text: String = "Checking $id") =
        ChatMessage(ChatMessage.Role.Assistant, "", reasoning = text, id = id)

    private fun tool(
        id: String,
        status: ToolCall.Status = ToolCall.Status.Completed,
        duration: Double? = 0.2,
    ) = ToolCall("tool-$id", id, "terminal", """{"command":"echo $id"}""", status = status, reportedDuration = duration)

    private fun List<TimelineItem>.shape() = map { item ->
        when (item) {
            is TimelineItem.Entry -> item.entry.id
            is TimelineItem.ToolGroup -> item.group.steps.joinToString("+", "[", "]") { it.id }
        }
    }

    @Test
    fun consecutiveToolsBecomeOneGroupKeyedByTheFirstTool() {
        val t1 = tool("1")
        val t2 = tool("2", duration = 0.3)
        val t3 = tool("3", duration = 0.5)
        val items = TimelineItem.grouped(listOf(user, t1, t2, t3, reply))

        assertEquals(listOf("u1", "[tool-1+tool-2+tool-3]", "a1"), items.shape())
        val group = (items[1] as TimelineItem.ToolGroup).group
        assertEquals("tool-group-tool-1", items[1].id)
        assertEquals(3, group.count)
        assertEquals(t3, group.latest)
        assertNull(group.single)
        assertFalse(group.isRunning)
        val header = group.header(group.tools.map { it.state(0, null) }, endsRunningTurn = false)
        assertEquals(ToolRunState.DONE, header.state)
        assertEquals(1.0, requireNotNull(header.totalSeconds), 1e-9)
        assertEquals(2u, header.lead)
        assertEquals(3u, header.steps)
    }

    @Test
    fun assistantTextUserNoticeApprovalClarifyAndSideTasksBreakARun() {
        val approval = ApprovalRequest(ref, "p1", "echo ok", "Echo", listOf("once", "deny"))
        val clarify = ClarifyRequest(ref, "c1", emptyList(), batch = false)
        val notice = Notice(Notice.Kind.Warning, "Slow", id = "n1")
        val side = SideTaskAnswer("btw", "t", null, "aside", id = "s1")
        val withReasoning = ChatMessage(ChatMessage.Role.Assistant, "Found it", reasoning = "Look", id = "a2")
        val entries = listOf(
            user, tool("1"), tool("2"), approval, tool("3"), tool("4"), reply, tool("5"), notice, tool("6"),
            clarify, tool("7"), side, tool("8"), withReasoning, tool("9"), user.copy(id = "u2"), tool("10"),
        )

        assertEquals(
            listOf(
                "u1", "[tool-1+tool-2]", "approval-p1", "[tool-3+tool-4]", "a1", "[tool-5]", "n1", "[tool-6]",
                "clarify-c1", "[tool-7]", "s1", "[tool-8]", "a2", "[tool-9]", "u2", "[tool-10]",
            ),
            TimelineItem.grouped(entries).shape(),
        )
    }

    @Test
    fun aSingleToolIsOneCardNotAGroupOfOne() {
        val only = tool("1")
        val item = TimelineItem.grouped(listOf(user, only, reply))[1] as TimelineItem.ToolGroup

        assertEquals(only, item.group.single)
        assertEquals(1, item.group.count)
        // The same key it keeps when a second call joins it.
        assertEquals("tool-group-tool-1", item.id)
    }

    @Test
    fun reasoningBetweenCallsIsAStepButReasoningBeforeOrAfterTheRunIsNot() {
        val r0 = thought("r0")
        val r1 = thought("r1")
        val r2 = thought("r2")
        val r3 = thought("r3")
        val items = TimelineItem.grouped(listOf(user, r0, tool("1"), r1, tool("2"), r2, r3, tool("3"), r3.copy(id = "r4")))

        assertEquals(listOf("u1", "r0", "[tool-1+r1+tool-2+r2+r3+tool-3]", "r4"), items.shape())
        val group = (items[2] as TimelineItem.ToolGroup).group
        // "N steps" counts the calls; the thoughts are rows between them.
        assertEquals(3, group.count)
        assertEquals(listOf("tool-1", "tool-2", "tool-3"), group.tools.map { it.id })
        assertTrue(r1.isReasoningOnly)
        assertFalse(reply.isReasoningOnly)
        assertFalse(ChatMessage(ChatMessage.Role.Assistant, "", reasoning = " ").isReasoningOnly)
        // A thought between two single calls makes them one group.
        assertEquals(listOf("[tool-1+r1+tool-2]"), TimelineItem.grouped(listOf(tool("1"), r1, tool("2"))).shape())
    }

    @Test
    fun aRunGrowsInPlaceWhileTheTurnStreams() {
        val state = SessionState(ref, "default")
        state.appendUserMessage("go", null)
        state.apply(SessionEvent.MessageStart("turn"))
        state.apply(SessionEvent.Reasoning("thinking", "List the files"))
        state.apply(SessionEvent.ToolStart("c1", "terminal", null, """{"command":"ls"}""", null))
        val first = TimelineItem.grouped(state.entries)
        state.apply(SessionEvent.ToolComplete("c1", "terminal", """{"output":"a","exit_code":0}""", null, null, 0.1, null))
        state.apply(SessionEvent.Reasoning("thinking", "Now read one"))
        state.apply(SessionEvent.ToolStart("c2", "terminal", null, """{"command":"cat a"}""", null))
        val second = TimelineItem.grouped(state.entries)
        state.apply(SessionEvent.ToolProgress("c2", "terminal", "reading", 40.0))
        state.apply(SessionEvent.ToolStart("c3", "read_file", null, """{"path":"b"}""", null))
        val third = TimelineItem.grouped(state.entries)

        // The leading thought stays above; the run keeps its key and its place while calls append.
        assertEquals(3, first.size)
        assertEquals(first.map { it.id }, second.map { it.id })
        assertEquals(first.map { it.id }, third.map { it.id })
        val group = (third.last() as TimelineItem.ToolGroup).group
        assertEquals(listOf("tool-c1", "tool-c2", "tool-c3"), group.tools.map { it.id })
        assertEquals(4, group.steps.size)
        assertTrue(group.isRunning)
        val header = group.header(group.tools.map { it.state(null, null) }, endsRunningTurn = true)
        // The newest running call leads; its percent stands for the time.
        assertEquals(ToolRunState.RUNNING, header.state)
        assertEquals(2u, header.lead)
        assertNull(header.percent)
        assertEquals("reading", group.tools[1].progressMessage)
    }

    @Test
    fun keysAreUniqueAndEntryKeysAreTheEntryIds() {
        val entries = listOf(user, tool("1"), thought("r1"), tool("2"), reply, tool("3"), thought("r2"))
        val items = TimelineItem.grouped(entries)

        assertEquals(items.size, items.map { it.id }.toSet().size)
        assertEquals(listOf("u1", "tool-group-tool-1", "a1", "tool-group-tool-3", "r2"), items.map { it.id })
        // Grouping the same entries again gives equal items, so a list diff sees no change.
        assertEquals(items, TimelineItem.grouped(entries.toList()))
    }

    @Test
    fun aRunIsRunningThenStoppedThenFailedThenDoneAsTheCoreSays() {
        fun header(group: ToolCallGroup, failed: Set<String> = emptySet(), endsRunningTurn: Boolean = false) =
            group.header(group.tools.map { it.state(if (it.id in failed) 1L else 0L, null) }, endsRunningTurn)
        val running = ToolCallGroup(listOf(tool("1"), tool("2", ToolCall.Status.Running)))
        val interrupted = ToolCallGroup(listOf(tool("1"), tool("2", ToolCall.Status.Interrupted)))
        val failing = ToolCallGroup(listOf(tool("1"), tool("2")))

        assertTrue(running.isRunning)
        assertEquals(ToolRunState.RUNNING, header(running).state)
        assertEquals(1u, header(running).lead)
        assertEquals(ToolRunState.STOPPED, header(interrupted).state)
        assertFalse(interrupted.isRunning)
        assertEquals(ToolRunState.FAILED, header(failing, failed = setOf("tool-1")).state)
        assertEquals(1u, header(failing, failed = setOf("tool-1")).failed)
        assertEquals(ToolRunState.DONE, header(failing).state)
        // The run the turn ends on stays live while the model works past it.
        assertEquals(ToolRunState.RUNNING, header(failing, endsRunningTurn = true).state)
        // A call's own state (R4): an error or a non-zero exit is a failure; interrupted is stopped.
        assertEquals(ToolCallState.FAILED, tool("3").state(null, "boom"))
        assertEquals(ToolCallState.FAILED, tool("3").state(2, null))
        assertEquals(ToolCallState.DONE, tool("3").state(0, " "))
        assertEquals(ToolCallState.STOPPED, tool("3", ToolCall.Status.Interrupted).state(null, null))
        assertEquals(ToolCallState.RUNNING, tool("3", ToolCall.Status.Running).state(1, null))
    }

    @Test
    fun theFirstThingHermesShowsAfterTheUserOpensTheTurn() {
        val notice = Notice(Notice.Kind.Info, "Compacted", id = "n1")
        val items = TimelineItem.grouped(listOf(
            user, notice, thought("r0"), tool("1"), tool("2"), reply,
            user.copy(id = "u2"), tool("3"), reply.copy(id = "a2"),
        ))

        // The notice sits centred and never carries the orb.
        assertEquals(listOf("r0", "tool-group-tool-3"), items.filter { it.opensTurn }.map { it.id })
        assertFalse(TimelineItem.awaitsTurnOpener(items))
        assertTrue(TimelineItem.awaitsTurnOpener(items + TimelineItem.grouped(listOf(user.copy(id = "u3")))))
        assertTrue(TimelineItem.awaitsTurnOpener(TimelineItem.grouped(listOf(user, notice))))
        assertTrue(TimelineItem.awaitsTurnOpener(emptyList()))
        // History keeps a call's finish time but not its start: the label takes the earlier one.
        val loaded = tool("4").copy(startedAt = 2_000.0, finishedAt = 1_000.0)
        assertEquals(1_000.0, requireNotNull(TimelineItem.grouped(listOf(loaded)).single().date), 0.0)
        assertEquals(reply.date, TimelineItem.Entry(reply).date)
    }

    @Test
    fun aCallWithNoMeasuredTimeHasNoDurationRatherThanZero() {
        val fromHistory = ToolCall("tool-h", "h", "terminal", "{}", status = ToolCall.Status.Completed, startedAt = 1_000.0, finishedAt = 1_000.0)
        val clockSkewed = fromHistory.copy(startedAt = 2_000.0)
        assertNull(fromHistory.duration)
        assertNull(clockSkewed.duration)
        val group = TimelineItem.grouped(listOf(fromHistory, clockSkewed)).filterIsInstance<TimelineItem.ToolGroup>().single().group
        assertNull(group.header(group.tools.map { it.state(0, null) }, endsRunningTurn = false).totalSeconds)
        // A result the gateway did not store has no time either.
        val unstored = ToolCallGroup(listOf(tool("1").copy(resultNotStored = true), tool("2", duration = 0.5)))
        assertEquals(0.5, unstored.header(unstored.tools.map { it.state(0, null) }, false).totalSeconds!!, 1e-9)
        assertEquals(1.5, fromHistory.copy(finishedAt = 1_001.5).duration!!, 1e-9)
    }

    @Test
    fun aPromptOrAThoughtOpensTheTurnButANoticeNever() {
        val approval = ApprovalRequest(ref, "p1", "echo ok", "Echo", listOf("once", "deny"))
        val notice = Notice(Notice.Kind.Stopped, "Stopped.", id = "n1")
        val items = TimelineItem.grouped(listOf(user, notice, approval, reply, user.copy(id = "u2"), thought("r1"), reply.copy(id = "a2")))
        assertEquals(listOf("approval-p1", "r1"), items.filter { it.opensTurn }.map { it.id })
    }

    @Test
    fun theReplyThatEndsATurnCarriesTheActionsRowAndTheNewestOneOffersRetry() {
        val approval = ApprovalRequest(ref, "p1", "echo ok", "Echo", listOf("once", "deny"))
        val first = reply.copy(id = "a1")
        val beforeTool = reply.copy(id = "a2")
        val last = reply.copy(id = "a3")
        val entries = listOf(user, first, user.copy(id = "u2"), beforeTool, tool("1"), approval, user.copy(id = "u3"), last)
        val items = TimelineItem.grouped(entries)

        assertEquals(setOf("a1", "a3"), TimelineItem.turnEndingReplies(items, working = false))
        // The live turn has not ended: its reply carries no row yet.
        assertEquals(setOf("a1"), TimelineItem.turnEndingReplies(items, working = true))
        assertEquals("a3", TimelineItem.newestReplyId(entries))
        assertEquals("a3", TimelineItem.newestReplyId(entries + thought("r9")))
        assertNull(TimelineItem.newestReplyId(listOf(user, thought("r1"))))
    }
}
