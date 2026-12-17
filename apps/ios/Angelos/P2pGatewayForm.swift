import HermesCore
import SwiftUI
import UIKit

/// The gateway form's P2P tab for a new gateway: an invite code or `hermes-p2p://pair` link
/// supplied via Paste/typing, in-app QR scan, chosen photo, or OS deep link — checked and previewed
/// offline through core's single pairing-input parser, followed by explicit confirmation (D3) and
/// redemption progress. Pairing runs in the model (`startP2pRedeem(secret:...)`), so it outlives
/// the form; the toolbar's Pair starts it.
struct P2pInviteSections: View {
    @Environment(HermesAppModel.self) private var model
    /// The code or link being typed/pasted; empty when loaded from a QR scan, photo, or deep link.
    @Binding var invite: String
    let check: P2pInviteCheck
    let decodingPhoto: Bool
    let photoError: String?
    /// The last failure is not shown again once the code changes.
    let failureDismissed: Bool
    /// The gateway the form edits, when pairing would add another one beside it.
    let besides: String?
    /// Owner token of the hosting `GatewayEditorView` so another window's pairing state stays isolated.
    let owner: UUID
    let onScanQR: () -> Void
    let onChoosePhoto: () -> Void
    let onPasteInvite: (String) -> Void
    let onClearLoadedInvite: () -> Void

    private var redeemState: HermesAppModel.P2pRedeemState {
        model.p2pRedeemState(forOwner: owner)
    }

    private var pairing: Bool { redeemState.isPairing }
    private var pairingElsewhere: Bool {
        model.isP2pRedeemInProgressElsewhere(forOwner: owner)
    }

    private var hasNonTextLoadedInvite: Bool {
        guard let parsed = check.parsed else { return false }
        return parsed.source != .pasteOrType
    }

    var body: some View {
        if case .pending(let gateway, let message) = redeemState {
            Section {
                Label("Waiting for the server to confirm", systemImage: "clock.badge.checkmark")
                    .font(AppFont.headline)
                Text(message)
                    .font(AppFont.callout)
            } header: {
                Text("Pairing sent")
                    .font(AppFont.footnote)
            } footer: {
                Text("Angelos saved “\(gateway.name)” with its device key and is connecting to it now. Its Pending mark goes once it connects.")
                    .font(AppFont.footnote)
            }
        } else {
            if let parsed = check.parsed, parsed.showsExternalLinkBanner {
                externalLinkBannerSection
            }
            codeSection
            if let parsed = check.parsed {
                previewSection(parsed)
            }
            if case .inProgress(let stage) = redeemState {
                Section {
                    HStack(spacing: 12) {
                        ProgressView()
                        VStack(alignment: .leading, spacing: 2) {
                            Text(stage.progressText)
                            Text("End-to-end encrypted, over HyperDHT.")
                                .font(AppFont.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
            } else if pairingElsewhere {
                Section {
                    Label("Pairing in another window. Wait for it to finish before pairing here.", systemImage: "clock")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            if case .failed(let message) = redeemState, !failureDismissed {
                Section {
                    Label(message, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
        }
    }

    private var externalLinkBannerSection: some View {
        Section {
            Label {
                Text("\(P2pPairingCopy.externalLinkBannerPrefix)\(Text(verbatim: P2pPairingCopy.externalLinkCommand).font(AppFont.mono(.footnote)))\(P2pPairingCopy.externalLinkBannerSuffix)")
                    .font(AppFont.footnote)
            } icon: {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
            }
            .accessibilityElement(children: .combine)
        }
    }

    private var codeSection: some View {
        Section {
            if let parsed = check.parsed, hasNonTextLoadedInvite {
                Label(sourceLoadedDescription(for: parsed.source), systemImage: sourceSymbol(for: parsed.source))
                    .font(AppFont.callout)
                    .foregroundStyle(.secondary)
                Button("Use a Different Code", systemImage: "arrow.uturn.backward") {
                    onClearLoadedInvite()
                }
                .disabled(pairing)
            } else {
                // The system Paste button sits beside the field it fills; Scan QR Code and Choose
                // Photo are plain action rows, like Add Gateway in Settings.
                HStack(alignment: .top, spacing: 12) {
                    TextField("Invite code or link", text: $invite, prompt: Text(verbatim: "hermes-p2p-v1:…"), axis: .vertical)
                        .font(AppFont.mono(.footnote))
                        .lineLimit(3...6)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .privacySensitive()
                        .disabled(pairing || decodingPhoto)
                    pasteInviteButton
                }
                Button("Scan QR Code", systemImage: "qrcode.viewfinder") {
                    onScanQR()
                }
                .disabled(sourceButtonsDisabled)
                Button("Choose Photo", systemImage: "photo.on.rectangle") {
                    onChoosePhoto()
                }
                .disabled(sourceButtonsDisabled)
                if check.secret != nil {
                    Button("Clear Code", systemImage: "xmark.circle") {
                        onClearLoadedInvite()
                    }
                    .font(AppFont.footnote)
                    .disabled(pairing)
                }
                if decodingPhoto {
                    HStack(spacing: 8) {
                        ProgressView()
                        Text("Reading QR code from photo…")
                            .font(AppFont.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
                if let photoError {
                    Label(photoError, systemImage: "exclamationmark.circle")
                        .font(AppFont.footnote)
                        .foregroundStyle(.red)
                } else if case .invalid(let message) = check {
                    Label(message, systemImage: "exclamationmark.circle")
                        .font(AppFont.footnote)
                        .foregroundStyle(.red)
                }
            }
        } header: {
            Text("Invite code")
                .font(AppFont.footnote)
        } footer: {
            Group {
                VStack(alignment: .leading, spacing: 6) {
                    Text("An invite code from the gateway host, not a password or token.")
                    Text("On the server, run \(Text(verbatim: "hermes-p2p [--instance NAME] invite").font(AppFont.mono(.footnote))) and scan its QR code, choose a photo, or paste the code. A code works once and soon expires.")
                    if let besides {
                        Text("Pairing adds a new gateway; “\(besides)” stays as it is.")
                    }
                }
            }
            .font(AppFont.footnote)
        }
    }

    private var sourceButtonsDisabled: Bool {
        pairing || decodingPhoto || check.secret != nil
    }

    // The system's paste button: no "Allow Paste" question, as the owner tapped it.
    private var pasteInviteButton: some View {
        PasteButton(payloadType: String.self) { strings in
            guard let text = strings.first else { return }
            Task { @MainActor in onPasteInvite(text) }
        }
        .labelStyle(.titleAndIcon)
        .buttonBorderShape(.capsule)
        .controlSize(.small)
        .fixedSize()
        .disabled(sourceButtonsDisabled)
    }

    private func sourceLoadedDescription(for source: P2pPairingSource) -> String {
        switch source {
        case .externalLink: "Invite loaded from external link"
        case .cameraScan: "Invite scanned from QR code"
        case .photoImport: "Invite read from photo"
        case .pasteOrType: "Invite entered"
        }
    }

    private func sourceSymbol(for source: P2pPairingSource) -> String {
        switch source {
        case .externalLink: "link"
        case .cameraScan: "qrcode.viewfinder"
        case .photoImport: "photo.on.rectangle"
        case .pasteOrType: "doc.on.clipboard"
        }
    }

    private func previewSection(_ parsed: P2pParsedPairing) -> some View {
        let preview = parsed.preview
        return Section {
            // Prominent server key fingerprint (D3).
            VStack(alignment: .leading, spacing: 4) {
                Text("Server key fingerprint")
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
                Text(verbatim: preview.serverFingerprint)
                    .font(AppFont.mono(.headline))
                    .textSelection(.enabled)
            }
            .padding(.vertical, 2)
            .accessibilityElement(children: .combine)

            LabeledContent(P2pPairingCopy.nameHintUnverifiedLabel) {
                Text(preview.nameHint ?? "None")
                    .foregroundStyle(preview.nameHint == nil ? .secondary : .primary)
            }

            if let bootstrap = preview.bootstrap, !bootstrap.isEmpty {
                LabeledContent("Network") {
                    Text("Custom bootstrap (\(bootstrap.count))")
                        .foregroundStyle(.orange)
                        .font(AppFont.ui(.body, .medium))
                }
                Text(verbatim: bootstrap.joined(separator: ", "))
                    .font(AppFont.mono(.caption))
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            } else {
                LabeledContent("Network", value: "Public HyperDHT")
            }

            LabeledContent(
                "Expires",
                value: Date(timeIntervalSince1970: TimeInterval(preview.expiresAt)).formatted(date: .abbreviated, time: .shortened)
            )
            if preview.likelyExpired {
                Label(P2pPairingCopy.expiredAdvice, systemImage: "exclamationmark.triangle.fill")
                    .font(AppFont.footnote)
                    .foregroundStyle(.orange)
            } else {
                Text(P2pPairingCopy.clockSkewAdvice)
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
            }

            LabeledContent("Invite ID") {
                Text(verbatim: preview.inviteId)
                    .font(AppFont.mono(.caption))
                    .lineLimit(1)
                    .truncationMode(.middle)
            }

            Label(P2pPairingCopy.persistentAccessNotice, systemImage: "lock.shield")
                .font(AppFont.footnote)
                .foregroundStyle(.secondary)
        } header: {
            Text("Confirm Pairing")
                .font(AppFont.footnote)
        }
    }
}

/// A paired P2P gateway in the form: the server it is paired with and this device's key, which
/// the server knows it by. Neither can change; pairing again makes a new gateway.
struct P2pIdentitySection: View {
    let gateway: GatewayConfig

    var body: some View {
        Section {
            if let serverKey = gateway.p2pServerKey, !serverKey.isEmpty {
                LabeledContent("Server key") {
                    Text(verbatim: p2pKeyFingerprint(hexKey: serverKey))
                        .font(AppFont.mono(.callout))
                }
            }
            if let label = gateway.p2pLabel, !label.isEmpty {
                LabeledContent("Name on the server", value: label)
            }
            if let deviceKey = gateway.p2pDevicePublicKey, !deviceKey.isEmpty {
                LabeledContent("This device") {
                    Text(verbatim: p2pKeyFingerprint(hexKey: deviceKey))
                        .font(AppFont.mono(.callout))
                }
                Button("Copy Device Key", systemImage: "doc.on.doc") {
                    UIPasteboard.general.string = deviceKey
                }
            }
            if let bootstrap = gateway.p2pBootstrap, !bootstrap.isEmpty {
                LabeledContent("Network", value: "Custom bootstrap (\(bootstrap.count))")
            }
        } header: {
            Text("P2P")
                .font(AppFont.footnote)
        } footer: {
            Group {
                if gateway.p2pPending {
                    Text("Waiting for the server to confirm the pairing: that happens the first time this gateway connects.")
                } else {
                    Text("Paired with an invite code. The device key stays in this device's Keychain; removing the gateway deletes it.")
                }
            }
            .font(AppFont.footnote)
        }
    }
}

/// Sanitized HyperDHT dial and keepalive diagnostics report for one P2P gateway, plus Copy and Share Debug Log buttons.
struct P2pDiagnosticsSection: View {
    private struct CopyRequest: Equatable {
        let gatewayId: String
        let nonce: Int
    }

    private struct ShareRequest: Equatable {
        let nonce: Int
    }

    private struct SharedDebugLogFile: Identifiable {
        let id = UUID()
        let folder: URL
        let url: URL
    }

    @Environment(HermesAppModel.self) private var model
    let gateway: GatewayConfig

    @State private var report: String?
    @State private var copying = false
    @State private var copied = false
    @State private var copyRequest: CopyRequest?
    @State private var sharing = false
    @State private var shareRequest: ShareRequest?
    @State private var sharedFile: SharedDebugLogFile?
    @State private var activeSharedFolder: URL?

    private static var appVersion: String {
        let info = Bundle.main.infoDictionary
        guard let short = info?["CFBundleShortVersionString"] as? String, !short.isEmpty else {
            return "ios 0.0.0"
        }
        if let build = info?["CFBundleVersion"] as? String, !build.isEmpty {
            return "ios \(short) (\(build))"
        }
        return "ios \(short)"
    }

    var body: some View {
        Section {
            if let report {
                Button(
                    copied ? "Copied Diagnostics" : "Copy Diagnostics",
                    systemImage: copied ? "checkmark" : "doc.on.doc"
                ) {
                    copying = true
                    copied = false
                    copyRequest = CopyRequest(gatewayId: gateway.id, nonce: (copyRequest?.nonce ?? 0) &+ 1)
                }
                .disabled(copying)
                Button(
                    sharing ? "Preparing Debug Log…" : "Share Debug Log",
                    systemImage: "square.and.arrow.up"
                ) {
                    sharing = true
                    shareRequest = ShareRequest(nonce: (shareRequest?.nonce ?? 0) &+ 1)
                }
                .disabled(sharing)
                Text(report)
                    .font(AppFont.mono(.caption2))
                    .textSelection(.enabled)
            } else {
                ProgressView("Loading diagnostics…")
                    .font(AppFont.footnote)
            }
        } header: {
            Text("P2P diagnostics")
                .font(AppFont.footnote)
        } footer: {
            Text("Recent dial and keepalive events from this session. Debug log includes all gateways and contains no keys, secrets, or network addresses.")
                .font(AppFont.footnote)
        }
        .sheet(item: $sharedFile, onDismiss: {
            if let folder = activeSharedFolder {
                try? FileManager.default.removeItem(at: folder)
                activeSharedFolder = nil
            }
        }) { item in
            P2pDebugLogShareSheet(url: item.url) {
                try? FileManager.default.removeItem(at: item.folder)
                if activeSharedFolder == item.folder {
                    activeSharedFolder = nil
                }
                if sharedFile?.id == item.id {
                    sharedFile = nil
                }
            }
        }
        .task(id: gateway.id) {
            report = nil
            copying = false
            copied = false
            copyRequest = nil
            sharing = false
            shareRequest = nil
            let loaded = await model.p2pDiagnosticsReport(gatewayId: gateway.id)
            guard !Task.isCancelled else { return }
            report = loaded
        }
        .task(id: copyRequest) {
            guard let req = copyRequest, req.gatewayId == gateway.id else { return }
            let fresh = await model.p2pDiagnosticsReport(gatewayId: req.gatewayId)
            guard !Task.isCancelled, copyRequest == req else { return }
            report = fresh
            UIPasteboard.general.string = fresh
            copying = false
            copied = true
        }
        .task(id: shareRequest) {
            guard let req = shareRequest else { return }
            let exported = await model.p2pDebugLogExport(appVersion: Self.appVersion)
            guard !Task.isCancelled, shareRequest == req else {
                sharing = false
                return
            }
            let folder = FileManager.default.temporaryDirectory
                .appendingPathComponent("hermes-debug-log-\(UUID().uuidString)", isDirectory: true)
            let fileURL = folder.appendingPathComponent("hermes-p2p-debug-log.txt")
            do {
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                try Data(exported.utf8).write(to: fileURL, options: .atomic)
                if let prev = activeSharedFolder {
                    try? FileManager.default.removeItem(at: prev)
                }
                activeSharedFolder = folder
                sharedFile = SharedDebugLogFile(folder: folder, url: fileURL)
            } catch {
                try? FileManager.default.removeItem(at: folder)
                UIPasteboard.general.string = exported
            }
            sharing = false
        }
    }
}

private struct P2pDebugLogShareSheet: UIViewControllerRepresentable {
    let url: URL
    let onComplete: () -> Void

    func makeUIViewController(context: Context) -> UIActivityViewController {
        let controller = UIActivityViewController(activityItems: [url], applicationActivities: nil)
        controller.completionWithItemsHandler = { _, _, _, _ in
            onComplete()
        }
        return controller
    }

    func updateUIViewController(_ uiViewController: UIActivityViewController, context: Context) {}
}

extension P2pRedeemStage {
    /// What a pairing under way is doing, for its progress row.
    var progressText: String {
        switch self {
        case .creatingIdentity: "Making this device's key…"
        case .connecting: "Finding the server over HyperDHT…"
        case .redeeming: "Redeeming the invite…"
        case .saving: "Saving the gateway…"
        }
    }
}
