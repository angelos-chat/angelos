//! Cross-repo E2E helper binary: bridges `P2pTransport` over raw binary stdin/stdout IPC frames
//! directly to `p2p-worklet`, parses an invite code produced by standalone `hermes-p2p` (or
//! legacy `hermes/lib/p2p.py`) via the real Rust `parse_p2p_invite`, and redeems it via the real
//! Rust `HermesClient::redeem_p2p_invite`.
//!
//! Usage:
//!   p2p_stdio_redeem <invite_code> <config_dir> <out_json_path>

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use hermes_core::p2p::crypto::hex_encode;
use hermes_core::p2p::p2p_device_key_secret_name;
use hermes_core::{
    parse_p2p_invite, HermesClient, MultiGatewayManager, P2pInboundSink, P2pRedeemListener,
    P2pRedeemOutcome, P2pRedeemStage, P2pTransport, P2pTransportError, SecretStore,
    SecretStoreError,
};
use serde_json::json;

#[derive(Default)]
struct MemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemorySecretStore {
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        self.slots.lock().unwrap().get(name).cloned()
    }
}

impl SecretStore for MemorySecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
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

struct StdioP2pTransport {
    sink: Mutex<Option<Arc<P2pInboundSink>>>,
    started: Mutex<bool>,
    stdout_lock: Mutex<()>,
}

impl StdioP2pTransport {
    fn new() -> Self {
        Self {
            sink: Mutex::new(None),
            started: Mutex::new(false),
            stdout_lock: Mutex::new(()),
        }
    }
}

impl P2pTransport for StdioP2pTransport {
    fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
        *self.sink.lock().unwrap() = Some(sink);
    }

    fn ensure_started(&self) -> Result<u64, P2pTransportError> {
        let mut started = self.started.lock().unwrap();
        if !*started {
            *started = true;
            let sink = self.sink.lock().unwrap().clone().ok_or(P2pTransportError::Closed)?;
            std::thread::spawn(move || {
                let mut stdin = std::io::stdin().lock();
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(0) => {
                            sink.on_worklet_closed(1, Some("stdin EOF".into()));
                            break;
                        }
                        Ok(n) => {
                            sink.on_ipc_bytes(1, buf[..n].to_vec());
                        }
                        Err(e) => {
                            sink.on_worklet_closed(1, Some(e.to_string()));
                            break;
                        }
                    }
                }
            });
        }
        Ok(1)
    }

    fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
        if generation != 1 {
            return Err(P2pTransportError::StaleGeneration);
        }
        let _guard = self.stdout_lock.lock().unwrap();
        let mut out = std::io::stdout().lock();
        out.write_all(&data).map_err(|_| P2pTransportError::Closed)?;
        out.flush().map_err(|_| P2pTransportError::Closed)?;
        Ok(())
    }

    fn terminate(&self, _generation: u64) {}
    fn suspend(&self) {}
    fn resume(&self) {}
    fn shutdown(&self) {}
}

struct StageRecorder(Arc<Mutex<Vec<String>>>);

impl P2pRedeemListener for StageRecorder {
    fn on_stage(&self, stage: P2pRedeemStage) {
        self.0.lock().unwrap().push(format!("{stage:?}"));
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: {} <invite_code> <config_dir> <out_json_path>", args[0]);
        std::process::exit(2);
    }
    let invite_code = args[1].clone();
    let config_dir = args[2].clone();
    let out_json_path = args[3].clone();

    let preview = match parse_p2p_invite(invite_code.clone()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("parse_p2p_invite failed ({}): {}", e.kind().as_str(), e.message());
            std::process::exit(1);
        }
    };

    let key_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(config_dir, key_store.clone())
        .expect("manager init");
    let client = HermesClient::new(manager.clone());
    client.set_p2p_transport(Arc::new(StdioP2pTransport::new()));

    let stages = Arc::new(Mutex::new(Vec::new()));
    let outcome = match client
        .redeem_p2p_invite(
            invite_code,
            None,
            "CrossRepoOperator".into(),
            true,
            15_000,
            Box::new(StageRecorder(stages.clone())),
        )
        .await
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("redeem_p2p_invite failed: {e}");
            std::process::exit(1);
        }
    };

    let (status, gw) = match outcome {
        P2pRedeemOutcome::Paired { gateway } => ("paired", gateway),
        P2pRedeemOutcome::Pending { gateway, message } => {
            eprintln!("unexpected pending outcome: {message}");
            ("pending", gateway)
        }
    };

    let key_id = gw.p2p_device_key_id.clone().expect("p2p_device_key_id");
    let seed = key_store
        .get(&p2p_device_key_secret_name(&key_id))
        .expect("persisted device seed");
    let summary = json!({
        "status": status,
        "stages": *stages.lock().unwrap(),
        "preview": {
            "version": preview.version,
            "invite_id": preview.invite_id,
            "server_key": preview.server_key,
            "listener_key": preview.listener_key,
            "name_hint": preview.name_hint,
            "bootstrap": preview.bootstrap,
        },
        "gateway": {
            "id": gw.id,
            "name": gw.name,
            "mode": gw.mode,
            "p2p_server_key": gw.p2p_server_key,
            "p2p_device_key_id": gw.p2p_device_key_id,
            "p2p_device_public_key": gw.p2p_device_public_key,
            "p2p_label": gw.p2p_label,
            "p2p_pending": gw.p2p_pending,
            "p2p_bootstrap": gw.p2p_bootstrap,
        },
        "device_seed_hex": hex_encode(&seed),
    });
    std::fs::write(&out_json_path, serde_json::to_vec_pretty(&summary).unwrap())
        .expect("write out json");
}
