//! Shared test support: the contract validator, a fake canonical gateway, and a recording listener.

#![allow(dead_code)]

pub mod contract;
pub mod control;
pub mod fake;
pub mod p2p_mock;
pub mod tls;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hermes_core::{
    ConnectionPolicy, ConnectionStatus, GatewayConfig, GatewayListener, HermesClient, MultiGatewayManager, SessionEvent,
};

pub use fake::{eventually, FakeGateway, FakeOptions};

/// What the core told the app, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    State(String, ConnectionStatus),
    Session(String, String, SessionEvent),
    Gateway(String, String),
}

#[derive(Default)]
pub struct Recorder(pub Mutex<Vec<Heard>>);

impl Recorder {
    pub fn all(&self) -> Vec<Heard> {
        self.0.lock().unwrap().clone()
    }

    /// Session events of (gateway, session), in order.
    pub fn session(&self, gateway: &str, sid: &str) -> Vec<SessionEvent> {
        self.all()
            .into_iter()
            .filter_map(|h| match h {
                Heard::Session(g, s, e) if g == gateway && s == sid => Some(e),
                _ => None,
            })
            .collect()
    }

    /// Concatenated `MessageDelta` text of (gateway, session).
    pub fn text(&self, gateway: &str, sid: &str) -> String {
        self.session(gateway, sid)
            .into_iter()
            .filter_map(|e| match e {
                SessionEvent::MessageDelta { text } => Some(text),
                _ => None,
            })
            .collect()
    }

    pub fn states(&self, gateway: &str) -> Vec<ConnectionStatus> {
        self.all()
            .into_iter()
            .filter_map(|h| match h {
                Heard::State(g, s) if g == gateway => Some(s),
                _ => None,
            })
            .collect()
    }

    pub async fn wait(&self, what: &str, pred: impl Fn(&[Heard]) -> bool) -> Vec<Heard> {
        eventually(|| {
            let all = self.all();
            pred(&all).then_some(all)
        })
        .await
        .unwrap_or_else(|| panic!("timed out waiting for {what}; heard {:#?}", self.all()))
    }
}

pub struct Listener(pub Arc<Recorder>);

impl GatewayListener for Listener {
    fn on_connection_state(&self, gateway_id: String, status: ConnectionStatus) {
        self.0 .0.lock().unwrap().push(Heard::State(gateway_id, status));
    }
    fn on_session_event(&self, gateway_id: String, session_id: String, event: SessionEvent) {
        self.0 .0.lock().unwrap().push(Heard::Session(gateway_id, session_id, event));
    }
    fn on_gateway_event(&self, gateway_id: String, event_type: String, _payload_json: String) {
        self.0 .0.lock().unwrap().push(Heard::Gateway(gateway_id, event_type));
    }
}

pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hermes-core-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn gateway(id: &str, endpoint: &str, token: Option<&str>) -> GatewayConfig {
    GatewayConfig {
        id: id.into(),
        name: id.to_uppercase(),
        endpoint: endpoint.into(),
        auth_token: token.map(Into::into),
        operator_name: "Ana".into(),
        is_active: false,
        mode: "remote".into(),
        ssh_host: None,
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

/// Fast timings for tests: quick heartbeat and reconnect ladder.
pub fn fast_policy() -> ConnectionPolicy {
    ConnectionPolicy {
        request_timeout_ms: 2_000,
        prompt_submit_timeout_ms: 2_000,
        heartbeat_interval_ms: 50,
        heartbeat_deadline_ms: 200,
        reconnect_base_ms: 20,
        reconnect_cap_ms: 100,
        stable_open_ms: 5_000,
        ready_timeout_ms: 1_000,
        replay_timeout_ms: 1_000,
        auto_reconnect: true,
    }
}

/// A client over a fresh registry holding `gateways`, with a recording listener.
pub fn client_with(gateways: &[GatewayConfig]) -> (Arc<HermesClient>, Arc<Recorder>) {
    let manager = MultiGatewayManager::new(temp_dir().to_string_lossy().into_owned()).unwrap();
    for g in gateways {
        manager.add_gateway(g.clone()).unwrap();
    }
    let client = HermesClient::new(manager);
    client.set_connection_policy(fast_policy());
    let recorder = Arc::new(Recorder::default());
    client.set_listener(Box::new(Listener(recorder.clone())));
    (client, recorder)
}

/// A fake gateway plus a client connected to it as gateway `g1`.
pub async fn connected(options: FakeOptions) -> (FakeGateway, Arc<HermesClient>, Arc<Recorder>) {
    let fake = FakeGateway::start(options).await;
    let (client, recorder) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt"))]);
    client.connect("g1".into()).await.unwrap();
    (fake, client, recorder)
}
