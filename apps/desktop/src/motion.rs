//! Motion tokens shared with the phone apps (design spec §2), as plain maths so `portable/` can
//! test them on any machine: the easing curves, the durations, the "Thinking" sweep and the fade
//! of freshly streamed words. `theme.rs` hands them to GPUI.

use std::{ops::Range, time::Duration};

use hermes_core::design::tokens;
use hermes_core::{
    ElapsedParts, HeaderPlatform, HeaderState, HeaderStatusInput, chat_header_status,
};

// The durations and springs are the core's (`hermes_core::design::tokens`), which the phones get as
// generated constants; the curves' maths is the desktop's.

/// Hover, press, colour.
pub const MICRO: u64 = tokens::MICRO_MS;
/// Chips, icon swaps.
pub const QUICK: u64 = tokens::QUICK_MS;
/// Arrivals, sheets, expansions.
pub const MOVE: u64 = tokens::MOVE_MS;
/// Empty state, first send. Shared with the phone apps; the desktop has no empty state yet.
#[allow(dead_code)]
pub const HERO: u64 = tokens::HERO_MS;
/// Each streamed chunk fading in.
pub const WORD: u64 = tokens::WORD_MS;
/// The longest anything may take with Reduce motion on (a fade, nothing travelling or turning).
pub const REDUCED: u64 = tokens::REDUCED_MS;
/// One turn of the busy ring.
pub const BUSY_TURN: u64 = tokens::BUSY_TURN_MS;
/// One pass of the light across "Thinking".
pub const SHIMMER: u64 = tokens::SHIMMER_MS;
/// One beat of a running tool's dot.
pub const PULSE: u64 = tokens::PULSE_MS;

/// How long an animation of `milliseconds` lasts with Reduce motion on.
pub const fn reduced(milliseconds: u64) -> u64 {
    if milliseconds < REDUCED {
        milliseconds
    } else {
        REDUCED
    }
}

/// A damped harmonic spring from 0 to 1, normalised so it ends exactly on 1 at `t = 1`.
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub zeta: f32,
    pub omega: f32,
}

/// Arrivals, sheets, expanding cards, chevrons: about 0.3% overshoot.
pub const SPRING: Spring = Spring {
    zeta: tokens::SPRING_DAMPING,
    omega: tokens::SPRING_OMEGA,
};

/// Signature moments only (the send button's glyph, a finished tool's ✓, a new bot ball):
/// about 8% overshoot.
pub const BOUNCE: Spring = Spring {
    zeta: tokens::BOUNCE_DAMPING,
    omega: tokens::BOUNCE_OMEGA,
};

impl Spring {
    fn raw(self, t: f32) -> f32 {
        let root = (1. - self.zeta * self.zeta).sqrt();
        let wd = self.omega * root;
        let decay = (-self.zeta * self.omega * t).exp();
        1. - decay * ((wd * t).cos() + (self.zeta / root) * (wd * t).sin())
    }

    /// The curve at `t` (clamped to `0..=1`).
    pub fn at(self, t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        if t <= 0. {
            0.
        } else if t >= 1. {
            1.
        } else {
            self.raw(t) / self.raw(1.)
        }
    }
}

/// Quartic ease-out: fades, the stream's fade-in, glows.
pub fn smooth(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(4)
}

/// Ease the light in and out with zero velocity at both ends.
fn light_level(t: f32) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * t).cos()
}

pub fn breath_opacity(phase: f32) -> f32 {
    1. - 0.45 * light_level(2. * phase)
}

/// How lit a character at `x` (0 at the word's left edge, 1 at its right) is, `phase` of the way
/// through one sweep: 0 is the resting colour, 1 the full highlight. The light enters from the
/// left, crosses, and rests past the right edge for the rest of the loop, as the reference's
/// 260%-wide gradient does.
pub fn shimmer(x: f32, phase: f32) -> f32 {
    // From `background-position: 100% → -60%` on a 2.6× gradient peaking at its middle.
    const FROM: f32 = -0.3;
    const TRAVEL: f32 = 2.56;
    // The gradient ramps from 38% to 50% (and back to 62%) of its 2.6× width.
    const HALF_WIDTH: f32 = 0.312;
    let peak = FROM + TRAVEL * phase.rem_euclid(1.);
    light_level((1. - (x - peak).abs() / HALF_WIDTH).max(0.))
}

/// Elapsed time for the desktop chat header: `6.1s` under 60 s, `1m 05s` from 60 s, rounded
/// down (`hermes_core::format_elapsed`).
pub fn format_header_elapsed(parts: ElapsedParts) -> String {
    if parts.minutes == 0 {
        format!("{}.{}s", parts.whole_seconds, parts.tenths)
    } else {
        format!("{}m {:02}s", parts.minutes, parts.seconds_of_minute)
    }
}

/// Desktop chat header status line (design spec §8): `Running · N tool(s) · elapsed` while busy,
/// `None` when idle. What it shows is the core's (`hermes_core::chat_header_status`); the words are
/// these.
pub fn header_status(busy: bool, running_tools: usize, elapsed: Duration) -> Option<String> {
    let status = chat_header_status(HeaderStatusInput {
        busy,
        platform: HeaderPlatform::Desktop,
        model: None,
        effort: None,
        include_effort: false,
        running_tools: u32::try_from(running_tools).unwrap_or(u32::MAX),
        elapsed_seconds: elapsed.as_secs_f64(),
        idle_connection: None,
    });
    if status.state != HeaderState::Running {
        return None;
    }
    let mut line = String::from("Running");
    match status.tool_count {
        0 => {}
        1 => line.push_str(" · 1 tool"),
        n => line.push_str(&format!(" · {n} tools")),
    }
    if let Some(parts) = status.elapsed {
        line.push_str(" · ");
        line.push_str(&format_header_elapsed(parts));
    }
    Some(line)
}

/// How visible a chunk streamed `age` ago is: it fades in over `WORD` with `smooth`.
pub fn word_opacity(age: Duration) -> f32 {
    smooth(age.as_secs_f32() * 1000. / WORD as f32)
}

/// Characters rendering can take away: emphasis, strike and code-span marks.
fn markup(character: char) -> bool {
    matches!(character, '*' | '_' | '~' | '`')
}

/// Whether a streamed piece adds anything to see. Whitespace ("\n\n", a trailing space) and
/// bare marks (a closing `**`) do not, so they never fade text already on screen.
pub fn shows_something(piece: &str) -> bool {
    piece
        .chars()
        .any(|character| !character.is_whitespace() && !markup(character))
}

/// Byte ranges at the end of `shown` that are still fading in, with how visible each is.
///
/// `source` is the Markdown streamed so far and `chunks` the pieces of it still fading, oldest
/// first, as `(byte where the piece starts in source, its opacity)`. `shown` is the source
/// rendered, so each piece is found by its distance from the visible end: what it adds up to
/// the end of the source less its trailing whitespace, not counting the marks rendering takes
/// away. Fully visible pieces are left out.
pub fn fading_tail(shown: &str, source: &str, chunks: &[(usize, f32)]) -> Vec<(Range<usize>, f32)> {
    let visible = source.trim_end();
    let lengths: Vec<(usize, f32)> = chunks
        .iter()
        .enumerate()
        .map(|(position, &(start, opacity))| {
            let end = chunks
                .get(position + 1)
                .map_or(visible.len(), |&(next, _)| next)
                .min(visible.len());
            let piece = visible.get(start.min(end)..end).unwrap_or_default();
            let length = piece
                .chars()
                .filter(|character| !markup(*character))
                .count();
            (length, opacity)
        })
        .collect();
    let byte_at = |index: usize| {
        shown
            .char_indices()
            .nth(index)
            .map_or(shown.len(), |(byte, _)| byte)
    };
    // The newest piece ends the shown text; each older one ends where the next began.
    let mut end = shown.chars().count();
    let mut out = Vec::new();
    for (length, opacity) in lengths.into_iter().rev() {
        let start = end.saturating_sub(length);
        if opacity < 1. && start < end {
            out.push((byte_at(start)..byte_at(end), opacity.clamp(0., 1.)));
        }
        end = start;
    }
    out.reverse();
    out
}

/// Whether a block opened or closed `since` ago is still unfolding or folding (`MOVE`).
pub fn unfolding(since: Option<Duration>) -> bool {
    since.is_some_and(|since| since < Duration::from_millis(MOVE))
}

/// How a finished tool's ✓ looks `since` it finished, as `(scale, opacity)`: popping in on
/// `BOUNCE` over `QUICK` from 30% size, or with Reduce motion only fading in over `REDUCED`.
/// `None` once it rests, and for a tool that did not finish while the chat was open. It is
/// read from the clock, so drawing the row again never replays it.
pub fn check_pop(since: Option<Duration>, reduce: bool) -> Option<(f32, f32)> {
    let milliseconds = since?.as_secs_f32() * 1000.;
    if reduce {
        let t = milliseconds / REDUCED as f32;
        return (t < 1.).then_some((1., t));
    }
    let t = milliseconds / QUICK as f32;
    if t >= 1. {
        return None;
    }
    let eased = BOUNCE.at(t);
    Some((0.3 + 0.7 * eased, eased.clamp(0., 1.)))
}

/// The chat header's busy ring as drawn: its size and ink as shares of the resting ring, and how
/// much of its slot (the ring and the gap after it) it takes, pushing the title over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderRing {
    pub scale: f32,
    pub opacity: f32,
    /// 0: the title at the leading edge; 1: moved over by the ring and its gap.
    pub room: f32,
}

impl HeaderRing {
    /// At rest while a turn runs.
    pub const SHOWN: Self = Self {
        scale: 1.,
        opacity: 1.,
        room: 1.,
    };
}

/// The chat header's busy ring (design spec §8) `since` the turn started (`busy`) or ended. It is
/// there only while a turn runs: it springs in from `HEADER_RING_FROM_SCALE` and fades up over
/// `QUICK` while the title slides over to make room, and goes the same way back when the turn
/// ends. With Reduce motion on it only fades, over `REDUCED`, and the title moves at once. `None`:
/// no ring. A header that saw no start or end (`since` is `None`: the chat opened mid-turn, or
/// between turns) shows the ring, or not, as it is. Read from the clock, so drawing the header
/// again never replays it.
pub fn header_ring(busy: bool, since: Option<Duration>, reduce: bool) -> Option<HeaderRing> {
    let resting = busy.then_some(HeaderRing::SHOWN);
    let Some(since) = since else {
        return resting;
    };
    let length = (if reduce { REDUCED } else { QUICK }) as f32;
    let t = since.as_secs_f32() * 1000. / length;
    if t >= 1. {
        return resting;
    }
    if reduce {
        // The title takes its place at once: over as the ring fades in, back once it has gone.
        let opacity = if busy { t } else { 1. - t };
        return Some(HeaderRing {
            scale: 1.,
            opacity,
            room: 1.,
        });
    }
    let eased = SPRING.at(t);
    let shown = if busy { eased } else { 1. - eased };
    let from = tokens::HEADER_RING_FROM_SCALE;
    Some(HeaderRing {
        scale: from + (1. - from) * shown,
        opacity: shown.clamp(0., 1.),
        room: shown.clamp(0., 1.),
    })
}

/// How far into its coming or going the header ring starts when a turn starts or ends `previous`
/// after the last start or end: a ring still on its way turns around where it is (a queued turn
/// starting as the last one ends) instead of vanishing and starting over. The chat dates the new
/// start or end this much earlier.
pub fn header_ring_head_start(previous: Option<Duration>, reduce: bool) -> Duration {
    let Some(previous) = previous else {
        return Duration::ZERO;
    };
    let length = if reduce { REDUCED } else { QUICK };
    let t = previous.as_secs_f32() * 1000. / length as f32;
    if t >= 1. {
        return Duration::ZERO;
    }
    let resumed = if reduce {
        // A linear fade: as far from its end as the last one came from its start.
        1. - t
    } else {
        // Where the spring reaches what is still shown of the ring: the first t' with
        // `SPRING(t') = 1 - SPRING(t)` (it only rises until it first reaches 1).
        let level = 1. - SPRING.at(t);
        let (mut low, mut high) = (0_f32, 1_f32);
        for _ in 0..24 {
            let middle = (low + high) / 2.;
            if SPRING.at(middle) < level {
                low = middle;
            } else {
                high = middle;
            }
        }
        high
    };
    Duration::from_secs_f32(resumed * length as f32 / 1000.)
}

/// Lays `overlay` ranges over `base` ranges (both sorted and non-overlapping), splitting where
/// they cross, so text runs can carry both: `combine(base style, overlay value)` styles each piece.
pub fn overlay_ranges<T: Clone, O: Copy>(
    base: &[(Range<usize>, T)],
    overlay: &[(Range<usize>, O)],
    combine: impl Fn(Option<&T>, Option<O>) -> T,
) -> Vec<(Range<usize>, T)> {
    let mut cuts: Vec<usize> = base
        .iter()
        .map(|(range, _)| range)
        .chain(overlay.iter().map(|(range, _)| range))
        .flat_map(|range| [range.start, range.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    fn find<X>(ranges: &[(Range<usize>, X)], at: usize) -> Option<usize> {
        ranges.iter().position(|(range, _)| range.contains(&at))
    }
    let mut out = Vec::new();
    for piece in cuts.windows(2) {
        let (start, end) = (piece[0], piece[1]);
        let under = find(base, start).map(|index| &base[index].1);
        let over = find(overlay, start).map(|index| overlay[index].1);
        if under.is_none() && over.is_none() {
            continue;
        }
        out.push((start..end, combine(under, over)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::format_elapsed;

    /// `--ease-spring` and `--ease-bounce` in the motion reference (`reference/index.html`),
    /// sampled at `t = i / 40` from the same maths; the phone apps check the same vectors.
    const SPRING_SAMPLES: [f32; 41] = [
        0., 0.0349, 0.1181, 0.2251, 0.3396, 0.4511, 0.5537, 0.6443, 0.7218, 0.7865, 0.8393, 0.8814,
        0.9145, 0.9399, 0.9591, 0.9733, 0.9836, 0.9909, 0.9958, 0.9991, 1.0011, 1.0022, 1.0028,
        1.0029, 1.0028, 1.0026, 1.0023, 1.0019, 1.0016, 1.0013, 1.0010, 1.0008, 1.0006, 1.0005,
        1.0003, 1.0002, 1.0002, 1.0001, 1.0001, 1., 1.,
    ];
    const BOUNCE_SAMPLES: [f32; 41] = [
        0., 0.0460, 0.1589, 0.3068, 0.4653, 0.6173, 0.7518, 0.8631, 0.9492, 1.0111, 1.0515, 1.0740,
        1.0826, 1.0812, 1.0733, 1.0616, 1.0485, 1.0355, 1.0237, 1.0138, 1.0059, 1.0001, 0.9962,
        0.9938, 0.9928, 0.9927, 0.9932, 0.9941, 0.9952, 0.9963, 0.9973, 0.9982, 0.9989, 0.9994,
        0.9998, 1., 1.0002, 1.0002, 1.0002, 1.0001, 1.,
    ];

    fn peak(spring: Spring) -> f32 {
        (0..=4000)
            .map(|i| spring.at(i as f32 / 4000.))
            .fold(0., f32::max)
    }

    /// The values are the core's (tested against the spec there); this is what the desktop draws.
    #[test]
    fn durations_and_springs_are_the_shared_tokens() {
        assert_eq!((MICRO, QUICK, MOVE, HERO, WORD), (120, 220, 420, 700, 280));
        assert_eq!((REDUCED, BUSY_TURN), (150, 1100));
        assert_eq!((SHIMMER, PULSE), (1700, 1600));
        assert_eq!(reduced(MOVE), 150);
        assert_eq!(reduced(MICRO), 120);
        assert_eq!((SPRING.zeta, SPRING.omega), (0.88, 11.5));
        assert_eq!((BOUNCE.zeta, BOUNCE.omega), (0.62, 13.));
    }

    #[test]
    fn curves_start_at_zero_and_land_exactly_on_one() {
        let curves: [fn(f32) -> f32; 3] = [|t| SPRING.at(t), |t| BOUNCE.at(t), smooth];
        for curve in curves {
            assert_eq!(curve(0.), 0.);
            assert_eq!(curve(1.), 1.);
            assert_eq!(curve(-0.5), 0.);
            assert_eq!(curve(1.5), 1.);
        }
    }

    #[test]
    fn spring_barely_overshoots_and_bounce_peaks_near_eight_percent() {
        let spring = peak(SPRING);
        assert!(spring > 1. && spring < 1.005, "spring peak {spring}");
        let bounce = peak(BOUNCE);
        assert!((1.075..=1.09).contains(&bounce), "bounce peak {bounce}");
    }

    #[test]
    fn curves_match_the_reference_samples() {
        for (i, (&spring, &bounce)) in SPRING_SAMPLES.iter().zip(&BOUNCE_SAMPLES).enumerate() {
            let t = i as f32 / 40.;
            assert!(
                (SPRING.at(t) - spring).abs() < 2e-4,
                "spring({t}) = {}",
                SPRING.at(t)
            );
            assert!(
                (BOUNCE.at(t) - bounce).abs() < 2e-4,
                "bounce({t}) = {}",
                BOUNCE.at(t)
            );
        }
    }

    #[test]
    fn smooth_is_the_quartic_ease_out() {
        assert!((smooth(0.5) - 0.9375).abs() < 1e-6);
        assert!(smooth(0.25) < smooth(0.5));
    }

    #[test]
    fn the_sweep_enters_left_crosses_and_rests_past_the_right_edge() {
        // At the start the light is still left of the word.
        assert_eq!(shimmer(0.5, 0.), 0.);
        assert!(
            shimmer(0., 0.) > 0.,
            "the leading edge already touches the first letter"
        );
        // The peak crosses the middle of the word about a third of the way through.
        let middle = (0.5 + 0.3) / 2.56;
        assert!((shimmer(0.5, middle) - 1.).abs() < 1e-5);
        // Light moves left to right.
        assert!(shimmer(0.2, 0.15) > shimmer(0.8, 0.15));
        assert!(shimmer(0.8, 0.4) > shimmer(0.2, 0.4));
        // The last half of the loop is a rest with the word in its resting colour.
        for x in [0., 0.5, 1.] {
            assert_eq!(shimmer(x, 0.75), 0.);
        }
        // It loops.
        assert!((shimmer(0.5, middle + 1.) - shimmer(0.5, middle)).abs() < 1e-4);
    }

    #[test]
    fn desktop_header_status_matches_spec_vectors_and_elapsed_formatting() {
        assert_eq!(
            header_status(true, 0, Duration::from_secs_f64(4.04)),
            Some("Running · 4.0s".into())
        );
        assert_eq!(
            header_status(true, 1, Duration::from_secs_f64(6.1)),
            Some("Running · 1 tool · 6.1s".into())
        );
        assert_eq!(
            header_status(true, 3, Duration::from_secs(65)),
            Some("Running · 3 tools · 1m 05s".into())
        );
        assert_eq!(header_status(false, 2, Duration::from_secs(12)), None);
        let words = |seconds: f64| format_header_elapsed(format_elapsed(seconds));
        assert_eq!(words(0.), "0.0s");
        assert_eq!(words(6.15), "6.1s");
        assert_eq!(words(59.94), "59.9s");
        // Rounded down, so the last tenth of the first minute is not shown as a minute.
        assert_eq!(words(59.96), "59.9s");
        assert_eq!(words(60.), "1m 00s");
        assert_eq!(words(61.), "1m 01s");
        assert_eq!(words(125.7), "2m 05s");
        assert_eq!(words(3_661.25), "61m 01s");
    }

    #[test]
    fn a_streamed_chunk_fades_in_over_word() {
        assert_eq!(word_opacity(Duration::ZERO), 0.);
        assert_eq!(word_opacity(Duration::from_millis(WORD)), 1.);
        assert_eq!(word_opacity(Duration::from_secs(5)), 1.);
        let half = word_opacity(Duration::from_millis(WORD / 2));
        assert!(
            half > 0.9 && half < 1.,
            "smooth front-loads the fade: {half}"
        );
    }

    #[test]
    fn only_the_fresh_tail_fades_and_markdown_marks_do_not_shift_it() {
        let source = "Hello **big** world";
        let shown = "Hello big world";
        // " world" arrived last (at byte 13) and is at 0.5; everything before it is settled.
        let ranges = fading_tail(shown, source, &[(0, 1.), (13, 0.5)]);
        assert_eq!(ranges, vec![(9..15, 0.5)]);
        assert_eq!(&shown[9..15], " world");
        // Two fresh pieces stay apart, oldest first.
        let ranges = fading_tail(shown, source, &[(13, 0.8), (16, 0.1)]);
        assert_eq!(ranges, vec![(9..12, 0.8), (12..15, 0.1)]);
        // A piece that opened the emphasis counts only its words.
        let ranges = fading_tail(shown, source, &[(6, 0.4)]);
        assert_eq!(ranges, vec![(6..15, 0.4)]);
        // Nothing fresh, nothing faded.
        assert!(fading_tail(shown, source, &[]).is_empty());
        assert!(fading_tail(shown, source, &[(0, 1.)]).is_empty());
    }

    #[test]
    fn a_blank_line_or_a_closing_mark_does_not_fade_text_already_shown() {
        // "\n\n" and a trailing space add nothing to see.
        assert!(!shows_something("\n\n"));
        assert!(!shows_something(" "));
        assert!(!shows_something("**"));
        assert!(!shows_something(" `"));
        assert!(shows_something("bold**"));
        let shown = "Hello world";
        assert!(fading_tail(shown, "Hello world\n\n", &[(11, 0.1)]).is_empty());
        assert!(fading_tail(shown, "Hello world ", &[(11, 0.1)]).is_empty());
        // Even when recorded, a closing "**" leaves "bold" alone.
        let shown = "Hello bold";
        let source = "Hello **bold**";
        assert!(fading_tail(shown, source, &[(12, 0.1)]).is_empty());
        assert_eq!(
            fading_tail(shown, source, &[(6, 0.6), (10, 0.3), (12, 0.1)]),
            vec![(6..8, 0.6), (8..10, 0.3)]
        );
        // A blank line before new words: only the new words fade.
        let shown = "Next";
        let source = "Done.\n\nNext";
        assert_eq!(
            fading_tail(shown, source, &[(0, 0.5), (7, 0.2)]),
            vec![(0..4, 0.2)]
        );
    }

    #[test]
    fn fading_tail_respects_character_boundaries() {
        let shown = "café ok";
        let ranges = fading_tail(shown, shown, &[(3, 0.4)]);
        assert_eq!(ranges, vec![(3..8, 0.4)]);
        assert_eq!(&shown[3..8], "é ok");
        // A piece longer than what is shown clamps to the start.
        assert_eq!(
            fading_tail("ab", "abcdefghij", &[(0, 0.2)]),
            vec![(0..2, 0.2)]
        );
        // A start inside a character (never recorded, but harmless) adds nothing.
        assert!(fading_tail("é", "é", &[(1, 0.2)]).is_empty());
    }

    #[test]
    fn details_unfold_only_just_after_a_toggle() {
        assert!(!unfolding(None), "never toggled: drawn as it is");
        assert!(unfolding(Some(Duration::ZERO)));
        assert!(unfolding(Some(Duration::from_millis(MOVE - 1))));
        assert!(!unfolding(Some(Duration::from_millis(MOVE))));
        assert!(
            !unfolding(Some(Duration::from_secs(60))),
            "scrolled back: no replay"
        );
    }

    #[test]
    fn the_check_pops_once_from_the_clock() {
        assert_eq!(
            check_pop(None, false),
            None,
            "finished before the chat was open"
        );
        assert_eq!(check_pop(Some(Duration::ZERO), false), Some((0.3, 0.)));
        let (scale, opacity) = check_pop(Some(Duration::from_millis(QUICK / 2)), false).unwrap();
        assert!(
            scale > 0.3 && scale < 1.1 && opacity > 0.5,
            "{scale} {opacity}"
        );
        assert_eq!(check_pop(Some(Duration::from_millis(QUICK)), false), None);
        assert_eq!(
            check_pop(Some(Duration::from_secs(5)), false),
            None,
            "no replay"
        );
        // Reduce motion: full size, only a fade, done by `REDUCED`.
        assert_eq!(check_pop(Some(Duration::ZERO), true), Some((1., 0.)));
        let (scale, opacity) = check_pop(Some(Duration::from_millis(75)), true).unwrap();
        assert!(
            scale == 1. && (opacity - 0.5).abs() < 1e-5,
            "{scale} {opacity}"
        );
        assert_eq!(check_pop(Some(Duration::from_millis(REDUCED)), true), None);
    }

    #[test]
    fn the_header_ring_is_there_only_while_a_turn_runs() {
        let long_ago = Some(Duration::from_secs(5));
        for reduce in [false, true] {
            // Between turns: no ring at all, not a still one.
            assert_eq!(header_ring(false, None, reduce), None);
            assert_eq!(header_ring(false, long_ago, reduce), None);
            // Opened mid-turn, or long after the start: the ring at rest (Reduce motion keeps it
            // still, but there).
            assert_eq!(header_ring(true, None, reduce), Some(HeaderRing::SHOWN));
            assert_eq!(header_ring(true, long_ago, reduce), Some(HeaderRing::SHOWN));
        }
        assert_eq!(
            header_ring(false, Some(Duration::from_millis(QUICK)), false),
            None
        );
        assert_eq!(
            header_ring(true, Some(Duration::from_millis(QUICK)), false),
            Some(HeaderRing::SHOWN)
        );
    }

    #[test]
    fn the_header_ring_springs_in_and_out_as_the_title_slides() {
        let at = |busy, milliseconds| {
            header_ring(busy, Some(Duration::from_millis(milliseconds)), false).unwrap()
        };
        assert_eq!(
            at(true, 0),
            HeaderRing {
                scale: 0.6,
                opacity: 0.,
                room: 0.
            },
            "a turn starts: from 60%, clear, the title at the edge"
        );
        assert_eq!(at(false, 0), HeaderRing::SHOWN, "a turn ends: from rest");
        let coming = at(true, QUICK / 2);
        assert!(
            coming.scale > 0.6 && coming.opacity > 0.5 && coming.room > 0.5,
            "{coming:?}"
        );
        // Going is coming backwards.
        let going = at(false, QUICK / 2);
        assert!(
            (going.opacity - (1. - coming.opacity)).abs() < 1e-5,
            "{going:?}"
        );
        assert!((going.room - (1. - coming.room)).abs() < 1e-5, "{going:?}");
        assert!(
            (going.scale - (1.6 - coming.scale)).abs() < 1e-5,
            "{going:?}"
        );
        for milliseconds in 0..QUICK {
            for busy in [true, false] {
                let ring = at(busy, milliseconds);
                assert!((0. ..=1.).contains(&ring.opacity), "{ring:?}");
                assert!(
                    (0. ..=1.).contains(&ring.room) && ring.scale >= 0.59,
                    "{ring:?}"
                );
            }
        }
    }

    #[test]
    fn reduce_motion_only_fades_the_header_ring() {
        let at =
            |busy, milliseconds| header_ring(busy, Some(Duration::from_millis(milliseconds)), true);
        assert_eq!(
            at(true, 0),
            Some(HeaderRing {
                scale: 1.,
                opacity: 0.,
                room: 1.
            })
        );
        for busy in [true, false] {
            let ring = at(busy, 75).unwrap();
            assert_eq!((ring.scale, ring.room), (1., 1.), "no travel, no growing");
            assert!((ring.opacity - 0.5).abs() < 1e-5, "{ring:?}");
        }
        assert!(REDUCED <= 150);
        assert_eq!(at(true, REDUCED), Some(HeaderRing::SHOWN));
        assert_eq!(at(false, REDUCED), None);
    }

    #[test]
    fn a_turn_starting_as_the_last_ends_turns_the_ring_around_where_it_is() {
        assert_eq!(header_ring_head_start(None, false), Duration::ZERO);
        assert_eq!(
            header_ring_head_start(Some(Duration::from_millis(QUICK)), false),
            Duration::ZERO
        );
        assert_eq!(
            header_ring_head_start(Some(Duration::from_secs(3)), true),
            Duration::ZERO
        );
        for reduce in [false, true] {
            let length = if reduce { REDUCED } else { QUICK };
            for milliseconds in [0, 2, 5, length / 4, length / 2, length - 30, length - 1] {
                let previous = Some(Duration::from_millis(milliseconds));
                let head_start = Some(header_ring_head_start(previous, reduce));
                for busy in [true, false] {
                    // The last start or end (`!busy`) was `milliseconds` ago; this one is now.
                    let before = header_ring(!busy, previous, reduce).unwrap();
                    let Some(after) = header_ring(busy, head_start, reduce) else {
                        // Already gone: it was still clear.
                        assert!(!busy && before.opacity < 0.01, "{before:?}");
                        continue;
                    };
                    assert!(
                        (before.opacity - after.opacity).abs() < 0.01
                            && (before.room - after.room).abs() < 0.01
                            && (before.scale - after.scale).abs() < 0.01,
                        "{milliseconds} ms, busy {busy}, reduce {reduce}: {before:?} → {after:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn overlay_splits_runs_where_they_cross() {
        let base = [(0..4, "bold".to_owned()), (6..10, "link".to_owned())];
        let overlay = [(3..8, 0.5_f32)];
        let merged = overlay_ranges(&base, &overlay, |under, over| match (under, over) {
            (Some(style), Some(opacity)) => format!("{style}@{opacity}"),
            (Some(style), None) => style.clone(),
            (None, Some(opacity)) => format!("plain@{opacity}"),
            (None, None) => unreachable!(),
        });
        assert_eq!(
            merged,
            vec![
                (0..3, "bold".to_owned()),
                (3..4, "bold@0.5".to_owned()),
                (4..6, "plain@0.5".to_owned()),
                (6..8, "link@0.5".to_owned()),
                (8..10, "link".to_owned()),
            ]
        );
        // Without an overlay the base runs come back as they were.
        let same = overlay_ranges(&base, &[] as &[(Range<usize>, f32)], |under, _| {
            under.unwrap().clone()
        });
        assert_eq!(same, base.to_vec());
    }
}
