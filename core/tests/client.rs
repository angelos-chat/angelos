//! Dialling: the canonical subprotocol and ticket, SSH tunnels (served token, configured ticket,
//! control-socket tickets for the socket and for REST), refused credentials.

mod support;

use std::sync::{Arc, Mutex};

use hermes_core::{ConnectionStatus, GatewayConfig, HermesError};
use serde_json::{json, Value};
use support::{client_with, connected, gateway, FakeGateway, FakeOptions};
use tokio::net::TcpListener;

fn ssh_gateway(id: &str, auth_token: Option<&str>) -> GatewayConfig {
    GatewayConfig {
        id: id.into(),
        name: "Box".into(),
        endpoint: String::new(),
        auth_token: auth_token.map(Into::into),
        operator_name: "Ana".into(),
        is_active: true,
        mode: "ssh".into(),
        ssh_host: Some("gpu-box".into()),
        ssh_user: None,
        ssh_port: None,
        ssh_key_path: None,
        ssh_key_id: None,
        ssh_remote_port: None,
        credential_kind: "session_token".into(),
        runs_on_this_mac: false,
        has_auth_token: false,
        token_unreadable_reason: None,
        pinned_ca_pem: None,
        p2p_server_key: None,
        p2p_bootstrap: None,
        p2p_device_key_id: None,
        p2p_device_public_key: None,
        p2p_label: None,
        p2p_pending: false,
        p2p_invite_id: None,
        paused: false,
        auth_username: None,
    }
}

fn last_upgrade(fake: &FakeGateway) -> (Option<String>, String) {
    fake.with(|s| s.upgrades.last().cloned()).expect("an upgrade")
}

#[tokio::test]
async fn a_session_token_dials_with_token_query_and_no_ticket() {
    // Token mode (the default kind), as desktop's remote token mode: `?token=` on the socket,
    // `X-Hermes-Session-Token` on REST, never offered as a one-use ticket.
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    assert_eq!(last_upgrade(&fake), (None, "/api/ws?token=tkt".into()));
    let _ = client.http_get_json("g1".into(), "/api/status".into(), None).await;
    let headers = fake.with(|s| s.http.last().unwrap().1.clone());
    assert_eq!(headers.get("x-hermes-session-token").map(String::as_str), Some("tkt"));
    assert!(!headers.contains_key("x-hermes-gateway-ticket"));
    assert!(client.ping("g1".into()).await.unwrap());
    assert_eq!(recorder.states("g1"), vec![ConnectionStatus::Connecting, ConnectionStatus::Connected]);
    // `client.capabilities` is the first frame after readiness.
    assert_eq!(fake.methods()[0], "client.capabilities");
    assert_eq!(fake.requests("client.capabilities")[0], json!({"server_requests": true}));
    fake.assert_contract();
}

#[tokio::test]
async fn a_ticket_credential_is_offered_as_the_ticket_subprotocol() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut config = gateway("g1", &fake.endpoint(), Some("tkt"));
    config.credential_kind = "ticket".into();
    let (client, _) = client_with(&[config]);
    client.connect("g1".into()).await.unwrap();
    assert_eq!(last_upgrade(&fake), (Some("hermes-gateway-v1, hermes-gateway-ticket.tkt".into()), "/api/ws".into()));
    let _ = client.http_get_json("g1".into(), "/api/status".into(), None).await;
    let headers = fake.with(|s| s.http.last().unwrap().1.clone());
    assert!(!headers.contains_key("x-hermes-session-token"), "a ticket is not a REST credential");
}

#[tokio::test]
async fn handshake_without_a_token_offers_no_subprotocol() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), None)]);
    client.connect("g1".into()).await.unwrap();
    assert_eq!(last_upgrade(&fake), (None, "/api/ws".into()));
}

#[tokio::test]
async fn requests_fail_cleanly_when_not_connected() {
    let (client, _) = client_with(&[gateway("g1", "ws://127.0.0.1:1/api/ws", None)]);
    assert!(matches!(client.ping("g1".into()).await, Err(HermesError::NotConnected)));
    assert!(matches!(client.connect("nope".into()).await, Err(HermesError::GatewayNotFound { .. })));
    let err = client.connect("g1".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Connection { .. }), "{err:?}");
    assert!(matches!(client.connection_status("g1".into()), ConnectionStatus::Failed { .. }), "a first dial that fails is not retried");
}

#[tokio::test]
async fn rpc_errors_and_timeouts_surface() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let err = client.call_raw("g1".into(), "no.such".into(), "{}".into()).await.unwrap_err();
    assert!(matches!(&err, HermesError::Refused { reason, .. } if reason == "unknown_method") || matches!(&err, HermesError::Rpc { code: -32601, .. }), "{err:?}");
    fake.with(|s| s.options.answer_pings = false);
    client.set_request_timeout_ms(50);
    // gateway.ping is answered by the transport; with answers off it never replies.
    let err = client.call_raw("g1".into(), "gateway.ping".into(), "{}".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Timeout { .. }), "{err:?}");
}

#[tokio::test]
async fn a_refused_credential_fails_without_retrying() {
    let fake = FakeGateway::start(FakeOptions { refuse_upgrade: true, ..FakeOptions::default() }).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("bad"))]);
    let err = client.connect("g1".into()).await.unwrap_err();
    assert!(err.to_string().contains("HTTP 403"), "{err}");
    assert!(err.to_string().contains("credential"), "{err}");
    assert!(matches!(client.connection_status("g1".into()), ConnectionStatus::Failed { .. }));
}

#[tokio::test]
async fn connect_retrying_keeps_dialling_until_the_gateway_is_up() {
    // The Mac app's connect: nothing else there dials a failed gateway again.
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let (client, recorder) = client_with(&[gateway("g1", &format!("ws://127.0.0.1:{port}/api/ws"), Some("tkt"))]);
    let err = client.connect_retrying("g1".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Connection { .. }), "the first error still comes back: {err:?}");
    assert!(
        matches!(client.connection_status("g1".into()), ConnectionStatus::Reconnecting { .. }),
        "{:?}",
        client.connection_status("g1".into())
    );
    let _fake = FakeGateway::start_at(&format!("127.0.0.1:{port}"), FakeOptions::default()).await;
    recorder.wait("the retry to connect", |_| client.connection_status("g1".into()) == ConnectionStatus::Connected).await;
    assert!(client.ping("g1".into()).await.unwrap());
}

#[tokio::test]
async fn connect_retrying_still_stops_at_a_refused_credential() {
    let fake = FakeGateway::start(FakeOptions { refuse_upgrade: true, ..FakeOptions::default() }).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("bad"))]);
    let err = client.connect_retrying("g1".into()).await.unwrap_err();
    assert!(err.to_string().contains("HTTP 403"), "{err}");
    assert!(matches!(client.connection_status("g1".into()), ConnectionStatus::Failed { .. }));
}

#[tokio::test]
async fn ssh_gateway_connects_through_its_local_tunnel_port() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (client, _) = client_with(&[ssh_gateway("box", None)]);
    assert!(
        matches!(client.connect("box".into()).await, Err(HermesError::InvalidConfig { .. })),
        "an SSH gateway's endpoint is never dialled directly"
    );
    client.connect_tunneled("box".into(), fake.port, None).await.unwrap();
    assert!(client.ping("box".into()).await.unwrap());
    // No index page (404) and no ticket configured: a bare upgrade.
    assert_eq!(last_upgrade(&fake), (None, "/api/ws".into()));
}

/// A dashboard serves loopback clients its session token in its page; the tunnel's far end is
/// loopback, so the client dials `?token=` with it and offers no ticket.
#[tokio::test]
async fn ssh_gateway_dials_with_the_served_session_token() {
    let page = r#"<html><script>window.__HERMES_SESSION_TOKEN__ = "s3&cr\"et";</script></html>"#;
    let fake = FakeGateway::start(FakeOptions { index_page: Some(page.into()), ..FakeOptions::default() }).await;
    let (client, _) = client_with(&[ssh_gateway("box", Some("configured-ticket"))]);
    client.connect_tunneled("box".into(), fake.port, None).await.unwrap();
    assert_eq!(last_upgrade(&fake), (None, "/api/ws?token=s3%26cr%22et".into()));
    // REST rides the same served token, in its header.
    let _ = client.http_get_json("box".into(), "/api/status".into(), None).await;
    let headers = fake.with(|s| s.http.last().unwrap().1.clone());
    assert_eq!(headers.get("x-hermes-session-token").map(String::as_str), Some("s3&cr\"et"));
}

#[tokio::test]
async fn ssh_gateway_without_a_served_token_uses_the_configured_ticket() {
    let fake = FakeGateway::start(FakeOptions { index_page: Some("<html>signed-in app</html>".into()), ..FakeOptions::default() }).await;
    let mut config = ssh_gateway("box", Some("t1"));
    config.credential_kind = "ticket".into();
    let (client, _) = client_with(&[config]);
    client.connect_tunneled("box".into(), fake.port, None).await.unwrap();
    assert_eq!(last_upgrade(&fake), (Some("hermes-gateway-v1, hermes-gateway-ticket.t1".into()), "/api/ws".into()));
}

/// A mock of the gateway's control socket (as forwarded to a local TCP port): answers `identify`
/// and mints numbered tickets, recording each request line.
async fn spawn_control_socket(api_port: u16) -> (u16, Arc<Mutex<Vec<Value>>>) {
    spawn_control_socket_at(api_port, "/home/ana/.hermes").await
}

/// The same mock for a gateway launched in `hermes_home` (a named profile's home, for one).
async fn spawn_control_socket_at(api_port: u16, hermes_home: &'static str) -> (u16, Arc<Mutex<Vec<Value>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    tokio::spawn(async move {
        let mut minted = 0;
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let (read, mut write) = tcp.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            seen.lock().unwrap().push(request.clone());
            let result = match request["verb"].as_str() {
                Some("identify") => json!({
                    "runtime_protocol": 1, "state": "ready", "hermes_home": hermes_home,
                    "api_origin": format!("http://127.0.0.1:{api_port}"), "instance_id": "inst-1",
                    "capabilities": ["session-authority-v1"],
                    "served_profiles": [{"home": "/home/ana/.hermes", "profile_id": "/home/ana/.hermes"},
                                        {"home": "/home/ana/.hermes/profiles/work", "profile_id": "/home/ana/.hermes/profiles/work"}],
                }),
                Some("session-ticket") => {
                    minted += 1;
                    json!({"ticket": format!("Tk-{minted}_x"), "expires_in_seconds": 30, "instance_id": "inst-1",
                        "profile_id": request["params"]["profile_id"], "runtime_protocol": 1})
                }
                _ => json!({}),
            };
            let answer = json!({"ok": true, "protocol": 1, "id": request["id"], "result": result});
            write.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
        }
    });
    (port, requests)
}

fn ticket_purposes(requests: &Arc<Mutex<Vec<Value>>>) -> Vec<String> {
    requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r["verb"] == "session-ticket")
        .map(|r| r["params"]["purpose"].as_str().unwrap().to_owned())
        .collect()
}

/// A gateway on the SSH host: every dial mints an `interactive` ticket, every REST request a
/// fresh `native-http` one sent only in `X-Hermes-Gateway-Ticket`.
#[tokio::test]
async fn control_socket_tickets_authenticate_the_socket_and_each_rest_request() {
    let page = r#"<script>window.__HERMES_SESSION_TOKEN__ = "page-token";</script>"#;
    let fake = FakeGateway::start(FakeOptions { index_page: Some(page.into()), ..FakeOptions::default() }).await;
    let (control_port, requests) = spawn_control_socket(fake.port).await;
    let (client, _) = client_with(&[ssh_gateway("box", Some("configured-ticket"))]);

    let identity = hermes_core::gateway_identify(control_port).await.unwrap();
    assert_eq!(identity.api_port, fake.port);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    assert_eq!(last_upgrade(&fake), (Some("hermes-gateway-v1, hermes-gateway-ticket.Tk-1_x".into()), "/api/ws".into()));
    let ticket_request = requests.lock().unwrap().iter().find(|r| r["verb"] == "session-ticket").cloned().unwrap();
    assert_eq!(ticket_request["params"], json!({"profile_id": "/home/ana/.hermes", "instance_id": "inst-1", "purpose": "interactive"}));

    fake.add_session("s1", "default");
    client.rest_session_messages("box".into(), "s1".into(), None, 10, 0).await.unwrap();
    client.rest_session_messages("box".into(), "s1".into(), None, 10, 10).await.unwrap();
    let http = fake.with(|s| s.http.clone());
    let tickets: Vec<String> = http.iter().filter(|(l, _)| l.contains("/api/sessions/")).map(|(_, h)| h["x-hermes-gateway-ticket"].clone()).collect();
    assert_eq!(tickets, vec!["Tk-2_x", "Tk-3_x"], "a fresh grant per request");
    assert!(http.iter().all(|(line, h)| !line.contains("Tk-") && !h.contains_key("x-hermes-session-token")));
    assert_eq!(ticket_purposes(&requests), vec!["interactive", "native-http", "native-http"]);

    // A REST read in another profile carries that profile's grant (`_own_profile`).
    client.rest_session_messages("box".into(), "s1".into(), Some("work".into()), 10, 0).await.unwrap();
    let last = requests.lock().unwrap().iter().filter(|r| r["verb"] == "session-ticket").last().cloned().unwrap();
    assert_eq!(last["params"]["profile_id"], "/home/ana/.hermes/profiles/work");
    let err = client.rest_session_messages("box".into(), "s1".into(), Some("ghost".into()), 10, 0).await.unwrap_err();
    assert!(err.to_string().contains("does not serve the profile"), "{err}");

    // A redial mints a fresh interactive ticket.
    fake.drop_connection();
    support::eventually(|| (fake.connections() == 2).then_some(())).await.expect("redialled");
    assert_eq!(last_upgrade(&fake).0.as_deref(), Some("hermes-gateway-v1, hermes-gateway-ticket.Tk-5_x"));
    fake.assert_contract();
}

/// P2-C: a gateway launched in a named profile (`HERMES_HOME=<root>/profiles/work`) serves the
/// root home as `default`. A REST read named `default` needs the root's grant: the server
/// resolves `?profile=default` to the root home (`profiles.get_profile_dir`) and refuses a grant
/// minted for another profile (`_session_mutation_context`, `profile_mismatch`). An unnamed read
/// stays on the launch profile.
#[tokio::test]
async fn a_default_profile_rest_read_carries_the_root_homes_grant() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (control_port, requests) = spawn_control_socket_at(fake.port, "/home/ana/.hermes/profiles/work").await;
    let (client, _) = client_with(&[ssh_gateway("box", None)]);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    fake.add_session("s1", "default");
    let minted = |requests: &Arc<Mutex<Vec<Value>>>| -> Vec<(String, String)> {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["verb"] == "session-ticket")
            .map(|r| (r["params"]["purpose"].as_str().unwrap().to_owned(), r["params"]["profile_id"].as_str().unwrap().to_owned()))
            .collect()
    };
    assert_eq!(minted(&requests), vec![("interactive".into(), "/home/ana/.hermes/profiles/work".into())], "the socket is the launch profile's");

    client.rest_session_messages("box".into(), "s1".into(), Some("default".into()), 10, 0).await.unwrap();
    assert_eq!(minted(&requests).last().unwrap(), &("native-http".to_owned(), "/home/ana/.hermes".to_owned()));
    client.rest_session_messages("box".into(), "s1".into(), None, 10, 0).await.unwrap();
    assert_eq!(minted(&requests).last().unwrap(), &("native-http".to_owned(), "/home/ana/.hermes/profiles/work".to_owned()));
    client.rest_session_messages("box".into(), "s1".into(), Some("work".into()), 10, 0).await.unwrap();
    assert_eq!(minted(&requests).last().unwrap(), &("native-http".to_owned(), "/home/ana/.hermes/profiles/work".to_owned()));
}

/// Phase 3: Files and Review reads through an SSH control socket carry a fresh `native-http`
/// grant for the profile they read, and name it in `?profile=` as the server checks it
/// (`dashboard_auth/native_http.py` `_check_profile_scope`); a git write names it too.
#[tokio::test]
async fn workspace_rest_calls_carry_the_grant_of_the_profile_they_read() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (control_port, requests) = spawn_control_socket(fake.port).await;
    let (client, _) = client_with(&[ssh_gateway("box", None)]);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    fake.with(|s| {
        s.files.insert("/srv/app/a.txt".into(), b"hi".to_vec());
        s.repo = Some(support::fake::FakeRepo { root: "/srv/app".into(), branch: "main".into(), files: Vec::new() });
    });
    let minted = || -> Vec<String> {
        requests.lock().unwrap().iter().filter(|r| r["verb"] == "session-ticket").map(|r| r["params"]["profile_id"].as_str().unwrap().to_owned()).collect()
    };

    client.fs_list("box".into(), Some("work".into()), "/srv/app".into(), "/srv/app".into()).await.unwrap();
    assert_eq!(minted().last().map(String::as_str), Some("/home/ana/.hermes/profiles/work"));
    client.git_status("box".into(), None, "/srv/app".into()).await.unwrap();
    assert_eq!(minted().last().map(String::as_str), Some("/home/ana/.hermes"));
    client.git_stage("box".into(), Some("work".into()), "/srv/app".into(), None).await.unwrap();
    assert_eq!(minted().last().map(String::as_str), Some("/home/ana/.hermes/profiles/work"));

    let http = fake.with(|s| s.http.clone());
    let rest: Vec<&(String, std::collections::HashMap<String, String>)> = http.iter().filter(|(l, _)| l.contains("/api/fs/") || l.contains("/api/git/")).collect();
    assert!(rest[0].0.contains("/api/fs/list?path=%2Fsrv%2Fapp&profile=work"), "{:?}", rest[0].0);
    assert!(rest[2].0.starts_with("POST /api/git/review/stage?profile=work "), "{:?}", rest[2].0);
    let tickets: Vec<&str> = rest.iter().map(|(_, h)| h["x-hermes-gateway-ticket"].as_str()).collect();
    assert_eq!(tickets.len(), 3);
    assert!(tickets.windows(2).all(|w| w[0] != w[1]), "one grant per request: {tickets:?}");
    fake.assert_contract();
}

/// Batch 6: Capabilities REST calls (skills, the hub, toolsets, MCP edits) mint the native grant of
/// the scope's profile, one per request, and name it in `?profile=` (`pathWithProfileScope`).
#[tokio::test]
async fn capability_rest_calls_carry_the_grant_of_the_scope_they_edit() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (control_port, requests) = spawn_control_socket(fake.port).await;
    let (client, _) = client_with(&[ssh_gateway("box", None)]);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    let minted = || -> Vec<String> {
        requests.lock().unwrap().iter().filter(|r| r["verb"] == "session-ticket").map(|r| r["params"]["profile_id"].as_str().unwrap().to_owned()).collect()
    };
    client.capability_skills("box".into(), "work".into()).await.unwrap();
    assert_eq!(minted().last().map(String::as_str), Some("/home/ana/.hermes/profiles/work"));
    client.set_toolset_enabled("box".into(), "default".into(), "web".into(), false).await.unwrap();
    assert_eq!(minted().last().map(String::as_str), Some("/home/ana/.hermes"));
    client.hub_install("box".into(), "work".into(), "official/research/arxiv".into()).await.unwrap();
    assert_eq!(minted().last().map(String::as_str), Some("/home/ana/.hermes/profiles/work"));
    let http = fake.with(|s| s.http.clone());
    let rest: Vec<_> = http.iter().filter(|(l, _)| l.contains("/api/skills") || l.contains("/api/tools/")).collect();
    assert!(rest.iter().all(|(l, _)| l.contains("profile=")), "{rest:?}");
    let tickets: Vec<&str> = rest.iter().map(|(_, h)| h["x-hermes-gateway-ticket"].as_str()).collect();
    assert!(tickets.len() == 3 && tickets.windows(2).all(|w| w[0] != w[1]), "one grant per request: {tickets:?}");
    fake.assert_contract();
}

#[tokio::test]
async fn an_unreachable_control_socket_is_reported() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (client, _) = client_with(&[ssh_gateway("box", None)]);
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let err = client.connect_tunneled("box".into(), fake.port, Some(closed)).await.unwrap_err();
    assert!(err.to_string().contains("control socket"), "{err}");
}

#[tokio::test]
async fn probe_gateway_pings_without_touching_the_app() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let probe_entries_before = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("hermes-probe-"))
        .count();
    let ms = hermes_core::probe_gateway(gateway("p", &fake.endpoint(), Some("t")), 2_000).await.unwrap();
    assert!(ms < 2_000);
    let err = hermes_core::probe_gateway(gateway("p", "ws://127.0.0.1:1/api/ws", None), 500).await.unwrap_err();
    assert!(matches!(err, HermesError::Connection { .. } | HermesError::Timeout { .. }), "{err:?}");
    let probe_entries_after = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("hermes-probe-"))
        .count();
    assert_eq!(probe_entries_before, probe_entries_after, "probe_gateway must not create temp files");
}

#[tokio::test]
async fn foreground_and_network_hooks_redial_a_dead_socket_at_once() {
    let fake = FakeGateway::start(FakeOptions { heartbeat: true, answer_pings: true, ..FakeOptions::default() }).await;
    let dir = support::temp_dir();
    let manager = hermes_core::MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager.add_gateway(gateway("g1", &fake.endpoint(), Some("tkt"))).unwrap();
    let client = hermes_core::HermesClient::new(manager);
    let mut policy = support::fast_policy();
    policy.heartbeat_interval_ms = 60_000;
    policy.heartbeat_deadline_ms = 60_000;
    client.set_connection_policy(policy);

    client.connect("g1".into()).await.unwrap();
    assert_eq!(fake.connections(), 1);

    // Make the peer silent to pings; app_foregrounded() must detect and redial well before 60s.
    fake.with(|s| s.options.answer_pings = false);
    client.app_foregrounded().await;
    fake.with(|s| s.options.answer_pings = true);

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while fake.connections() < 2 || !client.is_connected("g1".into()) {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("app_foregrounded redials dead socket at once");

    // Same for network_changed().
    fake.with(|s| s.options.answer_pings = false);
    client.network_changed().await;
    fake.with(|s| s.options.answer_pings = true);

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while fake.connections() < 3 || !client.is_connected("g1".into()) {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("network_changed redials dead socket at once");

    let _ = std::fs::remove_dir_all(dir);
}
