//! Selectable chat text. GPUI has none of its own: each block of text paints its part of one
//! window-wide selection, so a drag runs across paragraphs and messages. ⌘C copies it; a click
//! without a drag follows a link; double and triple clicks take a word or the block.
//!
//! A selection stays within one scope (a chat's transcript, a group room), so the two panes of a
//! split view never mix. Blocks remember their text as they are drawn, which covers what the
//! drag passed even after it scrolls out of sight.

use std::{
    collections::BTreeMap,
    ops::Range,
    time::{Duration, Instant},
};

use gpui::{
    App, BorderStyle, Bounds, ClipboardItem, CursorStyle, DispatchPhase, Element, ElementId,
    GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, InspectorElementId, IntoElement,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    SharedString, StyledText, TextLayout, Window, div, point, prelude::*, px, quad, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme;

/// Where a block sits: its row in the list, then its place in the row.
pub type BlockKey = (usize, usize);

#[derive(Clone)]
pub struct At {
    pub scope: SharedString,
    pub block: BlockKey,
}

struct Selection {
    scope: SharedString,
    anchor: (BlockKey, usize),
    head: (BlockKey, usize),
    dragging: bool,
    texts: BTreeMap<BlockKey, SharedString>,
}

const FADE_OUT: Duration = Duration::from_millis(220);

#[derive(Default)]
struct State {
    selection: Option<Selection>,
    /// Previous selection fading out after copy or dismissal.
    fading: Option<(Selection, Instant)>,
    /// A block took the press now being handled, so the window must not clear it.
    claimed: bool,
}

impl gpui::Global for State {}

/// The window's own handler for a press: anywhere that is not selectable text fades out the
/// selection.
pub fn pressed_elsewhere(window: &mut Window, cx: &mut App) {
    let claimed = {
        let state = cx.default_global::<State>();
        std::mem::take(&mut state.claimed)
    };
    if !claimed {
        fade_out(window, cx);
    }
}

/// Fades out the active selection cleanly (used on copy or click elsewhere).
pub fn fade_out(window: &mut Window, cx: &mut App) {
    let reduce = theme::reduce_motion();
    let state = cx.default_global::<State>();
    let Some(selection) = state.selection.take() else {
        return;
    };
    if !reduce {
        state.fading = Some((selection, Instant::now()));
    }
    window.refresh();
}

pub fn clear(cx: &mut App) {
    let state = cx.default_global::<State>();
    state.selection = None;
    state.fading = None;
}

/// The selected words, in reading order.
pub fn selected_text(cx: &mut App) -> Option<String> {
    let selection = cx.default_global::<State>().selection.as_ref()?;
    let (start, end) = ordered(selection);
    let mut out = String::new();
    let mut row = None;
    for (&block, text) in selection.texts.range(start.0..=end.0) {
        let from = if block == start.0 { start.1 } else { 0 };
        let to = if block == end.0 { end.1 } else { text.len() };
        let Some(piece) = text.get(from..to.max(from)) else {
            continue;
        };
        if let Some(previous) = row {
            out.push_str(if previous == block.0 { "\n" } else { "\n\n" });
        }
        row = Some(block.0);
        out.push_str(piece);
    }
    (!out.is_empty()).then_some(out)
}

fn ordered(selection: &Selection) -> ((BlockKey, usize), (BlockKey, usize)) {
    if selection.anchor <= selection.head {
        (selection.anchor, selection.head)
    } else {
        (selection.head, selection.anchor)
    }
}

/// The part of a block the selection covers.
fn covered(selection: &Selection, block: BlockKey, length: usize) -> Option<Range<usize>> {
    let (start, end) = ordered(selection);
    if block < start.0 || block > end.0 {
        return None;
    }
    let from = if block == start.0 { start.1 } else { 0 };
    let to = if block == end.0 { end.1 } else { length };
    (from < to).then_some(from..to.min(length))
}

/// The word around a byte index.
fn word_at(text: &str, index: usize) -> Range<usize> {
    text.split_word_bound_indices()
        .map(|(start, word)| start..start + word.len())
        .find(|range| range.contains(&index))
        .unwrap_or(index..index)
}

fn index_at(layout: &TextLayout, position: Point<Pixels>, text: &str) -> usize {
    let mut index = layout
        .index_for_position(position)
        .unwrap_or_else(|nearest| nearest)
        .min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Selects part of one block, which a drag may then extend.
fn select(cx: &mut App, at: &At, words: &SharedString, range: Range<usize>, dragging: bool) {
    let state = cx.default_global::<State>();
    state.fading = None;
    state.selection = Some(Selection {
        scope: at.scope.clone(),
        anchor: (at.block, range.start),
        head: (at.block, range.end),
        dragging,
        texts: BTreeMap::from([(at.block, words.clone())]),
    });
}

/// A block of text that can be selected.
pub struct SelectableText {
    at: At,
    text: SharedString,
    styled: StyledText,
    links: Vec<(Range<usize>, SharedString)>,
    constrain_x: bool,
    /// Inline code, set in JetBrains Mono: its highlights are laid out again with that face
    /// (`HighlightStyle` carries no font).
    code: Option<(Vec<(Range<usize>, HighlightStyle)>, Vec<Range<usize>>)>,
}

#[cfg(test)]
thread_local! {
    static RECORDED_BLOCKS: std::cell::RefCell<Option<Vec<(BlockKey, String)>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn record_rendered_blocks<R>(f: impl FnOnce() -> R) -> (R, Vec<(BlockKey, String)>) {
    RECORDED_BLOCKS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
    let result = f();
    let recorded = RECORDED_BLOCKS
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();
    (result, recorded)
}

fn wrap_accessible(inner: SelectableText) -> impl IntoElement {
    #[cfg(test)]
    RECORDED_BLOCKS.with(|slot| {
        if let Some(entries) = slot.borrow_mut().as_mut() {
            entries.push((inner.at.block, inner.text.to_string()));
        }
    });
    let id = ElementId::Name(SharedString::from(format!(
        "select:{}:{}:{}",
        inner.at.scope, inner.at.block.0, inner.at.block.1
    )));
    let value = inner.text.clone();
    div()
        .id(id)
        .role(gpui::Role::Label)
        .aria_value(value)
        .child(inner)
}

pub fn text(
    at: At,
    text: impl Into<SharedString>,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, SharedString)>,
) -> impl IntoElement {
    let text = text.into();
    wrap_accessible(SelectableText {
        styled: StyledText::new(text.clone()).with_highlights(runs),
        at,
        text,
        links,
        constrain_x: false,
        code: None,
    })
}

/// `text` with inline code in JetBrains Mono over `code`'s ranges.
pub fn text_with_code(
    at: At,
    text: impl Into<SharedString>,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    code: Vec<Range<usize>>,
    links: Vec<(Range<usize>, SharedString)>,
) -> impl IntoElement {
    let text = text.into();
    let (styled, code) = if code.is_empty() {
        (StyledText::new(text.clone()).with_highlights(runs), None)
    } else {
        (StyledText::new(text.clone()), Some((runs, code)))
    };
    wrap_accessible(SelectableText {
        styled,
        at,
        text,
        links,
        constrain_x: false,
        code,
    })
}

/// The text's runs from the style it inherits, its highlights over it, and the code ranges in
/// JetBrains Mono: what `StyledText` would build, with the one face it cannot.
pub(crate) fn runs_with_code(
    text: &str,
    base: &gpui::TextStyle,
    highlights: &[(Range<usize>, HighlightStyle)],
    code: &[Range<usize>],
) -> Vec<gpui::TextRun> {
    let styled: Vec<(Range<usize>, (Option<HighlightStyle>, bool))> = highlights
        .iter()
        .map(|(range, style)| (range.clone(), (Some(style.clone()), false)))
        .collect();
    let mono: Vec<(Range<usize>, bool)> = code.iter().map(|range| (range.clone(), true)).collect();
    let pieces = crate::motion::overlay_ranges(&styled, &mono, |under, mono| {
        (
            under.and_then(|(style, _)| style.clone()),
            mono.unwrap_or(false),
        )
    });
    let mut runs = Vec::new();
    let mut at = 0;
    let plain = |len: usize| base.to_run(len);
    for (range, (highlight, mono)) in pieces {
        let range = range.start.min(text.len())..range.end.min(text.len());
        if range.start > at {
            runs.push(plain(range.start - at));
        }
        if range.is_empty() {
            continue;
        }
        let mut style = match highlight {
            Some(highlight) => base.clone().highlight(highlight),
            None => base.clone(),
        };
        if mono {
            style.font_family = theme::FONT_MONO.into();
        }
        runs.push(style.to_run(range.len()));
        at = range.end;
    }
    if at < text.len() {
        runs.push(plain(text.len() - at));
    }
    runs
}

/// A selectable table cell whose drag hit-testing is constrained horizontally as well as vertically.
pub fn cell_text(
    at: At,
    text: impl Into<SharedString>,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, SharedString)>,
) -> impl IntoElement {
    let text = text.into();
    wrap_accessible(SelectableText {
        styled: StyledText::new(text.clone()).with_highlights(runs),
        at,
        text,
        links,
        constrain_x: true,
        code: None,
    })
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if let Some((highlights, code)) = &self.code {
            let runs = runs_with_code(&self.text, &window.text_style(), highlights, code);
            self.styled = StyledText::new(self.text.clone()).with_runs(runs);
        }
        self.styled.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.styled
            .prepaint(id, inspector, bounds, state, window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        // Remember the words and draw the highlight (or fading highlight) under them.
        let mut animate_fade = false;
        let highlight_draw = {
            let state = cx.default_global::<State>();
            if let Some(selection) = state.selection.as_mut() {
                if selection.scope == self.at.scope {
                    selection.texts.insert(self.at.block, self.text.clone());
                    covered(selection, self.at.block, self.text.len()).map(|range| (range, 1.0_f32))
                } else {
                    None
                }
            } else if let Some((fading, at)) = &state.fading {
                let elapsed = at.elapsed();
                if elapsed >= FADE_OUT {
                    state.fading = None;
                    None
                } else {
                    animate_fade = true;
                    let t = (elapsed.as_secs_f32() / FADE_OUT.as_secs_f32()).clamp(0., 1.);
                    let alpha = (1. - t).powi(2);
                    (fading.scope == self.at.scope)
                        .then(|| covered(fading, self.at.block, self.text.len()))
                        .flatten()
                        .map(|range| (range, alpha))
                }
            } else {
                None
            }
        };
        if animate_fade {
            window.request_animation_frame();
        }
        if let Some((range, alpha)) = highlight_draw {
            highlight(&layout, bounds, range, alpha, window);
        }

        let over_link = {
            let position = window.mouse_position();
            hitbox.is_hovered(window)
                && layout
                    .index_for_position(position)
                    .is_ok_and(|index| self.links.iter().any(|(r, _)| r.contains(&index)))
        };
        window.set_cursor_style(
            if over_link {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );

        let (at, words, press, layout_down) = (
            self.at.clone(),
            self.text.clone(),
            hitbox.clone(),
            layout.clone(),
        );
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !press.is_hovered(window)
            {
                return;
            }
            let index = index_at(&layout_down, event.position, &words);
            let range = match event.click_count {
                1 => index..index,
                2 => word_at(&words, index),
                _ => 0..words.len(),
            };
            cx.default_global::<State>().claimed = true;
            select(cx, &at, &words, range, event.click_count == 1);
            window.refresh();
        });

        let (at, words, layout_move, constrain_x) = (
            self.at.clone(),
            self.text.clone(),
            layout.clone(),
            self.constrain_x,
        );
        // The part of the block on screen: what a drag can reach.
        let shown = bounds.intersect(&window.content_mask().bounds);
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || !crate::palette::drag_hits_bounds(
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    f32::from(shown.left()),
                    f32::from(shown.right()),
                    f32::from(shown.top()),
                    f32::from(shown.bottom()),
                    constrain_x,
                )
            {
                return;
            }
            let state = cx.default_global::<State>();
            let Some(selection) = state
                .selection
                .as_mut()
                .filter(|s| s.dragging && s.scope == at.scope)
            else {
                return;
            };
            if event.pressed_button != Some(MouseButton::Left) {
                selection.dragging = false;
                return;
            }
            let head = (at.block, index_at(&layout_move, event.position, &words));
            if selection.head != head {
                selection.head = head;
                selection.texts.insert(at.block, words.clone());
                window.refresh();
            }
        });

        // A right press selects the word under it, unless it lands in the selection, and
        // offers what can be done with it.
        let (at, words, press, layout_menu, links) = (
            self.at.clone(),
            self.text.clone(),
            hitbox.clone(),
            layout.clone(),
            self.links.clone(),
        );
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Right
                || !press.is_hovered(window)
            {
                return;
            }
            let index = index_at(&layout_menu, event.position, &words);
            let inside = cx
                .default_global::<State>()
                .selection
                .as_ref()
                .filter(|s| s.scope == at.scope)
                .and_then(|s| covered(s, at.block, words.len()))
                .is_some_and(|range| range.contains(&index));
            if !inside {
                select(cx, &at, &words, word_at(&words, index), false);
            }
            let mut entries = Vec::new();
            if let Some(text) = selected_text(cx) {
                entries.push(theme::entry("copy", "Copy", move |window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    fade_out(window, cx);
                }));
            }
            let (block_at, block_words) = (at.clone(), words.clone());
            entries.push(theme::entry(
                "text-select",
                "Select paragraph",
                move |window, cx| {
                    let all = 0..block_words.len();
                    select(cx, &block_at, &block_words, all, false);
                    window.refresh();
                },
            ));
            if let Some((_, url)) = links.iter().find(|(range, _)| range.contains(&index)) {
                let in_chat = at.scope.starts_with("chat-") || at.scope.starts_with("markdown-preview-");
                let scope = at.scope.clone();
                match crate::preview_model::classify_markdown_link(url) {
                    Some(crate::preview_model::MarkdownLinkKind::Web(web_url)) => {
                        let (open, preview, copy) = (web_url.clone(), web_url.clone(), web_url);
                        entries.push(theme::entry("globe", "Open link", move |window, cx| {
                            crate::links::open(&open, window, cx);
                        }));
                        if in_chat {
                            entries.push(theme::entry(
                                "panel-right",
                                "Open in Preview",
                                move |window, cx| {
                                    if let Some(Some(desktop)) =
                                        window.root::<crate::window::Desktop>()
                                    {
                                        desktop.update(cx, |desktop, cx| {
                                            desktop.open_preview_from_scope(
                                                &scope,
                                                &preview,
                                                None,
                                                crate::preview_model::PreviewProvenance::Address,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ));
                        }
                        entries.push(theme::entry("copy", "Copy link", move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        }));
                    }
                    Some(crate::preview_model::MarkdownLinkKind::Preview {
                        target,
                        provenance,
                    }) => {
                        let copy = target.clone();
                        if in_chat {
                            entries.push(theme::entry(
                                "panel-right",
                                "Open in Preview",
                                move |window, cx| {
                                    if let Some(Some(desktop)) =
                                        window.root::<crate::window::Desktop>()
                                    {
                                        desktop.update(cx, |desktop, cx| {
                                            desktop.open_preview_from_scope(
                                                &scope, &target, None, provenance, cx,
                                            );
                                        });
                                    }
                                },
                            ));
                        }
                        entries.push(theme::entry("copy", "Copy path", move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        }));
                    }
                    None => {}
                }
            }
            theme::open_menu(event.position, entries, window, cx);
        });

        let (links, words, press, layout_up, click_scope) = (
            self.links.clone(),
            self.text.clone(),
            hitbox.clone(),
            layout.clone(),
            self.at.scope.clone(),
        );
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            let state = cx.default_global::<State>();
            let Some(selection) = state.selection.as_mut() else {
                return;
            };
            selection.dragging = false;
            // A press that never moved is a click.
            if selection.anchor == selection.head && press.is_hovered(window) {
                let index = index_at(&layout_up, event.position, &words);
                if let Some((_, url)) = links.iter().find(|(range, _)| range.contains(&index)) {
                    match crate::preview_model::classify_markdown_link(url) {
                        Some(crate::preview_model::MarkdownLinkKind::Web(web_url)) => {
                            if event.modifiers.platform && (click_scope.starts_with("chat-") || click_scope.starts_with("markdown-preview-")) {
                                if let Some(Some(desktop)) = window.root::<crate::window::Desktop>()
                                {
                                    desktop.update(cx, |desktop, cx| {
                                        desktop.open_preview_from_scope(
                                            &click_scope,
                                            &web_url,
                                            None,
                                            crate::preview_model::PreviewProvenance::Address,
                                            cx,
                                        );
                                    });
                                }
                            } else {
                                crate::links::open(&web_url, window, cx);
                            }
                        }
                        Some(crate::preview_model::MarkdownLinkKind::Preview {
                            target,
                            provenance,
                        }) if click_scope.starts_with("chat-") || click_scope.starts_with("markdown-preview-") => {
                            if let Some(Some(desktop)) = window.root::<crate::window::Desktop>() {
                                desktop.update(cx, |desktop, cx| {
                                    desktop.open_preview_from_scope(
                                        &click_scope,
                                        &target,
                                        None,
                                        provenance,
                                        cx,
                                    );
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        });

        self.styled
            .paint(id, inspector, bounds, layout_state, &mut (), window, cx);
    }
}

/// Paints behind the selected characters, line by line, with rounded-square corners.
fn highlight(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    range: Range<usize>,
    alpha: f32,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    let mut color = theme::selection();
    color.a *= alpha.clamp(0., 1.);
    if color.a <= 0.001 {
        return;
    }
    let line = layout.line_height();
    let pad_x = px(2.5);
    let pad_y = px(0.5);
    let mut fill = |from: Point<Pixels>, right: Pixels, height: Pixels, radius: Pixels| {
        let left = from.x - pad_x;
        let width = right + pad_x - left;
        if width > Pixels::ZERO && height > Pixels::ZERO {
            window.paint_quad(quad(
                Bounds::new(point(left, from.y), size(width, height)),
                radius,
                color,
                Pixels::ZERO,
                color,
                BorderStyle::default(),
            ));
        }
    };
    if start.y == end.y {
        fill(point(start.x, start.y + pad_y), end.x, line - pad_y * 2., px(5.));
    } else {
        fill(point(start.x, start.y + pad_y), bounds.right(), line - pad_y * 2., px(5.));
        fill(
            point(bounds.left(), start.y + line),
            bounds.right(),
            end.y - start.y - line,
            px(4.),
        );
        fill(point(bounds.left(), end.y + pad_y), end.x, line - pad_y * 2., px(5.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_runs_across_blocks_and_rows_in_reading_order() {
        let selection = Selection {
            scope: "chat".into(),
            // Dragged upwards: from the second row back into the first.
            anchor: ((1, 0), 3),
            head: ((0, 1), 4),
            dragging: false,
            texts: BTreeMap::from([
                ((0, 0), "untouched".into()),
                ((0, 1), "the first reply".into()),
                ((1, 0), "ação".into()),
            ]),
        };
        assert_eq!(ordered(&selection), (((0, 1), 4), ((1, 0), 3)));
        assert_eq!(covered(&selection, (0, 0), 9), None);
        assert_eq!(covered(&selection, (0, 1), 15), Some(4..15));
        assert_eq!(covered(&selection, (1, 0), 6), Some(0..3));
        assert_eq!(word_at("the first reply", 6), 4..9);
    }
}
