import Foundation
import HermesCore
import Observation

/// Target accepted by `POST /api/memory/reset` (`ops.py:535`).
enum MemoryResetTarget: String, CaseIterable, Identifiable, Sendable {
    case memory
    case user
    case all

    var id: String { rawValue }

    var label: String {
        switch self {
        case .memory: "MEMORY.md"
        case .user: "USER.md"
        case .all: "Both MEMORY.md & USER.md"
        }
    }

    var warningDescription: String {
        switch self {
        case .memory: "Permanently deletes built-in MEMORY.md on the gateway for this profile."
        case .user: "Permanently deletes built-in USER.md on the gateway for this profile."
        case .all: "Permanently deletes both built-in MEMORY.md and USER.md on the gateway for this profile."
        }
    }
}

/// Editable sheet draft for creating or updating a delegation model route (`model-route-dialog.tsx`).
/// `newApiKey` is strictly write-only in memory and cleared immediately on save, cancel, or scope change.
struct DelegationModelRouteDraft: Equatable, Sendable {
    var isNew: Bool
    var originalName: String?
    var name: String = ""
    var description: String = ""
    var provider: String = ""
    var model: String = ""
    var baseUrl: String = ""
    var apiMode: String = ""
    var reasoningEffort: String = ""
    var serviceTier: String = ""
    var daybreak: Bool = false
    var apiKeyPreview: String?
    var newApiKey: String = ""
    var preservedExtraJson: String?

    var hasBaseUrl: Bool {
        !baseUrl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    static func newEmpty() -> DelegationModelRouteDraft {
        DelegationModelRouteDraft(isNew: true)
    }

    static func from(_ route: DelegationModelRoute) -> DelegationModelRouteDraft {
        DelegationModelRouteDraft(
            isNew: false,
            originalName: route.name,
            name: route.name,
            description: route.description,
            provider: route.provider,
            model: route.model,
            baseUrl: route.baseUrl ?? "",
            apiMode: route.apiMode ?? "",
            reasoningEffort: route.reasoningEffort ?? "",
            serviceTier: route.serviceTier ?? "",
            daybreak: route.daybreak ?? false,
            apiKeyPreview: route.apiKeyPreview,
            newApiKey: "",
            preservedExtraJson: route.preservedExtraJson
        )
    }

    func validate(otherNames: [String]) -> DelegationRouteValidation {
        validateDelegationModelRoute(
            name: name,
            description: description,
            provider: provider,
            model: model,
            hasBaseUrl: hasBaseUrl,
            otherNames: otherNames
        )
    }

    func toModelRoute() -> DelegationModelRoute {
        let trimmedBase = baseUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedMode = apiMode.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedEffort = reasoningEffort.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTier = serviceTier.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedNewKey = newApiKey.trimmingCharacters(in: .whitespacesAndNewlines)

        return DelegationModelRoute(
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            originalName: isNew ? nil : originalName,
            description: description.trimmingCharacters(in: .whitespacesAndNewlines),
            provider: provider.trimmingCharacters(in: .whitespacesAndNewlines),
            model: model.trimmingCharacters(in: .whitespacesAndNewlines),
            baseUrl: trimmedBase.isEmpty ? nil : trimmedBase,
            apiMode: trimmedMode.isEmpty ? nil : trimmedMode,
            reasoningEffort: trimmedEffort.isEmpty ? nil : trimmedEffort,
            serviceTier: trimmedTier.isEmpty ? nil : trimmedTier,
            daybreak: daybreak ? true : nil,
            apiKeyPreview: apiKeyPreview,
            newApiKey: trimmedNewKey.isEmpty ? nil : trimmedNewKey,
            preservedExtraJson: preservedExtraJson
        )
    }

    mutating func clearSecretInput() {
        newApiKey = ""
    }
}

/// Observable state for Settings -> Memory & Curator (`memory-layers.tsx`, `connect.tsx`,
/// `provider-config-panel.tsx`). Secret field inputs live strictly in transient memory.
struct SettingsMemoryState {
    var status: LoadState<MemoryStatus>?
    var curator: LoadState<CuratorStatus>?
    var selectedConfigProvider: String?
    var providerConfig: LoadState<MemoryProviderConfig>?
    var providerNonSecretDrafts: [String: String] = [:]
    /// Write-only secret replacements typed by the user; cleared on save, close, pane change, or scope switch.
    var providerSecretDrafts: [String: String] = [:]
    /// Cached per-provider OAuth status. Explicit `nil` value means provider returned 404 (OAuth unsupported).
    var providerOAuth: [String: MemoryProviderOAuthStatus?] = [:]
    var activeOAuthProvider: String?

    var pendingResetTarget: MemoryResetTarget?

    var busy = false
    var savingConfig = false
    var curatorBusy = false
    var oauthBusy = false
    var error: String?
    var notice: String?

    /// The gateway makes a provider active whenever its config is saved (`memory_providers.py:300-305`),
    /// so saving one that isn't active also activates it; the Save button says so.
    var saveActivatesProvider: Bool {
        guard let name = providerConfig?.value?.name, let active = status?.value?.active else { return false }
        return name != active
    }

    /// Non-secret drafts that differ from the loaded values.
    func editedNonSecretDrafts() -> [String: String] {
        guard let config = providerConfig?.value else { return [:] }
        var edits: [String: String] = [:]
        for field in config.fields where field.kind != "secret" {
            if let draft = providerNonSecretDrafts[field.key], draft != field.value {
                edits[field.key] = draft
            }
        }
        return edits
    }

    /// Only the fields the user changed, so defaults stay unpinned and values set elsewhere
    /// survive (`provider-config-modal.tsx:78`); a blank secret keeps the stored one.
    func editedProviderValues() -> [MemoryProviderConfigValue] {
        guard let config = providerConfig?.value else { return [] }
        let edits = editedNonSecretDrafts()
        var values: [MemoryProviderConfigValue] = []
        for field in config.fields {
            if field.kind == "secret" {
                let raw = providerSecretDrafts[field.key] ?? ""
                if !raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    values.append(MemoryProviderConfigValue(key: field.key, value: raw))
                }
            } else if let edit = edits[field.key] {
                values.append(MemoryProviderConfigValue(key: field.key, value: edit))
            }
        }
        return values
    }

    mutating func clearSecretDrafts() {
        providerSecretDrafts.removeAll()
    }

    mutating func clearForScopeSwitch() {
        status = nil
        curator = nil
        selectedConfigProvider = nil
        providerConfig = nil
        providerNonSecretDrafts.removeAll()
        clearSecretDrafts()
        providerOAuth.removeAll()
        activeOAuthProvider = nil
        pendingResetTarget = nil
        busy = false
        savingConfig = false
        curatorBusy = false
        oauthBusy = false
        error = nil
        notice = nil
    }
}

/// Observable state for Settings -> Delegation Routing (`routes.ts`, `model-routes.tsx`, `profile-routes.tsx`).
struct SettingsDelegationState {
    var routing: LoadState<DelegationRoutingState>?
    var liveStatus: LoadState<DelegationLiveStatus>?

    var editingRoute: DelegationModelRouteDraft?
    var profileRoutesDraft: [DelegationProfileRoute] = []
    var profileDefaultDraft: String?
    var profileRoutesDirty = false

    var pendingDeleteModelRouteName: String?
    var pendingDeleteProfileRouteName: String?

    var busy = false
    var savingRoutes = false
    var error: String?
    var notice: String?

    mutating func clearForScopeSwitch() {
        routing = nil
        liveStatus = nil
        editingRoute?.clearSecretInput()
        editingRoute = nil
        profileRoutesDraft.removeAll()
        profileDefaultDraft = nil
        profileRoutesDirty = false
        pendingDeleteModelRouteName = nil
        pendingDeleteProfileRouteName = nil
        busy = false
        savingRoutes = false
        error = nil
        notice = nil
    }
}

extension HermesAppModel {
    // MARK: - Memory & Curator

    func loadSettingsMemory(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let needLoad = force || settings.memory.status == nil || settings.memory.curator == nil
        guard needLoad else { return }

        if settings.memory.status?.value == nil { settings.memory.status = .loading }
        if settings.memory.curator?.value == nil { settings.memory.curator = .loading }
        settings.memory.error = nil

        async let memoryReq: Result<MemoryStatus, Error> = {
            do {
                return .success(try await client.memoryStatus(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()
        async let curatorReq: Result<CuratorStatus, Error> = {
            do {
                return .success(try await client.curatorStatus(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()

        let (memResult, curatorResult) = await (memoryReq, curatorReq)
        guard stillSettingsScoped(scope, generation) else { return }

        switch memResult {
        case .success(let mem):
            settings.memory.status = .loaded(mem)
            let active = mem.active
            if isExternalMemoryProvider(provider: active),
               settings.memory.selectedConfigProvider == nil || force
            {
                let targetProvider = settings.memory.selectedConfigProvider ?? active
                if mem.providers.contains(where: { $0.name == targetProvider }) {
                    await openMemoryProviderConfig(name: targetProvider, clearNotice: false)
                }
            }
        case .failure(let err):
            let msg = err.hermesMessage
            settings.memory.status = .failed(msg)
            settings.memory.error = msg
        }

        switch curatorResult {
        case .success(let cur):
            settings.memory.curator = .loaded(cur)
        case .failure(let err):
            settings.memory.curator = .failed(err.hermesMessage)
        }
    }

    /// Select an active external memory provider or `""` for built-in files only (`PUT /api/memory/provider`).
    @discardableResult
    func selectMemoryProvider(_ provider: String) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.memory.busy = true
        settings.memory.error = nil
        settings.memory.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.memory.busy = false
            }
        }

        do {
            let active = try await client.memorySetProvider(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                provider: provider
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            let label = active.isEmpty ? "built-in memory" : active
            settings.memory.notice = "Active memory provider set to \(label)."
            // An open provider panel stays open with its edits; with none open, the reload opens the active one.
            await loadSettingsMemory(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.memory.error = error.hermesMessage
            return false
        }
    }

    /// Prompt for destructive confirmation before deleting built-in `MEMORY.md` / `USER.md` (`Owner Decision 2`).
    func requestMemoryReset(_ target: MemoryResetTarget) {
        settings.memory.pendingResetTarget = target
    }

    /// The dialog's binding clears `pendingResetTarget` as it closes, before this runs, so the
    /// target travels with the call.
    func confirmMemoryReset(_ confirmed: MemoryResetTarget? = nil) async {
        guard let target = confirmed ?? settings.memory.pendingResetTarget else { return }
        settings.memory.pendingResetTarget = nil
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settings.memory.busy = true
        settings.memory.error = nil
        settings.memory.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.memory.busy = false
            }
        }

        do {
            let validTarget = try validateMemoryResetTarget(target: target.rawValue)
            let outcome = try await client.memoryReset(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                target: validTarget
            )
            guard stillSettingsScoped(scope, generation) else { return }
            if outcome.deleted.isEmpty {
                settings.memory.notice = "No built-in files existed for reset target \(target.label)."
            } else {
                settings.memory.notice = "Deleted \(outcome.deleted.joined(separator: ", "))."
            }
            await loadSettingsMemory(force: true)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.memory.error = error.hermesMessage
        }
    }

    func setCuratorPaused(_ paused: Bool) async {
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settings.memory.curatorBusy = true
        settings.memory.error = nil
        settings.memory.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.memory.curatorBusy = false
            }
        }

        do {
            let newPaused = try await client.curatorSetPaused(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                paused: paused
            )
            guard stillSettingsScoped(scope, generation) else { return }
            if var current = settings.memory.curator?.value {
                current.paused = newPaused
                settings.memory.curator = .loaded(current)
            }
            settings.memory.notice = newPaused ? "Memory curator paused." : "Memory curator resumed."
            await loadSettingsMemory(force: true)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.memory.error = error.hermesMessage
        }
    }

    func runCuratorNow() async {
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settings.memory.curatorBusy = true
        settings.memory.error = nil
        settings.memory.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.memory.curatorBusy = false
            }
        }

        do {
            let outcome = try await client.curatorRun(gatewayId: scope.gatewayId, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return }
            if let pid = outcome.pid {
                settings.memory.notice = "Started \(outcome.name.isEmpty ? "curator" : outcome.name) run (PID \(pid))."
            } else {
                settings.memory.notice = "Curator run triggered."
            }
            await loadSettingsMemory(force: true)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.memory.error = error.hermesMessage
        }
    }

    /// Inspect declared config fields and optional OAuth support for a memory provider.
    func openMemoryProviderConfig(name: String, clearNotice: Bool = true) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        // Reloading the open provider (after a curator action, refresh...) keeps unsaved edits;
        // another provider starts clean.
        let reloading = settings.memory.providerConfig?.value?.name == trimmed
        let edits = reloading ? settings.memory.editedNonSecretDrafts() : [:]
        settings.memory.selectedConfigProvider = trimmed
        if !reloading {
            settings.memory.clearSecretDrafts()
            settings.memory.providerNonSecretDrafts.removeAll()
            settings.memory.providerConfig = .loading
        }
        settings.memory.error = nil
        if clearNotice {
            settings.memory.notice = nil
        }

        do {
            let config = try await client.memoryProviderConfig(
                gatewayId: scope.gatewayId,
                name: trimmed,
                profile: scope.profile
            )
            // Another provider opened (or this one closed) while it loaded: its answer is stale.
            guard stillSettingsScoped(scope, generation), settings.memory.selectedConfigProvider == trimmed else { return }
            settings.memory.providerConfig = .loaded(config)
            var drafts: [String: String] = [:]
            for field in config.fields where field.kind != "secret" {
                drafts[field.key] = edits[field.key] ?? field.value
            }
            settings.memory.providerNonSecretDrafts = drafts

            do {
                let oauth = try await client.memoryProviderOauthStatus(
                    gatewayId: scope.gatewayId,
                    provider: trimmed,
                    profile: scope.profile
                )
                guard stillSettingsScoped(scope, generation) else { return }
                settings.memory.providerOAuth[trimmed] = oauth
            } catch {
                // Provider config still renders even if OAuth endpoint is absent or errored.
                guard stillSettingsScoped(scope, generation) else { return }
                if settings.memory.providerOAuth[trimmed] == nil {
                    settings.memory.providerOAuth[trimmed] = nil
                }
            }
        } catch {
            guard stillSettingsScoped(scope, generation), settings.memory.selectedConfigProvider == trimmed else { return }
            settings.memory.providerConfig = .failed(error.hermesMessage)
        }
    }

    func closeMemoryProviderConfig() {
        settingsTasks.memoryOAuthPollTask?.cancel()
        settingsTasks.memoryOAuthPollTask = nil
        settings.memory.selectedConfigProvider = nil
        settings.memory.providerConfig = nil
        settings.memory.providerNonSecretDrafts.removeAll()
        settings.memory.clearSecretDrafts()
        settings.memory.activeOAuthProvider = nil
    }

    /// Persist the declared memory provider fields the user changed; clears write-only secret
    /// inputs immediately (`Owner Decision 3`). The gateway also makes the provider active
    /// (`memory_providers.py:300-305`), which the Save button states when it isn't already.
    @discardableResult
    func saveMemoryProviderConfig() async -> Bool {
        guard let scope = settingsWriteScope(),
              let config = settings.memory.providerConfig?.value
        else { return false }
        let generation = settingsTasks.generation
        settings.memory.error = nil
        settings.memory.notice = nil

        let payload = settings.memory.editedProviderValues()
        let activates = settings.memory.saveActivatesProvider
        // Clear secret drafts immediately after staging request (`Owner Decision 3`).
        settings.memory.clearSecretDrafts()
        guard !payload.isEmpty else {
            settings.memory.notice = "No changes to save."
            return false
        }

        settings.memory.savingConfig = true
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.memory.savingConfig = false
            }
        }

        do {
            try await client.memoryProviderConfigSave(
                gatewayId: scope.gatewayId,
                name: config.name,
                profile: scope.profile,
                values: payload
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.memory.notice = activates
                ? "Saved \(config.label) and made it the active memory provider."
                : "Saved configuration for \(config.label)."
            // Saved values are no longer edits; the reload reseeds the drafts from the gateway.
            settings.memory.providerNonSecretDrafts.removeAll()
            await openMemoryProviderConfig(name: config.name, clearNotice: false)
            await loadSettingsMemory(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.memory.error = error.hermesMessage
            return false
        }
    }

    /// Start server-assisted OAuth connect flow for a memory provider (`connect.tsx`, `Owner Decision 4`).
    func startMemoryProviderOAuth(provider: String, pollIntervalOverride: Duration? = nil) async {
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settingsTasks.memoryOAuthPollTask?.cancel()
        settingsTasks.memoryOAuthPollTask = nil
        settings.memory.oauthBusy = true
        settings.memory.activeOAuthProvider = provider
        settings.memory.error = nil
        settings.memory.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.memory.oauthBusy = false
            }
        }

        do {
            let status = try await client.memoryProviderOauthStart(
                gatewayId: scope.gatewayId,
                provider: provider,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return }
            settings.memory.providerOAuth[provider] = status

            // Only the flow's state counts: `connected` is also true when an API key is
            // stored (`connect.tsx:129`). Desktop polls after any start (`connect.tsx:85-117`).
            if status.state == "connected" {
                settings.memory.activeOAuthProvider = nil
                settings.memory.notice = "Connected \(provider) via OAuth."
                await loadSettingsMemory(force: true)
                return
            }

            if status.state == "error" {
                settings.memory.activeOAuthProvider = nil
                if !status.detail.isEmpty {
                    settings.memory.error = status.detail
                }
            } else {
                let interval = pollIntervalOverride ?? .seconds(2)
                settingsTasks.memoryOAuthPollTask = Task { @MainActor [weak self] in
                    guard let self else { return }
                    await self.pollMemoryProviderOAuthLoop(
                        scope: scope,
                        generation: generation,
                        provider: provider,
                        interval: interval
                    )
                }
            }
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.memory.activeOAuthProvider = nil
            settings.memory.error = error.hermesMessage
        }
    }

    private func pollMemoryProviderOAuthLoop(
        scope: ProfileScope,
        generation: Int,
        provider: String,
        interval: Duration
    ) async {
        for _ in 0..<180 {
            if Task.isCancelled || !stillSettingsScoped(scope, generation) { return }
            do {
                let status = try await client.memoryProviderOauthStatus(
                    gatewayId: scope.gatewayId,
                    provider: provider,
                    profile: scope.profile
                )
                guard !Task.isCancelled, stillSettingsScoped(scope, generation),
                      settings.memory.activeOAuthProvider == provider
                else { return }
                settings.memory.providerOAuth[provider] = status
                guard let status else {
                    settings.memory.activeOAuthProvider = nil
                    return
                }
                // Any state but `pending` ends the flow (`connect.tsx:92-111`); a stored API key
                // reports `connected` while the browser consent is still pending.
                if status.state != "pending" {
                    settings.memory.activeOAuthProvider = nil
                    if status.state == "error" {
                        if !status.detail.isEmpty {
                            settings.memory.error = status.detail
                        }
                        return
                    }
                    if status.state == "connected" || (status.connected && status.auth == "oauth") {
                        settings.memory.notice = "Connected \(provider) via OAuth."
                    }
                    // Refresh the provider's status above; its editor is reloaded only while it
                    // is still the open one, so the user's draft on another provider survives
                    // (`review P2`).
                    if settings.memory.selectedConfigProvider == provider {
                        await openMemoryProviderConfig(name: provider, clearNotice: false)
                    }
                    await loadSettingsMemory(force: true)
                    return
                }
            } catch {
                guard !Task.isCancelled, stillSettingsScoped(scope, generation),
                      settings.memory.activeOAuthProvider == provider
                else { return }
                settings.memory.activeOAuthProvider = nil
                settings.memory.error = error.hermesMessage
                return
            }
            try? await Task.sleep(for: interval)
        }
        if !Task.isCancelled, stillSettingsScoped(scope, generation),
           settings.memory.activeOAuthProvider == provider {
            settings.memory.activeOAuthProvider = nil
        }
    }

    @discardableResult
    func openMemoryProviderDocs() -> Bool {
        guard let url = settings.memory.providerConfig?.value?.docsUrl, !url.isEmpty else {
            return false
        }
        return openValidatedExternalUrl(url)
    }

    // MARK: - Delegation Routing

    func loadSettingsDelegation(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let needLoad = force || settings.delegation.routing == nil || settings.delegation.liveStatus == nil
        guard needLoad else { return }

        if settings.delegation.routing?.value == nil { settings.delegation.routing = .loading }
        if settings.delegation.liveStatus?.value == nil { settings.delegation.liveStatus = .loading }
        settings.delegation.error = nil

        async let routingReq: Result<DelegationRoutingState, Error> = {
            do {
                return .success(try await client.delegationRouting(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()
        async let statusReq: Result<DelegationLiveStatus, Error> = {
            do {
                return .success(try await client.delegationStatus(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()

        let (routingResult, statusResult) = await (routingReq, statusReq)
        guard stillSettingsScoped(scope, generation) else { return }

        switch routingResult {
        case .success(let state):
            settings.delegation.routing = .loaded(state)
            // Unsaved profile-route edits survive reloads; a scope switch or a save clears them.
            if !settings.delegation.profileRoutesDirty {
                settings.delegation.profileRoutesDraft = state.profileRoutes
                settings.delegation.profileDefaultDraft = state.profileDefault
                settings.delegation.profileRoutesDirty = false
            }
        case .failure(let err):
            let msg = err.hermesMessage
            settings.delegation.routing = .failed(msg)
            settings.delegation.error = msg
        }

        switch statusResult {
        case .success(let live):
            settings.delegation.liveStatus = .loaded(live)
        case .failure(let err):
            settings.delegation.liveStatus = .failed(err.hermesMessage)
        }
    }

    @discardableResult
    func selectDelegationBackend(_ backend: String) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.delegation.busy = true
        settings.delegation.error = nil
        settings.delegation.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.delegation.busy = false
            }
        }

        do {
            let selected = try await client.delegationSetBackend(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                backend: backend
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.delegation.notice = "Delegation backend set to \(selected)."
            await loadSettingsDelegation(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.delegation.error = error.hermesMessage
            return false
        }
    }

    func setDelegationPaused(_ paused: Bool) async {
        guard let scope = settingsWriteScope() else { return }
        let generation = settingsTasks.generation
        settings.delegation.busy = true
        settings.delegation.error = nil
        settings.delegation.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.delegation.busy = false
            }
        }

        do {
            let nowPaused = try await client.delegationSetPaused(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                paused: paused
            )
            guard stillSettingsScoped(scope, generation) else { return }
            if var current = settings.delegation.liveStatus?.value {
                current.paused = nowPaused
                settings.delegation.liveStatus = .loaded(current)
            }
            settings.delegation.notice = nowPaused ? "Delegation paused." : "Delegation resumed."
            await loadSettingsDelegation(force: true)
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.delegation.error = error.hermesMessage
        }
    }

    func beginCreateDelegationModelRoute() {
        settings.delegation.error = nil
        settings.delegation.editingRoute = DelegationModelRouteDraft.newEmpty()
    }

    func beginEditDelegationModelRoute(_ route: DelegationModelRoute) {
        settings.delegation.error = nil
        settings.delegation.editingRoute = DelegationModelRouteDraft.from(route)
    }

    func dismissDelegationModelRouteEditor() {
        settings.delegation.editingRoute?.clearSecretInput()
        settings.delegation.editingRoute = nil
    }

    @discardableResult
    func saveDelegationModelRouteDraft(_ draft: DelegationModelRouteDraft) async -> Bool {
        guard let scope = settingsWriteScope(),
              var routing = settings.delegation.routing?.value
        else { return false }

        let otherNames = routing.modelOptions
            .map(\.name)
            .filter { name in
                if draft.isNew { return true }
                return name != draft.originalName
            }
        let validation = draft.validate(otherNames: otherNames)
        guard validation.valid else {
            settings.delegation.error = [
                validation.nameError,
                validation.descriptionError,
                validation.providerError,
                validation.modelError,
            ]
            .compactMap { $0 }
            .joined(separator: " ")
            return false
        }

        let updatedRoute = draft.toModelRoute()
        var nextOptions = routing.modelOptions
        var nextDefault = routing.modelDefault
        if draft.isNew {
            nextOptions.append(updatedRoute)
        } else if let idx = nextOptions.firstIndex(where: { $0.name == draft.originalName }) {
            nextOptions[idx] = updatedRoute
            if nextDefault == draft.originalName {
                nextDefault = updatedRoute.name
            }
        } else {
            nextOptions.append(updatedRoute)
        }

        // Clear transient secret input immediately once staged (`Owner Decision 3`).
        settings.delegation.editingRoute?.clearSecretInput()

        let generation = settingsTasks.generation
        settings.delegation.savingRoutes = true
        settings.delegation.error = nil
        settings.delegation.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.delegation.savingRoutes = false
            }
        }

        do {
            let outcome = try await client.delegationSaveModelMap(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                options: nextOptions,
                defaultRoute: nextDefault
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            // Apply the answer to the latest state, not the copy taken before the call:
            // another delegation write may have landed meanwhile.
            if let latest = settings.delegation.routing?.value { routing = latest }
            routing.modelOptions = outcome.options
            routing.modelDefault = outcome.defaultRoute
            settings.delegation.routing = .loaded(routing)
            settings.delegation.editingRoute = nil
            settings.delegation.notice = "Saved model route “\(updatedRoute.name)”."
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.delegation.error = error.hermesMessage
            return false
        }
    }

    @discardableResult
    func setDefaultDelegationModelRoute(_ name: String?) async -> Bool {
        guard let scope = settingsWriteScope(),
              var routing = settings.delegation.routing?.value
        else { return false }
        let generation = settingsTasks.generation
        settings.delegation.savingRoutes = true
        settings.delegation.error = nil
        settings.delegation.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.delegation.savingRoutes = false
            }
        }

        do {
            let outcome = try await client.delegationSaveModelMap(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                options: routing.modelOptions,
                defaultRoute: name
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            // Apply the answer to the latest state, not the copy taken before the call:
            // another delegation write may have landed meanwhile.
            if let latest = settings.delegation.routing?.value { routing = latest }
            routing.modelOptions = outcome.options
            routing.modelDefault = outcome.defaultRoute
            settings.delegation.routing = .loaded(routing)
            settings.delegation.notice = outcome.defaultRoute.map { "Default model route set to “\($0)”." }
                ?? "Cleared default model route."
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.delegation.error = error.hermesMessage
            return false
        }
    }

    /// Destructive delete requires confirmation (`Owner Decision 2`).
    func requestDeleteDelegationModelRoute(_ name: String) {
        settings.delegation.pendingDeleteModelRouteName = name
    }

    /// The dialog's binding clears `pendingDeleteModelRouteName` as it closes, before this runs,
    /// so the name travels with the call.
    func confirmDeleteDelegationModelRoute(_ confirmed: String? = nil) async {
        guard let targetName = confirmed ?? settings.delegation.pendingDeleteModelRouteName else { return }
        settings.delegation.pendingDeleteModelRouteName = nil
        guard let scope = settingsWriteScope(),
              var routing = settings.delegation.routing?.value
        else { return }
        let generation = settingsTasks.generation
        settings.delegation.savingRoutes = true
        settings.delegation.error = nil
        settings.delegation.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.delegation.savingRoutes = false
            }
        }

        let nextOptions = routing.modelOptions.filter { $0.name != targetName }
        let nextDefault = routing.modelDefault == targetName ? nil : routing.modelDefault

        do {
            let outcome = try await client.delegationSaveModelMap(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                options: nextOptions,
                defaultRoute: nextDefault
            )
            guard stillSettingsScoped(scope, generation) else { return }
            // Apply the answer to the latest state, not the copy taken before the call:
            // another delegation write may have landed meanwhile.
            if let latest = settings.delegation.routing?.value { routing = latest }
            routing.modelOptions = outcome.options
            routing.modelDefault = outcome.defaultRoute
            settings.delegation.routing = .loaded(routing)
            settings.delegation.notice = "Deleted model route “\(targetName)”."
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.delegation.error = error.hermesMessage
        }
    }

    func addDelegationProfileRouteDraft(name: String, description: String) {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedName.isEmpty,
              !settings.delegation.profileRoutesDraft.contains(where: { $0.name == trimmedName })
        else { return }
        settings.delegation.profileRoutesDraft.append(
            DelegationProfileRoute(
                name: trimmedName,
                description: description.trimmingCharacters(in: .whitespacesAndNewlines)
            )
        )
        settings.delegation.profileRoutesDirty = true
    }

    func updateDelegationProfileRouteDraft(name: String, description: String) {
        guard let idx = settings.delegation.profileRoutesDraft.firstIndex(where: { $0.name == name }) else {
            return
        }
        settings.delegation.profileRoutesDraft[idx].description = description
        settings.delegation.profileRoutesDirty = true
    }

    func setDelegationProfileDefaultDraft(_ name: String?) {
        settings.delegation.profileDefaultDraft = name
        settings.delegation.profileRoutesDirty = true
    }

    func requestRemoveDelegationProfileRoute(_ name: String) {
        settings.delegation.pendingDeleteProfileRouteName = name
    }

    func confirmRemoveDelegationProfileRoute() {
        guard let target = settings.delegation.pendingDeleteProfileRouteName else { return }
        settings.delegation.pendingDeleteProfileRouteName = nil
        settings.delegation.profileRoutesDraft.removeAll { $0.name == target }
        if settings.delegation.profileDefaultDraft == target {
            settings.delegation.profileDefaultDraft = nil
        }
        settings.delegation.profileRoutesDirty = true
    }

    @discardableResult
    func saveDelegationProfileRoutes() async -> Bool {
        guard let scope = settingsWriteScope(),
              var routing = settings.delegation.routing?.value
        else { return false }
        let generation = settingsTasks.generation
        settings.delegation.savingRoutes = true
        settings.delegation.error = nil
        settings.delegation.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.delegation.savingRoutes = false
            }
        }

        let normalizedRoutes = settings.delegation.profileRoutesDraft.map {
            DelegationProfileRoute(
                name: $0.name.trimmingCharacters(in: .whitespacesAndNewlines),
                description: $0.description.trimmingCharacters(in: .whitespacesAndNewlines)
            )
        }
        let validNames = Set(normalizedRoutes.map(\.name))
        let nextDefault = settings.delegation.profileDefaultDraft.flatMap { validNames.contains($0) ? $0 : nil }

        do {
            let outcome = try await client.delegationSaveProfileRoutes(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                routes: normalizedRoutes,
                defaultProfile: nextDefault
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            // Apply the answer to the latest state, not the copy taken before the call:
            // another delegation write may have landed meanwhile.
            if let latest = settings.delegation.routing?.value { routing = latest }
            routing.profileRoutes = outcome.routes
            routing.profileDefault = outcome.defaultProfile
            settings.delegation.routing = .loaded(routing)
            settings.delegation.profileRoutesDraft = outcome.routes
            settings.delegation.profileDefaultDraft = outcome.defaultProfile
            settings.delegation.profileRoutesDirty = false
            settings.delegation.notice = "Saved profile delegation routes."
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.delegation.error = error.hermesMessage
            return false
        }
    }
}
