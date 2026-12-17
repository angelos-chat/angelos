//! Regression test for cancelled/aborted `HermesClient::connect` against a disposable loopback
//! listener: aborting the dial future leaves core at `Connecting`, and calling
//! `ConnectCoordinator::prepare_connect` / `on_focus_gateway` followed by `client.disconnect`
//! resets the status back to `Disconnected` so re-selecting the gateway dials fresh.

use std::{
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use hermes_core::{
    GatewayConfig, HermesClient, MultiGatewayManager, models::ConnectionStatus,
};
use hermes_desktop_portable::{
    connect_state::{ConnectCoordinator, ConnectFinishAction},
    media_store::TempDirGuard,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_connect_clears_connecting_status_when_coordinator_disconnects() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();

    // Hold accepted sockets open without answering HTTP/WS upgrade so `connect` stays mid-dial.
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let acceptor = std::thread::spawn(move || {
        let mut held = Vec::new();
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => held.push(stream),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let dir = TempDirGuard::create(&std::env::temp_dir(), "connect-cancel-test").unwrap();
    let manager = MultiGatewayManager::new(dir.path().to_string_lossy().into_owned()).unwrap();
    let mut cfg: GatewayConfig = serde_json::from_value(serde_json::json!({
        "id": "gw-slow",
        "name": "Slow",
        "endpoint": format!("ws://127.0.0.1:{port}/api/ws"),
        "auth_token": "tok",
        "operator_name": "Test",
        "is_active": true,
        "mode": "remote",
        "credential_kind": "session_token"
    }))
    .unwrap();
    cfg.has_auth_token = true;
    manager.add_gateway(cfg).unwrap();

    let client = HermesClient::new(manager);
    let mut coord = ConnectCoordinator::default();
    let gen_1 = coord.begin_fresh_connect("gw-slow");

    let dial_client = client.clone();
    let handle = tokio::spawn(async move { dial_client.connect("gw-slow".into()).await });

    // Wait until core enters `Connecting`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while client.connection_status("gw-slow".into()) != ConnectionStatus::Connecting {
        assert!(
            tokio::time::Instant::now() < deadline,
            "core never entered Connecting"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Switch to another gateway mid-dial: coordinator orders abort + disconnect of `gw-slow`.
    let cancel = coord.on_focus_gateway("gw-other");
    assert_eq!(cancel.cancel_gateway.as_deref(), Some("gw-slow"));
    handle.abort();
    let _ = handle.await;
    if let Some(prev) = cancel.cancel_gateway {
        client.disconnect(prev);
    }

    assert_eq!(
        client.connection_status("gw-slow".into()),
        ConnectionStatus::Disconnected,
        "cancelled gateway must not remain stuck at Connecting"
    );
    assert_eq!(
        coord.finish_connect("gw-slow", gen_1),
        ConnectFinishAction::IgnoreStale
    );

    stop.store(true, Ordering::Relaxed);
    let _ = acceptor.join();
}
