import HermesCore
import SwiftUI

/// The screen "open Settings at this pane" shows (a palette row names the pane): its page, or the
/// pane itself where the page lists several (Providers & keys' two). The panes with no screen on
/// the phone (voice and wake word, the pet) say so.
struct AdminPaneDestination: View {
    @Environment(HermesAppModel.self) private var model
    let pane: SettingsPaneId
    @Binding var editor: GatewayEditorTarget?

    var body: some View {
        switch pane {
        case .providers: AdminProvidersView().id(model.settings.scope)
        case .keys: AdminKeysView().id(model.settings.scope)
        default:
            if let page = pane.page {
                SettingsPageDestination(page: page, editor: $editor)
            } else {
                ContentUnavailableView("Not here", systemImage: "questionmark",
                                       description: Text("This phone has no screen for that."))
            }
        }
    }
}

/// A gateway profile's page (§6.8, Android's A11): each reads and writes the profile its "Applies
/// to" picker names, and a write never moves to another gateway or profile (`settingsWriteScope`).
struct AdminPageDestination: View {
    @Environment(HermesAppModel.self) private var model
    let page: SettingsPageId

    var body: some View {
        if page == .providersAndKeys {
            // Its two parts are pushed from it and follow the scope themselves; a new identity here
            // when their own "Applies to" changes would pop them.
            AdminProvidersAndKeysView()
        } else {
            destination.id(model.settings.scope)
        }
    }

    @ViewBuilder
    private var destination: some View {
        switch page {
        case .models: AdminModelsView()
        case .configuration: AdminConfigurationView()
        case .profiles: AdminProfilesView()
        case .memoryAndCurator: AdminMemoryView()
        case .delegation: AdminDelegationView()
        case .scheduledJobs: AdminCronView()
        case .messaging: AdminMessagingView()
        case .webhooks: AdminWebhooksView()
        case .statusAndUsage: AdminStatusUsageView()
        case .vault: AdminVaultView()
        case .billing: AdminBillingView()
        default:
            ContentUnavailableView("Not here", systemImage: "questionmark",
                                   description: Text("This phone has no screen for that."))
        }
    }
}

/// Settings ▸ Providers & keys: the profile's providers and sign-ins, and its keys and environment,
/// each on its own screen (as Configuration lists its sections).
private struct AdminProvidersAndKeysView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        List {
            AdminScopeSection()
            Section {
                ForEach([SettingsPaneId.providers, .keys]) { pane in
                    NavigationLink {
                        AdminPaneDestination(pane: pane, editor: .constant(nil))
                    } label: {
                        Label(pane.label, systemImage: pane.systemImage)
                    }
                }
            }
        }
        .navigationTitle(SettingsPageId.providersAndKeys.title)
    }
}

// MARK: - Shared pieces

/// "Applies to": the gateway profile the admin panes act on (Android's scope bar), at the top of
/// each pane; Settings' scoped group headings name it. Switching asks first when unsaved edits
/// would be dropped, and names them (`review P2`).
struct AdminScopePicker: View {
    @Environment(HermesAppModel.self) private var model
    @State private var pendingSwitch: PendingScopeSwitch?

    /// A scope the user picked, held until they confirm dropping the current edits.
    private struct PendingScopeSwitch: Equatable {
        let scope: ProfileScope
        let losses: [String]
    }

    var body: some View {
        let options = model.settingsScopeOptions
        let switchTitle = pendingSwitch.map { pending in
            "\(model.gateway(pending.scope.gatewayId)?.name ?? pending.scope.gatewayId) · \(pending.scope.profile)"
        } ?? "another profile"
        Picker("Applies to", selection: Binding(
            get: { model.settings.scope },
            set: { (next: ProfileScope?) in
                guard let next, next != model.settings.scope else { return }
                let losses = model.settingsUnsavedEditLabels(forGatewayId: next.gatewayId)
                if losses.isEmpty {
                    model.selectSettingsScope(next)
                } else {
                    pendingSwitch = PendingScopeSwitch(scope: next, losses: losses)
                }
            }
        )) {
            if let current = model.settings.scope, !options.contains(where: { $0.scope == current }) {
                let gateway = model.gateway(current.gatewayId)?.name ?? current.gatewayId
                Text("\(gateway) · \(current.profile) (unavailable)").tag(Optional(current))
            }
            ForEach(options) { option in
                Text(option.label).tag(Optional(option.scope))
            }
        }
        .alert(
            "Switch to \(switchTitle)?",
            isPresented: Binding(get: { pendingSwitch != nil }, set: { if !$0 { pendingSwitch = nil } }),
            presenting: pendingSwitch
        ) { pending in
            Button("Discard and Switch", role: .destructive) {
                model.selectSettingsScope(pending.scope)
            }
            Button("Cancel", role: .cancel) {}
        } message: { pending in
            Text("Unsaved changes in \(pending.losses.joined(separator: ", ")) for the current profile will be lost.")
        }
        // Refresh the selection when the available profiles change.
        .task(id: options.map(\.id)) { model.ensureSettingsScope() }
    }
}

/// The scope picker as a pane's first section.
struct AdminScopeSection: View {
    var body: some View {
        Section {
            AdminScopePicker()
        }
    }
}

/// The Profiles pane's choice: a gateway, when several are connected (it manages a gateway's
/// profiles, not one profile's settings).
struct AdminGatewaySection: View {
    @Environment(HermesAppModel.self) private var model
    /// A gateway picked while the current one has unsaved edits: the question names them first.
    @State private var pendingGateway: PendingGatewaySwitch?

    private struct PendingGatewaySwitch: Identifiable {
        let id: String
        let losses: [String]
    }

    var body: some View {
        let options = model.settingsGatewayOptions
        let current = model.settings.scope?.gatewayId ?? ""
        if options.count > 1 || !options.contains(where: { $0.id == current }) {
            Section {
                Picker("Gateway", selection: Binding(
                    get: { model.settings.scope?.gatewayId ?? "" },
                    set: { next in
                        guard next != model.settings.scope?.gatewayId else { return }
                        let losses = model.profileUnsavedEditLabels() + model.settingsUnsavedEditLabels()
                        if losses.isEmpty {
                            model.selectSettingsGateway(next)
                        } else {
                            pendingGateway = PendingGatewaySwitch(id: next, losses: losses)
                        }
                    }
                )) {
                    if !options.contains(where: { $0.id == current }) {
                        Text(model.gateway(current)?.name ?? current).tag(current)
                    }
                    ForEach(options) { option in
                        Text(option.name).tag(option.id)
                    }
                }
            }
            .alert(
                "Switch to \(pendingGateway.map { model.gateway($0.id)?.name ?? $0.id } ?? "another gateway")?",
                isPresented: Binding(get: { pendingGateway != nil }, set: { if !$0 { pendingGateway = nil } }),
                presenting: pendingGateway
            ) { pending in
                Button("Discard and Switch", role: .destructive) {
                    model.selectSettingsGateway(pending.id)
                }
                Button("Cancel", role: .cancel) {}
            } message: { pending in
                Text("Unsaved changes in \(pending.losses.joined(separator: ", ")) will be lost.")
            }
        }
    }
}

/// A pane's last error or notice, as its first section (Android's `SettingsBanner`).
struct AdminBannerSection: View {
    let error: String?
    let notice: String?

    var body: some View {
        if let error {
            Section {
                Label(error, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
            }
        } else if let notice {
            Section {
                Label(notice, systemImage: "checkmark.circle")
                    .foregroundStyle(.green)
            }
        }
    }
}

/// A part of a pane that is still loading, or failed: a spinner, or the error and Retry.
struct AdminLoadRow: View {
    let error: String?
    let retry: () -> Void

    var body: some View {
        if let error {
            VStack(alignment: .leading, spacing: 8) {
                Text(error)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
                Button("Retry", systemImage: "arrow.clockwise", action: retry)
                    .buttonStyle(.borderless)
            }
        } else {
            HStack {
                Spacer()
                ProgressView()
                Spacer()
            }
        }
    }
}

/// A field for a secret: masked, no capitals or corrections. Its value lives in a model draft that
/// clears on submit, cancel, leaving the pane, a scope switch and leaving Settings (Owner
/// Decision 3).
struct AdminSecretField: View {
    let title: String
    @Binding var text: String
    var prompt: String?

    var body: some View {
        SecureField(title, text: $text, prompt: prompt.map { Text($0) })
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
    }
}

/// Copies `text`: a secret stays on this device and leaves the clipboard after two minutes.
struct AdminCopyButton: View {
    let title: String
    let text: String
    var secret = false

    var body: some View {
        Button(title, systemImage: "doc.on.doc") {
            if secret {
                AdminClipboard.copySecret(text)
            } else {
                AdminClipboard.copy(text)
            }
        }
    }
}

/// A value the gateway reported, in a monospaced font that selects as text.
struct AdminCodeText: View {
    let text: String
    var secret = false

    var body: some View {
        if secret {
            Text(verbatim: text).font(AppFont.mono(.callout))
        } else {
            Text(verbatim: text).font(AppFont.mono(.callout)).textSelection(.enabled)
        }
    }
}

/// Covers a pane that can show a secret while the app is not in front, so the app switcher's
/// picture of it holds none.
struct AdminPrivacyCover: View {
    var body: some View {
        ZStack {
            Color(uiColor: .systemBackground)
            Image(systemName: "lock.fill")
                .font(AppFont.symbol(.largeTitle))
                .foregroundStyle(.secondary)
        }
        .ignoresSafeArea()
        .accessibilityHidden(true)
    }
}

/// The privacy cover for a sheet that shows a secret: a pane's cover does not reach its sheets.
struct AdminPrivacyCovered: ViewModifier {
    @Environment(\.scenePhase) private var scenePhase

    func body(content: Content) -> some View {
        content.overlay {
            if scenePhase != .active {
                AdminPrivacyCover()
            }
        }
    }
}

/// What every admin pane does on screen: its scope settles and the other panes' secrets go as it
/// shows; its own go as it leaves (back to Settings, another tab, a screen pushed over it); it
/// loads as it shows and again when the scope changes; and one that can show a secret is covered
/// while the app is not in front, when revealed keys are masked too.
struct AdminPaneModifier: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.horizontalSizeClass) private var sizeClass
    let pane: SettingsPaneId
    let isDetail: Bool
    let load: () async -> Void

    func body(content: Content) -> some View {
        let available = model.settingsWriteScope() != nil
        let showUnavailableBanner = model.settings.scope != nil && !available && !(isDetail && sizeClass == .regular)
        content
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if showUnavailableBanner {
                    Text("This gateway profile is unavailable. Reconnect or choose another profile.")
                        .font(AppFont.footnote)
                        .padding(8)
                        .frame(maxWidth: .infinity)
                        .background(.regularMaterial)
                }
            }
            .overlay {
                if pane.holdsSecrets && scenePhase != .active {
                    AdminPrivacyCover()
                }
            }
            .onAppear {
                model.adminPaneShown(pane)
            }
            .onDisappear { model.adminPaneLeft(pane) }
            .onChange(of: scenePhase) { _, phase in
                if phase != .active { model.adminAppLeftForeground() }
            }
            .onChange(of: available) { _, connected in
                if !connected { model.adminPaneLeft() }
            }
            .task(id: available) {
                if available { await load() }
            }
    }
}

private struct AdminConfirmationModifier<Item>: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let item: Item?
    let title: (Item) -> String
    let message: (Item) -> String
    let label: String
    let destructive: Bool
    let dismiss: () -> Void
    let action: @MainActor (Item) async -> Void

    func body(content: Content) -> some View {
        let target = model.adminSettingsTarget
        content.alert(
            item.map(title) ?? "",
            isPresented: Binding(get: { item != nil }, set: { if !$0 { dismiss() } }),
            presenting: item
        ) { item in
            Button(label, role: destructive ? .destructive : nil) {
                Task {
                    guard model.isCurrentAdminTarget(target) else { return }
                    await action(item)
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { item in
            Text(message(item))
        }
    }
}

extension View {
    /// A list-detail pane's detail applies it too, with `isDetail: true` and no `load`: on a phone
    /// it is pushed over the list (which leaves the screen underneath), while on iPad it suppresses
    /// the duplicate bottom banner.
    func adminPane(_ pane: SettingsPaneId, isDetail: Bool = false, load: @escaping () async -> Void = {}) -> some View {
        modifier(AdminPaneModifier(pane: pane, isDetail: isDetail, load: load))
    }

    /// Ask before a write the model staged as `item`. The item travels with the confirm: the alert
    /// clears the staged one as it closes, before the confirm runs.
    func adminConfirm<Item>(
        _ item: Item?,
        title: @escaping (Item) -> String,
        message: @escaping (Item) -> String,
        confirm label: String,
        destructive: Bool = true,
        dismiss: @escaping () -> Void,
        action: @escaping @MainActor (Item) async -> Void
    ) -> some View {
        modifier(AdminConfirmationModifier(item: item, title: title, message: message, label: label,
                                          destructive: destructive, dismiss: dismiss, action: action))
    }

    /// For addresses, names, keys and codes: no capitals or corrections.
    func adminPlainEntry() -> some View {
        textInputAutocapitalization(.never).autocorrectionDisabled()
    }
}

/// A list and the item it opened: side by side on a wide screen (an iPad), the item pushed on a
/// phone. The rows set the selection and `showsDetail`. A question about the item (Delete…) is
/// asked from the item's view: one covered by a pushed screen can't show an alert.
struct AdminListDetail<ListContent: View, Detail: View>: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Binding var showsDetail: Bool
    let list: () -> ListContent
    let detail: () -> Detail

    init(
        showsDetail: Binding<Bool>,
        @ViewBuilder list: @escaping () -> ListContent,
        @ViewBuilder detail: @escaping () -> Detail
    ) {
        _showsDetail = showsDetail
        self.list = list
        self.detail = detail
    }

    var body: some View {
        if sizeClass == .regular {
            HStack(spacing: 0) {
                list()
                    .frame(width: 360)
                Divider()
                detail()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        } else {
            list()
                .navigationDestination(isPresented: $showsDetail) {
                    detail()
                }
        }
    }
}

/// A date the gateway sent (ISO 8601), as a short date and time; the text as sent if it doesn't
/// read as one.
func adminDate(_ iso: String?) -> String? {
    guard let iso, !iso.isEmpty else { return nil }
    guard let date = CronSchedule.date(iso) else { return iso }
    return date.formatted(.dateTime.month(.abbreviated).day().hour().minute())
}
