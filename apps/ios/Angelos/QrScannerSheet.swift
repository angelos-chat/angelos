import HermesCore
import PhotosUI
import SwiftUI
import UIKit

/// In-app QR scanner sheet (D3 / D7 / D12):
/// - Live AVFoundation QR-only viewfinder when camera access is granted.
/// - Lazy camera permission prompt; denied/restricted shows a direct "Open iOS Settings" link;
///   unavailable/denied always keeps Choose Photo and Cancel (paste/type) available.
/// - Stops capture on first valid code, on dismiss, while `PhotosPicker` is open or a chosen photo
///   is pending/decoding, or whenever `scenePhase != .active`.
/// - Separates transient `isVisible` (`onAppear`/`onDisappear`) from terminal `hasCompleted`, so a
///   child modal (such as `PhotosPicker` in iPhone landscape) or re-presentation never bricks the
///   sheet.
/// - Covers the sheet with `AdminPrivacyCover()` whenever the app leaves the foreground.
/// - If multiple distinct Hermes pairing QRs appear in a frame or chosen photo, asks the user to
///   pick one explicitly instead of guessing.
struct QrScannerSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL

    let onSelect: (P2pParsedPairing) -> Void

    @State private var authStatus: QrCameraAuthStatus = .notDetermined
    @State private var torchAvailable = false
    @State private var torchOn = false
    @State private var scanGeneration = 0
    @State private var isVisible = false
    @State private var hasCompleted = false
    @State private var statusHint: String?
    @State private var cameraStatusMessage: String?
    @State private var showingPhotoPicker = false
    @State private var selectedPhoto: PhotosPickerItem?
    @State private var decodingPhoto = false
    @State private var photoDecodeTask: Task<Void, Never>?
    @State private var photoDecodeGeneration: UInt64 = 0
    @State private var multipleCandidates: [P2pParsedPairing] = []

    private var isLiveCameraActive: Bool {
        authStatus == .authorized
            && scenePhase == .active
            && isVisible
            && !hasCompleted
            && !showingPhotoPicker
            && selectedPhoto == nil
            && multipleCandidates.isEmpty
            && !decodingPhoto
    }

    var body: some View {
        NavigationStack {
            Group {
                if !multipleCandidates.isEmpty {
                    QrCandidatePickerList(
                        candidates: multipleCandidates,
                        onPick: { candidate in
                            complete(with: candidate)
                        },
                        onRetry: {
                            cancelPhotoDecode()
                            multipleCandidates = []
                            hasCompleted = false
                            statusHint = nil
                            scanGeneration &+= 1
                        }
                    )
                } else {
                    scannerBody
                }
            }
            .navigationTitle("Scan QR Code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        hasCompleted = true
                        torchOn = false
                        cancelPhotoDecode()
                        dismiss()
                    }
                }
                if authStatus == .authorized && torchAvailable && multipleCandidates.isEmpty {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button {
                            torchOn.toggle()
                        } label: {
                            Image(systemName: torchOn ? "flashlight.on.fill" : "flashlight.off.fill")
                        }
                        .disabled(!isLiveCameraActive)
                        .accessibilityLabel("Flashlight")
                        .accessibilityValue(torchOn ? "On" : "Off")
                    }
                }
            }
            .photosPicker(isPresented: $showingPhotoPicker, selection: $selectedPhoto, matching: .images)
        }
        .modifier(AdminPrivacyCovered())
        .task {
            authStatus = await QrCameraAuthorization.requestAccess()
        }
        .onAppear {
            isVisible = true
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active {
                let current = QrCameraAuthorization.currentStatus()
                if current != authStatus && current != .notDetermined {
                    authStatus = current
                }
            } else {
                torchOn = false
            }
        }
        .onChange(of: showingPhotoPicker) { _, presented in
            if presented {
                torchOn = false
            }
        }
        .onChange(of: selectedPhoto) { _, item in
            guard let item else { return }
            selectedPhoto = nil
            decodePickedPhoto(item)
        }
        .onDisappear {
            isVisible = false
            torchOn = false
            if !showingPhotoPicker {
                cancelPhotoDecode()
            }
        }
    }

    @ViewBuilder
    private var scannerBody: some View {
        switch authStatus {
        case .notDetermined:
            VStack(spacing: 12) {
                ProgressView()
                Text("Checking camera permission…")
                    .font(AppFont.callout)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .authorized:
            ZStack {
                QrCameraScannerView(
                    isScanning: isLiveCameraActive,
                    torchOn: torchOn,
                    scanGeneration: scanGeneration,
                    onEvent: handleCameraEvent,
                    onTorchAvailabilityChanged: { available in
                        torchAvailable = available
                        if !available { torchOn = false }
                    },
                    onCameraStatusMessage: { message in
                        cameraStatusMessage = message
                    }
                )
                .ignoresSafeArea(edges: .bottom)

                VStack {
                    Spacer()
                    RoundedRectangle(cornerRadius: 20, style: .continuous)
                        .strokeBorder(.white.opacity(0.85), lineWidth: 2.5)
                        .frame(width: 240, height: 240)
                        .shadow(color: .black.opacity(0.45), radius: 8)
                        .accessibilityHidden(true)
                    Spacer()
                    scannerFooter
                }
                .padding()
            }
        case .denied, .restricted:
            ContentUnavailableView {
                Label("Camera Access Needed", systemImage: "camera.fill")
            } description: {
                Text(
                    authStatus == .restricted
                        ? "Camera access is restricted on this device. Choose a photo of the QR code or paste the invite code instead."
                        : "Allow Angelos to use the camera in iOS Settings to scan QR codes, or choose a photo or paste the invite code instead."
                )
            } actions: {
                if authStatus == .denied {
                    Button("Open iOS Settings", systemImage: "gear") {
                        if let url = URL(string: UIApplication.openSettingsURLString) {
                            openURL(url)
                        }
                    }
                    .buttonStyle(.monoProminent)
                }
                photoFallbackButton
                fallbackStatusView
            }
        case .unavailable:
            ContentUnavailableView {
                Label("No Camera Available", systemImage: "camera.metering.unknown")
            } description: {
                Text("This device does not have a camera available for scanning. Choose a photo of the QR code or paste the invite code instead.")
            } actions: {
                photoFallbackButton
                fallbackStatusView
            }
        }
    }

    @ViewBuilder
    private var fallbackStatusView: some View {
        if decodingPhoto {
            HStack(spacing: 8) {
                ProgressView()
                Text("Reading QR code from photo…")
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
            }
            .padding(.top, 4)
        } else if let statusHint {
            Label(statusHint, systemImage: "exclamationmark.circle")
                .font(AppFont.footnote)
                .foregroundStyle(.red)
                .multilineTextAlignment(.center)
                .padding(.top, 4)
        }
    }

    private var scannerFooter: some View {
        VStack(spacing: 10) {
            if decodingPhoto {
                HStack(spacing: 8) {
                    ProgressView()
                    Text("Reading QR code from photo…")
                        .font(AppFont.footnote)
                }
            } else if let message = cameraStatusMessage ?? statusHint {
                Label(message, systemImage: "exclamationmark.circle.fill")
                    .font(AppFont.footnote)
                    .foregroundStyle(.orange)
                    .multilineTextAlignment(.center)
            } else {
                Text("Point the camera at the QR code shown by \(Text(verbatim: P2pPairingCopy.externalLinkCommand).font(AppFont.mono(.footnote))).")
                    .font(AppFont.footnote)
                    .multilineTextAlignment(.center)
            }
            photoFallbackButton
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .frame(maxWidth: 420)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    private var photoFallbackButton: some View {
        Button {
            torchOn = false
            showingPhotoPicker = true
        } label: {
            Label("Choose Photo", systemImage: "photo.on.rectangle")
        }
        .buttonStyle(.bordered)
        .disabled(decodingPhoto || showingPhotoPicker)
    }

    private func cancelPhotoDecode() {
        photoDecodeGeneration &+= 1
        photoDecodeTask?.cancel()
        photoDecodeTask = nil
        decodingPhoto = false
    }

    private func handleCameraEvent(_ event: QrCameraScanEvent) -> Bool {
        guard !hasCompleted,
              isVisible,
              scenePhase == .active,
              !showingPhotoPicker,
              selectedPhoto == nil,
              !decodingPhoto,
              multipleCandidates.isEmpty
        else {
            // If a terminal scan result was dropped because of a transient UI guard (e.g.
            // `PhotosPicker` opened or `scenePhase` left `.active` before `updateUIView` ran),
            // bump `scanGeneration` so SwiftUI always reconciles capture when active again.
            if !hasCompleted, event.requiresCaptureStop {
                scanGeneration &+= 1
            }
            return false
        }
        switch event {
        case .foundSingle(let parsed):
            cancelPhotoDecode()
            complete(with: parsed)
            return true
        case .foundMultiple(let candidates):
            cancelPhotoDecode()
            hasCompleted = true
            torchOn = false
            multipleCandidates = candidates
            UINotificationFeedbackGenerator().notificationOccurred(.warning)
            AccessibilityNotification.Announcement(
                "Multiple Hermes pairing QR codes found. Choose one to review."
            ).post()
            return true
        case .hint(let message):
            statusHint = message
            AccessibilityNotification.Announcement(message).post()
            return true
        }
    }

    private func decodePickedPhoto(_ item: PhotosPickerItem) {
        cancelPhotoDecode()
        let generation = photoDecodeGeneration
        decodingPhoto = true
        torchOn = false
        statusHint = nil
        photoDecodeTask = Task {
            defer {
                if photoDecodeGeneration == generation {
                    decodingPhoto = false
                    photoDecodeTask = nil
                }
            }
            let outcome = await QrPhotoPickerLoader.loadAndDecode(item)
            guard !Task.isCancelled, !hasCompleted, photoDecodeGeneration == generation else { return }
            switch outcome {
            case .single(let parsed):
                complete(with: parsed)
            case .multiple(let candidates):
                hasCompleted = true
                torchOn = false
                multipleCandidates = candidates
                AccessibilityNotification.Announcement(
                    "Multiple Hermes pairing QR codes found in the photo. Choose one to review."
                ).post()
            case .noCodesFound:
                statusHint = "No QR code was found in that photo. Try another photo or paste the code."
            case .failed(let message):
                statusHint = message
            }
        }
    }

    private func complete(with parsed: P2pParsedPairing) {
        hasCompleted = true
        torchOn = false
        cancelPhotoDecode()
        UINotificationFeedbackGenerator().notificationOccurred(.success)
        AccessibilityNotification.Announcement("Pairing QR code ready to review.").post()
        onSelect(parsed)
        dismiss()
    }
}

/// Explicit chooser shown whenever a photo or camera frame contains multiple distinct valid Hermes
/// pairing QR codes (D3 / D7 / D12). Never guesses and never displays the bearer secret.
struct QrCandidatePickerList: View {
    let candidates: [P2pParsedPairing]
    let onPick: (P2pParsedPairing) -> Void
    let onRetry: (() -> Void)?

    var body: some View {
        List {
            Section {
                ForEach(candidates, id: \.preview) { candidate in
                    Button {
                        onPick(candidate)
                    } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: candidate.preview.serverFingerprint)
                                .font(AppFont.mono(.headline))
                                .foregroundStyle(.primary)
                            if let hint = candidate.preview.nameHint, !hint.isEmpty {
                                Text("\(P2pPairingCopy.nameHintUnverifiedLabel): \(hint)")
                                    .font(AppFont.subheadline)
                                    .foregroundStyle(.secondary)
                            }
                            HStack(spacing: 8) {
                                Text(
                                    candidate.preview.bootstrap.map { "Custom bootstrap (\($0.count))" }
                                        ?? "Public HyperDHT"
                                )
                                Text("·")
                                Text(
                                    "Expires \(Date(timeIntervalSince1970: TimeInterval(candidate.preview.expiresAt)).formatted(date: .abbreviated, time: .shortened))"
                                )
                            }
                            .font(AppFont.caption)
                            .foregroundStyle(.secondary)
                        }
                        .padding(.vertical, 2)
                    }
                    .accessibilityElement(children: .combine)
                }
            } header: {
                Text("Multiple Pairing QR Codes Found")
                    .font(AppFont.footnote)
            } footer: {
                Text("Choose the server you want to review before pairing. Nothing is redeemed until you tap Pair.")
                    .font(AppFont.footnote)
            }

            if let onRetry {
                Section {
                    Button("Scan Again", systemImage: "qrcode.viewfinder") {
                        onRetry()
                    }
                }
            }
        }
        .listStyle(.insetGrouped)
    }
}
