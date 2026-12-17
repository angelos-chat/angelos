import Foundation
import HermesCore
import Observation

/// Pending confirmation before committing a flagged flagship/expensive model (`model-settings.tsx:680`).
struct ExpensiveModelConfirmation: Identifiable, Equatable, Sendable {
    var id: String { "\(request.provider):\(request.model)" }
    var request: ModelAssignmentRequest
    var message: String
}

/// Observable state for Settings -> Models, Auxiliary Routes, and Mixture of Agents.
struct SettingsModelsState {
    var info: LoadState<ModelInfo>?
    var options: LoadState<SettingsModelOptions>?
    var auxiliary: LoadState<AuxiliaryModelsState>?
    var moa: LoadState<MoaConfig>?
    var moaDraft: MoaConfig?
    var saving = false
    var error: String?
    var notice: String?
    var staleAuxNotice: [StaleAuxPin] = []
    var expensiveConfirmation: ExpensiveModelConfirmation?
    var resetAuxConfirmation = false

    var canSaveMoa: Bool {
        guard let moaDraft else { return false }
        return moaConfigIsComplete(config: moaDraft)
    }

    mutating func clearForScopeSwitch() {
        info = nil
        options = nil
        auxiliary = nil
        moa = nil
        moaDraft = nil
        saving = false
        error = nil
        notice = nil
        staleAuxNotice = []
        expensiveConfirmation = nil
        resetAuxConfirmation = false
    }
}

extension HermesAppModel {
    /// Load main model info, catalog, auxiliary routing, and MoA config for the selected scope.
    func loadSettingsModels(force: Bool = false, refresh: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation

        let needLoad = force || settings.models.info == nil || settings.models.options == nil
        guard needLoad || refresh else { return }

        if settings.models.info?.value == nil { settings.models.info = .loading }
        if settings.models.options?.value == nil { settings.models.options = .loading }
        if settings.models.auxiliary?.value == nil { settings.models.auxiliary = .loading }
        if settings.models.moa?.value == nil { settings.models.moa = .loading }
        settings.models.error = nil

        // Each part loads on its own: one failure (an older gateway without the MoA route, say)
        // shows in its own section instead of blanking the page.
        async let infoReq: Result<ModelInfo, Error> = {
            do { return .success(try await client.settingsModelInfo(gatewayId: scope.gatewayId, profile: scope.profile)) } catch { return .failure(error) }
        }()
        async let optionsReq: Result<SettingsModelOptions, Error> = {
            do {
                return .success(try await client.settingsModelOptions(
                    gatewayId: scope.gatewayId,
                    profile: scope.profile,
                    refresh: refresh,
                    includeUnconfigured: true,
                    explicitOnly: false
                ))
            } catch { return .failure(error) }
        }()
        async let auxReq: Result<AuxiliaryModelsState, Error> = {
            do { return .success(try await client.modelAuxiliary(gatewayId: scope.gatewayId, profile: scope.profile)) } catch { return .failure(error) }
        }()
        async let moaReq: Result<MoaConfig, Error> = {
            do { return .success(try await client.modelMoa(gatewayId: scope.gatewayId, profile: scope.profile)) } catch { return .failure(error) }
        }()

        let (info, options, aux, moa) = await (infoReq, optionsReq, auxReq, moaReq)
        guard stillSettingsScoped(scope, generation) else { return }
        // Unsaved MoA edits (the draft differs from what was last read) survive a refresh.
        let draftIsDirty = settings.models.moaDraft != nil && settings.models.moaDraft != settings.models.moa?.value
        settings.models.info = modelsPart(info, settings.models.info)
        settings.models.options = modelsPart(options, settings.models.options)
        settings.models.auxiliary = modelsPart(aux, settings.models.auxiliary)
        settings.models.moa = modelsPart(moa, settings.models.moa)
        if case .success(let moa) = moa, !draftIsDirty {
            settings.models.moaDraft = moa
        }
    }

    /// One part's next state: its value, or its error. A part that had loaded keeps its value and
    /// the error goes to the banner instead.
    private func modelsPart<T: Sendable>(_ result: Result<T, Error>, _ current: LoadState<T>?) -> LoadState<T> {
        switch result {
        case .success(let value):
            return .loaded(value)
        case .failure(let error):
            let msg = error.hermesMessage
            if let current, current.value != nil {
                settings.models.error = msg
                return current
            }
            return .failed(msg)
        }
    }

    /// The endpoint of the catalog row for `provider` (user-defined providers carry one). It goes
    /// with the assignment, or the pin is saved without it and falls back to the main endpoint
    /// (`model-settings.tsx:894`, `model-settings.tsx:936-947`).
    private func catalogEndpoint(for provider: String) -> String {
        settings.models.options?.value?.providers
            .first { $0.slug == provider || $0.name == provider }?
            .apiUrl ?? ""
    }

    /// Assign the main model (`POST /api/model/set`). Surfaces expensive-model confirmation instead
    /// of auto-confirming (Owner Decision 2).
    @discardableResult
    func assignMainModel(
        provider: String,
        model: String,
        baseUrl: String = "",
        apiKey: String = "",
        confirmed: Bool = false
    ) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        let provider = provider.trimmingCharacters(in: .whitespacesAndNewlines)
        let baseUrl = baseUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        let request = ModelAssignmentRequest(
            scope: "main",
            provider: provider,
            model: model.trimmingCharacters(in: .whitespacesAndNewlines),
            task: "",
            reasoningEffort: .untouched,
            baseUrl: baseUrl.isEmpty ? catalogEndpoint(for: provider) : baseUrl,
            apiKey: apiKey,
            confirmExpensiveModel: confirmed,
            profile: scope.profile
        )
        return await submitModelAssignment(request, scope: scope, generation: generation)
    }

    /// The dialog clears `expensiveConfirmation` as it closes, before this runs, so the dialog
    /// passes the confirmation in.
    @discardableResult
    func confirmExpensiveMainModel(_ confirmed: ExpensiveModelConfirmation? = nil) async -> Bool {
        guard let pending = confirmed ?? settings.models.expensiveConfirmation,
              let scope = settingsWriteScope()
        else { return false }
        let generation = settingsTasks.generation
        settings.models.expensiveConfirmation = nil
        var confirmedReq = pending.request
        confirmedReq.confirmExpensiveModel = true
        return await submitModelAssignment(confirmedReq, scope: scope, generation: generation)
    }

    /// Assign one auxiliary task slot (`vision`, `compression`, `web_extract`, ...) with tri-state reasoning effort.
    @discardableResult
    func assignAuxiliaryModel(
        task: String,
        provider: String,
        model: String,
        baseUrl: String = "",
        reasoningEffort: AuxReasoningUpdate = .untouched
    ) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        let provider = provider.trimmingCharacters(in: .whitespacesAndNewlines)
        let baseUrl = baseUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        let request = ModelAssignmentRequest(
            scope: "auxiliary",
            provider: provider,
            model: model.trimmingCharacters(in: .whitespacesAndNewlines),
            task: task,
            reasoningEffort: reasoningEffort,
            baseUrl: baseUrl.isEmpty ? catalogEndpoint(for: provider) : baseUrl,
            apiKey: "",
            confirmExpensiveModel: false,
            profile: scope.profile
        )
        return await submitModelAssignment(request, scope: scope, generation: generation)
    }

    /// Request user confirmation before clearing all auxiliary overrides.
    func requestResetAllAuxiliary() {
        settings.models.resetAuxConfirmation = true
    }

    /// Clear all auxiliary overrides after user confirmation (`task = "__reset__"`).
    @discardableResult
    func confirmResetAllAuxiliary() async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.models.resetAuxConfirmation = false
        let request = ModelAssignmentRequest(
            scope: "auxiliary",
            provider: "",
            model: "",
            task: "__reset__",
            reasoningEffort: .untouched,
            baseUrl: "",
            apiKey: "",
            confirmExpensiveModel: false,
            profile: scope.profile
        )
        return await submitModelAssignment(request, scope: scope, generation: generation)
    }

    private func submitModelAssignment(
        _ request: ModelAssignmentRequest,
        scope: ProfileScope,
        generation: Int
    ) async -> Bool {
        settings.models.saving = true
        settings.models.error = nil
        settings.models.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.models.saving = false
            }
        }
        do {
            let outcome = try await client.settingsModelSet(gatewayId: scope.gatewayId, request: request)
            guard stillSettingsScoped(scope, generation) else { return false }
            if outcome.confirmRequired {
                settings.models.expensiveConfirmation = ExpensiveModelConfirmation(
                    request: request,
                    message: outcome.confirmMessage ?? "Selected model is marked expensive. Continue?"
                )
                return false
            }
            if !outcome.ok {
                settings.models.error = outcome.notice ?? "Model update was rejected by the gateway."
                return false
            }
            settings.models.notice = outcome.notice ?? (outcome.reset ? "Auxiliary overrides cleared." : "Model updated.")
            if request.scope == "main" {
                settings.models.staleAuxNotice = outcome.staleAux
            }
            await refreshModelsAfterMutation(scope: scope, generation: generation, serverStaleAux: outcome.staleAux)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.models.error = error.hermesMessage
            return false
        }
    }

    private func refreshModelsAfterMutation(
        scope: ProfileScope,
        generation: Int,
        serverStaleAux: [StaleAuxPin] = []
    ) async {
        async let infoReq: Result<ModelInfo, Error> = {
            do { return .success(try await client.settingsModelInfo(gatewayId: scope.gatewayId, profile: scope.profile)) } catch { return .failure(error) }
        }()
        async let optionsReq: Result<SettingsModelOptions, Error> = {
            do {
                return .success(try await client.settingsModelOptions(
                    gatewayId: scope.gatewayId,
                    profile: scope.profile,
                    refresh: false,
                    includeUnconfigured: true,
                    explicitOnly: false
                ))
            } catch { return .failure(error) }
        }()
        async let auxReq: Result<AuxiliaryModelsState, Error> = {
            do { return .success(try await client.modelAuxiliary(gatewayId: scope.gatewayId, profile: scope.profile)) } catch { return .failure(error) }
        }()
        let (info, options, aux) = await (infoReq, optionsReq, auxReq)
        guard stillSettingsScoped(scope, generation) else { return }
        settings.models.info = modelsPart(info, settings.models.info)
        settings.models.options = modelsPart(options, settings.models.options)
        settings.models.auxiliary = modelsPart(aux, settings.models.auxiliary)
        if case .success(let aux) = aux {
            let computed = staleAuxPins(tasks: aux.tasks, mainProvider: aux.mainProvider)
            settings.models.staleAuxNotice = serverStaleAux.isEmpty ? computed : serverStaleAux
        }
    }

    /// Look up the recommended default model for a provider.
    func lookupRecommendedDefault(provider: String) async -> RecommendedDefaultModel? {
        guard let scope = ensureSettingsScope() else { return nil }
        let generation = settingsTasks.generation
        do {
            let rec = try await client.modelRecommendedDefault(
                gatewayId: scope.gatewayId,
                provider: provider,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return nil }
            return rec
        } catch {
            guard stillSettingsScoped(scope, generation) else { return nil }
            settings.models.error = error.hermesMessage
            return nil
        }
    }

    /// Mutate the working MoA draft in memory before validating and saving.
    func updateMoaDraft(_ mutate: (inout MoaConfig) -> Void) {
        guard var draft = settings.models.moaDraft ?? settings.models.moa?.value else { return }
        mutate(&draft)
        settings.models.moaDraft = draft
    }

    /// The default preset's reference slot at `index`, or nil once it is gone: a deleted row's
    /// fields can still read and write (a focused field commits as it goes away).
    func moaReference(at index: Int) -> MoaModelSlot? {
        guard let refs = settings.models.moaDraft?.presets.first?.referenceModels,
              refs.indices.contains(index)
        else { return nil }
        return refs[index]
    }

    /// Change the default preset's reference slot at `index`; a stale index does nothing.
    func updateMoaReference(at index: Int, _ mutate: (inout MoaModelSlot) -> Void) {
        updateMoaDraft { cfg in
            guard !cfg.presets.isEmpty, cfg.presets[0].referenceModels.indices.contains(index) else { return }
            mutate(&cfg.presets[0].referenceModels[index])
        }
    }

    /// Delete the default preset's reference slot at `index`; a stale index does nothing.
    func removeMoaReference(at index: Int) {
        updateMoaDraft { cfg in
            guard !cfg.presets.isEmpty, cfg.presets[0].referenceModels.indices.contains(index) else { return }
            cfg.presets[0].referenceModels.remove(at: index)
        }
    }

    func addMoaReference(_ slot: MoaModelSlot) {
        updateMoaDraft { cfg in
            guard !cfg.presets.isEmpty else { return }
            cfg.presets[0].referenceModels.append(slot)
        }
    }

    func updateMoaAggregator(_ mutate: (inout MoaModelSlot) -> Void) {
        updateMoaDraft { cfg in
            guard !cfg.presets.isEmpty else { return }
            mutate(&cfg.presets[0].aggregator)
        }
    }

    func discardMoaDraftChanges() {
        settings.models.moaDraft = settings.models.moa?.value
        settings.models.error = nil
    }

    @discardableResult
    func saveMoaDraft() async -> Bool {
        guard let scope = settingsWriteScope(), let draft = settings.models.moaDraft else { return false }
        guard moaConfigIsComplete(config: draft) else {
            settings.models.error = "Every MoA reference slot and aggregator must specify both provider and model."
            return false
        }
        let generation = settingsTasks.generation
        settings.models.saving = true
        settings.models.error = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.models.saving = false
            }
        }
        do {
            let saved = try await client.modelMoaSave(gatewayId: scope.gatewayId, config: draft, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.models.moa = .loaded(saved)
            settings.models.moaDraft = saved
            settings.models.notice = "Saved Mixture of Agents presets."
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.models.error = error.hermesMessage
            return false
        }
    }
}
