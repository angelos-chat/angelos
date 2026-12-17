//! Per-`(gateway_id, profile, room_id)` group-chat draft and recovery store.
//!
//! Lives on `Desktop` outside `GroupsView` and outside sidebar resets so unsent composer drafts,
//! in-flight sends (matched by monotonic `send_id`), and retained failed/stashed drafts survive
//! room switches, closing a room, gateway switches, and reconnects within the current session.
//!
//! Complete `GroupDraft` payloads (text, attachment manifest, and reply/thread context) are
//! stored, swapped, and restored atomically — including attachment-only drafts. Entries in this
//! store are in-memory and session-scoped only; they are cleared on explicit Discard, clearing an
//! active handed-back draft when leaving the room, successful restore-then-send, or removal of
//! the owning room or gateway.
//!
//! Cross-restart durability lives solely in core's on-disk `group-sends.json` journal, which
//! holds at most one entry per `(gateway_id, profile, room_id)`. A subsequent send in the same
//! room overwrites any earlier handed-back journal entry on disk, so an older handed-back draft
//! kept in the recovery banner survives only for the current session. Before sending, desktop
//! checks `group_pending_send` so unconfirmed sends are not duplicated; explicit Discard and
//! clearing an active handed-back draft call core's atomic `group_drop_send_if_matching` so they
//! drop core's journal entry only when the handed-back `event_id` still matches without waiting
//! behind an in-flight network send.
//!
//! Pure and GPUI-free so `portable/` can unit-test the draft state machine and core-journal
//! helpers on any host without macOS or GPUI.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use hermes_core::{
    GroupAttachment, GroupDraft, GroupPendingSend, GroupSendOutcome, HermesClient,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// Uniquely identifies a group room across gateways and profiles, matching core's
/// `(gateway_id, profile, room_id)` send-journal key (`None` = the gateway's home profile).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GroupRoomKey {
    pub gateway_id: String,
    pub profile: Option<String>,
    pub room_id: String,
}

impl GroupRoomKey {
    pub fn new(
        gateway_id: impl Into<String>,
        profile: Option<String>,
        room_id: impl Into<String>,
    ) -> Self {
        let profile = profile
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty());
        Self {
            gateway_id: gateway_id.into(),
            profile,
            room_id: room_id.into(),
        }
    }
}

/// Reply banner metadata kept alongside a draft's `thread_id` so restoring an attached reply
/// preserves both `GroupDraft.thread_id` and the "Replying to …" UI context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupReplyContext {
    pub name: String,
    pub quote: String,
    pub thread_id: Option<String>,
}

/// A complete group-chat composer draft: the exact `GroupDraft` payload (`text`, `thread_id`,
/// `attachments`) plus optional UI reply metadata synchronized with `draft.thread_id`.
#[derive(Clone, Debug, PartialEq)]
pub struct CompleteGroupDraft {
    pub draft: GroupDraft,
    pub reply: Option<GroupReplyContext>,
}

impl CompleteGroupDraft {
    pub fn empty() -> Self {
        Self {
            draft: GroupDraft {
                text: String::new(),
                thread_id: None,
                attachments: Vec::new(),
            },
            reply: None,
        }
    }

    pub fn new(
        text: String,
        attachments: Vec<GroupAttachment>,
        reply: Option<GroupReplyContext>,
    ) -> Self {
        let reply = reply.map(|mut r| {
            r.thread_id = normalize_thread_id(r.thread_id.as_deref());
            r
        });
        let thread_id = reply.as_ref().and_then(|r| r.thread_id.clone());
        Self {
            draft: GroupDraft {
                text,
                thread_id,
                attachments,
            },
            reply,
        }
    }

    pub fn text_only(text: String) -> Self {
        Self::new(text, Vec::new(), None)
    }

    /// Reconstructs a complete draft from core's `GroupPendingSend`, stripping core's synthetic
    /// self-referencing `thread_id == event_id` while preserving real reply thread IDs and any
    /// UI reply metadata from the matching in-flight send.
    pub fn from_pending(
        pending: &GroupPendingSend,
        reply_hint: Option<GroupReplyContext>,
    ) -> Self {
        let thread_id = pending_reply_thread_id(pending);
        let reply = match reply_hint {
            Some(mut r)
                if normalize_thread_id(r.thread_id.as_deref()) == thread_id =>
            {
                r.thread_id = thread_id.clone();
                Some(r)
            }
            _ => thread_id.as_ref().map(|tid| GroupReplyContext {
                name: String::new(),
                quote: String::new(),
                thread_id: Some(tid.clone()),
            }),
        };
        Self {
            draft: GroupDraft {
                text: pending.text.clone(),
                thread_id,
                attachments: pending.attachments.clone(),
            },
            reply,
        }
    }

    /// True only when both text (after `trim()`) and attachments are empty.
    /// Attachment-only drafts count as non-empty drafts.
    pub fn is_empty(&self) -> bool {
        self.draft.text.trim().is_empty() && self.draft.attachments.is_empty()
    }

    /// Whether two drafts carry the same send payload (text, attachments, and reply thread).
    pub fn same_payload(&self, other: &Self) -> bool {
        self.draft.text == other.draft.text
            && same_attachments(&self.draft.attachments, &other.draft.attachments)
            && normalize_thread_id(self.draft.thread_id.as_deref())
                == normalize_thread_id(other.draft.thread_id.as_deref())
    }

    /// Whether this draft's payload matches a core `GroupPendingSend`.
    pub fn matches_pending(&self, pending: &GroupPendingSend) -> bool {
        self.draft.text == pending.text
            && same_attachments(&self.draft.attachments, &pending.attachments)
            && normalize_thread_id(self.draft.thread_id.as_deref())
                == pending_reply_thread_id(pending)
    }
}

/// Normalizes a thread ID by trimming whitespace and turning empty strings into `None`.
pub fn normalize_thread_id(thread_id: Option<&str>) -> Option<String> {
    thread_id
        .map(str::trim)
        .filter(|tid| !tid.is_empty())
        .map(str::to_owned)
}

/// Extracts a real reply `thread_id` from `GroupPendingSend`, ignoring core's default
/// `thread_id == event_id` used for top-level messages.
pub fn pending_reply_thread_id(pending: &GroupPendingSend) -> Option<String> {
    normalize_thread_id(pending.thread_id.as_deref())
        .filter(|tid| tid.as_str() != pending.event_id)
}

fn same_attachment(a: &GroupAttachment, b: &GroupAttachment) -> bool {
    a.attachment_id == b.attachment_id
        && a.kind == b.kind
        && a.name == b.name
        && a.mime == b.mime
        && a.size.unwrap_or(0) == b.size.unwrap_or(0)
}

fn same_attachments(a: &[GroupAttachment], b: &[GroupAttachment]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_attachment(x, y))
}

/// Why a draft is held in a room's recovery banner instead of the live composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedDraftKind {
    /// A submitted message whose send returned an error (or was handed back) while newer
    /// composer content existed or the room was not open on the active gateway.
    Failed,
    /// Newer composer content set aside to avoid overwriting it when restoring another draft
    /// or surfacing an unconfirmed pending send.
    Stashed,
}

/// One unsent or set-aside complete group draft held until explicitly restored or discarded.
#[derive(Clone, Debug, PartialEq)]
pub struct RetainedDraft {
    pub draft: CompleteGroupDraft,
    pub kind: RetainedDraftKind,
    /// `true` when this draft came from core's handed-back journal (`group-sends.json`), so
    /// explicit Discard must also call core's `group_drop_send`.
    pub handed_back: bool,
    /// Core's `event_id` when `handed_back` is `true`, used to deduplicate on room reopen.
    pub journal_event_id: Option<String>,
}

/// Result of explicitly discarding a retained draft from a room's recovery banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscardOutcome {
    pub removed: bool,
    /// Core's handed-back `event_id` to drop via `group_drop_send` (only when core's journal
    /// still holds this exact handed-back `event_id`), or `None` when the discarded draft was
    /// not backed by core's journal.
    pub drop_event_id: Option<String>,
}

/// Result of restoring a retained draft into the live composer.
#[derive(Clone, Debug, PartialEq)]
pub struct RestoreOutcome {
    pub draft: CompleteGroupDraft,
    /// Core's handed-back `event_id` to drop when the user cleared an active handed-back draft
    /// from the composer before restoring a different draft.
    pub drop_event_id: Option<String>,
}

/// State restored immediately when opening a group room (`Desktop::open_group`).
#[derive(Clone, Debug, PartialEq)]
pub struct OpenRoomState {
    /// Unsent composer draft saved when the user previously left this room, if any.
    pub composer_draft: Option<CompleteGroupDraft>,
    /// Whether one or more sends are currently in flight for this room.
    pub has_in_flight: bool,
    /// Monotonic per-room generation stamped onto `GroupWork::Open` so stale `Opened` snapshots
    /// from before a newer open or send transition are ignored as a whole.
    pub open_gen: u64,
    /// Monotonic per-room read sequence stamped onto `GroupWork::Open` to coordinate `Opened` and
    /// `Read` delivery order per room.
    pub read_seq: u64,
}

/// Decision for whether an arriving `GroupUpdate::Opened` or `GroupUpdate::Read` should be
/// applied to the room screen, ignored as stale, or rejected with a fresh resynchronization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupReadDecision {
    /// Fresh result: apply it to the UI. `still_reading` is true while a newer read/open for the
    /// current open screen is still in flight.
    Apply { still_reading: bool },
    /// Stale or superseded result: reject it as a whole (do not touch composer, pending state,
    /// transcript, or `read_error`), leaving `reading = still_reading`.
    Reject { still_reading: bool },
    /// Stale or out-of-order result whose `group_read` ran against core for the current open
    /// screen (so core's cursor may have moved, or a delta arrived before any baseline history)
    /// while no newer `fresh: true` read is already in flight: reject it as a whole and dispatch
    /// `GroupWork::Read { room, fresh: true }` immediately.
    RejectAndResync,
}

/// UI action after core's `GroupUpdate::Opened` reports any journaled `GroupPendingSend`.
#[derive(Clone, Debug, PartialEq)]
pub enum RoomOpenedEffect {
    KeepComposer,
    RestoreComposer(CompleteGroupDraft),
    ShowPending {
        pending: GroupPendingSend,
        composer: CompleteGroupDraft,
    },
}

/// Snapshot of the currently open room's composer when a `GroupUpdate::Sent` arrives.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenComposerSnapshot {
    pub composer: CompleteGroupDraft,
    /// `true` when `screen.pending` is currently `Some(_)` (so `screen.attachments` and
    /// `screen.reply` display the locked pending retry rather than independently authored content).
    pub has_pending: bool,
}

/// Result of a background `GroupWork::Send`, produced after checking core's `group_pending_send`.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupSendDelivery {
    /// Core's `group_send` returned `Sent`, `HandedBack`, or `Kept`.
    Outcome(GroupSendOutcome),
    /// Pre-send `group_pending_send` found an unconfirmed send already journaled in core;
    /// `group_send` was NOT called so no duplicate or silently overridden draft was sent.
    BlockedByPending {
        message: String,
        pending: GroupPendingSend,
    },
    /// Explicit Retry was skipped because core's journal no longer held that `event_id`;
    /// `group_send` was NOT called so core could not mint a new `event_id` and post twice.
    RetryAlreadySettled {
        message: String,
        pending: Option<GroupPendingSend>,
    },
    /// `group_send` (or request dispatch) failed; `pending` is `group_pending_send` observed
    /// afterward so desktop knows whether core still journals the send.
    Failed {
        error: String,
        pending: Option<GroupPendingSend>,
    },
}

/// UI action returned by `GroupDraftStore::finish_send`.
#[derive(Clone, Debug, PartialEq)]
pub struct SendFinishEffect {
    /// Whether another send is still in flight for the same room.
    pub still_in_flight: bool,
    /// Whether the send may have posted to the gateway (for `stop_cover` handling).
    pub may_have_posted: bool,
    pub ui: SendFinishUi,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SendFinishUi {
    /// Room is closed, on another gateway, or the `send_id` belonged to a forgotten room/gateway.
    Background,
    /// Authoritative receipt confirmed the send.
    Confirmed {
        /// `true` when this send was retrying a locked `screen.pending` (so its locked attachments
        /// and reply should be cleared); `false` for normal sends whose attachments/reply were
        /// already moved out at submit time.
        clear_pending_composer: bool,
    },
    /// Restore `draft` atomically into the currently empty composer.
    RestoreComposer {
        draft: CompleteGroupDraft,
        clear_pending: bool,
        error: Option<String>,
        send_hint: Option<String>,
    },
    /// Keep the user's newer composer content untouched (any failed/handed-back draft is in
    /// `retained`).
    KeepComposer {
        clear_pending: bool,
        clear_locked_pending_meta: bool,
        error: Option<String>,
        send_hint: Option<String>,
    },
    /// Surface core's unconfirmed journaled send in Retry mode (`screen.pending = Some(pending)`).
    ShowPending {
        pending: GroupPendingSend,
        composer: CompleteGroupDraft,
        error: Option<String>,
        send_hint: Option<String>,
    },
}

/// Decision made by inspecting `group_pending_send` before calling `group_send`.
#[derive(Clone, Debug, PartialEq)]
pub enum PreSendDecision {
    Proceed,
    BlockedByJournaled {
        pending: GroupPendingSend,
        message: String,
    },
    RetryAlreadySettled {
        pending: Option<GroupPendingSend>,
        message: String,
    },
}

/// Pure pre-send check against core's `group_pending_send` journal snapshot.
pub fn pre_send_journal_decision(
    retry_event_id: Option<&str>,
    journaled: Option<GroupPendingSend>,
) -> PreSendDecision {
    match (retry_event_id, journaled) {
        // Explicit Retry: proceed only if core still journals the exact same unconfirmed event_id.
        (Some(expected_id), Some(pending))
            if !pending.handed_back && pending.event_id == expected_id =>
        {
            PreSendDecision::Proceed
        }
        (Some(_), Some(pending)) if !pending.handed_back => PreSendDecision::BlockedByJournaled {
            pending,
            message: "Another unconfirmed send is waiting. Retry it before sending another \
                      message."
                .into(),
        },
        (Some(_), other) => PreSendDecision::RetryAlreadySettled {
            pending: other,
            message: "That unconfirmed send is no longer pending. Refresh the group chat to \
                      check whether it posted."
                .into(),
        },
        // Normal or restored-draft send: refuse to call `group_send` while core still journals
        // an unconfirmed (non-handed-back) send, preventing silent overrides or duplicate sends.
        (None, Some(pending)) if !pending.handed_back => PreSendDecision::BlockedByJournaled {
            pending,
            message: "An unconfirmed send is still waiting. Retry it before sending another \
                      message."
                .into(),
        },
        // No unconfirmed send in core (None or handed_back == true where nothing was admitted).
        (None, None) | (None, Some(_)) => PreSendDecision::Proceed,
    }
}

/// Abstraction over core's local group-send journal calls so both production (`HermesClient`)
/// and `portable/` unit tests share the exact pre-send guard and id-matched drop-send path.
pub trait GroupSendJournal {
    fn pending_send(&self, key: &GroupRoomKey) -> Option<GroupPendingSend>;
    fn drop_send(&self, key: &GroupRoomKey) -> Result<bool, String>;

    /// Atomically drops the room's handed-back journal entry only when its `event_id` matches
    /// `expected_event_id`. `HermesClient` overrides this with core's atomic
    /// `group_drop_send_if_matching`.
    fn drop_send_if_matching(
        &self,
        key: &GroupRoomKey,
        expected_event_id: &str,
    ) -> Result<bool, String> {
        match self.pending_send(key) {
            Some(pending) if pending.handed_back && pending.event_id == expected_event_id => {
                self.drop_send(key)
            }
            _ => Ok(false),
        }
    }
}

impl GroupSendJournal for HermesClient {
    fn pending_send(&self, key: &GroupRoomKey) -> Option<GroupPendingSend> {
        self.group_pending_send(
            key.gateway_id.clone(),
            key.profile.clone(),
            key.room_id.clone(),
        )
    }

    fn drop_send(&self, key: &GroupRoomKey) -> Result<bool, String> {
        self.group_drop_send(
            key.gateway_id.clone(),
            key.profile.clone(),
            key.room_id.clone(),
        )
        .map_err(|error| error.to_string())
    }

    fn drop_send_if_matching(
        &self,
        key: &GroupRoomKey,
        expected_event_id: &str,
    ) -> Result<bool, String> {
        self.group_drop_send_if_matching(
            key.gateway_id.clone(),
            key.profile.clone(),
            key.room_id.clone(),
            expected_event_id.to_owned(),
        )
        .map_err(|error| error.to_string())
    }
}

/// Drops core's handed-back journal entry for `key` ONLY when core's current handed-back entry
/// still matches `expected_event_id`.
///
/// Backed by core's atomic `group_drop_send_if_matching` (serialized inside core's journal lock),
/// so Discard and cleared-draft cleanup can run immediately without waiting behind a stuck network
/// send.
pub fn drop_send_matching(
    journal: &impl GroupSendJournal,
    key: &GroupRoomKey,
    expected_event_id: &str,
) -> Result<bool, String> {
    journal.drop_send_if_matching(key, expected_event_id)
}

/// Per-room async lock map serializing overlapping `Send` (or `Open`/`Read`) operations for the
/// same room without blocking other rooms or the gateway worker loop.
#[derive(Clone, Default)]
pub struct GroupJournalLocks {
    rooms: HashMap<GroupRoomKey, Arc<Mutex<()>>>,
}

impl GroupJournalLocks {
    /// Immediately acquires the room's lock when uncontended, or returns the shared mutex to
    /// await inside a spawned task when another send or drop for the same room is active.
    pub fn try_acquire(&mut self, key: &GroupRoomKey) -> Result<OwnedMutexGuard<()>, Arc<Mutex<()>>> {
        let lock = self
            .rooms
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        lock.clone().try_lock_owned().map_err(|_| lock)
    }

    /// Drops lock entries for a removed gateway so long-lived sessions do not retain stale keys.
    pub fn forget_gateway(&mut self, gateway_id: &str) {
        self.rooms.retain(|key, _| key.gateway_id != gateway_id);
    }
}

/// Lock handoff from the gateway worker loop into a spawned `groups::perform` task.
pub enum RoomJournalAccess {
    /// Already locked synchronously in the worker loop before spawning (preserves FIFO ordering
    /// against subsequent `DropSend` or `Send` requests for the same room).
    Held(OwnedMutexGuard<()>),
    /// Contended: the spawned task awaits the per-room lock before touching core's journal.
    Wait(Arc<Mutex<()>>),
}

impl RoomJournalAccess {
    pub async fn acquire(self) -> OwnedMutexGuard<()> {
        match self {
            Self::Held(guard) => guard,
            Self::Wait(lock) => lock.lock_owned().await,
        }
    }
}

/// Guards a group send with `journal.pending_send(key)` before invoking `send_fn`, and re-checks
/// `journal.pending_send(key)` after any `Err` so desktop knows whether core journaled the send.
pub async fn send_with_journal_check<F, Fut>(
    journal: &impl GroupSendJournal,
    key: &GroupRoomKey,
    retry_event_id: Option<&str>,
    send_fn: F,
) -> GroupSendDelivery
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<GroupSendOutcome, String>>,
{
    let before = journal.pending_send(key);
    match pre_send_journal_decision(retry_event_id, before) {
        PreSendDecision::Proceed => match send_fn().await {
            Ok(outcome) => GroupSendDelivery::Outcome(outcome),
            Err(error) => GroupSendDelivery::Failed {
                error,
                pending: journal.pending_send(key),
            },
        },
        PreSendDecision::BlockedByJournaled { pending, message } => {
            GroupSendDelivery::BlockedByPending { message, pending }
        }
        PreSendDecision::RetryAlreadySettled { pending, message } => {
            GroupSendDelivery::RetryAlreadySettled { message, pending }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct InFlightSend {
    key: GroupRoomKey,
    draft: CompleteGroupDraft,
    retry_event_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct SavedComposerDraft {
    draft: CompleteGroupDraft,
    handed_back_event_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RoomReadState {
    latest_open_seq: u64,
    latest_read_seq: u64,
    applied_read_seq: u64,
    /// Active in-flight `Open`/`Read` sequence numbers mapped to `is_fresh`.
    in_flight: HashMap<u64, bool>,
}

/// Session-scoped group draft store keyed by `(gateway_id, profile, room_id)`.
#[derive(Clone, Debug, Default)]
pub struct GroupDraftStore {
    next_send_id: u64,
    /// Active background sends indexed by monotonic `send_id` (never FIFO).
    in_flight: HashMap<u64, InFlightSend>,
    /// Per-room retained failed/stashed drafts awaiting explicit Restore or Discard.
    retained: HashMap<GroupRoomKey, Vec<RetainedDraft>>,
    /// Per-room unsent composer drafts saved on room switch, close, gateway switch, or reconnect.
    composer_drafts: HashMap<GroupRoomKey, SavedComposerDraft>,
    /// Tracks a handed-back core `event_id` while that draft occupies a room's active composer,
    /// so editing/reopening does not duplicate it, clearing + leaving drops core's journal entry,
    /// and swapping it back out via Restore preserves Discard's `group_drop_send`.
    active_handed_back: HashMap<GroupRoomKey, String>,
    /// Per-room monotonic generation bumped on `open_room`, `begin_send`, and `finish_send` so
    /// stale `GroupUpdate::Opened` results are rejected as a whole.
    open_gen: HashMap<GroupRoomKey, u64>,
    /// Per-room open/read sequencing so superseded `Opened`/`Read` results cannot replace newer
    /// transcript history or prematurely clear `reading`.
    reads: HashMap<GroupRoomKey, RoomReadState>,
    /// Handed-back `event_id`s explicitly discarded or cleared by the user during this session so
    /// an earlier `Open` or `Failed` snapshot cannot resurrect them.
    dropped_handed_back: HashMap<GroupRoomKey, HashSet<String>>,
}

impl GroupDraftStore {
    /// Registers a submitted group draft as in flight and returns its unique monotonic `send_id`.
    pub fn begin_send(
        &mut self,
        key: GroupRoomKey,
        draft: CompleteGroupDraft,
        retry_event_id: Option<String>,
    ) -> u64 {
        self.next_send_id = self.next_send_id.wrapping_add(1).max(1);
        let send_id = self.next_send_id;
        // Submitting replaces/consumes any handed-back draft that was in the active composer.
        self.active_handed_back.remove(&key);
        self.bump_open_gen(&key);
        self.in_flight.insert(
            send_id,
            InFlightSend {
                key,
                draft,
                retry_event_id,
            },
        );
        send_id
    }

    /// Whether at least one send is currently in flight for `key`.
    pub fn has_in_flight(&self, key: &GroupRoomKey) -> bool {
        self.in_flight.values().any(|entry| &entry.key == key)
    }

    /// Current per-room open generation (matches the latest `open_room` / send transition).
    pub fn current_open_gen(&self, key: &GroupRoomKey) -> u64 {
        self.open_gen.get(key).copied().unwrap_or(0)
    }

    /// Current per-room read sequence (matches the latest `open_room` / `begin_read`).
    #[allow(dead_code)]
    pub fn current_read_seq(&self, key: &GroupRoomKey) -> u64 {
        self.reads
            .get(key)
            .map(|r| r.latest_read_seq)
            .unwrap_or(0)
    }

    /// Registers a `GroupWork::Read` for `key` and returns its monotonic `read_seq`.
    pub fn begin_read(&mut self, key: &GroupRoomKey, fresh: bool) -> u64 {
        let state = self.reads.entry(key.clone()).or_default();
        let next = state.latest_read_seq.wrapping_add(1).max(1);
        state.latest_read_seq = next;
        state.in_flight.insert(next, fresh);
        next
    }

    /// Removes an in-flight read/open sequence when dispatching the worker request failed.
    pub fn cancel_read(&mut self, key: &GroupRoomKey, read_seq: u64) -> bool {
        let Some(state) = self.reads.get_mut(key) else {
            return false;
        };
        state.in_flight.remove(&read_seq);
        state
            .in_flight
            .keys()
            .any(|&seq| seq >= state.latest_open_seq)
    }

    /// Evaluates freshness for an entire `GroupUpdate::Opened` result (both its pending-send
    /// snapshot and its transcript read) against `open_gen` and per-room read ordering.
    pub fn decide_opened(
        &mut self,
        key: &GroupRoomKey,
        open_gen: u64,
        read_seq: u64,
        read_ok: bool,
    ) -> GroupReadDecision {
        let current_open_gen = self.current_open_gen(key);
        let state = self.reads.entry(key.clone()).or_default();
        state.in_flight.remove(&read_seq);
        let still_reading = state
            .in_flight
            .keys()
            .any(|&seq| seq >= state.latest_open_seq);
        let has_newer_fresh = state
            .in_flight
            .iter()
            .any(|(&seq, &is_fresh)| seq > read_seq && is_fresh);
        let seq_advances =
            read_seq > state.applied_read_seq || (read_seq == 0 && state.applied_read_seq == 0);
        if read_seq >= state.latest_open_seq && open_gen == current_open_gen && seq_advances {
            if read_ok {
                state.applied_read_seq = read_seq;
            }
            GroupReadDecision::Apply { still_reading }
        } else if read_seq >= state.latest_open_seq && read_ok && !has_newer_fresh {
            GroupReadDecision::RejectAndResync
        } else {
            GroupReadDecision::Reject { still_reading }
        }
    }

    /// Evaluates freshness and baseline ordering for a `GroupUpdate::Read` result.
    pub fn decide_read(
        &mut self,
        key: &GroupRoomKey,
        read_seq: u64,
        result_ok: bool,
        replaced: bool,
    ) -> GroupReadDecision {
        let state = self.reads.entry(key.clone()).or_default();
        state.in_flight.remove(&read_seq);
        let still_reading = state
            .in_flight
            .keys()
            .any(|&seq| seq >= state.latest_open_seq);
        let has_newer_fresh = state
            .in_flight
            .iter()
            .any(|(&seq, &is_fresh)| seq > read_seq && is_fresh);
        if read_seq < state.latest_open_seq {
            return GroupReadDecision::Reject { still_reading };
        }
        let seq_advances =
            read_seq > state.applied_read_seq || (read_seq == 0 && state.applied_read_seq == 0);
        if !seq_advances {
            return if result_ok && !has_newer_fresh {
                GroupReadDecision::RejectAndResync
            } else {
                GroupReadDecision::Reject { still_reading }
            };
        }
        // An incremental delta (`replaced == false`) arriving before any baseline history was
        // applied for this open screen (e.g. a Send follow-up Read arriving ahead of Open) would
        // drop earlier messages if applied directly: request a fresh full read instead.
        if result_ok && !replaced && state.applied_read_seq == 0 && state.latest_open_seq > 0 {
            return if has_newer_fresh {
                GroupReadDecision::Reject { still_reading }
            } else {
                GroupReadDecision::RejectAndResync
            };
        }
        if result_ok {
            state.applied_read_seq = read_seq;
        }
        GroupReadDecision::Apply { still_reading }
    }

    /// Saves the active composer draft when leaving a room (room switch, close, gateway switch,
    /// or reconnect). Empty drafts clear any previously saved composer draft for `key`, and if
    /// the user cleared an active handed-back draft, returns its `event_id` so the caller drops
    /// that matching journal entry in core.
    pub fn save_composer_draft(
        &mut self,
        key: &GroupRoomKey,
        draft: CompleteGroupDraft,
    ) -> Option<String> {
        let handed_back_event_id = self.active_handed_back.remove(key);
        if draft.is_empty() {
            self.composer_drafts.remove(key);
            if let Some(event_id) = handed_back_event_id {
                self.record_dropped_handed_back(key, event_id.clone());
                return Some(event_id);
            }
            None
        } else {
            self.composer_drafts.insert(
                key.clone(),
                SavedComposerDraft {
                    draft,
                    handed_back_event_id,
                },
            );
            None
        }
    }

    /// Returns the saved composer draft (without taking it) for inspection in tests.
    #[cfg(test)]
    pub fn saved_composer_draft(&self, key: &GroupRoomKey) -> Option<&CompleteGroupDraft> {
        self.composer_drafts.get(key).map(|saved| &saved.draft)
    }

    /// Called synchronously when opening `key`: restores any saved composer draft into the room's
    /// active composer, reports whether a send is still in flight, and advances `open_gen` and
    /// `read_seq`.
    pub fn open_room(&mut self, key: &GroupRoomKey) -> OpenRoomState {
        let open_gen = self.bump_open_gen(key);
        let read_seq = {
            let state = self.reads.entry(key.clone()).or_default();
            let next = state.latest_read_seq.wrapping_add(1).max(1);
            state.latest_read_seq = next;
            state.latest_open_seq = next;
            state.applied_read_seq = 0;
            state.in_flight.insert(next, true);
            next
        };
        let composer_draft = self.composer_drafts.remove(key).map(|saved| {
            if let Some(event_id) = saved.handed_back_event_id {
                self.active_handed_back.insert(key.clone(), event_id);
            }
            saved.draft
        });
        OpenRoomState {
            composer_draft,
            has_in_flight: self.has_in_flight(key),
            open_gen,
            read_seq,
        }
    }

    /// Reconciles core's `GroupUpdate::Opened { open_gen, pending }` with the open room's current
    /// composer and retained drafts without overwriting newer composer content, resurrecting
    /// discarded/settled entries, or duplicating edited handed-back drafts.
    pub fn on_room_opened(
        &mut self,
        key: &GroupRoomKey,
        open_gen: u64,
        pending: Option<GroupPendingSend>,
        current_composer: &CompleteGroupDraft,
    ) -> RoomOpenedEffect {
        // While a send for this room is in flight, or if a newer open / send transition ran after
        // this `Open` was issued, this snapshot is stale and must not alter recovery state.
        if self.has_in_flight(key) || open_gen != self.current_open_gen(key) {
            return RoomOpenedEffect::KeepComposer;
        }
        let Some(pending) = pending else {
            return RoomOpenedEffect::KeepComposer;
        };
        if pending.handed_back {
            if self.is_dropped_handed_back(key, &pending.event_id) {
                return RoomOpenedEffect::KeepComposer;
            }
            if let Some(entries) = self.retained.get_mut(key)
                && let Some(existing) = entries.iter_mut().find(|entry| {
                    entry.journal_event_id.as_deref() == Some(pending.event_id.as_str())
                        || entry.draft.matches_pending(&pending)
                })
            {
                existing.handed_back = true;
                existing.journal_event_id = Some(pending.event_id);
                return RoomOpenedEffect::KeepComposer;
            }
            if self.active_handed_back.get(key).map(String::as_str)
                == Some(pending.event_id.as_str())
                || current_composer.matches_pending(&pending)
            {
                self.active_handed_back
                    .insert(key.clone(), pending.event_id);
                return RoomOpenedEffect::KeepComposer;
            }
            let draft = CompleteGroupDraft::from_pending(&pending, None);
            if draft.is_empty() {
                return RoomOpenedEffect::KeepComposer;
            }
            if current_composer.is_empty() {
                self.active_handed_back
                    .insert(key.clone(), pending.event_id);
                RoomOpenedEffect::RestoreComposer(draft)
            } else {
                self.push_retained(
                    key,
                    draft,
                    RetainedDraftKind::Failed,
                    true,
                    Some(pending.event_id),
                );
                RoomOpenedEffect::KeepComposer
            }
        } else {
            self.remove_failed_matching_pending(key, &pending);
            let handed_back_event_id = self.active_handed_back.remove(key);
            if !current_composer.is_empty() && !current_composer.matches_pending(&pending) {
                let handed_back = handed_back_event_id.is_some();
                self.push_retained(
                    key,
                    current_composer.clone(),
                    RetainedDraftKind::Stashed,
                    handed_back,
                    handed_back_event_id,
                );
            }
            let composer = CompleteGroupDraft::from_pending(&pending, None);
            RoomOpenedEffect::ShowPending { pending, composer }
        }
    }

    /// Sets aside a non-empty composer draft under `key` as `Stashed` (for example, when text was
    /// edited while retrying a locked unconfirmed `pending` send).
    pub fn stash(&mut self, key: &GroupRoomKey, draft: CompleteGroupDraft) {
        if !draft.is_empty() {
            self.push_retained(key, draft, RetainedDraftKind::Stashed, false, None);
        }
    }

    /// Matches a completed background send strictly by `send_id` and updates recovery state.
    pub fn finish_send(
        &mut self,
        send_id: u64,
        key_hint: GroupRoomKey,
        delivery: GroupSendDelivery,
        open_composer: Option<&OpenComposerSnapshot>,
    ) -> SendFinishEffect {
        let Some(in_flight) = self.in_flight.remove(&send_id) else {
            return SendFinishEffect {
                still_in_flight: self.has_in_flight(&key_hint),
                may_have_posted: false,
                ui: SendFinishUi::Background,
            };
        };
        let key = in_flight.key;
        self.bump_open_gen(&key);
        let still_in_flight = self.has_in_flight(&key);
        let was_retry = in_flight.retry_event_id.is_some();
        let submitted_draft = in_flight.draft;
        let reply_hint = submitted_draft.reply.clone();

        match delivery {
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent { .. }) => SendFinishEffect {
                still_in_flight,
                may_have_posted: true,
                ui: if let Some(snap) = open_composer {
                    SendFinishUi::Confirmed {
                        clear_pending_composer: was_retry && snap.has_pending,
                    }
                } else {
                    SendFinishUi::Background
                },
            },
            GroupSendDelivery::Outcome(GroupSendOutcome::HandedBack { message, pending }) => {
                let submitted_matches_pending = submitted_draft.matches_pending(&pending);
                if !was_retry && !submitted_draft.is_empty() && !submitted_matches_pending {
                    self.push_retained(
                        &key,
                        submitted_draft,
                        RetainedDraftKind::Stashed,
                        false,
                        None,
                    );
                }
                self.finish_handed_back_inner(
                    &key,
                    pending,
                    if submitted_matches_pending {
                        reply_hint
                    } else {
                        None
                    },
                    still_in_flight,
                    None,
                    Some(message),
                    open_composer,
                )
            }
            GroupSendDelivery::Outcome(GroupSendOutcome::Kept { message, pending }) => {
                self.finish_kept_inner(
                    &key,
                    pending,
                    submitted_draft,
                    reply_hint,
                    still_in_flight,
                    true,
                    None,
                    Some(message),
                    open_composer,
                )
            }
            GroupSendDelivery::BlockedByPending { message, pending } => self.finish_kept_inner(
                &key,
                pending,
                submitted_draft,
                reply_hint,
                still_in_flight,
                false,
                None,
                Some(message),
                open_composer,
            ),
            GroupSendDelivery::RetryAlreadySettled { message, pending } => {
                let pending = pending
                    .filter(|p| !p.handed_back || !self.is_dropped_handed_back(&key, &p.event_id));
                match pending {
                    Some(p) if !p.handed_back => self.finish_kept_inner(
                        &key,
                        p,
                        submitted_draft,
                        reply_hint,
                        still_in_flight,
                        false,
                        None,
                        Some(message),
                        open_composer,
                    ),
                    Some(p) => {
                        let submitted_matches_pending = submitted_draft.matches_pending(&p);
                        self.finish_handed_back_inner(
                            &key,
                            p,
                            if submitted_matches_pending {
                                reply_hint
                            } else {
                                None
                            },
                            still_in_flight,
                            None,
                            Some(message),
                            open_composer,
                        )
                    }
                    None => SendFinishEffect {
                        still_in_flight,
                        may_have_posted: false,
                        ui: if let Some(snap) = open_composer {
                            SendFinishUi::KeepComposer {
                                clear_pending: true,
                                clear_locked_pending_meta: snap.has_pending,
                                error: None,
                                send_hint: Some(message),
                            }
                        } else {
                            SendFinishUi::Background
                        },
                    },
                }
            }
            GroupSendDelivery::Failed { error, pending } => {
                let pending = pending
                    .filter(|p| !p.handed_back || !self.is_dropped_handed_back(&key, &p.event_id));
                match pending {
                    Some(p) if !p.handed_back => {
                        // Core still holds an unconfirmed journal entry: core owns recovery for `p`
                        // so desktop must NOT push a duplicate Failed draft into `retained`.
                        self.finish_kept_inner(
                            &key,
                            p,
                            submitted_draft,
                            reply_hint,
                            still_in_flight,
                            true,
                            Some(error),
                            None,
                            open_composer,
                        )
                    }
                    Some(p) => {
                        let submitted_matches_pending = submitted_draft.matches_pending(&p);
                        if !was_retry && !submitted_draft.is_empty() && !submitted_matches_pending {
                            // Core still holds an older handed-back entry `p` because this send
                            // failed before overwriting `group-sends.json` (for example, a journal
                            // write I/O error). Preserve the newly submitted draft first, then
                            // reconcile `p` into `retained` unless it is already tracked.
                            let effect = self.finish_unjournaled_failure(
                                &key,
                                submitted_draft,
                                still_in_flight,
                                error,
                                open_composer,
                            );
                            let restored_into_composer =
                                matches!(effect.ui, SendFinishUi::RestoreComposer { .. });
                            self.reconcile_background_handed_back(
                                &key,
                                p,
                                open_composer,
                                restored_into_composer,
                            );
                            effect
                        } else {
                            self.finish_handed_back_inner(
                                &key,
                                p,
                                if submitted_matches_pending {
                                    reply_hint
                                } else {
                                    None
                                },
                                still_in_flight,
                                Some(error),
                                None,
                                open_composer,
                            )
                        }
                    }
                    None => {
                        if was_retry {
                            // Core no longer journals this retry: do not create a duplicate
                            // retained draft that could be sent again under a fresh event_id.
                            return SendFinishEffect {
                                still_in_flight,
                                may_have_posted: false,
                                ui: if let Some(snap) = open_composer {
                                    SendFinishUi::KeepComposer {
                                        clear_pending: true,
                                        clear_locked_pending_meta: snap.has_pending,
                                        error: Some(error),
                                        send_hint: None,
                                    }
                                } else {
                                    SendFinishUi::Background
                                },
                            };
                        }
                        self.finish_unjournaled_failure(
                            &key,
                            submitted_draft,
                            still_in_flight,
                            error,
                            open_composer,
                        )
                    }
                }
            }
        }
    }

    /// Restores the retained complete draft at `index` for `key`.
    ///
    /// - If `current_composer` is empty (after `trim()` on text and checking attachments) or
    ///   identical in payload to the restored draft, removes the entry and returns it. If the
    ///   user cleared an active handed-back draft before restoring a different one, returns its
    ///   `drop_event_id` so the caller drops it from core's journal.
    /// - If `current_composer` has different non-empty content, atomically swaps the complete
    ///   composer draft (text, attachments, reply/thread) into the same slot as `Stashed` so
    ///   neither draft is lost and attachments/reply contexts are never mixed.
    pub fn restore(
        &mut self,
        key: &GroupRoomKey,
        index: usize,
        current_composer: CompleteGroupDraft,
    ) -> Option<RestoreOutcome> {
        let entries = self.retained.get_mut(key)?;
        if index >= entries.len() {
            return None;
        }
        let restored = entries.remove(index);
        let current_handed_back = self.active_handed_back.remove(key);
        let mut drop_event_id = None;

        if let Some(event_id) = restored.journal_event_id.clone() {
            self.active_handed_back.insert(key.clone(), event_id);
        }

        if !current_composer.is_empty() && !current_composer.same_payload(&restored.draft) {
            if let Some(existing) = entries
                .iter_mut()
                .find(|entry| entry.draft.same_payload(&current_composer))
            {
                if existing.journal_event_id.is_none()
                    && let Some(event_id) = current_handed_back
                {
                    existing.handed_back = true;
                    existing.journal_event_id = Some(event_id);
                }
            } else {
                let handed_back = current_handed_back.is_some();
                entries.insert(
                    index,
                    RetainedDraft {
                        draft: current_composer,
                        kind: RetainedDraftKind::Stashed,
                        handed_back,
                        journal_event_id: current_handed_back,
                    },
                );
            }
        } else if current_composer.is_empty() {
            if let Some(event_id) = current_handed_back
                && restored.journal_event_id.as_deref() != Some(event_id.as_str())
            {
                drop_event_id = Some(event_id);
            }
        } else if restored.journal_event_id.is_none()
            && let Some(event_id) = current_handed_back
        {
            self.active_handed_back.insert(key.clone(), event_id);
        }

        if entries.is_empty() {
            self.retained.remove(key);
        }
        if let Some(ref event_id) = drop_event_id {
            self.record_dropped_handed_back(key, event_id.clone());
        }
        Some(RestoreOutcome {
            draft: restored.draft,
            drop_event_id,
        })
    }

    /// Explicitly discards the retained draft at `index` for `key`.
    pub fn discard(&mut self, key: &GroupRoomKey, index: usize) -> DiscardOutcome {
        let Some(entries) = self.retained.get_mut(key) else {
            return DiscardOutcome {
                removed: false,
                drop_event_id: None,
            };
        };
        if index >= entries.len() {
            return DiscardOutcome {
                removed: false,
                drop_event_id: None,
            };
        }
        let removed = entries.remove(index);
        if entries.is_empty() {
            self.retained.remove(key);
        }
        let drop_event_id = removed.journal_event_id;
        if let Some(ref event_id) = drop_event_id {
            if self.active_handed_back.get(key).map(String::as_str) == Some(event_id.as_str()) {
                self.active_handed_back.remove(key);
            }
            self.record_dropped_handed_back(key, event_id.clone());
        }
        DiscardOutcome {
            removed: true,
            drop_event_id,
        }
    }

    /// Returns the retained drafts currently waiting for `key`.
    pub fn retained(&self, key: &GroupRoomKey) -> &[RetainedDraft] {
        self.retained.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Drops all state for a disbanded/removed room.
    pub fn forget_room(&mut self, key: &GroupRoomKey) {
        self.in_flight.retain(|_, entry| &entry.key != key);
        self.retained.remove(key);
        self.composer_drafts.remove(key);
        self.active_handed_back.remove(key);
        self.open_gen.remove(key);
        self.reads.remove(key);
        self.dropped_handed_back.remove(key);
    }

    /// Keeps state only for gateways still present in the registry, clearing removed gateways.
    pub fn keep_gateways<'a>(&mut self, gateways: impl IntoIterator<Item = &'a str>) {
        let keep: HashSet<&str> = gateways.into_iter().collect();
        self.in_flight
            .retain(|_, entry| keep.contains(entry.key.gateway_id.as_str()));
        self.retained
            .retain(|key, _| keep.contains(key.gateway_id.as_str()));
        self.composer_drafts
            .retain(|key, _| keep.contains(key.gateway_id.as_str()));
        self.active_handed_back
            .retain(|key, _| keep.contains(key.gateway_id.as_str()));
        self.open_gen
            .retain(|key, _| keep.contains(key.gateway_id.as_str()));
        self.reads
            .retain(|key, _| keep.contains(key.gateway_id.as_str()));
        self.dropped_handed_back
            .retain(|key, _| keep.contains(key.gateway_id.as_str()));
    }

    fn bump_open_gen(&mut self, key: &GroupRoomKey) -> u64 {
        let generation = self.open_gen.entry(key.clone()).or_insert(0);
        *generation = generation.wrapping_add(1).max(1);
        *generation
    }

    fn record_dropped_handed_back(&mut self, key: &GroupRoomKey, event_id: String) {
        self.dropped_handed_back
            .entry(key.clone())
            .or_default()
            .insert(event_id);
    }

    fn is_dropped_handed_back(&self, key: &GroupRoomKey, event_id: &str) -> bool {
        self.dropped_handed_back
            .get(key)
            .is_some_and(|ids| ids.contains(event_id))
    }

    fn remove_retained_by_event_id(&mut self, key: &GroupRoomKey, event_id: &str) {
        if let Some(entries) = self.retained.get_mut(key) {
            entries.retain(|entry| entry.journal_event_id.as_deref() != Some(event_id));
            if entries.is_empty() {
                self.retained.remove(key);
            }
        }
    }

    /// Reconciles an older handed-back core journal entry `pending` into `retained` without
    /// overwriting the composer or duplicating entries already tracked in the composer, saved
    /// composer draft, or `retained`.
    fn reconcile_background_handed_back(
        &mut self,
        key: &GroupRoomKey,
        pending: GroupPendingSend,
        open_composer: Option<&OpenComposerSnapshot>,
        restored_into_composer: bool,
    ) {
        if self.is_dropped_handed_back(key, &pending.event_id) {
            return;
        }
        let draft = CompleteGroupDraft::from_pending(&pending, None);
        if draft.is_empty() {
            return;
        }
        if let Some(entries) = self.retained.get_mut(key)
            && let Some(existing) = entries.iter_mut().find(|entry| {
                entry.journal_event_id.as_deref() == Some(pending.event_id.as_str())
                    || entry.draft.matches_pending(&pending)
            })
        {
            existing.handed_back = true;
            existing.journal_event_id = Some(pending.event_id);
            return;
        }
        if let Some(snap) = open_composer {
            if !restored_into_composer {
                let user_draft = authored_composer_draft(snap);
                if self.active_handed_back.get(key).map(String::as_str)
                    == Some(pending.event_id.as_str())
                    || user_draft.matches_pending(&pending)
                {
                    self.active_handed_back
                        .insert(key.clone(), pending.event_id);
                    return;
                }
            }
        } else if let Some(saved) = self.composer_drafts.get_mut(key)
            && (saved.handed_back_event_id.as_deref() == Some(pending.event_id.as_str())
                || saved.draft.matches_pending(&pending))
        {
            saved.handed_back_event_id = Some(pending.event_id);
            return;
        }
        self.push_retained(
            key,
            draft,
            RetainedDraftKind::Failed,
            true,
            Some(pending.event_id),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_handed_back_inner(
        &mut self,
        key: &GroupRoomKey,
        pending: GroupPendingSend,
        reply_hint: Option<GroupReplyContext>,
        still_in_flight: bool,
        error: Option<String>,
        send_hint: Option<String>,
        open_composer: Option<&OpenComposerSnapshot>,
    ) -> SendFinishEffect {
        let handed = CompleteGroupDraft::from_pending(&pending, reply_hint);
        let event_id = pending.event_id;
        let Some(snap) = open_composer else {
            self.push_retained(key, handed, RetainedDraftKind::Failed, true, Some(event_id));
            return SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::Background,
            };
        };
        let user_draft = authored_composer_draft(snap);
        if handed.is_empty() {
            return SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::KeepComposer {
                    clear_pending: true,
                    clear_locked_pending_meta: snap.has_pending,
                    error,
                    send_hint,
                },
            };
        }
        if user_draft.is_empty() {
            self.remove_retained_by_event_id(key, &event_id);
            self.active_handed_back.insert(key.clone(), event_id);
            SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::RestoreComposer {
                    draft: handed,
                    clear_pending: true,
                    error,
                    send_hint,
                },
            }
        } else if self.active_handed_back.get(key).map(String::as_str)
            == Some(event_id.as_str())
            || user_draft.same_payload(&handed)
        {
            self.remove_retained_by_event_id(key, &event_id);
            self.active_handed_back.insert(key.clone(), event_id);
            SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::KeepComposer {
                    clear_pending: true,
                    clear_locked_pending_meta: snap.has_pending,
                    error,
                    send_hint,
                },
            }
        } else {
            self.push_retained(key, handed, RetainedDraftKind::Failed, true, Some(event_id));
            SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::KeepComposer {
                    clear_pending: true,
                    clear_locked_pending_meta: snap.has_pending,
                    error,
                    send_hint,
                },
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_kept_inner(
        &mut self,
        key: &GroupRoomKey,
        pending: GroupPendingSend,
        submitted_draft: CompleteGroupDraft,
        reply_hint: Option<GroupReplyContext>,
        still_in_flight: bool,
        may_have_posted: bool,
        error: Option<String>,
        send_hint: Option<String>,
        open_composer: Option<&OpenComposerSnapshot>,
    ) -> SendFinishEffect {
        self.remove_failed_matching_pending(key, &pending);
        let submitted_matches_pending = submitted_draft.matches_pending(&pending);
        if !submitted_draft.is_empty() && !submitted_matches_pending {
            // Submitted draft differed from core's journaled pending send (for example, pre-send
            // check blocked B because unconfirmed A was still in core's journal): keep B safe!
            self.push_retained(
                key,
                submitted_draft,
                RetainedDraftKind::Stashed,
                false,
                None,
            );
        }
        let Some(snap) = open_composer else {
            return SendFinishEffect {
                still_in_flight,
                may_have_posted,
                ui: SendFinishUi::Background,
            };
        };
        let user_draft = authored_composer_draft(snap);
        let handed_back_event_id = self.active_handed_back.remove(key);
        if !user_draft.is_empty() && !user_draft.matches_pending(&pending) {
            let handed_back = handed_back_event_id.is_some();
            self.push_retained(
                key,
                user_draft,
                RetainedDraftKind::Stashed,
                handed_back,
                handed_back_event_id,
            );
        }
        let composer = CompleteGroupDraft::from_pending(
            &pending,
            if submitted_matches_pending {
                reply_hint
            } else {
                None
            },
        );
        SendFinishEffect {
            still_in_flight,
            may_have_posted,
            ui: SendFinishUi::ShowPending {
                pending,
                composer,
                error,
                send_hint,
            },
        }
    }

    fn finish_unjournaled_failure(
        &mut self,
        key: &GroupRoomKey,
        failed_draft: CompleteGroupDraft,
        still_in_flight: bool,
        error: String,
        open_composer: Option<&OpenComposerSnapshot>,
    ) -> SendFinishEffect {
        if failed_draft.is_empty() {
            return SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: if open_composer.is_some() {
                    SendFinishUi::KeepComposer {
                        clear_pending: false,
                        clear_locked_pending_meta: false,
                        error: Some(error),
                        send_hint: None,
                    }
                } else {
                    SendFinishUi::Background
                },
            };
        }
        let Some(snap) = open_composer else {
            self.push_retained(key, failed_draft, RetainedDraftKind::Failed, false, None);
            return SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::Background,
            };
        };
        let user_draft = authored_composer_draft(snap);
        if user_draft.is_empty() {
            // Replacing the empty composer with an unjournaled failed draft supersedes any
            // previously active handed-back draft that was cleared before this failure arrived.
            self.active_handed_back.remove(key);
            SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::RestoreComposer {
                    draft: failed_draft,
                    clear_pending: false,
                    error: Some(error),
                    send_hint: None,
                },
            }
        } else if user_draft.same_payload(&failed_draft) {
            SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::KeepComposer {
                    clear_pending: false,
                    clear_locked_pending_meta: false,
                    error: Some(error),
                    send_hint: None,
                },
            }
        } else {
            self.push_retained(key, failed_draft, RetainedDraftKind::Failed, false, None);
            SendFinishEffect {
                still_in_flight,
                may_have_posted: false,
                ui: SendFinishUi::KeepComposer {
                    clear_pending: false,
                    clear_locked_pending_meta: false,
                    error: Some(error),
                    send_hint: None,
                },
            }
        }
    }

    fn remove_failed_matching_pending(&mut self, key: &GroupRoomKey, pending: &GroupPendingSend) {
        if let Some(entries) = self.retained.get_mut(key) {
            entries.retain(|entry| {
                !(entry.kind == RetainedDraftKind::Failed
                    && (entry.journal_event_id.as_deref() == Some(pending.event_id.as_str())
                        || entry.draft.matches_pending(pending)))
            });
            if entries.is_empty() {
                self.retained.remove(key);
            }
        }
    }

    fn push_retained(
        &mut self,
        key: &GroupRoomKey,
        draft: CompleteGroupDraft,
        kind: RetainedDraftKind,
        handed_back: bool,
        journal_event_id: Option<String>,
    ) {
        if draft.is_empty() {
            return;
        }
        let entries = self.retained.entry(key.clone()).or_default();
        if let Some(existing) = entries.iter_mut().find(|entry| {
            journal_event_id
                .as_deref()
                .is_some_and(|id| entry.journal_event_id.as_deref() == Some(id))
                || entry.draft.same_payload(&draft)
        }) {
            if kind == RetainedDraftKind::Failed {
                existing.kind = RetainedDraftKind::Failed;
            }
            if handed_back {
                existing.handed_back = true;
            }
            if journal_event_id.is_some() {
                existing.journal_event_id = journal_event_id;
            }
            if existing.draft.reply.is_none() && draft.reply.is_some() {
                existing.draft.reply = draft.reply;
            }
            return;
        }
        entries.push(RetainedDraft {
            draft,
            kind,
            handed_back,
            journal_event_id,
        });
    }
}

fn authored_composer_draft(snap: &OpenComposerSnapshot) -> CompleteGroupDraft {
    if snap.has_pending {
        CompleteGroupDraft::text_only(snap.composer.draft.text.clone())
    } else {
        snap.composer.clone()
    }
}

/// Compact single-line preview of text for the composer banner.
pub fn preview(text: &str) -> String {
    const MAX_CHARS: usize = 80;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let prefix: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Compact single-line preview of a complete retained draft (reply, text, and attachments).
pub fn preview_draft(draft: &CompleteGroupDraft) -> String {
    let mut parts = Vec::new();
    if let Some(reply) = &draft.reply {
        if !reply.name.trim().is_empty() {
            parts.push(format!("Reply to {}", reply.name.trim()));
        } else if reply.thread_id.is_some() {
            parts.push("Reply".into());
        }
    } else if draft.draft.thread_id.is_some() {
        parts.push("Reply".into());
    }
    if !draft.draft.text.trim().is_empty() {
        parts.push(preview(&draft.draft.text));
    }
    if let Some(first) = draft.draft.attachments.first() {
        let name = if first.name.trim().is_empty() {
            "attachment"
        } else {
            first.name.trim()
        };
        if draft.draft.attachments.len() == 1 {
            parts.push(format!("[{name}]"));
        } else {
            parts.push(format!(
                "[{name} +{} more]",
                draft.draft.attachments.len() - 1
            ));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use hermes_core::{GroupEvent, GroupEventRole, MultiGatewayManager};

    use super::*;

    fn key(gw: &str, room: &str) -> GroupRoomKey {
        GroupRoomKey::new(gw, None, room)
    }

    fn key_profile(gw: &str, profile: &str, room: &str) -> GroupRoomKey {
        GroupRoomKey::new(gw, Some(profile.into()), room)
    }

    fn attachment(id: &str, name: &str) -> GroupAttachment {
        GroupAttachment {
            attachment_id: id.into(),
            kind: "image".into(),
            name: name.into(),
            mime: "image/png".into(),
            size: Some(256),
        }
    }

    fn reply(name: &str, quote: &str, thread_id: &str) -> GroupReplyContext {
        GroupReplyContext {
            name: name.into(),
            quote: quote.into(),
            thread_id: Some(thread_id.into()),
        }
    }

    fn open_empty() -> OpenComposerSnapshot {
        OpenComposerSnapshot {
            composer: CompleteGroupDraft::empty(),
            has_pending: false,
        }
    }

    fn open_with(draft: CompleteGroupDraft) -> OpenComposerSnapshot {
        OpenComposerSnapshot {
            composer: draft,
            has_pending: false,
        }
    }

    fn sample_event(text: &str) -> GroupEvent {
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

    #[derive(Default)]
    struct FakeJournal {
        entries: RefCell<HashMap<GroupRoomKey, GroupPendingSend>>,
        drops: RefCell<Vec<GroupRoomKey>>,
    }

    impl FakeJournal {
        fn insert(&self, key: GroupRoomKey, pending: GroupPendingSend) {
            self.entries.borrow_mut().insert(key, pending);
        }
    }

    impl GroupSendJournal for FakeJournal {
        fn pending_send(&self, key: &GroupRoomKey) -> Option<GroupPendingSend> {
            self.entries.borrow().get(key).cloned()
        }

        fn drop_send(&self, key: &GroupRoomKey) -> Result<bool, String> {
            self.drops.borrow_mut().push(key.clone());
            let mut map = self.entries.borrow_mut();
            if map.get(key).is_some_and(|p| p.handed_back) {
                map.remove(key);
                Ok(true)
            } else {
                Ok(false)
            }
        }
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hermes-group-drafts-test-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn failure_reconnect_return_restore_preserves_complete_draft_and_composer() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let draft_a = CompleteGroupDraft::new(
            "Draft A".into(),
            vec![attachment("a1", "arch.png")],
            Some(reply("Alice", "Original", "thr-1")),
        );
        let draft_b = CompleteGroupDraft::new(
            "Draft B".into(),
            vec![attachment("b1", "notes.pdf")],
            None,
        );

        let send_a = store.begin_send(k.clone(), draft_a.clone(), None);
        // A fails while B is in the composer.
        let effect = store.finish_send(
            send_a,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "connection reset".into(),
                pending: None,
            },
            Some(&open_with(draft_b.clone())),
        );
        assert!(matches!(effect.ui, SendFinishUi::KeepComposer { .. }));
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].draft, draft_a);

        // Reconnect: open room saves B and GroupsView resets, but GroupDraftStore lives outside.
        store.save_composer_draft(&k, draft_b.clone());

        // Return to the room after reconnect: B comes back in composer, A stays in recovery banner.
        let opened = store.open_room(&k);
        assert_eq!(opened.composer_draft, Some(draft_b.clone()));
        assert!(!opened.has_in_flight);
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].draft, draft_a);

        // Restore swaps COMPLETE drafts A and B without mixing attachments or reply context.
        let restored = store.restore(&k, 0, draft_b.clone()).unwrap();
        assert_eq!(restored.drop_event_id, None);
        assert_eq!(restored.draft, draft_a);
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].kind, RetainedDraftKind::Stashed);
        assert_eq!(store.retained(&k)[0].draft, draft_b);

        // Successful restore-then-send clears A while leaving stashed B recoverable.
        let resend_a = store.begin_send(k.clone(), restored.draft, None);
        let sent = store.finish_send(
            resend_a,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Draft A"),
            }),
            Some(&open_empty()),
        );
        assert!(matches!(
            sent.ui,
            SendFinishUi::Confirmed {
                clear_pending_composer: false
            }
        ));
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].draft, draft_b);
    }

    #[test]
    fn failure_gateway_switch_return_restore_isolates_gateways_and_profiles() {
        let mut store = GroupDraftStore::default();
        let gw1_room = key("gw-1", "room-1");
        let gw2_room = key("gw-2", "room-1");
        let gw1_profile_room = key_profile("gw-1", "work", "room-1");

        let draft_a = CompleteGroupDraft::new(
            "GW1 draft".into(),
            vec![attachment("att-gw1", "spec.png")],
            Some(reply("Bob", "Check", "thr-gw1")),
        );

        // Submit A on gw-1, immediately switch to gw-2 before failure arrives.
        let send_id = store.begin_send(gw1_room.clone(), draft_a.clone(), None);
        store.save_composer_draft(&gw1_room, CompleteGroupDraft::text_only("GW1 typing".into()));

        // While viewing gw-2, gw-1's send fails (`open_composer = None`).
        let effect = store.finish_send(
            send_id,
            gw1_room.clone(),
            GroupSendDelivery::Failed {
                error: "offline".into(),
                pending: None,
            },
            None,
        );
        assert_eq!(effect.ui, SendFinishUi::Background);

        // gw-2's same room_id and gw-1's other profile see zero leakage.
        assert!(store.retained(&gw2_room).is_empty());
        assert!(store.retained(&gw1_profile_room).is_empty());
        assert_eq!(store.retained(&gw1_room).len(), 1);

        // Switch back to gw-1 and return to room-1 -> restore A completely.
        let opened = store.open_room(&gw1_room);
        assert_eq!(
            opened.composer_draft,
            Some(CompleteGroupDraft::text_only("GW1 typing".into()))
        );
        let restored = store
            .restore(&gw1_room, 0, opened.composer_draft.unwrap())
            .unwrap();
        assert_eq!(restored.draft, draft_a);

        // Removing gw-2 does not touch gw-1; removing gw-1 clears gw-1.
        store.keep_gateways(["gw-1"]);
        assert_eq!(store.retained(&gw1_room).len(), 1);
        store.keep_gateways(["gw-2"]);
        assert!(store.retained(&gw1_room).is_empty());
        assert!(store.saved_composer_draft(&gw1_room).is_none());
    }

    #[test]
    fn attachment_only_failure_after_closing_room_is_retained_and_restored() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let att_only = CompleteGroupDraft::new(
            "   ".into(),
            vec![attachment("att-1", "diagram.png")],
            None,
        );
        assert!(!att_only.is_empty(), "attachment-only draft must count as a draft");

        let send_id = store.begin_send(k.clone(), att_only.clone(), None);
        // Room is closed while send is in flight, then journal write fails (`pending: None`).
        let effect = store.finish_send(
            send_id,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "disk full".into(),
                pending: None,
            },
            None,
        );
        assert_eq!(effect.ui, SendFinishUi::Background);
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].draft, att_only);
        assert_eq!(preview_draft(&store.retained(&k)[0].draft), "[diagram.png]");

        // Reopen room and restore the attachment-only draft.
        let opened = store.open_room(&k);
        assert_eq!(opened.composer_draft, None);
        let restored = store.restore(&k, 0, CompleteGroupDraft::empty()).unwrap();
        assert_eq!(
            restored.draft.draft.attachments,
            vec![attachment("att-1", "diagram.png")]
        );
        assert!(store.retained(&k).is_empty());
    }

    #[test]
    fn restoring_attached_reply_swaps_complete_drafts_without_mixing() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");

        let draft_a = CompleteGroupDraft::new(
            "@alice Attached spec".into(),
            vec![attachment("att-a", "spec.pdf")],
            Some(reply("Alice", "Send the spec", "thread-a")),
        );
        let draft_b = CompleteGroupDraft::new(
            "@bob Quick follow-up".into(),
            vec![attachment("att-b", "shot.png")],
            Some(reply("Bob", "Screenshot?", "thread-b")),
        );

        let send_a = store.begin_send(k.clone(), draft_a.clone(), None);
        let effect = store.finish_send(
            send_a,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "timeout".into(),
                pending: None,
            },
            Some(&open_with(draft_b.clone())),
        );
        assert!(matches!(effect.ui, SendFinishUi::KeepComposer { .. }));
        assert_eq!(
            preview_draft(&store.retained(&k)[0].draft),
            "Reply to Alice · @alice Attached spec · [spec.pdf]"
        );

        // Restore A while B (with its own attachment and reply) occupies the composer.
        let restored_a = store.restore(&k, 0, draft_b.clone()).unwrap().draft;
        assert_eq!(restored_a.draft.text, "@alice Attached spec");
        assert_eq!(restored_a.draft.attachments, vec![attachment("att-a", "spec.pdf")]);
        assert_eq!(restored_a.draft.thread_id.as_deref(), Some("thread-a"));
        assert_eq!(restored_a.reply, Some(reply("Alice", "Send the spec", "thread-a")));

        // B is intact in the retained slot with B's own attachment and reply — never mixed with A.
        assert_eq!(store.retained(&k).len(), 1);
        let stashed_b = &store.retained(&k)[0];
        assert_eq!(stashed_b.kind, RetainedDraftKind::Stashed);
        assert_eq!(stashed_b.draft, draft_b);

        // Swap back to B: A returns intact, B returns intact.
        let restored_b = store.restore(&k, 0, restored_a.clone()).unwrap().draft;
        assert_eq!(restored_b, draft_b);
        assert_eq!(store.retained(&k)[0].draft, restored_a);
    }

    #[test]
    fn concurrent_sends_after_fast_room_switch_matched_by_send_id_not_fifo() {
        let mut store = GroupDraftStore::default();
        let room1 = key("gw-1", "room-1");
        let room2 = key("gw-1", "room-2");

        // Two sends in flight in room-1, plus a send in room-2 after a fast room switch.
        let draft_a = CompleteGroupDraft::new(
            "First A".into(),
            vec![attachment("a", "a.png")],
            Some(reply("Alice", "q1", "t1")),
        );
        let draft_b = CompleteGroupDraft::new(
            "Second B".into(),
            vec![attachment("b", "b.png")],
            None,
        );
        let draft_c = CompleteGroupDraft::text_only("Room 2 C".into());

        let id_a = store.begin_send(room1.clone(), draft_a.clone(), None);
        let id_b = store.begin_send(room1.clone(), draft_b.clone(), None);
        let id_c = store.begin_send(room2.clone(), draft_c.clone(), None);
        assert_ne!(id_a, id_b);
        assert_ne!(id_b, id_c);

        // Reopening room-1 reports has_in_flight == true so the UI keeps busy/sending active.
        assert!(store.open_room(&room1).has_in_flight);

        // Out-of-order completion: B succeeds FIRST while A is still in flight!
        let b_done = store.finish_send(
            id_b,
            room1.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Second B"),
            }),
            Some(&open_empty()),
        );
        assert!(b_done.still_in_flight, "A is still in flight");
        assert!(matches!(b_done.ui, SendFinishUi::Confirmed { .. }));
        assert!(store.retained(&room1).is_empty());

        // Room-2 C fails while user is on room-1.
        let c_done = store.finish_send(
            id_c,
            room2.clone(),
            GroupSendDelivery::Failed {
                error: "offline".into(),
                pending: None,
            },
            None,
        );
        assert!(!c_done.still_in_flight);
        assert_eq!(store.retained(&room2).len(), 1);
        assert_eq!(store.retained(&room2)[0].draft, draft_c);

        // Now A fails SECOND: send_id matching must restore A (NOT B which already succeeded!).
        let a_done = store.finish_send(
            id_a,
            room1.clone(),
            GroupSendDelivery::Failed {
                error: "journal error".into(),
                pending: None,
            },
            Some(&open_empty()),
        );
        assert!(!a_done.still_in_flight);
        assert_eq!(
            a_done.ui,
            SendFinishUi::RestoreComposer {
                draft: draft_a,
                clear_pending: false,
                error: Some("journal error".into()),
                send_hint: None,
            }
        );
    }

    #[test]
    fn switching_rooms_keeps_complete_composer_draft_per_room() {
        let mut store = GroupDraftStore::default();
        let r1 = key("gw-1", "room-1");
        let r2 = key("gw-1", "room-2");

        let d1 = CompleteGroupDraft::new(
            "Typing in room 1".into(),
            vec![attachment("f1", "one.txt")],
            Some(reply("Alice", "hello", "t1")),
        );
        let d2 = CompleteGroupDraft::text_only("Typing in room 2".into());

        // Leave room-1 for room-2.
        store.save_composer_draft(&r1, d1.clone());
        assert_eq!(store.open_room(&r2).composer_draft, None);

        // Leave room-2 for room-1.
        store.save_composer_draft(&r2, d2.clone());
        assert_eq!(store.open_room(&r1).composer_draft, Some(d1));

        // Return to room-2.
        store.save_composer_draft(&r1, CompleteGroupDraft::text_only("   \n\t ".into()));
        assert_eq!(store.saved_composer_draft(&r1), None, "whitespace-only clears saved draft");
        assert_eq!(store.open_room(&r2).composer_draft, Some(d2));
    }

    #[test]
    fn discard_handed_back_calls_group_drop_send_and_nothing_returns_on_reopen() {
        let dir = unique_temp_dir("drop-send");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);

        let k = key("gw-1", "room-1");
        // Seed core's real group-sends.json with a handed-back entry (exact core format).
        let journal_key = serde_json::json!(["gw-1", "", "room-1"]).to_string();
        let journal_json = serde_json::json!({
            "version": 1,
            "sends": {
                journal_key: {
                    "event_id": "ev-hb-1",
                    "text": "Refused draft A",
                    "thread_id": "thr-hb",
                    "attachments": [
                        {"attachment_id": "att-1", "kind": "image", "name": "a.png", "mime": "image/png", "size": 256}
                    ],
                    "attempts": 1,
                    "handed_back": true
                }
            }
        });
        std::fs::write(
            dir.join("group-sends.json"),
            serde_json::to_vec_pretty(&journal_json).unwrap(),
        )
        .unwrap();

        let pending = client.pending_send(&k).expect("core has handed-back entry");
        assert!(pending.handed_back);

        let mut store = GroupDraftStore::default();
        let draft_a = CompleteGroupDraft::from_pending(&pending, None);
        let send_id = store.begin_send(k.clone(), draft_a, None);
        let composer_b = CompleteGroupDraft::text_only("Newer B".into());

        let effect = store.finish_send(
            send_id,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::HandedBack {
                message: "Refused".into(),
                pending,
            }),
            Some(&open_with(composer_b.clone())),
        );
        assert!(matches!(effect.ui, SendFinishUi::KeepComposer { .. }));
        assert_eq!(store.retained(&k).len(), 1);
        assert!(store.retained(&k)[0].handed_back);

        // Explicit Discard removes it from retained AND returns the exact event_id to drop in core.
        let outcome = store.discard(&k, 0);
        assert_eq!(
            outcome,
            DiscardOutcome {
                removed: true,
                drop_event_id: Some("ev-hb-1".into()),
            }
        );
        assert!(
            drop_send_matching(
                client.as_ref(),
                &k,
                outcome.drop_event_id.as_deref().unwrap()
            )
            .unwrap(),
            "core dropped matching handed-back send"
        );

        // Reopen room: core's group_pending_send is now None, retained is empty -> nothing comes back.
        let open_state = store.open_room(&k);
        let reopened_pending = client.pending_send(&k);
        assert!(reopened_pending.is_none());
        let effect = store.on_room_opened(
            &k,
            open_state.open_gen,
            reopened_pending,
            &CompleteGroupDraft::empty(),
        );
        assert_eq!(effect, RoomOpenedEffect::KeepComposer);
        assert!(store.retained(&k).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_duplicate_send_when_core_still_holds_journaled_send() {
        let dir = unique_temp_dir("pending-guard");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);

        let k = key("gw-1", "room-1");
        let journal_key = serde_json::json!(["gw-1", "", "room-1"]).to_string();
        let journal_json = serde_json::json!({
            "version": 1,
            "sends": {
                journal_key: {
                    "event_id": "ev-kept-1",
                    "text": "Unconfirmed A",
                    "thread_id": "ev-kept-1",
                    "attachments": [],
                    "attempts": 1,
                    "handed_back": false
                }
            }
        });
        std::fs::write(
            dir.join("group-sends.json"),
            serde_json::to_vec_pretty(&journal_json).unwrap(),
        )
        .unwrap();

        let pending = client.pending_send(&k).expect("core journals unconfirmed A");
        assert!(!pending.handed_back);

        // 1. Closed-room Retry failure while core still journals A must NOT add a duplicate to retained.
        let mut store = GroupDraftStore::default();
        let draft_a = CompleteGroupDraft::from_pending(&pending, None);
        let retry_id = store.begin_send(k.clone(), draft_a.clone(), Some(pending.event_id.clone()));
        let closed_err = store.finish_send(
            retry_id,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "disk busy".into(),
                pending: client.pending_send(&k),
            },
            None,
        );
        assert_eq!(closed_err.ui, SendFinishUi::Background);
        assert!(
            store.retained(&k).is_empty(),
            "closed-room retry error must defer to core's journal without duplicating in retained"
        );

        // 2. Attempting to resend a restored/fresh draft while core still journals unconfirmed A
        //    checks group_pending_send first and NEVER invokes group_send.
        let send_calls = Cell::new(0usize);
        let delivery = send_with_journal_check(client.as_ref(), &k, None, || {
            send_calls.set(send_calls.get() + 1);
            async {
                Ok(GroupSendOutcome::Sent {
                    event: sample_event("duplicate"),
                })
            }
        })
        .await;
        assert_eq!(send_calls.get(), 0, "group_send must NOT be called while core journals A");
        assert!(matches!(delivery, GroupSendDelivery::BlockedByPending { .. }));

        // Handling that delivery for an open room surfaces Retry for A without duplicating A.
        let fresh_id = store.begin_send(k.clone(), draft_a, None);
        let effect = store.finish_send(fresh_id, k.clone(), delivery, Some(&open_empty()));
        assert!(matches!(effect.ui, SendFinishUi::ShowPending { .. }));
        assert!(store.retained(&k).is_empty());

        // 3. Explicit Retry when core already cleared the journal must ALSO skip group_send so
        //    core cannot mint a fresh event_id and post twice.
        let empty_journal = FakeJournal::default();
        let retry_calls = Cell::new(0usize);
        let settled = send_with_journal_check(&empty_journal, &k, Some("ev-kept-1"), || {
            retry_calls.set(retry_calls.get() + 1);
            async {
                Ok(GroupSendOutcome::Sent {
                    event: sample_event("duplicate"),
                })
            }
        })
        .await;
        assert_eq!(retry_calls.get(), 0, "already-settled Retry must NOT call group_send");
        assert!(matches!(
            settled,
            GroupSendDelivery::RetryAlreadySettled { pending: None, .. }
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn blocked_fresh_draft_b_is_stashed_while_core_pending_a_surfaces() {
        let journal = FakeJournal::default();
        let k = key("gw-1", "room-1");
        let pending_a = GroupPendingSend {
            event_id: "ev-a".into(),
            text: "Unconfirmed A".into(),
            thread_id: Some("ev-a".into()),
            attachments: vec![attachment("a1", "a.png")],
            attempts: 1,
            handed_back: false,
        };
        journal.insert(k.clone(), pending_a.clone());

        let draft_b = CompleteGroupDraft::new(
            "Different B".into(),
            vec![attachment("b1", "b.png")],
            Some(reply("Bob", "q", "thr-b")),
        );

        let mut store = GroupDraftStore::default();
        let send_b = store.begin_send(k.clone(), draft_b.clone(), None);
        let delivery = send_with_journal_check(&journal, &k, None, || async {
            panic!("group_send must not run while pending_a is journaled");
        })
        .await;

        let effect = store.finish_send(send_b, k.clone(), delivery, Some(&open_empty()));
        assert!(matches!(
            effect.ui,
            SendFinishUi::ShowPending { ref pending, .. } if pending.event_id == "ev-a"
        ));
        // B must be preserved intact in retained instead of being silently dropped.
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].kind, RetainedDraftKind::Stashed);
        assert_eq!(store.retained(&k)[0].draft, draft_b);
    }

    #[test]
    fn consistent_trim_emptiness_checks_and_utf8_preview() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");

        // Whitespace-only without attachments is empty everywhere.
        let blank = CompleteGroupDraft::text_only("   \n\t  ".into());
        assert!(blank.is_empty());

        // Opened with pending send must not stash whitespace-only composer text.
        let pending = GroupPendingSend {
            event_id: "ev-1".into(),
            text: "Pending A".into(),
            thread_id: Some("ev-1".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: false,
        };
        let open_state = store.open_room(&k);
        let opened = store.on_room_opened(&k, open_state.open_gen, Some(pending), &blank);
        assert!(matches!(opened, RoomOpenedEffect::ShowPending { .. }));
        assert!(store.retained(&k).is_empty(), "whitespace-only composer must never be stashed");

        // Whitespace-only composer on failure restores failed draft directly.
        let draft_a = CompleteGroupDraft::text_only("Message A".into());
        let id = store.begin_send(k.clone(), draft_a.clone(), None);
        let effect = store.finish_send(
            id,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "offline".into(),
                pending: None,
            },
            Some(&open_with(blank.clone())),
        );
        assert_eq!(
            effect.ui,
            SendFinishUi::RestoreComposer {
                draft: draft_a,
                clear_pending: false,
                error: Some("offline".into()),
                send_hint: None,
            }
        );

        // Preview collapses whitespace and truncates multi-byte UTF-8 safely.
        assert_eq!(preview("  hello\n\tworld  "), "hello world");
        let long = "é".repeat(90);
        let out = preview(&long);
        assert_eq!(out.chars().count(), 81);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn disbanded_room_ignores_late_in_flight_failure() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let id = store.begin_send(k.clone(), CompleteGroupDraft::text_only("Ghost".into()), None);
        store.forget_room(&k);

        let effect = store.finish_send(
            id,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "gone".into(),
                pending: None,
            },
            None,
        );
        assert_eq!(effect.ui, SendFinishUi::Background);
        assert!(store.retained(&k).is_empty());
    }

    #[test]
    fn restore_then_swap_back_preserves_handed_back_discard_flag() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let pending = GroupPendingSend {
            event_id: "ev-hb-swap".into(),
            text: "Handed back A".into(),
            thread_id: Some("ev-hb-swap".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };
        let a = CompleteGroupDraft::from_pending(&pending, None);
        let b = CompleteGroupDraft::text_only("Draft B".into());

        let id = store.begin_send(k.clone(), a.clone(), None);
        store.finish_send(
            id,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::HandedBack {
                message: "Refused".into(),
                pending,
            }),
            Some(&open_with(b.clone())),
        );

        // Swap A into composer (B stashed), then swap B back into composer (A stashed).
        let restored_a = store.restore(&k, 0, b.clone()).unwrap();
        assert_eq!(restored_a.drop_event_id, None);
        assert_eq!(restored_a.draft, a);
        let restored_b = store.restore(&k, 0, restored_a.draft).unwrap();
        assert_eq!(restored_b.drop_event_id, None);
        assert_eq!(restored_b.draft, b);

        // Discarding A must STILL tell the caller to invoke group_drop_send with A's exact event_id.
        assert_eq!(
            store.discard(&k, 0),
            DiscardOutcome {
                removed: true,
                drop_event_id: Some("ev-hb-swap".into()),
            }
        );
    }

    #[test]
    fn reopened_room_while_send_is_in_flight_does_not_surface_in_flight_journal_early() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let draft_a = CompleteGroupDraft::new(
            "In flight A".into(),
            vec![attachment("a1", "a.png")],
            None,
        );
        let id = store.begin_send(k.clone(), draft_a, None);

        // User switches away and right back while send A is already journaled and in flight.
        let opened_state = store.open_room(&k);
        assert!(opened_state.has_in_flight);

        let in_flight_pending = GroupPendingSend {
            event_id: "ev-inflight".into(),
            text: "In flight A".into(),
            thread_id: Some("ev-inflight".into()),
            attachments: vec![attachment("a1", "a.png")],
            attempts: 1,
            handed_back: false,
        };
        let opened = store.on_room_opened(
            &k,
            opened_state.open_gen,
            Some(in_flight_pending),
            &CompleteGroupDraft::empty(),
        );
        assert_eq!(
            opened,
            RoomOpenedEffect::KeepComposer,
            "Opened must not put an already in-flight send into Retry mode prematurely"
        );

        // When the in-flight send succeeds, the composer stays clean and nothing is retained.
        let done = store.finish_send(
            id,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("In flight A"),
            }),
            Some(&open_empty()),
        );
        assert!(!done.still_in_flight);
        assert!(matches!(
            done.ui,
            SendFinishUi::Confirmed {
                clear_pending_composer: false
            }
        ));
        assert!(store.retained(&k).is_empty());
    }

    #[test]
    fn profile_keying_and_attachment_size_none_match_real_core_journal() {
        let dir = unique_temp_dir("profile-size");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);

        let home_key = key("gw-1", "room-1");
        let work_key = key_profile("gw-1", "work", "room-1");
        let work_journal_key = serde_json::json!(["gw-1", "work", "room-1"]).to_string();
        let journal_json = serde_json::json!({
            "version": 1,
            "sends": {
                work_journal_key: {
                    "event_id": "ev-work-1",
                    "text": "",
                    "thread_id": "thr-work",
                    "attachments": [
                        {"attachment_id": "att-x", "kind": "file", "name": "notes.txt", "mime": "text/plain", "size": 0}
                    ],
                    "attempts": 1,
                    "handed_back": true
                }
            }
        });
        std::fs::write(
            dir.join("group-sends.json"),
            serde_json::to_vec_pretty(&journal_json).unwrap(),
        )
        .unwrap();

        assert!(client.pending_send(&home_key).is_none());
        let pending = client
            .pending_send(&work_key)
            .expect("profile-keyed journal entry must match core's room_key");

        // Attachment with size: None matches core's manifest size: 0 -> Some(0).
        let desktop_draft = CompleteGroupDraft::new(
            String::new(),
            vec![GroupAttachment {
                attachment_id: "att-x".into(),
                kind: "file".into(),
                name: "notes.txt".into(),
                mime: "text/plain".into(),
                size: None,
            }],
            Some(reply("Alice", "See file", "thr-work")),
        );
        assert!(desktop_draft.matches_pending(&pending));

        // Dropping work profile's handed-back send clears it cleanly.
        assert!(client.drop_send(&work_key).unwrap());
        assert!(client.pending_send(&work_key).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_core_handed_back(
        dir: &std::path::Path,
        key: &GroupRoomKey,
        text: &str,
        event_id: &str,
    ) {
        let journal_key = serde_json::json!([
            key.gateway_id,
            key.profile.as_deref().unwrap_or(""),
            key.room_id
        ])
        .to_string();
        std::fs::write(
            dir.join("group-sends.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "version": 1,
                "sends": {
                    journal_key: {
                        "event_id": event_id,
                        "text": text,
                        "thread_id": event_id,
                        "attachments": [],
                        "attempts": 1,
                        "handed_back": true
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn failed_replacement_preserves_submitted_draft_b_with_real_core_journal() {
        let dir = unique_temp_dir("failed-replacement");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);
        let k = key("mock-gateway", "room-1");

        // Seed core's real journal with older handed-back A, then make `group-sends.json.tmp` a
        // directory so core's initial journal write fails deterministically before any gateway RPC.
        write_core_handed_back(&dir, &k, "Old refused A", "event-a");
        std::fs::create_dir(dir.join("group-sends.json.tmp")).unwrap();

        let draft_b = CompleteGroupDraft::new(
            "New draft B".into(),
            vec![attachment("att-b", "notes.pdf")],
            Some(reply("Bob", "Please check", "thr-b")),
        );

        // 1. Open room with empty composer: B must be restored intact into the composer while A
        //    is reconciled into `retained` with `handed_back: true` and `event-a`.
        let mut store = GroupDraftStore::default();
        let id = store.begin_send(k.clone(), draft_b.clone(), None);
        let delivery = send_with_journal_check(client.as_ref(), &k, None, || async {
            client
                .group_send(
                    k.gateway_id.clone(),
                    k.profile.clone(),
                    k.room_id.clone(),
                    draft_b.draft.clone(),
                )
                .await
                .map_err(|e| e.to_string())
        })
        .await;
        assert!(
            matches!(&delivery, GroupSendDelivery::Failed { pending: Some(p), .. } if p.handed_back && p.event_id == "event-a" && p.text == "Old refused A"),
            "expected core journal write error to report older handed-back A, got {delivery:?}"
        );

        let effect = store.finish_send(id, k.clone(), delivery.clone(), Some(&open_empty()));
        assert!(
            matches!(&effect.ui, SendFinishUi::RestoreComposer { draft, clear_pending: false, error: Some(_), .. } if *draft == draft_b),
            "submitted draft B must be restored intact, got {effect:?}"
        );
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].draft.draft.text, "Old refused A");
        assert!(store.retained(&k)[0].handed_back);
        assert_eq!(
            store.retained(&k)[0].journal_event_id.as_deref(),
            Some("event-a")
        );

        // 2. Open room where user already typed C: composer keeps C, while BOTH B and A are
        //    retained (without duplicating A).
        let draft_c = CompleteGroupDraft::text_only("Newer typing C".into());
        let id2 = store.begin_send(k.clone(), draft_b.clone(), None);
        let effect2 = store.finish_send(
            id2,
            k.clone(),
            delivery.clone(),
            Some(&open_with(draft_c)),
        );
        assert!(matches!(effect2.ui, SendFinishUi::KeepComposer { .. }));
        assert_eq!(store.retained(&k).len(), 2);
        assert!(
            store
                .retained(&k)
                .iter()
                .any(|e| e.draft == draft_b && !e.handed_back && e.journal_event_id.is_none()),
            "B must be retained as an unjournaled Failed draft"
        );
        assert_eq!(
            store
                .retained(&k)
                .iter()
                .filter(|e| e.journal_event_id.as_deref() == Some("event-a"))
                .count(),
            1,
            "older handed-back A must not be duplicated"
        );

        // 3. Closed room (`open_composer: None`): B is retained alongside A without dropping B.
        let mut closed_store = GroupDraftStore::default();
        let id3 = closed_store.begin_send(k.clone(), draft_b.clone(), None);
        let effect3 = closed_store.finish_send(id3, k.clone(), delivery, None);
        assert_eq!(effect3.ui, SendFinishUi::Background);
        assert_eq!(closed_store.retained(&k).len(), 2);
        assert!(closed_store.retained(&k).iter().any(|e| e.draft == draft_b));
        assert!(
            closed_store
                .retained(&k)
                .iter()
                .any(|e| e.journal_event_id.as_deref() == Some("event-a"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_old_handed_back_does_not_delete_newer_handed_back_journal() {
        let dir = unique_temp_dir("discard-id-match");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);
        let k = key("mock-gateway", "room-1");

        write_core_handed_back(&dir, &k, "Refused A", "event-a");

        let mut store = GroupDraftStore::default();
        let b = CompleteGroupDraft::text_only("Refused B".into());
        let open_state = store.open_room(&k);
        store.on_room_opened(&k, open_state.open_gen, client.pending_send(&k), &b);
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(
            store.retained(&k)[0].journal_event_id.as_deref(),
            Some("event-a")
        );

        // Submit B; core overwrites its single room journal entry with handed-back B (event-b).
        let id = store.begin_send(k.clone(), b, None);
        write_core_handed_back(&dir, &k, "Refused B", "event-b");
        let pending_b = client.pending_send(&k).unwrap();
        let effect = store.finish_send(
            id,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::HandedBack {
                message: "refused".into(),
                pending: pending_b,
            }),
            Some(&open_empty()),
        );
        assert!(matches!(effect.ui, SendFinishUi::RestoreComposer { .. }));

        // Discard older A from the banner: must pass event-a and MUST NOT delete B (event-b).
        let outcome_a = store.discard(&k, 0);
        assert_eq!(
            outcome_a,
            DiscardOutcome {
                removed: true,
                drop_event_id: Some("event-a".into()),
            }
        );
        assert!(
            !drop_send_matching(
                client.as_ref(),
                &k,
                outcome_a.drop_event_id.as_deref().unwrap()
            )
            .unwrap(),
            "dropping stale event-a must not delete newer event-b"
        );
        let after_discard_a = client.pending_send(&k);
        assert!(
            after_discard_a
                .as_ref()
                .is_some_and(|p| p.event_id == "event-b" && p.handed_back),
            "B's durable journal entry must remain intact, got {after_discard_a:?}"
        );

        // Dropping with B's own event-b DOES remove B cleanly.
        assert!(drop_send_matching(client.as_ref(), &k, "event-b").unwrap());
        assert!(client.pending_send(&k).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn drop_send_serialized_behind_in_flight_send_keeps_newer_entry_and_drops_unchanged() {
        let dir = unique_temp_dir("drop-serialized");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);
        let k = key("mock-gateway", "room-1");
        let other_room = key("mock-gateway", "room-2");

        // 1. Send holds room-1's lock, overwrites event-a with handed-back event-b, then unlocks.
        //    Contended DropSend("event-a") must wait for the lock and leave event-b untouched.
        write_core_handed_back(&dir, &k, "Refused A", "event-a");
        let mut locks = GroupJournalLocks::default();
        let send_guard = locks.try_acquire(&k).expect("room-1 initially uncontended");
        // Another room is NOT blocked by room-1's lock.
        let other_guard = locks
            .try_acquire(&other_room)
            .expect("different room must not contend");
        drop(other_guard);

        let drop_access = RoomJournalAccess::Wait(
            locks
                .try_acquire(&k)
                .expect_err("DropSend must contend while Send holds room-1 lock"),
        );
        let client_for_drop = client.clone();
        let key_for_drop = k.clone();
        let drop_task = tokio::spawn(async move {
            let _guard = drop_access.acquire().await;
            drop_send_matching(client_for_drop.as_ref(), &key_for_drop, "event-a")
        });

        // Yield so `drop_task` is definitely parked waiting on the mutex while Send finishes.
        tokio::task::yield_now().await;
        assert!(
            !drop_task.is_finished(),
            "DropSend must stay blocked while Send holds the room journal lock"
        );
        write_core_handed_back(&dir, &k, "Refused B", "event-b");
        drop(send_guard);

        assert_eq!(drop_task.await.unwrap(), Ok(false));
        assert_eq!(
            client.pending_send(&k).map(|p| p.event_id),
            Some("event-b".into())
        );

        // 2. Send holds room-1's lock and fails BEFORE overwriting event-b -> contended
        //    DropSend("event-b") runs after Send releases the lock and drops event-b.
        let send_guard2 = locks.try_acquire(&k).expect("room-1 unlocked again");
        let drop_access2 = RoomJournalAccess::Wait(locks.try_acquire(&k).unwrap_err());
        let client_for_drop2 = client.clone();
        let key_for_drop2 = k.clone();
        let drop_task2 = tokio::spawn(async move {
            let _guard = drop_access2.acquire().await;
            drop_send_matching(client_for_drop2.as_ref(), &key_for_drop2, "event-b")
        });
        tokio::task::yield_now().await;
        assert!(!drop_task2.is_finished());
        drop(send_guard2);

        assert_eq!(drop_task2.await.unwrap(), Ok(true));
        assert!(client.pending_send(&k).is_none());

        locks.forget_gateway("mock-gateway");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_open_after_in_flight_send_or_discard_is_ignored() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");

        // Race 1: Open issued mid-send, then Send confirms (`Sent`) before `Opened` arrives.
        let send_id = store.begin_send(k.clone(), CompleteGroupDraft::text_only("Msg A".into()), None);
        let open_mid_send = store.open_room(&k);
        assert!(open_mid_send.has_in_flight);

        let typing = CompleteGroupDraft::text_only("Fresh typing".into());
        let sent = store.finish_send(
            send_id,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Msg A"),
            }),
            Some(&open_with(typing.clone())),
        );
        assert!(!sent.still_in_flight);

        let stale_pending_a = GroupPendingSend {
            event_id: "ev-a".into(),
            text: "Msg A".into(),
            thread_id: Some("ev-a".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: false,
        };
        let stale_effect = store.on_room_opened(
            &k,
            open_mid_send.open_gen,
            Some(stale_pending_a),
            &typing,
        );
        assert_eq!(
            stale_effect,
            RoomOpenedEffect::KeepComposer,
            "stale Opened from before Sent must not lock the room into Retry mode"
        );
        assert!(store.retained(&k).is_empty());

        // Race 2: Discard handed-back draft while `Open` is in flight -> stale `Opened` must NOT
        // resurrect the discarded handed-back draft.
        let hb_a = GroupPendingSend {
            event_id: "ev-hb-old".into(),
            text: "Refused A".into(),
            thread_id: Some("ev-hb-old".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };
        let open_1 = store.open_room(&k);
        assert_eq!(
            store.on_room_opened(&k, open_1.open_gen, Some(hb_a.clone()), &typing),
            RoomOpenedEffect::KeepComposer
        );
        assert_eq!(store.retained(&k).len(), 1);

        let open_2 = store.open_room(&k);
        let discard = store.discard(&k, 0);
        assert_eq!(discard.drop_event_id.as_deref(), Some("ev-hb-old"));
        assert!(store.retained(&k).is_empty());

        let stale_after_discard = store.on_room_opened(
            &k,
            open_2.open_gen,
            Some(hb_a),
            &CompleteGroupDraft::empty(),
        );
        assert_eq!(
            stale_after_discard,
            RoomOpenedEffect::KeepComposer,
            "stale Opened must not resurrect an explicitly discarded handed-back draft"
        );
        assert!(store.retained(&k).is_empty());

        // Edge check: discarding stale handed-back `ev-hb-old` must NOT hide a DIFFERENT
        // unconfirmed pending send returned by the same `Open`.
        let unconfirmed_b = GroupPendingSend {
            event_id: "ev-unconfirmed-b".into(),
            text: "Unconfirmed B".into(),
            thread_id: Some("ev-unconfirmed-b".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: false,
        };
        let surfaced = store.on_room_opened(
            &k,
            open_2.open_gen,
            Some(unconfirmed_b.clone()),
            &CompleteGroupDraft::empty(),
        );
        assert!(
            matches!(surfaced, RoomOpenedEffect::ShowPending { ref pending, .. } if pending.event_id == "ev-unconfirmed-b"),
            "different unconfirmed pending send must still surface, got {surfaced:?}"
        );

        // Out-of-order Open: older open_1 arriving after open_2 is ignored.
        let out_of_order = store.on_room_opened(
            &k,
            open_1.open_gen,
            Some(unconfirmed_b),
            &CompleteGroupDraft::empty(),
        );
        assert_eq!(out_of_order, RoomOpenedEffect::KeepComposer);
    }

    #[test]
    fn finish_send_retry_settlement_checks_has_pending_before_clearing_composer_meta() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let retry_draft = CompleteGroupDraft::new(
            "Retry text".into(),
            vec![attachment("r1", "retry.png")],
            Some(reply("Alice", "old", "thr-old")),
        );
        let restored_att_only = CompleteGroupDraft::new(
            String::new(),
            vec![attachment("u1", "user.png")],
            Some(reply("Bob", "new", "thr-new")),
        );

        // 1. Sent: `has_pending: false` -> must NOT clear composer attachments/reply.
        let id1 = store.begin_send(k.clone(), retry_draft.clone(), Some("ev-1".into()));
        let eff1 = store.finish_send(
            id1,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Retry text"),
            }),
            Some(&OpenComposerSnapshot {
                composer: restored_att_only.clone(),
                has_pending: false,
            }),
        );
        assert_eq!(
            eff1.ui,
            SendFinishUi::Confirmed {
                clear_pending_composer: false,
            }
        );

        // 1b. Sent with `has_pending: true` -> clears the locked pending retry metadata.
        let id1b = store.begin_send(k.clone(), retry_draft.clone(), Some("ev-1b".into()));
        let eff1b = store.finish_send(
            id1b,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Retry text"),
            }),
            Some(&OpenComposerSnapshot {
                composer: retry_draft.clone(),
                has_pending: true,
            }),
        );
        assert_eq!(
            eff1b.ui,
            SendFinishUi::Confirmed {
                clear_pending_composer: true,
            }
        );

        // 2. RetryAlreadySettled { pending: None }: `has_pending: false` preserves meta, `true` clears.
        let id2 = store.begin_send(k.clone(), retry_draft.clone(), Some("ev-2".into()));
        let eff2 = store.finish_send(
            id2,
            k.clone(),
            GroupSendDelivery::RetryAlreadySettled {
                message: "already settled".into(),
                pending: None,
            },
            Some(&OpenComposerSnapshot {
                composer: restored_att_only.clone(),
                has_pending: false,
            }),
        );
        assert_eq!(
            eff2.ui,
            SendFinishUi::KeepComposer {
                clear_pending: true,
                clear_locked_pending_meta: false,
                error: None,
                send_hint: Some("already settled".into()),
            }
        );

        let id2b = store.begin_send(k.clone(), retry_draft.clone(), Some("ev-2b".into()));
        let eff2b = store.finish_send(
            id2b,
            k.clone(),
            GroupSendDelivery::RetryAlreadySettled {
                message: "already settled".into(),
                pending: None,
            },
            Some(&OpenComposerSnapshot {
                composer: retry_draft.clone(),
                has_pending: true,
            }),
        );
        assert!(matches!(
            eff2b.ui,
            SendFinishUi::KeepComposer {
                clear_locked_pending_meta: true,
                ..
            }
        ));

        // 3. Failed { pending: None } on a Retry: `has_pending: false` preserves meta, `true` clears.
        let id3 = store.begin_send(k.clone(), retry_draft.clone(), Some("ev-3".into()));
        let eff3 = store.finish_send(
            id3,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "io error".into(),
                pending: None,
            },
            Some(&OpenComposerSnapshot {
                composer: restored_att_only,
                has_pending: false,
            }),
        );
        assert_eq!(
            eff3.ui,
            SendFinishUi::KeepComposer {
                clear_pending: true,
                clear_locked_pending_meta: false,
                error: Some("io error".into()),
                send_hint: None,
            }
        );

        let id3b = store.begin_send(k.clone(), retry_draft.clone(), Some("ev-3b".into()));
        let eff3b = store.finish_send(
            id3b,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "io error".into(),
                pending: None,
            },
            Some(&OpenComposerSnapshot {
                composer: retry_draft,
                has_pending: true,
            }),
        );
        assert!(matches!(
            eff3b.ui,
            SendFinishUi::KeepComposer {
                clear_locked_pending_meta: true,
                ..
            }
        ));
    }

    #[test]
    fn editing_handed_back_draft_and_reopening_does_not_duplicate_it() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");
        let pending_a = GroupPendingSend {
            event_id: "ev-hb-edit".into(),
            text: "Old A".into(),
            thread_id: Some("ev-hb-edit".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };

        // Initial open restores handed-back A into composer (`active_handed_back = "ev-hb-edit"`).
        let open1 = store.open_room(&k);
        assert!(matches!(
            store.on_room_opened(&k, open1.open_gen, Some(pending_a.clone()), &CompleteGroupDraft::empty()),
            RoomOpenedEffect::RestoreComposer(ref d) if d.draft.text == "Old A"
        ));

        // User edits A in the composer to "Edited A", leaves the room, and reopens.
        let edited_a = CompleteGroupDraft::text_only("Edited A".into());
        assert_eq!(store.save_composer_draft(&k, edited_a.clone()), None);
        let open2 = store.open_room(&k);
        assert_eq!(open2.composer_draft, Some(edited_a.clone()));

        // Core still reports unedited "Old A" (`ev-hb-edit`): must NOT duplicate into `retained`.
        let reopened = store.on_room_opened(&k, open2.open_gen, Some(pending_a.clone()), &edited_a);
        assert_eq!(reopened, RoomOpenedEffect::KeepComposer);
        assert!(
            store.retained(&k).is_empty(),
            "unedited handed-back draft must not duplicate an edited active draft in retained"
        );

        // Swapping the edited handed-back draft into `retained` via Restore and reopening also
        // keeps its `journal_event_id` without duplicating unedited "Old A", and Discard drops it
        // cleanly without leaving stale `active_handed_back`.
        store.stash(&k, CompleteGroupDraft::text_only("Other draft B".into()));
        let swapped = store.restore(&k, 0, edited_a).expect("swap edited A out");
        assert_eq!(swapped.draft.draft.text, "Other draft B");
        assert_eq!(swapped.drop_event_id, None);
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(
            store.retained(&k)[0].journal_event_id.as_deref(),
            Some("ev-hb-edit")
        );
        let open3 = store.open_room(&k);
        assert_eq!(
            store.on_room_opened(&k, open3.open_gen, Some(pending_a), &swapped.draft),
            RoomOpenedEffect::KeepComposer
        );
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(
            store.discard(&k, 0),
            DiscardOutcome {
                removed: true,
                drop_event_id: Some("ev-hb-edit".into()),
            }
        );
        assert_eq!(store.save_composer_draft(&k, CompleteGroupDraft::empty()), None);
    }

    #[test]
    fn clearing_handed_back_draft_and_leaving_drops_core_journal_entry() {
        let dir = unique_temp_dir("clear-handed-back");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);
        let k = key("gw-1", "room-1");

        // 1. Handed-back draft restored into composer, kept on first leave, then cleared on second.
        write_core_handed_back(&dir, &k, "Refused A", "ev-clear-1");
        let mut store = GroupDraftStore::default();
        let open1 = store.open_room(&k);
        let pending = client.pending_send(&k);
        assert!(matches!(
            store.on_room_opened(&k, open1.open_gen, pending.clone(), &CompleteGroupDraft::empty()),
            RoomOpenedEffect::RestoreComposer(ref d) if d.draft.text == "Refused A"
        ));

        // Leaving while text is still present keeps both saved draft and core journal entry.
        assert_eq!(
            store.save_composer_draft(&k, CompleteGroupDraft::text_only("Refused A".into())),
            None
        );
        assert!(client.pending_send(&k).is_some());

        // Reopen, clear composer to whitespace-only, and leave -> must return ev-clear-1 to drop.
        let open2 = store.open_room(&k);
        assert_eq!(
            open2.composer_draft.as_ref().map(|d| d.draft.text.as_str()),
            Some("Refused A")
        );
        let drop_id = store.save_composer_draft(&k, CompleteGroupDraft::text_only("  \n ".into()));
        assert_eq!(drop_id.as_deref(), Some("ev-clear-1"));
        assert!(drop_send_matching(client.as_ref(), &k, drop_id.as_deref().unwrap()).unwrap());
        assert!(client.pending_send(&k).is_none());

        // Reopen -> stays empty (and even a stale Opened snapshot with ev-clear-1 is ignored).
        let open3 = store.open_room(&k);
        assert_eq!(open3.composer_draft, None);
        assert_eq!(
            store.on_room_opened(&k, open3.open_gen, pending, &CompleteGroupDraft::empty()),
            RoomOpenedEffect::KeepComposer
        );
        assert!(store.retained(&k).is_empty());

        // 2. Clearing an active handed-back draft and restoring another retained draft also drops
        //    the cleared handed-back draft's journal entry.
        write_core_handed_back(&dir, &k, "Refused B", "ev-clear-2");
        let open4 = store.open_room(&k);
        let pending2 = client.pending_send(&k);
        assert!(matches!(
            store.on_room_opened(&k, open4.open_gen, pending2, &CompleteGroupDraft::empty()),
            RoomOpenedEffect::RestoreComposer(_)
        ));
        store.stash(&k, CompleteGroupDraft::text_only("Other draft C".into()));
        let restored = store
            .restore(&k, 0, CompleteGroupDraft::empty())
            .expect("restore stashed C");
        assert_eq!(restored.draft.draft.text, "Other draft C");
        assert_eq!(restored.drop_event_id.as_deref(), Some("ev-clear-2"));
        assert!(
            drop_send_matching(
                client.as_ref(),
                &k,
                restored.drop_event_id.as_deref().unwrap()
            )
            .unwrap()
        );
        assert!(client.pending_send(&k).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn discard_drops_matching_entry_immediately_without_waiting_behind_stuck_send() {
        let dir = unique_temp_dir("discard-no-wait");
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let client = HermesClient::new(manager);
        let k = key("mock-gateway", "room-1");

        // Hold room-1's send lock indefinitely (simulating a stuck in-flight network send).
        let mut send_locks = GroupJournalLocks::default();
        let _stuck_send = send_locks.try_acquire(&k).expect("send holds lock");

        // 1. Handed-back event-a is still in core's journal -> Discard runs immediately without
        //    waiting for `_stuck_send` and removes event-a atomically.
        write_core_handed_back(&dir, &k, "Refused A", "event-a");
        assert_eq!(drop_send_matching(client.as_ref(), &k, "event-a"), Ok(true));
        assert!(client.pending_send(&k).is_none());

        // 2. If the stuck send already overwrote the journal with newer event-b, an immediate
        //    Discard for older event-a safely returns Ok(false) and leaves event-b intact.
        write_core_handed_back(&dir, &k, "Refused B", "event-b");
        assert_eq!(drop_send_matching(client.as_ref(), &k, "event-a"), Ok(false));
        assert_eq!(
            client.pending_send(&k).map(|p| p.event_id),
            Some("event-b".into())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_unjournaled_failure_clears_stale_active_handed_back() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");

        // Seed handed-back draft A (`ev-a`) in `retained`.
        let open1 = store.open_room(&k);
        let pending_a = GroupPendingSend {
            event_id: "ev-a".into(),
            text: "Refused A".into(),
            thread_id: Some("ev-a".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };
        let draft_b = CompleteGroupDraft::text_only("Draft B".into());
        assert_eq!(
            store.on_room_opened(&k, open1.open_gen, Some(pending_a.clone()), &draft_b),
            RoomOpenedEffect::KeepComposer
        );
        assert_eq!(store.retained(&k).len(), 1);

        // Submit B; while B is in flight, Restore A (`active_handed_back = "ev-a"`) and clear text.
        let send_b = store.begin_send(k.clone(), draft_b.clone(), None);
        let restored = store.restore(&k, 0, CompleteGroupDraft::empty()).unwrap();
        assert_eq!(restored.draft.draft.text, "Refused A");
        assert!(store.retained(&k).is_empty());

        // B fails before overwriting `group-sends.json` (core still journals `ev-a`).
        let effect = store.finish_send(
            send_b,
            k.clone(),
            GroupSendDelivery::Failed {
                error: "journal write failed".into(),
                pending: Some(pending_a),
            },
            Some(&open_empty()),
        );
        assert!(matches!(
            effect.ui,
            SendFinishUi::RestoreComposer { ref draft, .. } if draft.draft.text == "Draft B"
        ));
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(
            store.retained(&k)[0].journal_event_id.as_deref(),
            Some("ev-a")
        );

        // Clearing B and leaving MUST NOT return `Some("ev-a")` because A is sitting in `retained`!
        assert_eq!(
            store.save_composer_draft(&k, CompleteGroupDraft::empty()),
            None,
            "stale active_handed_back must not drop retained draft A when clearing B"
        );
    }

    #[test]
    fn restore_propagates_active_handed_back_onto_duplicate_retained_entry() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");

        // Handed-back draft A (`ev-a`) is active in the composer; `retained` holds unjournaled B
        // and C.
        let pending_a = GroupPendingSend {
            event_id: "ev-a".into(),
            text: "Refused A".into(),
            thread_id: Some("ev-a".into()),
            attachments: Vec::new(),
            attempts: 1,
            handed_back: true,
        };
        let open1 = store.open_room(&k);
        assert!(matches!(
            store.on_room_opened(&k, open1.open_gen, Some(pending_a.clone()), &CompleteGroupDraft::empty()),
            RoomOpenedEffect::RestoreComposer(_)
        ));
        store.stash(&k, CompleteGroupDraft::text_only("Draft B".into()));
        store.stash(&k, CompleteGroupDraft::text_only("Draft C".into()));

        // Edit composer from A to match B byte-for-byte, then Restore C (index 1).
        let restored_c = store
            .restore(&k, 1, CompleteGroupDraft::text_only("Draft B".into()))
            .unwrap();
        assert_eq!(restored_c.draft.draft.text, "Draft C");
        assert_eq!(store.retained(&k).len(), 1);
        assert_eq!(store.retained(&k)[0].draft.draft.text, "Draft B");
        assert!(store.retained(&k)[0].handed_back);
        assert_eq!(
            store.retained(&k)[0].journal_event_id.as_deref(),
            Some("ev-a"),
            "journal_event_id must propagate onto the matching retained entry"
        );

        // Reopening room must NOT duplicate unedited A alongside B.
        let open2 = store.open_room(&k);
        assert_eq!(
            store.on_room_opened(&k, open2.open_gen, Some(pending_a), &restored_c.draft),
            RoomOpenedEffect::KeepComposer
        );
        assert_eq!(store.retained(&k).len(), 1);
    }

    #[test]
    fn stale_opened_and_out_of_order_reads_are_rejected_as_a_whole_and_trigger_resync() {
        let mut store = GroupDraftStore::default();
        let k = key("gw-1", "room-1");

        // 1. Codex r10 #1: Reopen room mid-send (`Open #1`), Send completes (`open_gen` advances)
        //    and its follow-up `Read #2` applies newer events `[e1, e2]`. Delayed `Open #1`
        //    (`[e1]`) must be rejected as a whole and request a fresh resync so core's cursor
        //    and transcript remain consistent.
        let send_a = store.begin_send(k.clone(), CompleteGroupDraft::text_only("Msg 2".into()), None);
        let open1 = store.open_room(&k);
        let _ = store.finish_send(
            send_a,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Msg 2"),
            }),
            Some(&open_empty()),
        );
        let read2 = store.begin_read(&k, false);
        // Subcase A: `Read #2` arrives as a delta (`replaced == false`) before any baseline was
        // applied -> must NOT apply partial delta onto an empty screen; triggers fresh resync #3.
        assert_eq!(
            store.decide_read(&k, read2, true, false),
            GroupReadDecision::RejectAndResync
        );
        let resync3 = store.begin_read(&k, true);
        // Delayed `Open #1` arrives while `resync3` (a newer fresh read) is in flight -> rejected
        // as a whole with `still_reading = true` (no duplicate resync).
        assert_eq!(
            store.decide_opened(&k, open1.open_gen, open1.read_seq, true),
            GroupReadDecision::Reject {
                still_reading: true
            }
        );
        // `resync3` arrives with `[e1, e2]` (`replaced: true`) -> applied cleanly.
        assert_eq!(
            store.decide_read(&k, resync3, true, true),
            GroupReadDecision::Apply {
                still_reading: false
            }
        );

        // Subcase B: Reopen (`Open #4`), Send completes, follow-up `Read #5` returns full history
        // (`replaced: true`) and applies `[e1, e2]`; THEN delayed `Open #4` arrives -> rejected
        // as a whole AND triggers a fresh resync because no newer fresh read is in flight.
        let send_b = store.begin_send(k.clone(), CompleteGroupDraft::text_only("Msg 3".into()), None);
        let open4 = store.open_room(&k);
        let _ = store.finish_send(
            send_b,
            k.clone(),
            GroupSendDelivery::Outcome(GroupSendOutcome::Sent {
                event: sample_event("Msg 3"),
            }),
            Some(&open_empty()),
        );
        let read5 = store.begin_read(&k, false);
        assert_eq!(
            store.decide_read(&k, read5, true, true),
            GroupReadDecision::Apply {
                still_reading: true
            }
        );
        assert_eq!(
            store.decide_opened(&k, open4.open_gen, open4.read_seq, true),
            GroupReadDecision::RejectAndResync
        );
        let resync6 = store.begin_read(&k, true);
        assert_eq!(
            store.decide_read(&k, resync6, true, true),
            GroupReadDecision::Apply {
                still_reading: false
            }
        );

        // 2. Claude r10 #1: Leave and reopen room before earlier `Open` returns -> superseded
        //    `Open` is rejected as a whole and keeps `still_reading = true` while newer `Open` runs.
        let open7 = store.open_room(&k);
        let open8 = store.open_room(&k);
        assert_eq!(
            store.decide_opened(&k, open7.open_gen, open7.read_seq, true),
            GroupReadDecision::Reject {
                still_reading: true
            }
        );
        assert_eq!(
            store.decide_opened(&k, open8.open_gen, open8.read_seq, true),
            GroupReadDecision::Apply {
                still_reading: false
            }
        );
    }
}
