//! Settings and Admin connector modules (Batch 8).
//!
//! Strictly a connector to existing Hermes gateway RPC methods and REST `/api/*`
//! routes: never runs gateway logic locally, never stores secrets to disk or
//! logs them, and maps missing endpoints (`-32601` or HTTP `404` on an
//! unregistered route) to clear "gateway is too old" errors.

use std::borrow::Cow;

use serde_json::Value;

use crate::error::HermesError;

pub mod billing;
pub mod config;
pub mod credentials;
pub mod cron_manage;
pub mod delegation;
pub mod memory;
pub mod messaging;
pub mod models;
pub mod profiles;
pub mod vault;
pub mod webhooks;
pub use billing::*;
pub use config::*;
pub use credentials::*;
pub use cron_manage::*;
pub use delegation::*;
pub use memory::*;
pub use messaging::*;
pub use models::*;
pub use profiles::*;
pub use vault::*;
pub use webhooks::*;

pub(crate) fn bool_field(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Encode a REST path with an optional `profile` query parameter and additional query pairs.
/// Always uses `form_urlencoded` so user/profile names cannot inject query parameters or
/// escape `/api/` (`http::resolve` validates the resulting path as well).
pub(crate) fn query_url(path: &str, profile: Option<&str>, extra: &[(&str, &str)]) -> String {
    let profile = profile.map(str::trim).filter(|p| !p.is_empty());
    if profile.is_none() && extra.is_empty() {
        return path.to_owned();
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for &(k, v) in extra {
        ser.append_pair(k, v);
    }
    if let Some(p) = profile {
        ser.append_pair("profile", p);
    }
    let q = ser.finish();
    if q.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{q}")
    }
}

/// Normalize optional `profile` string (empty/whitespace becomes `"default"`).
pub(crate) fn effective_profile(profile: Option<&str>) -> String {
    match profile.map(str::trim) {
        Some(p) if !p.is_empty() => p.to_owned(),
        _ => "default".to_owned(),
    }
}

/// Optional `profile` string only when non-empty.
pub(crate) fn clean_profile(profile: Option<&str>) -> Option<&str> {
    profile.map(str::trim).filter(|p| !p.is_empty())
}

/// Returns `true` when `err` indicates the gateway predates an RPC method (`-32601`)
/// or an unregistered REST endpoint (`HTTP 404` with `"Not Found"`, `"Plugin not found"`,
/// or `"No such API endpoint…"`). Resource-level 404s like `"Profile 'work' not found"` or
/// `"task t_1 not found"` return `false`.
pub(crate) fn is_missing_endpoint(err: &HermesError) -> bool {
    match err {
        HermesError::Rpc { code: -32601, .. } => true,
        HermesError::Rpc { code: 404, message } => {
            let lower = message.trim().to_ascii_lowercase();
            matches!(lower.as_str(), "" | "not found" | "plugin not found")
                || lower.starts_with("no such api endpoint")
        }
        _ => false,
    }
}

/// Map `-32601` or route-missing 404 to an explicit "gateway is too old" `Unavailable` error.
pub(crate) fn map_old_gateway_error(feature: &str, err: HermesError) -> HermesError {
    if is_missing_endpoint(&err) {
        HermesError::Unavailable {
            message: format!("This gateway is too old to {feature}."),
        }
    } else {
        err
    }
}

/// Desktop's `redactedValue` (`apps/desktop/src/app/settings/helpers.ts:28`).
pub fn mask_secret_preview(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= 8 {
        "••••".to_owned()
    } else {
        let prefix: String = chars.iter().take(4).collect();
        let suffix: String = chars.iter().skip(chars.len() - 4).collect();
        format!("{prefix}...{suffix}")
    }
}

/// Parse desktop's redacted credential sentinel (`«redacted:...»` or plain mask)
/// (`apps/desktop/src/app/settings/helpers.ts:33-41` `credentialPreview`).
pub fn parse_credential_preview(raw: Option<&str>) -> Option<String> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty())?;
    if !trimmed.starts_with("«redacted") {
        return Some(trimmed.to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("«redacted:") {
        if let Some(inner) = rest.strip_suffix('»') {
            let inner = inner.trim();
            if !inner.is_empty() {
                return Some(inner.to_owned());
            }
        }
    }
    Some("••••••••".to_owned())
}

/// Mirror upstream `_common.is_redacted_credential_preview`: matches `«redacted…`, `***`, or `xxxx...yyyy`.
pub fn is_redacted_credential_preview(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.starts_with("«redacted") || trimmed == "***" || trimmed == "••••" || trimmed == "••••••••" {
        return true;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    chars.len() == 11 && chars[4] == '.' && chars[5] == '.' && chars[6] == '.'
}

/// True for a redacted credential preview or an env-ref template `${VAR}` (`config_env.py:700`).
pub fn is_redacted_or_env_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    is_redacted_credential_preview(trimmed)
        || (trimmed.starts_with("${") && trimmed.ends_with('}') && trimmed.len() > 3 && !trimmed.contains('\n'))
}

/// Redact potentially sensitive fields or string values before emitting diagnostics.
pub(crate) fn redact_json_keys_for_log(value: &Value) -> Cow<'_, str> {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            Cow::Owned(format!("object(keys={keys:?})"))
        }
        Value::Array(arr) => Cow::Owned(format!("array(len={})", arr.len())),
        Value::Bool(b) => Cow::Owned(format!("bool({b})")),
        Value::Number(n) => Cow::Owned(format!("number({n})")),
        Value::Null => Cow::Borrowed("null"),
        Value::String(_) => Cow::Borrowed("string(<redacted>)"),
    }
}

/// Whether a URL scheme is allowed to open in the user's system browser (`http` / `https`).
#[uniffi::export]
pub fn safe_external_browser_url(raw: String) -> Option<String> {
    crate::capabilities::browser_url(&raw)
}
