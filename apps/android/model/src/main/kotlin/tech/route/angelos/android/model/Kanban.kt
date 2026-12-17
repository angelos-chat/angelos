package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.KanbanBoard
import tech.route.angelos.android.core.KanbanBoardInfo
import tech.route.angelos.android.core.KanbanCard
import tech.route.angelos.android.core.KanbanCreateTask
import tech.route.angelos.android.core.KanbanDispatchOutcome
import tech.route.angelos.android.core.KanbanLinkedTask
import tech.route.angelos.android.core.KanbanNeed
import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.core.KanbanReplyOutcome
import tech.route.angelos.android.core.KanbanTaskDetail
import tech.route.angelos.android.core.kanbanNotificationIdentifier
import tech.route.angelos.android.core.kanbanNotificationText
import tech.route.angelos.android.core.needsYouFromBoard
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

// Kanban K1–K2, read and act on the board: the gateway's `kanban` dashboard
// plugin through `core/src/kanban.rs`. Writes refresh after succeeding (never optimistic) and pin
// the concrete slug of the displayed board.

/** The board's columns, left to right (the core's `KANBAN_COLUMNS`). */
val KANBAN_COLUMNS: List<String> = listOf("triage", "todo", "scheduled", "ready", "running", "blocked", "review", "done")

/** "In progress": its cards are shown in lanes by profile. */
const val KANBAN_IN_PROGRESS = "running"

/** How often a visible board is read again while the app is in the foreground. */
const val KANBAN_REFRESH_MS = 5_000L

/** Needs-you scan cadence while the app is active vs backgrounded with Stay connected running (D5). */
const val KANBAN_NEEDS_ACTIVE_MS = 30_000L
const val KANBAN_NEEDS_BACKGROUND_MS = 60_000L
const val KANBAN_TASK_UNAVAILABLE = "This task is no longer available."

/** Scan interval per D5: 30 s active, 60 s only while Stay-connected service is running, else stopped. */
fun kanbanNeedsIntervalMs(appActive: Boolean, stayConnectedServiceRunning: Boolean): Long? = when {
    appActive -> KANBAN_NEEDS_ACTIVE_MS
    stayConnectedServiceRunning -> KANBAN_NEEDS_BACKGROUND_MS
    else -> null
}

/** Whether a gateway's Kanban can be shown. */
enum class KanbanAvailability {
    /** Not asked yet, or the question failed: hidden until the plugin answers. */
    Unknown,

    /** The plugin answered: the tab shows while the gateway is connected. */
    Available,

    /** The gateway has no `kanban` plugin (its routes 404). */
    Missing,

    /** The gateway's credential gives no REST access (a ticket), and Kanban is REST only. */
    NoRest,
}

/** Board-level notice shown above the column list (dismissible). */
sealed interface KanbanBoardNotice {
    data class Warning(val message: String) : KanbanBoardNotice
    data class Dispatched(val outcome: KanbanDispatchOutcome) : KanbanBoardNotice
    data class Error(val message: String) : KanbanBoardNotice
}

/** Task-level inline status notice after a write. */
sealed interface KanbanTaskNotice {
    data class Specified(val newTitle: String?) : KanbanTaskNotice
    data class Decomposed(val childCount: Int, val newTitle: String?) : KanbanTaskNotice
    data class Warning(val message: String) : KanbanTaskNotice
    data class SavedRefreshFailed(val reason: String) : KanbanTaskNotice
}

/** Actions that can be in flight on a single task detail. */
enum class KanbanTaskAction { Comment, Unblock, Approve, RequestChanges, ReplyAndResume, StopWorker, Reassign, Specify, Decompose, Delete }

/** Status-derived action availability for a loaded task detail (D2, D3, D5, D10). */
data class KanbanTaskActionSet(
    val primary: KanbanTaskAction? = null,
    val canReassign: Boolean = true,
    val reassignRequiresStopConfirm: Boolean = false,
    val canDecompose: Boolean = false,
    val canAddChild: Boolean = true,
    val canDelete: Boolean = true,
    val deleteBlockedByRunning: Boolean = false,
    val canRequestChanges: Boolean = false,
    val canReplyAndResume: Boolean = false,
)

/** Which actions a task's status permits. */
fun kanbanTaskActions(status: String): KanbanTaskActionSet = when (status) {
    "triage" -> KanbanTaskActionSet(primary = KanbanTaskAction.Specify, canDecompose = true)
    "blocked" -> KanbanTaskActionSet(primary = KanbanTaskAction.Unblock, canReplyAndResume = true)
    "scheduled" -> KanbanTaskActionSet(primary = KanbanTaskAction.Unblock)
    "review" -> KanbanTaskActionSet(primary = KanbanTaskAction.Approve, canRequestChanges = true)
    KANBAN_IN_PROGRESS -> KanbanTaskActionSet(
        primary = KanbanTaskAction.StopWorker, reassignRequiresStopConfirm = true, canDelete = false, deleteBlockedByRunning = true,
    )
    "done", "archived" -> KanbanTaskActionSet(canReassign = false)
    else -> KanbanTaskActionSet()
}

/** Structured deep-link target for a Kanban task (D9). */
data class KanbanTaskTarget(val gatewayId: String, val board: String, val taskId: String)

/** Dedupe key for needs-you alerts: structured fields per D6. */
data class KanbanNeedKey(val gatewayId: String, val board: String, val taskId: String, val kind: KanbanNeedKind)

/** One outstanding Kanban task across any connected gateway. */
data class KanbanNeedEntry(val gatewayId: String, val need: KanbanNeed) {
    val key: KanbanNeedKey get() = KanbanNeedKey(gatewayId, need.board, need.taskId, need.kind)
    val target: KanbanTaskTarget get() = KanbanTaskTarget(gatewayId, need.board, need.taskId)
    val notificationId: String get() = kanbanNotificationIdentifier(gatewayId, need.board, need.taskId)
}

/** Notification changes produced by reconciling a gateway or single board (D6). */
data class KanbanNeedsDiff(val notify: List<KanbanNeedEntry>, val withdraw: List<String>) {
    companion object { val None = KanbanNeedsDiff(emptyList(), emptyList()) }
}

/**
 * Pure in-memory needs-you state and dedupe tracker (D4, D6).
 * First successful gateway scan fills rows/badge silently; keys notify on entry and withdraw on
 * leave; pause/disconnect hides items while keeping dedupe state; removal forgets everything.
 */
class KanbanNeedsTracker {
    private val baselined = HashSet<String>()
    private val outstanding = LinkedHashMap<String, List<KanbanNeedEntry>>()
    private val seen = HashMap<String, Set<KanbanNeedKey>>()

    val items: List<KanbanNeedEntry> get() = outstanding.values.flatten()

    fun priorBoards(gatewayId: String): List<String> =
        (outstanding[gatewayId].orEmpty().map { it.need.board } + seen[gatewayId].orEmpty().map { it.board }).distinct()

    fun reconcileGateway(gatewayId: String, scanned: List<KanbanNeed>, failedBoards: Set<String> = emptySet()): KanbanNeedsDiff =
        reconcile(gatewayId, scanned.filter { it.board !in failedBoards }, { it in failedBoards }, markBaselined = true)

    fun reconcileBoard(gatewayId: String, board: String, boardNeeds: List<KanbanNeed>): KanbanNeedsDiff =
        reconcile(gatewayId, boardNeeds, { it != board }, markBaselined = false)

    private fun reconcile(
        gatewayId: String,
        incoming: List<KanbanNeed>,
        keepBoard: (String) -> Boolean,
        markBaselined: Boolean,
    ): KanbanNeedsDiff {
        val freshEntries = incoming.map { KanbanNeedEntry(gatewayId, it.copy(gateway = gatewayId)) }
        val prevSeen = seen[gatewayId].orEmpty()
        val prevChecked = prevSeen.filterTo(HashSet()) { !keepBoard(it.board) }
        val freshKeys = freshEntries.mapTo(HashSet()) { it.key }
        val silent = if (markBaselined) baselined.add(gatewayId) else (gatewayId !in baselined)
        outstanding[gatewayId] = outstanding[gatewayId].orEmpty().filter { keepBoard(it.need.board) } + freshEntries
        seen[gatewayId] = prevSeen.filter { keepBoard(it.board) }.toSet() + freshKeys
        if (silent) return KanbanNeedsDiff.None
        val withdraw = (prevChecked - freshKeys).map { kanbanNotificationIdentifier(it.gatewayId, it.board, it.taskId) }.distinct()
        return KanbanNeedsDiff(freshEntries.filter { it.key !in prevChecked }, withdraw)
    }

    fun hideGateway(gatewayId: String): List<String> =
        outstanding.remove(gatewayId).orEmpty().map { it.notificationId }.distinct()

    fun forgetGateway(gatewayId: String): List<String> {
        baselined.remove(gatewayId); seen.remove(gatewayId)
        return hideGateway(gatewayId)
    }

    fun allNotificationIds(): List<String> =
        (items.map { it.notificationId } + seen.values.flatten().map { kanbanNotificationIdentifier(it.gatewayId, it.board, it.taskId) }).distinct()
}

/** Remove every occurrence of [deletedTaskId] from the linked-task Back stack without leaving duplicates adjacent. */
fun pruneDeletedTaskStack(stack: List<String>, deletedTaskId: String): List<String> =
    stack.filter { it != deletedTaskId }.fold(emptyList()) { acc, id ->
        if (acc.lastOrNull() == id) acc else acc + id
    }

/** One gateway's board as the Kanban tab shows it. */
data class KanbanGatewayState(
    val availability: KanbanAvailability = KanbanAvailability.Unknown,
    /** The switcher's boards (archived ones left out). */
    val boards: List<KanbanBoardInfo> = emptyList(),
    /** The board chosen in the switcher; `null`: the gateway's current board. */
    val selectedBoard: String? = null,
    /** Concrete slug pinned when [board] loaded; carried into every write, form and confirmation. */
    val pinnedBoard: String? = null,
    val board: KanbanBoard? = null,
    /** This device's clock (ms) when [board] arrived, so its timers tick from the gateway's `now`. */
    val boardReceivedAtMs: Long = 0,
    /** A pull to refresh is under way (a timed refresh shows nothing). */
    val refreshing: Boolean = false,
    /** A Nudge dispatcher pass is in flight. */
    val nudging: Boolean = false,
    /** Dismissible board-level notice (create warning, dispatch acknowledgement, or dispatch error). */
    val notice: KanbanBoardNotice? = null,
    /** Why the last read failed; the board read before it stays on screen. */
    val error: String? = null,
    /** The column the phone shows; `null`: [defaultKanbanColumn]. */
    val column: String? = null,
) {
    val shownColumn: String get() = column?.takeIf { it in KANBAN_COLUMNS } ?: defaultKanbanColumn(board)

    /** Concrete slug of the displayed board for writes. */
    val writeBoardSlug: String?
        get() = pinnedBoard ?: selectedBoard ?: boards.firstOrNull { it.current }?.slug ?: boards.firstOrNull()?.slug
}

/** A task's detail screen. [stack] holds the tasks opened from one another; Back returns down it. */
data class KanbanTaskView(
    val gatewayId: String,
    /** Concrete board slug pinned when opened, carried into every read, write and confirmation. */
    val board: String?,
    /** Concrete board slug pinned when opened, carried into every write and confirmation. */
    val writeBoard: String? = board,
    val stack: List<String>,
    val detail: LoadState<KanbanTaskDetail>,
    /** Active write on this task; all task actions stay disabled while non-null. */
    val pendingAction: KanbanTaskAction? = null,
    /** Inline error from the last failed write or non-OK Specify/Decompose outcome. */
    val actionError: String? = null,
    /** Inline info/status note from the last completed write. */
    val actionNotice: KanbanTaskNotice? = null,
    /** True after a Specify/Decompose timeout triggered a refresh before offering retry. */
    val actionTimedOut: Boolean = false,
    /** True after a Specify/Decompose timeout whose refresh failed; retry stays disabled until a reload succeeds. */
    val needsReloadBeforeRetry: Boolean = false,
    /** Draft text in the comment composer; preserved across failures, cleared on send. */
    val commentDraft: String = "",
    /** Approve confirmation dialog is open after a fresh read confirmed the task is still in review (M1). */
    val confirmApprove: Boolean = false,
) {
    val taskId: String get() = stack.last()
    val canSendComment: Boolean get() = pendingAction == null && commentDraft.isNotBlank()
    internal fun resetFor(nextStack: List<String>, pendingAction: KanbanTaskAction? = null) = copy(
        stack = nextStack, detail = LoadState.Loading, pendingAction = pendingAction,
        actionError = null, actionNotice = null, actionTimedOut = false, needsReloadBeforeRetry = false,
        commentDraft = "", confirmApprove = false,
    )
}

/** Draft state for the New-task form. One [idempotencyKey] is generated on open and reused on retries. */
data class KanbanNewTaskForm(
    val gatewayId: String,
    /** Concrete board slug pinned when opened. */
    val board: String?,
    val idempotencyKey: String,
    val title: String = "",
    val body: String = "",
    val assignee: String? = null,
    val tenant: String = "",
    val priority: Int = 0,
    val parentId: String? = null,
    val parentTitle: String? = null,
    val triage: Boolean = false,
    val assignees: List<String> = emptyList(),
    val parentCandidates: List<KanbanLinkedTask> = emptyList(),
    val submitting: Boolean = false,
    val error: String? = null,
) {
    val canSubmit: Boolean get() = !submitting && title.trim().isNotEmpty()
}

/** One profile's cards in "In progress"; [assignee] `null` holds the cards no profile has. */
data class KanbanLane(val assignee: String?, val cards: List<KanbanCard>)

/** The Kanban tab shows for a connected gateway whose plugin answered. */
fun kanbanTabShown(availability: KanbanAvailability?, connected: Boolean): Boolean =
    connected && availability == KanbanAvailability.Available

/** Whether the Kanban tab (or focused board when [hasNeeds] is false) shows for [gateway]. */
fun kanbanTabShown(
    gateway: GatewayConfig?,
    states: Map<String, KanbanGatewayState>,
    connection: ConnectionState,
    hasNeeds: Boolean = false,
): Boolean = hasNeeds || (gateway != null && !gateway.paused &&
    kanbanTabShown(states[gateway.id]?.availability, connection == ConnectionState.Connected))

/** The chat list's tabs; Bots is shown as a row on Chats instead, and Kanban only when [kanban] is shown. */
fun chatListTabs(kanban: Boolean): List<ChatListTab> =
    ChatListTab.entries.filter { it != ChatListTab.Bots && (it != ChatListTab.Kanban || kanban) }

/** The tab on screen: a stale Bots tab or a Kanban tab that is not shown (yet) shows Chats. */
fun shownChatListTab(selected: ChatListTab, kanban: Boolean): ChatListTab = when {
    selected == ChatListTab.Bots -> ChatListTab.Chats
    selected == ChatListTab.Kanban && !kanban -> ChatListTab.Chats
    else -> selected
}

/** The column a board opens on: In progress when it has cards, else the first with cards, else Triage. */
fun defaultKanbanColumn(board: KanbanBoard?): String {
    val columns = board?.columns.orEmpty()
    if (columns.any { it.key == KANBAN_IN_PROGRESS && it.cards.isNotEmpty() }) return KANBAN_IN_PROGRESS
    return columns.firstOrNull { it.cards.isNotEmpty() && it.key in KANBAN_COLUMNS }?.key ?: KANBAN_COLUMNS.first()
}

/**
 * "Lanes by profile": [cards] grouped by assignee, each lane keeping the board's order. Lanes follow
 * the board's [assignees] (the plugin's sorted list), then any other assignee by name, then the
 * unassigned cards. A profile without cards has no lane.
 */
fun kanbanLanes(cards: List<KanbanCard>, assignees: List<String>): List<KanbanLane> {
    val byAssignee = cards.groupBy { it.assignee?.takeIf(String::isNotBlank) }
    val known = assignees.filter { it in byAssignee }
    val others = byAssignee.keys.filterNotNull().filter { it !in assignees }.sorted()
    return (known + others).map { KanbanLane(it, byAssignee.getValue(it)) } +
        listOfNotNull(byAssignee[null]?.let { KanbanLane(null, it) })
}

/**
 * How long a running [card] has been on its current run, in seconds, by the gateway's clock: its
 * `now` when the board arrived ([receivedAtMs]) moved on by this device's clock since. `null` for a
 * card that is not running or has no start.
 */
fun kanbanRunSeconds(card: KanbanCard, board: KanbanBoard, receivedAtMs: Long, nowMs: Long): Long? {
    if (card.status != KANBAN_IN_PROGRESS) return null
    val start = card.currentRunStartedAt ?: card.startedAt ?: return null
    val gatewayNow = board.now?.let { it + (nowMs - receivedAtMs) / 1_000 } ?: (nowMs / 1_000)
    return (gatewayNow - start).coerceAtLeast(0)
}

/** A duration as a stopwatch reads it: `m:ss`, or `h:mm:ss` from an hour. */
fun formatKanbanDuration(seconds: Long): String {
    val s = seconds.coerceAtLeast(0)
    val (h, m, sec) = Triple(s / 3_600, s % 3_600 / 60, s % 60)
    fun two(n: Long) = n.toString().padStart(2, '0')
    return if (h > 0) "$h:${two(m)}:${two(sec)}" else "$m:${two(sec)}"
}

/**
 * The Kanban tab: each connected gateway's plugin, its boards and the board shown, and the task
 * opened from it. A gateway is asked whether it has the plugin when it connects; the screen keeps
 * the shown board fresh ([keepFresh]) while it is visible and the app is in the foreground.
 */
class KanbanController internal constructor(
    private val chat: ChatController,
    private val clockMs: () -> Long = { System.currentTimeMillis() },
    private val newKey: () -> String = { UUID.randomUUID().toString() },
) {
    private val client get() = chat.client

    private val _gateways = MutableStateFlow<Map<String, KanbanGatewayState>>(emptyMap())
    val gateways: StateFlow<Map<String, KanbanGatewayState>> = _gateways.asStateFlow()

    private val _needs = MutableStateFlow<List<KanbanNeedEntry>>(emptyList())
    val needs: StateFlow<List<KanbanNeedEntry>> = _needs.asStateFlow()

    private val _task = MutableStateFlow<KanbanTaskView?>(null)
    val task: StateFlow<KanbanTaskView?> = _task.asStateFlow()

    private val _newTask = MutableStateFlow<KanbanNewTaskForm?>(null)
    val newTask: StateFlow<KanbanNewTaskForm?> = _newTask.asStateFlow()

    private data class TaskKey(val gatewayId: String, val board: String?, val taskId: String)

    private val probes = mutableMapOf<String, Job>()
    private val scanLoops = mutableMapOf<String, Job>()
    private val activeScans = mutableMapOf<String, Job>()
    private val rescanQueued = mutableSetOf<String>()
    private val needsTracker = KanbanNeedsTracker()
    private val boardReads = mutableMapOf<String, Int>()
    private val inFlightTaskActions = mutableMapOf<TaskKey, KanbanTaskAction>()
    private var appActive = chat.isAppActive
    private var stayConnectedServiceRunning = false
    private var taskReads = 0

    private fun KanbanTaskView.key() = TaskKey(gatewayId, writeBoard, taskId)

    private fun completedJob(): Job = Job().apply { complete() }

    fun state(gatewayId: String): KanbanGatewayState = _gateways.value[gatewayId] ?: KanbanGatewayState()

    /** The clock [KanbanGatewayState.boardReceivedAtMs] is on, for [kanbanRunSeconds]. */
    fun nowMs(): Long = clockMs()

    private fun isLive(gatewayId: String): Boolean =
        !chat.isGatewayPaused(gatewayId) && chat.isConnected(gatewayId)

    /** Whether [gatewayId]'s Kanban tab shows. */
    fun isShown(gatewayId: String): Boolean = kanbanTabShown(state(gatewayId).availability, isLive(gatewayId))

    private fun update(gatewayId: String, change: (KanbanGatewayState) -> KanbanGatewayState) {
        _gateways.update { it + (gatewayId to change(it[gatewayId] ?: KanbanGatewayState())) }
    }

    /** Needs-you scan cadence: 30 s active, 60 s only while Stay-connected service runs, else stopped (D5). */
    private fun canScanNeeds(gatewayId: String): Boolean {
        val availability = state(gatewayId).availability
        return isLive(gatewayId) && chat.hasRestAccess(gatewayId) &&
            (availability == KanbanAvailability.Available || availability == KanbanAvailability.Unknown)
    }

    internal fun isNeedsScanScheduled(gatewayId: String): Boolean = scanLoops[gatewayId]?.isActive == true

    private fun withdrawIds(ids: List<String>) {
        if (ids.isNotEmpty()) chat.notificationDeliverer.withdrawKanban(ids)
    }

    private fun applyNeedsDiff(gatewayId: String, diff: KanbanNeedsDiff) {
        _needs.value = needsTracker.items
        withdrawIds(diff.withdraw)
        if (diff.notify.isEmpty() || !isLive(gatewayId) || !chat.notificationPreferences.value.enabled) return
        val sound = chat.notificationPreferences.value.soundEnabled
        val gwName = chat.gateways().firstOrNull { it.id == gatewayId }?.name
        for (entry in diff.notify) {
            val viewing = appActive && _task.value?.let {
                it.gatewayId == entry.gatewayId && it.writeBoard == entry.need.board && it.taskId == entry.need.taskId
            } == true
            if (viewing) continue
            val text = kanbanNotificationText(entry.need, gwName)
            chat.notificationDeliverer.requestAuthorizationIfNeeded()
            chat.notificationDeliverer.deliverKanban(
                KanbanNotificationPayload(entry.notificationId, entry.target, entry.need.kind, text.title, text.subtitle, text.body, sound),
            )
        }
    }

    private fun hideGatewayNeeds(gatewayId: String) {
        withdrawIds(needsTracker.hideGateway(gatewayId))
        _needs.value = needsTracker.items
    }

    private fun syncScanLoop(gatewayId: String, immediate: Boolean = false) {
        scanLoops.remove(gatewayId)?.cancel()
        val interval = kanbanNeedsIntervalMs(appActive, stayConnectedServiceRunning) ?: return
        if (!canScanNeeds(gatewayId)) return
        if (immediate) triggerNeedsScan(gatewayId)
        scanLoops[gatewayId] = chat.onModel {
            while (true) { delay(interval); if (!canScanNeeds(gatewayId)) break; triggerNeedsScan(gatewayId) }
        }
    }

    internal fun triggerNeedsScan(gatewayId: String): Job {
        if (!canScanNeeds(gatewayId)) return completedJob()
        activeScans[gatewayId]?.takeIf { it.isActive }?.let { rescanQueued += gatewayId; return it }
        return chat.onModel {
            try {
                if (!canScanNeeds(gatewayId)) return@onModel
                if (state(gatewayId).availability == KanbanAvailability.Unknown &&
                    (!probeBoards(gatewayId) || state(gatewayId).availability != KanbanAvailability.Available)
                ) {
                    if (!canScanNeeds(gatewayId)) scanLoops.remove(gatewayId)?.cancel()
                    return@onModel
                }
                val scan = try { client.kanbanNeedsYou(gatewayId, needsTracker.priorBoards(gatewayId)) }
                catch (e: CancellationException) { throw e } catch (_: Exception) { return@onModel }
                if (!isLive(gatewayId)) return@onModel
                if (scan == null) {
                    scanLoops.remove(gatewayId)?.cancel()
                    update(gatewayId) { KanbanGatewayState(availability = KanbanAvailability.Missing) }
                    hideGatewayNeeds(gatewayId)
                    return@onModel
                }
                applyNeedsDiff(gatewayId, needsTracker.reconcileGateway(gatewayId, scan.items, scan.failedBoards.toSet()))
            } finally {
                activeScans.remove(gatewayId)
                if (rescanQueued.remove(gatewayId) && canScanNeeds(gatewayId)) triggerNeedsScan(gatewayId)
            }
        }.also { activeScans[gatewayId] = it }
    }

    /** [gatewayId] connected: ask whether it has the plugin, and its boards. */
    fun gatewayConnected(gatewayId: String): Job {
        probes.remove(gatewayId)?.cancel()
        if (!isLive(gatewayId)) return completedJob()
        return chat.onModel {
            val probed = probeBoards(gatewayId)
            if (canScanNeeds(gatewayId)) syncScanLoop(gatewayId, immediate = probed)
        }.also { probes[gatewayId] = it }
    }

    /** Spontaneous connection loss: stop scans, invalidate board reads, hide needs-you items and withdraw alerts without clearing drafts (D6, M3). */
    internal fun gatewayConnectionLost(gatewayId: String) {
        probes.remove(gatewayId)?.cancel(); scanLoops.remove(gatewayId)?.cancel(); activeScans.remove(gatewayId)?.cancel()
        rescanQueued.remove(gatewayId)
        boardReads[gatewayId] = (boardReads[gatewayId] ?: 0) + 1
        hideGatewayNeeds(gatewayId)
    }

    /** Explicit disconnect or pause: also close open task/new-task views. */
    internal fun gatewayDisconnected(gatewayId: String) {
        gatewayConnectionLost(gatewayId)
        update(gatewayId) { it.copy(nudging = false) }
        if (_newTask.value?.gatewayId == gatewayId) _newTask.value = null
        if (_task.value?.gatewayId == gatewayId) dismissTask()
    }

    /** [gatewayId] removed from the registry: drop dedupe state and notifications too (D6). */
    internal fun gatewayRemoved(gatewayId: String) {
        gatewayDisconnected(gatewayId)
        withdrawIds(needsTracker.forgetGateway(gatewayId))
        _needs.value = needsTracker.items
        _gateways.update { it - gatewayId }
    }

    internal fun onAppActiveChanged(active: Boolean) {
        val woke = active && !appActive
        appActive = active
        if (active) _task.value?.let { v -> v.writeBoard?.takeIf { it.isNotBlank() }?.let { withdrawIds(listOf(kanbanNotificationIdentifier(v.gatewayId, it, v.taskId))) } }
        for (gwId in _gateways.value.keys.toList()) syncScanLoop(gwId, immediate = woke)
    }

    internal fun setStayConnectedServiceRunning(running: Boolean) {
        if (stayConnectedServiceRunning == running) return
        stayConnectedServiceRunning = running
        if (!appActive) for (gwId in _gateways.value.keys.toList()) syncScanLoop(gwId, immediate = false)
    }

    internal fun withdrawAllNotifications() = withdrawIds(needsTracker.allNotificationIds())

    internal fun close() {
        listOf(probes, scanLoops, activeScans).forEach { m -> m.values.forEach { it.cancel() }; m.clear() }
        rescanQueued.clear(); withdrawAllNotifications()
    }

    /**
     * Whether [gatewayId] has the plugin, and its boards. A board chosen that is gone falls back to
     * the current one. A failed question leaves what was known.
     */
    suspend fun probe(gatewayId: String) {
        probeBoards(gatewayId)
    }

    private suspend fun probeBoards(gatewayId: String): Boolean {
        if (!isLive(gatewayId)) return false
        if (!chat.hasRestAccess(gatewayId)) {
            update(gatewayId) { it.copy(availability = KanbanAvailability.NoRest) }
            return false
        }
        return try {
            val boards = client.kanbanBoards(gatewayId)
            if (!isLive(gatewayId)) return false
            update(gatewayId) { state ->
                if (boards == null) {
                    KanbanGatewayState(availability = KanbanAvailability.Missing)
                } else {
                    state.copy(
                        availability = KanbanAvailability.Available,
                        boards = boards,
                        selectedBoard = state.selectedBoard?.takeIf { slug -> boards.any { it.slug == slug } },
                        error = null,
                    )
                }
            }
            true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            update(gatewayId) { it.copy(error = e.chatMessage()) }
            false
        }
    }

    /**
     * Read the board [gatewayId] shows. [manual] (a pull to refresh) also reads the boards again
     * and shows that it refreshes. When following the current board, discovery runs first so the
     * concrete slug is pinned for board reads, task reads, and writes until the next load.
     */
    suspend fun refresh(gatewayId: String, manual: Boolean = false, allowFallback: Boolean = true) {
        if (!isLive(gatewayId)) return
        val needProbe = manual || state(gatewayId).selectedBoard == null
        if (manual) {
            update(gatewayId) { it.copy(refreshing = true) }
        } else if (state(gatewayId).availability != KanbanAvailability.Available) {
            return
        }
        if (needProbe && !probeBoards(gatewayId)) {
            update(gatewayId) { it.copy(refreshing = false) }
            return
        }
        val current = state(gatewayId)
        val selected = current.selectedBoard
        if (current.availability != KanbanAvailability.Available) {
            update(gatewayId) { it.copy(refreshing = false) }
            return
        }
        val slug = selected ?: current.boards.firstOrNull { it.current }?.slug ?: current.boards.firstOrNull()?.slug
        val read = (boardReads[gatewayId] ?: 0) + 1
        boardReads[gatewayId] = read
        val outcome = try {
            Result.success(client.kanbanBoard(gatewayId, slug, null))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.failure(e)
        }
        // A newer read, or another board chosen meanwhile, decides.
        if (boardReads[gatewayId] != read || state(gatewayId).selectedBoard != selected) return
        val board = outcome.getOrNull()
        val failure = outcome.exceptionOrNull()
        when {
            outcome.isSuccess && board == null -> {
                scanLoops.remove(gatewayId)?.cancel()
                update(gatewayId) { KanbanGatewayState(availability = KanbanAvailability.Missing) }
                hideGatewayNeeds(gatewayId)
            }
            board != null -> {
                update(gatewayId) {
                    it.copy(board = board, pinnedBoard = slug, boardReceivedAtMs = clockMs(), error = null, refreshing = false)
                }
                if (slug != null) {
                    val boardName = current.boards.firstOrNull { it.slug == slug }?.name ?: slug
                    applyNeedsDiff(gatewayId, needsTracker.reconcileBoard(gatewayId, slug, needsYouFromBoard(slug, boardName, board)))
                }
            }
            allowFallback && failure is HermesException.Rpc && failure.code == 404L && selected != null -> {
                update(gatewayId) { it.copy(selectedBoard = null, pinnedBoard = null, board = null, column = null) }
                refresh(gatewayId, manual = true)
            }
            else -> update(gatewayId) { it.copy(error = (failure as Exception).chatMessage(), refreshing = false) }
        }
    }

    /** A pull to refresh. */
    fun refreshNow(gatewayId: String): Job = chat.onModel { refresh(gatewayId, manual = true) }

    /**
     * Read [gatewayId]'s board every [intervalMs] until cancelled. The screen runs it while the board
     * is visible and the app is in the foreground. Each read runs on the model's dispatcher.
     */
    suspend fun keepFresh(gatewayId: String, intervalMs: Long = KANBAN_REFRESH_MS) {
        while (true) {
            chat.onModel { refresh(gatewayId) }.join()
            delay(intervalMs)
        }
    }

    /** Show [slug] (`null`: the gateway's current board). */
    fun selectBoard(gatewayId: String, slug: String?): Job {
        update(gatewayId) { it.copy(selectedBoard = slug, pinnedBoard = slug, board = null, error = null, notice = null, column = null) }
        return chat.onModel { refresh(gatewayId) }
    }

    fun selectColumn(gatewayId: String, key: String) {
        update(gatewayId) { it.copy(column = key) }
    }

    fun dismissBoardNotice(gatewayId: String) {
        update(gatewayId) { it.copy(notice = null) }
    }

    /** Open a card's detail on the currently displayed board. */
    fun openTask(gatewayId: String, taskId: String): Job = openTaskInternal(gatewayId, null, taskId, pinnedTap = false)

    /** Open a specific task on [board], selecting that board first and never using K1's fallback (D9). */
    fun openTask(gatewayId: String, board: String, taskId: String): Job = openTaskInternal(gatewayId, board, taskId, pinnedTap = true)

    private fun openTaskInternal(gatewayId: String, board: String?, taskId: String, pinnedTap: Boolean): Job {
        if (!isLive(gatewayId) || (pinnedTap && !chat.hasRestAccess(gatewayId))) {
            if (pinnedTap) chat.postNotice(KANBAN_TASK_UNAVAILABLE)
            return completedJob()
        }
        val slug = board?.trim()?.lowercase()?.takeIf { it.isNotEmpty() } ?: state(gatewayId).writeBoardSlug
        if (pinnedTap && slug != null && state(gatewayId).writeBoardSlug != slug) {
            update(gatewayId) { it.copy(selectedBoard = slug, pinnedBoard = slug, board = null, error = null, notice = null, column = null) }
        }
        if (slug != null) withdrawIds(listOf(kanbanNotificationIdentifier(gatewayId, slug, taskId)))
        val pending = inFlightTaskActions[TaskKey(gatewayId, slug, taskId)]
        _task.value = KanbanTaskView(gatewayId, slug, slug, listOf(taskId), LoadState.Loading, pendingAction = pending)
        return loadTask(pinnedTap)
    }

    /** Open a parent or child of the task shown; Back returns to it. */
    fun openLinkedTask(taskId: String): Job? {
        val view = _task.value ?: return null
        if (view.taskId == taskId) return null
        val pending = inFlightTaskActions[TaskKey(view.gatewayId, view.writeBoard, taskId)]
        _task.value = view.resetFor(view.stack + taskId, pendingAction = pending)
        return loadTask()
    }

    /** Back from a task: to the task it was opened from, else to the board. */
    fun closeTask(): Job? {
        val view = _task.value ?: return null
        if (view.stack.size <= 1) {
            _task.value = null
            taskReads++
            return null
        }
        val next = view.stack.dropLast(1)
        val pending = inFlightTaskActions[TaskKey(view.gatewayId, view.writeBoard, next.last())]
        _task.value = view.resetFor(next, pendingAction = pending)
        return loadTask()
    }

    /** Leave the task screen altogether (another tab or gateway was chosen). */
    fun dismissTask() {
        if (_task.value == null) return
        _task.value = null
        taskReads++
    }

    /** Read the shown task again. */
    fun reloadTask(): Job? = _task.value?.let { loadTask() }

    fun setCommentDraft(text: String) {
        _task.update { it?.copy(commentDraft = text) }
    }

    // MARK: - Board writes (New task & Nudge)

    /** Open the New-task form pinned to the displayed board. "Start in triage" defaults ON only from the Triage column. */
    fun openNewTask(gatewayId: String, parent: KanbanLinkedTask? = null) {
        if (!isLive(gatewayId) || !chat.hasRestAccess(gatewayId)) return
        val gw = state(gatewayId)
        val board = gw.board
        val pinned = if (parent != null && _task.value?.gatewayId == gatewayId) _task.value?.writeBoard ?: gw.writeBoardSlug else gw.writeBoardSlug
        val candidates = board?.columns.orEmpty().flatMap { it.cards }.map { KanbanLinkedTask(it.id, it.title.ifBlank { it.id }, it.status) }
        _newTask.value = KanbanNewTaskForm(
            gatewayId = gatewayId, board = pinned, idempotencyKey = newKey(),
            parentId = parent?.id, parentTitle = parent?.title?.ifBlank { null } ?: parent?.id,
            triage = parent == null && gw.shownColumn == "triage",
            assignees = board?.assignees.orEmpty(), parentCandidates = candidates,
        )
    }

    fun updateNewTask(change: (KanbanNewTaskForm) -> KanbanNewTaskForm) {
        _newTask.update { if (it == null || it.submitting) it else change(it).copy(error = null) }
    }

    fun dismissNewTask() {
        _newTask.update { if (it?.submitting == true) it else null }
    }

    /** Submit the open New-task form, reusing its [KanbanNewTaskForm.idempotencyKey] across retries. */
    fun submitNewTask(): Job {
        val form = _newTask.value ?: return completedJob()
        if (!form.canSubmit || !isLive(form.gatewayId) || !chat.hasRestAccess(form.gatewayId)) return completedJob()
        _newTask.update { if (it?.idempotencyKey == form.idempotencyKey) it.copy(submitting = true, error = null) else it }
        return chat.onModel {
            if (!isLive(form.gatewayId) || !chat.hasRestAccess(form.gatewayId)) {
                _newTask.update { if (it?.idempotencyKey == form.idempotencyKey) it.copy(submitting = false) else it }
                return@onModel
            }
            val request = KanbanCreateTask(
                title = form.title.trim(), body = form.body.takeIf { it.isNotBlank() },
                assignee = form.assignee?.trim()?.takeIf { it.isNotEmpty() }, tenant = form.tenant.trim().takeIf { it.isNotEmpty() },
                priority = form.priority.toLong(), parent = form.parentId?.trim()?.takeIf { it.isNotEmpty() },
                triage = form.triage, idempotencyKey = form.idempotencyKey,
            )
            val created = try {
                client.kanbanCreateTask(form.gatewayId, form.board, request)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                _newTask.update { if (it?.idempotencyKey == form.idempotencyKey) it.copy(submitting = false, error = e.chatMessage()) else it }
                return@onModel
            }
            _newTask.update { if (it?.idempotencyKey == form.idempotencyKey) null else it }
            val warning = created.warning?.takeIf(String::isNotBlank)
            warning?.let { w -> if (!chat.isGatewayPaused(form.gatewayId)) update(form.gatewayId) { it.copy(notice = KanbanBoardNotice.Warning(w)) } }
            if (!isLive(form.gatewayId)) return@onModel
            val openTask = _task.value
            if (openTask != null && openTask.gatewayId == form.gatewayId && openTask.taskId == form.parentId) {
                loadTask().join()
                warning?.let { w ->
                    _task.update { if (it?.gatewayId == form.gatewayId && it.taskId == form.parentId) it.copy(actionNotice = KanbanTaskNotice.Warning(w)) else it }
                }
            }
            refresh(form.gatewayId)
        }
    }

    /** Board-level `POST /dispatch` nudge. */
    fun nudgeDispatcher(gatewayId: String): Job {
        if (!isLive(gatewayId) || !chat.hasRestAccess(gatewayId) || state(gatewayId).nudging) return completedJob()
        val selectedBefore = state(gatewayId).selectedBoard
        val boardSlug = state(gatewayId).writeBoardSlug
        update(gatewayId) { it.copy(nudging = true, notice = null) }
        return chat.onModel {
            if (!isLive(gatewayId) || !chat.hasRestAccess(gatewayId)) {
                update(gatewayId) { it.copy(nudging = false) }
                return@onModel
            }
            val result = try {
                Result.success(client.kanbanDispatch(gatewayId, boardSlug))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                Result.failure(e)
            }
            val notice = result.fold(
                onSuccess = { KanbanBoardNotice.Dispatched(it) },
                onFailure = { KanbanBoardNotice.Error((it as Exception).chatMessage()) },
            )
            update(gatewayId) {
                val showNotice = !chat.isGatewayPaused(gatewayId) && it.selectedBoard == selectedBefore && it.writeBoardSlug == boardSlug
                it.copy(nudging = false, notice = if (showNotice) notice else it.notice)
            }
            if (result.isSuccess && isLive(gatewayId)) refresh(gatewayId)
        }
    }

    // MARK: - Task writes

    fun addComment(): Job {
        val text = _task.value?.commentDraft ?: return completedJob()
        if (text.isBlank()) return completedJob()
        return runTaskWrite(KanbanTaskAction.Comment) { view ->
            client.kanbanAddComment(view.gatewayId, view.taskId, view.writeBoard, text)
            TaskWriteResult.Reload()
        }
    }

    fun unblockTask(): Job = runTaskWrite(KanbanTaskAction.Unblock) { view ->
        client.kanbanUnblockTask(view.gatewayId, view.taskId, view.writeBoard)
        TaskWriteResult.Reload()
    }

    /** Re-read the task right before the Approve confirmation dialog and refuse if no longer in review (D3, M1). */
    fun requestApproveConfirmation(): Job = runTaskWrite(KanbanTaskAction.Approve) { view ->
        TaskWriteResult.ApproveChecked(client.kanbanTask(view.gatewayId, view.taskId, view.writeBoard))
    }

    fun dismissApproveConfirmation() { _task.update { it?.copy(confirmApprove = false) } }

    fun confirmApproveTask(): Job {
        _task.update { it?.copy(confirmApprove = false) }
        return runTaskWrite(KanbanTaskAction.Approve) { view ->
            client.kanbanApproveTask(view.gatewayId, view.taskId, view.writeBoard)
            TaskWriteResult.Reload()
        }
    }

    fun replyAndResume(): Job = runReplyTransition(KanbanTaskAction.ReplyAndResume) { v, t ->
        client.kanbanReplyAndResume(v.gatewayId, v.taskId, v.writeBoard, t)
    }

    fun requestChanges(): Job = runReplyTransition(KanbanTaskAction.RequestChanges) { v, t ->
        client.kanbanRequestChanges(v.gatewayId, v.taskId, v.writeBoard, t)
    }

    private fun runReplyTransition(action: KanbanTaskAction, call: suspend (KanbanTaskView, String) -> KanbanReplyOutcome): Job {
        val text = _task.value?.commentDraft?.takeIf { it.isNotBlank() } ?: return completedJob()
        return runTaskWrite(action) { view ->
            val out = call(view, text)
            TaskWriteResult.Reload(error = out.message.takeUnless { out.resumed }, clearDraft = out.commentPosted)
        }
    }

    fun reassignTask(assignee: String?, reclaimFirst: Boolean): Job = runTaskWrite(KanbanTaskAction.Reassign) { view ->
        client.kanbanReassignTask(view.gatewayId, view.taskId, view.writeBoard, assignee, reclaimFirst)
        TaskWriteResult.Reload()
    }

    fun reclaimTask(): Job = runTaskWrite(KanbanTaskAction.StopWorker) { view ->
        client.kanbanReclaimTask(view.gatewayId, view.taskId, view.writeBoard)
        TaskWriteResult.Reload()
    }

    fun specifyTask(): Job = runTaskWrite(KanbanTaskAction.Specify) { view ->
        val out = client.kanbanSpecifyTask(view.gatewayId, view.taskId, view.writeBoard)
        if (out.ok) TaskWriteResult.Reload(KanbanTaskNotice.Specified(out.newTitle))
        else TaskWriteResult.Refused(out.reason.orEmpty())
    }

    fun decomposeTask(): Job = runTaskWrite(KanbanTaskAction.Decompose) { view ->
        val out = client.kanbanDecomposeTask(view.gatewayId, view.taskId, view.writeBoard)
        if (out.ok) TaskWriteResult.Reload(KanbanTaskNotice.Decomposed(out.childIds.size, out.newTitle))
        else TaskWriteResult.Refused(out.reason.orEmpty())
    }

    fun deleteTask(): Job {
        val view = _task.value ?: return completedJob()
        if (view.detail.value?.task?.status == KANBAN_IN_PROGRESS) return completedJob()
        return runTaskWrite(KanbanTaskAction.Delete) { current ->
            client.kanbanDeleteTask(current.gatewayId, current.taskId, current.writeBoard)
            TaskWriteResult.Deleted
        }
    }

    private sealed interface TaskWriteResult {
        data class Reload(val notice: KanbanTaskNotice? = null, val error: String? = null, val clearDraft: Boolean = false) : TaskWriteResult
        data class Refused(val message: String) : TaskWriteResult
        data class ApproveChecked(val detail: KanbanTaskDetail) : TaskWriteResult
        data object Deleted : TaskWriteResult
    }

    private fun runTaskWrite(action: KanbanTaskAction, block: suspend (KanbanTaskView) -> TaskWriteResult): Job {
        val view = _task.value ?: return completedJob()
        val key = view.key()
        val retryBlocked = view.needsReloadBeforeRetry && (action == KanbanTaskAction.Specify || action == KanbanTaskAction.Decompose)
        if (view.pendingAction != null || key in inFlightTaskActions || retryBlocked || !isLive(view.gatewayId) || !chat.hasRestAccess(view.gatewayId)) {
            return completedJob()
        }
        inFlightTaskActions[key] = action
        _task.value = view.copy(pendingAction = action, actionError = null, actionNotice = null, actionTimedOut = false)
        return chat.onModel {
            var released = false
            fun release() {
                if (!released) {
                    released = true
                    inFlightTaskActions.remove(key)
                }
            }
            val sameTask = { current: KanbanTaskView? -> current != null && current.key() == key }
            try {
                if (!isLive(view.gatewayId) || !chat.hasRestAccess(view.gatewayId)) return@onModel
                val result = try {
                    block(view)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: HermesException.Timeout) {
                    if (action == KanbanTaskAction.Specify || action == KanbanTaskAction.Decompose) {
                        // Refresh before offering a retry: the server's aux call may have finished.
                        val reloaded = if (isLive(view.gatewayId)) {
                            taskReads++
                            fetchTaskDetail(view)
                        } else {
                            Result.failure(e)
                        }
                        val refreshed = reloaded.getOrNull()
                        val refreshFailure = reloaded.exceptionOrNull() as? Exception
                        release()
                        _task.update { current ->
                            if (!sameTask(current)) return@update current
                            current!!.copy(
                                detail = refreshed?.let { LoadState.Loaded(it) } ?: current.detail,
                                pendingAction = null,
                                actionTimedOut = refreshed != null,
                                needsReloadBeforeRetry = refreshed == null,
                                actionError = refreshFailure?.chatMessage(),
                            )
                        }
                        if (isLive(view.gatewayId)) refresh(view.gatewayId)
                        return@onModel
                    }
                    release()
                    _task.update { current -> if (sameTask(current)) current!!.copy(pendingAction = null, actionError = e.chatMessage()) else current }
                    return@onModel
                } catch (e: Exception) {
                    val refreshed = if (e is HermesException.Rpc && e.code == 409L && isLive(view.gatewayId)) {
                        taskReads++
                        fetchTaskDetail(view).getOrNull()
                    } else null
                    release()
                    _task.update { current ->
                        if (!sameTask(current)) return@update current
                        current!!.copy(
                            detail = refreshed?.let { LoadState.Loaded(it) } ?: current.detail,
                            pendingAction = null,
                            actionError = e.chatMessage(),
                        )
                    }
                    if (e is HermesException.Rpc && e.code == 409L && isLive(view.gatewayId)) refresh(view.gatewayId)
                    return@onModel
                }
                when (result) {
                    is TaskWriteResult.Refused -> {
                        release()
                        _task.update { current ->
                            if (sameTask(current)) current!!.copy(pendingAction = null, actionError = result.message) else current
                        }
                    }
                    is TaskWriteResult.ApproveChecked -> {
                        val stillReview = result.detail.task.status == "review"
                        release()
                        _task.update { current ->
                            if (!sameTask(current)) current else current!!.copy(
                                detail = LoadState.Loaded(result.detail), pendingAction = null, confirmApprove = stillReview,
                                actionError = if (stillReview) null else "This task is now ${result.detail.task.status} and can no longer be approved.",
                            )
                        }
                        if (!stillReview && isLive(view.gatewayId)) refresh(view.gatewayId)
                    }
                    TaskWriteResult.Deleted -> {
                        release()
                        val current = _task.value
                        if (current != null && current.gatewayId == view.gatewayId && current.writeBoard == view.writeBoard && view.taskId in current.stack) {
                            val remaining = pruneDeletedTaskStack(current.stack, view.taskId)
                            taskReads++
                            if (remaining.isEmpty()) {
                                _task.value = null
                            } else {
                                _task.value = current.resetFor(remaining, pendingAction = inFlightTaskActions[TaskKey(current.gatewayId, current.writeBoard, remaining.last())])
                                if (isLive(view.gatewayId)) loadTask().join()
                            }
                        }
                        if (isLive(view.gatewayId)) refresh(view.gatewayId)
                    }
                    is TaskWriteResult.Reload -> {
                        val reloaded = if (isLive(view.gatewayId)) {
                            taskReads++
                            fetchTaskDetail(view)
                        } else null
                        release()
                        _task.update { current ->
                            if (!sameTask(current)) return@update current
                            val c = current!!
                            val nextDetail = reloaded?.getOrNull()?.let { LoadState.Loaded(it) } ?: c.detail
                            val nextNotice = reloaded?.exceptionOrNull()?.let {
                                KanbanTaskNotice.SavedRefreshFailed((it as Exception).chatMessage())
                            } ?: result.notice
                            c.copy(
                                detail = nextDetail,
                                pendingAction = null,
                                actionError = result.error,
                                actionNotice = nextNotice,
                                actionTimedOut = false,
                                needsReloadBeforeRetry = if (reloaded?.isSuccess == true) false else c.needsReloadBeforeRetry,
                                commentDraft = if (action == KanbanTaskAction.Comment || result.clearDraft) "" else c.commentDraft,
                            )
                        }
                        if (isLive(view.gatewayId)) {
                            refresh(view.gatewayId)
                            if (view.writeBoard != state(view.gatewayId).writeBoardSlug) triggerNeedsScan(view.gatewayId)
                        }
                    }
                }
            } finally {
                if (!released) {
                    release()
                    _task.update { current ->
                        if (sameTask(current) && current!!.pendingAction == action) current.copy(pendingAction = null) else current
                    }
                }
            }
        }
    }

    private suspend fun fetchTaskDetail(view: KanbanTaskView): Result<KanbanTaskDetail> = try {
        Result.success(client.kanbanTask(view.gatewayId, view.taskId, view.board))
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Result.failure(e)
    }

    private fun loadTask(pinnedTap: Boolean = false): Job {
        val read = ++taskReads
        val view = _task.value
        return chat.onModel {
            view ?: return@onModel
            if (!isLive(view.gatewayId)) return@onModel
            val detail = try {
                LoadState.Loaded(client.kanbanTask(view.gatewayId, view.taskId, view.board))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val unavailable = pinnedTap && e is HermesException.Rpc && e.code == 404L
                if (unavailable) triggerNeedsScan(view.gatewayId)
                LoadState.Failed(if (unavailable) KANBAN_TASK_UNAVAILABLE else e.chatMessage())
            }
            if (read != taskReads) return@onModel
            _task.update { current ->
                current?.takeIf { it.stack == view.stack }?.let { c ->
                    if (detail is LoadState.Loaded) {
                        c.copy(
                            detail = detail,
                            needsReloadBeforeRetry = false,
                            actionError = if (c.needsReloadBeforeRetry) null else c.actionError,
                        )
                    } else {
                        c.copy(detail = detail)
                    }
                } ?: current
            }
            if (pinnedTap && detail is LoadState.Loaded && isLive(view.gatewayId)) {
                selectColumn(view.gatewayId, detail.value.task.status)
                if (state(view.gatewayId).board == null) refresh(view.gatewayId, allowFallback = false)
            }
        }
    }
}
