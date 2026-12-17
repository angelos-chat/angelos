//! Batch 8 Slice 6: Messaging Platforms, Team Relay, Telegram Onboarding, Pairing & Webhooks tests
//! (`hermes_cli/web_routers/{messaging,messaging_relay,ops}.py`).

mod support;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use hermes_core::{
    is_telegram_onboarding_expired_error, join_allowlist_entries, split_allowlist_entries,
    validate_telegram_user_id, validate_webhook_draft, HermesError, MessagingPlatformEnvUpdate,
    WebhookCreateRequest,
};
use serde_json::json;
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
async fn messaging_platforms_redact_secrets_from_logs_preserve_409_and_test_posture() {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(logs.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (server, client, _dir) = connected(FakeOptions::default()).await;

    // Initial platforms read must never surface password token values (`Owner Decision 3`).
    let platforms = client
        .messaging_platforms_list("g1".into(), None)
        .await
        .unwrap();
    let tg = platforms.iter().find(|p| p.id == "telegram").unwrap();
    let token_var = tg
        .env_vars
        .iter()
        .find(|v| v.key == "TELEGRAM_BOT_TOKEN")
        .unwrap();
    assert!(token_var.is_set);
    assert!(token_var.value.is_empty());
    assert_eq!(token_var.redacted_preview.as_deref(), Some("1234...oken"));
    let allow_var = tg
        .env_vars
        .iter()
        .find(|v| v.key == "TELEGRAM_ALLOWED_USERS")
        .unwrap();
    assert_eq!(allow_var.value, "100200300");
    // Team Relay setup follows `relay_fronted`, not a fixed platform list (`messaging.py:303`).
    assert!(tg.relay_fronted);
    assert!(!platforms.iter().find(|p| p.id == "teams").unwrap().relay_fronted);

    // Local guard refuses sending redacted placeholder back.
    let redacted_err = client
        .messaging_platform_update(
            "g1".into(),
            "telegram".into(),
            None,
            None,
            vec![MessagingPlatformEnvUpdate {
                key: "TELEGRAM_BOT_TOKEN".into(),
                value: "«redacted:1234...oken»".into(),
            }],
            vec![],
        )
        .await
        .unwrap_err();
    assert!(matches!(redacted_err, HermesError::InvalidConfig { .. }));

    // Secret update on Teams succeeds and NEVER lands in tracing logs (`Owner Decision 3`).
    let secret_value = "teams-live-secret-tok-777";
    let updated = client
        .messaging_platform_update(
            "g1".into(),
            "teams".into(),
            None,
            Some(true),
            vec![MessagingPlatformEnvUpdate {
                key: "TEAMS_APP_PASSWORD".into(),
                value: secret_value.into(),
            }],
            vec![],
        )
        .await
        .unwrap();
    assert!(updated.ok);
    assert!(!updated.hot_served);

    let post_test = client
        .messaging_platform_test("g1".into(), "teams".into(), None)
        .await
        .unwrap();
    assert!(post_test.ok);
    assert_eq!(post_test.auth_posture.as_deref(), Some("deny_all"));

    // Telegram with allowlist tests as `allowlist`; clearing allowlist flips to `deny_all`.
    let tg_test = client
        .messaging_platform_test("g1".into(), "telegram".into(), None)
        .await
        .unwrap();
    assert_eq!(tg_test.auth_posture.as_deref(), Some("allowlist"));

    client
        .messaging_platform_update(
            "g1".into(),
            "telegram".into(),
            None,
            None,
            vec![],
            vec!["TELEGRAM_ALLOWED_USERS".into()],
        )
        .await
        .unwrap();
    let tg_after_clear = client
        .messaging_platform_test("g1".into(), "telegram".into(), None)
        .await
        .unwrap();
    assert_eq!(tg_after_clear.auth_posture.as_deref(), Some("deny_all"));

    // Multiplex 409 conflict surfaces intact.
    {
        let mut st = server.state.lock().unwrap();
        let prof = st
            .settings
            .messaging_profiles
            .entry("work".into())
            .or_default();
        prof.platforms[0].multiplex_conflict = true;
    }
    let conflict = client
        .messaging_platform_update(
            "g1".into(),
            "telegram".into(),
            Some("work".into()),
            Some(true),
            vec![],
            vec![],
        )
        .await
        .unwrap_err();
    assert!(matches!(conflict, HermesError::Rpc { code: 409, .. }));

    let captured = logs.contents();
    assert!(!captured.contains(secret_value));
    assert!(!captured.contains("123456:InitialSecretToken"));
}

#[tokio::test(flavor = "current_thread")]
async fn relay_telegram_qr_onboarding_and_pairing_work_end_to_end() {
    let (server, client, _dir) = connected(FakeOptions::default()).await;

    // Team Relay link flow & unlink.
    let links = client.messaging_relay_links("g1".into(), None).await.unwrap();
    assert_eq!(links.platforms[0].accounts.len(), 1);

    let minted = client
        .messaging_relay_request_link("g1".into(), "telegram".into(), None)
        .await
        .unwrap();
    assert_eq!(minted.code, "AB12CD");
    assert!(minted.bot_url.is_some());

    let p1 = client
        .messaging_relay_link_state("g1".into(), minted.code.clone(), None)
        .await
        .unwrap();
    assert_eq!(p1.state, "pending");
    let p2 = client
        .messaging_relay_link_state("g1".into(), minted.code, None)
        .await
        .unwrap();
    assert_eq!(p2.state, "inactive");

    let after_link = client.messaging_relay_links("g1".into(), None).await.unwrap();
    assert!(after_link.platforms[0]
        .accounts
        .iter()
        .any(|a| a.platform_user_id == "777"));

    assert!(client
        .messaging_relay_unlink("g1".into(), "telegram".into(), "777".into(), None)
        .await
        .unwrap());

    // Portal-managed mode drops unsafe portal_url schemes (`Owner Decision 4`).
    {
        let mut st = server.state.lock().unwrap();
        let prof = st
            .settings
            .messaging_profiles
            .entry("default".into())
            .or_default();
        prof.relay_managed_by = Some("portal".into());
        prof.relay_portal_url = Some("javascript:alert(1)".into());
    }
    let unsafe_portal = client.messaging_relay_links("g1".into(), None).await.unwrap();
    assert!(unsafe_portal.portal_url.is_none());

    // Telegram QR onboarding flow.
    let started = client
        .telegram_onboarding_start("g1".into(), Some("MyBot".into()), None)
        .await
        .unwrap();
    assert_eq!(started.pairing_id, "tg-pair-1");
    let st1 = client
        .telegram_onboarding_status("g1".into(), started.pairing_id.clone(), None)
        .await
        .unwrap();
    assert_eq!(st1.status, "waiting");
    let st2 = client
        .telegram_onboarding_status("g1".into(), started.pairing_id.clone(), None)
        .await
        .unwrap();
    assert_eq!(st2.status, "ready");
    assert_eq!(st2.owner_user_id.as_deref(), Some("555666777"));

    // Invalid Telegram user ID fails before network call.
    let bad_apply = client
        .telegram_onboarding_apply(
            "g1".into(),
            started.pairing_id.clone(),
            vec!["not-numeric".into()],
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(bad_apply, HermesError::InvalidConfig { .. }));

    let applied = client
        .telegram_onboarding_apply(
            "g1".into(),
            started.pairing_id.clone(),
            vec!["555666777".into()],
            None,
        )
        .await
        .unwrap();
    assert!(applied.ok);
    assert_eq!(applied.bot_username.as_deref(), Some("hermes_demo_bot"));
    assert!(applied.needs_restart);

    // 410 expiration recognized properly.
    {
        let mut st = server.state.lock().unwrap();
        let prof = st
            .settings
            .messaging_profiles
            .entry("default".into())
            .or_default();
        prof.telegram_onboarding_expired.insert("tg-expired".into());
    }
    let exp_err = client
        .telegram_onboarding_status("g1".into(), "tg-expired".into(), None)
        .await
        .unwrap_err();
    assert!(is_telegram_onboarding_expired_error(exp_err.to_string()));

    // DM Pairing: approve by request_id, handle 429 lockout, revoke, clear-pending.
    let pairing = client.pairing_list("g1".into(), None).await.unwrap();
    assert_eq!(pairing.pending.len(), 1);
    assert_eq!(pairing.pending[0].request_id.as_deref(), Some("req-1"));

    let approved = client
        .pairing_approve("g1".into(), "telegram".into(), "req-1".into(), None)
        .await
        .unwrap();
    assert_eq!(approved.unwrap().user_id, "998877");

    {
        let mut st = server.state.lock().unwrap();
        st.settings
            .messaging_profiles
            .entry("default".into())
            .or_default()
            .pairing_locked_out = true;
    }
    let locked = client
        .pairing_approve("g1".into(), "telegram".into(), "req-other".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(locked, HermesError::Rpc { code: 429, .. }));

    assert!(client
        .pairing_revoke("g1".into(), "telegram".into(), "998877".into(), None)
        .await
        .unwrap());
    let after_revoke = client.pairing_list("g1".into(), None).await.unwrap();
    assert!(after_revoke.approved.is_empty());

    let cleared = client
        .pairing_clear_pending("g1".into(), None, None)
        .await
        .unwrap();
    assert_eq!(cleared, 0);

    // Unused imports exercise.
    assert!(validate_telegram_user_id("12345".into()));
    assert_eq!(split_allowlist_entries("1,2".into()), vec!["1", "2"]);
    assert_eq!(join_allowlist_entries(vec!["1".into(), "2".into()]), "1,2");
    assert_eq!(json!({"ok": true})["ok"], true);
}

#[tokio::test(flavor = "current_thread")]
async fn webhooks_crud_hides_one_time_secret_from_logs_and_maps_unavailable() {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(logs.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (server, client, _dir) = connected(FakeOptions::default()).await;

    let state = client.webhooks_list("g1".into(), None).await.unwrap();
    assert!(!state.enabled);
    assert_eq!(state.subscriptions.len(), 1);

    let enabled = client.webhooks_enable("g1".into(), None).await.unwrap();
    assert!(enabled.enabled);
    assert!(enabled.needs_restart);

    let bad = client
        .webhook_create(
            "g1".into(),
            None,
            WebhookCreateRequest {
                name: "".into(),
                description: "".into(),
                events: vec![],
                deliver: "log".into(),
                deliver_only: false,
                prompt: "".into(),
                skills: vec![],
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(bad, HermesError::InvalidConfig { .. }));
    assert!(validate_webhook_draft(" ".into(), "hi".into(), false).is_some());

    let created = client
        .webhook_create(
            "g1".into(),
            None,
            WebhookCreateRequest {
                name: "sentry-alert".into(),
                description: "Critical issue trigger".into(),
                events: vec!["issue.created".into()],
                deliver: "origin".into(),
                deliver_only: false,
                prompt: "Triage alert".into(),
                skills: vec!["sentry".into()],
            },
        )
        .await
        .unwrap();
    assert_eq!(created.secret, "whsec_created_once_secret_987");
    assert_eq!(created.route.name, "sentry-alert");

    // Subsequent list has NO secret field and tracing captured NONE of the secret (`Owner Decision 3`).
    client
        .webhook_set_enabled("g1".into(), "sentry-alert".into(), false, None)
        .await
        .unwrap();
    let after = client.webhooks_list("g1".into(), None).await.unwrap();
    assert!(!after
        .subscriptions
        .iter()
        .find(|s| s.name == "sentry-alert")
        .unwrap()
        .enabled);

    client
        .webhook_delete("g1".into(), "sentry-alert".into(), None)
        .await
        .unwrap();

    // Missing webhook keeps resource 404.
    let missing = client
        .webhook_delete("g1".into(), "does-not-exist".into(), None)
        .await
        .unwrap_err();
    assert!(matches!(missing, HermesError::Rpc { code: 404, .. }));

    // Old gateway without messaging/webhook routes maps cleanly to Unavailable.
    server.state.lock().unwrap().options.no_settings_routes = true;
    assert!(matches!(
        client.messaging_platforms_list("g1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { .. }
    ));
    assert!(matches!(
        client.webhooks_list("g1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { .. }
    ));
    assert!(matches!(
        client.pairing_list("g1".into(), None).await.unwrap_err(),
        HermesError::Unavailable { .. }
    ));

    assert!(!logs.contents().contains("whsec_created_once_secret_987"));
}
