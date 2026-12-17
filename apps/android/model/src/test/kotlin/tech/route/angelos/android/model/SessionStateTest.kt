package tech.route.angelos.android.model

import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.ClarifyPrompt
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.core.PendingSubmission
import tech.route.angelos.android.core.SecretPrompt
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.TranscriptMessage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class SessionStateTest {
    private val ref = SessionRef("g1", "s1")
    private val state = SessionState(ref, "default")

    @Test
    fun turnFailurePreservesProseAndCachesTheCard() {
        val prose = "Limit resets at 19:23 (in 1h 27m). This turn did not complete."
        state.apply(SessionEvent.MessageComplete(prose, "error", null, "rate_limit", null, true, null))
        assertEquals(prose, (state.entries.first() as ChatMessage).text)
        val note = state.entries.last() as Notice
        assertEquals("Usage limit reached", note.text)
        assertTrue(note.failure!!.resetsAt != null)
        val bytes = ChatCacheCodec.encodeTranscript("g", "default", "s1", null, state.entries, 0, 10000)!!
        assertEquals(note, ChatCacheCodec.decodeTranscript("g", "default", ref, bytes)!!.entries.last())
    }

    @Test
    fun failureAfterStreamAndToolKeepsSafetyText() {
        val safety = "This turn did not complete. Some actions may already have run; verify their effects before resending."
        state.apply(SessionEvent.MessageStart("t"))
        state.apply(SessionEvent.MessageDelta("Checking"))
        state.apply(SessionEvent.ToolStart("c1", "shell", null, "{}", null))
        state.apply(SessionEvent.MessageComplete(safety, "error", null, "rate_limit", null, true, null))
        assertEquals(listOf("Checking", safety), state.entries.filterIsInstance<ChatMessage>().map { it.text })
        assertEquals("Usage limit reached", (state.entries.last() as Notice).text)
    }

    @Test
    fun oldNoticeDecodesWithoutFailure() {
        val bytes = """{"v":1,"kind":"chat","scope":"g","profile":"default","session":"s1","saved":0,
            "entries":[{"t":"notice","kind":"error","id":"n","text":"old"}]}""".toByteArray()
        assertEquals(Notice(Notice.Kind.Error, "old", "n"),
            ChatCacheCodec.decodeTranscript("g", "default", ref, bytes)!!.entries.single())
    }

    @Test
    fun onlyReviewSummaryGetsQuietCopy() {
        val raw = "💾 Saved: one: two"
        state.apply(SessionEvent.Notice("review.summary", raw))
        state.apply(SessionEvent.Notice("info", raw))
        val notes = state.entries.filterIsInstance<Notice>()
        assertEquals(Notice.Kind.ReviewSummary, notes.first().kind)
        assertEquals("Saved · one: two", notes.first().text)
        assertEquals(raw, notes.last().text)
    }

    @Test
    fun noticeLevelsPreserveErrorWarningAndInfoClassification() {
        state.apply(SessionEvent.Notice("error", "Gateway rejected request"))
        state.apply(SessionEvent.Notice("warn", "Approaching limit"))
        state.apply(SessionEvent.Notice("info", "Connected"))

        assertEquals(
            listOf(Notice.Kind.Error, Notice.Kind.Warning, Notice.Kind.Info),
            state.entries.filterIsInstance<Notice>().map { it.kind },
        )
    }

    @Test
    fun aStreamingTurnInterleavesTextReasoningToolsAndPrompts() {
        state.apply(SessionEvent.MessageStart("t1"))
        assertTrue(state.isRunning)
        state.apply(SessionEvent.Reasoning("thinking", "Look at "))
        state.apply(SessionEvent.Reasoning("thinking", "files"))
        state.apply(SessionEvent.MessageDelta("Hel"))
        state.apply(SessionEvent.MessageDelta("lo"))
        assertEquals("Hello", state.streamingText)
        assertEquals("Look at files", state.streamingReasoning)

        state.apply(SessionEvent.ToolGenerating("shell"))
        assertEquals("Preparing shell…", state.statusLine)
        state.apply(SessionEvent.ToolStart("c1", "shell", "ls", """{"cmd":"ls"}""", null))
        assertEquals("", state.streamingText)
        state.apply(SessionEvent.ToolProgress("c1", "shell", "listing", 50.0))
        assertEquals(50.0, requireNotNull(state.runningTools.first().percent), 0.0)
        state.apply(SessionEvent.ApprovalRequested(ApprovalPrompt("p1", 1, "rm", "", listOf("once", "deny"), false)))
        val todo = TodoItem("1", "write tests", "in_progress")
        state.apply(SessionEvent.ToolComplete("c1", "shell", "a\nb", "2 files", "-a\n+b", 0.5, listOf(todo)))
        assertTrue(state.runningTools.isEmpty())
        assertEquals(listOf(todo), state.todos)
        state.apply(SessionEvent.ClarifyRequested(ClarifyPrompt("c9", emptyList(), true, emptyMap(), false)))
        state.apply(SessionEvent.MessageDelta(" world"))
        state.apply(SessionEvent.MessageComplete("Hello world", "complete", null, null, null, null, null))

        assertFalse(state.isRunning)
        assertEquals(
            listOf("assistant:Hello [Look at files]", "tool:shell:Completed", "approval:open", "clarify:batch", "assistant: world"),
            kinds(),
        )
        val tool = state.entries[1] as ToolCall
        assertEquals("-a\n+b", tool.inlineDiff)
        assertEquals(0.5, requireNotNull(tool.duration), 0.0)
        assertEquals(2, state.pendingRequestCount)
    }

    @Test
    fun completeTextIsUsedWhenNothingStreamed() {
        state.apply(SessionEvent.MessageStart(null))
        state.apply(SessionEvent.MessageComplete("Final answer", "complete", "because", null, null, null, null))
        assertEquals(listOf("assistant:Final answer [because]"), kinds())
    }

    @Test
    fun interimMessagesAndErrors() {
        state.apply(SessionEvent.MessageStart(null))
        state.apply(SessionEvent.MessageInterim("Working on it", false))
        state.apply(SessionEvent.MessageDelta("streamed"))
        state.apply(SessionEvent.MessageInterim("streamed", true))
        state.apply(SessionEvent.MessageComplete(null, "error", null, "Provider failed", null, null, null))
        assertEquals(listOf("assistant:Working on it", "assistant:streamed", "notice:Provider failed"), kinds())
    }

    /** A reply as the gateway stored it (state.db, a history load): every newline is there. */
    private val storedReply: String by lazy {
        val candidates = listOf("../../../core", "core").map { File(it, "tests/fixtures/streamed-reply-stored.md").canonicalFile }
        (candidates.firstOrNull { it.isFile } ?: error("no stored reply fixture in $candidates")).readText().trim()
    }

    /** [text] streamed with no delta that was only newlines: the gateway sends none while no viewer
     *  has taken a delta (`agent/stream_delivery.py` `_fire_stream_delta`). */
    private fun streamWithoutNewlines(text: String) {
        text.split('\n').filter { it.isNotEmpty() }.forEach { state.apply(SessionEvent.MessageDelta(it)) }
    }

    @Test
    fun aReplyStreamedWithoutItsNewlinesReadsAsStoredWhenTheTurnEnds() {
        state.apply(SessionEvent.MessageStart("t1"))
        streamWithoutNewlines(storedReply)
        assertTrue(state.streamingText.contains("so it can merge.- **Text conflicts:**"))
        assertTrue(state.streamingText.contains("|---|---|| Core | 824 passed, 0 failed || Bindings"))
        state.apply(SessionEvent.MessageComplete(storedReply, "complete", "Checked.", null, null, null, null))
        assertEquals(listOf("assistant:$storedReply [Checked.]"), kinds())
    }

    @Test
    fun interimToolsAndFinalRepairEachSegmentAndRepeatNone() {
        state.apply(SessionEvent.MessageStart("t1"))
        val interim = "Checking the merge request first:\n\n- the conflicts\n- the checks"
        streamWithoutNewlines(interim)
        // The gateway counted none of those deltas as streamed, so it says the interim was not.
        state.apply(SessionEvent.MessageInterim(interim, false))
        state.apply(SessionEvent.ToolStart("c1", "shell", null, "{}", null))
        state.apply(SessionEvent.ToolComplete("c1", "shell", "", null, null, null, null))
        // The first text after a tool round opens with the gateway's paragraph break.
        val (first, rest) = storedReply.split('\n', limit = 2)
        state.apply(SessionEvent.MessageDelta("\n\n$first"))
        streamWithoutNewlines(rest)
        state.apply(SessionEvent.MessageComplete(storedReply, "complete", null, null, null, null, null))
        assertEquals(listOf("assistant:$interim", "tool:shell:Completed", "assistant:\n\n$storedReply"), kinds())
    }

    @Test
    fun anInterimCountedAsStreamedRepairsItsSegment() {
        state.apply(SessionEvent.MessageStart(null))
        val table = "Rows:\n\n| a | b |\n|---|---|\n| 1 | 2 |"
        streamWithoutNewlines(table)
        state.apply(SessionEvent.MessageInterim(table, true))
        assertEquals(listOf("assistant:$table"), kinds())
    }

    @Test
    fun gatewayTextWithOtherWordsLeavesTheStreamedReplyAlone() {
        state.apply(SessionEvent.MessageStart(null))
        state.apply(SessionEvent.MessageDelta("Looking."))
        state.apply(SessionEvent.MessageInterim("Something else.", false))
        state.apply(SessionEvent.MessageDelta("Done."))
        state.apply(SessionEvent.MessageComplete("Done, and more.", "complete", null, null, null, null, null))
        assertEquals(listOf("assistant:Looking.", "assistant:Something else.", "assistant:Done."), kinds())
    }

    @Test
    fun interruptedTurnsMarkRunningTools() {
        state.apply(SessionEvent.MessageStart(null))
        state.apply(SessionEvent.ToolStart("t", "sleep", null, "{}", null))
        state.apply(SessionEvent.MessageComplete(null, "interrupted", null, null, null, null, null))
        assertEquals(listOf("tool:sleep:Interrupted"), kinds())
    }

    @Test
    fun settledPromptsAreClosedAndInfoUpdatesSettings() {
        state.apply(SessionEvent.ApprovalRequested(ApprovalPrompt("p1", 1, "x", "", listOf("once"), true)))
        state.apply(SessionEvent.PromptSettled("p1"))
        assertEquals(listOf("approval:settled"), kinds())

        state.apply(SessionEvent.Info(emptySessionInfo.copy(model = "big", running = true, title = "Renamed")))
        assertEquals("big", state.info.model)
        assertEquals("Renamed", state.title)
        assertTrue(state.isRunning)
        state.apply(SessionEvent.Info(emptySessionInfo.copy(running = false)))
        assertFalse(state.isRunning)
        assertEquals("big", state.info.model)

        state.apply(SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a1", "queued", "next", null, listOf("steer", "replace")),
            PendingSubmission("a0", "terminal", "done", null, emptyList()),
        )))
        assertEquals(listOf("a1"), state.pending.map { it.admissionId })
        assertTrue(state.queued.isEmpty())
        state.apply(SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a1", "started", "now", null, emptyList()),
            PendingSubmission("a2", "queued", "next", null, listOf("steer")),
        )))
        assertEquals(listOf("a2"), state.queued.map { it.admissionId })
        state.apply(SessionEvent.ReplayGap)
        assertTrue(state.needsResync)
    }

    @Test
    fun anotherAppsPromptShowsAsTheUsersMessageAboveTheReply() {
        state.apply(SessionEvent.MessageStart("t1"))
        state.apply(SessionEvent.MessageDelta("On it"))
        state.apply(SessionEvent.OtherClientPrompt("a1", "from the phone"))
        assertEquals(listOf("user:from the phone"), kinds())
        assertEquals("On it", state.streamingText)
    }

    @Test
    fun aHeldBubbleJoinsWhenItsPromptStartsAndAResyncKeepsOnlyTheWaitingOnes() {
        state.holdUserMessage("a1", "first", null)
        state.holdUserMessage("a2", "second", "Ana")
        assertNull(state.lastLocalPromptId)
        assertTrue(state.hasUserPrompt)
        assertTrue(state.entries.isEmpty())
        state.replacePendingText("a2", "second, edited")
        state.apply(SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a1", "started", "first", null, emptyList()),
            PendingSubmission("a2", "queued", "second, edited", null, emptyList()),
        )))
        assertEquals(listOf("user:first"), kinds())

        assertEquals(state.entries.single().id, state.lastLocalPromptId)
        // The history after a resync has the prompts that ran; only a waiting one stays held.
        val snapshot = SessionSnapshot(
            "s1", "s1", "default", true, 1, 1, 1u, listOf(row("user", "first", 1)),
            listOf(PendingSubmission("a2", "queued", "second, edited", null, emptyList())), emptySessionInfo,
        )
        state.load(snapshot, includesMessages = true)
        assertNull(state.lastLocalPromptId)
        state.apply(SessionEvent.QueueUpdated(listOf(PendingSubmission("a2", "started", "second, edited", null, emptyList()))))
        assertEquals(listOf("user:first", "user:second, edited"), kinds())

        // Started before its receipt came back: shown at once. Gone without starting: never shown.
        state.holdUserMessage("a2", "late", null)
        assertEquals("user:late", kinds().last())
        assertEquals(state.entries.last().id, state.lastLocalPromptId)
        state.holdUserMessage("a3", "dropped", null)
        state.apply(SessionEvent.QueueUpdated(emptyList()))
        assertEquals(3, kinds().size)
    }

    @Test
    fun aQueuedPromptAnotherAppRemovedLeavesNothingHeld() {
        state.apply(SessionEvent.MessageStart("t0"))
        state.holdUserMessage("a1", "next step", null)
        assertTrue(state.hasUserPrompt)
        // Cancelled or steered from another app: it leaves the queue without starting.
        state.apply(SessionEvent.QueueUpdated(emptyList()))
        state.apply(SessionEvent.MessageComplete("done", "complete", null, null, null, null, null))
        assertEquals(listOf("assistant:done"), kinds())
        assertFalse("no hidden bubble outlives it", state.hasUserPrompt)
    }

    @Test
    fun historyMapsTranscriptRows() {
        val rows = listOf(
            row("user", "hi", 1).copy(timestamp = 10.0),
            row("assistant", "", 2).copy(reasoning = "thinking"),
            row("tool", "ok", 3).copy(toolName = "shell", toolCallId = "c1", toolArgs = """{"cmd":"ls"}"""),
            row("user", "secret", 4).copy(displayKind = "hidden"),
            row("system", "", 5).copy(displayKind = "compaction"),
        )
        state.load(snapshot(rows).copy(profile = "work", info = emptySessionInfo.copy(title = "Old chat")), true)
        assertEquals(listOf("user:hi", "assistant: [thinking]", "tool:shell:Completed", "notice:Earlier messages were compacted."), kinds())
        assertEquals("Old chat", state.title)
        assertEquals("work", state.profile)
        assertTrue(state.historyLoaded)
    }

    @Test
    fun historyTakesFilesOutOfMessageText() {
        val note = "[The user sent a document: 'a.pdf'. It is saved at: /c/docs/a.pdf. Its text is not inlined here.]\n\nRead it"
        val rows = listOf(
            row("user", note, 1),
            row("assistant", "Done.\n\nMEDIA:/srv/out/chart.png", 2),
        )
        state.load(snapshot(rows), true)
        val messages = state.entries.filterIsInstance<ChatMessage>()
        assertEquals(listOf("Read it", "Done."), messages.map { it.text })
        assertEquals(listOf(listOf("/c/docs/a.pdf"), listOf("/srv/out/chart.png")), messages.map { msg -> msg.files.map { it.path } })
        assertEquals(MessageFileKind.IMAGE, messages[1].files.single().kind)
    }

    @Test
    fun otherClientPromptTakesFilesOutOfMessageText() {
        val note = "[The user sent a document: 'a.pdf'. It is saved at: /c/docs/a.pdf. Its text is not inlined here.]\n\nPlease inspect"
        state.apply(SessionEvent.OtherClientPrompt("adm-1", note))
        val msg = state.entries.filterIsInstance<ChatMessage>().single()
        assertEquals(ChatMessage.Role.User, msg.role)
        assertEquals("Please inspect", msg.text)
        assertEquals(listOf("/c/docs/a.pdf"), msg.files.map { it.path })
    }

    @Test
    fun replayedToolStartsAndReusedToolIdsKeepOrder() {
        fun start(command: String) = SessionEvent.ToolStart("c1", "terminal", command, "{}", null)
        fun complete(output: String) = SessionEvent.ToolComplete("c1", "terminal", output, null, null, null, null)
        state.apply(start("ls"))
        state.apply(start("ls"))
        state.apply(complete("a"))
        state.apply(start("pwd"))
        state.apply(complete("/srv"))
        val tools = state.entries.filterIsInstance<ToolCall>()
        assertEquals(listOf("ls", "pwd"), tools.map { it.context })
        assertEquals(listOf("a", "/srv"), tools.map { it.output })
        assertNotEquals(tools[0].id, tools[1].id)
    }

    @Test
    fun streamingChunksKeepMarksAndTranscriptStableUntilActivityChangesThem() {
        val session = ChatSession(state)
        session.apply(SessionEvent.MessageStart(null), visible = true)
        val marks = session.marks.value
        val transcript = session.transcript.value
        session.apply(SessionEvent.Reasoning("thinking", "think"), visible = true)
        session.apply(SessionEvent.MessageDelta("chunk"), visible = true)
        assertTrue(session.marks.value === marks)
        assertTrue(session.transcript.value === transcript)
        assertEquals(StreamingMessage("chunk", "think"), session.streaming.value)
        session.apply(SessionEvent.MessageComplete("chunk", "complete", null, null, null, null, null), visible = false)
        assertTrue(session.marks.value.unread)
        assertFalse(session.marks.value.isRunning)
    }

    @Test
    fun marksHoldSecurePromptsInOrderAndHideThemWhileInterrupted() {
        state.interrupted = true
        state.apply(SessionEvent.SudoRequested(SudoPrompt("sudo", "  id  ", false)))
        state.apply(SessionEvent.SecretRequested(SecretPrompt("secret", "KEY", "Enter credential", false)))
        state.apply(SessionEvent.SudoRequested(SudoPrompt("sudo", "  id  ", true)))
        assertEquals(0, state.marks.pendingRequests)
        assertNull(state.marks.secureInput)
        state.apply(SessionEvent.MessageStart(null))
        assertEquals(2, state.marks.pendingRequests)
        assertEquals("id", state.marks.secureInput?.command)
        state.apply(SessionEvent.PromptSettled("sudo"))
        assertEquals("KEY", state.marks.secureInput?.title)
        state.apply(SessionEvent.ServerRequestUnsupported("unsupported", "preview.confirm"))
        assertEquals("preview.confirm", state.unansweredRequests.single().method)
        state.apply(SessionEvent.PromptSettled("unsupported"))
        assertTrue(state.unansweredRequests.isEmpty())
    }

    @Test
    fun appNoticeBannerClassification() {
        assertEquals(AppNoticeStyle.Success, AppNoticeStyle.classify("Archived “Plan”."))
        assertEquals(AppNoticeStyle.Info, AppNoticeStyle.classify("Nothing to undo: the session has no user turn yet."))
        assertEquals(AppNoticeStyle.Success, AppNoticeStyle.classify("Bot “Waiter” created"))
        assertEquals(AppNoticeStyle.Info, AppNoticeStyle.classify("  Already deleted  "))
    }

    private fun row(role: String, text: String, id: Long) =
        TranscriptMessage(role, text, null, null, null, null, null, id, null)

    private fun snapshot(rows: List<TranscriptMessage>) =
        SessionSnapshot("s1", "s1", "default", false, 3L, 2L, rows.size.toUInt(), rows, emptyList(), emptySessionInfo)

    private fun kinds(): List<String> = state.entries.map {
        when (it) {
            is ChatMessage -> "${it.role.name.lowercase()}:${it.text}${it.reasoning?.let { reasoning -> " [$reasoning]" }.orEmpty()}"
            is ToolCall -> "tool:${it.name}:${it.status}"
            is ApprovalRequest -> "approval:${it.resolution ?: "open"}"
            is ClarifyRequest -> "clarify:${if (it.batch) "batch" else "single"}"
            is Notice -> "notice:${it.text}"
            is SideTaskAnswer -> "side:${it.header} ${it.text}"
        }
    }
}
