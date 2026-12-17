//! Fake gateway Messaging Platforms, Team Relay, Telegram QR Onboarding, DM Pairing & Webhooks handlers
//! (`messaging.py:875-1293`, `messaging_relay.py:1-63`, `ops.py:84-295`).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::super::FakeState;
use super::{detail, ok, Rest};

#[derive(Debug, Clone)]
pub struct FakeMessagingPlatform {
    pub id: String,
    pub name: String,
    pub description: String,
    pub docs_url: String,
    pub enabled: bool,
    pub gateway_running: bool,
    pub connected: bool,
    pub ingress_url: Option<String>,
    pub allow_all: bool,
    pub bot_token: Option<String>,
    pub allowed_users: String,
    pub hot_served_on_update: bool,
    pub multiplex_conflict: bool,
    /// Carried by Team Relay's shared bot (`messaging.py:303`).
    pub relay_fronted: bool,
}

#[derive(Debug, Clone)]
pub struct FakePairingRow {
    pub platform: String,
    pub user_id: String,
    pub request_id: String,
    pub username: String,
    pub display_name: String,
}

#[derive(Debug, Clone)]
pub struct FakeWebhookRow {
    pub name: String,
    pub description: String,
    pub events: Vec<String>,
    pub deliver: String,
    pub deliver_only: bool,
    pub prompt: String,
    pub skills: Vec<String>,
    pub enabled: bool,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct FakeMessagingWebhooksProfile {
    pub platforms: Vec<FakeMessagingPlatform>,
    pub pending_pairing: Vec<FakePairingRow>,
    pub approved_pairing: Vec<FakePairingRow>,
    pub pairing_locked_out: bool,
    pub relay_managed_by: Option<String>,
    pub relay_portal_url: Option<String>,
    pub relay_accounts: Vec<(String, String, String)>, // (platform, user_id, display_name)
    pub relay_polls: HashMap<String, u32>,
    pub telegram_onboarding_polls: HashMap<String, u32>,
    pub telegram_onboarding_expired: HashSet<String>,
    pub webhooks_enabled: bool,
    pub webhooks: Vec<FakeWebhookRow>,
}

impl Default for FakeMessagingWebhooksProfile {
    fn default() -> Self {
        Self {
            platforms: vec![
                FakeMessagingPlatform {
                    id: "telegram".into(),
                    name: "Telegram".into(),
                    description: "Telegram Bot API connector".into(),
                    docs_url: "https://docs.example.com/messaging/telegram".into(),
                    enabled: true,
                    gateway_running: true,
                    connected: true,
                    ingress_url: None,
                    allow_all: false,
                    bot_token: Some("123456:InitialSecretToken".into()),
                    allowed_users: "100200300".into(),
                    hot_served_on_update: true,
                    multiplex_conflict: false,
                    relay_fronted: true,
                },
                FakeMessagingPlatform {
                    id: "teams".into(),
                    name: "Microsoft Teams".into(),
                    description: "Teams Bot Framework connector".into(),
                    docs_url: "https://docs.example.com/messaging/teams".into(),
                    enabled: false,
                    gateway_running: true,
                    connected: false,
                    ingress_url: Some("https://gw.example/p/work/teams".into()),
                    allow_all: false,
                    bot_token: None,
                    allowed_users: String::new(),
                    hot_served_on_update: false,
                    multiplex_conflict: false,
                    relay_fronted: false,
                },
            ],
            pending_pairing: vec![FakePairingRow {
                platform: "telegram".into(),
                user_id: "998877".into(),
                request_id: "req-1".into(),
                username: "alice".into(),
                display_name: "Alice".into(),
            }],
            approved_pairing: vec![],
            pairing_locked_out: false,
            relay_managed_by: None,
            relay_portal_url: None,
            relay_accounts: vec![("telegram".into(), "42".into(), "OpsBot".into())],
            relay_polls: HashMap::new(),
            telegram_onboarding_polls: HashMap::new(),
            telegram_onboarding_expired: HashSet::new(),
            webhooks_enabled: false,
            webhooks: vec![FakeWebhookRow {
                name: "ci-notify".into(),
                description: "GitHub status notifications".into(),
                events: vec!["push".into()],
                deliver: "log".into(),
                deliver_only: false,
                prompt: "Summarize CI push event".into(),
                skills: vec!["github".into()],
                enabled: true,
                url: "https://gw.example/webhooks/ci-notify".into(),
            }],
        }
    }
}

fn mask(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= 8 {
        "••••".into()
    } else {
        let p: String = chars.iter().take(4).collect();
        let s: String = chars.iter().skip(chars.len() - 4).collect();
        format!("«redacted:{p}...{s}»")
    }
}

fn platform_json(p: &FakeMessagingPlatform) -> Value {
    let token_key = if p.id == "telegram" {
        "TELEGRAM_BOT_TOKEN"
    } else {
        "TEAMS_APP_PASSWORD"
    };
    let allow_key = if p.id == "telegram" {
        "TELEGRAM_ALLOWED_USERS"
    } else {
        "TEAMS_ALLOWED_USERS"
    };
    let configured = p.bot_token.is_some();
    let state = if !p.enabled {
        "disabled"
    } else if !configured {
        "not_configured"
    } else if !p.gateway_running {
        "pending_restart"
    } else if p.connected {
        "connected"
    } else {
        "pending_restart"
    };
    json!({
        "id": p.id,
        "name": p.name,
        "description": p.description,
        "docs_url": p.docs_url,
        "enabled": p.enabled,
        "configured": configured,
        "gateway_running": p.gateway_running,
        "state": state,
        "ingress_url": p.ingress_url,
        "supports_pairing": true,
        "relay_fronted": p.relay_fronted,
        "env_vars": [
            {
                "key": token_key,
                "label": "Bot Token",
                "description": "Secret token",
                "url": p.docs_url,
                "required": true,
                "advanced": false,
                "is_password": true,
                "is_list": false,
                "is_set": p.bot_token.is_some(),
                "redacted_value": p.bot_token.as_deref().map(mask),
                "value": p.bot_token.as_deref().map(mask).unwrap_or_default()
            },
            {
                "key": allow_key,
                "label": "Allowed Users",
                "description": "Comma-separated user IDs",
                "required": false,
                "advanced": false,
                "is_password": false,
                "is_list": true,
                "is_set": !p.allowed_users.is_empty(),
                "value": p.allowed_users
            }
        ]
    })
}

fn webhook_json(w: &FakeWebhookRow) -> Value {
    json!({
        "name": w.name,
        "description": w.description,
        "events": w.events,
        "deliver": w.deliver,
        "deliver_only": w.deliver_only,
        "prompt": w.prompt,
        "skills": w.skills,
        "enabled": w.enabled,
        "url": w.url,
    })
}

fn body_or_query_profile(body: &Value, fallback: &str) -> String {
    body.get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

impl FakeState {
    pub(super) fn rest_settings_messaging_webhooks(
        &mut self,
        verb: &str,
        path: &str,
        body: &Value,
        profile: &str,
    ) -> Option<Rest> {
        let state_profile = if profile.is_empty() { "default" } else { profile };
        match (verb, path) {
            ("GET", "/api/messaging/platforms") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let list: Vec<Value> = entry.platforms.iter().map(platform_json).collect();
                Some(ok(json!({ "platforms": list })))
            }
            (v, p) if v == "PUT" && p.starts_with("/api/messaging/platforms/") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let plat_id = p.trim_start_matches("/api/messaging/platforms/");
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let Some(plat) = entry.platforms.iter_mut().find(|row| row.id == plat_id) else {
                    return Some(detail("404 Not Found", &format!("Unknown platform '{plat_id}'")));
                };
                if body.get("enabled").and_then(Value::as_bool) == Some(true)
                    && plat.multiplex_conflict
                {
                    return Some(detail(
                        "409 Conflict",
                        &format!("Cannot enable '{plat_id}': gateway.multiplex_profiles conflict"),
                    ));
                }
                if let Some(clears) = body.get("clear_env").and_then(Value::as_array) {
                    for key in clears.iter().filter_map(Value::as_str) {
                        if key.ends_with("_TOKEN") || key.ends_with("_PASSWORD") {
                            plat.bot_token = None;
                            plat.connected = false;
                        } else if key.ends_with("_ALLOWED_USERS") {
                            plat.allowed_users.clear();
                        }
                    }
                }
                if let Some(env_obj) = body.get("env").and_then(Value::as_object) {
                    for (k, val) in env_obj {
                        let raw = val.as_str().unwrap_or("");
                        if raw.starts_with("«redacted") || raw == "***" {
                            return Some(detail("400 Bad Request", "Refused redacted credential"));
                        }
                        if k.ends_with("_TOKEN") || k.ends_with("_PASSWORD") {
                            plat.bot_token = Some(raw.to_owned());
                            plat.connected = plat.enabled;
                        } else if k.ends_with("_ALLOWED_USERS") {
                            plat.allowed_users = raw.to_owned();
                        }
                    }
                }
                if let Some(flag) = body.get("enabled").and_then(Value::as_bool) {
                    plat.enabled = flag;
                    plat.connected = flag && plat.bot_token.is_some();
                }
                Some(ok(json!({
                    "ok": true,
                    "platform": plat_id,
                    "hot_served": plat.hot_served_on_update
                })))
            }
            ("POST", p)
                if p.starts_with("/api/messaging/platforms/") && p.ends_with("/test") =>
            {
                if self.options.no_settings_routes {
                    return None;
                }
                let plat_id = p
                    .trim_start_matches("/api/messaging/platforms/")
                    .trim_end_matches("/test");
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let approved_count = entry
                    .approved_pairing
                    .iter()
                    .filter(|r| r.platform == plat_id)
                    .count();
                let Some(plat) = entry.platforms.iter().find(|row| row.id == plat_id) else {
                    return Some(detail("404 Not Found", &format!("Unknown platform '{plat_id}'")));
                };
                if !plat.enabled {
                    return Some(ok(json!({
                        "ok": false,
                        "state": "disabled",
                        "message": format!("{} is disabled.", plat.name)
                    })));
                }
                if plat.bot_token.is_none() {
                    return Some(ok(json!({
                        "ok": false,
                        "state": "not_configured",
                        "message": "Missing required setup."
                    })));
                }
                if !plat.gateway_running {
                    return Some(ok(json!({
                        "ok": false,
                        "state": "pending_restart",
                        "message": "Gateway is not running."
                    })));
                }
                let (posture, msg) = if plat.allow_all {
                    ("open", format!("{} is open.", plat.name))
                } else if !plat.allowed_users.trim().is_empty() {
                    ("allowlist", "Connected. Users allowlisted.".to_owned())
                } else if approved_count > 0 {
                    ("pairing", format!("Connected. {approved_count} user(s) paired."))
                } else {
                    ("deny_all", format!("{} is connected, but no users are authorized yet.", plat.name))
                };
                Some(ok(json!({
                    "ok": true,
                    "state": "connected",
                    "message": msg,
                    "auth_posture": posture
                })))
            }
            ("GET", "/api/messaging/relay") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let accounts: Vec<Value> = entry
                    .relay_accounts
                    .iter()
                    .map(|(plat, uid, disp)| {
                        json!({
                            "platform": plat,
                            "platform_user_id": uid,
                            "display_name": disp
                        })
                    })
                    .collect();
                Some(ok(json!({
                    "managed_by": entry.relay_managed_by,
                    "portal_url": entry.relay_portal_url,
                    "platforms": [{
                        "platform": "telegram",
                        "bot_url": "https://t.me/HermesTeamRelayBot",
                        "accounts": accounts
                    }]
                })))
            }
            ("POST", p)
                if p.starts_with("/api/messaging/relay/") && p.ends_with("/link") =>
            {
                if self.options.no_settings_routes {
                    return None;
                }
                let plat = p
                    .trim_start_matches("/api/messaging/relay/")
                    .trim_end_matches("/link");
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let code = "AB12CD".to_owned();
                entry.relay_polls.insert(code.clone(), 0);
                Some(ok(json!({
                    "code": code,
                    "command": "/link AB12CD",
                    "bot_url": "https://t.me/HermesTeamRelayBot?start=AB12CD",
                    "expires_at": "2099-01-01T00:00:00Z",
                    "platform": plat
                })))
            }
            ("GET", p) if p.starts_with("/api/messaging/relay/link/") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let code = p.trim_start_matches("/api/messaging/relay/link/");
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let count = entry.relay_polls.entry(code.to_owned()).or_insert(0);
                *count += 1;
                if *count >= 2 {
                    if !entry.relay_accounts.iter().any(|(_, uid, _)| uid == "777") {
                        entry
                            .relay_accounts
                            .push(("telegram".into(), "777".into(), "Ada".into()));
                    }
                    Some(ok(json!({ "code": code, "state": "inactive" })))
                } else {
                    Some(ok(json!({ "code": code, "state": "pending" })))
                }
            }
            ("DELETE", p)
                if p.starts_with("/api/messaging/relay/") && p.contains("/accounts/") =>
            {
                if self.options.no_settings_routes {
                    return None;
                }
                let rest = p.trim_start_matches("/api/messaging/relay/");
                if let Some((plat, uid)) = rest.split_once("/accounts/") {
                    let entry = self
                        .settings
                        .messaging_profiles
                        .entry(state_profile.to_owned())
                        .or_default();
                    entry
                        .relay_accounts
                        .retain(|(rp, ruid, _)| !(rp == plat && ruid == uid));
                    return Some(ok(json!({ "unlinked": true })));
                }
                Some(detail("404 Not Found", "Account not found"))
            }
            ("POST", "/api/messaging/telegram/onboarding/start") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let pairing_id = "tg-pair-1".to_owned();
                entry.telegram_onboarding_polls.insert(pairing_id.clone(), 0);
                Some(ok(json!({
                    "pairing_id": pairing_id,
                    "qr_payload": "https://t.me/NousSetupBot?start=tg-pair-1",
                    "deep_link": "https://t.me/NousSetupBot?start=tg-pair-1",
                    "expires_at": "2099-01-01T00:00:00Z"
                })))
            }
            ("GET", p) if p.starts_with("/api/messaging/telegram/onboarding/") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let id = p.trim_start_matches("/api/messaging/telegram/onboarding/");
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                if entry.telegram_onboarding_expired.contains(id) {
                    return Some(detail("410 Gone", "Pairing expired or already claimed"));
                }
                let count = entry.telegram_onboarding_polls.entry(id.to_owned()).or_insert(0);
                *count += 1;
                if *count >= 2 {
                    Some(ok(json!({
                        "status": "ready",
                        "bot_username": "hermes_demo_bot",
                        "owner_user_id": "555666777"
                    })))
                } else {
                    Some(ok(json!({ "status": "waiting" })))
                }
            }
            ("POST", p)
                if p.starts_with("/api/messaging/telegram/onboarding/") && p.ends_with("/apply") =>
            {
                if self.options.no_settings_routes {
                    return None;
                }
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let ids: Vec<String> = body
                    .get("allowed_user_ids")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(tg) = entry.platforms.iter_mut().find(|r| r.id == "telegram") {
                    tg.enabled = true;
                    tg.bot_token = Some("999999:NewOnboardedBotSecret".into());
                    tg.allowed_users = ids.join(",");
                }
                Some(ok(json!({
                    "ok": true,
                    "bot_username": "hermes_demo_bot",
                    "needs_restart": true,
                    "hot_served": false,
                    "restart_started": false
                })))
            }
            ("DELETE", p) if p.starts_with("/api/messaging/telegram/onboarding/") => {
                if self.options.no_settings_routes {
                    return None;
                }
                Some(ok(json!({ "ok": true })))
            }
            ("GET", "/api/pairing") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let pending: Vec<Value> = entry
                    .pending_pairing
                    .iter()
                    .map(|r| {
                        json!({
                            "platform": r.platform,
                            "user_id": r.user_id,
                            "request_id": r.request_id,
                            "username": r.username,
                            "display_name": r.display_name,
                            "created_at": "2026-11-13T08:00:00Z"
                        })
                    })
                    .collect();
                let approved: Vec<Value> = entry
                    .approved_pairing
                    .iter()
                    .map(|r| {
                        json!({
                            "platform": r.platform,
                            "user_id": r.user_id,
                            "username": r.username,
                            "display_name": r.display_name,
                            "approved_at": "2026-11-13T08:05:00Z"
                        })
                    })
                    .collect();
                Some(ok(json!({ "pending": pending, "approved": approved })))
            }
            ("POST", "/api/pairing/approve") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                if entry.pairing_locked_out {
                    return Some(detail(
                        "429 Too Many Requests",
                        "Too many failed attempts. Wait before retrying.",
                    ));
                }
                let plat = body.get("platform").and_then(Value::as_str).unwrap_or("");
                let req_id = body.get("request_id").and_then(Value::as_str).unwrap_or("");
                if let Some(pos) = entry
                    .pending_pairing
                    .iter()
                    .position(|r| r.platform == plat && r.request_id == req_id)
                {
                    let row = entry.pending_pairing.remove(pos);
                    entry.approved_pairing.push(row.clone());
                    return Some(ok(json!({
                        "ok": true,
                        "user": {
                            "platform": row.platform,
                            "user_id": row.user_id,
                            "username": row.username,
                            "display_name": row.display_name,
                            "approved_at": "2026-11-13T09:00:00Z"
                        }
                    })));
                }
                Some(detail("404 Not Found", "Pending pairing request not found"))
            }
            ("POST", "/api/pairing/revoke") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let plat = body.get("platform").and_then(Value::as_str).unwrap_or("");
                let uid = body.get("user_id").and_then(Value::as_str).unwrap_or("");
                entry
                    .approved_pairing
                    .retain(|r| !(r.platform == plat && r.user_id == uid));
                Some(ok(json!({ "ok": true })))
            }
            ("POST", "/api/pairing/clear-pending") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let filter_plat = body.get("platform").and_then(Value::as_str);
                let before = entry.pending_pairing.len();
                match filter_plat {
                    Some(p) if !p.is_empty() => entry.pending_pairing.retain(|r| r.platform != p),
                    _ => entry.pending_pairing.clear(),
                }
                let cleared = before - entry.pending_pairing.len();
                Some(ok(json!({ "ok": true, "cleared": cleared })))
            }
            ("GET", "/api/webhooks") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(state_profile.to_owned())
                    .or_default();
                let subs: Vec<Value> = entry.webhooks.iter().map(webhook_json).collect();
                Some(ok(json!({
                    "enabled": entry.webhooks_enabled,
                    "subscriptions": subs
                })))
            }
            ("POST", "/api/webhooks/enable") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                entry.webhooks_enabled = true;
                Some(ok(json!({
                    "ok": true,
                    "enabled": true,
                    "hot_reloaded": false,
                    "needs_restart": true
                })))
            }
            ("POST", "/api/webhooks") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let name = body
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("hook")
                    .to_owned();
                if entry.webhooks.iter().any(|w| w.name == name) {
                    return Some(detail("409 Conflict", "Webhook already exists"));
                }
                let str_vec = |k: &str| {
                    body.get(k)
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                };
                let row = FakeWebhookRow {
                    name: name.clone(),
                    description: body
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    events: str_vec("events"),
                    deliver: body
                        .get("deliver")
                        .and_then(Value::as_str)
                        .unwrap_or("log")
                        .to_owned(),
                    deliver_only: body
                        .get("deliver_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    prompt: body
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    skills: str_vec("skills"),
                    enabled: true,
                    url: format!("https://gw.example/webhooks/{name}"),
                };
                entry.webhooks.push(row.clone());
                let mut obj = match webhook_json(&row) {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                obj.insert(
                    "secret".into(),
                    Value::String("whsec_created_once_secret_987".into()),
                );
                Some(ok(Value::Object(obj)))
            }
            ("PUT", p) if p.starts_with("/api/webhooks/") && p.ends_with("/enabled") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let name = p
                    .trim_start_matches("/api/webhooks/")
                    .trim_end_matches("/enabled");
                let target_profile = body_or_query_profile(body, state_profile);
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let Some(row) = entry.webhooks.iter_mut().find(|w| w.name == name) else {
                    return Some(detail("404 Not Found", &format!("Webhook '{name}' not found")));
                };
                row.enabled = body
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(row.enabled);
                Some(ok(json!({ "ok": true })))
            }
            ("DELETE", p) if p.starts_with("/api/webhooks/") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let name = p.trim_start_matches("/api/webhooks/");
                let target_profile = state_profile.to_owned();
                let entry = self
                    .settings
                    .messaging_profiles
                    .entry(target_profile)
                    .or_default();
                let before = entry.webhooks.len();
                entry.webhooks.retain(|w| w.name != name);
                if entry.webhooks.len() == before {
                    return Some(detail("404 Not Found", &format!("Webhook '{name}' not found")));
                }
                Some(ok(json!({ "ok": true })))
            }
            _ => None,
        }
    }
}
