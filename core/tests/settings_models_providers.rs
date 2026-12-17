//! Batch 8 Slice 2: Model / Auxiliary / MoA, Keys / Env, OAuth, and Custom Endpoints REST connector
//! (`hermes_cli/web_routers/{models.py,config_env.py,oauth.py}`).

mod support;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use hermes_core::{
    moa_config_is_complete, stale_aux_pins, AuxReasoningUpdate, CustomEndpointUpsertRequest,
    HermesError, MoaModelSlot, MoaPreset, ModelAssignmentRequest,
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

#[tokio::test]
async fn models_main_confirm_aux_tristate_stale_notice_and_moa() {
    let (_fake, client, _) = connected(FakeOptions::default()).await;

    let info = client.settings_model_info("g1".into(), None).await.unwrap();
    assert_eq!(info.model, "claude-sonnet-4");
    assert_eq!(info.provider, "anthropic");
    assert!(info.capabilities.supports_tools == Some(true));

    let opts = client
        .settings_model_options("g1".into(), None, true, true, false)
        .await
        .unwrap();
    assert_eq!(opts.provider.as_deref(), Some("anthropic"));
    assert!(opts.providers.iter().any(|p| p.slug == "openai" && p.authenticated == Some(true)));
    assert!(opts.providers.iter().any(|p| p.slug == "nous"));

    let rec = client
        .model_recommended_default("g1".into(), "nous".into(), None)
        .await
        .unwrap();
    assert_eq!(rec.model, "hermes-4-70b");
    assert_eq!(rec.free_tier, Some(true));

    // Pin vision aux route on anthropic with reasoning_effort = "low".
    let aux_set = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "auxiliary".into(),
                provider: "anthropic".into(),
                model: "claude-haiku-3-5".into(),
                task: "vision".into(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: false,
                reasoning_effort: AuxReasoningUpdate::Set {
                    level: "low".into(),
                },
                profile: None,
            },
        )
        .await
        .unwrap();
    assert!(aux_set.ok);

    // Updating vision model with `Untouched` keeps "low", `Clear` removes it.
    let _ = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "auxiliary".into(),
                provider: "anthropic".into(),
                model: "claude-sonnet-4".into(),
                task: "vision".into(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: false,
                reasoning_effort: AuxReasoningUpdate::Untouched,
                profile: None,
            },
        )
        .await
        .unwrap();
    let aux_state = client.model_auxiliary("g1".into(), None).await.unwrap();
    let vision = aux_state.tasks.iter().find(|t| t.task == "vision").unwrap();
    assert_eq!(vision.reasoning_effort.as_deref(), Some("low"));

    // Expensive model requires confirmation first.
    let warn = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "main".into(),
                provider: "openai".into(),
                model: "gpt-5-pro".into(),
                task: String::new(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: false,
                reasoning_effort: AuxReasoningUpdate::Untouched,
                profile: None,
            },
        )
        .await
        .unwrap();
    assert!(!warn.ok);
    assert!(warn.confirm_required);
    assert!(warn.confirm_message.as_deref().unwrap_or_default().contains("expensive"));

    // Confirmed switch to openai surfaces stale anthropic aux pin + notice.
    let switched = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "main".into(),
                provider: "openai".into(),
                model: "gpt-5-pro".into(),
                task: String::new(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: true,
                reasoning_effort: AuxReasoningUpdate::Untouched,
                profile: None,
            },
        )
        .await
        .unwrap();
    assert!(switched.ok);
    assert!(!switched.confirm_required);
    assert_eq!(switched.stale_aux.len(), 1);
    assert_eq!(switched.stale_aux[0].task, "vision");
    assert!(switched.notice.is_some());

    // Local stale helper matches server stale list for current aux state.
    let aux_after = client.model_auxiliary("g1".into(), None).await.unwrap();
    let local_stale = stale_aux_pins(aux_after.tasks, "openai".into());
    assert_eq!(local_stale.len(), 1);
    assert_eq!(local_stale[0].task, "vision");

    // Reset all aux slots (`__reset__`), while leaving `work` profile untouched.
    let reset = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "auxiliary".into(),
                provider: String::new(),
                model: String::new(),
                task: "__reset__".into(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: false,
                reasoning_effort: AuxReasoningUpdate::Untouched,
                profile: None,
            },
        )
        .await
        .unwrap();
    assert!(reset.reset);
    let aux_cleared = client.model_auxiliary("g1".into(), None).await.unwrap();
    assert_eq!(aux_cleared.tasks[0].provider, "auto");
    let work_info = client.settings_model_info("g1".into(), Some("work".into())).await.unwrap();
    assert_eq!(work_info.model, "claude-sonnet-4");

    // Clear reasoning_effort explicitly after setting.
    let _ = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "auxiliary".into(),
                provider: "openai".into(),
                model: "gpt-5-mini".into(),
                task: "compression".into(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: false,
                reasoning_effort: AuxReasoningUpdate::Set {
                    level: "high".into(),
                },
                profile: Some("work".into()),
            },
        )
        .await
        .unwrap();
    let _ = client
        .settings_model_set(
            "g1".into(),
            ModelAssignmentRequest {
                scope: "auxiliary".into(),
                provider: "openai".into(),
                model: "gpt-5-mini".into(),
                task: "compression".into(),
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: false,
                reasoning_effort: AuxReasoningUpdate::Clear,
                profile: Some("work".into()),
            },
        )
        .await
        .unwrap();
    let work_aux = client.model_auxiliary("g1".into(), Some("work".into())).await.unwrap();
    let comp = work_aux.tasks.iter().find(|t| t.task == "compression").unwrap();
    assert_eq!(comp.reasoning_effort, None);

    // MoA read, local completeness refusal on half-edited preset, and valid save.
    let mut moa = client.model_moa("g1".into(), None).await.unwrap();
    assert_eq!(moa.default_preset, "default");
    assert!(moa_config_is_complete(&moa));
    moa.presets.push(MoaPreset {
        name: "incomplete".into(),
        reference_models: vec![MoaModelSlot {
            provider: "openai".into(),
            model: String::new(),
            reasoning_effort: None,
            enabled: true,
        }],
        aggregator: MoaModelSlot {
            provider: "anthropic".into(),
            model: "claude-sonnet-4".into(),
            reasoning_effort: None,
            enabled: true,
        },
        reference_temperature: None,
        aggregator_temperature: None,
        reference_timeout: None,
        degraded_reference_policy: "loud".into(),
        fanout: None,
        enabled: true,
    });
    assert!(!moa_config_is_complete(&moa));
    let err = client.model_moa_save("g1".into(), moa.clone(), None).await.unwrap_err();
    assert!(matches!(err, HermesError::InvalidConfig { .. }));

    moa.presets[1].reference_models[0].model = "gpt-5".into();
    let saved = client.model_moa_save("g1".into(), moa, None).await.unwrap();
    assert_eq!(saved.presets.len(), 2);
}

#[test]
fn env_secrets_never_appear_in_tracing_logs_or_errors_and_reveal_rate_limits() {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(logs.clone())
        .finish();

    let _ = tracing::subscriber::with_default(subscriber, || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (_fake, client, _) = connected(FakeOptions::default()).await;

            // Default profile starts with seeded OPENAI_API_KEY; work profile starts empty.
            let def_env = client.env_list("g1".into(), None).await.unwrap();
            let openai = def_env.iter().find(|e| e.key == "OPENAI_API_KEY").unwrap();
            assert!(openai.is_set);
            assert_eq!(openai.redacted_value.as_deref(), Some("sk-s...9999"));
            let work_env = client.env_list("g1".into(), Some("work".into())).await.unwrap();
            assert!(!work_env.iter().find(|e| e.key == "OPENAI_API_KEY").unwrap().is_set);

            // Saving redacted preview is refused locally without logging raw input.
            let masked_err = client
                .env_set(
                    "g1".into(),
                    "OPENAI_API_KEY".into(),
                    "«redacted:sk-s...9999»".into(),
                    false,
                    None,
                )
                .await
                .unwrap_err();
            assert!(matches!(masked_err, HermesError::InvalidConfig { .. }));
            assert!(!format!("{masked_err:?}").contains("sk-s...9999"));

            // Save custom secret to `work`, reveal it, validate provider & custom endpoint with secrets.
            let secret_a = "sk-live-supersecret-4242";
            let secret_b = "sk-endpoint-secret-8888";
            client
                .env_set(
                    "g1".into(),
                    "MY_CUSTOM_TOKEN".into(),
                    secret_a.into(),
                    false,
                    Some("work".into()),
                )
                .await
                .unwrap();
            let val_ok = client
                .provider_validate(
                    "g1".into(),
                    "OPENAI_API_KEY".into(),
                    secret_a.into(),
                    None,
                )
                .await
                .unwrap();
            assert!(val_ok.ok && val_ok.reachable);

            let _ = client
                .custom_endpoint_upsert(
                    "g1".into(),
                    CustomEndpointUpsertRequest {
                        id: Some("sec-box".into()),
                        name: "Secure Box".into(),
                        base_url: "https://llm.internal/v1".into(),
                        model: "qwen3-32b".into(),
                        api_key: Some(secret_b.into()),
                        api_mode: Some("chat_completions".into()),
                        context_length: Some(65536),
                        discover_models: true,
                        make_default: false,
                        models: vec!["qwen3-32b".into()],
                        model_details: vec![],
                    },
                    Some("work".into()),
                )
                .await
                .unwrap();

            // Reveal succeeds 5 times then rate-limits with 429 on 6th.
            let revealed = client
                .env_reveal("g1".into(), "MY_CUSTOM_TOKEN".into(), Some("work".into()))
                .await
                .unwrap();
            assert_eq!(revealed, secret_a);
            for _ in 0..4 {
                let seed = client
                    .env_reveal("g1".into(), "OPENAI_API_KEY".into(), None)
                    .await
                    .unwrap();
                assert_eq!(seed, "sk-seed-openai-secret-9999");
            }
            let rate_err = client
                .env_reveal("g1".into(), "OPENAI_API_KEY".into(), None)
                .await
                .unwrap_err();
            assert!(matches!(rate_err, HermesError::Rpc { code: 429, .. }));

            // Delete leaves default intact.
            client
                .env_delete("g1".into(), "MY_CUSTOM_TOKEN".into(), Some("work".into()))
                .await
                .unwrap();
            let work_after = client.env_list("g1".into(), Some("work".into())).await.unwrap();
            assert!(!work_after.iter().any(|e| e.key == "MY_CUSTOM_TOKEN"));

            // Assert NO raw secrets leaked into tracing logs!
            let dumped = logs.contents();
            assert!(!dumped.contains(secret_a), "tracing log leaked secret_a");
            assert!(!dumped.contains(secret_b), "tracing log leaked secret_b");
            assert!(
                !dumped.contains("sk-seed-openai-secret-9999"),
                "tracing log leaked seeded OPENAI_API_KEY"
            );
        });
    });
}

#[tokio::test]
async fn oauth_device_pkce_cancel_disconnect_url_safety_and_custom_endpoints() {
    let (fake, client, _) = connected(FakeOptions::default()).await;

    let providers = client.oauth_providers("g1".into(), None).await.unwrap();
    assert!(providers.iter().any(|p| p.id == "nous" && !p.status.logged_in));
    assert!(providers.iter().any(|p| p.id == "openai-codex" && p.status.logged_in));
    let ext = providers.iter().find(|p| p.id == "anthropic").unwrap();
    assert!(!ext.disconnectable);
    assert!(ext.disconnect_hint.is_some());

    // External provider cannot start in-app login or disconnect via UI.
    let ext_start = client
        .oauth_start("g1".into(), "anthropic".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(ext_start, HermesError::Rpc { code: 400, .. }));
    let ext_disc = client
        .oauth_disconnect("g1".into(), "anthropic".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(ext_disc, HermesError::Rpc { code: 400, .. }));

    // Device-code login: pending on poll 1, `approved` on poll 2 (upstream never sends `success`).
    let sess = client.oauth_start("g1".into(), "nous".into(), None).await.unwrap();
    assert_eq!(sess.flow, "device_code");
    assert_eq!(sess.user_code.as_deref(), Some("ABCD-1234"));
    assert!(sess.verification_url.as_deref().unwrap().starts_with("https://"));

    let p1 = client
        .oauth_poll("g1".into(), "nous".into(), sess.session_id.clone(), None)
        .await
        .unwrap();
    assert_eq!(p1.status, "pending");
    let p2 = client
        .oauth_poll("g1".into(), "nous".into(), sess.session_id, None)
        .await
        .unwrap();
    assert_eq!(p2.status, "approved");
    let handoff: Value =
        serde_json::from_str(&client.nous_handoff("g1".into(), None).await.unwrap()).unwrap();
    assert_eq!(handoff["free_tier"], json!(true));

    // PKCE flow + submit invalid/valid + cancel session.
    let pkce = client
        .oauth_start("g1".into(), "claude-pkce".into(), None)
        .await
        .unwrap();
    assert_eq!(pkce.flow, "pkce");
    assert!(pkce.auth_url.is_some());
    let bad_sub = client
        .oauth_submit(
            "g1".into(),
            "claude-pkce".into(),
            pkce.session_id.clone(),
            "invalid".into(),
            None,
        )
        .await
        .unwrap();
    assert!(!bad_sub.ok);
    let ok_sub = client
        .oauth_submit(
            "g1".into(),
            "claude-pkce".into(),
            pkce.session_id.clone(),
            "code-999".into(),
            None,
        )
        .await
        .unwrap();
    assert!(ok_sub.ok);

    // Cancel must name the profile the session started with: without it upstream answers 400
    // and the sign-in carries on (`oauth.py:976-981`).
    let cop = client
        .oauth_start("g1".into(), "copilot".into(), Some("default".into()))
        .await
        .unwrap();
    let no_profile = client
        .oauth_cancel("g1".into(), cop.session_id.clone(), None)
        .await
        .unwrap_err();
    assert!(matches!(no_profile, HermesError::Rpc { code: 400, .. }), "{no_profile:?}");
    client
        .oauth_cancel("g1".into(), cop.session_id.clone(), Some("default".into()))
        .await
        .unwrap();
    // A cancelled session is gone: a later poll is a 404, never a sign-in.
    let after_cancel = client
        .oauth_poll("g1".into(), "copilot".into(), cop.session_id, Some("default".into()))
        .await
        .unwrap_err();
    assert!(matches!(after_cancel, HermesError::Rpc { code: 404, .. }), "{after_cancel:?}");

    // Disconnect connected provider succeeds; second time returns 409 conflict.
    client
        .oauth_disconnect("g1".into(), "openai-codex".into(), None)
        .await
        .unwrap();
    let again = client
        .oauth_disconnect("g1".into(), "openai-codex".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(again, HermesError::Rpc { code: 409, .. }));

    // Unsafe verification/auth URLs from compromised gateway are dropped.
    fake.state.lock().unwrap().settings.force_unsafe_oauth_url = true;
    let unsafe_sess = client.oauth_start("g1".into(), "nous".into(), None).await.unwrap();
    assert_eq!(unsafe_sess.verification_url, None);
    assert_eq!(unsafe_sess.auth_url, None);
    fake.state.lock().unwrap().settings.force_unsafe_oauth_url = false;

    // Custom endpoints: validate unreachable vs reachable, upsert, activate, delete.
    let bad_ep = client
        .custom_endpoint_validate(
            "g1".into(),
            CustomEndpointUpsertRequest {
                id: None,
                name: "Bad".into(),
                base_url: "https://unreachable.local/v1".into(),
                model: "m".into(),
                api_key: None,
                api_mode: None,
                context_length: None,
                discover_models: true,
                make_default: false,
                models: vec![],
                model_details: vec![],
            },
        )
        .await
        .unwrap();
    assert!(!bad_ep.ok);

    let saved = client
        .custom_endpoint_upsert(
            "g1".into(),
            CustomEndpointUpsertRequest {
                id: Some("vllm".into()),
                name: "Local vLLM".into(),
                base_url: "http://127.0.0.1:8000/v1".into(),
                model: "qwen3-32b".into(),
                api_key: Some("secret-vllm-key".into()),
                api_mode: Some("chat_completions".into()),
                context_length: Some(32768),
                discover_models: true,
                make_default: false,
                models: vec!["qwen3-32b".into()],
                model_details: vec![],
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(saved.saved_id.as_deref(), Some("vllm"));
    assert!(saved.endpoints[0].has_api_key);

    let act = client
        .custom_endpoint_activate("g1".into(), "vllm".into(), None)
        .await
        .unwrap();
    assert_eq!(act.provider, "custom:vllm");
    let listed = client.custom_endpoints_list("g1".into(), None).await.unwrap();
    assert!(listed.iter().find(|e| e.id == "vllm").unwrap().is_current);

    let after_del = client
        .custom_endpoint_delete("g1".into(), "vllm".into(), None)
        .await
        .unwrap();
    assert!(after_del.is_empty());
}

#[tokio::test]
async fn slice2_maps_old_gateway_and_keeps_unknown_profile_404() {
    let (_fake, client, _) = connected(FakeOptions::default()).await;
    let err_prof = client
        .env_list("g1".into(), Some("no-such-profile".into()))
        .await
        .unwrap_err();
    assert!(matches!(err_prof, HermesError::Rpc { code: 404, .. }));

    let (_old_fake, old_client, _) = connected(FakeOptions {
        no_settings_routes: true,
        ..Default::default()
    })
    .await;
    for err in [
        old_client.settings_model_info("g1".into(), None).await.unwrap_err(),
        old_client.env_list("g1".into(), None).await.unwrap_err(),
        old_client.oauth_providers("g1".into(), None).await.unwrap_err(),
        old_client.custom_endpoints_list("g1".into(), None).await.unwrap_err(),
    ] {
        match err {
            HermesError::Unavailable { message } => {
                assert!(message.starts_with("This gateway is too old to "), "{message}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn custom_endpoint_api_modes_match_upstream_and_moa_off_survives_save() {
    let (_fake, client, _) = connected(FakeOptions::default()).await;
    let req = |mode: &str| CustomEndpointUpsertRequest {
        id: Some("box".into()),
        name: "Box".into(),
        base_url: "https://llm.internal/v1".into(),
        model: "m".into(),
        api_key: None,
        api_mode: Some(mode.into()),
        context_length: None,
        discover_models: true,
        make_default: false,
        models: vec![],
        model_details: vec![],
    };

    // The names the old picker sent: upstream answers 422, so they are refused before sending.
    for bad in ["responses", "anthropic"] {
        let err = client.custom_endpoint_validate("g1".into(), req(bad)).await.unwrap_err();
        assert!(matches!(err, HermesError::InvalidConfig { .. }), "{err:?}");
        let err = client.custom_endpoint_upsert("g1".into(), req(bad), None).await.unwrap_err();
        assert!(matches!(err, HermesError::InvalidConfig { .. }), "{err:?}");
    }
    // `web_models.py:52-54`: "" (auto-detect) and the three named transports.
    for mode in ["", "chat_completions", "codex_responses", "anthropic_messages"] {
        assert!(client.custom_endpoint_validate("g1".into(), req(mode)).await.unwrap().ok);
        let saved = client.custom_endpoint_upsert("g1".into(), req(mode), None).await.unwrap();
        assert_eq!(saved.endpoints.iter().find(|e| e.id == "box").unwrap().api_mode, mode);
    }

    // MoA off (`active_preset: ""`) stays off through a load and a save.
    let moa = client.model_moa("g1".into(), None).await.unwrap();
    assert_eq!(moa.active_preset, "");
    let saved = client.model_moa_save("g1".into(), moa, None).await.unwrap();
    assert_eq!(saved.active_preset, "");
    assert_eq!(client.model_moa("g1".into(), None).await.unwrap().active_preset, "");
}
