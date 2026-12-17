import HermesCore
import SwiftUI

/// A detail pushed over the Capabilities page on an iPhone. It counts as the page being on screen,
/// shows the page's last failure or note, and asks the page's questions itself (the page under it
/// cannot present them).
struct CapabilityDetailScreen: View {
    @Environment(HermesAppModel.self) private var model
    let detail: CapabilityDetail
    let onGone: () -> Void

    var body: some View {
        Group {
            if let reason = model.capabilityTabUnavailable(model.capabilities.tab) {
                ContentUnavailableView("Capabilities Unavailable", systemImage: "exclamationmark.triangle",
                                       description: Text(reason))
            } else {
                CapabilityDetailContent(detail: detail, onGone: onGone)
            }
        }
            .navigationTitle(model.capabilityDetailTitle(detail))
            .navigationBarTitleDisplayMode(.inline)
            .safeAreaInset(edge: .top, spacing: 0) { CapabilityBanner(barred: true) }
            .modifier(CapabilityPresenters(active: true))
            .modifier(CapabilityScreenLifecycle(observesScope: true))
            .onAppear { model.showCapabilityDetail(detail) }
            .onChange(of: model.capabilities.scope) { onGone() }
    }
}

struct CapabilityScreenLifecycle: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let observesScope: Bool

    func body(content: Content) -> some View {
        content
            .onAppear { model.capabilityScreenAppeared() }
            .onDisappear { model.capabilityScreenDisappeared() }
            .onChange(of: model.capabilityScopeOptions) { old, new in
                if observesScope { model.capabilityScopeOptionsChanged(from: old, to: new) }
            }
            .onChange(of: model.gateways.map(\.id)) {
                if observesScope { model.reconcileCapabilityScope() }
            }
            .onChange(of: model.capabilities.pluginInstall?.isInstalling == true) {
                if observesScope { model.reconcileCapabilityScope() }
            }
    }
}

/// A detail's content: in the screen an iPhone pushes, or in the pane beside the list on an iPad.
/// `onGone` runs once what it shows is no longer there (uninstalled, removed, gone from the
/// gateway), so the detail closes.
struct CapabilityDetailContent: View {
    let detail: CapabilityDetail
    let onGone: () -> Void

    var body: some View {
        switch detail {
        case .skill(let name): CapabilitySkillDetail(name: name, onGone: onGone)
        case .toolset(let name): CapabilityToolsetDetail(name: name, onGone: onGone)
        case .connector(let slug): CapabilityConnectorDetail(slug: slug, onGone: onGone)
        case .mcpServer(let name): CapabilityMcpServerDetail(name: name, onGone: onGone)
        }
    }
}

// MARK: - Skill (`skill-detail.tsx`)

/// A skill's switch and lock, where it came from, Uninstall… for one the Hub installed, and its
/// whole SKILL.md.
private struct CapabilitySkillDetail: View {
    @Environment(HermesAppModel.self) private var model
    let name: String
    let onGone: () -> Void

    private var skill: SkillRow? { model.capabilities.skills?.value?.first { $0.name == name } }
    private var gone: Bool { model.capabilities.skills?.value != nil && skill == nil }

    var body: some View {
        Group {
            if let skill {
                list(skill)
            } else if gone {
                ContentUnavailableView("Skill Gone", systemImage: "puzzlepiece.extension",
                                       description: Text("This profile no longer has “\(name)”."))
            } else {
                ProgressView()
            }
        }
        .onChange(of: gone) { _, isGone in
            if isGone { onGone() }
        }
    }

    private func list(_ skill: SkillRow) -> some View {
        let context = model.capabilityActionContext
        let action = model.capabilities.hubActions[skill.name]
        return List {
            Section {
                Toggle("Use This Skill", isOn: Binding(
                    get: { skill.enabled },
                    set: { on in model.dispatchCapabilityAction(context) { await model.setSkillsEnabled([skill.name], on) } }
                ))
                .disabled(model.capabilities.busy.contains("skills"))
                Toggle("Locked", isOn: Binding(
                    get: { skill.locked },
                    set: { locked in model.dispatchCapabilityAction(context) { await model.setSkillLocked(skill.name, locked) } }
                ))
                .disabled(model.capabilities.busy.contains("skill-lock:\(skill.name)"))
                LabeledContent("Source", value: skill.provenance)
                if let category = skill.category, !category.isEmpty {
                    LabeledContent("Category", value: category)
                }
                if skill.usage > 0 {
                    LabeledContent("Used", value: skill.usage == 1 ? "Once" : "\(skill.usage) times")
                }
            } footer: {
                Text("The agent can’t change a locked skill. Changes apply to new sessions.")
                    .font(AppFont.footnote)
            }
            if skill.provenance == "hub" {
                Section {
                    if action?.running == true {
                        CapabilityLoadingRow(text: action?.kind == .uninstall ? "Uninstalling…" : "Installing…")
                    } else {
                        Button("Uninstall…", systemImage: "trash", role: .destructive) {
                            if model.isCurrentCapabilityAction(context) { model.requestUninstallSkill(skill.name) }
                        }
                    }
                } footer: {
                    Text("Installed from the Skills Hub.")
                        .font(AppFont.footnote)
                }
            }
            Section {
                skillFile
            } header: {
                Text("SKILL.md")
                    .font(AppFont.footnote)
            }
        }
    }

    @ViewBuilder
    private var skillFile: some View {
        switch model.capabilities.skillContents[name] {
        case .none, .loading:
            CapabilityLoadingRow(text: "Reading SKILL.md…")
        case .failed(let message):
            RetryRow(message: message) { Task { await model.selectSkill(name) } }
        case .loaded(let file):
            Text(file.content)
                .font(AppFont.mono(.footnote))
                .textSelection(.enabled)
            if !file.path.isEmpty {
                Text(file.path)
                    .font(AppFont.mono(.caption))
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
        }
    }
}

// MARK: - Tool set (`toolset-detail.tsx`)

/// A tool set's switch, its tools, and for the terminal the backend its commands run on.
private struct CapabilityToolsetDetail: View {
    @Environment(HermesAppModel.self) private var model
    let name: String
    let onGone: () -> Void

    private var toolset: ToolsetRow? { model.capabilities.toolsets?.value?.first { $0.name == name } }
    private var gone: Bool { model.capabilities.toolsets?.value != nil && toolset == nil }

    var body: some View {
        Group {
            if let toolset {
                list(toolset)
            } else if gone {
                ContentUnavailableView("Tool Set Gone", systemImage: "wrench.and.screwdriver",
                                       description: Text("This profile no longer lists “\(name)”."))
            } else {
                ProgressView()
            }
        }
        .onChange(of: gone) { _, isGone in
            if isGone { onGone() }
        }
    }

    private func list(_ toolset: ToolsetRow) -> some View {
        let context = model.capabilityActionContext
        return List {
            Section {
                Toggle("Use This Tool Set", isOn: Binding(
                    get: { toolset.enabled },
                    set: { on in model.dispatchCapabilityAction(context) { await model.setToolsetEnabled(toolset.name, on) } }
                ))
                .disabled(model.capabilities.busy.contains("toolset:\(toolset.name)"))
                if !toolset.configured {
                    Label("Its keys are not set on the gateway yet.", systemImage: "key")
                        .foregroundStyle(.orange)
                }
                if !toolset.description.isEmpty {
                    Text(toolset.description)
                }
            } footer: {
                Text("Changes apply to new sessions.")
                    .font(AppFont.footnote)
            }
            if !toolset.tools.isEmpty {
                Section(titled: "Tools") {
                    ForEach(toolset.tools, id: \.self) { tool in
                        Text(tool)
                            .font(AppFont.mono(.callout))
                            .textSelection(.enabled)
                    }
                }
            }
            if toolset.name == HermesAppModel.terminalToolset {
                CapabilityTerminalBackendSection()
            }
            if toolset.name == HermesAppModel.computerUseToolset {
                Section {
                    // Owner decision: the permission grant on the gateway host stays out of the app.
                    Label("Granting computer-use permissions on the gateway host isn’t available from this app. Grant Screen Recording and Accessibility on the gateway host itself.",
                          systemImage: "info.circle")
                        .font(AppFont.footnote)
                }
            }
        }
    }
}

/// `TerminalBackendPanel`: where the agent's commands run. A backend that still needs setup can be
/// picked; its row says what is missing.
private struct CapabilityTerminalBackendSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let context = model.capabilityActionContext
        Section {
            switch model.capabilities.terminal {
            case .none, .loading:
                CapabilityLoadingRow(text: "Reading the terminal backends…")
            case .failed(let message):
                RetryRow(message: message) {
                    if let scope = model.capabilities.scope { Task { await model.loadTerminalBackends(scope) } }
                }
            case .loaded(let terminal):
                ForEach(terminal.backends, id: \.name) { backend in
                    Button {
                        guard backend.name != terminal.active else { return }
                        model.dispatchCapabilityAction(context) { await model.selectTerminalBackend(backend.name) }
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(backend.label.isEmpty ? backend.name : backend.label)
                                if let note = HermesAppModel.terminalBackendNote(backend) {
                                    Text(note)
                                        .font(AppFont.caption)
                                        .foregroundStyle(backend.status == "ready" ? Color.secondary : Color.orange)
                                } else if !backend.description.isEmpty {
                                    Text(backend.description)
                                        .font(AppFont.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            if backend.name == terminal.active {
                                Image(systemName: "checkmark")
                                    .foregroundStyle(AppTheme.accent)
                                    .accessibilityLabel("In use")
                            }
                        }
                        .contentShape(Rectangle())
                    }
                    .foregroundStyle(.primary)
                    .disabled(model.capabilities.busy.contains("terminal-backend"))
                }
            }
        } header: {
            Text("Terminal Backend")
                .font(AppFont.footnote)
        } footer: {
            Text("Where the agent’s commands run.")
                .font(AppFont.footnote)
        }
    }
}

// MARK: - Connector (`connectors-tab.tsx`, `connect-element.tsx`)

struct CapabilityReconnectAction: View {
    @Environment(HermesAppModel.self) private var model
    let slug: String
    let accounts: [ConnectorAccount]
    let context: CapabilityActionContext?

    var body: some View {
        if accounts.count > 1 {
            Menu {
                ForEach(accounts, id: \.connectionId) { account in
                    Button(accountTitle(account)) { reconnect(account) }
                }
            } label: {
                Label("Reconnect", systemImage: "arrow.clockwise")
            }
        } else {
            Button("Reconnect", systemImage: "arrow.clockwise") { reconnect(accounts.first) }
        }
    }

    private func accountTitle(_ account: ConnectorAccount) -> String {
        let label = account.label.isEmpty ? (account.alias ?? account.connectionId) : account.label
        if accounts.filter({ $0.label == account.label }).count > 1 {
            return "\(label) · \(account.connectionId)"
        }
        return label
    }

    private func reconnect(_ account: ConnectorAccount?) {
        model.dispatchCapabilityAction(context) {
            await model.connectConnector(slug, reconnect: true, account: account)
        }
    }
}

/// A connector's sign-in (Connect, Reconnect, or the one waited on), its accounts with Disconnect…,
/// and its tools.
private struct CapabilityConnectorDetail: View {
    @Environment(HermesAppModel.self) private var model
    let slug: String
    let onGone: () -> Void

    private var info: ConnectorInfo? { model.capabilities.connectors?.value?.connectors.first { $0.slug == slug } }
    private var gone: Bool { model.capabilities.connectors?.value != nil && info == nil }

    var body: some View {
        Group {
            if let info {
                list(info)
            } else if gone {
                ContentUnavailableView("Connector Gone", systemImage: "link",
                                       description: Text("This gateway no longer lists “\(slug)”."))
            } else {
                ProgressView()
            }
        }
        .onChange(of: gone) { _, isGone in
            if isGone { onGone() }
        }
    }

    private func list(_ info: ConnectorInfo) -> some View {
        let context = model.capabilityActionContext
        let phase = model.connectorPhase(info)
        let operationID = model.capabilities.operations[slug]?.opId
        let busy = model.capabilities.busy.contains("connector:\(slug)")
        let accounts = model.connectorAccounts(slug)
        return List {
            Section {
                LabeledContent("Status") {
                    Text(model.connectorStatusText(info))
                        .foregroundStyle(CapabilityStatusStyle.color(phase))
                }
                switch phase {
                case .waiting:
                    let hasLink = model.capabilities.operations[slug].flatMap(HermesAppModel.signInLink) != nil
                    Button("Open Sign-in Again", systemImage: "safari") {
                        if let operationID, model.isCurrentCapabilityAction(context) {
                            model.openSignInAgain(slug, operationID: operationID)
                        }
                    }
                    .disabled(!hasLink)
                    Button("Stop Waiting", systemImage: "xmark.circle") {
                        if let operationID {
                            model.dispatchCapabilityAction(context) { await model.stopWaitingForSignIn(slug, operationID: operationID) }
                        }
                    }
                case .notConnected:
                    Button("Connect", systemImage: "link") { model.dispatchCapabilityAction(context) { await model.connectConnector(slug) } }
                        .disabled(busy)
                case .connected, .needsReconnect:
                    CapabilityReconnectAction(slug: slug, accounts: accounts, context: context)
                        .disabled(busy)
                }
            } footer: {
                Text("The sign-in opens in your browser. Come back here when you are done: the app follows it until it is over.")
                    .font(AppFont.footnote)
            }
            if !accounts.isEmpty {
                Section(titled: "Accounts") {
                    ForEach(accounts, id: \.connectionId) { account in
                        accountRow(account, busy: busy)
                    }
                }
            }
            Section {
                tools
            } header: {
                Text("Tools")
                    .font(AppFont.footnote)
            }
        }
    }

    private func accountRow(_ account: ConnectorAccount, busy: Bool) -> some View {
        let context = model.capabilityActionContext
        return HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(account.label.isEmpty ? account.connectionId : account.label)
                    .lineLimit(1)
                Text(account.active ? "\(account.status.capitalized) · in use" : account.status.capitalized)
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Menu {
                Button("Reconnect", systemImage: "arrow.clockwise") {
                    model.dispatchCapabilityAction(context) { await model.connectConnector(slug, reconnect: true, account: account) }
                }
                .disabled(busy || model.capabilities.operations[slug] != nil)
                Button("Disconnect…", systemImage: "xmark.circle", role: .destructive) {
                    if model.isCurrentCapabilityAction(context) { model.requestDisconnect(account) }
                }
            } label: {
                Label("Account Actions", systemImage: "ellipsis.circle")
                    .labelStyle(.iconOnly)
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            Button("Disconnect", systemImage: "xmark.circle") {
                if model.isCurrentCapabilityAction(context) { model.requestDisconnect(account) }
            }
            .tint(.red)
        }
    }

    @ViewBuilder
    private var tools: some View {
        switch model.capabilities.connectorTools[slug] {
        case .none, .loading:
            CapabilityLoadingRow(text: "Listing its tools…")
        case .failed(let message):
            RetryRow(message: message) { Task { await model.loadConnectorTools(slug) } }
        case .loaded(let listed):
            if listed.isEmpty {
                Text("No tools.").foregroundStyle(.secondary)
            }
            ForEach(listed, id: \.slug) { tool in
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text(tool.name.isEmpty ? tool.slug : tool.name)
                        Spacer()
                        Text(tool.facet)
                            .font(AppFont.caption)
                            .foregroundStyle(CapabilityStatusStyle.color(facet: tool.facet))
                    }
                    if !tool.description.isEmpty {
                        Text(tool.description)
                            .font(AppFont.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(3)
                    }
                }
                .accessibilityElement(children: .combine)
            }
        }
    }
}

// MARK: - MCP server (`use-mcp-servers.ts`, `mcp-setup.tsx`)

/// An MCP server's switch and settings, Test, its key, Edit… and Remove….
private struct CapabilityMcpServerDetail: View {
    @Environment(HermesAppModel.self) private var model
    let name: String
    let onGone: () -> Void
    @State private var keyTarget: (server: McpServer, context: CapabilityActionContext)?

    private var server: McpServer? { model.capabilities.mcp?.value?.first { $0.name == name } }
    private var gone: Bool { model.capabilities.mcp?.value != nil && server == nil }

    var body: some View {
        Group {
            if let server {
                list(server)
            } else if gone {
                ContentUnavailableView("Server Gone", systemImage: "server.rack",
                                       description: Text("This profile no longer has “\(name)”."))
            } else {
                ProgressView()
            }
        }
        .onChange(of: gone) { _, isGone in
            if isGone { onGone() }
        }
        .sheet(isPresented: Binding(get: { keyTarget != nil }, set: { if !$0 { keyTarget = nil } })) {
            if let target = keyTarget {
                CapabilityMcpKeySheet(server: target.server, context: target.context)
            }
        }
        .onChange(of: model.capabilities.scope) { keyTarget = nil }
    }

    private func list(_ server: McpServer) -> some View {
        let context = model.capabilityActionContext
        let canChange = model.canChangeMcpServer(server)
        let busy = model.capabilities.busy.contains("mcp:\(server.name)")
        let test = model.capabilities.mcpTests[server.name]
        return List {
            Section {
                HStack {
                    Toggle("Use This Server", isOn: Binding(
                        get: { server.enabled },
                        set: { on in model.dispatchCapabilityAction(context) { await model.toggleMcpServer(server, on) } }
                    ))
                    .disabled(!canChange || busy)
                    if busy {
                        ProgressView()
                            .accessibilityLabel("Saving")
                    }
                }
                LabeledContent("Transport", value: server.transport)
                LabeledContent(server.url != nil ? "Address" : "Command") {
                    Text(HermesAppModel.mcpServerSummary(server))
                        .font(AppFont.mono(.callout))
                        .multilineTextAlignment(.trailing)
                        .textSelection(.enabled)
                }
                if !server.envKeys.isEmpty {
                    LabeledContent("Keys", value: server.envKeys.joined(separator: ", "))
                }
                if let auth = server.auth, !auth.isEmpty {
                    LabeledContent("Sign-in", value: auth)
                }
                if let plugin = server.plugin {
                    Text("The plugin “\(plugin)” provides this server: change it there.")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
            } footer: {
                Text(model.mcpRestUnavailable ?? "Changes apply to new sessions.")
                    .font(AppFont.footnote)
            }
            Section {
                Button("Test Connection", systemImage: "bolt.horizontal") { model.dispatchCapabilityAction(context) { await model.testMcpServer(server.name) } }
                    .disabled(test?.isLoading == true)
                switch test {
                case .none:
                    EmptyView()
                case .loading:
                    CapabilityLoadingRow(text: "Testing…")
                case .failed(let message):
                    Label(HermesAppModel.redactedMcpText(message), systemImage: "xmark.octagon")
                        .foregroundStyle(.red)
                case .loaded(let outcome):
                    Label(HermesAppModel.mcpTestSummary(outcome), systemImage: outcome.ok ? "checkmark.circle" : "xmark.octagon")
                        .foregroundStyle(outcome.ok ? Color.green : Color.red)
                    ForEach(outcome.tools, id: \.name) { tool in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(tool.name)
                                .font(AppFont.mono(.callout))
                            if !tool.description.isEmpty {
                                Text(tool.description)
                                    .font(AppFont.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(2)
                            }
                        }
                    }
                }
            } header: {
                Text("Test")
                    .font(AppFont.footnote)
            } footer: {
                Text("Connects from the gateway, lists the server’s tools and disconnects.")
                    .font(AppFont.footnote)
            }
            if server.plugin == nil {
                Section {
                    Button("Set API Key…", systemImage: "key") {
                        if let context, model.isCurrentCapabilityAction(context) { keyTarget = (server, context) }
                    }
                    Button("Edit…", systemImage: "pencil") {
                        if model.isCurrentCapabilityAction(context) { model.beginMcpForm(server) }
                    }
                    .disabled(!canChange)
                    Button("Remove…", systemImage: "trash", role: .destructive) {
                        if model.isCurrentCapabilityAction(context) { model.requestRemoveMcpServer(server) }
                    }
                }
            }
        }
    }
}

// MARK: - Shared

/// The page's last failure (or else its last note), with a button to put it away. `barred` gives it
/// the bar's margins and material, for a screen without the page's header.
struct CapabilityBanner: View {
    @Environment(HermesAppModel.self) private var model
    var barred = false
    @State private var lastAnnouncedNonce = -1

    var body: some View {
        if let error = model.capabilities.error {
            row(error, isError: true) { model.capabilities.error = nil }
        } else if let notice = model.capabilities.notice {
            row(notice, isError: false) { model.capabilities.notice = nil }
        }
    }

    private func row(_ text: String, isError: Bool, dismiss: @escaping () -> Void) -> some View {
        let nonce = model.capabilities.bannerNonce
        return HStack(alignment: .top, spacing: 8) {
            Image(systemName: isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                .foregroundStyle(isError ? Color.orange : Color.green)
                .accessibilityHidden(true)
            Text(text)
                .font(AppFont.footnote)
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
            Button(action: dismiss) {
                Image(systemName: "xmark")
                    .font(AppFont.symbol(.footnote, .semibold))
                    .foregroundStyle(.secondary)
                    .frame(minWidth: 44, minHeight: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Dismiss")
        }
        .padding(.leading, 10)
        .padding(.vertical, 6)
        .background((isError ? Color.orange : Color.green).opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .padding(.horizontal, barred ? 16 : 0)
        .padding(.vertical, barred ? 8 : 0)
        .background(barred ? AnyShapeStyle(Material.bar) : AnyShapeStyle(Color.clear))
        .task(id: nonce) {
            guard lastAnnouncedNonce != nonce else { return }
            lastAnnouncedNonce = nonce
            AccessibilityNotification.Announcement(text).post()
        }
    }
}

/// A row that says what is being read.
struct CapabilityLoadingRow: View {
    let text: String

    var body: some View {
        Label { Text(text) } icon: { ProgressView() }
            .foregroundStyle(.secondary)
    }
}

/// The colours of a connector's state and of a tool's facet.
enum CapabilityStatusStyle {
    static func color(_ phase: ConnectorPhase) -> Color {
        switch phase {
        case .connected: .green
        case .waiting: AppTheme.accent
        case .needsReconnect: .orange
        case .notConnected: .secondary
        }
    }

    /// `read` / `write` / `destructive` / `unclassified` (`ConnectorTool.facet`).
    static func color(facet: String) -> Color {
        switch facet {
        case "destructive": .red
        case "write": .orange
        default: .secondary
        }
    }
}
