//! Round-2 review regression & coverage tests for native P2P
//! (Items 1, 2, 3, 5, 6, 7, 10, 11, 12, 13).

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hermes_core::p2p::framing::{
    encode_control, encode_eof, encode_frame, encode_reset, FrameDecoder, FrameType,
    INITIAL_STREAM_WINDOW,
};
use hermes_core::p2p::invite::encode_invite_code;
use hermes_core::p2p::{p2p_device_key_secret_name, P2pDialErrorKind, P2pHub};
use hermes_core::{
    ConnectionPolicy, ConnectionStatus, GatewayConfig, GatewayListener, HermesClient, HermesError,
    MultiGatewayManager, P2pInboundSink, P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage,
    P2pTransport, P2pTransportError, SecretStore, SecretStoreError, SessionEvent,
};
use serde_json::{json, Value};
use support::{gateway, temp_dir, FakeGateway, FakeOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

// MARK: - Helpers

#[derive(Default)]
struct CountingSecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
    fail_reads: AtomicBool,
    writes: AtomicUsize,
}

impl CountingSecretStore {
    fn write_count(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }
    fn remove_directly(&self, name: &str) {
        self.slots.lock().unwrap().remove(name);
    }
    fn len(&self) -> usize {
        self.slots.lock().unwrap().len()
    }
}

impl SecretStore for CountingSecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Unreadable {
                message: "simulated locked keychain".into(),
            });
        }
        Ok(self.slots.lock().unwrap().get(&name).cloned())
    }
    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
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

fn future_invite_code(server_hex: &str, token_byte: u8) -> String {
    let token_bytes = [token_byte; 32];
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    encode_invite_code(server_hex, &token_bytes, expires, Some("R2Box"), None)
        .unwrap()
        .1
}

fn p2p_gateway_config(id: &str, server_key: &str, key_id: &str, pub_hex: &str) -> GatewayConfig {
    let mut cfg = gateway(id, "ws://hermes-p2p.invalid/api/ws", None);
    cfg.mode = "p2p".into();
    cfg.p2p_server_key = Some(server_key.into());
    cfg.p2p_device_key_id = Some(key_id.into());
    cfg.p2p_device_public_key = Some(pub_hex.into());
    cfg.p2p_label = Some("r2-device".into());
    cfg.p2p_pending = false;
    cfg
}

// MARK: - Item 1: Unified outbound queue & single-drainer contention (50x repeatable)

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_1_concurrent_control_flush_and_on_ipc_writable_never_strands_or_deadlocks() {
    // Deterministic contention test: on every WINDOW_UPDATE (and every 3rd DATA) frame,
    // `send_ipc` spawns a helper thread that invokes `sink.on_ipc_writable(gen)` *while*
    // `send_ipc` is still executing (holding the single-drainer flag!), waits for
    // `on_ipc_writable` to return, and THEN returns `Err(Backpressure)`.
    //
    // Without the `writable_seen` re-check loop in `drain_outbound`, `on_ipc_writable` is lost
    // because the drainer is active, the frame is stranded forever, the download stalls waiting
    // for window refills, and the writer hangs forever.
    struct MidSendWritableRaceTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        race_injected_for_seq: AtomicU64,
        fail_next_window_update: AtomicBool,
        window_updates_delivered: AtomicUsize,
        window_credit_total: AtomicUsize,
        data_received: Mutex<Vec<u8>>,
        eof_received: AtomicBool,
        remote_window: Arc<Mutex<usize>>,
        remote_window_notify: Arc<Notify>,
    }

    impl P2pTransport for MidSendWritableRaceTransport {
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
            let kind = data.first().copied().unwrap_or(0);
            let should_race = if kind == FrameType::WindowUpdate as u8 {
                // Inject the exact mid-send writable race on the first attempt of EVERY
                // WINDOW_UPDATE, then let the immediate retry succeed.
                self.fail_next_window_update.swap(false, Ordering::SeqCst)
            } else if kind == FrameType::Data as u8 {
                // Also inject the race periodically on DATA frames.
                let n = self.race_injected_for_seq.fetch_add(1, Ordering::SeqCst);
                n % 3 == 0
            } else {
                false
            };

            if should_race {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                // Fire `on_ipc_writable` from ANOTHER thread while this `send_ipc` call is still
                // active (`q.draining == true`), and WAIT for it to return before returning
                // `Backpressure`! This makes the race 100% deterministic.
                std::thread::spawn(move || {
                    sink.on_ipc_writable(gen);
                })
                .join()
                .unwrap();
                return Err(P2pTransportError::Backpressure);
            }

            if kind == FrameType::WindowUpdate as u8 {
                // Re-arm for the next distinct WINDOW_UPDATE frame.
                self.fail_next_window_update.store(true, Ordering::SeqCst);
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
                        ]) as usize;
                        self.window_updates_delivered.fetch_add(1, Ordering::SeqCst);
                        self.window_credit_total.fetch_add(delta, Ordering::SeqCst);
                        *self.remote_window.lock().unwrap() += delta;
                        self.remote_window_notify.notify_waiters();
                    }
                    FrameType::Data => {
                        self.data_received.lock().unwrap().extend_from_slice(&f.payload);
                    }
                    FrameType::Eof => {
                        self.eof_received.store(true, Ordering::SeqCst);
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
    let remote_window = Arc::new(Mutex::new(INITIAL_STREAM_WINDOW as usize));
    let remote_window_notify = Arc::new(Notify::new());
    let transport = Arc::new(MidSendWritableRaceTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        race_injected_for_seq: AtomicU64::new(0),
        fail_next_window_update: AtomicBool::new(true),
        window_updates_delivered: AtomicUsize::new(0),
        window_credit_total: AtomicUsize::new(0),
        data_received: Mutex::new(Vec::new()),
        eof_received: AtomicBool::new(false),
        remote_window: remote_window.clone(),
        remote_window_notify: remote_window_notify.clone(),
    });
    hub.set_transport(transport.clone());

    let stream = hub
        .open_stream(
            "gw-contention",
            &"aa".repeat(32),
            &"bb".repeat(32),
            None,
            Duration::from_secs(2),
            false,
        )
        .await
        .unwrap();
    let stream_id = stream.stream_id();
    let (mut reader, mut writer) = tokio::io::split(stream);

    // Download 384 KiB (3x INITIAL_STREAM_WINDOW = 128 KiB), respecting peer receive window so
    // the download CANNOT complete unless WINDOW_UPDATE frames are delivered through the race.
    let download_total = (INITIAL_STREAM_WINDOW as usize) * 3;
    let chunk_size = 16 * 1024;
    let sink = transport.sink.lock().unwrap().as_ref().unwrap().clone();
    let rw = remote_window.clone();
    let rwn = remote_window_notify.clone();
    let peer_sender = tokio::spawn(async move {
        let mut sent = 0usize;
        while sent < download_total {
            let take = loop {
                let notified = rwn.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let mut w = rw.lock().unwrap();
                    if *w > 0 {
                        let n = (*w).min(chunk_size).min(download_total - sent);
                        *w -= n;
                        break n;
                    }
                }
                notified.await;
            };
            let payload = vec![(sent % 251) as u8; take];
            sink.on_ipc_bytes(1, encode_frame(FrameType::Data, stream_id, &payload).unwrap());
            sent += take;
        }
        sink.on_ipc_bytes(1, encode_eof(stream_id).unwrap());
    });

    // Concurrently upload 64 KiB in 4 KiB chunks while reading the 384 KiB download so DATA and
    // WINDOW_UPDATE contend heavily on the single outbound queue.
    let upload_expected: Vec<u8> = (0..64 * 1024).map(|i| (i % 239) as u8).collect();
    let upload_data = upload_expected.clone();
    let uploader = tokio::spawn(async move {
        for chunk in upload_data.chunks(4096) {
            writer.write_all(chunk).await.unwrap();
        }
        writer.flush().await.unwrap();
        writer.shutdown().await.unwrap();
    });

    let downloader = tokio::spawn(async move {
        let mut received = Vec::with_capacity(download_total);
        reader.read_to_end(&mut received).await.unwrap();
        received
    });

    let (received, _, _) = tokio::time::timeout(Duration::from_secs(5), async {
        let dl = downloader.await.unwrap();
        uploader.await.unwrap();
        peer_sender.await.unwrap();
        (dl, (), ())
    })
    .await
    .expect("download + concurrent upload under mid-send writable race must not hang");

    assert_eq!(received.len(), download_total);
    assert!(
        transport.window_updates_delivered.load(Ordering::SeqCst) >= 2,
        "download must have triggered multiple WINDOW_UPDATE refills"
    );
    assert_eq!(*transport.data_received.lock().unwrap(), upload_expected);
    assert!(transport.eof_received.load(Ordering::SeqCst));
}

// MARK: - Item 2: RESET and gateway close wake IPC-parked writers

#[tokio::test]
async fn item_2_reset_and_gateway_close_wake_ipc_parked_writers() {
    struct BlockDataTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        block_data: AtomicBool,
    }

    impl P2pTransport for BlockDataTransport {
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
            if data.first() == Some(&(FrameType::Data as u8)) && self.block_data.load(Ordering::SeqCst) {
                return Err(P2pTransportError::Backpressure);
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                if f.kind == FrameType::Control {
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
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    // Case A: RESET from worklet wakes writer parked under IPC backpressure (no on_ipc_writable!).
    {
        let hub = P2pHub::new();
        let t = Arc::new(BlockDataTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            block_data: AtomicBool::new(true),
        });
        hub.set_transport(t.clone());

        let mut stream = hub
            .open_stream("gw-reset", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
            .await
            .unwrap();
        let sid = stream.stream_id();

        let writer = tokio::spawn(async move {
            stream.write_all(b"first-queued").await?;
            // Second write parks on the backpressured outbound queue.
            stream.write_all(b"second-parked").await?;
            stream.flush().await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!writer.is_finished(), "writer should be parked under IPC backpressure");

        // Inject RESET without ever firing `on_ipc_writable`.
        t.sink
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .on_ipc_bytes(1, encode_reset(sid, "peer_reset").unwrap());

        let res = tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("RESET must wake IPC-parked writer")
            .unwrap();
        let err = res.expect_err("RESET must fail parked writer with BrokenPipe");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }

    // Case B: `close_gateway_streams` wakes writer parked under IPC backpressure (no on_ipc_writable!).
    {
        let hub = P2pHub::new();
        let t = Arc::new(BlockDataTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            block_data: AtomicBool::new(true),
        });
        hub.set_transport(t.clone());

        let mut stream = hub
            .open_stream("gw-close", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
            .await
            .unwrap();

        let writer = tokio::spawn(async move {
            stream.write_all(b"first-queued").await?;
            stream.write_all(b"second-parked").await?;
            stream.flush().await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!writer.is_finished(), "writer should be parked under IPC backpressure");

        // Close gateway streams without ever firing `on_ipc_writable`.
        hub.close_gateway_streams("gw-close");

        let res = tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("close_gateway_streams must wake IPC-parked writer")
            .unwrap();
        let err = res.expect_err("close_gateway_streams must fail parked writer with BrokenPipe");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }
}

// MARK: - Item 3: Lifecycle Notify pin+enable never loses wakeups

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn item_3_lifecycle_notify_pin_enable_does_not_lose_wakeup() {
    struct FastAckTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
    }

    impl P2pTransport for FastAckTransport {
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
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind == FrameType::Control {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    match msg["op"].as_str() {
                        Some("open") => {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "req_id": msg["req_id"],
                                    "stream_id": msg["stream_id"],
                                }))
                                .unwrap(),
                            );
                        }
                        Some("suspend") => {
                            // Ack from another thread concurrently with send_ipc return.
                            let s = sink.clone();
                            let req_id = msg["req_id"].clone();
                            std::thread::spawn(move || {
                                s.on_ipc_bytes(
                                    gen,
                                    encode_control(&json!({"op": "suspended", "proto": 1, "req_id": req_id})).unwrap(),
                                );
                            });
                        }
                        Some("resume") => {
                            let s = sink.clone();
                            let req_id = msg["req_id"].clone();
                            std::thread::spawn(move || {
                                s.on_ipc_bytes(
                                    gen,
                                    encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id})).unwrap(),
                                );
                            });
                        }
                        _ => {}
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

    let hub = P2pHub::new();
    let t = Arc::new(FastAckTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
    });
    hub.set_transport(t);
    // Bring generation 1 online via open_stream.
    let _stream = hub
        .open_stream("gw-notify", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
        .await;

    // 25 rapid suspend/resume round-trips must NOT hit the 500ms/2000ms fallback timeout.
    let started = Instant::now();
    for _ in 0..25 {
        hub.suspend().await;
        hub.resume().await;
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "25 rapid suspend/resume cycles took {:?} (likely lost Notify wakeup)",
        started.elapsed()
    );
}

// MARK: - Item 5: Unreadable or missing pending seed returns Storage error without minting

#[tokio::test]
async fn item_5_unreadable_or_missing_pending_seed_returns_error_without_minting() {
    struct AmbiguousThenAcceptTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        open_calls: AtomicUsize,
    }

    impl P2pTransport for AmbiguousThenAcceptTransport {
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
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            self.open_calls.fetch_add(1, Ordering::SeqCst);
                            sink.on_ipc_bytes(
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
                        // Drop immediately with EOF (no reply) -> creates pending gateway.
                        sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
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

    let dir = temp_dir();
    let store = Arc::new(CountingSecretStore::default());
    let manager =
        MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
            .unwrap();
    let client = HermesClient::new(manager.clone());
    let transport = Arc::new(AmbiguousThenAcceptTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        open_calls: AtomicUsize::new(0),
    });
    client.set_p2p_transport(transport.clone());

    let code = future_invite_code(&"11".repeat(32), 0x55);
    let first = client
        .redeem_p2p_invite(
            code.clone(),
            Some("PendingBox".into()),
            "Angelo".into(),
            false,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
        .unwrap();
    let pending_gw = match first {
        P2pRedeemOutcome::Pending { gateway, .. } => gateway,
        other => panic!("expected Pending, got {other:?}"),
    };
    let key_id = pending_gw.p2p_device_key_id.clone().unwrap();
    let writes_after_first = store.write_count();
    let opens_after_first = transport.open_calls.load(Ordering::SeqCst);
    assert_eq!(writes_after_first, 1);

    // Case A: Keychain/SecretStore locked (Unreadable) -> MUST fail with Storage, preserve pending
    // gateway, and NOT mint a new device seed or dial!
    store.fail_reads.store(true, Ordering::SeqCst);
    let err_a = client
        .redeem_p2p_invite(
            code.clone(),
            Some("PendingBox".into()),
            "Angelo".into(),
            false,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
        .expect_err("unreadable pending seed must return typed Storage error");
    assert!(
        matches!(err_a, HermesError::Storage { .. }),
        "expected Storage error, got {err_a:?}"
    );
    assert_eq!(store.write_count(), writes_after_first, "must not mint a second seed");
    assert_eq!(transport.open_calls.load(Ordering::SeqCst), opens_after_first, "must not dial");
    assert_eq!(manager.list_gateways().len(), 1);
    assert!(manager.list_gateways()[0].p2p_pending);

    // Case B: Seed deleted from SecretStore (None) -> MUST fail with Storage, preserve pending
    // gateway, and NOT mint a new device seed!
    store.fail_reads.store(false, Ordering::SeqCst);
    store.remove_directly(&p2p_device_key_secret_name(&key_id));
    assert_eq!(store.len(), 0);
    let err_b = client
        .redeem_p2p_invite(
            code,
            Some("PendingBox".into()),
            "Angelo".into(),
            false,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
        .expect_err("missing pending seed must return typed Storage error");
    assert!(
        matches!(err_b, HermesError::Storage { .. }),
        "expected Storage error, got {err_b:?}"
    );
    assert_eq!(store.write_count(), writes_after_first, "must not mint a second seed");
    assert_eq!(transport.open_calls.load(Ordering::SeqCst), opens_after_first, "must not dial");
    assert_eq!(manager.list_gateways().len(), 1);
    assert!(manager.list_gateways()[0].p2p_pending);
}

// MARK: - Item 6: Backpressured redeem send/flush/shutdown respects single deadline

#[tokio::test]
async fn item_6_redeem_backpressured_send_and_shutdown_respect_deadline() {
    struct BackpressureOnFrameTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        block_kind: u8,
    }

    impl P2pTransport for BackpressureOnFrameTransport {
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
            if data.first() == Some(&self.block_kind) {
                return Err(P2pTransportError::Backpressure);
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            for f in frames {
                if f.kind == FrameType::Control {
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
            }
            Ok(())
        }
        fn terminate(&self, _: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    // Case A: EOF backpressured forever during `stream.shutdown()` (request DATA already delivered).
    // Must complete promptly near `timeout_ms` (~300ms), NOT hang, and return Pending.
    {
        let dir = temp_dir();
        let store = Arc::new(CountingSecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        let client = HermesClient::new(manager);
        client.set_p2p_transport(Arc::new(BackpressureOnFrameTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            block_kind: FrameType::Eof as u8,
        }));

        let started = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            client.redeem_p2p_invite(
                future_invite_code(&"22".repeat(32), 0x61),
                Some("SlowEof".into()),
                "Angelo".into(),
                false,
                300,
                Box::new(NoopRedeemListener),
            ),
        )
        .await
        .expect("redeem must not hang when EOF is backpressured");

        assert!(
            started.elapsed() < Duration::from_millis(1200),
            "redeem took {:?}, expected ~300ms deadline",
            started.elapsed()
        );
        assert!(
            matches!(res, Ok(P2pRedeemOutcome::Pending { .. })),
            "request DATA was already accepted; backpressured EOF timeout must return Pending, got {res:?}"
        );
    }

    // Case B: DATA backpressured forever during `flush()`. Must complete promptly near `timeout_ms`.
    {
        let dir = temp_dir();
        let store = Arc::new(CountingSecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        let client = HermesClient::new(manager);
        client.set_p2p_transport(Arc::new(BackpressureOnFrameTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            block_kind: FrameType::Data as u8,
        }));

        let started = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            client.redeem_p2p_invite(
                future_invite_code(&"22".repeat(32), 0x62),
                Some("SlowData".into()),
                "Angelo".into(),
                false,
                300,
                Box::new(NoopRedeemListener),
            ),
        )
        .await
        .expect("redeem must not hang when DATA flush is backpressured");

        assert!(
            started.elapsed() < Duration::from_millis(1200),
            "redeem took {:?}, expected ~300ms deadline",
            started.elapsed()
        );
        assert!(
            matches!(res, Ok(P2pRedeemOutcome::Pending { .. }) | Err(HermesError::Timeout { .. })),
            "unexpected result: {res:?}"
        );
    }
}

// MARK: - Item 7: Suspended fails fast, replays suspend on late ready, pauses reconnect & check_liveness

#[tokio::test]
async fn item_7_suspended_state_fails_fast_replays_suspend_and_pauses_reconnect() {
    // Part A & B: Direct P2pHub checks (fail fast without ensure_started + replay suspend on late ready).
    {
        struct DelayedReadyTransport {
            sink: Mutex<Option<Arc<P2pInboundSink>>>,
            decoder: Mutex<FrameDecoder>,
            ensure_started_calls: AtomicUsize,
            suspend_ops_sent: AtomicUsize,
            transport_suspend_calls: AtomicUsize,
            emit_ready_immediately: AtomicBool,
        }

        impl P2pTransport for DelayedReadyTransport {
            fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
                *self.sink.lock().unwrap() = Some(sink);
            }
            fn ensure_started(&self) -> Result<u64, P2pTransportError> {
                self.ensure_started_calls.fetch_add(1, Ordering::SeqCst);
                if self.emit_ready_immediately.load(Ordering::SeqCst) {
                    self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                        1,
                        encode_control(&json!({"op": "ready", "proto": 1})).unwrap(),
                    );
                }
                Ok(1)
            }
            fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
                let frames = self.decoder.lock().unwrap().push(&data).unwrap();
                for f in frames {
                    if f.kind == FrameType::Control {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "suspend" {
                            self.suspend_ops_sent.fetch_add(1, Ordering::SeqCst);
                            self.sink.lock().unwrap().as_ref().unwrap().on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                            );
                        }
                    }
                }
                Ok(())
            }
            fn terminate(&self, _: u64) {}
            fn suspend(&self) {
                self.transport_suspend_calls.fetch_add(1, Ordering::SeqCst);
            }
            fn resume(&self) {}
            fn shutdown(&self) {}
        }

        let hub = P2pHub::new();
        let t = Arc::new(DelayedReadyTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            ensure_started_calls: AtomicUsize::new(0),
            suspend_ops_sent: AtomicUsize::new(0),
            transport_suspend_calls: AtomicUsize::new(0),
            emit_ready_immediately: AtomicBool::new(false),
        });
        hub.set_transport(t.clone());

        // Part A: Suspend BEFORE any generation exists -> open_stream MUST fail fast with
        // P2pDialErrorKind::Suspended without calling ensure_started!
        hub.suspend().await;
        let started = Instant::now();
        let err = hub
            .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(5), false)
            .await
            .err()
            .expect("open_stream while suspended must fail fast");
        assert_eq!(err.kind, P2pDialErrorKind::Suspended);
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(t.ensure_started_calls.load(Ordering::SeqCst), 0);

        // Part B: Start a generation whose `ready` arrives AFTER `suspend()` was called ->
        // hub must replay `suspend` to that generation on `ready`!
        hub.resume().await;
        let hub_start = hub.clone();
        let start_task = tokio::spawn(async move {
            let _ = hub_start
                .open_stream("gw", &"aa".repeat(32), &"bb".repeat(32), None, Duration::from_secs(2), false)
                .await;
        });
        // Wait until ensure_started has been called and generation 1 is registered awaiting ready.
        for _ in 0..50 {
            if t.ensure_started_calls.load(Ordering::SeqCst) >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(t.ensure_started_calls.load(Ordering::SeqCst), 1);

        // Suspend while generation 1 is still starting (not ready yet).
        hub.suspend().await;
        let suspends_before_ready = t.suspend_ops_sent.load(Ordering::SeqCst);

        // Now deliver late `ready` for generation 1 -> hub must immediately replay `suspend`!
        let sink = t.sink.lock().unwrap().as_ref().unwrap().clone();
        sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());

        let _ = start_task.await;
        for _ in 0..50 {
            if t.suspend_ops_sent.load(Ordering::SeqCst) > suspends_before_ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            t.suspend_ops_sent.load(Ordering::SeqCst) > suspends_before_ready,
            "late `ready` arriving while Suspended must immediately replay `suspend`"
        );
    }

    // Part C: Live HermesClient P2P connection enters Reconnecting, then `p2p_suspend()` pauses
    // reconnect_loop and `network_changed()` (`check_liveness()`) MUST NOT wake or redial until
    // `p2p_resume()` is called!
    {
        struct WsBridgeTransport {
            rt: tokio::runtime::Handle,
            ws_port: u16,
            sink: Mutex<Option<Arc<P2pInboundSink>>>,
            decoder: Mutex<FrameDecoder>,
            allow_open: AtomicBool,
            open_calls: AtomicUsize,
            streams: Mutex<HashMap<u32, tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>,
        }

        impl P2pTransport for WsBridgeTransport {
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
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                for f in frames {
                    match f.kind {
                        FrameType::Control => {
                            let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                            match msg["op"].as_str() {
                                Some("open") => {
                                    self.open_calls.fetch_add(1, Ordering::SeqCst);
                                    let req_id = msg["req_id"].as_u64().unwrap();
                                    let sid = msg["stream_id"].as_u64().unwrap() as u32;
                                    if !self.allow_open.load(Ordering::SeqCst) {
                                        sink.on_ipc_bytes(
                                            gen,
                                            encode_control(&json!({
                                                "op": "open_error",
                                                "req_id": req_id,
                                                "code": "PEER_CONNECTION_FAILED",
                                                "message": "simulated offline",
                                            }))
                                            .unwrap(),
                                        );
                                        continue;
                                    }
                                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
                                    self.streams.lock().unwrap().insert(sid, tx);
                                    let port = self.ws_port;
                                    let sink2 = sink.clone();
                                    self.rt.spawn(async move {
                                        let Ok(tcp) = TcpStream::connect(("127.0.0.1", port)).await else {
                                            sink2.on_ipc_bytes(
                                                gen,
                                                encode_control(&json!({
                                                    "op": "open_error",
                                                    "req_id": req_id,
                                                    "code": "PEER_CONNECTION_FAILED",
                                                    "message": "connect failed",
                                                }))
                                                .unwrap(),
                                            );
                                            return;
                                        };
                                        sink2.on_ipc_bytes(
                                            gen,
                                            encode_control(&json!({
                                                "op": "opened",
                                                "req_id": req_id,
                                                "stream_id": sid,
                                            }))
                                            .unwrap(),
                                        );
                                        let (mut rd, mut wr) = tcp.into_split();
                                        let sink3 = sink2.clone();
                                        let rtask = tokio::spawn(async move {
                                            let mut buf = [0u8; 8192];
                                            while let Ok(n) = rd.read(&mut buf).await {
                                                if n == 0 {
                                                    sink3.on_ipc_bytes(gen, encode_eof(sid).unwrap());
                                                    break;
                                                }
                                                sink3.on_ipc_bytes(
                                                    gen,
                                                    encode_frame(FrameType::Data, sid, &buf[..n]).unwrap(),
                                                );
                                            }
                                        });
                                        while let Some(chunk) = rx.recv().await {
                                            if wr.write_all(&chunk).await.is_err() {
                                                break;
                                            }
                                        }
                                        let _ = wr.shutdown().await;
                                        let _ = rtask.await;
                                    });
                                }
                                Some("suspend") => {
                                    // Drop open streams on suspend just like the real worklet.
                                    let sids: Vec<u32> = self.streams.lock().unwrap().drain().map(|(k, _)| k).collect();
                                    for sid in sids {
                                        sink.on_ipc_bytes(gen, encode_reset(sid, "suspended").unwrap());
                                    }
                                    sink.on_ipc_bytes(
                                        gen,
                                        encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                                    );
                                }
                                Some("resume") => {
                                    sink.on_ipc_bytes(
                                        gen,
                                        encode_control(&json!({"op": "resumed", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                                    );
                                }
                                _ => {}
                            }
                        }
                        FrameType::Data => {
                            if let Some(tx) = self.streams.lock().unwrap().get(&f.stream_id) {
                                let _ = tx.send(f.payload);
                            }
                        }
                        FrameType::Eof | FrameType::Reset => {
                            self.streams.lock().unwrap().remove(&f.stream_id);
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

        struct StatusRecorder {
            max_attempt: AtomicU32,
            reconnecting_count: AtomicUsize,
        }
        impl GatewayListener for StatusRecorder {
            fn on_connection_state(&self, _gw: String, status: ConnectionStatus) {
                if let ConnectionStatus::Reconnecting { attempt, .. } = status {
                    self.reconnecting_count.fetch_add(1, Ordering::SeqCst);
                    self.max_attempt.fetch_max(attempt, Ordering::SeqCst);
                }
            }
            fn on_session_event(&self, _gw: String, _sid: String, _ev: SessionEvent) {}
            fn on_gateway_event(&self, _gw: String, _ty: String, _payload: String) {}
        }

        let fake = FakeGateway::start(FakeOptions::default()).await;
        let dir = temp_dir();
        let store = Arc::new(CountingSecretStore::default());
        let key_id = "k-susp-test";
        store.write(p2p_device_key_secret_name(key_id), vec![0x77u8; 32]).unwrap();
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        manager
            .add_gateway(p2p_gateway_config("gw-susp", &"33".repeat(32), key_id, &"44".repeat(32)))
            .unwrap();

        let client = HermesClient::new(manager);
        let mut policy = ConnectionPolicy::default();
        policy.reconnect_base_ms = 50;
        policy.reconnect_cap_ms = 100;
        policy.auto_reconnect = true;
        client.set_connection_policy(policy);
        let rec = Arc::new(StatusRecorder {
            max_attempt: AtomicU32::new(0),
            reconnecting_count: AtomicUsize::new(0),
        });
        struct RecWrapper(Arc<StatusRecorder>);
        impl GatewayListener for RecWrapper {
            fn on_connection_state(&self, g: String, s: ConnectionStatus) {
                self.0.on_connection_state(g, s);
            }
            fn on_session_event(&self, g: String, s: String, e: SessionEvent) {
                self.0.on_session_event(g, s, e);
            }
            fn on_gateway_event(&self, g: String, t: String, p: String) {
                self.0.on_gateway_event(g, t, p);
            }
        }
        client.set_listener(Box::new(RecWrapper(rec.clone())));

        let transport = Arc::new(WsBridgeTransport {
            rt: tokio::runtime::Handle::current(),
            ws_port: fake.port,
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            allow_open: AtomicBool::new(true),
            open_calls: AtomicUsize::new(0),
            streams: Mutex::new(HashMap::new()),
        });
        client.set_p2p_transport(transport.clone());

        // Connect live over P2P.
        client.connect("gw-susp".into()).await.unwrap();
        assert!(client.is_connected("gw-susp".into()));

        // Suspend P2P: worklet drops streams -> Connection enters Reconnecting while suspended.
        client.p2p_suspend().await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            matches!(client.connection_status("gw-susp".into()), ConnectionStatus::Reconnecting { .. }),
            "expected Reconnecting after suspend dropped stream, got {:?}",
            client.connection_status("gw-susp".into())
        );

        let opens_while_suspended = transport.open_calls.load(Ordering::SeqCst);
        let max_attempt_before = rec.max_attempt.load(Ordering::SeqCst);

        // Fire network_changed() (= check_liveness()) multiple times and wait > 4x reconnect_base_ms.
        // Suspended MUST prevent any redial or backoff growth!
        for _ in 0..3 {
            client.network_changed().await;
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        assert_eq!(
            transport.open_calls.load(Ordering::SeqCst),
            opens_while_suspended,
            "suspended P2P reconnect_loop / check_liveness must NOT dial while suspended"
        );
        assert_eq!(
            rec.max_attempt.load(Ordering::SeqCst),
            max_attempt_before,
            "suspended reconnect_loop must NOT increment backoff attempt"
        );

        // Resume P2P -> reconnect_loop wakes immediately and reconnects!
        client.p2p_resume().await;
        let mut reconnected = false;
        for _ in 0..40 {
            if client.is_connected("gw-susp".into()) {
                reconnected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(reconnected, "p2p_resume must wake paused reconnect_loop and reconnect");
        client.disconnect_all();
        client.shutdown_p2p();
    }
}

// MARK: - Item 10: Concurrent redemptions of the same invite deduplicate

#[tokio::test]
async fn item_10_concurrent_redemptions_of_same_invite_deduplicate() {
    struct GatedAcceptTransport {
        rt: tokio::runtime::Handle,
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        open_calls: AtomicUsize,
        release_reply: Arc<Notify>,
        request_arrived: Arc<Notify>,
    }

    impl P2pTransport for GatedAcceptTransport {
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
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            self.open_calls.fetch_add(1, Ordering::SeqCst);
                            sink.on_ipc_bytes(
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
                        self.request_arrived.notify_one();
                        let release = self.release_reply.clone();
                        let s = sink.clone();
                        let sid = f.stream_id;
                        self.rt.spawn(async move {
                            release.notified().await;
                            s.on_ipc_bytes(
                                gen,
                                encode_frame(FrameType::Data, sid, br#"{"ok":true,"label":"DedupDev"}"#).unwrap(),
                            );
                            s.on_ipc_bytes(gen, encode_frame(FrameType::Data, sid, b"\n").unwrap());
                            s.on_ipc_bytes(gen, encode_eof(sid).unwrap());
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

    let dir = temp_dir();
    let store = Arc::new(CountingSecretStore::default());
    let manager =
        MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
            .unwrap();
    let client = HermesClient::new(manager.clone());
    let release = Arc::new(Notify::new());
    let arrived = Arc::new(Notify::new());
    let transport = Arc::new(GatedAcceptTransport {
        rt: tokio::runtime::Handle::current(),
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        open_calls: AtomicUsize::new(0),
        release_reply: release.clone(),
        request_arrived: arrived.clone(),
    });
    client.set_p2p_transport(transport.clone());

    let code = future_invite_code(&"55".repeat(32), 0x10);
    let c1 = client.clone();
    let code1 = code.clone();
    let t1 = tokio::spawn(async move {
        c1.redeem_p2p_invite(code1, Some("Box".into()), "Angelo".into(), true, 5_000, Box::new(NoopRedeemListener))
            .await
    });

    // Wait until the first redemption is actively in-flight on the wire.
    arrived.notified().await;

    // Start a second concurrent redemption for the SAME invite code.
    let c2 = client.clone();
    let t2 = tokio::spawn(async move {
        c2.redeem_p2p_invite(code, Some("Box".into()), "Angelo".into(), true, 5_000, Box::new(NoopRedeemListener))
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Release the single wire reply -> both callers must resolve to the exact same Paired gateway!
    release.notify_one();
    let (r1, r2) = tokio::join!(t1, t2);
    let g1 = match r1.unwrap().unwrap() {
        P2pRedeemOutcome::Paired { gateway } => gateway,
        other => panic!("expected Paired for caller 1, got {other:?}"),
    };
    let g2 = match r2.unwrap().unwrap() {
        P2pRedeemOutcome::Paired { gateway } => gateway,
        other => panic!("expected Paired for caller 2, got {other:?}"),
    };
    assert_eq!(g1.id, g2.id);
    assert_eq!(g1.p2p_device_key_id, g2.p2p_device_key_id);
    assert_eq!(transport.open_calls.load(Ordering::SeqCst), 1, "must dial only once");
    assert_eq!(store.write_count(), 1, "must mint only one device key");
    assert_eq!(manager.list_gateways().len(), 1);
}

// MARK: - Item 11: Removing gateway during in-flight redeem returns definite Refused (not Pending)

#[tokio::test]
async fn item_11_gateway_removed_during_inflight_redeem_returns_definite_error() {
    struct GatedAcceptTransport {
        rt: tokio::runtime::Handle,
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        release_reply: Arc<Notify>,
        request_arrived: Arc<Notify>,
    }

    impl P2pTransport for GatedAcceptTransport {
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
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            sink.on_ipc_bytes(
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
                        self.request_arrived.notify_one();
                        let release = self.release_reply.clone();
                        let s = sink.clone();
                        let sid = f.stream_id;
                        self.rt.spawn(async move {
                            release.notified().await;
                            s.on_ipc_bytes(
                                gen,
                                encode_frame(FrameType::Data, sid, br#"{"ok":true,"label":"GhostDev"}"#).unwrap(),
                            );
                            s.on_ipc_bytes(gen, encode_frame(FrameType::Data, sid, b"\n").unwrap());
                            s.on_ipc_bytes(gen, encode_eof(sid).unwrap());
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

    let dir = temp_dir();
    let store = Arc::new(CountingSecretStore::default());
    let manager =
        MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store).unwrap();
    let client = HermesClient::new(manager.clone());
    let release = Arc::new(Notify::new());
    let arrived = Arc::new(Notify::new());
    client.set_p2p_transport(Arc::new(GatedAcceptTransport {
        rt: tokio::runtime::Handle::current(),
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        release_reply: release.clone(),
        request_arrived: arrived.clone(),
    }));

    let c = client.clone();
    let task = tokio::spawn(async move {
        c.redeem_p2p_invite(
            future_invite_code(&"66".repeat(32), 0x11),
            Some("RemovedBox".into()),
            "Angelo".into(),
            true,
            5_000,
            Box::new(NoopRedeemListener),
        )
        .await
    });

    arrived.notified().await;
    // Remove the provisional gateway while the server reply is still pending!
    let pending_id = manager.list_gateways()[0].id.clone();
    manager.remove_gateway(pending_id).unwrap();
    assert!(manager.list_gateways().is_empty());

    release.notify_one();
    let res = task.await.unwrap();
    match res {
        Err(HermesError::Refused { reason, message }) => {
            assert_eq!(reason, "gateway_removed");
            assert!(
                message.contains("hermes-p2p [--instance NAME] unpair") && message.contains("GhostDev"),
                "message should explain how to unpair the server-side device: {message}"
            );
        }
        other => panic!("expected Refused(gateway_removed), got {other:?}"),
    }
}

// MARK: - Item 12 & 13: Post-normalize `is_active` and focus preservation on definite reject

#[tokio::test]
async fn item_12_and_13_post_normalize_is_active_and_reject_preserves_focus() {
    struct ConfigurableReplyTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        reply_json: Mutex<String>,
    }

    impl P2pTransport for ConfigurableReplyTransport {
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
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"] == "open" {
                            sink.on_ipc_bytes(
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
                        let line = format!("{}\n", self.reply_json.lock().unwrap());
                        sink.on_ipc_bytes(gen, encode_frame(FrameType::Data, f.stream_id, line.as_bytes()).unwrap());
                        sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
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

    // Item 12a: Empty registry + `make_active = false` -> sole gateway promoted to `is_active = true`,
    // and the returned `GatewayConfig.is_active` MUST reflect post-normalize `true`!
    {
        let dir = temp_dir();
        let store = Arc::new(CountingSecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        let client = HermesClient::new(manager.clone());
        client.set_p2p_transport(Arc::new(ConfigurableReplyTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            reply_json: Mutex::new(r#"{"ok":true,"label":"SoloDev"}"#.into()),
        }));
        let out = client
            .redeem_p2p_invite(
                future_invite_code(&"77".repeat(32), 0x12),
                Some("Solo".into()),
                "Angelo".into(),
                false,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        let gw = match out {
            P2pRedeemOutcome::Paired { gateway } => gateway,
            other => panic!("expected Paired, got {other:?}"),
        };
        assert!(gw.is_active, "returned GatewayConfig.is_active must reflect normalize_active");
        assert!(manager.list_gateways()[0].is_active);
    }

    // Item 12b + Item 13: Two existing gateways (`gw0` inactive, `gw1` active).
    // 1) Definite reject with `make_active = true` MUST keep `gw1` active (not fallback to `gw0`)!
    // 2) Subsequent accept with `make_active = true` returns `gw.is_active == true` and switches focus!
    {
        let dir = temp_dir();
        let store = Arc::new(CountingSecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        let mut g0 = gateway("gw0", "wss://zero.example/api/ws", None);
        g0.is_active = false;
        let mut g1 = gateway("gw1", "wss://one.example/api/ws", None);
        g1.is_active = true;
        manager.add_gateway(g0).unwrap();
        manager.add_gateway(g1).unwrap();
        assert_eq!(manager.get_active_gateway().unwrap().id, "gw1");

        let transport = Arc::new(ConfigurableReplyTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            reply_json: Mutex::new(r#"{"ok":false,"error":"expired"}"#.into()),
        });
        let client = HermesClient::new(manager.clone());
        client.set_p2p_transport(transport.clone());

        // Definite reject with `make_active = true`:
        let err = client
            .redeem_p2p_invite(
                future_invite_code(&"88".repeat(32), 0x13),
                Some("WillFail".into()),
                "Angelo".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, HermesError::Refused { .. }));
        assert_eq!(
            manager.get_active_gateway().unwrap().id,
            "gw1",
            "definite reject with make_active=true must NOT clobber previously active gateway gw1"
        );

        // Now accept with `make_active = true`: returned GatewayConfig must report `is_active == true`.
        *transport.reply_json.lock().unwrap() = r#"{"ok":true,"label":"FocusDev"}"#.into();
        let out = client
            .redeem_p2p_invite(
                future_invite_code(&"88".repeat(32), 0x14),
                Some("WillWin".into()),
                "Angelo".into(),
                true,
                5_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        let paired = match out {
            P2pRedeemOutcome::Paired { gateway } => gateway,
            other => panic!("expected Paired, got {other:?}"),
        };
        assert!(paired.is_active, "mark_p2p_paired must return post-normalize is_active=true");
        assert_eq!(manager.get_active_gateway().unwrap().id, paired.id);
    }
}
