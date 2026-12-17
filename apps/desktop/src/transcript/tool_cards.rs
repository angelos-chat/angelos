//! Tool calls in the thread (chat sketch README §2 "Tool calls"): one call's card, and a run of
//! two or more consecutive calls drawn as one card whose steps open like cards (rules R2–R4).

use std::{rc::Rc, time::Instant};

use gpui::{AnyElement, App, ClipboardItem, SharedString, div, prelude::*, px};
use hermes_core::design::{ToolCallState, ToolRunState, tokens, tool_run_header};

use super::{
    CAPTION_SIZE, CachedToolDetail, Controls, LABEL_LINE, LABEL_SIZE, RowAction, Step, Tool,
    thought_view,
};
use crate::{chat_view, markdown, select::At, theme};

/// A call header's least height and padding (desktop).
const HEADER_MIN: f32 = 38.;
const HEADER_X: f32 = 13.;
const HEADER_Y: f32 = 9.;
/// Where a caption under a header starts: past the padding, the glyph and the gap.
const CAPTION_INSET: f32 = HEADER_X + 15. + 9.;
/// A detail block's box shows this much, then scrolls.
const DETAIL_MAX: f32 = 180.;

fn key(at: &At) -> String {
    format!("{}/{}/{}", at.scope, at.block.0, at.block.1)
}

/// The mark before a call's state: a pulsing dot while it runs, ✓ (popping in if it finished on
/// screen), the WARNING triangle when it failed, a MUTED square when it was stopped.
fn call_mark(key: &str, tool: &Tool) -> AnyElement {
    match tool.state() {
        ToolCallState::Running => theme::pulse_dot(6.),
        ToolCallState::Failed => theme::icon("triangle-alert", 13., theme::warning()).into_any_element(),
        ToolCallState::Stopped => theme::icon("stop", 9., theme::muted()).into_any_element(),
        ToolCallState::Done => match tool.check_pop(theme::reduce_motion()) {
            Some(pop) => theme::popping(
                SharedString::from(format!("tool-done/{key}")),
                "check",
                13.,
                theme::text(),
                pop,
            ),
            None => theme::icon("check", 13., theme::text()).into_any_element(),
        },
    }
}

/// The state and time beside a header's mark, ticking while it runs.
fn state_words(id: SharedString, words: String, live: bool) -> AnyElement {
    let time = if live {
        super::ticking(id, words)
    } else {
        theme::tabular(words).flex_none().into_any_element()
    };
    // Reserve room for “10m 05s” in both states. Extra space follows the time.
    div()
        .flex_none()
        .min_w(px(52.))
        .flex()
        .child(time)
        .into_any_element()
}

fn call_state_words(key: &str, tool: &Tool) -> AnyElement {
    let state = tool.state();
    let words = chat_view::call_status(
        state,
        tool.presentation.exit_code,
        tool.duration,
        tool.started.map(|started| started.elapsed()),
        tool.percent,
    );
    state_words(
        SharedString::from(format!("tool-time/{key}")),
        words,
        state == ToolCallState::Running && tool.started.is_some(),
    )
}

/// A caption under a header (a progress message, a folded run's command).
fn caption(text: String, mono: bool) -> gpui::Div {
    div()
        .pl(px(CAPTION_INSET))
        .pr(px(HEADER_X))
        .pb(px(HEADER_Y))
        .mt(px(-3.))
        .truncate()
        .text_size(px(CAPTION_SIZE))
        .line_height(px(16.))
        .text_color(theme::muted())
        .when(mono, |line| line.font_family(theme::FONT_MONO))
        .child(text)
}

/// A header: glyph, title in JBM, an optional tag, the state and a chevron.
#[allow(clippy::too_many_arguments)]
fn header(
    id: impl Into<gpui::ElementId>,
    number: Option<usize>,
    glyph: &'static str,
    title: SharedString,
    tag: Option<String>,
    mark: AnyElement,
    words: AnyElement,
    chevron: AnyElement,
    open: bool,
    step: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(title.clone())
        .aria_expanded(open)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.border_2().border_color(theme::accent()))
        .cursor_pointer()
        .hover(|header| header.bg(theme::hover()))
        .min_h(px(if step { HEADER_MIN - 4. } else { HEADER_MIN }))
        .px(px(HEADER_X))
        .py(px(if step { 7. } else { HEADER_Y }))
        .flex()
        .items_center()
        .gap(px(9.))
        .text_size(px(LABEL_SIZE))
        .line_height(px(LABEL_LINE))
        .children(number.map(|number| {
            div()
                .size(px(18.))
                .flex_none()
                .rounded_full()
                .bg(theme::surface_alt())
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::muted())
                .child(theme::tabular(number.to_string()))
        }))
        .child(theme::icon(glyph, 15., theme::muted()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::FONT_MONO)
                .text_size(px(12.5))
                .child(title),
        )
        .children(tag.map(tag_pill))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(CAPTION_SIZE))
                .text_color(theme::muted())
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(mark),
                )
                .child(words),
        )
        .child(chevron)
}

/// "background", "7 steps": a caption on a SURFACE_ALT pill.
fn tag_pill(text: String) -> gpui::Div {
    div()
        .flex_none()
        .px(px(8.))
        .rounded_full()
        .bg(theme::surface_alt())
        .text_size(px(11.))
        .line_height(px(18.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme::muted())
        .child(text)
}

/// A labelled block of a call's details: "Label ··· Copy", then its text in JBM on SURFACE_ALT,
/// up to 180 high and then scrolling both ways; always left to right.
fn detail_block(detail: &CachedToolDetail, at: At, part: usize) -> AnyElement {
    let copy_key: SharedString =
        format!("detail-copy/{}/{}/{}", at.scope, at.block.0, part).into();
    let full = detail.full.clone();
    let copy = {
        let copy_key = copy_key.clone();
        div()
            .id(("detail-copy", part))
            .role(gpui::Role::Button)
            .aria_label(if theme::is_copied(&copy_key) { "Copied" } else { "Copy" })
            .size(px(24.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|button| button.bg(theme::hover()))
            .tooltip(theme::tooltip("Copy"))
            .child(super::copy_glyph(&copy_key, 13.))
            .on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(full.to_string()));
                theme::mark_copied(copy_key.clone(), window, cx);
            })
    };
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .mb(px(3.))
                .text_size(px(CAPTION_SIZE))
                .text_color(theme::muted())
                .child(div().flex_1().min_w_0().truncate().child(detail.label.clone()))
                .child(copy),
        )
        .child(
            div()
                .id(("detail-box", part))
                .max_h(px(DETAIL_MAX))
                .overflow_scroll()
                .rounded(px(10.))
                .bg(theme::surface_alt())
                .px(px(12.))
                .py(px(9.))
                .font_family(theme::FONT_MONO)
                .text_size(px(12.))
                .line_height(px(19.))
                .whitespace_nowrap()
                .child(crate::select::text(
                    At {
                        scope: at.scope.clone(),
                        block: (at.block.0, part),
                    },
                    detail.shown.clone(),
                    markdown::code_runs_for(&detail.spans),
                    Vec::new(),
                )),
        )
        .into_any_element()
}

/// A line in a call's details: a glyph and words.
fn detail_line(glyph: AnyElement, words: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .text_size(px(LABEL_SIZE))
        .line_height(px(19.))
        .child(
            div()
                .w(px(14.))
                .h(px(19.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(glyph),
        )
        .child(div().flex_1().min_w_0().child(words.into()))
}

/// What an opened call shows: its error first, then its labelled blocks, a call handed to the
/// background, or why a stopped call kept nothing.
fn details(at: &At, tool: &Tool, controls: &Controls) -> gpui::Div {
    tool.ensure_details_cached();
    let cached = tool.details_cache.borrow();
    let state = tool.state();
    let blocks: Vec<AnyElement> = cached
        .as_deref()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(part, detail)| detail_block(detail, at.clone(), part))
        .collect();
    let empty = blocks.is_empty();
    let error = tool
        .presentation
        .error_text
        .clone()
        .filter(|_| state == ToolCallState::Failed)
        .map(|error| {
            detail_line(
                theme::icon("triangle-alert", 14., theme::warning()).into_any_element(),
                error,
            )
        });
    let background = tool.presentation.background_process_id.is_some().then(|| {
        let controls = controls.clone();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(LABEL_SIZE))
            .child(theme::pulse_dot(6.))
            .child(div().flex_1().child("Running in the background"))
            .child(
                div()
                    .id("open-processes")
                    .role(gpui::Role::Button)
                    .cursor_pointer()
                    .underline()
                    .child("Processes")
                    .on_click(move |_, window, cx| controls(RowAction::OpenProcesses, window, cx)),
            )
    });
    let summary = tool
        .summary
        .clone()
        .filter(|_| state != ToolCallState::Running)
        .map(|summary| {
            div()
                .text_size(px(LABEL_SIZE))
                .text_color(theme::muted())
                .child(summary)
        });
    div()
        .px(px(HEADER_X))
        .pt(px(2.))
        .pb(px(13.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(error)
        .children(summary)
        .children(blocks)
        .children(background)
        .when(state == ToolCallState::Stopped, |details| {
            details.child(
                detail_line(
                    theme::icon("stop", 12., theme::muted()).into_any_element(),
                    chat_view::STOPPED_DETAIL,
                )
                .text_color(theme::muted()),
            )
        })
        .when(state == ToolCallState::Running && empty, |details| {
            details.child(detail_line(theme::pulse_dot(6.), "Running…").text_color(theme::muted()))
        })
}

/// Opened details, unfolding on their spring just after a toggle and folding away once closed;
/// otherwise drawn as they are, so scrolling back or reopening never replays it.
fn folding_details(
    fold: SharedString,
    open: bool,
    moving: bool,
    height: Rc<std::cell::Cell<f32>>,
    content: impl IntoElement + 'static,
) -> Option<AnyElement> {
    if !(open || moving) {
        return None;
    }
    if !moving {
        return Some(theme::settled(fold, div().child(content)).into_any_element());
    }
    Some(theme::unfold(fold, open, height, content))
}

/// One call's card: SURFACE, BORDER, r15. Header: kind glyph, the core's title in JBM, a
/// "background" tag when handed to the background, the state and time, a chevron. While it runs,
/// its progress message under the header; opened, its details.
pub(super) fn card(
    at: At,
    tool: &Tool,
    controls: &Controls,
    toggle: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> AnyElement {
    let key = key(&at);
    let moving = tool.unfolding();
    let fold = SharedString::from(format!("tool-open/{key}/{}", tool.expanded));
    let caption_line = if tool.running {
        tool.progress.clone().map(|text| caption(text, false))
    } else if !tool.expanded {
        tool.summary.clone().map(|text| caption(text, false))
    } else {
        None
    };
    div()
        .w_full()
        .rounded(px(tokens::TOOL_CARD_RADIUS))
        .border_1()
        .border_color(theme::border())
        .bg(theme::surface())
        .overflow_hidden()
        .child(
            header(
                "tool-toggle",
                None,
                chat_view::tool_glyph(tool.presentation.kind, &tool.name),
                tool.presentation.title.clone().into(),
                tool.presentation
                    .background_process_id
                    .is_some()
                    .then(|| "background".to_owned()),
                call_mark(&key, tool),
                call_state_words(&key, tool),
                theme::disclosure(
                    format!("tool-chevron/{key}"),
                    tool.expanded,
                    moving,
                    14.,
                    theme::faint(),
                ),
                tool.expanded,
                false,
            )
            .on_click(move |_, window, cx| toggle(window, cx)),
        )
        .children(caption_line)
        .children(folding_details(
            fold,
            tool.expanded,
            moving,
            tool.details_height.clone(),
            details(&at, tool, controls),
        ))
        .into_any_element()
}

/// A run of calls as one card (R2, R3). Header: the step running now (else the last), its glyph
/// and title, "N steps", then a live dot and the time since the run began (or the lead's "42%"),
/// ✓ and the total, "⚠ 1 failed · total", or "Stopped". Folded: the lead's progress line, else its
/// command or what it began on. Opened: the steps, numbered, each opening like a card; a failed
/// step keeps a WARNING bar at its leading edge; an open step is HOVER.
pub(super) fn run(
    at: At,
    steps: &[(usize, Step<'_>)],
    ends_running_turn: bool,
    controls: &Controls,
) -> AnyElement {
    let calls: Vec<(usize, &Tool)> = steps
        .iter()
        .filter_map(|(index, step)| match step {
            Step::Call(tool) => Some((*index, *tool)),
            Step::Thought { .. } => None,
        })
        .collect();
    let Some(&(head_index, head)) = calls.first() else {
        return div().into_any_element();
    };
    let summary = tool_run_header(
        calls.iter().map(|(_, tool)| tool.step()).collect(),
        ends_running_turn,
    );
    let (_, lead) = calls[(summary.lead as usize).min(calls.len() - 1)];
    let run_key = key(&at);
    let mark = match summary.state {
        ToolRunState::Running => theme::pulse_dot(6.),
        ToolRunState::Stopped => theme::icon("stop", 9., theme::muted()).into_any_element(),
        ToolRunState::Failed => {
            theme::icon("triangle-alert", 13., theme::warning()).into_any_element()
        }
        ToolRunState::Done => {
            // The ✓ pops when the run's last call finished on screen.
            let last_finished = calls
                .iter()
                .filter_map(|(_, tool)| tool.finished)
                .max();
            match crate::motion::check_pop(
                last_finished.map(|at| at.elapsed()),
                theme::reduce_motion(),
            ) {
                Some(pop) => theme::popping(
                    SharedString::from(format!("run-done/{run_key}")),
                    "check",
                    13.,
                    theme::text(),
                    pop,
                ),
                None => theme::icon("check", 13., theme::text()).into_any_element(),
            }
        }
    };
    let began: Option<Instant> = head.started;
    let words = state_words(
        SharedString::from(format!("run-time/{run_key}")),
        chat_view::run_status(&summary, began.map(|at| at.elapsed())),
        summary.state == ToolRunState::Running && summary.percent.is_none() && began.is_some(),
    );
    let open = head.run_open;
    let moving = crate::motion::unfolding(head.run_toggled.map(|at| at.elapsed()));
    let folded_line = (!open)
        .then(|| lead.folded_line())
        .flatten()
        .map(|(text, mono)| caption(text, mono));
    let toggle = controls.clone();
    let mut number = 0;
    let step_rows: Vec<AnyElement> = steps
        .iter()
        .enumerate()
        .map(|(position, (index, step))| {
            let index = *index;
            let rule = div()
                .border_t_1()
                .border_color(theme::border())
                .when(position > 0, |row| row.ml(px(HEADER_X)));
            match step {
                Step::Call(tool) => {
                    number += 1;
                    let step_at = At {
                        scope: at.scope.clone(),
                        block: (index, 0),
                    };
                    let step_key = key(&step_at);
                    let toggle = controls.clone();
                    let moving = tool.unfolding();
                    let failed = tool.state() == ToolCallState::Failed;
                    rule.relative()
                        .when(tool.expanded, |row| row.bg(theme::hover()))
                        .when(failed, |row| {
                            let mut bar = theme::warning();
                            bar.a *= 0.7;
                            row.child(div().absolute().top_0().bottom_0().left_0().w(px(2.)).bg(bar))
                        })
                        .child(
                            header(
                                ("run-step", index),
                                Some(number),
                                chat_view::tool_glyph(tool.presentation.kind, &tool.name),
                                tool.presentation.title.clone().into(),
                                None,
                                call_mark(&step_key, tool),
                                call_state_words(&step_key, tool),
                                theme::disclosure(
                                    format!("step-chevron/{step_key}"),
                                    tool.expanded,
                                    moving,
                                    14.,
                                    theme::faint(),
                                ),
                                tool.expanded,
                                true,
                            )
                            .on_click(move |_, window, cx| {
                                toggle(RowAction::ToggleStep(index), window, cx)
                            }),
                        )
                        .children(
                            tool.running
                                .then(|| tool.progress.clone())
                                .flatten()
                                .map(|text| caption(text, false)),
                        )
                        .children(folding_details(
                            SharedString::from(format!("step-open/{step_key}/{}", tool.expanded)),
                            tool.expanded,
                            moving,
                            tool.details_height.clone(),
                            details(&step_at, tool, controls),
                        ))
                        .into_any_element()
                }
                Step::Thought {
                    text,
                    timing,
                    open,
                    toggled,
                } => {
                    let toggle = controls.clone();
                    rule.pl(px(14.))
                        .pr(px(HEADER_X))
                        .py(px(4.))
                        .child(thought_view(
                            At {
                                scope: at.scope.clone(),
                                block: (index, 0),
                            },
                            text,
                            *timing,
                            *open,
                            crate::motion::unfolding(toggled.map(|at| at.elapsed())),
                            move |window, cx| toggle(RowAction::ToggleStep(index), window, cx),
                        ))
                        .into_any_element()
                }
            }
        })
        .collect();
    div()
        .w_full()
        .rounded(px(tokens::TOOL_CARD_RADIUS))
        .border_1()
        .border_color(theme::border())
        .bg(theme::surface())
        .overflow_hidden()
        .child(
            header(
                ("run-toggle", head_index),
                None,
                chat_view::tool_glyph(lead.presentation.kind, &lead.name),
                lead.presentation.title.clone().into(),
                Some(chat_view::steps_tag(summary.steps)),
                mark,
                words,
                theme::disclosure(format!("run-chevron/{run_key}"), open, moving, 14., theme::faint()),
                open,
                false,
            )
            .on_click(move |_, window, cx| toggle(RowAction::ToggleRun, window, cx)),
        )
        .children(folded_line)
        .children(folding_details(
            SharedString::from(format!("run-open/{run_key}/{open}")),
            open,
            moving,
            head.run_height.clone(),
            div().flex().flex_col().children(step_rows),
        ))
        .into_any_element()
}
