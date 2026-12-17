//! A fake canonical gateway: enough of the session authority (`gateway/session_controls.py`)
//! to drive the core end to end. It enforces what the real owner enforces — attach before
//! control, generation and revision fences, `prompt_id`-keyed prompts, per-session `seq` with a
//! replay ring — and validates every frame it receives against the vendored contract.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::Message;

use super::contract::contract;

mod auth;
mod bots;
mod capabilities;
mod groups;
mod relay;
// Bot Screen (`fake/display.rs`): `display.*` and the `/api/display/ws` RFB bridge.
mod display;
mod i18n;
// Kanban K1 (`fake/kanban.rs`): the `kanban` dashboard plugin's read routes.
mod kanban;
mod settings;
mod ops;
mod starmap_pet;
mod voice;
mod workspace;
#[allow(unused_imports)]
pub use auth::FakeAuth;
#[allow(unused_imports)]
pub use bots::{base64_encode, FakeProfile};
#[allow(unused_imports)]
pub use groups::{FakeGroups, FakeLend, FakeRoom};
#[allow(unused_imports)]
pub use relay::FakeRelay;
#[allow(unused_imports)]
pub use display::{Encoding, FakeDisplay, FakeScreen, FakeUpdate, Fill, Image, Paint, Tile};
#[allow(unused_imports)]
pub use workspace::{FakeRepo, FakeRepoFile};
#[allow(unused_imports)]
pub use kanban::{run as kanban_run, task as kanban_task, FakeKanban, FakeKanbanBoard};

#[derive(Debug, Clone)]
pub struct FakeOptions {
    pub stream_replies: bool,
    pub heartbeat: bool,
    /// Answer `gateway.ping` (a silent peer lets the heartbeat deadline pass).
    pub answer_pings: bool,
    pub clarify_batch: bool,
    pub process_epoch: String,
    /// Plain HTTP `GET /` before the upgrade gets this page (a dashboard serving its token).
    pub index_page: Option<String>,
    /// Refuse every upgrade with HTTP 403.
    pub refuse_upgrade: bool,
    /// Models whose pick needs the owner's confirmation token.
    pub guarded_models: Vec<String>,
    /// The next N upgrades are accepted and then closed before `gateway.ready`.
    pub drop_before_ready: u32,
    /// Answer `client.capabilities` only after this many milliseconds.
    pub capabilities_delay_ms: u64,
    /// Receiving this method drops the socket without answering.
    pub drop_on_method: Option<String>,
    /// Events published into a session's ring while `session.resume` is handled, before the
    /// socket is subscribed (the window between a reconnect replay and its re-attach).
    pub publish_on_resume: Vec<(String, String, Value)>,
    /// Receiving this method makes the peer go silent: no reply, and it stops reading (so a close
    /// frame is never answered either), as a hung host would.
    pub hang_on_method: Option<String>,
    /// Answer `session.resume` only after this many milliseconds (the attach itself happens at once).
    pub resume_delay_ms: u64,
    /// The next REST edit commits, then the connection drops before the reply (a lost reply).
    pub lose_next_rest_reply: bool,
    /// Answer `session.mutate` only after this many milliseconds (it commits at once).
    pub mutate_delay_ms: u64,
    /// Answer `wake.start` only after this many milliseconds.
    pub wake_start_delay_ms: u64,
    /// Answer `prompt.submit` only after this many milliseconds.
    pub prompt_delay_ms: u64,
    /// Model a gateway launched in this profile (`gateway/session_controls.py` `_sibling_for`): a
    /// frame without `profile` acts on the launch profile, `"default"` on the root home, and a
    /// session-scoped frame routed to a profile that does not hold the session is `not_found`.
    pub launch_profile: Option<String>,
    /// The socket is not a native reader (`gateway/session_listing.py:27-30,60`): the stored feed
    /// lists nothing to it, messaging rows included.
    pub not_native_reader: bool,
    /// `session.list` from a gateway older than its `picker` field: unknown params are refused
    /// with code 4000 (`extra="forbid"`), and rows carry no `last_active_at`.
    pub list_without_picker: bool,
    /// An older backend without the batched `/api/profiles/sessions/sidebar` (it 404s).
    pub no_sidebar_route: bool,
    /// `projects.project_sessions` from a backend older than its paged mode: `limit`, `cursor` and
    /// `pinned_ids` are unknown params, refused with code 4000 (`extra="forbid"`).
    pub project_sessions_unpaged: bool,
    /// Server requests asked while `session.resume` is answered, after its snapshot listed
    /// `open_requests` and before the reply is written (`session_controls.py:729-741`).
    pub ask_on_resume: Vec<(String, String, Value)>,
    /// Methods the owner refuses with this error (code, message, data) before anything else.
    pub refuse: HashMap<String, (i64, String, Value)>,
    /// Methods the owner refuses this way from their Nth call on (N earlier calls succeed).
    pub refuse_from: HashMap<String, (usize, (i64, String, Value))>,
    /// This method's call number N (0-based, as `refuse_from` counts) is refused this way; no other.
    pub refuse_call: Option<(String, usize, (i64, String, Value))>,
    /// Receiving this method's call number N (0-based, counting calls handled so far) drops the
    /// socket without answering, once.
    pub drop_on_call: Option<(String, usize)>,
    /// The next N `profiles.configure` writes of `ui_meta` find another writer got there first:
    /// it adds its own field and bumps the revision between this client's read and its write.
    pub meta_races: u32,
    /// `DELETE /api/profiles/{name}` deletes the directory but its identity settlement stays
    /// pending (`profiles.py:897-900`).
    pub profile_delete_pending: bool,
    /// A titled create races another writer: the owner makes this session id, titled and hidden,
    /// after this client's lookup and before its title write, and leaves the new session untitled.
    pub title_race: Option<String>,
    /// A taken title is answered as a legacy sidecar answers it (4022 with the text) instead of
    /// the canonical owner's `-32603 internal error`.
    pub legacy_title_errors: bool,
    /// Another writer's Bot Chat (this id, with history) lands after this client's lookup and
    /// before its titled create, which the owner then answers with that chat.
    pub chat_appears_before_create: Option<String>,
    /// The batched sidebar route's response cache (`profiles.py:241` `_SIDEBAR_CACHE_TTL_SECONDS`).
    pub sidebar_cache_ttl_ms: u64,
    /// The account connectors gate is closed (`_account_gate_closed`, `methods_connectors.py:75-81`).
    pub connectors_unavailable: bool,
    /// Simulate an older gateway missing Batch 8 settings REST endpoints (answers 404 Not Found).
    pub no_settings_routes: bool,
    /// Allow multiple concurrent WebSocket connections (e.g. main + bound per-profile relay sockets).
    pub allow_multiple_connections: bool,
}

impl Default for FakeOptions {
    fn default() -> Self {
        Self {
            stream_replies: false,
            heartbeat: false,
            answer_pings: true,
            clarify_batch: false,
            process_epoch: "proc-1".into(),
            index_page: None,
            refuse_upgrade: false,
            guarded_models: Vec::new(),
            drop_before_ready: 0,
            capabilities_delay_ms: 0,
            drop_on_method: None,
            publish_on_resume: Vec::new(),
            hang_on_method: None,
            resume_delay_ms: 0,
            lose_next_rest_reply: false,
            mutate_delay_ms: 0,
            wake_start_delay_ms: 0,
            prompt_delay_ms: 0,
            launch_profile: None,
            not_native_reader: false,
            list_without_picker: false,
            no_sidebar_route: false,
            project_sessions_unpaged: false,
            ask_on_resume: Vec::new(),
            refuse: HashMap::new(),
            refuse_from: HashMap::new(),
            refuse_call: None,
            drop_on_call: None,
            meta_races: 0,
            profile_delete_pending: false,
            title_race: None,
            legacy_title_errors: false,
            chat_appears_before_create: None,
            sidebar_cache_ttl_ms: 5_000,
            connectors_unavailable: false,
            no_settings_routes: false,
            allow_multiple_connections: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FakeSession {
    pub profile: String,
    pub title: Option<String>,
    pub epoch: String,
    pub seq: u64,
    pub ring: Vec<Value>,
    pub generation: i64,
    pub revision: i64,
    pub prompts: Vec<Value>,
    pub running: bool,
    pub messages: Vec<Value>,
    pub model: String,
    pub archived: bool,
    pub cwd: Option<String>,
    /// The row's `source` label (`gui` for the app's own; `telegram`, `discord`, … for a
    /// messaging lane's conversation).
    pub source: String,
    /// A compressed lineage: REST rows name the conversation by this newest segment, with the
    /// session's own id as `_lineage_root_id` (`list_sessions_rich` projects a lineage onto its tip).
    pub rest_tip: Option<String>,
    /// Open on the gateway, so listed by the live feed only: what `session.create` makes, until
    /// its last viewer closes it. Seeded sessions (`add_session`) are closed ones, listed by the
    /// stored feed only (`gateway/session_listing.py`: canonical sessions are in the live feed).
    pub live: bool,
    /// Retired by the gateway while open, never ended: in neither `session.list` feed (the stored
    /// one lists only ended local chats, `session_listing.py:216`; `retire_idle` takes it out of
    /// the live one, `session_retirement.py:45-61`), still in its project's lists.
    pub retired: bool,
    pub chat_id: Option<String>,
    pub chat_type: Option<String>,
    pub chat_name: Option<String>,
    pub thread_id: Option<String>,
    pub thread_name: Option<String>,
    /// `sessions.pinned` and the read watermark's verdict, which only REST rows carry.
    pub pinned: bool,
    pub unread: bool,
    /// `sessions.ended_at`, carried by REST rows only (the socket feed omits it).
    pub ended_at: Option<f64>,
    /// Hidden from every list unless `include_hidden` (`sessions.hidden`).
    pub hidden: bool,
    /// Created with `follow_profile_config` (its frozen request names it).
    pub follow_profile_config: bool,
    /// Pending queue rows returned in `session.resume` snapshots (`pending`).
    pub pending: Vec<Value>,
    /// The session's own `show_reasoning` (`config.set show_reasoning`); none until set, when the
    /// owner reports the launch default (on for a Desktop launch).
    pub show_reasoning: Option<bool>,
    /// Durable row ids for `messages` (each row also carries its own `row_id`).
    next_row: i64,
}

impl FakeSession {
    fn new(profile: &str, epoch: &str) -> Self {
        Self {
            profile: profile.into(),
            title: None,
            epoch: epoch.into(),
            seq: 0,
            ring: Vec::new(),
            generation: 1,
            revision: 1,
            prompts: Vec::new(),
            running: false,
            messages: Vec::new(),
            model: "base-model".into(),
            archived: false,
            cwd: None,
            source: "gui".into(),
            rest_tip: None,
            live: false,
            retired: false,
            chat_id: None,
            chat_type: None,
            chat_name: None,
            thread_id: None,
            thread_name: None,
            pinned: false,
            unread: false,
            ended_at: None,
            hidden: false,
            follow_profile_config: false,
            pending: Vec::new(),
            show_reasoning: None,
            next_row: 100,
        }
    }

    /// Append a durable transcript row.
    pub fn push_message(&mut self, role: &str, text: &str) -> i64 {
        self.next_row += 1;
        self.messages.push(json!({"role": role, "content": text, "row_id": self.next_row, "timestamp": 1000.0 + self.next_row as f64}));
        self.next_row
    }
}

/// A multiplexer's ticket scoping: a socket opened with a control-socket ticket acts for the
/// profile it was minted for, and the owner refuses it any other (`session_listing.py`
/// `stored_picker_sessions`: `actor.profile_id != authority.profile_id` → `profile_mismatch`).
pub struct TicketScopes {
    /// The control mock's request log (`support::control`): ticket `Tk-<n>` is its `n`-th mint.
    pub minted: Arc<Mutex<Vec<Value>>>,
    /// Profile name → the `profile_id` its tickets name.
    pub ids: HashMap<String, String>,
}

#[derive(Default)]
pub struct FakeState {
    pub options: FakeOptions,
    /// With this set, sockets are scoped to their ticket's profile.
    pub ticket_scopes: Option<TicketScopes>,
    /// Connection number → the `profile_id` its ticket was minted for.
    pub conn_tickets: HashMap<u64, String>,
    /// Every inbound frame: (connection number, frame).
    pub frames: Vec<(u64, Value)>,
    pub violations: Vec<String>,
    /// (`Sec-WebSocket-Protocol`, path + query) of every upgrade.
    pub upgrades: Vec<(Option<String>, String)>,
    /// (request line, headers) of every plain HTTP request.
    pub http: Vec<(String, HashMap<String, String>)>,
    pub sessions: HashMap<String, FakeSession>,
    conn: Option<(u64, mpsc::UnboundedSender<Message>)>,
    connections: u64,
    pub(crate) socket_generation: u64,
    subscribed: HashSet<String>,
    /// sid → this socket's `subscription_id` (one per attach, as the authority mints them).
    subscription_ids: HashMap<String, String>,
    attaches: u64,
    /// sid → `(replay_epoch, seq)` a `session.events.since` answered on this socket. The next
    /// `session.resume` pops it and catches the socket up from there (`session_controls.py`
    /// `resume` → `SessionAuthority.attach(replay_from=…)` → `SessionEvents.catch_up`); a
    /// `session.detach` leaves it in place.
    replay_cursors: HashMap<String, (String, u64)>,
    /// Committed edits by `request_id` (an exact retry replays the receipt).
    pub receipts: HashMap<String, Value>,
    pub projects: Vec<Value>,
    pub active_project: Option<String>,
    /// Bodies of plain HTTP requests, in arrival order (`(request line, body)`).
    pub http_bodies: Vec<(String, Value)>,
    /// The owner's open server→client requests (`gateway/session_server_requests.py` `_open`).
    server_requests: HashMap<String, OpenServerRequest>,
    /// Method of every server request ever sent, by id (to validate a late response).
    issued: HashMap<String, String>,
    /// id → who settled it (`app`, or `other` for the second viewer) and with what `result`
    /// (`None` for an error frame, which settles as no answer: `resolve`, `:89-95`).
    pub settled_requests: HashMap<String, (String, Option<Value>)>,
    /// Sessions the scripted second viewer is attached to.
    other_viewers: HashSet<String>,
    /// profile → why its store cannot be read: the per-profile REST lists answer 200 with an
    /// `errors` entry and no rows for it (`profiles.py:203-225,448`).
    pub profile_errors: HashMap<String, String>,
    admissions: u64,
    created: u64,
    stall: Option<Duration>,
    // Phase 3 (`fake/workspace.rs`).
    /// sid → `process.list` rows (`process_snapshot` shape).
    pub processes: HashMap<String, Vec<Value>>,
    /// sid → `subagent.list` rows (`subagent_row` shape).
    pub subagents: HashMap<String, Vec<Value>>,
    /// subagent id → its live transcript.
    pub subagent_tails: HashMap<String, String>,
    /// sid → checkpoints `{hash, timestamp, message}`, plus the fake's own `_diff`, `_stat`,
    /// `_files` and `_user_edits` (stripped from `rollback.list` rows, whose contract allows only
    /// the three public keys).
    pub checkpoints: HashMap<String, Vec<Value>>,
    pub checkpoints_disabled: bool,
    /// Every whole-tree `rollback.restore` the owner ran.
    pub restores: Vec<Value>,
    /// Files on the gateway host (path → bytes); folders are implied by them, or listed in `dirs`.
    pub files: std::collections::BTreeMap<String, Vec<u8>>,
    pub dirs: std::collections::BTreeSet<String>,
    pub default_cwd: String,
    pub repo: Option<FakeRepo>,
    /// (route, body) of every git mutation.
    pub git_ops: Vec<(String, Value)>,
    /// Pad every `/api/fs` / `/api/git` JSON reply with this many bytes (an oversized answer).
    pub rest_padding: usize,
    /// Symlinks on the gateway host: link path → target path.
    pub links: HashMap<String, String>,
    /// Omit `mtimeMs` in `/api/fs/stat` responses (models SSH-backed gateway stat).
    pub omit_stat_mtime: bool,
    /// The saved `config.yaml`, as `GET /api/config?include_defaults=false` answers it.
    pub config: Value,
    /// What `GET /api/cron/jobs` lists (`hermes_cli/web_routers/cron.py`).
    pub cron_jobs: Value,
    /// job id → what `GET /api/cron/jobs/{id}/runs` lists.
    pub cron_runs: HashMap<String, Value>,
    /// sid → the host folder its docker sandbox mounts as `/workspace`. A session-scoped read of a
    /// `/workspace/...` path the host does not have is served from there (`_agent_fs_path`: host
    /// path first, translation on a miss, `web_server_files.py:282-296`); listings name no session.
    pub sandboxes: HashMap<String, String>,
    /// `session.transcript`'s projected-JSON budget per page (`PAGE_BYTES`, 2 MiB).
    pub transcript_page_bytes: usize,
    /// How many of the next cursor reads of `session.transcript` find their cursor stale (`reset`).
    pub transcript_resets: u32,
    // Hermes Bots (`fake/bots.rs`).
    pub profiles: Vec<FakeProfile>,
    profiles_seeded: bool,
    /// profile → its cron store as `cron.manage` lists it (`_format_job` rows).
    pub routines: HashMap<String, Vec<Value>>,
    /// Profiles whose `state.db` the route has latched as corrupt (`hermes_state_health`): the
    /// batched sidebar names them in `storage` (`profiles.py:231-236`).
    pub corrupt_profiles: HashSet<String>,
    /// (method, `error` object) of every error the owner answered, in order.
    pub errors_sent: Vec<(String, Value)>,
    /// method → calls handled so far (for `refuse_from`).
    pub method_calls: HashMap<String, usize>,
    /// Batch 6: per-profile capability state, spawned actions, connector sign-ins
    /// (op id → (profile, connector, settled)).
    pub caps: HashMap<String, capabilities::CapsProfile>,
    pub actions: HashMap<String, capabilities::FakeAction>,
    pub connector_ops: HashMap<String, capabilities::FakeConnectorOp>,
    /// Batch 6 follow-up: mutable git repo tips (`url -> 40-hex sha`) and plugin install knobs.
    pub plugin_repo_tips: std::collections::BTreeMap<String, String>,
    pub legacy_plugin_install: bool,
    pub plugin_inspect_unavailable: bool,
    pub hang_plugins_install: bool,
    /// The batched sidebar's cached answers by query (`_sidebar_singleflight_cache`).
    sidebar_cache: HashMap<String, (std::time::Instant, String)>,
    /// The Hermes Mobile connector's silent runs (`GET /api/plugins/hermes-mobile-app-connector/
    /// sessions/silent`): ids of automated runs whose final reply was a silence marker. `None`:
    /// the plugin is not installed, and the route 404s.
    pub silent_runs: Option<HashSet<String>>,
    /// The `kanban` dashboard plugin (`fake/kanban.rs`); not installed by default.
    pub kanban: kanban::FakeKanban,
    /// Batch 7: the group chat owner (`fake/groups.rs`).
    pub groups: groups::FakeGroups,
    /// Batch 7: the bot relay's owner side (`fake/relay.rs`).
    pub relay: relay::FakeRelay,
    /// Bot Screen (`fake/display.rs`): the host's screens and the bridge's record.
    pub display: display::FakeDisplay,
    /// Batch 8: settings and admin state (`fake/settings.rs`).
    pub settings: settings::FakeSettings,
    /// Batch 9: git ship bar & disabled-route simulation (`fake/workspace.rs`).
    pub git_ship: workspace::FakeGitShip,
    /// Batch 9: Command Center & Session Import state (`fake/ops.rs`).
    pub ops: ops::FakeOps,
    /// Batch 9: Starmap & Pet companion state (`fake/starmap_pet.rs`).
    pub starmap: starmap_pet::FakeStarmapPet,
    /// Batch 9: Voice & Wake Word state (`fake/voice.rs`).
    pub voice: voice::FakeVoice,
    /// Batch 9: i18n language packs (`fake/i18n.rs`).
    pub i18n: i18n::FakeI18n,
    pub disabled_rest_routes: HashSet<String>,
    pub disabled_rpc_methods: HashSet<String>,
    /// Optional password/native-PKCE auth gate (`fake/auth.rs`).
    pub auth: Option<auth::FakeAuth>,
}

type Reply = Result<Value, (i64, String, Value)>;

/// One request waiting for a viewer's answer (`_Pending`: session, method, the frame's params).
#[derive(Debug, Clone)]
pub struct OpenServerRequest {
    pub sid: String,
    pub method: String,
    pub params: Value,
    /// Handed to a re-attaching viewer in `open_requests` (`_Pending.replay`).
    pub replay: bool,
}

/// The socket's display rows of stored messages (`tui_gateway/session_history.py:297-373`
/// `_history_to_messages`, used by `session.resume` and `session.transcript`): assistant rows that
/// only made tool calls are dropped (their calls label the tool rows), and a tool row keeps its
/// name, `context`, arguments, call id and `display_metadata` but not its result, except for the
/// edit tools (`:342`). REST `/messages` serves the stored rows themselves.
pub fn display_rows(messages: &[Value]) -> Vec<Value> {
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut out = Vec::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or_default();
        for call in m["tool_calls"].as_array().into_iter().flatten() {
            let args = call["function"]["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or(json!({}));
            if let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str()) {
                calls.insert(id.to_owned(), (name.to_owned(), args));
            }
        }
        if role == "tool" {
            let (name, args) = calls
                .get(m["tool_call_id"].as_str().unwrap_or_default())
                .cloned()
                .unwrap_or_else(|| (m["tool_name"].as_str().unwrap_or("tool").to_owned(), json!({})));
            let context = args["command"].as_str().or_else(|| args["path"].as_str()).unwrap_or_default().chars().take(80).collect::<String>();
            let mut row = json!({"role": "tool", "name": name, "context": context});
            if ["write_file", "patch", "skill_manage"].contains(&name.as_str()) {
                row["content"] = m["content"].clone();
            }
            for key in ["tool_call_id", "timestamp", "display_metadata"] {
                if !m[key].is_null() {
                    row[key] = m[key].clone();
                }
            }
            if args.as_object().is_some_and(|a| !a.is_empty()) {
                row["args"] = args;
            }
            out.push(row);
            continue;
        }
        let text = m["content"].as_str().or_else(|| m["text"].as_str()).unwrap_or_default();
        // An assistant row with only reasoning still shows (`has_assistant_detail`, `:348`).
        if text.trim().is_empty() && !(role == "assistant" && m["reasoning"].is_string()) {
            continue;
        }
        let mut row = m.clone();
        if let Some(o) = row.as_object_mut() {
            o.remove("tool_calls");
            o.remove("_inline_image");
        }
        out.push(row);
    }
    out
}

/// `path` is `root` or a folder inside it (`/srv/api/x`, never `/srv/api-old`).
fn under_root(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    !root.is_empty() && (path.trim_end_matches('/') == root || path.starts_with(&format!("{root}/")))
}

/// An opaque cursor's text (the owner's is URL-safe base64 of the same JSON, `encode_cursor`).
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

fn refusal(reason: &str) -> (i64, String, Value) {
    (4001, reason.into(), json!({"reason": reason}))
}

/// `hermes_cli/config.py` `_deep_merge`: a map over a map merges key by key; anything else replaces.
fn deep_merge(base: Value, over: Value) -> Value {
    match (base, over) {
        (Value::Object(mut base), Value::Object(over)) => {
            for (key, value) in over {
                let merged = deep_merge(base.remove(&key).unwrap_or(Value::Null), value);
                base.insert(key, merged);
            }
            Value::Object(base)
        }
        (_, over) => over,
    }
}

impl FakeState {
    /// The `profile_id` the ticket offered in `protocols` was minted for (`TicketScopes`).
    fn ticket_profile(&self, protocols: Option<&str>) -> Option<String> {
        let scopes = self.ticket_scopes.as_ref()?;
        let ticket = protocols?.split(',').map(str::trim).find_map(|p| p.strip_prefix("hermes-gateway-ticket.Tk-"))?;
        let n: usize = ticket.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()?;
        let minted = scopes.minted.lock().unwrap();
        let mint = minted.iter().filter(|r| r["verb"] == "session-ticket").nth(n.checked_sub(1)?)?;
        mint["params"]["profile_id"].as_str().map(str::to_owned)
    }

    /// A session request naming a profile its socket's ticket was not minted for: refused.
    fn ticket_refusal(&self, conn: u64, method: &str, p: &Value) -> Option<Value> {
        let scopes = self.ticket_scopes.as_ref()?;
        let own = self.conn_tickets.get(&conn)?;
        let session_verb = ["session.", "prompt.", "approval.", "clarify."].iter().any(|v| method.starts_with(v));
        let wanted = scopes.ids.get(p["profile"].as_str().filter(|n| !n.is_empty())?)?;
        (session_verb && wanted != own).then(|| json!({"code": 4001, "message": "profile_mismatch", "data": {"reason": "profile_mismatch"}}))
    }

    fn send(&self, msg: Value) {
        if let Some((_, tx)) = &self.conn {
            let _ = tx.send(Message::Text(msg.to_string()));
        }
    }

    /// Publish a session event: stamped, kept in the ring, sent if this socket is subscribed.
    pub fn publish(&mut self, sid: &str, kind: &str, payload: Value) -> u64 {
        self.publish_with_generation(sid, kind, payload, Some(self.sessions[sid].generation))
    }

    pub fn publish_with_generation(&mut self, sid: &str, kind: &str, payload: Value, generation: Option<i64>) -> u64 {
        let session = self.sessions.get_mut(sid).expect("publish to a known session");
        session.seq += 1;
        let params = json!({
            "type": kind, "session_id": sid, "seq": session.seq, "replay_epoch": session.epoch,
            "execution_generation": generation, "authority_epoch": 1, "payload": payload,
        });
        session.ring.push(params.clone());
        let seq = session.seq;
        if self.subscribed.contains(sid) {
            self.send(json!({"jsonrpc": "2.0", "method": "event", "params": params}));
        }
        seq
    }

    /// Drop the current socket from the server side (a network blip).
    pub fn drop_connection(&mut self) {
        if let Some((_, tx)) = self.conn.take() {
            let _ = tx.send(Message::Close(None));
        }
        self.reset_socket_state();
    }

    fn reset_socket_state(&mut self) {
        self.socket_generation += 1;
        self.subscribed.clear();
        self.subscription_ids.clear();
        self.replay_cursors.clear();
    }

    /// Subscribe this socket to `sid` (an attach); an existing attachment keeps its id.
    fn attach(&mut self, sid: &str) {
        if self.subscribed.insert(sid.to_owned()) {
            self.attaches += 1;
            let id = format!("sub-{sid}-{}", self.attaches);
            self.subscription_ids.insert(sid.to_owned(), id);
        }
    }

    pub fn subscription_id(&self, sid: &str) -> Option<String> {
        self.subscription_ids.get(sid).cloned()
    }

    /// Raise a canonical approval prompt at the session's current generation.
    pub fn raise_approval(&mut self, sid: &str, prompt_id: &str, command: &str) {
        let generation = self.sessions[sid].generation;
        let prompt = json!({"kind": "approval", "prompt_id": prompt_id, "execution_generation": generation,
            "command": command, "description": "needs approval", "choices": ["once", "deny", "session", "always"]});
        self.sessions.get_mut(sid).unwrap().prompts.push(prompt.clone());
        self.publish(sid, "approval.request", prompt);
    }

    /// Send a server→client request to the viewers attached to `sid` (`_ask`): a socket not
    /// subscribed to the session is not sent it, though a later attach re-delivers it
    /// (`open_requests`).
    /// With no viewer attached (neither this socket nor the scripted other viewer) nothing is
    /// opened: `_ask` returns at once (`session_server_requests.py:172-173`), recorded here as
    /// settled by `nobody`. The params are held to the contract, as the real sidecar's are.
    pub fn ask_viewer(&mut self, id: &str, method: &str, params: Value) {
        let sid = params["session_id"].as_str().unwrap_or_default().to_owned();
        self.violations.extend(contract().validate_server_request(method, &params));
        self.issued.insert(id.into(), method.into());
        let here = self.subscribed.contains(&sid);
        if !here && !self.other_viewers.contains(&sid) {
            self.settled_requests.insert(id.into(), ("nobody".into(), None));
            return;
        }
        // Automatic window requests are not handed to a reconnecting viewer again
        // (`gateway/local_desktop_ui.py:212-219`, `replay=False`).
        let replay = !matches!(method, "preview.read" | "preview.act" | "terminal.read" | "window.read" | "theme.apply" | "theme.pick" | "tour");
        self.server_requests.insert(id.into(), OpenServerRequest { sid: sid.clone(), method: method.into(), params: params.clone(), replay });
        if here {
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        }
    }

    /// A scripted second viewer (a desktop) attaches to `sid`: requests open for it too, and it
    /// may answer them (`other_viewer_answers`).
    pub fn attach_other_viewer(&mut self, sid: &str) {
        self.other_viewers.insert(sid.to_owned());
    }

    /// A viewer's response frame (`resolve`): the first one settles the request, an error frame
    /// as no answer (`value ""`, `:89-95`); every viewer then gets `request.cancel reason:
    /// resolved` (`_ask`, `:202-208`). A frame for a request no longer open, or from a viewer not
    /// attached to its session (`may_settle`, `:55-69`), is dropped.
    pub fn settle_server_request(&mut self, id: &str, by: &str, frame: &Value) -> bool {
        let attached = match self.server_requests.get(id) {
            Some(open) if by == "app" => self.subscribed.contains(&open.sid),
            Some(open) => self.other_viewers.contains(&open.sid),
            None => false,
        };
        if !attached {
            return false;
        }
        let Some(open) = self.server_requests.remove(id) else { return false };
        let result = if frame.get("error").is_some() { None } else { frame.get("result").cloned() };
        self.settled_requests.insert(id.into(), (by.into(), result));
        if self.sessions.contains_key(&open.sid) {
            self.publish(&open.sid, "request.cancel", json!({"id": id, "method": open.method, "reason": "resolved"}));
        }
        true
    }

    /// The owner lost the request without a `request.cancel` (its process restarted).
    pub fn forget_server_request(&mut self, id: &str) {
        self.server_requests.remove(id);
    }

    /// The owner withdrew the request (`reason`: `timeout`, `interrupted`): no answer.
    pub fn withdraw_server_request(&mut self, id: &str, reason: &str) {
        if let Some(open) = self.server_requests.remove(id) {
            if self.sessions.contains_key(&open.sid) {
                self.publish(&open.sid, "request.cancel", json!({"id": id, "method": open.method, "reason": reason}));
            }
        }
    }

    /// REST session rows of one profile (or `all`) as the profile routes project them (`_tag_rows`,
    /// `profiles.py:175`; rows carry `id`), newest activity first. A profile in `profile_errors`
    /// contributes none (its read failed, `_read_profile_db`).
    fn rest_rows(&self, wanted: &str, exclude: &[String], min: usize) -> Vec<Value> {
        let mut rows: Vec<Value> = self
            .sessions
            .iter()
            .filter(|(_, x)| (wanted == "all" || x.profile == wanted) && !self.profile_errors.contains_key(&x.profile))
            .filter(|(_, x)| !exclude.contains(&x.source) && x.messages.len() >= min)
            .map(|(id, x)| {
                let mut row = json!({"id": x.rest_tip.as_ref().unwrap_or(id), "title": x.title, "source": x.source, "started_at": 1000.0,
                    "last_active": 2000.0 + x.seq as f64, "message_count": x.messages.len(),
                    "preview": x.messages.last().map(|m| m["content"].clone()), "profile": x.profile,
                    "is_active": false, "archived": x.archived, "pinned": x.pinned, "unread": x.unread});
                if let Some(ended_at) = x.ended_at {
                    row["ended_at"] = json!(ended_at);
                }
                if x.rest_tip.is_some() {
                    row["_lineage_root_id"] = json!(id);
                }
                if let Some(ref chat_id) = x.chat_id { row["chat_id"] = json!(chat_id); }
                if let Some(ref chat_type) = x.chat_type { row["chat_type"] = json!(chat_type); }
                if let Some(ref chat_name) = x.chat_name { row["display_name"] = json!(chat_name); }
                if let Some(ref thread_id) = x.thread_id { row["thread_id"] = json!(thread_id); }
                if let Some(ref thread_name) = x.thread_name {
                    row["origin_json"] = json!({"chat_topic": thread_name}).to_string().into();
                }
                row
            })
            .collect();
        rows.sort_by(|a, b| b["last_active"].as_f64().partial_cmp(&a["last_active"].as_f64()).unwrap().then(a["id"].as_str().cmp(&b["id"].as_str())));
        rows
    }

    /// `projects.project_sessions` (`methods_config.py`; paged: `project_tree_paging.py`
    /// `build_paged_project_sessions`, `slice_project_page`): one project's chats, hydrated in its
    /// repo's lanes (its root folder's, then one per subfolder a chat ran in). They are the
    /// profile's own chats with a message, archived and hidden ones left out
    /// (`methods_projects.py` `_project_tree_inputs`), whatever `session.list` offers: a retired
    /// chat is here. With `limit` or `cursor`, one page newest first by `(last_active, id)` with
    /// `hasMore`, `nextCursor`, the running or pinned chats past page 1 (`shelfSessions`) and running
    /// rows marked `is_active`; without, every chat and none of those keys. Unknown params are
    /// refused with 4000, as `extra="forbid"` refuses them.
    fn project_sessions(&self, p: &Value) -> Reply {
        let mut known = vec!["profile", "project_id", "session_limit"];
        if !self.options.project_sessions_unpaged {
            known.extend(["limit", "cursor", "pinned_ids"]);
        }
        if let Some(extra) = p.as_object().and_then(|o| o.keys().find(|k| !known.contains(&k.as_str()))) {
            return Err((4000, format!("invalid params for projects.project_sessions: {extra}: Extra inputs are not permitted"), Value::Null));
        }
        let project_id = p["project_id"].as_str().unwrap_or_default();
        if project_id.is_empty() {
            return Err((5063, "project_id required".into(), Value::Null));
        }
        let Some(project) = self.projects.iter().find(|proj| proj["id"] == project_id && proj["archived"] != true) else {
            return Ok(json!({"project": null}));
        };
        let profile = p["profile"].as_str().filter(|x| !x.is_empty()).unwrap_or("default");
        let root = project["primary_path"].as_str().unwrap_or_default().to_owned();
        let own = |s: &FakeSession| ["gui", "local", "desktop", "cli", "tui"].contains(&s.source.as_str());
        let mut chats: Vec<(f64, &String, &FakeSession)> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.profile == profile && own(s) && !s.archived && !s.hidden && !s.messages.is_empty())
            .filter(|(_, s)| s.cwd.as_deref().is_some_and(|c| under_root(c, &root)))
            .map(|(id, s)| (2000.0 + s.seq as f64, id, s))
            .collect();
        chats.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(a.1)));
        let paged = !p["limit"].is_null() || !p["cursor"].is_null();
        let mut eligible: Vec<&(f64, &String, &FakeSession)> = chats.iter().collect();
        if let Some(cursor) = p["cursor"].as_str() {
            // `decode_cursor`: the anchor chat's keyset; a page resumes strictly after it.
            let anchor = unhex(cursor)
                .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                .filter(|c| c["p"] == project_id && c["t"].is_number() && c["id"].is_string());
            let Some(anchor) = anchor else {
                return Err((5063, "invalid cursor encoding".into(), Value::Null));
            };
            let (t, id) = (anchor["t"].as_f64().unwrap_or_default(), anchor["id"].as_str().unwrap_or_default());
            eligible.retain(|(ts, sid, _)| ts.total_cmp(&t).then_with(|| sid.as_str().cmp(id)).is_lt());
        }
        let limit = if paged { p["limit"].as_u64().unwrap_or(25).clamp(1, 200) as usize } else { usize::MAX };
        let page: Vec<&(f64, &String, &FakeSession)> = eligible.iter().take(limit).copied().collect();
        let has_more = eligible.len() > page.len();
        let page_ids: HashSet<&str> = page.iter().map(|(_, id, _)| id.as_str()).collect();
        let row = |&(t, id, s): &(f64, &String, &FakeSession)| {
            json!({"id": id, "_lineage_root_id": null, "_lineage_ids": null, "parent_session_id": null, "_reset_from": null,
                "_branched_from": null, "title": s.title, "title_source": null,
                "preview": s.messages.iter().find(|m| m["role"] == "user").map(|m| m["content"].clone()),
                "started_at": 1000.0, "ended_at": s.ended_at, "last_active": t, "source": s.source, "archived": false,
                "pinned": s.pinned, "message_count": s.messages.len(), "tool_call_count": 0, "input_tokens": 0, "output_tokens": 0,
                "actual_cost_usd": null, "estimated_cost_usd": null, "model": s.model, "is_active": paged && s.running,
                "cwd": s.cwd, "git_branch": null, "git_repo_root": root, "project_id": null, "profile": profile})
        };
        let lane_of = |s: &FakeSession| s.cwd.clone().filter(|c| c.trim_end_matches('/') != root.trim_end_matches('/'));
        let mut lanes: Vec<Option<String>> = vec![None];
        for (_, _, s) in &chats {
            let lane = lane_of(s);
            if !lanes.contains(&lane) {
                lanes.push(lane);
            }
        }
        let groups: Vec<Value> = lanes
            .iter()
            .map(|lane| {
                let members: Vec<&(f64, &String, &FakeSession)> = chats.iter().filter(|c| lane_of(c.2) == *lane).collect();
                let mut group = match lane {
                    None => json!({"id": format!("{root}::branch::main"), "label": "main", "path": root, "isMain": true, "isKanban": false, "isGit": true}),
                    Some(path) => json!({"id": format!("{path}::folder"), "label": path.rsplit('/').next().unwrap_or(path), "path": path,
                        "isMain": false, "isKanban": false, "isGit": false}),
                };
                let shown: Vec<Value> = members.iter().filter(|c| !paged || page_ids.contains(c.1.as_str())).map(|c| row(c)).collect();
                group["sessions"] = json!(shown);
                if paged {
                    group["sessionCount"] = json!(members.len());
                }
                group
            })
            .collect();
        let shelf: Vec<Value> = if paged && p["cursor"].is_null() {
            let pinned_ids: Vec<&str> = p["pinned_ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            chats
                .iter()
                .filter(|c| !page_ids.contains(c.1.as_str()) && (c.2.pinned || c.2.running || pinned_ids.contains(&c.1.as_str())))
                .map(row)
                .collect()
        } else {
            Vec::new()
        };
        let mut ids: Vec<String> = if paged { page.iter().map(|c| c.1.clone()).collect() } else { chats.iter().map(|c| c.1.clone()).collect() };
        ids.extend(shelf.iter().filter_map(|r| r["id"].as_str().map(str::to_owned)));
        let label = root.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        let mut node = json!({"id": project_id, "label": project["name"], "path": project["primary_path"], "color": null, "icon": null,
            "isAuto": false, "isNoProject": false, "sessionCount": chats.len(), "lastActive": chats.first().map_or(0.0, |c| c.0),
            "totalTokens": 0, "totalCostUsd": 0.0,
            "repos": [{"id": root, "label": label, "path": root, "groups": groups, "sessionCount": chats.len()}],
            "previewSessions": [], "sessionIds": ids});
        if paged {
            let next = page.last().filter(|_| has_more).map(|&&(t, id, _)| hex(json!({"v": 1, "p": project_id, "t": t, "id": id, "s": "fake"}).to_string().as_bytes()));
            node["hasMore"] = json!(has_more);
            node["nextCursor"] = json!(next);
            node["shelfSessions"] = json!(shelf);
        }
        Ok(json!({"project": node}))
    }

    /// The `errors` a profile route lists for `wanted` (`[{profile, error}]`).
    fn profile_error_rows(&self, wanted: &str) -> Vec<Value> {
        let mut rows: Vec<Value> = self
            .profile_errors
            .iter()
            .filter(|(p, _)| wanted == "all" || *p == wanted)
            .map(|(p, e)| json!({"profile": p, "error": e}))
            .collect();
        rows.sort_by_key(|r| r["profile"].as_str().unwrap_or_default().to_owned());
        rows
    }

    fn open_requests(&self, sid: &str) -> Vec<Value> {
        let mut open: Vec<(&String, &OpenServerRequest)> = self.server_requests.iter().filter(|(_, r)| r.sid == sid && r.replay).collect();
        open.sort_by_key(|(id, _)| (*id).clone());
        open.into_iter().map(|(id, r)| json!({"id": id, "method": r.method, "params": r.params})).collect()
    }

    fn snapshot(&self, sid: &str, omit: bool) -> Value {
        let s = &self.sessions[sid];
        json!({
            "open_requests": self.open_requests(sid),
            "session_id": sid, "stored_session_id": sid,
            "messages": if omit { json!([]) } else { json!(display_rows(&s.messages)) },
            "message_count": s.messages.len(), "running": s.running, "authority_epoch": 1,
            "replay_epoch": s.epoch, "last_sequence": s.seq, "subscription_id": self.subscription_ids.get(sid),
            "revision": s.revision, "execution_generation": s.generation, "pending": s.pending, "prompts": s.prompts,
            "info": {"model": s.model, "provider": "acme", "title": s.title},
        })
    }

    /// The owner's `mutate_session` (`gateway/session_mutations.py`): revision CAS, a generation
    /// fence for the turn-shaping operations, one commit per `request_id` (a retry replays it).
    pub fn mutate(&mut self, sid: &str, p: &Value) -> Option<Reply> {
        if let Some(receipt) = p["request_id"].as_str().and_then(|id| self.receipts.get(id)) {
            return Some(Ok(receipt.clone()));
        }
        let op = p["operation"].as_str().unwrap_or_default().to_owned();
        let payload = p["payload"].clone();
        let s = self.sessions.get_mut(sid)?;
        let fences = json!({"revision": s.revision, "execution_generation": s.generation});
        if p["expected_revision"].as_i64() != Some(s.revision) {
            let mut data = fences.clone();
            data["reason"] = json!("revision_conflict");
            return Some(Err((4001, "revision_conflict".into(), data)));
        }
        let fenced = matches!(op.as_str(), "delete" | "rewind" | "reset" | "branch" | "model" | "compress" | "reasoning" | "workspace");
        if fenced && p["expected_generation"].as_i64() != Some(s.generation) {
            let mut data = fences;
            data["reason"] = json!("stale_generation");
            return Some(Err((4001, "stale_generation".into(), data)));
        }
        let mut receipt = json!({"session_id": sid, "operation": op, "status": "applied"});
        match op.as_str() {
            "model" => {
                let model = payload["model"].as_str().unwrap_or_default().to_owned();
                let token = format!("tok-{model}");
                if self.options.guarded_models.contains(&model) && payload["confirm"].as_str() != Some(&token) {
                    return Some(Ok(json!({"session_id": sid, "operation": op, "status": "confirmation_required", "confirm": token,
                        "confirm_message": format!("{model} is expensive. Switch anyway?"), "revision": s.revision})));
                }
                s.model = model.clone();
                receipt["model"] = json!(model);
            }
            "reasoning" => receipt["effort"] = payload["effort"].clone(),
            "rename" | "sidebar" | "archive" => {
                // `hermes_state_titles.py:144-179`: the UNIQUE title belongs to another session.
                let profile = s.profile.clone();
                if let Some(title) = payload["title"].as_str().filter(|t| !t.is_empty()) {
                    let holder = self.sessions.iter().find(|(id, x)| id.as_str() != sid && x.profile == profile && x.title.as_deref() == Some(title)).map(|(id, _)| id.clone());
                    // A deliberately archived "Bot Chat" is a retired registry entry: its title is
                    // released in the same transaction (`:161-176`, `bot_chat_title_released`).
                    if let Some(retired) = holder.clone().filter(|h| title == "Bot Chat" && self.sessions[h].archived) {
                        self.sessions.get_mut(&retired).unwrap().title = None;
                    } else if let Some(holder) = holder {
                        // `hermes_state_titles.py:179` raises a plain `ValueError`. Through the
                        // canonical owner's `session.mutate rename` it is no `RuntimeStoreError`, so
                        // it escapes `session_controls.py:378-388` and the socket answers
                        // `-32603 internal error` (`tui_gateway/ws.py:494-497`); a legacy sidecar's
                        // `session.title` answers 4022 with the text (`methods_session.py:1236-1237`).
                        let message = format!("Title '{title}' is already in use by session {holder}");
                        return Some(Err(if self.options.legacy_title_errors {
                            (4022, message, Value::Null)
                        } else {
                            (-32603, "internal error".into(), Value::Null)
                        }));
                    }
                }
                let s = self.sessions.get_mut(sid)?;
                if let Some(title) = payload["title"].as_str() {
                    s.title = Some(title.to_owned()).filter(|t| !t.is_empty());
                    receipt["title"] = json!(title);
                }
                if let Some(archived) = payload["archived"].as_bool() {
                    s.archived = archived;
                    receipt["archived"] = json!(archived);
                }
                if let Some(pinned) = payload["pinned"].as_bool() {
                    s.pinned = pinned;
                }
                if let Some(unread) = payload["unread"].as_bool() {
                    s.unread = unread;
                }
            }
            "workspace" => {
                s.cwd = payload["cwd"].as_str().map(str::to_owned);
                receipt["cwd"] = payload["cwd"].clone();
            }
            "compress" => {
                receipt["status"] = json!("compressed");
                receipt["message_count"] = json!(s.messages.len());
                receipt["target_session_id"] = json!(sid);
            }
            "rewind" => {
                let target = payload["target_message_id"].as_i64();
                let Some(at) = s.messages.iter().position(|m| m["row_id"].as_i64() == target) else {
                    return Some(Err(refusal("invalid_params")));
                };
                let removed = s.messages.split_off(at);
                receipt["status"] = json!("rewound");
                receipt["rewound_count"] = json!(removed.iter().filter(|m| m["role"] == "user").count());
                receipt["target_message"] =
                    json!({"id": removed[0]["row_id"], "content": removed[0]["content"], "timestamp": removed[0]["timestamp"]});
            }
            "branch" => {
                let through = payload["through_message_id"].as_i64();
                let copied: Vec<Value> = match through {
                    Some(t) => s.messages.iter().take_while(|m| m["row_id"].as_i64().is_some_and(|r| r <= t)).cloned().collect(),
                    None => s.messages.clone(),
                };
                let profile = s.profile.clone();
                s.revision += 1;
                receipt["revision"] = json!(s.revision);
                self.created += 1;
                let id = format!("branch-{}", self.created);
                let mut child = FakeSession::new(&profile, &format!("ep-{id}"));
                child.title = payload["title"].as_str().map(str::to_owned).or_else(|| Some("Branch".into()));
                receipt["copied_messages"] = json!(copied.len());
                child.messages = copied;
                self.sessions.insert(id.clone(), child);
                receipt["branched_session_id"] = json!(id);
                if let Some(rid) = p["request_id"].as_str() {
                    self.receipts.insert(rid.to_owned(), receipt.clone());
                }
                return Some(Ok(receipt));
            }
            "delete" => {
                self.sessions.remove(sid);
                self.subscribed.remove(sid);
                receipt["deleted_ids"] = json!([sid]);
                if let Some(rid) = p["request_id"].as_str() {
                    self.receipts.insert(rid.to_owned(), receipt.clone());
                }
                return Some(Ok(receipt));
            }
            _ => return Some(Err(refusal("invalid_params"))),
        }
        let s = self.sessions.get_mut(sid)?;
        s.revision += 1;
        receipt["revision"] = json!(s.revision);
        if let Some(rid) = p["request_id"].as_str() {
            self.receipts.insert(rid.to_owned(), receipt.clone());
        }
        Some(Ok(receipt))
    }

    /// `config.get` / `config.set` `show_reasoning` (`gateway/session_busy_controls.py`
    /// `show_reasoning_config`): the live session's flag, never a settings write. Any key besides
    /// `session_id`, `profile`, `key` (and `value` to set it) is refused, `scope` included; the
    /// value is a flag word (`str(value).strip().lower()`), read back as `"1"` / `"0"`.
    fn show_reasoning(&mut self, method: &str, p: &Value) -> Reply {
        let write = method == "config.set";
        let allowed: &[&str] = if write { &["session_id", "profile", "key", "value"] } else { &["session_id", "profile", "key"] };
        let sid = p["session_id"].as_str().unwrap_or_default();
        if sid.is_empty() || p.as_object().is_some_and(|o| o.keys().any(|k| !allowed.contains(&k.as_str()))) {
            return Err(refusal("invalid_params"));
        }
        let word = match &p["value"] {
            Value::String(text) => text.trim().to_lowercase(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        let shown = match word.as_str() {
            "1" | "on" | "true" => Some(true),
            "0" | "off" | "false" => Some(false),
            _ => None,
        };
        if write && shown.is_none() {
            return Err(refusal("invalid_params"));
        }
        let Some(session) = self.sessions.get_mut(sid) else { return Err(refusal("not_found")) };
        if write {
            session.show_reasoning = shown;
        }
        let value = if session.show_reasoning.unwrap_or(true) { "1" } else { "0" };
        let reply = json!({"key": "show_reasoning", "value": value, "scope": "session"});
        let problems = contract().validate_result(method, &reply);
        self.violations.extend(problems.into_iter().map(|e| format!("fake answer: {e}")));
        Ok(reply)
    }

    fn handle(&mut self, method: &str, p: &Value) -> Option<Reply> {
        if self.disabled_rpc_methods.contains(method) {
            return Some(Err((-32601, format!("unknown method: {method}"), json!({"reason": "unknown_method"}))));
        }
        let sid = p["session_id"].as_str().unwrap_or_default().to_owned();
        if let (Some(launch), Some(session)) = (&self.options.launch_profile, self.sessions.get(&sid)) {
            let routed = p["profile"].as_str().filter(|x| !x.is_empty()).unwrap_or(launch);
            if routed != session.profile {
                return Some(Err(refusal("not_found")));
            }
        }
        let attached = self.subscribed.contains(&sid);
        if let Some(refused) = self.options.refuse.get(method).cloned() {
            return Some(Err(refused));
        }
        let earlier = *self.method_calls.get(method).unwrap_or(&0);
        *self.method_calls.entry(method.to_owned()).or_default() += 1;
        if let Some((_, _, refused)) = self.options.refuse_call.clone().filter(|(m, n, _)| m == method && *n == earlier) {
            return Some(Err(refused));
        }
        if let Some((from, refused)) = self.options.refuse_from.get(method).cloned() {
            if earlier >= from {
                return Some(Err(refused));
            }
        }
        if let Some(reply) = self.handle_workspace(method, p, attached) {
            return reply;
        }
        if let Some(reply) = self.handle_bots(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_groups(method, p) {
            return reply;
        }
        if let Some(reply) = self.handle_relay(method, p) {
            return reply;
        }
        if let Some(reply) = self.handle_capabilities(method, p) {
            return Some(reply);
        }
        // Bot Screen (`fake/display.rs`).
        if let Some(reply) = self.handle_display(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_delegation_rpc(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_vault_billing_rpc(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_ops_rpc(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_pet_rpc(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_voice_rpc(method, p) {
            return Some(reply);
        }
        if let Some(reply) = self.handle_i18n_rpc(method, p) {
            return Some(reply);
        }
        Some(match method {
            "gateway.ping" => {
                if !self.options.answer_pings {
                    return None;
                }
                Ok(json!({"ok": true}))
            }
            "ping" => Ok(json!({"pong": true})),
            "client.capabilities" => Ok(json!({"server_requests": ["clarify"], "declines_not_shown": true, "canonical_clarify_batch": self.options.clarify_batch})),
            "session.list" => {
                let profile = p["profile"].as_str().unwrap_or("default");
                // `session_controls.py:580-586`: a title lookup takes no scope.
                if p.get("title").is_some_and(|t| !t.is_null()) && p.get("scope").is_some() {
                    return Some(Err(refusal("invalid_params")));
                }
                if let Some(title) = p["title"].as_str() {
                    // `resolve_titled_session` (`:591-610`): the profile's row with exactly this
                    // title, a deliberately archived one skipped (#139779); hidden ones answer too.
                    let found = self.sessions.iter().find(|(_, s)| s.profile == profile && s.title.as_deref() == Some(title) && !s.archived);
                    let rows: Vec<Value> = found
                        .map(|(id, s)| json!({"session_id": id, "id": id, "resolved_id": id, "title": title, "root_title": title,
                            "source": s.source, "started_at": 1000.0, "message_count": s.messages.len(), "running": s.running}))
                        .into_iter()
                        .collect();
                    return Some(Ok(json!({"sessions": rows, "scope": "stored"})));
                }
                if self.options.list_without_picker && p.get("picker").is_some() {
                    return Some(Err((4000, "invalid params for session.list: picker: Extra inputs are not permitted".into(), Value::Null)));
                }
                // `last_active_at` (and the other picker fields) only with `picker: true`
                // (`CanonicalListParams.picker`, `gateway/session_picker_fields.py`).
                let picker = p["picker"] == true;
                let include_hidden = p["include_hidden"] == true;
                // The stored feed is offered only to a native reader (`session_listing.py:60`).
                let stored = p["scope"] == "stored";
                let readable = !(stored && self.options.not_native_reader);
                let mut rows: Vec<Value> = self
                    .sessions
                    .iter()
                    // The two feeds do not overlap: open sessions are live, closed ones stored.
                    .filter(|(_, s)| readable && s.profile == profile && s.live != stored && !s.retired)
                    // Hidden (and, live, archived) rows only with `include_hidden` (`:619-621`;
                    // stored: `list_sessions_rich(include_hidden=…)`, `session_listing.py:66-67`).
                    .filter(|(_, s)| include_hidden || !(s.hidden || (s.archived && !stored)))
                    .map(|(id, s)| {
                        let mut row = json!({"session_id": id, "id": id, "title": s.title, "source": s.source, "started_at": 1000.0,
                            "message_count": s.messages.len(), "running": s.running});
                        if picker {
                            row["last_active_at"] = json!(2000.0 + s.seq as f64);
                        }
                        row
                    })
                    .collect();
                rows.sort_by_key(|r| r["id"].as_str().unwrap_or_default().to_owned());
                Ok(json!({"sessions": rows, "scope": p["scope"].as_str().unwrap_or("live")}))
            }
            "session.create" => {
                let launch = self.options.launch_profile.clone().unwrap_or_else(|| "default".into());
                let profile = p["profile"].as_str().filter(|x| !x.is_empty()).map(str::to_owned).unwrap_or(launch);
                let title = p["title"].as_str().map(str::to_owned);
                if let (Some(winner), Some(title)) = (self.options.chat_appears_before_create.take(), &title) {
                    let mut theirs = FakeSession::new(&profile, &format!("ep-{winner}"));
                    theirs.title = Some(title.clone());
                    theirs.hidden = true;
                    theirs.push_message("user", "their first message");
                    theirs.push_message("assistant", "hello");
                    self.sessions.insert(winner, theirs);
                }
                // A titled create of a title the profile already holds resumes that session
                // (`session_controls.py:507,547`): the owner never mints a second one.
                if let Some(title) = &title {
                    let held = self.sessions.iter().find(|(_, s)| s.profile == profile && s.title.as_deref() == Some(title.as_str()) && !s.archived);
                    if let Some(id) = held.map(|(id, _)| id.clone()) {
                        self.attach(&id);
                        return Some(Ok(self.snapshot(&id, true)));
                    }
                }
                self.created += 1;
                let id = format!("new-{}", self.created);
                let epoch = format!("ep-{id}");
                let mut session = FakeSession::new(&profile, &epoch);
                session.live = true;
                session.hidden = p["hidden"] == true;
                session.follow_profile_config = p["follow_profile_config"] == true;
                match self.options.title_race.take() {
                    Some(winner) => {
                        let mut theirs = FakeSession::new(&profile, &format!("ep-{winner}"));
                        theirs.title = title.clone();
                        theirs.hidden = true;
                        theirs.push_message("user", "their first message");
                        self.sessions.insert(winner, theirs);
                    }
                    None => session.title = title,
                }
                self.sessions.insert(id.clone(), session);
                self.attach(&id);
                Ok(self.snapshot(&id, true))
            }
            "session.resume" => {
                if !self.sessions.contains_key(&sid) {
                    return Some(Err(refusal("not_found")));
                }
                for (target, kind, payload) in std::mem::take(&mut self.options.publish_on_resume) {
                    self.publish(&target, &kind, payload);
                }
                // A cursor an earlier `session.events.since` left catches the socket up before the
                // reply, unless it is already subscribed (`fanout.contains(transport)`).
                if let Some((epoch, from)) = self.replay_cursors.remove(&sid) {
                    let s = &self.sessions[&sid];
                    if !self.subscribed.contains(&sid) && epoch == s.epoch {
                        let burst: Vec<Value> = s.ring.iter().filter(|e| e["seq"].as_u64().unwrap() > from).cloned().collect();
                        for params in burst {
                            self.send(json!({"jsonrpc": "2.0", "method": "event", "params": params}));
                        }
                    }
                }
                self.attach(&sid);
                let snapshot = self.snapshot(&sid, p["omit_messages"] == true);
                // Asked after `open_requests` was listed, before the reply is written.
                for (id, method, params) in std::mem::take(&mut self.options.ask_on_resume) {
                    self.ask_viewer(&id, &method, params);
                }
                Ok(snapshot)
            }
            "session.transcript" => {
                self.sessions.get(&sid)?;
                // Contract `StoredTranscriptParams`: limit defaults to 100, order to `oldest`.
                let limit = p["limit"].as_u64().unwrap_or(100) as usize;
                let held = p["cursor"].as_str().and_then(|c| c.parse::<usize>().ok());
                // A cursor whose rows changed since (compaction, rewind) does not hold: the answer is
                // the first page again with `reset` (`session_stored_reads.py:20-27`, `_read` `:428-436`).
                // With no cursor `holds` is false too, so a first page also says `reset`.
                let forced = held.is_some() && self.transcript_resets > 0;
                if forced {
                    self.transcript_resets -= 1;
                }
                let offset = if forced { 0 } else { held.unwrap_or(0) };
                let s = self.sessions.get(&sid)?;
                // A page stops at `limit` rows or `PAGE_BYTES` of projected JSON (`:44`, 2 MiB), at
                // least one row.
                let mut rows: Vec<Value> = Vec::new();
                let mut bytes = 0usize;
                for mut m in display_rows(&s.messages).into_iter().skip(offset).take(limit) {
                    m["row_kind"] = json!("message");
                    let size = m.to_string().len();
                    if !rows.is_empty() && bytes + size > self.transcript_page_bytes {
                        break;
                    }
                    bytes += size;
                    rows.push(m);
                }
                // `session_stored_reads.py:488` always returns `next_cursor` for `oldest` order.
                let next = format!("{}", offset + rows.len());
                Ok(json!({"session_id": sid, "rows": rows, "next_cursor": next, "reset": held.is_none() || forced}))
            }
            "session.events.since" => {
                let Some(s) = self.sessions.get(&sid) else { return Some(Err(refusal("not_found"))) };
                let last = p["last_seen"].as_u64().unwrap_or(0);
                let missing = p["replay_epoch"].as_str().is_some_and(|e| e != s.epoch) || last > s.seq;
                let events: Vec<Value> = if missing { Vec::new() } else { s.ring.iter().filter(|e| e["seq"].as_u64().unwrap() > last).cloned().collect() };
                let epoch = s.epoch.clone();
                if !missing {
                    let head = events.iter().filter_map(|e| e["seq"].as_u64()).max().unwrap_or(last);
                    self.replay_cursors.insert(sid.clone(), (epoch, head));
                }
                let s = &self.sessions[&sid];
                Ok(json!({"events": events, "latest_seq": s.seq, "last_sequence": s.seq, "epoch": s.epoch, "replay_epoch": s.epoch,
                    "truncated": missing, "snapshot_required": missing, "count": events.len()}))
            }
            "prompt.submit" => {
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                self.admissions += 1;
                let s = self.sessions.get_mut(&sid)?;
                s.generation += 1;
                s.running = true;
                s.push_message("user", p["text"].as_str().unwrap_or_default());
                Ok(json!({"admission_id": format!("adm-{}", self.admissions), "ref": {"profile_id": "/home/ana/.hermes", "session_id": sid},
                    "sequence": self.admissions, "status": "started", "outcome": null, "authority_epoch": 1, "execution_generation": s.generation}))
            }
            "session.interrupt" | "session.steer" => {
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                let s = self.sessions.get_mut(&sid)?;
                if p["execution_generation"].as_i64() != Some(s.generation) {
                    return Some(Err((4001, "stale_generation".into(), json!({"reason": "stale_generation", "execution_generation": s.generation}))));
                }
                if method == "session.interrupt" {
                    s.running = false;
                    Ok(json!({"session_id": sid, "status": "interrupted"}))
                } else {
                    Ok(json!({"status": "queued", "text": p["text"], "execution_generation": s.generation, "authority_epoch": 1}))
                }
            }
            "approval.respond" | "clarify.respond" => {
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                let prompt_id = p["prompt_id"].as_str().unwrap_or_default().to_owned();
                let s = self.sessions.get_mut(&sid)?;
                let Some(i) = s.prompts.iter().position(|q| q["prompt_id"] == prompt_id) else {
                    return Some(Ok(json!({"status": "already_resolved", "prompt_id": prompt_id})));
                };
                if s.prompts[i]["execution_generation"] != p["execution_generation"] {
                    return Some(Err(refusal("stale_generation")));
                }
                let prompt = s.prompts.remove(i);
                let kind = prompt["kind"].as_str().unwrap_or("approval").to_owned();
                let generation = prompt["execution_generation"].clone();
                self.publish(&sid, &format!("{kind}.settled"), json!({"prompt_id": prompt_id, "execution_generation": generation}));
                Ok(json!({"status": "resolved", "prompt_id": prompt_id}))
            }
            "clarify.lock" => Ok(json!({"status": "ok", "remaining": 1})),
            "session.detach" => {
                let detached = p["subscription_id"].as_str().is_some()
                    && self.subscription_ids.get(&sid).map(String::as_str) == p["subscription_id"].as_str();
                if detached {
                    self.subscribed.remove(&sid);
                    self.subscription_ids.remove(&sid);
                }
                Ok(json!({"session_id": sid, "subscription_id": p["subscription_id"], "detached": detached}))
            }
            "prompt.cancel" | "prompt.replace_queued" | "prompt.steer_queued" => {
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                Ok(json!({"admission_id": p["admission_id"], "ref": {"profile_id": "/home/ana/.hermes", "session_id": sid},
                    "sequence": 1, "status": "terminal", "outcome": "cancelled", "authority_epoch": 1, "execution_generation": null}))
            }
            "session.mutate" => {
                if !self.sessions.contains_key(&sid) && !p["request_id"].as_str().is_some_and(|id| self.receipts.contains_key(id)) {
                    return Some(Err(refusal("not_found")));
                }
                return self.mutate(&sid, p);
            }
            "session.context_breakdown" => {
                if !self.sessions.contains_key(&sid) {
                    return Some(Err(refusal("not_found")));
                }
                Ok(json!({"categories": [
                        {"id": "system", "label": "System prompt", "color": "#7c3aed", "tokens": 1200},
                        {"id": "conversation", "label": "Conversation", "color": "var(--context-usage-conversation)", "tokens": 3400}],
                    "context_max": 200000, "context_percent": 2, "context_used": 4600, "estimated_total": 4600,
                    "context_estimated": true, "context_source": "estimate", "model": "base-model",
                    "context_files": [{"label": "AGENTS.md", "path": "/w/AGENTS.md", "chars": 800, "est_tokens": 200, "loaded": true, "status": "loaded"}]}))
            }
            "usage.bars" => Ok(json!({"ok": true, "available": true, "plan_name": "Plus", "renews_display": "Dec 1",
                "plan_bar": {"kind": "plan", "remaining_display": "$12.00", "total_display": "$20.00", "spent_display": "$8.00", "pct_used": 40, "fill_fraction": 0.4},
                "topup_bar": null})),
            "projects.tree" => {
                // Archived projects leave the tree (`project_tree.py`: `active_projects`).
                let mut nodes: Vec<Value> = self
                    .projects
                    .iter()
                    .filter(|proj| proj["archived"] != true)
                    .map(|proj| {
                        let root = proj["primary_path"].as_str().unwrap_or_default().to_owned();
                        let ids: Vec<String> = self
                            .sessions
                            .iter()
                            .filter(|(_, s)| s.cwd.as_deref().is_some_and(|c| under_root(c, &root)))
                            .map(|(id, _)| id.clone())
                            .collect();
                        json!({"id": proj["id"], "label": proj["name"], "path": proj["primary_path"], "isAuto": false, "isNoProject": false,
                            "sessionCount": ids.len(), "sessionIds": ids, "repos": [], "previewSessions": []})
                    })
                    .collect();
                let homeless: Vec<String> = self.sessions.iter().filter(|(_, s)| s.cwd.is_none()).map(|(id, _)| id.clone()).collect();
                nodes.push(json!({"id": "__home__", "label": "Home", "isNoProject": true, "sessionCount": homeless.len(), "sessionIds": homeless}));
                Ok(json!({"projects": nodes, "active_id": self.active_project}))
            }
            "projects.project_sessions" => {
                let reply = self.project_sessions(p);
                if let Ok(result) = &reply {
                    let problems = contract().validate_result(method, result);
                    self.violations.extend(problems.into_iter().map(|e| format!("fake answer: {e}")));
                }
                reply
            }
            "projects.discover_repos" => Ok(json!({
                "repos": [
                    {"root": "/w/api", "label": "api", "sessions": 3, "last_active": 1700000000.0},
                    {"root": "/w/site", "label": "site", "sessions": 0, "last_active": 0.0},
                    {"root": "", "label": "broken"}],
                "discovery_policy": {"enabled": p["scan"] == true, "roots": ["/w"], "exclude_paths": []}})),
            "projects.create" => {
                let id = format!("proj-{}", self.projects.len() + 1);
                let folders: Vec<Value> = p["folders"].as_array().cloned().unwrap_or_default().into_iter().map(|f| json!({"path": f})).collect();
                let project = json!({"id": id, "slug": id, "name": p["name"], "primary_path": p["primary_path"], "archived": false,
                    "created_at": 1, "folders": folders});
                self.projects.push(project.clone());
                if p["use"] == true {
                    self.active_project = Some(id);
                }
                Ok(json!({"project": project}))
            }
            "projects.update" | "projects.add_folder" => {
                let Some(project) = self.projects.iter_mut().find(|proj| proj["id"] == p["id"]) else {
                    return Some(Err((5062, "project not found".into(), json!({}))));
                };
                if let Some(name) = p["name"].as_str() {
                    project["name"] = json!(name);
                }
                if let Some(path) = p["path"].as_str() {
                    project["folders"].as_array_mut().unwrap().push(json!({"path": path, "is_primary": p["is_primary"]}));
                    if p["is_primary"] == true {
                        project["primary_path"] = json!(path);
                    }
                }
                Ok(json!({"project": project.clone()}))
            }
            "projects.list" => Ok(json!({"projects": self.projects, "active_id": self.active_project})),
            // `projects_db.remove_folder` / `set_primary`: a removed primary repoints to the oldest
            // remaining folder (or none); an unknown folder leaves the primary as it was.
            "projects.remove_folder" | "projects.set_primary" => {
                let Some(project) = self.projects.iter_mut().find(|proj| proj["id"] == p["id"]) else {
                    return Some(Err((5062, "no such project".into(), json!({}))));
                };
                let path = p["path"].clone();
                let folders = project["folders"].as_array_mut().unwrap();
                if method == "projects.remove_folder" {
                    folders.retain(|f| f["path"] != path);
                    if project["primary_path"] == path {
                        project["primary_path"] = project["folders"].get(0).map(|f| f["path"].clone()).unwrap_or(Value::Null);
                    }
                } else if folders.iter().any(|f| f["path"] == path) {
                    project["primary_path"] = path;
                }
                Ok(json!({"project": project.clone()}))
            }
            "projects.archive" => {
                let Some(project) = self.projects.iter_mut().find(|proj| proj["id"] == p["id"]) else {
                    return Some(Err((5062, "no such project".into(), json!({}))));
                };
                project["archived"] = json!(p["restore"] != true);
                Ok(json!({"projects": self.projects, "active_id": self.active_project}))
            }
            "projects.delete" => {
                self.projects.retain(|proj| proj["id"] != p["id"]);
                if self.active_project.as_deref() == p["id"].as_str() {
                    self.active_project = None;
                }
                Ok(json!({"projects": self.projects, "active_id": self.active_project}))
            }
            "projects.set_active" => {
                self.active_project = p["id"].as_str().map(str::to_owned);
                Ok(json!({"active_id": self.active_project}))
            }
            "config.get" | "config.set" if p["key"] == "show_reasoning" => self.show_reasoning(method, p),
            "config.set" => Ok(json!({"ok": true, "key": p["key"], "value": p["value"]})),
            "model.options" => Ok(json!({"model": "base-model", "provider": "acme", "providers": [
                {"slug": "acme", "name": "Acme", "models": ["base-model", "big"], "is_current": true, "authenticated": true}]})),
            "commands.catalog" => Ok(json!({"pairs": [["/help", "Show help"]], "categories": [{"name": "Session", "pairs": [["/model", "Switch model"], ["/compress", "Compress context"]]}]})),
            "complete.slash" => Ok(json!({"items": [{"text": "/model", "display": "/model", "meta": "Switch model"}], "replace_from": 0})),
            "complete.path" => Ok(json!({"items": [{"text": "src/", "kind": "dir"}]})),
            "slash.exec" => Ok(json!({"type": "exec", "output": "done"})),
            // `gateway/session_tui_side.py` `_admit`: blank text `invalid_params`, an unknown session
            // `not_found`, a socket not subscribed to it `permission_denied`; then `{task_id}` at once.
            "prompt.btw" | "prompt.background" => {
                if !p["text"].as_str().is_some_and(|t| !t.trim().is_empty()) {
                    return Some(Err(refusal("invalid_params")));
                }
                if !self.sessions.contains_key(&sid) {
                    return Some(Err(refusal("not_found")));
                }
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                self.admissions += 1;
                let prefix = if method == "prompt.btw" { "btw" } else { "bg" };
                Ok(json!({"task_id": format!("{prefix}_{:06x}", self.admissions)}))
            }
            "image.attach_bytes" => {
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                Ok(json!({"attached": true, "path": "/home/ana/.hermes/cache/images/a.png", "mime": "image/png", "name": p["filename"]}))
            }
            // `gateway/session_ancillary.py` `attach_file`: an unsubscribed socket is refused.
            "file.attach" => {
                if !attached {
                    return Some(Err(refusal("permission_denied")));
                }
                let name = p["name"].as_str().unwrap_or_default();
                Ok(json!({"attached": true, "name": name, "path": format!("/home/ana/work/{name}"),
                          "ref_path": name, "ref_text": format!("@file:{name}"), "uploaded": true}))
            }
            _ => Err((-32601, format!("unknown method: {method}"), json!({"reason": "unknown_method"}))),
        })
    }
}

pub struct FakeGateway {
    pub port: u16,
    pub state: Arc<Mutex<FakeState>>,
}

impl FakeGateway {
    pub async fn start(options: FakeOptions) -> Self {
        Self::start_at("127.0.0.1:0", options).await
    }

    /// `start` on a chosen address (`tools/fake-gateway` serves a fixed port).
    pub async fn start_at(addr: &str, options: FakeOptions) -> Self {
        let listener = TcpListener::bind(addr).await.unwrap_or_else(|e| panic!("cannot listen on {addr}: {e}"));
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(FakeState { options, transcript_page_bytes: 2 * 1024 * 1024, ..FakeState::default() }));
        let accept_state = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else { return };
                let state = accept_state.clone();
                tokio::spawn(async move { serve(tcp, state).await });
            }
        });
        Self { port, state }
    }

    pub fn endpoint(&self) -> String {
        format!("ws://127.0.0.1:{}/api/ws", self.port)
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    pub fn add_session(&self, sid: &str, profile: &str) {
        self.with(|s| {
            let epoch = format!("ep-{sid}");
            s.sessions.insert(sid.into(), FakeSession::new(profile, &epoch));
        });
    }

    pub fn publish(&self, sid: &str, kind: &str, payload: Value) -> u64 {
        self.with(|s| s.publish(sid, kind, payload))
    }

    /// Raise a canonical approval prompt at the session's current generation.
    pub fn raise_approval(&self, sid: &str, prompt_id: &str, command: &str) {
        self.with(|s| s.raise_approval(sid, prompt_id, command));
    }

    pub fn raise_clarify(&self, sid: &str, prompt_id: &str, question: &str, choices: &[&str]) {
        self.with(|s| {
            let generation = s.sessions[sid].generation;
            let prompt = json!({"kind": "clarify", "prompt_id": prompt_id, "execution_generation": generation,
                "question": question, "choices": choices, "multi_select": false});
            s.sessions.get_mut(sid).unwrap().prompts.push(prompt.clone());
            s.publish(sid, "clarify.request", prompt);
        });
    }

    /// A session-less broadcast (the change watcher's `cron.changed`, `platforms.changed`, …:
    /// `tui_gateway/change_watcher.py:468-475`).
    /// A session-less broadcast, framed as the server frames every one: `_event_frame(event, "",
    /// payload)` writes `"session_id": ""` (`tui_gateway/server.py:587-590,643`).
    pub fn broadcast(&self, kind: &str, payload: Value) {
        self.with(|s| s.send(json!({"jsonrpc": "2.0", "method": "event", "params": {"type": kind, "session_id": "", "payload": payload}})));
    }

    /// Raise a server→client request on the session `params.session_id` names.
    pub fn send_server_request(&self, id: &str, method: &str, params: Value) {
        self.with(|s| s.ask_viewer(id, method, params));
    }

    pub fn attach_other_viewer(&self, sid: &str) {
        self.with(|s| s.attach_other_viewer(sid));
    }

    /// Another viewer attached to the session (a desktop) answers `result`, or an error when `None`.
    /// `false` when the request was already settled.
    pub fn other_viewer_answers(&self, id: &str, result: Option<Value>) -> bool {
        let frame = match result {
            Some(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            None => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no handler"}}),
        };
        self.with(|s| s.settle_server_request(id, "other", &frame))
    }

    /// Who settled server request `id`, and with what result (`None` = an error frame).
    pub fn settled(&self, id: &str) -> Option<(String, Option<Value>)> {
        self.with(|s| s.settled_requests.get(id).cloned())
    }

    /// The owner's own withdrawal (deadline, interrupt).
    pub fn withdraw_server_request(&self, id: &str, reason: &str) {
        self.with(|s| s.withdraw_server_request(id, reason));
    }

    /// Drop the current socket from the server side (a network blip).
    pub fn drop_connection(&self) {
        self.with(FakeState::drop_connection);
    }

    pub fn connections(&self) -> u64 {
        self.with(|s| s.connections)
    }

    pub fn is_subscribed(&self, sid: &str) -> bool {
        self.with(|s| s.subscribed.contains(sid))
    }

    /// Params of every request named `method`, in arrival order.
    pub fn requests(&self, method: &str) -> Vec<Value> {
        self.with(|s| s.frames.iter().filter(|(_, f)| f["method"] == method).map(|(_, f)| f["params"].clone()).collect())
    }

    /// Methods of every request, in arrival order (heartbeats excluded).
    pub fn methods(&self) -> Vec<String> {
        self.with(|s| {
            s.frames
                .iter()
                .filter_map(|(_, f)| f["method"].as_str().map(str::to_owned))
                .filter(|m| m != "gateway.ping")
                .collect()
        })
    }

    pub fn responses(&self) -> Vec<Value> {
        self.with(|s| s.frames.iter().filter(|(_, f)| f.get("method").is_none()).map(|(_, f)| f.clone()).collect())
    }

    pub async fn wait_for_request(&self, method: &str, count: usize) -> Vec<Value> {
        eventually(|| {
            let r = self.requests(method);
            (r.len() >= count).then_some(r)
        })
        .await
        .unwrap_or_else(|| panic!("gateway never saw {count}× {method}; saw {:?}", self.methods()))
    }

    /// Five seconds pass: the batched sidebar route's cached answers expire.
    pub fn expire_sidebar_cache(&self) {
        self.with(|s| s.sidebar_cache.clear());
    }

    pub fn assert_contract(&self) {
        let violations = self.with(|s| s.violations.clone());
        assert!(violations.is_empty(), "outbound frames violate the contract:\n{}", violations.join("\n"));
    }
}

/// Poll `f` until it yields (5 s budget).
pub async fn eventually<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
    for _ in 0..1000 {
        if let Some(v) = f() {
            return Some(v);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    None
}

async fn is_websocket_upgrade(tcp: &TcpStream) -> bool {
    let mut buf = vec![0u8; 8192];
    for _ in 0..400 {
        let n = tcp.peek(&mut buf).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
        if n == 0 || head.contains("\r\n\r\n") {
            return head.contains("upgrade: websocket");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

async fn serve_http(mut tcp: TcpStream, state: Arc<Mutex<FakeState>>) {
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&head).contains("\r\n\r\n") {
        match tcp.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let (head_text, mut rest) = match text.split_once("\r\n\r\n") {
        Some((h, r)) => (h.to_owned(), r.as_bytes().to_vec()),
        None => (text.clone(), Vec::new()),
    };
    let mut lines = head_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default().to_owned();
    let headers: HashMap<String, String> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned())))
        .collect();
    let length: usize = headers.get("content-length").and_then(|l| l.parse().ok()).unwrap_or(0);
    while rest.len() < length {
        match tcp.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => rest.extend_from_slice(&buf[..n]),
        }
    }
    let body_json: Value = serde_json::from_slice(&rest).unwrap_or(Value::Null);
    let verb = request_line.split_whitespace().next().unwrap_or("GET").to_owned();
    let path = request_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let (auth_delay, stripped_path) = {
        let s = state.lock().unwrap();
        let delay = s.auth.as_ref().filter(|_| path.ends_with("/auth/native/refresh")).map(|a| a.refresh_delay_ms).unwrap_or(0);
        let stripped = match s.auth.as_ref().map(|a| a.base_prefix.as_str()).filter(|p| !p.is_empty()) {
            Some(prefix) => path.strip_prefix(prefix).filter(|r| r.is_empty() || r.starts_with('/') || r.starts_with('?')).map(str::to_owned),
            None => Some(path.clone()),
        };
        (delay, stripped)
    };
    if auth_delay > 0 {
        tokio::time::sleep(Duration::from_millis(auth_delay)).await;
    }
    let Some(effective_path) = stripped_path else {
        let body = json!({"detail": "Not found"}).to_string();
        let reply = format!("HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = tcp.write_all(reply.as_bytes()).await;
        let _ = tcp.shutdown().await;
        return;
    };
    let url = url::Url::parse(&format!("http://x{effective_path}")).unwrap();
    let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let segments: Vec<String> = url.path_segments().map(|s| s.map(|x| url::form_urlencoded::parse(x.as_bytes()).next().map(|(k, _)| k.into_owned()).unwrap_or_default()).collect()).unwrap_or_default();
    let json_reply = |status: &'static str, v: Value| (status, "application/json", v.to_string());
    let refused = |reason: &str| -> (&'static str, &'static str, String) {
        let status = match reason {
            "not_found" => "404 Not Found",
            "invalid_params" => "400 Bad Request",
            _ => "409 Conflict",
        };
        (status, "application/json", json!({"detail": reason}).to_string())
    };
    let (status, content_type, body, extra_headers, lose) = {
        let mut s = state.lock().unwrap();
        s.http.push((request_line.clone(), headers.clone()));
        s.http_bodies.push((request_line.clone(), body_json.clone()));
        if let Some(auth_reply) = s.auth.as_mut().and_then(|a| match a.handle_http(&verb, url.path(), &query, &headers, &body_json) {
            auth::AuthHttpOutcome::Authorized => None,
            auth::AuthHttpOutcome::Handled(r) => Some(r),
        }) {
            (auth_reply.status, auth_reply.content_type, auth_reply.body, auth_reply.extra_headers, false)
        } else {
        let is_session = segments.len() >= 3 && segments[0] == "api" && segments[1] == "sessions";
        let sid = segments.get(2).cloned().unwrap_or_default();
        let mut lose = false;
        let reply = if is_session && segments.len() == 3 && sid == "search" {
            let q = query.get("q").cloned().unwrap_or_default().to_lowercase();
            let mut hits: Vec<Value> = s
                .sessions
                .iter()
                .filter_map(|(id, x)| {
                    let title = x.title.clone().unwrap_or_default();
                    let hit = x.messages.iter().find(|m| m["content"].as_str().unwrap_or_default().to_lowercase().contains(&q));
                    (title.to_lowercase().contains(&q) || hit.is_some()).then(|| {
                        json!({"session_id": id, "id": id, "title": x.title, "snippet": hit.map(|m| m["content"].clone()).unwrap_or(json!(title)),
                            "role": hit.map(|m| m["role"].clone()), "profile": x.profile, "message_count": x.messages.len(),
                            "last_active": 2000.0, "session_started": 1000.0, "archived": x.archived})
                    })
                })
                .collect();
            hits.sort_by_key(|h| h["session_id"].as_str().unwrap_or_default().to_owned());
            json_reply("200 OK", json!({"results": hits}))
        } else if is_session && segments.len() == 4 && segments[3] == "mutation-snapshot" {
            let row = s.sessions.get(&sid);
            json_reply("200 OK", json!({"session_id": sid, "exists": row.is_some(), "runtime_revision": row.map(|r| r.revision).unwrap_or(0),
                "runtime_generation": row.map(|r| r.generation)}))
        } else if is_session && segments.len() == 3 && (verb == "PATCH" || verb == "DELETE") {
            let identity = if verb == "PATCH" { body_json.clone() } else {
                json!({"request_id": query.get("request_id"), "expected_revision": query.get("expected_revision").and_then(|r| r.parse::<i64>().ok()),
                    "expected_generation": query.get("expected_generation").and_then(|r| r.parse::<i64>().ok())})
            };
            if identity["request_id"].is_null() || identity["expected_revision"].is_null() {
                refused("mutation_identity_required")
            } else if !s.sessions.contains_key(&sid) && !identity["request_id"].as_str().is_some_and(|id| s.receipts.contains_key(id)) {
                if verb == "DELETE" { json_reply("200 OK", json!({"ok": true, "already_absent": true})) } else { refused("not_found") }
            } else {
                let mut payload = serde_json::Map::new();
                for key in ["title", "archived", "hidden", "pinned", "unread"] {
                    if let Some(v) = body_json.get(key).filter(|v| !v.is_null()) {
                        payload.insert(key.into(), v.clone());
                    }
                }
                let op = if verb == "DELETE" { "delete" } else { "sidebar" };
                let mut p = json!({"request_id": identity["request_id"], "expected_revision": identity["expected_revision"],
                    "operation": op, "payload": Value::Object(payload)});
                if !identity["expected_generation"].is_null() {
                    p["expected_generation"] = identity["expected_generation"].clone();
                }
                match s.mutate(&sid, &p) {
                    Some(Ok(mut receipt)) => {
                        receipt["ok"] = json!(true);
                        lose = std::mem::take(&mut s.options.lose_next_rest_reply);
                        json_reply("200 OK", receipt)
                    }
                    Some(Err((_, reason, _))) => refused(&reason),
                    None => refused("not_found"),
                }
            }
        } else if path.starts_with("/api/sessions/") && path.contains("/messages")
            && !s.sessions.contains_key(path.trim_start_matches("/api/sessions/").split('/').next().unwrap_or_default())
        {
            // `sessions.py:753-776`: an unknown session is a 404.
            json_reply("404 Not Found", json!({"detail": "Session not found"}))
        } else if path.starts_with("/api/sessions/") && path.contains("/messages") {
            let sid = path.trim_start_matches("/api/sessions/").split('/').next().unwrap_or_default().to_owned();
            let query: HashMap<String, String> = url::Url::parse(&format!("http://x{path}"))
                .map(|u| u.query_pairs().into_owned().collect())
                .unwrap_or_default();
            let all = s.sessions.get(&sid).map(|x| x.messages.clone()).unwrap_or_default();
            // A page is at most 500 rows (`sessions.py:763`).
            let limit: usize = query.get("limit").and_then(|l| l.parse().ok()).unwrap_or(500).min(500);
            let offset: usize = query.get("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
            // As `hermes_state_messages.get_messages`: `latest` pages back from the newest,
            // chronological inside the page; otherwise from the oldest.
            let page: Vec<Value> = if query.get("order").map(String::as_str) == Some("latest") {
                let mut rows: Vec<Value> = all.iter().rev().skip(offset).take(limit).cloned().collect();
                rows.reverse();
                rows
            } else {
                all.iter().skip(offset).take(limit).cloned().collect()
            };
            // `inline_images` defaults to true (`sessions.py:750`): a row's stored image (the fake's
            // `_inline_image`) is then rendered into its content as a `data:` URL.
            let inline = query.get("inline_images").map(String::as_str) != Some("false");
            let page: Vec<Value> = page
                .into_iter()
                .map(|mut m| {
                    if let Some(image) = m.as_object_mut().and_then(|o| o.remove("_inline_image")) {
                        if inline {
                            let text = m["content"].as_str().unwrap_or_default().to_owned();
                            m["content"] = json!(format!("{text}\n![image]({})", image.as_str().unwrap_or_default()));
                        }
                    }
                    m
                })
                .collect();
            let order = query.get("order").cloned().unwrap_or_else(|| "oldest".into());
            ("200 OK", "application/json", json!({"session_id": sid, "messages": page,
                "pagination": {"limit": limit, "offset": offset, "order": order, "returned": page.len()}}).to_string())
        } else if let Some(reply) = s.rest_settings(&verb, url.path(), &query, &body_json) {
            reply
        } else if let Some(reply) = s.rest_ops(&verb, url.path(), &query, &body_json) {
            reply
        } else if let Some(reply) = s.rest_starmap(&verb, url.path(), &query, &body_json) {
            reply
        } else if let Some(reply) = s.rest_voice(&verb, url.path(), &query, &body_json) {
            reply
        } else if verb == "GET" && url.path() == "/api/cron/jobs" {
            json_reply("200 OK", if s.cron_jobs.is_null() { json!([]) } else { s.cron_jobs.clone() })
        } else if url.path().starts_with("/api/cron/jobs/") && (verb == "DELETE" || (verb == "POST"
            && ["/pause", "/resume", "/trigger"].iter().any(|a| url.path().ends_with(a)))) {
            // `hermes_cli/web_routers/cron.py`: pause / resume / trigger answer the job; delete `{"ok": true}`.
            let rest = url.path().trim_start_matches("/api/cron/jobs/");
            let (job, action) = rest.split_once('/').unwrap_or((rest, ""));
            let jobs = s.cron_jobs.as_array_mut();
            let at = jobs.as_ref().and_then(|list| list.iter().position(|j| j["id"] == job));
            match (jobs, at) {
                (Some(list), Some(i)) if verb == "DELETE" => {
                    list.remove(i);
                    json_reply("200 OK", json!({"ok": true}))
                }
                (Some(list), Some(i)) => {
                    match action {
                        "pause" => {
                            list[i]["state"] = json!("paused");
                            list[i]["enabled"] = json!(false);
                        }
                        "resume" => {
                            list[i]["state"] = json!("scheduled");
                            list[i]["enabled"] = json!(true);
                        }
                        _ => list[i]["last_run_at"] = json!("2026-11-12T01:00:00+00:00"),
                    }
                    json_reply("200 OK", list[i].clone())
                }
                _ => json_reply("404 Not Found", json!({"detail": "Job not found"})),
            }
        } else if verb == "GET" && url.path().starts_with("/api/cron/jobs/") && url.path().ends_with("/runs") {
            let job = url.path().trim_start_matches("/api/cron/jobs/").trim_end_matches("/runs").to_owned();
            let limit: usize = query.get("limit").and_then(|l| l.parse().ok()).unwrap_or(20);
            let runs: Vec<Value> = s.cron_runs.get(&job).and_then(Value::as_array).map(|r| r.iter().take(limit).cloned().collect()).unwrap_or_default();
            json_reply("200 OK", json!({"runs": runs, "limit": limit}))
        } else if verb == "GET" && url.path() == "/api/profiles/sessions" {
            // `hermes_cli/web_routers/profiles.py:385` `get_profiles_sessions`: one profile (or all),
            // `exclude_sources`, `min_messages`, `archived` (`exclude` / `only` / `include`), newest
            // activity first, each row tagged with its profile (`_tag_rows`, `:175`). Rows carry
            // `id`, not `session_id`. The window is `offset..offset+limit` plus every pinned row past
            // it (`_pinned_window`, `:189-195`); `archived=only` then back-fills the pinned rows that
            // are not archived (`:438-443`), and `total` counts only the filter's own rows.
            let wanted = query.get("profile").cloned().unwrap_or_else(|| "all".into());
            let exclude: Vec<String> = query.get("exclude_sources").map(|e| e.split(',').map(|x| x.trim().to_owned()).collect()).unwrap_or_default();
            let min: usize = query.get("min_messages").and_then(|m| m.parse().ok()).unwrap_or(0);
            let limit: usize = query.get("limit").and_then(|l| l.parse().ok()).unwrap_or(20);
            let offset: usize = query.get("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
            let archived_mode = query.get("archived").cloned().unwrap_or_else(|| "exclude".into());
            let rows = s.rest_rows(&wanted, &exclude, min);
            let pinned_window = |list: Vec<Value>| -> Vec<Value> {
                let mut window: Vec<Value> = list.iter().skip(offset).take(limit).cloned().collect();
                window.extend(list.iter().skip(offset + limit).filter(|r| r["pinned"] == true).cloned());
                window
            };
            let (window, total) = match archived_mode.as_str() {
                "only" => {
                    let archived: Vec<Value> = rows.iter().filter(|r| r["archived"] == true).cloned().collect();
                    let total = archived.len();
                    let mut window = pinned_window(archived);
                    window.extend(rows.iter().filter(|r| r["pinned"] == true && r["archived"] != true).cloned());
                    (window, total)
                }
                "include" => {
                    let total = rows.len();
                    (pinned_window(rows), total)
                }
                _ => {
                    let live: Vec<Value> = rows.into_iter().filter(|r| r["archived"] != true).collect();
                    let total = live.len();
                    (pinned_window(live), total)
                }
            };
            json_reply("200 OK", json!({"sessions": window, "total": total, "limit": limit, "offset": offset,
                "errors": s.profile_error_rows(&wanted), "storage": {}}))
        } else if verb == "GET" && url.path() == "/api/profiles/sessions/sidebar" && !s.options.no_sidebar_route {
            // `profiles.py:453-582`: recents and messaging (and cron) slices of the one
            // `recents_profile`, each `min_messages=1`, archived out, recency order, capped at 500,
            // pinned rows back-filled past the cap. Answers are cached for 5 s by query
            // (`_sidebar_singleflight_cache`, `:317-376`), except one carrying `errors` (a failed
            // scan must not hide a recovered store, `:361-364`).
            // The cache keys on the handler's bound arguments, defaults applied
            // (`signature.bind(...).apply_defaults()`, `:347-349`), not on the raw query.
            let arg = |key: &str| query.get(key).cloned();
            let int_arg = |key: &str, default: i64| query.get(key).and_then(|l| l.trim().parse::<i64>().ok()).unwrap_or(default);
            let key = json!([arg("recents_profile").unwrap_or_else(|| "all".into()), int_arg("recents_limit", 20), arg("recents_exclude"),
                int_arg("cron_limit", 50), int_arg("messaging_limit", 100), arg("messaging_exclude")]).to_string();
            let ttl = std::time::Duration::from_millis(s.options.sidebar_cache_ttl_ms);
            let cached = s.sidebar_cache.get(&key).filter(|(at, _)| at.elapsed() < ttl).map(|(_, body)| body.clone());
            if let Some(body) = cached {
                ("200 OK", "application/json", body)
            } else {
                let wanted = query.get("recents_profile").cloned().unwrap_or_else(|| "all".into());
                let list = |key: &str| query.get(key).map(|e| e.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
                let cap = |key: &str, default: i64| int_arg(key, default).clamp(1, 500) as usize;
                let errors = s.profile_error_rows(&wanted);
                // `_corrupt_profile_stores` over the scanned profiles, and the scan failures Retry
                // can re-attempt (a latched corrupt store has its own notice, `:291-294`).
                let scanned: Vec<String> = s.profiles_mut().iter().map(|x| x.name.clone()).filter(|n| wanted == "all" || *n == wanted).collect();
                let storage: serde_json::Map<String, Value> =
                    scanned.iter().filter(|n| s.corrupt_profiles.contains(*n)).map(|n| (n.clone(), json!("corrupt"))).collect();
                let retryable: Vec<Value> = errors.iter().filter(|e| !storage.contains_key(e["profile"].as_str().unwrap_or_default())).cloned().collect();
                // `cap` rows plus the pinned ones past it (`_pinned_window` / `include_pinned`).
                let pinned_cap = |rows: &[Value], cap: usize| -> Vec<Value> {
                    let mut win: Vec<Value> = rows.iter().take(cap).cloned().collect();
                    win.extend(rows.iter().skip(cap).filter(|r| r["pinned"] == true).cloned());
                    win
                };
                // Each profile's own slice (`_slice`, capped per profile), merged in recency order:
                // `rows[key]`, which `total` counts and the response window cuts (`:507-541,569-572`).
                let slice = |exclude: Vec<String>, source: Option<&str>, cap: usize| -> Vec<Value> {
                    let rows: Vec<Value> = s.rest_rows(&wanted, &exclude, 1).into_iter()
                        .filter(|r| r["archived"] != true && source.map_or(true, |src| r["source"] == src)).collect();
                    let mut names: Vec<String> = rows.iter().filter_map(|r| r["profile"].as_str().map(str::to_owned)).collect();
                    names.sort();
                    names.dedup();
                    let mut merged: Vec<Value> = names.iter()
                        .flat_map(|n| pinned_cap(&rows.iter().filter(|r| r["profile"] == n.as_str()).cloned().collect::<Vec<_>>(), cap))
                        .collect();
                    merged.sort_by(|a, b| b["last_active"].as_f64().partial_cmp(&a["last_active"].as_f64()).unwrap().then(a["id"].as_str().cmp(&b["id"].as_str())));
                    merged
                };
                let (recents_cap, cron_cap, messaging_cap) = (cap("recents_limit", 20), cap("cron_limit", 50), cap("messaging_limit", 100));
                let recents_rows = slice(list("recents_exclude"), None, recents_cap);
                let cron_rows = slice(Vec::new(), Some("cron"), cron_cap);
                let messaging_rows = slice(list("messaging_exclude"), None, messaging_cap);
                // `contributed`: a profile whose own slices had rows, before any windowing (`:525-526`).
                let contributed = |name: &str| [&recents_rows, &cron_rows, &messaging_rows].iter().any(|rows| rows.iter().any(|r| r["profile"] == name));
                let recents = pinned_cap(&recents_rows, recents_cap);
                let cron = pinned_cap(&cron_rows, cron_cap);
                let messaging = pinned_cap(&messaging_rows, messaging_cap);
                let failed_names: Vec<String> = retryable.iter().filter_map(|e| e["profile"].as_str().map(str::to_owned)).collect();
                let scoped_failed = wanted != "all" && failed_names.contains(&wanted) && !contributed(&wanted);
                let live: Vec<&String> = scanned.iter().filter(|n| !storage.contains_key(*n)).collect();
                let all_failed = wanted == "all" && !live.is_empty() && !live.iter().any(|n| contributed(n)) && live.iter().all(|n| failed_names.contains(*n));
                let body = if scoped_failed || all_failed {
                    // `_failed_load_slice`: no `sessions` key; an empty list would read as data loss.
                    // Recents add `profiles_truncated` / `profiles_usage`, messaging `total: 0` (`:562-565`).
                    let failed = json!({"failed": true, "retry": true, "errors": retryable});
                    let mut recents = failed.clone();
                    recents["profiles_truncated"] = json!({});
                    recents["profiles_usage"] = json!({});
                    let mut messaging = failed.clone();
                    messaging["total"] = json!(0);
                    json!({"recents": recents, "cron": failed, "messaging": messaging, "errors": errors, "storage": storage})
                } else {
                    let total = messaging_rows.len();
                    let mut body = json!({"recents": {"sessions": recents, "profiles_truncated": {}, "profiles_usage": {}},
                        "cron": {"sessions": cron}, "messaging": {"sessions": messaging, "total": total}, "errors": errors, "storage": storage});
                    // `_profiles_failed` (`:568-581`): a sibling's rows do not make a failed profile's
                    // absence a successful empty slice.
                    let failed: serde_json::Map<String, Value> = retryable.iter().filter_map(|e| {
                        Some((e["profile"].as_str()?.to_owned(), json!({"failed": true, "retry": true, "error": e["error"]})))
                    }).collect();
                    if !failed.is_empty() {
                        body["profiles_failed"] = Value::Object(failed.clone());
                        for slice in ["recents", "cron", "messaging"] {
                            body[slice]["profiles_failed"] = Value::Object(failed.clone());
                            body[slice]["errors"] = json!(retryable);
                        }
                    }
                    body
                };
                let text = body.to_string();
                if errors.is_empty() && ttl > std::time::Duration::ZERO {
                    s.sidebar_cache.insert(key, (std::time::Instant::now(), text.clone()));
                }
                ("200 OK", "application/json", text)
            }
        } else if let Some(reply) = url.path().starts_with("/api/profiles/").then(|| s.rest_profiles(&verb, url.path())).flatten() {
            reply
        } else if let Some(reply) = s.rest_capabilities(&verb, url.path(), &query, &body_json) {
            reply
        } else if let Some(reply) = (url.path().starts_with("/api/fs/") || url.path().starts_with("/api/git/"))
            .then(|| s.rest_workspace(&verb, url.path(), &query, &body_json))
            .flatten()
        {
            match (s.rest_padding, serde_json::from_str::<Value>(&reply.2)) {
                (pad, Ok(Value::Object(mut v))) if pad > 0 => {
                    v.insert("_pad".into(), json!("x".repeat(pad)));
                    (reply.0, reply.1, Value::Object(v).to_string())
                }
                _ => reply,
            }
        } else if verb == "GET" && url.path() == "/api/plugins/hermes-mobile-app-connector/sessions/silent" && s.silent_runs.is_some() {
            // `dashboard/push_api.py` `silent`: the profile's silent scheduled and webhook runs.
            let wanted = query.get("profile").cloned().unwrap_or_else(|| "default".into());
            let silent: Vec<String> = s.silent_runs.as_ref().unwrap().iter()
                .filter(|id| s.sessions.get(*id).is_some_and(|x| x.profile == wanted)).cloned().collect();
            json_reply("200 OK", json!({"silent": silent}))
        } else if let Some(reply) = s.rest_kanban(&verb, url.path(), &query, &body_json) {
            reply
        } else if path == "/" {
            match &s.options.index_page {
                Some(page) => ("200 OK", "text/html", page.clone()),
                None => ("404 Not Found", "text/plain", String::new()),
            }
        } else {
            ("404 Not Found", "application/json", json!({"detail": "No such API endpoint"}).to_string())
        };
        (reply.0, reply.1, reply.2, Vec::new(), lose)
        }
    };
    if lose {
        // Committed, but the reply never arrives.
        let _ = tcp.shutdown().await;
        return;
    }
    let extra: String = extra_headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = tcp.write_all(reply.as_bytes()).await;
    let _ = tcp.shutdown().await;
}

async fn serve(tcp: TcpStream, state: Arc<Mutex<FakeState>>) {
    if !is_websocket_upgrade(&tcp).await {
        return serve_http(tcp, state).await;
    }
    // Bot Screen: the RFB bridge's own upgrade path (`fake/display.rs`), not a gateway socket.
    if display::is_display_upgrade(&tcp).await {
        return display::serve(tcp, state).await;
    }
    let hs_state = state.clone();
    let offered = Arc::new(Mutex::new(None::<String>));
    let hs_offered = offered.clone();
    let ws = tokio_tungstenite::accept_hdr_async(tcp, move |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
        let proto = req.headers().get("Sec-WebSocket-Protocol").map(|v| v.to_str().unwrap().to_owned());
        hs_offered.lock().unwrap().clone_from(&proto);
        let mut s = hs_state.lock().unwrap();
        s.upgrades.push((proto.clone(), req.uri().to_string()));
        if s.options.refuse_upgrade {
            let mut refused = ErrorResponse::new(Some("forbidden".into()));
            *refused.status_mut() = StatusCode::FORBIDDEN;
            return Err(refused);
        }
        if let Some(auth) = s.auth.as_mut() {
            if auth.verify_ws_upgrade(req.uri(), proto.as_deref()).is_err() {
                let mut refused = ErrorResponse::new(Some("forbidden".into()));
                *refused.status_mut() = StatusCode::FORBIDDEN;
                return Err(refused);
            }
        }
        if proto.is_some() {
            resp.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static("hermes-gateway-v1"));
        }
        Ok(resp)
    })
    .await;
    let Ok(ws) = ws else { return };
    {
        let mut s = state.lock().unwrap();
        if s.options.drop_before_ready > 0 {
            s.options.drop_before_ready -= 1;
            s.connections += 1;
            drop(s);
            drop(ws);
            return;
        }
    }
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let conn = {
        let mut s = state.lock().unwrap();
        s.connections += 1;
        let conn = s.connections;
        s.conn = Some((conn, tx.clone()));
        if let Some(profile_id) = s.ticket_profile(offered.lock().unwrap().as_deref()) {
            s.conn_tickets.insert(conn, profile_id);
        }
        if !s.options.allow_multiple_connections {
            s.reset_socket_state();
        }
        let ready = json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "gateway.ready", "payload": {
            "skin": {}, "change_events": true, "heartbeat": s.options.heartbeat, "replay_epoch": s.options.process_epoch,
            "session_authority": true}}});
        let _ = tx.send(Message::Text(ready.to_string()));
        conn
    };
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let close = matches!(msg, Message::Close(_));
            if sink.send(msg).await.is_err() || close {
                break;
            }
        }
        let _ = sink.close().await;
    });
    loop {
        let stall = state.lock().unwrap().stall.take();
        if let Some(pause) = stall {
            tokio::time::sleep(pause).await;
        }
        let Some(Ok(msg)) = stream.next().await else { break };
        let Message::Text(text) = msg else { continue };
        let frame: Value = serde_json::from_str(&text).unwrap();
        let mut s = state.lock().unwrap();
        if !s.options.allow_multiple_connections && s.conn.as_ref().map(|(c, _)| *c) != Some(conn) {
            break;
        }
        s.frames.push((conn, frame.clone()));
        if frame.get("method").is_none() {
            // A response to one of our server requests.
            let id = frame["id"].as_str().unwrap_or_default().to_owned();
            match s.issued.get(&id).cloned() {
                Some(method) => {
                    let problems = contract().validate_server_response(&method, &frame);
                    s.violations.extend(problems);
                    s.settle_server_request(&id, "app", &frame);
                }
                None => s.violations.push(format!("response to an unknown server request: {frame}")),
            }
            continue;
        }
        let problems = contract().validate_request(&frame);
        s.violations.extend(problems);
        let method = frame["method"].as_str().unwrap_or_default().to_owned();
        let params = frame.get("params").cloned().unwrap_or_else(|| json!({}));
        if let Some(error) = s.ticket_refusal(conn, &method, &params) {
            s.errors_sent.push((method.clone(), error.clone()));
            let _ = tx.send(Message::Text(json!({"jsonrpc": "2.0", "id": frame["id"], "error": error}).to_string()));
            continue;
        }
        let calls = s.method_calls.get(&method).copied().unwrap_or(0);
        if s.options.drop_on_call.as_ref().is_some_and(|(m, n)| *m == method && *n == calls) {
            s.options.drop_on_call = None;
            s.drop_connection();
            break;
        }
        if s.options.drop_on_method.as_deref() == Some(method.as_str()) {
            s.drop_connection();
            break;
        }
        if s.options.hang_on_method.as_deref() == Some(method.as_str())
            || (method == "plugins.manage" && params["action"] == "install" && s.hang_plugins_install)
        {
            s.stall = Some(Duration::from_secs(30));
            continue;
        }
        if method == "groups.send" {
            if let Some((arrived, release)) = s.groups.send_gate.take() {
                let reply = s.handle(&method, &params);
                let id = frame["id"].clone();
                let tx = tx.clone();
                let state = state.clone();
                let allow_multi = s.options.allow_multiple_connections;
                arrived.notify_one();
                tokio::spawn(async move {
                    release.notified().await;
                    let msg = match reply {
                        Some(Ok(result)) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                        Some(Err((code, message, data))) => {
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}})
                        }
                        None => return,
                    };
                    if allow_multi {
                        let _ = tx.send(Message::Text(msg.to_string()));
                    } else {
                        state.lock().unwrap().send(msg);
                    }
                });
                continue;
            }
        }
        let delay = match method.as_str() {
            "session.resume" => s.options.resume_delay_ms,
            "session.mutate" => s.options.mutate_delay_ms,
            "wake.start" => s.options.wake_start_delay_ms,
            "prompt.submit" => s.options.prompt_delay_ms,
            _ => 0,
        };
        if delay > 0 {
            let reply = s.handle(&method, &params);
            let id = frame["id"].clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let msg = match reply {
                    Some(Ok(result)) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Some(Err((code, message, data))) => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}})
                    }
                    None => return,
                };
                let _ = tx.send(Message::Text(msg.to_string()));
            });
            continue;
        }
        if method == "client.capabilities" && s.options.capabilities_delay_ms > 0 {
            let delay = s.options.capabilities_delay_ms;
            let reply = s.handle(&method, &params).and_then(Result::ok).unwrap_or(Value::Null);
            let id = frame["id"].clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let _ = tx.send(Message::Text(json!({"jsonrpc": "2.0", "id": id, "result": reply}).to_string()));
            });
            // Stop reading for a while, as a slow peer would: a close frame sent meanwhile goes
            // unanswered until then.
            s.stall = Some(Duration::from_millis(delay * 3));
            continue;
        }
        if let Some(reply) = s.handle(&method, &params) {
            if s.options.stream_replies && method == "prompt.submit" && reply.is_ok() {
                let sid = params["session_id"].as_str().unwrap_or_default().to_owned();
                let generation = s.sessions[&sid].generation;
                let state = state.clone();
                tokio::spawn(async move {
                    let text = "This reply streamed over the gateway socket.";
                    for (kind, payload) in [
                        ("message.start", json!({})),
                        ("message.delta", json!({"text": "This reply streamed "})),
                        ("message.delta", json!({"text": "over the gateway socket."})),
                        ("message.complete", json!({"text": text, "status": "complete"})),
                    ] {
                        tokio::time::sleep(Duration::from_millis(180)).await;
                        let mut s = state.lock().unwrap();
                        let Some(session) = s.sessions.get_mut(&sid) else { return };
                        if session.generation != generation || !session.running {
                            return;
                        }
                        if kind == "message.complete" {
                            session.running = false;
                            session.push_message("assistant", text);
                        }
                        s.publish(&sid, kind, payload);
                    }
                });
            }
            let msg = match reply {
                Ok(result) => json!({"jsonrpc": "2.0", "id": frame["id"], "result": result}),
                Err((code, message, data)) => {
                    let error = json!({"jsonrpc": "2.0", "id": frame["id"], "error": {"code": code, "message": message, "data": data}});
                    s.errors_sent.push((method.clone(), error["error"].clone()));
                    error
                }
            };
            if s.options.allow_multiple_connections {
                let _ = tx.send(Message::Text(msg.to_string()));
            } else {
                s.send(msg);
            }
        }
    }
    let mut s = state.lock().unwrap();
    if s.conn.as_ref().map(|(c, _)| *c) == Some(conn) {
        s.conn = None;
        s.reset_socket_state();
    }
}
