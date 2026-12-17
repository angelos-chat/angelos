//! The chat header's More bar (unread, branch, compress, undo, export, copy ID) and the context
//! panel: what fills the chat's context window, and the account's plan usage.

use std::path::PathBuf;

use gpui::{AnyElement, ClipboardItem, Context, SharedString, div, prelude::*, px, relative, rgb};
use hermes_core::models::{ContextBreakdown, UsageBars};

use super::{
    Confirm, Desktop, item,
    sidebar::{heading, muted},
    theme,
};
use crate::{
    chat_tools::{ChatDone, ChatWork},
    gateway::{Request, SessionEdit},
};

/// What a More button does.
type Run = Box<dyn Fn(&mut Desktop, &mut Context<Desktop>)>;

/// The context panel's two reads; `None` while they load.
#[derive(Default)]
pub struct Inspector {
    pub open: bool,
    context: Option<Result<ContextBreakdown, String>>,
    usage: Option<Result<UsageBars, String>>,
}

fn short(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => format!("{:.1}k", tokens as f64 / 1_000.0),
        _ => format!("{:.1}M", tokens as f64 / 1_000_000.0),
    }
}

fn swatch(color: &str) -> u32 {
    u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or(0x2f6fed)
}

impl Desktop {
    pub(super) fn chat_work(&mut self, work: ChatWork, cx: &mut Context<Self>) {
        let Some((id, profile)) = self.session.clone() else {
            return;
        };
        if self.can_edit() && self.send(Request::Chat { id, profile, work }, cx) {
            self.editing = true;
            cx.notify();
        }
    }

    fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        if self.inspector.open {
            self.inspector.open = false;
        } else {
            self.inspector = Inspector {
                open: true,
                ..Default::default()
            };
            self.workspace_open = false;
            self.sync_workspace(cx);
            self.chat_work(ChatWork::Context, cx);
        }
        cx.notify();
    }

    pub(super) fn chat_done(
        &mut self,
        id: String,
        result: Result<ChatDone, String>,
        cx: &mut Context<Self>,
    ) {
        // Reading a chat's "Show reasoning" holds nothing else back (see `read_reasoning`).
        if !matches!(&result, Ok(ChatDone::Reasoning { read: true, .. })) {
            self.editing = false;
        }
        let current = self.session.as_ref().is_some_and(|(open, _)| open == &id);
        let done = match result {
            Ok(done) => done,
            Err(error) => {
                if self.inspector.context.is_none() {
                    self.inspector.context = Some(Err(error.clone()));
                }
                self.notice = error;
                return;
            }
        };
        match done {
            ChatDone::Unread(unread) => {
                for row in self
                    .profiles
                    .iter_mut()
                    .flat_map(|g| g.sessions.iter_mut().chain(g.messaging.iter_mut()))
                    .filter(|row| row.session_id == id)
                {
                    row.unread = unread;
                }
                self.notice = if unread {
                    "Marked as unread."
                } else {
                    "Marked as read."
                }
                .into();
            }
            // The worker opens the branch itself.
            ChatDone::Branched(_) => self.notice = "Branched this chat.".into(),
            ChatDone::Compressed(kept) => {
                self.notice = match kept {
                    Some(kept) => format!("Context compressed. {kept} messages retained."),
                    None => "Context compressed.".into(),
                };
            }
            ChatDone::Undone(outcome) => {
                if outcome.rewound_count == 0 {
                    self.notice = "Nothing to undo: the chat has no user turn yet.".into();
                } else {
                    // The removed message goes back to the composer.
                    if let Some(text) = outcome.target_text {
                        self.composer
                            .update(cx, |input, cx| input.restore_draft(text, cx));
                    }
                    self.notice = "Undid the last turn.".into();
                }
            }
            ChatDone::Exported(export) => self.save_export(export.filename, export.json, cx),
            ChatDone::Context(context, usage) => {
                if current {
                    self.inspector.context = Some(*context);
                    self.inspector.usage = Some(*usage);
                }
            }
            ChatDone::Reasoning { shown, read } => {
                if current {
                    self.chat.show_reasoning = Some(shown);
                }
                if !read {
                    self.notice = if shown {
                        "This chat shows its reasoning."
                    } else {
                        "This chat hides its reasoning."
                    }
                    .into();
                }
            }
        }
    }

    /// Reads the chat's own "Show reasoning" when its menu opens, if not known yet. A read, not
    /// an edit: it holds no other change back.
    pub(super) fn read_reasoning(&mut self, cx: &mut Context<Self>) {
        if self.chat.show_reasoning.is_some() || !self.connected {
            return;
        }
        if let Some((id, profile)) = self.session.clone() {
            self.send(
                Request::Chat {
                    id,
                    profile,
                    work: ChatWork::ShowReasoning(None),
                },
                cx,
            );
        }
    }

    fn save_export(&mut self, name: String, json: String, cx: &mut Context<Self>) {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let directory = if home.join("Downloads").is_dir() {
            home.join("Downloads")
        } else {
            home
        };
        let selection = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(destination))) = selection.await else {
                return;
            };
            let result = std::fs::write(&destination, json);
            let _ = this.update(cx, |this, cx| {
                this.notice = match result {
                    Ok(()) => "Chat exported.".into(),
                    Err(error) => format!("Could not export the chat: {error}"),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// The More button's menu.
    pub(super) fn more_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.more_open {
            return None;
        }
        let (id, _) = self.session.clone()?;
        let can = self.can_edit() && !self.chat.streaming;
        let unread = self.listed_row(&id).is_some_and(|row| row.unread);
        let title = self.chat.title.clone();
        let row = |key: &'static str,
                   icon: &'static str,
                   label: &'static str,
                   enabled: bool,
                   run: Run,
                   cx: &mut Context<Self>| {
            theme::menu_row(key, Some(icon), label, enabled).when(enabled, |row| {
                row.on_click(cx.listener(move |this, _, _, cx| {
                    this.more_open = false;
                    run(this, cx);
                    cx.notify();
                }))
            })
        };
        // What the header's buttons did: rename, pin, archive, move, delete.
        let can_edit = self.can_edit();
        let listed = self.listed_row(&id);
        let pinned = listed.is_some_and(|row| row.pinned);
        let archived = listed.is_some_and(|row| row.archived)
            || self
                .archived
                .as_ref()
                .and_then(|rows| rows.as_ref().ok())
                .is_some_and(|rows| rows.iter().any(|row| row.session_id == id));
        let profile = self.session.clone().map(|(_, profile)| profile).unwrap_or_default();
        let edit = |key: &'static str,
                    icon: &'static str,
                    label: &'static str,
                    change: SessionEdit,
                    cx: &mut Context<Self>| {
            let (id, profile) = (id.clone(), profile.clone());
            row(
                key,
                icon,
                label,
                can_edit,
                Box::new(move |this, cx| {
                    this.edit_session(id.clone(), profile.clone(), change.clone(), cx)
                }),
                cx,
            )
        };
        let chat_rows = vec![
            if pinned {
                edit("more-pin", "pin-off", "Unpin", SessionEdit::Pin(false), cx)
            } else {
                edit("more-pin", "pin", "Pin", SessionEdit::Pin(true), cx)
            },
            if archived {
                edit(
                    "more-archive",
                    "archive-restore",
                    "Restore",
                    SessionEdit::Archive(false),
                    cx,
                )
            } else {
                edit("more-archive", "archive", "Archive", SessionEdit::Archive(true), cx)
            },
            theme::menu_row("more-rename", Some("pencil"), "Rename", can_edit).when(
                can_edit,
                |row| {
                    row.on_click(cx.listener(|this, _, window, cx| {
                        this.more_open = false;
                        this.start_rename(window, cx);
                        cx.notify();
                    }))
                },
            ),
            row(
                "more-move",
                "folder-input",
                "Move to project…",
                can_edit,
                Box::new(|this, cx| {
                    if let Some((id, profile)) = this.session.clone() {
                        this.begin_move(
                            id,
                            this.chat.stored_id.clone(),
                            profile,
                            this.chat.title.clone(),
                            cx,
                        );
                    }
                }),
                cx,
            ),
            {
                let (id, profile, title) = (id.clone(), profile.clone(), title.clone());
                row(
                    "more-delete",
                    "trash-2",
                    "Delete",
                    can_edit,
                    Box::new(move |this, _| {
                        this.confirm_delete = Some(Confirm::Chat {
                            id: id.clone(),
                            profile: profile.clone(),
                            title: title.clone(),
                        });
                    }),
                    cx,
                )
            },
        ];
        let rows = vec![
            row(
                "more-unread",
                "message-square",
                if unread {
                    "Mark as read"
                } else {
                    "Mark as unread"
                },
                can,
                Box::new(move |this, cx| this.chat_work(ChatWork::Unread(!unread), cx)),
                cx,
            ),
            row(
                "more-branch",
                "git-branch",
                "Branch",
                can,
                Box::new(|this, cx| this.chat_work(ChatWork::Branch, cx)),
                cx,
            ),
            row(
                "more-compress",
                "shrink",
                "Compress context…",
                can,
                Box::new(|this, _| this.confirm_delete = Some(Confirm::Compress)),
                cx,
            ),
            row(
                "more-undo",
                "undo-2",
                "Undo last turn…",
                can,
                Box::new(|this, _| this.confirm_delete = Some(Confirm::Undo)),
                cx,
            ),
            row(
                "more-export",
                "download",
                "Export…",
                can,
                Box::new(move |this, cx| this.chat_work(ChatWork::Export(title.clone()), cx)),
                cx,
            ),
            row(
                "more-copy",
                "copy",
                "Copy session ID",
                true,
                Box::new(move |this, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
                    this.notice = "Copied the session ID.".into();
                }),
                cx,
            ),
            row(
                "more-context",
                "gauge",
                "Context and usage",
                true,
                Box::new(|this, cx| this.toggle_inspector(cx)),
                cx,
            ),
            // This chat's own "Show reasoning" (R14); ticked while on. Known once read.
            {
                let shown = self.chat.show_reasoning;
                theme::menu_row(
                    "more-reasoning",
                    shown.filter(|on| *on).map(|_| "check"),
                    "Show reasoning",
                    can && shown.is_some(),
                )
                .aria_selected(shown == Some(true))
                .when(can && shown.is_some(), |row| {
                    row.on_click(cx.listener(move |this, _, _, cx| {
                        this.more_open = false;
                        let shown = this.chat.show_reasoning.unwrap_or(false);
                        this.chat_work(ChatWork::ShowReasoning(Some(!shown)), cx);
                        cx.notify();
                    }))
                })
            },
        ];
        Some(
            theme::popover(
                self.viewport,
                gpui::Anchor::TopRight,
                gpui::point(px(28.), px(4.)),
                div()
                    .w(px(220.))
                    .children(chat_rows)
                    .child(div().my_1().h(px(1.)).bg(theme::border()))
                    .children(rows),
                cx.listener(|this, _, _, cx| {
                    this.more_open = false;
                    cx.notify();
                }),
            )
            .into_any_element(),
        )
    }

    pub(super) fn inspector_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let bar = |fraction: f32, color: u32| {
            div()
                .h(px(8.))
                .w(relative(fraction.clamp(0., 1.)))
                .bg(rgb(color))
        };
        let track = || {
            div()
                .flex()
                .h(px(8.))
                .rounded_full()
                .overflow_hidden()
                .bg(crate::theme::border())
        };
        let line = |left: String, right: String| {
            div()
                .flex()
                .gap_2()
                .text_sm()
                .child(div().flex_1().min_w_0().truncate().child(left))
                .child(muted(right))
        };
        let context = match &self.inspector.context {
            None => vec![muted("Reading the context…").into_any_element()],
            Some(Err(error)) => vec![muted(error.clone()).into_any_element()],
            Some(Ok(b)) => {
                let mut rows = Vec::new();
                if b.categories.is_empty() {
                    rows.push(
                        muted("Nothing counted yet: the agent builds its context with the first turn.")
                            .into_any_element(),
                    );
                } else {
                    let total = b
                        .categories
                        .iter()
                        .map(|c| c.tokens)
                        .sum::<u64>()
                        .max(b.context_max)
                        .max(1);
                    rows.push(
                        track()
                            .children(
                                b.categories
                                    .iter()
                                    .map(|c| bar(c.tokens as f32 / total as f32, swatch(&c.color))),
                            )
                            .into_any_element(),
                    );
                    for category in &b.categories {
                        rows.push(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .size(px(8.))
                                        .rounded_full()
                                        .bg(rgb(swatch(&category.color))),
                                )
                                .child(
                                    line(category.label.clone(), short(category.tokens)).flex_1(),
                                )
                                .into_any_element(),
                        );
                    }
                }
                rows.push(
                    muted(format!(
                        "{} of {} ({}%){}",
                        short(b.context_used),
                        short(b.context_max),
                        b.context_percent,
                        if b.context_estimated {
                            " · estimated"
                        } else {
                            ""
                        }
                    ))
                    .into_any_element(),
                );
                if !b.files.is_empty() {
                    rows.push(heading("Context files").into_any_element());
                    for file in &b.files {
                        rows.push(
                            line(
                                file.label.clone(),
                                if file.loaded {
                                    short(file.est_tokens)
                                } else {
                                    file.status.clone()
                                },
                            )
                            .into_any_element(),
                        );
                    }
                }
                rows
            }
        };
        let usage = match &self.inspector.usage {
            None => vec![muted("Reading usage…").into_any_element()],
            Some(Err(error)) => vec![muted(error.clone()).into_any_element()],
            Some(Ok(usage))
                if usage.available && (usage.plan_bar.is_some() || usage.topup_bar.is_some()) =>
            {
                let mut rows = vec![
                    heading(SharedString::from(
                        usage
                            .plan_name
                            .clone()
                            .map(|name| format!("Plan: {name}"))
                            .unwrap_or_else(|| "Plan usage".into()),
                    ))
                    .into_any_element(),
                ];
                for usage_bar in [&usage.plan_bar, &usage.topup_bar].into_iter().flatten() {
                    rows.push(
                        track()
                            .child(bar(usage_bar.fill_fraction as f32, 0x2f6fed))
                            .into_any_element(),
                    );
                    rows.push(
                        line(
                            if usage_bar.kind == "plan" {
                                "Plan".into()
                            } else {
                                "Top-up".into()
                            },
                            format!(
                                "{} left of {}",
                                usage_bar.remaining_display, usage_bar.total_display
                            ),
                        )
                        .into_any_element(),
                    );
                }
                if let Some(renews) = &usage.renews_display {
                    rows.push(muted(format!("Renews {renews}")).into_any_element());
                }
                rows
            }
            Some(Ok(_)) => vec![muted("No plan usage for this profile.").into_any_element()],
        };
        div()
            .id("inspector")
            .w(px(300.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(crate::theme::border())
            .bg(crate::theme::surface_alt())
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading("Context"))
                    .child(
                        item("inspector-close", "Close".into(), false, true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.inspector.open = false;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .children(context)
            .children(usage)
            .into_any_element()
    }
}
