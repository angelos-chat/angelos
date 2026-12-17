package tech.route.angelos.android.platform

import android.app.LocaleManager
import android.content.Context
import android.content.SharedPreferences
import android.os.LocaleList
import androidx.core.content.edit
import tech.route.angelos.android.model.NotificationPreferences
import tech.route.angelos.android.model.PermissionOnboardingRecord
import tech.route.angelos.android.model.PermissionStep
import tech.route.angelos.android.model.Preferences
import tech.route.angelos.android.core.i18nNormalizeAppLocale
import tech.route.angelos.android.model.ThemeMode
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** App-private [Preferences] backed by [SharedPreferences] (excluded from backup/transfer). */
class AndroidPreferences(context: Context) : Preferences {
    private val appContext: Context = context.applicationContext ?: context
    private val prefs: SharedPreferences =
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val localeManager: LocaleManager? = context.getSystemService(LocaleManager::class.java)

    private val _themeMode = MutableStateFlow(readThemeMode())
    override val themeMode: StateFlow<ThemeMode> = _themeMode.asStateFlow()

    // Off unless the user turned it on: the brand palette is the default; a stored choice stays.
    private val _useDynamicColor = MutableStateFlow(prefs.getBoolean(KEY_DYNAMIC_COLOR, false))
    override val useDynamicColor: StateFlow<Boolean> = _useDynamicColor.asStateFlow()

    private val _defaultOperatorName = MutableStateFlow(
        prefs.getString(KEY_OPERATOR_NAME, DEFAULT_OPERATOR) ?: DEFAULT_OPERATOR,
    )
    override val defaultOperatorName: StateFlow<String> = _defaultOperatorName.asStateFlow()

    private val _notificationPreferences = MutableStateFlow(readNotificationPreferences())
    override val notificationPreferences: StateFlow<NotificationPreferences> =
        _notificationPreferences.asStateFlow()

    private val _hideNousModels = MutableStateFlow(prefs.getBoolean(KEY_HIDE_NOUS_MODELS, false))
    override val hideNousModels: StateFlow<Boolean> = _hideNousModels.asStateFlow()

    override fun setHideNousModels(hidden: Boolean) {
        _hideNousModels.value = hidden
        prefs.edit { putBoolean(KEY_HIDE_NOUS_MODELS, hidden) }
    }

    override fun setThemeMode(mode: ThemeMode) {
        _themeMode.value = mode
        prefs.edit { putString(KEY_THEME_MODE, mode.name) }
    }

    override fun setUseDynamicColor(enabled: Boolean) {
        _useDynamicColor.value = enabled
        prefs.edit { putBoolean(KEY_DYNAMIC_COLOR, enabled) }
    }

    override fun setDefaultOperatorName(name: String) {
        _defaultOperatorName.value = name
        prefs.edit { putString(KEY_OPERATOR_NAME, name) }
    }

    override fun setNotificationPreferences(preferences: NotificationPreferences) {
        _notificationPreferences.value = preferences
        prefs.edit {
            putBoolean(KEY_NOTIFICATIONS_ENABLED, preferences.enabled)
            putBoolean(KEY_NOTIFICATIONS_SOUND, preferences.soundEnabled)
            putBoolean(KEY_NOTIFICATIONS_BADGE, preferences.dockBadgeEnabled)
            putBoolean(KEY_NOTIFICATIONS_REPLIES, preferences.repliesEnabled)
            putBoolean(KEY_STAY_CONNECTED, preferences.stayConnected)
        }
    }

    override fun dismissedRepoRoots(gatewayId: String, profile: String): Set<String> =
        prefs.getStringSet(dismissedReposKey(gatewayId, profile), emptySet())?.toSet().orEmpty()

    override fun addDismissedRepoRoots(gatewayId: String, profile: String, roots: Collection<String>) {
        if (roots.isEmpty()) return
        val key = dismissedReposKey(gatewayId, profile)
        val merged = dismissedRepoRoots(gatewayId, profile) + roots
        prefs.edit { putStringSet(key, merged) }
    }

    override fun workspacePreferencesJson(): String? =
        prefs.getString(KEY_WORKSPACE_PREFERENCES, null)

    override fun setWorkspacePreferencesJson(json: String) {
        prefs.edit { putString(KEY_WORKSPACE_PREFERENCES, json) }
    }

    override fun trustedLinkSites(): Set<String> =
        prefs.getStringSet(KEY_TRUSTED_LINK_SITES, emptySet())?.toSet().orEmpty()

    override fun setTrustedLinkSites(sites: Set<String>) {
        prefs.edit { putStringSet(KEY_TRUSTED_LINK_SITES, sites.toSet()) }
    }

    override fun botRelayEnabled(): Boolean = prefs.getBoolean(KEY_BOT_RELAY, false)

    override fun setBotRelayEnabled(enabled: Boolean) {
        prefs.edit { putBoolean(KEY_BOT_RELAY, enabled) }
    }

    override fun permissionOnboarding(): PermissionOnboardingRecord = PermissionOnboardingRecord(
        completed = prefs.getBoolean(KEY_ONBOARDING_COMPLETED, false),
        handled = readSteps(KEY_ONBOARDING_HANDLED),
        requested = readSteps(KEY_ONBOARDING_REQUESTED),
    )

    override fun setPermissionOnboarding(record: PermissionOnboardingRecord) {
        prefs.edit {
            putBoolean(KEY_ONBOARDING_COMPLETED, record.completed)
            putStringSet(KEY_ONBOARDING_HANDLED, record.handled.map { it.name }.toSet())
            putStringSet(KEY_ONBOARDING_REQUESTED, record.requested.map { it.name }.toSet())
        }
    }

    private fun readSteps(key: String): Set<PermissionStep> =
        prefs.getStringSet(key, emptySet()).orEmpty().mapNotNull { name ->
            PermissionStep.entries.firstOrNull { it.name == name }
        }.toSet()

    /**
     * The app language is the platform's per-app language (`LocaleManager`, which persists it and
     * which the system's App languages screen also sets); with none chosen, the locale the app's
     * resources resolve in, so the model's language and layout direction match the strings shown.
     */
    override fun appLocale(): String? {
        val chosen = runCatching { localeManager?.applicationLocales }.getOrNull()?.takeUnless { it.isEmpty }?.get(0)
        return appLanguageTag(chosen ?: appContext.resources.configuration.locales.get(0) ?: return null)
    }

    override fun setAppLocale(locale: String) {
        // The activity is recreated in the new locale; the process-scoped model keeps its state.
        runCatching { localeManager?.applicationLocales = LocaleList.forLanguageTags(locale) }
    }

    private fun dismissedReposKey(gatewayId: String, profile: String): String =
        "$KEY_DISMISSED_REPOS_PREFIX$gatewayId|$profile"

    private fun readThemeMode(): ThemeMode {
        val raw = prefs.getString(KEY_THEME_MODE, null) ?: return ThemeMode.System
        return ThemeMode.entries.firstOrNull { it.name == raw } ?: ThemeMode.System
    }

    private fun readNotificationPreferences(): NotificationPreferences = NotificationPreferences(
        enabled = prefs.getBoolean(KEY_NOTIFICATIONS_ENABLED, true),
        soundEnabled = prefs.getBoolean(KEY_NOTIFICATIONS_SOUND, true),
        dockBadgeEnabled = prefs.getBoolean(KEY_NOTIFICATIONS_BADGE, true),
        repliesEnabled = prefs.getBoolean(KEY_NOTIFICATIONS_REPLIES, true),
        stayConnected = prefs.getBoolean(KEY_STAY_CONNECTED, false),
    )

    companion object {
        /** Read by [BootReceiver] before the model exists. */
        fun stayConnected(context: android.content.Context): Boolean =
            context.getSharedPreferences(PREFS_NAME, android.content.Context.MODE_PRIVATE).getBoolean(KEY_STAY_CONNECTED, false)

        /** True when `gateways.json` exists with saved gateways and every one of them is paused (D2). */
        internal fun allGatewaysPaused(context: Context): Boolean {
            val file = java.io.File(context.noBackupFilesDir, "gateways.json")
            if (!file.isFile) return false
            return runCatching {
                val gateways = org.json.JSONObject(file.readText()).optJSONArray("gateways") ?: return false
                gateways.length() > 0 && (0 until gateways.length()).all { i ->
                    gateways.optJSONObject(i)?.optBoolean("paused", false) == true
                }
            }.getOrDefault(false)
        }

        /** Whether boot/reclaim should start or keep the stay-connected foreground service. */
        fun shouldStayConnected(context: Context): Boolean =
            stayConnected(context) && !allGatewaysPaused(context)

        private const val PREFS_NAME = "talarim_preferences"
        private const val KEY_THEME_MODE = "theme_mode"
        private const val KEY_DYNAMIC_COLOR = "use_dynamic_color"
        private const val KEY_OPERATOR_NAME = "default_operator_name"
        private const val KEY_NOTIFICATIONS_ENABLED = "notification.preferences.enabled"
        private const val KEY_NOTIFICATIONS_SOUND = "notification.preferences.sound_enabled"
        private const val KEY_NOTIFICATIONS_BADGE = "notification.preferences.dock_badge_enabled"
        private const val KEY_NOTIFICATIONS_REPLIES = "notification.preferences.replies_enabled"
        private const val KEY_STAY_CONNECTED = "notification.preferences.stay_connected"
        private const val KEY_DISMISSED_REPOS_PREFIX = "dismissed_repo_roots:"
        private const val KEY_WORKSPACE_PREFERENCES = "hermes.workspace.preferences"
        private const val KEY_BOT_RELAY = "botRelayEnabled"
        private const val KEY_HIDE_NOUS_MODELS = "hide_nous_models"
        private const val KEY_TRUSTED_LINK_SITES = "trusted_link_sites"
        private const val KEY_ONBOARDING_COMPLETED = "permission_onboarding.completed"
        private const val KEY_ONBOARDING_HANDLED = "permission_onboarding.handled"
        private const val KEY_ONBOARDING_REQUESTED = "permission_onboarding.requested"
        private const val DEFAULT_OPERATOR = "Operator"
    }
}

/**
 * [locale] as an app-language tag: the full tag when desktop's aliases know it (`zh-TW`, `ar-EG`),
 * else its bare language when that is bundled (`ar-MA` → `ar`), else the full tag.
 */
internal fun appLanguageTag(locale: Locale): String {
    val tag = locale.toLanguageTag()
    if (i18nNormalizeAppLocale(tag, emptyList()) != "en" || locale.language == "en") return tag
    return locale.language.takeIf { i18nNormalizeAppLocale(it, emptyList()) != "en" } ?: tag
}
