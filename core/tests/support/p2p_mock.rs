//! Shared in-process TCP <-> P2P IPC mock bridge used by `gateway_pause.rs` and `p2p.rs`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hermes_core::p2p::framing::{
    encode_control, encode_eof, encode_frame, encode_reset, encode_window_update, FrameDecoder,
    FrameType, WINDOW_REFILL_THRESHOLD,
};
use hermes_core::{P2pInboundSink, P2pTransport, P2pTransportError};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Core IPC framing, stream registry, lifecycle counters, and TCP bridge shared across P2P mocks.
pub struct MockP2pBridge {
    pub rt: tokio::runtime::Handle,
    pub sink: Mutex<Option<Arc<P2pInboundSink>>>,
    next_gen: AtomicU64,
    pub generation: AtomicU64,
    decoder: Mutex<FrameDecoder>,
    pub stream_tx: Mutex<HashMap<u32, tokio::sync::mpsc::UnboundedSender<Option<Vec<u8>>>>>,
    pub opens: Mutex<Vec<String>>,
    pub closes: Mutex<Vec<(String, Option<String>)>>,
    pub suspend_count: AtomicUsize,
    pub resume_count: AtomicUsize,
    pub hold_window_updates: Mutex<bool>,
}

impl MockP2pBridge {
    pub fn new(rt: tokio::runtime::Handle) -> Arc<Self> {
        Arc::new(Self {
            rt,
            sink: Mutex::new(None),
            next_gen: AtomicU64::new(1),
            generation: AtomicU64::new(0),
            decoder: Mutex::new(FrameDecoder::new()),
            stream_tx: Mutex::new(HashMap::new()),
            opens: Mutex::new(Vec::new()),
            closes: Mutex::new(Vec::new()),
            suspend_count: AtomicUsize::new(0),
            resume_count: AtomicUsize::new(0),
            hold_window_updates: Mutex::new(false),
        })
    }

    pub fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
        *self.sink.lock().unwrap() = Some(sink);
    }

    pub fn emit(&self, generation: u64, bytes: Vec<u8>) {
        if let Some(sink) = self.sink.lock().unwrap().clone() {
            sink.on_ipc_bytes(generation, bytes);
        }
    }

    pub fn ensure_started(&self) -> Result<u64, P2pTransportError> {
        let cur = self.generation.load(Ordering::SeqCst);
        if cur > 0 {
            return Ok(cur);
        }
        let next = self.next_gen.fetch_add(1, Ordering::SeqCst);
        self.generation.store(next, Ordering::SeqCst);
        *self.decoder.lock().unwrap() = FrameDecoder::new();
        self.emit(next, encode_control(&json!({"op": "ready", "proto": 1})).unwrap());
        Ok(next)
    }

    pub fn register_stream(
        &self,
        stream_id: u32,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Option<Vec<u8>>> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.stream_tx.lock().unwrap().insert(stream_id, tx);
        rx
    }

    /// Connect to `127.0.0.1:port` and bridge IPC `Data`/`Eof`/`Reset`/`WindowUpdate` frames.
    pub fn spawn_tcp_stream(
        self: &Arc<Self>,
        generation: u64,
        req_id: u64,
        stream_id: u32,
        target_key: String,
        port: u16,
        fail_as_open_error: bool,
    ) {
        let rx = self.register_stream(stream_id);
        let this = self.clone();
        self.rt.spawn(async move {
            let tcp = match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(s) => s,
                Err(e) => {
                    this.stream_tx.lock().unwrap().remove(&stream_id);
                    let frame = if fail_as_open_error {
                        encode_control(&json!({
                            "op": "open_error",
                            "req_id": req_id,
                            "stream_id": stream_id,
                            "code": "PEER_CONNECTION_FAILED",
                            "message": e.to_string(),
                        }))
                        .unwrap()
                    } else {
                        encode_reset(stream_id, "connect failed").unwrap()
                    };
                    this.emit(generation, frame);
                    return;
                }
            };
            let opened = encode_control(&json!({
                "op": "opened",
                "req_id": req_id,
                "stream_id": stream_id,
                "remote_key": target_key,
            }))
            .unwrap();
            this.emit(generation, opened);

            let (mut reader, mut writer) = tcp.into_split();
            let this_w = this.clone();
            let mut rx = rx;
            let write_task = tokio::spawn(async move {
                let mut unacked = 0u32;
                while let Some(item) = rx.recv().await {
                    match item {
                        Some(bytes) => {
                            if writer.write_all(&bytes).await.is_err() {
                                break;
                            }
                            unacked += bytes.len() as u32;
                            if unacked >= WINDOW_REFILL_THRESHOLD
                                && !*this_w.hold_window_updates.lock().unwrap()
                            {
                                this_w.emit(generation, encode_window_update(stream_id, unacked).unwrap());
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
                        this.emit(generation, encode_eof(stream_id).unwrap());
                        break;
                    }
                    Ok(n) => {
                        this.emit(generation, encode_frame(FrameType::Data, stream_id, &buf[..n]).unwrap());
                    }
                    Err(e) => {
                        this.emit(generation, encode_reset(stream_id, &e.to_string()).unwrap());
                        break;
                    }
                }
            }
            write_task.abort();
            this.stream_tx.lock().unwrap().remove(&stream_id);
        });
    }

    pub fn send_ipc(
        &self,
        generation: u64,
        data: Vec<u8>,
        mut on_open: impl FnMut(u64, &Value),
    ) -> Result<(), P2pTransportError> {
        if generation != self.generation.load(Ordering::SeqCst) {
            return Err(P2pTransportError::StaleGeneration);
        }
        let frames = self
            .decoder
            .lock()
            .unwrap()
            .push(&data)
            .map_err(|e| P2pTransportError::Failed { message: e.to_string() })?;
        for f in frames {
            match f.kind {
                FrameType::Control => {
                    let msg: Value = serde_json::from_slice(&f.payload).unwrap();
                    match msg["op"].as_str().unwrap_or("") {
                        "open" => on_open(generation, &msg),
                        "suspend" => self.emit(
                            generation,
                            encode_control(&json!({"op": "suspended", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        ),
                        "resume" => self.emit(
                            generation,
                            encode_control(&json!({"op": "resumed", "proto": 1, "req_id": msg["req_id"]})).unwrap(),
                        ),
                        "close_gateway" => {
                            let gw = msg["gateway_id"].as_str().unwrap_or("").to_owned();
                            let reason = msg["reason"].as_str().map(str::to_owned);
                            self.closes.lock().unwrap().push((gw, reason));
                        }
                        _ => {}
                    }
                }
                FrameType::Data => {
                    if let Some(tx) = self.stream_tx.lock().unwrap().get(&f.stream_id) {
                        let _ = tx.send(Some(f.payload));
                    }
                }
                FrameType::Eof => {
                    if let Some(tx) = self.stream_tx.lock().unwrap().get(&f.stream_id) {
                        let _ = tx.send(None);
                    }
                }
                FrameType::Reset => {
                    self.stream_tx.lock().unwrap().remove(&f.stream_id);
                }
                FrameType::WindowUpdate => {}
            }
        }
        Ok(())
    }

    pub fn terminate(&self, generation: u64) {
        if self.generation.compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            self.stream_tx.lock().unwrap().clear();
        }
    }

    pub fn crash_current_worklet(&self) {
        let gen = self.generation.load(Ordering::SeqCst);
        self.stream_tx.lock().unwrap().clear();
        if let Some(sink) = self.sink.lock().unwrap().clone() {
            sink.on_worklet_closed(gen, Some("simulated worklet crash".into()));
        }
        self.generation.store(0, Ordering::SeqCst);
    }

    pub fn suspend(&self) {
        self.suspend_count.fetch_add(1, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.resume_count.fetch_add(1, Ordering::SeqCst);
    }

    pub fn shutdown(&self) {
        self.stream_tx.lock().unwrap().clear();
    }
}

/// Simple mock P2P transport routing all opens to a target TCP port (and optional invite port),
/// with an optional `stall_opens` gate for cancellation tests.
pub struct MockP2p {
    pub bridge: Arc<MockP2pBridge>,
    pub target_port: u16,
    invite_port: Mutex<Option<u16>>,
    pub stall_opens: AtomicBool,
}

impl MockP2p {
    pub fn new(rt: tokio::runtime::Handle, target_port: u16) -> Arc<Self> {
        Arc::new(Self {
            bridge: MockP2pBridge::new(rt),
            target_port,
            invite_port: Mutex::new(None),
            stall_opens: AtomicBool::new(false),
        })
    }

    pub fn set_invite_port(&self, port: Option<u16>) {
        *self.invite_port.lock().unwrap() = port;
    }

    fn handle_open(&self, generation: u64, msg: &Value) {
        let req_id = msg["req_id"].as_u64().unwrap();
        let stream_id = msg["stream_id"].as_u64().unwrap() as u32;
        let target_key = msg["target_key"].as_str().unwrap_or("").to_owned();
        let gw_id = msg["gateway_id"].as_str().unwrap_or("").to_owned();
        self.bridge.opens.lock().unwrap().push(gw_id.clone());
        if self.stall_opens.load(Ordering::SeqCst) {
            return;
        }
        let port = if gw_id.starts_with("invite:") {
            self.invite_port.lock().unwrap().unwrap_or(self.target_port)
        } else {
            self.target_port
        };
        self.bridge.spawn_tcp_stream(generation, req_id, stream_id, target_key, port, false);
    }
}

pub struct MockP2pHandle(pub Arc<MockP2p>);

impl P2pTransport for MockP2pHandle {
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
