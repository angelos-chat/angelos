//! Normal-chat submission state machine, worker staging cancellation, and gateway-removal helpers.
//!
//! Pure and GPUI-free so `portable/` unit-tests every transition on Linux without macOS/GPUI.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hermes_core::HermesError;
use tokio::sync::oneshot;

/// Complete normal-chat draft payload: text and local attachment paths.
///
/// Normal-chat `submit_prompt` carries only text and attachments (unlike group chats, there is no
/// reply/thread context in the normal-chat protocol).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatDraft {
    pub text: String,
    pub attachments: Vec<PathBuf>,
}

impl ChatDraft {
    pub fn new(text: String, attachments: Vec<PathBuf>) -> Self {
        Self { text, attachments }
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

/// One-line human summary of a retained normal-chat draft for the composer recovery bar.
pub fn preview_chat_draft(draft: &ChatDraft) -> String {
    let first_line = draft
        .text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    match (first_line, draft.attachments.len()) {
        (Some(line), 0) => line.to_owned(),
        (Some(line), 1) => format!("{line} (+1 attachment)"),
        (Some(line), n) => format!("{line} (+{n} attachments)"),
        (None, 1) => "1 attachment".to_owned(),
        (None, n) => format!("{n} attachments"),
    }
}

/// Typed normal-chat submission failure so the UI never loses error structure to stringification.
#[derive(Clone, Debug)]
pub enum SubmitError {
    /// Cancelled before `prompt.submit` went on the wire.
    Cancelled,
    /// Failed before `prompt.submit` went on the wire (local file check, PDF render, or upload).
    Stage(String),
    /// Core returned a typed `HermesError` from `submit_prompt`.
    Core(HermesError),
    /// The gateway returned a non-`started`/non-`queued` admission status.
    UnexpectedStatus(String),
}

impl SubmitError {
    /// Whether `prompt.submit` may have already reached the gateway.
    ///
    /// Matches core's transport contract and iOS's `isAmbiguousSubmitError`:
    /// - `Cancelled`, `Stage`, `NotConnected`, pre-send `Unavailable`, `Refused`, `Rpc`, local
    ///   config/storage errors, and pre-send `session.resume` auto-attach `Timeout` are definitely
    ///   unsent.
    /// - `Connection`, `Protocol`, post-attach `Timeout`, and unknown admission statuses after
    ///   the wire call are ambiguous ("may have been sent").
    pub fn is_ambiguous(&self) -> bool {
        match self {
            Self::Cancelled | Self::Stage(_) => false,
            Self::UnexpectedStatus(status) => status != "rejected",
            Self::Core(err) => match err {
                HermesError::NotConnected
                | HermesError::Unavailable { .. }
                | HermesError::StalePrompt { .. }
                | HermesError::Refused { .. }
                | HermesError::Rpc { .. }
                | HermesError::InvalidConfig { .. }
                | HermesError::GatewayNotFound { .. }
                | HermesError::NoActiveGateway
                | HermesError::DuplicateGateway { .. }
                | HermesError::Storage { .. } => false,
                HermesError::Timeout { method } => method != "session.resume",
                HermesError::Connection { .. }
                | HermesError::P2p { .. }
                | HermesError::Protocol { .. } => true,
            },
        }
    }

    pub fn ambiguous_warning(&self) -> String {
        format!(
            "Delivery could not be confirmed ({self}) — this message may have already been sent. Check the chat before retrying."
        )
    }
}

impl fmt::Display for SubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("send cancelled before submission"),
            Self::Stage(msg) => f.write_str(msg),
            Self::Core(err) => write!(f, "{err}"),
            Self::UnexpectedStatus(status) => write!(f, "Prompt admission status: {status}"),
        }
    }
}

impl From<SubmitError> for String {
    fn from(error: SubmitError) -> Self {
        error.to_string()
    }
}

/// Complete normal-chat submission held until `prompt.submit` admission is confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingChatSubmission {
    pub attempt: u64,
    pub draft: ChatDraft,
    /// Transcript row index of the optimistic user bubble once `PromptReady` ran.
    pub optimistic_row: Option<usize>,
    /// Staging notes deferred until admission succeeds.
    pub staging_notes: Vec<String>,
    /// Whether this submission started a new turn (vs queueing behind a running turn).
    pub starts_turn: bool,
}

/// Why a normal-chat draft is held in the chat's retained queue beside the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedChatDraftKind {
    /// Definitely unsent (failed before admission) while the user already had another draft in
    /// the composer.
    Unsent,
    /// Cut off while the worker was still running (e.g. ReplayGap, connection failure, or fresh
    /// reconnect before `Update::Submitted`); the worker was asked to cancel staging, but delivery
    /// could not be proven unsent synchronously.
    MaybeSent,
    /// Newer composer content set aside to avoid overwriting it when restoring another retained
    /// draft.
    Stashed,
}

/// One unsent, maybe-sent, or stashed submission retained in a chat's per-chat queue until
/// explicitly restored-and-sent, discarded, or the chat/gateway is removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetainedChatDraft {
    pub draft: ChatDraft,
    pub kind: RetainedChatDraftKind,
    pub reason: String,
}

/// How the UI settles a failed normal-chat submission when `Update::Submitted` arrives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitFailureResolution {
    /// Definitely unsent and the composer is empty: remove the optimistic bubble (if any) and
    /// restore the full submission (text + attachments) straight into the composer.
    RestoreToComposer {
        draft: ChatDraft,
        remove_row: Option<usize>,
        notice: String,
    },
    /// Definitely unsent, but the user already authored a newer draft in the composer: remove the
    /// optimistic bubble (if any) and queue the failed submission for one-click Restore without
    /// overwriting either the composer or any earlier retained submissions.
    RetainBecauseComposerNotEmpty {
        retained: RetainedChatDraft,
        remove_row: Option<usize>,
        notice: String,
    },
    /// Delivery is ambiguous (the gateway may have accepted the prompt): keep the optimistic user
    /// bubble in the transcript and surface a "may have been sent" warning.
    AmbiguousKeepRow { warning: String },
}

/// Outcome of applying `Update::Submitted` to `ChatSubmitState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmittedOutcome {
    Admitted {
        staging_notes: Vec<String>,
    },
    RestoreToComposer {
        starts_turn: bool,
        draft: ChatDraft,
        remove_row: Option<usize>,
        notice: String,
    },
    Retained {
        starts_turn: bool,
        remove_row: Option<usize>,
        notice: String,
    },
    AmbiguousKeepRow {
        starts_turn: bool,
        warning: String,
    },
    ErrorOnly {
        starts_turn: bool,
        notice: String,
    },
}

/// Outcome of cutting off an in-flight submission on connection failure, `ReplayGap`, fresh
/// reconnect, or snapshot reload while the worker has not yet reported `Update::Submitted`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionLossOutcome {
    /// Attempt number to cancel in the worker (`Request::CancelSend`) so a still-staging task
    /// aborts before calling `submit_prompt`.
    pub cancel_attempt: u64,
    /// Ambiguity warning shown in the transcript and notice line ("may have already been sent").
    pub warning: String,
}

/// Per-chat normal-chat submission state machine, including a FIFO queue of retained drafts.
///
/// Snapshot reloads (same-chat reload, `ReplayGap` recovery, reconnect) never clear `retained`.
/// Entries leave `retained` only on explicit Restore (and subsequent send), explicit Discard, or
/// when the owning chat/gateway is removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatSubmitState {
    pub submission: u64,
    pub sending: bool,
    pub pending: Option<PendingChatSubmission>,
    pub retained: Vec<RetainedChatDraft>,
}

impl ChatSubmitState {
    pub fn next_attempt(&self) -> u64 {
        self.submission.wrapping_add(1).max(1)
    }

    pub fn commit_begin(&mut self, attempt: u64, draft: ChatDraft, starts_turn: bool) {
        self.submission = attempt;
        self.sending = true;
        self.pending = Some(begin_submission(attempt, draft, starts_turn));
    }

    pub fn pending_for_prompt_ready(&self, attempt: u64) -> Option<&PendingChatSubmission> {
        if !self.sending || self.submission != attempt {
            return None;
        }
        self.pending
            .as_ref()
            .filter(|pending| pending.attempt == attempt && pending.optimistic_row.is_none())
    }

    pub fn on_prompt_ready(
        &mut self,
        attempt: u64,
        optimistic_row: usize,
        notes: Vec<String>,
    ) -> bool {
        if !self.sending || self.submission != attempt {
            return false;
        }
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if pending.attempt != attempt || pending.optimistic_row.is_some() {
            return false;
        }
        on_prompt_ready(pending, optimistic_row, notes);
        true
    }

    pub fn on_submitted(
        &mut self,
        attempt: u64,
        result: Result<(), SubmitError>,
        current_composer: &ChatDraft,
    ) -> Option<SubmittedOutcome> {
        if !self.sending || self.submission != attempt {
            return None;
        }
        self.sending = false;
        let pending = self.pending.take();
        match result {
            Ok(()) => Some(SubmittedOutcome::Admitted {
                staging_notes: pending.map(|p| p.staging_notes).unwrap_or_default(),
            }),
            Err(error) => {
                let starts_turn = pending.as_ref().is_some_and(|p| p.starts_turn);
                if let Some(pending) = pending {
                    match resolve_submit_failure(pending, error, current_composer) {
                        SubmitFailureResolution::RestoreToComposer {
                            draft,
                            remove_row,
                            notice,
                        } => Some(SubmittedOutcome::RestoreToComposer {
                            starts_turn,
                            draft,
                            remove_row,
                            notice,
                        }),
                        SubmitFailureResolution::RetainBecauseComposerNotEmpty {
                            retained,
                            remove_row,
                            notice,
                        } => {
                            self.push_retained(retained);
                            Some(SubmittedOutcome::Retained {
                                starts_turn,
                                remove_row,
                                notice,
                            })
                        }
                        SubmitFailureResolution::AmbiguousKeepRow { warning } => {
                            Some(SubmittedOutcome::AmbiguousKeepRow {
                                starts_turn,
                                warning,
                            })
                        }
                    }
                } else {
                    Some(SubmittedOutcome::ErrorOnly {
                        starts_turn,
                        notice: error.to_string(),
                    })
                }
            }
        }
    }

    /// Resolves an in-flight submission cut off by connection failure, `ReplayGap`, or a fresh
    /// reconnect before `Update::Submitted` arrived.
    ///
    /// Never labels an in-flight worker task as "definitely unsent" (even before `PromptReady`),
    /// because `Request::CancelSend` is asynchronous and the worker may already have reached
    /// `submit_prompt`. Instead, returns the attempt number to cancel in the worker, emits an
    /// ambiguity ("may have already been sent") warning, and keeps the draft in the retained queue
    /// marked `MaybeSent` so the user can verify the chat and Restore or Discard without data loss.
    pub fn on_connection_loss(&mut self, message: &str) -> Option<ConnectionLossOutcome> {
        self.sending = false;
        let pending = self.pending.take()?;
        let warning = SubmitError::Core(HermesError::Connection {
            message: message.to_owned(),
        })
        .ambiguous_warning();
        if !pending.draft.is_empty() {
            self.push_retained(RetainedChatDraft {
                draft: pending.draft,
                kind: RetainedChatDraftKind::MaybeSent,
                reason: warning.clone(),
            });
        }
        Some(ConnectionLossOutcome {
            cancel_attempt: pending.attempt,
            warning,
        })
    }

    /// Handles `Update::Stopped(Ok(()))`.
    ///
    /// If a queued follow-up send is still awaiting `Update::Submitted`, keeps `sending = true`
    /// so `pending` is neither orphaned nor dropped when its `Update::Submitted` arrives.
    pub fn on_stopped(&mut self) {
        self.sending = self.pending.is_some();
    }

    /// Handles a snapshot reload (`Desktop::show`) for this chat.
    ///
    /// Preserves all retained drafts across same-chat reloads, `ReplayGap` recovery, and reconnect
    /// reloads. If a submission was still tracked in flight when the snapshot landed, resolves it
    /// via `on_connection_loss` so it is cancelled and never orphaned.
    pub fn on_snapshot_reload(&mut self) -> Option<ConnectionLossOutcome> {
        self.on_connection_loss("Chat reloaded")
    }

    /// Takes any in-flight attempt to cancel when the owning chat or gateway is closed/removed.
    pub fn take_cancel_attempt(&mut self) -> Option<u64> {
        self.sending = false;
        self.pending.take().map(|p| p.attempt)
    }

    /// Settles `Update::Submitted` for a chat whose tab was closed while the send was in flight.
    ///
    /// Unlike an open chat, there is no live composer or transcript to update immediately:
    /// - `Ok(())` clears the pending submission so reopening the chat shows no stale draft bar.
    /// - Definitely-unsent errors retain the draft as `Unsent` so reopening surfaces it.
    /// - Ambiguous errors after `PromptReady` retain the draft as `MaybeSent`.
    pub fn on_detached_submitted(
        &mut self,
        attempt: u64,
        result: Result<(), SubmitError>,
    ) -> bool {
        if !self.sending || self.submission != attempt {
            return false;
        }
        self.sending = false;
        let pending = self.pending.take();
        if let Err(error) = result
            && let Some(pending) = pending
            && !pending.draft.is_empty()
        {
            let (kind, reason) = if pending.optimistic_row.is_some() && error.is_ambiguous() {
                (RetainedChatDraftKind::MaybeSent, error.ambiguous_warning())
            } else {
                (RetainedChatDraftKind::Unsent, error.to_string())
            };
            self.push_retained(RetainedChatDraft {
                draft: pending.draft,
                kind,
                reason,
            });
        }
        true
    }

    pub fn retained(&self) -> &[RetainedChatDraft] {
        &self.retained
    }

    /// Appends a retained draft to the per-chat FIFO queue without overwriting earlier retained
    /// drafts. Identical payloads update in place rather than duplicating rows, and never
    /// downgrade `MaybeSent` to `Unsent` or `Stashed`.
    pub fn push_retained(&mut self, entry: RetainedChatDraft) {
        if entry.draft.is_empty() {
            return;
        }
        if let Some(existing) = self
            .retained
            .iter_mut()
            .find(|item| item.draft == entry.draft)
        {
            if existing.kind != RetainedChatDraftKind::MaybeSent
                && entry.kind != RetainedChatDraftKind::Stashed
            {
                existing.kind = entry.kind;
                existing.reason = entry.reason;
            }
            return;
        }
        self.retained.push(entry);
    }

    /// Restores the retained draft at `index` into the composer.
    ///
    /// - If `current_composer` is empty or identical to the restored draft, removes `index`.
    /// - If `current_composer` has different non-empty content, stashes it into slot `index`
    ///   (unless an identical draft is already retained) so neither draft is lost.
    pub fn restore_retained(
        &mut self,
        index: usize,
        current_composer: ChatDraft,
    ) -> Option<ChatDraft> {
        if index >= self.retained.len() {
            return None;
        }
        let restored = self.retained.remove(index);
        if !current_composer.is_empty()
            && current_composer != restored.draft
            && !self
                .retained
                .iter()
                .any(|entry| entry.draft == current_composer)
        {
            self.retained.insert(
                index,
                RetainedChatDraft {
                    draft: current_composer,
                    kind: RetainedChatDraftKind::Stashed,
                    reason: "Saved draft".into(),
                },
            );
        }
        Some(restored.draft)
    }

    /// Explicitly discards the retained draft at `index`, leaving all others intact.
    pub fn discard_retained(&mut self, index: usize) -> bool {
        if index >= self.retained.len() {
            return false;
        }
        self.retained.remove(index);
        true
    }

    /// Recovers a definitely-unsent text-only draft (such as a `/retry` whose reload or resend
    /// failed) into the composer when empty, or retains it in `retained` so any newer draft or
    /// staged files stay intact.
    pub fn recover_unsent_text(
        &mut self,
        text: String,
        notice: String,
        current_composer: &ChatDraft,
    ) -> Option<ChatDraft> {
        let draft = ChatDraft::new(text, Vec::new());
        if draft.is_empty() {
            return None;
        }
        if current_composer.is_empty() {
            Some(draft)
        } else {
            self.push_retained(RetainedChatDraft {
                draft,
                kind: RetainedChatDraftKind::Unsent,
                reason: notice,
            });
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DetachedChatSubmit {
    profile: String,
    submit: ChatSubmitState,
}

/// Per-chat `(gateway_id, session_id)` submission state preserved when a tab is closed so neither
/// retained drafts nor an in-flight send are silently dropped or cancelled on tab close.
///
/// Entries continue receiving `PromptReady`, `Submitted`, `Stopped`, and gateway-disconnect
/// updates while closed, are restored when the chat is reopened, and are cleared only when the
/// chat is archived/deleted, its bot is deleted, its gateway is removed, or its in-flight send
/// settles with no retained drafts left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DetachedChatSubmitStore {
    chats: HashMap<(String, String), DetachedChatSubmit>,
}

impl DetachedChatSubmitStore {
    pub fn stash(&mut self, key: (String, String), profile: String, mut submit: ChatSubmitState) {
        if let Some(mut prev) = self.chats.remove(&key) {
            submit.submission = submit.submission.max(prev.submit.submission);
            for entry in submit.retained {
                prev.submit.push_retained(entry);
            }
            submit.retained = prev.submit.retained;
        }
        if submit.pending.is_some() || !submit.retained.is_empty() {
            self.chats.insert(key, DetachedChatSubmit { profile, submit });
        }
    }

    pub fn take(&mut self, key: &(String, String)) -> Option<ChatSubmitState> {
        self.chats.remove(key).map(|entry| entry.submit)
    }

    pub fn on_prompt_ready(
        &mut self,
        key: &(String, String),
        attempt: u64,
        notes: Vec<String>,
    ) -> bool {
        self.chats
            .get_mut(key)
            .is_some_and(|entry| entry.submit.on_prompt_ready(attempt, 0, notes))
    }

    pub fn on_submitted(
        &mut self,
        key: &(String, String),
        attempt: u64,
        result: Result<(), SubmitError>,
    ) -> bool {
        let Some(entry) = self.chats.get_mut(key) else {
            return false;
        };
        let handled = entry.submit.on_detached_submitted(attempt, result);
        if entry.submit.pending.is_none() && entry.submit.retained.is_empty() {
            self.chats.remove(key);
        }
        handled
    }

    pub fn on_stopped(&mut self, key: &(String, String)) {
        if let Some(entry) = self.chats.get_mut(key) {
            entry.submit.on_stopped();
            if entry.submit.pending.is_none() && entry.submit.retained.is_empty() {
                self.chats.remove(key);
            }
        }
    }

    pub fn on_gateway_disconnect(&mut self, gateway: &str, message: &str) -> Vec<(String, u64)> {
        let mut cancels = Vec::new();
        let mut empty_keys = Vec::new();
        for (key, entry) in &mut self.chats {
            if key.0 != gateway {
                continue;
            }
            if let Some(outcome) = entry.submit.on_connection_loss(message) {
                cancels.push((key.1.clone(), outcome.cancel_attempt));
            }
            if entry.submit.pending.is_none() && entry.submit.retained.is_empty() {
                empty_keys.push(key.clone());
            }
        }
        for key in empty_keys {
            self.chats.remove(&key);
        }
        cancels
    }

    pub fn remove_chat(&mut self, key: &(String, String)) -> Option<u64> {
        self.chats
            .remove(key)
            .and_then(|mut entry| entry.submit.take_cancel_attempt())
    }

    pub fn remove_profile(&mut self, gateway: &str, profile: &str) -> Vec<(String, u64)> {
        let keys: Vec<_> = self
            .chats
            .iter()
            .filter(|(key, entry)| key.0 == gateway && entry.profile == profile)
            .map(|(key, _)| key.clone())
            .collect();
        let mut cancels = Vec::new();
        for key in keys {
            if let Some(mut entry) = self.chats.remove(&key)
                && let Some(attempt) = entry.submit.take_cancel_attempt()
            {
                cancels.push((key.1, attempt));
            }
        }
        cancels
    }

    pub fn remove_gateway(&mut self, gateway: &str) -> Vec<(String, u64)> {
        let keys: Vec<_> = self
            .chats
            .keys()
            .filter(|key| key.0 == gateway)
            .cloned()
            .collect();
        let mut cancels = Vec::new();
        for key in keys {
            if let Some(mut entry) = self.chats.remove(&key)
                && let Some(attempt) = entry.submit.take_cancel_attempt()
            {
                cancels.push((key.1, attempt));
            }
        }
        cancels
    }

    pub fn keep_gateways<'a>(
        &mut self,
        gateways: impl IntoIterator<Item = &'a str>,
    ) -> Vec<(String, String, u64)> {
        let keep: HashSet<&str> = gateways.into_iter().collect();
        let drop_keys: Vec<_> = self
            .chats
            .keys()
            .filter(|key| !keep.contains(key.0.as_str()))
            .cloned()
            .collect();
        let mut cancels = Vec::new();
        for key in drop_keys {
            if let Some(mut entry) = self.chats.remove(&key)
                && let Some(attempt) = entry.submit.take_cancel_attempt()
            {
                cancels.push((key.0, key.1, attempt));
            }
        }
        cancels
    }
}

/// Begins tracking a complete submission until admission is confirmed.
pub fn begin_submission(
    attempt: u64,
    draft: ChatDraft,
    starts_turn: bool,
) -> PendingChatSubmission {
    PendingChatSubmission {
        attempt,
        draft,
        optimistic_row: None,
        staging_notes: Vec::new(),
        starts_turn,
    }
}

/// Records the optimistic user row and deferred staging notes on `PromptReady` WITHOUT consuming
/// `pending.draft` (text and attachments remain intact until admission is confirmed).
pub fn on_prompt_ready(
    pending: &mut PendingChatSubmission,
    optimistic_row: usize,
    notes: Vec<String>,
) {
    pending.optimistic_row = Some(optimistic_row);
    pending.staging_notes = notes;
}

/// Resolves a typed `SubmitError` against the retained submission and current composer draft.
pub fn resolve_submit_failure(
    pending: PendingChatSubmission,
    error: SubmitError,
    current_composer: &ChatDraft,
) -> SubmitFailureResolution {
    if pending.optimistic_row.is_some() && error.is_ambiguous() {
        return SubmitFailureResolution::AmbiguousKeepRow {
            warning: error.ambiguous_warning(),
        };
    }
    let reason = error.to_string();
    if current_composer.is_empty() {
        SubmitFailureResolution::RestoreToComposer {
            draft: pending.draft,
            remove_row: pending.optimistic_row,
            notice: reason,
        }
    } else {
        SubmitFailureResolution::RetainBecauseComposerNotEmpty {
            retained: RetainedChatDraft {
                draft: pending.draft,
                kind: RetainedChatDraftKind::Unsent,
                reason: reason.clone(),
            },
            remove_row: pending.optimistic_row,
            notice: format!(
                "{reason} Your newer draft was kept; restore the unsent message below."
            ),
        }
    }
}

/// Tracks cancellable pre-submit staging tasks in the gateway worker keyed by
/// `(gateway_id, session_id, attempt)` so cutting off a send before `PromptReady` aborts staging
/// before `submit_prompt` can ever run.
#[derive(Clone, Default)]
pub struct SendCancelRegistry {
    sends: Arc<Mutex<HashMap<(String, String, u64), oneshot::Sender<()>>>>,
}

impl SendCancelRegistry {
    pub fn register(
        &self,
        gateway: String,
        id: String,
        attempt: u64,
    ) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.sends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((gateway, id, attempt), tx);
        rx
    }

    pub fn cancel(&self, gateway: &str, id: &str, attempt: u64) -> bool {
        let tx = self
            .sends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(gateway.to_owned(), id.to_owned(), attempt));
        if let Some(tx) = tx {
            let _ = tx.send(());
            true
        } else {
            false
        }
    }

    pub fn cancel_all(&self) {
        let entries: Vec<_> = self
            .sends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, tx) in entries {
            let _ = tx.send(());
        }
    }

    /// Runs `stage_fut` while listening for cancellation on `cancel_rx`.
    ///
    /// Guarantees that if `cancel()` won before staging finished, `Err(SubmitError::Cancelled)`
    /// is returned so the caller never emits `PromptReady` or calls `submit_prompt`.
    pub async fn run_cancellable_stage<T, Fut>(
        &self,
        key: &(String, String, u64),
        mut cancel_rx: oneshot::Receiver<()>,
        stage_fut: Fut,
    ) -> Result<T, SubmitError>
    where
        Fut: Future<Output = Result<T, String>>,
    {
        tokio::select! {
            biased;
            _ = &mut cancel_rx => {
                self.sends.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
                Err(SubmitError::Cancelled)
            }
            staged = stage_fut => {
                // Remove our registration before checking `cancel_rx`; holding `_tx` across
                // `try_recv()` ensures `Ok(())` means an explicit `cancel()` sent `()`, not a drop.
                let _tx = self.sends.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
                if cancel_rx.try_recv().is_ok() {
                    return Err(SubmitError::Cancelled);
                }
                staged.map_err(SubmitError::Stage)
            }
        }
    }
}

/// Result of completing a gateway registry removal in Settings, ensuring any P2P unpair command
/// is copied to the clipboard ONLY after `remove_gateway` succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayRemoveOutcome {
    pub status: String,
    pub error: bool,
    pub clear_form: bool,
    pub clipboard_command: Option<String>,
}

pub fn finish_gateway_remove(
    result: Result<String, String>,
    unpair: Option<(String, bool)>,
) -> GatewayRemoveOutcome {
    match result {
        Ok(note) => {
            let (status, clipboard_command) = match unpair {
                Some((command, copy)) => (
                    format!(
                        "{note} The server still lets this Mac in until you run {command}{} \
                         (for a non-default instance, add --instance NAME).",
                        if copy { " (copied)" } else { "" }
                    ),
                    copy.then_some(command),
                ),
                None => (note, None),
            };
            GatewayRemoveOutcome {
                status,
                error: false,
                clear_form: true,
                clipboard_command,
            }
        }
        Err(error) => GatewayRemoveOutcome {
            status: error,
            error: true,
            clear_form: false,
            clipboard_command: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str, files: &[&str]) -> ChatDraft {
        ChatDraft::new(text.into(), files.iter().map(PathBuf::from).collect())
    }

    fn sample_draft() -> ChatDraft {
        draft("deploy this patch", &["/tmp/log.txt", "/tmp/screen.png"])
    }

    #[test]
    fn prompt_ready_retains_full_submission_and_not_connected_restores_all_fields() {
        let mut state = ChatSubmitState::default();
        let original = sample_draft();
        let attempt = state.next_attempt();
        state.commit_begin(attempt, original.clone(), true);
        assert!(state.on_prompt_ready(attempt, 7, vec!["Attached 2 files".into()]));

        // PromptReady keeps the complete submission intact until admission is confirmed.
        assert_eq!(state.pending.as_ref().map(|p| &p.draft), Some(&original));
        assert_eq!(state.pending.as_ref().and_then(|p| p.optimistic_row), Some(7));

        // NotConnected after PromptReady removes the optimistic row and restores text + attachments.
        let outcome = state.on_submitted(
            attempt,
            Err(SubmitError::Core(HermesError::NotConnected)),
            &ChatDraft::default(),
        );
        assert_eq!(
            outcome,
            Some(SubmittedOutcome::RestoreToComposer {
                starts_turn: true,
                draft: original,
                remove_row: Some(7),
                notice: "not connected".into(),
            })
        );
        assert!(!state.sending);
        assert!(state.pending.is_none());
    }

    #[test]
    fn consecutive_refusals_keep_both_a_and_b_in_queue_and_restore_swaps_atomically() {
        let mut state = ChatSubmitState::default();
        let a = draft("first message", &["/tmp/a.txt"]);
        let b = draft("second message", &["/tmp/b.txt"]);
        let c = draft("third composer draft", &["/tmp/c.txt"]);

        // 1. Send A; user types B while awaiting refusal.
        let attempt_a = state.next_attempt();
        state.commit_begin(attempt_a, a.clone(), true);
        assert!(state.on_prompt_ready(attempt_a, 1, vec![]));
        let res_a = state.on_submitted(
            attempt_a,
            Err(SubmitError::Core(HermesError::Refused {
                reason: "session_busy".into(),
                message: "busy".into(),
            })),
            &b,
        );
        assert!(matches!(
            res_a,
            Some(SubmittedOutcome::Retained {
                remove_row: Some(1),
                ..
            })
        ));
        assert_eq!(state.retained().len(), 1);
        assert_eq!(state.retained()[0].draft, a);
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::Unsent);

        // 2. Send B; user types C while awaiting refusal -> BOTH A and B must be kept!
        let attempt_b = state.next_attempt();
        state.commit_begin(attempt_b, b.clone(), true);
        assert!(state.on_prompt_ready(attempt_b, 2, vec![]));
        let res_b = state.on_submitted(
            attempt_b,
            Err(SubmitError::Core(HermesError::Unavailable {
                message: "gateway unavailable".into(),
            })),
            &c,
        );
        assert!(matches!(
            res_b,
            Some(SubmittedOutcome::Retained {
                remove_row: Some(2),
                ..
            })
        ));
        assert_eq!(state.retained().len(), 2);
        assert_eq!(state.retained()[0].draft, a);
        assert_eq!(state.retained()[1].draft, b);

        // 3. Restoring A while C is in composer stashes C at slot 0 and preserves B at slot 1.
        let restored_a = state.restore_retained(0, c.clone()).unwrap();
        assert_eq!(restored_a, a);
        assert_eq!(state.retained().len(), 2);
        assert_eq!(state.retained()[0].draft, c);
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::Stashed);
        assert_eq!(state.retained()[1].draft, b);
        assert_eq!(state.retained()[1].kind, RetainedChatDraftKind::Unsent);

        // 4. Sending restored A clears A on success while leaving C and B retained.
        let attempt_a2 = state.next_attempt();
        state.commit_begin(attempt_a2, restored_a, true);
        assert_eq!(
            state.on_submitted(attempt_a2, Ok(()), &ChatDraft::default()),
            Some(SubmittedOutcome::Admitted {
                staging_notes: vec![],
            })
        );
        assert_eq!(state.retained().len(), 2);
        assert_eq!(state.retained()[0].draft, c);
        assert_eq!(state.retained()[1].draft, b);

        // 5. Restoring B with an empty composer removes B from the queue and leaves C.
        let restored_b = state.restore_retained(1, ChatDraft::default()).unwrap();
        assert_eq!(restored_b, b);
        assert_eq!(state.retained().len(), 1);
        assert_eq!(state.retained()[0].draft, c);

        // 6. Explicit Discard removes C.
        assert!(state.discard_retained(0));
        assert!(state.retained().is_empty());
    }

    #[test]
    fn same_chat_reload_and_replay_gap_keep_retained_drafts_and_label_cutoff_maybe_sent() {
        let mut state = ChatSubmitState::default();
        let a = draft("retained first", &["/tmp/a.txt"]);
        let b = draft("retained second", &["/tmp/b.txt"]);
        let in_flight = draft("cut off before prompt ready", &["/tmp/large.pdf"]);

        // Seed two retained drafts A and B.
        state.push_retained(RetainedChatDraft {
            draft: a.clone(),
            kind: RetainedChatDraftKind::Unsent,
            reason: "not connected".into(),
        });
        state.push_retained(RetainedChatDraft {
            draft: b.clone(),
            kind: RetainedChatDraftKind::Unsent,
            reason: "refused".into(),
        });

        // Same-chat snapshot reload must preserve both retained drafts.
        assert_eq!(state.on_snapshot_reload(), None);
        assert_eq!(state.retained().len(), 2);
        assert_eq!(state.retained()[0].draft, a);
        assert_eq!(state.retained()[1].draft, b);

        // Start a send that gets cut off by ReplayGap BEFORE PromptReady.
        let attempt = state.next_attempt();
        state.commit_begin(attempt, in_flight.clone(), true);
        let loss = state
            .on_connection_loss("Connection replay gap")
            .expect("must report connection loss");
        assert_eq!(loss.cancel_attempt, attempt);
        assert!(
            loss.warning.contains("may have already been sent"),
            "cutoff before PromptReady must not claim definitely unsent: {}",
            loss.warning
        );
        assert!(!state.sending);
        assert!(state.pending.is_none());

        // The interrupted draft is kept as MaybeSent (not Unsent), alongside A and B.
        assert_eq!(state.retained().len(), 3);
        assert_eq!(state.retained()[0].draft, a);
        assert_eq!(state.retained()[1].draft, b);
        assert_eq!(state.retained()[2].draft, in_flight);
        assert_eq!(state.retained()[2].kind, RetainedChatDraftKind::MaybeSent);

        // The immediate ReplayGap snapshot reload (`show()`) must NOT wipe any of the 3 drafts.
        assert_eq!(state.on_snapshot_reload(), None);
        assert_eq!(state.retained().len(), 3);
        assert_eq!(state.retained()[0].draft, a);
        assert_eq!(state.retained()[1].draft, b);
        assert_eq!(state.retained()[2].draft, in_flight);
        assert_eq!(state.retained()[2].kind, RetainedChatDraftKind::MaybeSent);
    }

    #[test]
    fn stopped_keeps_follow_up_submission_live_and_never_orphans_pending() {
        let mut state = ChatSubmitState::default();

        // 1. Stopping with no pending submission leaves sending=false and pending=None.
        state.sending = true; // even if stale
        state.on_stopped();
        assert!(!state.sending);
        assert!(state.pending.is_none());

        // 2. Stopping a running turn while a queued follow-up send is awaiting Submitted must
        //    NOT orphan pending_submission or drop the subsequent Submitted failure.
        let followup = draft("follow up while streaming", &["/tmp/note.txt"]);
        let attempt = state.next_attempt();
        state.commit_begin(attempt, followup.clone(), false);
        assert!(state.on_prompt_ready(attempt, 4, vec![]));

        state.on_stopped();
        assert!(state.sending, "must stay sending until follow-up Submitted settles");
        assert!(state.pending.is_some());

        // Follow-up refusal settles cleanly instead of being dropped or orphaned.
        let outcome = state.on_submitted(
            attempt,
            Err(SubmitError::Core(HermesError::Refused {
                reason: "stopped".into(),
                message: "turn stopped".into(),
            })),
            &ChatDraft::default(),
        );
        assert_eq!(
            outcome,
            Some(SubmittedOutcome::RestoreToComposer {
                starts_turn: false,
                draft: followup,
                remove_row: Some(4),
                notice: "refused (stopped): turn stopped".into(),
            })
        );
        assert!(!state.sending);
        assert!(state.pending.is_none());

        // 3. Follow-up admission after Stopped also clears pending cleanly.
        let followup2 = draft("second follow up", &[]);
        let attempt2 = state.next_attempt();
        state.commit_begin(attempt2, followup2, false);
        state.on_stopped();
        assert!(state.sending);
        assert_eq!(
            state.on_submitted(attempt2, Ok(()), &ChatDraft::default()),
            Some(SubmittedOutcome::Admitted {
                staging_notes: vec![],
            })
        );
        assert!(!state.sending);
        assert!(state.pending.is_none());
    }

    #[test]
    fn fresh_reconnect_resolves_orphaned_pending_and_preserves_retained_across_reopen() {
        let mut state = ChatSubmitState::default();
        let kept = draft("earlier refused draft", &["/tmp/old.txt"]);
        let in_flight = draft("in flight during reconnect", &["/tmp/in_flight.png"]);

        state.push_retained(RetainedChatDraft {
            draft: kept.clone(),
            kind: RetainedChatDraftKind::Unsent,
            reason: "refused".into(),
        });
        let attempt = state.next_attempt();
        state.commit_begin(attempt, in_flight.clone(), true);

        // Update::Connected { fresh: true } resolves pending via on_connection_loss so it is
        // never left orphaned when sending flips false.
        let loss = state
            .on_connection_loss("Reconnected to gateway")
            .expect("must resolve in-flight submission on fresh reconnect");
        assert_eq!(loss.cancel_attempt, attempt);
        assert!(loss.warning.contains("may have already been sent"));
        assert!(!state.sending);
        assert!(state.pending.is_none());

        // Reopening the stale chat (`show()` -> `on_snapshot_reload()`) preserves both drafts.
        assert_eq!(state.on_snapshot_reload(), None);
        assert_eq!(state.retained().len(), 2);
        assert_eq!(state.retained()[0].draft, kept);
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::Unsent);
        assert_eq!(state.retained()[1].draft, in_flight);
        assert_eq!(state.retained()[1].kind, RetainedChatDraftKind::MaybeSent);
    }

    #[tokio::test]
    async fn cancel_registry_aborts_staging_before_submit_prompt() {
        let registry = SendCancelRegistry::default();
        let key = ("gw".to_owned(), "s1".to_owned(), 7);
        let rx = registry.register(key.0.clone(), key.1.clone(), key.2);

        let reg_clone = registry.clone();
        let key_clone = key.clone();
        let task = tokio::spawn(async move {
            reg_clone
                .run_cancellable_stage(&key_clone, rx, async {
                    // Simulate slow attachment upload that never finishes before cancel.
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    Ok::<_, String>("prepared")
                })
                .await
        });

        tokio::task::yield_now().await;
        assert!(registry.cancel("gw", "s1", 7));
        let res = task.await.unwrap();
        assert!(matches!(res, Err(SubmitError::Cancelled)));
        // Second cancel is a harmless no-op.
        assert!(!registry.cancel("gw", "s1", 7));
    }

    #[tokio::test]
    async fn cancel_registry_succeeds_cleanly_when_not_cancelled() {
        let registry = SendCancelRegistry::default();
        let key = ("gw".to_owned(), "s1".to_owned(), 8);
        let rx = registry.register(key.0.clone(), key.1.clone(), key.2);

        let res = registry
            .run_cancellable_stage(&key, rx, async { Ok::<_, String>("prepared") })
            .await;
        assert_eq!(res.unwrap(), "prepared");
        // Entry was removed once staging finished, so a late cancel does nothing.
        assert!(!registry.cancel("gw", "s1", 8));
    }

    #[test]
    fn newer_attachment_only_draft_is_never_overwritten() {
        let original = sample_draft();
        let pending = begin_submission(3, original, true);
        let attachment_only = draft("", &["/tmp/only.png"]);
        assert!(matches!(
            resolve_submit_failure(
                pending,
                SubmitError::Core(HermesError::NotConnected),
                &attachment_only,
            ),
            SubmitFailureResolution::RetainBecauseComposerNotEmpty { .. }
        ));
    }

    #[test]
    fn ambiguous_errors_keep_optimistic_row_and_warn_may_have_been_sent() {
        for err in [
            SubmitError::Core(HermesError::Connection {
                message: "connection closed".into(),
            }),
            SubmitError::Core(HermesError::Protocol {
                message: "bad json".into(),
            }),
            SubmitError::Core(HermesError::Timeout {
                method: "prompt.submit".into(),
            }),
            SubmitError::UnexpectedStatus("unknown".into()),
        ] {
            let mut pending = begin_submission(4, sample_draft(), true);
            on_prompt_ready(&mut pending, 5, vec![]);
            match resolve_submit_failure(pending, err, &ChatDraft::default()) {
                SubmitFailureResolution::AmbiguousKeepRow { warning } => {
                    assert!(
                        warning.contains("may have already been sent"),
                        "expected ambiguity warning, got: {warning}"
                    );
                }
                other => panic!("expected AmbiguousKeepRow, got {other:?}"),
            }
        }
    }

    #[test]
    fn definite_unsent_errors_and_pre_send_session_resume_timeout_restore_submission() {
        for err in [
            SubmitError::Cancelled,
            SubmitError::Stage("file too large".into()),
            SubmitError::Core(HermesError::NotConnected),
            SubmitError::Core(HermesError::Unavailable {
                message: "stale".into(),
            }),
            SubmitError::Core(HermesError::Refused {
                reason: "session_busy".into(),
                message: "busy".into(),
            }),
            SubmitError::Core(HermesError::Rpc {
                code: -32602,
                message: "invalid params".into(),
            }),
            SubmitError::Core(HermesError::Timeout {
                method: "session.resume".into(),
            }),
            SubmitError::UnexpectedStatus("rejected".into()),
        ] {
            assert!(!err.is_ambiguous(), "{err:?} must be definitely unsent");
            let mut pending = begin_submission(5, sample_draft(), true);
            on_prompt_ready(&mut pending, 2, vec![]);
            assert!(matches!(
                resolve_submit_failure(pending, err, &ChatDraft::default()),
                SubmitFailureResolution::RestoreToComposer {
                    remove_row: Some(2),
                    ..
                }
            ));
        }
    }

    #[test]
    fn gateway_remove_copies_unpair_command_only_on_success() {
        let cmd = "hermes-p2p unpair 'device-1'".to_owned();

        // Storage error (e.g. locked Keychain): clipboard MUST NOT be overwritten.
        let failed = finish_gateway_remove(
            Err("storage error: keychain locked".into()),
            Some((cmd.clone(), true)),
        );
        assert!(failed.error);
        assert!(!failed.clear_form);
        assert_eq!(failed.clipboard_command, None);

        // Success with copy=false: status mentions runnable command and --instance NAME note;
        // clipboard stays untouched.
        let ok_no_copy =
            finish_gateway_remove(Ok("Gateway removed.".into()), Some((cmd.clone(), false)));
        assert!(!ok_no_copy.error);
        assert!(ok_no_copy.clear_form);
        assert_eq!(ok_no_copy.clipboard_command, None);
        assert!(ok_no_copy.status.contains(&cmd));
        assert!(ok_no_copy.status.contains("--instance NAME"));
        assert!(!ok_no_copy.status.contains("(copied)"));

        // Success with copy=true: clipboard receives the exact runnable unpair command.
        let ok_copy =
            finish_gateway_remove(Ok("Gateway removed.".into()), Some((cmd.clone(), true)));
        assert!(!ok_copy.error);
        assert!(ok_copy.clear_form);
        assert_eq!(ok_copy.clipboard_command, Some(cmd.clone()));
        assert!(ok_copy.status.contains("(copied)"));
        assert!(ok_copy.status.contains("--instance NAME"));
    }

    #[test]
    fn push_retained_never_downgrades_maybe_sent_to_unsent_or_stashed() {
        let mut state = ChatSubmitState::default();
        let payload = draft("identical payload", &["/tmp/a.txt"]);
        let newer = draft("newer composer text", &[]);

        // 1. Payload A is cut off in flight and retained as MaybeSent.
        let attempt1 = state.next_attempt();
        state.commit_begin(attempt1, payload.clone(), true);
        let loss = state
            .on_connection_loss("Connection closed")
            .expect("must retain cut-off draft as MaybeSent");
        assert_eq!(state.retained().len(), 1);
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::MaybeSent);
        assert_eq!(state.retained()[0].reason, loss.warning);

        // 2. User manually re-types identical A and gets a pre-send Refused while composer holds B.
        //    Deduplication MUST keep MaybeSent and its warning rather than downgrading to Unsent.
        let attempt2 = state.next_attempt();
        state.commit_begin(attempt2, payload.clone(), true);
        assert!(state.on_prompt_ready(attempt2, 2, vec![]));
        let outcome = state.on_submitted(
            attempt2,
            Err(SubmitError::Core(HermesError::Refused {
                reason: "session_busy".into(),
                message: "busy".into(),
            })),
            &newer,
        );
        assert!(matches!(outcome, Some(SubmittedOutcome::Retained { .. })));
        assert_eq!(state.retained().len(), 1);
        assert_eq!(state.retained()[0].draft, payload);
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::MaybeSent);
        assert_eq!(state.retained()[0].reason, loss.warning);

        // 3. Stashed with identical payload also must not downgrade MaybeSent.
        state.push_retained(RetainedChatDraft {
            draft: payload.clone(),
            kind: RetainedChatDraftKind::Stashed,
            reason: "Saved draft".into(),
        });
        assert_eq!(state.retained().len(), 1);
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::MaybeSent);
        assert_eq!(state.retained()[0].reason, loss.warning);

        // 4. Conversely, Unsent DOES upgrade to MaybeSent when an identical payload becomes ambiguous.
        let other = draft("initially unsent", &[]);
        state.push_retained(RetainedChatDraft {
            draft: other.clone(),
            kind: RetainedChatDraftKind::Unsent,
            reason: "not connected".into(),
        });
        assert_eq!(state.retained()[1].kind, RetainedChatDraftKind::Unsent);
        state.push_retained(RetainedChatDraft {
            draft: other.clone(),
            kind: RetainedChatDraftKind::MaybeSent,
            reason: "may have already been sent".into(),
        });
        assert_eq!(state.retained().len(), 2);
        assert_eq!(state.retained()[1].kind, RetainedChatDraftKind::MaybeSent);
        assert_eq!(state.retained()[1].reason, "may have already been sent");
    }

    #[test]
    fn closing_tab_preserves_retained_drafts_across_reopen_and_clears_on_removal() {
        let mut store = DetachedChatSubmitStore::default();
        let key = ("gw-1".to_owned(), "s-1".to_owned());
        let a = draft("first unsent", &["/tmp/a.txt"]);
        let b = draft("second maybe sent", &["/tmp/b.pdf"]);

        let mut submit = ChatSubmitState::default();
        submit.push_retained(RetainedChatDraft {
            draft: a.clone(),
            kind: RetainedChatDraftKind::Unsent,
            reason: "not connected".into(),
        });
        submit.push_retained(RetainedChatDraft {
            draft: b.clone(),
            kind: RetainedChatDraftKind::MaybeSent,
            reason: "may have already been sent".into(),
        });

        // Closing the tab stashes the retained drafts without losing them.
        store.stash(key.clone(), "default".into(), submit);

        // Reopening restores the exact retained drafts, and snapshot reload keeps them intact.
        let mut reopened = store.take(&key).expect("retained drafts must survive close");
        assert_eq!(reopened.on_snapshot_reload(), None);
        assert_eq!(reopened.retained().len(), 2);
        assert_eq!(reopened.retained()[0].draft, a);
        assert_eq!(reopened.retained()[0].kind, RetainedChatDraftKind::Unsent);
        assert_eq!(reopened.retained()[1].draft, b);
        assert_eq!(reopened.retained()[1].kind, RetainedChatDraftKind::MaybeSent);
        assert!(store.take(&key).is_none());

        // Closing a tab with no retained drafts and no in-flight send leaves nothing stashed.
        store.stash(key.clone(), "default".into(), ChatSubmitState::default());
        assert!(store.take(&key).is_none());

        // Archiving/deleting a closed chat, deleting its bot, or removing its gateway clears it
        // and returns any in-flight attempt to cancel.
        let key2 = ("gw-1".to_owned(), "s-2".to_owned());
        let mut in_flight = ChatSubmitState::default();
        let attempt = in_flight.next_attempt();
        in_flight.commit_begin(attempt, a.clone(), true);
        store.stash(key2.clone(), "bot-a".into(), in_flight);
        assert_eq!(store.remove_chat(&key2), Some(attempt));
        assert!(store.take(&key2).is_none());

        let mut in_flight2 = ChatSubmitState::default();
        let attempt2 = in_flight2.next_attempt();
        in_flight2.commit_begin(attempt2, a.clone(), true);
        store.stash(key2.clone(), "bot-a".into(), in_flight2);
        assert_eq!(
            store.remove_profile("gw-1", "bot-a"),
            vec![("s-2".to_owned(), attempt2)]
        );
        assert!(store.take(&key2).is_none());

        let mut in_flight3 = ChatSubmitState::default();
        let attempt3 = in_flight3.next_attempt();
        in_flight3.commit_begin(attempt3, a, true);
        store.stash(key2.clone(), "default".into(), in_flight3);
        assert_eq!(
            store.keep_gateways(["gw-other"]),
            vec![("gw-1".to_owned(), "s-2".to_owned(), attempt3)]
        );
        assert!(store.take(&key2).is_none());
    }

    #[test]
    fn closing_tab_while_staging_lets_send_finish_and_settles_or_marks_maybe_sent_on_reopen() {
        let mut store = DetachedChatSubmitStore::default();
        let key_ok = ("gw-1".to_owned(), "s-ok".to_owned());
        let key_fail = ("gw-1".to_owned(), "s-fail".to_owned());
        let key_ambig = ("gw-1".to_owned(), "s-ambig".to_owned());
        let key_reopen = ("gw-1".to_owned(), "s-reopen".to_owned());
        let key_drop = ("gw-1".to_owned(), "s-drop".to_owned());

        let msg_ok = draft("finishes after close", &["/tmp/pic.png"]);
        let msg_fail = draft("fails staging after close", &["/tmp/huge.pdf"]);
        let msg_ambig = draft("times out after close", &["/tmp/doc.txt"]);
        let msg_reopen = draft("still staging on reopen", &["/tmp/vid.mp4"]);
        let msg_drop = draft("disconnects while closed", &["/tmp/log.txt"]);

        // 1. Tab closed while staging; send finishes cleanly -> cleared with no spurious draft.
        let mut s_ok = ChatSubmitState::default();
        let a_ok = s_ok.next_attempt();
        s_ok.commit_begin(a_ok, msg_ok, true);
        store.stash(key_ok.clone(), "default".into(), s_ok);
        assert!(store.on_prompt_ready(&key_ok, a_ok, vec![]));
        assert!(store.on_submitted(&key_ok, a_ok, Ok(())));
        assert!(store.take(&key_ok).is_none());

        // 2. Tab closed while staging; staging fails -> draft kept as Unsent for next reopen.
        let mut s_fail = ChatSubmitState::default();
        let a_fail = s_fail.next_attempt();
        s_fail.commit_begin(a_fail, msg_fail.clone(), true);
        store.stash(key_fail.clone(), "default".into(), s_fail);
        assert!(store.on_submitted(
            &key_fail,
            a_fail,
            Err(SubmitError::Stage("file too large".into())),
        ));
        let reopened_fail = store.take(&key_fail).expect("failed draft must be kept");
        assert_eq!(reopened_fail.retained().len(), 1);
        assert_eq!(reopened_fail.retained()[0].draft, msg_fail);
        assert_eq!(
            reopened_fail.retained()[0].kind,
            RetainedChatDraftKind::Unsent
        );

        // 3. Tab closed while staging; PromptReady runs then submit_prompt times out -> MaybeSent.
        let mut s_ambig = ChatSubmitState::default();
        let a_ambig = s_ambig.next_attempt();
        s_ambig.commit_begin(a_ambig, msg_ambig.clone(), true);
        store.stash(key_ambig.clone(), "default".into(), s_ambig);
        assert!(store.on_prompt_ready(&key_ambig, a_ambig, vec![]));
        assert!(store.on_submitted(
            &key_ambig,
            a_ambig,
            Err(SubmitError::Core(HermesError::Timeout {
                method: "prompt.submit".into(),
            })),
        ));
        let reopened_ambig = store.take(&key_ambig).expect("ambiguous draft must be kept");
        assert_eq!(reopened_ambig.retained().len(), 1);
        assert_eq!(reopened_ambig.retained()[0].draft, msg_ambig);
        assert_eq!(
            reopened_ambig.retained()[0].kind,
            RetainedChatDraftKind::MaybeSent
        );

        // 4. Tab closed while staging, then reopened BEFORE Submitted arrives -> snapshot reload
        //    marks it MaybeSent and returns cancel_attempt without colliding on next_attempt().
        let mut s_reopen = ChatSubmitState::default();
        let a_reopen = s_reopen.next_attempt();
        s_reopen.commit_begin(a_reopen, msg_reopen.clone(), true);
        store.stash(key_reopen.clone(), "default".into(), s_reopen);
        let mut reopened = store.take(&key_reopen).expect("in-flight submit restored");
        let loss = reopened
            .on_snapshot_reload()
            .expect("reopen during in-flight send must resolve as MaybeSent");
        assert_eq!(loss.cancel_attempt, a_reopen);
        assert!(loss.warning.contains("may have already been sent"));
        assert_eq!(reopened.retained().len(), 1);
        assert_eq!(reopened.retained()[0].draft, msg_reopen);
        assert_eq!(
            reopened.retained()[0].kind,
            RetainedChatDraftKind::MaybeSent
        );
        assert!(reopened.next_attempt() > a_reopen);

        // 5. Gateway disconnects while tab is closed and staging -> cancels and retains MaybeSent.
        let mut s_drop = ChatSubmitState::default();
        let a_drop = s_drop.next_attempt();
        s_drop.commit_begin(a_drop, msg_drop.clone(), true);
        store.stash(key_drop.clone(), "default".into(), s_drop);
        assert_eq!(
            store.on_gateway_disconnect("gw-1", "socket lost"),
            vec![("s-drop".to_owned(), a_drop)]
        );
        let reopened_drop = store.take(&key_drop).expect("disconnected draft retained");
        assert_eq!(reopened_drop.retained().len(), 1);
        assert_eq!(reopened_drop.retained()[0].draft, msg_drop);
        assert_eq!(
            reopened_drop.retained()[0].kind,
            RetainedChatDraftKind::MaybeSent
        );
    }

    #[test]
    fn recover_unsent_text_restores_empty_composer_and_retains_when_busy() {
        let mut state = ChatSubmitState::default();
        let notice = "Couldn't resend; the message was undone.".to_owned();
        let restored = state.recover_unsent_text(
            "undone retry".into(),
            notice.clone(),
            &ChatDraft::default(),
        );
        assert_eq!(restored, Some(ChatDraft::new("undone retry".into(), vec![])));
        assert!(state.retained().is_empty());

        let busy = ChatDraft::new("newer draft".into(), vec![PathBuf::from("later.txt")]);
        let retained = state.recover_unsent_text("undone retry".into(), notice.clone(), &busy);
        assert!(retained.is_none());
        assert_eq!(state.retained().len(), 1);
        assert_eq!(
            state.retained()[0].draft,
            ChatDraft::new("undone retry".into(), vec![])
        );
        assert_eq!(state.retained()[0].kind, RetainedChatDraftKind::Unsent);
        assert_eq!(state.retained()[0].reason, notice);
    }
}
