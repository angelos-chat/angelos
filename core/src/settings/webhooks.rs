//! Webhook subscription CRUD REST connector
//! (`hermes_cli/web_routers/ops.py:158-295`, `apps/desktop/src/api/messaging.ts:188-239`,
//! `apps/desktop/src/app/webhooks/index.tsx`).

use std::fmt;

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::http::path_segment;
use crate::protocol::{opt_str_field, str_field};
use crate::settings::{bool_field, clean_profile, map_old_gateway_error, query_url};

// MARK: - UniFFI Types

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WebhookRoute {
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

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WebhooksState {
    pub enabled: bool,
    pub subscriptions: Vec<WebhookRoute>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WebhookEnableOutcome {
    pub ok: bool,
    pub enabled: bool,
    pub hot_reloaded: bool,
    pub needs_restart: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WebhookCreateRequest {
    pub name: String,
    pub description: String,
    pub events: Vec<String>,
    pub deliver: String,
    pub deliver_only: bool,
    pub prompt: String,
    pub skills: Vec<String>,
}

/// Returned once on webhook creation (`webhooks/index.tsx:505`).
/// `secret` is omitted from `Debug` formatting so logs never record it (`Owner Decision 3`).
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct WebhookCreateOutcome {
    pub route: WebhookRoute,
    pub secret: String,
}

impl fmt::Debug for WebhookCreateOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookCreateOutcome")
            .field("route", &self.route)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Local validation before calling `POST /api/webhooks`. Returns an error string or `None`.
#[uniffi::export]
pub fn validate_webhook_draft(name: String, prompt: String, deliver_only: bool) -> Option<String> {
    if name.trim().is_empty() {
        return Some("Subscription name is required.".into());
    }
    if !deliver_only && prompt.trim().is_empty() {
        return Some("Prompt template is required unless Deliver Only is enabled.".into());
    }
    None
}

fn string_list(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_webhook_route(v: &Value) -> WebhookRoute {
    WebhookRoute {
        name: str_field(v, "name"),
        description: str_field(v, "description"),
        events: string_list(v, "events"),
        deliver: opt_str_field(v, "deliver")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "log".into()),
        deliver_only: bool_field(v, "deliver_only"),
        prompt: str_field(v, "prompt"),
        skills: string_list(v, "skills"),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        url: str_field(v, "url"),
    }
}

fn map_webhook_error(feature: &str, name: &str, err: HermesError) -> HermesError {
    if matches!(
        &err,
        HermesError::Rpc { code: 404, message }
            if message.to_ascii_lowercase().contains(&name.to_ascii_lowercase())
                || message.to_ascii_lowercase().contains("subscription")
                || message.to_ascii_lowercase().contains("webhook")
    ) {
        err
    } else {
        map_old_gateway_error(feature, err)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// List webhook receiver enablement & subscriptions (`GET /api/webhooks`, `ops.py:158`).
    pub async fn webhooks_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<WebhooksState> {
        let url = query_url("/api/webhooks", profile.as_deref(), &[]);
        let v = self
            .http(&gateway_id, "GET", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_old_gateway_error("inspect webhooks", e))?;
        let subscriptions = v
            .get("subscriptions")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(parse_webhook_route).collect())
            .unwrap_or_default();
        Ok(WebhooksState {
            enabled: bool_field(&v, "enabled"),
            subscriptions,
        })
    }

    /// Enable the webhook receiver platform in config (`POST /api/webhooks/enable`, `ops.py:176`).
    pub async fn webhooks_enable(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<WebhookEnableOutcome> {
        let url = query_url("/api/webhooks/enable", profile.as_deref(), &[]);
        let body = clean_profile(profile.as_deref())
            .map(|p| json!({ "profile": p }))
            .unwrap_or_else(|| json!({}));
        let v = self
            .http(&gateway_id, "POST", &url, profile.as_deref(), Some(body))
            .await
            .map_err(|e| map_old_gateway_error("enable webhook receiver", e))?;
        Ok(WebhookEnableOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            hot_reloaded: bool_field(&v, "hot_reloaded"),
            needs_restart: bool_field(&v, "needs_restart"),
        })
    }

    /// Create a webhook subscription (`POST /api/webhooks`, `ops.py:194`).
    /// Never logs the returned one-time `secret` (`Owner Decision 3`).
    pub async fn webhook_create(
        &self,
        gateway_id: String,
        profile: Option<String>,
        request: WebhookCreateRequest,
    ) -> Result<WebhookCreateOutcome> {
        if let Some(msg) = validate_webhook_draft(
            request.name.clone(),
            request.prompt.clone(),
            request.deliver_only,
        ) {
            return Err(HermesError::InvalidConfig { message: msg });
        }

        let name = request.name.trim().to_owned();
        let mut body = Map::new();
        body.insert("name".into(), Value::String(name.clone()));
        body.insert(
            "description".into(),
            Value::String(request.description.trim().to_owned()),
        );
        body.insert(
            "events".into(),
            Value::Array(
                request
                    .events
                    .into_iter()
                    .map(|e| e.trim().to_owned())
                    .filter(|e| !e.is_empty())
                    .map(Value::String)
                    .collect(),
            ),
        );
        let deliver = {
            let t = request.deliver.trim();
            if t.is_empty() {
                "log".to_owned()
            } else {
                t.to_owned()
            }
        };
        body.insert("deliver".into(), Value::String(deliver));
        body.insert("deliver_only".into(), Value::Bool(request.deliver_only));
        body.insert(
            "prompt".into(),
            Value::String(request.prompt.trim().to_owned()),
        );
        body.insert(
            "skills".into(),
            Value::Array(
                request
                    .skills
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .map(Value::String)
                    .collect(),
            ),
        );
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }

        tracing::debug!(webhook = %name, "creating webhook subscription");

        let url = query_url("/api/webhooks", profile.as_deref(), &[]);
        let v = self
            .http(
                &gateway_id,
                "POST",
                &url,
                profile.as_deref(),
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_old_gateway_error("create webhook subscription", e))?;

        let secret = str_field(&v, "secret");
        let route = parse_webhook_route(&v);
        Ok(WebhookCreateOutcome { route, secret })
    }

    /// Delete a webhook subscription (`DELETE /api/webhooks/{name}`, `ops.py:258`).
    pub async fn webhook_delete(
        &self,
        gateway_id: String,
        name: String,
        profile: Option<String>,
    ) -> Result<()> {
        let seg = path_segment(&name)?;
        let path = format!("/api/webhooks/{seg}");
        let url = query_url(&path, profile.as_deref(), &[]);
        self.http(&gateway_id, "DELETE", &url, profile.as_deref(), None)
            .await
            .map_err(|e| map_webhook_error("delete webhook subscription", &name, e))?;
        Ok(())
    }

    /// Toggle `enabled` on an existing webhook subscription (`PUT /api/webhooks/{name}/enabled`, `ops.py:274`).
    pub async fn webhook_set_enabled(
        &self,
        gateway_id: String,
        name: String,
        enabled: bool,
        profile: Option<String>,
    ) -> Result<()> {
        let seg = path_segment(&name)?;
        let path = format!("/api/webhooks/{seg}/enabled");
        let url = query_url(&path, profile.as_deref(), &[]);
        let mut body = Map::new();
        body.insert("enabled".into(), Value::Bool(enabled));
        if let Some(p) = clean_profile(profile.as_deref()) {
            body.insert("profile".into(), Value::String(p.to_owned()));
        }
        self.http(
            &gateway_id,
            "PUT",
            &url,
            profile.as_deref(),
            Some(Value::Object(body)),
        )
        .await
        .map_err(|e| map_webhook_error("toggle webhook subscription", &name, e))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_webhook_draft_checks_name_and_prompt() {
        assert!(validate_webhook_draft("  ".into(), "Run CI".into(), false).is_some());
        assert!(validate_webhook_draft("github".into(), " ".into(), false).is_some());
        assert_eq!(
            validate_webhook_draft("github".into(), "".into(), true),
            None
        );
        assert_eq!(
            validate_webhook_draft("github".into(), "Check PR".into(), false),
            None
        );
    }

    #[test]
    fn create_outcome_debug_redacts_one_time_secret() {
        let outcome = WebhookCreateOutcome {
            route: parse_webhook_route(&json!({
                "name": "ci",
                "deliver": "log",
                "url": "https://gw.example/hooks/ci"
            })),
            secret: "whsec_super_secret_token_999".into(),
        };
        let dbg = format!("{outcome:?}");
        assert!(!dbg.contains("whsec_super_secret_token_999"));
        assert!(dbg.contains("<redacted>"));
    }
}
