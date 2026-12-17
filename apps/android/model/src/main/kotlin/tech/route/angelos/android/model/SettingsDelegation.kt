package tech.route.angelos.android.model

import tech.route.angelos.android.core.DelegationLiveStatus
import tech.route.angelos.android.core.DelegationModelRoute
import tech.route.angelos.android.core.DelegationProfileRoute
import tech.route.angelos.android.core.DelegationRouteValidation
import tech.route.angelos.android.core.DelegationRoutingState
import tech.route.angelos.android.core.validateDelegationModelRoute
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** Reasoning levels a route or an auxiliary task can ask for (`AdminChoices.reasoningLevels`). */
val SettingsReasoningLevels: List<String> = listOf("none", "minimal", "low", "medium", "high", "xhigh")

/**
 * The model route editor (`DelegationModelRouteDraft`, `model-route-dialog.tsx`). [newApiKey] is
 * write-only: it lives only here, clears as soon as a save takes it and when the editor closes,
 * and never prints. A saved key shows as [apiKeyPreview]; a blank field keeps it.
 */
data class DelegationRouteDraft(
    val isNew: Boolean,
    val originalName: String? = null,
    val name: String = "",
    val description: String = "",
    val provider: String = "",
    val model: String = "",
    val baseUrl: String = "",
    val apiMode: String = "",
    val reasoningEffort: String = "",
    val serviceTier: String = "",
    val daybreak: Boolean = false,
    val apiKeyPreview: String? = null,
    val newApiKey: String = "",
    val preservedExtraJson: String? = null,
) {
    val hasBaseUrl: Boolean get() = baseUrl.isNotBlank()

    /** The core's check, against the other routes' names. */
    fun validate(otherNames: List<String>): DelegationRouteValidation =
        validateDelegationModelRoute(name, description, provider, model, hasBaseUrl, otherNames)

    /** The route as saved: trimmed, blanks as absent, the new key only when one was typed. */
    fun toModelRoute(): DelegationModelRoute = DelegationModelRoute(
        name = name.trim(),
        originalName = if (isNew) null else originalName,
        description = description.trim(),
        provider = provider.trim(),
        model = model.trim(),
        baseUrl = baseUrl.trim().ifEmpty { null },
        apiMode = apiMode.trim().ifEmpty { null },
        reasoningEffort = reasoningEffort.trim().ifEmpty { null },
        serviceTier = serviceTier.trim().ifEmpty { null },
        daybreak = if (daybreak) true else null,
        apiKeyPreview = apiKeyPreview,
        newApiKey = newApiKey.trim().ifEmpty { null },
        preservedExtraJson = preservedExtraJson,
    )

    fun withoutSecret(): DelegationRouteDraft = copy(newApiKey = "")

    override fun toString(): String =
        "DelegationRouteDraft(isNew=$isNew, name=$name, provider=$provider, model=$model, newApiKey=<redacted>)"

    companion object {
        fun from(route: DelegationModelRoute) = DelegationRouteDraft(
            isNew = false,
            originalName = route.name,
            name = route.name,
            description = route.description,
            provider = route.provider,
            model = route.model,
            baseUrl = route.baseUrl.orEmpty(),
            apiMode = route.apiMode.orEmpty(),
            reasoningEffort = route.reasoningEffort.orEmpty(),
            serviceTier = route.serviceTier.orEmpty(),
            daybreak = route.daybreak ?: false,
            apiKeyPreview = route.apiKeyPreview,
            preservedExtraJson = route.preservedExtraJson,
        )
    }
}

/** Settings ▸ Delegation (`SettingsDelegationState`). Profile routes are edited as a draft until Save. */
data class SettingsDelegationState(
    val routing: LoadState<DelegationRoutingState>? = null,
    val liveStatus: LoadState<DelegationLiveStatus>? = null,
    val editingRoute: DelegationRouteDraft? = null,
    val profileRoutesDraft: List<DelegationProfileRoute> = emptyList(),
    val profileDefaultDraft: String? = null,
    val profileRoutesDirty: Boolean = false,
    /** Destructive confirmations (Owner Decision 2). */
    val pendingDeleteModelRouteName: String? = null,
    val pendingDeleteProfileRouteName: String? = null,
    val busy: Boolean = false,
    val savingRoutes: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
) {
    /** The gateway's profiles a new profile route can name: those not routed yet. */
    val profilesToRoute: List<String>
        get() {
            val routed = profileRoutesDraft.map { it.name }.toSet()
            return routing?.value?.profiles.orEmpty().filter { it !in routed }
        }
}

/**
 * Where the scope's subagents run, the named models they can be sent to, the profiles they can
 * be handed to, and what runs now (`HermesAppModel+SettingsMemoryDelegation.swift`, Delegation).
 */
class SettingsDelegationController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsDelegationState())
    val state: StateFlow<SettingsDelegationState> = _state.asStateFlow()

    internal fun clearForScopeSwitch() {
        _state.value = SettingsDelegationState()
    }

    /** Close the route editor; the key typed there goes with it (Owner Decision 3). */
    fun dismissRouteEditor() = _state.update { it.copy(editingRoute = null, pendingDeleteModelRouteName = null) }

    suspend fun load(force: Boolean = false) {
        val current = _state.value
        if (!force && current.routing is LoadState.Loaded && current.liveStatus is LoadState.Loaded) return
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(routing = LoadState.Failed("Select a gateway profile to see its delegation.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update {
            it.copy(
                routing = it.routing?.takeIf { r -> r.value != null } ?: LoadState.Loading,
                liveStatus = it.liveStatus?.takeIf { l -> l.value != null } ?: LoadState.Loading,
                error = null,
            )
        }
        val (routing, live) = coroutineScope {
            val r = async { result { client.delegationRouting(scope.gatewayId, scope.profile) } }
            val l = async { result { client.delegationStatus(scope.gatewayId, scope.profile) } }
            r.await() to l.await()
        }
        if (!settings.stillScoped(scope, generation)) return
        _state.update { s ->
            var next = s
            routing.fold(
                onSuccess = { loaded ->
                    next = next.copy(routing = LoadState.Loaded(loaded))
                    // Unsaved profile-route edits survive a reload; a scope switch or a save clears them.
                    if (!next.profileRoutesDirty) {
                        next = next.copy(profileRoutesDraft = loaded.profileRoutes, profileDefaultDraft = loaded.profileDefault)
                    }
                },
                onFailure = { e ->
                    val message = (e as Exception).chatMessage()
                    next = next.copy(routing = LoadState.Failed(message), error = message)
                },
            )
            live.fold(
                onSuccess = { next = next.copy(liveStatus = LoadState.Loaded(it)) },
                onFailure = { e -> next = next.copy(liveStatus = LoadState.Failed((e as Exception).chatMessage())) },
            )
            next
        }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    suspend fun selectBackend(backend: String): Boolean = write { scope, generation ->
        val selected = client.delegationSetBackend(scope.gatewayId, scope.profile, backend)
        if (!settings.stillScoped(scope, generation)) return@write false
        _state.update { it.copy(notice = "Delegation backend set to $selected.") }
        load(force = true)
        true
    }

    fun launchSelectBackend(backend: String) = settings.launch { selectBackend(backend) }

    suspend fun setPaused(paused: Boolean): Boolean = write { scope, generation ->
        val nowPaused = client.delegationSetPaused(scope.gatewayId, scope.profile, paused)
        if (!settings.stillScoped(scope, generation)) return@write false
        _state.update { s ->
            s.copy(
                liveStatus = s.liveStatus?.value?.let { LoadState.Loaded(it.copy(paused = nowPaused)) } ?: s.liveStatus,
                notice = if (nowPaused) "Delegation paused." else "Delegation resumed.",
            )
        }
        load(force = true)
        true
    }

    fun launchSetPaused(paused: Boolean) = settings.launch { setPaused(paused) }

    // MARK: Model routes

    fun beginCreateRoute() = _state.update { it.copy(error = null, editingRoute = DelegationRouteDraft(isNew = true)) }

    fun beginEditRoute(route: DelegationModelRoute) = _state.update { it.copy(error = null, editingRoute = DelegationRouteDraft.from(route)) }

    fun updateRoute(change: (DelegationRouteDraft) -> DelegationRouteDraft) =
        _state.update { s -> s.copy(editingRoute = s.editingRoute?.let(change)) }

    /** The names a route being edited must not take: every other route's. */
    fun otherRouteNames(draft: DelegationRouteDraft): List<String> =
        _state.value.routing?.value?.modelOptions.orEmpty().map { it.name }.filter { draft.isNew || it != draft.originalName }

    /** Validate and save the editor's route with the rest of the map. Its key leaves the draft as the save takes it. */
    suspend fun saveRouteDraft(): Boolean {
        val draft = _state.value.editingRoute ?: return false
        val routing = _state.value.routing?.value ?: return false
        val validation = draft.validate(otherRouteNames(draft))
        if (!validation.valid) {
            _state.update {
                it.copy(
                    error = listOfNotNull(validation.nameError, validation.descriptionError, validation.providerError, validation.modelError)
                        .joinToString(" "),
                )
            }
            return false
        }
        val updated = draft.toModelRoute()
        val options = routing.modelOptions.toMutableList()
        var default = routing.modelDefault
        val index = options.indexOfFirst { it.name == draft.originalName }
        if (!draft.isNew && index >= 0) {
            options[index] = updated
            if (default == draft.originalName) default = updated.name
        } else {
            options += updated
        }
        _state.update { it.copy(editingRoute = it.editingRoute?.withoutSecret()) }
        return saveModelMap(options, default) { s -> s.copy(editingRoute = null, notice = "Saved model route “${updated.name}”.") }
    }

    fun launchSaveRouteDraft() = settings.launch { saveRouteDraft() }

    suspend fun setDefaultRoute(name: String?): Boolean {
        val routing = _state.value.routing?.value ?: return false
        return saveModelMap(routing.modelOptions, name) { s ->
            s.copy(notice = s.routing?.value?.modelDefault?.let { "Default model route set to “$it”." } ?: "Cleared default model route.")
        }
    }

    fun launchSetDefaultRoute(name: String?) = settings.launch { setDefaultRoute(name) }

    fun requestDeleteRoute(name: String) = _state.update { it.copy(pendingDeleteModelRouteName = name) }

    fun cancelDeleteRoute() = _state.update { it.copy(pendingDeleteModelRouteName = null) }

    /** The dialog clears the target as it closes, so the confirmed name travels with the call. */
    suspend fun confirmDeleteRoute(confirmed: String? = null): Boolean {
        val name = confirmed ?: _state.value.pendingDeleteModelRouteName ?: return false
        _state.update { it.copy(pendingDeleteModelRouteName = null) }
        val routing = _state.value.routing?.value ?: return false
        return saveModelMap(
            routing.modelOptions.filter { it.name != name },
            routing.modelDefault.takeIf { it != name },
        ) { s -> s.copy(notice = "Deleted model route “$name”.") }
    }

    fun launchConfirmDeleteRoute(name: String) = settings.launch {
        dismissRouteEditor()
        confirmDeleteRoute(name)
    }

    /** Save the model map; the answer lands on the latest routing (another write may have landed meanwhile). */
    private suspend fun saveModelMap(
        options: List<DelegationModelRoute>,
        default: String?,
        then: (SettingsDelegationState) -> SettingsDelegationState,
    ): Boolean = routesWrite { scope, generation ->
        val outcome = client.delegationSaveModelMap(scope.gatewayId, scope.profile, options, default)
        if (!settings.stillScoped(scope, generation)) return@routesWrite false
        _state.update { s ->
            val routing = s.routing?.value?.copy(modelOptions = outcome.options, modelDefault = outcome.defaultRoute)
            then(s.copy(routing = routing?.let { LoadState.Loaded(it) } ?: s.routing))
        }
        true
    }

    // MARK: Profile routes (a draft until Save)

    fun addProfileRoute(name: String, description: String) {
        val trimmed = name.trim()
        if (trimmed.isEmpty() || _state.value.profileRoutesDraft.any { it.name == trimmed }) return
        _state.update {
            it.copy(
                profileRoutesDraft = it.profileRoutesDraft + DelegationProfileRoute(trimmed, description.trim()),
                profileRoutesDirty = true,
            )
        }
    }

    fun updateProfileRoute(name: String, description: String) = _state.update { s ->
        if (s.profileRoutesDraft.none { it.name == name }) return@update s
        s.copy(
            profileRoutesDraft = s.profileRoutesDraft.map { if (it.name == name) it.copy(description = description) else it },
            profileRoutesDirty = true,
        )
    }

    fun setProfileDefault(name: String?) = _state.update { it.copy(profileDefaultDraft = name, profileRoutesDirty = true) }

    fun requestRemoveProfileRoute(name: String) = _state.update { it.copy(pendingDeleteProfileRouteName = name) }

    fun cancelRemoveProfileRoute() = _state.update { it.copy(pendingDeleteProfileRouteName = null) }

    /** Take the route out of the draft once asked; the name travels with the call. */
    fun confirmRemoveProfileRoute(name: String) = _state.update { s ->
        s.copy(
            pendingDeleteProfileRouteName = null,
            profileRoutesDraft = s.profileRoutesDraft.filter { it.name != name },
            profileDefaultDraft = s.profileDefaultDraft.takeIf { it != name },
            profileRoutesDirty = true,
        )
    }

    fun discardProfileRoutes() = _state.update { s ->
        val routing = s.routing?.value
        s.copy(
            profileRoutesDraft = routing?.profileRoutes.orEmpty(),
            profileDefaultDraft = routing?.profileDefault,
            profileRoutesDirty = false,
            pendingDeleteProfileRouteName = null,
        )
    }

    suspend fun saveProfileRoutes(): Boolean {
        if (_state.value.routing?.value == null) return false
        val routes = _state.value.profileRoutesDraft.map { DelegationProfileRoute(it.name.trim(), it.description.trim()) }
        val names = routes.map { it.name }.toSet()
        val default = _state.value.profileDefaultDraft?.takeIf { it in names }
        return routesWrite { scope, generation ->
            val outcome = client.delegationSaveProfileRoutes(scope.gatewayId, scope.profile, routes, default)
            if (!settings.stillScoped(scope, generation)) return@routesWrite false
            _state.update { s ->
                val routing = s.routing?.value?.copy(profileRoutes = outcome.routes, profileDefault = outcome.defaultProfile)
                s.copy(
                    routing = routing?.let { LoadState.Loaded(it) } ?: s.routing,
                    profileRoutesDraft = outcome.routes,
                    profileDefaultDraft = outcome.defaultProfile,
                    profileRoutesDirty = false,
                    notice = "Saved profile delegation routes.",
                )
            }
            true
        }
    }

    fun launchSaveProfileRoutes() = settings.launch { saveProfileRoutes() }

    private suspend fun write(work: suspend (ProfileScope, Int) -> Boolean): Boolean {
        if (_state.value.busy) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(busy = true, error = null, notice = null) },
            end = { it.copy(busy = false) },
            fail = { s, message -> s.copy(error = message) },
            work = work,
        )
    }

    private suspend fun routesWrite(work: suspend (ProfileScope, Int) -> Boolean): Boolean {
        if (_state.value.savingRoutes) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(savingRoutes = true, error = null, notice = null) },
            end = { it.copy(savingRoutes = false) },
            fail = { s, message -> s.copy(error = message) },
            work = work,
        )
    }

    private suspend fun <T> result(call: suspend () -> T): Result<T> = try {
        Result.success(call())
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Result.failure(e)
    }
}
