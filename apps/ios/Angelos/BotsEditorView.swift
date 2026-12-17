import HermesCore
import SwiftUI
import UIKit

private struct BotGuardedModel: Identifiable {
    let id = UUID()
    let message: String
}

/// The preview and both subpages share one draft until Create or Save.
struct BotEditorSheet: View {
    @Environment(HermesAppModel.self) private var model
    let request: BotEditorRequest
    /// Shows a new bot's chat once it is made.
    let onCreated: (HermesAppModel.ChatTab.ID) -> Void
    @State private var form: BotForm
    /// What the gateway holds: only what differs from it is written.
    @State private var original: BotForm
    @State private var loading = true
    @State private var loadFailure: String?
    /// A bot's SOUL was read (an empty editor must not stand for a SOUL that could not be read).
    @State private var detailsLoaded = false
    @State private var saving = false
    @State private var failure: String?
    /// The gateway's question before a guarded (expensive) model.
    @State private var guardedModel: BotGuardedModel?
    @State private var options: LoadState<ModelOptions> = .loading

    init(request: BotEditorRequest, initial: BotForm, onCreated: @escaping (HermesAppModel.ChatTab.ID) -> Void) {
        self.request = request
        self.onCreated = onCreated
        _form = State(initialValue: initial)
        _original = State(initialValue: initial)
    }

    private var editing: RosterBot? {
        if case .edit(let bot) = request { bot } else { nil }
    }

    var body: some View {
        NavigationStack {
            Form {
                if let loadFailure {
                    Section {
                        RetryRow(message: loadFailure) { Task { await load() } }
                    }
                }
                Group {
                    preview
                    shapeSection
                    colourSection
                    if editing == nil { gatewaySection }
                    identitySection
                    Section {
                        NavigationLink {
                            Form { soulSection }.navigationTitle("Instructions")
                        } label: {
                            LabeledContent("Instructions", value: "SOUL.md")
                        }
                        NavigationLink {
                            Form {
                                capabilitiesSection
                                if let bot = editing, detailsLoaded { extrasSection(bot) }
                            }.navigationTitle("Capabilities")
                        } label: {
                            LabeledContent("Capabilities", value: counts)
                        }
                        modelMenu
                    }
                }
                // Until the gateway's values are in, a bot's fields stay shut, failed load
                // included: Retry replaces the form, and would take any edit with it.
                .disabled(editing != nil && !detailsLoaded)
                if let failure {
                    Section {
                        Label(failure, systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            // A bot's fields wait for what the gateway holds, so nothing typed is overwritten.
            .disabled(saving || (loading && editing != nil))
            .navigationTitle(heading)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    // A save on the wire finishes first (its profile writes are not undone).
                    Button("Cancel") { model.dismissBotEditor() }
                        .disabled(saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if saving || (loading && editing != nil) {
                        ProgressView()
                    } else {
                        Button(editing == nil ? "Create" : "Save") { save(confirmModel: false) }
                            .disabled(!canSave)
                    }
                }
            }
            .modelSwitchNoticeCard(
                item: guardedModel,
                notice: { modelSwitchNotice(message: $0.message, targetModel: form.model) },
                onCancel: { guardedModel = nil },
                onConfirm: { _ in
                    guardedModel = nil
                    save(confirmModel: true)
                }
            )
        }
        // Unsaved changes are not lost to a swipe; Cancel still drops them.
        .interactiveDismissDisabled(saving || form != original)
        .task(id: request.id) { await load() }
        .onChange(of: form.gatewayId) { old, new in
            guard editing == nil, old != new else { return }
            // Another gateway: its own models and its own default profile's picks.
            form.model = ""
            form.provider = ""
            Task { await reloadPicks() }
        }
        .task(id: form.gatewayId) { await loadModels() }
    }

    private var heading: String {
        guard let bot = editing else { return "New Bot" }
        return "Edit \(model.botDisplayName(bot))"
    }

    private var canSave: Bool {
        if editing == nil { return !form.slug.isEmpty && model.isConnected(form.gatewayId) }
        return form != original && model.isConnected(form.gatewayId)
    }

    // MARK: Sections

    @ViewBuilder
    private var gatewaySection: some View {
        let choices = model.gateways.filter { model.isConnected($0.id) || $0.id == form.gatewayId }
        if choices.count > 1 {
            Section {
                Picker("Gateway", selection: $form.gatewayId) {
                    ForEach(choices) { gateway in
                        Text(gateway.name).tag(gateway.id)
                    }
                }
            } footer: {
                Text("The bot is a profile on this gateway, and runs there.")
                    .font(AppFont.footnote)
            }
        }
    }

    private var preview: some View {
        let gateway = model.gateway(form.gatewayId)?.name ?? form.gatewayId
        let name = form.shownName.isEmpty ? (editing.map { model.botDisplayName($0) } ?? "") : form.shownName
        return VStack(spacing: 6) {
            BotAvatar(bot: form.previewBot(editing, original: original), size: 108)
            Text(name.isEmpty ? "New bot" : name).font(AppFont.ui(.title2, .semibold))
            Text(form.description.isEmpty ? "New bot on \(gateway)" : form.description)
                .font(AppFont.subheadline).foregroundStyle(.secondary).lineLimit(2)
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity)
        .listRowBackground(Color.clear)
    }

    private func shapeBot(_ shape: String) -> RosterBot {
        var draft = form
        draft.shape = shape
        return draft.previewBot(editing, original: original)
    }

    private var shapeSection: some View {
        let shape = BotRules.appearance(form.previewBot(editing, original: original)).shape.capitalized
        return Section {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach([""] + botAvatarShapes(), id: \.self) { choice in
                        Button { form.shape = choice.isEmpty ? nil : choice } label: {
                            Group {
                                if choice.isEmpty { Text("Auto").font(AppFont.caption) }
                                else { BotAvatar(bot: shapeBot(choice), size: 32) }
                            }
                            .frame(width: 46, height: 48)
                            .background((form.shape ?? "") == choice ? AppTheme.accent.opacity(0.2) : Color.clear,
                                        in: RoundedRectangle(cornerRadius: 12))
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(choice.isEmpty ? "Auto" : choice.capitalized)
                        .accessibilityAddTraits((form.shape ?? "") == choice ? .isSelected : [])
                    }
                }
            }
        } header: {
            LabeledContent("Shape", value: form.shape == nil ? "Auto · \(shape)" : shape).textCase(nil)
        }
    }

    private var colourSection: some View {
        let bot = form.previewBot(editing, original: original)
        let colour = form.color ?? botAutoColor(name: bot.name)
        let name = BotRules.appearance(bot).themed ? "Hermes" :
            (BotMarkPaths.presets.first { $0.a == colour }?.name ?? "")
        return Section {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 2) {
                    Button("Auto") { form.color = nil }
                        .font(AppFont.caption).frame(width: 44, height: 44)
                        .background(form.color == nil ? AppTheme.accent.opacity(0.2) : Color.clear, in: Circle())
                    ForEach(BotMarkPaths.presets, id: \.id) { preset in
                        Button { form.color = preset.a } label: {
                            Circle().fill(Color(hexString: preset.a) ?? .clear)
                                .frame(width: 36, height: 36)
                                .overlay { if form.color == preset.a { Image(systemName: "checkmark.circle.fill").foregroundStyle(.white, .black) } }
                                .frame(width: 44, height: 44)
                        }
                        .accessibilityLabel(preset.name)
                        .accessibilityAddTraits(form.color == preset.a ? .isSelected : [])
                    }
                }.buttonStyle(.plain)
            }
        } header: {
            LabeledContent("Colour", value: form.color == nil ? "Auto · \(name)" : name).textCase(nil)
        }
    }

    private var identitySection: some View {
        let profileSlug = editing?.name ?? form.slug
        return Section {
            if let bot = editing, bot.isDefault {
                LabeledContent("Name") { Label(model.botDisplayName(bot), systemImage: "lock") }
            } else {
                TextField("Name", text: $form.name)
                    .textInputAutocapitalization(.words).autocorrectionDisabled()
            }
            TextField("Description (optional)", text: $form.description, axis: .vertical).lineLimit(1...4)
        } footer: {
            Text(profileSlug.isEmpty ? "The name becomes the profile ID and @handle." : "Profile “\(profileSlug)” · @\(profileSlug)")
        }
    }

    private var counts: String {
        guard let picks = form.capabilities else { return loading ? "Loading…" : "Unavailable" }
        return "\(picks.skills.filter(\.enabled).count) skills · \(picks.visibleToolsets.filter(\.enabled).count) tools · \(picks.mcp.filter(\.enabled).count) MCP"
    }

    private func loadModels() async {
        let gateway = form.gatewayId
        options = .loading
        let result = await model.botModelOptions(gatewayId: gateway, profile: editing?.name ?? HermesAppModel.defaultProfile)
        if gateway == form.gatewayId && !Task.isCancelled { options = result }
    }

    private var modelMenu: some View {
        Menu {
            switch options {
            case .loading: Text("Loading…")
            case .failed(let message):
                Text(message)
                Button("Retry") { Task { await loadModels() } }
            case .loaded(let list):
                Button {
                    form.model = ""
                    form.provider = ""
                } label: {
                    choice(list.model.map { "Gateway default (\($0))" } ?? "Gateway default", selected: form.model.isEmpty)
                }
                // profiles.configure cannot clear a bot's model, so an edited bot that has one cannot
                // go back to the gateway's default here.
                .disabled(editing != nil && !original.model.isEmpty)
                ForEach(list.pickerSections(matching: "", hidingNous: model.hidesNousModels)) { section in
                    Section(section.provider.name) {
                        ForEach(section.models, id: \.self) { name in
                            Button {
                                form.model = name
                                form.provider = section.provider.slug
                            } label: {
                                choice(name, selected: form.model == name && (form.provider.isEmpty || form.provider == section.provider.slug))
                            }.disabled(section.provider.authenticated == false)
                        }
                    }
                }
            }
        } label: {
            LabeledContent("Model", value: form.model.isEmpty ? "Gateway default" : form.model)
                .lineLimit(1)
        }
    }

    @ViewBuilder private func choice(_ name: String, selected: Bool) -> some View {
        if selected { Label(name, systemImage: "checkmark") } else { Text(name) }
    }

    private var soulSection: some View {
        Section {
            TextEditor(text: $form.soul)
                .font(AppFont.mono(.callout))
                .frame(minHeight: 160)
        } header: {
            Text("Instructions (SOUL.md)")
                .font(AppFont.footnote)
        } footer: {
            Group {
                Text(editing == nil
                     ? "Optional. Left empty, the bot gets one from its name and description."
                     : "Who the bot is and how it works, kept in its profile’s SOUL.md.")
            }
            .font(AppFont.footnote)
        }
    }

    @ViewBuilder
    private var capabilitiesSection: some View {
        Section {
            if let picks = form.capabilities {
                capabilityLink(.toolsets, title: "Tools", systemImage: "wrench.and.screwdriver", items: picks.visibleToolsets)
                capabilityLink(.skills, title: "Skills", systemImage: "sparkles", items: picks.skills)
                capabilityLink(.mcp, title: "MCP Servers", systemImage: "server.rack", items: picks.mcp)
            } else if loading {
                Label { Text("Loading…") } icon: { ProgressView() }
                    .foregroundStyle(.secondary)
            } else {
                Text("The gateway did not list them.").foregroundStyle(.secondary)
            }
        } header: {
            Text("Tools, Skills and MCP")
                .font(AppFont.footnote)
        } footer: {
            Group {
                Text(editing == nil
                     ? "A new bot starts with what the gateway’s default profile has."
                     : "Only the lists you change are saved.")
            }
            .font(AppFont.footnote)
        }
    }

    private func capabilityLink(_ kind: BotCapabilityKind, title: String, systemImage: String, items: [CapabilityPick]) -> some View {
        NavigationLink {
            BotCapabilityList(kind: kind, title: title, picks: picksBinding)
        } label: {
            LabeledContent {
                Text("\(items.filter(\.enabled).count) of \(items.count)")
            } label: {
                Label(title, systemImage: systemImage)
            }
        }
    }

    private var picksBinding: Binding<BotCapabilityPicks> {
        Binding(get: { form.capabilities ?? BotCapabilityPicks() }, set: { form.capabilities = $0 })
    }

    /// Editing only: a skill from the Hub and an MCP server from the catalog, both into the bot's
    /// own profile at once.
    private func extrasSection(_ bot: RosterBot) -> some View {
        Section {
            NavigationLink {
                BotSkillsHubView(bot: bot) { Task { await reloadPicks() } }
            } label: {
                Label("Install a Skill from the Hub", systemImage: "square.and.arrow.down")
            }
            NavigationLink {
                BotMcpSetupView(bot: bot) { Task { await reloadPicks() } }
            } label: {
                Label("Add an MCP Server", systemImage: "point.3.connected.trianglepath.dotted")
            }
        } footer: {
            Text("These go to the gateway at once, without Save.")
                .font(AppFont.footnote)
        }
        .disabled(!model.isConnected(bot.gatewayId))
    }

    // MARK: Work

    private func load() async {
        loading = true
        defer { loading = false }
        switch await model.loadBotEditorForm(request, form: form) {
        case .loaded(let loaded):
            loadFailure = nil
            if editing == nil {
                // What was typed meanwhile stays: only the picks are new (unless another gateway
                // was picked meanwhile, whose own picks are on their way).
                guard loaded.gatewayId == form.gatewayId else { return }
                form.capabilities = loaded.capabilities
                original.capabilities = loaded.capabilities
            } else {
                form = loaded
                original = loaded
                detailsLoaded = true
            }
        case .failed(let message):
            loadFailure = message
        case .loading:
            break
        }
    }

    /// The picks again, after an install changed them or a new bot's gateway changed (picks not
    /// saved yet are dropped, as on desktop).
    private func reloadPicks() async {
        let gatewayId = form.gatewayId
        let picks = await model.loadBotCapabilityPicks(gatewayId: gatewayId, profile: editing?.name ?? HermesAppModel.defaultProfile)
        guard form.gatewayId == gatewayId else { return }
        form.capabilities = picks
        original.capabilities = picks
    }

    private func save(confirmModel: Bool) {
        saving = true
        failure = nil
        let request = self.request
        let original = self.original
        let form = self.form
        let creating = editing == nil
        Task {
            let result = await model.saveBotEditor(request, form: form, original: original, confirmModel: confirmModel)
            saving = false
            switch result {
            case .done:
                if creating, let tabId = model.botChatTabId(botId: form.botId) { onCreated(tabId) }
            case .confirmModel(let message):
                guardedModel = BotGuardedModel(message: message)
            case .failed(let message):
                failure = message
            }
        }
    }
}

// MARK: - Tools, skills, MCP servers

/// One list of the bot's picks (its tools, skills or MCP servers): a switch each, and a filter.
/// Only the lists changed here are written (`BotCapabilityPicks.applying`).
private struct BotCapabilityList: View {
    let kind: BotCapabilityKind
    let title: String
    @Binding var picks: BotCapabilityPicks
    @State private var query = ""

    var body: some View {
        let all = items
        let shown = query.isEmpty ? all : all.filter {
            $0.name.localizedCaseInsensitiveContains(query) || $0.label.localizedCaseInsensitiveContains(query)
        }
        List {
            if all.isEmpty {
                Text("None on this profile.").foregroundStyle(.secondary)
            }
            ForEach(shown) { item in
                Toggle(isOn: Binding(get: { item.enabled }, set: { picks.set(kind, item.name, $0) })) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(item.label.isEmpty ? item.name : item.label)
                        if !item.label.isEmpty, item.label != item.name {
                            Text(item.name)
                                .font(AppFont.mono(.caption))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                }
            }
        }
        .searchable(text: $query, prompt: "Filter \(title.lowercased())")
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }

    private var items: [CapabilityPick] {
        switch kind {
        case .toolsets: picks.visibleToolsets
        case .skills: picks.skills
        case .mcp: picks.mcp
        }
    }
}

/// The Skills Hub for one bot: search it, and install a skill into the bot's own profile on its
/// own gateway.
private struct BotSkillsHubView: View {
    @Environment(HermesAppModel.self) private var model
    let bot: RosterBot
    let installed: () -> Void
    @State private var query = ""
    @State private var hits: [SkillHubHit]?
    @State private var searching = false
    @State private var installing: String?
    @State private var done: Set<String> = []
    @State private var failure: String?

    var body: some View {
        List {
            if searching {
                ProgressView().frame(maxWidth: .infinity)
            } else if let hits {
                if hits.isEmpty {
                    Text("Nothing found for “\(query)”.").foregroundStyle(.secondary)
                }
                ForEach(hits) { hit in
                    hitRow(hit)
                }
            } else {
                Text("Search the Skills Hub for a skill to give \(model.botDisplayName(bot)).")
                    .foregroundStyle(.secondary)
            }
            if let failure {
                Label(failure, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            }
        }
        .searchable(text: $query, prompt: "Search the Skills Hub")
        .onSubmit(of: .search) { search() }
        .navigationTitle("Skills Hub")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func hitRow(_ hit: SkillHubHit) -> some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(hit.name)
                if !hit.description.isEmpty {
                    Text(hit.description).font(AppFont.caption).foregroundStyle(.secondary).lineLimit(2)
                }
            }
            Spacer(minLength: 8)
            if installing == hit.name {
                ProgressView()
            } else if done.contains(hit.name) {
                Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(.green)
                    .accessibilityLabel("Installed")
            } else {
                Button("Install") { install(hit) }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(installing != nil)
            }
        }
    }

    private func search() {
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        searching = true
        Task {
            hits = await model.botHubSearch(gatewayId: bot.gatewayId, query: text)
            searching = false
        }
    }

    private func install(_ hit: SkillHubHit) {
        installing = hit.name
        failure = nil
        Task {
            switch await model.botHubInstall(bot, name: hit.name) {
            case .success:
                done.insert(hit.name)
                installed()
            case .failure(let error):
                failure = "Could not install \(hit.name): \(error.hermesMessage)"
            }
            installing = nil
        }
    }
}

/// MCP servers from the gateway's catalog for one bot: add one, give the keys it needs (they go
/// straight to the gateway), and test it (`setUpBotMcp`).
private struct BotMcpSetupView: View {
    @Environment(HermesAppModel.self) private var model
    let bot: RosterBot
    let configured: () -> Void
    @State private var catalog: LoadState<[McpCatalogEntry]>?
    /// The entry whose keys are being filled in.
    @State private var opened: String?
    @State private var keys: [String: String] = [:]
    @State private var busy: String?
    @State private var outcomes: [String: (ok: Bool, message: String)] = [:]

    var body: some View {
        List {
            switch catalog {
            case .loaded(let entries):
                if entries.isEmpty {
                    Text("The gateway offers no MCP servers to add.").foregroundStyle(.secondary)
                }
                ForEach(entries) { entry in
                    Section {
                        entryRows(entry)
                    }
                }
            case .failed(let message):
                RetryRow(message: message) {
                    catalog = nil
                    Task { catalog = await model.loadBotMcpCatalog(bot) }
                }
            case .none, .loading:
                ProgressView().frame(maxWidth: .infinity)
            }
        }
        .navigationTitle("MCP Servers")
        .navigationBarTitleDisplayMode(.inline)
        .modifier(AdminPrivacyCovered())
        .task { catalog = await model.loadBotMcpCatalog(bot) }
        .onDisappear { keys = [:] }
    }

    @ViewBuilder
    private func entryRows(_ entry: McpCatalogEntry) -> some View {
        let title: String = entry.requires.isEmpty ? (entry.installed ? "Test" : "Add") : "Set Up…"
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(entry.name)
                    if entry.installed {
                        Text("Added")
                            .font(AppFont.ui(.caption2, .semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(AppTheme.accentSoft, in: Capsule())
                            .foregroundStyle(AppTheme.accent)
                    }
                }
                if !entry.description.isEmpty {
                    Text(entry.description).font(AppFont.caption).foregroundStyle(.secondary).lineLimit(3)
                }
            }
            Spacer(minLength: 8)
            if busy == entry.name {
                ProgressView()
            } else if opened != entry.name {
                Button(title) {
                    if entry.requires.isEmpty {
                        run(entry)
                    } else {
                        keys = [:]
                        opened = entry.name
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy != nil)
            }
        }
        if opened == entry.name {
            ForEach(entry.requires, id: \.self) { key in
                SecureField(key, text: Binding(get: { keys[key] ?? "" }, set: { keys[key] = $0 }))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .privacySensitive()
            }
            HStack {
                Button("Connect and Test") { run(entry) }
                    .disabled(busy != nil)
                Spacer()
                Button("Cancel", role: .cancel) {
                    opened = nil
                    keys = [:]
                }
            }
            .buttonStyle(.borderless)
        }
        if let outcome = outcomes[entry.name] {
            Label(outcome.message, systemImage: outcome.ok ? "checkmark.circle" : "exclamationmark.triangle")
                .font(AppFont.footnote)
                .foregroundStyle(outcome.ok ? Color.secondary : Color.red)
        }
    }

    private func run(_ entry: McpCatalogEntry) {
        busy = entry.name
        let given = keys
        keys = [:]
        Task {
            let outcome = await model.setUpBotMcp(bot, entry: entry, keys: given)
            outcomes[entry.name] = outcome
            busy = nil
            if outcome.ok {
                opened = nil
                configured()
                catalog = await model.loadBotMcpCatalog(bot)
            }
        }
    }
}
