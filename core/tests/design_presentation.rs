//! Shared presentation rules for the bot row, face colours and chat headers.

use hermes_core::design::bot_mark_palette::{blend, rgb, rgb_to_hue};
use hermes_core::{
    bot_appearance, bot_mark_palette, bot_row_is_hot, bot_row_ring_kind, chat_header_status, format_elapsed,
    is_stock_default_bot, normalized_bot_shape, should_show_bot_row, visible_bot_row_bots,
    BotMarkPalette, BotMeta, BotRingKind, BotRowStatus, BotSession, ElapsedParts, HeaderPlatform,
    HeaderState, HeaderStatus, HeaderStatusInput, ProfileSummary, RosterBot,
};

// MARK: - Helpers

#[derive(Clone, Default)]
struct Spec {
    pinned: bool,
    hidden: bool,
    custom: bool,
    color: Option<&'static str>,
    shape: Option<&'static str>,
    /// Unix seconds of the canonical chat's last activity.
    active: Option<f64>,
    /// `BotMeta::created`, milliseconds.
    created: Option<f64>,
    unreachable: bool,
}

fn bot(gateway: &str, name: &str, spec: Spec) -> RosterBot {
    RosterBot {
        gateway_id: gateway.into(),
        gateway_name: gateway.to_uppercase(),
        profile: ProfileSummary {
            name: name.into(),
            display_name: None,
            is_default: name == "default",
            model: None,
            provider: None,
            description: None,
            path: None,
            has_avatar: false,
            previous_names: Vec::new(),
            canonical_session: spec.active.map(|last_active| BotSession {
                id: format!("canonical-{name}"),
                resolved_id: None,
                title: None,
                root_title: None,
                preview: None,
                last_active: Some(last_active),
                message_count: None,
                live_message_count: None,
            }),
            last_session: None,
            bot_meta: Some(BotMeta {
                pinned: spec.pinned,
                hidden: spec.hidden,
                custom: spec.custom,
                color: spec.color.map(str::to_owned),
                shape: spec.shape.map(str::to_owned),
                created: spec.created,
                ..BotMeta::default()
            }),
            ui_meta_json: None,
            bot_meta_revision: None,
        },
        hermes_handle_taken: false,
        reachable: !spec.unreachable,
    }
}

fn active(seconds: f64) -> Spec {
    Spec { active: Some(seconds), ..Spec::default() }
}

fn ids(bots: &[RosterBot]) -> Vec<String> {
    bots.iter().map(RosterBot::id).collect()
}

fn listed(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn status(open: bool, working: bool, unread: bool, needs_you: bool) -> BotRowStatus {
    BotRowStatus { open, working, unread, needs_you, ..Default::default() }
}

// MARK: - Bots row: order, hidden, gateway scope

/// Pinned first, then the latest activity; equal activity keeps the roster's order.
#[test]
fn row_orders_pinned_then_recent_and_keeps_ties_in_roster_order() {
    let roster = vec![
        bot("g1", "default", active(100.0)),
        bot("g1", "Atlas", Spec { pinned: true, active: Some(50.0), ..Spec::default() }),
        bot("g1", "Musa", active(300.0)),
        bot("g1", "Ledger", active(300.0)),
        bot("g1", "Lumi", Spec { pinned: true, active: Some(10.0), ..Spec::default() }),
        bot("g1", "Quiet", Spec::default()),
        // Created (ms) after every chat's last activity: its creation is its activity.
        bot("g1", "Fresh", Spec { created: Some(400_000.0), ..Spec::default() }),
    ];
    let row = visible_bot_row_bots(roster, listed(&["g1"]));
    assert_eq!(
        ids(&row),
        ["g1::Atlas", "g1::Lumi", "g1::Fresh", "g1::Musa", "g1::Ledger", "g1::default", "g1::Quiet"]
    );
}

/// The desktop's and phones' former vectors: hidden bots are out, and the default bot's working +
/// unread state does not pull it ahead (the projection takes no state at all).
#[test]
fn row_leaves_hidden_bots_out_and_state_never_reorders() {
    let roster = vec![
        bot("g1", "default", active(100.0)),
        bot("g1", "Atlas", Spec { pinned: true, active: Some(50.0), ..Spec::default() }),
        bot("g1", "HiddenBot", Spec { pinned: true, hidden: true, active: Some(999.0), ..Spec::default() }),
        bot("g1", "Musa", active(300.0)),
        bot("g2", "Writer", Spec { pinned: true, active: Some(500.0), ..Spec::default() }),
    ];
    let row = visible_bot_row_bots(roster.clone(), listed(&["g1"]));
    assert_eq!(ids(&row), ["g1::Atlas", "g1::Musa", "g1::default"]);

    // Whatever each ball shows, the order is the projection's: statuses are applied after it.
    for bits in 0..16u8 {
        let state = status(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
        let marked: Vec<(String, BotRingKind)> = visible_bot_row_bots(roster.clone(), listed(&["g1"]))
            .iter()
            .map(|b| (b.id(), if b.name() == "default" { state.ring_kind() } else { BotRingKind::None }))
            .collect();
        assert_eq!(marked.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["g1::Atlas", "g1::Musa", "g1::default"]);
    }
}

/// Only listed gateways' bots; with every gateway listed, one order across them.
#[test]
fn row_is_scoped_to_the_listed_gateways() {
    let roster = vec![
        bot("g1", "default", active(100.0)),
        bot("g1", "atlas", Spec { pinned: true, active: Some(300.0), ..Spec::default() }),
        bot("g2", "default", active(50.0)),
        bot("g2", "musa", active(200.0)),
    ];
    assert_eq!(ids(&visible_bot_row_bots(roster.clone(), listed(&["g1"]))), ["g1::atlas", "g1::default"]);
    assert_eq!(ids(&visible_bot_row_bots(roster.clone(), listed(&["g2"]))), ["g2::musa", "g2::default"]);
    assert_eq!(
        ids(&visible_bot_row_bots(roster.clone(), listed(&["g1", "g2"]))),
        ["g1::atlas", "g2::musa", "g1::default", "g2::default"]
    );
    assert!(visible_bot_row_bots(roster.clone(), Vec::new()).is_empty());
    assert!(visible_bot_row_bots(roster, listed(&["g3"])).is_empty());
    assert!(visible_bot_row_bots(Vec::new(), listed(&["g1"])).is_empty());
}

/// The old Bots pane's filter (iOS `preferReachable`, kept): a row an unreachable gateway still
/// lists gives way to a reachable bot of the same name, over the whole roster, before the scope;
/// an unreachable gateway's other bots stay, in order.
#[test]
fn row_prefers_reachable_bots_over_unreachable_twins() {
    let down = |spec: Spec| Spec { unreachable: true, ..spec };
    let roster = vec![
        bot("lan", "default", down(active(900.0))),
        bot("lan", "atlas", down(active(800.0))),
        bot("lan", "solo", down(active(700.0))),
        bot("p2p", "default", active(100.0)),
        bot("p2p", "atlas", active(50.0)),
    ];
    assert_eq!(
        ids(&visible_bot_row_bots(roster.clone(), listed(&["lan", "p2p"]))),
        ["lan::solo", "p2p::default", "p2p::atlas"]
    );
    // The twin gives way even while only its own gateway is listed.
    assert_eq!(ids(&visible_bot_row_bots(roster.clone(), listed(&["lan"]))), ["lan::solo"]);
    // With no reachable twin, an unreachable gateway's bots all stay.
    let alone: Vec<RosterBot> = roster.into_iter().filter(|b| b.gateway_id == "lan").collect();
    assert_eq!(ids(&visible_bot_row_bots(alone, listed(&["lan"]))), ["lan::default", "lan::atlas", "lan::solo"]);
}

// MARK: - Bots row: visibility

#[test]
fn row_shows_only_with_a_bot_other_than_the_stock_default() {
    let stock = bot("g1", "default", active(100.0));
    let custom_default = bot("g1", "default", Spec { custom: true, ..active(100.0) });
    let atlas = bot("g1", "Atlas", active(200.0));
    assert!(!should_show_bot_row(Vec::new()));
    assert!(!should_show_bot_row(vec![stock.clone()]));
    assert!(should_show_bot_row(vec![custom_default.clone()]));
    assert!(should_show_bot_row(vec![stock.clone(), atlas.clone()]));
    assert!(should_show_bot_row(vec![atlas]));
    // Two gateways' stock defaults are still only defaults.
    assert!(!should_show_bot_row(vec![stock.clone(), bot("g2", "default", Spec::default())]));
    // "default" is matched trimmed and in any ASCII case.
    assert!(!should_show_bot_row(vec![bot("g1", " Default ", Spec::default())]));
    // A custom bot that is hidden is not in the visible list, so it shows no row.
    let roster = vec![stock, bot("g1", "Ghost", Spec { hidden: true, ..Spec::default() })];
    assert!(!should_show_bot_row(visible_bot_row_bots(roster, listed(&["g1"]))));
}

#[test]
fn stock_default_is_the_uncustomised_default_bot() {
    assert!(is_stock_default_bot(bot("g1", "default", Spec::default())));
    assert!(is_stock_default_bot(bot("g1", "DEFAULT", Spec::default())));
    assert!(!is_stock_default_bot(bot("g1", "default", Spec { custom: true, ..Spec::default() })));
    assert!(!is_stock_default_bot(bot("g1", "Atlas", Spec::default())));
    let mut no_meta = bot("g1", "default", Spec::default());
    no_meta.profile.bot_meta = None;
    assert!(is_stock_default_bot(no_meta));
}

// MARK: - Bots row: states and rings

/// Every combination: no ring; the name is highlighted for
/// working, unread or needs you, never for open alone. The dot and the `?` pill are the flags.
#[test]
fn every_status_combination_has_no_ring_and_the_right_highlight() {
    for bits in 0..16u8 {
        let (open, working, unread, needs_you) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
        let state = status(open, working, unread, needs_you);
        let ring = BotRingKind::None;
        assert_eq!(state.ring_kind(), ring, "{state:?}");
        assert_eq!(bot_row_ring_kind(state), ring, "{state:?}");
        assert_eq!(state.is_hot(), working || unread || needs_you, "{state:?}");
        assert_eq!(bot_row_is_hot(state), state.is_hot(), "{state:?}");
    }
    assert_eq!(BotRowStatus::default(), status(false, false, false, false));
}

#[test]
fn status_vectors_from_the_apps() {
    let idle = BotRowStatus::default();
    assert_eq!((idle.ring_kind(), idle.is_hot()), (BotRingKind::None, false));
    let open = BotRowStatus { open: true, ..BotRowStatus::default() };
    assert_eq!((open.ring_kind(), open.is_hot()), (BotRingKind::None, false));
    let waiting = BotRowStatus { needs_you: true, ..BotRowStatus::default() };
    assert_eq!((waiting.ring_kind(), waiting.is_hot()), (BotRingKind::None, true));
    let unread = BotRowStatus { unread: true, ..BotRowStatus::default() };
    assert_eq!((unread.ring_kind(), unread.is_hot()), (BotRingKind::None, true));
    let open_unread = BotRowStatus { open: true, unread: true, ..BotRowStatus::default() };
    assert_eq!((open_unread.ring_kind(), open_unread.is_hot()), (BotRingKind::None, true));
    let all = status(true, true, true, true);
    assert_eq!((all.ring_kind(), all.is_hot()), (BotRingKind::None, true));
}

fn palette_of(bot: RosterBot) -> BotMarkPalette {
    let stock = is_stock_default_bot(bot.clone());
    bot_mark_palette(bot_appearance(bot), stock)
}

#[test]
fn palette_golden_vectors_for_bots() {
    let stock = palette_of(bot("g", "default", Spec::default()));
    assert!(stock.themed);
    assert_eq!((stock.shape.as_str(), stock.gaze), ("circle", 0));
    for (name, shape, gaze, body) in [
        ("Angelos", "hexagon", 2, 0xc5e84a),
        ("Atlas", "capsule", 3, 0x3b82f6),
        ("Musa", "cloud", 2, 0x66d1ff),
        ("Ledger", "pebble", 3, 0x3b82f6),
        ("Nimbus SEO", "capsule", 5, 0x4de0c0),
        ("Lumi", "hexagon", 0, 0xff8fb1),
        ("Reviewer", "hexagon", 4, 0x4de0c0),
        ("default", "circle", 0, 0xc5e84a),
        ("", "circle", 0, 0x66d1ff),
        ("é", "pebble", 5, 0x4de0c0),
        ("🐴", "hexagon", 1, 0xc5e84a),
        ("research", "capsule", 5, 0x3b82f6),
        ("coder", "hexagon", 2, 0xff5f6d),
    ] {
        let p = palette_of(bot("g", name, Spec { custom: true, shape: None, ..Spec::default() }));
        assert_eq!(p.themed, name=="default");
        assert_eq!((p.shape.as_str(), p.gaze, p.body, p.eye), (shape, gaze, body, if matches!(body,0xff9a6b|0xffd052|0xc5e84a|0x34d399|0x4de0c0|0x66d1ff|0xff8fb1|0xf6f0e4){0x141416}else{0xffffff}), "{name}");
    }
}

#[test]
fn picked_color_and_eye_threshold() {
    for (color, body, eye) in [("#cccccc", 0xf6f0e4, 0x141416), ("#cdcdcd", 0xf6f0e4, 0x141416),
        ("#efe9dc", 0xf6f0e4, 0x141416), ("hsl(0 100% 50%)", 0xff9a6b, 0x141416),
        ("bad", 0x3b82f6, 0xffffff)] {
        let p = palette_of(bot("g", "Atlas", Spec { color: Some(color), ..Spec::default() }));
        assert_eq!((p.body,p.eye),(body,eye),"{color}");
    }
}

#[test]
fn hue_blend_and_rgb_vectors() {
    let hues = [
        ((1.2, -0.1, 0.5), 332.3076923076923),
        ((0.5, 0.5, 0.5), 0.0),
        ((0.5, 0.5, 0.5000001), 0.0),
        ((0.0, 0.0, 0.0), 0.0),
        ((1.0, 1.0, 1.0), 0.0),
        ((1.0, 0.0, 1e-7), 359.999994),
        ((0.2, 0.4, 0.4), 180.0),
        ((0.4, 0.4, 0.2), 60.0),
        ((0.9, 0.1, 0.5), 330.0),
        ((0.123, 0.456, 0.789), 210.0),
        ((0.996, 0.002, 0.998), 299.87951807228916),
        ((1.0, 0.0, 0.0), 0.0),
        ((0.0, 1.0, 0.0), 120.0),
        ((0.0, 0.0, 1.0), 240.0),
    ];
    for ((r, g, b), hue) in hues {
        assert_eq!(rgb_to_hue(r, g, b).to_bits(), f64::to_bits(hue), "({r}, {g}, {b}) → {}", rgb_to_hue(r, g, b));
    }
    assert_eq!(blend(0xF6F1E8, 0x000000, 0.10), 0xDDD9D1);
    assert_eq!(blend(0x16161A, 0xFFFFFF, 0.12), 0x323235);
    assert_eq!(blend(0x123456, 0xABCDEF, 0.0), 0x123456);
    assert_eq!(blend(0x123456, 0xABCDEF, 1.0), 0xABCDEF);
    assert_eq!(blend(0x000000, 0xFFFFFF, 0.5), 0x808080, "127.5 rounds away from zero");
    assert_eq!(rgb(0.5, 0.5, 0.5), 0x808080);
    assert_eq!(rgb(1.2, -0.1, 0.5), 0xFF0080, "clamped");
    assert_eq!(rgb(f64::NAN, 0.0, 1.0), 0x0000FF, "not a number is 0");
}

#[test]
fn shape_fallbacks() {
    for shape in hermes_core::BOT_AVATAR_SHAPES {
        assert_eq!(normalized_bot_shape((*shape).into()), *shape);
    }
    for (pick, shape) in [("pill","capsule"),("drop","droplet"),("droplet","droplet"),("cloud","cloud")] {
        assert_eq!(palette_of(bot("g","Atlas", Spec {shape:Some(pick), ..Spec::default()})).shape,shape);
    }
    for unknown in ["sigil-3", "blobatar:abc", "Cloud", ""] {
        assert_eq!(normalized_bot_shape(unknown.into()), "circle");
        let p = palette_of(bot("g", "Atlas", Spec { shape: Some(unknown), ..Spec::default() }));
        assert_eq!(p.shape, "capsule");
    }
}

// MARK: - Header status (spec §8)

fn input(busy: bool, platform: HeaderPlatform) -> HeaderStatusInput {
    HeaderStatusInput {
        busy,
        platform,
        model: None,
        effort: None,
        include_effort: true,
        running_tools: 0,
        elapsed_seconds: 0.0,
        idle_connection: None,
    }
}

fn hidden() -> HeaderStatus {
    HeaderStatus { state: HeaderState::Hidden, model: None, effort: None, tool_count: 0, elapsed: None, connection: None }
}

fn elapsed(whole_seconds: u64, tenths: u32, minutes: u64, seconds_of_minute: u32) -> ElapsedParts {
    ElapsedParts { whole_seconds, tenths, minutes, seconds_of_minute }
}

/// §8 desktop vectors: `Running · 4.0s`, `Running · 1 tool · 6.1s`, `Running · 3 tools · 1m 05s`;
/// idle shows nothing, even with a connection wording.
#[test]
fn desktop_header_shows_tools_and_time_while_running() {
    let running = |tools: u32, seconds: f64| {
        chat_header_status(HeaderStatusInput {
            running_tools: tools,
            elapsed_seconds: seconds,
            model: Some("opus".into()),
            effort: Some("high".into()),
            ..input(true, HeaderPlatform::Desktop)
        })
    };
    let expect = |tools: u32, parts: ElapsedParts| HeaderStatus {
        state: HeaderState::Running,
        tool_count: tools,
        elapsed: Some(parts),
        ..hidden()
    };
    assert_eq!(running(0, 4.04), expect(0, elapsed(4, 0, 0, 4)));
    assert_eq!(running(1, 6.1), expect(1, elapsed(6, 1, 0, 6)));
    assert_eq!(running(3, 65.0), expect(3, elapsed(65, 0, 1, 5)));
    assert_eq!(
        chat_header_status(HeaderStatusInput {
            running_tools: 2,
            elapsed_seconds: 12.0,
            idle_connection: Some("casa · P2P".into()),
            ..input(false, HeaderPlatform::Desktop)
        }),
        hidden()
    );
}

/// §8 phone vectors: `Running · opus · high`, `Running · opus`, `Running`, and iOS's narrow bar
/// (`include_effort` false) `Running · opus`. Tools and time are the desktop's.
#[test]
fn phone_header_shows_model_and_effort_while_running() {
    let phone = |model: Option<&str>, effort: Option<&str>, include_effort: bool| {
        chat_header_status(HeaderStatusInput {
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
            include_effort,
            running_tools: 3,
            elapsed_seconds: 65.0,
            ..input(true, HeaderPlatform::Phone)
        })
    };
    let expect = |model: Option<&str>, effort: Option<&str>| HeaderStatus {
        state: HeaderState::Running,
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        ..hidden()
    };
    assert_eq!(phone(Some("opus"), Some("high"), true), expect(Some("opus"), Some("high")));
    assert_eq!(phone(Some("opus"), None, true), expect(Some("opus"), None));
    assert_eq!(phone(None, None, true), expect(None, None));
    assert_eq!(phone(Some("opus"), Some("high"), false), expect(Some("opus"), None));
    // No model: just running, even with an effort; blanks count as nothing; parts are trimmed.
    assert_eq!(phone(None, Some("high"), true), expect(None, None));
    assert_eq!(phone(Some("  "), Some("high"), true), expect(None, None));
    assert_eq!(phone(Some("opus"), Some(""), true), expect(Some("opus"), None));
    assert_eq!(phone(Some(" opus "), Some(" high\n"), true), expect(Some("opus"), Some("high")));
}

/// Idle, a phone shows the connection as the app already words it, else nothing.
#[test]
fn phone_header_between_turns_shows_the_connection_wording_or_nothing() {
    let idle = |connection: Option<&str>| {
        chat_header_status(HeaderStatusInput {
            model: Some("opus".into()),
            effort: Some("high".into()),
            idle_connection: connection.map(str::to_owned),
            ..input(false, HeaderPlatform::Phone)
        })
    };
    assert_eq!(idle(None), hidden());
    assert_eq!(idle(Some(" ")), hidden());
    assert_eq!(idle(Some("")), hidden());
    let shown = HeaderStatus { state: HeaderState::Idle, connection: Some("casa · P2P".into()), ..hidden() };
    assert_eq!(idle(Some("casa · P2P")), shown);
    assert_eq!(idle(Some(" casa · P2P ")), shown);
    assert_eq!(
        idle(Some("casa · Paused")),
        HeaderStatus { state: HeaderState::Idle, connection: Some("casa · Paused".into()), ..hidden() }
    );
}

// MARK: - Elapsed time: rounded down to the tenth

#[test]
fn elapsed_rounds_down_to_the_tenth() {
    let cases: Vec<(f64, ElapsedParts)> = vec![
        (0.0, elapsed(0, 0, 0, 0)),
        (0.05, elapsed(0, 0, 0, 0)),
        (0.099_999, elapsed(0, 0, 0, 0)),
        (0.1, elapsed(0, 1, 0, 0)),
        (2.1, elapsed(2, 1, 0, 2)),
        (4.04, elapsed(4, 0, 0, 4)),
        (4.21, elapsed(4, 2, 0, 4)),
        (4.25, elapsed(4, 2, 0, 4)),
        (6.1, elapsed(6, 1, 0, 6)),
        (6.15, elapsed(6, 1, 0, 6)),
        (6.19, elapsed(6, 1, 0, 6)),
        (59.94, elapsed(59, 9, 0, 59)),
        (59.96, elapsed(59, 9, 0, 59)),
        (59.99, elapsed(59, 9, 0, 59)),
        (60.0, elapsed(60, 0, 1, 0)),
        (61.0, elapsed(61, 0, 1, 1)),
        (65.0, elapsed(65, 0, 1, 5)),
        (75.31, elapsed(75, 3, 1, 15)),
        (125.7, elapsed(125, 7, 2, 5)),
        (3_599.99, elapsed(3_599, 9, 59, 59)),
        (3_600.0, elapsed(3_600, 0, 60, 0)),
        (3_661.25, elapsed(3_661, 2, 61, 1)),
        (36_000.0, elapsed(36_000, 0, 600, 0)),
        (-3.0, elapsed(0, 0, 0, 0)),
        (-0.0, elapsed(0, 0, 0, 0)),
        (f64::NAN, elapsed(0, 0, 0, 0)),
        (f64::NEG_INFINITY, elapsed(0, 0, 0, 0)),
    ];
    for (seconds, parts) in cases {
        assert_eq!(format_elapsed(seconds), parts, "{seconds}");
    }
}

/// Every time written with one or two decimals up to an hour lands on its own tenth, not the
/// one before (floating-point products such as 6.1 × 10 must not floor to 60).
#[test]
fn elapsed_never_loses_a_tenth_to_floating_point() {
    for hundredths in 0..360_000u64 {
        let seconds = hundredths as f64 / 100.0;
        let parts = format_elapsed(seconds);
        let tenths_total = parts.whole_seconds * 10 + u64::from(parts.tenths);
        assert_eq!(tenths_total, hundredths / 10, "{seconds}");
        assert_eq!(parts.minutes * 60 + u64::from(parts.seconds_of_minute), parts.whole_seconds);
    }
}

#[test]
fn bot_other_chats_excludes_main_and_sorts_routines_with_chats() {
    let owner = bot("gateway", "ops", active(1.));
    let row = |profile: &str, id: &str, title: &str, updated: Option<u64>, started: Option<u64>, source: &str| {
        serde_json::from_value(serde_json::json!({
            "profile": profile, "session_id": id, "title": title,
            "updated_at": updated, "started_at": started,
            "message_count": 1, "running": false, "source": source
        }))
        .unwrap()
    };
    let rows = hermes_core::design::bot_row::bot_other_chats(
        owner,
        vec![
            row("ops", "canonical-ops", "ops", Some(5), None, "gui"),
            row("ops", "main-exact", "Bot Chat", Some(4), None, "gui"),
            row("ops", "main-padded", "  Bot Chat  ", Some(6), None, "gui"),
            row("ops", "first", "First", Some(2), None, "gui"),
            row("other", "skip", "Other", Some(8), None, "gui"),
            row("ops", "run", "Nightly", Some(3), None, "cron"),
            row("ops", "started-only", "Started", None, Some(7), "gui"),
            row("ops", "no-time", "Untimed", None, None, "gui"),
        ],
    );
    assert_eq!(
        rows.iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        ["started-only", "run", "first", "no-time"]
    );
    assert_eq!(rows[1].source.as_deref(), Some("cron"));
    assert_eq!(
        hermes_core::design::bot_row::chat_row_mark(
            rows[1].profile.clone(),
            rows[1].source.clone(),
            hermes_core::design::bot_row::BotRowStatus::default(),
            false,
        ),
        hermes_core::design::bot_row::ChatRowMark::Calendar
    );
}
