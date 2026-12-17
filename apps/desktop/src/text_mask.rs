//! Pure Unicode-safe masking and display↔content offset translation for sensitive `Composer`
//! inputs (such as the P2P invite field).
//!
//! Kept GPUI-free so every multi-byte UTF-8 boundary case is unit-tested in `portable/`.

/// Floors `offset` to a valid UTF-8 character boundary within `0..=content.len()`.
pub fn clamp_char_boundary(content: &str, offset: usize) -> usize {
    let mut index = offset.min(content.len());
    while index > 0 && !content.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Masks `content` by replacing every Unicode scalar value except `'\n'` with a single ASCII `'*'`.
///
/// Each character in `content` occupies exactly 1 byte in the returned string, keeping line breaks
/// aligned while giving a clean bijection between valid UTF-8 char boundaries in `content` and
/// byte offsets in the masked display string.
pub fn mask_text(content: &str) -> String {
    content
        .chars()
        .map(|ch| if ch == '\n' { '\n' } else { '*' })
        .collect()
}

/// Translates a UTF-8 byte offset in `content` to the corresponding byte offset in the displayed
/// string (`content` when `!sensitive`, or `mask_text(content)` when `sensitive`).
pub fn content_to_display_offset(content: &str, sensitive: bool, byte_offset: usize) -> usize {
    let clamped = clamp_char_boundary(content, byte_offset);
    if sensitive {
        content[..clamped].chars().count()
    } else {
        clamped
    }
}

/// Translates a byte offset in the displayed string back to a guaranteed UTF-8 character boundary
/// byte offset in `content`.
pub fn display_to_content_offset(content: &str, sensitive: bool, display_offset: usize) -> usize {
    if !sensitive {
        return clamp_char_boundary(content, display_offset);
    }
    content
        .char_indices()
        .nth(display_offset)
        .map_or(content.len(), |(byte_index, _)| byte_index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masking_maps_every_char_to_one_star_and_preserves_newlines() {
        assert_eq!(mask_text(""), "");
        assert_eq!(mask_text("abc"), "***");
        assert_eq!(mask_text("é"), "*");
        assert_eq!(mask_text("aéb\n日本語🦀"), "***\n****");
    }

    #[test]
    fn round_trip_offsets_always_land_on_valid_char_boundaries() {
        let samples = [
            "",
            "ascii-invite",
            "é",
            "café…",
            "a\né\n日本語\n🦀!",
            "e\u{0301}x",
        ];
        for sample in samples {
            let masked = mask_text(sample);
            // Every possible click/drag position in the masked string maps to a valid char boundary.
            for display_pos in 0..=masked.len() + 3 {
                let content_pos = display_to_content_offset(sample, true, display_pos);
                assert!(
                    sample.is_char_boundary(content_pos),
                    "invalid char boundary {content_pos} for {sample:?} at display {display_pos}"
                );
                let _ = &sample[..content_pos];
                let _ = &sample[content_pos..];
                if display_pos <= masked.len() {
                    assert_eq!(
                        content_to_display_offset(sample, true, content_pos),
                        display_pos
                    );
                }
            }
            // Every byte index (including mid-char bytes) floors cleanly when mapping to display.
            for raw_byte in 0..=sample.len() + 2 {
                let display_pos = content_to_display_offset(sample, true, raw_byte);
                assert!(display_pos <= masked.len());
                assert!(masked.is_char_boundary(display_pos));
            }
        }
    }

    #[test]
    fn simulated_click_select_and_replace_on_unicode_invite_never_panics() {
        let mut content = "hermes-p2p-v1:é…日本語🦀".to_owned();
        let masked = mask_text(&content);
        // Simulate clicking every display boundary, selecting to every other boundary, and slicing.
        for start_disp in 0..=masked.len() {
            for end_disp in start_disp..=masked.len() {
                let start = display_to_content_offset(&content, true, start_disp);
                let end = display_to_content_offset(&content, true, end_disp);
                let _slice = &content[start..end];
            }
        }
        // Simulate replacing the accented character and ellipsis selected via masked positions.
        let start = display_to_content_offset(&content, true, 14);
        let end = display_to_content_offset(&content, true, 16);
        assert_eq!(&content[start..end], "é…");
        content.replace_range(start..end, "ok");
        assert_eq!(content, "hermes-p2p-v1:ok日本語🦀");
    }

    #[test]
    fn non_sensitive_mode_clamps_mid_char_offsets_safely() {
        let sample = "aéb";
        // Byte 2 is inside 'é' (bytes 1..3).
        assert_eq!(clamp_char_boundary(sample, 2), 1);
        assert_eq!(content_to_display_offset(sample, false, 2), 1);
        assert_eq!(display_to_content_offset(sample, false, 2), 1);
        assert_eq!(display_to_content_offset(sample, false, 99), sample.len());
    }
}
