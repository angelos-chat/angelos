//! The P2P worklet as a child process (N3 on the desktop): the Holepunch `bare` runtime bundled in
//! the app (or `node`, for development and tests) runs `p2p-worklet/src/index-stdio.cjs`, and the
//! framed `Bare.IPC` bytes the core exchanges with it travel over the child's stdin and stdout.
//!
//! One child per generation. `send_ipc` only queues: a writer thread empties a bounded queue into
//! the child's stdin, so a full queue answers `Backpressure` and the core hears `writable` once
//! there is room. A reader thread hands stdout to the core and notices the child going away; the
//! last of its stderr goes into the reason. A child that dies by itself may restart after a
//! backoff that doubles from 250 ms to 5 s and starts over once a child has lived 30 s;
//! `ensure_started` reports the wait instead of sleeping. Quitting kills the child, and a child
//! whose app died sees its stdin close and exits.
//!
//! No GPUI or AppKit here: `portable/` builds and tests this file on any Unix.

use std::{
    collections::VecDeque,
    ffi::OsString,
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use hermes_core::{
    P2pInboundSink, P2pTransport, P2pTransportError,
    p2p::framing::{IPC_PROTOCOL_VERSION, encode_control},
};
use serde_json::json;

/// Where the app bundle keeps the runtime, the worklet bundle and its addons (`Contents/…`). The
/// worklet bundle, its `package.json` files and the addons stay together because `bare` resolves
/// the addons beside the bundle; `Contents/Helpers/` would make codesign treat the non-code files
/// as code. Each Mach-O file in here is signed on its own before the app (`package-angelos.sh`).
const RESOURCES: &str = "Resources/p2p";
const RUNTIME: &str = "bare";
const BUNDLE: &str = "p2p-worklet.bundle";

const FIRST_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(5);
/// A child that lived this long was healthy: the next crash backs off from the start again.
const HEALTHY_UPTIME: Duration = Duration::from_secs(30);
/// How long a child may stay after closing its stdout before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How much of the child's stderr is kept for the reason it stopped.
const STDERR_TAIL: usize = 2048;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The program that runs the worklet, and the entry it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub program: PathBuf,
    pub entry: PathBuf,
}

struct Spawned {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
}

impl Runtime {
    /// What the app runs. In debug builds `runtime` is `ANGELOS_P2P_RUNTIME` (a `bare` or `node`
    /// binary) and `entry` is `ANGELOS_P2P_ENTRY`; release builds always pass `None`. Without
    /// overrides: the `bare` binary and worklet bundle in `Contents/Resources/p2p/` beside
    /// `executable`. `node` cannot run the bundle, so it runs `source_entry` (the repository's
    /// `index-stdio.cjs`) unless an entry is given.
    pub fn locate(
        executable: &Path,
        runtime: Option<OsString>,
        entry: Option<OsString>,
        source_entry: Option<&Path>,
    ) -> Self {
        let resources = executable
            .parent()
            .and_then(Path::parent)
            .map(|contents| contents.join(RESOURCES))
            .unwrap_or_default();
        let program = runtime
            .filter(|value| !value.is_empty())
            .map_or_else(|| resources.join(RUNTIME), PathBuf::from);
        let node = program
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("node"));
        let entry = match entry.filter(|value| !value.is_empty()) {
            Some(entry) => PathBuf::from(entry),
            None => match source_entry.filter(|_| node) {
                Some(source) => source.to_owned(),
                None => resources.join(BUNDLE),
            },
        };
        Self { program, entry }
    }

    /// Why this runtime cannot start, in words for the app; `None` when it looks runnable. A bare
    /// program name is left to `PATH`.
    pub fn missing(&self) -> Option<String> {
        let named = self.program.components().count() == 1 && !self.program.is_absolute();
        if !named && !self.program.is_file() {
            return Some(format!(
                "Angelos has no P2P runtime at {}. Reinstall Angelos.",
                self.program.display()
            ));
        }
        if !self.entry.exists() {
            return Some(format!(
                "Angelos has no P2P worklet at {}. Reinstall Angelos.",
                self.entry.display()
            ));
        }
        None
    }

    fn spawn(&self) -> io::Result<Spawned> {
        let mut command = Command::new(&self.program);
        command
            .arg(&self.entry)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A developer's Node options must not load anything into the worklet.
            .env_remove("NODE_OPTIONS");
        // Beside its entry rather than wherever the app runs from (a relative entry stays put).
        if let Some(directory) = self.entry.parent().filter(|_| self.entry.is_absolute()) {
            command.current_dir(directory);
        }
        let mut child = command.spawn()?;
        match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
            (Some(stdin), Some(stdout), Some(stderr)) => Ok(Spawned {
                child,
                stdin,
                stdout,
                stderr,
            }),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                Err(io::Error::other("the P2P runtime has no standard streams"))
            }
        }
    }
}

/// Where a worklet's output goes: the core's inbound sink in the app, a recorder in tests.
pub trait IpcSink: Send + Sync {
    fn bytes(&self, generation: u64, data: Vec<u8>);
    fn writable(&self, generation: u64);
    fn closed(&self, generation: u64, reason: Option<String>);
}

impl IpcSink for P2pInboundSink {
    fn bytes(&self, generation: u64, data: Vec<u8>) {
        self.on_ipc_bytes(generation, data);
    }

    fn writable(&self, generation: u64) {
        self.on_ipc_writable(generation);
    }

    fn closed(&self, generation: u64, reason: Option<String>) {
        self.on_worklet_closed(generation, reason);
    }
}

/// How much may wait for the child's stdin before `send_ipc` answers `Backpressure`.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub frames: usize,
    pub bytes: usize,
}

impl Default for Limits {
    /// As many frames as the Bare Kit hosts queue, and no more bytes than the worklet buffers.
    fn default() -> Self {
        Self {
            frames: 256,
            bytes: 8 * 1024 * 1024,
        }
    }
}

/// The frames waiting for one child's stdin.
struct Queue {
    limits: Limits,
    state: Mutex<QueueState>,
    ready: Condvar,
}

#[derive(Default)]
struct QueueState {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
    /// Frame currently being written to the child's stdin (still counts against occupancy until
    /// `stdin.write_all` finishes, so `writable` is never emitted while the pipe is blocked).
    in_flight_frames: usize,
    in_flight_bytes: usize,
    closed: bool,
    /// A frame was turned away: the writer emits `writable` once a write finishes and room opens.
    refused: bool,
}

impl Queue {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            state: Mutex::default(),
            ready: Condvar::new(),
        }
    }

    /// Never waits. An empty queue takes any frame; `bounded: false` is for the two lifecycle
    /// frames, which a full queue must not lose.
    fn push(&self, frame: Vec<u8>, bounded: bool) -> Result<(), P2pTransportError> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(P2pTransportError::Closed);
        }
        let total_frames = state.frames.len() + state.in_flight_frames;
        let total_bytes = state.bytes + state.in_flight_bytes;
        let full =
            total_frames >= self.limits.frames || total_bytes + frame.len() > self.limits.bytes;
        let empty = total_frames == 0;
        if bounded && full && !empty {
            state.refused = true;
            return Err(P2pTransportError::Backpressure);
        }
        state.bytes += frame.len();
        state.frames.push_back(frame);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    /// The next frame for stdin, waiting for one; `None` once closed. Keeps the frame counted as
    /// in-flight until [`Self::finish_write`] is called after `stdin.write_all` succeeds.
    fn pop(&self) -> Option<Vec<u8>> {
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                return None;
            }
            if let Some(frame) = state.frames.pop_front() {
                state.bytes -= frame.len();
                state.in_flight_frames += 1;
                state.in_flight_bytes += frame.len();
                return Some(frame);
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Marks the popped frame as written to stdin, returning whether a refused sender should now
    /// be woken with `writable`.
    fn finish_write(&self, len: usize) -> bool {
        let mut state = lock(&self.state);
        state.in_flight_frames = state.in_flight_frames.saturating_sub(1);
        state.in_flight_bytes = state.in_flight_bytes.saturating_sub(len);
        if state.closed {
            return false;
        }
        let total_frames = state.frames.len() + state.in_flight_frames;
        let total_bytes = state.bytes + state.in_flight_bytes;
        let room = total_frames < self.limits.frames && total_bytes < self.limits.bytes;
        let writable = state.refused && room;
        if writable {
            state.refused = false;
        }
        writable
    }

    /// Drops what waits and stops the writer.
    fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.frames.clear();
        state.bytes = 0;
        state.refused = false;
        drop(state);
        self.ready.notify_all();
    }
}

/// One child: its process, the frames waiting for its stdin, and how it ended.
struct Worklet {
    generation: u64,
    started: Instant,
    pid: u32,
    child: Mutex<Child>,
    queue: Queue,
    end: Mutex<End>,
    stderr: Mutex<String>,
}

#[derive(Default)]
struct End {
    /// Stopped on purpose (`terminate`, `shutdown`): not a crash, and the core already knows.
    stopped: bool,
    crash_counted: bool,
    reported: bool,
}

impl Worklet {
    /// Never waits: `terminate` runs on the reader thread too.
    fn kill(&self) {
        let _ = lock(&self.child).kill();
    }

    /// Collects the child once its stdout closed, killing it if it stays.
    fn reap(&self) -> Option<ExitStatus> {
        let mut deadline = Instant::now() + EXIT_GRACE;
        let mut killed = false;
        loop {
            match lock(&self.child).try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => return None,
            }
            if Instant::now() >= deadline {
                if killed {
                    return None;
                }
                self.kill();
                killed = true;
                deadline = Instant::now() + EXIT_GRACE;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Stops it on purpose: whoever asked already knows, so nothing reports it.
    fn stop(&self) {
        {
            let mut end = lock(&self.end);
            end.stopped = true;
            end.reported = true;
        }
        self.queue.close();
        self.kill();
    }
}

#[derive(Default)]
struct State {
    sink: Option<Arc<dyn IpcSink>>,
    running: Option<Arc<Worklet>>,
    last_generation: u64,
    shut_down: bool,
    crashes: u32,
    restart_at: Option<Instant>,
}

impl State {
    /// A child died after `uptime`: the next one waits a backoff before it starts.
    fn crashed(&mut self, uptime: Duration) {
        if uptime >= HEALTHY_UPTIME {
            self.crashes = 0;
        }
        self.crashes = (self.crashes + 1).min(6);
        let delay = FIRST_BACKOFF
            .saturating_mul(1 << (self.crashes - 1))
            .min(MAX_BACKOFF);
        self.restart_at = Some(Instant::now() + delay);
    }

    /// The wait still due before the next start, rounded up to whole milliseconds.
    fn backoff(&self) -> Option<u64> {
        let wait = self.restart_at?.checked_duration_since(Instant::now())?;
        (!wait.is_zero()).then(|| (wait.as_nanos().div_ceil(1_000_000) as u64).max(1))
    }
}

struct Shared {
    runtime: Runtime,
    limits: Limits,
    state: Mutex<State>,
}

impl Shared {
    fn sink(&self) -> Option<Arc<dyn IpcSink>> {
        lock(&self.state).sink.clone()
    }

    /// The child is gone or useless: forget it, count a crash once unless it was stopped on
    /// purpose, and tell the core once.
    fn lost(&self, worklet: &Arc<Worklet>, reason: String) {
        let report = {
            let mut state = lock(&self.state);
            if state
                .running
                .as_ref()
                .is_some_and(|running| Arc::ptr_eq(running, worklet))
            {
                state.running = None;
            }
            let mut end = lock(&worklet.end);
            let deliberate = end.stopped || state.shut_down;
            if !deliberate && !end.crash_counted {
                end.crash_counted = true;
                state.crashed(worklet.started.elapsed());
            }
            let report = !deliberate && !end.reported;
            end.reported = true;
            report
        };
        worklet.queue.close();
        worklet.kill();
        if let Some(sink) = self.sink().filter(|_| report) {
            sink.closed(worklet.generation, Some(reason));
        }
    }
}

fn write_frames(shared: Arc<Shared>, worklet: Arc<Worklet>, mut stdin: ChildStdin) {
    while let Some(frame) = worklet.queue.pop() {
        let len = frame.len();
        if let Err(error) = stdin.write_all(&frame) {
            shared.lost(&worklet, format!("P2P IPC write failed: {error}"));
            return;
        }
        if worklet.queue.finish_write(len)
            && let Some(sink) = shared.sink()
        {
            sink.writable(worklet.generation);
        }
    }
    // Closed: dropping stdin tells the child to stop.
}

fn read_frames(
    shared: Arc<Shared>,
    worklet: Arc<Worklet>,
    mut stdout: ChildStdout,
    errors: JoinHandle<()>,
) {
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if let Some(sink) = shared.sink() {
                    sink.bytes(worklet.generation, buffer[..read].to_vec());
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let reason = match worklet.reap() {
        Some(status) => {
            // The child is gone, so its stderr is closed: the reason gets all of it.
            let _ = errors.join();
            let said = last_line(&lock(&worklet.stderr));
            match said {
                Some(said) => format!("P2P runtime exited unexpectedly ({status}): {said}"),
                None => format!("P2P runtime exited unexpectedly ({status})"),
            }
        }
        None => "P2P runtime stopped answering".to_owned(),
    };
    shared.lost(&worklet, reason);
}

/// Passes the child's stderr on to the app's (masking long hex secrets even across read-chunk
/// boundaries) and keeps its end.
fn read_errors(worklet: Arc<Worklet>, mut stderr: ChildStderr) {
    let mut buffer = [0u8; 4096];
    let mut masker = StderrMasker::default();
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                let chunk = String::from_utf8_lossy(&buffer[..read]);
                let masked = masker.push(&chunk);
                if !masked.is_empty() {
                    let _ = io::stderr().write_all(masked.as_bytes());
                }
                let mut tail = lock(&worklet.stderr);
                tail.push_str(&chunk);
                if tail.len() > STDERR_TAIL {
                    let mut cut = tail.len() - STDERR_TAIL;
                    while !tail.is_char_boundary(cut) {
                        cut += 1;
                    }
                    tail.drain(..cut);
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let remaining = masker.finish();
    if !remaining.is_empty() {
        let _ = io::stderr().write_all(remaining.as_bytes());
    }
}

/// Line/token-buffered stderr masker so 32+ hex secrets spanning 4 KiB read boundaries are still
/// masked before hitting the parent's stderr.
#[derive(Default)]
struct StderrMasker {
    pending: String,
}

impl StderrMasker {
    const MAX_PENDING: usize = 8192;

    fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        if let Some(nl) = self.pending.rfind('\n') {
            let ready: String = self.pending.drain(..=nl).collect();
            return mask_hex(&ready);
        }
        if self.pending.len() >= Self::MAX_PENDING {
            if let Some((idx, ch)) = self
                .pending
                .char_indices()
                .rev()
                .find(|(_, c)| !c.is_ascii_hexdigit())
            {
                let split = idx + ch.len_utf8();
                let ready: String = self.pending.drain(..split).collect();
                return mask_hex(&ready);
            }
            // Pure hex longer than MAX_PENDING: collapse to a 32-char sentinel so it still masks
            // as a single `<hex>` once a non-hex separator or EOF arrives.
            self.pending.truncate(32);
        }
        String::new()
    }

    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let rest = std::mem::take(&mut self.pending);
        mask_hex(&rest)
    }
}

/// Replaces any run of 32+ ASCII hex digits (keys, seeds, tokens) with `<hex>`.
fn mask_hex(text: &str) -> String {
    let mut masked = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_hexdigit() {
            run.push(c);
            continue;
        }
        masked.push_str(if run.len() >= 32 {
            "<hex>"
        } else {
            run.as_str()
        });
        run.clear();
        masked.push(c);
    }
    masked.pop();
    masked
}

/// The last thing the child wrote to stderr, short and with any key or seed masked.
fn last_line(stderr: &str) -> Option<String> {
    let line = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())?;
    Some(mask_hex(line).chars().take(240).collect())
}

/// The desktop's `P2pTransport`: the worklet in a child process.
pub struct ProcessP2pTransport {
    shared: Arc<Shared>,
}

impl ProcessP2pTransport {
    pub fn new(runtime: Runtime) -> Self {
        Self::with_limits(runtime, Limits::default())
    }

    pub fn with_limits(runtime: Runtime, limits: Limits) -> Self {
        Self {
            shared: Arc::new(Shared {
                runtime,
                limits,
                state: Mutex::default(),
            }),
        }
    }

    /// Where the worklet's output goes (the core's sink, through `attach_sink`).
    pub fn attach(&self, sink: Arc<dyn IpcSink>) {
        lock(&self.shared.state).sink = Some(sink);
    }

    /// The running child's process id, for diagnostics and tests (the app itself never asks).
    #[allow(dead_code)]
    pub fn pid(&self) -> Option<u32> {
        lock(&self.shared.state)
            .running
            .as_ref()
            .map(|worklet| worklet.pid)
    }

    /// Bare Kit's own suspend and resume hooks, which a process lacks: `index-stdio.cjs` takes
    /// these reserved frames for them.
    fn native(&self, op: &str) {
        let Some(worklet) = lock(&self.shared.state).running.clone() else {
            return;
        };
        if let Ok(frame) = encode_control(&json!({"op": op, "proto": IPC_PROTOCOL_VERSION})) {
            let _ = worklet.queue.push(frame, false);
        }
    }

    /// The child's threads: stderr first, which the reader waits for once the child is gone.
    fn start_threads(
        shared: &Arc<Shared>,
        worklet: &Arc<Worklet>,
        spawned: (ChildStdin, ChildStdout, ChildStderr),
    ) -> io::Result<()> {
        let (stdin, stdout, stderr) = spawned;
        let generation = worklet.generation;
        let errors = {
            let worklet = worklet.clone();
            thread::Builder::new()
                .name(format!("p2p-stderr-{generation}"))
                .spawn(move || read_errors(worklet, stderr))?
        };
        {
            let (shared, worklet) = (shared.clone(), worklet.clone());
            thread::Builder::new()
                .name(format!("p2p-writer-{generation}"))
                .spawn(move || write_frames(shared, worklet, stdin))?;
        }
        let (shared, worklet) = (shared.clone(), worklet.clone());
        thread::Builder::new()
            .name(format!("p2p-reader-{generation}"))
            .spawn(move || read_frames(shared, worklet, stdout, errors))?;
        Ok(())
    }
}

impl P2pTransport for ProcessP2pTransport {
    fn attach_sink(&self, sink: Arc<P2pInboundSink>) {
        self.attach(sink);
    }

    fn send_ipc(&self, generation: u64, data: Vec<u8>) -> Result<(), P2pTransportError> {
        let worklet = {
            let state = lock(&self.shared.state);
            if state.shut_down {
                return Err(P2pTransportError::Closed);
            }
            match &state.running {
                None => return Err(P2pTransportError::Closed),
                Some(running) if running.generation != generation => {
                    return Err(P2pTransportError::StaleGeneration);
                }
                Some(running) => running.clone(),
            }
        };
        worklet.queue.push(data, true)
    }

    fn ensure_started(&self) -> Result<u64, P2pTransportError> {
        let shared = &self.shared;
        let mut state = lock(&shared.state);
        if state.shut_down {
            return Err(P2pTransportError::Closed);
        }
        if let Some(running) = &state.running {
            return Ok(running.generation);
        }
        if let Some(retry_after_ms) = state.backoff() {
            return Err(P2pTransportError::Backoff { retry_after_ms });
        }
        if let Some(message) = shared.runtime.missing() {
            state.crashed(Duration::ZERO);
            return Err(P2pTransportError::Unavailable { message });
        }
        let spawned = match shared.runtime.spawn() {
            Ok(spawned) => spawned,
            Err(error) => {
                state.crashed(Duration::ZERO);
                return Err(P2pTransportError::Unavailable {
                    message: format!(
                        "Angelos could not start its P2P runtime ({}): {error}",
                        shared.runtime.program.display()
                    ),
                });
            }
        };
        state.last_generation += 1;
        let worklet = Arc::new(Worklet {
            generation: state.last_generation,
            started: Instant::now(),
            pid: spawned.child.id(),
            child: Mutex::new(spawned.child),
            queue: Queue::new(shared.limits),
            end: Mutex::default(),
            stderr: Mutex::default(),
        });
        let streams = (spawned.stdin, spawned.stdout, spawned.stderr);
        if let Err(error) = Self::start_threads(shared, &worklet, streams) {
            // The core never hears of this generation: stop and reap so no zombie leaks.
            worklet.stop();
            let _ = worklet.reap();
            state.crashed(Duration::ZERO);
            return Err(P2pTransportError::Failed {
                message: format!("could not start the P2P runtime's threads: {error}"),
            });
        }
        state.running = Some(worklet.clone());
        Ok(worklet.generation)
    }

    fn terminate(&self, generation: u64) {
        let worklet = {
            let mut state = lock(&self.shared.state);
            let current = state
                .running
                .as_ref()
                .is_some_and(|running| running.generation == generation);
            let Some(worklet) = state.running.take_if(|_| current) else {
                return;
            };
            // A worklet the core had to stop counts as a crash: restarting waits a backoff.
            let counted = std::mem::replace(&mut lock(&worklet.end).crash_counted, true);
            if !counted {
                state.crashed(worklet.started.elapsed());
            }
            worklet
        };
        worklet.stop();
    }

    fn suspend(&self) {
        self.native("__native_suspend");
    }

    fn resume(&self) {
        self.native("__native_resume");
    }

    fn shutdown(&self) {
        let worklet = {
            let mut state = lock(&self.shared.state);
            state.shut_down = true;
            state.running.take()
        };
        if let Some(worklet) = worklet {
            worklet.stop();
        }
    }
}

impl Drop for ProcessP2pTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(frames: usize, bytes: usize) -> Queue {
        Queue::new(Limits { frames, bytes })
    }

    #[test]
    fn a_full_queue_refuses_then_says_writable_after_write_finishes() {
        let queue = queue(2, 1024);
        assert!(queue.push(vec![1; 10], true).is_ok());
        assert!(queue.push(vec![2; 10], true).is_ok());
        assert_eq!(
            queue.push(vec![3; 10], true),
            Err(P2pTransportError::Backpressure)
        );
        let frame = queue.pop().expect("a frame");
        assert_eq!(frame, vec![1; 10]);
        // While the popped frame is still in-flight to stdin, the queue stays full.
        assert_eq!(
            queue.push(vec![3; 10], true),
            Err(P2pTransportError::Backpressure)
        );
        assert!(queue.finish_write(frame.len()), "room again after write finishes");
        assert!(queue.push(vec![3; 10], true).is_ok());
        let frame2 = queue.pop().expect("a frame");
        assert!(!queue.finish_write(frame2.len()), "said once per refusal");
    }

    #[test]
    fn a_closed_queue_never_emits_writable_on_finish_write() {
        let queue = queue(1, 1024);
        assert!(queue.push(vec![1; 10], true).is_ok());
        assert_eq!(
            queue.push(vec![2; 10], true),
            Err(P2pTransportError::Backpressure)
        );
        let frame = queue.pop().expect("a frame");
        queue.close();
        assert!(!queue.finish_write(frame.len()));
    }

    #[test]
    fn the_byte_limit_counts_too_but_an_empty_queue_takes_any_frame() {
        let queue = queue(100, 64);
        assert!(queue.push(vec![0; 200], true).is_ok(), "empty queue");
        assert_eq!(
            queue.push(vec![0; 1], true),
            Err(P2pTransportError::Backpressure)
        );
        let first = queue.pop().expect("first frame");
        assert!(queue.finish_write(first.len()));
        assert!(queue.push(vec![0; 60], true).is_ok());
        assert_eq!(
            queue.push(vec![0; 10], true),
            Err(P2pTransportError::Backpressure)
        );
    }

    #[test]
    fn lifecycle_frames_pass_a_full_queue_in_order() {
        let queue = queue(1, 1024);
        assert!(queue.push(vec![1], true).is_ok());
        assert!(queue.push(vec![2], false).is_ok());
        let first = queue.pop().expect("first");
        assert_eq!(first, vec![1]);
        assert!(!queue.finish_write(first.len()));
        let second = queue.pop().expect("second");
        assert_eq!(second, vec![2]);
        assert!(!queue.finish_write(second.len()));
    }

    #[test]
    fn a_closed_queue_stops_its_writer_and_refuses_frames() {
        let queue = Arc::new(queue(4, 1024));
        let writer = {
            let queue = queue.clone();
            thread::spawn(move || queue.pop())
        };
        thread::sleep(Duration::from_millis(20));
        queue.close();
        assert!(writer.join().expect("writer").is_none());
        assert_eq!(queue.push(vec![1], true), Err(P2pTransportError::Closed));
        assert_eq!(queue.push(vec![1], false), Err(P2pTransportError::Closed));
    }

    #[test]
    fn crash_backoff_doubles_to_five_seconds_and_restarts_after_a_healthy_run() {
        let mut state = State::default();
        let mut waits = Vec::new();
        for _ in 0..7 {
            state.crashed(Duration::from_secs(1));
            waits.push(state.backoff().expect("a wait"));
        }
        let expected = [250, 500, 1000, 2000, 4000, 5000, 5000];
        for (wait, expected) in waits.iter().zip(expected) {
            assert!(
                *wait <= expected && *wait + 50 >= expected,
                "{waits:?} against {expected:?}"
            );
        }
        state.crashed(HEALTHY_UPTIME);
        let wait = state.backoff().expect("a wait");
        assert!((200..=250).contains(&wait), "{wait}");
    }

    #[test]
    fn a_missing_runtime_is_unavailable_and_then_backs_off_without_sleeping() {
        let transport = ProcessP2pTransport::new(Runtime {
            program: PathBuf::from("/nonexistent/angelos/bare"),
            entry: PathBuf::from("/nonexistent/angelos/p2p-worklet.bundle"),
        });
        match transport.ensure_started() {
            Err(P2pTransportError::Unavailable { message }) => {
                assert!(message.contains("Reinstall Angelos"), "{message}");
                assert!(
                    !message.contains("ANGELOS_P2P_RUNTIME"),
                    "user-facing error must not recommend env override: {message}"
                );
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
        let started = Instant::now();
        match transport.ensure_started() {
            Err(P2pTransportError::Backoff { retry_after_ms }) => {
                assert!((1..=250).contains(&retry_after_ms), "{retry_after_ms}");
            }
            other => panic!("expected Backoff, got {other:?}"),
        }
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "never sleeps"
        );
        assert_eq!(
            transport.send_ipc(1, vec![0]),
            Err(P2pTransportError::Closed)
        );
        transport.shutdown();
        assert_eq!(transport.ensure_started(), Err(P2pTransportError::Closed));
    }

    #[test]
    fn the_app_runs_its_bundled_bare_unless_told_otherwise() {
        let executable = Path::new("/Applications/Angelos.app/Contents/MacOS/HermesNative");
        let source = Path::new("/src/p2p-worklet/src/index-stdio.cjs");
        assert_eq!(
            Runtime::locate(executable, None, None, Some(source)),
            Runtime {
                program: PathBuf::from("/Applications/Angelos.app/Contents/Resources/p2p/bare"),
                entry: PathBuf::from(
                    "/Applications/Angelos.app/Contents/Resources/p2p/p2p-worklet.bundle"
                ),
            }
        );
        assert_eq!(
            Runtime::locate(
                executable,
                Some("/opt/homebrew/bin/node".into()),
                None,
                Some(source)
            ),
            Runtime {
                program: PathBuf::from("/opt/homebrew/bin/node"),
                entry: source.to_owned(),
            }
        );
        assert_eq!(
            Runtime::locate(
                executable,
                Some("/usr/local/bin/bare".into()),
                Some("/tmp/w.bundle".into()),
                Some(source)
            ),
            Runtime {
                program: PathBuf::from("/usr/local/bin/bare"),
                entry: PathBuf::from("/tmp/w.bundle"),
            }
        );
        // An empty variable counts as unset.
        assert_eq!(
            Runtime::locate(executable, Some("".into()), Some("".into()), None).program,
            PathBuf::from("/Applications/Angelos.app/Contents/Resources/p2p/bare")
        );
    }

    #[test]
    fn a_crash_reason_and_stderr_mask_hex_secrets() {
        let seed = "ab".repeat(32);
        let stderr = format!("starting\nError: bad seed {seed} in open\n\n");
        assert_eq!(
            last_line(&stderr).as_deref(),
            Some("Error: bad seed <hex> in open")
        );
        assert_eq!(
            mask_hex(&format!("line1 {seed}\nline2 ok")),
            "line1 <hex>\nline2 ok"
        );
        assert_eq!(
            last_line("short cafe 1234\n").as_deref(),
            Some("short cafe 1234")
        );
        assert_eq!(last_line("  \n"), None);
        assert_eq!(
            last_line(&"x".repeat(500)).map(|line| line.len()),
            Some(240)
        );

        // A 64-hex secret split across read boundaries must still be masked.
        let mut masker = StderrMasker::default();
        let mut out = String::new();
        out.push_str(&masker.push(&format!("prefix {}", &seed[..20])));
        out.push_str(&masker.push(&format!("{} suffix\n", &seed[20..])));
        out.push_str(&masker.finish());
        assert_eq!(out, "prefix <hex> suffix\n");

        // Even without a trailing newline, EOF flushes and masks a split secret.
        let mut eof_masker = StderrMasker::default();
        let mut eof_out = String::new();
        eof_out.push_str(&eof_masker.push(&format!("key={}", &seed[..16])));
        eof_out.push_str(&eof_masker.push(&seed[16..]));
        eof_out.push_str(&eof_masker.finish());
        assert_eq!(eof_out, "key=<hex>");
    }
}
