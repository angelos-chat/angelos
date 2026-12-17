//! Model, Auxiliary task & Mixture-of-Agents connector methods (`web_routers/models.py`).

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::client::HermesClient;
use crate::protocol::{opt_str_field, str_field, str_list};
use crate::error::{HermesError, Result};
use crate::settings::{bool_field, clean_profile, is_redacted_or_env_ref, map_old_gateway_error, query_url};

/// Model capabilities metadata from `models.dev` / `/api/model/info` & `/api/model/options`.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct SettingsModelCapabilities {
    #[uniffi(default = None)]
    pub supports_tools: Option<bool>,
    #[uniffi(default = None)]
    pub supports_vision: Option<bool>,
    #[uniffi(default = None)]
    pub supports_reasoning: Option<bool>,
    #[uniffi(default = None)]
    pub reasoning: Option<bool>,
    #[uniffi(default = None)]
    pub fast: Option<bool>,
    #[uniffi(default = None)]
    pub ultrafast: Option<bool>,
    #[uniffi(default = None)]
    pub context_window: Option<u64>,
    #[uniffi(default = None)]
    pub max_output_tokens: Option<u64>,
    #[uniffi(default = None)]
    pub model_family: Option<String>,
    #[uniffi(default = None)]
    pub free: Option<bool>,
    #[uniffi(default = None)]
    pub hidden: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct SettingsModelMeta {
    #[uniffi(default = None)]
    pub canonical_model: Option<String>,
    #[uniffi(default = None)]
    pub reasoning_effort: Option<String>,
    #[uniffi(default = None)]
    pub context_length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SettingsModelProvider {
    pub slug: String,
    pub name: String,
    pub models: Vec<String>,
    pub is_current: bool,
    #[uniffi(default = None)]
    pub authenticated: Option<bool>,
    #[uniffi(default = None)]
    pub warning: Option<String>,
    #[uniffi(default = None)]
    pub source: Option<String>,
    #[uniffi(default = None)]
    pub api_url: Option<String>,
    #[uniffi(default = None)]
    pub key_env: Option<String>,
    #[uniffi(default = false)]
    pub is_user_defined: bool,
    pub capabilities: HashMap<String, SettingsModelCapabilities>,
    pub models_meta: HashMap<String, SettingsModelMeta>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SettingsModelOptions {
    #[uniffi(default = None)]
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub provider: Option<String>,
    pub providers: Vec<SettingsModelProvider>,
    #[uniffi(default = None)]
    pub supports_reasoning: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModelInfo {
    pub model: String,
    pub provider: String,
    pub auto_context_length: u64,
    pub config_context_length: u64,
    pub effective_context_length: u64,
    pub capabilities: SettingsModelCapabilities,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RecommendedDefaultModel {
    pub provider: String,
    pub model: String,
    #[uniffi(default = None)]
    pub free_tier: Option<bool>,
}

/// How an auxiliary model update handles `reasoning_effort` (`models.py:413`):
/// - `Untouched`: omit key so the server preserves existing overrides
/// - `Clear`: explicit `null` to inherit from the main agent
/// - `Set`: explicit reasoning level (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`)
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum AuxReasoningUpdate {
    Untouched,
    Clear,
    Set { level: String },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModelAssignmentRequest {
    pub scope: String,
    pub provider: String,
    pub model: String,
    #[uniffi(default = "")]
    pub task: String,
    pub reasoning_effort: AuxReasoningUpdate,
    #[uniffi(default = "")]
    pub base_url: String,
    #[uniffi(default = "")]
    pub api_key: String,
    #[uniffi(default = false)]
    pub confirm_expensive_model: bool,
    #[uniffi(default = None)]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StaleAuxPin {
    pub task: String,
    pub provider: String,
    pub model: String,
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModelSetOutcome {
    pub ok: bool,
    pub confirm_required: bool,
    #[uniffi(default = None)]
    pub confirm_message: Option<String>,
    pub scope: String,
    pub provider: String,
    pub model: String,
    pub base_url: String,
    #[uniffi(default = None)]
    pub notice: Option<String>,
    pub reset: bool,
    pub stale_aux: Vec<StaleAuxPin>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AuxiliaryEffectiveRoute {
    pub provider: String,
    pub model: String,
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AuxiliaryTaskAssignment {
    pub task: String,
    pub provider: String,
    pub model: String,
    pub base_url: String,
    #[uniffi(default = None)]
    pub reasoning_effort: Option<String>,
    pub local_endpoint: bool,
    #[uniffi(default = None)]
    pub label: Option<String>,
    #[uniffi(default = None)]
    pub hint: Option<String>,
    #[uniffi(default = None)]
    pub plugin: Option<String>,
    #[uniffi(default = None)]
    pub inherit_from: Option<String>,
    #[uniffi(default = None)]
    pub effective: Option<AuxiliaryEffectiveRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AuxiliaryModelsState {
    pub tasks: Vec<AuxiliaryTaskAssignment>,
    pub main_provider: String,
    pub main_model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MoaModelSlot {
    pub provider: String,
    pub model: String,
    #[uniffi(default = None)]
    pub reasoning_effort: Option<String>,
    #[uniffi(default = true)]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MoaPreset {
    pub name: String,
    pub reference_models: Vec<MoaModelSlot>,
    pub aggregator: MoaModelSlot,
    #[uniffi(default = None)]
    pub reference_temperature: Option<f64>,
    #[uniffi(default = None)]
    pub aggregator_temperature: Option<f64>,
    #[uniffi(default = None)]
    pub reference_timeout: Option<f64>,
    pub degraded_reference_policy: String,
    #[uniffi(default = None)]
    pub fanout: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MoaConfig {
    pub default_preset: String,
    /// The preset MoA runs with; `""` = MoA off.
    pub active_preset: String,
    pub presets: Vec<MoaPreset>,
}

fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn parse_capabilities(v: Option<&Value>) -> SettingsModelCapabilities {
    let Some(v) = v else {
        return SettingsModelCapabilities::default();
    };
    SettingsModelCapabilities {
        supports_tools: opt_bool(v, "supports_tools"),
        supports_vision: opt_bool(v, "supports_vision"),
        supports_reasoning: opt_bool(v, "supports_reasoning"),
        reasoning: opt_bool(v, "reasoning"),
        fast: opt_bool(v, "fast"),
        ultrafast: opt_bool(v, "ultrafast"),
        context_window: opt_u64(v, "context_window"),
        max_output_tokens: opt_u64(v, "max_output_tokens"),
        model_family: opt_str_field(v, "model_family"),
        free: opt_bool(v, "free"),
        hidden: opt_bool(v, "hidden"),
    }
}

fn parse_models_meta(v: Option<&Value>) -> HashMap<String, SettingsModelMeta> {
    let Some(obj) = v.and_then(Value::as_object) else {
        return HashMap::new();
    };
    obj.iter()
        .map(|(k, row)| {
            (
                k.clone(),
                SettingsModelMeta {
                    canonical_model: opt_str_field(row, "canonical_model"),
                    reasoning_effort: opt_str_field(row, "reasoning_effort"),
                    context_length: opt_u64(row, "context_length"),
                },
            )
        })
        .collect()
}

fn parse_moa_slot(v: Option<&Value>) -> MoaModelSlot {
    let Some(v) = v else {
        return MoaModelSlot {
            provider: String::new(),
            model: String::new(),
            reasoning_effort: None,
            enabled: true,
        };
    };
    MoaModelSlot {
        provider: str_field(v, "provider"),
        model: str_field(v, "model"),
        reasoning_effort: opt_str_field(v, "reasoning_effort"),
        enabled: opt_bool(v, "enabled").unwrap_or(true),
    }
}

fn parse_moa_preset(name: String, v: &Value) -> MoaPreset {
    let reference_models = v
        .get("reference_models")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(|s| parse_moa_slot(Some(s))).collect())
        .unwrap_or_default();
    let policy = opt_str_field(v, "degraded_reference_policy").unwrap_or_else(|| "loud".to_owned());
    MoaPreset {
        name,
        reference_models,
        aggregator: parse_moa_slot(v.get("aggregator")),
        reference_temperature: v.get("reference_temperature").and_then(Value::as_f64),
        aggregator_temperature: v.get("aggregator_temperature").and_then(Value::as_f64),
        reference_timeout: v.get("reference_timeout").and_then(Value::as_f64),
        degraded_reference_policy: if policy.is_empty() { "loud".to_owned() } else { policy },
        fanout: opt_str_field(v, "fanout"),
        enabled: opt_bool(v, "enabled").unwrap_or(true),
    }
}

fn parse_moa_config(v: &Value) -> MoaConfig {
    let default_preset = opt_str_field(v, "default_preset").unwrap_or_else(|| "default".to_owned());
    // `""` means MoA is off; it must not read as the default preset, or saving turns MoA on
    // (`moa_config.py:291-296`, `config_defaults.py:1404`).
    let active_preset = str_field(v, "active_preset").trim().to_owned();
    let mut presets: Vec<MoaPreset> = Vec::new();
    if let Some(map) = v.get("presets").and_then(Value::as_object) {
        let mut names: Vec<&String> = map.keys().collect();
        names.sort_by(|a, b| match (a.as_str() == default_preset, b.as_str() == default_preset) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        });
        for name in names {
            if let Some(entry) = map.get(name) {
                presets.push(parse_moa_preset(name.clone(), entry));
            }
        }
    } else if v.get("reference_models").is_some() || v.get("aggregator").is_some() {
        // Legacy flat shape compatibility (`models.py:322`).
        presets.push(parse_moa_preset(default_preset.clone(), v));
    }
    MoaConfig {
        default_preset,
        active_preset,
        presets,
    }
}

fn slot_to_json(slot: &MoaModelSlot) -> Value {
    let mut obj = Map::new();
    obj.insert("provider".into(), json!(slot.provider.trim()));
    obj.insert("model".into(), json!(slot.model.trim()));
    if let Some(effort) = slot.reasoning_effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("reasoning_effort".into(), json!(effort));
    }
    obj.insert("enabled".into(), json!(slot.enabled));
    Value::Object(obj)
}

fn preset_to_json(preset: &MoaPreset) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "reference_models".into(),
        Value::Array(preset.reference_models.iter().map(slot_to_json).collect()),
    );
    obj.insert("aggregator".into(), slot_to_json(&preset.aggregator));
    obj.insert(
        "reference_temperature".into(),
        preset.reference_temperature.map(Value::from).unwrap_or(Value::Null),
    );
    obj.insert(
        "aggregator_temperature".into(),
        preset.aggregator_temperature.map(Value::from).unwrap_or(Value::Null),
    );
    obj.insert(
        "reference_timeout".into(),
        preset.reference_timeout.map(Value::from).unwrap_or(Value::Null),
    );
    let policy = preset.degraded_reference_policy.trim();
    obj.insert(
        "degraded_reference_policy".into(),
        json!(if policy == "silent" { "silent" } else { "loud" }),
    );
    if let Some(fanout) = preset.fanout.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("fanout".into(), json!(fanout));
    }
    obj.insert("enabled".into(), json!(preset.enabled));
    Value::Object(obj)
}

fn parse_stale_aux_list(v: Option<&Value>) -> Vec<StaleAuxPin> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|row| StaleAuxPin {
                    task: str_field(row, "task"),
                    provider: str_field(row, "provider"),
                    model: str_field(row, "model"),
                    base_url: str_field(row, "base_url"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// True only when every MoA slot in every preset specifies both `provider` and `model`
/// (`model-settings.tsx:203-209` — rejects half-edited slots before PUT /api/model/moa returns 422).
#[uniffi::export]
pub fn moa_config_is_complete(config: &MoaConfig) -> bool {
    !config.presets.is_empty()
        && config.presets.iter().all(|preset| {
            let agg_ok = !preset.aggregator.provider.trim().is_empty()
                && !preset.aggregator.model.trim().is_empty();
            let refs_ok = !preset.reference_models.is_empty()
                && preset
                    .reference_models
                    .iter()
                    .all(|s| !s.provider.trim().is_empty() && !s.model.trim().is_empty());
            agg_ok && refs_ok
        })
}

/// Auxiliary slots pinned to a remote provider different from `main_provider`
/// (`model-settings.tsx:216-240` `staleAuxAssignments`). Local endpoints are exempt.
#[uniffi::export]
pub fn stale_aux_pins(tasks: Vec<AuxiliaryTaskAssignment>, main_provider: String) -> Vec<StaleAuxPin> {
    let main = main_provider.trim().to_ascii_lowercase();
    if main.is_empty() {
        return Vec::new();
    }
    tasks
        .into_iter()
        .filter(|entry| {
            let p = entry.provider.trim().to_ascii_lowercase();
            !p.is_empty() && p != "auto" && p != "main" && p != main && !entry.local_endpoint
        })
        .map(|entry| StaleAuxPin {
            task: entry.task,
            provider: entry.provider,
            model: entry.model,
            base_url: entry.base_url,
        })
        .collect()
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Fetch resolved main-model metadata (`GET /api/model/info`).
    pub async fn settings_model_info(&self, gateway_id: String, profile: Option<String>) -> Result<ModelInfo> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/model/info", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("inspect model details", e))?;
        Ok(ModelInfo {
            model: str_field(&v, "model"),
            provider: str_field(&v, "provider"),
            auto_context_length: opt_u64(&v, "auto_context_length").unwrap_or(0),
            config_context_length: opt_u64(&v, "config_context_length").unwrap_or(0),
            effective_context_length: opt_u64(&v, "effective_context_length").unwrap_or(0),
            capabilities: parse_capabilities(v.get("capabilities")),
        })
    }

    /// Fetch provider/model catalog (`GET /api/model/options`).
    pub async fn settings_model_options(
        &self,
        gateway_id: String,
        profile: Option<String>,
        refresh: bool,
        include_unconfigured: bool,
        explicit_only: bool,
    ) -> Result<SettingsModelOptions> {
        let p = clean_profile(profile.as_deref());
        let mut extra = Vec::new();
        if refresh {
            extra.push(("refresh", "true"));
        }
        if include_unconfigured {
            extra.push(("include_unconfigured", "true"));
        }
        if explicit_only {
            extra.push(("explicit_only", "true"));
        }
        let path = query_url("/api/model/options", p, &extra);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("list model options", e))?;

        let providers = v
            .get("providers")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let slug = row
                            .get("slug")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| str_field(row, "name"));
                        if slug.is_empty() && str_field(row, "name").is_empty() {
                            return None;
                        }
                        let caps_map = row
                            .get("capabilities")
                            .and_then(Value::as_object)
                            .map(|obj| {
                                obj.iter()
                                    .map(|(m, c)| (m.clone(), parse_capabilities(Some(c))))
                                    .collect()
                            })
                            .unwrap_or_default();
                        Some(SettingsModelProvider {
                            slug,
                            name: str_field(row, "name"),
                            models: str_list(row.get("models")),
                            is_current: bool_field(row, "is_current"),
                            authenticated: opt_bool(row, "authenticated"),
                            warning: opt_str_field(row, "warning"),
                            source: opt_str_field(row, "source"),
                            api_url: opt_str_field(row, "api_url"),
                            key_env: opt_str_field(row, "key_env"),
                            is_user_defined: bool_field(row, "is_user_defined"),
                            capabilities: caps_map,
                            models_meta: parse_models_meta(row.get("models_meta")),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(SettingsModelOptions {
            model: opt_str_field(&v, "model"),
            provider: opt_str_field(&v, "provider"),
            providers,
            supports_reasoning: opt_bool(&v, "supports_reasoning"),
        })
    }

    /// Fetch recommended default model for a provider (`GET /api/model/recommended-default`).
    pub async fn model_recommended_default(
        &self,
        gateway_id: String,
        provider: String,
        profile: Option<String>,
    ) -> Result<RecommendedDefaultModel> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/model/recommended-default", p, &[("provider", provider.trim())]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("look up recommended default model", e))?;
        Ok(RecommendedDefaultModel {
            provider: opt_str_field(&v, "provider").unwrap_or_else(|| provider.trim().to_ascii_lowercase()),
            model: str_field(&v, "model"),
            free_tier: opt_bool(&v, "free_tier"),
        })
    }

    /// Assign main or auxiliary model (`POST /api/model/set`).
    /// Never logs `request.api_key` and refuses redacted sentinel strings.
    pub async fn settings_model_set(
        &self,
        gateway_id: String,
        request: ModelAssignmentRequest,
    ) -> Result<ModelSetOutcome> {
        if !request.api_key.trim().is_empty() && is_redacted_or_env_ref(&request.api_key) {
            return Err(HermesError::InvalidConfig {
                message: "Refusing to submit a masked credential preview as an API key.".into(),
            });
        }
        let p = clean_profile(request.profile.as_deref());
        let path = query_url("/api/model/set", p, &[]);
        let mut body = Map::new();
        body.insert("scope".into(), json!(request.scope));
        body.insert("provider".into(), json!(request.provider));
        body.insert("model".into(), json!(request.model));
        body.insert("task".into(), json!(request.task));
        body.insert("base_url".into(), json!(request.base_url));
        body.insert("api_key".into(), json!(request.api_key));
        body.insert("confirm_expensive_model".into(), json!(request.confirm_expensive_model));
        if let Some(prof) = p {
            body.insert("profile".into(), json!(prof));
        }
        match request.reasoning_effort {
            AuxReasoningUpdate::Untouched => {}
            AuxReasoningUpdate::Clear => {
                body.insert("reasoning_effort".into(), Value::Null);
            }
            AuxReasoningUpdate::Set { level } => {
                body.insert("reasoning_effort".into(), json!(level));
            }
        }
        let v = self
            .http(&gateway_id, "POST", &path, p, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("set model assignment", e))?;

        Ok(ModelSetOutcome {
            ok: bool_field(&v, "ok"),
            confirm_required: bool_field(&v, "confirm_required"),
            confirm_message: opt_str_field(&v, "confirm_message"),
            scope: opt_str_field(&v, "scope").unwrap_or_else(|| request.scope.clone()),
            provider: opt_str_field(&v, "provider").unwrap_or_else(|| request.provider.clone()),
            model: opt_str_field(&v, "model").unwrap_or_else(|| request.model.clone()),
            base_url: str_field(&v, "base_url"),
            notice: opt_str_field(&v, "notice"),
            reset: bool_field(&v, "reset"),
            stale_aux: parse_stale_aux_list(v.get("stale_aux")),
        })
    }

    /// Fetch auxiliary task assignments (`GET /api/model/auxiliary`).
    pub async fn model_auxiliary(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<AuxiliaryModelsState> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/model/auxiliary", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("load auxiliary model assignments", e))?;
        let tasks = v
            .get("tasks")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|row| {
                        let effective = row.get("effective").and_then(|eff| {
                            eff.as_object().map(|_| AuxiliaryEffectiveRoute {
                                provider: str_field(eff, "provider"),
                                model: str_field(eff, "model"),
                                base_url: str_field(eff, "base_url"),
                            })
                        });
                        AuxiliaryTaskAssignment {
                            task: str_field(row, "task"),
                            provider: opt_str_field(row, "provider").unwrap_or_else(|| "auto".to_owned()),
                            model: str_field(row, "model"),
                            base_url: str_field(row, "base_url"),
                            reasoning_effort: opt_str_field(row, "reasoning_effort"),
                            local_endpoint: bool_field(row, "local_endpoint"),
                            label: opt_str_field(row, "label"),
                            hint: opt_str_field(row, "hint"),
                            plugin: opt_str_field(row, "plugin"),
                            inherit_from: opt_str_field(row, "inherit_from"),
                            effective,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let main = v.get("main");
        Ok(AuxiliaryModelsState {
            tasks,
            main_provider: main.map(|m| str_field(m, "provider")).unwrap_or_default(),
            main_model: main.map(|m| str_field(m, "model")).unwrap_or_default(),
        })
    }

    /// Fetch Mixture-of-Agents presets (`GET /api/model/moa`).
    pub async fn model_moa(&self, gateway_id: String, profile: Option<String>) -> Result<MoaConfig> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/model/moa", p, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("load Mixture-of-Agents presets", e))?;
        Ok(parse_moa_config(&v))
    }

    /// Persist Mixture-of-Agents presets (`PUT /api/model/moa`).
    pub async fn model_moa_save(
        &self,
        gateway_id: String,
        config: MoaConfig,
        profile: Option<String>,
    ) -> Result<MoaConfig> {
        if !moa_config_is_complete(&config) {
            return Err(HermesError::InvalidConfig {
                message: "Each MoA preset must have complete provider and model values for all reference slots and the aggregator.".into(),
            });
        }
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/model/moa", p, &[]);
        let mut presets_map = Map::new();
        for preset in &config.presets {
            let key = preset.name.trim();
            if key.is_empty() {
                return Err(HermesError::InvalidConfig {
                    message: "MoA preset name must not be empty.".into(),
                });
            }
            presets_map.insert(key.to_owned(), preset_to_json(preset));
        }
        let mut body = Map::new();
        body.insert("default_preset".into(), json!(config.default_preset.trim()));
        body.insert("active_preset".into(), json!(config.active_preset.trim()));
        body.insert("presets".into(), Value::Object(presets_map));
        if let Some(prof) = p {
            body.insert("profile".into(), json!(prof));
        }
        let v = self
            .http(&gateway_id, "PUT", &path, p, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("save Mixture-of-Agents presets", e))?;
        Ok(parse_moa_config(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moa_completeness_rejects_partial_slots() {
        let complete = MoaConfig {
            default_preset: "default".into(),
            active_preset: "default".into(),
            presets: vec![MoaPreset {
                name: "default".into(),
                reference_models: vec![MoaModelSlot {
                    provider: "anthropic".into(),
                    model: "claude-sonnet-4".into(),
                    reasoning_effort: None,
                    enabled: true,
                }],
                aggregator: MoaModelSlot {
                    provider: "openai".into(),
                    model: "gpt-5".into(),
                    reasoning_effort: Some("high".into()),
                    enabled: true,
                },
                reference_temperature: Some(0.7),
                aggregator_temperature: Some(0.2),
                reference_timeout: None,
                degraded_reference_policy: "loud".into(),
                fanout: None,
                enabled: true,
            }],
        };
        assert!(moa_config_is_complete(&complete));

        let mut incomplete = complete.clone();
        incomplete.presets[0].aggregator.model = "   ".into();
        assert!(!moa_config_is_complete(&incomplete));
    }

    #[test]
    fn stale_aux_exempts_auto_main_and_local_endpoints() {
        let tasks = vec![
            AuxiliaryTaskAssignment {
                task: "vision".into(),
                provider: "openai".into(),
                model: "gpt-4o".into(),
                base_url: "".into(),
                reasoning_effort: None,
                local_endpoint: false,
                label: None,
                hint: None,
                plugin: None,
                inherit_from: None,
                effective: None,
            },
            AuxiliaryTaskAssignment {
                task: "compression".into(),
                provider: "auto".into(),
                model: "".into(),
                base_url: "".into(),
                reasoning_effort: None,
                local_endpoint: false,
                label: None,
                hint: None,
                plugin: None,
                inherit_from: None,
                effective: None,
            },
            AuxiliaryTaskAssignment {
                task: "approval".into(),
                provider: "custom".into(),
                model: "llama3".into(),
                base_url: "http://127.0.0.1:11434/v1".into(),
                reasoning_effort: None,
                local_endpoint: true,
                label: None,
                hint: None,
                plugin: None,
                inherit_from: None,
                effective: None,
            },
            AuxiliaryTaskAssignment {
                task: "curator".into(),
                provider: "main".into(),
                model: "".into(),
                base_url: "".into(),
                reasoning_effort: None,
                local_endpoint: false,
                label: None,
                hint: None,
                plugin: None,
                inherit_from: None,
                effective: None,
            },
        ];
        let stale = stale_aux_pins(tasks, "anthropic".into());
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].task, "vision");
    }
}
