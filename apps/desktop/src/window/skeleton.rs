//! What the chat area shows while a chat is read from the gateway: its name, and grey shapes
//! where the messages will be, so a switch is seen at once.

use gpui::{AnyElement, Div, SharedString, div, prelude::*, px, relative};
use hermes_core::design::tokens;

use crate::theme;

/// A line of a reply: 12 high, r6, on SURFACE (README §2 "Loading").
fn bar(width: f32) -> Div {
    div()
        .h(px(12.))
        .w(relative(width))
        .rounded(px(6.))
        .bg(theme::surface())
}

/// A question on the right, as a sent message.
fn question(width: f32) -> Div {
    div().flex().justify_end().child(
        div()
            .w(relative(width))
            .h(px(40.))
            .rounded(px(tokens::BUBBLE_RADIUS))
            .rounded_br(px(tokens::BUBBLE_TAIL_RADIUS))
            .bg(theme::surface()),
    )
}

/// The owner above a full-width reply.
fn answer(widths: &[f32]) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .size(px(22.))
                .flex_none()
                .rounded_full()
                .bg(theme::surface()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .pt(px(7.))
                .children(widths.iter().map(|width| bar(*width))),
        )
}

/// `kept` is what the chat held when last read, shown in place of the grey shapes; `status` is
/// the line over it while it is read again (`chat_open`). `composer` is the real one, which
/// takes words and picks while the chat loads (§3o.C); without it, its shape.
pub fn view(
    title: SharedString,
    kept: Option<AnyElement>,
    revealed: bool,
    status: Option<AnyElement>,
    composer: Option<AnyElement>,
) -> Div {
    let column = || {
        div()
            .mx_auto()
            .w_full()
            .max_w(px(theme::CONTENT_WIDTH))
            .px(px(28.))
    };
    let show = super::switch_delay::show_skeleton(revealed, kept.is_some());
    let messages = kept.or_else(|| {
        show.then(|| {
            theme::breathe(
                "loading-chat",
                column()
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .gap(px(22.))
                    .pb(px(12.))
                    .child(question(0.36))
                    .child(answer(&[0.92, 0.78, 0.55]))
                    .child(question(0.52))
                    .child(answer(&[0.85, 0.96, 0.9, 0.4])),
            )
        })
    });
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            super::drag_area(div())
                .h(px(52.))
                .flex_none()
                .px_4()
                .border_b_1()
                .border_color(theme::border())
                .flex()
                .items_center()
                .child(
                    div()
                        .px_2()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title),
                ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .children(messages)
                .children(status.map(|status| {
                    div()
                        .absolute()
                        .top(px(10.))
                        .left_0()
                        .right_0()
                        .px_4()
                        .flex()
                        .justify_center()
                        .child(status)
                })),
        )
        .child(
            column()
                .px(px(20.))
                .pt(px(6.))
                .pb(px(14.))
                .child(match composer {
                    Some(composer) => composer,
                    None => super::composer_pill(
                        false,
                        None,
                        div().h(px(21.)),
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(theme::icon_button(
                                "pending-attach",
                                "paperclip",
                                "Attach files",
                                false,
                                false,
                            ))
                            .child(
                                div()
                                    .w(px(96.))
                                    .h(px(22.))
                                    .rounded_full()
                                    .bg(theme::hover()),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .size(px(tokens::COMPOSER_ACTION))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(theme::surface_alt())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(theme::icon("arrow-up", 16., theme::muted())),
                            ),
                    ),
                }),
        )
}
