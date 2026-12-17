//! Long text cut down for display. GPUI-free, so `portable/` tests it.

use std::borrow::Cow;

/// How much of a tool's output, stderr, arguments or diff an expanded tool card draws (the other
/// clients cap it the same way). A multi-megabyte dump would otherwise be laid out every frame.
pub const TOOL_DETAIL_BYTES: usize = 64 * 1024;

/// `text` up to `max` bytes (cut on a character boundary), with a note of what was left out.
pub fn clip(text: &str, max: usize) -> Cow<'_, str> {
    if text.len() <= max {
        return Cow::Borrowed(text);
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let rest = text.len() - cut;
    Cow::Owned(format!(
        "{}\n… {rest} more bytes not shown",
        &text[..cut]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_stays_and_long_text_is_cut_on_a_character_boundary() {
        assert!(matches!(clip("hello", 10), Cow::Borrowed("hello")));
        assert_eq!(clip("hello world", 5), "hello\n… 6 more bytes not shown");
        // "é" is two bytes: a cut inside it moves back to before it.
        assert_eq!(clip("aé", 2), "a\n… 2 more bytes not shown");
        let big = "x".repeat(TOOL_DETAIL_BYTES + 10);
        assert!(clip(&big, TOOL_DETAIL_BYTES).starts_with(&big[..TOOL_DETAIL_BYTES]));
    }
}
