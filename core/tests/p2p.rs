//! P2P core integration tests: Appendix A golden vectors, key-store isolation (N7),
//! binary IPC framing & credit-based flow control, worklet generation fencing,
//! invite redemption (paired / definite reject / pre-send failure / ambiguous pending recovery),
//! P2P WebSocket + REST keep-alive pooling + probe + profile import restriction + localhost preview.

mod support;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hermes_core::p2p::crypto::{
    base64url_encode_nopad, hex_decode_lower_fixed, hex_encode, sha256,
};
use hermes_core::p2p::framing::{
    encode_control, encode_eof, encode_frame, encode_reset, encode_window_update, FrameDecoder,
    FrameType, INITIAL_STREAM_WINDOW, MAX_FRAME_PAYLOAD, WINDOW_REFILL_THRESHOLD,
};
use hermes_core::p2p::invite::{encode_invite_code, parse_invite_internal};
use hermes_core::p2p::p2p_device_key_secret_name;
use hermes_core::{
    parse_p2p_invite, resolve_preview_target, ConnectionPolicy, ConnectionStatus,
    HermesClient, HermesError, MultiGatewayManager, P2pInboundSink, P2pRedeemListener,
    P2pRedeemOutcome, P2pRedeemStage, P2pTransport, P2pTransportError, PreviewTarget, SecretStore,
    SecretStoreError,
};
use serde_json::{json, Value};
use support::{gateway, temp_dir, FakeGateway, FakeOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

// MARK: - In-memory SecretStore

#[derive(Default)]
struct MemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemorySecretStore {
    fn contains(&self, name: &str) -> bool {
        self.slots.lock().unwrap().contains_key(name)
    }
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        self.slots.lock().unwrap().get(name).cloned()
    }
    fn count(&self) -> usize {
        self.slots.lock().unwrap().len()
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

struct RecordingRedeemListener {
    stages: Arc<Mutex<Vec<P2pRedeemStage>>>,
}

impl P2pRedeemListener for RecordingRedeemListener {
    fn on_stage(&self, stage: P2pRedeemStage) {
        self.stages.lock().unwrap().push(stage);
    }
}

// MARK: - Golden vectors (Appendix A)

const EXPECTED_VECTORS_SHA256: &str =
    "86d579a9b80e53f45044371e75d48ca54b94db979078ed8abbae18cb1781c6a1";

fn local_vectors_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("p2p-invite-vectors.json")
}

fn read_env_present(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(val) => Ok(Some(val)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!(
            "{name} is set but is not valid UTF-8 (unset it to skip cross-repo vector checks)"
        )),
    }
}

/// Resolve the canonical `p2p-invite-vectors.json` path from `$HERMES_P2P_REPO` (preferred)
/// or deprecated `$HERMES_REPO`. Any explicitly present variable (even empty or whitespace-only)
/// must resolve to a valid checkout or returns `Err` (never skips, never falls back).
/// Returns `Ok(None)` only when both variables are absent.
fn resolve_canonical_vectors_path(
    hermes_p2p_repo: Option<&str>,
    hermes_repo: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    if let Some(raw) = hermes_p2p_repo {
        let dir = raw.trim();
        if dir.is_empty() {
            return Err(
                "HERMES_P2P_REPO is set but empty/whitespace-only (unset it to skip cross-repo vector checks)"
                    .to_owned(),
            );
        }
        let candidate = Path::new(dir).join("test").join("p2p-invite-vectors.json");
        if !candidate.is_file() {
            return Err(format!(
                "HERMES_P2P_REPO is set ({dir}) but {} does not exist or is not a regular file",
                candidate.display()
            ));
        }
        return Ok(Some(candidate));
    }
    if let Some(raw) = hermes_repo {
        let dir = raw.trim();
        if dir.is_empty() {
            return Err(
                "HERMES_REPO is set but empty/whitespace-only (unset it to skip cross-repo vector checks)"
                    .to_owned(),
            );
        }
        let candidate = Path::new(dir)
            .join("p2p-sidecar")
            .join("test")
            .join("p2p-invite-vectors.json");
        if !candidate.is_file() {
            return Err(format!(
                "HERMES_REPO is set ({dir}) but {} does not exist or is not a regular file",
                candidate.display()
            ));
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

#[test]
fn invite_golden_vectors_match_byte_for_byte() {
    let p2p_repo = read_env_present("HERMES_P2P_REPO").unwrap_or_else(|e| panic!("{e}"));
    let legacy_repo = read_env_present("HERMES_REPO").unwrap_or_else(|e| panic!("{e}"));
    let canonical = resolve_canonical_vectors_path(p2p_repo.as_deref(), legacy_repo.as_deref())
        .unwrap_or_else(|e| panic!("{e}"));
    let raw = match canonical {
        Some(path) => std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read canonical vectors {}: {e}", path.display())),
        None => include_str!("fixtures/p2p-invite-vectors.json").to_owned(),
    };
    let doc: Value = serde_json::from_str(&raw).expect("valid vectors JSON");
    assert_eq!(doc["version"].as_u64(), Some(1));
    assert_eq!(doc["prefix"].as_str(), Some("hermes-p2p-v1:"));
    assert_eq!(doc["salt"].as_str(), Some("hermes-p2p-invite-v1"));

    // 1. Valid vectors (decode + canonical re-encode parity)
    let valid = doc["valid"].as_array().unwrap();
    assert_eq!(valid.len(), 3);
    for v in valid {
        let name = v["name"].as_str().unwrap();
        let input = &v["input"];
        let expected = &v["expected"];
        let code = expected["code"].as_str().unwrap();

        let parsed = parse_invite_internal(code)
            .unwrap_or_else(|e| panic!("vector {name} failed to parse: {e:?}"));
        assert_eq!(parsed.version, input["v"].as_u64().unwrap() as u32, "{name}: v");
        assert_eq!(parsed.server_key, input["s"].as_str().unwrap(), "{name}: s");
        assert_eq!(
            base64url_encode_nopad(&parsed.secret_t[..]),
            input["t_b64u"].as_str().unwrap(),
            "{name}: t_b64u"
        );
        assert_eq!(parsed.expires_at, input["e"].as_u64().unwrap(), "{name}: e");
        assert_eq!(
            parsed.name_hint.as_deref(),
            input.get("n").and_then(Value::as_str),
            "{name}: n"
        );
        let exp_b: Option<Vec<String>> = input.get("b").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .map(|x| x.as_str().unwrap().to_owned())
                .collect()
        });
        assert_eq!(parsed.bootstrap, exp_b, "{name}: b");
        assert_eq!(
            hex_encode(&parsed.listener_seed[..]),
            expected["listener_seed_hex"].as_str().unwrap(),
            "{name}: listener_seed_hex"
        );
        assert_eq!(
            parsed.listener_key,
            expected["listener_public_key_hex"].as_str().unwrap(),
            "{name}: listener_public_key_hex"
        );
        assert_eq!(
            hex_encode(&parsed.auth[..]),
            expected["auth_hex"].as_str().unwrap(),
            "{name}: auth_hex"
        );
        assert_eq!(
            &*parsed.auth_b64u(),
            expected["auth_b64u"].as_str().unwrap(),
            "{name}: auth_b64u"
        );
        assert_eq!(
            parsed.auth_sha256,
            expected["auth_sha256_hex"].as_str().unwrap(),
            "{name}: auth_sha256_hex"
        );
        assert_eq!(parsed.invite_id, expected["id"].as_str().unwrap(), "{name}: id");

        // Verify encoder produces byte-for-byte identical JSON and code.
        let t = hex_decode_lower_fixed::<32>(input["t_hex"].as_str().unwrap()).unwrap();
        let (enc_json, enc_code) = encode_invite_code(
            input["s"].as_str().unwrap(),
            &t,
            input["e"].as_u64().unwrap(),
            input.get("n").and_then(Value::as_str),
            exp_b.as_deref(),
        )
        .unwrap();
        assert_eq!(
            enc_json,
            expected["payload_json"].as_str().unwrap(),
            "{name}: compact JSON"
        );
        assert_eq!(enc_code, code, "{name}: encoded code");

        // Verify FFI preview returns metadata without leaking secrets.
        let preview = parse_p2p_invite(code.to_owned()).unwrap();
        assert_eq!(preview.invite_id, parsed.invite_id);
        assert_eq!(preview.server_key, parsed.server_key);
        assert_eq!(preview.listener_key, parsed.listener_key);
    }

    // 2. Decode-only valid vectors (whitespace wraps, unknown optional fields ignored)
    let decode_only = doc["decode_only_valid"].as_array().unwrap();
    assert_eq!(decode_only.len(), 2);
    for v in decode_only {
        let name = v["name"].as_str().unwrap();
        let code = v["code"].as_str().unwrap();
        let expected = &v["expected"];
        let parsed = parse_invite_internal(code)
            .unwrap_or_else(|e| panic!("decode-only vector {name} failed to parse: {e:?}"));
        assert_eq!(parsed.version, expected["v"].as_u64().unwrap() as u32, "{name}: v");
        assert_eq!(parsed.server_key, expected["s"].as_str().unwrap(), "{name}: s");
        assert_eq!(
            base64url_encode_nopad(&parsed.secret_t[..]),
            expected["t_b64u"].as_str().unwrap(),
            "{name}: t_b64u"
        );
        assert_eq!(parsed.expires_at, expected["e"].as_u64().unwrap(), "{name}: e");
        assert_eq!(
            parsed.name_hint.as_deref(),
            expected.get("n").and_then(Value::as_str),
            "{name}: n"
        );
        let exp_b: Option<Vec<String>> = expected.get("b").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .map(|x| x.as_str().unwrap().to_owned())
                .collect()
        });
        assert_eq!(parsed.bootstrap, exp_b, "{name}: b");
        assert_eq!(
            hex_encode(&parsed.listener_seed[..]),
            expected["listener_seed_hex"].as_str().unwrap(),
            "{name}: listener_seed_hex"
        );
        assert_eq!(
            parsed.listener_key,
            expected["listener_public_key_hex"].as_str().unwrap(),
            "{name}: listener_public_key_hex"
        );
        assert_eq!(
            &*parsed.auth_b64u(),
            expected["auth_b64u"].as_str().unwrap(),
            "{name}: auth_b64u"
        );
        assert_eq!(
            parsed.auth_sha256,
            expected["auth_sha256_hex"].as_str().unwrap(),
            "{name}: auth_sha256_hex"
        );
        assert_eq!(parsed.invite_id, expected["id"].as_str().unwrap(), "{name}: id");
    }

    // 3. Invalid vectors (every one must match Hermes canonical error codes exactly)
    let invalid = doc["invalid"].as_array().unwrap();
    assert!(!invalid.is_empty());
    for inv in invalid {
        let name = inv["name"].as_str().unwrap();
        let code = inv["code"].as_str().unwrap();
        let want_class = inv["error"].as_str().unwrap();
        let err = parse_invite_internal(code)
            .expect_err(&format!("invalid vector {name} unexpectedly succeeded"));
        assert_eq!(
            err.kind().as_str(),
            want_class,
            "vector {name}: expected {want_class}, got {} ({})",
            err.kind().as_str(),
            err.message()
        );
    }
}

#[test]
fn invite_vectors_file_matches_pinned_sha256_and_canonical_copy_when_set() {
    let local_bytes =
        std::fs::read(local_vectors_path()).expect("read local p2p-invite-vectors.json");
    assert_eq!(
        local_bytes.as_slice(),
        include_bytes!("fixtures/p2p-invite-vectors.json"),
        "embedded and on-disk p2p-invite-vectors.json must match"
    );
    let local_sha = hex_encode(&sha256(&local_bytes));
    assert_eq!(
        local_sha, EXPECTED_VECTORS_SHA256,
        "core/tests/fixtures/p2p-invite-vectors.json sha256 drifted"
    );

    let p2p_repo = read_env_present("HERMES_P2P_REPO").unwrap_or_else(|e| panic!("{e}"));
    let legacy_repo = read_env_present("HERMES_REPO").unwrap_or_else(|e| panic!("{e}"));
    let Some(canonical_path) =
        resolve_canonical_vectors_path(p2p_repo.as_deref(), legacy_repo.as_deref())
            .unwrap_or_else(|e| panic!("{e}"))
    else {
        return;
    };

    let canonical_bytes = std::fs::read(&canonical_path)
        .unwrap_or_else(|e| panic!("read canonical vectors {}: {e}", canonical_path.display()));
    assert_eq!(
        local_bytes,
        canonical_bytes,
        "core/tests/fixtures/p2p-invite-vectors.json drifted from {}",
        canonical_path.display()
    );
    assert_eq!(
        hex_encode(&sha256(&canonical_bytes)),
        EXPECTED_VECTORS_SHA256,
        "canonical vectors {} sha256 drifted",
        canonical_path.display()
    );
}

#[test]
fn resolve_canonical_vectors_path_prefers_hermes_p2p_repo_and_fails_on_invalid() {
    let scratch = temp_dir();

    // Neither env var present -> Ok(None).
    assert_eq!(resolve_canonical_vectors_path(None, None).unwrap(), None);

    // Present empty or whitespace-only env vars -> Err (never skip).
    assert!(resolve_canonical_vectors_path(Some(""), None).is_err());
    assert!(resolve_canonical_vectors_path(Some("   "), None).is_err());
    assert!(resolve_canonical_vectors_path(None, Some("")).is_err());
    assert!(resolve_canonical_vectors_path(None, Some("   ")).is_err());
    assert!(resolve_canonical_vectors_path(Some("   "), Some("")).is_err());

    // Explicitly set invalid HERMES_P2P_REPO or HERMES_REPO -> Err.
    let missing = scratch.join("does-not-exist");
    assert!(resolve_canonical_vectors_path(Some(missing.to_str().unwrap()), None).is_err());
    assert!(resolve_canonical_vectors_path(None, Some(missing.to_str().unwrap())).is_err());

    // Valid standalone layout under HERMES_P2P_REPO.
    let standalone = scratch.join("hermes-p2p");
    std::fs::create_dir_all(standalone.join("test")).unwrap();
    let standalone_vec = standalone.join("test").join("p2p-invite-vectors.json");
    std::fs::write(&standalone_vec, "{}\n").unwrap();

    // Valid legacy layout under HERMES_REPO.
    let legacy = scratch.join("hermes");
    std::fs::create_dir_all(legacy.join("p2p-sidecar").join("test")).unwrap();
    let legacy_vec = legacy
        .join("p2p-sidecar")
        .join("test")
        .join("p2p-invite-vectors.json");
    std::fs::write(&legacy_vec, "{}\n").unwrap();

    // HERMES_P2P_REPO alone.
    assert_eq!(
        resolve_canonical_vectors_path(Some(standalone.to_str().unwrap()), None).unwrap(),
        Some(standalone_vec.clone())
    );
    // Legacy HERMES_REPO alone.
    assert_eq!(
        resolve_canonical_vectors_path(None, Some(legacy.to_str().unwrap())).unwrap(),
        Some(legacy_vec)
    );
    // Both set -> prefers HERMES_P2P_REPO.
    assert_eq!(
        resolve_canonical_vectors_path(
            Some(standalone.to_str().unwrap()),
            Some(legacy.to_str().unwrap()),
        )
        .unwrap(),
        Some(standalone_vec)
    );
    // Blank or invalid HERMES_P2P_REPO with valid HERMES_REPO -> still Err (never silently falls back).
    assert!(resolve_canonical_vectors_path(Some(""), Some(legacy.to_str().unwrap())).is_err());
    assert!(resolve_canonical_vectors_path(Some("   "), Some(legacy.to_str().unwrap())).is_err());
    assert!(
        resolve_canonical_vectors_path(
            Some(legacy.to_str().unwrap()),
            Some(legacy.to_str().unwrap()),
        )
        .is_err()
    );
}

// MARK: - N7: P2P key-store isolation from token migration

#[test]
fn p2p_key_store_never_migrates_or_strips_gateway_tokens() {
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());

    // Pre-existing remote gateway with plaintext token in gateways.json (macOS behaviour).
    let m1 = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    let mut remote = gateway("direct-1", "wss://gw.example/api/ws", Some("plain-tok"));
    remote.is_active = true;
    m1.add_gateway(remote).unwrap();

    // Reopen with ONLY a P2P key store (macOS KeychainP2pKeyStore).
    let m2 = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    // Add a P2P gateway (triggers persist/mutate!).
    let mut p2p_gw = gateway("p2p-1", "", None);
    p2p_gw.mode = "p2p".into();
    p2p_gw.p2p_server_key = Some("a".repeat(64));
    p2p_gw.p2p_device_key_id = Some("p2p-1".into());
    p2p_gw.p2p_device_public_key = Some("b".repeat(64));
    p2p_gw.p2p_label = Some("MacBook".into());
    p2p_store.write(p2p_device_key_secret_name("p2p-1"), vec![7u8; 32]).unwrap();
    m2.add_gateway(p2p_gw).unwrap();

    // Direct gateway's token MUST still be in gateways.json and NOT moved to p2p_store!
    assert!(!p2p_store.contains("gateway-token/direct-1"));
    assert_eq!(p2p_store.count(), 1);
    let raw_json = std::fs::read_to_string(dir.join("gateways.json")).unwrap();
    assert!(raw_json.contains("plain-tok"), "direct gateway token must remain untouched in gateways.json");
    assert_eq!(
        m2.get_gateway("direct-1".into()).unwrap().auth_token.as_deref(),
        Some("plain-tok")
    );

    // Removing the P2P gateway deletes `p2p-key/p2p-1` from p2p_store.
    m2.remove_gateway("p2p-1".into()).unwrap();
    assert!(!p2p_store.contains(&p2p_device_key_secret_name("p2p-1")));
    assert_eq!(p2p_store.count(), 0);
}

// MARK: - In-process Fake P2P Transport (bridges IPC frames <-> FakeGateway TCP or invite responder)

#[derive(Clone)]
enum InviteBehavior {
    Accept { expected_auth_b64u: String, expected_server: String, label: String },
    Reject { error: String },
    DropAfterRead,
    DialError { code: String, message: String },
}

struct MockP2pTransport {
    bridge: Arc<support::p2p_mock::MockP2pBridge>,
    gateway_port: u16,
    server_key: String,
    listener_key: Mutex<Option<String>>,
    invite_behavior: Mutex<Option<InviteBehavior>>,
    server_dial_error: Mutex<Option<(String, String)>>,
    server_dial_retry_after: Mutex<Option<u64>>,
    streams_opened_for_server: AtomicU32,
}

impl MockP2pTransport {
    fn new(runtime: tokio::runtime::Handle, gateway_port: u16, server_key: String) -> Arc<Self> {
        Arc::new(Self {
            bridge: support::p2p_mock::MockP2pBridge::new(runtime),
            gateway_port,
            server_key,
            listener_key: Mutex::new(None),
            invite_behavior: Mutex::new(None),
            server_dial_error: Mutex::new(None),
            server_dial_retry_after: Mutex::new(None),
            streams_opened_for_server: AtomicU32::new(0),
        })
    }

    fn set_invite(&self, listener_key: String, behavior: InviteBehavior) {
        *self.listener_key.lock().unwrap() = Some(listener_key);
        *self.invite_behavior.lock().unwrap() = Some(behavior);
    }

    fn set_server_dial_error(&self, err: Option<(String, String)>) {
        *self.server_dial_error.lock().unwrap() = err;
    }

    fn set_server_dial_retry_after(&self, ms: Option<u64>) {
        *self.server_dial_retry_after.lock().unwrap() = ms;
    }

    fn crash_current_worklet(&self) {
        self.bridge.crash_current_worklet();
    }

    fn handle_open(self: &Arc<Self>, gen: u64, msg: &Value) {
        let req_id = msg["req_id"].as_u64().unwrap();
        let stream_id = msg["stream_id"].as_u64().unwrap() as u32;
        let target_key = msg["target_key"].as_str().unwrap_or("").to_owned();

        // Check if this targets the invite listener.
        let is_invite = self.listener_key.lock().unwrap().as_deref() == Some(target_key.as_str());
        if is_invite {
            let behavior = self.invite_behavior.lock().unwrap().clone();
            match behavior {
                Some(InviteBehavior::DialError { code, message }) => {
                    let reply = encode_control(&json!({
                        "op": "open_error",
                        "req_id": req_id,
                        "stream_id": stream_id,
                        "code": code,
                        "message": message,
                    }))
                    .unwrap();
                    self.bridge.emit(gen, reply);
                    return;
                }
                Some(b) => {
                    let mut rx = self.bridge.register_stream(stream_id);
                    let opened = encode_control(&json!({
                        "op": "opened",
                        "req_id": req_id,
                        "stream_id": stream_id,
                        "remote_key": target_key,
                    }))
                    .unwrap();
                    self.bridge.emit(gen, opened);
                    let bridge = self.bridge.clone();
                    self.bridge.rt.spawn(async move {
                        let mut buf = Vec::new();
                        while let Some(item) = rx.recv().await {
                            match item {
                                Some(bytes) => {
                                    buf.extend_from_slice(&bytes);
                                    if buf.contains(&b'\n') {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                        let line = String::from_utf8_lossy(&buf);
                        let parsed: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                        match b {
                            InviteBehavior::Accept {
                                expected_auth_b64u,
                                expected_server,
                                label,
                            } => {
                                let ok = parsed["v"] == 1
                                    && parsed["s"] == expected_server
                                    && parsed["auth"] == expected_auth_b64u;
                                let resp = if ok {
                                    format!("{}\n", json!({"ok": true, "label": label}))
                                } else {
                                    format!("{}\n", json!({"ok": false, "error": "invalid"}))
                                };
                                bridge.emit(gen, encode_frame(FrameType::Data, stream_id, resp.as_bytes()).unwrap());
                                bridge.emit(gen, encode_eof(stream_id).unwrap());
                            }
                            InviteBehavior::Reject { error } => {
                                let resp = format!("{}\n", json!({"ok": false, "error": error}));
                                bridge.emit(gen, encode_frame(FrameType::Data, stream_id, resp.as_bytes()).unwrap());
                                bridge.emit(gen, encode_eof(stream_id).unwrap());
                            }
                            InviteBehavior::DropAfterRead => {
                                bridge.emit(gen, encode_reset(stream_id, "network drop").unwrap());
                            }
                            InviteBehavior::DialError { .. } => unreachable!(),
                        }
                    });
                    return;
                }
                None => {}
            }
        }

        // Main server dial
        if target_key != self.server_key {
            let reply = encode_control(&json!({
                "op": "open_error",
                "req_id": req_id,
                "stream_id": stream_id,
                "code": "PEER_NOT_FOUND",
                "message": "unknown peer",
            }))
            .unwrap();
            self.bridge.emit(gen, reply);
            return;
        }
        if let Some((code, message)) = self.server_dial_error.lock().unwrap().clone() {
            let mut body = json!({
                "op": "open_error",
                "req_id": req_id,
                "stream_id": stream_id,
                "code": code,
                "message": message,
            });
            if let Some(ms) = *self.server_dial_retry_after.lock().unwrap() {
                body["retry_after_ms"] = json!(ms);
            }
            self.bridge.emit(gen, encode_control(&body).unwrap());
            return;
        }

        self.streams_opened_for_server.fetch_add(1, Ordering::SeqCst);
        self.bridge
            .spawn_tcp_stream(gen, req_id, stream_id, target_key, self.gateway_port, true);
    }
}

struct MockTransportHandle(Arc<MockP2pTransport>);

impl P2pTransport for MockTransportHandle {
    fn attach_sink(&self, sink: Arc<P2pInboundSink>) { self.0.bridge.attach_sink(sink); }
    fn ensure_started(&self) -> Result<u64, P2pTransportError> { self.0.bridge.ensure_started() }
    fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
        self.0.bridge.send_ipc(generation, data, |g, m| self.0.handle_open(g, m))
    }
    fn terminate(&self, generation: u64) { self.0.bridge.terminate(generation); }
    fn suspend(&self) { self.0.bridge.suspend(); }
    fn resume(&self) { self.0.bridge.resume(); }
    fn shutdown(&self) { self.0.bridge.shutdown(); }
}

// MARK: - Full P2P redeem + connect + REST keep-alive + probe + restrictions

#[tokio::test]
async fn p2p_redeem_connect_rest_keepalive_probe_and_restrictions() {
    // FakeGateway with no token requirement (simulating sidecar-injected tickets upstream).
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());

    let server_key = "11".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let secret_t = [0x42u8; 32];
    let (_json, code) = encode_invite_code(
        &server_key,
        &secret_t,
        1_893_456_000,
        Some("Office Mac"),
        Some(&["127.0.0.1:49737".to_owned()]),
    )
    .unwrap();
    let parsed = parse_invite_internal(&code).unwrap();

    // 1. Definite rejection deletes provisional device key and adds no gateway.
    mock.set_invite(
        parsed.listener_key.clone(),
        InviteBehavior::Reject { error: "used".into() },
    );
    let stages = Arc::new(Mutex::new(Vec::new()));
    let err = client
        .redeem_p2p_invite(
            code.clone(),
            None,
            "Ana".into(),
            true,
            5_000,
            Box::new(RecordingRedeemListener { stages: stages.clone() }),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HermesError::Refused { ref reason, .. } if reason == "invite_used"), "{err:?}");
    assert_eq!(p2p_store.count(), 0, "provisional device seed must be deleted on definite reject");
    assert!(manager.list_gateways().is_empty());

    // 2. Pre-send PEER_NOT_FOUND deletes provisional device key and gives honest taxonomy.
    mock.set_invite(
        parsed.listener_key.clone(),
        InviteBehavior::DialError { code: "PEER_NOT_FOUND".into(), message: "not found".into() },
    );
    let err = client
        .redeem_p2p_invite(
            code.clone(),
            None,
            "Ana".into(),
            true,
            5_000,
            Box::new(RecordingRedeemListener { stages: stages.clone() }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("expired") && err.to_string().contains("UDP"), "{err}");
    assert_eq!(p2p_store.count(), 0);

    // 3. Successful redemption persists device seed & gateway config with p2p_pending = false.
    mock.set_invite(
        parsed.listener_key.clone(),
        InviteBehavior::Accept {
            expected_auth_b64u: parsed.auth_b64u().to_string(),
            expected_server: server_key.clone(),
            label: "MacBook-Ana".into(),
        },
    );
    stages.lock().unwrap().clear();
    let outcome = client
        .redeem_p2p_invite(
            code.clone(),
            None,
            "Ana".into(),
            true,
            5_000,
            Box::new(RecordingRedeemListener { stages: stages.clone() }),
        )
        .await
        .unwrap();
    let gw = match outcome {
        P2pRedeemOutcome::Paired { gateway } => gateway,
        other => panic!("expected Paired, got {other:?}"),
    };
    assert_eq!(gw.mode, "p2p");
    assert_eq!(gw.name, "Office Mac");
    assert_eq!(gw.p2p_label.as_deref(), Some("MacBook-Ana"));
    assert_eq!(gw.p2p_server_key.as_deref(), Some(server_key.as_str()));
    assert!(!gw.p2p_pending);
    let key_id = gw.p2p_device_key_id.clone().unwrap();
    assert!(p2p_store.contains(&p2p_device_key_secret_name(&key_id)));
    assert_eq!(
        *stages.lock().unwrap(),
        vec![
            P2pRedeemStage::CreatingIdentity,
            P2pRedeemStage::Connecting,
            P2pRedeemStage::Redeeming,
            P2pRedeemStage::Saving,
        ]
    );

    // 4. Connect P2P gateway: WS offers `hermes-gateway-v1` ONLY (no ticket), REST works with keep-alive pooling.
    client.connect(gw.id.clone()).await.unwrap();
    assert!(client.is_connected(gw.id.clone()));
    assert!(client.has_rest_access(gw.id.clone()));
    let (proto_hdr, path) = fake.with(|s| s.upgrades.last().cloned()).unwrap();
    assert_eq!(proto_hdr.as_deref(), Some("hermes-gateway-v1"));
    assert_eq!(path, "/api/ws");
    assert!(client.ping(gw.id.clone()).await.unwrap());

    // REST calls succeed over P2P (FakeGateway sends Connection: close; dedicated keep-alive test below).
    let _ = client.http_get_json(gw.id.clone(), "/api/profiles".into(), None).await.unwrap();
    let _ = client.http_get_json(gw.id.clone(), "/api/profiles".into(), None).await.unwrap();
    let _ = client.http_get_json(gw.id.clone(), "/api/profiles".into(), None).await.unwrap();

    // codex #3: Core session ring correlates stream_open_start with fixed stream-kind enum (invite/ws/http).
    let kind_export = client.p2p_debug_log_export("macos 0.1.0 (170)".into()).await;
    assert!(
        kind_export.lines().any(|l| l.contains("stream_open_start") && l.contains("kind=ws")),
        "WS connect must emit stream_open_start with kind=ws (codex #3):\n{kind_export}"
    );
    assert!(
        kind_export.lines().any(|l| l.contains("stream_open_start") && l.contains("kind=http")),
        "REST HTTP request must emit stream_open_start with kind=http (codex #3):\n{kind_export}"
    );
    assert!(
        kind_export.lines().any(|l| l.contains("stream_open_start") && l.contains("kind=invite")),
        "Invite redemption must emit stream_open_start with kind=invite (codex #3):\n{kind_export}"
    );

    // 5. Real upstream ticket restrictions stay: profile_import refused with non-SSH-only wording.
    let err = client
        .profile_import(gw.id.clone(), "/tmp/p.tar.gz".into(), None)
        .await
        .unwrap_err();
    match err {
        HermesError::Unavailable { message } => {
            assert!(message.contains("hermes profile import /tmp/p.tar.gz"), "{message}");
            assert!(!message.contains("over an SSH connection"), "SSH-only wording should be fixed: {message}");
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }

    // 6. Localhost preview on P2P always forwards through the gateway (never loads local loopback directly),
    //    even if runs_on_this_mac is true.
    let mut p2p_local = gw.clone();
    p2p_local.runs_on_this_mac = true;
    assert!(matches!(
        resolve_preview_target("http://localhost:5173/".into(), None, p2p_local),
        PreviewTarget::Web { forward_port: Some(5173), .. }
    ));

    // 7. probe_p2p_gateway works through the real transport without disconnecting live connection.
    let ms = client.probe_p2p_gateway(gw.id.clone(), 5_000).await.unwrap();
    assert!(ms < 5_000);
    assert!(client.is_connected(gw.id.clone()));

    // 8. Suspend & resume lifecycle calls through IPC and transport.
    client.p2p_suspend().await;
    assert_eq!(mock.bridge.suspend_count.load(Ordering::SeqCst), 1);
    client.app_foregrounded().await;
    assert_eq!(mock.bridge.resume_count.load(Ordering::SeqCst), 1);

    client.disconnect_all();
}

#[tokio::test]
async fn ambiguous_redeem_saves_pending_gateway_and_clears_pending_on_connect() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());

    let server_key = "22".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let secret_t = [0x99u8; 32];
    let (_json, code) = encode_invite_code(&server_key, &secret_t, 1_893_456_000, Some("Home"), None).unwrap();
    let parsed = parse_invite_internal(&code).unwrap();

    // Server drops connection after receiving the redemption request -> ambiguous outcome!
    mock.set_invite(parsed.listener_key.clone(), InviteBehavior::DropAfterRead);
    let stages = Arc::new(Mutex::new(Vec::new()));
    let outcome = client
        .redeem_p2p_invite(
            code,
            None,
            "Ana".into(),
            true,
            5_000,
            Box::new(RecordingRedeemListener { stages }),
        )
        .await
        .unwrap();
    let gw = match outcome {
        P2pRedeemOutcome::Pending { gateway, .. } => gateway,
        other => panic!("expected Pending, got {other:?}"),
    };
    assert!(gw.p2p_pending);
    let key_id = gw.p2p_device_key_id.clone().unwrap();
    let seed_before = p2p_store.get(&p2p_device_key_secret_name(&key_id)).unwrap();
    assert_eq!(seed_before.len(), 32);

    // Connecting to main server with that exact identity succeeds and clears p2p_pending!
    client.connect(gw.id.clone()).await.unwrap();
    let updated = manager.get_gateway(gw.id.clone()).unwrap();
    assert!(!updated.p2p_pending, "p2p_pending must clear after connecting to main server");
    assert_eq!(
        p2p_store.get(&p2p_device_key_secret_name(&key_id)).unwrap(),
        seed_before,
        "must reuse the same persisted device seed"
    );
    client.disconnect_all();
}

#[tokio::test]
async fn p2p_worklet_crash_fences_generation_and_slows_reconnect_on_peer_reject() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    let mut policy = ConnectionPolicy::default();
    policy.reconnect_base_ms = 20;
    policy.reconnect_cap_ms = 100;
    policy.stable_open_ms = 10;
    client.set_connection_policy(policy);

    let server_key = "33".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-crash", "", None);
    gw.mode = "p2p".into();
    gw.is_active = true;
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-crash".into());
    gw.p2p_device_public_key = Some("44".repeat(32));
    p2p_store.write(p2p_device_key_secret_name("p2p-crash"), vec![0x55; 32]).unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    // Record status updates to verify slowed reconnect delay on PEER_CONNECTION_FAILED.
    let statuses = Arc::new(Mutex::new(Vec::<ConnectionStatus>::new()));
    struct StatusRec(Arc<Mutex<Vec<ConnectionStatus>>>);
    impl hermes_core::GatewayListener for StatusRec {
        fn on_connection_state(&self, _id: String, status: ConnectionStatus) {
            self.0.lock().unwrap().push(status);
        }
        fn on_session_event(&self, _id: String, _sid: String, _ev: hermes_core::SessionEvent) {}
        fn on_gateway_event(&self, _id: String, _t: String, _p: String) {}
    }
    client.set_listener(Box::new(StatusRec(statuses.clone())));

    client.connect(gw.id.clone()).await.unwrap();
    assert!(client.is_connected(gw.id.clone()));

    // Now simulate peer rejection on next dial, and crash the worklet!
    mock.set_server_dial_error(Some((
        "PEER_CONNECTION_FAILED".into(),
        "Noise handshake rejected".into(),
    )));
    mock.crash_current_worklet();

    // Persistent PEER_CONNECTION_FAILED paces at policy.reconnect_cap_ms (100 ms) without a generic 15 s floor.
    let mut paced_count = 0usize;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let list = statuses.lock().unwrap();
        assert!(
            !list.iter().any(|s| matches!(s, ConnectionStatus::Reconnecting { delay_ms, .. } if *delay_ms >= 15_000)),
            "PEER_CONNECTION_FAILED must not apply a generic 15 s floor; saw {list:?}"
        );
        paced_count = list
            .iter()
            .filter(|s| matches!(s, ConnectionStatus::Reconnecting { delay_ms, .. } if *delay_ms == 100))
            .count();
        if paced_count >= 2 {
            break;
        }
    }
    assert!(
        paced_count >= 2,
        "persistent PEER_CONNECTION_FAILED must pace at policy.reconnect_cap_ms (100 ms); saw {:?}",
        statuses.lock().unwrap()
    );
    client.disconnect_all();
}

#[tokio::test]
async fn p2p_stream_flow_control_blocks_at_window_and_resumes_on_window_update() {
    // Directly exercise P2pHub + P2pStream window exhaustion & refill.
    let hub = hermes_core::p2p::P2pHub::new();

    struct FlowTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        received_bytes: AtomicU32,
        last_stream_id: AtomicU32,
    }
    impl P2pTransport for FlowTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let ready = encode_control(&json!({"op": "ready", "proto": 1})).unwrap();
            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(1, ready);
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            let sid = msg["stream_id"].as_u64().unwrap() as u32;
                            self.last_stream_id.store(sid, Ordering::SeqCst);
                            let opened = encode_control(&json!({
                                "op": "opened",
                                "req_id": msg["req_id"],
                                "stream_id": sid,
                            }))
                            .unwrap();
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(gen, opened);
                        }
                    }
                    FrameType::Data => {
                        assert!(f.payload.len() <= MAX_FRAME_PAYLOAD);
                        self.received_bytes
                            .fetch_add(f.payload.len() as u32, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let transport = Arc::new(FlowTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        received_bytes: AtomicU32::new(0),
        last_stream_id: AtomicU32::new(0),
    });
    hub.set_transport(transport.clone());

    let mut stream = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(5), false)
        .await
        .unwrap();

    // Write INITIAL_STREAM_WINDOW + 1024 bytes: must stall after INITIAL_STREAM_WINDOW until WINDOW_UPDATE!
    let big = vec![0xABu8; (INITIAL_STREAM_WINDOW as usize) + 1024];
    let write_task = tokio::spawn(async move {
        stream.write_all(&big).await.unwrap();
        stream.shutdown().await.unwrap();
    });

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        transport.received_bytes.load(Ordering::SeqCst),
        INITIAL_STREAM_WINDOW,
        "sender must pause at 256 KiB credit exhaustion"
    );
    assert!(!write_task.is_finished());

    // Grant 64 KiB refill -> writer finishes!
    let sid = transport.last_stream_id.load(Ordering::SeqCst);
    transport
        .sink
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .on_ipc_bytes(1, encode_window_update(sid, WINDOW_REFILL_THRESHOLD).unwrap());

    tokio::time::timeout(Duration::from_secs(2), write_task)
        .await
        .expect("writer resumes on WINDOW_UPDATE")
        .unwrap();
    assert_eq!(
        transport.received_bytes.load(Ordering::SeqCst),
        INITIAL_STREAM_WINDOW + 1024
    );
    let _ = base64url_encode_nopad(&[1, 2, 3]);
}

#[tokio::test]
async fn p2p_rest_pools_keepalive_streams_when_peer_supports_keepalive() {
    use tokio::net::TcpListener;

    // Minimal HTTP/1.1 server that speaks keep-alive on REST and proxies WS upgrades to FakeGateway.
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let fake_port = fake.port;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let accepted_conns = Arc::new(AtomicU32::new(0));
    let accepted_clone = accepted_conns.clone();
    tokio::spawn(async move {
        while let Ok((mut client_sock, _)) = listener.accept().await {
            accepted_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = client_sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let hdr_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let head = String::from_utf8_lossy(&buf[..hdr_end]).into_owned();
                    if head.to_ascii_lowercase().contains("upgrade: websocket") {
                        // Forward WebSocket upgrade transparently to FakeGateway.
                        let Ok(mut up) = TcpStream::connect(("127.0.0.1", fake_port)).await else { return };
                        let _ = up.write_all(&buf).await;
                        let _ = tokio::io::copy_bidirectional(&mut client_sock, &mut up).await;
                        return;
                    }
                    buf.drain(..hdr_end);
                    let body = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                        body.len()
                    );
                    if client_sock.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });

    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    let server_key = "55".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), proxy_port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-ka", "", None);
    gw.mode = "p2p".into();
    gw.is_active = true;
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-ka".into());
    gw.p2p_device_public_key = Some("66".repeat(32));
    p2p_store.write(p2p_device_key_secret_name("p2p-ka"), vec![0x77; 32]).unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    client.connect(gw.id.clone()).await.unwrap();
    let streams_before = mock.streams_opened_for_server.load(Ordering::SeqCst);
    for _ in 0..5 {
        let v = client.http_get_json(gw.id.clone(), "/api/profiles".into(), None).await.unwrap();
        assert_eq!(v, r#"{"ok":true}"#);
    }
    let streams_after = mock.streams_opened_for_server.load(Ordering::SeqCst);
    assert_eq!(
        streams_after - streams_before,
        1,
        "5 sequential REST calls must reuse 1 pooled keep-alive P2P stream"
    );
    client.disconnect_all();
}

#[test]
fn parse_p2p_invite_at_evaluates_expiry_at_explicit_timestamp() {
    let server_key = "11".repeat(32);
    let secret = [0x22u8; 32];
    let (_, code) = encode_invite_code(
        &server_key,
        &secret,
        1_800_000_000,
        Some("Studio"),
        None,
    )
    .unwrap();
    let fresh = hermes_core::parse_p2p_invite_at(code.clone(), 1_799_999_900).unwrap();
    assert!(!fresh.likely_expired);
    assert_eq!(fresh.expires_at, 1_800_000_000);
    assert_eq!(fresh.name_hint.as_deref(), Some("Studio"));

    // Within 60 s clock-skew tolerance: still not likely_expired.
    let tolerance = hermes_core::parse_p2p_invite_at(code.clone(), 1_800_000_060).unwrap();
    assert!(!tolerance.likely_expired);

    // Past 60 s clock-skew tolerance: likely_expired == true.
    let expired = hermes_core::parse_p2p_invite_at(code, 1_800_000_061).unwrap();
    assert!(expired.likely_expired);
}

#[tokio::test]
async fn immediate_retry_after_definite_refusal_does_not_observe_stale_dedupe_entry() {
    let server_key = "aa".repeat(32);
    let secret = [0x33u8; 32];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (_, code) = encode_invite_code(
        &server_key,
        &secret,
        now + 600,
        Some("RetryBox"),
        None,
    )
    .unwrap();
    let parsed = parse_invite_internal(&code).unwrap();
    let expected_auth_b64u = hermes_core::p2p::crypto::base64url_encode_nopad(&*parsed.auth);

    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store,
    )
    .unwrap();
    let client = HermesClient::new(manager);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), 1, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    // First attempt gets a definite "busy" refusal; immediate second attempt (no sleep!) flips to
    // success and MUST run a fresh redemption rather than reading the finished refusal channel.
    mock.set_invite(
        parsed.listener_key.clone(),
        InviteBehavior::Reject { error: "busy".into() },
    );
    let first = client
        .redeem_p2p_invite(
            code.clone(),
            None,
            "Victor".into(),
            true,
            5_000,
            Box::new(RecordingRedeemListener { stages: Arc::new(Mutex::new(Vec::new())) }),
        )
        .await;
    assert!(
        matches!(first, Err(HermesError::Refused { ref reason, .. }) if reason == "invite_busy"),
        "expected invite_busy, got {first:?}"
    );

    mock.set_invite(
        parsed.listener_key.clone(),
        InviteBehavior::Accept {
            expected_auth_b64u,
            expected_server: server_key,
            label: "RetryBox".into(),
        },
    );
    let second = client
        .redeem_p2p_invite(
            code,
            None,
            "Victor".into(),
            true,
            5_000,
            Box::new(RecordingRedeemListener { stages: Arc::new(Mutex::new(Vec::new())) }),
        )
        .await
        .expect("immediate retry after definite refusal must start a fresh redemption");
    assert!(matches!(second, P2pRedeemOutcome::Paired { .. }));
    client.shutdown_p2p();
}

// MARK: - Mobile P2P resilience: error mapping, alert suppression, probe reuse, suspend status

#[test]
fn p2p_error_mapping_is_distinct_and_carries_typed_kind_over_hermes_error() {
    use hermes_core::p2p::{P2pDialError, P2pDialErrorKind};

    let aborted = P2pDialError::from_worklet_code("HOLEPUNCH_ABORTED", "random punch throttled", false);
    assert_eq!(aborted.kind, P2pDialErrorKind::HolepunchAborted);
    assert_eq!(aborted.min_reconnect_delay_ms(), None, "generic HOLEPUNCH_ABORTED must not impose a hardcoded 20 s floor");
    assert!(!aborted.should_slow_reconnect());
    let aborted_cd = aborted.clone().with_retry_after(Some(7_500));
    assert_eq!(aborted_cd.min_reconnect_delay_ms(), Some(7_500), "typed retry_after_ms must be honoured");
    assert_eq!(aborted.clone().with_retry_after(Some(0)).min_reconnect_delay_ms(), None);
    assert_eq!(aborted.clone().with_retry_after(Some(120_000)).min_reconnect_delay_ms(), Some(60_000));
    assert!(!aborted.message.contains("not be paired"), "must not blame pairing: {}", aborted.message);
    assert!(matches!(
        aborted.into_hermes_error(),
        HermesError::P2p { kind: P2pDialErrorKind::HolepunchAborted, .. }
    ));

    let probe = P2pDialError::from_worklet_code("HOLEPUNCH_PROBE_TIMEOUT", "probe timed out", false);
    assert_eq!(probe.kind, P2pDialErrorKind::HolepunchTimeout);
    match probe.into_hermes_error() {
        HermesError::P2p { kind: P2pDialErrorKind::HolepunchTimeout, message } => {
            assert!(message.ends_with('.'), "Timeout sentence must end with period: {message}");
            assert!(!message.contains("not be paired"), "{message}");
        }
        other => panic!("expected HermesError::P2p(HolepunchTimeout), got {other:?}"),
    }

    let busy = P2pDialError::from_worklet_code("PEER_BUSY", "Remote aborted with error code 3", false);
    assert_eq!(busy.kind, P2pDialErrorKind::PeerBusy);
    assert_eq!(busy.min_reconnect_delay_ms(), None);
    assert!(!busy.message.contains("not be paired"), "{busy:?}");
    assert!(matches!(
        busy.into_hermes_error(),
        HermesError::P2p { kind: P2pDialErrorKind::PeerBusy, .. }
    ));

    let double_nat = P2pDialError::from_worklet_code(
        "HOLEPUNCH_DOUBLE_RANDOMIZED_NATS",
        "both peers behind randomized NAT",
        false,
    );
    assert_eq!(double_nat.kind, P2pDialErrorKind::DoubleRandomizedNats);
    assert_eq!(double_nat.min_reconnect_delay_ms(), None);
    assert!(double_nat.message.contains("strict NAT"), "{}", double_nat.message);

    let hp_failed = P2pDialError::from_worklet_code("HOLEPUNCH_FAILED", "CANNOT_HOLEPUNCH", false);
    assert_eq!(hp_failed.kind, P2pDialErrorKind::HolepunchFailed);
    assert!(!hp_failed.message.contains("not be paired"), "{}", hp_failed.message);

    let incompat = P2pDialError::from_worklet_code("SERVER_INCOMPATIBLE", "incompatible", false);
    assert_eq!(incompat.kind, P2pDialErrorKind::PeerConnectionFailed);
    assert!(incompat.message.contains("incompatible"), "{}", incompat.message);
    assert!(!incompat.message.contains("not be paired"), "{}", incompat.message);

    let peer_conn = P2pDialError::from_worklet_code("PEER_CONNECTION_FAILED", "closed", false);
    assert_eq!(peer_conn.kind, P2pDialErrorKind::PeerConnectionFailed);
    assert_eq!(peer_conn.min_reconnect_delay_ms(), None, "PeerConnectionFailed must not impose a hardcoded 15 s floor");
    assert!(peer_conn.should_slow_reconnect(), "repeated PeerConnectionFailed still signals persistent rejection pacing");

    let suspended = P2pDialError::suspended();
    assert!(matches!(
        suspended.into_hermes_error(),
        HermesError::P2p { kind: P2pDialErrorKind::Suspended, .. }
    ));

    let fatal = P2pDialError::from_worklet_code("INVALID_ARGS", "bad key", false);
    assert!(matches!(fatal.into_hermes_error(), HermesError::InvalidConfig { .. }));
}

#[tokio::test]
async fn suspended_initial_connect_hands_off_to_reconnect_loop_and_recovers_on_wake() {
    use hermes_core::p2p::P2pDialErrorKind;

    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(ConnectionPolicy {
        reconnect_base_ms: 50,
        reconnect_cap_ms: 200,
        auto_reconnect: true,
        ..ConnectionPolicy::default()
    });

    let server_key = "88".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-sleep-first-dial", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-sleep-first-dial".into());
    gw.p2p_device_public_key = Some("99".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-sleep-first-dial"), vec![0x88u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    // Suspend P2P before/during the very first dial (e.g. Mac entering sleep on first connect).
    client.p2p_suspend().await;
    let err = client.connect(gw.id.clone()).await.unwrap_err();
    assert!(
        matches!(err, HermesError::P2p { kind: P2pDialErrorKind::Suspended, .. }),
        "expected typed Suspended P2P error, got {err:?}"
    );
    assert!(
        matches!(
            client.connection_status(gw.id.clone()),
            ConnectionStatus::Reconnecting { .. }
        ),
        "expected Reconnecting while suspended with auto_reconnect=true, got {:?}",
        client.connection_status(gw.id.clone())
    );
    assert_eq!(mock.streams_opened_for_server.load(Ordering::SeqCst), 0);

    // Wake / foreground: app_foregrounded() resumes P2P and wakes the spawned reconnect_loop,
    // which must dial and reach Connected automatically!
    client.app_foregrounded().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !client.is_connected(gw.id.clone()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "suspended initial connect must recover on wake; status={:?}",
            client.connection_status(gw.id.clone())
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(client.connection_status(gw.id.clone()), ConnectionStatus::Connected);
    // Server-provided slash commands must be reachable immediately after wake recovery.
    let commands = client
        .commands_catalog(gw.id.clone(), None, None)
        .await
        .expect("commands_catalog after wake recovery");
    assert!(
        commands.iter().any(|c| c.name == "/model"),
        "expected server-provided /model command after wake recovery, got {commands:?}"
    );

    // With auto_reconnect=false, a suspended dial stays Failed (never unowned Reconnecting).
    client.disconnect(gw.id.clone());
    client.set_connection_policy(ConnectionPolicy {
        auto_reconnect: false,
        ..ConnectionPolicy::default()
    });
    client.p2p_suspend().await;
    let err2 = client.connect(gw.id.clone()).await.unwrap_err();
    assert!(matches!(err2, HermesError::P2p { kind: P2pDialErrorKind::Suspended, .. }));
    assert!(
        matches!(client.connection_status(gw.id.clone()), ConnectionStatus::Failed { .. }),
        "auto_reconnect=false must stay Failed when suspended: {:?}",
        client.connection_status(gw.id.clone())
    );

    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn sidebar_propagates_p2p_stream_open_error_instead_of_inline_messaging_error() {
    use hermes_core::p2p::P2pDialErrorKind;

    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());

    let server_key = "71".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-sidebar-err", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key);
    gw.p2p_device_key_id = Some("p2p-sidebar-err".into());
    gw.p2p_device_public_key = Some("72".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-sidebar-err"), vec![0x71u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    client.connect(gw.id.clone()).await.expect("initial P2P connect");

    // Fail subsequent P2P REST stream opens with HOLEPUNCH_ABORTED: `sidebar()` must return
    // Err(HermesError::P2p) so platforms' background-refresh suppression guards fire instead of
    // surfacing inline per-profile messaging errors.
    mock.set_server_dial_error(Some(("HOLEPUNCH_ABORTED".into(), "rate limited".into())));
    let err = client.sidebar(gw.id.clone(), 50).await.unwrap_err();
    assert!(
        matches!(err, HermesError::P2p { kind: P2pDialErrorKind::HolepunchAborted, .. }),
        "sidebar() must propagate HermesError::P2p, got {err:?}"
    );

    mock.set_server_dial_error(None);
    let rows = client.sidebar(gw.id.clone(), 50).await.expect("sidebar recovers cleanly");
    assert!(!rows.is_empty());

    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn initial_dial_holepunch_aborted_reaches_failed_with_neutral_message_and_no_auto_retry() {
    use hermes_core::p2p::{P2pDialError, P2pDialErrorKind};

    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(ConnectionPolicy {
        reconnect_base_ms: 40,
        reconnect_cap_ms: 100,
        auto_reconnect: true,
        ..ConnectionPolicy::default()
    });

    let server_key = "73".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    mock.set_server_dial_error(Some(("HOLEPUNCH_ABORTED".into(), "rate limited".into())));
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-exhausted-dial", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key);
    gw.p2p_device_key_id = Some("p2p-exhausted-dial".into());
    gw.p2p_device_public_key = Some("74".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-exhausted-dial"), vec![0x73u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    let err = client.connect(gw.id.clone()).await.unwrap_err();
    match &err {
        HermesError::P2p { kind: P2pDialErrorKind::HolepunchAborted, message } => {
            assert!(
                !message.contains("retrying automatically"),
                "exhausted initial dial must not promise automatic retries: {message}"
            );
            assert!(message.contains("try again"), "{message}");
        }
        other => panic!("expected HermesError::P2p(HolepunchAborted), got {other:?}"),
    }
    assert!(
        matches!(client.connection_status(gw.id.clone()), ConnectionStatus::Failed { .. }),
        "non-suspended initial failure must settle in Failed, got {:?}",
        client.connection_status(gw.id.clone())
    );
    let attempts_after_fail = mock.streams_opened_for_server.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        mock.streams_opened_for_server.load(Ordering::SeqCst),
        attempts_after_fail,
        "core must not spawn an automatic retry loop after non-suspended initial failure"
    );

    for code in ["HOLEPUNCH_ABORTED", "HOLEPUNCH_PROBE_TIMEOUT", "PEER_BUSY"] {
        let e = P2pDialError::from_worklet_code(code, "detail", false);
        assert!(
            !e.message.contains("retrying automatically"),
            "{code} message must not falsely promise automatic retry: {}",
            e.message
        );
    }

    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn connect_retrying_keeps_dialling_a_p2p_timeout_but_not_a_refusal() {
    use hermes_core::p2p::P2pDialErrorKind;

    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager =
        MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), p2p_store.clone()).unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(ConnectionPolicy {
        reconnect_base_ms: 20,
        reconnect_cap_ms: 100,
        auto_reconnect: true,
        ..ConnectionPolicy::default()
    });
    let server_key = "75".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));
    let mut gw = gateway("p2p-keep-trying", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key);
    gw.p2p_device_key_id = Some("p2p-keep-trying".into());
    gw.p2p_device_public_key = Some("76".repeat(32));
    gw.is_active = true;
    p2p_store.write(p2p_device_key_secret_name("p2p-keep-trying"), vec![0x75u8; 32]).unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    // The server turned this device away: that message has to reach the owner, not a retry.
    mock.set_server_dial_error(Some(("PEER_CONNECTION_FAILED".into(), "Noise handshake rejected".into())));
    let err = client.connect_retrying(gw.id.clone()).await.unwrap_err();
    assert!(matches!(err, HermesError::P2p { kind: P2pDialErrorKind::PeerConnectionFailed, .. }), "{err:?}");
    assert!(
        matches!(client.connection_status(gw.id.clone()), ConnectionStatus::Failed { .. }),
        "{:?}",
        client.connection_status(gw.id.clone())
    );

    // A timeout may pass: the status says Reconnecting, and the next dial that gets through connects.
    mock.set_server_dial_error(Some(("TIMEOUT".into(), "P2P connection timed out".into())));
    let err = client.connect_retrying(gw.id.clone()).await.unwrap_err();
    assert!(matches!(err, HermesError::P2p { kind: P2pDialErrorKind::Timeout, .. }), "{err:?}");
    assert!(
        matches!(client.connection_status(gw.id.clone()), ConnectionStatus::Reconnecting { .. }),
        "{:?}",
        client.connection_status(gw.id.clone())
    );
    mock.set_server_dial_error(None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !client.is_connected(gw.id.clone()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "a timed-out first dial must connect once the path is back; status={:?}",
            client.connection_status(gw.id.clone())
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn probe_p2p_gateway_reuses_open_stream_and_formats_timeout_cleanly() {
    use hermes_core::p2p::P2pDialErrorKind;

    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());

    let server_key = "44".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-probe-reuse", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-probe-reuse".into());
    gw.p2p_device_public_key = Some("55".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-probe-reuse"), vec![0x42u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    // Connect live gateway (opens 1 stream).
    client.connect(gw.id.clone()).await.unwrap();
    let opens_after_connect = mock.streams_opened_for_server.load(Ordering::SeqCst);
    assert_eq!(opens_after_connect, 1);

    // Probe while connected MUST reuse the open live stream (0 additional P2P streams opened!).
    let latency = client.probe_p2p_gateway(gw.id.clone(), 5_000).await.unwrap();
    assert!(latency < 5_000);
    assert_eq!(
        mock.streams_opened_for_server.load(Ordering::SeqCst),
        opens_after_connect,
        "probe_p2p_gateway must reuse open connection instead of opening a new P2P stream"
    );
    assert!(client.is_connected(gw.id.clone()));

    // Disconnect -> probe falls back to ephemeral stream (opens 1 probe stream) and succeeds.
    client.disconnect(gw.id.clone());
    let latency_disconnected = client.probe_p2p_gateway(gw.id.clone(), 5_000).await.unwrap();
    assert!(latency_disconnected < 5_000);
    assert_eq!(
        mock.streams_opened_for_server.load(Ordering::SeqCst),
        opens_after_connect + 1
    );

    // While suspended, connect returns typed Suspended error and keeps status Reconnecting.
    client.p2p_suspend().await;
    let err = client.connect(gw.id.clone()).await.unwrap_err();
    assert!(
        matches!(err, HermesError::P2p { kind: P2pDialErrorKind::Suspended, .. }),
        "expected typed Suspended error, got {err:?}"
    );
    assert!(
        matches!(
            client.connection_status(gw.id.clone()),
            ConnectionStatus::Reconnecting { .. }
        ),
        "suspended dial must keep status Reconnecting, not red Failed: {:?}",
        client.connection_status(gw.id.clone())
    );

    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn holepunch_aborted_and_peer_busy_enforce_20s_reconnect_floor() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(ConnectionPolicy {
        reconnect_base_ms: 50,
        reconnect_cap_ms: 200,
        ..ConnectionPolicy::default()
    });

    let statuses: Arc<Mutex<Vec<ConnectionStatus>>> = Arc::new(Mutex::new(Vec::new()));
    struct StatusRecorder(Arc<Mutex<Vec<ConnectionStatus>>>);
    impl hermes_core::GatewayListener for StatusRecorder {
        fn on_connection_state(&self, _gid: String, status: ConnectionStatus) {
            self.0.lock().unwrap().push(status);
        }
        fn on_session_event(&self, _gid: String, _sid: String, _event: hermes_core::SessionEvent) {}
        fn on_gateway_event(&self, _gid: String, _event_type: String, _payload_json: String) {}
    }
    client.set_listener(Box::new(StatusRecorder(statuses.clone())));

    let server_key = "66".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), fake.port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-hp-floor", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-hp-floor".into());
    gw.p2p_device_public_key = Some("77".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-hp-floor"), vec![0x66u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    client.connect(gw.id.clone()).await.unwrap();
    // 1. Generic HOLEPUNCH_ABORTED without worklet retry_after_ms uses normal policy backoff (no 20 s floor).
    mock.set_server_dial_error(Some(("HOLEPUNCH_ABORTED".into(), "consistent abort".into())));
    mock.crash_current_worklet();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let list = statuses.lock().unwrap();
        let saw_fast = list.iter().any(|s| {
            matches!(
                s,
                ConnectionStatus::Reconnecting { delay_ms, message, .. }
                    if *delay_ms <= 200 && message.contains("NAT traversal")
            )
        });
        assert!(
            !list.iter().any(|s| matches!(s, ConnectionStatus::Reconnecting { delay_ms, .. } if *delay_ms >= 20_000)),
            "HOLEPUNCH_ABORTED without retry_after_ms must not enforce a 20 s floor; saw {list:?}"
        );
        if saw_fast {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected short Reconnecting delay after generic HOLEPUNCH_ABORTED; saw {list:?}"
        );
        drop(list);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 2. When worklet reports typed retry_after_ms (real remaining cooldown), Rust honours it.
    mock.set_server_dial_retry_after(Some(20_000));
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let saw_20s = statuses.lock().unwrap().iter().any(|s| {
            matches!(
                s,
                ConnectionStatus::Reconnecting { delay_ms, message, .. }
                    if *delay_ms >= 20_000 && message.contains("NAT traversal")
            )
        });
        if saw_20s {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline2,
            "expected >= 20s Reconnecting delay when retry_after_ms=20000; saw {:?}",
            *statuses.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn p2p_diagnostics_report_sanitizes_handles_lifecycle_and_sets_keepalive_flag() {
    use hermes_core::p2p::P2pHub;

    struct DiagMock {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        gen: AtomicU64,
        starts: AtomicU32,
        decoder: Mutex<FrameDecoder>,
        keepalive_flags: Mutex<Vec<(String, Option<bool>)>>,
        diag_reqs: AtomicU32,
        hang_diag: Mutex<bool>,
    }
    impl P2pTransport for DiagMock {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) { *self.sink.lock().unwrap() = Some(sink); }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            let mut g = self.gen.load(Ordering::SeqCst);
            if g == 0 {
                g = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
                self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(g, encode_control(&json!({"op":"ready","proto":1})).unwrap());
            }
            Ok(g)
        }
        fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for frame in self.decoder.lock().unwrap().push(&data).unwrap() {
                if frame.kind != FrameType::Control { continue; }
                let msg: Value = serde_json::from_slice(&frame.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => {
                        self.keepalive_flags.lock().unwrap().push((msg["gateway_id"].as_str().unwrap_or("").into(), msg.get("keepalive").and_then(Value::as_bool)));
                        sink.on_ipc_bytes(generation, encode_control(&json!({"op":"opened","proto":1,"req_id":msg["req_id"],"stream_id":msg["stream_id"],"remote_key":msg["target_key"]})).unwrap());
                    }
                    Some("suspend") => sink.on_ipc_bytes(generation, encode_control(&json!({"op":"suspended","proto":1,"req_id":msg["req_id"]})).unwrap()),
                    Some("resume") => sink.on_ipc_bytes(generation, encode_control(&json!({"op":"resumed","proto":1,"req_id":msg["req_id"]})).unwrap()),
                    Some("get_diagnostics") => {
                        self.diag_reqs.fetch_add(1, Ordering::SeqCst);
                        if *self.hang_diag.lock().unwrap() { continue; }
                        let secret = "ab".repeat(32);
                        sink.on_ipc_bytes(generation, encode_control(&json!({
                            "op": "diagnostics", "proto": 1, "req_id": msg["req_id"],
                            "dht": { "randomized": false, "firewalled": true },
                            "keepalive_state": "open",
                            "events": [
                                {"ts": "2026-12-07T16:40:10.123Z", "gateway_prefix": "00263722.192.0.2.10", "event": "dial_ok", "phase": "open", "error_code": null, "randomized": false, "firewalled": true, "reused_route": true, "count": 3, "duration_ms": 19},
                                {"ts": "192.0.2.10:8443", "gateway_prefix": "00263722", "event": "keepalive_open", "phase": "streaming", "error_code": format!("holepunch_aborted {secret} 1.2.3.4"), "randomized": false, "firewalled": true, "reused_route": true, "duration_ms": 78},
                                {"ts": "....-..-..T..:..:..Z", "gateway_prefix": "00263722", "event": "dial_error", "phase": "connect", "error_code": "timeout", "randomized": false, "firewalled": true, "reused_route": false, "duration_ms": 12},
                                {"ts": "2026-12-07T16:40:10.Z", "gateway_prefix": "00263722", "event": "dial_error", "phase": "connect", "error_code": "timeout", "randomized": false, "firewalled": true, "reused_route": false, "duration_ms": 13},
                                {"ts": "2026-12-07T16:40:10Z", "gateway_prefix": "00263722", "event": "dial_ok", "phase": "open", "error_code": null, "randomized": false, "firewalled": true, "reused_route": false, "duration_ms": 14}
                            ]
                        })).unwrap());
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let hub = P2pHub::new();
    let mock = Arc::new(DiagMock {
        sink: Mutex::new(None), gen: AtomicU64::new(0), starts: AtomicU32::new(0),
        decoder: Mutex::new(FrameDecoder::new()), keepalive_flags: Mutex::new(Vec::new()),
        diag_reqs: AtomicU32::new(0), hang_diag: Mutex::new(false),
    });
    hub.set_transport(mock.clone());

    // 1. Stopped worklet: never calls ensure_started; returns prefix-only stopped report.
    let before = hub.diagnostics_report("00263722-gw").await;
    assert!(before.contains("Hermes P2P Diagnostics [00263722]"));
    assert!(before.contains("worklet=stopped") && before.contains("No dial events recorded yet."));
    assert_eq!(mock.starts.load(Ordering::SeqCst), 0);

    // 2. Normal/invite/probe keepalive flag routing.
    let _s1 = hub.open_stream("00263722-gw", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false).await.unwrap();
    let _s2 = hub.open_stream("invite:abc", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), true).await.unwrap();
    let _s3 = hub.open_stream("p2p-probe-1", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false).await.unwrap();
    assert_eq!(*mock.keepalive_flags.lock().unwrap(), vec![("00263722-gw".into(), Some(true)), ("invite:abc".into(), Some(false)), ("p2p-probe-1".into(), Some(false))]);

    // 3. Live report: strict ISO ts, coalesced count, strict single-token error_code (no concatenation across spaces).
    let report = hub.diagnostics_report("00263722-gw").await;
    assert!(report.contains("worklet=running nat=randomized:false,firewalled:true keepalive=open events=5"));
    assert!(report.contains("2026-12-07T16:40:10.123Z [] dial_ok phase=open reused=true x3 nat=rand:false,fw:true dur=19ms"));
    assert!(report.contains("? [00263722] keepalive_open phase=streaming err=HOLEPUNCH_ABORTED reused=true nat=rand:false,fw:true dur=78ms"));
    assert!(report.contains("? [00263722] dial_error phase=connect err=TIMEOUT reused=false nat=rand:false,fw:true dur=12ms"));
    assert!(report.contains("? [00263722] dial_error phase=connect err=TIMEOUT reused=false nat=rand:false,fw:true dur=13ms"));
    assert!(report.contains("2026-12-07T16:40:10Z [00263722] dial_ok phase=open reused=false nat=rand:false,fw:true dur=14ms"));
    assert!(
        !report.contains("192.0.2.10")
            && !report.contains("1.2.3.4")
            && !report.contains("ABAB")
            && !report.contains("abab")
            && !report.contains("....-..-.."),
        "sanitized report leaked disallowed bytes: {report}"
    );

    // 4. Suspended: reports suspended without sending IPC.
    let prev = mock.diag_reqs.load(Ordering::SeqCst);
    hub.suspend().await;
    let susp = hub.diagnostics_report("00263722-gw").await;
    assert!(susp.contains("worklet=running") && susp.contains("keepalive=suspended"));
    assert_eq!(mock.diag_reqs.load(Ordering::SeqCst), prev);
    hub.resume().await;

    // 5. IPC timeout while worklet is running must NOT report worklet=stopped.
    *mock.hang_diag.lock().unwrap() = true;
    let timed_out = hub.diagnostics_report("00263722-gw").await;
    assert!(
        timed_out.contains("worklet=timeout")
            && !timed_out.contains("worklet=stopped")
            && timed_out.contains("keepalive=unknown")
            && timed_out.contains("Diagnostics request timed out."),
        "unexpected timeout report: {timed_out}"
    );

    // 6. Worklet crash wakes in-flight diagnostics_report immediately with worklet=stopped.
    let h2 = hub.clone();
    let pending = tokio::spawn(async move { h2.diagnostics_report("00263722-gw").await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    mock.sink.lock().unwrap().as_ref().unwrap().on_worklet_closed(1, Some("crash".into()));
    let after_crash = tokio::time::timeout(Duration::from_millis(500), pending).await.unwrap().unwrap();
    assert!(after_crash.contains("worklet=stopped"));

    // 7. HermesClient::p2p_diagnostics_report without transport returns clean stopped report.
    let client = HermesClient::new(MultiGatewayManager::in_memory());
    assert!(client.p2p_diagnostics_report("00263722-gw".into()).await.contains("worklet=stopped"));
    hub.clear_transport();
}

#[tokio::test]
async fn p2p_debug_log_export_preserves_session_ring_paginates_and_redacts_all_secrets() {
    use hermes_core::p2p::{CloseGatewayReason, P2pHub};
    use regex::Regex;

    let seed_secret = "de".repeat(32);
    let target_secret = "ca".repeat(32);
    let invite_secret = "hermes-p2p-v1:eyJ2IjoxLCJzIjoiYWFhYWFhIn0.ABCDEF";
    let pair_link_secret = "hermes-p2p://pair?c=hermes-p2p-v1:secretPayload123456";
    let ticket_secret = "ticket_live_9f8e7d6c5b4a3210";
    let bearer_secret = "Bearer sk-super-secret-token-987654321";
    let ip_secret = "203.0.113.77";
    let exc_secret = "Exception: panic reading /Users/alice/.ssh/id_ed25519";

    struct ExportMock {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        gen: AtomicU64,
        starts: AtomicU32,
        decoder: Mutex<FrameDecoder>,
        focused_flags: Mutex<Vec<(String, Option<bool>)>>,
        close_reasons: Mutex<Vec<(String, Option<String>)>>,
        invalidations: Mutex<Vec<(Option<String>, Option<String>)>>,
        diag_pages_served: AtomicU32,
        restart_after_first_page: AtomicBool,
        fail_next_open_retry_after: Mutex<Option<u64>>,
        secrets: [String; 5], // seed, invite, pair_link, ticket, bearer+ip
    }

    impl P2pTransport for ExportMock {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) { *self.sink.lock().unwrap() = Some(sink); }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            let mut g = self.gen.load(Ordering::SeqCst);
            if g == 0 {
                g = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
                self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(g, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(g)
        }
        fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for frame in self.decoder.lock().unwrap().push(&data).unwrap() {
                if frame.kind != FrameType::Control { continue; }
                let msg: Value = serde_json::from_slice(&frame.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => {
                        self.focused_flags.lock().unwrap().push((msg["gateway_id"].as_str().unwrap_or("").into(), msg.get("focused").and_then(Value::as_bool)));
                        let reply = if let Some(retry_ms) = self.fail_next_open_retry_after.lock().unwrap().take() {
                            let mut m = json!({"op": "open_error", "proto": 1, "req_id": msg["req_id"], "stream_id": msg["stream_id"], "code": "HOLEPUNCH_ABORTED", "message": "cooldown active"});
                            if retry_ms > 0 { m["retry_after_ms"] = json!(retry_ms); }
                            m
                        } else {
                            json!({"op": "opened", "proto": 1, "req_id": msg["req_id"], "stream_id": msg["stream_id"], "remote_key": msg["target_key"]})
                        };
                        sink.on_ipc_bytes(generation, encode_control(&reply).unwrap());
                    }
                    Some("invalidate_routes") => self.invalidations.lock().unwrap().push((
                        msg.get("gateway_id").and_then(Value::as_str).map(ToOwned::to_owned),
                        msg.get("reason").and_then(Value::as_str).map(ToOwned::to_owned),
                    )),
                    Some("close_gateway") => self.close_reasons.lock().unwrap().push((
                        msg["gateway_id"].as_str().unwrap_or("").into(),
                        msg.get("reason").and_then(Value::as_str).map(ToOwned::to_owned),
                    )),
                    Some("suspend") => sink.on_ipc_bytes(generation, encode_control(&json!({"op":"suspended","proto":1,"req_id":msg["req_id"]})).unwrap()),
                    Some("resume") => sink.on_ipc_bytes(generation, encode_control(&json!({"op":"resumed","proto":1,"req_id":msg["req_id"]})).unwrap()),
                    Some("get_diagnostics") => {
                        let after_seq = msg.get("after_seq").and_then(Value::as_u64).unwrap_or(0);
                        self.diag_pages_served.fetch_add(1, Ordering::SeqCst);
                        let reply = if after_seq == 0 {
                            json!({
                                "op": "diagnostics", "proto": 1, "req_id": msg["req_id"],
                                "dht": { "randomized": false, "firewalled": true }, "keepalive_state": "active",
                                "dropped_events": 3, "total_events": 3, "has_more": true, "last_seq": 2,
                                "gateways": [
                                    {"gateway_prefix": "f7cabb28", "keepalive_state": "open", "heartbeat_age_ms": 4200, "route_gen": 2, "focused": true},
                                    {"gateway_prefix": "685e575a", "keepalive_state": "idle", "route_gen": 1, "focused": false},
                                    {"gateway_prefix": "Bearer12", "keepalive_state": "open", "focused": false}
                                ],
                                "events": [
                                    {"seq": 1, "sid": 42, "ts": "2026-12-08T03:00:01.000Z", "mono_ms": 15, "gateway_prefix": "f7cabb28", "event": "dial_ok", "phase": "open", "boot_wait_ms": 235, "reused_route": false, "route_gen": 2, "focused": true, "local_nat": "consistent", "remote_nat": "consistent", "randomized": false, "firewalled": true, "duration_ms": 144},
                                    {"seq": 2, "ts": &self.secrets[2], "mono_ms": 1020, "gateway_prefix": "Bearer12", "event": "dial_retry", "phase": "bootstrap", "error_code": format!("{} {}", self.secrets[0], self.secrets[4]), "abort_cause": &self.secrets[1], "queue_owner": "sk-super", "retry_delay_ms": 1000, "reason": &self.secrets[3], "local_nat": "random", "remote_nat": "consistent", "randomized": false, "firewalled": true, "duration_ms": 180}
                                ]
                            })
                        } else {
                            json!({
                                "op": "diagnostics", "proto": 1, "req_id": msg["req_id"],
                                "dht": { "randomized": false, "firewalled": true }, "keepalive_state": "active",
                                "dropped_events": 3, "total_events": 3, "has_more": false, "last_seq": 3,
                                "events": [{"seq": 3, "ts": "2026-12-08T03:00:37.000Z", "mono_ms": 36000, "gateway_prefix": "f7cabb28", "event": "keepalive_watchdog", "phase": "streaming", "error_code": "HEARTBEAT_TIMEOUT", "route_gen": 2, "hb_age_ms": 35100, "reason": "heartbeat_timeout", "randomized": false, "firewalled": true, "duration_ms": 35100}]
                            })
                        };
                        sink.on_ipc_bytes(generation, encode_control(&reply).unwrap());
                        if after_seq == 0 && self.restart_after_first_page.swap(false, Ordering::SeqCst) {
                            sink.on_worklet_closed(generation, Some("restarted mid-export".into()));
                            let next_gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
                            sink.on_ipc_bytes(next_gen, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let hub = P2pHub::new();
    let mock = Arc::new(ExportMock {
        sink: Mutex::new(None), gen: AtomicU64::new(0), starts: AtomicU32::new(0),
        decoder: Mutex::new(FrameDecoder::new()), focused_flags: Mutex::new(Vec::new()),
        close_reasons: Mutex::new(Vec::new()), invalidations: Mutex::new(Vec::new()),
        diag_pages_served: AtomicU32::new(0), restart_after_first_page: AtomicBool::new(false),
        fail_next_open_retry_after: Mutex::new(None),
        secrets: [seed_secret.clone(), invite_secret.to_owned(), pair_link_secret.to_owned(), ticket_secret.to_owned(), format!("{bearer_secret} {ip_secret}")],
    });
    hub.set_transport(mock.clone());

    // 1. Stopped worklet export never starts worklet and still formats cleanly; invalidate_routes is a no-op.
    hub.invalidate_routes(Some("f7cabb28-main"), "liveness_failed");
    let stopped_export = hub.debug_log_export("ios 0.1.0 (6)").await;
    assert_eq!(mock.starts.load(Ordering::SeqCst), 0);
    assert!(stopped_export.contains("Hermes P2P Debug Log"));
    assert!(stopped_export.contains("app=ios/0.1.0(6)"));
    assert!(stopped_export.contains("worklet=stopped"));

    // 2. Open focused + unfocused streams, test typed open_error retry_after_ms, invalidate_routes, and close reason.
    let _s1 = hub
        .open_stream_with_priority(
            "f7cabb28-main",
            &target_secret,
            &seed_secret,
            None,
            Duration::from_secs(2),
            false,
            true,
        )
        .await
        .unwrap();
    let _s2 = hub
        .open_stream_with_priority(
            "685e575a-other",
            &target_secret,
            &seed_secret,
            None,
            Duration::from_secs(2),
            false,
            false,
        )
        .await
        .unwrap();
    *mock.fail_next_open_retry_after.lock().unwrap() = Some(8_500);
    let err_with_retry = hub
        .open_stream("685e575a-other", &target_secret, &seed_secret, None, Duration::from_secs(2), false)
        .await
        .err()
        .expect("expected open error with retry_after_ms");
    assert_eq!(err_with_retry.min_reconnect_delay_ms(), Some(8_500));
    *mock.fail_next_open_retry_after.lock().unwrap() = Some(0);
    let err_no_retry = hub
        .open_stream("685e575a-other", &target_secret, &seed_secret, None, Duration::from_secs(2), false)
        .await
        .err()
        .expect("expected open error without retry_after_ms");
    assert_eq!(err_no_retry.min_reconnect_delay_ms(), None);

    hub.invalidate_routes(Some("f7cabb28-main"), "liveness_failed");
    assert_eq!(
        *mock.invalidations.lock().unwrap(),
        vec![(Some("f7cabb28-main".into()), Some("liveness_failed".into()))]
    );
    assert_eq!(
        *mock.focused_flags.lock().unwrap(),
        vec![
            ("f7cabb28-main".into(), Some(true)),
            ("685e575a-other".into(), Some(false)),
            ("685e575a-other".into(), Some(false)),
            ("685e575a-other".into(), Some(false)),
        ]
    );

    hub.close_gateway_streams_with_reason("685e575a-other", CloseGatewayReason::Reconnect);
    assert_eq!(
        *mock.close_reasons.lock().unwrap(),
        vec![("685e575a-other".into(), Some("reconnect".into()))]
    );

    // 3. Full paginated export across BOTH gateways + poisoned secret fields + sid correlation.
    let export = hub.debug_log_export("ios 0.1.0 (6)").await;
    assert_eq!(mock.diag_pages_served.load(Ordering::SeqCst), 2, "must paginate until has_more=false");
    assert!(export.contains("gateway [f7cabb28] keepalive=open hb_age=4200ms rgen=2 focused=true"));
    assert!(export.contains("gateway [685e575a] keepalive=idle rgen=1 focused=false"));
    assert!(!export.contains("Bearer12") && !export.contains("sk-super"), "non-8-hex aliases must be rejected");
    assert!(export.contains("sid=42"), "worklet events must display sid for correlation with Rust");
    assert!(export.contains("boot_wait_ms=235"), "worklet events must display boot_wait_ms when present:\n{export}");
    assert!(export.contains("phase=bootstrap"), "worklet events must preserve phase=bootstrap:\n{export}");
    assert!(export.contains("--- Core Session Ring"));
    assert!(export.contains("--- Worklet Event Ring (3 events, dropped=3) ---"));
    assert!(export.contains("worklet_start gen=1"));
    assert!(export.contains("worklet_ready gen=1"));
    assert!(export.contains("[f7cabb28] stream_open_start"));
    assert!(export.contains("focused=true"));
    assert!(export.contains("[685e575a] gateway_close reason=reconnect"));
    assert!(export.contains("keepalive_watchdog phase=streaming err=HEARTBEAT_TIMEOUT"));
    assert!(export.contains("hb_age=35100ms"));
    assert!(export.contains("err=OTHER_ERR"), "unknown/poisoned error_code must map to OTHER_ERR");

    // 3b. Generation-pinned export (codex #6): restart between page 1 and page 2 keeps gen=1 and marks partial=true.
    mock.restart_after_first_page.store(true, Ordering::SeqCst);
    let partial_export = hub.debug_log_export("ios 0.2.2-rc.1 (7)").await;
    assert!(partial_export.contains("app=ios/0.2.2-rc.1(7)"));
    assert!(partial_export.contains("worklet=running gen=1 partial=true"), "generation change mid-export must pin gen=1 and mark partial:\n{partial_export}");
    assert!(!partial_export.contains("keepalive_watchdog"), "must not fetch page 2 from restarted gen=2");

    // 3c. Transport-epoch-pinned export (codex #3): replacing the native transport mid-export resets
    //     generation back to 1; export MUST pin (transport_epoch, generation) and NEVER mix sid=222!
    struct EpochSwapMock {
        hub: Arc<P2pHub>,
        replacement: Mutex<Option<Arc<dyn P2pTransport>>>,
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        sid: u64,
        has_more: bool,
    }
    impl P2pTransport for EpochSwapMock {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) { *self.sink.lock().unwrap() = Some(sink); }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            Ok(1)
        }
        fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for frame in self.decoder.lock().unwrap().push(&data).unwrap() {
                if frame.kind != FrameType::Control { continue; }
                let msg: Value = serde_json::from_slice(&frame.payload).unwrap();
                if msg["op"].as_str() == Some("open") {
                    sink.on_ipc_bytes(generation, encode_control(&json!({"op": "opened", "proto": 1, "req_id": msg["req_id"], "stream_id": msg["stream_id"], "remote_key": msg["target_key"]})).unwrap());
                } else if msg["op"].as_str() == Some("get_diagnostics") {
                    let after_seq = msg.get("after_seq").and_then(Value::as_u64).unwrap_or(0);
                    let seq = if after_seq == 0 { 1 } else { 2 };
                    sink.on_ipc_bytes(generation, encode_control(&json!({
                        "op": "diagnostics", "proto": 1, "req_id": msg["req_id"],
                        "dht": { "randomized": false, "firewalled": true }, "keepalive_state": "idle",
                        "dropped_events": 0, "total_events": 2, "has_more": self.has_more && after_seq == 0, "last_seq": seq,
                        "events": [{"seq": seq, "sid": self.sid, "ts": "2026-12-08T03:00:01.000Z", "mono_ms": 10, "gateway_prefix": "f7cabb28", "event": "dial_ok", "phase": "open", "reused_route": false, "duration_ms": 10}]
                    })).unwrap());
                    if after_seq == 0 {
                        if let Some(next_t) = self.replacement.lock().unwrap().take() {
                            self.hub.set_transport(next_t.clone());
                            let _ = next_t.ensure_started();
                        }
                    }
                }
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }
    let epoch_hub = P2pHub::new();
    let t2 = Arc::new(EpochSwapMock {
        hub: epoch_hub.clone(), replacement: Mutex::new(None), sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()), sid: 222, has_more: false,
    });
    let t1 = Arc::new(EpochSwapMock {
        hub: epoch_hub.clone(), replacement: Mutex::new(Some(t2)), sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()), sid: 111, has_more: true,
    });
    epoch_hub.set_transport(t1);
    let _es = epoch_hub.open_stream("f7cabb28-ep", &target_secret, &seed_secret, None, Duration::from_secs(2), false).await.unwrap();
    let epoch_export = epoch_hub.debug_log_export("ios 0.1.0 (6)").await;
    assert!(epoch_export.contains("sid=111"), "page 1 event from transport 1 must be present:\n{epoch_export}");
    assert!(!epoch_export.contains("sid=222"), "page 2 MUST NOT mix events from replacement transport (codex #3):\n{epoch_export}");
    assert!(epoch_export.contains("worklet=running gen=1 partial=true"), "transport replacement mid-export must mark partial=true:\n{epoch_export}");
    epoch_hub.clear_transport();

    // 4. Worklet crash + strict poisoning of app_version (Bearer, JWT, IPv4, invite, hex seed, bogus prerelease).
    let cur_gen = mock.gen.load(Ordering::SeqCst);
    mock.sink
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .on_worklet_closed(cur_gen, Some(format!("{exc_secret} {seed_secret} {ticket_secret}")));
    let mut poisoned_exports = Vec::new();
    for bad_ver in [
        format!("ios {seed_secret}"),
        bearer_secret.to_owned(),
        ip_secret.to_owned(),
        format!("ios {ip_secret}"),
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0".to_owned(),
        invite_secret.to_owned(),
        "ios 0.1.0-sk-secret".to_owned(),
    ] {
        let txt = hub.debug_log_export(&bad_ver).await;
        assert!(txt.contains("app=unknown"), "poisoned app_version {bad_ver:?} must become app=unknown:\n{txt}");
        poisoned_exports.push(txt);
    }
    let post_crash = &poisoned_exports[0];
    assert!(post_crash.contains("worklet=stopped"));
    assert!(post_crash.contains(&format!("worklet_exit gen={cur_gen} code=worklet_closed")));
    assert!(post_crash.contains("worklet_start gen=1"), "Rust session ring must persist across worklet exits");

    // 5. Strict secret grep across ALL exports!
    let hex64_re = Regex::new(r"(?i)[0-9a-f]{32,}").unwrap();
    let ipv4_re = Regex::new(r"\b\d{1,3}(?:\.\d{1,3}){3}\b").unwrap();
    for text in std::iter::once(&export)
        .chain(std::iter::once(&partial_export))
        .chain(poisoned_exports.iter())
    {
        for forbidden in [
            seed_secret.as_str(),
            target_secret.as_str(),
            "hermes-p2p-v1:",
            "hermes-p2p://",
            ticket_secret,
            "Bearer",
            "sk-super",
            "eyJhbGci",
            ip_secret,
            "Exception",
            "id_ed25519",
            "alice",
        ] {
            assert!(
                !text.contains(forbidden),
                "debug log export leaked forbidden material {forbidden:?}:\n{text}"
            );
        }
        assert!(
            !hex64_re.is_match(text),
            "debug log export leaked long hex sequence:\n{text}"
        );
        assert!(
            !ipv4_re.is_match(text),
            "debug log export leaked IPv4 address:\n{text}"
        );
    }

    // 6. Rust session ring caps cleanly at 2,000 entries and reports dropped count.
    for _ in 0..2100 {
        hub.close_gateway_streams_with_reason("f7cabb28-ring", CloseGatewayReason::Other);
    }
    let capped = hub.debug_log_export("android 0.2.2 (32)").await;
    assert!(capped.contains("app=android/0.2.2(32)"));
    assert!(capped.contains("core_events=2000"));
    assert!(!capped.contains("core_dropped=0"));

    // 7. HermesClient::p2p_debug_log_export works without transport.
    let client = HermesClient::new(MultiGatewayManager::in_memory());
    let client_export = client.p2p_debug_log_export("macos 0.1.0 (170)".into()).await;
    assert!(client_export.contains("app=macos/0.1.0(170)"));
    assert!(client_export.contains("worklet=stopped"));

    hub.clear_transport();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p2p_c3_dead_resume_active_token_rejected_by_allowlist() {
    use hermes_core::p2p::P2pHub;
    struct DeadTokenMock {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
    }
    impl P2pTransport for DeadTokenMock {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                1,
                encode_control(&json!({"op": "ready", "proto": 1})).unwrap(),
            );
            Ok(1)
        }
        fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for frame in self.decoder.lock().unwrap().push(&data).unwrap() {
                if frame.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&frame.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => sink.on_ipc_bytes(
                        generation,
                        encode_control(&json!({
                            "op": "opened", "proto": 1, "req_id": msg["req_id"],
                            "stream_id": msg["stream_id"], "remote_key": msg["target_key"]
                        }))
                        .unwrap(),
                    ),
                    Some("get_diagnostics") => sink.on_ipc_bytes(
                        generation,
                        encode_control(&json!({
                            "op": "diagnostics", "proto": 1, "req_id": msg["req_id"],
                            "dht": { "randomized": false, "firewalled": true },
                            "keepalive_state": "idle", "dropped_events": 0,
                            "total_events": 1, "has_more": false, "last_seq": 1,
                            "events": [{
                                "seq": 1, "ts": "2026-12-08T03:00:01.000Z", "mono_ms": 10,
                                "gateway_prefix": "f7cabb28", "event": "route_evict",
                                "phase": "route", "reason": "resume_active", "duration_ms": 0
                            }]
                        }))
                        .unwrap(),
                    ),
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let hub = P2pHub::new();
    hub.set_transport(Arc::new(DeadTokenMock {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
    }));
    let _s = hub
        .open_stream("f7cabb28-dt", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    let export = hub.debug_log_export("ios 0.1.0 (6)").await;
    assert!(export.contains("route_evict phase=route"), "event should still render:\n{export}");
    assert!(
        !export.contains("reason=resume_active"),
        "dead resume_active token must be removed from DIAG_LOWER_TOKENS (claude MINOR-4):\n{export}"
    );
    hub.clear_transport();
}

#[tokio::test]
async fn p2p_forward_preview_preflight_proxy_generation_pinning_pause_and_suspend() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    // Local fake sidecar that proxies `/api/ws` to FakeGateway and implements `/_hermes-p2p/v1/tcp/<port>`.
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let fake_port = fake.port;

    #[derive(Clone)]
    enum ForwardMode {
        Ok,
        Legacy403,
        Disabled,
        PortNotAllowed,
        ConnectRefused,
        HoldThenOk(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>),
    }
    let mode = Arc::new(Mutex::new(ForwardMode::Ok));
    let forward_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let sidecar = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let sidecar_port = sidecar.local_addr().unwrap().port();
    let mode_srv = mode.clone();
    let req_count_srv = forward_requests.clone();
    let sidecar_task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = sidecar.accept().await else { break };
            let mode = mode_srv.clone();
            let req_count = req_count_srv.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut tmp = [0u8; 512];
                let head_end = loop {
                    let Ok(n) = client.read(&mut tmp).await else { return };
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                };
                let head_str = String::from_utf8_lossy(&head[..head_end]).into_owned();
                let first_line = head_str.lines().next().unwrap_or("");
                if let Some(rest) = first_line.strip_prefix("GET /_hermes-p2p/v1/tcp/") {
                    req_count.fetch_add(1, Ordering::SeqCst);
                    let port_str = rest.split_whitespace().next().unwrap_or("");
                    // Enforce smuggling guard: client must send zero bytes after \r\n\r\n before 101.
                    assert_eq!(
                        head.len(),
                        head_end + 4,
                        "client must not pipeline bytes before 101"
                    );
                    let cur = mode.lock().unwrap().clone();
                    match cur {
                        ForwardMode::Legacy403 => {
                            let _ = client
                                .write_all(
                                    b"HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: 10\r\nConnection: close\r\n\r\nForbidden\n",
                                )
                                .await;
                            return;
                        }
                        ForwardMode::Disabled => {
                            let body = "{\"code\":\"disabled\"}\n";
                            let resp = format!(
                                "HTTP/1.1 403 Forbidden\r\nX-Hermes-P2P-Forward: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = client.write_all(resp.as_bytes()).await;
                            return;
                        }
                        ForwardMode::PortNotAllowed => {
                            let body = "{\"code\":\"port_not_allowed\"}\n";
                            let resp = format!(
                                "HTTP/1.1 403 Forbidden\r\nX-Hermes-P2P-Forward: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = client.write_all(resp.as_bytes()).await;
                            return;
                        }
                        ForwardMode::ConnectRefused => {
                            let body = "{\"code\":\"connect_refused\"}\n";
                            let resp = format!(
                                "HTTP/1.1 502 Bad Gateway\r\nX-Hermes-P2P-Forward: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = client.write_all(resp.as_bytes()).await;
                            return;
                        }
                        ForwardMode::HoldThenOk(entered, release) => {
                            entered.notify_one();
                            release.notified().await;
                        }
                        ForwardMode::Ok => {}
                    }
                    let _ = client
                        .write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\n\
                              Connection: Upgrade\r\n\
                              Upgrade: hermes-p2p-tcp\r\n\
                              X-Hermes-P2P-Forward: 1\r\n\
                              \r\n",
                        )
                        .await;
                    let mut buf = [0u8; 1024];
                    loop {
                        match client.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let req = String::from_utf8_lossy(&buf[..n]);
                                if req.starts_with("GET /hello") {
                                    let body = format!("dev-server:{port_str}");
                                    let resp = format!(
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                        body.len()
                                    );
                                    let _ = client.write_all(resp.as_bytes()).await;
                                    break;
                                } else {
                                    // Raw bidirectional echo (WebSocket/HMR frame bytes).
                                    if client.write_all(&buf[..n]).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // Proxy gateway `/api/*` and `/api/ws` streams to FakeGateway.
                    if let Ok(mut up) = TcpStream::connect(("127.0.0.1", fake_port)).await {
                        if up.write_all(&head).await.is_ok() {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut up).await;
                        }
                    }
                }
            });
        }
    });

    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    let server_key = "88".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), sidecar_port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock.clone())));

    let mut gw = gateway("p2p-fwd", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_device_key_id = Some("p2p-fwd".into());
    gw.p2p_device_public_key = Some("99".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-fwd"), vec![0x88u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    client.connect(gw.id.clone()).await.unwrap();

    // 1. Pre-flight errors surface BEFORE binding any listener.
    *mode.lock().unwrap() = ForwardMode::Legacy403;
    let err = client.forward_preview(gw.id.clone(), 5173).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "This gateway's P2P server is too old for dev-server preview; upgrade hermes-p2p"
    );

    *mode.lock().unwrap() = ForwardMode::Disabled;
    let err = client.forward_preview(gw.id.clone(), 5173).await.unwrap_err();
    assert!(err.to_string().contains("disabled"), "got {err}");

    *mode.lock().unwrap() = ForwardMode::PortNotAllowed;
    let err = client.forward_preview(gw.id.clone(), 5432).await.unwrap_err();
    assert!(err.to_string().contains("not allowed"), "got {err}");

    *mode.lock().unwrap() = ForwardMode::ConnectRefused;
    let err = client.forward_preview(gw.id.clone(), 5173).await.unwrap_err();
    assert!(err.to_string().contains("Nothing is listening on localhost:5173"), "got {err}");

    // 2. Successful pre-flight binds 127.0.0.1:<ephemeral>, proxies HTTP + raw bytes, and shares leases.
    *mode.lock().unwrap() = ForwardMode::Ok;
    let lease1 = client.forward_preview(gw.id.clone(), 5173).await.unwrap();
    let lease2 = client.forward_preview(gw.id.clone(), 5173).await.unwrap();
    assert_eq!(lease1.local_port, lease2.local_port);
    assert_eq!(lease1.generation, lease2.generation);
    assert_ne!(lease1.lease_id, lease2.lease_id);

    // HTTP round-trip over forwarded local listener.
    let mut http_sock = TcpStream::connect(("127.0.0.1", lease1.local_port)).await.unwrap();
    http_sock
        .write_all(b"GET /hello HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut http_reply = String::new();
    http_sock.read_to_string(&mut http_reply).await.unwrap();
    assert!(http_reply.contains("dev-server:5173"), "got {http_reply:?}");

    // Raw bidirectional echo (WebSocket/HMR traffic) over a second local socket.
    let mut ws_sock = TcpStream::connect(("127.0.0.1", lease1.local_port)).await.unwrap();
    ws_sock.write_all(b"hmr-update-payload").await.unwrap();
    let mut echoed = [0u8; 18];
    ws_sock.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"hmr-update-payload");
    drop(ws_sock);

    // Releasing first lease keeps listener alive; releasing second closes it.
    client.release_preview(gw.id.clone(), lease1.clone()).await;
    assert!(TcpStream::connect(("127.0.0.1", lease1.local_port)).await.is_ok());
    client.release_preview(gw.id.clone(), lease2).await;
    assert!(
        TcpStream::connect(("127.0.0.1", lease1.local_port)).await.is_err(),
        "listener must close once last lease is released"
    );

    // 3. Generation pinning across disconnect + reconnect: stale lease cannot close new listener.
    let old_lease = client.forward_preview(gw.id.clone(), 5173).await.unwrap();
    client.disconnect(gw.id.clone());
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        TcpStream::connect(("127.0.0.1", old_lease.local_port)).await.is_err(),
        "disconnect must retire active forward listener"
    );
    client.connect(gw.id.clone()).await.unwrap();
    let new_lease = client.forward_preview(gw.id.clone(), 5173).await.unwrap();
    assert_ne!(old_lease.generation, new_lease.generation);
    client.release_preview(gw.id.clone(), old_lease).await;
    assert!(
        TcpStream::connect(("127.0.0.1", new_lease.local_port)).await.is_ok(),
        "releasing a stale generation lease must not close the new connection's listener"
    );

    // 4. Real suspension (`p2p_suspend`) retires active forward listeners; resume + connect re-acquires cleanly.
    client.p2p_suspend().await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        TcpStream::connect(("127.0.0.1", new_lease.local_port)).await.is_err(),
        "p2p_suspend must retire active preview listeners"
    );
    client.p2p_resume().await;
    client.connect(gw.id.clone()).await.unwrap();
    let post_resume = client.forward_preview(gw.id.clone(), 5173).await.unwrap();
    assert!(TcpStream::connect(("127.0.0.1", post_resume.local_port)).await.is_ok());

    // 5. Pausing gateway retires active listener AND drops an in-flight pre-flight without binding.
    client.set_gateway_paused(gw.id.clone(), true).unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        TcpStream::connect(("127.0.0.1", post_resume.local_port)).await.is_err(),
        "pause must retire active forward listener"
    );
    assert!(client.forward_preview(gw.id.clone(), 5173).await.is_err());

    client.set_gateway_paused(gw.id.clone(), false).unwrap();
    client.connect(gw.id.clone()).await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *mode.lock().unwrap() = ForwardMode::HoldThenOk(entered.clone(), release.clone());
    let client_pf = client.clone();
    let gid_pf = gw.id.clone();
    let preflight_task = tokio::spawn(async move { client_pf.forward_preview(gid_pf, 5173).await });
    entered.notified().await;
    client.set_gateway_paused(gw.id.clone(), true).unwrap();
    release.notify_one();
    let preflight_res = preflight_task.await.unwrap();
    assert!(
        preflight_res.is_err(),
        "pre-flight completed after pause must be dropped without returning a lease"
    );

    sidecar_task.abort();
    client.disconnect_all();
    client.shutdown_p2p();
}

#[tokio::test]
async fn p2p_forward_policy_fetch_caches_and_blocks_disallowed_ports_locally() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    let fake = FakeGateway::start(FakeOptions::default()).await;
    let fake_port = fake.port;

    #[derive(Clone)]
    enum PolicyMode {
        Custom,
        Disabled,
        Legacy403,
    }
    let policy_mode = Arc::new(Mutex::new(PolicyMode::Custom));
    let policy_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let forward_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let sidecar = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let sidecar_port = sidecar.local_addr().unwrap().port();
    let pmode_srv = policy_mode.clone();
    let preq_srv = policy_requests.clone();
    let freq_srv = forward_requests.clone();

    let sidecar_task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = sidecar.accept().await else { break };
            let pmode = pmode_srv.clone();
            let preq = preq_srv.clone();
            let freq = freq_srv.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut tmp = [0u8; 512];
                let head_end = loop {
                    let Ok(n) = client.read(&mut tmp).await else { return };
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                };
                let head_str = String::from_utf8_lossy(&head[..head_end]).into_owned();
                let first_line = head_str.lines().next().unwrap_or("");
                if first_line.starts_with("GET /_hermes-p2p/v1/forward/policy ") {
                    preq.fetch_add(1, Ordering::SeqCst);
                    let cur = pmode.lock().unwrap().clone();
                    match cur {
                        PolicyMode::Custom => {
                            let body = serde_json::json!({
                                "enabled": true,
                                "allow_ranges": [[3000, 3000], [7100, 7199]],
                                "ports_spec": "3000,7100-7199",
                                "hard_deny_ranges": hermes_core::P2P_HARD_DENY_RANGES,
                            })
                            .to_string()
                                + "\n";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nX-Hermes-P2P-Forward: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = client.write_all(resp.as_bytes()).await;
                        }
                        PolicyMode::Disabled => {
                            let body = serde_json::json!({
                                "enabled": false,
                                "allow_ranges": [],
                                "ports_spec": null,
                                "hard_deny_ranges": hermes_core::P2P_HARD_DENY_RANGES,
                            })
                            .to_string()
                                + "\n";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nX-Hermes-P2P-Forward: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = client.write_all(resp.as_bytes()).await;
                        }
                        PolicyMode::Legacy403 => {
                            let _ = client
                                .write_all(
                                    b"HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: 10\r\nConnection: close\r\n\r\nForbidden\n",
                                )
                                .await;
                        }
                    }
                } else if first_line.starts_with("GET /_hermes-p2p/v1/tcp/") {
                    freq.fetch_add(1, Ordering::SeqCst);
                    let _ = client
                        .write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: hermes-p2p-tcp\r\nX-Hermes-P2P-Forward: 1\r\n\r\n",
                        )
                        .await;
                    let mut sink = [0u8; 256];
                    let _ = client.read(&mut sink).await;
                } else if let Ok(mut up) = TcpStream::connect(("127.0.0.1", fake_port)).await {
                    if up.write_all(&head).await.is_ok() {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut up).await;
                    }
                }
            });
        }
    });

    let dir = temp_dir();
    let p2p_store = Arc::new(MemorySecretStore::default());
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        p2p_store.clone(),
    )
    .unwrap();
    let client = HermesClient::new(manager.clone());
    let server_key = "88".repeat(32);
    let mock = MockP2pTransport::new(tokio::runtime::Handle::current(), sidecar_port, server_key.clone());
    client.set_p2p_transport(Arc::new(MockTransportHandle(mock)));

    let mut gw = gateway("p2p-pol", "", None);
    gw.mode = "p2p".into();
    gw.p2p_server_key = Some(server_key);
    gw.p2p_device_key_id = Some("p2p-pol".into());
    gw.p2p_device_public_key = Some("99".repeat(32));
    gw.is_active = true;
    p2p_store
        .write(p2p_device_key_secret_name("p2p-pol"), vec![0x88u8; 32])
        .unwrap();
    manager.add_gateway(gw.clone()).unwrap();

    // 1. Custom policy: fetch + cache, reject 5173 & 5432 locally without dialing tcp forward, allow 7150.
    client.connect(gw.id.clone()).await.unwrap();
    let pol1 = client.fetch_p2p_forward_policy(gw.id.clone()).await.unwrap().unwrap();
    assert_eq!(pol1.ports_spec.as_deref(), Some("3000,7100-7199"));
    assert_eq!(policy_requests.load(Ordering::SeqCst), 1);
    let pol1_cached = client.fetch_p2p_forward_policy(gw.id.clone()).await.unwrap().unwrap();
    assert_eq!(pol1_cached, pol1);
    assert_eq!(policy_requests.load(Ordering::SeqCst), 1, "policy must be cached per conn_gen");

    let err_5173 = client.forward_preview(gw.id.clone(), 5173).await.unwrap_err();
    assert!(err_5173.to_string().contains("Port 5173 is not allowed"), "got {err_5173}");
    let err_5432 = client.forward_preview(gw.id.clone(), 5432).await.unwrap_err();
    assert!(err_5432.to_string().contains("hermes-p2p never forwards"), "got {err_5432}");
    assert_eq!(forward_requests.load(Ordering::SeqCst), 0, "disallowed ports must not dial tcp forward");

    let lease = client.forward_preview(gw.id.clone(), 7150).await.unwrap();
    assert_eq!(forward_requests.load(Ordering::SeqCst), 1);
    client.release_preview(gw.id.clone(), lease).await;

    // 2. Reconnect with P2P_FORWARD=off: cache resets across generations, 3000 fails locally.
    *policy_mode.lock().unwrap() = PolicyMode::Disabled;
    client.disconnect(gw.id.clone());
    client.connect(gw.id.clone()).await.unwrap();
    let pol_off = client.fetch_p2p_forward_policy(gw.id.clone()).await.unwrap().unwrap();
    assert!(!pol_off.enabled);
    assert_eq!(policy_requests.load(Ordering::SeqCst), 2);
    let err_off = client.forward_preview(gw.id.clone(), 3000).await.unwrap_err();
    assert!(err_off.to_string().contains("disabled"), "got {err_off}");
    assert_eq!(forward_requests.load(Ordering::SeqCst), 1, "disabled policy must not dial tcp forward");

    // 3. Reconnect with legacy server (403 without marker): cached as Legacy (Ok(None));
    // hard-denied port 5432 still fails locally, while non-hard-denied 5173 dials tcp forward.
    *policy_mode.lock().unwrap() = PolicyMode::Legacy403;
    client.disconnect(gw.id.clone());
    client.connect(gw.id.clone()).await.unwrap();
    assert_eq!(client.fetch_p2p_forward_policy(gw.id.clone()).await.unwrap(), None);
    assert_eq!(client.fetch_p2p_forward_policy(gw.id.clone()).await.unwrap(), None);
    assert_eq!(policy_requests.load(Ordering::SeqCst), 3, "legacy 403 must be cached per conn_gen");

    assert!(client.forward_preview(gw.id.clone(), 5432).await.is_err());
    assert_eq!(forward_requests.load(Ordering::SeqCst), 1, "hard-denied port must fail locally even on legacy");

    let legacy_lease = client.forward_preview(gw.id.clone(), 5173).await.unwrap();
    assert_eq!(forward_requests.load(Ordering::SeqCst), 2);
    client.release_preview(gw.id.clone(), legacy_lease).await;

    sidecar_task.abort();
    client.disconnect_all();
    client.shutdown_p2p();
}
