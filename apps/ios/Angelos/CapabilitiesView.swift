import HermesCore
import SwiftUI

/// The Capabilities page (desktop `app/capabilities/index.tsx`, Android's `CapabilitiesScreen`):
/// one gateway profile at a time, with Skills and the Skills Hub, Plugins, Connectors (apps and MCP
/// servers) and Tools. A row opens its detail, pushed on an iPhone and beside the list on an iPad.
/// Ported from the Mac's `CapabilitiesSheet`; the phone shows it as a screen of Settings
/// (`HermesAppModel+CapabilitiesPhone.swift`).
struct CapabilitiesView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.horizontalSizeClass) private var sizeClass
    @State private var detail: CapabilityDetail?

    /// An iPad, or a large iPhone on its side, shows a detail beside the list.
    private var sideBySide: Bool { sizeClass == .regular }

    var body: some View {
        content
            .navigationTitle(SettingsPageId.capabilities.title)
            .navigationBarTitleDisplayMode(.inline)
            .searchable(text: query, prompt: Text(searchPrompt))
            .toolbar {
                ToolbarItem(placement: .primaryAction) { moreMenu }
            }
            .navigationDestination(item: pushedDetail) { shown in
                CapabilityDetailScreen(detail: shown) { detail = nil }
            }
            // A detail pushed over the page asks the page's questions itself.
            .modifier(CapabilityPresenters(active: sideBySide || detail == nil))
            .modifier(CapabilityScreenLifecycle(observesScope: sideBySide || detail == nil))
            .onAppear {
                if sideBySide { model.showCapabilityDetail(detail) }
            }
            .onChange(of: model.capabilities.scope) { detail = nil }
            .onChange(of: model.capabilities.tab) { detail = nil }
            .onChange(of: detail) { _, shown in
                if sideBySide || shown == nil { model.showCapabilityDetail(shown) }
            }
            .onChange(of: sideBySide) {
                if sideBySide { model.showCapabilityDetail(detail) }
            }
    }

    @ViewBuilder
    private var content: some View {
        if model.capabilities.scope == nil {
            ContentUnavailableView {
                Label("No Gateway Connected", systemImage: "puzzlepiece.extension")
            } description: {
                Text("Connect a gateway in Settings to manage the skills, plugins, connectors, MCP servers and tools of its profiles.")
            }
        } else {
            tabContent
                .id(model.capabilityActionContext)
                .safeAreaInset(edge: .top, spacing: 0) { CapabilitiesHeader() }
        }
    }

    @ViewBuilder
    private var tabContent: some View {
        let tab = model.capabilities.tab
        if let reason = model.capabilityTabUnavailable(tab) {
            ContentUnavailableView(tab.title, systemImage: "exclamationmark.triangle", description: Text(reason))
        } else if sideBySide, tab != .plugins {
            HStack(spacing: 0) {
                list(tab)
                    .frame(maxWidth: .infinity)
                Divider()
                detailPane
                    .frame(minWidth: 320, maxWidth: 440)
            }
        } else {
            list(tab)
        }
    }

    @ViewBuilder
    private func list(_ tab: CapabilityTab) -> some View {
        switch tab {
        case .skills: CapabilitySkillsTab(detail: $detail, sideBySide: sideBySide)
        case .plugins: CapabilityPluginsTab()
        case .connectors: CapabilityConnectorsTab(detail: $detail, sideBySide: sideBySide)
        case .toolsets: CapabilityToolsTab(detail: $detail, sideBySide: sideBySide)
        }
    }

    /// The iPad's detail, beside the list.
    @ViewBuilder
    private var detailPane: some View {
        if let detail {
            CapabilityDetailContent(detail: detail) { self.detail = nil }
                .safeAreaInset(edge: .top, spacing: 0) {
                    HStack {
                        Text(model.capabilityDetailTitle(detail))
                            .font(AppFont.headline)
                            .lineLimit(1)
                        Spacer()
                        Button("Close", systemImage: "xmark") { self.detail = nil }
                            .labelStyle(.iconOnly)
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 10)
                    .background(.bar)
                }
        } else {
            ContentUnavailableView(emptyDetailTitle, systemImage: "sidebar.right", description: Text(emptyDetailText))
        }
    }

    /// The detail an iPhone pushes; an iPad shows it beside the list instead.
    private var pushedDetail: Binding<CapabilityDetail?> {
        Binding(get: { sideBySide ? nil : detail }, set: { value in if !sideBySide { detail = value } })
    }

    private var query: Binding<String> {
        Binding(get: { model.capabilities.query }, set: { model.capabilities.query = $0 })
    }

    private var searchPrompt: String {
        switch model.capabilities.tab {
        case .skills: "Filter installed skills"
        case .plugins: "Filter plugins"
        case .connectors: "Filter connectors and servers"
        case .toolsets: "Filter tools, by tool names too"
        }
    }

    private var emptyDetailTitle: String {
        switch model.capabilities.tab {
        case .skills: "No Skill Selected"
        case .toolsets: "No Tool Set Selected"
        case .plugins, .connectors: "Nothing Selected"
        }
    }

    private var emptyDetailText: String {
        switch model.capabilities.tab {
        case .skills: "Pick a skill to read its SKILL.md."
        case .toolsets: "Pick a tool set to see its tools."
        case .plugins, .connectors: "Pick a connector to see its accounts and tools, or an MCP server to test it."
        }
    }

    /// Refresh, and what the tab does to several rows or adds.
    private var moreMenu: some View {
        let context = model.capabilityActionContext
        let tab = model.capabilities.tab
        return Menu {
            Button("Refresh", systemImage: "arrow.clockwise") {
                model.dispatchCapabilityAction(context) { await model.loadCapabilityTab(tab) }
            }
            switch tab {
            case .skills:
                Section(titled: "Every Installed Skill") {
                    ForEach(SkillBulkChange.allCases, id: \.self) { change in
                        let names = model.skillNames(for: change)
                        Button(change.title) {
                            model.dispatchCapabilityAction(context) { await model.setSkillsEnabled(names, change == .allOn) }
                        }
                        .disabled(names.isEmpty || model.capabilities.busy.contains("skills"))
                    }
                }
            case .plugins:
                Button("Install Plugin…", systemImage: "plus") {
                    model.dispatchCapabilityAction(context) { await model.requestPluginInstall() }
                }
                    .disabled(!model.canOpenPluginInstall)
            case .connectors:
                Button("Add MCP Server…", systemImage: "plus") {
                    if model.isCurrentCapabilityAction(context) { model.beginMcpForm() }
                }
            case .toolsets:
                EmptyView()
            }
        } label: {
            Label("More", systemImage: "ellipsis.circle")
        }
        .disabled(model.capabilities.scope == nil || model.capabilityTabUnavailable(model.capabilities.tab) != nil)
    }
}

/// Over every tab: the profile edited (and on which gateway, when several are connected) and the
/// tabs, with the page's last failure or note under them.
private struct CapabilitiesHeader: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        VStack(spacing: 10) {
            scopeRow
            Picker("Section", selection: selectedTab) {
                ForEach(CapabilityTab.allCases) { tab in
                    Text(tab.title).tag(tab)
                }
            }
            .pickerStyle(.segmented)
            CapabilityBanner()
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(.bar)
    }

    @ViewBuilder
    private var scopeRow: some View {
        let options = model.capabilityScopeOptions
        HStack {
            Text("Profile")
                .foregroundStyle(.secondary)
            Spacer(minLength: 8)
            if options.count > 1 || (options.count == 1 && options.first?.scope != model.capabilities.scope) {
                Menu {
                    Picker("Profile", selection: scope) {
                        ForEach(options) { option in
                            Text(option.label).tag(Optional(option.scope))
                        }
                    }
                } label: {
                    HStack(spacing: 4) {
                        Text(model.capabilityScopeLabel ?? "")
                            .lineLimit(1)
                        Image(systemName: "chevron.up.chevron.down")
                            .font(AppFont.symbol(.caption2))
                    }
                }
                .disabled(model.capabilities.pluginInstall?.isInstalling == true)
            } else {
                Text(model.capabilityScopeLabel ?? "")
                    .lineLimit(1)
            }
        }
        .font(AppFont.subheadline)
    }

    private var selectedTab: Binding<CapabilityTab> {
        Binding(get: { model.capabilities.tab }, set: { model.selectCapabilityTab($0) })
    }

    private var scope: Binding<ProfileScope?> {
        Binding(
            get: { model.capabilities.scope },
            set: { value in
                guard let value, value != model.capabilities.scope else { return }
                model.setCapabilityScope(value)
            }
        )
    }
}

// MARK: - Skills (`skills-tab.tsx`)

/// The installed skills with their switches, then the Skills Hub.
private struct CapabilitySkillsTab: View {
    @Environment(HermesAppModel.self) private var model
    @Binding var detail: CapabilityDetail?
    let sideBySide: Bool
    @State private var officialExpanded = false

    var body: some View {
        let context = model.capabilityActionContext
        List {
            Section {
                switch model.capabilities.skills {
                case .none, .loading:
                    CapabilityLoadingRow(text: "Loading skills…")
                case .failed(let message):
                    RetryRow(message: message) { Task { await model.loadCapabilityTab(.skills) } }
                case .loaded:
                    if model.filteredSkills.isEmpty {
                        Text(model.capabilities.query.isEmpty ? "No skills installed." : "No skill matches.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(model.filteredSkills, id: \.name) { skill in
                        CapabilitySkillRow(skill: skill, context: context, selected: sideBySide && detail == .skill(skill.name)) {
                            detail = .skill(skill.name)
                        }
                    }
                }
            } header: {
                Text("Installed")
                    .font(AppFont.footnote)
            } footer: {
                Text("Changes apply to new sessions.")
                    .font(AppFont.footnote)
            }
            CapabilityHubSections(officialExpanded: $officialExpanded)
        }
        .refreshable { await model.loadCapabilityTab(.skills) }
    }
}

/// An installed skill: its name, where it came from, what it does, and its switch. A tap shows its
/// SKILL.md; its menu locks it, or uninstalls one the Hub installed.
private struct CapabilitySkillRow: View {
    @Environment(HermesAppModel.self) private var model
    let skill: SkillRow
    let context: CapabilityActionContext?
    let selected: Bool
    let open: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(skill.name)
                            .font(AppFont.ui(.body, .medium))
                            .lineLimit(2)
                        if skill.locked {
                            Image(systemName: "lock.fill")
                                .font(AppFont.symbol(.caption))
                                .foregroundStyle(.secondary)
                                .accessibilityLabel("Locked")
                        }
                    }
                    Text(meta)
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    if !skill.description.isEmpty {
                        Text(skill.description)
                            .font(AppFont.subheadline)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows its SKILL.md")
            Toggle(skill.name, isOn: Binding(
                get: { skill.enabled },
                set: { on in model.dispatchCapabilityAction(context) { await model.setSkillsEnabled([skill.name], on) } }
            ))
            .labelsHidden()
            .disabled(model.capabilities.busy.contains("skills"))
        }
        .listRowBackground(selected ? AppTheme.selected : nil)
        .contextMenu {
            Button("Show SKILL.md", systemImage: "doc.plaintext", action: open)
            Button(skill.locked ? "Unlock" : "Lock", systemImage: skill.locked ? "lock.open" : "lock") {
                model.dispatchCapabilityAction(context) { await model.setSkillLocked(skill.name, !skill.locked) }
            }
            .disabled(model.capabilities.busy.contains("skill-lock:\(skill.name)"))
            if skill.provenance == "hub" {
                Button("Uninstall…", systemImage: "trash", role: .destructive) {
                    if model.isCurrentCapabilityAction(context) { model.requestUninstallSkill(skill.name) }
                }
                    .disabled(model.capabilities.hubActions[skill.name]?.running == true)
            }
        }
    }

    private var meta: String {
        var parts = [skill.provenance]
        if let category = skill.category, !category.isEmpty { parts.append(category) }
        if skill.usage > 0 { parts.append(skill.usage == 1 ? "used once" : "used \(skill.usage) times") }
        return parts.joined(separator: " · ")
    }
}

/// The Hub inside the Skills tab: search, preview and install, and the official skills this
/// profile does not have yet.
private struct CapabilityHubSections: View {
    @Environment(HermesAppModel.self) private var model
    @Binding var officialExpanded: Bool

    var body: some View {
        let context = model.capabilityActionContext
        Section {
            HStack {
                TextField("Search the Skills Hub", text: hubQuery)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.search)
                    .onSubmit(search)
                Button("Search", systemImage: "magnifyingglass", action: search)
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                    .disabled(model.capabilities.hubQuery.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            switch model.capabilities.hubResults {
            case .none:
                EmptyView()
            case .loading:
                CapabilityLoadingRow(text: "Searching the Hub…")
            case .failed(let message):
                RetryRow(message: message, retry: search)
            case .loaded(let found):
                if found.results.isEmpty {
                    Text("Nothing found.").foregroundStyle(.secondary)
                }
                ForEach(found.results, id: \.identifier) { skill in
                    CapabilityHubSkillRow(skill: skill, context: context)
                }
                if !found.timedOut.isEmpty {
                    Text("No answer from \(found.timedOut.joined(separator: ", ")).")
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                }
            }
        } header: {
            Text("Skills Hub")
                .font(AppFont.footnote)
        } footer: {
            Text("A tap shows a skill before it is installed. Hermes scans what it installs and refuses a skill with high-risk patterns.")
                .font(AppFont.footnote)
        }
        Section {
            switch model.capabilities.official {
            case .none, .loading:
                CapabilityLoadingRow(text: "Loading official skills…")
            case .failed(let message):
                RetryRow(message: message) { Task { await model.loadCapabilityTab(.skills) } }
            case .loaded:
                let official = model.availableOfficialSkills
                if official.isEmpty {
                    Text("No official skills to install.").foregroundStyle(.secondary)
                } else {
                    DisclosureGroup(isExpanded: $officialExpanded) {
                        ForEach(official, id: \.identifier) { skill in
                            CapabilityHubSkillRow(skill: skill, context: context)
                        }
                    } label: {
                        LabeledContent("Available to Install", value: "\(official.count)")
                    }
                }
            }
        } header: {
            Text("Official Skills")
                .font(AppFont.footnote)
        }
    }

    private var hubQuery: Binding<String> {
        Binding(get: { model.capabilities.hubQuery }, set: { model.capabilities.hubQuery = $0 })
    }

    private func search() {
        Task { await model.searchHub() }
    }
}

/// A Hub skill: name, source and trust, what it does, and Install (or where its install is). A tap
/// shows its SKILL.md without installing it.
private struct CapabilityHubSkillRow: View {
    @Environment(HermesAppModel.self) private var model
    let skill: HubSkill
    let context: CapabilityActionContext?

    var body: some View {
        let state = model.hubRowState(skill)
        HStack(spacing: 12) {
            Button {
                model.dispatchCapabilityAction(context) { await model.previewHubSkill(skill.identifier) }
            } label: {
                VStack(alignment: .leading, spacing: 3) {
                    Text(skill.name)
                        .font(AppFont.ui(.body, .medium))
                        .lineLimit(2)
                    Text("\(skill.source) · \(skill.trustLevel)")
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    if !skill.description.isEmpty {
                        Text(skill.description)
                            .font(AppFont.subheadline)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                    if case .available(failure: let failure?) = state {
                        Text(failure)
                            .font(AppFont.caption)
                            .foregroundStyle(.red)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows the skill before it is installed")
            switch state {
            case .installed:
                Text("Installed")
                    .font(AppFont.ui(.caption, .semibold))
                    .foregroundStyle(.secondary)
            case .installing:
                ProgressView()
                    .accessibilityLabel("Installing")
            case .available:
                Button("Install") { model.dispatchCapabilityAction(context) { await model.installHubSkill(skill.identifier) } }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityLabel("Install \(skill.name)")
            }
        }
    }
}

// MARK: - Plugins (`plugins-tab.tsx`, Agent column)

private struct CapabilityPluginsTab: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let context = model.capabilityActionContext
        List {
            Section {
                Button("Install Plugin…", systemImage: "plus") {
                    model.dispatchCapabilityAction(context) { await model.requestPluginInstall() }
                }
                    .disabled(!model.canOpenPluginInstall)
            } footer: {
                Text("From a Git repository or the Hermes plugin catalog, after a look at what it holds.")
                    .font(AppFont.footnote)
            }
            Section {
                switch model.capabilities.plugins {
                case .none, .loading:
                    CapabilityLoadingRow(text: "Loading plugins…")
                case .failed(let message):
                    RetryRow(message: message) { Task { await model.loadCapabilityTab(.plugins) } }
                case .loaded:
                    if model.filteredBackendPlugins.isEmpty {
                        Text(model.capabilities.query.isEmpty ? "No plugins on this gateway." : "No plugin matches.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(model.filteredBackendPlugins, id: \.key) { plugin in
                        CapabilityPluginRow(plugin: plugin, context: context)
                    }
                }
            } header: {
                Text("Agent Plugins")
                    .font(AppFont.footnote)
            } footer: {
                Text("Python plugins on the gateway. Desktop UI plugins are not hosted or installed by this app. Changes apply to new sessions.")
                    .font(AppFont.footnote)
            }
        }
        .refreshable { await model.loadCapabilityTab(.plugins) }
    }
}

/// A backend plugin and its switch; one the owner installed can be removed (after a question).
private struct CapabilityPluginRow: View {
    @Environment(HermesAppModel.self) private var model
    let plugin: BackendPlugin
    let context: CapabilityActionContext?

    var body: some View {
        let busy = model.capabilities.busy.contains("plugin:\(plugin.key)")
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(plugin.name)
                    .font(AppFont.ui(.body, .medium))
                    .lineLimit(2)
                Text(meta)
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                if !plugin.description.isEmpty {
                    Text(plugin.description)
                        .font(AppFont.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if busy {
                ProgressView()
                    .accessibilityLabel("Saving")
            } else {
                Toggle(plugin.name, isOn: Binding(
                    get: { plugin.status == "enabled" },
                    set: { on in model.dispatchCapabilityAction(context) { await model.setBackendPluginEnabled(plugin, on) } }
                ))
                .labelsHidden()
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if model.canRemove(plugin) {
                Button("Remove", systemImage: "trash") {
                    if model.isCurrentCapabilityAction(context) { model.requestRemoveBackendPlugin(plugin) }
                }
                    .tint(.red)
            }
        }
        .contextMenu {
            if model.canRemove(plugin) {
                Button("Remove…", systemImage: "trash", role: .destructive) {
                    if model.isCurrentCapabilityAction(context) { model.requestRemoveBackendPlugin(plugin) }
                }
            }
        }
    }

    private var meta: String {
        var parts = [plugin.version, plugin.source].filter { !$0.isEmpty }
        if !plugin.tools.isEmpty { parts.append(plugin.tools.count == 1 ? "1 tool" : "\(plugin.tools.count) tools") }
        if plugin.updateAvailable { parts.append("update available") }
        return parts.joined(separator: " · ")
    }
}

// MARK: - Connectors (`connectors-tab.tsx`) and MCP servers

/// The gateway's app connectors, its MCP servers, and the catalog's servers it does not have yet.
private struct CapabilityConnectorsTab: View {
    @Environment(HermesAppModel.self) private var model
    @Binding var detail: CapabilityDetail?
    let sideBySide: Bool
    @State private var catalogEntry: (entry: McpCatalogEntry, context: CapabilityActionContext)?

    var body: some View {
        List {
            apps
            servers
            catalog
        }
        .refreshable { await model.loadCapabilityTab(.connectors) }
        .sheet(isPresented: Binding(get: { catalogEntry != nil }, set: { if !$0 { catalogEntry = nil } })) {
            if let target = catalogEntry {
                CapabilityCatalogKeysSheet(entry: target.entry, context: target.context)
            }
        }
        .onChange(of: model.capabilities.scope) { catalogEntry = nil }
    }

    @ViewBuilder
    private var apps: some View {
        let context = model.capabilityActionContext
        Section {
            switch model.capabilities.connectors {
            case .none, .loading:
                CapabilityLoadingRow(text: "Loading connectors…")
            case .failed(let message):
                RetryRow(message: message) { Task { await model.loadCapabilityTab(.connectors) } }
            case .loaded(let list):
                if !list.available {
                    Text("This gateway has no app connectors.").foregroundStyle(.secondary)
                } else if model.filteredConnectors.isEmpty {
                    Text(model.capabilities.query.isEmpty ? "No connectors." : "No connector matches.")
                        .foregroundStyle(.secondary)
                }
                ForEach(model.filteredConnectors, id: \.slug) { info in
                    CapabilityConnectorRow(info: info, context: context, selected: sideBySide && detail == .connector(info.slug)) {
                        detail = .connector(info.slug)
                    }
                }
            }
        } header: {
            Text("Apps")
                .font(AppFont.footnote)
        } footer: {
            Text("A sign-in opens in your browser; come back when you are done, and the app follows it until it is over.")
                .font(AppFont.footnote)
        }
    }

    @ViewBuilder
    private var servers: some View {
        let context = model.capabilityActionContext
        Section {
            switch model.capabilities.mcp {
            case .none, .loading:
                CapabilityLoadingRow(text: "Loading MCP servers…")
            case .failed(let message):
                RetryRow(message: message) { Task { await model.loadCapabilityTab(.connectors) } }
            case .loaded:
                if model.filteredMcpServers.isEmpty {
                    Text(model.capabilities.query.isEmpty ? "No MCP servers." : "No server matches.")
                        .foregroundStyle(.secondary)
                }
                ForEach(model.filteredMcpServers, id: \.name) { server in
                    CapabilityMcpServerRow(server: server, context: context, selected: sideBySide && detail == .mcpServer(server.name)) {
                        detail = .mcpServer(server.name)
                    }
                }
            }
            Button("Add Server…", systemImage: "plus") {
                if model.isCurrentCapabilityAction(context) { model.beginMcpForm() }
            }
        } header: {
            Text("MCP Servers")
                .font(AppFont.footnote)
        } footer: {
            Text(model.mcpRestUnavailable ?? "Servers run from the gateway. Changes apply to new sessions.")
                .font(AppFont.footnote)
        }
    }

    @ViewBuilder
    private var catalog: some View {
        let context = model.capabilityActionContext
        let entries = model.availableMcpCatalog
        if !entries.isEmpty {
            Section {
                ForEach(entries, id: \.name) { entry in
                    CapabilityCatalogRow(entry: entry) {
                        guard let context, model.isCurrentCapabilityAction(context) else { return }
                        if entry.requires.isEmpty {
                            model.dispatchCapabilityAction(context) { await model.addMcpCatalogEntry(entry) }
                        } else {
                            catalogEntry = (entry, context)
                        }
                    }
                }
            } header: {
                Text("Add from the Catalog")
                    .font(AppFont.footnote)
            } footer: {
                Text("Added with the keys it needs, then tested.")
                    .font(AppFont.footnote)
            }
        }
    }
}

/// A connector: what it is waiting for or offers, and its main action. A tap shows its accounts
/// and tools.
private struct CapabilityConnectorRow: View {
    @Environment(HermesAppModel.self) private var model
    let info: ConnectorInfo
    let context: CapabilityActionContext?
    let selected: Bool
    let open: () -> Void

    var body: some View {
        let phase = model.connectorPhase(info)
        let operationID = model.capabilities.operations[info.slug]?.opId
        let busy = model.capabilities.busy.contains("connector:\(info.slug)")
        HStack(spacing: 12) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(info.slug)
                        .font(AppFont.ui(.body, .medium))
                        .lineLimit(1)
                    Text(model.connectorStatusText(info))
                        .font(AppFont.caption)
                        .foregroundStyle(CapabilityStatusStyle.color(phase))
                        .lineLimit(2)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows its accounts and tools")
            if busy {
                ProgressView()
                    .accessibilityLabel("Starting the sign-in")
            } else {
                switch phase {
                case .notConnected:
                    Button("Connect") {
                        model.dispatchCapabilityAction(context) { await model.connectConnector(info.slug) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityLabel("Connect \(info.slug)")
                case .needsReconnect:
                    CapabilityReconnectAction(slug: info.slug, accounts: model.connectorAccounts(info.slug), context: context)
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .accessibilityLabel("Reconnect \(info.slug)")
                case .waiting:
                    Button("Sign In") {
                        if let operationID, model.isCurrentCapabilityAction(context) {
                            model.openSignInAgain(info.slug, operationID: operationID)
                        }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityLabel("Open the sign-in for \(info.slug) again")
                case .connected:
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(.green)
                        .accessibilityHidden(true)
                }
            }
        }
        .listRowBackground(selected ? AppTheme.selected : nil)
        .contextMenu {
            switch phase {
            case .waiting:
                Button("Open Sign-in Again", systemImage: "safari") {
                    if let operationID, model.isCurrentCapabilityAction(context) {
                        model.openSignInAgain(info.slug, operationID: operationID)
                    }
                }
                Button("Stop Waiting", systemImage: "xmark.circle") {
                    if let operationID {
                        model.dispatchCapabilityAction(context) { await model.stopWaitingForSignIn(info.slug, operationID: operationID) }
                    }
                }
            case .notConnected:
                Button("Connect", systemImage: "link") {
                    model.dispatchCapabilityAction(context) { await model.connectConnector(info.slug) }
                }
                    .disabled(busy)
            case .connected, .needsReconnect:
                CapabilityReconnectAction(slug: info.slug, accounts: model.connectorAccounts(info.slug), context: context)
                    .disabled(busy)
            }
            Button("Accounts and Tools", systemImage: "info.circle", action: open)
        }
    }

}

/// An MCP server: how it is reached, its last test, and its switch. A tap shows the rest.
private struct CapabilityMcpServerRow: View {
    @Environment(HermesAppModel.self) private var model
    let server: McpServer
    let context: CapabilityActionContext?
    let selected: Bool
    let open: () -> Void

    var body: some View {
        let busy = model.capabilities.busy.contains("mcp:\(server.name)")
        HStack(spacing: 12) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(server.name)
                            .font(AppFont.ui(.body, .medium))
                            .lineLimit(1)
                        if let plugin = server.plugin {
                            Pill(text: plugin, systemImage: "shippingbox", menu: false)
                        }
                    }
                    Text(HermesAppModel.mcpServerSummary(server))
                        .font(AppFont.mono(.caption))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if let test = model.capabilities.mcpTests[server.name]?.value {
                        Text(HermesAppModel.mcpTestSummary(test))
                            .font(AppFont.caption)
                            .foregroundStyle(test.ok ? Color.green : Color.red)
                            .lineLimit(2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows its settings and tests it")
            if busy {
                ProgressView()
                    .accessibilityLabel("Saving")
            } else {
                Toggle(server.name, isOn: Binding(
                    get: { server.enabled },
                    set: { on in model.dispatchCapabilityAction(context) { await model.toggleMcpServer(server, on) } }
                ))
                .labelsHidden()
                .disabled(!model.canChangeMcpServer(server))
            }
        }
        .listRowBackground(selected ? AppTheme.selected : nil)
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if server.plugin == nil {
                Button("Remove", systemImage: "trash") {
                    if model.isCurrentCapabilityAction(context) { model.requestRemoveMcpServer(server) }
                }
                    .tint(.red)
            }
        }
        .contextMenu {
            Button("Test Connection", systemImage: "bolt.horizontal") { model.dispatchCapabilityAction(context) { await model.testMcpServer(server.name) } }
            if server.plugin == nil {
                Button("Edit…", systemImage: "pencil") {
                    if model.isCurrentCapabilityAction(context) { model.beginMcpForm(server) }
                }
                    .disabled(!model.canChangeMcpServer(server))
                Button("Remove…", systemImage: "trash", role: .destructive) {
                    if model.isCurrentCapabilityAction(context) { model.requestRemoveMcpServer(server) }
                }
            }
        }
    }
}

/// A server the catalog offers: what it does, the keys it needs, and Add.
private struct CapabilityCatalogRow: View {
    @Environment(HermesAppModel.self) private var model
    let entry: McpCatalogEntry
    let add: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(entry.name)
                    .font(AppFont.ui(.body, .medium))
                if !entry.description.isEmpty {
                    Text(entry.description)
                        .font(AppFont.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
                if !entry.requires.isEmpty {
                    Text("Needs \(entry.requires.joined(separator: ", "))")
                        .font(AppFont.mono(.caption))
                        .foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if model.capabilities.busy.contains("catalog:\(entry.name)") {
                ProgressView()
                    .accessibilityLabel("Adding")
            } else {
                Button("Add", action: add)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityLabel("Add \(entry.name)")
            }
        }
    }
}

// MARK: - Tools (`toolsets-tab.tsx`)

private struct CapabilityToolsTab: View {
    @Environment(HermesAppModel.self) private var model
    @Binding var detail: CapabilityDetail?
    let sideBySide: Bool

    var body: some View {
        let context = model.capabilityActionContext
        List {
            Section {
                switch model.capabilities.toolsets {
                case .none, .loading:
                    CapabilityLoadingRow(text: "Loading tools…")
                case .failed(let message):
                    RetryRow(message: message) { Task { await model.loadCapabilityTab(.toolsets) } }
                case .loaded:
                    if model.filteredToolsets.isEmpty {
                        Text(model.capabilities.query.trimmingCharacters(in: .whitespaces).isEmpty ? "No tools." : "No tools match.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(model.filteredToolsets, id: \.name) { toolset in
                        CapabilityToolsetRow(toolset: toolset, context: context, selected: sideBySide && detail == .toolset(toolset.name)) {
                            detail = .toolset(toolset.name)
                        }
                    }
                }
            } footer: {
                Text("Changes apply to new sessions.")
                    .font(AppFont.footnote)
            }
        }
        .refreshable { await model.loadCapabilityTab(.toolsets) }
    }
}

/// A tool set and its switch, marked when its keys are not set yet. A tap shows its tools (and the
/// terminal backend, for the terminal).
private struct CapabilityToolsetRow: View {
    @Environment(HermesAppModel.self) private var model
    let toolset: ToolsetRow
    let context: CapabilityActionContext?
    let selected: Bool
    let open: () -> Void

    var body: some View {
        let title = toolset.label.isEmpty ? toolset.name : toolset.label
        HStack(spacing: 12) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(title)
                            .font(AppFont.ui(.body, .medium))
                            .lineLimit(2)
                        if !toolset.configured {
                            Pill(text: "Needs keys", systemImage: "key", tint: .orange, menu: false)
                        }
                    }
                    if !toolset.description.isEmpty {
                        Text(toolset.description)
                            .font(AppFont.subheadline)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows its tools")
            Toggle(title, isOn: Binding(
                get: { toolset.enabled },
                set: { on in model.dispatchCapabilityAction(context) { await model.setToolsetEnabled(toolset.name, on) } }
            ))
            .labelsHidden()
            .disabled(model.capabilities.busy.contains("toolset:\(toolset.name)"))
        }
        .listRowBackground(selected ? AppTheme.selected : nil)
    }
}
