//! Desktop portable regression tests for paused-gateway notification suppression and Resume races.

use std::collections::HashSet;

use hermes_desktop_portable::{
    alert_counts::{prompt_notification_chat, should_present_notification},
    connect_state::{ConnectCoordinator, ConnectFinishAction},
};

#[test]
fn queued_notification_for_paused_gateway_is_suppressed_at_presentation() {
    let id_a = hermes_core::notifications::prompt_notification_identifier(
        "gw-a".into(),
        "sess-1".into(),
        "req-1".into(),
    );
    let id_b = hermes_core::notifications::prompt_notification_identifier(
        "gw-b".into(),
        "sess-2".into(),
        "req-2".into(),
    );
    assert_eq!(
        prompt_notification_chat(&id_a),
        Some(("gw-a".into(), "sess-1".into()))
    );
    assert_eq!(prompt_notification_chat("other-notice"), None);

    let mut paused = HashSet::new();
    paused.insert("gw-a".to_owned());
    assert!(
        !should_present_notification(&id_a, &paused),
        "late OS presentation for a paused gateway must be suppressed"
    );
    assert!(should_present_notification(&id_b, &paused));
    assert!(should_present_notification("other-notice", &paused));

    paused.remove("gw-a");
    assert!(should_present_notification(&id_a, &paused));

    let kanban_a = hermes_core::notifications::kanban_notification_identifier(
        "gw-a".into(),
        "default".into(),
        "t_1".into(),
    );
    paused.insert("gw-a".to_owned());
    assert!(
        !should_present_notification(&kanban_a, &paused),
        "late OS presentation for a paused gateway's Kanban alert must be suppressed"
    );
    paused.remove("gw-a");
    assert!(should_present_notification(&kanban_a, &paused));
}

#[test]
fn on_screen_resume_finishes_as_active_even_before_show_gateway() {
    let mut coord = ConnectCoordinator::default();
    let gen_0 = coord.begin_fresh_connect("gw-a");
    let _ = coord.on_pause_gateway("gw-a");
    assert_eq!(
        coord.finish_connect("gw-a", gen_0),
        ConnectFinishAction::IgnoreStale
    );

    // Production foreground Resume calls `connect_foreground(id, false, ...)`:
    // `prepare_connect("gw-a", false)` -> `!reuse` -> `begin_fresh_connect("gw-a")`.
    // Owns `active_connect` immediately so fast completion/failure takes `ApplyActive`
    // even before any `ShowGateway` arrives.
    let (cancel, retry, reuse) = coord.prepare_connect("gw-a", false);
    assert_eq!(cancel.cancel_gateway, None);
    assert!(!retry.abort_retry);
    assert!(!reuse);
    let gen_resume = coord.begin_fresh_connect("gw-a");
    assert_eq!(coord.active_connect().map(|a| a.id.as_str()), Some("gw-a"));

    // Duplicate non-forced foreground Resume / Connect reuses the in-flight attempt cleanly.
    let (dup_cancel, dup_retry, dup_reuse) = coord.prepare_connect("gw-a", false);
    assert_eq!(dup_cancel.cancel_gateway, None);
    assert!(!dup_retry.abort_retry);
    assert!(dup_reuse);
    assert_eq!(
        coord.finish_connect("gw-a", gen_resume),
        ConnectFinishAction::ApplyActive,
        "fast finish of on-screen resume must apply active (complete_connect or visible failure)"
    );

    // Production background Resume calls `begin_background_connect(&id)` directly, leaving any
    // active foreground connect untouched (`AdoptSameGateway` on background completion).
    let gen_a2 = coord.begin_fresh_connect("gw-a");
    let gen_b = coord
        .begin_background_connect("gw-b")
        .expect("background resume starts for gw-b");
    assert_eq!(coord.begin_background_connect("gw-b"), None);
    assert_eq!(coord.active_connect().map(|a| a.id.as_str()), Some("gw-a"));
    assert_eq!(
        coord.finish_connect("gw-b", gen_b),
        ConnectFinishAction::AdoptSameGateway
    );
    assert_eq!(
        coord.finish_connect("gw-a", gen_a2),
        ConnectFinishAction::ApplyActive
    );

    // Foreground Resume / Connect targeting an already-running background resume promotes it
    // (`reuse == true`) so it finishes as `ApplyActive` without restarting the dial.
    let gen_bg = coord
        .begin_background_connect("gw-c")
        .expect("background resume starts for gw-c");
    let (promo_cancel, promo_retry, promo_reuse) = coord.prepare_connect("gw-c", false);
    assert_eq!(promo_cancel.cancel_gateway, None);
    assert!(!promo_retry.abort_retry);
    assert!(promo_reuse);
    assert_eq!(
        coord.finish_connect("gw-c", gen_bg),
        ConnectFinishAction::ApplyActive
    );
}
