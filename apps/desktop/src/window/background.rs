//! The chat's background-process bar over its composer (the phones' `BackgroundWorkRow` /
//! `ComposerBackgroundBar`), and the one timer that reads each live chat's background work when
//! it is due. What is read when, and what the bar says, is `background_work`'s.

use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, FontWeight, MouseButton,
    SharedString, Task, div, prelude::*, px,
};
use hermes_core::models::ConnectionStatus;

use super::{
    Desktop,
    chats::{Chat, Key},
};
use crate::{
    background_work::{self, Phase, Seen},
    gateway::Request,
    theme,
    workspace::BackgroundAsk,
};

/// What the reads care about on screen: when it changes, the timer is aimed again.
#[derive(Clone, Default, PartialEq, Eq)]
struct Screen {
    shown: Option<Key>,
    beside: Option<Key>,
    panel: bool,
    covered: bool,
    active: bool,
}

/// One timer for every live chat, aimed at the earliest thing due (`BackgroundWork::next_wake`);
/// nothing runs while nothing is due.
#[derive(Default)]
pub struct BackgroundTimer {
    screen: Screen,
    /// A chat's background work moved: aim the timer again (set where the chats may be swapped
    /// around, `Desktop::with_chat`; done by `settle_background`).
    pub dirty: bool,
    wake: Option<(Instant, Task<()>)>,
}

impl Desktop {
    fn chat_mut(&mut self, key: &Key) -> Option<&mut Chat> {
        if self.shows(key) {
            Some(&mut self.chat)
        } else {
            self.live.get_mut(key)
        }
    }

    /// The shown chat and the ones set aside.
    fn live_chats(&self) -> impl Iterator<Item = &Chat> {
        self.session
            .is_some()
            .then_some(&self.chat)
            .into_iter()
            .chain(self.live.values())
    }

    fn covered(&self) -> bool {
        self.settings_open || self.groups.open.is_some() || self.kanban.open
    }

    fn processes_panel_shown(&self, cx: &App) -> bool {
        self.workspace_pane_visible() && self.workspace.read(cx).shows_processes()
    }

    /// Where `key`'s chat is, as its reads care.
    fn background_seen(&self, key: &Key, cx: &App) -> Seen {
        let shown = self.shows(key);
        let beside = self.split.as_ref().is_some_and(|split| &split.key == key);
        let drawn = self.window_active && !self.covered();
        Seen {
            on_screen: drawn && (shown || beside),
            panel: drawn && shown && self.processes_panel_shown(cx),
            ready: !self.is_gateway_paused(&key.0)
                && matches!(self.statuses.get(&key.0), Some(ConnectionStatus::Connected)),
        }
    }

    /// From `render`: aims the timer again when what is on screen changed, or a chat's
    /// background work moved. A comparison, nothing more, while neither did.
    pub(super) fn sync_background_screen(&mut self, cx: &mut Context<Self>) {
        let panel = self.processes_panel_shown(cx);
        let covered = self.covered();
        let screen = &self.background_timer.screen;
        let shown = self
            .session
            .is_some()
            .then(|| (self.chat.gateway.as_str(), self.chat.id.as_str()));
        let same = screen
            .shown
            .as_ref()
            .map(|(gateway, id)| (gateway.as_str(), id.as_str()))
            == shown
            && screen.beside.as_ref() == self.split.as_ref().map(|split| &split.key)
            && screen.panel == panel
            && screen.covered == covered
            && screen.active == self.window_active;
        if same && !self.background_timer.dirty {
            return;
        }
        if !same {
            self.background_timer.screen = Screen {
                shown: self.session.is_some().then(|| self.chat.key()),
                beside: self.split.as_ref().map(|split| split.key.clone()),
                panel,
                covered,
                active: self.window_active,
            };
        }
        self.settle_background(true, cx);
    }

    /// After a chat's background work moved (an event, an answer, a connection): the Processes
    /// tab sees it, and the timer is aimed again. Not while a set-aside chat stands in.
    pub(super) fn settle_background(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.background || !(force || self.background_timer.dirty) {
            return;
        }
        self.background_timer.dirty = false;
        self.push_background_panel(cx);
        self.schedule_background(cx);
        cx.notify();
    }

    /// The shown chat's background work, to the Processes tab while it shows.
    pub(super) fn push_background_panel(&mut self, cx: &mut Context<Self>) {
        if self.background || self.session.is_none() || !self.processes_panel_shown(cx) {
            return;
        }
        let panel = self.chat.background.panel();
        self.workspace
            .update(cx, |workspace, cx| workspace.set_background(panel, cx));
    }

    fn schedule_background(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let wake = self
            .live_chats()
            .filter_map(|chat| {
                let seen = self.background_seen(&chat.key(), cx);
                chat.background.next_wake(now, seen)
            })
            .min();
        let Some(at) = wake else {
            self.background_timer.wake = None;
            return;
        };
        if self
            .background_timer
            .wake
            .as_ref()
            .is_some_and(|(aimed, _)| *aimed == at)
        {
            return;
        }
        let delay = at.saturating_duration_since(now);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.background_timer.wake = None;
                this.background_tick(cx);
            });
        });
        self.background_timer.wake = Some((at, task));
    }

    /// Sends the reads that are due, then aims the timer at the next thing.
    fn background_tick(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let seen: Vec<(Key, Seen)> = self
            .live_chats()
            .map(|chat| {
                let key = chat.key();
                let seen = self.background_seen(&key, cx);
                (key, seen)
            })
            .collect();
        let mut sends = Vec::new();
        for (key, seen) in seen {
            let Some(chat) = self.chat_mut(&key) else {
                continue;
            };
            let profile = chat.profile.clone();
            for (id, work) in chat.background.take_reads(now, seen) {
                sends.push((key.clone(), profile.clone(), id, work));
            }
        }
        for (key, profile, id, work) in sends {
            self.send_background(key, profile, id, work);
        }
        self.settle_background(true, cx);
    }

    fn send_background(&mut self, key: Key, profile: String, id: u64, work: background_work::Work) {
        let (gateway, session) = key.clone();
        let request = Request::Background {
            gateway,
            session,
            profile,
            id,
            work,
        };
        if self.requests.send(request).is_err()
            && let Some(chat) = self.chat_mut(&key)
        {
            chat.background.forget(id);
        }
    }

    /// The Processes tab asked to read the chat's background work again, or to act on it.
    pub(super) fn background_ask(&mut self, key: Key, ask: &BackgroundAsk, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_mut(&key) else {
            return;
        };
        match ask {
            BackgroundAsk::Refresh => chat.background.ask_now(Instant::now()),
            BackgroundAsk::Act(work) => {
                let profile = chat.profile.clone();
                let (id, work) = chat.background.act(work.clone());
                self.send_background(key, profile, id, work);
            }
        }
        self.settle_background(true, cx);
    }

    /// A call handed to the background, from its card: the shown chat's Processes.
    pub(super) fn open_processes(&mut self, cx: &mut Context<Self>) {
        let (key, profile) = (self.chat.key(), self.chat.profile.clone());
        self.open_background(key, profile, cx);
    }

    /// The bar's click: the Workspace opens on the chat's Processes (the phones open their
    /// Agents & Processes pane). A chat beside the shown one becomes the shown one first.
    fn open_background(&mut self, key: Key, profile: String, cx: &mut Context<Self>) {
        if !self.shows(&key) {
            self.focus_chat(key.clone(), profile, cx);
            if !self.shows(&key) {
                return;
            }
        }
        self.inspector.open = false;
        self.workspace_open = true;
        // Files and Changes follow the chat's project, as when the Workspace is opened.
        self.ensure_projects_loaded_for_preview(&key.0, cx);
        self.sync_workspace(cx);
        self.workspace
            .update(cx, |workspace, cx| workspace.show_processes(cx));
        self.settle_background(true, cx);
    }

    /// The bar over `chat`'s composer while something it started runs: the busy ring, the
    /// core's words, the first command, a chevron. It rises in on the spring and sinks away
    /// when the last one ends; with Reduce motion it only fades. `beside`: in the split pane,
    /// where a press first makes the chat the shown one.
    pub(super) fn background_bar(
        &self,
        chat: &Chat,
        beside: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reduce = theme::reduce_motion();
        let (bar, phase, turn) = chat.background.bar_at(Instant::now(), reduce)?;
        let leaving = matches!(phase, Phase::Leaving { .. });
        let (key, profile) = (chat.key(), chat.profile.clone());
        let label = match &bar.detail {
            Some(detail) => format!("{}: {detail}", bar.summary),
            None => bar.summary.clone(),
        };
        let row = div()
            .id(SharedString::from(format!("background-bar/{}", chat.id)))
            .occlude()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface())
            .text_size(px(13.))
            .child(theme::busy_ring(14.))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(bar.summary.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::FONT_MONO)
                    .text_xs()
                    .text_color(theme::muted())
                    .children(bar.detail.clone()),
            )
            .child(theme::icon("chevron-right", 14., theme::faint()))
            // Leaving, it is only a picture of what was.
            .when(!leaving, |row| {
                let (mouse_key, mouse_profile) = (key.clone(), profile.clone());
                row.role(gpui::Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|row| row.bg(theme::surface_alt()))
                    .tooltip(theme::tooltip("Opens the workspace's processes"))
                    .when(beside, |row| {
                        row.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_background(mouse_key.clone(), mouse_profile.clone(), cx);
                            }),
                        )
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        // In the split pane a press already opened it; Return and Space still do.
                        if beside && !matches!(event, ClickEvent::Keyboard(_)) {
                            return;
                        }
                        this.open_background(key.clone(), profile.clone(), cx);
                    }))
            });
        // Resting under the id it arrived under, so the ring turns on without a jump.
        let id = SharedString::from(format!("background-bar/{}/{turn}", chat.id));
        if phase == Phase::Resting {
            return Some(theme::settled(id, row).into_any_element());
        }
        let milliseconds = background_work::bar_motion_ms(reduce);
        Some(
            row.with_animation(
                id,
                Animation::new(Duration::from_millis(milliseconds)),
                move |row, delta| {
                    let (opacity, rise) = background_work::bar_motion(delta, leaving, reduce);
                    row.opacity(opacity).relative().top(px(rise))
                },
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext};
    use hermes_core::{models::SessionEvent, workspace::ProcessKillOutcome};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::{
        background_work::{Done, SETTLE, Said, Work},
        gateway::Update,
    };

    fn chat(id: &str) -> Chat {
        Chat {
            gateway: "gw".into(),
            id: id.into(),
            profile: "default".into(),
            ..Chat::default()
        }
    }

    /// A window showing `s1`, with `s2` set aside, both on gateway `gw`; and what it sends.
    fn desktop(
        connected: bool,
        cx: &mut TestAppContext,
    ) -> (
        gpui::Entity<Desktop>,
        UnboundedReceiver<Request>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            d.requests = tx;
            d.gateway = Some("gw".into());
            d.session = Some(("s1".into(), "default".into()));
            d.chat = chat("s1");
            d.live.insert(("gw".into(), "s2".into()), chat("s2"));
            if connected {
                d.statuses.insert("gw".into(), ConnectionStatus::Connected);
            }
            d
        });
        (view, rx, dir)
    }

    /// The background requests sent so far, as `(session, id, work)`.
    fn sent(rx: &mut UnboundedReceiver<Request>) -> Vec<(String, u64, Work)> {
        let mut out = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Background {
                gateway,
                session,
                profile,
                id,
                work,
            } = request
            {
                assert_eq!((gateway.as_str(), profile.as_str()), ("gw", "default"));
                out.push((session, id, work));
            }
        }
        out
    }

    fn said(view: &gpui::Entity<Desktop>, key: &Key, cx: &mut TestAppContext) -> Option<Said> {
        view.read_with(cx, |d, _| {
            d.chat_for(key)
                .and_then(|chat| chat.background.panel().said)
        })
    }

    #[gpui::test]
    fn an_answer_lands_only_on_the_chat_that_asked(cx: &mut TestAppContext) {
        let (view, mut rx, _dir) = desktop(false, cx);
        let (s1, s2): (Key, Key) = (("gw".into(), "s1".into()), ("gw".into(), "s2".into()));
        let kill = Work::Kill {
            process_id: "p1".into(),
        };
        view.update(cx, |d, cx| {
            d.background_ask(s1.clone(), &BackgroundAsk::Act(kill.clone()), cx)
        });
        let sends = sent(&mut rx);
        assert_eq!(sends.len(), 1);
        let (session, id, work) = sends[0].clone();
        assert_eq!((session.as_str(), work), ("s1", kill));
        let answer = || {
            Box::new(Update::Background {
                id,
                result: Ok(Done::Killed(ProcessKillOutcome {
                    status: "killed".into(),
                    exit_code: None,
                    error: None,
                })),
            })
        };
        // For another chat, for a chat no longer open: dropped.
        view.update(cx, |d, cx| {
            d.receive(Update::For(s2.clone(), answer()), None, cx);
            d.receive(
                Update::For(("gw".into(), "gone".into()), answer()),
                None,
                cx,
            );
            d.receive(
                Update::For(("other-gw".into(), "s1".into()), answer()),
                None,
                cx,
            );
        });
        assert_eq!(said(&view, &s1, cx), None);
        assert_eq!(said(&view, &s2, cx), None);
        // For the chat that asked: it lands, once.
        view.update(cx, |d, cx| {
            d.receive(Update::For(s1.clone(), answer()), None, cx)
        });
        assert_eq!(
            said(&view, &s1, cx),
            Some(Said::Notice("Process killed.".into()))
        );
        assert_eq!(said(&view, &s2, cx), None);
    }

    #[gpui::test]
    fn a_terminal_tool_in_a_set_aside_chat_reads_both_lists_once_the_burst_settles(
        cx: &mut TestAppContext,
    ) {
        let (view, mut rx, _dir) = desktop(true, cx);
        // The shown chat reads once as it first shows (its answers never come here); this test
        // is about the other one.
        let shown = Seen {
            on_screen: true,
            panel: false,
            ready: true,
        };
        view.update(cx, |d, _| {
            assert_eq!(d.chat.background.take_reads(Instant::now(), shown).len(), 2)
        });
        let s2: Key = ("gw".into(), "s2".into());
        view.update(cx, |d, cx| {
            d.with_chat(&s2, cx, |this, cx| {
                this.apply_event(
                    SessionEvent::ToolComplete {
                        tool_id: "t1".into(),
                        name: "terminal".into(),
                        output: String::new(),
                        summary: None,
                        inline_diff: None,
                        duration_s: None,
                        todos: None,
                    },
                    cx,
                )
            });
            d.settle_background(false, cx);
        });
        cx.run_until_parked();
        assert!(sent(&mut rx).is_empty());
        // The reads keep real time (`Instant`), the timer the test clock: both move on.
        std::thread::sleep(SETTLE);
        cx.executor().advance_clock(SETTLE);
        cx.run_until_parked();
        let reads: Vec<(String, Work)> = sent(&mut rx)
            .into_iter()
            .map(|(session, _, work)| (session, work))
            .collect();
        assert_eq!(
            reads,
            vec![
                ("s2".to_owned(), Work::Subagents),
                ("s2".to_owned(), Work::Processes)
            ]
        );
    }
}
