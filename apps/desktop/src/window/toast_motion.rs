//! Pure state machine and motion maths for the top prompt notice toast (std-only so it runs on
//! any host). Keeps the last toast chrome snapshot while sliding upward out of view, measures the
//! entering card invisibly for one frame before starting travel (avoiding flash), gates opening
//! until the incoming notice is visible, and maps keyboard events without double-firing Enter/Space
//! on focused buttons or repeating on held keys.

use std::time::{Duration, Instant};

/// Static chrome snapshot kept across swaps and leaving animations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToastSnapshot {
    pub glyph: &'static str,
    pub title: String,
    pub count_words: Option<String>,
    pub pill_words: String,
    pub lips: u8,
    pub minimised: bool,
}

/// One rendered frame of the prompt toast.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToastFrame {
    pub snapshot: ToastSnapshot,
    /// False while retracting after the last prompt settled or while measuring height on frame 0.
    pub interactive: bool,
    /// True only once the incoming notice is visible and safe to open (after entry/swap
    /// completes under normal motion, or immediately under Reduce motion).
    pub can_answer: bool,
    /// True on the first frame of a fresh entry under normal motion: layout measures the card's
    /// real height while it renders invisible (`opacity = 0`), then travel starts on the next frame.
    pub measuring: bool,
    /// Enter/leave progress in `0..=1` (clamped).
    pub progress: f32,
    /// Eased enter/leave progress (may overshoot slightly with a spring on enter).
    pub travel_progress: f32,
    /// True while measuring, entering/leaving, or settling a swap (requests another animation frame).
    pub animating: bool,
    /// Set once per newly arriving prompt identity so assistive technology announces it once.
    pub announce: Option<String>,
}

/// A keyboard shortcut handled by the prompt toast container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKeyCommand {
    /// Return when the toast container itself is focused: opens the noticed chat.
    Primary,
    /// Escape inside the toast: collapses the toast to its top pill.
    Minimise,
}

/// Number of stacked lips peeking beneath the toast card (0 for 1 prompt, 1 for 2, 2 for 3+).
pub(crate) fn lip_count(count: u32) -> u8 {
    count.saturating_sub(1).min(2) as u8
}

/// The notice board's id for a chat: its gateway and session.
pub(crate) fn chat_id(key: &(String, String)) -> String {
    format!("{}\u{1f}{}", key.0, key.1)
}

/// The chats on screen, which get no notice: the shown chat and, on macOS, the split pane's
/// (a chat visible in any pane counts as visible).
pub(crate) fn visible_chat_ids(
    shown: Option<&(String, String)>,
    split: Option<&(String, String)>,
) -> Vec<String> {
    shown.into_iter().chain(split).map(chat_id).collect()
}

/// Vertical offset from the top anchor during enter/leave: slides from `-(height + enter_extra)`
/// to `0`, stays at `0` while measuring or when Reduce Motion is active.
pub(crate) fn travel_y(
    height: f32,
    enter_extra: f32,
    travel_progress: f32,
    reduce_motion: bool,
    measuring: bool,
) -> f32 {
    if reduce_motion || measuring {
        0.
    } else {
        -(height.max(1.) + enter_extra) * (1. - travel_progress)
    }
}

/// Overall toast opacity: invisible on the one-frame pre-measure pass, fades with `progress` under
/// Reduce Motion, and stays opaque while sliding.
pub(crate) fn surface_opacity(progress: f32, reduce_motion: bool, measuring: bool) -> f32 {
    if measuring {
        0.
    } else if reduce_motion {
        progress.clamp(0., 1.)
    } else {
        1.
    }
}

/// Maps a key event inside the toast.
///
/// - Rejects key repeats (`is_held == true`) so holding Return never opens consecutive notices.
/// - Never matches `space`, and only matches `enter` when `container_focused` is true (a focused
///   button inside the toast already activates its own `on_click` on Enter/Space).
pub(crate) fn interpret_key(
    key: &str,
    any_modifier: bool,
    is_held: bool,
    container_focused: bool,
) -> Option<ToastKeyCommand> {
    if any_modifier || is_held {
        return None;
    }
    if key == "escape" {
        return Some(ToastKeyCommand::Minimise);
    }
    if key == "enter" && container_focused {
        return Some(ToastKeyCommand::Primary);
    }
    None
}

/// Prompt notice toast state: minimised flag, known arrival identities, enter/leave transition,
/// pre-measure pass, in-place swap gate, and one-shot arrival announcements.
#[derive(Default)]
pub(crate) struct ToastMotion {
    shown: bool,
    measuring: bool,
    transition: Option<(Instant, f32)>,
    active_id: Option<String>,
    swap: Option<Instant>,
    last: Option<ToastSnapshot>,
    announced_id: Option<String>,
    minimised: bool,
    previous_count: u32,
    known_identities: Vec<String>,
    last_can_answer: bool,
}

impl ToastMotion {
    pub fn is_minimised(&self) -> bool {
        self.minimised
    }

    pub fn minimise(&mut self) {
        self.minimised = true;
    }

    pub fn expand(&mut self) {
        self.minimised = false;
    }

    /// True when `identity` is the currently rendered prompt and has finished its entry/swap
    /// visibility gate (used by key handlers between frames).
    pub fn can_answer_identity(&self, identity: &str) -> bool {
        self.last_can_answer && self.active_id.as_deref() == Some(identity)
    }

    /// Updates `minimised` via the shared core count rule `minimised_after`.
    ///
    /// Also tracks open prompt identities (including row + execution generation): if a newly
    /// arrived identity replaced an earlier one at an unchanged count (e.g. a new approval
    /// execution generation with the same `prompt_id`), treats the transition as an arrival
    /// (`previous = count - 1 -> count`) so `minimised_after` expands the toast consistently.
    pub fn sync_prompts(
        &mut self,
        identities: &[String],
        minimised_after: impl FnOnce(u32, u32, bool) -> bool,
    ) {
        let count = identities.len() as u32;
        let has_new_arrival = identities
            .iter()
            .any(|id| !self.known_identities.contains(id));
        let effective_prev = if has_new_arrival && count > 0 && count <= self.previous_count {
            count.saturating_sub(1)
        } else {
            self.previous_count
        };
        self.minimised = minimised_after(effective_prev, count, self.minimised);
        self.previous_count = count;
        self.known_identities.clear();
        self.known_identities.extend(identities.iter().cloned());
    }

    /// Advances the toast's pre-measure, enter/leave, and swap-gate transitions.
    #[allow(clippy::too_many_arguments)]
    pub fn frame(
        &mut self,
        now: Instant,
        active: Option<(&str, ToastSnapshot)>,
        measured_height: f32,
        reduce_motion: bool,
        enter_duration: Duration,
        swap_duration: Duration,
        enter_ease: impl Fn(f32) -> f32,
    ) -> Option<ToastFrame> {
        let want_shown = active.is_some();

        // Advance active enter/leave transition (if not in the 1-frame invisible pre-measure pass).
        let target = if self.shown { 1. } else { 0. };
        let mut travel_progress = if self.measuring { 0. } else { target };
        if !self.measuring
            && let Some((start, from)) = self.transition
        {
            let elapsed = now.saturating_duration_since(start);
            if elapsed >= enter_duration || enter_duration.is_zero() {
                self.transition = None;
                travel_progress = target;
            } else {
                let t = elapsed.as_secs_f32() / enter_duration.as_secs_f32();
                travel_progress = from + (target - from) * enter_ease(t);
            }
        }
        let mut progress = travel_progress.clamp(0., 1.);

        // Handle shown <-> hidden transitions.
        if want_shown != self.shown {
            self.shown = want_shown;
            if want_shown {
                if !reduce_motion && progress == 0. {
                    // Fresh entry under normal motion: render 1 frame invisibly so layout measures
                    // the exact height before sliding from `-(height + enter_extra)`.
                    self.measuring = true;
                    self.transition = None;
                } else {
                    self.measuring = false;
                    self.transition = (progress != 1.).then_some((now, progress));
                }
            } else {
                self.swap = None;
                self.active_id = None;
                self.announced_id = None;
                if self.measuring {
                    // Never became visible; unmount immediately without a bogus retract.
                    self.measuring = false;
                    self.transition = None;
                } else {
                    self.transition = (progress != 0.).then_some((now, progress));
                }
            }
        } else if self.measuring && want_shown {
            self.measuring = false;
            if measured_height > 0. {
                self.transition = Some((now, 0.));
            } else {
                // A failed layout must never leave the toast waiting invisibly.
                travel_progress = 1.;
                progress = 1.;
            }
        }

        let mut announce = None;
        if let Some((id, snapshot)) = active {
            let swapped = self
                .active_id
                .as_deref()
                .is_some_and(|prev| prev != id)
                && self.shown
                && !self.measuring
                && !snapshot.minimised;
            if reduce_motion {
                self.swap = None;
            } else if swapped {
                self.swap = Some(now);
            }
            if self.announced_id.as_deref() != Some(id) {
                self.announced_id = Some(id.to_owned());
                announce = Some(snapshot.title.clone());
            }
            self.active_id = Some(id.to_owned());
            self.last = Some(snapshot);
        }

        let mut swap_animating = false;
        if let Some(swap_start) = self.swap {
            let elapsed = now.saturating_duration_since(swap_start);
            if elapsed >= swap_duration || swap_duration.is_zero() {
                self.swap = None;
            } else {
                swap_animating = true;
            }
        }

        if !want_shown && self.transition.is_none() {
            self.last = None;
            self.last_can_answer = false;
            return None;
        }
        let snapshot = self.last.clone()?;
        let interactive = want_shown && !self.measuring;
        let can_answer = interactive
            && self.swap.is_none()
            && (reduce_motion || self.transition.is_none());
        self.last_can_answer = can_answer;
        let animating = self.measuring || self.transition.is_some() || swap_animating;
        Some(ToastFrame {
            snapshot,
            interactive,
            can_answer,
            measuring: self.measuring,
            progress,
            travel_progress,
            animating,
            announce,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(title: &str, count: u32, minimised: bool) -> ToastSnapshot {
        ToastSnapshot {
            glyph: "shield",
            title: title.into(),
            count_words: (count > 1).then(|| format!("1 of {count}")),
            pill_words: if count > 1 {
                format!("{count} waiting for you")
            } else {
                title.into()
            },
            lips: lip_count(count),
            minimised,
        }
    }

    #[test]
    fn measures_invisibly_before_sliding_in_and_keeps_snapshot_while_leaving() {
        let mut motion = ToastMotion::default();
        let start = Instant::now();
        let enter = Duration::from_millis(420);
        let swap = Duration::from_millis(220);

        assert!(motion.frame(start, None, 0., false, enter, swap, |t| t).is_none());

        // Frame 0: invisible pre-measure pass so cards never flash with a guessed height.
        let f0 = motion
            .frame(
                start,
                Some(("p1", snap("Approval needed", 1, false))),
                0.,
                false,
                enter,
                swap,
                |t| t,
            )
            .expect("measuring");
        assert!(f0.measuring && !f0.interactive && !f0.can_answer && f0.animating);
        assert_eq!(surface_opacity(f0.progress, false, f0.measuring), 0.);
        assert_eq!(travel_y(0., 24., f0.travel_progress, false, f0.measuring), 0.);
        assert_eq!(f0.announce.as_deref(), Some("Approval needed"));

        // Frame 1: measured height = 180 px -> travel starts cleanly at -(180 + 24) = -204 px.
        let t1 = start + Duration::from_millis(16);
        let f1 = motion
            .frame(
                t1,
                Some(("p1", snap("Approval needed", 1, false))),
                180.,
                false,
                enter,
                swap,
                |t| t,
            )
            .unwrap();
        assert!(!f1.measuring && f1.interactive && !f1.can_answer && f1.animating);
        assert_eq!(f1.progress, 0.);
        assert_eq!(travel_y(180., 24., f1.travel_progress, false, f1.measuring), -204.);
        assert_eq!(surface_opacity(f1.progress, false, f1.measuring), 1.);
        assert_eq!(f1.announce, None);

        // Mid-entry: still not openable until entry settles.
        let f_mid = motion
            .frame(
                t1 + Duration::from_millis(210),
                Some(("p1", snap("Approval needed", 1, false))),
                180.,
                false,
                enter,
                swap,
                |t| t,
            )
            .unwrap();
        assert!((f_mid.progress - 0.5).abs() < 1e-4);
        assert!(!f_mid.can_answer);

        // Entry settled at +420 ms: now openable.
        let f_done = motion
            .frame(
                t1 + Duration::from_millis(420),
                Some(("p1", snap("Approval needed", 1, false))),
                180.,
                false,
                enter,
                swap,
                |t| t,
            )
            .unwrap();
        assert!(!f_done.animating && f_done.can_answer);
        assert_eq!(f_done.progress, 1.);

        // Leave: retains the snapshot non-interactively while retracting upward.
        let t_leave = t1 + Duration::from_millis(450);
        let f_leave = motion
            .frame(t_leave, None, 180., false, enter, swap, |t| t)
            .unwrap();
        assert!(!f_leave.interactive && !f_leave.can_answer && f_leave.animating);
        assert_eq!(f_leave.snapshot.title, "Approval needed");

        let f_leave_mid = motion
            .frame(t_leave + Duration::from_millis(210), None, 180., false, enter, swap, |t| t)
            .unwrap();
        assert!((f_leave_mid.progress - 0.5).abs() < 1e-4);
        assert_eq!(f_leave_mid.snapshot.title, "Approval needed");

        assert!(
            motion
                .frame(t_leave + Duration::from_millis(420), None, 180., false, enter, swap, |t| t)
                .is_none()
        );
    }

    #[test]
    fn consecutive_notices_gate_opening_until_swap_completes() {
        let mut motion = ToastMotion::default();
        let start = Instant::now();
        let enter = Duration::from_millis(420);
        let swap = Duration::from_millis(220);

        // Measure + enter + settle prompt 1 of 2.
        motion.frame(start, Some(("ap:0:id1:Some(1)", snap("Approval needed · A", 2, false))), 0., false, enter, swap, |t| t);
        let t1 = start + Duration::from_millis(16);
        motion.frame(t1, Some(("ap:0:id1:Some(1)", snap("Approval needed · A", 2, false))), 160., false, enter, swap, |t| t);
        let settled = motion
            .frame(t1 + Duration::from_millis(420), Some(("ap:0:id1:Some(1)", snap("Approval needed · A", 2, false))), 160., false, enter, swap, |t| t)
            .unwrap();
        assert!(settled.can_answer);
        assert!(motion.can_answer_identity("ap:0:id1:Some(1)"));
        // A second prompt not yet rendered cannot be opened between frames.
        assert!(!motion.can_answer_identity("ap:1:id2:Some(1)"));

        // Prompt 1 settled -> prompt 2 swaps in place without re-entering.
        let t_swap = t1 + Duration::from_millis(500);
        let swapped = motion
            .frame(t_swap, Some(("ap:1:id2:Some(1)", snap("Approval needed · B", 1, false))), 160., false, enter, swap, |t| t)
            .unwrap();
        assert_eq!(swapped.progress, 1.);
        assert!(!swapped.can_answer, "incoming notice must not be openable during swap gate");
        assert!(!motion.can_answer_identity("ap:1:id2:Some(1)"));

        // Mid-swap at +110 ms: still gated.
        let mid = motion
            .frame(t_swap + Duration::from_millis(110), Some(("ap:1:id2:Some(1)", snap("Approval needed · B", 1, false))), 160., false, enter, swap, |t| t)
            .unwrap();
        assert!(!mid.can_answer && mid.animating);

        // Swap done at +220 ms: incoming visible and openable.
        let done = motion
            .frame(t_swap + Duration::from_millis(220), Some(("ap:1:id2:Some(1)", snap("Approval needed · B", 1, false))), 160., false, enter, swap, |t| t)
            .unwrap();
        assert!(done.can_answer && !done.animating);
        assert!(motion.can_answer_identity("ap:1:id2:Some(1)"));
    }

    #[test]
    fn reduce_motion_is_openable_at_once_without_premeasure_or_travel() {
        let mut motion = ToastMotion::default();
        let start = Instant::now();
        let enter = Duration::from_millis(150);
        let swap = Duration::from_millis(150);

        let f0 = motion
            .frame(start, Some(("p1", snap("Approval needed · A", 2, false))), 0., true, enter, swap, |t| t)
            .unwrap();
        assert!(!f0.measuring && f0.interactive && f0.can_answer);
        assert_eq!(travel_y(160., 24., f0.travel_progress, true, f0.measuring), 0.);

        let f_swap = motion
            .frame(start + Duration::from_millis(50), Some(("p2", snap("Approval needed · B", 1, false))), 160., true, enter, swap, |t| t)
            .unwrap();
        assert!(f_swap.can_answer, "reduce motion permits opening immediately");
    }

    #[test]
    fn reduced_swap_only_allows_the_visible_prompt() {
        let start = Instant::now();
        for initially_reduced in [true, false] {
            let mut motion = ToastMotion::default();
            let mut frame = |ms, id, reduced| {
                motion.frame(
                    start + Duration::from_millis(ms),
                    Some((id, snap(id, 1, false))),
                    160., reduced, Duration::from_millis(150), Duration::from_millis(220),
                    |t| t,
                ).unwrap()
            };
            frame(0, "old", initially_reduced);
            frame(16, "old", initially_reduced);
            frame(200, "old", initially_reduced);
            if !initially_reduced {
                let fading = frame(210, "new", false);
                assert!(!fading.can_answer);
            }
            let visible = frame(250, "new", true);
            assert_eq!(visible.snapshot.title, "new");
            assert!(visible.can_answer && motion.can_answer_identity("new"));
            assert!(!motion.can_answer_identity("old"));
        }
    }

    #[test]
    fn zero_measurement_shows_toast_without_travel() {
        let mut motion = ToastMotion::default();
        let start = Instant::now();
        let mut frame = |ms| {
            motion.frame(
                start + Duration::from_millis(ms),
                Some(("p", snap("Approval needed", 1, false))),
                0., false, Duration::from_millis(420), Duration::from_millis(220),
                |t| t,
            ).unwrap()
        };
        assert!(frame(0).measuring);
        let visible = frame(16);
        assert!(visible.can_answer && !visible.measuring && !visible.animating);
        assert_eq!(visible.progress, 1.);
        assert_eq!(visible.travel_progress, 1.);
    }

    #[test]
    fn same_id_new_generation_triggers_arrival_expansion_swap_and_announcement() {
        let mut motion = ToastMotion::default();
        let mut received: Vec<(u32, u32, bool)> = Vec::new();
        let gen1 = vec!["approval:0:ap-1:Some(1)".to_owned()];
        motion.sync_prompts(&gen1, |prev, count, min| {
            received.push((prev, count, min));
            false
        });
        motion.minimise();
        assert!(motion.is_minimised());
        motion.expand();
        assert!(!motion.is_minimised());
        motion.minimise();

        // Unchanged identity passes steady (1, 1, true) to the core rule.
        motion.sync_prompts(&gen1, |prev, count, min| {
            received.push((prev, count, min));
            min
        });
        assert_eq!(received.last(), Some(&(1, 1, true)));
        assert!(motion.is_minimised());

        // Same prompt_id replaced by a new row & execution_generation at unchanged count = 1:
        // desktop reports it to the core rule as an arrival (0 -> 1), not a steady state (1 -> 1).
        let gen2 = vec!["approval:1:ap-1:Some(2)".to_owned()];
        motion.sync_prompts(&gen2, |prev, count, min| {
            received.push((prev, count, min));
            false
        });
        assert_eq!(received.last(), Some(&(0, 1, true)));
        assert!(!motion.is_minimised());

        // And frame() sees a distinct identity, so it announces the new generation.
        let t = Instant::now();
        let enter = Duration::from_millis(150);
        let swap = Duration::from_millis(150);
        motion.frame(t, Some((&gen1[0], snap("Approval needed · v1", 1, false))), 160., true, enter, swap, |x| x);
        let replaced = motion
            .frame(t + Duration::from_millis(200), Some((&gen2[0], snap("Approval needed · v2", 1, false))), 160., true, enter, swap, |x| x)
            .unwrap();
        assert_eq!(replaced.announce.as_deref(), Some("Approval needed · v2"));
        assert_eq!(replaced.snapshot.title, "Approval needed · v2");
    }

    #[test]
    fn keyboard_handling_rejects_held_keys_and_avoids_button_double_fire() {
        // Fresh keypresses on focused container.
        assert_eq!(interpret_key("enter", false, false, true), Some(ToastKeyCommand::Primary));
        assert_eq!(interpret_key("escape", false, false, true), Some(ToastKeyCommand::Minimise));
        assert_eq!(interpret_key("1", false, false, true), None);
        assert_eq!(interpret_key("space", false, false, true), None);

        // Held/repeated keys are ignored so holding Return cannot open consecutive notices.
        assert_eq!(interpret_key("enter", false, true, true), None);
        assert_eq!(interpret_key("escape", false, true, true), None);

        // Child button focused: Enter and Space do not fire Primary.
        assert_eq!(interpret_key("enter", false, false, false), None);
        assert_eq!(interpret_key("space", false, false, false), None);
        assert_eq!(interpret_key("escape", false, false, false), Some(ToastKeyCommand::Minimise));

        // Any modifier suppresses bare shortcuts.
        assert_eq!(interpret_key("enter", true, false, true), None);
        assert_eq!(interpret_key("escape", true, false, true), None);
    }

    /// A chat in the other split pane is on screen, so it gets no notice;
    /// vectors 1 and 5: the shown chat's prompt is its card's, not the notice's.
    #[test]
    fn chats_in_either_pane_are_visible_and_get_no_notice() {
        use hermes_core::{OpenChatPrompt, PromptNoticeBoard, design::PendingPromptKind};
        let key = |s: &str| ("gw".to_owned(), s.to_owned());
        let prompt = |chat: &str, kind| OpenChatPrompt {
            chat_id: chat_id(&key(chat)),
            chat_title: chat.into(),
            prompt_id: format!("{chat}-p"),
            kind,
            execution_generation: None,
        };
        let prompts = vec![
            prompt("left", PendingPromptKind::Approval),
            prompt("right", PendingPromptKind::Sudo),
            prompt("away", PendingPromptKind::Clarify),
        ];
        assert_eq!(visible_chat_ids(None, None), Vec::<String>::new());
        let board = PromptNoticeBoard::default();
        let both = board.update(prompts.clone(), visible_chat_ids(Some(&key("left")), Some(&key("right"))));
        assert_eq!(both.iter().map(|n| n.chat_title.as_str()).collect::<Vec<_>>(), ["away"]);
        let one = board.update(prompts.clone(), visible_chat_ids(Some(&key("left")), None));
        assert_eq!(one.len(), 2);
        assert!(one.iter().all(|n| n.chat_title != "left"));
        // Switching to the noticed chat removes its notice.
        let switched = board.update(prompts, visible_chat_ids(Some(&key("away")), None));
        assert!(switched.iter().all(|n| n.chat_title != "away"));
    }

    #[test]
    fn lip_count_stays_bounded() {
        assert_eq!((lip_count(0), lip_count(1), lip_count(2), lip_count(3), lip_count(7)), (0, 0, 1, 2, 2));
    }
}
