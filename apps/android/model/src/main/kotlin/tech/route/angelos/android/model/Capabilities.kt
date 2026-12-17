package tech.route.angelos.android.model

import tech.route.angelos.android.core.BackendPlugin
import tech.route.angelos.android.core.HubPreview
import tech.route.angelos.android.core.HubSearch
import tech.route.angelos.android.core.HubSkill
import tech.route.angelos.android.core.PluginCatalogLookup
import tech.route.angelos.android.core.PluginInspection
import tech.route.angelos.android.core.PluginInstallOutcome
import tech.route.angelos.android.core.PluginInstallRequest
import tech.route.angelos.android.core.PluginInstallStatus
import tech.route.angelos.android.core.SkillContent
import tech.route.angelos.android.core.SkillRow
import tech.route.angelos.android.core.TerminalBackends
import tech.route.angelos.android.core.ToolsetRow
import tech.route.angelos.android.core.isValidPluginCommitSha
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * The Capabilities destination's tabs, in desktop's order (`app/capabilities/index.tsx:34`,
 * `HermesAppModel+Capabilities.swift:6-22`). MCP servers live in the Connectors tab, as desktop's do.
 */
enum class CapabilityTab(val title: String) {
    Skills("Skills"),
    Plugins("Plugins"),
    Connectors("Connectors"),
    Toolsets("Tools"),
    ;

    /** Tabs read over REST (`/api/skills…`, `/api/tools/…`): a ticket gateway gives REST nothing. */
    val needsRest: Boolean get() = this == Skills || this == Toolsets
}

/** One row of the scope selector (`scope-selector.tsx`): a profile on one gateway. */
data class CapabilityScopeOption(val scope: ProfileScope, val label: String) {
    val id: String get() = "${scope.gatewayId}::${scope.profile}"
}

/** A Hub install / uninstall the gateway runs in the background (`store/hub-actions.ts`). */
data class HubActionState(
    val kind: Kind,
    val running: Boolean,
    val lines: List<String> = emptyList(),
    /** Why it failed (the log's last lines, or the scan gate's explanation). */
    val failure: String? = null,
    /** The exit code once it ended; `null` while it runs, or when the gateway reports none. */
    val exitCode: Long? = null,
) {
    enum class Kind(val word: String) { Install("install"), Uninstall("uninstall") }

    /** Ended cleanly: the only outcome that counts as done (`store/hub-actions.ts:119-123`). */
    val succeeded: Boolean get() = !running && failure == null && exitCode == 0L
}

/**
 * What a write on the Capabilities page asks first (desktop confirms the uninstall; removals here
 * are confirmed too, owner rule). The MCP and connector cases arrive with A10 Pass 2.
 */
sealed interface CapabilityConfirmation {
    val id: String
    val question: String
    val actionTitle: String

    data class UninstallSkill(val name: String) : CapabilityConfirmation {
        override val id get() = "skill:$name"
        override val question get() = "Uninstall the skill “$name”?"
        override val actionTitle get() = "Uninstall"
    }

    data class RemoveBackendPlugin(val name: String) : CapabilityConfirmation {
        override val id get() = "plugin:$name"
        override val question get() = "Remove the plugin “$name”?"
        override val actionTitle get() = "Remove"
    }
}

/**
 * State of the two-step Gateway Plugin Install flow (`plugin-install-modal.tsx`,
 * `use-plugin-probe.ts`, `plugin-install-run.ts`): step 1 takes a Git URL / `owner/repo` or a
 * curated catalog entry name (`plugins.catalog.lookup`); step 2 runs `plugins.manage inspect` and
 * `plugins.manage install` for the gateway (agent) half only.
 */
data class PluginInstallSheetState(
    val id: String = UUID.randomUUID().toString(),
    val sourceKind: SourceKind = SourceKind.Git,
    val sourceInput: String = "",
    val lookingUpCatalog: Boolean = false,
    val sourceError: String? = null,
    val step: Step = Step.EnterSource,
) {
    enum class SourceKind { Git, Catalog }

    sealed interface Step {
        data object EnterSource : Step
        data class Review(val review: PluginInstallReview) : Step
    }

    val review: PluginInstallReview? get() = (step as? Step.Review)?.review

    /**
     * An install is running: the flow can't be left until it answers
     * (desktop `plugin-install-modal.tsx:167-168,178-182,305`).
     */
    val isInstalling: Boolean get() = review?.installing == true

    fun withReview(review: PluginInstallReview) = copy(step = Step.Review(review))
}

/** The review step of [PluginInstallSheetState] (`PluginInstallSheetState.Review`). */
data class PluginInstallReview(
    val repo: String,
    val catalogName: String? = null,
    val catalogTier: String? = null,
    val catalogSha: String? = null,
    val catalogSubdir: String? = null,
    val profile: String,
    val probing: Boolean = false,
    val probe: PluginInspection? = null,
    val probeError: String? = null,
    val probeRetryable: Boolean = true,
    val installing: Boolean = false,
    val force: Boolean = false,
    val refSha: String = "",
    /** Desktop opens Advanced by default for unverified sources (`plugin-install-modal.tsx:457`). */
    val advancedExpanded: Boolean = catalogName.isNullOrEmpty(),
    val sourceMoved: Boolean = false,
    val installError: String? = null,
    val canForce: Boolean = false,
    val needsLegacyConfirm: Boolean = false,
    val uncertain: Boolean = false,
) {
    enum class TrustTone { Warning, Muted, Success }

    data class TrustBadge(val label: String, val tone: TrustTone)

    /**
     * Desktop has no Enable switch in the modal; it stays on so agent plugins and Python
     * dependencies install cleanly (`plugin-install-modal.tsx:446`, `plugins_cmd_install.py:921-922`).
     */
    val enable: Boolean get() = true

    val isVerified: Boolean get() = !catalogName.isNullOrEmpty()

    /**
     * `plugin-install-modal.tsx:209-240`: "Unverified" (warning) for Git URLs, the tier label
     * (`Official` / `Verified` / `Community`, falling back to `Verified`) for catalog entries.
     */
    val trustBadge: TrustBadge
        get() {
            if (!isVerified) return TrustBadge("Unverified", TrustTone.Warning)
            return when (catalogTier?.trim()?.lowercase().orEmpty()) {
                "official" -> TrustBadge("Official", TrustTone.Success)
                "community" -> TrustBadge("Community", TrustTone.Muted)
                else -> TrustBadge("Verified", TrustTone.Success)
            }
        }

    /** Force reinstall: only for Git URLs or after an `alreadyExists` refusal (`plugin-install-details.tsx:183`). */
    val showForceOption: Boolean get() = !isVerified || canForce

    val reviewedCommit: String? get() = probe?.sha ?: catalogSha
    val desktopOnly: Boolean get() = probe?.ok == true && probe.agent == false && probe.desktop
    val hasMixedDesktopHalf: Boolean get() = probe?.ok == true && probe.agent && probe.desktop

    val refValidationError: String?
        get() {
            val trimmed = refSha.trim()
            if (trimmed.isEmpty() || isValidPluginCommitSha(trimmed)) return null
            return "Must be a full 40-character commit SHA (branches and tags are not accepted)."
        }

    val canInstall: Boolean
        get() = probe?.ok == true && probe.agent && !probing && !installing && !uncertain && refValidationError == null
}

/**
 * Everything the Capabilities destination shows, for one scope at a time; a scope change starts
 * over, as desktop remounts its tabs on the scope key (`index.tsx:136-165`).
 */
data class CapabilitiesState(
    /** The destination is on screen. */
    val shown: Boolean = false,
    val scope: ProfileScope? = null,
    val tab: CapabilityTab = CapabilityTab.Skills,
    val query: String = "",
    val skills: LoadState<List<SkillRow>>? = null,
    val selectedSkill: String? = null,
    val skillContents: Map<String, LoadState<SkillContent>> = emptyMap(),
    val official: LoadState<List<HubSkill>>? = null,
    val hubQuery: String = "",
    val hubResults: LoadState<HubSearch>? = null,
    val hubPreview: LoadState<HubPreview>? = null,
    /** Identifier (install) or name (uninstall) → its background action. */
    val hubActions: Map<String, HubActionState> = emptyMap(),
    val toolsets: LoadState<List<ToolsetRow>>? = null,
    val selectedToolset: String? = null,
    val terminal: LoadState<TerminalBackends>? = null,
    val plugins: LoadState<List<BackendPlugin>>? = null,
    val pluginInstall: PluginInstallSheetState? = null,
    /** Rows with a write in flight ("skills", "toolset:web", "plugin:tools/x", …). */
    val busy: Set<String> = emptySet(),
    val confirmation: CapabilityConfirmation? = null,
    /** A failure or a short note shown on the page. */
    val error: String? = null,
    val notice: String? = null,
) {
    /** Forget everything read for the previous scope. */
    fun reset(to: ProfileScope?) = CapabilitiesState(shown = shown, tab = tab, scope = to)
}

/** Bookkeeping the views never read (`CapabilityTasks`). */
class CapabilityTasks {
    /** Bumped on every scope change or close: an answer for an older scope is dropped. */
    internal var generation = 0

    /** Desktop's hub action poll (`store/hub-actions.ts:21` `POLL_MS`); tests shorten it. */
    var hubPollMs: Long = 1_200L
}

/**
 * Batch 6: the Capabilities destination (`HermesAppModel+Capabilities.swift`): Skills (and the
 * Hub), Plugins (backend, Python) and Tools (toolsets and the terminal backend) for one
 * (gateway, profile) scope at a time. Every gateway call is the core's (`core/src/capabilities.rs`).
 * Connectors and MCP servers are A10 Pass 2.
 */
class CapabilitiesController internal constructor(private val chat: ChatController) {
    private val client get() = chat.client
    private val _state = MutableStateFlow(CapabilitiesState())
    val state: StateFlow<CapabilitiesState> = _state.asStateFlow()
    val tasks = CapabilityTasks()

    private val current get() = _state.value

    /** Run [block] on the model's dispatcher (the UI's way into the suspend calls). */
    fun launch(block: suspend CapabilitiesController.() -> Unit): Job = chat.scope.launch { block() }

    fun clearError() = _state.update { it.copy(error = null) }

    fun clearNotice() = _state.update { it.copy(notice = null) }

    fun setQuery(query: String) = _state.update { it.copy(query = query) }

    fun setHubQuery(query: String) = _state.update { it.copy(hubQuery = query) }

    // MARK: - Opening and scope

    /**
     * Every (gateway, profile) the selector offers: each connected gateway's listed profiles
     * (`scope-selector.tsx` multi-connection rows), the focused gateway first.
     */
    val scopeOptions: List<CapabilityScopeOption>
        get() {
            val ordered = chat.gateways().filter { chat.isConnected(it.id) }.sortedBy { if (it.isActive) 0 else 1 }
            val several = ordered.size > 1
            return ordered.flatMap { gateway ->
                val names = chat.profiles(gateway.id).map { it.name }.distinct().ifEmpty { listOf("default") }
                names.map { name ->
                    CapabilityScopeOption(ProfileScope(gateway.id, name), if (several) "${gateway.name} · $name" else name)
                }
            }
        }

    /**
     * The palette may offer the page: no sudo / secret prompt and no other sheet up, and a
     * connected gateway to read from (`canShowCapabilities`).
     */
    val canShow: Boolean
        get() = chat.presentedSecureInput == null && !chat.hasOpenSheet && chat.gateways().any { chat.isConnected(it.id) }

    /**
     * Open the page from the palette (`showCapabilities`). The scope defaults to the focused
     * session's profile, as desktop's defaults to the active profile.
     */
    fun show(scope: ProfileScope? = null, tab: CapabilityTab? = null) {
        if (!canShow) return
        open(scope, tab)
    }

    /**
     * The destination came on screen. It is a destination, not a sheet, so only a connected
     * gateway is needed; the scope chosen last is kept while it is still offered.
     */
    fun enter() {
        if (chat.gateways().none { chat.isConnected(it.id) }) return
        open(current.scope, null)
    }

    private fun open(requested: ProfileScope?, tab: CapabilityTab?) {
        val options = scopeOptions.map { it.scope }
        val focused = chat.selected.value?.let { ProfileScope(it.ref.gatewayId, it.state.profile) }
        val scope = listOfNotNull(requested, focused).firstOrNull { it in options } ?: options.firstOrNull()
        _state.update { it.copy(shown = true, tab = tab ?: it.tab) }
        val now = current
        if (scope != now.scope || (now.skills == null && now.toolsets == null)) {
            setScope(scope)
        } else {
            launch { loadTab(now.tab) }
        }
    }

    /**
     * The destination left the screen. An install in flight is kept (its answer still lands and
     * the flow shows again on return); navigation refuses to leave mid-install anyway.
     */
    fun close() {
        if (current.pluginInstall?.isInstalling == true) {
            _state.update { it.copy(shown = false) }
            return
        }
        _state.update { it.copy(shown = false, pluginInstall = null) }
        tasks.generation += 1
    }

    fun setScope(scope: ProfileScope?) {
        tasks.generation += 1
        _state.update { it.reset(to = scope) }
        val tab = current.tab
        launch { loadTab(tab) }
    }

    fun selectTab(tab: CapabilityTab) {
        _state.update { it.copy(tab = tab) }
        launch { loadTab(tab) }
    }

    /** Why this scope's gateway cannot answer the tab, or `null` (REST tabs need a REST credential). */
    fun tabUnavailable(tab: CapabilityTab): String? {
        val scope = current.scope ?: return "Connect a gateway to manage its capabilities."
        if (!chat.isConnected(scope.gatewayId)) return "Not connected to a gateway."
        if (tab == CapabilityTab.Connectors) return "Connectors and MCP servers aren’t available in this app yet."
        if (tab.needsRest && !chat.hasRestAccess(scope.gatewayId)) {
            return "This gateway’s credential gives no REST access, which ${tab.title} needs. Connect with a session token or over SSH."
        }
        return null
    }

    /** Read a tab's lists (first open, Refresh, after writes). */
    suspend fun loadTab(tab: CapabilityTab) {
        if (tabUnavailable(tab) != null) return
        val scope = current.scope ?: return
        when (tab) {
            CapabilityTab.Skills -> loadSkills(scope)
            CapabilityTab.Toolsets -> loadToolsets(scope)
            CapabilityTab.Plugins -> loadBackendPlugins(scope)
            CapabilityTab.Connectors -> Unit
        }
    }

    /** Run [read] for [scope] and store its answer only if the scope is still the same. */
    private suspend fun <T> read(scope: ProfileScope, read: suspend () -> T, store: (Result<T>) -> Unit) {
        val generation = tasks.generation
        val result = try {
            Result.success(read())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.failure(e)
        }
        if (!stillScoped(scope, generation)) return
        store(result)
    }

    private fun stillScoped(scope: ProfileScope, generation: Int) =
        tasks.generation == generation && current.scope == scope

    // MARK: - Skills (`skills-tab.tsx`, `api/skills.ts`)

    suspend fun loadSkills(scope: ProfileScope) {
        if (current.scope == scope && current.skills?.value == null) _state.update { it.copy(skills = LoadState.Loading) }
        read(scope, { client.capabilitySkills(scope.gatewayId, scope.profile) }) { result ->
            result.fold(
                { rows -> _state.update { it.copy(skills = LoadState.Loaded(rows)) } },
                { e -> if (current.skills?.value == null) _state.update { it.copy(skills = LoadState.Failed(e.capabilityMessage())) } },
            )
        }
        read(scope, { client.hubOfficialSkills(scope.gatewayId, scope.profile) }) { result ->
            result.fold(
                { rows -> _state.update { it.copy(official = LoadState.Loaded(rows)) } },
                { e -> if (current.official?.value == null) _state.update { it.copy(official = LoadState.Failed(e.capabilityMessage())) } },
            )
        }
    }

    /** Installed skills matching the search (name, description or category), as listed. */
    val filteredSkills: List<SkillRow>
        get() {
            val rows = current.skills?.value.orEmpty()
            val q = current.query.trim().lowercase()
            if (q.isEmpty()) return rows
            return rows.filter { row -> listOf(row.name, row.description, row.category.orEmpty()).any { it.lowercase().contains(q) } }
        }

    /** The official catalog's skills not installed here ("available to install"). */
    val availableOfficialSkills: List<HubSkill>
        get() {
            val installed = current.skills?.value.orEmpty().map { it.name }.toSet()
            return current.official?.value.orEmpty().filter { !it.installed && it.name !in installed }
        }

    /**
     * Turn skills on or off one by one, painted at once and put back when a write fails
     * (`applyEnabled`, `skills-tab.tsx:80-134`); the list is re-read afterwards. One change at a
     * time: the gateway saves one disabled list.
     */
    suspend fun setSkillsEnabled(names: List<String>, enabled: Boolean) {
        val scope = current.scope ?: return
        if ("skills" in current.busy || names.isEmpty()) return
        _state.update { it.copy(busy = it.busy + "skills") }
        try {
            val generation = tasks.generation
            for (name in names) {
                paintSkill(name) { it.copy(enabled = enabled) }
                try {
                    client.setSkillEnabled(scope.gatewayId, scope.profile, name, enabled)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (!stillScoped(scope, generation)) return
                    paintSkill(name) { it.copy(enabled = !enabled) }
                    val what = if (names.size > 1) "the skills" else name
                    _state.update { it.copy(error = "Could not update $what: ${e.chatMessage()}") }
                    break
                }
            }
            if (!stillScoped(scope, generation)) return
            loadSkills(scope)
        } finally {
            _state.update { it.copy(busy = it.busy - "skills") }
        }
    }

    suspend fun setSkillLocked(name: String, locked: Boolean) {
        val scope = current.scope ?: return
        val generation = tasks.generation
        paintSkill(name) { it.copy(locked = locked) }
        try {
            client.setSkillLocked(scope.gatewayId, scope.profile, name, locked)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // An answer for a scope no longer shown paints nothing (review P3-7).
            if (!stillScoped(scope, generation)) return
            paintSkill(name) { it.copy(locked = !locked) }
            _state.update { it.copy(error = "Could not update $name: ${e.chatMessage()}") }
        }
    }

    private fun paintSkill(name: String, change: (SkillRow) -> SkillRow) {
        val rows = current.skills?.value ?: return
        if (rows.none { it.name == name }) return
        _state.update { s -> s.copy(skills = LoadState.Loaded(rows.map { if (it.name == name) change(it) else it })) }
    }

    /** Show a skill's detail with its whole `SKILL.md` (`skill-detail.tsx:37-41`). */
    suspend fun selectSkill(name: String?) {
        _state.update { it.copy(selectedSkill = name) }
        val scope = current.scope ?: return
        if (name == null || current.skillContents[name]?.value != null) return
        _state.update { it.copy(skillContents = it.skillContents + (name to LoadState.Loading)) }
        read(scope, { client.skillContent(scope.gatewayId, scope.profile, name) }) { result ->
            val loaded = result.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.capabilityMessage()) })
            _state.update { it.copy(skillContents = it.skillContents + (name to loaded)) }
        }
    }

    /** Search the Hub (`searchSkillsHub`); a blank query clears the results. */
    suspend fun searchHub() {
        val scope = current.scope ?: return
        val query = current.hubQuery.trim()
        if (query.isEmpty()) {
            _state.update { it.copy(hubResults = null) }
            return
        }
        _state.update { it.copy(hubResults = LoadState.Loading) }
        read(scope, { client.hubSearch(scope.gatewayId, scope.profile, query) }) { result ->
            val loaded = result.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.capabilityMessage()) })
            _state.update { it.copy(hubResults = loaded) }
        }
    }

    /** A Hub skill's details without installing it (`previewSkillHub`); `null` closes the preview. */
    suspend fun previewHubSkill(identifier: String?) {
        val scope = current.scope
        if (identifier == null || scope == null) {
            _state.update { it.copy(hubPreview = null) }
            return
        }
        _state.update { it.copy(hubPreview = LoadState.Loading) }
        read(scope, { client.hubPreview(scope.gatewayId, scope.profile, identifier) }) { result ->
            val loaded = result.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.capabilityMessage()) })
            _state.update { it.copy(hubPreview = loaded) }
        }
    }

    /**
     * Install from the Hub: the gateway spawns the install and the app tails it until it ends
     * (`runHubAction`, `store/hub-actions.ts:82-170`). Only a clean exit counts; the lists are
     * read again either way.
     */
    suspend fun installHubSkill(identifier: String) =
        runHubAction(identifier, HubActionState.Kind.Install) { scope ->
            client.hubInstall(scope.gatewayId, scope.profile, identifier)
        }

    fun requestUninstallSkill(name: String) {
        _state.update { it.copy(confirmation = CapabilityConfirmation.UninstallSkill(name)) }
    }

    private suspend fun runHubAction(key: String, kind: HubActionState.Kind, start: suspend (ProfileScope) -> String) {
        val scope = current.scope ?: return
        if (current.hubActions[key]?.running == true) return
        val generation = tasks.generation
        var action = HubActionState(kind, running = true)
        _state.update { it.copy(hubActions = it.hubActions + (key to action)) }
        try {
            val name = start(scope)
            while (true) {
                val status = client.actionStatus(scope.gatewayId, scope.profile, name)
                if (!stillScoped(scope, generation)) return
                action = action.copy(lines = status.lines, running = status.running, exitCode = status.exitCode)
                _state.update { it.copy(hubActions = it.hubActions + (key to action)) }
                if (!status.running) {
                    val code = status.exitCode
                    if (code != null && code != 0L) action = action.copy(failure = hubFailure(status.lines, code))
                    break
                }
                delay(tasks.hubPollMs)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            action = action.copy(failure = e.chatMessage())
        }
        if (!stillScoped(scope, generation)) return
        action = action.copy(running = false)
        val failure = action.failure
        _state.update { s ->
            val withAction = s.copy(hubActions = s.hubActions + (key to action))
            when {
                failure != null ->
                    withAction.copy(error = "${if (kind == HubActionState.Kind.Install) "Install" else "Uninstall"} failed: $failure")
                action.succeeded ->
                    withAction.copy(notice = if (kind == HubActionState.Kind.Install) "Installed. It applies to new sessions." else "Uninstalled.")
                // No exit code (the gateway lost the run): neither done nor failed, as desktop
                // flips a row only on `exitCode === 0` (`store/hub-actions.ts:119-123`; review P3-8).
                else -> withAction.copy(notice = "The gateway did not say how the ${kind.word} ended. The lists were read again.")
            }
        }
        loadSkills(scope)
        if (current.hubResults != null) searchHub()
    }

    // MARK: - Toolsets (`toolsets-tab.tsx`, `toolset-detail.tsx`)

    suspend fun loadToolsets(scope: ProfileScope) {
        if (current.scope == scope && current.toolsets?.value == null) _state.update { it.copy(toolsets = LoadState.Loading) }
        read(scope, { client.capabilityToolsets(scope.gatewayId, scope.profile) }) { result ->
            result.fold(
                { rows -> _state.update { it.copy(toolsets = LoadState.Loaded(rows)) } },
                { e -> if (current.toolsets?.value == null) _state.update { it.copy(toolsets = LoadState.Failed(e.capabilityMessage())) } },
            )
        }
        if (current.toolsets?.value?.any { it.name == TERMINAL_TOOLSET } == true) loadTerminalBackends(scope)
    }

    val filteredToolsets: List<ToolsetRow>
        get() {
            val rows = current.toolsets?.value.orEmpty()
            val q = current.query.trim().lowercase()
            if (q.isEmpty()) return rows
            // Search understands tool names, not just titles (`index.tsx:104-109`).
            return rows.filter { row -> (listOf(row.name, row.label, row.description) + row.tools).any { it.lowercase().contains(q) } }
        }

    fun selectToolset(name: String?) = _state.update { it.copy(selectedToolset = name) }

    /**
     * Toggle a toolset, painted at once, put back on failure (`toolsets-tab.tsx:86-104`). Owner
     * decision (matches desktop `toolsets-data.ts:40`): `computer_use` may be turned both on and
     * off here (`tools.py:274-336`); its TCC permission grant stays out of scope.
     */
    suspend fun setToolsetEnabled(name: String, enabled: Boolean) {
        val scope = current.scope ?: return
        val key = "toolset:$name"
        if (key in current.busy) return
        val generation = tasks.generation
        _state.update { it.copy(busy = it.busy + key) }
        try {
            paintToolset(name) { it.copy(enabled = enabled) }
            try {
                val outcome = client.setToolsetEnabled(scope.gatewayId, scope.profile, name, enabled)
                if (!stillScoped(scope, generation)) return
                outcome.postSetupStarted?.let { setup ->
                    _state.update { it.copy(notice = "The gateway is installing what $name needs ($setup).") }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (!stillScoped(scope, generation)) return
                paintToolset(name) { it.copy(enabled = !enabled) }
                _state.update { it.copy(error = "Could not update $name: ${e.chatMessage()}") }
            }
        } finally {
            _state.update { it.copy(busy = it.busy - key) }
        }
    }

    private fun paintToolset(name: String, change: (ToolsetRow) -> ToolsetRow) {
        val rows = current.toolsets?.value ?: return
        if (rows.none { it.name == name }) return
        _state.update { s -> s.copy(toolsets = LoadState.Loaded(rows.map { if (it.name == name) change(it) else it })) }
    }

    suspend fun loadTerminalBackends(scope: ProfileScope) {
        read(scope, { client.terminalBackends(scope.gatewayId, scope.profile) }) { result ->
            val loaded = result.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.capabilityMessage()) })
            _state.update { it.copy(terminal = loaded) }
        }
    }

    /** Pick the terminal backend (`selectTerminalBackend`); one that needs setup is allowed, the row says what is missing. */
    suspend fun selectTerminalBackend(backend: String) {
        val scope = current.scope ?: return
        val generation = tasks.generation
        try {
            client.selectTerminalBackend(scope.gatewayId, scope.profile, backend)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!stillScoped(scope, generation)) return
            _state.update { it.copy(error = "Could not switch the terminal backend: ${e.chatMessage()}") }
        }
        if (!stillScoped(scope, generation)) return
        loadTerminalBackends(scope)
    }

    // MARK: - Backend plugins (`plugins-tab.tsx`, Agent column)

    suspend fun loadBackendPlugins(scope: ProfileScope) {
        if (current.scope == scope && current.plugins?.value == null) _state.update { it.copy(plugins = LoadState.Loading) }
        read(scope, { client.backendPlugins(scope.gatewayId, scope.profile) }) { result ->
            result.fold(
                { rows -> _state.update { it.copy(plugins = LoadState.Loaded(rows)) } },
                { e -> if (current.plugins?.value == null) _state.update { it.copy(plugins = LoadState.Failed(e.capabilityMessage())) } },
            )
        }
    }

    suspend fun setBackendPluginEnabled(plugin: BackendPlugin, enabled: Boolean) {
        val scope = current.scope ?: return
        val generation = tasks.generation
        val key = "plugin:${plugin.key}"
        _state.update { it.copy(busy = it.busy + key) }
        try {
            try {
                val outcome = client.setBackendPluginEnabled(scope.gatewayId, scope.profile, plugin.key, enabled)
                if (outcome.restartRequired && stillScoped(scope, generation)) {
                    _state.update { it.copy(notice = "${plugin.name} takes effect after the gateway restarts.") }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (stillScoped(scope, generation)) _state.update { it.copy(error = "Could not update ${plugin.name}: ${e.chatMessage()}") }
            }
        } finally {
            _state.update { it.copy(busy = it.busy - key) }
        }
        loadBackendPlugins(scope)
    }

    /** Only user installs can be removed (`plugins_cmd_remove.py:144-155`). */
    fun canRemove(plugin: BackendPlugin): Boolean = plugin.source != "bundled"

    fun requestRemoveBackendPlugin(plugin: BackendPlugin) {
        if (!canRemove(plugin)) return
        _state.update { it.copy(confirmation = CapabilityConfirmation.RemoveBackendPlugin(plugin.name)) }
    }

    // MARK: - Gateway plugin install (`plugins.manage inspect` & `install`, agent half only)

    /** Never over a sudo / secret prompt (`opensSheetsNow` + the prompt presenter). */
    val canOpenPluginInstall: Boolean
        get() = chat.opensSheetsNow && chat.presentedSecureInput == null && current.scope != null

    /** An install is on the wire: the destination must not be left until it answers. */
    val pluginInstallInFlight: Boolean get() = current.pluginInstall?.isInstalling == true

    /**
     * Navigation may leave the destination now: not while a plugin install runs on it (the
     * palette, the keyboard shortcuts and a notification tap all ask here first).
     */
    val mayLeave: Boolean get() = !(current.shown && pluginInstallInFlight)

    val pluginInstallProfileOptions: List<String>
        get() {
            val scope = current.scope ?: return emptyList()
            val names = chat.profiles(scope.gatewayId).map { it.name }.distinct()
            return if (scope.profile in names) names else listOf(scope.profile) + names
        }

    /**
     * Open the plugin install flow (`plugin-install-modal.tsx`). Passing [catalogName] jumps
     * straight into resolving the catalog entry and probing it (`plugin-catalog-install.ts`).
     */
    suspend fun requestPluginInstall(
        sourceKind: PluginInstallSheetState.SourceKind = PluginInstallSheetState.SourceKind.Git,
        catalogName: String? = null,
    ) {
        if (!canOpenPluginInstall) return
        val name = catalogName?.trim()
        if (!name.isNullOrEmpty()) {
            _state.update { it.copy(pluginInstall = PluginInstallSheetState(sourceKind = PluginInstallSheetState.SourceKind.Catalog, sourceInput = name)) }
            submitPluginInstallSource()
            return
        }
        _state.update { it.copy(pluginInstall = PluginInstallSheetState(sourceKind = sourceKind)) }
    }

    /** Never mid-install: the answer would be dropped (desktop `plugin-install-modal.tsx:178-182`). */
    fun closePluginInstall() {
        if (pluginInstallInFlight) return
        _state.update { it.copy(pluginInstall = null) }
    }

    /** Edit the flow's state (source fields, Advanced, force, pin, profile) as the form changes. */
    fun updatePluginInstall(change: (PluginInstallSheetState) -> PluginInstallSheetState) {
        _state.update { s -> s.copy(pluginInstall = s.pluginInstall?.let(change)) }
    }

    fun updatePluginReview(change: (PluginInstallReview) -> PluginInstallReview) =
        updatePluginInstall { sheet -> sheet.review?.let { sheet.withReview(change(it)) } ?: sheet }

    /** Back from the review to the source step (not while probing or installing). */
    fun pluginInstallBack() = updatePluginInstall { sheet ->
        val review = sheet.review
        if (review == null || review.probing || review.installing) sheet else sheet.copy(step = PluginInstallSheetState.Step.EnterSource)
    }

    suspend fun submitPluginInstallSource() {
        val sheet = current.pluginInstall ?: return
        val scope = current.scope ?: return
        val trimmed = sheet.sourceInput.trim()
        if (trimmed.isEmpty()) {
            val error = if (sheet.sourceKind == PluginInstallSheetState.SourceKind.Catalog) {
                "Enter a curated plugin catalog name."
            } else {
                "Enter a Git repository URL or owner/repo."
            }
            updatePluginInstall { it.copy(sourceError = error) }
            return
        }
        val generation = tasks.generation
        when (sheet.sourceKind) {
            PluginInstallSheetState.SourceKind.Git -> {
                _state.update { it.copy(pluginInstall = sheet.copy(sourceError = null).withReview(PluginInstallReview(repo = trimmed, profile = scope.profile))) }
                probePluginInstall(sheet.id)
            }
            PluginInstallSheetState.SourceKind.Catalog -> {
                _state.update { it.copy(pluginInstall = sheet.copy(sourceError = null, lookingUpCatalog = true)) }
                val lookup: PluginCatalogLookup = try {
                    client.lookupPluginCatalog(scope.gatewayId, scope.profile, trimmed)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (current.pluginInstall?.id != sheet.id || tasks.generation != generation) return
                    updatePluginInstall { it.copy(lookingUpCatalog = false, sourceError = e.chatMessage()) }
                    return
                }
                if (current.pluginInstall?.id != sheet.id || tasks.generation != generation) return
                updatePluginInstall { it.copy(lookingUpCatalog = false) }
                when (lookup.status) {
                    "found" -> {
                        val entry = lookup.entry
                        if (entry == null) {
                            updatePluginInstall { it.copy(sourceError = "Catalog entry “$trimmed” was empty.") }
                            return
                        }
                        val review = PluginInstallReview(
                            repo = entry.repo,
                            catalogName = entry.name,
                            catalogTier = entry.tier,
                            catalogSha = entry.sha.ifEmpty { null },
                            catalogSubdir = entry.subdir.ifEmpty { null },
                            profile = scope.profile,
                        )
                        updatePluginInstall { it.withReview(review) }
                        probePluginInstall(sheet.id)
                    }
                    "invalid_name" -> updatePluginInstall { it.copy(sourceError = "Catalog names use letters, numbers, '-' or '_'.") }
                    "unknown" -> updatePluginInstall { it.copy(sourceError = "“$trimmed” is not in the Hermes plugin catalog.") }
                    else -> updatePluginInstall { it.copy(sourceError = "The plugin catalog is unavailable right now.") }
                }
            }
        }
    }

    /** Run `plugins.manage inspect` (`use-plugin-probe.ts`, `methods_tools.py:1789-1797`). */
    suspend fun probePluginInstall(sheetId: String? = null) {
        val sheet = current.pluginInstall ?: return
        val review = sheet.review ?: return
        if (sheetId != null && sheet.id != sheetId) return
        val scope = current.scope ?: return
        val generation = tasks.generation
        // Clear any previous inspection when starting a probe so a failed re-probe can't keep the
        // old commit installable (`use-plugin-probe.ts:44`).
        _state.update { it.copy(pluginInstall = sheet.withReview(review.copy(probing = true, probe = null, probeError = null))) }

        fun stillOpen() = current.pluginInstall?.id == sheet.id && current.pluginInstall?.review != null && tasks.generation == generation

        val inspection: PluginInspection = try {
            client.inspectPlugin(scope.gatewayId, review.profile, review.repo, review.catalogName)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!stillOpen()) return
            updatePluginReview { it.copy(probing = false, probeRetryable = true, probeError = e.chatMessage()) }
            return
        }
        if (!stillOpen()) return
        updatePluginReview { latest ->
            val probed = latest.copy(probing = false, probe = inspection)
            when {
                inspection.unavailable ->
                    probed.copy(probeRetryable = false, probeError = "Plugin inspection is unavailable in this environment.")
                !inspection.ok ->
                    probed.copy(probeRetryable = true, probeError = inspection.error ?: "Could not inspect repository.")
                !inspection.agent && inspection.desktop ->
                    probed.copy(
                        probeRetryable = false,
                        probeError = "This repository only includes a Desktop UI plugin. Desktop UI plugins cannot be installed from this app.",
                    )
                else -> probed.copy(probeRetryable = true, probeError = null)
            }
        }
    }

    /**
     * Run `plugins.manage install` for the gateway (agent) half (`plugin-install-run.ts`,
     * `methods_tools.py:1772-1786`), bounded by the core's 120 s deadline
     * (`PLUGIN_INSTALL_TIMEOUT_MS`). Never invokes `install_desktop`.
     */
    suspend fun runPluginInstall(withoutReviewedCommit: Boolean = false) {
        val sheet = current.pluginInstall ?: return
        val review = sheet.review ?: return
        val legacy = withoutReviewedCommit && review.needsLegacyConfirm && !review.installing && !review.uncertain
        if (!review.canInstall && !legacy) return
        val scope = current.scope ?: return
        val generation = tasks.generation
        val trimmedRef = review.refSha.trim()
        val inspectedSha = if (withoutReviewedCommit) null else review.reviewedCommit
        _state.update {
            it.copy(
                pluginInstall = sheet.withReview(
                    review.copy(installing = true, installError = null, needsLegacyConfirm = false, sourceMoved = false),
                ),
            )
        }
        val request = PluginInstallRequest(
            identifier = review.repo,
            catalogName = review.catalogName,
            force = review.force,
            enable = review.enable,
            refSha = trimmedRef.ifEmpty { null },
            inspectedSha = inspectedSha,
        )
        val outcome = try {
            client.installAgentPlugin(scope.gatewayId, review.profile, request)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            failedInstall(e.chatMessage())
        }
        handlePluginInstallOutcome(outcome, sheet.id, ProfileScope(scope.gatewayId, review.profile), generation)
    }

    private suspend fun handlePluginInstallOutcome(
        outcome: PluginInstallOutcome,
        sheetId: String,
        target: ProfileScope,
        generation: Int,
    ) {
        val sheet = current.pluginInstall ?: return
        val installed = sheet.review ?: return
        if (sheet.id != sheetId || tasks.generation != generation) return
        val review = installed.copy(installing = false)
        when (outcome.status) {
            PluginInstallStatus.INSTALLED -> {
                val name = outcome.pluginName ?: review.probe?.agentName ?: review.repo
                _state.update { it.copy(pluginInstall = null, notice = formatPluginInstallNotice(outcome, name)) }
                if (current.scope == target) loadBackendPlugins(target)
            }
            PluginInstallStatus.SOURCE_MOVED -> {
                updatePluginInstall { it.withReview(review.copy(sourceMoved = true, installError = outcome.error)) }
                probePluginInstall(sheetId)
            }
            PluginInstallStatus.ALREADY_EXISTS -> updatePluginInstall {
                it.withReview(
                    review.copy(
                        canForce = true,
                        advancedExpanded = true,
                        installError = outcome.error ?: "Plugin is already installed. Turn on Force reinstall to replace it.",
                    ),
                )
            }
            PluginInstallStatus.INSPECTED_SHA_UNSUPPORTED ->
                updatePluginInstall { it.withReview(review.copy(needsLegacyConfirm = true, installError = null)) }
            PluginInstallStatus.TIMED_OUT -> {
                updatePluginInstall {
                    it.withReview(
                        review.copy(
                            uncertain = true,
                            installError = "Hermes stopped waiting for the install result, but the plugin may still be installing. " +
                                "Close this and tap Refresh in Plugins before trying Install again.",
                        ),
                    )
                }
                if (current.scope == target) loadBackendPlugins(target)
            }
            PluginInstallStatus.FAILED ->
                updatePluginInstall { it.withReview(review.copy(installError = outcome.error ?: "Agent plugin install failed.")) }
        }
    }

    // MARK: - Confirmations

    fun dismissConfirmation() = _state.update { it.copy(confirmation = null) }

    suspend fun confirm(confirmation: CapabilityConfirmation) {
        _state.update { it.copy(confirmation = null) }
        val scope = current.scope ?: return
        when (confirmation) {
            is CapabilityConfirmation.UninstallSkill -> runHubAction(confirmation.name, HubActionState.Kind.Uninstall) { s ->
                client.hubUninstall(s.gatewayId, s.profile, confirmation.name)
            }
            is CapabilityConfirmation.RemoveBackendPlugin -> {
                val name = confirmation.name
                try {
                    client.removeBackendPlugin(scope.gatewayId, scope.profile, name)
                    _state.update { it.copy(notice = "Removed “$name”.") }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    _state.update { it.copy(error = "Could not remove $name: ${e.chatMessage()}") }
                }
                loadBackendPlugins(scope)
            }
        }
    }

    companion object {
        /** The toolset whose permission grant this app does not offer. */
        const val COMPUTER_USE_TOOLSET = "computer_use"

        /** The toolset whose detail holds the terminal backend picker (`toolset-detail.tsx:80-86`). */
        const val TERMINAL_TOOLSET = "terminal"

        private val scanGateBlocked = listOf(
            Regex("""Not installed:\s+the security scan found\s+(?:\d+\s+)?high-risk\s+pattern""", RegexOption.IGNORE_CASE),
            Regex("""Installation blocked:.*\(\S+ source \+ \S+ verdict, \d+ findings?\)""", RegexOption.IGNORE_CASE),
        )

        /**
         * `parseInstallBlocked` (`store/hub-actions.ts:196-227`): the scan gate's refusal reads as
         * such; anything else is the log's last three lines.
         */
        fun hubFailure(lines: List<String>, code: Long): String {
            val text = lines.joinToString("\n")
            if (scanGateBlocked.any { it.containsMatchIn(text) }) {
                return "The security scan found high-risk patterns, so Hermes did not install it."
            }
            val tail = lines.takeLast(3).joinToString("\n").trim()
            return tail.ifEmpty { "Action exited with code $code" }
        }

        internal fun formatPluginInstallNotice(outcome: PluginInstallOutcome, name: String): String {
            val parts = mutableListOf("Agent plugin $name installed")
            val connectedTools = outcome.liveMcpServers.filter { it.connected }.sumOf { it.tools.size }
            if (connectedTools > 0) parts += if (connectedTools == 1) "1 tool connected" else "$connectedTools tools connected"
            if (outcome.liveSkills.isNotEmpty()) {
                parts += if (outcome.liveSkills.size == 1) "skill ${outcome.liveSkills[0]} ready" else "${outcome.liveSkills.size} skills ready"
            }
            if (outcome.nextChat) parts += "more tools available in your next chat"
            if (outcome.restartRequired) parts += "restart gateway to finish loading"
            var text = parts.joinToString(" · ") + "."
            if (outcome.missingEnv.isNotEmpty()) text += " Needs key(s) in gateway .env: ${outcome.missingEnv.joinToString(", ")}."
            if (outcome.warnings.isNotEmpty()) text += " " + outcome.warnings.joinToString(" ")
            return text
        }

        private fun failedInstall(error: String) = PluginInstallOutcome(
            status = PluginInstallStatus.FAILED,
            pluginName = null,
            enabled = false,
            sha = null,
            afterInstallPath = null,
            warnings = emptyList(),
            missingEnv = emptyList(),
            pythonDependencies = emptyList(),
            knownIssues = emptyList(),
            liveMcpServers = emptyList(),
            liveSkills = emptyList(),
            nextChat = false,
            restartRequired = false,
            error = error,
        )
    }
}

private fun Throwable.capabilityMessage(): String = (this as? Exception)?.chatMessage() ?: toString()
