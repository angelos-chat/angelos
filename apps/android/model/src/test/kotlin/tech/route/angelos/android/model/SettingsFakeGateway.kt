package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConfigDocument
import tech.route.angelos.android.core.ConfigFieldSchema
import tech.route.angelos.android.core.ConfigSchema
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.CustomEndpoint
import tech.route.angelos.android.core.CustomEndpointActivated
import tech.route.angelos.android.core.CustomEndpointMutationResult
import tech.route.angelos.android.core.CustomEndpointUpsertRequest
import tech.route.angelos.android.core.CustomEndpointValidationOutcome
import tech.route.angelos.android.core.EnvVarEntry
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.OAuthPollState
import tech.route.angelos.android.core.OAuthProviderInfo
import tech.route.angelos.android.core.OAuthProviderStatus
import tech.route.angelos.android.core.OAuthStartSession
import tech.route.angelos.android.core.OAuthSubmitOutcome
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProviderValidationOutcome
import tech.route.angelos.android.core.VaultAddRequest
import tech.route.angelos.android.core.VaultItem
import tech.route.angelos.android.core.VaultSource
import java.util.concurrent.Executors
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.fail
import org.junit.rules.TemporaryFolder

/**
 * The Settings panes' gateway, in memory (the Batch 8 half of `FakeGatewayClient.swift`): config
 * read/write with a merge, Providers & OAuth, custom endpoints, env and the vault. Calls are
 * logged without secret values, as the Swift fake logs them.
 */
class SettingsFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
    private lateinit var listener: GatewayListener
    val calls = mutableListOf<String>()
    val fail = mutableMapOf<String, HermesException>()
    val sidebarRows = mutableMapOf<String, List<ProfileSessions>>()

    fun calls(prefix: String): List<String> = calls.filter { it.startsWith(prefix) }

    private fun record(entry: String) {
        calls += entry
        fail[entry.substringBefore(' ')]?.let { throw it }
    }

    private fun scopeKey(gatewayId: String, profile: String?) = "$gatewayId/${profile?.takeIf { it.isNotEmpty() } ?: "default"}"

    override fun setListener(listener: GatewayListener) {
        this.listener = listener
    }

    override suspend fun connect(gatewayId: String) {
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
    }

    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
        sidebarRows[gatewayId] ?: listOf(profileRow("default"))

    fun dropConnection(gatewayId: String) {
        listener.onConnectionState(gatewayId, ConnectionStatus.Disconnected)
    }

    /** A gateway event as the core forwards it (`platforms.changed`, …). */
    fun emitGateway(gatewayId: String, type: String, payloadJson: String = "{}") =
        listener.onGatewayEvent(gatewayId, type, payloadJson)

    // MARK: Config

    val storedConfigs = mutableMapOf<String, String>()
    var defaultConfigJson =
        """{"approvals":{"mode":"smart","timeout":120},"display":{"personality":"","show_reasoning":true},"memory":{"provider":""},"toolsets":["web","terminal"]}"""
    var storedConfigSchema = ConfigSchema(
        fields = listOf(
            field("approvals.mode", "select", "security", "Approval mode", listOf("manual", "smart", "off")),
            field("display.show_reasoning", "boolean", "display", "Show reasoning blocks"),
            field("tts.provider", "select", "tts", "TTS provider", listOf("edge", "openai")),
            field("tts.openai.voice", "select", "tts", "OpenAI voice"),
            field("toolsets", "list", "agent", "Enabled toolsets"),
        ),
        categoryOrder = listOf("general", "security", "display", "tts", "agent"),
    )
    var configReadDelayMs = 0L

    override suspend fun configDefaults(gatewayId: String): String {
        record("configDefaults $gatewayId")
        return defaultConfigJson
    }

    override suspend fun configRead(gatewayId: String, profile: String?, includeDefaults: Boolean): ConfigDocument {
        val key = scopeKey(gatewayId, profile)
        record("configRead ${key.replace('/', ' ')} $includeDefaults")
        if (configReadDelayMs > 0) delay(configReadDelayMs)
        return ConfigDocument(key.substringAfter('/'), storedConfigs[key] ?: defaultConfigJson, includeDefaults)
    }

    override suspend fun configSchema(gatewayId: String, profile: String?): ConfigSchema {
        record("configSchema ${scopeKey(gatewayId, profile).replace('/', ' ')}")
        return storedConfigSchema
    }

    override suspend fun configWrite(gatewayId: String, profile: String?, patchJson: String, preserveLanguage: Boolean) {
        val key = scopeKey(gatewayId, profile)
        record("configWrite ${key.replace('/', ' ')} preserveLanguage=$preserveLanguage $patchJson")
        val base = SettingsJson.parse(storedConfigs[key] ?: defaultConfigJson) as Map<*, *>
        val over = SettingsJson.parse(patchJson) as Map<*, *>
        storedConfigs[key] = SettingsJson.write(merge(base, over))
    }

    private fun merge(base: Map<*, *>, over: Map<*, *>): Map<String, Any?> {
        val out = base.entries.associate { it.key.toString() to it.value }.toMutableMap()
        for ((k, v) in over) {
            val existing = out[k.toString()]
            out[k.toString()] = if (v is Map<*, *> && existing is Map<*, *>) merge(existing, v) else v
        }
        return out
    }

    // MARK: Env

    var envDelayMs = 0L
    val envSecretsByScope = mutableMapOf<String, MutableMap<String, String>>(
        "g1/default" to mutableMapOf("OPENAI_API_KEY" to "sk-seed-openai-secret-9999"),
    )

    override suspend fun envList(gatewayId: String, profile: String?): List<EnvVarEntry> {
        val k = scopeKey(gatewayId, profile)
        record("envList $k")
        if (envDelayMs > 0) delay(envDelayMs)
        val secrets = envSecretsByScope[k].orEmpty()
        return listOf(
            EnvVarEntry(
                key = "OPENAI_API_KEY",
                isSet = "OPENAI_API_KEY" in secrets,
                redactedValue = secrets["OPENAI_API_KEY"]?.let { "sk-s...9999" },
                description = "OpenAI API key",
                url = "https://platform.openai.com",
                category = "llm_provider",
                isPassword = true,
                tools = emptyList(),
                advanced = false,
                channelManaged = false,
                provider = "openai",
                providerLabel = "OpenAI",
                providerProfiles = emptyList(),
                providerPrimary = true,
                custom = false,
            ),
        )
    }

    /** The core refuses a masked preview before any request (`credentials.rs` `env_set`). */
    override suspend fun envSet(gatewayId: String, key: String, value: String, providerSetup: Boolean, profile: String?) {
        if (value.startsWith("«redacted") || (value.startsWith("\${") && value.endsWith("}"))) {
            throw HermesException.InvalidConfig("Refusing to save a masked credential preview.")
        }
        val k = scopeKey(gatewayId, profile)
        record("envSet $k $key")
        envSecretsByScope.getOrPut(k) { mutableMapOf() }[key] = value
    }

    override suspend fun envDelete(gatewayId: String, key: String, profile: String?) {
        val k = scopeKey(gatewayId, profile)
        record("envDelete $k $key")
        envSecretsByScope[k]?.remove(key)
    }

    override suspend fun envReveal(gatewayId: String, key: String, profile: String?): String {
        val k = scopeKey(gatewayId, profile)
        record("envReveal $k $key")
        return envSecretsByScope[k]?.get(key) ?: throw HermesException.Rpc(404L, "Not set")
    }

    override suspend fun providerValidate(gatewayId: String, key: String, value: String, apiKey: String?): ProviderValidationOutcome {
        record("providerValidate $gatewayId $key")
        return ProviderValidationOutcome(true, true, "Verified", listOf("gpt-5"), "https://api.openai.com/v1")
    }

    // MARK: OAuth

    /** Provider id → the status its sign-in ends with after one `pending` poll (default `approved`). */
    val oauthPollOutcome = mutableMapOf<String, String>()
    private val oauthLoggedInByScope = mutableMapOf<String, MutableSet<String>>()
    private val oauthPollCount = mutableMapOf<String, Int>()
    private val oauthSessionProfile = mutableMapOf<String, String?>()

    override suspend fun oauthProviders(gatewayId: String, profile: String?): List<OAuthProviderInfo> {
        val k = scopeKey(gatewayId, profile)
        record("oauthProviders $k")
        val logged = oauthLoggedInByScope[k].orEmpty()
        return listOf(
            OAuthProviderInfo(
                id = "nous", name = "Nous Portal", flow = "device_code", cliCommand = "hermes auth nous",
                docsUrl = "https://portal.nousresearch.com", disconnectable = true,
                status = OAuthProviderStatus(
                    loggedIn = "nous" in logged, source = "hermes", sourceLabel = "Hermes OAuth",
                    tokenPreview = if ("nous" in logged) "nous...1234" else null,
                    hasRefreshToken = true, freeTier = true,
                ),
            ),
            OAuthProviderInfo(
                id = "claude-pkce", name = "Anthropic PKCE", flow = "pkce", cliCommand = "hermes auth claude",
                docsUrl = "https://console.anthropic.com", disconnectable = true,
                status = OAuthProviderStatus(loggedIn = "claude-pkce" in logged, source = "hermes", hasRefreshToken = false, freeTier = false),
            ),
            OAuthProviderInfo(
                id = "anthropic", name = "Claude Code (External)", flow = "external", cliCommand = "claude setup-token",
                disconnectHint = "Disconnect via Claude CLI", disconnectCommand = "claude logout", disconnectable = false,
                status = OAuthProviderStatus(
                    loggedIn = true, source = "external", sourceLabel = "CLI", hasRefreshToken = false, freeTier = false, accountTier = "max",
                ),
            ),
        )
    }

    override suspend fun oauthStart(gatewayId: String, providerId: String, profile: String?): OAuthStartSession {
        record("oauthStart ${scopeKey(gatewayId, profile)} $providerId")
        if (providerId == "claude-pkce") {
            oauthSessionProfile["sess-pkce"] = profile
            return OAuthStartSession(
                "sess-pkce", "pkce", null, null, "https://console.anthropic.com/oauth/authorize?state=1", 300uL, 2uL,
            )
        }
        oauthSessionProfile["sess-$providerId"] = profile
        return OAuthStartSession(
            "sess-$providerId", "device_code", "ABCD-1234", "https://auth.example.com/device/$providerId", null, 300uL, 1uL,
        )
    }

    override suspend fun oauthSubmit(
        gatewayId: String,
        providerId: String,
        sessionId: String,
        code: String,
        profile: String?,
    ): OAuthSubmitOutcome {
        val k = scopeKey(gatewayId, profile)
        record("oauthSubmit $k $providerId $sessionId")
        if (code == "bad") return OAuthSubmitOutcome(false, null, "Invalid code")
        oauthLoggedInByScope.getOrPut(k) { mutableSetOf() } += providerId
        return OAuthSubmitOutcome(true, "Signed in", null)
    }

    override suspend fun oauthPoll(gatewayId: String, providerId: String, sessionId: String, profile: String?): OAuthPollState {
        val k = scopeKey(gatewayId, profile)
        record("oauthPoll $k $providerId $sessionId")
        val next = (oauthPollCount[sessionId] ?: 0) + 1
        oauthPollCount[sessionId] = next
        if (next < 2) return OAuthPollState("pending", null)
        val outcome = oauthPollOutcome[providerId] ?: "approved"
        if (outcome != "approved") return OAuthPollState(outcome, null)
        oauthLoggedInByScope.getOrPut(k) { mutableSetOf() } += providerId
        return OAuthPollState("approved", null)
    }

    /** Upstream refuses a cancel whose profile isn't the session's (`oauth.py:976-981`). */
    override suspend fun oauthCancel(gatewayId: String, sessionId: String, profile: String?) {
        record("oauthCancel ${scopeKey(gatewayId, profile)} $sessionId")
        if (!oauthSessionProfile.containsKey(sessionId)) return
        if (oauthSessionProfile[sessionId] != profile) throw HermesException.Rpc(400L, "OAuth session profile mismatch")
        oauthSessionProfile.remove(sessionId)
    }

    override suspend fun oauthDisconnect(gatewayId: String, providerId: String, profile: String?) {
        val k = scopeKey(gatewayId, profile)
        record("oauthDisconnect $k $providerId")
        oauthLoggedInByScope[k]?.remove(providerId)
    }

    override suspend fun nousHandoff(gatewayId: String, profile: String?): String {
        record("nousHandoff $gatewayId")
        return """{"free_tier":true}"""
    }

    // MARK: Custom endpoints

    private val customEndpointsByScope = mutableMapOf<String, List<CustomEndpoint>>()
    /** Every upsert's request with its key presence only, never the key. */
    val upsertKeyPresence = mutableListOf<Boolean>()

    override suspend fun customEndpointsList(gatewayId: String, profile: String?): List<CustomEndpoint> {
        val k = scopeKey(gatewayId, profile)
        record("customEndpointsList $k")
        return customEndpointsByScope[k].orEmpty()
    }

    private fun refuseUnknownApiMode(request: CustomEndpointUpsertRequest) {
        val mode = request.apiMode ?: return
        if (mode !in listOf("", "chat_completions", "codex_responses", "anthropic_messages")) {
            throw HermesException.Rpc(422L, "api_mode: Input should be '', 'chat_completions', 'codex_responses' or 'anthropic_messages'")
        }
    }

    override suspend fun customEndpointValidate(gatewayId: String, request: CustomEndpointUpsertRequest): CustomEndpointValidationOutcome {
        record("customEndpointValidate $gatewayId ${request.baseUrl}")
        refuseUnknownApiMode(request)
        val ok = !request.baseUrl.contains("unreachable")
        return CustomEndpointValidationOutcome(
            ok, ok, if (ok) "Reachable" else "Connection refused", if (ok) listOf("qwen3-32b") else emptyList(),
            emptyList(), "chat_completions", request.baseUrl,
        )
    }

    override suspend fun customEndpointUpsert(
        gatewayId: String,
        request: CustomEndpointUpsertRequest,
        profile: String?,
    ): CustomEndpointMutationResult {
        val k = scopeKey(gatewayId, profile)
        record("customEndpointUpsert $k ${request.name}")
        refuseUnknownApiMode(request)
        upsertKeyPresence += !request.apiKey.isNullOrEmpty()
        val id = request.id ?: request.name.lowercase().replace(" ", "-")
        val item = CustomEndpoint(
            id = id, name = request.name, baseUrl = request.baseUrl, model = request.model,
            models = request.models.ifEmpty { listOf(request.model) }, apiMode = request.apiMode ?: "",
            contextLength = request.contextLength, discoverModels = request.discoverModels,
            hasApiKey = !request.apiKey.isNullOrEmpty(), apiKeyPreview = request.apiKey?.let { "sk-c...1111" },
            isCurrent = request.makeDefault, source = "custom",
        )
        val list = customEndpointsByScope[k].orEmpty().filterNot { it.id == id } + item
        customEndpointsByScope[k] = list
        return CustomEndpointMutationResult(list, id)
    }

    override suspend fun customEndpointActivate(gatewayId: String, endpointId: String, profile: String?): CustomEndpointActivated {
        val k = scopeKey(gatewayId, profile)
        record("customEndpointActivate $k $endpointId")
        val list = customEndpointsByScope[k].orEmpty().map { it.copy(isCurrent = it.id == endpointId) }
        customEndpointsByScope[k] = list
        return CustomEndpointActivated("custom:$endpointId", list.firstOrNull { it.id == endpointId }?.model ?: "qwen3-32b")
    }

    override suspend fun customEndpointDelete(gatewayId: String, endpointId: String, profile: String?): List<CustomEndpoint> {
        val k = scopeKey(gatewayId, profile)
        record("customEndpointDelete $k $endpointId")
        val list = customEndpointsByScope[k].orEmpty().filterNot { it.id == endpointId }
        customEndpointsByScope[k] = list
        return list
    }

    // MARK: Vault

    var vaultDelayMs = 0L
    var vaultOldGatewayError: HermesException? = null
    val expectedPasswords = mutableMapOf("bitwarden" to "correct-bw-pw")
    private val vaultItemsByScope = mutableMapOf<String, List<VaultItem>>()
    private val vaultSourcesByScope = mutableMapOf<String, List<VaultSource>>()
    private var nextVaultSeq = 2

    private fun seededVaultItems() = listOf(
        VaultItem("v_1", "login", "GitHub", "https://github.com", "2026-11-01T12:00:00Z", "octocat", "username", true, emptyList(), "local"),
    )

    private fun seededVaultSources() = listOf(
        VaultSource("local", "Local Vault", true, false, true, true),
        VaultSource("bitwarden", "Bitwarden", false, true, false, true),
        VaultSource("onepassword", "1Password", false, true, false, false),
    )

    private suspend fun vaultGate() {
        if (vaultDelayMs > 0) delay(vaultDelayMs)
        vaultOldGatewayError?.let { throw it }
    }

    override suspend fun vaultList(gatewayId: String, profile: String?): List<VaultItem> {
        record("vaultList $gatewayId ${profile ?: "default"}")
        vaultGate()
        return vaultItemsByScope.getOrPut(scopeKey(gatewayId, profile)) { seededVaultItems() }
    }

    override suspend fun vaultSources(gatewayId: String, profile: String?): List<VaultSource> {
        record("vaultSources $gatewayId ${profile ?: "default"}")
        vaultGate()
        return vaultSourcesByScope.getOrPut(scopeKey(gatewayId, profile)) { seededVaultSources() }
    }

    override suspend fun vaultSourceSet(gatewayId: String, name: String, enabled: Boolean, profile: String?): Boolean {
        record("vaultSourceSet $gatewayId $name $enabled")
        vaultGate()
        val k = scopeKey(gatewayId, profile)
        val sources = vaultSourcesByScope[k] ?: seededVaultSources()
        val source = sources.firstOrNull { it.name == name } ?: throw HermesException.Rpc(5095L, "Unknown source")
        if (enabled && !source.installed) throw HermesException.Rpc(5095L, "${source.displayName} is not installed.")
        vaultSourcesByScope[k] = sources.map { if (it.name == name) it.copy(enabled = enabled) else it }
        return enabled
    }

    /** Never records the password. */
    override suspend fun vaultUnlock(gatewayId: String, name: String, password: String, profile: String?): Boolean {
        record("vaultUnlock $gatewayId $name")
        vaultGate()
        expectedPasswords[name]?.let { if (it != password) throw HermesException.Rpc(5095L, "Incorrect master password for $name.") }
        val k = scopeKey(gatewayId, profile)
        vaultSourcesByScope[k] = (vaultSourcesByScope[k] ?: seededVaultSources()).map { if (it.name == name) it.copy(unlocked = true) else it }
        return true
    }

    override suspend fun vaultLock(gatewayId: String, name: String?, profile: String?): Boolean {
        record("vaultLock $gatewayId ${name ?: "all"}")
        vaultGate()
        val k = scopeKey(gatewayId, profile)
        vaultSourcesByScope[k] = (vaultSourcesByScope[k] ?: seededVaultSources()).map {
            if (it.needsUnlock && (name == null || it.name == name)) it.copy(unlocked = false) else it
        }
        return true
    }

    /** Never records a secret field; keeps the last request for assertions. */
    var lastVaultAdd: VaultAddRequest? = null

    override suspend fun vaultAdd(gatewayId: String, request: VaultAddRequest, profile: String?): String {
        record("vaultAdd $gatewayId ${request.label}")
        vaultGate()
        lastVaultAdd = request
        val k = scopeKey(gatewayId, profile)
        val id = "v_${nextVaultSeq++}"
        vaultItemsByScope[k] = (vaultItemsByScope[k] ?: seededVaultItems()) + VaultItem(
            id, request.kind, request.label, request.origin.ifEmpty { null }, "2026-11-13T10:00:00Z",
            request.identifier.ifEmpty { null }, request.identifierType, request.otpSecret.isNotEmpty(), emptyList(), "local",
        )
        return id
    }

    override suspend fun vaultRemove(gatewayId: String, id: String, profile: String?): Boolean {
        record("vaultRemove $gatewayId $id")
        vaultGate()
        val k = scopeKey(gatewayId, profile)
        val items = vaultItemsByScope[k] ?: seededVaultItems()
        vaultItemsByScope[k] = items.filterNot { it.id == id }
        return items.any { it.id == id }
    }

    companion object {
        fun profileRow(name: String) = ProfileSessions(ProfileSummary(name, null, name == "default", null, null), emptyList(), null)

        fun field(key: String, type: String, category: String, description: String? = null, options: List<String> = emptyList()) =
            ConfigFieldSchema(key, type, category, description, options, false, false)
    }
}

fun settingsTestGateway(id: String, isActive: Boolean = true): GatewayConfig = railTestGateway(id).copy(isActive = isActive)

/**
 * An [AppModel] over [SettingsFakeGateway] with [gateways] connected and their sidebars read.
 * [profiles] lists each gateway's profiles (default: `default`).
 */
fun settingsWithModel(
    directory: TemporaryFolder,
    gateways: List<GatewayConfig> = listOf(settingsTestGateway("g1")),
    profiles: Map<String, List<String>> = emptyMap(),
    configure: (SettingsFakeGateway) -> Unit = {},
    block: suspend (SettingsFakeGateway, AppModel) -> Unit,
) {
    val executor = Executors.newSingleThreadExecutor()
    val dispatcher = executor.asCoroutineDispatcher()
    try {
        MultiGatewayManager(directory.newFolder("cfg").absolutePath).use { manager ->
            gateways.forEach { manager.addGateway(it) }
            HermesClient(manager).use { core ->
                val fake = SettingsFakeGateway(core)
                for ((gatewayId, names) in profiles) fake.sidebarRows[gatewayId] = names.map { SettingsFakeGateway.profileRow(it) }
                configure(fake)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    runBlocking(dispatcher) {
                        withTimeout(20_000) {
                            for (gateway in gateways) {
                                model.connections.first { it[gateway.id] == ConnectionState.Connected }
                            }
                            for (gateway in gateways) {
                                settingsEventually("${gateway.id} sidebar") { model.chat.profiles(gateway.id).isNotEmpty() }
                            }
                            block(fake, model)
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

suspend fun settingsEventually(what: String, timeoutMs: Long = 4_000, condition: () -> Boolean) {
    val deadline = System.currentTimeMillis() + timeoutMs
    while (System.currentTimeMillis() < deadline) {
        if (condition()) return
        delay(10)
    }
    fail("timed out waiting for $what")
}
