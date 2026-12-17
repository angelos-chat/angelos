import HermesCore
import SwiftUI

// MARK: - Memory & curator

/// Settings ▸ Memory & curator (`memory-layers.tsx`): the built-in memory files and the external
/// provider that adds to them, each provider's settings (secrets are write-only), and the
/// curator that tidies memory in the background. Resetting a file asks first.
struct AdminMemoryView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let memory = model.settings.memory
        List {
            AdminScopeSection()
            AdminBannerSection(error: memory.error, notice: memory.notice)
            Section {
                if let status = memory.status?.value {
                    Picker("Provider", selection: Binding(
                        get: { status.active },
                        set: { provider in Task { await model.selectMemoryProvider(provider) } }
                    )) {
                        Text("Built-in only").tag("")
                        ForEach(status.providers, id: \.name) { provider in
                            Text(provider.name).tag(provider.name)
                        }
                    }
                    .disabled(memory.busy)
                    LabeledContent("MEMORY.md", value: Int64(status.memoryBytes).formatted(.byteCount(style: .file)))
                    LabeledContent("USER.md", value: Int64(status.userBytes).formatted(.byteCount(style: .file)))
                    Menu {
                        ForEach(MemoryResetTarget.allCases) { target in
                            Button(target.label, role: .destructive) { model.requestMemoryReset(target) }
                        }
                    } label: {
                        Label("Delete Built-In Memory…", systemImage: "trash")
                            .foregroundStyle(.red)
                    }
                    .disabled(memory.busy)
                } else {
                    AdminLoadRow(error: memory.status?.error) {
                        Task { await model.loadSettingsMemory(force: true) }
                    }
                }
            } header: {
                Text("Memory")
                    .font(AppFont.footnote)
            } footer: {
                Text("The agent keeps two files: MEMORY.md about its work and USER.md about you. An external provider adds its own memory on top.")
                    .font(AppFont.footnote)
            }
            if let providers = memory.status?.value?.providers, !providers.isEmpty {
                Section(titled: "Providers") {
                    ForEach(providers, id: \.name) { provider in
                        NavigationLink {
                            AdminMemoryProviderView(name: provider.name)
                        } label: {
                            AdminMemoryProviderRow(provider: provider, active: memory.status?.value?.active == provider.name)
                        }
                    }
                }
            }
            AdminCuratorSection()
        }
        .navigationTitle(SettingsPageId.memoryAndCurator.title)
        .refreshable { await model.loadSettingsMemory(force: true) }
        .adminPane(.memory) { await model.loadSettingsMemory() }
        .adminConfirm(
            memory.pendingResetTarget,
            title: { "Delete \($0.label)?" },
            message: { "\($0.warningDescription) This can't be undone." },
            confirm: "Delete",
            dismiss: { model.settings.memory.pendingResetTarget = nil },
            action: { target in await model.confirmMemoryReset(target) }
        )
    }
}

private struct AdminMemoryProviderRow: View {
    let provider: MemoryProviderSummary
    let active: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(provider.name)
                if active {
                    Text("Active")
                        .font(AppFont.ui(.caption2, .semibold))
                        .foregroundStyle(AppTheme.accent)
                }
            }
            Text(status)
                .font(AppFont.footnote)
                .foregroundStyle(provider.status == "ready" ? Color.secondary : Color.orange)
            if !provider.description.isEmpty {
                Text(provider.description)
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
        }
    }

    private var status: String {
        switch provider.status {
        case "ready": "Ready"
        case "needs_config": "Needs settings"
        case "missing": "Not installed on the gateway"
        case "unavailable": "Unavailable"
        default: provider.status
        }
    }
}

/// The curator: whether it runs, when it last did, Pause and Run Now.
private struct AdminCuratorSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let memory = model.settings.memory
        Section {
            if let curator = memory.curator?.value {
                LabeledContent("Status", value: curator.enabled ? (curator.paused ? "Paused" : "On") : "Off")
                if let last = adminDate(curator.lastRunAt) {
                    LabeledContent("Last run", value: last)
                }
                if let hours = curator.intervalHours {
                    LabeledContent("Runs every", value: "\(hours.formatted()) h")
                }
                if let days = curator.staleAfterDays {
                    LabeledContent("Stale after", value: "\(days.formatted()) days")
                }
                if let days = curator.archiveAfterDays {
                    LabeledContent("Archived after", value: "\(days.formatted()) days")
                }
                Toggle("Paused", isOn: Binding(
                    get: { curator.paused },
                    set: { paused in Task { await model.setCuratorPaused(paused) } }
                ))
                .disabled(memory.curatorBusy)
                Button(memory.curatorBusy ? "Working…" : "Run Now", systemImage: "play.circle") {
                    Task { await model.runCuratorNow() }
                }
                .disabled(memory.curatorBusy)
            } else {
                AdminLoadRow(error: memory.curator?.error) {
                    Task { await model.loadSettingsMemory(force: true) }
                }
            }
        } header: {
            Text("Curator")
                .font(AppFont.footnote)
        } footer: {
            Text("The curator reviews memory and skills while the agent is idle, and archives what went stale.")
                .font(AppFont.footnote)
        }
    }
}

/// One provider's settings. A secret is never sent back: its field shows whether one is saved,
/// and a blank field keeps it. Saving also makes the provider the active one.
private struct AdminMemoryProviderView: View {
    @Environment(HermesAppModel.self) private var model
    let name: String

    var body: some View {
        let memory = model.settings.memory
        List {
            AdminBannerSection(error: memory.error, notice: memory.notice)
            if let config = memory.providerConfig?.value, config.name == name {
                Section {
                    if config.fields.isEmpty {
                        Text("This provider has no settings.").foregroundStyle(.secondary)
                    }
                    ForEach(config.fields, id: \.key) { field in
                        AdminMemoryFieldRow(field: field)
                    }
                }
                if let entry = memory.providerOAuth[name], let oauth = entry {
                    Section {
                        LabeledContent("Status", value: oauthStatus(oauth))
                        if !oauth.detail.isEmpty {
                            Text(oauth.detail).font(AppFont.footnote).foregroundStyle(.secondary)
                        }
                        Button(memory.activeOAuthProvider == name ? "Waiting for the browser…" : "Connect with OAuth", systemImage: "person.badge.key") {
                            Task { await model.startMemoryProviderOAuth(provider: name) }
                        }
                        .disabled(memory.oauthBusy || memory.activeOAuthProvider == name)
                    } header: {
                        Text("Sign-In")
                            .font(AppFont.footnote)
                    }
                }
                Section {
                    Button(memory.savingConfig ? "Saving…" : (memory.saveActivatesProvider ? "Save and Make Active" : "Save"), systemImage: "checkmark.circle") {
                        Task { await model.saveMemoryProviderConfig() }
                    }
                    .disabled(memory.savingConfig)
                    if !config.docsUrl.isEmpty {
                        Button("Documentation", systemImage: "book") { model.openMemoryProviderDocs() }
                    }
                } footer: {
                    Text("Only the settings you changed are sent. The gateway makes a provider active whenever its settings are saved.")
                        .font(AppFont.footnote)
                }
            } else {
                Section {
                    AdminLoadRow(error: memory.providerConfig?.error) {
                        Task { await model.openMemoryProviderConfig(name: name) }
                    }
                }
            }
        }
        .navigationTitle(memory.providerConfig?.value?.label ?? name)
        .scrollDismissesKeyboard(.interactively)
        .adminPane(.memory, isDetail: true)
        .task(id: name) {
            if model.settings.memory.providerConfig?.value?.name != name {
                await model.openMemoryProviderConfig(name: name)
            }
        }
    }

    private func oauthStatus(_ oauth: MemoryProviderOAuthStatus) -> String {
        guard oauth.connected else { return oauth.state == "pending" ? "Waiting" : "Not connected" }
        switch oauth.auth {
        case "oauth": return "Connected with OAuth"
        case "apikey": return "Connected with a key"
        default: return "Connected"
        }
    }
}

/// One provider setting, by its kind: `bool`, `select`, `number`, `json`, `secret` or `text`.
private struct AdminMemoryFieldRow: View {
    @Environment(HermesAppModel.self) private var model
    let field: MemoryProviderField

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            switch field.kind {
            case "bool":
                Toggle(field.label, isOn: Binding(
                    get: { draft.wrappedValue == "true" },
                    set: { draft.wrappedValue = $0 ? "true" : "false" }
                ))
            case "select":
                Picker(field.label, selection: draft) {
                    if !field.options.contains(where: { $0.value == draft.wrappedValue }) {
                        Text(draft.wrappedValue.isEmpty ? "Choose" : draft.wrappedValue).tag(draft.wrappedValue)
                    }
                    ForEach(field.options, id: \.value) { option in
                        Text(option.label.isEmpty ? option.value : option.label).tag(option.value)
                    }
                }
            case "secret":
                Text(field.label).font(AppFont.subheadline)
                AdminSecretField(
                    title: field.label,
                    text: secret,
                    prompt: field.isSet ? "Saved; leave blank to keep it" : (field.placeholder.isEmpty ? "Not set" : field.placeholder)
                )
            case "json":
                Text(field.label).font(AppFont.subheadline)
                TextField(field.label, text: draft, prompt: Text(field.placeholder), axis: .vertical)
                    .font(AppFont.mono(.callout))
                    .adminPlainEntry()
            case "number":
                Text(field.label).font(AppFont.subheadline)
                TextField(field.label, text: draft, prompt: Text(field.placeholder))
                    .keyboardType(.numbersAndPunctuation)
            default:
                Text(field.label).font(AppFont.subheadline)
                TextField(field.label, text: draft, prompt: Text(field.placeholder))
                    .adminPlainEntry()
            }
            if !field.description.isEmpty {
                Text(field.description).font(AppFont.footnote).foregroundStyle(.secondary)
            }
            if let info = field.info, !info.isEmpty {
                Text(info).font(AppFont.caption).foregroundStyle(.secondary)
            }
        }
    }

    private var draft: Binding<String> {
        Binding(
            get: { model.settings.memory.providerNonSecretDrafts[field.key] ?? field.value },
            set: { model.settings.memory.providerNonSecretDrafts[field.key] = $0 }
        )
    }

    private var secret: Binding<String> {
        Binding(
            get: { model.settings.memory.providerSecretDrafts[field.key] ?? "" },
            set: { model.settings.memory.providerSecretDrafts[field.key] = $0 }
        )
    }
}

// MARK: - Delegation

/// Settings ▸ Delegation (`app/settings/delegation`): where subagents run, the named
/// models they can be sent to, the profiles they can be handed to, and what runs now.
struct AdminDelegationView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var addingProfileRoute = false
    @State private var describing: DelegationProfileRoute?
    @State private var description = ""

    var body: some View {
        let delegation = model.settings.delegation
        List {
            AdminScopeSection()
            AdminBannerSection(error: delegation.error, notice: delegation.notice)
            if let routing = delegation.routing?.value {
                backendSection(routing, busy: delegation.busy)
                modelRoutesSection(routing, busy: delegation.savingRoutes)
                profileRoutesSection(routing, delegation)
            } else {
                Section {
                    AdminLoadRow(error: delegation.routing?.error) {
                        Task { await model.loadSettingsDelegation(force: true) }
                    }
                }
            }
            liveSection(delegation)
        }
        .navigationTitle(SettingsPageId.delegation.title)
        .refreshable { await model.loadSettingsDelegation(force: true) }
        .adminPane(.delegation) { await model.loadSettingsDelegation() }
        .sheet(isPresented: Binding(
            get: { model.settings.delegation.editingRoute != nil },
            set: { if !$0 { model.dismissDelegationModelRouteEditor() } }
        )) {
            AdminDelegationRouteEditor()
        }
        .sheet(isPresented: $addingProfileRoute) {
            AdminProfileRouteSheet()
        }
        .adminConfirm(
            delegation.pendingDeleteProfileRouteName,
            title: { "Remove “\($0)”?" },
            message: { _ in "Subagents can no longer be handed to this profile once you save." },
            confirm: "Remove",
            dismiss: { model.settings.delegation.pendingDeleteProfileRouteName = nil },
            action: { name in model.confirmRemoveDelegationProfileRoute(named: name) }
        )
        .alert(
            "What Is “\(describing?.name ?? "")” For?",
            isPresented: Binding(get: { describing != nil }, set: { if !$0 { describing = nil } }),
            presenting: describing
        ) { route in
            TextField("Description", text: $description)
            Button("Done") { model.updateDelegationProfileRouteDraft(name: route.name, description: description) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("The agent reads this when it picks a profile to hand work to.")
        }
    }

    private func backendSection(_ routing: DelegationRoutingState, busy: Bool) -> some View {
        Section {
            Picker("Backend", selection: Binding(
                get: { routing.configured },
                set: { backend in Task { await model.selectDelegationBackend(backend) } }
            )) {
                ForEach(routing.backends, id: \.name) { backend in
                    Text(backend.available ? backend.label : "\(backend.label) (unavailable)").tag(backend.name)
                }
                if !routing.backends.contains(where: { $0.name == routing.configured }) {
                    Text(routing.configured).tag(routing.configured)
                }
            }
            .disabled(busy)
            if let backend = routing.backends.first(where: { $0.name == routing.configured }) {
                if !backend.description.isEmpty {
                    Text(backend.description).font(AppFont.footnote).foregroundStyle(.secondary)
                }
                if !backend.available, let reason = backend.reason {
                    Text(reason).font(AppFont.footnote).foregroundStyle(.orange)
                }
            }
            if let blocked = routing.blockedReason, !blocked.isEmpty {
                Label(blocked, systemImage: "exclamationmark.triangle").foregroundStyle(.orange)
            }
        } header: {
            Text("Backend")
                .font(AppFont.footnote)
        } footer: {
            Text("Where subagents run.")
                .font(AppFont.footnote)
        }
    }

    private func modelRoutesSection(_ routing: DelegationRoutingState, busy: Bool) -> some View {
        Section {
            ForEach(routing.modelOptions, id: \.name) { route in
                Button {
                    model.beginEditDelegationModelRoute(route)
                } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(route.name)
                            Text("\(route.provider) · \(route.model)")
                                .font(AppFont.footnote)
                                .foregroundStyle(.secondary)
                            if !route.description.isEmpty {
                                Text(route.description)
                                    .font(AppFont.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(2)
                            }
                        }
                        Spacer()
                        if routing.modelDefault == route.name {
                            Text("Default").font(AppFont.caption).foregroundStyle(AppTheme.accent)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .tint(.primary)
                .disabled(busy)
            }
            if !routing.modelOptions.isEmpty {
                Picker("Default route", selection: Binding(
                    get: { routing.modelDefault ?? "" },
                    set: { name in Task { await model.setDefaultDelegationModelRoute(name.isEmpty ? nil : name) } }
                )) {
                    Text("None").tag("")
                    ForEach(routing.modelOptions, id: \.name) { route in
                        Text(route.name).tag(route.name)
                    }
                }
                .disabled(busy)
            }
            Button("Add Model Route", systemImage: "plus") { model.beginCreateDelegationModelRoute() }
                .disabled(busy)
        } header: {
            Text("Model Routes")
                .font(AppFont.footnote)
        } footer: {
            Text("Named models a subagent can be sent to. Open one to change or delete it.")
                .font(AppFont.footnote)
        }
    }

    private func profileRoutesSection(_ routing: DelegationRoutingState, _ delegation: SettingsDelegationState) -> some View {
        Section {
            ForEach(delegation.profileRoutesDraft, id: \.name) { route in
                Button {
                    description = route.description
                    describing = route
                } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(route.name)
                            Text(route.description.isEmpty ? "No description" : route.description)
                                .font(AppFont.footnote)
                                .foregroundStyle(.secondary)
                                .lineLimit(2)
                        }
                        Spacer()
                        if delegation.profileDefaultDraft == route.name {
                            Text("Default").font(AppFont.caption).foregroundStyle(AppTheme.accent)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .tint(.primary)
                .swipeActions {
                    Button("Remove", systemImage: "trash", role: .destructive) {
                        model.requestRemoveDelegationProfileRoute(route.name)
                    }
                }
            }
            if !delegation.profileRoutesDraft.isEmpty {
                Picker("Default profile", selection: Binding(
                    get: { delegation.profileDefaultDraft ?? "" },
                    set: { model.setDelegationProfileDefaultDraft($0.isEmpty ? nil : $0) }
                )) {
                    Text("None").tag("")
                    ForEach(delegation.profileRoutesDraft, id: \.name) { route in
                        Text(route.name).tag(route.name)
                    }
                }
            }
            Button("Add Profile Route", systemImage: "plus") { addingProfileRoute = true }
                .disabled(model.delegationProfilesToRoute.isEmpty)
            if delegation.profileRoutesDirty {
                Button(delegation.savingRoutes ? "Saving…" : "Save Profile Routes", systemImage: "checkmark.circle") {
                    Task { await model.saveDelegationProfileRoutes() }
                }
                .disabled(delegation.savingRoutes)
                Button("Discard Changes", systemImage: "arrow.uturn.backward", role: .destructive) {
                    model.discardDelegationProfileRoutes()
                }
                .disabled(delegation.savingRoutes)
            }
        } header: {
            Text("Profile Routes")
                .font(AppFont.footnote)
        } footer: {
            Text("Profiles a subagent can be handed to, and what each is for. Tap one to describe it, swipe to remove it; changes wait for Save.")
                .font(AppFont.footnote)
        }
    }

    private func liveSection(_ delegation: SettingsDelegationState) -> some View {
        Section {
            if let live = delegation.liveStatus?.value {
                Toggle("Paused", isOn: Binding(
                    get: { live.paused },
                    set: { paused in Task { await model.setDelegationPaused(paused) } }
                ))
                .disabled(delegation.busy)
                LabeledContent("Deepest nesting", value: "\(live.maxSpawnDepth)")
                LabeledContent("Most at once", value: "\(live.maxConcurrentChildren)")
                if live.active.isEmpty {
                    Text("No subagents running.").foregroundStyle(.secondary)
                }
                ForEach(live.active, id: \.subagentId) { agent in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(agent.goal).lineLimit(3)
                        Text([agent.status, agent.model, agent.lastTool].compactMap { $0 }.joined(separator: " · "))
                            .font(AppFont.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
            } else {
                AdminLoadRow(error: delegation.liveStatus?.error) {
                    Task { await model.loadSettingsDelegation(force: true) }
                }
            }
        } header: {
            Text("Running Now")
                .font(AppFont.footnote)
        } footer: {
            Text("Paused, the agent starts no new subagents.")
                .font(AppFont.footnote)
        }
    }
}

/// Add or edit a model route (`model-route-dialog.tsx`). The key is write-only: a saved one shows
/// as its preview, and a blank field keeps it. Delete asks first, here.
private struct AdminDelegationRouteEditor: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let delegation = model.settings.delegation
        let draft = delegation.editingRoute ?? DelegationModelRouteDraft.newEmpty()
        let others = (delegation.routing?.value?.modelOptions ?? [])
            .map(\.name)
            .filter { draft.isNew || $0 != draft.originalName }
        let check = draft.validate(otherNames: others)
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: text(\.name), prompt: Text("fast-coder"))
                        .adminPlainEntry()
                    problem(check.nameError)
                    TextField("Description", text: text(\.description), prompt: Text("When to use it"), axis: .vertical)
                    problem(check.descriptionError)
                }
                Section(titled: "Model") {
                    TextField("Provider", text: text(\.provider), prompt: Text("openrouter"))
                        .adminPlainEntry()
                    problem(check.providerError)
                    TextField("Model", text: text(\.model), prompt: Text("Model name"))
                        .adminPlainEntry()
                    problem(check.modelError)
                    Picker("Reasoning", selection: text(\.reasoningEffort)) {
                        Text("Default").tag("")
                        ForEach(AdminChoices.reasoningLevels, id: \.self) { level in
                            Text(level.capitalized).tag(level)
                        }
                        if !draft.reasoningEffort.isEmpty, !AdminChoices.reasoningLevels.contains(draft.reasoningEffort) {
                            Text(draft.reasoningEffort).tag(draft.reasoningEffort)
                        }
                    }
                }
                Section {
                    TextField("Endpoint", text: text(\.baseUrl), prompt: Text("Provider default"))
                        .keyboardType(.URL)
                        .adminPlainEntry()
                    TextField("API mode", text: text(\.apiMode), prompt: Text("Auto-detect"))
                        .adminPlainEntry()
                    TextField("Service tier", text: text(\.serviceTier), prompt: Text("Default"))
                        .adminPlainEntry()
                    AdminSecretField(
                        title: "API key",
                        text: text(\.newApiKey),
                        prompt: draft.apiKeyPreview.map { "Saved (\($0)); leave blank to keep" } ?? "API key (optional)"
                    )
                    Toggle("Daybreak", isOn: Binding(
                        get: { model.settings.delegation.editingRoute?.daybreak ?? false },
                        set: { model.settings.delegation.editingRoute?.daybreak = $0 }
                    ))
                } header: {
                    Text("Advanced")
                        .font(AppFont.footnote)
                }
                if !draft.isNew, let name = draft.originalName {
                    Section {
                        Button("Delete Route…", systemImage: "trash", role: .destructive) {
                            model.requestDeleteDelegationModelRoute(name)
                        }
                    }
                }
                if let error = delegation.error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle(draft.isNew ? "New Model Route" : "Model Route")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.dismissDelegationModelRouteEditor() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        guard let current = model.settings.delegation.editingRoute else { return }
                        Task { await model.saveDelegationModelRouteDraft(current) }
                    }
                    .disabled(!check.valid || delegation.savingRoutes)
                }
            }
            .adminConfirm(
                delegation.pendingDeleteModelRouteName,
                title: { "Delete “\($0)”?" },
                message: { _ in "Subagents can no longer be sent to this model route." },
                confirm: "Delete Route",
                dismiss: { model.settings.delegation.pendingDeleteModelRouteName = nil },
                action: { name in
                    model.dismissDelegationModelRouteEditor()
                    await model.confirmDeleteDelegationModelRoute(name)
                }
            )
        }
        .modifier(AdminPrivacyCovered())
    }

    private func text(_ keyPath: WritableKeyPath<DelegationModelRouteDraft, String>) -> Binding<String> {
        Binding(
            get: { model.settings.delegation.editingRoute?[keyPath: keyPath] ?? "" },
            set: { model.settings.delegation.editingRoute?[keyPath: keyPath] = $0 }
        )
    }

    @ViewBuilder
    private func problem(_ message: String?) -> some View {
        if let message {
            Text(message).font(AppFont.footnote).foregroundStyle(.red)
        }
    }
}

/// Add a profile route: a profile the gateway has, and what it is for.
private struct AdminProfileRouteSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var description = ""

    var body: some View {
        let choices = model.delegationProfilesToRoute
        NavigationStack {
            Form {
                Picker("Profile", selection: $name) {
                    Text("Choose").tag("")
                    ForEach(choices, id: \.self) { profile in
                        Text(profile).tag(profile)
                    }
                }
                TextField("Description", text: $description, prompt: Text("What it is for"), axis: .vertical)
            }
            .navigationTitle("Profile Route")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        model.addDelegationProfileRouteDraft(name: name, description: description)
                        dismiss()
                    }
                    .disabled(name.isEmpty)
                }
            }
        }
    }
}
