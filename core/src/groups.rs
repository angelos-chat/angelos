//! Group chats the gateway runs (desktop's "canonical groups": `plugins/hermes-bots/canonical-groups.ts`,
//! `canonical-group-workspace.tsx`, `canonical-group-send.ts`, `canonical-group-peers.ts`, upstream
//! `bba2061988e`). A room lives on one gateway (its home) under one profile; its bots take turns there
//! and the client reads the durable log (`groups.log`) plus the live state (`groups.state`). There is no
//! token stream: member turns run on hidden sessions the client never attaches to.
//!
//! What the client keeps, as desktop does:
//! - a per-room log cursor (authority epoch + last seq), so a refresh reads only what is new and a
//!   re-hosted room (new epoch) or a shorter log starts again from 0;
//! - one durable send intent per room (`group-sends.json` beside the registry): an uncertain send is
//!   retried with the same `event_id`, which the owner maps to the event it already stored, so a
//!   message is never posted twice; a refusal marked `admitted: false` hands the words back for editing;
//! - one Stop `cancel_id` per room across uncertain replies;
//! - one create request per dialog key across a lost reply (the same `room_id`, so a retry opens the
//!   room it may already have made);
//! - when it last seated each peer member (in memory), to renew the peer's grant before it lapses.
//!
//! Peers (bots on another gateway): the room is created on the home with the member pinned to its own
//! gateway's installation and catalog; `groups.peer.invite` on that gateway mints a grant, and
//! `groups.peer.register` on the home binds it. The grant only passes through this client.
//!
//! Every call names the room's `profile` (desktop always does, `canonical-groups.ts:62-80`); `None`
//! means the socket's own home. Nothing here runs gateway logic.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::connection::Failure;
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field, str_list};

/// The journal of unconfirmed sends, beside the gateway registry.
const SENDS_FILE: &str = "group-sends.json";
/// `groups.log` page size (`canonical-group-workspace.tsx` `readLogAfter`).
const LOG_PAGE: u32 = 100;
/// `groups.list` page size (`listCanonicalRooms`).
const LIST_PAGE: u32 = 100;
/// A room seats two to six bots (`validate_roster`).
const MIN_MEMBERS: usize = 2;
const MAX_MEMBERS: usize = 6;
/// `hosted_room_attachments.py`: 15 MB a file.
const MAX_ATTACHMENT_BYTES: usize = 15 * 1024 * 1024;
/// `MAX_ROOM_NOTES_BYTES`.
pub const MAX_ROOM_NOTES_BYTES: u32 = 4096;
/// Uploads and downloads move up to 15 MB of base64.
const ATTACHMENT_TIMEOUT_MS: u64 = 120_000;
/// `canonical-group-peers.ts` `LIFETIME` / `HORIZON`.
const PEER_TTL_SECONDS: u64 = 86_400;
const PEER_STATUS_TTL_SECONDS: u64 = 30 * 86_400;
/// `SEAT_FRESH_MS`, `RENEW_AGAIN_MS`, `SEND_WAIT_MS`.
const SEAT_FRESH: Duration = Duration::from_secs(20 * 60 * 60);
const RENEW_AGAIN: Duration = Duration::from_secs(5 * 60);
const RENEW_WAIT: Duration = Duration::from_secs(45);

// The reader's words (desktop `canonical-group-locales.ts`, English).
const SEND_REFUSED: &str = "The gateway refused this message. Edit it and send again.";
const SEND_MAYBE: &str = "This message may already have been sent. Retry sends the same message; it will not be posted twice.";
const SEND_UNCONFIRMED: &str = "The gateway did not confirm this message. Retry sends the same message; it will not be posted twice.";
const ACTION_UNCONFIRMED: &str = "Could not confirm this action. Refresh the group chat to check its status.";
const LOG_OUT_OF_ORDER: &str = "Could not load more of this group chat's history.";
const CREATE_REFUSED: &str = "The gateway could not create this group chat.";
const CREATE_UNCERTAIN: &str = "The gateway did not answer, so this group chat may already exist. Try again to open it. It will not be created twice.";
const CREATE_ENDED: &str = "The gateway refused this group chat, so it may have been changed or removed somewhere else. Try again to start a new one.";
const CREATE_SIZE: &str = "A group chat needs two to six bots.";
const CREATE_DUPLICATE: &str = "A group chat needs bots with different profiles and handles; @all and @everyone are reserved.";
const CREATE_PEER_OWNER: &str = "This gateway cannot seat bots from other computers. Update Hermes there, then try again.";
const DISBAND_UNCONFIRMED: &str = "Could not confirm that the group chat ended. A bot's computer may be asleep or offline. Try again once it is back.";

// MARK: - Records

/// How a gateway runs group chats (`canonical-group-capabilities.ts` `groupExecutionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GroupsMode {
    /// The gateway runs rooms itself (`driver: true`).
    Canonical,
    /// A backend so old it only knows the desktop-driven rooms this app does not port.
    Legacy,
    /// It owns rooms but its driver is stopped, or the answer was malformed.
    Unavailable,
    /// No `groups.*` at all (`-32601`).
    Unsupported,
}

/// Whether a gateway can lend one of its bots to a room on another gateway
/// (`canonical-group-peers.ts` `peerTargetState`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupPeerTarget {
    pub ready: bool,
    /// Its installation (`authority_gateway_id`, `install:<id>`): what a pinned member names.
    pub gateway: Option<String>,
    pub catalog_digest: Option<String>,
    /// It grants the renewal horizon (`peer_renewal_horizon`).
    pub renewal: bool,
    /// Why not, as the gateway or the catalog checks name it.
    pub reason: Option<String>,
}

/// `groups.capabilities`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupCapabilities {
    pub mode: GroupsMode,
    /// The methods it lists; `None` when the answer lists none (every control is offered).
    pub methods: Option<Vec<String>>,
    pub features: Vec<String>,
    pub authority_gateway_id: Option<String>,
    /// The profiles `groups.create` will seat for this caller; `None` on gateways that predate it.
    pub seatable_profiles: Option<Vec<String>>,
    /// It can own a room with bots from other gateways (`groupSeatsPeers`).
    pub seats_peers: bool,
    /// Whether it can lend the asked profile's bot to another gateway's room.
    pub lend: GroupPeerTarget,
}

/// A member pinned to another gateway (`target: {kind: "peer", …}`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupPeerPin {
    pub installation_id: String,
    pub capability_digest: String,
    /// The profile that gateway lends.
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupMember {
    pub member_id: String,
    pub profile: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub peer: Option<GroupPeerPin>,
}

/// A room (`Room`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupRoom {
    pub room_id: String,
    pub name: String,
    pub members: Vec<GroupMember>,
    pub authority_gateway_id: String,
    pub authority_epoch: i64,
    pub revision: i64,
    /// Unix seconds.
    pub created_at: f64,
    pub updated_at: f64,
    pub disbanded_at: Option<f64>,
    pub latest_seq: Option<i64>,
}

/// `RoomContext`: the room's purpose, shared notes and routing (`everyone`, `lead`, `auto`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupContext {
    pub purpose: String,
    pub notes: String,
    pub routing: Option<String>,
    pub lead_member_id: Option<String>,
}

/// Something the room waits on the person for (`driver_status.pending_actions`): an approval, or a
/// turn to Retry or Discard.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupPendingAction {
    /// `approval`, `retry` or `discard`.
    pub kind: String,
    pub member_id: String,
    pub task_id: String,
    pub execution_generation: i64,
    pub request_id: Option<String>,
    /// What the approval would run (a synthetic `<tool> (` label is not a command).
    pub command: Option<String>,
    pub description: Option<String>,
    /// The choices the driver offers (`once`, `deny`).
    pub choices: Vec<String>,
    /// Allow once may be offered (`canonicalApprovalPreview`).
    pub reviewable: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupMemberActivity {
    pub member_id: String,
    pub status: String,
    pub thread_id: Option<String>,
    pub round_index: Option<i64>,
    pub started_at: Option<f64>,
    pub tool: Option<String>,
    pub progress_at: Option<f64>,
}

/// A pinned member's route as the home reports it: `ready`, `needs_reauthorization`,
/// `unavailable`, or `missing` (not registered yet).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupPeerStatus {
    pub member_id: String,
    pub status: String,
}

/// `driver_status`; absent when the room's driver is down (sending is then blocked).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupDriverStatus {
    pub running: bool,
    pub working: bool,
    pub blocked: bool,
    pub counts: HashMap<String, i64>,
    pub pending_actions: Vec<GroupPendingAction>,
    pub member_activity: Vec<GroupMemberActivity>,
    pub last_error: Option<String>,
    pub max_rounds: Option<i64>,
    pub max_continues: Option<i64>,
    pub routing_modes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupRoomState {
    pub room: GroupRoom,
    pub context: Option<GroupContext>,
    pub driver: Option<GroupDriverStatus>,
    /// The gateway pushes `groups.changed` for this room, so polling is only a backstop.
    pub change_events: bool,
    /// Every pinned member and whether it has joined.
    pub peers: Vec<GroupPeerStatus>,
}

/// A file in a message (the five-field manifest `groups.send` takes).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupAttachment {
    pub attachment_id: String,
    /// `image`, `pdf` or `file`.
    pub kind: String,
    pub name: String,
    pub mime: String,
    pub size: Option<u64>,
}

/// How the room shows a log event (`canonical-group-history.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GroupEventRole {
    /// A bubble: `message`, `message.user`, `message.member`.
    Message,
    /// A one-line notice: failed / cancelled / deferred turns, an unavailable member, Stop,
    /// disband, lost ownership.
    Notice,
    /// `room.activity` with `status: bounded`: the discussion paused at its limit.
    Paused,
    /// `room.assignment`: the lead picked who answers.
    Assigned,
    /// `room.routed`: the router picked who answers.
    Routed,
    /// `room.continued`.
    Continued,
    /// Bookkeeping the room does not show.
    Hidden,
}

/// One `groups.log` event.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupEvent {
    pub room_id: String,
    pub seq: i64,
    pub event_id: String,
    pub kind: String,
    pub role: GroupEventRole,
    pub actor_kind: String,
    pub actor_id: String,
    pub actor_profile: Option<String>,
    pub actor_display_name: Option<String>,
    /// Sent from this app or another of the owner's clients (`user/desktop`, unnamed).
    pub own: bool,
    /// A scheduled post (`cron:` / `cron-notice:` actor).
    pub scheduled: bool,
    /// Unix seconds.
    pub created_at: f64,
    /// `payload.text`, else `payload.content`.
    pub text: String,
    pub thread_id: Option<String>,
    pub discussion_event_id: Option<String>,
    /// The member a notice is about (`payload.member_id`), or the member who spoke.
    pub member_id: Option<String>,
    pub status: Option<String>,
    /// `payload.error`, else `reason`, else `reason_code`.
    pub reason: Option<String>,
    /// `room.assignment` / `room.routed` picks (`member_ids`), and the lead.
    pub member_ids: Vec<String>,
    pub lead_member_id: Option<String>,
    pub attachments: Vec<GroupAttachment>,
    pub payload_json: String,
}

/// One refresh of a room: its state and the log events past the client's cursor.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupRoomRead {
    pub state: GroupRoomState,
    pub events: Vec<GroupEvent>,
    /// `events` is the whole log (first read, a fresh read, a new authority epoch or a shorter log):
    /// replace what is shown instead of appending.
    pub replaced: bool,
}

/// A paused discussion (`pausedDiscussions`): how much it said, and whether Continue still applies.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupPause {
    pub seq: i64,
    pub count: u32,
    pub actionable: bool,
}

/// What the person typed.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupDraft {
    pub text: String,
    /// A reply continues that message's thread; `None` starts a new one.
    pub thread_id: Option<String>,
    pub attachments: Vec<GroupAttachment>,
}

/// The room's one unconfirmed send.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupPendingSend {
    pub event_id: String,
    pub text: String,
    pub thread_id: Option<String>,
    pub attachments: Vec<GroupAttachment>,
    pub attempts: u32,
    /// Nothing of it reached the room: the words are back for editing.
    pub handed_back: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum GroupSendOutcome {
    /// The owner confirmed this exact send.
    Sent { event: GroupEvent },
    /// Refused before anything was posted (`admitted: false`): edit and send again.
    HandedBack { message: String, pending: GroupPendingSend },
    /// It may have posted: Retry sends the same `event_id`, which never posts twice.
    Kept { message: String, pending: GroupPendingSend },
}

/// A bot picked for a new room.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupMemberPick {
    /// The gateway the bot lives on (the room's home, or another one: a peer).
    pub gateway_id: String,
    pub profile: String,
    /// Its `@handle` (the profile name unless the roster says otherwise).
    pub handle: String,
    pub display_name: Option<String>,
    /// The gateway's name, which tells two same-named bots apart.
    pub connection_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupJoinProblem {
    pub member_id: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GroupCreateOutcome {
    pub room: GroupRoom,
    /// Peer members that have not joined yet (Retry in the room seats them).
    pub unjoined: Vec<GroupJoinProblem>,
}

// MARK: - Client state

#[derive(Debug, Default, Clone)]
struct Cursor {
    epoch: Option<i64>,
    last_seq: i64,
}

#[derive(Debug, Clone)]
struct CreateIntent {
    payload: Value,
    uncertain: bool,
}

/// What the client keeps per room between calls.
#[derive(Default)]
pub(crate) struct GroupsState {
    cursors: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Cursor>>>>,
    stops: Mutex<HashMap<String, String>>,
    creates: Mutex<HashMap<String, CreateIntent>>,
    /// room key + member id → when this client last seated it.
    seated: Mutex<HashMap<String, Instant>>,
}

/// Process-wide lock serializing read-modify-write access to `group-sends.json` across both
/// `HermesClient` calls and `MultiGatewayManager::remove_gateway` sweeps.
static JOURNAL_LOCK: Mutex<()> = Mutex::new(());

fn key_matches_gateway(key: &str, gateway_id: &str) -> bool {
    serde_json::from_str::<Value>(key)
        .ok()
        .and_then(|v| v.as_array()?.first()?.as_str().map(|g| g == gateway_id))
        .unwrap_or(false)
}

/// Remove every persisted send-journal entry belonging to `gateway_id` from `group-sends.json`.
pub(crate) fn purge_gateway_journal(config_dir: &std::path::Path, gateway_id: &str) {
    if config_dir.as_os_str().is_empty() {
        return;
    }
    let _guard = lock(&JOURNAL_LOCK);
    let path = config_dir.join(SENDS_FILE);
    if !path.exists() {
        return;
    }
    let mut sends = read_journal(&path);
    let before = sends.len();
    sends.retain(|k, _| !key_matches_gateway(k, gateway_id));
    if sends.len() != before {
        let _ = write_journal(&path, &sends);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn room_key(gateway_id: &str, profile: &Option<String>, room_id: &str) -> String {
    json!([gateway_id, profile.as_deref().unwrap_or(""), room_id]).to_string()
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

// MARK: - Parsing

fn opt_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn opt_i64(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn nonblank(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn parse_member(v: &Value) -> Option<GroupMember> {
    let member_id = opt_str_field(v, "member_id")?;
    let target = v.get("target").cloned().unwrap_or(Value::Null);
    let peer = (target.get("kind").and_then(Value::as_str) == Some("peer"))
        .then(|| GroupPeerPin {
            installation_id: opt_str_field(&target, "installation_id").or_else(|| opt_str_field(&target, "peer_id")).unwrap_or_default(),
            capability_digest: str_field(&target, "capability_digest"),
            profile: opt_str_field(&target, "profile").unwrap_or_else(|| str_field(v, "profile")),
        });
    Some(GroupMember {
        profile: str_field(v, "profile"),
        handle: opt_str_field(v, "handle").unwrap_or_else(|| member_id.clone()),
        member_id,
        display_name: nonblank(opt_str_field(v, "display_name")),
        peer,
    })
}

fn parse_room(v: &Value) -> Result<GroupRoom> {
    let room_id = opt_str_field(v, "room_id").ok_or_else(|| HermesError::Protocol { message: "a group chat without a room_id".into() })?;
    Ok(GroupRoom {
        name: str_field(v, "name"),
        members: v.get("members").and_then(Value::as_array).map(|m| m.iter().filter_map(parse_member).collect()).unwrap_or_default(),
        authority_gateway_id: str_field(v, "authority_gateway_id"),
        authority_epoch: opt_i64(v, "authority_epoch").unwrap_or(0),
        revision: opt_i64(v, "revision").unwrap_or(0),
        created_at: opt_f64(v, "created_at").unwrap_or(0.0),
        updated_at: opt_f64(v, "updated_at").unwrap_or(0.0),
        disbanded_at: opt_f64(v, "disbanded_at"),
        latest_seq: opt_i64(v, "latest_seq"),
        room_id,
    })
}

fn parse_context(v: &Value) -> Option<GroupContext> {
    v.is_object().then(|| GroupContext {
        purpose: str_field(v, "purpose"),
        notes: str_field(v, "notes"),
        routing: opt_str_field(v, "routing"),
        lead_member_id: opt_str_field(v, "lead_member_id"),
    })
}

fn trimmed(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned()
}

/// `canonicalApprovalPreview`: Allow once only for this exact request, and only when it shows a real
/// command, or the description a synthetic `<tool> (…)` label stands for.
fn approval_reviewable(request_id: &Option<String>, approval: &Value) -> (Option<String>, Option<String>, bool) {
    let command = trimmed(approval, "command");
    let description = trimmed(approval, "description");
    // `/^<[^>]+> \(/`
    let labelled = command.starts_with('<') && command.find("> (").is_some_and(|at| at > 1 && !command[1..at].contains('>'));
    let actual = if labelled { String::new() } else { command };
    let id = request_id.as_deref().map(str::trim).unwrap_or_default();
    let inner = |key: &str| approval.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    let matching = !id.is_empty() && inner("request_id").is_none_or(|r| r == id) && inner("prompt_id").is_none_or(|p| p == id);
    let reviewable = matching && (!actual.is_empty() || (labelled && !description.is_empty()));
    (nonblank(Some(actual)), nonblank(Some(description)), reviewable)
}

fn parse_action(v: &Value) -> Option<GroupPendingAction> {
    let kind = opt_str_field(v, "kind")?;
    let request_id = opt_str_field(v, "request_id");
    let approval = v.get("approval").cloned().unwrap_or(Value::Null);
    let (command, description, reviewable) = approval_reviewable(&request_id, &approval);
    Some(GroupPendingAction {
        member_id: str_field(v, "member_id"),
        task_id: str_field(v, "task_id"),
        execution_generation: opt_i64(v, "execution_generation").unwrap_or(0),
        choices: str_list(approval.get("choices")),
        command,
        description,
        reviewable,
        request_id,
        kind,
    })
}

fn parse_driver(v: &Value) -> Option<GroupDriverStatus> {
    if !v.is_object() {
        return None;
    }
    let counts = v.get("counts").and_then(Value::as_object)
        .map(|c| c.iter().filter_map(|(k, n)| n.as_i64().map(|n| (k.clone(), n))).collect())
        .unwrap_or_default();
    let activity = v.get("member_activity").and_then(Value::as_array).map(|rows| {
        rows.iter().filter_map(|r| Some(GroupMemberActivity {
            member_id: opt_str_field(r, "member_id")?,
            status: str_field(r, "status"),
            thread_id: opt_str_field(r, "thread_id"),
            round_index: opt_i64(r, "round_index"),
            started_at: opt_f64(r, "started_at"),
            tool: opt_str_field(r, "tool"),
            progress_at: opt_f64(r, "progress_at"),
        })).collect()
    }).unwrap_or_default();
    Some(GroupDriverStatus {
        running: v.get("running").and_then(Value::as_bool).unwrap_or(false),
        working: v.get("working").and_then(Value::as_bool).unwrap_or(false),
        blocked: v.get("blocked").and_then(Value::as_bool).unwrap_or(false),
        counts,
        pending_actions: v.get("pending_actions").and_then(Value::as_array).map(|a| a.iter().filter_map(parse_action).collect()).unwrap_or_default(),
        member_activity: activity,
        last_error: nonblank(opt_str_field(v, "last_error")),
        max_rounds: opt_i64(v, "max_rounds"),
        max_continues: opt_i64(v, "max_continues"),
        routing_modes: str_list(v.get("routing_modes")),
    })
}

/// `peerMemberStates`: every pinned member and its route status (`missing` until it registers).
fn peer_statuses(room: &GroupRoom, routes: Option<&Value>) -> Vec<GroupPeerStatus> {
    let known: HashMap<String, String> = routes.and_then(Value::as_array).map(|rows| {
        rows.iter().filter_map(|r| Some((opt_str_field(r, "member_id")?, opt_str_field(r, "status")?))).collect()
    }).unwrap_or_default();
    room.members.iter().filter(|m| m.peer.is_some()).map(|m| GroupPeerStatus {
        member_id: m.member_id.clone(),
        status: known.get(&m.member_id).cloned().unwrap_or_else(|| "missing".into()),
    }).collect()
}

fn parse_state(v: &Value) -> Result<GroupRoomState> {
    let room = parse_room(v.get("room").unwrap_or(&Value::Null))?;
    let driver_v = v.get("driver_status").cloned().unwrap_or(Value::Null);
    Ok(GroupRoomState {
        peers: peer_statuses(&room, driver_v.get("peer_routes")),
        context: v.get("context").and_then(parse_context),
        driver: parse_driver(&driver_v),
        change_events: v.get("change_events").and_then(Value::as_bool).unwrap_or(false),
        room,
    })
}

fn parse_attachment(v: &Value) -> Option<GroupAttachment> {
    Some(GroupAttachment {
        attachment_id: opt_str_field(v, "attachment_id")?,
        kind: opt_str_field(v, "kind").unwrap_or_else(|| "file".into()),
        name: str_field(v, "name"),
        mime: str_field(v, "mime"),
        size: v.get("size").and_then(Value::as_u64),
    })
}

const NOTICE_KINDS: [&str; 7] = [
    "turn.failed", "turn.cancelled", "turn.deferred", "member.unavailable", "room.stop_requested", "room.disbanded", "authority.lost",
];

fn event_role(kind: &str, payload: &Value) -> GroupEventRole {
    match kind {
        "message" | "message.user" | "message.member" => GroupEventRole::Message,
        "room.activity" if payload.get("status").and_then(Value::as_str) == Some("bounded") => GroupEventRole::Paused,
        "room.assignment" => GroupEventRole::Assigned,
        "room.routed" => GroupEventRole::Routed,
        "room.continued" => GroupEventRole::Continued,
        k if NOTICE_KINDS.contains(&k) => GroupEventRole::Notice,
        _ => GroupEventRole::Hidden,
    }
}

pub(crate) fn parse_event(v: &Value) -> Option<GroupEvent> {
    let seq = opt_i64(v, "seq")?;
    let kind = str_field(v, "kind");
    let payload = v.get("payload").cloned().unwrap_or_else(|| json!({}));
    let actor = v.get("actor").cloned().unwrap_or(Value::Null);
    let actor_kind = str_field(&actor, "kind");
    let actor_id = str_field(&actor, "id");
    let actor_display_name = nonblank(opt_str_field(&actor, "display_name"));
    let text = opt_str_field(&payload, "text").or_else(|| opt_str_field(&payload, "content")).unwrap_or_default();
    let own = kind == "message.user" && actor_kind == "user" && actor_id == "desktop" && actor_display_name.is_none();
    let scheduled = kind == "message.user" && (actor_id.starts_with("cron:") || actor_id.starts_with("cron-notice:"));
    let member_id = if kind == "message.member" || kind == "message" {
        (actor_kind == "member").then(|| actor_id.clone())
    } else {
        opt_str_field(&payload, "member_id")
    };
    let reason = opt_str_field(&payload, "error").or_else(|| opt_str_field(&payload, "reason")).or_else(|| opt_str_field(&payload, "reason_code"));
    Some(GroupEvent {
        room_id: str_field(v, "room_id"),
        seq,
        event_id: str_field(v, "event_id"),
        role: event_role(&kind, &payload),
        actor_profile: opt_str_field(&actor, "profile"),
        created_at: opt_f64(v, "created_at").unwrap_or(0.0),
        thread_id: opt_str_field(&payload, "thread_id"),
        discussion_event_id: opt_str_field(&payload, "discussion_event_id"),
        status: opt_str_field(&payload, "status"),
        member_ids: str_list(payload.get("member_ids")),
        lead_member_id: opt_str_field(&payload, "lead_member_id"),
        attachments: payload.get("attachments").and_then(Value::as_array).map(|a| a.iter().filter_map(parse_attachment).collect()).unwrap_or_default(),
        payload_json: payload.to_string(),
        kind,
        actor_kind,
        actor_id,
        actor_display_name,
        own,
        scheduled,
        text,
        member_id,
        reason,
    })
}

/// `roomLogPageAfter`: the page's events past `cursor`, or `None` when they would leave a hole.
fn page_after(cursor: i64, page: Vec<GroupEvent>) -> Option<Vec<GroupEvent>> {
    let fresh: Vec<GroupEvent> = page.into_iter().filter(|e| e.seq > cursor).collect();
    fresh.iter().enumerate().all(|(i, e)| e.seq == cursor + i as i64 + 1).then_some(fresh)
}

/// `groupExecutionMode`.
fn groups_mode(v: &Value) -> GroupsMode {
    let Some(cap) = v.as_object() else { return GroupsMode::Unavailable };
    let list_ok = |key: &str| cap.get(key).is_none_or(|l| l.as_array().is_some_and(|a| a.iter().all(Value::is_string)));
    if !list_ok("features") || !list_ok("methods") {
        return GroupsMode::Unavailable;
    }
    if cap.get("driver") == Some(&json!(true)) {
        return GroupsMode::Canonical;
    }
    let methods = str_list(cap.get("methods"));
    let features = str_list(cap.get("features"));
    let owns_rooms = cap.contains_key("protocol_version") || cap.contains_key("authority_gateway_id")
        || methods.iter().any(|m| m == "groups.create") || features.iter().any(|f| f == "canonical_session_owner");
    if cap.get("driver") == Some(&json!(false)) && cap.get("persistent_process") == Some(&json!(false)) && !owns_rooms {
        return GroupsMode::Legacy;
    }
    GroupsMode::Unavailable
}

/// `peerCatalogProblem` + `peerTargetState`.
fn peer_target(v: &Value, profile: Option<&str>) -> GroupPeerTarget {
    let gateway = opt_str_field(v, "authority_gateway_id");
    let refused = |reason: &str| GroupPeerTarget { ready: false, gateway: gateway.clone(), catalog_digest: None, renewal: false, reason: Some(reason.to_owned()) };
    let listed = |field: Option<&Value>, name: &Value| field.and_then(Value::as_array).is_some_and(|a| a.contains(name));
    if !listed(v.get("methods"), &json!("groups.peer.invite")) {
        return refused("peer_invite_unsupported");
    }
    let link = v.get("room_link").cloned().unwrap_or(Value::Null);
    if link.get("enabled") != Some(&json!(true)) {
        return refused(opt_str_field(&link, "reason").as_deref().unwrap_or("room_link_unavailable"));
    }
    let catalog = link.get("catalog").cloned().unwrap_or(Value::Null);
    let problem = if !listed(catalog.get("protocol_versions"), &json!(2)) || !listed(catalog.get("link_modes"), &json!("direct")) {
        Some("peer_target_unsupported")
    } else if catalog.get("persistent_process") != Some(&json!(true)) {
        Some("persistent_process_required")
    } else if catalog.get("text") != Some(&json!(true)) || catalog.get("attachments") != Some(&json!(false)) {
        Some("text_only_required")
    } else if catalog.get("execution_policy").and_then(|p| p.get("target_profile")).and_then(Value::as_str) != profile {
        Some("peer_target_unsupported")
    } else if catalog.get("endpoint").and_then(|e| e.get("available")) != Some(&json!(true))
        || catalog.get("endpoint").and_then(|e| e.get("url")).and_then(Value::as_str).is_none_or(|u| u.trim().is_empty()) {
        Some("endpoint_required")
    } else if gateway.is_none() || opt_str_field(&catalog, "installation_id") != gateway || opt_str_field(&catalog, "catalog_digest").is_none() {
        Some("room_link_unavailable")
    } else {
        None
    };
    if let Some(problem) = problem {
        return refused(problem);
    }
    GroupPeerTarget {
        ready: true,
        gateway,
        catalog_digest: opt_str_field(&catalog, "catalog_digest"),
        renewal: listed(v.get("features"), &json!("peer_renewal_horizon")),
        reason: None,
    }
}

fn parse_capabilities(v: &Value, profile: Option<&str>) -> GroupCapabilities {
    let methods = v.get("methods").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
    let seats_peers = v.get("driver") == Some(&json!(true)) && v.get("persistent_process") == Some(&json!(true))
        && methods.as_ref().is_some_and(|m| m.iter().any(|m| m == "groups.peer.register"));
    GroupCapabilities {
        mode: groups_mode(v),
        features: str_list(v.get("features")),
        authority_gateway_id: opt_str_field(v, "authority_gateway_id"),
        seatable_profiles: v.get("seatable_profiles").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        seats_peers,
        lend: peer_target(v, profile),
        methods,
    }
}

fn is_missing_method(e: &HermesError) -> bool {
    matches!(e, HermesError::Rpc { code: -32601, .. })
}

fn failure_reason(f: &Failure) -> Option<String> {
    match f {
        Failure::Rpc { data, .. } => data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str).map(str::to_owned),
        Failure::Other(_) => None,
    }
}

fn failure_detail(f: &Failure) -> Option<String> {
    match f {
        Failure::Rpc { data, .. } => data.as_ref().and_then(|d| d.get("detail")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        Failure::Other(_) => None,
    }
}

fn failure_text(f: &Failure) -> String {
    match f {
        Failure::Rpc { message, .. } => failure_detail(f).unwrap_or_else(|| message.clone()),
        Failure::Other(e) => e.to_string(),
    }
}

// MARK: - Pure helpers (exported)

/// `pausedDiscussions`: every paused discussion in the log, with how many member messages it produced
/// and whether Continue still applies (no Stop, Continue, later pause or newer message in its thread
/// since, and fewer than `max_continues` grants).
#[uniffi::export]
pub fn group_pauses(events: Vec<GroupEvent>, max_continues: u32) -> Vec<GroupPause> {
    let mut ordered = events;
    ordered.sort_by_key(|e| e.seq);
    let discussion = |e: &GroupEvent| e.discussion_event_id.clone().unwrap_or_default();
    let mut said: HashMap<String, u32> = HashMap::new();
    let mut grants: HashMap<String, u32> = HashMap::new();
    let mut counts: HashMap<i64, u32> = HashMap::new();
    for e in &ordered {
        let d = discussion(e);
        if d.is_empty() {
            continue;
        }
        if e.kind == "message.member" {
            *said.entry(d.clone()).or_default() += 1;
        }
        if e.kind == "room.continued" {
            *grants.entry(d.clone()).or_default() += 1;
        }
        if e.role == GroupEventRole::Paused {
            counts.insert(e.seq, said.get(&d).copied().unwrap_or(0));
        }
    }
    // Backward pass: pauses something later moved on.
    let mut moved = HashSet::new();
    let (mut later_discussions, mut later_threads, mut later_stop) = (HashSet::new(), HashSet::new(), false);
    for e in ordered.iter().rev() {
        let d = discussion(e);
        let thread = e.thread_id.clone().unwrap_or_default();
        if e.role == GroupEventRole::Paused && (later_stop || later_discussions.contains(&d) || (!thread.is_empty() && later_threads.contains(&thread))) {
            moved.insert(e.seq);
        }
        if e.kind == "room.stop_requested" {
            later_stop = true;
        }
        if !d.is_empty() && (e.kind == "room.continued" || e.role == GroupEventRole::Paused) {
            later_discussions.insert(d);
        }
        if e.kind == "message.user" && !thread.is_empty() {
            later_threads.insert(thread);
        }
    }
    let last_stop = ordered.iter().filter(|e| e.kind == "room.stop_requested").map(|e| e.seq).max().unwrap_or(0);
    let source_seq: HashMap<String, i64> = ordered.iter().filter(|e| e.kind == "message.user" && !e.event_id.is_empty()).map(|e| (e.event_id.clone(), e.seq)).collect();
    let last_user_in_thread: HashMap<String, i64> = ordered.iter().filter(|e| e.kind == "message.user").filter_map(|e| Some((e.thread_id.clone()?, e.seq))).collect();
    ordered.iter().filter(|e| e.role == GroupEventRole::Paused).map(|e| {
        let d = discussion(e);
        let source = source_seq.get(&d).copied().unwrap_or(e.seq);
        let thread = e.thread_id.clone().unwrap_or_default();
        let fenced = last_stop > source || (!thread.is_empty() && last_user_in_thread.get(&thread).copied().unwrap_or(0) > source);
        GroupPause {
            seq: e.seq,
            count: counts.get(&e.seq).copied().unwrap_or(0),
            actionable: !d.is_empty() && !fenced && !moved.contains(&e.seq) && grants.get(&d).copied().unwrap_or(0) < max_continues,
        }
    }).collect()
}

/// The name a new room gets when the person leaves it blank: the bots' names, at most 64 characters,
/// made unique among `taken` with " 2", " 3", … (`create-dialog.tsx`, `uniqueGroupChatName`).
#[uniffi::export]
pub fn group_default_name(names: Vec<String>, taken: Vec<String>) -> String {
    let base: String = names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ").chars().take(64).collect();
    let base = if base.is_empty() { "Group chat".to_owned() } else { base };
    let taken: HashSet<&str> = taken.iter().map(String::as_str).collect();
    if !taken.contains(base.as_str()) {
        return base;
    }
    for n in 2..100 {
        let suffix = format!(" {n}");
        let candidate: String = base.chars().take(64 - suffix.len()).collect::<String>() + &suffix;
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
    }
    base
}

/// What a lender's refusal asks of its operator (`peerSetupText`).
#[uniffi::export]
pub fn group_peer_setup_text(reason: String, connection: String) -> String {
    let why = peer_setup_reason(&reason).unwrap_or(
        "Update Hermes there, turn on its API server with an address the computer running this group chat can reach (gateway.room_link_url), and keep approvals on.",
    );
    format!("{connection} cannot lend a bot to a group chat on another computer yet. {why}")
}

/// `PEER_SETUP_TEXT`: what to change on the lender, for the refusals it names.
fn peer_setup_reason(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "api_server_required" => "Its API server is off. Turn on the API server there (gateway.platforms.api_server), restart Hermes on that computer, then check again.",
        "durable_run_storage_required" => "Its API server cannot save its run records, so a message could run twice. Make sure Hermes can write to its data folder on that computer, restart Hermes there, then check again.",
        "gateway_roomlink_secret_unavailable" => "Hermes there cannot create the key that protects access to group chats. Make sure Hermes can write to its data folder on that computer, restart Hermes there, then check again.",
        "execution_policy_unsupported" => "Command approvals are off there, or its settings cannot be read. Set approvals to manual or smart on that computer (approvals.mode), then check again.",
        "endpoint_required" => "It has no address that the computer running this group chat can reach. Set gateway.room_link_url on that computer, restart Hermes there, then check again.",
        "persistent_process_required" => "Hermes there stops when its desktop app closes. Run its gateway on its own there (hermes gateway run, or install it as a service), then check again.",
        "peer_invite_unsupported" | "peer_target_unsupported" | "text_only_required" | "room_link_unavailable" => "Hermes there is too old for it. Update Hermes on that computer, then check again.",
        "unreachable" => "This app cannot reach it right now. Check the connection, then try again.",
        _ => return None,
    })
}

/// Why a peer member has not joined (`peerJoinText`).
fn peer_join_text(reason: &str, detail: Option<&str>, name: &str) -> String {
    match reason {
        "peer_connection_missing" => format!("{name} has not joined: connect to the computer it runs on, then choose Retry."),
        "peer_unreachable" => format!("{name} has not joined: the computer running this group chat could not reach its computer. Check that its computer can be reached from there, then try again."),
        "registration_unconfirmed" => format!("Could not confirm whether {name} joined. Check the group chat when its computer is reachable."),
        "peer_gateway_changed" | "peer_target_mismatch" | "peer_target_unsupported" => format!("{name} cannot join this group chat: its computer's bot settings changed since the group chat was created. Start a new group chat to include it."),
        "room_ended" => format!("{name} has not joined: the group chat has ended."),
        _ => format!("{name} has not joined: {}", peer_setup_reason(reason).map_or_else(|| detail.unwrap_or(reason).to_owned(), str::to_owned)),
    }
}

fn kind_for_mime(mime: &str) -> &'static str {
    let mime = mime.to_ascii_lowercase();
    if mime.starts_with("image/") {
        "image"
    } else if mime == "application/pdf" {
        "pdf"
    } else {
        "file"
    }
}

fn slug(value: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in value.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

/// FNV-1a of a connection id (`digest`), the last way to tell two connections apart.
fn fnv_digest(value: &str) -> String {
    let mut hash: u32 = 0x811c9dc5;
    for c in value.chars() {
        hash = (hash ^ c as u32).wrapping_mul(0x01000193);
    }
    let mut n = hash;
    let mut digits = Vec::new();
    loop {
        digits.push(std::char::from_digit(n % 36, 36).unwrap_or('0'));
        n /= 36;
        if n == 0 {
            break;
        }
    }
    format!("c{}", digits.into_iter().rev().collect::<String>())
}

fn base_handle(pick: &GroupMemberPick) -> String {
    let h = pick.handle.trim();
    if h.is_empty() { pick.profile.trim().to_owned() } else { h.to_owned() }
}

/// The roster `groups.create` takes (`canonicalGroupRoster` / `rosterEntry`): a bot on the home as its
/// own profile; a bot elsewhere pinned to its gateway, under its handle, or handle-connection when
/// another member has that handle. `pins` maps a remote pick's index to its gateway's lend answer.
fn build_roster(home: &str, picks: &[GroupMemberPick], pins: &HashMap<usize, GroupPeerTarget>) -> std::result::Result<Vec<Value>, &'static str> {
    if picks.len() < MIN_MEMBERS || picks.len() > MAX_MEMBERS {
        return Err(CREATE_SIZE);
    }
    let mut seen: HashSet<String> = ["handle:all", "handle:everyone"].iter().map(|s| s.to_string()).collect();
    let mut roster = Vec::new();
    for (i, pick) in picks.iter().enumerate() {
        let base = base_handle(pick);
        let rivals: Vec<&GroupMemberPick> = picks.iter().enumerate().filter(|(j, p)| *j != i && base_handle(p).eq_ignore_ascii_case(&base)).map(|(_, p)| p).collect();
        let (entry, keys) = if pick.gateway_id == home {
            let profile = pick.profile.trim().to_owned();
            let mut entry = json!({"member_id": profile, "profile": profile, "handle": base, "target": {"kind": "local", "profile": profile}});
            if let Some(name) = nonblank(pick.display_name.clone()) {
                entry["display_name"] = json!(name);
            }
            (entry, vec![format!("handle:{base}"), format!("id:{profile}"), format!("profile:{profile}")])
        } else {
            let pin = pins.get(&i).filter(|t| t.ready).ok_or(CREATE_PEER_OWNER)?;
            let ladder = |p: &GroupMemberPick| [slug(p.connection_label.as_deref().unwrap_or("")), slug(&p.gateway_id), fnv_digest(&p.gateway_id)];
            let mine = ladder(pick);
            let rung = (0..3).find(|&k| !mine[k].is_empty() && !rivals.iter().any(|r| ladder(r)[k] == mine[k])).unwrap_or(2);
            let handle = if rivals.is_empty() { base.clone() } else { format!("{base}-{}", mine[rung]) };
            let label = nonblank(pick.display_name.clone()).unwrap_or_else(|| if pick.profile == "default" { "Hermes".into() } else { pick.profile.clone() });
            let display = match nonblank(pick.connection_label.clone()) {
                Some(conn) => format!("{label} · {conn}"),
                None => label,
            };
            let installation = pin.gateway.clone().unwrap_or_default();
            let entry = json!({
                "member_id": handle, "profile": pick.profile, "handle": handle, "display_name": display,
                "target": {"kind": "peer", "peer_id": installation, "installation_id": installation, "profile": pick.profile,
                           "capability_digest": pin.catalog_digest.clone().unwrap_or_default()},
            });
            (entry, vec![format!("handle:{handle}"), format!("id:{handle}")])
        };
        let keys: Vec<String> = keys.into_iter().map(|k| k.to_lowercase()).collect();
        let profile_blank = entry["profile"].as_str().unwrap_or("").trim().is_empty();
        if profile_blank || base.is_empty() || keys.iter().any(|k| seen.contains(k)) {
            return Err(CREATE_DUPLICATE);
        }
        seen.extend(keys);
        roster.push(entry);
    }
    Ok(roster)
}

/// How well a connection serves a member pinned to `installation` / `digest` (`routeRank`).
fn route_rank(target: &GroupPeerTarget, installation: &str, digest: &str) -> u8 {
    if target.gateway.as_deref() != Some(installation) {
        0
    } else if !target.ready {
        1
    } else if target.catalog_digest.as_deref() != Some(digest) {
        2
    } else if target.renewal {
        4
    } else {
        3
    }
}

// MARK: - Send journal

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct JournalEntry {
    event_id: String,
    text: String,
    thread_id: Option<String>,
    attachments: Vec<Value>,
    attempts: u32,
    handed_back: bool,
}

impl JournalEntry {
    fn pending(&self) -> GroupPendingSend {
        GroupPendingSend {
            event_id: self.event_id.clone(),
            text: self.text.clone(),
            thread_id: self.thread_id.clone(),
            attachments: self.attachments.iter().filter_map(parse_attachment).collect(),
            attempts: self.attempts,
            handed_back: self.handed_back,
        }
    }
}

fn manifest(a: &GroupAttachment) -> Value {
    json!({"attachment_id": a.attachment_id, "kind": a.kind, "name": a.name, "mime": a.mime, "size": a.size.unwrap_or(0)})
}

fn read_journal(path: &PathBuf) -> HashMap<String, JournalEntry> {
    std::fs::read_to_string(path).ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get("sends").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn write_journal(path: &PathBuf, sends: &HashMap<String, JournalEntry>) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&json!({"version": 1, "sends": sends}))?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// MARK: - Client

impl HermesClient {
    fn sends_path(&self) -> PathBuf {
        self.config_dir().join(SENDS_FILE)
    }

    fn journal_update<T>(&self, change: impl FnOnce(&mut HashMap<String, JournalEntry>) -> Result<T>) -> Result<T> {
        let _guard = lock(&JOURNAL_LOCK);
        let path = self.sends_path();
        let mut sends = read_journal(&path);
        let out = change(&mut sends)?;
        write_journal(&path, &sends)?;
        Ok(out)
    }

    /// Forget a handed-back send only if the room's current journal entry is handed back and
    /// carries `expected_event_id`. Atomic under `JOURNAL_LOCK`.
    pub fn group_drop_send_if_matching(
        &self,
        gateway_id: String,
        profile: Option<String>,
        room_id: String,
        expected_event_id: String,
    ) -> Result<bool> {
        let key = room_key(&gateway_id, &profile, &room_id);
        let _guard = lock(&JOURNAL_LOCK);
        let path = self.sends_path();
        let mut sends = read_journal(&path);
        let removed = match sends.get(&key) {
            Some(e) if e.handed_back && e.event_id == expected_event_id => {
                sends.remove(&key).is_some()
            }
            _ => false,
        };
        if removed {
            write_journal(&path, &sends)?;
        }
        Ok(removed)
    }

    /// Forget all group chat state this client keeps for `gateway_id` (every room's cursor, Stop
    /// id, create intents, peer seats, and persisted send-journal entries — including rooms never
    /// loaded in this session).
    pub fn group_forget_gateway(&self, gateway_id: &str) {
        let groups = self.groups();
        lock(&groups.cursors).retain(|k, _| !key_matches_gateway(k, gateway_id));
        lock(&groups.stops).retain(|k, _| !key_matches_gateway(k, gateway_id));
        lock(&groups.creates).retain(|k, _| !key_matches_gateway(k, gateway_id));
        lock(&groups.seated).retain(|k, _| {
            let room = k.split('\u{1f}').next().unwrap_or(k);
            !key_matches_gateway(room, gateway_id)
        });
        purge_gateway_journal(&self.config_dir(), gateway_id);
    }

    fn cursor(&self, key: &str) -> Arc<tokio::sync::Mutex<Cursor>> {
        lock(&self.groups().cursors).entry(key.to_owned()).or_default().clone()
    }

    fn forget_room(&self, key: &str) {
        let groups = self.groups();
        lock(&groups.cursors).remove(key);
        lock(&groups.stops).remove(key);
        let prefix = format!("{key}\u{1f}");
        lock(&groups.seated).retain(|k, _| !k.starts_with(&prefix));
        let _ = self.journal_update(|sends| {
            sends.remove(key);
            Ok(())
        });
    }

    async fn group_call(&self, gateway_id: &str, profile: &Option<String>, method: &str, v: Value) -> Result<Value> {
        self.call(gateway_id, method, with_profile(params(v), profile)).await
    }

    async fn group_call_detailed(&self, gateway_id: &str, profile: &Option<String>, method: &str, v: Value, timeout_ms: Option<u64>) -> std::result::Result<Value, Failure> {
        self.call_detailed(gateway_id, method, with_profile(params(v), profile), timeout_ms).await
    }

    async fn read_log_after(&self, gateway_id: &str, profile: &Option<String>, room_id: &str, mut cursor: i64) -> Result<Vec<GroupEvent>> {
        let mut out = Vec::new();
        loop {
            let page = self.group_call(gateway_id, profile, "groups.log", json!({"room_id": room_id, "since_seq": cursor, "limit": LOG_PAGE})).await?;
            let events: Vec<GroupEvent> = page.get("events").and_then(Value::as_array).map(|a| a.iter().filter_map(parse_event).collect()).unwrap_or_default();
            let has_more = page.get("has_more").and_then(Value::as_bool).unwrap_or(false);
            let fresh = page_after(cursor, events).ok_or_else(|| HermesError::Protocol { message: LOG_OUT_OF_ORDER.into() })?;
            if has_more && fresh.is_empty() {
                return Err(HermesError::Protocol { message: LOG_OUT_OF_ORDER.into() });
            }
            if let Some(last) = fresh.last() {
                cursor = last.seq;
            }
            out.extend(fresh);
            if !has_more {
                return Ok(out);
            }
        }
    }

    async fn stop_once(&self, gateway_id: &str, profile: &Option<String>, room_id: &str, key: &str, fresh: bool) -> Result<u32> {
        let cancel_id = {
            let mut stops = lock(&self.groups().stops);
            if fresh {
                stops.remove(key);
            }
            stops.entry(key.to_owned()).or_insert_with(uuid).clone()
        };
        let v = self.group_call(gateway_id, profile, "groups.stop", json!({"room_id": room_id, "cancel_id": cancel_id})).await?;
        let cancelled = v.get("cancelled").and_then(Value::as_i64).filter(|n| *n >= 0)
            .ok_or_else(|| HermesError::Unavailable { message: ACTION_UNCONFIRMED.into() })?;
        let mut stops = lock(&self.groups().stops);
        if stops.get(key) == Some(&cancel_id) {
            stops.remove(key);
        }
        Ok(cancelled as u32)
    }

    /// `invitedAndRegistered`: invite `member` on `seat_gateway` and register the grant on the home.
    /// Err is `(reason, detail)`.
    async fn seat_peer(&self, home: &str, profile: &Option<String>, room: &GroupRoom, member: &GroupMember, seat_gateway: &str, renewal: bool, already_joined: bool) -> std::result::Result<(), (String, Option<String>)> {
        let mine = |r: &str| (r.to_owned(), None);
        let Some(pin) = member.peer.clone() else { return Err(mine("peer_gateway_changed")) };
        if room.authority_gateway_id.is_empty() {
            return Err(mine("peer_gateway_changed"));
        }
        let mut invite = json!({
            "room_id": room.room_id, "member_id": member.member_id, "home_install_id": room.authority_gateway_id,
            "authority_gateway_id": room.authority_gateway_id, "authority_epoch": room.authority_epoch, "ttl_seconds": PEER_TTL_SECONDS,
        });
        if renewal {
            invite["status_ttl_seconds"] = json!(PEER_STATUS_TTL_SECONDS);
        }
        let lender = Some(pin.profile.clone());
        let invitation = self.group_call_detailed(seat_gateway, &lender, "groups.peer.invite", invite, None).await
            .map_err(|f| (failure_reason(&f).unwrap_or_else(|| failure_text(&f)), failure_detail(&f)))?;
        let catalog = invitation.get("catalog").cloned().unwrap_or(Value::Null);
        let endpoint = catalog.get("endpoint").and_then(|e| e.get("url")).and_then(Value::as_str).map(str::to_owned);
        let grant = opt_str_field(&invitation, "grant");
        let valid = grant.is_some()
            && opt_str_field(&catalog, "installation_id").as_deref() == Some(pin.installation_id.as_str())
            && opt_str_field(&catalog, "catalog_digest").as_deref() == Some(pin.capability_digest.as_str())
            && endpoint.is_some()
            && invitation.get("endpoint").and_then(|e| e.get("url")).and_then(Value::as_str) == endpoint.as_deref();
        let (Some(grant), Some(endpoint), true) = (grant, endpoint, valid) else { return Err(mine("peer_gateway_changed")) };
        let register = json!({
            "room_id": room.room_id, "member_id": member.member_id, "target_url": endpoint,
            "target_profile": invitation.get("target_profile").cloned().unwrap_or(json!(pin.profile)),
            "grant": grant, "catalog": catalog,
        });
        // `None`: answered, but not a receipt for this member's gateway.
        let failure: Option<Failure> = match self.group_call_detailed(home, profile, "groups.peer.register", register, None).await {
            Ok(receipt) if receipt.get("registered") == Some(&json!(true))
                && opt_str_field(&receipt, "target_install_id").as_deref() == Some(pin.installation_id.as_str()) => return Ok(()),
            Ok(_) => None,
            Err(f) => Some(f),
        };
        // The registration failed or was not confirmed: was the room ended meanwhile, or did the
        // member join anyway?
        let state = self.group_call(home, profile, "groups.state", json!({"room_id": room.room_id, "include_disbanded": true})).await.ok()
            .and_then(|v| parse_state(&v).ok());
        let same_room = state.as_ref().is_some_and(|s| s.room.room_id == room.room_id && s.room.authority_gateway_id == room.authority_gateway_id && s.room.authority_epoch == room.authority_epoch);
        if same_room && state.as_ref().is_some_and(|s| s.room.disbanded_at.is_some()) {
            // No grant outlives the room.
            let _ = self.group_call(seat_gateway, &lender, "groups.peer.revoke", json!({"grant": grant})).await;
            return Err(match failure {
                Some(f) => (failure_reason(&f).unwrap_or_else(|| failure_text(&f)), failure_detail(&f)),
                None => mine("room_ended"),
            });
        }
        match failure {
            Some(Failure::Rpc { code, message, data }) => {
                let f = Failure::Rpc { code, message, data };
                Err((failure_reason(&f).unwrap_or_else(|| failure_text(&f)), failure_detail(&f)))
            }
            _ => {
                let ready = state.as_ref().is_some_and(|s| s.peers.iter().any(|p| p.member_id == member.member_id && p.status == "ready"));
                if !already_joined && same_room && ready {
                    Ok(())
                } else {
                    Err(mine("registration_unconfirmed"))
                }
            }
        }
    }

    /// `findPeerSeat`: the connected gateway (other than the home) whose installation the room pinned
    /// `member` to, best answer first.
    async fn find_peer_seat(&self, home: &str, member: &GroupMember) -> std::result::Result<(String, bool), String> {
        let Some(pin) = member.peer.clone() else { return Err("peer_connection_missing".into()) };
        let candidates: Vec<String> = self.connected_gateways().into_iter().filter(|g| g != home).collect();
        let lender = Some(pin.profile.clone());
        let answers = futures_util::future::join_all(candidates.iter().map(|g| {
            let lender = lender.clone();
            async move {
                self.group_call(g, &lender, "groups.capabilities", json!({})).await.ok().map(|v| peer_target(&v, lender.as_deref()))
            }
        })).await;
        let best = candidates.into_iter().zip(answers)
            .filter_map(|(g, t)| t.map(|t| (route_rank(&t, &pin.installation_id, &pin.capability_digest), g, t)))
            .filter(|(rank, _, _)| *rank > 0)
            .max_by_key(|(rank, _, _)| *rank);
        let Some((_, gateway, target)) = best else { return Err("peer_connection_missing".into()) };
        if !target.ready {
            return Err(target.reason.unwrap_or_else(|| "room_link_unavailable".into()));
        }
        if target.catalog_digest.as_deref() != Some(pin.capability_digest.as_str()) {
            return Err("peer_gateway_changed".into());
        }
        Ok((gateway, target.renewal))
    }

    /// `rejoinPeer`: find the member's gateway, check the room, invite and register.
    async fn rejoin(&self, gateway_id: &str, profile: &Option<String>, room_id: &str, member_id: &str) -> std::result::Result<(), (String, Option<String>, String)> {
        let state = self.group_call(gateway_id, profile, "groups.state", json!({"room_id": room_id, "include_disbanded": true})).await
            .and_then(|v| parse_state(&v))
            .map_err(|e| ("unreachable".to_owned(), Some(e.to_string()), member_id.to_owned()))?;
        let Some(member) = state.room.members.iter().find(|m| m.member_id == member_id).cloned() else {
            return Err(("peer_gateway_changed".into(), None, member_id.to_owned()));
        };
        let name = member.display_name.clone().unwrap_or_else(|| member.handle.clone());
        if state.room.disbanded_at.is_some() {
            return Err(("room_ended".into(), None, name));
        }
        let (seat, renewal) = self.find_peer_seat(gateway_id, &member).await.map_err(|r| (r, None, name.clone()))?;
        let already = state.peers.iter().any(|p| p.member_id == member_id && p.status != "missing");
        self.seat_peer(gateway_id, profile, &state.room, &member, &seat, renewal, already).await.map_err(|(r, d)| (r, d, name.clone()))?;
        let key = room_key(gateway_id, profile, room_id);
        lock(&self.groups().seated).insert(format!("{key}\u{1f}{member_id}"), Instant::now());
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// `groups.capabilities` of `gateway_id` as `profile` reaches it: how it runs rooms, the controls
    /// it offers, the bots it will seat, and whether it can lend `profile`'s bot to another gateway's
    /// room. A gateway without `groups.*` answers `Unsupported`.
    pub async fn group_capabilities(&self, gateway_id: String, profile: Option<String>) -> Result<GroupCapabilities> {
        match self.group_call(&gateway_id, &profile, "groups.capabilities", json!({})).await {
            Ok(v) => Ok(parse_capabilities(&v, profile.as_deref())),
            Err(e) if is_missing_method(&e) => Ok(GroupCapabilities {
                mode: GroupsMode::Unsupported,
                methods: Some(Vec::new()),
                features: Vec::new(),
                authority_gateway_id: None,
                seatable_profiles: None,
                seats_peers: false,
                lend: GroupPeerTarget { ready: false, gateway: None, catalog_digest: None, renewal: false, reason: Some("peer_invite_unsupported".into()) },
            }),
            Err(e) => Err(e),
        }
    }

    /// Every live room on the gateway, all pages, newest change first. A gateway without `groups.*`
    /// has none.
    pub async fn group_rooms(&self, gateway_id: String, profile: Option<String>) -> Result<Vec<GroupRoom>> {
        let mut rooms = Vec::new();
        let mut offset: i64 = 0;
        loop {
            let page = match self.group_call(&gateway_id, &profile, "groups.list", json!({"limit": LIST_PAGE, "offset": offset})).await {
                Ok(page) => page,
                Err(e) if is_missing_method(&e) => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            for row in page.get("rooms").and_then(Value::as_array).cloned().unwrap_or_default() {
                rooms.push(parse_room(&row)?);
            }
            match page.get("next_offset") {
                None | Some(Value::Null) => return Ok(rooms),
                Some(next) => match next.as_i64() {
                    Some(n) if n > offset => offset = n,
                    _ => return Err(HermesError::Protocol { message: "Could not load the next group chats".into() }),
                },
            }
        }
    }

    /// One refresh of a room: `groups.state`, then the log past this client's cursor (nothing when the
    /// state names no newer event). `fresh` starts again from the first event (a view opening). Reads
    /// of one room never overlap.
    pub async fn group_read(&self, gateway_id: String, profile: Option<String>, room_id: String, fresh: bool) -> Result<GroupRoomRead> {
        let key = room_key(&gateway_id, &profile, &room_id);
        let cell = self.cursor(&key);
        let mut cursor = cell.lock().await;
        if fresh {
            *cursor = Cursor::default();
        }
        let v = self.group_call(&gateway_id, &profile, "groups.state", json!({"room_id": room_id})).await?;
        let state = parse_state(&v)?;
        let epoch = state.room.authority_epoch;
        let latest = state.room.latest_seq;
        let mut replaced = cursor.epoch.is_none();
        let mut from = cursor.last_seq;
        // The log only grows within one authority epoch: a new epoch, or a log behind the view, starts again.
        if cursor.epoch.is_some_and(|e| e != epoch) || latest.is_some_and(|l| l < cursor.last_seq) {
            from = 0;
            replaced = true;
        }
        let events = if latest == Some(from) { Vec::new() } else { self.read_log_after(&gateway_id, &profile, &room_id, from).await? };
        cursor.epoch = Some(epoch);
        cursor.last_seq = events.last().map_or(from, |e| e.seq);
        Ok(GroupRoomRead { state, events, replaced })
    }

    /// The room's unconfirmed send, if any (a restored one needs an explicit Retry).
    pub fn group_pending_send(&self, gateway_id: String, profile: Option<String>, room_id: String) -> Option<GroupPendingSend> {
        let _guard = lock(&JOURNAL_LOCK);
        read_journal(&self.sends_path()).get(&room_key(&gateway_id, &profile, &room_id)).map(JournalEntry::pending)
    }

    /// Forget a handed-back send (the person cleared or replaced its words). An unconfirmed send that
    /// may have posted is kept: only Retry settles it. Returns whether one was removed.
    pub fn group_drop_send(&self, gateway_id: String, profile: Option<String>, room_id: String) -> Result<bool> {
        let key = room_key(&gateway_id, &profile, &room_id);
        self.journal_update(|sends| Ok(match sends.get(&key) {
            Some(e) if e.handed_back => sends.remove(&key).is_some(),
            _ => false,
        }))
    }

    /// Send to the room (`canonical-group-send.ts`). The room's unconfirmed send, if one is kept, goes
    /// again exactly as it was (`draft` is then ignored); otherwise `draft` becomes the room's send
    /// intent, saved before it leaves. Confirmed only by a receipt naming this `event_id`.
    pub async fn group_send(&self, gateway_id: String, profile: Option<String>, room_id: String, draft: GroupDraft) -> Result<GroupSendOutcome> {
        let key = room_key(&gateway_id, &profile, &room_id);
        let entry = self.journal_update(|sends| {
            let mut entry = match sends.get(&key) {
                Some(kept) if !kept.handed_back => kept.clone(),
                _ => {
                    if draft.text.trim().is_empty() && draft.attachments.is_empty() {
                        return Err(HermesError::Unavailable { message: "Nothing to send.".into() });
                    }
                    let event_id = uuid();
                    JournalEntry {
                        thread_id: Some(nonblank(draft.thread_id.clone()).unwrap_or_else(|| event_id.clone())),
                        text: draft.text.clone(),
                        attachments: draft.attachments.iter().map(manifest).collect(),
                        attempts: 0,
                        handed_back: false,
                        event_id,
                    }
                }
            };
            entry.attempts += 1;
            sends.insert(key.clone(), entry.clone());
            Ok(entry)
        })?;
        let mut payload = json!({"text": entry.text, "thread_id": entry.thread_id});
        if !entry.attachments.is_empty() {
            payload["attachments"] = json!(entry.attachments);
        }
        let request = json!({"room_id": room_id, "event_id": entry.event_id, "payload": payload});
        match self.group_call_detailed(&gateway_id, &profile, "groups.send", request, None).await {
            Ok(receipt) => {
                let confirmed = receipt.get("client_event_id").and_then(Value::as_str) == Some(entry.event_id.as_str())
                    && receipt.get("accepted").is_none_or(|a| a == &json!(true));
                match (confirmed, receipt.get("event").and_then(parse_event)) {
                    (true, Some(event)) => {
                        // A valid receipt is authoritative; a failed cleanup only leaves a send that
                        // the owner answers from its receipt on the next Retry.
                        let _ = self.journal_update(|sends| {
                            if sends.get(&key).is_some_and(|e| e.event_id == entry.event_id) {
                                sends.remove(&key);
                            }
                            Ok(())
                        });
                        Ok(GroupSendOutcome::Sent { event })
                    }
                    _ => Ok(GroupSendOutcome::Kept { message: SEND_UNCONFIRMED.into(), pending: entry.pending() }),
                }
            }
            Err(f) => {
                let nothing_posted = matches!(&f, Failure::Rpc { data: Some(d), .. } if d.get("admitted") == Some(&json!(false)));
                if nothing_posted {
                    let pending = {
                        let _guard = lock(&JOURNAL_LOCK);
                        let path = self.sends_path();
                        let mut sends = read_journal(&path);
                        if let Some(e) = sends.get_mut(&key).filter(|e| e.event_id == entry.event_id) {
                            e.handed_back = true;
                            let out = e.pending();
                            write_journal(&path, &sends)?;
                            out
                        } else {
                            let mut detached = entry.clone();
                            detached.handed_back = true;
                            detached.pending()
                        }
                    };
                    let detail = failure_detail(&f).map(|d| format!(" ({d})")).unwrap_or_default();
                    Ok(GroupSendOutcome::HandedBack { message: format!("{SEND_REFUSED}{detail}"), pending })
                } else {
                    let why = failure_text(&f);
                    Ok(GroupSendOutcome::Kept { message: format!("{SEND_MAYBE} ({why})"), pending: entry.pending() })
                }
            }
        }
    }

    /// Stop the room's work. The `cancel_id` is kept across an uncertain reply, so a retry fences at the
    /// same point; `fresh` starts a new one (to cover a send that may have posted after the first).
    /// A replayed id that stopped nothing while the room still works stops again with a fresh one.
    pub async fn group_stop(&self, gateway_id: String, profile: Option<String>, room_id: String, fresh: bool, room_working: bool) -> Result<u32> {
        let key = room_key(&gateway_id, &profile, &room_id);
        let replay = !fresh && lock(&self.groups().stops).contains_key(&key);
        let cancelled = self.stop_once(&gateway_id, &profile, &room_id, &key, fresh).await?;
        if replay && cancelled == 0 && room_working {
            return self.stop_once(&gateway_id, &profile, &room_id, &key, true).await;
        }
        Ok(cancelled)
    }

    /// Answer one pending action: `groups.retry`, `groups.discard`, or `groups.approve` with `choice`
    /// (`once` or `deny`, one the driver offered; Allow once only when reviewable). `member_name` names
    /// the bot in the refusal text.
    pub async fn group_act(&self, gateway_id: String, profile: Option<String>, room_id: String, action: GroupPendingAction, choice: Option<String>, member_name: String) -> Result<()> {
        let method = match action.kind.as_str() {
            "retry" => "groups.retry",
            "discard" => "groups.discard",
            "approval" => "groups.approve",
            _ => return Err(HermesError::Unavailable { message: "This group chat action is no longer available.".into() }),
        };
        if room_id.is_empty() || action.member_id.is_empty() || action.task_id.is_empty() || action.execution_generation < 1 {
            return Err(HermesError::Unavailable { message: "This group chat action is no longer available.".into() });
        }
        let mut request = json!({"room_id": room_id, "member_id": action.member_id, "task_id": action.task_id, "execution_generation": action.execution_generation});
        if action.kind == "approval" {
            let choice = choice.unwrap_or_default();
            let offered = (choice == "once" || choice == "deny") && action.choices.contains(&choice);
            let Some(request_id) = action.request_id.clone().filter(|_| offered) else {
                return Err(HermesError::Unavailable { message: "Approval needs its exact request and a choice the gateway offered.".into() });
            };
            if choice == "once" && !action.reviewable {
                return Err(HermesError::Unavailable { message: "Allow once needs a command or edit to review.".into() });
            }
            request["request_id"] = json!(request_id);
            request["choice"] = json!(choice);
        }
        if action.kind == "retry" {
            lock(&self.groups().stops).remove(&room_key(&gateway_id, &profile, &room_id));
        }
        match self.group_call_detailed(&gateway_id, &profile, method, request, None).await {
            Ok(_) => Ok(()),
            Err(f) => {
                let reason = failure_reason(&f);
                let message = match (action.kind.as_str(), reason.as_deref()) {
                    ("discard", Some("session_busy")) => Some(format!("{member_name} has not confirmed that its turn has stopped. The turn has been kept. Try Discard again when its computer is answering.")),
                    ("discard", Some("peer_unreachable")) if failure_detail(&f).is_some_and(|d| d.contains("gateway is too old to confirm this turn never started")) =>
                        Some(format!("Hermes on {member_name}'s computer is too old to confirm that this turn never started. The turn has been kept. Update Hermes on that computer, then try Discard again.")),
                    ("discard", Some("peer_unreachable")) => Some(format!("{member_name}'s computer is not answering. The turn has been kept. Reconnect that computer, then try Discard again.")),
                    ("retry", Some("session_busy")) => Some(format!("{member_name} may still be working on this turn. Try again once it has finished.")),
                    _ => None,
                };
                Err(message.map_or_else(|| HermesError::from(f), |message| HermesError::Unavailable { message }))
            }
        }
    }

    /// Continue a paused discussion (`groups.continue`).
    pub async fn group_continue(&self, gateway_id: String, profile: Option<String>, room_id: String, discussion_event_id: String) -> Result<()> {
        self.group_call(&gateway_id, &profile, "groups.continue", json!({"room_id": room_id, "discussion_event_id": discussion_event_id})).await.map(|_| ())
    }

    /// Rename the room (one `event_id` per rename).
    pub async fn group_rename(&self, gateway_id: String, profile: Option<String>, room_id: String, name: String) -> Result<GroupRoom> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(HermesError::Unavailable { message: "A group chat needs a name.".into() });
        }
        let v = self.group_call(&gateway_id, &profile, "groups.rename", json!({"room_id": room_id, "event_id": uuid(), "name": name})).await?;
        parse_room(v.get("room").unwrap_or(&Value::Null))
    }

    /// Save the room's purpose, shared notes and routing (`groups.context`). `routing` `lead` needs a
    /// seated `lead_member_id`; `None` keeps the current routing.
    pub async fn group_set_context(&self, gateway_id: String, profile: Option<String>, room_id: String, purpose: String, notes: String, routing: Option<String>, lead_member_id: Option<String>) -> Result<GroupContext> {
        if notes.trim().len() > MAX_ROOM_NOTES_BYTES as usize {
            return Err(HermesError::Unavailable { message: format!("Shared notes can be at most {MAX_ROOM_NOTES_BYTES} bytes.") });
        }
        if purpose.trim().chars().count() > 500 {
            return Err(HermesError::Unavailable { message: "The purpose can be at most 500 characters.".into() });
        }
        let mut request = json!({"room_id": room_id, "event_id": uuid(), "purpose": purpose, "notes": notes});
        if let Some(routing) = nonblank(routing) {
            if routing == "lead" && nonblank(lead_member_id.clone()).is_none() {
                return Err(HermesError::Unavailable { message: "Pick a lead first.".into() });
            }
            request["routing"] = json!(routing);
        }
        if let Some(lead) = nonblank(lead_member_id) {
            request["lead_member_id"] = json!(lead);
        }
        let v = self.group_call(&gateway_id, &profile, "groups.context", request).await?;
        parse_context(v.get("context").unwrap_or(&Value::Null)).ok_or_else(|| HermesError::Protocol { message: "groups.context answered no context".into() })
    }

    /// End the room (`disbandCanonicalGroup`). Only the matching tombstone proves it ended; a refusal
    /// keeps the room and says why.
    pub async fn group_disband(&self, gateway_id: String, profile: Option<String>, room_id: String) -> Result<()> {
        let key = room_key(&gateway_id, &profile, &room_id);
        match self.group_call_detailed(&gateway_id, &profile, "groups.disband", json!({"room_id": room_id, "cancel_id": uuid()}), None).await {
            Ok(v) => {
                let tombstone = v.get("tombstone").cloned().unwrap_or(Value::Null);
                if tombstone.get("room_id").and_then(Value::as_str) == Some(room_id.as_str()) && tombstone.get("disbanded_at").and_then(Value::as_f64).is_some_and(f64::is_finite) {
                    self.forget_room(&key);
                    Ok(())
                } else {
                    Err(HermesError::Unavailable { message: DISBAND_UNCONFIRMED.into() })
                }
            }
            Err(f) => {
                let why = match failure_reason(&f).as_deref() {
                    Some("peer_unreachable") => "Its work was stopped. A member's computer is not answering. Reconnect that computer, then try again.",
                    Some("room_stop_pending") => "The bots in this group chat have not all confirmed they stopped. Try again once they have. For a waiting turn, use Retry or Discard in the group chat.",
                    Some("member_home_unknown") => "One of its bot profiles is no longer set up on the computer running the group chat, so its Stop cannot be confirmed. Add that profile back to hosted_rooms.profiles, then try again.",
                    Some("room_disbanding_retry") => "Disband could not finish. Wait a moment, check the group chat, then try again.",
                    Some("peer_revoke_unsupported") => "Its work was stopped. A member cannot remove its access to this group chat. Update Hermes on that member's computer, then try again.",
                    Some("runtime_coordination_required") => "Hermes must be running on the computer that runs this group chat to stop its bots and remove their access. Start or reconnect Hermes there, then try again.",
                    _ if failure_text(&f).contains("still stopping") => "The bots in this group chat have not all confirmed they stopped. Try again once they have.",
                    _ => DISBAND_UNCONFIRMED,
                };
                Err(HermesError::Unavailable { message: format!("The group chat has been kept. {why}") })
            }
        }
    }

    /// Upload one file for the next message (`groups.attachment.upload`, a fresh `upload_id`); send its
    /// manifest with the draft.
    pub async fn group_upload(&self, gateway_id: String, profile: Option<String>, room_id: String, name: String, mime: String, data_base64: String) -> Result<GroupAttachment> {
        if data_base64.len() / 4 * 3 > MAX_ATTACHMENT_BYTES + 3 {
            return Err(HermesError::Unavailable { message: format!("{name} is larger than 15 MB.") });
        }
        let mime = if mime.trim().is_empty() { "application/octet-stream".to_owned() } else { mime.trim().to_owned() };
        let request = json!({"room_id": room_id, "upload_id": uuid(), "kind": kind_for_mime(&mime), "name": name, "mime": mime, "data_base64": data_base64});
        let v = self.group_call_detailed(&gateway_id, &profile, "groups.attachment.upload", request, Some(ATTACHMENT_TIMEOUT_MS)).await.map_err(HermesError::from)?;
        parse_attachment(&v).ok_or_else(|| HermesError::Protocol { message: "The upload was not confirmed".into() })
    }

    /// A file of a committed message (`groups.attachment.download`).
    pub async fn group_download(&self, gateway_id: String, profile: Option<String>, room_id: String, event_id: String, attachment_id: String) -> Result<Vec<u8>> {
        let request = json!({"room_id": room_id, "event_id": event_id, "attachment_id": attachment_id});
        let v = self.group_call_detailed(&gateway_id, &profile, "groups.attachment.download", request, Some(ATTACHMENT_TIMEOUT_MS)).await.map_err(HermesError::from)?;
        v.get("data_base64").and_then(Value::as_str).and_then(crate::workspace::decode_base64)
            .ok_or_else(|| HermesError::Protocol { message: "The file could not be read".into() })
    }

    /// Create a room on `gateway_id` (its home) with `picks`: bots there seat as their own profiles,
    /// bots on other connected gateways as peers pinned to their gateway, which each must be able to
    /// lend them. A lost reply keeps the exact request, so trying again (same name and bots) opens the
    /// room it may already have made. Peers are then invited and registered; any that did not join are
    /// listed (Retry in the room seats them).
    pub async fn group_create(&self, gateway_id: String, profile: Option<String>, name: String, picks: Vec<GroupMemberPick>) -> Result<GroupCreateOutcome> {
        let name = name.trim().chars().take(200).collect::<String>();
        if name.is_empty() {
            return Err(HermesError::Unavailable { message: "A group chat needs a name.".into() });
        }
        let key = json!([gateway_id, profile, name, picks.iter().map(|p| [p.gateway_id.clone(), p.profile.clone()]).collect::<Vec<_>>()]).to_string();
        // Fresh lender checks right before the first write.
        let remote: Vec<usize> = picks.iter().enumerate().filter(|(_, p)| p.gateway_id != gateway_id).map(|(i, _)| i).collect();
        let mut pins: HashMap<usize, GroupPeerTarget> = HashMap::new();
        if !remote.is_empty() {
            let home = self.group_capabilities(gateway_id.clone(), profile.clone()).await?;
            if !home.seats_peers {
                return Err(HermesError::Unavailable { message: CREATE_PEER_OWNER.into() });
            }
            let answers = futures_util::future::join_all(remote.iter().map(|&i| {
                let pick = picks[i].clone();
                async move { (i, self.group_capabilities(pick.gateway_id.clone(), Some(pick.profile.clone())).await) }
            })).await;
            for (i, answer) in answers {
                let label = picks[i].connection_label.clone().unwrap_or_else(|| picks[i].gateway_id.clone());
                let target = match answer {
                    Ok(caps) => caps.lend,
                    Err(_) => GroupPeerTarget { ready: false, gateway: None, catalog_digest: None, renewal: false, reason: Some("unreachable".into()) },
                };
                if !target.ready {
                    return Err(HermesError::Unavailable { message: group_peer_setup_text(target.reason.clone().unwrap_or_default(), label) });
                }
                pins.insert(i, target);
            }
        }
        let payload = {
            let mut creates = lock(&self.groups().creates);
            match creates.get(&key) {
                Some(intent) => intent.payload.clone(),
                None => {
                    let members = build_roster(&gateway_id, &picks, &pins).map_err(|m| HermesError::Unavailable { message: m.into() })?;
                    let payload = json!({"room_id": uuid(), "name": name, "members": members});
                    creates.insert(key.clone(), CreateIntent { payload: payload.clone(), uncertain: false });
                    payload
                }
            }
        };
        let room = match self.group_call_detailed(&gateway_id, &profile, "groups.create", payload.clone(), None).await {
            Ok(v) => {
                lock(&self.groups().creates).remove(&key);
                parse_room(v.get("room").unwrap_or(&Value::Null))?
            }
            Err(Failure::Other(e)) => {
                if let Some(intent) = lock(&self.groups().creates).get_mut(&key) {
                    intent.uncertain = true;
                }
                return Err(HermesError::Unavailable { message: format!("{CREATE_UNCERTAIN} ({e})") });
            }
            Err(f) => {
                let reason = failure_detail(&f).unwrap_or_else(|| failure_text(&f));
                let conflict = ["room_id belongs to a disbanded room", "room_id already exists with different state",
                    "room_id already belongs to a different authority", "invalid_params"].contains(&reason.as_str());
                if conflict {
                    let was = lock(&self.groups().creates).remove(&key);
                    if was.is_some_and(|i| i.uncertain) {
                        return Err(HermesError::Unavailable { message: CREATE_ENDED.into() });
                    }
                }
                return Err(HermesError::Unavailable { message: format!("{CREATE_REFUSED} {reason}") });
            }
        };
        // Seat each pinned member through the pick now made for that gateway and profile.
        let seats: Vec<(GroupMember, Option<(String, bool)>)> = room.members.iter().filter(|m| m.peer.is_some()).map(|m| {
            let pin = m.peer.clone().unwrap_or(GroupPeerPin { installation_id: String::new(), capability_digest: String::new(), profile: String::new() });
            let seat = pins.iter().find(|(i, t)| t.gateway.as_deref() == Some(pin.installation_id.as_str()) && picks[**i].profile == pin.profile)
                .map(|(i, t)| (picks[*i].gateway_id.clone(), t.renewal));
            (m.clone(), seat)
        }).collect();
        let key_room = room_key(&gateway_id, &profile, &room.room_id);
        let results = futures_util::future::join_all(seats.iter().map(|(member, seat)| {
            let room = room.clone();
            let profile = profile.clone();
            let gateway_id = gateway_id.clone();
            async move {
                let Some((seat_gateway, renewal)) = seat else { return Err(("peer_connection_missing".to_owned(), None)) };
                self.seat_peer(&gateway_id, &profile, &room, member, seat_gateway, *renewal, false).await
            }
        })).await;
        let mut unjoined = Vec::new();
        for ((member, _), result) in seats.iter().zip(results) {
            match result {
                Ok(()) => {
                    lock(&self.groups().seated).insert(format!("{key_room}\u{1f}{}", member.member_id), Instant::now());
                }
                Err((reason, detail)) => {
                    let name = member.display_name.clone().unwrap_or_else(|| member.handle.clone());
                    unjoined.push(GroupJoinProblem { member_id: member.member_id.clone(), message: peer_join_text(&reason, detail.as_deref(), &name) });
                }
            }
        }
        Ok(GroupCreateOutcome { room, unjoined })
    }

    /// Seat a peer member again (Retry on a member that has not joined, or whose access ended).
    pub async fn group_rejoin_peer(&self, gateway_id: String, profile: Option<String>, room_id: String, member_id: String) -> Result<()> {
        self.rejoin(&gateway_id, &profile, &room_id, &member_id).await
            .map_err(|(reason, detail, name)| HermesError::Unavailable { message: peer_join_text(&reason, detail.as_deref(), &name) })
    }

    /// Renew the grants of the room's joined peers that this client has not seated for a while
    /// (`renewPeers`: a grant allows dispatch for a day, and the home renews it only when it sends that
    /// member a turn). Call when the room opens and before a send; it waits at most 45 seconds. A
    /// renewal that fails changes nothing the member has now and is tried again five minutes later.
    pub async fn group_renew_peers(&self, gateway_id: String, profile: Option<String>, room_id: String, state: GroupRoomState) {
        let others = self.connected_gateways().into_iter().any(|g| g != gateway_id);
        if !others {
            return;
        }
        let key = room_key(&gateway_id, &profile, &room_id);
        let now = Instant::now();
        let due: Vec<String> = {
            let mut seated = lock(&self.groups().seated);
            let due: Vec<String> = state.peers.iter()
                .filter(|p| p.status == "ready" || p.status == "needs_reauthorization")
                .filter(|p| seated.get(&format!("{key}\u{1f}{}", p.member_id)).is_none_or(|at| now.duration_since(*at) >= SEAT_FRESH))
                .map(|p| p.member_id.clone())
                .collect();
            for member_id in &due {
                seated.insert(format!("{key}\u{1f}{member_id}"), now);
            }
            due
        };
        if due.is_empty() {
            return;
        }
        let work = futures_util::future::join_all(due.iter().map(|member_id| {
            let (gateway_id, profile, room_id, key) = (gateway_id.clone(), profile.clone(), room_id.clone(), key.clone());
            async move {
                if self.rejoin(&gateway_id, &profile, &room_id, member_id).await.is_err() {
                    let retry_at = Instant::now().checked_sub(SEAT_FRESH - RENEW_AGAIN).unwrap_or_else(Instant::now);
                    lock(&self.groups().seated).insert(format!("{key}\u{1f}{member_id}"), retry_at);
                }
            }
        }));
        let _ = tokio::time::timeout(RENEW_WAIT, work).await;
    }

    /// Forget what this client keeps for a room (its cursor, Stop id, peer seats and any send), after
    /// it ended elsewhere.
    pub fn group_forget(&self, gateway_id: String, profile: Option<String>, room_id: String) {
        self.forget_room(&room_key(&gateway_id, &profile, &room_id));
    }
}

/// Atomically drop a handed-back group send only when the room's current journal entry matches
/// `expected_event_id`.
#[uniffi::export]
pub fn group_drop_send_if_matching(
    client: Arc<HermesClient>,
    gateway_id: String,
    profile: Option<String>,
    room_id: String,
    expected_event_id: String,
) -> Result<bool> {
    client.group_drop_send_if_matching(gateway_id, profile, room_id, expected_event_id)
}

/// Forget every room's in-memory state and persisted send-journal entry for `gateway_id`,
/// including rooms never opened in this session.
#[uniffi::export]
pub fn group_forget_gateway(client: Arc<HermesClient>, gateway_id: String) {
    client.group_forget_gateway(&gateway_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, payload: Value) -> GroupEvent {
        parse_event(&json!({"room_id": "r", "seq": seq, "event_id": format!("e{seq}"), "kind": kind,
            "actor": {"kind": if kind == "message.member" { "member" } else { "user" }, "id": if kind == "message.member" { "ada" } else { "desktop" }},
            "payload": payload, "created_at": 1.0})).unwrap()
    }

    #[test]
    fn a_log_page_applies_only_without_a_hole() {
        let page = |seqs: &[i64]| seqs.iter().map(|&s| event(s, "message.user", json!({"text": "x"}))).collect::<Vec<_>>();
        assert_eq!(page_after(2, page(&[1, 2, 3, 4])).map(|p| p.len()), Some(2));
        assert!(page_after(2, page(&[4, 5])).is_none(), "seq 3 is missing");
        assert_eq!(page_after(5, page(&[3, 4, 5])).map(|p| p.len()), Some(0));
    }

    #[test]
    fn events_get_their_role_author_and_text() {
        let own = event(1, "message.user", json!({"text": "hi", "thread_id": "t1"}));
        assert!(own.own && own.role == GroupEventRole::Message && own.text == "hi" && own.thread_id.as_deref() == Some("t1"));
        let member = event(2, "message.member", json!({"content": "hello", "discussion_event_id": "d1"}));
        assert_eq!((member.member_id.as_deref(), member.text.as_str()), (Some("ada"), "hello"));
        assert_eq!(event(3, "turn.failed", json!({"error": "boom", "member_id": "ada"})).reason.as_deref(), Some("boom"));
        assert_eq!(event(4, "room.activity", json!({"status": "bounded"})).role, GroupEventRole::Paused);
        assert_eq!(event(5, "room.activity", json!({"status": "settled"})).role, GroupEventRole::Hidden);
        let cron = parse_event(&json!({"room_id": "r", "seq": 6, "event_id": "e6", "kind": "message.user", "actor": {"kind": "user", "id": "cron:daily", "display_name": "Daily"}, "payload": {"text": "t"}, "created_at": 1})).unwrap();
        assert!(cron.scheduled && !cron.own);
    }

    #[test]
    fn allow_once_needs_the_exact_request_and_a_real_command() {
        let check = |request: Option<&str>, approval: Value| approval_reviewable(&request.map(str::to_owned), &approval).2;
        assert!(check(Some("r1"), json!({"command": "rm -rf build", "request_id": "r1"})));
        assert!(!check(Some("r1"), json!({"command": "rm -rf build", "request_id": "r2"})), "another request");
        assert!(!check(None, json!({"command": "ls"})), "no request id");
        assert!(!check(Some("r1"), json!({"description": "edits a file"})), "no command");
        assert!(!check(Some("r1"), json!({"command": "<write_file> (path)"})), "a label alone");
        assert!(check(Some("r1"), json!({"command": "<write_file> (path)", "description": "writes notes.md"})));
    }

    #[test]
    fn capabilities_name_the_mode() {
        assert_eq!(groups_mode(&json!({"driver": true, "methods": [], "features": []})), GroupsMode::Canonical);
        assert_eq!(groups_mode(&json!({"driver": false, "persistent_process": false})), GroupsMode::Legacy);
        assert_eq!(groups_mode(&json!({"driver": false, "persistent_process": true, "protocol_version": 2})), GroupsMode::Unavailable);
        assert_eq!(groups_mode(&json!({"driver": true, "methods": "nope"})), GroupsMode::Unavailable);
    }

    #[test]
    fn a_pause_is_actionable_until_something_moves_it_on() {
        let pause = |seq, d: &str, t: &str| event(seq, "room.activity", json!({"status": "bounded", "discussion_event_id": d, "thread_id": t}));
        let mut log = vec![
            event(1, "message.user", json!({"text": "go", "thread_id": "t"})),
            event(2, "message.member", json!({"text": "a", "discussion_event_id": "e1"})),
            pause(3, "e1", "t"),
        ];
        assert_eq!(group_pauses(log.clone(), 5), vec![GroupPause { seq: 3, count: 1, actionable: true }]);
        assert!(!group_pauses(log.clone(), 0)[0].actionable, "no continues left");
        log.push(event(4, "room.stop_requested", json!({})));
        assert!(!group_pauses(log, 5)[0].actionable, "Stop came after it");
    }

    #[test]
    fn default_names_are_short_and_unique() {
        assert_eq!(group_default_name(vec!["Ada".into(), "Linus".into()], vec![]), "Ada, Linus");
        assert_eq!(group_default_name(vec!["Ada".into(), "Linus".into()], vec!["Ada, Linus".into()]), "Ada, Linus 2");
        let long = group_default_name(vec!["x".repeat(80)], vec!["x".repeat(64)]);
        assert_eq!((long.chars().count(), long.ends_with(" 2")), (64, true));
    }

    #[test]
    fn rosters_seat_local_bots_and_pin_peers() {
        let pick = |gw: &str, profile: &str, label: &str| GroupMemberPick { gateway_id: gw.into(), profile: profile.into(), handle: profile.into(), display_name: None, connection_label: Some(label.into()) };
        let ready = GroupPeerTarget { ready: true, gateway: Some("install:b".into()), catalog_digest: Some("dig".into()), renewal: true, reason: None };
        let roster = build_roster("a", &[pick("a", "hermes", "Mac"), pick("b", "hermes", "Mac Mini")], &HashMap::from([(1, ready.clone())])).unwrap();
        assert_eq!(roster[0]["target"], json!({"kind": "local", "profile": "hermes"}));
        assert_eq!((roster[1]["handle"].clone(), roster[1]["target"]["installation_id"].clone()), (json!("hermes-mac-mini"), json!("install:b")));
        assert_eq!(roster[1]["display_name"], json!("hermes · Mac Mini"));
        assert_eq!(build_roster("a", &[pick("a", "x", "M")], &HashMap::new()), Err(CREATE_SIZE));
        assert_eq!(build_roster("a", &[pick("a", "x", "M"), pick("a", "x", "M")], &HashMap::new()), Err(CREATE_DUPLICATE));
        let all = GroupMemberPick { handle: "all".into(), ..pick("a", "y", "M") };
        assert_eq!(build_roster("a", &[pick("a", "x", "M"), all], &HashMap::new()), Err(CREATE_DUPLICATE));
        assert_eq!(build_roster("a", &[pick("a", "x", "M"), pick("b", "y", "N")], &HashMap::new()), Err(CREATE_PEER_OWNER));
    }

    #[test]
    fn lenders_need_a_direct_text_only_catalog_for_the_profile() {
        let caps = |catalog: Value| json!({"authority_gateway_id": "install:b", "methods": ["groups.peer.invite"], "features": ["peer_renewal_horizon"],
            "room_link": {"enabled": true, "catalog": catalog}});
        let good = json!({"installation_id": "install:b", "protocol_versions": [2], "link_modes": ["direct"], "persistent_process": true, "text": true,
            "attachments": false, "execution_policy": {"target_profile": "hermes"}, "catalog_digest": "dig", "endpoint": {"available": true, "url": "https://b/room"}});
        let t = peer_target(&caps(good.clone()), Some("hermes"));
        assert!(t.ready && t.renewal && t.catalog_digest.as_deref() == Some("dig"));
        assert_eq!(peer_target(&caps(good.clone()), Some("other")).reason.as_deref(), Some("peer_target_unsupported"));
        let mut no_url = good.clone();
        no_url["endpoint"] = json!({"available": false});
        assert_eq!(peer_target(&caps(no_url), Some("hermes")).reason.as_deref(), Some("endpoint_required"));
        assert_eq!(peer_target(&json!({"methods": []}), Some("hermes")).reason.as_deref(), Some("peer_invite_unsupported"));
    }
}
