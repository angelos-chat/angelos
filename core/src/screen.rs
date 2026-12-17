//! Bot Screen, view only (desktop `plugins/hermes-bots/screen-connection.ts`, `screen-state.ts`,
//! `screen-pane.tsx`): a bot's headless desktop on the gateway host, watched, never driven.
//!
//! Two legs share the gateway's origin. `display.*` JSON-RPC rides the gateway socket, every call
//! scoped by `profile` (`tui_gateway/methods_display.py`, `@_profile_scoped`). The pixels ride a
//! sibling WebSocket to `/api/display/ws` (`hermes_cli/web_routers/display.py`), at the same
//! origin and through the same SSH tunnel port as `/api/ws`, opened with the single-use 30 s
//! ticket `display.observe` mints (`?display_ticket=` only: the gateway's own `token` / `ticket`
//! never rides it, and no `Origin` header is sent). The bridge copies raw RFB both ways; the
//! decoder is [`crate::rfb`]. This client never sends input, never takes or hands back the lease,
//! and never installs, stops or switches the screen.
//!
//! Every dial spends a fresh ticket. A bridge close 4401 (ticket refused) or 4000 (control taken:
//! a watcher is never the holder, so it only means "observe again") re-observes on its own, a few
//! rapid times at most; any other end is reported and left to the app (Reconnect).

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::client::{params, HermesClient};
use crate::connection::Connection;
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field, str_list};
use crate::rfb::RfbClient;

/// The bridge's route beside `/api/ws` (`display.observe` names it as `path`; it is fixed here,
/// so no URL from a response is ever dialled).
pub const DISPLAY_SOCKET_PATH: &str = "/api/display/ws";
/// `display.start` blocks until Xvnc and Xfce are up (15–20 s on a cold host).
const START_TIMEOUT_MS: u64 = 45_000;
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// At most ~15 frame updates a second reach the app; the dirty region in between is merged.
const FRAME_INTERVAL: Duration = Duration::from_millis(66);
/// Bridge close codes (`web_routers/display.py`).
const CLOSE_CONTROL_TAKEN: u16 = 4000;
const CLOSE_NOT_RUNNING: u16 = 4001;
const CLOSE_TICKET_REFUSED: u16 = 4401;
const CLOSE_NOT_ALLOWED: u16 = 4403;
const CLOSE_PROTOCOL: u16 = 1003;
/// Re-observes after 4401 / 4000 within this long of the dial count toward the budget
/// (desktop `EVICTION_LOOP_WINDOW_MS`, `MAX_RAPID_EVICTIONS`).
const RAPID_WINDOW: Duration = Duration::from_secs(10);
const MAX_RAPID_RETRIES: u32 = 3;
/// The generation a closed screen holds: no attach matches it.
const CLOSED: u64 = u64::MAX;

// MARK: - Records

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DisplayLeaseHolder {
    Agent,
    Human,
}

/// Who drives the screen (`tui_gateway/contracts/display.py` `DisplayLease`). The holder's viewer
/// id never leaves the gateway; `viewer_hash` lets a holder recognise itself.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DisplayLease {
    pub holder: DisplayLeaseHolder,
    pub viewer_hash: Option<String>,
    /// Unix seconds.
    pub since: f64,
    /// Moves on every real transition: a lease with a lower epoch is news about the past.
    pub epoch: i64,
    pub reason: String,
}

/// `display.status` (`DisplayStatus`): the screen's runtime, its lease, and the profile key events
/// for it carry. The fields only the install and image-switch flows read are left out.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DisplayStatus {
    pub profile: String,
    /// A Linux gateway host (or a sandbox) that can give the bot a screen.
    pub supported: bool,
    pub installed: bool,
    pub missing: Vec<String>,
    pub running: bool,
    pub pid: Option<i64>,
    /// The X display (`:20`).
    pub display: Option<String>,
    /// `1280x800`.
    pub geometry: String,
    /// The package command to run on the host when it is not installed.
    pub install_command: Option<String>,
    pub browser: Option<String>,
    /// Why `display.start` would refuse now (host memory); shown instead of Start.
    pub blocker: Option<String>,
    pub memory_available_mb: Option<i64>,
    pub memory_limit_mb: Option<i64>,
    /// `gateway`, or `terminal:<backend>` when the screen lives in the terminal's sandbox.
    pub placement: String,
    pub lease: DisplayLease,
    /// The profile's home key, which every `display.*` event names.
    pub profile_key: String,
}

/// A `display.*` broadcast that concerns one screen ([`display_event_for_screen`]).
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum DisplayEvent {
    Status { status: DisplayStatus },
    Lease { lease: DisplayLease },
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ScreenState {
    /// Observing and dialling (also between automatic re-observes).
    Connecting,
    /// Frames are flowing; the screen is `width × height` (again on a resize).
    Live { width: u32, height: u32 },
    /// The stream ended and will not come back by itself. `code` is the bridge's close code when
    /// it closed it (4001: the screen is not running; 1003: the bridge refused a message).
    Ended { reason: String, code: Option<u16> },
}

/// The byte order of [`ScreenUpdate::pixels`], chosen by the app ([`BotScreen::set_pixel_format`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Enum)]
pub enum ScreenPixelFormat {
    /// `B G R 0xFF`: CoreGraphics `byteOrder32Little | noneSkipFirst` (macOS).
    #[default]
    Bgra,
    /// `R G B 0xFF`: Android `Bitmap.Config.ARGB_8888`, which `copyPixelsFromBuffer` reads as
    /// `R G B A` bytes.
    Rgba,
}

/// Rewrite `B G R X` pixels (the decoder's order, [`crate::rfb`]) in place as `format`.
pub(crate) fn convert_pixels(pixels: &mut [u8], format: ScreenPixelFormat) {
    if format == ScreenPixelFormat::Rgba {
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
    }
}

/// A changed region of the screen. Pixels are in the screen's [`ScreenPixelFormat`] (`B G R 0xFF`
/// unless the app chose another), `width × height` of them, rows packed. When
/// `frame_width × frame_height` differs from what the app holds, the screen was resized and this
/// update covers all of it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScreenUpdate {
    pub frame_width: u32,
    pub frame_height: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Receives one screen's stream. Called from background tasks: implementations hop to their UI
/// thread themselves, must not block, and must not call back into the [`BotScreen`].
#[uniffi::export(callback_interface)]
pub trait ScreenListener: Send + Sync {
    fn on_screen_state(&self, state: ScreenState);
    /// The status each `display.observe` answered with (the lease and geometry at that dial).
    fn on_screen_status(&self, status: DisplayStatus);
    /// At most ~15 a second.
    fn on_screen_frame(&self, update: ScreenUpdate);
}

// MARK: - Parsing

fn profile_params(profile: &str) -> crate::canonical::Params {
    params(json!({"profile": profile}))
}

fn display_lease(v: Option<&Value>) -> Option<DisplayLease> {
    let v = v.filter(|v| v.is_object())?;
    Some(DisplayLease {
        holder: if v.get("holder").and_then(Value::as_str) == Some("human") { DisplayLeaseHolder::Human } else { DisplayLeaseHolder::Agent },
        viewer_hash: opt_str_field(v, "viewer_hash"),
        since: v.get("since").and_then(Value::as_f64).unwrap_or(0.0),
        epoch: v.get("epoch").and_then(Value::as_i64).unwrap_or(0),
        reason: str_field(v, "reason"),
    })
}

/// A `DisplayStatus` (also the shape of `display.observe` / `display.start` results and of the
/// `display.status` event); `None` without a `profile_key`.
pub(crate) fn display_status(v: &Value) -> Option<DisplayStatus> {
    let profile_key = opt_str_field(v, "profile_key")?;
    let flag = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
    let int = |key: &str| v.get(key).and_then(Value::as_i64);
    Some(DisplayStatus {
        profile: str_field(v, "profile"),
        supported: flag("supported"),
        installed: flag("installed"),
        missing: str_list(v.get("missing")),
        running: flag("running"),
        pid: int("pid"),
        display: opt_str_field(v, "display"),
        geometry: str_field(v, "geometry"),
        install_command: opt_str_field(v, "install_command"),
        browser: opt_str_field(v, "browser"),
        blocker: opt_str_field(v, "blocker").map(|b| b.trim().to_owned()).filter(|b| !b.is_empty()),
        memory_available_mb: int("memory_available_mb"),
        memory_limit_mb: int("memory_limit_mb"),
        placement: opt_str_field(v, "placement").unwrap_or_else(|| "gateway".into()),
        lease: display_lease(v.get("lease")).unwrap_or(DisplayLease {
            holder: DisplayLeaseHolder::Agent,
            viewer_hash: None,
            since: 0.0,
            epoch: 0,
            reason: String::new(),
        }),
        profile_key,
    })
}

/// A `display.status` / `display.lease` broadcast (`event_type`, `payload_json` as the gateway
/// listener hands them over) read for the screen whose last status named `profile_key`, holding a
/// lease of `lease_epoch`. `None` when it is about another screen, unreadable, or a lease older
/// than the one held (a slower message about the past, desktop `isOlderLease`). Two hosts can
/// share a home path, so the caller also checks the event came from the bot's own gateway.
#[uniffi::export]
pub fn display_event_for_screen(event_type: String, payload_json: String, profile_key: String, lease_epoch: Option<i64>) -> Option<DisplayEvent> {
    if profile_key.is_empty() {
        return None;
    }
    let payload: Value = serde_json::from_str(&payload_json).ok()?;
    if payload.get("profile_key").and_then(Value::as_str) != Some(profile_key.as_str()) {
        return None;
    }
    match event_type.as_str() {
        "display.status" => display_status(&payload).map(|status| DisplayEvent::Status { status }),
        "display.lease" => {
            let lease = display_lease(payload.get("lease"))?;
            if lease_epoch.is_some_and(|held| lease.epoch < held) {
                return None;
            }
            Some(DisplayEvent::Lease { lease })
        }
        _ => None,
    }
}

/// `ws(s)://<gateway origin><prefix>/api/display/ws?display_ticket=<ticket>` for the REST base of
/// the gateway's `/api/ws` (desktop `resolveScreenWsUrl`, `stripGatewayCredential`).
pub(crate) fn display_socket_url(base: &Url, ticket: &str) -> Result<Url> {
    let mut url = base.clone();
    let scheme = if base.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme).map_err(|_| HermesError::InvalidConfig { message: format!("cannot dial the screen at {base}") })?;
    let prefix = base.path().trim_end_matches('/').to_owned();
    url.set_path(&format!("{prefix}{DISPLAY_SOCKET_PATH}"));
    url.set_query(None);
    url.set_fragment(None);
    url.query_pairs_mut().append_pair("display_ticket", ticket);
    Ok(url)
}

fn error_text(e: &HermesError) -> String {
    match e {
        HermesError::Rpc { message, .. } | HermesError::Refused { message, .. } | HermesError::Unavailable { message } => message.clone(),
        other => other.to_string(),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// MARK: - The stream

/// How one attach ended.
enum Outcome {
    /// Closed or replaced by the app.
    Stopped,
    /// Observe again (4401, 4000).
    Retry { reason: String, code: u16 },
    Ended { reason: String, code: Option<u16> },
}

enum Inbound {
    Data(Vec<u8>),
    Closed(Option<(u16, String)>),
    Failed(String),
}

fn closed_outcome(frame: Option<(u16, String)>) -> Outcome {
    let Some((code, reason)) = frame else {
        return Outcome::Ended { reason: "Screen stream ended".into(), code: None };
    };
    let reason = reason.trim().to_owned();
    match code {
        CLOSE_TICKET_REFUSED => Outcome::Retry { reason: "The gateway refused the screen ticket (missing, expired or used).".into(), code },
        CLOSE_CONTROL_TAKEN => Outcome::Retry { reason: "Another viewer took control. Watching only.".into(), code },
        CLOSE_NOT_RUNNING => Outcome::Ended { reason: "The bot's screen is not running.".into(), code: Some(code) },
        CLOSE_PROTOCOL => Outcome::Ended { reason: format!("The gateway refused a message from this viewer ({reason})."), code: Some(code) },
        _ if reason.is_empty() => Outcome::Ended { reason: "Screen stream ended".into(), code: Some(code) },
        _ => Outcome::Ended { reason: format!("Screen stream ended: {reason}"), code: Some(code) },
    }
}

fn dial_failure(e: tokio_tungstenite::tungstenite::Error) -> Outcome {
    match &e {
        tokio_tungstenite::tungstenite::Error::Http(response) if matches!(response.status().as_u16(), 401 | 403) => Outcome::Ended {
            reason: format!("The gateway refused the screen connection (HTTP {}).", response.status().as_u16()),
            code: Some(CLOSE_NOT_ALLOWED),
        },
        _ => Outcome::Ended { reason: format!("Could not reach the screen: {e}"), code: None },
    }
}

/// Resolves once the attach of generation `generation` is no longer the current one.
async fn superseded(stop: &mut watch::Receiver<u64>, generation: u64) {
    loop {
        if *stop.borrow_and_update() != generation {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

struct Screen {
    conn: Arc<Connection>,
    profile: String,
    listener: Box<dyn ScreenListener>,
    runtime: tokio::runtime::Handle,
    /// The current attach's generation ([`CLOSED`] once closed). Written under `gate`.
    run: watch::Sender<u64>,
    /// Held while talking to the listener and while closing, so nothing reaches the listener
    /// after `close` returns.
    gate: Mutex<()>,
    state: Mutex<ScreenState>,
    /// The current attach's decoder (for `snapshot`).
    decoder: Mutex<Option<Arc<Mutex<RfbClient>>>>,
    /// The byte order handed to the listener and `snapshot`.
    format: Mutex<ScreenPixelFormat>,
}

impl Screen {
    /// Call the listener if `generation` is still the current attach.
    fn emit(&self, generation: u64, f: impl FnOnce(&dyn ScreenListener)) {
        let _gate = lock(&self.gate);
        if *self.run.borrow() == generation {
            f(self.listener.as_ref());
        }
    }

    fn set_state(&self, generation: u64, state: ScreenState) {
        let _gate = lock(&self.gate);
        if *self.run.borrow() != generation {
            return;
        }
        *lock(&self.state) = state.clone();
        self.listener.on_screen_state(state);
    }

    fn close(&self) {
        let _gate = lock(&self.gate);
        if *self.run.borrow() == CLOSED {
            return;
        }
        self.run.send_replace(CLOSED);
        *lock(&self.state) = ScreenState::Ended { reason: "Closed".into(), code: Some(1000) };
    }

    /// Start a new attach, superseding the current one (which closes its stream with 1000).
    fn spawn(self: &Arc<Self>) {
        let generation = {
            let _gate = lock(&self.gate);
            let current = *self.run.borrow();
            if current == CLOSED {
                return;
            }
            let next = current.wrapping_add(1) % CLOSED;
            self.run.send_replace(next);
            next
        };
        let this = self.clone();
        self.runtime.spawn(async move { this.run_attaches(generation).await });
    }

    async fn run_attaches(self: Arc<Self>, generation: u64) {
        let mut stop = self.run.subscribe();
        let mut rapid = 0u32;
        loop {
            self.set_state(generation, ScreenState::Connecting);
            let began = Instant::now();
            match self.attach(generation, &mut stop).await {
                Outcome::Stopped => return,
                Outcome::Retry { reason, code } => {
                    rapid = if began.elapsed() < RAPID_WINDOW { rapid + 1 } else { 1 };
                    if rapid > MAX_RAPID_RETRIES {
                        self.set_state(generation, ScreenState::Ended { reason, code: Some(code) });
                        return;
                    }
                    tracing::debug!(profile = %self.profile, code, "screen stream closed; observing again");
                }
                Outcome::Ended { reason, code } => {
                    self.set_state(generation, ScreenState::Ended { reason, code });
                    return;
                }
            }
        }
    }

    async fn observe(&self) -> Result<(String, Option<DisplayStatus>)> {
        let v = self.conn.call("display.observe", profile_params(&self.profile)).await?;
        let ticket = opt_str_field(&v, "ticket").ok_or_else(|| HermesError::Protocol { message: "display.observe gave no ticket".into() })?;
        Ok((ticket, display_status(&v)))
    }

    /// One attach: a fresh ticket, a dial, and the stream until it ends.
    async fn attach(&self, generation: u64, stop: &mut watch::Receiver<u64>) -> Outcome {
        let observed = tokio::select! {
            biased;
            _ = superseded(stop, generation) => return Outcome::Stopped,
            observed = self.observe() => observed,
        };
        let (ticket, status) = match observed {
            Ok(observed) => observed,
            Err(e) => return Outcome::Ended { reason: error_text(&e), code: None },
        };
        if let Some(status) = status {
            self.emit(generation, |l| l.on_screen_status(status));
        }
        let Some(target) = self.conn.http_target() else {
            return Outcome::Ended { reason: HermesError::NotConnected.to_string(), code: None };
        };
        let url = match display_socket_url(&target.base, &ticket) {
            Ok(url) => url,
            Err(e) => return Outcome::Ended { reason: error_text(&e), code: None },
        };
        // A plain client request: no `Origin`, no subprotocol, no gateway credential.
        let request = match url.as_str().into_client_request() {
            Ok(request) => request,
            Err(e) => return Outcome::Ended { reason: e.to_string(), code: None },
        };
        let dial = tokio::time::timeout(
            DIAL_TIMEOUT,
            async {
                let stream = if let Some(p2p) = &target.p2p {
                    Some(
                        p2p.open_boxed_stream(DIAL_TIMEOUT)
                            .await
                            .map_err(|e| std::io::Error::other(e.message))?,
                    )
                } else if let Some(endpoint) = &target.ssh {
                    Some(endpoint.open().await.map_err(|e| std::io::Error::other(e.to_string()))?)
                } else {
                    None
                };
                crate::tls::connect_websocket_on(request, target.pinned_ca_pem.as_deref(), stream).await
            },
        );
        let mut cancel = target.cancel.clone();
        if *cancel.borrow() {
            return Outcome::Ended { reason: HermesError::NotConnected.to_string(), code: None };
        }
        let socket = tokio::select! {
            biased;
            _ = superseded(stop, generation) => return Outcome::Stopped,
            _ = crate::http::wait_cancelled(&mut cancel) => return Outcome::Ended { reason: "Screen stream ended: connection closed".into(), code: None },
            dialed = dial => match dialed {
                Err(_) => return Outcome::Ended { reason: "The screen did not answer in time.".into(), code: None },
                Ok(Err(e)) => return dial_failure(e),
                Ok(Ok((socket, _))) => socket,
            },
        };
        tracing::info!(profile = %self.profile, "screen stream open at {}", crate::client::redacted(&url));
        self.stream(generation, socket, stop, &mut cancel).await
    }

    async fn stream(
        &self,
        generation: u64,
        socket: crate::tls::WebSocket,
        stop: &mut watch::Receiver<u64>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Outcome {
        let (mut sink, mut source) = socket.split();
        // Bounded: a slow decoder holds the socket back instead of buffering without end.
        let (tx, mut rx) = mpsc::channel::<Inbound>(64);
        let reader = tokio::spawn(async move {
            while let Some(message) = source.next().await {
                let inbound = match message {
                    Ok(Message::Binary(bytes)) => Inbound::Data(bytes),
                    Ok(Message::Close(frame)) => Inbound::Closed(frame.map(|f| (u16::from(f.code), f.reason.into_owned()))),
                    Ok(Message::Text(_)) => Inbound::Failed("the bridge sent text; the stream carries only RFB bytes".into()),
                    Ok(_) => continue,
                    Err(e) => Inbound::Failed(e.to_string()),
                };
                let last = !matches!(inbound, Inbound::Data(_));
                if tx.send(inbound).await.is_err() || last {
                    return;
                }
            }
            let _ = tx.send(Inbound::Failed("the connection was lost".into())).await;
        });
        let decoder = Arc::new(Mutex::new(RfbClient::new()));
        {
            let _gate = lock(&self.gate);
            if *self.run.borrow() == generation {
                *lock(&self.decoder) = Some(decoder.clone());
            }
        }
        let mut tick = tokio::time::interval(FRAME_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut shown: Option<(u32, u32)> = None;
        let normal_close = || Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() }));
        let outcome = loop {
            tokio::select! {
                biased;
                _ = superseded(stop, generation) => {
                    let _ = sink.send(normal_close()).await;
                    // Let the bridge answer, so the close handshake completes.
                    let _ = tokio::time::timeout(Duration::from_secs(1), async {
                        while let Some(Inbound::Data(_)) = rx.recv().await {}
                    }).await;
                    break Outcome::Stopped;
                }
                _ = crate::http::wait_cancelled(cancel) => {
                    let _ = sink.send(normal_close()).await;
                    break Outcome::Ended { reason: "Screen stream ended: connection closed".into(), code: None };
                }
                inbound = rx.recv() => match inbound {
                    Some(Inbound::Data(bytes)) => {
                        let fed = {
                            let mut rfb = lock(&decoder);
                            rfb.feed(&bytes).map(|reply| (reply, rfb.is_ready().then(|| rfb.size())))
                        };
                        match fed {
                            Ok((reply, size)) => {
                                if !reply.is_empty() && sink.send(Message::Binary(reply)).await.is_err() {
                                    break Outcome::Ended { reason: "Screen stream ended: the connection was lost".into(), code: None };
                                }
                                if let Some((width, height)) = size.filter(|s| shown != Some(*s)) {
                                    shown = Some((width, height));
                                    self.set_state(generation, ScreenState::Live { width, height });
                                }
                            }
                            Err(e) => {
                                let _ = sink.send(normal_close()).await;
                                break Outcome::Ended { reason: e.0, code: None };
                            }
                        }
                    }
                    Some(Inbound::Closed(frame)) => break closed_outcome(frame),
                    Some(Inbound::Failed(message)) => break Outcome::Ended { reason: format!("Screen stream ended: {message}"), code: None },
                    None => break Outcome::Ended { reason: "Screen stream ended".into(), code: None },
                },
                _ = tick.tick() => self.emit_frame(generation, &decoder),
            }
        };
        reader.abort();
        outcome
    }

    fn emit_frame(&self, generation: u64, decoder: &Mutex<RfbClient>) {
        let format = *lock(&self.format);
        let update = {
            let mut rfb = lock(decoder);
            let (frame_width, frame_height) = rfb.size();
            rfb.framebuffer.take_dirty().map(|(r, mut pixels)| {
                convert_pixels(&mut pixels, format);
                ScreenUpdate { frame_width, frame_height, x: r.x, y: r.y, width: r.width, height: r.height, pixels }
            })
        };
        if let Some(update) = update {
            self.emit(generation, |l| l.on_screen_frame(update));
        }
    }
}

/// One bot's screen stream, watched ([`HermesClient::open_bot_screen`]). Dropping it closes it.
#[derive(uniffi::Object)]
pub struct BotScreen {
    inner: Arc<Screen>,
}

#[uniffi::export]
impl BotScreen {
    // Not `close`: every generated Kotlin object already has `close()`, from `AutoCloseable`.
    /// Close the stream (WebSocket close 1000). Nothing reaches the listener after this returns.
    pub fn close_stream(&self) {
        self.inner.close();
    }

    /// Start over with a fresh `display.observe` and a new stream (Reconnect, a gateway that came
    /// back). The current stream, if any, is closed first.
    pub fn reconnect(&self) {
        self.inner.spawn();
    }

    pub fn state(&self) -> ScreenState {
        lock(&self.inner.state).clone()
    }

    /// The whole screen as it is now (`None` before the stream's first `ServerInit`).
    pub fn snapshot(&self) -> Option<ScreenUpdate> {
        let format = *lock(&self.inner.format);
        let decoder = lock(&self.inner.decoder).clone()?;
        let rfb = lock(&decoder);
        let (width, height) = rfb.size();
        if width == 0 || height == 0 {
            return None;
        }
        let mut pixels = rfb.framebuffer.pixels.clone();
        convert_pixels(&mut pixels, format);
        Some(ScreenUpdate { frame_width: width, frame_height: height, x: 0, y: 0, width, height, pixels })
    }

    /// The byte order of every frame from now on (`B G R 0xFF` until set). A change repaints the
    /// whole screen in the new order with the next frame, so no region painted in the old one
    /// is left behind. Call it right after `open_bot_screen`, before the first frame.
    pub fn set_pixel_format(&self, format: ScreenPixelFormat) {
        let changed = std::mem::replace(&mut *lock(&self.inner.format), format) != format;
        if changed {
            if let Some(decoder) = lock(&self.inner.decoder).clone() {
                lock(&decoder).framebuffer.mark_all();
            }
        }
    }

    pub fn pixel_format(&self) -> ScreenPixelFormat {
        *lock(&self.inner.format)
    }
}

impl Drop for BotScreen {
    fn drop(&mut self) {
        self.inner.close();
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// The bot's screen: runtime and lease (`display.status {profile}`). A gateway whose Hermes
    /// predates Bot Screen answers -32601.
    pub async fn display_status(&self, gateway_id: String, profile: String) -> Result<DisplayStatus> {
        let v = self.call(&gateway_id, "display.status", profile_params(&profile)).await?;
        display_status(&v).ok_or_else(|| HermesError::Protocol { message: "display.status answered without a profile_key".into() })
    }

    /// Start the bot's screen (`display.start {profile}`, idempotent; blocks until it is up, so it
    /// gets a long deadline). A refusal (no memory, not supported) comes back with its message.
    pub async fn display_start(&self, gateway_id: String, profile: String) -> Result<DisplayStatus> {
        let v = self.call_timed(&gateway_id, "display.start", profile_params(&profile), START_TIMEOUT_MS).await?;
        display_status(&v).ok_or_else(|| HermesError::Protocol { message: "display.start answered without a profile_key".into() })
    }

    /// Watch the bot's screen: observe, dial `/api/display/ws` and decode, reporting to
    /// `listener` until [`BotScreen::close`]. Returns at once; the attach's progress (and any
    /// failure, a refused observe included) arrives as [`ScreenState`].
    pub async fn open_bot_screen(&self, gateway_id: String, profile: String, listener: Box<dyn ScreenListener>) -> Result<Arc<BotScreen>> {
        let conn = self.socket_for(&gateway_id, Some(&profile)).await?;
        let (run, _) = watch::channel(0u64);
        let screen = Arc::new(Screen {
            conn,
            profile,
            listener,
            runtime: tokio::runtime::Handle::current(),
            run,
            gate: Mutex::new(()),
            state: Mutex::new(ScreenState::Connecting),
            decoder: Mutex::new(None),
            format: Mutex::new(ScreenPixelFormat::default()),
        });
        screen.spawn();
        Ok(Arc::new(BotScreen { inner: screen }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_socket_sits_beside_api_ws_with_only_the_display_ticket() {
        let base = Url::parse("https://gw.example:8443/hermes").unwrap();
        let url = display_socket_url(&base, "t-1").unwrap();
        assert_eq!(url.as_str(), "wss://gw.example:8443/hermes/api/display/ws?display_ticket=t-1");
        let tunnel = Url::parse("http://127.0.0.1:52011?token=secret").unwrap();
        assert_eq!(display_socket_url(&tunnel, "a+b").unwrap().as_str(), "ws://127.0.0.1:52011/api/display/ws?display_ticket=a%2Bb");
    }

    #[test]
    fn events_are_read_for_one_profile_key_and_older_leases_are_dropped() {
        let payload = |epoch: i64| json!({"profile_key": "/h/bot", "lease": {"holder": "human", "viewer_id": null, "since": 1.0, "epoch": epoch, "reason": "login"}}).to_string();
        assert!(display_event_for_screen("display.lease".into(), payload(3), "/h/other".into(), None).is_none());
        assert!(display_event_for_screen("display.lease".into(), payload(3), "/h/bot".into(), Some(4)).is_none());
        let Some(DisplayEvent::Lease { lease }) = display_event_for_screen("display.lease".into(), payload(4), "/h/bot".into(), Some(4)) else { panic!() };
        assert_eq!((lease.holder, lease.epoch, lease.reason.as_str()), (DisplayLeaseHolder::Human, 4, "login"));
        assert!(display_event_for_screen("display.lease".into(), payload(1), String::new(), None).is_none());
    }

    #[test]
    fn rgba_swaps_red_and_blue_and_bgra_keeps_the_decoder_s_order() {
        let decoded = [1u8, 2, 3, 0xFF, 9, 8, 7, 0xFF];
        let mut bgra = decoded;
        convert_pixels(&mut bgra, ScreenPixelFormat::Bgra);
        assert_eq!(bgra, decoded);
        let mut rgba = decoded;
        convert_pixels(&mut rgba, ScreenPixelFormat::Rgba);
        assert_eq!(rgba, [3, 2, 1, 0xFF, 7, 8, 9, 0xFF]);
        assert_eq!(ScreenPixelFormat::default(), ScreenPixelFormat::Bgra);
    }

    #[test]
    fn close_codes_map_to_retries_and_ends() {
        assert!(matches!(closed_outcome(Some((4401, String::new()))), Outcome::Retry { code: 4401, .. }));
        assert!(matches!(closed_outcome(Some((4000, "control-taken".into()))), Outcome::Retry { code: 4000, .. }));
        assert!(matches!(closed_outcome(Some((4001, String::new()))), Outcome::Ended { code: Some(4001), .. }));
        assert!(matches!(closed_outcome(Some((1003, "unknown RFB client message type 9".into()))), Outcome::Ended { code: Some(1003), ref reason } if reason.contains("type 9")));
        assert!(matches!(closed_outcome(None), Outcome::Ended { code: None, .. }));
    }
}
