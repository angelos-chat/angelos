mod support;

use hermes_core::HermesError;
use support::{connected, FakeOptions};

#[tokio::test]
async fn i18n_lists_languages_strips_locked_english_keys_and_checks_contract() {
    let (gw, client, _rec) = connected(FakeOptions::default()).await;

    // Local validation rejects empty lang and invalid surface before sending RPC.
    assert!(matches!(
        client.i18n_catalog("g1".into(), None, "  ".into(), None).await.unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));
    assert!(matches!(
        client
            .i18n_catalog("g1".into(), None, "ja".into(), Some("mobile".into()))
            .await
            .unwrap_err(),
        HermesError::InvalidConfig { .. }
    ));

    let langs = client.i18n_languages("g1".into(), Some("default".into())).await.unwrap();
    assert!(langs.languages.iter().any(|l| l.id == "ar" && l.rtl));
    assert!(langs.languages.iter().any(|l| l.id == "zh-hant" && !l.rtl));
    assert!(langs.languages.iter().any(|l| l.id == "pl" && l.source == "plugin:lang-pl"));

    // Non-English backend overlay translates ordinary UI copy while locked security/billing/legal keys are stripped.
    let pl_catalog = client
        .i18n_catalog("g1".into(), Some("default".into()), "pl".into(), Some("desktop".into()))
        .await
        .unwrap();
    assert_eq!(pl_catalog.lang, "pl");
    assert_eq!(pl_catalog.surface, "desktop");
    assert_eq!(pl_catalog.messages.get("common.save").map(String::as_str), Some("Zapisz"));
    assert!(!pl_catalog.messages.contains_key("butterbar.legal.terms"));
    assert!(!pl_catalog.messages.contains_key("billingBlock.titleNous"));
    assert!(!pl_catalog.messages.contains_key("skills.plugins.updateScanBlocked"));
    assert_eq!(
        pl_catalog.blocked_locked_keys,
        vec![
            "billingBlock.titleNous".to_string(),
            "butterbar.legal.terms".to_string(),
            "skills.plugins.updateScanBlocked".to_string(),
        ]
    );

    let ar_catalog = client
        .i18n_catalog("g1".into(), None, "ar".into(), None)
        .await
        .unwrap();
    assert_eq!(ar_catalog.messages.get("common.save").map(String::as_str), Some("حفظ"));
    assert!(!ar_catalog.messages.contains_key("settings.gateway.sshTrustHint"));
    assert_eq!(
        ar_catalog.blocked_locked_keys,
        vec!["settings.gateway.sshTrustHint".to_string()]
    );

    // Every JSON-RPC frame sent matched `gateway-contract.openrpc.json`.
    let violations = gw.state.lock().unwrap().violations.clone();
    assert!(violations.is_empty(), "OpenRPC violations: {violations:?}");

    // Old gateway -32601 maps cleanly to Unavailable ("too old").
    gw.state.lock().unwrap().disabled_rpc_methods.insert("i18n.languages".into());
    assert!(matches!(
        client.i18n_languages("g1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { message } if message.contains("too old")
    ));
}
