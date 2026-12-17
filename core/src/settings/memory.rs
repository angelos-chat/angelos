//! Memory, built-in MEMORY.md/USER.md, Skill Curator & Memory Provider Config REST connector
//! (`hermes_cli/web_routers/{ops.py,status.py,memory_providers.py}`, `hermes_cli/memory_oauth.py`,
//! `apps/desktop/src/api/system.ts`, `apps/desktop/src/app/settings/memory/*.tsx`).

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::http::path_segment;
use crate::protocol::{opt_str_field, str_field};
use crate::settings::{
    bool_field, is_missing_endpoint, is_redacted_credential_preview, map_old_gateway_error,
    query_url, safe_external_browser_url,
};

// MARK: - UniFFI Types

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryProviderSummary {
    pub name: String,
    pub description: String,
    pub available: bool,
    pub configured: bool,
    /// `ready`, `needs_config`, `missing`, or `unavailable`.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryStatus {
    /// Configured external provider slug (`""` = built-in MEMORY.md / USER.md only).
    pub active: String,
    pub providers: Vec<MemoryProviderSummary>,
    pub memory_bytes: u64,
    pub user_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryResetOutcome {
    pub ok: bool,
    /// Deleted built-in filenames, e.g. `["MEMORY.md", "USER.md"]`.
    pub deleted: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CuratorStatus {
    pub enabled: bool,
    pub paused: bool,
    pub interval_hours: Option<f64>,
    pub last_run_at: Option<String>,
    pub min_idle_hours: Option<f64>,
    pub stale_after_days: Option<f64>,
    pub archive_after_days: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CuratorRunOutcome {
    pub ok: bool,
    pub pid: Option<u64>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryProviderFieldOption {
    pub value: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryProviderField {
    pub key: String,
    /// `bool`, `json`, `number`, `secret`, `select`, or `text`.
    pub kind: String,
    pub label: String,
    pub description: String,
    pub info: Option<String>,
    pub group: String,
    pub inline: bool,
    pub is_set: bool,
    pub placeholder: String,
    /// Always forced empty for `kind == "secret"` — secrets are write-only.
    pub value: String,
    pub options: Vec<MemoryProviderFieldOption>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryProviderConfig {
    pub name: String,
    pub label: String,
    /// Validated `http`/`https` documentation URL (empty when missing or unsafe).
    pub docs_url: String,
    pub fields: Vec<MemoryProviderField>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryProviderConfigValue {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MemoryProviderOAuthStatus {
    pub connected: bool,
    /// `idle`, `pending`, `connected`, or `error`.
    pub state: String,
    /// `apikey`, `oauth`, or `None`.
    pub auth: Option<String>,
    pub detail: String,
}

// MARK: - Pure Helpers

pub(crate) fn normalize_memory_provider_name(name: &str) -> String {
    if crate::settings::config::is_external_memory_provider(Some(name.to_owned())) {
        name.trim().to_owned()
    } else {
        String::new()
    }
}

/// Validates and normalizes `POST /api/memory/reset` targets (`all`, `memory`, `user`).
#[uniffi::export]
pub fn validate_memory_reset_target(target: String) -> Result<String> {
    let normalized = target.trim().to_ascii_lowercase();
    let effective = if normalized.is_empty() {
        "all".to_owned()
    } else {
        normalized
    };
    if matches!(effective.as_str(), "all" | "memory" | "user") {
        Ok(effective)
    } else {
        Err(HermesError::InvalidConfig {
            message: "Memory reset target must be 'all', 'memory', or 'user'.".into(),
        })
    }
}

fn opt_f64_field(v: &Value, key: &str) -> Option<f64> {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

fn opt_u64_field(v: &Value, key: &str) -> Option<u64> {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        _ => None,
    }
}

fn value_as_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Object(_)) | Some(Value::Array(_)) => v.map(ToString::to_string).unwrap_or_default(),
        _ => String::new(),
    }
}

fn parse_memory_status(v: &Value) -> MemoryStatus {
    let providers = v
        .get("providers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = str_field(item, "name");
                    if name.is_empty() {
                        return None;
                    }
                    Some(MemoryProviderSummary {
                        name,
                        description: str_field(item, "description"),
                        available: bool_field(item, "available"),
                        configured: bool_field(item, "configured"),
                        status: opt_str_field(item, "status").unwrap_or_else(|| "missing".into()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let builtin = v.get("builtin_files").unwrap_or(&Value::Null);
    MemoryStatus {
        active: opt_str_field(v, "active").unwrap_or_default(),
        providers,
        memory_bytes: opt_u64_field(builtin, "memory").unwrap_or(0),
        user_bytes: opt_u64_field(builtin, "user").unwrap_or(0),
    }
}

fn parse_curator_status(v: &Value) -> CuratorStatus {
    CuratorStatus {
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        paused: bool_field(v, "paused"),
        interval_hours: opt_f64_field(v, "interval_hours"),
        last_run_at: opt_str_field(v, "last_run_at").filter(|s| !s.is_empty()),
        min_idle_hours: opt_f64_field(v, "min_idle_hours"),
        stale_after_days: opt_f64_field(v, "stale_after_days"),
        archive_after_days: opt_f64_field(v, "archive_after_days"),
    }
}

fn parse_memory_provider_config(v: &Value, fallback_name: &str) -> MemoryProviderConfig {
    let docs_url = opt_str_field(v, "docs_url")
        .and_then(safe_external_browser_url)
        .unwrap_or_default();

    let fields = v
        .get("fields")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let key = str_field(item, "key");
                    if key.is_empty() {
                        return None;
                    }
                    let kind = opt_str_field(item, "kind").unwrap_or_else(|| "text".into());
                    let options = item
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|opts| {
                            opts.iter()
                                .map(|opt| MemoryProviderFieldOption {
                                    value: str_field(opt, "value"),
                                    label: str_field(opt, "label"),
                                    description: str_field(opt, "description"),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let raw_value = if kind == "secret" {
                        // Secrets are write-only on memory providers (never surfaced to UI/logs).
                        String::new()
                    } else {
                        value_as_string(item.get("value"))
                    };
                    Some(MemoryProviderField {
                        key,
                        kind,
                        label: str_field(item, "label"),
                        description: str_field(item, "description"),
                        info: opt_str_field(item, "info").filter(|s| !s.is_empty()),
                        group: opt_str_field(item, "group").unwrap_or_else(|| "Other".into()),
                        inline: bool_field(item, "inline"),
                        is_set: bool_field(item, "is_set"),
                        placeholder: str_field(item, "placeholder"),
                        value: raw_value,
                        options,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    MemoryProviderConfig {
        name: opt_str_field(v, "name").unwrap_or_else(|| fallback_name.to_owned()),
        label: opt_str_field(v, "label").unwrap_or_else(|| fallback_name.to_owned()),
        docs_url,
        fields,
    }
}

fn parse_oauth_status(v: &Value) -> MemoryProviderOAuthStatus {
    MemoryProviderOAuthStatus {
        connected: bool_field(v, "connected"),
        state: opt_str_field(v, "state").unwrap_or_else(|| "idle".into()),
        auth: opt_str_field(v, "auth").filter(|s| !s.is_empty()),
        detail: str_field(v, "detail"),
    }
}

fn is_non_oauth_provider_404(err: &HermesError) -> bool {
    match err {
        HermesError::Rpc { code: 404, message } => {
            let lower = message.to_ascii_lowercase();
            lower.contains("does not support oauth") || lower.contains("unknown memory provider")
        }
        _ => false,
    }
}

// MARK: - Client Methods

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Active memory provider, discovered providers, and built-in `MEMORY.md` / `USER.md` byte sizes
    /// (`GET /api/memory`, `ops.py:498`).
    pub async fn memory_status(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<MemoryStatus> {
        let url = query_url("/api/memory", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("inspect memory providers", e))?;
        Ok(parse_memory_status(&v))
    }

    /// Select an active memory provider (empty string or `"built-in"` selects built-in memory only)
    /// (`PUT /api/memory/provider`, `ops.py:514`).
    pub async fn memory_set_provider(
        &self,
        gateway_id: String,
        profile: Option<String>,
        provider: String,
    ) -> Result<String> {
        let normalized = normalize_memory_provider_name(&provider);
        let url = query_url("/api/memory/provider", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "PUT",
                &url,
                profile.as_deref(),
                Some(json!({ "provider": normalized })),
            )
            .await
            .map_err(|e| map_old_gateway_error("set memory provider", e))?;
        Ok(opt_str_field(&v, "active").unwrap_or(normalized))
    }

    /// Delete built-in `MEMORY.md` and/or `USER.md` (`POST /api/memory/reset`, `ops.py:535`).
    pub async fn memory_reset(
        &self,
        gateway_id: String,
        profile: Option<String>,
        target: String,
    ) -> Result<MemoryResetOutcome> {
        let valid_target = validate_memory_reset_target(target)?;
        let url = query_url("/api/memory/reset", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "POST",
                &url,
                profile.as_deref(),
                Some(json!({ "target": valid_target })),
            )
            .await
            .map_err(|e| map_old_gateway_error("reset built-in memory files", e))?;
        let deleted = v
            .get("deleted")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok(MemoryResetOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            deleted,
        })
    }

    /// Skill Curator status and cadence (`GET /api/curator`, `status.py:716`).
    pub async fn curator_status(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<CuratorStatus> {
        let url = query_url("/api/curator", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("read skill curator status", e))?;
        Ok(parse_curator_status(&v))
    }

    /// Pause or resume the background Skill Curator (`PUT /api/curator/paused`, `status.py:736`).
    pub async fn curator_set_paused(
        &self,
        gateway_id: String,
        profile: Option<String>,
        paused: bool,
    ) -> Result<bool> {
        let url = query_url("/api/curator/paused", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "PUT",
                &url,
                profile.as_deref(),
                Some(json!({ "paused": paused })),
            )
            .await
            .map_err(|e| map_old_gateway_error("pause or resume skill curator", e))?;
        Ok(v.get("paused").and_then(Value::as_bool).unwrap_or(paused))
    }

    /// Trigger a background Skill Curator review run (`POST /api/curator/run`, `status.py:755`).
    pub async fn curator_run(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<CuratorRunOutcome> {
        let url = query_url("/api/curator/run", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "POST", &url, profile.as_deref(), Some(json!({})))
            .await
            .map_err(|e| map_old_gateway_error("run skill curator", e))?;
        Ok(CuratorRunOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            pid: opt_u64_field(&v, "pid"),
            name: opt_str_field(&v, "name").unwrap_or_else(|| "curator-run".into()),
        })
    }

    /// Declared config schema + current non-secret values for a memory provider
    /// (`GET /api/memory/providers/{name}/config?surface=declared`, `memory_providers.py:497`).
    pub async fn memory_provider_config(
        &self,
        gateway_id: String,
        name: String,
        profile: Option<String>,
    ) -> Result<MemoryProviderConfig> {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Memory provider name is required.".into(),
            });
        }
        let base = format!("/api/memory/providers/{}/config", path_segment(&trimmed)?);
        let url = query_url(&base, profile.as_deref(), &[("surface", "declared")]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| {
                if matches!(
                    &e,
                    HermesError::Rpc { code: 404, message }
                        if message.to_ascii_lowercase().contains("unknown memory provider")
                ) {
                    e
                } else {
                    map_old_gateway_error("read memory provider configuration", e)
                }
            })?;
        Ok(parse_memory_provider_config(&v, &trimmed))
    }

    /// Persist declared memory provider fields (`PUT /api/memory/providers/{name}/config?surface=declared`).
    /// Never logs submitted values (Owner Decision 3); rejects redacted previews locally.
    pub async fn memory_provider_config_save(
        &self,
        gateway_id: String,
        name: String,
        profile: Option<String>,
        values: Vec<MemoryProviderConfigValue>,
    ) -> Result<()> {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Memory provider name is required.".into(),
            });
        }
        let mut map = Map::new();
        let mut seen = HashSet::new();
        for entry in values {
            let key = entry.key.trim().to_owned();
            if key.is_empty() {
                continue;
            }
            if is_redacted_credential_preview(&entry.value) {
                return Err(HermesError::InvalidConfig {
                    message: format!(
                        "Refused to send redacted preview back for memory setting '{key}'."
                    ),
                });
            }
            seen.insert(key.clone());
            map.insert(key, Value::String(entry.value));
        }
        let keys_only: Vec<&str> = seen.iter().map(String::as_str).collect();
        tracing::debug!(
            provider = %trimmed,
            key_count = keys_only.len(),
            keys = ?keys_only,
            "saving declared memory provider config keys"
        );
        let base = format!("/api/memory/providers/{}/config", path_segment(&trimmed)?);
        let url = query_url(&base, profile.as_deref(), &[("surface", "declared")]);
        self.http(
            &gateway_id,
            "PUT",
            &url,
            profile.as_deref(),
            Some(json!({ "values": Value::Object(map) })),
        )
        .await
        .map_err(|e| map_old_gateway_error("save memory provider configuration", e))?;
        Ok(())
    }

    /// Poll/inspect provider OAuth connect status (`GET /api/memory/providers/{provider}/oauth/status`,
    /// `memory_oauth.py:65`). Returns `None` when the provider has no OAuth flow (`404`).
    pub async fn memory_provider_oauth_status(
        &self,
        gateway_id: String,
        provider: String,
        profile: Option<String>,
    ) -> Result<Option<MemoryProviderOAuthStatus>> {
        let trimmed = provider.trim().to_owned();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let base = format!("/api/memory/providers/{}/oauth/status", path_segment(&trimmed)?);
        let url = query_url(&base, profile.as_deref(), &[]);
        match self.http(&gateway_id, "GET", &url, profile.as_deref(), None).await {
            Ok(v) => Ok(Some(parse_oauth_status(&v))),
            Err(err) if is_non_oauth_provider_404(&err) => Ok(None),
            Err(err) if is_missing_endpoint(&err) => {
                Err(map_old_gateway_error("check memory provider OAuth status", err))
            }
            Err(err) => Err(err),
        }
    }

    /// Start background loopback OAuth connect for a memory provider
    /// (`POST /api/memory/providers/{provider}/oauth/start`, `memory_oauth.py:51`).
    pub async fn memory_provider_oauth_start(
        &self,
        gateway_id: String,
        provider: String,
        profile: Option<String>,
    ) -> Result<MemoryProviderOAuthStatus> {
        let trimmed = provider.trim().to_owned();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Memory provider name is required.".into(),
            });
        }
        let base = format!("/api/memory/providers/{}/oauth/start", path_segment(&trimmed)?);
        let url = query_url(&base, profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "POST", &url, profile.as_deref(), Some(json!({})))
            .await
            .map_err(|e| {
                if is_non_oauth_provider_404(&e) {
                    HermesError::Unavailable {
                        message: format!("'{trimmed}' does not support OAuth connect."),
                    }
                } else {
                    map_old_gateway_error("start memory provider OAuth", e)
                }
            })?;
        Ok(parse_oauth_status(&v))
    }
}

// MARK: - Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_provider_treats_builtin_aliases_as_empty() {
        for alias in ["", " builtin ", "built-in", "Default", "NONE"] {
            assert_eq!(normalize_memory_provider_name(alias), "");
        }
        assert_eq!(normalize_memory_provider_name(" honcho "), "honcho");
        assert_eq!(normalize_memory_provider_name("mem0"), "mem0");
    }

    #[test]
    fn memory_reset_target_validates_closed_set() {
        assert_eq!(validate_memory_reset_target("".into()).unwrap(), "all");
        assert_eq!(validate_memory_reset_target(" MEMORY ".into()).unwrap(), "memory");
        assert_eq!(validate_memory_reset_target("user".into()).unwrap(), "user");
        assert!(validate_memory_reset_target("notes".into()).is_err());
    }

    #[test]
    fn secret_field_values_never_parse_from_gateway_payload() {
        let cfg = parse_memory_provider_config(
            &json!({
                "name": "honcho",
                "label": "Honcho",
                "docs_url": "javascript:alert(1)",
                "fields": [
                    {
                        "key": "api_key",
                        "kind": "secret",
                        "label": "API Key",
                        "description": "Token",
                        "inline": true,
                        "is_set": true,
                        "value": "should-never-surface"
                    },
                    {
                        "key": "workspace_id",
                        "kind": "text",
                        "label": "Workspace",
                        "description": "",
                        "inline": true,
                        "is_set": true,
                        "value": "ws-1"
                    }
                ]
            }),
            "honcho",
        );
        assert_eq!(cfg.docs_url, "");
        assert_eq!(cfg.fields[0].value, "");
        assert!(cfg.fields[0].is_set);
        assert_eq!(cfg.fields[1].value, "ws-1");
    }
}
