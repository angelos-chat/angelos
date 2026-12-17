package tech.route.angelos.android.model

import tech.route.angelos.android.core.WebhookCreateRequest
import tech.route.angelos.android.core.WebhooksState
import tech.route.angelos.android.core.splitAllowlistEntries
import tech.route.angelos.android.core.validateWebhookDraft
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/**
 * A new webhook's signing secret, shown once right after it is made (`WebhookCreatedSecretReveal`,
 * Owner Decision 3). Held only in memory and wiped on Done, leaving the pane, a scope switch and
 * closing Settings; it never prints.
 */
data class WebhookCreatedSecret(val name: String, val url: String, val secret: String) {
    override fun toString(): String = "WebhookCreatedSecret(name=$name, url=$url, secret=<redacted>)"
}

/** The New Webhook form (`WebhookCreateDraft`, `webhooks/index.tsx`). */
data class WebhookCreateDraft(
    val name: String = "",
    val description: String = "",
    val eventsText: String = "",
    /** Desktop's and the server's default (`webhooks/index.tsx:127`, `ops.py:228`). */
    val deliver: String = "log",
    val deliverOnly: Boolean = false,
    val prompt: String = "",
    val skillsText: String = "",
) {
    /** The core's check before `POST /api/webhooks`: a name, and a prompt unless it delivers without the agent. */
    val validationError: String? get() = validateWebhookDraft(name, prompt, deliverOnly)

    val request: WebhookCreateRequest
        get() = WebhookCreateRequest(
            name = name.trim(),
            description = description.trim(),
            events = splitAllowlistEntries(eventsText),
            deliver = deliver.trim(),
            deliverOnly = deliverOnly,
            prompt = prompt.trim(),
            skills = splitAllowlistEntries(skillsText),
        )
}

/** Settings ▸ Webhooks (`SettingsWebhooksState`). The route shown over the list is the shell's [SettingsShellState.detail]. */
data class SettingsWebhooksState(
    val webhooks: LoadState<WebhooksState>? = null,
    val isCreateFormPresented: Boolean = false,
    val createDraft: WebhookCreateDraft = WebhookCreateDraft(),
    val createdSecret: WebhookCreatedSecret? = null,
    /** Destructive confirmation (Owner Decision 2). */
    val pendingDeleteName: String? = null,
    val busy: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
)

/**
 * The scope's webhooks (`HermesAppModel+SettingsMessagingWebhooks.swift`, Webhooks): turn them on,
 * make one (its signing secret shows once), switch one on or off, delete one after a confirmation.
 */
class SettingsWebhooksController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsWebhooksState())
    val state: StateFlow<SettingsWebhooksState> = _state.asStateFlow()

    internal fun clearForScopeSwitch() {
        _state.value = SettingsWebhooksState()
    }

    /** Wipe the one-time signing secret (`clearCreatedSecret`). */
    fun clearCreatedSecret() = _state.update { it.copy(createdSecret = null) }

    suspend fun load(force: Boolean = false) {
        if (!force && _state.value.webhooks is LoadState.Loaded) return
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(webhooks = LoadState.Failed("Select a gateway profile to see its webhooks.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(webhooks = it.webhooks?.takeIf { w -> w.value != null } ?: LoadState.Loading, error = null) }
        try {
            val loaded = client.webhooksList(scope.gatewayId, scope.profile)
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(webhooks = LoadState.Loaded(loaded)) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!settings.stillScoped(scope, generation)) return
            val message = e.chatMessage()
            _state.update { it.copy(webhooks = LoadState.Failed(message), error = message) }
        }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    /** Turn webhooks on for the gateway; it may need restarting on its host (Owner Decision 1). */
    suspend fun enable(): Boolean = write { scope, generation ->
        val outcome = client.webhooksEnable(scope.gatewayId, scope.profile)
        if (!settings.stillScoped(scope, generation)) return@write false
        val notice = if (outcome.needsRestart && !outcome.hotReloaded) {
            "Webhooks enabled. Restart the gateway manually to activate inbound routes."
        } else {
            "Webhooks enabled."
        }
        _state.update { it.copy(notice = notice) }
        load(force = true)
        true
    }

    fun launchEnable() = settings.launch { enable() }

    fun presentCreateForm() =
        _state.update { it.copy(isCreateFormPresented = true, createDraft = WebhookCreateDraft(), error = null) }

    fun updateDraft(change: (WebhookCreateDraft) -> WebhookCreateDraft) = _state.update { it.copy(createDraft = change(it.createDraft)) }

    fun cancelCreate() = _state.update { it.copy(isCreateFormPresented = false, createDraft = WebhookCreateDraft()) }

    /** Validate, then make the route; its signing secret is kept to show once. */
    suspend fun create(): Boolean {
        val draft = _state.value.createDraft
        draft.validationError?.let { problem ->
            _state.update { it.copy(error = problem) }
            return false
        }
        return write { scope, generation ->
            val outcome = client.webhookCreate(scope.gatewayId, scope.profile, draft.request)
            if (!settings.stillScoped(scope, generation)) return@write false
            _state.update {
                it.copy(
                    isCreateFormPresented = false,
                    createDraft = WebhookCreateDraft(),
                    createdSecret = WebhookCreatedSecret(outcome.route.name, outcome.route.url, outcome.secret),
                    notice = "Created webhook \"${outcome.route.name}\".",
                )
            }
            load(force = true)
            true
        }
    }

    fun launchCreate() = settings.launch { create() }

    /** Done on the one-time secret: it is gone for good. */
    fun dismissCreatedSecret() = clearCreatedSecret()

    suspend fun setEnabled(name: String, enabled: Boolean): Boolean = write { scope, generation ->
        client.webhookSetEnabled(scope.gatewayId, name, enabled, scope.profile)
        if (!settings.stillScoped(scope, generation)) return@write false
        _state.update { it.copy(notice = "${if (enabled) "Enabled" else "Disabled"} webhook \"$name\".") }
        load(force = true)
        true
    }

    fun launchSetEnabled(name: String, enabled: Boolean) = settings.launch { setEnabled(name, enabled) }

    fun requestDelete(name: String) = _state.update { it.copy(pendingDeleteName = name) }

    fun cancelDelete() = _state.update { it.copy(pendingDeleteName = null) }

    /** The dialog clears the target as it closes, so the confirmed name travels with the call. */
    suspend fun confirmDelete(confirmed: String? = null): Boolean {
        val name = confirmed ?: _state.value.pendingDeleteName ?: return false
        _state.update { it.copy(pendingDeleteName = null) }
        return write { scope, generation ->
            client.webhookDelete(scope.gatewayId, name, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@write false
            if (settings.shell.value.detail == name) settings.closeDetail()
            _state.update {
                it.copy(
                    createdSecret = it.createdSecret?.takeIf { s -> s.name != name },
                    notice = "Deleted webhook \"$name\".",
                )
            }
            load(force = true)
            true
        }
    }

    fun launchConfirmDelete(name: String) = settings.launch { confirmDelete(name) }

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
}
