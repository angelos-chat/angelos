//! Integration tests for Gateway password sign-in (D1–D13) against the in-repo fake gateway.

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hermes_core::secrets::{gateway_session_secret_name, gateway_token_secret_name};
use hermes_core::{
    probe_gateway, probe_gateway_in_manager, probe_password_gateway, sign_in_gateway, sign_out_gateway,
    ConnectionStatus, GatewayConfig, HermesClient, HermesError, MultiGatewayManager, SecretStore,
    SecretStoreError, CREDENTIAL_PASSWORD, CREDENTIAL_SESSION_TOKEN,
};
use serde_json::{json, Value};
use support::fake::FakeAuth;
use support::tls::TestCa;
use support::{fast_policy, gateway, temp_dir, FakeGateway, FakeOptions, Listener, Recorder};

#[derive(Default)]
struct MockSecretStore {
    values: Mutex<HashMap<String, Vec<u8>>>,
    fail_reads: AtomicBool,
    fail_deletes: AtomicBool,
    corrupt_next_read_back: AtomicBool,
    corrupt_once: AtomicBool,
}

impl MockSecretStore {
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        self.values.lock().unwrap().get(name).cloned()
    }
    fn get_json(&self, name: &str) -> Option<Value> {
        self.get(name).and_then(|b| serde_json::from_slice(&b).ok())
    }
    fn set_raw(&self, name: &str, bytes: Vec<u8>) {
        self.values.lock().unwrap().insert(name.to_owned(), bytes);
    }
    fn count(&self) -> usize {
        self.values.lock().unwrap().len()
    }
}

impl SecretStore for MockSecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Unreadable { message: "Keychain locked".into() });
        }
        if self.corrupt_once.swap(false, Ordering::SeqCst) {
            return Ok(Some(b"mismatched-read-back".to_vec()));
        }
        Ok(self.values.lock().unwrap().get(&name).cloned())
    }
    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.values.lock().unwrap().insert(name, value);
        if self.corrupt_next_read_back.swap(false, Ordering::SeqCst) {
            self.corrupt_once.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        if self.fail_deletes.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Failed { message: "Keychain locked".into() });
        }
        self.values.lock().unwrap().remove(&name);
        Ok(())
    }
}

async fn start_auth_gateway(auth: FakeAuth) -> FakeGateway {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    fake.with(|s| {
        s.auth = Some(auth);
        s.files.insert("/tmp/hello.txt".into(), b"hello bearer download".to_vec());
        s.cron_jobs = json!([{"id": "j1", "name": "nightly", "schedule": "0 0 * * *", "state": "scheduled", "enabled": true}]);
    });
    fake
}

fn pw_draft(id: &str, endpoint: &str) -> GatewayConfig {
    let mut g = gateway(id, endpoint, None);
    g.name = "Lab Gateway".into();
    g.credential_kind = CREDENTIAL_PASSWORD.into();
    g
}

fn make_client(store: Arc<MockSecretStore>) -> (std::path::PathBuf, Arc<MultiGatewayManager>, Arc<HermesClient>, Arc<Recorder>) {
    let dir = temp_dir();
    let manager = MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store).unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(fast_policy());
    let recorder = Arc::new(Recorder::default());
    client.set_listener(Box::new(Listener(recorder.clone())));
    (dir, manager, client, recorder)
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn assert_refused(err: HermesError, expected_reason: &str) -> String {
    match err {
        HermesError::Refused { reason, message } => {
            assert_eq!(reason, expected_reason, "unexpected refused reason (message={message:?})");
            assert!(!message.contains("LEAK_TEST_"), "server detail leaked into error message: {message:?}");
            message
        }
        other => panic!("expected Refused({expected_reason}), got {other:?}"),
    }
}

#[tokio::test]
async fn happy_path_sign_in_ws_ticket_rest_download_and_secret_isolation() {
    let mut auth = FakeAuth::default();
    auth.extra_set_cookies = vec!["unrelated_cookie=do_not_forward".into()];
    let fake = start_auth_gateway(auth).await;
    let store = Arc::new(MockSecretStore::default());
    let (dir, manager, client, _rec) = make_client(store.clone());

    let saved = sign_in_gateway(
        client.clone(),
        pw_draft("pw1", &fake.endpoint()),
        "admin".into(),
        "s3cr3t pass".into(),
    )
    .await
    .unwrap();
    assert_eq!(saved.credential_kind, CREDENTIAL_PASSWORD);
    assert_eq!(saved.auth_username.as_deref(), Some("admin"));
    assert!(saved.has_auth_token);
    assert_eq!(saved.auth_token, None);
    assert_eq!(saved.token_unreadable_reason, None);

    // Only the matching PKCE cookie was sent to password-login (not unrelated cookies).
    fake.with(|s| {
        assert_eq!(s.auth.as_ref().unwrap().last_login_cookies, vec!["hermes_session_pkce".to_owned()]);
    });

    // Stored in dedicated gateway-session/<id> slot (never gateway-token/<id>).
    assert!(store.get(&gateway_token_secret_name("pw1")).is_none());
    let blob = store.get_json(&gateway_session_secret_name("pw1")).expect("session bundle");
    let at = blob["access_token"].as_str().unwrap().to_owned();
    let rt = blob["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(blob["v"], 1);
    assert_eq!(blob["provider"], "basic");
    assert_eq!(blob["username"], "admin");

    // Connect mints WS ticket via Bearer and upgrades with hermes-gateway-ticket.<t> (no ?token=).
    client.connect("pw1".into()).await.unwrap();
    assert!(client.is_connected("pw1".into()));
    assert!(client.has_rest_access("pw1".into()));
    assert!(client.ping("pw1".into()).await.unwrap());
    fake.with(|s| {
        assert_eq!(s.auth.as_ref().unwrap().ws_ticket_calls, 1);
        let (proto, uri) = s.upgrades.last().unwrap();
        assert!(proto.as_deref().unwrap_or("").contains("hermes-gateway-ticket."), "upgrade must offer ticket subprotocol: {proto:?}");
        assert!(!uri.contains("token="), "no ?token= fallback: {uri}");
    });

    // REST JSON uses Authorization: Bearer (not X-Hermes-Session-Token).
    let jobs = client.http_get_json("pw1".into(), "/api/cron/jobs".into(), None).await.unwrap();
    assert!(jobs.contains("nightly"));

    // File download uses Authorization: Bearer.
    let dl_dest = dir.join("downloaded.txt");
    let n = client
        .fs_download("pw1".into(), None, None, "/".into(), "/tmp/hello.txt".into(), dl_dest.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert_eq!(n, b"hello bearer download".len() as u64);
    assert_eq!(std::fs::read_to_string(&dl_dest).unwrap(), "hello bearer download");

    // Secrets absent from gateways.json, GatewayConfig Debug, and MultiGatewayManager Debug.
    let raw_registry = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    let dbg_cfg = format!("{saved:?}");
    let dbg_mgr = format!("{manager:?}");
    for secret in ["s3cr3t pass", at.as_str(), rt.as_str()] {
        assert!(!raw_registry.contains(secret), "secret leaked into gateways.json");
        assert!(!dbg_cfg.contains(secret), "secret leaked into GatewayConfig Debug");
        assert!(!dbg_mgr.contains(secret), "secret leaked into MultiGatewayManager Debug");
    }

    // Also works when gateway advertises a single non-basic password provider (D1).
    let mut custom = FakeAuth::default();
    custom.providers = vec![
        ("sso".into(), "SSO".into(), false),
        ("ldap".into(), "LDAP".into(), true),
    ];
    let fake2 = start_auth_gateway(custom).await;
    let saved2 = sign_in_gateway(client.clone(), pw_draft("pw2", &fake2.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    assert_eq!(saved2.auth_username.as_deref(), Some("admin"));
    let blob2 = store.get_json(&gateway_session_secret_name("pw2")).unwrap();
    assert_eq!(blob2["provider"], "ldap");
}

#[tokio::test]
async fn sign_in_error_mapping_pending_cap_providers_and_public_host_redirect() {
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store.clone());

    // Empty provider list -> no_sign_in.
    let mut a = FakeAuth::default();
    a.providers = vec![];
    let f = start_auth_gateway(a).await;
    let err = sign_in_gateway(client.clone(), pw_draft("e1", &f.endpoint()), "admin".into(), "p".into()).await.unwrap_err();
    assert_refused(err, "no_sign_in");
    assert!(manager.get_gateway("e1".into()).is_none(), "failure must save nothing");

    // Browser-only providers -> browser_sign_in_only.
    let mut a = FakeAuth::default();
    a.providers = vec![("portal".into(), "Portal".into(), false)];
    let f = start_auth_gateway(a).await;
    let err = sign_in_gateway(client.clone(), pw_draft("e2", &f.endpoint()), "admin".into(), "p".into()).await.unwrap_err();
    assert_refused(err, "browser_sign_in_only");

    // Providers 404 -> no_password_login; Providers 503 -> auth_unavailable.
    let mut a = FakeAuth::default();
    a.providers_status = Some(404);
    let f = start_auth_gateway(a).await;
    assert_refused(sign_in_gateway(client.clone(), pw_draft("e3", &f.endpoint()), "admin".into(), "p".into()).await.unwrap_err(), "no_password_login");
    f.with(|s| s.auth.as_mut().unwrap().providers_status = Some(503));
    assert_refused(sign_in_gateway(client.clone(), pw_draft("e3", &f.endpoint()), "admin".into(), "p".into()).await.unwrap_err(), "auth_unavailable");

    // Public-host redirect on authorize -> wrong_host with target host.
    let mut a = FakeAuth::default();
    a.public_host_redirect = Some("https://gw.example".into());
    let f = start_auth_gateway(a).await;
    let msg = assert_refused(
        sign_in_gateway(client.clone(), pw_draft("e4", &f.endpoint()), "admin".into(), "p".into()).await.unwrap_err(),
        "wrong_host",
    );
    assert_eq!(msg, "This gateway signs in at gw.example. Use that address.");

    // Password-login 401, 429, 404, 503, 400 + authorize pending-cap 503 after 8 bad tries.
    let f = start_auth_gateway(FakeAuth::default()).await;
    for (status, reason) in [
        (429, "rate_limited"),
        (404, "no_password_login"),
        (503, "auth_unavailable"),
        (400, "sign_in_interrupted"),
    ] {
        f.with(|s| s.auth.as_mut().unwrap().password_login_status = Some(status));
        assert_refused(
            sign_in_gateway(client.clone(), pw_draft("e5", &f.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap_err(),
            reason,
        );
    }

    // Clear override: 8 wrong passwords get 401 and leave pending entries; 9th authorize hits 503 -> rate_limited.
    let f_cap = start_auth_gateway(FakeAuth::default()).await;
    for _ in 0..8 {
        assert_refused(
            sign_in_gateway(client.clone(), pw_draft("cap", &f_cap.endpoint()), "admin".into(), "wrong".into()).await.unwrap_err(),
            "wrong_password",
        );
    }
    let cap_msg = assert_refused(
        sign_in_gateway(client.clone(), pw_draft("cap", &f_cap.endpoint()), "admin".into(), "wrong".into()).await.unwrap_err(),
        "rate_limited",
    );
    assert!(cap_msg.contains("Too many sign-in attempts"), "{cap_msg}");
    assert!(manager.get_gateway("cap".into()).is_none());

    // Failed re-sign-in leaves existing gateway and session completely intact.
    let f_ok = start_auth_gateway(FakeAuth::default()).await;
    sign_in_gateway(client.clone(), pw_draft("keep", &f_ok.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let before = store.get(&gateway_session_secret_name("keep")).unwrap();
    assert_refused(
        sign_in_gateway(client.clone(), pw_draft("keep", &f_ok.endpoint()), "admin".into(), "wrong".into()).await.unwrap_err(),
        "wrong_password",
    );
    assert_eq!(store.get(&gateway_session_secret_name("keep")).unwrap(), before);
}

#[tokio::test]
async fn base_prefix_normalization_both_forms_and_prefixed_cookie_over_tls() {
    // Form 1: pasted base `http://127.0.0.1:<port>/hermes` (no `/api/ws`).
    let mut a1 = FakeAuth::default();
    a1.base_prefix = "/hermes".into();
    let f1 = start_auth_gateway(a1).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, _mgr, client, _rec) = make_client(store.clone());

    let pasted_base = format!("http://127.0.0.1:{}/hermes", f1.port);
    let saved1 = sign_in_gateway(client.clone(), pw_draft("pref1", &pasted_base), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    assert_eq!(saved1.endpoint, format!("ws://127.0.0.1:{}/hermes/api/ws", f1.port));
    client.connect("pref1".into()).await.unwrap();
    assert!(client.ping("pref1".into()).await.unwrap());
    let jobs = client.http_get_json("pref1".into(), "/api/cron/jobs".into(), None).await.unwrap();
    assert!(jobs.contains("nightly"));

    // Form 2: already-complete `wss://127.0.0.1:<tls_port>/hermes/api/ws` with pinned CA and `__Secure-hermes_session_pkce_gw42`.
    let mut a2 = FakeAuth::default();
    a2.base_prefix = "/hermes".into();
    a2.pkce_cookie_name = "__Secure-hermes_session_pkce_gw42".into();
    let f2 = start_auth_gateway(a2).await;
    let ca = TestCa::new("Password Auth Test CA");
    let cert = ca.loopback_cert();
    let tls = support::tls::TlsFront::start(f2.port, &cert).await;

    let mut draft2 = pw_draft("pref2", &format!("wss://127.0.0.1:{}/hermes/api/ws", tls.port));
    draft2.pinned_ca_pem = Some(ca.ca_pem.clone());
    let saved2 = sign_in_gateway(client.clone(), draft2, "admin".into(), "s3cr3t pass".into()).await.unwrap();
    assert_eq!(saved2.endpoint, format!("wss://127.0.0.1:{}/hermes/api/ws", tls.port));
    let blob2 = store.get_json(&gateway_session_secret_name("pref2")).unwrap();
    assert_eq!(blob2["origin"], format!("https://127.0.0.1:{}", tls.port));
    assert_eq!(blob2["path_prefix"], "/hermes");
    assert_eq!(blob2["pinned_ca_sha256"].as_str().map(str::len), Some(64));
    client.connect("pref2".into()).await.unwrap();
    assert!(client.ping("pref2".into()).await.unwrap());
    let jobs2 = client.http_get_json("pref2".into(), "/api/cron/jobs".into(), None).await.unwrap();
    assert!(jobs2.contains("nightly"));
}

#[tokio::test]
async fn proactive_reactive_clock_skew_and_single_flight_concurrent_401s() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (dir, _mgr, client, _rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("rf", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    client.connect("rf".into()).await.unwrap();

    // 1. Proactive refresh: set refresh_after <= now in stored bundle; next REST refreshes BEFORE calling REST.
    let slot = gateway_session_secret_name("rf");
    let mut blob = store.get_json(&slot).unwrap();
    let at_initial = blob["access_token"].as_str().unwrap().to_owned();
    blob["refresh_after"] = json!(unix_now().saturating_sub(5));
    store.set_raw(&slot, serde_json::to_vec(&blob).unwrap());
    let jobs = client.http_get_json("rf".into(), "/api/cron/jobs".into(), None).await.unwrap();
    assert!(jobs.contains("nightly"));
    let at_after_proactive = store.get_json(&slot).unwrap()["access_token"].as_str().unwrap().to_owned();
    assert_ne!(at_after_proactive, at_initial, "proactive refresh must rotate stored token");
    fake.with(|s| assert_eq!(s.auth.as_ref().unwrap().refresh_calls, 1));

    // 2. Reactive refresh on REST + single-flight with 8 concurrent 401s -> exactly 1 refresh!
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        a.expire_access_tokens();
        a.refresh_delay_ms = 60;
        a.refresh_calls = 0;
    });
    let futs = (0..8).map(|_| client.http_get_json("rf".into(), "/api/cron/jobs".into(), None));
    let results = futures_util::future::join_all(futs).await;
    for r in results {
        assert!(r.unwrap().contains("nightly"));
    }
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        assert_eq!(a.refresh_calls, 1, "8 concurrent 401s must coalesce into a single refresh");
        a.refresh_delay_ms = 0;
    });

    // 3. Reactive refresh on file download (/api/fs/download).
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        a.expire_access_tokens();
        a.refresh_calls = 0;
    });
    let dl = dir.join("dl2.txt");
    client.fs_download("rf".into(), None, None, "/".into(), "/tmp/hello.txt".into(), dl.to_string_lossy().into_owned()).await.unwrap();
    assert_eq!(std::fs::read_to_string(&dl).unwrap(), "hello bearer download");
    fake.with(|s| assert_eq!(s.auth.as_ref().unwrap().refresh_calls, 1));

    // 4. Reactive refresh on WS ticket mint (fresh dial with expired AT).
    client.disconnect("rf".into());
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        a.expire_access_tokens();
        a.refresh_calls = 0;
    });
    client.connect("rf".into()).await.unwrap();
    assert!(client.is_connected("rf".into()));
    fake.with(|s| assert_eq!(s.auth.as_ref().unwrap().refresh_calls, 1));

    // 5. Clock-skew guard (ttl <= 5 sets refresh_after = u64::MAX -> no proactive thrash).
    let mut skew_auth = FakeAuth::default();
    skew_auth.expires_at_override = Some(unix_now() + 3);
    let f_skew = start_auth_gateway(skew_auth).await;
    sign_in_gateway(client.clone(), pw_draft("skew", &f_skew.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let skew_blob = store.get_json(&gateway_session_secret_name("skew")).unwrap();
    assert_eq!(skew_blob["refresh_after"].as_u64(), Some(u64::MAX));
    client.connect("skew".into()).await.unwrap();
    let _ = client.http_get_json("skew".into(), "/api/cron/jobs".into(), None).await.unwrap();
    f_skew.with(|s| assert_eq!(s.auth.as_ref().unwrap().refresh_calls, 0, "clock skew must not trigger proactive refresh loop"));
}

#[tokio::test]
async fn session_expired_with_open_ws_tears_down_to_failed_and_keeps_config() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("exp", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    client.connect("exp".into()).await.unwrap();
    assert!(client.is_connected("exp".into()));

    // Gateway password changed / restarted -> both AT and RT invalid -> refresh returns 401 session_expired.
    fake.with(|s| s.auth.as_mut().unwrap().invalidate_all_sessions());
    let err = client.http_get_json("exp".into(), "/api/cron/jobs".into(), None).await.unwrap_err();
    let rest_msg = assert_refused(err, "sign_in_required");
    assert_eq!(rest_msg, "Your sign-in to Lab Gateway expired. Sign in again.");

    // Session secret deleted; config & auth_username kept.
    assert!(store.get(&gateway_session_secret_name("exp")).is_none());
    let after = manager.get_gateway("exp".into()).unwrap();
    assert!(!after.has_auth_token);
    assert_eq!(after.auth_username.as_deref(), Some("admin"));

    // Open WS torn down, reconnect stopped, and listener saw Failed (not Disconnected/Reconnecting).
    assert!(!client.is_connected("exp".into()));
    assert_eq!(
        client.connection_status("exp".into()),
        ConnectionStatus::Failed { message: "Your sign-in to Lab Gateway expired. Sign in again.".into() }
    );
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let states = rec.states("exp");
    assert_eq!(
        states.last(),
        Some(&ConnectionStatus::Failed { message: "Your sign-in to Lab Gateway expired. Sign in again.".into() })
    );
    assert!(!states.iter().any(|s| matches!(s, ConnectionStatus::Reconnecting { .. })), "no reconnect after expiry: {states:?}");

    // Re-sign-in force-replaces the expired connection and reconnects cleanly.
    let re = sign_in_gateway(client.clone(), pw_draft("exp", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    assert!(re.has_auth_token);
    client.connect("exp".into()).await.unwrap();
    assert!(client.is_connected("exp".into()));
}

#[tokio::test]
async fn transient_503_unexpected_400_and_store_read_error_keep_tokens() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("keep2", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    client.connect("keep2".into()).await.unwrap();
    let slot = gateway_session_secret_name("keep2");
    let before = store.get(&slot).unwrap();

    // 503 on refresh -> Unavailable, tokens kept, recovery works once 503 clears.
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        a.expire_access_tokens();
        a.refresh_status = Some(503);
    });
    let err = client.http_get_json("keep2".into(), "/api/cron/jobs".into(), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "expected Unavailable, got {err:?}");
    assert_eq!(store.get(&slot).as_deref(), Some(before.as_slice()), "503 must keep tokens");

    // Unexpected 400 on refresh -> Protocol, tokens kept.
    fake.with(|s| s.auth.as_mut().unwrap().refresh_status = Some(400));
    let err = client.http_get_json("keep2".into(), "/api/cron/jobs".into(), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Protocol { .. }), "expected Protocol, got {err:?}");
    assert_eq!(store.get(&slot).as_deref(), Some(before.as_slice()), "unexpected 400 must keep tokens");

    // Store read error -> never deletes tokens; enrich_for_read reports unreadable reason (unknown).
    fake.with(|s| s.auth.as_mut().unwrap().refresh_status = None);
    store.fail_reads.store(true, Ordering::SeqCst);
    let listed = manager.get_gateway("keep2".into()).unwrap();
    assert!(!listed.has_auth_token);
    assert!(listed.token_unreadable_reason.is_some());
    let err = client.http_get_json("keep2".into(), "/api/cron/jobs".into(), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Storage { .. }), "expected Storage, got {err:?}");
    assert_eq!(store.get(&slot).as_deref(), Some(before.as_slice()), "store read error must never delete tokens");

    // Once store unlocks, refresh recovers seamlessly.
    store.fail_reads.store(false, Ordering::SeqCst);
    assert!(manager.get_gateway("keep2".into()).unwrap().has_auth_token);
    let jobs = client.http_get_json("keep2".into(), "/api/cron/jobs".into(), None).await.unwrap();
    assert!(jobs.contains("nightly"));

    // Bearer REST auth 503 and second 401 map to local copy (never echoing server `detail`).
    fake.with(|s| s.auth.as_mut().unwrap().rest_auth_status = Some(503));
    let err = client.http_get_json("keep2".into(), "/api/cron/jobs".into(), None).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if !message.contains("LEAK_TEST_")), "got {err:?}");
    fake.with(|s| s.auth.as_mut().unwrap().rest_auth_status = Some(401));
    let err = client.http_get_json("keep2".into(), "/api/cron/jobs".into(), None).await.unwrap_err();
    assert_refused(err, "sign_in_required");
}

#[tokio::test]
async fn sign_out_endpoint_ca_kind_changes_and_deferred_cleanup() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (dir, manager, client, rec) = make_client(store.clone());

    // Sign in + connect, then sign out -> disconnects, deletes session, keeps config & auth_username.
    sign_in_gateway(client.clone(), pw_draft("so", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    client.connect("so".into()).await.unwrap();
    assert!(client.is_connected("so".into()));
    sign_out_gateway(client.clone(), "so".into()).await.unwrap();
    assert!(!client.is_connected("so".into()));
    assert_eq!(client.connection_status("so".into()), ConnectionStatus::Disconnected);
    assert!(store.get(&gateway_session_secret_name("so")).is_none());
    let cfg = manager.get_gateway("so".into()).unwrap();
    assert!(!cfg.has_auth_token);
    assert_eq!(cfg.auth_username.as_deref(), Some("admin"));
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    assert_eq!(rec.states("so").last(), Some(&ConnectionStatus::Disconnected));

    // Non-auth edit keeps session & auth_username; endpoint/prefix/CA/kind change deletes session.
    let ca = TestCa::new("Change CA");
    sign_in_gateway(client.clone(), pw_draft("iso", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let mut non_auth = manager.get_gateway("iso".into()).unwrap();
    non_auth.name = "Renamed Lab".into();
    manager.update_gateway(non_auth).unwrap();
    assert!(store.get(&gateway_session_secret_name("iso")).is_some(), "non-auth edit must keep session");
    assert_eq!(manager.get_gateway("iso".into()).unwrap().auth_username.as_deref(), Some("admin"));

    // Endpoint origin change deletes session.
    let mut origin_edit = manager.get_gateway("iso".into()).unwrap();
    origin_edit.endpoint = format!("ws://127.0.0.1:{}/api/ws", fake.port + 1);
    manager.update_gateway(origin_edit).unwrap();
    assert!(store.get(&gateway_session_secret_name("iso")).is_none(), "origin change must delete session");

    // Base-prefix change deletes session.
    sign_in_gateway(client.clone(), pw_draft("iso", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let mut prefix_edit = manager.get_gateway("iso".into()).unwrap();
    prefix_edit.endpoint = format!("ws://127.0.0.1:{}/sub/api/ws", fake.port);
    manager.update_gateway(prefix_edit).unwrap();
    assert!(store.get(&gateway_session_secret_name("iso")).is_none(), "prefix change must delete session");

    // Pinned-CA change deletes session.
    sign_in_gateway(client.clone(), pw_draft("iso", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let mut ca_edit = manager.get_gateway("iso".into()).unwrap();
    ca_edit.pinned_ca_pem = Some(ca.ca_pem.clone());
    manager.update_gateway(ca_edit).unwrap();
    assert!(store.get(&gateway_session_secret_name("iso")).is_none(), "pinned-CA change must delete session");

    // Credential-kind change away from password deletes session and clears auth_username.
    sign_in_gateway(client.clone(), pw_draft("iso", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let mut kind_edit = manager.get_gateway("iso".into()).unwrap();
    kind_edit.credential_kind = CREDENTIAL_SESSION_TOKEN.into();
    kind_edit.auth_token = Some("legacy-tok".into());
    manager.update_gateway(kind_edit).unwrap();
    assert!(store.get(&gateway_session_secret_name("iso")).is_none(), "kind change must delete session");
    assert_eq!(manager.get_gateway("iso".into()).unwrap().auth_username, None);
    assert!(store.get(&gateway_token_secret_name("iso")).is_some());

    // Switching from legacy session_token -> password via sign_in_gateway clears old raw token explicitly.
    sign_in_gateway(client.clone(), pw_draft("iso", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    assert!(store.get(&gateway_token_secret_name("iso")).is_none(), "switching to password must clear old raw token");
    assert!(store.get(&gateway_session_secret_name("iso")).is_some());

    // Pending delete of gateway-session/<id> is cancelled when a replacement session is saved (D3).
    store.fail_deletes.store(true, Ordering::SeqCst);
    assert!(sign_out_gateway(client.clone(), "iso".into()).await.is_err());
    let raw_before = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    assert!(raw_before.contains("gateway-session/iso"), "failed delete must queue pending cleanup: {raw_before}");
    store.fail_deletes.store(false, Ordering::SeqCst);
    sign_in_gateway(client.clone(), pw_draft("iso", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    let raw_after = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    assert!(!raw_after.contains("gateway-session/iso"), "replacement sign-in must cancel obsolete pending delete: {raw_after}");
}

#[tokio::test]
async fn probes_saved_session_draft_mismatch_and_unsaved_ephemeral() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let fake_other = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store.clone());

    // Unsaved ephemeral probe_password_gateway succeeds and stores nothing.
    let ms = probe_password_gateway(
        pw_draft("unsaved", &format!("http://127.0.0.1:{}", fake.port)),
        "admin".into(),
        "s3cr3t pass".into(),
        5_000,
    )
    .await
    .unwrap();
    assert!(ms < 5_000);
    assert_eq!(store.count(), 0, "unsaved probe must store nothing");
    assert!(manager.list_gateways().is_empty());

    // Unsaved probe with wrong password -> wrong_password.
    assert_refused(
        probe_password_gateway(pw_draft("unsaved", &fake.endpoint()), "admin".into(), "bad".into(), 5_000)
            .await
            .unwrap_err(),
        "wrong_password",
    );

    // Direct probe_gateway (without manager or password) refuses with sign_in_required.
    assert_refused(probe_gateway(pw_draft("x", &fake.endpoint()), 2_000).await.unwrap_err(), "sign_in_required");

    // Saved-session probe succeeds (even when access token expired and needs refresh) and accepts pasted base.
    sign_in_gateway(client.clone(), pw_draft("p1", &fake.endpoint()), "admin".into(), "s3cr3t pass".into()).await.unwrap();
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        a.expire_access_tokens();
        a.refresh_calls = 0;
    });
    let pasted_same = pw_draft("p1", &format!("http://127.0.0.1:{}", fake.port));
    probe_gateway_in_manager(manager.clone(), pasted_same, 5_000).await.unwrap();
    fake.with(|s| assert_eq!(s.auth.as_ref().unwrap().refresh_calls, 1, "saved probe refreshes when needed"));

    // Draft mismatch (different host/port, different base prefix, or different pinned CA) NEVER reuses saved session!
    let ca = TestCa::new("Mismatch CA");
    let mut bad_origin = pw_draft("p1", &fake_other.endpoint());
    assert_refused(probe_gateway_in_manager(manager.clone(), bad_origin.clone(), 2_000).await.unwrap_err(), "sign_in_required");
    fake_other.with(|s| assert!(s.http.is_empty() && s.upgrades.is_empty(), "must never send saved bearer to mismatched origin"));

    bad_origin.endpoint = format!("http://127.0.0.1:{}/other", fake.port);
    assert_refused(probe_gateway_in_manager(manager.clone(), bad_origin, 2_000).await.unwrap_err(), "sign_in_required");

    let mut bad_ca = pw_draft("p1", &fake.endpoint());
    bad_ca.pinned_ca_pem = Some(ca.ca_pem);
    assert_refused(probe_gateway_in_manager(manager.clone(), bad_ca, 2_000).await.unwrap_err(), "sign_in_required");

    let mut bad_mode = pw_draft("p1", &fake.endpoint());
    bad_mode.mode = "ssh".into();
    assert_refused(probe_gateway_in_manager(manager.clone(), bad_mode, 2_000).await.unwrap_err(), "sign_in_required");
}

#[tokio::test]
async fn desktop_p2p_store_reuse_n7_isolation_and_no_store_refusal() {
    let fake = start_auth_gateway(FakeAuth::default()).await;

    // No secure store at all -> needs_secure_storage before touching network.
    let dir_plain = temp_dir();
    let plain_mgr = MultiGatewayManager::new(dir_plain.to_string_lossy().into_owned()).unwrap();
    let plain_client = HermesClient::new(plain_mgr);
    assert_refused(
        sign_in_gateway(plain_client, pw_draft("nostore", &fake.endpoint()), "admin".into(), "s3cr3t pass".into())
            .await
            .unwrap_err(),
        "needs_secure_storage",
    );
    fake.with(|s| assert!(s.http.is_empty(), "no-store refusal must fail before any network call"));

    // Desktop with_p2p_key_store: password session stored in p2p_key_store while sibling legacy token stays in gateways.json (D5/N7).
    let dir = temp_dir();
    let keychain = Arc::new(MockSecretStore::default());
    let mgr = MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), keychain.clone()).unwrap();
    mgr.add_gateway(gateway("legacy", "wss://legacy.example/api/ws", Some("plain-desktop-token"))).unwrap();
    let client = HermesClient::new(mgr.clone());
    client.set_connection_policy(fast_policy());

    let saved = sign_in_gateway(client.clone(), pw_draft("desk-pw", &fake.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    assert!(saved.has_auth_token);
    assert!(keychain.get(&gateway_session_secret_name("desk-pw")).is_some());
    assert!(keychain.get(&gateway_token_secret_name("legacy")).is_none(), "N7: legacy token must stay out of p2p_key_store");
    let raw = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    assert!(raw.contains("plain-desktop-token"), "N7: legacy token remains in gateways.json");
    assert!(!raw.contains("s3cr3t pass"), "password must never be persisted");
    client.connect("desk-pw".into()).await.unwrap();
    assert!(client.ping("desk-pw".into()).await.unwrap());

    // Desktop legacy -> password switch must not record an un-flushable gateway_token pending delete.
    sign_in_gateway(client.clone(), pw_draft("legacy", &fake.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    let raw_after = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    assert!(!raw_after.contains("gateway_token"), "desktop must not queue gateway_token pending deletion: {raw_after}");
}

#[tokio::test]
async fn failed_session_delete_prevents_cross_host_token_leak() {
    let fake_a = start_auth_gateway(FakeAuth::default()).await;
    let fake_b = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (dir, manager, client, _rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("g1", &fake_a.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();

    // Attached store with fail_deletes refuses A->B target change (nothing committed, B untouched).
    store.fail_deletes.store(true, Ordering::SeqCst);
    let mut to_b = manager.get_gateway("g1".into()).unwrap();
    to_b.endpoint = fake_b.endpoint();
    assert!(matches!(manager.update_gateway(to_b.clone()), Err(HermesError::Storage { .. })));
    assert_eq!(manager.get_gateway("g1".into()).unwrap().endpoint, fake_a.endpoint());
    fake_b.with(|s| assert!(s.http.is_empty() && s.upgrades.is_empty()));

    // Unattached store queues a pending GatewaySession deletion; reopened with fail_deletes,
    // read_gateway_session returns None so B still receives no credentials, then opportunistically deletes once unlocked.
    let detached = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    detached.update_gateway(to_b).unwrap();
    let manager2 = MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone()).unwrap();
    let client2 = HermesClient::new(manager2.clone());
    client2.set_connection_policy(fast_policy());
    let listed = manager2.get_gateway("g1".into()).unwrap();
    assert!(!listed.has_auth_token && listed.token_unreadable_reason.is_none());
    assert_refused(client2.connect("g1".into()).await.unwrap_err(), "sign_in_required");
    fake_b.with(|s| assert!(s.http.is_empty() && s.upgrades.is_empty(), "host B must receive no credentials"));

    store.fail_deletes.store(false, Ordering::SeqCst);
    assert!(!manager2.get_gateway("g1".into()).unwrap().has_auth_token);
    assert!(store.get(&gateway_session_secret_name("g1")).is_none(), "opportunistic retry must delete pending session");
    let raw = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    assert!(!raw.contains("gateway-session/g1"), "pending deletion should be pruned after opportunistic delete: {raw}");
}

#[tokio::test]
async fn sign_out_during_delayed_refresh_does_not_resurrect_session() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("race", &fake.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    fake.with(|s| {
        let a = s.auth.as_mut().unwrap();
        a.expire_access_tokens();
        a.refresh_delay_ms = 220;
    });

    // Launch saved-session probe (shares RefreshCoordinator, not cancelled by app disconnect) so
    // `/auth/native/refresh` runs to completion on the server AFTER sign_out_gateway finishes.
    let probe = tokio::spawn(probe_gateway_in_manager(manager.clone(), pw_draft("race", &fake.endpoint()), 5_000));
    for _ in 0..40 {
        if fake.with(|s| s.auth.as_ref().unwrap().ws_ticket_calls >= 1) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    sign_out_gateway(client.clone(), "race".into()).await.unwrap();

    let probe_res = probe.await.unwrap();
    assert!(matches!(probe_res, Err(HermesError::Connection { .. })), "stale refresh must abort: {probe_res:?}");
    fake.with(|s| assert_eq!(s.auth.as_ref().unwrap().refresh_calls, 1, "delayed refresh must have completed on server"));
    assert!(store.get(&gateway_session_secret_name("race")).is_none(), "stale refresh must not resurrect signed-out session");
    assert!(!manager.get_gateway("race".into()).unwrap().has_auth_token);
}

#[tokio::test]
async fn re_sign_in_to_new_host_evicts_old_connection_and_sends_no_session_resume() {
    let fake_a = start_auth_gateway(FakeAuth::default()).await;
    let fake_b = start_auth_gateway(FakeAuth::default()).await;
    let fake_tok = FakeGateway::start(FakeOptions::default()).await;
    fake_a.add_session("sess-a-only", "default");
    fake_b.add_session("sess-b-only", "default");
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store);

    sign_in_gateway(client.clone(), pw_draft("gw", &fake_a.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    client.connect("gw".into()).await.unwrap();
    client.resume_session("gw".into(), "sess-a-only".into(), None, false).await.unwrap();

    // Re-sign-in the same gateway id to host B; old Connection must be evicted so restore() never replays host A's session.
    sign_in_gateway(client.clone(), pw_draft("gw", &fake_b.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    client.connect("gw".into()).await.unwrap();
    assert!(client.ping("gw".into()).await.unwrap());
    fake_b.with(|s| {
        assert_eq!(s.method_calls.get("session.resume").copied().unwrap_or(0), 0, "host B must receive no session.resume");
        assert!(!s.frames.iter().any(|(_, f)| f.to_string().contains("sess-a-only")), "host A session id leaked to host B");
    });

    // Ordinary update_gateway (to another host + Session token) then disconnect + connect must also evict Connection.
    client.resume_session("gw".into(), "sess-b-only".into(), None, false).await.unwrap();
    let mut to_tok = manager.get_gateway("gw".into()).unwrap();
    to_tok.endpoint = fake_tok.endpoint();
    to_tok.credential_kind = CREDENTIAL_SESSION_TOKEN.into();
    to_tok.auth_token = Some("tok-b".into());
    manager.update_gateway(to_tok).unwrap();
    client.disconnect("gw".into());
    client.connect("gw".into()).await.unwrap();
    assert!(client.ping("gw".into()).await.unwrap());
    fake_tok.with(|s| {
        assert_eq!(s.method_calls.get("session.resume").copied().unwrap_or(0), 0, "host B must receive no session.resume");
        assert!(!s.frames.iter().any(|(_, f)| f.to_string().contains("sess-b-only")), "session id leaked across update_gateway");
    });
}

#[tokio::test]
async fn stored_session_host_binding_refuses_mismatch_without_deleting() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("bind", &fake.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    let slot = gateway_session_secret_name("bind");
    let orig = store.get_json(&slot).unwrap();
    let http_after_login = fake.with(|s| s.http.len());

    // Old unbound v1 bundle, wrong origin, wrong path prefix, or wrong pinned CA hash -> sign_in_required, never sent, never deleted.
    let mut old_v1 = orig.clone();
    for k in ["origin", "path_prefix", "pinned_ca_sha256"] { old_v1.as_object_mut().unwrap().remove(k); }
    let mut bad_origin = orig.clone(); bad_origin["origin"] = json!("http://127.0.0.1:1");
    let mut bad_prefix = orig.clone(); bad_prefix["path_prefix"] = json!("/other");
    let mut bad_ca = orig.clone(); bad_ca["pinned_ca_sha256"] = json!("00".repeat(32));
    for variant in [old_v1, bad_origin.clone(), bad_prefix, bad_ca] {
        let raw = serde_json::to_vec(&variant).unwrap();
        store.set_raw(&slot, raw.clone());
        assert!(!manager.get_gateway("bind".into()).unwrap().has_auth_token);
        assert_refused(client.connect("bind".into()).await.unwrap_err(), "sign_in_required");
        assert_eq!(store.get(&slot).as_deref(), Some(raw.as_slice()), "mismatch must not delete stored session");
        fake.with(|s| assert_eq!(s.http.len(), http_after_login, "mismatched session token must never be sent"));
    }

    // Matching bundle connects cleanly; if replaced by another host's bundle mid-connection, live BearerAuth refuses without deleting it.
    store.set_raw(&slot, serde_json::to_vec(&orig).unwrap());
    client.connect("bind".into()).await.unwrap();
    let http_after_connect = fake.with(|s| s.http.len());
    let foreign = serde_json::to_vec(&bad_origin).unwrap();
    store.set_raw(&slot, foreign.clone());
    assert_refused(client.http_get_json("bind".into(), "/api/cron/jobs".into(), None).await.unwrap_err(), "sign_in_required");
    assert_eq!(store.get(&slot).as_deref(), Some(foreign.as_slice()), "live BearerAuth must not delete foreign host session");
    fake.with(|s| assert_eq!(s.http.len(), http_after_connect, "foreign session token must never be sent to old host"));
}

#[tokio::test]
async fn failed_re_sign_in_verification_and_snapshot_read_error_keep_previous_session() {
    let fake_a = start_auth_gateway(FakeAuth::default()).await;
    let fake_b = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, _rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("keep3", &fake_a.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    let slot = gateway_session_secret_name("keep3");
    let before = store.get(&slot).unwrap();

    // Snapshot read error propagates Storage and leaves host A + its session intact.
    store.fail_reads.store(true, Ordering::SeqCst);
    let err = sign_in_gateway(client.clone(), pw_draft("keep3", &fake_b.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap_err();
    assert!(matches!(err, HermesError::Storage { .. }), "expected Storage on snapshot read failure, got {err:?}");
    store.fail_reads.store(false, Ordering::SeqCst);
    assert_eq!(manager.get_gateway("keep3".into()).unwrap().endpoint, fake_a.endpoint());
    assert_eq!(store.get(&slot).as_deref(), Some(before.as_slice()));

    // Read-back mismatch after write rolls back the replacement session and leaves host A + its session intact.
    store.corrupt_next_read_back.store(true, Ordering::SeqCst);
    let err = sign_in_gateway(client.clone(), pw_draft("keep3", &fake_b.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap_err();
    assert!(matches!(err, HermesError::Storage { .. }), "expected Storage on verification mismatch, got {err:?}");
    assert_eq!(manager.get_gateway("keep3".into()).unwrap().endpoint, fake_a.endpoint());
    assert_eq!(store.get(&slot).as_deref(), Some(before.as_slice()), "previous session must be restored after verification mismatch");
    client.connect("keep3".into()).await.unwrap();
    assert!(client.ping("keep3".into()).await.unwrap());
}

#[tokio::test]
async fn saved_session_probe_expiry_tears_down_live_app_connection() {
    let fake = start_auth_gateway(FakeAuth::default()).await;
    let store = Arc::new(MockSecretStore::default());
    let (_dir, manager, client, rec) = make_client(store.clone());

    sign_in_gateway(client.clone(), pw_draft("live", &fake.endpoint()), "admin".into(), "s3cr3t pass".into())
        .await
        .unwrap();
    client.connect("live".into()).await.unwrap();
    assert!(client.is_connected("live".into()));

    fake.with(|s| s.auth.as_mut().unwrap().invalidate_all_sessions());
    let err = probe_gateway_in_manager(manager.clone(), pw_draft("live", &fake.endpoint()), 5_000)
        .await
        .unwrap_err();
    assert_refused(err, "sign_in_required");

    let expected = ConnectionStatus::Failed { message: "Your sign-in to Lab Gateway expired. Sign in again.".into() };
    assert!(!client.is_connected("live".into()));
    assert_eq!(client.connection_status("live".into()), expected);
    assert!(store.get(&gateway_session_secret_name("live")).is_none());
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let states = rec.states("live");
    assert_eq!(states.last(), Some(&expected));
    assert_eq!(states.iter().filter(|s| matches!(s, ConnectionStatus::Failed { .. })).count(), 1, "expected one Failed: {states:?}");
    assert!(!states.iter().any(|s| matches!(s, ConnectionStatus::Reconnecting { .. })), "no reconnect after expiry: {states:?}");
}
