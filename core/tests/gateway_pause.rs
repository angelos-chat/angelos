//! Per-gateway Pause/Resume and blank-name validation tests (D1–D3, D5, D7).

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_core::client::probe_gateway_in_manager;
use hermes_core::p2p::invite::{encode_invite_code, parse_invite_internal};
use hermes_core::p2p::p2p_device_key_secret_name;
use hermes_core::{
    probe_gateway, ConnectionPolicy, ConnectionStatus, HermesClient, HermesError,
    MultiGatewayManager, P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage,
    SecretStore, SecretStoreError, SshAnswers,
};
use serde_json::{json, Value};
use support::p2p_mock::{MockP2p, MockP2pHandle};
use support::{eventually, gateway, temp_dir, FakeGateway, FakeOptions, Heard, Listener, Recorder};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

fn pause_test_policy() -> ConnectionPolicy {
    ConnectionPolicy {
        request_timeout_ms: 10_000,
        prompt_submit_timeout_ms: 10_000,
        heartbeat_interval_ms: 0,
        heartbeat_deadline_ms: 0,
        reconnect_base_ms: 20,
        reconnect_cap_ms: 100,
        stable_open_ms: 5_000,
        ready_timeout_ms: 5_000,
        replay_timeout_ms: 5_000,
        auto_reconnect: true,
    }
}

fn assert_paused_err(err: &HermesError) {
    assert!(
        matches!(err, HermesError::Unavailable { message } if message == "Gateway is paused."),
        "expected Unavailable(\"Gateway is paused.\"), got {err:?}"
    );
}

#[derive(Default)]
struct MemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
    gate_slot: Mutex<Option<String>>,
    gate_state: (Mutex<(bool, bool)>, Condvar),
}

impl MemorySecretStore {
    fn arm_read_gate(self: &Arc<Self>, slot: &str) -> GateGuard {
        *self.gate_slot.lock().unwrap() = Some(slot.to_owned());
        *self.gate_state.0.lock().unwrap() = (false, false);
        GateGuard(self.clone())
    }

    async fn wait_for_read_entered(&self) {
        eventually(|| self.gate_state.0.lock().unwrap().0.then_some(()))
            .await
            .expect("secret store read never entered");
    }

    fn release_read_gate(&self) {
        *self.gate_slot.lock().unwrap() = None;
        let mut st = self.gate_state.0.lock().unwrap();
        st.1 = true;
        self.gate_state.1.notify_all();
    }
}

struct GateGuard(Arc<MemorySecretStore>);
impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.release_read_gate();
    }
}

impl SecretStore for MemorySecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        let gated = {
            let mut slot = self.gate_slot.lock().unwrap();
            if slot.as_deref() == Some(name.as_str()) {
                slot.take();
                true
            } else {
                false
            }
        };
        if gated {
            let mut st = self.gate_state.0.lock().unwrap();
            st.0 = true;
            self.gate_state.1.notify_all();
            while !st.1 {
                st = self.gate_state.1.wait(st).unwrap();
            }
        }
        Ok(self.slots.lock().unwrap().get(&name).cloned())
    }
    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.slots.lock().unwrap().insert(name, value);
        Ok(())
    }
    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        self.slots.lock().unwrap().remove(&name);
        Ok(())
    }
}

struct NoopRedeemListener;
impl P2pRedeemListener for NoopRedeemListener {
    fn on_stage(&self, _stage: P2pRedeemStage) {}
}

#[test]
fn old_registry_loads_unpaused_persists_pause_and_validates_blank_names() {
    let dir = temp_dir();
    // Legacy gateways.json without `paused` AND with a legacy blank-name gateway.
    let legacy_json = json!({
        "gateways": [
            {
                "id": "legacy",
                "name": "",
                "endpoint": "wss://legacy.example/api/ws",
                "auth_token": null,
                "operator_name": "Ana",
                "is_active": true
            },
            {
                "id": "named",
                "name": "Home",
                "endpoint": "wss://home.example/api/ws",
                "auth_token": null,
                "operator_name": "Ana",
                "is_active": false
            }
        ]
    });
    std::fs::write(
        dir.join("gateways.json"),
        serde_json::to_vec_pretty(&legacy_json).unwrap(),
    )
    .unwrap();

    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    let legacy = manager.get_gateway("legacy".into()).unwrap();
    assert!(!legacy.paused, "old registry entries default to unpaused");
    assert_eq!(legacy.name, "", "legacy blank-name record still loads");

    let client = HermesClient::new(manager.clone());
    // Pausing a legacy blank-name gateway must NOT run validate(), and shifts focus to `named`.
    let paused = client.set_gateway_paused("legacy".into(), true).unwrap();
    assert!(paused.paused);
    assert!(!paused.is_active);
    assert_eq!(
        manager.get_active_gateway().map(|g| g.id).as_deref(),
        Some("named")
    );

    // Persists across reopening the registry.
    let reopened = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    assert!(reopened.get_gateway("legacy".into()).unwrap().paused);
    assert_eq!(
        reopened.get_active_gateway().map(|g| g.id).as_deref(),
        Some("named")
    );

    // Resuming the legacy blank-name gateway also works without repairing its name first.
    let reopened_client = HermesClient::new(reopened.clone());
    let resumed = reopened_client
        .set_gateway_paused("legacy".into(), false)
        .unwrap();
    assert!(!resumed.paused);

    // Blank/whitespace server name rejected on add_gateway and update_gateway.
    let mut blank_add = gateway("blank", "wss://b.example/api/ws", None);
    blank_add.name = "   ".into();
    assert!(matches!(
        reopened.add_gateway(blank_add),
        Err(HermesError::InvalidConfig { .. })
    ));

    let mut blank_edit = reopened.get_gateway("named".into()).unwrap();
    blank_edit.name = "".into();
    assert!(matches!(
        reopened.update_gateway(blank_edit),
        Err(HermesError::InvalidConfig { .. })
    ));
}

#[test]
fn d5_focus_handoff_wraps_and_all_paused_keeps_focus() {
    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager.add_gateway(gateway("a", "wss://a.example/api/ws", None)).unwrap();
    manager.add_gateway(gateway("b", "wss://b.example/api/ws", None)).unwrap();
    manager.add_gateway(gateway("c", "wss://c.example/api/ws", None)).unwrap();
    let client = HermesClient::new(manager.clone());

    assert_eq!(manager.get_active_gateway().unwrap().id, "a");

    // Pause focused `a` -> moves to next unpaused `b`.
    client.set_gateway_paused("a".into(), true).unwrap();
    assert_eq!(manager.get_active_gateway().unwrap().id, "b");

    // Pause focused `b` -> moves to `c`.
    client.set_gateway_paused("b".into(), true).unwrap();
    assert_eq!(manager.get_active_gateway().unwrap().id, "c");

    // Resume `a`, then pause focused `c` -> wraps once to `a`.
    client.set_gateway_paused("a".into(), false).unwrap();
    client.set_gateway_paused("c".into(), true).unwrap();
    assert_eq!(manager.get_active_gateway().unwrap().id, "a");

    // Pause last unpaused `a` -> stays focused on `a`.
    client.set_gateway_paused("a".into(), true).unwrap();
    let active = manager.get_active_gateway().unwrap();
    assert_eq!(active.id, "a");
    assert!(active.paused);

    // Explicitly focusing another paused gateway sticks across unrelated updates.
    manager.set_active_gateway("b".into()).unwrap();
    let mut a_edit = manager.get_gateway("a".into()).unwrap();
    a_edit.name = "Renamed A".into();
    a_edit.is_active = false;
    manager.update_gateway(a_edit).unwrap();
    assert_eq!(manager.get_active_gateway().unwrap().id, "b");

    // Removing the focused gateway prefers an unpaused gateway over a paused one.
    client.set_gateway_paused("c".into(), false).unwrap();
    manager.remove_gateway("b".into()).unwrap();
    assert_eq!(manager.get_active_gateway().unwrap().id, "c");
}

#[tokio::test]
async fn stale_editor_save_preserves_pause_and_failed_write_keeps_previous_state() {
    let fake_a = FakeGateway::start(FakeOptions::default()).await;
    let fake_b = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager.add_gateway(gateway("a", &fake_a.endpoint(), Some("t"))).unwrap();
    manager.add_gateway(gateway("b", &fake_b.endpoint(), Some("t"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();

    // Snapshot before pause (stale editor copy with `paused: false`).
    let mut stale = manager.get_gateway("a".into()).unwrap();
    assert!(!stale.paused);
    client.set_gateway_paused("a".into(), true).unwrap();
    assert!(!client.is_connected("a".into()));
    assert_eq!(manager.get_active_gateway().unwrap().id, "b");

    stale.name = "Edited While Paused".into();
    stale.paused = false;
    stale.is_active = false;
    manager.update_gateway(stale).unwrap();
    let after = manager.get_gateway("a".into()).unwrap();
    assert_eq!(after.name, "Edited While Paused");
    assert!(after.paused, "update_gateway must preserve stored paused flag");

    // Force persist() to fail by creating a directory at `gateways.json.tmp`.
    let tmp_blocker = dir.join("gateways.json.tmp");
    std::fs::create_dir(&tmp_blocker).unwrap();
    let err = client.set_gateway_paused("b".into(), true).unwrap_err();
    assert!(matches!(err, HermesError::Storage { .. }), "got {err:?}");
    assert!(!manager.get_gateway("b".into()).unwrap().paused);
    assert_eq!(manager.get_active_gateway().unwrap().id, "b");
    assert!(client.is_connected("b".into()), "failed write must not disconnect b");
    assert!(client.ping("b".into()).await.unwrap());

    std::fs::remove_dir(&tmp_blocker).unwrap();
    client.disconnect_all();
}

#[tokio::test]
async fn pause_disconnects_direct_clears_rest_gates_all_paths_and_resumes_once() {
    let fake_a = FakeGateway::start(FakeOptions::default()).await;
    let fake_b = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager.add_gateway(gateway("a", &fake_a.endpoint(), Some("t"))).unwrap();
    manager.add_gateway(gateway("b", &fake_b.endpoint(), Some("t"))).unwrap();
    let mut ssh = gateway("s", "ws://127.0.0.1:8642/api/ws", None);
    ssh.mode = "ssh".into();
    ssh.ssh_host = Some("example.com".into());
    manager.add_gateway(ssh).unwrap();

    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();
    assert!(client.has_rest_access("a".into()));
    assert!(client.ping("a".into()).await.unwrap());

    // Pause `a` and `s`.
    client.set_gateway_paused("a".into(), true).unwrap();
    client.set_gateway_paused("s".into(), true).unwrap();
    assert_eq!(client.connection_status("a".into()), ConnectionStatus::Disconnected);
    assert!(!client.is_connected("a".into()));
    assert!(!client.has_rest_access("a".into()), "Direct REST target must be cleared on pause");

    let upgrades_a_before = fake_a.with(|s| s.upgrades.len());
    let frames_a_before = fake_a.with(|s| s.frames.len());
    let http_a_before = fake_a.with(|s| s.http.len());

    // D3 error on connect, connect_tunneled, connect_ssh, RPC, REST, and probes.
    assert_paused_err(&client.connect("a".into()).await.unwrap_err());
    assert_paused_err(&client.connect_tunneled("s".into(), 9999, None).await.unwrap_err());
    assert_paused_err(&client.connect_ssh("s".into(), SshAnswers::default()).await.unwrap_err());
    assert_paused_err(&client.ping("a".into()).await.unwrap_err());
    assert_paused_err(&client.cron_jobs("a".into(), "default".into()).await.unwrap_err());
    assert_paused_err(&client.kanban_boards("a".into()).await.unwrap_err());
    assert_paused_err(&client.kanban_board("a".into(), None, None).await.unwrap_err());
    assert_paused_err(&client.kanban_task("a".into(), "t_1".into(), None).await.unwrap_err());
    assert_paused_err(
        &client
            .kanban_create_task(
                "a".into(),
                Some("default".into()),
                hermes_core::kanban::KanbanCreateTask {
                    title: "Paused write".into(),
                    body: None,
                    assignee: None,
                    tenant: None,
                    priority: 0,
                    parent: None,
                    triage: false,
                    idempotency_key: None,
                },
            )
            .await
            .unwrap_err(),
    );
    assert_paused_err(&client.kanban_add_comment("a".into(), "t_1".into(), Some("default".into()), "hi".into()).await.unwrap_err());
    assert_paused_err(&client.kanban_dispatch("a".into(), Some("default".into())).await.unwrap_err());
    assert_paused_err(&client.kanban_delete_task("a".into(), "t_1".into(), Some("default".into())).await.unwrap_err());
    assert_paused_err(&client.fs_stat("a".into(), None, None, "/srv".into(), "/srv/index.html".into()).await.unwrap_err());
    assert_paused_err(&client.fs_read_file("a".into(), None, None, "/srv".into(), "/srv/index.html".into()).await.unwrap_err());
    assert_paused_err(&probe_gateway(manager.get_gateway("a".into()).unwrap(), 2_000).await.unwrap_err());
    let mut stale_unpaused = manager.get_gateway("a".into()).unwrap();
    stale_unpaused.paused = false;
    assert_paused_err(&probe_gateway_in_manager(manager.clone(), stale_unpaused, 2_000).await.unwrap_err());

    // Liveness, foreground, network change, and bot relay skip paused `a`, while `b` works.
    client.app_foregrounded().await;
    client.network_changed().await;
    let pass = client.clone().bot_relay_pass().await;
    assert_eq!(pass.routes, 1, "relay must only include unpaused gateway b");

    assert_eq!(fake_a.with(|s| s.upgrades.len()), upgrades_a_before, "zero reconnects on paused a");
    assert_eq!(fake_a.with(|s| s.frames.len()), frames_a_before, "zero WS frames on paused a");
    assert_eq!(fake_a.with(|s| s.http.len()), http_a_before, "zero HTTP requests on paused a");
    assert!(client.ping("b".into()).await.unwrap(), "unpaused gateway b stays usable");

    // Resume `a` and connect once.
    client.set_gateway_paused("a".into(), false).unwrap();
    client.connect("a".into()).await.unwrap();
    assert_eq!(fake_a.with(|s| s.upgrades.len()), upgrades_a_before + 1);
    assert!(client.ping("a".into()).await.unwrap());
    client.disconnect_all();
}

#[tokio::test]
async fn pause_cancels_inflight_direct_rest_and_probe_while_second_gateway_stays_usable() {
    // Stall server: accepts TCP, reads nothing, never writes a response.
    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_port = stall_listener.local_addr().unwrap().port();
    let _stall_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = stall_listener.accept().await {
            held.push(sock);
        }
    });

    let fake_b = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager
        .add_gateway(gateway("a", &format!("ws://127.0.0.1:{stall_port}/api/ws"), Some("t")))
        .unwrap();
    manager.add_gateway(gateway("b", &fake_b.endpoint(), Some("t"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    client.connect("b".into()).await.unwrap();

    // Start an in-flight probe against stalled `a`, then pause `a`.
    let gw_a = manager.get_gateway("a".into()).unwrap();
    let probe_task = tokio::spawn(probe_gateway_in_manager(manager.clone(), gw_a, 30_000));
    tokio::time::sleep(Duration::from_millis(50)).await;
    client.set_gateway_paused("a".into(), true).unwrap();

    let probe_res = tokio::time::timeout(Duration::from_secs(2), probe_task)
        .await
        .expect("pausing a must cancel in-flight probe promptly")
        .unwrap();
    assert_paused_err(&probe_res.unwrap_err());
    assert!(client.ping("b".into()).await.unwrap(), "gateway b unaffected");

    // In-flight Direct HTTP transfer cancellation + in-flight prompt.submit not replayed on Resume.
    let mut slow_opts = FakeOptions::default();
    slow_opts.prompt_delay_ms = 10_000;
    let fake_c = FakeGateway::start(slow_opts).await;
    // Tiny local proxy in front of fake_c: forwards WS upgrade to fake_c, stalls HTTP `/api/cron/jobs`.
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let fake_c_port = fake_c.port;
    let http_arrived = Arc::new(AtomicBool::new(false));
    let http_arrived_srv = http_arrived.clone();
    let _proxy_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut inbound, _)) = proxy_listener.accept().await {
            let http_arrived_srv = http_arrived_srv.clone();
            let mut peek = [0u8; 256];
            let Ok(n) = inbound.peek(&mut peek).await else { continue };
            let head = String::from_utf8_lossy(&peek[..n]);
            if head.starts_with("GET /api/cron/jobs") {
                http_arrived_srv.store(true, Ordering::SeqCst);
                held.push(inbound);
                continue;
            }
            tokio::spawn(async move {
                if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", fake_c_port)).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut upstream).await;
                }
            });
        }
    });

    manager
        .add_gateway(gateway("c", &format!("ws://127.0.0.1:{proxy_port}/api/ws"), Some("t")))
        .unwrap();
    client.connect("c".into()).await.unwrap();
    let created = client
        .create_session("c".into(), None, hermes_core::CreateSessionOptions::default())
        .await
        .unwrap();

    // Start both a stalled Direct HTTP transfer and a stalled in-flight prompt.submit.
    let c_http = client.clone();
    let http_task = tokio::spawn(async move { c_http.cron_jobs("c".into(), "default".into()).await });
    let c_prompt = client.clone();
    let sid = created.session_id.clone();
    let prompt_task = tokio::spawn(async move {
        c_prompt
            .submit_prompt("c".into(), sid, None, "ambiguous write".into(), vec![])
            .await
    });

    eventually(|| {
        (http_arrived.load(Ordering::SeqCst)
            && !fake_c.requests("prompt.submit").is_empty())
        .then_some(())
    })
    .await
    .expect("both HTTP transfer and prompt.submit in flight");

    // Pause `c`: both in-flight requests must cancel promptly with Connection error.
    client.set_gateway_paused("c".into(), true).unwrap();
    let http_res = tokio::time::timeout(Duration::from_secs(2), http_task)
        .await
        .expect("pausing c must cancel in-flight Direct HTTP transfer")
        .unwrap();
    assert!(matches!(http_res, Err(HermesError::Connection { .. })), "got {http_res:?}");
    let prompt_res = tokio::time::timeout(Duration::from_secs(2), prompt_task)
        .await
        .expect("pausing c must cancel in-flight prompt.submit")
        .unwrap();
    assert!(matches!(prompt_res, Err(HermesError::Connection { .. })), "got {prompt_res:?}");
    assert_paused_err(&client.cron_jobs("c".into(), "default".into()).await.unwrap_err());
    assert!(client.ping("b".into()).await.unwrap(), "gateway b stays usable");

    // Rapid Resume starts one connect and does NOT replay the ambiguous prompt.submit.
    let submits_before = fake_c.requests("prompt.submit").len();
    let upgrades_before = fake_c.with(|s| s.upgrades.len());
    client.set_gateway_paused("c".into(), false).unwrap();
    client.connect("c".into()).await.unwrap();
    assert_eq!(fake_c.with(|s| s.upgrades.len()), upgrades_before + 1);
    assert_eq!(fake_c.requests("prompt.submit").len(), submits_before, "ambiguous write must not replay");
    client.disconnect_all();
}

#[tokio::test]
async fn p2p_pause_sends_paused_reason_gates_probes_and_pending_invite_retry() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    let mock = MockP2p::new(tokio::runtime::Handle::current(), fake.port);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));

    let server_key = "22".repeat(32);
    let seed = [7u8; 32];
    p2p_store
        .write(p2p_device_key_secret_name("p2p-a"), seed.to_vec())
        .unwrap();
    let mut gw_a = gateway("p2p-a", "p2p://22222222", None);
    gw_a.mode = "p2p".into();
    gw_a.p2p_server_key = Some(server_key.clone());
    gw_a.p2p_device_key_id = Some("p2p-a".into());
    gw_a.p2p_bootstrap = Some(vec!["127.0.0.1:49737".into()]);
    manager.add_gateway(gw_a).unwrap();

    client.connect("p2p-a".into()).await.unwrap();
    assert!(client.is_connected("p2p-a".into()));

    // Pause P2P gateway: sends close_gateway with reason `"paused"`.
    client.set_gateway_paused("p2p-a".into(), true).unwrap();
    eventually(|| {
        mock.bridge.closes
            .lock()
            .unwrap()
            .iter()
            .any(|(g, r)| g == "p2p-a" && r.as_deref() == Some("paused"))
            .then_some(())
    })
    .await
    .expect("pausing P2P gateway must send close_gateway reason=paused");

    let opens_before = mock.bridge.opens.lock().unwrap().len();
    assert_paused_err(&client.probe_p2p_gateway("p2p-a".into(), 5_000).await.unwrap_err());
    assert_eq!(mock.bridge.opens.lock().unwrap().len(), opens_before, "paused probe must not open streams");

    // All P2P gateways paused -> app_foregrounded must not wake suspended P2P worklet.
    client.p2p_suspend().await;
    let resumes_before = mock.bridge.resume_count.load(Ordering::SeqCst);
    client.app_foregrounded().await;
    assert_eq!(mock.bridge.resume_count.load(Ordering::SeqCst), resumes_before);

    // Pause mid-probe on an unpaused P2P gateway cancels the synthetic probe id immediately,
    // AND resuming after an all-paused foreground must automatically wake the suspended P2P hub
    // without any manual `p2p_resume()` call (Codex MAJOR 3 / Agy BLOCKER 1).
    client.set_gateway_paused("p2p-a".into(), false).unwrap();
    mock.stall_opens.store(true, Ordering::SeqCst);
    let client_probe = client.clone();
    let probe_task = tokio::spawn(async move {
        client_probe.probe_p2p_gateway("p2p-a".into(), 30_000).await
    });
    eventually(|| {
        mock.bridge.opens
            .lock()
            .unwrap()
            .iter()
            .any(|g| g.starts_with("p2p-probe-"))
            .then_some(())
    })
    .await
    .expect("ephemeral p2p probe opened");
    client.set_gateway_paused("p2p-a".into(), true).unwrap();
    let probe_res = tokio::time::timeout(Duration::from_secs(2), probe_task)
        .await
        .expect("pausing p2p-a must cancel in-flight synthetic probe")
        .unwrap();
    assert_paused_err(&probe_res.unwrap_err());
    mock.stall_opens.store(false, Ordering::SeqCst);

    // Paused pending-invite retry must fail fast with D3 error and open zero streams.
    let (_, invite_code) = encode_invite_code(
        &server_key,
        &[0x33; 32],
        4_102_444_800,
        Some("Office"),
        Some(&["127.0.0.1:49737".to_owned()]),
    )
    .unwrap();
    let parsed = parse_invite_internal(&invite_code).unwrap();
    p2p_store
        .write(p2p_device_key_secret_name("p2p-pending"), [9u8; 32].to_vec())
        .unwrap();
    let mut pending = gateway("p2p-pending", "p2p://22222222", None);
    pending.mode = "p2p".into();
    pending.p2p_server_key = Some(parsed.server_key.clone());
    pending.p2p_device_key_id = Some("p2p-pending".into());
    pending.p2p_pending = true;
    pending.p2p_invite_id = Some(parsed.invite_id.clone());
    pending.paused = true;
    manager.add_gateway(pending).unwrap();

    let opens_before_retry = mock.bridge.opens.lock().unwrap().len();
    let retry_err = client
        .redeem_p2p_invite(
            invite_code.clone(),
            Some("Office".into()),
            "Ana".into(),
            true,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
        .unwrap_err();
    assert_paused_err(&retry_err);
    assert_eq!(mock.bridge.opens.lock().unwrap().len(), opens_before_retry);

    // Pause mid-flight during a pending-invite retry cancels the invite stream with D3 error.
    client.set_gateway_paused("p2p-pending".into(), false).unwrap();
    mock.stall_opens.store(true, Ordering::SeqCst);
    let invite_tag = format!("invite:{}", parsed.invite_id);
    let client_retry = client.clone();
    let retry_task = tokio::spawn(async move {
        client_retry
            .redeem_p2p_invite(
                invite_code,
                Some("Office".into()),
                "Ana".into(),
                true,
                30_000,
                Box::new(NoopRedeemListener),
            )
            .await
    });
    eventually(|| {
        mock.bridge.opens
            .lock()
            .unwrap()
            .iter()
            .any(|g| g == &invite_tag)
            .then_some(())
    })
    .await
    .expect("pending invite retry opened invite stream");
    client.set_gateway_paused("p2p-pending".into(), true).unwrap();
    let inflight_retry_res = tokio::time::timeout(Duration::from_secs(2), retry_task)
        .await
        .expect("pausing p2p-pending must cancel in-flight pending-invite retry")
        .unwrap();
    assert_paused_err(&inflight_retry_res.unwrap_err());
    mock.stall_opens.store(false, Ordering::SeqCst);

    // Resume `p2p-a` -> connects cleanly once.
    client.set_gateway_paused("p2p-a".into(), false).unwrap();
    client.connect("p2p-a".into()).await.unwrap();
    assert!(client.is_connected("p2p-a".into()));
    client.disconnect_all();
}

#[tokio::test]
async fn pause_during_credential_lookup_and_tunnel_resolve_cancels_before_dial() {
    // 1. Direct gateway: pause while `resolve_gateway_credential` is blocked on SecretStore ->
    //    must fail with D3 error and never open a TCP/WS connection after pause returns (Codex BLOCKER 1).
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_secret_store(
        dir.to_string_lossy().into_owned(),
        store.clone(),
    )
    .unwrap();
    let tcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp_listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_srv = accepted.clone();
    let _srv = tokio::spawn(async move {
        while let Ok((_sock, _)) = tcp_listener.accept().await {
            accepted_srv.fetch_add(1, Ordering::SeqCst);
        }
    });
    manager
        .add_gateway(gateway("direct", &format!("ws://127.0.0.1:{port}/api/ws"), Some("secret")))
        .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());

    let _gate = store.arm_read_gate("gateway-token/direct");
    let c = client.clone();
    let connect_task = tokio::spawn(async move { c.connect("direct".into()).await });
    store.wait_for_read_entered().await;
    client.set_gateway_paused("direct".into(), true).unwrap();
    let res = tokio::time::timeout(Duration::from_secs(2), connect_task)
        .await
        .expect("pause during credential lookup must cancel promptly")
        .unwrap();
    drop(_gate);
    assert_paused_err(&res.unwrap_err());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0, "no TCP dial may happen after pause");
    assert_eq!(client.connection_status("direct".into()), ConnectionStatus::Disconnected);

    // 2. Tunneled gateway: pause while control socket identify stalls -> cancels before WS upgrade.
    let stall_ctl = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ctl_port = stall_ctl.local_addr().unwrap().port();
    let ctl_entered = Arc::new(AtomicBool::new(false));
    let ctl_entered_srv = ctl_entered.clone();
    let _ctl_srv = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = stall_ctl.accept().await {
            ctl_entered_srv.store(true, Ordering::SeqCst);
            held.push(sock);
        }
    });
    let mut ssh = gateway("tun", "ws://127.0.0.1:8642/api/ws", None);
    ssh.mode = "ssh".into();
    ssh.ssh_host = Some("example.com".into());
    manager.add_gateway(ssh).unwrap();
    let c2 = client.clone();
    let tun_task = tokio::spawn(async move { c2.connect_tunneled("tun".into(), port, Some(ctl_port)).await });
    eventually(|| ctl_entered.load(Ordering::SeqCst).then_some(())).await.unwrap();
    client.set_gateway_paused("tun".into(), true).unwrap();
    let tun_res = tokio::time::timeout(Duration::from_secs(2), tun_task)
        .await
        .expect("pause during tunneled resolve must cancel promptly")
        .unwrap();
    assert_paused_err(&tun_res.unwrap_err());
    assert_eq!(accepted.load(Ordering::SeqCst), 0, "no WS dial may happen after pause");
    assert_eq!(client.connection_status("tun".into()), ConnectionStatus::Disconnected);
}

#[tokio::test]
async fn pause_during_p2p_seed_read_prevents_open_and_single_close_reason() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    let mock = MockP2p::new(tokio::runtime::Handle::current(), fake.port);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));

    let server_key = "22".repeat(32);
    let slot = p2p_device_key_secret_name("p2p-race");
    p2p_store.write(slot.clone(), [7u8; 32].to_vec()).unwrap();
    let mut gw = gateway("p2p-race", "p2p://22222222", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key);
    gw.p2p_device_key_id = Some("p2p-race".into());
    gw.p2p_bootstrap = Some(vec!["127.0.0.1:49737".into()]);
    manager.add_gateway(gw).unwrap();

    // Pause while `load_device_seed_hex` is blocked: must NOT open a worklet stream after pause (Agy BLOCKER 2).
    let _gate = p2p_store.arm_read_gate(&slot);
    let c = client.clone();
    let dial_task = tokio::spawn(async move { c.connect("p2p-race".into()).await });
    p2p_store.wait_for_read_entered().await;
    client.set_gateway_paused("p2p-race".into(), true).unwrap();
    let dial_res = tokio::time::timeout(Duration::from_secs(2), dial_task)
        .await
        .expect("pause during P2P seed read must cancel promptly")
        .unwrap();
    drop(_gate);
    assert_paused_err(&dial_res.unwrap_err());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        mock.bridge.opens.lock().unwrap().is_empty(),
        "must not send open/keepalive to worklet after pause, got {:?}",
        mock.bridge.opens.lock().unwrap()
    );
    assert_eq!(client.connection_status("p2p-race".into()), ConnectionStatus::Disconnected);

    // Clear gate, resume, connect, then pause -> exactly one close_gateway with reason "paused" (no duplicate endpoint_close; Agy MINOR 10).
    *p2p_store.gate_slot.lock().unwrap() = None;
    client.set_gateway_paused("p2p-race".into(), false).unwrap();
    client.connect("p2p-race".into()).await.unwrap();
    mock.bridge.closes.lock().unwrap().clear();
    client.set_gateway_paused("p2p-race".into(), true).unwrap();
    eventually(|| (!mock.bridge.closes.lock().unwrap().is_empty()).then_some(())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let closes = mock.bridge.closes.lock().unwrap().clone();
    assert_eq!(
        closes,
        vec![("p2p-race".to_owned(), Some("paused".to_owned()))],
        "pausing a connected P2P gateway must send one close_gateway(paused) without endpoint_close"
    );
    client.disconnect_all();
}

#[tokio::test]
async fn pause_during_pending_invite_exchange_cancels_closes_invite_stream_and_preserves_pending() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    let mock = MockP2p::new(tokio::runtime::Handle::current(), fake.port);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));

    // Mock invite server: reads the redemption request line, signals arrival, then waits for release
    // before sending `{"ok": true, "label": "late-device"}`.
    let invite_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let invite_port = invite_listener.local_addr().unwrap().port();
    mock.set_invite_port(Some(invite_port));
    let req_received = Arc::new(AtomicBool::new(false));
    let req_received_srv = req_received.clone();
    let release_reply = Arc::new(tokio::sync::Notify::new());
    let release_reply_srv = release_reply.clone();
    let _invite_srv = tokio::spawn(async move {
        if let Ok((sock, _)) = invite_listener.accept().await {
            let (read_half, mut write_half) = sock.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            let _ = reader.read_line(&mut line).await;
            req_received_srv.store(true, Ordering::SeqCst);
            release_reply_srv.notified().await;
            let _ = write_half.write_all(b"{\"ok\":true,\"label\":\"late-device\"}\n").await;
            let _ = write_half.flush().await;
        }
    });

    let server_key = "44".repeat(32);
    let (_, invite_code) = encode_invite_code(
        &server_key,
        &[0x55; 32],
        4_102_444_800,
        Some("Office"),
        Some(&["127.0.0.1:49737".to_owned()]),
    )
    .unwrap();
    let parsed = parse_invite_internal(&invite_code).unwrap();
    let invite_tag = format!("invite:{}", parsed.invite_id);
    p2p_store
        .write(p2p_device_key_secret_name("p2p-pend"), [9u8; 32].to_vec())
        .unwrap();
    let mut pending = gateway("p2p-pend", "p2p://44444444", None);
    pending.mode = "p2p".into();
    pending.p2p_server_key = Some(parsed.server_key.clone());
    pending.p2p_device_key_id = Some("p2p-pend".into());
    pending.p2p_pending = true;
    pending.p2p_invite_id = Some(parsed.invite_id.clone());
    manager.add_gateway(pending).unwrap();

    let c = client.clone();
    let redeem_task = tokio::spawn(async move {
        c.redeem_p2p_invite(
            invite_code,
            Some("Office".into()),
            "Ana".into(),
            true,
            30_000,
            Box::new(NoopRedeemListener),
        )
        .await
    });
    eventually(|| req_received.load(Ordering::SeqCst).then_some(())).await.unwrap();

    // Pause AFTER request transmission while reply is pending (Codex BLOCKER 2 / Agy MAJOR 7).
    client.set_gateway_paused("p2p-pend".into(), true).unwrap();
    let res = tokio::time::timeout(Duration::from_secs(2), redeem_task)
        .await
        .expect("pause during invite reply exchange must cancel promptly")
        .unwrap();
    release_reply.notify_waiters();
    assert_paused_err(&res.unwrap_err());

    eventually(|| {
        mock.bridge.closes
            .lock()
            .unwrap()
            .iter()
            .any(|(g, r)| g == &invite_tag && r.as_deref() == Some("paused"))
            .then_some(())
    })
    .await
    .expect("pausing pending invite must close invite:<id>-tagged stream");

    let stored = manager.get_gateway("p2p-pend".into()).unwrap();
    assert!(stored.paused, "gateway must stay paused");
    assert!(stored.p2p_pending, "ambiguous paused exchange must preserve pending identity");
    assert_eq!(stored.p2p_invite_id.as_deref(), Some(parsed.invite_id.as_str()));
    assert!(
        p2p_store.read(p2p_device_key_secret_name("p2p-pend")).unwrap().is_some(),
        "device seed must remain intact"
    );
    client.disconnect_all();
}

#[tokio::test]
async fn suspended_p2p_wakes_on_resume_and_new_pairing_after_all_paused_foreground() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    let mock = MockP2p::new(tokio::runtime::Handle::current(), fake.port);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));

    let server_key = "33".repeat(32);
    p2p_store
        .write(p2p_device_key_secret_name("p2p-1"), [3u8; 32].to_vec())
        .unwrap();
    let mut gw = gateway("p2p-1", "p2p://33333333", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-1".into());
    gw.p2p_bootstrap = Some(vec!["127.0.0.1:49737".into()]);
    manager.add_gateway(gw).unwrap();

    // 1. connect -> pause -> suspend -> foreground -> Resume -> connect MUST succeed without manual p2p_resume.
    client.connect("p2p-1".into()).await.unwrap();
    client.set_gateway_paused("p2p-1".into(), true).unwrap();
    client.p2p_suspend().await;
    let resumes_before = mock.bridge.resume_count.load(Ordering::SeqCst);
    client.app_foregrounded().await;
    assert_eq!(mock.bridge.resume_count.load(Ordering::SeqCst), resumes_before, "all-paused foreground keeps P2P asleep");

    client.set_gateway_paused("p2p-1".into(), false).unwrap();
    client.connect("p2p-1".into()).await.expect("resumed P2P gateway must wake hub and connect");
    assert!(client.is_connected("p2p-1".into()));

    // 2. pause -> suspend -> foreground -> pair a NEW P2P gateway MUST also wake hub (Agy BLOCKER 1).
    client.set_gateway_paused("p2p-1".into(), true).unwrap();
    client.p2p_suspend().await;
    client.app_foregrounded().await;

    let invite_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let invite_port = invite_listener.local_addr().unwrap().port();
    mock.set_invite_port(Some(invite_port));
    let _invite_srv = tokio::spawn(async move {
        if let Ok((sock, _)) = invite_listener.accept().await {
            let (read_half, mut write_half) = sock.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            let _ = reader.read_line(&mut line).await;
            let _ = write_half.write_all(b"{\"ok\":true,\"label\":\"fresh-device\"}\n").await;
            let _ = write_half.flush().await;
        }
    });
    let (_, invite_code) = encode_invite_code(
        &server_key,
        &[0x66; 32],
        4_102_444_800,
        Some("NewBox"),
        Some(&["127.0.0.1:49737".to_owned()]),
    )
    .unwrap();
    let outcome = client
        .redeem_p2p_invite(invite_code, Some("NewBox".into()), "Ana".into(), true, 10_000, Box::new(NoopRedeemListener))
        .await
        .expect("pairing a new P2P gateway after all-paused foreground must wake hub");
    assert!(matches!(outcome, P2pRedeemOutcome::Paired { .. }));
    client.disconnect_all();
}

#[tokio::test]
async fn rapid_pause_then_resume_still_cancels_existing_stalled_probe() {
    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_port = stall_listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_srv = accepted.clone();
    let _stall_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = stall_listener.accept().await {
            accepted_srv.store(true, Ordering::SeqCst);
            held.push(sock);
        }
    });

    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    let gw = gateway("stalled", &format!("ws://127.0.0.1:{stall_port}/api/ws"), Some("t"));
    manager.add_gateway(gw.clone()).unwrap();
    let client = HermesClient::new(manager.clone());

    let probe_task = tokio::spawn(probe_gateway_in_manager(manager.clone(), gw, 30_000));
    eventually(|| accepted.load(Ordering::SeqCst).then_some(())).await.unwrap();

    // Coalesced Pause -> Resume back-to-back MUST still cancel the prior probe (Codex MAJOR 4).
    client.set_gateway_paused("stalled".into(), true).unwrap();
    client.set_gateway_paused("stalled".into(), false).unwrap();

    let res = tokio::time::timeout(Duration::from_secs(2), probe_task)
        .await
        .expect("coalesced pause->resume must still cancel pre-existing stalled probe")
        .unwrap();
    assert_paused_err(&res.unwrap_err());
}

#[tokio::test]
async fn redial_preserves_inflight_direct_rest_while_pause_still_cancels_it() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let fake_port = fake.port;
    let http_arrived = Arc::new(AtomicUsize::new(0));
    let http_arrived_srv = http_arrived.clone();
    let release_http = Arc::new(tokio::sync::Notify::new());
    let release_http_srv = release_http.clone();
    let drop_ws = Arc::new(tokio::sync::Notify::new());
    let drop_ws_srv = drop_ws.clone();
    let ws_count = Arc::new(AtomicUsize::new(0));
    let ws_count_srv = ws_count.clone();

    let _proxy = tokio::spawn(async move {
        while let Ok((mut inbound, _)) = proxy_listener.accept().await {
            let http_arrived_srv = http_arrived_srv.clone();
            let release_http_srv = release_http_srv.clone();
            let drop_ws_srv = drop_ws_srv.clone();
            let ws_count_srv = ws_count_srv.clone();
            tokio::spawn(async move {
                let mut peek = [0u8; 256];
                let Ok(n) = inbound.peek(&mut peek).await else { return };
                let head = String::from_utf8_lossy(&peek[..n]);
                if head.starts_with("GET /api/cron/jobs") {
                    http_arrived_srv.fetch_add(1, Ordering::SeqCst);
                    release_http_srv.notified().await;
                    if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", fake_port)).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut upstream).await;
                    }
                    return;
                }
                let idx = ws_count_srv.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", fake_port)).await {
                    if idx == 0 || idx == 1 {
                        tokio::select! {
                            _ = drop_ws_srv.notified() => {}
                            _ = tokio::io::copy_bidirectional(&mut inbound, &mut upstream) => {}
                        }
                    } else {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut upstream).await;
                    }
                }
            });
        }
    });

    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager
        .add_gateway(gateway("d", &format!("ws://127.0.0.1:{proxy_port}/api/ws"), Some("t")))
        .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    client.connect("d".into()).await.unwrap();

    // 1. Start slow REST call, drop WS so core redials, then release REST -> MUST succeed (Claude MAJOR 1).
    let c1 = client.clone();
    let rest_task = tokio::spawn(async move { c1.cron_jobs("d".into(), "default".into()).await });
    eventually(|| (http_arrived.load(Ordering::SeqCst) >= 1).then_some(())).await.unwrap();
    drop_ws.notify_one();
    eventually(|| (ws_count.load(Ordering::SeqCst) >= 2 && client.is_connected("d".into())).then_some(()))
        .await
        .expect("core must redial after WS drop");
    release_http.notify_one();
    let rest_res = tokio::time::timeout(Duration::from_secs(3), rest_task)
        .await
        .expect("REST call should complete after redial")
        .unwrap();
    assert!(rest_res.is_ok(), "redial must not cancel healthy in-flight REST call: {rest_res:?}");

    // 2. Start another slow REST call, trigger another redial, THEN pause -> pause MUST still cancel it.
    let c2 = client.clone();
    let rest_task2 = tokio::spawn(async move { c2.cron_jobs("d".into(), "default".into()).await });
    eventually(|| (http_arrived.load(Ordering::SeqCst) >= 2).then_some(())).await.unwrap();
    drop_ws.notify_one();
    eventually(|| (ws_count.load(Ordering::SeqCst) >= 3 && client.is_connected("d".into())).then_some(()))
        .await
        .expect("core must redial second time");
    client.set_gateway_paused("d".into(), true).unwrap();
    let rest_res2 = tokio::time::timeout(Duration::from_secs(2), rest_task2)
        .await
        .expect("pause must cancel pre-redial in-flight REST call")
        .unwrap();
    assert!(matches!(rest_res2, Err(HermesError::Connection { .. })), "got {rest_res2:?}");
    client.disconnect_all();
}

#[tokio::test]
async fn late_ws_frames_during_close_grace_do_not_emit_events_after_pause() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let send_late = Arc::new(tokio::sync::Notify::new());
    let send_late_srv = send_late.clone();
    let late_sent = Arc::new(AtomicBool::new(false));
    let late_sent_srv = late_sent.clone();
    let _srv = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else { return };
        let Ok(ws) = tokio_tungstenite::accept_async(stream).await else { return };
        let (mut sink, mut source) = ws.split();
        let ready = json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "gateway.ready", "payload": {"heartbeat": false}}});
        let _ = sink.send(Message::Text(ready.to_string())).await;
        // Answer the initial `client.capabilities` frame, then stop polling `source` so the
        // server does not auto-reply to the client's Close frame during CLOSE_GRACE.
        if let Some(Ok(Message::Text(txt))) = source.next().await {
            if let Ok(req) = serde_json::from_str::<Value>(&txt) {
                let resp = json!({"jsonrpc": "2.0", "id": req["id"], "result": {}});
                let _ = sink.send(Message::Text(resp.to_string())).await;
            }
        }
        send_late_srv.notified().await;
        // Send late server events during CLOSE_GRACE (without replying to Close).
        let gw_ev = json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "sessions.changed", "payload": {}}});
        let req = json!({"jsonrpc": "2.0", "id": "srv-1", "method": "approval", "params": {"session_id": "s1", "command": "rm -rf"}});
        let _ = sink.send(Message::Text(gw_ev.to_string())).await;
        let _ = sink.send(Message::Text(req.to_string())).await;
        late_sent_srv.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(500)).await;
    });

    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager
        .add_gateway(gateway("late", &format!("ws://127.0.0.1:{port}/api/ws"), None))
        .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    let recorder = Arc::new(Recorder::default());
    client.set_listener(Box::new(Listener(recorder.clone())));
    client.connect("late".into()).await.unwrap();

    client.set_gateway_paused("late".into(), true).unwrap();
    let count_after_pause = recorder.all().len();
    send_late.notify_one();
    eventually(|| late_sent.load(Ordering::SeqCst).then_some(())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let post_pause: Vec<Heard> = recorder.all().into_iter().skip(count_after_pause).collect();
    assert!(
        post_pause.is_empty(),
        "late WS frames during CLOSE_GRACE must emit zero events after pause, got {post_pause:?}"
    );
    client.disconnect_all();
}

#[tokio::test]
async fn stale_editor_save_cannot_refocus_paused_gateway() {
    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager.add_gateway(gateway("a", "wss://a.example/api/ws", None)).unwrap();
    manager.add_gateway(gateway("b", "wss://b.example/api/ws", None)).unwrap();
    let client = HermesClient::new(manager.clone());

    assert_eq!(manager.get_active_gateway().unwrap().id, "a");
    // Editor opened while `a` was active (`is_active == true`), then user paused `a` (D5 moves focus to `b`).
    let mut stale_editor_copy = manager.get_gateway("a".into()).unwrap();
    assert!(stale_editor_copy.is_active);
    client.set_gateway_paused("a".into(), true).unwrap();
    assert_eq!(manager.get_active_gateway().unwrap().id, "b");

    // Saving the editor with stale `is_active: true` must NOT refocus paused `a` (Claude MAJOR 2).
    stale_editor_copy.name = "Renamed A".into();
    manager.update_gateway(stale_editor_copy).unwrap();
    assert_eq!(
        manager.get_active_gateway().unwrap().id,
        "b",
        "saving stale editor copy after pausing must preserve D5 focus on b"
    );
    assert!(manager.get_gateway("a".into()).unwrap().paused);
}

#[tokio::test]
async fn paused_sender_preserves_relay_pin_across_foreground_and_delivers_on_resume() {
    let a = FakeGateway::start(FakeOptions::default()).await;
    let b = FakeGateway::start(FakeOptions::default()).await;
    let manager = MultiGatewayManager::in_memory();
    manager.add_gateway(gateway("a", &a.endpoint(), Some("tkt"))).unwrap();
    manager.add_gateway(gateway("b", &b.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(pause_test_policy());
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();

    b.with(|s| s.relay.outcome = "runtime_unavailable".into());
    a.with(|s| s.relay_enqueue("env-pause-1", "default", "b", "work", "retry after resume"));
    assert_eq!(client.clone().bot_relay_pass().await.waiting, 1);

    // Pause `a`, foreground, and run a relay pass -> pin must be preserved (Agy MINOR 9), never dispatched while paused.
    client.set_gateway_paused("a".into(), true).unwrap();
    b.with(|s| s.relay.outcome = "settled".into());
    client.app_foregrounded().await;
    let paused_pass = client.clone().bot_relay_pass().await;
    assert_eq!(b.with(|s| s.relay.admissions), 0);
    assert_eq!(paused_pass.waiting, 1, "pausing a gateway must preserve relay pins across pause/resume");

    // Resume and reconnect `a`: pinned envelope delivers once.
    client.set_gateway_paused("a".into(), false).unwrap();
    client.connect("a".into()).await.unwrap();
    let resumed_pass = client.clone().bot_relay_pass().await;
    assert_eq!(resumed_pass.delivered, 1);
    assert_eq!(resumed_pass.waiting, 0);
    client.disconnect_all();
}

#[tokio::test]
async fn stale_p2p_dial_cancellation_must_not_close_resumed_connection() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        temp_dir().to_string_lossy().into_owned(),
        store.clone(),
    )
    .unwrap();
    store
        .write(p2p_device_key_secret_name("a"), [7u8; 32].to_vec())
        .unwrap();
    let mut gw = gateway("a", "p2p://22222222", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some("22".repeat(32));
    gw.p2p_device_key_id = Some("a".into());
    gw.p2p_bootstrap = Some(vec!["127.0.0.1:49737".into()]);
    manager.add_gateway(gw).unwrap();
    let client = HermesClient::new(manager);
    client.set_connection_policy(pause_test_policy());
    let mock = MockP2p::new(tokio::runtime::Handle::current(), fake.port);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));
    mock.stall_opens.store(true, Ordering::SeqCst);

    // Stall dial A -> Pause -> Resume -> B connects and pings -> A processes its cancellation -> B still pings OK.
    let mut old = Box::pin(client.connect("a".into()));
    tokio::select! {
        r = &mut old => panic!("old dial finished unexpectedly: {r:?}"),
        _ = async {
            eventually(|| (!mock.bridge.opens.lock().unwrap().is_empty()).then_some(()))
                .await
                .unwrap();
        } => {}
    }
    client.set_gateway_paused("a".into(), true).unwrap();
    client.set_gateway_paused("a".into(), false).unwrap();
    mock.stall_opens.store(false, Ordering::SeqCst);
    client.connect("a".into()).await.unwrap();
    assert!(client.ping("a".into()).await.unwrap());

    let closes_before = mock.bridge.closes.lock().unwrap().len();
    let result = old.await;
    assert_paused_err(&result.unwrap_err());
    let closes_after = mock.bridge.closes.lock().unwrap().len();
    let ping_after = client.ping("a".into()).await;
    client.disconnect_all();
    assert_eq!(
        closes_after, closes_before,
        "stale dial cancellation must not close the resumed gateway; ping={ping_after:?}"
    );
    assert!(ping_after.is_ok(), "resumed connection was broken: {ping_after:?}");
}

#[tokio::test]
async fn ordinary_mid_dial_disconnect_must_not_send_paused_close_reason() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        temp_dir().to_string_lossy().into_owned(),
        store.clone(),
    )
    .unwrap();
    store
        .write(p2p_device_key_secret_name("p2p-a"), [7u8; 32].to_vec())
        .unwrap();
    let mut gw = gateway("p2p-a", "p2p://22222222", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some("22".repeat(32));
    gw.p2p_device_key_id = Some("p2p-a".into());
    gw.p2p_bootstrap = Some(vec!["127.0.0.1:49737".into()]);
    manager.add_gateway(gw).unwrap();
    let client = HermesClient::new(manager);
    client.set_connection_policy(pause_test_policy());
    let mock = MockP2p::new(tokio::runtime::Handle::current(), fake.port);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));
    mock.stall_opens.store(true, Ordering::SeqCst);

    let c = client.clone();
    let dial = tokio::spawn(async move { c.connect("p2p-a".into()).await });
    eventually(|| (!mock.bridge.opens.lock().unwrap().is_empty()).then_some(()))
        .await
        .unwrap();
    client.disconnect("p2p-a".into());
    let res = tokio::time::timeout(Duration::from_secs(2), dial)
        .await
        .expect("disconnect mid-dial must complete promptly")
        .unwrap();
    assert!(res.is_err());
    let closes = mock.bridge.closes.lock().unwrap().clone();
    assert_eq!(
        closes,
        vec![("p2p-a".to_owned(), Some("disconnect".to_owned()))],
        "ordinary mid-dial disconnect must not emit a bogus paused close reason"
    );
}

#[tokio::test]
async fn pause_then_remove_must_cancel_stalled_probe() {
    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_port = stall_listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_srv = accepted.clone();
    let _stall_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = stall_listener.accept().await {
            accepted_srv.store(true, Ordering::SeqCst);
            held.push(sock);
        }
    });

    let dir = temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    let gw = gateway("stalled", &format!("ws://127.0.0.1:{stall_port}/api/ws"), Some("t"));
    manager.add_gateway(gw.clone()).unwrap();
    let client = HermesClient::new(manager.clone());

    let probe_task = tokio::spawn(probe_gateway_in_manager(manager.clone(), gw, 30_000));
    eventually(|| accepted.load(Ordering::SeqCst).then_some(())).await.unwrap();

    // Coalesced Pause -> Delete must still cancel the pre-existing stalled probe even after pruning.
    client.set_gateway_paused("stalled".into(), true).unwrap();
    manager.remove_gateway("stalled".into()).unwrap();

    let res = tokio::time::timeout(Duration::from_secs(2), probe_task)
        .await
        .expect("coalesced pause->remove must still cancel pre-existing stalled probe")
        .unwrap();
    assert_paused_err(&res.unwrap_err());
}

#[tokio::test]
async fn pause_then_remove_must_not_let_old_probe_finish_network_exchange() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = proxy.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicBool::new(false));
    let entered = accepted.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let fake_port = fake.port;
    let proxy_task = tokio::spawn(async move {
        let (mut inbound, _) = proxy.accept().await.unwrap();
        entered.store(true, Ordering::SeqCst);
        gate.notified().await;
        let mut upstream = TcpStream::connect(("127.0.0.1", fake_port)).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut upstream).await;
    });

    let manager = MultiGatewayManager::new(temp_dir().to_string_lossy().into_owned()).unwrap();
    let gw = gateway("stalled", &format!("ws://127.0.0.1:{port}/api/ws"), Some("t"));
    manager.add_gateway(gw.clone()).unwrap();
    let client = HermesClient::new(manager.clone());

    let mut probe = Box::pin(probe_gateway_in_manager(manager.clone(), gw, 10_000));
    tokio::select! {
        r = &mut probe => panic!("unexpected early probe completion: {r:?}"),
        _ = async { eventually(|| accepted.load(Ordering::SeqCst).then_some(())).await.unwrap(); } => {}
    }

    client.set_gateway_paused("stalled".into(), true).unwrap();
    manager.remove_gateway("stalled".into()).unwrap();
    release.notify_one();

    let result = tokio::time::timeout(Duration::from_secs(5), probe)
        .await
        .expect("old probe was not cancelled by Pause + Delete");
    proxy_task.abort();
    assert_paused_err(&result.expect_err("cancelled probe completed WS handshake and ping after Pause + Delete"));
    assert!(
        fake.with(|s| s.frames.is_empty()),
        "cancelled probe must not send post-delete WS frames, got {:?}",
        fake.with(|s| s.frames.clone())
    );
}

#[tokio::test]
async fn rapid_pause_resume_immediate_redeem_does_not_join_doomed_task() {
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());

    let invite_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let invite_port = invite_listener.local_addr().unwrap().port();
    let _invite_srv = tokio::spawn(async move {
        while let Ok((stream, _)) = invite_listener.accept().await {
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                let _ = reader.read_line(&mut line).await;
                let _ = write_half.write_all(b"{\"ok\":true,\"label\":\"ResumedBox\"}\n").await;
                let _ = write_half.shutdown().await;
            });
        }
    });

    let mock = MockP2p::new(tokio::runtime::Handle::current(), invite_port);
    mock.set_invite_port(Some(invite_port));
    mock.stall_opens.store(true, Ordering::SeqCst);
    client.set_p2p_transport(Arc::new(MockP2pHandle(mock.clone())));

    let server_key = "66".repeat(32);
    let (_, invite_code) = encode_invite_code(
        &server_key,
        &[0x77; 32],
        4_102_444_800,
        Some("Office"),
        Some(&["127.0.0.1:49737".to_owned()]),
    )
    .unwrap();
    let parsed = parse_invite_internal(&invite_code).unwrap();
    let invite_tag = format!("invite:{}", parsed.invite_id);
    p2p_store
        .write(p2p_device_key_secret_name("p2p-pend"), [11u8; 32].to_vec())
        .unwrap();
    let mut pending = gateway("p2p-pend", "p2p://66666666", None);
    pending.mode = "p2p".into();
    pending.p2p_server_key = Some(parsed.server_key.clone());
    pending.p2p_device_key_id = Some("p2p-pend".into());
    pending.p2p_pending = true;
    pending.p2p_invite_id = Some(parsed.invite_id.clone());
    manager.add_gateway(pending).unwrap();

    // Start pre-pause retry A and let it stall on opening the invite stream.
    let c_old = client.clone();
    let code_old = invite_code.clone();
    let old_task = tokio::spawn(async move {
        c_old
            .redeem_p2p_invite(
                code_old,
                Some("Office".into()),
                "Ana".into(),
                true,
                30_000,
                Box::new(NoopRedeemListener),
            )
            .await
    });
    eventually(|| {
        mock.bridge
            .opens
            .lock()
            .unwrap()
            .iter()
            .any(|g| g == &invite_tag)
            .then_some(())
    })
    .await
    .expect("pre-pause retry opened invite stream");

    // Pause -> Resume -> IMMEDIATE redeem_p2p_invite (before detached task A is polled to drop its
    // InFlightGuard). The resumed call must start fresh instead of joining doomed task A.
    client.set_gateway_paused("p2p-pend".into(), true).unwrap();
    client.set_gateway_paused("p2p-pend".into(), false).unwrap();
    mock.stall_opens.store(false, Ordering::SeqCst);

    let resumed = tokio::time::timeout(
        Duration::from_secs(5),
        client.redeem_p2p_invite(
            invite_code,
            Some("Office".into()),
            "Ana".into(),
            true,
            10_000,
            Box::new(NoopRedeemListener),
        ),
    )
    .await
    .expect("resumed redeem must complete promptly")
    .expect("resumed redeem must not join doomed pre-pause task and fail as paused");
    assert!(
        matches!(resumed, P2pRedeemOutcome::Paired { ref gateway } if !gateway.p2p_pending && gateway.p2p_label.as_deref() == Some("ResumedBox")),
        "expected Paired outcome, got {resumed:?}"
    );

    let old_res = tokio::time::timeout(Duration::from_secs(2), old_task)
        .await
        .expect("old pre-pause redeem must cancel promptly")
        .unwrap();
    assert_paused_err(&old_res.unwrap_err());
}
