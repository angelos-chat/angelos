//! Messaging platforms, Team Relay links, Telegram QR onboarding & DM pairing connector
//! (`hermes_cli/web_routers/messaging.py`, `hermes_cli/web_routers/messaging_relay.py`,
//! `hermes_cli/web_routers/ops.py:84-157`, `apps/desktop/src/api/messaging.ts`,
//! `apps/desktop/src/app/messaging/{index,allowlist-field,relay-link,telegram-qr-setup}.tsx`).

use std::collections::HashSet;
use std::fmt;

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::http::path_segment;
use crate::protocol::{opt_str_field, str_field};
use crate::settings::{
    bool_field, clean_profile, is_redacted_credential_preview, map_old_gateway_error,
    parse_credential_preview, query_url, safe_external_browser_url,
};

// MARK: - UniFFI Types

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct MessagingEnvVarInfo {
    pub key: String,
    pub label: String,
    pub description: String,
    /// Validated `http`/`https` documentation link when present (`index.tsx:1119`).
    pub url: Option<String>,
    pub required: bool,
    pub advanced: bool,
    pub is_password: bool,
    pub is_list: bool,
    pub is_set: bool,
    /// Current non-secret value (e.g. comma-separated allowlist). Always forced `""` when `is_password`.
    pub value: String,
    /// Display-only redacted credential preview when `is_set` (`redacted_value` / masked `value`).
    pub redacted_preview: Option<String>,
}

impl fmt::Debug for MessagingEnvVarInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessagingEnvVarInfo")
            .field("key", &self.key)
            .field("required", &self.required)
            .field("is_password", &self.is_password)
            .field("is_set", &self.is_set)
            .field("value", &if self.is_password { "<redacted>" } else { self.value.as_str() })
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingPlatformInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Validated `http`/`https` setup guide link (`Owner Decision 4`).
    pub docs_url: Option<String>,
    pub enabled: bool,
    pub configured: bool,
    pub gateway_running: bool,
    pub state: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub ingress_url: Option<String>,
    pub supports_pairing: bool,
    /// Team Relay's shared bot carries this platform: setup is linking an account to it
    /// (`messaging.py:303`, desktop `index.tsx:840`).
    pub relay_fronted: bool,
    pub env_vars: Vec<MessagingEnvVarInfo>,
}

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct MessagingPlatformEnvUpdate {
    pub key: String,
    pub value: String,
}

impl fmt::Debug for MessagingPlatformEnvUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessagingPlatformEnvUpdate")
            .field("key", &self.key)
            .field("value", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingPlatformUpdateResult {
    pub ok: bool,
    pub platform: String,
    pub hot_served: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingPlatformTestResult {
    pub ok: bool,
    pub state: String,
    pub message: String,
    /// `open`, `allowlist`, `pairing`, `deny_all`, or `None` (`messaging.py:1206-1290`).
    pub auth_posture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RelayLinkedAccount {
    pub platform: String,
    pub platform_user_id: String,
    pub display_name: Option<String>,
    pub username: Option<String>,
    pub linked_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RelayPlatformLinks {
    pub platform: String,
    pub bot_url: Option<String>,
    pub accounts: Vec<RelayLinkedAccount>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RelayLinksState {
    pub managed_by: Option<String>,
    /// Validated external portal URL when `managed_by == Some("portal")` (`relay-link.test.tsx:72`).
    pub portal_url: Option<String>,
    pub platforms: Vec<RelayPlatformLinks>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RelayLinkCode {
    pub code: String,
    pub command: String,
    pub bot_url: Option<String>,
    pub expires_at: String,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RelayLinkCodeState {
    pub code: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TelegramOnboardingStart {
    pub pairing_id: String,
    pub qr_payload: String,
    pub deep_link: Option<String>,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TelegramOnboardingStatus {
    pub status: String,
    pub bot_username: Option<String>,
    pub owner_user_id: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TelegramOnboardingApplyOutcome {
    pub ok: bool,
    pub bot_username: Option<String>,
    pub needs_restart: bool,
    pub hot_served: bool,
    pub restart_started: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PairingUser {
    pub platform: String,
    pub user_id: String,
    /// Populated only for `pending` requests (`approve` identifies rows by `request_id`, never code).
    pub request_id: Option<String>,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub created_at: Option<String>,
    pub approved_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PairingState {
    pub pending: Vec<PairingUser>,
    pub approved: Vec<PairingUser>,
}

// MARK: - Pure Validation & Allowlist Helpers

/// Matches `TELEGRAM_USER_ID_RE = /^\d{3,20}$/` (`telegram-qr-setup.tsx:24`).
#[uniffi::export]
pub fn validate_telegram_user_id(raw: String) -> bool {
    let t = raw.trim();
    (3..=20).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit())
}

/// Split comma- or newline-separated allowlist entries (`allowlist-field.tsx:25`).
#[uniffi::export]
pub fn split_allowlist_entries(raw: String) -> Vec<String> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Deduplicate & join non-empty allowlist entries (`allowlist-field.tsx:35`).
#[uniffi::export]
pub fn join_allowlist_entries(entries: Vec<String>) -> String {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let t = entry.trim();
        if !t.is_empty() && seen.insert(t.to_owned()) {
            out.push(t.to_owned());
        }
    }
    out.join(",")
}

/// `true` when polling `GET /api/messaging/telegram/onboarding/{id}` hit terminal HTTP 410
/// (`telegram-qr-setup.tsx:29-33`).
#[uniffi::export]
pub fn is_telegram_onboarding_expired_error(message: String) -> bool {
    let lower = message.to_ascii_lowercase();
    message.contains("410")
        || lower.contains("expired")
        || lower.contains("claimed")
        || lower.contains("gone")
}

// MARK: - JSON Parsers

fn parse_env_var(v: &Value) -> Option<MessagingEnvVarInfo> {
    let key = str_field(v, "key");
    if key.is_empty() {
        return None;
    }
    let is_password = bool_field(v, "is_password") || bool_field(v, "password");
    let is_list = bool_field(v, "is_list");
    let is_set = bool_field(v, "is_set");
    let raw_redacted = opt_str_field(v, "redacted_value").or_else(|| {
        if is_password {
            opt_str_field(v, "value")
        } else {
            None
        }
    });
    let redacted_preview = raw_redacted
        .as_deref()
        .and_then(|s| parse_credential_preview(Some(s)))
        .filter(|_| is_set);

    let value = if is_password {
        // Password/token env values must never flow back through read responses (Owner Decision 3).
        String::new()
    } else {
        opt_str_field(v, "value")
            .filter(|s| !is_redacted_credential_preview(s))
            .unwrap_or_default()
    };

    Some(MessagingEnvVarInfo {
        key: key.clone(),
        label: opt_str_field(v, "label").unwrap_or(key),
        description: str_field(v, "description"),
        url: opt_str_field(v, "url").and_then(safe_external_browser_url),
        required: bool_field(v, "required"),
        advanced: bool_field(v, "advanced"),
        is_password,
        is_list,
        is_set,
        value,
        redacted_preview,
    })
}

fn parse_platform(v: &Value) -> Option<MessagingPlatformInfo> {
    let id = str_field(v, "id");
    if id.is_empty() {
        return None;
    }
    let env_vars = v
        .get("env_vars")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_env_var).collect())
        .unwrap_or_default();

    Some(MessagingPlatformInfo {
        id: id.clone(),
        name: opt_str_field(v, "name").unwrap_or(id),
        description: str_field(v, "description"),
        docs_url: opt_str_field(v, "docs_url").and_then(safe_external_browser_url),
        enabled: bool_field(v, "enabled"),
        configured: bool_field(v, "configured"),
        gateway_running: bool_field(v, "gateway_running"),
        state: opt_str_field(v, "state").unwrap_or_else(|| "disabled".into()),
        error_code: opt_str_field(v, "error_code").filter(|s| !s.is_empty()),
        error_message: opt_str_field(v, "error_message").filter(|s| !s.is_empty()),
        ingress_url: opt_str_field(v, "ingress_url").filter(|s| !s.is_empty()),
        supports_pairing: v
            .get("supports_pairing")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        relay_fronted: bool_field(v, "relay_fronted"),
        env_vars,
    })
}

fn parse_relay_account(v: &Value, fallback_platform: &str) -> Option<RelayLinkedAccount> {
    let platform_user_id = opt_str_field(v, "platform_user_id")
        .or_else(|| opt_str_field(v, "platformUserId"))
        .filter(|s| !s.is_empty())?;
    let platform = opt_str_field(v, "platform")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_platform.to_owned());
    Some(RelayLinkedAccount {
        platform,
        platform_user_id,
        display_name: opt_str_field(v, "display_name").or_else(|| opt_str_field(v, "displayName")),
        username: opt_str_field(v, "username"),
        linked_at: opt_str_field(v, "linked_at").or_else(|| opt_str_field(v, "linkedAt")),
    })
}

fn parse_relay_links(v: &Value) -> RelayLinksState {
    let managed_by = opt_str_field(v, "managed_by").filter(|s| !s.is_empty());
    let portal_url = opt_str_field(v, "portal_url").and_then(safe_external_browser_url);
    let platforms = v
        .get("platforms")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|p| {
                    let platform = str_field(p, "platform");
                    if platform.is_empty() {
                        return None;
                    }
                    let bot_url = opt_str_field(p, "bot_url").and_then(safe_external_browser_url);
                    let accounts = p
                        .get("accounts")
                        .and_then(Value::as_array)
                        .map(|rows| {
                            rows.iter()
                                .filter_map(|r| parse_relay_account(r, &platform))
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(RelayPlatformLinks {
                        platform,
                        bot_url,
                        accounts,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    RelayLinksState {
        managed_by,
        portal_url,
        platforms,
    }
}

fn parse_pairing_user(v: &Value) -> Option<PairingUser> {
    let platform = str_field(v, "platform");
    let user_id = str_field(v, "user_id");
    if platform.is_empty() || user_id.is_empty() {
        return None;
    }
    Some(PairingUser {
        platform,
        user_id,
        request_id: opt_str_field(v, "request_id").filter(|s| !s.is_empty()),
        username: opt_str_field(v, "username").filter(|s| !s.is_empty()),
        display_name: opt_str_field(v, "display_name").filter(|s| !s.is_empty()),
        created_at: opt_str_field(v, "created_at").filter(|s| !s.is_empty()),
        approved_at: opt_str_field(v, "approved_at").filter(|s| !s.is_empty()),
    })
}

fn map_platform_error(feature: &str, platform_id: &str, err: HermesError) -> HermesError {
    if matches!(
        &err,
        HermesError::Rpc { code: 404, message }
            if message.to_ascii_lowercase().contains(&platform_id.to_ascii_lowercase())
                || message.to_ascii_lowercase().contains("unknown platform")
    ) {
        err
    } else {
        map_old_gateway_error(feature, err)
    }
}

// MARK: - HermesClient Messaging, Relay, Onboarding & Pairing

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// List messaging platforms & their setup state (`GET /api/messaging/platforms`, `messaging.py:987`).
    pub async fn messaging_platforms_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<MessagingPlatformInfo>> {
        let url = query_url("/api/messaging/platforms", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("inspect messaging platforms", e))?;
        Ok(v.get("platforms")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_platform).collect())
            .unwrap_or_default())
    }

    /// Update enablement, env vars, or cleared env keys for a messaging platform
    /// (`PUT /api/messaging/platforms/{platform_id}`, `messaging.py:1046`).
    /// Secret env values are NEVER logged (`Owner Decision 3`) and redacted previews are refused locally.
    pub async fn messaging_platform_update(
        &self,
        gateway_id: String,
        platform_id: String,
        profile: Option<String>,
        enabled: Option<bool>,
        env: Vec<MessagingPlatformEnvUpdate>,
        clear_env: Vec<String>,
    ) -> Result<MessagingPlatformUpdateResult> {
        let seg = path_segment(&platform_id)?;
        let mut body = Map::new();
        if let Some(flag) = enabled {
            body.insert("enabled".into(), Value::Bool(flag));
        }
        let mut env_map = Map::new();
        let mut key_names = Vec::new();
        for entry in env {
            let key = entry.key.trim().to_owned();
            if key.is_empty() {
                continue;
            }
            let val = entry.value.trim().to_owned();
            if val.is_empty() {
                continue;
            }
            if is_redacted_credential_preview(&val) {
                return Err(HermesError::InvalidConfig {
                    message: format!("Refused to send redacted placeholder back for '{key}'."),
                });
            }
            key_names.push(key.clone());
            env_map.insert(key, Value::String(val));
        }
        if !env_map.is_empty() {
            body.insert("env".into(), Value::Object(env_map));
        }
        let clean_clears: Vec<String> = clear_env
            .into_iter()
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .collect();
        if !clean_clears.is_empty() {
            body.insert(
                "clear_env".into(),
                Value::Array(clean_clears.iter().cloned().map(Value::String).collect()),
            );
        }
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }

        key_names.sort_unstable();
        tracing::debug!(
            platform = %platform_id,
            enabled = ?enabled,
            env_keys = ?key_names,
            cleared_keys = ?clean_clears,
            "updating messaging platform config"
        );

        let path = format!("/api/messaging/platforms/{seg}");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "PUT",
                &url,
                profile.as_deref(),
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_platform_error("update messaging platform", &platform_id, e))?;

        Ok(MessagingPlatformUpdateResult {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            platform: opt_str_field(&v, "platform").unwrap_or(platform_id),
            hot_served: bool_field(&v, "hot_served"),
        })
    }

    /// Test a configured platform connection & inspect authorization posture
    /// (`POST /api/messaging/platforms/{id}/test`, `messaging.py:1252`).
    pub async fn messaging_platform_test(
        &self,
        gateway_id: String,
        platform_id: String,
        profile: Option<String>,
    ) -> Result<MessagingPlatformTestResult> {
        let seg = path_segment(&platform_id)?;
        let path = format!("/api/messaging/platforms/{seg}/test");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "POST", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_platform_error("test messaging platform", &platform_id, e))?;

        Ok(MessagingPlatformTestResult {
            ok: bool_field(&v, "ok"),
            state: opt_str_field(&v, "state").unwrap_or_else(|| "unknown".into()),
            message: str_field(&v, "message"),
            auth_posture: opt_str_field(&v, "auth_posture").filter(|s| !s.is_empty()),
        })
    }

    /// Fetch Team Relay account links (`GET /api/messaging/relay`, `messaging_relay.py`).
    pub async fn messaging_relay_links(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<RelayLinksState> {
        let url = query_url("/api/messaging/relay", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("inspect Team Relay links", e))?;
        Ok(parse_relay_links(&v))
    }

    /// Mint a one-time `/link <code>` for a Team Relay platform (`POST /api/messaging/relay/{platform}/link`).
    pub async fn messaging_relay_request_link(
        &self,
        gateway_id: String,
        platform: String,
        profile: Option<String>,
    ) -> Result<RelayLinkCode> {
        let seg = path_segment(&platform)?;
        let path = format!("/api/messaging/relay/{seg}/link");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "POST", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("create Team Relay link code", e))?;

        Ok(RelayLinkCode {
            code: str_field(&v, "code"),
            command: str_field(&v, "command"),
            bot_url: opt_str_field(&v, "bot_url").and_then(safe_external_browser_url),
            expires_at: str_field(&v, "expires_at"),
            platform: opt_str_field(&v, "platform").filter(|s| !s.is_empty()),
        })
    }

    /// Poll a Team Relay link code state (`GET /api/messaging/relay/link/{code}`).
    pub async fn messaging_relay_link_state(
        &self,
        gateway_id: String,
        code: String,
        profile: Option<String>,
    ) -> Result<RelayLinkCodeState> {
        let seg = path_segment(&code)?;
        let path = format!("/api/messaging/relay/link/{seg}");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("check Team Relay link status", e))?;

        Ok(RelayLinkCodeState {
            code: opt_str_field(&v, "code").unwrap_or(code),
            state: opt_str_field(&v, "state").unwrap_or_else(|| "pending".into()),
        })
    }

    /// Remove a Team Relay linked account (`DELETE /api/messaging/relay/{platform}/accounts/{user_id}`).
    pub async fn messaging_relay_unlink(
        &self,
        gateway_id: String,
        platform: String,
        platform_user_id: String,
        profile: Option<String>,
    ) -> Result<bool> {
        let p_seg = path_segment(&platform)?;
        let u_seg = path_segment(&platform_user_id)?;
        let path = format!("/api/messaging/relay/{p_seg}/accounts/{u_seg}");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "DELETE", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("unlink Team Relay account", e))?;
        Ok(v.get("unlinked").and_then(Value::as_bool).unwrap_or(true))
    }

    /// Start Telegram QR bot onboarding (`POST /api/messaging/telegram/onboarding/start`, `messaging.py:875`).
    pub async fn telegram_onboarding_start(
        &self,
        gateway_id: String,
        bot_name: Option<String>,
        profile: Option<String>,
    ) -> Result<TelegramOnboardingStart> {
        let url = query_url(
            "/api/messaging/telegram/onboarding/start",
            profile.as_deref(),
            &[],
        );
        let body = match bot_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => json!({ "bot_name": name }),
            None => json!({}),
        };
        let v = self
            .http(&gateway_id, "POST", &url, profile.as_deref(), Some(body))
            .await
            .map_err(|e| map_old_gateway_error("start Telegram onboarding", e))?;

        Ok(TelegramOnboardingStart {
            pairing_id: str_field(&v, "pairing_id"),
            qr_payload: str_field(&v, "qr_payload"),
            deep_link: opt_str_field(&v, "deep_link").and_then(safe_external_browser_url),
            expires_at: str_field(&v, "expires_at"),
        })
    }

    /// Poll Telegram QR onboarding (`GET /api/messaging/telegram/onboarding/{pairing_id}`, `messaging.py:898`).
    pub async fn telegram_onboarding_status(
        &self,
        gateway_id: String,
        pairing_id: String,
        profile: Option<String>,
    ) -> Result<TelegramOnboardingStatus> {
        let seg = path_segment(&pairing_id)?;
        let path = format!("/api/messaging/telegram/onboarding/{seg}");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("poll Telegram onboarding", e))?;

        Ok(TelegramOnboardingStatus {
            status: opt_str_field(&v, "status").unwrap_or_else(|| "pending".into()),
            bot_username: opt_str_field(&v, "bot_username").filter(|s| !s.is_empty()),
            owner_user_id: opt_str_field(&v, "owner_user_id").filter(|s| !s.is_empty()),
            error_message: opt_str_field(&v, "error_message").filter(|s| !s.is_empty()),
        })
    }

    /// Save token & numeric allowlist IDs from Telegram QR onboarding
    /// (`POST /api/messaging/telegram/onboarding/{pairing_id}/apply`, `messaging.py:937`).
    pub async fn telegram_onboarding_apply(
        &self,
        gateway_id: String,
        pairing_id: String,
        allowed_user_ids: Vec<String>,
        profile: Option<String>,
    ) -> Result<TelegramOnboardingApplyOutcome> {
        let seg = path_segment(&pairing_id)?;
        let cleaned_ids: Vec<String> = allowed_user_ids
            .into_iter()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .collect();
        if cleaned_ids.is_empty()
            || cleaned_ids
                .iter()
                .any(|id| !validate_telegram_user_id(id.clone()))
        {
            return Err(HermesError::InvalidConfig {
                message: "At least one numeric Telegram user ID (3–20 digits) is required.".into(),
            });
        }
        let mut body = Map::new();
        body.insert(
            "allowed_user_ids".into(),
            Value::Array(cleaned_ids.into_iter().map(Value::String).collect()),
        );
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }
        let path = format!("/api/messaging/telegram/onboarding/{seg}/apply");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "POST",
                &url,
                profile.as_deref(),
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_old_gateway_error("apply Telegram onboarding", e))?;

        Ok(TelegramOnboardingApplyOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            bot_username: opt_str_field(&v, "bot_username").filter(|s| !s.is_empty()),
            needs_restart: bool_field(&v, "needs_restart"),
            hot_served: bool_field(&v, "hot_served"),
            restart_started: bool_field(&v, "restart_started"),
        })
    }

    /// Cancel an in-flight Telegram QR onboarding pairing (`DELETE /api/messaging/telegram/onboarding/{id}`).
    pub async fn telegram_onboarding_cancel(
        &self,
        gateway_id: String,
        pairing_id: String,
        profile: Option<String>,
    ) -> Result<bool> {
        let seg = path_segment(&pairing_id)?;
        let path = format!("/api/messaging/telegram/onboarding/{seg}");
        let url = query_url(&path, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "DELETE", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("cancel Telegram onboarding", e))?;
        Ok(v.get("ok").and_then(Value::as_bool).unwrap_or(true))
    }

    /// List pending & approved DM pairing rows (`GET /api/pairing`, `ops.py:84`).
    pub async fn pairing_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<PairingState> {
        let url = query_url("/api/pairing", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("inspect DM pairing", e))?;

        let pending = v
            .get("pending")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_pairing_user).collect())
            .unwrap_or_default();
        let approved = v
            .get("approved")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_pairing_user).collect())
            .unwrap_or_default();

        Ok(PairingState { pending, approved })
    }

    /// Approve a pending DM pairing request by `request_id` (`POST /api/pairing/approve`, `ops.py:91`).
    /// Never takes/sends pairing codes; preserves HTTP 429 lockout errors (`index.tsx:526`).
    pub async fn pairing_approve(
        &self,
        gateway_id: String,
        platform: String,
        request_id: String,
        profile: Option<String>,
    ) -> Result<Option<PairingUser>> {
        let mut body = Map::new();
        body.insert("platform".into(), Value::String(platform.trim().to_owned()));
        body.insert(
            "request_id".into(),
            Value::String(request_id.trim().to_owned()),
        );
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }
        let url = query_url("/api/pairing/approve", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "POST",
                &url,
                profile.as_deref(),
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_old_gateway_error("approve pairing request", e))?;
        Ok(v.get("user").and_then(parse_pairing_user))
    }

    /// Revoke an approved DM pairing grant (`POST /api/pairing/revoke`, `ops.py:120`).
    pub async fn pairing_revoke(
        &self,
        gateway_id: String,
        platform: String,
        user_id: String,
        profile: Option<String>,
    ) -> Result<bool> {
        let mut body = Map::new();
        body.insert("platform".into(), Value::String(platform.trim().to_owned()));
        body.insert("user_id".into(), Value::String(user_id.trim().to_owned()));
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }
        let url = query_url("/api/pairing/revoke", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "POST",
                &url,
                profile.as_deref(),
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_old_gateway_error("revoke pairing grant", e))?;
        Ok(v.get("ok").and_then(Value::as_bool).unwrap_or(true))
    }

    /// Clear pending DM pairing requests (`POST /api/pairing/clear-pending`, `ops.py:131`).
    pub async fn pairing_clear_pending(
        &self,
        gateway_id: String,
        platform: Option<String>,
        profile: Option<String>,
    ) -> Result<u32> {
        let mut body = Map::new();
        if let Some(plat) = platform.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("platform".into(), Value::String(plat.to_owned()));
        }
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }
        let url = query_url("/api/pairing/clear-pending", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "POST",
                &url,
                profile.as_deref(),
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_old_gateway_error("clear pending pairing requests", e))?;
        Ok(v.get("cleared").and_then(Value::as_u64).unwrap_or(0) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_env_vars_force_empty_value_and_parse_redacted_preview() {
        let p = parse_env_var(&json!({
            "key": "TELEGRAM_BOT_TOKEN",
            "label": "Bot Token",
            "required": true,
            "is_password": true,
            "is_set": true,
            "redacted_value": "«redacted:1234...9999»",
            "value": "raw-should-never-surface"
        }))
        .unwrap();
        assert!(p.value.is_empty());
        assert_eq!(p.redacted_preview.as_deref(), Some("1234...9999"));
        assert!(!format!("{p:?}").contains("raw-should-never-surface"));
    }

    #[test]
    fn allowlist_and_telegram_id_helpers_match_desktop() {
        assert_eq!(
            split_allowlist_entries("123, 456\n789 , ".into()),
            vec!["123", "456", "789"]
        );
        assert_eq!(
            join_allowlist_entries(vec![" 123 ".into(), "456".into(), "123".into()]),
            "123,456"
        );
        assert!(validate_telegram_user_id("123456789".into()));
        assert!(!validate_telegram_user_id("12".into()));
        assert!(!validate_telegram_user_id("abc123".into()));
    }
}
