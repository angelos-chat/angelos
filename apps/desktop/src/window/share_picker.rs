//! Variant A share destination picker sheet/popover for macOS Services (`Send to Angelos`).
//!
//! Styled after `surfaces/share.html` desktop frames (`440px` wide, rounded `14px`, compact
//! preview, search, New chat + Choose bot, Recent chats, Bots row, privacy footer, and the
//! Not paired empty state). Never auto-sends: picking opens the chat, attaches accepted files
//! via `attach_paths`, puts text/links in the composer, and shows the quiet "Added from Share ·
//! not sent. Review, then send." line.

use std::collections::HashMap;

use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};
use hermes_core::{
    ProjectNode, RosterBot, SHARE_LANDED_NOTICE, SHARE_MAX_PROJECTS, SHARE_MAX_RECENT,
    SessionSummary, ShareItemKind,
    design::{
        BotRowStatus, ChatRowMark, ShareProjectDestination, chat_row_mark, share_all_projects,
        share_destinations_with_projects, share_project_chats, share_project_tag_text,
    },
};

use super::Desktop;
use crate::{draft_store::SharePickerPage, gateway::Request, share::PendingDesktopShare, theme};

impl Desktop {
    /// Opens the Variant A share picker in the main window for an incoming macOS Services share.
    pub(super) fn present_share(&mut self, share: PendingDesktopShare, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.share_choose_bot_open = false;
        self.share_page = SharePickerPage::Root;
        self.share_search
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        self.pending_share = Some(share);
        cx.notify();
    }

    pub(super) fn dismiss_share(&mut self, cx: &mut Context<Self>) {
        self.pending_share = None;
        self.share_choose_bot_open = false;
        self.share_page = SharePickerPage::Root;
        cx.notify();
    }

    /// Lands [share] into the currently active chat's composer without sending.
    pub(super) fn land_share_in_active_composer(
        &mut self,
        share: PendingDesktopShare,
        cx: &mut Context<Self>,
    ) {
        let paths = share.accepted_paths();
        // A parked or disconnected chat can hold local files even when the file picker is disabled.
        if self.background || (self.session.is_some() && !self.connected) {
            for path in paths {
                if !self.chat.attachments.contains(&path) {
                    self.chat.attachments.push(path);
                }
            }
        } else if !paths.is_empty() {
            self.attach_paths(&paths, cx);
        }
        let text = share.payload.composer_text;
        if !text.is_empty() {
            let existing = if self.background {
                std::mem::take(&mut self.chat.draft)
            } else {
                self.composer.read(cx).content.clone()
            };
            let merged = if existing.trim().is_empty() {
                text
            } else if existing.ends_with('\n') {
                format!("{existing}{text}")
            } else {
                format!("{existing}\n{text}")
            };
            if self.background {
                self.chat.draft = merged;
            } else {
                self.composer.update(cx, |input, cx| input.restore_draft(merged, cx));
            }
        }
        self.chat.share_landed_notice = true;
        cx.notify();
    }

    pub(super) fn clear_share_landed_notice_if_empty(&mut self, cx: &Context<Self>) {
        if self.chat.share_landed_notice
            && self.composer.read(cx).content.is_empty()
            && self.chat.attachments.is_empty()
        {
            self.chat.share_landed_notice = false;
        }
    }

    /// Picks an existing chat on the active gateway and lands the pending share in its composer.
    pub(super) fn pick_share_chat(
        &mut self,
        session_id: String,
        profile: String,
        cx: &mut Context<Self>,
    ) {
        let Some(share) = self.pending_share.take() else {
            return;
        };
        self.share_choose_bot_open = false;
        let already_open = self
            .session
            .as_ref()
            .is_some_and(|(id, p)| id == &session_id && p == &profile);
        if already_open {
            self.land_share_in_active_composer(share, cx);
            return;
        }
        let Some(gateway) = self.gateway.clone() else {
            return;
        };
        let key = (gateway.clone(), session_id.clone());
        let reopen = crate::chat_open::Reopen::Chat { profile: profile.clone() };
        self.open_for_share(
            Request::Open {
                gateway,
                id: session_id,
                profile,
            },
            share,
            cx,
        );
        // Switched to at once, from the copy kept here (else the grey shapes) (§3o.B).
        if self.busy {
            self.close_group(cx);
            self.completions.clear();
            let title = self.title_of(&key);
            self.begin_opening(key, title, Some(reopen), cx);
        }
    }

    /// Picks a bot on the active gateway (opening its canonical Bot Chat) and lands the share.
    pub(super) fn pick_share_bot(
        &mut self,
        profile: String,
        canonical: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(share) = self.pending_share.take() else { return };
        let Some(gateway) = self.gateway.clone() else {
            self.retry_bot_share(share, cx);
            return;
        };
        self.share_choose_bot_open = false;
        if let Some(id) = canonical.filter(|id| !id.is_empty()) {
            self.land_bot_share((gateway, id), profile, share, None, true, cx);
            return;
        }
        let previous = self.chat.key();
        let (reply, result) = tokio::sync::oneshot::channel();
        if !self.send(Request::ResolveShareBot {
            gateway: gateway.clone(), profile: profile.clone(), reply,
        }, cx) {
            self.retry_bot_share(share, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let opened = result.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                let Some(opened) = opened else {
                    this.retry_bot_share(share, cx);
                    return;
                };
                let focus = this.chat.key() == previous && this.gateway.as_ref() == Some(&gateway);
                this.land_bot_share((gateway, opened.session_id), profile, share, opened.snapshot, focus, cx);
            });
        }).detach();
        cx.notify();
    }

    fn retry_bot_share(&mut self, mut share: PendingDesktopShare, cx: &mut Context<Self>) {
        if self.pending_share.is_some() {
            self.notice = "Couldn’t open the earlier bot chat. The newer share is still available.".into();
            cx.notify();
            return;
        }
        share.payload.error_banner = Some("Couldn’t open the bot chat. Select the bot to retry.".into());
        self.present_share(share, cx);
    }

    fn land_bot_share(
        &mut self,
        key: super::chats::Key,
        profile: String,
        share: PendingDesktopShare,
        snapshot: Option<hermes_core::models::SessionSnapshot>,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.gateways.iter().any(|gateway| gateway.id == key.0)
            || key.1.is_empty() || self.chat_for(&key).is_some_and(|chat| chat.profile != profile)
            || snapshot.as_ref().is_some_and(|s| s.session_id != key.1 || s.profile != profile)
        {
            self.retry_bot_share(share, cx);
            return;
        }
        // Park the draft under the exact gateway/session before any history read.
        if self.chat_for(&key).is_none() {
            let mut chat = super::chats::Chat {
                gateway: key.0.clone(), id: key.1.clone(), profile: profile.clone(),
                title: "Bot Chat".into(), stale: true, ..Default::default()
            };
            chat.transcript.load(self.store.messages(&key.0, &key.1).unwrap_or_default());
            self.live.insert(key.clone(), chat);
            self.add_tab(key.clone());
        }
        let shown = self.shows(&key);
        if shown && self.connected && !self.can_attach() && !share.payload.attachments.is_empty() {
            self.retry_bot_share(share, cx);
            return;
        }
        self.with_chat(&key, cx, |this, cx| this.land_share_in_active_composer(share, cx));
        if self.gateway.as_ref() == Some(&key.0) {
            self.poll_bots(cx);
        }
        if focus && self.can_switch() {
            self.leave_active_draft(cx);
            if !shown {
                self.unpark(&key, cx);
            }
            if let Some(snapshot) = snapshot {
                self.show(key.0, snapshot, cx);
            } else if self.chat.stale && self.connected && !self.is_gateway_paused(&key.0) {
                let reopen = crate::chat_open::Reopen::Chat { profile: profile.clone() };
                self.open(Request::Open { gateway: key.0, id: key.1, profile }, cx);
                // Its rows (the copy kept here) and the share stay on screen under the line.
                if self.busy {
                    self.begin_opening_in_place(Some(reopen), cx);
                }
            }
        }
        cx.notify();
    }

    /// Opens a local draft on the active gateway (optionally inside a project) and lands the share
    /// without calling `session.create` until the first send.
    pub(super) fn pick_share_new_chat(
        &mut self,
        profile: Option<String>,
        project: Option<ShareProjectDestination>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_switch() || (self.gateway.is_none() && self.gateways.is_empty()) {
            return;
        }
        let Some(share) = self.pending_share.take() else {
            return;
        };
        self.share_choose_bot_open = false;
        self.share_page = SharePickerPage::Root;
        let (project_id, project_label, cwd) = match project {
            Some(p) => (Some(p.project_id), Some(p.name), p.path),
            None => (None, None, None),
        };
        self.open_draft(profile, project_id, project_label, cwd, cx);
        self.land_share_in_active_composer(share, cx);
        self.save_active_draft(cx);
    }

    /// Active gateway's sessions, bots, and projects for `share_destinations_with_projects`.
    fn active_share_sources(
        &self,
    ) -> (
        Option<String>,
        Vec<SessionSummary>,
        Vec<RosterBot>,
        Vec<ProjectNode>,
    ) {
        let active_id = self.gateway.clone().or_else(|| {
            self.gateways
                .iter()
                .find(|g| g.is_active)
                .or_else(|| self.gateways.first())
                .map(|g| g.id.clone())
        });
        let Some(gw_id) = active_id else {
            return (None, Vec::new(), Vec::new(), Vec::new());
        };
        let gw_name = self
            .gateways
            .iter()
            .find(|g| g.id == gw_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| gw_id.clone());
        let sessions: Vec<SessionSummary> = self
            .profiles
            .iter()
            .flat_map(|group| group.sessions.iter().cloned())
            .collect();
        let bots: Vec<RosterBot> = self
            .roster_rows()
            .into_iter()
            .filter(|b| b.gateway_id == gw_id)
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut projects = Vec::new();
        for res in self.projects.values() {
            if let Ok(p) = res {
                for node in &p.tree.projects {
                    if !node.is_no_project && seen.insert(node.id.clone()) {
                        projects.push(node.clone());
                    }
                }
            }
        }
        (Some(gw_name), sessions, bots, projects)
    }

    pub(super) fn render_share_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let share = self.pending_share.as_ref()?;
        let payload = &share.payload;
        let (gateway_name, sessions, bots, projects) = self.active_share_sources();
        let active_gw_id = self
            .gateway
            .clone()
            .or_else(|| {
                self.gateways
                    .iter()
                    .find(|g| g.is_active)
                    .or_else(|| self.gateways.first())
                    .map(|g| g.id.clone())
            })
            .unwrap_or_default();
        let sources_by_id: HashMap<String, Option<String>> = sessions
            .iter()
            .map(|s| (s.session_id.clone(), s.source.clone()))
            .collect();
        let query = self.share_search.read(cx).content.clone();
        let destinations = share_destinations_with_projects(
            sessions.clone(),
            bots.clone(),
            projects.clone(),
            query.clone(),
            SHARE_MAX_RECENT,
            SHARE_MAX_PROJECTS,
        );

        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .pt(px(14.))
            .pb(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Add to Angelos"),
            )
            .children(gateway_name.as_ref().map(|name| {
                div()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded_full()
                    .bg(theme::surface_alt())
                    .text_xs()
                    .text_color(theme::muted())
                    .child(SharedString::from(name.clone()))
            }))
            .child(
                div()
                    .id("share-picker-cancel")
                    .px_2()
                    .py(px(4.))
                    .rounded(px(6.))
                    .text_xs()
                    .text_color(theme::muted())
                    .cursor_pointer()
                    .hover(|el| el.bg(theme::hover()).text_color(theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_share(cx)))
                    .child("Cancel"),
            );

        let body: AnyElement = if gateway_name.is_none() {
            let is_link = !payload.preview_items.is_empty()
                && payload
                    .preview_items
                    .iter()
                    .all(|item| item.kind == ShareItemKind::Link);
            let copy = if is_link {
                "Angelos is not paired with a gateway yet, so there is no chat to add this to. The link stays on this device."
            } else {
                "Angelos is not paired with a gateway yet, so there is no chat to add this to. The file stays on this device."
            };
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .px_6()
                .py_8()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child("No gateway connected"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(copy),
                )
                .child(
                    div()
                        .id("share-picker-pair")
                        .mt_2()
                        .px_4()
                        .py(px(7.))
                        .rounded(px(8.))
                        .bg(theme::accent())
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::on_accent())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_share(cx);
                            this.show_settings(cx);
                        }))
                        .child("Open Angelos to pair"),
                )
                .into_any_element()
        } else {
            let show_rows = payload.rejected_count > 0 || payload.preview_items.len() == 1;
            let preview = div()
                .mx_3()
                .mb_2()
                .p(px(10.))
                .rounded(px(12.))
                .bg(theme::surface_alt())
                .flex()
                .flex_col()
                .gap(px(6.))
                .when(show_rows, |card| {
                    card.children(payload.preview_items.iter().map(|item| {
                        let icon_name = match item.kind {
                            ShareItemKind::Image => "image",
                            ShareItemKind::Document => "file-text",
                            ShareItemKind::OtherFile => "file",
                            ShareItemKind::Link => "link",
                            ShareItemKind::Text => "align-left",
                        };
                        let sub = item
                            .rejected_reason
                            .clone()
                            .unwrap_or_else(|| item.subtitle.clone());
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(theme::icon(
                                icon_name,
                                16.,
                                if item.too_large {
                                    theme::danger()
                                } else {
                                    theme::muted()
                                },
                            ))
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
                                            .text_color(if item.too_large {
                                                theme::muted()
                                            } else {
                                                theme::text()
                                            })
                                            .child(SharedString::from(item.display_name.clone())),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(if item.too_large {
                                                theme::danger()
                                            } else {
                                                theme::muted()
                                            })
                                            .child(SharedString::from(sub)),
                                    ),
                            )
                    }))
                })
                .when(!show_rows, |card| {
                    card.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .child(SharedString::from(payload.summary_title.clone())),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme::muted())
                                    .child(SharedString::from(payload.summary_subtitle.clone())),
                            ),
                    )
                });

            let error_banner = payload.error_banner.as_ref().map(|msg| {
                div()
                    .mx_3()
                    .mb_2()
                    .px_3()
                    .py_2()
                    .rounded(px(10.))
                    .bg(theme::danger_soft())
                    .text_xs()
                    .text_color(theme::danger())
                    .child(SharedString::from(msg.clone()))
            });

            let mut col = div()
                .flex()
                .flex_col()
                .child(preview)
                .children(error_banner);

            if payload.has_sendable_content {
                // Search field
                col = col.child(
                    div()
                        .mx_3()
                        .mb_1()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(theme::surface_alt())
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(theme::icon("search", 14., theme::muted()))
                        .child(div().flex_1().min_w_0().child(self.share_search.clone())),
                );

                // P1 pushed project / All projects pages inside the sheet
                let all_bots = crate::draft_store::desktop_share_destinations(
                    sessions.clone(),
                    bots.clone(),
                    projects.clone(),
                    String::new(),
                )
                .bots;
                match &self.share_page {
                    SharePickerPage::AllProjects => {
                        let all = share_all_projects(projects.clone(), query.clone());
                        col = col
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("share-all-projects-back")
                                            .px_2()
                                            .py_1()
                                            .rounded(px(6.))
                                            .text_xs()
                                            .text_color(theme::muted())
                                            .cursor_pointer()
                                            .hover(|el| el.bg(theme::hover()).text_color(theme::text()))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.share_page.back();
                                                cx.notify();
                                            }))
                                            .child("‹ Back"),
                                    )
                                    .child(theme::icon("folder", 14., theme::muted()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child("All projects"),
                                    ),
                            )
                            .children(all.into_iter().enumerate().map(|(idx, proj)| {
                                let proj_click = proj.clone();
                                let sub = match proj.last_active {
                                    Some(ts) => format!("{} · {}", proj.count_label, super::since(ts)),
                                    None => proj.count_label.clone(),
                                };
                                div()
                                    .id(("share-all-proj-row", idx))
                                    .mx_1()
                                    .px_3()
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .hover(|el| el.bg(theme::hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.share_choose_bot_open = false;
                                        this.share_search.update(cx, |input, cx| {
                                            input.restore_draft(String::new(), cx)
                                        });
                                        this.share_page.open_project(proj_click.clone());
                                        cx.notify();
                                    }))
                                    .child(theme::icon("folder", 15., theme::muted()))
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
                                                    .child(SharedString::from(proj.name)),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(theme::muted())
                                                    .child(SharedString::from(sub)),
                                            ),
                                    )
                                    .child(div().text_xs().text_color(theme::muted()).child("›"))
                            }));
                    }
                    SharePickerPage::Project(proj) => {
                        let proj_for_new = proj.clone();
                        let proj_for_bots = proj.clone();
                        let has_multiple_bots = all_bots.len() > 1;
                        let bot_choices: Vec<(String, String)> = all_bots
                            .iter()
                            .map(|b| (b.profile.clone(), b.label.clone()))
                            .collect();
                        let proj_node = projects.iter().find(|p| p.id == proj.project_id).cloned();
                        let proj_chats = proj_node
                            .map(|n| share_project_chats(n, sessions.clone(), bots.clone(), query.clone()))
                            .unwrap_or_default();
                        col = col
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("share-project-back")
                                            .px_2()
                                            .py_1()
                                            .rounded(px(6.))
                                            .text_xs()
                                            .text_color(theme::muted())
                                            .cursor_pointer()
                                            .hover(|el| el.bg(theme::hover()).text_color(theme::text()))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.share_choose_bot_open = false;
                                                this.share_page.back();
                                                cx.notify();
                                            }))
                                            .child("‹ Back"),
                                    )
                                    .child(theme::icon("folder", 14., theme::muted()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(SharedString::from(proj.name.clone())),
                                    ),
                            )
                            .child(
                                div()
                                    .mx_1()
                                    .px_3()
                                    .py(px(7.))
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .hover(|el| el.bg(theme::hover()))
                                    .child(
                                        div()
                                            .id("share-new-chat-in-project")
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(10.))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.pick_share_new_chat(None, Some(proj_for_new.clone()), cx);
                                            }))
                                            .child(
                                                div()
                                                    .w(px(28.))
                                                    .h(px(28.))
                                                    .rounded_full()
                                                    .bg(theme::surface_alt())
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(theme::icon("plus", 14., theme::text())),
                                            )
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
                                                            .child(SharedString::from(format!(
                                                                "New chat in {}",
                                                                proj.name
                                                            ))),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_xs()
                                                            .text_color(theme::muted())
                                                            .child("with Hermes"),
                                                    ),
                                            ),
                                    )
                                    .when(has_multiple_bots, |row| {
                                        row.child(
                                            div()
                                                .id("share-project-choose-bot")
                                                .px(px(10.))
                                                .py(px(4.))
                                                .rounded_full()
                                                .bg(theme::surface_alt())
                                                .text_xs()
                                                .text_color(theme::text())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.share_choose_bot_open = !this.share_choose_bot_open;
                                                    cx.notify();
                                                }))
                                                .child("Choose bot ▾"),
                                        )
                                    }),
                            );
                        if self.share_choose_bot_open && has_multiple_bots {
                            col = col.child(
                                div()
                                    .mx_3()
                                    .mb_1()
                                    .p_1()
                                    .rounded(px(8.))
                                    .bg(theme::surface_alt())
                                    .border_1()
                                    .border_color(theme::border())
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .children(bot_choices.into_iter().enumerate().map(|(idx, (profile, label))| {
                                        let proj_pick = proj_for_bots.clone();
                                        div()
                                            .id(("share-proj-bot", idx))
                                            .px_2()
                                            .py(px(4.))
                                            .rounded(px(6.))
                                            .text_xs()
                                            .text_color(theme::text())
                                            .cursor_pointer()
                                            .hover(|el| el.bg(theme::hover()))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.pick_share_new_chat(Some(profile.clone()), Some(proj_pick.clone()), cx);
                                            }))
                                            .child(SharedString::from(label))
                                    })),
                            );
                        }
                        if proj_chats.is_empty() {
                            col = col.child(
                                div()
                                    .px_4()
                                    .py_3()
                                    .text_xs()
                                    .text_color(theme::muted())
                                    .child(SharedString::from(format!(
                                        "No chats in {} yet.",
                                        proj.name
                                    ))),
                            );
                        } else {
                            col = col.children(proj_chats.into_iter().take(10).enumerate().map(
                                |(idx, chat)| {
                                    let session_id = chat.session_id.clone();
                                    let profile = chat.profile.clone();
                                    let source = sources_by_id
                                        .get(&chat.session_id)
                                        .cloned()
                                        .flatten();
                                    let status = BotRowStatus {
                                        working: chat.running,
                                        ..Default::default()
                                    };
                                    let row_mark =
                                        chat_row_mark(chat.profile.clone(), source, status, false);
                                    let inline_mark: Option<AnyElement> = match row_mark {
                                        ChatRowMark::Face => {
                                            let mut spec =
                                                self.owner_spec(&active_gw_id, &chat.profile);
                                            spec.status = status;
                                            Some(crate::bot_mark::bot_mark(spec, 16.))
                                        }
                                        ChatRowMark::Calendar => Some(
                                            theme::icon("calendar", 16., theme::muted())
                                                .into_any_element(),
                                        ),
                                        ChatRowMark::Mail => Some(
                                            theme::icon("mail", 16., theme::muted())
                                                .into_any_element(),
                                        ),
                                        ChatRowMark::Plain => None,
                                    };
                                    let subtitle = match chat.updated_at {
                                        Some(ts) => {
                                            format!("{} · {}", chat.bot_label, super::since(ts))
                                        }
                                        None => chat.bot_label.clone(),
                                    };
                                    div()
                                        .id(("share-proj-chat-row", idx))
                                        .mx_1()
                                        .px_3()
                                        .py(px(6.))
                                        .rounded(px(8.))
                                        .cursor_pointer()
                                        .hover(|el| el.bg(theme::hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pick_share_chat(
                                                session_id.clone(),
                                                profile.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .children(inline_mark)
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(theme::text())
                                                        .child(SharedString::from(chat.title)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme::muted())
                                                .child(SharedString::from(subtitle)),
                                        )
                                },
                            ));
                        }
                    }
                    SharePickerPage::Root => {
                // New chat row + Choose bot (Root page only)
                if !destinations.is_search {
                    let has_multiple_bots = destinations.bots.len() > 1;
                    let bot_choices: Vec<(String, String)> = destinations
                        .bots
                        .iter()
                        .map(|b| (b.profile.clone(), b.label.clone()))
                        .collect();
                    col = col.child(
                        div()
                            .mx_1()
                            .px_3()
                            .py(px(7.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .hover(|el| el.bg(theme::hover()))
                            .child(
                                div()
                                    .id("share-new-chat")
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pick_share_new_chat(None, None, cx);
                                    }))
                                    .child(
                                        div()
                                            .w(px(28.))
                                            .h(px(28.))
                                            .rounded_full()
                                            .bg(theme::surface_alt())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(theme::icon("plus", 14., theme::text())),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme::text())
                                                    .child("New chat"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::muted())
                                                    .child("with Hermes"),
                                            ),
                                    ),
                            )
                            .when(has_multiple_bots, |row| {
                                row.child(
                                    div()
                                        .id("share-choose-bot")
                                        .px(px(10.))
                                        .py(px(4.))
                                        .rounded_full()
                                        .bg(theme::surface_alt())
                                        .text_xs()
                                        .text_color(theme::text())
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.share_choose_bot_open = !this.share_choose_bot_open;
                                            cx.notify();
                                        }))
                                        .child("Choose bot ▾"),
                                )
                            }),
                    );
                    if self.share_choose_bot_open && has_multiple_bots {
                        col = col.child(
                            div()
                                .mx_3()
                                .mb_1()
                                .p_1()
                                .rounded(px(8.))
                                .bg(theme::surface_alt())
                                .border_1()
                                .border_color(theme::border())
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .children(bot_choices.into_iter().enumerate().map(|(idx, (profile, label))| {
                                    div()
                                        .id(("share-new-bot", idx))
                                        .px_2()
                                        .py(px(4.))
                                        .rounded(px(6.))
                                        .text_xs()
                                        .text_color(theme::text())
                                        .cursor_pointer()
                                        .hover(|el| el.bg(theme::hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pick_share_new_chat(Some(profile.clone()), None, cx);
                                        }))
                                        .child(SharedString::from(label))
                                })),
                        );
                    }
                }
                // Recent chats list (with P1 project tag)
                if !destinations.recent.is_empty() {
                    let sec_title = if destinations.is_search { "Chats" } else { "Recent" };
                    col = col
                        .child(
                            div()
                                .px_4()
                                .pt_2()
                                .pb_1()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::muted())
                                .child(sec_title),
                        )
                        .children(destinations.recent.iter().take(8).enumerate().map(
                            |(idx, chat)| {
                                let session_id = chat.session_id.clone();
                                let profile = chat.profile.clone();
                                let source = sources_by_id
                                    .get(&chat.session_id)
                                    .cloned()
                                    .flatten();
                                let status = BotRowStatus {
                                    working: chat.running,
                                    ..Default::default()
                                };
                                let row_mark =
                                    chat_row_mark(chat.profile.clone(), source, status, false);
                                let inline_mark: Option<AnyElement> = match row_mark {
                                    ChatRowMark::Face => {
                                        let mut spec =
                                            self.owner_spec(&active_gw_id, &chat.profile);
                                        spec.status = status;
                                        Some(crate::bot_mark::bot_mark(spec, 16.))
                                    }
                                    ChatRowMark::Calendar => Some(
                                        theme::icon("calendar", 16., theme::muted())
                                            .into_any_element(),
                                    ),
                                    ChatRowMark::Mail => Some(
                                        theme::icon("mail", 16., theme::muted())
                                            .into_any_element(),
                                    ),
                                    ChatRowMark::Plain => None,
                                };
                                let subtitle = match chat.updated_at {
                                    Some(ts) => {
                                        format!("{} · {}", chat.bot_label, super::since(ts))
                                    }
                                    None => chat.bot_label.clone(),
                                };
                                let project_tag = share_project_tag_text(chat.project_name.clone());
                                div()
                                    .id(("share-chat-row", idx))
                                    .mx_1()
                                    .px_3()
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .hover(|el| el.bg(theme::hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pick_share_chat(
                                            session_id.clone(),
                                            profile.clone(),
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .children(inline_mark)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme::text())
                                                    .child(SharedString::from(chat.title.clone())),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .children(project_tag.map(|tag| {
                                                let ink = if chat.project_matched { theme::accent() } else { theme::muted() };
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(if chat.project_matched { theme::accent_soft() } else { theme::surface_alt() })
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(3.))
                                                    .child(theme::icon("folder", 10., ink))
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(ink)
                                                            .child(SharedString::from(tag)),
                                                    )
                                            }))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(theme::muted())
                                                    .child(SharedString::from(subtitle)),
                                            ),
                                    )
                            },
                        ));
                }

                // Projects section (P1: up to 3 by last activity + "All projects")
                if !destinations.projects.is_empty() {
                    col = col
                        .child(
                            div()
                                .px_4()
                                .pt_2()
                                .pb_1()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::muted())
                                .child("Projects"),
                        )
                        .children(destinations.projects.iter().enumerate().map(|(idx, proj)| {
                            let proj_click = proj.clone();
                            let sub = match proj.last_active {
                                Some(ts) => format!("{} · {}", proj.count_label, super::since(ts)),
                                None => proj.count_label.clone(),
                            };
                            div()
                                .id(("share-project-row", idx))
                                .mx_1()
                                .px_3()
                                .py(px(6.))
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .hover(|el| el.bg(theme::hover()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.share_choose_bot_open = false;
                                    this.share_search.update(cx, |input, cx| {
                                        input.restore_draft(String::new(), cx)
                                    });
                                    this.share_page.open_project(proj_click.clone());
                                    cx.notify();
                                }))
                                .child(theme::icon("folder", 15., theme::muted()))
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
                                                .child(SharedString::from(proj.name.clone())),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme::muted())
                                                .child(SharedString::from(sub)),
                                        ),
                                )
                                .child(div().text_xs().text_color(theme::muted()).child("›"))
                        }))
                        .when(destinations.has_more_projects, |c| {
                            c.child(
                                div()
                                    .id("share-all-projects")
                                    .mx_1()
                                    .px_3()
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .hover(|el| el.bg(theme::hover()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.share_page.open_all_projects();
                                        cx.notify();
                                    }))
                                    .child(theme::icon("folder", 15., theme::muted()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme::text())
                                            .child("All projects"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::muted())
                                            .child(SharedString::from(format!(
                                                "{} ›",
                                                destinations.total_project_count
                                            ))),
                                    ),
                            )
                        });
                }
                // Bots row (Root page only)
                if !destinations.bots.is_empty() {
                    col = col
                        .child(
                            div()
                                .px_4()
                                .pt_2()
                                .pb_1()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::muted())
                                .child("Bots"),
                        )
                        .child(
                            div()
                                .px_3()
                                .pb_2()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .children(destinations.bots.iter().enumerate().map(|(idx, bot)| {
                                    let profile = bot.profile.clone();
                                    let canonical = bot.canonical_session_id.clone();
                                    let spec = self.owner_spec(&active_gw_id, &bot.profile);
                                    div()
                                        .id(("share-bot-chip", idx))
                                        .px_2()
                                        .py(px(5.))
                                        .rounded_full()
                                        .bg(theme::surface_alt())
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .text_xs()
                                        .text_color(theme::text())
                                        .cursor_pointer()
                                        .hover(|el| el.bg(theme::hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pick_share_bot(
                                                profile.clone(),
                                                canonical.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(crate::bot_mark::bot_mark(spec, 20.))
                                        .child(SharedString::from(bot.label.clone()))
                                })),
                        );
                }
                    }
                }

                // Quiet privacy footer
                col = col.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_xs()
                        .text_color(theme::muted())
                        .child("Opens the chat with this in the message box. Nothing is sent until you send it."),
                );
            }
            col.into_any_element()
        };

        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(56.))
                .bg(theme::scrim())
                .child(theme::arrive(
                    div()
                        .id("share-picker-modal")
                        .w(px(440.))
                        .max_w_full()
                        .rounded(px(14.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::surface())
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss_share(cx)))
                        .child(header)
                        .child(body),
                    "share-picker-in",
                    theme::QUICK,
                    theme::smooth(),
                    gpui::point(0., 0.),
                ))
                .into_any_element(),
        )
    }

    pub(super) fn render_share_landed_notice(&self) -> Option<AnyElement> {
        self.chat.share_landed_notice.then(|| {
            div()
                .id("share-landed-notice")
                .occlude()
                .self_center()
                .px_3()
                .py(px(4.))
                .rounded_full()
                .bg(theme::surface())
                .text_xs()
                .text_color(theme::muted())
                .child(SHARE_LANDED_NOTICE)
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext};

    use super::*;
    use crate::share::{PasteboardShareInput, build_desktop_share};

    #[gpui::test]
    fn known_bot_share_lands_before_history_and_failed_resolution_keeps_files(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello").unwrap();
        let share = build_desktop_share(PasteboardShareInput {
            file_paths: vec![file.clone()], urls: vec![], text: None,
        }, 0).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| Desktop::new(dir.path().to_path_buf(), None, cx));
        view.update(cx, |d, cx| {
            d.requests = tx;
            d.gateway = Some("g".into());
            d.gateways = vec![serde_json::from_value(serde_json::json!({
                "id": "g", "name": "G", "endpoint": "wss://g.example/api/ws",
                "auth_token": null, "operator_name": "Ana", "is_active": true,
                "mode": "remote", "credential_kind": "session_token", "paused": false
            })).unwrap()];
            d.connected = true;
            d.present_share(share.clone(), cx);
            d.pick_share_bot("scout".into(), Some("tip".into()), cx);
            assert_eq!(d.chat.attachments, vec![file.clone()]);
            assert_eq!(d.chat.key(), ("g".into(), "tip".into()));
            while let Ok(r) = rx.try_recv() { assert!(!matches!(r, Request::OpenBot { .. })); }
            d.busy = false;
            d.bots = Some(Ok(hermes_core::BotRoster {
                profiles: vec![], bot_mode_protocol: true, install_id: None,
            }));
            let background = ("g".to_owned(), "other".to_owned());
            d.land_bot_share(background.clone(), "other".into(), share.clone(), None, false, cx);
            assert!(matches!(rx.try_recv(), Ok(Request::Bots)));
            assert_eq!(d.live[&background].attachments, vec![file.clone()]);
            assert_eq!(d.chat.id, "tip");
            d.present_share(share, cx);
            d.pick_share_bot("other".into(), None, cx);
            let Ok(Request::ResolveShareBot { reply, .. }) = rx.try_recv() else { panic!() };
            assert!(reply.send(None).is_ok());
        });
        cx.run_until_parked();
        view.update(cx, |d, _| {
            assert_eq!(d.pending_share.as_ref().unwrap().accepted_paths(), vec![file]);
        });
    }

    #[gpui::test]
    fn removed_bot_gateway_cannot_create_a_tab_or_replace_a_newer_share(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let pending = |text: &str| build_desktop_share(PasteboardShareInput {
            text: Some(text.into()), ..Default::default()
        }, 0).unwrap();
        let view = cx.new(|cx| Desktop::new(dir.path().to_path_buf(), None, cx));
        view.update(cx, |d, cx| {
            d.present_share(pending("newer"), cx);
            let gone = ("gone".to_owned(), "tip".to_owned());
            d.land_bot_share(gone.clone(), "scout".into(), pending("older"), None, false, cx);
            assert!(!d.tabs.contains(&gone));
            assert!(d.chat_for(&gone).is_none());
            assert_eq!(d.pending_share.as_ref().unwrap().payload.composer_text, "newer");
        });
    }

    #[gpui::test]
    fn offline_project_share_keeps_files_and_options_until_explicit_send(cx: &mut TestAppContext) {
        use crate::composing::ComposeWork;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello").unwrap();
        let pending = build_desktop_share(PasteboardShareInput {
            file_paths: vec![file.clone()], urls: vec![], text: None,
        }, 0).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| Desktop::new(dir.path().to_path_buf(), None, cx));
        view.update(cx, |d, cx| {
            d.requests = tx;
            d.gateway = Some("g".into());
            d.connected = false;
            d.present_share(pending, cx);
            d.pick_share_new_chat(None, Some(ShareProjectDestination {
                project_id: "p".into(), name: "Team".into(), path: None,
                chat_count: 0, last_active: None, count_label: "0 chats".into(),
            }), cx);
            assert!(d.can_attach());
            assert_eq!(d.chat.attachments, vec![file.clone()]);
            assert!(!d.composer.read(cx).submit_enabled);
            assert!(d.compose(ComposeWork::Model { model: "m".into(), provider: "v".into() }, cx));
            assert!(d.compose(ComposeWork::Reasoning("high".into()), cx));
            assert!(d.compose(ComposeWork::Fast(true), cx));
            d.connected = true;
            d.update_composer(cx);
            assert!(d.composer.read(cx).submit_enabled && d.composer.read(cx).allow_empty_submit);
            assert!(rx.try_recv().is_err());
            d.submit(String::new(), cx);
            let Ok(Request::SendDraft { files, options, .. }) = rx.try_recv() else { panic!("expected draft send") };
            assert_eq!(files, vec![file]);
            assert_eq!(options.project_id.as_deref(), Some("p"));
            assert_eq!(options.model.as_deref(), Some("m"));
            assert_eq!(options.provider.as_deref(), Some("v"));
            assert_eq!(options.reasoning.as_deref(), Some("high"));
            assert_eq!(options.fast, Some(true));
            assert!(!d.can_attach());
            assert!(d.composer.read(cx).read_only);
            assert!(!d.compose(ComposeWork::Fast(false), cx));
        });
    }

    #[gpui::test]
    fn pending_share_shows_picker_and_landing_populates_composer_without_sending(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello share").unwrap();

        let pending = build_desktop_share(
            PasteboardShareInput {
                file_paths: vec![file.clone()],
                urls: vec!["https://www.publico.pt/economia/euribor".into()],
                text: None,
            },
            0,
        )
        .expect("share payload");

        let window = cx.new(|cx| Desktop::new(dir.path().to_path_buf(), None, cx));

        window.update(cx, |this, cx| {
            this.connected = true;
            this.session = Some(("s-1".into(), "default".into()));
            this.present_share(pending, cx);
            assert!(this.pending_share.is_some());
            this.pick_share_chat("s-1".into(), "default".into(), cx);
            assert!(this.pending_share.is_none());
            assert_eq!(this.chat.attachments, vec![file.clone()]);
            assert_eq!(
                this.composer.read(cx).content,
                "https://www.publico.pt/economia/euribor"
            );
            assert!(this.chat.share_landed_notice);
            assert!(!this.chat.submit.sending);

            // Clearing attachments and draft dismisses the per-chat notice.
            this.chat.attachments.clear();
            this.composer
                .update(cx, |input, cx| input.restore_draft(String::new(), cx));
            this.clear_share_landed_notice_if_empty(cx);
            assert!(!this.chat.share_landed_notice);
        });
    }
}
