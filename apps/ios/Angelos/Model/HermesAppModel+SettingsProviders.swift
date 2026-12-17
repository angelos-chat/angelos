import Foundation
import HermesCore
import Observation

/// Active browser-assisted OAuth session (`oauth.py`, `providers-settings.tsx`).
struct ActiveOAuthSession: Equatable, Sendable {
    var providerId: String
    var providerName: String
    var session: OAuthStartSession
    var status: String
    var errorMessage: String?
    var submittingCode = false
}

/// The Custom Endpoint form. `apiMode` takes only upstream's values: `""` (auto-detect),
/// `chat_completions`, `codex_responses`, `anthropic_messages` (`web_models.py:52-54`,
/// `custom-endpoints-settings.tsx:50-60`).
struct CustomEndpointDraft: Equatable, Sendable {
    var id = ""
    var name = ""
    var baseUrl = ""
    var model = ""
    var apiKey = ""
    var apiMode = ""
    var makeDefault = false

    init() {}

    init(editing ep: CustomEndpoint) {
        id = ep.id
        name = ep.name
        baseUrl = ep.baseUrl
        model = ep.model
        apiMode = ep.apiMode
        makeDefault = ep.isCurrent
    }

    var request: CustomEndpointUpsertRequest {
        CustomEndpointUpsertRequest(
            id: id.isEmpty ? nil : id,
            name: name,
            baseUrl: baseUrl,
            model: model,
            apiKey: apiKey.isEmpty ? nil : apiKey,
            apiMode: apiMode,
            contextLength: nil,
            discoverModels: true,
            makeDefault: makeDefault,
            models: [],
            modelDetails: []
        )
    }
}

/// Observable state for Providers & OAuth, Custom Endpoints, and Keys & Env.
/// Secrets in `revealedSecrets` and the drafts (endpoint key, PKCE code, env values) live only in
/// memory and are cleared on scope switch, pane leave and Settings close (`Owner Decision 3`).
struct SettingsProvidersState {
    var oauthProviders: LoadState<[OAuthProviderInfo]>?
    var customEndpoints: LoadState<[CustomEndpoint]>?
    var envEntries: LoadState<[EnvVarEntry]>?
    var nousHandoffJson: String?

    var activeOAuth: ActiveOAuthSession?
    var pendingOAuthDisconnect: OAuthProviderInfo?
    var pendingEndpointDelete: CustomEndpoint?
    var pendingEnvDelete: EnvVarEntry?

    var providerValidation: ProviderValidationOutcome?
    var endpointValidation: CustomEndpointValidationOutcome?
    var revealedSecrets: [String: String] = [:]
    var revealBusyKey: String?

    /// Providers pane drafts.
    var endpointDraft = CustomEndpointDraft()
    var pkceCode = ""
    /// Keys pane drafts: the row being edited and its new value, and the custom variable form.
    var editingEnvKey: String?
    var editingEnvValue = ""
    var customEnvKey = ""
    var customEnvValue = ""

    var busy = false
    var error: String?
    var notice: String?

    mutating func clearRevealedSecrets() {
        revealedSecrets.removeAll()
        revealBusyKey = nil
    }

    mutating func clearProviderDrafts() {
        endpointDraft = CustomEndpointDraft()
        pkceCode = ""
    }

    mutating func clearKeyDrafts() {
        editingEnvKey = nil
        editingEnvValue = ""
        customEnvKey = ""
        customEnvValue = ""
    }

    mutating func clearForScopeSwitch() {
        oauthProviders = nil
        customEndpoints = nil
        envEntries = nil
        nousHandoffJson = nil
        activeOAuth = nil
        pendingOAuthDisconnect = nil
        pendingEndpointDelete = nil
        pendingEnvDelete = nil
        providerValidation = nil
        endpointValidation = nil
        clearRevealedSecrets()
        clearProviderDrafts()
        clearKeyDrafts()
        busy = false
        error = nil
        notice = nil
    }
}

extension HermesAppModel {
    // MARK: Providers & OAuth

    func loadSettingsProviders(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let needLoad = force || settings.providers.oauthProviders == nil || settings.providers.customEndpoints == nil
        guard needLoad else { return }

        if settings.providers.oauthProviders?.value == nil { settings.providers.oauthProviders = .loading }
        if settings.providers.customEndpoints?.value == nil { settings.providers.customEndpoints = .loading }
        settings.providers.error = nil

        do {
            async let oauthReq = client.oauthProviders(gatewayId: scope.gatewayId, profile: scope.profile)
            async let endpointsReq = client.customEndpointsList(gatewayId: scope.gatewayId, profile: scope.profile)
            let (oauth, endpoints) = try await (oauthReq, endpointsReq)
            guard stillSettingsScoped(scope, generation) else { return }
            settings.providers.oauthProviders = .loaded(oauth)
            settings.providers.customEndpoints = .loaded(endpoints)

            if let handoff = try? await client.nousHandoff(gatewayId: scope.gatewayId, profile: scope.profile),
               stillSettingsScoped(scope, generation)
            {
                settings.providers.nousHandoffJson = handoff
            }
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            let msg = error.hermesMessage
            settings.providers.error = msg
            if settings.providers.oauthProviders?.value == nil { settings.providers.oauthProviders = .failed(msg) }
            if settings.providers.customEndpoints?.value == nil { settings.providers.customEndpoints = .failed(msg) }
        }
    }

    /// Start OAuth sign-in, opening validated browser URL externally (`Owner Decision 4`),
    /// and polling until completion or cancellation.
    func startOAuthSignIn(provider: OAuthProviderInfo, pollIntervalOverride: Duration? = nil) async {
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settingsTasks.oauthPollTask?.cancel()
        settings.providers.error = nil
        settings.providers.notice = nil
        settings.providers.busy = true
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            let session = try await client.oauthStart(
                gatewayId: scope.gatewayId,
                providerId: provider.id,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return }

            if let target = session.authUrl ?? session.verificationUrl {
                _ = openValidatedExternalUrl(target)
            }

            settings.providers.activeOAuth = ActiveOAuthSession(
                providerId: provider.id,
                providerName: provider.name,
                session: session,
                status: "pending"
            )

            let delay = pollIntervalOverride ?? .seconds(max(1, Int(session.pollInterval ?? 2)))
            settingsTasks.oauthPollTask = Task { @MainActor [weak self] in
                guard let self else { return }
                await self.pollOAuthLoop(
                    scope: scope,
                    generation: generation,
                    providerId: provider.id,
                    providerName: provider.name,
                    sessionId: session.sessionId,
                    interval: delay
                )
            }
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.providers.error = error.hermesMessage
        }
    }

    /// Poll until the session leaves `pending`: `approved` (the server has saved the credentials),
    /// or `denied`, `expired`, `error` (`oauth.py:97`, `onboarding.ts:1069-1090`).
    private func pollOAuthLoop(
        scope: ProfileScope,
        generation: Int,
        providerId: String,
        providerName: String,
        sessionId: String,
        interval: Duration
    ) async {
        for _ in 0..<180 {
            if Task.isCancelled || !stillSettingsScoped(scope, generation) { return }
            do {
                let poll = try await client.oauthPoll(
                    gatewayId: scope.gatewayId,
                    providerId: providerId,
                    sessionId: sessionId,
                    profile: scope.profile
                )
                // Stopped (the pane closed, another sign-in began) or the scope moved while the
                // poll was out: this answer is for nobody.
                guard !Task.isCancelled, stillSettingsScoped(scope, generation),
                      settings.providers.activeOAuth?.session.sessionId == sessionId
                else { return }
                if var active = settings.providers.activeOAuth, active.session.sessionId == sessionId {
                    active.status = poll.status
                    active.errorMessage = poll.errorMessage
                    settings.providers.activeOAuth = active
                }
                if poll.status == "approved" {
                    settings.providers.activeOAuth = nil
                    settings.providers.notice = "Signed in to \(providerName)."
                    await loadSettingsProviders(force: true)
                    return
                }
                if poll.status != "pending" {
                    if settings.providers.activeOAuth?.session.sessionId == sessionId {
                        settings.providers.activeOAuth = nil
                    }
                    let reason = poll.errorMessage.flatMap { $0.isEmpty ? nil : $0 } ?? poll.status
                    settings.providers.error = "Sign-in to \(providerName) did not finish: \(reason)"
                    return
                }
            } catch {
                guard !Task.isCancelled, stillSettingsScoped(scope, generation) else { return }
                // A failed poll ends this sign-in: leaving `activeOAuth` set would keep "Signing
                // In" up and every provider button disabled for good.
                if settings.providers.activeOAuth?.session.sessionId == sessionId {
                    settings.providers.activeOAuth = nil
                }
                settings.providers.error = error.hermesMessage
                return
            }
            try? await Task.sleep(for: interval)
        }
        // Out of attempts while still pending: give the buttons back.
        if !Task.isCancelled, stillSettingsScoped(scope, generation),
           settings.providers.activeOAuth?.session.sessionId == sessionId {
            settings.providers.activeOAuth = nil
            settings.providers.error = "Sign-in to \(providerName) timed out. Try again."
        }
    }

    /// Submit a pasted PKCE authorization code (`POST /api/providers/oauth/{id}/submit`).
    @discardableResult
    func submitOAuthCode(_ code: String) async -> Bool {
        guard let scope = settingsWriteScope(), let active = settings.providers.activeOAuth else { return false }
        let generation = settingsTasks.generation
        settings.providers.activeOAuth?.submittingCode = true
        settings.providers.error = nil
        do {
            let outcome = try await client.oauthSubmit(
                gatewayId: scope.gatewayId,
                providerId: active.providerId,
                sessionId: active.session.sessionId,
                code: code,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.activeOAuth?.submittingCode = false
            if outcome.ok {
                settingsTasks.oauthPollTask?.cancel()
                settings.providers.activeOAuth = nil
                settings.providers.notice = outcome.message ?? "Signed in to \(active.providerName)."
                await loadSettingsProviders(force: true)
                return true
            } else {
                settings.providers.activeOAuth?.errorMessage = outcome.error ?? "Invalid authorization code."
                settings.providers.error = outcome.error ?? "Invalid authorization code."
                return false
            }
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.activeOAuth?.submittingCode = false
            settings.providers.error = error.hermesMessage
            return false
        }
    }

    /// Cancel the sign-in on the gateway too, naming the session's profile: without it upstream
    /// answers 400 and the sign-in still completes if the user approves (`oauth.py:965-990`).
    func cancelActiveOAuth() async {
        settingsTasks.oauthPollTask?.cancel()
        settingsTasks.oauthPollTask = nil
        settings.providers.pkceCode = ""
        guard let scope = settingsWriteScope(), let active = settings.providers.activeOAuth else {
            settings.providers.activeOAuth = nil
            return
        }
        let generation = settingsTasks.generation
        settings.providers.activeOAuth = nil
        do {
            try await client.oauthCancel(
                gatewayId: scope.gatewayId,
                sessionId: active.session.sessionId,
                profile: scope.profile
            )
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.providers.error = "Couldn't cancel the sign-in to \(active.providerName): \(error.hermesMessage)"
        }
    }

    func requestDisconnectOAuth(_ provider: OAuthProviderInfo) {
        settings.providers.pendingOAuthDisconnect = provider
    }

    /// The dialog clears `pendingOAuthDisconnect` as it closes, before this runs, so it passes the
    /// provider in.
    @discardableResult
    func confirmDisconnectOAuth(_ confirmed: OAuthProviderInfo? = nil) async -> Bool {
        guard let target = confirmed ?? settings.providers.pendingOAuthDisconnect,
              let scope = settingsWriteScope()
        else { return false }
        settings.providers.pendingOAuthDisconnect = nil
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            try await client.oauthDisconnect(
                gatewayId: scope.gatewayId,
                providerId: target.id,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.notice = "Disconnected \(target.name)."
            await loadSettingsProviders(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.error = error.hermesMessage
            return false
        }
    }

    // MARK: Custom Endpoints

    /// Probe an endpoint. It carries the API key, so it never follows a scope switch.
    func validateCustomEndpoint(_ request: CustomEndpointUpsertRequest) async -> CustomEndpointValidationOutcome? {
        guard let scope = settingsWriteScope() else { return nil }
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            let result = try await client.customEndpointValidate(gatewayId: scope.gatewayId, request: request)
            guard stillSettingsScoped(scope, generation) else { return nil }
            settings.providers.endpointValidation = result
            return result
        } catch {
            guard stillSettingsScoped(scope, generation) else { return nil }
            settings.providers.error = error.hermesMessage
            return nil
        }
    }

    /// Load an endpoint into the form. The stored key is never sent back: a blank key keeps it.
    func editCustomEndpoint(_ endpoint: CustomEndpoint) {
        settings.providers.endpointDraft = CustomEndpointDraft(editing: endpoint)
    }

    /// Save the form. The key leaves the draft as it is submitted (`Owner Decision 3`); the rest of
    /// the form clears once the save lands.
    @discardableResult
    func saveCustomEndpointDraft() async -> Bool {
        let request = settings.providers.endpointDraft.request
        settings.providers.endpointDraft.apiKey = ""
        return await saveCustomEndpoint(request)
    }

    @discardableResult
    func saveCustomEndpoint(_ request: CustomEndpointUpsertRequest) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            let result = try await client.customEndpointUpsert(
                gatewayId: scope.gatewayId,
                request: request,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.customEndpoints = .loaded(result.endpoints)
            settings.providers.endpointDraft = CustomEndpointDraft()
            settings.providers.notice = "Saved endpoint '\(request.name)'."
            if request.makeDefault {
                await loadSettingsModels(force: true)
            }
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.error = error.hermesMessage
            return false
        }
    }

    @discardableResult
    func activateCustomEndpoint(id: String) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            let activated = try await client.customEndpointActivate(
                gatewayId: scope.gatewayId,
                endpointId: id,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.notice = "Activated \(activated.provider) (\(activated.model))."
            await loadSettingsProviders(force: true)
            await loadSettingsModels(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.error = error.hermesMessage
            return false
        }
    }

    func requestDeleteCustomEndpoint(_ endpoint: CustomEndpoint) {
        settings.providers.pendingEndpointDelete = endpoint
    }

    /// The dialog clears `pendingEndpointDelete` as it closes, before this runs, so it passes the
    /// endpoint in.
    @discardableResult
    func confirmDeleteCustomEndpoint(_ confirmed: CustomEndpoint? = nil) async -> Bool {
        guard let endpoint = confirmed ?? settings.providers.pendingEndpointDelete,
              let scope = settingsWriteScope()
        else { return false }
        settings.providers.pendingEndpointDelete = nil
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            let remaining = try await client.customEndpointDelete(
                gatewayId: scope.gatewayId,
                endpointId: endpoint.id,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.customEndpoints = .loaded(remaining)
            settings.providers.notice = "Removed custom endpoint '\(endpoint.name)'."
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.error = error.hermesMessage
            return false
        }
    }

    // MARK: Keys & Env

    func loadSettingsKeys(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let needLoad = force || settings.providers.envEntries == nil
        guard needLoad else { return }

        if settings.providers.envEntries?.value == nil { settings.providers.envEntries = .loading }
        settings.providers.error = nil
        do {
            let entries = try await client.envList(gatewayId: scope.gatewayId, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return }
            settings.providers.envEntries = .loaded(entries)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            let msg = error.hermesMessage
            settings.providers.error = msg
            if settings.providers.envEntries?.value == nil { settings.providers.envEntries = .failed(msg) }
        }
    }

    /// Probe a credential. It carries the secret, so it never follows a scope switch.
    func validateEnvCredential(key: String, value: String, apiKey: String? = nil) async -> ProviderValidationOutcome? {
        guard let scope = settingsWriteScope() else { return nil }
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            let result = try await client.providerValidate(
                gatewayId: scope.gatewayId,
                key: key,
                value: value,
                apiKey: apiKey
            )
            guard stillSettingsScoped(scope, generation) else { return nil }
            // The owner moved on to another key's row meanwhile: its check is not this one's.
            if settings.providers.editingEnvKey == nil || settings.providers.editingEnvKey == key {
                settings.providers.providerValidation = result
            }
            return result
        } catch {
            guard stillSettingsScoped(scope, generation) else { return nil }
            settings.providers.error = error.hermesMessage
            return nil
        }
    }

    @discardableResult
    func saveEnvVar(key: String, value: String, providerSetup: Bool = false) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            try await client.envSet(
                gatewayId: scope.gatewayId,
                key: key,
                value: value,
                providerSetup: providerSetup,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.revealedSecrets.removeValue(forKey: key)
            settings.providers.notice = "Saved \(key)."
            await loadSettingsKeys(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.error = error.hermesMessage
            return false
        }
    }

    func revealEnvSecret(key: String, acceptsResult: () -> Bool = { true }) async {
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settings.providers.revealBusyKey = key
        settings.providers.error = nil
        defer {
            if acceptsResult(), stillSettingsScoped(scope, generation), settings.providers.revealBusyKey == key {
                settings.providers.revealBusyKey = nil
            }
        }
        do {
            let secret = try await client.envReveal(
                gatewayId: scope.gatewayId,
                key: key,
                profile: scope.profile
            )
            guard acceptsResult(), stillSettingsScoped(scope, generation), settingsWriteScope() == scope else { return }
            settings.providers.revealedSecrets[key] = secret
        } catch {
            guard acceptsResult(), stillSettingsScoped(scope, generation) else { return }
            settings.providers.error = error.hermesMessage
        }
    }

    func hideEnvSecret(key: String) {
        settings.providers.revealedSecrets.removeValue(forKey: key)
    }

    func clearRevealedEnvSecrets() {
        settings.providers.clearRevealedSecrets()
    }

    func requestDeleteEnvVar(_ entry: EnvVarEntry) {
        settings.providers.pendingEnvDelete = entry
    }

    /// The dialog clears `pendingEnvDelete` as it closes, before this runs, so it passes the entry in.
    @discardableResult
    func confirmDeleteEnvVar(_ confirmed: EnvVarEntry? = nil) async -> Bool {
        guard let target = confirmed ?? settings.providers.pendingEnvDelete,
              let scope = settingsWriteScope()
        else { return false }
        settings.providers.pendingEnvDelete = nil
        let generation = settingsTasks.generation
        settings.providers.busy = true
        settings.providers.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.providers.busy = false
            }
        }
        do {
            try await client.envDelete(gatewayId: scope.gatewayId, key: target.key, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.revealedSecrets.removeValue(forKey: target.key)
            settings.providers.notice = "Removed \(target.key)."
            await loadSettingsKeys(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.providers.error = error.hermesMessage
            return false
        }
    }
}
