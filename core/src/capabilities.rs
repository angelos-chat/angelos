//! Hermes Desktop's Capabilities page (`apps/desktop/src/app/capabilities/index.tsx`, upstream
//! `bba2061988e`) on the gateway: one (gateway, profile) scope at a time (`scope-selector.tsx`),
//! with its Skills (installed list and the Hub), Toolsets (and the terminal backend), MCP servers,
//! backend (Python) plugins and Connectors. Every call is a gateway REST route or method, the same
//! ones desktop's `api/skills.ts`, `api/toolsets.ts`, `api/mcp.ts`, `capabilities/plugins` and
//! `capabilities/connectors/data/rpc.ts` use. Desktop sends the scope as `?profile=` on every REST
//! path (`electron/connection-config.ts:1023-1053` `pathWithProfileScope`) and as `profile` on
//! every method (`requestGatewayForAgent`), and so does this module.
//!
//! Not here, by owner decision: the computer-use permission grant (`api/toolsets.ts:134-141`),
//! desktop JS plugin hosting, `cli.exec`.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field, str_list};

/// `api/skills.ts:111` `HUB_REQUEST_TIMEOUT_MS`: hub reads are network-bound on the gateway.
const HUB_TIMEOUT: Duration = Duration::from_secs(45);
/// `api/mcp.ts:27-33`: a test connects for real, past the default budget.
pub const MCP_TEST_TIMEOUT_MS: u64 = 60_000;
/// `connectors/data/rpc.ts:66` `CONNECTOR_TIMEOUT_MS`.
pub const CONNECTOR_TIMEOUT_MS: u64 = 45_000;
/// Desktop's hub action poll (`store/hub-actions.ts:21` `POLL_MS`).
pub const HUB_ACTION_POLL_MS: u64 = 1_200;
/// `store/agent-plugins.ts:30` `PLUGIN_INSTALL_REQUEST_TIMEOUT_MS`: git clone/inspect exceeds 30 s.
pub const PLUGIN_INSTALL_TIMEOUT_MS: u64 = 120_000;
/// Toolsets desktop never lists (`lib/desktop-toolsets.ts:11-24`): platform-coupled ones and
/// internal plumbing.
const HIDDEN_TOOLSETS: &[&str] = &["discord", "discord_admin", "yuanbao", "context_engine", "moa"];
/// The toolset whose TCC permission grant (`toolset-detail.tsx:75`, `/api/tools/computer-use/…`)
/// stays out of scope; toggling the toolset itself on/off matches desktop (`toolsets-data.ts:40`).
pub const COMPUTER_USE_TOOLSET: &str = "computer_use";
/// The toolset whose detail holds the terminal backend picker (`toolset-detail.tsx:80-86`).
pub const TERMINAL_TOOLSET: &str = "terminal";

// MARK: - Records

/// One installed skill (`GET /api/skills`, `hermes_cli/web_routers/skills.py:360-395`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SkillRow {
    pub name: String,
    pub description: String,
    pub category: Option<String>,
    pub enabled: bool,
    /// Locked against agent edits (`skills.py:384-385`, `hermes curator lock`).
    pub locked: bool,
    /// `hub` / `bundled` / `external` / `agent` (`skills.py:388-392`).
    pub provenance: String,
    /// Use + view + patch events (`skill_usage.activity_count`).
    pub usage: u32,
}

/// A skill's whole `SKILL.md` (`GET /api/skills/content`, `skills.py:453-471`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SkillContent {
    pub name: String,
    pub content: String,
    pub path: String,
}

/// A skill the Hub offers (`_skill_meta_to_payload`, `skills.py:77-81`; the official catalog adds
/// `category` and `installed`, `:140-158`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HubSkill {
    pub name: String,
    pub description: String,
    pub source: String,
    pub identifier: String,
    /// `builtin` / `trusted` / `community`.
    pub trust_level: String,
    pub repo: Option<String>,
    pub tags: Vec<String>,
    pub category: Option<String>,
    /// Installed in this scope (`installed` flag, or listed in the answer's `installed` map).
    pub installed: bool,
}

/// `GET /api/skills/hub/search` (`skills.py:202-232`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HubSearch {
    pub results: Vec<HubSkill>,
    /// Sources that did not answer within the search's 30 s.
    pub timed_out: Vec<String>,
}

/// A Hub skill read without installing it (`GET /api/skills/hub/preview`, `skills.py:244-279`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HubPreview {
    pub skill: HubSkill,
    pub skill_md: String,
    pub files: Vec<String>,
}

/// A background action the gateway spawned (`spawn_profile_action`, `_common.py:128-135`), tailed
/// with `GET /api/actions/{name}/status` (`actions.py:385`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ActionStatus {
    pub name: String,
    pub running: bool,
    pub exit_code: Option<i64>,
    pub lines: Vec<String>,
}

/// One configurable toolset (`GET /api/tools/toolsets`, `hermes_cli/web_routers/tools.py:224-271`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ToolsetRow {
    pub name: String,
    pub label: String,
    pub description: String,
    pub platform_label: String,
    pub enabled: bool,
    /// Its keys are set (`_toolset_has_keys`); desktop shows "Needs keys" otherwise.
    pub configured: bool,
    pub tools: Vec<String>,
}

/// `PUT /api/tools/toolsets/{name}`'s answer (`tools.py:274-336`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ToolsetToggleOutcome {
    pub enabled: bool,
    /// An install-on-enable the gateway started (`tools-post-setup` action), if any.
    pub post_setup_started: Option<String>,
}

/// One terminal backend (`GET /api/tools/terminal/backends`, `tools.py:646-670`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TerminalBackend {
    pub name: String,
    pub label: String,
    pub description: String,
    pub active: bool,
    /// `ready` / `needs_setup` / `unavailable`.
    pub status: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TerminalBackends {
    pub active: String,
    pub backends: Vec<TerminalBackend>,
}

/// One MCP server without its secrets (`McpServerSummary`, `tui_gateway/mcp_rpc_helpers.py:32-54`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct McpServer {
    pub name: String,
    /// `http` / `stdio` / `unknown`.
    pub transport: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    /// Names of its `env` entries (never values).
    pub env_keys: Vec<String>,
    /// `oauth` / `header` / … or none.
    pub auth: Option<String>,
    pub oauth_tokens_present: Option<bool>,
    pub enabled: bool,
    /// The plugin that provides it; such a server cannot be changed here (`methods_tools.py:127-131`).
    pub plugin: Option<String>,
}

/// What the add / edit sheet sends. `preset` is a catalog id (`McpServersAddParams.preset`).
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct McpServerDraft {
    pub name: String,
    #[uniffi(default = None)]
    pub url: Option<String>,
    #[uniffi(default = None)]
    pub command: Option<String>,
    #[uniffi(default = [])]
    pub args: Vec<String>,
    #[uniffi(default = None)]
    pub preset: Option<String>,
}

/// One entry of the bundled MCP catalog (`mcp.catalog`, `methods_tools.py:1450-1466`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct McpCatalogEntry {
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub enabled: bool,
    /// Env keys it needs (names only).
    pub requires: Vec<String>,
    pub transport: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct McpTool {
    pub name: String,
    pub description: String,
}

/// `mcp.servers.test` (`methods_tools.py` `@_mcp_rpc("test")`): a probe failure is an answer, not
/// an error.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct McpTestOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub tools: Vec<McpTool>,
    pub prompts: Option<u32>,
    pub resources: Option<u32>,
    pub oauth_needed: bool,
}

/// One backend (Python) plugin (`AgentPluginRow`, `methods_tools.py:1665-1702`). Not a desktop JS
/// plugin: those are out of scope.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BackendPlugin {
    pub name: String,
    /// Canonical registry key (names collide across categories); toggles send it.
    pub key: String,
    pub version: String,
    pub description: String,
    /// `bundled` / `user` / `git` / … (`_discover_all_plugins`).
    pub source: String,
    /// `enabled` / `disabled` / `not enabled` (`plugins_cmd._plugin_status`).
    pub status: String,
    pub tools: Vec<String>,
    pub update_available: bool,
}

impl BackendPlugin {
    pub fn is_enabled(&self) -> bool {
        self.status == "enabled"
    }
}

/// `plugins.manage toggle`'s answer (`methods_tools.py:1743-1759`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PluginToggleOutcome {
    pub unchanged: bool,
    pub restart_required: bool,
}

/// One curated catalog entry (`plugins.catalog.lookup`, `methods_plugin_catalog.py:1-45`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PluginCatalogEntry {
    pub name: String,
    pub repo: String,
    pub sha: String,
    pub subdir: String,
    pub tier: String,
}

/// Result of `plugins.catalog.lookup` (`PluginCatalogLookupResult`, `tools_mcp_plugins.py:931-949`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PluginCatalogLookup {
    /// `found` / `invalid_name` / `unknown` / `unavailable`.
    pub status: String,
    pub entry: Option<PluginCatalogEntry>,
}

/// Result of `plugins.manage inspect` (`methods_tools.py:1789-1797`, `agent-plugins.ts:75-87`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PluginInspection {
    pub ok: bool,
    pub agent: bool,
    pub desktop: bool,
    pub agent_name: Option<String>,
    pub desktop_name: Option<String>,
    /// Full 40-character commit SHA read by `inspect` (`None` when missing or malformed).
    pub sha: Option<String>,
    pub warnings: Vec<String>,
    pub insecure: bool,
    pub error: Option<String>,
    /// `true` when the gateway answered 4017 / -32601 (backend predates `plugins.manage inspect`).
    pub unavailable: bool,
    /// `true` when `inspect` timed out after [`PLUGIN_INSTALL_TIMEOUT_MS`].
    pub timed_out: bool,
}

/// Input to `plugins.manage install` (`methods_tools.py:1772-1786`, `agent-plugins.ts:16-39`).
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct PluginInstallRequest {
    #[uniffi(default = None)]
    pub identifier: Option<String>,
    #[uniffi(default = None)]
    pub catalog_name: Option<String>,
    #[uniffi(default = false)]
    pub force: bool,
    /// Installed agent plugins are enabled by default (`methods_tools.py:1781`).
    #[uniffi(default = true)]
    pub enable: bool,
    #[uniffi(default = None)]
    pub ref_sha: Option<String>,
    #[uniffi(default = None)]
    pub inspected_sha: Option<String>,
}

/// Outcome class for `plugins.manage install` (`plugin-install-run.ts:88-95`).
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum PluginInstallStatus {
    Installed,
    /// `5026` with `data.reason == "source_moved"`.
    SourceMoved,
    /// `5026` with `data.reason == "exists"` when `force` was false.
    AlreadyExists,
    /// `4000` (`invalid params for plugins.manage: inspected_sha: ...`) from an older gateway.
    InspectedShaUnsupported,
    /// Exceeded the 120 s deadline; the gateway may still finish the install.
    TimedOut,
    Failed,
}

/// One MCP server started immediately by a newly installed plugin (`PluginLiveServer`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PluginLiveServer {
    pub name: String,
    pub connected: bool,
    pub tools: Vec<String>,
    pub error: Option<String>,
}

/// Structured result of `plugins.manage install` (`PluginsManageResult`, `plugin-install-run.ts`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PluginInstallOutcome {
    pub status: PluginInstallStatus,
    pub plugin_name: Option<String>,
    pub enabled: bool,
    pub sha: Option<String>,
    pub after_install_path: Option<String>,
    pub warnings: Vec<String>,
    pub missing_env: Vec<String>,
    pub python_dependencies: Vec<String>,
    pub known_issues: Vec<String>,
    pub live_mcp_servers: Vec<PluginLiveServer>,
    pub live_skills: Vec<String>,
    pub next_chat: bool,
    pub restart_required: bool,
    pub error: Option<String>,
}

impl Default for PluginInstallOutcome {
    fn default() -> Self {
        Self {
            status: PluginInstallStatus::Failed,
            plugin_name: None,
            enabled: false,
            sha: None,
            after_install_path: None,
            warnings: Vec::new(),
            missing_env: Vec::new(),
            python_dependencies: Vec::new(),
            known_issues: Vec::new(),
            live_mcp_servers: Vec::new(),
            live_skills: Vec::new(),
            next_chat: false,
            restart_required: false,
            error: None,
        }
    }
}

/// Valid 40-character hexadecimal commit SHA (`agent-plugins.ts:28` `COMMIT_SHA_RE`).
#[uniffi::export]
pub fn is_valid_plugin_commit_sha(raw: String) -> bool {
    normalize_commit_sha(Some(&raw)).is_some()
}

/// One account connector row (`ConnectorRow`, `connectors.list {owner: account}`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectorInfo {
    pub slug: String,
    pub enabled: bool,
    pub connected: bool,
    /// `pending` / `active` / `failed` / `expired` / `revoked` / `inactive`.
    pub status: Option<String>,
    pub status_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectorList {
    /// `false` when the gateway has no connectors (`_account_gate_closed`, `methods_connectors.py:241`).
    pub available: bool,
    pub connectors: Vec<ConnectorInfo>,
}

/// One connected account (`ConnectorAccountRow`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectorAccount {
    pub connection_id: String,
    pub connector: String,
    pub status: String,
    pub label: String,
    pub alias: Option<String>,
    pub active: bool,
}

/// One target of a connect operation (`ConnectionOperationTarget`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectorTarget {
    pub name: String,
    /// `"connect"` or `"reconnect"` (`tools/connectors/operation.py:30,61`); Stop Waiting never
    /// removes a `"reconnect"` target's account because its `connection_id` is the one being repaired.
    #[uniffi(default = "connect")]
    pub action: String,
    /// `pending` / `initiated` / `connected` / `skipped` / `failed` / `expired` / `not_connected`.
    pub state: String,
    pub detail: Option<String>,
    /// The sign-in page the gateway minted, `http(s)` only (anything else is dropped).
    pub connect_url: Option<String>,
    /// The account the sign-in is for (the pending one it opened, or the one it repairs); a give-up
    /// removes it when it never connected (`mutations.ts:312-316`).
    #[uniffi(default = None)]
    pub connection_id: Option<String>,
}

/// A connect operation (`ConnectorsConnectResult` / `ConnectionOperationStatus`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectorOperation {
    pub op_id: String,
    pub settled: bool,
    pub settled_by: Option<String>,
    /// Unix seconds.
    pub deadline_at: f64,
    pub targets: Vec<ConnectorTarget>,
}

impl ConnectorOperation {
    /// The first sign-in link (`connect-element.tsx:21`, `hosted-actions.ts:69`).
    pub fn connect_url(&self) -> Option<String> {
        self.targets.iter().find_map(|t| t.connect_url.clone())
    }
}

/// One tool a connector offers (`ConnectorToolRow`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnectorTool {
    pub slug: String,
    pub name: String,
    pub description: String,
    /// `read` / `write` / `destructive` / `unclassified`.
    pub facet: String,
}

/// A `skills.manage search` hit (`SkillHubHit`, `methods_tools.py` `_skills_search`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SkillHubHit {
    pub name: String,
    pub description: String,
}

// MARK: - Parsing (tolerant: a missing field reads as empty, as desktop's types allow)

fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

fn rows<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

pub fn skill_rows(v: &Value) -> Vec<SkillRow> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let name = opt_str_field(s, "name").filter(|n| !n.is_empty())?;
            Some(SkillRow {
                name,
                description: str_field(s, "description"),
                category: opt_str_field(s, "category").filter(|c| !c.is_empty()),
                enabled: opt_bool(s, "enabled").unwrap_or(true),
                locked: opt_bool(s, "locked").unwrap_or(false),
                provenance: opt_str_field(s, "provenance").unwrap_or_else(|| "agent".into()),
                usage: opt_u32(s, "usage").unwrap_or(0),
            })
        })
        .collect()
}

/// The answer's `installed` map (`_installed_hub_identifiers`): identifier → name.
fn installed_identifiers(v: &Value) -> Vec<String> {
    match v.get("installed") {
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

pub fn hub_skill(m: &Value, installed: &[String]) -> Option<HubSkill> {
    let identifier = opt_str_field(m, "identifier").filter(|i| !i.is_empty())?;
    Some(HubSkill {
        name: opt_str_field(m, "name").unwrap_or_else(|| identifier.clone()),
        description: str_field(m, "description"),
        source: str_field(m, "source"),
        trust_level: opt_str_field(m, "trust_level").unwrap_or_else(|| "community".into()),
        repo: opt_str_field(m, "repo").filter(|r| !r.is_empty()),
        tags: str_list(m.get("tags")),
        category: opt_str_field(m, "category"),
        installed: opt_bool(m, "installed").unwrap_or(false) || installed.contains(&identifier),
        identifier,
    })
}

pub fn hub_search(v: &Value) -> HubSearch {
    let installed = installed_identifiers(v);
    HubSearch { results: rows(v, "results").filter_map(|m| hub_skill(m, &installed)).collect(), timed_out: str_list(v.get("timed_out")) }
}

pub fn action_status(v: &Value) -> ActionStatus {
    ActionStatus {
        name: str_field(v, "name"),
        running: opt_bool(v, "running").unwrap_or(false),
        exit_code: v.get("exit_code").and_then(Value::as_i64),
        lines: str_list(v.get("lines")),
    }
}

/// `toolset_visible`: desktop's `isDesktopToolsetVisible` (`lib/desktop-toolsets.ts:22-24`).
pub fn toolset_visible(name: &str) -> bool {
    !HIDDEN_TOOLSETS.contains(&name)
}

pub fn toolset_rows(v: &Value) -> Vec<ToolsetRow> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let name = opt_str_field(t, "name").filter(|n| !n.is_empty() && toolset_visible(n))?;
            Some(ToolsetRow {
                label: opt_str_field(t, "label").filter(|l| !l.is_empty()).unwrap_or_else(|| name.clone()),
                description: str_field(t, "description"),
                platform_label: str_field(t, "platform_label"),
                enabled: opt_bool(t, "enabled").unwrap_or(false),
                configured: opt_bool(t, "configured").unwrap_or(true),
                tools: str_list(t.get("tools")),
                name,
            })
        })
        .collect()
}

pub fn terminal_backends(v: &Value) -> TerminalBackends {
    TerminalBackends {
        active: opt_str_field(v, "active").unwrap_or_else(|| "local".into()),
        backends: rows(v, "backends")
            .filter_map(|b| {
                Some(TerminalBackend {
                    name: opt_str_field(b, "name").filter(|n| !n.is_empty())?,
                    label: str_field(b, "label"),
                    description: str_field(b, "description"),
                    active: opt_bool(b, "active").unwrap_or(false),
                    status: opt_str_field(b, "status").unwrap_or_else(|| "ready".into()),
                    detail: opt_str_field(b, "detail").filter(|d| !d.is_empty()),
                })
            })
            .collect(),
    }
}

pub fn mcp_server(s: &Value) -> Option<McpServer> {
    Some(McpServer {
        name: opt_str_field(s, "name").filter(|n| !n.is_empty())?,
        transport: opt_str_field(s, "transport").unwrap_or_else(|| "unknown".into()),
        url: opt_str_field(s, "url").filter(|u| !u.is_empty()),
        command: opt_str_field(s, "command").filter(|c| !c.is_empty()),
        args: str_list(s.get("args")),
        env_keys: str_list(s.get("env")),
        auth: opt_str_field(s, "auth").filter(|a| !a.is_empty()),
        oauth_tokens_present: opt_bool(s, "oauth_tokens_present"),
        enabled: opt_bool(s, "enabled").unwrap_or(true),
        plugin: opt_str_field(s, "plugin").filter(|p| !p.is_empty()),
    })
}

pub fn mcp_test(v: &Value) -> McpTestOutcome {
    McpTestOutcome {
        ok: opt_bool(v, "ok").unwrap_or(false),
        error: opt_str_field(v, "error").filter(|e| !e.is_empty()),
        tools: rows(v, "tools")
            .filter_map(|t| Some(McpTool { name: opt_str_field(t, "name")?, description: str_field(t, "description") }))
            .collect(),
        prompts: opt_u32(v, "prompts"),
        resources: opt_u32(v, "resources"),
        oauth_needed: opt_bool(v, "oauth_needed").unwrap_or(false),
    }
}

pub fn backend_plugin(p: &Value) -> Option<BackendPlugin> {
    let name = opt_str_field(p, "name").filter(|n| !n.is_empty())?;
    Some(BackendPlugin {
        key: opt_str_field(p, "key").filter(|k| !k.is_empty()).unwrap_or_else(|| name.clone()),
        version: str_field(p, "version"),
        description: str_field(p, "description"),
        source: str_field(p, "source"),
        status: opt_str_field(p, "status").unwrap_or_else(|| "not enabled".into()),
        tools: str_list(p.get("tools")),
        update_available: opt_bool(p, "update_available").unwrap_or(false),
        name,
    })
}

pub(crate) fn normalize_commit_sha(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    (s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(s)
}

pub fn plugin_catalog_lookup(v: &Value) -> PluginCatalogLookup {
    let entry = v.get("entry").and_then(|e| e.as_object().map(|_| e)).and_then(|e| {
        Some(PluginCatalogEntry {
            name: opt_str_field(e, "name")?,
            repo: opt_str_field(e, "repo")?,
            sha: opt_str_field(e, "sha").unwrap_or_default(),
            subdir: str_field(e, "subdir"),
            tier: opt_str_field(e, "tier").unwrap_or_else(|| "community".into()),
        })
    });
    PluginCatalogLookup { status: opt_str_field(v, "status").unwrap_or_else(|| "unknown".into()), entry }
}

pub fn plugin_inspection(v: &Value) -> PluginInspection {
    PluginInspection {
        ok: opt_bool(v, "ok").unwrap_or(false),
        agent: opt_bool(v, "agent").unwrap_or(false),
        desktop: opt_bool(v, "desktop").unwrap_or(false),
        agent_name: opt_str_field(v, "agent_name"),
        desktop_name: opt_str_field(v, "desktop_name"),
        sha: normalize_commit_sha(opt_str_field(v, "sha").as_deref()),
        warnings: str_list(v.get("warnings")),
        insecure: opt_bool(v, "insecure").unwrap_or(false),
        error: opt_str_field(v, "error"),
        unavailable: false,
        timed_out: false,
    }
}

pub fn plugin_install_outcome(v: &Value, request_name: Option<&str>) -> PluginInstallOutcome {
    if opt_bool(v, "ok") != Some(true) {
        return PluginInstallOutcome {
            status: PluginInstallStatus::Failed,
            error: opt_str_field(v, "error").or_else(|| Some("Plugin install failed.".into())),
            warnings: str_list(v.get("warnings")),
            ..Default::default()
        };
    }
    let activation = v.get("activation");
    let live = activation.and_then(|a| a.get("live_now"));
    let live_mcp_servers = live
        .map(|l| {
            rows(l, "mcp_servers")
                .filter_map(|s| {
                    Some(PluginLiveServer {
                        name: opt_str_field(s, "name")?,
                        connected: opt_bool(s, "connected").unwrap_or(false),
                        tools: str_list(s.get("tools")),
                        error: opt_str_field(s, "error"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let live_skills = live
        .map(|l| rows(l, "skills").filter_map(|s| opt_str_field(s, "name")).collect())
        .unwrap_or_default();
    let next_chat = activation
        .and_then(|a| a.get("deferred"))
        .and_then(Value::as_object)
        .is_some_and(|m| m.values().any(|arr| arr.as_array().is_some_and(|a| !a.is_empty())));
    PluginInstallOutcome {
        status: PluginInstallStatus::Installed,
        plugin_name: opt_str_field(v, "plugin_name").or_else(|| request_name.map(str::to_owned)),
        enabled: opt_bool(v, "enabled").unwrap_or(true),
        sha: normalize_commit_sha(opt_str_field(v, "sha").as_deref()),
        after_install_path: opt_str_field(v, "after_install_path"),
        warnings: str_list(v.get("warnings")),
        missing_env: str_list(v.get("missing_env")),
        python_dependencies: str_list(v.get("python_dependencies")),
        known_issues: str_list(v.get("known_issues")),
        live_mcp_servers,
        live_skills,
        next_chat,
        restart_required: opt_bool(v, "restart_required").unwrap_or(false),
        error: None,
    }
}

fn classify_plugin_install_error(err: HermesError, sent_inspected_sha: bool) -> Result<PluginInstallOutcome> {
    let outcome = |status: PluginInstallStatus, error: String| PluginInstallOutcome {
        status,
        error: Some(error),
        ..Default::default()
    };
    match err {
        HermesError::Timeout { .. } => Ok(outcome(
            PluginInstallStatus::TimedOut,
            "Hermes stopped waiting for the install result, but the plugin may still be installing.".into(),
        )),
        HermesError::Refused { reason, message } if reason == "source_moved" => Ok(outcome(PluginInstallStatus::SourceMoved, message)),
        HermesError::Refused { reason, message } if reason == "exists" => Ok(outcome(PluginInstallStatus::AlreadyExists, message)),
        HermesError::Refused { reason, message }
            if reason == "invalid_params"
                && sent_inspected_sha
                && message.starts_with("invalid params for plugins.manage: inspected_sha: ") =>
        {
            Ok(outcome(PluginInstallStatus::InspectedShaUnsupported, message))
        }
        HermesError::Rpc { code: 4000, message }
            if sent_inspected_sha && message.starts_with("invalid params for plugins.manage: inspected_sha: ") =>
        {
            Ok(outcome(PluginInstallStatus::InspectedShaUnsupported, message))
        }
        HermesError::Rpc { message, .. } => Ok(outcome(PluginInstallStatus::Failed, message)),
        other => Err(other),
    }
}

/// Only a web page may be opened in the browser for a sign-in (desktop hands the link to the OS,
/// `connect-element.tsx:42`); any other scheme is dropped.
pub fn browser_url(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    matches!(url.scheme(), "https" | "http").then(|| url.to_string())
}

pub fn connector_operation(v: &Value) -> ConnectorOperation {
    ConnectorOperation {
        op_id: str_field(v, "op_id"),
        settled: opt_bool(v, "settled").unwrap_or(false),
        settled_by: opt_str_field(v, "settled_by"),
        deadline_at: v.get("deadline_at").and_then(Value::as_f64).unwrap_or(0.0),
        targets: rows(v, "targets")
            .map(|t| ConnectorTarget {
                name: str_field(t, "name"),
                action: opt_str_field(t, "action").unwrap_or_else(|| "connect".into()),
                state: str_field(t, "state"),
                detail: opt_str_field(t, "detail").filter(|d| !d.is_empty()),
                connect_url: opt_str_field(t, "connect_url").and_then(|u| browser_url(&u)),
                connection_id: opt_str_field(t, "connection_id").filter(|c| !c.is_empty()),
            })
            .collect(),
    }
}

fn profile_query(profile: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new()).append_pair("profile", profile).finish()
}

fn with_query(path: &str, profile: &str, pairs: &[(&str, &str)]) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        q.append_pair(k, v);
    }
    q.append_pair("profile", profile);
    format!("{path}?{}", q.finish())
}

/// The scope's `profile` routing key, always sent (desktop's `requestGatewayForAgent` names it).
fn scoped(p: Value, profile: &str) -> Map<String, Value> {
    with_profile(params(p), &Some(profile.to_owned()))
}

// MARK: - Client

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    // Skills (`api/skills.ts`)

    /// The scope's installed skills, disabled ones included (`GET /api/skills`).
    pub async fn capability_skills(&self, gateway_id: String, profile: String) -> Result<Vec<SkillRow>> {
        let v = self.http(&gateway_id, "GET", &format!("/api/skills?{}", profile_query(&profile)), Some(&profile), None).await?;
        Ok(skill_rows(&v))
    }

    /// `PUT /api/skills/toggle` (`skills.ts:33-44`; `skills.py:435-450`, applies to new sessions).
    pub async fn set_skill_enabled(&self, gateway_id: String, profile: String, name: String, enabled: bool) -> Result<()> {
        let path = format!("/api/skills/toggle?{}", profile_query(&profile));
        self.http(&gateway_id, "PUT", &path, Some(&profile), Some(json!({"name": name, "enabled": enabled}))).await?;
        Ok(())
    }

    /// `PUT /api/skills/lock` (`skills.ts:47-58`; 404 for an unknown skill, `skills.py:412-432`).
    pub async fn set_skill_locked(&self, gateway_id: String, profile: String, name: String, locked: bool) -> Result<()> {
        let path = format!("/api/skills/lock?{}", profile_query(&profile));
        self.http(&gateway_id, "PUT", &path, Some(&profile), Some(json!({"name": name, "locked": locked}))).await?;
        Ok(())
    }

    /// A skill's `SKILL.md` for the detail pane (`GET /api/skills/content`, `skill-detail.tsx:37-41`).
    pub async fn skill_content(&self, gateway_id: String, profile: String, name: String) -> Result<SkillContent> {
        let path = with_query("/api/skills/content", &profile, &[("name", &name)]);
        let v = self.http(&gateway_id, "GET", &path, Some(&profile), None).await?;
        Ok(SkillContent { name: opt_str_field(&v, "name").unwrap_or(name), content: str_field(&v, "content"), path: str_field(&v, "path") })
    }

    /// The official optional-skills catalog with this scope's installed flags
    /// (`GET /api/skills/hub/official`, `skills.ts:116-121`).
    pub async fn hub_official_skills(&self, gateway_id: String, profile: String) -> Result<Vec<HubSkill>> {
        let v = self.hub_get(&gateway_id, &profile, &format!("/api/skills/hub/official?{}", profile_query(&profile))).await?;
        Ok(rows(&v, "skills").filter_map(|m| hub_skill(m, &[])).collect())
    }

    /// `GET /api/skills/hub/search` (`skills.ts:146-159`: `source=all`, 20 results). A blank query
    /// is answered empty by the route (`skills.py:206-208`) and is not sent.
    pub async fn hub_search(&self, gateway_id: String, profile: String, query: String) -> Result<HubSearch> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(HubSearch { results: Vec::new(), timed_out: Vec::new() });
        }
        let path = with_query("/api/skills/hub/search", &profile, &[("q", q), ("source", "all"), ("limit", "20")]);
        Ok(hub_search(&self.hub_get(&gateway_id, &profile, &path).await?))
    }

    /// A Hub skill's `SKILL.md` and file list without installing it (`GET /api/skills/hub/preview`;
    /// 404 when no source knows it, `skills.py:235-241`).
    pub async fn hub_preview(&self, gateway_id: String, profile: String, identifier: String) -> Result<HubPreview> {
        let path = with_query("/api/skills/hub/preview", &profile, &[("identifier", &identifier)]);
        let v = self.hub_get(&gateway_id, &profile, &path).await?;
        let skill = hub_skill(&v, &[]).unwrap_or(HubSkill {
            name: identifier.clone(), description: String::new(), source: String::new(), identifier, trust_level: "community".into(),
            repo: None, tags: Vec::new(), category: None, installed: false,
        });
        Ok(HubPreview { skill, skill_md: str_field(&v, "skill_md"), files: str_list(v.get("files")) })
    }

    /// Start a Hub install (`POST /api/skills/hub/install`, `skills.py:97-103`): the gateway runs
    /// `hermes skills install <id> --yes` in the background; the answer is the action to tail.
    pub async fn hub_install(&self, gateway_id: String, profile: String, identifier: String) -> Result<String> {
        let path = format!("/api/skills/hub/install?{}", profile_query(&profile));
        let v = self.http(&gateway_id, "POST", &path, Some(&profile), Some(json!({"identifier": identifier}))).await?;
        opt_str_field(&v, "name").ok_or_else(|| HermesError::Protocol { message: "the install started no action".into() })
    }

    /// Start a Hub uninstall of an installed skill (`POST /api/skills/hub/uninstall`, `skills.py:106-112`).
    pub async fn hub_uninstall(&self, gateway_id: String, profile: String, name: String) -> Result<String> {
        let path = format!("/api/skills/hub/uninstall?{}", profile_query(&profile));
        let v = self.http(&gateway_id, "POST", &path, Some(&profile), Some(json!({"name": name}))).await?;
        opt_str_field(&v, "name").ok_or_else(|| HermesError::Protocol { message: "the uninstall started no action".into() })
    }

    /// Tail a spawned action (`GET /api/actions/{name}/status?lines=200`, `system.ts:174-179`; 404
    /// for an action this gateway does not know, `actions.py:388-390`).
    pub async fn action_status(&self, gateway_id: String, profile: String, name: String) -> Result<ActionStatus> {
        let path = with_query(&format!("/api/actions/{}/status", crate::http::path_segment(&name)?), &profile, &[("lines", "200")]);
        Ok(action_status(&self.http(&gateway_id, "GET", &path, Some(&profile), None).await?))
    }

    // Toolsets (`api/toolsets.ts`)

    /// The scope's configurable toolsets, minus the ones desktop hides (`GET /api/tools/toolsets`).
    pub async fn capability_toolsets(&self, gateway_id: String, profile: String) -> Result<Vec<ToolsetRow>> {
        let v = self.http(&gateway_id, "GET", &format!("/api/tools/toolsets?{}", profile_query(&profile)), Some(&profile), None).await?;
        Ok(toolset_rows(&v))
    }

    /// `PUT /api/tools/toolsets/{name}` (`toolsets.ts:226-237`; 400 for an unknown toolset,
    /// `tools.py:198-204`). Matches desktop (`toolsets-tab.tsx:86-102`, `toolsets-data.ts:40`):
    /// `computer_use` can be turned both on and off here (enabling it on the gateway starts
    /// `cua_driver` post-setup on the host, `tools.py:306-336`). TCC permission grants stay out of
    /// scope (`/api/tools/computer-use/…`).
    pub async fn set_toolset_enabled(&self, gateway_id: String, profile: String, name: String, enabled: bool) -> Result<ToolsetToggleOutcome> {
        let path = format!("/api/tools/toolsets/{}?{}", crate::http::path_segment(&name)?, profile_query(&profile));
        let v = self.http(&gateway_id, "PUT", &path, Some(&profile), Some(json!({"enabled": enabled}))).await?;
        Ok(ToolsetToggleOutcome { enabled: opt_bool(&v, "enabled").unwrap_or(enabled), post_setup_started: opt_str_field(&v, "post_setup_started") })
    }

    /// The terminal backends with their health (`GET /api/tools/terminal/backends`).
    pub async fn terminal_backends(&self, gateway_id: String, profile: String) -> Result<TerminalBackends> {
        let v = self.http(&gateway_id, "GET", &format!("/api/tools/terminal/backends?{}", profile_query(&profile)), Some(&profile), None).await?;
        Ok(terminal_backends(&v))
    }

    /// `PUT /api/tools/terminal/backend` (400 for an unknown backend; one that needs setup is
    /// allowed, `tools.py:673-694`).
    pub async fn select_terminal_backend(&self, gateway_id: String, profile: String, backend: String) -> Result<()> {
        let path = format!("/api/tools/terminal/backend?{}", profile_query(&profile));
        self.http(&gateway_id, "PUT", &path, Some(&profile), Some(json!({"backend": backend}))).await?;
        Ok(())
    }

    // MCP servers (`mcp.servers.*`, as desktop's Connectors tab and Bots' MCP setup call them)

    /// `mcp.servers.list` (`connectors/data/rpc.ts:178`).
    pub async fn mcp_servers(&self, gateway_id: String, profile: String) -> Result<Vec<McpServer>> {
        let v = self.call(&gateway_id, "mcp.servers.list", scoped(json!({}), &profile)).await?;
        Ok(rows(&v, "servers").filter_map(mcp_server).collect())
    }

    /// The bundled catalog with this scope's installed flags (`mcp.catalog`, `mcp-setup.tsx`,
    /// `create-dialog.tsx:441`).
    pub async fn mcp_catalog(&self, gateway_id: String, profile: String) -> Result<Vec<McpCatalogEntry>> {
        let v = self.call(&gateway_id, "mcp.catalog", scoped(json!({}), &profile)).await?;
        Ok(rows(&v, "servers")
            .filter_map(|e| {
                Some(McpCatalogEntry {
                    name: opt_str_field(e, "name")?,
                    description: str_field(e, "description"),
                    installed: opt_bool(e, "installed").unwrap_or(false),
                    enabled: opt_bool(e, "enabled").unwrap_or(false),
                    requires: str_list(e.get("requires")),
                    transport: opt_str_field(e, "transport").unwrap_or_else(|| "stdio".into()),
                })
            })
            .collect())
    }

    /// `mcp.servers.add` from a catalog `preset` or a `url` / `command` + `args` (4090 for a name
    /// already used, 4063 without either, `methods_tools.py` `@_mcp_rpc("add")`).
    pub async fn mcp_add_server(&self, gateway_id: String, profile: String, draft: McpServerDraft) -> Result<McpServer> {
        let mut p = scoped(json!({"name": draft.name.trim()}), &profile);
        let mut config = Map::new();
        if let Some(url) = draft.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
            config.insert("url".into(), json!(url));
        } else if let Some(command) = draft.command.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            config.insert("command".into(), json!(command));
            config.insert("args".into(), json!(draft.args));
        }
        if !config.is_empty() {
            p.insert("config".into(), Value::Object(config));
        }
        if let Some(preset) = draft.preset.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            p.insert("preset".into(), json!(preset));
        }
        let v = self.call(&gateway_id, "mcp.servers.add", p).await?;
        v.get("server").and_then(mcp_server).ok_or_else(|| HermesError::Protocol { message: "mcp.servers.add answered no server".into() })
    }

    /// Change a server's address the way desktop's MCP editor saves (`use-mcp-servers.ts:227-238`):
    /// the scope's whole raw `mcp_servers` map (`GET /api/config?include_defaults=false`, which is
    /// not redacted, `web_server_config.py:420-432`) with this entry's transport replaced, written
    /// back with `PUT /api/mcp/servers`, which replaces the map (`mcp.py:160-180`). Everything else
    /// in the entry (`env` refs, headers, `enabled`, `tools`) is kept.
    pub async fn mcp_edit_server(&self, gateway_id: String, profile: String, draft: McpServerDraft) -> Result<()> {
        let read = with_query("/api/config", &profile, &[("include_defaults", "false")]);
        let config = self.http(&gateway_id, "GET", &read, Some(&profile), None).await?;
        let mut servers = config.get("mcp_servers").and_then(Value::as_object).cloned().unwrap_or_default();
        let name = draft.name.trim();
        let entry = servers.get_mut(name).and_then(Value::as_object_mut).ok_or_else(|| HermesError::Rpc {
            code: 404,
            message: format!("Server '{name}' is not in this profile's settings (a plugin's server cannot be edited)."),
        })?;
        mcp_set_transport(entry, &draft)?;
        let write = format!("/api/mcp/servers?{}", profile_query(&profile));
        self.http(&gateway_id, "PUT", &write, Some(&profile), Some(json!({"servers": servers}))).await?;
        Ok(())
    }

    /// `PUT /api/mcp/servers/{name}/enabled` (`mcp.ts:77-84`; 404 for an unknown server, 409 for a
    /// plugin's, `mcp.py:372-397`). Takes effect in new sessions.
    pub async fn mcp_set_enabled(&self, gateway_id: String, profile: String, name: String, enabled: bool) -> Result<()> {
        let path = format!("/api/mcp/servers/{}/enabled?{}", crate::http::path_segment(&name)?, profile_query(&profile));
        self.http(&gateway_id, "PUT", &path, Some(&profile), Some(json!({"enabled": enabled}))).await?;
        Ok(())
    }

    /// `mcp.servers.remove`; a server already gone (4064) counts as removed (`true` = it was there).
    pub async fn mcp_remove_server(&self, gateway_id: String, profile: String, name: String) -> Result<bool> {
        match self.call(&gateway_id, "mcp.servers.remove", scoped(json!({"name": name}), &profile)).await {
            Ok(_) => Ok(true),
            Err(HermesError::Rpc { code: 4064, message }) if message.contains("server '") => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Store a server's API key on the gateway (`mcp.servers.set_api_key`, `mcp-setup.tsx:198-214`):
    /// the value goes to the profile's `.env` and config gets only a `${VAR}` reference. The value
    /// is never logged or kept here.
    pub async fn mcp_set_api_key(&self, gateway_id: String, profile: String, name: String, env_var: Option<String>, value: String) -> Result<String> {
        let mut p = scoped(json!({"name": name, "value": value}), &profile);
        if let Some(env) = env_var.map(|e| e.trim().to_owned()).filter(|e| !e.is_empty()) {
            p.insert("env_var".into(), json!(env));
        }
        let v = self.call(&gateway_id, "mcp.servers.set_api_key", p).await?;
        Ok(str_field(&v, "env_var"))
    }

    /// Connect, list tools, disconnect (`mcp.servers.test`; desktop gives it 60 s, `mcp.ts:27-33`).
    pub async fn mcp_test_server(&self, gateway_id: String, profile: String, name: String) -> Result<McpTestOutcome> {
        let v = self.call(&gateway_id, "mcp.servers.test", scoped(json!({"name": name}), &profile)).await?;
        Ok(mcp_test(&v))
    }

    // Backend plugins (`plugins.manage`, the Plugins tab's Agent column)

    /// `plugins.manage list` (`methods_tools.py:1737-1740`).
    pub async fn backend_plugins(&self, gateway_id: String, profile: String) -> Result<Vec<BackendPlugin>> {
        let v = self.call(&gateway_id, "plugins.manage", scoped(json!({"action": "list"}), &profile)).await?;
        Ok(rows(&v, "plugins").filter_map(backend_plugin).collect())
    }

    /// `plugins.manage toggle` by the canonical `key` (`methods_tools.py:1743-1759`).
    pub async fn set_backend_plugin_enabled(&self, gateway_id: String, profile: String, key: String, enable: bool) -> Result<PluginToggleOutcome> {
        let v = self.call(&gateway_id, "plugins.manage", scoped(json!({"action": "toggle", "key": key, "enable": enable}), &profile)).await?;
        Ok(PluginToggleOutcome { unchanged: opt_bool(&v, "unchanged").unwrap_or(false), restart_required: opt_bool(&v, "restart_required").unwrap_or(false) })
    }

    /// `plugins.manage remove` of a user install (bundled ones are refused, `plugins_cmd_remove.py:144-155`).
    pub async fn remove_backend_plugin(&self, gateway_id: String, profile: String, name: String) -> Result<()> {
        self.call(&gateway_id, "plugins.manage", scoped(json!({"action": "remove", "name": name}), &profile)).await?;
        Ok(())
    }

    /// `plugins.catalog.lookup` (`methods_plugin_catalog.py:1-45`): resolves one curated entry by
    /// name from the gateway's cached/in-tree catalog without client-side web access.
    pub async fn lookup_plugin_catalog(&self, gateway_id: String, profile: String, name: String) -> Result<PluginCatalogLookup> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig { message: "Catalog plugin name is required.".into() });
        }
        let v = self.call(&gateway_id, "plugins.catalog.lookup", scoped(json!({"name": trimmed}), &profile)).await?;
        Ok(plugin_catalog_lookup(&v))
    }

    /// `plugins.manage inspect` (`methods_tools.py:1789-1797`, `agent-plugins.ts:255-296`): reads
    /// repository or catalog entry components (`agent`/`desktop`) and reviewed commit SHA (120 s).
    pub async fn inspect_plugin(
        &self,
        gateway_id: String,
        profile: String,
        identifier: Option<String>,
        catalog_name: Option<String>,
    ) -> Result<PluginInspection> {
        let p = build_plugin_target_params("inspect", identifier.as_deref(), catalog_name.as_deref(), &profile)?;
        match self.call_timed(&gateway_id, "plugins.manage", p, self.plugin_install_timeout_ms()).await {
            Ok(v) => Ok(plugin_inspection(&v)),
            Err(HermesError::Rpc { code, message }) if code == 4017 || code == -32601 => Ok(PluginInspection {
                ok: false,
                agent: false,
                desktop: false,
                agent_name: None,
                desktop_name: None,
                sha: None,
                warnings: Vec::new(),
                insecure: false,
                error: Some(message),
                unavailable: true,
                timed_out: false,
            }),
            Err(HermesError::Timeout { .. }) => Ok(PluginInspection {
                ok: false,
                agent: false,
                desktop: false,
                agent_name: None,
                desktop_name: None,
                sha: None,
                warnings: Vec::new(),
                insecure: false,
                error: Some("Inspecting repository timed out.".into()),
                unavailable: false,
                timed_out: true,
            }),
            Err(e) => Err(e),
        }
    }

    /// `plugins.manage install` (`methods_tools.py:1772-1786`, `agent-plugins.ts:199-250`): installs
    /// the agent (gateway) half at a pinned SHA (`ref_sha` or catalog pin) or `inspected_sha`,
    /// enabled by default (120 s timeout; never calls `install_desktop`).
    pub async fn install_agent_plugin(
        &self,
        gateway_id: String,
        profile: String,
        request: PluginInstallRequest,
    ) -> Result<PluginInstallOutcome> {
        let mut p = build_plugin_target_params(
            "install",
            request.identifier.as_deref(),
            request.catalog_name.as_deref(),
            &profile,
        )?;
        let ref_sha = match request.ref_sha.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(normalize_commit_sha(Some(raw)).ok_or_else(|| HermesError::InvalidConfig {
                message: "Must be a full 40-character commit SHA (branches and tags are not accepted).".into(),
            })?),
            None => None,
        };
        let inspected_sha = if ref_sha.is_some() { None } else { normalize_commit_sha(request.inspected_sha.as_deref()) };
        p.insert("force".into(), json!(request.force));
        p.insert("enable".into(), json!(request.enable));
        if let Some(sha) = &ref_sha {
            p.insert("ref".into(), json!(sha));
        }
        if let Some(sha) = &inspected_sha {
            p.insert("inspected_sha".into(), json!(sha));
        }
        let fallback_name = request.catalog_name.as_deref().or(request.identifier.as_deref()).map(str::trim);
        match self.call_timed(&gateway_id, "plugins.manage", p, self.plugin_install_timeout_ms()).await {
            Ok(v) => Ok(plugin_install_outcome(&v, fallback_name)),
            Err(e) => classify_plugin_install_error(e, inspected_sha.is_some()),
        }
    }

    // Connectors (`connectors/data/rpc.ts`)

    /// The account's connectors (`connectors.list {owner: account}`, `rpc.ts:114`).
    pub async fn connectors(&self, gateway_id: String, profile: String) -> Result<ConnectorList> {
        let v = self.call(&gateway_id, "connectors.list", scoped(json!({"owner": {"type": "account"}}), &profile)).await?;
        Ok(ConnectorList {
            available: opt_bool(&v, "available").unwrap_or(false),
            connectors: rows(&v, "connectors")
                .filter_map(|c| {
                    Some(ConnectorInfo {
                        slug: opt_str_field(c, "connector")?,
                        enabled: opt_bool(c, "enabled").unwrap_or(false),
                        connected: opt_bool(c, "connected").unwrap_or(false),
                        status: opt_str_field(c, "connection_status"),
                        status_reason: opt_str_field(c, "status_reason").filter(|r| !r.is_empty()),
                    })
                })
                .collect(),
        })
    }

    /// The accounts connected for `connector` (all when `None`; `connectors.accounts`, `rpc.ts:118-119`).
    pub async fn connector_accounts(&self, gateway_id: String, profile: String, connector: Option<String>) -> Result<Vec<ConnectorAccount>> {
        let mut p = scoped(json!({}), &profile);
        if let Some(c) = connector {
            p.insert("connector".into(), json!(c));
        }
        let v = self.call(&gateway_id, "connectors.accounts", p).await?;
        Ok(rows(&v, "accounts")
            .filter_map(|a| {
                Some(ConnectorAccount {
                    connection_id: opt_str_field(a, "connection_id")?,
                    connector: str_field(a, "connector"),
                    status: str_field(a, "status"),
                    label: str_field(a, "label"),
                    alias: opt_str_field(a, "alias").filter(|x| !x.is_empty()),
                    active: opt_bool(a, "active").unwrap_or(false),
                })
            })
            .collect())
    }

    /// Start (or reuse) a sign-in for one connector (`connectors.connect`, `rpc.ts:147-167`). The
    /// app opens the operation's `connect_url` in the browser, as desktop does
    /// (`hosted-actions.ts:65-77`), and follows it with `connector_operation`. The account a sign-in
    /// is for rides as desktop sends it (`rpc.ts:159-164`): its `alias` when it has one, else, on a
    /// reconnect, its `connection_id` (the only way to repair an unnamed account; the server uses
    /// both, `methods_connectors.py:213-215`).
    pub async fn connect_connector(&self, gateway_id: String, profile: String, connector: String, reconnect: bool, alias: Option<String>,
                                   connection_id: Option<String>) -> Result<ConnectorOperation> {
        let mut p = scoped(json!({"owner": {"type": "account"}, "connectors": [connector], "reconnect": reconnect}), &profile);
        if let Some(alias) = alias.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()) {
            p.insert("alias".into(), json!(alias));
        } else if let Some(id) = connection_id.map(|c| c.trim().to_owned()).filter(|c| reconnect && !c.is_empty()) {
            p.insert("connection_id".into(), json!(id));
        }
        Ok(connector_operation(&self.call(&gateway_id, "connectors.connect", p).await?))
    }

    /// Stop Waiting, as desktop's `giveUp` (`connectors/data/mutations.ts:303-319`): send
    /// `connection.respond {settled_by: "continue"}` (`rpc.ts:172-173`), then remove the account of
    /// each target that never connected, best-effort, and never a `"reconnect"` target's account
    /// (it is the one being repaired). A successful respond closes the operation (`run.py:85-92`,
    /// `live.py:65-69`), so its status re-read usually answers 4004: the account list is then the
    /// live source, and every account that is not `active` (pending, failed, expired, revoked;
    /// `managed.py:27-36`) is removed, as desktop removes every target that didn't connect.
    pub async fn give_up_connector_sign_in(&self, gateway_id: String, profile: String, operation: ConnectorOperation) -> Result<()> {
        let p = scoped(json!({"owner": {"type": "account"}, "op_id": operation.op_id, "result": {"settled_by": "continue"}}), &profile);
        let answered = match self.call(&gateway_id, "connection.respond", p).await {
            Err(HermesError::Refused { reason, .. }) if reason == "unknown_operation" => Ok(()),
            other => other.map(|_| ()),
        };
        let targets = match self.connector_operation(gateway_id.clone(), profile.clone(), operation.op_id.clone()).await {
            Ok(latest) => latest.targets,
            // Settled and closed (4004), or the re-read failed: never fall back to the old snapshot,
            // which may list a target that has connected since. Ask the account list instead.
            Err(_) => {
                if !operation.targets.iter().any(|t| t.state != "connected" && t.action != "reconnect" && t.connection_id.is_some()) {
                    Vec::new()
                } else if let Ok(accounts) = self.connector_accounts(gateway_id.clone(), profile.clone(), None).await {
                    let not_active: HashSet<String> = accounts.into_iter()
                        .filter(|a| a.status != "active")
                        .map(|a| a.connection_id)
                        .collect();
                    operation.targets.into_iter()
                        .filter(|t| t.connection_id.as_ref().is_some_and(|id| not_active.contains(id)))
                        .collect()
                } else {
                    Vec::new()
                }
            }
        };
        for target in targets.iter().filter(|t| t.state != "connected" && t.action != "reconnect") {
            if let Some(id) = target.connection_id.clone() {
                let _ = self.disconnect_connector_account(gateway_id.clone(), profile.clone(), id).await;
            }
        }
        answered
    }

    /// The operation's snapshot (`connectors.operation.status`, `rpc.ts:126-127`).
    pub async fn connector_operation(&self, gateway_id: String, profile: String, op_id: String) -> Result<ConnectorOperation> {
        let p = scoped(json!({"owner": {"type": "account"}, "op_id": op_id}), &profile);
        Ok(connector_operation(&self.call(&gateway_id, "connectors.operation.status", p).await?))
    }

    /// Disconnect one account (`connectors.accounts.remove`, `rpc.ts:135-136`). An account already
    /// gone (4041 `connection_not_found`, `methods_connectors_account.py:185-186`) is `false`.
    pub async fn disconnect_connector_account(&self, gateway_id: String, profile: String, connection_id: String) -> Result<bool> {
        match self.call(&gateway_id, "connectors.accounts.remove", scoped(json!({"connection_id": connection_id}), &profile)).await {
            Ok(_) => Ok(true),
            Err(HermesError::Refused { reason, .. }) if reason == "connection_not_found" => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// A connector's tools (`connectors.tools`, `rpc.ts:123-124`).
    pub async fn connector_tools(&self, gateway_id: String, profile: String, connector: String) -> Result<Vec<ConnectorTool>> {
        let v = self.call(&gateway_id, "connectors.tools", scoped(json!({"slug": connector, "refresh": false}), &profile)).await?;
        Ok(rows(&v, "tools")
            .filter_map(|t| {
                Some(ConnectorTool {
                    slug: opt_str_field(t, "slug")?,
                    name: str_field(t, "name"),
                    description: str_field(t, "description"),
                    facet: opt_str_field(t, "facet").unwrap_or_else(|| "unclassified".into()),
                })
            })
            .collect())
    }

    // Bots' skills hub (`plugins/hermes-bots/skills-hub.tsx:146-178`)

    /// `skills.manage search`, unscoped as desktop sends it (the hub is shared, `methods_tools.py:1424-1427`).
    pub async fn skills_manage_search(&self, gateway_id: String, query: String) -> Result<Vec<SkillHubHit>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let v = self.call(&gateway_id, "skills.manage", params(json!({"action": "search", "query": q}))).await?;
        Ok(rows(&v, "results").filter_map(|r| Some(SkillHubHit { name: opt_str_field(r, "name")?, description: str_field(r, "description") })).collect())
    }

    /// `skills.manage install` into `profile` (`None`: the gateway's own, as desktop's create-time
    /// install). A refused or failed install is the gateway's 5031 with the CLI's last line.
    pub async fn skills_manage_install(&self, gateway_id: String, profile: Option<String>, name: String) -> Result<String> {
        let p = with_profile(params(json!({"action": "install", "query": name})), &profile);
        let v = self.call(&gateway_id, "skills.manage", p).await?;
        if v.get("installed").and_then(Value::as_bool) != Some(true) {
            return Err(HermesError::Unavailable { message: format!("{name} was not installed.") });
        }
        Ok(opt_str_field(&v, "name").unwrap_or(name))
    }
}

impl HermesClient {
    async fn hub_get(&self, gateway_id: &str, profile: &str, path: &str) -> Result<Value> {
        let target = self.connection(gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        crate::http::request_json_timed(&target, "GET", path, Some(profile), None, crate::http::DEFAULT_MAX_RESPONSE_BYTES, HUB_TIMEOUT).await
    }
}

fn build_plugin_target_params(
    action: &str,
    identifier: Option<&str>,
    catalog_name: Option<&str>,
    profile: &str,
) -> Result<Map<String, Value>> {
    let ident = identifier.map(str::trim).filter(|s| !s.is_empty());
    let catalog = catalog_name.map(str::trim).filter(|s| !s.is_empty());
    if ident.is_none() && catalog.is_none() {
        return Err(HermesError::InvalidConfig { message: "Repository URL or catalog name is required.".into() });
    }
    let mut p = scoped(json!({"action": action}), profile);
    if let Some(ident) = ident {
        p.insert("identifier".into(), json!(ident));
    }
    if let Some(catalog) = catalog {
        p.insert("catalog_name".into(), json!(catalog));
    }
    Ok(p)
}

/// An edited server's transport: a `url` drops `command` / `args`, a `command` drops `url` (and
/// the http-only `headers` stay, harmless). Neither is refused, as the server would (4063).
fn mcp_set_transport(entry: &mut Map<String, Value>, draft: &McpServerDraft) -> Result<()> {
    let url = draft.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
    let command = draft.command.as_deref().map(str::trim).filter(|c| !c.is_empty());
    match (url, command) {
        (Some(url), _) => {
            entry.insert("url".into(), json!(url));
            entry.remove("command");
            entry.remove("args");
        }
        (None, Some(command)) => {
            entry.insert("command".into(), json!(command));
            entry.insert("args".into(), json!(draft.args));
            entry.remove("url");
        }
        (None, None) => return Err(HermesError::InvalidConfig { message: "Give the server a URL or a command.".into() }),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_as_the_routes_write_them() {
        let skills = skill_rows(&json!([
            {"name": "web-search", "description": "d", "category": "research", "enabled": false, "locked": true, "usage": 3, "provenance": "hub"},
            {"name": "", "description": "nameless"},
            {"name": "notes", "description": ""}
        ]));
        assert_eq!(skills.len(), 2);
        assert_eq!((skills[0].enabled, skills[0].locked, skills[0].usage, skills[0].provenance.as_str()), (false, true, 3, "hub"));
        assert_eq!((skills[1].enabled, skills[1].provenance.as_str(), skills[1].category.clone()), (true, "agent", None));

        let found = hub_search(&json!({"results": [
            {"name": "a", "identifier": "official/x/a", "source": "official", "trust_level": "builtin", "tags": ["t"]},
            {"name": "b", "identifier": "gh/o/b", "source": "github", "trust_level": "community", "repo": "o/b"},
            {"name": "no id"}
        ], "installed": {"gh/o/b": "b"}, "timed_out": ["clawhub"]}));
        assert_eq!(found.results.iter().map(|r| (r.name.as_str(), r.installed)).collect::<Vec<_>>(), vec![("a", false), ("b", true)]);
        assert_eq!(found.timed_out, vec!["clawhub"]);
    }

    #[test]
    fn hidden_toolsets_are_left_out_as_desktop_leaves_them() {
        let rows = toolset_rows(&json!([
            {"name": "web", "label": "Web", "enabled": true, "configured": false, "tools": ["web_search"]},
            {"name": "moa", "label": "MoA", "enabled": true},
            {"name": "discord", "enabled": false},
            {"name": "terminal", "enabled": true}
        ]));
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["web", "terminal"]);
        assert!(!rows[0].configured);
        assert_eq!(rows[1].label, "terminal", "a missing label reads as the name");
    }

    #[test]
    fn only_web_pages_are_opened_for_a_sign_in() {
        assert_eq!(browser_url("https://connect.example/a?b=1").as_deref(), Some("https://connect.example/a?b=1"));
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "hermes://x", "not a url", ""] {
            assert_eq!(browser_url(bad), None, "{bad}");
        }
        let op = connector_operation(&json!({"op_id": "op1", "seq": 1, "deadline_at": 10.5, "settled": false,
            "targets": [{"name": "gmail", "kind": "connector", "action": "connect", "state": "initiated", "connect_url": "javascript:x"},
                        {"name": "slack", "kind": "connector", "action": "connect", "state": "initiated", "connect_url": "https://s.example/x"}]}));
        assert_eq!(op.connect_url().as_deref(), Some("https://s.example/x"));
        assert_eq!(op.targets[0].connect_url, None);
    }

    #[test]
    fn an_edited_server_keeps_everything_but_its_transport() {
        let mut entry = json!({"command": "npx", "args": ["-y", "x"], "env": {"K": "${K}"}, "enabled": false}).as_object().unwrap().clone();
        mcp_set_transport(&mut entry, &McpServerDraft { name: "x".into(), url: Some(" https://m.example/mcp ".into()), ..Default::default() }).unwrap();
        assert_eq!(Value::Object(entry.clone()), json!({"url": "https://m.example/mcp", "env": {"K": "${K}"}, "enabled": false}));
        mcp_set_transport(&mut entry, &McpServerDraft { name: "x".into(), command: Some("uvx".into()), args: vec!["srv".into()], ..Default::default() }).unwrap();
        assert_eq!(Value::Object(entry.clone()), json!({"command": "uvx", "args": ["srv"], "env": {"K": "${K}"}, "enabled": false}));
        assert!(mcp_set_transport(&mut entry, &McpServerDraft { name: "x".into(), ..Default::default() }).is_err());
    }

    #[test]
    fn plugin_inspection_and_outcome_parse_desktop_fields() {
        let sha = "ABCDEF0123456789ABCDEF0123456789ABCDEF01";
        assert_eq!(normalize_commit_sha(Some(sha)).as_deref(), Some("abcdef0123456789abcdef0123456789abcdef01"));
        assert_eq!(normalize_commit_sha(Some("main")), None);
        assert!(is_valid_plugin_commit_sha(sha.into()));
        assert!(!is_valid_plugin_commit_sha("short".into()));

        let insp = plugin_inspection(&json!({
            "ok": true, "agent": true, "desktop": true, "agent_name": "pkg", "desktop_name": "pkg-ui",
            "sha": sha, "warnings": ["w"], "insecure": true
        }));
        assert!(insp.ok && insp.agent && insp.desktop && insp.insecure && !insp.unavailable);
        assert_eq!(insp.sha.as_deref(), Some("abcdef0123456789abcdef0123456789abcdef01"));

        let out = plugin_install_outcome(
            &json!({
                "ok": true, "plugin_name": "pkg", "enabled": true, "sha": sha,
                "warnings": ["headsup"], "missing_env": ["API_KEY"],
                "activation": {
                    "name": "pkg", "key": "tools/pkg",
                    "live_now": {
                        "mcp_servers": [{"name": "srv", "connected": true, "tools": ["a", "b"]}],
                        "skills": [{"name": "pkg:help", "description": "help"}]
                    },
                    "deferred": {"tools": ["new_tool"]}
                }
            }),
            None,
        );
        assert_eq!(out.status, PluginInstallStatus::Installed);
        assert_eq!(out.live_mcp_servers.len(), 1);
        assert_eq!(out.live_mcp_servers[0].tools, vec!["a", "b"]);
        assert_eq!(out.live_skills, vec!["pkg:help"]);
        assert!(out.next_chat);
        assert_eq!(out.missing_env, vec!["API_KEY"]);
    }
}
