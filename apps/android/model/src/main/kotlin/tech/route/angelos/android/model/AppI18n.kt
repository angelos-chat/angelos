package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.I18nLanguageEntry
import tech.route.angelos.android.core.I18nLocaleOption
import tech.route.angelos.android.core.i18nAppLocaleIsRtl
import tech.route.angelos.android.core.i18nBundledLocales
import tech.route.angelos.android.core.i18nFilterOverlay
import tech.route.angelos.android.core.i18nIsLockedEnglishOnlyKey
import tech.route.angelos.android.core.i18nLockedEnglishOnlyKeys
import tech.route.angelos.android.core.i18nMergeAvailableLocales
import tech.route.angelos.android.core.i18nNormalizeAppLocale
import tech.route.angelos.android.core.i18nResolve
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * The app language, its layout direction and the gateway's language-pack overlay
 * (`HermesAppModel+I18n.swift:7-19`). The rules themselves (aliases, bundled languages, overlay
 * filtering, resolution order) live in the core (`core/src/i18n.rs`).
 */
data class I18nState(
    val selectedLocale: String = "en",
    val isRTL: Boolean = false,
    val availableLanguages: List<I18nLocaleOption> = i18nBundledLocales(),
    val gatewayLanguages: List<I18nLanguageEntry> = emptyList(),
    val syncedLocale: String? = null,
    val syncedGatewayId: String? = null,
    val gatewayOverlay: Map<String, String> = emptyMap(),
    val blockedLockedKeys: List<String> = emptyList(),
    val gatewayTooOldMessage: String? = null,
    val lastError: String? = null,
    val isSyncing: Boolean = false,
)

/**
 * Selecting, persisting and syncing the app language (`HermesAppModel+I18n.swift:32-171`). A pack
 * sync is generation-guarded: a newer selection, a disconnect or a locale change drops a stale
 * answer instead of applying it.
 */
class AppI18n internal constructor(
    private val client: HermesClientInterface,
    private val scope: CoroutineScope,
    private val preferences: Preferences,
    private val gateways: () -> List<GatewayConfig>,
    private val isConnected: (String) -> Boolean,
    private val focusedGatewayId: () -> String?,
) {
    private val _state = MutableStateFlow(I18nState())
    val state: StateFlow<I18nState> = _state.asStateFlow()

    private var syncJob: Job? = null
    private var generation = 0L

    init {
        restorePreferences()
    }

    /** Read the stored app language (`restoreI18nPreferences`). */
    fun restorePreferences() {
        val normalized = i18nNormalizeAppLocale(preferences.appLocale(), emptyList())
        _state.update { it.copy(selectedLocale = normalized, isRTL = i18nAppLocaleIsRtl(normalized)) }
    }

    /** Choose and persist the app language, then resync the packs from a connected gateway. */
    fun selectAppLocale(rawLocale: String) {
        val normalized = i18nNormalizeAppLocale(rawLocale, _state.value.availableLanguages.map { it.id })
        preferences.setAppLocale(normalized)
        _state.update {
            it.copy(
                selectedLocale = normalized,
                isRTL = i18nAppLocaleIsRtl(normalized),
                gatewayOverlay = emptyMap(),
                blockedLockedKeys = emptyList(),
                syncedLocale = null,
                gatewayTooOldMessage = null,
                lastError = null,
            )
        }
        cancelSync()
        val gatewayId = preferredConnectedGatewayId()
        if (gatewayId != null) {
            syncJob = scope.launch { syncLanguagePacks(gatewayId) }
        } else {
            _state.update { it.copy(isSyncing = false) }
        }
    }

    /** `i18n.languages`, then (for a non-English language) `i18n.catalog`, applied only while still current. */
    suspend fun syncLanguagePacks(gatewayId: String, surface: String? = null) {
        val target = i18nNormalizeAppLocale(_state.value.selectedLocale, emptyList())
        if (!isConnected(gatewayId)) return
        val gen = ++generation
        _state.update { it.copy(isSyncing = true, lastError = null, gatewayTooOldMessage = null) }
        fun current() = generation == gen && isConnected(gatewayId) && _state.value.selectedLocale == target
        fun stopIfOurs() {
            if (generation == gen) _state.update { it.copy(isSyncing = false) }
        }
        try {
            val languages = client.i18nLanguages(gatewayId, null)
            if (!current()) return stopIfOurs()
            _state.update {
                it.copy(
                    gatewayLanguages = languages.languages,
                    availableLanguages = i18nMergeAvailableLocales(languages.languages),
                )
            }
            if (target == "en") {
                _state.update {
                    it.copy(
                        gatewayOverlay = emptyMap(),
                        blockedLockedKeys = emptyList(),
                        syncedLocale = "en",
                        syncedGatewayId = gatewayId,
                        isSyncing = false,
                    )
                }
                return
            }
            val catalog = client.i18nCatalog(gatewayId, null, target, surface)
            if (!current()) return stopIfOurs()
            val filtered = i18nFilterOverlay(catalog.messages)
            _state.update {
                it.copy(
                    gatewayOverlay = filtered.filtered,
                    blockedLockedKeys = (catalog.blockedLockedKeys + filtered.blocked).toSortedSet().toList(),
                    syncedLocale = i18nNormalizeAppLocale(catalog.lang, emptyList()),
                    syncedGatewayId = gatewayId,
                    isSyncing = false,
                )
            }
        } catch (e: CancellationException) {
            stopIfOurs()
            throw e
        } catch (e: Exception) {
            if (!current()) return stopIfOurs()
            val message = e.chatMessage()
            _state.update {
                if (e.isGatewayTooOld()) {
                    it.copy(
                        isSyncing = false,
                        gatewayOverlay = emptyMap(),
                        gatewayTooOldMessage = "This gateway is too old to serve backend language packs ($message). " +
                            "Bundled desktop languages remain active.",
                    )
                } else {
                    it.copy(isSyncing = false, lastError = message)
                }
            }
        }
    }

    /** After a gateway connects: sync from it if no other gateway is the source already. */
    internal fun gatewayConnected(gatewayId: String) {
        val synced = _state.value.syncedGatewayId
        if (synced == null || synced == gatewayId) {
            scope.launch { syncLanguagePacks(gatewayId) }
        }
    }

    /**
     * Drop the gateway overlay when [gatewayId] was its source or no other gateway stays connected
     * (`resetI18nOnDisconnect`); `null` (shutdown) always clears. The chosen language is kept.
     */
    fun resetOnDisconnect(gatewayId: String? = null) {
        val shouldClear = gatewayId == null || _state.value.syncedGatewayId == gatewayId ||
            gateways().none { it.id != gatewayId && isConnected(it.id) }
        if (!shouldClear) return
        cancelSync()
        _state.update {
            it.copy(
                gatewayOverlay = emptyMap(),
                blockedLockedKeys = emptyList(),
                gatewayLanguages = emptyList(),
                availableLanguages = i18nBundledLocales(),
                syncedLocale = null,
                syncedGatewayId = null,
                gatewayTooOldMessage = null,
                lastError = null,
                isSyncing = false,
            )
        }
    }

    /** [key] in the app language (`localized`); locked security, billing and legal wording stays English. */
    fun localized(key: String, fallback: String? = null): String {
        val s = _state.value
        return i18nResolve(key, s.selectedLocale, s.gatewayOverlay, fallback)
    }

    fun isLockedEnglishOnlyKey(key: String): Boolean = i18nIsLockedEnglishOnlyKey(key)

    val lockedEnglishOnlyKeys: List<String> get() = i18nLockedEnglishOnlyKeys()

    private fun cancelSync() {
        syncJob?.cancel()
        syncJob = null
        generation++
    }

    private fun preferredConnectedGatewayId(): String? =
        focusedGatewayId()?.takeIf(isConnected) ?: gateways().firstOrNull { isConnected(it.id) }?.id
}

/** The gateway rejected a newer RPC or REST route (`-32601` / missing endpoint), `HermesAppModel+I18n.swift:211-227`. */
internal fun Exception.isGatewayTooOld(): Boolean {
    if (this is HermesException.Rpc && code == -32601L) return true
    if (this is HermesException.Unavailable) return true
    val msg = chatMessage()
    return msg.contains("gateway is too old", ignoreCase = true) ||
        msg.contains("method not found", ignoreCase = true) ||
        msg.contains("-32601")
}
