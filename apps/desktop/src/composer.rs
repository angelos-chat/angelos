//! A multi-line composer. GPUI ships no text field (Zed uses its own `editor` crate), so this
//! grows GPUI's single-line `examples/input.rs` into a wrapping, multi-line one.
//!
//! IME and dead keys come through [`EntityInputHandler`]: macOS calls `setMarkedText` for the
//! pending accent ("˜") and `insertText` for the final letter ("ã"). With `HERMES_SPIKE_IME_LOG=1`
//! every such call is printed to stderr; the last few also show under the composer.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render, ScrollEvent,
    SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::composer_history::{
    EditKind, Selection, UndoHistory, scroll_for_layout, scroll_for_wheel,
};

pub static IME_TRACE: AtomicBool = AtomicBool::new(false);

const MAX_LINES: usize = 8;

actions!(
    composer,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        MoveToStart,
        MoveToEnd,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Newline,
        Submit,
        Paste,
        Copy,
        Cut,
        Undo,
        Redo,
        ShowCharacterPalette,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let c = Some("Composer");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("cmd-left", Home, c),
        KeyBinding::new("cmd-right", End, c),
        KeyBinding::new("shift-cmd-left", SelectHome, c),
        KeyBinding::new("shift-cmd-right", SelectEnd, c),
        KeyBinding::new("cmd-up", MoveToStart, c),
        KeyBinding::new("cmd-down", MoveToEnd, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("shift-cmd-z", Redo, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
    ]);
}

pub enum ComposerEvent {
    Submit(String),
}

pub struct Composer {
    focus_handle: FocusHandle,
    pub content: String,
    /// Monotonic counter incremented strictly when `content` is mutated (never on cursor movement,
    /// focus clicks, selection changes, or scrolling) so observers can distinguish actual text
    /// edits from selection/click notifications (Codex 3).
    pub(crate) content_revision: u64,
    placeholder: SharedString,
    pub(crate) submit_enabled: bool,
    pub(crate) read_only: bool,
    pub(crate) allow_empty_submit: bool,
    /// Drawn without its own box: the message composer sits inside a card that has one.
    pub(crate) bare: bool,
    /// Masks displayed characters, disables IME logging/undo/a11y value, and zeroizes on clear/drop.
    pub(crate) sensitive: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    layout: Option<Layout>,
    is_selecting: bool,
    scroll_y: Pixels,
    follow_cursor: bool,
    goal_x: Option<Pixels>,
    history: UndoHistory,
    /// The last few input-handler calls, newest last.
    pub ime_log: VecDeque<String>,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Drop for Composer {
    fn drop(&mut self) {
        self.history.clear();
        if self.sensitive {
            use zeroize::Zeroize;
            self.content.zeroize();
        }
    }
}

impl Focusable for Composer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// One logical line (text between newlines), shaped and wrapped to the composer's width.
struct Line {
    start: usize,
    top: Pixels,
    wrapped: WrappedLine,
}

impl Line {
    fn rows(&self) -> usize {
        self.wrapped.wrap_boundaries().len() + 1
    }
    /// Byte offsets (within the line) where each visual row starts.
    fn row_starts(&self) -> Vec<usize> {
        let mut starts = vec![0];
        for b in self.wrapped.wrap_boundaries() {
            starts.push(self.wrapped.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index);
        }
        starts
    }
    fn end(&self) -> usize {
        self.start + self.wrapped.len()
    }
}

/// What the last paint laid out, for hit testing, wheel scrolling and IME geometry.
struct Layout {
    lines: Vec<Line>,
    line_height: Pixels,
    /// Window position of the text's top-left corner, scroll applied.
    origin: Point<Pixels>,
    content_height: Pixels,
    viewport_height: Pixels,
    is_placeholder: bool,
}

fn line_for_offset(lines: &[Line], offset: usize) -> usize {
    match lines.binary_search_by(|l| l.start.cmp(&offset)) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    }
}

/// Position of `offset` relative to the text origin.
fn position_of(lines: &[Line], line_height: Pixels, offset: usize) -> Point<Pixels> {
    if lines.is_empty() {
        return point(px(0.), px(0.));
    }
    let li = line_for_offset(lines, offset);
    let line = &lines[li];
    let local = offset.saturating_sub(line.start).min(line.wrapped.len());
    let starts = line.row_starts();
    let r = starts.iter().rposition(|s| *s <= local).unwrap_or(0);
    let ul = &line.wrapped.unwrapped_layout;
    let x = ul.x_for_index(local) - ul.x_for_index(starts[r]);
    point(x, line.top + line_height * r as f32)
}

/// Byte offset closest to `p` (relative to the text origin).
fn offset_at(lines: &[Line], line_height: Pixels, p: Point<Pixels>) -> usize {
    let Some(last) = lines.last() else { return 0 };
    if p.y < px(0.) {
        return 0;
    }
    let line = lines
        .iter()
        .find(|l| p.y < l.top + line_height * l.rows() as f32)
        .unwrap_or(last);
    let starts = line.row_starts();
    let r = (((p.y - line.top).max(px(0.)) / line_height) as usize).min(starts.len() - 1);
    let row_start = starts[r];
    let row_end = starts.get(r + 1).copied().unwrap_or(line.wrapped.len());
    let ul = &line.wrapped.unwrapped_layout;
    let x = p.x.max(px(0.)) + ul.x_for_index(row_start);
    line.start + ul.closest_index_for_x(x).clamp(row_start, row_end)
}

impl Composer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: String::new(),
            content_revision: 0,
            placeholder: "Message… (Enter sends, Shift-Enter adds a line; try ~ then a)".into(),
            submit_enabled: true,
            read_only: false,
            allow_empty_submit: false,
            bare: false,
            sensitive: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            layout: None,
            is_selecting: false,
            scroll_y: px(0.),
            follow_cursor: true,
            goal_x: None,
            history: UndoHistory::new(),
            ime_log: VecDeque::new(),
        }
    }

    pub fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = text.into();
    }

    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            if read_only { self.marked_range = None; }
            cx.notify();
        }
    }

    fn log(&mut self, entry: String) {
        if self.sensitive {
            return;
        }
        if IME_TRACE.load(Ordering::Relaxed) {
            eprintln!("[ime] {entry}");
        }
        if self.ime_log.len() == 8 {
            self.ime_log.pop_front();
        }
        self.ime_log.push_back(entry);
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_draft(String::new(), cx);
        window.notify_text_input_changed(&self.focus_handle);
    }

    pub fn restore_draft(&mut self, text: String, cx: &mut Context<Self>) {
        self.history.clear();
        let changed = self.content != text;
        if self.sensitive {
            use zeroize::Zeroize;
            self.content.zeroize();
        }
        let end = text.len();
        self.content = text;
        if changed {
            self.content_revision = self.content_revision.wrapping_add(1);
        }
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_y = px(0.);
        self.follow_cursor = true;
        self.goal_x = None;
        cx.notify();
    }

    /// Replaces the entire text as a single discrete undoable edit (used for `/` or `@`
    /// completions, slash prefills, and group reply tags so ⌘Z reverts them and keeps prior
    /// undo history).
    pub fn replace_all_undoable(
        &mut self,
        text: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.content == text && self.marked_range.is_none() {
            return;
        }
        let before = self.current_selection();
        let range = 0..self.content.len();
        self.apply_edit_inner(range, &text, EditKind::Discrete, before, window, cx);
    }

    pub fn marked_text(&self) -> Option<String> {
        self.marked_range
            .clone()
            .map(|r| self.content[r].to_string())
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn content_to_display(&self, offset: usize) -> usize {
        crate::text_mask::content_to_display_offset(&self.content, self.sensitive, offset)
    }

    fn display_to_content(&self, offset: usize) -> usize {
        crate::text_mask::display_to_content_offset(&self.content, self.sensitive, offset)
    }

    fn current_selection(&self) -> Selection {
        Selection {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        }
    }

    fn apply_edit(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        kind: EditKind,
        selection_before: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only { return; }
        self.apply_edit_inner(range, new_text, kind, selection_before, Some(window), cx);
    }

    fn apply_edit_inner(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        kind: EditKind,
        selection_before: Selection,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let current_marked = self.marked_range.clone();
        let next_offset = range.start + new_text.len();
        let selection_after = Selection::collapsed(next_offset);
        if !self.sensitive {
            self.history.record_edit(
                &self.content,
                current_marked.as_ref(),
                range.clone(),
                new_text,
                selection_before,
                selection_after,
                kind,
                Instant::now(),
            );
        } else {
            self.history.clear();
        }
        let changed = !range.is_empty() || !new_text.is_empty();
        self.content.replace_range(range, new_text);
        if changed {
            self.content_revision = self.content_revision.wrapping_add(1);
        }
        self.selected_range = next_offset..next_offset;
        self.selection_reversed = false;
        self.marked_range.take();
        self.goal_x = None;
        self.follow_cursor = true;
        if let Some(window) = window {
            window.notify_text_input_changed(&self.focus_handle);
        }
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = crate::text_mask::clamp_char_boundary(&self.content, offset);
        self.history.break_coalescing();
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.follow_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = crate::text_mask::clamp_char_boundary(&self.content, offset);
        self.history.break_coalescing();
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.follow_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        let mut last = 0;
        for (i, w) in self.content.split_word_bound_indices() {
            if i >= offset {
                break;
            }
            if !w.trim().is_empty() {
                last = i;
            }
        }
        last
    }

    fn next_word(&self, offset: usize) -> usize {
        for (i, w) in self.content.split_word_bound_indices() {
            let end = i + w.len();
            if end > offset && !w.trim().is_empty() {
                return end;
            }
        }
        self.content.len()
    }

    fn line_start(&self, offset: usize) -> usize {
        self.content[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.content[offset..]
            .find('\n')
            .map_or(self.content.len(), |i| offset + i)
    }

    /// The offset one visual row above (`rows < 0`) or below the cursor, keeping the column.
    fn vertical(&mut self, rows: f32) -> usize {
        let offset = self.cursor_offset();
        let display_offset = self.content_to_display(offset);
        let Some(layout) = self.layout.as_ref().filter(|l| !l.is_placeholder) else {
            return offset;
        };
        let lh = layout.line_height;
        let pos = position_of(&layout.lines, lh, display_offset);
        let x = *self.goal_x.get_or_insert(pos.x);
        let y = pos.y + lh * rows + lh / 2.;
        let height: Pixels = layout
            .lines
            .last()
            .map_or(px(0.), |l| l.top + lh * l.rows() as f32);
        if y < px(0.) {
            0
        } else if y > height {
            self.content.len()
        } else {
            let display_ix = offset_at(&layout.lines, lh, point(x, y));
            self.display_to_content(display_ix)
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }
    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }
    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        let o = self.vertical(-1.);
        self.move_to(o, window, cx);
    }
    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let o = self.vertical(1.);
        self.move_to(o, window, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }
    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }
    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        let o = self.vertical(-1.);
        self.select_to(o, window, cx);
    }
    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        let o = self.vertical(1.);
        self.select_to(o, window, cx);
    }
    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }
    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.line_start(self.cursor_offset()), window, cx);
    }
    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.line_end(self.cursor_offset()), window, cx);
    }
    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_start(self.cursor_offset()), window, cx);
    }
    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_end(self.cursor_offset()), window, cx);
    }
    fn move_to_start(&mut self, _: &MoveToStart, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }
    fn move_to_end(&mut self, _: &MoveToEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }
    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_word(self.cursor_offset()), window, cx);
    }
    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_word(self.cursor_offset()), window, cx);
    }
    fn select_word_left(
        &mut self,
        _: &SelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.previous_word(self.cursor_offset()), window, cx);
    }
    fn select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.next_word(self.cursor_offset()), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current_selection();
        let range = if let Some(marked) = self.marked_range.clone() {
            marked
        } else if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let prev = self.previous_boundary(cursor);
            if cursor == prev {
                return;
            }
            prev..cursor
        } else {
            self.selected_range.clone()
        };
        self.apply_edit(range, "", EditKind::Discrete, before, window, cx)
    }
    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current_selection();
        let range = if let Some(marked) = self.marked_range.clone() {
            marked
        } else if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let next = self.next_boundary(cursor);
            if cursor == next {
                return;
            }
            cursor..next
        } else {
            self.selected_range.clone()
        };
        self.apply_edit(range, "", EditKind::Discrete, before, window, cx)
    }
    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.current_selection();
        let range = if let Some(marked) = self.marked_range.clone() {
            marked
        } else if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let prev = self.previous_word(cursor);
            if cursor == prev {
                return;
            }
            prev..cursor
        } else {
            self.selected_range.clone()
        };
        self.apply_edit(range, "", EditKind::Discrete, before, window, cx)
    }
    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.current_selection();
        let range = if let Some(marked) = self.marked_range.clone() {
            marked
        } else if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let start = self.line_start(cursor);
            if cursor == start {
                return;
            }
            start..cursor
        } else {
            self.selected_range.clone()
        };
        self.apply_edit(range, "", EditKind::Discrete, before, window, cx)
    }
    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current_selection();
        let range = self
            .marked_range
            .clone()
            .unwrap_or_else(|| self.selected_range.clone());
        self.apply_edit(range, "\n", EditKind::Discrete, before, window, cx)
    }
    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_current(window, cx);
    }

    pub fn submit_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.submit_enabled || self.read_only {
            return;
        }
        let text = self.content.trim().to_string();
        if text.is_empty() && !self.allow_empty_submit {
            return;
        }
        cx.emit(ComposerEvent::Submit(text));
        self.clear(window, cx);
    }
    pub fn paste_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current_selection();
        let range = self
            .marked_range
            .clone()
            .unwrap_or_else(|| self.selected_range.clone());
        self.apply_edit(range, text, EditKind::Discrete, before, window, cx);
    }
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, window, cx);
        }
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            // Nothing selected here: the window copies the selected chat text.
            cx.propagate();
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.read_only && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            let before = self.current_selection();
            let range = self.selected_range.clone();
            self.apply_edit(range, "", EditKind::Discrete, before, window, cx)
        }
    }
    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only { return; }
        if self.sensitive {
            self.history.clear();
            return;
        }
        if self.marked_range.is_some() {
            self.unmark_text(window, cx);
        }
        let Some(selection) = self.history.undo(&mut self.content) else {
            return;
        };
        self.content_revision = self.content_revision.wrapping_add(1);
        let start = crate::text_mask::clamp_char_boundary(&self.content, selection.range.start);
        let end = crate::text_mask::clamp_char_boundary(&self.content, selection.range.end);
        self.selected_range = start.min(end)..start.max(end);
        self.selection_reversed = selection.reversed && !self.selected_range.is_empty();
        self.marked_range = None;
        self.goal_x = None;
        self.follow_cursor = true;
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }
    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only { return; }
        if self.sensitive {
            self.history.clear();
            return;
        }
        if self.marked_range.is_some() {
            self.unmark_text(window, cx);
        }
        let Some(selection) = self.history.redo(&mut self.content) else {
            return;
        };
        self.content_revision = self.content_revision.wrapping_add(1);
        let start = crate::text_mask::clamp_char_boundary(&self.content, selection.range.start);
        let end = crate::text_mask::clamp_char_boundary(&self.content, selection.range.end);
        self.selected_range = start.min(end)..start.max(end);
        self.selection_reversed = selection.reversed && !self.selected_range.is_empty();
        self.marked_range = None;
        self.goal_x = None;
        self.follow_cursor = true;
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }
    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if !self.read_only { window.show_character_palette(); }
    }

    /// A right press: the word under it (unless already selected) and what can be done.
    fn on_right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let index = self.index_for_mouse_position(event.position);
        if !self.selected_range.contains(&index) {
            let word = self
                .content
                .split_word_bound_indices()
                .map(|(start, word)| start..start + word.len())
                .find(|range| range.contains(&index))
                .filter(|range| !self.content[range.clone()].trim().is_empty());
            match word {
                Some(range) => {
                    self.move_to(range.start, window, cx);
                    self.select_to(range.end, window, cx);
                }
                None => self.move_to(index, window, cx),
            }
        }
        let selected = !self.selected_range.is_empty();
        let can_paste = cx.read_from_clipboard().is_some();
        // The rows act on whichever field is focused: this one.
        let act = |action: Box<dyn gpui::Action>| {
            move |window: &mut Window, cx: &mut gpui::App| {
                window.dispatch_action(action.boxed_clone(), cx)
            }
        };
        crate::theme::open_menu(
            event.position,
            vec![
                crate::theme::entry("scissors", "Cut", act(Box::new(Cut)))
                    .enabled(selected && !self.read_only),
                crate::theme::entry("copy", "Copy", act(Box::new(Copy))).enabled(selected),
                crate::theme::entry("clipboard-paste", "Paste", act(Box::new(Paste)))
                    .enabled(can_paste && !self.read_only),
                crate::theme::entry("text-select", "Select All", act(Box::new(SelectAll)))
                    .enabled(!self.content.is_empty()),
            ],
            window,
            cx,
        );
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        match self.layout.as_ref() {
            Some(l) if !l.is_placeholder => {
                let display_ix = offset_at(&l.lines, l.line_height, position - l.origin);
                self.display_to_content(display_ix)
            }
            _ => 0,
        }
    }
    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.is_selecting = true;
        self.goal_x = None;
        let ix = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(ix, window, cx);
        } else {
            self.move_to(ix, window, cx)
        }
    }
    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }
    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }
    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let delta = event.delta.pixel_delta(layout.line_height);
        if let Some(next) = scroll_for_wheel(
            f32::from(self.scroll_y),
            f32::from(delta.y),
            f32::from(layout.content_height),
            f32::from(layout.viewport_height),
        ) {
            self.scroll_y = px(next);
            self.follow_cursor = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }
    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }
    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }
    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    /// Text, runs and whether it is the placeholder, as the element should shape them.
    fn display(&self, window: &Window) -> (SharedString, Vec<TextRun>, bool) {
        let style = window.text_style();
        let (text, color, placeholder) = if self.content.is_empty() {
            (self.placeholder.clone(), crate::theme::faint().into(), true)
        } else if self.sensitive {
            (
                SharedString::from(crate::text_mask::mask_text(&self.content)),
                style.color,
                false,
            )
        } else {
            (SharedString::from(self.content.clone()), style.color, false)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match self.marked_range.as_ref().filter(|_| !placeholder) {
            Some(marked) => {
                let start = self.content_to_display(marked.start).min(text.len());
                let end = self.content_to_display(marked.end).clamp(start, text.len());
                [
                    TextRun {
                        len: start,
                        ..run.clone()
                    },
                    TextRun {
                        len: end - start,
                        underline: Some(UnderlineStyle {
                            color: Some(run.color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..run.clone()
                    },
                    TextRun {
                        len: text.len() - end,
                        ..run
                    },
                ]
                .into_iter()
                .filter(|r| r.len > 0)
                .collect()
            }
            None => vec![run],
        };
        (text, runs, placeholder)
    }
}

impl EntityInputHandler for Composer {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.history.break_coalescing();
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        self.follow_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.log("unmark".into());
        let marked = self.marked_range.take();
        if !self.sensitive {
            let after = self.current_selection();
            self.history
                .finish_unmark(&self.content, marked.as_ref(), after, Instant::now());
        } else {
            self.history.clear();
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only { return; }
        let before = self.current_selection();
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if !new_text.is_empty() || self.marked_range.is_some() {
            self.log(format!(
                "insert {new_text:?} over {:?}",
                &self.content[range.clone()]
            ));
        }
        let kind = if range_utf16.is_some()
            || self.marked_range.is_some()
            || !range.is_empty()
            || new_text.is_empty()
            || new_text.contains('\n')
        {
            EditKind::Discrete
        } else {
            EditKind::Typing
        };
        self.apply_edit(range, new_text, kind, before, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only { return; }
        let before = self.current_selection();
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.log(format!("mark {new_text:?}"));
        let now = Instant::now();
        if !self.sensitive {
            self.history.begin_or_update_ime(
                &self.content,
                self.marked_range.as_ref(),
                range.clone(),
                before,
                now,
            );
        } else {
            self.history.clear();
        }
        let changed = !range.is_empty() || !new_text.is_empty();
        self.content.replace_range(range.clone(), new_text);
        if changed {
            self.content_revision = self.content_revision.wrapping_add(1);
        }
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.follow_cursor = true;
        if !self.sensitive && self.marked_range.is_none() {
            let after = self.current_selection();
            self.history.finish_empty_ime(after, now);
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let lh = layout.line_height;
        let (start, end) = if layout.is_placeholder {
            (point(px(0.), px(0.)), point(px(0.), px(0.)))
        } else {
            let start_ix = self.content_to_display(range.start);
            let end_ix = self.content_to_display(range.end);
            (
                position_of(&layout.lines, lh, start_ix),
                position_of(&layout.lines, lh, end_ix),
            )
        };
        let width = if end.y == start.y {
            (end.x - start.x).max(px(1.))
        } else {
            px(1.)
        };
        Some(Bounds::new(layout.origin + start, size(width, lh)))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        if layout.is_placeholder {
            return Some(0);
        }
        let display_offset = offset_at(&layout.lines, layout.line_height, point - layout.origin);
        let offset = self.display_to_content(display_offset);
        Some(self.offset_to_utf16(offset))
    }
}

struct ComposerElement {
    input: Entity<Composer>,
}

struct Prepaint {
    lines: Vec<Line>,
    line_height: Pixels,
    origin: Point<Pixels>,
    content_height: Pixels,
    viewport_height: Pixels,
    is_placeholder: bool,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    scrollbar: Option<PaintQuad>,
}

fn shape(
    text: &SharedString,
    runs: &[TextRun],
    font_size: Pixels,
    line_height: Pixels,
    width: Pixels,
    window: &Window,
) -> Vec<Line> {
    let wrapped = window
        .text_system()
        .shape_text(text.clone(), font_size, runs, Some(width), None)
        .unwrap_or_default();
    let mut start = 0;
    let mut top = px(0.);
    wrapped
        .into_iter()
        .map(|w| {
            let line = Line {
                start,
                top,
                wrapped: w,
            };
            start = line.end() + 1; // skip the newline
            top += line_height * line.rows() as f32;
            line
        })
        .collect()
}

impl Element for ComposerElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (text, runs, _) = self.input.read(cx).display(window);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        // Measured in the same layout pass as the rest of the window, from the width it gets
        // now, so a new wrapped line never shows a frame late.
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(10_000.),
            });
            let lines = shape(&text, &runs, font_size, line_height, width, window);
            let rows: usize = lines.iter().map(Line::rows).sum();
            size(width, line_height * rows.clamp(1, MAX_LINES) as f32)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let (text, runs, is_placeholder) = input.display(window);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let lh = window.line_height();
        let lines = shape(&text, &runs, font_size, lh, bounds.size.width, window);
        let total = lines.last().map_or(lh, |l| l.top + lh * l.rows() as f32);

        let cursor_offset = if is_placeholder {
            0
        } else {
            input.content_to_display(input.cursor_offset())
        };
        let cursor_pos = position_of(&lines, lh, cursor_offset);
        // Keep the cursor's row in view when following cursor, or preserve manual wheel scroll.
        let scroll_y = px(scroll_for_layout(
            f32::from(input.scroll_y),
            input.follow_cursor,
            f32::from(cursor_pos.y),
            f32::from(lh),
            f32::from(total),
            f32::from(bounds.size.height),
        ));
        let origin = bounds.origin - point(px(0.), scroll_y);
        let scrollbar = if total > bounds.size.height && bounds.size.height > px(0.) {
            let view_h = f32::from(bounds.size.height);
            let total_h = f32::from(total);
            let thumb_h = (view_h * (view_h / total_h)).clamp(16., view_h);
            let max_scroll = (total_h - view_h).max(1.);
            let track = (view_h - thumb_h).max(0.);
            let thumb_y = track * (f32::from(scroll_y) / max_scroll);
            Some(fill(
                Bounds::new(
                    point(bounds.right() - px(3.), bounds.top() + px(thumb_y)),
                    size(px(3.), px(thumb_h)),
                ),
                crate::theme::border(),
            ))
        } else {
            None
        };

        let selected = input.content_to_display(input.selected_range.start)
            ..input.content_to_display(input.selected_range.end);
        let mut selections = Vec::new();
        if !selected.is_empty() && !is_placeholder {
            for line in &lines {
                if line.end() < selected.start || line.start > selected.end {
                    continue;
                }
                let starts = line.row_starts();
                let ul = &line.wrapped.unwrapped_layout;
                for (r, row_start) in starts.iter().enumerate() {
                    let row_end = starts.get(r + 1).copied().unwrap_or(line.wrapped.len());
                    let (abs_start, abs_end) = (line.start + row_start, line.start + row_end);
                    if selected.end < abs_start || selected.start > abs_end {
                        continue;
                    }
                    let s = selected.start.max(abs_start) - line.start;
                    let e = selected.end.min(abs_end) - line.start;
                    let x0 = ul.x_for_index(s) - ul.x_for_index(*row_start);
                    let mut x1 = ul.x_for_index(e) - ul.x_for_index(*row_start);
                    if selected.end > abs_end {
                        x1 += px(4.); // show that the newline is selected too
                    }
                    let top = origin.y + line.top + lh * r as f32;
                    selections.push(fill(
                        Bounds::from_corners(
                            point(origin.x + x0, top),
                            point(origin.x + x1, top + lh),
                        ),
                        crate::theme::selection(),
                    ));
                }
            }
        }
        let cursor = selected.is_empty().then(|| {
            fill(
                Bounds::new(origin + cursor_pos, size(px(1.5), lh)),
                crate::theme::accent(),
            )
        });

        self.input.update(cx, |input, _| input.scroll_y = scroll_y);
        Prepaint {
            lines,
            line_height: lh,
            origin,
            content_height: total,
            viewport_height: bounds.size.height,
            is_placeholder,
            cursor,
            selections,
            scrollbar,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, read_only) = {
            let input = self.input.read(cx);
            (input.focus_handle.clone(), input.read_only)
        };
        if !read_only {
            window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        }
        let lh = prepaint.line_height;
        let origin = prepaint.origin;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in prepaint.selections.drain(..) {
                window.paint_quad(quad);
            }
            for line in &prepaint.lines {
                line.wrapped
                    .paint(
                        origin + point(px(0.), line.top),
                        lh,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }
            if !read_only
                && focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
            if let Some(scrollbar) = prepaint.scrollbar.take() {
                window.paint_quad(scrollbar);
            }
        });
        let lines = std::mem::take(&mut prepaint.lines);
        let is_placeholder = prepaint.is_placeholder;
        let content_height = prepaint.content_height;
        let viewport_height = prepaint.viewport_height;
        self.input.update(cx, |input, _| {
            input.layout = Some(Layout {
                lines,
                line_height: lh,
                origin,
                content_height,
                viewport_height,
                is_placeholder,
            });
        });
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        div()
            .id("composer")
            .key_context("Composer")
            .track_focus(&self.focus_handle)
            .role(gpui::Role::TextInput)
            .aria_label(self.placeholder.clone())
            .aria_placeholder(self.placeholder.clone())
            .when(!self.sensitive && !self.content.is_empty(), |input| {
                input.aria_value(self.content.clone())
            })
            .cursor(if self.read_only { CursorStyle::Arrow } else { CursorStyle::IBeam })
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::move_to_start))
            .on_action(cx.listener(Self::move_to_end))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::show_character_palette))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll))
            .w_full()
            .when_else(
                self.bare,
                |input| input.px_1(),
                |input| {
                    input
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if focused && !self.read_only {
                            crate::theme::accent()
                        } else {
                            crate::theme::border()
                        })
                        .bg(crate::theme::surface())
                },
            )
            .when(self.read_only, |input| input.opacity(0.6))
            .text_size(px(14.))
            .line_height(px(21.))
            .text_color(crate::theme::text())
            .child(ComposerElement { input: cx.entity() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn undo_redo_covers_typing_paste_delete_ime_and_skips_sensitive_fields(
        cx: &mut TestAppContext,
    ) {
        let (view, window_cx) = cx.add_window_view(|_window, cx| Composer::new(cx));

        window_cx.update(|window, cx| {
            view.update(cx, |composer, cx| {
                // Coalesced typing run.
                composer.replace_text_in_range(None, "h", window, cx);
                composer.replace_text_in_range(None, "i", window, cx);
                assert_eq!(composer.content, "hi");

                // Discrete paste.
                cx.write_to_clipboard(ClipboardItem::new_string(" there".into()));
                composer.paste(&Paste, window, cx);
                assert_eq!(composer.content, "hi there");

                // Discrete backspace.
                composer.backspace(&Backspace, window, cx);
                assert_eq!(composer.content, "hi ther");

                // Discrete IME dead-key mark + commit.
                composer.replace_and_mark_text_in_range(None, "˜", None, window, cx);
                assert_eq!(composer.content, "hi ther˜");
                composer.replace_text_in_range(None, "ã", window, cx);
                assert_eq!(composer.content, "hi therã");

                // Undo steps: IME commit -> backspace -> paste -> typing run.
                composer.undo(&Undo, window, cx);
                assert_eq!(composer.content, "hi ther");
                composer.undo(&Undo, window, cx);
                assert_eq!(composer.content, "hi there");
                composer.undo(&Undo, window, cx);
                assert_eq!(composer.content, "hi");
                composer.undo(&Undo, window, cx);
                assert_eq!(composer.content, "");

                // Redo replays back through IME commit.
                composer.redo(&Redo, window, cx);
                assert_eq!(composer.content, "hi");
                composer.redo(&Redo, window, cx);
                assert_eq!(composer.content, "hi there");
                composer.redo(&Redo, window, cx);
                assert_eq!(composer.content, "hi ther");
                composer.redo(&Redo, window, cx);
                assert_eq!(composer.content, "hi therã");
            });
        });

        // Sensitive fields never store or replay undo history.
        let (secret, secret_window_cx) = cx.add_window_view(|_window, cx| {
            let mut c = Composer::new(cx);
            c.sensitive = true;
            c
        });
        secret_window_cx.update(|window, cx| {
            secret.update(cx, |composer, cx| {
                composer.replace_text_in_range(None, "top-secret", window, cx);
                assert_eq!(composer.content, "top-secret");
                assert!(!composer.history.can_undo());
                composer.undo(&Undo, window, cx);
                assert_eq!(composer.content, "top-secret");
            });
        });
    }
}
