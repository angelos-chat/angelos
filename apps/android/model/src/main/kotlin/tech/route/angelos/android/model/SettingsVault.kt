package tech.route.angelos.android.model

import tech.route.angelos.android.core.VaultAddRequest
import tech.route.angelos.android.core.VaultItem
import tech.route.angelos.android.core.VaultSource
import tech.route.angelos.android.core.validateVaultAdd
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/**
 * The Vault's Add Item form (`SettingsVaultState.add*`). The generated [VaultAddRequest] prints
 * every field, so the form keeps its own type whose [toString] never shows a secret, and the
 * request exists only for the duration of the call (Owner Decision 3).
 */
data class VaultAddDraft(
    val kind: String = "login",
    val label: String = "",
    val origin: String = "",
    val identifier: String = "",
    val identifierType: String = "username",
    val password: String = "",
    val otpSecret: String = "",
    val cardNumber: String = "",
    val expMonth: String = "",
    val expYear: String = "",
    val cvc: String = "",
    val cardholderName: String = "",
    val billingZip: String = "",
    val fullName: String = "",
    val addressLine1: String = "",
    val addressLine2: String = "",
    val city: String = "",
    val state: String = "",
    val postalCode: String = "",
    val country: String = "",
    val phone: String = "",
    val email: String = "",
) {
    val request: VaultAddRequest
        get() = VaultAddRequest(
            kind = kind,
            label = label,
            origin = origin,
            identifier = identifier,
            identifierType = identifierType,
            password = password,
            otpSecret = otpSecret,
            cardNumber = cardNumber,
            expMonth = expMonth,
            expYear = expYear,
            cvc = cvc,
            cardholderName = cardholderName,
            billingZip = billingZip,
            fullName = fullName,
            addressLine1 = addressLine1,
            addressLine2 = addressLine2,
            city = city,
            state = state,
            postalCode = postalCode,
            country = country,
            phone = phone,
            email = email,
        )

    /** The draft with its secret fields wiped (`submitVaultAdd`). */
    fun withoutSecrets(): VaultAddDraft = copy(password = "", otpSecret = "", cardNumber = "", cvc = "")

    override fun toString(): String = "VaultAddDraft(kind=$kind, label=$label, origin=$origin, secrets=<redacted>)"

    companion object {
        /** The kinds `vault.add` accepts (`vault.rs` `validate_vault_add`). */
        val kinds: List<Pair<String, String>> = listOf("login" to "Login", "payment" to "Payment Card", "address" to "Address")
    }
}

/** The Credential Vault pane (`SettingsVaultState`, `vault-settings.tsx`). */
data class SettingsVaultState(
    val items: LoadState<List<VaultItem>>? = null,
    val sources: List<VaultSource> = emptyList(),
    val busy: Boolean = false,
    val busySourceName: String? = null,
    /** The inline password-manager unlock prompt (`vault.unlock`). */
    val unlockTargetName: String? = null,
    val unlockPassword: String = "",
    val unlockError: String? = null,
    /** Destructive confirmation (Owner Decision 2). */
    val removeConfirmationTarget: VaultItem? = null,
    val isAddFormPresented: Boolean = false,
    val add: VaultAddDraft = VaultAddDraft(),
    val notice: String? = null,
    val error: String? = null,
) {
    override fun toString(): String =
        "SettingsVaultState(items=${items?.value?.size}, sources=${sources.map { it.name }}, busy=$busy, " +
            "unlockTargetName=$unlockTargetName, isAddFormPresented=$isAddFormPresented, add=$add, " +
            "error=$error, notice=$notice, unlockPassword=<redacted>)"
}

/** Vault actions (`HermesAppModel+SettingsVaultBilling.swift:376-606`); Billing's are [SettingsBillingController]. */
class SettingsVaultController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsVaultState())
    val state: StateFlow<SettingsVaultState> = _state.asStateFlow()
    private val current get() = _state.value

    /** Wipe every secret draft and the unlock prompt (Owner Decision 3). */
    fun clearSecretDrafts() = _state.update {
        it.copy(
            unlockPassword = "",
            unlockTargetName = null,
            unlockError = null,
            isAddFormPresented = false,
            add = VaultAddDraft(kind = it.add.kind, identifierType = it.add.identifierType),
        )
    }

    internal fun clearForScopeSwitch() {
        _state.value = SettingsVaultState()
    }

    suspend fun load() {
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(items = LoadState.Failed("Select a gateway profile to inspect Credential Vault.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(items = it.items ?: LoadState.Loading, error = null) }
        try {
            val (items, sources) = coroutineScope {
                val i = async { client.vaultList(scope.gatewayId, scope.profile) }
                val s = async { client.vaultSources(scope.gatewayId, scope.profile) }
                i.await() to s.await()
            }
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(items = LoadState.Loaded(items), sources = sources) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            val message = e.chatMessage()
            _state.update {
                if (it.items is LoadState.Loaded) it.copy(error = message) else it.copy(items = LoadState.Failed(message))
            }
        }
    }

    fun launchLoad() = settings.launch { load() }

    suspend fun toggleSource(source: VaultSource, enabled: Boolean) {
        if (current.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        busyWrite(scope, source.name) { generation ->
            client.vaultSourceSet(scope.gatewayId, source.name, enabled, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@busyWrite
            _state.update { it.copy(notice = "${source.displayName} ${if (enabled) "enabled" else "disabled"}.") }
            load()
        }
    }

    fun launchToggleSource(source: VaultSource, enabled: Boolean) = settings.launch { toggleSource(source, enabled) }

    fun beginUnlock(source: VaultSource) =
        _state.update { it.copy(unlockPassword = "", unlockError = null, unlockTargetName = source.name) }

    fun setUnlockPassword(password: String) = _state.update { it.copy(unlockPassword = password) }

    fun cancelUnlock() = _state.update { it.copy(unlockPassword = "", unlockError = null, unlockTargetName = null) }

    /** Unlock a password manager. The master password leaves the draft as it is captured. */
    suspend fun submitUnlock() {
        val target = current.unlockTargetName ?: return
        if (current.busy) return
        val password = current.unlockPassword
        _state.update { it.copy(unlockPassword = "", unlockError = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(unlockError = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        if (password.isEmpty()) {
            _state.update { it.copy(unlockError = "Master password is required.") }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(busy = true, busySourceName = target) }
        try {
            client.vaultUnlock(scope.gatewayId, target, password, scope.profile)
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(unlockTargetName = null, notice = "Unlocked $target.") }
            load()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(unlockError = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false, busySourceName = null) }
        }
    }

    fun launchSubmitUnlock() = settings.launch { submitUnlock() }

    suspend fun lockSource(name: String? = null) {
        if (current.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        busyWrite(scope, name) { generation ->
            client.vaultLock(scope.gatewayId, name, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@busyWrite
            _state.update { it.copy(notice = name?.let { n -> "Locked $n." } ?: "Locked all vault sources.") }
            load()
        }
    }

    fun launchLockSource(name: String? = null) = settings.launch { lockSource(name) }

    fun presentAddForm() = _state.update { it.copy(isAddFormPresented = true, add = VaultAddDraft(), error = null) }

    fun updateAdd(change: (VaultAddDraft) -> VaultAddDraft) = _state.update { it.copy(add = change(it.add)) }

    /** Cancel the Add Item form: every field goes. */
    fun cancelAdd() = _state.update { it.copy(isAddFormPresented = false, add = VaultAddDraft()) }

    /** Validate, then save. The secret fields leave the draft as soon as they are captured. */
    suspend fun submitAdd() {
        if (current.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val draft = current.add
        validateVaultAdd(draft.request)?.let { problem ->
            _state.update { it.copy(error = problem) }
            return
        }
        _state.update { it.copy(add = it.add.withoutSecrets()) }
        val generation = settings.tasks.generation
        _state.update { it.copy(busy = true, error = null, notice = null) }
        try {
            client.vaultAdd(scope.gatewayId, draft.request, scope.profile)
            if (!settings.stillScoped(scope, generation)) return
            clearSecretDrafts()
            _state.update { it.copy(add = VaultAddDraft(), notice = "Saved \"${draft.label.trim()}\" to Credential Vault.") }
            load()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false) }
        }
    }

    fun launchSubmitAdd() = settings.launch { submitAdd() }

    fun requestRemove(item: VaultItem) = _state.update { it.copy(removeConfirmationTarget = item) }

    fun cancelRemove() = _state.update { it.copy(removeConfirmationTarget = null) }

    /** The dialog clears the target as it closes, so the confirmed item travels with the call. */
    suspend fun executeRemove(confirmed: VaultItem? = null) {
        val target = confirmed ?: current.removeConfirmationTarget ?: return
        if (current.busy) return
        _state.update { it.copy(removeConfirmationTarget = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        busyWrite(scope, null) { generation ->
            client.vaultRemove(scope.gatewayId, target.id, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@busyWrite
            _state.update { it.copy(notice = "Removed \"${target.label}\".") }
            load()
        }
    }

    fun launchExecuteRemove(item: VaultItem) = settings.launch { executeRemove(item) }

    fun clearBanner() = _state.update { it.copy(error = null, notice = null) }

    private suspend fun busyWrite(scope: ProfileScope, sourceName: String?, work: suspend (Int) -> Unit) {
        val generation = settings.tasks.generation
        _state.update { it.copy(busy = true, busySourceName = sourceName, error = null, notice = null) }
        try {
            work(generation)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false, busySourceName = null) }
        }
    }
}
