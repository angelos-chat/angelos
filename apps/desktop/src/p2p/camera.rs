//! Native macOS live QR camera scanner (`NSPanel` + `AVFoundation` + Apple Vision) (D3 / D9 / E2).
//!
//! Architecture & safety guarantees:
//! - Uses a floating AppKit `NSPanel` with `AVCaptureVideoPreviewLayer` and
//!   `AVCaptureVideoDataOutput` feeding `VNDetectBarcodesRequest` (`VNBarcodeSymbologyQR` only).
//! - All camera session start/stop calls are serialized on a dedicated serial `control_queue`
//!   separate from `frame_queue`, avoiding `stopRunning()` deadlocks inside sample-buffer callbacks.
//! - Strictly one Vision request is in flight at a time (`CameraFrameGate::try_begin_frame`), with
//!   `@autoreleasepool` wrapping every Vision frame callback and `FrameDelegate` retained through
//!   `captureOutput:` and until `stopRunning()` + queued frame callbacks finish.
//! - Panel teardown and notification-observer removal are always deferred asynchronously to the
//!   next main-queue turn so `CancelTarget`, `ScannerPanel`, and notification blocks are never
//!   deallocated while their callbacks are still on the stack.
//! - On a valid Hermes QR decode, `AVCaptureSession::stopRunning()` finishes **before**
//!   `CameraEvent::Decoded` is sent to Settings for confirmation, and late frames are discarded.
//! - Every session produces **exactly one** terminal `CameraEvent` (`Decoded`, `Cancelled`,
//!   `PermissionDenied`, or `Unavailable`), even under decode-vs-cancel races.
//! - Stops immediately on Esc (`cancelOperation:`), Cancel button, panel close
//!   (`NSWindowWillCloseNotification`), app backgrounding/hiding, originating-window close or
//!   miniaturize, Settings dismiss, or app quit (`p2p::shutdown`), and refuses to start capture
//!   if the app or originating window is no longer active after an async TCC prompt.
//! - Never logs, persists, or echoes QR payloads, URLs, or invite secrets.

#[cfg(not(target_os = "macos"))]
use tokio::sync::mpsc::UnboundedReceiver;

#[cfg(not(target_os = "macos"))]
use super::camera_state::CameraEvent;

#[cfg(target_os = "macos")]
pub use imp::{open_camera_privacy_settings, start, stop, stop_session};

#[cfg(not(target_os = "macos"))]
pub fn start() -> Result<(u64, UnboundedReceiver<CameraEvent>), String> {
    Err(super::camera_state::CAMERA_NO_DEVICE_HINT.to_owned())
}

#[cfg(not(target_os = "macos"))]
pub fn stop() {}

#[cfg(not(target_os = "macos"))]
pub fn stop_session(_session_id: u64) {}

#[cfg(not(target_os = "macos"))]
pub fn open_camera_privacy_settings() {}

#[cfg(target_os = "macos")]
mod imp {
    use std::{
        cell::RefCell,
        ptr::NonNull,
        sync::{
            Arc, Mutex, PoisonError,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    use block2::RcBlock;
    use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained, DispatchTime};
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
        rc::{Retained, autoreleasepool},
        runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject},
        sel,
    };
    use objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationDidBecomeActiveNotification,
        NSApplicationDidHideNotification, NSApplicationDidResignActiveNotification,
        NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSFloatingWindowLevel, NSPanel,
        NSResponder, NSTextField, NSView, NSWindow, NSWindowStyleMask,
        NSWindowWillCloseNotification, NSWindowWillMiniaturizeNotification, NSWorkspace,
        NSWorkspaceDidActivateApplicationNotification,
    };
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
        AVCaptureInput, AVCaptureOutput, AVCaptureSession, AVCaptureSessionPreset1280x720,
        AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate,
        AVCaptureVideoPreviewLayer, AVLayerVideoGravityResizeAspectFill, AVMediaTypeVideo,
    };
    use objc2_core_media::CMSampleBuffer;
    use objc2_foundation::{
        NSArray, NSBundle, NSDictionary, NSNotification, NSNotificationCenter, NSObject,
        NSOperationQueue, NSPoint, NSRect, NSSize, NSString, NSURL,
    };
    use objc2_quartz_core::{CAAutoresizingMask, CALayer};
    use objc2_vision::{
        VNBarcodeSymbologyQR, VNDetectBarcodesRequest, VNImageOption, VNImageRequestHandler,
        VNRequest,
    };
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
    use zeroize::Zeroizing;

    use crate::p2p::{
        camera_state::{
            ActiveCameraSession, CAMERA_BACKGROUND_START_HINT, CAMERA_NO_DEVICE_HINT,
            CAMERA_SCANNER_PROMPT, CAMERA_SCANNER_TITLE, CAMERA_SYSTEM_SETTINGS_URL, CameraEvent,
            CameraFrameAction, CameraFrameGate, CameraSessionRegistry, PostPermissionGrantAction,
            SessionUiSlot, TCC_REACTIVATION_GRACE, TCC_REACTIVATION_RECHECK, UiTeardownTarget,
            decide_post_permission_grant, decide_reactivation_poll,
            should_cancel_pending_permission_on_resign, should_start_camera_in_foreground,
            teardown_target_for_session, teardown_target_for_stop,
        },
        qr_image::QrDecodeResult,
    };

    const PANEL_WIDTH: f64 = 480.0;
    const PANEL_HEIGHT: f64 = 420.0;
    const FOOTER_HEIGHT: f64 = 64.0;
    const PADDING: f64 = 16.0;
    const CANCEL_WIDTH: f64 = 84.0;
    const CANCEL_HEIGHT: f64 = 28.0;

    static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
    static ACTIVE_CAPTURE: Mutex<CameraSessionRegistry<SessionCapture>> =
        Mutex::new(CameraSessionRegistry::new());

    struct SendableSession(Retained<AVCaptureSession>);

    // SAFETY: Used exclusively to invoke `AVCaptureSession::startRunning()` on the session's
    // dedicated serial `control_queue`.
    unsafe impl Send for SendableSession {}

    impl SendableSession {
        /// Starts capture on `control_queue`. Calling a method on the wrapper ensures the closure
        /// captures `SendableSession` intact instead of disjointly capturing the `!Send` inner
        /// `Retained<AVCaptureSession>` field.
        fn start_running(&self) {
            unsafe { self.0.startRunning() };
        }
    }

    struct SendableDelegate(Retained<FrameDelegate>);

    // SAFETY: Sent strictly to `frame_queue` after `setSampleBufferDelegate(None, None)` and
    // `session.stopRunning()` so final release happens only after all queued callbacks finish.
    unsafe impl Send for SendableDelegate {}

    impl SendableDelegate {
        fn release_on_frame_queue(self) {
            drop(self);
        }
    }

    struct SendableCaptureHandle {
        session: Retained<AVCaptureSession>,
        output: Retained<AVCaptureVideoDataOutput>,
        // Keeps the delegate alive while `AVCaptureVideoDataOutput` holds a weak reference to it.
        delegate: Retained<FrameDelegate>,
        // Keeps the serial sample-buffer queue alive until the delegate is detached and drained.
        frame_queue: DispatchRetained<DispatchQueue>,
    }

    // SAFETY: All lifecycle operations on `session` and `output` are serialized exclusively on the
    // owning `control_queue`; `delegate` is released on `frame_queue` only after `stopRunning()`
    // completes and previously queued sample-buffer callbacks have finished.
    unsafe impl Send for SendableCaptureHandle {}

    impl SendableCaptureHandle {
        fn stop_and_release(self) {
            unsafe {
                self.output.setSampleBufferDelegate_queue(None, None);
                if self.session.isRunning() {
                    self.session.stopRunning();
                }
            }
            let delegate = SendableDelegate(self.delegate);
            let frame_queue = self.frame_queue;
            drop(self.output);
            drop(self.session);
            frame_queue.exec_async(move || {
                delegate.release_on_frame_queue();
            });
        }
    }

    struct SessionCapture {
        control_queue: DispatchRetained<DispatchQueue>,
        handle: SendableCaptureHandle,
    }

    struct ActivePanel {
        panel: Retained<ScannerPanel>,
        status_label: Retained<NSTextField>,
        // Retained because `NSButton`'s target reference is weak.
        _cancel_target: Retained<CancelTarget>,
        // Notification tokens unregistered from `NSNotificationCenter` before closing the panel.
        observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    }

    struct PendingPermissionObservers {
        default_observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
        workspace_observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    }

    thread_local! {
        static ACTIVE_PANEL: RefCell<SessionUiSlot<ActivePanel>> =
            const { RefCell::new(SessionUiSlot::new()) };
        static PENDING_OBSERVERS: RefCell<SessionUiSlot<PendingPermissionObservers>> =
            const { RefCell::new(SessionUiSlot::new()) };
    }

    struct ScannerPanelIvars {
        session_id: u64,
    }

    define_class!(
        #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AngelosQrScannerPanel"]
        #[ivars = ScannerPanelIvars]
        struct ScannerPanel;

        impl ScannerPanel {
            #[unsafe(method(cancelOperation:))]
            fn cancel_operation(&self, _sender: Option<&AnyObject>) {
                let _keep_alive = self.retain();
                cancel_session(self.ivars().session_id, true);
            }
        }
    );

    impl ScannerPanel {
        fn new(session_id: u64, frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ScannerPanelIvars { session_id });
            let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
            // SAFETY: Calling `NSPanel`'s designated initializer on the main thread.
            unsafe {
                msg_send![
                    super(this),
                    initWithContentRect: frame,
                    styleMask: style,
                    backing: NSBackingStoreType::Buffered,
                    defer: false,
                ]
            }
        }
    }

    struct CancelTargetIvars {
        session_id: u64,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AngelosQrScannerCancelTarget"]
        #[ivars = CancelTargetIvars]
        struct CancelTarget;

        impl CancelTarget {
            #[unsafe(method(cancelScanning:))]
            fn cancel_scanning(&self, _sender: Option<&AnyObject>) {
                let _keep_alive = self.retain();
                cancel_session(self.ivars().session_id, true);
            }
        }
    );

    impl CancelTarget {
        fn new(session_id: u64, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(CancelTargetIvars { session_id });
            // SAFETY: Calling `NSObject`'s designated initializer `-init`.
            unsafe { msg_send![super(this), init] }
        }
    }

    struct FrameDelegateIvars {
        session_id: u64,
        gate: Arc<CameraFrameGate>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "AngelosQrScannerFrameDelegate"]
        #[ivars = FrameDelegateIvars]
        struct FrameDelegate;

        unsafe impl NSObjectProtocol for FrameDelegate {}

        unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for FrameDelegate {
            #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
            unsafe fn capture_output(
                &self,
                _output: &AVCaptureOutput,
                sample_buffer: &CMSampleBuffer,
                _connection: &AVCaptureConnection,
            ) {
                // Retain `self` across the entire callback and drain Objective-C autoreleases
                // every frame so Vision observations / secret payload strings never linger.
                let _keep_alive = self.retain();
                autoreleasepool(|_| {
                    handle_sample_buffer(
                        self.ivars().session_id,
                        &self.ivars().gate,
                        sample_buffer,
                    );
                });
            }
        }
    );

    impl FrameDelegate {
        fn new(session_id: u64, gate: Arc<CameraFrameGate>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(FrameDelegateIvars { session_id, gate });
            // SAFETY: Calling `NSObject`'s designated initializer `-init`.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn unix_now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
    }

    fn current_foreground_state(
        app: &NSApplication,
    ) -> (bool, bool, Option<Retained<NSWindow>>, Option<isize>, bool, bool) {
        let active_window = app.keyWindow().or_else(|| app.mainWindow());
        let (window_id, visible, miniaturized) = match active_window.as_ref() {
            Some(win) => (Some(win.windowNumber()), win.isVisible(), win.isMiniaturized()),
            None => (None, false, false),
        };
        (
            app.isActive(),
            app.isHidden(),
            active_window,
            window_id,
            visible,
            miniaturized,
        )
    }

    fn own_bundle_identifier() -> Option<String> {
        NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|id| id.to_string())
    }

    fn frontmost_bundle_identifier() -> Option<String> {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|running| running.bundleIdentifier())
            .map(|id| id.to_string())
    }

    fn origin_window_visibility(app: &NSApplication, origin_window_id: Option<isize>) -> (bool, bool) {
        match origin_window_id {
            Some(id) => match app.windowWithWindowNumber(id) {
                Some(win) => (win.isVisible(), win.isMiniaturized()),
                None => (false, false),
            },
            None => (true, false),
        }
    }

    fn take_any_active_capture() -> Option<ActiveCameraSession<SessionCapture>> {
        let mut guard = ACTIVE_CAPTURE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.take_any()
    }

    fn has_unattached_active_session(session_id: u64) -> bool {
        let guard = ACTIVE_CAPTURE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.has_unattached_active_session(session_id)
    }

    /// Starts a live camera QR-scanning session in a floating AppKit `NSPanel`.
    ///
    /// Must be invoked from the main thread (GPUI UI actions). Displaces any previously active
    /// scanner session before starting a new one, scheduling UI teardown strictly for that
    /// displaced session id so the newly opened panel/observers are never touched.
    pub fn start() -> Result<(u64, UnboundedReceiver<CameraEvent>), String> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err("Camera scanner must be opened from the main window.".to_owned());
        };
        let Some(video_type) = (unsafe { AVMediaTypeVideo }) else {
            return Err(CAMERA_NO_DEVICE_HINT.to_owned());
        };

        // Ensure at most one live camera session exists at a time by taking any displaced session
        // directly and scheduling teardown ONLY for that displaced session id.
        let displaced = take_any_active_capture();
        let displaced_teardown =
            teardown_target_for_stop(displaced.as_ref().map(|s| s.session_id));
        if let Some(prev) = displaced {
            let capture = prev.cancel_and_take_handle();
            stop_capture_async(capture);
        }
        if let Some(target) = displaced_teardown {
            schedule_ui_teardown(target);
        }

        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::AcqRel);
        let (sender, receiver) = unbounded_channel();
        let app = NSApplication::sharedApplication(mtm);
        let (app_active, app_hidden, origin_window, origin_window_id, origin_visible, origin_mini) =
            current_foreground_state(&app);
        if !should_start_camera_in_foreground(
            app_active,
            app_hidden,
            origin_window_id,
            origin_window_id,
            origin_visible,
            origin_mini,
        ) {
            let _ = sender.send(CameraEvent::Unavailable {
                session_id,
                message: CAMERA_BACKGROUND_START_HINT.to_owned(),
            });
            return Ok((session_id, receiver));
        }

        let gate = Arc::new(CameraFrameGate::new());
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video_type) };
        match status {
            AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted => {
                let _ = sender.send(CameraEvent::PermissionDenied { session_id });
                return Ok((session_id, receiver));
            }
            AVAuthorizationStatus::Authorized => {
                install_active_capture(ActiveCameraSession {
                    session_id,
                    gate,
                    sender,
                    handle: None,
                });
                open_scanner_on_main(session_id, origin_window_id, mtm);
            }
            AVAuthorizationStatus::NotDetermined => {
                install_active_capture(ActiveCameraSession {
                    session_id,
                    gate,
                    sender,
                    handle: None,
                });
                install_pending_permission_observers(session_id, &app, origin_window.as_deref());
                let handler = RcBlock::new(move |granted: Bool| {
                    let allowed = granted.as_bool();
                    DispatchQueue::main().exec_async(move || {
                        // SAFETY: Running inside `DispatchQueue::main()`.
                        let mtm = unsafe { MainThreadMarker::new_unchecked() };
                        if allowed {
                            handle_permission_granted_on_main(session_id, origin_window_id, mtm);
                        } else {
                            teardown_pending_observers_on_main(teardown_target_for_session(
                                session_id, false,
                            ));
                            fail_session_if_current(
                                session_id,
                                CameraEvent::PermissionDenied { session_id },
                            );
                        }
                    });
                });
                unsafe {
                    AVCaptureDevice::requestAccessForMediaType_completionHandler(
                        video_type, &handler,
                    );
                }
            }
            _ => {
                let _ = sender.send(CameraEvent::PermissionDenied { session_id });
                return Ok((session_id, receiver));
            }
        }

        Ok((session_id, receiver))
    }

    /// Stops any active camera scanner session immediately and closes its floating `NSPanel`.
    /// Safe to call from any thread (including `p2p::shutdown()` on app quit). Does nothing to
    /// the UI when no session was active.
    pub fn stop() {
        let taken = take_any_active_capture();
        let target = teardown_target_for_stop(taken.as_ref().map(|s| s.session_id));
        if let Some(active) = taken {
            let capture = active.cancel_and_take_handle();
            stop_capture_async(capture);
        }
        if let Some(target) = target {
            schedule_ui_teardown(target);
        }
    }

    /// Stops **only** the camera scanner session matching `session_id`, leaving any newer session
    /// owned by another window untouched.
    pub fn stop_session(session_id: u64) {
        cancel_session(session_id, true);
    }

    /// Opens macOS System Settings directly to Privacy & Security → Camera.
    pub fn open_camera_privacy_settings() {
        if let Some(url) = NSURL::URLWithString(&NSString::from_str(CAMERA_SYSTEM_SETTINGS_URL)) {
            let _ = NSWorkspace::sharedWorkspace().openURL(&url);
        }
    }

    fn install_active_capture(active: ActiveCameraSession<SessionCapture>) {
        let previous = {
            let mut guard = ACTIVE_CAPTURE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard.install(active)
        };
        let target = teardown_target_for_stop(previous.as_ref().map(|s| s.session_id));
        if let Some(prev) = previous {
            let capture = prev.cancel_and_take_handle();
            stop_capture_async(capture);
        }
        if let Some(target) = target {
            schedule_ui_teardown(target);
        }
    }

    fn stop_capture_async(capture: Option<SessionCapture>) {
        if let Some(SessionCapture {
            control_queue,
            handle,
        }) = capture
        {
            control_queue.exec_async(move || {
                handle.stop_and_release();
            });
        }
    }

    fn fail_background_start(session_id: u64) {
        fail_session_if_current(
            session_id,
            CameraEvent::Unavailable {
                session_id,
                message: CAMERA_BACKGROUND_START_HINT.to_owned(),
            },
        );
    }

    fn fail_session_if_current(session_id: u64, event: CameraEvent) {
        let taken = {
            let mut guard = ACTIVE_CAPTURE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard.take_if_session(session_id)
        };
        if let Some(active) = taken {
            let capture = active.fail_and_take_handle(event);
            stop_capture_async(capture);
        }
        schedule_ui_teardown(teardown_target_for_session(session_id, true));
    }

    fn cancel_session(session_id: u64, close_window: bool) {
        let taken = {
            let mut guard = ACTIVE_CAPTURE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard.take_if_session(session_id)
        };
        if let Some(active) = taken {
            let capture = active.cancel_and_take_handle();
            stop_capture_async(capture);
        }
        schedule_ui_teardown(teardown_target_for_session(session_id, close_window));
    }

    fn finish_decoded_session(session_id: u64, result: QrDecodeResult) {
        let taken = {
            let mut guard = ACTIVE_CAPTURE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard.take_if_session(session_id)
        };
        let Some(active) = taken else {
            return;
        };
        // Stop `AVCaptureSession` completely on `control_queue` BEFORE emitting `Decoded` to
        // Settings so the camera is guaranteed off before the confirmation UI appears (D3 / D9).
        let (sender, capture) = active.into_decode_parts();
        if let Some(SessionCapture {
            control_queue,
            handle,
        }) = capture
        {
            control_queue.exec_async(move || {
                handle.stop_and_release();
                schedule_ui_teardown(teardown_target_for_session(session_id, true));
                let _ = sender.send(CameraEvent::Decoded { session_id, result });
            });
        } else {
            schedule_ui_teardown(teardown_target_for_session(session_id, true));
            let _ = sender.send(CameraEvent::Decoded { session_id, result });
        }
    }

    fn install_pending_permission_observers(
        session_id: u64,
        app: &NSApplication,
        origin_window: Option<&NSWindow>,
    ) {
        let center = NSNotificationCenter::defaultCenter();
        let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
        let main_queue = NSOperationQueue::mainQueue();
        let own_bundle_id = own_bundle_identifier();

        let hide_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            fail_background_start(session_id);
        });
        let own_for_resign = own_bundle_id.clone();
        let resign_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            let frontmost = frontmost_bundle_identifier();
            if should_cancel_pending_permission_on_resign(
                own_for_resign.as_deref(),
                frontmost.as_deref(),
            ) {
                fail_background_start(session_id);
            }
        });
        let workspace_activate_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            let frontmost = frontmost_bundle_identifier();
            if should_cancel_pending_permission_on_resign(
                own_bundle_id.as_deref(),
                frontmost.as_deref(),
            ) {
                fail_background_start(session_id);
            }
        });

        let mut default_observers = Vec::with_capacity(4);
        let mut workspace_observers = Vec::with_capacity(1);
        unsafe {
            default_observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidHideNotification),
                Some(app.as_ref()),
                Some(&main_queue),
                &hide_block,
            ));
            default_observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidResignActiveNotification),
                Some(app.as_ref()),
                Some(&main_queue),
                &resign_block,
            ));
            workspace_observers.push(workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                Some(&main_queue),
                &workspace_activate_block,
            ));
            if let Some(win) = origin_window {
                let win_close_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    cancel_session(session_id, false);
                });
                let win_mini_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    fail_background_start(session_id);
                });
                default_observers.push(center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillCloseNotification),
                    Some(win.as_ref()),
                    Some(&main_queue),
                    &win_close_block,
                ));
                default_observers.push(center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillMiniaturizeNotification),
                    Some(win.as_ref()),
                    Some(&main_queue),
                    &win_mini_block,
                ));
            }
        }

        let previous = PENDING_OBSERVERS.with(|cell| {
            cell.borrow_mut().replace(
                session_id,
                PendingPermissionObservers {
                    default_observers,
                    workspace_observers,
                },
            )
        });
        if let Some((_, prev)) = previous {
            remove_pending_observers(&prev);
        }
    }

    fn handle_permission_granted_on_main(
        session_id: u64,
        origin_window_id: Option<isize>,
        mtm: MainThreadMarker,
    ) {
        if !has_unattached_active_session(session_id) {
            teardown_pending_observers_on_main(teardown_target_for_session(session_id, false));
            return;
        }

        let app = NSApplication::sharedApplication(mtm);
        let (app_active, app_hidden, _, active_win_id, _, _) = current_foreground_state(&app);
        let (origin_visible, origin_mini) = origin_window_visibility(&app, origin_window_id);
        let own_bundle_id = own_bundle_identifier();
        let frontmost = frontmost_bundle_identifier();

        match decide_post_permission_grant(
            app_active,
            app_hidden,
            origin_window_id,
            active_win_id,
            origin_visible,
            origin_mini,
            own_bundle_id.as_deref(),
            frontmost.as_deref(),
        ) {
            PostPermissionGrantAction::OpenNow => {
                open_scanner_on_main(session_id, origin_window_id, mtm);
            }
            PostPermissionGrantAction::WaitForActivation => {
                wait_for_activation_after_grant(session_id, origin_window_id, &app, mtm);
            }
            PostPermissionGrantAction::AbortWithFeedback => {
                fail_background_start(session_id);
            }
        }
    }

    fn wait_for_activation_after_grant(
        session_id: u64,
        origin_window_id: Option<isize>,
        app: &NSApplication,
        mtm: MainThreadMarker,
    ) {
        let center = NSNotificationCenter::defaultCenter();
        let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
        let main_queue = NSOperationQueue::mainQueue();
        let own_bundle_id = own_bundle_identifier();
        let resolved = Arc::new(AtomicBool::new(false));

        let resolved_for_active = resolved.clone();
        let become_active_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            let resolved = resolved_for_active.clone();
            // Defer to the next main-queue turn so observer removal never runs inside this
            // notification block and AppKit finishes restoring `keyWindow`.
            DispatchQueue::main().exec_async(move || {
                // SAFETY: Running inside `DispatchQueue::main()`.
                let mtm = unsafe { MainThreadMarker::new_unchecked() };
                try_open_after_reactivation(session_id, origin_window_id, &resolved, false, mtm);
            });
        });

        let resolved_for_hide = resolved.clone();
        let hide_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            if resolved_for_hide
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                fail_background_start(session_id);
            }
        });

        let resolved_for_workspace = resolved.clone();
        let workspace_activate_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            let frontmost = frontmost_bundle_identifier();
            if should_cancel_pending_permission_on_resign(
                own_bundle_id.as_deref(),
                frontmost.as_deref(),
            ) && resolved_for_workspace
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                fail_background_start(session_id);
            }
        });

        let mut default_observers = Vec::with_capacity(4);
        let mut workspace_observers = Vec::with_capacity(1);
        unsafe {
            default_observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidBecomeActiveNotification),
                Some(app.as_ref()),
                Some(&main_queue),
                &become_active_block,
            ));
            default_observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidHideNotification),
                Some(app.as_ref()),
                Some(&main_queue),
                &hide_block,
            ));
            workspace_observers.push(workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                Some(&main_queue),
                &workspace_activate_block,
            ));
            if let Some(origin_win) =
                origin_window_id.and_then(|id| app.windowWithWindowNumber(id))
            {
                let resolved_for_close = resolved.clone();
                let win_close_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    if resolved_for_close
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        cancel_session(session_id, false);
                    }
                });
                let resolved_for_mini = resolved.clone();
                let win_mini_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    if resolved_for_mini
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        fail_background_start(session_id);
                    }
                });
                default_observers.push(center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillCloseNotification),
                    Some(origin_win.as_ref()),
                    Some(&main_queue),
                    &win_close_block,
                ));
                default_observers.push(center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillMiniaturizeNotification),
                    Some(origin_win.as_ref()),
                    Some(&main_queue),
                    &win_mini_block,
                ));
            }
        }

        let previous = PENDING_OBSERVERS.with(|cell| {
            cell.borrow_mut().replace(
                session_id,
                PendingPermissionObservers {
                    default_observers,
                    workspace_observers,
                },
            )
        });
        if let Some((_, prev)) = previous {
            remove_pending_observers(&prev);
        }

        // Re-check immediately after registering observers to close any activation TOCTOU window.
        try_open_after_reactivation(session_id, origin_window_id, &resolved, false, mtm);
        if resolved.load(Ordering::Acquire) {
            return;
        }

        // Follow-up re-checks across the grace window in case AppKit finishes restoring
        // activation / `keyWindow` without posting another `NSApplicationDidBecomeActiveNotification`.
        for step in [1u32, 3, 6, 8] {
            let delay = TCC_REACTIVATION_RECHECK.saturating_mul(step);
            if delay >= TCC_REACTIVATION_GRACE {
                break;
            }
            if let Ok(recheck_at) = DispatchTime::try_from(delay) {
                let resolved_recheck = resolved.clone();
                let _ = DispatchQueue::main().after(recheck_at, move || {
                    // SAFETY: Running inside `DispatchQueue::main()`.
                    let mtm = unsafe { MainThreadMarker::new_unchecked() };
                    try_open_after_reactivation(
                        session_id,
                        origin_window_id,
                        &resolved_recheck,
                        false,
                        mtm,
                    );
                });
            }
        }

        // Final grace deadline: if Angelos never returns to the foreground, abort cleanly with
        // user-visible feedback instead of silently leaving the scan cancelled or stuck.
        if let Ok(deadline_at) = DispatchTime::try_from(TCC_REACTIVATION_GRACE) {
            let resolved_deadline = resolved;
            let _ = DispatchQueue::main().after(deadline_at, move || {
                // SAFETY: Running inside `DispatchQueue::main()`.
                let mtm = unsafe { MainThreadMarker::new_unchecked() };
                try_open_after_reactivation(
                    session_id,
                    origin_window_id,
                    &resolved_deadline,
                    true,
                    mtm,
                );
            });
        }
    }

    fn try_open_after_reactivation(
        session_id: u64,
        origin_window_id: Option<isize>,
        resolved: &AtomicBool,
        deadline_expired: bool,
        mtm: MainThreadMarker,
    ) {
        if resolved.load(Ordering::Acquire) || !has_unattached_active_session(session_id) {
            return;
        }

        let app = NSApplication::sharedApplication(mtm);
        let (app_active, app_hidden, _, active_win_id, _, _) = current_foreground_state(&app);
        let (origin_visible, origin_mini) = origin_window_visibility(&app, origin_window_id);
        let own_bundle_id = own_bundle_identifier();
        let frontmost = frontmost_bundle_identifier();

        match decide_reactivation_poll(
            app_active,
            app_hidden,
            origin_window_id,
            active_win_id,
            origin_visible,
            origin_mini,
            own_bundle_id.as_deref(),
            frontmost.as_deref(),
            deadline_expired,
        ) {
            PostPermissionGrantAction::OpenNow => {
                if resolved
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    open_scanner_on_main(session_id, origin_window_id, mtm);
                }
            }
            PostPermissionGrantAction::WaitForActivation => {}
            PostPermissionGrantAction::AbortWithFeedback => {
                if resolved
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    fail_background_start(session_id);
                }
            }
        }
    }

    fn open_scanner_on_main(
        session_id: u64,
        origin_window_id: Option<isize>,
        mtm: MainThreadMarker,
    ) {
        teardown_pending_observers_on_main(teardown_target_for_session(session_id, false));

        let gate = {
            let guard = ACTIVE_CAPTURE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(gate) = guard.active_gate_if_current(session_id) else {
                return;
            };
            gate
        };

        // Never start capture if the app or originating window is no longer active in the
        // foreground (for example, after an async TCC permission prompt).
        let app = NSApplication::sharedApplication(mtm);
        let (app_active, app_hidden, active_win, active_win_id, active_win_visible, active_win_mini) =
            current_foreground_state(&app);
        if !should_start_camera_in_foreground(
            app_active,
            app_hidden,
            origin_window_id,
            active_win_id,
            active_win_visible,
            active_win_mini,
        ) {
            fail_background_start(session_id);
            return;
        }

        let Some(video_type) = (unsafe { AVMediaTypeVideo }) else {
            fail_session_if_current(
                session_id,
                CameraEvent::Unavailable {
                    session_id,
                    message: CAMERA_NO_DEVICE_HINT.to_owned(),
                },
            );
            return;
        };

        let Some(device) = (unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video_type) })
        else {
            fail_session_if_current(
                session_id,
                CameraEvent::Unavailable {
                    session_id,
                    message: CAMERA_NO_DEVICE_HINT.to_owned(),
                },
            );
            return;
        };

        let input = match unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) } {
            Ok(input) => input,
            Err(_) => {
                fail_session_if_current(
                    session_id,
                    CameraEvent::Unavailable {
                        session_id,
                        message: "Could not access the Mac camera. Close any app exclusively \
                                  using it, or paste/drop a QR screenshot instead."
                            .to_owned(),
                    },
                );
                return;
            }
        };

        let control_queue = DispatchQueue::new(
            "tech.route.macos.angelos.qr-camera-control",
            DispatchQueueAttr::SERIAL,
        );
        let session = unsafe { AVCaptureSession::new() };
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        let frame_queue = DispatchQueue::new(
            "tech.route.macos.angelos.qr-camera-frames",
            DispatchQueueAttr::SERIAL,
        );
        let delegate = FrameDelegate::new(session_id, gate.clone());

        let configured = unsafe {
            session.beginConfiguration();
            let preset = AVCaptureSessionPreset1280x720;
            if session.canSetSessionPreset(preset) {
                session.setSessionPreset(preset);
            }
            output.setAlwaysDiscardsLateVideoFrames(true);
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*delegate)),
                Some(&frame_queue),
            );
            let input_ref: &AVCaptureInput = input.as_ref();
            let output_ref: &AVCaptureOutput = output.as_ref();
            let ok = if session.canAddInput(input_ref) && session.canAddOutput(output_ref) {
                session.addInput(input_ref);
                session.addOutput(output_ref);
                true
            } else {
                output.setSampleBufferDelegate_queue(None, None);
                false
            };
            session.commitConfiguration();
            ok
        };
        if !configured {
            fail_session_if_current(
                session_id,
                CameraEvent::Unavailable {
                    session_id,
                    message: "Could not start the camera capture session. Paste, drop, or choose \
                              a QR screenshot instead."
                        .to_owned(),
                },
            );
            return;
        }

        // Build the floating AppKit `NSPanel` with a layer-hosting `AVCaptureVideoPreviewLayer`,
        // accessible status label, and Cancel button (key equivalent = Esc).
        let panel_rect = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
        );
        let panel = ScannerPanel::new(session_id, panel_rect, mtm);
        panel.setFloatingPanel(true);
        panel.setLevel(NSFloatingWindowLevel);
        panel.setHidesOnDeactivate(false);
        // SAFETY: `Retained<ScannerPanel>` manages lifetime; disable AppKit's extra release on close.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setTitle(&NSString::from_str(CAMERA_SCANNER_TITLE));

        let content_view = NSView::initWithFrame(NSView::alloc(mtm), panel_rect);
        content_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let preview_rect = NSRect::new(
            NSPoint::new(0.0, FOOTER_HEIGHT),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT - FOOTER_HEIGHT),
        );
        let preview_view = NSView::initWithFrame(NSView::alloc(mtm), preview_rect);
        preview_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        preview_view.setAccessibilityElement(true);
        preview_view.setAccessibilityLabel(Some(&NSString::from_str("Live camera QR viewfinder")));

        let preview_layer = unsafe { AVCaptureVideoPreviewLayer::layerWithSession(&session) };
        if let Some(gravity) = unsafe { AVLayerVideoGravityResizeAspectFill } {
            unsafe { preview_layer.setVideoGravity(gravity) };
        }
        preview_layer.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT - FOOTER_HEIGHT),
        ));
        preview_layer.setAutoresizingMask(
            CAAutoresizingMask::LayerWidthSizable | CAAutoresizingMask::LayerHeightSizable,
        );
        // Layer-hosting NSView: set the custom layer BEFORE `setWantsLayer(true)`.
        let base_layer: &CALayer = preview_layer.as_ref();
        preview_view.setLayer(Some(base_layer));
        preview_view.setWantsLayer(true);

        let status_width = PANEL_WIDTH - (PADDING * 3.0) - CANCEL_WIDTH;
        let status_label =
            NSTextField::wrappingLabelWithString(&NSString::from_str(CAMERA_SCANNER_PROMPT), mtm);
        status_label.setFrame(NSRect::new(
            NSPoint::new(PADDING, 14.0),
            NSSize::new(status_width, 36.0),
        ));
        status_label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        status_label.setAccessibilityLabel(Some(&NSString::from_str("QR scanner status")));

        let cancel_target = CancelTarget::new(session_id, mtm);
        let cancel_button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Cancel"),
                Some(cancel_target.as_ref()),
                Some(sel!(cancelScanning:)),
                mtm,
            )
        };
        cancel_button.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        cancel_button.setFrame(NSRect::new(
            NSPoint::new(PANEL_WIDTH - PADDING - CANCEL_WIDTH, 18.0),
            NSSize::new(CANCEL_WIDTH, CANCEL_HEIGHT),
        ));
        cancel_button.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        cancel_button.setAccessibilityLabel(Some(&NSString::from_str("Cancel QR scanning")));

        content_view.addSubview(&preview_view);
        content_view.addSubview(AsRef::<NSView>::as_ref(&*status_label));
        content_view.addSubview(AsRef::<NSView>::as_ref(&*cancel_button));
        panel.setContentView(Some(&content_view));
        panel.center();

        // Observe panel close, app backgrounding/hiding, and originating-window close/miniaturize
        // so capture stops immediately in every case.
        let center = NSNotificationCenter::defaultCenter();
        let main_queue = NSOperationQueue::mainQueue();
        let close_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            cancel_session(session_id, false);
        });
        let resign_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            cancel_session(session_id, true);
        });
        let hide_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            cancel_session(session_id, true);
        });
        let mut observers = Vec::with_capacity(5);
        unsafe {
            observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowWillCloseNotification),
                Some(panel.as_ref()),
                Some(&main_queue),
                &close_block,
            ));
            observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidResignActiveNotification),
                Some(app.as_ref()),
                Some(&main_queue),
                &resign_block,
            ));
            observers.push(center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidHideNotification),
                Some(app.as_ref()),
                Some(&main_queue),
                &hide_block,
            ));
            if let Some(origin) = active_win.as_ref() {
                let origin_close_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    cancel_session(session_id, true);
                });
                let origin_mini_block = RcBlock::new(move |_: NonNull<NSNotification>| {
                    cancel_session(session_id, true);
                });
                observers.push(center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillCloseNotification),
                    Some(origin.as_ref()),
                    Some(&main_queue),
                    &origin_close_block,
                ));
                observers.push(center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillMiniaturizeNotification),
                    Some(origin.as_ref()),
                    Some(&main_queue),
                    &origin_mini_block,
                ));
            }
        }

        let start_session = SendableSession(session.clone());
        let handle = SendableCaptureHandle {
            session,
            output,
            delegate,
            frame_queue,
        };

        // Re-check foreground state AFTER registering observers (zero TOCTOU window).
        let (still_active, still_hidden, _, cur_win_id, cur_win_visible, cur_win_mini) =
            current_foreground_state(&app);
        if !should_start_camera_in_foreground(
            still_active,
            still_hidden,
            origin_window_id,
            cur_win_id,
            cur_win_visible,
            cur_win_mini,
        ) {
            remove_observers(&observers);
            handle.stop_and_release();
            fail_background_start(session_id);
            return;
        }

        // Attach the capture handle only if this session is still current and active.
        let attach_result = {
            let mut guard = ACTIVE_CAPTURE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard.attach_handle_if_current(
                session_id,
                SessionCapture {
                    control_queue: control_queue.clone(),
                    handle,
                },
            )
        };
        if let Err(unused) = attach_result {
            remove_observers(&observers);
            unused.handle.stop_and_release();
            return;
        }

        let previous = ACTIVE_PANEL.with(|cell| {
            cell.borrow_mut().replace(
                session_id,
                ActivePanel {
                    panel: panel.clone(),
                    status_label,
                    _cancel_target: cancel_target,
                    observers,
                },
            )
        });
        if let Some((_, prev)) = previous {
            cleanup_panel(prev, true);
        }

        panel.makeKeyAndOrderFront(None);

        let start_gate = gate;
        control_queue.exec_async(move || {
            if start_gate.is_active() {
                start_session.start_running();
            }
        });
    }

    fn handle_sample_buffer(
        session_id: u64,
        gate: &Arc<CameraFrameGate>,
        sample_buffer: &CMSampleBuffer,
    ) {
        // Strictly one Vision request in flight at a time; drop late/overlapping frames immediately.
        let Some(permit) = gate.try_begin_frame() else {
            return;
        };
        let Some(pixel_buffer) = (unsafe { sample_buffer.image_buffer() }) else {
            return;
        };
        let Some(qr_symbology) = (unsafe { VNBarcodeSymbologyQR }) else {
            return;
        };

        let request = unsafe { VNDetectBarcodesRequest::new() };
        let symbologies = NSArray::from_slice(&[qr_symbology]);
        unsafe { request.setSymbologies(&symbologies) };

        let options: Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
        let handler = unsafe {
            VNImageRequestHandler::initWithCVPixelBuffer_options(
                VNImageRequestHandler::alloc(),
                &pixel_buffer,
                &options,
            )
        };
        let base_request: &VNRequest = request.as_ref();
        let requests = NSArray::from_slice(&[base_request]);
        if handler.performRequests_error(&requests).is_err() {
            return;
        }

        let mut payloads: Vec<Zeroizing<String>> = Vec::new();
        if let Some(results) = unsafe { request.results() } {
            for observation in results.iter() {
                if let Some(payload) = unsafe { observation.payloadStringValue() } {
                    let text = Zeroizing::new(payload.to_string());
                    if !text.is_empty() {
                        payloads.push(text);
                    }
                }
            }
        }

        let action = gate.finish_frame(permit, &payloads, unix_now_secs(), Instant::now());
        drop(payloads);

        match action {
            CameraFrameAction::Continue => {}
            CameraFrameAction::StatusHint(message) => {
                DispatchQueue::main().exec_async(move || {
                    update_status_on_main(session_id, &message);
                });
            }
            CameraFrameAction::Decoded(result) => {
                finish_decoded_session(session_id, result);
            }
        }
    }

    fn update_status_on_main(session_id: u64, message: &str) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        ACTIVE_PANEL.with(|cell| {
            let guard = cell.borrow();
            if let Some(active) = guard.get_for_session(session_id) {
                active.status_label.setStringValue(&NSString::from_str(message));
            }
        });
    }

    /// Always defers panel teardown and observer removal to the next main-queue turn, scoped
    /// strictly to `target.session_id` (never a wildcard), so `CancelTarget::cancel_scanning`,
    /// `ScannerPanel::cancel_operation`, and AppKit notification blocks are never deallocated
    /// while still executing on the stack AND newer sessions are never torn down (Agy 1 / E2 blocker).
    fn schedule_ui_teardown(target: UiTeardownTarget) {
        DispatchQueue::main().exec_async(move || {
            teardown_pending_observers_on_main(target);
            teardown_panel_on_main(target);
        });
    }

    fn teardown_pending_observers_on_main(target: UiTeardownTarget) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let taken = PENDING_OBSERVERS.with(|cell| cell.borrow_mut().take_if_target(target));
        if let Some(active) = taken {
            remove_pending_observers(&active);
        }
    }

    fn teardown_panel_on_main(target: UiTeardownTarget) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let taken = ACTIVE_PANEL.with(|cell| cell.borrow_mut().take_if_target(target));
        if let Some(active) = taken {
            cleanup_panel(active, target.close_window);
        }
    }

    fn remove_pending_observers(pending: &PendingPermissionObservers) {
        remove_observers(&pending.default_observers);
        let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
        for observer in &pending.workspace_observers {
            unsafe { workspace_center.removeObserver(observer.as_ref()) };
        }
    }

    fn remove_observers(observers: &[Retained<ProtocolObject<dyn NSObjectProtocol>>]) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in observers {
            unsafe { center.removeObserver(observer.as_ref()) };
        }
    }

    fn cleanup_panel(active: ActivePanel, close_window: bool) {
        remove_observers(&active.observers);
        if close_window {
            active.panel.close();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // Registering checks method/protocol encodings against the ObjC runtime in debug builds.
        #[test]
        fn scanner_objc_classes_register() {
            let _ = <FrameDelegate as objc2::ClassType>::class();
            let _ = <ScannerPanel as objc2::ClassType>::class();
            let _ = <CancelTarget as objc2::ClassType>::class();
        }
    }
}
