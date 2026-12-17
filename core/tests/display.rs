//! Bot Screen (view only) end to end against the fake owner and its scripted RFB bridge
//! (desktop `plugins/hermes-bots/screen-*.ts(x)`): the typed `display.*` calls, the sibling
//! `/api/display/ws` socket and its one-use tickets, the RFB handshake and decoders (Raw,
//! CopyRect, every ZRLE tile type on one zlib stream, DesktopSize, ExtendedDesktopSize, LastRect),
//! the close codes, and the event filter. Every JSON-RPC frame the core sends is checked against
//! the contract, and every byte the viewer sends on the bridge is read by position as the real
//! filter reads it.

mod support;

use std::sync::{Arc, Mutex};

use hermes_core::{
    display_event_for_screen, BotScreen, DisplayEvent, DisplayLeaseHolder, DisplayStatus, GatewayListener, HermesClient, HermesError,
    ScreenListener, ScreenPixelFormat, ScreenState, ScreenUpdate, SessionEvent, ConnectionStatus,
};
use serde_json::json;
use support::fake::{Encoding, FakeScreen, FakeUpdate, Fill, Paint, Tile};
use support::{connected, eventually, FakeGateway, FakeOptions};

#[derive(Default)]
struct Seen {
    states: Mutex<Vec<ScreenState>>,
    statuses: Mutex<Vec<DisplayStatus>>,
    frames: Mutex<Vec<ScreenUpdate>>,
}

impl Seen {
    fn states(&self) -> Vec<ScreenState> {
        self.states.lock().unwrap().clone()
    }

    fn last_state(&self) -> Option<ScreenState> {
        self.states.lock().unwrap().last().cloned()
    }

    async fn wait_state(&self, what: &str, pred: impl Fn(&ScreenState) -> bool) -> ScreenState {
        eventually(|| self.last_state().filter(|s| pred(s)))
            .await
            .unwrap_or_else(|| panic!("timed out waiting for {what}; states {:?}", self.states()))
    }
}

struct Watch(Arc<Seen>);

impl ScreenListener for Watch {
    fn on_screen_state(&self, state: ScreenState) {
        self.0.states.lock().unwrap().push(state);
    }
    fn on_screen_status(&self, status: DisplayStatus) {
        self.0.statuses.lock().unwrap().push(status);
    }
    fn on_screen_frame(&self, update: ScreenUpdate) {
        self.0.frames.lock().unwrap().push(update);
    }
}

async fn open(client: &Arc<HermesClient>, profile: &str) -> (Arc<BotScreen>, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let screen = client.open_bot_screen("g1".into(), profile.into(), Box::new(Watch(seen.clone()))).await.unwrap();
    (screen, seen)
}

fn is_live(s: &ScreenState) -> bool {
    matches!(s, ScreenState::Live { .. })
}

/// Pixel `(x, y)` of a `B G R 0xFF` frame of `width`.
fn bgr(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    pixels[at..at + 4].try_into().unwrap()
}

/// The viewer's picture is the fake's reference, pixel for pixel.
fn assert_matches_reference(fake: &FakeGateway, profile: &str, frame: &ScreenUpdate) {
    assert_matches_reference_in(fake, profile, frame, ScreenPixelFormat::Bgra);
}

/// The same, with the frame's bytes in `format`.
fn assert_matches_reference_in(fake: &FakeGateway, profile: &str, frame: &ScreenUpdate, format: ScreenPixelFormat) {
    let reference = fake.display_reference(profile).expect("the bridge sent a picture");
    assert_eq!((frame.frame_width, frame.frame_height), (reference.width, reference.height), "size");
    for y in 0..reference.height {
        for x in 0..reference.width {
            let [r, g, b] = reference.rgb[(y * reference.width + x) as usize];
            let expected = match format {
                ScreenPixelFormat::Bgra => [b, g, r, 0xFF],
                ScreenPixelFormat::Rgba => [r, g, b, 0xFF],
            };
            assert_eq!(bgr(&frame.pixels, frame.frame_width, x, y), expected, "pixel ({x}, {y})");
        }
    }
}

/// The frames handed over, painted in order onto one picture of the last frame's size.
fn paint(frames: &[ScreenUpdate]) -> Vec<u8> {
    let Some(last) = frames.last() else { return Vec::new() };
    let mut painted = vec![0u8; (last.frame_width * last.frame_height * 4) as usize];
    for f in frames.iter().filter(|f| (f.frame_width, f.frame_height) == (last.frame_width, last.frame_height)) {
        for row in 0..f.height {
            let to = (((f.y + row) * f.frame_width + f.x) * 4) as usize;
            let from = (row * f.width * 4) as usize;
            painted[to..to + (f.width * 4) as usize].copy_from_slice(&f.pixels[from..from + (f.width * 4) as usize]);
        }
    }
    painted
}

fn rect(x: u16, y: u16, w: u16, h: u16, fill: Fill, encoding: Encoding) -> Paint {
    Paint::Rect { x, y, w, h, fill, encoding }
}

// MARK: - display.status / display.start

/// `display.status` and `display.start` ride the bot's profile and come back typed; `start`
/// answers the running screen.
#[tokio::test]
async fn status_and_start_are_scoped_to_the_bot_and_typed() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_screen("work", FakeScreen { running: false, ..FakeScreen::default() });
    let status = client.display_status("g1".into(), "work".into()).await.unwrap();
    assert!(status.supported && status.installed && !status.running, "{status:?}");
    assert_eq!((status.geometry.as_str(), status.profile_key.as_str()), ("160x100", "/home/ana/.hermes/profiles/work"));
    assert_eq!((status.lease.holder, status.lease.epoch), (DisplayLeaseHolder::Agent, 1));
    assert_eq!(fake.requests("display.status"), [json!({"profile": "work"})]);

    let started = client.display_start("g1".into(), "work".into()).await.unwrap();
    assert!(started.running && started.display.as_deref() == Some(":20"), "{started:?}");
    assert_eq!(fake.requests("display.start"), [json!({"profile": "work"})]);
    fake.assert_contract();
}

/// The ladder's inputs: a missing install names the command, a refused start keeps the
/// gateway's message, and an older Hermes answers -32601.
#[tokio::test]
async fn refusals_and_an_older_hermes_come_back_readable() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_screen("lean", FakeScreen { installed: false, running: false, ..FakeScreen::default() });
    fake.add_screen("tight", FakeScreen { running: false, blocker: Some("Only 312 MB of memory is free; the screen needs 600 MB.".into()), ..FakeScreen::default() });
    let lean = client.display_status("g1".into(), "lean".into()).await.unwrap();
    assert!(!lean.installed && lean.install_command.as_deref().is_some_and(|c| c.contains("tigervnc")), "{lean:?}");
    assert_eq!(lean.missing, ["Xvnc", "xfce4-session"]);
    let tight = client.display_status("g1".into(), "tight".into()).await.unwrap();
    assert!(tight.blocker.as_deref().is_some_and(|b| b.contains("312 MB")));
    match client.display_start("g1".into(), "tight".into()).await {
        Err(HermesError::Rpc { code: 5300, message }) => assert!(message.contains("312 MB"), "{message}"),
        other => panic!("expected the 5300 refusal, got {other:?}"),
    }
    fake.assert_contract();

    let mut options = FakeOptions::default();
    options.refuse.insert("display.status".into(), (-32601, "method not found".into(), json!({"reason": "unknown_method"})));
    let (old, client, _) = connected(options).await;
    old.add_screen("work", FakeScreen::default());
    assert!(matches!(client.display_status("g1".into(), "work".into()).await, Err(HermesError::Rpc { code: -32601, .. })));
}

// MARK: - The stream

/// The whole viewer: a fresh ticket opens `/api/display/ws` beside `/api/ws` with only
/// `display_ticket` (the gateway's `?token=` stays off it) and no `Origin`; the handshake and every
/// message after it are what the bridge's positional filter allows; Raw, CopyRect, ZRLE in every
/// tile type (one zlib stream across rectangles and updates), DesktopSize, ExtendedDesktopSize and
/// LastRect decode to the fake's picture; and closing sends 1000.
#[tokio::test]
async fn the_viewer_decodes_every_encoding_to_the_bridge_s_picture() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let script = vec![
        // The first (full) update: raw ZRLE tiles over 3 × 2 tiles, the edge ones partial.
        FakeUpdate { paints: vec![rect(0, 0, 160, 100, Fill::Gradient, Encoding::Zrle(Tile::Raw))], last_rect: false },
        FakeUpdate {
            paints: vec![
                rect(10, 10, 70, 40, Fill::Solid([200, 30, 90]), Encoding::Zrle(Tile::Solid)),
                rect(0, 60, 100, 30, Fill::Stripes(2), Encoding::Zrle(Tile::Packed)),
                rect(100, 0, 60, 50, Fill::Stripes(4), Encoding::Zrle(Tile::Packed)),
                rect(90, 55, 70, 45, Fill::Stripes(11), Encoding::Zrle(Tile::Packed)),
            ],
            last_rect: false,
        },
        FakeUpdate {
            paints: vec![
                rect(0, 0, 80, 70, Fill::Stripes(40), Encoding::Zrle(Tile::PaletteRle)),
                rect(70, 20, 90, 70, Fill::Checker, Encoding::Zrle(Tile::PlainRle)),
                rect(5, 80, 33, 17, Fill::Gradient, Encoding::Raw),
                Paint::Copy { src_x: 0, src_y: 0, x: 40, y: 30, w: 60, h: 50 },
                // Runs longer than 255 (multi-byte run lengths), in both RLE tile types.
                rect(100, 90, 60, 10, Fill::Solid([1, 2, 3]), Encoding::Zrle(Tile::PlainRle)),
                rect(38, 80, 32, 20, Fill::Solid([7, 8, 9]), Encoding::Zrle(Tile::PaletteRle)),
            ],
            last_rect: true,
        },
    ];
    let updates = script.len() as u64;
    fake.add_screen("work", FakeScreen { script, ..FakeScreen::default() });
    let (screen, seen) = open(&client, "work").await;

    seen.wait_state("the screen live", is_live).await;
    // Every scripted update was decoded once the viewer asks for the one after it.
    eventually(|| (fake.with(|s| s.display.update_requests) > updates).then_some(())).await.expect("the viewer asked for every update");
    let frame = screen.snapshot().expect("a picture");
    assert_matches_reference(&fake, "work", &frame);
    assert_eq!(seen.statuses.lock().unwrap().len(), 1, "the observe's status reaches the app");
    // The frames the app got (the dirty regions, merged at most ~15 a second) add up to the picture.
    eventually(|| (!seen.frames.lock().unwrap().is_empty()).then_some(())).await.expect("frames");
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let mut painted = vec![0u8; frame.pixels.len()];
    for f in seen.frames.lock().unwrap().iter() {
        assert_eq!(f.pixels.len(), (f.width * f.height * 4) as usize);
        for row in 0..f.height {
            let to = (((f.y + row) * f.frame_width + f.x) * 4) as usize;
            let from = (row * f.width * 4) as usize;
            painted[to..to + (f.width * 4) as usize].copy_from_slice(&f.pixels[from..from + (f.width * 4) as usize]);
        }
    }
    assert!(painted == frame.pixels, "the frames handed over build the same picture");

    let (uri, headers) = fake.with(|s| s.display.upgrades[0].clone());
    assert!(uri.starts_with("/api/display/ws?display_ticket=dt-1-") && !uri.contains("token"), "{uri}");
    assert!(!headers.contains_key("origin") && !headers.contains_key("sec-websocket-protocol"), "{headers:?}");
    assert!(fake.with(|s| s.upgrades.iter().all(|(_, path)| path.starts_with("/api/ws"))), "the gateway socket is untouched");
    assert_eq!(fake.requests("display.observe"), [json!({"profile": "work"})]);
    let kinds = fake.with(|s| s.display.client_messages.clone());
    assert!(kinds.starts_with(&[0, 2, 3]) && kinds.iter().all(|k| [0, 2, 3].contains(k)), "{kinds:?}");
    assert_eq!(fake.with(|s| s.display.encodings.clone()), [16, 1, 0, -223, -308, -224]);

    screen.close_stream();
    eventually(|| fake.with(|s| (!s.display.viewer_closes.is_empty()).then(|| s.display.viewer_closes.clone()))).await.expect("a close frame");
    assert_eq!(fake.with(|s| s.display.viewer_closes.clone()), [Some(1000)]);
    let heard = (seen.states().len(), seen.frames.lock().unwrap().len());
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!((seen.states().len(), seen.frames.lock().unwrap().len()), heard, "nothing reaches the listener after close");
    fake.assert_contract();
}

/// DesktopSize and ExtendedDesktopSize resize the picture (LastRect ending the update): the app
/// hears every size, and the frames after a resize cover the new screen.
#[tokio::test]
async fn a_resized_screen_is_followed() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let script = vec![
        FakeUpdate { paints: vec![rect(0, 0, 160, 100, Fill::Checker, Encoding::Zrle(Tile::Auto))], last_rect: false },
        FakeUpdate {
            paints: vec![Paint::Resize { w: 200, h: 120, extended: false }, rect(0, 0, 200, 120, Fill::Gradient, Encoding::Zrle(Tile::Auto))],
            last_rect: false,
        },
        FakeUpdate {
            paints: vec![
                Paint::Resize { w: 180, h: 110, extended: true },
                rect(0, 0, 180, 110, Fill::Stripes(3), Encoding::Zrle(Tile::Auto)),
                Paint::Copy { src_x: 20, src_y: 10, x: 0, y: 0, w: 100, h: 60 },
            ],
            last_rect: true,
        },
    ];
    let updates = script.len() as u64;
    fake.add_screen("work", FakeScreen { script, ..FakeScreen::default() });
    let (screen, seen) = open(&client, "work").await;
    eventually(|| (fake.with(|s| s.display.update_requests) > updates).then_some(())).await.expect("the viewer asked for every update");
    assert_matches_reference(&fake, "work", &screen.snapshot().expect("a picture"));
    let sizes: Vec<_> = seen.states().into_iter().filter_map(|s| match s {
        ScreenState::Live { width, height } => Some((width, height)),
        _ => None,
    }).collect();
    assert_eq!(sizes, [(160, 100), (200, 120), (180, 110)]);
    let last = eventually(|| seen.frames.lock().unwrap().last().filter(|f| f.frame_width == 180).cloned()).await.expect("a frame at the new size");
    assert_eq!((last.frame_height, last.width, last.height), (110, 180, 110), "a resize repaints all of it");
    screen.close_stream();
    fake.assert_contract();
}

/// Android asks for `R G B 0xFF` (its `ARGB_8888` bitmaps' bytes): every encoding and a resize
/// arrive in that order, the snapshot too, and nothing changes on the wire (the bridge still sees
/// the one pixel format it allows).
#[tokio::test]
async fn android_gets_rgba_frames_for_every_encoding_and_a_resize() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let script = vec![
        FakeUpdate { paints: vec![rect(0, 0, 160, 100, Fill::Gradient, Encoding::Zrle(Tile::Raw))], last_rect: false },
        FakeUpdate {
            paints: vec![
                rect(10, 10, 70, 40, Fill::Solid([200, 30, 90]), Encoding::Zrle(Tile::Solid)),
                rect(0, 60, 100, 30, Fill::Stripes(2), Encoding::Zrle(Tile::Packed)),
                rect(70, 20, 90, 70, Fill::Checker, Encoding::Zrle(Tile::PlainRle)),
                rect(5, 80, 33, 17, Fill::Gradient, Encoding::Raw),
                Paint::Copy { src_x: 0, src_y: 0, x: 40, y: 30, w: 60, h: 50 },
            ],
            last_rect: false,
        },
        FakeUpdate {
            paints: vec![Paint::Resize { w: 200, h: 120, extended: false }, rect(0, 0, 200, 120, Fill::Stripes(40), Encoding::Zrle(Tile::PaletteRle))],
            last_rect: true,
        },
    ];
    let updates = script.len() as u64;
    fake.add_screen("work", FakeScreen { script, ..FakeScreen::default() });
    let (screen, seen) = open(&client, "work").await;
    assert_eq!(screen.pixel_format(), ScreenPixelFormat::Bgra, "BGRA until the app asks");
    screen.set_pixel_format(ScreenPixelFormat::Rgba);
    eventually(|| (fake.with(|s| s.display.update_requests) > updates).then_some(())).await.expect("the viewer asked for every update");
    let frame = screen.snapshot().expect("a picture");
    assert_matches_reference_in(&fake, "work", &frame, ScreenPixelFormat::Rgba);
    eventually(|| seen.frames.lock().unwrap().last().filter(|f| f.frame_width == 200).cloned()).await.expect("a frame at the new size");
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let painted = paint(&seen.frames.lock().unwrap());
    assert!(painted == frame.pixels, "the RGBA frames handed over build the RGBA picture");
    screen.close_stream();
    fake.assert_contract();
}

/// Switching the order mid-stream repaints the whole screen in the new one, so a region painted in
/// the old order is never left on the app's picture.
#[tokio::test]
async fn a_format_switch_mid_stream_repaints_everything() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let script = vec![FakeUpdate { paints: vec![rect(0, 0, 160, 100, Fill::Gradient, Encoding::Zrle(Tile::Auto))], last_rect: false }];
    fake.add_screen("work", FakeScreen { script, ..FakeScreen::default() });
    let (screen, seen) = open(&client, "work").await;
    eventually(|| (fake.with(|s| s.display.update_requests) > 1).then_some(())).await.expect("the first update decoded");
    eventually(|| (!seen.frames.lock().unwrap().is_empty()).then_some(())).await.expect("BGRA frames");
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let before = seen.frames.lock().unwrap().len();
    assert_matches_reference_in(&fake, "work", &screen.snapshot().unwrap(), ScreenPixelFormat::Bgra);

    screen.set_pixel_format(ScreenPixelFormat::Rgba);
    let repaint = eventually(|| seen.frames.lock().unwrap().get(before).cloned()).await.expect("a repaint after the switch");
    assert_eq!((repaint.x, repaint.y, repaint.width, repaint.height), (0, 0, 160, 100), "the whole screen");
    assert_matches_reference_in(&fake, "work", &repaint, ScreenPixelFormat::Rgba);
    screen.set_pixel_format(ScreenPixelFormat::Rgba);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(seen.frames.lock().unwrap().len(), before + 1, "the same order again repaints nothing");
    screen.close_stream();
}

/// A ticket the bridge refuses (used or expired: 4401) is never redialled: the viewer observes
/// again for a fresh one and goes live. A bridge that refuses every ticket ends the stream after
/// a few rapid tries, with the code.
#[tokio::test]
async fn a_refused_ticket_closes_4401_and_the_viewer_observes_again() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_screen("work", FakeScreen::default());
    fake.with(|s| s.display.expire_next_tickets = 1);
    let (_screen, seen) = open(&client, "work").await;
    seen.wait_state("live on the second ticket", is_live).await;
    assert_eq!(fake.requests("display.observe").len(), 2);
    assert_eq!(fake.with(|s| s.display.bridge_closes.clone()), [4401]);
    let tickets: Vec<String> = fake.with(|s| s.display.upgrades.iter().map(|(uri, _)| uri.clone()).collect());
    assert_eq!(tickets.len(), 2);
    assert_ne!(tickets[0], tickets[1], "every dial spends a fresh ticket");
    assert!(matches!(seen.states()[..], [ScreenState::Connecting, ScreenState::Connecting, ScreenState::Live { width: 160, height: 100 }, ..]), "{:?}", seen.states());

    fake.add_screen("dead", FakeScreen::default());
    fake.with(|s| s.display.expire_next_tickets = 10);
    let (_dead, seen) = open(&client, "dead").await;
    let ended = seen.wait_state("the stream given up", |s| matches!(s, ScreenState::Ended { .. })).await;
    assert!(matches!(ended, ScreenState::Ended { code: Some(4401), .. }), "{ended:?}");
    let observes = fake.requests("display.observe").into_iter().filter(|p| p["profile"] == "dead").count();
    assert_eq!(observes, 4, "one observe and three rapid retries");
    fake.assert_contract();
}

/// A screen that stops under the viewer closes 4001 (the app then re-reads the status); a screen
/// that is off refuses the observe with its message; Reconnect starts over.
#[tokio::test]
async fn a_stopped_screen_ends_the_stream_and_reconnect_starts_over() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let script = vec![FakeUpdate { paints: vec![rect(0, 0, 160, 100, Fill::Checker, Encoding::Raw)], last_rect: false }];
    fake.add_screen("work", FakeScreen { script, close_after_script: Some(4001), ..FakeScreen::default() });
    let (screen, seen) = open(&client, "work").await;
    let ended = seen.wait_state("the stream ended", |s| matches!(s, ScreenState::Ended { .. })).await;
    assert!(matches!(ended, ScreenState::Ended { code: Some(4001), .. }), "{ended:?}");
    assert_eq!(fake.requests("display.observe").len(), 1, "4001 is not retried");

    fake.with(|s| s.display.screens.get_mut("work").unwrap().running = false);
    screen.reconnect();
    let refused = seen.wait_state("the observe refused", |s| matches!(s, ScreenState::Ended { code: None, .. })).await;
    assert!(matches!(&refused, ScreenState::Ended { reason, .. } if reason.contains("not running")), "{refused:?}");

    fake.with(|s| {
        let w = s.display.screens.get_mut("work").unwrap();
        w.running = true;
        w.close_after_script = None;
    });
    screen.reconnect();
    seen.wait_state("live again", is_live).await;
    assert_eq!(fake.requests("display.observe").len(), 3);
    fake.assert_contract();
}

/// A message the bridge cannot frame closes 1003; the viewer reports it and does not retry.
#[tokio::test]
async fn a_protocol_close_is_reported() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_screen("work", FakeScreen { close_after_script: Some(1003), ..FakeScreen::default() });
    let (_screen, seen) = open(&client, "work").await;
    let ended = seen.wait_state("the stream ended", |s| matches!(s, ScreenState::Ended { .. })).await;
    assert!(matches!(ended, ScreenState::Ended { code: Some(1003), .. }), "{ended:?}");
    assert_eq!(fake.requests("display.observe").len(), 1);
}

// MARK: - Events

#[derive(Default)]
struct Events(Mutex<Vec<(String, String)>>);

struct EventListener(Arc<Events>);

impl GatewayListener for EventListener {
    fn on_connection_state(&self, _gateway_id: String, _status: ConnectionStatus) {}
    fn on_session_event(&self, _gateway_id: String, _session_id: String, _event: SessionEvent) {}
    fn on_gateway_event(&self, _gateway_id: String, event_type: String, payload_json: String) {
        self.0 .0.lock().unwrap().push((event_type, payload_json));
    }
}

/// `display.status` and `display.lease` arrive as session-less broadcasts for every screen on the
/// host; a screen reads only those naming its `profile_key`, and drops a lease older than the one
/// it holds.
#[tokio::test]
async fn status_and_lease_events_are_read_for_the_screen_s_profile_key() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let events = Arc::new(Events::default());
    client.set_listener(Box::new(EventListener(events.clone())));
    fake.add_screen("work", FakeScreen::default());
    fake.add_screen("play", FakeScreen::default());
    let key = client.display_status("g1".into(), "work".into()).await.unwrap().profile_key;

    let mut stopped = fake.with(|s| s.display_status_json("work")).unwrap();
    stopped["running"] = json!(false);
    fake.broadcast("display.status", fake.with(|s| s.display_status_json("play")).unwrap());
    fake.broadcast("display.status", stopped);
    let lease = |profile: &str, holder: &str, epoch: i64| json!({"profile_key": format!("/home/ana/.hermes/profiles/{profile}"),
        "lease": {"holder": holder, "viewer_id": null, "viewer_hash": "a1b2c3d4e5f6", "since": 2.0, "epoch": epoch, "reason": "Log in, please"}});
    fake.broadcast("display.lease", lease("play", "human", 9));
    fake.broadcast("display.lease", lease("work", "human", 3));
    fake.broadcast("display.lease", lease("work", "agent", 2));
    eventually(|| (events.0.lock().unwrap().len() >= 5).then_some(())).await.expect("five broadcasts");

    let mut held: Option<i64> = Some(1);
    let mut read = Vec::new();
    for (kind, payload) in events.0.lock().unwrap().clone() {
        if let Some(event) = display_event_for_screen(kind, payload, key.clone(), held) {
            if let DisplayEvent::Lease { lease } = &event {
                held = Some(lease.epoch);
            }
            read.push(event);
        }
    }
    assert_eq!(read.len(), 2, "{read:?}");
    assert!(matches!(&read[0], DisplayEvent::Status { status } if !status.running && status.profile_key == key));
    assert!(matches!(&read[1], DisplayEvent::Lease { lease } if lease.holder == DisplayLeaseHolder::Human && lease.epoch == 3 && lease.reason == "Log in, please"));
    fake.assert_contract();
}
