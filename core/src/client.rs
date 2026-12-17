//! The gateway hub: one canonical [`Connection`] per configured gateway, all usable at once, and
//! the typed API the apps drive (sessions, prompts, controls, model, composer, attachments, REST).
//!
//! Every call names its gateway; every callback (`GatewayListener`) carries the gateway id and,
//! for session events, the session id, so several gateways and sessions stream concurrently.
//! The registry's active gateway is only the *focused* one (⌘K selection).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use url::Url;

use crate::canonical::{is_user_turn, Params};
use crate::connection::{Connection, DialPlan, GatewayListener, SharedListener};
use crate::edits::RestEdits;
use crate::error::{HermesError, Result};
use crate::events;
use crate::manager::MultiGatewayManager;
use crate::models::{
    AttachmentResult, BranchOutcome, CommandEntry, CompletionItem, CompletionResult, CompressOutcome, ConnectionPolicy,
    ConnectionStatus, ContextBreakdown, ContextCategory, ContextFile, CreateSessionOptions, DiscoveredRepo, GatewayConfig, ModelOptions,
    ModelProvider, MutationOutcome, ProfileSessions, ProfileSummary, ProjectInfo, ProjectNode, ProjectSessionsPage,
    ProjectSessionsRead, ProjectTree,
    PromptAttachment, RepoDiscovery, RewindOutcome, SessionEditOutcome, SessionExport, SessionSearchHit, SessionSnapshot, SessionSummary,
    SlashOutcome, SubmitReceipt, TopicName, TranscriptMessage, TranscriptPage, UsageBar, UsageBars,
};
use crate::topic_names;
use crate::protocol::{opt_str_field, str_field, str_list, GATEWAY_SUBPROTOCOL, TICKET_SUBPROTOCOL_PREFIX};

/// Normalise a configured endpoint to a `ws://` / `wss://` URL.
pub fn websocket_url(endpoint: &str) -> Result<Url> {
    let mut url = Url::parse(endpoint.trim())
        .map_err(|e| HermesError::InvalidConfig { message: format!("endpoint {endpoint:?}: {e}") })?;
    let scheme = match url.scheme() {
        "ws" | "http" => "ws",
        "wss" | "https" => "wss",
        other => {
            return Err(HermesError::InvalidConfig { message: format!("unsupported endpoint scheme {other:?}") })
        }
    };
    url.set_scheme(scheme)
        .map_err(|_| HermesError::InvalidConfig { message: format!("cannot use endpoint {endpoint:?}") })?;
    Ok(url)
}

/// `Sec-WebSocket-Protocol` value for a gateway: the canonical protocol plus the ticket entry,
/// or `None` when its credential is not a ticket (or there is none). No placeholder ticket is
/// sent then: the gateway has none to match it, and a server that admits the socket another way
/// (`?token=`) echoes no subprotocol, which fails a handshake that offered one.
pub fn subprotocol_header(gateway: &GatewayConfig) -> Result<Option<String>> {
    match gateway.credential().filter(|_| gateway.credential_is_ticket()) {
        Some(ticket) => ticket_subprotocol(ticket).map(Some),
        None => Ok(None),
    }
}

/// `hermes-gateway-v1, hermes-gateway-ticket.<ticket>`.
pub fn ticket_subprotocol(ticket: &str) -> Result<String> {
    let ticket = ticket.trim();
    // RFC 6455 subprotocols are HTTP tokens: no separators or whitespace.
    let is_token_char = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
    if !ticket.chars().all(is_token_char) {
        return Err(HermesError::InvalidConfig {
            message: "auth_token contains characters not allowed in a WebSocket subprotocol".into(),
        });
    }
    Ok(format!("{GATEWAY_SUBPROTOCOL}, {TICKET_SUBPROTOCOL_PREFIX}{ticket}"))
}

/// What a Hermes dashboard writes into its index page for loopback clients.
const SESSION_TOKEN_MARKER: &str = "window.__HERMES_SESSION_TOKEN__";
const INDEX_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const INDEX_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Rows of the messaging slice per profile (desktop `MESSAGING_SECTION_LIMIT`, `store/session.ts:992`).
const MESSAGING_SECTION_LIMIT: u32 = 100;
const MESSAGING_RESPONSE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Desktop's archived list pages (`store/sidebar-archive.ts:15` `ARCHIVED_FETCH_PAGE_SIZE`).
const ARCHIVED_PAGE_SIZE: u32 = 500;
const ARCHIVED_RESPONSE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// `getAllSessionMessages` (`api/sessions.ts:677-678`): 500 rows a page, 32 M characters in all.
const EXPORT_PAGE_SIZE: u32 = 500;
const EXPORT_MAX_JSON_CHARS: usize = 32_000_000;
const EXPORT_PAGE_MAX_BYTES: usize = 64 * 1024 * 1024;
const REST_ONLY: &str = "This gateway's credential gives the app no REST access (a ticket), and the gateway offers this only over REST.";
/// Rows of the REST page whose tool results fill a resumed transcript (the route's maximum,
/// `hermes_cli/web_routers/sessions.py:763`).
const HISTORY_TOOL_RESULT_ROWS: u32 = 500;
/// Desktop's safe-load bound for one transcript page (`artifact-utils.ts:32`, 32 M characters).
const HISTORY_RESPONSE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Chats per page of a project's own list (`project_tree_paging.py` `DEFAULT_PAGE_SIZE`), and the
/// most one read answers (`MAX_PAGE_SIZE`).
pub(crate) const PROJECT_SESSIONS_PAGE: u32 = 25;
pub(crate) const PROJECT_SESSIONS_MAX_PAGE: u32 = 200;

/// Copy the result (and stored diff and arguments) of each REST tool row into the snapshot's tool
/// row with the same call id, both walked from the newest row backwards so a repeated id pairs
/// with its own turn. Rows that already carry a result (edit tools) keep it.
pub(crate) fn merge_tool_results(messages: &mut [TranscriptMessage], rest: &[TranscriptMessage]) {
    let mut floor = rest.len();
    for message in messages.iter_mut().rev() {
        let Some(id) = message.tool_call_id.clone().filter(|_| message.role == "tool") else { continue };
        let Some(at) = rest[..floor].iter().rposition(|r| r.role == "tool" && r.tool_call_id.as_deref() == Some(id.as_str())) else { continue };
        floor = at;
        let source = &rest[at];
        if message.text.is_empty() {
            message.text = source.text.clone();
        }
        if message.inline_diff.is_none() {
            message.inline_diff = source.inline_diff.clone();
        }
        if message.tool_args.is_none() {
            message.tool_args = source.tool_args.clone();
        }
    }
}

/// The session token in a dashboard index page: `window.__HERMES_SESSION_TOKEN__ = "<JSON string>"`.
pub fn extract_session_token(html: &str) -> Option<String> {
    let rest = &html[html.find(SESSION_TOKEN_MARKER)? + SESSION_TOKEN_MARKER.len()..];
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    // A JSON string ends itself, so whatever follows it (`;</script>`) is not parsed.
    let token = serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()?;
    (!token.is_empty()).then_some(token)
}

/// Index page beside a `/api/ws` socket: `/` for `/api/ws`, `/base/` for `/base/api/ws`.
pub(crate) fn index_path(ws_url: &Url) -> String {
    match ws_url.path().strip_suffix("/api/ws") {
        Some(prefix) => format!("{prefix}/"),
        None => "/".into(),
    }
}

/// GET `path` from `127.0.0.1:<port>` and return the session token the page carries, or `None` if
/// it can't be fetched or has none (the caller then uses the configured ticket, if any).
pub(crate) async fn served_session_token(port: u16, path: &str) -> Option<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fetch = async {
        let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        // HTTP/1.0: the reply is never chunked and the server closes the socket when done.
        let request = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAccept: text/html\r\n\r\n");
        tcp.write_all(request.as_bytes()).await.ok()?;
        let mut reply = Vec::new();
        (&mut tcp).take(INDEX_MAX_BYTES).read_to_end(&mut reply).await.ok()?;
        let reply = String::from_utf8_lossy(&reply);
        let (head, page) = reply.split_once("\r\n\r\n")?;
        if head.split_whitespace().nth(1) != Some("200") {
            return None;
        }
        extract_session_token(page)
    };
    tokio::time::timeout(INDEX_FETCH_TIMEOUT, fetch).await.ok().flatten()
}

/// A run Hermes started itself (a cron job or a webhook), the only rows a silence marker hides;
/// a chat the user had is never left out.
fn is_automated_run(session: &SessionSummary) -> bool {
    matches!(session.source.as_deref().map(str::trim), Some(s) if s.eq_ignore_ascii_case("cron") || s.eq_ignore_ascii_case("webhook"))
}

/// Whether `session.list` refused the `picker` field: a gateway older than it rejects unknown
/// params (`tui_gateway/contracts/base.py`: `extra="forbid"`, answered with code 4000).
fn picker_unsupported(e: &HermesError) -> bool {
    match e {
        HermesError::Rpc { code: 4000, message } => message.contains("picker"),
        HermesError::Refused { reason, message } => reason == "invalid_params" && message.contains("picker"),
        _ => false,
    }
}

/// Whether the gateway cannot page a project's chats: it has no `projects.project_sessions`
/// (`-32601`), or predates its paged mode and refuses `limit` / `cursor` as unknown params
/// (`extra="forbid"`, 4000; `tui_gateway/contracts/liveness.py` `project_sessions_paging`).
fn project_sessions_unsupported(e: &HermesError) -> bool {
    let names_paging = |message: &str| message.contains("limit") || message.contains("cursor");
    match e {
        HermesError::Rpc { code: crate::protocol::JSON_RPC_METHOD_NOT_FOUND, .. } => true,
        HermesError::Rpc { code: 4000, message } => names_paging(message),
        HermesError::Refused { reason, message } => reason == "invalid_params" && names_paging(message),
        _ => false,
    }
}

/// One list from `session.list`'s live and stored feeds. A session in both (a messaging
/// conversation open on the gateway) keeps the live row, with the newest activity, title and
/// preview of either. Newest first, at most `limit`.
fn merge_session_feeds(live: Vec<SessionSummary>, stored: Vec<SessionSummary>, limit: u32) -> Vec<SessionSummary> {
    let mut rows = live;
    for row in stored {
        match rows.iter_mut().find(|r| r.session_id == row.session_id) {
            Some(known) => {
                known.updated_at = known.updated_at.max(row.updated_at);
                known.title = known.title.take().filter(|t| !t.is_empty()).or(row.title);
                known.preview = known.preview.take().or(row.preview);
                known.message_count = known.message_count.max(row.message_count);
                known.lineage_root_id = known.lineage_root_id.take().or(row.lineage_root_id);
            }
            None => rows.push(row),
        }
    }
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    rows.truncate(limit as usize);
    rows
}

/// `url` without its query, for logs: the query can hold the session token.
pub(crate) fn redacted(url: &Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    url.to_string()
}

pub(crate) fn params(v: Value) -> Params {
    match v {
        Value::Object(m) => m,
        _ => Params::new(),
    }
}

/// `profile` routing for a per-session call. `default` rides too: a gateway launched in a named
/// profile reads an omitted one as its own (`session_controls.py` `_sibling_for`), and strips it
/// for its own home (`_PROFILE_IMPLICIT`).
pub(crate) fn with_profile(mut p: Params, profile: &Option<String>) -> Params {
    if let Some(profile) = profile.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        p.insert("profile".into(), json!(profile));
    }
    p
}

fn opt_i64(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn snapshot(value: &Value, profile: &Option<String>) -> SessionSnapshot {
    let mut info = events::info(value.get("info").unwrap_or(&Value::Null));
    let running = value.get("running").and_then(Value::as_bool).unwrap_or(false);
    info.running = Some(running);
    SessionSnapshot {
        session_id: str_field(value, "session_id"),
        stored_session_id: opt_str_field(value, "stored_session_id"),
        profile: profile.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "default".into()),
        running,
        revision: opt_i64(value, "revision"),
        execution_generation: opt_i64(value, "execution_generation"),
        message_count: value.get("message_count").and_then(Value::as_u64).map(|n| n as u32),
        messages: events::transcript(value.get("messages")),
        open_prompts: Vec::new(),
        pending: events::pending(value.get("pending")).unwrap_or_default(),
        info,
    }
}

/// `commands.catalog`: each category's pairs (the flat `pairs` without categories), with the
/// registry's `commands` metadata and the `canon` aliases (`tui_gateway/command_discovery.py`).
fn parse_commands_catalog(result: &Value) -> Vec<CommandEntry> {
    let meta = result.get("commands").and_then(Value::as_object);
    let canon: Vec<(String, String)> = result.get("canon").and_then(Value::as_object)
        .map(|m| m.iter().filter_map(|(alias, name)| Some((alias.to_lowercase(), name.as_str()?.to_lowercase()))).collect())
        .unwrap_or_default();
    let pair = |row: &Value, category: Option<String>| -> Option<CommandEntry> {
        let row = row.as_array()?;
        let name = row.first()?.as_str()?.to_owned();
        let info = meta.and_then(|m| m.get(&name));
        let lower = name.to_lowercase();
        let mut aliases: Vec<String> = canon.iter().filter(|(alias, target)| *target == lower && *alias != lower).map(|(a, _)| a.clone()).collect();
        aliases.sort();
        Some(CommandEntry {
            description: row.get(1).and_then(Value::as_str).unwrap_or_default().to_owned(),
            category,
            desktop: info.and_then(|i| opt_str_field(i, "desktop")),
            argument_mode: info.and_then(|i| opt_str_field(i, "argument_mode")),
            desktop_subcommands: info.and_then(|i| i.get("desktop_subcommands")).and_then(Value::as_array)
                .map(|list| list.iter().filter_map(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned).collect()),
            aliases,
            in_registry: info.is_some(),
            name,
        })
    };
    let mut out = Vec::new();
    for category in result.get("categories").and_then(Value::as_array).cloned().unwrap_or_default() {
        let name = opt_str_field(&category, "name");
        for row in category.get("pairs").and_then(Value::as_array).cloned().unwrap_or_default() {
            out.extend(pair(&row, name.clone()));
        }
    }
    if out.is_empty() {
        for row in result.get("pairs").and_then(Value::as_array).cloned().unwrap_or_default() {
            out.extend(pair(&row, None));
        }
    }
    out
}

fn completion(value: &Value) -> CompletionResult {
    let items = value
        .get("items")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(CompletionItem {
                        text: opt_str_field(row, "text")?,
                        display: opt_str_field(row, "display"),
                        meta: opt_str_field(row, "meta"),
                        kind: opt_str_field(row, "kind"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    CompletionResult { items, replace_from: value.get("replace_from").and_then(Value::as_u64).map(|n| n as u32) }
}

fn mutation_outcome(value: &Value) -> MutationOutcome {
    let confirm = value.get("confirm_required").and_then(Value::as_bool) == Some(true);
    MutationOutcome {
        status: opt_str_field(value, "status").unwrap_or_else(|| if confirm { "confirmation_required".into() } else { "applied".into() }),
        confirm_message: confirm.then(|| opt_str_field(value, "confirm_message")).flatten(),
        revision: opt_i64(value, "revision"),
    }
}

/// A `show_reasoning` answer's `value`: the owner reports `"1"` / `"0"`; a flag word or a JSON
/// boolean reads the same way.
fn shows_reasoning(value: &Value) -> bool {
    match value.get("value") {
        Some(Value::Bool(shown)) => *shown,
        Some(Value::String(word)) => matches!(word.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"),
        _ => false,
    }
}

fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(|n| n.as_u64().or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)))
}

/// A receipt's `content` (a string or text parts) as text.
fn content_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let text: Vec<String> =
                parts.iter().filter_map(|p| p.as_str().map(str::to_owned).or_else(|| opt_str_field(p, "text"))).collect();
            (!text.is_empty()).then(|| text.join(""))
        }
        _ => None,
    }
}

fn edit_outcome(session_id: &str, value: &Value) -> SessionEditOutcome {
    SessionEditOutcome {
        session_id: opt_str_field(value, "session_id").unwrap_or_else(|| session_id.to_owned()),
        revision: opt_i64(value, "revision"),
        title: opt_str_field(value, "title"),
        archived: value.get("archived").and_then(Value::as_bool),
        deleted_ids: str_list(value.get("deleted_ids")),
        already_absent: value.get("already_absent").and_then(Value::as_bool) == Some(true),
    }
}

/// A per-profile REST list that could not read `profile`'s store: the route still answers 200,
/// naming it in `errors` (`profiles.py:203-225`) or in `storage` as `corrupt`.
fn profile_list_failure(v: &Value, profile: &str) -> Result<()> {
    let named = v.get("errors").and_then(Value::as_array).and_then(|errors| {
        errors.iter().find(|e| e.get("profile").and_then(Value::as_str) == Some(profile))
    });
    if let Some(error) = named {
        let why = error.get("error").and_then(Value::as_str).map(str::trim).filter(|w| !w.is_empty()).unwrap_or("unknown error");
        return Err(HermesError::Unavailable { message: format!("The {profile} profile's sessions could not be read: {why}") });
    }
    if v.get("storage").and_then(|s| s.get(profile)).and_then(Value::as_str) == Some("corrupt") {
        return Err(HermesError::Unavailable { message: format!("The {profile} profile's session store is damaged on the gateway.") });
    }
    Ok(())
}

/// Desktop's file name for an export (`lib/session-export.ts:13-27`): the title lower-cased with
/// runs of other characters as `-` (48 at most), then the id's first 8 such characters, `.json`.
fn session_export_filename(session_id: &str, title: Option<&str>) -> String {
    fn sanitize(value: &str) -> String {
        let mut out = String::new();
        for c in value.trim().to_lowercase().chars() {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
                out.push(c);
            } else if !out.ends_with('\u{0}') {
                out.push('\u{0}');
            }
        }
        // A run of other characters is one `-` (`/[^a-z0-9._-]+/g`); then trim `-` at both ends.
        let joined = out.replace('\u{0}', "-");
        joined.trim_matches('-').chars().take(48).collect()
    }
    let title_part = title.map(sanitize).unwrap_or_default();
    let id_part: String = sanitize(session_id).chars().take(8).collect();
    let id_part = if id_part.is_empty() { "session".to_owned() } else { id_part };
    format!("{}-{id_part}.json", if title_part.is_empty() { "session" } else { &title_part })
}

/// Now as JavaScript's `Date.toISOString()` writes it (`2026-11-12T09:43:20.503Z`).
pub(crate) fn iso_utc_now() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    iso_utc(ms)
}

fn iso_utc(ms: i64) -> String {
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Civil date from days since 1970-01-01 (H. Hinnant's `civil_from_days`).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (h, m, s, milli) = (rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{milli:03}Z")
}

fn rewind_outcome(value: &Value) -> RewindOutcome {
    let target = value.get("target_message").filter(|t| t.is_object());
    let count = value.get("rewound_count").and_then(Value::as_u64).unwrap_or(0) as u32;
    RewindOutcome {
        status: opt_str_field(value, "status").unwrap_or_else(|| if count > 0 { "rewound".into() } else { "nothing".into() }),
        rewound_count: count,
        target_text: target.and_then(|t| content_text(t.get("content"))),
        target_message_id: target.and_then(|t| t.get("id")).and_then(Value::as_i64),
    }
}

fn project_info(value: &Value) -> Option<ProjectInfo> {
    project_row(value.get("project").filter(|p| p.is_object())?)
}

/// Every project of a `ProjectsPayload` (`projects.list`, `projects.archive`), archived included.
fn project_rows(value: &Value) -> Vec<ProjectInfo> {
    value.get("projects").and_then(Value::as_array).map(|rows| rows.iter().filter_map(project_row).collect()).unwrap_or_default()
}

/// `projects_db.Project.to_dict`.
fn project_row(p: &Value) -> Option<ProjectInfo> {
    Some(ProjectInfo {
        id: opt_str_field(p, "id")?,
        name: str_field(p, "name"),
        primary_path: opt_str_field(p, "primary_path"),
        archived: p.get("archived").and_then(Value::as_bool).unwrap_or(false),
        folders: p
            .get("folders")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().filter_map(|f| opt_str_field(f, "path")).collect())
            .unwrap_or_default(),
    })
}

fn usage_bar(v: Option<&Value>) -> Option<UsageBar> {
    let v = v.filter(|b| b.is_object())?;
    Some(UsageBar {
        kind: str_field(v, "kind"),
        remaining_display: str_field(v, "remaining_display"),
        total_display: str_field(v, "total_display"),
        spent_display: str_field(v, "spent_display"),
        pct_used: opt_i64(v, "pct_used"),
        fill_fraction: v.get("fill_fraction").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 1.0),
    })
}

/// All gateways' connections. One per app.
#[derive(uniffi::Object)]
pub struct HermesClient {
    manager: Arc<MultiGatewayManager>,
    listener: SharedListener,
    policy: Arc<RwLock<ConnectionPolicy>>,
    connections: Mutex<HashMap<String, Arc<Connection>>>,
    edits: RestEdits,
    ssh_keys: Arc<crate::ssh_client::SshKeys>,
    /// Gateways whose backend 404s the batched `/api/profiles/sessions/sidebar` (an older one):
    /// they get the per-slice reads from then on, as desktop remembers (`api/sessions.ts:233-245`).
    no_sidebar_route: Mutex<HashSet<String>>,
    /// Gateways without the Hermes Mobile connector's silent-runs route (it 404s): not asked again
    /// until an explicit connect.
    no_silent_route: Mutex<HashSet<String>>,
    /// Gateways that cannot page a project's own chats (`projects.project_sessions` unknown, or
    /// older than its `limit`/`cursor`): their apps group the recents feed instead, until an
    /// explicit connect.
    no_project_sessions: Mutex<HashSet<String>>,
    /// Conversations last confirmed `ended = true` by REST (`(gateway_id, profile, conversation_id)`),
    /// preserved across transient REST sidebar failures because the socket feed omits `ended`.
    known_ended: Mutex<HashSet<(String, String, String)>>,
    /// Per-client timeout for `plugins.manage` `inspect`/`install` (`PLUGIN_INSTALL_TIMEOUT_MS`).
    plugin_install_timeout_ms: AtomicU64,
    /// Group chats: per-room cursors, Stop ids, create intents, peer seats (`groups.rs`).
    groups: crate::groups::GroupsState,
    /// The bot-to-bot relay (`relay.rs`), off by default.
    relay: crate::relay::RelayState,
    /// Sockets bound to one profile on gateways reached with control-socket tickets
    /// (`profile_sockets.rs`).
    profile_sockets: crate::profile_sockets::ProfileSockets,
    /// Shared P2P worklet hub (one per process, N2).
    p2p_hub: Arc<crate::p2p::P2pHub>,
    /// True when `app_foregrounded()` kept `p2p_hub` suspended solely because every configured P2P
    /// gateway was paused, so resuming a P2P gateway or pairing a new one wakes it cleanly.
    p2p_wake_deferred: AtomicBool,
}

impl HermesClient {
    fn new_with_p2p_hub(manager: Arc<MultiGatewayManager>, p2p_hub: Arc<crate::p2p::P2pHub>) -> Arc<Self> {
        let ssh_keys = manager.ssh_security.lock().unwrap_or_else(|e| e.into_inner()).new_cache();
        Arc::new(Self {
            manager,
            listener: Arc::new(RwLock::new(None)),
            policy: Arc::new(RwLock::new(ConnectionPolicy::default())),
            connections: Mutex::new(HashMap::new()),
            edits: RestEdits::default(),
            ssh_keys,
            no_sidebar_route: Mutex::default(),
            no_silent_route: Mutex::default(),
            no_project_sessions: Mutex::default(),
            known_ended: Mutex::default(),
            plugin_install_timeout_ms: AtomicU64::new(crate::capabilities::PLUGIN_INSTALL_TIMEOUT_MS),
            groups: crate::groups::GroupsState::default(),
            relay: crate::relay::RelayState::default(),
            profile_sockets: crate::profile_sockets::ProfileSockets::default(),
            p2p_hub,
            p2p_wake_deferred: AtomicBool::new(false),
        })
    }
    async fn resume_p2p_if_deferred(&self) {
        if self.p2p_wake_deferred.swap(false, Ordering::SeqCst) {
            self.p2p_hub.resume().await;
        }
    }

    fn active_gateway_for_dial(&self, gateway_id: &str) -> Result<GatewayConfig> {
        let gateway = self.manager.gateway_without_credentials(gateway_id)
            .ok_or_else(|| HermesError::GatewayNotFound { id: gateway_id.to_owned() })?;
        if gateway.paused { return Err(crate::error::gateway_paused_error()); }
        Ok(gateway)
    }

    fn clear_known_ended(&self, gateway_id: &str) {
        self.known_ended.lock().unwrap_or_else(|e| e.into_inner()).retain(|(g, _, _)| g != gateway_id);
    }

    async fn redeem_p2p_inner(
        &self, invite: &str, gateway_name: Option<String>, operator_name: String,
        make_active: bool, timeout_ms: u64, listener: Box<dyn crate::p2p::P2pRedeemListener>,
    ) -> Result<crate::p2p::P2pRedeemOutcome> {
        self.resume_p2p_if_deferred().await;
        crate::p2p::redeem::redeem_invite(
            &self.p2p_hub, &self.manager, invite, gateway_name, operator_name,
            make_active, timeout_ms, Some(Arc::from(listener)),
        ).await
    }

    pub fn reserved_preview_ports(&self) -> Vec<u16> {
        self.manager.ssh_previews.ports()
    }

    /// Fetch (and cache per connection generation) the P2P gateway's forwarding policy from
    /// `GET /_hermes-p2p/v1/forward/policy`. Returns `Ok(None)` for non-P2P gateways or older
    /// `hermes-p2p` servers that do not implement the policy endpoint.
    pub async fn fetch_p2p_forward_policy(
        &self,
        gateway_id: String,
    ) -> Result<Option<crate::preview_ports::P2pForwardPolicy>> {
        let connection = self.connection(&gateway_id)?;
        if self.manager.is_gateway_paused(&gateway_id) {
            return Err(crate::error::gateway_paused_error());
        }
        if !connection.is_open() {
            return Err(HermesError::NotConnected);
        }
        let target = connection.http_target().ok_or(HermesError::NotConnected)?;
        let Some(p2p) = target.p2p else {
            return Ok(None);
        };
        let conn_gen = connection
            .transport_generation()
            .ok_or(HermesError::NotConnected)?;
        p2p.fetch_forward_policy(conn_gen).await
    }

    fn retire_all_p2p_previews(&self) {
        let endpoints: Vec<Arc<crate::p2p::endpoint::P2pEndpoint>> = {
            let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            conns
                .values()
                .filter_map(|c| c.http_target().and_then(|h| h.p2p))
                .collect()
        };
        for ep in endpoints {
            ep.retire_previews();
        }
    }

    /// A side agent's start (`SideAgentParams` → `TaskIdResult`). The owner refuses blank text
    /// (`invalid_params`), so it is refused here first.
    async fn side_task(&self, gateway_id: &str, method: &str, session_id: String, profile: Option<String>, text: String) -> Result<String> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(HermesError::Unavailable { message: "Nothing to send: the command needs text after it.".into() });
        }
        let p = with_profile(params(json!({"session_id": session_id, "text": text})), &profile);
        let result = self.call(gateway_id, method, p).await?;
        Ok(opt_str_field(&result, "task_id").unwrap_or_default())
    }

    /// A sidebar flag (`pinned` / `unread`): REST only, as desktop writes it.
    async fn flag_edit(&self, gateway_id: &str, session_id: &str, profile: &Option<String>, payload: Value) -> Result<SessionEditOutcome> {
        if !self.connection(gateway_id)?.has_rest_credential() {
            return Err(HermesError::Unavailable { message: REST_ONLY.into() });
        }
        let value = self.rest_edit(gateway_id, session_id, profile.as_deref(), "PATCH", payload).await?;
        Ok(edit_outcome(session_id, &value))
    }

    /// The profile's silent scheduled and webhook runs, from the Hermes Mobile connector plugin
    /// (`GET /api/plugins/hermes-mobile-app-connector/sessions/silent`, `dashboard/push_api.py`).
    /// Best effort: a gateway without the plugin (404) is not asked again until an explicit
    /// connect, and any other failure hides nothing.
    async fn silent_runs(&self, gateway_id: &str, profile: &str) -> HashSet<String> {
        if self.no_silent_route.lock().unwrap_or_else(|e| e.into_inner()).contains(gateway_id) {
            return HashSet::new();
        }
        let path = format!(
            "/api/plugins/hermes-mobile-app-connector/sessions/silent?{}",
            url::form_urlencoded::Serializer::new(String::new()).append_pair("profile", profile).finish()
        );
        match self.http_limited(gateway_id, "GET", &path, Some(profile), None, MESSAGING_RESPONSE_MAX_BYTES).await {
            Ok(v) => v
                .get("silent")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
            Err(HermesError::Rpc { code: 404, .. }) => {
                self.no_silent_route.lock().unwrap_or_else(|e| e.into_inner()).insert(gateway_id.to_owned());
                HashSet::new()
            }
            Err(_) => HashSet::new(),
        }
    }

    /// The flags of a profile's own sessions (`pinned`, `unread`), which only REST rows carry:
    /// desktop's recents slice (`sessions.ts:256-259`: `min_messages=1`, archived excluded,
    /// recency order, `SIDEBAR_EXCLUDED_SOURCES`). The list endpoints back-fill pinned rows past the
    /// limit (`sessions.ts:85-101`), so a pinned row the socket feed aged out comes with it.
    async fn recents_slice(&self, gateway_id: &str, profile: &str, limit: u32) -> Result<Vec<SessionSummary>> {
        let path = format!(
            "/api/profiles/sessions?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("limit", &limit.max(1).to_string())
                .append_pair("offset", "0")
                .append_pair("min_messages", "1")
                .append_pair("archived", "exclude")
                .append_pair("order", "recent")
                .append_pair("profile", profile)
                .append_pair("exclude_sources", &crate::sources::recents_excluded_sources().join(","))
                .finish()
        );
        let v = self.http_limited(gateway_id, "GET", &path, Some(profile), None, MESSAGING_RESPONSE_MAX_BYTES).await?;
        profile_list_failure(&v, profile)?;
        Ok(events::session_list(&v, profile))
    }

    /// One profile's REST sidebar rows, `(own sessions, messaging conversations)`: desktop's batched
    /// `GET /api/profiles/sessions/sidebar` (`api/sessions.ts:313-354`; route `profiles.py:453-582`,
    /// all slices `min_messages=1`, archived excluded, recency order, pinned rows back-filled), scoped
    /// by `recents_profile`, which a native-http grant checks (`native_http.py:84-95`). A backend
    /// without the route (404) gets desktop's per-slice fallback from then on.
    async fn rest_sidebar(&self, gateway_id: &str, profile: &str, limit: u32) -> Result<(Vec<SessionSummary>, Vec<SessionSummary>)> {
        let batched = !self.no_sidebar_route.lock().unwrap_or_else(|e| e.into_inner()).contains(gateway_id);
        if batched {
            let path = format!(
                "/api/profiles/sessions/sidebar?{}",
                url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("recents_profile", profile)
                    .append_pair("recents_limit", &limit.max(1).to_string())
                    // The cron slice is not read here (Cron Jobs come from `/api/cron/jobs`).
                    .append_pair("cron_limit", "1")
                    .append_pair("messaging_limit", &MESSAGING_SECTION_LIMIT.to_string())
                    .append_pair("recents_exclude", &crate::sources::recents_excluded_sources().join(","))
                    .append_pair("messaging_exclude", &crate::sources::messaging_excluded_sources().join(","))
                    .finish()
            );
            match self.http_limited(gateway_id, "GET", &path, Some(profile), None, MESSAGING_RESPONSE_MAX_BYTES).await {
                Ok(v) => {
                    profile_list_failure(&v, profile)?;
                    // A failed load has no `sessions` key (`_failed_load_slice`, `profiles.py:305-307`).
                    let slice = |key: &str| -> Result<Vec<SessionSummary>> {
                        let part = v.get(key).filter(|s| s.get("sessions").is_some_and(Value::is_array)).ok_or_else(|| {
                            HermesError::Unavailable { message: format!("The {profile} profile's sessions could not be read.") }
                        })?;
                        Ok(events::session_list(part, profile))
                    };
                    let recents = slice("recents")?;
                    let mut messaging = slice("messaging")?;
                    messaging.retain(|r| crate::sources::is_messaging_source(r.source.clone()));
                    return Ok((recents, messaging));
                }
                // This GET names no id, so a 404 is the route missing (desktop `sessions.ts:338-347`).
                Err(HermesError::Rpc { code: 404, .. }) => {
                    self.no_sidebar_route.lock().unwrap_or_else(|e| e.into_inner()).insert(gateway_id.to_owned());
                }
                Err(e) => return Err(e),
            }
        }
        let recents = self.recents_slice(gateway_id, profile, limit).await?;
        let messaging = self.messaging_slice(gateway_id, profile).await?;
        Ok((recents, messaging))
    }

    /// A one-string server request's JSON-RPC response (`ValueResult`), on the socket it arrived on.
    fn respond_value(&self, gateway_id: &str, request_id: &str, method: &str, value: String) -> Result<()> {
        let c = self.socket_where(gateway_id, |c| c.is_server_request(request_id))?;
        if c.server_request_method(request_id).as_deref() != Some(method) || !c.answer_server_request(request_id, json!({"value": value}), None)? {
            return Err(HermesError::Unavailable { message: "Prompt is stale or unavailable; it was answered or withdrawn".into() });
        }
        Ok(())
    }

    fn gateway(&self, gateway_id: &str) -> Result<GatewayConfig> {
        self.manager
            .get_gateway(gateway_id.to_owned())
            .ok_or_else(|| HermesError::GatewayNotFound { id: gateway_id.to_owned() })
    }

    /// The connection object for `gateway_id` (created on first use).
    /// An explicit connect may reach another backend (edited settings, a Reconnect after an
    /// upgrade): what was learnt about the old one is re-probed, as desktop resets its memo when
    /// settings are applied (`api/sessions.ts:245-249` `resetSidebarBatchCapability`).
    fn forget_backend_capabilities(&self, gateway_id: &str) {
        self.no_sidebar_route.lock().unwrap_or_else(|e| e.into_inner()).remove(gateway_id);
        self.no_silent_route.lock().unwrap_or_else(|e| e.into_inner()).remove(gateway_id);
        self.no_project_sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(gateway_id);
        self.known_ended.lock().unwrap_or_else(|e| e.into_inner()).retain(|(g, _, _)| g != gateway_id);
        // Its profile sockets were bound beside the socket this connect replaces.
        self.profile_sockets.drop_gateway(gateway_id);
    }

    pub(crate) fn manager_handle(&self) -> Arc<MultiGatewayManager> {
        self.manager.clone()
    }

    fn connection_for(&self, gateway: &GatewayConfig) -> Arc<Connection> {
        self.connection_for_scope(gateway, None)
    }

    fn connection_for_scope(&self, gateway: &GatewayConfig, scope: Option<Arc<crate::ssh_client::Scope>>) -> Arc<Connection> {
        let (next, old) = {
            let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(connection) = connections.get(&gateway.id) {
                let prev = connection.gateway();
                if connection.ssh_scope == scope && prev.mode == gateway.mode && prev.credential_kind == gateway.credential_kind
                    && (gateway.mode != crate::models::MODE_REMOTE || crate::native_auth::same_password_target(&prev, gateway))
                {
                    return connection.clone();
                }
            }
            let next = Connection::new_scoped(gateway.clone(), self.policy.clone(), self.listener.clone(), self.manager.clone(), scope);
            let old = connections.insert(gateway.id.clone(), next.clone());
            (next, old)
        };
        if let Some(old) = old { old.retire_for_scope_change(); self.relay.drop_gateway(&gateway.id); }
        next
    }

    fn raw_connection(&self, gateway_id: &str) -> Result<Arc<Connection>> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(gateway_id)
            .cloned()
            .ok_or(HermesError::NotConnected)
    }

    pub(crate) fn connection(&self, gateway_id: &str) -> Result<Arc<Connection>> {
        if self.manager.is_gateway_paused(gateway_id) {
            return Err(crate::error::gateway_paused_error());
        }
        self.raw_connection(gateway_id)
    }

    async fn check_all_liveness(&self) {
        self.relay.retain_gateways(|gid| self.manager.get_gateway(gid.to_owned()).is_some());
        let mut all: Vec<Arc<Connection>> = self.connections.lock().unwrap_or_else(|e| e.into_inner())
            .values().cloned().collect();
        all.extend(self.relay.bound_connections());
        all.extend(self.profile_sockets.connections());
        all.retain(|c| !self.manager.is_gateway_paused(&c.gateway_id));
        futures_util::future::join_all(all.into_iter().map(|c| async move { c.check_liveness().await })).await;
    }

    /// A request on the socket its `profile` (or session) rides (`socket_for_params`).
    pub(crate) async fn call(&self, gateway_id: &str, method: &str, p: Params) -> Result<Value> {
        self.socket_for_params(gateway_id, &p).await?.call(method, p).await
    }

    pub(crate) async fn call_timed(&self, gateway_id: &str, method: &str, p: Params, timeout_ms: u64) -> Result<Value> {
        self.socket_for_params(gateway_id, &p).await?.call_with_timeout(method, p, timeout_ms).await
    }

    /// A request that is not a session verb, answered with the owner's refusal data intact.
    pub(crate) async fn call_detailed(&self, gateway_id: &str, method: &str, p: Params, timeout_ms: Option<u64>) -> std::result::Result<Value, crate::connection::Failure> {
        let connection = self.socket_for_params(gateway_id, &p).await.map_err(crate::connection::Failure::Other)?;
        connection.call_detailed(method, p, timeout_ms).await
    }

    pub(crate) fn profile_sockets(&self) -> &crate::profile_sockets::ProfileSockets {
        &self.profile_sockets
    }

    pub(crate) fn shared_listener(&self) -> SharedListener {
        self.listener.clone()
    }

    pub(crate) fn groups(&self) -> &crate::groups::GroupsState {
        &self.groups
    }

    pub(crate) fn relay_state(&self) -> &crate::relay::RelayState {
        &self.relay
    }

    /// What a relay socket of `gateway_id` dials with: its config and the shared policy.
    pub(crate) fn relay_dial_parts(&self, gateway_id: &str) -> Result<(GatewayConfig, Arc<RwLock<ConnectionPolicy>>)> {
        Ok((self.gateway(gateway_id)?, self.policy.clone()))
    }

    /// The folder the registry lives in (and the group send journal beside it).
    pub(crate) fn config_dir(&self) -> std::path::PathBuf {
        self.manager.config_dir()
    }

    /// Gateways with an open, ready socket.
    pub(crate) fn connected_gateways(&self) -> Vec<String> {
        self.connections.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|(_, c)| c.is_open()).map(|(id, _)| id.clone()).collect()
    }

    pub(crate) fn plugin_install_timeout_ms(&self) -> u64 {
        self.plugin_install_timeout_ms.load(Ordering::SeqCst).max(1)
    }

    /// Override the `plugins.manage` `inspect`/`install` deadline (for tests).
    pub fn set_plugin_install_timeout_ms(&self, timeout_ms: u64) {
        self.plugin_install_timeout_ms.store(timeout_ms.max(1), Ordering::SeqCst);
    }

    pub(crate) async fn http(&self, gateway_id: &str, method: &str, path: &str, profile: Option<&str>, body: Option<Value>) -> Result<Value> {
        let target = self.connection(gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        crate::http::request_json(&target, method, path, profile, body).await
    }

    /// `http` with a response cap of `max_bytes`.
    pub(crate) async fn http_limited(&self, gateway_id: &str, method: &str, path: &str, profile: Option<&str>, body: Option<Value>, max_bytes: usize) -> Result<Value> {
        let target = self.connection(gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        crate::http::request_json_limited(&target, method, path, profile, body, max_bytes).await
    }

    /// `http_limited` with an explicit timeout (`Duration`).
    pub(crate) async fn http_timed(
        &self,
        gateway_id: &str,
        method: &str,
        path: &str,
        profile: Option<&str>,
        body: Option<Value>,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> Result<Value> {
        let target = self.connection(gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        crate::http::request_json_timed(&target, method, path, profile, body, max_bytes, timeout).await
    }

    /// The socket's display rows keep a tool call's name, arguments and context but not its result
    /// (only edit tools keep theirs: `tui_gateway/session_history.py:333-346`). Desktop reads
    /// history over REST instead, whose rows are the stored ones with the whole result
    /// (`apps/desktop/src/api/sessions.ts:520-546`: the newest page, `include_compacted`;
    /// `hermes_cli/web_routers/sessions.py:746`). With REST access the newest page (at most the
    /// route's 500 rows, `sessions.py:763`) fills in the results of the tool rows the snapshot shows,
    /// matched by call id from the newest backwards (call ids repeat across turns). A failed read
    /// leaves the snapshot as it is.
    async fn fill_tool_results(&self, gateway_id: &str, session_id: &str, profile: &Option<String>, messages: &mut [TranscriptMessage]) {
        let Ok(segment) = crate::http::path_segment(session_id) else { return };
        let path = format!(
            "/api/sessions/{segment}/messages?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(profile.as_deref().filter(|p| !p.is_empty()).map(|p| ("profile", p)))
                .append_pair("limit", &HISTORY_TOOL_RESULT_ROWS.to_string())
                .append_pair("offset", "0")
                .append_pair("order", "latest")
                .append_pair("include_compacted", "true")
                .append_pair("inline_images", "false")
                .finish()
        );
        let rows = match self.http_limited(gateway_id, "GET", &path, profile.as_deref(), None, HISTORY_RESPONSE_MAX_BYTES).await {
            Ok(v) => events::transcript(v.get("messages")),
            Err(e) => {
                tracing::debug!(%gateway_id, "tool results for the transcript were not read: {e}");
                return;
            }
        };
        merge_tool_results(messages, &rows);
    }

    /// Desktop's messaging slice for one profile, as its per-slice request reads it
    /// (`apps/desktop/src/api/sessions.ts:262` `listAllProfileSessions(messagingLimit, 1, 'exclude',
    /// 'recent', profile, {excludeSources: messagingExclude})`, `MESSAGING_SECTION_LIMIT` 100,
    /// `store/session.ts:992`): `GET /api/profiles/sessions` (`hermes_cli/web_routers/profiles.py:385`)
    /// minus cron and the local sources, then only messaging platforms
    /// (`use-session-list-actions.ts:225/487` `isMessagingSource`). A native-http grant reads only
    /// the profile it names (`dashboard_auth/native_http.py:91`, `profile`).
    async fn messaging_slice(&self, gateway_id: &str, profile: &str) -> Result<Vec<SessionSummary>> {
        let path = format!(
            "/api/profiles/sessions?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("limit", &MESSAGING_SECTION_LIMIT.to_string())
                .append_pair("offset", "0")
                .append_pair("min_messages", "1")
                .append_pair("archived", "exclude")
                .append_pair("order", "recent")
                .append_pair("profile", profile)
                .append_pair("exclude_sources", &crate::sources::messaging_excluded_sources().join(","))
                .finish()
        );
        let v = self.http_limited(gateway_id, "GET", &path, Some(profile), None, MESSAGING_RESPONSE_MAX_BYTES).await?;
        profile_list_failure(&v, profile)?;
        let mut rows = events::session_list(&v, profile);
        rows.retain(|r| crate::sources::is_messaging_source(r.source.clone()));
        Ok(rows)
    }

    /// A fenced REST edit of one session (`edits::RestEdits`).
    async fn rest_edit(&self, gateway_id: &str, session_id: &str, profile: Option<&str>, method: &str, payload: Value) -> Result<Value> {
        let target = self.connection(gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        self.edits.run(&target, gateway_id, session_id, profile, method, payload).await
    }

    /// A canonical edit of a session (`session.mutate` under its desktop name). One the app does
    /// not have open is attached for the edit (its revision is needed) and released after the
    /// last edit of it, unless a tab opened it meanwhile (that tab shares the attachment).
    async fn socket_edit(&self, gateway_id: &str, session_id: &str, method: &str, p: Params) -> Result<Value> {
        let c = self.socket_for_params(gateway_id, &p).await?;
        c.begin_edit(session_id);
        let outcome = c.call(method, p).await;
        Self::finish_edit(&c, session_id).await;
        outcome
    }

    async fn finish_edit(c: &Arc<Connection>, session_id: &str) {
        if c.end_edit(session_id) {
            let _ = c.close_session(session_id).await;
        }
    }

    /// Rename / archive / delete: over REST with the owner's mutation-snapshot fence, as desktop
    /// does for every sidebar row; over the socket when the gateway gives REST no credential.
    async fn sidebar_edit(&self, gateway_id: &str, session_id: &str, profile: &Option<String>, rest: (&str, Value), socket: (&str, Params)) -> Result<SessionEditOutcome> {
        let c = self.connection(gateway_id)?;
        let value = if c.has_rest_credential() {
            self.rest_edit(gateway_id, session_id, profile.as_deref(), rest.0, rest.1).await?
        } else {
            self.socket_edit(gateway_id, session_id, socket.0, with_profile(socket.1, profile)).await?
        };
        Ok(edit_outcome(session_id, &value))
    }

    /// `connect`, for an app that has no foreground event to dial again on (the Mac app): a first
    /// dial that fails for a reason that may pass leaves the status at `Reconnecting` and keeps
    /// dialling with backoff, waking on `network_changed` / `app_foregrounded`. It still returns
    /// the first error. A refused credential, an unpaired device or a bad configuration still
    /// ends at `Failed`. Not exported: the phone apps redial from their own foreground events.
    pub async fn connect_retrying(&self, gateway_id: String) -> Result<()> {
        self.connect_direct(gateway_id, true).await
    }

    async fn connect_direct(&self, gateway_id: String, keep_trying: bool) -> Result<()> {
        let gateway = self.active_gateway_for_dial(&gateway_id)?;
        if gateway.is_ssh() {
            return Err(HermesError::InvalidConfig {
                message: "SSH gateways connect through their tunnel (connect_tunneled)".into(),
            });
        }
        if gateway.is_p2p() { self.resume_p2p_if_deferred().await; }
        self.forget_backend_capabilities(&gateway_id);
        let plan = if gateway.is_p2p() { DialPlan::P2p(self.p2p_hub.clone()) } else { DialPlan::Direct };
        self.connection_for(&gateway).connect_with(gateway, plan, keep_trying).await
    }

    pub(crate) fn evict_connection(&self, gateway_id: &str) {
        if let Some(c) = self.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(gateway_id) { c.disconnect_and_retire(); }
        self.relay.drop_gateway(gateway_id);
        self.profile_sockets.drop_gateway(gateway_id);
        self.clear_known_ended(gateway_id);
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    #[uniffi::constructor]
    pub fn new(manager: Arc<MultiGatewayManager>) -> Arc<Self> {
        Self::new_with_p2p_hub(manager, crate::p2p::P2pHub::new())
    }

    /// Attach the platform's Bare Kit P2P transport (one shared worklet per process, N2).
    pub fn set_p2p_transport(&self, transport: Arc<dyn crate::p2p::P2pTransport>) {
        self.p2p_hub.set_transport(transport);
    }

    /// Suspend HyperDHT and the Bare Kit worklet (called when backgrounded with no active work, N9).
    pub async fn p2p_suspend(&self) {
        self.p2p_wake_deferred.store(false, Ordering::SeqCst);
        self.retire_all_p2p_previews();
        self.p2p_hub.suspend().await;
    }

    /// Resume the Bare Kit worklet and HyperDHT (called before liveness checks on foreground/wake, N9).
    pub async fn p2p_resume(&self) {
        self.p2p_wake_deferred.store(false, Ordering::SeqCst);
        self.p2p_hub.resume().await;
    }

    /// Terminate the shared P2P worklet (called on app shutdown).
    pub fn shutdown_p2p(&self) {
        self.retire_all_p2p_previews();
        self.p2p_hub.clear_transport();
    }

    /// Return a sanitized plain-text P2P diagnostics report for `gateway_id` from the running
    /// worklet without starting a stopped worklet. Contains no gateway names, keys, seeds, or
    /// network addresses.
    pub async fn p2p_diagnostics_report(&self, gateway_id: String) -> String {
        self.p2p_hub.diagnostics_report(&gateway_id).await
    }

    /// Return a sanitized plain-text P2P debug log covering ALL gateways, combining app/build
    /// version metadata, the core session event ring (preserved across worklet restarts), and
    /// the running worklet's diagnostics ring. Never starts a stopped worklet or touches the
    /// network, and never includes secrets, keys, invite codes, tickets, or network addresses.
    pub async fn p2p_debug_log_export(&self, app_version: String) -> String {
        self.p2p_hub.debug_log_export(&app_version).await
    }

    /// Redeem an invite code or pairing link over HyperDHT inside a detached task, persisting both
    /// the device seed and a recoverable pending gateway record beforehand (N5, Appendix A).
    pub async fn redeem_p2p_invite(
        &self, invite_code: String, gateway_name: Option<String>, operator_name: String,
        make_active: bool, timeout_ms: u64, listener: Box<dyn crate::p2p::P2pRedeemListener>,
    ) -> Result<crate::p2p::P2pRedeemOutcome> {
        let invite_code = zeroize::Zeroizing::new(invite_code);
        self.redeem_p2p_inner(invite_code.as_str(), gateway_name, operator_name, make_active, timeout_ms, listener).await
    }

    /// Redeem an opaque `P2pInviteSecret` returned by `parse_p2p_pairing_input(_at)` or
    /// `parse_p2p_pair_link(_at)` without revealing the bearer invite string into app code, logs,
    /// or UI state (D2 / D3 / N5).
    pub async fn redeem_p2p_invite_secret(
        &self, secret: Arc<crate::p2p::P2pInviteSecret>, gateway_name: Option<String>, operator_name: String,
        make_active: bool, timeout_ms: u64, listener: Box<dyn crate::p2p::P2pRedeemListener>,
    ) -> Result<crate::p2p::P2pRedeemOutcome> {
        self.redeem_p2p_inner(secret.as_str(), gateway_name, operator_name, make_active, timeout_ms, listener).await
    }

    /// Probe a configured P2P gateway through the real P2P transport: when this gateway already
    /// has a live open connection, reuse that open stream (`ping`) instead of opening a redundant
    /// P2P stream (avoiding unnecessary holepunches on mobile data). Otherwise connect on a
    /// private client, `ping`, disconnect, and return latency in ms (N8).
    pub async fn probe_p2p_gateway(&self, gateway_id: String, timeout_ms: u64) -> Result<u64> {
        let gateway = self.active_gateway_for_dial(&gateway_id)?;
        let pause_gen = self.manager.pause_token(&gateway_id)?;
        if !gateway.is_p2p() {
            return Err(HermesError::InvalidConfig {
                message: format!("gateway {:?} is not in P2P mode", gateway.id),
            });
        }
        self.resume_p2p_if_deferred().await;
        self.manager
            .run_until_paused(&gateway_id, &pause_gen, self.probe_p2p_gateway_inner(gateway, timeout_ms.max(1)))
            .await
    }

    pub fn set_listener(&self, listener: Box<dyn GatewayListener>) {
        *self.listener.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::from(listener));
    }

    pub fn clear_listener(&self) {
        *self.listener.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn connection_policy(&self) -> ConnectionPolicy {
        self.policy.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The gateway's credential reads REST (a session token, or control-socket tickets); a ticket
    /// gives it nothing, so REST-only actions (pins, unread marks, export, archived chats) are off.
    pub fn has_rest_access(&self, gateway_id: String) -> bool {
        self.connection(&gateway_id).is_ok_and(|c| c.has_rest_credential())
    }

    /// Timeouts, heartbeat and reconnect ladder for every gateway (live connections included).
    pub fn set_connection_policy(&self, policy: ConnectionPolicy) {
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// Shorthand for the default request timeout (`prompt.submit` keeps its own).
    pub fn set_request_timeout_ms(&self, timeout_ms: u64) {
        self.policy.write().unwrap_or_else(|e| e.into_inner()).request_timeout_ms = timeout_ms.max(1);
    }

    pub fn connection_status(&self, gateway_id: String) -> ConnectionStatus {
        self.raw_connection(&gateway_id)
            .map(|c| c.status())
            .unwrap_or(ConnectionStatus::Disconnected)
    }

    pub fn is_connected(&self, gateway_id: String) -> bool {
        self.connection(&gateway_id).is_ok_and(|c| c.is_open())
    }

    /// Ids of the gateways with an open socket.
    pub fn connected_gateway_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|c| c.is_open())
            .map(|c| c.gateway_id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Open (or replace) the socket of a direct (`remote`) or P2P (`p2p`) gateway. Once connected,
    /// a dropped socket redials by itself with jittered backoff and replays what it missed.
    pub async fn connect(&self, gateway_id: String) -> Result<()> {
        self.connect_direct(gateway_id, false).await
    }

    /// Connect an SSH-mode gateway through forwards the app has already opened:
    /// `127.0.0.1:<local_port>` to the gateway's API listener and, when a gateway runs on the
    /// host, `127.0.0.1:<control_port>` to its control socket.
    ///
    /// With a control port, every dial (and redial) mints a one-use ticket there and offers it as
    /// the ticket subprotocol, as Hermes's own CLI does. Without one (a `hermes serve` or dashboard
    /// started by hand), the far end still sees a loopback client: read the session token such a
    /// server puts in its index page, as the desktop app does, and dial `/api/ws?token=<it>`. With
    /// neither, fall back to the configured ticket.
    pub async fn connect_tunneled(&self, gateway_id: String, local_port: u16, control_port: Option<u16>) -> Result<()> {
        let gateway = self.active_gateway_for_dial(&gateway_id)?;
        if !gateway.is_ssh() {
            return Err(HermesError::InvalidConfig { message: format!("gateway {:?} is not in SSH mode", gateway.id) });
        }
        self.forget_backend_capabilities(&gateway_id);
        self.connection_for(&gateway).connect(gateway, DialPlan::Tunneled { local_port, control_port }).await
    }

    /// Connect an owner-configured SSH gateway with the built-in SSH transport.
    pub async fn connect_ssh(&self, gateway_id: String, mut answers: crate::SshAnswers) -> Result<crate::SshConnectOutcome> {
        let gateway = self.active_gateway_for_dial(&gateway_id)?;
        let profile = answers.profile.take().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty());
        let scope = Arc::new(crate::ssh_client::Scope::new(&gateway, profile)?);
        let route = crate::ssh_client::Route::new(gateway_id.clone(), self.manager.clone(), self.ssh_keys.clone(), scope.clone())?;
        self.forget_backend_capabilities(&gateway_id);
        self.connection_for_scope(&gateway, Some(scope)).connect_ssh(gateway, route, answers).await
    }

    /// Generate an Ed25519 key in the platform secret store and return its public key.
    pub fn generate_ssh_key(&self) -> Result<crate::SshKey> {
        crate::ssh_client::SshKeys::generate(self.manager.ssh_secret_store()?.as_ref())
    }

    /// Validate and store an OpenSSH or PEM private key. An import passphrase is used only to
    /// validate encrypted material. Saving it is a separate, opt-in choice during connection.
    pub async fn import_ssh_key(&self, data: Vec<u8>, passphrase: Option<String>) -> Result<crate::SshKey> {
        crate::ssh_client::SshKeys::import(self.manager.ssh_secret_store()?, data, passphrase).await
    }

    /// Remove a stored private key and any saved passphrase for it.
    pub fn delete_ssh_key(&self, key_id: String) -> Result<()> {
        crate::ssh_client::delete_key(&self.manager, &key_id)
    }

    pub fn list_ssh_host_keys(&self) -> Result<Vec<crate::SshHostKey>> {
        crate::ssh_client::KnownHosts::new(&self.manager).list()
    }

    /// Forget this exact host and port. A subsequent connection requires a new confirmation.
    pub fn forget_ssh_host_key(&self, host: String, port: u16) -> Result<()> {
        let host = crate::ssh_client::canonical_host(&host)?;
        crate::ssh_client::KnownHosts::new(&self.manager).forget(&host, port)?;
        Ok(())
    }

    /// Acquire a loopback-only preview listener on the gateway's active transport (SSH or P2P),
    /// pinned to the current connection generation. For P2P, runs a pre-flight upgrade stream
    /// before binding so capability, policy, and reachability errors surface immediately.
    pub async fn forward_preview(&self, gateway_id: String, remote_port: u16) -> Result<crate::SshPreview> {
        let connection = self.connection(&gateway_id)?;
        if self.manager.is_gateway_paused(&gateway_id) {
            return Err(crate::error::gateway_paused_error());
        }
        if !connection.is_open() {
            return Err(HermesError::NotConnected);
        }
        let target = connection.http_target().ok_or(HermesError::NotConnected)?;
        if let Some(endpoint) = target.ssh {
            endpoint.route.check_scope()?;
            return self.manager.ssh_previews.preview(&endpoint.session, remote_port);
        }
        if let Some(p2p) = target.p2p {
            let conn_gen = connection.transport_generation().ok_or(HermesError::NotConnected)?;
            return p2p.forward_preview(&connection, conn_gen, remote_port).await;
        }
        Err(HermesError::NotConnected)
    }

    /// Release one preview forward lease (SSH or P2P). Releases from previous listener generations
    /// have no effect.
    pub async fn release_preview(&self, gateway_id: String, preview: crate::SshPreview) {
        let Some(target) = self.raw_connection(&gateway_id).ok().and_then(|c| c.http_target()) else {
            return;
        };
        if let Some(endpoint) = target.ssh {
            endpoint.session.release_preview(preview).await;
        } else if let Some(p2p) = target.p2p {
            p2p.release_preview(preview).await;
        }
    }

    /// Acquire a loopback-only preview listener on the current SSH (or P2P) session.
    pub async fn forward_ssh_preview(&self, gateway_id: String, remote_port: u16) -> Result<crate::SshPreview> {
        self.forward_preview(gateway_id, remote_port).await
    }

    /// Release one lease. Releases from previous listener generations have no effect.
    pub async fn release_ssh_preview(&self, gateway_id: String, preview: crate::SshPreview) {
        self.release_preview(gateway_id, preview).await;
    }

    /// Pause or resume connections to one gateway. Persists the flag (and, when pausing the
    /// focused gateway, moves focus to the next unpaused gateway if one exists). When `paused` is
    /// true, cleanly disconnects the gateway, closes its P2P streams with reason `"paused"`,
    /// clears its REST target, cancels in-flight probes/transfers, and drops its relay routes.
    pub fn set_gateway_paused(&self, gateway_id: String, paused: bool) -> Result<GatewayConfig> {
        let updated = self.manager.set_gateway_paused(&gateway_id, paused)?;
        if paused {
            let reason = crate::p2p::CloseGatewayReason::Paused;
            let closed_p2p = self.raw_connection(&gateway_id).map(|c| c.disconnect_with_reason(reason)).unwrap_or(false);
            if self.p2p_hub.has_transport() {
                if !closed_p2p && updated.is_p2p() {
                    self.p2p_hub.close_gateway_streams_with_reason(&gateway_id, reason);
                }
                if let Some(ref invite_id) = updated.p2p_invite_id {
                    self.p2p_hub.close_gateway_streams_with_reason(&format!("invite:{invite_id}"), reason);
                }
            }
            self.relay.drop_gateway(&gateway_id);
            self.profile_sockets.drop_gateway(&gateway_id);
            self.clear_known_ended(&gateway_id);
        } else if updated.is_p2p()
            && self.p2p_wake_deferred.swap(false, Ordering::SeqCst)
            && !self.p2p_hub.request_resume()
        {
            self.p2p_wake_deferred.store(true, Ordering::SeqCst);
        }
        Ok(updated)
    }

    /// Close one gateway's socket and stop redialling it.
    pub fn disconnect(&self, gateway_id: String) {
        if let Ok(c) = self.raw_connection(&gateway_id) {
            c.disconnect();
        }
        if self.manager.get_gateway(gateway_id.clone()).is_none() {
            self.relay.purge_gateway(&gateway_id);
        } else {
            self.relay.drop_gateway(&gateway_id);
        }
        self.profile_sockets.drop_gateway(&gateway_id);
        self.clear_known_ended(&gateway_id);
    }

    pub fn disconnect_all(&self) {
        let all: Vec<Arc<Connection>> = self.connections.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for c in all {
            c.disconnect();
        }
        self.relay.drop_all_bound();
        self.profile_sockets.drop_all();
        self.known_ended.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Resume P2P DHT (if active), then ping each open socket with a short deadline and redial a
    /// dead one at once (and wake any socket waiting on reconnect backoff).
    pub async fn app_foregrounded(&self) {
        if !self.manager.has_any_p2p_gateway() || self.manager.has_unpaused_p2p_gateway() {
            self.p2p_wake_deferred.store(false, Ordering::SeqCst);
            self.p2p_hub.resume().await;
        } else if self.p2p_hub.is_suspended() {
            self.p2p_wake_deferred.store(true, Ordering::SeqCst);
        }
        self.check_all_liveness().await;
    }

    /// Re-announce P2P DHT only when active (never wakes a suspended/asleep worklet), then ping
    /// open sockets with a short deadline and redial any dead one at once.
    pub async fn network_changed(&self) {
        if !self.manager.has_any_p2p_gateway() || self.manager.has_unpaused_p2p_gateway() {
            self.p2p_hub.on_network_changed().await;
        }
        self.check_all_liveness().await;
    }

    /// Raw canonical call (prepared like every other request); returns the `result` as JSON.
    pub async fn call_raw(&self, gateway_id: String, method: String, params_json: String) -> Result<String> {
        let p: Value = if params_json.trim().is_empty() { json!({}) } else { serde_json::from_str(&params_json)? };
        Ok(self.call(&gateway_id, &method, params(p)).await?.to_string())
    }

    pub async fn ping(&self, gateway_id: String) -> Result<bool> {
        let result = self.call(&gateway_id, "ping", Params::new()).await?;
        Ok(result.get("pong").and_then(Value::as_bool).unwrap_or(false) || result.get("ok").and_then(Value::as_bool) == Some(true))
    }

    // MARK: Profiles & sessions

    /// The gateway's profiles (`profiles.list` without its session fields), default first. Each row
    /// keeps its `ui_meta` and CAS revisions (`crate::bots::profile_row`).
    pub async fn list_profiles(&self, gateway_id: String) -> Result<Vec<ProfileSummary>> {
        let result = self.call(&gateway_id, "profiles.list", params(json!({"include_sessions": false}))).await?;
        let mut profiles: Vec<ProfileSummary> = result
            .get("profiles")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().filter_map(crate::bots::profile_row).collect())
            .unwrap_or_default();
        profiles.sort_by_key(|p| !p.is_default);
        Ok(profiles)
    }

    /// `session.list` in one profile. `scope` is `stored` (the default here) or `live`, and the two
    /// do not overlap for a canonical session (`gateway/session_controls.py`, `list_sessions`):
    /// `live` lists the sessions open on the gateway, the ones made here included, until their last
    /// viewer closes them; `stored` lists closed local sessions, legacy rows and messaging
    /// conversations ("canonical sessions are already in the live feed",
    /// `gateway/session_listing.py`). The sidebar reads both.
    ///
    /// Both feeds leave out hidden and archived sessions unless `include_hidden` (live:
    /// `session_controls.py:619-621`; stored: `session_listing.py:66-67`), so Hermes Bots' hidden
    /// chats never reach the sidebar. `title` is the owner's exact title lookup (the Bots registry,
    /// `:591-610`); it takes no `scope` (`:585-586`), so none is sent with it.
    pub async fn list_sessions(&self, gateway_id: String, profile: Option<String>, scope: Option<String>, limit: Option<u32>, title: Option<String>, include_hidden: bool) -> Result<Vec<SessionSummary>> {
        let mut p = Params::new();
        match title.filter(|t| !t.trim().is_empty()) {
            Some(title) => {
                p.insert("title".into(), json!(title));
            }
            None => {
                p.insert("scope".into(), json!(scope.unwrap_or_else(|| "stored".into())));
            }
        }
        if include_hidden {
            p.insert("include_hidden".into(), json!(true));
        }
        if let Some(profile) = profile.as_ref().filter(|p| !p.is_empty()) {
            p.insert("profile".into(), json!(profile));
        }
        if let Some(limit) = limit {
            p.insert("limit".into(), json!(limit));
        }
        // `picker` makes each row carry `last_active_at` (and `pinned`, `preview`); without it a row
        // has only `started_at`, and the list below would sort by when a chat began, not by its
        // last message (`gateway/session_listing.py` `fill_picker_fields`). A gateway older than
        // the field refuses unknown params (`extra="forbid"`, code 4000): ask again without it.
        let mut with_picker = p.clone();
        with_picker.insert("picker".into(), json!(true));
        let result = match self.call(&gateway_id, "session.list", with_picker).await {
            Err(e) if picker_unsupported(&e) => self.call(&gateway_id, "session.list", p).await?,
            other => other?,
        };
        let mut rows = events::session_list(&result, profile.as_deref().unwrap_or("default"));
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(rows)
    }

    /// The sidebar for one gateway: stored sessions grouped by profile. A profile that cannot be
    /// listed reports its error instead. On a gateway reached with control-socket tickets each
    /// profile is read over a socket bound to it (`profile_sockets.rs`), since the gateway's own
    /// socket's ticket reads only its own profile.
    ///
    /// Messaging-platform conversations (Telegram, Discord, …) are split out into
    /// `ProfileSessions.messaging`, as desktop keeps them out of its recents
    /// (`use-session-list-actions.ts:57-75`) and lists them as their own slice. The stored socket
    /// feed already carries every messaging row the owner can mount for this profile
    /// (`gateway/session_listing.py:69-87`). With REST access the core also reads desktop's
    /// messaging slice (`messaging_slice`), which the store lists without the socket feed's
    /// native-reader condition (`session_listing.py:60`); both are merged by session id.
    pub async fn sidebar(&self, gateway_id: String, limit_per_profile: u32) -> Result<Vec<ProfileSessions>> {
        let profiles = match self.list_profiles(gateway_id.clone()).await {
            Ok(p) if !p.is_empty() => p,
            Ok(_) | Err(HermesError::Rpc { .. }) | Err(HermesError::Refused { .. }) => vec![ProfileSummary::named("default", true)],
            Err(e) => return Err(e),
        };
        let rest = self.connection(&gateway_id)?.has_rest_credential();
        let mut out = Vec::with_capacity(profiles.len());
        for profile in profiles {
            // Open sessions (every one made here, until closed) are only in the live feed; closed
            // and messaging ones only in the stored feed. Read both.
            let list = |scope: &str| {
                self.list_sessions(gateway_id.clone(), Some(profile.name.clone()), Some(scope.into()), Some(limit_per_profile), None, false)
            };
            let (stored, live) = (list("stored").await, list("live").await);
            let fatal = |e: &HermesError| {
                matches!(
                    e,
                    HermesError::NotConnected
                        | HermesError::Connection { .. }
                        | HermesError::P2p { .. }
                )
            };
            let (mut sessions, error) = match (stored, live) {
                (Err(e), _) | (_, Err(e)) if fatal(&e) => return Err(e),
                (Ok(stored), Ok(live)) => (merge_session_feeds(live, stored, limit_per_profile), None),
                (Ok(rows), Err(e)) | (Err(e), Ok(rows)) => (rows, Some(e.to_string())),
                (Err(e), Err(_)) => (Vec::new(), Some(e.to_string())),
            };
            let (mut messaging, own): (Vec<_>, Vec<_>) =
                sessions.into_iter().partition(|s| crate::sources::is_messaging_source(s.source.clone()));
            sessions = own;
            let mut messaging_error = None;
            // One REST read per profile gives both the messaging slice and the flags of the
            // profile's own rows (`rest_sidebar`). Its failure keeps the socket rows, unflagged.
            let (recents_rows, rest_rows) = if rest {
                match self.rest_sidebar(&gateway_id, &profile.name, limit_per_profile).await {
                    Ok(rows) => rows,
                    Err(
                        e @ (HermesError::NotConnected
                        | HermesError::Connection { .. }
                        | HermesError::P2p { .. }),
                    ) => return Err(e),
                    Err(e) => {
                        messaging_error = Some(e.to_string());
                        (Vec::new(), Vec::new())
                    }
                }
            } else {
                (Vec::new(), Vec::new())
            };
            // One conversation, two names: the socket feed names a compressed messaging lineage by
            // its root (`session_listing.py:79-83`), REST by its newest segment with the root in
            // `_lineage_root_id`. Both are merged on the root, and the row keeps the root's name,
            // which is also where a resume of any segment lands (`session_route_recovery.py:135-143`
            // `messaging_owner_ref`).
            fn conversation(s: &SessionSummary) -> &str {
                s.lineage_root_id.as_deref().unwrap_or(&s.session_id)
            }
            if rest && messaging_error.is_none() {
                let mut ended = self.known_ended.lock().unwrap_or_else(|e| e.into_inner());
                for row in &rest_rows {
                    let key = (gateway_id.clone(), profile.name.clone(), conversation(row).to_owned());
                    if row.ended {
                        ended.insert(key);
                    } else {
                        ended.remove(&key);
                    }
                }
            }
            for mut row in rest_rows {
                if let Some(root) = row.lineage_root_id.clone() {
                    row.session_id = root;
                }
                match messaging.iter_mut().find(|m| conversation(m) == conversation(&row) || m.session_id == row.session_id) {
                    Some(known) => {
                        known.preview = known.preview.take().or(row.preview);
                        known.updated_at = known.updated_at.max(row.updated_at);
                        known.title = known.title.take().filter(|t| !t.is_empty()).or(row.title);
                        if known.chat_id.is_none() { known.chat_id = row.chat_id; }
                        if known.chat_type.is_none() { known.chat_type = row.chat_type; }
                        if known.chat_name.is_none() { known.chat_name = row.chat_name; }
                        if known.thread_id.is_none() { known.thread_id = row.thread_id; }
                        if known.thread_name.is_none() { known.thread_name = row.thread_name; }
                        known.pinned = row.pinned;
                        known.unread = row.unread;
                        // REST lists the newest segment, the one still open or closed.
                        known.ended = row.ended;
                    }
                    None => messaging.push(row),
                }
            }
            if rest && messaging_error.is_some() {
                let ended = self.known_ended.lock().unwrap_or_else(|e| e.into_inner());
                for m in &mut messaging {
                    if ended.contains(&(gateway_id.clone(), profile.name.clone(), conversation(m).to_owned())) {
                        m.ended = true;
                    }
                }
            }
            // The flags of the profile's own rows, which the socket feed does not carry. A pinned
            // row the feed did not list (aged out past its limit) is listed from REST, as desktop's
            // Pinned section keeps it reachable.
            for mut row in recents_rows {
                match sessions.iter_mut().find(|s| s.session_id == row.session_id || row.lineage_root_id.as_deref() == Some(&s.session_id)) {
                    Some(known) => {
                        known.pinned = row.pinned;
                        known.unread = row.unread;
                    }
                    None if row.pinned => {
                        if let Some(root) = row.lineage_root_id.clone() {
                            row.session_id = root;
                        }
                        sessions.push(row);
                    }
                    None => {}
                }
            }
            // Scheduled and webhook runs that ended in a silence marker (`[SILENT]`) had nothing to
            // say: the Hermes Mobile connector names them, and the lists leave them out.
            if rest {
                let silent = self.silent_runs(&gateway_id, &profile.name).await;
                if !silent.is_empty() {
                    let quiet = |s: &SessionSummary| silent.contains(&s.session_id) && is_automated_run(s);
                    sessions.retain(|s| !quiet(s));
                    messaging.retain(|s| !quiet(s));
                }
            }
            // Desktop's slices list only conversations with a message (`min_messages=1`,
            // `sessions.ts:252-262`, `profiles.py:493`); the socket feed has no such filter.
            messaging.retain(|m| m.message_count > 0);
            messaging.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            out.push(ProfileSessions { profile, sessions, error, messaging, messaging_error });
        }
        Ok(out)
    }

    /// `session.create` (source `gui`); the new session is attached and streams to the listener.
    pub async fn create_session(&self, gateway_id: String, profile: Option<String>, options: CreateSessionOptions) -> Result<SessionSnapshot> {
        let mut p = Params::new();
        // The picked profile always rides, `default` included (a named launch profile would
        // otherwise read an omitted profile as its own).
        if let Some(profile) = profile.as_ref().filter(|p| !p.is_empty()) {
            p.insert("profile".into(), json!(profile));
        }
        for (key, value) in [
            ("model", options.model),
            ("provider", options.provider),
            ("reasoning_effort", options.reasoning),
            ("cwd", options.cwd),
            ("project_id", options.project_id),
            ("request_id", options.request_id),
        ] {
            if let Some(v) = value.filter(|v| !v.is_empty()) {
                p.insert(key.into(), json!(v));
            }
        }
        if let Some(fast) = options.fast {
            p.insert("fast".into(), json!(fast));
        }
        if let Some(title) = options.title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
            p.insert("title".into(), json!(title));
        }
        for (key, value) in [("hidden", options.hidden), ("follow_profile_config", options.follow_profile_config)] {
            if let Some(v) = value {
                p.insert(key.into(), json!(v));
            }
        }
        let c = self.socket_for(&gateway_id, profile.as_deref()).await?;
        let result = c.call("session.create", p).await?;
        if let Some(sid) = result.get("session_id").and_then(Value::as_str) {
            c.mark_app_open(sid);
        }
        let mut snap = snapshot(&result, &profile);
        snap.open_prompts = c.open_prompts(&snap.session_id, &result);
        Ok(snap)
    }

    /// Attach to a session (`session.resume`): its live events stream to the listener from now
    /// on, and pending approvals / clarifies are re-delivered. `include_messages` returns the
    /// transcript too (else page it with `session_transcript`).
    pub async fn resume_session(&self, gateway_id: String, session_id: String, profile: Option<String>, include_messages: bool) -> Result<SessionSnapshot> {
        let mut p = params(json!({"session_id": session_id}));
        if !include_messages {
            p.insert("defer_history".into(), json!(true));
            p.insert("omit_messages".into(), json!(true));
        }
        let c = self.socket_for(&gateway_id, profile.as_deref()).await?;
        // Marked before the attach goes out, so an edit finishing meanwhile leaves it attached.
        // A failed attach keeps the mark: the app's tab outlives the failure (it shows a notice),
        // and only `close_session` (its last tab closing) clears it.
        c.mark_app_open(&session_id);
        let result = c.call("session.resume", with_profile(p, &profile)).await?;
        let mut snap = snapshot(&result, &profile);
        snap.open_prompts = c.open_prompts(&snap.session_id, &result);
        if include_messages && c.has_rest_credential() && snap.messages.iter().any(|m| m.role == "tool") {
            self.fill_tool_results(&gateway_id, &session_id, &profile, &mut snap.messages).await;
        }
        Ok(snap)
    }

    /// Stop following a session (its last tab closed): `session.detach` this socket's
    /// subscription, and never re-attach or replay it.
    pub async fn close_session(&self, gateway_id: String, session_id: String) -> Result<()> {
        match self.socket_where(&gateway_id, |c| c.holds_session(&session_id)) {
            Ok(c) => c.close_session(&session_id).await,
            Err(_) => Ok(()),
        }
    }

    /// One page of a stored transcript (`session.transcript`), oldest first.
    pub async fn session_transcript(&self, gateway_id: String, session_id: String, profile: Option<String>, cursor: Option<String>, limit: u32) -> Result<TranscriptPage> {
        let mut p = params(json!({"session_id": session_id, "limit": limit.max(1)}));
        if let Some(cursor) = cursor {
            p.insert("cursor".into(), json!(cursor));
        }
        let result = self.call(&gateway_id, "session.transcript", with_profile(p, &profile)).await?;
        Ok(TranscriptPage { messages: events::transcript(result.get("rows")), next_cursor: opt_str_field(&result, "next_cursor") })
    }

    // MARK: Prompts & controls

    /// `prompt.submit`: the text verbatim, a fresh `submission_id`, the operator as the canonical
    /// `turn_author`, and staged `attachments`. Attaches the session first when needed.
    pub async fn submit_prompt(&self, gateway_id: String, session_id: String, profile: Option<String>, text: String, attachments: Vec<PromptAttachment>) -> Result<SubmitReceipt> {
        let gateway = self.gateway(&gateway_id)?;
        let mut p = params(json!({"session_id": session_id, "text": text}));
        if let Some(author) = crate::protocol::turn_author(&gateway.operator_name) {
            p.insert("turn_author".into(), author);
        }
        if !attachments.is_empty() {
            let rows: Vec<Value> = attachments.iter().map(|a| json!({"path": a.path, "mime": a.mime})).collect();
            p.insert("attachments".into(), Value::Array(rows));
        }
        let result = self.call(&gateway_id, "prompt.submit", with_profile(p, &profile)).await?;
        Ok(SubmitReceipt {
            admission_id: str_field(&result, "admission_id"),
            status: str_field(&result, "status"),
            submission_id: str_field(&result, "submission_id"),
            execution_generation: opt_i64(&result, "execution_generation"),
        })
    }

    /// Stop the running turn (`session.interrupt` at the session's execution generation).
    pub async fn interrupt(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<()> {
        self.call(&gateway_id, "session.interrupt", with_profile(params(json!({"session_id": session_id})), &profile)).await.map(|_| ())
    }

    /// Steer the running turn with `text`; returns the owner's status (`queued` / `redirected` / `rejected`).
    pub async fn steer(&self, gateway_id: String, session_id: String, profile: Option<String>, text: String) -> Result<String> {
        let result = self.call(&gateway_id, "session.steer", with_profile(params(json!({"session_id": session_id, "text": text})), &profile)).await?;
        Ok(str_field(&result, "status"))
    }

    /// Drop a queued prompt (`prompt.cancel`).
    pub async fn cancel_queued(&self, gateway_id: String, session_id: String, profile: Option<String>, admission_id: String) -> Result<()> {
        self.call(&gateway_id, "prompt.cancel", with_profile(params(json!({"session_id": session_id, "admission_id": admission_id})), &profile)).await.map(|_| ())
    }

    /// Edit a queued prompt's text (`prompt.replace_queued`).
    pub async fn replace_queued(&self, gateway_id: String, session_id: String, profile: Option<String>, admission_id: String, text: String) -> Result<()> {
        let p = params(json!({"session_id": session_id, "admission_id": admission_id, "text": text, "submission_id": uuid::Uuid::new_v4().to_string()}));
        self.call(&gateway_id, "prompt.replace_queued", with_profile(p, &profile)).await.map(|_| ())
    }

    /// Turn a queued prompt into a steer of the running turn (`prompt.steer_queued`).
    pub async fn steer_queued(&self, gateway_id: String, session_id: String, profile: Option<String>, admission_id: String) -> Result<()> {
        self.call(&gateway_id, "prompt.steer_queued", with_profile(params(json!({"session_id": session_id, "admission_id": admission_id})), &profile)).await.map(|_| ())
    }

    /// `/btw <question>` (`prompt.btw`): a side question answered from a snapshot of the
    /// conversation, without a turn. Answers the task id; the answer arrives later as
    /// `SessionEvent::SideTaskComplete` (`btw.complete`), as desktop's `slash.ts:706-750`.
    pub async fn prompt_btw(&self, gateway_id: String, session_id: String, profile: Option<String>, text: String) -> Result<String> {
        self.side_task(&gateway_id, "prompt.btw", session_id, profile, text).await
    }

    /// `/bg <prompt>` (`prompt.background`): the prompt runs on a fresh agent in the background and
    /// its result arrives as `SessionEvent::SideTaskComplete` (`background.complete`), as
    /// desktop's `slash.ts:751-800`.
    pub async fn prompt_background(&self, gateway_id: String, session_id: String, profile: Option<String>, text: String) -> Result<String> {
        self.side_task(&gateway_id, "prompt.background", session_id, profile, text).await
    }

    /// Answer an approval (`once` / `session` / `always` / `deny`). Canonical prompts go through
    /// `approval.respond` at their own generation; a server-request approval gets its JSON-RPC
    /// response. Returns the owner's status (`resolved` / `already_resolved`).
    pub async fn respond_approval(&self, gateway_id: String, session_id: String, prompt_id: String, choice: String, execution_generation: Option<i64>) -> Result<String> {
        let c = self.socket_where(&gateway_id, |c| c.is_server_request(&prompt_id) || c.holds_session(&session_id))?;
        if c.answer_server_request(&prompt_id, json!({"choice": choice}), Some((&session_id, execution_generation)))? {
            return Ok("resolved".into());
        }
        let p = with_profile(params(json!({
            "session_id": session_id, "request_id": prompt_id, "choice": choice,
            "execution_generation": execution_generation,
        })), &c.route_of(&session_id));
        match c.call("approval.respond", p).await {
            Ok(result) => Ok(opt_str_field(&result, "status").unwrap_or_else(|| "resolved".into())),
            Err(e) => {
                if !matches!(e, HermesError::Unavailable { .. } | HermesError::StalePrompt { .. }) {
                    c.recover_prompt(&prompt_id, execution_generation);
                }
                Err(e)
            }
        }
    }

    /// Answer a clarify. A batch (server request) gets `{answers, outcome}` (`None` cancels); a
    /// single canonical question is answered with `clarify.respond` (`None` skips: empty answer).
    pub async fn respond_clarify(&self, gateway_id: String, session_id: String, request_id: String, answers: Option<HashMap<String, String>>) -> Result<()> {
        let c = self.socket_where(&gateway_id, |c| c.is_server_request(&request_id) || c.holds_session(&session_id))?;
        if c.is_server_request(&request_id) {
            let result = match &answers {
                Some(a) => json!({"answers": a, "outcome": "submitted"}),
                None => json!({"outcome": "cancelled"}),
            };
            c.answer_server_request(&request_id, result, None)?;
            return Ok(());
        }
        let answer = answers.and_then(|a| a.get(&request_id).cloned().or_else(|| a.into_values().next())).unwrap_or_default();
        let p = with_profile(params(json!({"session_id": session_id, "request_id": request_id, "answer": answer})), &c.route_of(&session_id));
        match c.call("clarify.respond", p).await {
            Ok(_) => Ok(()),
            Err(e) => {
                if !matches!(e, HermesError::Unavailable { .. }) {
                    c.recover_prompt(&request_id, None);
                }
                Err(e)
            }
        }
    }

    /// Answer a `sudo` card with the password (`ValueResult`). `""` is desktop's Cancel: the owner
    /// reads it as a failed sudo and runs nothing (`prompt-overlays.tsx` `SudoDialog`).
    pub async fn respond_sudo(&self, gateway_id: String, request_id: String, password: String) -> Result<()> {
        self.respond_value(&gateway_id, &request_id, "sudo", password)
    }

    /// Answer a `secret` card (`ValueResult`). `""` is desktop's Cancel: the owner reports the skill
    /// setup as skipped and stores nothing (`gateway/session_secret_prompt.py`).
    pub async fn respond_secret(&self, gateway_id: String, request_id: String, value: String) -> Result<()> {
        self.respond_value(&gateway_id, &request_id, "secret", value)
    }

    /// Lock one answer of a batch clarify as the user gives it (`clarify.lock`).
    pub async fn lock_clarify_answer(&self, gateway_id: String, request_id: String, question_id: String, answer: String) -> Result<()> {
        self.call(&gateway_id, "clarify.lock", params(json!({"request_id": request_id, "question_id": question_id, "answer": answer}))).await.map(|_| ())
    }

    /// `config.set approvals.mode` (`manual` / `smart` / `off`, as the gateway names them).
    pub async fn set_approval_mode(&self, gateway_id: String, session_id: Option<String>, profile: Option<String>, mode: String) -> Result<()> {
        let mut p = params(json!({"key": "approvals.mode", "value": mode}));
        if let Some(sid) = session_id {
            p.insert("session_id".into(), json!(sid));
        }
        self.call(&gateway_id, "config.set", with_profile(p, &profile)).await.map(|_| ())
    }

    // MARK: Model

    pub async fn model_options(&self, gateway_id: String, session_id: Option<String>, profile: Option<String>) -> Result<ModelOptions> {
        let mut p = Params::new();
        if let Some(sid) = session_id {
            p.insert("session_id".into(), json!(sid));
        }
        let result = self.call(&gateway_id, "model.options", with_profile(p, &profile)).await?;
        let providers = result
            .get("providers")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some(ModelProvider {
                            slug: opt_str_field(row, "slug")?,
                            name: str_field(row, "name"),
                            models: str_list(row.get("models")),
                            is_current: row.get("is_current").and_then(Value::as_bool).unwrap_or(false),
                            authenticated: row.get("authenticated").and_then(Value::as_bool),
                            warning: opt_str_field(row, "warning"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ModelOptions { model: opt_str_field(&result, "model"), provider: opt_str_field(&result, "provider"), providers })
    }

    /// Switch the session's model (`session.mutate` operation `model`, revision- and
    /// generation-fenced). A guarded target answers `confirmation_required` with a message;
    /// resend with `confirmed = true` and the owner's one-time token rides along.
    pub async fn set_model(&self, gateway_id: String, session_id: String, profile: Option<String>, model: String, provider: Option<String>, confirmed: bool) -> Result<MutationOutcome> {
        let value = match provider.as_ref().filter(|p| !p.is_empty()) {
            Some(provider) => format!("{model} --provider {provider}"),
            None => model,
        };
        let mut p = params(json!({"session_id": session_id, "key": "model", "value": value}));
        if confirmed {
            p.insert("confirm_expensive_model".into(), json!(true));
        }
        let result = self.call(&gateway_id, "config.set", with_profile(p, &profile)).await?;
        Ok(mutation_outcome(&result))
    }

    /// Session reasoning effort (`none` … `max`): a `reasoning` mutation.
    pub async fn set_reasoning(&self, gateway_id: String, session_id: String, profile: Option<String>, effort: String) -> Result<MutationOutcome> {
        let p = params(json!({"session_id": session_id, "key": "reasoning", "value": effort}));
        let result = self.call(&gateway_id, "config.set", with_profile(p, &profile)).await?;
        Ok(mutation_outcome(&result))
    }

    /// Fast mode (priority service tier) for the session.
    pub async fn set_fast(&self, gateway_id: String, session_id: String, profile: Option<String>, enabled: bool) -> Result<()> {
        // The owner parses a tier word (`agent/fast_mode.py`, `parse_exact_service_tier`); a JSON
        // boolean would read as "true" / "false" and be refused.
        let p = params(json!({"session_id": session_id, "key": "fast", "value": if enabled { "fast" } else { "normal" }}));
        self.call(&gateway_id, "config.set", with_profile(p, &profile)).await.map(|_| ())
    }

    /// The chat's own "Show reasoning" (the session's `show_reasoning`, `config.get`): whether its
    /// turns stream `reasoning.delta`. Unset, the owner answers with what the session launched
    /// with (`gateway/session_busy_controls.py` `show_reasoning_config`).
    pub async fn session_show_reasoning(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<bool> {
        let p = params(json!({"session_id": session_id, "key": "show_reasoning"}));
        let result = self.call(&gateway_id, "config.get", with_profile(p, &profile)).await?;
        Ok(shows_reasoning(&result))
    }

    /// Show or hide the chat's reasoning (`config.set show_reasoning` with its session): the owner
    /// keeps it on the live session, never in settings, so the global `display.show_reasoning`
    /// stays as it is. No `scope`: the owner refuses one for this key. Answers the value read back.
    pub async fn set_session_show_reasoning(&self, gateway_id: String, session_id: String, profile: Option<String>, shown: bool) -> Result<bool> {
        let p = params(json!({"session_id": session_id, "key": "show_reasoning", "value": if shown { "on" } else { "off" }}));
        let result = self.call(&gateway_id, "config.set", with_profile(p, &profile)).await?;
        Ok(shows_reasoning(&result))
    }

    // MARK: Composer

    /// Slash commands for the palette and completion (`commands.catalog`).
    pub async fn commands_catalog(&self, gateway_id: String, session_id: Option<String>, profile: Option<String>) -> Result<Vec<CommandEntry>> {
        let mut p = Params::new();
        if let Some(sid) = session_id {
            p.insert("session_id".into(), json!(sid));
        }
        let result = self.call(&gateway_id, "commands.catalog", with_profile(p, &profile)).await?;
        Ok(parse_commands_catalog(&result))
    }

    pub async fn complete_slash(&self, gateway_id: String, session_id: Option<String>, profile: Option<String>, text: String) -> Result<CompletionResult> {
        let mut p = params(json!({"text": text}));
        if let Some(sid) = session_id {
            p.insert("session_id".into(), json!(sid));
        }
        Ok(completion(&self.call(&gateway_id, "complete.slash", with_profile(p, &profile)).await?))
    }

    pub async fn complete_path(&self, gateway_id: String, session_id: Option<String>, profile: Option<String>, word: String) -> Result<CompletionResult> {
        let mut p = params(json!({"word": word}));
        if let Some(sid) = session_id {
            p.insert("session_id".into(), json!(sid));
        }
        Ok(completion(&self.call(&gateway_id, "complete.path", with_profile(p, &profile)).await?))
    }

    /// Run a slash command. `/model`, `/branch` and `/compress` travel as canonical mutations.
    pub async fn slash_exec(&self, gateway_id: String, session_id: String, profile: Option<String>, command: String) -> Result<SlashOutcome> {
        let p = params(json!({"session_id": session_id, "command": command}));
        let result = self.call(&gateway_id, "slash.exec", with_profile(p, &profile)).await?;
        Ok(SlashOutcome {
            kind: opt_str_field(&result, "type"),
            output: opt_str_field(&result, "output"),
            message: opt_str_field(&result, "message"),
            notice: opt_str_field(&result, "notice"),
            warning: opt_str_field(&result, "warning"),
            confirm_required: result.get("confirm_required").and_then(Value::as_bool) == Some(true),
            target: opt_str_field(&result, "target"),
            display: opt_str_field(&result, "display"),
        })
    }

    // MARK: Attachments

    /// Stage an image (`image.attach_bytes`); send the returned row in `attachments`.
    pub async fn attach_image(&self, gateway_id: String, session_id: String, profile: Option<String>, content_base64: String, filename: String) -> Result<AttachmentResult> {
        let p = params(json!({"session_id": session_id, "content_base64": content_base64, "filename": filename}));
        let result = self.call(&gateway_id, "image.attach_bytes", with_profile(p, &profile)).await?;
        if result.get("attached").and_then(Value::as_bool) != Some(true) {
            return Err(HermesError::Unavailable { message: opt_str_field(&result, "message").unwrap_or_else(|| format!("Could not attach {filename}")) });
        }
        let attachments = opt_str_field(&result, "path")
            .map(|path| vec![PromptAttachment { path, mime: opt_str_field(&result, "mime").unwrap_or_else(|| "image/png".into()) }])
            .unwrap_or_default();
        Ok(AttachmentResult { attachments, ref_text: None, name: opt_str_field(&result, "name").unwrap_or(filename), message: opt_str_field(&result, "message") })
    }

    /// Stage a file (`file.attach` with a `data:` URL); splice the returned `ref_text` into the prompt.
    pub async fn attach_file(&self, gateway_id: String, session_id: String, profile: Option<String>, name: String, data_url: String) -> Result<AttachmentResult> {
        let p = params(json!({"session_id": session_id, "name": name, "data_url": data_url}));
        let result = self.call(&gateway_id, "file.attach", with_profile(p, &profile)).await?;
        if result.get("attached").and_then(Value::as_bool) != Some(true) {
            return Err(HermesError::Unavailable { message: format!("Could not attach {name}") });
        }
        Ok(AttachmentResult { attachments: Vec::new(), ref_text: opt_str_field(&result, "ref_text"), name: opt_str_field(&result, "name").unwrap_or(name), message: None })
    }

    // MARK: REST

    /// GET a gateway REST path (`/api/…`) with the connection's HTTP credential (minted for
    /// `profile` over SSH); JSON text back.
    pub async fn http_get_json(&self, gateway_id: String, path: String, profile: Option<String>) -> Result<String> {
        Ok(self.http(&gateway_id, "GET", &path, profile.as_deref(), None).await?.to_string())
    }

    /// The Telegram forum topic names kept in `profile`'s Hermes settings (`topic_names`). The
    /// request names no profile: a native grant reads the profile it was minted for.
    pub async fn topic_names(&self, gateway_id: String, profile: Option<String>) -> Result<Vec<TopicName>> {
        let config = self.http(&gateway_id, "GET", topic_names::CONFIG_READ_PATH, profile.as_deref(), None).await?;
        Ok(topic_names::topic_names(&topic_names::group_topics(&config)))
    }

    /// `profile`'s cron jobs (`cron_jobs`). A native grant lists jobs, and a job's runs, only for a
    /// profile the request names (`dashboard_auth/native_http.py`).
    pub async fn cron_jobs(&self, gateway_id: String, profile: String) -> Result<Vec<crate::cron_jobs::CronJob>> {
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("profile", &profile).finish();
        let jobs = self.http(&gateway_id, "GET", &format!("/api/cron/jobs?{query}"), Some(&profile), None).await?;
        Ok(crate::cron_jobs::cron_jobs(&jobs))
    }

    /// Do `action` to one of `profile`'s cron jobs; the job afterwards (`None` once deleted). Run
    /// now waits for the run, as desktop does (`api/cron.ts` gives it 24 hours); the gateway
    /// refuses it with 409 while the job already runs.
    pub async fn cron_job_action(&self, gateway_id: String, profile: String, job_id: String, action: crate::cron_jobs::CronJobAction) -> Result<Option<crate::cron_jobs::CronJob>> {
        use crate::cron_jobs::CronJobAction::*;
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("profile", &profile).finish();
        let job = crate::http::path_segment(&job_id)?;
        let (method, path) = match action {
            RunNow => ("POST", format!("/api/cron/jobs/{job}/trigger?{query}")),
            Pause => ("POST", format!("/api/cron/jobs/{job}/pause?{query}")),
            Resume => ("POST", format!("/api/cron/jobs/{job}/resume?{query}")),
            Delete => ("DELETE", format!("/api/cron/jobs/{job}?{query}")),
        };
        let target = self.connection(&gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        let timeout = if action == RunNow { Duration::from_secs(24 * 60 * 60) } else { Duration::from_secs(30) };
        let answer = crate::http::request_json_timed(&target, method, &path, Some(&profile), None, crate::http::DEFAULT_MAX_RESPONSE_BYTES, timeout).await?;
        if action == Delete {
            return Ok(None);
        }
        Ok(crate::cron_jobs::cron_jobs(&serde_json::Value::Array(vec![answer])).into_iter().next())
    }

    /// A job's latest `limit` runs, newest first (`GET /api/cron/jobs/{id}/runs`, at most 100).
    pub async fn cron_job_runs(&self, gateway_id: String, profile: String, job_id: String, limit: u32) -> Result<Vec<crate::cron_jobs::CronRun>> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("profile", &profile)
            .append_pair("limit", &limit.clamp(1, 100).to_string())
            .finish();
        let path = format!("/api/cron/jobs/{}/runs?{query}", crate::http::path_segment(&job_id)?);
        let runs = self.http(&gateway_id, "GET", &path, Some(&profile), None).await?;
        Ok(crate::cron_jobs::cron_runs(&runs))
    }

    /// Name one topic in `profile`'s Hermes settings (a blank name clears it); the names after the
    /// save. The list is read just before it is written back, so a name saved elsewhere meanwhile
    /// is kept unless it is this topic's.
    pub async fn set_topic_name(&self, gateway_id: String, profile: Option<String>, chat_id: String, thread_id: String, name: String) -> Result<Vec<TopicName>> {
        let config = self.http(&gateway_id, "GET", topic_names::CONFIG_READ_PATH, profile.as_deref(), None).await?;
        let updated = topic_names::with_topic_name(&topic_names::group_topics(&config), &chat_id, &thread_id, &name);
        let body = topic_names::config_update(updated.clone());
        self.http(&gateway_id, "PUT", topic_names::CONFIG_WRITE_PATH, profile.as_deref(), Some(body)).await?;
        Ok(topic_names::topic_names(&updated))
    }

    /// `GET /api/sessions/{id}/messages` (desktop's transcript paging): `offset` 0 is the newest
    /// page and each next page is older (`order=latest`, `hermes_state_messages.get_messages`);
    /// rows inside a page are chronological. `next_cursor` is the next (older) page's offset.
    pub async fn rest_session_messages(&self, gateway_id: String, session_id: String, profile: Option<String>, limit: u32, offset: u32) -> Result<TranscriptPage> {
        let limit = limit.max(1);
        let path = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            if let Some(p) = profile.as_ref().filter(|p| !p.is_empty()) {
                query.append_pair("profile", p);
            }
            query.append_pair("limit", &limit.to_string());
            query.append_pair("offset", &offset.to_string());
            query.append_pair("order", "latest");
            format!("/api/sessions/{}/messages?{}", crate::http::path_segment(&session_id)?, query.finish())
        };
        let result = self.http(&gateway_id, "GET", &path, profile.as_deref(), None).await?;
        let messages = events::transcript(result.get("messages"));
        let pagination = result.get("pagination");
        let returned = pagination.and_then(|p| p.get("returned")).and_then(Value::as_u64).unwrap_or(messages.len() as u64);
        let page_limit = pagination.and_then(|p| p.get("limit")).and_then(Value::as_u64).unwrap_or(u64::from(limit));
        let page_offset = pagination.and_then(|p| p.get("offset")).and_then(Value::as_u64).unwrap_or(u64::from(offset));
        let next = (returned > 0 && returned >= page_limit).then(|| (page_offset + returned).to_string());
        Ok(TranscriptPage { messages, next_cursor: next })
    }

    // MARK: Session management

    /// Rename a session. An open session is renamed with `session.title` (a `rename`
    /// mutation at its live revision), as desktop's `renameSessionPreferringRpc` does; a socket
    /// mid-reconnect falls back to the REST edit. Other rows (and clearing a title, which the
    /// RPC refuses) go over REST.
    pub async fn rename_session(&self, gateway_id: String, session_id: String, profile: Option<String>, title: String) -> Result<SessionEditOutcome> {
        let c = self.socket_for_session(&gateway_id, profile.as_deref(), &session_id).await?;
        let title = title.trim().to_owned();
        if !title.is_empty() && c.is_following(&session_id) {
            let p = with_profile(params(json!({"session_id": session_id, "title": title})), &profile);
            match c.call("session.title", p).await {
                Ok(value) => {
                    let mut outcome = edit_outcome(&session_id, &value);
                    outcome.title = outcome.title.or(Some(title));
                    return Ok(outcome);
                }
                Err(e @ HermesError::Refused { .. }) => return Err(e),
                Err(e) if !c.has_rest_credential() => return Err(e),
                Err(e) => tracing::info!(gateway = %gateway_id, "session.title failed ({e}); renaming over REST"),
            }
        }
        let mut outcome = self
            .sidebar_edit(&gateway_id, &session_id, &profile, ("PATCH", json!({"title": title})), ("session.title", params(json!({"session_id": session_id, "title": title}))))
            .await?;
        outcome.title = outcome.title.or(Some(title));
        Ok(outcome)
    }

    /// Archive (or restore) a session. Archiving also unpins it, as desktop's `setSessionArchived`.
    pub async fn set_session_archived(&self, gateway_id: String, session_id: String, profile: Option<String>, archived: bool) -> Result<SessionEditOutcome> {
        let rest = if archived { json!({"archived": true, "pinned": false}) } else { json!({"archived": false}) };
        let socket = params(json!({"session_id": session_id, "archived": archived}));
        let mut outcome = self.sidebar_edit(&gateway_id, &session_id, &profile, ("PATCH", rest), ("session.archive", socket)).await?;
        outcome.archived = outcome.archived.or(Some(archived));
        Ok(outcome)
    }

    /// Pin or unpin a session (the owner's durable "keep" flag, which its auto-archive sweep
    /// honours): `PATCH {pinned}` behind the mutation fence, as desktop's `setSessionPinnedRemote`
    /// (`api/sessions.ts:430`). Desktop has no socket path for it, so neither does this.
    pub async fn set_session_pinned(&self, gateway_id: String, session_id: String, profile: Option<String>, pinned: bool) -> Result<SessionEditOutcome> {
        self.flag_edit(&gateway_id, &session_id, &profile, json!({"pinned": pinned})).await
    }

    /// Mark a session unread (or read): `PATCH {unread}` moves the owner's read watermark
    /// (`SessionDB.set_session_read`), as desktop's `setSessionUnreadRemote` (`api/sessions.ts:434`).
    pub async fn set_session_unread(&self, gateway_id: String, session_id: String, profile: Option<String>, unread: bool) -> Result<SessionEditOutcome> {
        self.flag_edit(&gateway_id, &session_id, &profile, json!({"unread": unread})).await
    }

    /// Every archived session of one profile, newest activity first: desktop's Settings →
    /// Sessions list (`store/sidebar-archive.ts:38-72` `listEveryArchivedSession`), which pages
    /// `GET /api/profiles/sessions?archived=only` 500 rows at a time until a page brings nothing
    /// new. Per profile here, as a native-http grant reads only the profile it names. The route
    /// back-fills pinned rows that are not archived after each window (`profiles.py:438-443`);
    /// desktop keeps them in its list, this keeps only archived rows (a pinned live chat has
    /// nothing to restore).
    pub async fn archived_sessions(&self, gateway_id: String, profile: String) -> Result<Vec<SessionSummary>> {
        if !self.connection(&gateway_id)?.has_rest_credential() {
            return Err(HermesError::Unavailable { message: REST_ONLY.into() });
        }
        let mut out: Vec<SessionSummary> = Vec::new();
        let mut offset = 0u32;
        loop {
            let path = format!(
                "/api/profiles/sessions?{}",
                url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("limit", &ARCHIVED_PAGE_SIZE.to_string())
                    .append_pair("offset", &offset.to_string())
                    .append_pair("min_messages", "0")
                    .append_pair("archived", "only")
                    .append_pair("order", "recent")
                    .append_pair("profile", &profile)
                    .finish()
            );
            let page = self.http_limited(&gateway_id, "GET", &path, Some(&profile), None, ARCHIVED_RESPONSE_MAX_BYTES).await?;
            // An unreadable store answers 200 with no rows and an `errors` entry (`profiles.py:420-448`).
            profile_list_failure(&page, &profile)?;
            let total = page.get("total").and_then(Value::as_u64).unwrap_or(0);
            let rows = events::session_list(&page, &profile);
            let before = out.iter().filter(|r| r.archived).count();
            let fetched = rows.len();
            for row in rows {
                if !out.iter().any(|r| r.session_id == row.session_id) {
                    out.push(row);
                }
            }
            let archived = out.iter().filter(|r| r.archived).count();
            offset += ARCHIVED_PAGE_SIZE;
            if fetched == 0 || archived as u64 >= total || (u64::from(offset) >= total && archived == before) {
                out.retain(|r| r.archived);
                return Ok(out);
            }
        }
    }

    /// A session as desktop's "Export" writes it (`lib/session-export.ts:29-58`): every stored
    /// message (`getAllSessionMessages`, `api/sessions.ts:671-716`: pages of 500, oldest first,
    /// compacted rows included, at most 32 000 000 characters of rows), wrapped as
    /// `{exported_at, session_id, title, session, message_count, messages}` and pretty-printed with
    /// two spaces. Returns the file's suggested name and its JSON text.
    pub async fn export_session(&self, gateway_id: String, session_id: String, profile: Option<String>, title: Option<String>) -> Result<SessionExport> {
        if !self.connection(&gateway_id)?.has_rest_credential() {
            return Err(HermesError::Unavailable { message: REST_ONLY.into() });
        }
        let mut messages: Vec<Value> = Vec::new();
        let mut chars = 0usize;
        let mut offset = 0usize;
        loop {
            let path = {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                if let Some(p) = profile.as_ref().filter(|p| !p.is_empty()) {
                    query.append_pair("profile", p);
                }
                query.append_pair("limit", &EXPORT_PAGE_SIZE.to_string());
                query.append_pair("offset", &offset.to_string());
                query.append_pair("order", "oldest");
                query.append_pair("include_compacted", "true");
                format!("/api/sessions/{}/messages?{}", crate::http::path_segment(&session_id)?, query.finish())
            };
            let page = self.http_limited(&gateway_id, "GET", &path, profile.as_deref(), None, EXPORT_PAGE_MAX_BYTES).await?;
            let rows = page.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            chars += Value::Array(rows.clone()).to_string().chars().count();
            if chars > EXPORT_MAX_JSON_CHARS {
                return Err(HermesError::Unavailable {
                    message: "This session's transcript is too large to export here; use the gateway's web dashboard export.".into(),
                });
            }
            let limit = page.get("pagination").and_then(|p| p.get("limit")).and_then(Value::as_u64);
            let count = rows.len();
            messages.extend(rows);
            // A backend that ignores paging returns the whole transcript (no `pagination`).
            match limit {
                Some(limit) if count > 0 && count as u64 >= limit => offset += count,
                _ => break,
            }
        }
        let payload = json!({
            "exported_at": iso_utc_now(),
            "session_id": session_id,
            "title": title,
            "session": Value::Null,
            "message_count": messages.len(),
            "messages": messages,
        });
        Ok(SessionExport {
            filename: session_export_filename(&session_id, title.as_deref()),
            json: serde_json::to_string_pretty(&payload)?,
        })
    }

    /// Delete a session for good (`DELETE /api/sessions/{id}`; the owner retires its whole
    /// compression lineage). An already-absent session is a success (`already_absent`): the
    /// owner's own `not_found` (its mutation snapshot, or the attach before a socket delete) says
    /// so, as its DELETE route answers for an absent row (`web_routers/sessions.py`).
    pub async fn delete_session(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<SessionEditOutcome> {
        let socket = params(json!({"session_id": session_id}));
        match self.sidebar_edit(&gateway_id, &session_id, &profile, ("DELETE", json!({})), ("session.delete", socket)).await {
            Err(HermesError::Refused { reason, .. }) if reason == "not_found" => Ok(SessionEditOutcome {
                session_id: session_id.clone(),
                revision: None,
                title: None,
                archived: None,
                deleted_ids: vec![session_id],
                already_absent: true,
            }),
            outcome => outcome,
        }
    }

    /// Branch a session into a new one (`session.mutate branch`). `through_message_id` keeps the
    /// rows up to that durable message; `None` copies the whole active transcript.
    pub async fn branch_session(&self, gateway_id: String, session_id: String, profile: Option<String>, through_message_id: Option<i64>, title: Option<String>) -> Result<BranchOutcome> {
        let mut p = params(json!({"session_id": session_id}));
        if let Some(through) = through_message_id {
            p.insert("through_message_id".into(), json!(through));
        }
        if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
            p.insert("title".into(), json!(title));
        }
        let value = self.socket_edit(&gateway_id, &session_id, "session.branch", with_profile(p, &profile)).await?;
        let branched = opt_str_field(&value, "branched_session_id")
            .ok_or_else(|| HermesError::Protocol { message: "The gateway did not name the branched session".into() })?;
        Ok(BranchOutcome {
            parent_session_id: session_id,
            session_id: branched,
            title: opt_str_field(&value, "title"),
            copied_messages: value.get("copied_messages").and_then(Value::as_u64).map(|n| n as u32),
        })
    }

    /// Compress the session's context (`session.mutate compress`, optionally around a focus).
    pub async fn compress_session(&self, gateway_id: String, session_id: String, profile: Option<String>, focus: Option<String>) -> Result<CompressOutcome> {
        let mut p = params(json!({"session_id": session_id}));
        if let Some(focus) = focus.filter(|f| !f.trim().is_empty()) {
            p.insert("focus_topic".into(), json!(focus));
        }
        let value = self.socket_edit(&gateway_id, &session_id, "session.compress", with_profile(p, &profile)).await?;
        Ok(CompressOutcome {
            session_id: opt_str_field(&value, "session_id").unwrap_or(session_id),
            target_session_id: opt_str_field(&value, "target_session_id"),
            status: opt_str_field(&value, "status"),
            message_count: value.get("message_count").and_then(Value::as_u64).map(|n| n as u32),
            lines: str_list(value.get("lines")),
        })
    }

    /// Rewind the session to just before a durable user message (`session.mutate rewind`): that
    /// turn and everything after it are removed.
    pub async fn rewind_session(&self, gateway_id: String, session_id: String, profile: Option<String>, target_message_id: i64) -> Result<RewindOutcome> {
        let p = params(json!({"session_id": session_id, "target_message_id": target_message_id}));
        let value = self.socket_edit(&gateway_id, &session_id, "session.rewind", with_profile(p, &profile)).await?;
        Ok(rewind_outcome(&value))
    }

    /// Undo the last `turns` user turns (desktop's `/undo`). A previous undo whose reply was lost is
    /// re-sent first (the owner answers it with its original receipt); otherwise the target is the
    /// `turns`-th newest user turn of a fresh snapshot.
    pub async fn undo_turns(&self, gateway_id: String, session_id: String, profile: Option<String>, turns: u32) -> Result<RewindOutcome> {
        let c = self.socket_for_session(&gateway_id, profile.as_deref(), &session_id).await?;
        let route = profile.clone().filter(|p| !p.is_empty());
        if c.retains_derived_rewind(&session_id, route.as_deref()) {
            let p = with_profile(params(json!({"session_id": session_id, "derived_target": true})), &profile);
            return Ok(rewind_outcome(&self.socket_edit(&gateway_id, &session_id, "session.rewind", p).await?));
        }
        c.begin_edit(&session_id);
        let snapshot = match c.call("session.resume", with_profile(params(json!({"session_id": session_id})), &profile)).await {
            Ok(snapshot) => snapshot,
            Err(e) => {
                Self::finish_edit(&c, &session_id).await;
                return Err(e);
            }
        };
        let turns_back = turns.max(1) as usize;
        let users: Vec<&Value> = snapshot.get("messages").and_then(Value::as_array).map(|rows| rows.iter().filter(|r| is_user_turn(r)).collect()).unwrap_or_default();
        let Some(target) = users.len().checked_sub(turns_back).map(|i| users[i]) else {
            Self::finish_edit(&c, &session_id).await;
            return Ok(RewindOutcome { status: "nothing".into(), rewound_count: 0, target_text: None, target_message_id: None });
        };
        let row_id = target.get("row_id").and_then(Value::as_i64).unwrap_or_default();
        let text = content_text(target.get("content").or_else(|| target.get("text")));
        let p = with_profile(params(json!({"session_id": session_id, "target_message_id": row_id, "derived_target": true})), &profile);
        let outcome = c.call("session.rewind", p).await;
        Self::finish_edit(&c, &session_id).await;
        let mut outcome = rewind_outcome(&outcome?);
        outcome.target_text = outcome.target_text.or(text);
        outcome.target_message_id = outcome.target_message_id.or(Some(row_id));
        Ok(outcome)
    }

    /// Move a session to a project folder (`session.mutate workspace`; refused mid-turn).
    pub async fn move_session_to_folder(&self, gateway_id: String, session_id: String, profile: Option<String>, cwd: String) -> Result<String> {
        let p = with_profile(params(json!({"session_id": session_id, "cwd": cwd})), &profile);
        let value = self.socket_edit(&gateway_id, &session_id, "session.workspace.move", p).await?;
        Ok(opt_str_field(&value, "cwd").unwrap_or(cwd))
    }

    /// Full-text search of one profile's sessions (`GET /api/sessions/search`: ids, titles and
    /// message content, deduped by compression lineage).
    pub async fn search_sessions(&self, gateway_id: String, profile: Option<String>, query: String, limit: u32) -> Result<Vec<SessionSearchHit>> {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        if !self.connection(&gateway_id)?.has_rest_credential() {
            return Err(HermesError::Unavailable {
                message: "Search reads the gateway's REST API, and this gateway's credential (a ticket) gives none.".into(),
            });
        }
        let profile = profile.filter(|p| !p.trim().is_empty());
        let path = {
            let mut q = url::form_urlencoded::Serializer::new(String::new());
            q.append_pair("q", &query);
            q.append_pair("limit", &limit.clamp(1, 100).to_string());
            if let Some(p) = &profile {
                q.append_pair("profile", p);
            }
            format!("/api/sessions/search?{}", q.finish())
        };
        let result = self.http(&gateway_id, "GET", &path, profile.as_deref(), None).await?;
        let rows = result.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(SessionSearchHit {
                    session_id: opt_str_field(row, "session_id")?,
                    profile: opt_str_field(row, "profile").or_else(|| profile.clone()).unwrap_or_else(|| "default".into()),
                    title: opt_str_field(row, "title").filter(|t| !t.is_empty()),
                    snippet: str_field(row, "snippet"),
                    role: opt_str_field(row, "role"),
                    last_active: opt_u64(row, "last_active"),
                    started_at: opt_u64(row, "started_at").or_else(|| opt_u64(row, "session_started")),
                    model: opt_str_field(row, "model"),
                    source: opt_str_field(row, "source"),
                    message_count: opt_u64(row, "message_count").unwrap_or(0) as u32,
                    archived: row.get("archived").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect())
    }

    // MARK: Context & usage

    /// What fills an open session's context window (`session.context_breakdown`).
    pub async fn context_breakdown(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<ContextBreakdown> {
        let p = with_profile(params(json!({"session_id": session_id})), &profile);
        let v = self.call(&gateway_id, "session.context_breakdown", p).await?;
        let categories = v
            .get("categories")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|c| {
                        Some(ContextCategory {
                            id: opt_str_field(c, "id")?,
                            label: str_field(c, "label"),
                            color: context_swatch(&str_field(c, "color")),
                            tokens: opt_u64(c, "tokens").unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let files = v
            .get("context_files")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|f| ContextFile {
                        label: str_field(f, "label"),
                        path: str_field(f, "path"),
                        est_tokens: opt_u64(f, "est_tokens").unwrap_or(0),
                        loaded: f.get("loaded").and_then(Value::as_bool).unwrap_or(false),
                        status: str_field(f, "status"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ContextBreakdown {
            categories,
            context_used: opt_u64(&v, "context_used").unwrap_or(0),
            context_max: opt_u64(&v, "context_max").unwrap_or(0),
            context_percent: opt_u64(&v, "context_percent").unwrap_or(0).min(100) as u32,
            estimated_total: opt_u64(&v, "estimated_total").unwrap_or(0),
            context_estimated: v.get("context_estimated").and_then(Value::as_bool).unwrap_or(false),
            context_source: str_field(&v, "context_source"),
            model: str_field(&v, "model"),
            files,
        })
    }

    /// The profile's plan / top-up usage (`usage.bars`); `available == false` when there is none.
    pub async fn usage_bars(&self, gateway_id: String, profile: Option<String>) -> Result<UsageBars> {
        let mut p = Params::new();
        if let Some(profile) = profile.filter(|p| !p.is_empty()) {
            p.insert("profile".into(), json!(profile));
        }
        let v = self.call(&gateway_id, "usage.bars", p).await?;
        Ok(UsageBars {
            available: v.get("available").and_then(Value::as_bool).unwrap_or(false),
            status: opt_str_field(&v, "status"),
            plan_name: opt_str_field(&v, "plan_name"),
            renews_display: opt_str_field(&v, "renews_display"),
            total_spendable_display: opt_str_field(&v, "total_spendable_display"),
            plan_bar: usage_bar(v.get("plan_bar")),
            topup_bar: usage_bar(v.get("topup_bar")),
        })
    }

    // MARK: Projects

    /// The profile's projects with the sessions each holds (`projects.tree`).
    pub async fn project_tree(&self, gateway_id: String, profile: Option<String>) -> Result<ProjectTree> {
        let v = self.call(&gateway_id, "projects.tree", project_params(json!({"preview_limit": 0}), &profile)).await?;
        let projects = v
            .get("projects")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|n| {
                        Some(ProjectNode {
                            id: opt_str_field(n, "id")?,
                            label: str_field(n, "label"),
                            path: opt_str_field(n, "path"),
                            color: opt_str_field(n, "color").filter(|c| !c.is_empty()),
                            icon: opt_str_field(n, "icon").filter(|c| !c.is_empty()),
                            is_auto: n.get("isAuto").and_then(Value::as_bool).unwrap_or(false),
                            is_no_project: n.get("isNoProject").and_then(Value::as_bool).unwrap_or(false),
                            session_count: opt_u64(n, "sessionCount").unwrap_or(0) as u32,
                            last_active: opt_u64(n, "lastActive").filter(|t| *t > 0),
                            session_ids: str_list(n.get("sessionIds")),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ProjectTree { projects, active_id: opt_str_field(&v, "active_id") })
    }

    /// One page of a project's own chats, newest first (`projects.project_sessions` in its paged
    /// mode: `limit`, default 25, and the previous page's `cursor`). Every lane of the project is
    /// read, so a chat the recents feed leaves out is listed too. The apps decide which read to
    /// send with [`crate::project_list_refresh`] and its siblings.
    ///
    /// `Unsupported` when the gateway cannot page them (no such method, or older than its paged
    /// mode): the app then groups the recents feed as before. That answer is remembered for the
    /// gateway until an explicit connect, as the other backend capabilities are. `CursorRefused`
    /// when the owner refuses the cursor (`InvalidCursorError`, answered 5063).
    pub async fn project_sessions(
        &self,
        gateway_id: String,
        profile: Option<String>,
        project_id: String,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> Result<ProjectSessionsRead> {
        if self.no_project_sessions.lock().unwrap_or_else(|e| e.into_inner()).contains(&gateway_id) {
            return Ok(ProjectSessionsRead::Unsupported);
        }
        // The owner clamps a page to 1..200 (`project_tree_paging.py` `clamp_page_size`).
        let limit = limit.unwrap_or(PROJECT_SESSIONS_PAGE).clamp(1, PROJECT_SESSIONS_MAX_PAGE);
        let cursor = cursor.filter(|c| !c.trim().is_empty());
        let mut p = json!({"project_id": project_id, "limit": limit});
        if let Some(cursor) = &cursor {
            p["cursor"] = json!(cursor);
        }
        match self.call(&gateway_id, "projects.project_sessions", project_params(p, &profile)).await {
            Ok(v) => Ok(ProjectSessionsRead::Page { page: project_sessions_page(&v, profile.as_deref().unwrap_or("default")) }),
            Err(e) if project_sessions_unsupported(&e) => {
                self.no_project_sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(gateway_id);
                Ok(ProjectSessionsRead::Unsupported)
            }
            // `handle_project_sessions_paged`: a malformed cursor, or one of another project.
            Err(HermesError::Rpc { code: 5063, .. }) if cursor.is_some() => Ok(ProjectSessionsRead::CursorRefused),
            Err(e) => Err(e),
        }
    }

    /// Git repos on the gateway host (`projects.discover_repos`). `scan` asks the host to walk its
    /// scan roots itself; without it the answer comes from the host's cache and past chats.
    pub async fn discover_repos(&self, gateway_id: String, profile: Option<String>, scan: bool) -> Result<RepoDiscovery> {
        let v = self.call(&gateway_id, "projects.discover_repos", project_params(json!({"scan": scan}), &profile)).await?;
        let repos = v
            .get("repos")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| {
                        Some(DiscoveredRepo {
                            root: opt_str_field(r, "root").filter(|s| !s.is_empty())?,
                            label: str_field(r, "label"),
                            sessions: opt_u64(r, "sessions").unwrap_or(0) as u32,
                            last_active: opt_u64(r, "last_active").filter(|t| *t > 0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let scan_enabled = v.get("discovery_policy").and_then(|d| d.get("enabled")).and_then(Value::as_bool);
        Ok(RepoDiscovery { repos, scan_enabled })
    }

    /// Create a project rooted at a folder on the gateway host (`projects.create`); `make_active`
    /// also selects it.
    pub async fn create_project(&self, gateway_id: String, profile: Option<String>, name: String, folder: Option<String>, make_active: bool) -> Result<Option<ProjectInfo>> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(HermesError::InvalidConfig { message: "A project needs a name".into() });
        }
        let folder = folder.map(|f| f.trim().to_owned()).filter(|f| !f.is_empty());
        let mut p = json!({"name": name, "folders": folder.iter().collect::<Vec<_>>(), "use": make_active});
        if let Some(folder) = &folder {
            p["primary_path"] = json!(folder);
        }
        Ok(project_info(&self.call(&gateway_id, "projects.create", project_params(p, &profile)).await?))
    }

    /// Rename a stored project (`projects.update`).
    pub async fn rename_project(&self, gateway_id: String, profile: Option<String>, project_id: String, name: String) -> Result<Option<ProjectInfo>> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(HermesError::InvalidConfig { message: "A project needs a name".into() });
        }
        Ok(project_info(&self.call(&gateway_id, "projects.update", project_params(json!({"id": project_id, "name": name}), &profile)).await?))
    }

    /// Add a folder on the gateway host to a project (`projects.add_folder`).
    pub async fn add_project_folder(&self, gateway_id: String, profile: Option<String>, project_id: String, path: String, primary: bool) -> Result<Option<ProjectInfo>> {
        let path = path.trim().to_owned();
        if path.is_empty() {
            return Err(HermesError::InvalidConfig { message: "Enter a folder path on the gateway host".into() });
        }
        let p = json!({"id": project_id, "path": path, "is_primary": primary});
        Ok(project_info(&self.call(&gateway_id, "projects.add_folder", project_params(p, &profile)).await?))
    }

    /// Delete a stored project (`projects.delete`); its sessions stay, outside any project.
    pub async fn delete_project(&self, gateway_id: String, profile: Option<String>, project_id: String) -> Result<()> {
        self.call(&gateway_id, "projects.delete", project_params(json!({"id": project_id}), &profile)).await.map(|_| ())
    }

    /// Every stored project of the profile, archived ones included (`projects.list`): the folders
    /// and archive state the tree does not carry.
    pub async fn list_projects(&self, gateway_id: String, profile: Option<String>) -> Result<Vec<ProjectInfo>> {
        Ok(project_rows(&self.call(&gateway_id, "projects.list", project_params(json!({}), &profile)).await?))
    }

    /// Take a folder out of a project (`projects.remove_folder`); when it was the primary one,
    /// the owner promotes the oldest remaining folder (`projects_db.remove_folder`).
    pub async fn remove_project_folder(&self, gateway_id: String, profile: Option<String>, project_id: String, path: String) -> Result<Option<ProjectInfo>> {
        let p = json!({"id": project_id, "path": path});
        Ok(project_info(&self.call(&gateway_id, "projects.remove_folder", project_params(p, &profile)).await?))
    }

    /// Make one of a project's folders its primary (root) folder (`projects.set_primary`).
    pub async fn set_project_primary_folder(&self, gateway_id: String, profile: Option<String>, project_id: String, path: String) -> Result<Option<ProjectInfo>> {
        let p = json!({"id": project_id, "path": path});
        Ok(project_info(&self.call(&gateway_id, "projects.set_primary", project_params(p, &profile)).await?))
    }

    /// Archive a project (it leaves the tree; its sessions stay) or restore it (`projects.archive`,
    /// `restore`). Returns every project afterwards, archived included.
    pub async fn set_project_archived(&self, gateway_id: String, profile: Option<String>, project_id: String, archived: bool) -> Result<Vec<ProjectInfo>> {
        let mut p = json!({"id": project_id});
        if !archived {
            p["restore"] = json!(true);
        }
        Ok(project_rows(&self.call(&gateway_id, "projects.archive", project_params(p, &profile)).await?))
    }

    /// Select the profile's active project (`None` clears it); returns the owner's active id.
    pub async fn set_active_project(&self, gateway_id: String, profile: Option<String>, project_id: Option<String>) -> Result<Option<String>> {
        let v = self.call(&gateway_id, "projects.set_active", project_params(json!({"id": project_id}), &profile)).await?;
        Ok(opt_str_field(&v, "active_id"))
    }
}

/// Project calls name their profile explicitly (desktop's `projectParams`), `default` included: on
/// a gateway launched in a named profile, an omitted profile would read the launch profile's.
fn project_params(v: Value, profile: &Option<String>) -> Params {
    let mut p = params(v);
    if let Some(profile) = profile.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        p.insert("profile".into(), json!(profile));
    }
    p
}

/// A `projects.project_sessions` reply as one page: the rows of every repo's lanes, each chat
/// once, newest first by `(last_active, id)` as the owner pages them (`project_tree.py`
/// `session_order_key`). The pinned or running chats the owner shelves from later pages
/// (`shelfSessions`) are left for those pages: a list keeps last-activity order without gaps, and
/// the recents feed marks a running chat in its place. A project the owner no longer has
/// (`project: null`) is an empty page.
fn project_sessions_page(v: &Value, profile: &str) -> ProjectSessionsPage {
    let node = v.get("project").filter(|n| n.is_object());
    let lanes = node
        .and_then(|n| n.get("repos"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|repo| repo.get("groups").and_then(Value::as_array).into_iter().flatten())
        .flat_map(|lane| lane.get("sessions").and_then(Value::as_array).into_iter().flatten());
    let mut seen = HashSet::new();
    let rows: Vec<Value> = lanes
        .filter(|row| opt_str_field(row, "id").is_some_and(|id| seen.insert(id)))
        .map(|row| {
            let mut row = row.clone();
            // The paged reply marks a chat whose turn is running now (`_copy_session_row`, from
            // the owner's turn leases); the unpaged one never does.
            row["running"] = json!(row.get("is_active").and_then(Value::as_bool).unwrap_or(false));
            row
        })
        .collect();
    let mut sessions = events::session_list(&json!({"sessions": rows}), profile);
    for session in &mut sessions {
        // `ended` marks a messaging chat its platform moved on from; a project holds the app's own
        // chats (`_PROJECT_TREE_EXCLUDED_SOURCES`), which the socket feed never marks ended.
        session.ended = false;
    }
    sessions.sort_by(|a, b| (b.updated_at, &b.session_id).cmp(&(a.updated_at, &a.session_id)));
    let next_cursor = node.and_then(|n| opt_str_field(n, "nextCursor")).filter(|c| !c.is_empty());
    let has_more = node.and_then(|n| n.get("hasMore")).and_then(Value::as_bool) == Some(true) && next_cursor.is_some();
    ProjectSessionsPage { sessions, next_cursor: has_more.then_some(next_cursor).flatten(), has_more }
}

struct DisconnectOnDrop(Arc<HermesClient>);
impl Drop for DisconnectOnDrop {
    fn drop(&mut self) {
        self.0.disconnect_all();
    }
}

async fn probe_on_client(
    client: Arc<HermesClient>,
    id: String,
    ms: u64,
    timeout_error: impl FnOnce() -> HermesError,
) -> Result<u64> {
    let _guard = DisconnectOnDrop(client.clone());
    let mut policy = ConnectionPolicy { auto_reconnect: false, ..ConnectionPolicy::default() };
    policy.request_timeout_ms = ms;
    policy.ready_timeout_ms = ms;
    client.set_connection_policy(policy);
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_millis(ms), client.connect(id.clone()))
        .await
        .map_err(|_| timeout_error())??;
    if !client.ping(id).await? {
        return Err(HermesError::Protocol { message: "ping was not answered".into() });
    }
    Ok(started.elapsed().as_millis() as u64)
}

impl HermesClient {
    async fn probe_p2p_gateway_inner(&self, mut probe: GatewayConfig, ms: u64) -> Result<u64> {
        let started = std::time::Instant::now();
        if let Ok(conn) = self.connection(&probe.id) {
            if conn.is_open() {
                match tokio::time::timeout(Duration::from_millis(ms), self.ping(probe.id.clone())).await {
                    Ok(Ok(true)) => return Ok(started.elapsed().as_millis() as u64),
                    Ok(Ok(false)) => return Err(HermesError::Protocol { message: "ping was not answered".into() }),
                    Ok(Err(HermesError::NotConnected)) => {}
                    Ok(Err(err)) if conn.is_open() => return Err(err),
                    Ok(Err(_)) => {}
                    Err(_) => {
                        return Err(HermesError::P2p {
                            kind: crate::p2p::P2pDialErrorKind::Timeout,
                            message: "Timed out checking the live P2P gateway connection.".into(),
                        });
                    }
                }
            }
        }
        let temp_manager = MultiGatewayManager::in_memory_with_p2p_key_store(self.manager.p2p_key_store_handle());
        probe.id = format!("p2p-probe-{}", uuid::Uuid::new_v4());
        if probe.name.trim().is_empty() { probe.name = "probe".into(); }
        probe.is_active = true;
        probe.paused = false;
        let id = probe.id.clone();
        temp_manager.add_gateway(probe)?;
        let temp_client = Self::new_with_p2p_hub(temp_manager, self.p2p_hub.clone());
        probe_on_client(temp_client, id, ms, || HermesError::P2p {
            kind: crate::p2p::P2pDialErrorKind::Timeout,
            message: "Timed out connecting to server over P2P — check your network or whether UDP is blocked.".into(),
        })
        .await
    }
}

/// Sign in to a password-protected Direct gateway (in-app PKCE), store the session in secure
/// storage, add or update the gateway only on success, and retire any prior connection.
#[uniffi::export(async_runtime = "tokio")]
pub async fn sign_in_gateway(client: Arc<HermesClient>, gateway: GatewayConfig, username: String, password: String) -> Result<GatewayConfig> {
    let (username, password) = crate::native_auth::validate_credentials(username, password)?;
    let _ = client.manager.require_session_store()?;
    let (draft, base) = client.manager.prepare_password_draft(gateway)?;
    let session = Box::pin(crate::native_auth::password_login(
        &base, draft.pinned_ca_pem.as_deref(), &username, &password, crate::native_auth::DEFAULT_AUTH_TIMEOUT,
    )).await?;
    // Evict any prior connection BEFORE saving so no old-host connection reads new tokens or replays subscriptions.
    client.evict_connection(&draft.id);
    let mgr = client.manager.clone();
    crate::native_auth::spawn_storage(move || mgr.save_signed_in_gateway(draft, username, &session)).await?
}

/// Local sign-out: disconnect `gateway_id`, delete its stored password session, and keep its
/// gateway config and `auth_username` (no auto-redial).
#[uniffi::export(async_runtime = "tokio")]
pub async fn sign_out_gateway(client: Arc<HermesClient>, gateway_id: String) -> Result<()> {
    client.evict_connection(&gateway_id);
    let mgr = client.manager.clone();
    crate::native_auth::spawn_storage(move || mgr.sign_out_gateway_session(&gateway_id)).await?
}

/// Probe a Direct password gateway with typed, unsaved credentials: runs in-app PKCE sign-in,
/// mints a WS ticket, dials `/api/ws`, and pings — with ephemeral, never-stored tokens (D10).
#[uniffi::export(async_runtime = "tokio")]
pub async fn probe_password_gateway(mut gateway: GatewayConfig, username: String, password: String, timeout_ms: u64) -> Result<u64> {
    if gateway.paused { return Err(crate::error::gateway_paused_error()); }
    let (username, password) = crate::native_auth::validate_credentials(username, password)?;
    if gateway.id.is_empty() { gateway.id = "probe".into(); }
    if gateway.name.trim().is_empty() { gateway.name = "probe".into(); }
    if gateway.operator_name.trim().is_empty() { gateway.operator_name = "probe".into(); }
    gateway.is_active = true;
    let temp = MultiGatewayManager::in_memory_with_p2p_key_store(Some(Arc::new(crate::native_auth::EphemeralSessionStore::default())));
    let (draft, base) = temp.prepare_password_draft(gateway)?;
    let (started, deadline) = (std::time::Instant::now(), Duration::from_millis(timeout_ms.max(1)));
    let session = tokio::time::timeout(
        deadline, Box::pin(crate::native_auth::password_login(&base, draft.pinned_ca_pem.as_deref(), &username, &password, deadline)),
    ).await.map_err(|_| HermesError::Timeout { method: "connect".into() })??;
    let id = draft.id.clone();
    temp.write_gateway_session(&id, &session)?;
    temp.add_gateway(draft)?;
    let rem = deadline.saturating_sub(started.elapsed()).max(Duration::from_millis(1)).as_millis() as u64;
    Box::pin(probe_on_client(HermesClient::new(temp), id, rem, || HermesError::Timeout { method: "connect".into() })).await?;
    Ok(started.elapsed().as_millis() as u64)
}

/// Probe `gateway` without touching the app's connections: connect on a private client, `ping`,
/// disconnect. Returns the round-trip in milliseconds. (Direct gateways only; the app probes SSH
/// gateways through their own tunnel.)
#[uniffi::export(async_runtime = "tokio")]
pub async fn probe_gateway(mut gateway: GatewayConfig, timeout_ms: u64) -> Result<u64> {
    if gateway.paused {
        return Err(crate::error::gateway_paused_error());
    }
    if gateway.credential_is_password() {
        let name = if gateway.name.trim().is_empty() { "this gateway" } else { gateway.name.as_str() };
        return Err(crate::native_auth::sign_in_required(name));
    }
    let manager = MultiGatewayManager::in_memory();
    if gateway.id.is_empty() { gateway.id = "probe".into(); }
    if gateway.name.trim().is_empty() { gateway.name = "probe".into(); }
    gateway.is_active = true;
    let id = gateway.id.clone();
    manager.add_gateway(gateway)?;
    probe_on_client(HermesClient::new(manager), id, timeout_ms.max(1), || HermesError::Timeout {
        method: "connect".into(),
    })
    .await
}

/// Like `probe_gateway`, but if `gateway.auth_token` is `None` (store mode) it reads the
/// stored credential from `manager` without exposing it across FFI. For saved password gateways,
/// reuses the stored session (refreshing if needed) ONLY when the draft's normalized origin, base
/// prefix, and pinned CA still match the saved gateway (D10).
#[uniffi::export(async_runtime = "tokio")]
pub async fn probe_gateway_in_manager(
    manager: Arc<MultiGatewayManager>,
    mut gateway: GatewayConfig,
    timeout_ms: u64,
) -> Result<u64> {
    if gateway.paused {
        return Err(crate::error::gateway_paused_error());
    }
    if gateway.credential_is_password() {
        let _saved = (!gateway.id.is_empty()).then(|| manager.gateway_without_credentials(&gateway.id)).flatten()
            .filter(|s| s.credential_is_password() && crate::native_auth::same_password_target(s, &gateway))
            .ok_or_else(|| HermesError::Refused { reason: "sign_in_required".into(), message: "Enter your username and password to test this connection.".into() })?;
        let (id, pause_gen, mgr) = (gateway.id.clone(), manager.pause_token(&gateway.id)?, manager.clone());
        return Box::pin(manager.run_until_paused(&gateway.id, &pause_gen, async move {
            Box::pin(probe_on_client(HermesClient::new(mgr), id, timeout_ms.max(1), || HermesError::Timeout { method: "connect".into() })).await
        })).await;
    }
    if gateway.id.is_empty() {
        return probe_gateway(gateway, timeout_ms).await;
    }
    let id = gateway.id.clone();
    let pause_gen = manager.pause_token(&id)?;
    let mgr = manager.clone();
    let probe_id = id.clone();
    manager
        .run_until_paused(&id, &pause_gen, async move {
            if gateway.credential().is_none() {
                gateway.auth_token = tokio::task::spawn_blocking(move || mgr.resolve_gateway_credential(&probe_id))
                    .await
                    .ok()
                    .flatten();
            }
            probe_gateway(gateway, timeout_ms).await
        })
        .await
}

/// A context category's colour as `#rrggbb`. The gateway names its web client's CSS variables
/// (`var(--context-usage-tools)`, defined in the upstream desktop's `styles.css` from theme colours);
/// the native apps cannot read those, so each known name gets a fixed colour near the upstream one.
/// Anything else passes through.
fn context_swatch(color: &str) -> String {
    let swatch = match color.trim() {
        "var(--context-usage-system)" => "#8e8e93",
        "var(--context-usage-tools)" => "#af52de",
        "var(--context-usage-rules)" => "#34c759",
        "var(--context-usage-skills)" => "#ffcc00",
        "var(--context-usage-mcp)" => "#d94a8c",
        "var(--context-usage-subagents)" => "#3a9bdc",
        "var(--context-usage-memory)" => "#ff9f0a",
        "var(--context-usage-conversation)" => "#32ade6",
        other => other,
    };
    swatch.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row as a live gateway sends it (`methods_projects._project_tree_row` + `stamp_profile`).
    fn tree_row(id: &str, title: &str, last_active: f64, ended_at: Option<f64>, is_active: bool) -> Value {
        json!({"id": id, "_lineage_root_id": null, "_lineage_ids": null, "parent_session_id": null, "_reset_from": null,
            "_branched_from": null, "title": title, "title_source": "llm", "preview": "a preview", "started_at": last_active - 100.0,
            "ended_at": ended_at, "last_active": last_active, "source": "local", "archived": false, "pinned": false,
            "message_count": 12, "tool_call_count": 3, "input_tokens": 1, "output_tokens": 2, "actual_cost_usd": null,
            "estimated_cost_usd": 0.5, "model": "a-model", "is_active": is_active, "cwd": "/srv/app", "git_branch": null,
            "git_repo_root": "/srv/app", "project_id": null, "profile": "work"})
    }

    /// The shape of a live paged reply (`project_tree_paging.slice_project_page`): rows in two
    /// lanes, `hasMore` / `nextCursor`, and a running chat shelved from a later page.
    #[test]
    fn a_project_sessions_reply_reads_every_lane_and_leaves_the_shelf_to_its_page() {
        let lane = |id: &str, sessions: Vec<Value>| json!({"id": id, "label": id, "path": "/srv/app", "isMain": id == "main",
            "isKanban": false, "isGit": true, "sessions": sessions, "sessionCount": 2});
        let reply = json!({"project": {"id": "p_1", "label": "app", "path": "/srv/app", "color": null, "icon": null, "isAuto": false,
            "isNoProject": false, "sessionCount": 5, "lastActive": 1_796_863_865.2, "totalTokens": 3, "totalCostUsd": 1.5,
            "repos": [{"id": "/srv/app", "label": "app", "path": "/srv/app", "sessionCount": 5, "groups": [
                lane("main", vec![tree_row("newest", "Calculate price per mail", 1_796_863_865.2, None, false),
                                   tree_row("ended", "Decide fate of pending MRs", 1_796_582_921.9, Some(1_796_585_718.3), false)]),
                lane("wt", vec![tree_row("running", "Branch work", 1_796_700_000.0, None, true)])]}],
            "previewSessions": [], "sessionIds": ["newest", "running", "ended", "shelved"], "hasMore": true, "nextCursor": "eyJ2IjoxfQ",
            "shelfSessions": [tree_row("shelved", "Pinned long ago", 1_700_000_000.0, None, true)]}});
        let page = project_sessions_page(&reply, "default");
        let ids: Vec<&str> = page.sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["newest", "running", "ended"], "every lane, newest first; the shelf waits for its page");
        assert_eq!((page.has_more, page.next_cursor.as_deref()), (true, Some("eyJ2IjoxfQ")));
        let newest = &page.sessions[0];
        assert_eq!(
            (newest.title.as_deref(), newest.updated_at, newest.started_at, newest.message_count, newest.profile.as_str()),
            (Some("Calculate price per mail"), Some(1_796_863_865), Some(1_796_863_765), 12, "work")
        );
        assert_eq!((newest.source.as_deref(), newest.model.as_deref(), newest.preview.as_deref()), (Some("local"), Some("a-model"), Some("a preview")));
        assert!(page.sessions[1].running && !newest.running, "`is_active` of a paged row is a running turn");
        assert!(page.sessions.iter().all(|s| !s.ended), "an own chat with an end time is not shown closed");

        let last = project_sessions_page(&json!({"project": {"id": "p_1", "label": "app", "repos": [], "hasMore": false, "nextCursor": null}}), "work");
        assert_eq!((last.sessions.len(), last.has_more, last.next_cursor), (0, false, None));
        let gone = project_sessions_page(&json!({"project": null}), "work");
        assert_eq!((gone.sessions.len(), gone.has_more), (0, false));
    }

    #[test]
    fn context_swatch_turns_the_gateways_css_names_into_hex() {
        assert_eq!(context_swatch("var(--context-usage-tools)"), "#af52de");
        assert_eq!(context_swatch("var(--context-usage-conversation)"), "#32ade6");
        assert_eq!(context_swatch("#123456"), "#123456");
        assert_eq!(context_swatch("var(--something-new)"), "var(--something-new)");
    }

    fn tool_row(id: &str, text: &str) -> TranscriptMessage {
        TranscriptMessage {
            role: "tool".into(), text: text.into(), reasoning: None, tool_name: Some("terminal".into()), tool_call_id: Some(id.into()),
            tool_args: None, timestamp: None, row_id: None, display_kind: None, tool_context: None, inline_diff: None,
        }
    }

    #[test]
    fn rest_results_fill_the_snapshots_tool_rows_by_call_id_from_the_newest() {
        // `c1` repeats across two turns (providers reuse ids); each snapshot row gets its own turn's result.
        let mut shown = vec![tool_row("c1", ""), tool_row("c2", "kept"), tool_row("c1", "")];
        let rest = vec![tool_row("c1", "first"), tool_row("c2", "rest"), tool_row("c1", "second"), tool_row("c9", "unshown")];
        merge_tool_results(&mut shown, &rest);
        assert_eq!(shown.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["first", "kept", "second"]);
        let mut older = vec![tool_row("c0", "")];
        merge_tool_results(&mut older, &rest);
        assert_eq!(older[0].text, "", "a row older than the REST page keeps no result");
    }

    #[test]
    fn export_files_are_named_and_dated_as_desktop_names_them() {
        assert_eq!(session_export_filename("20261112_094320_ab12cd", Some("  Fix the Build!  ")), "fix-the-build-20261112.json");
        assert_eq!(session_export_filename("abc", None), "session-abc.json");
        assert_eq!(session_export_filename("??", Some("¿¿")), "session-session.json");
        assert_eq!(session_export_filename("s1", Some(&"a".repeat(60))), format!("{}-s1.json", "a".repeat(48)));
        // A space becomes `-`; a `-` the title has is kept (`/[^a-z0-9._-]+/g`).
        assert_eq!(session_export_filename("s1", Some("a -- b")), "a----b-s1.json");
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(1_794_476_600_503), "2026-11-12T09:43:20.503Z");
        assert_eq!(iso_utc(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    fn gw(endpoint: &str, token: Option<&str>) -> GatewayConfig {
        GatewayConfig {
            id: "g".into(),
            name: "G".into(),
            endpoint: endpoint.into(),
            auth_token: token.map(Into::into),
            operator_name: "Ana".into(),
            is_active: true,
            mode: "remote".into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: "ticket".into(),
            runs_on_this_mac: false,
            has_auth_token: false,
            token_unreadable_reason: None,
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        }
    }

    #[test]
    fn maps_http_schemes_to_ws() {
        assert_eq!(websocket_url("http://h:1/api/ws").unwrap().as_str(), "ws://h:1/api/ws");
        assert_eq!(websocket_url("https://h/api/ws?x=1").unwrap().as_str(), "wss://h/api/ws?x=1");
        assert_eq!(websocket_url("wss://h/api/ws").unwrap().as_str(), "wss://h/api/ws");
        assert!(websocket_url("ftp://h").is_err());
        assert!(websocket_url("not a url").is_err());
    }

    #[test]
    fn subprotocol_only_with_token() {
        assert_eq!(subprotocol_header(&gw("ws://h", None)).unwrap(), None);
        assert_eq!(subprotocol_header(&gw("ws://h", Some("  "))).unwrap(), None);
        assert_eq!(
            subprotocol_header(&gw("ws://h", Some("t1"))).unwrap().as_deref(),
            Some("hermes-gateway-v1, hermes-gateway-ticket.t1")
        );
        assert!(subprotocol_header(&gw("ws://h", Some("bad token,x"))).is_err());
        let mut token_mode = gw("ws://h", Some("t1"));
        token_mode.credential_kind = "session_token".into();
        assert_eq!(subprotocol_header(&token_mode).unwrap(), None, "a session token is never offered as a ticket");
    }

    #[test]
    fn extracts_the_served_session_token() {
        let page = r#"<script>window.__HERMES_SESSION_TOKEN__ = "a\"béc";</script>"#;
        assert_eq!(extract_session_token(page).as_deref(), Some("a\"béc"));
        assert_eq!(extract_session_token(r#"window.__HERMES_SESSION_TOKEN__="x1"</script>"#).as_deref(), Some("x1"));
        assert_eq!(extract_session_token("<html>no token</html>"), None);
        assert_eq!(extract_session_token(r#"window.__HERMES_SESSION_TOKEN__ = "";"#), None);
        assert_eq!(extract_session_token("window.__HERMES_SESSION_TOKEN__ = null;"), None);
    }

    #[test]
    fn index_page_sits_beside_the_socket() {
        let path = |u: &str| index_path(&Url::parse(u).unwrap());
        assert_eq!(path("ws://127.0.0.1:5/api/ws"), "/");
        assert_eq!(path("ws://127.0.0.1:5/hermes/api/ws?x=1"), "/hermes/");
        assert_eq!(path("ws://127.0.0.1:5/other"), "/");
    }

    #[test]
    fn logs_never_carry_the_query() {
        let url = Url::parse("ws://127.0.0.1:5/api/ws?token=secret").unwrap();
        assert_eq!(redacted(&url), "ws://127.0.0.1:5/api/ws");
    }

    #[test]
    fn the_command_catalog_keeps_the_registry_metadata_and_aliases() {
        let result = json!({
            "categories": [{"name": "Info", "pairs": [["/version", "Show the version"], ["/toolsets", "List toolsets"]]},
                           {"name": "Tools & Skills", "pairs": [["/skills", "Skills"], ["/my-skill", "A skill"]]}],
            "commands": {"/version": {"argument_mode": null, "desktop": null},
                         "/toolsets": {"argument_mode": "options", "desktop": "terminal"},
                         "/skills": {"desktop": null, "desktop_subcommands": ["pending", " ", "diff"]}},
            "canon": {"/v": "/version", "/version": "/version", "/ver": "/version"},
        });
        let rows = parse_commands_catalog(&result);
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["/version", "/toolsets", "/skills", "/my-skill"]);
        assert_eq!((rows[0].aliases.clone(), rows[0].in_registry, rows[0].desktop.clone()), (vec!["/v".to_owned(), "/ver".to_owned()], true, None));
        assert_eq!((rows[1].desktop.as_deref(), rows[1].argument_mode.as_deref()), (Some("terminal"), Some("options")));
        assert_eq!(rows[2].desktop_subcommands, Some(vec!["pending".to_owned(), "diff".to_owned()]));
        assert!(!rows[3].in_registry && rows[3].aliases.is_empty(), "a skill has no registry row");
        assert_eq!(rows[3].category.as_deref(), Some("Tools & Skills"));
    }
}
