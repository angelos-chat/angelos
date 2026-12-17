package tech.route.angelos.android.model

import tech.route.angelos.android.core.ActionStatus
import tech.route.angelos.android.core.BackendPlugin
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.HubPreview
import tech.route.angelos.android.core.HubSearch
import tech.route.angelos.android.core.HubSkill
import tech.route.angelos.android.core.PluginCatalogEntry
import tech.route.angelos.android.core.PluginCatalogLookup
import tech.route.angelos.android.core.PluginInspection
import tech.route.angelos.android.core.PluginInstallOutcome
import tech.route.angelos.android.core.PluginInstallRequest
import tech.route.angelos.android.core.PluginInstallStatus
import tech.route.angelos.android.core.PluginToggleOutcome
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SkillContent
import tech.route.angelos.android.core.SkillRow
import tech.route.angelos.android.core.TerminalBackend
import tech.route.angelos.android.core.TerminalBackends
import tech.route.angelos.android.core.ToolsetRow
import tech.route.angelos.android.core.ToolsetToggleOutcome
import tech.route.angelos.android.core.TranscriptMessage
import java.util.Collections
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay

/**
 * The recording client double for the Capabilities page (`FakeGatewayClient.swift:788-1012`,
 * `// MARK: Capabilities (Batch 6)`): the same call strings, the same defaults and answer queues,
 * the rest delegated to a real (unconnected) core.
 */
internal class CapabilitiesFakeGateway(core: HermesClientInterface) : HermesClientInterface by core {
    private lateinit var listener: GatewayListener
    private val log = Collections.synchronizedList(mutableListOf<String>())
    val fail = mutableMapOf<String, Exception>()

    val calls: List<String> get() = synchronized(log) { log.toList() }

    fun calls(prefix: String): List<String> = calls.filter { it.startsWith(prefix) }

    private fun record(call: String) {
        log += call
        fail[call.substringBefore(' ')]?.let { throw it }
    }

    override fun setListener(listener: GatewayListener) {
        this.listener = listener
    }

    /** Gateways whose credential gives no REST (`noRestGateways`). */
    val noRestGateways = mutableSetOf<String>()

    override fun hasRestAccess(gatewayId: String): Boolean = gatewayId !in noRestGateways

    override suspend fun connect(gatewayId: String) = record("connect $gatewayId")

    /** Gateway → the profiles its sidebar lists (`sidebarRows`). */
    val sidebarProfiles = mutableMapOf<String, List<String>>()

    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
        sidebarProfiles[gatewayId].orEmpty().map { ProfileSessions(ProfileSummary(it, null, it == "default", null, null), emptyList(), null) }

    override suspend fun resumeSession(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        includeMessages: Boolean,
    ): SessionSnapshot {
        record("resumeSession $gatewayId $sessionId")
        val row = TranscriptMessage("user", "History", null, null, null, null, null, 1L, null)
        return SessionSnapshot(
            sessionId = sessionId,
            storedSessionId = sessionId,
            profile = profile ?: "default",
            running = false,
            revision = 1L,
            executionGeneration = 1L,
            messageCount = 1u,
            messages = listOf(row),
            pending = emptyList(),
            info = emptySessionInfo.copy(title = "S1"),
        )
    }

    override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) =
        record("respondSudo $requestId")

    // MARK: - Capabilities

    /** "gateway/profile" → its skills, toolsets, plugins. */
    val capSkills = Collections.synchronizedMap(mutableMapOf<String, List<SkillRow>>())
    val capToolsets = Collections.synchronizedMap(mutableMapOf<String, List<ToolsetRow>>())
    val capPlugins = Collections.synchronizedMap(mutableMapOf<String, List<BackendPlugin>>())
    var terminal = TerminalBackends(
        active = "local",
        backends = listOf(
            TerminalBackend("local", "Local", "", active = true, status = "ready", detail = null),
            TerminalBackend("docker", "Docker", "", active = false, status = "needs_setup", detail = "not set up"),
        ),
    )
    val hubHits = Collections.synchronizedList(mutableListOf<HubSkill>())

    /** Action name → statuses still to answer (the last one repeats). */
    private val actionStatuses = Collections.synchronizedMap(mutableMapOf<String, List<ActionStatus>>())

    /** `null`: the action ends with no exit code (the gateway lost the run). */
    var hubActionExit: Long? = 0L
    var hubActionLines: List<String> = listOf("done")
    var skillContentDelayMs: Long? = null
    val pluginCatalog = mutableMapOf(
        "obsidian" to PluginCatalogEntry("obsidian", "acme/obsidian-plugin", "1111111111111111111111111111111111111111", "", "official"),
    )

    /** Queue of `inspectPlugin` answers; falls back to a default agent-only ok. */
    val pluginInspections = mutableListOf<PluginInspection>()

    /** Queue of `installAgentPlugin` answers; falls back to Installed ok. */
    val pluginInstallOutcomes = mutableListOf<PluginInstallOutcome>()
    var inspectPluginError: HermesException? = null
    var installPluginError: HermesException? = null
    var capabilityWriteDelayMs: Long? = null

    /** When set, `installAgentPlugin` waits for it (an install in flight). */
    var installGate: CompletableDeferred<Unit>? = null
    val pluginInstallRequests = Collections.synchronizedList(mutableListOf<Pair<String, PluginInstallRequest>>())

    private fun <T> MutableList<T>.next(): T? = when {
        isEmpty() -> null
        size > 1 -> removeAt(0)
        else -> this[0]
    }

    override suspend fun capabilitySkills(gatewayId: String, profile: String): List<SkillRow> {
        record("capabilitySkills $gatewayId $profile")
        return capSkills["$gatewayId/$profile"].orEmpty()
    }

    override suspend fun setSkillEnabled(gatewayId: String, profile: String, name: String, enabled: Boolean) {
        record("setSkillEnabled $gatewayId $profile $name $enabled")
        val key = "$gatewayId/$profile"
        capSkills[key] = capSkills[key]?.map { if (it.name == name) it.copy(enabled = enabled) else it }
    }

    override suspend fun setSkillLocked(gatewayId: String, profile: String, name: String, locked: Boolean) =
        record("setSkillLocked $name $locked")

    override suspend fun skillContent(gatewayId: String, profile: String, name: String): SkillContent {
        record("skillContent $profile $name")
        skillContentDelayMs?.let { delay(it) }
        return SkillContent(name, "# $name ($profile)", "/s/$name/SKILL.md")
    }

    override suspend fun hubOfficialSkills(gatewayId: String, profile: String): List<HubSkill> {
        record("hubOfficialSkills $profile")
        return emptyList()
    }

    override suspend fun hubSearch(gatewayId: String, profile: String, query: String): HubSearch {
        record("hubSearch $profile $query")
        return HubSearch(synchronized(hubHits) { hubHits.filter { it.name.contains(query) } }, emptyList())
    }

    override suspend fun hubPreview(gatewayId: String, profile: String, identifier: String): HubPreview {
        record("hubPreview $identifier")
        val skill = synchronized(hubHits) { hubHits.firstOrNull { it.identifier == identifier } }
            ?: throw HermesException.Rpc(404L, "Skill not found")
        return HubPreview(skill, "# ${skill.name}", listOf("SKILL.md"))
    }

    override suspend fun hubInstall(gatewayId: String, profile: String, identifier: String): String {
        record("hubInstall $gatewayId $profile $identifier")
        val name = "skills-install-$identifier"
        actionStatuses[name] = listOf(
            ActionStatus(name, running = true, exitCode = null, lines = listOf("working")),
            ActionStatus(name, running = false, exitCode = hubActionExit, lines = hubActionLines),
        )
        val hit = synchronized(hubHits) { hubHits.firstOrNull { it.identifier == identifier } }
        if (hubActionExit == 0L && hit != null) {
            val key = "$gatewayId/$profile"
            capSkills[key] = capSkills[key].orEmpty() + skill(hit.name, provenance = "hub")
        }
        return name
    }

    override suspend fun hubUninstall(gatewayId: String, profile: String, name: String): String {
        record("hubUninstall $gatewayId $profile $name")
        val action = "skills-uninstall-$name"
        actionStatuses[action] = listOf(ActionStatus(action, running = false, exitCode = 0L, lines = listOf("removed")))
        val key = "$gatewayId/$profile"
        capSkills[key] = capSkills[key]?.filterNot { it.name == name }
        return action
    }

    override suspend fun actionStatus(gatewayId: String, profile: String, name: String): ActionStatus {
        record("actionStatus $name")
        synchronized(actionStatuses) {
            val queue = actionStatuses[name]
            val first = queue?.firstOrNull() ?: throw HermesException.Rpc(404L, "Unknown action: $name")
            if (queue.size > 1) actionStatuses[name] = queue.drop(1)
            return first
        }
    }

    override suspend fun capabilityToolsets(gatewayId: String, profile: String): List<ToolsetRow> {
        record("capabilityToolsets $profile")
        return capToolsets["$gatewayId/$profile"].orEmpty()
    }

    override suspend fun setToolsetEnabled(gatewayId: String, profile: String, name: String, enabled: Boolean): ToolsetToggleOutcome {
        record("setToolsetEnabled $profile $name $enabled")
        return ToolsetToggleOutcome(enabled, if (enabled && name == "computer_use") "cua_driver" else null)
    }

    override suspend fun terminalBackends(gatewayId: String, profile: String): TerminalBackends {
        record("terminalBackends $profile")
        return terminal
    }

    override suspend fun selectTerminalBackend(gatewayId: String, profile: String, backend: String) {
        capabilityWriteDelayMs?.let { delay(it) }
        record("selectTerminalBackend $backend")
        terminal = terminal.copy(active = backend, backends = terminal.backends.map { it.copy(active = it.name == backend) })
    }

    override suspend fun backendPlugins(gatewayId: String, profile: String): List<BackendPlugin> {
        record("backendPlugins $profile")
        return capPlugins["$gatewayId/$profile"].orEmpty()
    }

    override suspend fun setBackendPluginEnabled(gatewayId: String, profile: String, key: String, enable: Boolean): PluginToggleOutcome {
        record("setBackendPluginEnabled $key $enable")
        return PluginToggleOutcome(unchanged = false, restartRequired = false)
    }

    override suspend fun removeBackendPlugin(gatewayId: String, profile: String, name: String) =
        record("removeBackendPlugin $name")

    override suspend fun lookupPluginCatalog(gatewayId: String, profile: String, name: String): PluginCatalogLookup {
        record("lookupPluginCatalog $profile $name")
        pluginCatalog[name]?.let { return PluginCatalogLookup("found", it) }
        val valid = name.isNotEmpty() && name.all { it.isLetterOrDigit() || it == '-' || it == '_' }
        return PluginCatalogLookup(if (valid) "unknown" else "invalid_name", null)
    }

    override suspend fun inspectPlugin(gatewayId: String, profile: String, identifier: String?, catalogName: String?): PluginInspection {
        record("inspectPlugin $profile ${identifier ?: "-"} catalog=${catalogName ?: "-"}")
        inspectPluginError?.let { throw it }
        return pluginInspections.next() ?: PluginInspection(
            ok = true, agent = true, desktop = false,
            agentName = catalogName ?: identifier?.substringAfterLast('/'),
            desktopName = null, sha = "a".repeat(40),
            warnings = emptyList(), insecure = false, error = null, unavailable = false, timedOut = false,
        )
    }

    override suspend fun installAgentPlugin(gatewayId: String, profile: String, request: PluginInstallRequest): PluginInstallOutcome {
        record(
            "installAgentPlugin $profile id=${request.identifier ?: "-"} catalog=${request.catalogName ?: "-"} " +
                "force=${request.force} enable=${request.enable} ref=${request.refSha ?: "-"} inspected=${request.inspectedSha ?: "-"}",
        )
        pluginInstallRequests += profile to request
        installGate?.await()
        installPluginError?.let { throw it }
        val outcome = pluginInstallOutcomes.next() ?: outcome(
            PluginInstallStatus.INSTALLED,
            pluginName = request.catalogName ?: request.identifier?.substringAfterLast('/') ?: "plugin",
            enabled = request.enable,
            sha = request.refSha ?: request.inspectedSha ?: "a".repeat(40),
        )
        val name = outcome.pluginName
        if (outcome.status == PluginInstallStatus.INSTALLED && name != null) {
            val key = "$gatewayId/$profile"
            capPlugins[key] = capPlugins[key].orEmpty().filterNot { it.name == name } + BackendPlugin(
                name, "tools/$name", "1.0.0", "", if (request.catalogName == null) "git" else "catalog",
                if (outcome.enabled) "enabled" else "disabled", emptyList(), false,
            )
        }
        return outcome
    }

    companion object {
        fun skill(name: String, enabled: Boolean = true, provenance: String = "agent", usage: UInt = 0u) =
            SkillRow(name, "$name skill", "general", enabled, locked = false, provenance = provenance, usage = usage)

        fun toolset(name: String, enabled: Boolean = true) =
            ToolsetRow(name, name.replaceFirstChar { it.uppercase() }, "", "CLI", enabled, configured = true, tools = listOf("${name}_run"))

        fun hub(name: String, identifier: String, source: String = "official", trust: String = "builtin") =
            HubSkill(name, "", source, identifier, trust, null, emptyList(), null, installed = false)

        fun inspection(
            agent: Boolean = true,
            desktop: Boolean = false,
            agentName: String? = null,
            desktopName: String? = null,
            sha: String? = "a".repeat(40),
            warnings: List<String> = emptyList(),
            insecure: Boolean = false,
        ) = PluginInspection(true, agent, desktop, agentName, desktopName, sha, warnings, insecure, null, false, false)

        fun outcome(
            status: PluginInstallStatus,
            pluginName: String? = null,
            enabled: Boolean = false,
            sha: String? = null,
            missingEnv: List<String> = emptyList(),
            liveMcpServers: List<tech.route.angelos.android.core.PluginLiveServer> = emptyList(),
            liveSkills: List<String> = emptyList(),
            nextChat: Boolean = false,
            error: String? = null,
        ) = PluginInstallOutcome(
            status = status, pluginName = pluginName, enabled = enabled, sha = sha, afterInstallPath = null,
            warnings = emptyList(), missingEnv = missingEnv, pythonDependencies = emptyList(), knownIssues = emptyList(),
            liveMcpServers = liveMcpServers, liveSkills = liveSkills, nextChat = nextChat, restartRequired = false, error = error,
        )
    }
}
