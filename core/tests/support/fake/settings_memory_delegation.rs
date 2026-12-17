//! Fake gateway Memory, Curator, Memory Provider Config & Delegation Routing handlers
//! (`ops.py:498-555`, `status.py:716-761`, `memory_providers.py:497-569`, `memory_oauth.py:51-75`,
//! `delegation.py:1-276`, `tui_gateway/methods_delegation.py`).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::super::{FakeState, Reply};
use super::{detail, ok, Rest};

fn json_res(_status: &'static str, v: Value) -> Rest {
    ok(v)
}

#[derive(Debug, Clone)]
pub struct FakeMemoryProfile {
    pub active: String,
    pub memory_bytes: u64,
    pub user_bytes: u64,
    pub curator_enabled: bool,
    pub curator_paused: bool,
    pub curator_runs: u32,
    pub honcho_api_key: Option<String>,
    pub honcho_workspace: String,
    pub honcho_memory_mode: String,
    pub honcho_oauth_state: String,
    pub honcho_oauth_auth: Option<String>,
    pub honcho_oauth_polls: u32,
}

impl Default for FakeMemoryProfile {
    fn default() -> Self {
        Self {
            active: String::new(),
            memory_bytes: 1240,
            user_bytes: 512,
            curator_enabled: true,
            curator_paused: false,
            curator_runs: 0,
            honcho_api_key: None,
            honcho_workspace: "default".into(),
            honcho_memory_mode: "hybrid".into(),
            honcho_oauth_state: "idle".into(),
            honcho_oauth_auth: None,
            honcho_oauth_polls: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FakeDelegationProfile {
    pub configured: String,
    pub paused: bool,
    pub max_spawn_depth: u32,
    pub max_concurrent_children: u32,
    pub model_options: Vec<Value>,
    pub model_default: Option<String>,
    pub profile_routes: Vec<Value>,
    pub profile_default: Option<String>,
    pub active_subagents: Vec<Value>,
}

impl Default for FakeDelegationProfile {
    fn default() -> Self {
        Self {
            configured: "default".into(),
            paused: false,
            max_spawn_depth: 2,
            max_concurrent_children: 3,
            model_options: Vec::new(),
            model_default: None,
            profile_routes: Vec::new(),
            profile_default: None,
            active_subagents: Vec::new(),
        }
    }
}

fn scope_key(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("current") {
        "default".into()
    } else {
        trimmed.to_owned()
    }
}

fn normalize_memory_provider(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "" | "builtin" | "built-in" | "default" | "none"
    ) {
        String::new()
    } else {
        raw.trim().to_owned()
    }
}

fn memory_profile_mut<'a>(
    map: &'a mut HashMap<String, FakeMemoryProfile>,
    key: &str,
) -> &'a mut FakeMemoryProfile {
    map.entry(key.to_owned()).or_default()
}

fn delegation_profile_mut<'a>(
    map: &'a mut HashMap<String, FakeDelegationProfile>,
    key: &str,
) -> &'a mut FakeDelegationProfile {
    map.entry(key.to_owned()).or_default()
}

fn redacted_options(options: &[Value]) -> Vec<Value> {
    options
        .iter()
        .map(|entry| {
            let mut row = entry.as_object().cloned().unwrap_or_default();
            if let Some(key) = row.get("api_key").and_then(Value::as_str) {
                if !key.is_empty() {
                    let tail = if key.len() >= 4 {
                        &key[key.len() - 4..]
                    } else {
                        key
                    };
                    row.insert("api_key".into(), Value::String(format!("«redacted:{tail}»")));
                }
            }
            Value::Object(row)
        })
        .collect()
}

fn looks_redacted_preview(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with("«redacted:") || t.starts_with("***")
}

impl FakeState {
    pub(in super::super) fn handle_delegation_rpc(
        &mut self,
        method: &str,
        p: &Value,
    ) -> Option<Reply> {
        if !matches!(method, "delegation.status" | "delegation.pause") {
            return None;
        }
        if self.options.no_settings_routes {
            return Some(Err((-32601, format!("Method not found: {method}"), json!(null))));
        }
        let profile = p.get("profile").and_then(Value::as_str).unwrap_or("");
        let key = scope_key(profile);
        let state = delegation_profile_mut(&mut self.settings.delegation_profiles, &key);
        match method {
            "delegation.status" => Some(Ok(json!({
                "active": state.active_subagents,
                "paused": state.paused,
                "max_spawn_depth": state.max_spawn_depth,
                "max_concurrent_children": state.max_concurrent_children,
            }))),
            "delegation.pause" => {
                let paused = p.get("paused").and_then(Value::as_bool).unwrap_or(true);
                state.paused = paused;
                Some(Ok(json!({ "paused": state.paused })))
            }
            _ => None,
        }
    }

    pub(super) fn rest_settings_memory_delegation(
        &mut self,
        verb: &str,
        path: &str,
        body: &Value,
        profile: &str,
    ) -> Option<Rest> {
        if self.options.no_settings_routes {
            return None;
        }
        let key = scope_key(profile);

        // Memory + Curator
        match (verb, path) {
            ("GET", "/api/memory") => {
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                let honcho_ready = mem.honcho_api_key.is_some() || mem.honcho_oauth_state == "connected";
                return Some(json_res(
                    "200 OK",
                    json!({
                        "active": mem.active,
                        "providers": [
                            {
                                "name": "honcho",
                                "description": "Honcho adaptive long-term memory",
                                "available": true,
                                "configured": honcho_ready,
                                "status": if honcho_ready { "ready" } else { "needs_config" }
                            },
                            {
                                "name": "mem0",
                                "description": "Mem0 managed memory",
                                "available": true,
                                "configured": true,
                                "status": "ready"
                            }
                        ],
                        "builtin_files": {
                            "memory": mem.memory_bytes,
                            "user": mem.user_bytes
                        }
                    }),
                ));
            }
            ("PUT", "/api/memory/provider") => {
                let requested = normalize_memory_provider(
                    body.get("provider").and_then(Value::as_str).unwrap_or(""),
                );
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                if requested == "honcho"
                    && mem.honcho_api_key.is_none()
                    && mem.honcho_oauth_state != "connected"
                {
                    return Some(detail(
                        "400 Bad Request",
                        "Memory provider 'honcho' requires configuration first.",
                    ));
                }
                if !requested.is_empty() && requested != "honcho" && requested != "mem0" {
                    return Some(detail(
                        "400 Bad Request",
                        &format!("Unknown memory provider '{requested}'."),
                    ));
                }
                mem.active = requested.clone();
                return Some(json_res("200 OK", json!({ "ok": true, "active": requested })));
            }
            ("POST", "/api/memory/reset") => {
                let target = body
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or("all")
                    .trim()
                    .to_ascii_lowercase();
                if !matches!(target.as_str(), "all" | "memory" | "user") {
                    return Some(detail(
                        "400 Bad Request",
                        "target must be all, memory, or user",
                    ));
                }
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                let mut deleted = Vec::new();
                if matches!(target.as_str(), "all" | "memory") && mem.memory_bytes > 0 {
                    mem.memory_bytes = 0;
                    deleted.push("MEMORY.md");
                }
                if matches!(target.as_str(), "all" | "user") && mem.user_bytes > 0 {
                    mem.user_bytes = 0;
                    deleted.push("USER.md");
                }
                return Some(json_res("200 OK", json!({ "ok": true, "deleted": deleted })));
            }
            ("GET", "/api/curator") => {
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                let last_run_at = if mem.curator_runs > 0 {
                    Value::String("2026-11-13T08:00:00Z".into())
                } else {
                    Value::Null
                };
                return Some(json_res(
                    "200 OK",
                    json!({
                        "enabled": mem.curator_enabled,
                        "paused": mem.curator_paused,
                        "interval_hours": 12,
                        "last_run_at": last_run_at,
                        "min_idle_hours": 2,
                        "stale_after_days": 14,
                        "archive_after_days": 30
                    }),
                ));
            }
            ("PUT", "/api/curator/paused") => {
                let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                mem.curator_paused = paused;
                return Some(json_res("200 OK", json!({ "ok": true, "paused": paused })));
            }
            ("POST", "/api/curator/run") => {
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                mem.curator_runs += 1;
                return Some(json_res(
                    "200 OK",
                    json!({ "ok": true, "pid": 4242, "name": "curator-run" }),
                ));
            }
            _ => {}
        }

        if let Some(rest_path) = path.strip_prefix("/api/memory/providers/") {
            if let Some(name) = rest_path.strip_suffix("/config") {
                if name != "honcho" && name != "mem0" {
                    return Some(detail(
                        "404 Not Found",
                        &format!("Unknown memory provider '{name}'"),
                    ));
                }
                let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                match verb {
                    "GET" => {
                        if name == "honcho" {
                            return Some(json_res(
                                "200 OK",
                                json!({
                                    "name": "honcho",
                                    "label": "Honcho",
                                    "docs_url": "https://docs.honcho.dev/hermes",
                                    "fields": [
                                        {
                                            "key": "api_key",
                                            "kind": "secret",
                                            "label": "Honcho API Key",
                                            "description": "Write-only credential stored on the gateway.",
                                            "group": "Authentication",
                                            "inline": true,
                                            "is_set": mem.honcho_api_key.is_some(),
                                            "placeholder": "hnc_...",
                                            "value": "",
                                            "options": []
                                        },
                                        {
                                            "key": "workspace_id",
                                            "kind": "text",
                                            "label": "Workspace ID",
                                            "description": "Honcho workspace namespace.",
                                            "group": "Authentication",
                                            "inline": true,
                                            "is_set": !mem.honcho_workspace.is_empty(),
                                            "placeholder": "default",
                                            "value": mem.honcho_workspace,
                                            "options": []
                                        },
                                        {
                                            "key": "memory_mode",
                                            "kind": "select",
                                            "label": "Sync Mode",
                                            "description": "How Honcho combines local and cloud recall.",
                                            "group": "Behavior",
                                            "inline": false,
                                            "is_set": true,
                                            "placeholder": "",
                                            "value": mem.honcho_memory_mode,
                                            "options": [
                                                { "value": "hybrid", "label": "Hybrid", "description": "Sync cloud and MEMORY.md" },
                                                { "value": "cloud", "label": "Cloud", "description": "Cloud recall only" }
                                            ]
                                        }
                                    ]
                                }),
                            ));
                        }
                        return Some(json_res(
                            "200 OK",
                            json!({
                                "name": "mem0",
                                "label": "Mem0",
                                "docs_url": "https://docs.mem0.ai",
                                "fields": []
                            }),
                        ));
                    }
                    "PUT" => {
                        let Some(values) = body.get("values").and_then(Value::as_object) else {
                            return Some(detail("400 Bad Request", "values must be an object"));
                        };
                        if name == "honcho" {
                            if let Some(raw_key) = values.get("api_key").and_then(Value::as_str) {
                                if looks_redacted_preview(raw_key) {
                                    return Some(detail(
                                        "400 Bad Request",
                                        "Refused to save redacted credential preview.",
                                    ));
                                }
                                let trimmed = raw_key.trim();
                                if !trimmed.is_empty() {
                                    mem.honcho_api_key = Some(trimmed.to_owned());
                                }
                            }
                            if let Some(ws) = values.get("workspace_id").and_then(Value::as_str) {
                                mem.honcho_workspace = ws.trim().to_owned();
                            }
                            if let Some(mode) = values.get("memory_mode").and_then(Value::as_str) {
                                mem.honcho_memory_mode = mode.trim().to_owned();
                            }
                        }
                        // Any declared save makes the provider active (`memory_providers.py:300-305`).
                        mem.active = name.to_owned();
                        return Some(json_res("200 OK", json!({ "ok": true })));
                    }
                    _ => return None,
                }
            }
            if let Some(provider) = rest_path.strip_suffix("/oauth/start") {
                if provider != "honcho" {
                    return Some(detail(
                        "404 Not Found",
                        &format!("{provider} does not support OAuth connect"),
                    ));
                }
                if verb == "POST" {
                    let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                    mem.honcho_oauth_state = "pending".into();
                    mem.honcho_oauth_polls = 0;
                    return Some(json_res(
                        "200 OK",
                        json!({
                            "connected": false,
                            "state": "pending",
                            "auth": Value::Null,
                            "detail": "Waiting for browser consent"
                        }),
                    ));
                }
            }
            if let Some(provider) = rest_path.strip_suffix("/oauth/status") {
                if provider != "honcho" {
                    return Some(detail(
                        "404 Not Found",
                        &format!("{provider} does not support OAuth connect"),
                    ));
                }
                if verb == "GET" {
                    let mem = memory_profile_mut(&mut self.settings.memory_profiles, &key);
                    if mem.honcho_oauth_state == "pending" {
                        mem.honcho_oauth_polls += 1;
                        if mem.honcho_oauth_polls >= 2 {
                            mem.honcho_oauth_state = "connected".into();
                            mem.honcho_oauth_auth = Some("oauth".into());
                        }
                    }
                    let connected = mem.honcho_oauth_state == "connected" || mem.honcho_api_key.is_some();
                    let auth = if mem.honcho_oauth_state == "connected" {
                        Some("oauth")
                    } else if mem.honcho_api_key.is_some() {
                        Some("apikey")
                    } else {
                        None
                    };
                    return Some(json_res(
                        "200 OK",
                        json!({
                            "connected": connected,
                            "state": mem.honcho_oauth_state,
                            "auth": auth,
                            "detail": ""
                        }),
                    ));
                }
            }
        }

        // Delegation Routing
        let profile_names: Vec<String> = self.profiles_mut().iter().map(|p| p.name.clone()).collect();
        match (verb, path) {
            ("GET", "/api/delegation/routing") => {
                let del = delegation_profile_mut(&mut self.settings.delegation_profiles, &key);
                let blocked_reason = if del.configured == "unavailable_plugin" {
                    Value::String("Plugin binary not installed".into())
                } else {
                    Value::Null
                };
                return Some(json_res(
                    "200 OK",
                    json!({
                        "configured": del.configured,
                        "blocked_reason": blocked_reason,
                        "backends": [
                            {
                                "name": "default",
                                "label": "Built-in delegation",
                                "description": "Delegates using the parent session model.",
                                "available": true,
                                "reason": Value::Null,
                                "builtin": true,
                                "route_keys": []
                            },
                            {
                                "name": "model_map",
                                "label": "Named model routes",
                                "description": "Delegate to curated model presets with explicit capabilities.",
                                "available": true,
                                "reason": Value::Null,
                                "builtin": false,
                                "route_keys": ["daybreak"]
                            },
                            {
                                "name": "profile_routes",
                                "label": "Profile routes",
                                "description": "Delegate subagents into named Hermes profiles.",
                                "available": true,
                                "reason": Value::Null,
                                "builtin": false,
                                "route_keys": []
                            },
                            {
                                "name": "unavailable_plugin",
                                "label": "Unavailable backend",
                                "description": "Requires plugin setup.",
                                "available": false,
                                "reason": "Plugin binary not installed",
                                "builtin": false,
                                "route_keys": []
                            }
                        ],
                        "model_map": {
                            "options": redacted_options(&del.model_options),
                            "default": del.model_default
                        },
                        "profile_routes": {
                            "profiles": del.profile_routes,
                            "default": del.profile_default
                        },
                        "profiles": profile_names
                    }),
                ));
            }
            ("PUT", "/api/delegation/backend") => {
                let backend = body
                    .get("backend")
                    .and_then(Value::as_str)
                    .unwrap_or("default")
                    .trim()
                    .to_ascii_lowercase();
                if !matches!(
                    backend.as_str(),
                    "default" | "model_map" | "profile_routes"
                ) {
                    return Some(detail(
                        "400 Bad Request",
                        &format!("Backend '{backend}' is unavailable or unknown."),
                    ));
                }
                let del = delegation_profile_mut(&mut self.settings.delegation_profiles, &key);
                del.configured = backend.clone();
                return Some(json_res(
                    "200 OK",
                    json!({ "ok": true, "backend": backend }),
                ));
            }
            ("PUT", "/api/delegation/backends/model_map") => {
                let del = delegation_profile_mut(&mut self.settings.delegation_profiles, &key);
                let mut stored_by_name: HashMap<String, Value> = HashMap::new();
                for opt in &del.model_options {
                    if let Some(name) = opt.get("name").and_then(Value::as_str) {
                        stored_by_name.insert(name.to_owned(), opt.clone());
                    }
                }
                let Some(incoming) = body.get("options").and_then(Value::as_array) else {
                    return Some(detail("400 Bad Request", "options must be a list"));
                };
                let mut seen = HashSet::new();
                let mut saved = Vec::new();
                for entry in incoming {
                    let Some(obj) = entry.as_object() else {
                        return Some(detail("400 Bad Request", "route entry must be an object"));
                    };
                    let name = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    if name.is_empty() {
                        return Some(detail("400 Bad Request", "Route needs a name."));
                    }
                    if !seen.insert(name.clone()) {
                        return Some(detail(
                            "400 Bad Request",
                            &format!("Two routes are named '{name}'; route names must be unique."),
                        ));
                    }
                    let desc = obj
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if desc.is_empty() {
                        return Some(detail("400 Bad Request", &format!("Route '{name}' needs a description.")));
                    }
                    let model = obj.get("model").and_then(Value::as_str).unwrap_or("").trim();
                    if model.is_empty() {
                        return Some(detail("400 Bad Request", &format!("Route '{name}' needs a model.")));
                    }
                    let provider = obj.get("provider").and_then(Value::as_str).unwrap_or("").trim();
                    let base_url = obj.get("base_url").and_then(Value::as_str).unwrap_or("").trim();
                    if provider.is_empty() && base_url.is_empty() {
                        return Some(detail("400 Bad Request", &format!("Route '{name}' needs a provider.")));
                    }
                    let mut row = Map::new();
                    for (k, v) in obj {
                        if k == "original_name" {
                            continue;
                        }
                        if k == "api_key" {
                            if let Some(s) = v.as_str() {
                                if looks_redacted_preview(s) {
                                    let orig = obj
                                        .get("original_name")
                                        .and_then(Value::as_str)
                                        .filter(|o| !o.is_empty())
                                        .unwrap_or(&name);
                                    if let Some(prev) = stored_by_name
                                        .get(orig)
                                        .and_then(|src| src.get("api_key"))
                                        .and_then(Value::as_str)
                                    {
                                        row.insert("api_key".into(), Value::String(prev.to_owned()));
                                    }
                                    continue;
                                }
                            }
                        }
                        row.insert(k.clone(), v.clone());
                    }
                    saved.push(Value::Object(row));
                }
                let default = body
                    .get("default")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if let Some(ref def) = default {
                    if !seen.contains(def) {
                        return Some(detail(
                            "400 Bad Request",
                            &format!("Default route '{def}' is not in the list."),
                        ));
                    }
                }
                del.model_options = saved;
                del.model_default = default.clone();
                return Some(json_res(
                    "200 OK",
                    json!({
                        "ok": true,
                        "model_map": {
                            "options": redacted_options(&del.model_options),
                            "default": del.model_default
                        }
                    }),
                ));
            }
            ("PUT", "/api/delegation/backends/profile_routes") => {
                let Some(incoming) = body.get("profiles").and_then(Value::as_array) else {
                    return Some(detail("400 Bad Request", "profiles must be a list"));
                };
                let known: HashSet<&str> = profile_names.iter().map(String::as_str).collect();
                let mut seen = HashSet::new();
                let mut saved = Vec::new();
                for entry in incoming {
                    let name = entry
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    if name.is_empty() {
                        return Some(detail("400 Bad Request", "A profile route needs a profile name."));
                    }
                    if !known.contains(name.as_str()) {
                        return Some(detail("400 Bad Request", &format!("Profile '{name}' does not exist.")));
                    }
                    if !seen.insert(name.clone()) {
                        return Some(detail("400 Bad Request", &format!("Profile '{name}' is listed twice.")));
                    }
                    let desc = entry
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if desc.is_empty() {
                        saved.push(json!({ "name": name }));
                    } else {
                        saved.push(json!({ "name": name, "description": desc }));
                    }
                }
                let default = body
                    .get("default")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if let Some(ref def) = default {
                    if !seen.contains(def) {
                        return Some(detail(
                            "400 Bad Request",
                            &format!("Default profile '{def}' is not in the list."),
                        ));
                    }
                }
                let del = delegation_profile_mut(&mut self.settings.delegation_profiles, &key);
                del.profile_routes = saved.clone();
                del.profile_default = default.clone();
                return Some(json_res(
                    "200 OK",
                    json!({
                        "ok": true,
                        "profile_routes": {
                            "profiles": saved,
                            "default": default
                        }
                    }),
                ));
            }
            _ => None,
        }
    }
}
