package tech.route.angelos.android.ui

import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.KanbanBoard
import tech.route.angelos.android.core.KanbanCard
import tech.route.angelos.android.core.KanbanColumn
import tech.route.angelos.android.core.KanbanLinkedTask
import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.core.KanbanRun
import tech.route.angelos.android.core.KanbanTaskDetail
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.model.KANBAN_COLUMNS
import tech.route.angelos.android.model.KANBAN_IN_PROGRESS
import tech.route.angelos.android.model.KanbanBoardNotice
import tech.route.angelos.android.model.KanbanController
import tech.route.angelos.android.model.KanbanGatewayState
import tech.route.angelos.android.model.KanbanNeedEntry
import tech.route.angelos.android.model.KanbanNewTaskForm
import tech.route.angelos.android.model.KanbanTaskAction
import tech.route.angelos.android.model.KanbanTaskNotice
import tech.route.angelos.android.model.KanbanTaskView
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.formatKanbanDuration
import tech.route.angelos.android.model.kanbanLanes
import tech.route.angelos.android.model.kanbanRunSeconds
import tech.route.angelos.android.model.kanbanTaskActions
import kotlinx.coroutines.delay

// Kanban K1–K2 on a phone: one column at a time under a scrollable row of the
// eight columns with their counts; "In progress" in lanes by profile; task detail with status actions,
// comment composer, confirmations, and a New-task form.

/** The column's name; a status the board has no column for is shown as it is. */
@Composable
private fun kanbanStatusLabel(status: String): String = when (status) {
    "triage" -> stringResource(R.string.kanban_column_triage)
    "todo" -> stringResource(R.string.kanban_column_todo)
    "scheduled" -> stringResource(R.string.kanban_column_scheduled)
    "ready" -> stringResource(R.string.kanban_column_ready)
    "running" -> stringResource(R.string.kanban_column_running)
    "blocked" -> stringResource(R.string.kanban_column_blocked)
    "review" -> stringResource(R.string.kanban_column_review)
    "done" -> stringResource(R.string.kanban_column_done)
    else -> status
}

/** Compact row for a Kanban task needing the user, reused in Kanban and Chats (D7). */
@Composable
internal fun KanbanNeedsRow(entry: KanbanNeedEntry, gatewayName: String?, tag: String, onClick: () -> Unit) {
    val kind = stringResource(if (entry.need.kind == KanbanNeedKind.INPUT) R.string.kanban_need_input else R.string.kanban_need_review)
    val place = listOfNotNull(entry.need.boardName.ifBlank { entry.need.board }, gatewayName?.takeIf { it.isNotBlank() }).joinToString(" · ")
    val detail = listOfNotNull(kind, entry.need.reason?.takeIf { it.isNotBlank() }).joinToString(" · ")
    Surface(shape = MaterialTheme.shapes.medium, color = MaterialTheme.colorScheme.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 3.dp).testTag(tag), onClick = onClick) {
        Column(Modifier.padding(horizontal = 14.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(entry.need.title.ifBlank { entry.need.taskId }, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(place, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** The device's clock, ticking each second while a running timer is on screen. */
@Composable
private fun tickingNow(kanban: KanbanController, ticking: Boolean): Long {
    val now by produceState(kanban.nowMs(), ticking) {
        while (ticking) {
            delay(1_000)
            value = kanban.nowMs()
        }
    }
    return now
}

/** The board of [gatewayId]'s Kanban tab. It is read again every few seconds while on screen and the app is in the foreground. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun KanbanPane(
    kanban: KanbanController,
    gatewayId: String,
    showBoard: Boolean = true,
    gatewayNames: Map<String, String> = emptyMap(),
    onOpenNeed: (KanbanNeedEntry) -> Unit = { kanban.openTask(it.gatewayId, it.need.board, it.need.taskId) },
) {
    val states by kanban.gateways.collectAsStateWithLifecycle()
    val needs by kanban.needs.collectAsStateWithLifecycle()
    val state = states[gatewayId] ?: KanbanGatewayState()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(kanban, gatewayId, showBoard, lifecycle) {
        if (showBoard) lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { kanban.keepFresh(gatewayId) }
    }
    val board = state.board
    val shown = state.shownColumn
    val columns = board?.columns ?: KANBAN_COLUMNS.map { KanbanColumn(it, emptyList()) }
    Column(Modifier.fillMaxSize().testTag("kanban-pane")) {
        if (needs.isNotEmpty()) {
            val listMod = Modifier.fillMaxWidth().let { if (showBoard) it.heightIn(max = 180.dp) else it }
            Column(listMod.verticalScroll(rememberScrollState()).testTag("kanban-needs-list")) {
                Text(stringResource(R.string.kanban_needs_you_header, needs.size), style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp).testTag("kanban-needs-header"))
                for (entry in needs) {
                    KanbanNeedsRow(entry, gatewayNames[entry.gatewayId].takeIf { gatewayNames.size > 1 },
                        "kanban-need-${entry.need.board}-${entry.need.taskId}") { onOpenNeed(entry) }
                }
            }
            if (showBoard) HorizontalDivider()
        }
        if (!showBoard) return@Column
        if (state.boards.size > 1) KanbanBoardSwitcher(kanban, gatewayId, state)
        PrimaryScrollableTabRow(
            selectedTabIndex = columns.indexOfFirst { it.key == shown }.coerceAtLeast(0),
            edgePadding = 8.dp,
            modifier = Modifier.testTag("kanban-columns"),
        ) {
            for (column in columns) {
                val label = kanbanStatusLabel(column.key)
                val description = stringResource(R.string.kanban_column_description, label, column.cards.size)
                Tab(
                    selected = column.key == shown,
                    onClick = { kanban.selectColumn(gatewayId, column.key) },
                    modifier = Modifier.testTag("kanban-column-${column.key}").semantics { contentDescription = description },
                    text = { Text(stringResource(R.string.kanban_column_with_count, label, column.cards.size), maxLines = 1) },
                )
            }
        }
        if (board != null && state.error != null) {
            Text(
                stringResource(R.string.kanban_refresh_failed, state.error.orEmpty()),
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp).testTag("kanban-refresh-error"),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
        }
        state.notice?.let { notice ->
            KanbanBoardNoticeBanner(notice) { kanban.dismissBoardNotice(gatewayId) }
        }
        PullToRefreshBox(
            isRefreshing = state.refreshing,
            onRefresh = { kanban.refreshNow(gatewayId) },
            modifier = Modifier.fillMaxSize().testTag("kanban-refresh"),
        ) {
            when {
                board == null && state.error != null -> Column(
                    Modifier.fillMaxSize().padding(24.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(stringResource(R.string.kanban_error, state.error.orEmpty()), color = MaterialTheme.colorScheme.error)
                    TextButton(onClick = { kanban.refreshNow(gatewayId) }) { Text(stringResource(R.string.chat_retry)) }
                }
                board == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    val loading = stringResource(R.string.kanban_loading)
                    CircularProgressIndicator(Modifier.semantics { contentDescription = loading })
                }
                else -> KanbanColumnList(
                    kanban, gatewayId, board, state.boardReceivedAtMs,
                    columns.firstOrNull { it.key == shown } ?: KanbanColumn(shown, emptyList()),
                )
            }
        }
    }
}

@Composable
private fun KanbanBoardNoticeBanner(notice: KanbanBoardNotice, onDismiss: () -> Unit) {
    val text = when (notice) {
        is KanbanBoardNotice.Warning -> notice.message
        is KanbanBoardNotice.Error -> notice.message
        is KanbanBoardNotice.Dispatched -> when {
            notice.outcome.skippedLocked -> stringResource(R.string.kanban_dispatch_locked)
            notice.outcome.spawned > 0u -> stringResource(R.string.kanban_dispatch_started, notice.outcome.spawned.toInt())
            else -> stringResource(R.string.kanban_dispatch_none)
        }
    }
    val container = when (notice) {
        is KanbanBoardNotice.Error -> MaterialTheme.colorScheme.errorContainer
        is KanbanBoardNotice.Warning -> MaterialTheme.colorScheme.secondaryContainer
        is KanbanBoardNotice.Dispatched -> MaterialTheme.colorScheme.surfaceContainerHigh
    }
    val content = when (notice) {
        is KanbanBoardNotice.Error -> MaterialTheme.colorScheme.onErrorContainer
        is KanbanBoardNotice.Warning -> MaterialTheme.colorScheme.onSecondaryContainer
        is KanbanBoardNotice.Dispatched -> MaterialTheme.colorScheme.onSurface
    }
    Surface(color = container, modifier = Modifier.fillMaxWidth().testTag("kanban-board-notice")) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(text, style = MaterialTheme.typography.bodySmall, color = content, modifier = Modifier.weight(1f))
            IconButton(onClick = onDismiss, modifier = Modifier.testTag("kanban-board-notice-dismiss")) {
                Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.kanban_dismiss_notice), tint = content)
            }
        }
    }
}

@Composable
private fun KanbanBoardSwitcher(kanban: KanbanController, gatewayId: String, state: KanbanGatewayState) {
    var open by remember { mutableStateOf(false) }
    val chosen = state.boards.firstOrNull { it.slug == (state.selectedBoard ?: state.pinnedBoard) }
        ?: state.boards.firstOrNull { it.current }
    Box(Modifier.padding(horizontal = 8.dp)) {
        TextButton(onClick = { open = true }, modifier = Modifier.testTag("kanban-board-switcher")) {
            Text(stringResource(R.string.kanban_board_switcher, chosen?.name ?: state.selectedBoard.orEmpty()), maxLines = 1, overflow = TextOverflow.Ellipsis)
            Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            for (info in state.boards) {
                DropdownMenuItem(
                    text = { Text(info.name) },
                    modifier = Modifier.testTag("kanban-board-${info.slug}"),
                    onClick = {
                        open = false
                        // The current board is read without naming it, so a board made current elsewhere follows.
                        if (info != chosen) kanban.selectBoard(gatewayId, info.slug.takeUnless { info.current })
                    },
                )
            }
        }
    }
}

@Composable
private fun KanbanColumnList(
    kanban: KanbanController,
    gatewayId: String,
    board: KanbanBoard,
    receivedAtMs: Long,
    column: KanbanColumn,
) {
    val running = column.key == KANBAN_IN_PROGRESS
    val now = tickingNow(kanban, ticking = running && column.cards.isNotEmpty())
    val open = { card: KanbanCard -> kanban.openTask(gatewayId, card.id) }
    LazyColumn(
        modifier = Modifier.fillMaxSize().testTag("kanban-cards"),
        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (column.cards.isEmpty()) {
            item(key = "empty") {
                Text(
                    stringResource(R.string.kanban_empty_column),
                    modifier = Modifier.fillMaxWidth().padding(24.dp),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        } else if (running) {
            for (lane in kanbanLanes(column.cards, board.assignees)) {
                val key = lane.assignee ?: "unassigned"
                item(key = "lane-$key") {
                    val name = lane.assignee ?: stringResource(R.string.kanban_unassigned)
                    val description = stringResource(R.string.kanban_lane_description, name, lane.cards.size)
                    Text(
                        stringResource(R.string.kanban_column_with_count, name, lane.cards.size),
                        modifier = Modifier.padding(top = 8.dp, start = 4.dp).testTag("kanban-lane-$key")
                            .semantics { heading(); contentDescription = description },
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.primary,
                    )
                }
                cards(lane.cards, "lane-$key") { card ->
                    KanbanCardItem(card, kanbanRunSeconds(card, board, receivedAtMs, now)) { open(card) }
                }
            }
        } else {
            cards(column.cards, column.key) { card -> KanbanCardItem(card, null) { open(card) } }
        }
    }
}

private fun LazyListScope.cards(cards: List<KanbanCard>, group: String, content: @Composable (KanbanCard) -> Unit) {
    items(cards, key = { "$group-${it.id}" }) { content(it) }
}

/** One card: title, profile, priority, progress, comments, the running timer and the summary's first lines. */
@Composable
private fun KanbanCardItem(card: KanbanCard, runSeconds: Long?, onOpen: () -> Unit) {
    Card(onClick = onOpen, modifier = Modifier.fillMaxWidth().testTag("kanban-card-${card.id}")) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                card.title.ifBlank { card.id },
                style = MaterialTheme.typography.titleSmall,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                card.assignee?.let { KanbanMeta(it, "kanban-card-assignee") }
                if (card.priority != 0L) {
                    KanbanMeta(
                        stringResource(R.string.kanban_priority, card.priority),
                        "kanban-card-priority",
                        stringResource(R.string.kanban_priority_description, card.priority),
                    )
                }
                card.progress?.let {
                    KanbanMeta(
                        "${it.done}/${it.total}",
                        "kanban-card-progress",
                        stringResource(R.string.kanban_progress_description, it.done.toInt(), it.total.toInt()),
                    )
                }
                if (card.commentCount > 0u) {
                    KanbanMeta(stringResource(R.string.kanban_comments, card.commentCount.toInt()), "kanban-card-comments")
                }
                if (card.warningCount > 0u) {
                    val warnings = stringResource(R.string.kanban_warnings, card.warningCount.toInt())
                    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.semantics { contentDescription = warnings }) {
                        Icon(Icons.Filled.Warning, contentDescription = null, modifier = Modifier.size(14.dp), tint = MaterialTheme.colorScheme.error)
                        Text(card.warningCount.toString(), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.error)
                    }
                }
                runSeconds?.let {
                    val elapsed = formatKanbanDuration(it)
                    KanbanMeta(elapsed, "kanban-card-timer", stringResource(R.string.kanban_timer_description, elapsed))
                }
            }
            card.latestSummary?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.testTag("kanban-card-summary"),
                )
            }
        }
    }
}

@Composable
private fun KanbanMeta(text: String, tag: String, description: String? = null) {
    Text(
        text,
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        modifier = Modifier.testTag(tag).then(
            if (description != null) Modifier.clearAndSetSemantics { contentDescription = description } else Modifier,
        ),
    )
}

private data class PendingRunningReassign(val assignee: String?)

/** A task's detail, opened from a card or from one of its parents or children. Back returns down that path. */
@Composable
internal fun KanbanTaskScreen(kanban: KanbanController, view: KanbanTaskView) {
    BackHandler { kanban.closeTask() }
    val detail = view.detail
    val loaded = detail.value
    val task = loaded?.task
    val actions = task?.let { kanbanTaskActions(it.status) }
    val busy = view.pendingAction != null
    val states by kanban.gateways.collectAsStateWithLifecycle()
    val boardAssignees = states[view.gatewayId]?.board?.assignees.orEmpty()

    var overflowOpen by remember(view.taskId) { mutableStateOf(false) }
    var confirmStop by remember(view.taskId) { mutableStateOf(false) }
    var confirmDelete by remember(view.taskId) { mutableStateOf(false) }
    var reassignOpen by remember(view.taskId) { mutableStateOf(false) }
    var pendingRunningReassign by remember(view.taskId) { mutableStateOf<PendingRunningReassign?>(null) }

    DestinationScaffold(
        title = task?.title?.ifBlank { null } ?: view.taskId,
        titleMaxLines = 1,
        navigationIcon = {
            IconButton(onClick = { kanban.closeTask() }, modifier = Modifier.testTag("kanban-task-back")) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.kanban_back_to_board))
            }
        },
        actions = {
            IconButton(onClick = { kanban.reloadTask() }, enabled = !busy) {
                Icon(Icons.Filled.Refresh, stringResource(R.string.chat_refresh))
            }
            if (task != null && actions != null) {
                Box {
                    IconButton(onClick = { overflowOpen = true }, enabled = !busy, modifier = Modifier.testTag("kanban-task-more")) {
                        Icon(Icons.Filled.MoreVert, stringResource(R.string.kanban_task_actions))
                    }
                    DropdownMenu(expanded = overflowOpen, onDismissRequest = { overflowOpen = false }) {
                        if (actions.canReassign) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.kanban_action_reassign)) }, enabled = !busy,
                                modifier = Modifier.testTag("kanban-action-reassign"),
                                onClick = { overflowOpen = false; reassignOpen = true },
                            )
                        }
                        if (actions.canDecompose) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.kanban_action_decompose)) }, enabled = !busy && !view.needsReloadBeforeRetry,
                                modifier = Modifier.testTag("kanban-action-decompose"),
                                onClick = { overflowOpen = false; kanban.decomposeTask() },
                            )
                        }
                        if (actions.canAddChild) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.kanban_action_add_child)) }, enabled = !busy,
                                modifier = Modifier.testTag("kanban-action-add-child"),
                                onClick = {
                                    overflowOpen = false
                                    kanban.openNewTask(view.gatewayId, KanbanLinkedTask(task.id, task.title.ifBlank { task.id }, task.status))
                                },
                            )
                        }
                        DropdownMenuItem(
                            text = {
                                Column {
                                    Text(
                                        stringResource(R.string.kanban_action_delete),
                                        color = if (actions.canDelete) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                    if (actions.deleteBlockedByRunning) {
                                        Text(stringResource(R.string.kanban_delete_stop_first), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            },
                            enabled = actions.canDelete && !busy, modifier = Modifier.testTag("kanban-action-delete"),
                            onClick = { overflowOpen = false; confirmDelete = true },
                        )
                    }
                }
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).testTag("kanban-task")) {
            if (detail is LoadState.Loaded || busy) KanbanTaskStatusBanner(view)
            Box(Modifier.weight(1f).fillMaxWidth()) {
                when (detail) {
                    is LoadState.Loading -> CircularProgressIndicator(Modifier.align(Alignment.Center))
                    is LoadState.Failed -> Column(
                        Modifier.fillMaxSize().padding(24.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text(stringResource(R.string.kanban_task_error, detail.message), color = MaterialTheme.colorScheme.error)
                        TextButton(onClick = { kanban.reloadTask() }) { Text(stringResource(R.string.chat_retry)) }
                    }
                    is LoadState.Loaded -> KanbanTaskDetailList(
                        kanban = kanban,
                        view = view,
                        detail = detail.value,
                        onRequestStopWorker = { confirmStop = true },
                    )
                }
            }
        }
    }

    if (view.confirmApprove) {
        KanbanConfirmDialog(
            tag = "kanban-confirm-approve",
            title = stringResource(R.string.kanban_confirm_approve_title),
            body = stringResource(R.string.kanban_confirm_approve_body),
            confirmLabel = stringResource(R.string.kanban_action_approve),
            destructive = false,
            onConfirm = { kanban.confirmApproveTask() },
            onDismiss = { kanban.dismissApproveConfirmation() },
        )
    }
    if (confirmStop) {
        KanbanConfirmDialog(
            tag = "kanban-confirm-stop",
            title = stringResource(R.string.kanban_confirm_stop_title),
            body = stringResource(R.string.kanban_confirm_stop_body),
            confirmLabel = stringResource(R.string.kanban_action_stop_worker),
            onConfirm = { confirmStop = false; kanban.reclaimTask() },
            onDismiss = { confirmStop = false },
        )
    }
    if (confirmDelete) {
        KanbanConfirmDialog(
            tag = "kanban-confirm-delete",
            title = stringResource(R.string.kanban_confirm_delete_title),
            body = stringResource(R.string.kanban_confirm_delete_body),
            confirmLabel = stringResource(R.string.kanban_action_delete),
            onConfirm = { confirmDelete = false; kanban.deleteTask() },
            onDismiss = { confirmDelete = false },
        )
    }
    if (reassignOpen && task != null && actions != null) {
        val options = (boardAssignees + listOfNotNull(task.assignee)).distinct().sorted()
        val pick: (String?) -> Unit = { chosen ->
            reassignOpen = false
            if (chosen != task.assignee) {
                if (actions.reassignRequiresStopConfirm) pendingRunningReassign = PendingRunningReassign(chosen)
                else kanban.reassignTask(chosen, reclaimFirst = false)
            }
        }
        AlertDialog(
            onDismissRequest = { reassignOpen = false },
            modifier = Modifier.testTag("kanban-reassign-dialog"),
            title = { Text(stringResource(R.string.kanban_reassign_title)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    KanbanAssigneeOptionRow(stringResource(R.string.kanban_unassigned), task.assignee == null, "kanban-assignee-unassigned") { pick(null) }
                    for (name in options) {
                        KanbanAssigneeOptionRow(name, task.assignee == name, "kanban-assignee-$name") { pick(name) }
                    }
                }
            },
            confirmButton = {},
            dismissButton = { TextButton(onClick = { reassignOpen = false }) { Text(stringResource(R.string.chat_selection_cancel)) } },
        )
    }
    pendingRunningReassign?.let { target ->
        KanbanConfirmDialog(
            tag = "kanban-confirm-reassign-running",
            title = stringResource(R.string.kanban_confirm_reassign_running_title),
            body = target.assignee?.let { stringResource(R.string.kanban_confirm_reassign_running_body, it) }
                ?: stringResource(R.string.kanban_confirm_reassign_running_unassign_body),
            confirmLabel = stringResource(R.string.kanban_confirm_reassign_running_ok),
            onConfirm = { pendingRunningReassign = null; kanban.reassignTask(target.assignee, reclaimFirst = true) },
            onDismiss = { pendingRunningReassign = null },
        )
    }
}

@Composable
private fun KanbanConfirmDialog(
    tag: String,
    title: String,
    body: String,
    confirmLabel: String,
    destructive: Boolean = true,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        modifier = Modifier.testTag(tag),
        title = { Text(title) },
        text = { Text(body) },
        confirmButton = {
            TextButton(onClick = onConfirm, modifier = Modifier.testTag("kanban-confirm-ok")) {
                Text(confirmLabel, color = if (destructive) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, modifier = Modifier.testTag("kanban-confirm-cancel")) {
                Text(stringResource(R.string.chat_selection_cancel))
            }
        },
    )
}

@Composable
private fun KanbanAssigneeOptionRow(label: String, selected: Boolean, tag: String, onClick: () -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(vertical = 4.dp).testTag(tag),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RadioButton(selected = selected, onClick = onClick)
        Spacer(Modifier.width(8.dp))
        Text(label, style = MaterialTheme.typography.bodyLarge)
    }
}

@Composable
private fun KanbanTaskStatusBanner(view: KanbanTaskView) {
    val busy = view.pendingAction != null
    val actionError = view.actionError
    val errorText = when {
        view.actionTimedOut -> stringResource(R.string.kanban_aux_timed_out_refreshed)
        view.needsReloadBeforeRetry -> stringResource(
            R.string.kanban_aux_timed_out_refresh_failed,
            actionError.orEmpty().ifBlank { stringResource(R.string.kanban_action_refused) },
        )
        actionError != null -> actionError.ifBlank { stringResource(R.string.kanban_action_refused) }
        else -> null
    }
    if (!busy && errorText == null && view.actionNotice == null) return
    Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            if (busy) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.testTag("kanban-task-busy")) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                    Text(stringResource(R.string.kanban_action_working), style = MaterialTheme.typography.bodySmall)
                }
            }
            errorText?.let {
                Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("kanban-task-action-error"))
            }
            view.actionNotice?.let { notice ->
                val text = when (notice) {
                    is KanbanTaskNotice.Specified -> stringResource(R.string.kanban_specified_ok)
                    is KanbanTaskNotice.Decomposed -> if (notice.childCount > 0) stringResource(R.string.kanban_decomposed_children, notice.childCount) else stringResource(R.string.kanban_decomposed_in_place)
                    is KanbanTaskNotice.Warning -> notice.message
                    is KanbanTaskNotice.SavedRefreshFailed -> stringResource(R.string.kanban_saved_refresh_failed, notice.reason)
                }
                Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary, modifier = Modifier.testTag("kanban-task-action-notice"))
            }
        }
    }
}

@Composable
private fun KanbanTaskDetailList(
    kanban: KanbanController,
    view: KanbanTaskView,
    detail: KanbanTaskDetail,
    onRequestStopWorker: () -> Unit,
) {
    val task = detail.task
    val actions = kanbanTaskActions(task.status)
    val busy = view.pendingAction != null
    val now = tickingNow(kanban, ticking = detail.runs.any { it.endedAt == null })
    LazyColumn(
        modifier = Modifier.fillMaxSize().testTag("kanban-task-list"),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item(key = "facts") {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(task.title.ifBlank { task.id }, style = MaterialTheme.typography.headlineSmall, modifier = Modifier.semantics { heading() })
                KanbanFact(R.string.kanban_task_status, kanbanStatusLabel(task.status), "kanban-task-status")
                if (task.status == "blocked") {
                    task.blockKind?.takeIf { it.isNotBlank() }?.let { KanbanFact(R.string.kanban_task_block_kind, it, "kanban-task-block-kind") }
                }
                task.assignee?.let { KanbanFact(R.string.kanban_task_assignee, it, "kanban-task-assignee") }
                task.tenant?.let { KanbanFact(R.string.kanban_task_tenant, it, "kanban-task-tenant") }
                if (task.priority != 0L) KanbanFact(R.string.kanban_task_priority, task.priority.toString(), "kanban-task-priority")
            }
        }
        actions.primary?.let { primary ->
            item(key = "actions") {
                val retryBlocked = view.needsReloadBeforeRetry && primary == KanbanTaskAction.Specify
                val (labelId, onClick) = when (primary) {
                    KanbanTaskAction.Unblock -> R.string.kanban_action_unblock to { kanban.unblockTask(); Unit }
                    KanbanTaskAction.Approve -> R.string.kanban_action_approve to { kanban.requestApproveConfirmation(); Unit }
                    KanbanTaskAction.StopWorker -> R.string.kanban_action_stop_worker to onRequestStopWorker
                    KanbanTaskAction.Specify -> R.string.kanban_action_specify to { kanban.specifyTask(); Unit }
                    else -> R.string.kanban_action_working to {}
                }
                Button(
                    onClick = onClick, enabled = !busy && !retryBlocked,
                    colors = if (primary == KanbanTaskAction.StopWorker) ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error) else ButtonDefaults.buttonColors(),
                    modifier = Modifier.testTag("kanban-primary-action"),
                ) { Text(stringResource(labelId)) }
            }
        }
        item(key = "body") {
            Box(Modifier.testTag("kanban-task-body")) {
                val body = task.body
                if (body.isNullOrBlank()) {
                    Text(stringResource(R.string.kanban_task_no_body), color = MaterialTheme.colorScheme.onSurfaceVariant)
                } else {
                    ChatMarkdownReply(body, streaming = false)
                }
            }
        }
        task.latestSummary?.let { summary ->
            section("summary", R.string.kanban_task_summary) { Text(summary, style = MaterialTheme.typography.bodyMedium) }
        }
        task.result?.let { result ->
            section("result", R.string.kanban_task_result) { Text(result, style = MaterialTheme.typography.bodyMedium) }
        }
        linkedSection(kanban, "parents", R.string.kanban_task_parents, detail.parents)
        linkedSection(kanban, "children", R.string.kanban_task_children, detail.children)
        sectionHeader("comments", R.string.kanban_task_comments)
        items(detail.comments, key = { "comment-${it.id}" }) { comment ->
            Column(Modifier.fillMaxWidth().testTag("kanban-comment"), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                val time = relativeTime(comment.createdAt.toDouble(), now)
                Text(
                    listOfNotNull(comment.author.ifBlank { null }, time).joinToString(" · "),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(comment.body, style = MaterialTheme.typography.bodyMedium)
            }
        }
        item(key = "comment-composer") {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = view.commentDraft,
                    onValueChange = { kanban.setCommentDraft(it) },
                    enabled = !busy,
                    placeholder = { Text(stringResource(R.string.kanban_comment_placeholder)) },
                    minLines = 2,
                    maxLines = 4,
                    modifier = Modifier.fillMaxWidth().testTag("kanban-comment-input"),
                )
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(onClick = { kanban.addComment() }, enabled = view.canSendComment, modifier = Modifier.testTag("kanban-comment-send")) {
                        Text(stringResource(R.string.kanban_comment_send))
                    }
                    if (actions.canReplyAndResume) {
                        OutlinedButton(onClick = { kanban.replyAndResume() }, enabled = view.canSendComment, modifier = Modifier.testTag("kanban-reply-resume")) {
                            Text(stringResource(R.string.kanban_action_reply_resume))
                        }
                    }
                    if (actions.canRequestChanges) {
                        OutlinedButton(onClick = { kanban.requestChanges() }, enabled = view.canSendComment, modifier = Modifier.testTag("kanban-request-changes")) {
                            Text(stringResource(R.string.kanban_action_request_changes))
                        }
                    }
                }
            }
        }
        if (detail.runs.isNotEmpty()) {
            sectionHeader("runs", R.string.kanban_task_runs)
            items(detail.runs, key = { "run-${it.id}" }) { run -> KanbanRunRow(run, now) }
        }
        if (detail.attachments.isNotEmpty()) {
            sectionHeader("attachments", R.string.kanban_task_attachments)
            items(detail.attachments, key = { "attachment-${it.id}" }) { file ->
                Text(
                    "${file.filename} · ${Formatter.formatShortFileSize(LocalContext.current, file.size.toLong())}",
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.testTag("kanban-attachment"),
                )
            }
        }
    }
}

@Composable
private fun KanbanPickerButton(
    label: String,
    value: String,
    buttonTag: String,
    enabled: Boolean,
    options: List<Triple<String, String, () -> Unit>>,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        OutlinedButton(onClick = { open = true }, enabled = enabled, modifier = Modifier.fillMaxWidth().testTag(buttonTag)) {
            Text("$label: $value", maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
            Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            for ((text, tag, onPick) in options) {
                DropdownMenuItem(
                    text = { Text(text, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    modifier = Modifier.testTag(tag),
                    onClick = { open = false; onPick() },
                )
            }
        }
    }
}

@Composable
internal fun KanbanNewTaskScreen(kanban: KanbanController, form: KanbanNewTaskForm) {
    BackHandler { kanban.dismissNewTask() }
    val onUpdate = kanban::updateNewTask
    val unassigned = stringResource(R.string.kanban_unassigned)
    val noParent = stringResource(R.string.kanban_new_task_no_parent)
    DestinationScaffold(
        title = stringResource(R.string.kanban_new_task),
        titleMaxLines = 1,
        navigationIcon = {
            IconButton(
                onClick = { kanban.dismissNewTask() },
                enabled = !form.submitting,
                modifier = Modifier.testTag("kanban-new-cancel"),
            ) {
                Icon(Icons.Filled.Close, stringResource(R.string.chat_selection_cancel))
            }
        },
        actions = {
            TextButton(
                onClick = { kanban.submitNewTask() },
                enabled = form.canSubmit,
                modifier = Modifier.testTag("kanban-new-submit"),
            ) {
                Text(stringResource(if (form.submitting) R.string.kanban_new_task_creating else R.string.kanban_new_task_create))
            }
        },
    ) { padding ->
        Column(
            modifier = Modifier.fillMaxSize().padding(padding).padding(16.dp).verticalScroll(rememberScrollState()).testTag("kanban-new-task-dialog"),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            OutlinedTextField(
                value = form.title,
                onValueChange = { v -> onUpdate { it.copy(title = v) } },
                label = { Text(stringResource(R.string.kanban_new_task_title_label)) },
                enabled = !form.submitting,
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("kanban-new-title"),
            )
            OutlinedTextField(
                value = form.body,
                onValueChange = { v -> onUpdate { it.copy(body = v) } },
                label = { Text(stringResource(R.string.kanban_new_task_body_label)) },
                enabled = !form.submitting,
                minLines = 3,
                maxLines = 6,
                modifier = Modifier.fillMaxWidth().testTag("kanban-new-body"),
            )
            KanbanPickerButton(
                label = stringResource(R.string.kanban_new_task_assignee_label),
                value = form.assignee ?: unassigned,
                buttonTag = "kanban-new-assignee",
                enabled = !form.submitting,
                options = listOf(Triple(unassigned, "kanban-new-assignee-none") { onUpdate { it.copy(assignee = null) } }) +
                    form.assignees.map { name -> Triple(name, "kanban-new-assignee-$name") { onUpdate { it.copy(assignee = name) } } },
            )
            OutlinedTextField(
                value = form.tenant,
                onValueChange = { v -> onUpdate { it.copy(tenant = v) } },
                label = { Text(stringResource(R.string.kanban_new_task_tenant_label)) },
                enabled = !form.submitting,
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("kanban-new-tenant"),
            )
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
                Text(stringResource(R.string.kanban_new_task_priority_label), style = MaterialTheme.typography.bodyMedium)
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    val decDesc = stringResource(R.string.kanban_priority_decrease)
                    val incDesc = stringResource(R.string.kanban_priority_increase)
                    OutlinedButton(onClick = { onUpdate { it.copy(priority = it.priority - 1) } }, enabled = !form.submitting, modifier = Modifier.testTag("kanban-new-priority-dec")) {
                        Text("−", modifier = Modifier.semantics { contentDescription = decDesc })
                    }
                    Text(form.priority.toString(), modifier = Modifier.testTag("kanban-new-priority-value"))
                    OutlinedButton(onClick = { onUpdate { it.copy(priority = it.priority + 1) } }, enabled = !form.submitting, modifier = Modifier.testTag("kanban-new-priority-inc")) {
                        Text("+", modifier = Modifier.semantics { contentDescription = incDesc })
                    }
                }
            }
            KanbanPickerButton(
                label = stringResource(R.string.kanban_new_task_parent_label),
                value = form.parentTitle ?: form.parentId ?: noParent,
                buttonTag = "kanban-new-parent",
                enabled = !form.submitting,
                options = listOf(Triple(noParent, "kanban-new-parent-none") { onUpdate { it.copy(parentId = null, parentTitle = null) } }) +
                    form.parentCandidates.map { c ->
                        Triple(c.title ?: c.id, "kanban-new-parent-${c.id}") { onUpdate { it.copy(parentId = c.id, parentTitle = c.title ?: c.id) } }
                    },
            )
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
                Text(stringResource(R.string.kanban_new_task_triage_label), style = MaterialTheme.typography.bodyMedium)
                Switch(checked = form.triage, onCheckedChange = { checked -> onUpdate { it.copy(triage = checked) } }, enabled = !form.submitting, modifier = Modifier.testTag("kanban-new-triage"))
            }
            form.error?.let { err ->
                Text(err, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("kanban-new-error"))
            }
        }
    }
}

@Composable
private fun KanbanFact(@StringRes label: Int, value: String, tag: String) {
    Text(
        "${stringResource(label)}: $value",
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.testTag(tag),
    )
}

private fun LazyListScope.sectionHeader(key: String, @StringRes title: Int) {
    item(key = "header-$key") {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            HorizontalDivider()
            Text(
                stringResource(title),
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.semantics { heading() }.testTag("kanban-task-section-$key"),
            )
        }
    }
}

private fun LazyListScope.section(key: String, @StringRes title: Int, content: @Composable () -> Unit) {
    sectionHeader(key, title)
    item(key = "section-$key") { content() }
}

private fun LazyListScope.linkedSection(kanban: KanbanController, key: String, @StringRes title: Int, tasks: List<KanbanLinkedTask>) {
    if (tasks.isEmpty()) return
    sectionHeader(key, title)
    items(tasks, key = { "$key-${it.id}" }) { linked ->
        Surface(
            modifier = Modifier.fillMaxWidth().clickable { kanban.openLinkedTask(linked.id) }.testTag("kanban-linked-${linked.id}"),
            shape = MaterialTheme.shapes.small,
            color = MaterialTheme.colorScheme.surfaceContainerLow,
        ) {
            Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
                Text(linked.title ?: linked.id, style = MaterialTheme.typography.bodyLarge, maxLines = 2, overflow = TextOverflow.Ellipsis)
                linked.status?.let {
                    Text(kanbanStatusLabel(it), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

/** One Run History row: the worker, how the run ended and how long it took, its handoff summary. */
@Composable
private fun KanbanRunRow(run: KanbanRun, nowMs: Long) {
    Column(Modifier.fillMaxWidth().testTag("kanban-run-${run.id}"), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        val outcome = run.outcome ?: run.status.takeIf { run.endedAt != null } ?: stringResource(R.string.kanban_run_running)
        Text(
            listOfNotNull(run.profile, outcome).joinToString(" · "),
            style = MaterialTheme.typography.titleSmall,
        )
        val duration = run.elapsedSeconds?.let { stringResource(R.string.kanban_run_took, formatKanbanDuration(it)) }
            ?: run.startedAt.takeIf { it > 0 && run.endedAt == null }?.let {
                stringResource(R.string.kanban_timer_description, formatKanbanDuration(nowMs / 1_000 - it))
            }
        val started = relativeTime(run.startedAt.toDouble(), nowMs)?.let { stringResource(R.string.kanban_run_started, it) }
        Text(
            listOfNotNull(started, duration).joinToString(" · "),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        run.summary?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
        run.error?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
    }
}
