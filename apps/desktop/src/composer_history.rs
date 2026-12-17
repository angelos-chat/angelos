//! Pure undo/redo history and vertical-scroll math for [`crate::composer::Composer`].
//!
//! Kept free of GPUI/AppKit types so the state machine is compiled and tested in
//! `hermes-desktop-portable` on Linux as well as inside the macOS app.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::{Duration, Instant};

/// Maximum number of undo steps retained per field.
pub const DEFAULT_MAX_STEPS: usize = 200;
/// Maximum total text bytes retained across undo entries per field (4 MiB).
pub const DEFAULT_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Contiguous typing within this window coalesces into one undo step.
pub const COALESCE_WINDOW: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub range: Range<usize>,
    pub reversed: bool,
}

impl Selection {
    pub fn collapsed(offset: usize) -> Self {
        Self {
            range: offset..offset,
            reversed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    /// Ordinary typed character insertion; contiguous insertions may coalesce.
    Typing,
    /// Discrete edit step: paste, cut, delete/backspace, newline, IME commit,
    /// or replacement of non-empty selected text.
    Discrete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    offset: usize,
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
    kind: EditKind,
    at: Instant,
}

impl Entry {
    fn byte_len(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImeBase {
    offset: usize,
    removed: String,
    before: Selection,
}

/// Bounded undo/redo stack with typing-run coalescing and IME composition tracking.
#[derive(Debug)]
pub struct UndoHistory {
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    undo_bytes: usize,
    max_steps: usize,
    max_bytes: usize,
    /// False after cursor moves, discrete edits, or undo/redo so the next typing run starts fresh.
    grouping_open: bool,
    /// Original pre-IME slice saved when `replace_and_mark_text_in_range` starts a composition.
    ime_base: Option<ImeBase>,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoHistory {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_STEPS, DEFAULT_MAX_BYTES)
    }

    pub fn with_limits(max_steps: usize, max_bytes: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            max_steps: max_steps.max(1),
            max_bytes: max_bytes.max(1),
            grouping_open: false,
            ime_base: None,
        }
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.grouping_open = false;
        self.ime_base = None;
    }

    pub fn break_coalescing(&mut self) {
        self.grouping_open = false;
    }

    #[allow(dead_code)]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[allow(dead_code)]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Starts or updates an active IME marked-text session before `content` is mutated.
    ///
    /// If no IME session is open yet, captures the original text at `range` and selection
    /// so committing the final glyph records a single discrete step from the pre-IME text.
    pub fn begin_or_update_ime(
        &mut self,
        content: &str,
        current_marked: Option<&Range<usize>>,
        range: Range<usize>,
        selection_before: Selection,
        now: Instant,
    ) {
        if let Some(existing_marked) = current_marked {
            if existing_marked != &range {
                self.finish_unmark(content, Some(existing_marked), selection_before.clone(), now);
            }
        } else {
            self.ime_base = None;
        }
        if self.ime_base.is_none() {
            let removed = content.get(range.clone()).unwrap_or_default().to_owned();
            self.ime_base = Some(ImeBase {
                offset: range.start,
                removed,
                before: selection_before,
            });
            self.grouping_open = false;
        }
    }

    /// Finishes an IME composition whose marked range was cleared (e.g. cancelled with empty text).
    pub fn finish_empty_ime(&mut self, selection_after: Selection, now: Instant) {
        if let Some(base) = self.ime_base.take()
            && !base.removed.is_empty()
        {
            self.record_at(
                base.offset,
                base.removed,
                String::new(),
                base.before,
                selection_after,
                EditKind::Discrete,
                now,
            );
        }
    }

    /// Commits an active IME composition via `unmark_text` (keeping the marked text in `content`).
    pub fn finish_unmark(
        &mut self,
        content: &str,
        current_marked: Option<&Range<usize>>,
        selection_after: Selection,
        now: Instant,
    ) {
        let Some(base) = self.ime_base.take() else {
            return;
        };
        let Some(marked) = current_marked else {
            return;
        };
        if marked.start != base.offset {
            self.clear();
            return;
        }
        let Some(committed) = content.get(marked.clone()) else {
            self.clear();
            return;
        };
        if committed != base.removed {
            self.record_at(
                base.offset,
                base.removed,
                committed.to_owned(),
                base.before,
                selection_after,
                EditKind::Discrete,
                now,
            );
        }
    }

    /// Records a committed edit against `content` (already or about to be applied).
    ///
    /// If an IME composition was active on `range`, records a single discrete transition from
    /// the pre-IME text to `inserted`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_edit(
        &mut self,
        content_before: &str,
        current_marked: Option<&Range<usize>>,
        range: Range<usize>,
        inserted: &str,
        selection_before: Selection,
        selection_after: Selection,
        kind: EditKind,
        now: Instant,
    ) {
        if let Some(marked) = current_marked {
            if marked == &range
                && let Some(base) = self.ime_base.take()
                && base.offset == range.start
            {
                if base.removed != inserted {
                    self.record_at(
                        base.offset,
                        base.removed,
                        inserted.to_owned(),
                        base.before,
                        selection_after,
                        EditKind::Discrete,
                        now,
                    );
                }
                return;
            }
            // Edit landed outside the marked range: finalize the marked composition first.
            self.finish_unmark(content_before, Some(marked), selection_before.clone(), now);
        } else {
            self.ime_base = None;
        }

        let removed = content_before
            .get(range.clone())
            .unwrap_or_default()
            .to_owned();
        if removed == inserted {
            return;
        }
        self.record_at(
            range.start,
            removed,
            inserted.to_owned(),
            selection_before,
            selection_after,
            kind,
            now,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_at(
        &mut self,
        offset: usize,
        removed: String,
        inserted: String,
        before: Selection,
        after: Selection,
        kind: EditKind,
        now: Instant,
    ) {
        if removed == inserted {
            return;
        }
        self.redo.clear();

        let effective_kind = if kind == EditKind::Typing
            && removed.is_empty()
            && !inserted.is_empty()
            && !inserted.contains('\n')
        {
            EditKind::Typing
        } else {
            EditKind::Discrete
        };

        if effective_kind == EditKind::Typing
            && self.grouping_open
            && let Some(top) = self.undo.back_mut()
            && top.kind == EditKind::Typing
            && top.removed.is_empty()
            && offset == top.offset + top.inserted.len()
            && now.saturating_duration_since(top.at) <= COALESCE_WINDOW
        {
            self.undo_bytes += inserted.len();
            top.inserted.push_str(&inserted);
            top.after = after;
            top.at = now;
            self.enforce_bounds();
            return;
        }

        let entry = Entry {
            offset,
            removed,
            inserted,
            before,
            after,
            kind: effective_kind,
            at: now,
        };
        self.undo_bytes += entry.byte_len();
        self.undo.push_back(entry);
        self.grouping_open = effective_kind == EditKind::Typing;
        self.enforce_bounds();
    }

    fn enforce_bounds(&mut self) {
        while self.undo.len() > self.max_steps
            || (self.undo.len() > 1 && self.undo_bytes > self.max_bytes)
        {
            if let Some(evicted) = self.undo.pop_front() {
                self.undo_bytes = self.undo_bytes.saturating_sub(evicted.byte_len());
            } else {
                break;
            }
        }
    }

    /// Reverts the latest edit in `content` and returns the selection to restore.
    pub fn undo(&mut self, content: &mut String) -> Option<Selection> {
        self.grouping_open = false;
        let entry = self.undo.pop_back()?;
        self.undo_bytes = self.undo_bytes.saturating_sub(entry.byte_len());

        let end = entry.offset.checked_add(entry.inserted.len())?;
        if content.get(entry.offset..end) != Some(entry.inserted.as_str()) {
            self.clear();
            return None;
        }
        content.replace_range(entry.offset..end, &entry.removed);
        let selection = entry.before.clone();
        self.redo.push(entry);
        Some(selection)
    }

    /// Reapplies the most recently undone edit in `content` and returns the selection to restore.
    pub fn redo(&mut self, content: &mut String) -> Option<Selection> {
        self.grouping_open = false;
        let entry = self.redo.pop()?;

        let end = entry.offset.checked_add(entry.removed.len())?;
        if content.get(entry.offset..end) != Some(entry.removed.as_str()) {
            self.clear();
            return None;
        }
        content.replace_range(entry.offset..end, &entry.inserted);
        let selection = entry.after.clone();
        self.undo_bytes += entry.byte_len();
        self.undo.push_back(entry);
        self.enforce_bounds();
        Some(selection)
    }
}

/// Computes the next vertical scroll offset for a wheel/trackpad scroll event.
///
/// Uses GPUI's `ScrollDelta::pixel_delta` sign convention where negative `delta_y` scrolls
/// toward lower lines (increasing positive `scroll_y`). Returns `None` if the content does not
/// overflow vertically or `scroll_y` is already clamped at the edge in that direction.
pub fn scroll_for_wheel(
    scroll_y: f32,
    delta_y: f32,
    content_height: f32,
    viewport_height: f32,
) -> Option<f32> {
    let max_scroll = (content_height - viewport_height).max(0.0);
    if max_scroll <= 0.0 || delta_y == 0.0 {
        return None;
    }
    let next = (scroll_y - delta_y).clamp(0.0, max_scroll);
    ((next - scroll_y).abs() > f32::EPSILON).then_some(next)
}

/// Computes the clamped vertical scroll offset during layout/prepaint.
///
/// When `follow_cursor` is true (after typing, cursor motion, or undo/redo), scrolls just enough
/// to keep the cursor's row in view. When false (after wheel/trackpad scrolling), preserves the
/// user's scroll position while still clamping if the content shrank.
pub fn scroll_for_layout(
    scroll_y: f32,
    follow_cursor: bool,
    cursor_y: f32,
    line_height: f32,
    content_height: f32,
    viewport_height: f32,
) -> f32 {
    let max_scroll = (content_height - viewport_height).max(0.0);
    let mut y = scroll_y;
    if follow_cursor {
        if cursor_y < y {
            y = cursor_y;
        }
        if cursor_y + line_height > y + viewport_height {
            y = cursor_y + line_height - viewport_height;
        }
    }
    y.clamp(0.0, max_scroll)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_typing(
        history: &mut UndoHistory,
        content: &mut String,
        sel: &mut Selection,
        ch: &str,
        now: Instant,
    ) {
        let before = sel.clone();
        let range = sel.range.clone();
        let after = Selection::collapsed(range.start + ch.len());
        history.record_edit(
            content,
            None,
            range.clone(),
            ch,
            before,
            after.clone(),
            EditKind::Typing,
            now,
        );
        content.replace_range(range, ch);
        *sel = after;
    }

    fn apply_discrete(
        history: &mut UndoHistory,
        content: &mut String,
        sel: &mut Selection,
        range: Range<usize>,
        text: &str,
        now: Instant,
    ) {
        let before = sel.clone();
        let after = Selection::collapsed(range.start + text.len());
        history.record_edit(
            content,
            None,
            range.clone(),
            text,
            before,
            after.clone(),
            EditKind::Discrete,
            now,
        );
        content.replace_range(range, text);
        *sel = after;
    }

    #[test]
    fn coalesces_contiguous_typing_runs_and_splits_on_pause_or_barrier() {
        let mut h = UndoHistory::new();
        let mut content = String::new();
        let mut sel = Selection::collapsed(0);
        let t0 = Instant::now();

        for (i, ch) in ["h", "e", "l", "l", "o"].into_iter().enumerate() {
            apply_typing(
                &mut h,
                &mut content,
                &mut sel,
                ch,
                t0 + Duration::from_millis(i as u64 * 100),
            );
        }
        assert_eq!(content, "hello");

        // Pause longer than COALESCE_WINDOW starts a new typing run.
        let t_later = t0 + COALESCE_WINDOW + Duration::from_secs(1);
        for (i, ch) in [" ", "w", "o", "r", "l", "d"].into_iter().enumerate() {
            apply_typing(
                &mut h,
                &mut content,
                &mut sel,
                ch,
                t_later + Duration::from_millis(i as u64 * 50),
            );
        }
        assert_eq!(content, "hello world");

        // Cursor movement / barrier splits even within the coalesce window.
        h.break_coalescing();
        apply_typing(
            &mut h,
            &mut content,
            &mut sel,
            "!",
            t_later + Duration::from_millis(400),
        );
        assert_eq!(content, "hello world!");

        // Undo steps: "!" -> " world" -> "hello".
        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "hello world");
        assert_eq!(sel, Selection::collapsed(11));

        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "hello");
        assert_eq!(sel, Selection::collapsed(5));

        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "");
        assert_eq!(sel, Selection::collapsed(0));
        assert!(!h.can_undo());

        // Redo restores step by step.
        sel = h.redo(&mut content).unwrap();
        assert_eq!(content, "hello");
        assert_eq!(sel, Selection::collapsed(5));

        sel = h.redo(&mut content).unwrap();
        assert_eq!(content, "hello world");
        assert_eq!(sel, Selection::collapsed(11));

        sel = h.redo(&mut content).unwrap();
        assert_eq!(content, "hello world!");
        assert_eq!(sel, Selection::collapsed(12));
        assert!(!h.can_redo());
    }

    #[test]
    fn paste_cut_delete_and_newline_are_discrete_and_branch_clears_redo() {
        let mut h = UndoHistory::new();
        let mut content = String::new();
        let mut sel = Selection::collapsed(0);
        let t0 = Instant::now();

        apply_typing(&mut h, &mut content, &mut sel, "a", t0);
        apply_typing(&mut h, &mut content, &mut sel, "b", t0);
        // Paste is discrete.
        apply_discrete(&mut h, &mut content, &mut sel, 2..2, " pasted", t0);
        // Newline is discrete.
        apply_discrete(&mut h, &mut content, &mut sel, 9..9, "\n", t0);
        // Delete / Cut of "pasted" is discrete and restores selection on undo.
        sel = Selection {
            range: 3..9,
            reversed: false,
        };
        apply_discrete(&mut h, &mut content, &mut sel, 3..9, "", t0);
        assert_eq!(content, "ab \n");

        // Undo cut restores "pasted" and its selection.
        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "ab pasted\n");
        assert_eq!(
            sel,
            Selection {
                range: 3..9,
                reversed: false
            }
        );

        // Undo newline.
        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "ab pasted");
        assert!(h.can_redo());

        // New edit clears redo stack.
        apply_typing(&mut h, &mut content, &mut sel, "!", t0);
        assert!(!h.can_redo());
        assert_eq!(content, "ab pasted!");

        // Undo "!" -> undo paste -> undo typing run "ab".
        h.undo(&mut content).unwrap();
        assert_eq!(content, "ab pasted");
        h.undo(&mut content).unwrap();
        assert_eq!(content, "ab");
        h.undo(&mut content).unwrap();
        assert_eq!(content, "");
    }

    #[test]
    fn ime_composition_commits_single_discrete_step_from_pre_ime_text() {
        let mut h = UndoHistory::new();
        let mut content = "hello".to_owned();
        let mut sel = Selection {
            range: 3..5,
            reversed: false,
        };
        let t0 = Instant::now();

        // User selected "lo" and pressed dead-key '~' -> marked "˜".
        h.begin_or_update_ime(&content, None, 3..5, sel.clone(), t0);
        content.replace_range(3..5, "˜");
        let marked = 3..3 + "˜".len();
        sel = Selection::collapsed(marked.end);

        // User commits 'a' -> macOS replaces marked "˜" with "ã".
        let after = Selection::collapsed(3 + "ã".len());
        h.record_edit(
            &content,
            Some(&marked),
            marked.clone(),
            "ã",
            sel.clone(),
            after.clone(),
            EditKind::Discrete,
            t0,
        );
        content.replace_range(marked, "ã");
        assert_eq!(content, "helã");

        // Undo reverts all the way back to "hello" with "lo" selected (not "hel˜").
        let restored = h.undo(&mut content).unwrap();
        assert_eq!(content, "hello");
        assert_eq!(
            restored,
            Selection {
                range: 3..5,
                reversed: false
            }
        );

        // Redo re-applies the committed glyph.
        let redone = h.redo(&mut content).unwrap();
        assert_eq!(content, "helã");
        assert_eq!(redone, after);
    }

    #[test]
    fn ime_unmark_commits_marked_text_and_empty_cancel_avoids_noop() {
        let mut h = UndoHistory::new();
        let mut content = "hi".to_owned();
        let t0 = Instant::now();

        // Start IME at end of "hi", type "n", cancel to empty -> no undo entry pushed.
        h.begin_or_update_ime(&content, None, 2..2, Selection::collapsed(2), t0);
        content.replace_range(2..2, "n");
        let marked = 2..3;
        h.begin_or_update_ime(&content, Some(&marked), marked.clone(), Selection::collapsed(3), t0);
        content.replace_range(marked, "");
        h.finish_empty_ime(Selection::collapsed(2), t0);
        assert_eq!(content, "hi");
        assert!(!h.can_undo());

        // Start IME, mark "你", then commit via unmark_text -> discrete step.
        h.begin_or_update_ime(&content, None, 2..2, Selection::collapsed(2), t0);
        content.replace_range(2..2, "你");
        let marked = 2..2 + "你".len();
        h.finish_unmark(&content, Some(&marked), Selection::collapsed(marked.end), t0);
        assert_eq!(content, "hi你");
        assert!(h.can_undo());
        h.undo(&mut content).unwrap();
        assert_eq!(content, "hi");
    }

    #[test]
    fn bounded_stack_evicts_oldest_by_step_count_and_byte_budget() {
        let mut h = UndoHistory::with_limits(3, 1024);
        let mut content = String::new();
        let mut sel = Selection::collapsed(0);
        let t0 = Instant::now();

        for ch in ["1", "2", "3", "4", "5"] {
            let end = content.len();
            apply_discrete(&mut h, &mut content, &mut sel, end..end, ch, t0);
        }
        assert_eq!(content, "12345");

        // Only the last 3 steps ("5", "4", "3") are undoable.
        h.undo(&mut content).unwrap();
        assert_eq!(content, "1234");
        h.undo(&mut content).unwrap();
        assert_eq!(content, "123");
        h.undo(&mut content).unwrap();
        assert_eq!(content, "12");
        assert!(h.undo(&mut content).is_none());

        // Byte-budget bound keeps at least the newest step while evicting older large steps.
        let mut hb = UndoHistory::with_limits(100, 10);
        let mut big = String::new();
        let mut bsel = Selection::collapsed(0);
        apply_discrete(&mut hb, &mut big, &mut bsel, 0..0, "12345678", t0);
        apply_discrete(&mut hb, &mut big, &mut bsel, 8..8, "abcdefgh", t0);
        assert_eq!(big, "12345678abcdefgh");
        hb.undo(&mut big).unwrap();
        assert_eq!(big, "12345678");
        assert!(!hb.can_undo(), "older entry exceeding byte budget must be evicted");
    }

    #[test]
    fn wheel_scroll_and_cursor_follow_layout_math() {
        // <= viewport: wheel does not consume scroll.
        assert_eq!(scroll_for_wheel(0.0, -20.0, 160.0, 160.0), None);
        // > viewport (e.g. 12 lines = 240px, viewport 8 lines = 160px, max = 80px).
        assert_eq!(scroll_for_wheel(0.0, -30.0, 240.0, 160.0), Some(30.0));
        assert_eq!(scroll_for_wheel(30.0, -100.0, 240.0, 160.0), Some(80.0));
        // Already at bottom, scrolling down further does not consume.
        assert_eq!(scroll_for_wheel(80.0, -20.0, 240.0, 160.0), None);
        // Scrolling back up (positive delta_y).
        assert_eq!(scroll_for_wheel(80.0, 25.0, 240.0, 160.0), Some(55.0));

        // Layout preserves manual scroll when follow_cursor is false, even if cursor is off-screen.
        assert_eq!(scroll_for_layout(60.0, false, 0.0, 20.0, 240.0, 160.0), 60.0);
        // Still clamps if content shrank.
        assert_eq!(scroll_for_layout(60.0, false, 0.0, 20.0, 180.0, 160.0), 20.0);
        // When follow_cursor is true, brings cursor back into view.
        assert_eq!(scroll_for_layout(60.0, true, 0.0, 20.0, 240.0, 160.0), 0.0);
        assert_eq!(
            scroll_for_layout(0.0, true, 200.0, 20.0, 240.0, 160.0),
            60.0
        );
    }

    #[test]
    fn programmatic_full_replacement_preserves_prior_undo_history() {
        let mut h = UndoHistory::new();
        let mut content = String::new();
        let mut sel = Selection::collapsed(0);
        let t0 = Instant::now();

        // User types a prompt and starts an `@` path trigger.
        for ch in ["s", "e", "e", " ", "@", "s", "r", "c"] {
            apply_typing(&mut h, &mut content, &mut sel, ch, t0);
        }
        assert_eq!(content, "see @src");

        // Accepting a completion replaces the whole buffer as one discrete step.
        let end = content.len();
        apply_discrete(&mut h, &mut content, &mut sel, 0..end, "see @src/main.rs ", t0);
        assert_eq!(content, "see @src/main.rs ");

        // Prepending a group reply tag or slash prefill is another discrete step.
        let end = content.len();
        apply_discrete(
            &mut h,
            &mut content,
            &mut sel,
            0..end,
            "@alice see @src/main.rs ",
            t0,
        );
        assert_eq!(content, "@alice see @src/main.rs ");

        // ⌘Z undoes the reply tag, then the completion, then the original typed run.
        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "see @src/main.rs ");
        assert_eq!(sel, Selection::collapsed("see @src/main.rs ".len()));

        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "see @src");
        assert_eq!(sel, Selection::collapsed("see @src".len()));

        sel = h.undo(&mut content).unwrap();
        assert_eq!(content, "");
        assert_eq!(sel, Selection::collapsed(0));

        // ⇧⌘Z replays back through the completion and reply tag.
        h.redo(&mut content).unwrap();
        assert_eq!(content, "see @src");
        h.redo(&mut content).unwrap();
        assert_eq!(content, "see @src/main.rs ");
        h.redo(&mut content).unwrap();
        assert_eq!(content, "@alice see @src/main.rs ");
    }
}
