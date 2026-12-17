//! Round-4 review regression & invariant proof tests for native P2P (Items 1–8):
//! - Item 1 (I3 gap): gateway close during startup (`ensure_started`, backoff sleep) and between
//!   `ready` and `pending_opens` registration fails fast and NEVER emits `open` after `close_gateway`.
//! - Item 2 (I1): old generation exit cannot complete the current generation's lifecycle waiters;
//!   non-acking live generation is terminated before declaring resume applied.
//! - Item 3: malformed/unknown `{"ok":false,...}` redemption replies preserve pending identity;
//!   documented definite rejection codes (`invalid|expired|used|busy|bad_request`) delete provisional identity.
//! - Item 4: `clear_transport()` fences all generations and fails+wakes all hub waiters without
//!   relying on native exit callbacks.
//! - Item 6: `open_stream` waits (bounded by timeout) while `desired == Active && applied == Suspended`
//!   instead of racing an in-flight `resume()` and failing transiently with `SUSPENDED`.
//! - Item 7: dropping `resume()`/`suspend()` mid-`await_lifecycle_ack` still completes the transition
//!   via the hub-owned spawned task (cancel-safe).
//! - Item 8: crash-backoff sleep in `ensure_started_async` wakes immediately on `suspend()`.

mod support;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::time::{Duration, Instant};

use hermes_core::p2p::framing::{
    encode_control, encode_eof, encode_frame, FrameDecoder, FrameType,
};
use hermes_core::p2p::invite::encode_invite_code;
use hermes_core::p2p::{p2p_device_key_secret_name, P2pDialErrorKind, P2pHub};
use hermes_core::{
    HermesClient, HermesError, MultiGatewayManager, P2pInboundSink, P2pRedeemListener,
    P2pRedeemOutcome, P2pRedeemStage, P2pTransport, P2pTransportError, SecretStore,
    SecretStoreError,
};
use serde_json::{json, Value};
use support::temp_dir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct InMemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
}

impl InMemorySecretStore {
    fn len(&self) -> usize {
        self.slots.lock().unwrap().len()
    }
    fn contains(&self, name: &str) -> bool {
        self.slots.lock().unwrap().contains_key(name)
    }
}

impl SecretStore for InMemorySecretStore {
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
    encode_invite_code(server_hex, &token_bytes, expires, Some("R4Box"), None)
        .unwrap()
        .1
}

#[derive(Default)]
struct SyncGate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl SyncGate {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn wait(&self) {
        let mut guard = self.open.lock().unwrap();
        while !*guard {
            guard = self.cv.wait(guard).unwrap();
        }
    }
    fn release(&self) {
        let mut guard = self.open.lock().unwrap();
        *guard = true;
        self.cv.notify_all();
    }
    fn guard(self: &Arc<Self>) -> ReleaseOnDrop {
        ReleaseOnDrop(self.clone())
    }
}

struct ReleaseOnDrop(Arc<SyncGate>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

// =============================================================================
// Item 1 (I3 gap — run 50×): Gateway close during startup (`ensure_started`,
// backoff sleep) and between `ready` and registration MUST fail with
// `DISCONNECTED` and NEVER emit `open` after `close_gateway`.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_1_close_gateway_during_startup_and_between_ready_and_registration_never_emits_open() {
    struct StartupCloseTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        start_entered: Option<Arc<SyncGate>>,
        start_release: Option<Arc<SyncGate>>,
        emit_ready_on_start: bool,
        close_hub_inside_start: Option<(Arc<P2pHub>, String)>,
        backoff_once_ms: AtomicU64,
        events: Mutex<Vec<String>>,
    }

    impl P2pTransport for StartupCloseTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let bp = self.backoff_once_ms.swap(0, Ordering::SeqCst);
            if bp > 0 {
                return Err(P2pTransportError::Backoff { retry_after_ms: bp });
            }
            if self.gen.load(Ordering::SeqCst) > 0 {
                return Ok(self.gen.load(Ordering::SeqCst));
            }
            if let Some(ref entered) = self.start_entered {
                entered.release();
            }
            if let Some(ref release) = self.start_release {
                release.wait();
            }
            self.gen.store(1, Ordering::SeqCst);
            if self.emit_ready_on_start {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            if let Some((ref hub, ref gw)) = self.close_hub_inside_start {
                // Deterministic close in the gap right after ready, before open_stream registers!
                hub.close_gateway_streams(gw);
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                match msg["op"].as_str() {
                    Some("close_gateway") => {
                        let gw = msg["gateway_id"].as_str().unwrap_or("");
                        self.events.lock().unwrap().push(format!("close_gateway:{gw}"));
                    }
                    Some("open") => {
                        let gw = msg["gateway_id"].as_str().unwrap_or("");
                        self.events.lock().unwrap().push(format!("open:{gw}"));
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": msg["req_id"].as_u64().unwrap(),
                                "stream_id": msg["stream_id"].as_u64().unwrap(),
                            }))
                            .unwrap(),
                        );
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    // Sub-case A: Close while `ensure_started()` is blocked on a gate.
    {
        let entered = SyncGate::new();
        let release = SyncGate::new();
        let _release_guard = release.guard();
        let t = Arc::new(StartupCloseTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            start_entered: Some(entered.clone()),
            start_release: Some(release.clone()),
            emit_ready_on_start: true,
            close_hub_inside_start: None,
            backoff_once_ms: AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
        });
        let hub = P2pHub::new();
        hub.set_transport(t.clone());

        let hub_open = hub.clone();
        let open_task = tokio::spawn(async move {
            hub_open
                .open_stream("removed", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(5), false)
                .await
        });
        tokio::task::spawn_blocking(move || entered.wait()).await.unwrap();

        hub.close_gateway_streams("removed");
        let res = tokio::time::timeout(Duration::from_millis(500), open_task)
            .await
            .expect("close_gateway_streams must cancel startup open immediately")
            .unwrap();
        assert!(
            matches!(res, Err(ref e) if e.raw_code.as_deref() == Some("DISCONNECTED")),
            "expected DISCONNECTED, got {:?}",
            res.err()
        );

        release.release();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let evs = t.events.lock().unwrap().clone();
        assert!(
            !evs.iter().any(|e| e == "open:removed"),
            "must NEVER emit open:removed after close during startup; events={evs:?}"
        );
    }

    // Sub-case B: Close during crash-backoff sleep in `ensure_started_async`.
    {
        let t = Arc::new(StartupCloseTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            start_entered: None,
            start_release: None,
            emit_ready_on_start: true,
            close_hub_inside_start: None,
            backoff_once_ms: AtomicU64::new(5_000),
            events: Mutex::new(Vec::new()),
        });
        let hub = P2pHub::new();
        hub.set_transport(t.clone());

        let started = Instant::now();
        let hub_open = hub.clone();
        let open_task = tokio::spawn(async move {
            hub_open
                .open_stream("gw-bp", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(8), false)
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        hub.close_gateway_streams("gw-bp");
        let res = tokio::time::timeout(Duration::from_millis(500), open_task)
            .await
            .expect("close_gateway_streams must wake crash-backoff sleep immediately")
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(res, Err(ref e) if e.raw_code.as_deref() == Some("DISCONNECTED")));
        assert!(t.events.lock().unwrap().iter().all(|e| e != "open:gw-bp"));
    }

    // Sub-case C: Deterministic close right after `ready` is emitted, BEFORE `open_stream` registers!
    {
        let hub = P2pHub::new();
        let t = Arc::new(StartupCloseTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            start_entered: None,
            start_release: None,
            emit_ready_on_start: true,
            close_hub_inside_start: Some((hub.clone(), "gw-gap".into())),
            backoff_once_ms: AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
        });
        hub.set_transport(t.clone());

        let res = hub
            .open_stream("gw-gap", &"33".repeat(32), &"44".repeat(32), None, Duration::from_secs(2), false)
            .await;
        assert!(
            matches!(res, Err(ref e) if e.raw_code.as_deref() == Some("DISCONNECTED")),
            "close between ready and registration must return DISCONNECTED, got {:?}",
            res.err()
        );
        let evs = t.events.lock().unwrap().clone();
        assert!(
            !evs.iter().any(|e| e == "open:gw-gap"),
            "must NEVER emit open:gw-gap after close between ready and registration; events={evs:?}"
        );
    }

    // Sub-case D: Concurrent `ready` delivery racing `close_gateway_streams` via Barrier(2).
    {
        let t = Arc::new(StartupCloseTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            start_entered: None,
            start_release: None,
            emit_ready_on_start: false,
            close_hub_inside_start: None,
            backoff_once_ms: AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
        });
        let hub = P2pHub::new();
        hub.set_transport(t.clone());

        let hub_open = hub.clone();
        let open_task = tokio::spawn(async move {
            hub_open
                .open_stream("gw-race", &"55".repeat(32), &"66".repeat(32), None, Duration::from_secs(3), false)
                .await
        });
        tokio::time::sleep(Duration::from_millis(25)).await;

        let barrier = Arc::new(Barrier::new(2));
        let b1 = barrier.clone();
        let sink = t.sink.lock().unwrap().as_ref().unwrap().clone();
        let th_ready = std::thread::spawn(move || {
            b1.wait();
            sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
        });
        let b2 = barrier.clone();
        let hub_close = hub.clone();
        let th_close = std::thread::spawn(move || {
            b2.wait();
            hub_close.close_gateway_streams("gw-race");
        });
        th_ready.join().unwrap();
        th_close.join().unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), open_task).await.unwrap();

        let evs = t.events.lock().unwrap().clone();
        let close_idx = evs.iter().position(|e| e == "close_gateway:gw-race");
        let open_idx = evs.iter().position(|e| e == "open:gw-race");
        if let (Some(c), Some(o)) = (close_idx, open_idx) {
            assert!(
                o < c,
                "open:gw-race MUST NEVER be emitted after close_gateway:gw-race! events={evs:?}"
            );
        }
    }
}

// =============================================================================
// Item 2 (I1): An old generation's delayed exit MUST NOT complete the current
// generation's lifecycle waiters; and a live generation that fails to ack
// resume within timeout is terminated before marking Active.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_2_old_generation_exit_cannot_complete_current_generation_resume_waiter() {
    struct MultiGenResumeTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoders: Mutex<HashMap<u64, FrameDecoder>>,
        current_gen: AtomicU64,
        gen2_resume_received: Arc<SyncGate>,
        gen2_resumed_release: Arc<SyncGate>,
        suppress_resumed_for_gen: AtomicU64,
        terminated: Mutex<Vec<u64>>,
    }

    impl P2pTransport for MultiGenResumeTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let g = self.current_gen.load(Ordering::SeqCst);
            Ok(g)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self
                .decoders
                .lock()
                .unwrap()
                .entry(gen)
                .or_default()
                .push(&data)
                .unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": msg["req_id"].as_u64().unwrap(),
                                "stream_id": msg["stream_id"].as_u64().unwrap(),
                            }))
                            .unwrap(),
                        );
                    }
                    Some("suspend") => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        );
                    }
                    Some("resume") => {
                        if self.suppress_resumed_for_gen.load(Ordering::SeqCst) == gen {
                            continue;
                        }
                        let req_id = msg["req_id"].clone();
                        if gen == 2 {
                            self.gen2_resume_received.release();
                            let release = self.gen2_resumed_release.clone();
                            let sink2 = sink.clone();
                            std::thread::spawn(move || {
                                release.wait();
                                sink2.on_ipc_bytes(
                                    2,
                                    encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id})).unwrap(),
                                );
                            });
                        } else {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id})).unwrap(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, gen: u64) {
            self.terminated.lock().unwrap().push(gen);
        }
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let gen2_recv = SyncGate::new();
    let gen2_release = SyncGate::new();
    let _gen2_guard = gen2_release.guard();
    let t = Arc::new(MultiGenResumeTransport {
        sink: Mutex::new(None),
        decoders: Mutex::new(HashMap::new()),
        current_gen: AtomicU64::new(1),
        gen2_resume_received: gen2_recv.clone(),
        gen2_resumed_release: gen2_release.clone(),
        suppress_resumed_for_gen: AtomicU64::new(0),
        terminated: Mutex::new(Vec::new()),
    });
    let hub = P2pHub::new();
    hub.set_transport(t.clone());
    let sink = t.sink.lock().unwrap().as_ref().unwrap().clone();

    // Part A: Gen 1 runs, then native transport switches to Gen 2 while Gen 1's exit callback is delayed!
    sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
    let _s1 = hub
        .open_stream("gw", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s1);

    // Switch to gen 2 (simulating native running cleared before delayed on_worklet_closed(1)).
    t.current_gen.store(2, Ordering::SeqCst);
    sink.on_ipc_bytes(2, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
    let _s2 = hub
        .open_stream("gw", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s2);

    // Suspend gen 2 cleanly.
    hub.suspend().await;

    // Start resume() + wait_until_resumed(). Gen 2's `"resumed"` ack is gated!
    let hub_res = hub.clone();
    let resumer = tokio::spawn(async move { hub_res.resume().await });
    let hub_wait = hub.clone();
    let waiter = tokio::spawn(async move { hub_wait.wait_until_resumed().await });

    tokio::task::spawn_blocking(move || gen2_recv.wait())
        .await
        .unwrap();

    // Deliver delayed exit of OLD generation 1 -> MUST NOT complete gen 2's resume waiter!
    sink.on_worklet_closed(1, Some("delayed old gen 1 exit".into()));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !waiter.is_finished(),
        "old generation 1 exit MUST NOT release wait_until_resumed() for generation 2 (Item 2)"
    );
    assert!(
        !hub.is_active_and_applied(),
        "applied_lifecycle must remain Suspended until gen 2 acknowledges resume"
    );

    // Now deliver gen 2's matching `"resumed"` ack -> waiter & resumer complete!
    gen2_release.release();
    tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("wait_until_resumed must finish once gen 2 acks resumed")
        .unwrap();
    resumer.await.unwrap();
    assert!(hub.is_active_and_applied());

    // Part B: If a live generation NEVER acks `"resume"` (times out), hub terminates it before Active.
    t.current_gen.store(3, Ordering::SeqCst);
    sink.on_ipc_bytes(3, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
    let _s3 = hub
        .open_stream("gw", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s3);

    t.suppress_resumed_for_gen.store(3, Ordering::SeqCst);
    hub.suspend().await;
    hub.resume().await;
    assert!(
        t.terminated.lock().unwrap().contains(&3),
        "live generation 3 that failed to ack resume must be terminated before declaring Active"
    );
    assert!(hub.is_active_and_applied());
}

// =============================================================================
// Item 3: Malformed / unknown `{"ok":false,...}` redemption replies preserve
// pending identity; documented codes (`invalid|expired|used|busy|bad_request`)
// delete provisional identity on fresh attempts.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_3_malformed_and_unknown_rejections_preserve_pending_documented_codes_delete() {
    struct StaticReplyTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        reply: String,
    }

    impl P2pTransport for StaticReplyTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"].as_str() == Some("open") {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "proto": 1,
                                    "req_id": msg["req_id"].as_u64().unwrap(),
                                    "stream_id": msg["stream_id"].as_u64().unwrap(),
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    FrameType::Data => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_frame(FrameType::Data, f.stream_id, self.reply.as_bytes()).unwrap(),
                        );
                        sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    // 1. Malformed / unknown rejections MUST be treated as ambiguous -> Pending, keeping gateway + seed!
    for (idx, (label, reply)) in [
        ("missing_error", "{\"ok\":false}\n"),
        ("numeric_error", "{\"ok\":false,\"error\":42}\n"),
        ("null_error", "{\"ok\":false,\"error\":null}\n"),
        ("unknown_error", "{\"ok\":false,\"error\":\"mystery_reason\"}\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
                .unwrap();
        let client = HermesClient::new(manager.clone());
        client.set_p2p_transport(Arc::new(StaticReplyTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            reply: reply.to_owned(),
        }));

        let outcome = client
            .redeem_p2p_invite(
                future_invite_code(&"aa".repeat(32), (idx + 1) as u8),
                Some(format!("Ambiguous-{label}")),
                "Angelo".into(),
                false,
                2_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_or_else(|e| panic!("{label}: malformed rejection MUST preserve Pending, got Err({e:?})"));
        let gw = match outcome {
            P2pRedeemOutcome::Pending { gateway, .. } => gateway,
            other => panic!("{label}: expected Pending, got {other:?}"),
        };
        assert!(gw.p2p_pending, "{label}: gateway must remain pending");
        let key_id = gw.p2p_device_key_id.as_deref().unwrap();
        assert!(
            store.contains(&p2p_device_key_secret_name(key_id)),
            "{label}: device seed MUST be preserved"
        );
        assert!(
            manager.get_gateway(gw.id.clone()).is_some(),
            "{label}: pending gateway MUST be preserved"
        );
    }

    // 2. Documented definite rejection codes (`server.mjs` + `invite.mjs:commitRedemption` prove
    //    none follow a commit on a fresh attempt) MUST delete provisional gateway + seed!
    for (idx, (code, expected_reason)) in [
        ("invalid", "invite_invalid"),
        ("expired", "invite_expired"),
        ("used", "invite_used"),
        ("busy", "invite_busy"),
        ("bad_request", "invite_bad_request"),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
                .unwrap();
        let client = HermesClient::new(manager.clone());
        client.set_p2p_transport(Arc::new(StaticReplyTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            reply: format!("{{\"ok\":false,\"error\":\"{code}\"}}\n"),
        }));

        let err = client
            .redeem_p2p_invite(
                future_invite_code(&"bb".repeat(32), (idx + 10) as u8),
                Some(format!("Reject-{code}")),
                "Angelo".into(),
                false,
                2_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_err();
        match err {
            HermesError::Refused { reason, .. } => assert_eq!(reason, expected_reason),
            other => panic!("{code}: expected Refused({expected_reason}), got {other:?}"),
        }
        assert!(
            manager.list_gateways().is_empty(),
            "{code}: fresh documented rejection must remove provisional gateway"
        );
        assert_eq!(store.len(), 0, "{code}: fresh documented rejection must remove provisional seed");
    }
}

// =============================================================================
// Item 4: `clear_transport()` fences all generations and wakes+fails every
// hub waiter without relying on native `on_worklet_closed` callbacks.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_4_clear_transport_fails_and_wakes_all_hub_waiters_without_native_exit_callback() {
    struct SilentShutdownTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        emit_ready: bool,
        reply_opened: AtomicBool,
        backpressure_data: AtomicBool,
        gen: AtomicU64,
        shutdown_called: AtomicBool,
    }

    impl P2pTransport for SilentShutdownTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                && self.emit_ready
            {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let mut tmp = FrameDecoder::new();
            let peek = tmp.push(&data).unwrap();
            if self.backpressure_data.load(Ordering::SeqCst)
                && peek.iter().any(|f| f.kind == FrameType::Data)
            {
                return Err(P2pTransportError::Backpressure);
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind == FrameType::Control {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    if msg["op"].as_str() == Some("open") && self.reply_opened.load(Ordering::SeqCst) {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": msg["req_id"].as_u64().unwrap(),
                                "stream_id": msg["stream_id"].as_u64().unwrap(),
                            }))
                            .unwrap(),
                        );
                    }
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {
            // Deliberately emits NO `on_worklet_closed` callback (matches macOS/Android shutdown).
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    // Hub 1: ready waiter parked in `wait_ready`.
    let t1 = Arc::new(SilentShutdownTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: false,
        reply_opened: AtomicBool::new(false),
        backpressure_data: AtomicBool::new(false),
        gen: AtomicU64::new(0),
        shutdown_called: AtomicBool::new(false),
    });
    let hub1 = P2pHub::new();
    hub1.set_transport(t1.clone());
    let hub1_c = hub1.clone();
    let ready_task = tokio::spawn(async move {
        hub1_c
            .open_stream("gw-1", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(10), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!ready_task.is_finished());

    hub1.clear_transport();
    let res_ready = tokio::time::timeout(Duration::from_millis(500), ready_task)
        .await
        .expect("clear_transport must fail ready waiter immediately without native exit callback")
        .unwrap();
    assert!(matches!(res_ready, Err(ref e) if e.raw_code.as_deref() == Some("TRANSPORT_SHUTDOWN")));
    assert!(t1.shutdown_called.load(Ordering::SeqCst));

    // Hub 2: pending-open reply waiter, open-capacity waiter, and stream flush waiter!
    let t2 = Arc::new(SilentShutdownTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: true,
        reply_opened: AtomicBool::new(true),
        backpressure_data: AtomicBool::new(false),
        gen: AtomicU64::new(0),
        shutdown_called: AtomicBool::new(false),
    });
    let hub2 = P2pHub::new();
    hub2.set_transport(t2.clone());
    let mut s1 = hub2
        .open_stream("gw-s1", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();

    // Park open_reply (accepts `open` into IPC, never replies `opened`).
    t2.reply_opened.store(false, Ordering::SeqCst);
    let hub2_r = hub2.clone();
    let reply_task = tokio::spawn(async move {
        hub2_r
            .open_stream("gw-reply", &"33".repeat(32), &"44".repeat(32), None, Duration::from_secs(10), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Trigger backpressure so s1.flush() and open_cap both park!
    t2.backpressure_data.store(true, Ordering::SeqCst);
    s1.write_all(b"bp-data").await.unwrap();
    let flush_task = tokio::spawn(async move { s1.flush().await });
    let hub2_c = hub2.clone();
    let cap_task = tokio::spawn(async move {
        hub2_c
            .open_stream("gw-cap", &"55".repeat(32), &"66".repeat(32), None, Duration::from_secs(10), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!reply_task.is_finished());
    assert!(!flush_task.is_finished());
    assert!(!cap_task.is_finished());

    hub2.clear_transport();

    let r1 = tokio::time::timeout(Duration::from_millis(500), reply_task)
        .await
        .expect("clear_transport must fail pending-open waiter")
        .unwrap();
    let r2 = tokio::time::timeout(Duration::from_millis(500), cap_task)
        .await
        .expect("clear_transport must fail capacity-parked open waiter")
        .unwrap();
    let r3 = tokio::time::timeout(Duration::from_millis(500), flush_task)
        .await
        .expect("clear_transport must fail flush waiter")
        .unwrap();
    assert!(matches!(r1, Err(ref e) if e.raw_code.as_deref() == Some("TRANSPORT_SHUTDOWN")));
    assert!(matches!(r2, Err(ref e) if e.raw_code.as_deref() == Some("TRANSPORT_SHUTDOWN")));
    assert!(r3.is_err());
}

// =============================================================================
// Item 6: `open_stream` waits (bounded by caller timeout) while
// `desired == Active && applied == Suspended` so opens racing an in-flight
// `resume()` never emit `"open"` ahead of `"resume"` or fail transiently.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_6_open_stream_waits_for_in_flight_resume_before_sending_open() {
    struct ResumeRaceTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        worklet_suspended: AtomicBool,
        resume_received: Arc<SyncGate>,
        resumed_release: Arc<SyncGate>,
        ops_log: Mutex<Vec<String>>,
    }

    impl P2pTransport for ResumeRaceTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                let op = msg["op"].as_str().unwrap_or("").to_owned();
                self.ops_log.lock().unwrap().push(op.clone());
                match op.as_str() {
                    "suspend" => {
                        self.worklet_suspended.store(true, Ordering::SeqCst);
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        );
                    }
                    "resume" => {
                        self.resume_received.release();
                        let release = self.resumed_release.clone();
                        let sink2 = sink.clone();
                        let req_id = msg["req_id"].clone();
                        std::thread::spawn(move || {
                            release.wait();
                            sink2.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id})).unwrap(),
                            );
                        });
                    }
                    "open" => {
                        let req_id = msg["req_id"].as_u64().unwrap();
                        let sid = msg["stream_id"].as_u64().unwrap();
                        if self.worklet_suspended.load(Ordering::SeqCst) {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "open_error",
                                    "proto": 1,
                                    "req_id": req_id,
                                    "code": "SUSPENDED",
                                    "message": "P2P runtime is suspended"
                                }))
                                .unwrap(),
                            );
                        } else {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "proto": 1,
                                    "req_id": req_id,
                                    "stream_id": sid,
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let resume_recv = SyncGate::new();
    let resumed_rel = SyncGate::new();
    let _resumed_guard = resumed_rel.guard();
    let t = Arc::new(ResumeRaceTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        worklet_suspended: AtomicBool::new(false),
        resume_received: resume_recv.clone(),
        resumed_release: resumed_rel.clone(),
        ops_log: Mutex::new(Vec::new()),
    });
    let hub = P2pHub::new();
    hub.set_transport(t.clone());

    // Start gen 1, then suspend cleanly.
    let _s0 = hub
        .open_stream("gw-init", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s0);
    t.ops_log.lock().unwrap().clear();
    hub.suspend().await;

    // Start resume() (blocked awaiting `"resumed"`).
    let hub_res = hub.clone();
    let resumer = tokio::spawn(async move { hub_res.resume().await });
    tokio::task::spawn_blocking(move || resume_recv.wait())
        .await
        .unwrap();

    assert!(!hub.is_suspended(), "desired is Active");
    assert!(!hub.is_active_and_applied(), "applied is still Suspended");

    // Concurrent open_stream MUST wait for applied == Active instead of sending `open` early!
    let hub_open = hub.clone();
    let open_task = tokio::spawn(async move {
        hub_open
            .open_stream("gw-6", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(3), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !open_task.is_finished(),
        "open_stream must wait while resume is still applying (Item 6)"
    );
    assert_eq!(
        *t.ops_log.lock().unwrap(),
        vec!["suspend", "resume"],
        "must NOT emit `open` before `resume` finishes applying!"
    );

    // Complete resume -> open_stream proceeds and succeeds cleanly!
    t.worklet_suspended.store(false, Ordering::SeqCst);
    resumed_rel.release();
    resumer.await.unwrap();
    let stream = tokio::time::timeout(Duration::from_secs(2), open_task)
        .await
        .expect("open_stream must complete once resume finishes")
        .unwrap()
        .expect("open_stream must succeed without transient SUSPENDED error");
    assert_eq!(stream.generation(), 1);
    assert_eq!(*t.ops_log.lock().unwrap(), vec!["suspend", "resume", "open"]);
}

// =============================================================================
// Item 7: Dropping `resume()` or `suspend()` mid-`await_lifecycle_ack` MUST
// NOT abandon the transition (hub-owned spawned task completes it).
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_7_dropping_resume_mid_ack_still_completes_applied_active() {
    struct CancelResumeTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        resume_received: Arc<SyncGate>,
        resumed_release: Arc<SyncGate>,
        suspend_received: Arc<SyncGate>,
        suspended_release: Arc<SyncGate>,
        gate_suspend: AtomicBool,
        native_suspend_calls: AtomicUsize,
    }

    impl P2pTransport for CancelResumeTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": msg["req_id"].as_u64().unwrap(),
                                "stream_id": msg["stream_id"].as_u64().unwrap(),
                            }))
                            .unwrap(),
                        );
                    }
                    Some("suspend") => {
                        let req_id = msg["req_id"].clone();
                        if self.gate_suspend.load(Ordering::SeqCst) {
                            self.suspend_received.release();
                            let rel = self.suspended_release.clone();
                            let sink2 = sink.clone();
                            std::thread::spawn(move || {
                                rel.wait();
                                sink2.on_ipc_bytes(
                                    gen,
                                    encode_control(&json!({"op": "suspended", "proto": 1, "req_id": req_id})).unwrap(),
                                );
                            });
                        } else {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "suspended", "proto": 1, "req_id": req_id})).unwrap(),
                            );
                        }
                    }
                    Some("resume") => {
                        self.resume_received.release();
                        let rel = self.resumed_release.clone();
                        let sink2 = sink.clone();
                        let req_id = msg["req_id"].clone();
                        std::thread::spawn(move || {
                            rel.wait();
                            sink2.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id})).unwrap(),
                            );
                        });
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {
            self.native_suspend_calls.fetch_add(1, Ordering::SeqCst);
        }
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let resume_recv = SyncGate::new();
    let resumed_rel = SyncGate::new();
    let _resumed_guard = resumed_rel.guard();
    let susp_recv = SyncGate::new();
    let susp_rel = SyncGate::new();
    let _susp_guard = susp_rel.guard();
    let t = Arc::new(CancelResumeTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        resume_received: resume_recv.clone(),
        resumed_release: resumed_rel.clone(),
        suspend_received: susp_recv.clone(),
        suspended_release: susp_rel.clone(),
        gate_suspend: AtomicBool::new(false),
        native_suspend_calls: AtomicUsize::new(0),
    });
    let hub = P2pHub::new();
    hub.set_transport(t.clone());

    let _s = hub
        .open_stream("gw-7", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s);
    hub.suspend().await;

    // 1. Start `hub.resume()` and DROP the caller's future mid-`await_lifecycle_ack`!
    let hub_r = hub.clone();
    let resume_caller = tokio::spawn(async move { hub_r.resume().await });
    tokio::task::spawn_blocking(move || resume_recv.wait())
        .await
        .unwrap();
    resume_caller.abort();
    let _ = resume_caller.await;

    // Deliver `"resumed"` AFTER caller was cancelled -> hub-owned task MUST still apply Active!
    resumed_rel.release();
    tokio::time::timeout(Duration::from_secs(2), hub.wait_until_resumed())
        .await
        .expect("dropped resume() caller MUST NOT leave applied_lifecycle stuck at Suspended (Item 7)");
    assert!(hub.is_active_and_applied());

    // 2. Same cancel-safety check for `hub.suspend()` dropped mid-`await_lifecycle_ack`!
    t.gate_suspend.store(true, Ordering::SeqCst);
    let before_susp = t.native_suspend_calls.load(Ordering::SeqCst);
    let hub_s = hub.clone();
    let suspend_caller = tokio::spawn(async move { hub_s.suspend().await });
    tokio::task::spawn_blocking(move || susp_recv.wait())
        .await
        .unwrap();
    suspend_caller.abort();
    let _ = suspend_caller.await;

    susp_rel.release();
    for _ in 0..40 {
        if t.native_suspend_calls.load(Ordering::SeqCst) > before_susp {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        t.native_suspend_calls.load(Ordering::SeqCst) > before_susp,
        "dropped suspend() caller must still complete native transport.suspend() (Item 7)"
    );
}

// =============================================================================
// Item 8: Crash-backoff sleep in `ensure_started_async` wakes immediately on
// `suspend()` instead of waiting for the full backoff timer.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_8_crash_backoff_sleep_wakes_immediately_on_suspend() {
    struct BackoffTransport;
    impl P2pTransport for BackoffTransport {
        fn attach_sink(&self, _sink: Arc<P2pInboundSink>) {}
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            Err(P2pTransportError::Backoff {
                retry_after_ms: 5_000,
            })
        }
        fn send_ipc(&self, _gen: u64, _data: Vec<u8>) -> Result<(), P2pTransportError> {
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let hub = P2pHub::new();
    hub.set_transport(Arc::new(BackoffTransport));

    let started = Instant::now();
    let hub_open = hub.clone();
    let open_task = tokio::spawn(async move {
        hub_open
            .open_stream("gw-8", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(10), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!open_task.is_finished(), "open_stream should be parked in 5s backoff sleep");

    hub.suspend().await;
    let res = tokio::time::timeout(Duration::from_millis(500), open_task)
        .await
        .expect("suspend() MUST wake crash-backoff sleep immediately (Item 8)")
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "backoff sleep took too long to wake on suspend: {:?}",
        started.elapsed()
    );
    assert!(
        matches!(res, Err(ref e) if e.kind == P2pDialErrorKind::Suspended),
        "expected Suspended, got {:?}",
        res.err()
    );
}

// =============================================================================
// Delta Item 1 (run 50× + revert proof): A delayed same-generation `"resumed"`
// or `"suspended"` ack carrying an older `req_id` (or missing `req_id`) MUST
// NOT complete a newer transition (`resume A → suspend B → resume C` and
// `suspend A → resume B → suspend C`).
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_delta1_stale_same_gen_lifecycle_ack_cannot_complete_newer_transition() {
    struct ManualAckTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        auto_ack_suspend: AtomicBool,
        auto_ack_resume: AtomicBool,
        resume_req_ids: Mutex<Vec<u64>>,
        suspend_req_ids: Mutex<Vec<u64>>,
        native_suspend_calls: AtomicUsize,
    }

    impl P2pTransport for ManualAckTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": msg["req_id"].as_u64().unwrap(),
                                "stream_id": msg["stream_id"].as_u64().unwrap(),
                            }))
                            .unwrap(),
                        );
                    }
                    Some("suspend") => {
                        let req_id = msg["req_id"].as_u64().expect("suspend must carry req_id");
                        self.suspend_req_ids.lock().unwrap().push(req_id);
                        if self.auto_ack_suspend.load(Ordering::SeqCst) {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "suspended", "proto": 1, "req_id": req_id}))
                                    .unwrap(),
                            );
                        }
                    }
                    Some("resume") => {
                        let req_id = msg["req_id"].as_u64().expect("resume must carry req_id");
                        self.resume_req_ids.lock().unwrap().push(req_id);
                        if self.auto_ack_resume.load(Ordering::SeqCst) {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id}))
                                    .unwrap(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {
            self.native_suspend_calls.fetch_add(1, Ordering::SeqCst);
        }
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let t = Arc::new(ManualAckTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        auto_ack_suspend: AtomicBool::new(true),
        auto_ack_resume: AtomicBool::new(false),
        resume_req_ids: Mutex::new(Vec::new()),
        suspend_req_ids: Mutex::new(Vec::new()),
        native_suspend_calls: AtomicUsize::new(0),
    });
    let hub = P2pHub::new();
    hub.set_transport(t.clone());

    // Boot gen 1 cleanly.
    let _s = hub
        .open_stream("gw-seq", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s);
    let sink = t.sink.lock().unwrap().as_ref().unwrap().clone();

    // Part A: `resume A -> suspend B -> resume C` on the SAME generation 1!
    hub.suspend().await;

    // Transition A: start resume A (will park waiting for A's ack).
    let hub_a = hub.clone();
    let res_a = tokio::spawn(async move { hub_a.resume().await });
    for _ in 0..40 {
        if !t.resume_req_ids.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let req_a = t.resume_req_ids.lock().unwrap()[0];

    // Transition B: suspend B supersedes resume A (auto-acks B's suspend immediately).
    hub.suspend().await;
    let _ = res_a.await;

    // Transition C: start resume C + wait_until_resumed().
    let hub_c = hub.clone();
    let res_c = tokio::spawn(async move { hub_c.resume().await });
    let hub_w = hub.clone();
    let waiter_c = tokio::spawn(async move { hub_w.wait_until_resumed().await });
    for _ in 0..40 {
        if t.resume_req_ids.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let req_c = t.resume_req_ids.lock().unwrap()[1];
    assert_ne!(req_a, req_c, "distinct resume transitions must carry distinct req_ids");

    // Deliver delayed ack for A AND an ack missing req_id -> NEITHER may complete C!
    sink.on_ipc_bytes(
        1,
        encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_a})).unwrap(),
    );
    sink.on_ipc_bytes(
        1,
        encode_control(&json!({"op": "resumed", "proto": 1})).unwrap(),
    );
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(
        !waiter_c.is_finished(),
        "stale same-gen resumed(req_id=A) MUST NOT complete resume C (Delta Item 1)"
    );
    assert!(!hub.is_active_and_applied());

    // Now deliver C's matching req_id -> C completes immediately!
    sink.on_ipc_bytes(
        1,
        encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_c})).unwrap(),
    );
    tokio::time::timeout(Duration::from_secs(2), waiter_c)
        .await
        .expect("matching resumed(req_id=C) must complete wait_until_resumed()")
        .unwrap();
    res_c.await.unwrap();
    assert!(hub.is_active_and_applied());

    // Part B: `suspend A -> resume B -> suspend C` on the SAME generation 1!
    t.auto_ack_suspend.store(false, Ordering::SeqCst);
    t.auto_ack_resume.store(true, Ordering::SeqCst);
    t.suspend_req_ids.lock().unwrap().clear();

    let hub_sa = hub.clone();
    let susp_a = tokio::spawn(async move { hub_sa.suspend().await });
    for _ in 0..40 {
        if !t.suspend_req_ids.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let susp_req_a = t.suspend_req_ids.lock().unwrap()[0];

    // Resume B supersedes suspend A.
    hub.resume().await;
    let _ = susp_a.await;

    // Suspend C parks awaiting its own `"suspended"` ack before calling native `t.suspend()`.
    let native_before_c = t.native_suspend_calls.load(Ordering::SeqCst);
    let hub_sc = hub.clone();
    let susp_c = tokio::spawn(async move { hub_sc.suspend().await });
    for _ in 0..40 {
        if t.suspend_req_ids.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let susp_req_c = t.suspend_req_ids.lock().unwrap()[1];
    assert_ne!(susp_req_a, susp_req_c);

    // Delayed `"suspended"` for A MUST NOT trigger native `t.suspend()` for C early!
    sink.on_ipc_bytes(
        1,
        encode_control(&json!({"op": "suspended", "proto": 1, "req_id": susp_req_a})).unwrap(),
    );
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert_eq!(
        t.native_suspend_calls.load(Ordering::SeqCst),
        native_before_c,
        "stale same-gen suspended(req_id=A) MUST NOT release suspend C early"
    );

    // Matching `"suspended"` for C completes C and calls native `t.suspend()`!
    sink.on_ipc_bytes(
        1,
        encode_control(&json!({"op": "suspended", "proto": 1, "req_id": susp_req_c})).unwrap(),
    );
    tokio::time::timeout(Duration::from_secs(2), susp_c)
        .await
        .expect("matching suspended(req_id=C) must finish suspend C")
        .unwrap();
    assert!(t.native_suspend_calls.load(Ordering::SeqCst) > native_before_c);
}

// =============================================================================
// Delta-2 Item 1 (End-to-End): Real Rust `P2pHub` + real `worklet-core.cjs`
// (running in Node over stdio binary IPC) racing Bare's native suspend/resume
// hooks (`emitAck: false`) while `dht.suspend()`/`dht.resume()` are pending.
// Must NOT time out (~2 s) or call `terminate(1)` on a healthy worklet!
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_delta2_1_real_worklet_native_resume_hook_never_suppresses_ipc_ack() {
    struct NodeWorkletProc {
        child: Child,
        stdin: Option<ChildStdin>,
        reader: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for NodeWorkletProc {
        fn drop(&mut self) {
            self.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(h) = self.reader.take() {
                let _ = h.join();
            }
        }
    }

    struct RealNodeWorkletTransport {
        worklet_core_path: PathBuf,
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        proc: Mutex<Option<NodeWorkletProc>>,
        gen: AtomicU64,
        terminate_calls: AtomicUsize,
    }

    impl P2pTransport for RealNodeWorkletTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let mut guard = self.proc.lock().unwrap();
            if guard.is_some() {
                return Ok(self.gen.load(Ordering::SeqCst));
            }
            let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
            let script = r#"
import { EventEmitter } from 'node:events'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
const corePath = process.argv[1]
const { createWorkletHost } = await import(pathToFileURL(corePath).href)
const { FrameDecoder, FrameType, encodeFrame } = await import(
  pathToFileURL(path.join(path.dirname(corePath), 'protocol.cjs')).href
)
let hostRef = null
let ipcResumeCount = 0
let oppositeFired = false
let suspendNativeFired = false
class FakeDHT {
  static keyPair () { return { publicKey: Buffer.alloc(32, 1), secretKey: Buffer.alloc(64, 2) } }
  async ready () {}
  async destroy () {}
  async suspend () {
    const fire = !suspendNativeFired
    if (fire) {
      suspendNativeFired = true
      setTimeout(() => { hostRef?.suspend({ emitAck: false }) }, 5)
    }
    await new Promise((r) => setTimeout(r, 20))
    if (fire) suspendNativeFired = false
  }
  async resume () {
    // Cycle 2 (Codex/Agy opposite-direction repro): while IPC resume's dht.resume() is pending,
    // an opposite-direction native suspend arrives at 5 ms so dht.resume() finishes while
    // desiredSuspended=true, then native resume restores Active at 35 ms.
    if (ipcResumeCount === 2 && !oppositeFired) {
      oppositeFired = true
      setTimeout(() => { hostRef?.suspend({ emitAck: false }) }, 5)
      setTimeout(() => { hostRef?.resume({ emitAck: false }) }, 35)
    }
    await new Promise((r) => setTimeout(r, 25))
  }
  connect () {
    const ee = new EventEmitter()
    ee.remotePublicKey = Buffer.alloc(32, 0xaa)
    ee.destroyed = false
    ee.destroying = false
    ee.write = (buf) => { queueMicrotask(() => ee.emit('data', Buffer.from(buf))); return true }
    ee.end = () => { queueMicrotask(() => { ee.emit('finish'); ee.emit('end'); ee.emit('close') }) }
    ee.pause = () => {}
    ee.resume = () => {}
    ee.destroy = () => { ee.destroyed = true; queueMicrotask(() => ee.emit('close')) }
    queueMicrotask(() => ee.emit('open'))
    return ee
  }
}
const ipc = new EventEmitter()
ipc.write = (buf) => { process.stdout.write(buf); return true }
ipc.end = () => { try { process.stdout.end() } catch {} }
ipc.destroy = () => {}
const stdinDec = new FrameDecoder()
process.stdin.on('data', (chunk) => {
  for (const f of stdinDec.push(chunk)) {
    if (f.type === FrameType.CONTROL) {
      const msg = JSON.parse(Buffer.from(f.payload).toString('utf8'))
      if (msg.op === '__native_resume') {
        hostRef?.resume({ emitAck: false })
        continue
      }
      if (msg.op === '__native_suspend') {
        hostRef?.suspend({ emitAck: false })
        continue
      }
      if (msg.op === 'resume') {
        ipcResumeCount++
      }
    }
    ipc.emit('data', encodeFrame(f.type, f.streamId, f.payload))
  }
})
process.stdin.on('end', () => ipc.emit('close'))
hostRef = createWorkletHost({ ipc, DHT: FakeDHT })
"#;
            let mut child = Command::new("node")
                .arg("--input-type=module")
                .arg("-e")
                .arg(script)
                .arg(&self.worklet_core_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|e| P2pTransportError::Failed {
                    message: format!("failed to spawn node worklet harness: {e}"),
                })?;
            let stdin = child.stdin.take().unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            let reader = std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            sink.on_worklet_closed(gen, Some("node stdout closed".into()));
                            break;
                        }
                        Ok(n) => sink.on_ipc_bytes(gen, buf[..n].to_vec()),
                    }
                }
            });
            *guard = Some(NodeWorkletProc {
                child,
                stdin: Some(stdin),
                reader: Some(reader),
            });
            Ok(gen)
        }
        fn send_ipc(&self, _gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let mut guard = self.proc.lock().unwrap();
            let Some(p) = guard.as_mut() else {
                return Err(P2pTransportError::Closed);
            };
            let Some(stdin) = p.stdin.as_mut() else {
                return Err(P2pTransportError::Closed);
            };
            stdin
                .write_all(&data)
                .and_then(|_| stdin.flush())
                .map_err(|_| P2pTransportError::Closed)
        }
        fn terminate(&self, _gen: u64) {
            self.terminate_calls.fetch_add(1, Ordering::SeqCst);
            let mut guard = self.proc.lock().unwrap();
            guard.take();
        }
        fn suspend(&self) {
            if let Ok(frame) = encode_control(&json!({"op": "__native_suspend", "proto": 1})) {
                let _ = self.send_ipc(self.gen.load(Ordering::SeqCst), frame);
            }
        }
        fn resume(&self) {
            // Mirror production `BareKitP2pTransport::resume()`, firing native
            // `host.resume({ emitAck: false })` right before Rust enqueues IPC `resume` (Claude nit 3).
            if let Ok(frame) = encode_control(&json!({"op": "__native_resume", "proto": 1})) {
                let _ = self.send_ipc(self.gen.load(Ordering::SeqCst), frame);
            }
        }
        fn shutdown(&self) {
            let mut guard = self.proc.lock().unwrap();
            guard.take();
        }
    }

    let worklet_core_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../p2p-worklet/src/worklet-core.cjs")
        .canonicalize()
        .expect("worklet-core.cjs must exist");

    let transport = Arc::new(RealNodeWorkletTransport {
        worklet_core_path,
        sink: Mutex::new(None),
        proc: Mutex::new(None),
        gen: AtomicU64::new(0),
        terminate_calls: AtomicUsize::new(0),
    });
    let hub = P2pHub::new();
    hub.set_transport(transport.clone());

    // Boot real worklet-core.cjs (creates FakeDHT instance in dhtPool) via open_stream.
    let mut s1 = hub
        .open_stream(
            "gw-e2e",
            &"11".repeat(32),
            &"22".repeat(32),
            None,
            Duration::from_secs(5),
            false,
        )
        .await
        .expect("initial open_stream against real worklet-core.cjs must succeed");
    assert_eq!(s1.generation(), 1);
    s1.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    s1.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping");
    drop(s1);

    // Run 2 suspend/resume cycles where Bare's native suspend/resume hooks (`emitAck: false`)
    // fire 5 ms into the 25 ms async dht.suspend()/dht.resume().
    for cycle in 1..=2 {
        let susp_start = Instant::now();
        hub.suspend().await;
        let susp_elapsed = susp_start.elapsed();
        assert!(
            susp_elapsed < Duration::from_millis(400),
            "cycle {cycle}: hub.suspend() must receive real worklet ack promptly (took {susp_elapsed:?})"
        );

        let res_start = Instant::now();
        hub.resume().await;
        let res_elapsed = res_start.elapsed();
        assert!(
            res_elapsed < Duration::from_millis(1200),
            "cycle {cycle}: hub.resume() must NOT hit 2 s timeout when native resume hook fires mid-dht.resume() (took {res_elapsed:?})"
        );
        assert_eq!(
            transport.terminate_calls.load(Ordering::SeqCst),
            0,
            "cycle {cycle}: healthy worklet MUST NOT be terminated on resume!"
        );
        assert!(hub.is_active_and_applied());
    }

    // Allow Cycle 2's injected `+35 ms` native resume (following the `+5 ms` opposite-direction
    // native suspend) to finish settling the fake DHT back to Active before opening `s2`.
    tokio::time::sleep(Duration::from_millis(120)).await;

    // Stream opened AFTER both suspend/resume cycles still runs cleanly on generation 1!
    let mut s2 = hub
        .open_stream(
            "gw-e2e-2",
            &"11".repeat(32),
            &"22".repeat(32),
            None,
            Duration::from_secs(5),
            false,
        )
        .await
        .expect("open_stream after resume must succeed on the surviving generation");
    assert_eq!(s2.generation(), 1);
    s2.write_all(b"alive").await.unwrap();
    let mut echo2 = [0u8; 5];
    s2.read_exact(&mut echo2).await.unwrap();
    assert_eq!(&echo2, b"alive");
    drop(s2);

    hub.clear_transport();
}

// =============================================================================
// Delta-2 Item 3: `transport_epoch` isolates retired sinks, retired stream
// drops, in-flight `ensure_started()` completions, and direct `set_transport`
// replacement so a fresh transport restarting at generation 1 is never poisoned.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_delta2_3_transport_epoch_isolates_retired_sinks_and_inflight_start() {
    struct EpochTestTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        emit_ready: bool,
        start_entered: Option<Arc<SyncGate>>,
        start_release: Option<Arc<SyncGate>>,
        terminate_seen: Option<Arc<SyncGate>>,
        terminated_gens: Mutex<Vec<u64>>,
        resets_received: Mutex<Vec<u32>>,
        shutdown_called: AtomicBool,
    }

    impl EpochTestTransport {
        fn simple(emit_ready: bool) -> Arc<Self> {
            Arc::new(Self {
                sink: Mutex::new(None),
                decoder: Mutex::new(FrameDecoder::new()),
                gen: AtomicU64::new(0),
                emit_ready,
                start_entered: None,
                start_release: None,
                terminate_seen: None,
                terminated_gens: Mutex::new(Vec::new()),
                resets_received: Mutex::new(Vec::new()),
                shutdown_called: AtomicBool::new(false),
            })
        }
    }

    impl P2pTransport for EpochTestTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if let Some(ref entered) = self.start_entered {
                entered.release();
            }
            if let Some(ref release) = self.start_release {
                release.wait();
            }
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                && self.emit_ready
            {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"].as_str() == Some("open") {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "opened",
                                    "proto": 1,
                                    "req_id": msg["req_id"].as_u64().unwrap(),
                                    "stream_id": msg["stream_id"].as_u64().unwrap(),
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    FrameType::Data => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_frame(FrameType::Data, f.stream_id, &f.payload).unwrap(),
                        );
                    }
                    FrameType::Reset => {
                        self.resets_received.lock().unwrap().push(f.stream_id);
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, gen: u64) {
            self.terminated_gens.lock().unwrap().push(gen);
            if let Some(ref seen) = self.terminate_seen {
                seen.release();
            }
        }
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    // -------------------------------------------------------------------------
    // Part A: Retired T1 sink callbacks (`on_worklet_closed`, `on_ipc_bytes`,
    // `on_ipc_writable`) and retired stream Drop after `clear_transport()` +
    // `set_transport(T2)` MUST NOT touch or poison T2's fresh generation 1!
    // -------------------------------------------------------------------------
    let hub = P2pHub::new();
    let t1 = EpochTestTransport::simple(true);
    hub.set_transport(t1.clone());

    let s1_retired = hub
        .open_stream("gw-t1", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    assert_eq!(s1_retired.generation(), 1);
    let sink1 = t1.sink.lock().unwrap().as_ref().unwrap().clone();

    hub.clear_transport();
    assert!(t1.shutdown_called.load(Ordering::SeqCst));

    let t2 = EpochTestTransport::simple(true);
    hub.set_transport(t2.clone());

    let mut s2 = hub
        .open_stream("gw-t2", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    assert_eq!(s2.generation(), 1, "T2 restarts generation counter at 1");

    // Fire ALL retired T1 sink callbacks + drop retired T1 stream AFTER T2 gen 1 is active!
    sink1.on_worklet_closed(1, Some("delayed T1 exit".into()));
    sink1.on_ipc_bytes(
        1,
        encode_control(&json!({"op": "fatal", "proto": 1, "message": "delayed T1 fatal"})).unwrap(),
    );
    sink1.on_ipc_writable(1);
    drop(s1_retired);

    // T2's live stream `s2` MUST still echo bytes cleanly and T2 MUST see zero terminates/resets!
    s2.write_all(b"t2-ok").await.expect("s2 write must survive retired T1 callbacks");
    let mut buf = [0u8; 5];
    s2.read_exact(&mut buf).await.expect("s2 read must survive retired T1 callbacks");
    assert_eq!(&buf, b"t2-ok");
    assert!(t2.terminated_gens.lock().unwrap().is_empty());
    assert!(t2.resets_received.lock().unwrap().is_empty());

    // Opening another stream on T2 gen 1 MUST still succeed (gen 1 not poisoned in dead_generations).
    let s2_b = hub
        .open_stream("gw-t2-b", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("T2 gen 1 must not be fenced by retired T1 sink");
    assert_eq!(s2_b.generation(), 1);
    drop(s2_b);
    drop(s2);

    // -------------------------------------------------------------------------
    // Part B: In-flight `T1_slow.ensure_started()` finishing AFTER
    // `clear_transport()` + `set_transport(T2_fresh)` MUST terminate T1_slow
    // gen 1 WITHOUT inserting gen 1 into `dead_generations` for T2_fresh!
    // -------------------------------------------------------------------------
    let hub_b = P2pHub::new();
    let start_entered = SyncGate::new();
    let start_release = SyncGate::new();
    let _start_release_guard = start_release.guard();
    let terminate_seen = SyncGate::new();

    let t1_slow = Arc::new(EpochTestTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        emit_ready: false,
        start_entered: Some(start_entered.clone()),
        start_release: Some(start_release.clone()),
        terminate_seen: Some(terminate_seen.clone()),
        terminated_gens: Mutex::new(Vec::new()),
        resets_received: Mutex::new(Vec::new()),
        shutdown_called: AtomicBool::new(false),
    });
    hub_b.set_transport(t1_slow.clone());

    let hub_b_open = hub_b.clone();
    let slow_open = tokio::spawn(async move {
        hub_b_open
            .open_stream("gw-slow", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(5), false)
            .await
    });
    tokio::task::spawn_blocking(move || start_entered.wait())
        .await
        .unwrap();

    // Clear T1_slow while its `ensure_started()` is still blocked, and install T2_fresh!
    hub_b.clear_transport();
    let slow_res = tokio::time::timeout(Duration::from_millis(500), slow_open)
        .await
        .expect("slow open on T1_slow must fail immediately on clear_transport")
        .unwrap();
    assert!(matches!(slow_res, Err(ref e) if e.raw_code.as_deref() == Some("TRANSPORT_SHUTDOWN")));

    let t2_fresh = EpochTestTransport::simple(true);
    hub_b.set_transport(t2_fresh.clone());
    let s_fresh1 = hub_b
        .open_stream("gw-f1", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("T2_fresh gen 1 must open cleanly");
    assert_eq!(s_fresh1.generation(), 1);

    // Now unblock T1_slow's retired `ensure_started()`, returning `Ok(1)`.
    start_release.release();
    tokio::time::timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || terminate_seen.wait()),
    )
    .await
    .expect("retired T1_slow gen 1 must be terminated upon late ensure_started() return")
    .unwrap();

    assert_eq!(*t1_slow.terminated_gens.lock().unwrap(), vec![1]);
    assert!(t2_fresh.terminated_gens.lock().unwrap().is_empty());

    // T2_fresh gen 1 MUST still be healthy and NOT poisoned in `dead_generations`!
    let s_fresh2 = hub_b
        .open_stream("gw-f2", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("late T1_slow ensure_started(Ok(1)) MUST NOT poison T2_fresh gen 1");
    assert_eq!(s_fresh2.generation(), 1);
    drop(s_fresh2);
    drop(s_fresh1);

    // -------------------------------------------------------------------------
    // Part C: Direct `set_transport(T2)` WITHOUT prior `clear_transport()`
    // retires T1, wakes/fails T1's parked waiters, and installs T2 cleanly.
    // -------------------------------------------------------------------------
    let hub_c = P2pHub::new();
    let t1_direct = EpochTestTransport::simple(false); // never emits ready
    hub_c.set_transport(t1_direct.clone());

    let hub_c_open = hub_c.clone();
    let parked_open = tokio::spawn(async move {
        hub_c_open
            .open_stream("gw-parked", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(10), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!parked_open.is_finished());

    let t2_direct = EpochTestTransport::simple(true);
    hub_c.set_transport(t2_direct.clone());

    let parked_res = tokio::time::timeout(Duration::from_millis(500), parked_open)
        .await
        .expect("direct set_transport(T2) must wake/fail parked T1 waiter immediately")
        .unwrap();
    assert!(matches!(parked_res, Err(ref e) if e.raw_code.as_deref() == Some("TRANSPORT_SHUTDOWN")));
    assert!(t1_direct.shutdown_called.load(Ordering::SeqCst));

    let s_direct = hub_c
        .open_stream("gw-direct", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("T2 installed directly via set_transport must work cleanly");
    assert_eq!(s_direct.generation(), 1);
}

// =============================================================================
// Delta-3 Item 2 (End-to-End): Real Rust `P2pHub` + real `worklet-core.cjs` +
// real `streamx.Duplex`. Peer pushes 320 KiB + ends + destroys while 64 KiB RX
// tail sits queued; concurrent host writer exhausts 256 KiB `send_window` and
// parks. Once reader drains all 320 KiB + clean EOF, deferred RESET unblocks
// the parked writer immediately with `BrokenPipe` (no deadlock).
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_delta3_2_real_worklet_writer_exhausting_window_during_rx_drain_unblocks() {
    struct NodeProc {
        child: Child,
        stdin: Option<ChildStdin>,
        reader: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for NodeProc {
        fn drop(&mut self) {
            self.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(h) = self.reader.take() {
                let _ = h.join();
            }
        }
    }

    struct StreamxNodeTransport {
        worklet_core_path: PathBuf,
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        proc: Mutex<Option<NodeProc>>,
        gen: AtomicU64,
    }

    impl P2pTransport for StreamxNodeTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let mut guard = self.proc.lock().unwrap();
            if guard.is_some() {
                return Ok(self.gen.load(Ordering::SeqCst));
            }
            let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
            let script = r#"
import { EventEmitter } from 'node:events'
import { createRequire } from 'node:module'
import { pathToFileURL } from 'node:url'
const corePath = process.argv[1]
const require = createRequire(corePath)
const { Duplex: StreamxDuplex } = require('streamx')
const { createWorkletHost } = await import(pathToFileURL(corePath).href)

class StreamxPeerCloseDHT {
  static keyPair () { return { publicKey: Buffer.alloc(32, 1), secretKey: Buffer.alloc(64, 2) } }
  async ready () {}
  async destroy () {}
  connect () {
    let pendingWriteCb = null
    const s = new StreamxDuplex({
      write (data, cb) { pendingWriteCb = cb },
      predestroy () {
        if (pendingWriteCb) {
          const cb = pendingWriteCb
          pendingWriteCb = null
          cb()
        }
      }
    })
    s.remotePublicKey = Buffer.alloc(32, 0xaa)
    queueMicrotask(() => {
      s.emit('open')
      // Push 320 KiB (256 KiB delivered immediately, 64 KiB queued in outboundQueue),
      // end read half, then destroy without finish while RX tail is queued!
      s.push(Buffer.alloc(320 * 1024, 0x41))
      s.push(null)
      setTimeout(() => { s.destroy() }, 15)
    })
    return s
  }
}

const ipc = new EventEmitter()
ipc.write = (buf) => { process.stdout.write(buf); return true }
ipc.end = () => { try { process.stdout.end() } catch {} }
ipc.destroy = () => {}
process.stdin.on('data', (chunk) => ipc.emit('data', chunk))
process.stdin.on('end', () => ipc.emit('close'))
createWorkletHost({ ipc, DHT: StreamxPeerCloseDHT })
"#;
            let mut child = Command::new("node")
                .arg("--input-type=module")
                .arg("-e")
                .arg(script)
                .arg(&self.worklet_core_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|e| P2pTransportError::Failed {
                    message: format!("failed to spawn node streamx harness: {e}"),
                })?;
            let stdin = child.stdin.take().unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            let reader = std::thread::spawn(move || {
                let mut buf = [0u8; 16384];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            sink.on_worklet_closed(gen, Some("node stdout closed".into()));
                            break;
                        }
                        Ok(n) => sink.on_ipc_bytes(gen, buf[..n].to_vec()),
                    }
                }
            });
            *guard = Some(NodeProc {
                child,
                stdin: Some(stdin),
                reader: Some(reader),
            });
            Ok(gen)
        }
        fn send_ipc(&self, _gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let mut guard = self.proc.lock().unwrap();
            let Some(p) = guard.as_mut() else {
                return Err(P2pTransportError::Closed);
            };
            let Some(stdin) = p.stdin.as_mut() else {
                return Err(P2pTransportError::Closed);
            };
            stdin
                .write_all(&data)
                .and_then(|_| stdin.flush())
                .map_err(|_| P2pTransportError::Closed)
        }
        fn terminate(&self, _gen: u64) {
            self.proc.lock().unwrap().take();
        }
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {
            self.proc.lock().unwrap().take();
        }
    }

    let worklet_core_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../p2p-worklet/src/worklet-core.cjs")
        .canonicalize()
        .expect("worklet-core.cjs must exist");

    let transport = Arc::new(StreamxNodeTransport {
        worklet_core_path,
        sink: Mutex::new(None),
        proc: Mutex::new(None),
        gen: AtomicU64::new(0),
    });
    let hub = P2pHub::new();
    hub.set_transport(transport);

    let stream = hub
        .open_stream(
            "gw-drain-writer",
            &"11".repeat(32),
            &"22".repeat(32),
            None,
            Duration::from_secs(5),
            false,
        )
        .await
        .expect("open_stream against real streamx worklet must succeed");

    // Wait until peer has pushed 320 KiB + ended + called destroy() while 64 KiB stays in worklet queue.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (mut reader, mut writer) = tokio::io::split(stream);

    // Concurrent host writer exhausts the entire 256 KiB send_window and parks awaiting credit/RESET.
    let writer_task = tokio::spawn(async move {
        let payload = vec![0x42u8; 320 * 1024];
        writer.write_all(&payload).await
    });

    // Give the writer time to send 256 KiB of late host DATA and park on `send_window == 0`.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !writer_task.is_finished(),
        "writer should be parked after exhausting 256 KiB window while RX tail is still queued"
    );

    // Reader drains ALL 320 KiB of peer RX data and sees clean EOF!
    let mut received = Vec::with_capacity(320 * 1024);
    tokio::time::timeout(Duration::from_secs(2), reader.read_to_end(&mut received))
        .await
        .expect("reader must receive all 320 KiB + clean EOF")
        .expect("read_to_end must succeed cleanly without ConnectionReset");
    assert_eq!(received.len(), 320 * 1024, "all 320 KiB of peer RX data must be delivered");
    assert!(received.iter().all(|&b| b == 0x41));

    // Deferred RESET after EOF MUST immediately unblock the parked writer with BrokenPipe!
    let write_res = tokio::time::timeout(Duration::from_secs(1), writer_task)
        .await
        .expect("parked writer MUST NOT deadlock after RX drain + EOF (Delta-3 Item 2)")
        .unwrap();
    let err = write_res.expect_err("writer writing to closed stream must fail with BrokenPipe");
    assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);

    hub.clear_transport();
}

// =============================================================================
// Delta-3 Item 3: Concurrent `set_transport`/`set_transport` and
// `set_transport`/`clear_transport` are serialized by `install_lock` so a slow
// `attach_sink` can never overwrite a newer epoch or leak `shutdown()`.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_delta3_3_concurrent_set_and_clear_transport_are_serialized() {
    struct GatedInstallTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        attach_entered: Option<Arc<SyncGate>>,
        attach_release: Option<Arc<SyncGate>>,
        shutdown_called: AtomicBool,
    }

    impl GatedInstallTransport {
        fn new(attach_entered: Option<Arc<SyncGate>>, attach_release: Option<Arc<SyncGate>>) -> Arc<Self> {
            Arc::new(Self {
                sink: Mutex::new(None),
                decoder: Mutex::new(FrameDecoder::new()),
                gen: AtomicU64::new(0),
                attach_entered,
                attach_release,
                shutdown_called: AtomicBool::new(false),
            })
        }
    }

    impl P2pTransport for GatedInstallTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
            if let Some(ref entered) = self.attach_entered {
                entered.release();
            }
            if let Some(ref release) = self.attach_release {
                release.wait();
            }
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
                sink.on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
            }
            Ok(1)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                if f.kind == FrameType::Control {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    if msg["op"].as_str() == Some("open") {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({
                                "op": "opened",
                                "proto": 1,
                                "req_id": msg["req_id"].as_u64().unwrap(),
                                "stream_id": msg["stream_id"].as_u64().unwrap(),
                            }))
                            .unwrap(),
                        );
                    }
                }
            }
            Ok(())
        }
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    // Case A: Concurrent `set_transport(T1)` (paused inside `attach_sink`) vs `set_transport(T2)`.
    {
        let hub = P2pHub::new();
        let entered = SyncGate::new();
        let release = SyncGate::new();
        let _release_guard = release.guard();

        let t1 = GatedInstallTransport::new(Some(entered.clone()), Some(release.clone()));
        let t2 = GatedInstallTransport::new(None, None);

        let hub1 = hub.clone();
        let t1_c = t1.clone();
        let th1 = std::thread::spawn(move || hub1.set_transport(t1_c));
        tokio::task::spawn_blocking(move || entered.wait()).await.unwrap();

        let hub2 = hub.clone();
        let t2_c = t2.clone();
        let th2 = std::thread::spawn(move || hub2.set_transport(t2_c));

        // Give th2 time to hit `install_lock` (or overtake th1 on unserialized code).
        tokio::time::sleep(Duration::from_millis(30)).await;
        release.release();

        tokio::task::spawn_blocking(move || {
            th1.join().unwrap();
            th2.join().unwrap();
        })
        .await
        .unwrap();

        assert!(hub.has_transport());
        assert!(
            t1.shutdown_called.load(Ordering::SeqCst),
            "Case A: T1 must be shut down when superseded by T2"
        );
        assert!(
            !t2.shutdown_called.load(Ordering::SeqCst),
            "Case A: surviving T2 must remain live"
        );
        let s = hub
            .open_stream("gw-set-set", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
            .await
            .expect("Case A: open_stream must succeed on T2 (not stale-epoch TRANSPORT_SHUTDOWN)");
        assert_eq!(s.generation(), 1);
    }

    // Case B: Concurrent `set_transport(T1)` (paused inside `attach_sink`) vs `clear_transport()`.
    {
        let hub = P2pHub::new();
        let entered = SyncGate::new();
        let release = SyncGate::new();
        let _release_guard = release.guard();

        let t1 = GatedInstallTransport::new(Some(entered.clone()), Some(release.clone()));

        let hub1 = hub.clone();
        let t1_c = t1.clone();
        let th1 = std::thread::spawn(move || hub1.set_transport(t1_c));
        tokio::task::spawn_blocking(move || entered.wait()).await.unwrap();

        let hub2 = hub.clone();
        let th2 = std::thread::spawn(move || hub2.clear_transport());

        tokio::time::sleep(Duration::from_millis(30)).await;
        release.release();

        tokio::task::spawn_blocking(move || {
            th1.join().unwrap();
            th2.join().unwrap();
        })
        .await
        .unwrap();

        assert!(
            !hub.has_transport(),
            "Case B: hub must have NO transport installed after clear_transport()"
        );
        assert!(
            t1.shutdown_called.load(Ordering::SeqCst),
            "Case B: T1 must be shut down by serialized clear_transport()"
        );
        let err = hub
            .open_stream("gw-set-clear", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
            .await
            .err()
            .expect("open_stream must fail after clear_transport()");
        assert_eq!(err.raw_code.as_deref(), Some("NO_TRANSPORT"));
    }
}
