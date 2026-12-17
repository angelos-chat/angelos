//! In-process P2P transport over Bare Kit IPC: UniFFI foreign trait `P2pTransport`,
//! inbound sink `P2pInboundSink`, generation-fenced stream multiplexer `P2pHub`, and
//! flow-controlled `AsyncRead + AsyncWrite` `P2pStream`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{oneshot, Notify};

use super::framing::{
    encode_control, encode_eof, encode_frame, encode_reset, encode_window_update, Frame,
    FrameDecoder, FrameType, INITIAL_STREAM_WINDOW, IPC_PROTOCOL_VERSION, MAX_FRAME_PAYLOAD,
    WINDOW_REFILL_THRESHOLD,
};
use crate::error::HermesError;
use super::redeem::P2pRedeemOutcome;

const OUTBOUND_STREAM_CAP: usize = 16;
const OUTBOUND_CONTROL_CAP: usize = 4096;

fn wake_all(wakers: Vec<Waker>) {
    for w in wakers {
        w.wake();
    }
}

/// Errors returned by the platform `P2pTransport` implementation across UniFFI.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum P2pTransportError {
    #[error("P2P worklet IPC is closed")]
    Closed,
    #[error("P2P worklet generation is stale")]
    StaleGeneration,
    #[error("P2P worklet unavailable: {message}")]
    Unavailable { message: String },
    #[error("P2P worklet IPC send queue is full")]
    Backpressure,
    #[error("P2P worklet restart backoff active ({retry_after_ms} ms)")]
    Backoff { retry_after_ms: u64 },
    #[error("P2P transport error: {message}")]
    Failed { message: String },
}

/// Platform host for the Bare Kit worklet (`BareKitP2pTransport` on macOS/Android; fake in tests).
#[uniffi::export(with_foreign)]
pub trait P2pTransport: Send + Sync {
    /// Register the core's inbound sink so the platform can deliver raw Bare.IPC bytes, writable
    /// signals, and exit events.
    fn attach_sink(&self, sink: Arc<P2pInboundSink>);
    /// Non-blocking enqueue of raw framed IPC bytes to the running worklet of `generation`.
    /// Must NEVER block; returns `P2pTransportError::Backpressure` when the bounded queue is full
    /// and notifies `P2pInboundSink::on_ipc_writable(generation)` when space becomes available.
    fn send_ipc(&self, generation: u64, data: Vec<u8>) -> std::result::Result<(), P2pTransportError>;
    /// Ensure a worklet is running and return its generation. Must NOT call `Thread.sleep` for
    /// crash backoff; return `P2pTransportError::Backoff { retry_after_ms }` so the core sleeps
    /// asynchronously under the caller's timeout and cancellation.
    fn ensure_started(&self) -> std::result::Result<u64, P2pTransportError>;
    /// Terminate `generation` if it is still the active worklet (e.g. after framing error,
    /// `fatal` frame, or protocol-version mismatch) so the next `ensure_started` spawns a fresh one.
    /// Must be non-blocking (may be invoked from the IPC reader thread).
    fn terminate(&self, generation: u64);
    /// Suspend the worklet runtime (called after the core requests `dht.suspend()`).
    fn suspend(&self);
    /// Resume the worklet runtime (called before the core requests `dht.resume()`).
    fn resume(&self);
    /// Terminate the worklet on app shutdown.
    fn shutdown(&self);
}

/// Typed P2P dial error taxonomy exported over UniFFI (N8 / N9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum P2pDialErrorKind {
    /// DHT lookup found no peer (server offline, invite expired/revoked, or UDP blocked).
    PeerNotFound,
    /// Peer found on DHT, but Noise/UDX connection failed or was rejected (unpaired OR network/NAT).
    PeerConnectionFailed,
    /// Local HyperDHT random-punch rate limit / cooldown aborted the punch attempt (mobile CGNAT).
    HolepunchAborted,
    /// Holepunch probe timed out before completing NAT traversal.
    HolepunchTimeout,
    /// NAT traversal could not be established (relay/firewall/peer cannot holepunch).
    HolepunchFailed,
    /// Both client and server are behind randomized/symmetric NATs without a relay.
    DoubleRandomizedNats,
    /// Remote server's random-punch throttle asked the client to retry later (`ERROR.TRY_LATER`).
    PeerBusy,
    /// Dial or handshake timed out.
    Timeout,
    /// Worklet or DHT temporarily unavailable.
    DhtUnavailable,
    /// P2P runtime is intentionally suspended (app backgrounded/asleep); caller should wait for resume.
    Suspended,
    /// Fatal local configuration or missing/unreadable device key.
    Fatal,
}

#[derive(Debug, Clone)]
pub struct P2pDialError {
    pub kind: P2pDialErrorKind,
    pub message: String,
    pub raw_code: Option<String>,
    pub retry_after_ms: Option<u64>,
}

impl P2pDialError {
    pub fn new(kind: P2pDialErrorKind, message: impl Into<String>, raw_code: Option<&str>) -> Self {
        Self {
            kind,
            message: message.into(),
            raw_code: raw_code.map(str::to_owned),
            retry_after_ms: None,
        }
    }

    pub fn with_retry_after(mut self, ms: Option<u64>) -> Self {
        self.retry_after_ms = ms.filter(|&v| v > 0).map(|v| v.min(60_000));
        self
    }

    pub fn suspended() -> Self {
        Self::new(P2pDialErrorKind::Suspended, "P2P runtime is suspended.", Some("SUSPENDED"))
    }

    pub fn from_worklet_code(code: &str, detail: &str, for_invite: bool) -> Self {
        let (kind, message) = match code {
            "PEER_NOT_FOUND" => (
                P2pDialErrorKind::PeerNotFound,
                if for_invite {
                    "Invite not reachable — it may have expired or been revoked, or the server may be offline or UDP may be blocked.".into()
                } else {
                    "Server not reachable over P2P — it may be offline or UDP may be blocked.".into()
                },
            ),
            "PEER_CONNECTION_FAILED" => (
                P2pDialErrorKind::PeerConnectionFailed,
                if for_invite {
                    "Could not connect to the invite listener — the invite may have expired or been revoked, or the network cannot connect.".into()
                } else {
                    "Could not connect to server over P2P — this device may not be paired, or the network cannot connect.".into()
                },
            ),
            "HOLEPUNCH_ABORTED" => (
                P2pDialErrorKind::HolepunchAborted,
                if for_invite {
                    "Mobile network NAT traversal was rate-limited — wait a moment and try again.".into()
                } else {
                    "Mobile network NAT traversal is temporarily busy — wait a moment and try again.".into()
                },
            ),
            "HOLEPUNCH_PROBE_TIMEOUT" => (
                P2pDialErrorKind::HolepunchTimeout,
                if for_invite {
                    "Timed out traversing the network to reach the invite — check mobile data or Wi-Fi and try again.".into()
                } else {
                    "Timed out traversing the network over P2P — check your network and try again.".into()
                },
            ),
            "PEER_BUSY" => (
                P2pDialErrorKind::PeerBusy,
                if for_invite {
                    "Server is busy handling another P2P connection — wait a moment and try again.".into()
                } else {
                    "Server is temporarily busy handling another P2P connection — wait a moment and try again.".into()
                },
            ),
            "HOLEPUNCH_DOUBLE_RANDOMIZED_NATS" => (
                P2pDialErrorKind::DoubleRandomizedNats,
                if for_invite {
                    "Both networks use strict NAT (double-randomized NAT) — direct P2P cannot punch through without Wi-Fi or a relay.".into()
                } else {
                    "Both networks use strict NAT (double-randomized NAT) — direct P2P cannot punch through right now.".into()
                },
            ),
            "HOLEPUNCH_FAILED" => (
                P2pDialErrorKind::HolepunchFailed,
                if for_invite {
                    "Could not punch through the network NAT to reach the invite — try another network or check UDP.".into()
                } else {
                    "Could not punch through the network NAT to reach the server over P2P.".into()
                },
            ),
            "SERVER_INCOMPATIBLE" => (
                P2pDialErrorKind::PeerConnectionFailed,
                "Server P2P protocol version is incompatible — update the server or app.".into(),
            ),
            "TIMEOUT" => (
                P2pDialErrorKind::Timeout,
                if for_invite {
                    "Timed out reaching the invite — it may have expired, or the network/UDP may be blocked.".into()
                } else {
                    "Timed out connecting to server over P2P — check your network or whether UDP is blocked.".into()
                },
            ),
            "SUSPENDED" => return Self::suspended(),
            "DHT_UNAVAILABLE" | "BUFFER_LIMIT" => (
                P2pDialErrorKind::DhtUnavailable,
                if detail.is_empty() {
                    "P2P network is temporarily unavailable.".into()
                } else {
                    format!("P2P network unavailable: {detail}")
                },
            ),
            "INVALID_ARGS" => (
                P2pDialErrorKind::Fatal,
                if detail.is_empty() {
                    "Invalid P2P connection parameters.".into()
                } else {
                    format!("Invalid P2P parameters: {detail}")
                },
            ),
            _ => (
                P2pDialErrorKind::DhtUnavailable,
                if detail.is_empty() {
                    format!("P2P connection failed ({code}).")
                } else {
                    format!("P2P connection failed: {detail}")
                },
            ),
        };
        Self::new(kind, message, Some(code))
    }

    pub fn into_hermes_error(self) -> HermesError {
        match self.kind {
            P2pDialErrorKind::Fatal => HermesError::InvalidConfig { message: self.message },
            kind => HermesError::P2p { kind, message: self.message },
        }
    }

    /// Real remaining restriction reported by the worklet (`open_error.retry_after_ms`), if any.
    pub fn min_reconnect_delay_ms(&self) -> Option<u64> {
        self.retry_after_ms.filter(|&ms| ms > 0)
    }

    /// Whether repeated failures of this kind indicate persistent rejection (revoked/unpaired).
    pub fn should_slow_reconnect(&self) -> bool {
        matches!(self.kind, P2pDialErrorKind::PeerConnectionFailed)
    }

    pub fn is_fatal(&self) -> bool {
        matches!(self.kind, P2pDialErrorKind::Fatal)
    }

    pub fn is_suspended(&self) -> bool {
        matches!(self.kind, P2pDialErrorKind::Suspended)
    }

    pub fn kind_token(&self) -> &'static str {
        match self.kind {
            P2pDialErrorKind::PeerNotFound => "peer_not_found",
            P2pDialErrorKind::PeerConnectionFailed => "peer_connection_failed",
            P2pDialErrorKind::HolepunchAborted => "holepunch_aborted",
            P2pDialErrorKind::HolepunchTimeout => "holepunch_timeout",
            P2pDialErrorKind::HolepunchFailed => "holepunch_failed",
            P2pDialErrorKind::DoubleRandomizedNats => "double_randomized_nats",
            P2pDialErrorKind::PeerBusy => "peer_busy",
            P2pDialErrorKind::Timeout => "timeout",
            P2pDialErrorKind::DhtUnavailable => "dht_unavailable",
            P2pDialErrorKind::Suspended => "suspended",
            P2pDialErrorKind::Fatal => "fatal",
        }
    }
}

/// Caller reason for closing a gateway's P2P streams/anchor (recorded in both Rust and worklet rings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseGatewayReason {
    Reconnect,
    ScopeChange,
    DialFailed,
    Disconnect,
    Paused,
    AutoReconnectOff,
    FatalReconnect,
    EndpointClose,
    Other,
}

impl CloseGatewayReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reconnect => "reconnect",
            Self::ScopeChange => "scope_change",
            Self::DialFailed => "dial_failed",
            Self::Disconnect => "disconnect",
            Self::Paused => "paused",
            Self::AutoReconnectOff => "auto_reconnect_off",
            Self::FatalReconnect => "fatal_reconnect",
            Self::EndpointClose => "endpoint_close",
            Self::Other => "other",
        }
    }
}

/// Fixed stream-kind enum recorded on `stream_open_start` for diagnostic correlation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P2pStreamKind {
    Http,
    Ws,
    Invite,
    Forward,
    Other,
}

impl P2pStreamKind {
    pub const fn as_token(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Ws => "ws",
            Self::Invite => "invite",
            Self::Forward => "forward",
            Self::Other => "other",
        }
    }
}

/// Compile-time allowlisted value types for the Rust core diagnostics session ring.
/// Arbitrary strings, URLs, secrets, and raw exception messages cannot be passed.
#[derive(Debug, Clone)]
pub(crate) enum DiagVal {
    Token(&'static str),
    U64(u64),
    Bool(bool),
}

impl From<&'static str> for DiagVal {
    fn from(v: &'static str) -> Self { Self::Token(v) }
}
impl From<u64> for DiagVal {
    fn from(v: u64) -> Self { Self::U64(v) }
}
impl From<bool> for DiagVal {
    fn from(v: bool) -> Self { Self::Bool(v) }
}

macro_rules! core_log {
    ($hub:expr, $gw:expr, $ev:literal $(, $k:literal => $v:expr)* $(,)?) => {
        $hub.log_core_event($gw, $ev, &[$(($k, $crate::p2p::transport::DiagVal::from($v))),*])
    };
}
pub(crate) use core_log;

const CORE_DIAG_RING_CAP: usize = 2_000;
const WORKLET_EXPORT_MAX_EVENTS: usize = 1_000;
const WORKLET_EXPORT_MAX_PAGES: usize = 24;

struct CoreDiagRing {
    started_at: Instant,
    entries: VecDeque<String>,
    dropped: u64,
}

impl CoreDiagRing {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            entries: VecDeque::with_capacity(256),
            dropped: 0,
        }
    }

    fn push(&mut self, gateway_id: Option<&str>, event: &'static str, fields: &[(&'static str, DiagVal)]) {
        let ts = crate::client::iso_utc_now();
        let mono_ms = self.started_at.elapsed().as_millis() as u64;
        let gw = gateway_id.map(diag_gw_prefix).unwrap_or_default();
        let mut line = String::with_capacity(96);
        let _ = write!(line, "{ts} +{mono_ms}ms [core]");
        if !gw.is_empty() {
            let _ = write!(line, " [{gw}]");
        }
        let _ = write!(line, " {event}");
        for (k, v) in fields {
            match v {
                DiagVal::Token(t) => { let _ = write!(line, " {k}={t}"); }
                DiagVal::U64(n) => { let _ = write!(line, " {k}={n}"); }
                DiagVal::Bool(b) => { let _ = write!(line, " {k}={b}"); }
            }
        }
        if self.entries.len() >= CORE_DIAG_RING_CAP {
            self.entries.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.entries.push_back(line);
    }

    fn snapshot(&self) -> (Vec<String>, u64) {
        (self.entries.iter().cloned().collect(), self.dropped)
    }
}

fn diag_token(raw: &str, max_len: usize, uppercase: bool) -> String {
    raw.trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || (!uppercase && *c == '-'))
        .map(|c| if uppercase { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() })
        .take(max_len)
        .collect()
}

/// Strictly validate an 8-hex gateway alias (`^[0-9a-fA-F]{8}(?:-|$)`), rejecting arbitrary tokens/IPs/keys.
fn diag_gw_prefix(raw: &str) -> String {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() >= 8 && b[..8].iter().all(u8::is_ascii_hexdigit) && (b.len() == 8 || b[8] == b'-') {
        s[..8].to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// Strictly validate `<platform>[ _]<major>.<minor>[.<patch>][-(rc|beta|alpha|dev)[.<num>]][ (<build>)]`.
fn sanitize_app_version(raw: &str) -> String {
    let digits = |s: &str, max: usize| (1..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = raw.trim().split([' ', '_']).filter(|s| !s.is_empty()).collect();
    if !(2..=3).contains(&parts.len()) {
        return "unknown".to_owned();
    }
    let plat_low = parts[0].to_ascii_lowercase();
    let Some(&plat) = ["ios", "android", "macos", "linux", "windows"].iter().find(|&&p| p == plat_low) else {
        return "unknown".to_owned();
    };
    let (ver, pre_opt) = parts[1].split_once('-').map_or((parts[1], None), |(v, p)| (v, Some(p)));
    let nums: Vec<&str> = ver.split('.').collect();
    if !(2..=3).contains(&nums.len()) || !nums.iter().all(|n| digits(n, 5)) {
        return "unknown".to_owned();
    }
    let mut out = format!("{plat}/{ver}");
    if let Some(pre) = pre_opt {
        let low = pre.to_ascii_lowercase();
        let (tag, num) = low.split_once('.').map_or((low.as_str(), None), |(t, s)| (t, Some(s)));
        if !matches!(tag, "rc" | "beta" | "alpha" | "dev") || num.is_some_and(|s| !digits(s, 4)) {
            return "unknown".to_owned();
        }
        let _ = write!(out, "-{tag}");
        if let Some(s) = num { let _ = write!(out, ".{s}"); }
    }
    if let Some(b) = parts.get(2) {
        let Some(inner) = b.strip_prefix('(').and_then(|s| s.strip_suffix(')')).filter(|s| digits(s, 8)) else {
            return "unknown".to_owned();
        };
        let _ = write!(out, "({inner})");
    }
    out
}

const DIAG_LOWER_TOKENS: &[&str] = &[
    // events
    "worklet_start", "hooks_disabled", "suspend", "resume", "gateway_close",
    "dial_ok", "dial_retry", "dial_error", "route_reuse_try", "route_reuse_fail",
    "route_publish", "route_evict", "single_flight_join", "keepalive_open",
    "keepalive_close", "keepalive_watchdog", "keepalive_unsupported",
    // phases & states
    "init", "bootstrap", "connect", "retry_route", "single_flight", "holepunch", "random_punch",
    "open", "http_status", "streaming", "route", "lifecycle",
    "idle", "dialing", "stale", "unsupported", "suspended", "active", "unknown",
    // nat & abort causes
    "consistent", "random", "queue_contention", "focused_priority", "local_cooldown",
    "dht_cooldown", "remote_busy", "probe_timeout", "other",
    // close/evict/lifecycle reasons
    "reconnect", "scope_change", "dial_failed", "disconnect", "paused", "auto_reconnect_off",
    "fatal_reconnect", "endpoint_close", "unspecified", "reuse_fail", "heartbeat_timeout",
    "stream_error", "socket_closed", "fresh", "replaced", "non_pooled_route",
    "route_changed", "ipc", "native", "hooks_unavailable",
    "network_changed", "liveness_failed",
];

const DIAG_ERROR_CODES: &[&str] = &[
    "TIMEOUT", "REQUEST_TIMEOUT", "REQUEST_DESTROYED", "IO_SUSPENDED", "SUSPENDED",
    "HOLEPUNCH_ABORTED", "HOLEPUNCH_PROBE_TIMEOUT", "HOLEPUNCH_FAILED",
    "HOLEPUNCH_DOUBLE_RANDOMIZED_NATS", "HOLEPUNCH_INVALID", "BAD_HOLEPUNCH_REPLY",
    "CANNOT_HOLEPUNCH", "REMOTE_NOT_HOLEPUNCHING", "REMOTE_NOT_HOLEPUNCHABLE",
    "RELAY_ABORTED", "PEER_BUSY", "PEER_NOT_FOUND", "NO_PEERS", "PEER_CONNECTION_FAILED",
    "REMOTE_ABORTED", "HANDSHAKE_UNFINISHED", "HANDSHAKE_INVALID", "BAD_HANDSHAKE_REPLY",
    "STREAM_NOT_CONNECTED", "ECONNRESET", "ECONNREFUSED", "EHOSTUNREACH", "ENETUNREACH",
    "ETIMEDOUT", "NODE_DESTROYED", "SERVER_INCOMPATIBLE", "DHT_UNAVAILABLE", "BUFFER_LIMIT",
    "INVALID_ARGS", "GATEWAY_CLOSED", "REPLACED", "ROUTE_EVICTED", "HEARTBEAT_TIMEOUT",
    "EOF", "CLOSED", "NO_HEARTBEAT", "BAD_HTTP_RESPONSE", "SOCKET_CLOSED",
    "WORKLET_CLOSED", "UNKNOWN",
];

fn allowlist_token(raw: &str) -> Option<&'static str> {
    let tok = diag_token(raw, 32, false);
    DIAG_LOWER_TOKENS.iter().copied().find(|&t| t == tok)
}

fn allowlist_error_code(raw: &str) -> Option<String> {
    let tok = diag_token(raw, 36, true);
    if tok.is_empty() {
        return None;
    }
    if DIAG_ERROR_CODES.contains(&tok.as_str())
        || (tok.len() == 8 && tok.starts_with("HTTP_") && tok.as_bytes()[5..8].iter().all(u8::is_ascii_digit))
    {
        return Some(tok);
    }
    Some("OTHER_ERR".to_owned())
}

fn diag_ts(raw: &str) -> &str {
    let b = raw.as_bytes();
    let digits = |s: &[u8]| s.iter().all(u8::is_ascii_digit);
    let valid_base = b.len() >= 20
        && digits(&b[0..4]) && b[4] == b'-'
        && digits(&b[5..7]) && b[7] == b'-'
        && digits(&b[8..10]) && b[10] == b'T'
        && digits(&b[11..13]) && b[13] == b':'
        && digits(&b[14..16]) && b[16] == b':'
        && digits(&b[17..19]);
    let valid_tail = valid_base && match b.len() {
        20 => b[19] == b'Z',
        22..=24 => b[19] == b'.' && b[b.len() - 1] == b'Z' && digits(&b[20..b.len() - 1]),
        _ => false,
    };
    if valid_tail { raw } else { "?" }
}

fn fmt_opt_bool(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "true",
        Some(false) => "false",
        None => "unknown",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkletDiagState {
    Running,
    Stopped,
    Timeout,
}

fn format_worklet_event_line(obj: &serde_json::Map<String, Value>, include_mono: bool) -> String {
    let str_f = |k| obj.get(k).and_then(Value::as_str);
    let u64_f = |k| obj.get(k).and_then(Value::as_u64);
    let bool_f = |k| obj.get(k).and_then(Value::as_bool);
    let ts = str_f("ts").map(diag_ts).unwrap_or("?");
    let ev_gw = str_f("gateway_prefix").map(diag_gw_prefix).unwrap_or_default();
    let ev = str_f("event").and_then(allowlist_token).unwrap_or("unknown");
    let phase = str_f("phase").and_then(allowlist_token).unwrap_or("init");
    let mut line = String::with_capacity(128);
    if let Some(mono) = include_mono.then(|| u64_f("mono_ms")).flatten() {
        let _ = write!(line, "{ts} +{mono}ms [{ev_gw}] {ev} phase={phase}");
    } else {
        let _ = write!(line, "{ts} [{ev_gw}] {ev} phase={phase}");
    }
    if let Some(sid) = u64_f("sid").filter(|&n| n > 0) { let _ = write!(line, " sid={sid}"); }
    if let Some(code) = str_f("error_code").and_then(allowlist_error_code) { let _ = write!(line, " err={code}"); }
    if let Some(cause) = str_f("abort_cause").and_then(allowlist_token) { let _ = write!(line, " cause={cause}"); }
    if let Some(owner) = str_f("queue_owner").map(diag_gw_prefix).filter(|s| !s.is_empty()) { let _ = write!(line, " qowner={owner}"); }
    if let Some(qwait) = u64_f("queue_wait_ms").filter(|&n| n > 0) { let _ = write!(line, " qwait={qwait}ms"); }
    if let Some(bwait) = u64_f("boot_wait_ms") { let _ = write!(line, " boot_wait_ms={bwait}"); }
    if let Some(rdelay) = u64_f("retry_delay_ms") { let _ = write!(line, " retry={rdelay}ms"); }
    if let Some(reason) = str_f("reason").and_then(allowlist_token) { let _ = write!(line, " reason={reason}"); }
    if let Some(reused) = bool_f("reused_route") { let _ = write!(line, " reused={reused}"); }
    if let Some(rgen) = u64_f("route_gen") { let _ = write!(line, " rgen={rgen}"); }
    if let Some(focused) = bool_f("focused") { let _ = write!(line, " focused={focused}"); }
    if let Some(hb_age) = u64_f("hb_age_ms") { let _ = write!(line, " hb_age={hb_age}ms"); }
    if let Some(count) = u64_f("count").filter(|&n| n > 1) { let _ = write!(line, " x{count}"); }
    let _ = write!(line, " nat=rand:{},fw:{}", fmt_opt_bool(bool_f("randomized")), fmt_opt_bool(bool_f("firewalled")));
    if let Some(lnat) = str_f("local_nat").and_then(allowlist_token) { let _ = write!(line, " lnat={lnat}"); }
    if let Some(rnat) = str_f("remote_nat").and_then(allowlist_token) { let _ = write!(line, " rnat={rnat}"); }
    let _ = write!(line, " dur={}ms", u64_f("duration_ms").unwrap_or(0));
    line
}

/// Format a worklet diagnostics payload into a single allowlist-sanitized plain-text report.
/// Identifies the gateway only by its short ID prefix (never names, keys, seeds, or addresses).
fn format_diagnostics_report(
    gateway_id: &str,
    msg: Option<&Value>,
    worklet_state: WorkletDiagState,
    suspended: bool,
) -> String {
    let gw = diag_gw_prefix(gateway_id);
    let mut lines = Vec::new();
    lines.push(if gw.is_empty() {
        "Hermes P2P Diagnostics".to_owned()
    } else {
        format!("Hermes P2P Diagnostics [{gw}]")
    });
    let dht = msg.and_then(|m| m.get("dht"));
    let rand = fmt_opt_bool(dht.and_then(|d| d.get("randomized")).and_then(Value::as_bool));
    let fw = fmt_opt_bool(dht.and_then(|d| d.get("firewalled")).and_then(Value::as_bool));
    let (worklet_str, default_ka) = match worklet_state {
        WorkletDiagState::Running => ("running", "idle"),
        WorkletDiagState::Stopped => ("stopped", "idle"),
        WorkletDiagState::Timeout => ("timeout", "unknown"),
    };
    let ka = if suspended {
        "suspended"
    } else {
        msg.and_then(|m| m.get("keepalive_state"))
            .and_then(Value::as_str)
            .and_then(allowlist_token)
            .unwrap_or(default_ka)
    };
    let events: Vec<&serde_json::Map<String, Value>> = msg
        .and_then(|m| m.get("events"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().take(100).filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let mut summary = format!(
        "worklet={worklet_str} nat=randomized:{rand},firewalled:{fw} keepalive={ka}"
    );
    if let Some(hb_age) = msg.and_then(|m| m.get("heartbeat_age_ms")).and_then(Value::as_u64) {
        let _ = write!(summary, " hb_age={hb_age}ms");
    }
    if let Some(rgen) = msg.and_then(|m| m.get("route_gen")).and_then(Value::as_u64) {
        let _ = write!(summary, " rgen={rgen}");
    }
    let _ = write!(summary, " events={}", events.len());
    lines.push(summary);
    if events.is_empty() {
        lines.push(if worklet_state == WorkletDiagState::Timeout {
            "Diagnostics request timed out.".to_owned()
        } else {
            "No dial events recorded yet.".to_owned()
        });
    } else {
        for obj in events {
            lines.push(format_worklet_event_line(obj, false));
        }
    }
    lines.join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesiredLifecycle {
    Active,
    Suspended,
}

struct PendingOpen {
    stream_id: u32,
    gateway_id: String,
    for_invite: bool,
    tx: oneshot::Sender<std::result::Result<(), P2pDialError>>,
}

struct StreamInner {
    inbound: VecDeque<u8>,
    read_eof: bool,
    write_eof_sent: bool,
    reset_error: Option<String>,
    read_waker: Option<Waker>,
    write_waker: Option<Waker>,
    send_window: u32,
    /// Remaining inbound credit granted to the worklet for this stream. Inbound `DATA` exceeding
    /// this budget resets the stream to prevent unbounded host memory growth.
    granted_rx_credit: u32,
    unacked_read: u32,
    closed: bool,
}

struct StreamShared {
    transport_epoch: u64,
    generation: u64,
    stream_id: u32,
    gateway_id: String,
    inner: Mutex<StreamInner>,
}

impl StreamShared {
    fn new(transport_epoch: u64, generation: u64, stream_id: u32, gateway_id: String) -> Arc<Self> {
        Arc::new(Self {
            transport_epoch,
            generation,
            stream_id,
            gateway_id,
            inner: Mutex::new(StreamInner {
                inbound: VecDeque::new(),
                read_eof: false,
                write_eof_sent: false,
                reset_error: None,
                read_waker: None,
                write_waker: None,
                send_window: INITIAL_STREAM_WINDOW,
                granted_rx_credit: INITIAL_STREAM_WINDOW,
                unacked_read: 0,
                closed: false,
            }),
        })
    }

    /// Append inbound stream bytes, rejecting any payload exceeding granted receive credit.
    /// Returns `Err(())` when the worklet violated the stream receive window (caller must reset).
    fn push_data(&self, bytes: &[u8]) -> std::result::Result<(), ()> {
        let (r_waker, w_waker, violated) = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed || st.read_eof || st.reset_error.is_some() {
                return Ok(());
            }
            if bytes.len() > st.granted_rx_credit as usize {
                st.reset_error = Some("P2P peer exceeded granted receive window".into());
                st.closed = true;
                (st.read_waker.take(), st.write_waker.take(), true)
            } else {
                st.granted_rx_credit -= bytes.len() as u32;
                st.inbound.extend(bytes);
                (st.read_waker.take(), None, false)
            }
        };
        if let Some(w) = r_waker {
            w.wake();
        }
        if let Some(w) = w_waker {
            w.wake();
        }
        if violated {
            Err(())
        } else {
            Ok(())
        }
    }

    fn mark_read_eof(&self) {
        let waker = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.read_eof = true;
            st.read_waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn add_send_window(&self, delta: u32) {
        let waker = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.send_window = st.send_window.saturating_add(delta);
            st.write_waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn reset(&self, reason: String) {
        let (r, w) = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.reset_error.is_none() {
                st.reset_error = Some(reason);
            }
            st.closed = true;
            (st.read_waker.take(), st.write_waker.take())
        };
        if let Some(w) = r {
            w.wake();
        }
        if let Some(w) = w {
            w.wake();
        }
    }
}

struct OutboundFrame {
    bytes: Vec<u8>,
    /// `Some(stream_id)` for stream `DATA`/`EOF` frames; `None` for control / `WINDOW_UPDATE` / `RESET`.
    stream_id: Option<u32>,
}

/// Unified hub-owned outbound queue for one worklet generation.
///
/// Invariants:
/// - Every frame toward the worklet (`DATA`, `EOF`, `WINDOW_UPDATE`, `RESET`, `CONTROL`) passes
///   through `frames` in strict FIFO order.
/// - Exactly one drainer thread (`draining == true`) calls `transport.send_ipc` at a time,
///   tracking `in_flight_stream` so `poll_flush`/`poll_shutdown` never resolve while a frame is
///   still in flight (I2).
/// - Any `on_ipc_writable` arriving while `draining == true` sets `writable_seen = true` so the
///   active drainer retries before exiting instead of stranding queued frames.
/// - Every task waiting for outbound capacity, drain progress, or stream termination registers with
///   explicit ownership in `stream_waiters` (by `stream_id`) or `open_waiters` (by `req_id` with
///   `gateway_id` + `stream_id`), and is woken on drain progress, `on_ipc_writable`, `RESET`,
///   gateway close, suspend, generation death, or terminate (I3).
#[derive(Default)]
struct OutboundQueue {
    frames: VecDeque<OutboundFrame>,
    stream_frames: usize,
    in_flight_stream: Option<u32>,
    draining: bool,
    writable_seen: bool,
    backpressured: bool,
    stream_waiters: HashMap<u32, Waker>,
    open_waiters: HashMap<u64, OpenCapacityWaiter>,
}

struct OpenCapacityWaiter {
    gateway_id: String,
    #[allow(dead_code)]
    stream_id: u32,
    waker: Waker,
}

struct ReadyWaiter {
    gateway_id: String,
    tx: oneshot::Sender<std::result::Result<(), P2pDialError>>,
}

struct LifecycleAckWaiter {
    generation: u64,
    req_id: u64,
    tx: oneshot::Sender<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleAckOutcome {
    Acked,
    GenClosed,
    Superseded,
    TimedOut,
}

impl OutboundQueue {
    fn can_accept_stream_frame(&self) -> bool {
        !self.backpressured
            && self.stream_frames < OUTBOUND_STREAM_CAP
            && self.frames.len() < OUTBOUND_CONTROL_CAP
    }

    fn has_stream_frames(&self, stream_id: u32) -> bool {
        self.in_flight_stream == Some(stream_id)
            || self.frames.iter().any(|f| f.stream_id == Some(stream_id))
    }

    fn take_all_waiters(&mut self) -> Vec<Waker> {
        let mut out = Vec::with_capacity(self.stream_waiters.len() + self.open_waiters.len());
        out.extend(self.stream_waiters.drain().map(|(_, w)| w));
        out.extend(self.open_waiters.drain().map(|(_, w)| w.waker));
        out
    }

    fn take_open_waiters_for_gateway(&mut self, gateway_id: &str) -> Vec<Waker> {
        let keys: Vec<u64> = self
            .open_waiters
            .iter()
            .filter(|(_, w)| w.gateway_id == gateway_id)
            .map(|(k, _)| *k)
            .collect();
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            if let Some(w) = self.open_waiters.remove(&k) {
                out.push(w.waker);
            }
        }
        out
    }

    fn take_all_open_waiters(&mut self) -> Vec<Waker> {
        self.open_waiters.drain().map(|(_, w)| w.waker).collect()
    }
}

struct HubState {
    latest_generation: u64,
    last_logged_started_gen: u64,
    ready_generations: HashSet<u64>,
    dead_generations: HashMap<u64, P2pDialError>,
    /// Open operations currently in startup / backoff / waiting for applied Active (I3).
    startup_waiters: HashMap<u64, ReadyWaiter>,
    ready_waiters: HashMap<u64, Vec<ReadyWaiter>>,
    /// Per-gateway monotonic close counter bumped by `close_gateway_streams` (I3).
    gateway_close_epoch: HashMap<String, u64>,
    /// Monotonic shutdown counter bumped by `clear_transport` (Item 4).
    shutdown_epoch: u64,
    /// Monotonic transport installation counter isolating retired sinks, startup callbacks, and
    /// streams across `clear_transport()` / `set_transport()` cycles (Delta-2 Item 3).
    transport_epoch: u64,
    decoders: HashMap<u64, FrameDecoder>,
    next_stream_id: u32,
    next_req_id: u64,
    pending_opens: HashMap<(u64, u64), PendingOpen>,
    streams: HashMap<(u64, u32), Arc<StreamShared>>,
    diagnostics_waiters: HashMap<(u64, u64), oneshot::Sender<Value>>,
    suspend_waiters: Vec<LifecycleAckWaiter>,
    resume_waiters: Vec<LifecycleAckWaiter>,
    desired_lifecycle: DesiredLifecycle,
    applied_lifecycle: DesiredLifecycle,
    lifecycle_seq: u64,
    /// Generations that were sent IPC `{"op":"suspend"}` and not yet sent `{"op":"resume"}` (I1).
    ipc_suspended_gens: HashSet<u64>,
    /// Last `(lifecycle_seq, latest_generation)` for which native `t.suspend()` was applied (I1).
    transport_suspended_for: Option<(u64, u64)>,
    /// Tokio runtime handle captured from async callers so sync `ready` callbacks can schedule
    /// lifecycle reconciliation under the single `lifecycle_lock` (I1).
    rt_handle: Option<tokio::runtime::Handle>,
    outbound: HashMap<u64, OutboundQueue>,
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            latest_generation: 0,
            last_logged_started_gen: 0,
            ready_generations: HashSet::new(),
            dead_generations: HashMap::new(),
            startup_waiters: HashMap::new(),
            ready_waiters: HashMap::new(),
            gateway_close_epoch: HashMap::new(),
            shutdown_epoch: 0,
            transport_epoch: 0,
            decoders: HashMap::new(),
            next_stream_id: 1,
            next_req_id: 1,
            pending_opens: HashMap::new(),
            streams: HashMap::new(),
            diagnostics_waiters: HashMap::new(),
            suspend_waiters: Vec::new(),
            resume_waiters: Vec::new(),
            desired_lifecycle: DesiredLifecycle::Active,
            applied_lifecycle: DesiredLifecycle::Active,
            lifecycle_seq: 0,
            ipc_suspended_gens: HashSet::new(),
            transport_suspended_for: None,
            rt_handle: None,
            outbound: HashMap::new(),
        }
    }
}

impl HubState {
    fn alloc_stream_id(&mut self, generation: u64) -> u32 {
        for _ in 0..u32::MAX {
            let id = self.next_stream_id;
            self.next_stream_id = self.next_stream_id.wrapping_add(1);
            if self.next_stream_id == 0 {
                self.next_stream_id = 1;
            }
            if id != 0 && !self.streams.contains_key(&(generation, id)) {
                return id;
            }
        }
        1
    }

    fn alloc_req_id(&mut self) -> u64 {
        let id = self.next_req_id;
        self.next_req_id = self.next_req_id.wrapping_add(1).max(1);
        id
    }

    fn remove_stream_waiter(&mut self, generation: u64, stream_id: u32) -> Option<Waker> {
        self.outbound
            .get_mut(&generation)
            .and_then(|q| q.stream_waiters.remove(&stream_id))
    }

    fn remove_open_waiter(&mut self, generation: u64, req_id: u64) -> Option<Waker> {
        self.outbound
            .get_mut(&generation)
            .and_then(|q| q.open_waiters.remove(&req_id))
            .map(|w| w.waker)
    }

    fn capture_rt_handle(&mut self) {
        if self.rt_handle.is_none() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                self.rt_handle = Some(handle);
            }
        }
    }

    fn gateway_epoch(&self, gateway_id: &str) -> u64 {
        self.gateway_close_epoch.get(gateway_id).copied().unwrap_or(0)
    }

    fn check_open_still_allowed(
        &self,
        gateway_id: &str,
        gw_epoch: u64,
        shut_epoch: u64,
        transport_epoch: u64,
    ) -> std::result::Result<(), P2pDialError> {
        if self.shutdown_epoch != shut_epoch || self.transport_epoch != transport_epoch {
            return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P transport shut down.", Some("TRANSPORT_SHUTDOWN")));
        }
        if self.gateway_epoch(gateway_id) != gw_epoch {
            return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED")));
        }
        if self.desired_lifecycle == DesiredLifecycle::Suspended {
            return Err(P2pDialError::suspended());
        }
        Ok(())
    }

    fn take_suspend_waiters_for_gen(&mut self, generation: u64) -> Vec<oneshot::Sender<bool>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.suspend_waiters.len() {
            if self.suspend_waiters[i].generation == generation {
                out.push(self.suspend_waiters.swap_remove(i).tx);
            } else {
                i += 1;
            }
        }
        out
    }

    fn take_resume_waiters_for_gen(&mut self, generation: u64) -> Vec<oneshot::Sender<bool>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.resume_waiters.len() {
            if self.resume_waiters[i].generation == generation {
                out.push(self.resume_waiters.swap_remove(i).tx);
            } else {
                i += 1;
            }
        }
        out
    }

    fn take_suspend_waiter(&mut self, generation: u64, req_id: u64) -> Option<oneshot::Sender<bool>> {
        let pos = self
            .suspend_waiters
            .iter()
            .position(|w| w.generation == generation && w.req_id == req_id)?;
        Some(self.suspend_waiters.swap_remove(pos).tx)
    }

    fn take_resume_waiter(&mut self, generation: u64, req_id: u64) -> Option<oneshot::Sender<bool>> {
        let pos = self
            .resume_waiters
            .iter()
            .position(|w| w.generation == generation && w.req_id == req_id)?;
        Some(self.resume_waiters.swap_remove(pos).tx)
    }

    fn take_startup_waiters_for_gateway(&mut self, gateway_id: &str) -> Vec<ReadyWaiter> {
        let keys: Vec<u64> = self
            .startup_waiters
            .iter()
            .filter(|(_, w)| w.gateway_id == gateway_id)
            .map(|(k, _)| *k)
            .collect();
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            if let Some(w) = self.startup_waiters.remove(&k) {
                out.push(w);
            }
        }
        out
    }
}

/// Core-owned inbound sink delivered to the platform's `P2pTransport`.
#[derive(uniffi::Object)]
pub struct P2pInboundSink {
    hub: Arc<P2pHub>,
    transport_epoch: u64,
}

#[uniffi::export]
impl P2pInboundSink {
    /// Deliver raw bytes read from Bare.IPC for `generation`. Stale/dead generations are ignored.
    pub fn on_ipc_bytes(&self, generation: u64, data: Vec<u8>) {
        // Callbacks from a retired transport epoch are ignored in `handle_ipc_bytes`.
        self.hub
            .handle_ipc_bytes(self.transport_epoch, generation, &data);
    }

    /// Notify the core that `generation` exited, crashed, or its IPC closed.
    /// Immediately fences the generation, fails pending opens, and resets all its streams.
    pub fn on_worklet_closed(&self, generation: u64, reason: Option<String>) {
        // Callbacks from a retired transport epoch are ignored in `handle_worklet_closed_for_epoch`.
        self.hub
            .handle_worklet_closed_for_epoch(self.transport_epoch, generation, reason);
    }

    /// Notify the core that the outbound IPC send queue for `generation` has free capacity again.
    /// Flushes queued control frames (`WINDOW_UPDATE`, `RESET`, etc.) and wakes parked writers.
    pub fn on_ipc_writable(&self, generation: u64) {
        // Callbacks from a retired transport epoch are ignored in `handle_ipc_writable`.
        self.hub.handle_ipc_writable(self.transport_epoch, generation);
    }
}

pub(crate) struct InFlightRedeem {
    pub(crate) rx: tokio::sync::watch::Receiver<Option<crate::error::Result<P2pRedeemOutcome>>>,
    pub(crate) pause_token: Arc<Mutex<Option<(String, crate::manager::PauseToken)>>>,
}

/// Process-wide P2P stream hub owned by `HermesClient`.
pub struct P2pHub {
    /// Serializes full `set_transport` / `clear_transport` operations so concurrent calls can
    /// never install a stale-epoch transport or skip shutdown (Delta-3 Item 3).
    install_lock: Mutex<()>,
    transport: RwLock<Option<(u64, Arc<dyn P2pTransport>)>>,
    state: Mutex<HubState>,
    lifecycle_lock: tokio::sync::Mutex<()>,
    lifecycle_changed: Notify,
    pub(crate) in_flight_redeems: Mutex<HashMap<String, InFlightRedeem>>,
    /// Session-scoped core diagnostics ring (2,000 lines), preserved across worklet restarts.
    diag_log: Mutex<CoreDiagRing>,
}

impl P2pHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            install_lock: Mutex::new(()),
            transport: RwLock::new(None),
            state: Mutex::new(HubState::default()),
            lifecycle_lock: tokio::sync::Mutex::new(()),
            lifecycle_changed: Notify::new(),
            in_flight_redeems: Mutex::new(HashMap::new()),
            diag_log: Mutex::new(CoreDiagRing::new()),
        })
    }

    pub(crate) fn log_core_event(
        &self,
        gateway_id: Option<&str>,
        event: &'static str,
        fields: &[(&'static str, DiagVal)],
    ) {
        if let Some(gid) = gateway_id {
            if gid.starts_with("p2p-probe-") {
                return;
            }
        }
        self.diag_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(gateway_id, event, fields);
    }

    /// Install a `P2pTransport` bound to a fresh monotonic `transport_epoch`.
    ///
    /// Serialized against concurrent `set_transport`/`clear_transport` via `install_lock`. If a
    /// transport is already installed, it is retired and shut down first (failing/waking all
    /// waiters and streams) so callbacks and in-flight `ensure_started()` completions from a retired
    /// transport can never poison the replacement transport's generation counter (Delta-2/3 Item 3).
    pub fn set_transport(self: &Arc<Self>, transport: Arc<dyn P2pTransport>) {
        let _install_guard = self.install_lock.lock().unwrap_or_else(|e| e.into_inner());
        let prev = self.transport.write().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((_, old)) = prev {
            self.shutdown_all_generations();
            old.shutdown();
        }
        // Bump `transport_epoch` and reset per-transport generation fences so installing a fresh
        // transport (whose generation counter restarts at 1) is neither pre-fenced nor reachable
        // by retired sinks or in-flight startup callbacks.
        let epoch = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.transport_epoch = st.transport_epoch.wrapping_add(1);
            st.latest_generation = 0;
            st.last_logged_started_gen = 0;
            st.dead_generations.clear();
            st.ready_generations.clear();
            st.ipc_suspended_gens.clear();
            st.transport_suspended_for = None;
            st.decoders.clear();
            st.outbound.clear();
            st.transport_epoch
        };
        let sink = Arc::new(P2pInboundSink {
            hub: self.clone(),
            transport_epoch: epoch,
        });
        transport.attach_sink(sink);
        *self.transport.write().unwrap_or_else(|e| e.into_inner()) = Some((epoch, transport));
    }

    pub fn clear_transport(&self) {
        let _install_guard = self.install_lock.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.transport.write().unwrap_or_else(|e| e.into_inner()).take();
        self.shutdown_all_generations();
        if let Some((_, t)) = old {
            t.shutdown();
        }
    }

    /// Fence all known generations and fail+wake every hub-owned waiter independently of native
    /// exit callbacks (Item 4). Also bumps `transport_epoch` to invalidate retired sinks.
    fn shutdown_all_generations(&self) {
        let err = P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P transport shut down.", Some("TRANSPORT_SHUTDOWN"));
        let (streams, opens, startup_fail, ready_fail, susp, resm, wakers) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown_epoch = st.shutdown_epoch.wrapping_add(1);
            st.transport_epoch = st.transport_epoch.wrapping_add(1);
            let mut gens: HashSet<u64> = HashSet::new();
            for g in 1..=st.latest_generation {
                gens.insert(g);
            }
            gens.extend(st.ready_generations.iter().copied());
            gens.extend(st.ready_waiters.keys().copied());
            gens.extend(st.outbound.keys().copied());
            gens.extend(st.decoders.keys().copied());
            gens.extend(st.streams.keys().map(|(g, _)| *g));
            gens.extend(st.pending_opens.keys().map(|(g, _)| *g));
            for g in gens {
                st.dead_generations.entry(g).or_insert_with(|| err.clone());
            }
            st.ready_generations.clear();
            st.ipc_suspended_gens.clear();
            st.transport_suspended_for = None;
            st.decoders.clear();
            let mut wakers = Vec::new();
            for (_, mut q) in st.outbound.drain() {
                wakers.extend(q.take_all_waiters());
            }
            let streams: Vec<Arc<StreamShared>> = st.streams.drain().map(|(_, s)| s).collect();
            st.diagnostics_waiters.clear();
            let opens: Vec<PendingOpen> = st.pending_opens.drain().map(|(_, p)| p).collect();
            let startup_fail: Vec<ReadyWaiter> = st.startup_waiters.drain().map(|(_, w)| w).collect();
            let ready_fail: Vec<ReadyWaiter> =
                st.ready_waiters.drain().flat_map(|(_, v)| v).collect();
            let susp: Vec<oneshot::Sender<bool>> =
                std::mem::take(&mut st.suspend_waiters).into_iter().map(|w| w.tx).collect();
            let resm: Vec<oneshot::Sender<bool>> =
                std::mem::take(&mut st.resume_waiters).into_iter().map(|w| w.tx).collect();
            (streams, opens, startup_fail, ready_fail, susp, resm, wakers)
        };
        for s in streams {
            s.reset(err.message.clone());
        }
        wake_all(wakers);
        for w in startup_fail {
            let _ = w.tx.send(Err(err.clone()));
        }
        for rw in ready_fail {
            let _ = rw.tx.send(Err(err.clone()));
        }
        for p in opens {
            let _ = p.tx.send(Err(err.clone()));
        }
        for tx in susp {
            let _ = tx.send(false);
        }
        for tx in resm {
            let _ = tx.send(false);
        }
        self.lifecycle_changed.notify_waiters();
    }

    pub fn has_transport(&self) -> bool {
        self.transport.read().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub fn is_suspended(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .desired_lifecycle
            == DesiredLifecycle::Suspended
    }

    /// True only when both desired AND applied lifecycle states are `Active` (I1 / Item 6).
    pub fn is_active_and_applied(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.desired_lifecycle == DesiredLifecycle::Active
            && st.applied_lifecycle == DesiredLifecycle::Active
    }

    /// Wait until both desired AND applied lifecycle states are `Active` (I1).
    /// Guarantees native `transport.resume()` and IPC `"resume"` have actually completed.
    pub async fn wait_until_resumed(&self) {
        loop {
            let notified = self.lifecycle_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let active_and_applied = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.desired_lifecycle == DesiredLifecycle::Active
                    && st.applied_lifecycle == DesiredLifecycle::Active
            };
            if active_and_applied {
                return;
            }
            notified.await;
        }
    }

    fn transport(&self) -> std::result::Result<(u64, Arc<dyn P2pTransport>), P2pDialError> {
        self.transport
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P transport is not initialized in this app.", Some("NO_TRANSPORT")))
    }

    fn terminate_generation(&self, transport_epoch: u64, generation: u64) {
        let wakers = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch {
                return;
            }
            st.outbound
                .remove(&generation)
                .map(|mut q| q.take_all_waiters())
                .unwrap_or_default()
        };
        wake_all(wakers);
        if let Some((epoch, t)) = self.transport.read().unwrap_or_else(|e| e.into_inner()).clone() {
            if epoch == transport_epoch {
                t.terminate(generation);
            }
        }
    }

    /// Mark `generation` dead and issue a fenced `transport.terminate(generation)` (I4), scoped to
    /// `transport_epoch` so retired callbacks can never terminate a replacement transport.
    fn kill_generation(&self, transport_epoch: u64, generation: u64, reason: String) {
        if self.handle_worklet_closed_for_epoch(transport_epoch, generation, Some(reason)) {
            self.terminate_generation(transport_epoch, generation);
        }
    }

    fn kill_generation_with_error(
        &self,
        transport_epoch: u64,
        generation: u64,
        err: P2pDialError,
    ) {
        if self.handle_worklet_closed_with_error(transport_epoch, generation, err) {
            self.terminate_generation(transport_epoch, generation);
        }
    }

    pub fn current_generation(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).latest_generation
    }

    fn send_frame_raw(
        &self,
        transport_epoch: u64,
        generation: u64,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), P2pTransportError> {
        let (epoch, transport) = self
            .transport
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(P2pTransportError::Closed)?;
        if epoch != transport_epoch {
            return Err(P2pTransportError::StaleGeneration);
        }
        transport.send_ipc(generation, bytes)
    }

    /// Single-drainer loop for `generation`: drains `OutboundQueue::frames` in strict FIFO order.
    /// Never holds `self.state` while calling `transport.send_ipc` or waking waiters.
    fn drain_outbound(
        &self,
        transport_epoch: u64,
        generation: u64,
    ) -> std::result::Result<(), P2pTransportError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch
                || st.dead_generations.contains_key(&generation)
            {
                return Err(P2pTransportError::StaleGeneration);
            }
            let Some(q) = st.outbound.get_mut(&generation) else {
                return Ok(());
            };
            if q.draining || q.backpressured || q.frames.is_empty() {
                return Ok(());
            }
            q.draining = true;
            q.writable_seen = false;
        }

        loop {
            let next = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.transport_epoch != transport_epoch {
                    return Err(P2pTransportError::StaleGeneration);
                }
                if st.dead_generations.contains_key(&generation) {
                    let wakers = st
                        .outbound
                        .remove(&generation)
                        .map(|mut q| q.take_all_waiters())
                        .unwrap_or_default();
                    drop(st);
                    wake_all(wakers);
                    return Err(P2pTransportError::StaleGeneration);
                }
                let Some(q) = st.outbound.get_mut(&generation) else {
                    return Ok(());
                };
                if let Some(frame) = q.frames.pop_front() {
                    q.in_flight_stream = frame.stream_id;
                    q.writable_seen = false;
                    Some(frame)
                } else {
                    q.in_flight_stream = None;
                    q.draining = false;
                    q.writable_seen = false;
                    let wakers = if !q.backpressured { q.take_all_waiters() } else { Vec::new() };
                    drop(st);
                    wake_all(wakers);
                    return Ok(());
                }
            };

            let frame = next.unwrap();
            match self.send_frame_raw(transport_epoch, generation, frame.bytes.clone()) {
                Ok(()) => {
                    let wakers = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.transport_epoch != transport_epoch {
                            return Err(P2pTransportError::StaleGeneration);
                        }
                        st.outbound.get_mut(&generation).map(|q| {
                            q.in_flight_stream = None;
                            if frame.stream_id.is_some() {
                                q.stream_frames = q.stream_frames.saturating_sub(1);
                            }
                            q.backpressured = false;
                            let mut w = if q.can_accept_stream_frame() {
                                q.take_all_waiters()
                            } else {
                                Vec::new()
                            };
                            if let Some(sid) = frame.stream_id {
                                if !q.has_stream_frames(sid) {
                                    if let Some(sw) = q.stream_waiters.remove(&sid) {
                                        w.push(sw);
                                    }
                                }
                            }
                            w
                        }).unwrap_or_default()
                    };
                    wake_all(wakers);
                }
                Err(P2pTransportError::Backpressure) => {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != transport_epoch {
                        return Err(P2pTransportError::StaleGeneration);
                    }
                    if st.dead_generations.contains_key(&generation) {
                        let wakers = st
                            .outbound
                            .remove(&generation)
                            .map(|mut q| q.take_all_waiters())
                            .unwrap_or_default();
                        drop(st);
                        wake_all(wakers);
                        return Err(P2pTransportError::StaleGeneration);
                    }
                    if let Some(q) = st.outbound.get_mut(&generation) {
                        q.in_flight_stream = None;
                        q.frames.push_front(frame);
                        if q.writable_seen {
                            q.writable_seen = false;
                            q.backpressured = false;
                            continue;
                        }
                        q.backpressured = true;
                        q.draining = false;
                    }
                    return Ok(());
                }
                Err(e) => {
                    self.kill_generation(transport_epoch, generation, e.to_string());
                    return Err(e);
                }
            }
        }
    }

    /// Enqueue a control / `WINDOW_UPDATE` / `RESET` frame into the unified outbound queue and
    /// drive the single drainer. Returns `Ok(())` once accepted into the queue (and drained if ready).
    fn enqueue_control(
        &self,
        transport_epoch: u64,
        generation: u64,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), P2pTransportError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch
                || st.dead_generations.contains_key(&generation)
            {
                return Err(P2pTransportError::StaleGeneration);
            }
            let q = st.outbound.entry(generation).or_default();
            if q.frames.len() >= OUTBOUND_CONTROL_CAP {
                return Err(P2pTransportError::Backpressure);
            }
            q.frames.push_back(OutboundFrame {
                bytes,
                stream_id: None,
            });
        }
        self.drain_outbound(transport_epoch, generation)
    }

    /// Enqueue an `"open"` control frame, parking with explicit `(req_id, stream_id, gateway_id)`
    /// ownership in `OutboundQueue::open_waiters` and re-validating generation liveness, gateway
    /// close epoch, lifecycle, and open ownership before enqueueing (I3). Returns `Ok(())` only
    /// once the frame is accepted into the queue.
    #[allow(clippy::too_many_arguments)]
    async fn enqueue_open_frame_async(
        &self,
        transport_epoch: u64,
        generation: u64,
        req_id: u64,
        stream_id: u32,
        gateway_id: &str,
        gw_epoch: u64,
        shut_epoch: u64,
        bytes: Vec<u8>,
        timeout: Duration,
    ) -> std::result::Result<(), P2pDialError> {
        let mut pending_bytes = Some(bytes);
        let fut = std::future::poll_fn(|cx| {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(err) =
                st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)
            {
                if st.transport_epoch == transport_epoch {
                    st.remove_open_waiter(generation, req_id);
                }
                return Poll::Ready(Err(err));
            }
            if let Some(err) = st.dead_generations.get(&generation).cloned() {
                st.remove_open_waiter(generation, req_id);
                return Poll::Ready(Err(err));
            }
            if st.applied_lifecycle != DesiredLifecycle::Active {
                st.remove_open_waiter(generation, req_id);
                return Poll::Ready(Err(P2pDialError::suspended()));
            }
            if !st.pending_opens.contains_key(&(generation, req_id))
                || !st.streams.contains_key(&(generation, stream_id))
            {
                st.remove_open_waiter(generation, req_id);
                return Poll::Ready(Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED"))));
            }
            let q = st.outbound.entry(generation).or_default();
            if !q.can_accept_stream_frame() {
                q.open_waiters.insert(
                    req_id,
                    OpenCapacityWaiter {
                        gateway_id: gateway_id.to_owned(),
                        stream_id,
                        waker: cx.waker().clone(),
                    },
                );
                return Poll::Pending;
            }
            q.open_waiters.remove(&req_id);
            q.frames.push_back(OutboundFrame {
                bytes: pending_bytes.take().expect("open control bytes"),
                stream_id: None,
            });
            Poll::Ready(Ok(()))
        });
        match tokio::time::timeout(timeout, fut).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.transport_epoch == transport_epoch {
                    st.remove_open_waiter(generation, req_id);
                }
                Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P IPC send failed: P2P worklet IPC send queue is full", Some("IPC_SEND_FAILED")))
            }
        }
    }

    fn handle_ipc_writable(&self, transport_epoch: u64, generation: u64) {
        let should_drain = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch
                || st.dead_generations.contains_key(&generation)
            {
                return;
            }
            let q = st.outbound.entry(generation).or_default();
            q.backpressured = false;
            q.writable_seen = true;
            if q.draining {
                false
            } else if q.frames.is_empty() {
                let wakers = q.take_all_waiters();
                drop(st);
                wake_all(wakers);
                return;
            } else {
                true
            }
        };
        if should_drain {
            let _ = self.drain_outbound(transport_epoch, generation);
        }
    }

    /// Single serialized lifecycle reconciler running under `self.lifecycle_lock` (I1).
    ///
    /// Every native `transport.suspend()` / `transport.resume()` and every IPC `"suspend"` /
    /// `"resume"` control frame (including replaying suspend to a late-starting or late-ready
    /// generation) executes here and is applied only if its `lifecycle_seq` is still the latest.
    async fn reconcile_lifecycle(&self, expected_seq: Option<u64>) {
        let _guard = self.lifecycle_lock.lock().await;

        let (seq, desired) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.capture_rt_handle();
            if let Some(exp) = expected_seq {
                if st.lifecycle_seq != exp {
                    return;
                }
            }
            (st.lifecycle_seq, st.desired_lifecycle)
        };

        match desired {
            DesiredLifecycle::Suspended => {
                let (transport_epoch, ipc_gen_rx, need_native_for_gen) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.desired_lifecycle != DesiredLifecycle::Suspended || st.lifecycle_seq != seq
                    {
                        return;
                    }
                    let gen = st.latest_generation;
                    let live_gen = gen > 0 && !st.dead_generations.contains_key(&gen);
                    let ipc_pair = if live_gen
                        && st.ready_generations.contains(&gen)
                        && !st.ipc_suspended_gens.contains(&gen)
                    {
                        st.ipc_suspended_gens.insert(gen);
                        st.applied_lifecycle = DesiredLifecycle::Suspended;
                        let req_id = st.alloc_req_id();
                        let (tx, rx) = oneshot::channel();
                        st.suspend_waiters.push(LifecycleAckWaiter {
                            generation: gen,
                            req_id,
                            tx,
                        });
                        Some((gen, req_id, rx))
                    } else {
                        None
                    };
                    let target_gen = if live_gen { gen } else { 0 };
                    let need_native = ipc_pair.is_some()
                        || st.applied_lifecycle != DesiredLifecycle::Suspended
                        || st.transport_suspended_for != Some((seq, target_gen));
                    (
                        st.transport_epoch,
                        ipc_pair,
                        if need_native { Some(target_gen) } else { None },
                    )
                };

                if let Some((gen, req_id, rx)) = ipc_gen_rx {
                    let sent = encode_control(&json!({
                        "op": "suspend",
                        "proto": IPC_PROTOCOL_VERSION,
                        "req_id": req_id,
                    }))
                    .ok()
                    .is_some_and(|frame| self.enqueue_control(transport_epoch, gen, frame).is_ok());
                    if sent {
                        let outcome = self
                            .await_lifecycle_ack(seq, rx, Duration::from_millis(500))
                            .await;
                        let outcome_tok = match outcome {
                            LifecycleAckOutcome::Acked => "acked",
                            LifecycleAckOutcome::GenClosed => "gen_closed",
                            LifecycleAckOutcome::Superseded => "superseded",
                            LifecycleAckOutcome::TimedOut => "timeout",
                        };
                        core_log!(self, None, "p2p_suspend_done", "gen" => gen, "outcome" => outcome_tok);
                        if matches!(
                            outcome,
                            LifecycleAckOutcome::Superseded | LifecycleAckOutcome::TimedOut
                        ) {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = st.take_suspend_waiter(gen, req_id);
                        }
                    } else {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = st.take_suspend_waiter(gen, req_id);
                    }
                }

                let apply_native = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.desired_lifecycle != DesiredLifecycle::Suspended
                        || st.lifecycle_seq != seq
                    {
                        false
                    } else {
                        st.applied_lifecycle = DesiredLifecycle::Suspended;
                        if st.transport_epoch == transport_epoch {
                            if let Some(target_gen) = need_native_for_gen {
                                st.transport_suspended_for = Some((seq, target_gen));
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    }
                };
                if apply_native {
                    if let Some((epoch, t)) =
                        self.transport.read().unwrap_or_else(|e| e.into_inner()).clone()
                    {
                        if epoch == transport_epoch {
                            t.suspend();
                        }
                    }
                }
                self.lifecycle_changed.notify_waiters();
            }
            DesiredLifecycle::Active => {
                let (native_epoch, need_native) = {
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.desired_lifecycle != DesiredLifecycle::Active || st.lifecycle_seq != seq {
                        return;
                    }
                    let need = expected_seq.is_some()
                        || st.applied_lifecycle != DesiredLifecycle::Active
                        || !st.ipc_suspended_gens.is_empty();
                    (st.transport_epoch, need)
                };

                if need_native {
                    if let Some((epoch, t)) =
                        self.transport.read().unwrap_or_else(|e| e.into_inner()).clone()
                    {
                        if epoch == native_epoch {
                            t.resume();
                        }
                    }
                }

                let (transport_epoch, ipc_targets): (
                    u64,
                    Vec<(u64, u64, Option<oneshot::Receiver<bool>>)>,
                ) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.desired_lifecycle != DesiredLifecycle::Active || st.lifecycle_seq != seq {
                        return;
                    }
                    let mut gens: Vec<u64> = std::mem::take(&mut st.ipc_suspended_gens)
                        .into_iter()
                        .filter(|g| !st.dead_generations.contains_key(g))
                        .collect();
                    let latest = st.latest_generation;
                    if latest > 0
                        && !st.dead_generations.contains_key(&latest)
                        && st.ready_generations.contains(&latest)
                        && (expected_seq.is_some()
                            || st.applied_lifecycle != DesiredLifecycle::Active)
                        && !gens.contains(&latest)
                    {
                        gens.push(latest);
                    }
                    let mut out = Vec::with_capacity(gens.len());
                    for g in gens {
                        let req_id = st.alloc_req_id();
                        if st.ready_generations.contains(&g) {
                            let (tx, rx) = oneshot::channel();
                            st.resume_waiters.push(LifecycleAckWaiter {
                                generation: g,
                                req_id,
                                tx,
                            });
                            out.push((g, req_id, Some(rx)));
                        } else {
                            out.push((g, req_id, None));
                        }
                    }
                    (st.transport_epoch, out)
                };

                // Enqueue IPC `"resume"` (with per-transition `req_id`) to every live target first
                // so an older dying generation never delays delivering `"resume"` to the current
                // generation, and delayed same-generation acks cannot match a newer transition.
                let mut pending_acks: Vec<(u64, u64, oneshot::Receiver<bool>)> = Vec::new();
                for (gen, req_id, rx_opt) in ipc_targets {
                    let frame = encode_control(&json!({
                        "op": "resume",
                        "proto": IPC_PROTOCOL_VERSION,
                        "req_id": req_id,
                    }));
                    match frame.map(|f| self.enqueue_control(transport_epoch, gen, f)) {
                        Ok(Ok(())) => {
                            if let Some(rx) = rx_opt {
                                pending_acks.push((gen, req_id, rx));
                            }
                        }
                        Ok(Err(P2pTransportError::Backpressure)) => {
                            {
                                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                                let _ = st.take_resume_waiter(gen, req_id);
                            }
                            self.kill_generation(
                                transport_epoch,
                                gen,
                                "P2P IPC queue full while resuming worklet".into(),
                            );
                        }
                        _ => {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = st.take_resume_waiter(gen, req_id);
                        }
                    }
                }

                // Require each live generation's matching `(generation, req_id)` `"resumed"` ack
                // (or generation death); terminate any non-acking live generation before Active.
                let mut iter = pending_acks.into_iter();
                while let Some((gen, req_id, rx)) = iter.next() {
                    match self
                        .await_lifecycle_ack(seq, rx, Duration::from_secs(2))
                        .await
                    {
                        LifecycleAckOutcome::Acked => {
                            core_log!(self, None, "p2p_resume_done", "gen" => gen, "outcome" => "acked");
                        }
                        LifecycleAckOutcome::GenClosed => {
                            core_log!(self, None, "p2p_resume_done", "gen" => gen, "outcome" => "gen_closed");
                        }
                        LifecycleAckOutcome::Superseded => {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = st.take_resume_waiter(gen, req_id);
                            for (rem_gen, rem_req, _) in iter {
                                let _ = st.take_resume_waiter(rem_gen, rem_req);
                            }
                            return;
                        }
                        LifecycleAckOutcome::TimedOut => {
                            core_log!(self, None, "p2p_resume_done", "gen" => gen, "outcome" => "timeout");
                            {
                                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                                let _ = st.take_resume_waiter(gen, req_id);
                            }
                            self.kill_generation(
                                transport_epoch,
                                gen,
                                "P2P worklet did not acknowledge resume in time".into(),
                            );
                        }
                    }
                }

                {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.desired_lifecycle == DesiredLifecycle::Active && st.lifecycle_seq == seq {
                        st.applied_lifecycle = DesiredLifecycle::Active;
                        st.transport_suspended_for = None;
                    }
                }
                self.lifecycle_changed.notify_waiters();
            }
        }
    }

    /// Record a generation returned by `transport.ensure_started()` and schedule lifecycle
    /// reconciliation if the hub is currently suspended (or terminate it if transport shut down).
    /// Bound to `transport_epoch` so a late startup completion from a retired transport terminates
    /// the retired generation without mutating a replacement transport's state (Delta-2 Item 3).
    fn on_generation_started(
        self: &Arc<Self>,
        transport: &Arc<dyn P2pTransport>,
        transport_epoch: u64,
        shut_epoch: u64,
        gen: u64,
    ) {
        let (was_shut_down, suspended_now, rt_opt) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch {
                (true, false, None)
            } else if st.shutdown_epoch != shut_epoch {
                st.dead_generations.entry(gen).or_insert_with(|| {
                    P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P transport shut down.", Some("TRANSPORT_SHUTDOWN"))
                });
                (true, false, None)
            } else {
                let is_new = gen > st.last_logged_started_gen;
                if is_new {
                    st.last_logged_started_gen = gen;
                }
                if gen > st.latest_generation {
                    st.latest_generation = gen;
                }
                let susp = st.desired_lifecycle == DesiredLifecycle::Suspended;
                let rt = if susp {
                    tokio::runtime::Handle::try_current()
                        .ok()
                        .or_else(|| st.rt_handle.clone())
                } else {
                    None
                };
                if is_new {
                    core_log!(self, None, "worklet_start", "gen" => gen);
                }
                (false, susp, rt)
            }
        };
        if was_shut_down {
            transport.terminate(gen);
            return;
        }
        if suspended_now {
            if let Some(rt) = rt_opt {
                let hub = self.clone();
                rt.spawn(async move {
                    hub.reconcile_lifecycle(None).await;
                });
            }
        }
    }

    /// Wait (bounded by `deadline`) while `desired == Active` and `applied == Suspended`, failing
    /// fast on `desired == Suspended`, gateway disconnect, or transport shutdown (Item 6 / I3).
    async fn wait_for_applied_active(
        self: &Arc<Self>,
        gateway_id: &str,
        gw_epoch: u64,
        shut_epoch: u64,
        transport_epoch: u64,
        deadline: tokio::time::Instant,
    ) -> std::result::Result<(), P2pDialError> {
        struct StartupWaiterGuard {
            hub: Arc<P2pHub>,
            id: u64,
        }
        impl Drop for StartupWaiterGuard {
            fn drop(&mut self) {
                let mut st = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
                st.startup_waiters.remove(&self.id);
            }
        }

        let (op_id, mut cancel_rx) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)?;
            if st.applied_lifecycle == DesiredLifecycle::Active {
                return Ok(());
            }
            let id = st.alloc_req_id();
            let (tx, rx) = oneshot::channel();
            st.startup_waiters.insert(
                id,
                ReadyWaiter {
                    gateway_id: gateway_id.to_owned(),
                    tx,
                },
            );
            (id, rx)
        };
        let _guard = StartupWaiterGuard {
            hub: self.clone(),
            id: op_id,
        };

        loop {
            let notified = self.lifecycle_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)?;
                if st.applied_lifecycle == DesiredLifecycle::Active {
                    return Ok(());
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(P2pDialError::new(P2pDialErrorKind::Timeout, "Timed out waiting for P2P runtime to resume.", Some("RESUME_TIMEOUT")));
            }
            tokio::select! {
                biased;
                res = &mut cancel_rx => {
                    return match res {
                        Ok(Err(err)) => Err(err),
                        Ok(Ok(())) | Err(_) => Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED"))),
                    };
                }
                _ = &mut notified => continue,
                _ = tokio::time::sleep(remaining) => {
                    return Err(P2pDialError::new(P2pDialErrorKind::Timeout, "Timed out waiting for P2P runtime to resume.", Some("RESUME_TIMEOUT")));
                }
            }
        }
    }

    /// Start or attach to the worklet off the Tokio worker pool, honoring `Backoff { retry_after_ms }`
    /// with a cancellable sleep under the caller's timeout.
    /// Registered with gateway ownership BEFORE startup so `close_gateway_streams`, `suspend`, and
    /// `clear_transport` wake both startup and backoff sleeps immediately (I3 / Items 1, 4, 8).
    #[allow(clippy::too_many_arguments)]
    async fn ensure_started_async(
        self: &Arc<Self>,
        transport: Arc<dyn P2pTransport>,
        transport_epoch: u64,
        gateway_id: &str,
        gw_epoch: u64,
        shut_epoch: u64,
        deadline: tokio::time::Instant,
    ) -> std::result::Result<u64, P2pDialError> {
        struct StartupWaiterGuard {
            hub: Arc<P2pHub>,
            id: u64,
        }
        impl Drop for StartupWaiterGuard {
            fn drop(&mut self) {
                let mut st = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
                st.startup_waiters.remove(&self.id);
            }
        }

        let (op_id, mut cancel_rx) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.capture_rt_handle();
            st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)?;
            let id = st.alloc_req_id();
            let (tx, rx) = oneshot::channel();
            st.startup_waiters.insert(
                id,
                ReadyWaiter {
                    gateway_id: gateway_id.to_owned(),
                    tx,
                },
            );
            (id, rx)
        };
        let _guard = StartupWaiterGuard {
            hub: self.clone(),
            id: op_id,
        };

        loop {
            {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)?;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(P2pDialError::new(P2pDialErrorKind::Timeout, "Timed out starting P2P runtime.", Some("START_TIMEOUT")));
            }
            let t = transport.clone();
            let hub_bg = self.clone();
            let join = tokio::task::spawn_blocking(move || {
                let res = t.ensure_started();
                if let Ok(gen) = res {
                    hub_bg.on_generation_started(&t, transport_epoch, shut_epoch, gen);
                }
                res
            });
            let start_res = tokio::select! {
                biased;
                res = &mut cancel_rx => {
                    return match res {
                        Ok(Err(err)) => Err(err),
                        Ok(Ok(())) | Err(_) => Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED"))),
                    };
                }
                res = tokio::time::timeout(remaining, join) => match res {
                    Ok(Ok(res)) => res,
                    Ok(Err(e)) => {
                        return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, format!("P2P runtime start task failed: {e}"), Some("WORKLET_START_FAILED")));
                    }
                    Err(_) => {
                        return Err(P2pDialError::new(P2pDialErrorKind::Timeout, "Timed out starting P2P runtime.", Some("START_TIMEOUT")));
                    }
                }
            };
            match start_res {
                Ok(gen) => {
                    let check = {
                        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.check_open_still_allowed(
                            gateway_id,
                            gw_epoch,
                            shut_epoch,
                            transport_epoch,
                        )
                    };
                    if let Err(err) = check {
                        // `on_generation_started` and `suspend()` already schedule any needed
                        // reconciliation on a hub-owned task; never run it inline on the caller.
                        return Err(err);
                    }
                    return Ok(gen);
                }
                Err(P2pTransportError::Backoff { retry_after_ms }) => {
                    core_log!(self, Some(gateway_id), "worklet_backoff", "retry_ms" => retry_after_ms);
                    let wait = Duration::from_millis(retry_after_ms.max(1));
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() || wait > remaining {
                        return Err(P2pDialError::new(P2pDialErrorKind::Timeout, "P2P runtime is restarting; timed out waiting for backoff.", Some("START_BACKOFF_TIMEOUT")));
                    }
                    tokio::select! {
                        biased;
                        res = &mut cancel_rx => {
                            return match res {
                                Ok(Err(err)) => Err(err),
                                Ok(Ok(())) | Err(_) => Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED"))),
                            };
                        }
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
                Err(e) => {
                    let kind_tok = match &e {
                        P2pTransportError::Closed => "closed",
                        P2pTransportError::StaleGeneration => "stale_gen",
                        P2pTransportError::Unavailable { .. } => "unavailable",
                        P2pTransportError::Backpressure => "backpressure",
                        P2pTransportError::Backoff { .. } => "backoff",
                        P2pTransportError::Failed { .. } => "failed",
                    };
                    core_log!(self, Some(gateway_id), "worklet_start_err", "code" => kind_tok);
                    return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, format!("Could not start P2P runtime: {e}"), Some("WORKLET_START_FAILED")));
                }
            }
        }
    }

    /// Wait for the worklet of `generation` to emit `{"op":"ready","proto":1}`.
    /// Registered with `gateway_id` ownership and re-validates gateway close epoch so
    /// `close_gateway_streams`, `suspend`, and `clear_transport` wake it immediately (I3).
    async fn wait_ready(
        &self,
        transport_epoch: u64,
        generation: u64,
        gateway_id: &str,
        gw_epoch: u64,
        shut_epoch: u64,
        timeout: Duration,
    ) -> std::result::Result<(), P2pDialError> {
        let rx = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)?;
            if let Some(err) = st.dead_generations.get(&generation) {
                return Err(err.clone());
            }
            if st.ready_generations.contains(&generation) {
                return Ok(());
            }
            let (tx, rx) = oneshot::channel();
            st.ready_waiters.entry(generation).or_default().push(ReadyWaiter {
                gateway_id: gateway_id.to_owned(),
                tx,
            });
            rx
        };
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P worklet closed while starting.", Some("WORKLET_CLOSED"))),
            Err(_) => Err(P2pDialError::new(P2pDialErrorKind::Timeout, "P2P runtime did not become ready in time.", Some("READY_TIMEOUT"))),
        }
    }

    /// Open a HyperDHT stream via the worklet, returning a flow-controlled `P2pStream`.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_stream(
        self: &Arc<Self>,
        gateway_id: &str,
        target_key_hex: &str,
        device_seed_hex: &str,
        bootstrap: Option<&[String]>,
        timeout: Duration,
        for_invite: bool,
    ) -> std::result::Result<P2pStream, P2pDialError> {
        self.open_stream_with_priority(
            gateway_id,
            target_key_hex,
            device_seed_hex,
            bootstrap,
            timeout,
            for_invite,
            false,
        )
        .await
    }

    /// Open a HyperDHT stream via the worklet with explicit focused-gateway priority.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_stream_with_priority(
        self: &Arc<Self>, gateway_id: &str, target_key_hex: &str, device_seed_hex: &str,
        bootstrap: Option<&[String]>, timeout: Duration, for_invite: bool, focused: bool,
    ) -> std::result::Result<P2pStream, P2pDialError> {
        let kind = if for_invite { P2pStreamKind::Invite } else { P2pStreamKind::Other };
        self.open_stream_with_kind_at_epoch(gateway_id, target_key_hex, device_seed_hex, bootstrap, timeout, for_invite, focused, kind, None).await
    }

    /// Current per-gateway close epoch, used by attempt-scoped opens to fence against concurrent closes.
    pub(crate) fn gateway_epoch(&self, gateway_id: &str) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).gateway_epoch(gateway_id)
    }

    /// Open a HyperDHT stream via the worklet with explicit priority and diagnostic stream kind.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_stream_with_kind(
        self: &Arc<Self>, gateway_id: &str, target_key_hex: &str, device_seed_hex: &str,
        bootstrap: Option<&[String]>, timeout: Duration, for_invite: bool, focused: bool, kind: P2pStreamKind,
    ) -> std::result::Result<P2pStream, P2pDialError> {
        self.open_stream_with_kind_at_epoch(gateway_id, target_key_hex, device_seed_hex, bootstrap, timeout, for_invite, focused, kind, None).await
    }

    /// Like [`open_stream_with_kind`], optionally pinned to a caller-captured `expected_gw_epoch`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_stream_with_kind_at_epoch(
        self: &Arc<Self>, gateway_id: &str, target_key_hex: &str, device_seed_hex: &str,
        bootstrap: Option<&[String]>, timeout: Duration, for_invite: bool, focused: bool,
        kind: P2pStreamKind, expected_gw_epoch: Option<u64>,
    ) -> std::result::Result<P2pStream, P2pDialError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.capture_rt_handle();
            if st.desired_lifecycle == DesiredLifecycle::Suspended {
                return Err(P2pDialError::suspended());
            }
        }
        let (transport_epoch, transport) = self.transport()?;
        let (gw_epoch, shut_epoch) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch {
                return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P transport shut down.", Some("TRANSPORT_SHUTDOWN")));
            }
            if st.desired_lifecycle == DesiredLifecycle::Suspended {
                return Err(P2pDialError::suspended());
            }
            let current_gw_epoch = st.gateway_epoch(gateway_id);
            if expected_gw_epoch.is_some_and(|e| e != current_gw_epoch) {
                return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED")));
            }
            (current_gw_epoch, st.shutdown_epoch)
        };
        let started = tokio::time::Instant::now();
        let deadline = started + timeout;

        // Wait while an in-flight `resume()` is applying Active (Item 6), failing fast on
        // suspend, gateway disconnect, or transport shutdown.
        self.wait_for_applied_active(gateway_id, gw_epoch, shut_epoch, transport_epoch, deadline)
            .await?;

        let generation = self
            .ensure_started_async(
                transport,
                transport_epoch,
                gateway_id,
                gw_epoch,
                shut_epoch,
                deadline,
            )
            .await?;

        let remaining = timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(100));
        self.wait_ready(
            transport_epoch,
            generation,
            gateway_id,
            gw_epoch,
            shut_epoch,
            remaining,
        )
        .await?;

        let (stream_id, req_id, shared, rx) = loop {
            self.wait_for_applied_active(
                gateway_id,
                gw_epoch,
                shut_epoch,
                transport_epoch,
                deadline,
            )
            .await?;
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.check_open_still_allowed(gateway_id, gw_epoch, shut_epoch, transport_epoch)?;
            if st.applied_lifecycle != DesiredLifecycle::Active {
                continue;
            }
            if let Some(err) = st.dead_generations.get(&generation) {
                return Err(err.clone());
            }
            let stream_id = st.alloc_stream_id(generation);
            let req_id = st.alloc_req_id();
            let shared = StreamShared::new(
                transport_epoch,
                generation,
                stream_id,
                gateway_id.to_owned(),
            );
            let (tx, rx) = oneshot::channel();
            st.streams.insert((generation, stream_id), shared.clone());
            st.pending_opens.insert(
                (generation, req_id),
                PendingOpen {
                    stream_id,
                    gateway_id: gateway_id.to_owned(),
                    for_invite,
                    tx,
                },
            );
            break (stream_id, req_id, shared, rx);
        };

        // Ensure cancellation or error cleans up waiters/streams and informs the worklet only if
        // an `"open"` frame was actually accepted into the outbound queue (I3).
        struct CancelGuard {
            hub: Arc<P2pHub>,
            transport_epoch: u64,
            generation: u64,
            req_id: u64,
            stream_id: u32,
            armed: bool,
            open_enqueued: bool,
        }
        impl Drop for CancelGuard {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let (stream, sw, ow) = {
                    let mut st = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != self.transport_epoch {
                        return;
                    }
                    st.pending_opens.remove(&(self.generation, self.req_id));
                    let ow = st.remove_open_waiter(self.generation, self.req_id);
                    let sw = st.remove_stream_waiter(self.generation, self.stream_id);
                    let s = st.streams.remove(&(self.generation, self.stream_id));
                    (s, sw, ow)
                };
                if let Some(s) = stream {
                    s.reset("open cancelled".into());
                }
                if let Some(w) = sw {
                    w.wake();
                }
                if let Some(w) = ow {
                    w.wake();
                }
                if self.open_enqueued {
                    if let Ok(frame) = encode_reset(self.stream_id, "cancelled") {
                        let _ = self.hub.enqueue_control(
                            self.transport_epoch,
                            self.generation,
                            frame,
                        );
                    }
                }
            }
        }

        let mut guard = CancelGuard {
            hub: self.clone(),
            transport_epoch,
            generation,
            req_id,
            stream_id,
            armed: true,
            open_enqueued: false,
        };

        let dial_ms = timeout
            .saturating_sub(started.elapsed())
            .as_millis()
            .clamp(500, 120_000) as u64;
        let enable_keepalive = !for_invite && !gateway_id.starts_with("p2p-probe-");
        core_log!(self, Some(gateway_id), "stream_open_start", "gen" => generation, "sid" => u64::from(stream_id), "kind" => kind.as_token(), "deadline_ms" => dial_ms, "focused" => focused, "ka" => enable_keepalive);
        let mut msg = json!({
            "op": "open",
            "proto": IPC_PROTOCOL_VERSION,
            "req_id": req_id,
            "stream_id": stream_id,
            "gateway_id": gateway_id,
            "target_key": target_key_hex,
            "device_seed": device_seed_hex,
            "timeout_ms": dial_ms,
            "keepalive": enable_keepalive,
            "focused": focused,
        });
        if let Some(b) = bootstrap {
            msg["bootstrap"] = json!(b);
        }
        let frame = encode_control(&msg).map_err(|e| P2pDialError::new(P2pDialErrorKind::Fatal, e.to_string(), Some("ENCODE_ERROR")))?;
        let send_budget = timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(200));
        self.enqueue_open_frame_async(
            transport_epoch,
            generation,
            req_id,
            stream_id,
            gateway_id,
            gw_epoch,
            shut_epoch,
            frame,
            send_budget,
        )
        .await?;
        guard.open_enqueued = true;
        if let Err(e) = self.drain_outbound(transport_epoch, generation) {
            core_log!(self, Some(gateway_id), "stream_open_err", "gen" => generation, "sid" => u64::from(stream_id), "kind" => "ipc_send_failed", "dur_ms" => started.elapsed().as_millis() as u64);
            return Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, format!("P2P IPC send failed: {e}"), Some("IPC_SEND_FAILED")));
        }

        let wait_budget = timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(200));
        match tokio::time::timeout(wait_budget, rx).await {
            Ok(Ok(Ok(()))) => {
                guard.armed = false;
                core_log!(self, Some(gateway_id), "stream_open_ok", "gen" => generation, "sid" => u64::from(stream_id), "dur_ms" => started.elapsed().as_millis() as u64);
                Ok(P2pStream {
                    hub: self.clone(),
                    shared,
                })
            }
            Ok(Ok(Err(err))) => {
                guard.armed = false;
                core_log!(self, Some(gateway_id), "stream_open_err", "gen" => generation, "sid" => u64::from(stream_id), "kind" => err.kind_token(), "dur_ms" => started.elapsed().as_millis() as u64);
                let waker = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch == transport_epoch {
                        st.streams.remove(&(generation, stream_id));
                        st.remove_stream_waiter(generation, stream_id)
                    } else {
                        None
                    }
                };
                if let Some(w) = waker {
                    w.wake();
                }
                Err(err)
            }
            Ok(Err(_)) => {
                core_log!(self, Some(gateway_id), "stream_open_err", "gen" => generation, "sid" => u64::from(stream_id), "kind" => "worklet_closed", "dur_ms" => started.elapsed().as_millis() as u64);
                Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P worklet closed while connecting.", Some("WORKLET_CLOSED")))
            }
            Err(_) => {
                core_log!(self, Some(gateway_id), "stream_open_err", "gen" => generation, "sid" => u64::from(stream_id), "kind" => "timeout", "dur_ms" => started.elapsed().as_millis() as u64);
                Err(P2pDialError::from_worklet_code("TIMEOUT", "", for_invite))
            }
        }
    }

    /// Query one diagnostics IPC page from an already-running worklet without starting one.
    async fn query_worklet_diagnostics_page(
        &self,
        gateway_id: Option<&str>,
        after_seq: Option<u64>,
        expected_instance: Option<(u64, u64)>,
        timeout: Duration,
    ) -> (WorkletDiagState, bool, (u64, u64), Option<Value>) {
        struct DiagWaiterGuard<'a>(&'a P2pHub, u64, u64, u64, bool);
        impl Drop for DiagWaiterGuard<'_> {
            fn drop(&mut self) {
                if !self.4 {
                    return;
                }
                let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.transport_epoch == self.1 {
                    st.diagnostics_waiters.remove(&(self.2, self.3));
                }
            }
        }
        let (transport_epoch, generation, req_id, mut rx) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let epoch = st.transport_epoch;
            let gen = st.latest_generation;
            if gen == 0 || !st.ready_generations.contains(&gen) || st.dead_generations.contains_key(&gen) {
                return (WorkletDiagState::Stopped, false, (epoch, gen), None);
            }
            if expected_instance.is_some_and(|want| want != (epoch, gen)) {
                return (WorkletDiagState::Running, false, (epoch, gen), None);
            }
            if st.desired_lifecycle == DesiredLifecycle::Suspended {
                return (WorkletDiagState::Running, true, (epoch, gen), None);
            }
            let req_id = st.alloc_req_id();
            let (tx, rx) = oneshot::channel();
            st.diagnostics_waiters.insert((gen, req_id), tx);
            (epoch, gen, req_id, rx)
        };
        let instance = (transport_epoch, generation);
        let mut guard = DiagWaiterGuard(self, transport_epoch, generation, req_id, true);
        let mut msg = json!({
            "op": "get_diagnostics",
            "proto": IPC_PROTOCOL_VERSION,
            "req_id": req_id,
        });
        if let Some(seq) = after_seq {
            msg["all"] = json!(true);
            msg["after_seq"] = json!(seq);
        } else if let Some(gid) = gateway_id.filter(|s| !s.is_empty()) {
            msg["gateway_id"] = json!(gid);
        }
        let Ok(frame) = encode_control(&msg) else {
            return (WorkletDiagState::Stopped, false, instance, None);
        };
        if let Err(err) = self.enqueue_control(transport_epoch, generation, frame) {
            if let Ok(payload) = rx.try_recv() {
                guard.4 = false;
                return (WorkletDiagState::Running, false, instance, Some(payload));
            }
            return if matches!(err, P2pTransportError::Backpressure) {
                (WorkletDiagState::Timeout, false, instance, None)
            } else {
                (WorkletDiagState::Stopped, false, instance, None)
            };
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(payload)) => {
                guard.4 = false;
                (WorkletDiagState::Running, false, instance, Some(payload))
            }
            Ok(Err(_)) => (WorkletDiagState::Stopped, false, instance, None),
            Err(_) => {
                drop(guard);
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let still_live = st.transport_epoch == transport_epoch
                    && st.latest_generation == generation
                    && st.ready_generations.contains(&generation)
                    && !st.dead_generations.contains_key(&generation);
                if !still_live {
                    (WorkletDiagState::Stopped, false, instance, None)
                } else if st.desired_lifecycle == DesiredLifecycle::Suspended {
                    (WorkletDiagState::Running, true, instance, None)
                } else {
                    (WorkletDiagState::Timeout, false, instance, None)
                }
            }
        }
    }

    /// Query the running worklet's in-memory diagnostics ring without ever starting a stopped
    /// worklet or touching the network, returning a single sanitized plain-text report.
    pub async fn diagnostics_report(&self, gateway_id: &str) -> String {
        let (state, suspended, _instance, payload) = self
            .query_worklet_diagnostics_page(Some(gateway_id), None, None, Duration::from_secs(2))
            .await;
        format_diagnostics_report(gateway_id, payload.as_ref(), state, suspended)
    }

    /// Export a secret-free debug log for ALL gateways combining app/build version, the Rust
    /// session ring (preserved across worklet restarts), and the running worklet's 1,000-event ring.
    /// Pinned to the first `(transport_epoch, generation)` seen; marks the export partial if either changes.
    pub async fn debug_log_export(&self, app_version: &str) -> String {
        let safe_app = sanitize_app_version(app_version);
        let core_ver = env!("CARGO_PKG_VERSION");
        let os_arch = format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH);
        let exported_at = crate::client::iso_utc_now();

        let (core_lines, core_dropped) = self
            .diag_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut after_seq: u64 = 0;
        let mut worklet_state = WorkletDiagState::Stopped;
        let mut suspended = false;
        let mut generation: u64 = 0;
        let mut pinned_instance: Option<(u64, u64)> = None;
        let mut partial = false;
        let mut dht_rand: Option<bool> = None;
        let mut dht_fw: Option<bool> = None;
        let mut ka_state: &'static str = "idle";
        let mut worklet_dropped: u64 = 0;
        let mut gateway_summaries: Vec<String> = Vec::new();
        let mut worklet_lines: Vec<String> = Vec::new();

        for page_idx in 0..WORKLET_EXPORT_MAX_PAGES {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                if page_idx == 0 {
                    worklet_state = WorkletDiagState::Timeout;
                } else {
                    partial = true;
                }
                break;
            }
            let (st, susp, instance, payload) = self
                .query_worklet_diagnostics_page(None, Some(after_seq), pinned_instance, remaining)
                .await;
            if page_idx == 0 {
                worklet_state = st;
                suspended = susp;
                generation = instance.1;
                if payload.is_some() {
                    pinned_instance = Some(instance);
                }
            } else if payload.is_none() || Some(instance) != pinned_instance {
                partial = true;
                break;
            }
            let Some(msg) = payload else {
                break;
            };
            if page_idx == 0 {
                if let Some(dht) = msg.get("dht") {
                    dht_rand = dht.get("randomized").and_then(Value::as_bool);
                    dht_fw = dht.get("firewalled").and_then(Value::as_bool);
                }
                if let Some(ka) = msg.get("keepalive_state").and_then(Value::as_str).and_then(allowlist_token) {
                    ka_state = ka;
                }
                worklet_dropped = msg.get("dropped_events").and_then(Value::as_u64).unwrap_or(0);
                if let Some(gws) = msg.get("gateways").and_then(Value::as_array) {
                    for g in gws.iter().take(64).filter_map(Value::as_object) {
                        let alias = g.get("gateway_prefix").and_then(Value::as_str).map(diag_gw_prefix).unwrap_or_default();
                        if alias.is_empty() { continue; }
                        let gka = g.get("keepalive_state").and_then(Value::as_str).and_then(allowlist_token).unwrap_or("idle");
                        let mut line = format!("gateway [{alias}] keepalive={gka}");
                        if let Some(hb) = g.get("heartbeat_age_ms").and_then(Value::as_u64) { let _ = write!(line, " hb_age={hb}ms"); }
                        if let Some(rg) = g.get("route_gen").and_then(Value::as_u64) { let _ = write!(line, " rgen={rg}"); }
                        if let Some(foc) = g.get("focused").and_then(Value::as_bool) { let _ = write!(line, " focused={foc}"); }
                        gateway_summaries.push(line);
                    }
                }
            }
            for obj in msg.get("events").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object) {
                if worklet_lines.len() >= WORKLET_EXPORT_MAX_EVENTS { break; }
                worklet_lines.push(format_worklet_event_line(obj, true));
            }
            let has_more = msg.get("has_more").and_then(Value::as_bool).unwrap_or(false);
            let last_seq = msg.get("last_seq").and_then(Value::as_u64).unwrap_or(0);
            if !has_more || last_seq <= after_seq || worklet_lines.len() >= WORKLET_EXPORT_MAX_EVENTS {
                break;
            }
            if page_idx + 1 == WORKLET_EXPORT_MAX_PAGES {
                partial = true;
                break;
            }
            after_seq = last_seq;
        }

        let worklet_str = match worklet_state {
            WorkletDiagState::Running if suspended => "suspended",
            WorkletDiagState::Running => "running",
            WorkletDiagState::Stopped => "stopped",
            WorkletDiagState::Timeout => "timeout",
        };
        if suspended {
            ka_state = "suspended";
        } else if worklet_state == WorkletDiagState::Timeout {
            ka_state = "unknown";
        }

        let partial_tag = if partial { " partial=true" } else { "" };
        let mut out = Vec::with_capacity(16 + core_lines.len() + worklet_lines.len());
        out.push("Hermes P2P Debug Log".to_owned());
        out.push(format!("exported_at={exported_at} app={safe_app} core={core_ver} os={os_arch}"));
        out.push(format!(
            "worklet={worklet_str} gen={generation}{partial_tag} nat=randomized:{},firewalled:{} keepalive={ka_state} core_events={} core_dropped={core_dropped} worklet_events={} worklet_dropped={worklet_dropped}",
            fmt_opt_bool(dht_rand),
            fmt_opt_bool(dht_fw),
            core_lines.len(),
            worklet_lines.len(),
        ));
        out.extend(gateway_summaries);
        out.push(format!("--- Core Session Ring ({} events, dropped={core_dropped}) ---", core_lines.len()));
        if core_lines.is_empty() {
            out.push("No core P2P events recorded yet.".to_owned());
        } else {
            out.extend(core_lines);
        }
        out.push(format!(
            "--- Worklet Event Ring ({} events, dropped={worklet_dropped}{partial_tag}) ---",
            worklet_lines.len()
        ));
        if worklet_lines.is_empty() {
            out.push(match worklet_state {
                WorkletDiagState::Running if suspended => "Worklet is suspended.".to_owned(),
                WorkletDiagState::Timeout => "Worklet diagnostics request timed out.".to_owned(),
                WorkletDiagState::Stopped => "Worklet is stopped.".to_owned(),
                WorkletDiagState::Running => "No worklet events recorded yet.".to_owned(),
            });
        } else {
            out.extend(worklet_lines);
        }
        out.join("\n")
    }

    /// Hint the running worklet that cached routes (for `gateway_id`, or all if `None`) are stale
    /// so the next dial skips route-reuse probing immediately. Never starts a stopped worklet.
    pub fn invalidate_routes(&self, gateway_id: Option<&str>, reason: &'static str) {
        let target = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let gen = st.latest_generation;
            (gen > 0 && st.ready_generations.contains(&gen) && !st.dead_generations.contains_key(&gen))
                .then_some((st.transport_epoch, gen))
        };
        if let Some((epoch, gen)) = target {
            let mut msg = json!({ "op": "invalidate_routes", "proto": IPC_PROTOCOL_VERSION, "reason": reason });
            if let Some(gid) = gateway_id {
                msg["gateway_id"] = json!(gid);
            }
            if let Ok(frame) = encode_control(&msg) {
                let _ = self.enqueue_control(epoch, gen, frame);
            }
        }
    }

    /// Close/reset all active streams, pending opens, startup waiters, ready waiters, and
    /// open-capacity waiters owned by `gateway_id`, and bump its close epoch (I3 / Item 1).
    pub fn close_gateway_streams(&self, gateway_id: &str) {
        self.close_gateway_streams_with_reason(gateway_id, CloseGatewayReason::Other);
    }

    /// Close/reset all streams and waiters owned by `gateway_id` and record the initiating caller
    /// reason in both the Rust session ring and the worklet's `close_gateway` control frame.
    pub fn close_gateway_streams_with_reason(&self, gateway_id: &str, reason: CloseGatewayReason) {
        core_log!(self, Some(gateway_id), "gateway_close", "reason" => reason.as_str());
        let close_frame = encode_control(&json!({
            "op": "close_gateway",
            "proto": IPC_PROTOCOL_VERSION,
            "gateway_id": gateway_id,
            "reason": reason.as_str(),
        }))
        .ok();
        let mut gens = HashSet::new();
        let (transport_epoch, to_reset, pending_fail, startup_fail, ready_fail, wakers): (
            u64,
            Vec<Arc<StreamShared>>,
            Vec<PendingOpen>,
            Vec<ReadyWaiter>,
            Vec<ReadyWaiter>,
            Vec<Waker>,
        ) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let transport_epoch = st.transport_epoch;
            let entry = st
                .gateway_close_epoch
                .entry(gateway_id.to_owned())
                .or_insert(0);
            *entry = entry.wrapping_add(1);
            let startup_fail = st.take_startup_waiters_for_gateway(gateway_id);
            let stream_keys: Vec<(u64, u32)> = st
                .streams
                .iter()
                .filter(|(_, s)| s.gateway_id == gateway_id)
                .map(|(k, _)| *k)
                .collect();
            let mut streams = Vec::with_capacity(stream_keys.len());
            let mut wakers = Vec::with_capacity(stream_keys.len());
            for k in stream_keys {
                gens.insert(k.0);
                if let Some(w) = st.remove_stream_waiter(k.0, k.1) {
                    wakers.push(w);
                }
                if let Some(s) = st.streams.remove(&k) {
                    streams.push(s);
                }
            }
            let open_keys: Vec<(u64, u64)> = st
                .pending_opens
                .iter()
                .filter(|(_, p)| p.gateway_id == gateway_id)
                .map(|(k, _)| *k)
                .collect();
            let mut opens = Vec::with_capacity(open_keys.len());
            for k in open_keys {
                gens.insert(k.0);
                if let Some(w) = st.remove_open_waiter(k.0, k.1) {
                    wakers.push(w);
                }
                if let Some(p) = st.pending_opens.remove(&k) {
                    opens.push(p);
                }
            }
            for (&g, q) in st.outbound.iter_mut() {
                let ow = q.take_open_waiters_for_gateway(gateway_id);
                if !ow.is_empty() {
                    gens.insert(g);
                    wakers.extend(ow);
                }
            }
            let mut ready_fail = Vec::new();
            for list in st.ready_waiters.values_mut() {
                let mut i = 0;
                while i < list.len() {
                    if list[i].gateway_id == gateway_id {
                        ready_fail.push(list.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
            }
            if st.latest_generation > 0 && !st.dead_generations.contains_key(&st.latest_generation) {
                gens.insert(st.latest_generation);
            }
            // Enqueue `close_gateway` atomically with the `gateway_close_epoch` bump.
            if let Some(frame) = close_frame {
                for &gen in &gens {
                    if !st.dead_generations.contains_key(&gen) {
                        let q = st.outbound.entry(gen).or_default();
                        if q.frames.len() < OUTBOUND_CONTROL_CAP {
                            q.frames.push_back(OutboundFrame { bytes: frame.clone(), stream_id: None });
                        }
                    }
                }
            }
            (transport_epoch, streams, opens, startup_fail, ready_fail, wakers)
        };

        let disconnected_err = P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "Gateway disconnected.", Some("DISCONNECTED"));
        for s in to_reset {
            s.reset("gateway disconnected".into());
        }
        wake_all(wakers);
        for sw in startup_fail {
            let _ = sw.tx.send(Err(disconnected_err.clone()));
        }
        for p in pending_fail {
            let _ = p.tx.send(Err(disconnected_err.clone()));
        }
        for rw in ready_fail {
            let _ = rw.tx.send(Err(disconnected_err.clone()));
        }
        for gen in gens {
            let _ = self.drain_outbound(transport_epoch, gen);
        }
    }

    /// Await a generation-scoped lifecycle control reply (`rx`), aborting immediately if
    /// `lifecycle_seq` advances (uses pinned + enabled `Notify` BEFORE checking `lifecycle_seq`
    /// and re-checks on wakeup so spurious notifications never abort the wait).
    async fn await_lifecycle_ack(
        &self,
        expected_seq: u64,
        mut rx: oneshot::Receiver<bool>,
        timeout: Duration,
    ) -> LifecycleAckOutcome {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let changed = self.lifecycle_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let still_current = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.lifecycle_seq == expected_seq
            };
            if !still_current {
                return LifecycleAckOutcome::Superseded;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return LifecycleAckOutcome::TimedOut;
            }
            tokio::select! {
                biased;
                _ = &mut changed => continue,
                res = tokio::time::timeout(remaining, &mut rx) => {
                    return match res {
                        Ok(Ok(true)) => LifecycleAckOutcome::Acked,
                        Ok(Ok(false)) | Ok(Err(_)) => LifecycleAckOutcome::GenClosed,
                        Err(_) => LifecycleAckOutcome::TimedOut,
                    };
                }
            }
        }
    }

    /// Suspend DHT via IPC (`dht.suspend()`), then suspend the Bare Kit worklet (N9 / I1 / I3).
    /// Immediately fails parked startup/ready/open waiters and runs reconciliation in a hub-owned
    /// spawned task so dropping the caller future cannot abandon the transition (Item 7).
    pub async fn suspend(self: &Arc<Self>) {
        core_log!(self, None, "p2p_suspend");
        let (my_seq, startup_fail, ready_fail, open_fail, open_wakers) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.capture_rt_handle();
            st.desired_lifecycle = DesiredLifecycle::Suspended;
            st.lifecycle_seq = st.lifecycle_seq.wrapping_add(1);
            let seq = st.lifecycle_seq;
            let startup_fail: Vec<ReadyWaiter> = st.startup_waiters.drain().map(|(_, w)| w).collect();
            let ready_fail: Vec<ReadyWaiter> = st
                .ready_waiters
                .drain()
                .flat_map(|(_, v)| v)
                .collect();
            let mut open_wakers = Vec::new();
            for q in st.outbound.values_mut() {
                open_wakers.extend(q.take_all_open_waiters());
            }
            let pending_keys: Vec<(u64, u64)> = st.pending_opens.keys().copied().collect();
            let mut open_fail = Vec::with_capacity(pending_keys.len());
            for k in pending_keys {
                if let Some(p) = st.pending_opens.remove(&k) {
                    st.streams.remove(&(k.0, p.stream_id));
                    open_fail.push(p);
                }
            }
            (seq, startup_fail, ready_fail, open_fail, open_wakers)
        };
        self.lifecycle_changed.notify_waiters();
        wake_all(open_wakers);
        for sw in startup_fail {
            let _ = sw.tx.send(Err(P2pDialError::suspended()));
        }
        for rw in ready_fail {
            let _ = rw.tx.send(Err(P2pDialError::suspended()));
        }
        for p in open_fail {
            let _ = p.tx.send(Err(P2pDialError::suspended()));
        }

        let hub = self.clone();
        let handle = tokio::spawn(async move {
            hub.reconcile_lifecycle(Some(my_seq)).await;
        });
        let _ = handle.await;
    }

    /// Shared synchronous lifecycle transition to `Active` + hub-owned reconcile spawn (N9 / I1).
    fn spawn_resume_reconcile(self: &Arc<Self>, skip_if_active: bool) -> std::result::Result<Option<tokio::task::JoinHandle<()>>, ()> {
        let (my_seq, rt) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.capture_rt_handle();
            if skip_if_active && st.desired_lifecycle == DesiredLifecycle::Active {
                return Ok(None);
            }
            let rt = tokio::runtime::Handle::try_current().ok().or_else(|| st.rt_handle.clone()).ok_or(())?;
            st.desired_lifecycle = DesiredLifecycle::Active;
            st.lifecycle_seq = st.lifecycle_seq.wrapping_add(1);
            st.transport_suspended_for = None;
            (st.lifecycle_seq, rt)
        };
        core_log!(self, None, "p2p_resume");
        self.lifecycle_changed.notify_waiters();
        let hub = self.clone();
        Ok(Some(rt.spawn(async move { hub.reconcile_lifecycle(Some(my_seq)).await; })))
    }

    /// Resume the Bare Kit worklet, then resume DHT via IPC (`dht.resume()`) before liveness checks (N9 / I1).
    pub async fn resume(self: &Arc<Self>) {
        if let Ok(Some(handle)) = self.spawn_resume_reconcile(false) { let _ = handle.await; }
    }

    /// Synchronously transition a suspended hub back to `Active` and spawn background reconciliation.
    pub fn request_resume(self: &Arc<Self>) -> bool { self.spawn_resume_reconcile(true).is_ok() }

    /// Handle an OS network-change notification: re-announce / refresh the HyperDHT ONLY when the
    /// desired and applied lifecycle state is `Active`. Never wakes a suspended/asleep worklet.
    pub async fn on_network_changed(&self) {
        let _guard = self.lifecycle_lock.lock().await;

        let (seq_snap, transport_epoch, target) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.capture_rt_handle();
            let active = st.desired_lifecycle == DesiredLifecycle::Active
                && st.applied_lifecycle == DesiredLifecycle::Active;
            let gen = st.latest_generation;
            core_log!(self, None, "p2p_network_changed", "active" => active, "gen" => gen);
            if !active {
                return;
            }
            let seq = st.lifecycle_seq;
            let epoch = st.transport_epoch;
            if gen > 0 && st.ready_generations.contains(&gen) && !st.dead_generations.contains_key(&gen)
            {
                let req_id = st.alloc_req_id();
                let (tx, rx) = oneshot::channel();
                st.resume_waiters.push(LifecycleAckWaiter {
                    generation: gen,
                    req_id,
                    tx,
                });
                (seq, epoch, Some((gen, req_id, rx)))
            } else {
                (seq, epoch, None)
            }
        };

        if let Some((gen, req_id, rx)) = target {
            let sent = encode_control(&json!({
                "op": "resume",
                "proto": IPC_PROTOCOL_VERSION,
                "req_id": req_id,
                "reason": "network_changed",
            }))
            .ok()
            .is_some_and(|frame| self.enqueue_control(transport_epoch, gen, frame).is_ok());
            if sent {
                let outcome = self
                    .await_lifecycle_ack(seq_snap, rx, Duration::from_secs(2))
                    .await;
                if matches!(
                    outcome,
                    LifecycleAckOutcome::Superseded | LifecycleAckOutcome::TimedOut
                ) {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = st.take_resume_waiter(gen, req_id);
                }
            } else {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let _ = st.take_resume_waiter(gen, req_id);
            }
        }
    }

    fn handle_ipc_bytes(self: &Arc<Self>, transport_epoch: u64, generation: u64, data: &[u8]) {
        let frames = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch
                || st.dead_generations.contains_key(&generation)
                || generation < st.latest_generation
            {
                return;
            }
            if generation > st.latest_generation {
                st.latest_generation = generation;
            }
            let dec = st.decoders.entry(generation).or_default();
            match dec.push(data) {
                Ok(frames) => frames,
                Err(e) => {
                    tracing::error!(generation, "P2P IPC framing error: {e}");
                    drop(st);
                    self.kill_generation(transport_epoch, generation, format!("IPC framing error: {e}"));
                    return;
                }
            }
        };
        for frame in frames {
            self.dispatch_frame(transport_epoch, generation, frame);
        }
    }

    fn dispatch_frame(self: &Arc<Self>, transport_epoch: u64, generation: u64, frame: Frame) {
        match frame.kind {
            FrameType::Control => self.handle_control(transport_epoch, generation, &frame.payload),
            FrameType::Data => {
                let (epoch_ok, stream) = {
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != transport_epoch {
                        (false, None)
                    } else {
                        (true, st.streams.get(&(generation, frame.stream_id)).cloned())
                    }
                };
                if !epoch_ok {
                    return;
                }
                if let Some(stream) = stream {
                    if stream.push_data(&frame.payload).is_err() {
                        tracing::warn!(
                            generation,
                            stream_id = frame.stream_id,
                            len = frame.payload.len(),
                            "P2P peer exceeded receive window; resetting stream"
                        );
                        let waker = {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            if st.transport_epoch != transport_epoch {
                                return;
                            }
                            st.streams.remove(&(generation, frame.stream_id));
                            st.remove_stream_waiter(generation, frame.stream_id)
                        };
                        if let Some(w) = waker {
                            w.wake();
                        }
                        if let Ok(rst) = encode_reset(frame.stream_id, "window_exceeded") {
                            let _ = self.enqueue_control(transport_epoch, generation, rst);
                        }
                    }
                } else if let Ok(rst) = encode_reset(frame.stream_id, "unknown_stream") {
                    let _ = self.enqueue_control(transport_epoch, generation, rst);
                }
            }
            FrameType::Eof => {
                let stream = {
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != transport_epoch {
                        return;
                    }
                    st.streams.get(&(generation, frame.stream_id)).cloned()
                };
                if let Some(stream) = stream {
                    stream.mark_read_eof();
                }
            }
            FrameType::Reset => {
                let reason = String::from_utf8_lossy(&frame.payload).into_owned();
                let reason = if reason.is_empty() {
                    "P2P stream reset by peer".into()
                } else {
                    reason
                };
                let (stream, waker) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != transport_epoch {
                        return;
                    }
                    let w = st.remove_stream_waiter(generation, frame.stream_id);
                    let s = st.streams.remove(&(generation, frame.stream_id));
                    (s, w)
                };
                if let Some(stream) = stream {
                    stream.reset(reason);
                }
                if let Some(w) = waker {
                    w.wake();
                }
            }
            FrameType::WindowUpdate => {
                if frame.payload.len() == 4 {
                    let delta = u32::from_be_bytes([
                        frame.payload[0],
                        frame.payload[1],
                        frame.payload[2],
                        frame.payload[3],
                    ]);
                    let stream = {
                        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.transport_epoch != transport_epoch {
                            return;
                        }
                        st.streams.get(&(generation, frame.stream_id)).cloned()
                    };
                    if let Some(stream) = stream {
                        stream.add_send_window(delta);
                    }
                }
            }
        }
    }

    fn handle_control(self: &Arc<Self>, transport_epoch: u64, generation: u64, payload: &[u8]) {
        let Ok(msg) = serde_json::from_slice::<Value>(payload) else {
            tracing::warn!(generation, "ignoring non-JSON P2P control frame");
            return;
        };
        let Some(op) = msg.get("op").and_then(Value::as_str) else {
            return;
        };
        match op {
            "ready" => {
                let proto = msg.get("proto").and_then(Value::as_u64).unwrap_or(0);
                if proto == u64::from(IPC_PROTOCOL_VERSION) {
                    let (waiters, is_susp, needs_reconcile, rt_opt) = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.transport_epoch != transport_epoch
                            || st.dead_generations.contains_key(&generation)
                        {
                            return;
                        }
                        st.ready_generations.insert(generation);
                        core_log!(self, None, "worklet_ready", "gen" => generation);
                        let is_susp = st.desired_lifecycle == DesiredLifecycle::Suspended;
                        let needs_reconcile =
                            is_susp || st.ipc_suspended_gens.contains(&generation);
                        let rt = tokio::runtime::Handle::try_current()
                            .ok()
                            .or_else(|| st.rt_handle.clone());
                        (
                            st.ready_waiters.remove(&generation).unwrap_or_default(),
                            is_susp,
                            needs_reconcile,
                            rt,
                        )
                    };
                    if needs_reconcile {
                        // Schedule lifecycle reconciliation under the single `lifecycle_lock` (I1).
                        if let Some(rt) = rt_opt {
                            let hub = self.clone();
                            rt.spawn(async move {
                                hub.reconcile_lifecycle(None).await;
                            });
                        }
                    }
                    for rw in waiters {
                        let _ = rw.tx.send(if is_susp {
                            Err(P2pDialError::suspended())
                        } else {
                            Ok(())
                        });
                    }
                } else {
                    let err = P2pDialError::new(
                        P2pDialErrorKind::Fatal,
                        format!("Incompatible P2P worklet protocol version {proto}."),
                        Some("PROTO_MISMATCH"),
                    );
                    tracing::error!(generation, proto, "incompatible P2P worklet protocol version");
                    self.kill_generation_with_error(transport_epoch, generation, err);
                }
            }
            "opened" => {
                let req_id = msg.get("req_id").and_then(Value::as_u64).unwrap_or(0);
                let stream_id = msg.get("stream_id").and_then(Value::as_u64).unwrap_or(0) as u32;
                let (epoch_ok, pending) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != transport_epoch {
                        (false, None)
                    } else {
                        (true, st.pending_opens.remove(&(generation, req_id)))
                    }
                };
                if !epoch_ok {
                    return;
                }
                match pending {
                    Some(p) if p.stream_id == stream_id => {
                        let _ = p.tx.send(Ok(()));
                    }
                    Some(p) => {
                        let _ = p.tx.send(Err(P2pDialError::new(P2pDialErrorKind::DhtUnavailable, "P2P stream id mismatch in open reply.", Some("STREAM_ID_MISMATCH"))));
                        if stream_id != 0 {
                            if let Ok(rst) = encode_reset(stream_id, "stream_id_mismatch") {
                                let _ = self.enqueue_control(transport_epoch, generation, rst);
                            }
                        }
                    }
                    None => {
                        // Defensive RESET for an unexpected/cancelled/closed open reply (I3).
                        if stream_id != 0 {
                            if let Ok(rst) = encode_reset(stream_id, "unknown_open") {
                                let _ = self.enqueue_control(transport_epoch, generation, rst);
                            }
                        }
                    }
                }
            }
            "open_error" => {
                let req_id = msg.get("req_id").and_then(Value::as_u64).unwrap_or(0);
                let code = msg.get("code").and_then(Value::as_str).unwrap_or("INTERNAL");
                let detail = msg.get("message").and_then(Value::as_str).unwrap_or("");
                let retry_after_ms = msg.get("retry_after_ms").and_then(Value::as_u64);
                let (pending, waker) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.transport_epoch != transport_epoch {
                        return;
                    }
                    let p = st.pending_opens.remove(&(generation, req_id));
                    let w = p.as_ref().and_then(|p| {
                        st.streams.remove(&(generation, p.stream_id));
                        st.remove_stream_waiter(generation, p.stream_id)
                    });
                    (p, w)
                };
                if let Some(w) = waker {
                    w.wake();
                }
                if let Some(p) = pending {
                    let _ = p.tx.send(Err(P2pDialError::from_worklet_code(
                        code,
                        detail,
                        p.for_invite,
                    ).with_retry_after(retry_after_ms)));
                }
            }
            "suspended" => {
                if let Some(req_id) = msg.get("req_id").and_then(Value::as_u64) {
                    let waiter = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.transport_epoch != transport_epoch {
                            return;
                        }
                        st.take_suspend_waiter(generation, req_id)
                    };
                    if let Some(tx) = waiter {
                        let _ = tx.send(true);
                    }
                }
            }
            "resumed" => {
                if let Some(req_id) = msg.get("req_id").and_then(Value::as_u64) {
                    let waiter = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.transport_epoch != transport_epoch {
                            return;
                        }
                        st.take_resume_waiter(generation, req_id)
                    };
                    if let Some(tx) = waiter {
                        let _ = tx.send(true);
                    }
                }
            }
            "fatal" => {
                let detail = msg
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("P2P worklet reported a fatal error");
                tracing::error!(generation, "P2P worklet fatal error: {detail}");
                self.kill_generation(transport_epoch, generation, detail.to_owned());
            }
            "diagnostics" => {
                if let Some(req_id) = msg.get("req_id").and_then(Value::as_u64) {
                    let waiter = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st.transport_epoch != transport_epoch {
                            return;
                        }
                        st.diagnostics_waiters.remove(&(generation, req_id))
                    };
                    if let Some(tx) = waiter {
                        let _ = tx.send(msg);
                    }
                }
            }
            "pong" => {}
            other => {
                tracing::debug!(generation, op = other, "ignoring unknown P2P control op");
            }
        }
    }

    fn handle_worklet_closed_for_epoch(
        &self,
        transport_epoch: u64,
        generation: u64,
        reason: Option<String>,
    ) -> bool {
        let msg = reason.unwrap_or_else(|| "P2P worklet stopped".into());
        let err = P2pDialError::new(P2pDialErrorKind::DhtUnavailable, msg, Some("WORKLET_CLOSED"));
        self.handle_worklet_closed_with_error(transport_epoch, generation, err)
    }

    fn handle_worklet_closed_with_error(
        &self,
        transport_epoch: u64,
        generation: u64,
        err: P2pDialError,
    ) -> bool {
        let msg = err.message.clone();
        let (streams, opens, ready_waiters, susp, resm, write_wakers) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.transport_epoch != transport_epoch || st.dead_generations.contains_key(&generation)
            {
                return false;
            }
            st.dead_generations.insert(generation, err.clone());
            let code_tok = if err.raw_code.as_deref() == Some("PROTO_MISMATCH") {
                "proto_mismatch"
            } else {
                "worklet_closed"
            };
            core_log!(self, None, "worklet_exit", "gen" => generation, "code" => code_tok);
            st.ready_generations.remove(&generation);
            st.ipc_suspended_gens.remove(&generation);
            st.decoders.remove(&generation);
            let write_wakers = st
                .outbound
                .remove(&generation)
                .map(|mut q| q.take_all_waiters())
                .unwrap_or_default();
            let stream_keys: Vec<(u64, u32)> = st
                .streams
                .keys()
                .copied()
                .filter(|(g, _)| *g == generation)
                .collect();
            let mut streams = Vec::with_capacity(stream_keys.len());
            for k in stream_keys {
                if let Some(s) = st.streams.remove(&k) {
                    streams.push(s);
                }
            }
            let open_keys: Vec<(u64, u64)> = st
                .pending_opens
                .keys()
                .copied()
                .filter(|(g, _)| *g == generation)
                .collect();
            let mut opens = Vec::with_capacity(open_keys.len());
            for k in open_keys {
                if let Some(p) = st.pending_opens.remove(&k) {
                    opens.push(p);
                }
            }
            st.diagnostics_waiters.retain(|(g, _), _| *g != generation);
            let ready_waiters = st.ready_waiters.remove(&generation).unwrap_or_default();
            let susp = st.take_suspend_waiters_for_gen(generation);
            let resm = st.take_resume_waiters_for_gen(generation);
            (streams, opens, ready_waiters, susp, resm, write_wakers)
        };

        for s in streams {
            s.reset(msg.clone());
        }
        wake_all(write_wakers);
        for p in opens {
            let _ = p.tx.send(Err(err.clone()));
        }
        for rw in ready_waiters {
            let _ = rw.tx.send(Err(err.clone()));
        }
        for tx in susp {
            let _ = tx.send(false);
        }
        for tx in resm {
            let _ = tx.send(false);
        }
        true
    }
}

/// One bidirectional, flow-controlled P2P stream implementing `AsyncRead + AsyncWrite`.
pub struct P2pStream {
    hub: Arc<P2pHub>,
    shared: Arc<StreamShared>,
}

impl P2pStream {
    pub fn generation(&self) -> u64 {
        self.shared.generation
    }

    pub fn stream_id(&self) -> u32 {
        self.shared.stream_id
    }

    fn closed_io_err(&self, fallback: &str) -> io::Error {
        let msg = self
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_error
            .clone()
            .unwrap_or_else(|| fallback.to_owned());
        io::Error::new(io::ErrorKind::BrokenPipe, msg)
    }

    /// Try to push one stream frame (`DATA` or `EOF`) into the hub outbound queue; returns
    /// `Poll::Pending` (parked in `OutboundQueue::stream_waiters`) when the queue is full or
    /// backpressured, or `Poll::Ready(Err)` if the stream or generation is dead.
    fn poll_enqueue_frame(&self, cx: &mut Context<'_>, bytes: Vec<u8>) -> Poll<io::Result<()>> {
        let mut hub_st = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
        if hub_st.transport_epoch != self.shared.transport_epoch {
            drop(hub_st);
            return Poll::Ready(Err(self.closed_io_err("P2P transport shut down.")));
        }
        if let Some(err) = hub_st.dead_generations.get(&self.shared.generation) {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err.message.clone())));
        }
        if !hub_st.streams.contains_key(&(self.shared.generation, self.shared.stream_id)) {
            drop(hub_st);
            return Poll::Ready(Err(self.closed_io_err("P2P stream closed")));
        }
        let q = hub_st.outbound.entry(self.shared.generation).or_default();
        if !q.can_accept_stream_frame() {
            q.stream_waiters.insert(self.shared.stream_id, cx.waker().clone());
            return Poll::Pending;
        }
        q.frames.push_back(OutboundFrame {
            bytes,
            stream_id: Some(self.shared.stream_id),
        });
        q.stream_frames += 1;
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for P2pStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut window_delta = 0u32;
        let result = {
            let mut st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !st.inbound.is_empty() {
                let to_read = buf.remaining().min(st.inbound.len());
                let (first, second) = st.inbound.as_slices();
                let n1 = to_read.min(first.len());
                buf.put_slice(&first[..n1]);
                let n2 = to_read - n1;
                if n2 > 0 {
                    buf.put_slice(&second[..n2]);
                }
                st.inbound.drain(..to_read);
                st.unacked_read = st.unacked_read.saturating_add(to_read as u32);
                if st.unacked_read >= WINDOW_REFILL_THRESHOLD && !st.read_eof && !st.closed {
                    window_delta = st.unacked_read;
                    st.unacked_read = 0;
                    st.granted_rx_credit = st.granted_rx_credit.saturating_add(window_delta);
                }
                Poll::Ready(Ok(()))
            } else if st.read_eof {
                Poll::Ready(Ok(()))
            } else if let Some(ref err) = st.reset_error {
                Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionReset, err.clone())))
            } else {
                st.read_waker = Some(cx.waker().clone());
                Poll::Pending
            }
        };
        if window_delta > 0 {
            let queued = encode_window_update(self.shared.stream_id, window_delta)
                .ok()
                .is_some_and(|frame| {
                    self.hub
                        .enqueue_control(
                            self.shared.transport_epoch,
                            self.shared.generation,
                            frame,
                        )
                        .is_ok()
                });
            if !queued {
                // Roll back credit accounting if the control frame could not be accepted into the queue.
                let mut st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.unacked_read = st.unacked_read.saturating_add(window_delta);
                st.granted_rx_credit = st.granted_rx_credit.saturating_sub(window_delta);
            }
        }
        result
    }
}

impl AsyncWrite for P2pStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let n = {
            let mut st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref err) = st.reset_error {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err.clone())));
            }
            if st.write_eof_sent || st.closed {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "P2P stream write half already closed",
                )));
            }
            if st.send_window == 0 {
                st.write_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            buf.len().min(MAX_FRAME_PAYLOAD).min(st.send_window as usize)
        };

        let frame = encode_frame(FrameType::Data, self.shared.stream_id, &buf[..n])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        match self.poll_enqueue_frame(cx, frame) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {}
        }

        // Frame accepted into hub outbound queue (I2): commit send window credit and drive the
        // drainer, returning `Ok(n)`. Any subsequent transport failure kills the generation and
        // surfaces on the next `write`/`flush`/`shutdown`/`read` so callers never misclassify
        // accepted bytes as "not sent".
        {
            let mut st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.send_window = st.send_window.saturating_sub(n as u32);
        }
        let _ = self
            .hub
            .drain_outbound(self.shared.transport_epoch, self.shared.generation);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        {
            let st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref err) = st.reset_error {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err.clone())));
            }
        }
        let mut hub_st = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
        if hub_st.transport_epoch != self.shared.transport_epoch {
            drop(hub_st);
            return Poll::Ready(Err(self.closed_io_err("P2P transport shut down.")));
        }
        if let Some(err) = hub_st.dead_generations.get(&self.shared.generation) {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err.message.clone())));
        }
        if !hub_st.streams.contains_key(&(self.shared.generation, self.shared.stream_id)) {
            drop(hub_st);
            return Poll::Ready(Err(self.closed_io_err("P2P stream closed")));
        }
        if hub_st
            .outbound
            .get(&self.shared.generation)
            .is_some_and(|q| q.has_stream_frames(self.shared.stream_id))
        {
            hub_st
                .outbound
                .entry(self.shared.generation)
                .or_default()
                .stream_waiters
                .insert(self.shared.stream_id, cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let already_queued = {
            let st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref err) = st.reset_error {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err.clone())));
            }
            st.write_eof_sent
        };
        if !already_queued {
            let frame = encode_eof(self.shared.stream_id)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            match self.poll_enqueue_frame(cx, frame) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
            // EOF accepted into hub outbound queue (I2): commit `write_eof_sent`, drive the
            // drainer, and let `poll_flush` verify delivery or surface any generation death.
            {
                let mut st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.write_eof_sent = true;
            }
            let _ = self
                .hub
                .drain_outbound(self.shared.transport_epoch, self.shared.generation);
        }
        self.poll_flush(cx)
    }
}

impl Drop for P2pStream {
    fn drop(&mut self) {
        let send_reset = {
            let mut st = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            let clean = st.read_eof && st.write_eof_sent;
            let already_reset = st.reset_error.is_some();
            st.closed = true;
            !clean && !already_reset
        };
        let (epoch_matches, waker) = {
            let mut hub_st = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
            if hub_st.transport_epoch != self.shared.transport_epoch {
                (false, None)
            } else {
                hub_st
                    .streams
                    .remove(&(self.shared.generation, self.shared.stream_id));
                (
                    true,
                    hub_st.remove_stream_waiter(self.shared.generation, self.shared.stream_id),
                )
            }
        };
        if let Some(w) = waker {
            w.wake();
        }
        if epoch_matches && send_reset {
            if let Ok(frame) = encode_reset(self.shared.stream_id, "closed") {
                let _ = self.hub.enqueue_control(
                    self.shared.transport_epoch,
                    self.shared.generation,
                    frame,
                );
            }
        }
    }
}
