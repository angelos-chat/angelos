//! Round-1 review regression & coverage tests for native P2P (Items B, C, D, E, F, J, N, O, Q, R).

mod support;

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hermes_core::p2p::framing::{
    encode_control, encode_eof, encode_frame, encode_reset, encode_window_update, FrameDecoder,
    FrameType, INITIAL_STREAM_WINDOW, WINDOW_REFILL_THRESHOLD,
};
use hermes_core::p2p::invite::encode_invite_code;
use hermes_core::p2p::{p2p_device_key_secret_name, P2pDialErrorKind, P2pHub};
use hermes_core::{
    ConnectionStatus, CronJobAction, DisplayStatus, GatewayListener, HermesClient, HermesError,
    MultiGatewayManager, P2pInboundSink, P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage,
    P2pTransport, P2pTransportError, ScreenListener, ScreenState, ScreenUpdate, SecretStore,
    SecretStoreError, SessionEvent,
};
use serde_json::{json, Value};
use support::{gateway, temp_dir, FakeGateway, FakeOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

// MARK: - Helpers

#[derive(Default)]
struct MemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
    fail_reads_unreadable: AtomicBool,
}

impl MemorySecretStore {
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        self.slots.lock().unwrap().get(name).cloned()
    }
    fn count(&self) -> usize {
        self.slots.lock().unwrap().len()
    }
}

impl SecretStore for MemorySecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        if self.fail_reads_unreadable.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Unreadable {
                message: "simulated locked keychain".into(),
            });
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

struct TcpBridgeTransport {
    runtime: tokio::runtime::Handle,
    port: u16,
    sink: Mutex<Option<Arc<P2pInboundSink>>>,
    generation: AtomicU64,
    decoder: Mutex<FrameDecoder>,
    stream_tx: Mutex<HashMap<u32, tokio::sync::mpsc::UnboundedSender<Option<Vec<u8>>>>>,
    opened_streams: AtomicU32,
    closed_gateways: Mutex<Vec<String>>,
    stall_opens: AtomicBool,
}

impl TcpBridgeTransport {
    fn new(runtime: tokio::runtime::Handle, port: u16) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            port,
            sink: Mutex::new(None),
            generation: AtomicU64::new(0),
            decoder: Mutex::new(FrameDecoder::new()),
            stream_tx: Mutex::new(HashMap::new()),
            opened_streams: AtomicU32::new(0),
            closed_gateways: Mutex::new(Vec::new()),
            stall_opens: AtomicBool::new(false),
        })
    }

    fn emit(&self, gen: u64, bytes: Vec<u8>) {
        if let Some(sink) = self.sink.lock().unwrap().clone() {
            sink.on_ipc_bytes(gen, bytes);
        }
    }
}

struct TcpBridgeHandle(Arc<TcpBridgeTransport>);

impl P2pTransport for TcpBridgeHandle {
    fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
        *self.0.sink.lock().unwrap() = Some(sink);
    }

    fn ensure_started(&self) -> Result<u64, P2pTransportError> {
        let cur = self.0.generation.load(Ordering::SeqCst);
        if cur > 0 {
            return Ok(cur);
        }
        static GEN: AtomicU64 = AtomicU64::new(100);
        let next = GEN.fetch_add(1, Ordering::SeqCst);
        self.0.generation.store(next, Ordering::SeqCst);
        *self.0.decoder.lock().unwrap() = FrameDecoder::new();
        self.0
            .emit(next, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
        Ok(next)
    }

    fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
        if generation != self.0.generation.load(Ordering::SeqCst) {
            return Err(P2pTransportError::StaleGeneration);
        }
        let frames = self
            .0
            .decoder
            .lock()
            .unwrap()
            .push(&data)
            .map_err(|e| P2pTransportError::Failed {
                message: e.to_string(),
            })?;
        for f in frames {
            match f.kind {
                FrameType::Control => {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    match msg["op"].as_str().unwrap_or("") {
                        "open" => {
                            if self.0.stall_opens.load(Ordering::SeqCst) {
                                continue;
                            }
                            let req_id = msg["req_id"].as_u64().unwrap();
                            let sid = msg["stream_id"].as_u64().unwrap() as u32;
                            self.0.opened_streams.fetch_add(1, Ordering::SeqCst);
                            let this = self.0.clone();
                            self.0.runtime.spawn(async move {
                                let Ok(sock) = TcpStream::connect(("127.0.0.1", this.port)).await else {
                                    this.emit(
                                        generation,
                                        encode_control(&json!({
                                            "op": "open_error",
                                            "req_id": req_id,
                                            "stream_id": sid,
                                            "code": "PEER_CONNECTION_FAILED",
                                            "message": "tcp connect failed",
                                        }))
                                        .unwrap(),
                                    );
                                    return;
                                };
                                let (mut reader, mut writer) = sock.into_split();
                                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<Vec<u8>>>();
                                this.stream_tx.lock().unwrap().insert(sid, tx);
                                this.emit(
                                    generation,
                                    encode_control(&json!({
                                        "op": "opened",
                                        "req_id": req_id,
                                        "stream_id": sid,
                                    }))
                                    .unwrap(),
                                );
                                let this_w = this.clone();
                                let w_task = tokio::spawn(async move {
                                    let mut unacked = 0u32;
                                    while let Some(item) = rx.recv().await {
                                        match item {
                                            Some(bytes) => {
                                                if writer.write_all(&bytes).await.is_err() {
                                                    break;
                                                }
                                                unacked += bytes.len() as u32;
                                                if unacked >= WINDOW_REFILL_THRESHOLD {
                                                    this_w.emit(
                                                        generation,
                                                        encode_window_update(sid, unacked).unwrap(),
                                                    );
                                                    unacked = 0;
                                                }
                                            }
                                            None => {
                                                let _ = writer.shutdown().await;
                                                break;
                                            }
                                        }
                                    }
                                });
                                let mut buf = vec![0u8; 16 * 1024];
                                loop {
                                    match reader.read(&mut buf).await {
                                        Ok(0) => {
                                            this.emit(generation, encode_eof(sid).unwrap());
                                            break;
                                        }
                                        Ok(n) => {
                                            this.emit(
                                                generation,
                                                encode_frame(FrameType::Data, sid, &buf[..n]).unwrap(),
                                            );
                                        }
                                        Err(e) => {
                                            this.emit(
                                                generation,
                                                encode_reset(sid, &e.to_string()).unwrap(),
                                            );
                                            break;
                                        }
                                    }
                                }
                                w_task.abort();
                                this.stream_tx.lock().unwrap().remove(&sid);
                            });
                        }
                        "close_gateway" => {
                            if let Some(gid) = msg["gateway_id"].as_str() {
                                self.0.closed_gateways.lock().unwrap().push(gid.to_owned());
                            }
                        }
                        "suspend" => {
                            self.0.emit(
                                generation,
                                encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]}))
                                    .unwrap(),
                            );
                        }
                        "resume" => {
                            self.0.emit(
                                generation,
                                encode_control(&json!({"op": "resumed", "proto": 1, "req_id": msg["req_id"]}))
                                    .unwrap(),
                            );
                        }
                        _ => {}
                    }
                }
                FrameType::Data => {
                    if let Some(tx) = self.0.stream_tx.lock().unwrap().get(&f.stream_id) {
                        let _ = tx.send(Some(f.payload));
                    }
                }
                FrameType::Eof => {
                    if let Some(tx) = self.0.stream_tx.lock().unwrap().get(&f.stream_id) {
                        let _ = tx.send(None);
                    }
                }
                FrameType::Reset => {
                    self.0.stream_tx.lock().unwrap().remove(&f.stream_id);
                }
                FrameType::WindowUpdate => {}
            }
        }
        Ok(())
    }

    fn terminate(&self, generation: u64) {
        if self
            .0
            .generation
            .compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.0.stream_tx.lock().unwrap().clear();
        }
    }

    fn suspend(&self) {}
    fn resume(&self) {}
    fn shutdown(&self) {
        self.0.stream_tx.lock().unwrap().clear();
        self.0.generation.store(0, Ordering::SeqCst);
    }
}

fn setup_p2p_gateway(
    dir: &std::path::Path,
    store: Arc<MemorySecretStore>,
    id: &str,
    server_key: &str,
) -> (Arc<MultiGatewayManager>, Arc<HermesClient>) {
    let manager =
        MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), store.clone())
            .unwrap();
    let mut gw = gateway(id, "", None);
    gw.mode = "p2p".into();
    gw.is_active = true;
    gw.p2p_server_key = Some(server_key.to_owned());
    gw.p2p_device_key_id = Some(id.to_owned());
    gw.p2p_device_public_key = Some("cc".repeat(32));
    store
        .write(p2p_device_key_secret_name(id), vec![0x44; 32])
        .unwrap();
    manager.add_gateway(gw).unwrap();
    let client = HermesClient::new(manager.clone());
    (manager, client)
}

// MARK: - Item B: Never retry non-idempotent POST/PATCH/DELETE after incomplete message

#[tokio::test]
async fn item_b_pooled_post_does_not_retry_after_incomplete_message() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let fake_port = fake.port;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let post_count = Arc::new(AtomicU32::new(0));
    let post_count_srv = post_count.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let posts = post_count_srv.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let hdr_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let head = String::from_utf8_lossy(&buf[..hdr_end]).into_owned();
                    if head.to_ascii_lowercase().contains("upgrade: websocket") {
                        let Ok(mut up) = TcpStream::connect(("127.0.0.1", fake_port)).await else {
                            return;
                        };
                        let _ = up.write_all(&buf).await;
                        let _ = tokio::io::copy_bidirectional(&mut sock, &mut up).await;
                        return;
                    }
                    buf.drain(..hdr_end);
                    if head.starts_with("POST ") {
                        // Server commits the POST mutation, then closes connection without replying!
                        posts.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    let body = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                        body.len()
                    );
                    if sock.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });

    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let (_manager, client) = setup_p2p_gateway(&dir, store, "gw-post", &"11".repeat(32));
    let bridge = TcpBridgeTransport::new(tokio::runtime::Handle::current(), proxy_port);
    client.set_p2p_transport(Arc::new(TcpBridgeHandle(bridge.clone())));
    client.connect("gw-post".into()).await.unwrap();

    // Prime the keep-alive idle pool with one GET request.
    let v = client
        .http_get_json("gw-post".into(), "/api/profiles".into(), None)
        .await
        .unwrap();
    assert_eq!(v, r#"{"ok":true}"#);

    // Send POST over the pooled stream -> server commits POST and drops without reply ->
    // MUST return an error and MUST NOT retry POST!
    let err = client
        .cron_job_action(
            "gw-post".into(),
            "default".into(),
            "job-1".into(),
            CronJobAction::RunNow,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HermesError::Connection { .. }), "expected Connection error, got {err:?}");
    assert_eq!(
        post_count.load(Ordering::SeqCst),
        1,
        "POST must be sent ONCE and never retried after incomplete_message"
    );
    client.disconnect_all();
}

#[tokio::test]
async fn item_r_endpoint_connection_close_stale_get_retry_and_file_download() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let fake_port = fake.port;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let drop_second_on_same_conn = Arc::new(AtomicBool::new(false));
    let force_close_hdr = Arc::new(AtomicBool::new(true));
    let drop_flag = drop_second_on_same_conn.clone();
    let close_flag = force_close_hdr.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let drop_second = drop_flag.clone();
            let close_hdr = close_flag.clone();
            tokio::spawn(async move {
                let mut reqs_on_conn = 0u32;
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let hdr_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let head = String::from_utf8_lossy(&buf[..hdr_end]).into_owned();
                    if head.to_ascii_lowercase().contains("upgrade: websocket") {
                        let Ok(mut up) = TcpStream::connect(("127.0.0.1", fake_port)).await else {
                            return;
                        };
                        let _ = up.write_all(&buf).await;
                        let _ = tokio::io::copy_bidirectional(&mut sock, &mut up).await;
                        return;
                    }
                    buf.drain(..hdr_end);
                    reqs_on_conn += 1;
                    if reqs_on_conn == 2 && drop_second.load(Ordering::SeqCst) {
                        // Drop pooled idle connection on 2nd GET -> safe GET should retry on a fresh stream.
                        return;
                    }
                    if head.contains("/api/fs/download") {
                        let payload = b"hello-p2p-download-bytes-0123456789";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.write_all(payload).await;
                        return;
                    }
                    let conn_val = if close_hdr.load(Ordering::SeqCst) {
                        "close"
                    } else {
                        "keep-alive"
                    };
                    let body = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {conn_val}\r\n\r\n{body}",
                        body.len()
                    );
                    if sock.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                    if close_hdr.load(Ordering::SeqCst) {
                        return;
                    }
                }
            });
        }
    });

    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let (_manager, client) = setup_p2p_gateway(&dir, store, "gw-http", &"12".repeat(32));
    let bridge = TcpBridgeTransport::new(tokio::runtime::Handle::current(), proxy_port);
    client.set_p2p_transport(Arc::new(TcpBridgeHandle(bridge.clone())));
    client.connect("gw-http".into()).await.unwrap();

    // 1. With Connection: close, 3 GETs must open 3 streams (no pooling).
    let before = bridge.opened_streams.load(Ordering::SeqCst);
    for _ in 0..3 {
        client
            .http_get_json("gw-http".into(), "/api/profiles".into(), None)
            .await
            .unwrap();
    }
    assert_eq!(bridge.opened_streams.load(Ordering::SeqCst) - before, 3);

    // 2. With keep-alive and stale drop on 2nd GET, safe GET retries cleanly on a fresh stream.
    force_close_hdr.store(false, Ordering::SeqCst);
    drop_second_on_same_conn.store(true, Ordering::SeqCst);
    client
        .http_get_json("gw-http".into(), "/api/profiles".into(), None)
        .await
        .unwrap();
    let retry_ok = client
        .http_get_json("gw-http".into(), "/api/profiles".into(), None)
        .await
        .unwrap();
    assert_eq!(retry_ok, r#"{"ok":true}"#);

    // 3. Binary file download over P2P (`fs_download` with root="/").
    let dest = dir.join("downloaded.bin");
    let written = client
        .fs_download(
            "gw-http".into(),
            None,
            None,
            "/".into(),
            "/tmp/sample.bin".into(),
            dest.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    assert_eq!(written, 35);
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        b"hello-p2p-download-bytes-0123456789"
    );
    client.disconnect_all();
}

// MARK: - Item C: Terminate zombie generation on proto mismatch, fatal frame, and framing error

#[tokio::test]
async fn item_c_framing_error_fatal_and_proto_mismatch_terminate_and_recover() {
    struct ZombieTestTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        active_gen: AtomicU64,
        next_gen: AtomicU64,
        terminated: Mutex<Vec<u64>>,
        /// Protocol version emitted on ready for gen 1 (2 = mismatch), gen >= 2 emits 1.
        gen1_proto: u64,
        decoder: Mutex<FrameDecoder>,
    }

    impl P2pTransport for ZombieTestTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }

        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let cur = self.active_gen.load(Ordering::SeqCst);
            if cur > 0 {
                return Ok(cur);
            }
            let gen = self.next_gen.fetch_add(1, Ordering::SeqCst);
            self.active_gen.store(gen, Ordering::SeqCst);
            *self.decoder.lock().unwrap() = FrameDecoder::new();
            let proto = if gen == 1 { self.gen1_proto } else { 1 };
            let ready = encode_control(&json!({"op": "ready", "proto": proto})).unwrap();
            self.sink
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_ipc_bytes(gen, ready);
            Ok(gen)
        }

        fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            if generation != self.active_gen.load(Ordering::SeqCst) {
                return Err(P2pTransportError::StaleGeneration);
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                if f.kind == FrameType::Control {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    if msg["op"] == "open" {
                        let opened = encode_control(&json!({
                            "op": "opened",
                            "req_id": msg["req_id"],
                            "stream_id": msg["stream_id"],
                        }))
                        .unwrap();
                        self.sink
                            .lock()
                            .unwrap()
                            .as_ref()
                            .unwrap()
                            .on_ipc_bytes(generation, opened);
                    }
                }
            }
            Ok(())
        }

        fn terminate(&self, generation: u64) {
            self.terminated.lock().unwrap().push(generation);
            let _ = self.active_gen.compare_exchange(
                generation,
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {
            self.active_gen.store(0, Ordering::SeqCst);
        }
    }

    let hub = P2pHub::new();
    let t = Arc::new(ZombieTestTransport {
        sink: Mutex::new(None),
        active_gen: AtomicU64::new(0),
        next_gen: AtomicU64::new(1),
        terminated: Mutex::new(Vec::new()),
        gen1_proto: 2,
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t.clone());

    // 1. Proto mismatch on gen 1 -> fails fast with PROTO_MISMATCH AND terminates gen 1!
    let err = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .err()
        .expect("proto mismatch must fail");
    assert_eq!(err.kind, P2pDialErrorKind::Fatal);
    assert_eq!(err.raw_code.as_deref(), Some("PROTO_MISMATCH"));
    assert_eq!(*t.terminated.lock().unwrap(), vec![1]);

    // 2. Next open_stream starts fresh gen 2 (proto 1) and succeeds immediately!
    let mut s2 = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("gen 2 must open cleanly after gen 1 terminated");
    assert_eq!(s2.generation(), 2);

    // 3. Fatal control frame on gen 2 -> resets s2 AND calls terminate(2) -> gen 3 recovers!
    t.sink
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .on_ipc_bytes(2, encode_control(&json!({"op": "fatal", "message": "boom"})).unwrap());
    let mut b = [0u8; 8];
    assert!(s2.read(&mut b).await.is_err());
    assert_eq!(*t.terminated.lock().unwrap(), vec![1, 2]);

    let mut s3 = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("gen 3 must recover after fatal frame");
    assert_eq!(s3.generation(), 3);

    // 4. Decoder framing error on gen 3 -> resets s3 AND calls terminate(3) -> gen 4 recovers!
    t.sink
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .on_ipc_bytes(3, vec![0x99, 0, 0, 0, 1, 0, 0, 0, 0]);
    assert!(s3.read(&mut b).await.is_err());
    assert_eq!(*t.terminated.lock().unwrap(), vec![1, 2, 3]);

    let s4 = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("gen 4 must recover after framing error");
    assert_eq!(s4.generation(), 4);
}

// MARK: - Item D: Serialized suspend/resume & network_changed while suspended

#[tokio::test]
async fn item_d_concurrent_suspend_resume_and_network_change_while_suspended() {
    struct LifecycleTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        started: AtomicBool,
        delay_suspend_ack: AtomicBool,
        is_suspended: AtomicBool,
        suspend_calls: AtomicU32,
        resume_calls: AtomicU32,
        ipc_resume_frames: AtomicU32,
        decoder: Mutex<FrameDecoder>,
    }

    impl P2pTransport for LifecycleTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if !self.started.swap(true, Ordering::SeqCst) {
                self.sink
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                if f.kind == FrameType::Control {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    match msg["op"].as_str().unwrap_or("") {
                        "open" => {
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "req_id": msg["req_id"],
                                    "stream_id": msg["stream_id"],
                                }))
                                .unwrap(),
                            );
                        }
                        "suspend" => {
                            if !self.delay_suspend_ack.load(Ordering::SeqCst) {
                                self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                    gen,
                                    encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                                );
                            }
                        }
                        "resume" => {
                            self.ipc_resume_frames.fetch_add(1, Ordering::SeqCst);
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "resumed", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                            );
                        }
                        _ => {}
                    }
                }
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {
            self.suspend_calls.fetch_add(1, Ordering::SeqCst);
            self.is_suspended.store(true, Ordering::SeqCst);
        }
        fn resume(&self) {
            self.resume_calls.fetch_add(1, Ordering::SeqCst);
            self.is_suspended.store(false, Ordering::SeqCst);
        }
        fn shutdown(&self) {}
    }

    let hub = P2pHub::new();
    let t = Arc::new(LifecycleTransport {
        sink: Mutex::new(None),
        started: AtomicBool::new(false),
        delay_suspend_ack: AtomicBool::new(true),
        is_suspended: AtomicBool::new(false),
        suspend_calls: AtomicU32::new(0),
        resume_calls: AtomicU32::new(0),
        ipc_resume_frames: AtomicU32::new(0),
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t.clone());
    // Boot gen 1 so ready_generations contains 1.
    let _s = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();

    // Race 1: slow suspend() concurrently superseded by resume() -> MUST end Active, never Suspended!
    let hub_s = hub.clone();
    let suspend_task = tokio::spawn(async move { hub_s.suspend().await });
    tokio::time::sleep(Duration::from_millis(25)).await;
    hub.resume().await;
    suspend_task.await.unwrap();

    assert!(!hub.is_suspended(), "hub desired state must be Active");
    assert!(
        !t.is_suspended.load(Ordering::SeqCst),
        "late suspend() must NOT override newer resume()"
    );
    assert_eq!(
        t.suspend_calls.load(Ordering::SeqCst),
        0,
        "superseded suspend() must skip transport.suspend()"
    );

    // Race 2: completed suspend() followed by on_network_changed() -> MUST stay Suspended!
    t.delay_suspend_ack.store(false, Ordering::SeqCst);
    hub.suspend().await;
    assert!(hub.is_suspended());
    assert!(t.is_suspended.load(Ordering::SeqCst));

    let resumes_before = t.resume_calls.load(Ordering::SeqCst);
    let ipc_resumes_before = t.ipc_resume_frames.load(Ordering::SeqCst);
    hub.on_network_changed().await;
    assert!(hub.is_suspended());
    assert!(t.is_suspended.load(Ordering::SeqCst));
    assert_eq!(t.resume_calls.load(Ordering::SeqCst), resumes_before);
    assert_eq!(t.ipc_resume_frames.load(Ordering::SeqCst), ipc_resumes_before);

    // Once resumed to Active, on_network_changed() DOES re-announce via IPC resume.
    hub.resume().await;
    let ipc_after_resume = t.ipc_resume_frames.load(Ordering::SeqCst);
    hub.on_network_changed().await;
    assert_eq!(t.ipc_resume_frames.load(Ordering::SeqCst), ipc_after_resume + 1);
}

// MARK: - Item E: Durable detached redemption (cancel after send, save failure after ok, reject cleanup, retry keeps identity)

#[derive(Clone)]
enum MockInviteReply {
    GatedOk {
        gate: Arc<Notify>,
        request_seen: Arc<Notify>,
        label: String,
    },
    ImmediateOk {
        label: String,
        on_request_seen: Option<Arc<dyn Fn() + Send + Sync>>,
    },
    Reject(String),
    DropAfterRead,
    StallForever,
    RawLine(String),
}

struct InviteRedeemTransport {
    runtime: tokio::runtime::Handle,
    sink: Mutex<Option<Arc<P2pInboundSink>>>,
    decoder: Mutex<FrameDecoder>,
    started: AtomicBool,
    reply_mode: Mutex<MockInviteReply>,
    observed_device_seeds: Mutex<Vec<String>>,
}

impl InviteRedeemTransport {
    fn new(runtime: tokio::runtime::Handle, mode: MockInviteReply) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            started: AtomicBool::new(false),
            reply_mode: Mutex::new(mode),
            observed_device_seeds: Mutex::new(Vec::new()),
        })
    }

    fn set_mode(&self, mode: MockInviteReply) {
        *self.reply_mode.lock().unwrap() = mode;
    }
}

struct InviteRedeemHandle(Arc<InviteRedeemTransport>);

impl P2pTransport for InviteRedeemHandle {
    fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
        *self.0.sink.lock().unwrap() = Some(sink);
    }
    fn ensure_started(&self) -> Result<u64, P2pTransportError> {
        if !self.0.started.swap(true, Ordering::SeqCst) {
            self.0.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                1,
                encode_control(&json!({"op": "ready", "proto": 1})).unwrap(),
            );
        }
        Ok(1)
    }
    fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
        let frames = self.0.decoder.lock().unwrap().push(&data).unwrap();
        for f in frames {
            match f.kind {
                FrameType::Control => {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    if msg["op"] == "open" {
                        if let Some(seed) = msg["device_seed"].as_str() {
                            self.0.observed_device_seeds.lock().unwrap().push(seed.to_owned());
                        }
                        self.0.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "req_id": msg["req_id"],
                                "stream_id": msg["stream_id"],
                            }))
                            .unwrap(),
                        );
                    }
                }
                FrameType::Data => {
                    let mode = self.0.reply_mode.lock().unwrap().clone();
                    let sink = self.0.sink.lock().unwrap().clone().unwrap();
                    let sid = f.stream_id;
                    self.0.runtime.spawn(async move {
                        match mode {
                            MockInviteReply::GatedOk {
                                gate,
                                request_seen,
                                label,
                            } => {
                                request_seen.notify_one();
                                gate.notified().await;
                                let line = format!("{}\n", json!({"ok": true, "label": label}));
                                sink.on_ipc_bytes(
                                    gen,
                                    encode_frame(FrameType::Data, sid, line.as_bytes()).unwrap(),
                                );
                                sink.on_ipc_bytes(gen, encode_eof(sid).unwrap());
                            }
                            MockInviteReply::ImmediateOk {
                                label,
                                on_request_seen,
                            } => {
                                if let Some(cb) = on_request_seen {
                                    cb();
                                }
                                let line = format!("{}\n", json!({"ok": true, "label": label}));
                                sink.on_ipc_bytes(
                                    gen,
                                    encode_frame(FrameType::Data, sid, line.as_bytes()).unwrap(),
                                );
                                sink.on_ipc_bytes(gen, encode_eof(sid).unwrap());
                            }
                            MockInviteReply::Reject(err_code) => {
                                let line = format!("{}\n", json!({"ok": false, "error": err_code}));
                                sink.on_ipc_bytes(
                                    gen,
                                    encode_frame(FrameType::Data, sid, line.as_bytes()).unwrap(),
                                );
                                sink.on_ipc_bytes(gen, encode_eof(sid).unwrap());
                            }
                            MockInviteReply::DropAfterRead => {
                                sink.on_ipc_bytes(gen, encode_eof(sid).unwrap());
                            }
                            MockInviteReply::StallForever => {}
                            MockInviteReply::RawLine(raw) => {
                                sink.on_ipc_bytes(
                                    gen,
                                    encode_frame(FrameType::Data, sid, raw.as_bytes()).unwrap(),
                                );
                                sink.on_ipc_bytes(gen, encode_eof(sid).unwrap());
                            }
                        }
                    });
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

#[tokio::test]
async fn item_e_cancel_after_send_completes_detached_without_stranding_seed() {
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let manager =
        MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), store.clone())
            .unwrap();
    let client = HermesClient::new(manager.clone());

    let gate = Arc::new(Notify::new());
    let request_seen = Arc::new(Notify::new());
    let transport = InviteRedeemTransport::new(
        tokio::runtime::Handle::current(),
        MockInviteReply::GatedOk {
            gate: gate.clone(),
            request_seen: request_seen.clone(),
            label: "DetachedMac".into(),
        },
    );
    client.set_p2p_transport(Arc::new(InviteRedeemHandle(transport.clone())));

    let server_key = "21".repeat(32);
    let (_json, code) =
        encode_invite_code(&server_key, &[0x11u8; 32], 1_893_456_000, Some("Office"), None)
            .unwrap();

    // Start redemption, wait until request is sent, verify pending gateway + seed are ALREADY persisted,
    // then DROP/CANCEL the caller future!
    let client_for_task = client.clone();
    let redeem_handle = tokio::spawn(async move {
        client_for_task
            .redeem_p2p_invite(code, None, "Ana".into(), true, 5_000, Box::new(NoopRedeemListener))
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), request_seen.notified())
        .await
        .expect("redemption request should be sent");

    // Before the reply arrives, BOTH the pending gateway AND the device seed MUST already exist!
    let pre_gateways = manager.list_gateways();
    assert_eq!(pre_gateways.len(), 1, "pending gateway must be persisted BEFORE sending");
    assert!(pre_gateways[0].p2p_pending, "gateway must start pending=true before send");
    assert_eq!(store.count(), 1, "device seed must be persisted BEFORE sending");

    // Cancel caller future (simulating Android Activity recreation / UI cancellation).
    redeem_handle.abort();
    let _ = redeem_handle.await;

    // Release the server reply; the detached core task MUST finish and mark the gateway paired!
    gate.notify_one();
    let mut paired = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let gws = manager.list_gateways();
        if gws.len() == 1 && !gws[0].p2p_pending && gws[0].p2p_label.as_deref() == Some("DetachedMac") {
            paired = true;
            break;
        }
    }
    assert!(paired, "detached redeem task must finish marking gateway paired after caller cancel");
    assert_eq!(store.count(), 1);
}

#[tokio::test]
async fn item_e_save_failure_after_ok_preserves_recoverable_pending_gateway() {
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let manager =
        MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), store.clone())
            .unwrap();
    let client = HermesClient::new(manager.clone());

    // Make config_dir read-only right AFTER the pending record was persisted & request sent,
    // so `mark_p2p_paired` fails when trying to write gateways.json.tmp after `{"ok":true}`!
    let dir_for_cb = dir.clone();
    let transport = InviteRedeemTransport::new(
        tokio::runtime::Handle::current(),
        MockInviteReply::ImmediateOk {
            label: "DiskFullDev".into(),
            on_request_seen: Some(Arc::new(move || {
                let _ = std::fs::set_permissions(&dir_for_cb, std::fs::Permissions::from_mode(0o500));
            })),
        },
    );
    client.set_p2p_transport(Arc::new(InviteRedeemHandle(transport)));

    let server_key = "22".repeat(32);
    let (_json, code) =
        encode_invite_code(&server_key, &[0x22u8; 32], 1_893_456_000, Some("DiskBox"), None)
            .unwrap();

    let outcome = client
        .redeem_p2p_invite(code, None, "Ana".into(), true, 5_000, Box::new(NoopRedeemListener))
        .await;
    // Always restore directory permissions so temp cleanup succeeds.
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));

    let outcome = outcome.expect("post-ok save failure must degrade to recoverable Pending, not strand seed");
    let gw = match outcome {
        P2pRedeemOutcome::Pending { gateway, .. } => gateway,
        other => panic!("expected Pending on post-ok save failure, got {other:?}"),
    };
    assert!(gw.p2p_pending);
    assert_eq!(store.count(), 1, "device seed must remain preserved");
    let stored = manager.get_gateway(gw.id.clone()).expect("pending gateway must remain in manager");
    assert!(stored.p2p_pending);
    assert_eq!(stored.p2p_device_key_id, gw.p2p_device_key_id);
}

#[tokio::test]
async fn item_e_definite_rejects_cleanup_and_retry_keeps_same_identity() {
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let manager =
        MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), store.clone())
            .unwrap();
    let client = HermesClient::new(manager.clone());
    let transport = InviteRedeemTransport::new(
        tokio::runtime::Handle::current(),
        MockInviteReply::Reject("invalid".into()),
    );
    client.set_p2p_transport(Arc::new(InviteRedeemHandle(transport.clone())));

    let server_key = "23".repeat(32);
    let (_json, code) =
        encode_invite_code(&server_key, &[0x33u8; 32], 1_893_456_000, Some("RetryBox"), None)
            .unwrap();

    // 1. All 5 definite server rejects remove BOTH provisional gateway AND device seed.
    for err_code in ["invalid", "expired", "used", "busy", "bad_request"] {
        transport.set_mode(MockInviteReply::Reject(err_code.into()));
        let err = client
            .redeem_p2p_invite(
                code.clone(),
                None,
                "Ana".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, HermesError::Refused { .. }), "{err_code}: {err:?}");
        assert!(manager.list_gateways().is_empty(), "{err_code}: provisional gateway must be removed");
        assert_eq!(store.count(), 0, "{err_code}: provisional seed must be deleted");
    }

    // 2. Ambiguous drop -> saves pending gateway + seed; retrying the SAME invite reuses the
    //    EXACT same gateway id, device_key_id, device_public_key, and 32-byte seed!
    transport.observed_device_seeds.lock().unwrap().clear();
    transport.set_mode(MockInviteReply::DropAfterRead);
    let first = client
        .redeem_p2p_invite(
            code.clone(),
            None,
            "Ana".into(),
            true,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
        .unwrap();
    let pending_gw = match first {
        P2pRedeemOutcome::Pending { gateway, .. } => gateway,
        other => panic!("expected Pending, got {other:?}"),
    };
    let seed_after_first = store
        .get(&p2p_device_key_secret_name(pending_gw.p2p_device_key_id.as_deref().unwrap()))
        .unwrap();

    // Retry with same invite code -> server now returns ok:true -> MUST reuse exact same identity!
    transport.set_mode(MockInviteReply::ImmediateOk {
        label: "RecoveredMac".into(),
        on_request_seen: None,
    });
    let second = client
        .redeem_p2p_invite(
            code.clone(),
            None,
            "Ana".into(),
            true,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
        .unwrap();
    let paired_gw = match second {
        P2pRedeemOutcome::Paired { gateway } => gateway,
        other => panic!("expected Paired on retry, got {other:?}"),
    };
    assert_eq!(paired_gw.id, pending_gw.id, "retry must reuse the pending gateway id");
    assert_eq!(paired_gw.p2p_device_key_id, pending_gw.p2p_device_key_id);
    assert_eq!(paired_gw.p2p_device_public_key, pending_gw.p2p_device_public_key);
    assert!(!paired_gw.p2p_pending);
    assert_eq!(paired_gw.p2p_label.as_deref(), Some("RecoveredMac"));
    assert_eq!(store.count(), 1, "retry must NEVER mint a second seed");
    assert_eq!(
        store
            .get(&p2p_device_key_secret_name(paired_gw.p2p_device_key_id.as_deref().unwrap()))
            .unwrap(),
        seed_after_first
    );
    let seeds_sent = transport.observed_device_seeds.lock().unwrap().clone();
    assert_eq!(seeds_sent.len(), 2);
    assert_eq!(seeds_sent[0], seeds_sent[1], "both dials must present the exact same device key");

    // 3. Malformed, oversized (>4 KiB), and timeout replies all degrade to Pending safely (Item R).
    for (idx, mode) in [
        MockInviteReply::RawLine("not-json-at-all\n".into()),
        MockInviteReply::RawLine(format!("{}\n", "x".repeat(5000))),
        MockInviteReply::StallForever,
    ]
    .into_iter()
    .enumerate()
    {
        let (_j, c) = encode_invite_code(
            &server_key,
            &[(0x60 + idx as u8); 32],
            1_893_456_000,
            Some(&format!("Ambig-{idx}")),
            None,
        )
        .unwrap();
        transport.set_mode(mode);
        let out = client
            .redeem_p2p_invite(c, None, "Ana".into(), false, 1_000, Box::new(NoopRedeemListener))
            .await
            .unwrap();
        assert!(matches!(out, P2pRedeemOutcome::Pending { .. }), "case {idx}: expected Pending");
    }
}

// MARK: - Item F: No busy-spin on Backpressure + no lost WINDOW_UPDATE / EOF + async backoff

#[tokio::test]
async fn item_f_poll_write_does_not_busy_spin_on_backpressure_and_wakes_on_ipc_writable() {
    struct BackpressureTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        blocked: AtomicBool,
        data_send_attempts: AtomicU32,
        received_data: Mutex<Vec<u8>>,
        decoder: Mutex<FrameDecoder>,
    }

    impl P2pTransport for BackpressureTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.sink
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            // Inspect frame type (byte 0) before deciding backpressure on DATA frames.
            if data.first() == Some(&(FrameType::Data as u8)) {
                self.data_send_attempts.fetch_add(1, Ordering::SeqCst);
                if self.blocked.load(Ordering::SeqCst) {
                    return Err(P2pTransportError::Backpressure);
                }
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "req_id": msg["req_id"],
                                    "stream_id": msg["stream_id"],
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    FrameType::Data => {
                        self.received_data.lock().unwrap().extend_from_slice(&f.payload);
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
    let t = Arc::new(BackpressureTransport {
        sink: Mutex::new(None),
        blocked: AtomicBool::new(true),
        data_send_attempts: AtomicU32::new(0),
        received_data: Mutex::new(Vec::new()),
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t.clone());

    let mut stream = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();

    let writer = tokio::spawn(async move {
        // Under the unified hub-owned OutboundQueue, the first write accepts one frame into the
        // queue (hitting Backpressure once inside drain_outbound); a second write and flush park
        // on the queue waiter without busy-spinning until `on_ipc_writable` drains it.
        stream.write_all(b"no-busy-").await.unwrap();
        stream.write_all(b"spin").await.unwrap();
        stream.flush().await.unwrap();
    });

    // Wait 60ms while blocked: a parked waker makes ~1 attempt (busy-spin makes thousands!).
    tokio::time::sleep(Duration::from_millis(60)).await;
    let attempts_while_blocked = t.data_send_attempts.load(Ordering::SeqCst);
    assert!(
        attempts_while_blocked <= 2,
        "poll_write busy-spun under Backpressure ({attempts_while_blocked} send_ipc attempts in 60ms)"
    );
    assert!(!writer.is_finished(), "writer must remain parked until on_ipc_writable");

    // Unblock and signal writable -> writer wakes immediately and delivers payload!
    t.blocked.store(false, Ordering::SeqCst);
    t.sink.lock().unwrap().as_ref().unwrap().on_ipc_writable(1);

    tokio::time::timeout(Duration::from_secs(2), writer)
        .await
        .expect("writer must wake on on_ipc_writable")
        .unwrap();
    assert_eq!(*t.received_data.lock().unwrap(), b"no-busy-spin");
}

#[tokio::test]
async fn item_f_backpressure_retains_window_update_and_eof_until_writable() {
    struct ControlBpTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        blocked: AtomicBool,
        seen_window_updates: Mutex<Vec<u32>>,
        seen_eof: AtomicBool,
        decoder: Mutex<FrameDecoder>,
    }

    impl P2pTransport for ControlBpTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.sink
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            if self.blocked.load(Ordering::SeqCst) {
                return Err(P2pTransportError::Backpressure);
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "req_id": msg["req_id"],
                                    "stream_id": msg["stream_id"],
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    FrameType::WindowUpdate => {
                        let delta = u32::from_be_bytes([
                            f.payload[0],
                            f.payload[1],
                            f.payload[2],
                            f.payload[3],
                        ]);
                        self.seen_window_updates.lock().unwrap().push(delta);
                    }
                    FrameType::Eof => {
                        self.seen_eof.store(true, Ordering::SeqCst);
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
    let t = Arc::new(ControlBpTransport {
        sink: Mutex::new(None),
        blocked: AtomicBool::new(false),
        seen_window_updates: Mutex::new(Vec::new()),
        seen_eof: AtomicBool::new(false),
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t.clone());

    let mut stream = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    let sid = stream.stream_id();

    // Push 64 KiB inbound (WINDOW_REFILL_THRESHOLD) into stream before enabling Backpressure.
    t.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
        1,
        encode_frame(FrameType::Data, sid, &vec![0x7Au8; WINDOW_REFILL_THRESHOLD as usize]).unwrap(),
    );

    // Now block outbound IPC!
    t.blocked.store(true, Ordering::SeqCst);

    // Reading 64 KiB queues WINDOW_UPDATE(65536) instead of dropping it on Backpressure!
    let mut read_buf = vec![0u8; WINDOW_REFILL_THRESHOLD as usize];
    stream.read_exact(&mut read_buf).await.unwrap();
    assert!(t.seen_window_updates.lock().unwrap().is_empty());

    // Calling shutdown() while backpressured MUST park until writable and MUST NOT drop EOF!
    let shutdown_task = tokio::spawn(async move {
        stream.shutdown().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !shutdown_task.is_finished(),
        "poll_shutdown must NOT return Ready and drop EOF while backpressured"
    );
    assert!(!t.seen_eof.load(Ordering::SeqCst));

    // Unblock and signal writable -> BOTH queued WINDOW_UPDATE and EOF MUST be delivered!
    t.blocked.store(false, Ordering::SeqCst);
    t.sink.lock().unwrap().as_ref().unwrap().on_ipc_writable(1);

    tokio::time::timeout(Duration::from_secs(2), shutdown_task)
        .await
        .expect("shutdown must finish after on_ipc_writable")
        .unwrap();
    assert_eq!(*t.seen_window_updates.lock().unwrap(), vec![WINDOW_REFILL_THRESHOLD]);
    assert!(t.seen_eof.load(Ordering::SeqCst), "EOF frame must never be dropped on Backpressure");
}

#[tokio::test]
async fn item_f_ensure_started_backoff_respects_caller_timeout_without_blocking() {
    struct BackoffTransport;
    impl P2pTransport for BackoffTransport {
        fn attach_sink(&self, _: Arc<P2pInboundSink>) {}
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            Err(P2pTransportError::Backoff {
                retry_after_ms: 5_000,
            })
        }
        fn send_ipc(&self, _: u64, _: Vec<u8>) -> Result<(), P2pTransportError> {
            Err(P2pTransportError::Closed)
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let hub = P2pHub::new();
    hub.set_transport(Arc::new(BackoffTransport));
    let started = std::time::Instant::now();
    let err = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_millis(120), false)
        .await
        .err()
        .expect("should time out under 120ms budget");
    assert_eq!(err.kind, P2pDialErrorKind::Timeout);
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "must not sleep 5s synchronously"
    );
}

// MARK: - Item J: Rust push_data rejects inbound bytes beyond granted receive window

#[tokio::test]
async fn item_j_push_data_rejects_inbound_bytes_beyond_granted_credit() {
    struct WindowCheckTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        resets: Mutex<Vec<(u32, String)>>,
        decoder: Mutex<FrameDecoder>,
    }
    impl P2pTransport for WindowCheckTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            self.sink
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "req_id": msg["req_id"],
                                    "stream_id": msg["stream_id"],
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    FrameType::Reset => {
                        self.resets.lock().unwrap().push((
                            f.stream_id,
                            String::from_utf8_lossy(&f.payload).into_owned(),
                        ));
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
    let t = Arc::new(WindowCheckTransport {
        sink: Mutex::new(None),
        resets: Mutex::new(Vec::new()),
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t.clone());

    let mut stream = hub
        .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    let sid = stream.stream_id();
    let chunk = vec![0x42u8; 64 * 1024];
    let sink = t.sink.lock().unwrap().clone().unwrap();

    // Send full 256 KiB initial receive window (allowed).
    for _ in 0..(INITIAL_STREAM_WINDOW / (64 * 1024)) {
        sink.on_ipc_bytes(1, encode_frame(FrameType::Data, sid, &chunk).unwrap());
    }
    assert!(t.resets.lock().unwrap().is_empty());

    // Push 1 extra byte beyond granted credit without reading -> MUST reset stream!
    sink.on_ipc_bytes(1, encode_frame(FrameType::Data, sid, &[0x99]).unwrap());
    let resets = t.resets.lock().unwrap().clone();
    assert_eq!(resets, vec![(sid, "window_exceeded".to_owned())]);

    // After draining queued bytes, stream must report ConnectionReset error!
    let mut drain = vec![0u8; INITIAL_STREAM_WINDOW as usize];
    stream.read_exact(&mut drain).await.unwrap();
    let mut one = [0u8; 1];
    let err = stream.read(&mut one).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionReset);
}

// MARK: - Item N: update_gateway preserves authoritative stored P2P fields

#[test]
fn item_n_update_gateway_preserves_stored_p2p_fields_and_clears_ssh() {
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let manager =
        MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), store).unwrap();

    let server_key = "33".repeat(32);
    let dev_pub = "44".repeat(32);
    let mut gw = gateway("p2p-edit", "", None);
    gw.mode = "p2p".into();
    gw.name = "Original".into();
    gw.p2p_server_key = Some(server_key.clone());
    gw.p2p_bootstrap = Some(vec!["127.0.0.1:49737".into()]);
    gw.p2p_device_key_id = Some("key-slot-1".into());
    gw.p2p_device_public_key = Some(dev_pub.clone());
    gw.p2p_label = Some("MacBook".into());
    gw.p2p_pending = false;
    manager.add_gateway(gw.clone()).unwrap();

    // Simulate a stale UI editor submitting old p2p_pending=true, altered server key, cleared label, and bogus ssh_host.
    let mut edited = gw;
    edited.name = "Renamed".into();
    edited.operator_name = "NewOp".into();
    edited.p2p_pending = true;
    edited.p2p_server_key = Some("ff".repeat(32));
    edited.p2p_label = None;
    edited.p2p_bootstrap = None;
    edited.ssh_host = Some("stale-ssh-host".into());
    manager.update_gateway(edited).unwrap();

    let after = manager.get_gateway("p2p-edit".into()).unwrap();
    assert_eq!(after.name, "Renamed");
    assert_eq!(after.operator_name, "NewOp");
    assert!(!after.p2p_pending, "editor save must NOT reset p2p_pending back to true");
    assert_eq!(after.p2p_server_key.as_deref(), Some(server_key.as_str()));
    assert_eq!(after.p2p_device_key_id.as_deref(), Some("key-slot-1"));
    assert_eq!(after.p2p_device_public_key.as_deref(), Some(dev_pub.as_str()));
    assert_eq!(after.p2p_label.as_deref(), Some("MacBook"));
    assert_eq!(after.p2p_bootstrap, Some(vec!["127.0.0.1:49737".into()]));
    assert_eq!(after.ssh_host, None, "P2P configs must not carry ssh_host");
}

// MARK: - Item Q: probe_p2p_gateway Drop guard cleans up on cancellation

#[tokio::test]
async fn item_q_probe_p2p_gateway_cancellation_closes_probe_streams() {
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let (_manager, client) = setup_p2p_gateway(&dir, store, "gw-probe", &"55".repeat(32));
    let bridge = TcpBridgeTransport::new(tokio::runtime::Handle::current(), 1);
    bridge.stall_opens.store(true, Ordering::SeqCst);
    client.set_p2p_transport(Arc::new(TcpBridgeHandle(bridge.clone())));

    let client_task = client.clone();
    let probe = tokio::spawn(async move {
        client_task.probe_p2p_gateway("gw-probe".into(), 10_000).await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    probe.abort();
    let _ = probe.await;

    let closed = bridge.closed_gateways.lock().unwrap().clone();
    assert!(
        closed.iter().any(|g| g.starts_with("p2p-probe-")),
        "cancelling probe_p2p_gateway must run Drop guard and close probe streams; closed={closed:?}"
    );
}

// MARK: - Item R: Transport invariants, fatal missing/unreadable device key, and screen over P2P

#[tokio::test]
async fn item_r_transport_stale_bytes_cancel_isolation_and_halfclose_vs_reset() {
    struct InspectTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        gen: AtomicU64,
        resets: Mutex<Vec<(u32, String)>>,
        closed_gws: Mutex<Vec<String>>,
        hold_open: AtomicBool,
        decoder: Mutex<FrameDecoder>,
    }
    impl P2pTransport for InspectTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let cur = self.gen.load(Ordering::SeqCst);
            if cur > 0 {
                return Ok(cur);
            }
            let next = 1;
            self.gen.store(next, Ordering::SeqCst);
            self.sink
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_ipc_bytes(next, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            Ok(next)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        match msg["op"].as_str().unwrap_or("") {
                            "open" if !self.hold_open.load(Ordering::SeqCst) => {
                                self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                    gen,
                                    encode_control(&json!({
                                        "op": "opened",
                                        "req_id": msg["req_id"],
                                        "stream_id": msg["stream_id"],
                                    }))
                                    .unwrap(),
                                );
                            }
                            "close_gateway" => {
                                if let Some(gid) = msg["gateway_id"].as_str() {
                                    self.closed_gws.lock().unwrap().push(gid.to_owned());
                                }
                            }
                            _ => {}
                        }
                    }
                    FrameType::Reset => {
                        self.resets.lock().unwrap().push((
                            f.stream_id,
                            String::from_utf8_lossy(&f.payload).into_owned(),
                        ));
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
    let t = Arc::new(InspectTransport {
        sink: Mutex::new(None),
        gen: AtomicU64::new(0),
        resets: Mutex::new(Vec::new()),
        closed_gws: Mutex::new(Vec::new()),
        hold_open: AtomicBool::new(false),
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t.clone());

    // 1. close_gateway_streams isolation: gw-A resets while gw-B remains healthy.
    let mut s_a = hub
        .open_stream("gw-A", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    let mut s_b = hub
        .open_stream("gw-B", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    hub.close_gateway_streams("gw-A");
    let mut tmp = [0u8; 4];
    assert!(s_a.read(&mut tmp).await.is_err(), "gw-A stream must reset");
    let sink = t.sink.lock().unwrap().clone().unwrap();
    sink.on_ipc_bytes(1, encode_frame(FrameType::Data, s_b.stream_id(), b"ok").unwrap());
    let n = s_b.read(&mut tmp).await.unwrap();
    assert_eq!(&tmp[..n], b"ok", "gw-B stream must stay unaffected");

    // 2. Clean half-close (write EOF + read EOF) does NOT send RESET on drop; unclean drop DOES send RESET.
    t.resets.lock().unwrap().clear();
    s_b.shutdown().await.unwrap();
    sink.on_ipc_bytes(1, encode_eof(s_b.stream_id()).unwrap());
    assert_eq!(s_b.read(&mut tmp).await.unwrap(), 0);
    drop(s_b);
    assert!(
        t.resets.lock().unwrap().is_empty(),
        "cleanly half-closed stream must not emit RESET on drop"
    );

    let s_unclean = hub
        .open_stream("gw-C", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    let unclean_sid = s_unclean.stream_id();
    drop(s_unclean);
    assert_eq!(*t.resets.lock().unwrap(), vec![(unclean_sid, "closed".to_owned())]);

    // 3. Stale generation bytes are silently ignored.
    let mut s_live = hub
        .open_stream("gw-D", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    sink.on_ipc_bytes(0, encode_frame(FrameType::Data, s_live.stream_id(), b"stale").unwrap());
    sink.on_ipc_bytes(1, encode_frame(FrameType::Data, s_live.stream_id(), b"fresh").unwrap());
    let mut buf = [0u8; 5];
    s_live.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"fresh");

    // 4. open_stream cancellation sends RESET("cancelled").
    t.resets.lock().unwrap().clear();
    t.hold_open.store(true, Ordering::SeqCst);
    let hub_cancel = hub.clone();
    let open_task = tokio::spawn(async move {
        hub_cancel
            .open_stream("gw-E", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(5), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    open_task.abort();
    let _ = open_task.await;
    assert!(
        t.resets.lock().unwrap().iter().any(|(_, r)| r == "cancelled"),
        "cancelling open_stream must send RESET(\"cancelled\")"
    );
}

#[tokio::test]
async fn item_r_missing_and_unreadable_device_key_stop_reconnect_as_fatal() {
    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let (_manager, client) = setup_p2p_gateway(&dir, store.clone(), "gw-key", &"66".repeat(32));
    let bridge = TcpBridgeTransport::new(tokio::runtime::Handle::current(), 1);
    client.set_p2p_transport(Arc::new(TcpBridgeHandle(bridge)));

    let statuses = Arc::new(Mutex::new(Vec::<ConnectionStatus>::new()));
    struct Rec(Arc<Mutex<Vec<ConnectionStatus>>>);
    impl GatewayListener for Rec {
        fn on_connection_state(&self, _: String, status: ConnectionStatus) {
            self.0.lock().unwrap().push(status);
        }
        fn on_session_event(&self, _: String, _: String, _: SessionEvent) {}
        fn on_gateway_event(&self, _: String, _: String, _: String) {}
    }
    client.set_listener(Box::new(Rec(statuses.clone())));

    // 1. Missing device key -> fatal InvalidConfig, ConnectionStatus::Failed (never Reconnecting).
    store.delete(p2p_device_key_secret_name("gw-key")).unwrap();
    let err = client.connect("gw-key".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::InvalidConfig { .. }), "{err:?}");
    assert!(
        matches!(client.connection_status("gw-key".into()), ConnectionStatus::Failed { .. }),
        "missing device key must end Failed, not Reconnecting"
    );
    assert!(
        !statuses
            .lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, ConnectionStatus::Reconnecting { .. })),
        "missing device key must not enter reconnect loop"
    );

    // 2. Unreadable device key -> fatal InvalidConfig, ConnectionStatus::Failed (never Reconnecting).
    statuses.lock().unwrap().clear();
    store.fail_reads_unreadable.store(true, Ordering::SeqCst);
    let err = client.connect("gw-key".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::InvalidConfig { .. }), "{err:?}");
    assert!(matches!(
        client.connection_status("gw-key".into()),
        ConnectionStatus::Failed { .. }
    ));
    assert!(!statuses
        .lock()
        .unwrap()
        .iter()
        .any(|s| matches!(s, ConnectionStatus::Reconnecting { .. })));
}

#[tokio::test]
async fn item_r_screen_websocket_opens_over_p2p_transport() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    fake.add_screen(
        "default",
        support::fake::FakeScreen {
            running: true,
            ..support::fake::FakeScreen::default()
        },
    );
    let fake_port = fake.port;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let screen_upgrade_seen = Arc::new(AtomicBool::new(false));
    let screen_seen_srv = screen_upgrade_seen.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let seen = screen_seen_srv.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let Ok(n) = sock.read(&mut tmp).await else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                if head.contains("/api/display/ws") {
                    seen.store(true, Ordering::SeqCst);
                }
                let Ok(mut up) = TcpStream::connect(("127.0.0.1", fake_port)).await else {
                    return;
                };
                let _ = up.write_all(&buf).await;
                let _ = tokio::io::copy_bidirectional(&mut sock, &mut up).await;
            });
        }
    });

    let dir = temp_dir();
    let store = Arc::new(MemorySecretStore::default());
    let (_manager, client) = setup_p2p_gateway(&dir, store, "gw-screen", &"77".repeat(32));
    let bridge = TcpBridgeTransport::new(tokio::runtime::Handle::current(), proxy_port);
    client.set_p2p_transport(Arc::new(TcpBridgeHandle(bridge)));
    client.connect("gw-screen".into()).await.unwrap();
    let _ = client.display_start("gw-screen".into(), "default".into()).await.unwrap();

    let got_frame = Arc::new(AtomicBool::new(false));
    struct RecScreen(Arc<AtomicBool>);
    impl ScreenListener for RecScreen {
        fn on_screen_state(&self, _: ScreenState) {}
        fn on_screen_status(&self, _: DisplayStatus) {}
        fn on_screen_frame(&self, _: ScreenUpdate) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let screen = client
        .open_bot_screen("gw-screen".into(), "default".into(), Box::new(RecScreen(got_frame.clone())))
        .await
        .unwrap();
    // Wait briefly for the screen background task to dial `/api/display/ws` through P2pEndpoint and decode a frame.
    for _ in 0..80 {
        if screen_upgrade_seen.load(Ordering::SeqCst) && got_frame.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        screen_upgrade_seen.load(Ordering::SeqCst),
        "open_bot_screen must dial /api/display/ws through the P2P transport"
    );
    assert!(
        got_frame.load(Ordering::SeqCst),
        "open_bot_screen must receive and decode RFB screen frames over P2P"
    );
    drop(screen);
    client.disconnect_all();
}
