//! Portable Kanban K1–K3 state and rules (GPUI-free), mirroring Android's `Kanban.kt`.

use std::collections::{BTreeMap, HashMap, HashSet};

use hermes_core::kanban::{
    KanbanAuxOutcome, KanbanBoard, KanbanBoardInfo, KanbanCard, KanbanCreateTask,
    KanbanCreatedTask, KanbanDispatchOutcome, KanbanLinkedTask, KanbanNeed, KanbanNeedsScan,
    KanbanReplyOutcome, KanbanTaskDetail, needs_you_from_board_ref,
};
use hermes_core::models::ConnectionStatus;
use hermes_core::notifications::kanban_notification_identifier;

pub const KANBAN_IN_PROGRESS: &str = "running";
pub const KANBAN_POLL_SECS: u64 = 5;
pub const KANBAN_TAP_WAIT_SECS: u64 = 10;
pub const KANBAN_CHATS_PREVIEW_LIMIT: usize = 3;
pub const KANBAN_TASK_UNAVAILABLE: &str = "This task is no longer available.";
pub const SIDEBAR_WIDTH: f32 = 288.0;
pub const DETAIL_PANE_WIDTH: f32 = 420.0;
pub const MIN_BOARD_WIDTH_FOR_DOCK: f32 = 360.0;

pub fn kanban_needs_interval_secs(window_active: bool) -> u64 { if window_active { 30 } else { 60 } }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KanbanAvailability { #[default] Unknown, Available, Missing, NoRest }

/// Typed Kanban read/write errors carried through `gateway.rs` (`NoRest` only from `has_rest_access`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KanbanError { NoRest, NotFound(String), Conflict(String), Timeout(String), Other(String) }

impl KanbanError {
    pub fn message(&self) -> &str {
        match self {
            Self::NoRest => "This gateway's credential does not allow REST requests.",
            Self::NotFound(m) | Self::Conflict(m) | Self::Timeout(m) | Self::Other(m) => m,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KanbanBoardNotice { Warning(String), Dispatched(KanbanDispatchOutcome), Error(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KanbanTaskNotice {
    Specified(Option<String>),
    Decomposed { child_count: usize, new_title: Option<String> },
    Warning(String),
    SavedRefreshFailed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KanbanMenu { Board, Task, NewAssignee, NewParent }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KanbanTaskAction { Comment, Unblock, Approve, RequestChanges, ReplyAndResume, StopWorker, Reassign, Specify, Decompose, Delete }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KanbanTaskActionSet {
    pub primary: Option<KanbanTaskAction>,
    pub can_reassign: bool, pub reassign_requires_stop_confirm: bool,
    pub can_decompose: bool, pub can_add_child: bool,
    pub can_delete: bool, pub delete_blocked_by_running: bool,
    pub can_request_changes: bool, pub can_reply_and_resume: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KanbanModalKind {
    ConfirmApprove, ConfirmStopWorker, ConfirmDelete,
    Reassign { current: Option<String>, running: bool },
    ConfirmRunningReassign { assignee: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanModal { pub gateway_id: String, pub kind: KanbanModalKind }

#[derive(Clone, Debug, PartialEq)]
pub enum KanbanWriteOp {
    CreateTask { task: KanbanCreateTask },
    AddComment { task_id: String, body: String },
    Unblock { task_id: String },
    ApproveCheck { task_id: String },
    Approve { task_id: String },
    ReplyAndResume { task_id: String, body: String },
    RequestChanges { task_id: String, body: String },
    Reassign { task_id: String, assignee: Option<String>, reclaim_first: bool },
    Reclaim { task_id: String },
    Specify { task_id: String },
    Decompose { task_id: String },
    Dispatch { selected_before: Option<String> },
    Delete { task_id: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct KanbanWriteRequest { pub gateway: String, pub board: Option<String>, pub op: KanbanWriteOp }

#[derive(Clone, Debug, PartialEq)]
pub enum KanbanWriteOutcome {
    Created(KanbanCreatedTask), Aux(KanbanAuxOutcome), Dispatched(KanbanDispatchOutcome),
    Reply(KanbanReplyOutcome), ApproveChecked(Box<KanbanTaskDetail>), Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KanbanNewTaskForm {
    pub gateway_id: String, pub board: Option<String>, pub idempotency_key: String,
    pub title: String, pub body: String, pub assignee: Option<String>, pub tenant: String,
    pub priority: i64, pub parent_id: Option<String>, pub parent_title: Option<String>, pub triage: bool,
    pub assignees: Vec<String>, pub tenants: Vec<String>, pub parent_candidates: Vec<KanbanLinkedTask>,
    pub submitting: bool, pub error: Option<String>,
}

impl KanbanNewTaskForm {
    pub fn can_submit(&self) -> bool { !self.submitting && !self.title.trim().is_empty() }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KanbanLane { pub assignee: Option<String>, pub cards: Vec<KanbanCard> }

#[derive(Clone, Debug, PartialEq)]
pub enum TaskLoadState { Loading, Loaded(Box<KanbanTaskDetail>), Failed(String) }

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TaskKey { gateway_id: String, board: Option<String>, task_id: String }

#[derive(Clone, Debug, PartialEq)]
enum PostWriteKind {
    SuccessReload { notice: Option<KanbanTaskNotice>, error: Option<String> },
    AfterAuxTimeout,
    AfterConflict { message: String },
    ParentReload { warning: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
struct PostWriteFetch { target_key: TaskKey, release: bool, kind: PostWriteKind }

#[derive(Clone, Debug, PartialEq)]
pub struct KanbanTaskDrawer {
    pub gateway_id: String, pub board: Option<String>, pub stack: Vec<String>,
    pub detail: TaskLoadState, pub generation: u64,
    pub pending_action: Option<KanbanTaskAction>,
    pub action_error: Option<String>, pub action_notice: Option<KanbanTaskNotice>,
    pub action_timed_out: bool, pub needs_reload_before_retry: bool, pub comment_draft: String,
    pub pinned_tap: bool,
}

impl KanbanTaskDrawer {
    pub fn current_id(&self) -> &str { self.stack.last().map(String::as_str).unwrap_or_default() }
    pub fn loaded_task(&self) -> Option<&KanbanTaskDetail> {
        match &self.detail { TaskLoadState::Loaded(d) => Some(d), _ => None }
    }
    pub fn can_send_comment(&self) -> bool { self.pending_action.is_none() && !self.comment_draft.trim().is_empty() }
    fn key(&self) -> TaskKey {
        TaskKey { gateway_id: self.gateway_id.clone(), board: self.board.clone(), task_id: self.current_id().to_owned() }
    }
    fn reset_for(&mut self, next_stack: Vec<String>, pending_action: Option<KanbanTaskAction>) {
        (self.stack, self.detail, self.pending_action, self.pinned_tap) = (next_stack, TaskLoadState::Loading, pending_action, false);
        (self.action_error, self.action_notice, self.action_timed_out, self.needs_reload_before_retry) = (None, None, false, false);
        self.comment_draft.clear();
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KanbanGatewayState {
    pub availability: KanbanAvailability, pub boards: Vec<KanbanBoardInfo>,
    pub selected_board: Option<String>, pub pinned_board: Option<String>,
    pub board: Option<KanbanBoard>, pub board_received_at_ms: i64,
    pub refreshing: bool, pub nudging: bool, pub notice: Option<KanbanBoardNotice>,
    pub probe_in_flight: bool, pub board_in_flight: bool, pub error: Option<String>,
    probe_gen: u64, board_gen: u64, board_request_slug: Option<String>,
    pending_board_after_probe: bool, fallback_attempted: bool,
    scan_gen: u64, scan_in_flight: bool, rescan_queued: bool,
}

impl KanbanGatewayState {
    pub fn resolved_board_slug(&self) -> Option<String> {
        self.selected_board.clone()
            .or_else(|| self.boards.iter().find(|b| b.current).map(|b| b.slug.clone()))
            .or_else(|| self.boards.first().map(|b| b.slug.clone()))
    }
    pub fn write_board_slug(&self) -> Option<String> { self.pinned_board.clone().or_else(|| self.resolved_board_slug()) }
}

fn push_unique(out: &mut Vec<String>, ids: impl IntoIterator<Item = String>) {
    for s in ids { if !out.contains(&s) { out.push(s); } }
}
fn unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new(); push_unique(&mut out, ids); out
}
fn notif_id(gw: &str, board: &str, task: &str) -> String {
    kanban_notification_identifier(gw.to_owned(), board.to_owned(), task.to_owned())
}

/// Structured deep-link target for a Kanban task (D9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanTaskTarget { pub gateway: String, pub board: String, pub task_id: String }

/// Notification changes produced by reconciling a gateway or single board (D6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KanbanNeedsDiff { pub notify: Vec<KanbanNeed>, pub withdraw: Vec<String> }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GatewayNeeds { baselined: bool, entries: Vec<(KanbanNeed, bool)> }

/// Pure in-memory needs-you state and dedupe tracker (D4, D6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KanbanNeedsTracker { gateways: BTreeMap<String, GatewayNeeds> }

impl KanbanNeedsTracker {
    pub fn items(&self) -> impl Iterator<Item = &KanbanNeed> {
        self.gateways.values().flat_map(|g| g.entries.iter().filter(|(_, vis)| *vis).map(|(n, _)| n))
    }
    pub fn total_count(&self) -> usize { self.items().count() }
    pub fn count_for_gateway(&self, gateway: &str) -> usize {
        self.gateways.get(gateway).map_or(0, |g| g.entries.iter().filter(|(_, vis)| *vis).count())
    }
    pub fn prior_boards(&self, gateway: &str) -> Vec<String> {
        unique(self.gateways.get(gateway).into_iter().flat_map(|g| g.entries.iter().map(|(n, _)| n.board.clone())))
    }
    pub fn reconcile_gateway(&mut self, gateway: &str, scanned: Vec<KanbanNeed>, failed_boards: &HashSet<String>) -> KanbanNeedsDiff {
        self.reconcile(gateway, scanned.into_iter().filter(|n| !failed_boards.contains(&n.board)).collect(), |b| failed_boards.contains(b), true)
    }
    pub fn reconcile_board(&mut self, gateway: &str, board: &str, board_needs: Vec<KanbanNeed>) -> KanbanNeedsDiff {
        self.reconcile(gateway, board_needs, |b| b != board, false)
    }
    fn reconcile(&mut self, gateway: &str, incoming: Vec<KanbanNeed>, keep_board: impl Fn(&str) -> bool, mark_baselined: bool) -> KanbanNeedsDiff {
        let key = |n: &KanbanNeed| (n.board.clone(), n.task_id.clone(), n.kind);
        let mut fresh_keys = HashSet::new();
        let fresh: Vec<_> = incoming.into_iter().filter(|n| fresh_keys.insert(key(n)))
            .map(|mut n| { n.gateway = Some(gateway.to_owned()); n }).collect();
        let g = self.gateways.entry(gateway.to_owned()).or_default();
        let prev_checked: HashSet<_> = g.entries.iter().filter(|(n, _)| !keep_board(&n.board)).map(|(n, _)| key(n)).collect();
        let silent = if mark_baselined { !std::mem::replace(&mut g.baselined, true) } else { !g.baselined };
        g.entries.retain(|(n, _)| keep_board(&n.board));
        g.entries.extend(fresh.iter().cloned().map(|n| (n, true)));
        if silent { return KanbanNeedsDiff::default(); }
        let withdraw = unique(prev_checked.difference(&fresh_keys).map(|(b, t, _)| notif_id(gateway, b, t)));
        KanbanNeedsDiff { notify: fresh.into_iter().filter(|n| !prev_checked.contains(&key(n))).collect(), withdraw }
    }
    pub fn hide_gateway(&mut self, gateway: &str) -> Vec<String> {
        unique(self.gateways.get_mut(gateway).into_iter().flat_map(|g| {
            g.entries.iter_mut().filter_map(|(n, vis)| std::mem::replace(vis, false).then(|| notif_id(gateway, &n.board, &n.task_id)))
        }))
    }
    pub fn forget_gateway(&mut self, gateway: &str) -> Vec<String> {
        unique(self.gateways.remove(gateway).into_iter().flat_map(|g| {
            g.entries.into_iter().map(|(n, _)| notif_id(gateway, &n.board, &n.task_id))
        }))
    }
    pub fn all_notification_ids(&self) -> Vec<String> {
        unique(self.gateways.iter().flat_map(|(gw, g)| g.entries.iter().map(move |(n, _)| notif_id(gw, &n.board, &n.task_id))))
    }
}

/// Pending tap target waiting for gateway connection/switch/probe to settle (D9, M4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingKanbanTap { pub target: KanbanTaskTarget, pub probed: bool, pub connect_requested: bool, pub connect_settled: bool }

impl PendingKanbanTap {
    pub fn new(target: KanbanTaskTarget) -> Self { Self { target, probed: false, connect_requested: false, connect_settled: false } }
    pub fn on_connected(&mut self, gateway: &str) {
        if self.target.gateway == gateway { (self.connect_requested, self.connect_settled) = (false, true); }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KanbanTapStep { Wait, ConnectGateway, SwitchGateway, ProbeGateway, Open, Unavailable }

/// Pure step evaluator for a pending Kanban task tap: rejects paused/missing/failed immediately,
/// waits across cold start/connect/switch/probe, and never falls back to another board (D9, M4).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_pending_tap(
    pending: &mut PendingKanbanTap, gateways_loaded: bool, can_switch: bool,
    active_gateway: Option<&str>, exists: bool, paused: bool, connected: bool,
    status: Option<&ConnectionStatus>, gw_state: Option<&KanbanGatewayState>,
) -> KanbanTapStep {
    if !gateways_loaded { return KanbanTapStep::Wait; }
    if !exists || paused || (!connected && matches!(status, Some(ConnectionStatus::Failed { .. }))) { return KanbanTapStep::Unavailable; }
    if !connected {
        return if pending.connect_requested || !can_switch || matches!(status, Some(ConnectionStatus::Connecting | ConnectionStatus::Reconnecting { .. })) {
            KanbanTapStep::Wait
        } else {
            (pending.connect_requested, pending.connect_settled) = (true, false);
            KanbanTapStep::ConnectGateway
        };
    }
    if active_gateway != Some(pending.target.gateway.as_str()) {
        return if can_switch { pending.connect_requested = false; KanbanTapStep::SwitchGateway } else { KanbanTapStep::Wait };
    }
    if pending.connect_requested || (!can_switch && !pending.connect_settled) { return KanbanTapStep::Wait; }
    let slug = pending.target.board.trim().to_lowercase();
    match gw_state.map_or(KanbanAvailability::Unknown, |s| s.availability) {
        KanbanAvailability::Missing | KanbanAvailability::NoRest => KanbanTapStep::Unavailable,
        KanbanAvailability::Available if slug.is_empty() || gw_state.is_some_and(|s| s.boards.iter().any(|b| b.slug == slug)) => KanbanTapStep::Open,
        _ if gw_state.is_some_and(|s| s.probe_in_flight) => { pending.probed = true; KanbanTapStep::Wait }
        _ if !pending.probed => { pending.probed = true; KanbanTapStep::ProbeGateway }
        _ => KanbanTapStep::Unavailable,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum KanbanEffect {
    Probe { gateway: String, generation: u64 },
    FetchBoard { gateway: String, board: Option<String>, generation: u64 },
    FetchTask { gateway: String, task_id: String, board: Option<String>, generation: u64 },
    ScanNeeds { gateway: String, prior_boards: Vec<String>, generation: u64 },
    Write(Box<KanbanWriteRequest>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KanbanState {
    pub gateways: HashMap<String, KanbanGatewayState>,
    pub needs: KanbanNeedsTracker,
    pub open: bool, pub open_menu: Option<KanbanMenu>,
    pub task: Option<KanbanTaskDrawer>, pub new_task: Option<KanbanNewTaskForm>, pub modal: Option<KanbanModal>,
    task_gen: u64,
    in_flight_task_actions: HashMap<TaskKey, KanbanTaskAction>,
    post_write_fetches: HashMap<u64, PostWriteFetch>,
    pending_needs_diff: KanbanNeedsDiff,
}

pub fn kanban_status_label(status: &str) -> &str {
    match status {
        "triage" => "Triage", "todo" => "Todo", "scheduled" => "Scheduled", "ready" => "Ready",
        "running" => "In progress", "blocked" => "Blocked", "review" => "Review", "done" => "Done",
        other => other,
    }
}

pub fn kanban_task_actions(status: &str) -> KanbanTaskActionSet {
    let base = KanbanTaskActionSet {
        primary: None, can_reassign: true, reassign_requires_stop_confirm: false,
        can_decompose: false, can_add_child: true, can_delete: true, delete_blocked_by_running: false,
        can_request_changes: false, can_reply_and_resume: false,
    };
    match status {
        "triage" => KanbanTaskActionSet { primary: Some(KanbanTaskAction::Specify), can_decompose: true, ..base },
        "blocked" => KanbanTaskActionSet { primary: Some(KanbanTaskAction::Unblock), can_reply_and_resume: true, ..base },
        "scheduled" => KanbanTaskActionSet { primary: Some(KanbanTaskAction::Unblock), ..base },
        "review" => KanbanTaskActionSet { primary: Some(KanbanTaskAction::Approve), can_request_changes: true, ..base },
        KANBAN_IN_PROGRESS => KanbanTaskActionSet {
            primary: Some(KanbanTaskAction::StopWorker), reassign_requires_stop_confirm: true,
            can_delete: false, delete_blocked_by_running: true, ..base
        },
        "done" | "archived" => KanbanTaskActionSet { can_reassign: false, ..base },
        _ => base,
    }
}

pub fn prune_deleted_task_stack(stack: &[String], deleted_task_id: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in stack {
        if id != deleted_task_id && out.last() != Some(id) { out.push(id.clone()); }
    }
    out
}

pub fn format_board_notice(notice: &KanbanBoardNotice) -> String {
    match notice {
        KanbanBoardNotice::Warning(m) | KanbanBoardNotice::Error(m) => m.clone(),
        KanbanBoardNotice::Dispatched(out) if out.skipped_locked => "Dispatcher is already running.".into(),
        KanbanBoardNotice::Dispatched(out) if out.spawned > 0 => format!("Started {} worker(s).", out.spawned),
        KanbanBoardNotice::Dispatched(_) => "Nothing ready to start.".into(),
    }
}

pub fn format_task_notice(notice: &KanbanTaskNotice) -> String {
    match notice {
        KanbanTaskNotice::Specified(_) => "Task specified.".into(),
        KanbanTaskNotice::Decomposed { child_count, .. } if *child_count > 0 => format!("Created {child_count} subtasks."),
        KanbanTaskNotice::Decomposed { .. } => "Refined in place.".into(),
        KanbanTaskNotice::Warning(m) => m.clone(),
        KanbanTaskNotice::SavedRefreshFailed(r) => format!("Saved, but could not refresh: {r}"),
    }
}

pub fn format_task_error(drawer: &KanbanTaskDrawer) -> Option<String> {
    const FALLBACK: &str = "The gateway could not complete that action.";
    if drawer.action_timed_out {
        Some("Request timed out. The task was refreshed so you can check before retrying.".into())
    } else if drawer.needs_reload_before_retry {
        let reason = drawer.action_error.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(FALLBACK);
        Some(format!("Request timed out, and the task could not be refreshed ({reason}). Reload the task before retrying."))
    } else {
        drawer.action_error.as_deref().map(|e| if e.trim().is_empty() { FALLBACK.to_owned() } else { e.to_owned() })
    }
}

pub fn kanban_shown(availability: KanbanAvailability, connected: bool, paused: bool) -> bool {
    connected && !paused && availability == KanbanAvailability::Available
}

/// Docks detail on the right when enough board width remains; otherwise detail takes the main area.
pub fn kanban_detail_docked(viewport_width: f32) -> bool {
    viewport_width - SIDEBAR_WIDTH - DETAIL_PANE_WIDTH >= MIN_BOARD_WIDTH_FOR_DOCK
}

/// Lanes by profile: board `assignees` order (non-empty only), other names sorted, unassigned last.
pub fn kanban_lanes(cards: &[KanbanCard], assignees: &[String]) -> Vec<KanbanLane> {
    let mut by_assignee: HashMap<Option<String>, Vec<KanbanCard>> = HashMap::new();
    for card in cards {
        let key = card.assignee.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        by_assignee.entry(key).or_default().push(card.clone());
    }
    let mut lanes = Vec::new();
    let mut seen = HashSet::new();
    for name in assignees.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if seen.insert(name.to_owned()) && let Some(group) = by_assignee.remove(&Some(name.to_owned())) {
            lanes.push(KanbanLane { assignee: Some(name.to_owned()), cards: group });
        }
    }
    let mut others: Vec<String> = by_assignee.keys().flatten().cloned().collect();
    others.sort();
    for name in others {
        if let Some(group) = by_assignee.remove(&Some(name.clone())) {
            lanes.push(KanbanLane { assignee: Some(name), cards: group });
        }
    }
    if let Some(unassigned) = by_assignee.remove(&None) {
        lanes.push(KanbanLane { assignee: None, cards: unassigned });
    }
    lanes
}

pub fn kanban_run_seconds(
    card: &KanbanCard, board: &KanbanBoard, received_at_ms: i64, now_ms: i64,
) -> Option<i64> {
    if card.status != KANBAN_IN_PROGRESS { return None; }
    let start = card.current_run_started_at.or(card.started_at)?;
    let gateway_now = board.now.map_or(now_ms / 1_000, |gw| gw + (now_ms - received_at_ms) / 1_000);
    Some((gateway_now - start).max(0))
}

pub fn kanban_open_run_seconds(started_at: i64, now_ms: i64) -> Option<i64> {
    (started_at > 0).then(|| (now_ms / 1_000 - started_at).max(0))
}

pub fn format_kanban_duration(seconds: i64) -> String {
    let s = seconds.max(0);
    let (h, m, sec) = (s / 3_600, (s % 3_600) / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

pub fn format_attachment_size(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes < 1024 { format!("{bytes} B") }
    else if b < 1024.0 * 1024.0 { format!("{:.1} KB", b / 1024.0) }
    else if b < 1024.0 * 1024.0 * 1024.0 { format!("{:.1} MB", b / (1024.0 * 1024.0)) }
    else { format!("{:.1} GB", b / (1024.0 * 1024.0 * 1024.0)) }
}

pub fn board_slug_for_selection(info: &KanbanBoardInfo) -> Option<String> {
    (!info.current).then(|| info.slug.clone())
}

pub fn active_board_name(boards: &[KanbanBoardInfo], selected: Option<&str>) -> String {
    selected
        .and_then(|slug| boards.iter().find(|b| b.slug == slug))
        .or_else(|| boards.iter().find(|b| b.current))
        .map(|b| b.name.clone())
        .or_else(|| selected.map(str::to_owned))
        .unwrap_or_else(|| "Current".into())
}

fn next_board_fetch(state: &mut KanbanGatewayState, gateway: &str) -> KanbanEffect {
    let slug = state.resolved_board_slug();
    state.board_gen = state.board_gen.wrapping_add(1);
    state.board_in_flight = true;
    state.board_request_slug = slug.clone();
    KanbanEffect::FetchBoard { gateway: gateway.to_owned(), board: slug, generation: state.board_gen }
}

fn start_board_probe(state: &mut KanbanGatewayState, gateway: &str) -> KanbanEffect {
    state.board_in_flight = false;
    state.board_gen = state.board_gen.wrapping_add(1);
    state.pending_board_after_probe = true;
    state.probe_in_flight = true;
    state.probe_gen = state.probe_gen.wrapping_add(1);
    KanbanEffect::Probe { gateway: gateway.to_owned(), generation: state.probe_gen }
}

impl KanbanState {
    pub fn gateway_state(&self, gateway: &str) -> Option<&KanbanGatewayState> { self.gateways.get(gateway) }

    pub fn is_shown(&self, gateway: Option<&str>, connected: bool, paused: bool) -> bool {
        gateway.and_then(|id| self.gateways.get(id)).is_some_and(|s| kanban_shown(s.availability, connected, paused))
    }

    pub fn button_shown(&self, gateway: Option<&str>, connected: bool, paused: bool) -> bool {
        self.is_shown(gateway, connected, paused) || self.needs.total_count() > 0
    }
    pub fn take_needs_diff(&mut self) -> KanbanNeedsDiff { std::mem::take(&mut self.pending_needs_diff) }
    fn push_needs_diff(&mut self, diff: KanbanNeedsDiff) {
        push_unique(&mut self.pending_needs_diff.withdraw, diff.withdraw);
        self.pending_needs_diff.notify.extend(diff.notify);
    }
    pub fn is_viewing_task(&self, gateway: &str, board: &str, task_id: &str) -> bool {
        self.open && self.task.as_ref().is_some_and(|d| d.gateway_id == gateway && d.board.as_deref() == Some(board) && d.current_id() == task_id)
    }
    pub fn can_scan_needs(&self, gateway: &str, connected: bool, paused: bool) -> bool {
        connected && !paused && self.gateways.get(gateway).is_none_or(|g| matches!(g.availability, KanbanAvailability::Unknown | KanbanAvailability::Available))
    }
    pub fn on_gateway_connected(&mut self, gateway: &str) {
        if let Some(s) = self.gateways.get_mut(gateway) && matches!(s.availability, KanbanAvailability::Missing | KanbanAvailability::NoRest) {
            s.availability = KanbanAvailability::Unknown;
        }
    }
    pub fn begin_needs_scan(&mut self, gateway: &str, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !self.can_scan_needs(gateway, connected, paused) { return None; }
        let s = self.gateways.entry(gateway.to_owned()).or_default();
        if s.scan_in_flight { s.rescan_queued = true; return None; }
        (s.scan_gen, s.scan_in_flight) = (s.scan_gen.wrapping_add(1), true);
        let generation = s.scan_gen;
        Some(KanbanEffect::ScanNeeds { gateway: gateway.to_owned(), prior_boards: self.needs.prior_boards(gateway), generation })
    }
    pub fn apply_needs_scan(
        &mut self, gateway: &str, active_gateway: Option<&str>, generation: u64,
        connected: bool, paused: bool, result: Result<Option<KanbanNeedsScan>, KanbanError>,
    ) -> Option<KanbanEffect> {
        let s = self.gateways.get_mut(gateway).filter(|s| s.scan_gen == generation)?;
        s.scan_in_flight = false;
        let queued = std::mem::take(&mut s.rescan_queued);
        if !connected || paused { return None; }
        match result {
            Ok(None) => { self.mark_unavailable(gateway, active_gateway, KanbanAvailability::Missing); None }
            Err(KanbanError::NoRest) => { self.mark_unavailable(gateway, active_gateway, KanbanAvailability::NoRest); None }
            Err(_) => queued.then(|| self.begin_needs_scan(gateway, connected, paused)).flatten(),
            Ok(Some(scan)) => {
                let diff = self.needs.reconcile_gateway(gateway, scan.items, &scan.failed_boards.into_iter().collect());
                self.push_needs_diff(diff);
                queued.then(|| self.begin_needs_scan(gateway, connected, paused)).flatten()
            }
        }
    }

    pub fn close_menus(&mut self) { self.open_menu = None; }
    pub fn toggle_menu(&mut self, menu: KanbanMenu) {
        self.open_menu = (self.open_menu != Some(menu)).then_some(menu);
    }
    fn clear_new_task(&mut self) {
        self.new_task = None;
        if matches!(self.open_menu, Some(KanbanMenu::NewAssignee | KanbanMenu::NewParent)) { self.open_menu = None; }
    }

    /// Esc closes open menus, then confirm/reassign modals, then New task (consumed while submitting), before the task.
    pub fn dismiss_overlay(&mut self) -> bool {
        if self.open_menu.take().is_some() || self.modal.take().is_some() { return true; }
        if let Some(form) = &self.new_task {
            if !form.submitting { self.clear_new_task(); }
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub fn should_poll(
        &self, gateway: Option<&str>, window_active: bool, settings_open: bool,
        connected: bool, paused: bool, viewport_width: f32,
    ) -> bool {
        let Some(state) = gateway.and_then(|id| self.gateways.get(id)) else { return false };
        let board_visible = self.task.is_none() || viewport_width <= 0.0 || kanban_detail_docked(viewport_width);
        self.open && board_visible && window_active && !settings_open
            && kanban_shown(state.availability, connected, paused)
            && !state.board_in_flight && !state.pending_board_after_probe
    }

    pub fn begin_probe(&mut self, gateway: &str, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let state = self.gateways.entry(gateway.to_owned()).or_default();
        state.probe_in_flight = true;
        state.probe_gen = state.probe_gen.wrapping_add(1);
        Some(KanbanEffect::Probe { gateway: gateway.to_owned(), generation: state.probe_gen })
    }

    pub fn on_gateway_switch(&mut self, next_gateway: &str) {
        if self.new_task.as_ref().is_some_and(|f| f.gateway_id != next_gateway && !f.submitting) { self.clear_new_task(); }
    }

    pub fn open_view(&mut self, gateway: &str, connected: bool, paused: bool) -> Option<KanbanEffect> {
        let has_board = self.is_shown(Some(gateway), connected, paused);
        if !has_board && self.needs.total_count() == 0 { return None; }
        self.open = true;
        self.close_menus();
        if self.task.as_ref().is_some_and(|t| t.gateway_id != gateway) || !has_board { self.dismiss_task(); }
        self.on_gateway_switch(gateway);
        if has_board { self.begin_refresh(gateway, false, connected, paused) } else { None }
    }

    pub fn close_view(&mut self) -> bool {
        let was_open = self.open || self.open_menu.is_some() || self.task.is_some() || self.modal.is_some();
        (self.open, self.open_menu, self.modal) = (false, None, None);
        self.dismiss_task();
        was_open
    }

    pub fn begin_refresh(
        &mut self, gateway: &str, manual: bool, connected: bool, paused: bool,
    ) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let state = self.gateways.entry(gateway.to_owned()).or_default();
        if manual {
            (state.refreshing, state.fallback_attempted) = (true, false);
            return Some(start_board_probe(state, gateway));
        }
        if state.availability != KanbanAvailability::Available
            || state.board_in_flight || state.pending_board_after_probe
        {
            return None;
        }
        if state.selected_board.is_none() { Some(start_board_probe(state, gateway)) }
        else { Some(next_board_fetch(state, gateway)) }
    }

    fn refresh_after_write(&mut self, gateway: &str, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let state = self.gateways.get_mut(gateway)?;
        if state.availability != KanbanAvailability::Available { return None; }
        if state.selected_board.is_none() {
            Some(start_board_probe(state, gateway))
        } else {
            state.pending_board_after_probe = false;
            Some(next_board_fetch(state, gateway))
        }
    }

    pub fn select_board(
        &mut self, gateway: &str, slug: Option<String>, connected: bool, paused: bool,
    ) -> Option<KanbanEffect> {
        self.close_menus();
        if !connected || paused { return None; }
        let state = self.gateways.entry(gateway.to_owned()).or_default();
        if state.availability != KanbanAvailability::Available || state.selected_board == slug { return None; }
        (state.selected_board, state.pinned_board) = (slug.clone(), slug);
        (state.board, state.error, state.notice, state.refreshing) = (None, None, None, false);
        (state.fallback_attempted, state.pending_board_after_probe, state.board_in_flight) = (false, false, false);
        let effect = if state.selected_board.is_none() { start_board_probe(state, gateway) }
        else { next_board_fetch(state, gateway) };
        if self.task.as_ref().is_some_and(|t| t.gateway_id == gateway) { self.dismiss_task(); }
        Some(effect)
    }

    pub fn dismiss_board_notice(&mut self, gateway: &str) {
        if let Some(state) = self.gateways.get_mut(gateway) { state.notice = None; }
    }

    pub fn apply_probe(
        &mut self, gateway: &str, active_gateway: Option<&str>, generation: u64,
        result: Result<Option<Vec<KanbanBoardInfo>>, KanbanError>,
    ) -> Option<KanbanEffect> {
        let state = self.gateways.get_mut(gateway)?;
        if state.probe_gen != generation { return None; }
        state.probe_in_flight = false;
        let want_board = std::mem::take(&mut state.pending_board_after_probe);
        match result {
            Ok(None) => { self.mark_unavailable(gateway, active_gateway, KanbanAvailability::Missing); None }
            Ok(Some(boards)) => {
                let boards: Vec<_> = boards.into_iter().filter(|b| !b.archived).collect();
                state.availability = KanbanAvailability::Available;
                if let Some(sel) = &state.selected_board && !boards.iter().any(|b| &b.slug == sel) {
                    (state.selected_board, state.pinned_board, state.board) = (None, None, None);
                }
                (state.boards, state.error) = (boards, None);
                if want_board { Some(next_board_fetch(state, gateway)) } else { state.refreshing = false; None }
            }
            Err(KanbanError::NoRest) => { self.mark_unavailable(gateway, active_gateway, KanbanAvailability::NoRest); None }
            Err(err) => { (state.error, state.refreshing) = (Some(err.message().to_owned()), false); None }
        }
    }

    pub fn apply_board(
        &mut self, gateway: &str, active_gateway: Option<&str>, board_requested: Option<&str>,
        generation: u64, now_ms: i64, result: Result<Option<KanbanBoard>, KanbanError>,
    ) -> Option<KanbanEffect> {
        let state = self.gateways.get_mut(gateway)?;
        if state.board_gen != generation || state.board_request_slug.as_deref() != board_requested { return None; }
        state.board_in_flight = false;
        match result {
            Ok(None) => { self.mark_unavailable(gateway, active_gateway, KanbanAvailability::Missing); None }
            Ok(Some(board)) => {
                let reconcile = board_requested.or(board.board.as_deref()).map(|slug| {
                    let name = state.boards.iter().find(|b| b.slug == slug).map_or(slug, |b| b.name.as_str());
                    (slug.to_owned(), needs_you_from_board_ref(slug, name, &board))
                });
                (state.board, state.pinned_board, state.board_received_at_ms) =
                    (Some(board), board_requested.map(str::to_owned), now_ms);
                (state.error, state.refreshing, state.fallback_attempted) = (None, false, false);
                if let Some((slug, board_needs)) = reconcile {
                    let diff = self.needs.reconcile_board(gateway, &slug, board_needs);
                    self.push_needs_diff(diff);
                }
                None
            }
            Err(KanbanError::NotFound(_)) if state.selected_board.is_some() && !state.fallback_attempted => {
                (state.selected_board, state.pinned_board, state.board, state.error) = (None, None, None, None);
                (state.fallback_attempted, state.refreshing) = (true, true);
                let eff = start_board_probe(state, gateway);
                if self.task.as_ref().is_some_and(|t| t.gateway_id == gateway) { self.dismiss_task(); }
                Some(eff)
            }
            Err(KanbanError::NoRest) => { self.mark_unavailable(gateway, active_gateway, KanbanAvailability::NoRest); None }
            Err(err) => { (state.error, state.refreshing) = (Some(err.message().to_owned()), false); None }
        }
    }

    fn pending_for(&self, gateway: &str, board: &Option<String>, task_id: &str) -> Option<KanbanTaskAction> {
        self.in_flight_task_actions.get(&TaskKey {
            gateway_id: gateway.to_owned(), board: board.clone(), task_id: task_id.to_owned(),
        }).copied()
    }

    fn move_task_stack(&mut self, next: Vec<String>) -> Option<KanbanEffect> {
        let pending = {
            let d = self.task.as_ref()?;
            self.pending_for(&d.gateway_id, &d.board, next.last().map(String::as_str).unwrap_or_default())
        };
        (self.open_menu, self.modal) = (None, None);
        self.task.as_mut()?.reset_for(next, pending);
        self.fetch_current_task()
    }

    fn open_drawer(&mut self, gateway: &str, board: Option<String>, task_id: String, pinned_tap: bool) -> Option<KanbanEffect> {
        let pending_action = self.pending_for(gateway, &board, &task_id);
        (self.open_menu, self.modal) = (None, None);
        self.task = Some(KanbanTaskDrawer {
            gateway_id: gateway.to_owned(), board, stack: vec![task_id], detail: TaskLoadState::Loading,
            generation: 0, pending_action, action_error: None, action_notice: None,
            action_timed_out: false, needs_reload_before_retry: false, comment_draft: String::new(), pinned_tap,
        });
        self.fetch_current_task()
    }

    pub fn open_task(&mut self, gateway: &str, task_id: String, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let board = self.gateways.get(gateway).and_then(KanbanGatewayState::write_board_slug);
        self.open_drawer(gateway, board, task_id, false)
    }

    /// Open a task on its exact board from a notification or Needs-you row; disables K1 fallback (D9).
    pub fn open_pinned_task(&mut self, target: &KanbanTaskTarget, connected: bool, paused: bool) -> Vec<KanbanEffect> {
        if !self.is_shown(Some(&target.gateway), connected, paused) { return Vec::new(); }
        let slug = target.board.trim().to_lowercase();
        let mut effects = Vec::new();
        let board = {
            let Some(s) = self.gateways.get_mut(&target.gateway) else { return Vec::new() };
            let chosen = (!slug.is_empty()).then_some(slug).or_else(|| s.write_board_slug());
            let prev = s.write_board_slug();
            if let Some(ref b) = chosen {
                s.selected_board = s.boards.iter().find(|i| i.slug == *b).map_or_else(|| Some(b.clone()), board_slug_for_selection);
                (s.pinned_board, s.fallback_attempted) = (Some(b.clone()), true);
                if prev.as_deref() != Some(b.as_str()) || s.board.is_none() {
                    (s.board, s.error, s.notice, s.refreshing, s.pending_board_after_probe) = (None, None, None, false, false);
                    effects.push(next_board_fetch(s, &target.gateway));
                }
            }
            chosen
        };
        self.open = true;
        self.on_gateway_switch(&target.gateway);
        if let Some(eff) = self.open_drawer(&target.gateway, board, target.task_id.clone(), true) { effects.insert(0, eff); }
        effects
    }

    pub fn open_linked_task(&mut self, task_id: String, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused || self.task.as_ref()?.current_id() == task_id { return None; }
        let mut next = self.task.as_ref()?.stack.clone();
        next.push(task_id);
        self.move_task_stack(next)
    }

    pub fn close_task(&mut self, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if self.task.as_ref()?.stack.len() <= 1 || !connected || paused {
            self.dismiss_task();
            return None;
        }
        let mut next = self.task.as_ref()?.stack.clone();
        next.pop();
        self.move_task_stack(next)
    }

    pub fn dismiss_task(&mut self) -> bool {
        (self.open_menu, self.modal) = (None, None);
        let had = self.task.take().is_some();
        if had { self.task_gen = self.task_gen.wrapping_add(1); }
        had
    }

    pub fn reload_task(&mut self, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused || self.task.as_ref().is_some_and(|t| t.pending_action.is_some()) { return None; }
        self.fetch_current_task()
    }

    pub fn set_comment_draft(&mut self, text: String) -> bool {
        let Some(d) = self.task.as_mut().filter(|d| d.pending_action.is_none() && d.comment_draft != text) else {
            return false;
        };
        d.comment_draft = text;
        true
    }

    // MARK: - Board writes (New task & Nudge)

    pub fn open_new_task(
        &mut self, gateway: &str, parent: Option<KanbanLinkedTask>, from_triage: bool,
        idempotency_key: String, connected: bool, paused: bool,
    ) -> bool {
        if !connected || paused { return false; }
        let Some(gw) = self.gateways.get(gateway).filter(|g| g.availability == KanbanAvailability::Available) else { return false };
        let pinned = parent.as_ref()
            .and_then(|_| self.task.as_ref().filter(|t| t.gateway_id == gateway).and_then(|t| t.board.clone()))
            .or_else(|| gw.write_board_slug());
        let (assignees, tenants, parent_candidates) = gw.board.as_ref().map_or_else(Default::default, |b| {
            let dedup = |items: &[String]| {
                let mut seen = HashSet::new();
                items.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).filter(|s| seen.insert(*s)).map(str::to_owned).collect()
            };
            let mut seen_ids = HashSet::new();
            let candidates = b.columns.iter().flat_map(|c| &c.cards).filter(|c| seen_ids.insert(c.id.as_str())).map(|c| KanbanLinkedTask {
                id: c.id.clone(), title: Some(if c.title.trim().is_empty() { c.id.clone() } else { c.title.clone() }), status: Some(c.status.clone()),
            }).collect();
            (dedup(&b.assignees), dedup(&b.tenants), candidates)
        });
        let parent_title = parent.as_ref().map(|p| p.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(&p.id).to_owned());
        let parent_id = parent.map(|p| p.id);
        (self.open_menu, self.modal) = (None, None);
        self.new_task = Some(KanbanNewTaskForm {
            gateway_id: gateway.to_owned(), board: pinned, idempotency_key,
            title: String::new(), body: String::new(), assignee: None, tenant: String::new(),
            priority: 0, triage: parent_id.is_none() && from_triage, parent_id, parent_title,
            assignees, tenants, parent_candidates, submitting: false, error: None,
        });
        true
    }
    pub fn update_new_task(&mut self, change: impl FnOnce(&mut KanbanNewTaskForm)) {
        if let Some(form) = &mut self.new_task && !form.submitting { change(form); form.error = None; }
    }
    pub fn dismiss_new_task(&mut self) -> bool {
        if self.new_task.as_ref().is_some_and(|f| !f.submitting) { self.clear_new_task(); true } else { false }
    }
    pub fn submit_new_task(&mut self, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let gw_id = self.new_task.as_ref()?.gateway_id.clone();
        if self.gateways.get(&gw_id).is_none_or(|g| g.availability != KanbanAvailability::Available) { return None; }
        let form = self.new_task.as_mut().filter(|f| f.can_submit())?;
        (form.submitting, form.error, self.open_menu) = (true, None, None);
        let trim = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
        let task = KanbanCreateTask {
            title: form.title.trim().to_owned(), body: (!form.body.trim().is_empty()).then(|| form.body.clone()),
            assignee: form.assignee.as_deref().and_then(trim), tenant: trim(&form.tenant), priority: form.priority,
            parent: form.parent_id.as_deref().and_then(trim), triage: form.triage, idempotency_key: Some(form.idempotency_key.clone()),
        };
        Some(KanbanEffect::Write(Box::new(KanbanWriteRequest { gateway: gw_id, board: form.board.clone(), op: KanbanWriteOp::CreateTask { task } })))
    }
    pub fn begin_nudge(&mut self, gateway: &str, connected: bool, paused: bool) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let state = self.gateways.get_mut(gateway).filter(|s| s.availability == KanbanAvailability::Available && !s.nudging)?;
        let (selected_before, board) = (state.selected_board.clone(), state.write_board_slug());
        (state.nudging, state.notice) = (true, None);
        Some(KanbanEffect::Write(Box::new(KanbanWriteRequest { gateway: gateway.to_owned(), board, op: KanbanWriteOp::Dispatch { selected_before } })))
    }

    // MARK: - Task writes & confirmations

    fn open_task_modal(&mut self, kind: KanbanModalKind) -> bool {
        let Some(d) = self.task.as_ref().filter(|d| d.pending_action.is_none()) else { return false };
        let modal = KanbanModal { gateway_id: d.gateway_id.clone(), kind };
        (self.open_menu, self.modal) = (None, Some(modal));
        true
    }
    pub fn open_stop_confirm(&mut self) -> bool {
        self.task.as_ref().and_then(KanbanTaskDrawer::loaded_task).is_some_and(|t| t.task.status == KANBAN_IN_PROGRESS)
            && self.open_task_modal(KanbanModalKind::ConfirmStopWorker)
    }
    pub fn open_delete_confirm(&mut self) -> bool {
        self.task.as_ref().and_then(KanbanTaskDrawer::loaded_task).is_some_and(|t| t.task.status != KANBAN_IN_PROGRESS)
            && self.open_task_modal(KanbanModalKind::ConfirmDelete)
    }
    pub fn open_reassign_modal(&mut self) -> bool {
        let Some(t) = self.task.as_ref().and_then(KanbanTaskDrawer::loaded_task).map(|d| &d.task) else { return false };
        let acts = kanban_task_actions(&t.status);
        acts.can_reassign && self.open_task_modal(KanbanModalKind::Reassign { current: t.assignee.clone(), running: acts.reassign_requires_stop_confirm })
    }
    pub fn pick_reassign_option(&mut self, chosen: Option<String>, connected: bool, paused: bool) -> Option<KanbanEffect> {
        let modal = self.modal.take()?;
        let KanbanModalKind::Reassign { current, running } = modal.kind else { self.modal = Some(modal); return None; };
        if chosen == current { return None; }
        if running {
            self.modal = Some(KanbanModal { kind: KanbanModalKind::ConfirmRunningReassign { assignee: chosen }, ..modal });
            return None;
        }
        self.begin_reassign(chosen, false, connected, paused)
    }
    pub fn begin_reply(&mut self, action: KanbanTaskAction, c: bool, p: bool) -> Option<KanbanEffect> {
        let body = self.task.as_ref()?.comment_draft.clone();
        if body.trim().is_empty() { return None; }
        self.begin_task_write(action, c, p, |task_id| match action {
            KanbanTaskAction::ReplyAndResume => KanbanWriteOp::ReplyAndResume { task_id, body },
            KanbanTaskAction::RequestChanges => KanbanWriteOp::RequestChanges { task_id, body },
            _ => KanbanWriteOp::AddComment { task_id, body },
        })
    }
    pub fn begin_unblock(&mut self, c: bool, p: bool) -> Option<KanbanEffect> { self.begin_task_write(KanbanTaskAction::Unblock, c, p, |task_id| KanbanWriteOp::Unblock { task_id }) }
    /// Re-read the task before the Approve confirmation modal (D3, M1).
    pub fn begin_approve_check(&mut self, c: bool, p: bool) -> Option<KanbanEffect> {
        self.begin_task_write(KanbanTaskAction::Approve, c, p, |task_id| KanbanWriteOp::ApproveCheck { task_id })
    }
    pub fn begin_approve(&mut self, c: bool, p: bool) -> Option<KanbanEffect> {
        self.modal = None;
        self.begin_task_write(KanbanTaskAction::Approve, c, p, |task_id| KanbanWriteOp::Approve { task_id })
    }
    pub fn begin_reassign(&mut self, assignee: Option<String>, reclaim_first: bool, c: bool, p: bool) -> Option<KanbanEffect> {
        self.modal = None;
        self.begin_task_write(KanbanTaskAction::Reassign, c, p, |task_id| KanbanWriteOp::Reassign { task_id, assignee, reclaim_first })
    }
    pub fn begin_reclaim(&mut self, c: bool, p: bool) -> Option<KanbanEffect> { self.modal = None; self.begin_task_write(KanbanTaskAction::StopWorker, c, p, |task_id| KanbanWriteOp::Reclaim { task_id }) }
    pub fn begin_specify(&mut self, c: bool, p: bool) -> Option<KanbanEffect> { self.begin_task_write(KanbanTaskAction::Specify, c, p, |task_id| KanbanWriteOp::Specify { task_id }) }
    pub fn begin_decompose(&mut self, c: bool, p: bool) -> Option<KanbanEffect> { self.open_menu = None; self.begin_task_write(KanbanTaskAction::Decompose, c, p, |task_id| KanbanWriteOp::Decompose { task_id }) }
    pub fn begin_delete(&mut self, c: bool, p: bool) -> Option<KanbanEffect> {
        self.modal = None;
        if self.task.as_ref()?.loaded_task().is_some_and(|d| d.task.status == KANBAN_IN_PROGRESS) { return None; }
        self.begin_task_write(KanbanTaskAction::Delete, c, p, |task_id| KanbanWriteOp::Delete { task_id })
    }
    fn begin_task_write(&mut self, action: KanbanTaskAction, connected: bool, paused: bool, make_op: impl FnOnce(String) -> KanbanWriteOp) -> Option<KanbanEffect> {
        if !connected || paused { return None; }
        let d = self.task.as_ref()?;
        let retry_blocked = d.needs_reload_before_retry && matches!(action, KanbanTaskAction::Specify | KanbanTaskAction::Decompose);
        let key = d.key();
        if d.pending_action.is_some() || self.in_flight_task_actions.contains_key(&key) || retry_blocked
            || self.gateways.get(&d.gateway_id).is_none_or(|g| g.availability != KanbanAvailability::Available)
        {
            return None;
        }
        let (gateway, board, task_id) = (d.gateway_id.clone(), d.board.clone(), d.current_id().to_owned());
        self.in_flight_task_actions.insert(key, action);
        if let Some(d) = &mut self.task { (d.pending_action, d.action_error, d.action_notice, d.action_timed_out) = (Some(action), None, None, false); }
        Some(KanbanEffect::Write(Box::new(KanbanWriteRequest { gateway, board, op: make_op(task_id) })))
    }

    pub fn apply_write(
        &mut self, request: KanbanWriteRequest, active_gateway: Option<&str>,
        connected: bool, paused: bool, result: Result<KanbanWriteOutcome, KanbanError>,
    ) -> Vec<KanbanEffect> {
        let KanbanWriteRequest { gateway, board, op } = request;
        match op {
            KanbanWriteOp::CreateTask { task } => {
                let key = task.idempotency_key.as_deref();
                match result {
                    Ok(KanbanWriteOutcome::Created(created)) => {
                        if self.new_task.as_ref().is_some_and(|f| key == Some(f.idempotency_key.as_str())) { self.clear_new_task(); }
                        let warning = created.warning.filter(|w| !w.trim().is_empty());
                        if !paused && let Some(w) = &warning && let Some(gw) = self.gateways.get_mut(&gateway) { gw.notice = Some(KanbanBoardNotice::Warning(w.clone())); }
                        if !connected || paused { return Vec::new(); }
                        let mut effects = Vec::new();
                        if let Some(pid) = task.parent.as_deref() && self.task.as_ref().is_some_and(|d| d.gateway_id == gateway && d.board == board && d.current_id() == pid) {
                            effects.push(self.emit_post_write_task_fetch(TaskKey { gateway_id: gateway.clone(), board, task_id: pid.to_owned() }, false, PostWriteKind::ParentReload { warning }));
                        }
                        effects.extend(self.refresh_after_write(&gateway, connected, paused));
                        effects
                    }
                    other => {
                        let (err_msg, no_rest) = match other {
                            Err(err) => (Some(err.message().to_owned()), matches!(err, KanbanError::NoRest)),
                            Ok(_) => (None, false),
                        };
                        if let Some(f) = &mut self.new_task && key == Some(f.idempotency_key.as_str()) { (f.submitting, f.error) = (false, err_msg); }
                        if no_rest { self.mark_unavailable(&gateway, active_gateway, KanbanAvailability::NoRest); }
                        Vec::new()
                    }
                }
            }
            KanbanWriteOp::Dispatch { selected_before } => {
                let (is_ok, no_rest) = (result.is_ok(), matches!(result, Err(KanbanError::NoRest)));
                let notice = match result {
                    Ok(KanbanWriteOutcome::Dispatched(out)) => Some(KanbanBoardNotice::Dispatched(out)),
                    Err(err) => Some(KanbanBoardNotice::Error(err.message().to_owned())),
                    Ok(_) => None,
                };
                if let Some(gw) = self.gateways.get_mut(&gateway) {
                    gw.nudging = false;
                    if !paused && !no_rest && gw.selected_board == selected_before && gw.write_board_slug() == board { gw.notice = notice; }
                }
                if no_rest { self.mark_unavailable(&gateway, active_gateway, KanbanAvailability::NoRest); return Vec::new(); }
                if is_ok { self.refresh_after_write(&gateway, connected, paused).into_iter().collect() } else { Vec::new() }
            }
            op => {
                let (task_id, action) = match op {
                    KanbanWriteOp::AddComment { task_id, .. } => (task_id, KanbanTaskAction::Comment),
                    KanbanWriteOp::Unblock { task_id } => (task_id, KanbanTaskAction::Unblock),
                    KanbanWriteOp::ApproveCheck { task_id } | KanbanWriteOp::Approve { task_id } => (task_id, KanbanTaskAction::Approve),
                    KanbanWriteOp::ReplyAndResume { task_id, .. } => (task_id, KanbanTaskAction::ReplyAndResume),
                    KanbanWriteOp::RequestChanges { task_id, .. } => (task_id, KanbanTaskAction::RequestChanges),
                    KanbanWriteOp::Reassign { task_id, .. } => (task_id, KanbanTaskAction::Reassign),
                    KanbanWriteOp::Reclaim { task_id } => (task_id, KanbanTaskAction::StopWorker),
                    KanbanWriteOp::Specify { task_id } => (task_id, KanbanTaskAction::Specify),
                    KanbanWriteOp::Decompose { task_id } => (task_id, KanbanTaskAction::Decompose),
                    KanbanWriteOp::Delete { task_id } => (task_id, KanbanTaskAction::Delete),
                    KanbanWriteOp::CreateTask { .. } | KanbanWriteOp::Dispatch { .. } => unreachable!(),
                };
                self.apply_task_write(gateway, board, task_id, action, active_gateway, connected, paused, result)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_task_write(
        &mut self, gateway: String, board: Option<String>, task_id: String, action: KanbanTaskAction,
        active_gateway: Option<&str>, connected: bool, paused: bool, result: Result<KanbanWriteOutcome, KanbanError>,
    ) -> Vec<KanbanEffect> {
        let key = TaskKey { gateway_id: gateway.clone(), board: board.clone(), task_id: task_id.clone() };
        let live = connected && !paused && self.gateways.get(&gateway).is_some_and(|g| g.availability == KanbanAvailability::Available);
        match result {
            Err(KanbanError::NoRest) => { self.release_task_action(&key); self.mark_unavailable(&gateway, active_gateway, KanbanAvailability::NoRest); Vec::new() }
            Err(KanbanError::Timeout(msg)) if matches!(action, KanbanTaskAction::Specify | KanbanTaskAction::Decompose) => {
                if live { return self.schedule_post_write_reload(key, &gateway, connected, paused, PostWriteKind::AfterAuxTimeout); }
                self.fail_task(&key, msg, true)
            }
            Err(KanbanError::Conflict(msg)) => {
                if live { return self.schedule_post_write_reload(key, &gateway, connected, paused, PostWriteKind::AfterConflict { message: msg }); }
                self.fail_task(&key, msg, false)
            }
            Err(err) => self.fail_task(&key, err.message().to_owned(), false),
            Ok(KanbanWriteOutcome::Aux(out)) if !out.ok => self.fail_task(&key, out.reason.unwrap_or_default(), false),
            Ok(KanbanWriteOutcome::ApproveChecked(detail)) => {
                let still_review = detail.task.status == "review";
                let status = detail.task.status.clone();
                self.release_task_action(&key);
                if let Some(d) = self.task.as_mut().filter(|d| d.key() == key) {
                    d.detail = TaskLoadState::Loaded(detail);
                    if still_review {
                        (self.open_menu, self.modal) = (None, Some(KanbanModal { gateway_id: gateway.clone(), kind: KanbanModalKind::ConfirmApprove }));
                    } else {
                        d.action_error = Some(format!("This task is now {status} and can no longer be approved."));
                    }
                }
                if !still_review && live { self.refresh_after_write(&gateway, connected, paused).into_iter().collect() } else { Vec::new() }
            }
            Ok(_) if action == KanbanTaskAction::Delete => {
                self.release_task_action(&key);
                let mut effects = Vec::new();
                if let Some(remaining) = self.task.as_ref().filter(|d| d.gateway_id == gateway && d.board == board && d.stack.contains(&task_id)).map(|d| prune_deleted_task_stack(&d.stack, &task_id)) {
                    if remaining.is_empty() { self.dismiss_task(); } else {
                        let next_pending = self.pending_for(&gateway, &board, remaining.last().map(String::as_str).unwrap_or_default());
                        (self.open_menu, self.modal) = (None, None);
                        if let Some(d) = &mut self.task { d.reset_for(remaining, next_pending); }
                        if live { effects.extend(self.fetch_current_task()); }
                    }
                }
                effects.extend(self.refresh_after_write(&gateway, connected, paused));
                effects
            }
            Ok(outcome) => {
                let (notice, error, clear_draft) = match (action, outcome) {
                    (KanbanTaskAction::Specify, KanbanWriteOutcome::Aux(o)) => (Some(KanbanTaskNotice::Specified(o.new_title)), None, false),
                    (KanbanTaskAction::Decompose, KanbanWriteOutcome::Aux(o)) => (Some(KanbanTaskNotice::Decomposed { child_count: o.child_ids.len(), new_title: o.new_title }), None, false),
                    (_, KanbanWriteOutcome::Reply(out)) => (None, (!out.resumed).then_some(out.message).flatten(), out.comment_posted),
                    (KanbanTaskAction::Comment, _) => (None, None, true),
                    _ => (None, None, false),
                };
                if clear_draft && let Some(d) = self.task.as_mut().filter(|d| d.key() == key) { d.comment_draft.clear(); }
                if live { return self.schedule_post_write_reload(key, &gateway, connected, paused, PostWriteKind::SuccessReload { notice, error }); }
                self.release_task_action(&key);
                if let Some(d) = self.task.as_mut().filter(|d| d.key() == key) { (d.action_error, d.action_notice, d.action_timed_out) = (error, notice, false); }
                Vec::new()
            }
        }
    }

    fn fail_task(&mut self, key: &TaskKey, msg: String, need_reload: bool) -> Vec<KanbanEffect> {
        self.release_task_action(key);
        if let Some(d) = self.task.as_mut().filter(|d| &d.key() == key) {
            d.action_error = Some(msg);
            if need_reload { (d.action_timed_out, d.needs_reload_before_retry) = (false, true); }
        }
        Vec::new()
    }

    fn release_task_action(&mut self, key: &TaskKey) {
        self.in_flight_task_actions.remove(key);
        if let Some(d) = self.task.as_mut().filter(|d| &d.key() == key) { d.pending_action = None; }
    }
    fn schedule_post_write_reload(&mut self, key: TaskKey, gateway: &str, connected: bool, paused: bool, kind: PostWriteKind) -> Vec<KanbanEffect> {
        let mut effects = vec![self.emit_post_write_task_fetch(key, true, kind)];
        effects.extend(self.refresh_after_write(gateway, connected, paused));
        effects
    }
    fn emit_post_write_task_fetch(&mut self, target_key: TaskKey, release: bool, kind: PostWriteKind) -> KanbanEffect {
        self.task_gen = self.task_gen.wrapping_add(1);
        let generation = self.task_gen;
        let effect = KanbanEffect::FetchTask { gateway: target_key.gateway_id.clone(), task_id: target_key.task_id.clone(), board: target_key.board.clone(), generation };
        self.post_write_fetches.insert(generation, PostWriteFetch { target_key, release, kind });
        effect
    }

    pub fn apply_task(&mut self, gateway: &str, task_id: &str, generation: u64, result: Result<KanbanTaskDetail, KanbanError>) -> bool {
        if let Some(post) = self.post_write_fetches.remove(&generation) {
            if post.release { self.in_flight_task_actions.remove(&post.target_key); }
            let Some(d) = self.task.as_mut().filter(|d| d.key() == post.target_key) else { return false };
            match post.kind {
                PostWriteKind::SuccessReload { notice, error } => {
                    (d.pending_action, d.action_error, d.action_timed_out) = (None, error, false);
                    match result {
                        Ok(detail) => (d.detail, d.action_notice, d.needs_reload_before_retry) = (TaskLoadState::Loaded(Box::new(detail)), notice, false),
                        Err(err) => d.action_notice = Some(KanbanTaskNotice::SavedRefreshFailed(err.message().to_owned())),
                    }
                }
                PostWriteKind::AfterAuxTimeout => {
                    d.pending_action = None;
                    match result {
                        Ok(detail) => (d.detail, d.action_timed_out, d.needs_reload_before_retry, d.action_error) = (TaskLoadState::Loaded(Box::new(detail)), true, false, None),
                        Err(err) => (d.action_timed_out, d.needs_reload_before_retry, d.action_error) = (false, true, Some(err.message().to_owned())),
                    }
                }
                PostWriteKind::AfterConflict { message } => {
                    (d.pending_action, d.action_error) = (None, Some(message));
                    if let Ok(detail) = result { d.detail = TaskLoadState::Loaded(Box::new(detail)); }
                }
                PostWriteKind::ParentReload { warning } => if let Ok(detail) = result {
                    d.detail = TaskLoadState::Loaded(Box::new(detail));
                    if let Some(w) = warning { d.action_notice = Some(KanbanTaskNotice::Warning(w)); }
                },
            }
            return true;
        }
        let Some(d) = self.task.as_mut().filter(|d| d.generation == generation && d.gateway_id == gateway && d.current_id() == task_id) else { return false };
        match result {
            Ok(detail) => {
                d.detail = TaskLoadState::Loaded(Box::new(detail));
                if d.needs_reload_before_retry { (d.needs_reload_before_retry, d.action_error) = (false, None); }
            }
            Err(KanbanError::NotFound(_)) if d.pinned_tap => d.detail = TaskLoadState::Failed(KANBAN_TASK_UNAVAILABLE.into()),
            Err(err) => d.detail = TaskLoadState::Failed(err.message().to_owned()),
        }
        true
    }

    pub fn on_gateway_inactive(&mut self, gateway: &str, active_gateway: Option<&str>) -> bool {
        if let Some(state) = self.gateways.get_mut(gateway) {
            state.probe_gen = state.probe_gen.wrapping_add(1);
            state.board_gen = state.board_gen.wrapping_add(1);
            state.scan_gen = state.scan_gen.wrapping_add(1);
            (state.probe_in_flight, state.board_in_flight, state.scan_in_flight, state.rescan_queued) = (false, false, false, false);
            (state.refreshing, state.nudging, state.pending_board_after_probe) = (false, false, false);
        }
        push_unique(&mut self.pending_needs_diff.withdraw, self.needs.hide_gateway(gateway));
        if active_gateway != Some(gateway)
            && self.new_task.as_ref().is_some_and(|f| f.gateway_id == gateway && !f.submitting)
        {
            self.clear_new_task();
        }
        self.close_if_affected(gateway, active_gateway)
    }

    pub fn keep_gateways<'a>(&mut self, live: impl IntoIterator<Item = &'a str>, active_gateway: Option<&str>) {
        let keep: HashSet<&str> = live.into_iter().collect();
        let removed: Vec<String> = self.gateways.keys().chain(self.needs.gateways.keys())
            .filter(|id| !keep.contains(id.as_str())).cloned().collect();
        for id in removed { push_unique(&mut self.pending_needs_diff.withdraw, self.needs.forget_gateway(&id)); }
        self.gateways.retain(|id, _| keep.contains(id.as_str()));
        self.in_flight_task_actions.retain(|k, _| keep.contains(k.gateway_id.as_str()));
        self.post_write_fetches.retain(|_, f| keep.contains(f.target_key.gateway_id.as_str()));
        if self.new_task.as_ref().is_some_and(|f| !keep.contains(f.gateway_id.as_str())) { self.clear_new_task(); }
        if let Some(a) = active_gateway.filter(|a| !keep.contains(a)) { self.close_if_affected(a, active_gateway); }
        if self.task.as_ref().is_some_and(|t| !keep.contains(t.gateway_id.as_str())) { self.dismiss_task(); }
    }

    fn fetch_current_task(&mut self) -> Option<KanbanEffect> {
        let drawer = self.task.as_mut()?;
        self.task_gen = self.task_gen.wrapping_add(1);
        (drawer.detail, drawer.generation) = (TaskLoadState::Loading, self.task_gen);
        Some(KanbanEffect::FetchTask {
            gateway: drawer.gateway_id.clone(), task_id: drawer.current_id().to_owned(),
            board: drawer.board.clone(), generation: drawer.generation,
        })
    }

    fn mark_unavailable(&mut self, gateway: &str, active_gateway: Option<&str>, availability: KanbanAvailability) {
        if let Some(state) = self.gateways.get_mut(gateway) {
            let (probe_gen, board_gen, scan_gen) = (state.probe_gen, state.board_gen.wrapping_add(1), state.scan_gen.wrapping_add(1));
            *state = KanbanGatewayState { availability, probe_gen, board_gen, scan_gen, ..Default::default() };
        }
        push_unique(&mut self.pending_needs_diff.withdraw, self.needs.hide_gateway(gateway));
        if self.new_task.as_ref().is_some_and(|f| f.gateway_id == gateway) { self.clear_new_task(); }
        self.close_if_affected(gateway, active_gateway);
    }

    fn close_if_affected(&mut self, gateway: &str, active_gateway: Option<&str>) -> bool {
        if active_gateway == Some(gateway) && self.needs.total_count() == 0 { return self.close_view(); }
        if active_gateway == Some(gateway) { self.open_menu = None; }
        if self.modal.as_ref().is_some_and(|m| m.gateway_id == gateway) { self.modal = None; }
        self.task.as_ref().is_some_and(|t| t.gateway_id == gateway) && self.dismiss_task()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::kanban::{KANBAN_COLUMNS, KanbanColumn, KanbanNeedKind, KanbanTask};

    fn card(id: &str, status: &str, assignee: Option<&str>) -> KanbanCard {
        KanbanCard {
            id: id.into(), title: id.to_uppercase(), status: status.into(),
            assignee: assignee.map(str::to_owned), tenant: None, priority: 0,
            created_at: Some(1_000), started_at: None, current_run_started_at: None,
            completed_at: None, latest_summary: None, block_kind: None, parent_count: 0, child_count: 0,
            comment_count: 0, progress: None, warning_count: 0, warning_severity: None,
        }
    }

    fn board(cards: Vec<KanbanCard>, now: Option<i64>) -> KanbanBoard {
        let mut assignees: Vec<String> = cards.iter().filter_map(|c| c.assignee.clone()).collect();
        assignees.sort();
        assignees.dedup();
        let columns = KANBAN_COLUMNS
            .iter()
            .map(|key| KanbanColumn {
                key: (*key).into(),
                cards: cards.iter().filter(|c| c.status == *key).cloned().collect(),
            })
            .collect();
        KanbanBoard { board: None, columns, tenants: Vec::new(), assignees, latest_event_id: 1, now }
    }

    fn board_info(slug: &str, name: &str, current: bool) -> KanbanBoardInfo {
        KanbanBoardInfo { slug: slug.into(), name: name.into(), description: None, current, archived: false, total: 2, counts: None }
    }

    fn detail_with_status(id: &str, title: &str, status: &str, assignee: Option<&str>) -> KanbanTaskDetail {
        KanbanTaskDetail {
            task: KanbanTask {
                id: id.into(), title: title.into(), body: Some(format!("Body of {id}")),
                status: status.into(), assignee: assignee.map(str::to_owned), tenant: None, priority: 0,
                created_by: None, created_at: Some(1_000), started_at: None,
                current_run_started_at: None, completed_at: None, latest_summary: None,
                result: None, block_kind: None, last_failure_error: None,
                warning_count: 0, warning_severity: None,
            },
            comments: Vec::new(), parents: Vec::new(), children: Vec::new(),
            child_results: Vec::new(), runs: Vec::new(), attachments: Vec::new(),
        }
    }

    fn detail(id: &str, title: &str) -> KanbanTaskDetail {
        detail_with_status(id, title, "ready", None)
    }

    /// Drive a probe -> fetch-board round-trip when following the current board.
    fn resolve_board_fetch(
        state: &mut KanbanState, gw: &str, boards: Vec<KanbanBoardInfo>, effect: Option<KanbanEffect>,
    ) -> (Option<String>, u64) {
        match effect {
            Some(KanbanEffect::Probe { generation, .. }) => {
                let Some(KanbanEffect::FetchBoard { board, generation, .. }) =
                    state.apply_probe(gw, Some(gw), generation, Ok(Some(boards)))
                else { panic!("expected FetchBoard after Probe") };
                (board, generation)
            }
            Some(KanbanEffect::FetchBoard { board, generation, .. }) => (board, generation),
            other => panic!("unexpected effect: {other:?}"),
        }
    }

    #[test]
    fn lanes_follow_board_assignees_then_others_sorted_then_unassigned() {
        let cards = vec![
            card("a", "running", Some("reviewer")),
            card("b", "running", Some("coder")),
            card("c", "running", None),
            card("d", "running", Some("zeta")),
            card("e", "running", Some("coder")),
            card("f", "running", Some("alpha")),
            card("g", "running", Some("   ")),
        ];
        let lanes = kanban_lanes(
            &cards,
            &["coder".into(), "ops".into(), "reviewer".into(), "coder".into()],
        );
        let names: Vec<Option<&str>> = lanes.iter().map(|l| l.assignee.as_deref()).collect();
        assert_eq!(names, [Some("coder"), Some("reviewer"), Some("alpha"), Some("zeta"), None]);
        let coder_ids: Vec<&str> = lanes[0].cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(coder_ids, ["b", "e"]);
        let unassigned_ids: Vec<&str> = lanes.last().unwrap().cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(unassigned_ids, ["c", "g"]);
        assert!(kanban_lanes(&[], &["coder".into()]).is_empty());
    }

    #[test]
    fn running_card_timer_uses_gateway_clock_and_formats_duration() {
        let b = board(vec![], Some(10_000));
        let mut c = card("r", "running", Some("coder"));
        c.started_at = Some(9_000);
        c.current_run_started_at = Some(9_900);
        assert_eq!(kanban_run_seconds(&c, &b, 50_000, 57_500), Some(107));

        let mut no_current = c.clone();
        no_current.current_run_started_at = None;
        assert_eq!(kanban_run_seconds(&no_current, &b, 50_000, 57_500), Some(1_007));

        let mut done = c.clone();
        done.status = "done".into();
        assert_eq!(kanban_run_seconds(&done, &b, 50_000, 57_500), None);

        let mut no_start = no_current.clone();
        no_start.started_at = None;
        assert_eq!(kanban_run_seconds(&no_start, &b, 50_000, 57_500), None);

        let mut no_now = b.clone();
        no_now.now = None;
        assert_eq!(kanban_run_seconds(&c, &no_now, 0, 10_000_000), Some(100));

        let mut future = c.clone();
        future.current_run_started_at = Some(20_000);
        assert_eq!(kanban_run_seconds(&future, &b, 50_000, 57_500), Some(0));

        assert_eq!(format_kanban_duration(-5), "0:00");
        assert_eq!(format_kanban_duration(107), "1:47");
        assert_eq!(format_kanban_duration(3_599), "59:59");
        assert_eq!(format_kanban_duration(3_600), "1:00:00");
        assert_eq!(format_kanban_duration(100_000), "27:46:40");
        assert_eq!(kanban_open_run_seconds(0, 50_000), None);
        assert_eq!(kanban_open_run_seconds(95, 100_000), Some(5));
        assert_eq!(format_attachment_size(512), "512 B");
        assert_eq!(format_attachment_size(2048), "2.0 KB");
        assert_eq!(format_attachment_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn detail_docking_and_labels_follow_spec() {
        assert!(!kanban_detail_docked(820.0));
        assert!(!kanban_detail_docked(1067.0));
        assert!(kanban_detail_docked(1068.0));
        assert!(kanban_detail_docked(1080.0));
        assert_eq!(kanban_status_label("running"), "In progress");
        assert_eq!(kanban_status_label("scheduled"), "Scheduled");
        assert_eq!(kanban_status_label("review"), "Review");
        assert_eq!(kanban_status_label("custom"), "custom");
        let boards = vec![board_info("def", "Default", true), board_info("lab", "Lab", false)];
        assert_eq!(board_slug_for_selection(&boards[0]), None);
        assert_eq!(board_slug_for_selection(&boards[1]).as_deref(), Some("lab"));
        assert_eq!(active_board_name(&boards, None), "Default");
        assert_eq!(active_board_name(&boards, Some("lab")), "Lab");
    }

    #[test]
    fn probe_availability_handles_present_empty_missing_norest_and_transient_error() {
        let mut state = KanbanState::default();
        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g1", true, false) else { panic!() };
        assert_eq!(state.apply_probe("g1", Some("g1"), generation, Ok(Some(vec![]))), None);
        assert!(state.is_shown(Some("g1"), true, false));
        assert!(!state.is_shown(Some("g1"), false, false));
        assert!(!state.is_shown(Some("g1"), true, true));

        assert!(state.open_view("g1", true, false).is_some());
        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g1", true, false) else { panic!() };
        state.apply_probe("g1", Some("g1"), generation, Ok(None));
        assert_eq!(state.gateway_state("g1").unwrap().availability, KanbanAvailability::Missing);
        assert!(!state.open);

        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g2", true, false) else { panic!() };
        state.apply_probe("g2", Some("g2"), generation, Err(KanbanError::NoRest));
        assert_eq!(state.gateway_state("g2").unwrap().availability, KanbanAvailability::NoRest);
        assert_eq!(state.gateway_state("g2").unwrap().error, None);

        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g3", true, false) else { panic!() };
        state.apply_probe("g3", Some("g3"), generation, Err(KanbanError::Other("timeout".into())));
        assert_eq!(state.gateway_state("g3").unwrap().availability, KanbanAvailability::Unknown);
        assert_eq!(state.gateway_state("g3").unwrap().error.as_deref(), Some("timeout"));
        assert!(!state.is_shown(Some("g3"), true, false));

        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g3", true, false) else { panic!() };
        assert_eq!(state.apply_probe("g3", Some("g3"), generation, Ok(Some(vec![]))), None);
        assert_eq!(state.gateway_state("g3").unwrap().error, None);
        assert!(state.is_shown(Some("g3"), true, false));
    }

    #[test]
    fn board_switch_drops_stale_reads_and_named_404_falls_back_once_to_current() {
        let mut state = KanbanState::default();
        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g1", true, false) else { panic!() };
        let boards = vec![board_info("default", "Default", true), board_info("research", "Research", false)];
        state.apply_probe("g1", Some("g1"), generation, Ok(Some(boards.clone())));

        let open_eff = state.open_view("g1", true, false);
        let (cur_slug, g_cur) = resolve_board_fetch(&mut state, "g1", boards.clone(), open_eff);
        assert_eq!(cur_slug.as_deref(), Some("default"));
        state.open_menu = Some(KanbanMenu::Board);
        assert_eq!(state.select_board("g1", None, true, false), None);
        assert_eq!(state.open_menu, None);
        let _ = state.open_task("g1", "t1".into(), true, false);
        let Some(KanbanEffect::FetchBoard { board: req_board, generation: g_res, .. }) =
            state.select_board("g1", Some("research".into()), true, false)
        else { panic!() };
        assert_eq!(req_board.as_deref(), Some("research"));
        assert!(state.task.is_none());

        state.apply_board("g1", Some("g1"), Some("default"), g_cur, 1_000, Ok(Some(board(vec![card("old", "todo", None)], Some(100)))));
        assert!(state.gateway_state("g1").unwrap().board.is_none());

        let Some(KanbanEffect::Probe { generation: fb_probe, .. }) = state.apply_board(
            "g1", Some("g1"), Some("research"), g_res, 2_000,
            Err(KanbanError::NotFound("board 'research' does not exist".into())),
        ) else { panic!() };
        assert_eq!(state.gateway_state("g1").unwrap().selected_board, None);

        let Some(KanbanEffect::FetchBoard { board: fb_board, generation: g_fb, .. }) = state.apply_probe(
            "g1", Some("g1"), fb_probe, Ok(Some(vec![board_info("default", "Default", true)])),
        ) else { panic!() };
        assert_eq!(fb_board.as_deref(), Some("default"));
        let current = board(vec![card("t_live", "running", Some("coder"))], Some(500));
        state.apply_board("g1", Some("g1"), Some("default"), g_fb, 3_000, Ok(Some(current.clone())));
        assert_eq!(state.gateway_state("g1").unwrap().board, Some(current));
        assert_eq!(state.gateway_state("g1").unwrap().pinned_board.as_deref(), Some("default"));
    }

    #[test]
    fn transient_board_error_keeps_last_good_board_and_missing_plugin_closes_view() {
        let mut state = KanbanState::default();
        let boards = vec![board_info("default", "Default", true)];
        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g1", true, false) else { panic!() };
        state.apply_probe("g1", Some("g1"), generation, Ok(Some(boards.clone())));
        let eff = state.open_view("g1", true, false);
        let (slug, generation) = resolve_board_fetch(&mut state, "g1", boards.clone(), eff);
        let good = board(vec![card("c1", "ready", None)], Some(500));
        state.apply_board("g1", Some("g1"), slug.as_deref(), generation, 1_000, Ok(Some(good.clone())));

        let eff = state.begin_refresh("g1", false, true, false);
        let (slug, generation) = resolve_board_fetch(&mut state, "g1", boards.clone(), eff);
        state.apply_board("g1", Some("g1"), slug.as_deref(), generation, 2_000, Err(KanbanError::Other("reset by peer".into())));
        let gw = state.gateway_state("g1").unwrap();
        assert_eq!(gw.board, Some(good));
        assert_eq!(gw.error.as_deref(), Some("reset by peer"));
        assert!(state.open);

        let eff = state.begin_refresh("g1", false, true, false);
        let (slug, generation) = resolve_board_fetch(&mut state, "g1", boards, eff);
        state.apply_board("g1", Some("g1"), slug.as_deref(), generation, 3_000, Ok(None));
        assert_eq!(state.gateway_state("g1").unwrap().availability, KanbanAvailability::Missing);
        assert!(!state.open);
    }

    #[test]
    fn should_poll_enforces_every_lifecycle_and_visibility_gate() {
        let mut state = KanbanState::default();
        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g1", true, false) else { panic!() };
        state.apply_probe("g1", Some("g1"), generation, Ok(Some(vec![])));
        assert!(!state.should_poll(Some("g1"), true, false, true, false, 1280.0));

        let eff = state.open_view("g1", true, false);
        assert!(!state.should_poll(Some("g1"), true, false, true, false, 1280.0));
        let (slug, generation) = resolve_board_fetch(&mut state, "g1", vec![], eff);
        assert!(!state.should_poll(Some("g1"), true, false, true, false, 1280.0));

        state.apply_board("g1", Some("g1"), slug.as_deref(), generation, 1_000, Ok(Some(board(vec![], None))));
        assert!(state.should_poll(Some("g1"), true, false, true, false, 1280.0));
        assert!(!state.should_poll(Some("g1"), false, false, true, false, 1280.0));
        assert!(!state.should_poll(Some("g1"), true, true, true, false, 1280.0));
        assert!(!state.should_poll(Some("g1"), true, false, false, false, 1280.0));
        assert!(!state.should_poll(Some("g1"), true, false, true, true, 1280.0));

        let _ = state.open_task("g1", "t1".into(), true, false);
        assert!(state.should_poll(Some("g1"), true, false, true, false, 1280.0));
        assert!(!state.should_poll(Some("g1"), true, false, true, false, 900.0));
    }

    #[test]
    fn task_stack_opens_linked_tasks_keeps_back_on_404_and_drops_stale_replies() {
        let mut state = KanbanState::default();
        let Some(KanbanEffect::FetchTask { generation: g1, .. }) = state.open_task("g1", "t1".into(), true, false) else { panic!() };
        assert!(state.apply_task("g1", "t1", g1, Ok(detail("t1", "First"))));
        assert_eq!(state.open_linked_task("t1".into(), true, false), None);

        let Some(KanbanEffect::FetchTask { generation: g2, .. }) = state.open_linked_task("t2".into(), true, false) else { panic!() };
        assert!(!state.apply_task("g1", "t1", g1, Ok(detail("t1", "Stale"))));
        assert!(state.apply_task("g1", "t2", g2, Ok(detail("t2", "Second"))));

        let Some(KanbanEffect::FetchTask { generation: g3, .. }) = state.open_linked_task("gone".into(), true, false) else { panic!() };
        assert!(state.apply_task("g1", "gone", g3, Err(KanbanError::NotFound("task gone not found".into()))));
        assert_eq!(state.task.as_ref().unwrap().stack, ["t1", "t2", "gone"]);
        assert!(matches!(state.task.as_ref().unwrap().detail, TaskLoadState::Failed(ref m) if m.contains("gone")));

        let Some(KanbanEffect::FetchTask { task_id, generation: g_back, .. }) = state.close_task(true, false) else { panic!() };
        assert_eq!(task_id, "t2");
        assert!(state.apply_task("g1", "t2", g_back, Ok(detail("t2", "Second"))));
        assert!(matches!(state.close_task(true, false), Some(KanbanEffect::FetchTask { ref task_id, .. }) if task_id == "t1"));
        assert_eq!(state.close_task(true, false), None);
        assert!(state.task.is_none());
    }

    #[test]
    fn pause_and_gateway_removal_close_view_and_preserve_per_gateway_cache() {
        let mut state = KanbanState::default();
        for gw in ["g1", "g2"] {
            let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe(gw, true, false) else { panic!() };
            state.apply_probe(gw, Some(gw), generation, Ok(Some(vec![
                board_info("default", "Default", true),
                board_info("ops", "Ops", false),
            ])));
        }
        let _ = state.select_board("g1", Some("ops".into()), true, false);
        let _ = state.open_view("g1", true, false);
        let Some(KanbanEffect::FetchTask { generation: task_gen, .. }) = state.open_task("g1", "same_id".into(), true, false) else { panic!() };

        assert!(state.on_gateway_inactive("g1", Some("g1")));
        assert!(!state.open && state.task.is_none());
        assert!(!state.apply_task("g1", "same_id", task_gen, Ok(detail("same_id", "Late"))));
        assert_eq!(state.gateway_state("g1").unwrap().selected_board.as_deref(), Some("ops"));
        assert_eq!(state.gateway_state("g2").unwrap().selected_board, None);
        assert!(state.begin_probe("g1", true, true).is_none());
        assert!(state.begin_refresh("g1", true, true, true).is_none());
        assert!(state.open_task("g1", "same_id".into(), true, true).is_none());

        state.keep_gateways(["g2"], Some("g2"));
        assert!(state.gateway_state("g1").is_none());
        assert!(state.gateway_state("g2").is_some());
    }

    fn ready_state_with_board(boards: Vec<KanbanBoardInfo>, cards: Vec<KanbanCard>) -> KanbanState {
        let mut state = KanbanState::default();
        let Some(KanbanEffect::Probe { generation, .. }) = state.begin_probe("g1", true, false) else { panic!() };
        state.apply_probe("g1", Some("g1"), generation, Ok(Some(boards.clone())));
        let eff = state.open_view("g1", true, false);
        let (slug, generation) = resolve_board_fetch(&mut state, "g1", boards, eff);
        state.apply_board("g1", Some("g1"), slug.as_deref(), generation, 1_000, Ok(Some(board(cards, Some(500)))));
        state
    }

    #[test]
    fn task_action_rules_and_delete_stack_pruning_match_spec() {
        let triage = kanban_task_actions("triage");
        assert_eq!(triage.primary, Some(KanbanTaskAction::Specify));
        assert!(triage.can_decompose && triage.can_reassign && triage.can_delete && !triage.delete_blocked_by_running);

        for status in ["blocked", "scheduled"] {
            let act = kanban_task_actions(status);
            assert_eq!(act.primary, Some(KanbanTaskAction::Unblock), "{status}");
            assert!(act.can_reassign && act.can_delete && !act.can_decompose);
        }

        let running = kanban_task_actions("running");
        assert_eq!(running.primary, Some(KanbanTaskAction::StopWorker));
        assert!(running.can_reassign && running.reassign_requires_stop_confirm);
        assert!(!running.can_delete && running.delete_blocked_by_running);

        for status in ["done", "archived"] {
            let act = kanban_task_actions(status);
            assert_eq!(act.primary, None, "{status}");
            assert!(!act.can_reassign && act.can_delete && act.can_add_child);
        }

        let todo = kanban_task_actions("todo");
        assert_eq!(todo.primary, None);
        assert!(todo.can_reassign && !todo.reassign_requires_stop_confirm && todo.can_delete);

        assert!(prune_deleted_task_stack(&["a".into()], "a").is_empty());
        assert_eq!(prune_deleted_task_stack(&["a".into(), "b".into()], "b"), ["a"]);
        assert_eq!(prune_deleted_task_stack(&["a".into(), "b".into(), "a".into()], "a"), ["b"]);
        assert_eq!(prune_deleted_task_stack(&["a".into(), "b".into(), "c".into(), "b".into()], "c"), ["a", "b"]);
    }

    #[test]
    fn new_task_pins_slug_triage_only_from_triage_reuses_key_and_shows_warning() {
        let boards = vec![board_info("default", "Default", true), board_info("research", "Research", false)];
        let mut state = ready_state_with_board(boards, vec![card("t1", "todo", Some("coder"))]);
        assert_eq!(state.gateway_state("g1").unwrap().pinned_board.as_deref(), Some("default"));

        // From board header -> triage OFF.
        assert!(state.open_new_task("g1", None, false, "key-1".into(), true, false));
        assert!(!state.new_task.as_ref().unwrap().triage);
        assert_eq!(state.new_task.as_ref().unwrap().board.as_deref(), Some("default"));
        assert!(!state.new_task.as_ref().unwrap().can_submit());
        assert_eq!(state.submit_new_task(true, false), None);
        assert!(state.dismiss_new_task());

        // From Triage column -> triage ON, unless a parent is set.
        assert!(state.open_new_task("g1", Some(KanbanLinkedTask { id: "t1".into(), title: Some("T1".into()), status: None }), true, "key-child".into(), true, false));
        assert!(!state.new_task.as_ref().unwrap().triage);
        assert!(state.dismiss_new_task());

        assert!(state.open_new_task("g1", None, true, "key-2".into(), true, false));
        assert!(state.new_task.as_ref().unwrap().triage);
        state.update_new_task(|f| {
            f.title = "  Ship K2  ".into();
            f.assignee = Some("coder".into());
            f.tenant = " acme ".into();
            f.priority = 2;
        });
        assert!(state.new_task.as_ref().unwrap().can_submit());

        // Failed create keeps draft + idempotency key and clears submitting.
        let Some(KanbanEffect::Write(req1)) = state.submit_new_task(true, false) else { panic!() };
        assert!(state.new_task.as_ref().unwrap().submitting);
        assert!(!state.dismiss_new_task());
        let follow = state.apply_write(*req1.clone(), Some("g1"), true, false, Err(KanbanError::Other("offline".into())));
        assert!(follow.is_empty());
        let form = state.new_task.as_ref().unwrap();
        assert!(!form.submitting);
        assert_eq!(form.idempotency_key, "key-2");
        assert_eq!(form.title, "  Ship K2  ");
        assert_eq!(form.error.as_deref(), Some("offline"));

        // Retry reuses exact idempotency key; success closes form, surfaces warning, refreshes board.
        let Some(KanbanEffect::Write(req2)) = state.submit_new_task(true, false) else { panic!() };
        assert_eq!(req1.board.as_deref(), Some("default"));
        assert_eq!(req2, req1);
        let follow = state.apply_write(
            *req2, Some("g1"), true, false,
            Ok(KanbanWriteOutcome::Created(KanbanCreatedTask {
                task_id: "t_new".into(), status: Some("triage".into()), warning: Some("No dispatcher running".into()),
            })),
        );
        assert!(state.new_task.is_none());
        assert_eq!(state.gateway_state("g1").unwrap().notice, Some(KanbanBoardNotice::Warning("No dispatcher running".into())));
        assert!(matches!(follow.as_slice(), [KanbanEffect::Probe { .. }]));
    }

    #[test]
    fn task_writes_pin_slug_lock_in_flight_keep_draft_on_error_and_refresh_after_write() {
        let boards = vec![board_info("default", "Default", true)];
        let mut state = ready_state_with_board(boards, vec![card("t_blk", "blocked", Some("coder"))]);
        let Some(KanbanEffect::FetchTask { board: task_board, generation: g_open, .. }) =
            state.open_task("g1", "t_blk".into(), true, false)
        else { panic!() };
        assert_eq!(task_board.as_deref(), Some("default"));
        assert!(state.apply_task("g1", "t_blk", g_open, Ok(detail_with_status("t_blk", "Need key", "blocked", Some("coder")))));

        // Whitespace-only comment produces no effect.
        state.set_comment_draft("   \n\t ".into());
        assert!(!state.task.as_ref().unwrap().can_send_comment());
        assert_eq!(state.begin_reply(KanbanTaskAction::Comment, true, false), None);

        // Failed comment preserves draft and shows server message.
        state.set_comment_draft("Check logs".into());
        let Some(KanbanEffect::Write(req)) = state.begin_reply(KanbanTaskAction::Comment, true, false) else { panic!() };
        assert_eq!(req.board.as_deref(), Some("default"));
        assert_eq!(state.task.as_ref().unwrap().pending_action, Some(KanbanTaskAction::Comment));
        assert!(state.apply_write(*req, Some("g1"), true, false, Err(KanbanError::Other("comment rejected".into()))).is_empty());
        assert_eq!(state.task.as_ref().unwrap().comment_draft, "Check logs");
        assert_eq!(state.task.as_ref().unwrap().action_error.as_deref(), Some("comment rejected"));
        assert_eq!(state.task.as_ref().unwrap().pending_action, None);

        // Succeeded comment clears draft and reloads task + refreshes board.
        let Some(KanbanEffect::Write(req)) = state.begin_reply(KanbanTaskAction::Comment, true, false) else { panic!() };
        // Competing write blocked while in flight.
        assert_eq!(state.begin_unblock(true, false), None);
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        assert_eq!(state.task.as_ref().unwrap().comment_draft, "");
        assert_eq!(follow.len(), 2);
        let KanbanEffect::FetchTask { generation: g_reload, board: reload_board, .. } = &follow[0] else { panic!() };
        assert_eq!(reload_board.as_deref(), Some("default"));
        assert!(matches!(follow[1], KanbanEffect::Probe { .. }));
        // If reload fails after save, keep detail and report SavedRefreshFailed.
        assert!(state.apply_task("g1", "t_blk", *g_reload, Err(KanbanError::Other("transient".into()))));
        assert_eq!(state.task.as_ref().unwrap().pending_action, None);
        assert_eq!(
            state.task.as_ref().unwrap().action_notice,
            Some(KanbanTaskNotice::SavedRefreshFailed("transient".into())),
        );
        assert!(state.task.as_ref().unwrap().loaded_task().is_some());

        // 409 conflict triggers refresh of task + board while surfacing server detail.
        let Some(KanbanEffect::Write(req)) = state.begin_unblock(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), true, false, Err(KanbanError::Conflict("parent p1 still open".into())));
        assert_eq!(follow.len(), 2);
        let KanbanEffect::FetchTask { generation: g_c, .. } = &follow[0] else { panic!() };
        assert!(state.apply_task("g1", "t_blk", *g_c, Ok(detail_with_status("t_blk", "Need key", "blocked", Some("coder")))));
        assert_eq!(state.task.as_ref().unwrap().action_error.as_deref(), Some("parent p1 still open"));
        assert_eq!(state.task.as_ref().unwrap().pending_action, None);
    }

    #[test]
    fn specify_decompose_refusal_timeout_refresh_and_failed_timeout_recovery_block_retry_until_reload() {
        let boards = vec![board_info("default", "Default", true)];
        let mut state = ready_state_with_board(boards, vec![card("t_tri", "triage", None)]);
        let Some(KanbanEffect::FetchTask { generation: g_open, .. }) = state.open_task("g1", "t_tri".into(), true, false) else { panic!() };
        state.apply_task("g1", "t_tri", g_open, Ok(detail_with_status("t_tri", "Idea", "triage", None)));

        // Non-OK refusal shows reason inline without refresh.
        let Some(KanbanEffect::Write(req)) = state.begin_specify(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Aux(KanbanAuxOutcome {
            ok: false, task_id: "t_tri".into(), reason: Some("aux model not configured".into()),
            new_title: None, fanout: false, child_ids: vec![],
        })));
        assert!(follow.is_empty());
        assert_eq!(state.task.as_ref().unwrap().action_error.as_deref(), Some("aux model not configured"));

        // Timeout refreshes task & board; when refresh fails, report failure and block retry until manual reload succeeds.
        let Some(KanbanEffect::Write(req)) = state.begin_specify(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), true, false, Err(KanbanError::Timeout("HTTP".into())));
        assert_eq!(follow.len(), 2);
        let KanbanEffect::FetchTask { generation: g_to, .. } = &follow[0] else { panic!() };
        assert!(state.apply_task("g1", "t_tri", *g_to, Err(KanbanError::Other("gateway unreachable".into()))));
        let d = state.task.as_ref().unwrap();
        assert_eq!(d.pending_action, None);
        assert!(!d.action_timed_out);
        assert!(d.needs_reload_before_retry);
        assert!(format_task_error(d).unwrap().contains("gateway unreachable"));

        // Both Specify and Decompose stay blocked until manual reload succeeds.
        assert_eq!(state.begin_specify(true, false), None);
        assert_eq!(state.begin_decompose(true, false), None);
        let Some(KanbanEffect::FetchTask { generation: g_fail_reload, .. }) = state.reload_task(true, false) else { panic!() };
        state.apply_task("g1", "t_tri", g_fail_reload, Err(KanbanError::Other("still down".into())));
        assert!(state.task.as_ref().unwrap().needs_reload_before_retry);
        assert_eq!(state.begin_specify(true, false), None);

        let Some(KanbanEffect::FetchTask { generation: g_ok_reload, .. }) = state.reload_task(true, false) else { panic!() };
        state.apply_task("g1", "t_tri", g_ok_reload, Ok(detail_with_status("t_tri", "Idea", "triage", None)));
        assert!(!state.task.as_ref().unwrap().needs_reload_before_retry);
        assert_eq!(state.task.as_ref().unwrap().action_error, None);

        // Timeout whose refresh SUCCEEDS allows retry and sets action_timed_out.
        let Some(KanbanEffect::Write(req)) = state.begin_specify(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), true, false, Err(KanbanError::Timeout("HTTP".into())));
        let KanbanEffect::FetchTask { generation: g_to2, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_tri", *g_to2, Ok(detail_with_status("t_tri", "Idea", "triage", None)));
        assert!(state.task.as_ref().unwrap().action_timed_out);
        assert!(!state.task.as_ref().unwrap().needs_reload_before_retry);

        // Decompose fanout surfaces child count notice.
        let Some(KanbanEffect::Write(req)) = state.begin_decompose(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Aux(KanbanAuxOutcome {
            ok: true, task_id: "t_tri".into(), reason: None, new_title: None, fanout: true,
            child_ids: vec!["c1".into(), "c2".into()],
        })));
        let KanbanEffect::FetchTask { generation: g_dec, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_tri", *g_dec, Ok(detail_with_status("t_tri", "Idea", "ready", None)));
        assert_eq!(
            state.task.as_ref().unwrap().action_notice,
            Some(KanbanTaskNotice::Decomposed { child_count: 2, new_title: None }),
        );
        assert_eq!(format_task_notice(state.task.as_ref().unwrap().action_notice.as_ref().unwrap()), "Created 2 subtasks.");
    }

    #[test]
    fn running_task_reassign_confirm_delete_stack_pop_and_nudge_follow_spec() {
        let boards = vec![board_info("default", "Default", true), board_info("research", "Research", false)];
        let mut state = ready_state_with_board(boards, vec![card("t_run", "running", Some("coder"))]);
        let Some(KanbanEffect::FetchTask { generation: g1, .. }) = state.open_task("g1", "t_run".into(), true, false) else { panic!() };
        state.apply_task("g1", "t_run", g1, Ok(detail_with_status("t_run", "Build", "running", Some("coder"))));

        // Delete is refused while running.
        assert!(!state.open_delete_confirm());
        assert_eq!(state.begin_delete(true, false), None);

        // Reassign on running task requires Stop-and-Reassign confirmation and sends reclaim_first = true.
        assert!(state.open_reassign_modal());
        assert_eq!(state.pick_reassign_option(Some("coder".into()), true, false), None);
        assert!(state.modal.is_none());

        assert!(state.open_reassign_modal());
        assert_eq!(state.pick_reassign_option(Some("reviewer".into()), true, false), None);
        assert!(matches!(
            state.modal.as_ref().map(|m| &m.kind),
            Some(KanbanModalKind::ConfirmRunningReassign { assignee: Some(a) }) if a == "reviewer"
        ));
        let Some(KanbanEffect::Write(req)) = state.begin_reassign(Some("reviewer".into()), true, true, false) else { panic!() };
        assert_eq!(req.op, KanbanWriteOp::Reassign { task_id: "t_run".into(), assignee: Some("reviewer".into()), reclaim_first: true });
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        let KanbanEffect::FetchTask { generation: g_r, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_run", *g_r, Ok(detail_with_status("t_run", "Build", "ready", Some("reviewer"))));

        // Non-running reassign sends reclaim_first = false directly without extra confirm.
        assert!(state.open_reassign_modal());
        let Some(KanbanEffect::Write(req)) = state.pick_reassign_option(None, true, false) else { panic!() };
        assert_eq!(req.op, KanbanWriteOp::Reassign { task_id: "t_run".into(), assignee: None, reclaim_first: false });
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        let KanbanEffect::FetchTask { generation: g_u, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_run", *g_u, Ok(detail_with_status("t_run", "Build", "ready", None)));

        // Switch to research board, open nested stack r1 -> r2; deleting r2 pops back to r1; deleting r1 closes detail.
        let Some(KanbanEffect::FetchBoard { generation: g_res, .. }) = state.select_board("g1", Some("research".into()), true, false) else { panic!() };
        state.apply_board("g1", Some("g1"), Some("research"), g_res, 2_000, Ok(Some(board(vec![card("r1", "ready", None)], None))));
        let Some(KanbanEffect::FetchTask { generation: g_r1, .. }) = state.open_task("g1", "r1".into(), true, false) else { panic!() };
        state.apply_task("g1", "r1", g_r1, Ok(detail("r1", "Root")));
        let Some(KanbanEffect::FetchTask { generation: g_r2, .. }) = state.open_linked_task("r2".into(), true, false) else { panic!() };
        state.apply_task("g1", "r2", g_r2, Ok(detail("r2", "Child")));
        assert_eq!(state.task.as_ref().unwrap().stack, ["r1", "r2"]);

        let Some(KanbanEffect::Write(req)) = state.begin_delete(true, false) else { panic!() };
        assert_eq!(req.board.as_deref(), Some("research"));
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        assert_eq!(state.task.as_ref().unwrap().stack, ["r1"]);
        assert!(matches!(follow[0], KanbanEffect::FetchTask { ref task_id, .. } if task_id == "r1"));
        let KanbanEffect::FetchTask { generation: g_back, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "r1", *g_back, Ok(detail("r1", "Root")));

        let Some(KanbanEffect::Write(req)) = state.begin_delete(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        assert!(state.task.is_none());
        assert!(matches!(follow.as_slice(), [KanbanEffect::FetchBoard { board: Some(b), .. }] if b == "research"));

        // Nudge pins board slug and formats dispatch acknowledgement.
        let Some(KanbanEffect::Write(req)) = state.begin_nudge("g1", true, false) else { panic!() };
        assert_eq!(req.board.as_deref(), Some("research"));
        assert!(state.gateway_state("g1").unwrap().nudging);
        assert_eq!(state.begin_nudge("g1", true, false), None);
        let follow = state.apply_write(
            *req, Some("g1"), true, false,
            Ok(KanbanWriteOutcome::Dispatched(KanbanDispatchOutcome { spawned: 2, promoted: 0, reclaimed: 0, skipped_locked: false })),
        );
        assert!(!state.gateway_state("g1").unwrap().nudging);
        assert_eq!(format_board_notice(state.gateway_state("g1").unwrap().notice.as_ref().unwrap()), "Started 2 worker(s).");
        assert!(matches!(follow.as_slice(), [KanbanEffect::FetchBoard { board: Some(b), .. }] if b == "research"));
    }

    #[test]
    fn current_board_switch_resolves_concrete_slug_for_reads_and_writes() {
        let b_default = vec![board_info("default", "Default", true), board_info("research", "Research", false)];
        let b_research = vec![board_info("default", "Default", false), board_info("research", "Research", true)];
        let mut state = ready_state_with_board(b_default.clone(), vec![card("t1", "todo", None)]);
        assert_eq!(state.gateway_state("g1").unwrap().pinned_board.as_deref(), Some("default"));

        // CLI switches current board to "research": next refresh resolves and pins "research".
        let eff = state.begin_refresh("g1", false, true, false);
        let (slug, generation) = resolve_board_fetch(&mut state, "g1", b_research, eff);
        assert_eq!(slug.as_deref(), Some("research"));
        state.apply_board("g1", Some("g1"), Some("research"), generation, 2_000, Ok(Some(board(vec![card("r1", "ready", None)], None))));
        assert_eq!(state.gateway_state("g1").unwrap().pinned_board.as_deref(), Some("research"));

        // Even if server switches back to "default" before the next load, task reads/new task/nudge/writes stay on "research".
        let Some(KanbanEffect::FetchTask { board: task_b, generation: g_t, .. }) = state.open_task("g1", "r1".into(), true, false) else { panic!() };
        assert_eq!(task_b.as_deref(), Some("research"));
        state.apply_task("g1", "r1", g_t, Ok(detail("r1", "Paper")));
        assert!(state.open_new_task("g1", None, false, "k1".into(), true, false));
        assert_eq!(state.new_task.as_ref().unwrap().board.as_deref(), Some("research"));
        state.dismiss_new_task();

        state.set_comment_draft("Pinned check".into());
        let Some(KanbanEffect::Write(req)) = state.begin_reply(KanbanTaskAction::Comment, true, false) else { panic!() };
        assert_eq!(req.board.as_deref(), Some("research"));
        let follow = state.apply_write(*req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        let KanbanEffect::FetchTask { board: reload_b, .. } = &follow[0] else { panic!() };
        assert_eq!(reload_b.as_deref(), Some("research"));
        let (next_slug, next_gen) = resolve_board_fetch(&mut state, "g1", b_default, Some(follow[1].clone()));
        assert_eq!(next_slug.as_deref(), Some("default"));
        state.apply_board("g1", Some("g1"), Some("default"), next_gen, 3_000, Ok(Some(board(vec![card("t1", "todo", None)], None))));
        assert_eq!(state.gateway_state("g1").unwrap().pinned_board.as_deref(), Some("default"));
    }

    #[test]
    fn disconnect_clears_in_flight_flags_keeps_draft_and_paused_or_no_rest_refuses_writes() {
        let boards = vec![board_info("default", "Default", true)];
        let mut state = ready_state_with_board(boards, vec![card("t1", "blocked", None)]);

        // New task fails while disconnected: submitting clears, draft + key preserved, zero follow-up reads.
        assert!(state.open_new_task("g1", None, false, "keep-key".into(), true, false));
        state.update_new_task(|f| f.title = "Keep draft".into());
        let Some(KanbanEffect::Write(req)) = state.submit_new_task(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), false, false, Err(KanbanError::Other("dropped".into())));
        assert!(follow.is_empty());
        let form = state.new_task.as_ref().unwrap();
        assert!(!form.submitting && form.title == "Keep draft" && form.idempotency_key == "keep-key");

        // Racing success while disconnected closes form without follow-up reads.
        let Some(KanbanEffect::Write(req)) = state.submit_new_task(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), false, false, Ok(KanbanWriteOutcome::Created(KanbanCreatedTask {
            task_id: "t_ok".into(), status: Some("ready".into()), warning: None,
        })));
        assert!(state.new_task.is_none() && follow.is_empty());

        // Nudge clears nudging even when disconnected/paused.
        let Some(KanbanEffect::Write(req)) = state.begin_nudge("g1", true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), false, true, Err(KanbanError::Other("paused".into())));
        assert!(!state.gateway_state("g1").unwrap().nudging && follow.is_empty());

        // Task write clears pending_action + in_flight guard even when disconnected.
        let Some(KanbanEffect::FetchTask { generation: g_t, .. }) = state.open_task("g1", "t1".into(), true, false) else { panic!() };
        state.apply_task("g1", "t1", g_t, Ok(detail_with_status("t1", "Blocked", "blocked", None)));
        let Some(KanbanEffect::Write(req)) = state.begin_unblock(true, false) else { panic!() };
        let follow = state.apply_write(*req, Some("g1"), false, false, Err(KanbanError::Other("dropped".into())));
        assert!(follow.is_empty());
        assert_eq!(state.task.as_ref().unwrap().pending_action, None);
        assert!(state.begin_unblock(true, false).is_some());

        // Paused or disconnected or NoRest gateway refuses all writes with zero effects.
        assert!(!state.open_new_task("g1", None, false, "k".into(), true, true));
        assert!(!state.open_new_task("g1", None, false, "k".into(), false, false));
        assert_eq!(state.begin_nudge("g1", true, true), None);

        let Some(KanbanEffect::Probe { generation: g_nr, .. }) = state.begin_probe("g_nr", true, false) else { panic!() };
        state.apply_probe("g_nr", Some("g_nr"), g_nr, Err(KanbanError::NoRest));
        assert!(!state.open_new_task("g_nr", None, false, "k".into(), true, false));
        assert_eq!(state.begin_nudge("g_nr", true, false), None);
    }

    #[test]
    fn in_flight_guard_survives_back_reopen_and_esc_closes_modals_before_task() {
        let boards = vec![board_info("default", "Default", true)];
        let mut state = ready_state_with_board(boards, vec![card("t_tri", "triage", None)]);
        let Some(KanbanEffect::FetchTask { generation: g1, .. }) = state.open_task("g1", "t_tri".into(), true, false) else { panic!() };
        state.apply_task("g1", "t_tri", g1, Ok(detail_with_status("t_tri", "Idea", "triage", None)));

        // Esc precedence: menu -> modal -> new task -> (returns false so task closes).
        state.open_menu = Some(KanbanMenu::Task);
        assert!(state.dismiss_overlay() && state.open_menu.is_none() && state.task.is_some());

        assert!(state.open_delete_confirm());
        assert!(state.dismiss_overlay() && state.modal.is_none() && state.task.is_some());

        assert!(state.open_new_task("g1", None, false, "k-esc".into(), true, false));
        state.update_new_task(|f| f.title = "Keep open while submitting".into());
        let Some(KanbanEffect::Write(create_req)) = state.submit_new_task(true, false) else { panic!() };
        // Esc while submitting consumes the key without closing the task behind the modal.
        assert!(state.dismiss_overlay() && state.new_task.is_some() && state.task.is_some());
        state.apply_write(*create_req, Some("g1"), true, false, Err(KanbanError::Other("err".into())));
        assert!(state.dismiss_overlay() && state.new_task.is_none() && state.task.is_some());
        assert!(!state.dismiss_overlay());

        // Start Specify, close task (Back), reopen same task: pending_action persists and blocks competing writes.
        let Some(KanbanEffect::Write(spec_req)) = state.begin_specify(true, false) else { panic!() };
        assert_eq!(state.task.as_ref().unwrap().pending_action, Some(KanbanTaskAction::Specify));
        assert_eq!(state.close_task(true, false), None);
        assert!(state.task.is_none());

        let Some(KanbanEffect::FetchTask { generation: g2, .. }) = state.open_task("g1", "t_tri".into(), true, false) else { panic!() };
        assert_eq!(state.task.as_ref().unwrap().pending_action, Some(KanbanTaskAction::Specify));
        state.apply_task("g1", "t_tri", g2, Ok(detail_with_status("t_tri", "Idea", "triage", None)));
        assert_eq!(state.begin_specify(true, false), None);
        assert_eq!(state.begin_decompose(true, false), None);

        let follow = state.apply_write(*spec_req, Some("g1"), true, false, Ok(KanbanWriteOutcome::Aux(KanbanAuxOutcome {
            ok: true, task_id: "t_tri".into(), reason: None, new_title: Some("Specified".into()), fanout: false, child_ids: vec![],
        })));
        let KanbanEffect::FetchTask { generation: g3, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_tri", *g3, Ok(detail_with_status("t_tri", "Specified", "ready", None)));
        assert_eq!(state.task.as_ref().unwrap().pending_action, None);
        assert_eq!(state.task.as_ref().unwrap().action_notice, Some(KanbanTaskNotice::Specified(Some("Specified".into()))));
    }

    #[test]
    fn failed_create_survives_same_gateway_reconnect_and_clears_on_switch_or_removal() {
        let boards = vec![board_info("default", "Default", true)];
        let mut state = ready_state_with_board(boards, vec![]);
        assert!(state.open_new_task("g1", None, false, "retry-key".into(), true, false));
        state.update_new_task(|f| f.title = "Keep across reconnect".into());
        let Some(KanbanEffect::Write(req1)) = state.submit_new_task(true, false) else { panic!() };
        state.apply_write(*req1.clone(), Some("g1"), false, false, Err(KanbanError::Other("offline".into())));

        // Connecting/Reconnecting on the same gateway closes the board without losing draft/key.
        assert!(state.on_gateway_inactive("g1", Some("g1")));
        assert!(!state.open);
        assert!(!state.on_gateway_inactive("g1", Some("g1")));
        let form = state.new_task.as_ref().expect("failed create draft retained across reconnect");
        assert_eq!((form.title.as_str(), form.idempotency_key.as_str()), ("Keep across reconnect", "retry-key"));

        // Reopening Kanban on g1 keeps the form and retries with the exact same idempotency key.
        assert!(state.open_view("g1", true, false).is_some());
        let Some(KanbanEffect::Write(req2)) = state.submit_new_task(true, false) else { panic!() };
        assert_eq!(req2, req1);
        state.apply_write(*req2, Some("g1"), true, false, Err(KanbanError::Other("still down".into())));

        // Switching gateways clears an idle draft; removing a gateway clears even a submitting form.
        state.on_gateway_switch("g2");
        assert!(state.new_task.is_none());
        assert!(state.open_new_task("g1", None, false, "rem-key".into(), true, false));
        state.update_new_task(|f| f.title = "In flight".into());
        assert!(state.submit_new_task(true, false).is_some());
        state.on_gateway_switch("g2");
        assert!(state.new_task.is_some());
        state.keep_gateways(["g2"], Some("g2"));
        assert!(state.new_task.is_none());
    }

    fn need(board: &str, task_id: &str, kind: KanbanNeedKind, reason: Option<&str>) -> KanbanNeed {
        KanbanNeed {
            gateway: None,
            board: board.into(),
            board_name: board.to_uppercase(),
            task_id: task_id.into(),
            title: format!("Task {task_id}"),
            kind,
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn needs_tracker_baselines_silently_diffs_entry_leave_reentry_kind_change_and_isolation() {
        let mut tracker = KanbanNeedsTracker::default();
        let no_fail = HashSet::new();

        // Single-board reconcile BEFORE first gateway scan stays silent and does not mark gateway baselined.
        let pre = tracker.reconcile_board("g1", "a", vec![need("a", "t1", KanbanNeedKind::Input, Some("q?"))]);
        assert!(pre.notify.is_empty() && pre.withdraw.is_empty());
        assert_eq!(tracker.total_count(), 1);

        // First gateway-wide scan is also silent (populates board b without notifying).
        let base = tracker.reconcile_gateway(
            "g1",
            vec![
                need("a", "t1", KanbanNeedKind::Input, Some("q?")),
                need("b", "t1", KanbanNeedKind::Review, None), // same task_id on a second board
            ],
            &no_fail,
        );
        assert!(base.notify.is_empty() && base.withdraw.is_empty());
        assert_eq!(tracker.total_count(), 2);
        assert_eq!(tracker.count_for_gateway("g1"), 2);
        assert_eq!(tracker.prior_boards("g1"), ["a", "b"]);

        // Second scan: unchanged stays silent; new item notifies; cleared item withdraws; failed board preserves state.
        let failed = HashSet::from(["b".to_owned()]);
        let d1 = tracker.reconcile_gateway("g1", vec![need("a", "t2", KanbanNeedKind::Input, Some("need key"))], &failed);
        assert_eq!(d1.withdraw, [kanban_notification_identifier("g1".into(), "a".into(), "t1".into())]);
        assert_eq!(d1.notify.len(), 1);
        assert_eq!(d1.notify[0].task_id, "t2");
        assert_eq!(tracker.total_count(), 2); // a/t2 + preserved b/t1

        // Single-board reconcile on board b transitions t1 from Review -> Input: withdraws id and notifies new kind.
        let d2 = tracker.reconcile_board("g1", "b", vec![need("b", "t1", KanbanNeedKind::Input, Some("blocked"))]);
        assert_eq!(d2.withdraw, [kanban_notification_identifier("g1".into(), "b".into(), "t1".into())]);
        assert_eq!(d2.notify.len(), 1);
        assert_eq!(d2.notify[0].kind, KanbanNeedKind::Input);
        assert_eq!(tracker.total_count(), 2); // a/t2 untouched

        // Re-entering a/t1 after it left notifies again.
        let d3 = tracker.reconcile_board(
            "g1",
            "a",
            vec![
                need("a", "t2", KanbanNeedKind::Input, Some("need key")),
                need("a", "t1", KanbanNeedKind::Input, Some("again")),
            ],
        );
        assert!(d3.withdraw.is_empty());
        assert_eq!(d3.notify.len(), 1);
        assert_eq!(d3.notify[0].task_id, "t1");

        // Pause/disconnect hides items & withdraws notifications while keeping dedupe state (no re-notify on reconnect).
        let hidden = tracker.hide_gateway("g1");
        assert_eq!(hidden.len(), 3);
        assert_eq!(tracker.total_count(), 0);
        assert_eq!(tracker.prior_boards("g1").len(), 2);
        let reconnect = tracker.reconcile_gateway(
            "g1",
            vec![
                need("a", "t2", KanbanNeedKind::Input, Some("need key")),
                need("a", "t1", KanbanNeedKind::Input, Some("again")),
                need("b", "t1", KanbanNeedKind::Input, Some("blocked")),
            ],
            &no_fail,
        );
        assert!(reconnect.notify.is_empty() && reconnect.withdraw.is_empty());
        assert_eq!(tracker.total_count(), 3);

        // Removing the gateway forgets dedupe state too, so re-adding baselines silently again.
        let forgotten = tracker.forget_gateway("g1");
        assert_eq!(forgotten.len(), 3);
        assert_eq!(tracker.total_count(), 0);
        assert!(tracker.prior_boards("g1").is_empty());
        let readded = tracker.reconcile_gateway("g1", vec![need("a", "t1", KanbanNeedKind::Input, None)], &no_fail);
        assert!(readded.notify.is_empty() && readded.withdraw.is_empty());
        assert_eq!(tracker.total_count(), 1);
    }

    #[test]
    fn needs_scan_cadence_unknown_retry_queuing_board_reconcile_and_needs_only_view() {
        assert_eq!(kanban_needs_interval_secs(true), 30);
        assert_eq!(kanban_needs_interval_secs(false), 60);

        let mut state = KanbanState::default();
        assert!(state.can_scan_needs("g1", true, false));
        assert!(!state.can_scan_needs("g1", false, false));
        assert!(!state.can_scan_needs("g1", true, true));

        // Unknown gateway retries discovery on transient error; only one scan in flight at a time.
        let Some(KanbanEffect::ScanNeeds { generation: g1, .. }) = state.begin_needs_scan("g1", true, false) else { panic!() };
        assert_eq!(state.begin_needs_scan("g1", true, false), None); // queued
        let queued = state.apply_needs_scan("g1", Some("g1"), g1, true, false, Err(KanbanError::Other("timeout".into())));
        assert_eq!(state.gateway_state("g1").unwrap().availability, KanbanAvailability::Unknown);
        let Some(KanbanEffect::ScanNeeds { generation: g2, .. }) = queued else { panic!("queued rescan should fire") };

        // Baseline on g2 (background gateway) then notify on second scan.
        let Some(KanbanEffect::ScanNeeds { generation: bg1, .. }) = state.begin_needs_scan("g2", true, false) else { panic!() };
        assert_eq!(
            state.apply_needs_scan("g2", Some("g1"), bg1, true, false, Ok(Some(KanbanNeedsScan {
                items: vec![need("ops", "t9", KanbanNeedKind::Review, None)],
                failed_boards: vec![],
            }))),
            None
        );
        assert!(state.take_needs_diff().notify.is_empty());
        assert_eq!(state.needs.total_count(), 1);

        // Focused g1 lacks Kanban, yet button shows and open_view opens needs-only without fetching a board.
        state.apply_needs_scan("g1", Some("g1"), g2, true, false, Ok(None));
        assert_eq!(state.gateway_state("g1").unwrap().availability, KanbanAvailability::Missing);
        assert!(!state.can_scan_needs("g1", true, false));
        assert!(!state.is_shown(Some("g1"), true, false));
        assert!(state.button_shown(Some("g1"), true, false));
        assert_eq!(state.open_view("g1", true, false), None);
        assert!(state.open);

        // Reconnect resets Missing -> Unknown so discovery re-checks once.
        state.on_gateway_connected("g1");
        assert!(state.can_scan_needs("g1", true, false));

        // Spontaneous disconnect invalidates in-flight scan and withdraws hidden items.
        let Some(KanbanEffect::ScanNeeds { generation: bg2, .. }) = state.begin_needs_scan("g2", true, false) else { panic!() };
        state.on_gateway_inactive("g2", Some("g1"));
        assert_eq!(state.needs.total_count(), 0);
        assert_eq!(state.take_needs_diff().withdraw, [kanban_notification_identifier("g2".into(), "ops".into(), "t9".into())]);
        // Late scan answer from before disconnect is dropped and does not repopulate needs.
        assert_eq!(
            state.apply_needs_scan("g2", Some("g1"), bg2, true, false, Ok(Some(KanbanNeedsScan {
                items: vec![need("ops", "t9", KanbanNeedKind::Review, None)],
                failed_boards: vec![],
            }))),
            None
        );
        assert_eq!(state.needs.total_count(), 0);

        // Open board 5s refresh feeds needs_you_from_board_ref into single-board reconcile (respecting D1).
        let boards = vec![board_info("default", "Default", true)];
        let mut s2 = ready_state_with_board(boards.clone(), vec![]);
        let Some(KanbanEffect::ScanNeeds { generation: base_g, .. }) = s2.begin_needs_scan("g1", true, false) else { panic!() };
        s2.apply_needs_scan("g1", Some("g1"), base_g, true, false, Ok(Some(KanbanNeedsScan { items: vec![], failed_boards: vec![] })));
        let _ = s2.take_needs_diff();

        let mut sticky_ready = card("c_ready", "ready", None);
        sticky_ready.block_kind = Some("needs_input".into());
        let mut blocked_input = card("c_in", "blocked", Some("coder"));
        blocked_input.block_kind = Some("needs_input".into());
        let review_assigned = card("c_rev_a", "review", Some("reviewer"));
        let review_human = card("c_rev_h", "review", None);
        let eff = s2.begin_refresh("g1", false, true, false);
        let (slug, generation) = resolve_board_fetch(&mut s2, "g1", boards, eff);
        s2.apply_board(
            "g1", Some("g1"), slug.as_deref(), generation, 2_000,
            Ok(Some(board(vec![sticky_ready, blocked_input, review_assigned, review_human], None))),
        );
        let diff = s2.take_needs_diff();
        let ids: Vec<&str> = diff.notify.iter().map(|n| n.task_id.as_str()).collect();
        assert_eq!(ids, ["c_in", "c_rev_h"]);
    }

    #[test]
    fn tap_routing_waits_for_cold_start_switch_and_probe_rejects_paused_and_disables_fallback() {
        let target = KanbanTaskTarget { gateway: "g2".into(), board: "release".into(), task_id: "t_7".into() };
        let mut pending = PendingKanbanTap::new(target.clone());
        let failed = ConnectionStatus::Failed { message: "down".into() };

        // Cold start waits until gateways load.
        assert_eq!(evaluate_pending_tap(&mut pending, false, true, None, false, false, false, None, None), KanbanTapStep::Wait);
        // Paused, missing, or failed reject immediately without connecting.
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), true, true, false, None, None), KanbanTapStep::Unavailable);
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), false, false, false, None, None), KanbanTapStep::Unavailable);
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), true, false, false, Some(&failed), None), KanbanTapStep::Unavailable);
        // Unpaused disconnected gateway requests connect once, then waits across Connecting/Reconnecting and premature Connected.
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), true, false, false, Some(&ConnectionStatus::Disconnected), None), KanbanTapStep::ConnectGateway);
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), true, false, false, Some(&ConnectionStatus::Disconnected), None), KanbanTapStep::Wait);
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), true, false, false, Some(&ConnectionStatus::Connecting), None), KanbanTapStep::Wait);

        // Connected on another gateway waits if !can_switch, else switches.
        assert_eq!(evaluate_pending_tap(&mut pending, true, false, Some("g1"), true, false, true, Some(&ConnectionStatus::Connected), None), KanbanTapStep::Wait);
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g1"), true, false, true, Some(&ConnectionStatus::Connected), None), KanbanTapStep::SwitchGateway);

        // Active & connected with Unknown availability probes once, waits while in flight, rejects if transient failure leaves Unknown.
        let mut gw = KanbanGatewayState::default();
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::ProbeGateway);
        gw.probe_in_flight = true;
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Wait);
        gw.probe_in_flight = false;
        assert_eq!(evaluate_pending_tap(&mut pending, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Unavailable);

        // Available with board missing reprobes once, then rejects as Unavailable (never falls back to current board).
        let mut p2 = PendingKanbanTap::new(target.clone());
        gw.availability = KanbanAvailability::Available;
        gw.boards = vec![board_info("default", "Default", true)];
        assert_eq!(evaluate_pending_tap(&mut p2, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::ProbeGateway);
        assert_eq!(evaluate_pending_tap(&mut p2, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Unavailable);

        // Once board is present, opens exact target and disables K1 named-board fallback on 404.
        gw.boards.push(board_info("release", "Release", false));
        let mut p3 = PendingKanbanTap::new(target.clone());
        assert_eq!(evaluate_pending_tap(&mut p3, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Open);

        let mut state = KanbanState::default();
        let Some(KanbanEffect::Probe { generation: gp, .. }) = state.begin_probe("g2", true, false) else { panic!() };
        state.apply_probe("g2", Some("g2"), gp, Ok(Some(gw.boards)));
        let effects = state.open_pinned_task(&target, true, false);
        assert_eq!(effects.len(), 2);
        let KanbanEffect::FetchTask { board: tb, generation: gt, .. } = &effects[0] else { panic!() };
        let KanbanEffect::FetchBoard { board: bb, generation: gb, .. } = &effects[1] else { panic!() };
        assert_eq!((tb.as_deref(), bb.as_deref()), (Some("release"), Some("release")));
        // 404 on board does NOT fall back to current board.
        assert_eq!(state.apply_board("g2", Some("g2"), Some("release"), *gb, 1_000, Err(KanbanError::NotFound("gone".into()))), None);
        // 404 on task shows short unavailable message.
        assert!(state.apply_task("g2", "t_7", *gt, Err(KanbanError::NotFound("gone".into()))));
        assert_eq!(state.task.as_ref().unwrap().detail, TaskLoadState::Failed(KANBAN_TASK_UNAVAILABLE.into()));
    }

    #[test]
    fn tap_waits_for_target_connected_and_survives_retryable_reconnect() {
        let target = KanbanTaskTarget { gateway: "g2".into(), board: "release".into(), task_id: "t_7".into() };
        let mut p = PendingKanbanTap::new(target);
        let mut gw = KanbanGatewayState::default();
        let reconnecting = ConnectionStatus::Reconnecting { attempt: 1, delay_ms: 500, message: "retry".into() };

        // Startup connecting g1 (!can_switch): tap for g2 waits until g1's sidebar finishes.
        assert_eq!(evaluate_pending_tap(&mut p, true, false, Some("g1"), true, false, false, None, None), KanbanTapStep::Wait);
        p.on_connected("g1"); // unrelated gateway must not settle g2
        assert_eq!(evaluate_pending_tap(&mut p, true, false, Some("g1"), true, false, false, None, None), KanbanTapStep::Wait);
        assert_eq!(evaluate_pending_tap(&mut p, true, true, Some("g1"), true, false, false, None, None), KanbanTapStep::ConnectGateway);

        // Premature Update::Connection(g2, Connected) before Update::Connected(g2) MUST wait.
        assert_eq!(evaluate_pending_tap(&mut p, true, false, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Wait);
        // Non-terminal Update::Failed("") releases busy while core retries: keep waiting without re-dialling.
        assert_eq!(evaluate_pending_tap(&mut p, true, true, Some("g2"), true, false, false, Some(&reconnecting), Some(&gw)), KanbanTapStep::Wait);
        assert_eq!(evaluate_pending_tap(&mut p, true, true, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Wait);

        // Update::Connected(g2) settles the connect even while g2's sidebar is still loading (!can_switch).
        p.on_connected("g2");
        assert_eq!(evaluate_pending_tap(&mut p, true, false, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::ProbeGateway);
        gw.availability = KanbanAvailability::Available;
        gw.boards = vec![board_info("release", "Release", false)];
        assert_eq!(evaluate_pending_tap(&mut p, true, false, Some("g2"), true, false, true, Some(&ConnectionStatus::Connected), Some(&gw)), KanbanTapStep::Open);
    }

    #[test]
    fn review_and_reply_actions_enforce_m1_preread_and_draft_clearing() {
        let rev = kanban_task_actions("review");
        assert_eq!(rev.primary, Some(KanbanTaskAction::Approve));
        assert!(rev.can_request_changes && !rev.can_reply_and_resume);
        let blk = kanban_task_actions("blocked");
        assert_eq!(blk.primary, Some(KanbanTaskAction::Unblock));
        assert!(blk.can_reply_and_resume && !blk.can_request_changes);
        assert!(!kanban_task_actions("scheduled").can_reply_and_resume);

        let boards = vec![board_info("default", "Default", true)];
        let mut state = ready_state_with_board(boards, vec![card("t_rev", "review", None)]);
        let Some(KanbanEffect::FetchTask { generation: g_open, .. }) = state.open_task("g1", "t_rev".into(), true, false) else { panic!() };
        state.apply_task("g1", "t_rev", g_open, Ok(detail_with_status("t_rev", "Ship", "review", None)));

        // Approve pre-read refuses if task left review, without opening confirmation modal.
        let Some(KanbanEffect::Write(chk1)) = state.begin_approve_check(true, false) else { panic!() };
        assert_eq!(chk1.op, KanbanWriteOp::ApproveCheck { task_id: "t_rev".into() });
        let follow = state.apply_write(*chk1, Some("g1"), true, false, Ok(KanbanWriteOutcome::ApproveChecked(Box::new(detail_with_status("t_rev", "Ship", "running", None)))));
        assert!(state.modal.is_none());
        assert_eq!(state.task.as_ref().unwrap().action_error.as_deref(), Some("This task is now running and can no longer be approved."));
        assert!(!follow.is_empty()); // refreshes board

        // Approve pre-read while still in review opens ConfirmApprove modal, then sends Approve.
        let Some(KanbanEffect::Write(chk2)) = state.begin_approve_check(true, false) else { panic!() };
        let follow = state.apply_write(*chk2, Some("g1"), true, false, Ok(KanbanWriteOutcome::ApproveChecked(Box::new(detail_with_status("t_rev", "Ship", "review", None)))));
        assert!(follow.is_empty());
        assert_eq!(state.modal.as_ref().map(|m| &m.kind), Some(&KanbanModalKind::ConfirmApprove));
        let Some(KanbanEffect::Write(appr)) = state.begin_approve(true, false) else { panic!() };
        assert_eq!(appr.op, KanbanWriteOp::Approve { task_id: "t_rev".into() });
        assert!(state.modal.is_none());
        let follow = state.apply_write(*appr, Some("g1"), true, false, Ok(KanbanWriteOutcome::Done));
        let KanbanEffect::FetchTask { generation: ga, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_rev", *ga, Ok(detail_with_status("t_rev", "Ship", "done", None)));
        assert_eq!(state.task.as_ref().unwrap().pending_action, None);

        // Request changes / Reply & resume: failed comment preserves draft; partial outcome clears draft & shows server message.
        state.set_comment_draft("   ".into());
        assert_eq!(state.begin_reply(KanbanTaskAction::RequestChanges, true, false), None);
        assert_eq!(state.begin_reply(KanbanTaskAction::ReplyAndResume, true, false), None);

        state.set_comment_draft("Please fix tests".into());
        let Some(KanbanEffect::Write(rc_fail)) = state.begin_reply(KanbanTaskAction::RequestChanges, true, false) else { panic!() };
        state.apply_write(*rc_fail, Some("g1"), true, false, Err(KanbanError::Other("network".into())));
        assert_eq!(state.task.as_ref().unwrap().comment_draft, "Please fix tests");

        let Some(KanbanEffect::Write(rr_partial)) = state.begin_reply(KanbanTaskAction::ReplyAndResume, true, false) else { panic!() };
        let follow = state.apply_write(
            *rr_partial, Some("g1"), true, false,
            Ok(KanbanWriteOutcome::Reply(KanbanReplyOutcome {
                comment_posted: true, resumed: false, message: Some("Reply posted; the task is now running".into()),
            })),
        );
        // Draft cleared as soon as comment_posted == true (M1).
        assert_eq!(state.task.as_ref().unwrap().comment_draft, "");
        let KanbanEffect::FetchTask { generation: gr, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_rev", *gr, Ok(detail_with_status("t_rev", "Ship", "running", None)));
        assert_eq!(state.task.as_ref().unwrap().action_error.as_deref(), Some("Reply posted; the task is now running"));

        // Full resume clears draft and leaves no error.
        state.set_comment_draft("Use eu-west".into());
        let Some(KanbanEffect::Write(rr_ok)) = state.begin_reply(KanbanTaskAction::ReplyAndResume, true, false) else { panic!() };
        let follow = state.apply_write(
            *rr_ok, Some("g1"), true, false,
            Ok(KanbanWriteOutcome::Reply(KanbanReplyOutcome { comment_posted: true, resumed: true, message: None })),
        );
        assert_eq!(state.task.as_ref().unwrap().comment_draft, "");
        let KanbanEffect::FetchTask { generation: gok, .. } = &follow[0] else { panic!() };
        state.apply_task("g1", "t_rev", *gok, Ok(detail_with_status("t_rev", "Ship", "ready", None)));
        assert_eq!(state.task.as_ref().unwrap().action_error, None);
    }
}
