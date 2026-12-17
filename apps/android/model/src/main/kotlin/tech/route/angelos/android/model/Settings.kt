package tech.route.angelos.android.model

import tech.route.angelos.android.core.SettingsGroup
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.SettingsPageInfo
import tech.route.angelos.android.core.SettingsPlatform
import tech.route.angelos.android.core.SettingsScope
import tech.route.angelos.android.core.safeExternalBrowserUrl
import tech.route.angelos.android.core.settingsPageIds
import tech.route.angelos.android.core.settingsPageInfo
import tech.route.angelos.android.core.settingsTree
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/**
 * What Settings' pages host (`HermesAppModel+Settings.swift:5-117`, desktop
 * `app/settings/index.tsx`): the gateway list, this device's own choices, the 8 configuration
 * sections, Providers & OAuth, API Keys & Env, the curator, the Vault and the gateway profile's
 * automation pages (Scheduled jobs, Messaging, Webhooks) and Billing. A page not built on Android
 * has no row ([SettingsHome.available]); the memory provider is the one part of Memory & curator not built.
 * [SshHostKeys] is Android's own. Each pane is a section of one [SettingsPage].
 */
enum class SettingsPaneId(
    val label: String,
    /** Upstream config section id when this pane hosts schema-driven fields (`constants.ts:710-870`). */
    val configSectionId: String? = null,
) {
    Gateways("Gateways"),
    SshHostKeys("SSH host keys"),
    General("General"),
    Notifications("Notifications"),
    Permissions("Permissions"),
    TrustedSites("Trusted sites"),
    Storage("Storage"),
    Models("Models"),
    Providers("Providers & OAuth"),
    Keys("API Keys & Env"),
    ConfigModel("Model & Agents", "model"),
    ConfigChat("Chat", "chat"),
    ConfigWorkspace("Workspace", "workspace"),
    ConfigSafety("Safety", "safety"),
    ConfigBrowser("Browser", "browser"),
    ConfigMemory("Memory & Context", "memory"),
    ConfigVoice("Voice", "voice"),
    ConfigAdvanced("Advanced", "advanced"),
    Profiles("Profiles"),
    Curator("Skill Curator"),
    Delegation("Delegation"),
    Cron("Scheduled jobs"),
    Messaging("Messaging"),
    Webhooks("Webhooks"),
    BotRelay("Bot relay"),
    Vault("Vault"),
    Billing("Billing"),
    About("About"),
    ;

    /** Panes that read and write one gateway profile, under the page's scope selector. */
    val isScoped: Boolean get() = page.isScoped

    /** Panes holding secret fields: shown under `FLAG_SECURE` (ANDROID-PLAN §6.8). */
    val holdsSecrets: Boolean get() = this == Providers || this == Keys || this == Vault

    /** The sub-page that hosts this pane as one of its sections. */
    val page: SettingsPage
        get() = when (this) {
            Gateways -> SettingsPage.Gateways
            SshHostKeys -> SettingsPage.SshHostKeys
            General -> SettingsPage.General
            Notifications -> SettingsPage.Notifications
            Permissions -> SettingsPage.Permissions
            TrustedSites -> SettingsPage.TrustedSites
            Storage -> SettingsPage.Storage
            Models -> SettingsPage.Models
            Providers, Keys -> SettingsPage.ProvidersAndKeys
            ConfigModel, ConfigChat, ConfigWorkspace, ConfigSafety, ConfigBrowser, ConfigMemory, ConfigVoice,
            ConfigAdvanced,
            -> SettingsPage.Configuration
            Profiles -> SettingsPage.Profiles
            Curator -> SettingsPage.MemoryAndCurator
            Delegation -> SettingsPage.Delegation
            Cron -> SettingsPage.ScheduledJobs
            Messaging -> SettingsPage.Messaging
            Webhooks -> SettingsPage.Webhooks
            BotRelay -> SettingsPage.BotRelay
            Vault -> SettingsPage.Vault
            Billing -> SettingsPage.Billing
            About -> SettingsPage.About
        }

    companion object {
        val configPanes: List<SettingsPaneId> = entries.filter { it.configSectionId != null }
    }
}

/**
 * Settings' sub-pages: the rows of the core's one tree ([SettingsHome]) that Android has built,
 * each hosting its panes as [sections]. Capabilities and Status & usage are rows too, but open
 * screens of their own ([SettingsHome.destination]).
 */
enum class SettingsPage(val id: SettingsPageId) {
    /** Add, edit, delete, focus. */
    Gateways(SettingsPageId.GATEWAYS),
    SshHostKeys(SettingsPageId.SSH_HOST_KEYS),

    /** Theme, wallpaper colours, the default operator name, the app language and Hide Nous. */
    General(SettingsPageId.GENERAL),
    Notifications(SettingsPageId.NOTIFICATIONS),
    Permissions(SettingsPageId.PERMISSIONS),
    TrustedSites(SettingsPageId.TRUSTED_SITES),
    Storage(SettingsPageId.STORAGE),

    /** The main model, the auxiliary tasks' models and Mixture of Agents. */
    Models(SettingsPageId.MODELS),
    ProvidersAndKeys(SettingsPageId.PROVIDERS_AND_KEYS),

    /** The agent's 8 configuration sections. */
    Configuration(SettingsPageId.CONFIGURATION),

    /** The gateway's agent profiles: it reads the scope's gateway, whatever its profile. */
    Profiles(SettingsPageId.PROFILES),

    /** The skill curator (once a Command Center tab); the memory provider is not built here. */
    MemoryAndCurator(SettingsPageId.MEMORY_AND_CURATOR),

    /** Where subagents run, the model routes and profile routes they take, and what runs now. */
    Delegation(SettingsPageId.DELEGATION),

    /** Cron jobs and blueprints: create, edit, pause, run now, stop, delete. */
    ScheduledJobs(SettingsPageId.SCHEDULED_JOBS),

    /** The platforms the agent talks on (Telegram, Discord…), Team Relay links and DM pairing. */
    Messaging(SettingsPageId.MESSAGING),

    /** Signed routes other services call to start the agent; a new one's secret shows once. */
    Webhooks(SettingsPageId.WEBHOOKS),
    BotRelay(SettingsPageId.BOT_RELAY),
    Vault(SettingsPageId.VAULT),

    /** The Nous Portal account's credits and plan: top-ups, Auto-Reload, plan changes. Moves real money. */
    Billing(SettingsPageId.BILLING),
    About(SettingsPageId.ABOUT),
    ;

    /** The panes this page hosts, in the order it shows them. */
    val sections: List<SettingsPaneId>
        get() = when (this) {
            ProvidersAndKeys -> listOf(SettingsPaneId.Providers, SettingsPaneId.Keys)
            Configuration -> SettingsPaneId.configPanes
            else -> SettingsPaneId.entries.filter { it.page == this }
        }

    private val info: SettingsPageInfo get() = SettingsHome.info(id)

    /** A page reading one gateway profile (the core's scope): the scope selector sits at its top. */
    val isScoped: Boolean get() = info.scope == SettingsScope.GATEWAY

    /** A page the core marks as holding secrets: the whole page is under `FLAG_SECURE` while it is shown. */
    val holdsSecrets: Boolean get() = info.holdsSecrets

    /** Its scope bar picks only the gateway (`AdminGatewaySection`): Profiles lists every profile of one. */
    val picksGatewayOnly: Boolean get() = this == Profiles

    /** Several full panes, one open at a time under its header; one pane fills the page. */
    val folds: Boolean get() = sections.size > 1

    companion object {
        fun of(id: SettingsPageId): SettingsPage? = entries.firstOrNull { it.id == id }
    }
}

/**
 * Settings' main page: the core's tree for the pages Android has built (`settingsTree`), so the
 * three apps show the same groups in the same order. Read once; the core is pure.
 */
object SettingsHome {
    /** The rows Android has: its sub-pages, and the two screens under Settings. */
    val available: List<SettingsPageId> =
        SettingsPage.entries.map { it.id } + listOf(SettingsPageId.CAPABILITIES, SettingsPageId.STATUS_AND_USAGE)

    val groups: List<SettingsGroup> by lazy { settingsTree(SettingsPlatform.ANDROID, available) }

    private val infos: Map<SettingsPageId, SettingsPageInfo> by lazy {
        settingsPageIds().associateWith { settingsPageInfo(it) }
    }

    fun info(id: SettingsPageId): SettingsPageInfo = infos.getValue(id)

    /** The screen a row opens instead of a sub-page: Capabilities, and Command Center for Status & usage. */
    fun destination(id: SettingsPageId): AppDestination? = when (id) {
        SettingsPageId.CAPABILITIES -> AppDestination.Capabilities
        SettingsPageId.STATUS_AND_USAGE -> AppDestination.CommandCenter
        else -> null
    }
}

/** One row of the scope selector: a profile on one connected gateway (`capabilityScopeOptions`). */
data class SettingsScopeOption(val scope: ProfileScope, val label: String) {
    val id: String get() = scope.id
}

/** The shell's own state: where Settings is and which gateway profile its panes read. */
data class SettingsShellState(
    /** The pane last opened: the section its page shows open. `null` once that section is folded. */
    val selectedPane: SettingsPaneId? = SettingsPaneId.Gateways,
    /** The sub-page beside the main page on a wide window, and in its place on a phone while [pageOpen]. */
    val page: SettingsPage = SettingsPage.Gateways,
    /** A phone shows [page] rather than the main page. */
    val pageOpen: Boolean = false,
    val scope: ProfileScope? = null,
    val searchQuery: String = "",
    /** The Settings destination is on screen. */
    val shown: Boolean = false,
    /**
     * One item of [page] open over its list (a webhook's name, a job's id): the iOS list's pushed
     * detail. Back closes it before it leaves the page; leaving the page or the scope drops it.
     */
    val detail: String? = null,
    /** A wide window shows [page] beside the main page whatever [pageOpen] says (the screen sets it). */
    val pageBesideList: Boolean = false,
) {
    /** The section of [page] that is open, if any. */
    val openSection: SettingsPaneId? get() = selectedPane?.takeIf { it.page == page }

    /**
     * [pane] is on screen: Settings is shown, its sub-page is in view (open on a phone, beside the
     * main page on a wide window, as `SettingsScreen` lays it out) and [pane] is that page's open section.
     */
    fun shows(pane: SettingsPaneId): Boolean = shown && (pageOpen || pageBesideList) && openSection == pane
}

/** Opens an already-validated `http`/`https` URL outside the app (a Custom Tab on Android). */
fun interface ExternalBrowser {
    fun open(url: String): Boolean
}

/** Cancellation and generation bookkeeping (`SettingsTasks`). */
class SettingsTasks {
    /** Incremented whenever the scope changes, so stale in-flight responses are dropped. */
    var generation = 0
    var oauthPollJob: Job? = null
    val revealTimeouts = mutableMapOf<String, Job>()
}

/**
 * The Settings destination (`HermesAppModel+Settings.swift`): the scope header and its race
 * guards, and the panes' controllers. Every pane request remembers the [ProfileScope] and
 * [SettingsTasks.generation] it started under and drops its answer unless [stillScoped]; every
 * write goes to [writeScope], which never moves to another gateway or profile.
 *
 * Secrets (Owner Decision 3) live only in the panes' in-memory drafts, which clear on submit,
 * cancel, leaving the pane, a scope switch and closing Settings.
 */
class SettingsController internal constructor(internal val chat: ChatController) {
    internal val client get() = chat.client
    internal val tasks = SettingsTasks()

    private val _shell = MutableStateFlow(SettingsShellState())
    val shell: StateFlow<SettingsShellState> = _shell.asStateFlow()

    /** Where validated OAuth, docs and portal links open (a Custom Tab on Android, fake in tests). */
    var browser: ExternalBrowser? = null

    val config = SettingsConfigController(this)
    val models = SettingsModelsController(this)
    val providers = SettingsProvidersController(this)
    val profiles = SettingsProfilesController(this)
    val vault = SettingsVaultController(this)
    val curator = SettingsCuratorController(this)
    val delegation = SettingsDelegationController(this)
    val cron = SettingsCronController(this)
    val messaging = SettingsMessagingController(this)
    val webhooks = SettingsWebhooksController(this)
    val billing = SettingsBillingController(this)

    init {
        // A step-up's code and page arrive as a gateway event (`billing.step_up.verification`).
        chat.billingStepUpVerification = billing::stepUpVerification
    }

    val scope: ProfileScope? get() = _shell.value.scope

    /** Every connected (gateway, profile), the focused gateway first (`settingsScopeOptions`). */
    val scopeOptions: List<SettingsScopeOption>
        get() {
            val ordered = chat.gateways().filter { chat.isConnected(it.id) }.sortedBy { if (it.isActive) 0 else 1 }
            val several = ordered.size > 1
            return ordered.flatMap { gateway ->
                val names = chat.profiles(gateway.id).map { it.name }.distinct().ifEmpty { listOf("default") }
                names.map { name ->
                    SettingsScopeOption(ProfileScope(gateway.id, name), if (several) "${gateway.name} · $name" else name)
                }
            }
        }

    /** Points the scope at a connected one when possible (`ensureSettingsScope`). */
    fun ensureScope(): ProfileScope? {
        val options = scopeOptions.map { it.scope }
        val current = _shell.value.scope
        if (current != null && current in options) return current
        val next = options.firstOrNull()
        if (next != current) selectScope(next)
        return _shell.value.scope
    }

    /**
     * The scope a write may target: the current one if it is still connected, else `null`. Unlike
     * [ensureScope] it never switches, so a write confirmed for gateway A can't land on B.
     */
    fun writeScope(): ProfileScope? {
        val current = _shell.value.scope ?: return null
        return current.takeIf { c -> scopeOptions.any { it.scope == c } }
    }

    /** Switch the target gateway profile (`selectSettingsScope`), dropping stale drafts and answers. */
    fun selectScope(next: ProfileScope?) {
        if (_shell.value.scope == next) return
        val sameGateway = _shell.value.scope?.gatewayId == next?.gatewayId
        tasks.generation += 1
        tasks.oauthPollJob?.cancel()
        tasks.oauthPollJob = null
        _shell.update { it.copy(scope = next, detail = null) }
        config.clearForScopeSwitch()
        models.clearForScopeSwitch()
        providers.clearForScopeSwitch()
        vault.clearForScopeSwitch()
        curator.clearForScopeSwitch()
        delegation.clearForScopeSwitch()
        cron.clearForScopeSwitch()
        messaging.clearForScopeSwitch()
        webhooks.clearForScopeSwitch()
        billing.clearForScopeSwitch(next)
        profiles.clearForScopeSwitch(sameGateway)
    }

    /** Each connected gateway once (id to name), for a page that picks only the gateway. */
    val gatewayOptions: List<Pair<String, String>>
        get() = scopeOptions.map { it.scope.gatewayId }.distinct().map { id ->
            id to (chat.gateways().firstOrNull { it.id == id }?.name ?: id)
        }

    /** Point Settings at another gateway: at the profile of the same name there, else its first (`selectSettingsGateway`). */
    fun selectGateway(gatewayId: String) {
        val current = _shell.value.scope
        if (current?.gatewayId == gatewayId) return
        val scopes = scopeOptions.map { it.scope }.filter { it.gatewayId == gatewayId }
        val first = scopes.firstOrNull() ?: return
        selectScope(scopes.firstOrNull { it.profile == current?.profile } ?: first)
    }

    fun stillScoped(scope: ProfileScope, generation: Int): Boolean =
        tasks.generation == generation && _shell.value.scope == scope

    fun setSearchQuery(query: String) = _shell.update { it.copy(searchQuery = query) }

    /**
     * Show a pane (and optionally a scope): its sub-page, with that section open, clearing what
     * the other panes hold (`openSettingsPane`). Every "open Settings at X" lands here.
     */
    fun openPane(pane: SettingsPaneId, scope: ProfileScope? = null) {
        if (scope != null) selectScope(scope)
        handlePaneChanged(pane)
        _shell.update { it.copy(selectedPane = pane, page = pane.page, pageOpen = true, detail = null) }
    }

    /** Show a sub-page (a main-page row) at the section already open there, else at its first. */
    fun openPage(page: SettingsPage) {
        val pane = _shell.value.selectedPane?.takeIf { it.page == page } ?: page.sections.firstOrNull()
        handlePaneChanged(pane)
        _shell.update { it.copy(selectedPane = pane, page = page, pageOpen = true, detail = null) }
    }

    /** A section header was tapped: open that section, or fold it if it is the open one. One is open at a time. */
    fun toggleSection(pane: SettingsPaneId) {
        if (_shell.value.openSection != pane) {
            openPane(pane)
        } else {
            handlePaneChanged(null)
            _shell.update { it.copy(selectedPane = null) }
        }
    }

    /**
     * Back to the main page: a phone's Back from a sub-page, or Settings chosen afresh (its tab,
     * Ctrl+,). The sub-page has left a phone's screen; a wide window still shows it beside the list.
     */
    fun showMainPage() {
        handlePaneChanged(null)
        _shell.update { it.copy(pageOpen = false, detail = null) }
    }

    /** The screen's layout: a wide window keeps the sub-page beside the main page ([SettingsShellState.pageBesideList]). */
    fun setPageBesideList(beside: Boolean) = _shell.update { it.copy(pageBesideList = beside) }

    /** Open one item of the page shown over its list ([SettingsShellState.detail]). */
    fun openDetail(id: String) = _shell.update { it.copy(detail = id) }

    /** Back from an item to its page's list. */
    fun closeDetail() = _shell.update { it.copy(detail = null) }

    /**
     * Back, as the top bar's arrow and the system's Back take it: an open item first, then the
     * page. Returns false when neither was open (the main page is already shown).
     */
    fun back(): Boolean {
        val shell = _shell.value
        return when {
            shell.detail != null -> {
                closeDetail()
                true
            }
            shell.pageOpen -> {
                showMainPage()
                true
            }
            else -> false
        }
    }

    /**
     * Leaving a pane clears its transient secrets (`handleSettingsPaneChanged`, Owner Decision 3).
     * [pane] is the one now shown; `null` when none is (the main page is back, or the section folded).
     */
    fun handlePaneChanged(pane: SettingsPaneId?) {
        if (pane != SettingsPaneId.Keys) {
            providers.clearRevealedSecrets()
            providers.clearKeyDrafts()
        }
        if (pane != SettingsPaneId.Providers) providers.clearProviderDrafts()
        if (pane != SettingsPaneId.Vault) vault.clearSecretDrafts()
        if (pane != SettingsPaneId.Models) models.dismissPicker()
        if (pane != SettingsPaneId.Delegation) delegation.dismissRouteEditor()
        if (pane != SettingsPaneId.Messaging) messaging.left()
        if (pane != SettingsPaneId.Webhooks) webhooks.clearCreatedSecret()
        if (pane != SettingsPaneId.Billing) billing.left()
    }

    /** The Settings destination came on screen. */
    fun handleShown() {
        _shell.update { it.copy(shown = true) }
    }

    /** Closing Settings clears every pane's secret drafts (`handleSettingsClosed`, Owner Decision 3). */
    fun handleClosed() {
        _shell.update { it.copy(shown = false) }
        providers.clearRevealedSecrets()
        providers.clearKeyDrafts()
        providers.clearProviderDrafts()
        vault.clearSecretDrafts()
        delegation.dismissRouteEditor()
        messaging.clearSecretDrafts()
        webhooks.clearCreatedSecret()
        billing.left()
    }

    /** Open an `http`/`https` URL in the user's browser, refusing anything else (Owner Decision 4). */
    fun openValidatedExternalUrl(raw: String): Boolean {
        val safe = safeExternalBrowserUrl(raw) ?: return false
        return browser?.open(safe) ?: false
    }

    internal fun launch(block: suspend () -> Unit): Job = chat.onModel(block)

    /**
     * One write of a scoped pane, to [writeScope] and never another gateway or profile. [start]
     * marks the pane busy (and clears its banner); [work] gets the scope and its generation and
     * applies its own answer only while [stillScoped]. Its error ([fail]) and the end of the busy
     * state ([end]) apply only while that scope holds too: after a switch the state is the new
     * scope's. False when there was no scope to write to, or the call failed.
     */
    internal suspend fun <S> paneWrite(
        state: MutableStateFlow<S>,
        start: (S) -> S,
        end: (S) -> S,
        fail: (S, String) -> S,
        work: suspend (ProfileScope, Int) -> Boolean,
    ): Boolean {
        val scope = writeScope() ?: run {
            state.update { fail(it, WRITE_SCOPE_LOST) }
            return false
        }
        val generation = tasks.generation
        state.update(start)
        return try {
            work(scope, generation)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (stillScoped(scope, generation)) state.update { fail(it, e.chatMessage()) }
            false
        } finally {
            if (stillScoped(scope, generation)) state.update(end)
        }
    }

    companion object {
        /** A write never moves to another gateway ([writeScope]). */
        const val WRITE_SCOPE_LOST = "This gateway is no longer connected. Reconnect it and try again."
    }
}
