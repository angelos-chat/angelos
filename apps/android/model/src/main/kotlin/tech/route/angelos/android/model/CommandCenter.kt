package tech.route.angelos.android.model

import tech.route.angelos.android.core.ForeignSessionPage
import tech.route.angelos.android.core.ForeignSessionPreview
import tech.route.angelos.android.core.ForeignSessionRow
import tech.route.angelos.android.core.GatewayAnalytics
import tech.route.angelos.android.core.GatewayLogsResponse
import tech.route.angelos.android.core.GatewayStatusSummary
import tech.route.angelos.android.core.GatewaySystemStats
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

// Command Center (`app/command-center/index.tsx`, `web_routers/status.py`, `analytics.py`) and
// Session Import (`session.foreign.*`, `app/session-import/`), ported from `HermesAppModel+Ops.swift`.

/** The Command Center's tabs. The skill curator is Settings ▸ Memory & curator ([SettingsCuratorController]). */
enum class CommandCenterTab(val title: String) {
    Overview("Overview"),
    Logs("Logs"),
    Usage("Usage"),
    System("System"),
}

enum class ForeignSessionSourceFilter(val title: String, val rpcSource: String?) {
    All("All", null),
    Claude("Claude Code", "claude"),
    Codex("Codex", "codex"),
}

data class DroppedCapabilityNote(val id: String, val title: String, val reason: String)

/** A connected gateway/profile the Command Center and Session Import can read (`capabilityScopeOptions`). */
data class OpsScopeOption(val scope: ProfileScope, val label: String)

/** Connector-only Command Center state (no host lifecycle/doctor/backup/update). */
data class CommandCenterState(
    val shown: Boolean = false,
    val scope: ProfileScope? = null,
    val tab: CommandCenterTab = CommandCenterTab.Overview,
    val status: LoadState<GatewayStatusSummary>? = null,
    val systemStats: LoadState<GatewaySystemStats>? = null,
    val logs: LoadState<GatewayLogsResponse>? = null,
    val analytics: LoadState<GatewayAnalytics>? = null,
    val logFile: String = "agent",
    val logLevel: String = "ALL",
    val logComponent: String = "",
    val logLines: UInt = 200u,
    val logSearch: String = "",
    val analyticsDays: UInt = 30u,
) {
    companion object {
        val droppedCapabilities = listOf(
            DroppedCapabilityNote(
                "lifecycle", "Gateway Start / Stop / Restart",
                "This app is a pure connector; manage gateway process lifecycle on the gateway host.",
            ),
            DroppedCapabilityNote(
                "ops-cli", "Doctor, Security Audit & Backup",
                "Local CLI ops and raw shell commands (`cli.exec`) are intentionally omitted from the native client.",
            ),
            DroppedCapabilityNote(
                "self-update", "Hermes Self-Update & Local Models",
                "Host runtime upgrades, llama.cpp management, and web-access server controls stay on the gateway host.",
            ),
        )
        val logFiles = listOf("agent" to "Agent", "gateway" to "Gateway", "errors" to "Errors", "mcp" to "MCP")
        val logLevels = listOf("ALL", "ERROR", "WARNING", "INFO")
        val analyticsWindows = listOf(7u, 30u, 90u)
    }
}

/** `session.foreign.*` discovery, bounded preview and idempotent import. */
data class SessionImportState(
    val shown: Boolean = false,
    val scope: ProfileScope? = null,
    val source: ForeignSessionSourceFilter = ForeignSessionSourceFilter.All,
    val search: String = "",
    val rows: List<ForeignSessionRow> = emptyList(),
    val listLoad: LoadState<ForeignSessionPage>? = null,
    val host: String? = null,
    val nextOffset: UInt? = null,
    val unreadable: UInt = 0u,
    val loadingMore: Boolean = false,
    val selectedId: String? = null,
    val preview: LoadState<ForeignSessionPreview>? = null,
    val importing: Boolean = false,
    val error: String? = null,
) {
    val filteredRows: List<ForeignSessionRow>
        get() {
            val q = search.trim().lowercase()
            if (q.isEmpty()) return rows
            return rows.filter { row ->
                row.title.lowercase().contains(q) || row.excerpt.lowercase().contains(q) ||
                    row.cwd?.lowercase()?.contains(q) == true || row.label.lowercase().contains(q)
            }
        }

    val selectedRow: ForeignSessionRow?
        get() = selectedId?.let { id -> rows.firstOrNull { it.id == id } }
}

/**
 * The Command Center destination and the Session Import overlay (`HermesAppModel+Ops.swift`). On
 * Android the Command Center is a top-level destination rather than a sheet: the screen calls
 * [showCommandCenter] when it appears and [closeCommandCenter] when it leaves, so loads still in
 * flight are dropped. Session Import is an overlay and counts as an open sheet.
 */
class CommandCenter internal constructor(private val chat: ChatController) {
    private val client get() = chat.client

    private val _commandCenter = MutableStateFlow(CommandCenterState())
    val commandCenter: StateFlow<CommandCenterState> = _commandCenter.asStateFlow()

    private val _sessionImport = MutableStateFlow(SessionImportState())
    val sessionImport: StateFlow<SessionImportState> = _sessionImport.asStateFlow()

    private var ccGeneration = 0
    private var importGeneration = 0
    private var previewGeneration = 0

    init {
        chat.openSheetSources += { _sessionImport.value.shown }
    }

    /** Connected gateways (the active one first) × their profiles. */
    val scopeOptions: List<OpsScopeOption>
        get() {
            val ordered = chat.gateways().filter { chat.isConnected(it.id) }.sortedBy { !it.isActive }
            val several = ordered.size > 1
            return ordered.flatMap { gateway ->
                val names = chat.recent.value[gateway.id]?.rawGroups.orEmpty().map { it.profile.name }
                    .ifEmpty { listOf("default") }
                names.map { name ->
                    OpsScopeOption(ProfileScope(gateway.id, name), if (several) "${gateway.name} · $name" else name)
                }
            }
        }

    /** A connected gateway to read from (`canShowCapabilities`). */
    val canShow: Boolean get() = chat.gateways().any { chat.isConnected(it.id) }

    private fun preferredScope(requested: ProfileScope?): ProfileScope? {
        val options = scopeOptions.map { it.scope }
        val focused = chat.selected.value?.let { ProfileScope(it.ref.gatewayId, it.state.profile) }
        return listOfNotNull(requested, focused).firstOrNull { it in options } ?: options.firstOrNull()
    }

    // MARK: - Command Center

    fun showCommandCenter(scope: ProfileScope? = null, tab: CommandCenterTab? = null) {
        if (!canShow) return
        val chosen = preferredScope(scope)
        _commandCenter.update { it.copy(shown = true, tab = tab ?: it.tab) }
        val cc = _commandCenter.value
        if (chosen != cc.scope || cc.status == null) {
            setCommandCenterScope(chosen)
        } else {
            chat.onModel { loadCommandCenterTab(cc.tab) }
        }
    }

    fun closeCommandCenter() {
        _commandCenter.update { it.copy(shown = false) }
        ccGeneration++
    }

    fun setCommandCenterScope(scope: ProfileScope?) {
        _commandCenter.update {
            it.copy(scope = scope, status = null, systemStats = null, logs = null, analytics = null)
        }
        ccGeneration++
        if (!_commandCenter.value.shown || scope == null) return
        chat.onModel { loadCommandCenterTab(_commandCenter.value.tab) }
    }

    fun selectCommandCenterTab(tab: CommandCenterTab): Job {
        _commandCenter.update { it.copy(tab = tab) }
        return chat.onModel { loadCommandCenterTab(tab) }
    }

    fun setLogFile(file: String) = _commandCenter.update { it.copy(logFile = file) }
    fun setLogLevel(level: String) = _commandCenter.update { it.copy(logLevel = level) }
    fun setLogComponent(component: String) = _commandCenter.update { it.copy(logComponent = component) }
    fun setLogSearch(search: String) = _commandCenter.update { it.copy(logSearch = search) }

    suspend fun loadCommandCenterTab(tab: CommandCenterTab, force: Boolean = false) {
        val cc = _commandCenter.value
        val scope = cc.scope
        if (!cc.shown || scope == null) return
        if (!chat.isConnected(scope.gatewayId)) {
            chat._lastError.value = "Gateway is not connected."
            return
        }
        when (tab) {
            CommandCenterTab.Overview -> loadInto(force, scope, { it.status }, { s, v -> s.copy(status = v) }) {
                client.gatewayStatus(scope.gatewayId, scope.profile)
            }
            CommandCenterTab.System -> loadInto(force, scope, { it.systemStats }, { s, v -> s.copy(systemStats = v) }) {
                client.systemStats(scope.gatewayId, scope.profile)
            }
            CommandCenterTab.Logs -> refreshCommandCenterLogs()
            CommandCenterTab.Usage -> loadCommandCenterAnalytics(cc.analyticsDays, force)
        }
    }

    /** One tab's read, skipped when loaded unless [force], applied only while scope and generation hold. */
    private suspend fun <T> loadInto(
        force: Boolean,
        scope: ProfileScope,
        get: (CommandCenterState) -> LoadState<T>?,
        set: (CommandCenterState, LoadState<T>) -> CommandCenterState,
        fetch: suspend () -> T,
    ) {
        if (!force && get(_commandCenter.value) is LoadState.Loaded) return
        val gen = ccGeneration
        _commandCenter.update { set(it, LoadState.Loading) }
        val result = try {
            LoadState.Loaded(fetch())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            LoadState.Failed(e.chatMessage())
        }
        if (ccGeneration != gen || _commandCenter.value.scope != scope) return
        _commandCenter.update { set(it, result) }
    }

    suspend fun refreshCommandCenterLogs() {
        val cc = _commandCenter.value
        val scope = cc.scope ?: return
        if (!chat.isConnected(scope.gatewayId)) return
        val component = cc.logComponent.trim()
        loadInto(force = true, scope, { it.logs }, { s, v -> s.copy(logs = v) }) {
            client.gatewayLogs(
                scope.gatewayId,
                scope.profile,
                file = cc.logFile,
                level = cc.logLevel.takeUnless { it == "ALL" },
                component = component.ifEmpty { null },
                lines = cc.logLines,
                search = cc.logSearch.trim(),
            )
        }
    }

    suspend fun loadCommandCenterAnalytics(days: UInt, force: Boolean = false) {
        val clamped = days.coerceIn(1u, 365u)
        val cc = _commandCenter.value
        if (!force && cc.analyticsDays == clamped && cc.analytics is LoadState.Loaded) return
        _commandCenter.update { it.copy(analyticsDays = clamped) }
        val scope = cc.scope ?: return
        if (!chat.isConnected(scope.gatewayId)) return
        loadInto(force = true, scope, { it.analytics }, { s, v -> s.copy(analytics = v) }) {
            client.analyticsUsage(scope.gatewayId, scope.profile, clamped)
        }
    }

    // MARK: - Session Import (`session.foreign.*`)

    fun showSessionImport(scope: ProfileScope? = null) {
        if (!chat.opensSheetsNow || !canShow || chat.hasOpenSheet) return
        val chosen = preferredScope(scope)
        _sessionImport.update { it.copy(source = ForeignSessionSourceFilter.All, search = "", shown = true) }
        setSessionImportScope(chosen)
    }

    fun closeSessionImport() {
        _sessionImport.update { it.copy(shown = false) }
        importGeneration++
        previewGeneration++
    }

    fun setSessionImportScope(scope: ProfileScope?) {
        _sessionImport.update {
            it.copy(
                scope = scope, rows = emptyList(), nextOffset = null, host = null, unreadable = 0u,
                selectedId = null, preview = null, error = null,
            )
        }
        importGeneration++
        previewGeneration++
        if (!_sessionImport.value.shown || scope == null) return
        chat.onModel { refreshForeignSessions() }
    }

    fun setSessionImportSource(source: ForeignSessionSourceFilter): Job {
        _sessionImport.update { it.copy(source = source, selectedId = null, preview = null, error = null) }
        importGeneration++
        previewGeneration++
        return chat.onModel { refreshForeignSessions() }
    }

    fun setSessionImportSearch(search: String) = _sessionImport.update { it.copy(search = search) }

    suspend fun refreshForeignSessions() {
        val si = _sessionImport.value
        val scope = si.scope
        if (scope == null || !chat.isConnected(scope.gatewayId)) {
            _sessionImport.update { it.copy(listLoad = LoadState.Failed("Gateway is disconnected.")) }
            return
        }
        val gen = importGeneration
        val source = si.source
        _sessionImport.update { it.copy(listLoad = LoadState.Loading, error = null) }
        try {
            val page = client.sessionForeignList(scope.gatewayId, scope.profile, source.rpcSource, 0u, PAGE_SIZE)
            val s = _sessionImport.value
            if (importGeneration != gen || s.scope != scope || s.source != source) return
            _sessionImport.update {
                it.copy(
                    rows = page.sessions, nextOffset = page.nextOffset, host = page.host,
                    unreadable = page.unreadable, listLoad = LoadState.Loaded(page),
                )
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (importGeneration != gen || _sessionImport.value.scope != scope) return
            _sessionImport.update { it.copy(listLoad = LoadState.Failed(e.chatMessage())) }
        }
    }

    suspend fun loadMoreForeignSessions() {
        val si = _sessionImport.value
        val scope = si.scope ?: return
        val offset = si.nextOffset ?: return
        if (si.loadingMore || !chat.isConnected(scope.gatewayId)) return
        val gen = importGeneration
        val source = si.source
        _sessionImport.update { it.copy(loadingMore = true) }
        try {
            val page = client.sessionForeignList(scope.gatewayId, scope.profile, source.rpcSource, offset, PAGE_SIZE)
            val s = _sessionImport.value
            if (importGeneration != gen || s.scope != scope || s.source != source) return
            _sessionImport.update { cur ->
                val seen = cur.rows.mapTo(mutableSetOf()) { it.id }
                cur.copy(
                    rows = cur.rows + page.sessions.filter { seen.add(it.id) },
                    nextOffset = page.nextOffset,
                    unreadable = cur.unreadable + page.unreadable,
                )
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (importGeneration != gen) return
            _sessionImport.update { it.copy(error = e.chatMessage()) }
        } finally {
            _sessionImport.update { it.copy(loadingMore = false) }
        }
    }

    fun selectForeignSession(id: String?): Job? {
        _sessionImport.update { it.copy(selectedId = id, preview = null, error = null) }
        previewGeneration++
        if (id == null) return null
        return chat.onModel { loadForeignSessionPreview(id) }
    }

    suspend fun loadForeignSessionPreview(id: String) {
        val scope = _sessionImport.value.scope ?: return
        if (!chat.isConnected(scope.gatewayId)) return
        val gen = previewGeneration
        _sessionImport.update { it.copy(preview = LoadState.Loading) }
        val result = try {
            LoadState.Loaded(client.sessionForeignPreview(scope.gatewayId, scope.profile, id))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            LoadState.Failed(e.chatMessage())
        }
        val s = _sessionImport.value
        if (previewGeneration != gen || s.scope != scope || s.selectedId != id) return
        _sessionImport.update { it.copy(preview = result) }
    }

    /** Open the row's earlier import, or import it (`session.foreign.import` is idempotent) and open the result. */
    suspend fun importOrOpenSelectedForeignSession() {
        val si = _sessionImport.value
        val scope = si.scope ?: return
        val row = si.selectedRow ?: return
        val title = row.title.ifEmpty { row.label }
        si.preview?.value?.alreadyImported?.let { existing ->
            closeSessionImport()
            chat.openSession(scope.gatewayId, existing, scope.profile, title).join()
            return
        }
        if (!chat.isConnected(scope.gatewayId)) {
            _sessionImport.update { it.copy(error = "Gateway is disconnected.") }
            return
        }
        val gen = importGeneration
        _sessionImport.update { it.copy(importing = true, error = null) }
        try {
            val outcome = client.sessionForeignImport(scope.gatewayId, scope.profile, row.id)
            if (importGeneration != gen || _sessionImport.value.scope != scope) return
            closeSessionImport()
            chat.refresh(scope.gatewayId).join()
            chat.openSession(scope.gatewayId, outcome.sessionId, scope.profile, title).join()
            chat.postNotice(if (outcome.alreadyImported) "Opened previously imported session." else "Imported “$title”.")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (importGeneration != gen) return
            _sessionImport.update { it.copy(error = e.chatMessage()) }
        } finally {
            _sessionImport.update { it.copy(importing = false) }
        }
    }

    private companion object {
        const val PAGE_SIZE = 50u
    }
}
