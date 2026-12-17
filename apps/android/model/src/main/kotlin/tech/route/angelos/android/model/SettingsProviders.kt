package tech.route.angelos.android.model

import tech.route.angelos.android.core.CustomEndpoint
import tech.route.angelos.android.core.CustomEndpointUpsertRequest
import tech.route.angelos.android.core.CustomEndpointValidationOutcome
import tech.route.angelos.android.core.EnvVarEntry
import tech.route.angelos.android.core.OAuthProviderInfo
import tech.route.angelos.android.core.OAuthStartSession
import tech.route.angelos.android.core.ProviderValidationOutcome
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** A browser-assisted OAuth sign-in in progress (`ActiveOAuthSession`, `oauth.py`). */
data class ActiveOAuthSession(
    val providerId: String,
    val providerName: String,
    val session: OAuthStartSession,
    val status: String,
    val errorMessage: String? = null,
    val submittingCode: Boolean = false,
)

/**
 * A provider whose credentials another tool manages (`disconnectable == false`): the app never
 * attempts the disconnect, it shows the command to run on the gateway host (Decision 1).
 */
data class ManualOAuthDisconnect(val providerName: String, val command: String?, val hint: String?)

/**
 * The Custom Endpoint form. [apiMode] takes only upstream's values: `""` (auto-detect),
 * `chat_completions`, `codex_responses`, `anthropic_messages` (`web_models.py:52-54`).
 */
data class CustomEndpointDraft(
    val id: String = "",
    val name: String = "",
    val baseUrl: String = "",
    val model: String = "",
    val apiKey: String = "",
    val apiMode: String = "",
    val makeDefault: Boolean = false,
) {
    val request: CustomEndpointUpsertRequest
        get() = CustomEndpointUpsertRequest(
            id = id.ifEmpty { null },
            name = name,
            baseUrl = baseUrl,
            model = model,
            apiKey = apiKey.ifEmpty { null },
            apiMode = apiMode,
            contextLength = null,
            discoverModels = true,
            makeDefault = makeDefault,
            models = emptyList(),
            modelDetails = emptyList(),
        )

    /** Never prints the key (Owner Decision 3). */
    override fun toString(): String =
        "CustomEndpointDraft(id=$id, name=$name, baseUrl=$baseUrl, model=$model, apiMode=$apiMode, " +
            "makeDefault=$makeDefault, apiKey=${if (apiKey.isEmpty()) "<empty>" else "<redacted>"})"

    companion object {
        fun editing(endpoint: CustomEndpoint) = CustomEndpointDraft(
            id = endpoint.id,
            name = endpoint.name,
            baseUrl = endpoint.baseUrl,
            model = endpoint.model,
            apiMode = endpoint.apiMode,
            makeDefault = endpoint.isCurrent,
        )

        /** The API modes upstream accepts, with their labels. */
        val apiModes: List<Pair<String, String>> = listOf(
            "" to "Auto-detect",
            "chat_completions" to "Chat Completions",
            "codex_responses" to "Responses API",
            "anthropic_messages" to "Anthropic Messages",
        )
    }
}

/**
 * Providers & OAuth, Custom Endpoints and Keys & Env (`SettingsProvidersState`). The revealed
 * values and the drafts (endpoint key, PKCE code, env values) live only in memory and clear on
 * submit, cancel, scope switch, pane leave and Settings close (Owner Decision 3).
 */
data class SettingsProvidersState(
    val oauthProviders: LoadState<List<OAuthProviderInfo>>? = null,
    val customEndpoints: LoadState<List<CustomEndpoint>>? = null,
    val envEntries: LoadState<List<EnvVarEntry>>? = null,
    val nousHandoffJson: String? = null,
    val activeOAuth: ActiveOAuthSession? = null,
    val pendingOAuthDisconnect: OAuthProviderInfo? = null,
    val manualOAuthDisconnect: ManualOAuthDisconnect? = null,
    val pendingEndpointDelete: CustomEndpoint? = null,
    val pendingEnvDelete: EnvVarEntry? = null,
    val providerValidation: ProviderValidationOutcome? = null,
    val endpointValidation: CustomEndpointValidationOutcome? = null,
    /** Key → plaintext, shown until it times out, is hidden, or the pane is left. */
    val revealedSecrets: Map<String, String> = emptyMap(),
    val revealBusyKey: String? = null,
    val endpointDraft: CustomEndpointDraft = CustomEndpointDraft(),
    val pkceCode: String = "",
    val editingEnvKey: String? = null,
    val editingEnvValue: String = "",
    val customEnvKey: String = "",
    val customEnvValue: String = "",
    val busy: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
) {
    /** True while any secret draft or revealed value is held. */
    val holdsSecrets: Boolean
        get() = revealedSecrets.isNotEmpty() || endpointDraft.apiKey.isNotEmpty() || pkceCode.isNotEmpty() ||
            editingEnvValue.isNotEmpty() || customEnvValue.isNotEmpty()

    /** Never prints a secret (Owner Decision 3). */
    override fun toString(): String =
        "SettingsProvidersState(oauthProviders=${oauthProviders?.value?.size}, customEndpoints=${customEndpoints?.value?.size}, " +
            "envEntries=${envEntries?.value?.size}, activeOAuth=${activeOAuth?.providerId}, revealed=${revealedSecrets.keys}, " +
            "editingEnvKey=$editingEnvKey, endpointDraft=$endpointDraft, busy=$busy, error=$error, notice=$notice, secrets=<redacted>)"
}

/** Providers & OAuth, Custom Endpoints and Keys & Env (`HermesAppModel+SettingsProviders.swift`). */
class SettingsProvidersController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val tasks get() = settings.tasks
    private val _state = MutableStateFlow(SettingsProvidersState())
    val state: StateFlow<SettingsProvidersState> = _state.asStateFlow()
    private val current get() = _state.value

    /** How long a revealed value stays on screen before it re-masks. */
    var revealTimeoutMs: Long = DEFAULT_REVEAL_TIMEOUT_MS

    // MARK: Draft hygiene

    fun clearRevealedSecrets() {
        tasks.revealTimeouts.values.forEach { it.cancel() }
        tasks.revealTimeouts.clear()
        _state.update { it.copy(revealedSecrets = emptyMap(), revealBusyKey = null) }
    }

    fun clearProviderDrafts() = _state.update { it.copy(endpointDraft = CustomEndpointDraft(), pkceCode = "") }

    fun clearKeyDrafts() = _state.update {
        it.copy(editingEnvKey = null, editingEnvValue = "", customEnvKey = "", customEnvValue = "")
    }

    internal fun clearForScopeSwitch() {
        clearRevealedSecrets()
        _state.value = SettingsProvidersState()
    }

    // MARK: Providers & OAuth

    suspend fun loadProviders(force: Boolean = false) {
        val scope = settings.ensureScope() ?: return
        val generation = tasks.generation
        if (!force && current.oauthProviders != null && current.customEndpoints != null) return
        _state.update {
            it.copy(
                oauthProviders = if (it.oauthProviders?.value == null) LoadState.Loading else it.oauthProviders,
                customEndpoints = if (it.customEndpoints?.value == null) LoadState.Loading else it.customEndpoints,
                error = null,
            )
        }
        try {
            val (oauth, endpoints) = coroutineScope {
                val o = async { client.oauthProviders(scope.gatewayId, scope.profile) }
                val e = async { client.customEndpointsList(scope.gatewayId, scope.profile) }
                o.await() to e.await()
            }
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(oauthProviders = LoadState.Loaded(oauth), customEndpoints = LoadState.Loaded(endpoints)) }
            val handoff = try {
                client.nousHandoff(scope.gatewayId, scope.profile)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                null
            }
            if (handoff != null && settings.stillScoped(scope, generation)) {
                _state.update { it.copy(nousHandoffJson = handoff) }
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            val msg = e.chatMessage()
            _state.update {
                it.copy(
                    error = msg,
                    oauthProviders = if (it.oauthProviders?.value == null) LoadState.Failed(msg) else it.oauthProviders,
                    customEndpoints = if (it.customEndpoints?.value == null) LoadState.Failed(msg) else it.customEndpoints,
                )
            }
        }
    }

    fun launchLoadProviders(force: Boolean = false) = settings.launch { loadProviders(force) }

    /** Whether the Nous hand-off reports a free-tier account (`GET .../oauth/nous/handoff`). */
    val nousFreeTier: Boolean?
        get() = (SettingsJson.parseOrNull(current.nousHandoffJson) as? Map<*, *>)?.get("free_tier") as? Boolean

    /**
     * Start a sign-in: open the validated URL in the browser (a Custom Tab, Owner Decision 4) and
     * poll until the session settles (`startOAuthSignIn`).
     */
    suspend fun startOAuthSignIn(provider: OAuthProviderInfo, pollIntervalOverrideMs: Long? = null) {
        val scope = settings.writeScope() ?: return
        val generation = tasks.generation
        tasks.oauthPollJob?.cancel()
        _state.update { it.copy(error = null, notice = null, busy = true) }
        try {
            val session = client.oauthStart(scope.gatewayId, provider.id, scope.profile)
            if (!settings.stillScoped(scope, generation)) return
            (session.authUrl ?: session.verificationUrl)?.let { settings.openValidatedExternalUrl(it) }
            _state.update {
                it.copy(activeOAuth = ActiveOAuthSession(provider.id, provider.name, session, "pending"), pkceCode = "")
            }
            val interval = pollIntervalOverrideMs ?: (maxOf(1L, (session.pollInterval ?: 2uL).toLong()) * 1000L)
            tasks.oauthPollJob = settings.launch {
                pollOAuthLoop(scope, generation, provider.id, provider.name, session.sessionId, interval)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false) }
        }
    }

    fun launchStartOAuthSignIn(provider: OAuthProviderInfo) = settings.launch { startOAuthSignIn(provider) }

    /** Open the active sign-in's page again (the Custom Tab was closed early). */
    fun reopenOAuthBrowser(): Boolean {
        val session = current.activeOAuth?.session ?: return false
        val url = session.authUrl ?: session.verificationUrl ?: return false
        return settings.openValidatedExternalUrl(url)
    }

    /**
     * Poll until the session leaves `pending`: `approved` (the server saved the credentials), or
     * `denied`, `expired`, `error` (`oauth.py:97`, `onboarding.ts:1069-1090`).
     */
    private suspend fun pollOAuthLoop(
        scope: ProfileScope,
        generation: Int,
        providerId: String,
        providerName: String,
        sessionId: String,
        intervalMs: Long,
    ) {
        repeat(MAX_OAUTH_POLLS) {
            if (!settings.stillScoped(scope, generation)) return
            try {
                val poll = client.oauthPoll(scope.gatewayId, providerId, sessionId, scope.profile)
                if (!settings.stillScoped(scope, generation)) return
                _state.update { s ->
                    val active = s.activeOAuth
                    if (active != null && active.session.sessionId == sessionId) {
                        s.copy(activeOAuth = active.copy(status = poll.status, errorMessage = poll.errorMessage))
                    } else {
                        s
                    }
                }
                if (poll.status == "approved") {
                    _state.update { it.copy(activeOAuth = null, pkceCode = "", notice = "Signed in to $providerName.") }
                    loadProviders(force = true)
                    return
                }
                if (poll.status != "pending") {
                    val reason = poll.errorMessage?.takeIf { it.isNotEmpty() } ?: poll.status
                    _state.update {
                        it.copy(
                            activeOAuth = if (it.activeOAuth?.session?.sessionId == sessionId) null else it.activeOAuth,
                            pkceCode = "",
                            error = "Sign-in to $providerName did not finish: $reason",
                        )
                    }
                    return
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (!settings.stillScoped(scope, generation)) return
                _state.update { it.copy(error = e.chatMessage()) }
                return
            }
            delay(intervalMs)
        }
    }

    fun setPkceCode(code: String) = _state.update { it.copy(pkceCode = code) }

    /** Submit the pasted PKCE code; it leaves the draft as it is submitted (Owner Decision 3). */
    suspend fun submitPkceCode(): Boolean {
        val code = current.pkceCode
        _state.update { it.copy(pkceCode = "") }
        if (code.isBlank()) return false
        return submitOAuthCode(code)
    }

    fun launchSubmitPkceCode() = settings.launch { submitPkceCode() }

    /** `POST /api/providers/oauth/{id}/submit` (`submitOAuthCode`). */
    suspend fun submitOAuthCode(code: String): Boolean {
        val scope = settings.writeScope() ?: return false
        val active = current.activeOAuth ?: return false
        val generation = tasks.generation
        _state.update { it.copy(activeOAuth = it.activeOAuth?.copy(submittingCode = true), error = null) }
        try {
            val outcome = client.oauthSubmit(scope.gatewayId, active.providerId, active.session.sessionId, code, scope.profile)
            if (!settings.stillScoped(scope, generation)) return false
            _state.update { it.copy(activeOAuth = it.activeOAuth?.copy(submittingCode = false)) }
            if (outcome.ok) {
                tasks.oauthPollJob?.cancel()
                _state.update { it.copy(activeOAuth = null, notice = outcome.message ?: "Signed in to ${active.providerName}.") }
                loadProviders(force = true)
                return true
            }
            val message = outcome.error ?: "Invalid authorization code."
            _state.update { it.copy(activeOAuth = it.activeOAuth?.copy(errorMessage = message), error = message) }
            return false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return false
            _state.update { it.copy(activeOAuth = it.activeOAuth?.copy(submittingCode = false), error = e.chatMessage()) }
            return false
        }
    }

    /**
     * Cancel the sign-in on the gateway too, naming the session's profile: without it upstream
     * answers 400 and the sign-in still completes if the user approves (`oauth.py:965-990`).
     */
    suspend fun cancelActiveOAuth() {
        tasks.oauthPollJob?.cancel()
        tasks.oauthPollJob = null
        _state.update { it.copy(pkceCode = "") }
        val scope = settings.writeScope()
        val active = current.activeOAuth
        if (scope == null || active == null) {
            _state.update { it.copy(activeOAuth = null) }
            return
        }
        val generation = tasks.generation
        _state.update { it.copy(activeOAuth = null) }
        try {
            client.oauthCancel(scope.gatewayId, active.session.sessionId, scope.profile)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = "Couldn't cancel the sign-in to ${active.providerName}: ${e.chatMessage()}") }
        }
    }

    fun launchCancelActiveOAuth() = settings.launch { cancelActiveOAuth() }

    /**
     * Disconnect asks first (Owner Decision 2). A provider another tool manages is never
     * disconnected from here: the command to run instead is shown (Decision 1).
     */
    fun requestDisconnectOAuth(provider: OAuthProviderInfo) {
        if (!provider.disconnectable) {
            val command = provider.disconnectCommand?.takeIf { it.isNotBlank() }
                ?: provider.cliCommand.takeIf { it.isNotBlank() && provider.flow == "external" }
            _state.update {
                it.copy(manualOAuthDisconnect = ManualOAuthDisconnect(provider.name, command, provider.disconnectHint))
            }
            return
        }
        _state.update { it.copy(pendingOAuthDisconnect = provider) }
    }

    fun dismissManualDisconnect() = _state.update { it.copy(manualOAuthDisconnect = null) }

    fun cancelDisconnectOAuth() = _state.update { it.copy(pendingOAuthDisconnect = null) }

    /** The dialog clears the pending provider as it closes, so it passes the provider in. */
    suspend fun confirmDisconnectOAuth(confirmed: OAuthProviderInfo? = null): Boolean {
        val target = confirmed ?: current.pendingOAuthDisconnect ?: return false
        _state.update { it.copy(pendingOAuthDisconnect = null) }
        if (!target.disconnectable) return false
        val scope = settings.writeScope() ?: return false
        return write(scope) {
            client.oauthDisconnect(scope.gatewayId, target.id, scope.profile)
            if (settings.stillScoped(scope, it)) {
                _state.update { s -> s.copy(notice = "Disconnected ${target.name}.") }
                loadProviders(force = true)
            }
        }
    }

    fun launchConfirmDisconnectOAuth(provider: OAuthProviderInfo) = settings.launch { confirmDisconnectOAuth(provider) }

    // MARK: Custom Endpoints

    fun updateEndpointDraft(change: (CustomEndpointDraft) -> CustomEndpointDraft) =
        _state.update { it.copy(endpointDraft = change(it.endpointDraft)) }

    /** Load an endpoint into the form. The stored key is never sent back: a blank key keeps it. */
    fun editCustomEndpoint(endpoint: CustomEndpoint) =
        _state.update { it.copy(endpointDraft = CustomEndpointDraft.editing(endpoint), endpointValidation = null) }

    /** Cancel the form: the draft, its key included, goes. */
    fun cancelEndpointDraft() = _state.update { it.copy(endpointDraft = CustomEndpointDraft(), endpointValidation = null) }

    /** Probe an endpoint. It carries the API key, so it never follows a scope switch. */
    suspend fun validateCustomEndpoint(request: CustomEndpointUpsertRequest): CustomEndpointValidationOutcome? {
        val scope = settings.writeScope() ?: return null
        var result: CustomEndpointValidationOutcome? = null
        write(scope) {
            val outcome = client.customEndpointValidate(scope.gatewayId, request)
            if (settings.stillScoped(scope, it)) {
                _state.update { s -> s.copy(endpointValidation = outcome) }
                result = outcome
            }
        }
        return result
    }

    fun launchValidateEndpointDraft() = settings.launch { validateCustomEndpoint(current.endpointDraft.request) }

    /** Save the form. The key leaves the draft as it is submitted; the rest clears once the save lands. */
    suspend fun saveCustomEndpointDraft(): Boolean {
        val request = current.endpointDraft.request
        _state.update { it.copy(endpointDraft = it.endpointDraft.copy(apiKey = "")) }
        return saveCustomEndpoint(request)
    }

    fun launchSaveCustomEndpointDraft() = settings.launch { saveCustomEndpointDraft() }

    suspend fun saveCustomEndpoint(request: CustomEndpointUpsertRequest): Boolean {
        val scope = settings.writeScope() ?: return false
        return write(scope) {
            val result = client.customEndpointUpsert(scope.gatewayId, request, scope.profile)
            if (settings.stillScoped(scope, it)) {
                _state.update { s ->
                    s.copy(
                        customEndpoints = LoadState.Loaded(result.endpoints),
                        endpointDraft = CustomEndpointDraft(),
                        endpointValidation = null,
                        notice = "Saved endpoint '${request.name}'.",
                    )
                }
            }
        }
    }

    suspend fun activateCustomEndpoint(id: String): Boolean {
        val scope = settings.writeScope() ?: return false
        return write(scope) {
            val activated = client.customEndpointActivate(scope.gatewayId, id, scope.profile)
            if (settings.stillScoped(scope, it)) {
                _state.update { s -> s.copy(notice = "Activated ${activated.provider} (${activated.model}).") }
                loadProviders(force = true)
            }
        }
    }

    fun launchActivateCustomEndpoint(id: String) = settings.launch { activateCustomEndpoint(id) }

    fun requestDeleteCustomEndpoint(endpoint: CustomEndpoint) = _state.update { it.copy(pendingEndpointDelete = endpoint) }

    fun cancelDeleteCustomEndpoint() = _state.update { it.copy(pendingEndpointDelete = null) }

    /** The dialog clears the pending endpoint as it closes, so it passes the endpoint in. */
    suspend fun confirmDeleteCustomEndpoint(confirmed: CustomEndpoint? = null): Boolean {
        val endpoint = confirmed ?: current.pendingEndpointDelete ?: return false
        _state.update { it.copy(pendingEndpointDelete = null) }
        val scope = settings.writeScope() ?: return false
        return write(scope) {
            val remaining = client.customEndpointDelete(scope.gatewayId, endpoint.id, scope.profile)
            if (settings.stillScoped(scope, it)) {
                _state.update { s ->
                    s.copy(customEndpoints = LoadState.Loaded(remaining), notice = "Removed custom endpoint '${endpoint.name}'.")
                }
            }
        }
    }

    fun launchConfirmDeleteCustomEndpoint(endpoint: CustomEndpoint) = settings.launch { confirmDeleteCustomEndpoint(endpoint) }

    // MARK: Keys & Env

    suspend fun loadKeys(force: Boolean = false) {
        val scope = settings.ensureScope() ?: return
        val generation = tasks.generation
        if (!force && current.envEntries != null) return
        _state.update {
            it.copy(envEntries = if (it.envEntries?.value == null) LoadState.Loading else it.envEntries, error = null)
        }
        try {
            val entries = client.envList(scope.gatewayId, scope.profile)
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(envEntries = LoadState.Loaded(entries)) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            val msg = e.chatMessage()
            _state.update {
                it.copy(error = msg, envEntries = if (it.envEntries?.value == null) LoadState.Failed(msg) else it.envEntries)
            }
        }
    }

    fun launchLoadKeys(force: Boolean = false) = settings.launch { loadKeys(force) }

    /** Open (or close) a row's editor; either way the value typed so far goes. */
    fun toggleEditingEnv(key: String) =
        _state.update { it.copy(editingEnvKey = if (it.editingEnvKey == key) null else key, editingEnvValue = "") }

    fun setEditingEnvValue(value: String) = _state.update { it.copy(editingEnvValue = value) }

    fun cancelEditingEnv() = _state.update { it.copy(editingEnvKey = null, editingEnvValue = "") }

    fun setCustomEnvKey(key: String) = _state.update { it.copy(customEnvKey = key) }

    fun setCustomEnvValue(value: String) = _state.update { it.copy(customEnvValue = value) }

    fun cancelCustomEnv() = _state.update { it.copy(customEnvKey = "", customEnvValue = "") }

    /** Save the row being edited. The value leaves the draft as it is submitted (Owner Decision 3). */
    suspend fun submitEditingEnv(entry: EnvVarEntry): Boolean {
        val value = current.editingEnvValue
        _state.update { it.copy(editingEnvValue = "") }
        if (value.isEmpty()) return false
        val saved = saveEnvVar(entry.key, value, providerSetup = entry.category == "llm_provider")
        if (saved && current.editingEnvKey == entry.key) _state.update { it.copy(editingEnvKey = null) }
        return saved
    }

    fun launchSubmitEditingEnv(entry: EnvVarEntry) = settings.launch { submitEditingEnv(entry) }

    /** Save the custom variable form; the value leaves the draft as it is submitted. */
    suspend fun submitCustomEnv(): Boolean {
        val key = current.customEnvKey.trim()
        val value = current.customEnvValue
        _state.update { it.copy(customEnvValue = "") }
        if (key.isEmpty() || value.isEmpty()) return false
        val saved = saveEnvVar(key, value)
        if (saved) _state.update { it.copy(customEnvKey = "") }
        return saved
    }

    fun launchSubmitCustomEnv() = settings.launch { submitCustomEnv() }

    /** Verify the value typed into the row; it carries the secret, so it never follows a scope switch. */
    suspend fun validateEnvCredential(key: String, value: String, apiKey: String? = null): ProviderValidationOutcome? {
        val scope = settings.writeScope() ?: return null
        var result: ProviderValidationOutcome? = null
        write(scope) {
            val outcome = client.providerValidate(scope.gatewayId, key, value, apiKey)
            if (settings.stillScoped(scope, it)) {
                _state.update { s -> s.copy(providerValidation = outcome) }
                result = outcome
            }
        }
        return result
    }

    fun launchValidateEditingEnv(key: String) = current.editingEnvValue.let { value ->
        settings.launch { validateEnvCredential(key, value) }
    }

    suspend fun saveEnvVar(key: String, value: String, providerSetup: Boolean = false): Boolean {
        val scope = settings.writeScope() ?: return false
        return write(scope) {
            client.envSet(scope.gatewayId, key, value, providerSetup, scope.profile)
            if (settings.stillScoped(scope, it)) {
                hideEnvSecret(key)
                _state.update { s -> s.copy(notice = "Saved $key.") }
                loadKeys(force = true)
            }
        }
    }

    /** Show a value for [revealTimeoutMs], then re-mask it. It is never written anywhere. */
    suspend fun revealEnvSecret(key: String) {
        val scope = settings.ensureScope() ?: return
        val generation = tasks.generation
        _state.update { it.copy(revealBusyKey = key, error = null) }
        try {
            val secret = client.envReveal(scope.gatewayId, key, scope.profile)
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(revealedSecrets = it.revealedSecrets + (key to secret)) }
            tasks.revealTimeouts.remove(key)?.cancel()
            val timeout = revealTimeoutMs
            tasks.revealTimeouts[key] = settings.launch {
                delay(timeout)
                tasks.revealTimeouts.remove(key)
                _state.update { it.copy(revealedSecrets = it.revealedSecrets - key) }
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation) && current.revealBusyKey == key) {
                _state.update { it.copy(revealBusyKey = null) }
            }
        }
    }

    fun launchRevealEnvSecret(key: String) = settings.launch { revealEnvSecret(key) }

    fun hideEnvSecret(key: String) {
        tasks.revealTimeouts.remove(key)?.cancel()
        _state.update { it.copy(revealedSecrets = it.revealedSecrets - key) }
    }

    fun requestDeleteEnvVar(entry: EnvVarEntry) = _state.update { it.copy(pendingEnvDelete = entry) }

    fun cancelDeleteEnvVar() = _state.update { it.copy(pendingEnvDelete = null) }

    /** The dialog clears the pending entry as it closes, so it passes the entry in. */
    suspend fun confirmDeleteEnvVar(confirmed: EnvVarEntry? = null): Boolean {
        val target = confirmed ?: current.pendingEnvDelete ?: return false
        _state.update { it.copy(pendingEnvDelete = null) }
        val scope = settings.writeScope() ?: return false
        return write(scope) {
            client.envDelete(scope.gatewayId, target.key, scope.profile)
            if (settings.stillScoped(scope, it)) {
                hideEnvSecret(target.key)
                _state.update { s -> s.copy(notice = "Removed ${target.key}.") }
                loadKeys(force = true)
            }
        }
    }

    fun launchConfirmDeleteEnvVar(entry: EnvVarEntry) = settings.launch { confirmDeleteEnvVar(entry) }

    fun clearBanner() = _state.update { it.copy(error = null, notice = null) }

    /**
     * Run a write on [scope] with the busy flag and error banner. [work] gets the generation it
     * started under; an answer for a scope the user has left is dropped.
     */
    private suspend fun write(scope: ProfileScope, work: suspend (Int) -> Unit): Boolean {
        val generation = tasks.generation
        _state.update { it.copy(busy = true, error = null) }
        return try {
            work(generation)
            settings.stillScoped(scope, generation)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(error = e.chatMessage()) }
            false
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false) }
        }
    }

    companion object {
        const val DEFAULT_REVEAL_TIMEOUT_MS = 30_000L
        const val MAX_OAUTH_POLLS = 180
    }
}
