//! Profiles admin REST connector (`hermes_cli/web_routers/profiles.py`,
//! `apps/desktop/src/app/profiles/*.tsx`).
//!
//! Covers the REST profile management endpoints (`GET/POST /api/profiles`,
//! `PATCH /api/profiles/{name}`, `SOUL.md`, description, model override,
//! auto-describe, export/import, and setup CLI command). RPC `profiles.describe`,
//! `profiles.configure`, `profiles.create`, and `DELETE /api/profiles/{name}`
//! already live in `crate::bots` and are reused directly.
//!
//! On an SSH or P2P gateway each call's ticket is minted for the profile its path names, and
//! create, rename and delete ride registry grants (`crate::http::native_grant`).

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::http::path_segment;
use crate::protocol::{opt_str_field, str_field};
use crate::settings::{bool_field, map_old_gateway_error};

// MARK: - Slug Validation

/// Validate a custom profile slug against upstream's rule (`create-profile-dialog.tsx:24`):
/// `^[a-z0-9][a-z0-9_-]{0,63}$`.
#[uniffi::export]
pub fn is_valid_profile_slug(name: String) -> bool {
    is_slug(&name)
}

fn is_slug(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn require_custom_slug(name: &str, action: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed == "default" {
        return Err(HermesError::InvalidConfig {
            message: format!("'default' is reserved and cannot be used to {action}."),
        });
    }
    if !is_slug(trimmed) {
        return Err(HermesError::InvalidConfig {
            message: "Profile name must start with a lowercase letter or digit and use only [a-z0-9_-] (max 64 chars).".to_owned(),
        });
    }
    Ok(trimmed.to_owned())
}

fn profile_segment_path(name: &str, suffix: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(HermesError::InvalidConfig {
            message: "Profile name must not be empty.".to_owned(),
        });
    }
    Ok(format!("/api/profiles/{}{}", path_segment(trimmed)?, suffix))
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(Value::as_u64)
        .map(|n| n.min(u64::from(u32::MAX)) as u32)
}

// MARK: - Records

/// Rich profile metadata returned by `GET /api/profiles` (`web_routers/profiles.py:81-98`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileListEntry {
    pub name: String,
    pub path: String,
    pub is_default: bool,
    #[uniffi(default = None)]
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub provider: Option<String>,
    pub has_env: bool,
    pub skill_count: u32,
    pub gateway_running: bool,
    pub description: String,
    pub description_auto: bool,
    pub display_name: String,
    pub bot_title: String,
    #[uniffi(default = None)]
    pub distribution_name: Option<String>,
    #[uniffi(default = None)]
    pub distribution_version: Option<String>,
    #[uniffi(default = None)]
    pub distribution_source: Option<String>,
    pub has_alias: bool,
}

/// Request payload for `POST /api/profiles`.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct ProfileRestCreateRequest {
    pub name: String,
    #[uniffi(default = None)]
    pub clone_from: Option<String>,
    #[uniffi(default = None)]
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub provider: Option<String>,
    #[uniffi(default = None)]
    pub soul: Option<String>,
    #[uniffi(default = true)]
    pub clone_config: bool,
    #[uniffi(default = false)]
    pub no_alias: bool,
}

/// Outcome returned by `POST /api/profiles`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileRestCreateOutcome {
    pub ok: bool,
    pub name: String,
    pub path: String,
    pub soul_set: bool,
    #[uniffi(default = None)]
    pub warning: Option<String>,
}

/// Outcome returned by `PATCH /api/profiles/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileRenameOutcome {
    pub ok: bool,
    pub old_name: String,
    pub new_name: String,
    pub display_name: String,
    pub path: String,
}

/// `SOUL.md` payload from `GET /api/profiles/{name}/soul`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileSoulDocument {
    pub content: String,
    pub exists: bool,
}

/// Outcome from `POST /api/profiles/{name}/describe-auto`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileDescribeAutoOutcome {
    pub ok: bool,
    #[uniffi(default = None)]
    pub reason: Option<String>,
    pub description: String,
    pub description_auto: bool,
}

/// Outcome from `POST /api/profiles/{name}/export`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileExportOutcome {
    pub ok: bool,
    pub archive: String,
}

/// Outcome from `POST /api/profiles/import`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProfileImportOutcome {
    pub ok: bool,
    pub name: String,
    pub path: String,
}

fn parse_profile_entry(v: &Value) -> ProfileListEntry {
    ProfileListEntry {
        name: str_field(v, "name"),
        path: str_field(v, "path"),
        is_default: bool_field(v, "is_default"),
        model: opt_str_field(v, "model"),
        provider: opt_str_field(v, "provider"),
        has_env: bool_field(v, "has_env"),
        skill_count: opt_u32(v, "skill_count").unwrap_or(0),
        gateway_running: bool_field(v, "gateway_running"),
        description: str_field(v, "description"),
        description_auto: bool_field(v, "description_auto"),
        display_name: str_field(v, "display_name"),
        bot_title: str_field(v, "bot_title"),
        distribution_name: opt_str_field(v, "distribution_name"),
        distribution_version: opt_str_field(v, "distribution_version"),
        distribution_source: opt_str_field(v, "distribution_source"),
        has_alias: bool_field(v, "has_alias"),
    }
}

// MARK: - Connector Methods

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// List all profiles via `GET /api/profiles`.
    pub async fn profiles_list_rest(&self, gateway_id: String) -> Result<Vec<ProfileListEntry>> {
        let v = self
            .http(&gateway_id, "GET", "/api/profiles", None, None)
            .await
            .map_err(|e| map_old_gateway_error("list profiles", e))?;
        Ok(v.get("profiles")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(parse_profile_entry).collect())
            .unwrap_or_default())
    }

    /// Create a profile via `POST /api/profiles`, falling back to `PUT /api/profiles/{name}/soul`
    /// when initial `SOUL.md` content was supplied and the gateway reports `soul_set: false`
    /// (`create-profile-dialog.tsx:86-89`).
    pub async fn profile_create_rest(
        &self,
        gateway_id: String,
        req: ProfileRestCreateRequest,
    ) -> Result<ProfileRestCreateOutcome> {
        let name = require_custom_slug(&req.name, "create a profile")?;
        let mut body = Map::new();
        body.insert("name".into(), Value::String(name.clone()));
        body.insert("clone_config".into(), Value::Bool(req.clone_config));
        body.insert("no_alias".into(), Value::Bool(req.no_alias));
        if let Some(cf) = req.clone_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("clone_from".into(), Value::String(cf.to_owned()));
        }
        if let Some(m) = req.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("model".into(), Value::String(m.to_owned()));
        }
        if let Some(p) = req.provider.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("provider".into(), Value::String(p.to_owned()));
        }
        let soul_nonempty = req
            .soul
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        if let Some(ref s) = soul_nonempty {
            body.insert("soul".into(), Value::String(s.clone()));
        }

        let v = self
            .http(&gateway_id, "POST", "/api/profiles", None, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("create profiles", e))?;

        let created_name = opt_str_field(&v, "name").unwrap_or(name);
        let mut soul_set = bool_field(&v, "soul_set");
        let mut warning = opt_str_field(&v, "warning");

        if let Some(soul_text) = soul_nonempty {
            if !soul_set {
                let soul_path = profile_segment_path(&created_name, "/soul")?;
                self.http(
                    &gateway_id,
                    "PUT",
                    &soul_path,
                    None,
                    Some(json!({ "content": soul_text })),
                )
                .await
                .map_err(|e| map_old_gateway_error("save profile SOUL.md", e))?;
                soul_set = true;
                if warning.as_deref().map(|w| w.to_ascii_lowercase().contains("soul")).unwrap_or(false) {
                    warning = None;
                }
            }
        }

        Ok(ProfileRestCreateOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            name: created_name,
            path: str_field(&v, "path"),
            soul_set,
            warning,
        })
    }

    /// Rename a custom profile slug or set the presentation `display_name` on `default`
    /// (`PATCH /api/profiles/{name}`).
    pub async fn profile_rename(
        &self,
        gateway_id: String,
        name: String,
        new_name: String,
    ) -> Result<ProfileRenameOutcome> {
        let current = name.trim();
        let next = new_name.trim();
        if current == "default" {
            // `default` accepts any display_name string (empty clears display_name).
        } else {
            require_custom_slug(next, "rename a profile")?;
        }
        let path = profile_segment_path(current, "")?;
        let v = self
            .http(
                &gateway_id,
                "PATCH",
                &path,
                None,
                Some(json!({ "new_name": next })),
            )
            .await
            .map_err(|e| map_old_gateway_error("rename profiles", e))?;
        if current != "default" {
            // The old name's bound socket (`profile_sockets.rs`) reads a profile that is gone.
            self.profile_sockets().drop_profile(&gateway_id, current);
        }

        Ok(ProfileRenameOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            old_name: opt_str_field(&v, "old_name").unwrap_or_else(|| current.to_owned()),
            new_name: opt_str_field(&v, "new_name")
                .or_else(|| opt_str_field(&v, "name"))
                .unwrap_or_else(|| {
                    if current == "default" {
                        "default".to_owned()
                    } else {
                        next.to_owned()
                    }
                }),
            display_name: str_field(&v, "display_name"),
            path: str_field(&v, "path"),
        })
    }

    /// Fetch `SOUL.md` for a profile (`GET /api/profiles/{name}/soul`).
    pub async fn profile_soul_get(
        &self,
        gateway_id: String,
        name: String,
    ) -> Result<ProfileSoulDocument> {
        let path = profile_segment_path(&name, "/soul")?;
        let v = self
            .http(&gateway_id, "GET", &path, None, None)
            .await
            .map_err(|e| map_old_gateway_error("read profile SOUL.md", e))?;
        Ok(ProfileSoulDocument {
            content: v
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            exists: v.get("exists").and_then(Value::as_bool).unwrap_or(true),
        })
    }

    /// Save `SOUL.md` for a profile (`PUT /api/profiles/{name}/soul`).
    pub async fn profile_soul_set(
        &self,
        gateway_id: String,
        name: String,
        content: String,
    ) -> Result<()> {
        let path = profile_segment_path(&name, "/soul")?;
        self.http(
            &gateway_id,
            "PUT",
            &path,
            None,
            Some(json!({ "content": content })),
        )
        .await
        .map_err(|e| map_old_gateway_error("save profile SOUL.md", e))?;
        Ok(())
    }

    /// Update a profile's description (`PUT /api/profiles/{name}/description`).
    pub async fn profile_description_set(
        &self,
        gateway_id: String,
        name: String,
        description: String,
    ) -> Result<()> {
        let path = profile_segment_path(&name, "/description")?;
        self.http(
            &gateway_id,
            "PUT",
            &path,
            None,
            Some(json!({ "description": description })),
        )
        .await
        .map_err(|e| map_old_gateway_error("update profile description", e))?;
        Ok(())
    }

    /// Update a profile's default provider/model (`PUT /api/profiles/{name}/model`).
    pub async fn profile_model_set(
        &self,
        gateway_id: String,
        name: String,
        provider: Option<String>,
        model: Option<String>,
    ) -> Result<()> {
        let path = profile_segment_path(&name, "/model")?;
        self.http(
            &gateway_id,
            "PUT",
            &path,
            None,
            Some(json!({
                "provider": provider.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
                "model": model.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            })),
        )
        .await
        .map_err(|e| map_old_gateway_error("update profile model", e))?;
        Ok(())
    }

    /// Generate a short description from a profile's identity files (`POST /api/profiles/{name}/describe-auto`).
    pub async fn profile_describe_auto(
        &self,
        gateway_id: String,
        name: String,
        overwrite: bool,
    ) -> Result<ProfileDescribeAutoOutcome> {
        let path = profile_segment_path(&name, "/describe-auto")?;
        let v = self
            .http(
                &gateway_id,
                "POST",
                &path,
                None,
                Some(json!({ "overwrite": overwrite })),
            )
            .await
            .map_err(|e| map_old_gateway_error("auto-describe profiles", e))?;
        Ok(ProfileDescribeAutoOutcome {
            ok: bool_field(&v, "ok"),
            reason: opt_str_field(&v, "reason"),
            description: str_field(&v, "description"),
            description_auto: bool_field(&v, "description_auto"),
        })
    }

    /// Export a profile archive on the gateway host (`POST /api/profiles/{name}/export`).
    /// `extra_files` stages extra root-level files into the archive, file name to text
    /// (`web_models.py:480-482`, `ProfileExport`; desktop's `desktop.json`, `api/profiles.ts`).
    pub async fn profile_export(
        &self,
        gateway_id: String,
        name: String,
        output: Option<String>,
        extra_files: HashMap<String, String>,
    ) -> Result<ProfileExportOutcome> {
        let path = profile_segment_path(&name, "/export")?;
        let mut body = Map::new();
        if let Some(out) = output.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("output".into(), Value::String(out.to_owned()));
        }
        if !extra_files.is_empty() {
            body.insert(
                "extra_files".into(),
                Value::Object(extra_files.into_iter().map(|(file, text)| (file, Value::String(text))).collect()),
            );
        }
        let v = self
            .http(&gateway_id, "POST", &path, None, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("export profiles", e))?;
        Ok(ProfileExportOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            archive: str_field(&v, "archive"),
        })
    }

    /// Import a profile archive on the gateway host (`POST /api/profiles/import`). Ticket-authenticated
    /// gateways (SSH or P2P) refuse it: no ticket the control socket mints may import
    /// (`dashboard_auth/native_http.py:103-104`, and `_redeem_http_ticket` offers no import grant).
    pub async fn profile_import(
        &self,
        gateway_id: String,
        archive: String,
        name: Option<String>,
    ) -> Result<ProfileImportOutcome> {
        let trimmed_archive = archive.trim();
        if trimmed_archive.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Archive path must not be empty.".to_owned(),
            });
        }
        if self.connection(&gateway_id)?.http_target().is_some_and(|t| crate::http::mints_tickets(&t)) {
            return Err(HermesError::Unavailable {
                message: format!(
                    "This gateway does not import profiles over a ticket-authenticated connection (SSH or P2P). Run `hermes profile import {trimmed_archive}` on the gateway host."
                ),
            });
        }
        let mut body = Map::new();
        body.insert("archive".into(), Value::String(trimmed_archive.to_owned()));
        if let Some(n) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let valid = require_custom_slug(n, "import a profile")?;
            body.insert("name".into(), Value::String(valid));
        }
        let v = self
            .http(
                &gateway_id,
                "POST",
                "/api/profiles/import",
                None,
                Some(Value::Object(body)),
            )
            .await
            .map_err(|e| map_old_gateway_error("import profiles", e))?;
        Ok(ProfileImportOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            name: str_field(&v, "name"),
            path: str_field(&v, "path"),
        })
    }

    /// Fetch the CLI setup command for a profile (`GET /api/profiles/{name}/setup-command`).
    pub async fn profile_setup_command(&self, gateway_id: String, name: String) -> Result<String> {
        let path = profile_segment_path(&name, "/setup-command")?;
        let v = self
            .http(&gateway_id, "GET", &path, None, None)
            .await
            .map_err(|e| map_old_gateway_error("read profile setup command", e))?;
        Ok(str_field(&v, "command"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_slug_validation_matches_desktop_regex() {
        assert!(is_valid_profile_slug("work".into()));
        assert!(is_valid_profile_slug("a".into()));
        assert!(is_valid_profile_slug("agent_01-prod".into()));
        assert!(is_valid_profile_slug("a".repeat(64)));

        assert!(!is_valid_profile_slug(String::new()));
        assert!(!is_valid_profile_slug("a".repeat(65)));
        assert!(!is_valid_profile_slug("-leading-dash".into()));
        assert!(!is_valid_profile_slug("_leading_underscore".into()));
        assert!(!is_valid_profile_slug("Work".into()));
        assert!(!is_valid_profile_slug("work space".into()));
        assert!(!is_valid_profile_slug("work/slash".into()));
    }

    #[test]
    fn custom_slug_rejects_default() {
        assert!(require_custom_slug("default", "create a profile").is_err());
        assert!(require_custom_slug("  default ", "rename a profile").is_err());
        assert_eq!(require_custom_slug(" ops-1 ", "create").unwrap(), "ops-1");
    }
}
