//! The fake owner's Bot Screen, modelled on the real pieces:
//!
//! * `display.status` / `display.start` / `display.observe`: `tui_gateway/methods_display.py`
//!   (5300 + message on every refusal; observe refused while the screen is off; one-use tickets
//!   that carry the profile). Every answer is checked against the contract's result schema; a
//!   viewer calling any other `display.*` method is a violation.
//! * `/api/display/ws`: `hermes_cli/web_routers/display.py` (an `Origin` refused before accept;
//!   after accept, 4401 for a missing / used / expired ticket and 4001 when the screen is off),
//!   with the client stream read by position exactly as `tools/bot_desktop/rfb_filter.py` frames
//!   it (12-byte version, 1-byte security choice, 1-byte ClientInit, then messages 0 / 2 / 3; any
//!   other type is a violation and closes 1003).
//! * Behind it a scripted TigerVNC (`RFB 003.008`, `-SecurityTypes None`) that answers each
//!   `FramebufferUpdateRequest` with the next scripted update in Raw, CopyRect, ZRLE (one zlib
//!   stream per connection, every tile subencoding), DesktopSize, ExtendedDesktopSize and LastRect,
//!   and keeps the picture the viewer should now hold (`reference`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flate2::{Compress, Compression, FlushCompress};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use super::super::contract::contract;
use super::{FakeGateway, FakeState, Reply};

const DISPLAY_ERR: i64 = 5300;
/// The encodings a watcher may ask for: nothing that makes Xvnc expect a client message the
/// bridge would refuse (Fence -312, ContinuousUpdates -313, Xvp -309, QEMU keys -258,
/// ExtendedMouseButtons -316, the extended clipboard, …).
const ALLOWED_ENCODINGS: [i32; 7] = [16, 5, 1, 0, -223, -308, -224];

/// One profile's screen on the fake host.
#[derive(Debug, Clone)]
pub struct FakeScreen {
    pub supported: bool,
    pub installed: bool,
    pub running: bool,
    pub blocker: Option<String>,
    pub width: u16,
    pub height: u16,
    pub holder: String,
    pub epoch: i64,
    /// What the RFB server sends, one update per `FramebufferUpdateRequest`.
    pub script: Vec<FakeUpdate>,
    /// Once the script is spent, close the stream with this code.
    pub close_after_script: Option<u16>,
}

impl Default for FakeScreen {
    fn default() -> Self {
        Self {
            supported: true,
            installed: true,
            running: true,
            blocker: None,
            width: 160,
            height: 100,
            holder: "agent".into(),
            epoch: 1,
            script: Vec::new(),
            close_after_script: None,
        }
    }
}

/// One `FramebufferUpdate`.
#[derive(Debug, Clone, Default)]
pub struct FakeUpdate {
    pub paints: Vec<Paint>,
    /// Count `0xFFFF` and end with a LastRect rectangle.
    pub last_rect: bool,
}

#[derive(Debug, Clone)]
pub enum Paint {
    /// A rectangle whose pixels come from `fill`, sent with `encoding`.
    Rect { x: u16, y: u16, w: u16, h: u16, fill: Fill, encoding: Encoding },
    /// CopyRect from `(src_x, src_y)`.
    Copy { src_x: u16, src_y: u16, x: u16, y: u16, w: u16, h: u16 },
    /// The screen changes size (DesktopSize, or ExtendedDesktopSize when `extended`) and goes black.
    Resize { w: u16, h: u16, extended: bool },
}

#[derive(Debug, Clone, Copy)]
pub enum Fill {
    Solid([u8; 3]),
    /// A different colour almost everywhere.
    Gradient,
    /// `n` colours in short horizontal runs.
    Stripes(u8),
    Checker,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Encoding {
    Raw,
    Zrle(Tile),
}

/// The ZRLE subencoding every tile of a rectangle uses (`Auto` picks by colour count).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tile {
    Auto,
    Raw,
    Solid,
    Packed,
    PlainRle,
    PaletteRle,
}

/// An RGB picture.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<[u8; 3]>,
}

impl Image {
    fn black(width: u32, height: u32) -> Self {
        Self { width, height, rgb: vec![[0, 0, 0]; (width * height) as usize] }
    }
}

/// The fake host's screens and its bridge's record.
#[derive(Debug, Default)]
pub struct FakeDisplay {
    pub screens: HashMap<String, FakeScreen>,
    /// Unspent tickets → (profile, already expired).
    tickets: HashMap<String, (String, bool)>,
    spent: HashSet<String>,
    minted: u64,
    /// The next N tickets minted have expired by the time they are redeemed.
    pub expire_next_tickets: u32,
    /// Every `/api/display/ws` upgrade: (path and query, lower-cased request headers).
    pub upgrades: Vec<(String, HashMap<String, String>)>,
    /// Close codes the bridge sent, in order.
    pub bridge_closes: Vec<u16>,
    /// The close code of every close frame a viewer sent.
    pub viewer_closes: Vec<Option<u16>>,
    /// Client message types after the handshake, in order, across connections.
    pub client_messages: Vec<u8>,
    /// The last `SetEncodings` list.
    pub encodings: Vec<i32>,
    pub update_requests: u64,
    /// profile → the picture the viewer should hold after the last update sent.
    pub reference: HashMap<String, Image>,
}

fn profile_key(profile: &str) -> String {
    format!("/home/ana/.hermes/profiles/{profile}")
}

impl FakeState {
    fn display_checked(&mut self, method: &str, result: Value) -> Reply {
        let problems = contract().validate_result(method, &result);
        self.violations.extend(problems.into_iter().map(|p| format!("fake answer: {p}")));
        Ok(result)
    }

    /// The `DisplayStatus` of `profile`'s screen.
    pub fn display_status_json(&self, profile: &str) -> Option<Value> {
        let s = self.display.screens.get(profile)?;
        let running = s.running;
        Some(json!({
            "profile": profile, "supported": s.supported, "installed": s.installed,
            "missing": if s.installed { json!([]) } else { json!(["Xvnc", "xfce4-session"]) },
            "running": running, "pid": running.then_some(4242), "display": running.then_some(":20"),
            "socket": running.then(|| format!("{}/bot-desktop/rfb.sock", profile_key(profile))),
            "geometry": format!("{}x{}", s.width, s.height),
            "install_command": (!s.installed).then_some("sudo apt-get install -y tigervnc-standalone-server xfce4"),
            "browser": null, "blocker": s.blocker, "memory_available_mb": 4096, "memory_limit_mb": null,
            "placement": "gateway", "image_switch": null,
            "lease": {"holder": s.holder, "viewer_id": null, "viewer_hash": (s.holder == "human").then_some("a1b2c3d4e5f6"),
                      "since": 1_700_000_000.5, "epoch": s.epoch, "reason": ""},
            "profile_key": profile_key(profile),
        }))
    }

    pub(super) fn handle_display(&mut self, method: &str, p: &Value) -> Option<Reply> {
        if !method.starts_with("display.") {
            return None;
        }
        let profile = p["profile"].as_str().unwrap_or_default().to_owned();
        if profile.is_empty() {
            self.violations.push(format!("{method} without a profile: the gateway would answer for its launch home"));
        }
        let Some(screen) = self.display.screens.get(&profile).cloned() else {
            return Some(Err((DISPLAY_ERR, format!("profile '{profile}' not found"), Value::Null)));
        };
        Some(match method {
            "display.status" => {
                let status = self.display_status_json(&profile).unwrap();
                self.display_checked(method, status)
            }
            "display.start" => {
                if !screen.supported {
                    return Some(Err((DISPLAY_ERR, "Bot Desktop runs on Linux gateway hosts only".into(), Value::Null)));
                }
                if !screen.installed {
                    return Some(Err((DISPLAY_ERR, "Bot Desktop packages are missing: Xvnc, xfce4-session".into(), Value::Null)));
                }
                if let Some(blocker) = screen.blocker {
                    return Some(Err((DISPLAY_ERR, blocker, Value::Null)));
                }
                self.display.screens.get_mut(&profile).unwrap().running = true;
                let status = self.display_status_json(&profile).unwrap();
                self.display_checked(method, status)
            }
            "display.observe" => {
                if !screen.running {
                    return Some(Err((DISPLAY_ERR, "this profile's Bot Desktop is not running; call display.start first".into(), Value::Null)));
                }
                if p.get("viewer_id").is_some() {
                    self.violations.push("a watcher asks for a fresh viewer id; it never re-presents one".into());
                }
                self.display.minted += 1;
                let ticket = format!("dt-{}-{}", self.display.minted, uuid::Uuid::new_v4().simple());
                let expired = self.display.expire_next_tickets > 0;
                self.display.expire_next_tickets = self.display.expire_next_tickets.saturating_sub(1);
                self.display.tickets.insert(ticket.clone(), (profile.clone(), expired));
                let mut result = self.display_status_json(&profile).unwrap();
                result["ticket"] = json!(ticket);
                result["path"] = json!("/api/display/ws");
                result["viewer_id"] = json!(format!("viewer-{}", self.display.minted));
                self.display_checked(method, result)
            }
            other => {
                self.violations.push(format!("a watcher never calls {other}"));
                Err((-32601, format!("unknown method: {other}"), Value::Null))
            }
        })
    }

    /// Redeem a ticket (`consume_ticket`): the profile it opens, or `None` (missing, used, expired).
    fn redeem_display_ticket(&mut self, ticket: &str) -> Option<String> {
        if !self.display.spent.insert(ticket.to_owned()) {
            return None;
        }
        let (profile, expired) = self.display.tickets.remove(ticket)?;
        (!expired).then_some(profile)
    }
}

impl FakeGateway {
    pub fn add_screen(&self, profile: &str, screen: FakeScreen) {
        self.with(|s| s.display.screens.insert(profile.into(), screen));
    }

    pub fn display_reference(&self, profile: &str) -> Option<Image> {
        self.with(|s| s.display.reference.get(profile).cloned())
    }
}

/// A `GET /api/display/ws…` upgrade (`serve` hands these to [`serve`] instead of `/api/ws`).
pub(super) async fn is_display_upgrade(tcp: &TcpStream) -> bool {
    let mut buf = [0u8; 64];
    let n = tcp.peek(&mut buf).await.unwrap_or(0);
    buf[..n].starts_with(b"GET /api/display/ws")
}

type Sink = SplitSink<WebSocketStream<TcpStream>, Message>;

async fn close_with(sink: &mut Sink, state: &Arc<Mutex<FakeState>>, code: u16, reason: &str) {
    state.lock().unwrap().display.bridge_closes.push(code);
    let _ = sink.send(Message::Close(Some(CloseFrame { code: CloseCode::from(code), reason: reason.to_owned().into() }))).await;
}

/// The viewer's bytes, read by position as the bridge's filter reads them.
struct ClientBytes {
    stream: SplitStream<WebSocketStream<TcpStream>>,
    buf: Vec<u8>,
    state: Arc<Mutex<FakeState>>,
}

impl ClientBytes {
    async fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        while self.buf.len() < n {
            match self.stream.next().await {
                Some(Ok(Message::Binary(bytes))) => self.buf.extend(bytes),
                Some(Ok(Message::Close(frame))) => {
                    self.state.lock().unwrap().display.viewer_closes.push(frame.map(|f| u16::from(f.code)));
                    return None;
                }
                Some(Ok(Message::Text(_))) => {
                    self.state.lock().unwrap().violations.push("display ws: a text frame (the bridge closes 1003: RFB is binary)".into());
                    return None;
                }
                Some(Ok(_)) => continue,
                _ => return None,
            }
        }
        Some(self.buf.drain(..n).collect())
    }
}

pub(super) async fn serve(tcp: TcpStream, state: Arc<Mutex<FakeState>>) {
    let hs_state = state.clone();
    let ws = tokio_tungstenite::accept_hdr_async(tcp, move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let headers: HashMap<String, String> =
            req.headers().iter().map(|(k, v)| (k.as_str().to_ascii_lowercase(), v.to_str().unwrap_or_default().to_owned())).collect();
        let origin = headers.contains_key("origin");
        hs_state.lock().unwrap().display.upgrades.push((req.uri().to_string(), headers));
        // `_ws_request_is_allowed`: refused before accept, which a client sees as HTTP 403.
        if origin {
            let mut refused = ErrorResponse::new(Some("origin not allowed".into()));
            *refused.status_mut() = StatusCode::FORBIDDEN;
            return Err(refused);
        }
        Ok(resp)
    })
    .await;
    let Ok(ws) = ws else { return };
    let (mut sink, stream) = ws.split();
    let mut client = ClientBytes { stream, buf: Vec::new(), state: state.clone() };
    let (profile, screen) = {
        let mut s = state.lock().unwrap();
        let uri = s.display.upgrades.last().map(|u| u.0.clone()).unwrap_or_default();
        let query = uri.split_once('?').map(|(_, q)| q.to_owned()).unwrap_or_default();
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
        for (key, _) in &pairs {
            if key != "display_ticket" {
                s.violations.push(format!("display ws: the viewer sent `{key}`; only display_ticket rides this socket"));
            }
        }
        let ticket = pairs.iter().find(|(k, _)| k == "display_ticket").map(|(_, v)| v.clone()).unwrap_or_default();
        let profile = s.redeem_display_ticket(&ticket);
        let screen = profile.as_ref().and_then(|p| s.display.screens.get(p).cloned());
        (profile, screen)
    };
    let (Some(profile), Some(screen)) = (profile, screen) else {
        close_with(&mut sink, &state, 4401, "display ticket missing, expired or used").await;
        drain(&mut client).await;
        return;
    };
    if !screen.running {
        close_with(&mut sink, &state, 4001, "Bot Desktop is not running").await;
        drain(&mut client).await;
        return;
    }
    if let Some(code) = rfb_server(&mut sink, &mut client, &state, &profile, &screen).await {
        close_with(&mut sink, &state, code, if code == 1003 { "unknown RFB client message" } else { "scripted close" }).await;
    }
    drain(&mut client).await;
}

/// Read until the viewer's close frame (or the socket's end), so its close code is recorded.
async fn drain(client: &mut ClientBytes) {
    let _ = tokio::time::timeout(Duration::from_secs(2), async { while client.take(1).await.is_some() {} }).await;
}

fn violation(state: &Arc<Mutex<FakeState>>, message: String) {
    state.lock().unwrap().violations.push(format!("display ws: {message}"));
}

/// The scripted Xvnc. `Some(code)`: close the stream with it.
async fn rfb_server(sink: &mut Sink, client: &mut ClientBytes, state: &Arc<Mutex<FakeState>>, profile: &str, screen: &FakeScreen) -> Option<u16> {
    sink.send(Message::Binary(b"RFB 003.008\n".to_vec())).await.ok()?;
    let version = client.take(12).await?;
    if version != b"RFB 003.008\n" {
        violation(state, format!("version {:?}, not the 12 bytes `RFB 003.008\\n`", String::from_utf8_lossy(&version)));
        return Some(1003);
    }
    sink.send(Message::Binary(vec![1, 1])).await.ok()?;
    let security = client.take(1).await?;
    if security != [1] {
        violation(state, format!("security choice {security:?}, not None (1)"));
    }
    sink.send(Message::Binary(vec![0, 0, 0, 0])).await.ok()?;
    let client_init = client.take(1).await?;
    if client_init != [1] {
        violation(state, "ClientInit is not shared".into());
    }
    let mut image = Image::black(u32::from(screen.width), u32::from(screen.height));
    let mut init = Vec::new();
    init.extend_from_slice(&screen.width.to_be_bytes());
    init.extend_from_slice(&screen.height.to_be_bytes());
    init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    init.extend_from_slice(&10u32.to_be_bytes());
    init.extend_from_slice(b"bot-screen");
    sink.send(Message::Binary(init)).await.ok()?;
    state.lock().unwrap().display.reference.insert(profile.to_owned(), image.clone());

    let mut zlib = Compress::new(Compression::default(), true);
    let mut format_set = false;
    let mut asked: Vec<i32> = Vec::new();
    let mut script = screen.script.iter();
    loop {
        let kind = client.take(1).await?[0];
        state.lock().unwrap().display.client_messages.push(kind);
        match kind {
            0 => {
                let m = client.take(19).await?;
                let expected = [0u8, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
                if m != expected {
                    violation(state, format!("SetPixelFormat {m:?}: expected 32 bpp, depth 24, little-endian true colour, shifts 16/8/0"));
                }
                format_set = true;
            }
            2 => {
                let head = client.take(3).await?;
                let n = u16::from_be_bytes([head[1], head[2]]) as usize;
                let list = client.take(4 * n).await?;
                asked = list.as_chunks::<4>().0.iter().map(|c| i32::from_be_bytes(*c)).collect();
                for e in &asked {
                    if !ALLOWED_ENCODINGS.contains(e) {
                        violation(state, format!("SetEncodings asks for {e}, which makes the server expect messages the bridge refuses"));
                    }
                }
                state.lock().unwrap().display.encodings = asked.clone();
            }
            3 => {
                let _request = client.take(9).await?;
                state.lock().unwrap().display.update_requests += 1;
                if !format_set {
                    violation(state, "FramebufferUpdateRequest before SetPixelFormat".into());
                }
                match script.next() {
                    Some(update) => {
                        let message = encode_update(update, &mut image, &mut zlib, &asked, state);
                        sink.send(Message::Binary(message)).await.ok()?;
                        state.lock().unwrap().display.reference.insert(profile.to_owned(), image.clone());
                    }
                    None => {
                        if let Some(code) = screen.close_after_script {
                            return Some(code);
                        }
                    }
                }
            }
            4..=6 => {
                violation(state, format!("message type {kind}: input from a watcher"));
                return Some(1003);
            }
            other => {
                violation(state, format!("message type {other}, which the bridge cannot frame"));
                return Some(1003);
            }
        }
    }
}

fn fill_at(fill: Fill, x: u32, y: u32) -> [u8; 3] {
    match fill {
        Fill::Solid(c) => c,
        Fill::Gradient => [(x * 7 + y) as u8, (y * 5 + x * 3) as u8, (x ^ y) as u8],
        Fill::Stripes(n) => {
            let i = ((y / 2 + x / 9) % u32::from(n)) as u8;
            [i.wrapping_mul(40), 255 - i.wrapping_mul(30), i.wrapping_mul(17).wrapping_add(3)]
        }
        Fill::Checker => if (x / 4 + y / 4).is_multiple_of(2) { [250, 250, 250] } else { [20, 30, 40] },
    }
}

fn rect_header(out: &mut Vec<u8>, x: u16, y: u16, w: u16, h: u16, encoding: i32) {
    for v in [x, y, w, h] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&encoding.to_be_bytes());
}

/// CPIXEL of the viewer's format (32 bpp, depth 24, little-endian, shifts 16/8/0): `B G R`.
fn cpixel(out: &mut Vec<u8>, c: [u8; 3]) {
    out.extend_from_slice(&[c[2], c[1], c[0]]);
}

fn run_length(out: &mut Vec<u8>, len: usize) {
    let mut rest = len - 1;
    while rest >= 255 {
        out.push(255);
        rest -= 255;
    }
    out.push(rest as u8);
}

fn runs(pixels: &[[u8; 3]]) -> Vec<([u8; 3], usize)> {
    let mut out: Vec<([u8; 3], usize)> = Vec::new();
    for &p in pixels {
        match out.last_mut() {
            Some((c, n)) if *c == p => *n += 1,
            _ => out.push((p, 1)),
        }
    }
    out
}

/// One ZRLE tile (`pixels` in raster order) in subencoding `mode`.
fn zrle_tile(out: &mut Vec<u8>, pixels: &[[u8; 3]], tw: usize, mode: Tile) {
    let mut palette: Vec<[u8; 3]> = Vec::new();
    for p in pixels {
        if !palette.contains(p) {
            palette.push(*p);
        }
    }
    let mode = match mode {
        Tile::Auto => match palette.len() {
            1 => Tile::Solid,
            2..=16 => Tile::Packed,
            17..=127 => Tile::PaletteRle,
            _ => Tile::Raw,
        },
        other => other,
    };
    // Packed / palette RLE need at least two entries (1 and 129 mean other things).
    if matches!(mode, Tile::Packed | Tile::PaletteRle) && palette.len() == 1 {
        palette.push([palette[0][0] ^ 0xFF, 0, 0]);
    }
    let index = |p: &[u8; 3]| palette.iter().position(|c| c == p).unwrap() as u8;
    match mode {
        Tile::Raw => {
            out.push(0);
            for p in pixels {
                cpixel(out, *p);
            }
        }
        Tile::Solid => {
            assert_eq!(palette.len(), 1, "a solid tile has one colour");
            out.push(1);
            cpixel(out, palette[0]);
        }
        Tile::Packed => {
            assert!(palette.len() <= 16, "a packed palette has at most 16 colours");
            out.push(palette.len() as u8);
            for c in &palette {
                cpixel(out, *c);
            }
            let bits = match palette.len() {
                2 => 1,
                3 | 4 => 2,
                _ => 4,
            };
            for row in pixels.chunks(tw) {
                let mut byte = 0u8;
                let mut used = 0;
                for p in row {
                    byte |= index(p) << (8 - bits - used);
                    used += bits;
                    if used == 8 {
                        out.push(byte);
                        byte = 0;
                        used = 0;
                    }
                }
                if used > 0 {
                    out.push(byte);
                }
            }
        }
        Tile::PlainRle => {
            out.push(128);
            for (c, n) in runs(pixels) {
                cpixel(out, c);
                run_length(out, n);
            }
        }
        Tile::PaletteRle => {
            assert!(palette.len() <= 127, "a palette RLE tile has at most 127 colours");
            out.push(128 + palette.len() as u8);
            for c in &palette {
                cpixel(out, *c);
            }
            for (c, n) in runs(pixels) {
                if n == 1 {
                    out.push(index(&c));
                } else {
                    out.push(index(&c) | 0x80);
                    run_length(out, n);
                }
            }
        }
        Tile::Auto => unreachable!(),
    }
}

fn encode_update(update: &FakeUpdate, image: &mut Image, zlib: &mut Compress, asked: &[i32], state: &Arc<Mutex<FakeState>>) -> Vec<u8> {
    let mut out = vec![0, 0];
    let count = if update.last_rect { 0xFFFF } else { update.paints.len() as u16 };
    out.extend_from_slice(&count.to_be_bytes());
    let require = |encoding: i32| {
        if !asked.contains(&encoding) {
            state.lock().unwrap().violations.push(format!("display ws: the script needs encoding {encoding}, which the viewer did not ask for"));
        }
    };
    for paint in &update.paints {
        match *paint {
            Paint::Rect { x, y, w, h, fill, encoding } => {
                let (x0, y0) = (u32::from(x), u32::from(y));
                let mut pixels = Vec::with_capacity(usize::from(w) * usize::from(h));
                for py in y0..y0 + u32::from(h) {
                    for px in x0..x0 + u32::from(w) {
                        let c = fill_at(fill, px, py);
                        image.rgb[(py * image.width + px) as usize] = c;
                        pixels.push(c);
                    }
                }
                match encoding {
                    Encoding::Raw => {
                        require(0);
                        rect_header(&mut out, x, y, w, h, 0);
                        for c in &pixels {
                            out.extend_from_slice(&[c[2], c[1], c[0], 0]);
                        }
                    }
                    Encoding::Zrle(mode) => {
                        require(16);
                        let mut tiles = Vec::new();
                        let (w, h) = (usize::from(w), usize::from(h));
                        for ty in (0..h).step_by(64) {
                            for tx in (0..w).step_by(64) {
                                let (tw, th) = (64.min(w - tx), 64.min(h - ty));
                                let tile: Vec<[u8; 3]> = (ty..ty + th).flat_map(|row| pixels[row * w + tx..row * w + tx + tw].to_vec()).collect();
                                zrle_tile(&mut tiles, &tile, tw, mode);
                            }
                        }
                        // Room for zlib's worst case, so one sync-flushed call takes it all.
                        let mut data = Vec::with_capacity(tiles.len() + tiles.len() / 8 + 1024);
                        let before = zlib.total_in();
                        zlib.compress_vec(&tiles, &mut data, FlushCompress::Sync).unwrap();
                        assert!(zlib.total_in() - before == tiles.len() as u64 && data.len() < data.capacity(), "zlib took the whole rectangle");
                        rect_header(&mut out, x, y, w as u16, h as u16, 16);
                        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
                        out.extend_from_slice(&data);
                    }
                }
            }
            Paint::Copy { src_x, src_y, x, y, w, h } => {
                require(1);
                let src: Vec<[u8; 3]> = (0..u32::from(h))
                    .flat_map(|row| (0..u32::from(w)).map(move |col| (row, col)))
                    .map(|(row, col)| image.rgb[((u32::from(src_y) + row) * image.width + u32::from(src_x) + col) as usize])
                    .collect();
                for row in 0..u32::from(h) {
                    for col in 0..u32::from(w) {
                        image.rgb[((u32::from(y) + row) * image.width + u32::from(x) + col) as usize] = src[(row * u32::from(w) + col) as usize];
                    }
                }
                rect_header(&mut out, x, y, w, h, 1);
                out.extend_from_slice(&src_x.to_be_bytes());
                out.extend_from_slice(&src_y.to_be_bytes());
            }
            Paint::Resize { w, h, extended } => {
                *image = Image::black(u32::from(w), u32::from(h));
                if extended {
                    require(-308);
                    rect_header(&mut out, 0, 0, w, h, -308);
                    out.extend_from_slice(&[1, 0, 0, 0]);
                    out.extend_from_slice(&0u32.to_be_bytes());
                    out.extend_from_slice(&[0, 0, 0, 0]);
                    out.extend_from_slice(&w.to_be_bytes());
                    out.extend_from_slice(&h.to_be_bytes());
                    out.extend_from_slice(&0u32.to_be_bytes());
                } else {
                    require(-223);
                    rect_header(&mut out, 0, 0, w, h, -223);
                }
            }
        }
    }
    if update.last_rect {
        require(-224);
        rect_header(&mut out, 0, 0, 0, 0, -224);
    }
    out
}
