//! A reply streamed without some of its newlines takes the gateway's own text of it
//! (`reply_text.rs`, the core's `streamed_reply` rule), as `Transcript` does for its reply rows.

use hermes_desktop_portable::reply_text::adopt;
use pulldown_cmark::{Event, Options, Parser, Tag};

/// A reply as the gateway stored it (state.db, a history load).
const STORED: &str = include_str!("../../../../core/tests/fixtures/streamed-reply-stored.md");

/// `text` as a reply row gathers it (`Transcript::append_text`) when no delta that was only
/// newlines came: the gateway sends none while no viewer has taken a delta.
fn streamed_without_newlines(text: &str) -> String {
    text.split('\n').collect()
}

/// List items and table rows (header included) as the desktop's parser reads them: the same
/// parser and options as `markdown.rs` `parse`.
fn items_and_rows(markdown: &str) -> (usize, usize) {
    let parser = Parser::new_ext(
        markdown,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
    );
    parser.fold((0, 0), |(items, rows), event| match event {
        Event::Start(Tag::Item) => (items + 1, rows),
        Event::Start(Tag::TableHead | Tag::TableRow) => (items, rows + 1),
        _ => (items, rows),
    })
}

#[test]
fn a_reply_streamed_without_its_newlines_reads_as_stored() {
    let stored = STORED.trim();
    let mut markdown = streamed_without_newlines(stored);
    assert!(markdown.contains("so it can merge.- **Text conflicts:**"));
    assert_eq!(items_and_rows(&markdown), (0, 0));
    assert_eq!(adopt(&mut markdown, stored, true), Some(true));
    assert_eq!(markdown, stored);
    assert_eq!(items_and_rows(&markdown), (2, 7));
    // Again: the same reply, nothing to change.
    assert_eq!(adopt(&mut markdown, stored, true), Some(false));
}

#[test]
fn the_segment_after_tools_keeps_its_break_and_a_misjudged_interim_is_the_segment() {
    let stored = STORED.trim();
    let mut after_tools = format!("\n\n{}", streamed_without_newlines(stored));
    assert_eq!(adopt(&mut after_tools, stored, true), Some(true));
    assert_eq!(after_tools, format!("\n\n{stored}"));
    let interim = "Checking first:\n\n- the conflicts\n- the checks";
    let mut segment = streamed_without_newlines(interim);
    assert_eq!(adopt(&mut segment, interim, false), Some(true));
    assert_eq!(items_and_rows(&segment), (2, 0));
}

#[test]
fn other_words_leave_the_streamed_reply_alone() {
    let mut markdown = "Looking.".to_owned();
    assert_eq!(adopt(&mut markdown, "Something else.", false), None);
    assert_eq!(adopt(&mut markdown, "Looking, and more.", true), None);
    // An interim longer than the segment was not all shown: it gets its own row.
    assert_eq!(adopt(&mut markdown, "First this.\n\nLooking.", false), None);
    assert_eq!(markdown, "Looking.");
}
