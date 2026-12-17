//! Settings ▸ Configuration's one field table (`core/src/design/settings_config.rs`): the sections
//! and keys the phones showed before the move, field for field; the kinds today's gateway schema
//! gives them; the documented limits; that no field is secret; when a provider's setting shows;
//! the options a field offers; and the value helpers the editors share.

use std::collections::{BTreeMap, BTreeSet};

use hermes_core::{
    config_fallback_model_is_complete, config_fallback_models, config_fallback_models_json, config_field,
    config_field_kind, config_field_options, config_field_visible, config_list_text, config_list_value_json,
    config_number_input, config_section_visible_keys, config_sections, settings::config::ConfigFieldSchema,
    ConfigFallbackModel, ConfigFieldKind, ConfigFieldVisibility, ConfigNumberInput, ConfigSectionId,
};
use serde_json::{json, Value};

/// Both phones' `sectionKeys` before the move (`HermesAppModel+SettingsConfig.swift:6-127`,
/// `SettingsConfig.kt:22-142`), identical on the two.
const PHONE_SECTIONS: &[(&str, &[&str])] = &[
    (
        "model",
        &[
            "model_context_length",
            "fallback_providers",
            "delegation.model",
            "delegation.provider",
            "delegation.max_iterations",
            "delegation.max_concurrent_children",
            "delegation.child_timeout_seconds",
            "delegation.reasoning_effort",
        ],
    ),
    ("chat", &["display.personality", "timezone", "display.show_reasoning", "agent.image_input_mode"]),
    (
        "workspace",
        &[
            "terminal.cwd",
            "desktop.repo_scan_enabled",
            "desktop.repo_scan_roots",
            "desktop.repo_scan_exclude_paths",
            "code_execution.mode",
            "terminal.persistent_shell",
            "terminal.env_passthrough",
            "file_read_max_chars",
        ],
    ),
    (
        "safety",
        &[
            "approvals.mode",
            "approvals.timeout",
            "approvals.mcp_reload_confirm",
            "command_allowlist",
            "security.redact_secrets",
            "security.allow_private_urls",
            "checkpoints.enabled",
        ],
    ),
    ("browser", &["browser.use_real_profile", "browser.allow_private_urls", "browser.auto_local_for_private_urls"]),
    (
        "memory",
        &[
            "memory.memory_enabled",
            "memory.user_profile_enabled",
            "memory.memory_char_limit",
            "memory.user_char_limit",
            "memory.provider",
            "context.engine",
            "compression.enabled",
            "compression.threshold",
            "compression.codex_gpt55_autoraise",
            "compression.target_ratio",
            "compression.protect_last_n",
            "auxiliary.compression.timeout",
        ],
    ),
    (
        "voice",
        &[
            "voice.voice_chat_mode",
            "voice.gpt_live.voice",
            "voice.gpt_live.instructions",
            "tts.provider",
            "stt.enabled",
            "stt.echo_transcripts",
            "stt.provider",
            "stt.streaming",
            "voice.auto_tts",
            "tts.edge.voice",
            "tts.openai.model",
            "tts.openai.voice",
            "tts.elevenlabs.voice_id",
            "tts.elevenlabs.model_id",
            "tts.xai.voice_id",
            "tts.xai.language",
            "tts.xai.speed",
            "tts.xai.auto_speech_tags",
            "tts.xai.optimize_streaming_latency",
            "tts.xai.sample_rate",
            "tts.xai.bit_rate",
            "tts.minimax.model",
            "tts.minimax.voice_id",
            "tts.mistral.model",
            "tts.mistral.voice_id",
            "tts.gemini.model",
            "tts.gemini.voice",
            "tts.neutts.model",
            "tts.neutts.device",
            "tts.kittentts.model",
            "tts.kittentts.voice",
            "tts.piper.voice",
            "tts.deepinfra.model",
            "tts.deepinfra.voice",
            "stt.local.model",
            "stt.local.language",
            "stt.openai.model",
            "stt.openai.streaming_model",
            "stt.groq.model",
            "stt.mistral.model",
            "stt.xai.model",
            "stt.deepinfra.model",
            "stt.elevenlabs.model_id",
            "stt.elevenlabs.language_code",
            "stt.elevenlabs.tag_audio_events",
            "stt.elevenlabs.diarize",
            "voice.max_recording_seconds",
            "voice.client_direct",
        ],
    ),
    (
        "advanced",
        &[
            "toolsets",
            "terminal.backend",
            "terminal.timeout",
            "terminal.docker_image",
            "terminal.singularity_image",
            "terminal.modal_image",
            "terminal.daytona_image",
            "tool_output.max_bytes",
            "tool_output.max_lines",
            "tool_output.max_line_length",
            "checkpoints.max_snapshots",
            "agent.max_turns",
            "agent.api_max_retries",
            "agent.service_tier",
            "agent.tool_use_enforcement",
            "updates.non_interactive_local_changes",
        ],
    ),
];

/// Both phones' `fallbackEnumOptions` (`HermesAppModel+SettingsConfig.swift:130-142`).
const PHONE_FALLBACK_OPTIONS: &[(&str, &[&str])] = &[
    ("agent.image_input_mode", &["auto", "native", "text"]),
    ("approvals.mode", &["manual", "smart", "off"]),
    ("code_execution.mode", &["project", "strict"]),
    ("context.engine", &["compressor", "default", "custom"]),
    ("delegation.reasoning_effort", &["", "none", "minimal", "low", "medium", "high", "xhigh"]),
    ("terminal.backend", &["local", "docker", "singularity", "modal", "daytona", "ssh"]),
    ("stt.elevenlabs.model_id", &["scribe_v2", "scribe_v1"]),
    ("stt.local.model", &["tiny", "base", "small", "medium", "large-v3", "turbo"]),
    ("stt.provider", &["local", "groq", "openai", "mistral", "xai", "elevenlabs", "deepinfra"]),
    ("voice.voice_chat_mode", &["chained", "gpt-live"]),
    (
        "tts.openai.voice",
        &[
            "alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage", "shimmer",
            "verse",
        ],
    ),
];

/// Both phones' `freeInputKeys`.
const PHONE_FREE_INPUT: &[&str] =
    &["tts.openai.voice", "tts.openai.model", "tts.edge.voice", "tts.elevenlabs.voice_id", "delegation.model"];

/// Today's gateway schema for the table's keys (`hermes_cli/web_server_config.py` `CONFIG_SCHEMA`:
/// the `DEFAULT_CONFIG` value's type or its override, and whether it lists options), `None` for a
/// key it lacks. What the phones render follows from it.
const GATEWAY_SCHEMA: &[(&str, Option<(&str, bool)>)] = &[
    ("model_context_length", Some(("number", false))),
    ("fallback_providers", Some(("list", false))),
    ("delegation.model", Some(("string", false))),
    ("delegation.provider", Some(("string", false))),
    ("delegation.max_iterations", Some(("number", false))),
    ("delegation.max_concurrent_children", Some(("number", false))),
    ("delegation.child_timeout_seconds", Some(("number", false))),
    ("delegation.reasoning_effort", Some(("select", true))),
    ("display.personality", Some(("string", false))),
    ("timezone", Some(("select", true))),
    ("display.show_reasoning", Some(("boolean", false))),
    ("agent.image_input_mode", Some(("string", false))),
    ("terminal.cwd", Some(("string", false))),
    ("desktop.repo_scan_enabled", Some(("boolean", false))),
    ("desktop.repo_scan_roots", Some(("list", false))),
    ("desktop.repo_scan_exclude_paths", Some(("list", false))),
    ("code_execution.mode", Some(("string", false))),
    ("terminal.persistent_shell", Some(("boolean", false))),
    ("terminal.env_passthrough", Some(("list", false))),
    ("file_read_max_chars", Some(("number", false))),
    ("approvals.mode", Some(("select", true))),
    ("approvals.timeout", Some(("number", false))),
    ("approvals.mcp_reload_confirm", Some(("boolean", false))),
    ("command_allowlist", Some(("list", false))),
    ("security.redact_secrets", Some(("boolean", false))),
    ("security.allow_private_urls", Some(("boolean", false))),
    ("checkpoints.enabled", Some(("boolean", false))),
    ("browser.use_real_profile", Some(("boolean", false))),
    ("browser.allow_private_urls", Some(("boolean", false))),
    ("browser.auto_local_for_private_urls", Some(("boolean", false))),
    ("memory.memory_enabled", Some(("boolean", false))),
    ("memory.user_profile_enabled", Some(("boolean", false))),
    ("memory.memory_char_limit", Some(("number", false))),
    ("memory.user_char_limit", Some(("number", false))),
    ("memory.provider", Some(("select", true))),
    ("context.engine", Some(("select", true))),
    ("compression.enabled", Some(("boolean", false))),
    ("compression.threshold", Some(("number", false))),
    ("compression.codex_gpt55_autoraise", Some(("boolean", false))),
    ("compression.target_ratio", Some(("number", false))),
    ("compression.protect_last_n", Some(("number", false))),
    ("auxiliary.compression.timeout", Some(("number", false))),
    ("voice.voice_chat_mode", Some(("string", false))),
    ("voice.gpt_live.voice", Some(("string", false))),
    ("voice.gpt_live.instructions", Some(("string", false))),
    ("tts.provider", Some(("select", true))),
    ("stt.enabled", Some(("boolean", false))),
    ("stt.echo_transcripts", Some(("boolean", false))),
    ("stt.provider", Some(("select", true))),
    ("stt.streaming", Some(("boolean", false))),
    ("voice.auto_tts", Some(("boolean", false))),
    ("tts.edge.voice", Some(("string", false))),
    ("tts.openai.model", Some(("string", false))),
    ("tts.openai.voice", Some(("string", false))),
    ("tts.elevenlabs.voice_id", Some(("string", false))),
    ("tts.elevenlabs.model_id", Some(("string", false))),
    ("tts.xai.voice_id", Some(("string", false))),
    ("tts.xai.language", Some(("string", false))),
    ("tts.xai.speed", Some(("number", false))),
    ("tts.xai.auto_speech_tags", Some(("boolean", false))),
    ("tts.xai.optimize_streaming_latency", Some(("number", false))),
    ("tts.xai.sample_rate", Some(("number", false))),
    ("tts.xai.bit_rate", Some(("number", false))),
    ("tts.minimax.model", Some(("string", false))),
    ("tts.minimax.voice_id", Some(("string", false))),
    ("tts.mistral.model", Some(("string", false))),
    ("tts.mistral.voice_id", Some(("string", false))),
    ("tts.gemini.model", Some(("string", false))),
    ("tts.gemini.voice", Some(("string", false))),
    ("tts.neutts.model", Some(("string", false))),
    ("tts.neutts.device", Some(("string", false))),
    ("tts.kittentts.model", Some(("string", false))),
    ("tts.kittentts.voice", Some(("string", false))),
    ("tts.piper.voice", Some(("string", false))),
    ("tts.deepinfra.model", Some(("string", false))),
    ("tts.deepinfra.voice", Some(("string", false))),
    ("stt.local.model", Some(("select", true))),
    ("stt.local.language", Some(("string", false))),
    ("stt.openai.model", Some(("select", true))),
    ("stt.openai.streaming_model", Some(("select", true))),
    ("stt.groq.model", Some(("select", true))),
    ("stt.mistral.model", Some(("select", true))),
    ("stt.xai.model", Some(("select", true))),
    ("stt.deepinfra.model", Some(("string", false))),
    ("stt.elevenlabs.model_id", Some(("select", true))),
    ("stt.elevenlabs.language_code", Some(("string", false))),
    ("stt.elevenlabs.tag_audio_events", Some(("boolean", false))),
    ("stt.elevenlabs.diarize", Some(("boolean", false))),
    ("voice.max_recording_seconds", Some(("number", false))),
    ("voice.client_direct", Some(("boolean", false))),
    ("toolsets", Some(("list", false))),
    ("terminal.backend", Some(("select", true))),
    ("terminal.timeout", Some(("number", false))),
    ("terminal.docker_image", Some(("string", false))),
    ("terminal.singularity_image", None),
    ("terminal.modal_image", Some(("string", false))),
    ("terminal.daytona_image", Some(("string", false))),
    ("tool_output.max_bytes", Some(("number", false))),
    ("tool_output.max_lines", Some(("number", false))),
    ("tool_output.max_line_length", Some(("number", false))),
    ("checkpoints.max_snapshots", Some(("number", false))),
    ("agent.max_turns", Some(("string", false))),
    ("agent.api_max_retries", Some(("number", false))),
    ("agent.service_tier", Some(("select", true))),
    ("agent.tool_use_enforcement", Some(("string", false))),
    ("updates.non_interactive_local_changes", Some(("select", true))),
];

fn schema(key: &str, field_type: &str, options: &[&str]) -> ConfigFieldSchema {
    ConfigFieldSchema {
        key: key.into(),
        field_type: field_type.into(),
        category: "general".into(),
        description: None,
        options: options.iter().map(|o| (*o).to_owned()).collect(),
        searchable: false,
        clearable: false,
    }
}

fn kind(key: &str) -> ConfigFieldKind {
    config_field(key.into()).unwrap_or_else(|| panic!("{key} is in the table")).kind
}

#[test]
fn the_table_is_the_phones_sections_field_for_field() {
    let sections = config_sections();
    let table: Vec<(String, Vec<String>)> =
        sections.iter().map(|s| (s.slug.clone(), s.fields.iter().map(|f| f.key.clone()).collect())).collect();
    let phones: Vec<(String, Vec<String>)> = PHONE_SECTIONS
        .iter()
        .map(|(slug, keys)| ((*slug).to_owned(), keys.iter().map(|k| (*k).to_owned()).collect()))
        .collect();
    assert_eq!(table, phones);
    assert_eq!(sections.iter().map(|s| s.fields.len()).sum::<usize>(), 106);
    assert_eq!(
        sections.iter().map(|s| s.id).collect::<Vec<_>>(),
        [
            ConfigSectionId::ModelAndAgents,
            ConfigSectionId::Chat,
            ConfigSectionId::Workspace,
            ConfigSectionId::Safety,
            ConfigSectionId::Browser,
            ConfigSectionId::MemoryAndContext,
            ConfigSectionId::Voice,
            ConfigSectionId::Advanced,
        ]
    );
}

#[test]
fn the_table_offers_the_phones_fallback_options_and_free_input_keys() {
    let fields: Vec<_> = config_sections().into_iter().flat_map(|s| s.fields).collect();
    let options: BTreeMap<String, Vec<String>> =
        fields.iter().filter(|f| !f.options.is_empty()).map(|f| (f.key.clone(), f.options.clone())).collect();
    let phones: BTreeMap<String, Vec<String>> = PHONE_FALLBACK_OPTIONS
        .iter()
        .map(|(key, opts)| ((*key).to_owned(), opts.iter().map(|o| (*o).to_owned()).collect()))
        .collect();
    assert_eq!(options, phones);
    let free: BTreeSet<&str> = fields.iter().filter(|f| f.free_input).map(|f| f.key.as_str()).collect();
    assert_eq!(free, PHONE_FREE_INPUT.iter().copied().collect());
}

#[test]
fn each_kind_is_what_the_phones_render_for_todays_gateway_schema() {
    let fields: Vec<_> = config_sections().into_iter().flat_map(|s| s.fields).collect();
    assert_eq!(fields.len(), GATEWAY_SCHEMA.len());
    for (field, (key, gateway)) in fields.iter().zip(GATEWAY_SCHEMA) {
        assert_eq!(field.key, *key);
        let Some((field_type, has_options)) = gateway else {
            // A key this gateway lacks is left out by the apps; an older one typed it as text.
            assert_eq!(field.kind, ConfigFieldKind::Text, "{key}");
            continue;
        };
        let live = schema(key, field_type, if *has_options { &["listed"] } else { &[] });
        let offers = config_field_options(key.to_string(), live.options.clone(), None, "{}".into()).is_some();
        assert_eq!(config_field_kind(live, offers), field.kind, "{key}");
    }
    let count = |want: fn(&ConfigFieldKind) -> bool| fields.iter().filter(|f| want(&f.kind)).count();
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::Toggle)), 22);
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::Integer { .. })), 20);
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::Decimal { .. })), 3);
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::Choice)), 22);
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::Text)), 33);
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::TextList)), 5);
    assert_eq!(count(|k| matches!(k, ConfigFieldKind::FallbackModels)), 1);
}

#[test]
fn the_live_schema_picks_the_control_as_the_phones_do() {
    // The fallback models editor whatever the type; a boolean before options; options before a number.
    assert_eq!(config_field_kind(schema("fallback_providers", "list", &[]), false), ConfigFieldKind::FallbackModels);
    assert_eq!(config_field_kind(schema("stt.enabled", "boolean", &["x"]), true), ConfigFieldKind::Toggle);
    assert_eq!(config_field_kind(schema("tts.xai.sample_rate", "number", &["24000"]), true), ConfigFieldKind::Choice);
    // A select the gateway lists nothing for, with no options of the table's, is text.
    assert_eq!(config_field_kind(schema("stt.xai.model", "select", &[]), false), ConfigFieldKind::Text);
    // An older gateway's types win over the table's.
    assert_eq!(config_field_kind(schema("approvals.timeout", "string", &[]), false), ConfigFieldKind::Text);
    // A number outside the table takes any number.
    assert_eq!(
        config_field_kind(schema("logging.max_size", "number", &[]), false),
        ConfigFieldKind::Decimal { min: None, max: None }
    );
}

#[test]
fn limits_are_the_ranges_the_gateway_documents() {
    assert_eq!(kind("model_context_length"), ConfigFieldKind::Integer { min: Some(0), max: None });
    assert_eq!(kind("delegation.max_concurrent_children"), ConfigFieldKind::Integer { min: Some(1), max: None });
    assert_eq!(kind("compression.threshold"), ConfigFieldKind::Decimal { min: Some(0.0), max: Some(1.0) });
    assert_eq!(kind("compression.target_ratio"), ConfigFieldKind::Decimal { min: Some(0.0), max: Some(1.0) });
    assert_eq!(kind("tts.xai.speed"), ConfigFieldKind::Decimal { min: Some(0.7), max: Some(1.5) });
    assert_eq!(kind("tts.xai.optimize_streaming_latency"), ConfigFieldKind::Integer { min: Some(0), max: Some(2) });
    let bounded: Vec<String> = config_sections()
        .into_iter()
        .flat_map(|s| s.fields)
        .filter(|f| match f.kind {
            ConfigFieldKind::Integer { min, max } => min.is_some() || max.is_some(),
            ConfigFieldKind::Decimal { min, max } => min.is_some() || max.is_some(),
            _ => false,
        })
        .map(|f| f.key)
        .collect();
    assert_eq!(bounded.len(), 6, "{bounded:?}");

    let speed = kind("tts.xai.speed");
    assert_eq!(config_number_input(speed.clone(), "1.2".into()), ConfigNumberInput::Value { json: "1.2".into() });
    assert_eq!(config_number_input(speed.clone(), "1.5".into()), ConfigNumberInput::Value { json: "1.5".into() });
    assert_eq!(config_number_input(speed.clone(), "1.6".into()), ConfigNumberInput::OutOfRange);
    assert_eq!(config_number_input(speed, "".into()), ConfigNumberInput::OutOfRange, "empty is 0, below 0.7");
    let latency = kind("tts.xai.optimize_streaming_latency");
    assert_eq!(config_number_input(latency.clone(), "2".into()), ConfigNumberInput::Value { json: "2".into() });
    assert_eq!(config_number_input(latency.clone(), "3".into()), ConfigNumberInput::OutOfRange);
    assert_eq!(config_number_input(latency, "1.5".into()), ConfigNumberInput::NotWhole);
    let turns = kind("delegation.max_iterations");
    assert_eq!(config_number_input(turns.clone(), "-4".into()), ConfigNumberInput::Value { json: "-4".into() });
    assert_eq!(config_number_input(turns, "lots".into()), ConfigNumberInput::NotANumber);
    // A text field read as a number takes any.
    assert_eq!(
        config_number_input(ConfigFieldKind::Text, "2.5".into()),
        ConfigNumberInput::Value { json: "2.5".into() }
    );
}

#[test]
fn no_field_is_secret_or_names_a_secret() {
    let words = ["password", "secret", "token", "api_key", "apikey", "credential", "private_key", "basic_auth"];
    let names_secret = |part: &str| {
        words.iter().any(|w| part == *w || part.ends_with(&format!("_{w}")) || part.starts_with(&format!("{w}_")))
    };
    for field in config_sections().into_iter().flat_map(|s| s.fields) {
        assert!(!field.secret, "{}", field.key);
        assert!(!field.key.to_lowercase().split('.').any(names_secret), "{}", field.key);
    }
    assert!(names_secret("client_secret") && names_secret("basic_auth") && !names_secret("redact_secrets"));
    // The schema's fields edited elsewhere or holding secrets stay out.
    for key in ["model", "dashboard.basic_auth.password", "telemetry.shared_metrics.enabled", "providers"] {
        assert_eq!(config_field(key.into()), None, "{key}");
    }
}

#[test]
fn a_providers_own_setting_shows_with_its_provider_only() {
    assert_eq!(
        config_field("tts.openai.voice".into()).unwrap().visibility,
        ConfigFieldVisibility::TtsProvider { provider: "openai".into() }
    );
    assert_eq!(
        config_field("stt.local.model".into()).unwrap().visibility,
        ConfigFieldVisibility::SttProvider { provider: "local".into() }
    );
    for key in ["tts.provider", "stt.provider", "stt.enabled", "voice.gpt_live.voice", "approvals.mode"] {
        assert_eq!(config_field(key.into()).unwrap().visibility, ConfigFieldVisibility::Always, "{key}");
    }
    let providers = config_sections()
        .into_iter()
        .flat_map(|s| s.fields)
        .filter(|f| f.visibility != ConfigFieldVisibility::Always)
        .count();
    assert_eq!(providers, 37);

    // The phones' case (`testVoiceVisibilityAndOpenAITts1VoiceNarrowing`).
    let cfg = json!({"tts": {"provider": "openai", "openai": {"model": "tts-1", "voice": "alloy"}}, "stt": {"enabled": false, "provider": "local"}}).to_string();
    assert!(!config_field_visible("tts.edge.voice".into(), cfg.clone()));
    assert!(config_field_visible("tts.openai.voice".into(), cfg.clone()));
    assert!(!config_field_visible("stt.local.model".into(), cfg.clone()), "speech to text is off");
    // Nothing chosen: Edge and the local model.
    let unset = json!({"stt": {"enabled": true}}).to_string();
    assert!(config_field_visible("tts.edge.voice".into(), unset.clone()));
    assert!(config_field_visible("stt.local.model".into(), unset.clone()));
    assert!(!config_field_visible("stt.groq.model".into(), unset.clone()));
    // A key outside the table follows the same rule.
    assert!(!config_field_visible("tts.someone.voice".into(), unset));

    let keys = config_section_visible_keys("voice".into(), cfg);
    assert!(keys.contains(&"tts.openai.voice".to_owned()) && keys.contains(&"stt.enabled".to_owned()));
    assert!(!keys.iter().any(|k| k.starts_with("stt.local.") || k.starts_with("tts.edge.")));
    assert_eq!(keys.first().map(String::as_str), Some("voice.voice_chat_mode"), "in the section's order");
    assert_eq!(config_section_visible_keys("chat".into(), "not json".into()).len(), 4);
    assert!(config_section_visible_keys("nope".into(), "{}".into()).is_empty());
}

#[test]
fn options_come_from_the_schema_the_profile_or_the_table() {
    let opts = |key: &str, schema: &[&str], current: Option<&str>, cfg: &Value| {
        config_field_options(
            key.into(),
            schema.iter().map(|o| (*o).to_owned()).collect(),
            current.map(Into::into),
            cfg.to_string(),
        )
    };
    let empty = json!({});
    // The schema's own list wins, and a current value it lacks joins it.
    assert_eq!(opts("approvals.mode", &["a", "b"], Some("c"), &empty).unwrap(), ["a", "b", "c"]);
    assert_eq!(opts("approvals.mode", &[], None, &empty).unwrap(), ["manual", "smart", "off"]);
    assert_eq!(opts("approvals.mode", &[], Some(""), &empty).unwrap(), ["manual", "smart", "off"], "empty is no value");
    // A field with no options of its own offers none, whatever its value.
    assert_eq!(opts("terminal.cwd", &[], Some("/tmp"), &empty), None);
    assert_eq!(opts("tts.provider", &[], None, &empty), None);

    // Personalities: none, the built-ins, then the profile's own, folded, without "neutral".
    let cfg = json!({"personalities": {"Pirate ": {}, "neutral": {}, "helpful": {}}, "agent": {"personalities": {"zen": "x"}}});
    assert_eq!(
        opts("display.personality", &[], None, &cfg).unwrap(),
        ["", "helpful", "concise", "technical", "creative", "teacher", "pirate", "zen"]
    );

    // Custom command providers join the table's speech-to-text list, not the schema's.
    let custom = json!({"stt": {"providers": {"whisper-cpp": {"type": "command", "command": "whisper"}}}});
    let stt = opts("stt.provider", &[], None, &custom).unwrap();
    assert_eq!(stt.last().map(String::as_str), Some("whisper-cpp"));
    assert_eq!(stt.len(), 8);
    assert_eq!(opts("stt.provider", &["local"], None, &custom).unwrap(), ["local"]);

    // `tts-1` takes nine voices; the newer model all of them.
    let tts1 = json!({"tts": {"openai": {"model": "tts-1"}}});
    let narrowed = opts("tts.openai.voice", &[], None, &tts1).unwrap();
    assert!(narrowed.contains(&"alloy".to_owned()) && !narrowed.contains(&"marin".to_owned()));
    assert_eq!(narrowed.len(), 9);
    assert_eq!(opts("tts.openai.voice", &[], None, &empty).unwrap().len(), 13);
}

#[test]
fn list_and_fallback_values_read_and_write_as_the_phones_do() {
    assert_eq!(config_list_text(Some(r#"["web", "terminal", 3]"#.into())), "web, terminal, 3");
    assert_eq!(config_list_text(Some("{}".into())), "");
    assert_eq!(config_list_text(None), "");
    assert_eq!(config_list_value_json(" web, ,terminal ,".into()), r#"["web","terminal"]"#);
    assert_eq!(config_list_value_json("  ".into()), "[]");

    // The phones' case (`testFallbackRowsReadLegacyStringsAndSaveOnlyCompleteRows`).
    let raw = r#"["openrouter/anthropic/claude-sonnet-4.6",{"provider":"custom","model":"llama","base_url":"http://10.0.0.2:8080/v1"},"/odd",7]"#;
    let rows = config_fallback_models(Some(raw.into()));
    assert_eq!(rows.iter().map(|r| r.provider.as_str()).collect::<Vec<_>>(), ["openrouter", "custom", "", ""]);
    assert_eq!(
        rows.iter().map(|r| r.model.as_str()).collect::<Vec<_>>(),
        ["anthropic/claude-sonnet-4.6", "llama", "/odd", ""]
    );
    assert!(config_fallback_model_is_complete(rows[0].clone()));
    assert!(!config_fallback_model_is_complete(rows[2].clone()));

    let mut edited = rows[..2].to_vec();
    edited.push(ConfigFallbackModel { provider: "openai".into(), model: " ".into(), extra_json: "{}".into() });
    let saved = config_fallback_models_json(edited);
    let items: Vec<Value> = serde_json::from_str(&saved).unwrap();
    assert_eq!(items.len(), 2, "the half-filled row stays out");
    assert_eq!(items[1]["base_url"], "http://10.0.0.2:8080/v1");
    assert!(saved.contains("http://10.0.0.2"), "slashes are not escaped");
    // The draft's echo reads back as the same rows.
    assert_eq!(config_fallback_models(Some(saved)), rows[..2].to_vec());
    assert!(config_fallback_models(Some("not json".into())).is_empty());
}
