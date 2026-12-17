//! Read-only IDE-style code & diff viewer for desktop Files, Changes, and Preview Source.

use std::sync::{Arc, atomic::{AtomicU64, Ordering}};

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontStyle, FontWeight,
    HighlightStyle, Hsla, KeyBinding, ListAlignment, ListOffset, ListState, MouseButton, Render,
    Rgba, ScrollEvent, SharedString, Subscription, Task, UnderlineStyle, Window, actions, div, list,
    prelude::*, px,
};
use hermes_core::{CodeMatch, CodeSpan, CodeTokenKind, DiffGutterKind, DiffGutterMark, DiffLineKind, highlight_code};

use crate::{
    code_view_model::{CodeDocKind, CodeViewModel, FindHit, HighlightJob, StyledRun, build_line_runs, clamp_scroll_x, display_line, reveal_row_offset, reveal_scroll_x},
    composer::{self, Composer},
    markdown, select, theme,
};

const CODE_FONT_SIZE: f32 = 12.5;
const CODE_LINE_HEIGHT: f32 = 20.0;
const CHAR_WIDTH: f32 = 7.5;
static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);

actions!(code_view, [OpenFind, OpenGoToLine, FindNext, FindPrev]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-f", OpenFind, None),
        KeyBinding::new("cmd-l", OpenGoToLine, None),
        KeyBinding::new("cmd-g", FindNext, Some("CodeView")),
        KeyBinding::new("shift-cmd-g", FindPrev, Some("CodeView")),
    ]);
}

pub enum CodeViewEvent { EditRequested }
impl EventEmitter<CodeViewEvent> for CodeView {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarMode { None, Find, GoToLine }

pub struct CodeView {
    focus_handle: FocusHandle,
    scope: SharedString,
    copy_key: SharedString,
    copy_text: SharedString,
    model: CodeViewModel,
    editable: bool,
    bar: BarMode,
    list_state: ListState,
    scroll_x: f32,
    code_w: f32,
    bar_input: Entity<Composer>,
    bar_rev: u64,
    highlight_task: Option<Task<()>>,
    _bar_sub: Subscription,
}

impl Focusable for CodeView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus_handle.clone() }
}

impl CodeView {
    fn new_empty(editable: bool, copy_text: String, cx: &mut Context<Self>) -> Self {
        let id = NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed);
        let bar_input = cx.new(|cx| {
            let mut c = Composer::new(cx);
            (c.bare, c.submit_enabled) = (true, false);
            c
        });
        let bar_sub = cx.observe(&bar_input, |this, input, cx| {
            let (rev, content) = { let c = input.read(cx); (c.content_revision, c.content.clone()) };
            if rev == this.bar_rev { return; }
            this.bar_rev = rev;
            match this.bar {
                BarMode::Find => {
                    if let Some(m) = this.model.set_find_query(content) { this.reveal_match(m); }
                    cx.notify();
                }
                BarMode::GoToLine => if this.model.goto_error.take().is_some() { cx.notify(); },
                BarMode::None => {}
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            scope: SharedString::from(format!("code-{id}")),
            copy_key: SharedString::from(format!("code-copy/{id}")),
            copy_text: SharedString::from(copy_text),
            model: CodeViewModel::default(),
            editable, bar: BarMode::None,
            list_state: ListState::new(0, ListAlignment::Top, px(400.)),
            scroll_x: 0., code_w: 80., bar_input, bar_rev: 0,
            highlight_task: None, _bar_sub: bar_sub,
        }
    }

    pub fn new_file(
        path: String, text: String, gateway_language: Option<String>,
        truncated: bool, lossy_utf8: bool, editable: bool, cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new_empty(editable, text.clone(), cx);
        let job = view.model.open_file(path, text, gateway_language, truncated, lossy_utf8);
        view.reset_list(0);
        if let Some(HighlightJob { rev, text, language }) = job {
            let work = cx.background_executor().spawn(async move { Arc::new(highlight_code((*text).clone(), Some(language))) });
            view.highlight_task = Some(cx.spawn(async move |this, cx| {
                let hl = work.await;
                let _ = this.update(cx, |this, cx| if this.model.apply_highlight(rev, hl) { cx.notify(); });
            }));
        }
        view
    }

    pub fn new_diff(unified_diff: String, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_empty(false, unified_diff.clone(), cx);
        view.model.open_diff(unified_diff);
        view.reset_list(0);
        view
    }

    pub fn doc_rev(&self) -> u64 { self.model.doc_rev }
    #[cfg(test)]
    pub(crate) fn bar_is_open(&self) -> bool { self.bar != BarMode::None }
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) { self.set_bar(BarMode::Find, window, cx); }
    pub fn open_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) { self.set_bar(BarMode::GoToLine, window, cx); }
    pub fn apply_gutter(&mut self, rev: u64, marks: &[DiffGutterMark], cx: &mut Context<Self>) { if self.model.apply_gutter(rev, marks) { cx.notify(); } }

    fn set_bar(&mut self, bar: BarMode, window: &mut Window, cx: &mut Context<Self>) {
        if bar == BarMode::GoToLine && self.model.is_diff() { return; }
        let prev = self.bar;
        self.bar = bar;
        self.model.goto_error = None;
        if bar == BarMode::None {
            window.focus(&self.focus_handle, cx);
        } else {
            if prev != bar {
                let (hint, seed) = match bar {
                    BarMode::Find => ("Find…", self.model.query.clone()),
                    BarMode::GoToLine => ("Line number…", String::new()),
                    BarMode::None => unreachable!(),
                };
                self.bar_input.update(cx, |c, cx| { c.set_placeholder(hint); c.restore_draft(seed, cx); });
                self.bar_rev = self.bar_input.read(cx).content_revision;
            }
            window.focus(&self.bar_input.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn reset_list(&mut self, top: usize) {
        self.scroll_x = 0.;
        let n = self.model.line_count();
        if self.model.wrap { self.list_state.reset(n); } else { self.list_state.reset_with_uniform_height(n, px(CODE_LINE_HEIGHT)); }
        self.list_state.scroll_to(ListOffset { item_ix: top, offset_in_item: px(0.) });
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(m) = self.model.step_find(forward) { self.reveal_match(m); cx.notify(); }
    }

    fn submit_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.bar_input.read(cx).content.clone();
        if let Ok(row) = self.model.parse_go_to_line(&input) {
            self.scroll_x = 0.;
            self.list_state.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.) });
            self.set_bar(BarMode::None, window, cx);
        } else {
            cx.notify();
        }
    }

    fn refresh_code_w(&mut self) -> f32 {
        let gutter = match &self.model.kind {
            CodeDocKind::File { .. } => 3. + self.model.line_digits() as f32 * CHAR_WIDTH + 14.,
            CodeDocKind::Diff { old_digits, new_digits, .. } => (*old_digits + *new_digits) as f32 * CHAR_WIDTH + 34.,
        };
        self.code_w = (f32::from(self.list_state.viewport_bounds().size.width) - gutter - 16.).max(80.);
        self.code_w
    }

    fn reveal_match(&mut self, m: CodeMatch) {
        let vp_w = self.refresh_code_w();
        let (row, vp) = (m.line as usize, self.list_state.viewport_bounds());
        let bounds = self.list_state.bounds_for_item(row).map(|b| (f32::from(b.top()), f32::from(b.bottom())));
        if let Some(off) = reveal_row_offset(
            f32::from(vp.top()), f32::from(vp.bottom()), vp_w, bounds,
            self.model.wrap, m.start, self.model.line_display_utf16(row), CHAR_WIDTH, CODE_LINE_HEIGHT,
        ) {
            self.list_state.scroll_to(ListOffset { item_ix: row, offset_in_item: px(off) });
        }
        if !self.model.wrap {
            self.scroll_x = reveal_scroll_x(self.scroll_x, vp_w, m.start, m.end, CHAR_WIDTH, self.model.max_cols);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.model.wrap { return; }
        let dx = f32::from(event.delta.pixel_delta(px(CODE_LINE_HEIGHT)).x);
        if dx.abs() <= f32::EPSILON { return; }
        let vp_w = self.refresh_code_w();
        let next = clamp_scroll_x(self.scroll_x - dx, self.model.max_cols, CHAR_WIDTH, vp_w);
        if (next - self.scroll_x).abs() > 0.5 { self.scroll_x = next; cx.notify(); }
    }

    fn code_cell(&self, row_ix: usize, text: &str, spans: &[CodeSpan], ink: Option<Rgba>) -> gpui::Div {
        let (hits, active) = self.model.matches_on_line(row_ix as u32);
        let (shown, vis_u16, _) = display_line(text);
        let runs: Vec<_> = build_line_runs(&shown, spans, hits, active, vis_u16).into_iter().map(|(r, s)| (r, highlight_style(s))).collect();
        let el = select::text(select::At { scope: self.scope.clone(), block: (0, row_ix) }, shown.into_owned(), runs, Vec::new());
        let cell = div().flex_1().min_w_0().overflow_hidden().px(px(8.)).when_some(ink, |c, col| c.text_color(col));
        if self.model.wrap {
            cell.child(el)
        } else {
            let min_w: gpui::Length = if self.scroll_x > 0. { px(self.scroll_x + self.code_w + 8.).into() } else { gpui::relative(1.).into() };
            cell.flex().child(div().flex_none().min_w(min_w).whitespace_nowrap().relative().left(px(-self.scroll_x)).child(el))
        }
    }

    fn render_row(&self, row_ix: usize) -> AnyElement {
        match &self.model.kind {
            CodeDocKind::File { highlight, gutter, .. } => {
                let Some(line) = highlight.lines.get(row_ix) else { return div().into_any_element(); };
                let bar = match gutter.get(row_ix).copied().flatten() {
                    Some(DiffGutterKind::Added) => div().w(px(3.)).h_full().bg(theme::success()),
                    Some(DiffGutterKind::Modified) => div().w(px(3.)).h_full().bg(theme::warning()),
                    Some(DiffGutterKind::Deleted) => div().w(px(3.)).h_full().flex().items_start().child(div().w(px(3.)).h(px(5.)).bg(theme::danger())),
                    None => div().w(px(3.)),
                };
                div().w_full().min_h(px(CODE_LINE_HEIGHT)).flex().items_stretch()
                    .when(self.model.goto_highlight == Some(row_ix), |r| r.bg(theme::accent_soft()))
                    .child(bar.flex_none())
                    .child(num_cell(self.model.line_digits() as f32 * CHAR_WIDTH + 12., 8., true, (row_ix + 1).to_string()))
                    .child(self.code_cell(row_ix, &line.text, &line.spans, None))
                    .into_any_element()
            }
            CodeDocKind::Diff { rows, old_digits, new_digits } => {
                let Some(row) = rows.get(row_ix) else { return div().into_any_element(); };
                let (row_bg, ink, mark, mark_col) = match row.kind {
                    DiffLineKind::Added => (Some(theme::added()), Some(theme::text()), "+", theme::success()),
                    DiffLineKind::Removed => (Some(theme::removed()), Some(theme::text()), "−", theme::danger()),
                    DiffLineKind::Hunk => (Some(theme::accent_soft()), Some(theme::muted()), " ", theme::muted()),
                    DiffLineKind::Meta | DiffLineKind::File => (None, Some(theme::muted()), " ", theme::muted()),
                    DiffLineKind::Context => (None, None, " ", theme::faint()),
                };
                div().w_full().min_h(px(CODE_LINE_HEIGHT)).flex().items_stretch().when_some(row_bg, |r, bg| r.bg(bg))
                    .child(num_cell(*old_digits as f32 * CHAR_WIDTH + 8., 4., false, row.old_line.map_or_else(String::new, |n| n.to_string())))
                    .child(num_cell(*new_digits as f32 * CHAR_WIDTH + 8., 6., true, row.new_line.map_or_else(String::new, |n| n.to_string())))
                    .child(div().w(px(14.)).flex_none().text_center().text_color(mark_col).child(mark))
                    .child(self.code_cell(row_ix, &row.text, &[], ink))
                    .into_any_element()
            }
        }
    }

    fn render_sub_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.bar == BarMode::None { return None; }
        let is_find = self.bar == BarMode::Find;
        let count = if is_find { self.model.find_count_label() } else { String::new() };
        let field = div().flex_1().min_w_0().px_1().rounded(px(5.)).border_1().border_color(theme::border()).bg(theme::surface_alt()).child(self.bar_input.clone());
        let row = div().flex().items_center().gap_1().child(field)
            .when(is_find, |r| {
                r.child(pill("code-find-case", "Aa", self.model.case_sensitive).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.model.toggle_find_case() { this.reveal_match(m); }
                    cx.notify();
                })))
                .when(!count.is_empty(), |b| b.child(div().flex_none().text_xs().text_color(theme::muted()).child(count)))
                .child(theme::icon_button("code-find-prev", "chevron-up", "Previous match", false, true).on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))))
                .child(theme::icon_button("code-find-next", "chevron-down", "Next match", false, true).on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))))
            })
            .when(!is_find, |r| r.child(pill("code-goto-go", "Go", false).on_click(cx.listener(|this, _, w, cx| this.submit_go_to_line(w, cx)))))
            .child(theme::icon_button("code-bar-close", "x", "Close", false, true).on_click(cx.listener(|this, _, w, cx| this.set_bar(BarMode::None, w, cx))));
        Some(div().flex_none().px_2().py_1().border_b_1().border_color(theme::border()).bg(theme::surface()).flex().flex_col().gap_1()
            .capture_action(cx.listener(|this, _: &composer::Submit, w, cx| {
                cx.stop_propagation();
                if this.bar == BarMode::Find { this.step_find(true, cx); } else { this.submit_go_to_line(w, cx); }
            }))
            .capture_action(cx.listener(|this, _: &composer::Newline, _, cx| {
                cx.stop_propagation();
                if this.bar == BarMode::Find { this.step_find(false, cx); }
            }))
            .child(row)
            .when(is_find && self.model.active_match_hidden(), |b| b.child(div().text_xs().text_color(theme::warning()).child("Match is in the hidden part of a long line.")))
            .when_some((!is_find).then(|| self.model.goto_error.clone()).flatten(), |b, err| b.child(div().text_xs().text_color(theme::danger()).child(err)))
            .into_any_element())
    }
}

impl Render for CodeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (is_diff, wrap, editable) = (self.model.is_diff(), self.model.wrap, self.editable);
        let toggle = |mode: BarMode, this: &mut Self, w: &mut Window, cx: &mut Context<Self>| this.set_bar(if this.bar == mode { BarMode::None } else { mode }, w, cx);
        let toolbar = div().flex_none().px_2().py_1().border_b_1().border_color(theme::border()).flex().items_center().justify_between().gap_1()
            .child(div().flex_1().min_w_0().flex().items_center().gap_2()
                .child(div().flex_none().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme::muted()).child(self.model.language_label()))
                .when_some(self.model.status_tag(), |l, tag| l.child(div().min_w_0().truncate().text_xs().text_color(theme::warning()).child(tag))))
            .child(div().flex_none().flex().items_center().gap_1()
                .child(pill("code-wrap", "Wrap", wrap).on_click(cx.listener(|this, _, _, cx| {
                    let top = this.list_state.logical_scroll_top().item_ix;
                    this.model.toggle_wrap();
                    this.reset_list(top);
                    cx.notify();
                })))
                .child(theme::icon_button("code-find", "search", "Find (⌘F)", self.bar == BarMode::Find, true).on_click(cx.listener(move |this, _, w, cx| toggle(BarMode::Find, this, w, cx))))
                .when(!is_diff, |b| b.child(theme::icon_button("code-goto", "hash", "Go to line (⌘L)", self.bar == BarMode::GoToLine, true).on_click(cx.listener(move |this, _, w, cx| toggle(BarMode::GoToLine, this, w, cx)))))
                .child(markdown::copy_button("code-view-copy", self.copy_key.clone(), self.copy_text.clone(), false))
                .when(editable, |b| b.child(theme::icon_button("code-edit", "pencil", "Edit file", false, true).on_click(cx.listener(|_, _, _, cx| cx.emit(CodeViewEvent::EditRequested))))));
        self.refresh_code_w();
        let rows = list(self.list_state.clone(), cx.processor(|this, row_ix: usize, _, _| this.render_row(row_ix))).size_full();

        div().id(self.scope.clone()).key_context("CodeView").track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenFind, w, cx| this.open_find(w, cx)))
            .on_action(cx.listener(|this, _: &OpenGoToLine, w, cx| this.open_go_to_line(w, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.step_find(true, cx)))
            .on_action(cx.listener(|this, _: &FindPrev, _, cx| this.step_find(false, cx)))
            .capture_action(cx.listener(|this, _: &crate::window::ClosePalette, w, cx| {
                if !theme::has_open_menu(cx) && this.bar != BarMode::None { cx.stop_propagation(); this.set_bar(BarMode::None, w, cx); }
            }))
            .flex_1().min_h_0().w_full().rounded(px(10.)).border_1().border_color(theme::border()).bg(theme::surface()).overflow_hidden().flex().flex_col()
            .child(toolbar)
            .children(self.render_sub_bar(cx))
            .child(div().flex_1().min_h_0().w_full().text_size(px(CODE_FONT_SIZE)).line_height(px(CODE_LINE_HEIGHT))
                .font_family(theme::FONT_MONO).text_color(theme::text())
                .on_scroll(cx.listener(Self::on_scroll))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, w, cx| w.focus(&this.focus_handle, cx)))
                .child(rows))
    }
}

fn num_cell(w: f32, pr: f32, bordered: bool, text: String) -> gpui::Div {
    div().w(px(w)).flex_none().pr(px(pr)).when(bordered, |c| c.border_r_1().border_color(theme::border())).text_right().text_color(theme::faint()).child(text)
}

fn pill(id: &'static str, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    div().id(id).role(gpui::Role::Button).aria_selected(active).rounded(px(6.)).px(px(6.)).py(px(3.)).text_xs().cursor_pointer()
        .text_color(if active { theme::text() } else { theme::muted() })
        .when(active, |b| b.bg(theme::selected()).font_weight(FontWeight::MEDIUM))
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .on_mouse_down(MouseButton::Left, theme::keep_press)
        .child(SharedString::from(label))
}

fn highlight_style(run: StyledRun) -> HighlightStyle {
    let hs = |c: Option<Rgba>, w: Option<FontWeight>, italic: bool| HighlightStyle {
        color: c.map(Into::into), font_weight: w, font_style: italic.then_some(FontStyle::Italic), ..Default::default()
    };
    let mut style = match run.kind {
        CodeTokenKind::Keyword | CodeTokenKind::Type | CodeTokenKind::Tag => hs(Some(theme::keyword()), None, false),
        CodeTokenKind::VariableBuiltin => hs(Some(theme::keyword()), None, true),
        CodeTokenKind::Function => hs(None, Some(FontWeight::MEDIUM), false),
        CodeTokenKind::String => hs(Some(theme::string()), None, false),
        CodeTokenKind::Number | CodeTokenKind::Constant => hs(Some(theme::number()), None, false),
        CodeTokenKind::Comment => hs(Some(theme::muted()), None, true),
        CodeTokenKind::Punctuation => hs(Some(theme::muted()), None, false),
        CodeTokenKind::Heading | CodeTokenKind::Strong => hs(None, Some(FontWeight::BOLD), false),
        CodeTokenKind::Emphasis => hs(None, None, true),
        CodeTokenKind::Link => HighlightStyle { color: Some(theme::accent().into()), underline: Some(UnderlineStyle { thickness: px(1.), ..Default::default() }), ..Default::default() },
        CodeTokenKind::Plain | CodeTokenKind::Operator | CodeTokenKind::Property | CodeTokenKind::Attribute => HighlightStyle::default(),
    };
    if let Some(hit) = run.find {
        style.background_color = Some(match hit {
            FindHit::Match => theme::warning_soft().into(),
            FindHit::Active => { let mut amber: Hsla = theme::warning().into(); amber.a = if theme::is_dark() { 0.42 } else { 0.30 }; amber }
        });
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn find_enter_steps_without_clearing_query_and_esc_closes_bar_first(cx: &mut TestAppContext) {
        cx.update(|cx| { composer::bind_keys(cx); bind_keys(cx); });
        let (view, window_cx) = cx.add_window_view(|_, cx| {
            CodeView::new_file("/proj/main.rs".into(), "fn alpha() {}\nfn beta() {}\nfn alpha_two() {}".into(), Some("rust".into()), false, false, true, cx)
        });
        window_cx.update(|window, cx| {
            view.update(cx, |v, cx| v.open_find(window, cx));
            let input = view.read(cx).bar_input.clone();
            input.update(cx, |c, cx| c.restore_draft("alpha".into(), cx));
        });
        window_cx.run_until_parked();
        assert_eq!(view.read_with(window_cx, |v, _| v.model.find_count_label()), "1/2");

        window_cx.dispatch_action(composer::Submit);
        window_cx.run_until_parked();
        assert_eq!(view.read_with(window_cx, |v, cx| v.bar_input.read(cx).content.clone()), "alpha");
        assert_eq!(view.read_with(window_cx, |v, _| v.model.find_count_label()), "2/2");

        window_cx.dispatch_action(crate::window::ClosePalette);
        window_cx.run_until_parked();
        assert!(view.read_with(window_cx, |v, _| v.bar == BarMode::None));
    }

    #[gpui::test]
    fn go_to_line_hidden_in_diff_mode_and_validates_in_file_mode(cx: &mut TestAppContext) {
        let (diff_view, window_cx) = cx.add_window_view(|_, cx| CodeView::new_diff("@@ -1 +1 @@\n-old\n+new\n".into(), cx));
        window_cx.update(|window, cx| diff_view.update(cx, |v, cx| v.open_go_to_line(window, cx)));
        assert!(diff_view.read_with(window_cx, |v, _| v.bar == BarMode::None));

        let (file_view, window_cx2) = cx.add_window_view(|_, cx| {
            CodeView::new_file("/a.rs".into(), "one\ntwo\nthree\nfour\nfive\nsix".into(), None, false, false, false, cx)
        });
        window_cx2.update(|window, cx| {
            file_view.update(cx, |v, cx| { v.scroll_x = 180.; v.open_go_to_line(window, cx); });
            let input = file_view.read(cx).bar_input.clone();
            input.update(cx, |c, cx| c.restore_draft("99".into(), cx));
            file_view.update(cx, |v, cx| v.submit_go_to_line(window, cx));
        });
        assert!(file_view.read_with(window_cx2, |v, _| v.bar == BarMode::GoToLine && v.model.goto_error.is_some()));

        window_cx2.update(|window, cx| {
            let input = file_view.read(cx).bar_input.clone();
            input.update(cx, |c, cx| c.restore_draft("6".into(), cx));
            file_view.update(cx, |v, cx| v.submit_go_to_line(window, cx));
        });
        assert_eq!(file_view.read_with(window_cx2, |v, _| (v.scroll_x, v.list_state.logical_scroll_top().item_ix)), (0., 5));
    }

    #[gpui::test]
    fn wrap_off_horizontal_scroll_keeps_scrolled_text_selectable(cx: &mut TestAppContext) {
        let (view, window_cx) = cx.add_window_view(|_, cx| {
            CodeView::new_file("/wide.rs".into(), format!("{}far_match", "scrolled_word ".repeat(300)), None, false, false, false, cx)
        });
        window_cx.run_until_parked();
        let shift = view.update(window_cx, |v, _| v.refresh_code_w() + 200.);
        window_cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.on_scroll(&ScrollEvent { delta: gpui::ScrollDelta::Pixels(gpui::point(px(-shift), px(0.))), ..Default::default() }, window, cx);
            });
        });
        window_cx.run_until_parked();
        assert!(view.read_with(window_cx, |v, _| v.scroll_x > 0.));
        let row = view.read_with(window_cx, |v, _| v.list_state.bounds_for_item(0).expect("row 0"));
        let pos = row.center();
        window_cx.simulate_mouse_move(pos, None, gpui::Modifiers::none());
        window_cx.simulate_event(gpui::MouseDownEvent {
            position: pos, modifiers: gpui::Modifiers::none(), button: MouseButton::Left, click_count: 2, first_mouse: false,
        });
        assert!(window_cx.update(|_, cx| select::selected_text(cx)).is_some_and(|s| !s.is_empty()));

        window_cx.update(|window, cx| {
            view.update(cx, |v, cx| v.open_find(window, cx));
            let input = view.read(cx).bar_input.clone();
            input.update(cx, |c, cx| c.restore_draft("far_match".into(), cx));
        });
        window_cx.run_until_parked();
        assert!(view.read_with(window_cx, |v, _| v.scroll_x > shift));
    }
}
