//! Config schema editor REST connector & structural diff helpers (`web_routers/config_env.py`,
//! `apps/desktop/src/api/config.ts`, `apps/desktop/src/app/settings/helpers.ts`).

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_list};

use super::{
    bool_field, clean_profile, effective_profile, map_old_gateway_error, query_url,
    redact_json_keys_for_log,
};

const POLLUTING_PATH_PARTS: [&str; 3] = ["__proto__", "constructor", "prototype"];

const GATEWAY_TRUTHY: [&str; 6] = ["true", "1", "yes", "on", "raw", "verbose"];

const LOCAL_SHOW_REASONING_PATH: &str = "display.platforms.cli.show_reasoning";

// Built-in TTS/STT provider names (`apps/desktop/src/app/settings/helpers.ts:325-348`).
const BUILTIN_TTS_PROVIDERS: [&str; 11] = [
    "edge",
    "elevenlabs",
    "openai",
    "minimax",
    "xai",
    "mistral",
    "gemini",
    "neutts",
    "kittentts",
    "piper",
    "deepinfra",
];

const BUILTIN_STT_PROVIDERS: [&str; 8] = [
    "local",
    "local_command",
    "groq",
    "openai",
    "mistral",
    "xai",
    "elevenlabs",
    "deepinfra",
];

const CORE_MEMORY_PROVIDER_SENTINELS: [&str; 5] = ["", "default", "builtin", "built-in", "none"];

// MARK: - Records

/// One field definition from `GET /api/config/schema` (`apps/desktop/src/types/hermes.ts:7-18`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConfigFieldSchema {
    pub key: String,
    pub field_type: String,
    pub category: String,
    pub description: Option<String>,
    pub options: Vec<String>,
    pub searchable: bool,
    pub clearable: bool,
}

/// Complete schema payload from `GET /api/config/schema` (`config_env.py:99-109`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConfigSchema {
    pub fields: Vec<ConfigFieldSchema>,
    pub category_order: Vec<String>,
}

/// Snapshot returned by `GET /api/config` (`config_env.py:80-91`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConfigDocument {
    pub profile: String,
    pub json: String,
    pub include_defaults: bool,
}

// MARK: - Helpers

fn strip_internal_keys(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let clean: Map<String, Value> = map
                .into_iter()
                .filter(|(k, _)| !k.starts_with('_') && !POLLUTING_PATH_PARTS.contains(&k.as_str()))
                .map(|(k, v)| (k, strip_internal_keys(v)))
                .collect();
            Value::Object(clean)
        }
        other => other,
    }
}

pub(crate) fn parse_config_object(raw: &str, context: &str) -> Result<Map<String, Value>> {
    let val: Value = serde_json::from_str(raw).map_err(|e| HermesError::InvalidConfig {
        message: format!("Invalid {context} JSON: {e}"),
    })?;
    let Value::Object(obj) = val else {
        return Err(HermesError::InvalidConfig {
            message: format!("Expected a JSON object for {context}."),
        });
    };
    let Value::Object(clean) = strip_internal_keys(Value::Object(obj)) else {
        unreachable!();
    };
    Ok(clean)
}

fn config_path_parts(dotted_path: &str) -> Result<Vec<&str>> {
    let parts: Vec<&str> = dotted_path.split('.').collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|p| p.is_empty() || POLLUTING_PATH_PARTS.contains(p))
    {
        return Err(HermesError::InvalidConfig {
            message: format!("Unsafe config path: {dotted_path}"),
        });
    }
    Ok(parts)
}

pub(crate) fn get_nested_value<'a>(root: &'a Map<String, Value>, dotted_path: &str) -> Option<&'a Value> {
    let parts = config_path_parts(dotted_path).ok()?;
    let mut cur: Option<&Value> = None;
    for (idx, part) in parts.iter().enumerate() {
        if idx == 0 {
            cur = root.get(*part);
        } else if let Some(Value::Object(obj)) = cur {
            cur = obj.get(*part);
        } else {
            return None;
        }
    }
    cur
}

fn set_nested_value(root: &mut Map<String, Value>, dotted_path: &str, value: Value) -> Result<()> {
    let parts = config_path_parts(dotted_path)?;
    let Some((last, prefix)) = parts.split_last() else {
        return Err(HermesError::InvalidConfig {
            message: "Empty config path".into(),
        });
    };
    let mut cur = root;
    for part in prefix {
        let entry = cur
            .entry((*part).to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        cur = entry.as_object_mut().expect("ensured object");
    }
    cur.insert((*last).to_owned(), value);
    Ok(())
}

fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => {
            if x == y {
                return true;
            }
            match (x.as_f64(), y.as_f64()) {
                (Some(fx), Some(fy)) => (fx - fy).abs() <= f64::EPSILON && fx.is_finite() && fy.is_finite(),
                _ => false,
            }
        }
        (Value::Array(ax), Value::Array(bx)) => {
            ax.len() == bx.len() && ax.iter().zip(bx.iter()).all(|(l, r)| json_equal(l, r))
        }
        (Value::Object(ox), Value::Object(oy)) => {
            ox.len() == oy.len()
                && ox
                    .iter()
                    .all(|(k, vx)| oy.get(k).is_some_and(|vy| json_equal(vx, vy)))
        }
        _ => false,
    }
}

fn diff_maps(base: &Map<String, Value>, next: &Map<String, Value>) -> Map<String, Value> {
    let mut patch = Map::new();
    for (key, next_val) in next {
        match base.get(key) {
            Some(Value::Object(base_obj)) if next_val.is_object() => {
                let nested = diff_maps(base_obj, next_val.as_object().unwrap());
                if !nested.is_empty() {
                    patch.insert(key.clone(), Value::Object(nested));
                }
            }
            Some(base_val) if json_equal(base_val, next_val) => {}
            _ => {
                patch.insert(key.clone(), next_val.clone());
            }
        }
    }
    patch
}

fn value_as_option_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(crate) fn parse_schema_response(v: &Value) -> ConfigSchema {
    let category_order = str_list(v.get("category_order"));
    let mut fields = Vec::new();
    if let Some(map) = v.get("fields").and_then(Value::as_object) {
        for (key, raw) in map {
            let options = raw
                .get("options")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(value_as_option_string).collect())
                .unwrap_or_default();
            fields.push(ConfigFieldSchema {
                key: key.clone(),
                field_type: opt_str_field(raw, "type").unwrap_or_else(|| "string".into()),
                category: opt_str_field(raw, "category").unwrap_or_else(|| "general".into()),
                description: opt_str_field(raw, "description"),
                options,
                searchable: bool_field(raw, "searchable"),
                clearable: bool_field(raw, "clearable"),
            });
        }
    }
    fields.sort_by(|a, b| a.key.cmp(&b.key));
    ConfigSchema {
        fields,
        category_order,
    }
}

fn norm_bool_like(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => Some(GATEWAY_TRUTHY.contains(&s.trim().to_ascii_lowercase().as_str())),
        _ => None,
    }
}

fn is_command_provider(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    let kind = opt_str_field(v, "type")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !kind.is_empty() && kind != "command" {
        return false;
    }
    obj.get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| !c.trim().is_empty())
}

// MARK: - Pure Exported Helpers

/// Compute the sparse JSON object diff `diffConfig(base, next)` (`settings/helpers.ts:131-150`).
#[uniffi::export]
pub fn config_diff_json(base_json: String, next_json: String) -> Result<String> {
    let base = parse_config_object(&base_json, "base config")?;
    let next = parse_config_object(&next_json, "next config")?;
    let patch = diff_maps(&base, &next);
    serde_json::to_string(&Value::Object(patch)).map_err(HermesError::from)
}

/// True only when an edit clears a non-empty `toolsets` list to an explicit `[]`
/// (`settings/helpers.ts:168-175` `clearsEnabledToolsets`). Missing `toolsets` is NOT a clear.
#[uniffi::export]
pub fn config_clears_enabled_toolsets(prev_json: String, next_json: String) -> bool {
    let Ok(prev) = parse_config_object(&prev_json, "prev config") else {
        return false;
    };
    let Ok(next) = parse_config_object(&next_json, "next config") else {
        return false;
    };
    let had_toolsets = prev
        .get("toolsets")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let clears_toolsets = next
        .get("toolsets")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    had_toolsets && clears_toolsets
}

/// Read a nested dotted path from a config JSON object (`settings/helpers.ts:97-113`).
#[uniffi::export]
pub fn config_get_nested_json(config_json: String, dotted_path: String) -> Option<String> {
    let root = parse_config_object(&config_json, "config").ok()?;
    let val = get_nested_value(&root, &dotted_path)?;
    serde_json::to_string(val).ok()
}

/// Return an updated config JSON object after setting `dotted_path` to `value_json`.
/// Mirrors desktop's `setConfigField` (`helpers.ts:280-284`): editing `display.show_reasoning`
/// also updates `display.platforms.cli.show_reasoning`.
#[uniffi::export]
pub fn config_set_nested_json(
    config_json: String,
    dotted_path: String,
    value_json: String,
) -> Result<String> {
    let mut root = parse_config_object(&config_json, "config")?;
    let value: Value = serde_json::from_str(&value_json).map_err(|e| HermesError::InvalidConfig {
        message: format!("Invalid field value JSON: {e}"),
    })?;
    set_nested_value(&mut root, &dotted_path, value.clone())?;
    if dotted_path == "display.show_reasoning" {
        set_nested_value(&mut root, LOCAL_SHOW_REASONING_PATH, value)?;
    }
    serde_json::to_string(&Value::Object(root)).map_err(HermesError::from)
}

/// Effective `display.show_reasoning` value (`configFieldValue` / `localShowReasoning`, `helpers.ts:267-277`).
#[uniffi::export]
pub fn config_effective_show_reasoning(config_json: String) -> bool {
    let Ok(root) = parse_config_object(&config_json, "config") else {
        return true;
    };
    if let Some(local) = get_nested_value(&root, LOCAL_SHOW_REASONING_PATH).and_then(norm_bool_like) {
        return local;
    }
    get_nested_value(&root, "display.show_reasoning")
        .and_then(norm_bool_like)
        .unwrap_or(true)
}

/// Custom TTS/STT command providers defined in `tts.providers.*` / `tts.*` or `stt.*`
/// (`settings/helpers.ts:386-405` `commandProviderNames`).
#[uniffi::export]
pub fn config_command_provider_names(config_json: String, domain: String) -> Vec<String> {
    let Ok(root) = parse_config_object(&config_json, "config") else {
        return Vec::new();
    };
    let domain = domain.trim();
    if domain != "tts" && domain != "stt" {
        return Vec::new();
    }
    let builtins: &[&str] = if domain == "tts" {
        &BUILTIN_TTS_PROVIDERS
    } else {
        &BUILTIN_STT_PROVIDERS
    };
    let mut out = BTreeSet::new();
    for path in [format!("{domain}.providers"), domain.to_owned()] {
        if let Some(Value::Object(map)) = get_nested_value(&root, &path) {
            for (name, val) in map {
                let normalized = name.trim().to_ascii_lowercase();
                if is_command_provider(val) && !builtins.contains(&normalized.as_str()) {
                    out.insert(name.clone());
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Whether `memory.provider` names an external plugin rather than a built-in sentinel
/// (`settings/helpers.ts:459-461` `isExternalMemoryProvider`).
#[uniffi::export]
pub fn is_external_memory_provider(provider: Option<String>) -> bool {
    let Some(raw) = provider else {
        return false;
    };
    let normalized = raw.trim().to_ascii_lowercase();
    !CORE_MEMORY_PROVIDER_SENTINELS.contains(&normalized.as_str())
}

/// Validate imported config JSON before applying (`settings/config-settings.tsx:386-391`).
/// Ensures a top-level JSON object and strips `_`-prefixed or prototype-polluting keys.
#[uniffi::export]
pub fn config_validate_import_json(raw_json: String) -> Result<String> {
    let clean = parse_config_object(&raw_json, "imported config")?;
    serde_json::to_string_pretty(&Value::Object(clean)).map_err(HermesError::from)
}

/// Safe log-only representation that never prints secret or scalar field values.
#[uniffi::export]
pub fn config_redact_for_log(config_json: String) -> String {
    match serde_json::from_str::<Value>(&config_json) {
        Ok(val) => redact_json_keys_for_log(&val).into_owned(),
        Err(_) => "invalid-json(<redacted>)".to_owned(),
    }
}

// MARK: - HermesClient Config Methods

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Read the gateway's normalized config document (`GET /api/config`, `config_env.py:80-91`,
    /// `api/config.ts:157-164`).
    pub async fn config_read(
        &self,
        gateway_id: String,
        profile: Option<String>,
        include_defaults: bool,
    ) -> Result<ConfigDocument> {
        let p = clean_profile(profile.as_deref());
        let inc = if include_defaults { "true" } else { "false" };
        let path = query_url("/api/config", p, &[("include_defaults", inc)]);
        let raw = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("read configuration", e))?;
        let obj = match raw {
            Value::Object(_) => strip_internal_keys(raw),
            Value::Null => Value::Object(Map::new()),
            _ => {
                return Err(HermesError::Protocol {
                    message: "Unexpected non-object /api/config payload".into(),
                });
            }
        };
        let json = serde_json::to_string(&obj)?;
        tracing::debug!(
            gateway_id = %gateway_id,
            profile = %effective_profile(p),
            summary = %redact_json_keys_for_log(&obj),
            "read config"
        );
        Ok(ConfigDocument {
            profile: effective_profile(p),
            json,
            include_defaults,
        })
    }

    /// Read `DEFAULT_CONFIG` from `GET /api/config/defaults` (`config_env.py:94-96`).
    pub async fn config_defaults(&self, gateway_id: String) -> Result<String> {
        let raw = self
            .http(&gateway_id, "GET", "/api/config/defaults", None, None)
            .await
            .map_err(|e| map_old_gateway_error("read default configuration", e))?;
        let obj = match raw {
            Value::Object(_) => strip_internal_keys(raw),
            Value::Null => Value::Object(Map::new()),
            _ => {
                return Err(HermesError::Protocol {
                    message: "Unexpected non-object /api/config/defaults payload".into(),
                });
            }
        };
        Ok(serde_json::to_string(&obj)?)
    }

    /// Read the gateway's dynamic field schema (`GET /api/config/schema`, `config_env.py:99-109`).
    pub async fn config_schema(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<ConfigSchema> {
        let p = clean_profile(profile.as_deref());
        let path = query_url("/api/config/schema", p, &[]);
        let raw = self
            .http(&gateway_id, "GET", &path, p, None)
            .await
            .map_err(|e| map_old_gateway_error("read configuration schema", e))?;
        Ok(parse_schema_response(&raw))
    }

    /// Save a sparse config patch (`PUT /api/config`, `config_env.py:121-158`, `api/config.ts:180-191`).
    pub async fn config_write(
        &self,
        gateway_id: String,
        profile: Option<String>,
        patch_json: String,
        preserve_language: bool,
    ) -> Result<()> {
        let patch = parse_config_object(&patch_json, "config patch")?;
        if patch.is_empty() {
            return Ok(());
        }
        let p = clean_profile(profile.as_deref());
        let path = if preserve_language {
            query_url("/api/config", p, &[("preserve_language", "true")])
        } else {
            query_url("/api/config", p, &[])
        };
        let mut body = Map::new();
        body.insert("config".into(), Value::Object(patch.clone()));
        if let Some(prof) = p {
            body.insert("profile".into(), Value::String(prof.to_owned()));
        }
        let patch_val = Value::Object(patch);
        tracing::debug!(
            gateway_id = %gateway_id,
            profile = %effective_profile(p),
            summary = %redact_json_keys_for_log(&patch_val),
            "writing config patch"
        );
        let resp = self
            .http(&gateway_id, "PUT", &path, p, Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("save configuration", e))?;
        if resp.get("ok").and_then(Value::as_bool) == Some(false) {
            let reason = opt_str_field(&resp, "detail")
                .or_else(|| opt_str_field(&resp, "error"))
                .unwrap_or_else(|| "Gateway rejected the configuration change.".into());
            return Err(HermesError::Unavailable { message: reason });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sparse_diff_only_sends_changed_leaves() {
        let base = json!({
            "model": {"default": "gpt-4o", "provider": "openai"},
            "approvals": {"mode": "smart", "timeout": 60},
            "toolsets": ["web", "terminal"]
        })
        .to_string();
        let next = json!({
            "model": {"default": "gpt-4o", "provider": "openai"},
            "approvals": {"mode": "manual", "timeout": 60.0},
            "toolsets": ["web", "terminal"]
        })
        .to_string();
        let diff: Value = serde_json::from_str(&config_diff_json(base, next).unwrap()).unwrap();
        assert_eq!(diff, json!({"approvals": {"mode": "manual"}}));
    }

    #[test]
    fn clears_toolsets_only_on_explicit_empty_array() {
        let prev = json!({"toolsets": ["web", "terminal"]}).to_string();
        assert!(config_clears_enabled_toolsets(prev.clone(), json!({"toolsets": []}).to_string()));
        assert!(!config_clears_enabled_toolsets(prev.clone(), json!({"approvals": {"mode": "off"}}).to_string()));
        assert!(!config_clears_enabled_toolsets(prev, json!({"toolsets": ["web"]}).to_string()));
        assert!(!config_clears_enabled_toolsets(json!({"toolsets": []}).to_string(), json!({"toolsets": []}).to_string()));
    }

    #[test]
    fn show_reasoning_mirrors_local_cli_key_and_norm_bool() {
        let base = json!({"display": {"show_reasoning": true}}).to_string();
        let updated = config_set_nested_json(base, "display.show_reasoning".into(), "false".into()).unwrap();
        let v: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(v["display"]["show_reasoning"], json!(false));
        assert_eq!(v["display"]["platforms"]["cli"]["show_reasoning"], json!(false));
        assert!(!config_effective_show_reasoning(updated));

        let local_raw = json!({"display": {"show_reasoning": false, "platforms": {"cli": {"show_reasoning": "raw"}}}}).to_string();
        assert!(config_effective_show_reasoning(local_raw));
    }

    #[test]
    fn unsafe_paths_and_keys_are_refused() {
        let cfg = json!({"a": 1}).to_string();
        for bad in ["__proto__.x", "a.constructor.b", "prototype", "a..b", ""] {
            assert!(config_set_nested_json(cfg.clone(), bad.into(), "1".into()).is_err(), "{bad}");
            assert!(config_get_nested_json(cfg.clone(), bad.into()).is_none(), "{bad}");
        }
        assert!(config_validate_import_json("[1,2,3]".into()).is_err());
        let imported: Value = serde_json::from_str(
            &config_validate_import_json(json!({"_internal": 1, "model": {"_secret": "x", "default": "claude"}}).to_string()).unwrap()
        ).unwrap();
        assert_eq!(imported, json!({"model": {"default": "claude"}}));
    }

    #[test]
    fn command_provider_names_exclude_builtins_and_require_command() {
        let cfg = json!({
            "tts": {
                "edge": {"voice": "aria"},
                "providers": {
                    "EDGE": {"type": "command", "command": "say"},
                    "kokoro": {"type": "command", "command": "kokoro-tts --stdin"},
                    "piper_implicit": {"command": "piper"},
                    "broken": {"type": "command", "command": "   "}
                }
            }
        })
        .to_string();
        assert_eq!(
            config_command_provider_names(cfg, "tts".into()),
            vec!["kokoro".to_owned(), "piper_implicit".to_owned()]
        );
    }

    #[test]
    fn schema_parser_keeps_type_options_and_flags() {
        let raw = json!({
            "category_order": ["general", "security"],
            "fields": {
                "timezone": {"type": "select", "category": "general", "options": ["", "UTC"], "searchable": true, "clearable": true, "description": "TZ"},
                "approvals.mode": {"type": "select", "category": "security", "options": ["manual", "smart", "off"]}
            }
        });
        let schema = parse_schema_response(&raw);
        assert_eq!(schema.category_order, vec!["general", "security"]);
        assert_eq!(schema.fields.len(), 2);
        let tz = schema.fields.iter().find(|f| f.key == "timezone").unwrap();
        assert!(tz.searchable && tz.clearable);
        assert_eq!(tz.options, vec!["", "UTC"]);
    }

    #[test]
    fn redact_never_leaks_scalar_values() {
        let log = config_redact_for_log(json!({"api_key": "sk-super-secret-value-1234", "model": {"default": "x"}}).to_string());
        assert!(!log.contains("sk-super-secret-value-1234"));
        assert!(log.contains("api_key"));
    }
}
