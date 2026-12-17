//! The composer while a chat's live history loads (§3o.C), the rule Android, iOS and macOS keep
//! alike. Typing works. Send gives its place to a loading mark that cannot be pressed. The model,
//! the reasoning effort, fast mode and the approval mode can be picked: a pick shows at once, is
//! held on this device, and is applied when the history is in, in a fixed order, before Send comes
//! back. The pick wins over what the history read reports; a pick the gateway refuses goes, and
//! the gateway's value shows again. Held picks wait for a Retry when the read fails, follow the
//! chat that arrives only when it has the same gateway and profile, and go with a closed chat.
//!
//! Pure and exported through UniFFI: the apps hold the picks on their chat, call the gateway with
//! their own wrappers, and ask these functions what to hold, what to apply next and what to show.

use crate::models::SessionInfoUpdate;

/// Picks made while the chat's live history was not in, not yet applied. `None` is no pick.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct HeldPicks {
    #[uniffi(default = None)]
    pub model: Option<String>,
    /// The picked model's provider; only meaningful with `model`.
    #[uniffi(default = None)]
    pub provider: Option<String>,
    #[uniffi(default = None)]
    pub reasoning: Option<String>,
    #[uniffi(default = None)]
    pub fast: Option<bool>,
    /// `approvals.mode` as the gateway names it (`manual`, `smart`, `off`). "Off" is held only
    /// once the user said yes to it, as the picker asks.
    #[uniffi(default = None)]
    pub approval_mode: Option<String>,
}

/// One pick, as the user made it and as it is applied (`set_model`, `set_reasoning`, `set_fast`,
/// `set_approval_mode`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum HeldPick {
    Model { model: String, provider: Option<String> },
    Reasoning { effort: String },
    Fast { enabled: bool },
    ApprovalMode { mode: String },
}

/// `held` with `pick` in it: a newer pick of the same control replaces the older one.
#[uniffi::export]
pub fn held_picks_hold(held: HeldPicks, pick: HeldPick) -> HeldPicks {
    let mut held = held;
    match pick {
        HeldPick::Model { model, provider } => {
            held.model = Some(model);
            held.provider = provider;
        }
        HeldPick::Reasoning { effort } => held.reasoning = Some(effort),
        HeldPick::Fast { enabled } => held.fast = Some(enabled),
        HeldPick::ApprovalMode { mode } => held.approval_mode = Some(mode),
    }
    held
}

/// Nothing is held.
#[uniffi::export]
pub fn held_picks_is_empty(held: HeldPicks) -> bool {
    held == HeldPicks::default()
}

/// The pick to apply next, in the fixed order: the model first (a model change may reset the
/// effort the gateway keeps), then the effort, fast mode, and the approval mode. The pick stays
/// held, and on screen, until `held_picks_settle` is given its answer.
#[uniffi::export]
pub fn held_picks_next(held: HeldPicks) -> Option<HeldPick> {
    if let Some(model) = held.model {
        return Some(HeldPick::Model { model, provider: held.provider });
    }
    if let Some(effort) = held.reasoning {
        return Some(HeldPick::Reasoning { effort });
    }
    if let Some(enabled) = held.fast {
        return Some(HeldPick::Fast { enabled });
    }
    held.approval_mode.map(|mode| HeldPick::ApprovalMode { mode })
}

/// `held` once `done` was applied, whatever the gateway answered: the app shows the gateway's
/// value on a refusal and its normal error or confirmation. A newer pick of the same control,
/// made while `done` was on its way, stays to be applied after it.
#[uniffi::export]
pub fn held_picks_settle(held: HeldPicks, done: HeldPick) -> HeldPicks {
    let mut held = held;
    match done {
        HeldPick::Model { model, provider } => {
            if held.model.as_ref() == Some(&model) && held.provider == provider {
                held.model = None;
                held.provider = None;
            }
        }
        HeldPick::Reasoning { effort } => {
            if held.reasoning.as_ref() == Some(&effort) {
                held.reasoning = None;
            }
        }
        HeldPick::Fast { enabled } => {
            if held.fast == Some(enabled) {
                held.fast = None;
            }
        }
        HeldPick::ApprovalMode { mode } => {
            if held.approval_mode.as_ref() == Some(&mode) {
                held.approval_mode = None;
            }
        }
    }
    held
}

/// What the controls show: `reported` (the gateway's, from the history read or the chat's live
/// info) with each held pick over it. The pick wins until it is applied or refused.
#[uniffi::export]
pub fn held_picks_shown(held: HeldPicks, reported: SessionInfoUpdate) -> SessionInfoUpdate {
    let mut shown = reported;
    if let Some(model) = held.model {
        shown.model = Some(model);
        // As a picked model is applied: a pick that names no provider keeps the chat's.
        shown.provider = held.provider.or(shown.provider);
    }
    if let Some(effort) = held.reasoning {
        shown.reasoning_effort = Some(effort);
    }
    if let Some(fast) = held.fast {
        shown.fast = Some(fast);
    }
    if let Some(mode) = held.approval_mode {
        shown.approval_mode = Some(mode);
    }
    shown
}

/// The picks a chat that arrives in place of the one they were made on holds afterwards: a bot's
/// newer chat, the chat a bot's placeholder stood in for, or the answer to a superseded open.
/// Only a chat of the same gateway and profile takes `held`, over what it already holds (`into`);
/// any other keeps only its own.
#[uniffi::export]
pub fn held_picks_carry(
    held: HeldPicks,
    into: HeldPicks,
    from_gateway: String,
    from_profile: String,
    to_gateway: String,
    to_profile: String,
) -> HeldPicks {
    if from_gateway != to_gateway || from_profile != to_profile {
        return into;
    }
    let (mut into, mut rest) = (into, held);
    while let Some(next) = held_picks_next(rest.clone()) {
        rest = held_picks_settle(rest, next.clone());
        into = held_picks_hold(into, next);
    }
    into
}

/// Whether a pick is held rather than sent now: the live history is not in yet (loading, or a
/// failed read waiting for Retry), or earlier picks are still being applied. `history_in` is the
/// apps' "live" history view.
#[uniffi::export]
pub fn composer_holds_picks(history_in: bool, held: HeldPicks) -> bool {
    !history_in || !held_picks_is_empty(held)
}

/// Whether the send slot shows the loading mark instead of Send: the gateway is connected (and not
/// paused) and the live history is on its way, or it is in and the held picks are being applied.
/// A failed read, a gateway that is not connected and a local draft keep their Send as before.
/// Send itself goes only when `composer_holds_picks` is false.
#[uniffi::export]
pub fn composer_send_loading(
    connected: bool,
    history_loading: bool,
    history_in: bool,
    held: HeldPicks,
) -> bool {
    connected && (history_loading || (history_in && !held_picks_is_empty(held)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(name: &str, provider: Option<&str>) -> HeldPick {
        HeldPick::Model { model: name.into(), provider: provider.map(str::to_owned) }
    }

    fn picks(all: &[HeldPick]) -> HeldPicks {
        all.iter().cloned().fold(HeldPicks::default(), held_picks_hold)
    }

    #[test]
    fn a_newer_pick_of_a_control_replaces_the_older_one_and_leaves_the_others() {
        let held = picks(&[
            model("gpt-5", Some("openai")),
            HeldPick::Reasoning { effort: "high".into() },
            model("claude-opus", Some("anthropic")),
        ]);
        assert_eq!(held.model.as_deref(), Some("claude-opus"));
        assert_eq!(held.provider.as_deref(), Some("anthropic"));
        assert_eq!(held.reasoning.as_deref(), Some("high"));
        assert_eq!(held.fast, None);
        assert_eq!(held.approval_mode, None);
        assert!(!held_picks_is_empty(held));
        assert!(held_picks_is_empty(HeldPicks::default()));
    }

    #[test]
    fn picks_apply_in_a_fixed_order_model_effort_fast_approvals() {
        let mut held = picks(&[
            HeldPick::ApprovalMode { mode: "smart".into() },
            HeldPick::Fast { enabled: true },
            HeldPick::Reasoning { effort: "low".into() },
            model("gpt-5", Some("openai")),
        ]);
        let mut order = Vec::new();
        while let Some(next) = held_picks_next(held.clone()) {
            order.push(next.clone());
            held = held_picks_settle(held, next);
        }
        assert_eq!(
            order,
            vec![
                model("gpt-5", Some("openai")),
                HeldPick::Reasoning { effort: "low".into() },
                HeldPick::Fast { enabled: true },
                HeldPick::ApprovalMode { mode: "smart".into() },
            ]
        );
        assert!(held_picks_is_empty(held));
        assert_eq!(held_picks_next(HeldPicks::default()), None);
    }

    #[test]
    fn a_pick_made_while_its_control_is_applied_stays_to_be_applied_next() {
        let held = picks(&[model("gpt-5", Some("openai"))]);
        let on_its_way = held_picks_next(held.clone()).unwrap();
        let held = held_picks_hold(held, model("o3-pro", Some("openai")));
        let held = held_picks_settle(held, on_its_way);
        assert_eq!(held_picks_next(held), Some(model("o3-pro", Some("openai"))));
    }

    #[test]
    fn the_pick_wins_over_what_the_history_read_reports() {
        let reported = SessionInfoUpdate {
            model: Some("gpt-5".into()),
            provider: Some("openai".into()),
            reasoning_effort: Some("medium".into()),
            fast: Some(false),
            approval_mode: Some("manual".into()),
            title: Some("Plan".into()),
            ..Default::default()
        };
        assert_eq!(held_picks_shown(HeldPicks::default(), reported.clone()), reported);
        let held = picks(&[
            model("claude-opus", Some("anthropic")),
            HeldPick::Reasoning { effort: "high".into() },
            HeldPick::Fast { enabled: true },
            HeldPick::ApprovalMode { mode: "off".into() },
        ]);
        let shown = held_picks_shown(held, reported.clone());
        assert_eq!(shown.model.as_deref(), Some("claude-opus"));
        assert_eq!(shown.provider.as_deref(), Some("anthropic"));
        assert_eq!(shown.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(shown.fast, Some(true));
        assert_eq!(shown.approval_mode.as_deref(), Some("off"));
        assert_eq!(shown.title.as_deref(), Some("Plan"), "what was not picked is the gateway's");
        // A pick that names no provider keeps the chat's, as an applied one does.
        let shown = held_picks_shown(picks(&[model("gpt-5-mini", None)]), reported);
        assert_eq!(shown.provider.as_deref(), Some("openai"));
        // Nothing reported yet (the skeleton, a bot's placeholder): the pick still shows.
        let shown = held_picks_shown(picks(&[model("gpt-5", None)]), SessionInfoUpdate::default());
        assert_eq!(shown.model.as_deref(), Some("gpt-5"));
    }

    #[test]
    fn picks_follow_only_a_chat_of_the_same_gateway_and_profile() {
        let held = picks(&[model("gpt-5", Some("openai"))]);
        let carry = |into: HeldPicks, gateway: &str, profile: &str| {
            held_picks_carry(held.clone(), into, "g1".into(), "scout".into(), gateway.into(), profile.into())
        };
        assert_eq!(carry(HeldPicks::default(), "g1", "scout"), held);
        assert_eq!(carry(HeldPicks::default(), "g1", "atlas"), HeldPicks::default());
        assert_eq!(carry(HeldPicks::default(), "g2", "scout"), HeldPicks::default());
        // The arriving chat's own picks stay; the carried ones are newer and win.
        let own = picks(&[model("o3-pro", Some("openai")), HeldPick::Fast { enabled: true }]);
        let both = carry(own.clone(), "g1", "scout");
        assert_eq!(both.model.as_deref(), Some("gpt-5"));
        assert_eq!(both.fast, Some(true));
        assert_eq!(carry(own.clone(), "g1", "atlas"), own);
    }

    #[test]
    fn picks_are_held_until_the_history_is_in_and_the_held_ones_are_applied() {
        let held = picks(&[HeldPick::Reasoning { effort: "high".into() }]);
        // Loading, or a failed read waiting for Retry.
        assert!(composer_holds_picks(false, HeldPicks::default()));
        assert!(composer_holds_picks(false, held.clone()));
        // In, with picks still being applied: a new pick joins them.
        assert!(composer_holds_picks(true, held));
        assert!(!composer_holds_picks(true, HeldPicks::default()));
    }

    #[test]
    fn the_send_slot_loads_while_the_history_comes_and_the_picks_are_applied() {
        let held = picks(&[HeldPick::Fast { enabled: true }]);
        let none = HeldPicks::default;
        assert!(composer_send_loading(true, true, false, none()));
        assert!(composer_send_loading(true, false, true, held.clone()), "applying the picks");
        assert!(!composer_send_loading(true, false, true, none()), "Send is back");
        // Unchanged states: not connected or paused, and a failed read.
        assert!(!composer_send_loading(false, true, false, none()));
        assert!(!composer_send_loading(false, false, true, held.clone()));
        assert!(!composer_send_loading(true, false, false, held));
        assert!(!composer_send_loading(true, false, false, none()));
    }
}
