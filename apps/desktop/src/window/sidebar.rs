//! The sidebar's tabs (Chats, Projects, Telegram, Archived) and the open chat's actions.
//!
//! The sorting and grouping rules come from the shared core, as the Swift app uses them:
//! pinned rows, listed sessions, cron runs, messaging sections and project groups.

use gpui::{AnyElement, Context, Focusable, SharedString, div, prelude::*, px};
use hermes_core::{
    MESSAGING_SECTION_INITIAL_ROWS,
    cron_jobs::{cron_session_rows, listed_sessions},
    messaging_sections::{MessagingGroupKind, MessagingRow, messaging_sections},
    models::{ProfileSessions, SessionSummary},
    pinned_rows,
};

use super::{Confirm, Desktop, item};
use crate::gateway::{ProjectEdit, Request, SessionEdit};
use crate::theme;

/// A Telegram forum topic that can be named. Hermes keeps the name in its settings
/// (`group_topics`); other platforms have no such setting.
#[derive(Clone, PartialEq)]
pub struct TopicTarget {
    pub(super) profile: String,
    pub(super) chat_id: String,
    pub(super) thread_id: String,
    /// Its saved name; empty while it goes by a number.
    pub(super) name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Chats,
    Projects,
    Messaging,
    Archived,
}

impl Tab {
    /// The strip's tabs; Archived is reached from the footer.
    const ALL: [Tab; 3] = [Tab::Chats, Tab::Projects, Tab::Messaging];

    /// The tab last left open; Chats when there is none (persisted "Bots" recovers to Chats).
    pub(super) fn named(label: &str) -> Tab {
        let recovered = crate::bot_row::recover_sidebar_tab(label);
        Tab::ALL
            .into_iter()
            .find(|tab| tab.label() == recovered)
            .unwrap_or(Tab::Chats)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Tab::Chats => "Chats",
            Tab::Projects => "Projects",
            Tab::Messaging => "Telegram",
            Tab::Archived => "Archived",
        }
    }
}

pub(super) fn heading(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .pt_2()
        .pb_1()
        .text_size(px(11.5))
        .line_height(px(16.))
        .text_color(theme::muted())
        .min_w_0()
        .truncate()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}

pub(super) fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(crate::theme::muted())
        .child(text.into())
}

fn paused_badge() -> gpui::Div {
    div()
        .flex_none()
        .px(px(5.))
        .rounded(px(4.))
        .text_size(px(10.))
        .bg(theme::surface_alt())
        .text_color(theme::muted())
        .child("Paused")
}

pub(super) fn profile_title(group: &ProfileSessions) -> String {
    if group.profile.name == "default" {
        return "Hermes".into();
    }
    group
        .profile
        .display_name
        .clone()
        .unwrap_or_else(|| group.profile.name.clone())
}

impl Desktop {
    fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if self.connected {
            match tab {
                Tab::Projects if !self.projects_requested => self.request_projects(cx),
                // Back on the tab: open projects not read yet, or stale since, read their chats.
                Tab::Projects => self.show_projects(cx),
                Tab::Archived => self.request_archived(cx),
                Tab::Messaging if self.topic_names.is_empty() => self.request_topic_names(cx),
                _ => {}
            }
        }
        cx.notify();
    }

    pub(super) fn request_topic_names(&mut self, cx: &mut Context<Self>) {
        let profiles = self.profile_names();
        if !profiles.is_empty() {
            self.send(Request::TopicNames(profiles), cx);
        }
    }

    /// The gateway switcher: the shown gateway, and the others when open.
    fn gateway_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_switch = self.can_switch();
        let shown = self
            .gateways
            .iter()
            .find(|gateway| Some(&gateway.id) == self.gateway.as_ref());
        let shown_paused = shown.is_some_and(|gateway| gateway.paused);
        let name = shown
            .map(|gateway| gateway.name.clone())
            .unwrap_or_else(|| "Add Gateway…".into());
        // Something waiting or replying on a gateway not shown.
        let elsewhere = self
            .gateways
            .iter()
            .filter(|gateway| Some(&gateway.id) != self.gateway.as_ref() && !gateway.paused)
            .filter_map(|gateway| self.gateway_mark(&gateway.id))
            .max();
        let pill = div()
            .id("gateway-switcher")
            .h(px(28.))
            .px_2()
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .hover(|pill| pill.bg(theme::hover()))
            .child(
                div()
                    .size(px(7.))
                    .flex_none()
                    .rounded_full()
                    .bg(if shown_paused {
                        theme::faint()
                    } else if self.connected {
                        theme::text()
                    } else if self.busy {
                        theme::warning()
                    } else {
                        theme::faint()
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(shown_paused, |el| el.text_color(theme::muted()))
                    .child(name),
            )
            .when(shown_paused, |pill| pill.child(paused_badge()))
            .when_some(elsewhere, |pill, mark| pill.child(super::mark_dot(mark)))
            .child(theme::icon("chevrons-up-down", 11., theme::faint()))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.gateways.is_empty() {
                    this.show_settings(cx);
                } else {
                    this.gateway_menu = !this.gateway_menu;
                    cx.notify();
                }
            }));
        let menu = self.gateway_menu.then(|| {
            let rows = self.gateways.iter().map(|gateway| {
                let id = gateway.id.clone();
                let paused = gateway.paused;
                let selected = self.gateway.as_ref() == Some(&id);
                let enabled = can_switch && (!selected || (!self.connected && !paused));
                div()
                    .id(SharedString::from(format!("gateway/{id}")))
                    .px_2()
                    .py(px(4.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(13.)).flex_none().when(selected, |space| {
                        space.child(theme::icon("check", 13., theme::accent()))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(paused, |el| el.text_color(theme::muted()))
                            .child(gateway.name.clone()),
                    )
                    .when(paused, |row| row.child(paused_badge()))
                    .when(!paused, |row| {
                        row.when_some(self.gateway_mark(&id), |row, mark| {
                            row.child(super::mark_dot(mark))
                        })
                    })
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(theme::hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.gateway_menu = false;
                                this.connect_gateway(id.clone(), selected, cx);
                            }))
                    })
            });
            theme::popover(
                self.viewport,
                gpui::Anchor::TopLeft,
                gpui::point(px(0.), px(4.)),
                div().w(px(240.)).children(rows).child(
                    item("manage-gateways", "Manage Gateways…".into(), false, true).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.gateway_menu = false;
                            this.show_settings(cx);
                        }),
                    ),
                ),
                cx.listener(|this, _, _, cx| {
                    this.gateway_menu = false;
                    cx.notify();
                }),
            )
        });
        div()
            .px_3()
            .flex()
            .flex_col()
            .child(pill)
            .children(menu)
            .into_any_element()
    }

    /// The segmented strip: Chats, Projects, Telegram, in words only. The chosen segment
    /// is filled with ACCENT and its words are on-accent.
    fn mode_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let tabs = Tab::ALL.map(|tab| {
            let selected = self.tab == tab;
            let color = if selected {
                theme::on_accent()
            } else {
                theme::muted()
            };
            div()
                .id(SharedString::from(format!("tab/{}", tab.label())))
                .flex_1()
                .py(px(6.))
                .rounded(px(10.))
                .flex()
                .justify_center()
                .cursor_pointer()
                .when(selected, |tab| tab.bg(theme::accent()))
                .when(!selected, |tab| {
                    tab.hover(|tab| tab.bg(theme::hover()))
                        .active(|tab| tab.bg(theme::selected()))
                })
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(14.))
                        .font_weight(if selected {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(color)
                        .child(tab.label()),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.select_tab(tab, cx)))
        });
        div()
            .mx_3()
            .my(px(8.))
            .p(px(4.))
            .rounded(px(14.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::window())
            .flex()
            .gap(px(4.))
            .children(tabs)
            .into_any_element()
    }

    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_load = self.connected && self.can_switch();
        let content = match self.tab {
            Tab::Chats => self.chats_tab(cx),
            Tab::Projects => self.projects_tab(cx),
            Tab::Messaging => self.messaging_tab(cx),
            Tab::Archived => self.archived_tab(cx),
        };
        let footer = div()
            .px_3()
            .py(px(8.))
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .justify_between()
            .child(
                theme::icon_button("new-chat", "plus", "New chat", false, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        let profile = this.session.as_ref().map(|(_, profile)| profile.clone());
                        this.open_draft(profile, None, None, None, cx);
                    }),
                ),
            )
            .child(
                theme::icon_button("search", "search", "Search (⌘K)", self.palette_open, true)
                    .on_click(cx.listener(|this, _, window, cx| this.show_palette(window, cx))),
            )
            .child(
                theme::icon_button(
                    "archived",
                    "archive",
                    "Archived chats",
                    self.tab == Tab::Archived,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let tab = if this.tab == Tab::Archived {
                        Tab::Chats
                    } else {
                        Tab::Archived
                    };
                    this.select_tab(tab, cx)
                })),
            )
            .child(
                theme::icon_button("refresh", "refresh-cw", "Refresh", false, can_load).when(
                    can_load,
                    |button| {
                        button.on_click(cx.listener(|this, _, _, cx| {
                            if this.send(Request::Refresh, cx) {
                                this.busy = true;
                                this.notice = "Loading sessions…".into();
                                match this.tab {
                                    Tab::Archived => this.request_archived(cx),
                                    Tab::Messaging => this.request_topic_names(cx),
                                    _ => {}
                                }
                                if this.bots_sheet_open {
                                    this.request_bots(cx);
                                    this.request_groups(cx);
                                }
                                if this.kanban.open {
                                    this.refresh_kanban(true, cx);
                                } else if let Some(gateway) = this.gateway.clone() {
                                    this.probe_kanban(&gateway, cx);
                                }
                                this.update_composer(cx);
                            }
                        }))
                    },
                ),
            )
            .child(
                theme::icon_button("settings", "settings", "Settings (⌘,)", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx))),
            );
        div()
            .id("sidebar")
            .w(px(288.))
            .flex_none()
            .h_full()
            .bg(theme::sidebar())
            .border_r_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .text_size(px(13.))
            .line_height(px(18.))
            // Room for the window's close, minimise and zoom buttons.
            .child(super::drag_area(div()).h(px(38.)).flex_none())
            .child(self.gateway_switcher(cx))
            .child(self.mode_picker(cx))
            .children(self.kanban_sidebar_button(cx))
            .child(
                div()
                    .id("sidebar-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .pb_3()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        // A new tab's list eases in rather than snapping over the last one.
                        theme::arrive(
                            div().flex().flex_col().gap(px(3.)).children(content),
                            SharedString::from(format!("sidebar-tab/{}", self.tab.label())),
                            180,
                            gpui::ease_out_quint(),
                            gpui::point(0., 4.),
                        ),
                    ),
            )
            .child(footer)
            .into_any_element()
    }

    /// A profile's heading with its New button.
    pub(super) fn profile_heading(
        &self,
        group: &ProfileSessions,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .child(heading(profile_title(group)))
            .child(self.new_in_profile(&group.profile.name, cx))
            .into_any_element()
    }

    fn new_in_profile(&self, profile: &str, cx: &mut Context<Self>) -> AnyElement {
        let name = profile.to_owned();
        theme::icon_button(
            SharedString::from(format!("new/{name}")),
            "plus",
            "New chat in this profile",
            false,
            true,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_draft(Some(name.clone()), None, None, None, cx);
        }))
        .into_any_element()
    }

    /// A header that folds its rows away: chevron, icon, words and how many.
    pub(super) fn fold_header(
        &self,
        key: String,
        icon: Option<AnyElement>,
        label: String,
        count: usize,
        indent: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let open = !self.collapsed.contains(&key);
        div()
            .id(SharedString::from(format!("fold/{key}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .py(px(6.))
            .pl(px(6. + indent))
            .pr_2()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|row| row.bg(theme::hover()))
            .active(|row| row.bg(theme::selected()))
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(theme::muted())
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(theme::icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                11.,
                theme::faint(),
            ))
            .children(icon)
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(theme::hover())
                    .text_size(px(10.5))
                    .line_height(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme::faint())
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&key) {
                    this.collapsed.insert(key.clone());
                }
                cx.notify();
            }))
    }

    /// A folding key, kept apart for each gateway.
    pub(super) fn fold_key(&self, name: String) -> String {
        format!("{}/{name}", self.gateway.as_deref().unwrap_or_default())
    }

    fn chats_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = self.chats_bots_section(cx);
        let icon = |name| Some(theme::icon(name, 11., theme::muted()).into_any_element());
        self.push_kanban_needs_chats_section(&mut out, cx);
        if let Some(gw_id) = self.gateway.as_deref() {
            let drafts = self.draft_store.rows_for(
                gw_id,
                |p| self.owner_spec(gw_id, p).name,
                crate::draft_store::now_secs(),
            );
            if !drafts.is_empty() {
                let key = self.fold_key("drafts".into());
                let open = !self.collapsed.contains(&key);
                out.push(
                    self.fold_header(
                        key,
                        icon("edit"),
                        hermes_core::design::draft_section_title(),
                        drafts.len(),
                        0.,
                        cx,
                    )
                    .into_any_element(),
                );
                if open {
                    for (idx, row) in drafts.into_iter().enumerate() {
                        let open_id = row.id.clone();
                        let discard_id = row.id.clone();
                        out.push(
                            div()
                                .id(("draft-row", idx))
                                .mx_2()
                                .px_2()
                                .py(px(6.))
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .hover(|el| el.bg(theme::hover()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reopen_draft(&open_id, cx);
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme::text())
                                                .child(SharedString::from(row.title)),
                                        )
                                        .when(!row.preview.is_empty(), |col| {
                                            col.child(
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(theme::muted())
                                                    .child(SharedString::from(row.preview)),
                                            )
                                        })
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.))
                                                .text_color(theme::muted())
                                                .child(SharedString::from(row.subtitle)),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("draft-discard", idx))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(6.))
                                        .text_size(px(11.))
                                        .text_color(theme::muted())
                                        .hover(|el| el.bg(theme::surface_alt()).text_color(theme::danger()))
                                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.discard_draft(&discard_id, cx);
                                        }))
                                        .child("Discard"),
                                )
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        let pinned = pinned_rows(self.profiles.clone());
        if !pinned.is_empty() {
            let key = self.fold_key("pinned".into());
            let open = !self.collapsed.contains(&key);
            out.push(
                self.fold_header(key, icon("pin"), "Pinned".into(), pinned.len(), 0., cx)
                    .into_any_element(),
            );
            if open {
                out.extend(pinned.iter().map(|row| self.session_row(&row.session, cx)));
            }
        }
        for group in &self.profiles {
            let rows = listed_sessions(group.clone());
            let key = self.fold_key(format!("profile/{}", group.profile.name));
            let open = !self.collapsed.contains(&key);
            let name = profile_title(group);
            let mut spec = self.owner_spec(
                self.gateway.as_deref().unwrap_or_default(),
                &group.profile.name,
            );
            spec.status.working |= rows.iter().any(|row| {
                row.running
                    || self.gateway.as_ref().is_some_and(|gateway| {
                        self.chat_for(&(gateway.clone(), row.session_id.clone()))
                            .is_some_and(|chat| chat.streaming)
                    })
            });
            let initial = crate::bot_mark::bot_mark(spec, 16.);
            let header = self
                .fold_header(key, Some(initial), name, rows.len(), 0., cx)
                .flex_1();
            out.push(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(header)
                    .child(self.new_in_profile(&group.profile.name, cx))
                    .into_any_element(),
            );
            if let Some(error) = &group.error {
                out.push(muted(error.clone()).into_any_element());
            }
            if open {
                if rows.is_empty() && group.error.is_none() {
                    out.push(muted("No chats yet.").pl_5().into_any_element());
                }
                out.extend(
                    rows.iter()
                        .map(|row| self.session_row_with(row, None, true, cx)),
                );
            }
        }
        let cron = cron_session_rows(self.profiles.clone());
        if !cron.is_empty() {
            let key = self.fold_key("cron".into());
            let open = !self.collapsed.contains(&key);
            out.push(
                div()
                    .mt_2()
                    .child(self.fold_header(key, icon("clock"), "Cron runs".into(), cron.len(), 0., cx))
                    .into_any_element(),
            );
            if open {
                out.extend(cron.iter().map(|row| self.session_row(&row.session, cx)));
            }
        }
        out
    }

    /// Up to `limit` rows, then "Show N More".
    fn capped_rows(
        &self,
        out: &mut Vec<AnyElement>,
        key: &str,
        rows: &[MessagingRow],
        limit: usize,
        indent: f32,
        cx: &mut Context<Self>,
    ) {
        // In `collapsed`, an "all:" entry means the whole list shows.
        let key = format!("all:{key}");
        let all = self.collapsed.contains(&key);
        let shows_profile = self.profiles.len() > 1;
        let shown = if all {
            rows.len()
        } else {
            rows.len().min(limit)
        };
        for row in &rows[..shown] {
            out.push(
                div()
                    .pl(px(indent))
                    .child(self.session_row_with(
                        &row.session,
                        row.detail(shows_profile),
                        false,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        if rows.len() > limit {
            let label = if all {
                "Show Fewer".to_owned()
            } else {
                format!("Show {} More", rows.len() - limit)
            };
            out.push(
                div()
                    .id(SharedString::from(key.clone()))
                    .pl(px(indent + 8.))
                    .py(px(2.))
                    .text_xs()
                    .text_color(theme::accent())
                    .underline()
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&key) {
                            this.collapsed.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
    }

    pub(super) fn start_topic_rename(
        &mut self,
        target: TopicTarget,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.topic_input.update(cx, |input, cx| {
            input.restore_draft(target.name.clone(), cx);
            window.focus(&input.focus_handle(cx), cx);
        });
        self.topic_rename = Some(target);
        cx.notify();
    }

    pub(super) fn finish_topic_rename(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(target) = self.topic_rename.take() else {
            return;
        };
        let name = name.trim().to_owned();
        if name != target.name
            && self.send(
                Request::RenameTopic {
                    profile: target.profile,
                    chat_id: target.chat_id,
                    thread_id: target.thread_id,
                    name,
                },
                cx,
            )
        {
            self.notice = "Saving the topic's name…".into();
        }
        cx.notify();
    }

    fn topic_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .pl(px(22.))
            .py(px(3.))
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::accent())
                    .bg(theme::surface())
                    .text_sm()
                    .child(self.topic_input.clone()),
            )
            .child(muted(
                "Return saves, Esc cancels, empty clears. Kept in Hermes's settings, so every \
                 device sees it; Hermes uses it after its next restart.",
            ))
            .child(
                item("cancel-topic", "Cancel".into(), false, true)
                    .text_xs()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.topic_rename = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Platform, then chat (direct, group, or group with topics), then topic, as the Swift
    /// sidebar groups them.
    fn messaging_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let icon = |name| Some(theme::icon(name, 12., theme::muted()).into_any_element());
        let sections = messaging_sections(
            self.profiles.clone(),
            self.topic_names.clone(),
            Default::default(),
        );
        if sections.is_empty() {
            out.push(muted("No Telegram or messaging chats yet.").into_any_element());
        }
        for section in &sections {
            let key = self.fold_key(format!("platform/{}", section.source));
            // Telegram alone needs no header of its own: the tab already says so.
            if sections.len() > 1 || section.source != "telegram" {
                let open = !self.collapsed.contains(&key);
                out.push(
                    self.fold_header(
                        key.clone(),
                        icon("messages-square"),
                        section.label.clone(),
                        section.rows.len(),
                        0.,
                        cx,
                    )
                    .into_any_element(),
                );
                if !open {
                    continue;
                }
            }
            let grouped = section.conversations.len() > 1
                || section.conversations.iter().any(|conversation| {
                    conversation.kind != MessagingGroupKind::Direct
                        || !conversation.topics.is_empty()
                });
            if !grouped {
                let initial = MESSAGING_SECTION_INITIAL_ROWS as usize;
                self.capped_rows(&mut out, &key, &section.rows, initial, 0., cx);
                continue;
            }
            for conversation in &section.conversations {
                let key = self.fold_key(format!("chat/{}/{}", section.source, conversation.id));
                let open = !self.collapsed.contains(&key);
                let mark = match conversation.kind {
                    MessagingGroupKind::Direct => "user",
                    MessagingGroupKind::Group => "users",
                    MessagingGroupKind::ForumGroup => "users-round",
                };
                out.push(
                    self.fold_header(
                        key.clone(),
                        icon(mark),
                        conversation.title.clone(),
                        conversation.rows.len(),
                        6.,
                        cx,
                    )
                    .text_color(theme::text())
                    .into_any_element(),
                );
                if !open {
                    continue;
                }
                if conversation.kind != MessagingGroupKind::ForumGroup
                    || conversation.topics.is_empty()
                {
                    self.capped_rows(&mut out, &key, &conversation.rows, 5, 22., cx);
                    continue;
                }
                for topic in &conversation.topics {
                    let key = self.fold_key(format!("topic/{}/{}", conversation.id, topic.id));
                    let open = !self.collapsed.contains(&key);
                    let target = topic
                        .chat_id
                        .clone()
                        .filter(|_| section.source == "telegram")
                        .map(|chat_id| TopicTarget {
                            profile: topic.profile.clone(),
                            chat_id,
                            thread_id: topic.id.clone(),
                            name: if topic.named {
                                topic.title.clone()
                            } else {
                                String::new()
                            },
                        });
                    if target.is_some() && self.topic_rename == target {
                        out.push(self.topic_editor(cx));
                    } else {
                        let header = self
                            .fold_header(
                                key.clone(),
                                icon("hash"),
                                topic.title.clone(),
                                topic.rows.len(),
                                18.,
                                cx,
                            )
                            .font_weight(gpui::FontWeight::NORMAL);
                        let menu = cx.weak_entity();
                        out.push(
                            header
                                .when_some(target, |header, target| {
                                    header.on_mouse_down(
                                        gpui::MouseButton::Right,
                                        move |event, window, cx| {
                                            let rename = menu.clone();
                                            let target = target.clone();
                                            let entry = theme::entry(
                                                "pencil",
                                                "Rename Topic…",
                                                move |window: &mut gpui::Window, cx| {
                                                    let _ = rename.update(cx, |this, cx| {
                                                        this.start_topic_rename(
                                                            target.clone(),
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            );
                                            theme::open_menu(
                                                event.position,
                                                vec![entry],
                                                window,
                                                cx,
                                            );
                                        },
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    if open {
                        self.capped_rows(&mut out, &key, &topic.rows, 5, 36., cx);
                    }
                }
            }
        }
        for group in &self.profiles {
            if let Some(error) = &group.messaging_error {
                out.push(
                    muted(format!(
                        "Some messaging chats of {} could not be read: {error}",
                        profile_title(group)
                    ))
                    .into_any_element(),
                );
            }
        }
        out
    }

    fn archived_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = match &self.archived {
            None if self.connected => {
                return vec![muted("Loading archived chats…").into_any_element()];
            }
            None => {
                return vec![muted("Connect a gateway to see archived chats.").into_any_element()];
            }
            Some(Err(error)) => return vec![muted(error.clone()).into_any_element()],
            Some(Ok(rows)) if rows.is_empty() => {
                return vec![muted("No archived chats.").into_any_element()];
            }
            Some(Ok(rows)) => rows,
        };
        let can_edit = self.can_edit();
        rows.iter()
            .map(|row| {
                let (id, profile) = (row.session_id.clone(), row.profile.clone());
                let title = row_title(row).to_owned();
                let restore = {
                    let (id, profile) = (id.clone(), profile.clone());
                    item(
                        SharedString::from(format!("restore/{profile}/{id}")),
                        "Restore".into(),
                        false,
                        can_edit,
                    )
                    .when(can_edit, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.edit_session(
                                id.clone(),
                                profile.clone(),
                                SessionEdit::Archive(false),
                                cx,
                            );
                        }))
                    })
                };
                let delete = item(
                    SharedString::from(format!("delete/{profile}/{id}")),
                    "Delete…".into(),
                    false,
                    can_edit,
                )
                .when(can_edit, |button| {
                    let (id, profile) = (id.clone(), profile.clone());
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_delete = Some(Confirm::Chat {
                            id: id.clone(),
                            profile: profile.clone(),
                            title: title.clone(),
                        });
                        cx.notify();
                    }))
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pb_1()
                    .border_b_1()
                    .border_color(crate::theme::border())
                    .child(self.session_row(row, cx))
                    .child(div().flex().gap_1().text_xs().child(restore).child(delete))
                    .into_any_element()
            })
            .collect()
    }

    /// Start a chat with this owner. The remaining actions stay under ⋯.
    pub(super) fn chat_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.session.is_none() || self.renaming {
            return Vec::new();
        }
        vec![
            self.header_new_chat_button("new-chat-with-owner", &self.chat, cx),
            div()
                .flex_none()
                .flex()
                .flex_col()
                .child(
                    theme::icon_button("more-chat", "ellipsis", "More", self.more_open, true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.more_open = !this.more_open;
                            if this.more_open {
                                this.read_reasoning(cx);
                            }
                            cx.notify();
                        })),
                )
                .children(self.more_menu(cx))
                .into_any_element(),
        ]
    }

    /// The bar that asks before a chat is deleted for good.
    pub(super) fn delete_confirmation(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm_label = match self.confirm_delete.as_ref()? {
            Confirm::Compress => "Compress",
            Confirm::Undo => "Undo",
            Confirm::Rewind(_) => "Rewind",
            Confirm::Routine { .. } => "Remove",
            _ => "Delete",
        };
        let (heading, detail) = match self.confirm_delete.as_ref()? {
            Confirm::Chat { title, .. } => (
                format!("Delete “{title}”?"),
                "The gateway removes this chat and its history. This cannot be undone.",
            ),
            Confirm::Project { name, .. } => (
                format!("Delete the project “{name}”?"),
                "Its chats stay, outside any project. This cannot be undone.",
            ),
            Confirm::Bot { title, .. } => (
                format!("Delete the bot “{title}”?"),
                "The gateway removes its profile, chats and memory. This cannot be undone.",
            ),
            Confirm::Routine { title, .. } => (
                format!("Remove the routine “{title}”?"),
                "The bot stops running it. This cannot be undone.",
            ),
            Confirm::Compress => (
                "Compress this chat’s context?".to_owned(),
                "The agent keeps a summary in place of earlier messages. This cannot be undone.",
            ),
            Confirm::Rewind(_) => (
                "Rewind to this message?".to_owned(),
                "This message and everything after it are removed. Changed files are not restored.",
            ),
            Confirm::Undo => (
                "Undo the last turn?".to_owned(),
                "Your last message and its reply are removed. The message returns to the composer.",
            ),
        };
        let can_edit = self.can_edit();
        Some(
            div()
                .mx_6()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(crate::theme::border())
                .bg(crate::theme::window().blend(crate::theme::danger_soft()))
                .occlude()
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(heading))
                .child(detail)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            item("cancel-delete", "Cancel".into(), false, true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.confirm_delete = None;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            item("confirm-delete", confirm_label.into(), true, can_edit)
                                .text_color(crate::theme::danger())
                                .when(can_edit, |button| {
                                    button.on_click(cx.listener(|this, _, _, cx| {
                                        match this.confirm_delete.take() {
                                            Some(Confirm::Chat { id, profile, .. }) => this
                                                .edit_session(id, profile, SessionEdit::Delete, cx),
                                            Some(Confirm::Project { id, profile, .. }) => this
                                                .edit_project(
                                                    profile,
                                                    ProjectEdit::Delete { id },
                                                    cx,
                                                ),
                                            Some(Confirm::Bot { name, .. }) => {
                                                this.delete_bot(name, cx)
                                            }
                                            Some(Confirm::Routine { name, job, .. }) => {
                                                this.remove_routine(name, job, cx)
                                            }
                                            Some(Confirm::Compress) => this.chat_work(
                                                crate::chat_tools::ChatWork::Compress,
                                                cx,
                                            ),
                                            Some(Confirm::Rewind(row)) => this.chat_work(
                                                crate::chat_tools::ChatWork::Rewind(row),
                                                cx,
                                            ),
                                            Some(Confirm::Undo) => this
                                                .chat_work(crate::chat_tools::ChatWork::Undo, cx),
                                            None => {}
                                        }
                                    }))
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// A messaging row's platform as people write it (`telegram` → Telegram).
pub(super) fn platform_name(source: Option<&str>) -> String {
    let source = source.map(str::trim).filter(|source| !source.is_empty());
    let Some(source) = source else {
        return "its platform".into();
    };
    let mut letters = source.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

pub(super) fn row_title(row: &SessionSummary) -> &str {
    row.title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .or(row
            .preview
            .as_deref()
            .filter(|preview| !preview.trim().is_empty()))
        .unwrap_or("Untitled chat")
}
