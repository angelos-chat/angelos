//! A gateway behind TLS whose certificate comes from a private CA, reached over `wss://` and
//! `https://` through the core's TLS stack: rustls with the platform verifier under `tls-rustls`
//! (Android), native TLS under the default `tls-native` (OpenSSL on Linux). The CA is trusted the
//! way the host trusts one, through the system store: on Linux both stacks read `SSL_CERT_FILE`
//! (the platform verifier through `rustls-native-certs`, OpenSSL through its default paths).
//!
//! Linux only: on macOS both stacks ask the Security framework, which ignores `SSL_CERT_FILE`, so
//! the test CA would never be trusted there.
#![cfg(target_os = "linux")]

mod support;

use std::sync::OnceLock;

use hermes_core::{ConnectionStatus, HermesError};
use support::tls::{TestCa, TlsFront};
use support::{client_with, gateway, FakeGateway, FakeOptions};

/// The CA the host trusts. `SSL_CERT_FILE` is set once, before any test of this binary builds a
/// TLS configuration (the core builds one per process, on first use).
fn trusted_ca() -> &'static TestCa {
    static CA: OnceLock<TestCa> = OnceLock::new();
    CA.get_or_init(|| {
        let ca = TestCa::new("Hermes test CA");
        let path = support::temp_dir().join("trusted-ca.pem");
        std::fs::write(&path, &ca.ca_pem).unwrap();
        std::env::set_var("SSL_CERT_FILE", &path);
        ca
    })
}

#[tokio::test]
async fn a_gateway_behind_tls_is_reached_over_wss_and_https() {
    let ca = trusted_ca();
    let fake = FakeGateway::start(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| s.sessions.get_mut("s1").unwrap().title = Some("Over TLS".into()));
    let front = TlsFront::start(fake.port, &ca.loopback_cert()).await;
    let endpoint = format!("wss://127.0.0.1:{}/api/ws", front.port);
    let (client, recorder) = client_with(&[gateway("g1", &endpoint, Some("tkt"))]);

    client.connect("g1".into()).await.unwrap();
    assert!(client.ping("g1".into()).await.unwrap());
    assert_eq!(recorder.states("g1"), vec![ConnectionStatus::Connecting, ConnectionStatus::Connected]);
    assert_eq!(fake.with(|s| s.upgrades.last().cloned()).unwrap().1, "/api/ws?token=tkt");

    // REST beside the socket: `https://` on the same origin, with the session token.
    let found = client.http_get_json("g1".into(), "/api/sessions/search?q=tls".into(), None).await.unwrap();
    assert!(found.contains("\"s1\""), "search over https found {found}");
    let (line, headers) = fake.with(|s| s.http.last().cloned()).unwrap();
    assert!(line.starts_with("GET /api/sessions/search?q=tls "), "{line}");
    assert_eq!(headers.get("x-hermes-session-token").map(String::as_str), Some("tkt"));
    // A second request reuses the shared client (and here its pooled connection, or a new one).
    client.http_get_json("g1".into(), "/api/sessions/search?q=tls".into(), None).await.unwrap();
    assert!(front.handshakes() >= 2, "the socket and REST each crossed TLS: {}", front.handshakes());
    fake.assert_contract();
}

/// Dialling `wss://` to a gateway must fail before anything reaches it: the socket is refused, the
/// status is `Failed`, and no TLS handshake completed.
async fn assert_refused(cert: &support::tls::ServerCert) {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let front = TlsFront::start(fake.port, cert).await;
    let endpoint = format!("wss://127.0.0.1:{}/api/ws", front.port);
    let (client, recorder) = client_with(&[gateway("g1", &endpoint, Some("tkt"))]);

    let refused = client.connect("g1".into()).await;
    assert!(matches!(refused, Err(HermesError::Connection { .. })), "{refused:?}");
    assert!(matches!(recorder.states("g1").last(), Some(ConnectionStatus::Failed { .. })));
    assert_eq!(front.handshakes(), 0);
    assert_eq!(fake.connections(), 0, "nothing reached the gateway");
}

#[tokio::test]
async fn a_certificate_from_a_ca_the_host_does_not_trust_is_refused() {
    trusted_ca();
    assert_refused(&TestCa::new("Some other CA").loopback_cert()).await;
}

#[tokio::test]
async fn a_trusted_certificate_for_another_host_is_refused() {
    // Signed by the trusted CA, but for a name the client did not dial (`127.0.0.1`).
    assert_refused(&trusted_ca().server_cert(&["gateway.example"])).await;
}

#[tokio::test]
async fn a_gateway_with_a_pinned_ca_is_reached_over_wss_and_https_without_system_trust() {
    trusted_ca();
    let private_ca = TestCa::new("Private gateway CA");
    let fake = FakeGateway::start(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let payload = b"pinned-ca-workspace-download-bytes".to_vec();
    fake.with(|s| {
        s.files.insert("/srv/out/report.bin".into(), payload.clone());
    });
    let front = TlsFront::start(fake.port, &private_ca.loopback_cert()).await;
    let endpoint = format!("wss://127.0.0.1:{}/api/ws", front.port);

    let mut cfg = gateway("g1", &endpoint, Some("tkt"));
    cfg.pinned_ca_pem = Some(private_ca.ca_pem.clone());
    let (client, recorder) = client_with(&[cfg]);

    client.connect("g1".into()).await.unwrap();
    assert!(client.ping("g1".into()).await.unwrap());
    assert_eq!(recorder.states("g1"), vec![ConnectionStatus::Connecting, ConnectionStatus::Connected]);

    let found = client.http_get_json("g1".into(), "/api/sessions/search?q=".into(), None).await.unwrap();
    assert!(found.contains("\"s1\""), "search over https with pinned CA: {found}");

    // Workspace file download (`download_to_file` -> `http_client_builder`) must also honour
    // `pinned_ca_pem` under both `tls-native` and `tls-rustls`.
    let dest = support::temp_dir().join("report.bin");
    let written = client
        .fs_download(
            "g1".into(),
            None,
            Some("s1".into()),
            "/".into(),
            "/srv/out/report.bin".into(),
            dest.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    assert_eq!(written, payload.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    assert!(front.handshakes() >= 3, "ws, rest json, and download each crossed TLS: {}", front.handshakes());
    fake.assert_contract();
}

#[tokio::test]
async fn a_pinned_ca_still_enforces_hostname_checks_and_keeps_system_trust() {
    let sys_ca = trusted_ca();
    let private_ca = TestCa::new("Private gateway CA");

    // 1. Pinned CA signs a cert for a different host -> refused.
    let fake1 = FakeGateway::start(FakeOptions::default()).await;
    let front1 = TlsFront::start(fake1.port, &private_ca.server_cert(&["other.example"])).await;
    let mut cfg1 = gateway("g1", &format!("wss://127.0.0.1:{}/api/ws", front1.port), Some("tkt"));
    cfg1.pinned_ca_pem = Some(private_ca.ca_pem.clone());
    let (client1, _) = client_with(&[cfg1]);
    assert!(matches!(client1.connect("g1".into()).await, Err(HermesError::Connection { .. })));
    assert_eq!(fake1.connections(), 0);

    // 2. Gateway uses system CA while a different CA is pinned -> still accepted via platform verifier.
    let fake2 = FakeGateway::start(FakeOptions::default()).await;
    let front2 = TlsFront::start(fake2.port, &sys_ca.loopback_cert()).await;
    let mut cfg2 = gateway("g2", &format!("wss://127.0.0.1:{}/api/ws", front2.port), Some("tkt"));
    cfg2.pinned_ca_pem = Some(private_ca.ca_pem.clone());
    let (client2, _) = client_with(&[cfg2]);
    client2.connect("g2".into()).await.unwrap();
    assert!(client2.ping("g2".into()).await.unwrap());
}

#[tokio::test]
async fn a_multi_cert_pinned_ca_bundle_without_trailing_newline_works_over_wss_and_https() {
    trusted_ca();
    let other_ca = TestCa::new("Unused Bundle CA");
    let signing_ca = TestCa::new("Active Bundle CA");
    let bundle = format!(
        "{}\n{}",
        other_ca.ca_pem.trim_end_matches(['\r', '\n']),
        signing_ca.ca_pem.trim_end_matches(['\r', '\n']),
    );
    assert!(!bundle.ends_with('\n'));

    let fake = FakeGateway::start(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let payload = b"multi-cert-bundle-download-bytes".to_vec();
    fake.with(|s| {
        s.files.insert("/srv/out/bundle.bin".into(), payload.clone());
    });
    let front = TlsFront::start(fake.port, &signing_ca.loopback_cert()).await;
    let endpoint = format!("wss://127.0.0.1:{}/api/ws", front.port);

    let mut cfg = gateway("g1", &endpoint, Some("tkt"));
    cfg.pinned_ca_pem = Some(bundle);
    let (client, _) = client_with(&[cfg]);

    client.connect("g1".into()).await.unwrap();
    assert!(client.ping("g1".into()).await.unwrap());
    let found = client.http_get_json("g1".into(), "/api/sessions/search?q=".into(), None).await.unwrap();
    assert!(found.contains("\"s1\""), "{found}");

    let dest = support::temp_dir().join("bundle.bin");
    let written = client
        .fs_download(
            "g1".into(),
            None,
            Some("s1".into()),
            "/".into(),
            "/srv/out/bundle.bin".into(),
            dest.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    assert_eq!(written, payload.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    fake.assert_contract();
}
