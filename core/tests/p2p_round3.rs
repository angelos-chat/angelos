//! Round-3 review regression & invariant proof tests for native P2P:
//! - I1 (Lifecycle): single serialized lifecycle lock, applied vs desired state, sequence check
//!   (Items 1 & Agy 8).
//! - I2 (Delivery semantics): accepted vs delivered, `poll_write` acceptance, `poll_flush` /
//!   `poll_shutdown` wait for in-flight delivery, redemption crash-boundary ambiguity (Item 2).
//! - I3 (Waiter ownership): `close_gateway_streams` & `suspend` cancel `wait_ready` and
//!   IPC-parked opens cleanly without emitting orphan `open` frames; unexpected `opened` emits
//!   `RESET`; `SUSPENDED` worklet code maps to `P2pDialErrorKind::Suspended` (Item 3).
//! - I4 (Generation death): `drain_outbound` non-Backpressure error, `fatal`, framing error, and
//!   protocol mismatch all mark generation dead AND call fenced `terminate(generation)` (Item 4).
//! - Item 5: removed gateway mid-redeem on EOF/timeout/`ok:true`, POSIX single-quote escaping,
//!   standalone `hermes-p2p [--instance NAME] unpair` hint, and `"busy"` retry copy.

mod support;

use std::collections::HashMap;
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
use tokio::io::AsyncWriteExt;

// MARK: - Helpers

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
    encode_invite_code(server_hex, &token_bytes, expires, Some("R3Box"), None)
        .unwrap()
        .1
}

/// Simple synchronous one-shot gate usable from both OS threads and `spawn_blocking`.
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
}

// =============================================================================
// I1 (Item 1a): Suspend during boot, then resume BEFORE ready arrives.
// Must never send premature IPC suspend before ready, and never leave worklet
// suspended once ready arrives and the app is Active.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1_item_1a_suspend_during_boot_then_resume_before_ready_never_leaves_worklet_suspended() {
    struct BootRaceTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        start_entered: Arc<SyncGate>,
        start_release: Arc<SyncGate>,
        ready_sent: AtomicBool,
        ipc_suspends_before_ready: AtomicUsize,
        worklet_ipc_suspended: AtomicBool,
        native_calls: Mutex<Vec<&'static str>>,
    }

    impl P2pTransport for BootRaceTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let cur = self.gen.load(Ordering::SeqCst);
            if cur > 0 {
                return Ok(cur);
            }
            self.start_entered.release();
            self.start_release.wait();
            self.gen.store(1, Ordering::SeqCst);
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
                    Some("suspend") => {
                        if !self.ready_sent.load(Ordering::SeqCst) {
                            self.ipc_suspends_before_ready
                                .fetch_add(1, Ordering::SeqCst);
                        }
                        self.worklet_ipc_suspended.store(true, Ordering::SeqCst);
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        );
                    }
                    Some("resume") => {
                        self.worklet_ipc_suspended.store(false, Ordering::SeqCst);
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({"op": "resumed", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        );
                    }
                    Some("open") => {
                        let req_id = msg["req_id"].as_u64().unwrap();
                        let sid = msg["stream_id"].as_u64().unwrap();
                        if self.worklet_ipc_suspended.load(Ordering::SeqCst) {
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
        fn suspend(&self) {
            self.native_calls.lock().unwrap().push("suspend");
        }
        fn resume(&self) {
            self.native_calls.lock().unwrap().push("resume");
        }
        fn shutdown(&self) {}
    }

    let start_entered = SyncGate::new();
    let start_release = SyncGate::new();
    let transport = Arc::new(BootRaceTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        start_entered: start_entered.clone(),
        start_release: start_release.clone(),
        ready_sent: AtomicBool::new(false),
        ipc_suspends_before_ready: AtomicUsize::new(0),
        worklet_ipc_suspended: AtomicBool::new(false),
        native_calls: Mutex::new(Vec::new()),
    });

    let hub = P2pHub::new();
    hub.set_transport(transport.clone());

    let hub_dial = hub.clone();
    let dial_task = tokio::spawn(async move {
        hub_dial
            .open_stream("gw-boot", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(3), false)
            .await
    });

    // Wait until ensure_started is blocked mid-boot.
    tokio::task::spawn_blocking(move || start_entered.wait())
        .await
        .unwrap();

    // Suspend while ensure_started is still booting, then release ensure_started.
    hub.suspend().await;
    start_release.release();

    let dial_res = dial_task.await.unwrap();
    assert!(
        matches!(dial_res, Err(ref e) if e.kind == P2pDialErrorKind::Suspended),
        "open during suspended boot must fail with Suspended, got {:?}",
        dial_res.err()
    );
    assert_eq!(
        transport.ipc_suspends_before_ready.load(Ordering::SeqCst),
        0,
        "must NEVER send premature IPC suspend before ready"
    );

    // Resume BEFORE ready arrives!
    hub.resume().await;

    // Now emit `ready` from the worklet.
    transport.ready_sent.store(true, Ordering::SeqCst);
    transport
        .sink
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .on_ipc_bytes(1, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());

    // Give any spawned reconcile task a moment to run.
    tokio::time::sleep(Duration::from_millis(25)).await;

    let calls = transport.native_calls.lock().unwrap().clone();
    assert_eq!(
        calls.last().copied(),
        Some("resume"),
        "native lifecycle must end Active (resume), got {calls:?}"
    );
    assert!(
        !transport.worklet_ipc_suspended.load(Ordering::SeqCst),
        "worklet IPC state must be Active, not suspended"
    );

    // Subsequent foreground open MUST succeed immediately!
    let stream = hub
        .open_stream("gw-boot", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("open after boot-suspend + pre-ready resume + ready must succeed");
    assert_eq!(stream.generation(), 1);
}

// =============================================================================
// I1 (Item 1b — run 50×): `ready` arriving concurrently with `resume()` must
// NEVER leave native transport in `suspend → resume → suspend` or worklet
// IPC-suspended while the hub reports Active.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1_item_1b_ready_arriving_concurrently_with_resume_never_ends_suspended() {
    struct ConcurrentLifecycleTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        start_entered: Arc<SyncGate>,
        start_release: Arc<SyncGate>,
        suspend_delay_ms: AtomicU64,
        worklet_ipc_suspended: AtomicBool,
        native_calls: Mutex<Vec<&'static str>>,
    }

    impl P2pTransport for ConcurrentLifecycleTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let cur = self.gen.load(Ordering::SeqCst);
            if cur > 0 {
                return Ok(cur);
            }
            self.start_entered.release();
            self.start_release.wait();
            self.gen.store(1, Ordering::SeqCst);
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
                    Some("suspend") => {
                        self.worklet_ipc_suspended.store(true, Ordering::SeqCst);
                        let delay = self.suspend_delay_ms.load(Ordering::SeqCst);
                        let sink2 = sink.clone();
                        let req_id = msg["req_id"].clone();
                        std::thread::spawn(move || {
                            if delay > 0 {
                                std::thread::sleep(Duration::from_millis(delay));
                            }
                            sink2.on_ipc_bytes(
                                gen,
                                encode_control(&json!({"op": "suspended", "proto": 1, "req_id": req_id})).unwrap(),
                            );
                        });
                    }
                    Some("resume") => {
                        self.worklet_ipc_suspended.store(false, Ordering::SeqCst);
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({"op": "resumed", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        );
                    }
                    Some("open") => {
                        let req_id = msg["req_id"].as_u64().unwrap();
                        let sid = msg["stream_id"].as_u64().unwrap();
                        if self.worklet_ipc_suspended.load(Ordering::SeqCst) {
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
        fn suspend(&self) {
            let delay = self.suspend_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            self.native_calls.lock().unwrap().push("suspend");
        }
        fn resume(&self) {
            self.native_calls.lock().unwrap().push("resume");
        }
        fn shutdown(&self) {}
    }

    // Exercise 3 distinct interleavings per invocation:
    // (a) ready fires concurrently with resume() via barrier
    // (b) ready fires 2ms before resume() (suspend replay mid-IPC ack when resume arrives)
    // (c) ensure_started returns gen 1 concurrently with ready + resume()
    for scenario in 0..3u8 {
        let start_entered = SyncGate::new();
        let start_release = SyncGate::new();
        let transport = Arc::new(ConcurrentLifecycleTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            start_entered: start_entered.clone(),
            start_release: start_release.clone(),
            suspend_delay_ms: AtomicU64::new(4),
            worklet_ipc_suspended: AtomicBool::new(false),
            native_calls: Mutex::new(Vec::new()),
        });

        let hub = P2pHub::new();
        hub.set_transport(transport.clone());

        let hub_dial = hub.clone();
        let dial_task = tokio::spawn(async move {
            hub_dial
                .open_stream("gw-race", &"33".repeat(32), &"44".repeat(32), None, Duration::from_secs(3), false)
                .await
        });

        tokio::task::spawn_blocking(move || start_entered.wait())
            .await
            .unwrap();

        // Suspend while gen 1 is booting.
        hub.suspend().await;
        let sink = transport.sink.lock().unwrap().as_ref().unwrap().clone();

        match scenario {
            0 => {
                // Gen 1 finishes booting under Suspended, THEN ready + resume race via barrier.
                start_release.release();
                let _ = dial_task.await;
                let barrier = Arc::new(Barrier::new(2));
                let b_ready = barrier.clone();
                let sink_ready = sink.clone();
                let ready_thread = std::thread::spawn(move || {
                    b_ready.wait();
                    sink_ready.on_ipc_bytes(
                        1,
                        encode_control(&json!({"op": "ready", "proto": 1})).unwrap(),
                    );
                });
                let hub_res = hub.clone();
                let b_res = barrier.clone();
                let res_task = tokio::spawn(async move {
                    tokio::task::spawn_blocking(move || b_res.wait()).await.unwrap();
                    hub_res.resume().await;
                });
                ready_thread.join().unwrap();
                res_task.await.unwrap();
            }
            1 => {
                // Gen 1 finishes booting, ready arrives first (triggers suspend replay),
                // and resume() lands mid-replay!
                start_release.release();
                let _ = dial_task.await;
                sink.on_ipc_bytes(
                    1,
                    encode_control(&json!({"op": "ready", "proto": 1})).unwrap(),
                );
                tokio::time::sleep(Duration::from_millis(2)).await;
                hub.resume().await;
            }
            _ => {
                // ensure_started finishes concurrently with ready AND resume()!
                let sink_ready = sink.clone();
                start_release.release();
                let ready_thread = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(1));
                    sink_ready.on_ipc_bytes(
                        1,
                        encode_control(&json!({"op": "ready", "proto": 1})).unwrap(),
                    );
                });
                let hub_res = hub.clone();
                let res_task = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                    hub_res.resume().await;
                });
                ready_thread.join().unwrap();
                res_task.await.unwrap();
                let _ = dial_task.await;
            }
        }

        // Wait briefly for any background reconcile task to finish.
        tokio::time::sleep(Duration::from_millis(20)).await;
        hub.wait_until_resumed().await;

        let calls = transport.native_calls.lock().unwrap().clone();
        assert_eq!(
            calls.last().copied(),
            Some("resume"),
            "scenario {scenario}: native call sequence MUST end with resume (never suspend→resume→suspend), got {calls:?}"
        );
        assert!(
            !transport.worklet_ipc_suspended.load(Ordering::SeqCst),
            "scenario {scenario}: worklet IPC state MUST be Active after resume"
        );
        assert!(!hub.is_suspended(), "scenario {scenario}: hub must report Active");

        // Verify a fresh stream actually opens cleanly in the foreground.
        let stream = hub
            .open_stream("gw-race", &"33".repeat(32), &"44".repeat(32), None, Duration::from_secs(2), false)
            .await
            .unwrap_or_else(|e| panic!("scenario {scenario}: open_stream after resume failed: {e:?}"));
        assert_eq!(stream.generation(), 1);
    }
}

// =============================================================================
// I1 (Item 1c / Agy 8): `wait_until_resumed()` MUST wait until applied == Active
// (i.e., AFTER native `transport.resume()` AND IPC `"resumed"` have completed).
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1_item_1c_wait_until_resumed_waits_for_applied_active_after_native_resume() {
    struct GatedResumeTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        gate_native_resume: AtomicBool,
        native_resume_entered: Arc<SyncGate>,
        native_resume_release: Arc<SyncGate>,
        native_resume_finished: AtomicBool,
        gate_ipc_resumed: AtomicBool,
        ipc_resume_received: Arc<SyncGate>,
        ipc_resumed_release: Arc<SyncGate>,
        ipc_resumed_sent: AtomicBool,
    }

    impl P2pTransport for GatedResumeTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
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
                        let req_id = msg["req_id"].clone();
                        if self.gate_ipc_resumed.load(Ordering::SeqCst) {
                            self.ipc_resume_received.release();
                            let release = self.ipc_resumed_release.clone();
                            let sink2 = sink.clone();
                            std::thread::spawn(move || {
                                release.wait();
                                sink2.on_ipc_bytes(
                                    gen,
                                    encode_control(&json!({"op": "resumed", "proto": 1, "req_id": req_id})).unwrap(),
                                );
                            });
                        } else {
                            self.ipc_resumed_sent.store(true, Ordering::SeqCst);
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
        fn terminate(&self, _gen: u64) {}
        fn suspend(&self) {}
        fn resume(&self) {
            if self.gate_native_resume.load(Ordering::SeqCst) {
                self.native_resume_entered.release();
                self.native_resume_release.wait();
                self.native_resume_finished.store(true, Ordering::SeqCst);
            }
        }
        fn shutdown(&self) {}
    }

    let native_entered = SyncGate::new();
    let native_release = SyncGate::new();
    let ipc_received = SyncGate::new();
    let ipc_release = SyncGate::new();
    let transport = Arc::new(GatedResumeTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        gate_native_resume: AtomicBool::new(false),
        native_resume_entered: native_entered.clone(),
        native_resume_release: native_release.clone(),
        native_resume_finished: AtomicBool::new(false),
        gate_ipc_resumed: AtomicBool::new(false),
        ipc_resume_received: ipc_received.clone(),
        ipc_resumed_release: ipc_release.clone(),
        ipc_resumed_sent: AtomicBool::new(false),
    });

    let hub = P2pHub::new();
    hub.set_transport(transport.clone());

    // Start gen 1 and suspend it cleanly.
    let _s = hub
        .open_stream("gw-wait", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    drop(_s);
    hub.suspend().await;

    // Part A: Gate native `transport.resume()`.
    transport.gate_native_resume.store(true, Ordering::SeqCst);
    let hub_wait = hub.clone();
    let waiter = tokio::spawn(async move {
        hub_wait.wait_until_resumed().await;
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(!waiter.is_finished(), "waiter must stay parked while suspended");

    let hub_res = hub.clone();
    let resumer = tokio::spawn(async move {
        hub_res.resume().await;
    });

    // Wait until resume() is actively inside native `t.resume()` (desired is ALREADY Active!).
    tokio::task::spawn_blocking(move || native_entered.wait())
        .await
        .unwrap();
    assert!(!hub.is_suspended(), "desired lifecycle is already Active");
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(
        !waiter.is_finished(),
        "wait_until_resumed() MUST NOT return before native transport.resume() completes (I1)"
    );

    // Release native `t.resume()` -> waiter MUST now complete!
    native_release.release();
    tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("wait_until_resumed must finish promptly once native resume completes")
        .unwrap();
    assert!(
        transport.native_resume_finished.load(Ordering::SeqCst),
        "native resume must have finished before wait_until_resumed returned"
    );
    resumer.await.unwrap();

    // Part B: Gate IPC `"resumed"` ack too — wait_until_resumed() waits for IPC resume ack.
    transport.gate_native_resume.store(false, Ordering::SeqCst);
    transport.gate_ipc_resumed.store(true, Ordering::SeqCst);
    hub.suspend().await;

    let hub_wait2 = hub.clone();
    let waiter2 = tokio::spawn(async move {
        hub_wait2.wait_until_resumed().await;
    });
    let hub_res2 = hub.clone();
    let resumer2 = tokio::spawn(async move {
        hub_res2.resume().await;
    });

    tokio::task::spawn_blocking(move || ipc_received.wait())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(
        !waiter2.is_finished(),
        "wait_until_resumed() MUST wait until IPC resumed ack completes (I1)"
    );
    ipc_release.release();
    tokio::time::timeout(Duration::from_secs(2), waiter2)
        .await
        .expect("wait_until_resumed must complete after IPC resumed")
        .unwrap();
    resumer2.await.unwrap();
}

// =============================================================================
// I2 (Item 2a): Redemption crash-boundary test — once request bytes are accepted
// into the queue and generation dies during drain (even if the transport sent
// the DATA frame and then hit Closed on a subsequent frame or on DATA itself),
// `redeem_p2p_invite` MUST return `Pending` and keep BOTH gateway and seed!
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i2_item_2a_redeem_crash_after_accepted_bytes_returns_pending_and_keeps_identity() {
    struct DrainCrashRedeemTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        data_frames_seen: AtomicUsize,
        fail_on_data_frame: bool,
    }

    impl P2pTransport for DrainCrashRedeemTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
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
                        self.data_frames_seen.fetch_add(1, Ordering::SeqCst);
                        if self.fail_on_data_frame {
                            // Generation dies inside `drain_outbound` on the DATA frame itself
                            // AFTER `poll_write` accepted it into OutboundQueue!
                            return Err(P2pTransportError::Closed);
                        }
                    }
                    FrameType::Eof => {
                        // DATA was delivered, then EOF/drain hits Closed.
                        return Err(P2pTransportError::Closed);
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

    for (label, fail_on_data_frame) in [("crash_on_data_drain", true), ("crash_after_data_on_eof", false)] {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
                .unwrap();
        let client = HermesClient::new(manager.clone());
        let transport = Arc::new(DrainCrashRedeemTransport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            data_frames_seen: AtomicUsize::new(0),
            fail_on_data_frame,
        });
        client.set_p2p_transport(transport.clone());

        let code = future_invite_code(&"aa".repeat(32), if fail_on_data_frame { 0x11 } else { 0x22 });
        let outcome = client
            .redeem_p2p_invite(
                code,
                Some("CrashBox".into()),
                "Angelo".into(),
                false,
                3_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap_or_else(|e| panic!("{label}: crash after accepted bytes MUST return Pending, not Err({e:?})"));

        let gw = match outcome {
            P2pRedeemOutcome::Pending { gateway, .. } => gateway,
            other => panic!("{label}: expected Pending, got {other:?}"),
        };
        assert!(gw.p2p_pending, "{label}: gateway must remain pending");
        assert!(
            transport.data_frames_seen.load(Ordering::SeqCst) >= 1,
            "{label}: DATA frame must have been attempted"
        );
        let key_id = gw.p2p_device_key_id.as_deref().expect("device key id");
        assert!(
            store.contains(&p2p_device_key_secret_name(key_id)),
            "{label}: device seed MUST be preserved on crash after accepted bytes!"
        );
        assert!(
            manager.get_gateway(gw.id.clone()).is_some(),
            "{label}: pending gateway MUST be preserved in registry!"
        );
    }
}

// =============================================================================
// I2 (Item 2b): `poll_flush` and `poll_shutdown` MUST NOT resolve while a
// stream's frame is still in flight inside `send_ipc` (`in_flight_stream`),
// nor if that in-flight frame hits `Backpressure` and gets pushed back.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i2_item_2b_poll_flush_and_poll_shutdown_wait_for_in_flight_delivery() {
    struct InFlightTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        /// 0 = normal Ok, 1 = Backpressure, 2 = block on gate then return Backpressure,
        /// 3 = block on gate then return Ok.
        mode: Mutex<u8>,
        gate_entered: Mutex<Option<Arc<SyncGate>>>,
        gate_release: Mutex<Option<Arc<SyncGate>>>,
        delivered_data: AtomicUsize,
        delivered_eof: AtomicUsize,
    }

    impl InFlightTransport {
        fn set_blocking_mode(&self, mode: u8) -> (Arc<SyncGate>, Arc<SyncGate>) {
            let entered = SyncGate::new();
            let release = SyncGate::new();
            *self.gate_entered.lock().unwrap() = Some(entered.clone());
            *self.gate_release.lock().unwrap() = Some(release.clone());
            *self.mode.lock().unwrap() = mode;
            (entered, release)
        }
    }

    impl P2pTransport for InFlightTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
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
            // Inspect frame kind WITHOUT advancing shared decoder if we return Backpressure.
            let mut tmp = FrameDecoder::new();
            let frames = tmp.push(&data).unwrap();
            let is_stream_frame = frames
                .iter()
                .any(|f| matches!(f.kind, FrameType::Data | FrameType::Eof));
            if is_stream_frame {
                let mode = *self.mode.lock().unwrap();
                match mode {
                    1 => return Err(P2pTransportError::Backpressure),
                    2 | 3 => {
                        let entered = self.gate_entered.lock().unwrap().clone().unwrap();
                        let release = self.gate_release.lock().unwrap().clone().unwrap();
                        entered.release();
                        release.wait();
                        if mode == 2 {
                            return Err(P2pTransportError::Backpressure);
                        }
                    }
                    _ => {}
                }
            }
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
                        self.delivered_data.fetch_add(1, Ordering::SeqCst);
                    }
                    FrameType::Eof => {
                        self.delivered_eof.fetch_add(1, Ordering::SeqCst);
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

    let transport = Arc::new(InFlightTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        gen: AtomicU64::new(0),
        mode: Mutex::new(0),
        gate_entered: Mutex::new(None),
        gate_release: Mutex::new(None),
        delivered_data: AtomicUsize::new(0),
        delivered_eof: AtomicUsize::new(0),
    });

    let hub = P2pHub::new();
    hub.set_transport(transport.clone());
    let mut stream = hub
        .open_stream("gw-flush", &"55".repeat(32), &"66".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();

    // 1. Put transport in Backpressure mode and write DATA: `write_all` accepts frame and returns Ok.
    *transport.mode.lock().unwrap() = 1;
    stream.write_all(b"payload-in-flight").await.unwrap();
    assert_eq!(transport.delivered_data.load(Ordering::SeqCst), 0);

    // 2. Start draining on a background OS thread that blocks INSIDE `send_ipc` (queue `frames` is
    //    now EMPTY while `in_flight_stream == Some(sid)`), then returns Backpressure!
    let (entered_bp, release_bp) = transport.set_blocking_mode(2);
    let sink = transport.sink.lock().unwrap().as_ref().unwrap().clone();
    let sink_drain1 = sink.clone();
    let drain_t1 = std::thread::spawn(move || sink_drain1.on_ipc_writable(1));
    tokio::task::spawn_blocking(move || entered_bp.wait()).await.unwrap();

    // Start `stream.flush()` while DATA is popped from `frames` and currently in flight!
    let mut stream = Some(stream);
    let mut s = stream.take().unwrap();
    let flush_task = tokio::spawn(async move {
        s.flush().await.unwrap();
        s
    });
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(
        !flush_task.is_finished(),
        "poll_flush MUST remain Pending while stream's DATA frame is in flight inside send_ipc (I2)"
    );

    // Release send_ipc with Backpressure -> frame pushed back to front, flush MUST STILL be Pending!
    release_bp.release();
    drain_t1.join().unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        !flush_task.is_finished(),
        "poll_flush MUST remain Pending after in-flight frame hits Backpressure (I2)"
    );

    // Now block inside `send_ipc` with eventual Ok(()): flush stays Pending until Ok(()) returns!
    let (entered_ok, release_ok) = transport.set_blocking_mode(3);
    let sink_drain2 = sink.clone();
    let drain_t2 = std::thread::spawn(move || sink_drain2.on_ipc_writable(1));
    tokio::task::spawn_blocking(move || entered_ok.wait()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !flush_task.is_finished(),
        "poll_flush MUST remain Pending until in-flight send_ipc returns Ok(()) (I2)"
    );

    release_ok.release();
    drain_t2.join().unwrap();
    let mut s = tokio::time::timeout(Duration::from_secs(2), flush_task)
        .await
        .expect("poll_flush must resolve promptly once DATA is delivered")
        .unwrap();
    assert_eq!(transport.delivered_data.load(Ordering::SeqCst), 1);

    // 3. Same check for `poll_shutdown()` while EOF is in flight inside `send_ipc`!
    *transport.mode.lock().unwrap() = 1;
    let shutdown_task = tokio::spawn(async move {
        s.shutdown().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        !shutdown_task.is_finished(),
        "poll_shutdown MUST remain Pending while EOF is backpressured"
    );

    let (entered_eof, release_eof) = transport.set_blocking_mode(3);
    let sink_drain3 = sink.clone();
    let drain_t3 = std::thread::spawn(move || sink_drain3.on_ipc_writable(1));
    tokio::task::spawn_blocking(move || entered_eof.wait()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !shutdown_task.is_finished(),
        "poll_shutdown MUST remain Pending while EOF is in flight inside send_ipc (I2)"
    );

    release_eof.release();
    drain_t3.join().unwrap();
    tokio::time::timeout(Duration::from_secs(2), shutdown_task)
        .await
        .expect("poll_shutdown must resolve promptly once EOF is delivered")
        .unwrap();
    assert_eq!(transport.delivered_eof.load(Ordering::SeqCst), 1);
}

// =============================================================================
// I3 (Item 3a): `close_gateway_streams` cancels opens parked in `wait_ready`
// and `enqueue_open_frame_async` immediately (never emitting an orphan `open`
// frame after unblocking backpressure), and unexpected `opened` emits `RESET`.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i3_item_3a_close_gateway_cancels_ipc_parked_open_and_resets_unexpected_opened() {
    struct ParkCloseTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        emit_ready: bool,
        gen: AtomicU64,
        backpressure_stream: AtomicBool,
        opened_gateways: Mutex<Vec<String>>,
        resets_sent: Mutex<Vec<u32>>,
    }

    impl P2pTransport for ParkCloseTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                && self.emit_ready
            {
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
            let mut tmp = FrameDecoder::new();
            let peek = tmp.push(&data).unwrap();
            if self.backpressure_stream.load(Ordering::SeqCst)
                && peek.iter().any(|f| f.kind == FrameType::Data)
            {
                return Err(P2pTransportError::Backpressure);
            }
            let frames = self.decoder.lock().unwrap().push(&data).unwrap();
            let sink = self.sink.lock().unwrap().as_ref().unwrap().clone();
            for f in frames {
                match f.kind {
                    FrameType::Control => {
                        let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                        if msg["op"].as_str() == Some("open") {
                            if let Some(gw) = msg["gateway_id"].as_str() {
                                self.opened_gateways.lock().unwrap().push(gw.to_owned());
                            }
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
                    FrameType::Reset => {
                        self.resets_sent.lock().unwrap().push(f.stream_id);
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

    // Part 1: Cancel an open parked in `enqueue_open_frame_async` under backpressure.
    let t1 = Arc::new(ParkCloseTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: true,
        gen: AtomicU64::new(0),
        backpressure_stream: AtomicBool::new(false),
        opened_gateways: Mutex::new(Vec::new()),
        resets_sent: Mutex::new(Vec::new()),
    });
    let hub1 = P2pHub::new();
    hub1.set_transport(t1.clone());

    let mut sa = hub1
        .open_stream("gw-a", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();

    // Put generation 1 into backpressured state so subsequent opens park in `open_waiters`.
    t1.backpressure_stream.store(true, Ordering::SeqCst);
    sa.write_all(b"trigger-bp").await.unwrap();

    let hub1_open = hub1.clone();
    let started_b = Instant::now();
    let open_b = tokio::spawn(async move {
        hub1_open
            .open_stream("gw-b", &"33".repeat(32), &"44".repeat(32), None, Duration::from_secs(5), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!open_b.is_finished(), "open_b must be parked waiting for outbound capacity");

    // Closing gw-b MUST immediately fail open_b (NOT wait for 5s timeout)!
    hub1.close_gateway_streams("gw-b");
    let res_b = tokio::time::timeout(Duration::from_millis(500), open_b)
        .await
        .expect("close_gateway_streams must wake IPC-parked open immediately (I3)")
        .unwrap();
    assert!(started_b.elapsed() < Duration::from_secs(1));
    assert!(
        matches!(res_b, Err(ref e) if e.raw_code.as_deref() == Some("DISCONNECTED")),
        "expected DISCONNECTED, got {:?}",
        res_b.err()
    );

    // Clear backpressure and drain: ZERO `"open"` frame for `"gw-b"` may ever be emitted!
    t1.backpressure_stream.store(false, Ordering::SeqCst);
    let sink1 = t1.sink.lock().unwrap().as_ref().unwrap().clone();
    sink1.on_ipc_writable(1);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let opened = t1.opened_gateways.lock().unwrap().clone();
    assert!(
        !opened.iter().any(|g| g == "gw-b"),
        "closed gateway MUST NOT emit an orphan open frame after backpressure clears! opened={opened:?}"
    );

    // Part 2: Inject an unexpected `opened` reply for unknown req_id -> hub MUST send RESET!
    sink1.on_ipc_bytes(
        1,
        encode_control(&json!({
            "op": "opened",
            "proto": 1,
            "req_id": 99999,
            "stream_id": 77,
        }))
        .unwrap(),
    );
    let resets = t1.resets_sent.lock().unwrap().clone();
    assert!(
        resets.contains(&77),
        "unexpected opened reply for unknown req_id MUST trigger RESET(77), got resets={resets:?}"
    );

    // Part 3: Cancel an open parked in `wait_ready` via `close_gateway_streams`.
    let t2 = Arc::new(ParkCloseTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: false,
        gen: AtomicU64::new(0),
        backpressure_stream: AtomicBool::new(false),
        opened_gateways: Mutex::new(Vec::new()),
        resets_sent: Mutex::new(Vec::new()),
    });
    let hub2 = P2pHub::new();
    hub2.set_transport(t2.clone());
    let hub2_open = hub2.clone();
    let open_ready = tokio::spawn(async move {
        hub2_open
            .open_stream("gw-c", &"55".repeat(32), &"66".repeat(32), None, Duration::from_secs(5), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!open_ready.is_finished(), "open_ready must be parked in wait_ready");

    hub2.close_gateway_streams("gw-c");
    let res_c = tokio::time::timeout(Duration::from_millis(500), open_ready)
        .await
        .expect("close_gateway_streams must wake wait_ready immediately (I3)")
        .unwrap();
    assert!(
        matches!(res_c, Err(ref e) if e.raw_code.as_deref() == Some("DISCONNECTED")),
        "expected DISCONNECTED, got {:?}",
        res_c.err()
    );
}

// =============================================================================
// I3 (Item 3b): `suspend()` cancels opens parked in `wait_ready` and
// `enqueue_open_frame_async` immediately with `Suspended` (no orphan `open`),
// and worklet `open_error` with code `"SUSPENDED"` maps to `Suspended`.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i3_item_3b_suspend_cancels_wait_ready_and_ipc_parked_open_and_maps_suspended_code() {
    struct SuspendCancelTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        emit_ready: bool,
        reply_suspended_code: bool,
        gen: AtomicU64,
        backpressure_data: AtomicBool,
        opened_gateways: Mutex<Vec<String>>,
    }

    impl P2pTransport for SuspendCancelTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                && self.emit_ready
            {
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
                if f.kind != FrameType::Control {
                    continue;
                }
                let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                match msg["op"].as_str() {
                    Some("open") => {
                        if let Some(gw) = msg["gateway_id"].as_str() {
                            self.opened_gateways.lock().unwrap().push(gw.to_owned());
                        }
                        if self.reply_suspended_code {
                            sink.on_ipc_bytes(
                                gen,
                                encode_control(&json!({
                                    "op": "open_error",
                                    "proto": 1,
                                    "req_id": msg["req_id"].as_u64().unwrap(),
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
                                    "req_id": msg["req_id"].as_u64().unwrap(),
                                    "stream_id": msg["stream_id"].as_u64().unwrap(),
                                }))
                                .unwrap(),
                            );
                        }
                    }
                    Some("suspend") => {
                        sink.on_ipc_bytes(
                            gen,
                            encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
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

    // Part 1: Open parked in `wait_ready` fails fast with `Suspended` on `hub.suspend()`.
    let t1 = Arc::new(SuspendCancelTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: false,
        reply_suspended_code: false,
        gen: AtomicU64::new(0),
        backpressure_data: AtomicBool::new(false),
        opened_gateways: Mutex::new(Vec::new()),
    });
    let hub1 = P2pHub::new();
    hub1.set_transport(t1.clone());
    let hub1_open = hub1.clone();
    let open1 = tokio::spawn(async move {
        hub1_open
            .open_stream("gw-1", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(5), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!open1.is_finished(), "open1 must be parked in wait_ready");

    hub1.suspend().await;
    let res1 = tokio::time::timeout(Duration::from_millis(500), open1)
        .await
        .expect("suspend() must fail wait_ready immediately (I3)")
        .unwrap();
    assert!(
        matches!(res1, Err(ref e) if e.kind == P2pDialErrorKind::Suspended),
        "expected Suspended, got {:?}",
        res1.err()
    );

    // Part 2: Open parked in `enqueue_open_frame_async` fails fast with `Suspended` on `hub.suspend()`,
    // and unblocking backpressure emits ZERO `"open"` frame for it.
    let t2 = Arc::new(SuspendCancelTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: true,
        reply_suspended_code: false,
        gen: AtomicU64::new(0),
        backpressure_data: AtomicBool::new(false),
        opened_gateways: Mutex::new(Vec::new()),
    });
    let hub2 = P2pHub::new();
    hub2.set_transport(t2.clone());
    let mut sa = hub2
        .open_stream("gw-a", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    t2.backpressure_data.store(true, Ordering::SeqCst);
    sa.write_all(b"bp").await.unwrap();

    let hub2_open = hub2.clone();
    let open2 = tokio::spawn(async move {
        hub2_open
            .open_stream("gw-b", &"33".repeat(32), &"44".repeat(32), None, Duration::from_secs(5), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!open2.is_finished(), "open2 must be parked in open_waiters");

    hub2.suspend().await;
    let res2 = tokio::time::timeout(Duration::from_millis(500), open2)
        .await
        .expect("suspend() must fail IPC-parked open immediately (I3)")
        .unwrap();
    assert!(
        matches!(res2, Err(ref e) if e.kind == P2pDialErrorKind::Suspended),
        "expected Suspended, got {:?}",
        res2.err()
    );

    t2.backpressure_data.store(false, Ordering::SeqCst);
    let sink2 = t2.sink.lock().unwrap().as_ref().unwrap().clone();
    sink2.on_ipc_writable(1);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let opened = t2.opened_gateways.lock().unwrap().clone();
    assert!(
        !opened.iter().any(|g| g == "gw-b"),
        "suspended open must never emit an orphan open frame, got {opened:?}"
    );

    // Part 3: Worklet `open_error` with code `"SUSPENDED"` maps to `P2pDialErrorKind::Suspended`.
    let t3 = Arc::new(SuspendCancelTransport {
        sink: Mutex::new(None),
        decoder: Mutex::new(FrameDecoder::new()),
        emit_ready: true,
        reply_suspended_code: true,
        gen: AtomicU64::new(0),
        backpressure_data: AtomicBool::new(false),
        opened_gateways: Mutex::new(Vec::new()),
    });
    let hub3 = P2pHub::new();
    hub3.set_transport(t3.clone());
    let res3 = hub3
        .open_stream("gw-3", &"77".repeat(32), &"88".repeat(32), None, Duration::from_secs(2), false)
        .await;
    assert!(
        matches!(res3, Err(ref e) if e.kind == P2pDialErrorKind::Suspended),
        "worklet code SUSPENDED must map to P2pDialErrorKind::Suspended, got {:?}",
        res3.err()
    );
}

// =============================================================================
// I4 (Item 4): Any non-Backpressure `send_ipc` error in `drain_outbound` (and
// `fatal`, framing error, proto mismatch) marks generation dead AND calls
// fenced `terminate(generation)` so the next open starts a fresh generation.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i4_item_4_drain_outbound_non_backpressure_error_terminates_generation_and_recovers() {
    struct DeathPathsTransport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoders: Mutex<HashMap<u64, FrameDecoder>>,
        current_gen: AtomicU64,
        next_gen: AtomicU64,
        fail_next_data_closed: AtomicBool,
        ready_proto_override: AtomicU64,
        terminated: Mutex<Vec<u64>>,
    }

    impl P2pTransport for DeathPathsTransport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            let cur = self.current_gen.load(Ordering::SeqCst);
            if cur > 0 {
                return Ok(cur);
            }
            let g = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
            self.current_gen.store(g, Ordering::SeqCst);
            let proto = self.ready_proto_override.swap(1, Ordering::SeqCst);
            self.sink
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .on_ipc_bytes(g, encode_control(&json!({"op": "ready", "proto": proto})).unwrap());
            Ok(g)
        }
        fn send_ipc(&self, gen: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
            let mut decs = self.decoders.lock().unwrap();
            let frames = decs.entry(gen).or_default().push(&data).unwrap();
            drop(decs);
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
                        if self.fail_next_data_closed.swap(false, Ordering::SeqCst) {
                            return Err(P2pTransportError::Closed);
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn terminate(&self, gen: u64) {
            self.terminated.lock().unwrap().push(gen);
            let _ = self
                .current_gen
                .compare_exchange(gen, 0, Ordering::SeqCst, Ordering::SeqCst);
        }
        fn suspend(&self) {}
        fn resume(&self) {}
        fn shutdown(&self) {}
    }

    let transport = Arc::new(DeathPathsTransport {
        sink: Mutex::new(None),
        decoders: Mutex::new(HashMap::new()),
        current_gen: AtomicU64::new(0),
        next_gen: AtomicU64::new(0),
        fail_next_data_closed: AtomicBool::new(false),
        ready_proto_override: AtomicU64::new(1),
        terminated: Mutex::new(Vec::new()),
    });
    let hub = P2pHub::new();
    hub.set_transport(transport.clone());

    // 1. `drain_outbound` non-Backpressure error (`Closed`) MUST call `terminate(1)` and allow gen 2!
    let mut s1 = hub
        .open_stream("gw-i4", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    assert_eq!(s1.generation(), 1);

    transport.fail_next_data_closed.store(true, Ordering::SeqCst);
    s1.write_all(b"boom").await.unwrap();
    assert!(
        s1.flush().await.is_err(),
        "flush after drain_outbound Closed must surface generation death"
    );
    assert!(
        transport.terminated.lock().unwrap().contains(&1),
        "drain_outbound non-Backpressure error MUST call fenced terminate(1) (I4)"
    );

    // Next open starts a fresh generation (gen 2) cleanly!
    let s2 = hub
        .open_stream("gw-i4", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .expect("next open after terminate(1) must start fresh generation 2");
    assert_eq!(s2.generation(), 2);

    // 2. `fatal` frame terminates gen 2.
    let sink = transport.sink.lock().unwrap().as_ref().unwrap().clone();
    sink.on_ipc_bytes(
        2,
        encode_control(&json!({"op": "fatal", "proto": 1, "message": "boom"})).unwrap(),
    );
    assert!(transport.terminated.lock().unwrap().contains(&2));

    // 3. Framing error terminates gen 3.
    let s3 = hub
        .open_stream("gw-i4", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    assert_eq!(s3.generation(), 3);
    // Feed bogus frame type 0xFF with length 0 -> framing decode error!
    transport
        .sink
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .on_ipc_bytes(3, vec![0xFF, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(transport.terminated.lock().unwrap().contains(&3));

    // 4. Protocol version mismatch in `ready` terminates gen 4.
    transport.ready_proto_override.store(99, Ordering::SeqCst);
    let res4 = hub
        .open_stream("gw-i4", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await;
    assert!(matches!(res4, Err(ref e) if e.kind == P2pDialErrorKind::Fatal));
    assert!(transport.terminated.lock().unwrap().contains(&4));

    // And gen 5 recovers cleanly!
    let s5 = hub
        .open_stream("gw-i4", &"11".repeat(32), &"22".repeat(32), None, Duration::from_secs(2), false)
        .await
        .unwrap();
    assert_eq!(s5.generation(), 5);
}

// =============================================================================
// Item 5 & 11: Gateway removed mid-redeem (EOF, timeout, `ok:true` with
// single-quoted label), `hermes-p2p [--instance NAME] unpair` hint, and `"busy"` copy.
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_5_removed_gateway_mid_redeem_timeout_eof_quoting_and_busy_copy() {
    #[derive(Clone, Copy)]
    enum ReplyMode {
        RemoveAndEof,
        RemoveAndTimeout,
        RemoveAndOkQuoted,
        EofFirstThenBusy,
    }

    struct Item5Transport {
        sink: Mutex<Option<Arc<P2pInboundSink>>>,
        decoder: Mutex<FrameDecoder>,
        gen: AtomicU64,
        manager: Arc<MultiGatewayManager>,
        mode: Mutex<ReplyMode>,
        attempts: AtomicUsize,
    }

    impl P2pTransport for Item5Transport {
        fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
            *self.sink.lock().unwrap() = Some(sink);
        }
        fn ensure_started(&self) -> Result<u64, P2pTransportError> {
            if self.gen.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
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
                        let mode = *self.mode.lock().unwrap();
                        match mode {
                            ReplyMode::RemoveAndEof => {
                                for gw in self.manager.list_gateways() {
                                    let _ = self.manager.remove_gateway(gw.id);
                                }
                                sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
                            }
                            ReplyMode::RemoveAndTimeout => {
                                for gw in self.manager.list_gateways() {
                                    let _ = self.manager.remove_gateway(gw.id);
                                }
                                // Send no reply -> triggers timeout!
                            }
                            ReplyMode::RemoveAndOkQuoted => {
                                for gw in self.manager.list_gateways() {
                                    let _ = self.manager.remove_gateway(gw.id);
                                }
                                let reply = b"{\"ok\":true,\"label\":\"Alice's Mac\"}\n";
                                sink.on_ipc_bytes(
                                    gen,
                                    encode_frame(FrameType::Data, f.stream_id, reply).unwrap(),
                                );
                                sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
                            }
                            ReplyMode::EofFirstThenBusy => {
                                let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
                                if attempt == 0 {
                                    sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
                                } else {
                                    let reply = b"{\"ok\":false,\"error\":\"busy\"}\n";
                                    sink.on_ipc_bytes(
                                        gen,
                                        encode_frame(FrameType::Data, f.stream_id, reply).unwrap(),
                                    );
                                    sink.on_ipc_bytes(gen, encode_eof(f.stream_id).unwrap());
                                }
                            }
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

    // Case A: Gateway removed mid-redeem + EOF -> MUST fail with `gateway_removed` (NOT Pending)!
    {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
                .unwrap();
        let client = HermesClient::new(manager.clone());
        let transport = Arc::new(Item5Transport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            manager: manager.clone(),
            mode: Mutex::new(ReplyMode::RemoveAndEof),
            attempts: AtomicUsize::new(0),
        });
        client.set_p2p_transport(transport);

        let err = client
            .redeem_p2p_invite(
                future_invite_code(&"bb".repeat(32), 0x01),
                Some("RemovedBox".into()),
                "Angelo".into(),
                false,
                2_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .expect_err("removed gateway + EOF must return gateway_removed error, not Pending");
        match err {
            HermesError::Refused { reason, message } => {
                assert_eq!(reason, "gateway_removed");
                assert!(
                    message.contains("hermes-p2p [--instance NAME] unpair"),
                    "must use standalone hermes-p2p unpair command with optional instance selector: {message}"
                );
                assert!(!message.contains("<instance>"), "must not use <instance> shell redirect: {message}");
                assert!(!message.contains("hermesctl"), "must not mention legacy hermesctl: {message}");
            }
            other => panic!("expected Refused(gateway_removed), got {other:?}"),
        }
        assert!(manager.list_gateways().is_empty());
        assert_eq!(store.len(), 0);
    }

    // Case B: Gateway removed mid-redeem + timeout -> MUST fail with `gateway_removed`!
    {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store.clone())
                .unwrap();
        let client = HermesClient::new(manager.clone());
        let transport = Arc::new(Item5Transport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            manager: manager.clone(),
            mode: Mutex::new(ReplyMode::RemoveAndTimeout),
            attempts: AtomicUsize::new(0),
        });
        client.set_p2p_transport(transport);

        let err = client
            .redeem_p2p_invite(
                future_invite_code(&"cc".repeat(32), 0x02),
                Some("RemovedTimeoutBox".into()),
                "Angelo".into(),
                false,
                1_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .expect_err("removed gateway + timeout must return gateway_removed error, not Pending");
        match err {
            HermesError::Refused { reason, message } => {
                assert_eq!(reason, "gateway_removed");
                assert!(message.contains("hermes-p2p [--instance NAME] unpair"));
                assert!(!message.contains("<instance>"));
                assert!(!message.contains("hermesctl"));
            }
            other => panic!("expected Refused(gateway_removed), got {other:?}"),
        }
    }

    // Case C: Gateway removed mid-redeem + `ok:true` with label containing `'` -> POSIX single-quoted!
    {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        let client = HermesClient::new(manager.clone());
        let transport = Arc::new(Item5Transport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            manager: manager.clone(),
            mode: Mutex::new(ReplyMode::RemoveAndOkQuoted),
            attempts: AtomicUsize::new(0),
        });
        client.set_p2p_transport(transport);

        let err = client
            .redeem_p2p_invite(
                future_invite_code(&"dd".repeat(32), 0x03),
                Some("QuotedBox".into()),
                "Angelo".into(),
                false,
                2_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .expect_err("removed gateway + ok:true must return gateway_removed");
        match err {
            HermesError::Refused { reason, message } => {
                assert_eq!(reason, "gateway_removed");
                assert!(
                    message.contains("'Alice'\\''s Mac'"),
                    "label with apostrophe must be POSIX single-quoted, got: {message}"
                );
                assert!(message.contains("hermes-p2p [--instance NAME] unpair"));
                assert!(!message.contains("<instance>"));
                assert!(!message.contains("hermesctl"));
            }
            other => panic!("expected Refused(gateway_removed), got {other:?}"),
        }
    }

    // Case D: Pending invite retried and server replies `"busy"` -> must NOT say "already used"!
    {
        let dir = temp_dir();
        let store = Arc::new(InMemorySecretStore::default());
        let manager =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), store)
                .unwrap();
        let client = HermesClient::new(manager.clone());
        let transport = Arc::new(Item5Transport {
            sink: Mutex::new(None),
            decoder: Mutex::new(FrameDecoder::new()),
            gen: AtomicU64::new(0),
            manager: manager.clone(),
            mode: Mutex::new(ReplyMode::EofFirstThenBusy),
            attempts: AtomicUsize::new(0),
        });
        client.set_p2p_transport(transport);

        let code = future_invite_code(&"ee".repeat(32), 0x04);
        let first = client
            .redeem_p2p_invite(
                code.clone(),
                Some("BusyBox".into()),
                "Angelo".into(),
                false,
                2_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        assert!(matches!(first, P2pRedeemOutcome::Pending { .. }));

        let second = client
            .redeem_p2p_invite(
                code,
                Some("BusyBox".into()),
                "Angelo".into(),
                false,
                2_000,
                Box::new(NoopRedeemListener),
            )
            .await
            .unwrap();
        match second {
            P2pRedeemOutcome::Pending { message, .. } => {
                let lower = message.to_ascii_lowercase();
                assert!(
                    lower.contains("busy"),
                    "busy pending retry copy must mention busy, got: {message}"
                );
                assert!(
                    !lower.contains("already used"),
                    "busy pending retry copy MUST NOT falsely say 'already used', got: {message}"
                );
            }
            other => panic!("expected Pending on busy retry, got {other:?}"),
        }
    }
}
