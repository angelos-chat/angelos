//! A streamed reply put back the way the gateway stored it (the core's `streamed_reply` rule).

use hermes_core::{reconcile_streamed_reply, reconcile_unstreamed_interim};

/// Gives the reply streamed into `markdown` the gateway's own text of it (`message.complete`'s, or
/// a `message.interim`'s; `streamed`: the gateway reported it streamed) where the two are the same
/// reply but for whitespace the stream lost. `Some(changed)` when they are, `None` when the
/// gateway's text is another reply and the streamed text stays.
pub fn adopt(markdown: &mut String, text: &str, streamed: bool) -> Option<bool> {
    let (ours, theirs) = (markdown.clone(), text.to_owned());
    let whole = if streamed {
        reconcile_streamed_reply(ours, theirs)
    } else {
        reconcile_unstreamed_interim(ours, theirs)
    }?;
    let changed = whole != *markdown;
    if changed {
        *markdown = whole;
    }
    Some(changed)
}

/// Unrelated final text normally stays out of a streamed turn. A failure's
/// safety warning must survive even when a tool closed the previous segment.
pub fn needs_final_row(had_text: bool, repaired: bool, failed: bool) -> bool {
    !had_text || (failed && !repaired)
}

#[test]
fn turn_failure_keeps_unreconciled_safety_text() {
    let mut streamed = "Checking".to_owned();
    let safety = "This turn did not complete. Some actions may already have run; verify their effects before resending.";
    let repaired = adopt(&mut streamed, safety, true).is_some();
    assert!(needs_final_row(true, repaired, true));
    assert!(!needs_final_row(true, repaired, false));
    assert!(!needs_final_row(true, true, true));
    assert_eq!(streamed, "Checking");
}
