//! The ⌘K palette, as the Swift app has it: type to filter commands, chats and gateways, arrows
//! move, Return runs the highlighted one. Typing also searches chats on the gateway by title and
//! content.

use std::{rc::Rc, time::Duration};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, SharedString, Window, div, prelude::*, px,
};

use super::{Confirm, Desktop};
use crate::{
    chat_tools::ChatWork,
    composer,
    gateway::SessionEdit,
    theme,
};

const SHOWN: usize = 40;

type Run = Rc<dyn Fn(&mut Desktop, &mut Window, &mut Context<Desktop>)>;

struct Entry {
    icon: &'static str,
    label: String,
    detail: String,
    run: Run,
}

fn entry(
    icon: &'static str,
    label: impl Into<String>,
    detail: impl Into<String>,
    run: impl Fn(&mut Desktop, &mut Window, &mut Context<Desktop>) + 'static,
) -> Entry {
    Entry {
        icon,
        label: label.into(),
        detail: detail.into(),
        run: Rc::new(run),
    }
}

/// Every word of the query appears in the text, in any order.
fn matches(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

impl Desktop {
    /// What the palette offers for a query: commands, then listed chats, gateways, and the
    /// gateway's search hits.
    fn palette_entries(&self, query: &str) -> Vec<Entry> {
        let mut commands = Vec::new();
        if self.gateway.is_some() || !self.gateways.is_empty() {
            commands.push(entry("plus", "New chat", "⌘N", |this, _, cx| {
                let profile = this.session.as_ref().map(|(_, profile)| profile.clone());
                this.open_draft(profile, None, None, None, cx);
            }));
        }
        if self.connected {
            commands.push(entry("users", "All bots…", "", |this, _, cx| {
                this.open_all_bots(cx);
            }));
            if self.can_edit() {
                commands.push(entry("plus-circle", "New bot…", "", |this, window, cx| {
                    this.open_bot_form(None, window, cx);
                }));
            }
        }
        commands.push(entry("settings", "Settings…", "⌘,", |this, _, cx| {
            this.show_settings(cx)
        }));
        if let Some((id, profile)) = self.session.clone() {
            if let Some(notice) = self.prompt_notices().first() {
                commands.push(entry(
                    crate::chat_view::pending_glyph(notice.kind),
                    "Focus prompt",
                    "⌥⌘↑",
                    |this, window, cx| this.focus_prompt_toast(window, cx),
                ));
            }
            if self.chat.streaming {
                commands.push(entry("square", "Stop the reply", "⌘.", |this, _, cx| {
                    this.stop(cx)
                }));
            }
            if self.tabs.len() > 1 && self.shown_tab().is_some() {
                commands.push(entry(
                    "arrow-left",
                    "Move tab left",
                    "⌘⌥←",
                    |this, _, cx| this.move_tab(-1, cx),
                ));
                commands.push(entry(
                    "arrow-right",
                    "Move tab right",
                    "⌘⌥→",
                    |this, _, cx| this.move_tab(1, cx),
                ));
            }
            let split_label = if self.split.is_some() {
                "Close split view"
            } else {
                "Split view"
            };
            commands.push(entry(
                "square-split-horizontal",
                split_label,
                "⌘\\",
                |this, _, cx| this.toggle_split(cx),
            ));
            commands.push(entry("x", "Close tab", "⌘W", |this, window, cx| {
                this.close_shown_tab(window, cx)
            }));
            commands.push(entry("panel-right", "Workspace", "", |this, _, cx| {
                this.toggle_workspace(cx)
            }));
            if self.can_edit() {
                commands.push(entry(
                    "pencil",
                    "Rename this chat",
                    "",
                    |this, window, cx| this.start_rename(window, cx),
                ));
                commands.push(entry(
                    "git-branch",
                    "Branch this chat",
                    "",
                    |this, _, cx| this.chat_work(ChatWork::Branch, cx),
                ));
                commands.push(entry("shrink", "Compress context…", "", |this, _, _| {
                    this.confirm_delete = Some(Confirm::Compress)
                }));
                commands.push(entry("undo-2", "Undo last turn…", "", |this, _, _| {
                    this.confirm_delete = Some(Confirm::Undo)
                }));
                let (archive_id, archive_profile) = (id.clone(), profile.clone());
                commands.push(entry(
                    "archive",
                    "Archive this chat",
                    "",
                    move |this, _, cx| {
                        this.edit_session(
                            archive_id.clone(),
                            archive_profile.clone(),
                            SessionEdit::Archive(true),
                            cx,
                        )
                    },
                ));
                let title = self.chat.title.clone();
                commands.push(entry(
                    "trash-2",
                    "Delete this chat…",
                    "",
                    move |this, _, _| {
                        this.confirm_delete = Some(Confirm::Chat {
                            id: id.clone(),
                            profile: profile.clone(),
                            title: title.clone(),
                        })
                    },
                ));
            }
        }
        let chats = self.profiles.iter().flat_map(|group| {
            group.sessions.iter().chain(&group.messaging).map(|row| {
                let (id, profile) = (row.session_id.clone(), row.profile.clone());
                entry(
                    "message-square",
                    super::sidebar::row_title(row),
                    row.profile.clone(),
                    move |this, _, cx| this.open_chat(id.clone(), profile.clone(), cx),
                )
            })
        });
        let gateways = self.gateways.iter().flat_map(|gateway| {
            let switch_id = gateway.id.clone();
            let toggle_id = gateway.id.clone();
            let paused = gateway.paused;
            let switch = entry(
                "server",
                format!("Switch to {}", gateway.name),
                if paused { "gateway · Paused" } else { "gateway" },
                move |this, _, cx| this.connect_gateway(switch_id.clone(), false, cx),
            );
            let toggle = entry(
                if paused { "play" } else { "pause" },
                format!("{} {}", if paused { "Resume" } else { "Pause" }, gateway.name),
                if paused { "gateway · Paused" } else { "gateway" },
                move |this, _, cx| this.set_gateway_paused(toggle_id.clone(), !paused, cx),
            );
            [switch, toggle]
        });
        let mut entries: Vec<Entry> = commands
            .into_iter()
            .chain(chats)
            .chain(gateways)
            .filter(|entry| matches(&format!("{} {}", entry.label, entry.detail), query))
            .take(SHOWN)
            .collect();
        if !query.is_empty() && self.palette_query == query {
            for hit in &self.palette_hits {
                let (id, profile) = (hit.session_id.clone(), hit.profile.clone());
                let title = hit.title.clone().unwrap_or_else(|| "Untitled chat".into());
                // A listed chat that matched by title is not offered twice.
                if entries.iter().any(|entry| entry.label == title) {
                    continue;
                }
                entries.push(entry(
                    "search",
                    title,
                    format!("{profile} · {}", hit.snippet.replace('\n', " ")),
                    move |this, _, cx| this.open_chat(id.clone(), profile.clone(), cx),
                ));
            }
        }
        entries
    }

    /// Called whenever the palette's field changes: back to the first row, and a search once
    /// typing pauses.
    pub(super) fn palette_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.palette.read(cx).content.trim().to_owned();
        if query == self.palette_typed {
            return;
        }
        self.palette_typed = query.clone();
        self.palette_index = 0;
        cx.notify();
        if query.chars().count() < 2 {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.palette_open && this.palette_typed == query {
                    this.search_chats(query, cx);
                }
            });
        })
        .detach();
    }

    fn move_palette(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.palette_entries(&self.palette_typed).len() as isize;
        if count > 0 {
            self.palette_index = (self.palette_index as isize + step).rem_euclid(count) as usize;
            self.palette_scroll.scroll_to_item(self.palette_index);
            cx.notify();
        }
    }

    pub(super) fn run_palette(
        &mut self,
        query: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self
            .palette_entries(query)
            .get(index)
            .map(|entry| entry.run.clone())
        else {
            return;
        };
        self.close_palette(window, cx);
        run(self, window, cx);
        cx.notify();
    }

    pub(super) fn render_palette(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.palette_typed.clone();
        let entries = self.palette_entries(&query);
        let nothing = entries.is_empty();
        let rows = entries.into_iter().enumerate().map(|(index, entry)| {
            let chosen = index == self.palette_index;
            let query = query.clone();
            div()
                .id(("palette-row", index))
                .flex_none()
                .px_3()
                .py(px(6.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .when(chosen, |row| row.bg(theme::accent_soft()))
                .when(!chosen, |row| row.hover(|row| row.bg(theme::hover())))
                .child(theme::icon(entry.icon, 14., theme::muted()))
                .child(
                    div()
                        .max_w(px(330.))
                        .truncate()
                        .child(SharedString::from(entry.label)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(entry.detail),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_palette(&query, index, window, cx)
                }))
        });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(90.))
            .bg(theme::scrim())
            .child(theme::arrive(
                div()
                    .id("command-palette")
                    .w(px(600.))
                    .max_w_full()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::surface())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_mouse_down_out(
                        cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                    )
                    .capture_action(cx.listener(|this, _: &composer::Up, _, cx| {
                        cx.stop_propagation();
                        this.move_palette(-1, cx);
                    }))
                    .capture_action(cx.listener(|this, _: &composer::Down, _, cx| {
                        cx.stop_propagation();
                        this.move_palette(1, cx);
                    }))
                    .capture_action(cx.listener(|this, _: &composer::Submit, window, cx| {
                        cx.stop_propagation();
                        let (query, index) = (this.palette_typed.clone(), this.palette_index);
                        this.run_palette(&query, index, window, cx);
                    }))
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(theme::border())
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(theme::icon("search", 16., theme::muted()))
                            .child(div().flex_1().min_w_0().child(self.palette.clone())),
                    )
                    .child(
                        div()
                            .id("palette-rows")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .track_scroll(&self.palette_scroll)
                            .p_1()
                            .flex()
                            .flex_col()
                            .children(rows),
                    )
                    .when(nothing, |panel| {
                        panel.child(
                            div()
                                .p_4()
                                .text_sm()
                                .text_color(theme::muted())
                                .child(format!("Nothing matches “{query}”")),
                        )
                    })
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .border_t_1()
                            .border_color(theme::border())
                            .text_xs()
                            .text_color(theme::faint())
                            .child(if self.palette_status.is_empty() {
                                "↑↓ move    ↵ run    esc close".to_owned()
                            } else {
                                self.palette_status.clone()
                            }),
                    ),
                "palette-in",
                200,
                gpui::ease_out_quint(),
                gpui::point(0., -10.),
            ))
            // The dimming comes up with it rather than at once.
            .with_animation(
                "palette-scrim",
                Animation::new(Duration::from_millis(150)),
                |scrim, delta| scrim.opacity(delta),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn every_word_must_appear_in_any_order() {
        assert!(matches("Compress context…", "context comp"));
        assert!(matches("Switch to Home server gateway", "home"));
        assert!(!matches("New chat", "new tab"));
        assert!(matches("anything", ""));
    }
}
