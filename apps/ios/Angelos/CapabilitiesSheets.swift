import HermesCore
import SwiftUI

/// The Capabilities page's question and sheets (a confirmation, Install Plugin…, the MCP server
/// form, a Hub skill's preview), asked by whichever Capabilities screen is on top: the page, or the
/// detail an iPhone pushes over it (a screen under another cannot present).
struct CapabilityPresenters: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let active: Bool

    func body(content: Content) -> some View {
        content
            .alert(model.capabilities.confirmation?.question ?? "", isPresented: confirmationShown,
                   presenting: model.capabilities.confirmationRequest) { request in
                // The binding clears the question as the alert closes, before the task runs, so the
                // confirmation travels with the call.
                Button(request.action.actionTitle, role: .destructive) {
                    Task { await model.confirmCapability(request) }
                }
                Button("Cancel", role: .cancel) {}
            }
            .sheet(item: sheet) { shown in
                switch shown {
                case .pluginInstall: CapabilityPluginInstallSheet()
                case .mcpForm: CapabilityMcpFormSheet()
                case .hubPreview: CapabilityHubPreviewSheet()
                }
            }
    }

    private var confirmationShown: Binding<Bool> {
        Binding(
            get: { active && model.capabilities.confirmation != nil },
            set: { shown in if !shown, active { model.clearCapabilityConfirmation() } }
        )
    }

    /// One sheet at a time, from the model's state; swiped away, it is closed the way its own
    /// buttons close it (an install on the wire cannot be swiped away).
    private var sheet: Binding<CapabilitySheet?> {
        Binding(
            get: {
                guard active else { return nil }
                if let install = model.capabilities.pluginInstall {
                    return .pluginInstall(install.id)
                }
                if model.capabilities.mcpForm != nil { return .mcpForm }
                if model.capabilities.hubPreview != nil { return .hubPreview }
                return nil
            },
            set: { value in
                guard value == nil, active else { return }
                if model.capabilities.pluginInstall != nil {
                    model.closePluginInstall()
                } else if model.capabilities.mcpForm != nil {
                    if !model.capabilities.mcpFormIsDirty, !model.capabilities.busy.contains("mcp-form") {
                        model.closeMcpForm()
                    }
                } else {
                    model.closeHubPreview()
                }
            }
        )
    }
}

private enum CapabilitySheet: Identifiable {
    case pluginInstall(UUID)
    case mcpForm
    case hubPreview

    var id: String {
        switch self {
        case .pluginInstall(let id): "plugin-install-\(id.uuidString)"
        case .mcpForm: "mcp-form"
        case .hubPreview: "hub-preview"
        }
    }
}

// MARK: - Hub preview (`previewSkillHub`)

/// A Hub skill before it is installed: where it comes from, its files and its SKILL.md, and
/// Install.
struct CapabilityHubPreviewSheet: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        NavigationStack {
            content
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { model.closeHubPreview() }
                    }
                }
        }
        .presentationDetents([.medium, .large])
    }

    private var title: String {
        if case .loaded(let preview)? = model.capabilities.hubPreview { return preview.skill.name }
        return "Skill"
    }

    @ViewBuilder
    private var content: some View {
        switch model.capabilities.hubPreview {
        case .none, .loading:
            ProgressView()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let message):
            ContentUnavailableView("Could Not Read the Skill", systemImage: "exclamationmark.triangle", description: Text(message))
        case .loaded(let preview):
            List {
                Section {
                    LabeledContent("Source", value: preview.skill.source)
                    LabeledContent("Trust", value: preview.skill.trustLevel)
                    if let repo = preview.skill.repo, !repo.isEmpty {
                        LabeledContent("Repository") {
                            Text(repo)
                                .font(AppFont.mono(.caption))
                                .textSelection(.enabled)
                        }
                    }
                    if !preview.files.isEmpty {
                        LabeledContent("Files", value: preview.files.joined(separator: ", "))
                    }
                    install(preview.skill)
                } footer: {
                    Group {
                        if !preview.skill.description.isEmpty {
                            Text(preview.skill.description)
                        }
                    }
                    .font(AppFont.footnote)
                }
                Section(titled: "SKILL.md") {
                    Text(preview.skillMd)
                        .font(AppFont.mono(.footnote))
                        .textSelection(.enabled)
                }
            }
        }
    }

    @ViewBuilder
    private func install(_ skill: HubSkill) -> some View {
        let context = model.capabilityActionContext
        switch model.hubRowState(skill) {
        case .installed:
            Label("Installed", systemImage: "checkmark.circle")
                .foregroundStyle(.green)
        case .installing:
            CapabilityLoadingRow(text: "Installing…")
            if let line = model.capabilities.hubActions[skill.identifier]?.lines.last, !line.isEmpty {
                Text(line)
                    .font(AppFont.mono(.footnote))
                    .foregroundStyle(.secondary)
            }
        case .available(let failure):
            Button("Install", systemImage: "square.and.arrow.down") {
                model.dispatchCapabilityAction(context) { await model.installHubSkill(skill.identifier) }
            }
            if let failure {
                Text(failure)
                    .font(AppFont.footnote)
                    .foregroundStyle(.red)
            }
        }
    }
}

// MARK: - Install Plugin… (`plugin-install-modal.tsx`)

/// A Git repository or a catalog entry, then a review of what it holds (inspected on the gateway),
/// then the install of its gateway (agent) half, bounded by the core's two minutes. Ported from the
/// Mac's `PluginInstallSheet`. It cannot be closed while the install runs: the answer would be lost.
struct CapabilityPluginInstallSheet: View {
    @Environment(HermesAppModel.self) private var model
    @State private var unreviewedPin: UnreviewedPin?

    private struct UnreviewedPin {
        let sheetID: UUID
        let pin: String
        let inspection: UUID?
    }

    private var sheet: PluginInstallSheetState? { model.capabilities.pluginInstall }

    var body: some View {
        NavigationStack {
            Form {
                if let sheet {
                    if let review = sheet.review {
                        reviewHeader(review)
                        probeStatus(review)
                        if let probe = review.probe, probe.ok, probe.agent {
                            includes(review, probe: probe)
                        }
                        options(review)
                        outcome(review)
                    } else {
                        source(sheet)
                    }
                }
            }
            .navigationTitle("Install Plugin")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.closePluginInstall() }
                        .disabled(sheet?.isInstalling == true)
                }
                ToolbarItem(placement: .confirmationAction) {
                    primaryButton
                }
            }
        }
        .presentationDetents([.large])
        .interactiveDismissDisabled(sheet?.isInstalling == true)
        .alert("Install unreviewed commit?", isPresented: Binding(get: { unreviewedPin != nil }, set: {
            if !$0 { unreviewedPin = nil }
        }), presenting: unreviewedPin) { target in
            Button("Install Unreviewed", role: .destructive) {
                Task {
                    guard let current = sheet, current.id == target.sheetID,
                          current.review?.pin == target.pin, current.review?.probeRequest == target.inspection else { return }
                    await model.runPluginInstall(withoutReviewedCommit: true)
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { target in
            Text("The gateway couldn’t verify the contents or warnings for commit \(target.pin).")
        }
    }

    @ViewBuilder
    private var primaryButton: some View {
        if let sheet {
            if let review = sheet.review {
                if review.installing || review.probing {
                    ProgressView()
                } else if (review.probe == nil || review.probe?.ok == false) && review.probeRetryable && !review.uncertain {
                    Button("Inspect") { Task { await model.probePluginInstall(sheetId: sheet.id) } }
                        .disabled(review.refValidationError != nil)
                } else {
                    Button("Install") {
                        Task {
                            guard model.capabilities.pluginInstall?.id == sheet.id,
                                  model.capabilities.pluginInstall?.review?.probeRequest == review.probeRequest else { return }
                            await model.runPluginInstall()
                        }
                    }
                        .disabled(!review.canInstall || review.needsLegacyConfirm)
                }
            } else if sheet.lookingUpCatalog {
                ProgressView()
            } else {
                Button("Review") { Task { await model.submitPluginInstallSource() } }
                    .disabled(sheet.sourceInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
    }

    // MARK: Step 1: the source

    @ViewBuilder
    private func source(_ sheet: PluginInstallSheetState) -> some View {
        let git = sheet.sourceKind == .git
        Section {
            Picker("Source", selection: sourceKind) {
                Text("Git Repository").tag(PluginInstallSheetState.SourceKind.git)
                Text("Catalog Entry").tag(PluginInstallSheetState.SourceKind.catalog)
            }
            .pickerStyle(.segmented)
            .disabled(sheet.lookingUpCatalog)
            TextField(git ? "https://github.com/owner/repo or owner/repo" : "Catalog entry name", text: sourceInput)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .keyboardType(git ? .URL : .default)
                .submitLabel(.continue)
                .disabled(sheet.lookingUpCatalog)
                .onSubmit { Task { await model.submitPluginInstallSource() } }
            if let error = sheet.sourceError {
                Text(error)
                    .font(AppFont.footnote)
                    .foregroundStyle(.red)
            }
        } footer: {
            Text("Only the gateway (agent) half is installed. A repository with only a Desktop UI plugin can’t be installed from this app.")
                .font(AppFont.footnote)
        }
    }

    // MARK: Step 2: the review

    @ViewBuilder
    private func reviewHeader(_ review: PluginInstallSheetState.Review) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 6) {
                Text(review.repo)
                    .font(AppFont.mono(.callout))
                    .textSelection(.enabled)
                HStack(spacing: 6) {
                    if let name = review.catalogName {
                        Pill(text: name, systemImage: "books.vertical", menu: false)
                    }
                    Pill(text: review.trustBadge.label, systemImage: Self.trustImage(review.trustBadge.tone),
                         tint: Self.trustColor(review.trustBadge.tone), menu: false)
                }
            }
            Button("Change Source", systemImage: "arrow.uturn.backward") { model.pluginInstallBack() }
                .disabled(review.probing || review.installing)
        }
    }

    @ViewBuilder
    private func probeStatus(_ review: PluginInstallSheetState.Review) -> some View {
        if review.probing {
            Section {
                CapabilityLoadingRow(text: "Inspecting the repository…")
            }
        } else if let error = review.probeError {
            Section {
                Text(error)
                    .foregroundStyle(.red)
            }
        }
    }

    @ViewBuilder
    private func includes(_ review: PluginInstallSheetState.Review, probe: PluginInspection) -> some View {
        Section {
            if review.sourceMoved {
                Text(Self.movedText(review))
                    .foregroundStyle(.red)
            }
            if probe.warnings.isEmpty {
                Text("Install only from sources you trust.")
            } else {
                ForEach(probe.warnings, id: \.self) { warning in
                    Label(warning, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange)
                }
            }
        }
        Section(titled: "This Package Includes") {
            VStack(alignment: .leading, spacing: 2) {
                Text(probe.agentName.map { "Agent plugin “\($0)”" } ?? "Agent plugin")
                Text("Installs into the \(review.profile) profile.")
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
            }
            if review.hasMixedDesktopHalf {
                VStack(alignment: .leading, spacing: 2) {
                    Text(probe.desktopName.map { "Desktop UI “\($0)”" } ?? "Desktop UI")
                    Text("Not installed: this app does not host Desktop UI plugins.")
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    @ViewBuilder
    private func options(_ review: PluginInstallSheetState.Review) -> some View {
        Section {
            if model.pluginInstallProfileOptions.count > 1 {
                Picker("Install for Profile", selection: profile) {
                    ForEach(model.pluginInstallProfileOptions, id: \.self) { name in
                        Text(name).tag(name)
                    }
                }
                .disabled(review.probing || review.installing)
            }
            if let commit = review.reviewedCommit {
                LabeledContent(review.catalogName != nil || review.pin != nil ? "Reviewed Pin" : "Latest Commit") {
                    Text(String(commit.prefix(12)))
                        .font(AppFont.mono(.callout))
                }
            }
            DisclosureGroup("Advanced", isExpanded: advancedExpanded) {
                if review.showForceOption {
                    Toggle("Force Reinstall", isOn: force)
                        .disabled(review.installing)
                }
                TextField("Pin to a commit (optional)", text: refSha)
                    .font(AppFont.mono(.callout))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .disabled(review.catalogName != nil || review.installing || review.uncertain)
                Text(review.refValidationError ?? "A full 40-character commit SHA. Leave it empty for the latest commit.")
                    .font(AppFont.footnote)
                    .foregroundStyle(review.refValidationError == nil ? Color.secondary : Color.red)
            }
        }
    }

    @ViewBuilder
    private func outcome(_ review: PluginInstallSheetState.Review) -> some View {
        if review.canInstallUnreviewedPin, let id = sheet?.id, let pin = review.pin {
            Section {
                Button("Install Unreviewed…", role: .destructive) {
                    unreviewedPin = UnreviewedPin(sheetID: id, pin: pin, inspection: review.probeRequest)
                }
            }
        } else if review.needsLegacyConfirm {
            Section {
                Text("This gateway can’t hold the install to the reviewed commit: if the repository changed since, the newer version installs instead.")
                    .foregroundStyle(.red)
                Button("Install Anyway") {
                    if let id = sheet?.id {
                        Task {
                            guard model.capabilities.pluginInstall?.id == id,
                                  model.capabilities.pluginInstall?.review?.probeRequest == review.probeRequest else { return }
                            await model.runPluginInstall(withoutReviewedCommit: true)
                        }
                    }
                }
                    .disabled(!review.canInstall)
            }
        }
        if let error = review.installError {
            Section {
                Text(error)
                    .foregroundStyle(.red)
            }
        }
        if review.installing {
            Section {
                CapabilityLoadingRow(text: "Installing on the gateway. This can take up to two minutes, and the sheet stays until it answers.")
            }
        }
    }

    private static func movedText(_ review: PluginInstallSheetState.Review) -> String {
        let commit = review.reviewedCommit.map { "commit \($0.prefix(12))" } ?? "the new version"
        return "The repository changed since you reviewed it. Review \(commit) before installing it."
    }

    private static func trustColor(_ tone: PluginInstallSheetState.Review.TrustTone) -> Color {
        switch tone {
        case .warning: .orange
        case .muted: .secondary
        case .success: .green
        }
    }

    private static func trustImage(_ tone: PluginInstallSheetState.Review.TrustTone) -> String {
        switch tone {
        case .warning: "exclamationmark.shield"
        case .muted: "person.2"
        case .success: "checkmark.seal"
        }
    }

    // MARK: Bindings into the model's sheet

    private var sourceKind: Binding<PluginInstallSheetState.SourceKind> {
        Binding(
            get: { model.capabilities.pluginInstall?.sourceKind ?? .git },
            set: { kind in
                model.capabilities.pluginInstall?.sourceKind = kind
                model.capabilities.pluginInstall?.sourceError = nil
            }
        )
    }

    private var sourceInput: Binding<String> {
        Binding(get: { model.capabilities.pluginInstall?.sourceInput ?? "" },
                set: { model.capabilities.pluginInstall?.sourceInput = $0 })
    }

    private var profile: Binding<String> {
        Binding(get: { model.capabilities.pluginInstall?.review?.profile ?? "" },
                set: { model.capabilities.pluginInstall?.review?.profile = $0 })
    }

    private var advancedExpanded: Binding<Bool> {
        Binding(get: { model.capabilities.pluginInstall?.review?.advancedExpanded ?? false },
                set: { model.capabilities.pluginInstall?.review?.advancedExpanded = $0 })
    }

    private var force: Binding<Bool> {
        Binding(get: { model.capabilities.pluginInstall?.review?.force ?? false },
                set: { model.capabilities.pluginInstall?.review?.force = $0 })
    }

    private var refSha: Binding<String> {
        Binding(get: { model.capabilities.pluginInstall?.review?.refSha ?? "" },
                set: { model.capabilities.pluginInstall?.review?.refSha = $0 })
    }
}

// MARK: - MCP server form (`McpServerDraft`)

/// Add an MCP server (an address, or a command and its arguments), or edit one (its name stays).
struct CapabilityMcpFormSheet: View {
    @Environment(HermesAppModel.self) private var model
    @State private var discardDraft = false

    private var busy: Bool { model.capabilities.busy.contains("mcp-form") }
    private var editing: Bool { model.capabilities.mcpForm?.editing == true }

    var body: some View {
        let context = model.capabilityActionContext
        NavigationStack {
            Form {
                if let form = model.capabilities.mcpForm {
                    Section {
                        TextField("Name", text: field(\.name))
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .disabled(form.editing)
                        Picker("Transport", selection: field(\.transport)) {
                            Text("Address").tag(McpServerForm.Transport.http)
                            Text("Command").tag(McpServerForm.Transport.stdio)
                        }
                        .pickerStyle(.segmented)
                        if form.transport == .http {
                            TextField("https://example.com/mcp", text: field(\.url))
                                .keyboardType(.URL)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                        } else {
                            TextField("Command, such as uvx", text: field(\.command))
                                .font(AppFont.mono(.body))
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                            ForEach(form.argumentRows) { row in
                                HStack {
                                    TextField("Argument", text: argument(for: row.id))
                                        .font(AppFont.mono(.body))
                                        .textInputAutocapitalization(.never)
                                        .autocorrectionDisabled()
                                    Button("Remove Argument", systemImage: "minus.circle", role: .destructive) {
                                        model.capabilities.mcpForm?.argumentRows.removeAll { $0.id == row.id }
                                    }
                                    .labelStyle(.iconOnly)
                                    .buttonStyle(.borderless)
                                }
                            }
                            Button("Add Argument", systemImage: "plus") {
                                model.capabilities.mcpForm?.argumentRows.append(McpServerForm.ArgumentRow(value: ""))
                            }
                        }
                    } footer: {
                        Group {
                            Text(form.transport == .http
                                 ? "The server’s address, reached from the gateway."
                                 : "Run on the gateway host. Enter each argument in its own field.")
                        }
                        .font(AppFont.footnote)
                    }
                    if let error = model.capabilities.mcpFormError {
                        Section {
                            Text(error)
                                .foregroundStyle(.red)
                        }
                    }
                }
            }
            .disabled(busy)
            .navigationTitle(editing ? "Edit Server" : "Add MCP Server")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        if model.capabilities.mcpFormIsDirty { discardDraft = true }
                        else { model.closeMcpForm() }
                    }
                    .disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if busy {
                        ProgressView()
                    } else {
                        Button(editing ? "Save" : "Add") {
                            model.dispatchCapabilityAction(context) { await model.saveMcpForm() }
                        }
                        .disabled(model.capabilities.mcpForm?.isComplete != true)
                    }
                }
            }
        }
        .interactiveDismissDisabled(busy || model.capabilities.mcpFormIsDirty)
        .alert("Discard changes?", isPresented: $discardDraft) {
            Button("Discard Changes", role: .destructive) {
                if let context, model.stillScoped(context.scope, context.generation) { model.closeMcpForm() }
            }
            Button("Keep Editing", role: .cancel) {}
        }
        .modifier(CapabilityPrivateSheet())
    }

    private func field<Value>(_ path: WritableKeyPath<McpServerForm, Value>) -> Binding<Value> {
        Binding(
            get: { (model.capabilities.mcpForm ?? McpServerForm())[keyPath: path] },
            set: { model.capabilities.mcpForm?[keyPath: path] = $0 }
        )
    }

    private func argument(for id: UUID) -> Binding<String> {
        Binding(
            get: {
                model.capabilities.mcpForm?.argumentRows.first { $0.id == id }?.value ?? ""
            },
            set: { value in
                if let index = model.capabilities.mcpForm?.argumentRows.firstIndex(where: { $0.id == id }) {
                    model.capabilities.mcpForm?.argumentRows[index].value = value
                }
            }
        )
    }
}

private struct CapabilityPrivateSheet: ViewModifier {
    @Environment(\.scenePhase) private var scenePhase

    func body(content: Content) -> some View {
        content
            .privacySensitive()
            .accessibilityHidden(scenePhase != .active)
            .overlay {
                if scenePhase != .active {
                    Color(uiColor: .systemBackground).ignoresSafeArea()
                }
            }
    }
}

// MARK: - Keys (`mcp.servers.set_api_key`)

/// An MCP server's API key, sent once to the gateway (which writes it to the profile's `.env`) and
/// kept nowhere here: the field is emptied when the sheet goes.
struct CapabilityMcpKeySheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let server: McpServer
    let context: CapabilityActionContext
    @State private var value = ""
    @State private var envVar = ""
    @State private var saving = false
    @State private var inlineError: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    SecureField("API key", text: $value)
                    TextField("Variable name (optional)", text: $envVar)
                        .font(AppFont.mono(.body))
                        .textInputAutocapitalization(.characters)
                        .autocorrectionDisabled()
                } footer: {
                    Text(footer)
                        .font(AppFont.footnote)
                }
                if let error = inlineError {
                    Section {
                        Text(error)
                            .foregroundStyle(.red)
                    }
                }
            }
            .disabled(saving)
            .navigationTitle("Key for “\(server.name)”")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if saving {
                        ProgressView()
                    } else {
                        Button("Save", action: save)
                            .disabled(value.isEmpty)
                    }
                }
            }
        }
        .interactiveDismissDisabled(saving)
        .modifier(CapabilityPrivateSheet())
        .onDisappear { value = "" }
    }

    private var footer: String {
        var text = "Saved in the profile’s .env on the gateway; this app does not keep it."
        if !server.envKeys.isEmpty { text += " The server reads \(server.envKeys.joined(separator: ", "))." }
        return text + " Without a variable name, the gateway names one for this server."
    }

    private func save() {
        guard model.stillScoped(context.scope, context.generation) else { dismiss(); return }
        guard model.isConnected(context.scope.gatewayId) else {
            inlineError = "The gateway is not connected. Reconnect and try again."
            return
        }
        saving = true
        inlineError = nil
        let name = envVar.trimmingCharacters(in: .whitespacesAndNewlines)
        let secret = value
        value = ""
        Task {
            guard model.stillScoped(context.scope, context.generation) else { dismiss(); return }
            guard model.isConnected(context.scope.gatewayId) else {
                saving = false
                inlineError = "The gateway disconnected. Reconnect and try again."
                return
            }
            let saved = await model.setMcpApiKey(server, envVar: name.isEmpty ? nil : name, value: secret)
            saving = false
            if saved {
                dismiss()
            } else {
                inlineError = model.capabilities.error ?? "Could not save the key."
            }
        }
    }
}

/// The keys a catalog server needs (`mcp-setup.tsx:207-219`), each stored under its own name; the
/// server is added, keyed and tested. The values go straight to the gateway.
struct CapabilityCatalogKeysSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let entry: McpCatalogEntry
    let context: CapabilityActionContext
    @State private var keys: [String: String] = [:]
    @State private var adding = false
    @State private var inlineError: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(entry.requires, id: \.self) { key in
                        SecureField(key, text: Binding(get: { keys[key] ?? "" }, set: { keys[key] = $0 }))
                    }
                } footer: {
                    Text("Each key is saved under its own name in the profile’s .env on the gateway; this app does not keep it. Leave one empty to set it later.")
                        .font(AppFont.footnote)
                }
                if let inlineError {
                    Section {
                        Text(inlineError).foregroundStyle(.red)
                    }
                }
            }
            .disabled(adding)
            .navigationTitle("Add \(entry.name)")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(adding)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if adding {
                        ProgressView()
                    } else {
                        Button("Add", action: add)
                    }
                }
            }
        }
        .interactiveDismissDisabled(adding)
        .modifier(CapabilityPrivateSheet())
        .onDisappear { keys = [:] }
    }

    private func add() {
        guard model.stillScoped(context.scope, context.generation) else { dismiss(); return }
        guard model.isConnected(context.scope.gatewayId) else {
            inlineError = "The gateway is not connected. Reconnect and try again."
            return
        }
        adding = true
        inlineError = nil
        let filled = keys
        keys = [:]
        Task {
            guard model.stillScoped(context.scope, context.generation) else { dismiss(); return }
            guard model.isConnected(context.scope.gatewayId) else {
                adding = false
                inlineError = "The gateway disconnected. Reconnect and try again."
                return
            }
            await model.addMcpCatalogEntry(entry, keys: filled)
            adding = false
            dismiss()
        }
    }
}
