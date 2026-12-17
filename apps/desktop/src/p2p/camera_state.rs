//! Portable state machine for the macOS live QR camera scanner (D3 / D9 / E2).
//!
//! Enforces the security and lifecycle invariants without AppKit or AVFoundation so Linux tests
//! exercise every transition:
//! - Strictly one Vision barcode request in flight at a time (`try_begin_frame` / RAII permit).
//! - Latched single-terminal lifecycle (`Running` → `Decoded` or `Stopped`) so late camera frames
//!   are always discarded after a valid decode, Esc/Cancel, panel close, app backgrounding, or
//!   quit.
//! - Single-owner session registry (`CameraSessionRegistry`) guaranteeing **exactly one** terminal
//!   `CameraEvent` per session even under decode-vs-cancel races, and per-session `stop_session`
//!   isolation so one window's drop never stops another window's camera.
//! - Foreground/window eligibility checks so an async TCC permission grant never starts capture
//!   while the app or originating window is inactive, hidden, or miniaturized.
//! - Debounced, fixed-text status hints for non-Hermes / invalid QRs that never echo raw QR data.
//! - Redacting `Debug` implementations that never expose invite bearer secrets.

use std::{
    fmt,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::mpsc::UnboundedSender;

use super::qr_image::{self, QrDecodeResult, QrImageError};

/// Shown inline when macOS camera permission is denied or restricted (D9 / E2).
pub const CAMERA_PERMISSION_DENIED_HINT: &str =
    "Camera access is turned off for Angelos. Open System Settings → Privacy & Security → Camera \
     to allow it, or paste, drop, or choose a QR screenshot instead.";

/// Shown inline when the Mac has no available video capture device.
pub const CAMERA_NO_DEVICE_HINT: &str =
    "No camera is available on this Mac. Paste, drop, or choose a QR screenshot instead.";

/// Deep link that opens macOS System Settings directly to Privacy & Security → Camera.
pub const CAMERA_SYSTEM_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera";

/// Floating scanner panel window title.
pub const CAMERA_SCANNER_TITLE: &str = "Scan Pairing QR Code";

/// Default instructional status text inside the scanner panel.
pub const CAMERA_SCANNER_PROMPT: &str =
    "Hold a Hermes pairing QR code in front of your camera. Press Esc to cancel.";

/// Shown inline if a camera scan could not start because Angelos was not active in the foreground
/// (for example, if focus moved elsewhere during the macOS camera permission prompt).
pub const CAMERA_BACKGROUND_START_HINT: &str =
    "Camera scanner did not start because Angelos was not in the foreground. \
     Click Scan QR to try again.";

/// Grace window after a `NotDetermined` TCC camera grant for AppKit to finish reactivating
/// Angelos before aborting with [`CAMERA_BACKGROUND_START_HINT`] (Agy 2).
pub const TCC_REACTIVATION_GRACE: Duration = Duration::from_millis(1_500);

/// Short follow-up re-check interval while waiting for AppKit reactivation after a TCC grant.
pub const TCC_REACTIVATION_RECHECK: Duration = Duration::from_millis(150);

/// Debounce interval for repeated non-Hermes or malformed QR status messages in the scanner UI.
pub const INVALID_QR_DEBOUNCE: Duration = Duration::from_millis(1_500);

const STATE_RUNNING: u8 = 0;
const STATE_DECODED: u8 = 1;
const STATE_STOPPED: u8 = 2;

/// Events sent from the native camera scanner session back to Settings.
pub enum CameraEvent {
    /// Capture session has already stopped; ready to show the D3 confirmation or multi-QR picker.
    Decoded {
        session_id: u64,
        result: QrDecodeResult,
    },
    /// macOS denied or restricted camera permission.
    PermissionDenied { session_id: u64 },
    /// No camera device or capture session setup failed (fixed/sanitized user-facing text).
    Unavailable { session_id: u64, message: String },
    /// Scanner was cancelled via Esc, Cancel, panel close, app backgrounding, or explicit stop.
    Cancelled { session_id: u64 },
}

impl fmt::Debug for CameraEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decoded { session_id, result } => f
                .debug_struct("Decoded")
                .field("session_id", session_id)
                .field("result", result)
                .finish(),
            Self::PermissionDenied { session_id } => f
                .debug_struct("PermissionDenied")
                .field("session_id", session_id)
                .finish(),
            Self::Unavailable {
                session_id,
                message,
            } => f
                .debug_struct("Unavailable")
                .field("session_id", session_id)
                .field("message", message)
                .finish(),
            Self::Cancelled { session_id } => f
                .debug_struct("Cancelled")
                .field("session_id", session_id)
                .finish(),
        }
    }
}

/// Decision produced by [`CameraFrameGate::finish_frame`] after Vision scans one video frame.
pub enum CameraFrameAction {
    /// Keep scanning; nothing new to report to the user.
    Continue,
    /// Valid Hermes invite(s) found; the gate is now permanently latched to `Decoded` and the
    /// caller MUST stop `AVCaptureSession` before delivering the result to the confirmation UI.
    Decoded(QrDecodeResult),
    /// Non-Hermes or invalid Hermes QR detected (debounced); update the scanner status label.
    StatusHint(String),
}

impl fmt::Debug for CameraFrameAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Continue => f.write_str("Continue"),
            Self::Decoded(result) => f.debug_tuple("Decoded").field(result).finish(),
            Self::StatusHint(msg) => f.debug_tuple("StatusHint").field(msg).finish(),
        }
    }
}

/// RAII token representing the single in-flight Vision request permitted by [`CameraFrameGate`].
pub struct CameraFramePermit<'a> {
    gate: &'a CameraFrameGate,
}

impl Drop for CameraFramePermit<'_> {
    fn drop(&mut self) {
        self.gate.in_flight.store(false, Ordering::Release);
    }
}

/// Thread-safe per-session frame gate shared across AVFoundation's sample-buffer queue, capture
/// control queue, and the AppKit main thread.
pub struct CameraFrameGate {
    lifecycle: AtomicU8,
    in_flight: AtomicBool,
    last_hint: Mutex<Option<(String, Instant)>>,
}

impl Default for CameraFrameGate {
    fn default() -> Self {
        Self::new()
    }
}

impl CameraFrameGate {
    pub fn new() -> Self {
        Self {
            lifecycle: AtomicU8::new(STATE_RUNNING),
            in_flight: AtomicBool::new(false),
            last_hint: Mutex::new(None),
        }
    }

    /// True while the scanner session is still active (neither decoded nor stopped).
    pub fn is_active(&self) -> bool {
        self.lifecycle.load(Ordering::Acquire) == STATE_RUNNING
    }

    /// True if a Vision barcode request is currently executing.
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Attempts to claim the single in-flight Vision slot for an incoming camera frame.
    ///
    /// Returns `None` if the session has already stopped/decoded or if another frame is currently
    /// being processed by Vision.
    pub fn try_begin_frame(&self) -> Option<CameraFramePermit<'_>> {
        if !self.is_active() {
            return None;
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        let permit = CameraFramePermit { gate: self };
        // Re-check lifecycle after claiming the slot in case stop() raced concurrently.
        if !self.is_active() {
            drop(permit);
            return None;
        }
        Some(permit)
    }

    /// Classifies Vision QR payload strings from one frame via the single core parser and enforces
    /// stop-on-valid-decode, late-result discard, and invalid-QR hint debouncing.
    pub fn finish_frame<S: AsRef<str>>(
        &self,
        permit: CameraFramePermit<'_>,
        payloads: &[S],
        now_unix_secs: u64,
        now_instant: Instant,
    ) -> CameraFrameAction {
        let action = if !self.is_active() || payloads.is_empty() {
            CameraFrameAction::Continue
        } else {
            match qr_image::classify_qr_payloads_ref(payloads, now_unix_secs) {
                Ok(decoded) => {
                    // Latch Running -> Decoded atomically. If the user cancelled/closed/quit while
                    // Vision was running, discard the late decode completely.
                    if self
                        .lifecycle
                        .compare_exchange(
                            STATE_RUNNING,
                            STATE_DECODED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        CameraFrameAction::Decoded(decoded)
                    } else {
                        CameraFrameAction::Continue
                    }
                }
                Err(QrImageError::NoQrFound) => CameraFrameAction::Continue,
                Err(err) => {
                    if !self.is_active() {
                        CameraFrameAction::Continue
                    } else {
                        let msg = err.message();
                        let mut guard = self
                            .last_hint
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        let duplicate_recent = guard.as_ref().is_some_and(|(prev, at)| {
                            prev == &msg
                                && now_instant.saturating_duration_since(*at) < INVALID_QR_DEBOUNCE
                        });
                        if duplicate_recent {
                            CameraFrameAction::Continue
                        } else {
                            *guard = Some((msg.clone(), now_instant));
                            CameraFrameAction::StatusHint(msg)
                        }
                    }
                }
            }
        };
        drop(permit);
        action
    }

    /// Transitions the session from `Running` to `Stopped` (Esc, Cancel, close, background, quit).
    ///
    /// Returns `true` strictly for the first caller that stops an active session, and `false` if
    /// the session already decoded a valid invite or was already stopped.
    pub fn mark_stopped(&self) -> bool {
        self.lifecycle
            .compare_exchange(
                STATE_RUNNING,
                STATE_STOPPED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }
}

/// Ownership slot for the single active camera session, generic over the platform capture handle
/// `H` so Linux unit tests exercise the exact decode-vs-cancel and per-session stop transitions.
pub struct ActiveCameraSession<H> {
    pub session_id: u64,
    pub gate: Arc<CameraFrameGate>,
    pub sender: UnboundedSender<CameraEvent>,
    pub handle: Option<H>,
}

impl<H> ActiveCameraSession<H> {
    /// Cancels this session and emits `CameraEvent::Cancelled` unconditionally.
    ///
    /// Because the caller exclusively owns `self` (having removed it from
    /// [`CameraSessionRegistry`]), `take_for_decode` can no longer obtain `self` to emit
    /// `Decoded`. Emitting `Cancelled` unconditionally guarantees **exactly one** terminal event
    /// even when a cancel races right after `CameraFrameGate::finish_frame` latched `Decoded`.
    pub fn cancel_and_take_handle(self) -> Option<H> {
        self.gate.mark_stopped();
        let _ = self.sender.send(CameraEvent::Cancelled {
            session_id: self.session_id,
        });
        self.handle
    }

    /// Fails this session with a specific terminal error event (`PermissionDenied` / `Unavailable`).
    pub fn fail_and_take_handle(self, event: CameraEvent) -> Option<H> {
        self.gate.mark_stopped();
        let _ = self.sender.send(event);
        self.handle
    }

    /// Transfers ownership of the sender and capture handle to the decode finalizer so the
    /// platform capture session can be stopped synchronously **before** emitting `Decoded`.
    pub fn into_decode_parts(self) -> (UnboundedSender<CameraEvent>, Option<H>) {
        (self.sender, self.handle)
    }
}

/// Single-slot registry managing the active camera session across threads.
pub struct CameraSessionRegistry<H> {
    active: Option<ActiveCameraSession<H>>,
}

impl<H> Default for CameraSessionRegistry<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H> CameraSessionRegistry<H> {
    pub const fn new() -> Self {
        Self { active: None }
    }

    /// Replaces any prior active session, returning the displaced session so the caller stops its
    /// capture handle and emits `Cancelled`.
    pub fn install(&mut self, session: ActiveCameraSession<H>) -> Option<ActiveCameraSession<H>> {
        self.active.replace(session)
    }

    /// Returns the gate if `session_id` is still the current active session.
    pub fn active_gate_if_current(&self, session_id: u64) -> Option<Arc<CameraFrameGate>> {
        self.active
            .as_ref()
            .filter(|a| a.session_id == session_id && a.gate.is_active())
            .map(|a| a.gate.clone())
    }

    /// Returns `true` strictly when `session_id` is still the current active session and has not
    /// yet attached a capture handle (i.e. still waiting for TCC permission or reactivation).
    pub fn has_unattached_active_session(&self, session_id: u64) -> bool {
        self.active.as_ref().is_some_and(|a| {
            a.session_id == session_id && a.gate.is_active() && a.handle.is_none()
        })
    }

    /// Attaches a platform capture handle only if `session_id` is still current and active.
    pub fn attach_handle_if_current(&mut self, session_id: u64, handle: H) -> Result<(), H> {
        if let Some(active) = self
            .active
            .as_mut()
            .filter(|a| a.session_id == session_id && a.gate.is_active())
        {
            active.handle = Some(handle);
            Ok(())
        } else {
            Err(handle)
        }
    }

    /// Removes and returns whatever session is currently active (used on app quit / new `start`).
    pub fn take_any(&mut self) -> Option<ActiveCameraSession<H>> {
        self.active.take()
    }

    /// Removes and returns the active session **only** if its ID matches `session_id`.
    ///
    /// Prevents closing/dropping one window's form from stopping another window's newer camera.
    pub fn take_if_session(&mut self, session_id: u64) -> Option<ActiveCameraSession<H>> {
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.session_id == session_id)
        {
            self.active.take()
        } else {
            None
        }
    }
}

/// Bundle identifiers of macOS system agents that transiently take focus while presenting the
/// out-of-process TCC camera permission alert during `requestAccessForMediaType:`.
pub fn is_system_permission_prompt_bundle(bundle_id: Option<&str>) -> bool {
    matches!(
        bundle_id,
        Some(
            "com.apple.UserNotificationCenter"
                | "com.apple.SecurityAgent"
                | "com.apple.CoreServicesUIAgent"
        )
    )
}

/// Returns `true` when `NSApplicationDidResignActiveNotification` during a pending TCC permission
/// prompt indicates the user switched away to another app (rather than macOS presenting its own
/// TCC dialog).
pub fn should_cancel_pending_permission_on_resign(
    own_bundle_id: Option<&str>,
    frontmost_bundle_id: Option<&str>,
) -> bool {
    if is_system_permission_prompt_bundle(frontmost_bundle_id) {
        return false;
    }
    match (own_bundle_id, frontmost_bundle_id) {
        (Some(own), Some(front)) if own == front => false,
        _ => true,
    }
}

/// Scoped UI teardown target for a specific camera session (never a wildcard).
///
/// Deferred main-queue panel and observer cleanup MUST carry a concrete `session_id` so teardown
/// scheduled before or during `camera::start()` can never strip observers or close the panel
/// belonging to a newer session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiTeardownTarget {
    pub session_id: u64,
    pub close_window: bool,
}

impl UiTeardownTarget {
    pub const fn for_session(session_id: u64, close_window: bool) -> Self {
        Self {
            session_id,
            close_window,
        }
    }

    /// Returns `true` strictly when `active_session_id` still belongs to the session this
    /// teardown was scheduled for.
    pub const fn matches_session(self, active_session_id: Option<u64>) -> bool {
        matches!(active_session_id, Some(id) if id == self.session_id)
    }
}

/// Decides whether an unscoped `stop()` or displaced-session cleanup inside `start()` should
/// schedule deferred UI teardown.
///
/// Returns `Some(UiTeardownTarget)` strictly for the displaced/stopped session id, or `None`
/// when no session was taken (doing nothing to the UI and never scheduling a wildcard teardown).
pub const fn teardown_target_for_stop(taken_session_id: Option<u64>) -> Option<UiTeardownTarget> {
    match taken_session_id {
        Some(session_id) => Some(UiTeardownTarget::for_session(session_id, true)),
        None => None,
    }
}

/// Decides the scoped UI teardown target for a session-specific cancellation or failure.
pub const fn teardown_target_for_session(
    session_id: u64,
    close_window: bool,
) -> UiTeardownTarget {
    UiTeardownTarget::for_session(session_id, close_window)
}

/// Single-slot owner for main-thread camera UI resources (`ActivePanel` or pending TCC observers)
/// keyed by `session_id`, enforcing scoped deferred teardown so a stale teardown never touches
/// a newer session's UI.
pub struct SessionUiSlot<T> {
    inner: Option<(u64, T)>,
}

impl<T> Default for SessionUiSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> SessionUiSlot<T> {
    pub const fn new() -> Self {
        Self { inner: None }
    }

    pub fn session_id(&self) -> Option<u64> {
        self.inner.as_ref().map(|(id, _)| *id)
    }

    pub fn get_for_session(&self, session_id: u64) -> Option<&T> {
        self.inner
            .as_ref()
            .filter(|(id, _)| *id == session_id)
            .map(|(_, val)| val)
    }

    pub fn replace(&mut self, session_id: u64, value: T) -> Option<(u64, T)> {
        self.inner.replace((session_id, value))
    }

    /// Removes and returns the stored UI resource ONLY if it still belongs to `target.session_id`.
    pub fn take_if_target(&mut self, target: UiTeardownTarget) -> Option<T> {
        if target.matches_session(self.session_id()) {
            self.inner.take().map(|(_, val)| val)
        } else {
            None
        }
    }
}

/// Decision after a `NotDetermined` TCC camera grant callback arrives on the main thread (Agy 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostPermissionGrantAction {
    /// App and originating window are active in the foreground; open the scanner now.
    OpenNow,
    /// App is still reactivating after the out-of-process TCC dialog closed (not hidden, origin
    /// window still open/visible/unminiaturized, frontmost app is still Angelos or a TCC agent);
    /// wait on `NSApplicationDidBecomeActiveNotification` / short re-check up to
    /// [`TCC_REACTIVATION_GRACE`].
    WaitForActivation,
    /// App is hidden, switched to another app, origin window closed/miniaturized, or the grace
    /// window expired; refuse to start the camera and report [`CAMERA_BACKGROUND_START_HINT`].
    AbortWithFeedback,
}

/// Evaluates foreground eligibility when `requestAccessForMediaType:` grants camera access.
///
/// Unlike [`should_start_camera_in_foreground`], `origin_window_visible` and
/// `origin_window_miniaturized` reflect the originating window itself (via `windowWithWindowNumber`)
/// because AppKit returns `nil` for `keyWindow`/`mainWindow` while the TCC prompt is frontmost.
#[allow(clippy::too_many_arguments)]
pub fn decide_post_permission_grant(
    app_active: bool,
    app_hidden: bool,
    origin_window_id: Option<isize>,
    active_window_id: Option<isize>,
    origin_window_visible: bool,
    origin_window_miniaturized: bool,
    own_bundle_id: Option<&str>,
    frontmost_bundle_id: Option<&str>,
) -> PostPermissionGrantAction {
    if should_start_camera_in_foreground(
        app_active,
        app_hidden,
        origin_window_id,
        active_window_id,
        origin_window_visible,
        origin_window_miniaturized,
    ) {
        return PostPermissionGrantAction::OpenNow;
    }

    if app_hidden {
        return PostPermissionGrantAction::AbortWithFeedback;
    }
    if origin_window_id.is_some() && (!origin_window_visible || origin_window_miniaturized) {
        return PostPermissionGrantAction::AbortWithFeedback;
    }

    let still_us_or_tcc = !should_cancel_pending_permission_on_resign(
        own_bundle_id,
        frontmost_bundle_id,
    );
    if !app_active && still_us_or_tcc {
        return PostPermissionGrantAction::WaitForActivation;
    }
    // `app.isActive()` can flip true one turn before `keyWindow`/`mainWindow` settles back to the
    // originating window; wait briefly if no OTHER window took focus.
    if app_active && origin_window_id.is_some() && active_window_id.is_none() && still_us_or_tcc {
        return PostPermissionGrantAction::WaitForActivation;
    }

    PostPermissionGrantAction::AbortWithFeedback
}

/// Same as [`decide_post_permission_grant`], turning `WaitForActivation` into `AbortWithFeedback`
/// once [`TCC_REACTIVATION_GRACE`] has expired.
#[allow(clippy::too_many_arguments)]
pub fn decide_reactivation_poll(
    app_active: bool,
    app_hidden: bool,
    origin_window_id: Option<isize>,
    active_window_id: Option<isize>,
    origin_window_visible: bool,
    origin_window_miniaturized: bool,
    own_bundle_id: Option<&str>,
    frontmost_bundle_id: Option<&str>,
    deadline_expired: bool,
) -> PostPermissionGrantAction {
    match decide_post_permission_grant(
        app_active,
        app_hidden,
        origin_window_id,
        active_window_id,
        origin_window_visible,
        origin_window_miniaturized,
        own_bundle_id,
        frontmost_bundle_id,
    ) {
        PostPermissionGrantAction::WaitForActivation if deadline_expired => {
            PostPermissionGrantAction::AbortWithFeedback
        }
        other => other,
    }
}

/// Pure foreground-eligibility check run right before opening the camera panel and starting
/// capture (including after an async TCC permission grant).
///
/// Refuses to start the camera if the app is inactive or hidden, or if the originating window is
/// no longer the active, visible, non-miniaturized window.
pub fn should_start_camera_in_foreground(
    app_active: bool,
    app_hidden: bool,
    origin_window_id: Option<isize>,
    active_window_id: Option<isize>,
    active_window_visible: bool,
    active_window_miniaturized: bool,
) -> bool {
    if !app_active || app_hidden {
        return false;
    }
    match origin_window_id {
        Some(expected) => {
            active_window_id == Some(expected)
                && active_window_visible
                && !active_window_miniaturized
        }
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::p2p::invite::encode_invite_code;
    use tokio::sync::mpsc::unbounded_channel;

    fn sample_link(key_byte: u8, name: &str) -> (String, String) {
        let (_, code) = encode_invite_code(
            &format!("{key_byte:02x}").repeat(32),
            &[key_byte; 32],
            4_000_000_000,
            Some(name),
            None,
        )
        .expect("invite");
        let link = format!("hermes-p2p://pair?code={code}");
        (code, link)
    }

    #[test]
    fn enforces_single_in_flight_request_and_releases_on_drop() {
        let gate = CameraFrameGate::new();
        assert!(gate.is_active());
        assert!(!gate.is_in_flight());

        let permit = gate.try_begin_frame().expect("first frame admitted");
        assert!(gate.is_in_flight());
        assert!(
            gate.try_begin_frame().is_none(),
            "second concurrent frame must be dropped while one Vision request is in flight"
        );

        // Dropping the permit without calling finish_frame (e.g. empty buffer or Vision error)
        // must release the slot so subsequent frames can run.
        drop(permit);
        assert!(!gate.is_in_flight());
        let permit2 = gate.try_begin_frame().expect("next frame admitted after drop");
        drop(permit2);
    }

    #[test]
    fn valid_decode_latches_stopped_discards_late_frames_and_suppresses_cancel() {
        let gate = CameraFrameGate::new();
        let (code, link) = sample_link(0xab, "Lab");
        let now = Instant::now();

        let permit = gate.try_begin_frame().expect("frame admitted");
        let action = gate.finish_frame(permit, &[link], 1_000, now);
        match action {
            CameraFrameAction::Decoded(QrDecodeResult::Single(parsed)) => {
                assert_eq!(parsed.preview.name_hint.as_deref(), Some("Lab"));
                assert!(parsed.from_link);
                let dbg = format!(
                    "{:?}",
                    CameraEvent::Decoded {
                        session_id: 1,
                        result: QrDecodeResult::Single(parsed)
                    }
                );
                assert!(
                    !dbg.contains(&code),
                    "CameraEvent Debug must never leak secret: {dbg}"
                );
            }
            other => panic!("expected Single decode, got {other:?}"),
        }

        assert!(!gate.is_active());
        assert!(!gate.is_in_flight());
        assert!(
            gate.try_begin_frame().is_none(),
            "frames arriving after valid decode must be ignored"
        );
        assert!(
            !gate.mark_stopped(),
            "gate stays latched as Decoded after valid decode"
        );
    }

    #[test]
    fn stop_while_frame_in_flight_discards_late_valid_decode() {
        let gate = CameraFrameGate::new();
        let (_, link) = sample_link(0xcd, "Studio");
        let now = Instant::now();

        let permit = gate.try_begin_frame().expect("frame admitted");
        // User hits Esc / closes panel / backgrounds app while Vision is running.
        assert!(gate.mark_stopped(), "first stop transitions Running -> Stopped");
        assert!(!gate.mark_stopped(), "second stop is a no-op");

        // Vision completes with a valid QR — must be discarded cleanly.
        let action = gate.finish_frame(permit, &[link], 1_000, now);
        assert!(
            matches!(action, CameraFrameAction::Continue),
            "late result after stop must be discarded, got {action:?}"
        );
        assert!(!gate.is_in_flight());
        assert!(gate.try_begin_frame().is_none());
    }

    #[test]
    fn decode_vs_cancel_race_always_emits_exactly_one_terminal_event() {
        let (_, link) = sample_link(0xef, "Race");
        let now = Instant::now();

        // Interleaving A: Vision latches gate -> Decoded, then Cancel takes the registry slot
        // BEFORE finish_decoded_session runs. Must emit Cancelled (exactly 1 terminal event),
        // never dropping both events and leaving the UI stuck open.
        let mut reg: CameraSessionRegistry<&'static str> = CameraSessionRegistry::new();
        let gate = Arc::new(CameraFrameGate::new());
        let (tx, mut rx) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 10,
            gate: gate.clone(),
            sender: tx,
            handle: Some("capture-10"),
        });

        let permit = gate.try_begin_frame().unwrap();
        let decoded = match gate.finish_frame(permit, &[link.clone()], 1_000, now) {
            CameraFrameAction::Decoded(res) => res,
            other => panic!("expected Decoded, got {other:?}"),
        };

        // Cancel wins the registry lock before decode finalizer.
        let cancelled = reg.take_if_session(10).expect("cancel takes active slot");
        assert_eq!(cancelled.cancel_and_take_handle(), Some("capture-10"));

        // Decode finalizer arrives second and finds nothing.
        assert!(reg.take_if_session(10).is_none());
        drop(decoded);

        // Receiver must get EXACTLY ONE terminal event (Cancelled), then close.
        assert!(matches!(
            rx.try_recv().expect("must emit terminal event"),
            CameraEvent::Cancelled { session_id: 10 }
        ));
        assert!(rx.try_recv().is_err());

        // Interleaving B: Vision latches gate -> Decoded, decode finalizer wins registry lock
        // BEFORE Cancel runs. Must emit Decoded (exactly 1 terminal event), and late Cancel
        // emits nothing.
        let gate2 = Arc::new(CameraFrameGate::new());
        let (tx2, mut rx2) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 11,
            gate: gate2.clone(),
            sender: tx2,
            handle: Some("capture-11"),
        });

        let permit2 = gate2.try_begin_frame().unwrap();
        let decoded2 = match gate2.finish_frame(permit2, &[link], 1_000, now) {
            CameraFrameAction::Decoded(res) => res,
            other => panic!("expected Decoded, got {other:?}"),
        };
        let winner = reg.take_if_session(11).expect("decode takes active slot");
        let (sender2, handle2) = winner.into_decode_parts();
        assert_eq!(handle2, Some("capture-11"));

        // Late Cancel arrives second and finds nothing.
        assert!(reg.take_if_session(11).is_none());

        // Decode finalizer emits Decoded after stopping handle.
        let _ = sender2.send(CameraEvent::Decoded {
            session_id: 11,
            result: decoded2,
        });
        drop(sender2);

        assert!(matches!(
            rx2.try_recv().expect("must emit Decoded"),
            CameraEvent::Decoded { session_id: 11, .. }
        ));
        assert!(rx2.try_recv().is_err());
    }

    #[test]
    fn per_session_stop_does_not_stop_another_windows_active_camera() {
        let mut reg: CameraSessionRegistry<&'static str> = CameraSessionRegistry::new();
        let gate_a = Arc::new(CameraFrameGate::new());
        let (tx_a, mut rx_a) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 1,
            gate: gate_a,
            sender: tx_a,
            handle: Some("cam-a"),
        });

        // Window B starts camera session 2, displacing window A's session 1.
        let gate_b = Arc::new(CameraFrameGate::new());
        let (tx_b, mut rx_b) = unbounded_channel();
        let displaced = reg
            .install(ActiveCameraSession {
                session_id: 2,
                gate: gate_b.clone(),
                sender: tx_b,
                handle: Some("cam-b"),
            })
            .expect("session 1 displaced");
        assert_eq!(displaced.cancel_and_take_handle(), Some("cam-a"));
        assert!(matches!(
            rx_a.try_recv().unwrap(),
            CameraEvent::Cancelled { session_id: 1 }
        ));

        // Window A's form drops before processing Cancelled and calls stop_session(1):
        // MUST NOT stop window B's session 2!
        assert!(reg.take_if_session(1).is_none());
        assert!(gate_b.is_active());
        assert!(rx_b.try_recv().is_err());

        // Stopping session 2 specifically DOES stop session 2.
        let stopped_b = reg.take_if_session(2).expect("session 2 matches");
        assert_eq!(stopped_b.cancel_and_take_handle(), Some("cam-b"));
        assert!(!gate_b.is_active());
        assert!(matches!(
            rx_b.try_recv().unwrap(),
            CameraEvent::Cancelled { session_id: 2 }
        ));
    }

    #[test]
    fn foreground_and_tcc_permission_activity_guards_block_background_camera_start() {
        // Pending TCC resign-active: system TCC prompt agents must NOT cancel, whereas switching
        // to another user app (or unknown frontmost app) MUST cancel pending permission.
        assert!(!should_cancel_pending_permission_on_resign(
            Some("tech.route.macos.angelos"),
            Some("com.apple.UserNotificationCenter"),
        ));
        assert!(!should_cancel_pending_permission_on_resign(
            Some("tech.route.macos.angelos"),
            Some("com.apple.SecurityAgent"),
        ));
        assert!(!should_cancel_pending_permission_on_resign(
            Some("tech.route.macos.angelos"),
            Some("tech.route.macos.angelos"),
        ));
        assert!(should_cancel_pending_permission_on_resign(
            Some("tech.route.macos.angelos"),
            Some("com.apple.Safari"),
        ));
        assert!(should_cancel_pending_permission_on_resign(
            Some("tech.route.macos.angelos"),
            None,
        ));

        // Foreground check before opening scanner / starting capture:
        assert!(should_start_camera_in_foreground(
            true,
            false,
            Some(42),
            Some(42),
            true,
            false
        ));
        // App inactive -> refuse.
        assert!(!should_start_camera_in_foreground(
            false,
            false,
            Some(42),
            Some(42),
            true,
            false
        ));
        // App hidden -> refuse.
        assert!(!should_start_camera_in_foreground(
            true,
            true,
            Some(42),
            Some(42),
            true,
            false
        ));
        // Originating window switched to another window -> refuse.
        assert!(!should_start_camera_in_foreground(
            true,
            false,
            Some(42),
            Some(99),
            true,
            false
        ));
        // Originating window closed / no active window -> refuse.
        assert!(!should_start_camera_in_foreground(
            true,
            false,
            Some(42),
            None,
            false,
            false
        ));
        // Originating window miniaturized or hidden -> refuse.
        assert!(!should_start_camera_in_foreground(
            true,
            false,
            Some(42),
            Some(42),
            true,
            true
        ));
        assert!(!should_start_camera_in_foreground(
            true,
            false,
            Some(42),
            Some(42),
            false,
            false
        ));
    }

    #[test]
    fn multiple_qrs_in_single_frame_return_multiple_choice_and_latch() {
        let gate = CameraFrameGate::new();
        let (_, link_a) = sample_link(0x11, "Alpha");
        let (_, link_b) = sample_link(0x22, "Beta");
        let now = Instant::now();

        let permit = gate.try_begin_frame().expect("frame admitted");
        let action = gate.finish_frame(permit, &[link_a, link_b], 1_000, now);
        match action {
            CameraFrameAction::Decoded(QrDecodeResult::Multiple(items)) => {
                assert_eq!(items.len(), 2);
            }
            other => panic!("expected Multiple decode, got {other:?}"),
        }
        assert!(!gate.is_active());
    }

    #[test]
    fn non_hermes_and_invalid_qr_hints_are_debounced_and_never_echo_payload() {
        let gate = CameraFrameGate::new();
        let t0 = Instant::now();
        let secret_url = "https://example.invalid/super-secret-qr-token-987654";

        let p1 = gate.try_begin_frame().unwrap();
        let a1 = gate.finish_frame(p1, &[secret_url.to_owned()], 1_000, t0);
        match a1 {
            CameraFrameAction::StatusHint(msg) => {
                assert!(msg.contains("Hermes"), "unexpected hint: {msg}");
                assert!(
                    !msg.contains("super-secret-qr-token"),
                    "hint leaked payload: {msg}"
                );
            }
            other => panic!("expected StatusHint, got {other:?}"),
        }
        // Session stays active so user can point at a valid QR.
        assert!(gate.is_active());

        // Same non-Hermes QR within debounce window is suppressed.
        let p2 = gate.try_begin_frame().unwrap();
        let a2 = gate.finish_frame(
            p2,
            &[secret_url.to_owned()],
            1_000,
            t0 + Duration::from_millis(500),
        );
        assert!(matches!(a2, CameraFrameAction::Continue));

        // Different error class (unsupported link) surfaces immediately without echoing input.
        let bad_host = "hermes-p2p://v99?code=top-secret-candidate";
        let p3 = gate.try_begin_frame().unwrap();
        let a3 = gate.finish_frame(
            p3,
            &[bad_host.to_owned()],
            1_000,
            t0 + Duration::from_millis(600),
        );
        match a3 {
            CameraFrameAction::StatusHint(msg) => {
                assert!(msg.contains("Update Angelos"), "unexpected hint: {msg}");
                assert!(
                    !msg.contains("top-secret-candidate"),
                    "hint leaked payload: {msg}"
                );
            }
            other => panic!("expected StatusHint for unsupported link, got {other:?}"),
        }

        // Same unsupported link after debounce expires surfaces again.
        let p4 = gate.try_begin_frame().unwrap();
        let a4 = gate.finish_frame(
            p4,
            &[bad_host.to_owned()],
            1_000,
            t0 + Duration::from_millis(600) + INVALID_QR_DEBOUNCE,
        );
        assert!(matches!(a4, CameraFrameAction::StatusHint(_)));
    }

    #[test]
    fn scoped_ui_teardown_protects_new_sessions_across_reopen_idle_stop_cross_stop_and_tcc_prompt() {
        use std::collections::VecDeque;

        let mut reg: CameraSessionRegistry<&'static str> = CameraSessionRegistry::new();
        let mut panel_slot: SessionUiSlot<&'static str> = SessionUiSlot::new();
        let mut pending_slot: SessionUiSlot<&'static str> = SessionUiSlot::new();
        let mut main_queue: VecDeque<UiTeardownTarget> = VecDeque::new();
        let mut closed_panels: Vec<(&'static str, bool)> = Vec::new();
        let mut removed_pending: Vec<&'static str> = Vec::new();

        let drain_main_queue = |queue: &mut VecDeque<UiTeardownTarget>,
                                pending: &mut SessionUiSlot<&'static str>,
                                panel: &mut SessionUiSlot<&'static str>,
                                closed: &mut Vec<(&'static str, bool)>,
                                removed: &mut Vec<&'static str>| {
            while let Some(target) = queue.pop_front() {
                if let Some(obs) = pending.take_if_target(target) {
                    removed.push(obs);
                }
                if let Some(p) = panel.take_if_target(target) {
                    closed.push((p, target.close_window));
                }
            }
        };

        // 1. Stop with no session does NOTHING to the UI (no wildcard teardown queued).
        assert!(teardown_target_for_stop(reg.take_any().map(|s| s.session_id)).is_none());
        assert!(main_queue.is_empty());

        // 2. Normal first open (Authorized): start() takes nothing -> no teardown queued ->
        //    installs session 1 + panel 1 -> draining main queue leaves panel 1 open.
        if let Some(displaced) = reg.take_any() {
            let id = displaced.session_id;
            displaced.cancel_and_take_handle();
            if let Some(target) = teardown_target_for_stop(Some(id)) {
                main_queue.push_back(target);
            }
        }
        assert!(main_queue.is_empty());
        let (tx1, mut rx1) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 1,
            gate: Arc::new(CameraFrameGate::new()),
            sender: tx1,
            handle: Some("capture-1"),
        });
        assert!(panel_slot.replace(1, "panel-1").is_none());
        drain_main_queue(
            &mut main_queue,
            &mut pending_slot,
            &mut panel_slot,
            &mut closed_panels,
            &mut removed_pending,
        );
        assert_eq!(panel_slot.session_id(), Some(1));
        assert_eq!(panel_slot.get_for_session(1), Some(&"panel-1"));
        assert!(closed_panels.is_empty());
        assert!(rx1.try_recv().is_err());

        // 3. Open -> open again (session 1 -> session 2): start() takes displaced session 1,
        //    queues teardown ONLY for session 1, installs session 2 + panel 2 synchronously.
        //    When deferred teardown for 1 runs on the next turn, panel 2 MUST remain open!
        let displaced_1 = reg.take_any().expect("session 1 displaced by start()");
        assert_eq!(displaced_1.session_id, 1);
        assert_eq!(displaced_1.cancel_and_take_handle(), Some("capture-1"));
        main_queue.push_back(
            teardown_target_for_stop(Some(1)).expect("displaced session schedules scoped teardown"),
        );
        assert!(matches!(
            rx1.try_recv().unwrap(),
            CameraEvent::Cancelled { session_id: 1 }
        ));

        let (tx2, mut rx2) = unbounded_channel();
        let gate2 = Arc::new(CameraFrameGate::new());
        reg.install(ActiveCameraSession {
            session_id: 2,
            gate: gate2.clone(),
            sender: tx2,
            handle: Some("capture-2"),
        });
        let replaced = panel_slot.replace(2, "panel-2").expect("panel-1 replaced");
        assert_eq!(replaced, (1, "panel-1"));

        drain_main_queue(
            &mut main_queue,
            &mut pending_slot,
            &mut panel_slot,
            &mut closed_panels,
            &mut removed_pending,
        );
        assert_eq!(
            panel_slot.session_id(),
            Some(2),
            "deferred teardown for session 1 must NEVER close session 2's panel"
        );
        assert!(gate2.is_active());
        assert!(closed_panels.is_empty());
        assert!(rx2.try_recv().is_err());

        // 4. Stop session A (1) while B (2) is open: neither capture 2 nor panel 2 is affected.
        assert!(reg.take_if_session(1).is_none());
        main_queue.push_back(teardown_target_for_session(1, true));
        drain_main_queue(
            &mut main_queue,
            &mut pending_slot,
            &mut panel_slot,
            &mut closed_panels,
            &mut removed_pending,
        );
        assert_eq!(panel_slot.session_id(), Some(2));
        assert!(gate2.is_active());
        assert!(closed_panels.is_empty());
        assert!(rx2.try_recv().is_err());

        // 5. Unscoped stop() while session 2 is active stops session 2 and closes panel 2.
        let taken_2 = reg.take_any().expect("session 2 active");
        assert_eq!(taken_2.cancel_and_take_handle(), Some("capture-2"));
        main_queue.push_back(teardown_target_for_stop(Some(2)).unwrap());
        drain_main_queue(
            &mut main_queue,
            &mut pending_slot,
            &mut panel_slot,
            &mut closed_panels,
            &mut removed_pending,
        );
        assert_eq!(panel_slot.session_id(), None);
        assert_eq!(closed_panels, vec![("panel-2", true)]);
        assert!(matches!(
            rx2.try_recv().unwrap(),
            CameraEvent::Cancelled { session_id: 2 }
        ));

        // 6. Calling stop() again with no active session queues nothing and cannot harm a later
        //    first-TCC-prompt (`NotDetermined`) session installed on the same turn.
        assert!(teardown_target_for_stop(reg.take_any().map(|s| s.session_id)).is_none());
        let (tx3, mut rx3) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 3,
            gate: Arc::new(CameraFrameGate::new()),
            sender: tx3,
            handle: None,
        });
        assert!(reg.has_unattached_active_session(3));
        assert!(pending_slot.replace(3, "tcc-obs-3").is_none());
        drain_main_queue(
            &mut main_queue,
            &mut pending_slot,
            &mut panel_slot,
            &mut closed_panels,
            &mut removed_pending,
        );
        assert_eq!(
            pending_slot.session_id(),
            Some(3),
            "first TCC prompt pending observers must remain installed on the next main-queue turn"
        );
        assert!(removed_pending.is_empty());
        assert!(rx3.try_recv().is_err());

        // 7. Re-opening during NotDetermined (session 3 -> session 4) tears down only session 3,
        //    keeping session 4's TCC observers intact across deferred queue drain.
        let displaced_3 = reg.take_any().expect("session 3 displaced");
        displaced_3.cancel_and_take_handle();
        main_queue.push_back(teardown_target_for_stop(Some(3)).unwrap());
        let (tx4, _rx4) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 4,
            gate: Arc::new(CameraFrameGate::new()),
            sender: tx4,
            handle: None,
        });
        assert_eq!(pending_slot.replace(4, "tcc-obs-4"), Some((3, "tcc-obs-3")));
        drain_main_queue(
            &mut main_queue,
            &mut pending_slot,
            &mut panel_slot,
            &mut closed_panels,
            &mut removed_pending,
        );
        assert_eq!(pending_slot.session_id(), Some(4));
        assert!(removed_pending.is_empty());
    }

    #[test]
    fn post_permission_grant_reactivation_decision_handles_tcc_race_and_background_abort() {
        let own = Some("tech.route.macos.angelos");

        // 1. Already active in foreground on originating window -> open immediately.
        assert_eq!(
            decide_post_permission_grant(true, false, Some(42), Some(42), true, false, own, own),
            PostPermissionGrantAction::OpenNow
        );

        // 2. First-ever TCC grant beats WindowServer reactivation: app is still inactive and
        //    keyWindow/mainWindow is None, while origin window is visible/unminiaturized and
        //    frontmost app is a TCC system agent (or already Angelos) -> WaitForActivation!
        for front in [
            Some("com.apple.UserNotificationCenter"),
            Some("com.apple.CoreServicesUIAgent"),
            Some("com.apple.SecurityAgent"),
            own,
        ] {
            assert_eq!(
                decide_post_permission_grant(false, false, Some(42), None, true, false, own, front),
                PostPermissionGrantAction::WaitForActivation,
                "frontmost={front:?}"
            );
            assert_eq!(
                decide_reactivation_poll(
                    false, false, Some(42), None, true, false, own, front, true
                ),
                PostPermissionGrantAction::AbortWithFeedback,
                "expired grace deadline must abort with feedback for frontmost={front:?}"
            );
        }

        // 3. App became active one tick before keyWindow settled -> WaitForActivation until grace
        //    deadline, then AbortWithFeedback.
        assert_eq!(
            decide_reactivation_poll(true, false, Some(42), None, true, false, own, own, false),
            PostPermissionGrantAction::WaitForActivation
        );
        assert_eq!(
            decide_reactivation_poll(true, false, Some(42), None, true, false, own, own, true),
            PostPermissionGrantAction::AbortWithFeedback
        );

        // 4. User switched to another app (Safari) or unknown frontmost -> AbortWithFeedback.
        assert_eq!(
            decide_post_permission_grant(
                false,
                false,
                Some(42),
                None,
                true,
                false,
                own,
                Some("com.apple.Safari"),
            ),
            PostPermissionGrantAction::AbortWithFeedback
        );
        assert_eq!(
            decide_post_permission_grant(false, false, Some(42), None, true, false, own, None),
            PostPermissionGrantAction::AbortWithFeedback
        );

        // 5. App hidden, origin window closed/miniaturized, or another Angelos window active ->
        //    AbortWithFeedback immediately without waiting.
        assert_eq!(
            decide_post_permission_grant(false, true, Some(42), None, true, false, own, own),
            PostPermissionGrantAction::AbortWithFeedback
        );
        assert_eq!(
            decide_post_permission_grant(false, false, Some(42), None, false, false, own, own),
            PostPermissionGrantAction::AbortWithFeedback
        );
        assert_eq!(
            decide_post_permission_grant(false, false, Some(42), None, true, true, own, own),
            PostPermissionGrantAction::AbortWithFeedback
        );
        assert_eq!(
            decide_post_permission_grant(true, false, Some(42), Some(99), true, false, own, own),
            PostPermissionGrantAction::AbortWithFeedback
        );

        // 6. `has_unattached_active_session` prevents double-open once a capture handle attaches.
        let mut reg: CameraSessionRegistry<&'static str> = CameraSessionRegistry::new();
        let (tx, _rx) = unbounded_channel();
        reg.install(ActiveCameraSession {
            session_id: 7,
            gate: Arc::new(CameraFrameGate::new()),
            sender: tx,
            handle: None,
        });
        assert!(reg.has_unattached_active_session(7));
        assert!(reg.attach_handle_if_current(7, "cam-7").is_ok());
        assert!(!reg.has_unattached_active_session(7));
    }
}
