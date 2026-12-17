use crate::{markdown, select::At, transcript::RowAction};
use gpui::{AnyElement, App, FontWeight, Window, div, prelude::*, px};
use hermes_core::design::{
    ApprovalButton, ApprovalButtonRole, ApprovalChoiceKind, ApprovalLayout,
    approval_buttons, approval_command_folded_lines,
};

mod model;
pub use model::{Approval, Choice, Target};

impl Choice {
    pub(crate) fn from_kind(kind: ApprovalChoiceKind) -> Self {
        match kind {
            ApprovalChoiceKind::Once => Self::Once,
            ApprovalChoiceKind::Session => Self::Session,
            ApprovalChoiceKind::Always => Self::Always,
            ApprovalChoiceKind::Deny => Self::Deny,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Once => "Allow once",
            Self::Session => "Allow for session",
            Self::Always => "Always allow",
            Self::Deny => "Reject",
        }
    }
}

impl Approval {
    /// The command folds after this many lines (R5), counting the lines it would wrap to at
    /// about this many characters.
    fn folds(&self) -> bool {
        const WRAP: usize = 84;
        let lines = approval_command_folded_lines() as usize;
        let drawn: usize = self
            .prompt
            .command
            .lines()
            .map(|line| line.chars().count().div_ceil(WRAP).max(1))
            .sum();
        drawn > lines
    }

    /// The card while it waits (README §2 Approval): SURFACE r15 with a WARNING hairline; the
    /// shield, "Approval required" and what it is; the description; the command in a SURFACE_ALT
    /// box with Copy, folded after four lines; the gateway's choices in one row, Reject at the
    /// leading edge and Allow once filled at the trailing one (R8). Answered: one quiet line.
    /// Every choice carries the request it was drawn for (`target`, §4): a newer generation makes
    /// it stale instead of answering what the owner did not see.
    pub fn render(
        &self,
        owner: &str,
        at: At,
        enabled: bool,
        sending: bool,
        act: impl Fn(RowAction, &mut Window, &mut App) + Clone + 'static,
    ) -> AnyElement {
        use crate::theme;
        let label = |size: f32| {
            div()
                .text_size(px(size))
                .line_height(px(size * 1.4))
        };
        if let Some(resolution) = self.resolution {
            return settled_row(
                if self.answer == Some(Choice::Deny) { "x" } else { "check" },
                resolution,
                (!self.prompt.command.is_empty()).then(|| format!("$ {}", self.prompt.command)),
            );
        }
        let buttons = approval_buttons(self.prompt.choices.clone(), ApprovalLayout::Row);
        let button = |button: &ApprovalButton| {
            let choice = Choice::from_kind(button.kind);
            let target = self.target();
            let act = act.clone();
            let pressed = sending && self.pressed == Some(choice);
            let role = button.role;
            div()
                .id(choice.as_str())
                .role(gpui::Role::Button)
                .aria_label(choice.label())
                .h(px(32.))
                .px(px(if role == ApprovalButtonRole::Destructive { 10. } else { 16. }))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.))
                .rounded_full()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .map(|this| match role {
                    ApprovalButtonRole::Primary => {
                        this.bg(theme::accent()).text_color(theme::on_accent())
                    }
                    ApprovalButtonRole::Destructive => this.text_color(theme::danger()),
                    ApprovalButtonRole::Secondary => {
                        this.bg(theme::surface_alt()).text_color(theme::text())
                    }
                })
                .when(pressed, |this| this.child(theme::busy_ring(14.)))
                .child(choice.label())
                .when(enabled && !sending, |this| {
                    this.focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.border_2().border_color(theme::accent()))
                        .cursor_pointer()
                        .map(|this| match role {
                            ApprovalButtonRole::Primary => this
                                .hover(|this| this.opacity(0.88))
                                .active(|this| this.opacity(0.7)),
                            ApprovalButtonRole::Destructive => this
                                .hover(|this| this.bg(theme::hover()))
                                .active(|this| this.bg(theme::selected())),
                            ApprovalButtonRole::Secondary => this
                                .hover(|this| this.bg(theme::selected()))
                                .active(|this| this.bg(theme::selected()).opacity(0.8)),
                        })
                        .on_click(move |_, window, cx| {
                            act(RowAction::AnswerApproval(choice, target.clone()), window, cx)
                        })
                })
                .when(!enabled && !pressed, |this| {
                    this.opacity(if role == ApprovalButtonRole::Primary { 0.45 } else { 0.6 })
                })
        };
        let (reject, allows): (Vec<_>, Vec<_>) = buttons
            .iter()
            .partition(|button| button.role == ApprovalButtonRole::Destructive);
        let choices = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .children(reject.into_iter().map(&button))
            .child(div().flex_1())
            .children(allows.into_iter().map(&button));
        let folds = self.folds();
        let folded = folds && !self.full;
        let command = (!self.prompt.command.is_empty()).then(|| {
            let shown = format!("$ {}", self.prompt.command);
            let spans = markdown::code_spans("sh", &shown);
            let act = act.clone();
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .rounded(px(10.))
                        .bg(theme::surface_alt())
                        .pl(px(12.))
                        .pr(px(8.))
                        .py(px(9.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(theme::FONT_MONO)
                                .text_size(px(12.))
                                .line_height(px(18.6))
                                .when(folded, |text| {
                                    text.max_h(px(18.6 * approval_command_folded_lines() as f32))
                                        .overflow_hidden()
                                })
                                .child(crate::select::text(
                                    at.clone(),
                                    shown.clone(),
                                    markdown::code_runs_for(&spans),
                                    Vec::new(),
                                )),
                        )
                        .child(markdown::copy_button(
                            "copy-command",
                            format!("approval-copy/{}/{}", at.scope, at.block.0).into(),
                            self.prompt.command.clone().into(),
                            false,
                        )),
                )
                .when(folds, |block| {
                    block.child(
                        div()
                            .id("show-full-request")
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.border_2().border_color(theme::accent()))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .hover(|this| this.text_color(theme::text()))
                            .child(if self.full { "Show less" } else { "Show full request" })
                            .on_click(move |_, window, cx| act(RowAction::ShowFullRequest, window, cx)),
                    )
                })
        });
        let retry = self.error.clone().map(|error| {
            let act = act.clone();
            let pressed = self.pressed;
            let target = self.target();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(theme::danger())
                .child(div().flex_1().min_w_0().child(format!("Your answer was not sent. {error}")))
                .children(pressed.filter(|_| enabled).map(|choice| {
                    div()
                        .id("retry-approval")
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.border_2().border_color(theme::accent()))
                        .px(px(10.))
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .cursor_pointer()
                        .text_color(theme::text())
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(|this| this.bg(theme::hover()))
                        .child("Retry")
                        .on_click(move |_, window, cx| {
                            act(RowAction::AnswerApproval(choice, target.clone()), window, cx)
                        })
                }))
        });
        // §4: an answer refused because the request changed under it; the card now shows the new
        // request, so the owner reviews it again.
        let changed = self.changed.clone().map(|message| {
            div().text_size(px(12.)).text_color(theme::danger()).child(message)
        });
        let mut hairline = theme::warning();
        hairline.a *= 0.6;
        div()
            .w_full()
            .rounded(px(15.))
            .border_1()
            .border_color(hairline)
            .bg(theme::surface())
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(13.))
            .line_height(px(19.5))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().mt(px(1.)).child(theme::icon("shield", 18., theme::warning())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                label(13.5)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Approval required"),
                            )
                            .child(label(12.).text_color(theme::muted()).child(format!(
                                "{owner} wants to run a command that needs your permission."
                            ))),
                    ),
            )
            .when(!self.prompt.description.is_empty(), |card| {
                card.child(markdown::prose(&self.prompt.description, at.clone()))
            })
            .children(command)
            .children(changed)
            .children(retry)
            .child(choices)
            .into_any_element()
    }
}

/// An answered prompt as one quiet line in a BORDER r12 frame: a MUTED glyph (no colour for a
/// past answer), the words, and the command in JBM caption, cut in its middle.
pub fn settled_row(
    glyph: &'static str,
    words: impl IntoElement,
    command: Option<String>,
) -> AnyElement {
    use crate::theme;
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(7.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border())
        .text_size(px(13.))
        .line_height(px(18.))
        .child(theme::icon(glyph, 14., theme::muted()))
        .child(if command.is_some() {
            div().flex_none().child(words)
        } else {
            div().flex_1().min_w_0().overflow_hidden().child(words)
        })
        .children(command.map(|command| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .font_family(theme::FONT_MONO)
                .text_size(px(12.))
                .text_color(theme::muted())
                .child(command)
        }))
        .into_any_element()
}
