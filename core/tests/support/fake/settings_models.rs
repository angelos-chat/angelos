//! Fake gateway Slice 2 handlers: models, aux, MoA, keys/env, OAuth, custom endpoints
//! (`hermes_cli/web_routers/{models.py,config_env.py,oauth.py}`).

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::super::{deep_merge, FakeState};
use super::{detail, ok, FakeSettings, Rest};

#[derive(Debug, Clone)]
pub struct FakeCustomEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub models: Vec<String>,
    pub api_mode: String,
    pub context_length: Option<u64>,
    pub discover_models: bool,
    pub has_api_key: bool,
    pub api_key_preview: Option<String>,
    pub is_current: bool,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct FakeOAuthSession {
    pub provider_id: String,
    pub profile: String,
    /// The `profile` the session started with, as upstream keeps it (`""` = none or `current`):
    /// poll and cancel must name the same one (`oauth.py:91-97`, `oauth.py:954-956`).
    pub requested_profile: String,
    pub flow: String,
    pub user_code: Option<String>,
    pub verification_url: Option<String>,
    pub auth_url: Option<String>,
    pub poll_count: usize,
    pub cancelled: bool,
    pub submitted_code: Option<String>,
}

fn mask_preview(secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.len() >= 10 {
        format!("{}...{}", &trimmed[..4], &trimmed[trimmed.len() - 4..])
    } else if !trimmed.is_empty() {
        "***".to_owned()
    } else {
        String::new()
    }
}

fn looks_redacted_or_template(raw: &str) -> bool {
    let s = raw.trim();
    s.starts_with("«redacted")
        || s.contains('•')
        || (s.len() >= 3 && s.chars().all(|c| c == '*'))
        || (s.contains("...") && !s.contains("://") && s.len() <= 24)
        || (s.starts_with("${") && s.ends_with('}'))
}

/// Upstream's `_oauth_profile_name` (`web_server_oauth.py:153-157`).
fn oauth_profile_name(profile: &str) -> String {
    let t = profile.trim();
    if t.eq_ignore_ascii_case("current") {
        String::new()
    } else {
        t.to_owned()
    }
}

/// The `api_mode` values `CustomEndpointUpdate` accepts (`web_models.py:52-54`).
fn api_mode_refused(body: &Value) -> Option<Rest> {
    let mode = body.get("api_mode")?;
    if mode.is_null() {
        return None;
    }
    match mode.as_str() {
        Some("" | "chat_completions" | "codex_responses" | "anthropic_messages") => None,
        _ => Some(detail("422 Unprocessable Entity", "api_mode: Input should be '', 'chat_completions', 'codex_responses' or 'anthropic_messages'")),
    }
}

fn profile_key(profile: &str) -> String {
    let t = profile.trim();
    if t.is_empty() {
        "default".to_owned()
    } else {
        t.to_owned()
    }
}

fn seed_env_catalog() -> Vec<(&'static str, &'static str, &'static str, &'static str, &'static str, bool, bool)> {
    // (key, category, description, url, provider, primary, channel_managed)
    vec![
        ("OPENAI_API_KEY", "llm_provider", "OpenAI API key", "https://platform.openai.com/api-keys", "openai", true, false),
        ("OPENAI_BASE_URL", "llm_provider", "Custom OpenAI base URL", "https://platform.openai.com", "openai", false, false),
        ("ANTHROPIC_API_KEY", "llm_provider", "Anthropic API key", "https://console.anthropic.com/settings/keys", "anthropic", true, false),
        ("OPENROUTER_API_KEY", "llm_provider", "OpenRouter API key", "https://openrouter.ai/keys", "openrouter", true, false),
        ("TAVILY_API_KEY", "tools", "Tavily web search API key", "https://app.tavily.com", "tavily", true, false),
        ("TELEGRAM_BOT_TOKEN", "messaging", "Managed by Messaging page", "https://t.me/BotFather", "telegram", true, true),
    ]
}

fn default_aux_slots() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("vision", "Vision & Image Analysis", "Model for reading screenshots and image inputs"),
        ("compression", "Context Compression", "Model for summarizing older conversation turns"),
        ("web_extract", "Web Content Extract", "Model for cleaning extracted web pages"),
    ]
}

fn default_moa_json() -> Value {
    json!({
        "default_preset": "default",
        "active_preset": "",
        "presets": {
            "default": {
                "reference_models": [
                    {"provider": "anthropic", "model": "claude-sonnet-4", "enabled": true},
                    {"provider": "openai", "model": "gpt-5", "reasoning_effort": "medium", "enabled": true}
                ],
                "aggregator": {"provider": "anthropic", "model": "claude-sonnet-4", "enabled": true},
                "reference_temperature": 0.7,
                "aggregator_temperature": 0.2,
                "reference_timeout": 90.0,
                "degraded_reference_policy": "loud",
                "fanout": "parallel",
                "enabled": true
            }
        }
    })
}

impl FakeSettings {
    pub fn ensure_env_seeded(&mut self) {
        if self.env_seeded {
            return;
        }
        self.env_seeded = true;
        let mut def = HashMap::new();
        def.insert("OPENAI_API_KEY".into(), "sk-seed-openai-secret-9999".into());
        self.env_by_profile.insert("default".into(), def);
        self.env_by_profile.insert("work".into(), HashMap::new());
    }

    pub fn ensure_oauth_seeded(&mut self) {
        if self.oauth_seeded {
            return;
        }
        self.oauth_seeded = true;
        let mut def = HashMap::new();
        def.insert(
            "openai-codex".into(),
            json!({
                "logged_in": true,
                "source": "hermes",
                "source_label": "Hermes OAuth",
                "token_preview": "codex...7890",
                "expires_at": "2026-12-31T00:00:00Z",
                "has_refresh_token": true,
                "last_refresh": "2026-11-12T10:00:00Z",
                "free_tier": false,
                "account_tier": "pro"
            }),
        );
        self.oauth_logged_in.insert("default".into(), def);
        self.oauth_logged_in.insert("work".into(), HashMap::new());
    }

    pub fn env_map_mut(&mut self, profile: &str) -> &mut HashMap<String, String> {
        self.ensure_env_seeded();
        self.env_by_profile.entry(profile_key(profile)).or_default()
    }

    pub fn endpoints_mut(&mut self, profile: &str) -> &mut Vec<FakeCustomEndpoint> {
        self.custom_endpoints_by_profile
            .entry(profile_key(profile))
            .or_default()
    }
}

impl FakeState {
    fn raw_profile_config(&self, profile: &str) -> Value {
        let raw = if profile.is_empty() || profile == "default" {
            if self.config.is_null() {
                json!({})
            } else {
                self.config.clone()
            }
        } else {
            self.settings
                .profile_configs
                .get(profile)
                .cloned()
                .unwrap_or_else(|| json!({}))
        };
        deep_merge(self.settings.default_config(), raw)
    }

    fn patch_profile_config(&mut self, profile: &str, patch: Value) {
        if profile.is_empty() || profile == "default" {
            self.config = deep_merge(std::mem::take(&mut self.config), patch);
        } else {
            let prev = self
                .settings
                .profile_configs
                .remove(profile)
                .unwrap_or_else(|| json!({}));
            self.settings
                .profile_configs
                .insert(profile.to_owned(), deep_merge(prev, patch));
        }
    }

    fn env_payload(&mut self, profile: &str) -> Value {
        self.settings.ensure_env_seeded();
        let prof_map = self
            .settings
            .env_by_profile
            .get(&profile_key(profile))
            .cloned()
            .unwrap_or_default();
        let mut out = Map::new();
        let mut seen = std::collections::HashSet::new();

        for (key, category, desc, url, provider, primary, channel_managed) in seed_env_catalog() {
            seen.insert(key.to_owned());
            let secret = prof_map.get(key);
            out.insert(
                key.into(),
                json!({
                    "is_set": secret.is_some(),
                    "redacted_value": secret.map(|s| mask_preview(s)),
                    "description": desc,
                    "url": url,
                    "category": category,
                    "is_password": key != "OPENAI_BASE_URL",
                    "tools": if key == "TAVILY_API_KEY" { json!(["web_search"]) } else { json!([]) },
                    "advanced": key == "OPENAI_BASE_URL",
                    "channel_managed": channel_managed,
                    "provider": provider,
                    "provider_label": provider,
                    "provider_profiles": [{
                        "provider": provider,
                        "provider_label": provider,
                        "description": desc,
                        "url": url,
                        "primary": primary,
                    }],
                    "provider_primary": primary,
                    "custom": false
                }),
            );
        }

        for (key, secret) in prof_map {
            if seen.contains(&key) {
                continue;
            }
            out.insert(
                key,
                json!({
                    "is_set": true,
                    "redacted_value": mask_preview(&secret),
                    "description": "Custom environment variable",
                    "url": Value::Null,
                    "category": "custom",
                    "is_password": true,
                    "tools": [],
                    "advanced": false,
                    "channel_managed": false,
                    "provider": "",
                    "provider_label": "",
                    "provider_profiles": [],
                    "provider_primary": false,
                    "custom": true
                }),
            );
        }
        Value::Object(out)
    }

    fn custom_endpoints_json(&mut self, profile: &str) -> Value {
        let items = self.settings.endpoints_mut(profile);
        Value::Array(
            items
                .iter()
                .map(|ep| {
                    json!({
                        "id": ep.id,
                        "name": ep.name,
                        "base_url": ep.base_url,
                        "model": ep.model,
                        "models": ep.models,
                        "api_mode": ep.api_mode,
                        "context_length": ep.context_length,
                        "discover_models": ep.discover_models,
                        "has_api_key": ep.has_api_key,
                        "api_key_preview": ep.api_key_preview,
                        "is_current": ep.is_current,
                        "source": ep.source,
                    })
                })
                .collect(),
        )
    }

    fn oauth_providers_json(&mut self, profile: &str) -> Value {
        self.settings.ensure_oauth_seeded();
        let logged_map = self
            .settings
            .oauth_logged_in
            .get(&profile_key(profile))
            .cloned()
            .unwrap_or_default();
        let nous_status = logged_map.get("nous").cloned().unwrap_or_else(|| {
            json!({
                "logged_in": false,
                "free_tier": true,
            })
        });
        let codex_status = logged_map.get("openai-codex").cloned().unwrap_or_else(|| {
            json!({
                "logged_in": false,
            })
        });
        let copilot_status = logged_map.get("copilot").cloned().unwrap_or_else(|| {
            json!({
                "logged_in": false,
            })
        });
        let claude_pkce_status = logged_map.get("claude-pkce").cloned().unwrap_or_else(|| {
            json!({
                "logged_in": false,
            })
        });
        let anthropic_status = json!({
            "logged_in": true,
            "source": "external",
            "source_label": "Claude Code CLI",
            "account_tier": "max",
        });

        json!({
            "providers": [
                {
                    "id": "nous",
                    "name": "Nous Portal",
                    "flow": "device_code",
                    "cli_command": "hermes auth nous",
                    "docs_url": "https://portal.nousresearch.com",
                    "disconnectable": true,
                    "status": nous_status
                },
                {
                    "id": "openai-codex",
                    "name": "OpenAI Codex",
                    "flow": "device_code",
                    "cli_command": "hermes auth codex",
                    "docs_url": "https://chatgpt.com",
                    "disconnectable": true,
                    "status": codex_status
                },
                {
                    "id": "copilot",
                    "name": "GitHub Copilot",
                    "flow": "device_code",
                    "cli_command": "hermes auth copilot",
                    "docs_url": "https://github.com/features/copilot",
                    "disconnectable": true,
                    "status": copilot_status
                },
                {
                    "id": "claude-pkce",
                    "name": "Anthropic PKCE",
                    "flow": "pkce",
                    "cli_command": "hermes auth claude",
                    "docs_url": "https://console.anthropic.com",
                    "disconnectable": true,
                    "status": claude_pkce_status
                },
                {
                    "id": "anthropic",
                    "name": "Claude Code (External)",
                    "flow": "external",
                    "cli_command": "claude setup-token",
                    "docs_url": "https://docs.anthropic.com",
                    "disconnect_hint": "External credentials must be disconnected via Claude CLI.",
                    "disconnect_command": "claude logout",
                    "disconnectable": false,
                    "status": anthropic_status
                }
            ]
        })
    }

    pub(super) fn rest_settings_models(
        &mut self,
        verb: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &Value,
        profile: &str,
    ) -> Option<Rest> {
        let is_slice2_path = path.starts_with("/api/model/")
            || path == "/api/env"
            || path == "/api/env/reveal"
            || path.starts_with("/api/providers/");
        if !is_slice2_path {
            return None;
        }
        if self.options.no_settings_routes {
            return None;
        }
        if !self.profile_known_settings(profile) {
            return Some(detail("404 Not Found", &format!("Profile '{profile}' not found")));
        }

        match (verb, path) {
            ("GET", "/api/model/info") => {
                let cfg = self.raw_profile_config(profile);
                let model = cfg["model"]["default"]
                    .as_str()
                    .unwrap_or("claude-sonnet-4")
                    .to_owned();
                let provider = cfg["model"]["provider"]
                    .as_str()
                    .unwrap_or("anthropic")
                    .to_owned();
                let (auto_ctx, supports_reasoning) = if model.contains("opus") || model.starts_with("gpt-5") {
                    (200_000, true)
                } else {
                    (128_000, true)
                };
                Some(ok(json!({
                    "model": model,
                    "provider": provider,
                    "auto_context_length": auto_ctx,
                    "config_context_length": 0,
                    "effective_context_length": auto_ctx,
                    "capabilities": {
                        "supports_tools": true,
                        "supports_vision": true,
                        "supports_reasoning": supports_reasoning,
                        "reasoning": supports_reasoning,
                        "context_window": auto_ctx,
                        "max_output_tokens": 16_384,
                        "model_family": provider
                    }
                })))
            }
            ("GET", "/api/model/options") => {
                let cfg = self.raw_profile_config(profile);
                let cur_model = cfg["model"]["default"].as_str().unwrap_or("claude-sonnet-4").to_owned();
                let cur_provider = cfg["model"]["provider"].as_str().unwrap_or("anthropic").to_owned();
                let include_unconfigured = query.get("include_unconfigured").map(String::as_str) == Some("true");
                let explicit_only = query.get("explicit_only").map(String::as_str) == Some("true");
                self.settings.ensure_env_seeded();
                let has_openai = self
                    .settings
                    .env_by_profile
                    .get(&profile_key(profile))
                    .is_some_and(|m| m.contains_key("OPENAI_API_KEY"));

                let mut providers = vec![
                    json!({
                        "slug": "anthropic",
                        "name": "Anthropic",
                        "models": ["claude-sonnet-4", "claude-opus-4-1", "claude-haiku-3-5"],
                        "is_current": cur_provider == "anthropic",
                        "authenticated": true,
                        "source": "external",
                        "key_env": "ANTHROPIC_API_KEY",
                        "is_user_defined": false,
                        "capabilities": {
                            "claude-sonnet-4": {"supports_tools": true, "supports_vision": true, "supports_reasoning": true, "context_window": 200_000},
                            "claude-opus-4-1": {"supports_tools": true, "supports_vision": true, "supports_reasoning": true, "context_window": 200_000}
                        }
                    }),
                    json!({
                        "slug": "openai",
                        "name": "OpenAI",
                        "models": ["gpt-5", "gpt-5-mini", "gpt-5-pro"],
                        "is_current": cur_provider == "openai",
                        "authenticated": has_openai,
                        "warning": if !has_openai { Some("OPENAI_API_KEY not set") } else { None },
                        "source": "env",
                        "key_env": "OPENAI_API_KEY",
                        "is_user_defined": false,
                        "capabilities": {
                            "gpt-5": {"supports_tools": true, "supports_vision": true, "supports_reasoning": true, "context_window": 200_000}
                        }
                    }),
                ];
                if !explicit_only && (include_unconfigured || cur_provider == "nous") {
                    providers.push(json!({
                        "slug": "nous",
                        "name": "Nous Portal",
                        "models": ["hermes-4-405b", "hermes-4-70b"],
                        "is_current": cur_provider == "nous",
                        "authenticated": false,
                        "source": "oauth",
                        "is_user_defined": false
                    }));
                }
                for ep in self.settings.endpoints_mut(profile).clone() {
                    let slug = format!("custom:{}", ep.id);
                    providers.push(json!({
                        "slug": slug,
                        "name": ep.name,
                        "models": if ep.models.is_empty() { vec![ep.model.clone()] } else { ep.models.clone() },
                        "is_current": cur_provider == slug || ep.is_current,
                        "authenticated": true,
                        "api_url": ep.base_url,
                        "is_user_defined": true
                    }));
                }
                Some(ok(json!({
                    "model": cur_model,
                    "provider": cur_provider,
                    "providers": providers,
                    "supports_reasoning": true
                })))
            }
            ("GET", "/api/model/recommended-default") => {
                let prov = query.get("provider").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
                let (model, free_tier) = match prov.as_str() {
                    "openai" => ("gpt-5", false),
                    "nous" => ("hermes-4-70b", true),
                    "openrouter" => ("anthropic/claude-sonnet-4", false),
                    _ => ("claude-sonnet-4", false),
                };
                Some(ok(json!({
                    "provider": prov,
                    "model": model,
                    "free_tier": free_tier
                })))
            }
            ("POST", "/api/model/set") => {
                let api_key = body.get("api_key").and_then(Value::as_str).unwrap_or_default();
                if !api_key.trim().is_empty() && looks_redacted_or_template(api_key) {
                    return Some(detail("400 Bad Request", "Refusing to save masked credential preview as api_key"));
                }
                let scope = body.get("scope").and_then(Value::as_str).unwrap_or("main");
                let provider = body.get("provider").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let model = body.get("model").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let task = body.get("task").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let base_url = body.get("base_url").and_then(Value::as_str).unwrap_or("").trim().to_owned();

                if scope == "auxiliary" && task == "__reset__" {
                    self.settings.aux_by_profile.remove(&profile_key(profile));
                    return Some(ok(json!({
                        "ok": true,
                        "scope": "auxiliary",
                        "reset": true,
                        "provider": "",
                        "model": "",
                        "base_url": "",
                        "stale_aux": []
                    })));
                }

                if scope == "auxiliary" {
                    let pkey = profile_key(profile);
                    let entry = self
                        .settings
                        .aux_by_profile
                        .entry(pkey)
                        .or_default()
                        .entry(task)
                        .or_insert_with(|| json!({}));
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("provider".into(), json!(provider));
                        obj.insert("model".into(), json!(model));
                        obj.insert("base_url".into(), json!(base_url));
                        if let Some(re_val) = body.get("reasoning_effort") {
                            if re_val.is_null() || re_val.as_str() == Some("") {
                                obj.remove("reasoning_effort");
                            } else if let Some(s) = re_val.as_str() {
                                obj.insert("reasoning_effort".into(), json!(s));
                            }
                        }
                    }
                    return Some(ok(json!({
                        "ok": true,
                        "scope": "auxiliary",
                        "provider": provider,
                        "model": model,
                        "base_url": base_url,
                        "stale_aux": []
                    })));
                }

                let confirmed = body
                    .get("confirm_expensive_model")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if (model == "claude-opus-4-1" || model == "gpt-5-pro") && !confirmed {
                    return Some(ok(json!({
                        "ok": false,
                        "confirm_required": true,
                        "confirm_message": format!("{model} is an expensive flagship tier model. Switch anyway?"),
                        "scope": "main",
                        "provider": provider,
                        "model": model,
                        "base_url": base_url,
                        "stale_aux": []
                    })));
                }

                let prev_cfg = self.raw_profile_config(profile);
                let prev_provider = prev_cfg["model"]["provider"].as_str().unwrap_or("anthropic").to_owned();
                let mut model_patch = json!({"default": model, "provider": provider});
                if !base_url.is_empty() {
                    model_patch["custom_base_url"] = json!(base_url);
                }
                self.patch_profile_config(profile, json!({"model": model_patch}));

                let mut stale_aux = Vec::new();
                if prev_provider != provider {
                    if let Some(aux_map) = self.settings.aux_by_profile.get(&profile_key(profile)) {
                        for (t_name, slot) in aux_map {
                            let ap = slot.get("provider").and_then(Value::as_str).unwrap_or("auto");
                            if ap != "auto" && !ap.is_empty() && ap != provider {
                                stale_aux.push(json!({
                                    "task": t_name,
                                    "provider": ap,
                                    "model": slot.get("model").and_then(Value::as_str).unwrap_or(""),
                                    "base_url": slot.get("base_url").and_then(Value::as_str).unwrap_or(""),
                                }));
                            }
                        }
                    }
                }
                let notice = if !stale_aux.is_empty() {
                    Some("Switched main provider; review pinned auxiliary routes.")
                } else {
                    None
                };

                Some(ok(json!({
                    "ok": true,
                    "confirm_required": false,
                    "scope": "main",
                    "provider": provider,
                    "model": model,
                    "base_url": base_url,
                    "notice": notice,
                    "stale_aux": stale_aux
                })))
            }
            ("GET", "/api/model/auxiliary") => {
                let cfg = self.raw_profile_config(profile);
                let main_model = cfg["model"]["default"].as_str().unwrap_or("claude-sonnet-4").to_owned();
                let main_provider = cfg["model"]["provider"].as_str().unwrap_or("anthropic").to_owned();
                let pkey = profile_key(profile);
                let saved = self.settings.aux_by_profile.get(&pkey);

                let tasks: Vec<Value> = default_aux_slots()
                    .into_iter()
                    .map(|(task, label, hint)| {
                        let slot = saved.and_then(|m| m.get(task));
                        let prov = slot.and_then(|s| s.get("provider")).and_then(Value::as_str).unwrap_or("auto");
                        let model = slot.and_then(|s| s.get("model")).and_then(Value::as_str).unwrap_or("");
                        let base_url = slot.and_then(|s| s.get("base_url")).and_then(Value::as_str).unwrap_or("");
                        let effort = slot.and_then(|s| s.get("reasoning_effort")).and_then(Value::as_str);
                        let eff_prov = if prov == "auto" || prov.is_empty() { &main_provider } else { prov };
                        let eff_model = if model.is_empty() { &main_model } else { model };
                        json!({
                            "task": task,
                            "provider": prov,
                            "model": model,
                            "base_url": base_url,
                            "reasoning_effort": effort,
                            "local_endpoint": false,
                            "label": label,
                            "hint": hint,
                            "effective": {
                                "provider": eff_prov,
                                "model": eff_model,
                                "base_url": base_url
                            }
                        })
                    })
                    .collect();
                Some(ok(json!({
                    "main": {"provider": main_provider, "model": main_model},
                    "tasks": tasks
                })))
            }
            ("GET", "/api/model/moa") => {
                let pkey = profile_key(profile);
                let doc = self
                    .settings
                    .moa_by_profile
                    .entry(pkey)
                    .or_insert_with(default_moa_json)
                    .clone();
                Some(ok(doc))
            }
            ("PUT", "/api/model/moa") => {
                let Some(presets) = body.get("presets").and_then(Value::as_object) else {
                    return Some(detail("422 Unprocessable Entity", "Missing MoA presets object"));
                };
                for (name, preset) in presets {
                    let agg_p = preset["aggregator"]["provider"].as_str().unwrap_or("").trim();
                    let agg_m = preset["aggregator"]["model"].as_str().unwrap_or("").trim();
                    if agg_p.is_empty() || agg_m.is_empty() {
                        return Some(detail(
                            "422 Unprocessable Entity",
                            &format!("MoA preset '{name}' aggregator requires provider and model"),
                        ));
                    }
                    let refs_ok = preset
                        .get("reference_models")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| {
                            !arr.is_empty()
                                && arr.iter().all(|r| {
                                    !r["provider"].as_str().unwrap_or("").trim().is_empty()
                                        && !r["model"].as_str().unwrap_or("").trim().is_empty()
                                })
                        });
                    if !refs_ok {
                        return Some(detail(
                            "422 Unprocessable Entity",
                            &format!("MoA preset '{name}' reference_models must all specify provider and model"),
                        ));
                    }
                }
                let stored = body.clone();
                self.settings.moa_by_profile.insert(profile_key(profile), stored.clone());
                Some(ok(stored))
            }
            ("GET", "/api/env") => Some(ok(self.env_payload(profile))),
            ("PUT", "/api/env") => {
                let key = body.get("key").and_then(Value::as_str).unwrap_or("").trim();
                let value = body.get("value").and_then(Value::as_str).unwrap_or("");
                if key.is_empty() {
                    return Some(detail("400 Bad Request", "key is required"));
                }
                if looks_redacted_or_template(value) {
                    return Some(detail("400 Bad Request", "Refusing redacted or ${VAR} value"));
                }
                self.settings
                    .env_map_mut(profile)
                    .insert(key.to_owned(), value.to_owned());
                Some(ok(json!({"ok": true, "key": key})))
            }
            ("DELETE", "/api/env") => {
                let key = body
                    .get("key")
                    .and_then(Value::as_str)
                    .or_else(|| query.get("key").map(String::as_str))
                    .unwrap_or("")
                    .trim();
                self.settings.env_map_mut(profile).remove(key);
                Some(ok(json!({"ok": true, "key": key})))
            }
            ("POST", "/api/env/reveal") => {
                self.settings.env_reveal_count += 1;
                if self.settings.env_reveal_count > 5 {
                    return Some(detail(
                        "429 Too Many Requests",
                        "Too many secret reveal requests; please wait.",
                    ));
                }
                let key = body.get("key").and_then(Value::as_str).unwrap_or("").trim();
                let value = self.settings.env_map_mut(profile).get(key).cloned();
                match value {
                    Some(secret) => Some(ok(json!({"key": key, "value": secret}))),
                    None => Some(detail("404 Not Found", &format!("'{key}' is not set"))),
                }
            }
            ("POST", "/api/providers/validate") => {
                let val = body.get("value").and_then(Value::as_str).unwrap_or("");
                if val.contains("bad") {
                    Some(ok(json!({
                        "ok": false,
                        "reachable": false,
                        "message": "Authentication failed (401 Unauthorized)",
                        "models": []
                    })))
                } else {
                    Some(ok(json!({
                        "ok": true,
                        "reachable": true,
                        "message": "Verified provider credentials (2 models available)",
                        "models": ["gpt-5", "gpt-5-mini"],
                        "resolved_base_url": "https://api.openai.com/v1"
                    })))
                }
            }
            ("GET", "/api/providers/oauth") => Some(ok(self.oauth_providers_json(profile))),
            ("GET", "/api/providers/oauth/nous/handoff") => Some(ok(json!({
                "eligible": true,
                "free_tier": true,
                "message": "Eligible for Nous free starter credits"
            }))),
            ("GET", "/api/providers/custom-endpoints") => {
                let list = self.custom_endpoints_json(profile);
                Some(ok(json!({"endpoints": list})))
            }
            ("POST", "/api/providers/custom-endpoints/validate") => {
                if let Some(refused) = api_mode_refused(body) {
                    return Some(refused);
                }
                let base_url = body.get("base_url").and_then(Value::as_str).unwrap_or("");
                if base_url.contains("unreachable") {
                    Some(ok(json!({
                        "ok": false,
                        "reachable": false,
                        "message": "Connection refused by endpoint",
                        "models": []
                    })))
                } else {
                    Some(ok(json!({
                        "ok": true,
                        "reachable": true,
                        "message": "Reachable (chat_completions)",
                        "models": ["qwen3-32b", "llama-3.3-70b"],
                        "model_details": [
                            {"id": "qwen3-32b", "canonical_model": "qwen/qwen3-32b", "reasoning_effort": "medium"}
                        ],
                        "transport_checked": "chat_completions",
                        "resolved_base_url": base_url
                    })))
                }
            }
            ("POST", "/api/providers/custom-endpoints") => {
                if let Some(refused) = api_mode_refused(body) {
                    return Some(refused);
                }
                if let Some(ak) = body.get("api_key").and_then(Value::as_str) {
                    if !ak.is_empty() && looks_redacted_or_template(ak) {
                        return Some(detail("400 Bad Request", "Refusing masked api_key preview"));
                    }
                }
                let name = body.get("name").and_then(Value::as_str).unwrap_or("custom").trim().to_owned();
                let id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        name.to_ascii_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                            .collect()
                    });
                let base_url = body.get("base_url").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let model = body.get("model").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let api_mode = body.get("api_mode").and_then(Value::as_str).unwrap_or("").to_owned();
                let context_length = body.get("context_length").and_then(Value::as_u64);
                let discover_models = body.get("discover_models").and_then(Value::as_bool).unwrap_or(true);
                let make_default = body.get("make_default").and_then(Value::as_bool).unwrap_or(false);
                let models = body
                    .get("models")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_else(|| vec![model.clone()]);

                let pkey = profile_key(profile);
                if let Some(ak) = body.get("api_key").and_then(Value::as_str) {
                    let secrets = self.settings.custom_endpoints_secrets.entry(pkey.clone()).or_default();
                    if ak.is_empty() {
                        secrets.remove(&id);
                    } else {
                        secrets.insert(id.clone(), ak.to_owned());
                    }
                }
                let secret_opt = self
                    .settings
                    .custom_endpoints_secrets
                    .get(&pkey)
                    .and_then(|m| m.get(&id))
                    .cloned();

                {
                    let eps = self.settings.endpoints_mut(profile);
                    if make_default {
                        for ep in eps.iter_mut() {
                            ep.is_current = false;
                        }
                    }
                    let next = FakeCustomEndpoint {
                        id: id.clone(),
                        name,
                        base_url: base_url.clone(),
                        model: model.clone(),
                        models,
                        api_mode,
                        context_length,
                        discover_models,
                        has_api_key: secret_opt.is_some(),
                        api_key_preview: secret_opt.as_deref().map(mask_preview),
                        is_current: make_default,
                        source: "custom".into(),
                    };
                    if let Some(pos) = eps.iter().position(|e| e.id == id) {
                        let was_cur = eps[pos].is_current;
                        eps[pos] = next;
                        if !make_default {
                            eps[pos].is_current = was_cur;
                        }
                    } else {
                        eps.push(next);
                    }
                }
                if make_default {
                    self.patch_profile_config(
                        profile,
                        json!({"model": {"provider": format!("custom:{id}"), "default": model, "custom_base_url": base_url}}),
                    );
                }
                let endpoints = self.custom_endpoints_json(profile);
                Some(ok(json!({"id": id, "endpoints": endpoints})))
            }
            _ => self.rest_settings_dynamic(verb, path, body, profile),
        }
    }

    fn rest_settings_dynamic(
        &mut self,
        verb: &str,
        path: &str,
        body: &Value,
        profile: &str,
    ) -> Option<Rest> {
        if let Some(rest) = path.strip_prefix("/api/providers/oauth/sessions/") {
            if verb == "DELETE" && !rest.is_empty() {
                // Upstream checks the profile, marks the session cancelled and drops it
                // (`oauth.py:965-990`).
                let sid = rest;
                let Some(sess) = self.settings.oauth_sessions.get(sid) else {
                    return Some(ok(json!({"ok": false, "message": "session not found"})));
                };
                if sess.requested_profile != oauth_profile_name(profile) {
                    return Some(detail("400 Bad Request", "OAuth session profile mismatch"));
                }
                self.settings.oauth_sessions.remove(sid);
                return Some(ok(json!({"ok": true, "session_id": sid})));
            }
        }

        if let Some(rest) = path.strip_prefix("/api/providers/oauth/") {
            if let Some(prov) = rest.strip_suffix("/start") {
                if verb == "POST" {
                    if prov == "anthropic" {
                        return Some(detail(
                            "400 Bad Request",
                            "External provider requires CLI login: claude setup-token",
                        ));
                    }
                    let sid = format!("oauth-{}-{}", prov, self.settings.oauth_sessions.len() + 1);
                    let (flow, user_code, verification_url, auth_url) = if self.settings.force_unsafe_oauth_url {
                        (
                            "device_code".to_owned(),
                            Some("UNSAFE-1".to_owned()),
                            Some("javascript:alert(1)".to_owned()),
                            Some("file:///etc/passwd".to_owned()),
                        )
                    } else if prov == "claude-pkce" {
                        (
                            "pkce".to_owned(),
                            None,
                            None,
                            Some("https://console.anthropic.com/oauth/authorize?state=fake-state".to_owned()),
                        )
                    } else {
                        (
                            "device_code".to_owned(),
                            Some("ABCD-1234".to_owned()),
                            Some(format!("https://auth.example.com/device/{prov}")),
                            None,
                        )
                    };
                    self.settings.oauth_sessions.insert(
                        sid.clone(),
                        FakeOAuthSession {
                            provider_id: prov.to_owned(),
                            profile: profile_key(profile),
                            requested_profile: oauth_profile_name(profile),
                            flow: flow.clone(),
                            user_code: user_code.clone(),
                            verification_url: verification_url.clone(),
                            auth_url: auth_url.clone(),
                            poll_count: 0,
                            cancelled: false,
                            submitted_code: None,
                        },
                    );
                    return Some(ok(json!({
                        "session_id": sid,
                        "flow": flow,
                        "user_code": user_code,
                        "verification_url": verification_url,
                        "auth_url": auth_url,
                        "expires_in": 300,
                        "poll_interval": 2
                    })));
                }
            } else if let Some(prov) = rest.strip_suffix("/submit") {
                if verb == "POST" {
                    let sid = body.get("session_id").and_then(Value::as_str).unwrap_or("");
                    let code = body.get("code").and_then(Value::as_str).unwrap_or("").trim();
                    if code.is_empty() || code == "invalid" {
                        return Some(ok(json!({"ok": false, "error": "Invalid authorization code"})));
                    }
                    self.settings.ensure_oauth_seeded();
                    let prof = {
                        let Some(sess) = self.settings.oauth_sessions.get_mut(sid) else {
                            return Some(detail("404 Not Found", "OAuth session not found"));
                        };
                        if sess.provider_id != prov {
                            return Some(detail("400 Bad Request", "Provider mismatch for session"));
                        }
                        sess.submitted_code = Some(code.to_owned());
                        sess.profile.clone()
                    };
                    self.settings
                        .oauth_logged_in
                        .entry(prof)
                        .or_default()
                        .insert(
                            prov.to_owned(),
                            json!({
                                "logged_in": true,
                                "source": "hermes",
                                "source_label": "Hermes OAuth (PKCE)",
                                "token_preview": "pkce...4321",
                                "has_refresh_token": true
                            }),
                        );
                    return Some(ok(json!({"ok": true, "message": "Signed in"})));
                }
            } else if let Some((prov, sid)) = rest.split_once("/poll/") {
                if verb == "GET" {
                    self.settings.ensure_oauth_seeded();
                    // Statuses: pending | approved | denied | expired | error (`oauth.py:97`, `oauth.py:924-956`).
                    let Some(sess) = self.settings.oauth_sessions.get_mut(sid) else {
                        return Some(detail("404 Not Found", "Session not found or expired"));
                    };
                    if sess.provider_id != prov {
                        return Some(detail("400 Bad Request", "Provider mismatch for session"));
                    }
                    if sess.requested_profile != oauth_profile_name(profile) {
                        return Some(detail("400 Bad Request", "OAuth session profile mismatch"));
                    }
                    sess.poll_count += 1;
                    if sess.poll_count < 2 && sess.submitted_code.is_none() {
                        return Some(ok(json!({"session_id": sid, "status": "pending", "error_message": null})));
                    }
                    let prof = sess.profile.clone();
                    self.settings
                        .oauth_logged_in
                        .entry(prof)
                        .or_default()
                        .insert(
                            prov.to_owned(),
                            json!({
                                "logged_in": true,
                                "source": "hermes",
                                "source_label": "Hermes OAuth",
                                "token_preview": "oaut...5678",
                                "has_refresh_token": true,
                                "free_tier": prov == "nous"
                            }),
                        );
                    return Some(ok(json!({"session_id": sid, "status": "approved", "error_message": null})));
                }
            } else if !rest.contains('/') && verb == "DELETE" {
                let prov = rest;
                if prov == "anthropic" {
                    return Some(detail(
                        "400 Bad Request",
                        "External credentials cannot be disconnected here; run claude logout.",
                    ));
                }
                self.settings.ensure_oauth_seeded();
                let removed = self
                    .settings
                    .oauth_logged_in
                    .entry(profile_key(profile))
                    .or_default()
                    .remove(prov)
                    .is_some();
                if !removed {
                    return Some(detail(
                        "409 Conflict",
                        &format!("No Hermes-managed OAuth credentials removed for '{prov}'."),
                    ));
                }
                return Some(ok(json!({"ok": true})));
            }
        }

        if let Some(rest) = path.strip_prefix("/api/providers/custom-endpoints/") {
            if let Some(id) = rest.strip_suffix("/activate") {
                if verb == "POST" {
                    let mut activated: Option<(String, String, String)> = None;
                    {
                        let eps = self.settings.endpoints_mut(profile);
                        if !eps.iter().any(|e| e.id == id) {
                            return Some(detail("404 Not Found", &format!("Endpoint '{id}' not found")));
                        }
                        for ep in eps.iter_mut() {
                            if ep.id == id {
                                ep.is_current = true;
                                activated = Some((
                                    format!("custom:{}", ep.id),
                                    ep.model.clone(),
                                    ep.base_url.clone(),
                                ));
                            } else {
                                ep.is_current = false;
                            }
                        }
                    }
                    if let Some((prov, model, base_url)) = activated {
                        self.patch_profile_config(
                            profile,
                            json!({"model": {"provider": prov, "default": model, "custom_base_url": base_url}}),
                        );
                        return Some(ok(json!({"provider": prov, "model": model})));
                    }
                }
            } else if !rest.contains('/') && verb == "DELETE" {
                let id = rest;
                let before = self.settings.endpoints_mut(profile).len();
                self.settings.endpoints_mut(profile).retain(|e| e.id != id);
                if self.settings.endpoints_mut(profile).len() == before {
                    return Some(detail("404 Not Found", &format!("Endpoint '{id}' not found")));
                }
                self.settings
                    .custom_endpoints_secrets
                    .entry(profile_key(profile))
                    .or_default()
                    .remove(id);
                let endpoints = self.custom_endpoints_json(profile);
                return Some(ok(json!({"ok": true, "endpoints": endpoints})));
            }
        }

        None
    }
}
