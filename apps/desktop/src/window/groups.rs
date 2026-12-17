//! Group chats: the list and the New group chat form (in the Bots tab), and an open room, which
//! takes the chat area's place: its log, what it waits on (approvals, Retry, Discard), the
//! composer with Retry and Stop, and the room's details (members, purpose, notes, who answers).
//! The rules (send once, Stop, pauses, default names) come from the core's `groups` module.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Context, Entity, Focusable, ListAlignment, ListState, PathPromptOptions,
    SharedString, Window, div, list, prelude::*, px,
};
use hermes_core::{
    GroupAttachment, GroupCapabilities, GroupDraft, GroupEvent, GroupEventRole, GroupMember,
    GroupMemberPick, GroupPause, GroupPendingAction, GroupPendingSend, GroupRoom, GroupRoomRead,
    GroupRoomState, RosterBot, bot_display_name, bot_handle_for_bot, group_default_name,
    group_pauses,
};

use super::{
    Desktop, item,
    sidebar::{heading, muted},
};
use crate::{
    composer::{Composer, ComposerEvent},
    gateway::Request,
    group_drafts::{
        CompleteGroupDraft, GroupReadDecision, GroupReplyContext, GroupRoomKey, GroupSendDelivery,
        OpenComposerSnapshot, RetainedDraftKind, RoomOpenedEffect, SendFinishUi,
    },
    groups::{GroupUpdate, GroupWork},
    markdown,
};

/// What the open room shows.
#[derive(Default)]
pub struct Screen {
    state: Option<GroupRoomState>,
    events: Vec<GroupEvent>,
    /// Indices into `events` of the rows the log shows.
    shown: Vec<usize>,
    /// Precomputed pause rows by event sequence number, refreshed only on `apply_read`.
    pauses: HashMap<i64, GroupPause>,
    read_error: Option<String>,
    error: Option<String>,
    reply: Option<GroupReplyContext>,
    attachments: Vec<GroupAttachment>,
    uploading: usize,
    /// The room's unconfirmed send: Send reads Retry and resends it exactly.
    pending: Option<GroupPendingSend>,
    send_hint: Option<String>,
    busy: bool,
    sending: bool,
    stopping: bool,
    /// Stop was pressed while a send was on its way: stop again once it lands.
    stop_cover: bool,
    stop_notice: bool,
    details_open: bool,
    renaming: bool,
    confirm_disband: bool,
    confirm_discard: Option<GroupPendingAction>,
    routing: Option<String>,
    saved_context: bool,
    unjoined: HashMap<String, String>,
    rejoining: HashSet<String>,
}

impl Screen {
    fn driver(&self) -> Option<&hermes_core::GroupDriverStatus> {
        self.state.as_ref()?.driver.as_ref()
    }

    fn members(&self) -> &[GroupMember] {
        self.state
            .as_ref()
            .map(|state| state.room.members.as_slice())
            .unwrap_or_default()
    }

    fn member(&self, id: Option<&str>) -> Option<&GroupMember> {
        let id = id?;
        self.members().iter().find(|member| member.member_id == id)
    }

    fn working(&self) -> bool {
        self.driver().is_some_and(|driver| driver.working)
    }
}

fn member_name(member: &GroupMember) -> String {
    member
        .display_name
        .clone()
        .unwrap_or_else(|| member.handle.clone())
}

/// The New group chat form.
#[derive(Default)]
pub struct CreateForm {
    picked: Vec<String>,
    busy: bool,
    error: Option<String>,
}

pub struct GroupsView {
    caps: Option<GroupCapabilities>,
    rooms: Option<Result<Vec<GroupRoom>, String>>,
    pub open: Option<String>,
    screen: Screen,
    log: ListState,
    composer: Entity<Composer>,
    rename: Entity<Composer>,
    purpose: Entity<Composer>,
    notes: Entity<Composer>,
    create_name: Entity<Composer>,
    create: Option<CreateForm>,
    reading: bool,
    last_read: Option<Instant>,
    last_list: Option<Instant>,
    /// Parsed Markdown of shown messages by event id (with the text it was parsed from), so a
    /// frame does not parse every visible message again.
    parsed: std::cell::RefCell<HashMap<String, (String, std::rc::Rc<Vec<markdown::Block>>)>>,
}

fn input(placeholder: &'static str, cx: &mut Context<Desktop>) -> Entity<Composer> {
    cx.new(|cx| {
        let mut input = Composer::new(cx);
        input.set_placeholder(placeholder);
        input
    })
}

fn small(id: impl Into<gpui::ElementId>, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    item(id, label.into(), false, enabled).text_xs()
}

fn field(input: Entity<Composer>) -> gpui::Div {
    div()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(crate::theme::border())
        .bg(crate::theme::surface())
        .child(input)
}

impl GroupsView {
    /// A message's Markdown, parsed once per event and text.
    fn parsed_markdown(&self, id: &str, text: &str) -> std::rc::Rc<Vec<markdown::Block>> {
        let mut cache = self.parsed.borrow_mut();
        if let Some((seen, blocks)) = cache.get(id)
            && seen == text
        {
            return blocks.clone();
        }
        if cache.len() >= 1024 {
            cache.clear();
        }
        let blocks = std::rc::Rc::new(markdown::parse(text));
        cache.insert(id.to_owned(), (text.to_owned(), blocks.clone()));
        blocks
    }

    pub fn new(cx: &mut Context<Desktop>) -> (Self, Vec<gpui::Subscription>) {
        let view = Self {
            caps: None,
            rooms: None,
            open: None,
            screen: Screen::default(),
            log: ListState::new(0, ListAlignment::Bottom, px(400.)),
            composer: input("Message the group — @mention a bot to give it the turn", cx),
            rename: input("Group name", cx),
            purpose: input("What this group is for", cx),
            notes: input(
                "Shared notes every bot reads (Shift-Return for a new line)",
                cx,
            ),
            create_name: input("Group name (optional)", cx),
            create: None,
            reading: false,
            last_read: None,
            last_list: None,
            parsed: Default::default(),
        };
        view.notes
            .update(cx, |input, _| input.submit_enabled = false);
        view.purpose
            .update(cx, |input, _| input.submit_enabled = false);
        let subscriptions = vec![
            cx.subscribe(
                &view.composer,
                |this, _, ComposerEvent::Submit(text), cx| this.send_to_group(text.clone(), cx),
            ),
            cx.subscribe(&view.rename, |this, _, ComposerEvent::Submit(text), cx| {
                this.rename_group(text.clone(), cx)
            }),
            cx.subscribe(
                &view.create_name,
                |this, input, ComposerEvent::Submit(text), cx| {
                    input.update(cx, |input, cx| input.restore_draft(text.clone(), cx));
                    this.create_group(cx)
                },
            ),
        ];
        (view, subscriptions)
    }

    /// Resets the sidebar/screen state when switching or reconnecting gateways.
    /// Per-room draft recovery lives on `Desktop::group_drafts` and intentionally survives this.
    pub fn clear(&mut self, cx: &mut Context<Desktop>) {
        self.caps = None;
        self.rooms = None;
        self.open = None;
        self.screen = Screen::default();
        self.log.reset(0);
        self.composer
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        self.create = None;
        self.reading = false;
        self.last_read = None;
        self.last_list = None;
    }

    fn show_events(&mut self, events: Vec<GroupEvent>, replaced: bool) {
        let before = self.screen.shown.len();
        if replaced {
            self.screen.events = events;
        } else {
            self.screen.events.extend(events);
        }
        self.screen.shown = self
            .screen
            .events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.role != GroupEventRole::Hidden)
            .map(|(index, _)| index)
            .collect();
        let after = self.screen.shown.len();
        if replaced || after < before {
            self.log.reset(after);
        } else if after > before {
            self.log.splice(before..before, after - before);
        }
    }

    fn apply_read(&mut self, read: GroupRoomRead) {
        self.show_events(read.events, read.replaced);
        let driver = read.state.driver.clone();
        if self.screen.routing.is_none()
            && let Some(context) = &read.state.context
        {
            self.screen.routing = Some(match (&context.routing, &context.lead_member_id) {
                (Some(mode), Some(lead)) if mode == "lead" => format!("lead:{lead}"),
                (Some(mode), _) => mode.clone(),
                (None, _) => "everyone".into(),
            });
        }
        self.screen.state = Some(read.state);
        let max_continues = self
            .screen
            .driver()
            .and_then(|d| d.max_continues)
            .unwrap_or(0)
            .max(0) as u32;
        self.screen.pauses = group_pauses(self.screen.events.clone(), max_continues)
            .into_iter()
            .map(|pause| (pause.seq, pause))
            .collect();
        self.screen.read_error = None;
        // The Stop notice stays while anything still waits on Retry or Discard.
        if let Some(driver) = driver
            && !driver.working
            && driver.counts.get("stopping").copied().unwrap_or(0) == 0
            && driver.pending_actions.is_empty()
        {
            self.screen.stop_notice = false;
        }
    }
}

impl Desktop {
    fn group(&mut self, work: GroupWork, cx: &mut Context<Self>) -> bool {
        let Some(gateway) = self.gateway.clone() else {
            return false;
        };
        self.group_for(gateway, work, cx)
    }

    fn group_for(&mut self, gateway: String, work: GroupWork, cx: &mut Context<Self>) -> bool {
        self.send(Request::Group { gateway, work }, cx)
    }

    fn open_group_key(&self) -> Option<GroupRoomKey> {
        let gateway = self.gateway.as_deref()?;
        let room = self.groups.open.as_deref()?;
        Some(GroupRoomKey::new(gateway, None, room))
    }

    fn current_group_composer_draft(&self, cx: &Context<Self>) -> CompleteGroupDraft {
        let text = self.groups.composer.read(cx).content.clone();
        CompleteGroupDraft::new(
            text,
            self.groups.screen.attachments.clone(),
            self.groups.screen.reply.clone(),
        )
    }

    fn apply_group_composer_draft(
        &mut self,
        draft: CompleteGroupDraft,
        undoable: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let CompleteGroupDraft { draft, reply } = draft;
        self.groups.screen.attachments = draft.attachments;
        self.groups.screen.reply = reply.or_else(|| {
            draft.thread_id.map(|tid| GroupReplyContext {
                name: String::new(),
                quote: String::new(),
                thread_id: Some(tid),
            })
        });
        self.groups.composer.update(cx, |input, cx| {
            if undoable {
                if let Some(window) = window {
                    input.replace_all_undoable(draft.text, Some(window), cx);
                    window.focus(&input.focus_handle(cx), cx);
                } else {
                    input.replace_all_undoable(draft.text, None, cx);
                }
            } else {
                input.restore_draft(draft.text, cx);
            }
        });
        self.sync_group_composer(cx);
    }

    /// Saves the open room's unsent composer draft into `self.group_drafts` before leaving the
    /// room (room switch, close, gateway switch, reconnect, or app quit). If the user cleared an
    /// active handed-back draft from the composer, dispatches `GroupWork::DropSend` and returns
    /// `true`.
    pub(super) fn save_open_group_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(key) = self.open_group_key() else {
            return false;
        };
        if let Some(pending) = &self.groups.screen.pending {
            let text = self.groups.composer.read(cx).content.clone();
            let draft = if !text.trim().is_empty() && text != pending.text {
                CompleteGroupDraft::text_only(text)
            } else {
                CompleteGroupDraft::empty()
            };
            // Unconfirmed pending sends are never dropped by leaving the room.
            let _ = self.group_drafts.save_composer_draft(&key, draft);
            return false;
        }
        let draft = self.current_group_composer_draft(cx);
        if let Some(event_id) = self.group_drafts.save_composer_draft(&key, draft) {
            return self.group_for(
                key.gateway_id,
                GroupWork::DropSend {
                    room: key.room_id,
                    event_id,
                },
                cx,
            );
        }
        false
    }

    /// Saves the open room's draft on app quit and, if a cleared handed-back draft queued an
    /// inline `GroupWork::DropSend`, returns a barrier receiver resolved once the gateway worker
    /// has executed that drop on disk.
    pub(super) fn flush_open_group_draft_on_quit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<tokio::sync::oneshot::Receiver<()>> {
        if self.save_open_group_draft(cx) {
            let (tx, rx) = tokio::sync::oneshot::channel();
            if self.send(Request::FlushGroupDrop(tx), cx) {
                return Some(rx);
            }
        }
        None
    }

    pub(super) fn request_groups(&mut self, cx: &mut Context<Self>) {
        self.groups.last_list = Some(Instant::now());
        self.group(GroupWork::List, cx);
    }

    /// The 2 s tick: the open room every 2 s, or every 15 s once the gateway pushes
    /// `groups.changed` for it; the list every 10 s while the Bots tab shows.
    pub(super) fn poll_groups(&mut self, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        let due = |last: Option<Instant>, every: u64| {
            last.is_none_or(|last| last.elapsed() >= Duration::from_secs(every))
        };
        if let Some(room) = self.groups.open.clone()
            && !self.groups.reading
        {
            let pushes = self
                .groups
                .screen
                .state
                .as_ref()
                .is_some_and(|state| state.change_events)
                && self.groups.screen.read_error.is_none();
            if due(self.groups.last_read, if pushes { 15 } else { 2 }) {
                self.read_group(room, cx);
            }
        }
        if self.bots_sheet_open && due(self.groups.last_list, 10) {
            self.request_groups(cx);
        }
    }

    fn read_group(&mut self, room: String, cx: &mut Context<Self>) {
        self.read_group_inner(room, false, cx);
    }

    fn read_group_fresh(&mut self, room: String, cx: &mut Context<Self>) {
        self.read_group_inner(room, true, cx);
    }

    fn read_group_inner(&mut self, room: String, fresh: bool, cx: &mut Context<Self>) {
        self.groups.reading = true;
        self.groups.last_read = Some(Instant::now());
        let key = self
            .gateway
            .as_deref()
            .map(|gw| GroupRoomKey::new(gw, None, &room));
        let read_seq = key
            .as_ref()
            .map(|k| self.group_drafts.begin_read(k, fresh))
            .unwrap_or(0);
        if !self.group(
            GroupWork::Read {
                room,
                fresh,
                read_seq,
            },
            cx,
        ) {
            self.groups.reading = key
                .as_ref()
                .is_some_and(|k| self.group_drafts.cancel_read(k, read_seq));
        }
    }

    pub(super) fn open_group(&mut self, room: String, cx: &mut Context<Self>) {
        self.save_open_group_draft(cx);
        self.close_kanban(cx);
        self.groups.open = Some(room.clone());
        self.groups.screen = Screen::default();
        self.groups.log.reset(0);
        self.groups.reading = true;
        self.groups.last_read = Some(Instant::now());
        let key = self.open_group_key();
        let (open_gen, read_seq) = if let Some(ref key) = key {
            let state = self.group_drafts.open_room(key);
            if state.has_in_flight {
                self.groups.screen.busy = true;
                self.groups.screen.sending = true;
            }
            self.apply_group_composer_draft(
                state.composer_draft.unwrap_or_else(CompleteGroupDraft::empty),
                false,
                None,
                cx,
            );
            (state.open_gen, state.read_seq)
        } else {
            self.apply_group_composer_draft(CompleteGroupDraft::empty(), false, None, cx);
            (0, 0)
        };
        self.workspace_open = false;
        self.sync_workspace(cx);
        if !self.group(
            GroupWork::Open {
                room,
                open_gen,
                read_seq,
            },
            cx,
        ) {
            self.groups.reading = key
                .as_ref()
                .is_some_and(|k| self.group_drafts.cancel_read(k, read_seq));
        }
        cx.notify();
    }

    pub(super) fn close_group(&mut self, cx: &mut Context<Self>) {
        self.close_group_inner(true, cx);
    }

    fn close_group_inner(&mut self, save_draft: bool, cx: &mut Context<Self>) {
        if save_draft {
            self.save_open_group_draft(cx);
        }
        self.groups.open = None;
        self.groups.screen = Screen::default();
        self.groups.log.reset(0);
        self.groups
            .composer
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        self.sync_group_composer(cx);
        cx.notify();
    }

    pub(super) fn sync_group_composer(&self, cx: &mut Context<Self>) {
        let allow_empty =
            !self.groups.screen.attachments.is_empty() || self.groups.screen.pending.is_some();
        self.groups.composer.update(cx, |input, _| {
            input.allow_empty_submit = allow_empty;
        });
    }

    fn apply_group_send_delivery(
        &mut self,
        key: GroupRoomKey,
        send_id: u64,
        delivery: GroupSendDelivery,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_open_here = self.open_group_key().as_ref() == Some(&key);
        let open_snapshot = is_open_here.then(|| OpenComposerSnapshot {
            composer: self.current_group_composer_draft(cx),
            has_pending: self.groups.screen.pending.is_some(),
        });
        let effect =
            self.group_drafts
                .finish_send(send_id, key, delivery, open_snapshot.as_ref());
        if !is_open_here || matches!(effect.ui, SendFinishUi::Background) {
            return false;
        }
        self.groups.screen.busy = effect.still_in_flight;
        self.groups.screen.sending = effect.still_in_flight;
        match effect.ui {
            SendFinishUi::Background => {}
            SendFinishUi::Confirmed {
                clear_pending_composer,
            } => {
                let screen = &mut self.groups.screen;
                screen.pending = None;
                screen.send_hint = None;
                if clear_pending_composer {
                    screen.attachments.clear();
                    screen.reply = None;
                }
            }
            SendFinishUi::RestoreComposer {
                draft,
                clear_pending,
                error,
                send_hint,
            } => {
                if clear_pending {
                    self.groups.screen.pending = None;
                }
                if let Some(error) = error {
                    self.groups.screen.error = Some(error);
                }
                if let Some(hint) = send_hint {
                    self.groups.screen.send_hint =
                        Some(if !effect.may_have_posted && self.groups.screen.stop_cover {
                            "Stopped before sending. Your message is still here.".into()
                        } else {
                            hint
                        });
                }
                self.apply_group_composer_draft(draft, false, None, cx);
            }
            SendFinishUi::KeepComposer {
                clear_pending,
                clear_locked_pending_meta,
                error,
                send_hint,
            } => {
                if clear_pending {
                    self.groups.screen.pending = None;
                }
                if clear_locked_pending_meta {
                    self.groups.screen.attachments.clear();
                    self.groups.screen.reply = None;
                }
                if let Some(error) = error {
                    self.groups.screen.error = Some(error);
                }
                if let Some(hint) = send_hint {
                    self.groups.screen.send_hint =
                        Some(if !effect.may_have_posted && self.groups.screen.stop_cover {
                            "Stopped before sending. Your message is still here.".into()
                        } else {
                            hint
                        });
                }
            }
            SendFinishUi::ShowPending {
                pending,
                composer,
                error,
                send_hint,
            } => {
                if let Some(error) = error {
                    self.groups.screen.error = Some(error);
                }
                if let Some(hint) = send_hint {
                    self.groups.screen.send_hint = Some(hint);
                }
                self.groups.screen.pending = Some(pending);
                self.apply_group_composer_draft(composer, false, None, cx);
            }
        }
        self.sync_group_composer(cx);
        effect.may_have_posted
    }

    pub(super) fn group_received(
        &mut self,
        gateway: String,
        update: GroupUpdate,
        cx: &mut Context<Self>,
    ) {
        let is_current_gateway = self.gateway.as_ref() == Some(&gateway);
        let open = self.groups.open.clone();
        let is_open = |room: &str| is_current_gateway && open.as_deref() == Some(room);
        match update {
            GroupUpdate::Listed(result) if is_current_gateway => match result {
                Ok((caps, rooms)) => {
                    for room in &rooms {
                        if room.disbanded_at.is_some() {
                            self.group_drafts
                                .forget_room(&GroupRoomKey::new(&gateway, None, &room.room_id));
                        }
                    }
                    self.groups.caps = Some(caps);
                    self.groups.rooms = Some(Ok(rooms));
                }
                Err(error) => {
                    if !matches!(self.groups.rooms, Some(Ok(_))) {
                        self.groups.rooms = Some(Err(error));
                    }
                }
            },
            GroupUpdate::Opened {
                room,
                open_gen,
                read_seq,
                pending,
                read,
            } if is_open(&room) => {
                let key = GroupRoomKey::new(&gateway, None, &room);
                match self
                    .group_drafts
                    .decide_opened(&key, open_gen, read_seq, read.is_ok())
                {
                    GroupReadDecision::Apply { still_reading } => {
                        self.groups.reading = still_reading;
                        let current = self.current_group_composer_draft(cx);
                        match self
                            .group_drafts
                            .on_room_opened(&key, open_gen, pending, &current)
                        {
                            RoomOpenedEffect::KeepComposer => {}
                            RoomOpenedEffect::RestoreComposer(draft) => {
                                self.apply_group_composer_draft(draft, false, None, cx);
                            }
                            RoomOpenedEffect::ShowPending { pending, composer } => {
                                self.groups.screen.send_hint = Some(
                                    "An unconfirmed send was restored. Retry it before sending \
                                     another message."
                                        .into(),
                                );
                                self.groups.screen.pending = Some(pending);
                                self.apply_group_composer_draft(composer, false, None, cx);
                            }
                        }
                        match read {
                            Ok(read) => self.groups.apply_read(read),
                            Err(error) => self.groups.screen.read_error = Some(error),
                        }
                        self.sync_group_composer(cx);
                    }
                    GroupReadDecision::Reject { still_reading } => {
                        self.groups.reading = still_reading;
                    }
                    GroupReadDecision::RejectAndResync => {
                        self.read_group_fresh(room, cx);
                    }
                }
            }
            GroupUpdate::Read {
                room,
                read_seq,
                result,
            } if is_open(&room) => {
                let key = GroupRoomKey::new(&gateway, None, &room);
                let replaced = result.as_ref().is_ok_and(|r| r.replaced);
                match self
                    .group_drafts
                    .decide_read(&key, read_seq, result.is_ok(), replaced)
                {
                    GroupReadDecision::Apply { still_reading } => {
                        self.groups.reading = still_reading;
                        match result {
                            Ok(read) => self.groups.apply_read(read),
                            Err(error) => self.groups.screen.read_error = Some(error),
                        }
                        self.sync_group_composer(cx);
                    }
                    GroupReadDecision::Reject { still_reading } => {
                        self.groups.reading = still_reading;
                    }
                    GroupReadDecision::RejectAndResync => {
                        self.read_group_fresh(room, cx);
                    }
                }
            }
            GroupUpdate::Sent {
                send_id,
                room,
                delivery,
            } => {
                let key = GroupRoomKey::new(&gateway, None, &room);
                let may_have_posted = self.apply_group_send_delivery(key, send_id, delivery, cx);
                if is_open(&room) {
                    if !self.groups.screen.sending {
                        let stop_cover = std::mem::take(&mut self.groups.screen.stop_cover);
                        if stop_cover && may_have_posted {
                            self.group_for(
                                gateway,
                                GroupWork::Stop {
                                    room: room.clone(),
                                    fresh: true,
                                    working: true,
                                },
                                cx,
                            );
                        }
                    }
                    self.read_group(room, cx);
                }
            }
            GroupUpdate::Dropped { room, result } if is_open(&room) => {
                if let Err(error) = result {
                    self.groups.screen.error = Some(error);
                }
            }
            GroupUpdate::Stopped { room, result } if is_open(&room) => {
                self.groups.screen.stopping = false;
                match result {
                    Ok(_) => self.groups.screen.stop_notice = true,
                    Err(error) => self.groups.screen.error = Some(error),
                }
                self.read_group(room, cx);
            }
            GroupUpdate::Wrote { room, result } if is_open(&room) => {
                self.groups.screen.busy = self.groups.screen.sending;
                self.groups.screen.rejoining.clear();
                if let Err(error) = result {
                    self.groups.screen.error = Some(error);
                }
                self.read_group(room, cx);
                self.request_groups(cx);
            }
            GroupUpdate::ContextSaved { room, result } if is_open(&room) => {
                self.groups.screen.busy = self.groups.screen.sending;
                match result {
                    Ok(()) => self.groups.screen.saved_context = true,
                    Err(error) => self.groups.screen.error = Some(error),
                }
                self.read_group(room, cx);
                self.request_groups(cx);
            }
            GroupUpdate::Disbanded { room, result } => match result {
                Ok(()) => {
                    self.group_drafts
                        .forget_room(&GroupRoomKey::new(&gateway, None, &room));
                    if is_current_gateway {
                        let name = self.group_name(&room);
                        if is_open(&room) {
                            self.close_group_inner(false, cx);
                        }
                        if let Some(Ok(rooms)) = &mut self.groups.rooms {
                            rooms.retain(|r| r.room_id != room);
                        }
                        self.notice = format!("Ended “{name}”.");
                        self.request_groups(cx);
                    }
                }
                Err(error) if is_current_gateway => {
                    self.groups.screen.busy = self.groups.screen.sending;
                    self.groups.screen.error = Some(error);
                }
                Err(_) => {}
            },
            GroupUpdate::Uploaded { room, result } if is_open(&room) => {
                let screen = &mut self.groups.screen;
                screen.uploading = screen.uploading.saturating_sub(1);
                match result {
                    Ok(attachment) => screen.attachments.push(attachment),
                    Err(error) => screen.error = Some(error),
                }
                self.sync_group_composer(cx);
            }
            GroupUpdate::Saved(result) if is_current_gateway => match result {
                Ok(notice) | Err(notice) => self.notice = notice,
            },
            GroupUpdate::Created(result) if is_current_gateway => {
                let Some(form) = &mut self.groups.create else {
                    return;
                };
                form.busy = false;
                match result {
                    Ok(outcome) => {
                        let room = outcome.room.room_id.clone();
                        if let Some(Ok(rooms)) = &mut self.groups.rooms {
                            rooms.retain(|r| r.room_id != room);
                            rooms.insert(0, outcome.room);
                        }
                        self.groups.create = None;
                        self.open_group(room, cx);
                        for problem in outcome.unjoined {
                            self.groups
                                .screen
                                .unjoined
                                .insert(problem.member_id, problem.message);
                        }
                        self.groups.screen.details_open = !self.groups.screen.unjoined.is_empty();
                    }
                    Err(error) => form.error = Some(error),
                }
            }
            GroupUpdate::Changed(rooms) if is_current_gateway => {
                if let Some(room) = open.clone()
                    && rooms.as_ref().is_none_or(|rooms| rooms.contains(&room))
                    && !self.groups.reading
                {
                    self.read_group(room, cx);
                }
                self.request_groups(cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn group_name(&self, room: &str) -> String {
        if self.groups.open.as_deref() == Some(room)
            && let Some(state) = &self.groups.screen.state
        {
            return state.room.name.clone();
        }
        match &self.groups.rooms {
            Some(Ok(rooms)) => rooms
                .iter()
                .find(|r| r.room_id == room)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| "Group chat".into()),
            _ => "Group chat".into(),
        }
    }

    fn can_send_group(&self, text: &str) -> bool {
        let screen = &self.groups.screen;
        self.connected
            && !screen.busy
            && !screen.sending
            && !screen.stopping
            && screen.uploading == 0
            && screen.driver().is_some()
            && (screen.pending.is_some()
                || !text.trim().is_empty()
                || !screen.attachments.is_empty())
    }

    fn trigger_group_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_group_composer(cx);
        self.groups
            .composer
            .update(cx, |input, cx| input.submit_current(window, cx));
    }

    fn send_to_group(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(key) = self.open_group_key() else {
            return;
        };
        if !self.can_send_group(&text) {
            // Return cleared the composer: put the words back.
            self.groups
                .composer
                .update(cx, |input, cx| input.restore_draft(text, cx));
            return;
        }
        // An unconfirmed send goes again exactly as it was; a normal send moves attachments and
        // reply context out of the live composer immediately so newer drafts never inherit them.
        let (complete, draft_for_core, retry_event_id) = match self.groups.screen.pending.clone() {
            Some(pending) => {
                if !text.trim().is_empty() && text != pending.text {
                    self.group_drafts
                        .stash(&key, CompleteGroupDraft::text_only(text));
                }
                let reply_hint = self.groups.screen.reply.clone();
                let event_id = pending.event_id.clone();
                let draft_for_core = GroupDraft {
                    text: pending.text.clone(),
                    thread_id: pending.thread_id.clone(),
                    attachments: pending.attachments.clone(),
                };
                (
                    CompleteGroupDraft::from_pending(&pending, reply_hint),
                    draft_for_core,
                    Some(event_id),
                )
            }
            None => {
                let attachments = std::mem::take(&mut self.groups.screen.attachments);
                let reply = self.groups.screen.reply.take();
                let complete = CompleteGroupDraft::new(text, attachments, reply);
                let draft_for_core = complete.draft.clone();
                (complete, draft_for_core, None)
            }
        };
        let send_id = self
            .group_drafts
            .begin_send(key.clone(), complete, retry_event_id.clone());
        {
            let screen = &mut self.groups.screen;
            screen.busy = true;
            screen.sending = true;
            screen.error = None;
            screen.send_hint = None;
            screen.stop_notice = false;
        }
        self.sync_group_composer(cx);
        if !self.group_for(
            key.gateway_id.clone(),
            GroupWork::Send {
                send_id,
                room: key.room_id.clone(),
                draft: draft_for_core,
                retry_event_id,
            },
            cx,
        ) {
            let pending = self.groups.screen.pending.clone();
            self.apply_group_send_delivery(
                key,
                send_id,
                GroupSendDelivery::Failed {
                    error: "Could not send to this group chat right now.".into(),
                    pending,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn restore_failed_group_draft(
        &mut self,
        index: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.groups.screen.pending.is_some() {
            return;
        }
        let Some(key) = self.open_group_key() else {
            return;
        };
        let current = self.current_group_composer_draft(cx);
        let Some(outcome) = self.group_drafts.restore(&key, index, current) else {
            return;
        };
        if let Some(event_id) = outcome.drop_event_id {
            self.group_for(
                key.gateway_id,
                GroupWork::DropSend {
                    room: key.room_id,
                    event_id,
                },
                cx,
            );
        }
        self.apply_group_composer_draft(outcome.draft, true, window, cx);
        cx.notify();
    }

    fn discard_failed_group_draft(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self.open_group_key() else {
            return;
        };
        let outcome = self.group_drafts.discard(&key, index);
        if outcome.removed {
            if let Some(event_id) = outcome.drop_event_id {
                self.group_for(
                    key.gateway_id,
                    GroupWork::DropSend {
                        room: key.room_id,
                        event_id,
                    },
                    cx,
                );
            }
            cx.notify();
        }
    }

    fn stop_group(&mut self, cx: &mut Context<Self>) {
        let Some(room) = self.groups.open.clone() else {
            return;
        };
        let screen = &mut self.groups.screen;
        if screen.stopping {
            return;
        }
        if screen.sending {
            screen.stop_cover = true;
        }
        screen.stopping = true;
        screen.error = None;
        let working = screen.working();
        self.group(
            GroupWork::Stop {
                room,
                fresh: false,
                working,
            },
            cx,
        );
        cx.notify();
    }

    fn group_write(&mut self, work: GroupWork, cx: &mut Context<Self>) {
        if self.groups.screen.busy || self.groups.screen.sending || !self.connected {
            return;
        }
        self.groups.screen.busy = true;
        self.groups.screen.error = None;
        self.group(work, cx);
        cx.notify();
    }

    fn rename_group(&mut self, name: String, cx: &mut Context<Self>) {
        self.groups.screen.renaming = false;
        if let Some(room) = self.groups.open.clone()
            && !name.trim().is_empty()
        {
            self.group_write(
                GroupWork::Rename {
                    room,
                    name: name.trim().chars().take(64).collect(),
                },
                cx,
            );
        }
        cx.notify();
    }

    fn reply_in_group(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.groups.screen.pending.is_some() {
            return;
        }
        let Some(event) = self.groups.screen.events.get(index).cloned() else {
            return;
        };
        let member = self
            .groups
            .screen
            .member(event.member_id.as_deref())
            .cloned();
        let name = member.as_ref().map(member_name).unwrap_or_else(|| {
            if event.own {
                "You".into()
            } else {
                event
                    .actor_display_name
                    .clone()
                    .unwrap_or(event.actor_id.clone())
            }
        });
        let quote = event
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        self.groups.screen.reply = Some(GroupReplyContext {
            name,
            quote,
            thread_id: event.thread_id.clone(),
        });
        if let Some(member) = member {
            let tag = format!("@{}", member.handle);
            self.groups.composer.update(cx, |input, cx| {
                if !input.content.trim_start().starts_with(&tag) {
                    let text = format!("{tag} {}", input.content);
                    input.replace_all_undoable(text, Some(window), cx);
                }
                window.focus(&input.focus_handle(cx), cx);
            });
        }
        cx.notify();
    }

    fn attach_to_group(&mut self, cx: &mut Context<Self>) {
        let Some(room) = self.groups.open.clone() else {
            return;
        };
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = selection.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.groups.open.as_ref() != Some(&room) || this.groups.screen.pending.is_some()
                {
                    return;
                }
                for path in paths {
                    this.groups.screen.uploading += 1;
                    this.group(
                        GroupWork::Upload {
                            room: room.clone(),
                            path,
                        },
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_group_file(
        &mut self,
        index: usize,
        attachment: GroupAttachment,
        cx: &mut Context<Self>,
    ) {
        let (Some(room), Some(event)) = (
            self.groups.open.clone(),
            self.groups
                .screen
                .events
                .get(index)
                .map(|e| e.event_id.clone()),
        ) else {
            return;
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let directory = if home.join("Downloads").is_dir() {
            home.join("Downloads")
        } else {
            home
        };
        let selection = cx.prompt_for_new_path(&directory, Some(&attachment.name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(destination))) = selection.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.group(
                    GroupWork::Download {
                        room,
                        event,
                        attachment,
                        destination,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    // MARK: - List and create (Bots tab)

    /// Bots a new room on this gateway may seat: its own visible bots that `groups.create` seats.
    fn group_candidates(&self) -> Vec<RosterBot> {
        let seatable = self
            .groups
            .caps
            .as_ref()
            .and_then(|caps| caps.seatable_profiles.clone());
        self.roster_rows()
            .into_iter()
            .filter(|bot| !bot.is_hidden())
            .filter(|bot| {
                seatable
                    .as_ref()
                    .is_none_or(|names| names.iter().any(|name| name == bot.name()))
            })
            .collect()
    }

    fn default_group_name(&self, picked: &[RosterBot]) -> String {
        let taken = match &self.groups.rooms {
            Some(Ok(rooms)) => rooms.iter().map(|room| room.name.clone()).collect(),
            _ => Vec::new(),
        };
        group_default_name(
            picked
                .iter()
                .map(|bot| bot_display_name(bot.clone(), false))
                .collect(),
            taken,
        )
    }

    fn create_group(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.groups.create else {
            return;
        };
        if form.busy {
            return;
        }
        let picked: Vec<RosterBot> = self
            .group_candidates()
            .into_iter()
            .filter(|bot| form.picked.iter().any(|name| name == bot.name()))
            .collect();
        if !(2..=6).contains(&picked.len()) {
            if let Some(form) = &mut self.groups.create {
                form.error = Some("A group chat needs two to six bots.".into());
            }
            cx.notify();
            return;
        }
        let entered = self.groups.create_name.read(cx).content.trim().to_owned();
        let name = if entered.is_empty() {
            self.default_group_name(&picked)
        } else {
            entered.chars().take(64).collect()
        };
        let label = self
            .gateways
            .iter()
            .find(|g| Some(&g.id) == self.gateway.as_ref())
            .map(|g| g.name.clone());
        let picks = picked
            .iter()
            .map(|bot| GroupMemberPick {
                gateway_id: bot.gateway_id.clone(),
                profile: bot.name().to_owned(),
                handle: bot_handle_for_bot(bot.clone()),
                display_name: Some(bot_display_name(bot.clone(), false)),
                connection_label: label.clone(),
            })
            .collect();
        if self.group(GroupWork::Create { name, picks }, cx)
            && let Some(form) = &mut self.groups.create
        {
            form.busy = true;
            form.error = None;
        }
        cx.notify();
    }

    pub(super) fn groups_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let supported = self
            .groups
            .caps
            .as_ref()
            .is_none_or(|caps| caps.mode == hermes_core::GroupsMode::Canonical);
        out.push(heading("Group chats").into_any_element());
        if !supported {
            out.push(muted("This gateway does not run group chats.").into_any_element());
            return out;
        }
        let can_create = self.connected && self.can_switch();
        out.push(
            small("new-group", "New group chat…", can_create)
                .when(can_create, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| {
                        this.groups.create = Some(CreateForm::default());
                        this.groups
                            .create_name
                            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
                        window.focus(&this.groups.create_name.read(cx).focus_handle(cx), cx);
                        cx.notify();
                    }))
                })
                .into_any_element(),
        );
        if let Some(form) = &self.groups.create {
            out.push(self.create_form(form, cx));
        }
        match &self.groups.rooms {
            None => out.push(muted("Loading group chats…").into_any_element()),
            Some(Err(error)) => out.push(muted(error.clone()).into_any_element()),
            Some(Ok(rooms)) if rooms.is_empty() => {
                out.push(muted("No group chats yet.").into_any_element())
            }
            Some(Ok(rooms)) => {
                for room in rooms.iter().filter(|room| room.disbanded_at.is_none()) {
                    let id = room.room_id.clone();
                    let open = self.groups.open.as_ref() == Some(&id);
                    let members = room
                        .members
                        .iter()
                        .map(member_name)
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push(
                        div()
                            .id(SharedString::from(format!("group/{id}")))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .when(open, |row| row.bg(crate::theme::selected()))
                            .when(!open && self.connected, |row| {
                                row.cursor_pointer()
                                    .hover(|row| row.bg(crate::theme::hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_group(id.clone(), cx)
                                    }))
                            })
                            .child(div().truncate().child(room.name.clone()))
                            .child(muted(members).truncate())
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }

    fn create_form(&self, form: &CreateForm, cx: &mut Context<Self>) -> AnyElement {
        let candidates = self.group_candidates();
        let picked: Vec<RosterBot> = candidates
            .iter()
            .filter(|bot| form.picked.iter().any(|name| name == bot.name()))
            .cloned()
            .collect();
        let can_create = (2..=6).contains(&picked.len()) && !form.busy;
        let rows = candidates
            .iter()
            .enumerate()
            .map(|(index, bot)| {
                let name = bot.name().to_owned();
                let on = form.picked.contains(&name);
                small(
                    ("group-pick", index),
                    &format!(
                        "{} {}",
                        if on { "☑" } else { "☐" },
                        bot_display_name(bot.clone(), false)
                    ),
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = &mut this.groups.create {
                        if let Some(at) = form.picked.iter().position(|n| n == &name) {
                            form.picked.remove(at);
                        } else {
                            form.picked.push(name.clone());
                        }
                    }
                    cx.notify();
                }))
                .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(crate::theme::border())
            .bg(crate::theme::surface())
            .flex()
            .flex_col()
            .gap_1()
            .child(heading("New group chat"))
            .child(field(self.groups.create_name.clone()))
            .when(picked.len() >= 2, |view| {
                view.child(muted(format!(
                    "Left empty, it is called “{}”.",
                    self.default_group_name(&picked)
                )))
            })
            .child(muted("Pick two to six bots"))
            .when(rows.is_empty(), |view| {
                view.child(muted("No bots here can join a group chat."))
            })
            .children(rows)
            .children(
                form.error
                    .clone()
                    .map(|error| muted(error).text_color(crate::theme::danger())),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        small("group-create-cancel", "Cancel", true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.groups.create = None;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        item(
                            "group-create",
                            if form.busy { "Creating…" } else { "Create" }.into(),
                            true,
                            can_create,
                        )
                        .text_xs()
                        .when(can_create, |button| {
                            button.on_click(cx.listener(|this, _, _, cx| this.create_group(cx)))
                        }),
                    ),
            )
            .into_any_element()
    }

    // MARK: - The open room

    fn group_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let screen = &self.groups.screen;
        let Some(&index) = screen.shown.get(row) else {
            return div().into_any_element();
        };
        let event = &screen.events[index];
        let member = screen.member(event.member_id.as_deref());
        let name = member.map(member_name).unwrap_or_else(|| {
            if event.own {
                "You".into()
            } else {
                event
                    .actor_display_name
                    .clone()
                    .unwrap_or(event.actor_id.clone())
            }
        });
        let line = |text: String| {
            div()
                .px_6()
                .py_1()
                .text_xs()
                .text_color(crate::theme::muted())
                .child(text)
                .into_any_element()
        };
        let names = |ids: &[String]| {
            ids.iter()
                .map(|id| {
                    screen
                        .member(Some(id))
                        .map(|m| format!("@{}", m.handle))
                        .unwrap_or_else(|| id.clone())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        match event.role {
            GroupEventRole::Hidden => div().into_any_element(),
            GroupEventRole::Notice => {
                let reason = event
                    .reason
                    .clone()
                    .map(|r| format!(": {r}"))
                    .unwrap_or_default();
                let text = if event.text.trim().is_empty() {
                    format!("{} {}{reason}", name, event.kind.replace('.', " "))
                } else {
                    event.text.clone()
                };
                line(text)
            }
            GroupEventRole::Assigned => line(format!(
                "The lead gave the turn to {}.",
                names(&event.member_ids)
            )),
            GroupEventRole::Routed => line(format!(
                "The room gave the turn to {}.",
                names(&event.member_ids)
            )),
            GroupEventRole::Continued => line("The discussion continues.".into()),
            GroupEventRole::Paused => {
                let pause = screen.pauses.get(&event.seq);
                let discussion = event.discussion_event_id.clone();
                let actionable = pause.is_some_and(|p| p.actionable) && discussion.is_some();
                let count = pause.map(|p| p.count).unwrap_or(0);
                let busy = screen.busy;
                div()
                    .px_6()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(crate::theme::muted())
                    .child(format!("The discussion paused after {count} messages."))
                    .when(actionable, |row| {
                        let discussion = discussion.clone().unwrap_or_default();
                        row.child(small(("group-continue", index), "Continue", !busy).when(
                            !busy,
                            |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(room) = this.groups.open.clone() {
                                        this.group_write(
                                            GroupWork::Continue {
                                                room,
                                                discussion: discussion.clone(),
                                            },
                                            cx,
                                        );
                                    }
                                }))
                            },
                        ))
                        .child(
                            small(("group-pause-stop", index), "Stop", true)
                                .on_click(cx.listener(|this, _, _, cx| this.stop_group(cx))),
                        )
                    })
                    .into_any_element()
            }
            GroupEventRole::Message => {
                let blocks = self.groups.parsed_markdown(&event.event_id, &event.text);
                let files = event
                    .attachments
                    .iter()
                    .enumerate()
                    .map(|(n, attachment)| {
                        let attachment = attachment.clone();
                        small(
                            SharedString::from(format!("group-file/{index}/{n}")),
                            &format!("Save {}", attachment.name),
                            true,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_group_file(index, attachment.clone(), cx)
                        }))
                        .into_any_element()
                    })
                    .collect::<Vec<_>>();
                div()
                    .px_6()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                            .when(event.scheduled, |row| row.child(muted("Scheduled")))
                            .child(small(("group-reply", index), "Reply", true).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.reply_in_group(index, window, cx)
                                }),
                            )),
                    )
                    .child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(if event.own {
                                crate::theme::accent_soft()
                            } else {
                                crate::theme::surface_alt()
                            })
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(blocks.iter().enumerate().map(|(n, block)| {
                                markdown::render(
                                    block,
                                    crate::select::At {
                                        scope: "group".into(),
                                        block: (index, n),
                                    },
                                )
                            })),
                    )
                    .when(!files.is_empty(), |row| {
                        row.child(div().flex().flex_wrap().gap_1().children(files))
                    })
                    .into_any_element()
            }
        }
    }

    fn pending_cards(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let screen = &self.groups.screen;
        let Some(driver) = screen.driver() else {
            return Vec::new();
        };
        let busy = screen.busy;
        let card = || {
            div()
                .mx_6()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(crate::theme::border())
                .bg(crate::theme::warning_soft())
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
        };
        driver
            .pending_actions
            .iter()
            .enumerate()
            .map(|(index, action)| {
                let name = screen
                    .member(Some(&action.member_id))
                    .map(member_name)
                    .unwrap_or_else(|| action.member_id.clone());
                let act = |label: &str,
                           choice: Option<&str>,
                           id: &'static str,
                           cx: &mut Context<Self>| {
                    let (action, choice, name) =
                        (action.clone(), choice.map(str::to_owned), name.clone());
                    item(
                        (id, index),
                        label.into(),
                        choice.as_deref() == Some("once"),
                        !busy,
                    )
                    .when(!busy, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(room) = this.groups.open.clone() {
                                this.group_write(
                                    GroupWork::Act {
                                        room,
                                        action: action.clone(),
                                        choice: choice.clone(),
                                        member_name: name.clone(),
                                    },
                                    cx,
                                );
                            }
                        }))
                    })
                };
                match action.kind.as_str() {
                    "approval" => {
                        let what = action
                            .command
                            .clone()
                            .or(action.description.clone())
                            .unwrap_or_default();
                        let can_allow = action.reviewable
                            && action.choices.iter().any(|c| c == "once")
                            && !what.is_empty();
                        card()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(format!("{name} wants to run:")),
                            )
                            .when(!what.is_empty(), |c| {
                                c.child(markdown::code_block(
                                    ("group-command", index),
                                    SharedString::default(),
                                    what.clone().into(),
                                    crate::select::At {
                                        scope: "group-command".into(),
                                        block: (index, 0),
                                    },
                                ))
                            })
                            .when(!can_allow, |c| {
                                c.child(muted(
                                    "Action details are unavailable. Refresh before allowing this.",
                                ))
                            })
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .when(can_allow, |row| {
                                        row.child(act(
                                            "Allow once",
                                            Some("once"),
                                            "group-allow",
                                            cx,
                                        ))
                                    })
                                    .child(act("Deny", Some("deny"), "group-deny", cx)),
                            )
                            .into_any_element()
                    }
                    "retry" => card()
                        .child(format!("{name}’s turn did not finish."))
                        .child(act("Retry", None, "group-retry", cx))
                        .into_any_element(),
                    "discard" => {
                        let action = action.clone();
                        card()
                            .child(format!("{name}’s turn may not have finished."))
                            .child(
                                item(
                                    ("group-discard", index),
                                    "Discard turn…".into(),
                                    false,
                                    !busy,
                                )
                                .when(!busy, |button| {
                                    button.on_click(cx.listener(move |this, _, _, cx| {
                                        this.groups.screen.confirm_discard = Some(action.clone());
                                        cx.notify();
                                    }))
                                }),
                            )
                            .into_any_element()
                    }
                    other => card()
                        .child(format!("{name} is waiting ({other})."))
                        .into_any_element(),
                }
            })
            .collect()
    }

    fn group_details(&self, cx: &mut Context<Self>) -> AnyElement {
        let screen = &self.groups.screen;
        let peers: HashMap<&str, &str> = screen
            .state
            .as_ref()
            .map(|state| {
                state
                    .peers
                    .iter()
                    .map(|p| (p.member_id.as_str(), p.status.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let members = screen
            .members()
            .iter()
            .enumerate()
            .map(|(index, member)| {
                let status = peers.get(member.member_id.as_str()).copied();
                let problem = screen.unjoined.get(&member.member_id).cloned().or_else(|| {
                    status
                        .filter(|status| *status != "ready")
                        .map(|status| format!("Not joined ({status})."))
                });
                let id = member.member_id.clone();
                let rejoining = screen.rejoining.contains(&id);
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_sm().child(member_name(member)))
                    .child(muted(format!(
                        "@{}{}",
                        member.handle,
                        if member.peer.is_some() {
                            " · another computer"
                        } else {
                            ""
                        }
                    )))
                    .children(problem.map(|problem| {
                        div()
                            .flex()
                            .flex_col()
                            .child(muted(problem).text_color(crate::theme::danger()))
                            .child(
                                small(
                                    ("group-rejoin", index),
                                    if rejoining { "Retrying…" } else { "Retry" },
                                    !rejoining,
                                )
                                .when(!rejoining, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(room) = this.groups.open.clone() {
                                            this.groups.screen.rejoining.insert(id.clone());
                                            this.group_write(
                                                GroupWork::Rejoin {
                                                    room,
                                                    member: id.clone(),
                                                },
                                                cx,
                                            );
                                        }
                                    }))
                                }),
                            )
                    }))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let modes = screen
            .driver()
            .map(|d| d.routing_modes.clone())
            .unwrap_or_default();
        let mut choices = vec![("everyone".to_owned(), "Everyone".to_owned())];
        if modes.iter().any(|m| m == "auto") {
            choices.push(("auto".into(), "Auto (the room picks)".into()));
        }
        for member in screen.members() {
            choices.push((
                format!("lead:{}", member.member_id),
                format!("Lead: {}", member_name(member)),
            ));
        }
        let routing = screen.routing.clone().unwrap_or_else(|| "everyone".into());
        let choices = choices
            .into_iter()
            .enumerate()
            .map(|(index, (value, label))| {
                let chosen = routing == value;
                item(("group-routing", index), label, chosen, true)
                    .text_xs()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.groups.screen.routing = Some(value.clone());
                        this.groups.screen.saved_context = false;
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let room_id = self.groups.open.clone().unwrap_or_default();
        let busy = screen.busy;
        div()
            .id("group-details")
            .w(px(280.))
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
            .child(heading("Members"))
            .children(members)
            .child(heading("Room settings"))
            .child(muted("Purpose"))
            .child(field(self.groups.purpose.clone()))
            .child(muted("Shared notes"))
            .child(field(self.groups.notes.clone()))
            .child(muted("Who answers"))
            .children(choices)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(small("group-context-save", "Save", !busy).when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.save_group_context(cx)))
                    }))
                    .when(screen.saved_context, |row| row.child(muted("Saved"))),
            )
            .child(muted(format!(
                "Scheduled jobs can post here as room:{room_id}."
            )))
            .into_any_element()
    }

    fn open_group_details(&mut self, cx: &mut Context<Self>) {
        let screen = &mut self.groups.screen;
        screen.details_open = !screen.details_open;
        screen.saved_context = false;
        if screen.details_open {
            let context = screen
                .state
                .as_ref()
                .and_then(|state| state.context.clone());
            let (purpose, notes) = context.map(|c| (c.purpose, c.notes)).unwrap_or_default();
            self.groups
                .purpose
                .update(cx, |input, cx| input.restore_draft(purpose, cx));
            self.groups
                .notes
                .update(cx, |input, cx| input.restore_draft(notes, cx));
        }
        cx.notify();
    }

    fn save_group_context(&mut self, cx: &mut Context<Self>) {
        let Some(room) = self.groups.open.clone() else {
            return;
        };
        let purpose = self.groups.purpose.read(cx).content.trim().to_owned();
        let notes = self.groups.notes.read(cx).content.clone();
        if purpose.chars().count() > 500 {
            self.groups.screen.error = Some("The purpose can be 500 characters at most.".into());
            cx.notify();
            return;
        }
        if notes.len() as u32 > hermes_core::MAX_ROOM_NOTES_BYTES {
            self.groups.screen.error = Some(format!(
                "The shared notes can be {} bytes at most.",
                hermes_core::MAX_ROOM_NOTES_BYTES
            ));
            cx.notify();
            return;
        }
        let routing = self
            .groups
            .screen
            .routing
            .clone()
            .unwrap_or_else(|| "everyone".into());
        let (routing, lead) = match routing.strip_prefix("lead:") {
            Some(lead) => (Some("lead".to_owned()), Some(lead.to_owned())),
            None => (Some(routing), None),
        };
        self.group_write(
            GroupWork::Context {
                room,
                purpose,
                notes,
                routing,
                lead,
            },
            cx,
        );
    }

    pub(super) fn group_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let screen = &self.groups.screen;
        let room = self.groups.open.clone().unwrap_or_default();
        let name = self.group_name(&room);
        let busy = screen.busy;
        let working = screen.working();
        let header = div()
            .px_6()
            .py_3()
            .border_b_1()
            .border_color(crate::theme::border())
            .flex()
            .items_center()
            .gap_2()
            .when_else(
                screen.renaming,
                |header| header.child(field(self.groups.rename.clone()).flex_1()),
                |header| {
                    header.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                },
            )
            .child(
                item(
                    "group-details-toggle",
                    "Details".into(),
                    screen.details_open,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_group_details(cx))),
            )
            .child(
                item("group-refresh", "Refresh".into(), false, true).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(room) = this.groups.open.clone() {
                            this.read_group(room, cx);
                        }
                    },
                )),
            )
            .child(
                item("group-rename", "Rename…".into(), false, !busy).when(!busy, |b| {
                    b.on_click(cx.listener(move |this, _, window, cx| {
                        this.groups.screen.renaming = true;
                        let name = this.group_name(this.groups.open.as_deref().unwrap_or_default());
                        this.groups.rename.update(cx, |input, cx| {
                            input.restore_draft(name, cx);
                            window.focus(&input.focus_handle(cx), cx);
                        });
                        cx.notify();
                    }))
                }),
            )
            .child(
                item("group-disband", "Disband…".into(), false, !busy)
                    .text_color(crate::theme::danger())
                    .when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.groups.screen.confirm_disband = true;
                            cx.notify();
                        }))
                    }),
            )
            .child(
                item("group-close", "Close".into(), false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.close_group(cx))),
            );
        let mut notices = Vec::new();
        if let Some(error) = &screen.read_error {
            notices.push(format!("Could not refresh this group chat: {error}"));
        }
        if let Some(error) = &screen.error {
            notices.push(error.clone());
        }
        if screen.state.is_some() && screen.driver().is_none() {
            notices.push("The room's driver is not running, so sending is paused.".into());
        }
        if let Some(error) = screen.driver().and_then(|d| d.last_error.clone()) {
            notices.push(error);
        }
        if screen.stop_notice {
            notices.push("Stopped. Anything a bot started may still finish.".into());
        }
        let activity = screen
            .driver()
            .map(|driver| {
                driver
                    .member_activity
                    .iter()
                    .filter(|a| a.status == "running" || a.status == "working")
                    .map(|a| {
                        let name = screen
                            .member(Some(&a.member_id))
                            .map(member_name)
                            .unwrap_or(a.member_id.clone());
                        match &a.tool {
                            Some(tool) => format!("{name} is working · {tool}"),
                            None => format!("{name} is working…"),
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let confirm = if screen.confirm_disband {
            Some(self.group_confirm(
                format!("Disband “{name}”?"),
                "Its bots stop and the group chat ends for everyone. Its history stays on the gateway.",
                "Disband",
                cx,
                |this, cx| {
                    this.groups.screen.confirm_disband = false;
                    if let Some(room) = this.groups.open.clone() {
                        this.group_write(GroupWork::Disband(room), cx);
                    }
                },
                |this| this.groups.screen.confirm_disband = false,
            ))
        } else if screen.confirm_discard.is_some() {
            Some(self.group_confirm(
                "Discard this turn?".into(),
                "It may already have done things. Discarding does not undo them.",
                "Discard",
                cx,
                |this, cx| {
                    if let (Some(room), Some(action)) = (
                        this.groups.open.clone(),
                        this.groups.screen.confirm_discard.take(),
                    ) {
                        let name = this
                            .groups
                            .screen
                            .member(Some(&action.member_id))
                            .map(member_name)
                            .unwrap_or(action.member_id.clone());
                        this.group_write(
                            GroupWork::Act {
                                room,
                                action,
                                choice: None,
                                member_name: name,
                            },
                            cx,
                        );
                    }
                },
                |this| this.groups.screen.confirm_discard = None,
            ))
        } else {
            None
        };
        let log = list(
            self.groups.log.clone(),
            cx.processor(|this, row: usize, _, cx| this.group_row(row, cx)),
        )
        .size_full();
        let empty = screen.state.is_some() && screen.shown.is_empty();
        let attachments = screen
            .attachments
            .iter()
            .enumerate()
            .map(|(index, attachment)| {
                let locked = screen.pending.is_some();
                let id = attachment.attachment_id.clone();
                item(
                    ("group-attachment", index),
                    format!("×  {}", attachment.name),
                    true,
                    !locked,
                )
                .text_xs()
                .when(!locked, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.groups
                            .screen
                            .attachments
                            .retain(|a| a.attachment_id != id);
                        this.sync_group_composer(cx);
                        cx.notify();
                    }))
                })
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let draft = self.groups.composer.read(cx).content.clone();
        let can_send = self.can_send_group(&draft);
        let retry = screen.pending.is_some();
        let retained_drafts = self
            .open_group_key()
            .map(|key| self.group_drafts.retained(&key))
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let label = match entry.kind {
                    RetainedDraftKind::Failed => "Failed draft",
                    RetainedDraftKind::Stashed => "Saved draft",
                };
                let preview = crate::group_drafts::preview_draft(&entry.draft);
                let can_restore = !retry;
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(crate::theme::border())
                    .bg(match entry.kind {
                        RetainedDraftKind::Failed => crate::theme::warning_soft(),
                        RetainedDraftKind::Stashed => crate::theme::surface_alt(),
                    })
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("{label}: {preview}")),
                    )
                    .child(
                        small(("group-draft-restore", index), "Restore", can_restore).when(
                            can_restore,
                            |button| {
                                button.on_click(cx.listener(move |this, _, window, cx| {
                                    this.restore_failed_group_draft(index, Some(window), cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        small(("group-draft-discard", index), "Discard", true).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.discard_failed_group_draft(index, cx);
                            }),
                        ),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let composer = div()
            .px_6()
            .py_3()
            .border_t_1()
            .border_color(crate::theme::border())
            .flex()
            .flex_col()
            .gap_2()
            .children(screen.reply.clone().map(|reply| {
                let label = if reply.name.trim().is_empty() {
                    "Replying in thread".into()
                } else if reply.quote.trim().is_empty() {
                    format!("Replying to {}", reply.name)
                } else {
                    format!("Replying to {}: {}", reply.name, reply.quote)
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(label)
                    .child(
                        small("group-reply-cancel", "Cancel reply", !retry).when(!retry, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.groups.screen.reply = None;
                                cx.notify();
                            }))
                        }),
                    )
            }))
            .children(screen.send_hint.clone().map(muted))
            .children(retained_drafts)
            .when(!attachments.is_empty(), |c| {
                c.child(div().flex().flex_wrap().gap_1().children(attachments))
            })
            .child(self.groups.composer.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(
                        item(
                            "group-attach",
                            "Attach files…".into(),
                            false,
                            !retry && !busy,
                        )
                        .when(!retry && !busy, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.attach_to_group(cx)))
                        }),
                    )
                    .when(screen.uploading > 0, |row| row.child(muted("Uploading…")))
                    .child(
                        item(
                            "group-send",
                            if retry { "Retry" } else { "Send" }.into(),
                            false,
                            can_send,
                        )
                        .when(can_send, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.trigger_group_send(window, cx);
                            }))
                        }),
                    )
                    .when(working || screen.stopping || screen.sending, |row| {
                        row.child(
                            item(
                                "group-stop",
                                if screen.stopping {
                                    "Stopping…"
                                } else {
                                    "Stop"
                                }
                                .into(),
                                false,
                                !screen.stopping,
                            )
                            .when(!screen.stopping, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| this.stop_group(cx)))
                            }),
                        )
                    }),
            );
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .children(notices.into_iter().map(|notice| {
                div()
                    .px_6()
                    .py_1()
                    .text_sm()
                    .text_color(crate::theme::muted())
                    .child(notice)
            }))
            .child(div().flex_1().min_h_0().when_else(
                empty,
                |area| {
                    area.flex()
                        .items_center()
                        .justify_center()
                        .text_color(crate::theme::muted())
                        .child("No messages yet. @mention a bot to give it the turn, or write to everyone.")
                },
                |area| area.child(log),
            ))
            .children(activity.into_iter().map(|line| {
                div().px_6().text_xs().text_color(crate::theme::muted()).child(line)
            }))
            .children(self.pending_cards(cx))
            .children(confirm)
            .child(composer);
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(main)
            .when(screen.details_open, |root| {
                root.child(self.group_details(cx))
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn group_confirm(
        &self,
        title: String,
        detail: &'static str,
        action: &'static str,
        cx: &mut Context<Self>,
        yes: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        no: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        div()
            .mx_6()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(crate::theme::border())
            .bg(crate::theme::danger_soft())
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(detail)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        item("group-confirm-cancel", "Cancel".into(), false, true).on_click(
                            cx.listener(move |this, _, _, cx| {
                                no(this);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        item("group-confirm-yes", action.into(), true, true)
                            .text_color(crate::theme::danger())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                yes(this, cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use hermes_core::GroupSendOutcome;
    use tokio::sync::mpsc;

    fn ready_room_state() -> GroupRoomState {
        GroupRoomState {
            room: GroupRoom {
                room_id: "room-1".into(),
                name: "Test room".into(),
                members: Vec::new(),
                authority_gateway_id: "gw-1".into(),
                authority_epoch: 1,
                revision: 1,
                created_at: 0.0,
                updated_at: 0.0,
                disbanded_at: None,
                latest_seq: None,
            },
            context: None,
            driver: Some(hermes_core::GroupDriverStatus {
                running: true,
                working: false,
                blocked: false,
                counts: HashMap::new(),
                pending_actions: Vec::new(),
                member_activity: Vec::new(),
                last_error: None,
                max_rounds: None,
                max_continues: None,
                routing_modes: Vec::new(),
            }),
            change_events: false,
            peers: Vec::new(),
        }
    }

    fn sample_attachment() -> GroupAttachment {
        GroupAttachment {
            attachment_id: "att-1".into(),
            kind: "image".into(),
            name: "diagram.png".into(),
            mime: "image/png".into(),
            size: Some(128),
        }
    }

    #[gpui::test]
    fn group_send_button_keeps_typed_text_with_attachments_and_supports_attachment_only(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop.groups.screen.attachments = vec![sample_attachment()];
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Caption with file".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        // Clicking Send with text + attachment must submit the typed text AND the attachment once.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();

        let mut sent = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Send { room, draft, .. },
                ..
            } = request
            {
                sent.push((room, draft));
            }
        }
        assert_eq!(sent.len(), 1, "Send must dispatch exactly one GroupWork::Send");
        assert_eq!(sent[0].0, "room-1");
        assert_eq!(sent[0].1.text, "Caption with file");
        assert_eq!(sent[0].1.attachments, vec![sample_attachment()]);

        // Now reset busy and test attachment-only send with an empty composer.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.groups.screen.busy = false;
                desktop.groups.screen.sending = false;
                desktop.groups.screen.attachments = vec![sample_attachment()];
                desktop.trigger_group_send(window, cx);
            });
        });
        window_cx.run_until_parked();

        let mut empty_caption = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Send { room, draft, .. },
                ..
            } = request
            {
                empty_caption.push((room, draft));
            }
        }
        assert_eq!(empty_caption.len(), 1);
        assert_eq!(empty_caption[0].0, "room-1");
        assert_eq!(empty_caption[0].1.text, "");
        assert_eq!(empty_caption[0].1.attachments, vec![sample_attachment()]);
    }

    fn sample_sent_event(text: &str) -> GroupEvent {
        GroupEvent {
            room_id: "room-1".into(),
            seq: 1,
            event_id: "evt-1".into(),
            kind: "message.posted".into(),
            role: GroupEventRole::Message,
            actor_kind: "user".into(),
            actor_id: "user/desktop".into(),
            actor_profile: None,
            actor_display_name: None,
            own: true,
            scheduled: false,
            created_at: 0.0,
            text: text.into(),
            thread_id: None,
            discussion_event_id: None,
            member_id: None,
            status: None,
            reason: None,
            member_ids: Vec::new(),
            lead_member_id: None,
            attachments: Vec::new(),
            payload_json: "{}".into(),
        }
    }

    #[gpui::test]
    fn group_send_error_preserves_both_failed_draft_and_concurrent_composer_draft(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Message A".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        let key = GroupRoomKey::new("gw-1", None, "room-1");

        // 1. Submit A.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();

        let mut sent = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Send { send_id, room, draft, .. },
                ..
            } = request
            {
                sent.push((send_id, room, draft.text));
            }
        }
        assert_eq!(sent.len(), 1);
        let send_a = sent[0].0;
        assert_eq!(sent[0].1, "room-1");
        assert_eq!(sent[0].2, "Message A");

        // 2. While A is pending, user types B into the composer.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                assert_eq!(desktop.groups.composer.read(cx).content, "");
                desktop
                    .groups
                    .composer
                    .update(cx, |input, cx| input.restore_draft("Message B".into(), cx));
            });
        });

        // 3. Deliver the send error for A: B must stay intact AND A must remain recoverable.
        window_cx.update(|_, cx| {
            let key = key.clone();
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: send_a,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "journal write failed".into(),
                            pending: None,
                        },
                    },
                    cx,
                );
                assert_eq!(
                    desktop.groups.screen.error.as_deref(),
                    Some("journal write failed")
                );
                assert_eq!(
                    desktop.groups.composer.read(cx).content,
                    "Message B",
                    "send error for A must never overwrite B"
                );
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);
                assert_eq!(
                    desktop.group_drafts.retained(&key)[0].draft,
                    CompleteGroupDraft::text_only("Message A".into())
                );
                assert_eq!(
                    desktop.group_drafts.retained(&key)[0].kind,
                    RetainedDraftKind::Failed
                );
            });
        });

        // 4. Restoring A while B is still in the composer swaps B into the retained slot.
        window_cx.update(|window, cx| {
            let key = key.clone();
            view.update(cx, |desktop, cx| {
                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "Message A");
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);
                assert_eq!(
                    desktop.group_drafts.retained(&key)[0].draft,
                    CompleteGroupDraft::text_only("Message B".into())
                );
                assert_eq!(
                    desktop.group_drafts.retained(&key)[0].kind,
                    RetainedDraftKind::Stashed
                );
            });
        });

        // 5. Resubmit A and succeed; then restore B into the empty composer and discard nothing prematurely.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let mut resend_a = None;
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Send { send_id, .. },
                ..
            } = request
            {
                resend_a = Some(send_id);
            }
        }
        let resend_a = resend_a.expect("resubmitted A");
        window_cx.update(|window, cx| {
            let key = key.clone();
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: resend_a,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                            event: sample_sent_event("Message A"),
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "");
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);

                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "Message B");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });

        // 6. Explicit Discard removes a retained failed draft without disturbing newer composer text.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let mut send_b = None;
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Send { send_id, .. },
                ..
            } = request
            {
                send_b = Some(send_id);
            }
        }
        let send_b = send_b.expect("submitted B");
        window_cx.update(|_, cx| {
            let key = key.clone();
            view.update(cx, |desktop, cx| {
                desktop
                    .groups
                    .composer
                    .update(cx, |input, cx| input.restore_draft("Message C".into(), cx));
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: send_b,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "offline".into(),
                            pending: None,
                        },
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "Message C");
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);
                desktop.discard_failed_group_draft(0, cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "Message C");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_send_error_with_empty_composer_restores_failed_draft_directly(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Draft A".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let mut send_id = None;
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Send { send_id: id, .. },
                ..
            } = request
            {
                send_id = Some(id);
            }
        }
        let send_id = send_id.expect("submitted Draft A");

        // Composer stayed empty while send was pending; Err restores Draft A directly.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                assert_eq!(desktop.groups.composer.read(cx).content, "");
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "disk full".into(),
                            pending: None,
                        },
                    },
                    cx,
                );
                assert_eq!(desktop.groups.screen.error.as_deref(), Some("disk full"));
                assert_eq!(desktop.groups.composer.read(cx).content, "Draft A");
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    fn drain_group_sends(
        rx: &mut mpsc::UnboundedReceiver<Request>,
    ) -> Vec<(String, u64, String, GroupDraft, Option<String>)> {
        let mut out = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                gateway,
                work:
                    GroupWork::Send {
                        send_id,
                        room,
                        draft,
                        retry_event_id,
                    },
            } = request
            {
                out.push((gateway, send_id, room, draft, retry_event_id));
            }
        }
        out
    }

    fn sample_attachment_b() -> GroupAttachment {
        GroupAttachment {
            attachment_id: "att-2".into(),
            kind: "pdf".into(),
            name: "spec.pdf".into(),
            mime: "application/pdf".into(),
            size: Some(512),
        }
    }

    #[gpui::test]
    fn group_draft_survives_reconnect_and_restores_complete_draft(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop.groups.screen.attachments = vec![sample_attachment()];
            desktop.groups.screen.reply = Some(GroupReplyContext {
                name: "Alice".into(),
                quote: "Original".into(),
                thread_id: Some("thr-1".into()),
            });
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Draft A".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        assert_eq!(sends.len(), 1);
        let send_a = sends[0].1;

        // Type B while A is in flight, then fail A, then force-reconnect the same gateway.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop
                    .groups
                    .composer
                    .update(cx, |input, cx| input.restore_draft("Draft B".into(), cx));
                desktop.receive(
                    crate::gateway::Update::Group(
                        "gw-1".into(),
                        Box::new(GroupUpdate::Sent {
                            send_id: send_a,
                            room: "room-1".into(),
                            delivery: GroupSendDelivery::Failed {
                                error: "socket reset".into(),
                                pending: None,
                            },
                        }),
                    ),
                    None,
                    cx,
                );
                desktop.connect_gateway("gw-1".into(), true, cx);
                assert!(desktop.groups.open.is_none());
            });
        });

        // Reconnect finishes; return to room-1 and restore A.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.connected = true;
                desktop.open_group("room-1".into(), cx);
                desktop.groups.screen.state = Some(ready_room_state());
                assert_eq!(desktop.groups.composer.read(cx).content, "Draft B");
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);

                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "Draft A");
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment()]);
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .reply
                        .as_ref()
                        .and_then(|r| r.thread_id.as_deref()),
                    Some("thr-1")
                );
                assert_eq!(
                    desktop.group_drafts.retained(&key)[0].draft,
                    CompleteGroupDraft::text_only("Draft B".into())
                );
            });
        });
    }

    #[gpui::test]
    fn group_draft_survives_gateway_switch_and_clears_on_gateway_removal(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop.groups.screen.attachments = vec![sample_attachment()];
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("GW1 Draft".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        assert_eq!(sends.len(), 1);
        let send_id = sends[0].1;

        // Switch to gw-2 while gw-1's send is in flight, then deliver gw-1's failure through
        // `Desktop::receive` while gw-2 is active.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop.show_gateway("gw-2".into(), cx);
                assert_eq!(desktop.gateway.as_deref(), Some("gw-2"));
                desktop.receive(
                    crate::gateway::Update::Group(
                        "gw-1".into(),
                        Box::new(GroupUpdate::Sent {
                            send_id,
                            room: "room-1".into(),
                            delivery: GroupSendDelivery::Failed {
                                error: "offline".into(),
                                pending: None,
                            },
                        }),
                    ),
                    None,
                    cx,
                );
                // gw-2's same room_id does not see gw-1's draft.
                assert!(
                    desktop
                        .group_drafts
                        .retained(&GroupRoomKey::new("gw-2", None, "room-1"))
                        .is_empty()
                );
                assert_eq!(
                    desktop
                        .group_drafts
                        .retained(&GroupRoomKey::new("gw-1", None, "room-1"))
                        .len(),
                    1
                );
            });
        });

        // Return to gw-1 and room-1 -> restore works completely; removing gw-1 clears any leftovers.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.show_gateway("gw-1".into(), cx);
                desktop.open_group("room-1".into(), cx);
                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "GW1 Draft");
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment()]);

                // Save composer draft then simulate removing gw-1 from the registry.
                desktop.close_group(cx);
                desktop.receive(crate::gateway::Update::RegistryChanged(Vec::new()), None, cx);
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert!(desktop.group_drafts.retained(&key).is_empty());
                assert!(desktop.group_drafts.saved_composer_draft(&key).is_none());
            });
        });
    }

    #[gpui::test]
    fn group_attachment_only_failure_after_closing_room_restores_and_resends(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop.groups.screen.attachments = vec![sample_attachment()];
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        assert_eq!(sends.len(), 1);
        let send_id = sends[0].1;
        assert_eq!(sends[0].3.text, "");
        assert_eq!(sends[0].3.attachments, vec![sample_attachment()]);

        // Close the room before the journal write failure arrives.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                assert!(desktop.groups.screen.attachments.is_empty());
                desktop.close_group(cx);
                desktop.receive(
                    crate::gateway::Update::Group(
                        "gw-1".into(),
                        Box::new(GroupUpdate::Sent {
                            send_id,
                            room: "room-1".into(),
                            delivery: GroupSendDelivery::Failed {
                                error: "journal write failed".into(),
                                pending: None,
                            },
                        }),
                    ),
                    None,
                    cx,
                );
            });
        });

        // Reopen the room, restore the attachment-only draft, and resend it.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.open_group("room-1".into(), cx);
                desktop.groups.screen.state = Some(ready_room_state());
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);

                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "");
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment()]);
                assert!(desktop.groups.composer.read(cx).allow_empty_submit);
                desktop.trigger_group_send(window, cx);
            });
        });
        window_cx.run_until_parked();
        let resends = drain_group_sends(&mut rx);
        assert_eq!(resends.len(), 1);
        assert_eq!(resends[0].3.text, "");
        assert_eq!(resends[0].3.attachments, vec![sample_attachment()]);
    }

    #[gpui::test]
    fn group_attached_reply_restore_swaps_complete_drafts_without_mixing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop.groups.screen.attachments = vec![sample_attachment()];
            desktop.groups.screen.reply = Some(GroupReplyContext {
                name: "Alice".into(),
                quote: "First".into(),
                thread_id: Some("thread-a".into()),
            });
            desktop.groups.composer.update(cx, |input, cx| {
                input.restore_draft("@alice Draft A".into(), cx)
            });
            desktop.sync_group_composer(cx);
            desktop
        });

        // Submit A; live composer attachments & reply must clear immediately so B never inherits them.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        assert_eq!(sends.len(), 1);
        let send_a = sends[0].1;
        assert_eq!(sends[0].3.thread_id.as_deref(), Some("thread-a"));

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                assert!(desktop.groups.screen.attachments.is_empty());
                assert!(desktop.groups.screen.reply.is_none());

                // Compose B with its own attachment and reply while A is pending.
                desktop.groups.screen.attachments = vec![sample_attachment_b()];
                desktop.groups.screen.reply = Some(GroupReplyContext {
                    name: "Bob".into(),
                    quote: "Second".into(),
                    thread_id: Some("thread-b".into()),
                });
                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("@bob Draft B".into(), cx)
                });
                desktop.sync_group_composer(cx);

                // A fails -> B stays completely intact, A retained with A's attachment & reply.
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: send_a,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "offline".into(),
                            pending: None,
                        },
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "@bob Draft B");
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment_b()]);
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .reply
                        .as_ref()
                        .and_then(|r| r.thread_id.as_deref()),
                    Some("thread-b")
                );

                // Restore A -> swaps complete drafts cleanly without mixing.
                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "@alice Draft A");
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment()]);
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .reply
                        .as_ref()
                        .and_then(|r| r.thread_id.as_deref()),
                    Some("thread-a")
                );

                let key = GroupRoomKey::new("gw-1", None, "room-1");
                let stashed_b = &desktop.group_drafts.retained(&key)[0].draft;
                assert_eq!(stashed_b.draft.text, "@bob Draft B");
                assert_eq!(stashed_b.draft.attachments, vec![sample_attachment_b()]);
                assert_eq!(stashed_b.draft.thread_id.as_deref(), Some("thread-b"));
            });
        });
    }

    #[gpui::test]
    fn group_concurrent_sends_after_fast_room_switch_match_by_send_id_and_keep_room_drafts(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Room1 Send".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        // Send A in room-1, type unsent draft in room-1, fast-switch to room-2, send B in room-2.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends_1 = drain_group_sends(&mut rx);
        assert_eq!(sends_1.len(), 1);
        let id_1 = sends_1[0].1;

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("Room1 unsent typing".into(), cx)
                });
                desktop.open_group("room-2".into(), cx);
                desktop.groups.screen.state = Some(ready_room_state());
                desktop
                    .groups
                    .composer
                    .update(cx, |input, cx| input.restore_draft("Room2 Send".into(), cx));
                desktop.sync_group_composer(cx);
                desktop.trigger_group_send(window, cx);
            });
        });
        window_cx.run_until_parked();
        let sends_2 = drain_group_sends(&mut rx);
        assert_eq!(sends_2.len(), 1);
        let id_2 = sends_2[0].1;
        assert_ne!(id_1, id_2);

        // Return to room-1 while id_1 is still in flight: unsent draft returns AND busy stays true.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop.open_group("room-1".into(), cx);
                assert!(desktop.groups.screen.busy);
                assert!(desktop.groups.screen.sending);
                assert_eq!(
                    desktop.groups.composer.read(cx).content,
                    "Room1 unsent typing"
                );

                // Out-of-order: room-2's id_2 fails first, then room-1's id_1 succeeds.
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: id_2,
                        room: "room-2".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "offline".into(),
                            pending: None,
                        },
                    },
                    cx,
                );
                assert!(desktop.groups.screen.sending, "room-1 send is still in flight");

                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: id_1,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                            event: sample_sent_event("Room1 Send"),
                        }),
                    },
                    cx,
                );
                assert!(!desktop.groups.screen.sending);
                assert_eq!(
                    desktop.groups.composer.read(cx).content,
                    "Room1 unsent typing"
                );
                assert!(
                    desktop
                        .group_drafts
                        .retained(&GroupRoomKey::new("gw-1", None, "room-1"))
                        .is_empty()
                );
                let r2_retained = desktop
                    .group_drafts
                    .retained(&GroupRoomKey::new("gw-1", None, "room-2"));
                assert_eq!(r2_retained.len(), 1);
                assert_eq!(r2_retained[0].draft.draft.text, "Room2 Send");
            });
        });
    }

    #[gpui::test]
    fn group_discard_handed_back_dispatches_drop_send_and_reopen_stays_empty(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Refused A".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        let send_id = sends[0].1;

        // Type B while A is handed back, then Discard A -> must dispatch GroupWork::DropSend.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop
                    .groups
                    .composer
                    .update(cx, |input, cx| input.restore_draft("New B".into(), cx));
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::HandedBack {
                            message: "Refused".into(),
                            pending: GroupPendingSend {
                                event_id: "ev-hb".into(),
                                text: "Refused A".into(),
                                thread_id: Some("ev-hb".into()),
                                attachments: Vec::new(),
                                attempts: 1,
                                handed_back: true,
                            },
                        }),
                    },
                    cx,
                );
                desktop.discard_failed_group_draft(0, cx);
            });
        });

        let mut dropped = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                gateway,
                work: GroupWork::DropSend { room, event_id },
            } = request
            {
                dropped.push((gateway, room, event_id));
            }
        }
        assert_eq!(dropped, vec![("gw-1".into(), "room-1".into(), "ev-hb".into())]);

        // Reopen with pending: None (after core dropped it) -> nothing comes back.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop.close_group(cx);
                desktop.open_group("room-1".into(), cx);
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                let open_gen = desktop.group_drafts.current_open_gen(&key);
                let read_seq = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen,
                        read_seq,
                        pending: None,
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_closed_retry_error_and_blocked_send_never_duplicate_journaled_send(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
        });

        let pending = GroupPendingSend {
            event_id: "ev-kept".into(),
            text: "Unconfirmed A".into(),
            thread_id: Some("ev-kept".into()),
            attachments: vec![sample_attachment()],
            attempts: 1,
            handed_back: false,
        };

        // 1. Open with journaled pending send -> click Retry -> close room -> Retry errors while
        //    core still holds `pending` -> must NOT duplicate into `retained`.
        window_cx.update(|window, cx| {
            let pending = pending.clone();
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: 0,
                        read_seq: 0,
                        pending: Some(pending),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                desktop.trigger_group_send(window, cx);
            });
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        assert_eq!(sends.len(), 1);
        let retry_id = sends[0].1;
        assert_eq!(sends[0].4.as_deref(), Some("ev-kept"));

        window_cx.update(|_, cx| {
            let pending = pending.clone();
            view.update(cx, |desktop, cx| {
                desktop.close_group(cx);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: retry_id,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "disk busy".into(),
                            pending: Some(pending),
                        },
                    },
                    cx,
                );
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });

        // 2. If a fresh/restored send is blocked by `group_pending_send` in the worker,
        //    desktop surfaces `screen.pending` without duplicating it in `retained`.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.open_group("room-1".into(), cx);
                desktop.groups.screen.state = Some(ready_room_state());
                desktop.groups.screen.attachments = vec![sample_attachment()];
                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("Unconfirmed A".into(), cx)
                });
                desktop.sync_group_composer(cx);
                desktop.trigger_group_send(window, cx);
            });
        });
        window_cx.run_until_parked();
        let fresh_sends = drain_group_sends(&mut rx);
        assert_eq!(fresh_sends.len(), 1);
        let fresh_id = fresh_sends[0].1;
        assert_eq!(fresh_sends[0].4, None);

        window_cx.update(|_, cx| {
            let pending = pending.clone();
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: fresh_id,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::BlockedByPending {
                            message: "An unconfirmed send is still waiting.".into(),
                            pending,
                        },
                    },
                    cx,
                );
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .pending
                        .as_ref()
                        .map(|p| p.event_id.as_str()),
                    Some("ev-kept")
                );
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_failed_replacement_over_handed_back_restores_new_draft_and_keeps_old(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop.groups.screen.attachments = vec![sample_attachment_b()];
            desktop.groups.screen.reply = Some(GroupReplyContext {
                name: "Bob".into(),
                quote: "Context".into(),
                thread_id: Some("thr-b".into()),
            });
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("New draft B".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let sends = drain_group_sends(&mut rx);
        assert_eq!(sends.len(), 1);
        let send_b = sends[0].1;

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: send_b,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Failed {
                            error: "journal write failed".into(),
                            pending: Some(GroupPendingSend {
                                event_id: "event-a".into(),
                                text: "Old refused A".into(),
                                thread_id: Some("event-a".into()),
                                attachments: Vec::new(),
                                attempts: 1,
                                handed_back: true,
                            }),
                        },
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "New draft B");
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment_b()]);
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .reply
                        .as_ref()
                        .and_then(|r| r.thread_id.as_deref()),
                    Some("thr-b")
                );
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);
                assert_eq!(
                    desktop.group_drafts.retained(&key)[0]
                        .journal_event_id
                        .as_deref(),
                    Some("event-a")
                );
            });
        });
    }

    #[gpui::test]
    fn group_open_after_send_and_discard_ignores_stale_opened_snapshot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("In flight A".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        // 1. Send A, reopen room-1 mid-send, confirm A before `Opened` arrives -> stale `Opened`
        //    must NOT enter Retry mode.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let send_a = drain_group_sends(&mut rx)[0].1;

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop.open_group("room-2".into(), cx);
                desktop.open_group("room-1".into(), cx);
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                let stale_open_gen = desktop.group_drafts.current_open_gen(&key);
                let stale_read_seq = desktop.group_drafts.current_read_seq(&key);

                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("Fresh typing".into(), cx)
                });
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: send_a,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                            event: sample_sent_event("In flight A"),
                        }),
                    },
                    cx,
                );
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: stale_open_gen,
                        read_seq: stale_read_seq,
                        pending: Some(GroupPendingSend {
                            event_id: "ev-a".into(),
                            text: "In flight A".into(),
                            thread_id: Some("ev-a".into()),
                            attachments: Vec::new(),
                            attempts: 1,
                            handed_back: false,
                        }),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert!(desktop.groups.screen.pending.is_none());
                assert_eq!(desktop.groups.composer.read(cx).content, "Fresh typing");
                assert!(desktop.group_drafts.retained(&key).is_empty());

                // 2. Open room with a retained handed-back draft, Discard it while `Open` is in
                //    flight -> stale `Opened` must NOT resurrect it.
                let hb = GroupPendingSend {
                    event_id: "ev-hb-race".into(),
                    text: "Refused old".into(),
                    thread_id: Some("ev-hb-race".into()),
                    attachments: Vec::new(),
                    attempts: 1,
                    handed_back: true,
                };
                desktop.open_group("room-1".into(), cx);
                let open_gen_hb = desktop.group_drafts.current_open_gen(&key);
                let read_seq_hb = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: open_gen_hb,
                        read_seq: read_seq_hb,
                        pending: Some(hb.clone()),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.group_drafts.retained(&key).len(), 1);

                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft(String::new(), cx)
                });
                desktop.open_group("room-1".into(), cx);
                let race_open_gen = desktop.group_drafts.current_open_gen(&key);
                let race_read_seq = desktop.group_drafts.current_read_seq(&key);
                desktop.discard_failed_group_draft(0, cx);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: race_open_gen,
                        read_seq: race_read_seq,
                        pending: Some(hb),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_retry_settlement_after_room_switch_preserves_restored_attachment_draft(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
        });

        let pending = GroupPendingSend {
            event_id: "ev-retry-1".into(),
            text: "Unconfirmed retry".into(),
            thread_id: Some("ev-retry-1".into()),
            attachments: vec![sample_attachment()],
            attempts: 1,
            handed_back: false,
        };
        let key = GroupRoomKey::new("gw-1", None, "room-1");

        // Start Retry, switch away and back (`screen.pending` becomes None), restore a stashed
        // attachment-only draft with reply, then settle Retry -> must preserve attachments/reply!
        window_cx.update(|window, cx| {
            let pending = pending.clone();
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: 0,
                        read_seq: 0,
                        pending: Some(pending),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                desktop.group_drafts.stash(
                    &key,
                    CompleteGroupDraft::new(
                        String::new(),
                        vec![sample_attachment_b()],
                        Some(GroupReplyContext {
                            name: "Bob".into(),
                            quote: "Check".into(),
                            thread_id: Some("thr-b".into()),
                        }),
                    ),
                );
                desktop.trigger_group_send(window, cx);
            });
        });
        window_cx.run_until_parked();
        let retry_id = drain_group_sends(&mut rx)[0].1;

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.open_group("room-2".into(), cx);
                desktop.open_group("room-1".into(), cx);
                assert!(desktop.groups.screen.pending.is_none());
                desktop.restore_failed_group_draft(0, Some(window), cx);
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment_b()]);
                assert!(desktop.groups.screen.reply.is_some());

                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: retry_id,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                            event: sample_sent_event("Unconfirmed retry"),
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.screen.attachments, vec![sample_attachment_b()]);
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .reply
                        .as_ref()
                        .and_then(|r| r.thread_id.as_deref()),
                    Some("thr-b")
                );
            });
        });
    }

    #[gpui::test]
    fn group_edited_handed_back_draft_reopen_does_not_duplicate_banner(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop
        });

        let hb = GroupPendingSend {
            event_id: "ev-hb-edit".into(),
            text: "Original refused".into(),
            thread_id: Some("ev-hb-edit".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                desktop.open_group("room-1".into(), cx);
                let g1 = desktop.group_drafts.current_open_gen(&key);
                let r1 = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g1,
                        read_seq: r1,
                        pending: Some(hb.clone()),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "Original refused");

                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("Edited version".into(), cx)
                });
                desktop.open_group("room-2".into(), cx);
                desktop.open_group("room-1".into(), cx);
                let g2 = desktop.group_drafts.current_open_gen(&key);
                let r2 = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g2,
                        read_seq: r2,
                        pending: Some(hb),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "Edited version");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_non_send_write_completion_keeps_busy_and_blocks_send_while_sending(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("First send".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let send_1 = drain_group_sends(&mut rx)[0].1;

        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                assert!(desktop.groups.screen.busy);
                assert!(desktop.groups.screen.sending);

                // Earlier non-send write completions must NOT clear `busy` while `sending` is true.
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Wrote {
                        room: "room-1".into(),
                        result: Ok(()),
                    },
                    cx,
                );
                assert!(desktop.groups.screen.busy);
                assert!(!desktop.can_send_group("Second send"));

                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::ContextSaved {
                        room: "room-1".into(),
                        result: Ok(()),
                    },
                    cx,
                );
                assert!(desktop.groups.screen.busy);
                assert!(!desktop.can_send_group("Second send"));

                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Disbanded {
                        room: "room-1".into(),
                        result: Err("cannot disband".into()),
                    },
                    cx,
                );
                assert!(desktop.groups.screen.busy);
                assert!(!desktop.can_send_group("Second send"));

                // Even if `busy` were false while `sending` is true, `can_send_group` still blocks.
                desktop.groups.screen.busy = false;
                assert!(!desktop.can_send_group("Second send"));
                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("Second send".into(), cx)
                });
                desktop.trigger_group_send(window, cx);
                assert_eq!(desktop.groups.composer.read(cx).content, "Second send");
            });
        });
        window_cx.run_until_parked();
        assert!(
            drain_group_sends(&mut rx).is_empty(),
            "second send must not dispatch while first send is still in flight"
        );

        // Once first send settles, sending clears and `can_send_group` becomes true again.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id: send_1,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                            event: sample_sent_event("First send"),
                        }),
                    },
                    cx,
                );
                assert!(!desktop.groups.screen.busy);
                assert!(!desktop.groups.screen.sending);
                assert!(desktop.can_send_group("Second send"));
            });
        });
    }

    #[gpui::test]
    fn group_cleared_handed_back_draft_dispatches_drop_send_on_leave_and_stays_gone(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop
        });

        let hb = GroupPendingSend {
            event_id: "ev-clear-hb".into(),
            text: "Refused draft".into(),
            thread_id: Some("ev-clear-hb".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                desktop.open_group("room-1".into(), cx);
                let g1 = desktop.group_drafts.current_open_gen(&key);
                let r1 = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g1,
                        read_seq: r1,
                        pending: Some(hb.clone()),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "Refused draft");

                // Clear composer and close room -> must dispatch DropSend for ev-clear-hb.
                desktop.groups.composer.update(cx, |input, cx| {
                    input.restore_draft("   ".into(), cx)
                });
                desktop.close_group(cx);
            });
        });

        let mut drops = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let Request::Group {
                gateway,
                work: GroupWork::DropSend { room, event_id },
            } = request
            {
                drops.push((gateway, room, event_id));
            }
        }
        assert_eq!(
            drops,
            vec![("gw-1".into(), "room-1".into(), "ev-clear-hb".into())]
        );

        // Reopening room does NOT bring back the cleared draft, even on a stale `Opened`.
        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                desktop.open_group("room-1".into(), cx);
                let g2 = desktop.group_drafts.current_open_gen(&key);
                let r2 = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g2,
                        read_seq: r2,
                        pending: Some(hb),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "");
                assert!(desktop.group_drafts.retained(&key).is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_stale_opened_does_not_overwrite_newer_events_and_triggers_fresh_resync(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop.groups.open = Some("room-1".into());
            desktop.groups.screen.state = Some(ready_room_state());
            desktop
                .groups
                .composer
                .update(cx, |input, cx| input.restore_draft("Newer message".into(), cx));
            desktop.sync_group_composer(cx);
            desktop
        });

        // Submit a message, reopen room-1 while the send is in flight, then confirm the send and
        // apply its follow-up `Read` carrying BOTH the older and newer messages.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| desktop.trigger_group_send(window, cx));
        });
        window_cx.run_until_parked();
        let send_id = drain_group_sends(&mut rx)[0].1;

        let mut older_event = sample_sent_event("Older message");
        older_event.seq = 1;
        older_event.event_id = "ev-1".into();
        let mut newer_event = sample_sent_event("Newer message");
        newer_event.seq = 2;
        newer_event.event_id = "ev-2".into();

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                desktop.open_group("room-2".into(), cx);
                desktop.open_group("room-1".into(), cx);
                let stale_open_gen = desktop.group_drafts.current_open_gen(&key);
                let stale_read_seq = desktop.group_drafts.current_read_seq(&key);

                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Sent {
                        send_id,
                        room: "room-1".into(),
                        delivery: GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                            event: newer_event.clone(),
                        }),
                    },
                    cx,
                );
                // Follow-up `Read` triggered by `Sent` lands first with full newer history.
                let follow_read_seq = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Read {
                        room: "room-1".into(),
                        read_seq: follow_read_seq,
                        result: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: vec![older_event.clone(), newer_event.clone()],
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.screen.events.len(), 2);

                // Drain prior requests so we can verify whether rejecting the delayed `Opened`
                // triggers a fresh resynchronization read.
                while rx.try_recv().is_ok() {}

                // Now the delayed `Opened` arrives with ONLY the older event -> must be rejected
                // as a whole, preserving both messages in the transcript AND dispatching a fresh
                // `GroupWork::Read { fresh: true }` resync.
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: stale_open_gen,
                        read_seq: stale_read_seq,
                        pending: None,
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: vec![older_event.clone()],
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(
                    desktop
                        .groups
                        .screen
                        .events
                        .iter()
                        .map(|e| e.text.as_str())
                        .collect::<Vec<_>>(),
                    vec!["Older message", "Newer message"],
                    "stale Opened must never overwrite newer transcript events"
                );
                assert!(desktop.groups.reading, "fresh resync read must now be in flight");
            });
        });

        let mut resyncs = Vec::new();
        while let Ok(req) = rx.try_recv() {
            if let Request::Group {
                work: GroupWork::Read { room, fresh, .. },
                ..
            } = req
            {
                resyncs.push((room, fresh));
            }
        }
        assert_eq!(resyncs, vec![("room-1".into(), true)]);
    }

    #[gpui::test]
    fn group_superseded_opened_after_reopen_keeps_reading_and_skips_apply_read(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop
        });

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                desktop.open_group("room-1".into(), cx);
                let g1 = desktop.group_drafts.current_open_gen(&key);
                let r1 = desktop.group_drafts.current_read_seq(&key);

                // Leave and reopen before Open #1 returns.
                desktop.open_group("room-2".into(), cx);
                desktop.open_group("room-1".into(), cx);
                let g2 = desktop.group_drafts.current_open_gen(&key);
                let r2 = desktop.group_drafts.current_read_seq(&key);

                let mut old_ev = sample_sent_event("Old snapshot");
                old_ev.seq = 1;
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g1,
                        read_seq: r1,
                        pending: None,
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: vec![old_ev],
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert!(
                    desktop.groups.screen.events.is_empty(),
                    "superseded Opened must not apply its read"
                );
                assert!(
                    desktop.groups.reading,
                    "superseded Opened must not clear reading while Open #2 is still in flight"
                );

                let mut new_ev = sample_sent_event("Current snapshot");
                new_ev.seq = 2;
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g2,
                        read_seq: r2,
                        pending: None,
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: vec![new_ev],
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.screen.events.len(), 1);
                assert_eq!(desktop.groups.screen.events[0].text, "Current snapshot");
                assert!(!desktop.groups.reading);
            });
        });
    }

    #[gpui::test]
    fn group_cleared_handed_back_draft_flushes_drop_send_on_quit(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.gateway = Some("gw-1".into());
            desktop.connected = true;
            desktop
        });

        let hb = GroupPendingSend {
            event_id: "ev-quit-hb".into(),
            text: "Refused before quit".into(),
            thread_id: Some("ev-quit-hb".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };

        window_cx.update(|_, cx| {
            view.update(cx, |desktop, cx| {
                let key = GroupRoomKey::new("gw-1", None, "room-1");
                desktop.open_group("room-1".into(), cx);
                let g1 = desktop.group_drafts.current_open_gen(&key);
                let r1 = desktop.group_drafts.current_read_seq(&key);
                desktop.group_received(
                    "gw-1".into(),
                    GroupUpdate::Opened {
                        room: "room-1".into(),
                        open_gen: g1,
                        read_seq: r1,
                        pending: Some(hb),
                        read: Ok(GroupRoomRead {
                            state: ready_room_state(),
                            events: Vec::new(),
                            replaced: true,
                        }),
                    },
                    cx,
                );
                assert_eq!(desktop.groups.composer.read(cx).content, "Refused before quit");

                // Clear composer while staying in the room, then simulate app quit.
                desktop
                    .groups
                    .composer
                    .update(cx, |input, cx| input.restore_draft(String::new(), cx));
                while rx.try_recv().is_ok() {}
                let flush = desktop.flush_open_group_draft_on_quit(cx);
                assert!(flush.is_some(), "quit flush must queue DropSend + Sync barrier");
            });
        });

        let mut saw_drop = false;
        let mut saw_sync_after_drop = false;
        while let Ok(req) = rx.try_recv() {
            match req {
                Request::Group {
                    gateway,
                    work: GroupWork::DropSend { room, event_id },
                } if gateway == "gw-1" && room == "room-1" && event_id == "ev-quit-hb" => {
                    saw_drop = true;
                }
                Request::FlushGroupDrop(done) => {
                    assert!(saw_drop, "FlushGroupDrop barrier must arrive after DropSend");
                    let _ = done.send(());
                    saw_sync_after_drop = true;
                }
                _ => {}
            }
        }
        assert!(saw_drop && saw_sync_after_drop);
    }
}
