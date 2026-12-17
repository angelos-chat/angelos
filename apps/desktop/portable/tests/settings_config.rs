//! Settings ▸ Configuration against the core's fake gateway (`tools/fake-gateway`): the sections'
//! fields from the core's table, edits checked before they reach the draft, the sparse save and
//! its conflict check, the toolset wipe's question, and reset, import and export, each on the
//! selected profile only.

use fake_gateway::support::{self, FakeOptions};
use hermes_core::{
    ConfigFallbackModel, ConfigFieldKind, ConfigSectionId, config_field, config_get_nested_json,
};
use hermes_desktop_portable::settings_config::{
    self, ConfigEditor, Confirmation, Edit, export_file_name, field_label, option_label,
    read_import_file,
};
use serde_json::{Value, json};

fn value(json: &str, key: &str) -> Value {
    config_get_nested_json(json.to_owned(), key.to_owned())
        .map(|raw| serde_json::from_str(&raw).unwrap())
        .unwrap_or(Value::Null)
}

async fn editor(client: &hermes_core::HermesClient, profile: &str) -> ConfigEditor {
    let read = settings_config::read(client, "g1".into(), profile.into())
        .await
        .expect("read");
    ConfigEditor::new(read.json, read.schema)
}

/// The profile's own settings, without the defaults: what a save wrote.
async fn stored(client: &hermes_core::HermesClient, profile: &str) -> Value {
    let doc = client
        .config_read("g1".into(), Some(profile.into()), false)
        .await
        .unwrap();
    serde_json::from_str(&doc.json).unwrap()
}

#[tokio::test]
async fn a_section_shows_the_tables_fields_this_gateway_has_and_saves_a_sparse_diff() {
    let (fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "work").await;

    // The table's Safety keys this gateway's schema has, in the table's order.
    let rows = editor.fields(ConfigSectionId::Safety, "");
    let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "approvals.mode",
            "approvals.timeout",
            "command_allowlist",
            "security.redact_secrets"
        ]
    );
    assert_eq!(rows[0].kind, ConfigFieldKind::Choice);
    assert_eq!(rows[0].options, ["manual", "smart", "off"]);
    assert_eq!(
        (rows[0].label.as_str(), rows[0].text.as_str()),
        ("Approval mode", "smart")
    );
    assert_eq!(
        rows[1].kind,
        ConfigFieldKind::Integer {
            min: None,
            max: None
        }
    );
    assert_eq!(rows[1].text, "120");
    assert_eq!(rows[2].kind, ConfigFieldKind::TextList);
    assert_eq!(
        (rows[3].kind.clone(), rows[3].on),
        (ConfigFieldKind::Toggle, true)
    );
    // Nothing the table leaves out shows, whatever the schema holds.
    for section in settings_config::sections() {
        assert!(
            editor
                .fields(section, "")
                .iter()
                .all(|row| config_field(row.key.clone()).is_some())
        );
    }
    assert_eq!(
        editor.fields(ConfigSectionId::Safety, "redact").len(),
        1,
        "the filter reads names"
    );

    assert!(!editor.has_unsaved_changes());
    assert_eq!(editor.set_text("approvals.mode", "manual"), Edit::Applied);
    assert_eq!(
        editor.set_number("approvals.timeout", &rows[1].kind, " 45 "),
        Edit::Applied
    );
    assert_eq!(
        editor.set_list("command_allowlist", "git status, ls ,"),
        Edit::Applied
    );
    assert_eq!(
        editor.set_toggle("security.redact_secrets", false),
        Edit::Applied
    );
    assert!(editor.has_unsaved_changes());

    settings_config::save(
        &client,
        "g1".into(),
        "work".into(),
        editor.baseline().into(),
        editor.draft().into(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        stored(&client, "work").await,
        json!({
            "approvals": {"mode": "manual", "timeout": 45},
            "command_allowlist": ["git status", "ls"],
            "security": {"redact_secrets": false}
        }),
        "only what changed is written"
    );
    assert_eq!(
        stored(&client, "default").await,
        json!({}),
        "the other profile is untouched"
    );

    let reread = self::editor(&client, "work").await;
    assert!(!reread.has_unsaved_changes());
    assert_eq!(value(reread.draft(), "approvals.timeout"), json!(45));
    fake.assert_contract();
}

#[tokio::test]
async fn numbers_are_checked_before_they_reach_the_draft() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    let timeout = config_field("approvals.timeout".into()).unwrap().kind;
    let before = editor.draft().to_owned();

    assert_eq!(
        editor.set_number("approvals.timeout", &timeout, "2.5"),
        Edit::Invalid("Enter a whole number.".into())
    );
    assert_eq!(
        editor.set_number("approvals.timeout", &timeout, "soon"),
        Edit::Invalid("Enter a number.".into())
    );
    let speed = config_field("tts.xai.speed".into()).unwrap().kind;
    assert_eq!(
        editor.set_number("tts.xai.speed", &speed, "1.6"),
        Edit::Invalid("Enter a number from 0.7 to 1.5.".into())
    );
    let context = config_field("model_context_length".into()).unwrap().kind;
    assert_eq!(
        editor.set_number("model_context_length", &context, "-1"),
        Edit::Invalid("Enter 0 or more.".into())
    );
    assert_eq!(editor.draft(), before, "nothing refused reaches the draft");

    // An empty number is 0, as on the phones.
    assert_eq!(
        editor.set_number("approvals.timeout", &timeout, ""),
        Edit::Applied
    );
    assert_eq!(value(editor.draft(), "approvals.timeout"), json!(0));
    assert_eq!(
        editor.set_number("tts.xai.speed", &speed, "1.25"),
        Edit::Applied
    );
    assert_eq!(value(editor.draft(), "tts.xai.speed"), json!(1.25));
    editor.discard();
    assert_eq!(editor.draft(), before);
}

#[tokio::test]
async fn emptying_the_toolsets_asks_first_and_saves_once_confirmed() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    let before = editor.draft().to_owned();

    let Edit::Confirm(confirmation) = editor.set_list("toolsets", " ") else {
        panic!("a wipe asks first")
    };
    assert_eq!(confirmation.title(), "Clear all enabled toolsets?");
    assert_eq!(confirmation.confirm_label(), "Clear Toolsets");
    assert_eq!(editor.draft(), before, "the draft waits for the answer");
    let Confirmation::WipeToolsets { next } = confirmation else {
        panic!()
    };

    // A save that skips the question is refused.
    let unasked = settings_config::save(
        &client,
        "g1".into(),
        "default".into(),
        editor.baseline().into(),
        next.clone(),
        false,
    )
    .await;
    assert_eq!(
        unasked,
        Err("Confirm the change to the enabled toolsets before saving.".into())
    );
    assert_eq!(stored(&client, "default").await, json!({}));

    editor.apply_confirmed(next);
    settings_config::save(
        &client,
        "g1".into(),
        "default".into(),
        editor.baseline().into(),
        editor.draft().into(),
        true,
    )
    .await
    .unwrap();
    assert_eq!(stored(&client, "default").await, json!({"toolsets": []}));
    // Narrowing the list is no wipe.
    let mut editor = self::editor(&client, "default").await;
    assert_eq!(editor.set_list("toolsets", "web"), Edit::Applied);
}

#[tokio::test]
async fn a_providers_own_settings_show_with_it_and_choices_follow_the_draft() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    let voice = |editor: &ConfigEditor| -> Vec<String> {
        editor
            .fields(ConfigSectionId::Voice, "")
            .into_iter()
            .map(|row| row.key)
            .collect()
    };
    assert_eq!(
        voice(&editor),
        ["tts.provider", "stt.enabled", "stt.provider"],
        "Edge has no fields here"
    );

    assert_eq!(editor.set_text("tts.provider", "openai"), Edit::Applied);
    assert_eq!(
        voice(&editor),
        [
            "tts.provider",
            "stt.enabled",
            "stt.provider",
            "tts.openai.model",
            "tts.openai.voice"
        ]
    );
    let rows = editor.fields(ConfigSectionId::Voice, "openai");
    let voice_row = rows
        .iter()
        .find(|row| row.key == "tts.openai.voice")
        .unwrap();
    assert_eq!(voice_row.kind, ConfigFieldKind::Choice);
    assert!(voice_row.free_input, "a voice the list lacks can be typed");
    assert_eq!(voice_row.options.len(), 13);
    // The model is text: the schema lists no models and the table none.
    assert_eq!(
        rows.iter()
            .find(|row| row.key == "tts.openai.model")
            .unwrap()
            .kind,
        ConfigFieldKind::Text
    );

    assert_eq!(editor.set_text("tts.openai.model", "tts-1"), Edit::Applied);
    let narrowed = editor.fields(ConfigSectionId::Voice, "tts.openai.voice");
    assert_eq!(narrowed[0].options.len(), 9, "tts-1 takes nine voices");
    assert_eq!(
        editor.set_text("tts.openai.voice", "my-voice"),
        Edit::Applied
    );
    let typed = editor.fields(ConfigSectionId::Voice, "tts.openai.voice");
    assert_eq!(
        typed[0].options.last().map(String::as_str),
        Some("my-voice"),
        "the current value joins the list"
    );

    // The timezone is searchable, so it takes typed text too; personalities come from the profile.
    let chat = editor.fields(ConfigSectionId::Chat, "");
    let zone = chat.iter().find(|row| row.key == "timezone").unwrap();
    assert!(zone.free_input && zone.kind == ConfigFieldKind::Choice);
    let personality = chat
        .iter()
        .find(|row| row.key == "display.personality")
        .unwrap();
    assert_eq!(
        personality
            .options
            .first()
            .map(|o| option_label("display.personality", o)),
        Some("None".into())
    );
    assert!(
        chat.iter()
            .find(|row| row.key == "display.show_reasoning")
            .unwrap()
            .on
    );

    // Speech to text off hides its providers' settings, on shows the chosen one's.
    assert_eq!(editor.set_toggle("stt.enabled", false), Edit::Applied);
    assert!(
        editor
            .fields(ConfigSectionId::Voice, "")
            .iter()
            .all(|row| !row.key.starts_with("stt.local."))
    );
}

#[tokio::test]
async fn the_fallback_models_keep_half_filled_rows_out_of_the_config() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    let row = |provider: &str, model: &str| ConfigFallbackModel {
        provider: provider.into(),
        model: model.into(),
        extra_json: "{}".into(),
    };
    let fields = editor.fields(ConfigSectionId::ModelAndAgents, "");
    assert_eq!(
        fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
        ["fallback_providers", "delegation.reasoning_effort"]
    );
    assert_eq!(fields[0].kind, ConfigFieldKind::FallbackModels);
    assert_eq!(fields[0].label, "Fallback models");

    let rows = vec![
        row("openrouter", "anthropic/claude-sonnet-4.6"),
        row("openai", ""),
    ];
    assert_eq!(
        editor.set_fallback_models("fallback_providers", rows),
        Edit::Applied
    );
    assert_eq!(
        value(editor.draft(), "fallback_providers"),
        json!([{"provider": "openrouter", "model": "anthropic/claude-sonnet-4.6"}])
    );
    settings_config::save(
        &client,
        "g1".into(),
        "default".into(),
        editor.baseline().into(),
        editor.draft().into(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        stored(&client, "default").await["fallback_providers"],
        json!([{"provider": "openrouter", "model": "anthropic/claude-sonnet-4.6"}])
    );
}

#[tokio::test]
async fn a_reload_keeps_unsaved_edits_and_takes_the_rest() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    client
        .config_write(
            "g1".into(),
            Some("default".into()),
            json!({"approvals": {"timeout": 9}}).to_string(),
            false,
        )
        .await
        .unwrap();

    // Nothing unsaved: the reload shows the gateway's values.
    let read = settings_config::read(&client, "g1".into(), "default".into())
        .await
        .unwrap();
    editor.reread(read.json, read.schema);
    assert_eq!(value(editor.draft(), "approvals.timeout"), json!(9));
    assert!(!editor.has_unsaved_changes());

    // Unsaved edits stay through a reload, against the baseline they were made on.
    assert_eq!(editor.set_text("approvals.mode", "manual"), Edit::Applied);
    let read = settings_config::read(&client, "g1".into(), "default".into())
        .await
        .unwrap();
    editor.reread(read.json, read.schema);
    assert_eq!(value(editor.draft(), "approvals.mode"), json!("manual"));
    assert!(editor.has_unsaved_changes());
}

#[tokio::test]
async fn a_field_the_gateway_changed_since_the_read_is_not_overwritten() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    client
        .config_write(
            "g1".into(),
            Some("default".into()),
            json!({"approvals": {"mode": "off"}}).to_string(),
            false,
        )
        .await
        .unwrap();

    assert_eq!(editor.set_text("approvals.mode", "manual"), Edit::Applied);
    let refused = settings_config::save(
        &client,
        "g1".into(),
        "default".into(),
        editor.baseline().into(),
        editor.draft().into(),
        false,
    )
    .await;
    assert_eq!(
        refused,
        Err("approvals.mode changed on the gateway. Reload before editing that field.".into())
    );
    assert_eq!(
        stored(&client, "default").await,
        json!({"approvals": {"mode": "off"}})
    );

    // Another field the gateway changed does not stop the save.
    let mut editor = self::editor(&client, "default").await;
    client
        .config_write(
            "g1".into(),
            Some("default".into()),
            json!({"approvals": {"timeout": 9}}).to_string(),
            false,
        )
        .await
        .unwrap();
    assert_eq!(editor.set_text("approvals.mode", "manual"), Edit::Applied);
    settings_config::save(
        &client,
        "g1".into(),
        "default".into(),
        editor.baseline().into(),
        editor.draft().into(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        stored(&client, "default").await,
        json!({"approvals": {"mode": "manual", "timeout": 9}})
    );
}

#[tokio::test]
async fn reset_import_and_export_touch_the_selected_profile_only() {
    let (fake, client, _) = support::connected(FakeOptions::default()).await;
    let editor = editor(&client, "work").await;

    let Ok(Confirmation::Import {
        json,
        clears_toolsets: false,
    }) = editor.import(json!({"approvals": {"mode": "off"}, "_internal": 1}).to_string())
    else {
        panic!("an import asks first")
    };
    settings_config::import(&client, "g1".into(), "work".into(), json)
        .await
        .unwrap();
    assert_eq!(
        stored(&client, "work").await,
        json!({"approvals": {"mode": "off"}}),
        "internal keys stay out"
    );
    assert_eq!(stored(&client, "default").await, json!({}));

    let exported = settings_config::export(&client, "g1".into(), "work".into())
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&exported).unwrap(),
        json!({"approvals": {"mode": "off"}})
    );
    assert_eq!(export_file_name("work"), "hermes-config-work.json");
    assert_eq!(
        export_file_name("my profile/2"),
        "hermes-config-my_profile_2.json"
    );

    settings_config::reset(&client, "g1".into(), "work".into())
        .await
        .unwrap();
    let reset = self::editor(&client, "work").await;
    assert_eq!(value(reset.draft(), "approvals.mode"), json!("smart"));
    assert_eq!(stored(&client, "default").await, json!({}));

    // A file that empties the toolsets says so in the question.
    let Ok(wipe) = editor.import(json!({"toolsets": []}).to_string()) else {
        panic!()
    };
    assert!(matches!(
        wipe,
        Confirmation::Import {
            clears_toolsets: true,
            ..
        }
    ));
    assert!(wipe.message().contains("clears every enabled toolset"));
    assert!(
        editor
            .import("[1, 2]".into())
            .unwrap_err()
            .starts_with("Could not import configuration: ")
    );
    fake.assert_contract();
}

#[tokio::test]
async fn a_failed_read_or_write_says_why() {
    let (_old, old_client, _) = support::connected(FakeOptions {
        no_settings_routes: true,
        ..Default::default()
    })
    .await;
    let error = settings_config::read(&old_client, "g1".into(), "default".into())
        .await
        .unwrap_err();
    assert!(error.contains("too old"), "{error}");
    let error = settings_config::export(&old_client, "g1".into(), "default".into())
        .await
        .unwrap_err();
    assert!(
        error.starts_with("Could not export configuration: "),
        "{error}"
    );

    let (fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut editor = editor(&client, "default").await;
    fake.with(|s| {
        s.settings.config_put_conflict = Some("Managed install pins approvals.mode".into())
    });
    assert_eq!(editor.set_text("approvals.mode", "off"), Edit::Applied);
    let error = settings_config::save(
        &client,
        "g1".into(),
        "default".into(),
        editor.baseline().into(),
        editor.draft().into(),
        false,
    )
    .await
    .unwrap_err();
    assert!(
        error.starts_with("Could not save configuration: ") && error.contains("Managed install"),
        "{error}"
    );
    let error = settings_config::reset(&client, "g1".into(), "default".into())
        .await
        .unwrap_err();
    assert!(
        error.starts_with("Could not reset configuration: "),
        "{error}"
    );
    let missing = settings_config::read(&client, "g1".into(), "ghost".into())
        .await
        .unwrap_err();
    assert!(missing.contains("ghost"), "{missing}");
}

#[test]
fn an_import_reads_at_most_a_mebibyte_of_text() {
    let directory =
        std::env::temp_dir().join(format!("hermes-config-import-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let good = directory.join("good.json");
    std::fs::write(&good, br#"{"approvals": {"mode": "off"}}"#).unwrap();
    assert_eq!(
        read_import_file(&good).unwrap(),
        r#"{"approvals": {"mode": "off"}}"#
    );
    let big = directory.join("big.json");
    std::fs::write(
        &big,
        vec![b' '; (settings_config::MAX_IMPORT_BYTES + 1) as usize],
    )
    .unwrap();
    assert_eq!(
        read_import_file(&big),
        Err(
            "Could not import configuration: The file is larger than a configuration can be."
                .into()
        )
    );
    let binary = directory.join("binary.json");
    std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
    assert_eq!(
        read_import_file(&binary),
        Err("Could not import configuration: The file is not text.".into())
    );
    assert!(read_import_file(&directory.join("missing.json")).is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn fields_and_options_are_named_as_on_the_phones() {
    assert_eq!(field_label("approvals.mode"), "Approval mode");
    assert_eq!(
        field_label("tts.xai.optimize_streaming_latency"),
        "Optimize Streaming Latency"
    );
    assert_eq!(field_label("stt.elevenlabs.model_id"), "Model Id");
    assert_eq!(option_label("memory.provider", ""), "Built-in only");
    assert_eq!(option_label("timezone", ""), "System default");
    assert_eq!(option_label("delegation.reasoning_effort", ""), "(none)");
    assert_eq!(option_label("approvals.mode", "smart"), "smart");
    let titles: Vec<&str> = settings_config::sections()
        .map(settings_config::section_title)
        .collect();
    assert_eq!(
        titles,
        [
            "Model & Agents",
            "Chat",
            "Workspace",
            "Safety",
            "Browser",
            "Memory & Context",
            "Voice",
            "Advanced"
        ]
    );
}

#[test]
fn the_questions_are_worded_as_on_ios() {
    let wipe = Confirmation::WipeToolsets { next: "{}".into() };
    assert_eq!(
        wipe.message(),
        "Clearing every enabled toolset disables memory, terminal, web search, delegation, and most \
         tools on this profile."
    );
    assert_eq!(
        (
            Confirmation::ResetToDefaults.title(),
            Confirmation::ResetToDefaults.confirm_label()
        ),
        ("Reset configuration to defaults?", "Reset to Defaults")
    );
    assert_eq!(
        Confirmation::ResetToDefaults.message(),
        "This replaces customized settings on the selected profile with Hermes default values."
    );
    let import = Confirmation::Import {
        json: "{}".into(),
        clears_toolsets: true,
    };
    assert_eq!(
        import.message(),
        "Settings in the file replace the selected profile's settings, and unsaved changes are \
         discarded. The file also clears every enabled toolset, which disables memory, terminal, \
         web search, delegation, and most tools."
    );
    assert_eq!(
        Confirmation::Export.message(),
        "The file holds this profile's own settings as plain text. Keep it somewhere private."
    );
}

#[test]
fn an_export_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let path =
        std::env::temp_dir().join(format!("hermes-config-export-{}.json", std::process::id()));
    settings_config::write_private(&path, r#"{"approvals":{"mode":"off"}}"#).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        r#"{"approvals":{"mode":"off"}}"#
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // A shorter export replaces a longer one whole.
    settings_config::write_private(&path, "{}").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
    std::fs::remove_file(&path).unwrap();
}
