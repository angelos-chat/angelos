//! Credential Vault RPC connector
//! (`tui_gateway/methods_vault.py:1-234`, `agent/vault_store.py:1-100`,
//! `apps/desktop/src/app/settings/vault-settings.tsx:1-395`,
//! `protocol/gateway-contract.openrpc.json:47642-48290`).
//!
//! Security (`Owner Decision 3`): vault secrets (`password`, `otp_secret`,
//! `card_number`, `cvc`, address lines, and manager master passwords) are never
//! logged, persisted to disk, or echoed by `Debug`, and are scrubbed from any
//! error string returned by the gateway.

use std::fmt;

use serde_json::{json, Map, Value};
use url::Url;

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field, str_list};
use crate::settings::{bool_field, map_old_gateway_error};

// MARK: - UniFFI Types

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct VaultItem {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub origin: Option<String>,
    pub created_at: String,
    pub identifier: Option<String>,
    pub identifier_type: Option<String>,
    pub has_otp: bool,
    pub allowed_origins: Vec<String>,
    pub backend: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct VaultSource {
    pub name: String,
    pub display_name: String,
    pub enabled: bool,
    pub needs_unlock: bool,
    pub unlocked: bool,
    pub installed: bool,
}

/// Request payload for `vault.add` (`apps/desktop/src/app/settings/vault-settings.tsx:214-272`).
/// Custom `Debug` omits all sensitive fields so secrets never reach logs (`Owner Decision 3`).
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct VaultAddRequest {
    pub kind: String,
    pub label: String,
    pub origin: String,
    pub identifier: String,
    pub identifier_type: String,
    pub password: String,
    pub otp_secret: String,
    pub card_number: String,
    pub exp_month: String,
    pub exp_year: String,
    pub cvc: String,
    pub cardholder_name: String,
    pub billing_zip: String,
    pub full_name: String,
    pub address_line1: String,
    pub address_line2: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    pub country: String,
    pub phone: String,
    pub email: String,
}

impl fmt::Debug for VaultAddRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultAddRequest")
            .field("kind", &self.kind)
            .field("label", &self.label)
            .field("origin", &self.origin)
            .field("identifier_type", &self.identifier_type)
            .field("secrets", &"<redacted>")
            .finish()
    }
}

// MARK: - Validation & Secret Construction

fn validate_optional_origin(raw: &str) -> std::result::Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| "Origin must be a valid http:// or https:// URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Origin must be a valid http:// or https:// URL.".to_owned());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Origin must be a valid http:// or https:// URL.".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_vault_add_impl(
    req: &VaultAddRequest,
) -> std::result::Result<(&'static str, String, Option<String>, Map<String, Value>), String> {
    let kind = match req.kind.trim().to_ascii_lowercase().as_str() {
        "login" => "login",
        "payment" => "payment",
        "address" => "address",
        _ => return Err("Unsupported vault item kind.".to_owned()),
    };
    let label = req.label.trim();
    if label.is_empty() {
        return Err("Label is required.".to_owned());
    }
    let origin = validate_optional_origin(&req.origin)?;

    let mut secret = Map::new();
    match kind {
        "login" => {
            let identifier = req.identifier.trim();
            if identifier.is_empty() {
                return Err("Username, email, or phone is required.".to_owned());
            }
            if req.password.trim().is_empty() {
                return Err("Password is required.".to_owned());
            }
            let identifier_type = match req.identifier_type.trim().to_ascii_lowercase().as_str() {
                "email" => "email",
                "phone" => "phone",
                _ => "username",
            };
            secret.insert("identifier".into(), json!(identifier));
            secret.insert("identifier_type".into(), json!(identifier_type));
            secret.insert("password".into(), json!(req.password));
            let otp = req.otp_secret.trim();
            if !otp.is_empty() {
                secret.insert("otp_secret".into(), json!(otp));
            }
        }
        "payment" => {
            let card_number = req.card_number.trim();
            let exp_month = req.exp_month.trim();
            let exp_year = req.exp_year.trim();
            let cvc = req.cvc.trim();
            if card_number.is_empty()
                || exp_month.is_empty()
                || exp_year.is_empty()
                || cvc.is_empty()
            {
                return Err("Card number, expiration month/year, and CVC are required.".to_owned());
            }
            secret.insert("card_number".into(), json!(card_number));
            secret.insert("exp_month".into(), json!(exp_month));
            secret.insert("exp_year".into(), json!(exp_year));
            secret.insert("cvc".into(), json!(cvc));
            insert_optional(&mut secret, "cardholder_name", &req.cardholder_name);
            insert_optional(&mut secret, "billing_zip", &req.billing_zip);
        }
        "address" => {
            let line1 = req.address_line1.trim();
            let city = req.city.trim();
            let postal_code = req.postal_code.trim();
            let country = req.country.trim();
            if line1.is_empty()
                || city.is_empty()
                || postal_code.is_empty()
                || country.is_empty()
            {
                return Err(
                    "Address line 1, city, postal code, and country are required.".to_owned(),
                );
            }
            insert_optional(&mut secret, "full_name", &req.full_name);
            secret.insert("address_line1".into(), json!(line1));
            insert_optional(&mut secret, "address_line2", &req.address_line2);
            secret.insert("city".into(), json!(city));
            insert_optional(&mut secret, "state", &req.state);
            secret.insert("postal_code".into(), json!(postal_code));
            secret.insert("country".into(), json!(country));
            insert_optional(&mut secret, "phone", &req.phone);
            insert_optional(&mut secret, "email", &req.email);
        }
        _ => unreachable!(),
    }

    Ok((kind, label.to_owned(), origin, secret))
}

fn insert_optional(map: &mut Map<String, Value>, key: &str, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        map.insert(key.into(), json!(trimmed));
    }
}

/// Pure validation matching `vault-settings.tsx:214-272` before calling `vault.add`.
#[uniffi::export]
pub fn validate_vault_add(request: VaultAddRequest) -> Option<String> {
    validate_vault_add_impl(&request).err()
}

pub(crate) fn redact_text(mut text: String, secrets: &[&str]) -> String {
    for secret in secrets {
        if !secret.is_empty() && text.contains(secret) {
            text = text.replace(secret, "<redacted>");
        }
    }
    text
}

fn scrub_vault_error(err: HermesError, secrets: &[&str]) -> HermesError {
    match err {
        HermesError::Rpc { code, message } => HermesError::Rpc {
            code,
            message: redact_text(message, secrets),
        },
        HermesError::InvalidConfig { message } => HermesError::InvalidConfig {
            message: redact_text(message, secrets),
        },
        HermesError::Unavailable { message } => HermesError::Unavailable {
            message: redact_text(message, secrets),
        },
        HermesError::Connection { message } => HermesError::Connection {
            message: redact_text(message, secrets),
        },
        HermesError::P2p { kind, message } => HermesError::P2p {
            kind,
            message: redact_text(message, secrets),
        },
        HermesError::Protocol { message } => HermesError::Protocol {
            message: redact_text(message, secrets),
        },
        HermesError::Refused { reason, message } => HermesError::Refused {
            reason,
            message: redact_text(message, secrets),
        },
        HermesError::Storage { message } => HermesError::Storage {
            message: redact_text(message, secrets),
        },
        other => other,
    }
}

// MARK: - Parsers

fn parse_vault_item(v: &Value) -> VaultItem {
    VaultItem {
        id: str_field(v, "id"),
        kind: str_field(v, "kind"),
        label: str_field(v, "label"),
        origin: opt_str_field(v, "origin"),
        created_at: str_field(v, "created_at"),
        identifier: opt_str_field(v, "identifier"),
        identifier_type: opt_str_field(v, "identifier_type"),
        has_otp: bool_field(v, "has_otp"),
        allowed_origins: str_list(v.get("allowed_origins")),
        backend: str_field(v, "backend"),
    }
}

fn parse_vault_source(v: &Value) -> VaultSource {
    VaultSource {
        name: str_field(v, "name"),
        display_name: str_field(v, "display_name"),
        enabled: bool_field(v, "enabled"),
        needs_unlock: bool_field(v, "needs_unlock"),
        unlocked: bool_field(v, "unlocked"),
        installed: bool_field(v, "installed"),
    }
}

// MARK: - HermesClient RPC Methods

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// List stored vault item metadata (`vault.list`, never includes secrets).
    pub async fn vault_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<VaultItem>> {
        let p = with_profile(params(json!({})), &profile);
        let value = self
            .call(&gateway_id, "vault.list", p)
            .await
            .map_err(|e| map_old_gateway_error("list credential vault items", e))?;
        let items = value
            .get("items")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().map(parse_vault_item).collect())
            .unwrap_or_default();
        Ok(items)
    }

    /// List configured credential vault backends (`vault.sources`).
    pub async fn vault_sources(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<VaultSource>> {
        let p = with_profile(params(json!({})), &profile);
        let value = self
            .call(&gateway_id, "vault.sources", p)
            .await
            .map_err(|e| map_old_gateway_error("list credential vault sources", e))?;
        let sources = value
            .get("sources")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().map(parse_vault_source).collect())
            .unwrap_or_default();
        Ok(sources)
    }

    /// Enable or disable an external credential source (`vault.source.set`).
    pub async fn vault_source_set(
        &self,
        gateway_id: String,
        name: String,
        enabled: bool,
        profile: Option<String>,
    ) -> Result<bool> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Vault source name is required.".into(),
            });
        }
        let p = with_profile(params(json!({ "name": trimmed, "enabled": enabled })), &profile);
        let value = self
            .call(&gateway_id, "vault.source.set", p)
            .await
            .map_err(|e| map_old_gateway_error("update credential vault sources", e))?;
        Ok(value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(enabled))
    }

    /// Unlock a locked credential source (`vault.unlock`). Password is never logged or persisted.
    pub async fn vault_unlock(
        &self,
        gateway_id: String,
        name: String,
        password: String,
        profile: Option<String>,
    ) -> Result<bool> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Vault source name is required.".into(),
            });
        }
        if password.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Master password is required.".into(),
            });
        }
        let p = with_profile(
            params(json!({ "name": trimmed, "password": password })),
            &profile,
        );
        let value = self.call(&gateway_id, "vault.unlock", p).await.map_err(|e| {
            let mapped = map_old_gateway_error("unlock credential vault sources", e);
            scrub_vault_error(mapped, &[&password])
        })?;
        Ok(value
            .get("unlocked")
            .and_then(Value::as_bool)
            .unwrap_or(true))
    }

    /// Lock a credential source or all sources (`vault.lock`).
    pub async fn vault_lock(
        &self,
        gateway_id: String,
        name: Option<String>,
        profile: Option<String>,
    ) -> Result<bool> {
        let cleaned_name = name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let body = match cleaned_name {
            Some(n) => json!({ "name": n }),
            None => json!({}),
        };
        let p = with_profile(params(body), &profile);
        let value = self
            .call(&gateway_id, "vault.lock", p)
            .await
            .map_err(|e| map_old_gateway_error("lock credential vault sources", e))?;
        Ok(value
            .get("locked")
            .and_then(Value::as_bool)
            .unwrap_or(true))
    }

    /// Store a credential item in the encrypted vault (`vault.add`). Returns the created item id.
    pub async fn vault_add(
        &self,
        gateway_id: String,
        request: VaultAddRequest,
        profile: Option<String>,
    ) -> Result<String> {
        let (kind, label, origin, secret) =
            validate_vault_add_impl(&request).map_err(|message| HermesError::InvalidConfig {
                message,
            })?;
        let mut body = Map::new();
        body.insert("kind".into(), json!(kind));
        body.insert("label".into(), json!(label));
        if let Some(orig) = origin {
            body.insert("origin".into(), json!(orig));
        }
        body.insert("secret".into(), Value::Object(secret));
        let p = with_profile(params(Value::Object(body)), &profile);
        let value = self.call(&gateway_id, "vault.add", p).await.map_err(|e| {
            let mapped = map_old_gateway_error("add credential vault items", e);
            scrub_vault_error(
                mapped,
                &[
                    &request.password,
                    &request.otp_secret,
                    &request.card_number,
                    &request.cvc,
                    &request.address_line1,
                ],
            )
        })?;
        Ok(str_field(&value, "id"))
    }

    /// Delete a stored credential item by id (`vault.remove`).
    pub async fn vault_remove(
        &self,
        gateway_id: String,
        id: String,
        profile: Option<String>,
    ) -> Result<bool> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Vault item id is required.".into(),
            });
        }
        let p = with_profile(params(json!({ "id": trimmed })), &profile);
        let value = self
            .call(&gateway_id, "vault.remove", p)
            .await
            .map_err(|e| map_old_gateway_error("remove credential vault items", e))?;
        Ok(bool_field(&value, "removed"))
    }
}

// MARK: - Unit Tests

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_request(kind: &str, label: &str) -> VaultAddRequest {
        VaultAddRequest {
            kind: kind.into(),
            label: label.into(),
            origin: String::new(),
            identifier: String::new(),
            identifier_type: "username".into(),
            password: String::new(),
            otp_secret: String::new(),
            card_number: String::new(),
            exp_month: String::new(),
            exp_year: String::new(),
            cvc: String::new(),
            cardholder_name: String::new(),
            billing_zip: String::new(),
            full_name: String::new(),
            address_line1: String::new(),
            address_line2: String::new(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country: String::new(),
            phone: String::new(),
            email: String::new(),
        }
    }

    #[test]
    fn vault_add_validation_enforces_required_fields_and_origin() {
        let mut req = empty_request("login", "GitHub");
        assert!(validate_vault_add(req.clone()).is_some());

        req.identifier = "octocat".into();
        req.password = "hunter2-secret-pass".into();
        req.origin = "javascript:alert(1)".into();
        assert!(validate_vault_add(req.clone()).is_some());

        req.origin = "https://github.com/login".into();
        assert_eq!(validate_vault_add(req.clone()), None);
        // Custom Debug must never echo secret fields.
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("hunter2-secret-pass"));
        assert!(dbg.contains("<redacted>"));

        let mut pay = empty_request("payment", "Corp Visa");
        assert!(validate_vault_add(pay.clone()).is_some());
        pay.card_number = "4242000000004242".into();
        pay.exp_month = "12".into();
        pay.exp_year = "2030".into();
        pay.cvc = "987".into();
        assert_eq!(validate_vault_add(pay.clone()), None);
        assert!(!format!("{pay:?}").contains("4242000000004242"));
        assert!(!format!("{pay:?}").contains("987"));
    }

    #[test]
    fn error_scrubber_masks_submitted_secrets() {
        let err = HermesError::Rpc {
            code: 5095,
            message: "unlock rejected password=super-secret-master-pw!".into(),
        };
        let scrubbed = scrub_vault_error(err, &["super-secret-master-pw!"]);
        let text = format!("{scrubbed:?}");
        assert!(!text.contains("super-secret-master-pw!"));
        assert!(text.contains("<redacted>"));
    }
}
