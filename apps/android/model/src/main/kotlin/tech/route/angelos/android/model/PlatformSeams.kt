package tech.route.angelos.android.model

import java.io.File
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.map

enum class ThemeMode {
    System,
    Light,
    Dark,
}

/** Platform preferences (DataStore/SharedPreferences in `:app`, in-memory in JVM tests). */
interface Preferences {
    val themeMode: StateFlow<ThemeMode>
    val useDynamicColor: StateFlow<Boolean>
    val defaultOperatorName: StateFlow<String>
    val notificationPreferences: StateFlow<NotificationPreferences>

    /**
     * "Hide Nous Research models" (Settings ▸ General): this device's pickers leave that
     * provider out. Off until chosen; it is never sent to a gateway.
     */
    val hideNousModels: StateFlow<Boolean>

    fun setThemeMode(mode: ThemeMode)
    fun setUseDynamicColor(enabled: Boolean)
    fun setDefaultOperatorName(name: String)
    fun setNotificationPreferences(preferences: NotificationPreferences)
    fun setHideNousModels(hidden: Boolean)

    fun dismissedRepoRoots(gatewayId: String, profile: String): Set<String> = emptySet()
    fun addDismissedRepoRoots(gatewayId: String, profile: String, roots: Collection<String>) = Unit

    fun workspacePreferencesJson(): String? = null
    fun setWorkspacePreferencesJson(json: String) = Unit

    /** The bot-to-bot relay switch (`botRelayEnabled`, off by default). */
    fun botRelayEnabled(): Boolean = false
    fun setBotRelayEnabled(enabled: Boolean) = Unit

    /** The chosen app language (`hermes.app.locale`); `null` until one is chosen. */
    fun appLocale(): String? = null
    fun setAppLocale(locale: String) = Unit

    /** The sites whose links in a chat open without asking (`trusted_link_sites`, [TrustedLinks]). */
    fun trustedLinkSites(): Set<String> = emptySet()
    fun setTrustedLinkSites(sites: Set<String>) = Unit

    /** The permission onboarding's progress ([PermissionOnboarding]); a fresh install has none. */
    fun permissionOnboarding(): PermissionOnboardingRecord = PermissionOnboardingRecord()
    fun setPermissionOnboarding(record: PermissionOnboardingRecord) = Unit
}

/** Outcome of saving an exported file through the platform file picker (`FileSaver`). */
sealed interface FileSaveOutcome {
    data class Saved(val location: String) : FileSaveOutcome
    data object Cancelled : FileSaveOutcome
    data class Failed(val message: String) : FileSaveOutcome
}

/** Platform seam for saving exported files (SAF `ACTION_CREATE_DOCUMENT` in `:app`, fake in JVM tests). */
fun interface FileSaver {
    suspend fun save(data: ByteArray, suggestedName: String, contentType: String): FileSaveOutcome

    /**
     * Saves a file too large to hold in memory: asks where first, then [produce] writes it (a
     * download, which may fail or be cancelled), then it is copied there. This default reads it
     * whole; the platform's streams it, and deletes the document it created when [produce] fails.
     */
    suspend fun saveFile(suggestedName: String, contentType: String, produce: suspend () -> File): FileSaveOutcome =
        save(produce().readBytes(), suggestedName, contentType)
}

/** Platform seam for offering a file to another app (`FileProvider` and `ACTION_SEND` in `:app`). */
interface FileSharer {
    /** Where copies to share are written: with the downloads folder, the only folders the app shares. */
    val folder: File

    /**
     * Offers [file], inside [folder] or [ChatController.downloadsRoot], to the app the user picks;
     * throws when it cannot.
     */
    fun share(file: File, displayName: String, contentType: String)
}

/** Platform seam for opening a downloaded file in another app (`FileProvider` and `ACTION_VIEW` in `:app`). */
fun interface FileOpener {
    /**
     * Opens [file], inside [ChatController.downloadsRoot], with an app the user picks, read-only;
     * `false` when no app on the device opens [contentType]. Throws when it cannot ask.
     */
    fun open(file: File, displayName: String, contentType: String): Boolean
}

/** Platform seam for the device's public Downloads folder (`MediaStore.Downloads` in `:app`, no permission needed). */
fun interface PublicDownloads {
    /** Copies [file] into Downloads/Angelos as [displayName]; answers where it went, for the notice. Throws when it cannot. */
    suspend fun save(file: File, displayName: String, contentType: String): String
}

/** Connectivity transition emitted by [Connectivity] and [ConnectivityTracker]. */
sealed interface ConnectivityEvent {
    val online: Boolean
    data class Initial(override val online: Boolean) : ConnectivityEvent
    data class Changed(override val online: Boolean) : ConnectivityEvent
}

/**
 * Pure state machine turning `ConnectivityManager` `onAvailable`/`onLost` callbacks into distinct
 * online/offline transitions without swallowing the first `onAvailable` after an offline launch or
 * emitting false offline states during Wi-Fi/cellular handoffs.
 */
class ConnectivityTracker(initialOnline: Boolean, initialNetworkKey: Any? = null) {
    var isOnline: Boolean = initialOnline
        private set
    private var currentNetworkKey: Any? = initialNetworkKey

    fun initialEvent(): ConnectivityEvent.Initial = ConnectivityEvent.Initial(isOnline)

    fun onAvailable(networkKey: Any): ConnectivityEvent.Changed? {
        val changed = !isOnline || (currentNetworkKey != null && currentNetworkKey != networkKey)
        currentNetworkKey = networkKey
        isOnline = true
        return if (changed) ConnectivityEvent.Changed(online = true) else null
    }

    fun onLost(networkKey: Any): ConnectivityEvent.Changed? {
        if (currentNetworkKey != null && currentNetworkKey != networkKey) {
            return null
        }
        if (!isOnline) {
            currentNetworkKey = null
            return null
        }
        currentNetworkKey = null
        isOnline = false
        return ConnectivityEvent.Changed(online = false)
    }
}

/** Platform connectivity observer (`ConnectivityManager` in `:app`, no-op/fake in JVM tests). */
interface Connectivity {
    val networkChanges: Flow<Unit> get() = emptyFlow()
    val events: Flow<ConnectivityEvent>
        get() = networkChanges.map { ConnectivityEvent.Changed(online = true) }
}

/**
 * The on-device chat cache's storage: named byte slots that the platform keeps encrypted at rest
 * (an AndroidKeyStore AES-GCM key in `:app`, memory in JVM tests). Every call may touch disk or the
 * Keystore, so [ChatCache] makes them on its IO lane only. Nothing here throws: an unreadable slot
 * (missing or invalidated key, failed tag, corrupt or foreign blob) reads as `null` and is deleted.
 */
interface ChatCacheStore {
    fun read(slot: String): ByteArray?

    /** `false` when the bytes could not be stored; the slot then holds nothing. */
    fun write(slot: String, value: ByteArray): Boolean

    fun delete(slot: String)

    /** Deletes every slot and the key that sealed them; returns the bytes freed. */
    fun clear(): Long

    /** The bytes the cache takes on disk. */
    fun sizeBytes(): Long
}

/** No cache: every read misses and nothing is kept. */
object NoChatCacheStore : ChatCacheStore {
    override fun read(slot: String): ByteArray? = null
    override fun write(slot: String, value: ByteArray): Boolean = false
    override fun delete(slot: String) = Unit
    override fun clear(): Long = 0
    override fun sizeBytes(): Long = 0
}

/** A [ChatCacheStore] in memory, for tests. */
class InMemoryChatCacheStore : ChatCacheStore {
    private val stored = java.util.concurrent.ConcurrentHashMap<String, ByteArray>()

    /** What each slot holds now. */
    val slots: Map<String, ByteArray> get() = stored.toMap()

    override fun read(slot: String): ByteArray? = stored[slot]?.copyOf()

    override fun write(slot: String, value: ByteArray): Boolean {
        stored[slot] = value.copyOf()
        return true
    }

    override fun delete(slot: String) {
        stored.remove(slot)
    }

    override fun clear(): Long {
        val freed = sizeBytes()
        stored.clear()
        return freed
    }

    override fun sizeBytes(): Long = stored.values.sumOf { it.size.toLong() }
}

class InMemoryPreferences(
    initialThemeMode: ThemeMode = ThemeMode.System,
    initialDynamicColor: Boolean = false,
    initialOperatorName: String = "Operator",
    initialNotificationPreferences: NotificationPreferences = NotificationPreferences(),
    initialHideNousModels: Boolean = false,
    permissionOnboarding: PermissionOnboardingRecord = PermissionOnboardingRecord(),
) : Preferences {
    private val _themeMode = MutableStateFlow(initialThemeMode)
    override val themeMode: StateFlow<ThemeMode> = _themeMode.asStateFlow()

    private val _useDynamicColor = MutableStateFlow(initialDynamicColor)
    override val useDynamicColor: StateFlow<Boolean> = _useDynamicColor.asStateFlow()

    private val _defaultOperatorName = MutableStateFlow(initialOperatorName)
    override val defaultOperatorName: StateFlow<String> = _defaultOperatorName.asStateFlow()

    private val _notificationPreferences = MutableStateFlow(initialNotificationPreferences)
    override val notificationPreferences: StateFlow<NotificationPreferences> = _notificationPreferences.asStateFlow()

    private val _hideNousModels = MutableStateFlow(initialHideNousModels)
    override val hideNousModels: StateFlow<Boolean> = _hideNousModels.asStateFlow()

    private val dismissedRepos = mutableMapOf<String, Set<String>>()
    private var workspacePrefsJson: String? = null
    private var relayEnabled = false
    private var locale: String? = null
    private var trustedSites = emptySet<String>()
    private var onboarding = permissionOnboarding

    override fun setThemeMode(mode: ThemeMode) {
        _themeMode.value = mode
    }

    override fun setUseDynamicColor(enabled: Boolean) {
        _useDynamicColor.value = enabled
    }

    override fun setDefaultOperatorName(name: String) {
        _defaultOperatorName.value = name
    }

    override fun setNotificationPreferences(preferences: NotificationPreferences) {
        _notificationPreferences.value = preferences
    }

    override fun setHideNousModels(hidden: Boolean) {
        _hideNousModels.value = hidden
    }

    override fun dismissedRepoRoots(gatewayId: String, profile: String): Set<String> =
        dismissedRepos["$gatewayId|$profile"].orEmpty()

    override fun addDismissedRepoRoots(gatewayId: String, profile: String, roots: Collection<String>) {
        if (roots.isEmpty()) return
        val key = "$gatewayId|$profile"
        dismissedRepos[key] = dismissedRepos[key].orEmpty() + roots
    }

    override fun workspacePreferencesJson(): String? = workspacePrefsJson

    override fun setWorkspacePreferencesJson(json: String) {
        workspacePrefsJson = json
    }

    override fun botRelayEnabled(): Boolean = relayEnabled

    override fun setBotRelayEnabled(enabled: Boolean) {
        relayEnabled = enabled
    }

    override fun appLocale(): String? = locale

    override fun setAppLocale(locale: String) {
        this.locale = locale
    }

    override fun trustedLinkSites(): Set<String> = trustedSites

    override fun setTrustedLinkSites(sites: Set<String>) {
        trustedSites = sites.toSet()
    }

    override fun permissionOnboarding(): PermissionOnboardingRecord = onboarding

    override fun setPermissionOnboarding(record: PermissionOnboardingRecord) {
        onboarding = record
    }
}

object NoOpConnectivity : Connectivity {
    override val networkChanges: Flow<Unit> = emptyFlow()
}
