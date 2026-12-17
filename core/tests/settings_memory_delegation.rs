//! Batch 8 Slice 5: Memory, Curator & Delegation Routing connector tests
//! (`hermes_cli/web_routers/{ops.py,status.py,memory_providers.py,delegation.py}`,
//! `hermes_cli/memory_oauth.py`, `tui_gateway/methods_delegation.py`).

mod support;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use hermes_core::{
    is_external_memory_provider, validate_delegation_model_route, validate_memory_reset_target,
    DelegationModelRoute, DelegationProfileRoute, HermesError, MemoryProviderConfigValue,
};
use serde_json::{json, Value};
use support::{connected, FakeOptions};
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn contents(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(Arc::clone(&self.0))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn memory_config_oauth_curator_and_reset_keep_secrets_out_of_logs() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (fake, client, _) = connected(FakeOptions::default()).await;
    let gw = "g1".to_owned();

    assert!(!is_external_memory_provider(Some("built-in".into())));
    assert!(is_external_memory_provider(Some("honcho".into())));
    assert!(validate_memory_reset_target("bogus".into()).is_err());

    let initial = client
        .memory_status(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert_eq!(initial.active, "");
    assert_eq!(initial.memory_bytes, 1240);
    assert_eq!(initial.user_bytes, 512);
    assert_eq!(initial.providers[0].status, "needs_config");

    // Honcho isn't configured yet, so selecting it fails cleanly with 400.
    assert!(matches!(
        client
            .memory_set_provider(gw.clone(), Some("default".into()), "honcho".into())
            .await,
        Err(HermesError::Rpc { code: 400, .. })
    ));

    // OAuth status is `None` for non-OAuth provider (`mem0` 404) and `Some` for `honcho`.
    assert!(client
        .memory_provider_oauth_status(gw.clone(), "mem0".into(), Some("default".into()))
        .await
        .unwrap()
        .is_none());

    let cfg = client
        .memory_provider_config(gw.clone(), "honcho".into(), Some("default".into()))
        .await
        .unwrap();
    assert_eq!(cfg.docs_url, "https://docs.honcho.dev/hermes");
    assert_eq!(cfg.fields[0].kind, "secret");
    assert_eq!(cfg.fields[0].value, "");
    assert!(!cfg.fields[0].is_set);

    // Reject redacted preview locally before hitting gateway.
    let redacted_err = client
        .memory_provider_config_save(
            gw.clone(),
            "honcho".into(),
            Some("default".into()),
            vec![MemoryProviderConfigValue {
                key: "api_key".into(),
                value: "«redacted:4»".into(),
            }],
        )
        .await;
    assert!(matches!(redacted_err, Err(HermesError::InvalidConfig { .. })));

    let secret_token = "hnc_super_secret_token_9876";
    client
        .memory_provider_config_save(
            gw.clone(),
            "honcho".into(),
            Some("default".into()),
            vec![
                MemoryProviderConfigValue {
                    key: "api_key".into(),
                    value: secret_token.into(),
                },
                MemoryProviderConfigValue {
                    key: "workspace_id".into(),
                    value: "team-alpha".into(),
                },
            ],
        )
        .await
        .unwrap();

    // Config reload confirms write-only secret stays blank while `is_set` flips true.
    let reloaded = client
        .memory_provider_config(gw.clone(), "honcho".into(), Some("default".into()))
        .await
        .unwrap();
    assert!(reloaded.fields[0].is_set);
    assert_eq!(reloaded.fields[0].value, "");
    assert_eq!(reloaded.fields[1].value, "team-alpha");

    // The gateway made Honcho active as a side effect of the save; the app labels Save for it.
    let after_save = client
        .memory_status(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert_eq!(after_save.active, "honcho");

    // Now Honcho is ready and can be activated, then switched back to built-in alias.
    let active = client
        .memory_set_provider(gw.clone(), Some("default".into()), "honcho".into())
        .await
        .unwrap();
    assert_eq!(active, "honcho");
    let builtin = client
        .memory_set_provider(gw.clone(), Some("default".into()), "built-in".into())
        .await
        .unwrap();
    assert_eq!(builtin, "");

    // Start Honcho OAuth flow and poll twice until connected.
    let started = client
        .memory_provider_oauth_start(gw.clone(), "honcho".into(), Some("default".into()))
        .await
        .unwrap();
    assert_eq!(started.state, "pending");
    let _p1 = client
        .memory_provider_oauth_status(gw.clone(), "honcho".into(), Some("default".into()))
        .await
        .unwrap()
        .unwrap();
    let p2 = client
        .memory_provider_oauth_status(gw.clone(), "honcho".into(), Some("default".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p2.state, "connected");
    assert_eq!(p2.auth.as_deref(), Some("oauth"));

    // Reset only MEMORY.md; USER.md stays intact.
    let reset = client
        .memory_reset(gw.clone(), Some("default".into()), "memory".into())
        .await
        .unwrap();
    assert_eq!(reset.deleted, vec!["MEMORY.md".to_owned()]);
    let after_reset = client
        .memory_status(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert_eq!(after_reset.memory_bytes, 0);
    assert_eq!(after_reset.user_bytes, 512);

    // Curator status, pause toggle, and trigger run.
    let cur0 = client
        .curator_status(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert!(!cur0.paused);
    assert_eq!(cur0.interval_hours, Some(12.0));
    assert!(cur0.last_run_at.is_none());

    assert!(client
        .curator_set_paused(gw.clone(), Some("default".into()), true)
        .await
        .unwrap());
    let run = client
        .curator_run(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert!(run.ok);
    let cur1 = client
        .curator_status(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert!(cur1.paused);
    assert!(cur1.last_run_at.is_some());

    // Owner Decision 3: raw secret never entered logs or stored fake errors.
    let logs = buffer.contents();
    assert!(!logs.contains(secret_token), "secret leaked into tracing logs: {logs}");
    assert!(!logs.contains("«redacted:"), "redacted preview logged unexpectedly");
    drop(fake);
}

#[tokio::test(flavor = "current_thread")]
async fn delegation_routes_profiles_rpc_pause_and_secret_silence() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (fake, client, _) = connected(FakeOptions::default()).await;
    {
        let mut s = fake.state.lock().unwrap();
        s.settings
            .delegation_profiles
            .entry("work".into())
            .or_default()
            .active_subagents
            .push(json!({
                "subagent_id": "sub-1",
                "parent_id": Value::Null,
                "depth": 1,
                "goal": "Analyze test logs",
                "status": "running",
                "model": "claude-sonnet-4",
                "tool_count": 3,
                "last_tool": "read_file"
            }));
    }
    let gw = "g1".to_owned();

    let route_secret = "sk-del-top-secret-4321";
    let save_outcome = client
        .delegation_save_model_map(
            gw.clone(),
            Some("work".into()),
            vec![DelegationModelRoute {
                name: "fast".into(),
                original_name: None,
                description: "Quick helper route".into(),
                provider: "openai".into(),
                model: "gpt-5-mini".into(),
                base_url: None,
                api_mode: None,
                reasoning_effort: Some("low".into()),
                service_tier: Some("fast".into()),
                daybreak: Some(true),
                api_key_preview: None,
                new_api_key: Some(route_secret.into()),
                preserved_extra_json: Some(r#"{"request_overrides":{"temperature":0.1}}"#.into()),
            }],
            Some("fast".into()),
        )
        .await
        .unwrap();
    assert_eq!(save_outcome.default_route.as_deref(), Some("fast"));
    assert_eq!(
        save_outcome.options[0].api_key_preview.as_deref(),
        Some("«redacted:4321»")
    );
    assert!(save_outcome.options[0].new_api_key.is_none());

    // Rename keeps stored secret & request_overrides without resending plaintext secret.
    let mut renamed = save_outcome.options[0].clone();
    renamed.original_name = Some("fast".into());
    renamed.name = "speedy".into();
    let renamed_outcome = client
        .delegation_save_model_map(
            gw.clone(),
            Some("work".into()),
            vec![renamed],
            Some("speedy".into()),
        )
        .await
        .unwrap();
    assert_eq!(
        renamed_outcome.options[0].api_key_preview.as_deref(),
        Some("«redacted:4321»")
    );
    assert!(renamed_outcome.options[0]
        .preserved_extra_json
        .as_deref()
        .unwrap_or("")
        .contains("temperature"));
    {
        let s = fake.state.lock().unwrap();
        let stored_key = s.settings.delegation_profiles["work"].model_options[0]["api_key"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(stored_key, route_secret);
    }

    // Backend switch + profile routes (unknown profile refused cleanly).
    assert_eq!(
        client
            .delegation_set_backend(gw.clone(), Some("work".into()), "profile_routes".into())
            .await
            .unwrap(),
        "profile_routes"
    );
    assert!(client
        .delegation_save_profile_routes(
            gw.clone(),
            Some("work".into()),
            vec![DelegationProfileRoute {
                name: "default".into(),
                description: "Main general agent".into(),
            }],
            Some("default".into()),
        )
        .await
        .is_ok());
    assert!(matches!(
        client
            .delegation_save_profile_routes(
                gw.clone(),
                Some("work".into()),
                vec![DelegationProfileRoute {
                    name: "missing_prof".into(),
                    description: "Nope".into(),
                }],
                None,
            )
            .await,
        Err(HermesError::Rpc { code: 400, .. })
    ));

    // RPC `delegation.status` & `delegation.pause` scoped per profile.
    let status_work = client
        .delegation_status(gw.clone(), Some("work".into()))
        .await
        .unwrap();
    assert!(!status_work.paused);
    assert_eq!(status_work.max_spawn_depth, 2);
    assert_eq!(status_work.active.len(), 1);
    assert_eq!(status_work.active[0].subagent_id, "sub-1");

    assert!(client
        .delegation_set_paused(gw.clone(), Some("work".into()), true)
        .await
        .unwrap());
    let status_default = client
        .delegation_status(gw.clone(), Some("default".into()))
        .await
        .unwrap();
    assert!(!status_default.paused);
    assert!(
        client
            .delegation_status(gw.clone(), Some("work".into()))
            .await
            .unwrap()
            .paused
    );

    let check = validate_delegation_model_route(
        "a".into(),
        "desc".into(),
        "".into(),
        "gpt-5".into(),
        true,
        vec![],
    );
    assert!(check.valid);

    let logs = buffer.contents();
    assert!(
        !logs.contains(route_secret),
        "delegation route API key leaked into tracing logs: {logs}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn memory_and_delegation_old_gateway_map_missing_endpoints_to_unavailable() {
    let (_fake, client, _) = connected(FakeOptions {
        no_settings_routes: true,
        ..Default::default()
    })
    .await;
    let gw = "g1".to_owned();

    assert!(matches!(
        client.memory_status(gw.clone(), None).await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        client.curator_status(gw.clone(), None).await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        client
            .memory_provider_config(gw.clone(), "honcho".into(), None)
            .await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        client
            .memory_provider_oauth_start(gw.clone(), "honcho".into(), None)
            .await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        client.delegation_routing(gw.clone(), None).await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        client.delegation_status(gw.clone(), None).await,
        Err(HermesError::Unavailable { .. })
    ));
    assert!(matches!(
        client.delegation_set_paused(gw.clone(), None, true).await,
        Err(HermesError::Unavailable { .. })
    ));
}
