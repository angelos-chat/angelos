import HermesCore
import SwiftUI

// MARK: - Providers & OAuth

/// Settings ▸ Providers & OAuth (`providers-settings.tsx`, `custom-endpoints-settings.tsx`): the
/// accounts Hermes signs in to (a device code, or a code pasted back from the page), and the
/// OpenAI-compatible endpoints it can use. A sign-in another tool manages shows the command to run
/// on the gateway host instead of a Disconnect.
struct AdminProvidersView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var editingEndpoint = false
    @State private var manualDisconnect: ManualOAuthDisconnect?

    var body: some View {
        let providers = model.settings.providers
        List {
            AdminScopeSection()
            AdminBannerSection(error: providers.error, notice: providers.notice)
            if let active = providers.activeOAuth {
                AdminOAuthSessionSection(active: active)
            }
            Section {
                if let list = providers.oauthProviders?.value {
                    if list.isEmpty {
                        Text("This gateway offers no sign-ins.").foregroundStyle(.secondary)
                    }
                    ForEach(list, id: \.id) { provider in
                        AdminOAuthProviderRow(
                            provider: provider,
                            busy: providers.busy || providers.activeOAuth != nil
                        ) {
                            manualDisconnect = model.requestOAuthDisconnect(provider)
                        }
                    }
                } else {
                    AdminLoadRow(error: providers.oauthProviders?.error) {
                        Task { await model.loadSettingsProviders(force: true) }
                    }
                }
            } header: {
                Text("Accounts")
                    .font(AppFont.footnote)
            } footer: {
                Group {
                    if model.nousFreeTier == true {
                        Text("Nous Portal: a free-tier account.")
                    }
                }
                .font(AppFont.footnote)
            }
            Section {
                if let endpoints = providers.customEndpoints?.value {
                    if endpoints.isEmpty {
                        Text("No custom endpoints.").foregroundStyle(.secondary)
                    }
                    ForEach(endpoints, id: \.id) { endpoint in
                        Button {
                            model.beginEditingCustomEndpoint(endpoint)
                            editingEndpoint = true
                        } label: {
                            AdminEndpointRow(endpoint: endpoint)
                        }
                        .tint(.primary)
                        .swipeActions(edge: .trailing) {
                            Button("Delete", systemImage: "trash", role: .destructive) {
                                model.requestDeleteCustomEndpoint(endpoint)
                            }
                        }
                        .swipeActions(edge: .leading) {
                            if !endpoint.isCurrent {
                                Button("Use", systemImage: "checkmark.circle") {
                                    Task { await model.activateCustomEndpoint(id: endpoint.id) }
                                }
                                .tint(.green)
                            }
                        }
                        .contextMenu {
                            if !endpoint.isCurrent {
                                Button("Make Current", systemImage: "checkmark.circle") {
                                    Task { await model.activateCustomEndpoint(id: endpoint.id) }
                                }
                            }
                            Button("Edit", systemImage: "pencil") {
                                model.beginEditingCustomEndpoint(endpoint)
                                editingEndpoint = true
                            }
                            Button("Delete…", systemImage: "trash", role: .destructive) {
                                model.requestDeleteCustomEndpoint(endpoint)
                            }
                        }
                        .disabled(providers.busy)
                    }
                    Button("Add Endpoint", systemImage: "plus") {
                        model.beginNewCustomEndpoint()
                        editingEndpoint = true
                    }
                } else {
                    AdminLoadRow(error: providers.customEndpoints?.error) {
                        Task { await model.loadSettingsProviders(force: true) }
                    }
                }
            } header: {
                Text("Custom Endpoints")
                    .font(AppFont.footnote)
            } footer: {
                Text("An OpenAI-compatible server (vLLM, Ollama, LM Studio…). Swipe right to make one current, left to delete it.")
                    .font(AppFont.footnote)
            }
        }
        .navigationTitle("Providers & OAuth")
        .refreshable { await model.loadSettingsProviders(force: true) }
        .adminPane(.providers) { await model.loadSettingsProviders() }
        .sheet(isPresented: $editingEndpoint, onDismiss: { model.cancelEndpointDraft() }) {
            AdminEndpointEditor()
        }
        .adminConfirm(
            providers.pendingOAuthDisconnect,
            title: { "Disconnect \($0.name)?" },
            message: { "Hermes forgets its sign-in to \($0.name) on this profile." },
            confirm: "Disconnect",
            dismiss: { model.settings.providers.pendingOAuthDisconnect = nil },
            action: { provider in await model.confirmDisconnectOAuth(provider) }
        )
        .adminConfirm(
            providers.pendingEndpointDelete,
            title: { "Delete “\($0.name)”?" },
            message: { _ in "The endpoint and its saved key go from this profile." },
            confirm: "Delete Endpoint",
            dismiss: { model.settings.providers.pendingEndpointDelete = nil },
            action: { endpoint in await model.confirmDeleteCustomEndpoint(endpoint) }
        )
        .alert(
            "Disconnect \(manualDisconnect?.providerName ?? "")",
            isPresented: Binding(get: { manualDisconnect != nil }, set: { if !$0 { manualDisconnect = nil } }),
            presenting: manualDisconnect
        ) { manual in
            if let command = manual.command {
                Button("Copy Command") { AdminClipboard.copy(command) }
            }
            Button("Done", role: .cancel) {}
        } message: { manual in
            Text(Self.manualMessage(manual))
        }
    }

    private static func manualMessage(_ manual: ManualOAuthDisconnect) -> String {
        var text = "Another tool manages this sign-in, so the app can't remove it."
        if let command = manual.command {
            text += " Run this on the gateway's host:\n\n\(command)"
        }
        if let hint = manual.hint {
            text += "\n\n\(hint)"
        }
        return text
    }
}

/// A sign-in under way: its code (a device code to type on the page), the page again, the code to
/// paste back (PKCE), and Stop Waiting, which cancels it on the gateway too.
private struct AdminOAuthSessionSection: View {
    @Environment(HermesAppModel.self) private var model
    let active: ActiveOAuthSession

    var body: some View {
        @Bindable var model = model
        Section {
            Label("Waiting for \(active.providerName) (\(active.status))", systemImage: "hourglass")
            if let code = active.session.userCode, !code.isEmpty {
                LabeledContent("Code") {
                    AdminCodeText(text: code, secret: true)
                }
                AdminCopyButton(title: "Copy Code", text: code, secret: true)
            }
            if active.session.authUrl != nil || active.session.verificationUrl != nil {
                Button("Open Sign-In Page", systemImage: "safari") {
                    model.reopenOAuthBrowser()
                }
            }
            if active.session.flow == "pkce" {
                AdminSecretField(title: "Authorization code", text: $model.settings.providers.pkceCode, prompt: "Paste the code from the page")
                    .disabled(active.submittingCode)
                    .onSubmit { Task { await model.submitPkceCode() } }
                Button(active.submittingCode ? "Sending…" : "Submit Code", systemImage: "arrow.up.circle") {
                    Task { await model.submitPkceCode() }
                }
                .disabled(active.submittingCode
                    || model.settings.providers.pkceCode.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            if let message = active.errorMessage, !message.isEmpty {
                Text(message).foregroundStyle(.red)
            }
            Button("Stop Waiting", systemImage: "xmark.circle", role: .destructive) {
                Task { await model.cancelActiveOAuth() }
            }
        } header: {
            Text("Signing In")
                .font(AppFont.footnote)
        } footer: {
            Group {
                Text(active.session.flow == "pkce"
                    ? "Sign in on the page, copy the code it shows, then paste it here."
                    : "Enter the code on the page if it asks. This finishes by itself once you approve.")
            }
            .font(AppFont.footnote)
        }
    }
}

/// One account: whether Hermes is signed in, and Sign In or Disconnect.
private struct AdminOAuthProviderRow: View {
    @Environment(HermesAppModel.self) private var model
    let provider: OAuthProviderInfo
    let busy: Bool
    let disconnect: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 3) {
                Text(provider.name)
                Text(status)
                    .font(AppFont.footnote)
                    .foregroundStyle(provider.status.loggedIn ? Color.green : Color.secondary)
                if let preview = provider.status.tokenPreview, !preview.isEmpty {
                    Text(verbatim: preview)
                        .font(AppFont.mono(.caption))
                        .foregroundStyle(.secondary)
                }
                if provider.flow == "external", !provider.cliCommand.isEmpty {
                    Text("Managed by its own command: \(provider.cliCommand)")
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                } else if !provider.disconnectable, let hint = provider.disconnectHint, !hint.isEmpty {
                    Text(hint).font(AppFont.caption).foregroundStyle(.secondary)
                }
                if let error = provider.status.error, !error.isEmpty {
                    Text(error).font(AppFont.caption).foregroundStyle(.red)
                }
            }
            Spacer(minLength: 8)
            switch provider.adminAction {
            case .signIn:
                Button("Sign In") { Task { await model.startOAuthSignIn(provider: provider) } }
                    .buttonStyle(.borderless)
                    .disabled(busy)
            case .disconnect:
                Button("Disconnect…", role: .destructive, action: disconnect)
                    .buttonStyle(.borderless)
                    .disabled(busy)
            case .external:
                EmptyView()
            }
        }
        .contextMenu {
            if let docs = provider.docsUrl {
                Button("Documentation", systemImage: "book") { model.openValidatedExternalUrl(docs) }
            }
        }
    }

    private var status: String {
        guard provider.status.loggedIn else { return "Not signed in" }
        var parts = ["Signed in"]
        if let source = provider.status.sourceLabel ?? provider.status.source, !source.isEmpty { parts.append(source) }
        if let tier = provider.status.accountTier, !tier.isEmpty { parts.append(tier) }
        return parts.joined(separator: " · ")
    }
}

private struct AdminEndpointRow: View {
    let endpoint: CustomEndpoint

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Text(endpoint.name)
                if endpoint.isCurrent {
                    Text("Current")
                        .font(AppFont.ui(.caption2, .semibold))
                        .foregroundStyle(AppTheme.accent)
                }
            }
            Text(verbatim: endpoint.model.isEmpty ? endpoint.baseUrl : "\(endpoint.baseUrl) · \(endpoint.model)")
                .font(AppFont.footnote)
                .foregroundStyle(.secondary)
                .lineLimit(2)
            if let preview = endpoint.apiKeyPreview, !preview.isEmpty {
                Text(verbatim: "Key \(preview)")
                    .font(AppFont.mono(.caption))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Add or edit a custom endpoint. A blank key keeps the saved one; the key leaves the draft as it
/// is sent.
private struct AdminEndpointEditor: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var model = model
        let providers = model.settings.providers
        let draft = providers.endpointDraft
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $model.settings.providers.endpointDraft.name, prompt: Text("Local vLLM"))
                    TextField("Address", text: $model.settings.providers.endpointDraft.baseUrl, prompt: Text("http://host:8000/v1"))
                        .keyboardType(.URL)
                        .adminPlainEntry()
                    TextField("Model", text: $model.settings.providers.endpointDraft.model, prompt: Text("Model name"))
                        .adminPlainEntry()
                    AdminSecretField(
                        title: "API key",
                        text: $model.settings.providers.endpointDraft.apiKey,
                        prompt: draft.id.isEmpty ? "API key (optional)" : "Leave blank to keep the saved key"
                    )
                    Picker("API mode", selection: $model.settings.providers.endpointDraft.apiMode) {
                        ForEach(AdminChoices.endpointApiModes, id: \.value) { mode in
                            Text(mode.label).tag(mode.value)
                        }
                    }
                    Toggle("Make it current", isOn: $model.settings.providers.endpointDraft.makeDefault)
                }
                Section {
                    Button(providers.busy ? "Checking…" : "Test Endpoint", systemImage: "antenna.radiowaves.left.and.right") {
                        Task { await model.validateCustomEndpoint(model.settings.providers.endpointDraft.request) }
                    }
                    .disabled(!draft.canSubmit || providers.busy)
                    if let probe = providers.endpointValidation {
                        Label(probe.message, systemImage: probe.ok ? "checkmark.circle" : "xmark.circle")
                            .foregroundStyle(probe.ok ? Color.green : Color.red)
                        if probe.ok, !probe.models.isEmpty {
                            Text(probe.models.prefix(8).joined(separator: ", "))
                                .font(AppFont.footnote)
                                .foregroundStyle(.secondary)
                        }
                    }
                } footer: {
                    Text("Testing sends the key to this gateway, which tries the endpoint.")
                        .font(AppFont.footnote)
                }
                if let error = providers.error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle(draft.id.isEmpty ? "Add Endpoint" : "Edit Endpoint")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        Task {
                            if await model.saveCustomEndpointDraft() { dismiss() }
                        }
                    }
                    .disabled(!draft.canSubmit || providers.busy)
                }
            }
        }
        .modifier(AdminPrivacyCovered())
    }
}

// MARK: - API Keys & Env

/// Settings ▸ API Keys & Env (`keys-settings.tsx`): the profile's `.env` on the gateway. Values
/// show masked; Reveal shows one for 30 seconds (and never while the app is away); Change takes a
/// new value, Verify checks it with the provider, Remove asks first.
struct AdminKeysView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var search = ""

    var body: some View {
        @Bindable var model = model
        let providers = model.settings.providers
        List {
            AdminScopeSection()
            AdminBannerSection(error: providers.error, notice: providers.notice)
            if let entries = providers.envEntries?.value {
                let shown = filtered(entries)
                ForEach(AdminEnvGroup.groups(shown)) { group in
                    Section(titled: group.title) {
                        ForEach(group.entries, id: \.key) { entry in
                            AdminEnvRow(entry: entry)
                        }
                    }
                }
                if shown.isEmpty {
                    Section {
                        Text(search.isEmpty ? "This profile has no keys yet." : "No keys match.")
                            .foregroundStyle(.secondary)
                    }
                }
            } else {
                Section {
                    AdminLoadRow(error: providers.envEntries?.error) {
                        Task { await model.loadSettingsKeys(force: true) }
                    }
                }
            }
            Section {
                TextField("Name", text: $model.settings.providers.customEnvKey, prompt: Text("KEY_NAME"))
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                AdminSecretField(title: "Value", text: $model.settings.providers.customEnvValue, prompt: "Value")
                Button("Save Variable", systemImage: "plus.circle") {
                    Task { await model.submitCustomEnv() }
                }
                .disabled(providers.busy
                    || providers.customEnvKey.trimmingCharacters(in: .whitespaces).isEmpty
                    || providers.customEnvValue.isEmpty)
            } header: {
                Text("Add a Variable")
                    .font(AppFont.footnote)
            } footer: {
                Text("Saved in the profile's .env on the gateway. The value leaves this device's memory as it is sent.")
                    .font(AppFont.footnote)
            }
        }
        .navigationTitle("API Keys & Env")
        .searchable(text: $search, prompt: "Search keys")
        .scrollDismissesKeyboard(.interactively)
        .refreshable { await model.loadSettingsKeys(force: true) }
        .adminPane(.keys) { await model.loadSettingsKeys() }
        .adminConfirm(
            providers.pendingEnvDelete,
            title: { "Remove \($0.key)?" },
            message: { _ in "It goes from this profile's .env file on the gateway." },
            confirm: "Remove",
            dismiss: { model.settings.providers.pendingEnvDelete = nil },
            action: { entry in await model.confirmDeleteEnvVar(entry) }
        )
    }

    private func filtered(_ entries: [EnvVarEntry]) -> [EnvVarEntry] {
        let query = search.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return entries }
        return entries.filter {
            $0.key.localizedCaseInsensitiveContains(query)
                || $0.description.localizedCaseInsensitiveContains(query)
                || $0.providerLabel.localizedCaseInsensitiveContains(query)
        }
    }
}

/// The keys under a heading: a provider's, a tool's or service's, the advanced ones.
private struct AdminEnvGroup: Identifiable {
    let title: String
    let entries: [EnvVarEntry]

    var id: String { title }

    /// The non-empty groups, in that order.
    static func groups(_ entries: [EnvVarEntry]) -> [AdminEnvGroup] {
        [
            AdminEnvGroup(title: "Provider Keys", entries: entries.filter { $0.category == "llm_provider" && !$0.advanced }),
            AdminEnvGroup(title: "Tools and Services", entries: entries.filter { $0.category != "llm_provider" && !$0.advanced }),
            AdminEnvGroup(title: "Advanced", entries: entries.filter { $0.advanced }),
        ]
        .filter { !$0.entries.isEmpty }
    }
}

/// One key: its name and state, its masked (or revealed) value, and its actions; Change opens a
/// field for a new value in place.
private struct AdminEnvRow: View {
    @Environment(HermesAppModel.self) private var model
    let entry: EnvVarEntry

    var body: some View {
        @Bindable var model = model
        let providers = model.settings.providers
        let editing = providers.editingEnvKey == entry.key
        let revealed = providers.revealedSecrets[entry.key]
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline) {
                Text(verbatim: entry.key)
                    .font(AppFont.mono(.callout, .medium))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                Text(entry.isSet ? "Set" : "Not set")
                    .font(AppFont.caption)
                    .foregroundStyle(entry.isSet ? Color.green : Color.secondary)
            }
            if !entry.description.isEmpty {
                Text(entry.description)
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
            }
            if entry.channelManaged {
                Text("Set by Messaging")
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
            }
            if let revealed {
                AdminCodeText(text: revealed, secret: true)
            } else if let masked = entry.redactedValue, !masked.isEmpty {
                Text(verbatim: masked)
                    .font(AppFont.mono(.caption))
                    .foregroundStyle(.secondary)
            }
            HStack(spacing: 18) {
                if revealed != nil {
                    Button("Hide") { model.hideRevealedEnvSecret(key: entry.key) }
                    Button("Copy") { if let revealed { AdminClipboard.copySecret(revealed) } }
                } else if entry.isSet {
                    Button(providers.revealBusyKey == entry.key ? "Revealing…" : "Reveal") {
                        Task { await model.revealEnvSecretForAWhile(key: entry.key) }
                    }
                    .disabled(providers.revealBusyKey != nil)
                }
                Button(editing ? "Close" : (entry.isSet ? "Change" : "Set")) {
                    model.toggleEditingEnv(entry.key)
                }
                if entry.isSet && !entry.channelManaged {
                    Button("Remove…", role: .destructive) { model.requestDeleteEnvVar(entry) }
                        .disabled(providers.busy)
                }
            }
            .buttonStyle(.borderless)
            .font(AppFont.callout)
            if editing {
                Group {
                    if entry.isPassword {
                        AdminSecretField(title: entry.key, text: $model.settings.providers.editingEnvValue, prompt: "New value")
                    } else {
                        TextField(entry.key, text: $model.settings.providers.editingEnvValue, prompt: Text("New value"))
                            .adminPlainEntry()
                    }
                }
                .textFieldStyle(.roundedBorder)
                if let check = providers.providerValidation {
                    Label(check.message, systemImage: check.ok ? "checkmark.circle" : "xmark.circle")
                        .font(AppFont.footnote)
                        .foregroundStyle(check.ok ? Color.green : Color.red)
                }
                HStack(spacing: 18) {
                    if entry.category == "llm_provider" {
                        Button("Verify") { Task { await model.validateEditingEnv(key: entry.key) } }
                            .disabled(providers.editingEnvValue.isEmpty || providers.busy)
                    }
                    Button("Save") { Task { await model.submitEditingEnv(entry) } }
                        .disabled(providers.editingEnvValue.isEmpty || providers.busy)
                    Button("Cancel") { model.cancelEditingEnv() }
                }
                .buttonStyle(.borderless)
                .font(AppFont.callout)
            }
        }
        .padding(.vertical, 2)
        .contextMenu {
            if let url = entry.url {
                Button("Get a Key", systemImage: "safari") { model.openValidatedExternalUrl(url) }
            }
        }
    }
}
