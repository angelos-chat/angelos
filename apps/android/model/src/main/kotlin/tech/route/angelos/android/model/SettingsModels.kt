package tech.route.angelos.android.model

import tech.route.angelos.android.core.AuxReasoningUpdate
import tech.route.angelos.android.core.AuxiliaryModelsState
import tech.route.angelos.android.core.MoaConfig
import tech.route.angelos.android.core.MoaModelSlot
import tech.route.angelos.android.core.MoaPreset
import tech.route.angelos.android.core.ModelAssignmentRequest
import tech.route.angelos.android.core.ModelInfo
import tech.route.angelos.android.core.RecommendedDefaultModel
import tech.route.angelos.android.core.SettingsModelOptions
import tech.route.angelos.android.core.StaleAuxPin
import tech.route.angelos.android.core.moaConfigIsComplete
import tech.route.angelos.android.core.staleAuxPins
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** An assignment the gateway marks expensive, waiting for a yes (`ExpensiveModelConfirmation`, Owner Decision 2). */
data class ExpensiveModelConfirmation(val request: ModelAssignmentRequest, val message: String)

/** What the model picker sets (`AdminModelPickTarget`). */
sealed interface ModelPickTarget {
    data object Main : ModelPickTarget
    data class Auxiliary(val task: String, val label: String) : ModelPickTarget
    data class MoaReference(val index: Int) : ModelPickTarget
    data object MoaAggregator : ModelPickTarget
}

/**
 * The model picker open on [target], starting at [provider] and [model] (`AdminModelPick`). It
 * remembers the [scope] it was opened for: a pick made after the scope moved is dropped.
 */
data class ModelPick(val target: ModelPickTarget, val provider: String, val model: String, val scope: ProfileScope?)

/** Settings ▸ Models (`SettingsModelsState`): the main model, the auxiliary tasks and Mixture of Agents. */
data class SettingsModelsState(
    val info: LoadState<ModelInfo>? = null,
    val options: LoadState<SettingsModelOptions>? = null,
    val auxiliary: LoadState<AuxiliaryModelsState>? = null,
    val moa: LoadState<MoaConfig>? = null,
    val moaDraft: MoaConfig? = null,
    val saving: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
    val staleAuxNotice: List<StaleAuxPin> = emptyList(),
    val expensiveConfirmation: ExpensiveModelConfirmation? = null,
    val resetAuxConfirmation: Boolean = false,
    val picking: ModelPick? = null,
) {
    /** Every MoA slot names a provider and a model (the core's check). */
    val canSaveMoa: Boolean get() = moaDraft?.let(::moaConfigIsComplete) ?: false

    /** The MoA draft differs from what was last read: Save and Discard show. */
    val moaDirty: Boolean get() = moaDraft != null && moaDraft != moa?.value
}

/** Automatic: the task follows the main model (`AdminModelsView.isAutomatic`). */
fun isAutomaticModelProvider(provider: String): Boolean {
    val trimmed = provider.trim().lowercase()
    return trimmed.isEmpty() || trimmed == "auto" || trimmed == "main"
}

/**
 * The scope's models (`HermesAppModel+SettingsModels.swift`). Each part loads on its own, so an
 * older gateway without one (MoA, say) still shows the rest; a model the gateway marks expensive
 * asks first.
 */
class SettingsModelsController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsModelsState())
    val state: StateFlow<SettingsModelsState> = _state.asStateFlow()

    internal fun clearForScopeSwitch() {
        _state.value = SettingsModelsState()
    }

    suspend fun load(force: Boolean = false, refresh: Boolean = false) {
        val current = _state.value
        if (!force && !refresh && current.info is LoadState.Loaded && current.options is LoadState.Loaded) return
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(info = LoadState.Failed("Select a gateway profile to see its models.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update {
            it.copy(
                info = it.info.orLoading(),
                options = it.options.orLoading(),
                auxiliary = it.auxiliary.orLoading(),
                moa = it.moa.orLoading(),
                error = null,
            )
        }
        val (parts, moa) = coroutineScope {
            val p = async { readParts(scope, refresh) }
            val m = async { result { client.modelMoa(scope.gatewayId, scope.profile) } }
            p.await() to m.await()
        }
        if (!settings.stillScoped(scope, generation)) return
        _state.update { s ->
            // Unsaved MoA edits (the draft differs from what was last read) survive a refresh.
            val draftDirty = s.moaDirty
            var next = parts.applyTo(s)
            next = next.part(moa, next.moa) { copy(moa = it) }
            if (moa.isSuccess && !draftDirty) next = next.copy(moaDraft = moa.getOrNull())
            next
        }
    }

    fun launchLoad(force: Boolean = false, refresh: Boolean = false) = settings.launch { load(force, refresh) }

    // MARK: Picker

    fun openPicker(target: ModelPickTarget, provider: String, model: String) =
        _state.update { it.copy(picking = ModelPick(target, provider, model, settings.scope)) }

    fun dismissPicker() = _state.update { it.copy(picking = null) }

    /**
     * The picker's answer: a provider and a model for its target (and the reasoning of an
     * auxiliary task). Dropped when the scope moved since the picker opened.
     */
    suspend fun applyPick(pick: ModelPick, provider: String, model: String, effort: AuxReasoningUpdate = AuxReasoningUpdate.Untouched) {
        _state.update { it.copy(picking = null) }
        if (pick.scope != settings.scope) return
        val p = provider.trim()
        val m = model.trim()
        when (val target = pick.target) {
            ModelPickTarget.Main -> assignMain(p, m)
            is ModelPickTarget.Auxiliary -> assignAuxiliary(target.task, p, m, effort)
            is ModelPickTarget.MoaReference ->
                if (moaReference(target.index) != null) {
                    updateMoaReference(target.index) { it.copy(provider = p, model = m) }
                } else {
                    addMoaReference(MoaModelSlot(provider = p, model = m))
                }
            ModelPickTarget.MoaAggregator -> updateMoaAggregator { it.copy(provider = p, model = m) }
        }
    }

    fun launchApplyPick(pick: ModelPick, provider: String, model: String, effort: AuxReasoningUpdate = AuxReasoningUpdate.Untouched) =
        settings.launch { applyPick(pick, provider, model, effort) }

    /** The recommended default model for [provider], or `null` (its error goes to the banner). */
    suspend fun recommendedDefault(provider: String): RecommendedDefaultModel? {
        val scope = settings.ensureScope() ?: return null
        val generation = settings.tasks.generation
        return try {
            client.modelRecommendedDefault(scope.gatewayId, provider, scope.profile).takeIf { settings.stillScoped(scope, generation) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(error = e.chatMessage()) }
            null
        }
    }

    // MARK: Assignments

    /** Assign the main model (`POST /api/model/set`); an expensive one asks first instead of going through. */
    suspend fun assignMain(provider: String, model: String): Boolean = submit(
        request(scope = "main", provider = provider, model = model, task = "", effort = AuxReasoningUpdate.Untouched),
    )

    /** The dialog clears the pending confirmation as it closes, so it passes the confirmation in. */
    suspend fun confirmExpensive(confirmed: ExpensiveModelConfirmation? = null): Boolean {
        val pending = confirmed ?: _state.value.expensiveConfirmation ?: return false
        _state.update { it.copy(expensiveConfirmation = null) }
        return submit(pending.request.copy(confirmExpensiveModel = true))
    }

    fun launchConfirmExpensive(confirmed: ExpensiveModelConfirmation) = settings.launch { confirmExpensive(confirmed) }

    fun cancelExpensive() = _state.update { it.copy(expensiveConfirmation = null) }

    /** Assign one auxiliary task (`vision`, `compression`, …), with its reasoning kept, cleared or set. */
    suspend fun assignAuxiliary(task: String, provider: String, model: String, effort: AuxReasoningUpdate = AuxReasoningUpdate.Untouched): Boolean =
        submit(request(scope = "auxiliary", provider = provider, model = model, task = task, effort = effort))

    fun requestResetAllAuxiliary() = _state.update { it.copy(resetAuxConfirmation = true) }

    fun cancelResetAllAuxiliary() = _state.update { it.copy(resetAuxConfirmation = false) }

    /** Every auxiliary task back to automatic, once confirmed (`task = "__reset__"`). */
    suspend fun confirmResetAllAuxiliary(): Boolean {
        _state.update { it.copy(resetAuxConfirmation = false) }
        return submit(request(scope = "auxiliary", provider = "", model = "", task = "__reset__", effort = AuxReasoningUpdate.Untouched, endpoint = ""))
    }

    fun launchConfirmResetAllAuxiliary() = settings.launch { confirmResetAllAuxiliary() }

    /**
     * The endpoint of the catalog row for `provider` (user-defined providers carry one). It goes
     * with the assignment, or the pin is saved without it (`model-settings.tsx:894`).
     */
    private fun catalogEndpoint(provider: String): String =
        _state.value.options?.value?.providers?.firstOrNull { it.slug == provider || it.name == provider }?.apiUrl.orEmpty()

    private fun request(
        scope: String,
        provider: String,
        model: String,
        task: String,
        effort: AuxReasoningUpdate,
        endpoint: String? = null,
    ) = ModelAssignmentRequest(
        scope = scope,
        provider = provider.trim(),
        model = model.trim(),
        task = task,
        reasoningEffort = effort,
        baseUrl = endpoint ?: catalogEndpoint(provider.trim()),
        apiKey = "",
        confirmExpensiveModel = false,
        profile = settings.scope?.profile,
    )

    private suspend fun submit(request: ModelAssignmentRequest): Boolean {
        if (_state.value.saving) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(saving = true, error = null, notice = null) },
            end = { it.copy(saving = false) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            val outcome = client.settingsModelSet(scope.gatewayId, request.copy(profile = scope.profile))
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            when {
                outcome.confirmRequired -> {
                    _state.update {
                        it.copy(
                            expensiveConfirmation = ExpensiveModelConfirmation(
                                request,
                                outcome.confirmMessage ?: "Selected model is marked expensive. Continue?",
                            ),
                        )
                    }
                    false
                }
                !outcome.ok -> {
                    _state.update { it.copy(error = outcome.notice ?: "Model update was rejected by the gateway.") }
                    false
                }
                else -> {
                    _state.update {
                        it.copy(
                            notice = outcome.notice ?: if (outcome.reset) "Auxiliary overrides cleared." else "Model updated.",
                            staleAuxNotice = if (request.scope == "main") outcome.staleAux else it.staleAuxNotice,
                        )
                    }
                    refreshAfterAssignment(scope, generation, outcome.staleAux)
                    true
                }
            }
        }
    }

    private suspend fun refreshAfterAssignment(scope: ProfileScope, generation: Int, serverStaleAux: List<StaleAuxPin>) {
        val parts = readParts(scope, refresh = false)
        if (!settings.stillScoped(scope, generation)) return
        _state.update { s ->
            val next = parts.applyTo(s)
            val aux = parts.auxiliary.getOrNull() ?: return@update next
            next.copy(staleAuxNotice = serverStaleAux.ifEmpty { staleAuxPins(aux.tasks, aux.mainProvider) })
        }
    }

    // MARK: Mixture of Agents (a draft until Save)

    fun updateMoaDraft(change: (MoaConfig) -> MoaConfig) = _state.update { s ->
        val draft = s.moaDraft ?: s.moa?.value ?: return@update s
        s.copy(moaDraft = change(draft))
    }

    /** The default preset's reference slot at [index], or `null` once it is gone. */
    fun moaReference(index: Int): MoaModelSlot? = _state.value.moaDraft?.presets?.firstOrNull()?.referenceModels?.getOrNull(index)

    fun updateMoaReference(index: Int, change: (MoaModelSlot) -> MoaModelSlot) = updateFirstPreset { preset ->
        if (index !in preset.referenceModels.indices) return@updateFirstPreset preset
        preset.copy(referenceModels = preset.referenceModels.mapIndexed { i, slot -> if (i == index) change(slot) else slot })
    }

    fun removeMoaReference(index: Int) = updateFirstPreset { preset ->
        if (index !in preset.referenceModels.indices) return@updateFirstPreset preset
        preset.copy(referenceModels = preset.referenceModels.filterIndexed { i, _ -> i != index })
    }

    fun addMoaReference(slot: MoaModelSlot) = updateFirstPreset { it.copy(referenceModels = it.referenceModels + slot) }

    fun updateMoaAggregator(change: (MoaModelSlot) -> MoaModelSlot) = updateFirstPreset { it.copy(aggregator = change(it.aggregator)) }

    private fun updateFirstPreset(change: (MoaPreset) -> MoaPreset) =
        updateMoaDraft { config ->
            if (config.presets.isEmpty()) config else config.copy(presets = listOf(change(config.presets.first())) + config.presets.drop(1))
        }

    fun discardMoaDraft() = _state.update { it.copy(moaDraft = it.moa?.value, error = null) }

    suspend fun saveMoaDraft(): Boolean {
        val draft = _state.value.moaDraft ?: return false
        if (!moaConfigIsComplete(draft)) {
            _state.update { it.copy(error = "Every MoA reference slot and aggregator must specify both provider and model.") }
            return false
        }
        if (_state.value.saving) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(saving = true, error = null) },
            end = { it.copy(saving = false) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            val saved = client.modelMoaSave(scope.gatewayId, draft, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            _state.update { it.copy(moa = LoadState.Loaded(saved), moaDraft = saved, notice = "Saved Mixture of Agents presets.") }
            true
        }
    }

    fun launchSaveMoaDraft() = settings.launch { saveMoaDraft() }

    // MARK: Reads

    /** The main model, the catalog and the auxiliary routes, read together; each answers on its own. */
    private class Parts(
        val info: Result<ModelInfo>,
        val options: Result<SettingsModelOptions>,
        val auxiliary: Result<AuxiliaryModelsState>,
    ) {
        fun applyTo(s: SettingsModelsState): SettingsModelsState = s
            .part(info, s.info) { copy(info = it) }
            .let { n -> n.part(options, n.options) { copy(options = it) } }
            .let { n -> n.part(auxiliary, n.auxiliary) { copy(auxiliary = it) } }
    }

    private suspend fun readParts(scope: ProfileScope, refresh: Boolean): Parts = coroutineScope {
        val info = async { result { client.settingsModelInfo(scope.gatewayId, scope.profile) } }
        val options = async {
            result { client.settingsModelOptions(scope.gatewayId, scope.profile, refresh, includeUnconfigured = true, explicitOnly = false) }
        }
        val aux = async { result { client.modelAuxiliary(scope.gatewayId, scope.profile) } }
        Parts(info.await(), options.await(), aux.await())
    }

    private suspend fun <T> result(call: suspend () -> T): Result<T> = try {
        Result.success(call())
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Result.failure(e)
    }
}

private fun <T> LoadState<T>?.orLoading(): LoadState<T> = this?.takeIf { it.value != null } ?: LoadState.Loading

/**
 * One part's next state (`modelsPart`): its value, or its error. A part that had loaded keeps its
 * value and the error goes to the banner instead.
 */
private fun <T> SettingsModelsState.part(
    result: Result<T>,
    current: LoadState<T>?,
    set: SettingsModelsState.(LoadState<T>) -> SettingsModelsState,
): SettingsModelsState = result.fold(
    onSuccess = { set(LoadState.Loaded(it)) },
    onFailure = { e ->
        val message = (e as Exception).chatMessage()
        if (current?.value != null) copy(error = message) else set(LoadState.Failed(message))
    },
)
