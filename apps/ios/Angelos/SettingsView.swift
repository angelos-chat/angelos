import HermesCore
import SwiftUI
import UIKit

/// Settings, as the settings sketch draws it: the core's groups (`SettingsHome`), each row opening
/// its page. On an iPad in regular width the rows sit in a sidebar and the chosen page beside them,
/// in a navigation stack of its own (`SettingsDetail`).
struct SettingsView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Binding var editor: GatewayEditorTarget?
    /// The page beside the rows on an iPad.
    @State private var selected = SettingsPageId.gateways
    @State private var columns = NavigationSplitViewVisibility.all

    private var splits: Bool { sizeClass == .regular && UIDevice.current.userInterfaceIdiom == .pad }

    var body: some View {
        if splits {
            NavigationSplitView(columnVisibility: $columns) {
                SettingsHomeList(selection: $selected)
                    .navigationTitle("Settings")
                    .navigationSplitViewColumnWidth(320)
                    .toolbar(removing: .sidebarToggle)
            } detail: {
                SettingsDetail(page: selected, editor: $editor)
                    .id(selected)
            }
            .navigationSplitViewStyle(.balanced)
            // A palette row naming a whole page selects it beside the rows (nothing is pushed over
            // the split); Providers & keys' two parts, and the panes with no screen, are pushed in
            // the detail.
            .onChange(of: model.settings.paneDeepLink, initial: true) { _, pane in
                guard let pane else { return }
                if let page = pane.page { selected = page }
                if pane.opensAsPage { model.settings.paneDeepLink = nil }
            }
            // A gateway profile's page, once its gateway is gone, gives way to Gateways.
            .onChange(of: model.settingsRowEnabled(selected), initial: true) { _, enabled in
                if !enabled { selected = .gateways }
            }
        } else {
            NavigationStack {
                SettingsHomeList(selection: nil)
                    .navigationTitle("Settings")
                    .navigationDestination(for: SettingsPageId.self) { page in
                        SettingsPageDestination(page: page, editor: $editor)
                    }
                    .navigationDestination(isPresented: deepLinkPresented) {
                        if let pane = model.settings.paneDeepLink {
                            AdminPaneDestination(pane: pane, editor: $editor)
                        }
                    }
            }
        }
    }

    // The palette can open a pane from anywhere, even if its row is off screen.
    private var deepLinkPresented: Binding<Bool> {
        Binding(
            get: { model.settings.paneDeepLink != nil },
            set: { if !$0 { model.settings.paneDeepLink = nil } }
        )
    }
}

/// The iPad's detail column: the chosen page in a navigation stack of its own, so its title,
/// toolbar, search and pushes are its own. A column too narrow for a list beside its detail
/// (Capabilities, Profiles, Scheduled jobs, Messaging, Webhooks) lays them out as a phone does.
private struct SettingsDetail: View {
    @Environment(HermesAppModel.self) private var model
    let page: SettingsPageId
    @Binding var editor: GatewayEditorTarget?
    @State private var width: CGFloat?

    /// A list (320–440 pt) and its detail side by side need this much.
    private static let listDetailMinWidth: CGFloat = 720

    var body: some View {
        NavigationStack {
            SettingsPageDestination(page: page, editor: $editor)
                .navigationDestination(isPresented: subPanePresented) {
                    if let pane = model.settings.paneDeepLink {
                        AdminPaneDestination(pane: pane, editor: $editor)
                    }
                }
        }
        .environment(\.horizontalSizeClass, sizeClass)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private var sizeClass: UserInterfaceSizeClass {
        (width ?? .infinity) < Self.listDetailMinWidth ? UserInterfaceSizeClass.compact : UserInterfaceSizeClass.regular
    }

    /// A palette row for a pane that is not a whole page: pushed over the selected page.
    private var subPanePresented: Binding<Bool> {
        Binding(
            get: { model.settings.paneDeepLink.map { !$0.opensAsPage } ?? false },
            set: { if !$0 { model.settings.paneDeepLink = nil } }
        )
    }
}

/// The main list: a section per group, under its heading (`· gateway / profile` on a scoped
/// group), a row per page iOS has built.
private struct SettingsHomeList: View {
    @Environment(HermesAppModel.self) private var model
    /// The page beside the list on an iPad; nil on a phone, where a row pushes its page.
    let selection: Binding<SettingsPageId>?

    var body: some View {
        let scope = model.settingsScopeHeader
        let connected = !model.settingsScopeOptions.isEmpty
        List {
            ForEach(SettingsHome.groups, id: \.id) { group in
                Section {
                    ForEach(group.pages, id: \.id) { info in
                        row(info.id)
                    }
                } header: {
                    Group {
                        if let title = group.id.title {
                            SettingsGroupHeading(title: title, scope: group.scope == .gateway ? scope : nil)
                        }
                    }
                    .font(AppFont.footnote)
                } footer: {
                    Group {
                        if group.id == .agent && !connected {
                            Text("Connect a gateway to change its models, keys and configuration.")
                        }
                    }
                    .font(AppFont.footnote)
                }
            }
            .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
    }

    @ViewBuilder
    private func row(_ page: SettingsPageId) -> some View {
        let label = SettingsRowLabel(page: page, value: value(page))
        if let selection {
            // Buttons, not a selection List: a selected row would take the tint (TEXT, near white
            // in dark mode) behind a white label.
            Button {
                selection.wrappedValue = page
            } label: {
                label
            }
            .tint(.primary)
            .disabled(!model.settingsRowEnabled(page))
            .listRowBackground(selection.wrappedValue == page ? AppTheme.selected : AppTheme.surface)
            .accessibilityAddTraits(selection.wrappedValue == page ? .isSelected : [])
        } else {
            NavigationLink(value: page) {
                label
            }
            .disabled(!model.settingsRowEnabled(page))
        }
    }

    private func value(_ page: SettingsPageId) -> String? {
        page == .about ? AppVersion.text : model.settingsRowValue(page)
    }
}

/// A group's heading: its name, then `· gateway / profile` in a lighter weight on a scoped group.
private struct SettingsGroupHeading: View {
    let title: String
    let scope: String?

    var body: some View {
        Group {
            if let scope {
                Text("\(Text(verbatim: title).font(AppFont.ui(.footnote, .semibold))) · \(scope)")
            } else {
                Text(verbatim: title).font(AppFont.ui(.footnote, .semibold))
            }
        }
        .font(AppFont.footnote)
        .foregroundStyle(AppTheme.muted)
        .textCase(nil)
        .accessibilityAddTraits(.isHeader)
    }
}

/// A row (the settings sketch's `.row`): the symbol on a graphite tile, the name and, on the
/// right, the value the device already knows.
struct SettingsRowLabel: View {
    let page: SettingsPageId
    var value: String?
    @ScaledMetric(relativeTo: .body) private var tile: CGFloat = 30
    @ScaledMetric(relativeTo: .body) private var symbol: CGFloat = 15

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: page.systemImage)
                .font(AppFont.symbol(size: symbol, weight: .medium))
                .foregroundStyle(AppTheme.text)
                .frame(width: tile, height: tile)
                .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                .accessibilityHidden(true)
            Text(verbatim: page.title)
                .foregroundStyle(AppTheme.text)
                .lineLimit(1)
            Spacer(minLength: 8)
            if let value {
                Text(verbatim: value)
                    .foregroundStyle(AppTheme.muted)
                    .lineLimit(1)
            }
        }
        .contentShape(Rectangle())
    }
}

/// The screen a row opens.
struct SettingsPageDestination: View {
    let page: SettingsPageId
    @Binding var editor: GatewayEditorTarget?

    var body: some View {
        switch page {
        case .gateways: GatewaysSettingsView(editor: $editor)
        case .sshHostKeys: SshHostKeysSettingsView()
        case .general: GeneralSettingsView()
        case .notifications: SettingsSectionPage(page: page) { NotificationSettingsSection() }
        case .permissions: SettingsSectionPage(page: page) { PermissionsSettingsSection() }
        case .trustedSites: SettingsSectionPage(page: page) { TrustedSitesSection() }
        case .storage: StorageSettingsView()
        case .botRelay: SettingsSectionPage(page: page) { GroupRelaySettingsSection() }
        case .about: SettingsSectionPage(page: page) { AboutSettingsSection() }
        case .capabilities: CapabilitiesView()
        default: AdminPageDestination(page: page)
        }
    }
}

/// One of this device's pages that holds one part of Settings: that part as its list.
private struct SettingsSectionPage<Content: View>: View {
    let page: SettingsPageId
    @ViewBuilder let content: Content

    var body: some View {
        List {
            content
                .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
        .navigationTitle(page.title)
    }
}

/// The app's version and build.
enum AppVersion {
    static var text: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "\(short) (\(build))"
    }
}

/// About: the version (once the last row of Admin).
private struct AboutSettingsSection: View {
    var body: some View {
        Section {
            LabeledContent("Version", value: AppVersion.text)
        }
    }
}

/// General: this device's own choices (the settings sketch's `generalPage`). On the phone today
/// that is "Hide Nous Research Models", once a top-level category of its own.
private struct GeneralSettingsView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        List {
            Section {
                Toggle("Hide Nous Research Models", isOn: Binding(
                    get: { model.hidesNousModels },
                    set: { model.setHidesNousModels($0) }
                ))
            } header: {
                Text("Models")
                    .font(AppFont.footnote)
            } footer: {
                Text("On this device only. Takes the Nous Research provider out of the model pickers. The model your chats use, your gateway's settings and your keys stay as they are.")
                    .font(AppFont.footnote)
            }
            .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
        .navigationTitle(SettingsPageId.general.title)
    }
}

/// Settings ▸ Gateways: the saved gateways (once Settings' first section), each to edit, pause,
/// reconnect, test or remove, and Add Gateway.
private struct GatewaysSettingsView: View {
    @Environment(HermesAppModel.self) private var model
    @Binding var editor: GatewayEditorTarget?
    @State private var removing: GatewayConfig?
    @State private var removalFailure: GatewayRemovalFailure?
    @State private var removalAlert: GatewayRemovalFailure?
    /// Each gateway's last connection test, by id.
    @State private var probes: [String: GatewayProbe] = [:]
    @State private var probeTokens: [String: UUID] = [:]

    var body: some View {
        List {
            connectionSection
                .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
        .navigationTitle(SettingsPageId.gateways.title)
        .alert(
            "Remove \(removing?.name ?? "this gateway")?",
            isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
            presenting: removing
        ) { gateway in
            Button("Remove", role: .destructive) { remove(gateway) }
            if gateway.p2pUnpairCommandHint != nil {
                Button("Remove and Copy Unpair Command") {
                    remove(gateway, copyUnpairCommand: true)
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { gateway in
            Text(removalMessage(gateway))
        }
        .alert(
            "Could not remove \(removalAlert?.gateway.name ?? "the gateway")",
            isPresented: Binding(get: { removalAlert != nil }, set: { if !$0 { removalAlert = nil } }),
            presenting: removalAlert
        ) { failure in
            Button("Try Again", role: .destructive) {
                remove(failure.gateway, copyUnpairCommand: failure.copyUnpairCommand)
            }
            Button("Cancel", role: .cancel) {}
        } message: { failure in
            Text(failure.message)
        }
        .onChange(of: model.gateways) { _, gateways in
            if let failure = removalFailure, !gateways.contains(where: { $0.id == failure.gateway.id }) {
                removalFailure = nil
                removalAlert = nil
            }
        }
        .onDisappear {
            probeTokens.removeAll()
            for (id, state) in probes where state == .running {
                probes[id] = nil
            }
        }
    }

    private var connectionSection: some View {
        Section {
            if let failure = removalFailure, model.gateway(failure.gateway.id) != nil {
                VStack(alignment: .leading, spacing: 6) {
                    Label("Could not remove “\(failure.gateway.name)”", systemImage: "exclamationmark.triangle.fill")
                        .font(AppFont.ui(.subheadline, .semibold))
                        .foregroundStyle(.red)
                    Text(failure.message)
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                    HStack(spacing: 12) {
                        Button("Try Again") {
                            remove(failure.gateway, copyUnpairCommand: failure.copyUnpairCommand)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        Button("Dismiss") {
                            removalFailure = nil
                            removalAlert = nil
                        }
                        .buttonStyle(.plain)
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                    }
                }
                .padding(.vertical, 4)
            }
            ForEach(model.gateways) { gateway in
                Button {
                    editor = .edit(gatewayId: gateway.id)
                } label: {
                    GatewayRow(gateway: gateway, state: model.state(for: gateway.id), probe: probes[gateway.id])
                }
                .tint(.primary)
                .swipeActions(edge: .trailing) {
                    Button("Remove", systemImage: "trash", role: .destructive) { removing = gateway }
                }
                .swipeActions(edge: .leading) {
                    if gateway.paused {
                        Button("Resume", systemImage: "play.fill") { togglePause(gateway) }
                            .tint(.green)
                    } else {
                        Button("Pause", systemImage: "pause.fill") { togglePause(gateway) }
                            .tint(.orange)
                        if gateway.isSignedOutPassword {
                            Button("Sign in", systemImage: "person.badge.key") { editor = .edit(gatewayId: gateway.id) }
                                .tint(.blue)
                        } else {
                            Button("Reconnect", systemImage: "arrow.clockwise") { reconnect(gateway) }
                                .tint(.blue)
                            // An SSH gateway is tested by connecting (its host key and passphrase).
                            if !gateway.isSSH {
                                Button("Test", systemImage: "stopwatch") { test(gateway) }
                                    .tint(.indigo)
                            }
                        }
                    }
                }
                .contextMenu {
                    Button("Edit", systemImage: "pencil") { editor = .edit(gatewayId: gateway.id) }
                    if gateway.paused {
                        Button("Resume", systemImage: "play.fill") { togglePause(gateway) }
                    } else {
                        Button("Pause", systemImage: "pause.fill") { togglePause(gateway) }
                        if gateway.isSignedOutPassword {
                            Button("Sign in", systemImage: "person.badge.key") { editor = .edit(gatewayId: gateway.id) }
                        } else {
                            Button("Reconnect", systemImage: "arrow.clockwise") { reconnect(gateway) }
                        }
                    }
                    if !gateway.isSSH && !gateway.isSignedOutPassword {
                        Button("Test Connection", systemImage: "stopwatch") { test(gateway) }
                            .disabled(gateway.paused || probes[gateway.id] == .running)
                    }
                    Button("Remove", systemImage: "trash", role: .destructive) { removing = gateway }
                }
            }
            Button("Add Gateway", systemImage: "plus") { editor = .new }
        } footer: {
            Group {
                if model.gateways.isEmpty {
                    Text("Add the Hermes gateway you want to use: scan a pairing QR code or paste an invite code from the server (no VPN or open port needed), or give its address or an SSH host it runs on.")
                }
            }
            .font(AppFont.footnote)
        }
    }

    private func reconnect(_ gateway: GatewayConfig) {
        guard !gateway.paused else { return }
        Task { await model.connect(gatewayId: gateway.id, interactive: true) }
    }

    private func cancelProbe(_ gatewayId: String) {
        probeTokens[gatewayId] = nil
        probes[gatewayId] = nil
    }

    private func togglePause(_ gateway: GatewayConfig) {
        let nextPaused = !gateway.paused
        if nextPaused { cancelProbe(gateway.id) }
        model.toggleGatewayPaused(id: gateway.id, paused: nextPaused)
    }

    private func remove(_ gateway: GatewayConfig, copyUnpairCommand: Bool = false) {
        removalFailure = nil
        removalAlert = nil
        do {
            try model.removeGateway(id: gateway.id)
            cancelProbe(gateway.id)
            if copyUnpairCommand, let command = gateway.p2pUnpairCommandHint {
                UIPasteboard.general.string = command
            }
        } catch {
            let failure = GatewayRemovalFailure(
                gateway: gateway,
                message: error.hermesMessage,
                copyUnpairCommand: copyUnpairCommand
            )
            removalFailure = failure
            removalAlert = failure
        }
    }

    /// Removing a P2P gateway deletes its device key here only: the server lets the device in until
    /// it is unpaired there.
    private func removalMessage(_ gateway: GatewayConfig) -> String {
        gateway.removalConfirmationMessage
    }

    /// Reach the gateway on a connection of its own and ping it, as Android's Test does; the row
    /// shows the round trip.
    private func test(_ gateway: GatewayConfig) {
        guard !gateway.paused, probes[gateway.id] != .running else { return }
        let id = gateway.id
        let token = UUID()
        probeTokens[id] = token
        probes[id] = .running
        Task {
            defer {
                if probeTokens[id] == token {
                    probeTokens[id] = nil
                }
            }
            do {
                let elapsed = try await model.testGateway(gateway)
                guard probeTokens[id] == token, model.gateway(id) != nil else { return }
                probes[id] = .reachable(elapsed)
            } catch {
                guard probeTokens[id] == token, model.gateway(id) != nil else { return }
                probes[id] = .failed(error.hermesMessage)
            }
        }
    }
}

/// Notifications: a notice when a chat waits on the owner, its sound, the app icon's badge, and
/// whether iOS lets the app notify at all (read again each time the app comes back, as the owner
/// may have changed it in iOS Settings).
private struct NotificationSettingsSection: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    @State private var authorization: NotificationAuthorizationStatus?

    var body: some View {
        Section {
            Toggle("Notifications", isOn: Binding(
                get: { model.notificationPreferences.enabled },
                set: { model.setNotificationsEnabled($0) }
            ))
            // On the row rather than the section, which a list may hand to each of its rows.
            .task { await readAuthorization() }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active { Task { await readAuthorization() } }
            }
            Toggle("Sound", isOn: Binding(
                get: { model.notificationPreferences.soundEnabled },
                set: { model.setNotificationSoundEnabled($0) }
            ))
            .disabled(!model.notificationPreferences.enabled)
            Toggle("Badge", isOn: Binding(
                get: { model.notificationPreferences.dockBadgeEnabled },
                set: { model.setDockBadgeEnabled($0) }
            ))
            permission
        } footer: {
            Text("A notice when a chat waits on you (an approval, a question, a password or a secret); the badge counts them. The gateway cannot wake the app, so notices only come while Angelos runs or for a short while after you leave it.")
                .font(AppFont.footnote)
        }
    }

    @ViewBuilder
    private var permission: some View {
        switch authorization {
        case .authorized:
            LabeledContent("iOS Permission", value: "Allowed")
        case .denied:
            LabeledContent("iOS Permission", value: "Not Allowed")
            Button("Open iOS Settings", systemImage: "gear") {
                if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
            }
        case .notDetermined:
            Button("Allow Notifications", systemImage: "bell.badge") {
                model.requestNotificationAuthorization()
            }
        case .unbundled, nil:
            EmptyView()
        }
    }

    private func readAuthorization() async {
        authorization = await model.notificationAuthorizationStatus()
    }
}

/// Trusted Sites: links in chats to these sites open without the "Open Link?" popup (its "Always
/// Open Links to …" adds one). A swipe removes one, and its links ask again.
private struct TrustedSitesSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        Section {
            ForEach(model.trustedLinkSites, id: \.self) { site in
                Text(verbatim: site)
                    .swipeActions(edge: .trailing) {
                        Button("Remove", systemImage: "trash", role: .destructive) {
                            model.removeTrustedLinkSite(site)
                        }
                    }
            }
        } footer: {
            Group {
                if model.trustedLinkSites.isEmpty {
                    Text("No trusted sites. Links ask before they open.")
                } else {
                    Text("Links to these sites open without asking. Links to other sites ask first.")
                }
            }
            .font(AppFont.footnote)
        }
    }
}

/// A gateway removal that failed (for example `HermesError.Storage` while the Keychain is locked),
/// kept so Settings shows the error alongside the still-listed gateway and allows retrying.
private struct GatewayRemovalFailure: Equatable {
    let gateway: GatewayConfig
    let message: String
    let copyUnpairCommand: Bool
}

/// A gateway's connection test, as its row shows it.
private enum GatewayProbe: Equatable {
    case running
    case reachable(Duration)
    case failed(String)
}

private struct GatewayRow: View {
    let gateway: GatewayConfig
    let state: HermesAppModel.ConnectionState
    let probe: GatewayProbe?

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "circle.fill")
                .font(AppFont.symbol(size: 9))
                .foregroundStyle(color)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(gateway.name)
                    if gateway.isP2P {
                        GatewayBadge(text: "P2P", color: AppTheme.accent)
                    }
                    if gateway.paused {
                        GatewayBadge(text: "Paused", color: .secondary)
                    }
                    if gateway.p2pPending {
                        GatewayBadge(text: "Pending", color: .orange)
                    }
                    if gateway.isActive {
                        Text("Focused")
                            .font(AppFont.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
                Text(gateway.addressSummary)
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Text(status)
                    .font(AppFont.caption)
                    .foregroundStyle(isFailure ? .red : .secondary)
                    .lineLimit(3)
                probeResult
            }
        }
        .opacity(gateway.paused ? 0.65 : 1.0)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var probeResult: some View {
        switch probe {
        case nil:
            EmptyView()
        case .running:
            Label("Testing…", systemImage: "stopwatch")
                .font(AppFont.caption)
                .foregroundStyle(.secondary)
        case .reachable(let time):
            Label("Reachable · \(time.formatted(.units(allowed: [.milliseconds])))", systemImage: "checkmark.circle")
                .font(AppFont.caption)
                .foregroundStyle(.green)
        case .failed(let message):
            Label(message, systemImage: "xmark.circle")
                .font(AppFont.caption)
                .foregroundStyle(.red)
                .lineLimit(3)
        }
    }

    private var status: String {
        if gateway.paused { return "Paused" }
        return switch state {
        case .disconnected: gateway.isSignedOutPassword ? "Signed out" : "Not connected"
        case .connecting: "Connecting…"
        case .connected: "Connected"
        case .reconnecting(_, let message):
            message.isEmpty ? "Reconnecting…" : "Reconnecting: \(message)"
        case .failed(let message): message
        }
    }

    private var isFailure: Bool {
        if gateway.paused { return false }
        if case .failed = state { return true }
        return false
    }

    private var color: Color {
        if gateway.paused { return .secondary }
        return switch state {
        case .connected: .green
        case .connecting, .reconnecting: .orange
        case .failed: .red
        case .disconnected: .secondary
        }
    }
}

/// A word beside a gateway's name: how it is reached, or that its pairing waits on the server.
private struct GatewayBadge: View {
    let text: LocalizedStringKey
    let color: Color

    var body: some View {
        Text(text)
            .font(AppFont.ui(.caption2, .semibold))
            .padding(.horizontal, 6)
            .padding(.vertical, 1)
            .background(color.opacity(0.15), in: Capsule())
            .foregroundStyle(color)
    }
}
