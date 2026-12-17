//! Hermes Kanban, phases K1–K3: read, act on, and watch the board. Tasks with
//! parent → child dependencies, run by profile workers that the gateway's dispatcher spawns.
//!
//! The data comes from the gateway's bundled `kanban` dashboard plugin, whose routes are mounted
//! at `/api/plugins/kanban/` (`plugins/kanban/dashboard/plugin_api.py`). Reads cover `GET /board`,
//! `GET /tasks/{id}` and `GET /boards`; writes cover `POST /tasks`, `POST /tasks/{id}/comments`,
//! `PATCH /tasks/{id}` (unblock, approve, request changes, and reassign/unassign — never sending a
//! `profile` JSON key, which SSH `native-http` tickets reject with `403 profile_scope_mismatch`),
//! `POST /tasks/{id}/reclaim`, `POST /tasks/{id}/specify`, `POST /tasks/{id}/decompose`,
//! `POST /dispatch` and `DELETE /tasks/{id}`. The board is shared by every profile (`kanban_db.py`
//! `kanban_home`), so no request names one.
//!
//! Every route is REST only: there is no socket method behind it, so a gateway whose credential
//! gives no REST access (a ticket) is refused with `HermesError::Unavailable` before anything is
//! sent.
//!
//! **A gateway without the plugin.** Its routes are not mounted, so the dashboard answers them with
//! its unknown-endpoint 404 (`Not Found` / `Plugin not found` / `No such API endpoint…`,
//! `settings::is_missing_endpoint`). `kanban_boards` and `kanban_board` then return `Ok(None)`:
//! the apps hide the Kanban tab for that gateway. `kanban_task` and every write return
//! `HermesError::Unavailable` (writes never return `None`). The plugin's own 400/404/409 refusals
//! (`board 'x' does not exist`, `task t_1 not found`, conflict details) stay
//! `HermesError::Rpc { code, message }`.
//!
//! Parsing is tolerant: a missing or extra field never fails a read. A card whose status is not one
//! of the board's columns sits in Todo, as the plugin puts it (`plugin_api.py:342`).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field, value_text};

/// The board's columns, left to right (`plugin_api.py:217` `BOARD_COLUMNS`, the keys of
/// `kanban_workflow.DEFAULT_WORKFLOW`). `running` is shown as "In progress".
pub const KANBAN_COLUMNS: [&str; 8] = ["triage", "todo", "scheduled", "ready", "running", "blocked", "review", "done"];
/// Where a card with a status the board has no column for goes (`plugin_api.py:342`).
const FALLBACK_COLUMN: usize = 1;
/// Maximum number of boards fetched in a single `kanban_needs_you` scan (D4).
const KANBAN_NEEDS_MAX_BOARDS: usize = 10;
const KANBAN_ROUTE: &str = "/api/plugins/kanban";
/// A whole board (every card, its diagnostics and summary previews) or one task's drawer (its
/// events, comments and runs).
const KANBAN_RESPONSE_MAX_BYTES: usize = 16 * 1024 * 1024;
const KANBAN_BOARDS_MAX_BYTES: usize = 2 * 1024 * 1024;
const KANBAN_WRITE_MAX_BYTES: usize = 2 * 1024 * 1024;
const KANBAN_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Server allows 120 s for Specify (`kanban_specify.py:206`) and 180 s for Decompose
/// (`kanban_decompose.py:324`); allow transport margin above each.
const KANBAN_SPECIFY_TIMEOUT: Duration = Duration::from_secs(150);
const KANBAN_DECOMPOSE_TIMEOUT: Duration = Duration::from_secs(210);
const KANBAN_MISSING: &str = "This gateway does not offer Kanban: its kanban dashboard plugin is not installed or not enabled.";
const KANBAN_WRITE_UNAVAILABLE: &str = "This gateway's Kanban plugin does not support this action, or the plugin is not enabled.";

/// One board's columns, in [`KANBAN_COLUMNS`] order (`GET /board`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanBoard {
    /// The board asked for (its slug as the plugin normalises it); `None`: the gateway's current one.
    pub board: Option<String>,
    /// Always the eight of [`KANBAN_COLUMNS`], in that order, even when empty.
    pub columns: Vec<KanbanColumn>,
    /// Every tenant the board's tasks name.
    pub tenants: Vec<String>,
    /// The lanes of "In progress": profiles holding tasks, and profiles on disk
    /// (`kanban_db.known_assignees`).
    pub assignees: Vec<String>,
    /// The newest `task_events` id (where an `/events` stream would start).
    pub latest_event_id: u64,
    /// The gateway's clock when it answered (epoch seconds), for timers against its own time.
    pub now: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanColumn {
    /// One of [`KANBAN_COLUMNS`].
    pub key: String,
    /// In the plugin's order: dispatch order (priority, then age); Done newest-completed first.
    pub cards: Vec<KanbanCard>,
}

/// A card on the board: `_task_dict` plus `get_board`'s rollups (`plugin_api.py:331-340`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanCard {
    pub id: String,
    pub title: String,
    /// The task's status as stored (a card whose status has no column shows it here).
    pub status: String,
    /// The profile that works it.
    pub assignee: Option<String>,
    pub tenant: Option<String>,
    pub priority: i64,
    /// Epoch seconds.
    pub created_at: Option<i64>,
    /// The task's first-ever start.
    pub started_at: Option<i64>,
    /// The current run's start: a running card's timer ticks from here (after a retry it is not
    /// `started_at`).
    pub current_run_started_at: Option<i64>,
    pub completed_at: Option<i64>,
    /// The newest run's handoff summary, cut to the plugin's 200-character preview.
    pub latest_summary: Option<String>,
    /// Why a blocked task is blocked (`kanban_db.VALID_BLOCK_KINDS`). Sticky after unblock; always check `status` first.
    pub block_kind: Option<String>,
    pub parent_count: u32,
    pub child_count: u32,
    pub comment_count: u32,
    /// Children done of all children; `None` for a task without children.
    pub progress: Option<KanbanProgress>,
    /// The diagnostics badge (`warnings.count`); 0 when none.
    pub warning_count: u32,
    /// `warnings.highest_severity`.
    pub warning_severity: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct KanbanProgress {
    pub done: u32,
    pub total: u32,
}

/// A task's drawer (`GET /tasks/{id}`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanTaskDetail {
    pub task: KanbanTask,
    /// Oldest first.
    pub comments: Vec<KanbanComment>,
    /// The tasks this one waits for, with their titles where the board still has them.
    pub parents: Vec<KanbanLinkedTask>,
    pub children: Vec<KanbanLinkedTask>,
    /// What each child handed back.
    pub child_results: Vec<KanbanChildResult>,
    /// Run History, oldest first.
    pub runs: Vec<KanbanRun>,
    /// Metadata only: K1 downloads nothing.
    pub attachments: Vec<KanbanAttachment>,
}

/// The task itself, in full (`_task_dict`, `plugin_api.py:179-192`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanTask {
    pub id: String,
    pub title: String,
    /// Markdown.
    pub body: Option<String>,
    pub status: String,
    pub assignee: Option<String>,
    pub tenant: Option<String>,
    pub priority: i64,
    pub created_by: Option<String>,
    pub created_at: Option<i64>,
    pub started_at: Option<i64>,
    pub current_run_started_at: Option<i64>,
    pub completed_at: Option<i64>,
    /// The newest run's whole handoff summary.
    pub latest_summary: Option<String>,
    /// What the task's worker returned when it completed.
    pub result: Option<String>,
    /// Why a blocked task is blocked (`kanban_db.VALID_BLOCK_KINDS`).
    pub block_kind: Option<String>,
    pub last_failure_error: Option<String>,
    pub warning_count: u32,
    pub warning_severity: Option<String>,
}

/// A parent or child: `links` with its row of `link_tasks` (`plugin_api.py:278-289`). A task the
/// board no longer has keeps only its id.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanLinkedTask {
    pub id: String,
    pub title: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanChildResult {
    pub id: String,
    pub title: String,
    pub status: String,
    pub latest_summary: Option<String>,
    pub result: Option<String>,
}

/// One attempt at the task (`kanban_db.py:682-700` `Run`): opened on claim, closed on complete,
/// block, crash, timeout or reclaim.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanRun {
    pub id: i64,
    /// The worker's profile.
    pub profile: Option<String>,
    pub status: String,
    /// How it ended (`completed`, `crashed`, …); `None` while it runs.
    pub outcome: Option<String>,
    /// Epoch seconds; 0 when the gateway could not read it.
    pub started_at: i64,
    pub ended_at: Option<i64>,
    /// `ended_at - started_at`; `None` while the run is open.
    pub elapsed_seconds: Option<i64>,
    /// The worker's handoff summary.
    pub summary: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanComment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: i64,
}

/// `_attachment_dict` (`plugin_api.py:195-199`) without the path on the gateway host.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanAttachment {
    pub id: i64,
    pub filename: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub uploaded_by: Option<String>,
    pub created_at: i64,
}

/// Per-status counts returned by `GET /boards` (`counts` object), used by `kanban_needs_you` to
/// skip boards with no blocked or review cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct KanbanStatusCounts {
    pub blocked: u32,
    pub review: u32,
}

/// A board of the switcher (`GET /boards`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanBoardInfo {
    pub slug: String,
    /// The display name (`board.json`), else the slug.
    pub name: String,
    pub description: Option<String>,
    /// The gateway's active board, the one `kanban_board` reads without a slug.
    pub current: bool,
    pub archived: bool,
    /// Live (not archived) cards.
    pub total: u32,
    /// Present when the plugin included a `counts` object on the board row.
    pub counts: Option<KanbanStatusCounts>,
}

/// Why a Kanban task needs human attention (D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KanbanNeedKind {
    Input,
    Review,
}

/// A Kanban task waiting on the user (D1, D4).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KanbanNeed {
    pub gateway: Option<String>,
    pub board: String,
    pub board_name: String,
    pub task_id: String,
    pub title: String,
    pub kind: KanbanNeedKind,
    pub reason: Option<String>,
}

/// Result of a gateway-wide `kanban_needs_you` scan.
/// Callers preserve previous items for any board listed in [`failed_boards`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KanbanNeedsScan {
    pub items: Vec<KanbanNeed>,
    pub failed_boards: Vec<String>,
}

/// Typed outcome of a combined comment + ready transition (`kanban_reply_and_resume`,
/// `kanban_request_changes`, M1). Whenever `comment_posted` is true, callers clear the draft so a
/// retry never re-posts the comment.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KanbanReplyOutcome {
    pub comment_posted: bool,
    pub resumed: bool,
    pub message: Option<String>,
}

/// Fields to create a Kanban task (`POST /tasks`, `plugin_api.py:416-459`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanCreateTask {
    pub title: String,
    pub body: Option<String>,
    pub assignee: Option<String>,
    pub tenant: Option<String>,
    pub priority: i64,
    /// Optional single parent task id (sent as `parents: [id]`).
    pub parent: Option<String>,
    pub triage: bool,
    /// One key per form instance, reused across retries to avoid duplicates.
    pub idempotency_key: Option<String>,
}

/// Result of `POST /tasks`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanCreatedTask {
    pub task_id: String,
    pub status: Option<String>,
    /// Present when a ready assigned task may sit idle (e.g. no dispatcher running).
    pub warning: Option<String>,
}

/// Result of `POST /tasks/{id}/specify` and `POST /tasks/{id}/decompose`.
/// A server refusal (`ok == false`) is returned as `Ok(outcome)` with `reason`, not an error.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KanbanAuxOutcome {
    pub ok: bool,
    pub task_id: String,
    pub reason: Option<String>,
    pub new_title: Option<String>,
    pub fanout: bool,
    pub child_ids: Vec<String>,
}

/// Result of `POST /dispatch` (nudge dispatcher).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct KanbanDispatchOutcome {
    pub spawned: u32,
    pub promoted: u32,
    pub reclaimed: u32,
    pub skipped_locked: bool,
}

/// An integer field (epoch seconds, ids, priorities); a float is cut to whole seconds.
fn int(v: &Value, key: &str) -> Option<i64> {
    let n = v.get(key)?;
    n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
}

/// A count, 0 when absent or not a number.
fn count(v: Option<&Value>, key: &str) -> u32 {
    v.and_then(|v| int(v, key)).map_or(0, |n| n.clamp(0, i64::from(u32::MAX)) as u32)
}

/// An id, as text: task ids are strings, but a number is kept too. `None` when empty.
fn id_text(v: Option<&Value>) -> Option<String> {
    let text = match v? {
        Value::String(s) => s.clone(),
        n @ Value::Number(_) => value_text(n),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// `board.json`'s `archived` is checked for truth (`plugin_api.py:76`), whatever it holds.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        _ => false,
    }
}

fn objects<'a>(v: Option<&'a Value>) -> impl Iterator<Item = &'a Value> {
    v.and_then(Value::as_array).into_iter().flatten().filter(|x| x.is_object())
}

fn progress(v: Option<&Value>) -> Option<KanbanProgress> {
    let v = v.filter(|p| p.is_object())?;
    Some(KanbanProgress { done: count(Some(v), "done"), total: count(Some(v), "total") })
}

fn card(v: &Value) -> Option<KanbanCard> {
    let links = v.get("link_counts");
    let warnings = v.get("warnings").filter(|w| w.is_object());
    Some(KanbanCard {
        id: id_text(v.get("id"))?,
        title: str_field(v, "title"),
        status: str_field(v, "status"),
        assignee: opt_str_field(v, "assignee"),
        tenant: opt_str_field(v, "tenant"),
        priority: int(v, "priority").unwrap_or(0),
        created_at: int(v, "created_at"),
        started_at: int(v, "started_at"),
        current_run_started_at: int(v, "current_run_started_at"),
        completed_at: int(v, "completed_at"),
        latest_summary: opt_str_field(v, "latest_summary"),
        block_kind: opt_str_field(v, "block_kind"),
        parent_count: count(links, "parents"),
        child_count: count(links, "children"),
        comment_count: count(Some(v), "comment_count"),
        progress: progress(v.get("progress")),
        warning_count: count(warnings, "count"),
        warning_severity: warnings.and_then(|w| opt_str_field(w, "highest_severity")),
    })
}

/// `GET /board`'s answer. Each card goes to the column of its status (the one the plugin put it
/// in when it has none); a status with no column goes to Todo, and archived cards are left out
/// ("archived" is a filter, not a column).
pub(crate) fn parse_board(v: &Value, board: Option<String>) -> KanbanBoard {
    let mut columns: Vec<KanbanColumn> =
        KANBAN_COLUMNS.iter().map(|key| KanbanColumn { key: (*key).to_owned(), cards: Vec::new() }).collect();
    for column in objects(v.get("columns")) {
        let name = column.get("name").and_then(Value::as_str).unwrap_or_default();
        for card in objects(column.get("tasks")).filter_map(card) {
            let status = if card.status.is_empty() { name } else { card.status.as_str() };
            if status == "archived" {
                continue;
            }
            let at = KANBAN_COLUMNS.iter().position(|c| *c == status).unwrap_or(FALLBACK_COLUMN);
            columns[at].cards.push(card);
        }
    }
    let names = |key: &str| -> Vec<String> {
        v.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(|x| id_text(Some(x))).collect()
    };
    KanbanBoard {
        board,
        columns,
        tenants: names("tenants"),
        assignees: names("assignees"),
        latest_event_id: int(v, "latest_event_id").map_or(0, |n| n.max(0) as u64),
        now: int(v, "now"),
    }
}

fn task(v: &Value, fallback_id: &str) -> KanbanTask {
    let warnings = v.get("warnings").filter(|w| w.is_object());
    KanbanTask {
        id: id_text(v.get("id")).unwrap_or_else(|| fallback_id.to_owned()),
        title: str_field(v, "title"),
        body: opt_str_field(v, "body"),
        status: str_field(v, "status"),
        assignee: opt_str_field(v, "assignee"),
        tenant: opt_str_field(v, "tenant"),
        priority: int(v, "priority").unwrap_or(0),
        created_by: opt_str_field(v, "created_by"),
        created_at: int(v, "created_at"),
        started_at: int(v, "started_at"),
        current_run_started_at: int(v, "current_run_started_at"),
        completed_at: int(v, "completed_at"),
        latest_summary: opt_str_field(v, "latest_summary"),
        result: opt_str_field(v, "result"),
        block_kind: opt_str_field(v, "block_kind"),
        last_failure_error: opt_str_field(v, "last_failure_error"),
        warning_count: count(warnings, "count"),
        warning_severity: warnings.and_then(|w| opt_str_field(w, "highest_severity")),
    }
}

fn run(v: &Value) -> KanbanRun {
    let started_at = int(v, "started_at").unwrap_or(0);
    let ended_at = int(v, "ended_at");
    KanbanRun {
        id: int(v, "id").unwrap_or(0),
        profile: opt_str_field(v, "profile"),
        status: str_field(v, "status"),
        outcome: opt_str_field(v, "outcome"),
        started_at,
        ended_at,
        elapsed_seconds: ended_at.filter(|_| started_at > 0).map(|end| (end - started_at).max(0)),
        summary: opt_str_field(v, "summary"),
        error: opt_str_field(v, "error"),
    }
}

/// `GET /tasks/{id}`'s answer; `task_id` stands in for a task row without an id.
pub(crate) fn parse_task_detail(v: &Value, task_id: &str) -> KanbanTaskDetail {
    let known: HashMap<String, &Value> =
        objects(v.get("link_tasks")).filter_map(|row| Some((id_text(row.get("id"))?, row))).collect();
    let linked = |key: &str| -> Vec<KanbanLinkedTask> {
        let ids = v.get("links").and_then(|l| l.get(key)).and_then(Value::as_array).into_iter().flatten();
        ids.filter_map(|id| id_text(Some(id)))
            .map(|id| {
                let row = known.get(&id);
                KanbanLinkedTask {
                    title: row.and_then(|r| opt_str_field(r, "title")),
                    status: row.and_then(|r| opt_str_field(r, "status")),
                    id,
                }
            })
            .collect()
    };
    KanbanTaskDetail {
        task: task(v.get("task").unwrap_or(&Value::Null), task_id),
        comments: objects(v.get("comments"))
            .map(|c| KanbanComment {
                id: int(c, "id").unwrap_or(0),
                author: str_field(c, "author"),
                body: str_field(c, "body"),
                created_at: int(c, "created_at").unwrap_or(0),
            })
            .collect(),
        parents: linked("parents"),
        children: linked("children"),
        child_results: objects(v.get("child_results"))
            .filter_map(|c| {
                Some(KanbanChildResult {
                    id: id_text(c.get("id"))?,
                    title: str_field(c, "title"),
                    status: str_field(c, "status"),
                    latest_summary: opt_str_field(c, "latest_summary"),
                    result: opt_str_field(c, "result"),
                })
            })
            .collect(),
        runs: objects(v.get("runs")).map(run).collect(),
        attachments: objects(v.get("attachments"))
            .map(|a| KanbanAttachment {
                id: int(a, "id").unwrap_or(0),
                filename: str_field(a, "filename"),
                size: int(a, "size").map_or(0, |n| n.max(0) as u64),
                content_type: opt_str_field(a, "content_type"),
                uploaded_by: opt_str_field(a, "uploaded_by"),
                created_at: int(a, "created_at").unwrap_or(0),
            })
            .collect(),
    }
}

/// `GET /boards`' answer: each board is current by its `is_current`, else by the answer's `current`.
pub(crate) fn parse_boards(v: &Value) -> Vec<KanbanBoardInfo> {
    let current = opt_str_field(v, "current");
    objects(v.get("boards"))
        .filter_map(|b| {
            let slug = id_text(b.get("slug"))?;
            Some(KanbanBoardInfo {
                name: opt_str_field(b, "name").unwrap_or_else(|| slug.clone()),
                description: opt_str_field(b, "description"),
                current: b.get("is_current").and_then(Value::as_bool).unwrap_or(current.as_deref() == Some(slug.as_str())),
                archived: truthy(b.get("archived")),
                total: count(Some(b), "total"),
                counts: b.get("counts").filter(|c| c.is_object()).map(|c| KanbanStatusCounts {
                    blocked: count(Some(c), "blocked"),
                    review: count(Some(c), "review"),
                }),
                slug,
            })
        })
        .collect()
}

/// Pure D1 extractor: (`status == "blocked" && block_kind == "needs_input"`) OR
/// (`status == "review"` && unassigned). Always checks `status` before sticky `block_kind`.
pub fn needs_you_from_board_ref(board_slug: &str, board_name: &str, board: &KanbanBoard) -> Vec<KanbanNeed> {
    let mut out = Vec::new();
    for column in &board.columns {
        for card in &column.cards {
            let status = if card.status.is_empty() { column.key.as_str() } else { card.status.as_str() };
            let kind = match status {
                "blocked" if card.block_kind.as_deref() == Some("needs_input") => KanbanNeedKind::Input,
                "review" if card.assignee.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none() => {
                    KanbanNeedKind::Review
                }
                _ => continue,
            };
            out.push(KanbanNeed {
                gateway: None,
                board: board_slug.to_owned(),
                board_name: board_name.to_owned(),
                task_id: card.id.clone(),
                title: card.title.clone(),
                kind,
                reason: card.latest_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
            });
        }
    }
    out
}

/// Exported pure D1 extractor for feeding an open board's 5 s refresh into needs-you reconciliation.
#[uniffi::export]
pub fn needs_you_from_board(board_slug: String, board_name: String, board: KanbanBoard) -> Vec<KanbanNeed> {
    needs_you_from_board_ref(&board_slug, &board_name, &board)
}

fn error_detail(e: &HermesError) -> String {
    match e {
        HermesError::Rpc { message, .. }
        | HermesError::Unavailable { message }
        | HermesError::InvalidConfig { message }
        | HermesError::Connection { message } => message.clone(),
        other => other.to_string(),
    }
}

/// A board slug as the plugin normalises it (`kanban_db.py:378` `_normalize_board_slug`: stripped,
/// lower case); blank is the current board. The plugin checks the rest (400 when malformed).
fn board_slug(board: Option<String>) -> Option<String> {
    board.map(|b| b.trim().to_lowercase()).filter(|b| !b.is_empty())
}

fn task_segment(task_id: &str) -> Result<String> {
    if task_id.trim().is_empty() {
        return Err(HermesError::InvalidConfig { message: "A Kanban task needs an id.".into() });
    }
    crate::http::path_segment(task_id)
}

fn build_create_body(task: &KanbanCreateTask) -> Result<Value> {
    let title = task.title.trim();
    if title.is_empty() {
        return Err(HermesError::InvalidConfig { message: "A Kanban task needs a title.".into() });
    }
    let mut map = Map::new();
    map.insert("title".into(), json!(title));
    if let Some(body) = task.body.as_deref().filter(|s| !s.trim().is_empty()) {
        map.insert("body".into(), json!(body));
    }
    if let Some(assignee) = task.assignee.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("assignee".into(), json!(assignee));
    }
    if let Some(tenant) = task.tenant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("tenant".into(), json!(tenant));
    }
    map.insert("priority".into(), json!(task.priority));
    if let Some(parent) = task.parent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("parents".into(), json!([parent]));
    }
    map.insert("triage".into(), json!(task.triage));
    if let Some(key) = task.idempotency_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("idempotency_key".into(), json!(key));
    }
    Ok(Value::Object(map))
}

fn parse_created_task(v: &Value) -> KanbanCreatedTask {
    let task = v.get("task");
    KanbanCreatedTask {
        task_id: task.and_then(|t| id_text(t.get("id"))).unwrap_or_default(),
        status: task.and_then(|t| opt_str_field(t, "status")),
        warning: opt_str_field(v, "warning"),
    }
}

fn parse_aux_outcome(v: &Value, fallback_id: &str) -> KanbanAuxOutcome {
    let child_ids = v
        .get("child_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| id_text(Some(x)))
        .collect();
    KanbanAuxOutcome {
        ok: v.get("ok").and_then(Value::as_bool).unwrap_or(false),
        task_id: id_text(v.get("task_id")).unwrap_or_else(|| fallback_id.to_owned()),
        reason: opt_str_field(v, "reason"),
        new_title: opt_str_field(v, "new_title"),
        fanout: v.get("fanout").and_then(Value::as_bool).unwrap_or(false),
        child_ids,
    }
}

fn parse_dispatch_outcome(v: &Value) -> KanbanDispatchOutcome {
    let spawned = v
        .get("spawned")
        .and_then(Value::as_array)
        .map(|a| a.len().min(u32::MAX as usize) as u32)
        .unwrap_or_else(|| count(Some(v), "spawned"));
    KanbanDispatchOutcome {
        spawned,
        promoted: count(Some(v), "promoted"),
        reclaimed: count(Some(v), "reclaimed"),
        skipped_locked: v.get("skipped_locked").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// `route` with its query pairs, those without a value left out.
fn kanban_path(route: &str, pairs: &[(&str, Option<&str>)]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        if let Some(value) = value {
            query.append_pair(key, value);
        }
    }
    let query = query.finish();
    if query.is_empty() {
        format!("{KANBAN_ROUTE}/{route}")
    } else {
        format!("{KANBAN_ROUTE}/{route}?{query}")
    }
}

impl HermesClient {
    async fn kanban_write(
        &self,
        gateway_id: &str,
        method: &str,
        route: &str,
        board: Option<String>,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        self.require_rest(gateway_id, "Kanban")?;
        let board = board_slug(board);
        let path = kanban_path(route, &[("board", board.as_deref())]);
        match self.http_timed(gateway_id, method, &path, None, body, KANBAN_WRITE_MAX_BYTES, timeout).await {
            Ok(v) => Ok(v),
            Err(e) if crate::settings::is_missing_endpoint(&e) => {
                Err(HermesError::Unavailable { message: KANBAN_WRITE_UNAVAILABLE.into() })
            }
            Err(e) => Err(e),
        }
    }
    async fn kanban_comment_and_ready(
        &self, gateway_id: String, task_id: String, board: Option<String>, body: String, expected_status: &str,
    ) -> Result<KanbanReplyOutcome> {
        Box::pin(self.kanban_add_comment(gateway_id.clone(), task_id.clone(), board.clone(), body)).await?;
        let fail = |msg: String| Ok(KanbanReplyOutcome { comment_posted: true, resumed: false, message: Some(msg) });
        let detail = match Box::pin(self.kanban_task(gateway_id.clone(), task_id.clone(), board.clone())).await {
            Ok(d) => d,
            Err(e) => return fail(format!("Reply posted; could not verify task status: {}", error_detail(&e))),
        };
        if detail.task.status != expected_status {
            return fail(format!("Reply posted; the task is now {}", detail.task.status));
        }
        match Box::pin(self.kanban_unblock_task(gateway_id, task_id, board)).await {
            Ok(()) => Ok(KanbanReplyOutcome { comment_posted: true, resumed: true, message: None }),
            Err(e) => fail(format!("Reply posted; could not resume: {}", error_detail(&e))),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// The gateway's Kanban boards (`GET /api/plugins/kanban/boards`, `plugin_api.py:1414-1430`),
    /// archived ones left out. `Ok(None)` when the gateway has no `kanban` plugin (see the module
    /// notes): the app hides Kanban for it.
    pub async fn kanban_boards(&self, gateway_id: String) -> Result<Option<Vec<KanbanBoardInfo>>> {
        self.require_rest(&gateway_id, "Kanban")?;
        let path = kanban_path("boards", &[]);
        match self.http_limited(&gateway_id, "GET", &path, None, None, KANBAN_BOARDS_MAX_BYTES).await {
            Ok(v) => Ok(Some(parse_boards(&v))),
            Err(e) if crate::settings::is_missing_endpoint(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// One board in its eight columns (`GET /api/plugins/kanban/board`, `plugin_api.py:292-358`):
    /// `board` is a slug from `kanban_boards` (`None` or blank: the gateway's current board) and
    /// `tenant` keeps only that tenant's tasks. `Ok(None)` when the gateway has no `kanban` plugin;
    /// a board it does not have (or an archived one) is the plugin's `Rpc { code: 404 }`.
    pub async fn kanban_board(&self, gateway_id: String, board: Option<String>, tenant: Option<String>) -> Result<Option<KanbanBoard>> {
        self.require_rest(&gateway_id, "Kanban")?;
        let board = board_slug(board);
        let tenant = tenant.filter(|t| !t.trim().is_empty());
        let path = kanban_path("board", &[("board", board.as_deref()), ("tenant", tenant.as_deref())]);
        match self.http_limited(&gateway_id, "GET", &path, None, None, KANBAN_RESPONSE_MAX_BYTES).await {
            Ok(v) => Ok(Some(parse_board(&v, board))),
            Err(e) if crate::settings::is_missing_endpoint(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// One task's drawer (`GET /api/plugins/kanban/tasks/{id}`, `plugin_api.py:381-413`) on
    /// `board` (`None`: the current board). A blank id, `.` or `..` is refused before anything is
    /// sent; any other id is one percent-encoded path segment. Without the `kanban` plugin:
    /// `HermesError::Unavailable`; a task the board does not have: the plugin's `Rpc { code: 404 }`.
    pub async fn kanban_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<KanbanTaskDetail> {
        let segment = task_segment(&task_id)?;
        self.require_rest(&gateway_id, "Kanban")?;
        let path = kanban_path(&format!("tasks/{segment}"), &[("board", board_slug(board).as_deref())]);
        match self.http_limited(&gateway_id, "GET", &path, None, None, KANBAN_RESPONSE_MAX_BYTES).await {
            Ok(v) => Ok(parse_task_detail(&v, &task_id)),
            Err(e) if crate::settings::is_missing_endpoint(&e) => Err(HermesError::Unavailable { message: KANBAN_MISSING.into() }),
            Err(e) => Err(e),
        }
    }

    /// Create a task (`POST /api/plugins/kanban/tasks`, `plugin_api.py:437-459`).
    pub async fn kanban_create_task(&self, gateway_id: String, board: Option<String>, task: KanbanCreateTask) -> Result<KanbanCreatedTask> {
        let body = build_create_body(&task)?;
        let v = self.kanban_write(&gateway_id, "POST", "tasks", board, Some(body), KANBAN_WRITE_TIMEOUT).await?;
        Ok(parse_created_task(&v))
    }

    /// Add a comment to a task (`POST /api/plugins/kanban/tasks/{id}/comments`, `plugin_api.py:804-811`).
    /// Rejects whitespace-only input before sending and omits `author` so the server defaults it.
    pub async fn kanban_add_comment(&self, gateway_id: String, task_id: String, board: Option<String>, body: String) -> Result<()> {
        let segment = task_segment(&task_id)?;
        if body.trim().is_empty() {
            return Err(HermesError::InvalidConfig { message: "A comment cannot be blank.".into() });
        }
        let route = format!("tasks/{segment}/comments");
        self.kanban_write(&gateway_id, "POST", &route, board, Some(json!({"body": body})), KANBAN_WRITE_TIMEOUT).await?;
        Ok(())
    }

    /// Unblock a blocked or scheduled task (`PATCH /api/plugins/kanban/tasks/{id}` with
    /// `{"status": "ready"}`, `plugin_api.py:586-587`); the server re-gates on parents/review.
    pub async fn kanban_unblock_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<()> {
        let route = format!("tasks/{}", task_segment(&task_id)?);
        self.kanban_write(&gateway_id, "PATCH", &route, board, Some(json!({"status": "ready"})), KANBAN_WRITE_TIMEOUT).await?;
        Ok(())
    }

    /// Reassign or unassign (`assignee: None`) a task via `PATCH /api/plugins/kanban/tasks/{id}`
    /// (`{"assignee": ...}`). Never sends a JSON `profile` key (SSH `native-http` tickets answer
    /// 403). When `reclaim_first` is true, first stops the worker via `POST /tasks/{id}/reclaim`
    /// (tolerating a 409 if the worker already stopped) before sending the PATCH.
    pub async fn kanban_reassign_task(
        &self,
        gateway_id: String,
        task_id: String,
        board: Option<String>,
        assignee: Option<String>,
        reclaim_first: bool,
    ) -> Result<()> {
        let segment = task_segment(&task_id)?;
        if reclaim_first {
            let reclaim = format!("tasks/{segment}/reclaim");
            match self.kanban_write(&gateway_id, "POST", &reclaim, board.clone(), Some(json!({})), KANBAN_WRITE_TIMEOUT).await {
                Ok(_) | Err(HermesError::Rpc { code: 409, .. }) => {}
                Err(e) => return Err(e),
            }
        }
        // `plugin_api.py:701` skips `assign_task` when `payload.assignee is None` and treats `""`
        // as unassign (`payload.assignee or None`).
        let target = assignee.as_deref().map(str::trim).unwrap_or("");
        let route = format!("tasks/{segment}");
        self.kanban_write(&gateway_id, "PATCH", &route, board, Some(json!({"assignee": target})), KANBAN_WRITE_TIMEOUT).await?;
        Ok(())
    }

    /// Stop a running task's worker and release its claim (`POST /api/plugins/kanban/tasks/{id}/reclaim`).
    pub async fn kanban_reclaim_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<()> {
        let route = format!("tasks/{}/reclaim", task_segment(&task_id)?);
        self.kanban_write(&gateway_id, "POST", &route, board, Some(json!({})), KANBAN_WRITE_TIMEOUT).await?;
        Ok(())
    }

    /// Flesh out a triage task via the auxiliary LLM (`POST /api/plugins/kanban/tasks/{id}/specify`,
    /// 150 s timeout). Non-OK outcomes return `Ok(outcome)` with `reason`.
    pub async fn kanban_specify_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<KanbanAuxOutcome> {
        let route = format!("tasks/{}/specify", task_segment(&task_id)?);
        let v = self.kanban_write(&gateway_id, "POST", &route, board, Some(json!({})), KANBAN_SPECIFY_TIMEOUT).await?;
        Ok(parse_aux_outcome(&v, &task_id))
    }

    /// Fan a triage task out into subtasks or refine it in place
    /// (`POST /api/plugins/kanban/tasks/{id}/decompose`, 210 s timeout).
    pub async fn kanban_decompose_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<KanbanAuxOutcome> {
        let route = format!("tasks/{}/decompose", task_segment(&task_id)?);
        let v = self.kanban_write(&gateway_id, "POST", &route, board, Some(json!({})), KANBAN_DECOMPOSE_TIMEOUT).await?;
        Ok(parse_aux_outcome(&v, &task_id))
    }

    /// Nudge the board's dispatcher (`POST /api/plugins/kanban/dispatch`).
    pub async fn kanban_dispatch(&self, gateway_id: String, board: Option<String>) -> Result<KanbanDispatchOutcome> {
        let v = self.kanban_write(&gateway_id, "POST", "dispatch", board, None, KANBAN_WRITE_TIMEOUT).await?;
        Ok(parse_dispatch_outcome(&v))
    }

    /// Permanently delete a task (`DELETE /api/plugins/kanban/tasks/{id}`).
    pub async fn kanban_delete_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<()> {
        let route = format!("tasks/{}", task_segment(&task_id)?);
        self.kanban_write(&gateway_id, "DELETE", &route, board, None, KANBAN_WRITE_TIMEOUT).await?;
        Ok(())
    }

    /// Scan `gateway_id` for tasks that need the user (D1, D4). Reads `GET /boards`, then fetches
    /// `GET /board?board=<slug>` only for non-archived boards whose `counts` show blocked or review
    /// cards or that appear in `prior_boards` (confirming clearance even on transient `{}` counts).
    /// Older plugins without `counts` fall back to the current board only. At most 10 boards are
    /// fetched per scan (current first); per-board errors are isolated in `failed_boards`.
    pub async fn kanban_needs_you(&self, gateway_id: String, prior_boards: Vec<String>) -> Result<Option<KanbanNeedsScan>> {
        let Some(boards) = Box::pin(self.kanban_boards(gateway_id.clone())).await? else { return Ok(None) };
        let mut live: Vec<KanbanBoardInfo> = boards.into_iter().filter(|b| !b.archived).collect();
        if live.is_empty() {
            return Ok(Some(KanbanNeedsScan { items: Vec::new(), failed_boards: Vec::new() }));
        }
        live.sort_by_key(|b| !b.current);
        let prior: HashSet<String> = prior_boards.into_iter().filter_map(|s| board_slug(Some(s))).collect();
        let has_counts = live.iter().any(|b| b.counts.is_some());
        let has_current = live.iter().any(|b| b.current);
        let candidates: Vec<KanbanBoardInfo> = live
            .into_iter()
            .enumerate()
            .filter(|(idx, b)| {
                if !has_counts {
                    if has_current { b.current } else { *idx == 0 }
                } else {
                    prior.contains(&b.slug)
                        || b.counts.is_some_and(|c| c.blocked > 0 || c.review > 0)
                        || (b.counts.is_none() && b.current)
                }
            })
            .map(|(_, b)| b)
            .collect();

        let mut items = Vec::new();
        let mut failed_boards = Vec::new();
        for (idx, info) in candidates.into_iter().enumerate() {
            if idx >= KANBAN_NEEDS_MAX_BOARDS {
                if prior.contains(&info.slug) { failed_boards.push(info.slug); }
                continue;
            }
            match Box::pin(self.kanban_board(gateway_id.clone(), Some(info.slug.clone()), None)).await {
                Ok(Some(board)) => items.extend(needs_you_from_board_ref(&info.slug, &info.name, &board).into_iter().map(|mut n| {
                    n.gateway = Some(gateway_id.clone());
                    n
                })),
                Ok(None) => return Ok(None),
                Err(HermesError::Rpc { code: 404, .. }) => {}
                Err(e @ HermesError::NotConnected) => return Err(e),
                Err(_) => failed_boards.push(info.slug),
            }
        }
        Ok(Some(KanbanNeedsScan { items, failed_boards }))
    }

    /// Approve a review task (`PATCH /api/plugins/kanban/tasks/{id}` with exactly `{"status":"done"}`,
    /// never sending `result`, `summary`, or `profile`, D3).
    pub async fn kanban_approve_task(&self, gateway_id: String, task_id: String, board: Option<String>) -> Result<()> {
        let route = format!("tasks/{}", task_segment(&task_id)?);
        self.kanban_write(&gateway_id, "PATCH", &route, board, Some(json!({"status": "done"})), KANBAN_WRITE_TIMEOUT).await?;
        Ok(())
    }

    /// Post a reply comment on a blocked task, verify via one fresh pinned GET that it is still
    /// `blocked`, and only then PATCH `{"status":"ready"}` (D10, M1).
    pub async fn kanban_reply_and_resume(&self, gateway_id: String, task_id: String, board: Option<String>, body: String) -> Result<KanbanReplyOutcome> {
        self.kanban_comment_and_ready(gateway_id, task_id, board, body, "blocked").await
    }

    /// Post a review comment, verify via one fresh pinned GET that the task is still in `review`,
    /// and only then PATCH `{"status":"ready"}` to reopen it for the implementer (D3, M1).
    pub async fn kanban_request_changes(&self, gateway_id: String, task_id: String, board: Option<String>, body: String) -> Result<KanbanReplyOutcome> {
        self.kanban_comment_and_ready(gateway_id, task_id, board, body, "review").await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(board: &KanbanBoard) -> Vec<(&str, Vec<&str>)> {
        board.columns.iter().map(|c| (c.key.as_str(), c.cards.iter().map(|x| x.id.as_str()).collect())).collect()
    }

    #[test]
    fn a_board_always_has_its_eight_columns_whatever_the_answer_holds() {
        for answer in [json!(null), json!({}), json!({"columns": "no"}), json!({"columns": [1, null, {"tasks": 3}]})] {
            let board = parse_board(&answer, None);
            let empty: Vec<(&str, Vec<&str>)> = KANBAN_COLUMNS.iter().map(|k| (*k, Vec::new())).collect();
            assert_eq!(keys(&board), empty, "{answer}");
            assert_eq!((board.latest_event_id, board.now), (0, None));
            assert!(board.tenants.is_empty() && board.assignees.is_empty());
        }
    }

    #[test]
    fn a_card_goes_to_its_status_column_and_an_unknown_status_to_todo() {
        let answer = json!({
            "columns": [
                {"name": "review", "tasks": [{"id": "r1", "status": "review", "title": "In review"}]},
                {"name": "scheduled", "tasks": [{"id": "s1", "status": "scheduled", "title": "Scheduled"}]},
                {"name": "done", "tasks": [{"id": "d1", "status": "done"}]},
                {"name": "todo", "tasks": [{"id": "t1", "status": "todo"}, {"id": "t2", "status": "someday"}]},
                // No status: the column the plugin put it in.
                {"name": "blocked", "tasks": [{"id": "b1", "block_kind": "needs_input"}, {"id": 42, "status": null}]},
                {"name": "archived", "tasks": [{"id": "a1", "status": "archived"}]},
                // No id: nothing to open, so no card.
                {"name": "ready", "tasks": [{"title": "orphan"}, {"id": "", "status": "ready"}]},
            ],
            "tenants": ["acme", 7, null], "assignees": ["coder"], "latest_event_id": 12.0, "now": 1_700_000_000,
            "extra": {"ignored": true},
        });
        let board = parse_board(&answer, Some("lab".into()));
        assert_eq!(
            keys(&board),
            [
                ("triage", vec![]),
                ("todo", vec!["t1", "t2"]),
                ("scheduled", vec!["s1"]),
                ("ready", vec![]),
                ("running", vec![]),
                ("blocked", vec!["b1", "42"]),
                ("review", vec!["r1"]),
                ("done", vec!["d1"]),
            ]
        );
        let todo = board.columns.iter().find(|c| c.key == "todo").unwrap();
        assert_eq!(todo.cards[1].status, "someday");
        let blocked = board.columns.iter().find(|c| c.key == "blocked").unwrap();
        assert_eq!(blocked.cards[0].block_kind.as_deref(), Some("needs_input"));
        assert_eq!(blocked.cards[1].block_kind, None);
        assert_eq!(board.board.as_deref(), Some("lab"));
        assert_eq!(board.tenants, ["acme", "7"]);
        assert_eq!((board.latest_event_id, board.now), (12, Some(1_700_000_000)));
    }

    #[test]
    fn card_fields_of_the_wrong_type_read_as_absent() {
        let answer = json!({"columns": [{"name": "running", "tasks": [{
            "id": "x", "title": 5, "status": "running", "assignee": "", "tenant": ["a"], "priority": "high",
            "created_at": 1_000.9, "started_at": "soon", "current_run_started_at": null, "block_kind": 12,
            "link_counts": {"parents": -3, "children": "two"}, "comment_count": 4_294_967_296_i64,
            "progress": [1, 2], "warnings": {"count": 1, "highest_severity": 3},
        }]}]});
        let parsed = parse_board(&answer, None);
        let card = &parsed.columns.iter().find(|c| c.key == "running").unwrap().cards[0];
        assert_eq!(card.title, "");
        assert_eq!((card.assignee.as_deref(), card.tenant.as_deref(), card.block_kind.as_deref()), (None, None, None));
        assert_eq!((card.priority, card.created_at, card.started_at, card.current_run_started_at), (0, Some(1_000), None, None));
        assert_eq!((card.parent_count, card.child_count, card.comment_count), (0, 0, u32::MAX));
        assert_eq!(card.progress, None);
        assert_eq!((card.warning_count, card.warning_severity.as_deref()), (1, None));
    }

    #[test]
    fn a_task_detail_without_rows_keeps_the_id_it_was_asked_for() {
        let detail = parse_task_detail(&json!({"links": {"parents": ["p1", 2]}, "runs": [{"started_at": 0, "ended_at": 50}]}), "t_9");
        assert_eq!(detail.task.id, "t_9");
        assert_eq!(detail.task.title, "");
        let parents: Vec<&str> = detail.parents.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(parents, ["p1", "2"]);
        assert!(detail.parents.iter().all(|p| p.title.is_none() && p.status.is_none()));
        assert!(detail.children.is_empty() && detail.comments.is_empty() && detail.attachments.is_empty());
        // A run whose start the gateway could not read has no duration.
        assert_eq!((detail.runs[0].started_at, detail.runs[0].ended_at, detail.runs[0].elapsed_seconds), (0, Some(50), None));
    }

    #[test]
    fn a_board_is_current_by_its_flag_else_by_the_answer() {
        let answer = json!({"boards": [
            {"slug": "default", "name": "Default", "total": 3},
            {"slug": "lab", "is_current": false, "archived": 1_700_000_000, "description": "Experiments"},
            {"name": "no slug"},
        ], "current": "default"});
        let boards = parse_boards(&answer);
        let rows: Vec<(&str, &str, bool, bool, u32)> =
            boards.iter().map(|b| (b.slug.as_str(), b.name.as_str(), b.current, b.archived, b.total)).collect();
        assert_eq!(rows, [("default", "Default", true, false, 3), ("lab", "lab", false, true, 0)]);
        assert_eq!(boards[1].description.as_deref(), Some("Experiments"));
        assert!(parse_boards(&json!([])).is_empty());
    }

    #[test]
    fn board_slugs_are_normalised_and_blank_is_the_current_board() {
        assert_eq!(board_slug(Some("  Lab ".into())).as_deref(), Some("lab"));
        assert_eq!(board_slug(Some("   ".into())), None);
        assert_eq!(board_slug(None), None);
        assert_eq!(kanban_path("board", &[("board", None), ("tenant", Some("a b&c"))]), "/api/plugins/kanban/board?tenant=a+b%26c");
        assert_eq!(kanban_path("boards", &[]), "/api/plugins/kanban/boards");
    }

    #[test]
    fn create_body_validates_title_and_omits_blank_optionals() {
        let blank = KanbanCreateTask {
            title: "   ".into(),
            body: None,
            assignee: None,
            tenant: None,
            priority: 0,
            parent: None,
            triage: false,
            idempotency_key: None,
        };
        assert!(matches!(build_create_body(&blank), Err(HermesError::InvalidConfig { .. })));

        let full = KanbanCreateTask {
            title: "  Ship K2  ".into(),
            body: Some("## Details".into()),
            assignee: Some(" coder ".into()),
            tenant: Some(" acme ".into()),
            priority: 2,
            parent: Some(" t_plan ".into()),
            triage: true,
            idempotency_key: Some("k-1".into()),
        };
        assert_eq!(
            build_create_body(&full).unwrap(),
            json!({
                "title": "Ship K2",
                "body": "## Details",
                "assignee": "coder",
                "tenant": "acme",
                "priority": 2,
                "parents": ["t_plan"],
                "triage": true,
                "idempotency_key": "k-1",
            })
        );
        let minimal = KanbanCreateTask {
            title: "Minimal".into(),
            body: Some("  ".into()),
            assignee: Some(" ".into()),
            tenant: Some("".into()),
            priority: 0,
            parent: Some("  ".into()),
            triage: false,
            idempotency_key: Some("".into()),
        };
        let built = build_create_body(&minimal).unwrap();
        assert_eq!(built, json!({"title": "Minimal", "priority": 0, "triage": false}));
        assert!(built.get("profile").is_none());
    }

    #[test]
    fn write_outcomes_and_missing_endpoint_match_tolerantly() {
        assert_eq!(
            parse_created_task(&json!({"task": {"id": "t_1", "status": "ready"}, "warning": "No dispatcher"})),
            KanbanCreatedTask { task_id: "t_1".into(), status: Some("ready".into()), warning: Some("No dispatcher".into()) }
        );
        assert_eq!(
            parse_aux_outcome(&json!({"ok": true, "task_id": "t_1", "fanout": true, "child_ids": ["c1", 2]}), "fallback"),
            KanbanAuxOutcome {
                ok: true,
                task_id: "t_1".into(),
                reason: None,
                new_title: None,
                fanout: true,
                child_ids: vec!["c1".into(), "2".into()],
            }
        );
        assert_eq!(
            parse_aux_outcome(&json!({"ok": false, "reason": "no aux model"}), "t_9"),
            KanbanAuxOutcome {
                ok: false,
                task_id: "t_9".into(),
                reason: Some("no aux model".into()),
                new_title: None,
                fanout: false,
                child_ids: vec![],
            }
        );
        assert_eq!(
            parse_dispatch_outcome(&json!({"spawned": [["t1", "coder", "/w"]], "promoted": 2, "reclaimed": 1, "skipped_locked": false})),
            KanbanDispatchOutcome { spawned: 1, promoted: 2, reclaimed: 1, skipped_locked: false }
        );
        assert_eq!(
            parse_dispatch_outcome(&json!({"skipped_locked": true})),
            KanbanDispatchOutcome { spawned: 0, promoted: 0, reclaimed: 0, skipped_locked: true }
        );

        for msg in ["Not Found", "Plugin not found", "No such API endpoint", "No such API endpoint: /api/plugins/kanban/board", ""] {
            assert!(
                crate::settings::is_missing_endpoint(&HermesError::Rpc { code: 404, message: msg.into() }),
                "{msg:?} should count as missing endpoint"
            );
        }
        for msg in ["task t_1 not found", "board 'x' does not exist", "profile 'work' not found"] {
            assert!(
                !crate::settings::is_missing_endpoint(&HermesError::Rpc { code: 404, message: msg.into() }),
                "{msg:?} is a resource 404, not a missing endpoint"
            );
        }
    }
}
