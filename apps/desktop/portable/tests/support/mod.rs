//! What the process-transport tests share: where `node` and the worklet are, and a sink that
//! records what the transport says.

#![allow(dead_code)]

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

use hermes_core::p2p::framing::{FrameDecoder, FrameType};
use hermes_desktop_portable::transport::{IpcSink, Runtime};
use serde_json::Value;

pub fn worklet_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../p2p-worklet")
        .canonicalize()
        .expect("p2p-worklet beside apps/")
}

/// `node` from PATH: these tests run the real worklet with it.
pub fn node() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|directory| directory.join("node"))
        .find(|candidate| candidate.is_file())
        .expect("node on PATH (the P2P process tests run the worklet with it)")
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The real stdio worklet, run by `node`.
pub fn real_worklet() -> Runtime {
    let entry = worklet_dir().join("src/index-stdio.cjs");
    assert!(
        worklet_dir().join("node_modules/hyperdht").is_dir(),
        "p2p-worklet/node_modules is not installed"
    );
    Runtime {
        program: node(),
        entry,
    }
}

pub fn stub(name: &str) -> Runtime {
    Runtime {
        program: node(),
        entry: fixture(name),
    }
}

/// Whether a process still exists (a zombie counts until it is collected).
pub fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .is_ok_and(|status| status.success())
}

pub fn wait_until_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < deadline, "process {pid} is still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Default)]
pub struct Seen {
    pub bytes: Vec<(u64, Vec<u8>)>,
    pub writable: Vec<u64>,
    pub closed: Vec<(u64, Option<String>)>,
}

impl Seen {
    /// The control messages `generation` sent so far.
    pub fn controls(&self, generation: u64) -> Vec<Value> {
        let mut decoder = FrameDecoder::new();
        let mut messages = Vec::new();
        for (from, bytes) in &self.bytes {
            if *from != generation {
                continue;
            }
            for frame in decoder.push(bytes).expect("well-formed frames") {
                if matches!(frame.kind, FrameType::Control) {
                    messages.push(serde_json::from_slice(&frame.payload).expect("JSON control"));
                }
            }
        }
        messages
    }

    pub fn control(&self, generation: u64, op: &str) -> Option<Value> {
        self.controls(generation)
            .into_iter()
            .find(|message| message["op"] == op)
    }
}

/// Records what the transport says, and lets a test wait for it.
#[derive(Default)]
pub struct Recorder {
    seen: Mutex<Seen>,
    changed: Condvar,
}

impl Recorder {
    pub fn wait<T>(&self, what: &str, found: impl Fn(&Seen) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut seen = self.seen.lock().unwrap();
        loop {
            if let Some(value) = found(&seen) {
                return value;
            }
            let now = Instant::now();
            assert!(now < deadline, "timed out waiting for {what}");
            seen = self.changed.wait_timeout(seen, deadline - now).unwrap().0;
        }
    }

    pub fn with<T>(&self, look: impl FnOnce(&Seen) -> T) -> T {
        look(&self.seen.lock().unwrap())
    }

    fn record(&self, change: impl FnOnce(&mut Seen)) {
        change(&mut self.seen.lock().unwrap());
        self.changed.notify_all();
    }
}

impl IpcSink for Recorder {
    fn bytes(&self, generation: u64, data: Vec<u8>) {
        self.record(|seen| seen.bytes.push((generation, data)));
    }

    fn writable(&self, generation: u64) {
        self.record(|seen| seen.writable.push(generation));
    }

    fn closed(&self, generation: u64, reason: Option<String>) {
        self.record(|seen| seen.closed.push((generation, reason)));
    }
}
