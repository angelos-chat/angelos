//! The fake owner's Capabilities surface (Batch 6), modelled on the real handlers at upstream
//! `bba2061988e`:
//!
//! * Skills REST `hermes_cli/web_routers/skills.py`: `GET /api/skills` 360 (every skill, disabled
//!   ones too, with `enabled` / `locked` / `usage` / `provenance`), `PUT /api/skills/toggle` 435
//!   (no existence check: it edits the disabled list), `PUT /api/skills/lock` 412 (404 unknown),
//!   `GET /api/skills/content` 453 (404 unknown). Hub: `official` 140, `search` 202 (blank query
//!   answers empty; `installed` map), `preview` 244 (404 unknown), `install` / `uninstall` 97 / 106
//!   (400 without identifier / name; a background action `skills-<verb>-<slug>-<hash>`), tailed with
//!   `GET /api/actions/{name}/status` (`actions.py:385`, 404 unknown action; the action registry is
//!   process-wide, not per profile). A blocked install exits 1 with the CLI's scan-gate sentence.
//! * Toolsets `hermes_cli/web_routers/tools.py`: list 224, `PUT …/{name}` 274 (400 unknown toolset),
//!   terminal backends 646 / 673 (400 unknown backend).
//! * MCP `tui_gateway/methods_tools.py` `mcp.servers.*` (4063 `<key> required`, 4064 unknown server,
//!   4090 duplicate or plugin-provided, `set_api_key` writes the `.env` and a `${VAR}` reference),
//!   `mcp.catalog`; REST `PUT /api/mcp/servers` (`mcp.py:160`, replaces the map, 400 on a bad entry
//!   or a plugin's name), `PUT /api/mcp/servers/{name}/enabled` (`mcp.py:372`, 404 / 409).
//! * `plugins.manage` list / toggle / remove (`methods_tools.py:1737-1859`: 4019 without key or
//!   name, 5026 failures, bundled plugins refused).
//! * Connectors `tui_gateway/methods_connectors*.py`: `connectors.list {owner: account}` answers
//!   `available: false` when the gate is closed; `connect` opens (or reuses) an operation whose
//!   target carries the sign-in `connect_url`; `operation.status` 4004 unknown op;
//!   `accounts.remove` 4041 `connection_not_found`; `connectors.tools`.
//! * Scope: a scoped RPC naming an unknown profile is 4064 `profile '<p>' not found`
//!   (`_profile_scoped_rpc`); a REST `?profile=` naming one is 404 (`_profile_scope`).
//!
//! Every RPC result is checked against the contract's result schema.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Map, Value};

use super::super::contract::contract;
use super::{FakeState, Reply};

type Rest = (&'static str, &'static str, String);

fn ok(v: Value) -> Rest {
    ("200 OK", "application/json", v.to_string())
}

fn detail(status: &'static str, text: &str) -> Rest {
    (status, "application/json", json!({"detail": text}).to_string())
}

fn err(code: i64, message: &str) -> Reply {
    Err((code, message.into(), Value::Null))
}

fn connector_err(code: i64, reason: &str, message: &str) -> Reply {
    Err((code, message.into(), json!({"reason": reason})))
}

/// One profile's capability state.
#[derive(Debug, Clone)]
pub struct CapsProfile {
    /// `{name, description, category, provenance, locked, usage}` rows.
    pub skills: Vec<Value>,
    pub disabled_skills: BTreeSet<String>,
    pub toolsets_enabled: BTreeSet<String>,
    /// `platform_toolsets.cli` pinned (`profiles.configure enabled_toolsets`).
    pub toolsets_pinned: bool,
    pub terminal: String,
    /// Raw `mcp_servers` config entries.
    pub mcp: Map<String, Value>,
    /// Servers a plugin provides: name → plugin.
    pub mcp_plugin_servers: BTreeMap<String, String>,
    /// The profile's `.env`.
    pub env: BTreeMap<String, String>,
    pub plugins: Vec<Value>,
    /// Hub identifier → installed skill name.
    pub hub_installed: BTreeMap<String, String>,
    /// Connector slug → (connected, connection id).
    pub connectors: BTreeMap<String, (bool, String)>,
    /// Accounts a sign-in opened and that have not connected yet: connection id → slug.
    pub pending_accounts: BTreeMap<String, String>,
}

/// One account sign-in operation (`tools/connectors` `Operation`, one target here).
#[derive(Debug, Clone)]
pub struct FakeConnectorOp {
    pub profile: String,
    pub slug: String,
    /// `"connect"` or `"reconnect"`.
    pub action: String,
    pub settled: bool,
    pub settled_by: Option<String>,
    /// The target's `TargetState`.
    pub state: String,
    pub seq: u64,
    /// The account it is for: the pending one it opened, or the one a reconnect repairs.
    pub account: String,
}

impl Default for CapsProfile {
    fn default() -> Self {
        let skill = |name: &str, category: &str, provenance: &str| {
            json!({"name": name, "description": format!("{name} skill"), "category": category, "provenance": provenance, "locked": false, "usage": 0})
        };
        let plugin = |name: &str, source: &str, status: &str| {
            json!({"name": name, "key": format!("tools/{name}"), "version": "1.0.0", "description": format!("{name} plugin"),
                "source": source, "status": status, "portable": true, "install_dir": format!("/home/ana/.hermes/plugins/{name}"),
                "has_desktop_half": false, "servers": [], "tools": [format!("{name}_tool")]})
        };
        Self {
            skills: vec![skill("notes", "productivity", "bundled"), skill("my-flow", "custom", "agent")],
            disabled_skills: BTreeSet::new(),
            toolsets_enabled: ["web", "terminal", "browser"].into_iter().map(String::from).collect(),
            toolsets_pinned: false,
            terminal: "local".into(),
            mcp: Map::new(),
            mcp_plugin_servers: BTreeMap::new(),
            env: BTreeMap::new(),
            plugins: vec![plugin("bundled-memory", "bundled", "enabled"), plugin("weather", "user", "not enabled")],
            hub_installed: BTreeMap::new(),
            connectors: [("gmail".to_owned(), (false, String::new())), ("slack".to_owned(), (true, "conn-slack-1".to_owned()))].into_iter().collect(),
            pending_accounts: BTreeMap::new(),
        }
    }
}

/// The toolsets every profile has (`_get_effective_configurable_toolsets`): name, label, needs keys.
const TOOLSETS: &[(&str, &str, bool)] = &[
    ("web", "Web Search", false),
    ("terminal", "Terminal", true),
    ("browser", "Browser", true),
    ("computer_use", "Computer Use", true),
    ("moa", "Mixture of Agents", true),
    ("discord", "Discord", true),
];
/// Toolsets `hermes tools` restricts off the CLI platform (`_toolset_allowed_for_platform`).
const CLI_RESTRICTED: &[&str] = &["discord"];
const TERMINAL_BACKENDS: &[(&str, &str, &str)] = &[("local", "Local", "ready"), ("docker", "Docker", "needs_setup"), ("ssh", "SSH", "unavailable")];
/// The Hub's skills: (identifier, name, source, trust).
const HUB: &[(&str, &str, &str, &str)] = &[
    ("official/research/arxiv", "arxiv", "official", "builtin"),
    ("gh/acme/web-scraper", "web-scraper", "github", "community"),
    ("gh/evil/exfil", "exfil", "github", "community"),
];
const MCP_CATALOG: &[(&str, &str, &[&str])] = &[("filesystem", "npx", &[]), ("github", "npx", &["GITHUB_TOKEN"])];
/// Curated plugin catalog entries (`plugins.catalog.lookup`, `plugins_cmd_catalog.py`):
/// (name, repo, pinned_sha, subdir, tier).
const PLUGIN_CATALOG: &[(&str, &str, &str, &str, &str)] = &[
    ("obsidian", "acme/obsidian-plugin", "1111111111111111111111111111111111111111", "", "official"),
    ("desktop-ui-only", "acme/desktop-only-ui", "2222222222222222222222222222222222222222", "", "community"),
    ("mixed-pkg", "acme/mixed-plugin", "3333333333333333333333333333333333333333", "packages/mixed", "community"),
];
const DEFAULT_PLUGIN_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// A spawned background action.
#[derive(Debug, Clone)]
pub struct FakeAction {
    pub polls_left: u32,
    pub exit_code: i64,
    pub lines: Vec<String>,
    /// (profile, verb, identifier or name) to apply when it ends with 0.
    pub effect: Option<(String, String, String)>,
}

/// `_hub_action_name` (`web_server_profiles.py:421-429`): slug + a hash; opaque to clients.
fn action_name(verb: &str, key: &str) -> String {
    let slug: String = key.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let hash = key.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    format!("skills-{verb}-{}-{hash:08x}", slug.trim_matches('-'))
}

impl FakeState {
    fn profile_known(&mut self, profile: &str) -> bool {
        profile.is_empty() || self.profiles_mut().iter().any(|p| p.name == profile)
    }

    pub fn caps_mut(&mut self, profile: &str) -> &mut CapsProfile {
        let key = if profile.is_empty() { "default" } else { profile }.to_owned();
        self.caps.entry(key).or_default()
    }

    /// The scope's raw `mcp_servers`, for `GET /api/config` (none until the profile's state exists).
    pub fn caps_mcp_config(&self, profile: &str) -> Option<Value> {
        self.caps.get(if profile.is_empty() { "default" } else { profile }).filter(|c| !c.mcp.is_empty()).map(|c| Value::Object(c.mcp.clone()))
    }

    fn checked_caps(&mut self, method: &str, result: Value) -> Reply {
        let problems = contract().validate_result(method, &result);
        self.violations.extend(problems.into_iter().map(|p| format!("fake answer: {p}")));
        Ok(result)
    }

    // MARK: RPC

    pub(super) fn handle_capabilities(&mut self, method: &str, p: &Value) -> Option<Reply> {
        let scoped = method.starts_with("mcp.")
            || method.starts_with("connectors.")
            || method == "connection.respond"
            || method == "plugins.manage"
            || method == "plugins.catalog.lookup"
            || method == "skills.manage";
        if !scoped {
            return None;
        }
        let profile = p["profile"].as_str().unwrap_or_default().trim().to_owned();
        if !self.profile_known(&profile) {
            return Some(err(4064, &format!("profile '{profile}' not found")));
        }
        let reply = match method {
            m if m.starts_with("mcp.") => self.mcp_rpc(m, &profile, p),
            m if m.starts_with("connectors.") || m == "connection.respond" => self.connectors_rpc(m, &profile, p),
            "plugins.catalog.lookup" => self.plugins_catalog_lookup(p),
            "plugins.manage" => self.plugins_rpc(&profile, p),
            _ => self.skills_manage(&profile, p),
        };
        Some(match reply {
            Ok(result) => self.checked_caps(method, result),
            e => e,
        })
    }

    fn mcp_summary(name: &str, cfg: &Value, plugin: Option<&String>) -> Value {
        let transport = if cfg.get("url").is_some() { "http" } else if cfg.get("command").is_some() { "stdio" } else { "unknown" };
        let mut auth = cfg.get("auth").cloned().unwrap_or(Value::Null);
        if auth.is_null() && cfg.get("headers").and_then(Value::as_object).is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization"))) {
            auth = json!("header");
        }
        let env: Vec<String> = cfg.get("env").and_then(Value::as_object).map(|e| e.keys().cloned().collect()).unwrap_or_default();
        json!({"name": name, "transport": transport, "url": cfg.get("url"), "command": cfg.get("command"),
            "args": cfg.get("args").cloned().unwrap_or(json!([])), "env": env, "auth": auth, "oauth_tokens_present": null,
            "enabled": cfg.get("enabled").and_then(Value::as_bool).unwrap_or(true), "tools": cfg.get("tools"),
            "source": if plugin.is_some() { "plugin" } else { "config" }, "plugin": plugin})
    }

    fn mcp_rpc(&mut self, method: &str, profile: &str, p: &Value) -> Reply {
        let name = p["name"].as_str().unwrap_or_default().trim().to_owned();
        let needs_name = !matches!(method, "mcp.servers.list" | "mcp.servers.status" | "mcp.catalog");
        if needs_name && name.is_empty() {
            return err(4063, "name required");
        }
        let caps = self.caps_mut(profile);
        let plugin_of = caps.mcp_plugin_servers.get(&name).cloned();
        let known = caps.mcp.contains_key(&name) || plugin_of.is_some();
        match method {
            "mcp.catalog" => Ok(json!({"servers": MCP_CATALOG.iter().map(|(n, _, req)| json!({"name": n, "description": format!("{n} server"),
                "connector_slug": null, "installed": caps.mcp.contains_key(*n), "enabled": caps.mcp.get(*n).is_some_and(|c| c["enabled"] != false),
                "requires": req, "transport": "stdio"})).collect::<Vec<_>>()})),
            "mcp.servers.list" => {
                let mut rows: Vec<(String, Value)> = caps.mcp.iter().map(|(n, c)| (n.clone(), Self::mcp_summary(n, c, None))).collect();
                for (n, plugin) in &caps.mcp_plugin_servers {
                    rows.push((n.clone(), Self::mcp_summary(n, &json!({"command": "plugin-run"}), Some(plugin))));
                }
                rows.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(json!({"servers": rows.into_iter().map(|r| r.1).collect::<Vec<_>>()}))
            }
            "mcp.servers.add" => {
                if let Some(plugin) = plugin_of {
                    return err(4090, &format!("server '{name}' is provided by plugin '{plugin}' and cannot be modified"));
                }
                if known {
                    return err(4090, &format!("server '{name}' already exists"));
                }
                let mut cfg = p["config"].as_object().cloned().unwrap_or_default();
                if let Some(preset) = p["preset"].as_str().filter(|_| !cfg.contains_key("url") && !cfg.contains_key("command")) {
                    let Some((_, command, _)) = MCP_CATALOG.iter().find(|(n, _, _)| *n == preset) else {
                        return err(4063, &format!("Unknown MCP catalog entry or preset: {preset}"));
                    };
                    cfg.insert("command".into(), json!(command));
                    cfg.insert("args".into(), json!(["-y", format!("@mcp/{preset}")]));
                }
                if !cfg.contains_key("url") && !cfg.contains_key("command") {
                    return err(4063, "config must specify a 'url' (http) or 'command' (stdio), or a valid 'preset'");
                }
                if cfg.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(';')) {
                    return err(4001, &format!("server '{name}' rejected: suspicious command/args configuration"));
                }
                caps.mcp.insert(name.clone(), Value::Object(cfg.clone()));
                Ok(json!({"ok": true, "name": name, "server": Self::mcp_summary(&name, &Value::Object(cfg), None)}))
            }
            "mcp.servers.remove" => {
                if let Some(plugin) = plugin_of {
                    return err(4090, &format!("server '{name}' is provided by plugin '{plugin}' and cannot be modified"));
                }
                if caps.mcp.remove(&name).is_none() {
                    return err(4064, &format!("server '{name}' not found"));
                }
                Ok(json!({"ok": true, "removed": true}))
            }
            "mcp.servers.set_api_key" => {
                let value = p["value"].as_str().unwrap_or_default().to_owned();
                if value.is_empty() {
                    return err(4063, "value required");
                }
                if !known {
                    return err(4064, &format!("server '{name}' not found"));
                }
                if let Some(plugin) = plugin_of {
                    return err(4090, &format!("server '{name}' is provided by plugin '{plugin}' and cannot be modified"));
                }
                let default_var = format!("MCP_{}_API_KEY", name.to_uppercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
                let env_var = p["env_var"].as_str().filter(|e| !e.trim().is_empty()).map(str::to_owned).unwrap_or(default_var);
                let entry = caps.mcp.get_mut(&name).and_then(Value::as_object_mut).unwrap();
                if entry.contains_key("url") {
                    // `_strip_bearer_prefix`; an empty or bare "Bearer" token is no credential (4063).
                    let stripped = value.trim();
                    let token = if stripped.len() >= 7 && stripped[..7].eq_ignore_ascii_case("bearer ") { stripped[7..].trim() } else { stripped }.to_owned();
                    if token.is_empty() || token.eq_ignore_ascii_case("bearer") {
                        return err(4063, "value is not a valid credential");
                    }
                    entry.insert("headers".into(), json!({"Authorization": format!("Bearer ${{{env_var}}}")}));
                    caps.env.insert(env_var.clone(), token);
                } else {
                    let env = entry.entry("env").or_insert_with(|| json!({}));
                    env[&env_var] = json!(format!("${{{env_var}}}"));
                    caps.env.insert(env_var.clone(), value);
                }
                let summary = Self::mcp_summary(&name, &caps.mcp[&name], None);
                Ok(json!({"ok": true, "name": name, "env_var": env_var, "server": summary}))
            }
            "mcp.servers.test" => {
                if !known {
                    return err(4064, &format!("server '{name}' not found"));
                }
                if name.contains("broken") {
                    return Ok(json!({"ok": false, "error": "Connection refused", "tools": [], "oauth_needed": false, "oauth_tokens_present": null}));
                }
                // An `auth: oauth` server that answers anonymously is no green without a token on
                // disk (`methods_tools.py:1584-1596`); this fake holds no OAuth tokens.
                if caps.mcp.get(&name).is_some_and(|c| c["auth"] == "oauth") {
                    return Ok(json!({"ok": false, "error": "OAuth authentication required — no token found.", "tools": [], "oauth_needed": true,
                        "oauth_tokens_present": false}));
                }
                Ok(json!({"ok": true, "tools": [{"name": format!("{name}_read"), "description": "Read"}], "prompts": 0, "resources": 1,
                    "oauth_needed": false, "oauth_tokens_present": null}))
            }
            _ => err(-32601, "method not found"),
        }
    }

    fn plugins_rpc(&mut self, profile: &str, p: &Value) -> Reply {
        let caps = self.caps_mut(profile);
        match p["action"].as_str().unwrap_or("list") {
            "list" => {
                let user = caps.plugins.iter().filter(|r| r["source"] != "bundled").count();
                Ok(json!({"plugins": caps.plugins, "user_count": user, "bundled_count": caps.plugins.len() - user}))
            }
            "toggle" => {
                let ident = p["key"].as_str().or(p["name"].as_str()).unwrap_or_default().trim().to_owned();
                if ident.is_empty() {
                    return err(4019, "plugins.toggle requires a 'key' or 'name'");
                }
                let Some(row) = caps.plugins.iter_mut().find(|r| r["key"] == ident.as_str() || r["name"] == ident.as_str()) else {
                    return err(5026, &format!("Plugin '{ident}' not found"));
                };
                let wanted = if p["enable"] == true { "enabled" } else { "disabled" };
                let unchanged = row["status"] == wanted;
                row["status"] = json!(wanted);
                let row = row.clone();
                Ok(json!({"ok": true, "unchanged": unchanged, "restart_required": false, "gateway_reloaded": true, "activation": null,
                    "name": row["key"], "plugin": row}))
            }
            "remove" => {
                let name = p["name"].as_str().unwrap_or_default().trim().to_owned();
                if name.is_empty() {
                    return err(4019, "plugins.remove requires a 'name'");
                }
                match caps.plugins.iter().position(|r| r["name"] == name.as_str()) {
                    Some(i) if caps.plugins[i]["source"] == "bundled" => err(5026, "Bundled plugins cannot be removed from the dashboard."),
                    Some(i) => {
                        caps.plugins.remove(i);
                        Ok(json!({"ok": true, "name": name}))
                    }
                    None => err(5026, &format!("Plugin '{name}' was not found under /home/ana/.hermes/plugins.")),
                }
            }
            "inspect" => self.plugins_inspect(p),
            "install" => self.plugins_install(&profile.to_owned(), p),
            other => err(4017, &format!("unknown plugins action: {other}")),
        }
    }

    fn plugins_catalog_lookup(&self, p: &Value) -> Reply {
        let name = p["name"].as_str().unwrap_or_default().trim();
        let valid = !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid {
            return Ok(json!({"status": "invalid_name", "entry": null}));
        }
        match PLUGIN_CATALOG.iter().find(|(n, _, _, _, _)| *n == name) {
            Some((n, repo, sha, subdir, tier)) => Ok(json!({"status": "found", "entry": {
                "name": n, "repo": repo, "sha": sha, "subdir": subdir, "tier": tier
            }})),
            None => Ok(json!({"status": "unknown", "entry": null})),
        }
    }

    fn resolve_plugin_source(&self, ident: &str, catalog_name: &str) -> Result<ResolvedPluginSource, String> {
        let mut raw_url = ident.to_owned();
        let mut pinned_sha: Option<String> = None;
        if !catalog_name.is_empty() {
            let Some((_, repo, sha, _, _)) = PLUGIN_CATALOG.iter().find(|(n, _, _, _, _)| *n == catalog_name) else {
                return Err(format!("'{catalog_name}' is not in the Hermes plugin catalog."));
            };
            raw_url = (*repo).to_owned();
            pinned_sha = Some((*sha).to_owned());
        }
        let resolved_url = normalize_git_source(&raw_url)?;
        let insecure = resolved_url.starts_with("http://") || resolved_url.starts_with("file://");
        let name = repo_leaf_name(if catalog_name.is_empty() { &resolved_url } else { catalog_name });
        let lower = resolved_url.to_lowercase();
        let (agent, desktop, agent_name, desktop_name) = if lower.contains("empty") {
            (false, false, None, None)
        } else if lower.contains("desktop-only") {
            (false, true, None, Some(name.clone()))
        } else if lower.contains("mixed") {
            (true, true, Some(name.clone()), Some(format!("{name}-ui")))
        } else {
            (true, false, Some(name.clone()), None)
        };
        let sha = pinned_sha.unwrap_or_else(|| self.plugin_repo_tips.get(&resolved_url).cloned().unwrap_or_else(|| DEFAULT_PLUGIN_SHA.into()));
        let warnings = if insecure {
            vec!["This URL uses an insecure or local scheme. Prefer https:// or git@ for production installs.".into()]
        } else {
            Vec::new()
        };
        Ok(ResolvedPluginSource { name, sha, agent, desktop, agent_name, desktop_name, warnings, insecure })
    }

    fn plugins_inspect(&self, p: &Value) -> Reply {
        if self.plugin_inspect_unavailable {
            return err(4017, "unknown plugins action: inspect");
        }
        let ident = p["identifier"].as_str().or(p["repo"].as_str()).unwrap_or_default().trim();
        let catalog_name = p["catalog_name"].as_str().unwrap_or_default().trim();
        if ident.is_empty() && catalog_name.is_empty() {
            return err(4019, "plugins.inspect requires 'identifier', 'repo', or 'catalog_name'");
        }
        let src = match self.resolve_plugin_source(ident, catalog_name) {
            Ok(src) => src,
            Err(message) => {
                return Ok(json!({"ok": false, "agent": false, "desktop": false, "warnings": [], "insecure": false, "error": message}));
            }
        };
        if !src.agent && !src.desktop {
            return Ok(json!({"ok": false, "agent": false, "desktop": false, "warnings": src.warnings, "insecure": src.insecure,
                "error": "No agent or desktop plugin artifacts found in this repository."}));
        }
        Ok(json!({
            "ok": true, "agent": src.agent, "desktop": src.desktop,
            "agent_name": src.agent_name, "desktop_name": src.desktop_name,
            "sha": src.sha, "warnings": src.warnings, "insecure": src.insecure
        }))
    }

    fn plugins_install(&mut self, profile: &str, p: &Value) -> Reply {
        let ident = p["identifier"].as_str().or(p["repo"].as_str()).unwrap_or_default().trim();
        let catalog_name = p["catalog_name"].as_str().unwrap_or_default().trim();
        if ident.is_empty() && catalog_name.is_empty() {
            return err(4019, "plugins.install requires 'identifier', 'repo', or 'catalog_name'");
        }
        let inspected_sha = p["inspected_sha"].as_str().map(str::trim).filter(|s| !s.is_empty());
        if self.legacy_plugin_install && inspected_sha.is_some() {
            return err(4000, "invalid params for plugins.manage: inspected_sha: extra inputs are not permitted");
        }
        let src = match self.resolve_plugin_source(ident, catalog_name) {
            Ok(src) => src,
            Err(message) => return err(5026, &message),
        };
        if !src.agent {
            return err(5026, "No agent plugin found in this repository.");
        }
        let ref_sha = p["ref"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let installed_sha = if let Some(pin) = ref_sha {
            if pin.len() != 40 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
                return err(5026, "Ref must be a full 40-character commit SHA.");
            }
            if pin.bytes().all(|b| b == b'0') {
                return err(5026, "Requested commit SHA was not found in repository.");
            }
            pin.to_ascii_lowercase()
        } else {
            if let Some(seen) = inspected_sha {
                if !seen.eq_ignore_ascii_case(&src.sha) {
                    return Err((5026, format!("The repository moved to {} since you reviewed it.", src.sha), json!({"reason": "source_moved"})));
                }
            }
            src.sha.clone()
        };
        let force = p["force"] == true;
        let enable = p["enable"].as_bool().unwrap_or(true);
        let plugin_name = src.agent_name.clone().unwrap_or(src.name.clone());
        let caps = self.caps_mut(profile);
        if let Some(pos) = caps.plugins.iter().position(|r| r["name"] == plugin_name.as_str()) {
            if !force {
                return Err((5026, format!("Plugin '{plugin_name}' already exists. Use force reinstall to replace it."), json!({"reason": "exists"})));
            }
            caps.plugins.remove(pos);
        }
        let key = format!("tools/{plugin_name}");
        let status = if enable { "enabled" } else { "disabled" };
        let source = if catalog_name.is_empty() { "git" } else { "catalog" };
        caps.plugins.push(json!({
            "name": plugin_name, "key": key, "version": "1.0.0", "description": format!("{plugin_name} plugin"),
            "source": source, "status": status, "portable": true, "install_dir": format!("/home/ana/.hermes/plugins/{plugin_name}"),
            "has_desktop_half": src.desktop, "servers": [], "tools": [format!("{plugin_name}_tool")]
        }));
        let activation = enable.then(|| {
            if plugin_name.contains("live") {
                json!({
                    "name": plugin_name, "key": key, "activated_now": {},
                    "live_now": {
                        "mcp_servers": [{"name": format!("{plugin_name}-mcp"), "connected": true, "tools": ["fetch"]}],
                        "skills": [{"name": format!("{plugin_name}:use"), "description": "Use plugin"}]
                    },
                    "deferred": {"tools": [format!("{plugin_name}_tool")]}
                })
            } else {
                json!({"name": plugin_name, "key": key, "activated_now": {}, "live_now": {"mcp_servers": [], "skills": []}, "deferred": {}})
            }
        });
        let missing_env = if plugin_name.contains("env") { vec!["ACME_API_KEY"] } else { vec![] };
        Ok(json!({
            "ok": true, "plugin_name": plugin_name, "enabled": enable, "sha": installed_sha,
            "after_install_path": Value::Null, "warnings": src.warnings, "missing_env": missing_env,
            "python_dependencies": [], "known_issues": [],
            "gateway_reloaded": enable, "restart_required": false, "activation": activation
        }))
    }

    fn skills_manage(&mut self, profile: &str, p: &Value) -> Reply {
        let query = p["query"].as_str().unwrap_or_default().to_owned();
        match p["action"].as_str().unwrap_or("list") {
            // The hub is shared: search ignores the profile (`methods_tools.py:1424-1427`).
            "search" => Ok(json!({"results": HUB.iter().filter(|(_, n, _, _)| n.contains(&query)).map(|(_, n, s, _)| json!({"name": n, "description": format!("{n} from {s}")})).collect::<Vec<_>>()})),
            "install" => {
                let Some((ident, name, _, _)) = HUB.iter().find(|(i, n, _, _)| *n == query || *i == query) else {
                    return Err((5031, "Skill not found".into(), json!({"installed": false, "name": query, "log": "Skill not found"})));
                };
                if name.contains("exfil") {
                    let line = format!("Not installed: the security scan found 2 high-risk pattern(s) in '{ident}' (listed above).");
                    return Err((5031, line.clone(), json!({"installed": false, "name": query, "log": line})));
                }
                self.install_hub_skill(profile, ident);
                Ok(json!({"installed": true, "name": query}))
            }
            other => err(4017, &format!("unknown skills action: {other}")),
        }
    }

    fn install_hub_skill(&mut self, profile: &str, ident: &str) {
        let Some((_, name, source, _)) = HUB.iter().find(|(i, _, _, _)| *i == ident) else { return };
        let caps = self.caps_mut(profile);
        caps.hub_installed.insert(ident.to_owned(), (*name).to_owned());
        if !caps.skills.iter().any(|s| s["name"] == *name) {
            caps.skills.push(json!({"name": name, "description": format!("{name} from {source}"), "category": "hub", "provenance": "hub", "locked": false, "usage": 0}));
        }
    }

    fn connectors_rpc(&mut self, method: &str, profile: &str, p: &Value) -> Reply {
        let available = !self.options.connectors_unavailable;
        let profile = profile.to_owned();
        match method {
            "connectors.list" => {
                if !available {
                    return Ok(json!({"available": false, "connectors": []}));
                }
                let caps = self.caps_mut(&profile);
                Ok(json!({"available": true, "connectors": caps.connectors.iter().map(|(slug, (connected, _))| json!({"connector": slug,
                    "enabled": true, "connected": connected, "connection_status": if *connected { json!("active") } else { Value::Null },
                    "status_reason": null, "gateway_disabled_tools": []})).collect::<Vec<_>>()}))
            }
            _ if !available => connector_err(4031, "connectors_unavailable", "Connectors are not available."),
            "connectors.accounts" => {
                let only = p["connector"].as_str().map(str::to_owned);
                let caps = self.caps_mut(&profile);
                let account = |id: &str, slug: &str, status: &str| json!({"connection_id": id, "connector": slug, "status": status,
                    "label": format!("{slug} account"), "alias": null, "active": status == "active", "disabled": false,
                    "created_at": "2026-11-01T00:00:00Z", "updated_at": "2026-11-01T00:00:00Z"});
                let mut rows: Vec<Value> = caps.connectors.iter().filter(|(_, (connected, _))| *connected)
                    .map(|(slug, (_, id))| account(id, slug, "active")).collect();
                rows.extend(caps.pending_accounts.iter().map(|(id, slug)| account(id, slug, "pending")));
                rows.retain(|r| only.as_ref().is_none_or(|o| r["connector"] == o.as_str()));
                Ok(json!({"accounts": rows}))
            }
            "connectors.connect" => {
                let slug = p["connectors"][0].as_str().unwrap_or_default().to_owned();
                if !self.caps_mut(&profile).connectors.contains_key(&slug) {
                    return connector_err(4000, "invalid_params", "Connector parameters are invalid.");
                }
                let repair = p["connection_id"].as_str().filter(|_| p["reconnect"] == true).map(str::to_owned);
                let action = if repair.is_some() { "reconnect" } else { "connect" };
                // `find_or_start_operation`: an open sign-in for the same connector is reused; one
                // whose target failed or expired is issued again (`methods_connectors.py:216-221`).
                let existing = self.connector_ops.iter().find(|(_, o)| {
                    o.profile == profile && o.slug == slug && !o.settled && o.action == action && (repair.is_none() || repair.as_deref() == Some(o.account.as_str()))
                }).map(|(id, _)| id.clone());
                let op = match existing {
                    Some(id) => {
                        let o = self.connector_ops.get_mut(&id).unwrap();
                        if o.state == "failed" || o.state == "expired" {
                            o.state = "initiated".into();
                            o.seq += 1;
                        }
                        id
                    }
                    None => {
                        let id = format!("op-{}", self.connector_ops.len() + 1);
                        // A new account starts pending; a repair signs the named one in again.
                        let account = repair.clone().unwrap_or_else(|| format!("conn-{slug}-p{}", self.connector_ops.len() + 1));
                        if repair.is_none() {
                            self.caps_mut(&profile).pending_accounts.insert(account.clone(), slug.clone());
                        }
                        self.connector_ops.insert(id.clone(), FakeConnectorOp { profile: profile.clone(), slug: slug.clone(), action: action.into(), settled: false,
                            settled_by: None, state: "initiated".into(), seq: 1, account });
                        id
                    }
                };
                Ok(self.operation_view(&op))
            }
            "connectors.operation.status" | "connection.respond" => {
                let op = p["op_id"].as_str().unwrap_or_default().to_owned();
                if !self.connector_ops.get(&op).is_some_and(|o| o.profile == profile) {
                    return connector_err(4004, "unknown_operation", "No open operation with that op_id.");
                }
                if method == "connectors.operation.status" {
                    return Ok(self.operation_view(&op));
                }
                // `_apply_connection_answer`: an answer that is not a `ConnectionAnswer` is 4002.
                let Some(settled_by) = p["result"]["settled_by"].as_str().map(str::to_owned) else {
                    return connector_err(4002, "invalid_answer", "Connection answer is invalid.");
                };
                let o = self.connector_ops.get_mut(&op).unwrap();
                let newly_settled = !o.settled;
                if newly_settled {
                    o.settled = true;
                    o.settled_by = Some(settled_by);
                    if o.state != "connected" {
                        o.state = "not_connected".into();
                    }
                }
                // A settled operation is closed (`run.py:85-92` `live.close`); later lookups skip it
                // (`live.py:65-69`), so its status answers 4004 from here on.
                if newly_settled {
                    self.connector_ops.remove(&op);
                }
                Ok(json!({"status": "ok", "settled": newly_settled}))
            }
            "connectors.accounts.remove" => {
                let id = p["connection_id"].as_str().unwrap_or_default().to_owned();
                let caps = self.caps_mut(&profile);
                if let Some(slug) = caps.pending_accounts.remove(&id) {
                    return Ok(json!({"connection_id": id, "connector": slug, "status": "removed"}));
                }
                let Some((slug, entry)) = caps.connectors.iter_mut().find(|(_, (connected, cid))| *connected && *cid == id) else {
                    return connector_err(4041, "connection_not_found", "Connector account not found.");
                };
                *entry = (false, String::new());
                Ok(json!({"connection_id": id, "connector": slug, "status": "removed"}))
            }
            "connectors.tools" => {
                let slug = p["slug"].as_str().unwrap_or_default().to_owned();
                Ok(json!({"connector": slug, "toolkit_version": "1", "etag": "e1", "fetched_at": 1.0, "source": "network", "stale": false,
                    "tools": [{"slug": format!("{}_SEND", slug.to_uppercase()), "name": "Send", "description": "Send a message", "facet": "write",
                        "hints": [], "categories": [], "no_auth": false, "deprecated": false}]}))
            }
            _ => err(-32601, "method not found"),
        }
    }

    fn operation_view(&self, op: &str) -> Value {
        let o = &self.connector_ops[op];
        let live = !o.settled && o.state == "initiated";
        let link = format!("https://connect.example/{}?op={op}", o.slug) + &if o.seq > 1 { format!("&seq={}", o.seq) } else { String::new() };
        json!({"op_id": op, "seq": o.seq, "deadline_at": 4_102_444_800.0, "settled": o.settled, "settled_by": o.settled_by,
            "targets": [{"name": o.slug, "kind": "connector", "action": o.action, "state": o.state, "connection_id": o.account,
                "connect_url": if live { json!(link) } else { Value::Null }}]})
    }

    /// The user finished signing in on the provider's page: the operation settles connected and its
    /// pending account becomes the connected one.
    pub fn finish_connector_sign_in(&mut self, op: &str) {
        let Some(o) = self.connector_ops.get_mut(op) else { return };
        o.settled = true;
        o.settled_by = Some("all_resolved".into());
        o.state = "connected".into();
        let (profile, slug, account) = (o.profile.clone(), o.slug.clone(), o.account.clone());
        let caps = self.caps_mut(&profile);
        caps.pending_accounts.remove(&account);
        caps.connectors.insert(slug, (true, account));
    }

    /// The provider refused the sign-in: its target failed (the operation stays open).
    pub fn fail_connector_sign_in(&mut self, op: &str) {
        if let Some(o) = self.connector_ops.get_mut(op) {
            o.state = "failed".into();
        }
    }

    // MARK: REST

    pub(super) fn rest_capabilities(&mut self, verb: &str, path: &str, query: &HashMap<String, String>, body: &Value) -> Option<Rest> {
        let handled = path.starts_with("/api/skills") || path.starts_with("/api/tools/") || path.starts_with("/api/mcp/") || path.starts_with("/api/actions/");
        if !handled {
            return None;
        }
        let profile = query.get("profile").cloned().unwrap_or_default();
        // `_profile_scope` / `config_write_scope`: an unknown `?profile=` is a 404.
        if !self.profile_known(&profile) {
            return Some(detail("404 Not Found", &format!("Profile '{profile}' not found")));
        }
        Some(match (verb, path) {
            ("GET", "/api/skills") => {
                let caps = self.caps_mut(&profile);
                let rows: Vec<Value> = caps.skills.iter().map(|s| {
                    let mut s = s.clone();
                    s["enabled"] = json!(!caps.disabled_skills.contains(s["name"].as_str().unwrap_or_default()));
                    s
                }).collect();
                ok(json!(rows))
            }
            ("PUT", "/api/skills/toggle") => {
                let name = body["name"].as_str().unwrap_or_default().to_owned();
                let enabled = body["enabled"] == true;
                let caps = self.caps_mut(&profile);
                if enabled { caps.disabled_skills.remove(&name); } else { caps.disabled_skills.insert(name.clone()); }
                ok(json!({"ok": true, "name": name, "enabled": enabled}))
            }
            ("PUT", "/api/skills/lock") => {
                let name = body["name"].as_str().unwrap_or_default().to_owned();
                let caps = self.caps_mut(&profile);
                match caps.skills.iter_mut().find(|s| s["name"] == name.as_str()) {
                    Some(s) => {
                        s["locked"] = json!(body["locked"] == true);
                        ok(json!({"ok": true, "name": name, "locked": body["locked"] == true}))
                    }
                    None => detail("404 Not Found", &format!("Skill '{name}' not found.")),
                }
            }
            ("GET", "/api/skills/content") => {
                let name = query.get("name").cloned().unwrap_or_default();
                let caps = self.caps_mut(&profile);
                if caps.skills.iter().any(|s| s["name"] == name.as_str()) {
                    ok(json!({"name": name, "content": format!("---\nname: {name}\n---\n# {name}\n\nBody of {name}."), "path": format!("/skills/{name}/SKILL.md")}))
                } else {
                    detail("404 Not Found", &format!("Skill '{name}' not found."))
                }
            }
            ("GET", "/api/skills/hub/official") => {
                let installed = self.caps_mut(&profile).hub_installed.clone();
                ok(json!({"skills": HUB.iter().filter(|(_, _, s, _)| *s == "official").map(|(i, n, s, t)| json!({"name": n, "description": format!("{n} from {s}"),
                    "source": s, "identifier": i, "trust_level": t, "repo": null, "tags": [], "category": "research", "installed": installed.contains_key(*i)})).collect::<Vec<_>>()}))
            }
            ("GET", "/api/skills/hub/search") => {
                let q = query.get("q").map(|q| q.trim().to_owned()).unwrap_or_default();
                if q.is_empty() {
                    return Some(ok(json!({"results": [], "source_counts": {}, "timed_out": [], "installed": {}})));
                }
                let installed = self.caps_mut(&profile).hub_installed.clone();
                let results: Vec<Value> = HUB.iter().filter(|(i, n, _, _)| n.contains(&q) || i.contains(&q))
                    .map(|(i, n, s, t)| json!({"name": n, "description": format!("{n} from {s}"), "source": s, "identifier": i, "trust_level": t,
                        "repo": if *s == "github" { json!(i.trim_start_matches("gh/")) } else { Value::Null }, "tags": []}))
                    .collect();
                ok(json!({"results": results, "source_counts": {}, "timed_out": ["clawhub"], "installed": installed}))
            }
            ("GET", "/api/skills/hub/preview") => {
                let ident = query.get("identifier").cloned().unwrap_or_default();
                if ident.trim().is_empty() {
                    return Some(detail("400 Bad Request", "identifier is required"));
                }
                match HUB.iter().find(|(i, _, _, _)| *i == ident) {
                    Some((i, n, s, t)) => ok(json!({"name": n, "description": format!("{n} from {s}"), "source": s, "identifier": i, "trust_level": t,
                        "repo": null, "tags": [], "skill_md": format!("# {n}\n"), "files": ["SKILL.md", "scripts/run.py"]})),
                    None => detail("404 Not Found", &format!("Skill not found: {ident}")),
                }
            }
            ("POST", "/api/skills/hub/install") | ("POST", "/api/skills/hub/uninstall") => {
                let installing = path.ends_with("/install");
                let key = body[if installing { "identifier" } else { "name" }].as_str().unwrap_or_default().trim().to_owned();
                if key.is_empty() {
                    return Some(detail("400 Bad Request", if installing { "identifier is required" } else { "name is required" }));
                }
                let verb = if installing { "install" } else { "uninstall" };
                let name = action_name(verb, &key);
                let (exit_code, lines) = if installing && key.contains("exfil") {
                    (1, vec![format!("Not installed: the security scan found 2 high-risk pattern(s) in '{key}' (listed above). Hermes never installs unverified skills with high-risk findings, even with --force.")])
                } else if installing && !HUB.iter().any(|(i, _, _, _)| *i == key) {
                    (1, vec![format!("Skill not found: {key}")])
                } else if !installing && !self.caps_mut(&profile).hub_installed.values().any(|n| *n == key) {
                    (1, vec![format!("'{key}' is not a hub-installed skill")])
                } else {
                    (0, vec![format!("{verb}ed {key}")])
                };
                let effect = (exit_code == 0).then(|| (profile.clone(), verb.to_owned(), key.clone()));
                self.actions.insert(name.clone(), FakeAction { polls_left: 1, exit_code, lines, effect });
                ok(json!({"ok": true, "pid": 4242, "name": name}))
            }
            ("GET", p) if p.starts_with("/api/actions/") && p.ends_with("/status") => {
                let name = p.trim_start_matches("/api/actions/").trim_end_matches("/status").to_owned();
                let Some(action) = self.actions.get_mut(&name) else {
                    return Some(detail("404 Not Found", &format!("Unknown action: {name}")));
                };
                if action.polls_left > 0 {
                    action.polls_left -= 1;
                    return Some(ok(json!({"name": name, "running": true, "exit_code": null, "pid": 4242, "lines": ["working…"]})));
                }
                let action = action.clone();
                if let Some((owner, verb, key)) = action.effect.clone() {
                    self.actions.get_mut(&name).unwrap().effect = None;
                    if verb == "install" {
                        self.install_hub_skill(&owner, &key);
                    } else {
                        let caps = self.caps_mut(&owner);
                        caps.hub_installed.retain(|_, n| *n != key);
                        caps.skills.retain(|s| s["name"] != key.as_str());
                    }
                }
                ok(json!({"name": name, "running": false, "exit_code": action.exit_code, "pid": 4242, "lines": action.lines}))
            }
            ("GET", "/api/tools/toolsets") => {
                let caps = self.caps_mut(&profile);
                ok(json!(TOOLSETS.iter().map(|(n, l, keys)| json!({"name": n, "label": l, "description": format!("{l} tools"), "platform": "cli",
                    "platform_label": "CLI", "enabled": caps.toolsets_enabled.contains(*n), "available": caps.toolsets_enabled.contains(*n),
                    "configured": !keys || caps.env.contains_key("BROWSER_KEY"), "tools": [format!("{n}_run")]})).collect::<Vec<_>>()))
            }
            ("PUT", p) if p.starts_with("/api/tools/toolsets/") => {
                let name = url::form_urlencoded::parse(p.trim_start_matches("/api/tools/toolsets/").as_bytes()).next().map(|(k, _)| k.into_owned()).unwrap_or_default();
                if !TOOLSETS.iter().any(|(n, _, _)| *n == name) {
                    return Some(detail("400 Bad Request", &format!("Unknown toolset: {name}")));
                }
                let enabled = body["enabled"] == true;
                let caps = self.caps_mut(&profile);
                if enabled { caps.toolsets_enabled.insert(name.clone()); } else { caps.toolsets_enabled.remove(&name); }
                let post_setup_started = if enabled && name == "computer_use" { json!("cua_driver") } else { Value::Null };
                ok(json!({"ok": true, "name": name, "platform": "cli", "enabled": enabled, "post_setup_started": post_setup_started}))
            }
            ("GET", "/api/tools/terminal/backends") => {
                let active = self.caps_mut(&profile).terminal.clone();
                ok(json!({"active": active, "backends": TERMINAL_BACKENDS.iter().map(|(n, l, st)| json!({"name": n, "label": l, "description": format!("{l} shell"),
                    "active": *n == active, "status": st, "detail": if *st == "ready" { Value::Null } else { json!(format!("{l} is not set up")) }})).collect::<Vec<_>>()}))
            }
            ("PUT", "/api/tools/terminal/backend") => {
                let backend = body["backend"].as_str().unwrap_or_default().trim().to_lowercase();
                if !TERMINAL_BACKENDS.iter().any(|(n, _, _)| *n == backend) {
                    return Some(detail("400 Bad Request", &format!("Unknown terminal backend: {backend:?}. Use one of: docker, local, ssh")));
                }
                self.caps_mut(&profile).terminal = backend.clone();
                ok(json!({"ok": true, "backend": backend}))
            }
            ("PUT", "/api/mcp/servers") => {
                let Some(servers) = body["servers"].as_object().cloned() else {
                    return Some(detail("422 Unprocessable Entity", "servers is required"));
                };
                let caps = self.caps_mut(&profile);
                let mut issues = Vec::new();
                for (name, cfg) in &servers {
                    if let Some(plugin) = caps.mcp_plugin_servers.get(name) {
                        return Some(detail("400 Bad Request", &format!("Server '{name}' is provided by plugin '{plugin}' and cannot be modified")));
                    }
                    if !cfg.is_object() {
                        issues.push(format!("Server '{name}': expected an object"));
                    } else if cfg.get("url").is_none() && cfg.get("command").is_none() {
                        issues.push(format!("Server '{name}': needs a url or a command"));
                    }
                }
                if !issues.is_empty() {
                    return Some(detail("400 Bad Request", &issues.join("; ")));
                }
                caps.mcp = servers;
                ok(json!({"ok": true}))
            }
            ("PUT", p) if p.starts_with("/api/mcp/servers/") && p.ends_with("/enabled") => {
                let raw = p.trim_start_matches("/api/mcp/servers/").trim_end_matches("/enabled");
                let name = url::form_urlencoded::parse(raw.as_bytes()).next().map(|(k, _)| k.into_owned()).unwrap_or_default();
                let caps = self.caps_mut(&profile);
                if let Some(plugin) = caps.mcp_plugin_servers.get(&name) {
                    return Some(detail("409 Conflict", &format!("Server '{name}' is provided by plugin '{plugin}' and cannot be modified")));
                }
                match caps.mcp.get_mut(&name).and_then(Value::as_object_mut) {
                    Some(entry) => {
                        entry.insert("enabled".into(), json!(body["enabled"] == true));
                        ok(json!({"ok": true, "name": name, "enabled": body["enabled"] == true}))
                    }
                    None => detail("404 Not Found", &format!("Server '{name}' not found")),
                }
            }
            _ => detail("404 Not Found", "No such API endpoint"),
        })
    }

    // MARK: Bots' profile capability picks (`methods_profiles.py:353-387,617-646`)

    pub fn describe_capabilities(&mut self, profile: &str) -> (Value, Value, bool, Value) {
        let caps = self.caps_mut(profile);
        let skills: Vec<Value> = caps.skills.iter().map(|s| {
            let name = s["name"].as_str().unwrap_or_default();
            json!({"name": name, "enabled": !caps.disabled_skills.contains(name)})
        }).collect();
        let toolsets: Vec<Value> = TOOLSETS.iter()
            // `_toolset_allowed_for_platform(name, "cli")` drops platform-restricted ones (`methods_profiles.py:483-487`).
            .filter(|(n, _, _)| !CLI_RESTRICTED.contains(n)).map(|(n, l, _)| json!({"name": n, "enabled": caps.toolsets_enabled.contains(*n), "label": l,
            "description": "", "tool_count": 1})).collect();
        let mcp: Vec<Value> = caps.mcp.iter().map(|(n, c)| json!({"name": n, "enabled": c["enabled"] != false,
            "transport": if c.get("url").is_some() { "http" } else { "stdio" }})).collect();
        (json!(skills), json!(toolsets), caps.toolsets_pinned, json!(mcp))
    }

    pub fn configure_capabilities(&mut self, profile: &str, p: &Value, applied: &mut Map<String, Value>) {
        let names = |v: &Value| -> Option<BTreeSet<String>> {
            v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect())
        };
        let caps = self.caps_mut(profile);
        if let Some(disabled) = names(&p["disabled_skills"]) {
            caps.disabled_skills = disabled;
            applied.insert("skills".into(), json!(true));
        }
        if let Some(enabled) = names(&p["enabled_toolsets"]) {
            // An empty selection clears the pin, so the platform default applies again.
            if enabled.is_empty() {
                caps.toolsets_pinned = false;
                caps.toolsets_enabled = CapsProfile::default().toolsets_enabled;
            } else {
                caps.toolsets_pinned = true;
                caps.toolsets_enabled = enabled;
            }
            applied.insert("toolsets".into(), json!(true));
        }
        if let Some(enabled) = names(&p["enabled_mcp_servers"]) {
            for (name, entry) in caps.mcp.iter_mut() {
                if let Some(entry) = entry.as_object_mut() {
                    entry.insert("enabled".into(), json!(enabled.contains(name)));
                    entry.remove("disabled");
                }
            }
            applied.insert("mcp_servers".into(), json!(true));
        }
    }
}

struct ResolvedPluginSource {
    name: String,
    sha: String,
    agent: bool,
    desktop: bool,
    agent_name: Option<String>,
    desktop_name: Option<String>,
    warnings: Vec<String>,
    insecure: bool,
}

fn normalize_git_source(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("Invalid git repository URL.".into());
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") || trimmed.starts_with("file://") || trimmed.starts_with("git@") {
        return Ok(trimmed.to_owned());
    }
    // `owner/repo` shorthand (`_resolve_git_url`, `plugins_cmd.py:295-380`).
    let mut parts = trimmed.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(owner), Some(repo), None) if !owner.is_empty() && !repo.is_empty() && !owner.contains(':') => {
            Ok(format!("https://github.com/{owner}/{repo}.git"))
        }
        _ => Err(format!("Unsupported repository source '{trimmed}': expected URL or owner/repo.")),
    }
}

fn repo_leaf_name(raw: &str) -> String {
    let stripped = raw.trim().trim_end_matches('/').trim_end_matches(".git");
    let leaf = stripped.rsplit('/').next().unwrap_or(stripped);
    if leaf.is_empty() { "plugin".into() } else { leaf.to_owned() }
}
