package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.KanbanAuxOutcome
import tech.route.angelos.android.core.KanbanBoard
import tech.route.angelos.android.core.KanbanBoardInfo
import tech.route.angelos.android.core.KanbanCard
import tech.route.angelos.android.core.KanbanColumn
import tech.route.angelos.android.core.KanbanComment
import tech.route.angelos.android.core.KanbanCreateTask
import tech.route.angelos.android.core.KanbanCreatedTask
import tech.route.angelos.android.core.KanbanDispatchOutcome
import tech.route.angelos.android.core.KanbanLinkedTask
import tech.route.angelos.android.core.KanbanNeed
import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.core.KanbanNeedsScan
import tech.route.angelos.android.core.KanbanReplyOutcome
import tech.route.angelos.android.core.KanbanTask
import tech.route.angelos.android.core.KanbanTaskDetail
import tech.route.angelos.android.core.kanbanNotificationIdentifier
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.core.SshConnectOutcome
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** Kanban K1: the chat list's Kanban tab, its lanes and timers, and the board it reads (read only). */
class KanbanTests {
    @get:Rule
    val directory = TemporaryFolder()

    // MARK: - Rules

    @Test
    fun inProgressLanesFollowTheBoardsProfilesThenOthersThenTheUnassigned() {
        val cards = listOf(
            kanbanCard("a", status = "running", assignee = "reviewer"),
            kanbanCard("b", status = "running", assignee = "coder"),
            kanbanCard("c", status = "running", assignee = null),
            kanbanCard("d", status = "running", assignee = "zeta"),
            kanbanCard("e", status = "running", assignee = "coder"),
            kanbanCard("f", status = "running", assignee = "alpha"),
        )
        val lanes = kanbanLanes(cards, assignees = listOf("coder", "ops", "reviewer"))
        assertEquals(listOf("coder", "reviewer", "alpha", "zeta", null), lanes.map { it.assignee })
        assertEquals(listOf("b", "e"), lanes[0].cards.map { it.id })
        assertEquals(listOf("c"), lanes.last().cards.map { it.id })
        assertTrue("a profile without cards has no lane", lanes.none { it.assignee == "ops" })
        assertEquals(emptyList<KanbanLane>(), kanbanLanes(emptyList(), listOf("coder")))
    }

    @Test
    fun aRunningCardsTimerTicksFromItsCurrentRunByTheGatewaysClock() {
        val board = kanbanBoard(now = 10_000)
        val retried = kanbanCard("r", status = "running", startedAt = 9_000, currentRunStartedAt = 9_900)
        // Received at device time 50 s; 7.5 s later the gateway's clock reads 10_007.
        assertEquals(107L, kanbanRunSeconds(retried, board, receivedAtMs = 50_000, nowMs = 57_500))
        assertEquals(1_007L, kanbanRunSeconds(retried.copy(currentRunStartedAt = null), board, 50_000, 57_500))
        assertNull(kanbanRunSeconds(retried.copy(status = "done"), board, 50_000, 57_500))
        assertNull(kanbanRunSeconds(retried.copy(currentRunStartedAt = null, startedAt = null), board, 50_000, 57_500))
        // Without the gateway's clock, this device's; never negative.
        assertEquals(100L, kanbanRunSeconds(retried, board.copy(now = null), 0, 10_000_000))
        assertEquals(0L, kanbanRunSeconds(retried.copy(currentRunStartedAt = 20_000), board, 50_000, 57_500))

        assertEquals("0:00", formatKanbanDuration(-5))
        assertEquals("1:47", formatKanbanDuration(107))
        assertEquals("59:59", formatKanbanDuration(3_599))
        assertEquals("1:00:00", formatKanbanDuration(3_600))
        assertEquals("27:46:40", formatKanbanDuration(100_000))
    }

    @Test
    fun theKanbanTabShowsOnlyForAConnectedGatewayWhosePluginAnswered() {
        assertTrue(kanbanTabShown(KanbanAvailability.Available, connected = true))
        assertFalse(kanbanTabShown(KanbanAvailability.Available, connected = false))
        for (other in listOf(KanbanAvailability.Unknown, KanbanAvailability.Missing, KanbanAvailability.NoRest, null)) {
            assertFalse("$other", kanbanTabShown(other, connected = true))
        }
        assertEquals(listOf(ChatListTab.Chats, ChatListTab.Projects, ChatListTab.Telegram, ChatListTab.Kanban), chatListTabs(kanban = true))
        assertEquals(listOf(ChatListTab.Chats, ChatListTab.Projects, ChatListTab.Telegram), chatListTabs(kanban = false))
        assertEquals(ChatListTab.Chats, shownChatListTab(ChatListTab.Kanban, kanban = false))
        assertEquals(ChatListTab.Kanban, shownChatListTab(ChatListTab.Kanban, kanban = true))
        assertEquals(ChatListTab.Chats, shownChatListTab(ChatListTab.Bots, kanban = false))
        // A saved Kanban tab comes back as Kanban.
        assertEquals(ChatListTab.Kanban, ChatListTab.fromSaved("kanban"))
    }

    @Test
    fun aBoardOpensOnInProgressWhenItHasCardsElseTheFirstColumnWithCards() {
        assertEquals("triage", defaultKanbanColumn(null))
        assertEquals("triage", defaultKanbanColumn(kanbanBoard()))
        assertEquals("ready", defaultKanbanColumn(kanbanBoard(kanbanCard("x", status = "ready"), kanbanCard("y", status = "done"))))
        assertEquals("running", defaultKanbanColumn(kanbanBoard(kanbanCard("x", status = "todo"), kanbanCard("y", status = "running"))))
        val state = KanbanGatewayState(board = kanbanBoard(kanbanCard("x", status = "ready")))
        assertEquals("ready", state.shownColumn)
        assertEquals("done", state.copy(column = "done").shownColumn)
        assertEquals("ready", state.copy(column = "nonsense").shownColumn)
    }

    @Test
    fun taskActionRulesAndDeleteStackPruningMatchSpec() {
        val triage = kanbanTaskActions("triage")
        assertEquals(KanbanTaskAction.Specify, triage.primary)
        assertTrue(triage.canDecompose && triage.canReassign && triage.canDelete && !triage.deleteBlockedByRunning)

        val blocked = kanbanTaskActions("blocked")
        assertEquals(KanbanTaskAction.Unblock, blocked.primary)
        assertTrue(blocked.canReplyAndResume && !blocked.canRequestChanges && blocked.canReassign && blocked.canDelete)

        val scheduled = kanbanTaskActions("scheduled")
        assertEquals(KanbanTaskAction.Unblock, scheduled.primary)
        assertTrue(!scheduled.canReplyAndResume && !scheduled.canRequestChanges && scheduled.canReassign && scheduled.canDelete)

        val review = kanbanTaskActions("review")
        assertEquals(KanbanTaskAction.Approve, review.primary)
        assertTrue(review.canRequestChanges && !review.canReplyAndResume && review.canReassign && review.canDelete)

        val running = kanbanTaskActions("running")
        assertEquals(KanbanTaskAction.StopWorker, running.primary)
        assertTrue(running.canReassign && running.reassignRequiresStopConfirm)
        assertFalse(running.canDelete)
        assertTrue(running.deleteBlockedByRunning)

        val done = kanbanTaskActions("done")
        assertNull(done.primary)
        assertFalse(done.canReassign)
        assertTrue(done.canDelete && done.canAddChild)

        val todo = kanbanTaskActions("todo")
        assertNull(todo.primary)
        assertTrue(todo.canReassign && !todo.reassignRequiresStopConfirm && todo.canDelete)

        assertEquals(emptyList<String>(), pruneDeletedTaskStack(listOf("a"), "a"))
        assertEquals(listOf("a"), pruneDeletedTaskStack(listOf("a", "b"), "b"))
        assertEquals(listOf("b"), pruneDeletedTaskStack(listOf("a", "b", "a"), "a"))
        assertEquals(listOf("a", "b"), pruneDeletedTaskStack(listOf("a", "b", "c", "b"), "c"))
    }

    // MARK: - The controller

    @Test
    fun aConnectedGatewayWithThePluginShowsKanbanAndReadsItsBoard() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("the plugin answered") { kanban.isShown("g1") }
        assertEquals(listOf("default", "research"), kanban.state("g1").boards.map { it.slug })
        assertEquals(listOf("kanbanBoards g1"), fake.calls("kanbanBoards"))

        kanban.refreshNow("g1").join()
        val state = kanban.state("g1")
        assertEquals(listOf("kanbanBoard g1 default"), fake.calls("kanbanBoard"))
        assertEquals(KANBAN_COLUMNS, state.board?.columns?.map { it.key })
        assertEquals("running", state.shownColumn)
        assertTrue(state.boardReceivedAtMs > 0)
        assertFalse(state.refreshing)
        assertNull(state.error)
        assertEquals(2, fake.calls("kanbanBoards").size)

        kanban.selectColumn("g1", "done")
        assertEquals("done", kanban.state("g1").shownColumn)
    }

    @Test
    fun aGatewayWithoutThePluginHidesKanban() = kanbanModel(configure = { plugin = false }) { fake, model ->
        eventually("the plugin was asked for") { fake.calls("kanbanBoards").isNotEmpty() }
        eventually("missing") { model.kanban.state("g1").availability == KanbanAvailability.Missing }
        assertFalse(model.kanban.isShown("g1"))
        model.kanban.refresh("g1")
        assertTrue("no board is read without the plugin", fake.calls("kanbanBoard").isEmpty())
    }

    @Test
    fun aGatewayWithoutRestAccessHidesKanbanWithoutAsking() = kanbanModel(configure = { rest = false }) { fake, model ->
        eventually("no REST") { model.kanban.state("g1").availability == KanbanAvailability.NoRest }
        assertFalse(model.kanban.isShown("g1"))
        assertTrue(fake.calls.isEmpty())
    }

    @Test
    fun thePluginGoneFromTheGatewayHidesTheTab() = kanbanModel { fake, model ->
        eventually("shown") { model.kanban.isShown("g1") }
        fake.plugin = false
        model.kanban.refresh("g1")
        assertEquals(KanbanAvailability.Missing, model.kanban.state("g1").availability)
        assertFalse(model.kanban.isShown("g1"))
    }

    @Test
    fun choosingABoardReadsItAndAVanishedBoardFallsBackToTheCurrentOne() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.selectBoard("g1", "research").join()
        assertEquals("research", kanban.state("g1").selectedBoard)
        assertEquals(listOf("r1"), kanban.state("g1").board?.columns?.flatMap { it.cards }?.map { it.id })
        assertEquals(listOf("kanbanBoard g1 research"), fake.calls("kanbanBoard"))

        // The board is archived on the gateway: its 404 brings back the current board.
        fake.boardsBySlug.remove("research")
        fake.boards = fake.boards.filter { it.slug != "research" }
        kanban.refresh("g1")
        assertNull(kanban.state("g1").selectedBoard)
        assertEquals(listOf("default"), kanban.state("g1").boards.map { it.slug })
        assertTrue(kanban.state("g1").board?.columns?.flatMap { it.cards }?.any { it.id == "t_build" } == true)
        assertEquals("kanbanBoard g1 default", fake.calls("kanbanBoard").last())
    }

    @Test
    fun aFailedRefreshKeepsTheBoardAndSaysWhy() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        val board = kanban.state("g1").board
        fake.boardFailure = HermesException.Connection("reset by peer")
        kanban.refresh("g1")
        assertEquals(board, kanban.state("g1").board)
        assertTrue(kanban.state("g1").error.orEmpty().contains("reset by peer"))
        assertTrue(kanban.isShown("g1"))
        fake.boardFailure = null
        kanban.refresh("g1")
        assertNull(kanban.state("g1").error)
    }

    @Test
    fun keepFreshReadsTheBoardUntilCancelled() = kanbanModel { fake, model ->
        eventually("shown") { model.kanban.isShown("g1") }
        val polling = launch { model.kanban.keepFresh("g1", intervalMs = 20) }
        eventually("read three times") { fake.calls("kanbanBoard").size >= 3 }
        polling.cancel()
        polling.join()
        val reads = fake.calls("kanbanBoard").size
        kotlinx.coroutines.delay(100)
        assertEquals("no read once hidden", reads, fake.calls("kanbanBoard").size)
    }

    @Test
    fun aTaskOpensItsLinkedTasksAndBackReturnsDownTheStack() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.selectBoard("g1", "research").join()
        kanban.openTask("g1", "r1").join()
        assertEquals(listOf("kanbanTask g1 r1 research"), fake.calls("kanbanTask"))
        assertEquals("Read the papers", kanban.task.value?.detail?.value?.task?.title)

        kanban.openLinkedTask("r2")?.join()
        assertEquals(listOf("r1", "r2"), kanban.task.value?.stack)
        assertEquals("Summarise", kanban.task.value?.detail?.value?.task?.title)
        assertNull("the task shown is not opened again", kanban.openLinkedTask("r2"))

        kanban.openLinkedTask("gone")?.join()
        assertTrue(kanban.task.value?.detail?.error.orEmpty().contains("404"))

        kanban.closeTask()?.join()
        kanban.closeTask()?.join()
        assertEquals(listOf("r1"), kanban.task.value?.stack)
        assertEquals("Read the papers", kanban.task.value?.detail?.value?.task?.title)
        assertNull(kanban.closeTask())
        assertNull(kanban.task.value)
    }

    @Test
    fun pausedGatewayStopsKanbanPollingAndBlocksReads() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.openTask("g1", "r1").join()
        assertEquals("r1", kanban.task.value?.taskId)
        val polling = launch { kanban.keepFresh("g1", intervalMs = 20) }
        eventually("read before pause") { fake.calls("kanbanBoard").isNotEmpty() }

        model.setGatewayPaused("g1", true)
        assertFalse(kanban.isShown("g1"))
        assertNull("open task dismissed on pause", kanban.task.value)
        val callsAfterPause = fake.calls.size
        kotlinx.coroutines.delay(100)
        kanban.probe("g1")
        kanban.refresh("g1", manual = true)
        kanban.openTask("g1", "r1").join()
        assertEquals("no kanban REST calls while paused", callsAfterPause, fake.calls.size)
        assertNull(kanban.task.value)
        polling.cancel()
        polling.join()
    }

    @Test
    fun newTaskPinsBoardSlugDefaultsTriageFromTriageColumnReusesIdempotencyKeyAndShowsWarning() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        assertEquals("default", kanban.state("g1").pinnedBoard)

        // From non-triage column -> triage defaults OFF; from triage column -> ON.
        kanban.selectColumn("g1", "running")
        kanban.openNewTask("g1")
        assertFalse(kanban.newTask.value!!.triage)
        assertEquals("default", kanban.newTask.value!!.board)
        kanban.dismissNewTask()

        kanban.selectColumn("g1", "triage")
        kanban.openNewTask("g1")
        val firstKey = kanban.newTask.value!!.idempotencyKey
        assertTrue(kanban.newTask.value!!.triage)
        assertFalse("blank title cannot submit", kanban.newTask.value!!.canSubmit)

        kanban.updateNewTask { it.copy(title = "Ship K2", assignee = "coder", priority = 2, tenant = "acme") }
        fake.writeFailure = HermesException.Connection("offline")
        kanban.submitNewTask().join()
        assertTrue(kanban.newTask.value?.error.orEmpty().contains("offline"))
        assertFalse(kanban.newTask.value!!.submitting)
        assertEquals("retry keeps same idempotency key", firstKey, kanban.newTask.value?.idempotencyKey)

        fake.writeFailure = null
        fake.createWarning = "No dispatcher running"
        kanban.submitNewTask().join()
        assertNull("form closes on success", kanban.newTask.value)
        assertEquals(KanbanBoardNotice.Warning("No dispatcher running"), kanban.state("g1").notice)
        assertEquals(2, fake.createdRequests.size)
        assertEquals(firstKey, fake.createdRequests[0].second.idempotencyKey)
        assertEquals(firstKey, fake.createdRequests[1].second.idempotencyKey)
        assertEquals("default", fake.createdRequests[1].first)
    }

    @Test
    fun taskWritesPinBoardSlugLockInFlightPreserveDraftOnErrorAndRefreshAfterWrite() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        kanban.openTask("g1", "t_blocked").join()
        assertEquals("default", kanban.task.value?.writeBoard)

        // Blank comment is ignored with zero calls.
        kanban.setCommentDraft("   ")
        kanban.addComment().join()
        assertTrue(fake.calls("kanbanAddComment").isEmpty())

        // Failed comment preserves draft and shows server message inline.
        kanban.setCommentDraft("Check logs")
        fake.writeFailure = HermesException.Rpc(400L, "comment rejected")
        kanban.addComment().join()
        assertEquals("Check logs", kanban.task.value?.commentDraft)
        assertTrue(kanban.task.value?.actionError.orEmpty().contains("comment rejected"))

        // Successful comment clears draft, reloads detail and refreshes board.
        fake.writeFailure = null
        val boardReadsBefore = fake.calls("kanbanBoard").size
        kanban.addComment().join()
        assertEquals("", kanban.task.value?.commentDraft)
        assertNull(kanban.task.value?.actionError)
        assertEquals(2, fake.calls("kanbanAddComment").size)
        assertTrue(fake.calls("kanbanAddComment").all { it == "kanbanAddComment g1 t_blocked default" })
        assertTrue(fake.calls("kanbanBoard").size > boardReadsBefore)

        // Unblock and one-in-flight lock.
        val gate = CompletableDeferred<Unit>()
        fake.writeGate = gate
        val first = kanban.unblockTask()
        assertEquals(KanbanTaskAction.Unblock, kanban.task.value?.pendingAction)
        kanban.reassignTask("ops", reclaimFirst = false).join()
        assertTrue("competing write ignored while busy", fake.calls("kanbanReassignTask").isEmpty())
        gate.complete(Unit)
        first.join()
        assertNull(kanban.task.value?.pendingAction)
        assertEquals("ready", kanban.task.value?.detail?.value?.task?.status)
        assertEquals(listOf("kanbanUnblockTask g1 t_blocked default"), fake.calls("kanbanUnblockTask"))
    }

    @Test
    fun specifyDecomposeRefusalTimeoutRefreshAndReassignRunningAndDeleteStackPruning() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")

        // Specify refusal shows reason inline; timeout refreshes before offering retry.
        kanban.openTask("g1", "t_triage").join()
        fake.specifyOutcome = KanbanAuxOutcome(false, "t_triage", "aux model not configured", null, false, emptyList())
        kanban.specifyTask().join()
        assertEquals("aux model not configured", kanban.task.value?.actionError)

        fake.writeFailure = HermesException.Timeout("HTTP request")
        val taskReadsBefore = fake.calls("kanbanTask").size
        val boardReadsBefore = fake.calls("kanbanBoard").size
        kanban.specifyTask().join()
        assertTrue("timed-out specify refreshed task", fake.calls("kanbanTask").size > taskReadsBefore)
        assertTrue("timed-out specify refreshed board", fake.calls("kanbanBoard").size > boardReadsBefore)
        assertTrue(kanban.task.value!!.actionTimedOut)
        assertNull(kanban.task.value?.pendingAction)

        // Decompose fanout surfaces child count notice.
        fake.writeFailure = null
        fake.decomposeOutcome = KanbanAuxOutcome(true, "t_triage", null, null, true, listOf("c1", "c2"))
        kanban.decomposeTask().join()
        assertEquals(KanbanTaskNotice.Decomposed(2, null), kanban.task.value?.actionNotice)

        // Running task: delete refused, reclaim works, confirmed reassign passes reclaimFirst=true.
        kanban.openTask("g1", "t_build").join()
        kanban.deleteTask().join()
        assertTrue("running task cannot be deleted", fake.calls("kanbanDeleteTask").isEmpty())
        kanban.reassignTask("reviewer", reclaimFirst = true).join()
        assertEquals(listOf("kanbanReassignTask g1 t_build default reviewer true"), fake.calls("kanbanReassignTask"))

        // Delete on nested Back stack removes id from stack and reloads parent; deleting root closes detail.
        kanban.selectBoard("g1", "research").join()
        kanban.openTask("g1", "r1").join()
        kanban.openLinkedTask("r2")?.join()
        assertEquals(listOf("r1", "r2"), kanban.task.value?.stack)
        kanban.deleteTask().join()
        assertEquals(listOf("kanbanDeleteTask g1 r2 research"), fake.calls("kanbanDeleteTask"))
        assertEquals(listOf("r1"), kanban.task.value?.stack)
        kanban.deleteTask().join()
        assertNull("deleting last task closes detail", kanban.task.value)

        // Nudge dispatcher acknowledges result with pinned board slug.
        fake.dispatchOutcome = KanbanDispatchOutcome(2u, 0u, 0u, false)
        kanban.nudgeDispatcher("g1").join()
        assertEquals(listOf("kanbanDispatch g1 research"), fake.calls("kanbanDispatch"))
        assertEquals(KanbanBoardNotice.Dispatched(KanbanDispatchOutcome(2u, 0u, 0u, false)), kanban.state("g1").notice)
    }

    @Test
    fun pausedOrNoRestGatewayRefusesAllWritesWithZeroCalls() = kanbanModel(configure = { rest = false }) { fake, model ->
        val kanban = model.kanban
        eventually("no REST") { kanban.state("g1").availability == KanbanAvailability.NoRest }
        kanban.openNewTask("g1")
        assertNull(kanban.newTask.value)
        kanban.nudgeDispatcher("g1").join()
        assertTrue(fake.calls.isEmpty())
    }

    @Test
    fun currentBoardSwitchResolvesConcreteSlugForReadsAndWrites() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        assertEquals("default", kanban.state("g1").pinnedBoard)
        assertEquals("kanbanBoard g1 default", fake.calls("kanbanBoard").last())

        // CLI switches the server's current board: background refresh resolves and pins the concrete slug.
        fake.boards = fake.boards.map { it.copy(current = it.slug == "research") }
        fake.boardsBySlug[null] = fake.boardsBySlug.getValue("research")
        kanban.refresh("g1")
        assertEquals("research", kanban.state("g1").pinnedBoard)
        assertEquals("kanbanBoard g1 research", fake.calls("kanbanBoard").last())
        assertEquals(listOf("r1"), kanban.state("g1").board?.columns?.flatMap { it.cards }?.map { it.id })

        // Even if the server switches back before the next load, task reads and writes stay on the displayed board.
        fake.boards = fake.boards.map { it.copy(current = it.slug == "default") }
        fake.boardsBySlug[null] = fake.boardsBySlug.getValue("default")
        kanban.openTask("g1", "r1").join()
        assertEquals("kanbanTask g1 r1 research", fake.calls("kanbanTask").last())
        kanban.openNewTask("g1")
        assertEquals("research", kanban.newTask.value?.board)
        kanban.dismissNewTask()
        fake.writeFailure = HermesException.Connection("offline")
        kanban.nudgeDispatcher("g1").join()
        assertEquals("kanbanDispatch g1 research", fake.calls("kanbanDispatch").last())
        fake.writeFailure = null
        kanban.setCommentDraft("Pinned check")
        kanban.addComment().join()
        assertEquals("kanbanAddComment g1 r1 research", fake.calls("kanbanAddComment").last())
        assertEquals("default", kanban.state("g1").pinnedBoard)
        assertEquals("kanbanBoard g1 default", fake.calls("kanbanBoard").last())
    }

    @Test
    fun disconnectDuringWritesClearsInFlightFlagsAndPreservesDraft() = kanbanModel { fake, model ->
        val kanban = model.kanban
        suspend fun setConn(online: Boolean) {
            fake.setConnection("g1", if (online) ConnectionStatus.Connected else ConnectionStatus.Reconnecting(1u, 1_000u, "dropped"))
            eventually("conn=$online") { (model.connections.value["g1"] == ConnectionState.Connected) == online }
        }
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")

        // New-task failure across disconnect clears submitting and keeps draft + key; racing success closes form.
        kanban.openNewTask("g1")
        val key = kanban.newTask.value!!.idempotencyKey
        kanban.updateNewTask { it.copy(title = "Keep draft") }
        val failGate = CompletableDeferred<Unit>().also { fake.writeGate = it }
        val failJob = kanban.submitNewTask()
        assertTrue(kanban.newTask.value!!.submitting)
        setConn(false)
        kanban.dismissNewTask()
        fake.writeFailure = HermesException.Connection("dropped")
        val readsBefore = fake.calls("kanbanBoard").size
        failGate.complete(Unit); failJob.join()
        assertFalse(kanban.newTask.value!!.submitting)
        assertEquals("Keep draft", kanban.newTask.value?.title)
        assertEquals(key, kanban.newTask.value?.idempotencyKey)
        assertTrue(kanban.newTask.value?.error.orEmpty().contains("dropped"))
        assertEquals("no board read while offline", readsBefore, fake.calls("kanbanBoard").size)

        fake.writeFailure = null
        setConn(true)
        val okGate = CompletableDeferred<Unit>().also { fake.writeGate = it }
        val okJob = kanban.submitNewTask()
        setConn(false)
        okGate.complete(Unit); okJob.join()
        assertNull("form closed on racing success", kanban.newTask.value)
        assertEquals(key, fake.createdRequests.last().second.idempotencyKey)

        // Nudge and task write clear nudging / pendingAction across disconnect.
        setConn(true)
        val nudgeGate = CompletableDeferred<Unit>().also { fake.writeGate = it }
        val nudgeJob = kanban.nudgeDispatcher("g1")
        assertTrue(kanban.state("g1").nudging)
        setConn(false); fake.writeFailure = HermesException.Connection("dropped")
        nudgeGate.complete(Unit); nudgeJob.join()
        assertFalse(kanban.state("g1").nudging)

        setConn(true)
        kanban.openTask("g1", "t_blocked").join()
        val taskGate = CompletableDeferred<Unit>().also { fake.writeGate = it }
        val unblockJob = kanban.unblockTask()
        assertEquals(KanbanTaskAction.Unblock, kanban.task.value?.pendingAction)
        setConn(false)
        taskGate.complete(Unit); unblockJob.join()
        assertNull(kanban.task.value?.pendingAction)
        assertTrue(kanban.task.value?.actionError.orEmpty().contains("dropped"))
    }

    @Test
    fun failedTimeoutRecoveryShowsFailureAndBlocksRetryUntilReload() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        kanban.openTask("g1", "t_triage").join()

        fake.writeFailure = HermesException.Timeout("HTTP request")
        fake.taskFailure = HermesException.Connection("gateway unreachable")
        kanban.specifyTask().join()
        val afterTimeout = kanban.task.value!!
        assertNull(afterTimeout.pendingAction)
        assertFalse("must not claim refresh succeeded", afterTimeout.actionTimedOut)
        assertTrue("retry stays blocked until reload", afterTimeout.needsReloadBeforeRetry)
        assertTrue(afterTimeout.actionError.orEmpty().contains("gateway unreachable"))

        // Retrying Specify or Decompose is blocked until a reload succeeds.
        fake.writeFailure = null
        kanban.specifyTask().join()
        kanban.decomposeTask().join()
        assertEquals(1, fake.calls("kanbanSpecifyTask").size)
        assertTrue(fake.calls("kanbanDecomposeTask").isEmpty())

        // A failed reload keeps retry disabled; a successful reload clears the block.
        kanban.reloadTask()!!.join()
        assertTrue(kanban.task.value!!.needsReloadBeforeRetry)
        fake.taskFailure = null
        kanban.reloadTask()!!.join()
        assertFalse(kanban.task.value!!.needsReloadBeforeRetry)
        assertNull(kanban.task.value?.actionError)
        kanban.specifyTask().join()
        assertEquals(2, fake.calls("kanbanSpecifyTask").size)
    }

    @Test
    fun inFlightTaskActionGuardPersistsAcrossBackAndReopen() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        kanban.openTask("g1", "t_triage").join()

        val gate = CompletableDeferred<Unit>()
        fake.writeGate = gate
        val first = kanban.specifyTask()
        assertEquals(KanbanTaskAction.Specify, kanban.task.value?.pendingAction)

        assertNull(kanban.closeTask())
        assertNull(kanban.task.value)
        kanban.openTask("g1", "t_triage").join()
        assertEquals(KanbanTaskAction.Specify, kanban.task.value?.pendingAction)

        kanban.specifyTask().join()
        kanban.decomposeTask().join()
        assertEquals("duplicate specify prevented", 1, fake.calls("kanbanSpecifyTask").size)
        assertTrue("competing decompose prevented", fake.calls("kanbanDecomposeTask").isEmpty())

        gate.complete(Unit)
        first.join()
        assertNull(kanban.task.value?.pendingAction)
        assertEquals(KanbanTaskNotice.Specified("Specified"), kanban.task.value?.actionNotice)
    }

    // MARK: - K3: needs-you tracker, cadence, lifecycle, tap routing, and M1 review/reply actions

    @Test
    fun needsTrackerHandlesBaselineDiffReentryKindSwitchPerBoardIsolationAndGatewayLifecycle() {
        val tracker = KanbanNeedsTracker()
        val a1 = KanbanNeed(null, "default", "Default", "t1", "Ask key", KanbanNeedKind.INPUT, "Which key?")
        val b1 = KanbanNeed(null, "research", "Research", "r1", "Check draft", KanbanNeedKind.REVIEW, null)

        // First scan per gateway is a silent baseline: rows populate, zero notifications.
        val base = tracker.reconcileGateway("g1", listOf(a1, b1))
        assertTrue(base.notify.isEmpty() && base.withdraw.isEmpty())
        assertEquals(listOf("t1", "r1"), tracker.items.map { it.need.taskId })
        assertEquals(listOf("default", "research"), tracker.priorBoards("g1"))

        // Per-board error preserves `research` while `default` updates cleanly.
        val a2 = KanbanNeed(null, "default", "Default", "t2", "New question", KanbanNeedKind.INPUT, "Region?")
        val isolated = tracker.reconcileGateway("g1", listOf(a2), failedBoards = setOf("research"))
        assertEquals(listOf("t2"), isolated.notify.map { it.need.taskId })
        assertEquals(listOf(kanbanNotificationIdentifier("g1", "default", "t1")), isolated.withdraw)
        assertEquals(setOf("t2", "r1"), tracker.items.map { it.need.taskId }.toSet())

        // Single-board read reconciles ONLY that board; `t2` leaves, `r1` stays untouched.
        val singleClear = tracker.reconcileBoard("g1", "default", emptyList())
        assertTrue(singleClear.notify.isEmpty())
        assertEquals(listOf(kanbanNotificationIdentifier("g1", "default", "t2")), singleClear.withdraw)
        assertEquals(listOf("r1"), tracker.items.map { it.need.taskId })

        // Re-entering notifies again.
        val reenter = tracker.reconcileBoard("g1", "default", listOf(a2))
        assertEquals(listOf("t2"), reenter.notify.map { it.need.taskId })

        // Kind transition on same task withdraws old key and notifies new key.
        val t2Review = a2.copy(kind = KanbanNeedKind.REVIEW)
        val switched = tracker.reconcileBoard("g1", "default", listOf(t2Review))
        assertEquals(listOf(kanbanNotificationIdentifier("g1", "default", "t2")), switched.withdraw)
        assertEquals(listOf(KanbanNeedKind.REVIEW), switched.notify.map { it.need.kind })

        // Pause/disconnect hides items & withdraws alerts while keeping dedupe state.
        val hidden = tracker.hideGateway("g1")
        assertTrue(tracker.items.isEmpty())
        assertEquals(2, hidden.size)
        val afterReconnect = tracker.reconcileGateway("g1", listOf(t2Review, b1))
        assertTrue("dedupe state survived disconnect", afterReconnect.notify.isEmpty())
        assertEquals(2, tracker.items.size)

        // Removing the gateway forgets dedupe state, so re-adding behaves as a fresh silent baseline.
        assertEquals(2, tracker.forgetGateway("g1").size)
        assertTrue(tracker.items.isEmpty())
        val fresh = tracker.reconcileGateway("g1", listOf(a1))
        assertTrue(fresh.notify.isEmpty() && fresh.withdraw.isEmpty())
    }

    @Test
    fun cadenceSwitchesBetweenActiveStayConnectedAndStopped() {
        assertEquals(KANBAN_NEEDS_ACTIVE_MS, kanbanNeedsIntervalMs(appActive = true, stayConnectedServiceRunning = false))
        assertEquals(KANBAN_NEEDS_ACTIVE_MS, kanbanNeedsIntervalMs(appActive = true, stayConnectedServiceRunning = true))
        assertEquals(KANBAN_NEEDS_BACKGROUND_MS, kanbanNeedsIntervalMs(appActive = false, stayConnectedServiceRunning = true))
        assertNull(kanbanNeedsIntervalMs(appActive = false, stayConnectedServiceRunning = false))
    }

    @Test
    fun needsLoopBaselinesNotifiesWithdrawsOnLeaveDisconnectAndPause() {
        val deliverer = RecordingKanbanDeliverer()
        val need1 = KanbanNeed("g1", "default", "Default", "t_blocked", "Need key", KanbanNeedKind.INPUT, "Which key?")
        val need2 = KanbanNeed("g1", "research", "Research lab", "r1", "Review draft", KanbanNeedKind.REVIEW, "Ready")
        kanbanModel(
            notifications = deliverer,
            configure = { needsScan = KanbanNeedsScan(listOf(need1), emptyList()) },
        ) { fake, model ->
            eventually("initial silent baseline loaded") { model.kanban.needs.value.map { it.need.taskId } == listOf("t_blocked") }
            assertTrue("first scan is silent", deliverer.delivered.isEmpty())

            // New item enters -> posts notification.
            fake.needsScan = KanbanNeedsScan(listOf(need1, need2), emptyList())
            model.kanban.triggerNeedsScan("g1").join()
            assertEquals(listOf("r1"), deliverer.delivered.map { it.target.taskId })
            assertEquals(KanbanNeedKind.REVIEW, deliverer.delivered.single().kind)

            // Item leaves -> withdraws its notification.
            fake.needsScan = KanbanNeedsScan(listOf(need1), emptyList())
            model.kanban.triggerNeedsScan("g1").join()
            assertTrue(kanbanNotificationIdentifier("g1", "research", "r1") in deliverer.withdrawn)
            assertEquals(listOf("t_blocked"), model.kanban.needs.value.map { it.need.taskId })

            // Spontaneous disconnect hides items and withdraws notifications (M3).
            fake.setConnection("g1", ConnectionStatus.Disconnected)
            eventually("items hidden on disconnect") { model.kanban.needs.value.isEmpty() }
            assertTrue(kanbanNotificationIdentifier("g1", "default", "t_blocked") in deliverer.withdrawn)

            // Reconnect restores items silently (dedupe state kept), then pause withdraws again.
            fake.setConnection("g1", ConnectionStatus.Connected)
            eventually("items restored on reconnect") { model.kanban.needs.value.map { it.need.taskId } == listOf("t_blocked") }
            assertEquals("no re-notify for already-seen item", 1, deliverer.delivered.size)
            model.setGatewayPaused("g1", true)
            assertTrue(model.kanban.needs.value.isEmpty())
            assertTrue(deliverer.withdrawn.count { it == kanbanNotificationIdentifier("g1", "default", "t_blocked") } >= 2)
        }
    }

    @Test
    fun openTaskSelectsBoardFirstRefusesPausedAndNeverFallsBackOn404() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        kanban.refresh("g1")
        assertEquals("default", kanban.state("g1").writeBoardSlug)

        // Open task on board B ("research"): switches board to research BEFORE/WITH loading task.
        model.openKanbanTask("g1", "research", "r1")
        assertEquals("research", kanban.state("g1").selectedBoard)
        assertEquals("research", kanban.state("g1").pinnedBoard)
        assertEquals("r1", kanban.task.value?.taskId)
        assertEquals("research", kanban.task.value?.writeBoard)
        assertEquals("kanbanTask g1 r1 research", fake.calls("kanbanTask").last())

        // Missing board never falls back to current board.
        model.openKanbanTask("g1", "vanished", "r1")
        assertEquals(KANBAN_TASK_UNAVAILABLE, model.chat.lastNotice.value)
        assertEquals("research", kanban.state("g1").selectedBoard)

        // Paused gateway is never resumed on tap.
        model.setGatewayPaused("g1", true)
        model.openKanbanTask("g1", "research", "r1")
        assertTrue(model.isGatewayPaused("g1"))
        assertEquals(KANBAN_TASK_UNAVAILABLE, model.chat.lastNotice.value)
    }

    @Test
    fun openKanbanTaskWaitsForColdStartDiscoveryAndResumeWhileRejectingMissingAndFailed() {
        val connectGate = CompletableDeferred<Unit>()
        val boardsGate = CompletableDeferred<Unit>()
        kanbanModel(waitConnected = false, configure = { this.connectGate = connectGate; this.boardsGate = boardsGate }) { fake, model ->
            val coldTap = model.launchOpenKanbanTask("g1", "research", "r1")
            eventually("dialing") { model.stateFor("g1") == ConnectionState.Connecting }
            assertTrue(coldTap.isActive && model.chat.lastNotice.value == null)
            connectGate.complete(Unit)
            eventually("probing") { model.stateFor("g1") == ConnectionState.Connected && fake.calls("kanbanBoards").isNotEmpty() }
            assertTrue(coldTap.isActive && model.chat.lastNotice.value == null)
            boardsGate.complete(Unit)
            coldTap.join()
            assertEquals("r1", model.kanban.task.value?.taskId)
            assertEquals("research", model.kanban.state("g1").selectedBoard)

            model.kanban.dismissTask()
            fake.setConnection("g1", ConnectionStatus.Reconnecting(0u, 1_000u, "resuming"))
            eventually("reconnecting") { model.stateFor("g1") is ConnectionState.Reconnecting }
            val resumeTap = model.launchOpenKanbanTask("g1", "default", "t_blocked")
            fake.setConnection("g1", ConnectionStatus.Connected)
            resumeTap.join()
            assertEquals("t_blocked", model.kanban.task.value?.taskId)

            model.openKanbanTask("unknown", "default", "t1")
            assertEquals(KANBAN_TASK_UNAVAILABLE, model.chat.lastNotice.value)
            model.chat._lastNotice.value = null
            fake.setConnection("g1", ConnectionStatus.Failed("offline"))
            eventually("failed") { model.stateFor("g1") is ConnectionState.Failed }
            model.openKanbanTask("g1", "default", "t_blocked")
            assertEquals(KANBAN_TASK_UNAVAILABLE, model.chat.lastNotice.value)
        }
    }

    @Test
    fun transientDiscoveryFailureRetriesOnNeedsCadenceAndStopsWhenMissing() {
        val need = KanbanNeed("g1", "default", "Default", "t_blocked", "Need key", KanbanNeedKind.INPUT, "Which key?")
        kanbanModel(configure = { boardsFailure = HermesException.Connection("timeout"); needsScan = KanbanNeedsScan(listOf(need), emptyList()) }) { fake, model ->
            eventually("retry scheduled") { model.kanban.isNeedsScanScheduled("g1") }
            assertEquals(KanbanAvailability.Unknown, model.kanban.state("g1").availability)
            assertTrue(fake.calls("kanbanNeedsYou").isEmpty())

            fake.boardsFailure = null
            model.kanban.triggerNeedsScan("g1").join()
            assertEquals(KanbanAvailability.Available, model.kanban.state("g1").availability)
            assertEquals(listOf("t_blocked"), model.kanban.needs.value.map { it.need.taskId })
            assertTrue(model.kanban.isNeedsScanScheduled("g1"))

            model.kanban.gatewayRemoved("g1")
            fake.boardsFailure = HermesException.Connection("timeout"); fake.plugin = false
            model.kanban.gatewayConnected("g1").join()
            assertTrue(model.kanban.isNeedsScanScheduled("g1"))
            fake.boardsFailure = null
            model.kanban.triggerNeedsScan("g1").join()
            assertEquals(KanbanAvailability.Missing, model.kanban.state("g1").availability)
            assertFalse(model.kanban.isNeedsScanScheduled("g1"))
            val probes = fake.calls("kanbanBoards").size
            model.kanban.triggerNeedsScan("g1").join()
            assertEquals(probes, fake.calls("kanbanBoards").size)
        }
    }

    @Test
    fun approveReReadsBeforeConfirmAndReplyTransitionsRespectM1DraftClearing() = kanbanModel { fake, model ->
        val kanban = model.kanban
        eventually("shown") { kanban.isShown("g1") }
        val revCard = kanbanCard("t_rev", "Approve copy", "review")
        fake.tasks["t_rev"] = kanbanDetail(revCard)
        kanban.refresh("g1")

        // 1. Approve pre-check succeeds while task is still in review -> opens confirm dialog; confirm approves.
        kanban.openTask("g1", "t_rev").join()
        kanban.requestApproveConfirmation().join()
        assertTrue(kanban.task.value!!.confirmApprove)
        assertTrue(fake.calls("kanbanApproveTask").isEmpty())
        kanban.confirmApproveTask().join()
        assertEquals(listOf("kanbanApproveTask g1 t_rev default"), fake.calls("kanbanApproveTask"))
        assertEquals("done", kanban.task.value!!.detail.value!!.task.status)

        // 2. Stale Approve: task moved to running before confirm -> refused, dialog does NOT open.
        fake.tasks["t_rev"] = kanbanDetail(revCard.copy(status = "running"))
        kanban.requestApproveConfirmation().join()
        assertFalse(kanban.task.value!!.confirmApprove)
        assertTrue(kanban.task.value!!.actionError.orEmpty().contains("running"))

        // 3. Reply & resume partial failure (comment posted, not resumed): clears draft and shows message (M1).
        kanban.openTask("g1", "t_blocked").join()
        kanban.setCommentDraft("Use prod key")
        fake.replyOutcome = KanbanReplyOutcome(commentPosted = true, resumed = false, message = "Reply posted; the task is now running")
        kanban.replyAndResume().join()
        assertEquals("draft cleared once comment posted", "", kanban.task.value!!.commentDraft)
        assertEquals("Reply posted; the task is now running", kanban.task.value!!.actionError)

        // 4. Failed comment keeps draft intact.
        kanban.setCommentDraft("Keep me")
        fake.writeFailure = HermesException.Connection("offline")
        kanban.requestChanges().join()
        assertEquals("Keep me", kanban.task.value!!.commentDraft)
        assertTrue(kanban.task.value!!.actionError.orEmpty().contains("offline"))
    }

    private fun kanbanModel(
        notifications: NotificationDelivering = NoOpNotificationDeliverer,
        waitConnected: Boolean = true,
        configure: KanbanFakeGateway.() -> Unit = {},
        block: suspend kotlinx.coroutines.CoroutineScope.(KanbanFakeGateway, AppModel) -> Unit,
    ) {
        val executor = Executors.newSingleThreadExecutor()
        val dispatcher = executor.asCoroutineDispatcher()
        try {
            MultiGatewayManager(directory.newFolder("cfg").absolutePath).use { manager ->
                manager.addGateway(railTestGateway("g1"))
                HermesClient(manager).use { core ->
                    val fake = KanbanFakeGateway(core).apply(configure)
                    val model = AppModel(
                        manager = manager, client = fake, notifications = notifications,
                        mainDispatcher = dispatcher, ioDispatcher = dispatcher,
                        hostResolver = { emptyArray() },
                    )
                    try {
                        runBlocking(dispatcher) {
                            withTimeout(20_000) {
                                if (waitConnected) model.connections.first { it["g1"] == ConnectionState.Connected }
                                block(fake, model)
                            }
                        }
                    } finally {
                        runBlocking(dispatcher) { model.close() }
                    }
                }
            }
        } finally {
            executor.shutdownNow()
        }
    }
}

/** The `kanban` plugin's reads of a fake gateway, over the real core for everything else. */
class KanbanFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
    private lateinit var listener: GatewayListener
    val calls = CopyOnWriteArrayList<String>()

    fun calls(method: String): List<String> = calls.filter { it.startsWith("$method ") }

    @Volatile var rest = true
    @Volatile var plugin = true
    @Volatile var connectGate: CompletableDeferred<Unit>? = null
    @Volatile var boardsGate: CompletableDeferred<Unit>? = null
    @Volatile var boardsFailure: Exception? = null
    @Volatile var boardFailure: Exception? = null
    @Volatile var taskFailure: Exception? = null
    @Volatile var writeFailure: Exception? = null
    @Volatile var writeGate: CompletableDeferred<Unit>? = null
    @Volatile var createWarning: String? = null
    @Volatile var specifyOutcome: KanbanAuxOutcome = KanbanAuxOutcome(true, "", null, "Specified", false, emptyList())
    @Volatile var decomposeOutcome: KanbanAuxOutcome = KanbanAuxOutcome(true, "", null, "Refined", false, emptyList())
    @Volatile var dispatchOutcome: KanbanDispatchOutcome = KanbanDispatchOutcome(0u, 0u, 0u, false)
    @Volatile var needsScan: KanbanNeedsScan = KanbanNeedsScan(emptyList(), emptyList())
    @Volatile var replyOutcome: KanbanReplyOutcome = KanbanReplyOutcome(commentPosted = true, resumed = true, message = null)
    val createdRequests = CopyOnWriteArrayList<Pair<String?, KanbanCreateTask>>()
    @Volatile var boards = listOf(
        KanbanBoardInfo("default", "Default", null, current = true, archived = false, total = 4u, counts = null),
        KanbanBoardInfo("research", "Research lab", null, current = false, archived = false, total = 2u, counts = null),
    )
    /** By slug; `null` is the current board. */
    val boardsBySlug = mutableMapOf<String?, KanbanBoard>(
        null to kanbanBoard(
            kanbanCard("t_triage", "Sort inbox", "triage"),
            kanbanCard("t_todo", "Write the docs", "todo", assignee = "writer"),
            kanbanCard("t_build", "Build the feature", "running", assignee = "coder", currentRunStartedAt = 1_500),
            kanbanCard("t_review", "Review the PR", "running", assignee = "reviewer"),
            kanbanCard("t_blocked", "Need key", "blocked", assignee = "coder"),
            now = 2_000,
        ),
        "research" to kanbanBoard(kanbanCard("r1", "Read the papers", "ready"), now = 2_000),
    ).also { it["default"] = it.getValue(null) }
    val tasks = mutableMapOf(
        "t_triage" to kanbanDetail(kanbanCard("t_triage", "Sort inbox", "triage")),
        "t_build" to kanbanDetail(kanbanCard("t_build", "Build the feature", "running", assignee = "coder")),
        "t_blocked" to kanbanDetail(kanbanCard("t_blocked", "Need key", "blocked", assignee = "coder")),
        "r1" to kanbanDetail(kanbanCard("r1", "Read the papers", "ready"), children = listOf("r2")),
        "r2" to kanbanDetail(kanbanCard("r2", "Summarise", "todo"), parents = listOf("r1")),
    )

    override fun setListener(listener: GatewayListener) {
        this.listener = listener
    }

    override suspend fun connect(gatewayId: String) {
        connectGate?.await()
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
    }

    fun setConnection(gatewayId: String, status: ConnectionStatus) {
        listener.onConnectionState(gatewayId, status)
    }

    override suspend fun connectSsh(gatewayId: String, answers: SshAnswers): SshConnectOutcome {
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        return SshConnectOutcome.Connected
    }

    override fun hasRestAccess(gatewayId: String): Boolean = rest

    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
        listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

    override suspend fun kanbanBoards(gatewayId: String): List<KanbanBoardInfo>? {
        calls += "kanbanBoards $gatewayId"
        boardsGate?.await()
        boardsFailure?.let { throw it }
        return boards.takeIf { plugin }
    }

    override suspend fun kanbanBoard(gatewayId: String, board: String?, tenant: String?): KanbanBoard? {
        calls += "kanbanBoard $gatewayId ${board ?: "-"}"
        boardFailure?.let { throw it }
        if (!plugin) return null
        return boardsBySlug[board] ?: throw HermesException.Rpc(404L, "board '$board' does not exist")
    }

    override suspend fun kanbanTask(gatewayId: String, taskId: String, board: String?): KanbanTaskDetail {
        calls += "kanbanTask $gatewayId $taskId ${board ?: "-"}"
        taskFailure?.let { throw it }
        return tasks[taskId] ?: throw HermesException.Rpc(404L, "task $taskId not found")
    }

    private suspend fun beforeWrite() {
        writeGate?.let { gate -> writeGate = null; gate.await() }
        writeFailure?.let { throw it }
    }

    override suspend fun kanbanCreateTask(gatewayId: String, board: String?, task: KanbanCreateTask): KanbanCreatedTask {
        calls += "kanbanCreateTask $gatewayId ${board ?: "-"}"
        createdRequests += board to task
        beforeWrite()
        return KanbanCreatedTask("t_created", if (task.triage) "triage" else "ready", createWarning)
    }

    override suspend fun kanbanAddComment(gatewayId: String, taskId: String, board: String?, body: String) {
        calls += "kanbanAddComment $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        tasks[taskId]?.let { d ->
            tasks[taskId] = d.copy(comments = d.comments + KanbanComment(d.comments.size + 1L, "dashboard", body, 2_000))
        }
    }

    override suspend fun kanbanUnblockTask(gatewayId: String, taskId: String, board: String?) {
        calls += "kanbanUnblockTask $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        tasks[taskId]?.let { d -> tasks[taskId] = d.copy(task = d.task.copy(status = "ready")) }
    }

    override suspend fun kanbanReassignTask(gatewayId: String, taskId: String, board: String?, assignee: String?, reclaimFirst: Boolean) {
        calls += "kanbanReassignTask $gatewayId $taskId ${board ?: "-"} ${assignee ?: "-"} $reclaimFirst"
        beforeWrite()
        tasks[taskId]?.let { d ->
            val nextStatus = if (reclaimFirst && d.task.status == "running") "ready" else d.task.status
            tasks[taskId] = d.copy(task = d.task.copy(assignee = assignee, status = nextStatus))
        }
    }

    override suspend fun kanbanReclaimTask(gatewayId: String, taskId: String, board: String?) {
        calls += "kanbanReclaimTask $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        tasks[taskId]?.let { d -> tasks[taskId] = d.copy(task = d.task.copy(status = "ready")) }
    }

    override suspend fun kanbanSpecifyTask(gatewayId: String, taskId: String, board: String?): KanbanAuxOutcome {
        calls += "kanbanSpecifyTask $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        return specifyOutcome.copy(taskId = taskId)
    }

    override suspend fun kanbanDecomposeTask(gatewayId: String, taskId: String, board: String?): KanbanAuxOutcome {
        calls += "kanbanDecomposeTask $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        return decomposeOutcome.copy(taskId = taskId)
    }

    override suspend fun kanbanDispatch(gatewayId: String, board: String?): KanbanDispatchOutcome {
        calls += "kanbanDispatch $gatewayId ${board ?: "-"}"
        beforeWrite()
        return dispatchOutcome
    }

    override suspend fun kanbanDeleteTask(gatewayId: String, taskId: String, board: String?) {
        calls += "kanbanDeleteTask $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        tasks.remove(taskId)
    }

    override suspend fun kanbanNeedsYou(gatewayId: String, priorBoards: List<String>): KanbanNeedsScan? {
        calls += "kanbanNeedsYou $gatewayId"
        return needsScan.takeIf { plugin }
    }

    override suspend fun kanbanApproveTask(gatewayId: String, taskId: String, board: String?) {
        calls += "kanbanApproveTask $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        tasks[taskId]?.let { d -> tasks[taskId] = d.copy(task = d.task.copy(status = "done")) }
    }

    override suspend fun kanbanReplyAndResume(gatewayId: String, taskId: String, board: String?, body: String): KanbanReplyOutcome {
        calls += "kanbanReplyAndResume $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        if (replyOutcome.resumed) tasks[taskId]?.let { d -> tasks[taskId] = d.copy(task = d.task.copy(status = "ready")) }
        return replyOutcome
    }

    override suspend fun kanbanRequestChanges(gatewayId: String, taskId: String, board: String?, body: String): KanbanReplyOutcome {
        calls += "kanbanRequestChanges $gatewayId $taskId ${board ?: "-"}"
        beforeWrite()
        if (replyOutcome.resumed) tasks[taskId]?.let { d -> tasks[taskId] = d.copy(task = d.task.copy(status = "ready")) }
        return replyOutcome
    }
}

private class RecordingKanbanDeliverer : NotificationDelivering {
    val delivered = CopyOnWriteArrayList<KanbanNotificationPayload>()
    val withdrawn = CopyOnWriteArrayList<String>()
    override fun setActivationHandler(handler: (SessionRef) -> Unit) = Unit
    override fun requestAuthorizationIfNeeded() = Unit
    override suspend fun authorizationStatus(): NotificationAuthorizationStatus = NotificationAuthorizationStatus.Authorized
    override fun deliver(payload: UserNotificationPayload) = Unit
    override fun withdraw(identifiers: List<String>) = Unit
    override fun updateDock(pendingCount: Int, requestAttention: Boolean) = Unit
    override fun deliverKanban(payload: KanbanNotificationPayload) { delivered += payload }
    override fun withdrawKanban(identifiers: List<String>) { withdrawn += identifiers }
}

fun kanbanCard(
    id: String,
    title: String = id.uppercase(),
    status: String = "todo",
    assignee: String? = null,
    startedAt: Long? = null,
    currentRunStartedAt: Long? = null,
    blockKind: String? = null,
) = KanbanCard(
    id = id, title = title, status = status, assignee = assignee, tenant = null, priority = 0, createdAt = 1_000,
    startedAt = startedAt, currentRunStartedAt = currentRunStartedAt, completedAt = null, latestSummary = null,
    blockKind = blockKind, parentCount = 0u, childCount = 0u, commentCount = 0u, progress = null,
    warningCount = 0u, warningSeverity = null,
)

/** A board with [cards] in their status's column. */
fun kanbanBoard(vararg cards: KanbanCard, now: Long? = null) = KanbanBoard(
    board = null,
    columns = KANBAN_COLUMNS.map { key -> KanbanColumn(key, cards.filter { it.status == key }) },
    tenants = emptyList(),
    assignees = cards.mapNotNull { it.assignee }.distinct().sorted(),
    latestEventId = 1u,
    now = now,
)

fun kanbanDetail(card: KanbanCard, parents: List<String> = emptyList(), children: List<String> = emptyList()) = KanbanTaskDetail(
    task = KanbanTask(
        id = card.id, title = card.title, body = "Body of ${card.id}", status = card.status, assignee = card.assignee,
        tenant = null, priority = 0, createdBy = "user", createdAt = 1_000, startedAt = null, currentRunStartedAt = null,
        completedAt = null, latestSummary = null, result = null, blockKind = null, lastFailureError = null,
        warningCount = 0u, warningSeverity = null,
    ),
    comments = emptyList(),
    parents = parents.map { KanbanLinkedTask(it, it.uppercase(), "ready") },
    children = children.map { KanbanLinkedTask(it, it.uppercase(), "todo") },
    childResults = emptyList(),
    runs = emptyList(),
    attachments = emptyList(),
)
