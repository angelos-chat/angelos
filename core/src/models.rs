//! Plain data types exported to Swift / Kotlin.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// One configured Hermes gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct GatewayConfig {
    pub id: String,
    pub name: String,
    /// WebSocket endpoint, e.g. `wss://host/api/ws` (`http(s)://` is accepted and mapped). In SSH
    /// mode only its path and query are used: the client dials `ws://127.0.0.1:<local_port><path>`.
    pub endpoint: String,
    /// The gateway credential; how it is presented depends on `credential_kind`.
    pub auth_token: Option<String>,
    /// Who this Mac's operator is on the gateway; sent as the canonical `turn_author` object.
    pub operator_name: String,
    /// The *focused* gateway (⌘K selection). Every configured gateway may be connected at once;
    /// this only says which one new sessions and the sidebar's first section belong to.
    pub is_active: bool,
    /// `"remote"` (dial `endpoint` directly), `"ssh"` (dial it through an SSH tunnel), or `"p2p"`
    /// (dial the Hermes P2P sidecar over HyperDHT via the in-process Bare Kit worklet).
    #[serde(default = "default_mode")]
    pub mode: String,
    /// SSH destination: a hostname, IP, or `~/.ssh/config` alias. Required in SSH mode.
    #[serde(default)]
    pub ssh_host: Option<String>,
    /// SSH login user; `None` lets ssh / `~/.ssh/config` decide.
    #[serde(default)]
    pub ssh_user: Option<String>,
    /// SSH port; `None` lets ssh / `~/.ssh/config` decide (usually 22).
    #[serde(default)]
    pub ssh_port: Option<u16>,
    /// Private key passed as `-i`; `None` uses the agent / `IdentityFile`.
    #[serde(default)]
    pub ssh_key_path: Option<String>,
    /// Private key identifier in the platform secret store for the built-in SSH connector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub ssh_key_id: Option<String>,
    /// Port the Hermes gateway listens on, on the SSH host's loopback (default 8642).
    #[serde(default)]
    pub ssh_remote_port: Option<u16>,
    /// What `auth_token` is. `"session_token"` (the default, and what registries written before
    /// this field load as): a token-mode gateway's session token, dialled as `/api/ws?token=` and
    /// sent on REST as `X-Hermes-Session-Token`, as Hermes Desktop's remote token mode does.
    /// `"ticket"`: a gateway ticket offered as the `hermes-gateway-ticket.<t>` subprotocol (REST
    /// then has no credential of its own). `"password"`: in-app PKCE password sign-in (Direct
    /// mode only); tokens live in the `gateway-session/<id>` secret slot and `auth_token` is
    /// always `None`.
    #[serde(default = "default_credential_kind")]
    pub credential_kind: String,
    /// The user says this gateway runs on this Mac, so its host's `localhost` is this Mac's. Off by
    /// default (registries written before the field load as off): a loopback endpoint is often an
    /// `ssh -L` or a VM / container port forward to another machine. Only a direct gateway with
    /// this set loads the agent's `localhost` previews here.
    #[serde(default)]
    #[uniffi(default = false)]
    pub runs_on_this_mac: bool,
    /// Whether this gateway has a stored credential (either in `SecretStore` or a pre-A1 registry).
    /// In store mode, `list_gateways` returns `auth_token: None` and sets this flag instead.
    /// For password gateways, "signed out" is `credential_kind == "password" && !has_auth_token && token_unreadable_reason.is_none()`
    /// (a non-`None` `token_unreadable_reason` means storage is temporarily unreadable, not signed out).
    #[serde(skip)]
    #[uniffi(default = false)]
    pub has_auth_token: bool,
    /// When `SecretStore::read` fails (e.g. invalidated Keystore key), the reason shown to the UI.
    #[serde(skip)]
    #[uniffi(default = None)]
    pub token_unreadable_reason: Option<String>,
    /// Optional PEM-encoded CA certificate(s) pinned to this gateway (not a secret, no private
    /// key). Trusted for this gateway's `wss://` and `https://` connections (including file
    /// downloads) in addition to the platform verifier under both `tls-native` and `tls-rustls`;
    /// hostname verification stays on.
    #[serde(default)]
    #[uniffi(default = None)]
    pub pinned_ca_pem: Option<String>,
    /// Target Hermes P2P sidecar's 64-hex Ed25519 public key (required in `"p2p"` mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub p2p_server_key: Option<String>,
    /// Optional explicit HyperDHT bootstrap list for this P2P gateway. `None` uses HyperDHT
    /// defaults; an explicit list never falls back to public bootstrap nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub p2p_bootstrap: Option<Vec<String>>,
    /// Device seed slot identifier (`p2p-key/<id>`) in the P2P key store (required in `"p2p"` mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub p2p_device_key_id: Option<String>,
    /// Derived 64-hex Ed25519 public key of this device for this P2P gateway (copyable in UI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub p2p_device_public_key: Option<String>,
    /// Server-assigned pairing label (from invite redemption; used in `hermes-p2p [--instance NAME] unpair <label>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub p2p_label: Option<String>,
    /// True when invite redemption had an ambiguous outcome (request sent, reply lost/timed out).
    /// Cleared automatically once connecting to the main server with this persisted identity succeeds.
    #[serde(default)]
    #[uniffi(default = false)]
    pub p2p_pending: bool,
    /// Invite identifier (`HKDF("id", 16)` hex) tracked only while `p2p_pending` is true so a
    /// retry of the same invite reuses this pending record and device key instead of minting a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub p2p_invite_id: Option<String>,
    /// True when the user paused connections to this gateway without deleting it.
    #[serde(default)]
    #[uniffi(default = false)]
    pub paused: bool,
    /// Signed-in username for `credential_kind == "password"` (display and re-sign-in prefill).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub auth_username: Option<String>,
}

pub const CREDENTIAL_SESSION_TOKEN: &str = "session_token";
pub const CREDENTIAL_TICKET: &str = "ticket";
pub const CREDENTIAL_PASSWORD: &str = "password";

fn default_credential_kind() -> String {
    CREDENTIAL_SESSION_TOKEN.into()
}

pub const MODE_REMOTE: &str = "remote";
pub const MODE_SSH: &str = "ssh";
pub const MODE_P2P: &str = "p2p";
/// Default port of the Hermes gateway on the remote host.
pub const DEFAULT_SSH_REMOTE_PORT: u16 = 8642;

fn default_mode() -> String {
    MODE_REMOTE.into()
}

impl GatewayConfig {
    pub fn is_ssh(&self) -> bool {
        self.mode == MODE_SSH
    }

    pub fn is_p2p(&self) -> bool {
        self.mode == MODE_P2P
    }

    /// The configured credential, trimmed; `None` when blank.
    pub fn credential(&self) -> Option<&str> {
        self.auth_token.as_deref().map(str::trim).filter(|t| !t.is_empty())
    }

    pub fn credential_is_ticket(&self) -> bool {
        self.credential_kind == CREDENTIAL_TICKET
    }

    pub fn credential_is_password(&self) -> bool {
        self.credential_kind == CREDENTIAL_PASSWORD
    }

    pub fn remote_port(&self) -> u16 {
        self.ssh_remote_port.filter(|p| *p != 0).unwrap_or(DEFAULT_SSH_REMOTE_PORT)
    }
}

// MARK: - Connection

/// Lifecycle of one gateway's socket, reported through `GatewayListener::on_connection_state`.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ConnectionStatus {
    /// Never connected, or closed by `disconnect`.
    Disconnected,
    /// Dialling (first attempt, or an explicit `connect`).
    Connecting,
    /// Socket open and `gateway.ready` seen.
    Connected,
    /// The socket dropped; the core redials after `delay_ms` (attempt counts from 0).
    Reconnecting { attempt: u32, delay_ms: u64, message: String },
    /// Gave up: the credential was refused or the configuration is unusable.
    Failed { message: String },
}

/// Timeouts, heartbeat and reconnect ladder. Defaults mirror Hermes Desktop.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectionPolicy {
    /// Default request timeout (desktop: 30 s). `prompt.submit` waits 1 800 s, responds 300 s.
    pub request_timeout_ms: u64,
    pub prompt_submit_timeout_ms: u64,
    /// `gateway.ping` cadence once `gateway.ready.heartbeat` is set (desktop: 15 s / 45 s).
    pub heartbeat_interval_ms: u64,
    pub heartbeat_deadline_ms: u64,
    /// Full-jitter exponential backoff (desktop `reconnect-backoff.ts`: 300 ms, cap 15 s).
    pub reconnect_base_ms: u64,
    pub reconnect_cap_ms: u64,
    /// A socket that dies sooner than this after opening counts as a failed attempt (5 s).
    pub stable_open_ms: u64,
    /// How long `connect` waits for `gateway.ready` after the upgrade.
    pub ready_timeout_ms: u64,
    /// `session.events.since` timeout during reconnect replay (10 s).
    pub replay_timeout_ms: u64,
    /// Whether a dropped socket is redialled automatically.
    pub auto_reconnect: bool,
}

impl Default for ConnectionPolicy {
    fn default() -> Self {
        Self {
            request_timeout_ms: 30_000,
            prompt_submit_timeout_ms: 1_800_000,
            heartbeat_interval_ms: 15_000,
            heartbeat_deadline_ms: 45_000,
            reconnect_base_ms: 300,
            reconnect_cap_ms: 15_000,
            stable_open_ms: 5_000,
            ready_timeout_ms: 10_000,
            replay_timeout_ms: 10_000,
            auto_reconnect: true,
        }
    }
}

// MARK: - Sessions

/// One sidebar row: a stored (or live) session on a gateway, in a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct SessionSummary {
    pub session_id: String,
    pub profile: String,
    pub title: Option<String>,
    /// Unix seconds of the last activity (`last_active_at`, else `started_at`).
    pub updated_at: Option<u64>,
    pub started_at: Option<u64>,
    pub message_count: u32,
    /// A turn is executing on the gateway right now.
    pub running: bool,
    pub preview: Option<String>,
    pub model: Option<String>,
    pub source: Option<String>,
    /// The first session of the row's compression lineage when the row is a later segment
    /// (REST rows carry `_lineage_root_id`; the socket's stored feed names a messaging
    /// conversation by that root, `gateway/session_listing.py:79-83`).
    #[uniffi(default = None)]
    pub lineage_root_id: Option<String>,
    /// The messaging chat a platform session runs in (a Telegram DM, group or channel id;
    /// stored `sessions.chat_id`). Only REST rows carry it; the socket feed does not.
    #[uniffi(default = None)]
    pub chat_id: Option<String>,
    /// `dm` / `group` / `channel` / `thread` (stored `sessions.chat_type`).
    #[uniffi(default = None)]
    pub chat_type: Option<String>,
    /// The chat's name (stored `display_name`, else `origin_json.chat_name`).
    #[uniffi(default = None)]
    pub chat_name: Option<String>,
    /// The forum topic / thread inside the chat (stored `sessions.thread_id`).
    #[uniffi(default = None)]
    pub thread_id: Option<String>,
    /// The topic's name when the platform reported one (`origin_json.chat_topic`).
    #[uniffi(default = None)]
    pub thread_name: Option<String>,
    /// The owner's durable "keep" flag (`sessions.pinned`); only REST rows carry it
    /// (`web_routers/sessions.py` `s["pinned"]`), the socket feed's rows do not.
    #[serde(default)]
    #[uniffi(default = false)]
    pub pinned: bool,
    /// Marked unread, or activity after the read watermark (`SessionDB.session_unread`); REST only.
    #[serde(default)]
    #[uniffi(default = false)]
    pub unread: bool,
    /// Archived (`archived=only` lists, search hits).
    #[serde(default)]
    #[uniffi(default = false)]
    pub archived: bool,
    /// The session has ended (stored `ended_at`): a messaging chat moved on to a new session, so
    /// this one is closed there. Only REST rows carry it; the socket feed's rows do not.
    #[serde(default)]
    #[uniffi(default = false)]
    pub ended: bool,
}

/// A session exported as desktop writes it (`HermesClient::export_session`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionExport {
    /// The suggested file name (`<title>-<id>.json`).
    pub filename: String,
    pub json: String,
}

/// A Telegram forum topic's name as Hermes's settings keep it (`topic_names`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TopicName {
    pub chat_id: String,
    pub thread_id: String,
    pub name: String,
}

/// A profile served by a gateway (`profiles.list`, `CanonicalProfileRow`). A Hermes bot is a
/// profile: the roster reads its `ui_meta['hermes-bots']` record, the CAS revision of that record
/// and the sessions the owner resolves for it (`tui_gateway/methods_profiles.py:155-296`).
#[derive(Debug, Clone, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    pub display_name: Option<String>,
    pub is_default: bool,
    pub model: Option<String>,
    pub provider: Option<String>,
    #[uniffi(default = None)]
    pub description: Option<String>,
    /// The profile's home on the gateway host.
    #[uniffi(default = None)]
    pub path: Option<String>,
    /// The profile has an avatar asset (`profiles.get_asset` reads it).
    #[uniffi(default = false)]
    pub has_avatar: bool,
    /// Names it was known by before a `hermes profile rename`.
    #[uniffi(default = [])]
    pub previous_names: Vec<String>,
    /// The canonical "Bot Chat" registry row, resolved by the owner by title (only when the list
    /// was asked with `include_sessions`).
    #[uniffi(default = None)]
    pub canonical_session: Option<crate::bots::BotSession>,
    /// The newest human-facing conversation (with `include_sessions`).
    #[uniffi(default = None)]
    pub last_session: Option<crate::bots::BotSession>,
    /// `ui_meta['hermes-bots']`, typed.
    #[uniffi(default = None)]
    pub bot_meta: Option<crate::bots::BotMeta>,
    /// The whole `ui_meta` object as JSON text (every plugin's namespace).
    #[uniffi(default = None)]
    pub ui_meta_json: Option<String>,
    /// `ui_meta_revisions['hermes-bots']` (0 before the first write); `None` on a gateway that
    /// predates the owner's CAS (it sends no `ui_meta_revisions`).
    #[uniffi(default = None)]
    pub bot_meta_revision: Option<i64>,
}

impl ProfileSummary {
    /// A profile known only by name (a gateway whose `profiles.list` failed).
    pub fn named(name: &str, is_default: bool) -> Self {
        Self {
            name: name.into(),
            display_name: None,
            is_default,
            model: None,
            provider: None,
            description: None,
            path: None,
            has_avatar: false,
            previous_names: Vec::new(),
            canonical_session: None,
            last_session: None,
            bot_meta: None,
            ui_meta_json: None,
            bot_meta_revision: None,
        }
    }
}

/// Sessions of one profile; `error` is set when that profile could not be listed.
#[derive(Debug, Clone, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct ProfileSessions {
    pub profile: ProfileSummary,
    /// The profile's own conversations (desktop's recents: no messaging-platform rows).
    pub sessions: Vec<SessionSummary>,
    pub error: Option<String>,
    /// Conversations from messaging platforms (Telegram, Discord, …), newest first; the sidebar
    /// shows one section per platform (`SessionSummary.source`), as desktop does.
    #[uniffi(default = [])]
    pub messaging: Vec<SessionSummary>,
    /// Why the messaging list could not be read in full (its rows from the socket still show).
    #[uniffi(default = None)]
    pub messaging_error: Option<String>,
}

/// One row of a transcript (`session.resume` messages / `session.transcript` rows).
#[derive(Debug, Clone, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct TranscriptMessage {
    /// `user` / `assistant` / `tool` / `system`.
    pub role: String,
    pub text: String,
    pub reasoning: Option<String>,
    /// Tool rows: the tool's name, call id and arguments (JSON text).
    pub tool_name: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_args: Option<String>,
    pub timestamp: Option<f64>,
    pub row_id: Option<i64>,
    /// `hidden`, `compaction`, … when the gateway marks the row specially.
    pub display_kind: Option<String>,
    /// Tool rows: the gateway's one-line description of the call (`context`, an 80-char preview).
    #[uniffi(default = None)]
    pub tool_context: Option<String>,
    /// Tool rows of a file edit: the unified diff the gateway stored with the result
    /// (`display_metadata.tool_result_metadata.inline_diff`).
    #[uniffi(default = None)]
    pub inline_diff: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TranscriptPage {
    pub messages: Vec<TranscriptMessage>,
    pub next_cursor: Option<String>,
}

/// A queued / running admission (`pending` rows of a snapshot or `session.info`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PendingSubmission {
    pub admission_id: String,
    /// `queued` / `started` / `unknown` / `terminal`.
    pub status: String,
    pub text: String,
    pub input_id: Option<String>,
    /// What the queue row allows: `steer`, `replace`.
    pub controls: Vec<String>,
}

/// Live session settings, from `session.info` events and snapshots. Fields the frame did not
/// carry are `None`.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct SessionInfoUpdate {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub reasoning_effort: Option<String>,
    pub fast: Option<bool>,
    pub service_tier: Option<String>,
    pub approval_mode: Option<String>,
    pub yolo: Option<bool>,
    pub running: Option<bool>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub profile_name: Option<String>,
    pub context_length: Option<u64>,
}

/// The authority's view of a session after `session.resume` / `session.create`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionSnapshot {
    pub session_id: String,
    pub stored_session_id: Option<String>,
    pub profile: String,
    pub running: bool,
    pub revision: Option<i64>,
    pub execution_generation: Option<i64>,
    pub message_count: Option<u32>,
    pub messages: Vec<TranscriptMessage>,
    pub pending: Vec<PendingSubmission>,
    pub info: SessionInfoUpdate,
    /// The approval / clarify cards still waiting in this chat. A read that brings `messages`
    /// replaces the app's rows, and a card the app already has is never delivered twice: put
    /// these back after loading the history. Never part of the stored history.
    #[uniffi(default = [])]
    pub open_prompts: Vec<SessionEvent>,
}

/// Explicit launch options for `session.create` (`None` inherits the profile's config).
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct CreateSessionOptions {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub reasoning: Option<String>,
    /// Fast pins the `priority` service tier, `false` pins `normal`, `None` inherits.
    pub fast: Option<bool>,
    pub cwd: Option<String>,
    /// A title the owner sets at creation (a titled create of a title the profile already holds
    /// resumes that session instead: `gateway/session_controls.py:482-547`).
    #[uniffi(default = None)]
    pub title: Option<String>,
    /// Born hidden from every session list (`session_controls.py:504-546`); Hermes Bots' chats are.
    #[uniffi(default = None)]
    pub hidden: Option<bool>,
    /// The session follows the profile's current config every turn instead of the model pinned at
    /// creation (`gateway/session_policy.py:461`; desktop's Bot Chat contract, PR #97008).
    #[uniffi(default = None)]
    pub follow_profile_config: Option<bool>,
    /// Explicit active project id for the new session (`gateway/session_policy.py:19,508-511`;
    /// `gateway/session_local.py:406-410`).
    #[uniffi(default = None)]
    pub project_id: Option<String>,
    /// Stable per-draft idempotency key forwarded as `session.create`'s `request_id`
    /// (`gateway/session_policy.py:15`; `gateway/session_local.py:374`). Reused across restarts
    /// so an uncertain create ACK never produces a duplicate session.
    #[uniffi(default = None)]
    pub request_id: Option<String>,
}

/// A staged upload to send with `prompt.submit`'s `attachments`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PromptAttachment {
    pub path: String,
    pub mime: String,
}

/// `prompt.submit`'s admission receipt.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubmitReceipt {
    pub admission_id: String,
    /// `queued` / `started` / `unknown` / `terminal`.
    pub status: String,
    pub submission_id: String,
    pub execution_generation: Option<i64>,
}

/// Outcome of a staged upload (`image.attach_bytes`, `file.attach`, `pdf.attach`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AttachmentResult {
    /// Rows for `prompt.submit`'s `attachments` (images and rendered PDF pages).
    pub attachments: Vec<PromptAttachment>,
    /// Text to splice into the prompt for a file reference (`file.attach`'s `ref_text`).
    pub ref_text: Option<String>,
    pub name: String,
    pub message: Option<String>,
}

// MARK: - Model / commands

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModelProvider {
    pub slug: String,
    pub name: String,
    pub models: Vec<String>,
    pub is_current: bool,
    pub authenticated: Option<bool>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModelOptions {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub providers: Vec<ModelProvider>,
}

/// Answer to a model / reasoning change (`session.mutate`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MutationOutcome {
    /// `applied` / `deferred` / `confirmation_required` / the owner's status.
    pub status: String,
    /// The guarded-model question to show before resending with `confirmed = true`.
    pub confirm_message: Option<String>,
    pub revision: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CommandEntry {
    /// `/name` as typed.
    pub name: String,
    pub description: String,
    pub category: Option<String>,
    /// The registry's desktop disposition (`commands[name].desktop`): `None` offered, `hidden`, or
    /// why it has no desktop surface (`terminal`, `advanced`, `settings`, `messaging`,
    /// `composer-voice`). Read by `resolve_slash_command`.
    #[uniffi(default = None)]
    pub desktop: Option<String>,
    /// `options`, `text` or `mixed` (`commands[name].argument_mode`).
    #[uniffi(default = None)]
    pub argument_mode: Option<String>,
    /// The subcommands a client may forward; `None` allows all (`commands[name].desktop_subcommands`).
    #[uniffi(default = None)]
    pub desktop_subcommands: Option<Vec<String>>,
    /// The `canon` names that resolve to this command (`/v` for `/version`).
    #[uniffi(default = [])]
    pub aliases: Vec<String>,
    /// The catalog's `commands` map names it (a registry command, not a skill or quick command),
    /// so its `desktop` fields are authoritative.
    #[uniffi(default = false)]
    pub in_registry: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CompletionItem {
    pub text: String,
    pub display: Option<String>,
    pub meta: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CompletionResult {
    pub items: Vec<CompletionItem>,
    /// Offset in the input where `text` replaces what was typed.
    pub replace_from: Option<u32>,
}

/// `slash.exec`'s answer. `kind == "send"` means: submit `message` as a prompt.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlashOutcome {
    pub kind: Option<String>,
    pub output: Option<String>,
    pub message: Option<String>,
    pub notice: Option<String>,
    pub warning: Option<String>,
    pub confirm_required: bool,
    /// The command an `alias` result stands for (`target`), to run in its place.
    #[uniffi(default = None)]
    pub target: Option<String>,
    /// What the chat shows for a `skill` result instead of its `message`, the expanded skill
    /// body the model reads (`display`, `describe_skill_invocation`).
    #[uniffi(default = None)]
    pub display: Option<String>,
}

// MARK: - Session management (Phase 2)

/// A committed rename / archive / delete. REST edits answer the owner's receipt (`ok`, the new
/// `revision`); `deleted_ids` lists every row a delete retired (a compression lineage is one).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionEditOutcome {
    pub session_id: String,
    pub revision: Option<i64>,
    pub title: Option<String>,
    pub archived: Option<bool>,
    pub deleted_ids: Vec<String>,
    /// `true` when the session was already gone (an idempotent delete).
    pub already_absent: bool,
}

/// `session.mutate branch`: the new session the owner created from the parent.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BranchOutcome {
    pub parent_session_id: String,
    pub session_id: String,
    pub title: Option<String>,
    pub copied_messages: Option<u32>,
}

/// `session.mutate compress`: `status` is the owner's (`compressed`, `noop`, `preview`, …).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CompressOutcome {
    pub session_id: String,
    /// The physical row the conversation continues on (a compression may rotate it).
    pub target_session_id: Option<String>,
    pub status: Option<String>,
    pub message_count: Option<u32>,
    /// A preview's report lines (nothing changed).
    pub lines: Vec<String>,
}

/// `session.mutate rewind` (Undo, Rewind to here): the turns the owner removed.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RewindOutcome {
    /// `rewound`, or `nothing` when there was no turn to rewind.
    pub status: String,
    pub rewound_count: u32,
    /// The text of the user turn that was removed (desktop puts it back in the composer).
    pub target_text: Option<String>,
    pub target_message_id: Option<i64>,
}

/// One `/api/sessions/search` hit (id, title and full-text matches, deduped by lineage).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionSearchHit {
    /// The live tip of the matched conversation: resume by this id.
    pub session_id: String,
    pub profile: String,
    pub title: Option<String>,
    pub snippet: String,
    /// `user` / `assistant` for a content match; `None` for an id or title match.
    pub role: Option<String>,
    pub last_active: Option<u64>,
    pub started_at: Option<u64>,
    pub model: Option<String>,
    pub source: Option<String>,
    pub message_count: u32,
    pub archived: bool,
}

/// One slice of the context window (`session.context_breakdown` categories).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ContextCategory {
    pub id: String,
    pub label: String,
    /// The owner's swatch (`#rrggbb`).
    pub color: String,
    pub tokens: u64,
}

/// A context file the agent loads (`AGENTS.md`, …).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ContextFile {
    pub label: String,
    pub path: String,
    pub est_tokens: u64,
    pub loaded: bool,
    pub status: String,
}

/// `session.context_breakdown`: what fills the session's context window.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ContextBreakdown {
    pub categories: Vec<ContextCategory>,
    pub context_used: u64,
    pub context_max: u64,
    pub context_percent: u32,
    pub estimated_total: u64,
    /// The figures are an estimate (no provider count yet).
    pub context_estimated: bool,
    pub context_source: String,
    pub model: String,
    pub files: Vec<ContextFile>,
}

/// One bar of `usage.bars` (`plan` or `topup`), magnitudes pre-formatted by the owner.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct UsageBar {
    pub kind: String,
    pub remaining_display: String,
    pub total_display: String,
    pub spent_display: String,
    pub pct_used: Option<i64>,
    pub fill_fraction: f64,
}

/// `usage.bars`: the account's plan and top-up usage. `available == false` means there is
/// nothing to show (no Nous account on this profile, or the owner could not read it).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct UsageBars {
    pub available: bool,
    pub status: Option<String>,
    pub plan_name: Option<String>,
    pub renews_display: Option<String>,
    pub total_spendable_display: Option<String>,
    pub plan_bar: Option<UsageBar>,
    pub topup_bar: Option<UsageBar>,
}

/// A project of `projects.tree`: an explicit project, an auto (git-root) one, or the synthetic
/// "no project" bucket.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectNode {
    pub id: String,
    pub label: String,
    /// Its root folder on the gateway host.
    pub path: Option<String>,
    pub color: Option<String>,
    pub icon: Option<String>,
    /// Derived from a git root, not stored: renaming or deleting it is not possible.
    pub is_auto: bool,
    pub is_no_project: bool,
    pub session_count: u32,
    pub last_active: Option<u64>,
    /// Every session id the project holds (the sidebar groups by these).
    pub session_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectTree {
    pub projects: Vec<ProjectNode>,
    pub active_id: Option<String>,
}

/// One page of a project's own chats (`projects.project_sessions`), newest activity first. The
/// project lists them itself, so a chat the recents feed leaves out (aged out past its limit, or
/// open nowhere and never ended) is still here.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectSessionsPage {
    pub sessions: Vec<SessionSummary>,
    /// The owner's opaque cursor for the next, older page; `None` at the end.
    pub next_cursor: Option<String>,
    /// Older chats follow (`next_cursor` reads them).
    pub has_more: bool,
}

/// What a read of a project's own chats (`HermesClient::project_sessions`) brought.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ProjectSessionsRead {
    Page { page: ProjectSessionsPage },
    /// The gateway cannot page a project's chats (no such method, or older than its paged mode):
    /// the app groups the recents feed as before.
    Unsupported,
    /// The owner refused the cursor (`InvalidCursorError`, 5063): read from the newest again.
    CursorRefused,
}

/// A git repo the gateway found (`projects.discover_repos`): from a scan of its disk and from the
/// folders of past chats.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DiscoveredRepo {
    pub root: String,
    pub label: String,
    /// Chats that ran inside it.
    pub sessions: u32,
    pub last_active: Option<u64>,
}

/// What `projects.discover_repos` answered.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RepoDiscovery {
    pub repos: Vec<DiscoveredRepo>,
    /// The gateway's `desktop.repo_scan_*` switch; `None` when it did not say.
    pub scan_enabled: Option<bool>,
}

/// A stored project (`projects.create` / `update` / `add_folder`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectInfo {
    pub id: String,
    pub name: String,
    pub primary_path: Option<String>,
    pub archived: bool,
    pub folders: Vec<String>,
}

// MARK: - Prompts

/// One question of a clarify prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ClarifyQuestion {
    pub qid: String,
    pub question: String,
    pub choices: Vec<String>,
    pub multi_select: bool,
}

/// An approval the turn is waiting on.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ApprovalPrompt {
    /// Canonical `prompt_id` (or a server request's JSON-RPC id): what `respond_approval` names.
    pub prompt_id: String,
    pub execution_generation: Option<i64>,
    pub command: String,
    pub description: String,
    /// `once` / `session` / `always` / `deny`, as the owner offers them.
    pub choices: Vec<String>,
    /// Re-delivered from a snapshot or replay (a reconnect), not seen live.
    pub replayed: bool,
}

/// A clarify the turn is waiting on: one canonical question, or a batch (1–5 questions).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ClarifyPrompt {
    pub request_id: String,
    pub questions: Vec<ClarifyQuestion>,
    /// A batch form: answer per question with `lock_clarify_answer`, finish with `respond_clarify`.
    pub batch: bool,
    /// Answers already locked (batch re-delivery).
    pub answers: HashMap<String, String>,
    pub replayed: bool,
}

/// The terminal tool's sudo password prompt (`sudo` server request, `SudoRequestParams`; the owner
/// asks in `gateway/session_sudo_prompt.py`). Answered with `respond_sudo`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SudoPrompt {
    /// The server request's JSON-RPC id.
    pub request_id: String,
    /// The command, redacted by the owner; empty when the agent named none.
    pub command: String,
    pub replayed: bool,
}

/// A skill's missing credential (`secret` server request, `SecretRequestParams`; the owner asks in
/// `gateway/session_secret_prompt.py` and saves the value in the profile's `.env`). Answered with
/// `respond_secret`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SecretPrompt {
    pub request_id: String,
    pub env_var: String,
    pub prompt: String,
    pub replayed: bool,
}

// MARK: - Stream

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    /// `pending` / `in_progress` / `completed` / `cancelled`.
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct UsageInfo {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub context_tokens: Option<u64>,
    pub context_length: Option<u64>,
    pub model: Option<String>,
}

/// Everything the gateway streams for a session, typed. Every event type the desktop renders
/// in chat has a case; the rest arrive as `Other` (never silently dropped).
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum SessionEvent {
    MessageStart { turn_id: Option<String> },
    MessageDelta { text: String },
    /// A complete interim message of the running turn (`message.interim`).
    MessageInterim { text: String, already_streamed: bool },
    MessageComplete {
        text: Option<String>, status: Option<String>, reasoning: Option<String>, error: Option<String>,
        error_surface: Option<crate::ErrorSurface>, recoverable: Option<bool>, failure_reason: Option<String>,
    },
    /// `reasoning.delta` / `reasoning.available` (`channel`: `reasoning`, more text; `available`, a
    /// segment's whole reasoning at once). `thinking.delta` is the agent's spinner line, never
    /// reasoning: the core drops it.
    Reasoning { channel: String, text: String },
    ToolGenerating { name: String },
    ToolStart { tool_id: String, name: String, context: Option<String>, arguments: String, preview: Option<String> },
    ToolProgress { tool_id: String, name: String, message: Option<String>, percent: Option<f64> },
    ToolComplete {
        tool_id: String,
        name: String,
        output: String,
        summary: Option<String>,
        inline_diff: Option<String>,
        duration_s: Option<f64>,
        todos: Option<Vec<TodoItem>>,
    },
    TodoUpdated { todos: Vec<TodoItem> },
    Status { kind: String, text: String },
    Title { title: String },
    Usage { usage: UsageInfo },
    Info { info: SessionInfoUpdate },
    /// The session's queue (`pending` rows) changed.
    QueueUpdated { pending: Vec<PendingSubmission> },
    /// Another app's prompt started in this session (its queue row turned `started`). The
    /// gateway sends no other sign of it until the history is read again, so show it as the
    /// user's message, before the reply that follows.
    OtherClientPrompt { admission_id: String, text: String },
    ApprovalRequested { prompt: ApprovalPrompt },
    ClarifyRequested { prompt: ClarifyPrompt },
    SudoRequested { prompt: SudoPrompt },
    SecretRequested { prompt: SecretPrompt },
    /// The turn waits on a server request this app cannot answer (`vault.*`, `preview.*`,
    /// `terminal.read`, `theme.*`, `tour`, `setup_beat`, …). Nothing is sent back, so another
    /// viewer (Hermes Desktop) may answer it; `PromptSettled` with this id withdraws it.
    ServerRequestUnsupported { request_id: String, method: String },
    /// An approval / clarify / sudo / secret was answered (here or elsewhere) or withdrawn.
    PromptSettled { prompt_id: String },
    /// A model pick deferred to the turn boundary needs the user's confirmation.
    ModelConfirmationRequired { model: String, provider: Option<String>, message: Option<String> },
    /// Events were lost (replay window gone): resume the session for an authoritative snapshot.
    ReplayGap,
    Notice { level: String, text: String },
    Error { message: String },
    /// A delegated child's lifecycle (`subagent.spawn_requested` / `start` / `thinking` / `tool` /
    /// `progress` / `complete`; contract `SubagentEventPayload`). `event_type` names which.
    Subagent { event_type: String, update: SubagentUpdate },
    /// The agent opened a preview (`preview.open`, `tools/open_preview_tool.py`): a URL or path
    /// as the gateway host names it.
    PreviewOpen { url: String, label: String },
    /// The agent closed a preview tab (`preview.close`); an empty `url` closes every tab.
    PreviewClose { url: String },
    /// A `/btw` side question was answered (`btw.complete`, `kind` `btw`, with its `question`) or a
    /// `/bg` task finished (`background.complete`, `kind` `background`); contract
    /// `SideAgentCompletePayload`. A failed task's `text` is `error: …`.
    SideTaskComplete { kind: String, task_id: String, question: Option<String>, text: String },
    /// Terminal chunk streamed from a running background process (`agent.terminal.output`;
    /// contract `TerminalOutputPayload`). Upstream: `tui_gateway/session_notifications.py:885-902`.
    AgentTerminalOutput { process_id: String, chunk: String },
    /// Background process terminal stream closed (`terminal.close`; contract `TerminalClosePayload`).
    /// Upstream: `tui_gateway/session_notifications.py:905-916`.
    TerminalClose { process_id: String },
    Other { event_type: String, payload_json: String },
}

/// One `subagent.*` frame (`tool_progress._progress_subagent`). Identity fields are optional:
/// older emitters omit them (desktop then keys a row by parent, task index and goal).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubagentUpdate {
    pub subagent_id: Option<String>,
    pub parent_id: Option<String>,
    pub delegation_id: Option<String>,
    pub child_session_id: Option<String>,
    pub goal: String,
    pub task_index: u32,
    pub task_count: u32,
    pub depth: Option<u32>,
    pub model: Option<String>,
    pub status: Option<String>,
    pub tool_name: Option<String>,
    pub tool_preview: Option<String>,
    pub text: Option<String>,
    pub summary: Option<String>,
    pub tool_count: Option<u32>,
    pub duration_seconds: Option<f64>,
    pub files_written: Vec<String>,
}
