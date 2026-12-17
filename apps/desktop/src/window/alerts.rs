//! What tells the owner a chat waits for them, as the Swift app does: a notification when the app
//! is behind or the chat is not on screen, the top prompt notice for a chat not on screen
//! (`toast.rs`), and the Dock badge. All of it is taken back once the request is answered or its chat is looked at.

use gpui::Context;
use hermes_core::{
    models::SessionEvent,
    notifications::{
        PromptNotificationText, kanban_notification_identifier, kanban_notification_text,
        prompt_notification_identifier, prompt_notification_text,
    },
};

use super::{Desktop, Key};
use crate::{alert_counts::NotificationTarget, notifications};

impl Desktop {
    /// The words for a request that has just arrived; `None` for anything else, and for one
    /// replayed on reconnect. (Paused gateways are gated at event ingestion.)
    pub(super) fn alert_text(&self, event: &SessionEvent) -> Option<PromptNotificationText> {
        if !matches!(
            event,
            SessionEvent::ApprovalRequested { .. }
                | SessionEvent::ClarifyRequested { .. }
                | SessionEvent::SudoRequested { .. }
                | SessionEvent::SecretRequested { .. }
        ) {
            return None;
        }
        let gateway = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == self.chat.gateway)
            .map(|gateway| gateway.name.clone());
        let title = Some(self.chat.title.clone()).filter(|title| title != "Chat");
        prompt_notification_text(event.clone(), title, gateway)
    }

    fn on_screen(&self, key: &Key) -> bool {
        let shown = self.session.is_some() && self.chat.key() == *key && !self.background;
        let beside = self.split.as_ref().is_some_and(|split| &split.key == key);
        (shown || beside) && !self.settings_open && self.groups.open.is_none() && !self.kanban.open
    }

    /// Tells the owner about a request of the chat now taking events.
    pub(super) fn alert(&mut self, text: PromptNotificationText) {
        let key = self.chat.key();
        let id =
            prompt_notification_identifier(key.0.clone(), key.1.clone(), text.request_id.clone());
        let on_screen = self.on_screen(&key);
        let active = notifications::app_active();
        if !active || !on_screen {
            // Settings ▸ Notifications: a notice only while they are on, with sound while that
            // is on; without one the Dock still bounces for a badge that changes (iOS).
            let prefs = self.notification_prefs;
            if prefs.enabled {
                notifications::show(&id, &key.0, &key.1, &text, prefs.sound);
                self.alerted.insert(id.clone(), key.clone());
            } else if prefs.bounces_without_notice(active) {
                notifications::request_attention();
            }
        }
    }

    pub(super) fn alert_settled(&mut self, request: &str) {
        let (gateway, session) = self.chat.key();
        let id = prompt_notification_identifier(gateway, session, request.to_owned());
        notifications::remove(&id);
        self.alerted.remove(&id);
    }

    /// Withdraws all pending OS notifications and Dock badge counts for a paused gateway (D2).
    pub(super) fn withdraw_gateway_alerts(&mut self, gateway: &str) {
        self.alerted.retain(|id, key| {
            if key.0 == gateway {
                notifications::remove(id);
                false
            } else {
                true
            }
        });
        if let Some(waiting) = self.badge.withdraw_matching(|key| key.0 == gateway) {
            notifications::badge(self.notification_prefs.badge_count(waiting));
        }
    }

    /// Applies the pending Kanban needs-you diff: withdraws first, then posts new alerts (D6, D8).
    pub(super) fn apply_kanban_needs_diff(&mut self) {
        let diff = self.kanban.take_needs_diff();
        for id in diff.withdraw { notifications::remove(&id); }
        if diff.notify.is_empty() || !self.notification_prefs.enabled { return; }
        let sound = self.notification_prefs.sound;
        for need in diff.notify {
            let gw = need.gateway.as_deref().unwrap_or_default().to_owned();
            if self.is_gateway_paused(&gw) || !self.is_gateway_connected(&gw)
                || (self.window_active && !self.settings_open && self.kanban.is_viewing_task(&gw, &need.board, &need.task_id))
            {
                continue;
            }
            let gw_name = self.gateways.iter().find(|g| g.id == gw).map(|g| g.name.clone());
            let id = kanban_notification_identifier(gw.clone(), need.board.clone(), need.task_id.clone());
            let text = kanban_notification_text(need.clone(), gw_name);
            notifications::show_kanban(&id, &gw, &need.board, &text, sound);
        }
    }

    pub(super) fn withdraw_open_kanban_task_notification(&mut self) {
        if self.kanban.open && let Some(d) = &self.kanban.task && let Some(board) = &d.board {
            notifications::remove(&kanban_notification_identifier(d.gateway_id.clone(), board.clone(), d.current_id().to_owned()));
        }
    }

    /// Settings ▸ Notifications changed: notices turned off are taken back, and the Dock badge
    /// shows the count or nothing at once.
    pub(super) fn apply_notification_prefs(&mut self, prefs: crate::settings_device::NotificationPrefs) {
        self.notification_prefs = prefs;
        if !prefs.enabled {
            for id in self.alerted.drain().map(|(id, _)| id).chain(self.kanban.needs.all_notification_ids()) {
                notifications::remove(&id);
            }
        }
        notifications::badge(prefs.badge_count(self.badge.total_waiting()));
    }

    /// Updates the incremental per-session waiting counter for the chat currently in `self.chat`.
    pub(super) fn sync_chat_waiting(&mut self) {
        if self.session.is_some() {
            let key = self.chat.key();
            let waiting = if self.is_gateway_paused(&key.0) {
                0
            } else {
                self.chat.transcript.waiting()
            };
            self.badge.sync_session(key, waiting);
        }
    }

    /// Run after anything changes: what has been looked at is taken back, and the badge kept.
    /// Reads the incremental `AlertBadge` total in O(1) without scanning retained transcripts.
    pub(super) fn refresh_alerts(&mut self) {
        if !self.alerted.is_empty() && notifications::app_active() {
            let seen: Vec<String> = self
                .alerted
                .iter()
                .filter(|(_, key)| self.on_screen(key))
                .map(|(id, _)| id.clone())
                .collect();
            for id in seen {
                notifications::remove(&id);
                self.alerted.remove(&id);
            }
        }
        if let Some(waiting) = self.badge.take_badge_update() {
            notifications::badge(self.notification_prefs.badge_count(waiting));
        }
    }

    pub(super) fn open_notification_target(&mut self, target: NotificationTarget, cx: &mut Context<Self>) {
        match target {
            NotificationTarget::Chat { gateway, session } => self.open_alerted((gateway, session), cx),
            NotificationTarget::Kanban(target) => self.request_open_kanban_task(target, None, cx),
        }
    }

    /// A pressed notification or banner: its chat, in front.
    pub(super) fn open_alerted(&mut self, key: Key, cx: &mut Context<Self>) {
        let profile = self
            .chat_for(&key)
            .map(|chat| chat.profile.clone())
            .or_else(|| {
                let lists = if self.gateway.as_ref() == Some(&key.0) {
                    Some(&self.profiles)
                } else {
                    self.sidebars.get(&key.0)
                };
                lists?
                    .iter()
                    .flat_map(|group| group.sessions.iter().chain(&group.messaging))
                    .find(|row| row.session_id == key.1)
                    .map(|row| row.profile.clone())
            })
            .unwrap_or_else(|| "default".into());
        self.pending_kanban_tap = None;
        self.hide_settings(cx);
        self.focus_chat(key, profile, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use hermes_core::models::{ApprovalPrompt, SudoPrompt};
    use tokio::sync::mpsc;

    use crate::window::chats::Chat;

    fn make_chat(gateway: &str, id: &str, title: &str) -> Chat {
        Chat {
            gateway: gateway.into(),
            id: id.into(),
            profile: "default".into(),
            title: title.into(),
            ..Chat::default()
        }
    }

    #[gpui::test]
    fn parked_and_active_prompts_update_real_window_badge_incrementally(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = mpsc::unbounded_channel();
        let active_key: Key = ("gw-1".into(), "s-active".into());
        let parked_key: Key = ("gw-1".into(), "s-parked".into());
        let other_gw_key: Key = ("gw-2".into(), "s-other".into());

        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.connected = true;
            desktop.gateway = Some("gw-1".into());
            desktop.session = Some(("s-active".into(), "default".into()));
            desktop.chat = make_chat("gw-1", "s-active", "Active chat");
            desktop.tabs = vec![
                ("gw-1".into(), "s-active".into()),
                ("gw-1".into(), "s-parked".into()),
                ("gw-2".into(), "s-other".into()),
            ];
            desktop.live.insert(
                ("gw-1".into(), "s-parked".into()),
                make_chat("gw-1", "s-parked", "Parked chat"),
            );
            desktop.live.insert(
                ("gw-2".into(), "s-other".into()),
                make_chat("gw-2", "s-other", "Other gateway chat"),
            );
            desktop
        });

        window_cx.update(|_window, cx| {
            view.update(cx, |desktop, cx| {
                assert_eq!(desktop.badge.total_waiting(), 0);
                assert_eq!(desktop.badge.active_sessions(), 0);

                // Open an approval prompt in a PARKED chat through the real `with_chat` ->
                // `apply_event` path: increments the window badge and sets an off-screen banner
                // without disturbing the active chat.
                desktop.with_chat(&parked_key, cx, |this, cx| {
                    this.apply_event(
                        SessionEvent::ApprovalRequested {
                            prompt: ApprovalPrompt {
                                prompt_id: "apr-1".into(),
                                execution_generation: Some(1),
                                command: "rm -rf /tmp/demo".into(),
                                description: "Delete demo folder".into(),
                                choices: vec!["once".into(), "deny".into()],
                                replayed: false,
                            },
                        },
                        cx,
                    );
                });
                assert!(desktop.shows(&active_key));
                assert_eq!(desktop.badge.total_waiting(), 1);
                assert_eq!(desktop.badge.active_sessions(), 1);
                desktop.refresh_alerts();
                assert_eq!(desktop.badge.total_waiting(), 1);

                // Open a sudo prompt in the ACTIVE chat: total becomes 2 across 2 sessions.
                desktop.with_chat(&active_key, cx, |this, cx| {
                    this.apply_event(
                        SessionEvent::SudoRequested {
                            prompt: SudoPrompt {
                                request_id: "sudo-1".into(),
                                command: "apt update".into(),
                                replayed: false,
                            },
                        },
                        cx,
                    );
                });
                assert_eq!(desktop.badge.total_waiting(), 2);
                assert_eq!(desktop.badge.active_sessions(), 2);

                // Open a prompt in the parked chat on gw-2: total becomes 3.
                desktop.with_chat(&other_gw_key, cx, |this, cx| {
                    this.apply_event(
                        SessionEvent::ApprovalRequested {
                            prompt: ApprovalPrompt {
                                prompt_id: "apr-2".into(),
                                execution_generation: Some(1),
                                command: "echo hi".into(),
                                description: "Run command".into(),
                                choices: vec!["once".into(), "deny".into()],
                                replayed: false,
                            },
                        },
                        cx,
                    );
                });
                assert_eq!(desktop.badge.total_waiting(), 3);
                assert_eq!(desktop.badge.active_sessions(), 3);

                // Settling apr-1 decrements the badge.
                desktop.with_chat(&parked_key, cx, |this, cx| {
                    this.apply_event(
                        SessionEvent::PromptSettled {
                            prompt_id: "apr-1".into(),
                        },
                        cx,
                    );
                });
                assert_eq!(desktop.badge.total_waiting(), 2);
                assert_eq!(desktop.badge.active_sessions(), 2);

                // Settling apr-2 leaves only the active chat's prompt.
                desktop.with_chat(&other_gw_key, cx, |this, cx| {
                    this.apply_event(
                        SessionEvent::PromptSettled {
                            prompt_id: "apr-2".into(),
                        },
                        cx,
                    );
                });
                assert_eq!(desktop.badge.total_waiting(), 1);
                assert_eq!(desktop.badge.active_sessions(), 1);

                // Open another prompt on gw-2, then drop gw-2 to verify its parked chat's waiting
                // count is removed without touching gw-1.
                desktop.with_chat(&other_gw_key, cx, |this, cx| {
                    this.apply_event(
                        SessionEvent::ApprovalRequested {
                            prompt: ApprovalPrompt {
                                prompt_id: "apr-3".into(),
                                execution_generation: Some(1),
                                command: "echo again".into(),
                                description: "Run command".into(),
                                choices: vec!["once".into(), "deny".into()],
                                replayed: false,
                            },
                        },
                        cx,
                    );
                });
                assert_eq!(desktop.badge.total_waiting(), 2);
                assert_eq!(desktop.badge.active_sessions(), 2);
                desktop.drop_chats("gw-2", cx);
                assert_eq!(desktop.badge.total_waiting(), 1);
                assert_eq!(desktop.badge.active_sessions(), 1);

                // Closing the active tab removes its remaining prompt from the badge total.
                desktop.close_tab(&active_key, cx);
                assert_eq!(desktop.badge.total_waiting(), 0);
                assert_eq!(desktop.badge.active_sessions(), 0);
            });
        });
    }

    #[gpui::test]
    fn opened_update_for_paused_gateway_does_not_hijack_chat(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateways = vec![serde_json::from_value(serde_json::json!({
                "id": "gw-paused", "name": "Paused", "endpoint": "wss://paused.example/api/ws",
                "auth_token": null, "operator_name": "Ana", "is_active": false,
                "mode": "remote", "credential_kind": "session_token", "paused": true
            })).unwrap()];
            desktop.gateway = Some("gw-live".into());
            desktop.session = Some(("s-live".into(), "default".into()));
            desktop.chat = make_chat("gw-live", "s-live", "Live chat");
            desktop.busy = true;
            desktop.opening = Some(crate::window::tabs::Opening {
                started: std::time::Instant::now(),
                revealed: false,
                key: ("gw-paused".into(), "s-paused".into()),
                title: "Paused".into(),
                preview: None,
                reopen: None,
                failed: None,
                in_place: false,
                lent: false,
                held: Default::default(),
                models: None,
            });
            desktop.opening_events = Some(vec![
                (("gw-paused".into(), "s-paused".into()), SessionEvent::Title { title: "Paused title".into() }),
                (("gw-live".into(), "s-live".into()), SessionEvent::Title { title: "Updated live".into() }),
            ]);
            desktop
        });
        let snap = hermes_core::models::SessionSnapshot {
            session_id: "s-paused".into(), stored_session_id: None, profile: "default".into(),
            running: false, revision: None, execution_generation: None, message_count: Some(0),
            messages: Vec::new(), pending: Vec::new(), info: Default::default(), open_prompts: Vec::new(),
        };
        window_cx.update(|window, cx| view.update(cx, |desktop, cx| {
            desktop.receive(crate::gateway::Update::Opened("gw-paused".into(), Box::new(snap)), Some(window), cx);
            assert_eq!((desktop.chat.gateway.as_str(), desktop.chat.id.as_str()), ("gw-live", "s-live"));
            assert_eq!(desktop.chat.title, "Updated live");
            assert!(desktop.opening.is_none() && desktop.opening_events.is_none() && !desktop.busy);
        }));
    }

    #[gpui::test]
    fn kanban_needs_lights_gateway_mark_keeps_dock_badge_and_routes_taps_safely(cx: &mut TestAppContext) {
        use hermes_core::kanban::{KanbanBoardInfo, KanbanNeed, KanbanNeedKind, KanbanNeedsScan};
        use hermes_core::models::ConnectionStatus;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let gw = |id: &str, name: &str, paused: bool| -> hermes_core::GatewayConfig {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": name, "endpoint": format!("wss://{id}.example/api/ws"),
                "auth_token": null, "operator_name": "Ana", "is_active": id == "gw-1",
                "mode": "remote", "credential_kind": "session_token", "paused": paused
            })).unwrap()
        };
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateways = vec![gw("gw-1", "One", false), gw("gw-2", "Two", false), gw("gw-p", "Paused", true)];
            desktop.gateways_loaded = true;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.statuses.insert("gw-1".into(), ConnectionStatus::Connected);
            desktop.statuses.insert("gw-2".into(), ConnectionStatus::Connected);
            desktop
        });

        window_cx.update(|window, cx| view.update(cx, |desktop, cx| {
            // Background scan on gw-2 lights gateway_mark without touching Dock badge.
            desktop.scan_kanban_needs_for("gw-2", cx);
            let scan_gen = match rx.try_recv().unwrap() {
                crate::gateway::Request::KanbanNeedsYou { gateway, generation, .. } => {
                    assert_eq!(gateway, "gw-2");
                    generation
                }
                _ => panic!("expected KanbanNeedsYou"),
            };
            desktop.receive(
                crate::gateway::Update::KanbanNeedsYou {
                    gateway: "gw-2".into(),
                    generation: scan_gen,
                    result: Ok(Some(KanbanNeedsScan {
                        items: vec![KanbanNeed {
                            gateway: Some("gw-2".into()), board: "ops".into(), board_name: "Ops".into(),
                            task_id: "t_9".into(), title: "Approve deploy".into(),
                            kind: KanbanNeedKind::Review, reason: Some("Ready to ship".into()),
                        }],
                        failed_boards: vec![],
                    })),
                },
                Some(window),
                cx,
            );
            assert_eq!(desktop.kanban.needs.total_count(), 1);
            assert_eq!(desktop.badge.total_waiting(), 0, "Kanban needs must never alter the Dock badge");
            assert!(desktop.gateway_mark("gw-2") == Some(crate::window::chats::Mark::Waiting));
            assert!(desktop.gateway_mark("gw-1").is_none());

            // Tapping a paused gateway rejects immediately without sending Request::Connect.
            desktop.open_notification_target(
                NotificationTarget::Kanban(crate::kanban_model::KanbanTaskTarget { gateway: "gw-p".into(), board: "ops".into(), task_id: "t_1".into() }),
                cx,
            );
            assert_eq!(desktop.notice, crate::kanban_model::KANBAN_TASK_UNAVAILABLE);
            assert!(desktop.pending_kanban_tap.is_none());

            // Tapping gw-2 switches gateway, survives swap_gateway_context's close_kanban, waits for probe, then opens pinned task.
            while rx.try_recv().is_ok() {}
            desktop.open_notification_target(
                NotificationTarget::Kanban(crate::kanban_model::KanbanTaskTarget { gateway: "gw-2".into(), board: "ops".into(), task_id: "t_9".into() }),
                cx,
            );
            assert_eq!(desktop.gateway.as_deref(), Some("gw-2"));
            assert!(desktop.pending_kanban_tap.is_some());
            let mut probe_gen = None;
            while let Ok(req) = rx.try_recv() {
                if let crate::gateway::Request::KanbanProbe { gateway, generation } = req {
                    assert_eq!(gateway, "gw-2");
                    probe_gen = Some(generation);
                }
            }
            desktop.receive(
                crate::gateway::Update::KanbanProbed {
                    gateway: "gw-2".into(),
                    generation: probe_gen.expect("probe dispatched after switch"),
                    result: Ok(Some(vec![KanbanBoardInfo {
                        slug: "ops".into(), name: "Ops".into(), description: None,
                        current: false, archived: false, total: 1, counts: None,
                    }])),
                },
                Some(window),
                cx,
            );
            assert!(desktop.pending_kanban_tap.is_none());
            assert!(desktop.kanban.open);
            let drawer = desktop.kanban.task.as_ref().expect("pinned task opened after probe");
            assert_eq!((drawer.gateway_id.as_str(), drawer.board.as_deref(), drawer.current_id()), ("gw-2", Some("ops"), "t_9"));

            // Cold-start/connect sequence: tap during gw-1 Sidebar waits until gw-1's sidebar finishes,
            // survives Update::Failed("") while reconnecting, ignores premature Connection(Connected),
            // and advances on Update::Connected -> KanbanProbed.
            desktop.close_kanban(cx);
            desktop.statuses.clear();
            desktop.gateway = Some("gw-1".into());
            desktop.connected = false;
            desktop.busy = true;
            while rx.try_recv().is_ok() {}
            desktop.open_notification_target(
                NotificationTarget::Kanban(crate::kanban_model::KanbanTaskTarget { gateway: "gw-2".into(), board: "ops".into(), task_id: "t_9".into() }),
                cx,
            );
            assert_eq!(desktop.gateway.as_deref(), Some("gw-1"));
            let gw1_profiles = vec![hermes_core::models::ProfileSessions {
                profile: hermes_core::models::ProfileSummary::named("p1", true),
                sessions: vec![], error: None, messaging: vec![], messaging_error: None,
            }];
            desktop.receive(crate::gateway::Update::Sidebar { gateway: "gw-1".into(), manual: false, result: Ok(gw1_profiles) }, Some(window), cx);
            assert_eq!(desktop.gateway.as_deref(), Some("gw-2"));
            assert_eq!(desktop.sidebars.get("gw-1").map(Vec::len), Some(1), "gw-1 sidebar must settle before switching to gw-2");
            assert!(desktop.profiles.is_empty(), "gw-1 profiles must not leak into gw-2");
            desktop.receive(crate::gateway::Update::Connection("gw-2".into(), ConnectionStatus::Reconnecting { attempt: 1, delay_ms: 500, message: "retry".into() }), Some(window), cx);
            desktop.receive(crate::gateway::Update::Failed(String::new()), Some(window), cx);
            assert!(desktop.pending_kanban_tap.is_some(), "non-terminal Update::Failed(\"\") must not cancel pending tap");
            desktop.receive(crate::gateway::Update::Connection("gw-2".into(), ConnectionStatus::Connected), Some(window), cx);
            assert!(desktop.pending_kanban_tap.is_some(), "premature Connection(Connected) must wait for Update::Connected");
            desktop.receive(crate::gateway::Update::Connected { gateway: "gw-2".into(), fresh: true }, Some(window), cx);
            assert!(desktop.pending_kanban_tap.is_none() && desktop.kanban.open);
        }));
    }
}
