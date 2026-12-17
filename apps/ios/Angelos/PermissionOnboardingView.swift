import HermesCore
import SwiftUI
import UIKit

/// Presents the permission onboarding (PLAN item 11) over `RootView`: at the first run, before
/// the first gateway, and for local network alone when the first P2P gateway is added without it.
/// It waits for the window's own sheets (the gateway editor) to close first: SwiftUI shows one
/// presentation at a time.
struct PermissionOnboardingPresenter: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(PermissionOnboarding.self) private var onboarding
    @Environment(\.scenePhase) private var scenePhase
    let window: String

    func body(content: Content) -> some View {
        content
            .fullScreenCover(isPresented: presented) {
                if let session = onboarding.session {
                    PermissionOnboardingView(session: session)
                        .environment(onboarding)
                }
            }
            .task {
                let statuses = await AppPermissions.statuses(record: onboarding.record)
                onboarding.observeGateways(hasP2p: hasP2p, statuses: statuses)
                onboarding.start(.launch, statuses: statuses, hasGateways: !model.gateways.isEmpty)
            }
            .onChange(of: hasP2p) { _, hasP2p in
                Task {
                    let statuses = await AppPermissions.statuses(record: onboarding.record)
                    onboarding.observeGateways(hasP2p: hasP2p, statuses: statuses)
                }
            }
            .onChange(of: scenePhase) { _, phase in
                // Back from iOS Settings: a step allowed there moves on.
                guard phase == .active, onboarding.session != nil else { return }
                Task {
                    let statuses = await AppPermissions.statuses(record: onboarding.record)
                    onboarding.refresh(statuses: statuses)
                }
            }
    }

    private var hasP2p: Bool {
        model.gateways.contains { $0.isP2P }
    }

    private var presented: Binding<Bool> {
        Binding(
            get: { onboarding.session != nil && model.activeModal(window: window) == nil },
            // Only the cover's own buttons end a step; it cannot be swiped away.
            set: { _ in }
        )
    }
}

/// One step: what the permission is for, Continue (iOS's own alert follows) and Not Now. Apple's
/// guidance: a screen before a system alert explains, and leaves "Allow" to the alert itself.
struct PermissionOnboardingView: View {
    @Environment(PermissionOnboarding.self) private var onboarding
    @Environment(\.openURL) private var openURL
    let session: OnboardingSession
    @State private var asking = false
    @State private var status: PermissionStatus?

    var body: some View {
        let step = session.current
        NavigationStack {
            VStack(spacing: 20) {
                Spacer(minLength: 0)
                Image(systemName: step.systemImage)
                    .font(AppFont.symbol(size: 56))
                    .foregroundStyle(.tint)
                    .accessibilityHidden(true)
                Text(step.onboardingTitle)
                    .font(AppFont.ui(.title2, .bold))
                    .multilineTextAlignment(.center)
                    .accessibilityAddTraits(.isHeader)
                Text(step.onboardingMessage)
                    .font(AppFont.body)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                if asking && step == .localNetwork {
                    ProgressView("Waiting for your answer…")
                        .font(AppFont.footnote)
                }
                Spacer(minLength: 0)
                Button {
                    Task { await proceed(step) }
                } label: {
                    Text(status == .denied ? "Open Settings" : "Continue")
                        .font(AppFont.headline)
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.monoProminent)
                .controlSize(.large)
                .disabled(asking)
                Button("Not Now") { onboarding.skip() }
                    .font(AppFont.body)
                    .controlSize(.large)
                    .disabled(asking)
            }
            .padding(24)
            .frame(maxWidth: 540)
            .frame(maxWidth: .infinity)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if session.steps.count > 1 {
                    ToolbarItem(placement: .principal) {
                        Text("Step \(session.index + 1) of \(session.steps.count)")
                            .font(AppFont.subheadline)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .interactiveDismissDisabled()
        .task(id: step) {
            status = await AppPermissions.status(step, record: onboarding.record)
        }
    }

    private func proceed(_ step: PermissionStep) async {
        if status == .denied {
            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
            return
        }
        asking = true
        onboarding.markAsked(step)
        let answer = await AppPermissions.request(step)
        if step == .localNetwork { onboarding.recordLocalNetworkAnswer(answer) }
        asking = false
        onboarding.answered(step)
    }
}

/// Settings ▸ Permissions: each permission this device has, its state, and Grant (iOS's alert, the
/// first time) or Open Settings (iOS asks only once). Read again each time the app comes back.
struct PermissionsSettingsSection: View {
    @Environment(PermissionOnboarding.self) private var onboarding
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    @State private var statuses: [PermissionStep: PermissionStatus] = [:]
    @State private var asking: PermissionStep?

    var body: some View {
        Section {
            ForEach(PermissionStep.allCases.filter { statuses[$0] != nil && statuses[$0] != .notApplicable }, id: \.self) { step in
                row(step, status: statuses[step] ?? .notDetermined)
            }
        } footer: {
            Group {
                Text("Local network is needed for P2P gateways and gateways on your network. iOS asks for each permission once; after that it changes only in the Settings app.")
                    // On the footer, a single view, rather than the section, which a list may hand to each row.
                    .task { await read(probe: true) }
                    .onChange(of: scenePhase) { _, phase in
                        if phase == .active { Task { await read(probe: true) } }
                    }
            }
            .font(AppFont.footnote)
        }
    }

    private func row(_ step: PermissionStep, status: PermissionStatus) -> some View {
        HStack {
            LabeledContent {
                Text(status.label)
            } label: {
                Label(step.title, systemImage: step.systemImage)
                Text(step.detail)
            }
            switch status {
            case .notDetermined:
                Button("Grant") { Task { await grant(step) } }
                    .buttonStyle(.borderless)
                    .disabled(asking != nil)
            case .denied:
                Button("Open Settings") {
                    if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                }
                .buttonStyle(.borderless)
            case .granted, .notApplicable:
                EmptyView()
            }
        }
    }

    /// Reads every status. Local network has no API: once answered, a short probe reads the
    /// setting again without any alert; never asked, it stays "Not Asked" until Grant.
    private func read(probe: Bool) async {
        if probe, asking == nil, onboarding.record.localNetworkAllowed != nil {
            let answer = await LocalNetworkProbe().run(limit: .seconds(5))
            onboarding.recordLocalNetworkAnswer(answer)
        }
        statuses = await AppPermissions.statuses(record: onboarding.record)
    }

    private func grant(_ step: PermissionStep) async {
        asking = step
        onboarding.markAsked(step)
        let answer = await AppPermissions.request(step)
        if step == .localNetwork { onboarding.recordLocalNetworkAnswer(answer) }
        asking = nil
        await read(probe: false)
    }
}

private extension PermissionStep {
    var systemImage: String {
        switch self {
        case .localNetwork: "network"
        case .notifications: "bell.badge"
        case .camera: "qrcode.viewfinder"
        }
    }

    var title: String {
        switch self {
        case .localNetwork: "Local Network"
        case .notifications: "Notifications"
        case .camera: "Camera"
        }
    }

    var detail: String {
        switch self {
        case .localNetwork: "P2P gateways and gateways on your network"
        case .notifications: "Replies, approvals, questions and passwords"
        case .camera: "Only to scan a pairing QR code"
        }
    }

    var onboardingTitle: String {
        switch self {
        case .localNetwork: "Reach Gateways on Your Network"
        case .notifications: "Know When an Agent Needs You"
        case .camera: "Scan a Pairing Code"
        }
    }

    var onboardingMessage: String {
        switch self {
        case .localNetwork:
            "Angelos connects to Hermes gateways on your Wi‑Fi or local network, and P2P gateways may reach this device through it too. iOS asks next; allow it now so the first connection does not fail."
        case .notifications:
            "A notice when a reply arrives or an agent waits on your approval, a question, or a password."
        case .camera:
            "Optional. The camera is used only to scan a Hermes P2P pairing QR code; you can paste the pairing link instead."
        }
    }
}

private extension PermissionStatus {
    var label: String {
        switch self {
        case .granted, .notApplicable: "Allowed"
        case .notDetermined: "Not Asked"
        case .denied: "Not Allowed"
        }
    }
}
