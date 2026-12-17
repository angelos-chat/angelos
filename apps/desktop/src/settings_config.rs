//! Settings ▸ Configuration without GPUI (so `portable/` tests it on Linux against the core's fake
//! gateway): the selected gateway profile's settings in the core's eight sections
//! (`hermes_core::config_sections`), edited in one draft that Save sends as a sparse diff. The
//! reads, writes, confirmations and words follow the Swift app
//! (`HermesAppModel+SettingsConfig.swift`, `AdminConfigViews.swift`). Only the table's keys are
//! shown, never the rest of the document: the gateway does not redact it, and it holds secrets.

use std::{collections::HashMap, io::Read, path::Path, sync::OnceLock};

use hermes_core::{
    ConfigFallbackModel, ConfigFieldKind, ConfigNumberInput, ConfigSection, ConfigSectionId,
    HermesClient, config_field, config_field_kind, config_field_options, config_list_text,
    config_list_value_json, config_number_input, config_section_visible_keys, config_sections,
    settings::config::{
        ConfigFieldSchema, ConfigSchema, config_clears_enabled_toolsets, config_diff_json,
        config_effective_show_reasoning, config_get_nested_json, config_set_nested_json,
        config_validate_import_json,
    },
};
use serde_json::Value;

/// The largest file an import reads (a configuration is a few KiB).
pub const MAX_IMPORT_BYTES: u64 = 1 << 20;

/// Under the section list, as on iOS.
pub const SECTIONS_NOTE: &str = "Hermes reads these from the profile's config.yaml on the gateway.";
pub const UNSAVED_NOTE: &str = "Changes in every section wait here until you save them.";

/// A section's name.
pub fn section_title(section: ConfigSectionId) -> &'static str {
    match section {
        ConfigSectionId::ModelAndAgents => "Model & Agents",
        ConfigSectionId::Chat => "Chat",
        ConfigSectionId::Workspace => "Workspace",
        ConfigSectionId::Safety => "Safety",
        ConfigSectionId::Browser => "Browser",
        ConfigSectionId::MemoryAndContext => "Memory & Context",
        ConfigSectionId::Voice => "Voice",
        ConfigSectionId::Advanced => "Advanced",
    }
}

/// The core's table, read once: the page asks for it as it draws.
fn table() -> &'static [ConfigSection] {
    static TABLE: OnceLock<Vec<ConfigSection>> = OnceLock::new();
    TABLE.get_or_init(config_sections)
}

/// The sections, in order.
pub fn sections() -> impl Iterator<Item = ConfigSectionId> {
    table().iter().map(|section| section.id)
}

fn section(id: ConfigSectionId) -> Option<&'static ConfigSection> {
    table().iter().find(|section| section.id == id)
}

/// The phones' names for the fields that have one (`DesktopConfigSections.fieldLabels`).
const FIELD_LABELS: &[(&str, &str)] = &[
    ("model_context_length", "Context length"),
    ("fallback_providers", "Fallback models"),
    ("delegation.model", "Delegation model"),
    ("delegation.provider", "Delegation provider"),
    ("delegation.max_iterations", "Delegation max iterations"),
    (
        "delegation.max_concurrent_children",
        "Max concurrent subagents",
    ),
    (
        "delegation.child_timeout_seconds",
        "Subagent timeout (seconds)",
    ),
    ("delegation.reasoning_effort", "Delegation reasoning effort"),
    ("display.personality", "Personality"),
    ("timezone", "Timezone"),
    ("display.show_reasoning", "Show reasoning blocks"),
    ("agent.image_input_mode", "Image input mode"),
    ("terminal.cwd", "Default working directory"),
    ("code_execution.mode", "Code execution mode"),
    ("terminal.persistent_shell", "Persistent shell"),
    ("terminal.env_passthrough", "Env passthrough"),
    ("file_read_max_chars", "Max file read chars"),
    ("approvals.mode", "Approval mode"),
    ("approvals.timeout", "Approval timeout (seconds)"),
    ("approvals.mcp_reload_confirm", "Confirm MCP reloads"),
    ("command_allowlist", "Command allowlist"),
    ("security.redact_secrets", "Redact secrets in tool outputs"),
    ("security.allow_private_urls", "Allow private URLs"),
    ("checkpoints.enabled", "Checkpoints enabled"),
    ("browser.use_real_profile", "Use real browser profile"),
    (
        "browser.allow_private_urls",
        "Allow private URLs in browser",
    ),
    (
        "browser.auto_local_for_private_urls",
        "Auto-local browser for private URLs",
    ),
    ("memory.memory_enabled", "Agent memory (MEMORY.md)"),
    ("memory.user_profile_enabled", "User profile (USER.md)"),
    ("memory.memory_char_limit", "Memory character limit"),
    ("memory.user_char_limit", "User profile character limit"),
    ("memory.provider", "Memory provider"),
    ("context.engine", "Context engine"),
    ("compression.enabled", "Context compression"),
    ("compression.threshold", "Compression threshold"),
    ("toolsets", "Enabled toolsets"),
    ("terminal.backend", "Terminal backend"),
];

/// A field's name: the phones' where they have one, else its key's last part in words.
pub fn field_label(key: &str) -> String {
    if let Some((_, label)) = FIELD_LABELS.iter().find(|(known, _)| *known == key) {
        return (*label).to_owned();
    }
    let leaf = key.rsplit('.').next().unwrap_or(key);
    leaf.split('_')
        .map(|word| {
            let lower = word.to_lowercase();
            let mut chars = lower.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// An option's name: itself, or what leaving the setting unset means.
pub fn option_label(key: &str, option: &str) -> String {
    if !option.is_empty() {
        return option.to_owned();
    }
    match key {
        "display.personality" => "None",
        "memory.provider" => "Built-in only",
        "timezone" => "System default",
        _ => "(none)",
    }
    .to_owned()
}

/// Why a typed number is not taken, in the field's words.
pub fn number_problem(kind: &ConfigFieldKind, input: &ConfigNumberInput) -> Option<String> {
    let (min, max) = match kind {
        ConfigFieldKind::Integer { min, max } => {
            (min.map(|v| v.to_string()), max.map(|v| v.to_string()))
        }
        ConfigFieldKind::Decimal { min, max } => {
            (min.map(|v| v.to_string()), max.map(|v| v.to_string()))
        }
        _ => (None, None),
    };
    Some(match input {
        ConfigNumberInput::Value { .. } => return None,
        ConfigNumberInput::NotANumber => "Enter a number.".to_owned(),
        ConfigNumberInput::NotWhole => "Enter a whole number.".to_owned(),
        ConfigNumberInput::OutOfRange => match (min, max) {
            (Some(min), Some(max)) => format!("Enter a number from {min} to {max}."),
            (Some(min), None) => format!("Enter {min} or more."),
            (None, Some(max)) => format!("Enter {max} or less."),
            (None, None) => "Enter a number.".to_owned(),
        },
    })
}

// MARK: - Confirmations

const WIPE_MESSAGE: &str = "Clearing every enabled toolset disables memory, terminal, web search, \
    delegation, and most tools on this profile.";
const RESET_MESSAGE: &str =
    "This replaces customized settings on the selected profile with Hermes default values.";
const IMPORT_MESSAGE: &str = "Settings in the file replace the selected profile's settings, and \
    unsaved changes are discarded.";
const IMPORT_WIPE_MESSAGE: &str = " The file also clears every enabled toolset, which disables \
    memory, terminal, web search, delegation, and most tools.";
const EXPORT_MESSAGE: &str =
    "The file holds this profile's own settings as plain text. Keep it somewhere private.";

/// The questions the page asks before it writes (Owner Decision 2), worded as on iOS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirmation {
    /// An edit empties the enabled toolsets: `next` is the draft it leaves, saved once confirmed.
    WipeToolsets {
        next: String,
    },
    ResetToDefaults,
    /// A checked file; `clears_toolsets` when it empties a non-empty `toolsets` list.
    Import {
        json: String,
        clears_toolsets: bool,
    },
    /// The file leaves the app as plain text, so it asks first.
    Export,
}

impl Confirmation {
    pub fn title(&self) -> &'static str {
        match self {
            Self::WipeToolsets { .. } => "Clear all enabled toolsets?",
            Self::ResetToDefaults => "Reset configuration to defaults?",
            Self::Import { .. } => "Import configuration?",
            Self::Export => "Export configuration?",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::WipeToolsets { .. } => WIPE_MESSAGE.to_owned(),
            Self::ResetToDefaults => RESET_MESSAGE.to_owned(),
            Self::Import {
                clears_toolsets, ..
            } => {
                let mut text = IMPORT_MESSAGE.to_owned();
                if *clears_toolsets {
                    text.push_str(IMPORT_WIPE_MESSAGE);
                }
                text
            }
            Self::Export => EXPORT_MESSAGE.to_owned(),
        }
    }

    pub fn confirm_label(&self) -> &'static str {
        match self {
            Self::WipeToolsets { .. } => "Clear Toolsets",
            Self::ResetToDefaults => "Reset to Defaults",
            Self::Import { .. } => "Import",
            Self::Export => "Export",
        }
    }
}

// MARK: - The editor

/// A field as its row shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldRow {
    pub key: String,
    pub label: String,
    pub description: Option<String>,
    pub kind: ConfigFieldKind,
    /// A choice that also takes typed text.
    pub free_input: bool,
    /// What a choice offers.
    pub options: Vec<String>,
    /// A switch's state.
    pub on: bool,
    /// The value as its field shows it (empty for none).
    pub text: String,
}

/// What an edit did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Applied,
    /// The draft is untouched until the user answers.
    Confirm(Confirmation),
    /// Not taken: why, in the field's words.
    Invalid(String),
}

/// The draft the sections edit, against what the gateway last confirmed.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigEditor {
    baseline: String,
    draft: String,
    schema: HashMap<String, ConfigFieldSchema>,
}

fn decoded_string(json: Option<&str>) -> Option<String> {
    match serde_json::from_str(json?).ok()? {
        Value::String(text) => Some(text),
        _ => None,
    }
}

impl ConfigEditor {
    /// A read document and its schema; the draft starts as the document.
    pub fn new(json: String, schema: ConfigSchema) -> Self {
        Self {
            baseline: json.clone(),
            draft: json,
            schema: schema
                .fields
                .into_iter()
                .map(|field| (field.key.clone(), field))
                .collect(),
        }
    }

    /// A new read of the profile (Reload): the schema is taken; the draft starts again from the
    /// document unless it holds unsaved edits, which stay (Save checks them against the gateway).
    pub fn reread(&mut self, json: String, schema: ConfigSchema) {
        self.schema = schema
            .fields
            .into_iter()
            .map(|field| (field.key.clone(), field))
            .collect();
        if !self.has_unsaved_changes() {
            self.baseline = json.clone();
            self.draft = json;
        }
    }

    pub fn baseline(&self) -> &str {
        &self.baseline
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// Whether Save would send anything.
    pub fn has_unsaved_changes(&self) -> bool {
        config_diff_json(self.baseline.clone(), self.draft.clone()).is_ok_and(|patch| patch != "{}")
    }

    pub fn discard(&mut self) {
        self.draft = self.baseline.clone();
    }

    /// The draft's value at `key`, as JSON.
    pub fn value_json(&self, key: &str) -> Option<String> {
        config_get_nested_json(self.draft.clone(), key.to_owned())
    }

    /// The rows `section` shows: the table's keys this gateway's schema has, a provider's own
    /// setting only with its provider, narrowed to those whose name, key or description holds
    /// `query`.
    pub fn fields(&self, section: ConfigSectionId, query: &str) -> Vec<FieldRow> {
        let query = query.trim().to_lowercase();
        let slug = self::section(section)
            .map(|s| s.slug.clone())
            .unwrap_or_default();
        config_section_visible_keys(slug, self.draft.clone())
            .into_iter()
            .filter_map(|key| self.schema.get(&key))
            .map(|schema| self.row(schema))
            .filter(|row| {
                query.is_empty()
                    || row.label.to_lowercase().contains(&query)
                    || row.key.to_lowercase().contains(&query)
                    || row
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            })
            .collect()
    }

    /// Every row `section` can show on this gateway, shown now or not (the fields a page keeps
    /// ready while a provider's settings come and go).
    pub fn rows(&self, section: ConfigSectionId) -> Vec<FieldRow> {
        self::section(section)
            .into_iter()
            .flat_map(|section| &section.fields)
            .filter_map(|field| self.schema.get(&field.key))
            .map(|schema| self.row(schema))
            .collect()
    }

    /// The row of `key`, if this gateway has it.
    pub fn row_of(&self, key: &str) -> Option<FieldRow> {
        self.schema.get(key).map(|schema| self.row(schema))
    }

    fn row(&self, schema: &ConfigFieldSchema) -> FieldRow {
        let key = schema.key.clone();
        let raw = self.value_json(&key);
        let current = decoded_string(raw.as_deref());
        let options = config_field_options(
            key.clone(),
            schema.options.clone(),
            current.clone(),
            self.draft.clone(),
        );
        let kind = config_field_kind(schema.clone(), options.is_some());
        let on = if key == "display.show_reasoning" {
            config_effective_show_reasoning(self.draft.clone())
        } else {
            raw.as_deref().map(str::trim) == Some("true")
        };
        let text = match kind {
            ConfigFieldKind::Integer { .. } | ConfigFieldKind::Decimal { .. } => raw
                .as_deref()
                .map(str::trim)
                .filter(|json| *json != "null")
                .unwrap_or_default()
                .to_owned(),
            ConfigFieldKind::TextList => config_list_text(raw),
            _ => current.unwrap_or_default(),
        };
        FieldRow {
            label: field_label(&key),
            description: schema.description.clone().filter(|d| !d.is_empty()),
            free_input: schema.searchable
                || config_field(key.clone()).is_some_and(|field| field.free_input),
            options: options.unwrap_or_default(),
            kind,
            on,
            text,
            key,
        }
    }

    /// Sets `key` to `value_json` in the draft. Emptying the enabled toolsets asks first and leaves
    /// the draft as it was.
    pub fn set_json(&mut self, key: &str, value_json: String) -> Edit {
        match config_set_nested_json(self.draft.clone(), key.to_owned(), value_json) {
            Ok(next) if config_clears_enabled_toolsets(self.draft.clone(), next.clone()) => {
                Edit::Confirm(Confirmation::WipeToolsets { next })
            }
            Ok(next) => {
                self.draft = next;
                Edit::Applied
            }
            Err(error) => Edit::Invalid(error.to_string()),
        }
    }

    pub fn set_toggle(&mut self, key: &str, on: bool) -> Edit {
        self.set_json(key, on.to_string())
    }

    /// Text and choices: the words as typed.
    pub fn set_text(&mut self, key: &str, text: &str) -> Edit {
        self.set_json(key, Value::String(text.to_owned()).to_string())
    }

    /// A typed number, checked against the field's kind and limits; not taken when it does not fit.
    pub fn set_number(&mut self, key: &str, kind: &ConfigFieldKind, text: &str) -> Edit {
        match config_number_input(kind.clone(), text.to_owned()) {
            ConfigNumberInput::Value { json } => self.set_json(key, json),
            problem => Edit::Invalid(number_problem(kind, &problem).unwrap_or_default()),
        }
    }

    /// Comma-separated items.
    pub fn set_list(&mut self, key: &str, text: &str) -> Edit {
        self.set_json(key, config_list_value_json(text.to_owned()))
    }

    /// The fallback models: complete rows only.
    pub fn set_fallback_models(&mut self, key: &str, rows: Vec<ConfigFallbackModel>) -> Edit {
        self.set_json(key, hermes_core::config_fallback_models_json(rows))
    }

    /// The draft a confirmed toolset wipe leaves.
    pub fn apply_confirmed(&mut self, next: String) {
        self.draft = next;
    }

    /// Checks an imported file (`config-settings.tsx:376-396`) and asks before it is written.
    pub fn import(&self, raw: String) -> Result<Confirmation, String> {
        let json = config_validate_import_json(raw)
            .map_err(|error| format!("Could not import configuration: {error}"))?;
        let clears_toolsets = config_clears_enabled_toolsets(self.draft.clone(), json.clone());
        Ok(Confirmation::Import {
            json,
            clears_toolsets,
        })
    }
}

/// A picked file's text: at most `MAX_IMPORT_BYTES`, UTF-8.
pub fn read_import_file(path: &Path) -> Result<String, String> {
    let fail = |message: &str| format!("Could not import configuration: {message}");
    let file = std::fs::File::open(path).map_err(|error| fail(&error.to_string()))?;
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| fail(&error.to_string()))?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(fail("The file is larger than a configuration can be."));
    }
    String::from_utf8(bytes).map_err(|_| fail("The file is not text."))
}

/// Writes an export only its owner can read: it holds the profile's settings as plain text.
pub fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| format!("Could not export configuration: {error}"))
}

/// The export's file name for `profile`.
pub fn export_file_name(profile: &str) -> String {
    let safe: String = profile
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("hermes-config-{safe}.json")
}

// MARK: - The gateway

/// What the page reads: the profile's settings (defaults included) and the gateway's schema.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigRead {
    pub json: String,
    pub schema: ConfigSchema,
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Reads `profile`'s configuration and the schema (`config-settings.tsx:130-182`).
pub async fn read(
    client: &HermesClient,
    gateway: String,
    profile: String,
) -> Result<ConfigRead, String> {
    let profile = Some(profile);
    let (document, schema) = tokio::join!(
        client.config_read(gateway.clone(), profile.clone(), true),
        client.config_schema(gateway, profile)
    );
    let json = config_validate_import_json(document.map_err(message)?.json).map_err(message)?;
    Ok(ConfigRead {
        json,
        schema: schema.map_err(message)?,
    })
}

/// Saves the draft as a sparse diff against `base`. An emptied toolset list needs
/// `clear_confirmed`; a field the gateway changed since `base` was read, and the draft changes
/// too, is refused.
pub async fn save(
    client: &HermesClient,
    gateway: String,
    profile: String,
    base: String,
    draft: String,
    clear_confirmed: bool,
) -> Result<(), String> {
    let fail = |error: String| format!("Could not save configuration: {error}");
    let draft = config_validate_import_json(draft)
        .map_err(message)
        .map_err(fail)?;
    if !clear_confirmed && config_clears_enabled_toolsets(base.clone(), draft.clone()) {
        return Err("Confirm the change to the enabled toolsets before saving.".into());
    }
    let patch = config_diff_json(base.clone(), draft.clone())
        .map_err(message)
        .map_err(fail)?;
    if patch == "{}" {
        return Ok(());
    }
    let profile = Some(profile);
    let latest = client
        .config_read(gateway.clone(), profile.clone(), true)
        .await
        .map_err(message)
        .map_err(fail)?;
    let parse = |text: &str| serde_json::from_str::<Value>(text).map_err(message);
    if let Some(field) = conflicting_field(
        &parse(&base)?,
        &parse(&latest.json)?,
        &parse(&draft)?,
        &parse(&patch)?,
    ) {
        return Err(format!(
            "{field} changed on the gateway. Reload before editing that field."
        ));
    }
    client
        .config_write(gateway, profile, patch, false)
        .await
        .map_err(message)
        .map_err(fail)
}

/// Writes Hermes' defaults over `profile`'s settings.
pub async fn reset(client: &HermesClient, gateway: String, profile: String) -> Result<(), String> {
    let fail = |error: hermes_core::HermesError| format!("Could not reset configuration: {error}");
    let defaults = client
        .config_defaults(gateway.clone())
        .await
        .map_err(fail)?;
    client
        .config_write(gateway, Some(profile), defaults, false)
        .await
        .map_err(fail)
}

/// Writes a checked file over `profile`'s settings.
pub async fn import(
    client: &HermesClient,
    gateway: String,
    profile: String,
    json: String,
) -> Result<(), String> {
    client
        .config_write(gateway, Some(profile), json, false)
        .await
        .map_err(|error| format!("Could not import configuration: {error}"))
}

/// `profile`'s own settings (not its defaults), checked, for a file (`settings/index.tsx:211-225`).
pub async fn export(
    client: &HermesClient,
    gateway: String,
    profile: String,
) -> Result<String, String> {
    let fail = |error: hermes_core::HermesError| format!("Could not export configuration: {error}");
    let document = client
        .config_read(gateway, Some(profile), false)
        .await
        .map_err(fail)?;
    config_validate_import_json(document.json).map_err(fail)
}

/// The first field the patch changes that the gateway changed too since `base`, to something else.
pub fn conflicting_field(
    base: &Value,
    latest: &Value,
    desired: &Value,
    patch: &Value,
) -> Option<String> {
    let fields = patch.as_object()?;
    fields.iter().find_map(|(field, value)| {
        let before = &base[field];
        let now = &latest[field];
        let after = &desired[field];
        if before == now || now == after {
            return None;
        }
        if value.is_object() && before.is_object() && now.is_object() && after.is_object() {
            return conflicting_field(before, now, after, value)
                .map(|tail| format!("{field}.{tail}"));
        }
        Some(field.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_ignores_unrelated_server_changes_and_flags_overlaps() {
        let base = json!({"display": {"name": "Old", "color": "blue"}});
        let desired = json!({"display": {"name": "New", "color": "blue"}});
        let patch = json!({"display": {"name": "New"}});
        let unrelated = json!({"display": {"name": "Old", "color": "green"}});
        let overlap = json!({"display": {"name": "Other", "color": "green"}});
        assert_eq!(conflicting_field(&base, &unrelated, &desired, &patch), None);
        assert_eq!(
            conflicting_field(&base, &overlap, &desired, &patch).as_deref(),
            Some("display.name")
        );
    }
}
