//! Delegation Routing & Live Pause/Resume connector
//! (`hermes_cli/web_routers/delegation.py`, `tui_gateway/methods_delegation.py` via OpenRPC
//! `delegation.status` / `delegation.pause`, `apps/desktop/src/app/settings/delegation/*.ts*`).

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field};
use crate::settings::{
    bool_field, is_redacted_credential_preview, map_old_gateway_error, query_url,
};

// MARK: - UniFFI Types

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationBackendInfo {
    pub name: String,
    pub label: String,
    pub description: String,
    pub available: bool,
    pub reason: Option<String>,
    pub builtin: bool,
    pub route_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationModelRoute {
    pub name: String,
    /// Original name before an edit/rename so the server retains stored `api_key` & extra fields.
    pub original_name: Option<String>,
    pub description: String,
    pub provider: String,
    pub model: String,
    pub base_url: Option<String>,
    pub api_mode: Option<String>,
    pub reasoning_effort: Option<String>,
    pub service_tier: Option<String>,
    pub daybreak: Option<bool>,
    /// Display-only redacted preview returned by the gateway (`delegation.py:72`). Never holds raw secrets.
    pub api_key_preview: Option<String>,
    /// Write-only replacement API key entered by the user; cleared immediately after save.
    pub new_api_key: Option<String>,
    /// Compact JSON object preserving unknown/plugin fields across round-trips (`routes.ts:84`).
    pub preserved_extra_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationProfileRoute {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationRoutingState {
    pub configured: String,
    pub blocked_reason: Option<String>,
    pub backends: Vec<DelegationBackendInfo>,
    pub model_options: Vec<DelegationModelRoute>,
    pub model_default: Option<String>,
    pub profile_routes: Vec<DelegationProfileRoute>,
    pub profile_default: Option<String>,
    pub profiles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationModelMapSaveOutcome {
    pub options: Vec<DelegationModelRoute>,
    pub default_route: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationProfileRoutesSaveOutcome {
    pub routes: Vec<DelegationProfileRoute>,
    pub default_profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationActiveSubagent {
    pub subagent_id: String,
    pub parent_id: Option<String>,
    pub depth: Option<u32>,
    pub goal: String,
    pub status: String,
    pub model: Option<String>,
    pub tool_count: Option<u32>,
    pub last_tool: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationLiveStatus {
    pub paused: bool,
    pub max_spawn_depth: u32,
    pub max_concurrent_children: u32,
    pub active: Vec<DelegationActiveSubagent>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DelegationRouteValidation {
    pub valid: bool,
    pub name_error: Option<String>,
    pub description_error: Option<String>,
    pub provider_error: Option<String>,
    pub model_error: Option<String>,
}

// MARK: - Pure Helpers

/// Matches `apps/desktop/src/app/settings/delegation/routes.ts:44-71`.
#[uniffi::export]
pub fn validate_delegation_model_route(
    name: String,
    description: String,
    provider: String,
    model: String,
    has_base_url: bool,
    other_names: Vec<String>,
) -> DelegationRouteValidation {
    let trimmed_name = name.trim();
    let name_error = if trimmed_name.is_empty() {
        Some("required".into())
    } else if trimmed_name.chars().any(char::is_whitespace) {
        Some("spaces".into())
    } else if other_names.iter().any(|other| other == trimmed_name) {
        Some("duplicate".into())
    } else {
        None
    };

    let description_error = if description.trim().is_empty() {
        Some("required".into())
    } else {
        None
    };

    let model_error = if model.trim().is_empty() {
        Some("required".into())
    } else {
        None
    };

    let provider_error = if provider.trim().is_empty() && !has_base_url {
        Some("required".into())
    } else {
        None
    };

    let valid = name_error.is_none()
        && description_error.is_none()
        && model_error.is_none()
        && provider_error.is_none();

    DelegationRouteValidation {
        valid,
        name_error,
        description_error,
        provider_error,
        model_error,
    }
}

const KNOWN_MODEL_ROUTE_KEYS: &[&str] = &[
    "name",
    "original_name",
    "description",
    "provider",
    "model",
    "base_url",
    "api_mode",
    "reasoning_effort",
    "service_tier",
    "daybreak",
    "api_key",
];

fn parse_model_route(v: &Value) -> Option<DelegationModelRoute> {
    let obj = v.as_object()?;
    let name = str_field(v, "name");
    if name.is_empty() {
        return None;
    }

    let mut extra = Map::new();
    for (k, val) in obj {
        if !KNOWN_MODEL_ROUTE_KEYS.contains(&k.as_str()) {
            extra.insert(k.clone(), val.clone());
        }
    }
    let preserved_extra_json = if extra.is_empty() {
        None
    } else {
        serde_json::to_string(&Value::Object(extra)).ok()
    };

    Some(DelegationModelRoute {
        name,
        original_name: opt_str_field(v, "original_name"),
        description: str_field(v, "description"),
        provider: str_field(v, "provider"),
        model: str_field(v, "model"),
        base_url: opt_str_field(v, "base_url").filter(|s| !s.is_empty()),
        api_mode: opt_str_field(v, "api_mode").filter(|s| !s.is_empty()),
        reasoning_effort: opt_str_field(v, "reasoning_effort").filter(|s| !s.is_empty()),
        service_tier: opt_str_field(v, "service_tier").filter(|s| !s.is_empty()),
        daybreak: obj.get("daybreak").and_then(Value::as_bool),
        api_key_preview: opt_str_field(v, "api_key").filter(|s| !s.is_empty()),
        new_api_key: None,
        preserved_extra_json,
    })
}

fn serialize_model_route(route: &DelegationModelRoute) -> Result<Value> {
    let mut map = Map::new();
    if let Some(raw_extra) = route.preserved_extra_json.as_deref() {
        let trimmed = raw_extra.trim();
        if !trimmed.is_empty() {
            if let Ok(Value::Object(extra)) = serde_json::from_str::<Value>(trimmed) {
                for (k, v) in extra {
                    if !KNOWN_MODEL_ROUTE_KEYS.contains(&k.as_str()) {
                        map.insert(k, v);
                    }
                }
            }
        }
    }

    map.insert("name".into(), Value::String(route.name.trim().to_owned()));
    if let Some(orig) = route.original_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("original_name".into(), Value::String(orig.to_owned()));
    }
    map.insert(
        "description".into(),
        Value::String(route.description.trim().to_owned()),
    );
    if !route.provider.trim().is_empty() {
        map.insert(
            "provider".into(),
            Value::String(route.provider.trim().to_owned()),
        );
    }
    map.insert("model".into(), Value::String(route.model.trim().to_owned()));
    if let Some(base_url) = route.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("base_url".into(), Value::String(base_url.to_owned()));
    }
    if let Some(api_mode) = route.api_mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("api_mode".into(), Value::String(api_mode.to_owned()));
    }
    if let Some(effort) = route
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        map.insert("reasoning_effort".into(), Value::String(effort.to_owned()));
    }
    if let Some(tier) = route
        .service_tier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        map.insert("service_tier".into(), Value::String(tier.to_owned()));
    }
    if let Some(true) = route.daybreak {
        map.insert("daybreak".into(), Value::Bool(true));
    }

    // Secrets: either submit an explicit non-redacted new_api_key or pass back the opaque
    // server preview so `delegation.py:207` retains the stored key without exposing raw secrets.
    if let Some(new_key) = route
        .new_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if is_redacted_credential_preview(new_key) {
            return Err(HermesError::InvalidConfig {
                message: format!(
                    "Refused to send a redacted credential preview as the API key for route '{}'.",
                    route.name
                ),
            });
        }
        map.insert("api_key".into(), Value::String(new_key.to_owned()));
    } else if let Some(preview) = route
        .api_key_preview
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        map.insert("api_key".into(), Value::String(preview.to_owned()));
    }

    Ok(Value::Object(map))
}

fn parse_profile_routes(v: &Value) -> Vec<DelegationProfileRoute> {
    v.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = str_field(item, "name");
                    if name.is_empty() {
                        return None;
                    }
                    Some(DelegationProfileRoute {
                        name,
                        description: str_field(item, "description"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_routing_state(v: &Value) -> DelegationRoutingState {
    let backends = v
        .get("backends")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = str_field(item, "name");
                    if name.is_empty() {
                        return None;
                    }
                    let route_keys = item
                        .get("route_keys")
                        .and_then(Value::as_array)
                        .map(|keys| {
                            keys.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(DelegationBackendInfo {
                        name,
                        label: str_field(item, "label"),
                        description: str_field(item, "description"),
                        available: bool_field(item, "available"),
                        reason: opt_str_field(item, "reason").filter(|s| !s.is_empty()),
                        builtin: bool_field(item, "builtin"),
                        route_keys,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let model_map = v.get("model_map").unwrap_or(&Value::Null);
    let model_options = model_map
        .get("options")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_model_route).collect())
        .unwrap_or_default();

    let profile_block = v.get("profile_routes").unwrap_or(&Value::Null);
    let profile_routes = profile_block
        .get("profiles")
        .map(parse_profile_routes)
        .unwrap_or_default();

    let profiles = v
        .get("profiles")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    DelegationRoutingState {
        configured: opt_str_field(v, "configured").unwrap_or_else(|| "default".into()),
        blocked_reason: opt_str_field(v, "blocked_reason").filter(|s| !s.is_empty()),
        backends,
        model_options,
        model_default: opt_str_field(model_map, "default").filter(|s| !s.is_empty()),
        profile_routes,
        profile_default: opt_str_field(profile_block, "default").filter(|s| !s.is_empty()),
        profiles,
    }
}

fn opt_u32_field(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn parse_live_status(v: &Value) -> DelegationLiveStatus {
    let active = v
        .get("active")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let subagent_id = str_field(item, "subagent_id");
                    if subagent_id.is_empty() {
                        return None;
                    }
                    Some(DelegationActiveSubagent {
                        subagent_id,
                        parent_id: opt_str_field(item, "parent_id").filter(|s| !s.is_empty()),
                        depth: opt_u32_field(item, "depth"),
                        goal: str_field(item, "goal"),
                        status: opt_str_field(item, "status").unwrap_or_else(|| "running".into()),
                        model: opt_str_field(item, "model").filter(|s| !s.is_empty()),
                        tool_count: opt_u32_field(item, "tool_count"),
                        last_tool: opt_str_field(item, "last_tool").filter(|s| !s.is_empty()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    DelegationLiveStatus {
        paused: bool_field(v, "paused"),
        max_spawn_depth: opt_u32_field(v, "max_spawn_depth").unwrap_or(0),
        max_concurrent_children: opt_u32_field(v, "max_concurrent_children").unwrap_or(0),
        active,
    }
}

// MARK: - Client Methods

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Read registered delegation backends, `model_map` routes (redacted `api_key` previews),
    /// and `profile_routes` (`GET /api/delegation/routing`, `delegation.py:92`).
    pub async fn delegation_routing(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<DelegationRoutingState> {
        let url = query_url("/api/delegation/routing", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("read delegation routing", e))?;
        Ok(parse_routing_state(&v))
    }

    /// Persist `delegation.backend` (`PUT /api/delegation/backend`, `delegation.py:119`).
    pub async fn delegation_set_backend(
        &self,
        gateway_id: String,
        profile: Option<String>,
        backend: String,
    ) -> Result<String> {
        let normalized = backend.trim().to_ascii_lowercase();
        let effective = if normalized.is_empty() {
            "default".to_owned()
        } else {
            normalized
        };
        let url = query_url("/api/delegation/backend", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "PUT",
                &url,
                profile.as_deref(),
                Some(json!({ "backend": effective })),
            )
            .await
            .map_err(|e| map_old_gateway_error("set delegation backend", e))?;
        Ok(opt_str_field(&v, "backend").unwrap_or(effective))
    }

    /// Replace `delegation.backends.model_map` after validating every route locally
    /// (`PUT /api/delegation/backends/model_map`, `delegation.py:228`). Never logs `api_key`.
    pub async fn delegation_save_model_map(
        &self,
        gateway_id: String,
        profile: Option<String>,
        options: Vec<DelegationModelRoute>,
        default_route: Option<String>,
    ) -> Result<DelegationModelMapSaveOutcome> {
        let mut seen = HashSet::new();
        let mut serialized = Vec::with_capacity(options.len());
        for route in &options {
            let trimmed_name = route.name.trim().to_owned();
            let other_names: Vec<String> = seen.iter().cloned().collect();
            let check = validate_delegation_model_route(
                trimmed_name.clone(),
                route.description.clone(),
                route.provider.clone(),
                route.model.clone(),
                route
                    .base_url
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false),
                other_names,
            );
            if !check.valid {
                return Err(HermesError::InvalidConfig {
                    message: format!(
                        "Delegation route '{}' is incomplete or invalid.",
                        if trimmed_name.is_empty() {
                            "(unnamed)"
                        } else {
                            &trimmed_name
                        }
                    ),
                });
            }
            seen.insert(trimmed_name);
            serialized.push(serialize_model_route(route)?);
        }

        let clean_default = default_route
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref def) = clean_default {
            if !seen.contains(def) {
                return Err(HermesError::InvalidConfig {
                    message: format!("Default route '{def}' is not in the route list."),
                });
            }
        }

        tracing::debug!(route_count = serialized.len(), "saving delegation model_map");
        let url = query_url("/api/delegation/backends/model_map", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "PUT",
                &url,
                profile.as_deref(),
                Some(json!({
                    "options": serialized,
                    "default": clean_default,
                })),
            )
            .await
            .map_err(|e| map_old_gateway_error("save delegation model routes", e))?;
        let block = v.get("model_map").unwrap_or(&v);
        let next_options = block
            .get("options")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_model_route).collect())
            .unwrap_or_default();
        Ok(DelegationModelMapSaveOutcome {
            options: next_options,
            default_route: opt_str_field(block, "default").filter(|s| !s.is_empty()),
        })
    }

    /// Replace `delegation.backends.profile_routes` (`PUT /api/delegation/backends/profile_routes`,
    /// `delegation.py:250`).
    pub async fn delegation_save_profile_routes(
        &self,
        gateway_id: String,
        profile: Option<String>,
        routes: Vec<DelegationProfileRoute>,
        default_profile: Option<String>,
    ) -> Result<DelegationProfileRoutesSaveOutcome> {
        let mut seen = HashSet::new();
        let mut serialized = Vec::with_capacity(routes.len());
        for route in &routes {
            let name = route.name.trim().to_owned();
            if name.is_empty() {
                return Err(HermesError::InvalidConfig {
                    message: "A profile route needs a profile name.".into(),
                });
            }
            if !seen.insert(name.clone()) {
                return Err(HermesError::InvalidConfig {
                    message: format!("Profile '{name}' is listed twice."),
                });
            }
            let desc = route.description.trim();
            if desc.is_empty() {
                serialized.push(json!({ "name": name }));
            } else {
                serialized.push(json!({ "name": name, "description": desc }));
            }
        }
        let clean_default = default_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref def) = clean_default {
            if !seen.contains(def) {
                return Err(HermesError::InvalidConfig {
                    message: format!("Default profile route '{def}' is not enabled."),
                });
            }
        }

        let url = query_url("/api/delegation/backends/profile_routes", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "PUT",
                &url,
                profile.as_deref(),
                Some(json!({
                    "profiles": serialized,
                    "default": clean_default,
                })),
            )
            .await
            .map_err(|e| map_old_gateway_error("save delegation profile routes", e))?;
        let block = v.get("profile_routes").unwrap_or(&v);
        Ok(DelegationProfileRoutesSaveOutcome {
            routes: block.get("profiles").map(parse_profile_routes).unwrap_or_default(),
            default_profile: opt_str_field(block, "default").filter(|s| !s.is_empty()),
        })
    }

    /// Live subagent delegation state, limits, and paused flag (`delegation.status` RPC).
    pub async fn delegation_status(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<DelegationLiveStatus> {
        let p = with_profile(params(json!({})), &profile);
        let v = self
            .call(&gateway_id, "delegation.status", p)
            .await
            .map_err(|e| map_old_gateway_error("inspect delegation status", e))?;
        Ok(parse_live_status(&v))
    }

    /// Pause or resume subagent spawning for the scope (`delegation.pause` RPC).
    pub async fn delegation_set_paused(
        &self,
        gateway_id: String,
        profile: Option<String>,
        paused: bool,
    ) -> Result<bool> {
        let p = with_profile(params(json!({ "paused": paused })), &profile);
        let v = self
            .call(&gateway_id, "delegation.pause", p)
            .await
            .map_err(|e| map_old_gateway_error("pause or resume delegation", e))?;
        Ok(v.get("paused").and_then(Value::as_bool).unwrap_or(paused))
    }
}

// MARK: - Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_validation_matches_desktop_rules() {
        let missing = validate_delegation_model_route(
            "  ".into(),
            "".into(),
            "".into(),
            "".into(),
            false,
            vec![],
        );
        assert!(!missing.valid);
        assert_eq!(missing.name_error.as_deref(), Some("required"));
        assert_eq!(missing.description_error.as_deref(), Some("required"));
        assert_eq!(missing.provider_error.as_deref(), Some("required"));
        assert_eq!(missing.model_error.as_deref(), Some("required"));

        let spaces = validate_delegation_model_route(
            "bad name".into(),
            "desc".into(),
            "".into(),
            "m".into(),
            true,
            vec![],
        );
        assert_eq!(spaces.name_error.as_deref(), Some("spaces"));
        assert!(spaces.provider_error.is_none());

        let dup = validate_delegation_model_route(
            "fast".into(),
            "Quick".into(),
            "openai".into(),
            "gpt-5-mini".into(),
            false,
            vec!["fast".into()],
        );
        assert_eq!(dup.name_error.as_deref(), Some("duplicate"));
    }

    #[test]
    fn model_route_round_trip_preserves_unknown_keys_and_redacted_preview() {
        let raw = json!({
            "name": "research",
            "description": "Deep research",
            "provider": "anthropic",
            "model": "claude-sonnet-4",
            "daybreak": true,
            "api_key": "«redacted:4»",
            "request_overrides": { "temperature": 0.2 },
            "fallback_providers": [{ "provider": "openrouter", "model": "anthropic/claude-sonnet-4" }]
        });
        let parsed = parse_model_route(&raw).expect("valid route");
        assert_eq!(parsed.api_key_preview.as_deref(), Some("«redacted:4»"));
        assert_eq!(parsed.daybreak, Some(true));
        let serialized = serialize_model_route(&parsed).unwrap();
        assert_eq!(serialized["api_key"], "«redacted:4»");
        assert_eq!(serialized["daybreak"], true);
        assert_eq!(serialized["request_overrides"]["temperature"], 0.2);
        assert_eq!(serialized["fallback_providers"][0]["provider"], "openrouter");
    }
}
