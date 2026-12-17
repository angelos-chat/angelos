//! The top prompt notice: a floating container anchored at the top of the chat
//! column (over the header, taking no layout space) that only says a prompt waits in ANOTHER chat,
//! "Approval needed · Deploy chat". Clicking it opens that chat at the prompt; the open chat's own
//! prompts are answered in their cards. The core's `PromptNoticeBoard` picks, orders and
//! de-duplicates the notices; this file draws them.

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, BoxShadow, Context, FontWeight, KeyDownEvent, MouseButton, Rgba,
    SharedString, Window, div, point, prelude::*, px,
};
use hermes_core::{
    OpenChatPrompt, PromptNotice,
    design::{
        PromptNoticeTone, prompt_notice_pill_words, prompt_toast, prompt_toast_count_words,
        prompt_toast_minimised_after, tokens,
    },
};

use super::{Desktop, Key};
use crate::{chat_view, motion, theme, transcript::Transcript};

use super::toast_motion::{
    ToastFrame, ToastKeyCommand, ToastMotion, ToastSnapshot, chat_id, interpret_key, lip_count,
    surface_opacity, travel_y, visible_chat_ids,
};

/// The window's prompt notice state (minimised flag, arrival identities, enter/leave motion, and
/// the last measured height for the `-(height + 24)` slide). The notice has no body.
pub(crate) struct PromptToastState {
    motion: ToastMotion,
    height: Rc<Cell<f32>>,
    was_active: bool,
}

impl Default for PromptToastState {
    fn default() -> Self {
        Self {
            motion: ToastMotion::default(),
            height: Rc::new(Cell::new(0.)),
            was_active: false,
        }
    }
}

impl PromptToastState {
    pub fn is_minimised(&self) -> bool {
        self.motion.is_minimised()
    }

    pub fn minimise(&mut self) {
        self.motion.minimise();
    }

    pub fn expand(&mut self) {
        self.motion.expand();
    }

    /// Updates the minimised state via the shared core rule when the notices or their identities
    /// change (a newer approval generation is a new identity, so it expands again).
    pub fn sync_prompts(&mut self, identities: &[String]) {
        self.motion
            .sync_prompts(identities, prompt_toast_minimised_after);
    }

    /// The notice `identity` is the one drawn and fully visible (Return opens only what is seen).
    pub fn can_answer_identity(&self, identity: &str) -> bool {
        self.motion.can_answer_identity(identity)
    }
}

/// A chat's open prompts as the notice board takes them.
pub(crate) fn chat_prompts(chat_id: &str, title: &str, transcript: &Transcript) -> Vec<OpenChatPrompt> {
    // "Chat" is the placeholder of a chat with no title yet: the notice names only what waits.
    let title = if title == "Chat" { "" } else { title };
    transcript
        .open_chat_prompts()
        .into_iter()
        .map(|(prompt_id, kind, execution_generation)| OpenChatPrompt {
            chat_id: chat_id.to_owned(),
            chat_title: title.to_owned(),
            prompt_id,
            kind,
            execution_generation,
        })
        .collect()
}

/// The tone's colour: WARNING, DANGER, or the plain TEXT of the
/// app's non-alarming chrome on ACCENT_SOFT. No new token.
fn tone_colours(tone: PromptNoticeTone) -> (Rgba, Rgba) {
    let soft = |mut colour: Rgba| {
        colour.a = 0.16;
        colour
    };
    match tone {
        PromptNoticeTone::Warning => (theme::warning(), soft(theme::warning())),
        PromptNoticeTone::Danger => (theme::danger(), soft(theme::danger())),
        PromptNoticeTone::Neutral => (theme::text(), theme::accent_soft()),
    }
}

/// Drop shadow for the floating toast surface (`tokens::toast_shadow` + subtle contact shadow).
fn toast_shadows(dark: bool) -> Vec<BoxShadow> {
    let primary = tokens::toast_shadow(dark);
    let mut main = gpui::black();
    main.a = primary.opacity;
    let mut contact = gpui::black();
    contact.a = if dark { 0.30 } else { 0.06 };
    vec![
        BoxShadow {
            color: main,
            offset: point(px(0.), px(primary.y)),
            blur_radius: px(primary.blur),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: contact,
            offset: point(px(0.), px(2.)),
            blur_radius: px(8.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

/// The circular glyph badge in the notice's row (26 px) and minimised pill (22 px), in its tone.
fn glyph_badge(glyph: &'static str, tone: PromptNoticeTone, diameter: f32, icon_size: f32) -> gpui::Div {
    let (colour, fill) = tone_colours(tone);
    div()
        .size(px(diameter))
        .flex_none()
        .rounded_full()
        .bg(fill)
        .flex()
        .items_center()
        .justify_center()
        .child(theme::icon(glyph, icon_size, colour))
}

/// What the notice draws besides the motion's snapshot: the tone of its first notice.
#[derive(Clone, Copy)]
struct NoticeLook {
    tone: PromptNoticeTone,
}

/// Reusable floating toast container: anchors at the top of the chat column, centres up to
/// `TOAST_MAX_WIDTH` with `TOAST_SIDE_MARGIN` side insets, renders up to two stacked lips when
/// several notices wait, collapses to a pill when minimised, and animates enter/leave.
#[allow(clippy::too_many_arguments)]
fn toast_overlay(
    frame: &ToastFrame,
    look: NoticeLook,
    height_cell: Rc<Cell<f32>>,
    measured_height: f32,
    reduce_motion: bool,
    focus_handle: &gpui::FocusHandle,
    on_open: impl Fn(&mut Window, &mut App) + 'static,
    on_minimise: impl Fn(&mut Window, &mut App) + 'static,
    on_expand: impl Fn(&mut Window, &mut App) + 'static,
    on_key: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let dark = theme::is_dark();
    let y = travel_y(
        measured_height,
        tokens::TOAST_ENTER_EXTRA,
        frame.travel_progress,
        reduce_motion,
        frame.measuring,
    );
    let opacity = surface_opacity(frame.progress, reduce_motion, frame.measuring);
    let snapshot = &frame.snapshot;

    let slot: AnyElement = if snapshot.minimised {
        div()
            .id("prompt-toast-pill")
            .occlude()
            .on_mouse_down(MouseButton::Left, theme::keep_press)
            .role(gpui::Role::Button)
            .aria_label(snapshot.pill_words.clone())
            .max_w(px(tokens::TOAST_MAX_WIDTH))
            .py(px(5.))
            .pl(px(5.))
            .pr(px(12.))
            .rounded_full()
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface())
            .shadow(toast_shadows(dark))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .line_height(px(18.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text())
            .child(glyph_badge(snapshot.glyph, look.tone, 22., 12.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(snapshot.pill_words.clone())),
            )
            .when(frame.interactive, |pill| {
                pill.focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|pill| pill.bg(theme::surface_alt()))
                    .on_click(move |_, window, cx| on_expand(window, cx))
            })
            .into_any_element()
    } else {
        let chevron = div()
            .id("prompt-toast-minimise")
            .role(gpui::Role::Button)
            .aria_label("Minimise")
            .size(px(26.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, theme::keep_press)
            .child(theme::icon("chevron-up", 14., theme::faint()))
            .when(frame.interactive, |btn| {
                btn.focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|btn| btn.bg(theme::hover()))
                    .tooltip(theme::tooltip("Minimise (Esc)"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_minimise(window, cx)
                    })
            });

        let card = div()
            .id("prompt-toast")
            .relative()
            .occlude()
            .on_mouse_down(MouseButton::Left, theme::keep_press)
            .role(gpui::Role::Button)
            .aria_label(format!("{}. Open", snapshot.title))
            .rounded(px(tokens::TOAST_RADIUS))
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface())
            .py(px(10.))
            .pl(px(12.))
            .pr(px(10.))
            .shadow(toast_shadows(dark))
            .flex()
            .items_center()
            .gap(px(9.))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(theme::text())
            .child(glyph_badge(snapshot.glyph, look.tone, 26., 14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(SharedString::from(snapshot.title.clone())),
            )
            .when_some(snapshot.count_words.clone(), |row, words| {
                row.child(
                    theme::tabular(words)
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme::faint()),
                )
            })
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted())
                    .child("Open"),
            )
            .child(chevron)
            .when(frame.interactive, |card| {
                card.track_focus(focus_handle)
                    .focus_visible(|style| style.border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|card| card.bg(theme::surface_alt()))
                    .on_key_down(on_key)
                    .on_click(move |_, window, cx| on_open(window, cx))
            });

        // Up to two lips peeking beneath the card when several notices wait.
        div()
            .w_full()
            .relative()
            .when(snapshot.lips >= 2, |stack| {
                stack.child(
                    div()
                        .absolute()
                        .left(px(28.))
                        .right(px(28.))
                        .bottom(px(-13.))
                        .h(px(20.))
                        .rounded_b(px(16.))
                        .bg(theme::surface_alt())
                        .border_1()
                        .border_t_0()
                        .border_color(theme::border())
                        .opacity(0.45),
                )
            })
            .when(snapshot.lips >= 1, |stack| {
                stack.child(
                    div()
                        .absolute()
                        .left(px(14.))
                        .right(px(14.))
                        .bottom(px(-7.))
                        .h(px(20.))
                        .rounded_b(px(16.))
                        .bg(theme::surface_alt())
                        .border_1()
                        .border_t_0()
                        .border_color(theme::border())
                        .opacity(0.85),
                )
            })
            .child(card)
            .into_any_element()
    };

    let measured = height_cell;
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .pt(px(tokens::TOAST_TOP))
        .px(px(tokens::TOAST_SIDE_MARGIN))
        .flex()
        .justify_center()
        .child(
            div()
                .when(!snapshot.minimised, |wrap| wrap.w_full())
                .max_w(px(tokens::TOAST_MAX_WIDTH))
                .relative()
                .top(px(y))
                .opacity(opacity)
                // Preserve layout but skip painting and registering input handlers and tab stops.
                .when(frame.measuring, |wrap| wrap.invisible())
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(first) = bounds.first() {
                        measured.set(f32::from(first.size.height));
                    }
                })
                .child(slot),
        )
        .into_any_element()
}

impl Desktop {
    /// Every open prompt the window holds (the shown chat and the set-aside live ones, as the
    /// sidebar's needs-you marks read them), and the notices for those outside the chats on
    /// screen: the shown chat and the split pane's.
    pub(super) fn prompt_notices(&self) -> Vec<PromptNotice> {
        let mut prompts = Vec::new();
        let mut add = |key: &Key, chat: &super::chats::Chat| {
            if !self.is_gateway_paused(&key.0) {
                prompts.extend(chat_prompts(&chat_id(key), &chat.title, &chat.transcript));
            }
        };
        if self.session.is_some() {
            add(&self.chat.key(), &self.chat);
        }
        for (key, chat) in &self.live {
            add(key, chat);
        }
        let shown = self.session.is_some().then(|| self.chat.key());
        let visible = visible_chat_ids(shown.as_ref(), self.split.as_ref().map(|split| &split.key));
        self.notice_board.update(prompts, visible)
    }

    /// Expands the minimised notice (its pill).
    pub(super) fn expand_prompt_toast(&mut self, cx: &mut Context<Self>) {
        if self.notice_toast.is_minimised() {
            self.notice_toast.expand();
            cx.notify();
        }
    }

    /// Focuses the notice (⌥⌘↑), expanding it first if minimised. Ignored while a higher overlay
    /// (palette, modal, confirmation, menu, etc.) is open or nothing waits elsewhere.
    pub(super) fn focus_prompt_toast(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_modal_overlay(cx) || self.prompt_notices().is_empty() {
            return;
        }
        self.completions.clear();
        self.notice_toast.expand();
        window.focus(&self.toast_focus, cx);
        cx.notify();
    }

    /// Collapses the notice to its top pill and returns focus to the composer if focus was in it.
    pub(super) fn minimise_prompt_toast(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice_toast.minimise();
        if self.toast_focus.contains_focused(window, cx) {
            window.focus(&self.composer_focus(cx), cx);
        }
        cx.notify();
    }

    /// Opens the chat a notice points at and brings its prompt's card into view once it is there.
    pub(super) fn open_prompt_notice(&mut self, notice: &PromptNotice, cx: &mut Context<Self>) {
        let Some(key) = self.notice_keys.get(&notice.chat_id).cloned() else {
            return;
        };
        self.notice_reveal = Some((key.clone(), notice.prompt_id.clone()));
        self.open_alerted(key, cx);
        self.reveal_noticed_prompt();
    }

    /// The opened chat shows the noticed prompt's card: bring it to the middle, once.
    fn reveal_noticed_prompt(&mut self) {
        let Some((key, prompt_id)) = self.notice_reveal.clone() else {
            return;
        };
        if self.session.is_none() || self.chat.key() != key {
            if self.opening().is_none() && self.chat_for(&key).is_none() {
                self.notice_reveal = None;
            }
            return;
        }
        if let Some(row) = self.chat.transcript.open_prompt_row(&prompt_id) {
            self.chat.transcript.reveal(row);
            self.notice_reveal = None;
        } else if !self.chat.transcript.is_empty() {
            // Settled meanwhile: nothing to bring back.
            self.notice_reveal = None;
        }
    }

    /// Handles keyboard shortcuts while focus is on the notice: Return opens it, Esc minimises.
    fn handle_toast_key(
        &mut self,
        notice: &PromptNotice,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_modal_overlay(cx) {
            return;
        }
        let any_mod = event.keystroke.modifiers.modified();
        let container_focused = self.toast_focus.is_focused(window);
        match interpret_key(event.keystroke.key.as_str(), any_mod, event.is_held, container_focused) {
            Some(ToastKeyCommand::Minimise) => {
                cx.stop_propagation();
                self.minimise_prompt_toast(window, cx);
            }
            Some(ToastKeyCommand::Primary) if self.notice_toast.can_answer_identity(&notice.identity) => {
                cx.stop_propagation();
                self.open_prompt_notice(notice, cx);
            }
            _ => {}
        }
    }

    /// Renders the top prompt notice, or `None` when nothing waits in another chat and no leave
    /// animation is running.
    pub(super) fn prompt_toast(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.reveal_noticed_prompt();
        let notices = self.prompt_notices();
        self.notice_keys = std::iter::once(self.chat.key())
            .chain(self.live.keys().cloned())
            .chain(self.split.as_ref().map(|split| split.key.clone()))
            .map(|key| (chat_id(&key), key))
            .collect();
        let identities: Vec<String> = notices.iter().map(|n| n.identity.clone()).collect();
        self.notice_toast.sync_prompts(&identities);

        let minimised = self.notice_toast.is_minimised();
        let active = prompt_toast(notices.iter().map(|n| n.kind).collect(), minimised).and_then(|toast| {
            let notice = notices.get(toast.target as usize)?.clone();
            let snapshot = ToastSnapshot {
                glyph: chat_view::pending_glyph(notice.kind),
                title: notice.title.clone(),
                count_words: prompt_toast_count_words(toast),
                pill_words: prompt_notice_pill_words(toast, notice.title.clone()),
                lips: lip_count(toast.count),
                minimised: toast.minimised,
            };
            Some((notice, snapshot))
        });

        let want_active = active.is_some();
        if want_active && !self.notice_toast.was_active {
            // Clear any stale height from an earlier notice so frame 0 pre-measures freshly.
            self.notice_toast.height.set(0.);
        }
        self.notice_toast.was_active = want_active;
        if let Some((notice, _)) = &active {
            self.notice_look = notice.tone;
        }

        let reduced = theme::reduce_motion();
        let enter_ms = if reduced {
            motion::reduced(motion::MOVE)
        } else {
            motion::MOVE
        };
        let swap_ms = if reduced {
            motion::reduced(motion::QUICK)
        } else {
            motion::QUICK
        };

        let measured = self.notice_toast.height.get();
        let frame = self.notice_toast.motion.frame(
            cx.background_executor().now(),
            active
                .as_ref()
                .map(|(notice, snapshot)| (notice.identity.as_str(), snapshot.clone())),
            measured,
            reduced,
            Duration::from_millis(enter_ms),
            Duration::from_millis(swap_ms),
            |t| {
                if reduced {
                    theme::smooth()(t)
                } else {
                    theme::spring()(t)
                }
            },
        )?;

        if let Some(announcement) = &frame.announce {
            theme::announce(announcement);
        }
        if frame.animating {
            window.request_animation_frame();
        }

        let notice = active.map(|(notice, _)| notice);
        let height_cell = self.notice_toast.height.clone();
        let on_open = {
            let notice = notice.clone();
            cx.listener(move |this, _: &(), _, cx| {
                if let Some(notice) = &notice {
                    this.open_prompt_notice(notice, cx);
                }
            })
        };
        let on_minimise = cx.listener(|this, _: &(), window, cx| {
            this.minimise_prompt_toast(window, cx);
        });
        let on_expand = cx.listener(|this, _: &(), _, cx| {
            this.expand_prompt_toast(cx);
        });
        let on_key = cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if let Some(notice) = &notice {
                this.handle_toast_key(notice, event, window, cx);
            }
        });

        Some(toast_overlay(
            &frame,
            NoticeLook {
                tone: self.notice_look,
            },
            height_cell,
            measured,
            reduced,
            &self.toast_focus,
            move |window, cx| on_open(&(), window, cx),
            move |window, cx| on_minimise(&(), window, cx),
            move |window, cx| on_expand(&(), window, cx),
            on_key,
        ))
    }
}
