//! A live reply the gateway streamed without some of its newlines, put back from its own text
//! (`streamed_reply.rs`).

use hermes_core::{reconcile_streamed_reply, reconcile_unstreamed_interim};

/// The reply as the gateway stored it (state.db, a history load): every newline is there.
const STORED: &str = include_str!("fixtures/streamed-reply-stored.md");

/// `message.complete`'s text: the stored reply, trimmed (`agent/turn_final_response.py`).
fn final_text() -> &'static str {
    STORED.trim()
}

/// A provider's deltas for `text`: each run of newlines alone, as models send a paragraph break.
fn newline_deltas(text: &str) -> Vec<&str> {
    let mut deltas = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices().skip(1) {
        let before = text[..i].ends_with('\n');
        if before != (c == '\n') {
            deltas.push(&text[start..i]);
            start = i;
        }
    }
    deltas.push(&text[start..]);
    deltas
}

/// A provider's deltas for `text` with each line's newlines at the head of the next line's text.
fn leading_newline_deltas(text: &str) -> Vec<&str> {
    let mut deltas = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices().skip(1) {
        if c == '\n' && !text[..i].ends_with('\n') {
            deltas.push(&text[start..i]);
            start = i;
        }
    }
    deltas.push(&text[start..]);
    deltas
}

/// What reaches the app when no viewer took the first `untaken` deltas: the gateway treats each as
/// a response's first (`stream_delivery.py` `_fire_stream_delta`), strips its leading newlines and
/// sends nothing for one left empty.
fn gateway_stream(deltas: &[&str], untaken: usize) -> String {
    deltas
        .iter()
        .enumerate()
        .map(|(i, delta)| if i < untaken { delta.trim_start_matches('\n') } else { delta })
        .collect()
}

fn reconciled(streamed: &str, text: &str) -> Option<String> {
    reconcile_streamed_reply(streamed.to_owned(), text.to_owned())
}

fn unstreamed_interim(streamed: &str, text: &str) -> Option<String> {
    reconcile_unstreamed_interim(streamed.to_owned(), text.to_owned())
}

#[test]
fn the_stored_reply_streamed_without_its_newline_deltas_comes_back_whole() {
    let deltas = newline_deltas(final_text());
    let streamed = gateway_stream(&deltas, deltas.len());
    // The owner's screenshot: the list glued to the sentence, the table's rows run together.
    assert!(streamed.contains("so it can merge.- **Text conflicts:**"), "{streamed}");
    assert!(streamed.contains("|---|---|| Core | 824 passed, 0 failed || Bindings"), "{streamed}");
    assert_eq!(reconciled(&streamed, final_text()), Some(final_text().to_owned()));
    // The stored row as read back (with its trailing newline) is the same reply.
    assert_eq!(reconciled(&streamed, STORED).as_deref(), Some(STORED));
}

#[test]
fn rows_streamed_after_a_viewer_attached_keep_their_breaks_and_the_rest_comes_back() {
    let deltas = newline_deltas(final_text());
    let streamed = gateway_stream(&deltas, 14);
    assert!(streamed.contains("|---|---|| Core"), "{streamed}");
    assert!(streamed.contains("| Android | 1,110 passed, 0 failed |\n\nThe Angelos"), "{streamed}");
    assert_eq!(reconciled(&streamed, final_text()), Some(final_text().to_owned()));
}

#[test]
fn deltas_that_open_with_newlines_lose_only_those_and_come_back() {
    let deltas = leading_newline_deltas(final_text());
    let streamed = gateway_stream(&deltas, deltas.len());
    assert!(!streamed.contains('\n'));
    assert!(streamed.contains("| Check | Result ||---|---|"), "{streamed}");
    assert_eq!(reconciled(&streamed, final_text()), Some(final_text().to_owned()));
}

#[test]
fn a_final_text_with_other_words_keeps_the_streamed_text() {
    let deltas = newline_deltas(final_text());
    let streamed = gateway_stream(&deltas, deltas.len());
    let other_word = final_text().replace("824 passed", "825 passed");
    let footer = format!("{}\n\n⚠️ 1 file edit failed: core/src/lib.rs", final_text());
    let shorter = final_text().replace("All checks pass on the merged code:", "");
    let transformed = "Here is the reply a plugin rewrote.";
    for text in [other_word.as_str(), footer.as_str(), shorter.as_str(), transformed] {
        assert_eq!(reconciled(&streamed, text), None, "{text}");
        assert_eq!(unstreamed_interim(&streamed, text), None, "{text}");
    }
}

#[test]
fn the_same_text_reads_the_same() {
    assert_eq!(reconciled(final_text(), final_text()), Some(final_text().to_owned()));
}

#[test]
fn a_blank_side_keeps_the_streamed_text() {
    assert_eq!(reconciled("Done.", ""), None);
    assert_eq!(reconciled("Done.", " \n\n"), None);
    assert_eq!(reconciled("", "Done."), None);
    assert_eq!(reconciled("\n\n", "Done."), None);
    assert_eq!(unstreamed_interim("", "Done."), None);
}

// ── turns of several segments ────────────────────────────────────────────────────────────────

/// What the reply said before its tools ran: a response the gateway sealed as `message.interim`.
const BEFORE_TOOLS: &str = "Checking the merge request first.";

#[test]
fn the_segment_after_tools_takes_the_last_response_and_keeps_its_paragraph_break() {
    // `_fire_stream_delta` opens the first text after a tool round with "\n\n"; `message.complete`
    // carries the last response only.
    let deltas = newline_deltas(final_text());
    let segment = format!("\n\n{}", gateway_stream(&deltas, deltas.len()));
    assert_eq!(reconciled(&segment, final_text()), Some(format!("\n\n{}", final_text())));
}

#[test]
fn a_segment_holding_an_earlier_response_repairs_only_the_last() {
    // No seal between them (interim messages off): the earlier response stays as streamed.
    let deltas = newline_deltas(final_text());
    let segment = format!("{BEFORE_TOOLS}\n\n{}", gateway_stream(&deltas, deltas.len()));
    assert_eq!(reconciled(&segment, final_text()), Some(format!("{BEFORE_TOOLS}\n\n{}", final_text())));
    let glued = format!("{BEFORE_TOOLS}{}", gateway_stream(&deltas, deltas.len()));
    assert_eq!(reconciled(&glued, final_text()), Some(format!("{BEFORE_TOOLS}{}", final_text())));
}

#[test]
fn a_whole_turn_final_repairs_the_segment_it_ends_with_and_repeats_nothing() {
    // Were `message.complete` the whole turn, the sealed interim is not brought back.
    let deltas = newline_deltas(final_text());
    let segment = format!("\n\n{}", gateway_stream(&deltas, deltas.len()));
    let whole_turn = format!("{BEFORE_TOOLS}\n\n{}", final_text());
    let repaired = reconciled(&segment, &whole_turn).unwrap();
    assert_eq!(repaired, format!("\n\n{}", final_text()));
    assert!(!repaired.contains(BEFORE_TOOLS));
}

#[test]
fn an_interim_the_gateway_thinks_unstreamed_is_the_segment_when_it_matches() {
    let deltas = newline_deltas(final_text());
    let segment = gateway_stream(&deltas, deltas.len());
    assert_eq!(unstreamed_interim(&segment, final_text()), Some(final_text().to_owned()));
    let longer = format!("{BEFORE_TOOLS}\n\n{segment}");
    assert_eq!(unstreamed_interim(&longer, final_text()), Some(format!("{BEFORE_TOOLS}\n\n{}", final_text())));
}

#[test]
fn an_interim_longer_than_the_segment_was_not_all_shown() {
    let segment = "The table:| a | b ||---|---|";
    let interim = "First the summary.\n\nThe table:\n\n| a | b |\n|---|---|";
    assert_eq!(unstreamed_interim(segment, interim), None);
    // As a final text it repairs the segment it ends with.
    assert_eq!(reconciled(segment, interim).as_deref(), Some("The table:\n\n| a | b |\n|---|---|"));
}

#[test]
fn text_the_stream_held_back_never_comes_in() {
    let context = "<memory-context>\n[System note: recalled]\n\n- prefers tables\n</memory-context>\n\n";
    let final_with_context = format!("{context}All checks pass:\n\n| Check | Result |\n|---|---|");
    let repaired = reconciled("All checks pass:| Check | Result ||---|---|", &final_with_context).unwrap();
    assert_eq!(repaired, "All checks pass:\n\n| Check | Result |\n|---|---|");
    let thought_inside = "All checks pass:\n<think>count them</think>\n| Check | Result |";
    assert_eq!(reconciled("All checks pass:| Check | Result |", thought_inside), None);
}

// ── edges ───────────────────────────────────────────────────────────────────────────────────

#[test]
fn leading_newlines_stay_as_streamed() {
    assert_eq!(reconciled("Rows:- a- b", "\n\nRows:\n\n- a\n- b").as_deref(), Some("Rows:\n\n- a\n- b"));
    assert_eq!(reconciled("\nRows:- a- b", "Rows:\n\n- a\n- b").as_deref(), Some("\nRows:\n\n- a\n- b"));
}

#[test]
fn trailing_whitespace_follows_the_gateway() {
    assert_eq!(reconciled("Done.\n\n", "Done.").as_deref(), Some("Done."));
    assert_eq!(reconciled("| a |\n|---|", "| a |\n|---|\n").as_deref(), Some("| a |\n|---|\n"));
    assert_eq!(reconciled("- a- b  ", "- a\n- b\n").as_deref(), Some("- a\n- b\n"));
}

#[test]
fn crlf_line_ends_come_back_as_the_gateway_wrote_them() {
    let crlf = "Rows:\r\n\r\n| a | b |\r\n|---|---|\r\n| 1 | 2 |";
    assert_eq!(reconciled("Rows:| a | b ||---|---|| 1 | 2 |", crlf).as_deref(), Some(crlf));
    assert_eq!(reconciled("Rows:\r\n| a | b |\r\n|---|---|", "Rows:\n\n| a | b |\n|---|---|").as_deref(),
        Some("Rows:\n\n| a | b |\n|---|---|"));
}

#[test]
fn characters_beyond_ascii_cut_on_their_boundaries() {
    let final_text = "É isto:\n\n- ✅ 824 passaram\n- 👋 olá";
    let segment = "Antes 👋\n\nÉ isto:- ✅ 824 passaram- 👋 olá";
    assert_eq!(reconciled(segment, final_text), Some(format!("Antes 👋\n\n{final_text}")));
    assert_eq!(reconciled("👋 olá", "Já 👋 olá").as_deref(), Some("👋 olá"));
    assert_eq!(reconciled("✅a", "✅b"), None);
}
