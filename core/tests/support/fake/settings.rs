//! Fake owner's Settings & Admin REST + RPC handlers (Batch 8), modelled on upstream
//! `hermes_cli/web_routers/config_env.py`, etc.

#[path = "settings_cron.rs"]
mod settings_cron;
#[path = "settings_memory_delegation.rs"]
mod settings_memory_delegation;
#[path = "settings_messaging_webhooks.rs"]
mod settings_messaging_webhooks;
#[path = "settings_models.rs"]
mod settings_models;
#[path = "settings_profiles.rs"]
mod settings_profiles;
#[path = "settings_vault_billing.rs"]
mod settings_vault_billing;

use std::collections::HashMap;

use serde_json::{json, Value};

use self::settings_models::{FakeCustomEndpoint, FakeOAuthSession};
use super::{deep_merge, FakeState};

pub(super) type Rest = (&'static str, &'static str, String);

pub(super) fn ok(v: Value) -> Rest {
    ("200 OK", "application/json", v.to_string())
}

pub(super) fn detail(status: &'static str, text: &str) -> Rest {
    (status, "application/json", json!({"detail": text}).to_string())
}

#[derive(Debug, Clone, Default)]
pub struct FakeSettings {
    /// Non-default profile config overrides (`default` aliases `FakeState.config` so earlier
    /// batches reading `s.config` stay coherent).
    pub profile_configs: HashMap<String, Value>,
    /// Optional forced 409 detail on `PUT /api/config` (e.g. managed install / locked omissions).
    pub config_put_conflict: Option<String>,
    /// Records the last `preserve_language` query flag received by `PUT /api/config`.
    pub last_preserve_language: Option<bool>,
    /// Per-profile environment credentials map (`env_key -> secret_value`).
    pub env_by_profile: HashMap<String, HashMap<String, String>>,
    pub env_seeded: bool,
    pub env_reveal_count: usize,
    /// Per-profile auxiliary slot overrides (`task -> json`).
    pub aux_by_profile: HashMap<String, HashMap<String, Value>>,
    /// Per-profile MoA configuration JSON.
    pub moa_by_profile: HashMap<String, Value>,
    /// Per-profile custom endpoints & unexposed secrets map.
    pub custom_endpoints_by_profile: HashMap<String, Vec<FakeCustomEndpoint>>,
    pub custom_endpoints_secrets: HashMap<String, HashMap<String, String>>,
    /// Active/completed OAuth login sessions & per-profile logged-in status.
    pub oauth_sessions: HashMap<String, FakeOAuthSession>,
    pub oauth_logged_in: HashMap<String, HashMap<String, Value>>,
    pub oauth_seeded: bool,
    /// Test hook: inject non-http/https verification & auth URLs from `oauth/start`.
    pub force_unsafe_oauth_url: bool,
    /// Test hook: make `POST /api/profiles` return `soul_set: false` so the client exercises its `PUT /soul` fallback.
    pub force_create_soul_fallback: bool,
    pub memory_profiles: HashMap<String, settings_memory_delegation::FakeMemoryProfile>,
    pub delegation_profiles: HashMap<String, settings_memory_delegation::FakeDelegationProfile>,
    pub messaging_profiles:
        HashMap<String, settings_messaging_webhooks::FakeMessagingWebhooksProfile>,
    pub vault_profiles: HashMap<String, settings_vault_billing::FakeVaultProfile>,
    pub billing_profiles: HashMap<String, settings_vault_billing::FakeBillingProfile>,
}

impl FakeSettings {
    pub fn default_config(&self) -> Value {
        json!({
            "model": {"default": "claude-sonnet-4", "provider": "anthropic"},
            "display": {"personality": "", "show_reasoning": true},
            "timezone": "",
            "agent": {"image_input_mode": "auto", "max_turns": 50},
            "approvals": {"mode": "smart", "timeout": 120, "mcp_reload_confirm": true},
            "security": {"redact_secrets": true, "allow_private_urls": false},
            "checkpoints": {"enabled": true, "max_snapshots": 20},
            "terminal": {"backend": "local", "cwd": ".", "timeout": 120, "persistent_shell": true},
            "memory": {
                "memory_enabled": true,
                "user_profile_enabled": true,
                "memory_char_limit": 2200,
                "user_char_limit": 1375,
                "provider": ""
            },
            "tts": {"provider": "edge", "openai": {"model": "gpt-4o-mini-tts", "voice": "alloy"}},
            "stt": {"enabled": true, "provider": "local"},
            "delegation": {"max_iterations": 15, "max_concurrent_children": 3, "child_timeout_seconds": 300, "reasoning_effort": ""},
            "toolsets": ["web", "terminal", "file"],
            "fallback_providers": [],
            "command_allowlist": []
        })
    }

    pub fn config_schema(&self) -> Value {
        json!({
            "category_order": [
                "general", "agent", "terminal", "display", "delegation",
                "memory", "compression", "security", "browser", "voice",
                "tts", "stt", "logging", "discord", "auxiliary"
            ],
            "fields": {
                "display.personality": {"type": "select", "category": "display", "description": "Persona preset"},
                "timezone": {"type": "select", "category": "general", "options": ["", "UTC", "America/New_York", "Europe/London"], "searchable": true, "clearable": true, "description": "IANA timezone"},
                "display.show_reasoning": {"type": "boolean", "category": "display", "description": "Show reasoning blocks"},
                "agent.image_input_mode": {"type": "select", "category": "agent", "options": ["auto", "native", "text"]},
                "approvals.mode": {"type": "select", "category": "security", "options": ["manual", "smart", "off"], "description": "Command approval mode"},
                "approvals.timeout": {"type": "number", "category": "security", "description": "Approval timeout seconds"},
                "security.redact_secrets": {"type": "boolean", "category": "security", "description": "Redact secrets in outputs"},
                "toolsets": {"type": "list", "category": "agent", "description": "Enabled toolsets"},
                "terminal.backend": {"type": "select", "category": "terminal", "options": ["local", "docker", "ssh"]},
                "terminal.cwd": {"type": "string", "category": "terminal", "description": "Working directory"},
                "memory.memory_enabled": {"type": "boolean", "category": "memory", "description": "Enable MEMORY.md"},
                "memory.provider": {"type": "select", "category": "memory", "options": ["", "mem0", "plugin:zep"], "description": "External memory provider"},
                "tts.provider": {"type": "select", "category": "tts", "options": ["edge", "openai", "elevenlabs"]},
                "tts.openai.model": {"type": "string", "category": "tts"},
                "tts.openai.voice": {"type": "select", "category": "tts"},
                "stt.enabled": {"type": "boolean", "category": "stt"},
                "stt.provider": {"type": "select", "category": "stt", "options": ["local", "groq", "openai"]},
                "delegation.reasoning_effort": {"type": "select", "category": "delegation", "options": ["", "low", "medium", "high"]},
                "fallback_providers": {"type": "list", "category": "agent"},
                "command_allowlist": {"type": "list", "category": "security"}
            }
        })
    }
}

impl FakeState {
    fn profile_known_settings(&mut self, profile: &str) -> bool {
        profile.is_empty() || self.profiles_mut().iter().any(|p| p.name == profile)
    }

    pub(super) fn rest_settings(
        &mut self,
        verb: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &Value,
    ) -> Option<Rest> {
        let profile = body
            .get("profile")
            .and_then(Value::as_str)
            .or_else(|| query.get("profile").map(String::as_str))
            .unwrap_or_default()
            .trim()
            .to_owned();

        match (verb, path) {
            ("GET", "/api/config") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(&profile) {
                    return Some(detail("404 Not Found", &format!("Profile '{profile}' not found")));
                }
                let raw = if profile.is_empty() || profile == "default" {
                    if self.config.is_null() {
                        json!({})
                    } else {
                        self.config.clone()
                    }
                } else {
                    self.settings
                        .profile_configs
                        .get(&profile)
                        .cloned()
                        .unwrap_or_else(|| json!({}))
                };
                let include_defaults = query.get("include_defaults").map(String::as_str) != Some("false");
                let mut config = if include_defaults {
                    deep_merge(self.settings.default_config(), raw)
                } else {
                    raw
                };
                if let Some(mcp) = self.caps_mcp_config(&profile) {
                    config["mcp_servers"] = mcp;
                }
                Some(ok(config))
            }
            ("PUT", "/api/config") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(&profile) {
                    return Some(detail("404 Not Found", &format!("Profile '{profile}' not found")));
                }
                if let Some(msg) = &self.settings.config_put_conflict {
                    return Some(detail("409 Conflict", msg));
                }
                self.settings.last_preserve_language =
                    Some(query.get("preserve_language").map(String::as_str) == Some("true"));
                let incoming = body.get("config").cloned().unwrap_or(Value::Null);
                if profile.is_empty() || profile == "default" {
                    self.config = deep_merge(std::mem::take(&mut self.config), incoming);
                } else {
                    let prev = self
                        .settings
                        .profile_configs
                        .remove(&profile)
                        .unwrap_or_else(|| json!({}));
                    self.settings
                        .profile_configs
                        .insert(profile, deep_merge(prev, incoming));
                }
                Some(ok(json!({"ok": true})))
            }
            ("GET", "/api/config/defaults") => {
                if self.options.no_settings_routes {
                    return None;
                }
                Some(ok(self.settings.default_config()))
            }
            ("GET", "/api/config/schema") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(&profile) {
                    return Some(detail("404 Not Found", &format!("Profile '{profile}' not found")));
                }
                Some(ok(self.settings.config_schema()))
            }
            _ => self
                .rest_settings_models(verb, path, query, body, &profile)
                .or_else(|| self.rest_settings_profiles(verb, path, body))
                .or_else(|| self.rest_settings_cron(verb, path, query, body, &profile))
                .or_else(|| self.rest_settings_memory_delegation(verb, path, body, &profile))
                .or_else(|| {
                    self.rest_settings_messaging_webhooks(verb, path, body, &profile)
                }),
        }
    }
}
