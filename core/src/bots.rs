//! Hermes Bots (desktop's bundled `plugins/hermes-bots`) on the gateway: a bot is a profile, so
//! this is the typed `profiles.*` surface, the bot's `ui_meta['hermes-bots']` record written with
//! the owner's compare-and-swap, the Routines pane's `cron.manage` calls, and the one canonical
//! "Bot Chat" each bot has, found or created exactly as desktop's `canonical-chat.ts` does.
//!
//! Everything here calls gateway methods and REST routes; nothing runs gateway logic. Desktop's
//! local-only parts (the backend pool's foreground spawn priority, pool teardown before delete,
//! the `cli.exec` fallbacks) are not ported.

use crate::design::bot_mark_palette::{bot_auto_color, bot_shape_pick, stored_preset, wire_shape, PRESETS};
use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::models::{CreateSessionOptions, ProfileSummary, SessionSnapshot};
use crate::protocol::{opt_str_field, str_field, str_list};

/// The one canonical title (`canonical-chat.ts:50` `CANONICAL_CHAT_TITLE`).
pub const BOT_CHAT_TITLE: &str = "Bot Chat";
/// `canonical-chat.ts:44` `PROFILE_SESSION_LIST_LIMIT`.
const PROFILE_SESSION_LIST_LIMIT: u32 = 200;
/// The plugin's `ui_meta` namespace (`plugin.tsx` `ID`).
const BOTS_META_KEY: &str = "hermes-bots";
/// `data.ts:335` `BOT_META_CAS_ATTEMPTS`.
const BOT_META_CAS_ATTEMPTS: usize = 3;

// MARK: - Records

/// A profile's session the roster reports (`profiles.list` `canonical_session` / `last_session`,
/// `tui_gateway/methods_profiles.py:155-222`): the canonical "Bot Chat" registry row (`id`) with its
/// compression-lineage tip (`resolved_id`), or the newest human-facing conversation.
#[derive(Debug, Clone, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct BotSession {
    pub id: String,
    /// The live tip a durable id currently maps to (`get_compression_tip`); `None` on a
    /// `last_session` row, which is its own tip.
    pub resolved_id: Option<String>,
    pub title: Option<String>,
    pub root_title: Option<String>,
    pub preview: Option<String>,
    /// Unix seconds (`last_activity_at`, else `started_at`).
    pub last_active: Option<f64>,
    pub message_count: Option<u32>,
    /// Rows a transcript read paints (`display_message_count`); absent on older stores.
    pub live_message_count: Option<u32>,
}

/// A bot's presentation record, `ui_meta['hermes-bots']` (desktop `types.ts:66-96` `BotMeta`).
/// Only the fields this app reads or writes are typed; every other key the record holds (groups,
/// sections, screen auto-open, …) is kept as it is by every write (`save_bot_meta`).
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct BotMeta {
    #[uniffi(default = None)]
    pub title: Option<String>,
    #[uniffi(default = None)]
    pub description: Option<String>,
    /// A picked colour (`#rrggbb` or `hsl(…)`); `None` uses the name's hue.
    #[uniffi(default = None)]
    pub color: Option<String>,
    /// A bare shape (`circle`, `squircle`, …), `sigil-<n>` or `blobatar:…`.
    #[uniffi(default = None)]
    pub shape: Option<String>,
    /// The user customised the look, so defaults stop applying (`botAppearance`).
    #[uniffi(default = false)]
    pub custom: bool,
    #[uniffi(default = false)]
    pub hidden: bool,
    #[uniffi(default = false)]
    pub pinned: bool,
    /// `photo` or `shape`.
    #[uniffi(default = None)]
    pub image_kind: Option<String>,
    /// Creation time in milliseconds (the roster's activity floor).
    #[uniffi(default = None)]
    pub created: Option<f64>,
    #[uniffi(default = None)]
    pub section_id: Option<String>,
    #[uniffi(default = None)]
    pub section_name: Option<String>,
}

/// The fields one save writes into `ui_meta['hermes-bots']`; `None` leaves a field as the
/// server holds it. A `Some("")` title clears it.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct BotMetaPatch {
    #[uniffi(default = None)]
    pub title: Option<String>,
    #[uniffi(default = None)]
    pub description: Option<String>,
    #[uniffi(default = None)]
    pub color: Option<String>,
    /// None preserves the server value, an empty string restores Auto.
    #[uniffi(default = None)]
    pub shape: Option<String>,
    #[uniffi(default = None)]
    pub custom: Option<bool>,
    #[uniffi(default = None)]
    pub hidden: Option<bool>,
    #[uniffi(default = None)]
    pub pinned: Option<bool>,
    #[uniffi(default = None)]
    pub image_kind: Option<String>,
    #[uniffi(default = None)]
    pub created: Option<f64>,
}

/// How the server half of a bot-meta save went (`data.ts:309-311,568-581`).
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum BotMetaSaveOutcome {
    /// The owner confirmed `applied.ui_meta == true`.
    Persisted { revision: Option<i64> },
    /// The owner speaks the contract and said the write did not apply (a lost CAS race three
    /// times, the 64 KB cap, a write error).
    Failed,
    /// An older gateway: no `profiles.configure` (`-32601`) or no `applied` in its answer.
    Unsupported,
    /// The bot's gateway did not answer the read: nothing landed there.
    Unreachable { message: String },
}

/// The roster's view of one gateway: `profiles.list` with its session fields
/// (`data.ts:829-939` `fetchRosterSnapshot`), plus the backend's capability flag.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotRoster {
    pub profiles: Vec<ProfileSummary>,
    /// The backend injects the teammate-messaging protocol into every session's system prompt, so
    /// a new SOUL must not carry a second copy (`data.ts:882-885`, `soul.ts:183`).
    pub bot_mode_protocol: bool,
    /// The backend's identity (`/api/status` `install_id`, `methods_profiles.py:293-296`): the same
    /// host added twice answers the same id, so its bots are listed once.
    #[uniffi(default = None)]
    pub install_id: Option<String>,
}

/// `profiles.describe` (`methods_profiles.py:353-387`): the editor's snapshot of a profile.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileDetails {
    pub name: String,
    pub description: String,
    pub soul: String,
    pub model_provider: String,
    pub model: String,
    /// The profile's installed skills (enabled unless in `skills.disabled`), its toolsets and its
    /// MCP servers (`methods_profiles.py:366-386`), for the create dialog's Advanced picks
    /// (`create-dialog.tsx:431-467`).
    #[uniffi(default = [])]
    pub skills: Vec<CapabilityPick>,
    #[uniffi(default = [])]
    pub toolsets: Vec<CapabilityPick>,
    #[uniffi(default = [])]
    pub mcp_servers: Vec<CapabilityPick>,
    /// `tools.enabled_toolsets` is explicit (`toolsets_pinned`).
    #[uniffi(default = false)]
    pub toolsets_pinned: bool,
}

/// One skill / toolset / MCP server of a profile and whether it is on (`CapabilityEntry`,
/// `ToolsetEntry`, `McpServerEntry`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CapabilityPick {
    pub name: String,
    pub enabled: bool,
    #[uniffi(default = "")]
    pub label: String,
}

fn capability_picks(v: Option<&Value>) -> Vec<CapabilityPick> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(CapabilityPick {
                name: opt_str_field(e, "name").filter(|n| !n.is_empty())?,
                enabled: e.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                label: str_field(e, "label"),
            })
        })
        .collect()
}

/// What `profiles.configure` should change (`methods_profiles.py:390-413`); `None` leaves a section
/// alone. `model` and `provider` travel together.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct ProfileConfigureRequest {
    #[uniffi(default = None)]
    pub soul: Option<String>,
    #[uniffi(default = None)]
    pub description: Option<String>,
    #[uniffi(default = None)]
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub provider: Option<String>,
    /// Resend of a guarded model pick the user confirmed (`confirm_expensive_model`).
    #[uniffi(default = false)]
    pub confirm_expensive_model: bool,
    /// The Advanced picks (`capabilityPayload`, `create-dialog.tsx:136-160`), each replacing the
    /// whole section (`methods_profiles.py:617-646`): skills turned off, the toolset pin (`[]`
    /// clears it), the MCP servers on.
    #[uniffi(default = None)]
    pub disabled_skills: Option<Vec<String>>,
    #[uniffi(default = None)]
    pub enabled_toolsets: Option<Vec<String>>,
    #[uniffi(default = None)]
    pub enabled_mcp_servers: Option<Vec<String>>,
}

/// `profiles.configure`'s answer: each section's outcome, and a guarded model's question (nothing
/// was written for it yet).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileConfigureOutcome {
    pub ok: bool,
    /// Section → applied (`soul`, `description`, `model`, …).
    pub applied: HashMap<String, bool>,
    pub confirm_required: bool,
    pub confirm_message: Option<String>,
}

/// `profiles.create` (`methods_profiles.py:299-350`, contract `ProfilesCreateParams`).
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct ProfileCreateRequest {
    pub name: String,
    #[uniffi(default = None)]
    pub description: Option<String>,
    /// Duplicate: copy this profile's config, skills, SOUL and memory (`profile-ops.ts:377-381`).
    #[uniffi(default = None)]
    pub clone_from: Option<String>,
    #[uniffi(default = None)]
    pub soul: Option<String>,
    #[uniffi(default = None)]
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub provider: Option<String>,
    /// Ask for the receipt `hermes profile create` prints (`report`).
    #[uniffi(default = false)]
    pub report: bool,
}

/// `ProfileCreateReceipt`: what `hermes profile create` prints about the new profile, read on the
/// gateway that made it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileCreateReceipt {
    pub path: String,
    pub display_path: String,
    pub launch_label: String,
    pub source_label: String,
    pub skills_synced: Option<i64>,
    pub skills_opted_out: bool,
    pub alias_path: Option<String>,
    pub alias_collision: Option<String>,
    /// What was copied from the launch profile: `true` / `false` / `shared`.
    pub mirrored: HashMap<String, String>,
    pub warnings: Vec<String>,
    pub cloned_plugins: Vec<String>,
    pub memory_provider: Option<String>,
    pub channels_left_behind: Vec<String>,
    pub shared_channels: Vec<String>,
    pub served_now: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileCreateOutcome {
    pub name: String,
    pub path: String,
    pub soul_written: bool,
    pub model_set: bool,
    pub warnings: Vec<String>,
    pub receipt: Option<ProfileCreateReceipt>,
    /// A receipt came back with a field missing or of the wrong type: the contract says a client
    /// treats that as an unknown outcome, so `receipt` is `None` and this is set.
    pub receipt_unreadable: bool,
}

/// `profiles.get_asset` (`methods_profiles.py:454-468`): absent is `found: false`, not an error.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileAsset {
    pub found: bool,
    pub mime: Option<String>,
    pub size: Option<u64>,
    /// A `data:` URL.
    pub data: Option<String>,
}

/// `DELETE /api/profiles/{name}` (`hermes_cli/web_routers/profiles.py:885-902`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileDeleteOutcome {
    /// The gateway had no such profile (its 404): gone already, which is what the user asked for.
    pub already_absent: bool,
    /// The directory is gone but the identity settlement is still pending; `retry_command` finishes it.
    pub settlement_pending: bool,
    pub retry_command: Option<String>,
}

/// A cron job as the Routines pane reads it from `cron.manage` (`types.ts:331-350` `RoutineJob`,
/// contract `CronJobRow`): the id is `job_id` and the schedule a display string.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RoutineJob {
    pub job_id: String,
    pub name: String,
    pub schedule: String,
    pub enabled: bool,
    pub state: Option<String>,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub prompt_preview: String,
    pub deliver: Option<String>,
    pub model: Option<String>,
    pub workdir: Option<String>,
    pub repeat: Option<String>,
    pub paused_reason: Option<String>,
    pub last_fire_error: Option<String>,
    pub last_delivery_error: Option<String>,
}

/// `cron.manage {action: list}` (`cron.tsx:84-88`): `scoped` names the profile the owner scoped the
/// store to; an older gateway omits it and the pane keeps the `[bot:<name>]` filter.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RoutineList {
    pub jobs: Vec<RoutineJob>,
    pub scoped: Option<String>,
    /// Legacy delegated routines the list paused on the way (`cron.tsx:136-164`).
    pub paused_legacy: Vec<String>,
}

/// The Routines pane's row actions (`cron.tsx:507` `act`); the contract's `CronAction` has no
/// run-now, so neither does the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RoutineAction {
    Pause,
    Resume,
    Remove,
}

/// The bot's forever chat, found or made (`canonical-chat.ts:478-721`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotChatOpen {
    /// The session to show: the lineage tip of an existing chat (resume it), or the new one.
    pub session_id: String,
    /// The durable registry row that names the chat.
    pub registry_id: String,
    /// A new chat was made; `snapshot` is its (already attached) snapshot.
    pub created: bool,
    /// The early `session.title` landed. A new chat that is not titled needs the compat kickoff
    /// (`canonical-chat.ts:624-631`): an older gateway prunes an empty lazy session.
    pub titled: bool,
    /// Another writer took the title first and its chat was adopted (`:583-605`).
    pub adopted: bool,
    pub snapshot: Option<SessionSnapshot>,
    /// Rows a transcript read of the existing chat paints, when the gateway reported them.
    pub message_count: Option<u32>,
}

// MARK: - Parsing

fn opt_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).map(|n| n.min(u64::from(u32::MAX)) as u32)
}

fn nonempty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub(crate) fn bot_session(v: Option<&Value>) -> Option<BotSession> {
    let v = v.filter(|v| v.is_object())?;
    Some(BotSession {
        id: nonempty(opt_str_field(v, "id"))?,
        resolved_id: nonempty(opt_str_field(v, "resolved_id")),
        title: opt_str_field(v, "title"),
        root_title: opt_str_field(v, "root_title"),
        preview: nonempty(opt_str_field(v, "preview")),
        last_active: opt_f64(v, "last_active").or_else(|| opt_f64(v, "started_at")),
        message_count: opt_u32(v, "message_count"),
        live_message_count: opt_u32(v, "live_message_count"),
    })
}

pub(crate) fn bot_meta(v: Option<&Value>) -> Option<BotMeta> {
    let v = v.filter(|v| v.is_object())?;
    let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let flag = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
    Some(BotMeta {
        title: text("title"),
        description: text("description"),
        color: text("color").filter(|c| !c.is_empty()),
        shape: text("shape").filter(|c| !c.is_empty()),
        custom: flag("custom"),
        hidden: flag("hidden"),
        pinned: flag("pinned"),
        image_kind: text("imageKind"),
        created: opt_f64(v, "created"),
        section_id: text("sectionId"),
        section_name: text("sectionName"),
    })
}

/// One `profiles.list` row (`CanonicalProfileRow`). `ui_meta_revisions` is always present on a
/// gateway with the owner's CAS (`methods_profiles.py:250-258`); its absence means none.
pub(crate) fn profile_row(row: &Value) -> Option<ProfileSummary> {
    let ui_meta = row.get("ui_meta").filter(|m| m.is_object());
    let revisions = row.get("ui_meta_revisions").filter(|r| r.is_object());
    Some(ProfileSummary {
        name: opt_str_field(row, "name")?,
        display_name: nonempty(opt_str_field(row, "display_name")),
        is_default: row.get("is_default").and_then(Value::as_bool).unwrap_or(false),
        model: opt_str_field(row, "model"),
        provider: opt_str_field(row, "provider"),
        description: nonempty(opt_str_field(row, "description")),
        path: opt_str_field(row, "path"),
        has_avatar: row.get("has_avatar").and_then(Value::as_bool).unwrap_or(false),
        previous_names: str_list(row.get("previous_names")),
        canonical_session: bot_session(row.get("canonical_session")),
        last_session: bot_session(row.get("last_session")),
        bot_meta: bot_meta(ui_meta.and_then(|m| m.get(BOTS_META_KEY))),
        ui_meta_json: ui_meta.map(Value::to_string),
        bot_meta_revision: revisions.map(|r| r.get(BOTS_META_KEY).and_then(Value::as_i64).unwrap_or(0).max(0)),
    })
}

/// The `color` a patch stores: a preset (by id or by its first stop) as its first-stop hex, Auto as
/// `""`, and any other value (a legacy hex, the official desktop's `hsl(…)`) verbatim, so copying
/// a bot's meta never rewrites a colour this app did not pick.
fn stored_color(value: &str) -> String {
    let value = value.trim();
    match PRESETS.iter().find(|p| p.id.eq_ignore_ascii_case(value) || p.a.eq_ignore_ascii_case(value)) {
        Some(preset) => preset.a.to_owned(),
        None => value.to_owned(),
    }
}

fn patch_fields(patch: &BotMetaPatch) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |key: &str, v: Option<Value>| {
        if let Some(v) = v {
            out.insert(key.into(), v);
        }
    };
    put("title", patch.title.as_ref().map(|t| json!(t.trim())));
    put("description", patch.description.as_ref().map(|t| json!(t.trim())));
    put("color", patch.color.as_deref().map(|t| json!(stored_color(t))));
    put("shape", patch.shape.as_deref().map(str::trim).filter(|s| !s.is_empty())
        .map(|s| Value::String(wire_shape(s).unwrap_or_else(|| s.to_owned()))));
    put("custom", patch.custom.map(|b| json!(b)));
    put("hidden", patch.hidden.map(|b| json!(b)));
    put("pinned", patch.pinned.map(|b| json!(b)));
    put("imageKind", patch.image_kind.as_ref().map(|t| json!(t)));
    put("created", patch.created.map(|t| json!(t)));
    out
}

/// `persistBotMetaPatch`'s write (`data.ts:388-405`): the patch over the namespace as the server
/// holds it now, minus the dead `chat` pointer; the image never rides `ui_meta` (it is an asset).
pub(crate) fn merged_bot_meta(server: &Value, patch: &BotMetaPatch) -> Value {
    // `const { chat: _chat, ...base } = server.meta; const { image, pet, ...fields } = patch`:
    // only the patch loses `image` / `pet` (a patch never carries them here); the server's stay.
    let mut base = server.as_object().cloned().unwrap_or_default();
    base.remove("chat");
    if patch.shape.as_deref() == Some("") {
        base.remove("shape");
    }
    for (key, value) in patch_fields(patch).into_iter().filter(|(k, _)| k != "image" && k != "pet") {
        base.insert(key, value);
    }
    Value::Object(base)
}

fn routine_job(v: &Value) -> Option<RoutineJob> {
    let text = |key: &str| v.get(key).filter(|x| !x.is_null()).map(crate::protocol::value_text).filter(|s| !s.trim().is_empty());
    Some(RoutineJob {
        job_id: opt_str_field(v, "job_id").or_else(|| opt_str_field(v, "id"))?,
        name: str_field(v, "name"),
        schedule: text("schedule").unwrap_or_else(|| "?".into()),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        state: text("state"),
        next_run_at: text("next_run_at"),
        last_run_at: text("last_run_at"),
        last_status: text("last_status"),
        prompt_preview: text("prompt_preview").or_else(|| text("prompt")).unwrap_or_default(),
        deliver: text("deliver"),
        model: text("model"),
        workdir: text("workdir"),
        repeat: text("repeat"),
        paused_reason: text("paused_reason"),
        last_fire_error: text("last_fire_error"),
        last_delivery_error: text("last_delivery_error"),
    })
}

/// `isLegacyDelegatedRoutine` (`cron.tsx:93-103`): a `[bot:<name>]` job whose prompt still wraps
/// the old `hermes -p <bot> chat` delegation.
pub fn is_legacy_delegated_routine(job: &RoutineJob) -> bool {
    const PREFIX: &str = "You are running the scheduled routine \"";
    routine_bot(&job.name).is_some() && job.prompt_preview.starts_with(PREFIX)
}

/// The bot a `[bot:<name>]` job names (`cron.tsx:90-94` `routineBot`), lower-cased.
fn routine_bot(name: &str) -> Option<String> {
    routine_tag(name).map(|(tag, _)| tag.to_lowercase())
}

/// `BOT_TAG_RE` (`cron.tsx:76`, `/^\[bot:([a-z0-9][a-z0-9_-]*)\]\s*/i`): the tag and what follows
/// the tag and its whitespace.
fn routine_tag(name: &str) -> Option<(&str, &str)> {
    let rest = name.get(..5).filter(|p| p.eq_ignore_ascii_case("[bot:")).map(|_| &name[5..])?;
    let (tag, after) = rest.split_once(']')?;
    let mut chars = tag.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    valid.then(|| (tag, after.trim_start()))
}

/// The jobs the pane shows for `bot` (`cron.tsx:205-220` `selectRoutineJobs`): all of them when the
/// owner scoped the store to this profile, else those tagged `[bot:<bot>]` (untagged ones belong
/// to `default`).
#[uniffi::export]
pub fn routine_jobs_for_bot(list: RoutineList, bot: String) -> Vec<RoutineJob> {
    let norm = |s: &str| s.trim().to_lowercase();
    if list.scoped.as_deref().map(norm) == Some(norm(&bot)) {
        return list.jobs;
    }
    list.jobs.into_iter().filter(|j| routine_bot(&j.name).unwrap_or_else(|| "default".into()) == norm(&bot)).collect()
}

/// A routine's title without its `[bot:<name>]` tag (`cron.tsx:96-98` `routineTitle`).
#[uniffi::export]
pub fn routine_title(job: RoutineJob) -> String {
    // `(job?.name || '').replace(BOT_TAG_RE, '') || c.untitled` (`i18n.ts` `cron.untitled`).
    let title = routine_tag(&job.name).map_or(job.name.as_str(), |(_, after)| after);
    if title.is_empty() { "Untitled job".into() } else { title.to_owned() }
}

/// `isLegacyDelegatedRoutine`, exported for the pane (its switch is disabled for such a job).
#[uniffi::export]
pub fn routine_is_legacy_delegated(job: RoutineJob) -> bool {
    is_legacy_delegated_routine(&job)
}

fn parse_receipt(v: &Value) -> Option<ProfileCreateReceipt> {
    let o = v.as_object()?;
    let string = |k: &str| o.get(k)?.as_str().map(str::to_owned);
    let nullable_string = |k: &str| -> Option<Option<String>> {
        match o.get(k)? {
            Value::Null => Some(None),
            Value::String(s) => Some(Some(s.clone())),
            _ => None,
        }
    };
    let strings = |k: &str| -> Option<Vec<String>> {
        o.get(k)?.as_array()?.iter().map(|x| x.as_str().map(str::to_owned)).collect()
    };
    let skills_synced = match o.get("skills_synced")? {
        Value::Null => None,
        n => Some(n.as_i64()?),
    };
    let served_now = match o.get("served_now")? {
        Value::Null => None,
        b => Some(b.as_bool()?),
    };
    let mut mirrored = HashMap::new();
    for (key, value) in o.get("mirrored")?.as_object()? {
        let word = match value {
            Value::Bool(b) => b.to_string(),
            Value::String(s) if s == "shared" => s.clone(),
            _ => return None,
        };
        mirrored.insert(key.clone(), word);
    }
    Some(ProfileCreateReceipt {
        path: string("path")?,
        display_path: string("display_path")?,
        launch_label: string("launch_label")?,
        source_label: string("source_label")?,
        skills_synced,
        skills_opted_out: o.get("skills_opted_out")?.as_bool()?,
        alias_path: nullable_string("alias_path")?,
        alias_collision: nullable_string("alias_collision")?,
        mirrored,
        warnings: strings("warnings")?,
        cloned_plugins: strings("cloned_plugins")?,
        memory_provider: nullable_string("memory_provider")?,
        channels_left_behind: strings("channels_left_behind")?,
        shared_channels: strings("shared_channels")?,
        served_now,
    })
}

/// `isCanonicalBotChatHistory` (`canonical-chat.ts:201-206`): the registry row is the one whose
/// lineage-root title is "Bot Chat"; a windowed listing without `root_title` matches on `title`.
fn is_bot_chat_row(row: &Value) -> bool {
    let root = row.get("root_title").and_then(Value::as_str).unwrap_or_default().trim();
    let title = row.get("title").and_then(Value::as_str).unwrap_or_default().trim();
    root == BOT_CHAT_TITLE || (root.is_empty() && title == BOT_CHAT_TITLE)
}

/// `isMissingSessionError` (`canonical-chat.ts:214-230`): a definitive "this id is gone".
fn is_missing_session(e: &HermesError) -> bool {
    let message = match e {
        HermesError::Refused { reason, message } => {
            if reason == "not_found" {
                return true;
            }
            message
        }
        HermesError::Rpc { message, .. } => message,
        _ => return false,
    };
    let m = message.trim().trim_end_matches(['.', '!']).to_lowercase();
    let m = m.strip_prefix("4001").map(|r| r.trim_start().trim_start_matches([':', ',', '-']).trim_start()).unwrap_or(&m);
    m == "not_found" || m == "session not found"
}

/// `isLiveHiddenBotChatProbe` (`canonical-chat.ts:235-247`): the pointer is still a live "Bot Chat".
fn is_live_bot_chat_probe(info: &Value) -> bool {
    info.is_object()
        && info.get("archived").and_then(Value::as_bool) != Some(true)
        && info.get("title").and_then(Value::as_str).unwrap_or_default().trim() == BOT_CHAT_TITLE
}

fn error_text(e: &HermesError) -> String {
    match e {
        HermesError::Refused { message, .. } | HermesError::Rpc { message, .. } | HermesError::Unavailable { message } => message.clone(),
        other => other.to_string(),
    }
}

fn method_missing(e: &HermesError) -> bool {
    matches!(e, HermesError::Rpc { code: -32601, .. })
}

fn confirm_registry_error(profile: &str) -> HermesError {
    HermesError::Unavailable { message: format!("Could not confirm {profile}'s Bot Chat registry — not starting a new chat") }
}

struct ServerBotMeta {
    meta: Value,
    revision: Option<i64>,
}

/// What a duplicate is called (`profile-ops.ts:353-375`): `<base>-2`, `-3`, … — the first name the
/// gateway does not list. The base is cut, never the suffix, so a 64-character name still fits.
#[uniffi::export]
pub fn duplicate_profile_name(base: String, taken: Vec<String>) -> Option<String> {
    (2..100).map(|n| {
        let suffix = format!("-{n}");
        let keep = 64usize.saturating_sub(suffix.len());
        format!("{}{suffix}", base.chars().take(keep).collect::<String>())
    }).find(|candidate| !taken.contains(candidate))
}

// MARK: - BotRoster & BotCapabilities client-side rules (`BotRoster.swift`, `BotCapabilities.swift`, `HermesAppModel+Bots.swift:746-783`)

/// `PRIMARY_AVATAR_COLOR` (`avatar.tsx:1130-1131`).
pub const BOT_PRIMARY_COLOR_HEX: &str = "#8b5cf6";
pub const BOT_AVATAR_SHAPES: &[&str] = &["circle", "pebble", "squircle", "capsule", "triangle", "hexagon", "cloud", "droplet"];
/// The kickoff a brand-new bot is born with (`i18n.ts:234` `bot.kickoff`).
pub const BOT_KICKOFF_TEXT: &str = "Hey, tell me about yourself!";
/// `chat-empty.tsx` / `i18n.ts:233` `bot.chatEmpty`.
pub const BOT_CHAT_EMPTY_TEXT: &str = "Say something to get started.";
/// The palette item's hint (`plugin.tsx:738-752`, `i18n.ts:219` `bot.createFirstHint`).
pub const BOT_CREATE_FIRST_HINT: &str = "Open the Bots pane and hit “New bot”.";
/// Desktop's notice for a rerouted `/new` (`plugin.tsx:791-797`).
pub const BOT_NEVER_RESETS_NOTICE: &str = "This chat never resets. Bot chats are one continuous conversation — compacting instead. For a throwaway session with this bot, use Sessions mode.";
/// Avatar square edge in pixels (`BotAvatarImage.edge`).
pub const BOT_AVATAR_EDGE: u32 = 256;
/// Max avatar PNG byte size (`BotAvatarImage.maxBytes`, `methods_profiles.py:441`).
pub const BOT_AVATAR_MAX_BYTES: u32 = 2_000_000;
/// Toolsets the Capabilities page never lists (`lib/desktop-toolsets.ts:11-24`).
pub const BOT_HIDDEN_TOOLSETS: &[&str] = &["discord", "discord_admin", "yuanbao", "context_engine", "moa"];

#[uniffi::export]
pub fn bot_primary_color_hex() -> String {
    BOT_PRIMARY_COLOR_HEX.into()
}

#[uniffi::export]
pub fn bot_avatar_shapes() -> Vec<String> {
    BOT_AVATAR_SHAPES.iter().map(|s| (*s).to_owned()).collect()
}

#[uniffi::export]
pub fn bot_kickoff_text() -> String {
    BOT_KICKOFF_TEXT.into()
}

#[uniffi::export]
pub fn bot_chat_empty_text() -> String {
    BOT_CHAT_EMPTY_TEXT.into()
}

#[uniffi::export]
pub fn bot_create_first_hint() -> String {
    BOT_CREATE_FIRST_HINT.into()
}

#[uniffi::export]
pub fn bot_never_resets_notice() -> String {
    BOT_NEVER_RESETS_NOTICE.into()
}

#[uniffi::export]
pub fn bot_avatar_edge() -> u32 {
    BOT_AVATAR_EDGE
}

#[uniffi::export]
pub fn bot_avatar_max_bytes() -> u32 {
    BOT_AVATAR_MAX_BYTES
}

#[uniffi::export]
pub fn bot_hidden_toolsets() -> Vec<String> {
    BOT_HIDDEN_TOOLSETS.iter().map(|s| (*s).to_owned()).collect()
}

/// One row of the roster (desktop `RosterRow`, `types.ts:98-144`; `BotRoster.swift:13-50`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RosterBot {
    pub gateway_id: String,
    pub gateway_name: String,
    pub profile: ProfileSummary,
    #[uniffi(default = false)]
    pub hermes_handle_taken: bool,
    #[uniffi(default = true)]
    pub reachable: bool,
}

impl RosterBot {
    pub fn id(&self) -> String {
        format!("{}::{}", self.gateway_id, self.profile.name)
    }

    pub fn name(&self) -> &str {
        &self.profile.name
    }

    pub fn meta(&self) -> Option<&BotMeta> {
        self.profile.bot_meta.as_ref()
    }

    pub fn is_hidden(&self) -> bool {
        self.meta().is_some_and(|m| m.hidden)
    }

    pub fn is_pinned(&self) -> bool {
        self.meta().is_some_and(|m| m.pinned)
    }

    pub fn is_default(&self) -> bool {
        self.profile.name.trim().eq_ignore_ascii_case("default")
    }

    pub fn canonical_ids(&self) -> Vec<String> {
        let Some(s) = &self.profile.canonical_session else { return Vec::new() };
        let mut out = Vec::new();
        if !s.id.is_empty() {
            out.push(s.id.clone());
        }
        if let Some(r) = &s.resolved_id {
            if !r.is_empty() {
                out.push(r.clone());
            }
        }
        out
    }

    pub fn activity_session(&self) -> Option<&BotSession> {
        self.profile.canonical_session.as_ref()
    }

    pub fn activity_ms(&self) -> f64 {
        let created = self.meta().and_then(|m| m.created).unwrap_or(0.0);
        let active = self.activity_session().and_then(|s| s.last_active).unwrap_or(0.0) * 1000.0;
        created.max(active)
    }
}

/// One gateway's input to `bot_roster_union` (`BotRules.union`, `BotRoster.swift:86`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotGatewayRosterInput {
    pub gateway_id: String,
    pub gateway_name: String,
    pub profiles: Vec<ProfileSummary>,
    #[uniffi(default = true)]
    pub reachable: bool,
}

/// Gateway id and name for `bot_roster_sections` (`BotRules.sections`, `BotRoster.swift:119`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotGatewayOption {
    pub id: String,
    pub name: String,
}

/// A section of the Bots pane (`BotRosterSection`, `BotRoster.swift:63-67`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotRosterSection {
    pub id: String,
    pub title: Option<String>,
    pub bots: Vec<RosterBot>,
}

/// One `@` completion a bot contributes (`BotMentionItem`, `BotRoster.swift:53-59`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotMentionItem {
    pub insert: String,
    pub meta: String,
    pub handles: Vec<String>,
}

/// Result of `bot_middleware` (`BotRules.middleware`, `BotRoster.swift:327`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BotMiddlewareOutput {
    pub text: String,
    pub compacted: bool,
}

/// How a bot's avatar is drawn (`BotAppearance`, `BotRoster.swift:512-524`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotAppearance {
    pub shape: String,
    pub themed: bool,
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub is_dark: bool,
    pub seed: u32,
    pub gaze: u8,
}

/// RGB triple for `bot_parse_color`, `bot_rgb_from_hex` and `bot_hsl_to_rgb`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct BotRgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

/// A picked avatar image (`BotAvatarPick`, `HermesAppModel+Bots.swift:62-66`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum BotAvatarPick {
    Image { data_url: String },
    TooLarge,
    Unreadable,
}

/// Section kind for `BotCapabilityPicks` (`BotCapabilities.swift:35`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BotCapabilityKind {
    Skills,
    Toolsets,
    Mcp,
}

/// The bot editor's capability picks (`BotCapabilityPicks`, `BotCapabilities.swift:7-63`).
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct BotCapabilityPicks {
    #[uniffi(default = [])]
    pub skills: Vec<CapabilityPick>,
    #[uniffi(default = [])]
    pub toolsets: Vec<CapabilityPick>,
    #[uniffi(default = [])]
    pub mcp: Vec<CapabilityPick>,
    #[uniffi(default = false)]
    pub dirty_skills: bool,
    #[uniffi(default = false)]
    pub dirty_toolsets: bool,
    #[uniffi(default = false)]
    pub dirty_mcp: bool,
}

/// The union of every gateway's `profiles.list` (`BotRules.union`, `BotRoster.swift:86-98`).
#[uniffi::export]
pub fn bot_roster_union(rosters: Vec<BotGatewayRosterInput>) -> Vec<RosterBot> {
    let mut out = Vec::new();
    for roster in rosters {
        let hermes_taken = roster.profiles.iter().any(|p| p.name.trim() == "hermes");
        for profile in roster.profiles {
            let hermes_handle_taken = hermes_taken && profile.name.trim() == "default";
            out.push(RosterBot {
                gateway_id: roster.gateway_id.clone(),
                gateway_name: roster.gateway_name.clone(),
                profile,
                hermes_handle_taken,
                reachable: roster.reachable,
            });
        }
    }
    out
}

/// `preferReachableSameNameRows` (`BotRules.preferReachable`, `BotRoster.swift:102-105`).
#[uniffi::export]
pub fn bot_roster_prefer_reachable(bots: Vec<RosterBot>) -> Vec<RosterBot> {
    let reachable_names: std::collections::HashSet<String> = bots
        .iter()
        .filter(|b| b.reachable)
        .map(|b| b.name().to_owned())
        .collect();
    bots.into_iter()
        .filter(|b| b.reachable || !reachable_names.contains(b.name()))
        .collect()
}

/// `sortRosterBots` (`BotRules.ordered`, `BotRoster.swift:109-115`): pinned first, then most recent activity.
#[uniffi::export]
pub fn bot_roster_ordered(bots: Vec<RosterBot>) -> Vec<RosterBot> {
    let mut indexed: Vec<(usize, RosterBot)> = bots.into_iter().enumerate().collect();
    indexed.sort_by(|(ia, a), (ib, b)| {
        if a.is_pinned() != b.is_pinned() {
            return b.is_pinned().cmp(&a.is_pinned());
        }
        let act_a = a.activity_ms();
        let act_b = b.activity_ms();
        if act_a != act_b {
            return act_b.partial_cmp(&act_a).unwrap_or(std::cmp::Ordering::Equal);
        }
        ia.cmp(ib)
    });
    indexed.into_iter().map(|(_, b)| b).collect()
}

/// The pane's sections (`BotRules.sections`, `BotRoster.swift:119-127`).
#[uniffi::export]
pub fn bot_roster_sections(bots: Vec<RosterBot>, gateways: Vec<BotGatewayOption>) -> Vec<BotRosterSection> {
    let listed: std::collections::HashSet<&str> = bots.iter().map(|b| b.gateway_id.as_str()).collect();
    let options: Vec<&BotGatewayOption> = gateways.iter().filter(|g| listed.contains(g.id.as_str())).collect();
    if options.len() <= 1 {
        return vec![BotRosterSection { id: "all".into(), title: None, bots }];
    }
    options
        .into_iter()
        .filter_map(|option| {
            let rows: Vec<RosterBot> = bots.iter().filter(|b| b.gateway_id == option.id).cloned().collect();
            (!rows.is_empty()).then(|| BotRosterSection {
                id: option.id.clone(),
                title: Some(option.name.clone()),
                bots: rows,
            })
        })
        .collect()
}

/// `filterBots` (`BotRules.filter`, `BotRoster.swift:131-141`).
#[uniffi::export]
pub fn bot_roster_filter(bots: Vec<RosterBot>, query: String, focused_gateway_id: Option<String>) -> Vec<RosterBot> {
    let mut needle = query.trim().to_lowercase();
    if let Some(stripped) = needle.strip_prefix('@') {
        needle = stripped.to_owned();
    }
    if needle.is_empty() {
        return bots;
    }
    let focused = focused_gateway_id.as_deref();
    bots.into_iter()
        .filter(|bot| {
            let meta_desc = bot.meta().and_then(|m| m.description.as_deref()).unwrap_or("");
            let prof_desc = bot.profile.description.as_deref().unwrap_or("");
            let role = format!("{meta_desc} {prof_desc}").to_lowercase();
            let remote = focused != Some(bot.gateway_id.as_str());
            let fields = [
                bot_display_name(bot.clone(), remote),
                bot.name().to_owned(),
                bot_handle_for_bot(bot.clone()),
                bot.gateway_name.clone(),
                role,
                bot.activity_session().and_then(|s| s.preview.clone()).unwrap_or_default(),
            ];
            fields.iter().any(|f| f.to_lowercase().contains(&needle))
        })
        .collect()
}

/// `botHandle` (`BotRules.handle`, `BotRoster.swift:147-151`).
#[uniffi::export]
pub fn bot_handle(name: String, hermes_handle_taken: bool) -> String {
    if name.trim().eq_ignore_ascii_case("default") && !hermes_handle_taken {
        "hermes".into()
    } else {
        name
    }
}

#[uniffi::export]
pub fn bot_handle_for_bot(bot: RosterBot) -> String {
    bot_handle(bot.profile.name.clone(), bot.hermes_handle_taken)
}

/// `@handle`, then the bot chat's last preview if present (`BotRules.subtitle`, `BotRoster.swift:154-160`).
#[uniffi::export]
pub fn bot_subtitle(bot: RosterBot) -> String {
    let handle = format!("@{}", bot_handle_for_bot(bot.clone()));
    let raw_preview = bot.activity_session().and_then(|s| s.preview.as_deref()).unwrap_or("");
    let preview = raw_preview.split_whitespace().collect::<Vec<_>>().join(" ");
    if preview.is_empty() {
        handle
    } else {
        format!("{handle} · {preview}")
    }
}

/// `displayName` (`BotRules.displayName`, `BotRoster.swift:165-175`).
#[uniffi::export]
pub fn bot_display_name(bot: RosterBot, remote: bool) -> String {
    let title = bot.meta().and_then(|m| m.title.as_deref()).map(str::trim).unwrap_or("");
    let display = bot.profile.display_name.as_deref().map(str::trim).unwrap_or("");
    // Gateway identity is shown separately. Keep stored titles for named profiles.
    let _ = remote;
    if bot.is_default() {
        return "Hermes".into();
    }
    if !title.is_empty() {
        return title.to_owned();
    }
    if !display.is_empty() {
        return display.to_owned();
    }
    let words = bot
        .profile
        .name
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    bot_title_case(words.trim().to_owned())
}

/// `raw.replace(/\b\w/g, ch => ch.toUpperCase())` (`BotRules.titleCase`, `BotRoster.swift:178-187`).
#[uniffi::export]
pub fn bot_title_case(text: String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_is_word = false;
    for ch in text.chars() {
        let is_word = ch.is_ascii() && (ch.is_ascii_alphabetic() || ch.is_ascii_digit() || ch == '_');
        if is_word && !previous_is_word {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
        } else {
            out.push(ch);
        }
        previous_is_word = is_word;
    }
    out
}

/// `mentionNameForms` (`BotRules.mentionNameForms`, `BotRoster.swift:192-206`).
#[uniffi::export]
pub fn bot_mention_name_forms(value: Option<String>) -> Vec<String> {
    let name = value.unwrap_or_default().trim().to_lowercase();
    if name.is_empty() {
        return Vec::new();
    }
    let is_mention_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
    let mut slug = String::new();
    for ch in name.chars() {
        if is_mention_char(ch) {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    let collapsed: String = name.chars().filter(|c| is_mention_char(*c)).collect();
    let is_valid = |s: &str| {
        let mut chars = s.chars();
        chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && chars.all(is_mention_char)
            && !matches!(s, "all" | "everyone" | "user" | "default" | "hermes")
    };
    let mut forms = Vec::new();
    for form in [slug, collapsed] {
        if !forms.contains(&form) && is_valid(&form) {
            forms.push(form);
        }
    }
    forms
}

fn friendly_names(bot: &RosterBot) -> [Option<String>; 2] {
    [
        bot.meta().and_then(|m| m.title.clone()),
        bot.profile.display_name.clone(),
    ]
}

/// `botMentionTag` (`BotRules.mentionTag`, `BotRoster.swift:214-219`).
#[uniffi::export]
pub fn bot_mention_tag(bot: RosterBot) -> String {
    for friendly in friendly_names(&bot) {
        if let Some(form) = bot_mention_name_forms(friendly).into_iter().next() {
            return form;
        }
    }
    bot_handle_for_bot(bot)
}

/// `isActiveRosterBot` (`BotRules.isActive`, `BotRoster.swift:223-227`).
#[uniffi::export]
pub fn bot_is_active(bot: RosterBot, live_gateway_id: Option<String>, live_profile: Option<String>) -> bool {
    let Some(live_gw) = live_gateway_id else { return false };
    let raw_profile = live_profile.unwrap_or_default();
    let trimmed = raw_profile.trim();
    let active_name = if trimmed.is_empty() { "default" } else { trimmed };
    bot.gateway_id == live_gw && bot.name() == active_name
}

/// The `@` completions the roster contributes for `query` (`BotRules.mentionCompletions`, `BotRoster.swift:237-264`).
#[uniffi::export]
pub fn bot_mention_completions(
    query: String,
    roster: Vec<RosterBot>,
    live_gateway_id: Option<String>,
    live_profile: Option<String>,
) -> Vec<BotMentionItem> {
    let q = query.to_lowercase();
    let offered: Vec<RosterBot> = roster
        .iter()
        .filter(|b| !bot_is_active((*b).clone(), live_gateway_id.clone(), live_profile.clone()))
        .cloned()
        .collect();
    let live_gw = live_gateway_id.as_deref();
    let mut ordered: Vec<RosterBot> = offered
        .iter()
        .filter(|b| Some(b.gateway_id.as_str()) == live_gw)
        .cloned()
        .collect();
    ordered.extend(
        offered
            .iter()
            .filter(|b| Some(b.gateway_id.as_str()) != live_gw)
            .cloned(),
    );
    let local: Vec<RosterBot> = roster
        .iter()
        .filter(|b| Some(b.gateway_id.as_str()) == live_gw)
        .cloned()
        .collect();
    let mut tag_counts: HashMap<String, usize> = HashMap::new();
    for bot in offered.iter().filter(|b| Some(b.gateway_id.as_str()) == live_gw) {
        *tag_counts.entry(bot_mention_tag(bot.clone()).to_lowercase()).or_insert(0) += 1;
    }
    let mut items: Vec<BotMentionItem> = Vec::new();
    for bot in ordered {
        let handle = bot_handle_for_bot(bot.clone());
        let remote = Some(bot.gateway_id.as_str()) != live_gw;
        let display = bot_display_name(bot.clone(), remote);
        let tag = bot_mention_tag(bot.clone());
        if !q.is_empty()
            && !tag.to_lowercase().starts_with(&q)
            && !handle.to_lowercase().starts_with(&q)
            && !display.to_lowercase().starts_with(&q)
        {
            continue;
        }
        let qualified = !remote && tag_counts.get(&tag.to_lowercase()).copied().unwrap_or(0) > 1;
        let insert = if qualified {
            format!("@{tag}@{}", bot.gateway_id)
        } else {
            format!("@{tag}")
        };
        if items.iter().any(|i| i.insert.eq_ignore_ascii_case(&insert)) {
            continue;
        }
        if remote
            && !bot_resolve_mentions(
                insert.clone(),
                local.clone(),
                live_gateway_id.clone(),
                live_profile.clone(),
            )
            .is_empty()
        {
            continue;
        }
        let source = if bot.gateway_name.is_empty() {
            String::new()
        } else {
            format!(" · {}", bot.gateway_name)
        };
        items.push(BotMentionItem {
            insert,
            meta: format!("Bot · {display}{source}"),
            handles: if remote { Vec::new() } else { vec![format!("@{}", bot.profile.name)] },
        });
    }
    items.truncate(8);
    items
}

fn strip_code_blocks_and_inline_code(text: &str) -> String {
    use std::sync::LazyLock;
    static FENCED: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"```[\s\S]*?```").unwrap());
    static INLINE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"`[^`\n]*`").unwrap());
    let without_fenced = FENCED.replace_all(text, " ");
    INLINE.replace_all(&without_fenced, " ").into_owned()
}

/// `resolveRosterMentions` (`BotRules.resolveMentions`, `BotRoster.swift:269-305`).
#[uniffi::export]
pub fn bot_resolve_mentions(
    text: String,
    roster: Vec<RosterBot>,
    live_gateway_id: Option<String>,
    live_profile: Option<String>,
) -> Vec<RosterBot> {
    use std::sync::LazyLock;
    static MENTION_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(^|\s)@([a-z0-9][a-z0-9_-]*)(?:@([a-z0-9][a-z0-9_-]*))?").unwrap()
    });
    let prose = strip_code_blocks_and_inline_code(&text);
    let mut by_form: HashMap<String, Option<RosterBot>> = HashMap::new();
    let mut forms_by_bot: Vec<(RosterBot, std::collections::HashSet<String>)> = Vec::new();
    let candidates: Vec<RosterBot> = roster
        .into_iter()
        .filter(|b| !b.name().is_empty() && !bot_is_active(b.clone(), live_gateway_id.clone(), live_profile.clone()))
        .collect();
    for bot in &candidates {
        let mut forms: std::collections::HashSet<String> = [
            bot_handle_for_bot(bot.clone()).to_lowercase(),
            bot.name().to_lowercase(),
        ]
        .into_iter()
        .collect();
        for friendly in friendly_names(bot) {
            forms.extend(bot_mention_name_forms(friendly));
        }
        for form in forms.iter().filter(|f| !f.is_empty()) {
            match by_form.get(form) {
                Some(Some(existing)) => {
                    if existing.id() != bot.id() {
                        by_form.insert(form.clone(), None);
                    }
                }
                Some(None) => {}
                None => {
                    by_form.insert(form.clone(), Some(bot.clone()));
                }
            }
        }
        forms_by_bot.push((bot.clone(), forms));
    }
    for bot in &candidates {
        for name in &bot.profile.previous_names {
            for form in bot_mention_name_forms(Some(name.clone())) {
                by_form.entry(form).or_insert_with(|| Some(bot.clone()));
            }
        }
    }
    let mut mentioned: Vec<RosterBot> = Vec::new();
    for caps in MENTION_RE.captures_iter(&prose) {
        let token = caps[2].to_lowercase();
        let connection = caps.get(3).map(|m| m.as_str().to_lowercase()).unwrap_or_default();
        let bot: Option<RosterBot> = if connection.is_empty() {
            by_form.get(&token).and_then(Clone::clone)
        } else {
            forms_by_bot
                .iter()
                .find(|(b, forms)| b.gateway_id.to_lowercase() == connection && forms.contains(&token))
                .map(|(b, _)| b.clone())
        };
        let Some(bot) = bot else { continue };
        if !mentioned.iter().any(|m| m.id() == bot.id()) {
            mentioned.push(bot);
        }
    }
    mentioned
}

/// The identification note the middleware appends (`BotRules.mentionNote`, `BotRoster.swift:311-321`).
#[uniffi::export]
pub fn bot_mention_note(bots: Vec<RosterBot>) -> String {
    let lines: Vec<String> = bots
        .into_iter()
        .map(|bot| {
            let handle = bot_handle_for_bot(bot.clone());
            let title = bot
                .meta()
                .and_then(|m| m.title.as_deref())
                .map(str::trim)
                .unwrap_or("");
            let target = bot_handle(bot.profile.name.clone(), bot.hermes_handle_taken);
            let place = if handle != target {
                format!(" (message_agent target: \"{target}\")")
            } else {
                String::new()
            };
            let title_part = if title.is_empty() {
                String::new()
            } else {
                format!(" (\"{title}\")")
            };
            format!("@{handle} = agent profile \"{}\"{title_part}{place}", bot.profile.name)
        })
        .collect();
    format!(
        "\n\n[@mentions resolved from the Bot Mode roster — the user is referring to: {}. If they want one of these agents contacted, compose your own message and send it with your message_agent tool (agents on other connected machines are reachable too — the Desktop relays it); never forward the user\u{2019}s text verbatim. If this session has no message_agent tool, agent messaging is unavailable here — say so.]",
        lines.join("; ")
    )
}

/// `(^|\s)@[a-z0-9]…`: the draft tags someone (`BotRules.hasMentionToken`, `HermesAppModel+Bots.swift:748-750`).
#[uniffi::export]
pub fn bot_has_mention_token(text: String) -> bool {
    use std::sync::LazyLock;
    static TOKEN_RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)(^|\s)@[a-z0-9][a-z0-9_-]*").unwrap());
    TOKEN_RE.is_match(&text)
}

/// The composer middleware (`BotRules.middleware`, `BotRoster.swift:327-338`).
#[uniffi::export]
pub fn bot_middleware(
    text: String,
    roster: Vec<RosterBot>,
    live_gateway_id: Option<String>,
    live_profile: Option<String>,
    on_canonical_chat: bool,
) -> Option<BotMiddlewareOutput> {
    use std::sync::LazyLock;
    static NEW_RESET_RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^/(new|reset)\s*$").unwrap());
    if on_canonical_chat && NEW_RESET_RE.is_match(text.trim()) {
        return Some(BotMiddlewareOutput { text: "/compact".into(), compacted: true });
    }
    if !bot_has_mention_token(text.clone()) {
        return None;
    }
    let live_gw = live_gateway_id.as_deref();
    let local: Vec<RosterBot> = roster
        .into_iter()
        .filter(|b| Some(b.gateway_id.as_str()) == live_gw)
        .collect();
    let bots = bot_resolve_mentions(text.clone(), local, live_gateway_id, live_profile);
    if bots.is_empty() {
        return None;
    }
    Some(BotMiddlewareOutput { text: format!("{text}{}", bot_mention_note(bots)), compacted: false })
}

// MARK: - Avatar look (`BotRoster.swift:345-412`, `HermesAppModel+Bots.swift:752-783`)

/// `defaultShapeFor`'s hash: per char, its first UTF-16 unit, `h = h*31 + u` wrapping. Shape and
/// eyes both read it, so they can never drift apart.
pub fn bot_name_hash(name: &str) -> u32 {
    let mut hash: u32 = 0;
    for ch in name.chars() {
        let mut buf = [0u16; 2];
        let unit = u32::from(ch.encode_utf16(&mut buf)[0]);
        hash = hash.wrapping_mul(31).wrapping_add(unit);
    }
    hash
}

/// `defaultShapeFor` (`BotRules.defaultShape`, `BotRoster.swift:346-354`).
#[uniffi::export]
pub fn bot_default_shape(name: String) -> String {
    let hash = bot_name_hash(&name);
    BOT_AVATAR_SHAPES[(hash as usize) % BOT_AVATAR_SHAPES.len()].to_owned()
}

pub fn bot_gaze_index(seed: u32) -> u8 {
    ((seed / 8) % 6) as u8
}

/// `profileColor` (`BotRules.profileHue`, `BotRoster.swift:357-363`).
#[uniffi::export]
pub fn bot_profile_hue(name: String) -> Option<i32> {
    let key = name.trim();
    if key.is_empty() || key == "default" {
        return None;
    }
    let mut hash: u32 = 0;
    for unit in key.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    Some((hash % 360) as i32)
}

/// `#rrggbb` → RGB (`BotRules.rgb(hex:)`, `BotRoster.swift:392-396`).
#[uniffi::export]
pub fn bot_rgb_from_hex(hex: String) -> Option<BotRgb> {
    let digits = hex.trim_matches('#');
    if digits.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(digits, 16).ok()?;
    Some(BotRgb {
        r: f64::from((n >> 16) & 255) / 255.0,
        g: f64::from((n >> 8) & 255) / 255.0,
        b: f64::from(n & 255) / 255.0,
    })
}

/// HSL → RGB (`BotRules.hsl`, `BotRoster.swift:398-412`).
#[uniffi::export]
pub fn bot_hsl_to_rgb(h: f64, s: f64, l: f64) -> BotRgb {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r, g, b) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c / 2.0;
    BotRgb { r: r + m, g: g + m, b: b + m }
}

/// `#rrggbb` or `hsl(h s% l%)` (`BotRules.parseColor`, `BotRoster.swift:383-390`).
#[uniffi::export]
pub fn bot_parse_color(text: String) -> Option<BotRgb> {
    let t = text.trim();
    if t.starts_with('#') {
        return bot_rgb_from_hex(t.to_owned());
    }
    let rest = t.strip_prefix("hsl(")?;
    let numbers: Vec<f64> = rest
        .split(|c: char| " ,%()".contains(c))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    if numbers.len() < 3 {
        return None;
    }
    Some(bot_hsl_to_rgb(numbers[0], numbers[1] / 100.0, numbers[2] / 100.0))
}

/// The look a bot's avatar is drawn with (`BotRules.appearance`, `BotRoster.swift:367-380`).
#[uniffi::export]
pub fn bot_appearance(bot: RosterBot) -> BotAppearance {
    let seed = bot_name_hash(bot.name());
    let default = bot.is_default();
    let picked = bot.meta().and_then(|m| m.color.as_deref()).and_then(stored_preset);
    let hex = picked.map(|p| p.a.to_owned()).unwrap_or_else(|| bot_auto_color(bot.name().into()));
    let BotRgb { r, g, b } = bot_rgb_from_hex(hex).unwrap_or(BotRgb { r: 0.5, g: 0.5, b: 0.5 });
    let shape = bot.meta().and_then(|m| m.shape.clone()).and_then(bot_shape_pick)
        .unwrap_or_else(|| if default { "circle".into() } else { bot_default_shape(bot.name().into()) });
    BotAppearance {
        shape, themed: default && picked.is_none(), r, g, b,
        is_dark: (0.2126 * r + 0.7152 * g + 0.0722 * b) * 255.0 < 110.0,
        seed, gaze: if default { 0 } else { bot_gaze_index(seed) },
    }
}

#[uniffi::export]
pub fn bot_color_swatches() -> Vec<String> {
    PRESETS.iter().map(|p| p.a.into()).collect()
}

/// `isBackfilledFacePng` (`BotRules.isBackfilledFacePng`, `HermesAppModel+Bots.swift:753-760`).
#[uniffi::export]
pub fn bot_is_backfilled_face_png(data_url: String) -> bool {
    const PREFIX: &str = "data:image/png;base64,";
    let Some(rest) = data_url.strip_prefix(PREFIX) else { return false };
    let head: String = rest.chars().take(48).collect();
    let Some(bytes) = crate::workspace::decode_base64(&head) else { return false };
    if bytes.len() < 24 {
        return false;
    }
    let word = |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    word(16) == 160 && word(20) == 160
}

/// A prepared PNG as the `data:` URL `profiles.set_asset` takes (`BotAvatarImage.pick`, `HermesAppModel+Bots.swift:772-776`).
#[uniffi::export]
pub fn bot_avatar_pick(png: Option<Vec<u8>>) -> BotAvatarPick {
    let Some(png) = png else { return BotAvatarPick::Unreadable };
    if !png.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        return BotAvatarPick::Unreadable;
    }
    if png.len() > BOT_AVATAR_MAX_BYTES as usize {
        return BotAvatarPick::TooLarge;
    }
    BotAvatarPick::Image {
        data_url: format!("data:image/png;base64,{}", crate::workspace::encode_base64(&png)),
    }
}

/// The bytes of a `data:` URL (`BotAvatarImage.bytes`, `HermesAppModel+Bots.swift:779-782`).
#[uniffi::export]
pub fn bot_avatar_bytes(data_url: String) -> Option<Vec<u8>> {
    let (_, after) = data_url.split_once(',')?;
    crate::workspace::decode_base64(after)
}

// MARK: - SOUL & Routines (`BotRoster.swift:417-509`)

/// A profile row carrying only a name and a Bot Mode title (`BotRules.titled`, `BotRoster.swift:493-496`).
#[uniffi::export]
pub fn bot_titled_profile(name: String, title: String) -> ProfileSummary {
    let mut profile = ProfileSummary::named(&name, name == "default");
    if !title.is_empty() {
        profile.bot_meta = Some(BotMeta { title: Some(title), ..Default::default() });
    }
    profile
}

/// `messagingProtocolSection` (`BotRules.messagingProtocolSection`, `BotRoster.swift:417-463`).
#[uniffi::export]
pub fn bot_messaging_protocol_section(name: String, roster: Vec<RosterBot>) -> String {
    let teammates: Vec<&RosterBot> = roster.iter().filter(|b| b.name() != name).collect();
    let handle = roster
        .iter()
        .find(|b| b.name() == name)
        .map(|b| bot_handle_for_bot(b.clone()))
        .unwrap_or_else(|| bot_handle(name.clone(), false));
    let mut lines: Vec<String> = vec![
        "## Messaging other agents".into(),
        String::new(),
        "You work alongside other named agents. Every agent (including you) has".into(),
        "ONE canonical conversation titled \"Bot Chat\" — created with the agent,".into(),
        "so it always exists. Agent-to-agent messages are delivered straight".into(),
        "into it, like a DM. To message a teammate, run:".into(),
        String::new(),
        "```".into(),
        format!("hermes -p <agent-name> chat --in ~ -c \"Bot Chat\" --create-if-missing -Q -q \"Message from \u{1F916} {handle} (@{handle}): your message\""),
        String::new(),
        "Run the send with background=true and notify_on_complete=true on the".into(),
        "terminal tool, then finish your turn — the reply arrives later as a".into(),
        "background process notification. Never block waiting for it.".into(),
        "```".into(),
        String::new(),
        "(`--in ~ -c \"Bot Chat\" --create-if-missing` resumes their canonical".into(),
        "conversation in the home workspace, creating it if the target has no".into(),
        "\"Bot Chat\" yet. `-Q` keeps output clean. Always open with the".into(),
        format!("\"Message from \u{1F916} {handle} (@{handle}):\" prefix so they know"),
        "who is talking (the @handle lets the app show your avatar to them).".into(),
        "Their reply prints to stdout — relay the relevant part back to the".into(),
        "user, and say which agent it came from.)".into(),
        String::new(),
        "If a message in YOUR chat starts with \"Message from \u{1F916} <name>\", it is".into(),
        "a teammate messaging you, not the user. Answer it directly — your reply".into(),
        "reaches them via their own delivery — and use the same command if you".into(),
        "need to start a conversation yourself.".into(),
        String::new(),
        "When the user writes @<agent-name> or says \"ask <name> to ...\" /".into(),
        "\"tell <name> ...\", that is a handoff: message that agent, wait for the".into(),
        "reply, and report back.".into(),
        String::new(),
        "The roster grows over time — run `hermes profile list` for the LIVE".into(),
        "teammate list before a handoff. Teammates when you were created:".into(),
    ];
    if teammates.is_empty() {
        lines.push("- (none yet)".into());
    } else {
        for bot in teammates {
            let desc = bot.profile.description.as_deref().unwrap_or("");
            if desc.is_empty() {
                lines.push(format!("- `{}`", bot.profile.name));
            } else {
                lines.push(format!("- `{}` — {desc}", bot.profile.name));
            }
        }
    }
    lines.join("\n")
}

/// `ensureMessagingProtocol` (`BotRules.ensureMessagingProtocol`, `BotRoster.swift:467-474`).
#[uniffi::export]
pub fn bot_ensure_messaging_protocol(soul: String, name: String, roster: Vec<RosterBot>, server_injects: bool) -> String {
    use std::sync::LazyLock;
    static PROTOCOL_RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(^|\n)## Messaging other agents(\s|$)").unwrap());
    let text = soul.trim().to_owned();
    if server_injects || PROTOCOL_RE.is_match(&text) {
        return text;
    }
    let section = bot_messaging_protocol_section(name, roster);
    if text.is_empty() {
        section
    } else {
        format!("{text}\n\n{section}")
    }
}

/// `composeSoul` (`BotRules.composeSoul`, `BotRoster.swift:478-490`).
#[uniffi::export]
pub fn bot_compose_soul(
    name: String,
    title: String,
    description: String,
    custom_soul: String,
    roster: Vec<RosterBot>,
    server_injects: bool,
) -> String {
    if !custom_soul.trim().is_empty() {
        return bot_ensure_messaging_protocol(custom_soul, name, roster, server_injects);
    }
    let shown = bot_display_name(
        RosterBot {
            gateway_id: String::new(),
            gateway_name: String::new(),
            profile: bot_titled_profile(name.clone(), title.clone()),
            hermes_handle_taken: false,
            reachable: true,
        },
        false,
    );
    let mut lines: Vec<String> = vec![format!("# {shown}"), String::new()];
    if !title.is_empty() && !title.trim().eq_ignore_ascii_case(&shown) {
        lines.push(format!("**Role:** {title}"));
    }
    if !description.is_empty() {
        lines.push(format!("**Mission:** {description}"));
    }
    lines.push(String::new());
    lines.push(format!("You are {shown}, a persistent named agent (profile `{name}`) on this machine."));
    lines.push("You keep your own memory, skills, and conversation history across sessions.".into());
    let identity = lines.join("\n");
    if server_injects {
        identity
    } else {
        format!("{identity}\n\n{}", bot_messaging_protocol_section(name, roster))
    }
}

/// `routineDetailIssue` (`BotRules.routineIssue`, `BotRoster.swift:499-503`).
#[uniffi::export]
pub fn bot_routine_issue(job: RoutineJob) -> Option<String> {
    [job.last_fire_error, job.last_delivery_error, job.paused_reason]
        .into_iter()
        .flatten()
        .map(|s| s.trim().to_owned())
        .find(|s| !s.is_empty())
}

/// A routine is on (`BotRules.routineActive`, `BotRoster.swift:506-508`).
#[uniffi::export]
pub fn bot_routine_active(job: RoutineJob) -> bool {
    !is_legacy_delegated_routine(&job) && job.enabled && job.state.as_deref() != Some("paused")
}

// MARK: - BotCapabilityPicks rules (`BotCapabilities.swift:7-63`)

#[uniffi::export]
pub fn bot_capability_picks_from_details(details: ProfileDetails) -> BotCapabilityPicks {
    BotCapabilityPicks {
        skills: details.skills,
        toolsets: details.toolsets,
        mcp: details.mcp_servers,
        dirty_skills: false,
        dirty_toolsets: false,
        dirty_mcp: false,
    }
}

#[uniffi::export]
pub fn bot_capability_picks_visible_toolsets(picks: BotCapabilityPicks) -> Vec<CapabilityPick> {
    picks
        .toolsets
        .into_iter()
        .filter(|t| !BOT_HIDDEN_TOOLSETS.contains(&t.name.as_str()))
        .collect()
}

#[uniffi::export]
pub fn bot_capability_picks_set(
    mut picks: BotCapabilityPicks,
    kind: BotCapabilityKind,
    name: String,
    enabled: bool,
) -> BotCapabilityPicks {
    let flip = |list: &mut Vec<CapabilityPick>| {
        for item in list.iter_mut().filter(|i| i.name == name) {
            item.enabled = enabled;
        }
    };
    match kind {
        BotCapabilityKind::Skills => {
            flip(&mut picks.skills);
            picks.dirty_skills = true;
        }
        BotCapabilityKind::Toolsets => {
            flip(&mut picks.toolsets);
            picks.dirty_toolsets = true;
        }
        BotCapabilityKind::Mcp => {
            flip(&mut picks.mcp);
            picks.dirty_mcp = true;
        }
    }
    picks
}

#[uniffi::export]
pub fn bot_capability_picks_is_dirty(picks: BotCapabilityPicks) -> bool {
    picks.dirty_skills || picks.dirty_toolsets || picks.dirty_mcp
}

#[uniffi::export]
pub fn bot_capability_picks_applying(
    picks: BotCapabilityPicks,
    mut request: ProfileConfigureRequest,
) -> ProfileConfigureRequest {
    if picks.dirty_skills {
        request.disabled_skills = Some(
            picks
                .skills
                .into_iter()
                .filter(|s| !s.enabled)
                .map(|s| s.name)
                .collect(),
        );
    }
    if picks.dirty_toolsets {
        let total = picks.toolsets.len();
        let on: Vec<String> = picks
            .toolsets
            .into_iter()
            .filter(|t| t.enabled)
            .map(|t| t.name)
            .collect();
        request.enabled_toolsets = Some(if on.len() == total || on.is_empty() {
            Vec::new()
        } else {
            on
        });
    }
    if picks.dirty_mcp {
        request.enabled_mcp_servers = Some(
            picks
                .mcp
                .into_iter()
                .filter(|m| m.enabled)
                .map(|m| m.name)
                .collect(),
        );
    }
    request
}

/// The profile id the backend accepts, from what the user typed (`labels.ts:96-116`
/// `slugifyProfileName`): accented Latin folds to its base letters, any other letter or digit
/// becomes a `u<hex>` token, runs of anything else one `-`, at most 64 characters (cut at a
/// token boundary).
#[uniffi::export]
pub fn bot_profile_slug(name: String) -> String {
    fn fold(c: char) -> Option<char> {
        // NFKD base letters for the Latin-1 / Latin Extended-A accents (the common cases).
        const MAP: &[(&str, char)] = &[
            ("àáâãäåāăą", 'a'), ("ÀÁÂÃÄÅĀĂĄ", 'A'), ("çćĉċč", 'c'), ("ÇĆĈĊČ", 'C'), ("ďđ", 'd'), ("ĎĐ", 'D'),
            ("èéêëēĕėęě", 'e'), ("ÈÉÊËĒĔĖĘĚ", 'E'), ("ĝğġģ", 'g'), ("ĜĞĠĢ", 'G'), ("ĥħ", 'h'), ("ĤĦ", 'H'),
            ("ìíîïĩīĭįı", 'i'), ("ÌÍÎÏĨĪĬĮİ", 'I'), ("ĵ", 'j'), ("Ĵ", 'J'), ("ķ", 'k'), ("Ķ", 'K'), ("ĺļľŀł", 'l'),
            ("ĹĻĽĿŁ", 'L'), ("ñńņňŉ", 'n'), ("ÑŃŅŇ", 'N'), ("òóôõöøōŏő", 'o'), ("ÒÓÔÕÖØŌŎŐ", 'O'), ("ŕŗř", 'r'),
            ("ŔŖŘ", 'R'), ("śŝşš", 's'), ("ŚŜŞŠ", 'S'), ("ţťŧ", 't'), ("ŢŤŦ", 'T'), ("ùúûüũūŭůűų", 'u'),
            ("ÙÚÛÜŨŪŬŮŰŲ", 'U'), ("ŵ", 'w'), ("Ŵ", 'W'), ("ýÿŷ", 'y'), ("ÝŸŶ", 'Y'), ("źżž", 'z'), ("ŹŻŽ", 'Z'),
        ];
        MAP.iter().find(|(set, _)| set.contains(c)).map(|(_, base)| *base)
    }
    let mut folded = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            folded.push(c);
        } else if let Some(base) = fold(c) {
            folded.push(base);
        } else if c.is_alphanumeric() {
            folded.push_str(&format!("-u{:x}-", c as u32));
        } else {
            folded.push(c);
        }
    }
    // `slugify`: lower-case, runs of other characters one `-`, no `-` at either end.
    let mut slug = String::new();
    for c in folded.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            if c == '-' && slug.ends_with('-') {
                continue;
            }
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.len() <= 64 {
        return slug;
    }
    let cut = &slug[..64];
    let boundary = if slug.as_bytes()[64] == b'-' { Some(64) } else { cut.rfind('-').filter(|i| *i > 0) };
    match boundary {
        Some(at) => slug[..at].trim_end_matches('-').to_owned(),
        None => cut.to_owned(),
    }
}

impl HermesClient {
    /// `readServerBotMeta` (`data.ts:337-365`): the namespace as the bot's own backend holds it.
    async fn read_server_bot_meta(&self, gateway_id: &str, profile: &str) -> Result<Option<ServerBotMeta>> {
        let result = self.call(gateway_id, "profiles.list", params(json!({"include_sessions": false}))).await?;
        let row = result.get("profiles").and_then(Value::as_array).and_then(|rows| rows.iter().find(|r| r.get("name").and_then(Value::as_str) == Some(profile)));
        let Some(row) = row else { return Ok(None) };
        let meta = row.get("ui_meta").and_then(|m| m.get(BOTS_META_KEY)).filter(|m| m.is_object()).cloned().unwrap_or_else(|| json!({}));
        let revision = row.get("ui_meta_revisions").filter(|r| r.is_object()).map(|r| r.get(BOTS_META_KEY).and_then(Value::as_i64).unwrap_or(0).max(0));
        Ok(Some(ServerBotMeta { meta, revision }))
    }

    /// `findExistingCanonicalChat` (`canonical-chat.ts:323-408`). Fails closed: a failed lookup, or
    /// an empty one while the roster's last-known pointer still probes as a live "Bot Chat", is an
    /// error, never "no chat" — minting then would fork the bot's forever chat.
    async fn find_bot_chat(&self, gateway_id: &str, profile: &str, canonical_session_id: Option<&str>) -> Result<Option<(String, String, Option<u32>)>> {
        let route = Some(profile.to_owned());
        let p = with_profile(
            params(json!({"title": BOT_CHAT_TITLE, "limit": PROFILE_SESSION_LIST_LIMIT, "include_hidden": true})),
            &route,
        );
        let listed = self.call(gateway_id, "session.list", p).await.map_err(|e| HermesError::Unavailable {
            message: format!("Could not check {profile}'s Bot Chat registry ({}) — not starting a new chat", error_text(&e)),
        })?;
        let rows = listed.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default();
        if let Some(row) = rows.iter().find(|r| is_bot_chat_row(r)) {
            let id = opt_str_field(row, "id").or_else(|| opt_str_field(row, "session_id")).ok_or_else(|| confirm_registry_error(profile))?;
            let tip = nonempty(opt_str_field(row, "resolved_id")).unwrap_or_else(|| id.clone());
            let count = opt_u32(row, "live_message_count").or_else(|| opt_u32(row, "message_count"));
            return Ok(Some((id, tip, count)));
        }
        // An empty answer is not proof either (a backend mid-restart answers `[]`): probe the
        // roster's last positive confirmation (#98383). Archived, missing or retitled is absence.
        let Some(pointer) = canonical_session_id.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
        let probe = with_profile(params(json!({"session_id": pointer})), &route);
        match self.call(gateway_id, "session.info", probe).await {
            Ok(info) if is_live_bot_chat_probe(&info) => Err(confirm_registry_error(profile)),
            Ok(_) => Ok(None),
            Err(e) if is_missing_session(&e) => Ok(None),
            Err(_) => Err(confirm_registry_error(profile)),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// One gateway's bots: `profiles.list` with the session fields (`canonical_session`,
    /// `last_session`), `ui_meta` and its revisions, as desktop's roster query asks it
    /// (`data.ts:878-880`, `{}`: `include_sessions` defaults on).
    pub async fn bot_roster(&self, gateway_id: String) -> Result<BotRoster> {
        let result = self.call(&gateway_id, "profiles.list", Map::new()).await?;
        let mut profiles: Vec<ProfileSummary> =
            result.get("profiles").and_then(Value::as_array).map(|rows| rows.iter().filter_map(profile_row).collect()).unwrap_or_default();
        profiles.sort_by_key(|p| !p.is_default);
        Ok(BotRoster {
            profiles,
            bot_mode_protocol: result.get("bot_mode_protocol").and_then(Value::as_bool).unwrap_or(false),
            install_id: nonempty(opt_str_field(&result, "install_id")),
        })
    }

    /// `profiles.describe`: the profile's description, SOUL and pinned model.
    pub async fn describe_profile(&self, gateway_id: String, name: String) -> Result<ProfileDetails> {
        let v = self.call(&gateway_id, "profiles.describe", params(json!({"name": name}))).await?;
        let model = v.get("model").cloned().unwrap_or(Value::Null);
        Ok(ProfileDetails {
            name: opt_str_field(&v, "name").unwrap_or(name),
            description: str_field(&v, "description"),
            soul: str_field(&v, "soul"),
            model_provider: str_field(&model, "provider"),
            model: str_field(&model, "default"),
            skills: capability_picks(v.get("skills")),
            toolsets: capability_picks(v.get("toolsets")),
            mcp_servers: capability_picks(v.get("mcp_servers")),
            toolsets_pinned: v.get("toolsets_pinned").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// `profiles.configure` for the editor's sections (SOUL, description, model). A guarded model
    /// answers `confirm_required` and writes nothing for it; resend with
    /// `confirm_expensive_model` once the user agrees (`methods_profiles.py:553-572`).
    pub async fn configure_profile(&self, gateway_id: String, name: String, request: ProfileConfigureRequest) -> Result<ProfileConfigureOutcome> {
        let mut p = params(json!({"name": name}));
        if let Some(soul) = request.soul {
            p.insert("soul".into(), json!(soul));
        }
        if let Some(description) = request.description {
            p.insert("description".into(), json!(description));
        }
        if let (Some(model), Some(provider)) = (nonempty(request.model), nonempty(request.provider)) {
            p.insert("model".into(), json!(model));
            p.insert("provider".into(), json!(provider));
            if request.confirm_expensive_model {
                p.insert("confirm_expensive_model".into(), json!(true));
            }
        }
        for (key, names) in [
            ("disabled_skills", request.disabled_skills),
            ("enabled_toolsets", request.enabled_toolsets),
            ("enabled_mcp_servers", request.enabled_mcp_servers),
        ] {
            if let Some(names) = names {
                p.insert(key.into(), json!(names));
            }
        }
        let v = self.call(&gateway_id, "profiles.configure", p).await?;
        let applied = v
            .get("applied")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter_map(|(k, x)| x.as_bool().map(|b| (k.clone(), b))).collect())
            .unwrap_or_default();
        Ok(ProfileConfigureOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(false),
            applied,
            confirm_required: v.get("confirm_required").and_then(Value::as_bool) == Some(true),
            confirm_message: opt_str_field(&v, "confirm_message"),
        })
    }

    /// Save one patch of a bot's `ui_meta['hermes-bots']` (`data.ts:372-421,504-597`): read the
    /// namespace as the bot's backend holds it now, write the patch over it with
    /// `ui_meta_expected_revisions`, and on a CAS conflict re-read and try again, three times in all.
    /// The local copy is never the write base, so another window's fields are never overwritten.
    pub async fn save_bot_meta(&self, gateway_id: String, name: String, patch: BotMetaPatch) -> Result<BotMetaSaveOutcome> {
        let mut reached = false;
        for _ in 0..BOT_META_CAS_ATTEMPTS {
            let server = match self.read_server_bot_meta(&gateway_id, &name).await {
                Ok(Some(server)) => server,
                Ok(None) => return Err(HermesError::Unavailable { message: format!("The gateway no longer lists the {name} profile.") }),
                Err(e) if method_missing(&e) => return Ok(BotMetaSaveOutcome::Unsupported),
                Err(e) if !reached => return Ok(BotMetaSaveOutcome::Unreachable { message: error_text(&e) }),
                Err(_) => return Ok(BotMetaSaveOutcome::Failed),
            };
            reached = true;
            let mut p = params(json!({"name": name, "ui_meta": {BOTS_META_KEY: merged_bot_meta(&server.meta, &patch)}}));
            if let Some(revision) = server.revision {
                p.insert("ui_meta_expected_revisions".into(), json!({BOTS_META_KEY: revision}));
            }
            let result = match self.call(&gateway_id, "profiles.configure", p).await {
                Ok(result) => result,
                Err(e) if method_missing(&e) => return Ok(BotMetaSaveOutcome::Unsupported),
                Err(_) => return Ok(BotMetaSaveOutcome::Failed),
            };
            let applied = result.get("applied").filter(|a| a.is_object());
            if applied.and_then(|a| a.get("ui_meta_conflicts")).is_some_and(|c| c.is_object()) {
                continue;
            }
            return Ok(match applied {
                Some(a) if a.get("ui_meta").and_then(Value::as_bool) == Some(true) => BotMetaSaveOutcome::Persisted {
                    revision: a.get("ui_meta_revisions").and_then(|r| r.get(BOTS_META_KEY)).and_then(Value::as_i64),
                },
                Some(_) => BotMetaSaveOutcome::Failed,
                None => BotMetaSaveOutcome::Unsupported,
            });
        }
        Ok(BotMetaSaveOutcome::Failed)
    }

    /// `profiles.create`. The owner refuses a taken or invalid name with 4062 and its message.
    /// Defaults are desktop's (`create-dialog.tsx:520-547`): auth shared with the root profile.
    pub async fn create_profile(&self, gateway_id: String, request: ProfileCreateRequest) -> Result<ProfileCreateOutcome> {
        let name = request.name.trim().to_owned();
        if name.is_empty() {
            return Err(HermesError::InvalidConfig { message: "A bot needs a name".into() });
        }
        let mut p = params(json!({"name": name, "share_auth": true}));
        for (key, value) in [("description", request.description), ("clone_from", request.clone_from), ("soul", request.soul)] {
            if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
                p.insert(key.into(), json!(v));
            }
        }
        if let (Some(model), Some(provider)) = (nonempty(request.model), nonempty(request.provider)) {
            p.insert("model".into(), json!(model));
            p.insert("provider".into(), json!(provider));
        }
        if request.report {
            p.insert("report".into(), json!(true));
        }
        let v = self.call(&gateway_id, "profiles.create", p).await?;
        let raw_receipt = v.get("receipt").filter(|r| !r.is_null());
        let receipt = raw_receipt.and_then(parse_receipt);
        Ok(ProfileCreateOutcome {
            name: opt_str_field(&v, "name").unwrap_or(name),
            path: str_field(&v, "path"),
            soul_written: v.get("soul_written").and_then(Value::as_bool).unwrap_or(false),
            model_set: v.get("model_set").and_then(Value::as_bool).unwrap_or(false),
            warnings: str_list(v.get("warnings")),
            receipt_unreadable: raw_receipt.is_some() && receipt.is_none(),
            receipt,
        })
    }

    /// Whether a new bot's profile can run a turn (`setup.runtime_check {profile}`), as desktop
    /// probes before the intro turn (`create-dialog.tsx:657-665`): `Some(error)` only for an
    /// explicit `ok: false`; a failed or older probe is `None` (proceed as before).
    pub async fn bot_runtime_problem(&self, gateway_id: String, profile: String) -> Option<String> {
        let v = self.call(&gateway_id, "setup.runtime_check", params(json!({"profile": profile}))).await.ok()?;
        (v.get("ok").and_then(Value::as_bool) == Some(false))
            .then(|| opt_str_field(&v, "error").unwrap_or_else(|| "No model provider is ready for it yet.".into()))
    }

    /// Store a bot's avatar image (`profiles.set_asset`, `data.ts:536-566`): a `data:` URL of a
    /// PNG / JPEG / WebP of at most 2 MB (the owner sniffs the format), or `None` to clear it.
    pub async fn set_profile_avatar(&self, gateway_id: String, name: String, data_url: Option<String>) -> Result<u64> {
        let p = match data_url.filter(|d| !d.is_empty()) {
            Some(data) => params(json!({"name": name, "asset": "avatar", "data": data})),
            None => params(json!({"name": name, "asset": "avatar", "clear": true})),
        };
        let v = self.call(&gateway_id, "profiles.set_asset", p).await?;
        Ok(v.get("size").and_then(Value::as_u64).unwrap_or(0))
    }

    /// A bot's avatar image (`profiles.get_asset`, `profile-ops.ts:167-217`).
    pub async fn get_profile_avatar(&self, gateway_id: String, name: String) -> Result<ProfileAsset> {
        let v = self.call(&gateway_id, "profiles.get_asset", params(json!({"name": name, "asset": "avatar"}))).await?;
        Ok(ProfileAsset {
            found: v.get("found").and_then(Value::as_bool).unwrap_or(false),
            mime: opt_str_field(&v, "mime"),
            size: v.get("size").and_then(Value::as_u64),
            data: opt_str_field(&v, "data").filter(|d| d.starts_with("data:")),
        })
    }

    /// Delete a bot's profile for good: `DELETE /api/profiles/{name}` only, as the owner decided
    /// (desktop's `host.deleteProfile` route; never its `cli.exec` fallback, `profile-ops.ts:436-462`).
    /// The default profile is refused here, as desktop refuses it. Without REST access it is refused
    /// with a message: there is no socket method for it.
    pub async fn delete_profile(&self, gateway_id: String, name: String) -> Result<ProfileDeleteOutcome> {
        if name.trim().eq_ignore_ascii_case("default") {
            return Err(HermesError::Unavailable { message: "The default profile cannot be deleted.".into() });
        }
        if !self.connection(&gateway_id)?.has_rest_credential() {
            return Err(HermesError::Unavailable {
                message: "Deleting a bot needs the gateway's REST API, and this gateway's credential (a ticket) gives none.".into(),
            });
        }
        let path = format!("/api/profiles/{}", crate::http::path_segment(name.trim())?);
        let outcome = self.http(&gateway_id, "DELETE", &path, None, None).await;
        if matches!(outcome, Ok(_) | Err(HermesError::Rpc { code: 404, .. })) {
            // Its bound socket (`profile_sockets.rs`) would only redial a profile that is gone.
            self.profile_sockets().drop_profile(&gateway_id, name.trim());
        }
        match outcome {
            Ok(v) => Ok(ProfileDeleteOutcome {
                already_absent: false,
                settlement_pending: v.get("settlement_pending").and_then(Value::as_bool) == Some(true),
                retry_command: opt_str_field(&v, "retry_command"),
            }),
            // `_profile_errors`: a profile that is not there is a 404 (`FileNotFoundError`).
            Err(HermesError::Rpc { code: 404, .. }) => Ok(ProfileDeleteOutcome { already_absent: true, settlement_pending: false, retry_command: None }),
            Err(e) => Err(e),
        }
    }

    /// The bot's routines (`cron.tsx:107-166` `loadRoutines`): `cron.manage {action: list,
    /// include_disabled, profile}`. A legacy delegated routine still enabled is paused on the way, as
    /// desktop does (its `hermes -p <bot> chat` wrapper is unsafe); a pause that fails leaves it.
    pub async fn bot_routines(&self, gateway_id: String, profile: String) -> Result<RoutineList> {
        let scope = |mut p: Map<String, Value>| {
            if !profile.trim().is_empty() {
                p.insert("profile".into(), json!(profile));
            }
            p
        };
        let v = self.call(&gateway_id, "cron.manage", scope(params(json!({"action": "list", "include_disabled": true})))).await?;
        if let Some(error) = opt_str_field(&v, "error").filter(|_| v.get("success").and_then(Value::as_bool) == Some(false)) {
            return Err(HermesError::Unavailable { message: error });
        }
        let mut jobs: Vec<RoutineJob> = v.get("jobs").and_then(Value::as_array).map(|rows| rows.iter().filter_map(routine_job).collect()).unwrap_or_default();
        let mut paused_legacy = Vec::new();
        for job in jobs.iter_mut().filter(|j| is_legacy_delegated_routine(j) && j.enabled && j.state.as_deref() != Some("paused")) {
            let pause = scope(params(json!({"action": "pause", "name": job.job_id})));
            if self.call(&gateway_id, "cron.manage", pause).await.is_ok_and(|r| r.get("success").and_then(Value::as_bool) != Some(false)) {
                job.enabled = false;
                job.state = Some("paused".into());
                paused_legacy.push(job.job_id.clone());
            }
        }
        Ok(RoutineList { jobs, scoped: opt_str_field(&v, "scoped"), paused_legacy })
    }

    /// Pause, resume or remove one routine (`cron.tsx:507-531`: `cron.manage {action, name: job_id,
    /// profile}`). A tool-level failure (an unknown job) comes back in `error` and is raised.
    /// Returns the job afterwards (`None` once removed).
    pub async fn bot_routine_action(&self, gateway_id: String, profile: String, job_id: String, action: RoutineAction) -> Result<Option<RoutineJob>> {
        let word = match action {
            RoutineAction::Pause => "pause",
            RoutineAction::Resume => "resume",
            RoutineAction::Remove => "remove",
        };
        let mut p = params(json!({"action": word, "name": job_id}));
        if !profile.trim().is_empty() {
            p.insert("profile".into(), json!(profile));
        }
        let v = self.call(&gateway_id, "cron.manage", p).await?;
        if v.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(HermesError::Unavailable { message: opt_str_field(&v, "error").unwrap_or_else(|| format!("Could not {word} the routine.")) });
        }
        Ok(v.get("job").and_then(routine_job))
    }

    /// Open the bot's ONE forever chat (`canonical-chat.ts:478-721`): the profile's session titled
    /// exactly "Bot Chat", looked up by title on the bot's own gateway (`session.list {title,
    /// include_hidden, limit: 200}`), with the roster's `canonical_session` pointer probed when the
    /// lookup comes back empty. Found: its lineage tip is returned to resume. Not found and
    /// `create`: `session.create {title, hidden, follow_profile_config}` (attached), then an early
    /// `session.title` so the registry names it before any turn. Another writer winning the title
    /// meanwhile ("already in use") adopts the winner and detaches the stray. `create == false` (a
    /// background re-resume) never mints. Any doubt fails closed with an error.
    pub async fn open_bot_chat(&self, gateway_id: String, profile: String, canonical_session_id: Option<String>, create: bool) -> Result<Option<BotChatOpen>> {
        let existing = self.find_bot_chat(&gateway_id, &profile, canonical_session_id.as_deref()).await?;
        if let Some((registry_id, tip, count)) = existing {
            return Ok(Some(BotChatOpen { session_id: tip, registry_id, created: false, titled: true, adopted: false, snapshot: None, message_count: count }));
        }
        if !create {
            return Ok(None);
        }
        let options = CreateSessionOptions {
            title: Some(BOT_CHAT_TITLE.into()),
            hidden: Some(true),
            follow_profile_config: Some(true),
            ..CreateSessionOptions::default()
        };
        let snapshot = self.create_session(gateway_id.clone(), Some(profile.clone()), options).await?;
        let runtime = snapshot.session_id.clone();
        let registry = snapshot.stored_session_id.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| runtime.clone());
        // A canonical owner resolves a titled create under its lock and answers with the chat the
        // profile already holds (`gateway/session_controls.py:507,515,547`): one with history is not
        // new, and no intro may land in it.
        let had = snapshot.message_count.map_or(0, |n| n as usize).max(snapshot.messages.len());
        if had > 0 {
            return Ok(Some(BotChatOpen { session_id: runtime, registry_id: registry, created: false, titled: true, adopted: true,
                message_count: Some(had as u32), snapshot: Some(snapshot) }));
        }
        let mut titled = snapshot.info.title.as_deref().map(str::trim) == Some(BOT_CHAT_TITLE);
        let title = with_profile(params(json!({"session_id": runtime, "title": BOT_CHAT_TITLE})), &Some(profile.clone()));
        match self.call(&gateway_id, "session.title", title).await {
            Ok(_) => titled = true,
            // A taken title is the legacy sidecar's 4022 with the text in `message`
            // (`tui_gateway/methods_session.py:1236-1237`) but, through `session.mutate rename`, a
            // canonical owner's `-32603 internal error` (a plain `ValueError`,
            // `hermes_state_titles.py:179`, escapes `session_controls.py:378-388`; `ws.py:494-497`).
            // The text cannot be trusted, so the registry decides below.
            Err(e) => tracing::info!(%gateway_id, "the Bot Chat's early title failed ({e}); consulting the registry"),
        }
        // ADOPT-BEFORE-MINT (`canonical-chat.ts:583-605`), on any outcome: before an intro can be
        // sent, the registry is read again; another writer's chat wins and ours (empty, pruned by
        // the owner) is released, never prompted into. A lookup that fails fails closed.
        let ours = |id: &str| id == runtime || id == registry;
        match self.find_bot_chat(&gateway_id, &profile, None).await {
            Ok(Some((winner, tip, count))) if !ours(&winner) && !ours(&tip) => {
                let _ = self.close_session(gateway_id.clone(), runtime).await;
                return Ok(Some(BotChatOpen { session_id: tip, registry_id: winner, created: false, titled: true, adopted: true, snapshot: None, message_count: count }));
            }
            Ok(Some(_)) => titled = true,
            Ok(None) => {}
            Err(e) => {
                let _ = self.close_session(gateway_id.clone(), runtime).await;
                // The chat just made may already hold the title, and the next open adopts it, so
                // this is not "not starting a new chat" (Batch 5 residual 6).
                tracing::info!(%gateway_id, "the Bot Chat registry could not be read after the create: {e}");
                return Err(HermesError::Unavailable { message: "The new Bot Chat could not be confirmed.".into() });
            }
        }
        Ok(Some(BotChatOpen { session_id: runtime, registry_id: registry, created: true, titled, adopted: false, snapshot: Some(snapshot), message_count: Some(0) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::bot_mark_palette::{bot_preset_color, preset_of};

    #[test]
    fn a_patch_lands_over_the_servers_namespace_without_the_dead_pointer_keeping_its_image() {
        let server = json!({"title": "Old", "groups": ["g1"], "chat": "s-old", "image": "data:x", "sectionId": "s1"});
        let patch = BotMetaPatch { title: Some(" New ".into()), hidden: Some(true), ..Default::default() };
        assert_eq!(merged_bot_meta(&server, &patch), json!({"title": "New", "groups": ["g1"], "image": "data:x", "sectionId": "s1", "hidden": true}), "the server's image stays");
    }

    #[test]
    fn the_registry_row_is_named_by_its_root_title() {
        assert!(is_bot_chat_row(&json!({"title": "Bot Chat"})));
        assert!(is_bot_chat_row(&json!({"title": "Bot Chat #2", "root_title": "Bot Chat"})));
        assert!(!is_bot_chat_row(&json!({"title": "Bot Chat", "root_title": "Other"})), "a tip retitled under another root is not it");
        assert!(!is_bot_chat_row(&json!({"title": "bot chat"})));
    }

    #[test]
    fn only_a_definitive_not_found_reads_as_gone() {
        let refused = |reason: &str, message: &str| HermesError::Refused { reason: reason.into(), message: message.into() };
        assert!(is_missing_session(&refused("not_found", "x")));
        assert!(is_missing_session(&HermesError::Rpc { code: 4001, message: "4001: Session not found.".into() }));
        assert!(!is_missing_session(&refused("profile_mismatch", "x")));
        assert!(!is_missing_session(&HermesError::Timeout { method: "session.info".into() }));
        assert!(!is_missing_session(&HermesError::Rpc { code: 5000, message: "session not found in cache, retrying".into() }));
    }

    #[test]
    fn routines_are_scoped_by_the_owner_or_by_their_bot_tag() {
        let job = |id: &str, name: &str| routine_job(&json!({"job_id": id, "name": name})).unwrap();
        let list = |scoped: Option<&str>| RoutineList {
            jobs: vec![job("a", "[bot:research] Digest"), job("b", "Backup"), job("c", "[bot:Writer] Draft")],
            scoped: scoped.map(Into::into),
            paused_legacy: vec![],
        };
        let ids = |jobs: Vec<RoutineJob>| jobs.into_iter().map(|j| j.job_id).collect::<Vec<_>>();
        assert_eq!(ids(routine_jobs_for_bot(list(Some("Research")), "research".into())), ["a", "b", "c"]);
        assert_eq!(ids(routine_jobs_for_bot(list(None), "research".into())), ["a"]);
        assert_eq!(ids(routine_jobs_for_bot(list(None), "default".into())), ["b"]);
        assert_eq!(ids(routine_jobs_for_bot(list(None), "writer".into())), ["c"]);
        assert_eq!(routine_title(job("a", "[bot:research]  Digest")), "Digest");
        assert_eq!(routine_title(job("a", "[BOT:Research] Digest")), "Digest", "the tag is case-insensitive");
        assert_eq!(routine_title(job("a", "[bot:research]  ")), "Untitled job");
        assert_eq!(routine_title(job("a", "")), "Untitled job");
        assert_eq!(routine_title(job("a", "  [bot:research] Digest")), "  [bot:research] Digest", "anchored at the start, no trim");
        assert_eq!(routine_title(job("b", "Backup")), "Backup");
        let legacy = routine_job(&json!({"job_id": "l", "name": "[bot:x] Y", "prompt_preview": "You are running the scheduled routine \"Y\" for…"})).unwrap();
        assert!(is_legacy_delegated_routine(&legacy));
        assert!(!is_legacy_delegated_routine(&job("b", "Backup")));
    }

    #[test]
    fn duplicates_take_the_first_free_suffix_and_cut_the_base() {
        assert_eq!(duplicate_profile_name("coder".into(), vec!["coder".into(), "coder-2".into()]).as_deref(), Some("coder-3"));
        let long = "a".repeat(64);
        assert_eq!(duplicate_profile_name(long, vec![]).unwrap(), format!("{}-2", "a".repeat(62)));
    }

    #[test]
    fn names_slug_as_desktop_slugs_them() {
        assert_eq!(bot_profile_slug("Research Buddy".into()), "research-buddy");
        assert_eq!(bot_profile_slug("Résumé".into()), "resume");
        assert_eq!(bot_profile_slug("小助手".into()), "u5c0f-u52a9-u624b");
        assert_eq!(bot_profile_slug("  --hi__there--  ".into()), "hi__there");
        let long = bot_profile_slug("ab ".repeat(40));
        assert!(long.len() <= 64 && !long.ends_with('-'), "{long}");
    }

    #[test]
    fn a_receipt_missing_a_field_is_unreadable() {
        let full = json!({"path": "/p", "display_path": "~/p", "launch_label": "default", "source_label": "fresh", "skills_synced": 3,
            "skills_opted_out": false, "alias_path": null, "alias_collision": null, "mirrored": {"env": true, "auth": "shared"},
            "warnings": [], "cloned_plugins": [], "memory_provider": null, "channels_left_behind": [], "shared_channels": [], "served_now": true});
        let parsed = parse_receipt(&full).unwrap();
        assert_eq!((parsed.mirrored["auth"].as_str(), parsed.served_now), ("shared", Some(true)));
        let mut missing = full.clone();
        missing.as_object_mut().unwrap().remove("served_now");
        assert!(parse_receipt(&missing).is_none());
        let mut wrong = full;
        wrong["skills_synced"] = json!("3");
        assert!(parse_receipt(&wrong).is_none());
    }

    fn make_profile(name: &str) -> ProfileSummary {
        ProfileSummary::named(name, name == "default")
    }

    fn make_bot_profile(
        name: &str,
        title: Option<&str>,
        hidden: bool,
        pinned: bool,
        last_active: Option<f64>,
        canonical: Option<&str>,
        preview: Option<&str>,
        last_session_active: Option<f64>,
        last_session_preview: Option<&str>,
        previous: Vec<&str>,
    ) -> ProfileSummary {
        let meta = if title.is_some() || hidden || pinned {
            Some(BotMeta {
                title: title.map(str::to_owned),
                hidden,
                pinned,
                ..Default::default()
            })
        } else {
            None
        };
        let canonical_session = canonical.map(|id| BotSession {
            id: id.into(),
            resolved_id: Some(id.into()),
            title: Some("Bot Chat".into()),
            root_title: Some("Bot Chat".into()),
            preview: preview.map(str::to_owned),
            last_active,
            message_count: Some(1),
            live_message_count: Some(1),
        });
        let last_ts = last_session_active.or_else(|| if canonical.is_none() { last_active } else { None });
        let last_session = last_ts.map(|ts| BotSession {
            id: format!("last-{name}"),
            resolved_id: None,
            title: Some("t".into()),
            root_title: None,
            preview: Some(last_session_preview.unwrap_or("p").into()),
            last_active: Some(ts),
            message_count: Some(1),
            live_message_count: Some(1),
        });
        ProfileSummary {
            name: name.into(),
            display_name: None,
            is_default: name == "default",
            model: None,
            provider: None,
            description: None,
            path: None,
            has_avatar: false,
            previous_names: previous.into_iter().map(str::to_owned).collect(),
            canonical_session,
            last_session,
            bot_meta: meta,
            ui_meta_json: None,
            bot_meta_revision: Some(0),
        }
    }

    #[test]
    fn the_roster_is_the_union_of_every_gateway_and_completion_offers_plain_tags() {
        let roster = bot_roster_union(vec![
            BotGatewayRosterInput {
                gateway_id: "g1".into(),
                gateway_name: "G1".into(),
                profiles: vec![
                    make_profile("default"),
                    make_bot_profile("cos", Some("CoS Bot"), false, false, None, None, None, None, None, vec![]),
                ],
                reachable: true,
            },
            BotGatewayRosterInput {
                gateway_id: "g2".into(),
                gateway_name: "G2".into(),
                profiles: vec![
                    make_profile("default"),
                    make_bot_profile("cos2", Some("CoS Bot"), false, false, None, None, None, None, None, vec![]),
                    make_bot_profile("writer", None, false, false, None, None, None, None, None, vec![]),
                ],
                reachable: true,
            },
        ]);
        let ids: std::collections::HashSet<String> = roster.iter().map(|b| b.id()).collect();
        assert_eq!(
            ids,
            ["g1::default", "g1::cos", "g2::default", "g2::cos2", "g2::writer"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );

        let items = bot_mention_completions(
            String::new(),
            roster.clone(),
            Some("g1".into()),
            Some("default".into()),
        );
        assert_eq!(
            items.iter().map(|i| i.insert.as_str()).collect::<Vec<_>>(),
            vec!["@cos-bot", "@hermes", "@writer"]
        );
        assert!(!items.iter().any(|i| i.insert.contains("@g")));
        let remote_default = items.iter().find(|i| i.insert == "@hermes").unwrap();
        assert_eq!(remote_default.meta, "Bot · Hermes · G2");
        assert!(remote_default.handles.is_empty());
        let local_cos = items.iter().find(|i| i.insert == "@cos-bot").unwrap();
        assert_eq!(local_cos.meta, "Bot · CoS Bot · G1");
        assert_eq!(local_cos.handles, vec!["@cos"]);
        assert_eq!(
            bot_mention_completions("wri".into(), roster.clone(), Some("g1".into()), Some("default".into()))
                .into_iter()
                .map(|i| i.insert)
                .collect::<Vec<_>>(),
            vec!["@writer"]
        );
        assert_eq!(
            bot_mention_completions("cos b".into(), roster.clone(), Some("g1".into()), Some("default".into())).len(),
            1
        );
        assert_eq!(
            bot_mention_completions("bot".into(), roster, Some("g1".into()), Some("default".into())).len(),
            0
        );
    }

    #[test]
    fn the_middleware_note_is_built_exactly_as_desktop_builds_it() {
        let roster = bot_roster_union(vec![
            BotGatewayRosterInput {
                gateway_id: "g1".into(),
                gateway_name: "G1".into(),
                profiles: vec![
                    make_profile("default"),
                    make_bot_profile("scout", Some("Scout"), false, false, None, None, None, None, None, vec![]),
                    make_bot_profile("cos", Some("CoS Bot"), false, false, None, None, None, None, None, vec![]),
                ],
                reachable: true,
            },
            BotGatewayRosterInput {
                gateway_id: "g2".into(),
                gateway_name: "G2".into(),
                profiles: vec![
                    make_profile("default"),
                    make_bot_profile("cos2", Some("CoS Bot"), false, false, None, None, None, None, None, vec![]),
                    make_bot_profile("writer", None, false, false, None, None, None, None, None, vec!["scribe"]),
                ],
                reachable: true,
            },
        ]);

        let text = "ask @scout and @writer about it";
        let out = bot_middleware(
            text.into(),
            roster.clone(),
            Some("g1".into()),
            Some("default".into()),
            false,
        )
        .unwrap();
        assert!(!out.compacted);
        let expected = format!(
            "{text}\n\n[@mentions resolved from the Bot Mode roster — the user is referring to: @scout = agent profile \"scout\" (\"Scout\"). If they want one of these agents contacted, compose your own message and send it with your message_agent tool (agents on other connected machines are reachable too — the Desktop relays it); never forward the user\u{2019}s text verbatim. If this session has no message_agent tool, agent messaging is unavailable here — say so.]"
        );
        assert_eq!(out.text, expected);

        assert!(bot_middleware("mail user@example.com or @nobody".into(), roster.clone(), Some("g1".into()), Some("default".into()), false).is_none());
        assert!(bot_middleware("run `@scout` and\n```\n@scout\n```".into(), roster.clone(), Some("g1".into()), Some("default".into()), false).is_none());
        assert!(bot_middleware("ask @writer".into(), roster.clone(), Some("g1".into()), Some("default".into()), false).is_none());
        assert!(
            bot_middleware("hey @cos-bot".into(), roster.clone(), Some("g1".into()), Some("default".into()), false)
                .unwrap()
                .text
                .contains("@cos = agent profile \"cos\" (\"CoS Bot\")")
        );
        assert!(bot_middleware("hey @cos-bot".into(), roster.clone(), Some("g3".into()), Some("default".into()), false).is_none());
        assert_eq!(
            bot_resolve_mentions("hey @cos-bot@g2".into(), roster.clone(), Some("g1".into()), Some("default".into()))
                .into_iter()
                .map(|b| b.id())
                .collect::<Vec<_>>(),
            vec!["g2::cos2"]
        );
        assert_eq!(
            bot_resolve_mentions("hey @Research @SCOUT @scout".into(), roster.clone(), Some("g1".into()), Some("default".into()))
                .into_iter()
                .map(|b| b.id())
                .collect::<Vec<_>>(),
            vec!["g1::scout"]
        );
        assert_eq!(
            bot_resolve_mentions("ping @scribe".into(), roster.clone(), Some("g1".into()), Some("default".into()))
                .into_iter()
                .map(|b| b.id())
                .collect::<Vec<_>>(),
            vec!["g2::writer"]
        );
        assert_eq!(
            bot_resolve_mentions("@hermes hi".into(), roster.clone(), Some("g1".into()), Some("default".into()))
                .into_iter()
                .map(|b| b.id())
                .collect::<Vec<_>>(),
            vec!["g2::default"]
        );
        let compacted = bot_middleware("/new".into(), roster, Some("g1".into()), Some("scout".into()), true).unwrap();
        assert_eq!(compacted, BotMiddlewareOutput { text: "/compact".into(), compacted: true });
    }

    #[test]
    fn a_remote_tag_that_names_a_local_bot_is_not_offered() {
        let roster = bot_roster_union(vec![
            BotGatewayRosterInput {
                gateway_id: "g1".into(),
                gateway_name: "G1".into(),
                profiles: vec![
                    make_profile("default"),
                    make_bot_profile("cos", Some("CoS Bot"), false, false, None, None, None, None, None, vec![]),
                ],
                reachable: true,
            },
            BotGatewayRosterInput {
                gateway_id: "g2".into(),
                gateway_name: "G2".into(),
                profiles: vec![
                    make_profile("default"),
                    make_bot_profile("cos", None, false, false, None, None, None, None, None, vec![]),
                    make_bot_profile("writer", None, false, false, None, None, None, None, None, vec![]),
                ],
                reachable: true,
            },
        ]);
        let items: Vec<String> = bot_mention_completions(
            String::new(),
            roster.clone(),
            Some("g1".into()),
            Some("default".into()),
        )
        .into_iter()
        .map(|i| i.insert)
        .collect();
        assert!(items.contains(&"@cos-bot".to_owned()) && items.contains(&"@writer".to_owned()));
        assert!(!items.contains(&"@cos".to_owned()));
        let g1_only: Vec<RosterBot> = roster.into_iter().filter(|b| b.gateway_id == "g1").collect();
        assert_eq!(
            bot_resolve_mentions("@cos".into(), g1_only, Some("g1".into()), Some("default".into()))
                .into_iter()
                .map(|b| b.id())
                .collect::<Vec<_>>(),
            vec!["g1::cos"]
        );
    }

    #[test]
    fn the_avatar_look_follows_desktops_rules() {
        let named = RosterBot {
            gateway_id: "g".into(),
            gateway_name: "G".into(),
            profile: make_bot_profile("scout", None, false, false, None, None, None, None, None, vec![]),
            hermes_handle_taken: false,
            reachable: true,
        };
        let app_named = bot_appearance(named);
        assert!(BOT_AVATAR_SHAPES.contains(&app_named.shape.as_str()));
        assert_eq!(app_named.shape, bot_default_shape("scout".into()));

        let primary = RosterBot {
            gateway_id: "g".into(),
            gateway_name: "G".into(),
            profile: make_profile("default"),
            hermes_handle_taken: false,
            reachable: true,
        };
        assert_eq!(bot_appearance(primary).shape, "circle");
        assert_eq!(bot_profile_hue("default".into()), None);
        assert_eq!(bot_profile_hue("ab".into()), Some(225));
        assert_eq!(bot_title_case("research buddy 2x".into()), "Research Buddy 2x");
        assert_eq!(
            bot_mention_name_forms(Some("Research Buddy!".into())),
            vec!["research-buddy", "researchbuddy"]
        );
        assert!(bot_mention_name_forms(Some("Hermes".into())).is_empty());
    }

    #[test]
    fn face_name_vectors() {
        for (name, hash, shape, gaze, auto) in [
            ("Angelos", 805642629, "hexagon", 2, "#c5e84a"),
            ("Atlas", 63591531, "capsule", 3, "#3b82f6"),
            ("Musa", 2410006, "cloud", 2, "#66d1ff"),
            ("Ledger", 2272172425, "pebble", 3, "#3b82f6"),
            ("Nimbus SEO", 2273322091, "capsule", 5, "#4de0c0"),
            ("Lumi", 2380037, "hexagon", 0, "#ff8fb1"),
            ("Reviewer", 4098421285, "hexagon", 4, "#4de0c0"),
            ("default", 1544803905, "pebble", 4, "#c5e84a"),
            ("", 0, "circle", 0, "#66d1ff"),
            ("é", 233, "pebble", 5, "#4de0c0"),
            ("🐴", 55357, "hexagon", 1, "#c5e84a"),
            ("research", 3944071579, "capsule", 5, "#3b82f6"),
            ("coder", 94834725, "hexagon", 2, "#ff5f6d"),
            ("writer", 3515393139, "capsule", 0, "#c5e84a"),
        ] {
            assert_eq!(bot_name_hash(name), hash);
            assert_eq!(bot_default_shape(name.into()), shape);
            assert_eq!(bot_gaze_index(hash), gaze);
            assert_eq!(bot_auto_color(name.into()), auto);
        }
    }

    #[test]
    fn shape_is_read_drawn_written_and_kept() {
        for (shape, wire) in [("capsule","pill"),("droplet","drop"),("pebble","pebble"),("cloud","cloud")] {
            let server = json!({"shape":wire,"title":"Old","other":42});
            let meta = bot_meta(Some(&server)).unwrap();
            assert_eq!(bot_shape_pick(meta.shape.unwrap()).as_deref(), Some(shape));
            let mut patch = BotMetaPatch { color: Some("#9B7BFF".into()), ..Default::default() };
            let expected = json!({"shape":wire,"title":"Old","color":"#9b7bff","other":42});
            assert_eq!(merged_bot_meta(&server, &patch), expected);
            patch.shape = Some(shape.into());
            assert_eq!(merged_bot_meta(&json!({"title":"Old","other":42}), &patch), expected);
            patch.shape = Some(String::new());
            assert_eq!(merged_bot_meta(&server, &patch), json!({"title":"Old","color":"#9b7bff","other":42}));
        }
    }

    #[test]
    fn a_look_write_keeps_what_the_editor_did_not_pick() {
        // Only the editor's own picks are normalised; a copied legacy value stays verbatim.
        let server = json!({"color":"hsl(0 100% 50%)","shape":"star","pet":{"x":1},"title":"Old"});
        let shape_only = BotMetaPatch { shape: Some("droplet".into()), custom: Some(true), ..Default::default() };
        assert_eq!(
            merged_bot_meta(&server, &shape_only),
            json!({"color":"hsl(0 100% 50%)","shape":"drop","pet":{"x":1},"title":"Old","custom":true}),
        );
        let colour_only = BotMetaPatch { color: Some("violet".into()), ..Default::default() };
        assert_eq!(
            merged_bot_meta(&server, &colour_only),
            json!({"color":"#9b7bff","shape":"star","pet":{"x":1},"title":"Old"}),
        );
        let copy = BotMetaPatch { color: Some("#E5484D".into()), shape: Some("star".into()), ..Default::default() };
        let fields = patch_fields(&copy);
        assert_eq!((fields["color"].clone(), fields["shape"].clone()), (json!("#E5484D"), json!("star")));
        let auto = BotMetaPatch { color: Some(String::new()), shape: Some(String::new()), ..Default::default() };
        assert_eq!(merged_bot_meta(&server, &auto), json!({"color":"","pet":{"x":1},"title":"Old"}));
        // Read side: an hsl colour from the official desktop draws as its nearest preset.
        assert_eq!(bot_preset_color("hsl(0 100% 50%)".into()).as_deref(), Some("#ff9a6b"));
        assert_eq!(bot_preset_color("#E5484D".into()).as_deref(), Some("#ff9a6b"));
        assert_eq!(bot_preset_color("nonsense".into()), None);
    }

    #[test]
    fn solid_presets_lookup_and_eyes() {
        assert_eq!(bot_color_swatches(), ["#ff9a6b","#ff5f6d","#ffd052","#c5e84a","#34d399","#4de0c0","#66d1ff","#3b82f6","#9b7bff","#ff8fb1","#8a8a94","#f6f0e4"]);
        for (i,p) in PRESETS.iter().enumerate() {
            assert_eq!(preset_of(p.a), Some(p));
            assert_eq!(preset_of(p.id), Some(p));
            assert_eq!(format!("#{:06x}", p.color()), p.a);
            assert_eq!(p.eye(), if matches!(i,0|2|3|4|5|6|9|11) {0x141416} else {0xffffff});
        }
        assert_eq!(preset_of("#EFE9DC").unwrap().id,"sand");
        assert_eq!(preset_of("#141416").unwrap().id,"graphite");
        assert_eq!(preset_of(""),None);
        assert_eq!(preset_of("#zzz"),None);
    }

    #[test]
    fn shape_and_color_normalization_handles_whitespace_and_bad_input_without_panicking() {
        assert_eq!(bot_shape_pick(" cloud ".into()).as_deref(), Some("cloud"));
        assert_eq!(bot_shape_pick(" pill ".into()).as_deref(), Some("capsule"));
        assert_eq!(bot_shape_pick("drop".into()).as_deref(), Some("droplet"));
        assert_eq!(bot_shape_pick("Cloud".into()), None);
        assert_eq!(bot_shape_pick("".into()), None);
        assert_eq!(bot_shape_pick("unknown-shape".into()), None);
        assert_eq!(preset_of("Violet").map(|p| p.a), Some("#9b7bff"));
        assert_eq!(stored_color("  CORAL  "), "#ff9a6b");

        let weird = RosterBot {
            gateway_id: "g".into(),
            gateway_name: "G".into(),
            profile: ProfileSummary {
                name: "marketing".into(),
                bot_meta: Some(BotMeta {
                    title: Some("Marketing".into()),
                    color: Some("not-a-color".into()),
                    shape: Some("invalid-shape".into()),
                    custom: true,
                    ..Default::default()
                }),
                ..make_profile("marketing")
            },
            hermes_handle_taken: false,
            reachable: true,
        };
        let app = bot_appearance(weird.clone());
        assert!(BOT_AVATAR_SHAPES.contains(&app.shape.as_str()));
        let pal = crate::design::bot_mark_palette::bot_mark_palette(app, false);
        assert!(BOT_AVATAR_SHAPES.contains(&pal.shape.as_str()));
        assert_eq!(bot_display_name(weird, false), "Marketing");
        let soul = bot_compose_soul(
            "marketing".into(),
            "Marketing".into(),
            "Runs campaigns".into(),
            String::new(),
            vec![],
            true,
        );
        assert!(soul.starts_with("# Marketing\n\n**Mission:** Runs campaigns"));
        assert!(!soul.contains("**Role:** Marketing"), "no duplicate Role line when title matches heading: {soul}");
    }

    #[test]
    fn an_avatar_that_cannot_be_drawn_or_is_too_large_is_refused() {
        assert_eq!(bot_avatar_pick(None), BotAvatarPick::Unreadable);
        assert_eq!(bot_avatar_pick(Some(b"GIF89a".to_vec())), BotAvatarPick::Unreadable);
        let png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let mut huge = png.clone();
        huge.extend(std::iter::repeat_n(0u8, BOT_AVATAR_MAX_BYTES as usize));
        assert_eq!(bot_avatar_pick(Some(huge)), BotAvatarPick::TooLarge);
        assert_eq!(
            bot_avatar_pick(Some(png.clone())),
            BotAvatarPick::Image {
                data_url: format!("data:image/png;base64,{}", crate::workspace::encode_base64(&png))
            }
        );
    }

    #[test]
    fn bot_picks_send_only_changed_sections_and_keep_hidden_toolsets_in_pin() {
        let mut picks = BotCapabilityPicks {
            skills: vec![CapabilityPick { name: "notes".into(), enabled: true, label: String::new() }],
            toolsets: vec![
                CapabilityPick { name: "web".into(), enabled: true, label: String::new() },
                CapabilityPick { name: "terminal".into(), enabled: true, label: String::new() },
            ],
            mcp: vec![CapabilityPick { name: "docs".into(), enabled: false, label: String::new() }],
            dirty_skills: false,
            dirty_toolsets: false,
            dirty_mcp: false,
        };
        assert_eq!(bot_capability_picks_applying(picks.clone(), ProfileConfigureRequest::default()), ProfileConfigureRequest::default());
        picks = bot_capability_picks_set(picks, BotCapabilityKind::Toolsets, "terminal".into(), false);
        assert_eq!(
            bot_capability_picks_applying(picks.clone(), ProfileConfigureRequest::default()).enabled_toolsets,
            Some(vec!["web".into()])
        );
        picks = bot_capability_picks_set(picks, BotCapabilityKind::Toolsets, "terminal".into(), true);
        assert_eq!(
            bot_capability_picks_applying(picks.clone(), ProfileConfigureRequest::default()).enabled_toolsets,
            Some(Vec::<String>::new())
        );
        picks = bot_capability_picks_set(picks, BotCapabilityKind::Skills, "notes".into(), false);
        picks = bot_capability_picks_set(picks, BotCapabilityKind::Mcp, "docs".into(), true);
        let req = bot_capability_picks_applying(picks, ProfileConfigureRequest::default());
        assert_eq!(req.disabled_skills, Some(vec!["notes".into()]));
        assert_eq!(req.enabled_mcp_servers, Some(vec!["docs".into()]));

        let row = |name: &str, on: bool| CapabilityPick { name: name.into(), enabled: on, label: String::new() };
        let details = |moa: bool| ProfileDetails {
            name: "p".into(),
            description: String::new(),
            soul: String::new(),
            model_provider: String::new(),
            model: String::new(),
            skills: Vec::new(),
            toolsets: vec![row("web", true), row("terminal", true), row("moa", moa)],
            mcp_servers: Vec::new(),
            toolsets_pinned: true,
        };
        let mut on = bot_capability_picks_from_details(details(true));
        assert_eq!(
            bot_capability_picks_visible_toolsets(on.clone()).into_iter().map(|t| t.name).collect::<Vec<_>>(),
            vec!["web", "terminal"]
        );
        on = bot_capability_picks_set(on, BotCapabilityKind::Toolsets, "terminal".into(), false);
        assert_eq!(
            bot_capability_picks_applying(on, ProfileConfigureRequest::default()).enabled_toolsets,
            Some(vec!["web".into(), "moa".into()])
        );
        let mut off = bot_capability_picks_from_details(details(false));
        off = bot_capability_picks_set(off, BotCapabilityKind::Toolsets, "terminal".into(), false);
        off = bot_capability_picks_set(off, BotCapabilityKind::Toolsets, "terminal".into(), true);
        assert_eq!(
            bot_capability_picks_applying(off, ProfileConfigureRequest::default()).enabled_toolsets,
            Some(vec!["web".into(), "terminal".into()])
        );
    }
}
