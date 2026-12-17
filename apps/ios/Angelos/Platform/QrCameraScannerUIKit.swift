#if canImport(UIKit) && canImport(AVFoundation)
@preconcurrency import AVFoundation
import SwiftUI
import UIKit

/// Camera permission and hardware availability helper for the in-app QR scanner (D7).
enum QrCameraAuthorization {
    static func hasVideoCamera() -> Bool {
        AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back) != nil
            || AVCaptureDevice.default(for: .video) != nil
    }

    static func currentStatus() -> QrCameraAuthStatus {
        guard hasVideoCamera() else { return .unavailable }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .notDetermined: return .notDetermined
        case .authorized: return .authorized
        case .denied: return .denied
        case .restricted: return .restricted
        @unknown default: return .denied
        }
    }

    static func requestAccess() async -> QrCameraAuthStatus {
        guard hasVideoCamera() else { return .unavailable }
        let current = currentStatus()
        guard current == .notDetermined else { return current }
        let granted = await withCheckedContinuation { continuation in
            AVCaptureDevice.requestAccess(for: .video) { allowed in
                continuation.resume(returning: allowed)
            }
        }
        return granted ? .authorized : .denied
    }
}

/// Live AVFoundation QR scanner view (`AVCaptureSession` + `AVCaptureMetadataOutput`, `.qr` only).
/// - Runs session setup, start, stop, and torch changes on a serial background queue using live
///   `QrCameraLifecycleCore` state (never a stale `@MainActor` snapshot).
/// - Stops capture and turns off the torch BEFORE delivering a valid code (or multi-QR set) to the
///   UI, re-validating lifecycle generation across both `sessionQueue` and `@MainActor`.
/// - Always completes teardown (torch off, `stopRunning()`, delegate cleared) strongly on
///   `sessionQueue` before deallocation.
/// - Rolls back partial input/output setup on configuration error so retries succeed cleanly.
/// - Never logs decoded QR strings or invite secrets.
struct QrCameraScannerView: UIViewRepresentable {
    let isScanning: Bool
    let torchOn: Bool
    let scanGeneration: Int
    let onEvent: @MainActor (QrCameraScanEvent) -> Bool
    let onTorchAvailabilityChanged: @MainActor (Bool) -> Void
    let onCameraStatusMessage: @MainActor (String?) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            onEvent: onEvent,
            onTorchAvailabilityChanged: onTorchAvailabilityChanged,
            onCameraStatusMessage: onCameraStatusMessage
        )
    }

    func makeUIView(context: Context) -> PreviewView {
        let view = PreviewView(frame: .zero)
        context.coordinator.attach(to: view)
        context.coordinator.update(isScanning: isScanning, torchOn: torchOn, scanGeneration: scanGeneration)
        return view
    }

    func updateUIView(_ uiView: PreviewView, context: Context) {
        context.coordinator.onEvent = onEvent
        context.coordinator.onTorchAvailabilityChanged = onTorchAvailabilityChanged
        context.coordinator.onCameraStatusMessage = onCameraStatusMessage
        context.coordinator.update(isScanning: isScanning, torchOn: torchOn, scanGeneration: scanGeneration)
    }

    static func dismantleUIView(_ uiView: PreviewView, coordinator: Coordinator) {
        coordinator.teardown()
    }

    final class PreviewView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }

        var previewLayer: AVCaptureVideoPreviewLayer {
            // Guaranteed by `layerClass`.
            layer as! AVCaptureVideoPreviewLayer
        }

        override init(frame: CGRect) {
            super.init(frame: frame)
            backgroundColor = .black
            previewLayer.videoGravity = .resizeAspectFill
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("Use init(frame:)") }
    }

    final class Coordinator: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
        @MainActor var onEvent: @MainActor (QrCameraScanEvent) -> Bool
        @MainActor var onTorchAvailabilityChanged: @MainActor (Bool) -> Void
        @MainActor var onCameraStatusMessage: @MainActor (String?) -> Void

        private let lifecycle = QrCameraLifecycleCore()
        private let session = AVCaptureSession()
        private let sessionQueue = DispatchQueue(label: "tech.route.angelos.qr-camera", qos: .userInitiated)
        private let metadataQueue = DispatchQueue(label: "tech.route.angelos.qr-metadata", qos: .userInitiated)

        private var configured = false
        private var captureDevice: AVCaptureDevice?

        @MainActor private weak var previewView: PreviewView?
        @MainActor private var rotationCoordinator: AVCaptureDevice.RotationCoordinator?
        @MainActor private var rotationObservation: NSKeyValueObservation?
        private var notificationObservers: [NSObjectProtocol] = []

        @MainActor
        init(
            onEvent: @escaping @MainActor (QrCameraScanEvent) -> Bool,
            onTorchAvailabilityChanged: @escaping @MainActor (Bool) -> Void,
            onCameraStatusMessage: @escaping @MainActor (String?) -> Void
        ) {
            self.onEvent = onEvent
            self.onTorchAvailabilityChanged = onTorchAvailabilityChanged
            self.onCameraStatusMessage = onCameraStatusMessage
            super.init()
            installObservers()
        }

        deinit {
            for observer in notificationObservers {
                NotificationCenter.default.removeObserver(observer)
            }
        }

        @MainActor
        func attach(to view: PreviewView) {
            previewView = view
            view.previewLayer.session = session
        }

        @MainActor
        func update(isScanning: Bool, torchOn: Bool, scanGeneration: Int) {
            lifecycle.update(isScanning: isScanning, torchOn: torchOn, scanGeneration: scanGeneration)
            enqueueReconcile()
        }

        @MainActor
        func teardown() {
            lifecycle.beginTeardown()
            rotationObservation?.invalidate()
            rotationObservation = nil
            rotationCoordinator = nil
            for observer in notificationObservers {
                NotificationCenter.default.removeObserver(observer)
            }
            notificationObservers.removeAll()
            previewView?.previewLayer.session = nil
            previewView = nil

            // Capture `self` strongly in this finite one-shot teardown block so torch-off,
            // `session.stopRunning()`, and delegate clearing ALWAYS run on `sessionQueue`
            // before deallocation (Agy 1).
            sessionQueue.async {
                self.applyTorch(false)
                if self.session.isRunning {
                    self.session.stopRunning()
                }
                for output in self.session.outputs {
                    if let meta = output as? AVCaptureMetadataOutput {
                        meta.setMetadataObjectsDelegate(nil, queue: nil)
                    }
                }
            }
        }

        @MainActor
        private func installObservers() {
            let center = NotificationCenter.default
            let resign = center.addObserver(
                forName: UIApplication.willResignActiveNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.pauseForLifecycle()
            }
            let bg = center.addObserver(
                forName: UIApplication.didEnterBackgroundNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.pauseForLifecycle()
            }
            let active = center.addObserver(
                forName: UIApplication.didBecomeActiveNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.resumeFromLifecycle()
            }
            let interrupted = center.addObserver(
                forName: AVCaptureSession.wasInterruptedNotification,
                object: session,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage("Camera is paused while another app or split view uses it.")
                }
            }
            let ended = center.addObserver(
                forName: AVCaptureSession.interruptionEndedNotification,
                object: session,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage(nil)
                }
            }
            let runtimeErr = center.addObserver(
                forName: AVCaptureSession.runtimeErrorNotification,
                object: session,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage("The camera could not stay active. Try again, choose a photo, or paste the code.")
                }
            }
            notificationObservers = [resign, bg, active, interrupted, ended, runtimeErr]
        }

        private func pauseForLifecycle() {
            lifecycle.pauseForLifecycle()
            enqueueReconcile()
        }

        private func resumeFromLifecycle() {
            lifecycle.resumeFromLifecycle()
            enqueueReconcile()
        }

        /// Reconciles `AVCaptureSession` and torch against the CURRENT live directive on
        /// `sessionQueue`, never against a stale `@MainActor` snapshot (Agy 2).
        private func enqueueReconcile() {
            sessionQueue.async { [weak self] in
                guard let self, !self.lifecycle.isTornDown else { return }
                let directive = self.lifecycle.currentSessionDirective()
                if directive.shouldRun {
                    self.configureIfNeeded()
                    // Re-check live state after potentially slow hardware configuration.
                    let afterConfig = self.lifecycle.currentSessionDirective()
                    if afterConfig.shouldRun, self.configured {
                        if !self.session.isRunning {
                            self.session.startRunning()
                        }
                        // Re-check live state after blocking `startRunning()` so a mid-start pause
                        // or teardown never briefly flashes the torch or leaves capture running (Agy 4).
                        let afterStart = self.lifecycle.currentSessionDirective()
                        if afterStart.shouldRun {
                            self.applyTorch(afterStart.wantTorch)
                        } else {
                            self.applyTorch(false)
                            if self.session.isRunning {
                                self.session.stopRunning()
                            }
                        }
                    } else {
                        self.applyTorch(false)
                        if self.session.isRunning {
                            self.session.stopRunning()
                        }
                    }
                } else {
                    self.applyTorch(false)
                    if self.session.isRunning {
                        self.session.stopRunning()
                    }
                }
            }
        }

        private func configureIfNeeded() {
            guard !configured, !lifecycle.isTornDown else { return }
            guard let device = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back)
                ?? AVCaptureDevice.default(for: .video)
            else {
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage("No camera is available on this device.")
                    self.onTorchAvailabilityChanged(false)
                }
                return
            }

            session.beginConfiguration()
            var committed = false
            var addedInput: AVCaptureDeviceInput?
            var addedOutput: AVCaptureMetadataOutput?
            defer {
                // Roll back any partially attached input/output/delegate so a later retry starts
                // from a clean session instead of failing at `canAddInput` (Agy 9 / Claude 5).
                if !committed {
                    if let addedOutput {
                        addedOutput.setMetadataObjectsDelegate(nil, queue: nil)
                        session.removeOutput(addedOutput)
                    }
                    if let addedInput {
                        session.removeInput(addedInput)
                    }
                }
                session.commitConfiguration()
                if committed {
                    let hasTorch = device.hasTorch && device.isTorchAvailable
                    Task { @MainActor [weak self] in
                        guard let self, !self.lifecycle.isTornDown else { return }
                        self.onCameraStatusMessage(nil)
                        self.onTorchAvailabilityChanged(hasTorch)
                        self.setupRotationCoordinator(for: device)
                    }
                }
            }

            if session.canSetSessionPreset(.high) {
                session.sessionPreset = .high
            }

            do {
                let input = try AVCaptureDeviceInput(device: device)
                guard session.canAddInput(input) else {
                    Task { @MainActor [weak self] in
                        guard let self, !self.lifecycle.isTornDown else { return }
                        self.onCameraStatusMessage("Could not start the camera input.")
                    }
                    return
                }
                session.addInput(input)
                addedInput = input
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage("Could not access the camera.")
                }
                return
            }

            let metadataOutput = AVCaptureMetadataOutput()
            guard session.canAddOutput(metadataOutput) else {
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage("Could not configure QR detection on this camera.")
                }
                return
            }
            session.addOutput(metadataOutput)
            addedOutput = metadataOutput
            guard metadataOutput.availableMetadataObjectTypes.contains(.qr) else {
                Task { @MainActor [weak self] in
                    guard let self, !self.lifecycle.isTornDown else { return }
                    self.onCameraStatusMessage("QR scanning is not available on this camera.")
                }
                return
            }
            // Restrict strictly to QR codes (D7) and attach delegate only after verifying QR support.
            metadataOutput.metadataObjectTypes = [.qr]
            metadataOutput.setMetadataObjectsDelegate(self, queue: metadataQueue)

            configureFocus(for: device)
            captureDevice = device
            configured = true
            committed = true
        }

        private func configureFocus(for device: AVCaptureDevice) {
            do {
                try device.lockForConfiguration()
                if device.isFocusModeSupported(.continuousAutoFocus) {
                    device.focusMode = .continuousAutoFocus
                }
                if device.isAutoFocusRangeRestrictionSupported {
                    device.autoFocusRangeRestriction = .near
                }
                device.unlockForConfiguration()
            } catch {
                // Non-fatal: camera still scans with default focus settings.
            }
        }

        private func applyTorch(_ on: Bool) {
            guard let device = captureDevice, device.hasTorch, device.isTorchAvailable else { return }
            let targetMode: AVCaptureDevice.TorchMode = on ? .on : .off
            guard device.torchMode != targetMode else { return }
            do {
                try device.lockForConfiguration()
                device.torchMode = targetMode
                device.unlockForConfiguration()
            } catch {
                // Ignore transient torch errors while camera transitions.
            }
        }

        @MainActor
        private func setupRotationCoordinator(for device: AVCaptureDevice) {
            guard !lifecycle.isTornDown, let previewLayer = previewView?.previewLayer else { return }
            rotationObservation?.invalidate()
            let coordinator = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: previewLayer)
            let applyAngle: @MainActor (CGFloat) -> Void = { [weak previewLayer] angle in
                if let connection = previewLayer?.connection, connection.isVideoRotationAngleSupported(angle) {
                    connection.videoRotationAngle = angle
                }
            }
            applyAngle(coordinator.videoRotationAngleForHorizonLevelPreview)
            rotationObservation = coordinator.observe(
                \.videoRotationAngleForHorizonLevelPreview,
                options: [.new]
            ) { _, change in
                guard let angle = change.newValue else { return }
                Task { @MainActor in
                    applyAngle(angle)
                }
            }
            rotationCoordinator = coordinator
        }

        nonisolated func metadataOutput(
            _ output: AVCaptureMetadataOutput,
            didOutput metadataObjects: [AVMetadataObject],
            from connection: AVCaptureConnection
        ) {
            guard !lifecycle.isTornDown, lifecycle.gate.isAcceptingFrames else { return }
            var payloads: [String] = []
            payloads.reserveCapacity(metadataObjects.count)
            for object in metadataObjects {
                guard let readable = object as? AVMetadataMachineReadableCodeObject,
                      readable.type == .qr,
                      let value = readable.stringValue,
                      !value.isEmpty
                else { continue }
                payloads.append(value)
            }
            guard !payloads.isEmpty else { return }

            lifecycle.handleFrame(
                payloads: payloads,
                scheduleStopAndThen: { [weak self] afterStop in
                    guard let self else { return }
                    self.sessionQueue.async {
                        self.applyTorch(false)
                        if self.session.isRunning {
                            self.session.stopRunning()
                        }
                        afterStop()
                    }
                },
                deliverOnMain: { work in
                    Task { @MainActor in
                        work()
                    }
                },
                onEvent: { [weak self] event in
                    self?.onEvent(event) ?? false
                }
            )
        }
    }
}
#endif
