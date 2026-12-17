//! In-memory OS deep-link queue, deduplication, frontmost-window routing, and non-destructive
//! form-occupancy state machine for `hermes-p2p://pair?code=...` links (D3 / D9 / E1).
//!
//! Security properties:
//! - Incoming URL strings are parsed immediately via `parse_p2p_pair_link(_at)` into an opaque
//!   `P2pPairingInput` (`P2pInviteSecret`); the raw URL string is never retained, persisted,
//!   logged, or echoed in error messages.
//! - Duplicate OS URL deliveries for the same `(invite_id, server_key)` within a short window
//!   are coalesced so double delivery never creates duplicate prompts.
//! - Early URLs received before a window finishes initializing are queued in memory (bounded) and
//!   drained as soon as the first window registers.
//! - When multiple windows exist, URLs route to the frontmost (most recently activated) live
//!   window.
//! - Pure routing rules (`decide_route`) guarantee a newly arrived invite never silently replaces
//!   one already ready under an enabled Pair button or interrupts an active pairing.

use std::{
    collections::VecDeque,
    fmt,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hermes_core::{P2pPairingInput, parse_p2p_pair_link_at};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// Maximum queued early links kept in memory before a window attaches.
pub const MAX_PENDING_LINKS: usize = 8;
/// Coalescing window for duplicate OS URL deliveries of the same invite or error.
pub const DEDUPE_WINDOW: Duration = Duration::from_secs(2);

/// Where a pairing invite entered the desktop add-gateway flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingSource {
    /// Typed or pasted as text directly in the P2P invite form.
    Manual,
    /// Decoded in memory from a pasted, dropped, or chosen QR image.
    Image,
    /// Scanned live from the Mac camera panel.
    Camera,
    /// Opened externally via the `hermes-p2p://pair` OS URL scheme (`Application::on_open_urls`).
    ExternalLink,
}

impl PairingSource {
    pub fn is_external_link(self) -> bool {
        matches!(self, Self::ExternalLink)
    }

    pub fn loaded_badge(self) -> &'static str {
        match self {
            Self::Manual => "Entered manually",
            Self::Image => "Loaded from QR image",
            Self::Camera => "Scanned with camera",
            Self::ExternalLink => "Opened from external link",
        }
    }
}

/// Secret-free identity of a parsed invite used for deduplication and occupancy checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveInviteKey {
    pub invite_id: String,
    pub server_key: String,
}

impl ActiveInviteKey {
    pub fn of(input: &P2pPairingInput) -> Self {
        Self {
            invite_id: input.preview.invite_id.clone(),
            server_key: input.preview.server_key.clone(),
        }
    }
}

/// Parsed result of an external `hermes-p2p://` URL delivered by the OS.
///
/// Never retains the raw URL string; `Debug` is redacted through `P2pPairingInput`.
#[derive(Clone)]
pub enum IncomingPairLink {
    Valid(P2pPairingInput),
    Error { code: String, message: String },
}

impl fmt::Debug for IncomingPairLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Valid(input) => f.debug_tuple("Valid").field(input).finish(),
            Self::Error { code, message } => f
                .debug_struct("Error")
                .field("code", code)
                .field("message", message)
                .finish(),
        }
    }
}

impl IncomingPairLink {
    pub fn key(&self) -> Option<ActiveInviteKey> {
        match self {
            Self::Valid(input) => Some(ActiveInviteKey::of(input)),
            Self::Error { .. } => None,
        }
    }
}

/// Opaque identifier of a registered desktop window sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowSlotId(pub u64);

/// Current state of Settings / the gateway form when a new external invite/scan arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormOccupancy<'a> {
    /// Safe to open/populate the add-P2P form directly.
    Ready,
    /// Settings has unrelated work in progress (in-flight request, open confirmation modal, open
    /// sub-editor like SOUL.md/Rename, or unsaved config edits) that an external link MUST NOT wipe.
    SettingsBusy,
    /// A P2P redemption is already running.
    PairingInFlight,
    /// The add-P2P form already has a valid invite ready under an enabled Pair button.
    HasValidInvite(&'a ActiveInviteKey),
    /// The user is currently editing an existing saved gateway (or unsaved Direct/SSH draft).
    EditingSavedGateway,
}

/// Non-destructive action the UI must take when a new invite or link error arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteDecision {
    /// Open Settings → Gateways → Add Gateway (P2P) and load the invite/error (never auto-redeem).
    Load,
    /// Identical invite is already loaded under Pair; bring window to front without losing edits.
    DuplicateNoOp,
    /// Another invite is ready (or a saved gateway is open); keep it intact and prompt the user
    /// before replacing.
    PromptReplace,
    /// A pairing redemption is in flight; keep it running and show a non-destructive notice.
    BusyNotice(&'static str),
    /// Unrelated Settings work (confirm prompt, editor, unsaved config, or in-flight request) is
    /// open; preserve all Settings state and show a non-destructive notice / deferred-open banner.
    DeferWhileBusy(&'static str),
    /// An invalid link arrived while Settings is busy or a valid invite / gateway editor is open;
    /// surface the fixed error notice without discarding the open state.
    ErrorNoticeWithoutReplacing,
}

impl RouteDecision {
    /// True when routing an incoming invite updates or confirms the P2P form's invite state
    /// (loading, deduplicating, or prompting replacement) and therefore MUST cancel any in-flight
    /// QR image decode so a late decode completion cannot overwrite it (Claude 3).
    pub const fn cancels_active_image_decode(self) -> bool {
        matches!(self, Self::Load | Self::DuplicateNoOp | Self::PromptReplace)
    }
}

pub const BUSY_PAIRING_NOTICE: &str =
    "A pairing is already in progress. Wait for it to finish before opening another invite.";
pub const BUSY_SETTINGS_NOTICE: &str =
    "A pairing link was opened while you have unfinished work in Settings.";

/// Pure D3 routing policy: never silently replace a valid invite under an enabled Pair button,
/// never wipe unrelated Settings work, never interrupt an in-flight pairing, and coalesce
/// duplicate deliveries of the active invite.
pub fn decide_route(
    occupancy: FormOccupancy<'_>,
    incoming_is_valid: bool,
    incoming_key: Option<&ActiveInviteKey>,
) -> RouteDecision {
    match occupancy {
        FormOccupancy::PairingInFlight => RouteDecision::BusyNotice(BUSY_PAIRING_NOTICE),
        FormOccupancy::SettingsBusy => {
            if incoming_is_valid {
                RouteDecision::DeferWhileBusy(BUSY_SETTINGS_NOTICE)
            } else {
                RouteDecision::ErrorNoticeWithoutReplacing
            }
        }
        FormOccupancy::HasValidInvite(active) => {
            if !incoming_is_valid {
                RouteDecision::ErrorNoticeWithoutReplacing
            } else if incoming_key == Some(active) {
                RouteDecision::DuplicateNoOp
            } else {
                RouteDecision::PromptReplace
            }
        }
        FormOccupancy::EditingSavedGateway => {
            if incoming_is_valid {
                RouteDecision::PromptReplace
            } else {
                RouteDecision::ErrorNoticeWithoutReplacing
            }
        }
        FormOccupancy::Ready => RouteDecision::Load,
    }
}

/// Policy decision when the manual P2P invite field observer fires (`invite_changed`), ensuring
/// selection/cursor-click notifications never clear loaded confirmations and keyboard paste or
/// typing into the invite input NEVER silently bypasses confirmation replacement protection or
/// flips `source` / `make_active` on a loaded invite (Codex 2 / Codex 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteEditDecision {
    /// Non-text notification (cursor click, selection, scroll, or programmatic sync) -> ignore.
    IgnoreNonTextEvent,
    /// Field cleared while the loaded invite lived in the text field -> clear `parsed` and errors.
    ClearManual,
    /// Field is empty while a confirmation is loaded independently of field text (ExternalLink,
    /// Image, Camera, or a Manual invite installed via Replace) -> keep it intact.
    KeepLoadedIndependent,
    /// Load the newly entered/pasted invite as Manual (no valid invite was loaded yet).
    LoadManual,
    /// Identical invite to the one already loaded -> preserve current confirmation, source, and
    /// `make_active` without overwriting.
    DuplicateKeepCurrent,
    /// A different valid invite arrived while a valid invite is already loaded -> keep the current
    /// confirmation, source, and `make_active` intact and prompt `Keep current` / `Replace`.
    PromptReplaceKeepCurrent,
    /// Invalid text entered while no independently loaded valid invite is present -> show inline error.
    ShowManualError,
    /// Invalid text entered/pasted while an independently loaded valid invite is present ->
    /// preserve the loaded invite and show a non-destructive error notice.
    ShowErrorKeepCurrent,
}

impl InviteEditDecision {
    /// True when a text edit or paste in the invite field loads, duplicates, prompts replacement,
    /// or surfaces a text parse error and therefore MUST cancel any running QR image decode
    /// (bumping its generation) so a late decode result cannot clobber the form (Claude 3).
    pub const fn cancels_active_image_decode(self) -> bool {
        matches!(
            self,
            Self::LoadManual
                | Self::DuplicateKeepCurrent
                | Self::PromptReplaceKeepCurrent
                | Self::ShowManualError
                | Self::ShowErrorKeepCurrent
        )
    }
}

pub fn decide_invite_field_edit(
    text_changed: bool,
    loaded_independently: bool,
    current_valid_key: Option<&ActiveInviteKey>,
    incoming_is_empty: bool,
    incoming_valid_key: Option<&ActiveInviteKey>,
) -> InviteEditDecision {
    if !text_changed {
        return InviteEditDecision::IgnoreNonTextEvent;
    }
    if incoming_is_empty {
        return if loaded_independently && current_valid_key.is_some() {
            InviteEditDecision::KeepLoadedIndependent
        } else {
            InviteEditDecision::ClearManual
        };
    }
    match (current_valid_key, incoming_valid_key) {
        (Some(active), Some(incoming)) => {
            if active == incoming {
                InviteEditDecision::DuplicateKeepCurrent
            } else {
                InviteEditDecision::PromptReplaceKeepCurrent
            }
        }
        (Some(_), None) => {
            if loaded_independently {
                InviteEditDecision::ShowErrorKeepCurrent
            } else {
                InviteEditDecision::ShowManualError
            }
        }
        (None, Some(_)) => InviteEditDecision::LoadManual,
        (None, None) => InviteEditDecision::ShowManualError,
    }
}

/// Pure policy deciding whether the P2P add-gateway form should claim keyboard focus so `⌘V`
/// image/code paste works immediately — including when Settings reopens or switches back to
/// Gateways with a retained P2P form, or after dismissing a replacement banner (Codex 4 / Agy 4).
pub const fn should_focus_p2p_form(
    on_gateways_page: bool,
    has_confirm_modal: bool,
    has_new_p2p_form: bool,
    has_pending_result: bool,
) -> bool {
    on_gateways_page && !has_confirm_modal && has_new_p2p_form && !has_pending_result
}

/// Which paste path `⌘V` on the P2P add-gateway form must take based on current focus.
///
/// The image / file QR import path applies ONLY when the P2P form itself (`p2p_focus`) has focus
/// or no text field is focused (or when the user clicks the Paste button). Whenever any text field
/// (`Gateway name`, `Operator name`, or `Invite code or QR`) has keyboard focus, `⌘V` stays
/// strictly text-only even if an image is also on the pasteboard (Claude 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P2pPasteTarget {
    /// No text field is focused (the P2P form itself or a non-text button/switch has focus):
    /// allow full P2P paste (Finder image file, clipboard QR image, or invite text).
    FormImageOrText,
    /// The invite text field has focus while a valid invite is already loaded:
    /// text-only paste routed through confirmation replacement protection (never enters image path).
    InviteFieldProtectedText,
    /// The invite text field has focus and no valid invite is loaded yet:
    /// text-only paste directly into the invite field (never enters image path).
    InviteFieldText,
    /// Another text field (`Gateway name` or `Operator name`) has focus:
    /// text-only paste directly into that field (never enters image path).
    OtherTextField,
}

impl P2pPasteTarget {
    /// True only when the P2P image/file paste path may run for this focus state.
    pub const fn allows_image_path(self) -> bool {
        matches!(self, Self::FormImageOrText)
    }
}

/// Pure focus-routing policy for `⌘V` inside the P2P add-gateway form (Claude 4).
pub const fn decide_p2p_paste_target(
    invite_focused: bool,
    other_text_field_focused: bool,
    has_active_invite: bool,
) -> P2pPasteTarget {
    if other_text_field_focused {
        P2pPasteTarget::OtherTextField
    } else if invite_focused {
        if has_active_invite {
            P2pPasteTarget::InviteFieldProtectedText
        } else {
            P2pPasteTarget::InviteFieldText
        }
    } else {
        P2pPasteTarget::FormImageOrText
    }
}

/// Monotonic form-identity + request-generation ticket for async QR image decodes (Codex 5).
///
/// Prevents a cancelled/late image decode from an earlier `GatewayForm` from matching a newly
/// reopened form's first request and clearing its scanning state or populating its confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageDecodeTicket {
    pub form_id: u64,
    pub request_id: u64,
}

#[derive(Debug, Default)]
pub struct ImageDecodeGuard {
    next_form_id: u64,
    next_request_id: u64,
}

impl ImageDecodeGuard {
    pub const fn new() -> Self {
        Self {
            next_form_id: 0,
            next_request_id: 0,
        }
    }

    pub fn next_form_id(&mut self) -> u64 {
        self.next_form_id = self.next_form_id.wrapping_add(1).max(1);
        self.next_form_id
    }

    pub fn next_ticket(&mut self, form_id: u64) -> ImageDecodeTicket {
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        ImageDecodeTicket {
            form_id,
            request_id: self.next_request_id,
        }
    }

    pub fn matches(
        active_form_id: u64,
        active_ticket: Option<ImageDecodeTicket>,
        completed: ImageDecodeTicket,
    ) -> bool {
        active_form_id == completed.form_id && active_ticket == Some(completed)
    }
}

/// Per-form state for an in-flight async QR image decode, pairing its monotonic
/// [`ImageDecodeTicket`], cooperative cancellation flag, and generation counter.
///
/// Cancelling (e.g. when pasted or typed text loads or prompts replacement for an invite) sets the
/// worker's cancellation flag, clears the active ticket, and bumps `generation` so any late
/// completion is discarded (Claude 3).
#[derive(Debug, Default)]
pub struct ActiveImageDecode {
    current: Option<(ImageDecodeTicket, Arc<AtomicBool>)>,
    generation: u64,
}

impl ActiveImageDecode {
    pub const fn new() -> Self {
        Self {
            current: None,
            generation: 0,
        }
    }

    /// True while an image decode is actively running for this form.
    pub fn is_active(&self) -> bool {
        self.current.is_some()
    }

    /// Monotonic generation bumped every time an image decode starts or is cancelled.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Clone of the currently active decode's cancellation token, if any.
    pub fn active_cancel_token(&self) -> Option<Arc<AtomicBool>> {
        self.current.as_ref().map(|(_, cancel)| cancel.clone())
    }

    /// Start a new image decode for `form_id`, bumping the generation and returning its ticket and
    /// cooperative cancellation flag.
    pub fn start(
        &mut self,
        guard: &mut ImageDecodeGuard,
        form_id: u64,
    ) -> (ImageDecodeTicket, Arc<AtomicBool>) {
        if let Some((_, prev_cancel)) = self.current.take() {
            prev_cancel.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let ticket = guard.next_ticket(form_id);
        let cancel = Arc::new(AtomicBool::new(false));
        self.current = Some((ticket, cancel.clone()));
        (ticket, cancel)
    }

    /// Cancel any in-flight image decode owned by this form, bumping `generation`, setting its
    /// `AtomicBool` cancel flag, and returning that token so a user-initiated image replacement
    /// can exclude its own cancelled slot from the draining-worker gate.
    pub fn cancel_returning_token(&mut self) -> Option<Arc<AtomicBool>> {
        let cancelled = self.current.take().map(|(_, cancel)| {
            cancel.store(true, Ordering::Release);
            cancel
        });
        if cancelled.is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
        cancelled
    }

    /// Cancel any in-flight image decode owned by this form, returning `true` if one was active.
    pub fn cancel(&mut self) -> bool {
        self.cancel_returning_token().is_some()
    }

    /// Consume the active decode slot iff `completed` still matches `form_id` and the active
    /// ticket (returns `false` for cancelled, timed-out, or stale-form completions).
    pub fn take_if_matches(&mut self, form_id: u64, completed: ImageDecodeTicket) -> bool {
        let active_ticket = self.current.as_ref().map(|(t, _)| *t);
        if ImageDecodeGuard::matches(form_id, active_ticket, completed) {
            self.current = None;
            true
        } else {
            false
        }
    }
}

/// In-memory queue and frontmost-window router for OS `on_open_urls` deliveries.
pub struct PairLinkRouter {
    pending: VecDeque<IncomingPairLink>,
    windows: Vec<(WindowSlotId, UnboundedSender<IncomingPairLink>)>,
    active_window: Option<WindowSlotId>,
    recent_valid: VecDeque<(ActiveInviteKey, Instant)>,
    recent_errors: VecDeque<(String, Instant)>,
    next_window_id: u64,
}

impl Default for PairLinkRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl PairLinkRouter {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            windows: Vec::new(),
            active_window: None,
            recent_valid: VecDeque::new(),
            recent_errors: VecDeque::new(),
            next_window_id: 1,
        }
    }

    /// Number of early links currently buffered waiting for a window to attach.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Parse incoming OS URLs immediately via `parse_p2p_pair_link_at`, deduplicate repeats, and
    /// route to the frontmost live window (or buffer in memory until a window registers).
    pub fn enqueue_urls_at(
        &mut self,
        urls: Vec<String>,
        now_unix_secs: u64,
        now_instant: Instant,
    ) {
        self.prune_recent(now_instant);
        self.prune_closed_windows();

        for url in urls {
            if url.trim().is_empty() {
                continue;
            }
            let item = match parse_p2p_pair_link_at(url, now_unix_secs) {
                Ok(parsed) => {
                    let key = ActiveInviteKey::of(&parsed);
                    if self.is_duplicate_valid(&key, now_instant) {
                        continue;
                    }
                    self.record_recent_valid(key, now_instant);
                    IncomingPairLink::Valid(parsed)
                }
                Err(err) => {
                    let code = err.code();
                    let message = err.message().to_owned();
                    if self.is_duplicate_error(&code, now_instant) {
                        continue;
                    }
                    self.record_recent_error(code.clone(), now_instant);
                    IncomingPairLink::Error { code, message }
                }
            };
            self.deliver_or_buffer(item);
        }
    }

    /// Register a window sink, mark it active, and immediately flush any queued cold-launch links
    /// into its receiver in FIFO order.
    pub fn register_window(&mut self) -> (WindowSlotId, UnboundedReceiver<IncomingPairLink>) {
        self.prune_closed_windows();
        let id = WindowSlotId(self.next_window_id);
        self.next_window_id = self.next_window_id.wrapping_add(1).max(1);
        let (tx, rx) = unbounded_channel();
        while let Some(item) = self.pending.pop_front() {
            if let Err(send_err) = tx.send(item) {
                self.pending.push_front(send_err.0);
                break;
            }
        }
        self.windows.push((id, tx));
        self.active_window = Some(id);
        (id, rx)
    }

    /// Record that `id` became the frontmost active window.
    pub fn mark_window_active(&mut self, id: WindowSlotId) {
        self.prune_closed_windows();
        if self.windows.iter().any(|(slot, _)| *slot == id) {
            self.active_window = Some(id);
        }
    }

    /// Remove a closing/released window from routing.
    pub fn unregister_window(&mut self, id: WindowSlotId) {
        self.windows.retain(|(slot, _)| *slot != id);
        if self.active_window == Some(id) {
            self.active_window = self.windows.last().map(|(slot, _)| *slot);
        }
    }

    fn deliver_or_buffer(&mut self, mut item: IncomingPairLink) {
        // Try active (frontmost) window first, then fall back to most recently registered live
        // window if the active channel closed concurrently.
        while !self.windows.is_empty() {
            let idx = self
                .active_window
                .and_then(|active| self.windows.iter().position(|(slot, _)| *slot == active))
                .unwrap_or(self.windows.len() - 1);
            match self.windows[idx].1.send(item) {
                Ok(()) => return,
                Err(send_err) => {
                    item = send_err.0;
                    let removed = self.windows.remove(idx).0;
                    if self.active_window == Some(removed) {
                        self.active_window = self.windows.last().map(|(slot, _)| *slot);
                    }
                }
            }
        }

        if self.pending.len() >= MAX_PENDING_LINKS {
            self.pending.pop_front();
        }
        self.pending.push_back(item);
    }

    fn prune_closed_windows(&mut self) {
        self.windows.retain(|(_, tx)| !tx.is_closed());
        if let Some(active) = self.active_window
            && !self.windows.iter().any(|(slot, _)| *slot == active)
        {
            self.active_window = self.windows.last().map(|(slot, _)| *slot);
        }
    }

    fn prune_recent(&mut self, now: Instant) {
        while let Some((_, at)) = self.recent_valid.front() {
            if now.saturating_duration_since(*at) >= DEDUPE_WINDOW {
                self.recent_valid.pop_front();
            } else {
                break;
            }
        }
        while let Some((_, at)) = self.recent_errors.front() {
            if now.saturating_duration_since(*at) >= DEDUPE_WINDOW {
                self.recent_errors.pop_front();
            } else {
                break;
            }
        }
    }

    fn is_duplicate_valid(&self, key: &ActiveInviteKey, now: Instant) -> bool {
        let in_recent = self
            .recent_valid
            .iter()
            .any(|(seen, at)| seen == key && now.saturating_duration_since(*at) < DEDUPE_WINDOW);
        let in_pending = self
            .pending
            .iter()
            .any(|queued| queued.key().as_ref() == Some(key));
        in_recent || in_pending
    }

    fn record_recent_valid(&mut self, key: ActiveInviteKey, now: Instant) {
        if self.recent_valid.len() >= MAX_PENDING_LINKS * 2 {
            self.recent_valid.pop_front();
        }
        self.recent_valid.push_back((key, now));
    }

    fn is_duplicate_error(&self, code: &str, now: Instant) -> bool {
        self.recent_errors
            .iter()
            .any(|(seen, at)| seen == code && now.saturating_duration_since(*at) < DEDUPE_WINDOW)
    }

    fn record_recent_error(&mut self, code: String, now: Instant) {
        if self.recent_errors.len() >= MAX_PENDING_LINKS * 2 {
            self.recent_errors.pop_front();
        }
        self.recent_errors.push_back((code, now));
    }
}

static ROUTER: OnceLock<Mutex<PairLinkRouter>> = OnceLock::new();

fn router() -> &'static Mutex<PairLinkRouter> {
    ROUTER.get_or_init(|| Mutex::new(PairLinkRouter::new()))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Called from GPUI's `Application::on_open_urls`. Immediately parses and drops raw URL strings.
pub fn enqueue_urls(urls: Vec<String>) {
    let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
    guard.enqueue_urls_at(urls, unix_now_secs(), Instant::now());
}

/// Register a desktop window to receive queued and future `hermes-p2p://` URLs.
pub fn register_window() -> (WindowSlotId, UnboundedReceiver<IncomingPairLink>) {
    let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
    guard.register_window()
}

/// Update which desktop window is frontmost for subsequent OS URL deliveries.
pub fn mark_window_active(id: WindowSlotId) {
    let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
    guard.mark_window_active(id);
}

/// Unregister a desktop window when it closes or releases.
pub fn unregister_window(id: WindowSlotId) {
    let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
    guard.unregister_window(id);
}
