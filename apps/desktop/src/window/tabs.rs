//! Tabs and split view, as the Swift app has them: every opened chat has a tab (across
//! gateways); closing it detaches the chat; ⌘\ puts a second tab's chat beside the shown one.
//! The chat being typed in is `Desktop::chat`; the other pane shows a set-aside chat, which
//! keeps streaming, and a click there swaps the two.

use gpui::{Context, MouseButton, SharedString, Window, div, list, prelude::*, px};
use hermes_core::models::ConnectionStatus;

use super::{Confirm, Desktop, chats::Key, drag_area, mark_dot};
use crate::chat_open::{HistoryView, Reopen};
use crate::{
    gateway::{Request, SessionEdit},
    theme,
};

/// What a row of a chat's right-click menu does.
type Run = Box<dyn Fn(&mut Desktop, &mut Context<Desktop>)>;

/// The second pane: its chat, and whether it sits left of the one being typed in.
#[derive(Clone)]
pub struct Split {
    pub key: Key,
    pub left: bool,
}

struct TabDrag {
    key: Key,
    index: usize,
    title: SharedString,
}

struct TabPreview(SharedString);

impl gpui::Render for TabPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Keep the insertion edge visible above the preview.
        div()
            .relative()
            .top(px(30.))
            .max_w(px(200.))
            .h(px(26.))
            .px_2()
            .rounded(px(6.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .flex()
            .items_center()
            .font_family(theme::FONT_UI)
            .text_color(theme::text())
            .text_xs()
            .child(div().min_w_0().truncate().child(self.0.clone()))
    }
}

/// A chat on its way from the gateway.
pub struct Opening {
    pub started: std::time::Instant,
    pub revealed: bool,
    pub key: Key,
    pub title: gpui::SharedString,
    /// What it held when last read, if kept.
    pub preview: Option<crate::transcript::Transcript>,
    /// How Retry asks for it again; `None` when it waits on a connection instead.
    pub reopen: Option<Reopen>,
    /// Why the read failed: the kept copy stays on screen with it and Retry (§3o.B).
    pub failed: Option<String>,
    /// The chat itself is on screen, already loaded here (`Desktop::chat`): only the line shows
    /// over it while the gateway confirms it (§3o.B round 2).
    pub in_place: bool,
    /// The composer is this chat's while it loads (§3o.C): typing works over its copy or the grey
    /// shapes, and the words go with it when it lands. The shown chat keeps its words in its
    /// `draft` meanwhile. Not for the shown chat read again: the composer is its own.
    pub lent: bool,
    /// What was picked for it while it loads (core `held_picks`), applied once it is in. The
    /// shown chat read again holds its picks itself (`Chat::held`).
    pub held: hermes_core::design::HeldPicks,
    /// The models its picker offers meanwhile: its profile's.
    pub models: Option<Result<hermes_core::models::ModelOptions, String>>,
}

/// The id of a bot's chat before the gateway names it: no tab or row has it.
pub const UNNAMED: &str = "";

impl Desktop {
    pub(super) fn add_tab(&mut self, key: Key) {
        if !self.tabs.contains(&key) {
            self.tabs.push(key);
        }
    }

    /// Shows a chat that has a tab or a sidebar row, switching gateway when it is on another.
    pub(super) fn focus_chat(&mut self, key: Key, profile: String, cx: &mut Context<Self>) {
        self.leave_failed_open(cx);
        self.leave_active_draft(cx);
        let fresh = self.chat_for(&key).is_some_and(|chat| !chat.stale);
        if self.shows(&key) && fresh {
            self.close_group(cx);
            self.close_kanban(cx);
            return;
        }
        if !self.can_switch() {
            return;
        }
        self.previewed = None;
        // Taken before any gateway switch sets the shown chat aside.
        let previous = self.session.is_some().then(|| self.chat.key());
        if self.is_gateway_paused(&key.0) {
            if self.gateway.as_ref() != Some(&key.0) {
                self.connect_gateway(key.0.clone(), false, cx);
            }
            if self.unpark(&key, cx) {
                if self.split.as_ref().is_some_and(|split| split.key == key) {
                    self.split = self.split.take().zip(previous).map(|(split, key)| Split { key, left: !split.left });
                }
                self.notice = "Gateway is paused.".into();
            } else {
                self.park(cx);
                let cached = self.store.messages(&key.0, &key.1).unwrap_or_default();
                self.notice = if cached.is_empty() {
                    "Gateway is paused. No cached history for this chat."
                } else {
                    "Gateway is paused. Showing cached history."
                }.into();
                let mut chat = super::chats::Chat {
                    gateway: key.0.clone(), id: key.1.clone(), profile: profile.clone(),
                    title: self.title_of(&key).to_string(), stale: true, ..Default::default()
                };
                chat.transcript.load(cached);
                self.chat = chat;
                self.session = Some((key.1.clone(), profile));
                self.add_tab(key);
                self.close_group(cx);
                self.close_kanban(cx);
                self.completions.clear();
                self.busy = false;
                self.drop_opening(cx);
            }
            self.connected = false;
            self.update_composer(cx);
            self.sync_workspace(cx);
            return;
        }
        if self.gateway.as_ref() != Some(&key.0) {
            if matches!(self.statuses.get(&key.0), Some(ConnectionStatus::Connected)) {
                self.show_gateway(key.0.clone(), cx);
            } else {
                // Shown once the gateway is connected and its lists have arrived; the skeleton
                // stands in until then rather than an empty area.
                let title = self.title_of(&key);
                self.pending_show = Some((key.clone(), profile));
                self.connect(key.0.clone(), cx);
                if self.busy {
                    self.begin_opening(key, title, None, cx);
                }
                return;
            }
        }
        if fresh && self.unpark(&key, cx) {
            // Choosing the other pane's chat swaps which pane is typed in.
            if self.split.as_ref().is_some_and(|split| split.key == key) {
                self.split = self.split.take().zip(previous).map(|(split, key)| Split {
                    key,
                    left: !split.left,
                });
            }
        } else {
            let title = self.title_of(&key);
            let gateway = key.0.clone();
            let id = key.1.clone();
            let reopen = Reopen::Chat { profile: profile.clone() };
            self.open(
                Request::Open {
                    gateway,
                    id,
                    profile,
                },
                cx,
            );
            // Only once the request left: a skeleton with nothing coming would never end.
            if self.busy {
                self.close_group(cx);
                self.close_kanban(cx);
                self.completions.clear();
                self.begin_opening(key, title, Some(reopen), cx);
            }
        }
    }

    /// Switches to a chat on its way: the copy kept here, else the grey shapes.
    pub(super) fn begin_opening(
        &mut self,
        key: Key,
        title: SharedString,
        reopen: Option<Reopen>,
        cx: &mut Context<Self>,
    ) {
        let preview = self.preview(&key.0, &key.1);
        self.start_opening(key, title, reopen, preview, false, cx);
    }

    /// The shown chat, already loaded here, read again: it stays as it is under the line.
    pub(super) fn begin_opening_in_place(&mut self, reopen: Option<Reopen>, cx: &mut Context<Self>) {
        let (key, title) = (self.chat.key(), self.chat.title.clone().into());
        self.start_opening(key, title, reopen, None, true, cx);
    }

    /// A chat with nothing to show yet: the grey shapes under `title`.
    pub(super) fn begin_placeholder(
        &mut self,
        key: Key,
        title: SharedString,
        reopen: Option<Reopen>,
        cx: &mut Context<Self>,
    ) {
        self.start_opening(key, title, reopen, None, false, cx);
    }

    fn start_opening(
        &mut self,
        key: Key,
        title: SharedString,
        reopen: Option<Reopen>,
        preview: Option<crate::transcript::Transcript>,
        in_place: bool,
        cx: &mut Context<Self>,
    ) {
        // One chat opens at a time: one still held gives the composer back first.
        self.drop_opening(cx);
        let lent = !in_place && !self.shows(&key);
        if lent {
            self.lend_composer(&key, cx);
        }
        let started = std::time::Instant::now();
        if preview.is_none() && !in_place {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(super::switch_delay::DELAY)
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.busy
                        && let Some(opening) = &mut this.opening
                        && opening.started == started
                    {
                        opening.revealed = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.opening = Some(Opening {
            started,
            revealed: false,
            key,
            title,
            preview,
            reopen,
            failed: None,
            in_place,
            lent,
            held: Default::default(),
            models: None,
        });
    }

    /// The composer goes to the chat on its way (§3o.C): the shown chat's words wait in its
    /// `draft`, and the composer takes the words the arriving chat was set aside with.
    fn lend_composer(&mut self, key: &Key, cx: &mut Context<Self>) {
        let words = self
            .live
            .get_mut(key)
            .map(|chat| std::mem::take(&mut chat.draft))
            .unwrap_or_default();
        if self.session.is_some() {
            self.chat.draft = self.composer.read(cx).content.clone();
        }
        self.composer
            .update(cx, |input, cx| input.restore_draft(words, cx));
    }

    /// Whether the composer is lent to a chat on its way, held or not.
    pub(super) fn composer_lent(&self) -> bool {
        self.opening.as_ref().is_some_and(|opening| opening.lent)
    }

    /// The chat on screen that has the composer while it loads, or whose read failed (§3o.C).
    pub(super) fn lent_opening(&self) -> Option<&Opening> {
        self.opening().filter(|opening| opening.lent)
    }

    /// The chat on its way goes without landing: the composer goes back to the shown chat, and
    /// what was typed for the other waits in it when it is set aside here; otherwise it goes
    /// with what was picked, as a closed chat's do.
    pub(super) fn drop_opening(&mut self, cx: &mut Context<Self>) {
        let Some(opening) = self.opening.take() else { return };
        // Send follows the chat shown now.
        self.update_composer(cx);
        if !opening.lent {
            return;
        }
        let typed = self.composer.read(cx).content.clone();
        if let Some(chat) = self.live.get_mut(&opening.key)
            && chat.draft.is_empty()
        {
            chat.draft = typed;
        }
        let words = if self.session.is_some() {
            std::mem::take(&mut self.chat.draft)
        } else {
            String::new()
        };
        self.composer
            .update(cx, |input, cx| input.restore_draft(words, cx));
    }

    /// The chat on its way, or the kept copy of one whose read failed.
    pub(super) fn opening(&self) -> Option<&Opening> {
        self.opening
            .as_ref()
            .filter(|opening| self.busy || opening.failed.is_some())
    }

    /// What the chat area shows of the history (`chat_open`): the gateway's once it is here.
    pub(super) fn history_view(&self) -> HistoryView {
        match self.opening() {
            Some(opening) => HistoryView::of(
                opening.preview.is_some() || opening.in_place,
                opening.failed.is_none(),
                opening.failed.as_deref(),
            ),
            None => HistoryView::Live,
        }
    }

    /// Going elsewhere puts a failed read's kept copy away.
    pub(super) fn leave_failed_open(&mut self, cx: &mut Context<Self>) {
        if self.opening.as_ref().is_some_and(|opening| opening.failed.is_some()) {
            self.drop_opening(cx);
        }
    }

    /// Asks again for the chat whose read failed, keeping its copy on screen meanwhile.
    pub(super) fn retry_open(&mut self, cx: &mut Context<Self>) {
        let Some(opening) = self.opening.as_ref().filter(|opening| opening.failed.is_some()) else {
            return;
        };
        let Some(reopen) = opening.reopen.clone() else { return };
        let gateway = opening.key.0.clone();
        // The bot's chat is asked of the gateway the window lists; a chat by its own.
        if self.gateway.as_ref() != Some(&gateway)
            || self.is_gateway_paused(&gateway)
            || !self.can_switch()
        {
            return;
        }
        let request = match reopen {
            Reopen::Chat { profile } => Request::Open {
                gateway,
                id: opening.key.1.clone(),
                profile,
            },
            Reopen::Bot { name, canonical } => Request::OpenBot { name, canonical },
        };
        let Some(mut held) = self.opening.take() else { return };
        if self.open_request(request, cx) {
            held.failed = None;
        }
        self.opening = Some(held);
        cx.notify();
    }

    /// The name a chat goes by before it has loaded.
    pub(super) fn title_of(&self, key: &Key) -> gpui::SharedString {
        let held = self.chat_for(key).map(|chat| chat.title.clone());
        held.or_else(|| {
            self.profiles
                .iter()
                .flat_map(|group| group.sessions.iter().chain(&group.messaging))
                .find(|row| row.session_id == key.1)
                .map(|row| super::sidebar::row_title(row).to_owned())
        })
        .unwrap_or_else(|| "Chat".into())
        .into()
    }

    /// Switches which connected gateway the window lists, without a round trip.
    pub(super) fn show_gateway(&mut self, id: String, cx: &mut Context<Self>) {
        self.swap_gateway_context(id.clone(), cx);
        self.connected = true;
        self.notice.clear();
        self.sync_settings(cx);
        self.send(Request::ShowGateway(id.clone()), cx);
        self.probe_kanban(&id, cx);
        self.send(Request::Sync(id), cx);
    }

    pub(super) fn close_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        self.leave_active_draft(cx);
        let Some(index) = self.tabs.iter().position(|tab| tab == key) else {
            return;
        };
        let shown = self.shows(key);
        // Closing the shown chat moves to a neighbour, which waits while the window is busy.
        if shown && !self.can_switch() {
            return;
        }
        self.tabs.remove(index);
        if self.split.as_ref().is_some_and(|split| &split.key == key) {
            self.split = None;
        }
        let mut next = None;
        if shown {
            next = self
                .split
                .take()
                .map(|split| split.key)
                .or_else(|| self.tabs.get(index).cloned())
                .or_else(|| self.tabs.last().cloned());
            self.park(cx);
        }
        // Keep retained drafts and let any in-flight staging/send finish instead of cancelling it
        // silently; reopening the chat restores them (and resolves any still-running send).
        if let Some(removed) = self.live.remove(key) {
            self.detached_submits
                .stash(key.clone(), removed.profile, removed.submit);
        }
        self.badge.remove_session(key);
        self.workspace
            .update(cx, |panel, cx| panel.drop_chat_previews(key, cx));
        self.send(
            Request::Release {
                gateway: key.0.clone(),
                id: key.1.clone(),
            },
            cx,
        );
        if let Some(next) = next {
            let profile = self
                .live
                .get(&next)
                .map(|chat| chat.profile.clone())
                .unwrap_or_default();
            self.focus_chat(next, profile, cx);
        } else if shown {
            self.after_switch(cx);
        }
        cx.notify();
    }

    pub(super) fn close_shown_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            let key = self.chat.key();
            self.close_tab(&key, cx);
        } else if self.tabs.is_empty() {
            window.remove_window();
        }
    }

    pub(super) fn shown_tab(&self) -> Option<Key> {
        if self.groups.open.is_some() || self.kanban.open || self.settings_open {
            return None;
        }
        self.opening()
            .map(|opening| opening.key.clone())
            .or_else(|| self.session.is_some().then(|| self.chat.key()))
    }

    pub(super) fn move_tab(&mut self, offset: isize, cx: &mut Context<Self>) {
        let Some(key) = self.shown_tab() else { return };
        let Some(target) = self
            .tabs
            .iter()
            .position(|tab| *tab == key)
            .and_then(|index| index.checked_add_signed(offset))
            .and_then(|index| self.tabs.get(index))
            .cloned()
        else {
            return;
        };
        self.reorder_tab(&key, &target, cx);
    }

    fn reorder_tab(&mut self, key: &Key, target: &Key, cx: &mut Context<Self>) {
        if super::tab_order::reorder(&mut self.tabs, key, target) {
            cx.notify();
        }
    }

    /// The tab `offset` places from the shown one, wrapping round.
    pub(super) fn step_tab(&mut self, offset: isize, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        let count = self.tabs.len() as isize;
        let current = self
            .session
            .is_some()
            .then(|| self.chat.key())
            .and_then(|key| self.tabs.iter().position(|tab| *tab == key));
        let index = match current {
            Some(index) => (index as isize + offset).rem_euclid(count),
            None => 0,
        };
        let key = self.tabs[index as usize].clone();
        let profile = self
            .chat_for(&key)
            .map(|chat| chat.profile.clone())
            .unwrap_or_default();
        self.focus_chat(key, profile, cx);
    }

    pub(super) fn toggle_split(&mut self, cx: &mut Context<Self>) {
        if self.split.take().is_none() {
            let shown = self.session.is_some().then(|| self.chat.key());
            // The rightmost other tab.
            let other = self
                .tabs
                .iter()
                .rev()
                .find(|tab| Some(*tab) != shown.as_ref() && self.live.contains_key(*tab))
                .cloned();
            match (shown, other) {
                (Some(_), Some(key)) => {
                    if let Some(chat) = self.live.get_mut(&key) {
                        chat.unread = false;
                    }
                    self.split = Some(Split { key, left: false });
                }
                _ => self.notice = "Open a second chat to split the view.".into(),
            }
        }
        cx.notify();
    }

    /// Opens a chat in the other pane's place: it takes the typing side, and the chat that was
    /// shown moves beside it.
    pub(super) fn open_in_split(&mut self, key: Key, profile: String, cx: &mut Context<Self>) {
        let Some(shown) = self.session.is_some().then(|| self.chat.key()) else {
            self.focus_chat(key, profile, cx);
            return;
        };
        if shown == key {
            return;
        }
        self.focus_chat(key.clone(), profile, cx);
        if self.shows(&key) {
            self.split = Some(Split {
                key: shown,
                left: true,
            });
        } else {
            // It has to be read from the gateway first.
            self.pending_split = Some(shown);
        }
        cx.notify();
    }

    /// The right-click rows of a sidebar chat.
    pub(super) fn session_menu(
        &self,
        id: &str,
        profile: &str,
        title: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> Vec<theme::MenuEntry> {
        let Some(gateway) = self.gateway.clone() else {
            return Vec::new();
        };
        let window_entity = cx.weak_entity();
        let key = (gateway, id.to_owned());
        let (id, profile, title) = (id.to_owned(), profile.to_owned(), title.to_owned());
        let shown = self.shows(&key);
        let can_open = self.can_switch() && (self.connected || self.live.contains_key(&key));
        let can_edit = self.can_edit();
        // Each row runs against the window it was made for.
        let row = |icon: &'static str, label: &'static str, run: Run| {
            let window_entity = window_entity.clone();
            theme::entry(icon, label, move |_, cx| {
                let _ = window_entity.update(cx, |this, cx| {
                    run(this, cx);
                    cx.notify();
                });
            })
        };
        let (open_id, open_profile) = (id.clone(), profile.clone());
        let (split_key, split_profile) = (key.clone(), profile.clone());
        let (pin_id, pin_profile) = (id.clone(), profile.clone());
        let move_target = (id.clone(), profile.clone(), title.clone());
        let (archive_id, archive_profile) = (id.clone(), profile.clone());
        let (delete_id, delete_profile) = (id.clone(), profile.clone());
        vec![
            row(
                "message-square",
                "Open",
                Box::new(move |this, cx| this.open_chat(open_id.clone(), open_profile.clone(), cx)),
            )
            .enabled(can_open),
            row(
                "square-split-horizontal",
                "Open in split",
                Box::new(move |this, cx| {
                    this.open_in_split(split_key.clone(), split_profile.clone(), cx)
                }),
            )
            .enabled(can_open && !shown && self.session.is_some()),
            row(
                if pinned { "pin-off" } else { "pin" },
                if pinned { "Unpin" } else { "Pin" },
                Box::new(move |this, cx| {
                    this.edit_session(
                        pin_id.clone(),
                        pin_profile.clone(),
                        SessionEdit::Pin(!pinned),
                        cx,
                    )
                }),
            )
            .enabled(can_edit),
            row(
                "folder-input",
                "Move to project…",
                Box::new(move |this, cx| {
                    let (id, profile, title) = move_target.clone();
                    this.begin_move(id, None, profile, title, cx);
                }),
            )
            .enabled(can_edit),
            row(
                "archive",
                "Archive",
                Box::new(move |this, cx| {
                    this.edit_session(
                        archive_id.clone(),
                        archive_profile.clone(),
                        SessionEdit::Archive(true),
                        cx,
                    )
                }),
            )
            .enabled(can_edit),
            row(
                "trash-2",
                "Delete…",
                Box::new(move |this, _| {
                    this.confirm_delete = Some(Confirm::Chat {
                        id: delete_id.clone(),
                        profile: delete_profile.clone(),
                        title: title.clone(),
                    })
                }),
            )
            .enabled(can_edit),
            theme::entry("copy", "Copy session ID", move |_, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(id.clone()))
            }),
        ]
    }

    pub(super) fn tab_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.tabs.is_empty() {
            return None;
        }
        let shown = self.shown_tab();
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, key)| {
                let chat = self.chat_for(key)?;
                let selected = shown.as_ref() == Some(key);
                let beside = self.split.as_ref().is_some_and(|split| &split.key == key);
                let target = key.clone();
                let (focus, close) = (key.clone(), key.clone());
                let profile = chat.profile.clone();
                Some(
                    div()
                        .id(("tab", index))
                        .role(gpui::Role::Button)
                        .aria_label(chat.title.clone())
                        .aria_selected(selected)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.border_2().border_color(theme::accent()))
                        .h(px(26.))
                        .min_w_0()
                        .max_w(px(200.))
                        .flex_1()
                        .pl_2()
                        .pr_1()
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, theme::keep_press)
                        .on_drag(
                            TabDrag {
                                key: key.clone(),
                                index,
                                title: chat.title.clone().into(),
                            },
                            |drag, _, _, cx| cx.new(|_| TabPreview(drag.title.clone())),
                        )
                        .drag_over::<TabDrag>(move |style, drag, _, _| {
                            // Dropping places the dragged tab at this tab's current index.
                            if drag.index < index {
                                style.border_r_2().border_color(theme::accent())
                            } else if drag.index > index {
                                style.border_l_2().border_color(theme::accent())
                            } else {
                                style
                            }
                        })
                        .on_drop(cx.listener(move |this, drag: &TabDrag, _, cx| {
                            this.reorder_tab(&drag.key, &target, cx);
                        }))
                        .when(selected, |tab| tab.bg(theme::selected()))
                        .when(!selected, |tab| {
                            tab.text_color(theme::muted())
                                .hover(|tab| tab.bg(theme::hover()))
                        })
                        .when_some(self.mark(key), |tab, mark| tab.child(mark_dot(mark)))
                        .when(beside, |tab| {
                            tab.child(theme::icon("square-split-horizontal", 11., theme::muted()))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(chat.title.clone()),
                        )
                        .child(
                            div()
                                .id(("tab-close", index))
                                .role(gpui::Role::Button)
                                .aria_label(format!("Close tab {}", chat.title))
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                                .on_mouse_down(MouseButton::Left, theme::keep_press)
                                .size(px(16.))
                                .flex_none()
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|button| button.bg(theme::hover()))
                                .child(theme::icon("x", 11., theme::muted()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_tab(&close, cx);
                                })),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.focus_chat(focus.clone(), profile.clone(), cx);
                        })),
                )
            })
            .collect::<Vec<_>>();
        let can_split = self.split.is_some() || self.tabs.len() > 1;
        Some(
            drag_area(div())
                .h(px(36.))
                .flex_none()
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .border_b_1()
                .border_color(theme::border())
                .children(tabs)
                .child(div().flex_1())
                .child(
                    theme::icon_button(
                        "split",
                        "square-split-horizontal",
                        if self.split.is_some() {
                            "Close split (⌘\\)"
                        } else {
                            "Split view (⌘\\)"
                        },
                        self.split.is_some(),
                        can_split,
                    )
                    .when(can_split, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.toggle_split(cx)))
                    }),
                )
                .into_any_element(),
        )
    }

    /// In split view the other pane can be on a different gateway. Focus it
    /// before creating so the existing gateway selection and create stay in order.
    pub(super) fn header_new_chat_button(
        &self,
        id: &'static str,
        chat: &super::chats::Chat,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let key = chat.key();
        let profile = chat.profile.clone();
        let enabled = !chat.stale && self.can_switch();
        let label = if profile.is_empty() || profile == "default" {
            "New chat".to_string()
        } else {
            let name = self.owner_spec(&key.0, &profile).name;
            format!("New chat with {name}. Fresh context. Keeps {name}’s memory and skills.")
        };
        theme::icon_button(id, "plus", "New chat", false, enabled)
            .size(px(30.))
            .rounded_full()
            .bg(theme::surface_alt())
            .aria_label(label.clone())
            .tooltip(theme::tooltip(label))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(enabled, |button| {
                button.on_click(cx.listener(move |this, _, window, cx| {
                    if !this.shows(&key) {
                        this.focus_chat(key.clone(), profile.clone(), cx);
                    }
                    if this.shows(&key) && this.can_switch() {
                        let owner = if profile.trim().is_empty() {
                            "default".to_owned()
                        } else {
                            profile.clone()
                        };
                        this.open_draft(Some(owner), None, None, None, cx);
                        window.focus(&this.composer_focus(cx), cx);
                    }
                }))
            })
            .into_any_element()
    }

    /// The second pane's chat, if the view is split: its transcript, live.
    pub(super) fn split_pane(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let split = self.split.clone()?;
        let chat = self.live.get(&split.key)?;
        let key = split.key.clone();
        let history = list(
            chat.transcript.list.clone(),
            cx.processor(move |this, index: usize, _, cx| match this.live.get(&key) {
                // Answering and opening files happen once the pane is the one being used.
                Some(chat) => {
                    let bot_mark = this.owner_spec(&chat.gateway, &chat.profile);
                    chat.transcript.render_row(
                        index,
                        false,
                        false,
                        false,
                        crate::transcript::MediaContext {
                            gateway: &chat.gateway,
                            cwd: chat.cwd.as_deref(),
                        },
                        Some(&bot_mark),
                        cx,
                        |_, _, _| {},
                    )
                }
                None => div().into_any_element(),
            }),
        )
        .size_full();
        let (focus, profile) = (split.key.clone(), chat.profile.clone());
        let background_bar = self.background_bar(chat, true, cx);
        let title = SharedString::from(chat.title.clone());
        let status = chat.header_status_text();
        let mut owner = self.owner_spec(&chat.gateway, &chat.profile);
        owner.status = hermes_core::BotRowStatus {
            working: chat.streaming,
            needs_you: chat.transcript.waiting() > 0,
            error: chat.transcript.ends_in_error(),
            ..Default::default()
        };
        let prompt = if chat.draft.trim().is_empty() {
            SharedString::from("Click to type here")
        } else {
            SharedString::from(chat.draft.clone())
        };
        Some(
            div()
                .id("split-pane")
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .when(split.left, |pane| pane.border_r_1())
                .when(!split.left, |pane| pane.border_l_1())
                .border_color(theme::border())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.focus_chat(focus.clone(), profile.clone(), cx);
                        window.focus(&this.composer_focus(cx), cx);
                    }),
                )
                .child(
                    div()
                        .h(px(52.))
                        .flex_none()
                        .px_4()
                        .border_b_1()
                        .border_color(theme::border())
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(theme::muted())
                        .when_some(self.mark(&split.key), |header, mark| {
                            header.child(mark_dot(mark))
                        })
                        .child(super::chat_header_title(
                            title,
                            crate::bot_mark::bot_mark(owner, 30.),
                            status,
                            Some(theme::muted()),
                            std::iter::empty(),
                        ))
                        .child(self.header_new_chat_button("new-split-chat", chat, cx))
                        .child(
                            theme::icon_button(
                                "close-split",
                                "x",
                                "Close split",
                                false,
                                true,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.split = None;
                                cx.notify();
                            })),
                        ),
                )
                .child(div().flex_1().min_h_0().child(history))
                .children(background_bar.map(|bar| div().mx(px(20.)).mb(px(6.)).child(bar)))
                .child(
                    div()
                        .mx(px(20.))
                        .mb(px(14.))
                        .p(px(10.))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(theme::border())
                        .text_color(theme::faint())
                        .truncate()
                        .child(prompt),
                )
                .into_any_element(),
        )
    }
}

/// §3o.B: a chat opens at once from the copy kept here, says it is loading new messages, waits
/// to send until the gateway's history is in, and keeps the copy with Retry when the read fails.
#[cfg(test)]
mod open_from_copy_tests {
    use gpui::{AppContext, TestAppContext};
    use hermes_core::models::{SessionSnapshot, TranscriptMessage};
    use hermes_core::{BotSession, RosterBot};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::super::Desktop;
    use crate::chat_open::HistoryView;
    use crate::gateway::{Request, Update};

    fn said(role: &str, text: &str) -> TranscriptMessage {
        serde_json::from_value(serde_json::json!({ "role": role, "text": text })).unwrap()
    }

    fn snapshot(id: &str, profile: &str, messages: Vec<TranscriptMessage>) -> SessionSnapshot {
        SessionSnapshot {
            session_id: id.into(),
            stored_session_id: None,
            profile: profile.into(),
            running: false,
            revision: None,
            execution_generation: None,
            message_count: Some(messages.len() as u32),
            messages,
            pending: Vec::new(),
            info: Default::default(),
            open_prompts: Vec::new(),
        }
    }

    fn bot(name: &str, known: Option<(&str, Option<&str>)>) -> RosterBot {
        let mut profile = hermes_core::ProfileSummary::named(name, false);
        profile.canonical_session = known.map(|(id, tip)| BotSession {
            id: id.into(),
            resolved_id: tip.map(str::to_owned),
            title: Some("Bot Chat".into()),
            root_title: None,
            preview: None,
            last_active: None,
            message_count: None,
            live_message_count: None,
        });
        RosterBot {
            gateway_id: "gw-1".into(),
            gateway_name: "Home".into(),
            profile,
            hermes_handle_taken: false,
            reachable: true,
        }
    }

    /// A window on gateway `gw-1`, showing chat `before`, and what it asks the gateway.
    fn window(
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Desktop>, UnboundedReceiver<Request>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(path, None, cx);
            (d.requests, d.connected, d.gateway) = (tx, true, Some("gw-1".into()));
            d.receive(
                Update::Opened(
                    "gw-1".into(),
                    Box::new(snapshot("before", "default", vec![said("user", "earlier")])),
                ),
                None,
                cx,
            );
            d
        });
        (view, rx, dir)
    }

    fn requests(rx: &mut UnboundedReceiver<Request>) -> Vec<Request> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn kept(d: &Desktop) -> Vec<String> {
        d.opening()
            .and_then(|opening| opening.preview.as_ref())
            .map(|preview| preview.said())
            .unwrap_or_default()
    }

    #[gpui::test]
    fn a_known_bot_chat_opens_from_the_copy_before_the_gateway_answers(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "tip", &[said("user", "saved")]);
            d.open_bot_chat(&bot("atlas", Some(("root", Some("tip")))), cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::OpenBot { name, canonical } if name == "atlas" && canonical.as_deref() == Some("root"))));
            // On screen before the gateway answers, under the line, and sending waits.
            assert_eq!(d.opening().map(|o| o.key.1.as_str()), Some("tip"));
            assert_eq!(kept(d), ["user: saved"]);
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            assert!(!d.history_view().send_ready());
            assert!(!d.composer.read(cx).submit_enabled);
            assert!(d.notice.is_empty(), "the screen says it is loading, not the status line");

            let live = snapshot("tip", "atlas", vec![said("user", "saved"), said("user", "new")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(d.history_view(), HistoryView::Live);
            assert!(d.opening().is_none());
            assert_eq!(d.chat.transcript.said(), ["user: saved", "user: new"]);
            assert!(d.composer.read(cx).submit_enabled);
        });
    }

    #[gpui::test]
    fn a_known_bot_chat_with_no_copy_shows_the_skeleton(cx: &mut TestAppContext) {
        let (view, _rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.open_bot_chat(&bot("atlas", Some(("root", None))), cx);
            assert_eq!(d.opening().map(|o| o.key.1.as_str()), Some("root"));
            assert_eq!(d.history_view(), HistoryView::Skeleton);
            assert!(!d.history_view().send_ready());
        });
    }

    #[gpui::test]
    fn a_failed_bot_open_keeps_the_copy_with_the_failure_and_retry_loads_it(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "tip", &[said("user", "saved")]);
            d.open_bot_chat(&bot("atlas", Some(("root", Some("tip")))), cx);
            requests(&mut rx);
            d.receive(Update::Failed("Could not open the bot's chat. Try again.".into()), None, cx);
            assert_eq!(
                d.history_view(),
                HistoryView::LoadNewFailed("Could not open the bot's chat. Try again.".into())
            );
            assert_eq!(kept(d), ["user: saved"], "the copy stays on screen");
            assert!(d.notice.is_empty(), "the reason is said over the copy");
            assert!(!d.composer.read(cx).submit_enabled, "sending still waits");

            d.retry_open(cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::OpenBot { name, canonical } if name == "atlas" && canonical.as_deref() == Some("root"))));
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            assert_eq!(kept(d), ["user: saved"]);

            let live = snapshot("tip", "atlas", vec![said("user", "saved"), said("user", "new")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(d.history_view(), HistoryView::Live);
            assert_eq!(d.chat.transcript.said(), ["user: saved", "user: new"]);
        });
    }

    #[gpui::test]
    fn a_copy_of_an_older_chat_gives_way_to_the_chat_the_gateway_names(cx: &mut TestAppContext) {
        let (view, _rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "tip", &[said("user", "saved")]);
            d.open_bot_chat(&bot("atlas", Some(("root", Some("tip")))), cx);
            let moved = snapshot("newer", "atlas", vec![said("user", "moved")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(moved)), None, cx);
            assert!(d.opening().is_none());
            assert_eq!(d.chat.id, "newer");
            assert_eq!(d.chat.transcript.said(), ["user: moved"]);
        });
    }

    fn no_unnamed_tab(d: &Desktop) -> bool {
        !d.tabs.iter().any(|tab| tab.1.is_empty())
    }

    #[gpui::test]
    fn a_bot_with_no_known_chat_shows_the_skeleton_then_the_chat_the_gateway_names(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            let tabs = d.tabs.clone();
            d.open_bot_chat(&bot("atlas", None), cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::OpenBot { name, canonical: None } if name == "atlas")));
            // Switched at once: the grey shapes under the bot's name, nothing to send to.
            assert_eq!(d.opening().map(|o| o.key.1.as_str()), Some(super::UNNAMED));
            assert_eq!(d.history_view(), HistoryView::Skeleton);
            assert!(kept(d).is_empty());
            assert!(d.notice.is_empty(), "the screen says it is loading, not the status line");
            assert!(!d.composer.read(cx).submit_enabled);
            assert_eq!(d.tabs, tabs, "no tab before the gateway names the chat");

            let made = snapshot("made", "atlas", Vec::new());
            d.receive(Update::Opened("gw-1".into(), Box::new(made)), None, cx);
            assert!(d.opening().is_none());
            assert_eq!(d.chat.id, "made");
            assert_eq!(d.history_view(), HistoryView::Live);
            assert!(no_unnamed_tab(d));
            assert_eq!(d.tabs.len(), tabs.len() + 1);
        });
    }

    #[gpui::test]
    fn a_failed_bot_open_with_nothing_kept_stays_with_the_failure_and_retry_opens_it(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            let tabs = d.tabs.clone();
            d.open_bot_chat(&bot("atlas", None), cx);
            requests(&mut rx);
            d.receive(Update::Failed("Could not open the bot's chat. Try again.".into()), None, cx);
            assert_eq!(
                d.history_view(),
                HistoryView::Failed("Could not open the bot's chat. Try again.".into())
            );
            assert!(d.opening().is_some(), "the bot's chat stays on screen with the failure");
            assert_eq!(d.chat.id, "before", "the chat shown before is not written to");
            assert!(d.notice.is_empty(), "the reason is said in the chat");
            assert!(!d.composer.read(cx).submit_enabled);
            assert_eq!(d.tabs, tabs, "no tab is left behind");

            d.retry_open(cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::OpenBot { name, canonical: None } if name == "atlas")));
            assert_eq!(d.history_view(), HistoryView::Skeleton);
            let made = snapshot("made", "atlas", vec![said("user", "hello")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(made)), None, cx);
            assert_eq!(d.history_view(), HistoryView::Live);
            assert_eq!(d.chat.id, "made");
            assert!(no_unnamed_tab(d));
        });
    }

    #[gpui::test]
    fn a_bot_chat_already_open_in_another_tab_is_switched_to_at_once(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            let tip = snapshot("tip", "atlas", vec![said("user", "hi")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(tip)), None, cx);
            d.focus_chat(("gw-1".into(), "before".into()), "default".into(), cx);
            assert_eq!(d.chat.id, "before");
            requests(&mut rx);

            d.open_bot_chat(&bot("atlas", Some(("root", Some("tip")))), cx);
            // The chat itself, at once, under the line; the worker is told before it opens.
            assert!(d.shows(&("gw-1".into(), "tip".into())));
            assert_eq!(d.chat.transcript.said(), ["user: hi"]);
            assert!(d.opening().is_some_and(|o| o.in_place));
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            assert!(!d.composer.read(cx).submit_enabled);
            assert!(d.notice.is_empty());
            let asked = requests(&mut rx);
            let focus = asked.iter().position(|request| {
                matches!(request, Request::Focus { id, .. } if id == "tip")
            });
            let open = asked.iter().position(|request| {
                matches!(request, Request::OpenBot { name, .. } if name == "atlas")
            });
            assert!(focus.is_some() && open.is_some() && focus < open, "Focus, then OpenBot");

            let live = snapshot("tip", "atlas", vec![said("user", "hi"), said("user", "new")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(d.history_view(), HistoryView::Live);
            assert!(d.opening().is_none());
            assert_eq!(d.chat.transcript.said(), ["user: hi", "user: new"]);
            assert!(d.composer.read(cx).submit_enabled);
            assert_eq!(d.tabs.iter().filter(|tab| tab.1 == "tip").count(), 1);
        });
    }

    #[gpui::test]
    fn the_bot_chat_already_shown_stays_under_the_line_and_a_failure_keeps_it(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            let tip = snapshot("tip", "atlas", vec![said("user", "hi")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(tip)), None, cx);
            requests(&mut rx);
            d.open_bot_chat(&bot("atlas", Some(("root", Some("tip")))), cx);
            assert!(d.shows(&("gw-1".into(), "tip".into())));
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            d.receive(Update::Failed("Refused".into()), None, cx);
            assert_eq!(d.history_view(), HistoryView::LoadNewFailed("Refused".into()));
            assert!(d.shows(&("gw-1".into(), "tip".into())));
            assert_eq!(d.chat.transcript.said(), ["user: hi"]);
            d.retry_open(cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::OpenBot { name, .. } if name == "atlas")));
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
        });
    }

    #[gpui::test]
    fn a_bot_chat_held_under_another_profile_is_not_shown_as_the_bots(cx: &mut TestAppContext) {
        let (view, _rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            let held = snapshot("tip", "default", vec![said("user", "theirs")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(held)), None, cx);
            d.focus_chat(("gw-1".into(), "before".into()), "default".into(), cx);
            d.open_bot_chat(&bot("atlas", Some(("root", Some("tip")))), cx);
            // Switched at once, but to the grey shapes: the held rows are another profile's.
            assert_eq!(d.opening().map(|o| o.key.1.as_str()), Some(super::UNNAMED));
            assert_eq!(d.history_view(), HistoryView::Skeleton);
            assert!(kept(d).is_empty());
            assert_eq!(d.chat.id, "before");
            let live = snapshot("tip", "atlas", vec![said("user", "mine")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(d.chat.id, "tip");
            assert_eq!(d.chat.profile, "atlas");
            assert!(no_unnamed_tab(d));
        });
    }

    #[gpui::test]
    fn the_shown_chat_read_again_after_a_gap_stays_under_the_line(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            requests(&mut rx);
            d.receive(
                Update::Event("gw-1".into(), "before".into(), hermes_core::models::SessionEvent::ReplayGap),
                None,
                cx,
            );
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::Open { id, .. } if id == "before")));
            assert!(d.shows(&("gw-1".into(), "before".into())));
            assert!(d.opening().is_some_and(|o| o.in_place));
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            assert!(!d.composer.read(cx).submit_enabled);
            let live = snapshot("before", "default", vec![said("user", "earlier")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(d.history_view(), HistoryView::Live);
        });
    }

    #[gpui::test]
    fn a_regular_chat_opens_from_the_copy_and_a_failed_read_keeps_it_with_retry(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "other", &[said("user", "saved")]);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::Open { id, profile, .. } if id == "other" && profile == "default")));
            assert_eq!(kept(d), ["user: saved"]);
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            assert!(!d.composer.read(cx).submit_enabled);
            assert!(d.notice.is_empty(), "the screen says it is loading, not the status line");

            d.receive(Update::Failed("Refused".into()), None, cx);
            assert_eq!(d.history_view(), HistoryView::LoadNewFailed("Refused".into()));
            assert_eq!(kept(d), ["user: saved"]);

            d.retry_open(cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::Open { id, profile, .. } if id == "other" && profile == "default")));
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            let live = snapshot("other", "default", vec![said("user", "saved"), said("user", "new")]);
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(d.history_view(), HistoryView::Live);
            assert_eq!(d.chat.transcript.said(), ["user: saved", "user: new"]);
        });
    }

    #[gpui::test]
    fn a_regular_chat_with_no_copy_shows_the_skeleton_and_a_failure_goes_back(
        cx: &mut TestAppContext,
    ) {
        let (view, _rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            assert_eq!(d.history_view(), HistoryView::Skeleton);
            d.receive(Update::Failed("Refused".into()), None, cx);
            assert!(d.opening().is_none());
            assert_eq!(d.history_view(), HistoryView::Live);
            assert_eq!(d.chat.id, "before");
            assert_eq!(d.notice, "Refused");
        });
    }

    #[gpui::test]
    fn going_elsewhere_puts_a_failed_copy_away(cx: &mut TestAppContext) {
        let (view, _rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "other", &[said("user", "saved")]);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            d.receive(Update::Failed("Refused".into()), None, cx);
            assert!(d.opening().is_some());
            d.focus_chat(("gw-1".into(), "before".into()), "default".into(), cx);
            assert!(d.opening().is_none());
            assert_eq!(d.chat.id, "before");
            assert_eq!(d.history_view(), HistoryView::Live);
        });
    }

    // §3o.C: the composer stays usable while a chat loads its new messages.

    use crate::composing::{ComposeDone, ComposeWork};

    fn type_in(d: &mut Desktop, words: &str, cx: &mut gpui::Context<Desktop>) {
        d.composer
            .update(cx, |input, cx| input.restore_draft(words.into(), cx));
    }

    fn typed(d: &Desktop, cx: &gpui::Context<Desktop>) -> String {
        d.composer.read(cx).content.clone()
    }

    /// The model, effort and fast mode changes asked of the gateway, in order.
    fn settings(asked: &[Request]) -> Vec<String> {
        asked
            .iter()
            .filter_map(|request| match request {
                Request::Compose { id, work: ComposeWork::Model { model, .. }, .. } => {
                    Some(format!("{id} model {model}"))
                }
                Request::Compose { id, work: ComposeWork::Reasoning(effort), .. } => {
                    Some(format!("{id} effort {effort}"))
                }
                Request::Compose { id, work: ComposeWork::Fast(on), .. } => Some(format!("{id} fast {on}")),
                _ => None,
            })
            .collect()
    }

    fn answer(d: &mut Desktop, id: &str, done: ComposeDone, cx: &mut gpui::Context<Desktop>) {
        let update = Update::Composed(Box::new(done));
        d.receive(Update::For(("gw-1".into(), id.into()), Box::new(update)), None, cx);
    }

    fn running(id: &str, model: &str, effort: &str) -> SessionSnapshot {
        let mut live = snapshot(id, "default", vec![said("user", "saved"), said("user", "new")]);
        live.info.model = Some(model.into());
        live.info.reasoning_effort = Some(effort.into());
        live
    }

    #[gpui::test]
    fn typing_works_while_a_chat_loads_and_the_loading_mark_stands_in_for_send(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            type_in(d, "for before", cx);
            d.store.save_messages("gw-1", "other", &[said("user", "saved")]);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            assert_eq!(d.history_view(), HistoryView::LoadingNew);
            assert!(d.opening().is_some_and(|o| o.lent), "the composer is the arriving chat's");
            assert_eq!(typed(d, cx), "", "the arriving chat's own words");
            assert_eq!(d.chat.draft, "for before", "the shown chat keeps its words");
            type_in(d, "typed while it loads", cx);
            assert!(d.send_loading(), "the loading mark stands in Send's place");
            assert!(!d.composer.read(cx).submit_enabled, "Return sends nothing");
            requests(&mut rx);

            d.receive(Update::Opened("gw-1".into(), Box::new(running("other", "m", "low"))), None, cx);
            assert_eq!(d.chat.id, "other");
            assert_eq!(typed(d, cx), "typed while it loads", "the words go with the chat");
            assert!(!d.send_loading());
            assert!(d.composer.read(cx).submit_enabled, "Send is back once the history is in");
            assert_eq!(d.live[&("gw-1".to_owned(), "before".to_owned())].draft, "for before");
            assert!(settings(&requests(&mut rx)).is_empty());
        });
    }

    #[gpui::test]
    fn picks_made_during_the_load_show_at_once_and_go_once_the_history_is_in(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "other", &[said("user", "saved")]);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            requests(&mut rx);
            // Picked in another order than the core's.
            assert!(d.compose(ComposeWork::Fast(true), cx));
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            assert!(d.compose(ComposeWork::Model { model: "picked".into(), provider: "acme".into() }, cx));
            let shown = d.shown_settings();
            assert_eq!(shown.model.as_deref(), Some("picked"), "the pick shows at once");
            assert_eq!(shown.reasoning_effort.as_deref(), Some("high"));
            assert_eq!(shown.fast, Some(true));
            assert!(settings(&requests(&mut rx)).is_empty(), "nothing is set before the history is in");

            d.receive(Update::Opened("gw-1".into(), Box::new(running("other", "history", "low"))), None, cx);
            assert_eq!(settings(&requests(&mut rx)), ["other model picked"], "one at a time");
            assert_eq!(d.chat.model.as_deref(), Some("history"), "the history is in");
            assert_eq!(d.shown_settings().model.as_deref(), Some("picked"), "the pick wins on screen");
            assert!(d.send_loading(), "Send waits for the picks");
            assert!(!d.composer.read(cx).submit_enabled);

            let applied = ComposeDone::Model {
                model: "picked".into(),
                provider: "acme".into(),
                status: "applied".into(),
                message: None,
            };
            answer(d, "other", applied, cx);
            assert_eq!(settings(&requests(&mut rx)), ["other effort high"]);
            answer(d, "other", ComposeDone::Reasoning("high".into()), cx);
            assert_eq!(settings(&requests(&mut rx)), ["other fast true"]);
            answer(d, "other", ComposeDone::Fast(true), cx);
            assert!(settings(&requests(&mut rx)).is_empty(), "once each");
            assert_eq!(d.chat.model.as_deref(), Some("picked"));
            assert_eq!(d.chat.effort.as_deref(), Some("high"));
            assert!(d.chat.fast);
            assert!(!d.send_loading());
            assert!(d.composer.read(cx).submit_enabled);
        });
    }

    #[gpui::test]
    fn a_pick_under_a_bots_placeholder_goes_to_the_chat_the_gateway_names(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.open_bot_chat(&bot("atlas", None), cx);
            assert_eq!(d.opening().map(|o| o.key.1.as_str()), Some(super::UNNAMED));
            type_in(d, "hi there", cx);
            assert!(d.compose(ComposeWork::Model { model: "picked".into(), provider: "acme".into() }, cx));
            assert!(settings(&requests(&mut rx)).is_empty());
            d.receive(Update::Opened("gw-1".into(), Box::new(snapshot("made", "atlas", Vec::new()))), None, cx);
            assert_eq!(d.chat.id, "made");
            assert_eq!(typed(d, cx), "hi there", "what was typed moves to the chat");
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::Compose { id, profile, work: ComposeWork::Model { model, .. }, .. }
                    if id == "made" && profile == "atlas" && model == "picked")));
        });
    }

    #[gpui::test]
    fn picks_never_go_to_a_chat_of_another_profile(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.open_bot_chat(&bot("atlas", None), cx);
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            requests(&mut rx);
            d.receive(Update::Opened("gw-1".into(), Box::new(snapshot("theirs", "default", Vec::new()))), None, cx);
            assert_eq!(d.chat.id, "theirs");
            assert!(settings(&requests(&mut rx)).is_empty(), "the bot's pick is not another profile's");
            assert!(!d.send_loading());
            assert!(d.composer.read(cx).submit_enabled);
        });
    }

    #[gpui::test]
    fn a_failed_read_keeps_the_words_and_picks_and_retry_applies_them(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            type_in(d, "for before", cx);
            // Nothing kept: without words or picks a failure gives the chat shown before back.
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            assert_eq!(d.history_view(), HistoryView::Skeleton);
            type_in(d, "words", cx);
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            d.receive(Update::Failed("Refused".into()), None, cx);
            assert_eq!(d.history_view(), HistoryView::Failed("Refused".into()), "it waits for Retry");
            assert_eq!(typed(d, cx), "words");
            assert_eq!(d.shown_settings().reasoning_effort.as_deref(), Some("high"));
            assert!(!d.send_loading(), "a failed read keeps its Retry, not the loading mark");
            assert!(!d.composer.read(cx).submit_enabled);
            requests(&mut rx);

            d.retry_open(cx);
            assert!(requests(&mut rx).iter().any(|request| matches!(request,
                Request::Open { id, .. } if id == "other")));
            d.receive(Update::Opened("gw-1".into(), Box::new(running("other", "m", "low"))), None, cx);
            assert_eq!(typed(d, cx), "words");
            assert_eq!(settings(&requests(&mut rx)), ["other effort high"]);
            assert_eq!(d.live[&("gw-1".to_owned(), "before".to_owned())].draft, "for before");
        });
    }

    #[gpui::test]
    fn a_pick_the_gateway_refuses_says_so_and_the_pill_shows_the_gateways_value_again(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "other", &[said("user", "saved")]);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            assert!(d.compose(ComposeWork::Model { model: "picked".into(), provider: "acme".into() }, cx));
            d.receive(Update::Opened("gw-1".into(), Box::new(running("other", "history", "low"))), None, cx);
            assert_eq!(settings(&requests(&mut rx)), ["other model picked"]);
            answer(d, "other", ComposeDone::Failed { message: "Unknown model".into(), text: None }, cx);
            assert_eq!(d.notice, "Unknown model", "said as the picker says it");
            assert_eq!(d.shown_settings().model.as_deref(), Some("history"), "the gateway's value again");
            assert!(d.composer.read(cx).submit_enabled);
        });
    }

    #[gpui::test]
    fn a_guarded_model_picked_during_the_load_asks_as_the_picker_does(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.store.save_messages("gw-1", "other", &[said("user", "saved")]);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            assert!(d.compose(ComposeWork::Model { model: "big".into(), provider: "acme".into() }, cx));
            d.receive(Update::Opened("gw-1".into(), Box::new(running("other", "history", "low"))), None, cx);
            assert_eq!(settings(&requests(&mut rx)), ["other model big"]);
            let asks = ComposeDone::Model {
                model: "big".into(),
                provider: "acme".into(),
                status: "confirmation_required".into(),
                message: Some("Costly".into()),
            };
            answer(d, "other", asks, cx);
            assert_eq!(
                d.chat.model_confirmation,
                Some(("big".into(), Some("acme".into()), "Costly".into())),
                "asks as the picker does"
            );
            assert_eq!(d.shown_settings().model.as_deref(), Some("history"), "until the yes");
            assert!(d.composer.read(cx).submit_enabled);
        });
    }

    #[gpui::test]
    fn leaving_a_chat_that_did_not_open_drops_its_picks_and_gives_the_words_back(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            type_in(d, "for before", cx);
            d.focus_chat(("gw-1".into(), "other".into()), "default".into(), cx);
            type_in(d, "words", cx);
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            d.receive(Update::Failed("Refused".into()), None, cx);
            assert!(d.opening().is_some());
            d.focus_chat(("gw-1".into(), "before".into()), "default".into(), cx);
            assert!(d.opening().is_none(), "left, as a closed chat");
            assert_eq!(typed(d, cx), "for before", "the shown chat's words come back");
            assert!(settings(&requests(&mut rx)).is_empty(), "its picks went with it");
            assert!(d.composer.read(cx).submit_enabled);
        });
    }

    #[gpui::test]
    fn a_live_chat_still_sends_its_picks_at_once(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            requests(&mut rx);
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            assert_eq!(settings(&requests(&mut rx)), ["before effort high"]);
            assert!(!d.send_loading());
        });
    }

    #[gpui::test]
    fn the_shown_chat_read_again_holds_its_picks_until_it_is_in(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = window(cx);
        view.update(cx, |d, cx| {
            d.receive(
                Update::Event("gw-1".into(), "before".into(), hermes_core::models::SessionEvent::ReplayGap),
                None,
                cx,
            );
            assert!(d.opening().is_some_and(|o| o.in_place));
            requests(&mut rx);
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            assert!(settings(&requests(&mut rx)).is_empty());
            assert!(d.send_loading());
            let mut live = snapshot("before", "default", vec![said("user", "earlier")]);
            live.info.reasoning_effort = Some("low".into());
            d.receive(Update::Opened("gw-1".into(), Box::new(live)), None, cx);
            assert_eq!(settings(&requests(&mut rx)), ["before effort high"]);
            assert_eq!(d.shown_settings().reasoning_effort.as_deref(), Some("high"));
            answer(d, "before", ComposeDone::Reasoning("high".into()), cx);
            assert!(!d.send_loading());
            assert!(d.composer.read(cx).submit_enabled);
        });
    }
}
