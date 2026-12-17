package tech.route.angelos.android.model

import tech.route.angelos.android.core.AnalyticsModelEntry
import tech.route.angelos.android.core.AnalyticsSkillsSummary
import tech.route.angelos.android.core.AnalyticsToolEntry
import tech.route.angelos.android.core.AnalyticsTotals
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.CuratorRunOutcome
import tech.route.angelos.android.core.CuratorStatus
import tech.route.angelos.android.core.ForeignSessionImportOutcome
import tech.route.angelos.android.core.ForeignSessionPage
import tech.route.angelos.android.core.ForeignSessionPreview
import tech.route.angelos.android.core.ForeignSessionRow
import tech.route.angelos.android.core.ForeignTurn
import tech.route.angelos.android.core.GatewayAnalytics
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.GatewayLogsResponse
import tech.route.angelos.android.core.GatewayPlatformStatus
import tech.route.angelos.android.core.GatewayStatusSummary
import tech.route.angelos.android.core.GatewaySystemStats
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.I18nCatalogOutcome
import tech.route.angelos.android.core.I18nLanguageEntry
import tech.route.angelos.android.core.I18nLanguagesOutcome
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.core.SshConnectOutcome
import tech.route.angelos.android.core.SystemDiskStats
import tech.route.angelos.android.core.SystemMemoryStats
import tech.route.angelos.android.core.SystemProcessStats
import tech.route.angelos.android.core.i18nIsLockedEnglishOnlyKey
import tech.route.angelos.android.core.i18nNormalizeLocale
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.fail
import org.junit.rules.TemporaryFolder

/**
 * The Batch 9 Command Center / Session Import / i18n RPCs of macOS's `FakeGatewayClient`
 * (`Batch9OpsFakeStorage`, `I18nStorage`), over the real core for everything else.
 */
class OpsI18nFakeGateway(
    private val delegate: HermesClientInterface,
) : HermesClientInterface by delegate {
    private lateinit var listener: GatewayListener
    val calls = mutableListOf<String>()

    fun calls(prefix: String): List<String> = calls.filter { it.startsWith("$prefix ") || it == prefix }

    // MARK: Command Center & Session Import (`Batch9OpsFakeStorage`)

    var status = GatewayStatusSummary(
        version = "1.9.0", releaseDate = "2026-11-12", activeSessions = 2u, gatewayRunning = true,
        gatewayState = "running", gatewayPid = 4242u, gatewayExitReason = null,
        gatewayHealthUrl = "http://127.0.0.1:9119/health", gatewayHeartbeatStaleS = null,
        gatewayUpdatedAt = "2026-11-14T00:00:00Z", sharedProfileWarning = false,
        gatewaySharedWith = listOf("default"),
        platforms = listOf(GatewayPlatformStatus("telegram", "connected", null, null, "2026-11-14T00:00:00Z")),
        hermesHome = "/srv/hermes", configPath = "/srv/hermes/config.yaml", configVersion = 12u, latestConfigVersion = 12u,
    )
    var systemStats = GatewaySystemStats(
        os = "Linux", osRelease = "6.8.0", osVersion = "#1", platform = "Linux-x86_64", arch = "x86_64",
        hostname = "hermes-box", pythonVersion = "3.12.7", pythonImpl = "CPython", hermesVersion = "1.9.0",
        cpuCount = 8u, cpuPercent = 12.5, loadAvg = listOf(0.3, 0.2, 0.1), uptimeSeconds = 7200u, psutil = true,
        memory = SystemMemoryStats(16_000_000_000u, 8_000_000_000u, 8_000_000_000u, 50.0),
        disk = SystemDiskStats(100_000_000_000u, 40_000_000_000u, 60_000_000_000u, 40.0),
        process = SystemProcessStats(4242u, 200_000_000u, 1_731_500_000u, 8u),
    )
    val logsByFile = mutableMapOf("agent" to listOf("INFO agent started", "ERROR upstream timeout"))
    var analytics = GatewayAnalytics(
        periodDays = 30u,
        totals = AnalyticsTotals(4u, 18u, 1000u, 400u, 200u, 50u, 1.25, 1.18),
        byModel = listOf(AnalyticsModelEntry("claude-opus", 4u, 18u, 1000u, 400u, 1.25)),
        daily = emptyList(),
        tools = listOf(AnalyticsToolEntry("terminal", 9u, 50.0)),
        skillsSummary = AnalyticsSkillsSummary(1u, 2u, 0u, 2u),
        topSkills = emptyList(),
    )
    var foreignRows = listOf(
        ForeignSessionRow("claude:1", "claude", "Claude Code · repo-a", "Debug build", "/srv/repo-a", 1_731_500_100.0, 4u, "Check cargo"),
        ForeignSessionRow("codex:2", "codex", "Codex · repo-b", "Add tests", "/srv/repo-b", 1_731_500_050.0, 2u, "Write XCTest"),
    )
    val importedIds = mutableMapOf<String, String>()
    private val curatorPaused = mutableMapOf<String, Boolean>()
    private val curatorLastRun = mutableMapOf<String, String>()

    /** Each curator write waits on the next gate here, if any (a write held in flight). */
    val curatorWriteGates = ArrayDeque<CompletableDeferred<Unit>>()

    /** The profiles every gateway lists. */
    var sidebarProfiles = listOf("default")

    // MARK: i18n (`I18nStorage`)

    var languages = listOf(
        "en" to "English", "zh" to "简体中文", "zh-hant" to "繁體中文", "ja" to "日本語", "ar" to "العربية",
        "ru" to "Русский", "fr" to "Français", "de" to "Deutsch", "es" to "Español",
    ).map { (id, endonym) -> I18nLanguageEntry(id, endonym, id == "ar", "bundled", listOf("desktop", "common")) }
    val catalogs = mutableMapOf<String, Map<String, String>>()
    var languagesError: Exception? = null
    var catalogError: Exception? = null
    var catalogDelayMs = 0L

    // MARK: Connection and the sidebar

    override fun setListener(listener: GatewayListener) {
        this.listener = listener
    }

    override suspend fun connect(gatewayId: String) {
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
    }

    override suspend fun connectSsh(gatewayId: String, answers: SshAnswers): SshConnectOutcome {
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        return SshConnectOutcome.Connected
    }

    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
        sidebarProfiles.map { ProfileSessions(ProfileSummary(it, null, it == "default", null, null), emptyList(), null) }

    override suspend fun resumeSession(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        includeMessages: Boolean,
    ): SessionSnapshot {
        calls += "resumeSession $sessionId"
        return SessionSnapshot(
            sessionId = sessionId, storedSessionId = sessionId, profile = profile ?: "default", running = false,
            revision = 1, executionGeneration = 1, messageCount = 0u, pending = emptyList(), messages = emptyList(),
            info = emptySessionInfo.copy(title = sessionId.uppercase(), profileName = profile ?: "default"),
        )
    }

    // MARK: Command Center

    override suspend fun gatewayStatus(gatewayId: String, profile: String?): GatewayStatusSummary {
        calls += "gatewayStatus $gatewayId ${profile.orEmpty()}"
        return status
    }

    override suspend fun systemStats(gatewayId: String, profile: String?): GatewaySystemStats {
        calls += "systemStats $gatewayId ${profile.orEmpty()}"
        return systemStats
    }

    override suspend fun gatewayLogs(
        gatewayId: String,
        profile: String?,
        file: String?,
        level: String?,
        component: String?,
        lines: UInt?,
        search: String?,
    ): GatewayLogsResponse {
        calls += "gatewayLogs $gatewayId file=${file ?: "agent"} level=${level ?: "ALL"} search=${search.orEmpty()}"
        val lvl = level?.trim().orEmpty()
        val comp = component?.trim().orEmpty()
        val q = search?.trim().orEmpty()
        val hasFilter = (lvl.isNotEmpty() && !lvl.equals("ALL", ignoreCase = true)) ||
            (comp.isNotEmpty() && !comp.equals("all", ignoreCase = true)) || q.isNotEmpty()
        val f = file ?: "agent"
        val filtered = logsByFile[f].orEmpty().filter { line ->
            (level?.let { line.contains(it) } ?: true) &&
                (search?.let { it.isEmpty() || line.lowercase().contains(it.lowercase()) } ?: true)
        }
        return GatewayLogsResponse(f, filtered, filtered.isNotEmpty() || hasFilter)
    }

    override suspend fun analyticsUsage(gatewayId: String, profile: String?, days: UInt): GatewayAnalytics {
        calls += "analyticsUsage $gatewayId days=$days"
        return analytics.copy(periodDays = days)
    }

    override suspend fun curatorStatus(gatewayId: String, profile: String?): CuratorStatus {
        calls += "curatorStatus $gatewayId"
        val key = "$gatewayId|${profile ?: "default"}"
        return CuratorStatus(true, curatorPaused[key] ?: false, 6.0, curatorLastRun[key], 2.0, 30.0, 90.0)
    }

    override suspend fun curatorSetPaused(gatewayId: String, profile: String?, paused: Boolean): Boolean {
        calls += "curatorSetPaused $gatewayId $paused"
        curatorWriteGates.removeFirstOrNull()?.await()
        curatorPaused["$gatewayId|${profile ?: "default"}"] = paused
        return paused
    }

    override suspend fun curatorRun(gatewayId: String, profile: String?): CuratorRunOutcome {
        calls += "curatorRun $gatewayId"
        curatorWriteGates.removeFirstOrNull()?.await()
        curatorLastRun["$gatewayId|${profile ?: "default"}"] = "2026-11-13T09:15:00Z"
        return CuratorRunOutcome(true, 4242u, "curator-${profile ?: "default"}")
    }

    // MARK: Session Import

    override suspend fun sessionForeignList(
        gatewayId: String,
        profile: String?,
        source: String?,
        offset: UInt?,
        limit: UInt?,
    ): ForeignSessionPage {
        calls += "sessionForeignList $gatewayId source=${source ?: "all"} offset=${offset ?: 0u}"
        val all = foreignRows.filter { source == null || it.source == source }
        val start = (offset ?: 0u).toInt()
        val end = minOf(start + (limit ?: 50u).toInt(), all.size)
        val slice = if (start < all.size) all.subList(start, end) else emptyList()
        return ForeignSessionPage(slice, if (end < all.size) end.toUInt() else null, "hermes-box", 0u)
    }

    override suspend fun sessionForeignPreview(gatewayId: String, profile: String?, id: String): ForeignSessionPreview {
        calls += "sessionForeignPreview $gatewayId $id"
        return ForeignSessionPreview(
            messages = listOf(ForeignTurn("user", "Check cargo"), ForeignTurn("assistant", "Running offline tests")),
            total = 2u, truncated = false, alreadyImported = importedIds[id], cwd = "/srv/repo-a",
        )
    }

    override suspend fun sessionForeignImport(gatewayId: String, profile: String?, id: String): ForeignSessionImportOutcome {
        calls += "sessionForeignImport $gatewayId $id"
        importedIds[id]?.let { return ForeignSessionImportOutcome(it, true) }
        val sid = "imported-${importedIds.size + 1}"
        importedIds[id] = sid
        return ForeignSessionImportOutcome(sid, false)
    }

    // MARK: i18n

    override suspend fun i18nLanguages(gatewayId: String, profile: String?): I18nLanguagesOutcome {
        calls += "i18nLanguages $gatewayId profile=${profile ?: "-"}"
        languagesError?.let { throw it }
        return I18nLanguagesOutcome(languages)
    }

    override suspend fun i18nCatalog(gatewayId: String, profile: String?, lang: String, surface: String?): I18nCatalogOutcome {
        val normalized = i18nNormalizeLocale(lang)
        calls += "i18nCatalog $gatewayId profile=${profile ?: "-"} lang=$normalized surface=${surface ?: "-"}"
        if (catalogDelayMs > 0) delay(catalogDelayMs)
        catalogError?.let { throw it }
        // Mirror `core/src/i18n.rs`: strip locked English-only keys into `blockedLockedKeys`.
        val (blocked, messages) = catalogs[normalized].orEmpty().entries.partition { i18nIsLockedEnglishOnlyKey(it.key) }
        return I18nCatalogOutcome(
            lang = normalized,
            surface = surface ?: "desktop",
            messages = messages.associate { it.key to it.value },
            blockedLockedKeys = blocked.map { it.key }.sorted(),
        )
    }
}

/** An [AppModel] over [OpsI18nFakeGateway] with gateway `g1` connected. */
fun opsWithModel(
    directory: TemporaryFolder,
    prefs: InMemoryPreferences = InMemoryPreferences(),
    configure: (OpsI18nFakeGateway) -> Unit = {},
    block: suspend (MultiGatewayManager, HermesClient, OpsI18nFakeGateway, AppModel) -> Unit,
) {
    val executor = Executors.newSingleThreadExecutor()
    val dispatcher = executor.asCoroutineDispatcher()
    try {
        MultiGatewayManager(directory.newFolder("cfg").absolutePath).use { manager ->
            manager.addGateway(railTestGateway("g1"))
            HermesClient(manager).use { core ->
                val fake = OpsI18nFakeGateway(core).also(configure)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    preferences = prefs,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    runBlocking(dispatcher) {
                        withTimeout(20_000) {
                            model.connections.first { it["g1"] == ConnectionState.Connected }
                            block(manager, core, fake, model)
                        }
                    }
                } finally {
                    runBlocking(dispatcher) { model.close() }
                }
            }
        }
    } finally {
        executor.shutdownNow()
    }
}

/** Poll [condition] on the model's dispatcher, as the Swift suites' `eventually` does. */
suspend fun eventually(what: String, condition: () -> Boolean) {
    repeat(400) {
        if (condition()) return
        delay(5)
    }
    fail("timed out waiting for $what")
}
