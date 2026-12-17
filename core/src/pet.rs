//! Batch 9 Slice 6: Pet companion RPC client (`pet.*`) and event decoders.
//!
//! Upstream references:
//! - `tui_gateway/methods_session.py:1491-1764` (`pet.info`, `pet.info.meta`, `pet.gallery`,
//!   `pet.select`, `pet.remove`, `pet.rename`, `pet.export`, `pet.thumb`, `pet.disable`,
//!   `pet.scale`, `pet.cancel`, `pet.generate.status`, `pet.generate`, `pet.hatch`)
//! - `tui_gateway/contracts/projects_pets.py:316-481`
//! - `tui_gateway/contracts/billing_delegation_pets.py:511-607`
//! - `tui_gateway/contracts/events.py:820-851` (`pet.changed`, `pet.generate.progress`, `pet.hatch.progress`)
//! - `apps/desktop/src/store/pet-generate.ts:35-36` (`GENERATE_TIMEOUT_MS = 420_000`, `HATCH_TIMEOUT_MS = 3_600_000`)

use std::collections::HashMap;
use std::fmt;

use serde_json::{json, Map, Value};

use crate::canonical::Params;
use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{opt_f64_field, opt_str_field, opt_u32_field, str_field, str_list};
use crate::settings::{bool_field, map_old_gateway_error};
use crate::workspace::decode_base64;

/// `apps/desktop/src/store/pet-generate.ts:35`.
const PET_GENERATE_TIMEOUT_MS: u64 = 420_000;
/// `apps/desktop/src/store/pet-generate.ts:36`.
const PET_HATCH_TIMEOUT_MS: u64 = 3_600_000;

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct PetInfoOutcome {
    pub enabled: bool,
    pub slug: Option<String>,
    pub display_name: Option<String>,
    pub mime: Option<String>,
    pub spritesheet_base64: Option<String>,
    pub spritesheet_revision: Option<String>,
    pub spritesheet_unchanged: bool,
    pub frame_w: Option<u32>,
    pub frame_h: Option<u32>,
    pub frames_per_state: Option<u32>,
    pub frames_by_state: HashMap<String, u32>,
    pub frames_by_row: HashMap<String, u32>,
    pub loop_ms: Option<u32>,
    pub scale: Option<f64>,
    pub state_rows: Vec<String>,
}

impl fmt::Debug for PetInfoOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PetInfoOutcome")
            .field("enabled", &self.enabled)
            .field("slug", &self.slug)
            .field("display_name", &self.display_name)
            .field("mime", &self.mime)
            .field(
                "spritesheet_base64",
                &self.spritesheet_base64.as_ref().map(|s| format!("<{} b64 chars>", s.len())),
            )
            .field("spritesheet_revision", &self.spritesheet_revision)
            .field("spritesheet_unchanged", &self.spritesheet_unchanged)
            .field("frame_w", &self.frame_w)
            .field("frame_h", &self.frame_h)
            .field("frames_per_state", &self.frames_per_state)
            .field("scale", &self.scale)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetInfoMetaOutcome {
    pub enabled: bool,
    pub slug: Option<String>,
    pub display_name: Option<String>,
    pub scale: Option<f64>,
    pub spritesheet_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetGalleryEntry {
    pub slug: String,
    pub display_name: String,
    pub installed: bool,
    pub spritesheet_url: String,
    pub curated: Option<bool>,
    pub generated: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetGalleryOutcome {
    pub enabled: bool,
    pub active: String,
    pub pets: Vec<PetGalleryEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetSlugOutcome {
    pub ok: bool,
    pub slug: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetScaleOutcome {
    pub ok: bool,
    pub scale: f64,
}

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct PetExportOutcome {
    pub ok: bool,
    pub filename: String,
    pub zip_bytes: Vec<u8>,
}

impl fmt::Debug for PetExportOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PetExportOutcome")
            .field("ok", &self.ok)
            .field("filename", &self.filename)
            .field("zip_bytes", &format!("<{} bytes>", self.zip_bytes.len()))
            .finish()
    }
}

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct PetThumbOutcome {
    pub ok: bool,
    pub slug: String,
    pub data_uri: Option<String>,
}

impl fmt::Debug for PetThumbOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PetThumbOutcome")
            .field("ok", &self.ok)
            .field("slug", &self.slug)
            .field("data_uri", &self.data_uri.as_ref().map(|s| format!("<{} chars>", s.len())))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetGenProviderEntry {
    pub name: String,
    pub label: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetGenerateStatusOutcome {
    pub available: bool,
    pub providers: Vec<PetGenProviderEntry>,
}

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct PetDraftEntry {
    pub index: u32,
    pub data_uri: String,
}

impl fmt::Debug for PetDraftEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PetDraftEntry")
            .field("index", &self.index)
            .field("data_uri", &format!("<{} chars>", self.data_uri.len()))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetGenerateOutcome {
    pub ok: bool,
    pub token: String,
    pub drafts: Vec<PetDraftEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetHatchOutcome {
    pub ok: bool,
    pub slug: String,
    pub display_name: String,
    pub warnings: Vec<String>,
    pub pet: PetInfoOutcome,
}

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct PetGenerateProgressEvent {
    pub token: String,
    pub count: u32,
    pub index: Option<u32>,
    pub data_uri: Option<String>,
}

impl fmt::Debug for PetGenerateProgressEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PetGenerateProgressEvent")
            .field("token", &self.token)
            .field("count", &self.count)
            .field("index", &self.index)
            .field("data_uri", &self.data_uri.as_ref().map(|s| format!("<{} chars>", s.len())))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PetHatchProgressEvent {
    pub event: String,
    pub detail: Option<String>,
    pub state: Option<String>,
    pub done: Option<String>,
    pub total: Option<String>,
}

fn require_non_empty(field: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(HermesError::InvalidConfig {
            message: format!("{field} is required."),
        });
    }
    Ok(trimmed.to_owned())
}

fn u32_map(v: Option<&Value>) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    let Some(obj) = v.and_then(Value::as_object) else {
        return out;
    };
    for (k, val) in obj {
        if let Some(n) = val.as_u64().and_then(|u| u32::try_from(u).ok()) {
            out.insert(k.clone(), n);
        }
    }
    out
}

fn parse_pet_info(v: &Value, default_enabled: bool) -> PetInfoOutcome {
    let enabled = v
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(default_enabled);
    PetInfoOutcome {
        enabled,
        slug: opt_str_field(v, "slug"),
        display_name: opt_str_field(v, "displayName"),
        mime: opt_str_field(v, "mime"),
        spritesheet_base64: opt_str_field(v, "spritesheetBase64"),
        spritesheet_revision: opt_str_field(v, "spritesheetRevision"),
        spritesheet_unchanged: bool_field(v, "spritesheetUnchanged"),
        frame_w: opt_u32_field(v, "frameW"),
        frame_h: opt_u32_field(v, "frameH"),
        frames_per_state: opt_u32_field(v, "framesPerState"),
        frames_by_state: u32_map(v.get("framesByState")),
        frames_by_row: u32_map(v.get("framesByRow")),
        loop_ms: opt_u32_field(v, "loopMs"),
        scale: opt_f64_field(v, "scale"),
        state_rows: str_list(v.get("stateRows")),
    }
}

fn parse_pet_meta(v: &Value) -> PetInfoMetaOutcome {
    PetInfoMetaOutcome {
        enabled: bool_field(v, "enabled"),
        slug: opt_str_field(v, "slug"),
        display_name: opt_str_field(v, "displayName"),
        scale: opt_f64_field(v, "scale"),
        spritesheet_revision: opt_str_field(v, "spritesheetRevision"),
    }
}

fn parse_slug_outcome(v: &Value) -> PetSlugOutcome {
    PetSlugOutcome {
        ok: bool_field(v, "ok"),
        slug: str_field(v, "slug"),
        display_name: opt_str_field(v, "displayName"),
    }
}

fn insert_optional_str(map: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(raw) = value {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            map.insert(key.into(), Value::String(trimmed.to_owned()));
        }
    }
}

/// Decode the `pet.changed` JSON-RPC notification payload (`contracts: PetChangedPayload`).
#[uniffi::export]
pub fn parse_pet_changed_event(payload_json: String) -> Result<PetInfoMetaOutcome> {
    let v: Value = serde_json::from_str(&payload_json)?;
    Ok(parse_pet_meta(&v))
}

/// Decode `pet.generate.progress` notification payload (`contracts: PetGenerateProgressPayload`).
#[uniffi::export]
pub fn parse_pet_generate_progress_event(payload_json: String) -> Result<PetGenerateProgressEvent> {
    let v: Value = serde_json::from_str(&payload_json)?;
    Ok(PetGenerateProgressEvent {
        token: str_field(&v, "token"),
        count: opt_u32_field(&v, "count").unwrap_or(0),
        index: opt_u32_field(&v, "index"),
        data_uri: opt_str_field(&v, "dataUri"),
    })
}

/// Decode `pet.hatch.progress` notification payload (`contracts: PetHatchProgressPayload`).
#[uniffi::export]
pub fn parse_pet_hatch_progress_event(payload_json: String) -> Result<PetHatchProgressEvent> {
    let v: Value = serde_json::from_str(&payload_json)?;
    Ok(PetHatchProgressEvent {
        event: str_field(&v, "event"),
        detail: opt_str_field(&v, "detail"),
        state: opt_str_field(&v, "state"),
        done: opt_str_field(&v, "done"),
        total: opt_str_field(&v, "total"),
    })
}

fn pet_params(profile: &Option<String>, v: Value) -> Params {
    with_profile(params(v), profile)
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Active pet spritesheet + geometry (`pet.info`, `projects_pets.py:343`).
    pub async fn pet_info(
        &self,
        gateway_id: String,
        profile: Option<String>,
        known_revision: Option<String>,
    ) -> Result<PetInfoOutcome> {
        let mut obj = Map::new();
        insert_optional_str(&mut obj, "knownRevision", known_revision);
        let p = pet_params(&profile, Value::Object(obj));
        let v = self
            .call(&gateway_id, "pet.info", p)
            .await
            .map_err(|e| map_old_gateway_error("load active pet", e))?;
        Ok(parse_pet_info(&v, false))
    }

    /// Cheap active-pet revision check (`pet.info.meta`, `projects_pets.py:355`).
    pub async fn pet_info_meta(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<PetInfoMetaOutcome> {
        let p = pet_params(&profile, json!({}));
        let v = self
            .call(&gateway_id, "pet.info.meta", p)
            .await
            .map_err(|e| map_old_gateway_error("check active pet metadata", e))?;
        Ok(parse_pet_meta(&v))
    }

    /// Petdex gallery & install state (`pet.gallery`, `projects_pets.py:414`).
    pub async fn pet_gallery(
        &self,
        gateway_id: String,
        profile: Option<String>,
        local_only: bool,
    ) -> Result<PetGalleryOutcome> {
        let p = pet_params(&profile, json!({ "localOnly": local_only }));
        let v = self
            .call(&gateway_id, "pet.gallery", p)
            .await
            .map_err(|e| map_old_gateway_error("load pet gallery", e))?;
        let pets = v
            .get("pets")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|row| PetGalleryEntry {
                        slug: str_field(row, "slug"),
                        display_name: str_field(row, "displayName"),
                        installed: bool_field(row, "installed"),
                        spritesheet_url: str_field(row, "spritesheetUrl"),
                        curated: row.get("curated").and_then(Value::as_bool),
                        generated: bool_field(row, "generated"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(PetGalleryOutcome {
            enabled: bool_field(&v, "enabled"),
            active: str_field(&v, "active"),
            pets,
        })
    }

    /// Adopt/activate a pet (`pet.select`, `projects_pets.py:428`).
    pub async fn pet_select(
        &self,
        gateway_id: String,
        profile: Option<String>,
        slug: String,
    ) -> Result<PetSlugOutcome> {
        let clean_slug = require_non_empty("Pet slug", &slug)?;
        let p = pet_params(&profile, json!({ "slug": clean_slug }));
        let v = self
            .call(&gateway_id, "pet.select", p)
            .await
            .map_err(|e| map_old_gateway_error("select pet", e))?;
        Ok(parse_slug_outcome(&v))
    }

    /// Uninstall/remove a pet (`pet.remove`, `projects_pets.py:430`).
    pub async fn pet_remove(
        &self,
        gateway_id: String,
        profile: Option<String>,
        slug: String,
    ) -> Result<PetSlugOutcome> {
        let clean_slug = require_non_empty("Pet slug", &slug)?;
        let p = pet_params(&profile, json!({ "slug": clean_slug }));
        let v = self
            .call(&gateway_id, "pet.remove", p)
            .await
            .map_err(|e| map_old_gateway_error("remove pet", e))?;
        Ok(parse_slug_outcome(&v))
    }

    /// Rename a pet's display name (`pet.rename`, `projects_pets.py:438`).
    pub async fn pet_rename(
        &self,
        gateway_id: String,
        profile: Option<String>,
        slug: String,
        name: String,
    ) -> Result<PetSlugOutcome> {
        let clean_slug = require_non_empty("Pet slug", &slug)?;
        let clean_name = require_non_empty("Pet name", &name)?;
        let p = pet_params(&profile, json!({ "slug": clean_slug, "name": clean_name }));
        let v = self
            .call(&gateway_id, "pet.rename", p)
            .await
            .map_err(|e| map_old_gateway_error("rename pet", e))?;
        Ok(parse_slug_outcome(&v))
    }

    /// Disable the active pet display (`pet.disable`, `projects_pets.py:467`).
    pub async fn pet_disable(&self, gateway_id: String, profile: Option<String>) -> Result<bool> {
        let p = pet_params(&profile, json!({}));
        let v = self
            .call(&gateway_id, "pet.disable", p)
            .await
            .map_err(|e| map_old_gateway_error("disable pet display", e))?;
        Ok(bool_field(&v, "ok"))
    }

    /// Persist `display.pet.scale` (`pet.scale`, `projects_pets.py:480`).
    pub async fn pet_scale(
        &self,
        gateway_id: String,
        profile: Option<String>,
        scale: f64,
    ) -> Result<PetScaleOutcome> {
        if !scale.is_finite() {
            return Err(HermesError::InvalidConfig {
                message: "Pet scale must be a finite number.".into(),
            });
        }
        let p = pet_params(&profile, json!({ "scale": scale }));
        let v = self
            .call(&gateway_id, "pet.scale", p)
            .await
            .map_err(|e| map_old_gateway_error("update pet scale", e))?;
        Ok(PetScaleOutcome {
            ok: bool_field(&v, "ok"),
            scale: opt_f64_field(&v, "scale").unwrap_or(scale),
        })
    }

    /// Export an installed pet as `.zip` bytes (`pet.export`, `projects_pets.py:448`).
    pub async fn pet_export(
        &self,
        gateway_id: String,
        profile: Option<String>,
        slug: String,
    ) -> Result<PetExportOutcome> {
        let clean_slug = require_non_empty("Pet slug", &slug)?;
        let p = pet_params(&profile, json!({ "slug": clean_slug }));
        let v = self
            .call(&gateway_id, "pet.export", p)
            .await
            .map_err(|e| map_old_gateway_error("export pet", e))?;
        let zip_b64 = str_field(&v, "zipBase64");
        let zip_bytes = if zip_b64.is_empty() {
            Vec::new()
        } else {
            decode_base64(&zip_b64).ok_or_else(|| HermesError::Protocol {
                message: "Pet export returned invalid base64 archive.".into(),
            })?
        };
        Ok(PetExportOutcome {
            ok: bool_field(&v, "ok"),
            filename: str_field(&v, "filename"),
            zip_bytes,
        })
    }

    /// Idle-frame thumbnail PNG data URI (`pet.thumb`, `projects_pets.py:464`).
    pub async fn pet_thumb(
        &self,
        gateway_id: String,
        profile: Option<String>,
        slug: String,
        url: Option<String>,
    ) -> Result<PetThumbOutcome> {
        let clean_slug = require_non_empty("Pet slug", &slug)?;
        let mut obj = Map::new();
        obj.insert("slug".into(), Value::String(clean_slug));
        insert_optional_str(&mut obj, "url", url);
        let p = pet_params(&profile, Value::Object(obj));
        let v = self
            .call(&gateway_id, "pet.thumb", p)
            .await
            .map_err(|e| map_old_gateway_error("load pet thumbnail", e))?;
        Ok(PetThumbOutcome {
            ok: bool_field(&v, "ok"),
            slug: str_field(&v, "slug"),
            data_uri: opt_str_field(&v, "dataUri"),
        })
    }

    /// Whether custom pet generation is available (`pet.generate.status`, `billing_delegation_pets.py:536`).
    pub async fn pet_generate_status(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<PetGenerateStatusOutcome> {
        let p = pet_params(&profile, json!({}));
        let v = self
            .call(&gateway_id, "pet.generate.status", p)
            .await
            .map_err(|e| map_old_gateway_error("check pet generation status", e))?;
        let providers = v
            .get("providers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|row| PetGenProviderEntry {
                        name: str_field(row, "name"),
                        label: str_field(row, "label"),
                        is_default: bool_field(row, "default"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(PetGenerateStatusOutcome {
            available: bool_field(&v, "available"),
            providers,
        })
    }

    /// Generate base-look drafts (`pet.generate`, `billing_delegation_pets.py:561`).
    #[allow(clippy::too_many_arguments)]
    pub async fn pet_generate(
        &self,
        gateway_id: String,
        profile: Option<String>,
        prompt: Option<String>,
        reference_image: Option<String>,
        count: Option<u32>,
        style: Option<String>,
        provider: Option<String>,
    ) -> Result<PetGenerateOutcome> {
        let mut obj = Map::new();
        insert_optional_str(&mut obj, "prompt", prompt);
        insert_optional_str(&mut obj, "referenceImage", reference_image);
        if !obj.contains_key("prompt") && !obj.contains_key("referenceImage") {
            return Err(HermesError::InvalidConfig {
                message: "Enter a prompt or provide a reference image to generate a pet.".into(),
            });
        }
        if let Some(c) = count {
            obj.insert("count".into(), Value::from(c));
        }
        insert_optional_str(&mut obj, "style", style);
        insert_optional_str(&mut obj, "provider", provider);
        let p = pet_params(&profile, Value::Object(obj));
        let v = self
            .call_timed(&gateway_id, "pet.generate", p, PET_GENERATE_TIMEOUT_MS)
            .await
            .map_err(|e| map_old_gateway_error("generate pet drafts", e))?;
        let drafts = v
            .get("drafts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|d| PetDraftEntry {
                        index: opt_u32_field(d, "index").unwrap_or(0),
                        data_uri: str_field(d, "dataUri"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(PetGenerateOutcome {
            ok: bool_field(&v, "ok"),
            token: str_field(&v, "token"),
            drafts,
        })
    }

    /// Hatch a chosen draft into a full spritesheet (`pet.hatch`, `billing_delegation_pets.py:605`).
    #[allow(clippy::too_many_arguments)]
    pub async fn pet_hatch(
        &self,
        gateway_id: String,
        profile: Option<String>,
        token: String,
        name: String,
        cancel_token: Option<String>,
        index: Option<u32>,
        description: Option<String>,
        prompt: Option<String>,
        style: Option<String>,
        provider: Option<String>,
    ) -> Result<PetHatchOutcome> {
        let clean_token = require_non_empty("Draft token", &token)?;
        let clean_name = require_non_empty("Pet name", &name)?;
        let mut obj = Map::new();
        obj.insert("token".into(), Value::String(clean_token));
        obj.insert("name".into(), Value::String(clean_name));
        insert_optional_str(&mut obj, "cancelToken", cancel_token);
        if let Some(i) = index {
            obj.insert("index".into(), Value::from(i));
        }
        insert_optional_str(&mut obj, "description", description);
        insert_optional_str(&mut obj, "prompt", prompt);
        insert_optional_str(&mut obj, "style", style);
        insert_optional_str(&mut obj, "provider", provider);
        let p = pet_params(&profile, Value::Object(obj));
        let v = self
            .call_timed(&gateway_id, "pet.hatch", p, PET_HATCH_TIMEOUT_MS)
            .await
            .map_err(|e| map_old_gateway_error("hatch pet spritesheet", e))?;
        let warnings = v
            .get("warnings")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|w| match w {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let pet = v
            .get("pet")
            .map(|pv| parse_pet_info(pv, false))
            .unwrap_or_else(|| parse_pet_info(&Value::Null, false));
        Ok(PetHatchOutcome {
            ok: bool_field(&v, "ok"),
            slug: str_field(&v, "slug"),
            display_name: str_field(&v, "displayName"),
            warnings,
            pet,
        })
    }

    /// Cancel an in-flight generate/hatch token (`pet.cancel`, `billing_delegation_pets.py:519`).
    pub async fn pet_cancel(
        &self,
        gateway_id: String,
        profile: Option<String>,
        token: Option<String>,
    ) -> Result<bool> {
        let mut obj = Map::new();
        insert_optional_str(&mut obj, "token", token);
        let p = pet_params(&profile, Value::Object(obj));
        let v = self
            .call(&gateway_id, "pet.cancel", p)
            .await
            .map_err(|e| map_old_gateway_error("cancel pet generation", e))?;
        Ok(bool_field(&v, "ok"))
    }
}
