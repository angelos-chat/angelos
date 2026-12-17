//! Settings ▸ Configuration's one field table on the three apps: the eight sections the profile's
//! `config.yaml` is edited in, the gateway config keys each shows (upstream desktop's curated
//! `SECTIONS`, `apps/desktop/src/app/settings/constants.ts:710-870`), what control each takes,
//! the options offered when the gateway's schema lists none (`constants.ts:234-305`) and when a
//! provider's own setting shows. Keys and option ids only, no words: each app names the sections
//! and fields in the reader's language, keyed by section slug and field key.
//!
//! Only these keys are shown, never the rest of the schema: that holds fields edited elsewhere
//! (`model`, behind the expensive-model check), consents (`telemetry.shared_metrics.*`) and
//! secrets `GET /api/config` returns unredacted (`dashboard.basic_auth.*`). No field here is secret.
//!
//! The kinds are what the apps render for today's gateway schema (`hermes_cli/web_server_config.py`
//! `CONFIG_SCHEMA`: the type of the `DEFAULT_CONFIG` value, or its override); the apps still pick
//! the control from the live schema (`config_field_kind`), so an older gateway's types win. Number
//! limits are the ranges the gateway's own `config_defaults.py` documents.

use serde_json::{Map, Value};

use crate::settings::config::{
    config_command_provider_names, get_nested_value, parse_config_object, ConfigFieldSchema,
};

/// The Configuration page's sections, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ConfigSectionId {
    ModelAndAgents,
    Chat,
    Workspace,
    Safety,
    Browser,
    MemoryAndContext,
    Voice,
    Advanced,
}

/// The control a field takes.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ConfigFieldKind {
    /// On or off.
    Toggle,
    /// A whole number; `min` and `max` bound it where the gateway documents a range.
    Integer { min: Option<i64>, max: Option<i64> },
    /// A number with a fraction; `min` and `max` bound it where the gateway documents a range.
    Decimal { min: Option<f64>, max: Option<f64> },
    /// One of the options `config_field_options` gives (the schema's, else the table's); typed
    /// text too when the field is `free_input` or the schema marks it searchable.
    Choice,
    /// Free text.
    Text,
    /// A list of words, typed comma-separated.
    TextList,
    /// `fallback_providers`: provider and model pairs tried in order when the main model fails
    /// (`fallback-models-field.tsx`), read and written with `config_fallback_models`.
    FallbackModels,
}

/// When a field shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ConfigFieldVisibility {
    Always,
    /// One text-to-speech provider's own setting: shown while `tts.provider` names `provider`
    /// (`edge` when none is chosen).
    TtsProvider {
        provider: String,
    },
    /// One speech-to-text provider's own setting: shown while `stt.enabled` is on and
    /// `stt.provider` names `provider` (`local` when none is chosen).
    SttProvider {
        provider: String,
    },
}

/// One field of a section.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConfigField {
    /// The gateway config key, dotted (`approvals.mode`): what is read and written.
    pub key: String,
    pub section: ConfigSectionId,
    pub kind: ConfigFieldKind,
    /// Option ids offered when the gateway's schema lists none (`""` is "unset").
    pub options: Vec<String>,
    /// A `Choice` that also takes typed text (a model or voice the list may not know).
    pub free_input: bool,
    pub visibility: ConfigFieldVisibility,
    /// Always false: the table holds no secret, so its values may be shown.
    pub secret: bool,
}

/// A section and its fields, in display order.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConfigSection {
    pub id: ConfigSectionId,
    /// Upstream's id for the section (`model`, `chat`, …), which the apps key their words by.
    pub slug: String,
    pub fields: Vec<ConfigField>,
}

/// What a typed number comes to (`config_number_input`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ConfigNumberInput {
    /// The value to write, as JSON: a whole number stays one; an empty field is 0.
    Value {
        json: String,
    },
    NotANumber,
    /// A fraction where the field takes whole numbers.
    NotWhole,
    /// Outside the field's `min`…`max`.
    OutOfRange,
}

/// One `fallback_providers` entry as its editor shows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct ConfigFallbackModel {
    pub provider: String,
    pub model: String,
    /// The entry's other keys (`base_url`, `key_env`, `api_mode`…), as JSON with sorted keys:
    /// the editor changes only `provider` and `model`, and these ride along.
    pub extra_json: String,
}

// MARK: - The table

#[derive(Clone, Copy)]
enum Kind {
    Toggle,
    Int(Option<i64>, Option<i64>),
    Dec(Option<f64>, Option<f64>),
    Choice,
    Text,
    List,
    Fallback,
}

struct Spec {
    key: &'static str,
    kind: Kind,
    options: &'static [&'static str],
    free_input: bool,
}

const fn f(key: &'static str, kind: Kind) -> Spec {
    Spec { key, kind, options: &[], free_input: false }
}

const fn choice(key: &'static str, options: &'static [&'static str]) -> Spec {
    Spec { key, kind: Kind::Choice, options, free_input: false }
}

const fn free(key: &'static str, kind: Kind, options: &'static [&'static str]) -> Spec {
    Spec { key, kind, options, free_input: true }
}

const INT: Kind = Kind::Int(None, None);

const OPENAI_VOICES: &[&str] =
    &["alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage", "shimmer", "verse"];

/// The voices `tts-1` and `tts-1-hd` take; the newer ones are `gpt-4o-mini-tts`'s alone.
const OPENAI_TTS1_VOICES: &[&str] = &["alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer"];

const OPENAI_TTS1_MODELS: &[&str] = &["tts-1", "tts-1-hd"];

/// `display.personality`'s built-in presets, after "none" (`""`); the profile's own follow.
const BUILT_IN_PERSONALITIES: &[&str] = &["helpful", "concise", "technical", "creative", "teacher"];

const PERSONALITY_KEY: &str = "display.personality";
const FALLBACK_MODELS_KEY: &str = "fallback_providers";

const SECTIONS: &[(ConfigSectionId, &str, &[Spec])] = {
    use ConfigSectionId as S;
    use Kind::{Choice, Dec, Fallback, Int, List, Text, Toggle};
    &[
        (
            S::ModelAndAgents,
            "model",
            &[
                // 0 asks the gateway to read the window from the model's metadata.
                f("model_context_length", Int(Some(0), None)),
                f(FALLBACK_MODELS_KEY, Fallback),
                free("delegation.model", Text, &[]),
                f("delegation.provider", Text),
                f("delegation.max_iterations", INT),
                // "Floor 1".
                f("delegation.max_concurrent_children", Int(Some(1), None)),
                f("delegation.child_timeout_seconds", INT),
                choice("delegation.reasoning_effort", &["", "none", "minimal", "low", "medium", "high", "xhigh"]),
            ],
        ),
        (
            S::Chat,
            "chat",
            &[
                f(PERSONALITY_KEY, Choice),
                // The schema lists every IANA zone and marks the field searchable.
                f("timezone", Choice),
                f("display.show_reasoning", Toggle),
                choice("agent.image_input_mode", &["auto", "native", "text"]),
            ],
        ),
        (
            S::Workspace,
            "workspace",
            &[
                f("terminal.cwd", Text),
                f("desktop.repo_scan_enabled", Toggle),
                f("desktop.repo_scan_roots", List),
                f("desktop.repo_scan_exclude_paths", List),
                choice("code_execution.mode", &["project", "strict"]),
                f("terminal.persistent_shell", Toggle),
                f("terminal.env_passthrough", List),
                f("file_read_max_chars", INT),
            ],
        ),
        (
            S::Safety,
            "safety",
            &[
                choice("approvals.mode", &["manual", "smart", "off"]),
                f("approvals.timeout", INT),
                f("approvals.mcp_reload_confirm", Toggle),
                f("command_allowlist", List),
                f("security.redact_secrets", Toggle),
                f("security.allow_private_urls", Toggle),
                f("checkpoints.enabled", Toggle),
            ],
        ),
        (
            S::Browser,
            "browser",
            &[
                f("browser.use_real_profile", Toggle),
                f("browser.allow_private_urls", Toggle),
                f("browser.auto_local_for_private_urls", Toggle),
            ],
        ),
        (
            S::MemoryAndContext,
            "memory",
            &[
                f("memory.memory_enabled", Toggle),
                f("memory.user_profile_enabled", Toggle),
                f("memory.memory_char_limit", INT),
                f("memory.user_char_limit", INT),
                // The schema lists the memory plugins it found.
                f("memory.provider", Choice),
                choice("context.engine", &["compressor", "default", "custom"]),
                f("compression.enabled", Toggle),
                // A share of the context window.
                f("compression.threshold", Dec(Some(0.0), Some(1.0))),
                f("compression.codex_gpt55_autoraise", Toggle),
                // A share of the threshold.
                f("compression.target_ratio", Dec(Some(0.0), Some(1.0))),
                f("compression.protect_last_n", INT),
                f("auxiliary.compression.timeout", INT),
            ],
        ),
        (
            S::Voice,
            "voice",
            &[
                choice("voice.voice_chat_mode", &["chained", "gpt-live"]),
                f("voice.gpt_live.voice", Text),
                f("voice.gpt_live.instructions", Text),
                f("tts.provider", Choice),
                f("stt.enabled", Toggle),
                f("stt.echo_transcripts", Toggle),
                choice("stt.provider", &["local", "groq", "openai", "mistral", "xai", "elevenlabs", "deepinfra"]),
                f("stt.streaming", Toggle),
                f("voice.auto_tts", Toggle),
                free("tts.edge.voice", Text, &[]),
                free("tts.openai.model", Text, &[]),
                free("tts.openai.voice", Choice, OPENAI_VOICES),
                free("tts.elevenlabs.voice_id", Text, &[]),
                f("tts.elevenlabs.model_id", Text),
                f("tts.xai.voice_id", Text),
                f("tts.xai.language", Text),
                f("tts.xai.speed", Dec(Some(0.7), Some(1.5))),
                f("tts.xai.auto_speech_tags", Toggle),
                f("tts.xai.optimize_streaming_latency", Int(Some(0), Some(2))),
                f("tts.xai.sample_rate", INT),
                f("tts.xai.bit_rate", INT),
                f("tts.minimax.model", Text),
                f("tts.minimax.voice_id", Text),
                f("tts.mistral.model", Text),
                f("tts.mistral.voice_id", Text),
                f("tts.gemini.model", Text),
                f("tts.gemini.voice", Text),
                f("tts.neutts.model", Text),
                f("tts.neutts.device", Text),
                f("tts.kittentts.model", Text),
                f("tts.kittentts.voice", Text),
                f("tts.piper.voice", Text),
                f("tts.deepinfra.model", Text),
                f("tts.deepinfra.voice", Text),
                choice("stt.local.model", &["tiny", "base", "small", "medium", "large-v3", "turbo"]),
                f("stt.local.language", Text),
                f("stt.openai.model", Choice),
                f("stt.openai.streaming_model", Choice),
                f("stt.groq.model", Choice),
                f("stt.mistral.model", Choice),
                f("stt.xai.model", Choice),
                f("stt.deepinfra.model", Text),
                choice("stt.elevenlabs.model_id", &["scribe_v2", "scribe_v1"]),
                f("stt.elevenlabs.language_code", Text),
                f("stt.elevenlabs.tag_audio_events", Toggle),
                f("stt.elevenlabs.diarize", Toggle),
                f("voice.max_recording_seconds", INT),
                f("voice.client_direct", Toggle),
            ],
        ),
        (
            S::Advanced,
            "advanced",
            &[
                f("toolsets", List),
                choice("terminal.backend", &["local", "docker", "singularity", "modal", "daytona", "ssh"]),
                f("terminal.timeout", INT),
                f("terminal.docker_image", Text),
                f("terminal.singularity_image", Text),
                f("terminal.modal_image", Text),
                f("terminal.daytona_image", Text),
                f("tool_output.max_bytes", INT),
                f("tool_output.max_lines", INT),
                f("tool_output.max_line_length", INT),
                f("checkpoints.max_snapshots", INT),
                // Its default is null (unlimited), so the schema types it as text.
                f("agent.max_turns", Text),
                f("agent.api_max_retries", INT),
                f("agent.service_tier", Choice),
                f("agent.tool_use_enforcement", Text),
                f("updates.non_interactive_local_changes", Choice),
            ],
        ),
    ]
};

impl Kind {
    fn field_kind(self) -> ConfigFieldKind {
        match self {
            Self::Toggle => ConfigFieldKind::Toggle,
            Self::Int(min, max) => ConfigFieldKind::Integer { min, max },
            Self::Dec(min, max) => ConfigFieldKind::Decimal { min, max },
            Self::Choice => ConfigFieldKind::Choice,
            Self::Text => ConfigFieldKind::Text,
            Self::List => ConfigFieldKind::TextList,
            Self::Fallback => ConfigFieldKind::FallbackModels,
        }
    }
}

/// A provider's own setting (`tts.<provider>.…`, `stt.<provider>.…`) shows with its provider
/// only (`voiceFieldVisible`, upstream `voice-field-visible.ts`).
fn visibility(key: &str) -> ConfigFieldVisibility {
    let parts: Vec<&str> = key.split('.').collect();
    match parts.as_slice() {
        [domain, provider, _, ..] if *provider != "provider" => match *domain {
            "tts" => ConfigFieldVisibility::TtsProvider { provider: (*provider).to_owned() },
            "stt" => ConfigFieldVisibility::SttProvider { provider: (*provider).to_owned() },
            _ => ConfigFieldVisibility::Always,
        },
        _ => ConfigFieldVisibility::Always,
    }
}

fn field(section: ConfigSectionId, spec: &Spec) -> ConfigField {
    ConfigField {
        key: spec.key.to_owned(),
        section,
        kind: spec.kind.field_kind(),
        options: spec.options.iter().map(|option| (*option).to_owned()).collect(),
        free_input: spec.free_input,
        visibility: visibility(spec.key),
        secret: false,
    }
}

fn spec(key: &str) -> Option<(ConfigSectionId, &'static Spec)> {
    SECTIONS
        .iter()
        .find_map(|(section, _, specs)| specs.iter().find(|spec| spec.key == key).map(|spec| (*section, spec)))
}

/// The eight sections and their fields, in display order.
#[uniffi::export]
pub fn config_sections() -> Vec<ConfigSection> {
    SECTIONS
        .iter()
        .map(|&(id, slug, specs)| ConfigSection {
            id,
            slug: slug.to_owned(),
            fields: specs.iter().map(|spec| field(id, spec)).collect(),
        })
        .collect()
}

/// The table's field for a gateway config key, if a section shows it.
#[uniffi::export]
pub fn config_field(key: String) -> Option<ConfigField> {
    spec(&key).map(|(section, spec)| field(section, spec))
}

// MARK: - Visibility

struct VoiceChoices {
    stt_enabled: bool,
    stt_provider: String,
    tts_provider: String,
}

impl VoiceChoices {
    fn read(root: &Map<String, Value>) -> Self {
        let text = |path: &str| get_nested_value(root, path).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self {
            stt_enabled: get_nested_value(root, "stt.enabled").and_then(Value::as_bool).unwrap_or(false),
            stt_provider: text("stt.provider"),
            tts_provider: text("tts.provider"),
        }
    }

    fn shows(&self, visibility: &ConfigFieldVisibility) -> bool {
        let chosen = |selected: &str, fallback: &str, provider: &str| {
            provider == if selected.is_empty() { fallback } else { selected }
        };
        match visibility {
            ConfigFieldVisibility::Always => true,
            ConfigFieldVisibility::TtsProvider { provider } => chosen(&self.tts_provider, "edge", provider),
            ConfigFieldVisibility::SttProvider { provider } => {
                self.stt_enabled && chosen(&self.stt_provider, "local", provider)
            }
        }
    }
}

fn config_root(config_json: &str) -> Map<String, Value> {
    parse_config_object(config_json, "config").unwrap_or_default()
}

/// Whether the field at `key` shows under `config_json` (the draft): a provider's own setting
/// only while that provider is chosen. A key outside the table follows the same rule.
#[uniffi::export]
pub fn config_field_visible(key: String, config_json: String) -> bool {
    VoiceChoices::read(&config_root(&config_json)).shows(&visibility(&key))
}

/// The keys of the section `slug` names that show under `config_json`, in order (none for an
/// unknown slug). One read of the draft for the whole section.
#[uniffi::export]
pub fn config_section_visible_keys(slug: String, config_json: String) -> Vec<String> {
    let Some((section, _, specs)) = SECTIONS.iter().find(|(_, s, _)| *s == slug) else {
        return Vec::new();
    };
    let choices = VoiceChoices::read(&config_root(&config_json));
    specs
        .iter()
        .map(|spec| field(*section, spec))
        .filter(|field| choices.shows(&field.visibility))
        .map(|field| field.key)
        .collect()
}

// MARK: - Options and kinds

fn personality_options(root: &Map<String, Value>) -> Vec<String> {
    let mut result = vec![String::new()];
    for builtin in BUILT_IN_PERSONALITIES {
        if !result.iter().any(|seen| seen == builtin) {
            result.push((*builtin).to_owned());
        }
    }
    for path in ["personalities", "agent.personalities"] {
        let Some(Value::Object(map)) = get_nested_value(root, path) else { continue };
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();
        for name in names {
            let folded = name.trim().to_lowercase();
            if !folded.is_empty() && folded != "neutral" && !result.contains(&folded) {
                result.push(folded);
            }
        }
    }
    result
}

/// The options a field offers (`enumOptions`, upstream `config-field.tsx`): the gateway schema's
/// (`schema_options`), else the profile's personalities for `display.personality`, else the
/// table's; custom command providers join `tts.provider`/`stt.provider` when the schema lists
/// none; `tts-1` narrows the OpenAI voices; a current value the list lacks joins it. `None`:
/// the field offers no options.
#[uniffi::export]
pub fn config_field_options(
    key: String,
    schema_options: Vec<String>,
    current_value: Option<String>,
    config_json: String,
) -> Option<Vec<String>> {
    let root = config_root(&config_json);
    let from_schema = !schema_options.is_empty();
    let mut options = if from_schema {
        Some(schema_options)
    } else if key == PERSONALITY_KEY {
        Some(personality_options(&root))
    } else {
        spec(&key)
            .filter(|(_, spec)| !spec.options.is_empty())
            .map(|(_, spec)| spec.options.iter().map(|option| (*option).to_owned()).collect())
    };
    if let Some(list) = options.as_mut() {
        if !from_schema && (key == "tts.provider" || key == "stt.provider") {
            for custom in config_command_provider_names(config_json.clone(), key[..3].to_owned()) {
                if !list.contains(&custom) {
                    list.push(custom);
                }
            }
        }
        if key == "tts.openai.voice" {
            let model = get_nested_value(&root, "tts.openai.model").and_then(Value::as_str).unwrap_or_default();
            if OPENAI_TTS1_MODELS.contains(&model) {
                list.retain(|voice| OPENAI_TTS1_VOICES.contains(&voice.as_str()));
            }
        }
    }
    let mut options = options?;
    if let Some(current) = current_value.filter(|current| !current.is_empty()) {
        if !options.contains(&current) {
            options.push(current);
        }
    }
    Some(options)
}

/// The control the apps give a field of the live schema (`config-field.tsx`): the fallback
/// models editor, a switch for a boolean, a choice when it `offers_options`
/// (`config_field_options` is not `None`), a number, a list, else text. A number takes the
/// table's whole-or-fraction and limits; a key outside the table any number.
#[uniffi::export]
pub fn config_field_kind(schema: ConfigFieldSchema, offers_options: bool) -> ConfigFieldKind {
    if schema.key == FALLBACK_MODELS_KEY {
        return ConfigFieldKind::FallbackModels;
    }
    match schema.field_type.as_str() {
        "boolean" => ConfigFieldKind::Toggle,
        _ if offers_options => ConfigFieldKind::Choice,
        "number" => match spec(&schema.key).map(|(_, spec)| spec.kind.field_kind()) {
            Some(kind @ (ConfigFieldKind::Integer { .. } | ConfigFieldKind::Decimal { .. })) => kind,
            _ => ConfigFieldKind::Decimal { min: None, max: None },
        },
        "list" => ConfigFieldKind::TextList,
        _ => ConfigFieldKind::Text,
    }
}

// MARK: - Values

/// A number typed into a field of `kind` (any other kind reads as an unbounded decimal): empty
/// is 0 and a whole number stays one, as on the phones; a fraction for a whole-number field and
/// a value outside the field's limits are refused.
#[uniffi::export]
pub fn config_number_input(kind: ConfigFieldKind, text: String) -> ConfigNumberInput {
    let text = text.trim();
    let (integer, min, max) = match kind {
        ConfigFieldKind::Integer { min, max } => (true, min.map(|v| v as f64), max.map(|v| v as f64)),
        ConfigFieldKind::Decimal { min, max } => (false, min, max),
        _ => (false, None, None),
    };
    let (json, value) = if text.is_empty() {
        ("0".to_owned(), 0.0)
    } else if let Ok(whole) = text.parse::<i64>() {
        (whole.to_string(), whole as f64)
    } else {
        match text.parse::<f64>() {
            Ok(number) if number.is_finite() => {
                if integer {
                    if number.fract() != 0.0 || number.abs() >= i64::MAX as f64 {
                        return ConfigNumberInput::NotWhole;
                    }
                    ((number as i64).to_string(), number)
                } else {
                    match serde_json::Number::from_f64(number) {
                        Some(json) => (json.to_string(), number),
                        None => return ConfigNumberInput::NotANumber,
                    }
                }
            }
            _ => return ConfigNumberInput::NotANumber,
        }
    };
    if min.is_some_and(|min| value < min) || max.is_some_and(|max| value > max) {
        return ConfigNumberInput::OutOfRange;
    }
    ConfigNumberInput::Value { json }
}

/// A list value as its field shows it: the items, comma-separated (a non-text item as JSON).
#[uniffi::export]
pub fn config_list_text(value_json: Option<String>) -> String {
    let Some(Value::Array(items)) = value_json.and_then(|json| serde_json::from_str(&json).ok()) else {
        return String::new();
    };
    items
        .iter()
        .map(|item| match item {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The comma-separated items typed into a list field, trimmed, empty ones dropped, as JSON.
#[uniffi::export]
pub fn config_list_value_json(text: String) -> String {
    let items: Vec<Value> = text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| Value::String(item.to_owned()))
        .collect();
    Value::Array(items).to_string()
}

fn fallback_text(value: Option<Value>) -> String {
    match value {
        Some(Value::String(text)) => text,
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// The editor rows of a `fallback_providers` value (`fallback-models-field.tsx:29-51`): an entry
/// keeps its other keys, a legacy `"provider/model"` string splits in two, anything else is an
/// empty row.
#[uniffi::export]
pub fn config_fallback_models(value_json: Option<String>) -> Vec<ConfigFallbackModel> {
    let Some(Value::Array(items)) = value_json.and_then(|json| serde_json::from_str(&json).ok()) else {
        return Vec::new();
    };
    let empty = || ConfigFallbackModel { provider: String::new(), model: String::new(), extra_json: "{}".into() };
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(mut entry) => {
                let provider = fallback_text(entry.remove("provider"));
                let model = fallback_text(entry.remove("model"));
                ConfigFallbackModel { provider, model, extra_json: Value::Object(entry).to_string() }
            }
            Value::String(text) => match text.find('/') {
                Some(slash) if slash > 0 => ConfigFallbackModel {
                    provider: text[..slash].to_owned(),
                    model: text[slash + 1..].to_owned(),
                    ..empty()
                },
                _ => ConfigFallbackModel { model: text, ..empty() },
            },
            _ => empty(),
        })
        .collect()
}

/// Whether a row is complete: the gateway drops an entry without both (`fallback_config.py:119-122`).
#[uniffi::export]
pub fn config_fallback_model_is_complete(row: ConfigFallbackModel) -> bool {
    !row.provider.trim().is_empty() && !row.model.trim().is_empty()
}

/// The `fallback_providers` value to write: complete rows only, so a half-filled row is never
/// saved, each with its other keys.
#[uniffi::export]
pub fn config_fallback_models_json(rows: Vec<ConfigFallbackModel>) -> String {
    let items: Vec<Value> = rows
        .into_iter()
        .filter(|row| config_fallback_model_is_complete(row.clone()))
        .map(|row| {
            let mut entry = match serde_json::from_str(&row.extra_json) {
                Ok(Value::Object(entry)) => entry,
                _ => Map::new(),
            };
            entry.insert("provider".into(), Value::String(row.provider));
            entry.insert("model".into(), Value::String(row.model));
            Value::Object(entry)
        })
        .collect();
    Value::Array(items).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_has_a_unique_slug_and_every_key_one_section() {
        let sections = config_sections();
        let mut keys: Vec<&str> = sections.iter().flat_map(|s| s.fields.iter().map(|f| f.key.as_str())).collect();
        let total = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), total);
        for (section, &(id, slug, _)) in sections.iter().zip(SECTIONS) {
            assert_eq!((section.id, section.slug.as_str()), (id, slug));
            assert!(section.fields.iter().all(|field| field.section == section.id));
        }
    }

    #[test]
    fn whole_numbers_stay_whole_and_fractions_keep_their_digits() {
        let int = ConfigFieldKind::Integer { min: None, max: None };
        let dec = ConfigFieldKind::Decimal { min: None, max: None };
        assert_eq!(config_number_input(int.clone(), " 42 ".into()), ConfigNumberInput::Value { json: "42".into() });
        assert_eq!(config_number_input(int.clone(), "5.0".into()), ConfigNumberInput::Value { json: "5".into() });
        assert_eq!(config_number_input(int, "2.5".into()), ConfigNumberInput::NotWhole);
        assert_eq!(config_number_input(dec.clone(), "0.25".into()), ConfigNumberInput::Value { json: "0.25".into() });
        assert_eq!(config_number_input(dec.clone(), "3".into()), ConfigNumberInput::Value { json: "3".into() });
        assert_eq!(config_number_input(dec.clone(), "".into()), ConfigNumberInput::Value { json: "0".into() });
        for bad in ["abc", "1,5", "inf", "NaN"] {
            assert_eq!(config_number_input(dec.clone(), bad.into()), ConfigNumberInput::NotANumber, "{bad}");
        }
    }
}
