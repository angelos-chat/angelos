//! Keys / Env, OAuth Accounts & Custom Endpoints connector methods
//! (`web_routers/config_env.py`, `web_routers/oauth.py`).

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::protocol::{opt_str_field, str_field, str_list};
use crate::error::{HermesError, Result};
use crate::http::path_segment;
use crate::settings::{
    bool_field, clean_profile, is_redacted_credential_preview, is_redacted_or_env_ref,
    map_old_gateway_error, query_url, safe_external_browser_url,
};

// MARK: - Keys / Env

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnvVarProviderProfile {
    pub provider: String,
    pub provider_label: String,
    pub description: String,
    #[uniffi(default = None)]
    pub url: Option<String>,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnvVarEntry {
    pub key: String,
    pub is_set: bool,
    /// Masked sentinel preview (`«redacted:...»`) returned by `/api/env`. Never plaintext.
    #[uniffi(default = None)]
    pub redacted_value: Option<String>,
    pub description: String,
    #[uniffi(default = None)]
    pub url: Option<String>,
    pub category: String,
    pub is_password: bool,
    pub tools: Vec<String>,
    pub advanced: bool,
    pub channel_managed: bool,
    pub provider: String,
    pub provider_label: String,
    pub provider_profiles: Vec<EnvVarProviderProfile>,
    pub provider_primary: bool,
    pub custom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProviderValidationOutcome {
    pub ok: bool,
    pub reachable: bool,
    pub message: String,
    pub models: Vec<String>,
    #[uniffi(default = None)]
    pub resolved_base_url: Option<String>,
}

// MARK: - OAuth Accounts

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct OAuthProviderStatus {
    pub logged_in: bool,
    #[uniffi(default = None)]
    pub source: Option<String>,
    #[uniffi(default = None)]
    pub source_label: Option<String>,
    #[uniffi(default = None)]
    pub token_preview: Option<String>,
    #[uniffi(default = None)]
    pub expires_at: Option<String>,
    pub has_refresh_token: bool,
    #[uniffi(default = None)]
    pub last_refresh: Option<String>,
    pub free_tier: bool,
    #[uniffi(default = None)]
    pub account_tier: Option<String>,
    #[uniffi(default = None)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthProviderInfo {
    pub id: String,
    pub name: String,
    pub flow: String,
    pub cli_command: String,
    #[uniffi(default = None)]
    pub docs_url: Option<String>,
    #[uniffi(default = None)]
    pub disconnect_hint: Option<String>,
    #[uniffi(default = None)]
    pub disconnect_command: Option<String>,
    pub disconnectable: bool,
    pub status: OAuthProviderStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthStartSession {
    pub session_id: String,
    pub flow: String,
    #[uniffi(default = None)]
    pub user_code: Option<String>,
    /// Safe `http`/`https` verification URL for opening in the user's browser.
    #[uniffi(default = None)]
    pub verification_url: Option<String>,
    /// Safe `http`/`https` auth URL (PKCE flow).
    #[uniffi(default = None)]
    pub auth_url: Option<String>,
    #[uniffi(default = None)]
    pub expires_in: Option<u64>,
    #[uniffi(default = None)]
    pub poll_interval: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthPollState {
    pub status: String,
    #[uniffi(default = None)]
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthSubmitOutcome {
    pub ok: bool,
    #[uniffi(default = None)]
    pub message: Option<String>,
    #[uniffi(default = None)]
    pub error: Option<String>,
}

// MARK: - Custom Endpoints

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CustomEndpointModelDetail {
    pub id: String,
    #[uniffi(default = None)]
    pub canonical_model: Option<String>,
    #[uniffi(default = None)]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CustomEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub models: Vec<String>,
    pub api_mode: String,
    #[uniffi(default = None)]
    pub context_length: Option<u64>,
    pub discover_models: bool,
    pub has_api_key: bool,
    #[uniffi(default = None)]
    pub api_key_preview: Option<String>,
    pub is_current: bool,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CustomEndpointUpsertRequest {
    #[uniffi(default = None)]
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub model: String,
    /// Omit (`None`) to keep existing stored key, `Some("")` to clear, or new plaintext key.
    #[uniffi(default = None)]
    pub api_key: Option<String>,
    /// `""` (auto-detect), `chat_completions`, `codex_responses` or `anthropic_messages`;
    /// `None` leaves a hand-written mode alone (`web_models.py:52-54`).
    #[uniffi(default = None)]
    pub api_mode: Option<String>,
    #[uniffi(default = None)]
    pub context_length: Option<u64>,
    pub discover_models: bool,
    pub make_default: bool,
    pub models: Vec<String>,
    pub model_details: Vec<CustomEndpointModelDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CustomEndpointValidationOutcome {
    pub ok: bool,
    pub reachable: bool,
    pub message: String,
    pub models: Vec<String>,
    pub model_details: Vec<CustomEndpointModelDetail>,
    #[uniffi(default = None)]
    pub transport_checked: Option<String>,
    #[uniffi(default = None)]
    pub resolved_base_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CustomEndpointMutationResult {
    pub endpoints: Vec<CustomEndpoint>,
    #[uniffi(default = None)]
    pub saved_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CustomEndpointActivated {
    pub provider: String,
    pub model: String,
}

fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn parse_provider_profiles(v: Option<&Value>) -> Vec<EnvVarProviderProfile> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|row| EnvVarProviderProfile {
                    provider: str_field(row, "provider"),
                    provider_label: str_field(row, "provider_label"),
                    description: str_field(row, "description"),
                    url: opt_str_field(row, "url").and_then(safe_external_browser_url),
                    primary: bool_field(row, "primary"),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_oauth_status(v: Option<&Value>) -> OAuthProviderStatus {
    let Some(v) = v else {
        return OAuthProviderStatus::default();
    };
    OAuthProviderStatus {
        logged_in: bool_field(v, "logged_in"),
        source: opt_str_field(v, "source"),
        source_label: opt_str_field(v, "source_label"),
        token_preview: opt_str_field(v, "token_preview"),
        expires_at: opt_str_field(v, "expires_at"),
        has_refresh_token: bool_field(v, "has_refresh_token"),
        last_refresh: opt_str_field(v, "last_refresh"),
        free_tier: bool_field(v, "free_tier"),
        account_tier: opt_str_field(v, "account_tier"),
        error: opt_str_field(v, "error"),
    }
}

fn parse_model_details(v: Option<&Value>) -> Vec<CustomEndpointModelDetail> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|row| {
                    let id = opt_str_field(row, "id")?;
                    Some(CustomEndpointModelDetail {
                        id,
                        canonical_model: opt_str_field(row, "canonical_model"),
                        reasoning_effort: opt_str_field(row, "reasoning_effort"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_custom_endpoints(v: &Value) -> Vec<CustomEndpoint> {
    v.get("endpoints")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|row| CustomEndpoint {
                    id: str_field(row, "id"),
                    name: str_field(row, "name"),
                    base_url: str_field(row, "base_url"),
                    model: str_field(row, "model"),
                    models: str_list(row.get("models")),
                    api_mode: str_field(row, "api_mode"),
                    context_length: opt_u64(row, "context_length"),
                    discover_models: row
                        .get("discover_models")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    has_api_key: bool_field(row, "has_api_key"),
                    api_key_preview: opt_str_field(row, "api_key_preview"),
                    is_current: bool_field(row, "is_current"),
                    source: str_field(row, "source"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `api_mode` values upstream accepts; `""` = auto-detect at runtime (`web_models.py:52-54`).
/// Anything else is a 422.
const CUSTOM_ENDPOINT_API_MODES: [&str; 4] = ["", "chat_completions", "codex_responses", "anthropic_messages"];

fn custom_endpoint_body(req: &CustomEndpointUpsertRequest) -> Result<Value> {
    if let Some(mode) = req.api_mode.as_deref().map(str::trim) {
        if !CUSTOM_ENDPOINT_API_MODES.contains(&mode) {
            return Err(HermesError::InvalidConfig {
                message: format!("Unknown API mode '{mode}'."),
            });
        }
    }
    if let Some(raw_key) = req.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if is_redacted_or_env_ref(raw_key) {
            return Err(HermesError::InvalidConfig {
                message: "Refusing to save a masked credential preview or ${VAR} placeholder as an API key.".into(),
            });
        }
    }
    let mut body = Map::new();
    if let Some(id) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        body.insert("id".into(), json!(id));
    }
    body.insert("name".into(), json!(req.name.trim()));
    body.insert("base_url".into(), json!(req.base_url.trim()));
    body.insert("model".into(), json!(req.model.trim()));
    if let Some(api_key) = &req.api_key {
        body.insert("api_key".into(), json!(api_key.trim()));
    }
    if let Some(mode) = &req.api_mode {
        body.insert("api_mode".into(), json!(mode.trim()));
    }
    if let Some(ctx) = req.context_length.filter(|&n| n > 0) {
        body.insert("context_length".into(), json!(ctx));
    }
    body.insert("discover_models".into(), json!(req.discover_models));
    body.insert("make_default".into(), json!(req.make_default));
    if !req.models.is_empty() {
        body.insert("models".into(), json!(req.models));
    }
    if !req.model_details.is_empty() {
        let details: Vec<Value> = req
            .model_details
            .iter()
            .map(|d| {
                let mut m = Map::new();
                m.insert("id".into(), json!(d.id.trim()));
                if let Some(c) = &d.canonical_model {
                    m.insert("canonical_model".into(), json!(c.trim()));
                }
                if let Some(e) = &d.reasoning_effort {
                    m.insert("reasoning_effort".into(), json!(e.trim()));
                }
                Value::Object(m)
            })
            .collect();
        body.insert("model_details".into(), Value::Array(details));
    }
    Ok(Value::Object(body))
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    // MARK: Keys & Env Vars

    /// List known & custom env vars for a profile with masked previews (`GET /api/env`).
    pub async fn env_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<EnvVarEntry>> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/env", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("list environment credentials", e))?;
        let obj = v.as_object().ok_or_else(|| HermesError::Protocol {
            message: "Unexpected /api/env payload shape".into(),
        })?;
        let mut entries: Vec<EnvVarEntry> = obj
            .iter()
            .map(|(key, row)| EnvVarEntry {
                key: key.clone(),
                is_set: bool_field(row, "is_set"),
                redacted_value: opt_str_field(row, "redacted_value"),
                description: str_field(row, "description"),
                url: opt_str_field(row, "url").and_then(safe_external_browser_url),
                category: str_field(row, "category"),
                is_password: bool_field(row, "is_password"),
                tools: str_list(row.get("tools")),
                advanced: bool_field(row, "advanced"),
                channel_managed: bool_field(row, "channel_managed"),
                provider: str_field(row, "provider"),
                provider_label: str_field(row, "provider_label"),
                provider_profiles: parse_provider_profiles(row.get("provider_profiles")),
                provider_primary: bool_field(row, "provider_primary"),
                custom: bool_field(row, "custom"),
            })
            .collect();
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(entries)
    }

    /// Save an environment variable (`PUT /api/env`). Refuses redacted previews locally.
    pub async fn env_set(
        &self,
        gateway_id: String,
        key: String,
        value: String,
        provider_setup: bool,
        profile: Option<String>,
    ) -> Result<()> {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Environment variable name must not be empty.".into(),
            });
        }
        if is_redacted_credential_preview(&value) {
            return Err(HermesError::InvalidConfig {
                message: "Refusing to save a masked credential preview. Enter a real value.".into(),
            });
        }
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/env", p, &[]);
        let mut body = Map::new();
        body.insert("key".into(), json!(trimmed_key));
        body.insert("value".into(), json!(value));
        body.insert("provider_setup".into(), json!(provider_setup));
        if let Some(prof) = p {
            body.insert("profile".into(), json!(prof));
        }
        let _ = self
            .http(&gateway_id, "PUT", &path, p, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("save environment variables", e))?;
        Ok(())
    }

    /// Remove an environment variable (`DELETE /api/env`).
    pub async fn env_delete(
        &self,
        gateway_id: String,
        key: String,
        profile: Option<String>,
    ) -> Result<()> {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Environment variable name must not be empty.".into(),
            });
        }
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/env", p, &[]);
        let mut body = Map::new();
        body.insert("key".into(), json!(trimmed_key));
        if let Some(prof) = p {
            body.insert("profile".into(), json!(prof));
        }
        let _ = self
            .http(&gateway_id, "DELETE", &path, p, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("remove environment variables", e))?;
        Ok(())
    }

    /// Explicitly reveal a single credential (`POST /api/env/reveal`).
    /// Never logs or persists the returned secret.
    pub async fn env_reveal(
        &self,
        gateway_id: String,
        key: String,
        profile: Option<String>,
    ) -> Result<String> {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Environment variable name must not be empty.".into(),
            });
        }
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/env/reveal", p, &[]);
        let mut body = Map::new();
        body.insert("key".into(), json!(trimmed_key));
        if let Some(prof) = p {
            body.insert("profile".into(), json!(prof));
        }
        let v = self
            .http(&gateway_id, "POST", &path, p, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("reveal environment secrets", e))?;
        v.get("value")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| HermesError::Protocol {
                message: "Gateway /api/env/reveal response omitted value".into(),
            })
    }

    /// Live-probe an API key or `OPENAI_BASE_URL` before saving (`POST /api/providers/validate`).
    pub async fn provider_validate(
        &self,
        gateway_id: String,
        key: String,
        value: String,
        api_key: Option<String>,
    ) -> Result<ProviderValidationOutcome> {
        if is_redacted_credential_preview(&value)
            || api_key.as_deref().is_some_and(is_redacted_or_env_ref)
        {
            return Err(HermesError::InvalidConfig {
                message: "Refusing to validate a masked credential preview.".into(),
            });
        }
        let mut body = Map::new();
        body.insert("key".into(), json!(key.trim()));
        body.insert("value".into(), json!(value));
        if let Some(ak) = api_key.filter(|s| !s.trim().is_empty()) {
            body.insert("api_key".into(), json!(ak));
        }
        let v = self
            .http(&gateway_id, "POST", "/api/providers/validate", None, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("validate provider credentials", e))?;
        Ok(ProviderValidationOutcome {
            ok: bool_field(&v, "ok"),
            reachable: bool_field(&v, "reachable"),
            message: str_field(&v, "message"),
            models: str_list(v.get("models")),
            resolved_base_url: opt_str_field(&v, "resolved_base_url"),
        })
    }

    // MARK: OAuth Accounts

    /// List OAuth/external account providers and status (`GET /api/providers/oauth`).
    pub async fn oauth_providers(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<OAuthProviderInfo>> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/providers/oauth", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("list OAuth account providers", e))?;
        let providers = v
            .get("providers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|row| OAuthProviderInfo {
                        id: str_field(row, "id"),
                        name: str_field(row, "name"),
                        flow: str_field(row, "flow"),
                        cli_command: str_field(row, "cli_command"),
                        docs_url: opt_str_field(row, "docs_url").and_then(safe_external_browser_url),
                        disconnect_hint: opt_str_field(row, "disconnect_hint"),
                        disconnect_command: opt_str_field(row, "disconnect_command"),
                        disconnectable: bool_field(row, "disconnectable"),
                        status: parse_oauth_status(row.get("status")),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(providers)
    }

    /// Start an OAuth login session (`POST /api/providers/oauth/{provider_id}/start`).
    /// Sanitizes returned verification/auth URLs so only `http`/`https` links can open.
    pub async fn oauth_start(
        &self,
        gateway_id: String,
        provider_id: String,
        profile: Option<String>,
    ) -> Result<OAuthStartSession> {
        let p = clean_profile(profile.as_deref());
        let seg = path_segment(provider_id.trim())?;
        let path = query_url(&format!("/api/providers/oauth/{seg}/start"), p, &[]);
        let v = self
            .http(&gateway_id, "POST", &path, p, Some(json!({})))
            .await
            .map_err(|e| map_old_gateway_error("start OAuth login", e))?;
        Ok(OAuthStartSession {
            session_id: str_field(&v, "session_id"),
            flow: str_field(&v, "flow"),
            user_code: opt_str_field(&v, "user_code"),
            verification_url: opt_str_field(&v, "verification_url").and_then(safe_external_browser_url),
            auth_url: opt_str_field(&v, "auth_url").and_then(safe_external_browser_url),
            expires_in: opt_u64(&v, "expires_in"),
            poll_interval: opt_u64(&v, "poll_interval"),
        })
    }

    /// Submit a pasted PKCE authorization code (`POST /api/providers/oauth/{provider_id}/submit`).
    pub async fn oauth_submit(
        &self,
        gateway_id: String,
        provider_id: String,
        session_id: String,
        code: String,
        profile: Option<String>,
    ) -> Result<OAuthSubmitOutcome> {
        let p = clean_profile(profile.as_deref());
        let seg = path_segment(provider_id.trim())?;
        let path = query_url(&format!("/api/providers/oauth/{seg}/submit"), p, &[]);
        let body = json!({
            "session_id": session_id.trim(),
            "code": code.trim(),
        });
        let v = self
            .http(&gateway_id, "POST", &path, p, Some(body))
            .await
            .map_err(|e| map_old_gateway_error("submit OAuth authorization code", e))?;
        Ok(OAuthSubmitOutcome {
            ok: bool_field(&v, "ok"),
            message: opt_str_field(&v, "message"),
            error: opt_str_field(&v, "error"),
        })
    }

    /// Poll an in-flight OAuth session (`GET /api/providers/oauth/{provider_id}/poll/{session_id}`).
    pub async fn oauth_poll(
        &self,
        gateway_id: String,
        provider_id: String,
        session_id: String,
        profile: Option<String>,
    ) -> Result<OAuthPollState> {
        let p = clean_profile(profile.as_deref());
        let prov_seg = path_segment(provider_id.trim())?;
        let sid_seg = path_segment(session_id.trim())?;
        let path = query_url(&format!("/api/providers/oauth/{prov_seg}/poll/{sid_seg}"), p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("poll OAuth login status", e))?;
        Ok(OAuthPollState {
            status: str_field(&v, "status"),
            error_message: opt_str_field(&v, "error_message"),
        })
    }

    /// Cancel an in-flight OAuth login session (`DELETE /api/providers/oauth/sessions/{session_id}`).
    /// `profile` must be the one the session started with, or upstream answers 400 and the
    /// sign-in carries on (`oauth.py:976-981`).
    pub async fn oauth_cancel(
        &self,
        gateway_id: String,
        session_id: String,
        profile: Option<String>,
    ) -> Result<()> {
        let p = clean_profile(profile.as_deref());
        let sid_seg = path_segment(session_id.trim())?;
        let path = query_url(&format!("/api/providers/oauth/sessions/{sid_seg}"), p, &[]);
        let _ = self
            .http(&gateway_id, "DELETE", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("cancel OAuth login", e))?;
        Ok(())
    }

    /// Disconnect a Hermes-managed OAuth provider (`DELETE /api/providers/oauth/{provider_id}`).
    pub async fn oauth_disconnect(
        &self,
        gateway_id: String,
        provider_id: String,
        profile: Option<String>,
    ) -> Result<()> {
        let p = clean_profile(profile.as_deref());
        let seg = path_segment(provider_id.trim())?;
        let path = query_url(&format!("/api/providers/oauth/{seg}"), p, &[]);
        let _ = self
            .http(&gateway_id, "DELETE", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("disconnect OAuth provider", e))?;
        Ok(())
    }

    /// Read Nous free-tier handoff status (`GET /api/providers/oauth/nous/handoff`).
    pub async fn nous_handoff(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<String> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/providers/oauth/nous/handoff", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("read Nous account handoff status", e))?;
        serde_json::to_string(&v).map_err(HermesError::from)
    }

    // MARK: Custom Endpoints

    /// List configured custom OpenAI/Anthropic/Responses endpoints (`GET /api/providers/custom-endpoints`).
    pub async fn custom_endpoints_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<CustomEndpoint>> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/providers/custom-endpoints", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("list custom endpoints", e))?;
        Ok(parse_custom_endpoints(&v))
    }

    /// Probe a custom endpoint before saving (`POST /api/providers/custom-endpoints/validate`).
    pub async fn custom_endpoint_validate(
        &self,
        gateway_id: String,
        request: CustomEndpointUpsertRequest,
    ) -> Result<CustomEndpointValidationOutcome> {
        let base = request.base_url.trim();
        if !base.is_empty() && safe_external_browser_url(base.to_owned()).is_none() {
            return Err(HermesError::InvalidConfig {
                message: "Endpoint URL must start with http:// or https:// and include a host.".into(),
            });
        }
        let body = custom_endpoint_body(&request)?;
        let v = self
            .http(&gateway_id, "POST", "/api/providers/custom-endpoints/validate", None, Some(body))
            .await
            .map_err(|e| map_old_gateway_error("validate custom endpoint", e))?;
        Ok(CustomEndpointValidationOutcome {
            ok: bool_field(&v, "ok"),
            reachable: bool_field(&v, "reachable"),
            message: str_field(&v, "message"),
            models: str_list(v.get("models")),
            model_details: parse_model_details(v.get("model_details")),
            transport_checked: opt_str_field(&v, "transport_checked"),
            resolved_base_url: opt_str_field(&v, "resolved_base_url"),
        })
    }

    /// Create or update a custom endpoint (`POST /api/providers/custom-endpoints`).
    pub async fn custom_endpoint_upsert(
        &self,
        gateway_id: String,
        request: CustomEndpointUpsertRequest,
        profile: Option<String>,
    ) -> Result<CustomEndpointMutationResult> {
        if safe_external_browser_url(request.base_url.trim().to_owned()).is_none() {
            return Err(HermesError::InvalidConfig {
                message: "Endpoint URL must start with http:// or https:// and include a host.".into(),
            });
        }
        let body = custom_endpoint_body(&request)?;
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/providers/custom-endpoints", p, &[]);
        let v = self
            .http(&gateway_id, "POST", &path, p, Some(body))
            .await
            .map_err(|e| map_old_gateway_error("save custom endpoint", e))?;
        Ok(CustomEndpointMutationResult {
            endpoints: parse_custom_endpoints(&v),
            saved_id: opt_str_field(&v, "id"),
        })
    }

    /// Activate a configured custom endpoint as the profile's default (`POST /api/providers/custom-endpoints/{id}/activate`).
    pub async fn custom_endpoint_activate(
        &self,
        gateway_id: String,
        endpoint_id: String,
        profile: Option<String>,
    ) -> Result<CustomEndpointActivated> {
        let p = clean_profile(profile.as_deref());
        let seg = path_segment(endpoint_id.trim())?;
        let path = query_url(&format!("/api/providers/custom-endpoints/{seg}/activate"), p, &[]);
        let v = self
            .http(&gateway_id, "POST", &path, p, Some(json!({})))
            .await
            .map_err(|e| map_old_gateway_error("activate custom endpoint", e))?;
        Ok(CustomEndpointActivated {
            provider: str_field(&v, "provider"),
            model: str_field(&v, "model"),
        })
    }

    /// Remove a custom endpoint (`DELETE /api/providers/custom-endpoints/{id}`).
    pub async fn custom_endpoint_delete(
        &self,
        gateway_id: String,
        endpoint_id: String,
        profile: Option<String>,
    ) -> Result<Vec<CustomEndpoint>> {
        let p = clean_profile(profile.as_deref());
        let seg = path_segment(endpoint_id.trim())?;
        let path = query_url(&format!("/api/providers/custom-endpoints/{seg}"), p, &[]);
        let v = self
            .http(&gateway_id, "DELETE", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("delete custom endpoint", e))?;
        Ok(parse_custom_endpoints(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_endpoint_body_refuses_redacted_and_env_ref_secrets() {
        let base = CustomEndpointUpsertRequest {
            id: Some("local-box".into()),
            name: "Local Box".into(),
            base_url: "http://127.0.0.1:8081/v1".into(),
            model: "qwen".into(),
            api_key: Some("«redacted:sk-1...abcd»".into()),
            api_mode: Some("".into()),
            context_length: None,
            discover_models: true,
            make_default: false,
            models: vec![],
            model_details: vec![],
        };
        let err = custom_endpoint_body(&base).unwrap_err();
        assert!(!err.to_string().contains("sk-1"));

        let mut env_ref = base.clone();
        env_ref.api_key = Some("${CUSTOM_LOCAL_BOX_API_KEY}".into());
        assert!(custom_endpoint_body(&env_ref).is_err());

        let mut cleared = base.clone();
        cleared.api_key = Some("".into());
        let json = custom_endpoint_body(&cleared).unwrap();
        assert_eq!(json.get("api_key").and_then(Value::as_str), Some(""));

        let mut omitted = base;
        omitted.api_key = None;
        let json_omitted = custom_endpoint_body(&omitted).unwrap();
        assert!(json_omitted.get("api_key").is_none());
    }
}
