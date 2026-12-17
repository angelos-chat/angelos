//! Batch 8 Slice 1: Config schema editor REST connector (`hermes_cli/web_routers/config_env.py`,
//! `apps/desktop/src/api/config.ts`, `apps/desktop/src/app/settings/helpers.ts`).

mod support;

use hermes_core::{
    config_clears_enabled_toolsets, config_diff_json, config_get_nested_json,
    config_redact_for_log, config_set_nested_json, config_validate_import_json, HermesError,
};
use serde_json::{json, Value};
use support::{connected, FakeOptions};

#[tokio::test]
async fn config_reads_defaults_schema_and_writes_sparse_patches_per_profile() {
    let (fake, client, _) = connected(FakeOptions::default()).await;

    let doc = client.config_read("g1".into(), None, true).await.unwrap();
    assert_eq!(doc.profile, "default");
    assert!(doc.include_defaults);
    let parsed: Value = serde_json::from_str(&doc.json).unwrap();
    assert_eq!(parsed["approvals"]["mode"], json!("smart"));

    let raw_doc = client.config_read("g1".into(), Some("work".into()), false).await.unwrap();
    assert_eq!(raw_doc.profile, "work");
    assert_eq!(serde_json::from_str::<Value>(&raw_doc.json).unwrap(), json!({}));

    let schema = client.config_schema("g1".into(), Some("work".into())).await.unwrap();
    assert!(schema.category_order.contains(&"security".to_owned()));
    assert!(schema.fields.iter().any(|f| f.key == "approvals.mode" && f.options == vec!["manual", "smart", "off"]));

    // Compute sparse patch and write ONLY to `work`, leaving `default` untouched.
    let work_full = client.config_read("g1".into(), Some("work".into()), true).await.unwrap();
    let updated_work = config_set_nested_json(work_full.json.clone(), "approvals.mode".into(), json!("manual").to_string()).unwrap();
    let patch = config_diff_json(work_full.json, updated_work).unwrap();
    let patch_val: Value = serde_json::from_str(&patch).unwrap();
    assert_eq!(patch_val, json!({"approvals": {"mode": "manual"}}));

    client.config_write("g1".into(), Some("work".into()), patch, false).await.unwrap();
    assert_eq!(
        config_get_nested_json(client.config_read("g1".into(), Some("work".into()), true).await.unwrap().json, "approvals.mode".into()).as_deref(),
        Some("\"manual\"")
    );
    assert_eq!(
        config_get_nested_json(client.config_read("g1".into(), None, true).await.unwrap().json, "approvals.mode".into()).as_deref(),
        Some("\"smart\""),
        "default profile stays untouched when writing work"
    );

    // Unknown profile -> gateway 404.
    let err = client.config_read("g1".into(), Some("ghost".into()), true).await.unwrap_err();
    assert!(matches!(err, HermesError::Rpc { code: 404, .. }), "{err:?}");

    // Preserve language flag flows into PUT /api/config?preserve_language=true.
    client
        .config_write("g1".into(), None, json!({"display": {"language": "en"}}).to_string(), true)
        .await
        .unwrap();
    assert_eq!(fake.with(|s| s.settings.last_preserve_language), Some(true));

    fake.assert_contract();
}

#[tokio::test]
async fn config_reset_to_defaults_conflict_and_old_gateway_errors() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    client
        .config_write("g1".into(), None, json!({"approvals": {"mode": "off"}}).to_string(), false)
        .await
        .unwrap();
    let defaults = client.config_defaults("g1".into()).await.unwrap();
    client.config_write("g1".into(), None, defaults, false).await.unwrap();
    assert_eq!(
        config_get_nested_json(client.config_read("g1".into(), None, true).await.unwrap().json, "approvals.mode".into()).as_deref(),
        Some("\"smart\"")
    );

    // Managed install / locked omission 409 conflict is surfaced cleanly.
    fake.with(|s| s.settings.config_put_conflict = Some("Managed install pins security.redact_secrets".into()));
    let conflict = client
        .config_write("g1".into(), None, json!({"security": {"redact_secrets": false}}).to_string(), false)
        .await
        .unwrap_err();
    assert!(matches!(conflict, HermesError::Rpc { code: 409, ref message } if message.contains("Managed install")), "{conflict:?}");

    // Empty patch short-circuits without hitting the network.
    client.config_write("g1".into(), None, "{}".into(), false).await.unwrap();

    // Clears-toolsets helper + import validation.
    let current = client.config_read("g1".into(), None, true).await.unwrap().json;
    let wiped = config_set_nested_json(current.clone(), "toolsets".into(), "[]".into()).unwrap();
    assert!(config_clears_enabled_toolsets(current, wiped));
    assert!(config_validate_import_json("[]".into()).is_err());

    // Older gateway without settings endpoints -> clear "too old" message.
    let (old_fake, old_client, _) = connected(FakeOptions { no_settings_routes: true, ..Default::default() }).await;
    let old_err = old_client.config_schema("g1".into(), None).await.unwrap_err();
    assert!(matches!(old_err, HermesError::Unavailable { ref message } if message.contains("too old")), "{old_err:?}");
    let old_read = old_client.config_read("g1".into(), None, true).await.unwrap_err();
    assert!(matches!(old_read, HermesError::Unavailable { ref message } if message.contains("too old")), "{old_read:?}");

    // Ensure redacted config log contains no raw values.
    let log_line = config_redact_for_log(json!({"api_key": "sk-secret-xyz", "approvals": {"mode": "off"}}).to_string());
    assert!(!log_line.contains("sk-secret-xyz") && !log_line.contains("off"), "{log_line}");

    fake.assert_contract();
    old_fake.assert_contract();
}
