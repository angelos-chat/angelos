//! Pure light/dark color tokens shared by `theme.rs`. The Grok Mono ones (spec §1) are the core's
//! (`hermes_core::design::tokens`, where their WCAG 2.1 AA contrast and layer steps are tested);
//! the code and diff tints are the desktop's own.

use hermes_core::design::tokens::{self, ColorToken};

#[derive(Clone, Copy, Debug)]
pub struct Pair {
    pub light: u32,
    pub dark: u32,
}

impl Pair {
    pub const fn new(light: u32, dark: u32) -> Self {
        Self { light, dark }
    }

    pub const fn pick(self, dark: bool) -> u32 {
        if dark { self.dark } else { self.light }
    }

    /// A shared token as `theme.rs` draws it: `0xRRGGBB` when it is opaque in both modes, else
    /// `0xRRGGBBAA` in both.
    pub const fn token(token: ColorToken) -> Self {
        if token.light.is_opaque() && token.dark.is_opaque() {
            Self::new(token.light.rgb, token.dark.rgb)
        } else {
            Self::new(token.light.rgba(), token.dark.rgba())
        }
    }
}

// Grok Mono (spec §1): black and white, with a graphite dark mode whose layers stay visible
// (window < sidebar < surface < surface_alt). The accent is monochrome; only the semantic
// colours keep a hue.
pub const WINDOW: Pair = Pair::token(tokens::WINDOW);
pub const SIDEBAR: Pair = Pair::token(tokens::SIDEBAR);
pub const SURFACE: Pair = Pair::token(tokens::SURFACE);
pub const SURFACE_ALT: Pair = Pair::token(tokens::SURFACE_ALT);
pub const TEXT: Pair = Pair::token(tokens::TEXT);
pub const MUTED: Pair = Pair::token(tokens::MUTED);
pub const FAINT: Pair = Pair::token(tokens::FAINT);
pub const BORDER: Pair = Pair::token(tokens::BORDER);
pub const ACCENT: Pair = Pair::token(tokens::ACCENT);
/// Glyphs and words drawn on an `ACCENT` fill.
pub const ON_ACCENT: Pair = Pair::token(tokens::ON_ACCENT);
pub const DANGER: Pair = Pair::token(tokens::DANGER);
pub const WARNING: Pair = Pair::token(tokens::WARNING);
pub const SUCCESS: Pair = Pair::token(tokens::SUCCESS);
/// A chosen list row: solid, not tinted.
pub const SELECTED: Pair = Pair::token(tokens::SELECTED);
pub const KEYWORD: Pair = Pair::new(0x7C3AED, 0xB892E6);
pub const STRING: Pair = Pair::new(0xB91C1C, 0xE89B9B);
pub const NUMBER: Pair = Pair::new(0x1D4ED8, 0xE2C170);

// `0xRRGGBBAA`: ink over whatever is under it.
pub const HOVER: Pair = Pair::token(tokens::HOVER);
pub const ACCENT_SOFT: Pair = Pair::token(tokens::ACCENT_SOFT);
pub const ACCENT_LINE: Pair = Pair::token(tokens::ACCENT_LINE);
pub const DANGER_SOFT: Pair = Pair::new(0xDC262614, 0xE87A7A1F);
pub const WARNING_SOFT: Pair = Pair::new(0xD9770616, 0xE5B3531F);
pub const CODE: Pair = Pair::token(tokens::CODE);
pub const ADDED: Pair = Pair::new(0x15803D1A, 0x52C59720);
pub const REMOVED: Pair = Pair::new(0xDC262618, 0xE87A7A20);
pub const SELECTION: Pair = Pair::token(tokens::SELECTION);
pub const SCRIM: Pair = Pair::token(tokens::SCRIM);

/// Multiplier applied to each Markdown block index so table cells within block `part` occupy
/// `(row, part * MARKDOWN_BLOCK_STRIDE + 1..=cells)` without colliding with `part + 1` or a
/// streaming plain-text tail.
pub const MARKDOWN_BLOCK_STRIDE: usize = 10_000;

/// Secondary selection / AccessKit key for Markdown block `part` within a transcript row.
pub const fn markdown_block_part(part: usize) -> usize {
    part * MARKDOWN_BLOCK_STRIDE
}

/// Secondary selection / AccessKit key for a 1-based table cell inside Markdown block `part`.
pub const fn markdown_table_cell_part(block_part: usize, cell_index_1based: usize) -> usize {
    markdown_block_part(block_part) + cell_index_1based
}

/// Secondary selection / AccessKit key for an unparsed streaming tail appended after `block_count`
/// cached Markdown blocks.
pub const fn streaming_tail_part(block_count: usize) -> usize {
    markdown_block_part(block_count)
}

/// Drag-selection hit-test against a block's visible bounds. Normal stacked paragraphs only check
/// vertical containment so dragging into the margins still tracks; table cells set
/// `constrain_x = true` so dragging in column 1 does not hijack column 2.
pub fn drag_hits_bounds(
    x: f32,
    y: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    constrain_x: bool,
) -> bool {
    if y < top || y >= bottom {
        return false;
    }
    if constrain_x && (x < left || x >= right) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each Grok Mono colour is the core's token of the same name, in the form `theme.rs` draws
    /// it: `0xRRGGBB` when opaque, `0xRRGGBBAA` (`pick_alpha`) when translucent.
    #[test]
    fn mono_colours_are_the_core_tokens_as_theme_draws_them() {
        let desktop = [
            ("WINDOW", WINDOW),
            ("SIDEBAR", SIDEBAR),
            ("SURFACE", SURFACE),
            ("SURFACE_ALT", SURFACE_ALT),
            ("TEXT", TEXT),
            ("MUTED", MUTED),
            ("FAINT", FAINT),
            ("BORDER", BORDER),
            ("ACCENT", ACCENT),
            ("ON_ACCENT", ON_ACCENT),
            ("DANGER", DANGER),
            ("WARNING", WARNING),
            ("SUCCESS", SUCCESS),
            ("HOVER", HOVER),
            ("SELECTED", SELECTED),
            ("ACCENT_SOFT", ACCENT_SOFT),
            ("ACCENT_LINE", ACCENT_LINE),
            ("SELECTION", SELECTION),
            ("CODE", CODE),
            ("SCRIM", SCRIM),
        ];
        assert_eq!(desktop.len(), tokens::COLORS.len());
        for ((name, pair), token) in desktop.into_iter().zip(tokens::COLORS) {
            assert_eq!(name, token.name);
            let solid = token.value.light.is_opaque() && token.value.dark.is_opaque();
            let form = |color: tokens::Rgba| if solid { color.rgb } else { color.rgba() };
            assert_eq!(
                pair.light,
                form(token.value.light),
                "light {name}: #{:x}",
                pair.light
            );
            assert_eq!(
                pair.dark,
                form(token.value.dark),
                "dark {name}: #{:x}",
                pair.dark
            );
        }
        // What `theme.rs` drew before the values moved to the core.
        assert_eq!((WINDOW.light, WINDOW.dark), (0xFFFFFF, 0x141416));
        assert_eq!((HOVER.light, HOVER.dark), (0x0A0A0B0A, 0xFFFFFF0D));
        assert_eq!((SCRIM.light, SCRIM.dark), (0x00000038, 0x0000006E));
    }

    #[test]
    fn table_cell_drag_checks_horizontal_bounds_while_paragraphs_allow_margins() {
        // Inside vertically, left of the cell horizontally:
        assert!(drag_hits_bounds(10., 50., 100., 200., 40., 60., false));
        assert!(!drag_hits_bounds(10., 50., 100., 200., 40., 60., true));
        // Inside both axes:
        assert!(drag_hits_bounds(150., 50., 100., 200., 40., 60., true));
        // Right edge is exclusive, outside right is excluded:
        assert!(!drag_hits_bounds(200., 50., 100., 200., 40., 60., true));
        // Vertically outside fails for both:
        assert!(!drag_hits_bounds(150., 39., 100., 200., 40., 60., false));
        assert!(!drag_hits_bounds(150., 60., 100., 200., 40., 60., true));
    }

    #[test]
    fn streaming_tail_key_sorts_after_all_cached_blocks_and_never_collides_with_table_cells() {
        let row = 3;
        // Scenario 1: two cached paragraphs + streaming tail -> tail must sort after paragraph 2.
        let p0 = (row, markdown_block_part(0));
        let p1 = (row, markdown_block_part(1));
        let tail_after_paragraphs = (row, streaming_tail_part(2));
        assert!(p0 < p1 && p1 < tail_after_paragraphs);

        // Scenario 2: block 0 is a 6-cell table, block 1 is a paragraph, plus streaming tail.
        let mut keys = Vec::new();
        for cell in 1..=6 {
            keys.push((row, markdown_table_cell_part(0, cell)));
        }
        keys.push((row, markdown_block_part(1)));
        keys.push((row, streaming_tail_part(2)));

        // Strictly increasing reading order => strictly unique AccessKit IDs too.
        for pair in keys.windows(2) {
            assert!(
                pair[0] < pair[1],
                "expected strict ordering between {:?} and {:?}",
                pair[0],
                pair[1]
            );
        }
        let ids: std::collections::HashSet<String> = keys
            .iter()
            .map(|(r, p)| format!("select:chat:{r}:{p}"))
            .collect();
        assert_eq!(ids.len(), keys.len());

        // Scenario 3: single cached table (4 cells) + streaming tail (block_count = 1).
        let single_table_cells: Vec<_> = (1..=4)
            .map(|cell| (row, markdown_table_cell_part(0, cell)))
            .collect();
        let tail_after_table = (row, streaming_tail_part(1));
        assert!(
            single_table_cells.iter().all(|k| *k < tail_after_table),
            "tail after a single cached table must never collide with cell 1"
        );
    }
}
