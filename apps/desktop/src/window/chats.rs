//! The chats this window keeps live. One is shown (`Desktop::chat`); the rest are set aside with
//! their transcript, send in flight and pending prompts, and keep receiving events, so a reply
//! or a request for approval is not lost when the owner looks elsewhere.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::Context;
use hermes_core::models::{ModelOptions, PendingSubmission, TodoItem};

use super::Desktop;
use crate::{gateway::Request, transcript::Transcript};

/// A chat on one gateway.
pub type Key = (String, String);

pub struct Chat {
    pub gateway: String,
    pub id: String,
    pub profile: String,
    pub title: String,
    /// The gateway's stored id when it reported one; project trees may list either id.
    pub stored_id: Option<String>,
    pub cwd: Option<String>,
    pub transcript: Transcript,
    pub(super) scroll_button: super::scroll_button::ScrollButton,
    pub streaming: bool,
    pub turn_started: Option<Instant>,
    /// When the header's busy ring began to come or go (a turn started or ended while the chat
    /// was live); `None` for a chat opened as it was.
    pub ring_flip: Option<Instant>,
    pub attachments: Vec<PathBuf>,
    pub submit: crate::chat_submit::ChatSubmitState,
    pub prompt_in_flight: Option<usize>,
    pub stop_in_flight: Option<u64>,
    pub turn: u64,
    pub model_confirmation: Option<(String, Option<String>, String)>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub effort: Option<String>,
    pub fast: bool,
    pub models: Option<Result<ModelOptions, String>>,
    /// The gateway's admissions: the running turn and what is queued behind it.
    pub pending: Vec<PendingSubmission>,
    pub todos: Vec<TodoItem>,
    /// The running turn's latest status line.
    pub status: Option<String>,
    /// The composer's text while the chat is set aside.
    pub draft: String,
    /// A reply finished while the owner was elsewhere.
    pub unread: bool,
    /// The last problem reported while set aside, shown on return.
    pub notice: String,
    /// Its events can no longer be trusted: reload it from the gateway when next opened.
    pub stale: bool,
    /// Generated previewable artifacts (`.html`/`.htm`/`.svg`/`.pdf` and loopback URLs) shown
    /// in the quiet preview strip above the composer; never auto-opened, never local attachments.
    pub preview_artifacts: Vec<crate::preview_model::PreviewArtifactChip>,
    /// Chip ids that arrived live in this session (eligible for the 1.2 s arrival glow).
    pub fresh_preview_chips: HashSet<String>,
    /// Compact path/URL fields extracted from in-flight `ToolStart` events keyed by `tool_id`.
    pub active_tool_args: HashMap<String, String>,
    /// What it left running: the bar over its composer, the Workspace's Processes tab.
    pub background: crate::background_work::BackgroundWork,
    /// Its own "Show reasoning" (the session's `show_reasoning`, rule R14): unknown until read
    /// when its menu opens.
    pub show_reasoning: Option<bool>,
    /// True after a share lands in this chat's composer until sent or cleared.
    pub share_landed_notice: bool,
    /// What was picked while its history was on its way (§3o.C, core `held_picks`), applied one
    /// at a time once it is in; Send waits until nothing is held.
    pub held: hermes_core::design::HeldPicks,
    /// The held pick asked of the gateway, until it answers.
    pub applying: Option<hermes_core::design::HeldPick>,
}

impl Default for Chat {
    fn default() -> Self {
        Self {
            gateway: String::new(),
            id: String::new(),
            profile: String::new(),
            title: "Hermes".into(),
            stored_id: None,
            cwd: None,
            transcript: Transcript::new(),
            scroll_button: Default::default(),
            streaming: false,
            turn_started: None,
            ring_flip: None,
            attachments: Vec::new(),
            submit: crate::chat_submit::ChatSubmitState::default(),
            prompt_in_flight: None,
            stop_in_flight: None,
            turn: 0,
            model_confirmation: None,
            model: None,
            provider: None,
            effort: None,
            fast: false,
            models: None,
            pending: Vec::new(),
            todos: Vec::new(),
            status: None,
            draft: String::new(),
            unread: false,
            notice: String::new(),
            stale: false,
            preview_artifacts: Vec::new(),
            fresh_preview_chips: HashSet::new(),
            active_tool_args: HashMap::new(),
            background: Default::default(),
            show_reasoning: None,
            share_landed_notice: false,
            held: Default::default(),
            applying: None,
        }
    }
}

impl Chat {
    pub fn key(&self) -> Key {
        (self.gateway.clone(), self.id.clone())
    }

    /// Updates `streaming` and keeps `turn_started` aligned with the active turn. A start or an
    /// end sets the header's ring coming or going, from where it is.
    pub fn set_streaming(&mut self, streaming: bool) {
        if streaming != self.streaming {
            let now = Instant::now();
            let previous = self.ring_flip.map(|at| now.saturating_duration_since(at));
            let head_start =
                crate::motion::header_ring_head_start(previous, crate::theme::reduce_motion());
            self.ring_flip = Some(now.checked_sub(head_start).unwrap_or(now));
        }
        self.streaming = streaming;
        if streaming {
            self.turn_started.get_or_insert_with(Instant::now);
        } else {
            self.turn_started = None;
        }
    }

    pub fn turn_elapsed(&self) -> Duration {
        self.turn_started
            .map_or(Duration::ZERO, |started| started.elapsed())
    }

    /// The header's busy ring as it is drawn now (design spec §8): only while a turn runs.
    pub fn header_ring(&self) -> Option<crate::motion::HeaderRing> {
        crate::motion::header_ring(
            self.streaming,
            self.ring_flip.map(|at| at.elapsed()),
            crate::theme::reduce_motion(),
        )
    }

    pub fn header_status_text(&self) -> Option<String> {
        if self.transcript.waiting() > 0 {
            return Some("Needs you".into());
        }
        crate::motion::header_status(
            self.streaming,
            self.transcript.running_tools(),
            self.turn_elapsed(),
        )
    }
}

/// How a sidebar row marks a live chat.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    Unread,
    Running,
    Waiting,
}

impl Desktop {
    pub(super) fn composer_focus(&self, cx: &Context<Self>) -> gpui::FocusHandle {
        gpui::Focusable::focus_handle(self.composer.read(cx), cx)
    }

    pub(super) fn chat_for(&self, key: &Key) -> Option<&Chat> {
        if self.session.is_some() && self.chat.key() == *key {
            Some(&self.chat)
        } else {
            self.live.get(key)
        }
    }

    /// Whether the shown chat is this one.
    pub(super) fn shows(&self, key: &Key) -> bool {
        self.session.is_some() && self.chat.key() == *key
    }

    /// Runs `work` against a chat, shown or set aside. For a set-aside one the window's
    /// handlers see it as the current chat, with `background` set so they leave the composer,
    /// notice and side panels alone.
    pub(super) fn with_chat(
        &mut self,
        key: &Key,
        cx: &mut Context<Self>,
        work: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        if self.shows(key) {
            work(self, cx);
            return;
        }
        let Some(chat) = self.live.remove(key) else {
            return;
        };
        let shown_chat = std::mem::replace(&mut self.chat, chat);
        let shown_session = self
            .session
            .replace((self.chat.id.clone(), self.chat.profile.clone()));
        let notice = std::mem::take(&mut self.notice);
        let was_streaming = self.chat.streaming;
        self.background = true;
        work(self, cx);
        self.background = false;
        let said = std::mem::replace(&mut self.notice, notice);
        if !said.is_empty() {
            self.chat.notice = said;
        }
        let beside = self.split.as_ref().is_some_and(|split| &split.key == key);
        if was_streaming && !self.chat.streaming && !beside {
            self.chat.unread = true;
        }
        let chat = std::mem::replace(&mut self.chat, shown_chat);
        self.session = shown_session;
        // A chat that lost events is kept, with its words: opening it reads it afresh.
        self.live.insert(chat.key(), chat);
    }

    /// Sets the shown chat aside, leaving the chat area empty.
    pub(super) fn park(&mut self, cx: &mut Context<Self>) {
        if self.session.take().is_none() {
            return;
        }
        let mut chat = std::mem::take(&mut self.chat);
        // While the composer is lent to a chat on its way, the shown chat's words wait in its
        // draft already and the composer stays with the other (§3o.C).
        if !self.composer_lent() {
            chat.draft = self.composer.read(cx).content.clone();
            self.composer
                .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        }
        self.live.insert(chat.key(), chat);
    }

    /// Shows a set-aside chat at once; its events have kept it current.
    pub(super) fn unpark(&mut self, key: &Key, cx: &mut Context<Self>) -> bool {
        let Some(mut chat) = self.live.remove(key) else {
            return false;
        };
        self.park(cx);
        self.add_tab(key.clone());
        let draft = std::mem::take(&mut chat.draft);
        chat.unread = false;
        self.notice = std::mem::take(&mut chat.notice);
        self.session = Some((chat.id.clone(), chat.profile.clone()));
        self.chat = chat;
        self.composer
            .update(cx, |input, cx| input.restore_draft(draft, cx));
        self.send(
            Request::Focus {
                gateway: key.0.clone(),
                id: key.1.clone(),
                profile: self.chat.profile.clone(),
            },
            cx,
        );
        self.after_switch(cx);
        // Picks a failed read left (§3o.C) go once it is shown with its history.
        self.apply_held(cx);
        true
    }

    /// The panels that follow the shown chat.
    pub(super) fn after_switch(&mut self, cx: &mut Context<Self>) {
        self.close_group(cx);
        self.close_kanban(cx);
        self.inspector = Default::default();
        self.model_open = false;
        self.effort_open = false;
        crate::select::clear(cx);
        self.renaming = false;
        self.moving = None;
        self.more_open = false;
        self.preview_overflow_open = false;
        self.preview_chip_hovered = None;
        self.preview_pop_hovered = None;
        self.confirm_delete = None;
        self.sync_workspace(cx);
        self.sync_settings(cx);
        self.update_composer(cx);
        cx.notify();
    }

    /// Drops every chat of a gateway whose connection or registry entry is gone.
    pub(super) fn drop_chats(&mut self, gateway: &str, cx: &mut Context<Self>) {
        let mut cancels = Vec::new();
        for (key, chat) in &mut self.live {
            if key.0 == gateway
                && let Some(attempt) = chat.submit.take_cancel_attempt()
            {
                cancels.push((key.0.clone(), key.1.clone(), attempt));
            }
        }
        self.live.retain(|key, _| key.0 != gateway);
        for (id, attempt) in self.detached_submits.remove_gateway(gateway) {
            cancels.push((gateway.to_owned(), id, attempt));
        }
        self.badge.retain_sessions(|key| key.0 != gateway);
        self.workspace
            .update(cx, |panel, cx| panel.drop_gateway_previews(gateway, cx));
        self.tabs.retain(|key| key.0 != gateway);
        if self
            .split
            .as_ref()
            .is_some_and(|split| split.key.0 == gateway)
        {
            self.split = None;
        }
        if self.session.is_some() && self.chat.gateway == gateway {
            if let Some(attempt) = self.chat.submit.take_cancel_attempt() {
                cancels.push((self.chat.gateway.clone(), self.chat.id.clone(), attempt));
            }
            self.session = None;
            self.chat = Chat::default();
            self.composer
                .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        }
        for (gw, id, attempt) in cancels {
            self.send(
                Request::CancelSend {
                    gateway: gw,
                    id,
                    attempt,
                },
                cx,
            );
        }
    }

    /// The connection to a gateway ended: nothing on it is still running.
    pub(super) fn gateway_lost(&mut self, gateway: &str, message: &str, cx: &mut Context<Self>) {
        self.resolve_parked_gateway_disconnect(gateway, message, false, cx);
    }

    /// Resolves in-flight submissions on parked chats of `gateway` after a connection drop or
    /// fresh reconnect without clearing their retained draft queues.
    pub(super) fn resolve_parked_gateway_disconnect(
        &mut self,
        gateway: &str,
        message: &str,
        mark_stale: bool,
        cx: &mut Context<Self>,
    ) {
        let keys: Vec<Key> = self
            .live
            .keys()
            .filter(|key| key.0 == gateway)
            .cloned()
            .collect();
        let mut cancels = Vec::new();
        for key in keys {
            if let Some(chat) = self.live.get_mut(&key) {
                let was_active = chat.streaming || chat.submit.sending || chat.submit.pending.is_some();
                if mark_stale {
                    chat.stale = true;
                }
                if was_active {
                    let mut notice = message.to_owned();
                    if let Some(outcome) = chat.submit.on_connection_loss(message) {
                        cancels.push((key.0.clone(), key.1.clone(), outcome.cancel_attempt));
                        chat.transcript
                            .push_notice(outcome.warning.clone(), hermes_core::design::NoticeLevel::Warning);
                        notice = outcome.warning;
                    }
                    chat.set_streaming(false);
                    chat.submit.sending = false;
                    chat.transcript.finish_turn(None);
                    if !mark_stale || !notice.is_empty() {
                        chat.notice = notice;
                    }
                }
            }
        }
        for (id, attempt) in self
            .detached_submits
            .on_gateway_disconnect(gateway, message)
        {
            cancels.push((gateway.to_owned(), id, attempt));
        }
        for (gw, id, attempt) in cancels {
            self.send(
                Request::CancelSend {
                    gateway: gw,
                    id,
                    attempt,
                },
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn mark(&self, key: &Key) -> Option<Mark> {
        let chat = self.chat_for(key)?;
        if chat.transcript.waiting() > 0 {
            Some(Mark::Waiting)
        } else if chat.streaming {
            Some(Mark::Running)
        } else if chat.unread {
            Some(Mark::Unread)
        } else {
            None
        }
    }

    /// The most pressing mark among a gateway's chats and Kanban needs-you items (D7).
    pub(super) fn gateway_mark(&self, gateway: &str) -> Option<Mark> {
        if self.is_gateway_paused(gateway) {
            return None;
        }
        let chat_mark = self
            .live
            .keys()
            .filter(|key| key.0 == gateway)
            .filter_map(|key| self.mark(key))
            .max();
        chat_mark.max((self.kanban.needs.count_for_gateway(gateway) > 0).then_some(Mark::Waiting))
    }
}
