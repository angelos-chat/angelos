//! Settings' row language, as the settings sketch draws it (`settings.html`): a group is a
//! heading, a card of rows on SURFACE with a hairline between them, and a note under it; a row is
//! its title (with a line under it) and, on the right, a value, a switch (`.sw`), a segmented
//! control (`.seg`) or a pill button (`.btn`). Nothing here moves, so nothing needs a Reduce
//! motion path.

use gpui::{AnyElement, Div, ElementId, FontWeight, SharedString, Stateful, div, prelude::*, px};

use crate::theme;

/// The sketch's page column.
pub(super) const PAGE_WIDTH: f32 = 720.;

/// The page's column: its groups, 22 px apart.
pub(super) fn page(groups: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div()
        .w_full()
        .max_w(px(PAGE_WIDTH))
        .flex()
        .flex_col()
        .gap(px(22.))
        .children(groups)
        .into_any_element()
}

/// A group: its heading (if any), its card, and a note under it (if any).
pub(super) fn group(
    title: Option<SharedString>,
    card: impl IntoElement,
    note: Option<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .when_some(title, |group, title| {
            group.child(
                div()
                    .px(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted())
                    .child(title),
            )
        })
        .child(card)
        .when_some(note, |group, note| group.child(self::note(note)))
        .into_any_element()
}

/// Muted words under a card.
pub(super) fn note(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(6.))
        .text_size(px(12.))
        .text_color(theme::muted())
        .child(text.into())
}

/// A card: its rows on SURFACE, a hairline between them from the rows' text edge.
pub(super) fn card(rows: impl IntoIterator<Item = AnyElement>) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .bg(theme::surface())
        .rounded(px(14.))
        .overflow_hidden();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            card = card.child(div().ml(px(14.)).h(px(1.)).bg(theme::border()));
        }
        card = card.child(row);
    }
    card
}

/// A row's frame, for a row laid out by its page.
pub(super) fn line() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(11.))
        .min_h(px(48.))
}

/// A row: its title and the line under it; what sits on its right is added as children.
pub(super) fn row(title: impl Into<SharedString>, subtitle: Option<SharedString>) -> Div {
    line().child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(title.into())
            .when_some(subtitle, |text, subtitle| {
                text.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme::muted())
                        .child(subtitle),
                )
            }),
    )
}

/// A row's value, on its right.
pub(super) fn value(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .max_w(px(360.))
        .overflow_hidden()
        .text_size(px(13.))
        .text_color(theme::muted())
        .child(text.into())
}

/// The sketch's switch: SUCCESS when on, SURFACE_ALT with a hairline when off, a white knob.
pub(super) fn switch(on: bool) -> Div {
    div()
        .flex_none()
        .w(px(44.))
        .h(px(26.))
        .rounded(px(13.))
        .flex()
        .items_center()
        .when(on, |track| {
            track.p(px(3.)).bg(theme::success()).justify_end()
        })
        .when(!on, |track| {
            track
                .p(px(2.))
                .bg(theme::surface_alt())
                .border_1()
                .border_color(theme::border())
        })
        .child(
            div()
                .size(px(20.))
                .rounded_full()
                .bg(gpui::white())
                .shadow_sm(),
        )
}

/// A row that is a switch: the whole row turns it on or off.
pub(super) fn switch_row(
    id: impl Into<ElementId>,
    title: &'static str,
    subtitle: Option<&'static str>,
    on: bool,
    enabled: bool,
) -> Stateful<Div> {
    row(title, subtitle.map(SharedString::from))
        .id(id)
        .role(gpui::Role::Switch)
        .aria_label(title)
        .aria_toggled(if on {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .when(enabled, |row| {
            row.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|row| row.bg(theme::hover()))
        })
        .when(!enabled, |row| {
            row.aria_description("Disabled").opacity(0.5)
        })
        .child(switch(on))
}

/// The sketch's pill button: filled with the accent for the page's main action, SURFACE_ALT
/// otherwise.
pub(super) fn pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    enabled: bool,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px(px(14.))
        .py(px(7.))
        .rounded_full()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(primary, |pill| {
            pill.bg(theme::accent()).text_color(theme::on_accent())
        })
        .when(!primary, |pill| {
            pill.bg(theme::surface_alt()).text_color(theme::text())
        })
        .when(enabled, |pill| {
            pill.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|pill| pill.opacity(0.85))
        })
        .when(!enabled, |pill| {
            pill.aria_description("Disabled").opacity(0.5)
        })
        .child(label)
}

/// The sketch's segmented control (`.seg`): its segments on WINDOW inside a hairline.
pub(super) fn segmented(segments: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .flex_none()
        .flex()
        .gap(px(3.))
        .p(px(3.))
        .rounded(px(11.))
        .bg(theme::window())
        .border_1()
        .border_color(theme::border())
        .text_size(px(12.5))
        .children(segments)
}

/// One segment: the chosen one filled with the accent.
pub(super) fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    enabled: bool,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(gpui::Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(on)
        .px(px(11.))
        .py(px(5.))
        .rounded(px(8.))
        .when(on, |segment| {
            segment
                .bg(theme::accent())
                .text_color(theme::on_accent())
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!on, |segment| segment.text_color(theme::muted()))
        .when(enabled && !on, |segment| {
            segment
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|segment| segment.bg(theme::hover()))
        })
        .when(!enabled, |segment| segment.aria_description("Disabled"))
        .child(label)
}

/// A read under way: the busy ring and what is being read.
pub(super) fn loading(label: &'static str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(6.))
        .py(px(8.))
        .text_size(px(13.))
        .text_color(theme::muted())
        .child(theme::busy_ring(14.))
        .child(label)
        .into_any_element()
}

/// A read that failed: the gateway's words in DANGER and a Retry pill.
pub(super) fn failed(message: impl Into<SharedString>, retry: impl IntoElement) -> AnyElement {
    card([row("Could not read this", None)
        .child(retry)
        .into_any_element()])
    .child(
        div()
            .px(px(14.))
            .pb(px(12.))
            .text_size(px(12.5))
            .text_color(theme::danger())
            .child(message.into()),
    )
    .into_any_element()
}
