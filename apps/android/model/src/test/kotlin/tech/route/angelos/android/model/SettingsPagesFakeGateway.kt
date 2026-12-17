package tech.route.angelos.android.model

import tech.route.angelos.android.core.AuxReasoningUpdate
import tech.route.angelos.android.core.BillingAutoReload
import tech.route.angelos.android.core.BillingAutoReloadCard
import tech.route.angelos.android.core.BillingCardInfo
import tech.route.angelos.android.core.BillingChargeOutcome
import tech.route.angelos.android.core.BillingChargeStatus
import tech.route.angelos.android.core.BillingMonthlyCap
import tech.route.angelos.android.core.BillingMutationOutcome
import tech.route.angelos.android.core.BillingPaymentMethod
import tech.route.angelos.android.core.BillingState
import tech.route.angelos.android.core.CurrentSubscription
import tech.route.angelos.android.core.AuxiliaryModelsState
import tech.route.angelos.android.core.AuxiliaryTaskAssignment
import tech.route.angelos.android.core.CronBlueprint
import tech.route.angelos.android.core.CronBlueprintField
import tech.route.angelos.android.core.CronBlueprintSlotValue
import tech.route.angelos.android.core.CronCancelOutcome
import tech.route.angelos.android.core.CronDeliveryTarget
import tech.route.angelos.android.core.CronJob
import tech.route.angelos.android.core.CronJobAction
import tech.route.angelos.android.core.CronJobCreateInput
import tech.route.angelos.android.core.CronJobExecution
import tech.route.angelos.android.core.CronJobUpdatePatch
import tech.route.angelos.android.core.CronManageJob
import tech.route.angelos.android.core.CronRun
import tech.route.angelos.android.core.DelegationActiveSubagent
import tech.route.angelos.android.core.DelegationBackendInfo
import tech.route.angelos.android.core.DelegationLiveStatus
import tech.route.angelos.android.core.DelegationModelMapSaveOutcome
import tech.route.angelos.android.core.DelegationModelRoute
import tech.route.angelos.android.core.DelegationProfileRoute
import tech.route.angelos.android.core.DelegationProfileRoutesSaveOutcome
import tech.route.angelos.android.core.DelegationRoutingState
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessagingEnvVarInfo
import tech.route.angelos.android.core.MessagingPlatformEnvUpdate
import tech.route.angelos.android.core.MessagingPlatformInfo
import tech.route.angelos.android.core.MessagingPlatformTestResult
import tech.route.angelos.android.core.MessagingPlatformUpdateResult
import tech.route.angelos.android.core.MoaConfig
import tech.route.angelos.android.core.PairingState
import tech.route.angelos.android.core.PairingUser
import tech.route.angelos.android.core.ProfileDeleteOutcome
import tech.route.angelos.android.core.ProfileDescribeAutoOutcome
import tech.route.angelos.android.core.ProfileExportOutcome
import tech.route.angelos.android.core.ProfileImportOutcome
import tech.route.angelos.android.core.ProfileListEntry
import tech.route.angelos.android.core.ProfileRenameOutcome
import tech.route.angelos.android.core.ProfileRestCreateOutcome
import tech.route.angelos.android.core.ProfileRestCreateRequest
import tech.route.angelos.android.core.ProfileSoulDocument
import tech.route.angelos.android.core.MoaModelSlot
import tech.route.angelos.android.core.MoaPreset
import tech.route.angelos.android.core.ModelAssignmentRequest
import tech.route.angelos.android.core.ModelInfo
import tech.route.angelos.android.core.ModelSetOutcome
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.RecommendedDefaultModel
import tech.route.angelos.android.core.RelayLinkCode
import tech.route.angelos.android.core.RelayLinkCodeState
import tech.route.angelos.android.core.RelayLinkedAccount
import tech.route.angelos.android.core.RelayLinksState
import tech.route.angelos.android.core.RelayPlatformLinks
import tech.route.angelos.android.core.SettingsModelCapabilities
import tech.route.angelos.android.core.SettingsModelOptions
import tech.route.angelos.android.core.SettingsModelProvider
import tech.route.angelos.android.core.StaleAuxPin
import tech.route.angelos.android.core.SubscriptionPreview
import tech.route.angelos.android.core.SubscriptionState
import tech.route.angelos.android.core.SubscriptionTierOption
import tech.route.angelos.android.core.SubscriptionUpgradeOutcome
import tech.route.angelos.android.core.TelegramOnboardingApplyOutcome
import tech.route.angelos.android.core.TelegramOnboardingStart
import tech.route.angelos.android.core.TelegramOnboardingStatus
import tech.route.angelos.android.core.UsageBar
import tech.route.angelos.android.core.UsageModel
import tech.route.angelos.android.core.WebhookCreateOutcome
import tech.route.angelos.android.core.WebhookCreateRequest
import tech.route.angelos.android.core.WebhookEnableOutcome
import tech.route.angelos.android.core.WebhookRoute
import tech.route.angelos.android.core.WebhooksState
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.rules.TemporaryFolder

/**
 * The gateway routes of the Settings pages built in S2 (Webhooks, Messaging, …), in memory, per gateway
 * profile (the Swift `FakeGatewayClient`'s). Everything else goes to [SettingsFakeGateway]. Calls
 * are logged as `name gateway profile args`, never with a secret value; a call named in [fail]
 * throws, and a write waits for the next of [writeGates] when one is queued.
 */
class SettingsPagesFakeGateway(private val base: SettingsFakeGateway) : HermesClientInterface by base {
    val calls = mutableListOf<String>()
    val fail = mutableMapOf<String, HermesException>()

    /** Each write takes the first gate and waits for it, so a test can hold a write in flight. */
    val writeGates = ArrayDeque<CompletableDeferred<Unit>>()

    fun calls(prefix: String): List<String> = calls.filter { it.startsWith("$prefix ") || it == prefix }

    private fun key(gatewayId: String, profile: String?) = "$gatewayId/${profile?.takeIf { it.isNotEmpty() } ?: "default"}"

    private fun record(entry: String) {
        calls += entry
        fail[entry.substringBefore(' ')]?.let { throw it }
    }

    private suspend fun gate() {
        writeGates.removeFirstOrNull()?.await()
    }

    // MARK: Webhooks

    val webhooksEnabled = mutableMapOf<String, Boolean>()
    val webhookRoutes = mutableMapOf<String, MutableList<WebhookRoute>>()
    var webhookSecret = "whsec_one_time_secret_777"
    var webhookNeedsRestart = true

    override suspend fun webhooksList(gatewayId: String, profile: String?): WebhooksState {
        val k = key(gatewayId, profile)
        record("webhooksList ${k.replace('/', ' ')}")
        return WebhooksState(webhooksEnabled[k] ?: false, webhookRoutes[k].orEmpty().toList())
    }

    override suspend fun webhooksEnable(gatewayId: String, profile: String?): WebhookEnableOutcome {
        val k = key(gatewayId, profile)
        record("webhooksEnable ${k.replace('/', ' ')}")
        gate()
        webhooksEnabled[k] = true
        return WebhookEnableOutcome(ok = true, enabled = true, hotReloaded = !webhookNeedsRestart, needsRestart = webhookNeedsRestart)
    }

    override suspend fun webhookCreate(gatewayId: String, profile: String?, request: WebhookCreateRequest): WebhookCreateOutcome {
        val k = key(gatewayId, profile)
        record("webhookCreate ${k.replace('/', ' ')} ${request.name} deliver=${request.deliver} events=${request.events.joinToString(",")}")
        gate()
        val route = WebhookRoute(
            name = request.name,
            description = request.description,
            events = request.events,
            deliver = request.deliver,
            deliverOnly = request.deliverOnly,
            prompt = request.prompt,
            skills = request.skills,
            enabled = true,
            url = "https://gw.test/webhooks/${request.name}",
        )
        webhookRoutes.getOrPut(k) { mutableListOf() }.add(route)
        return WebhookCreateOutcome(route, webhookSecret)
    }

    override suspend fun webhookSetEnabled(gatewayId: String, name: String, enabled: Boolean, profile: String?) {
        val k = key(gatewayId, profile)
        record("webhookSetEnabled ${k.replace('/', ' ')} $name $enabled")
        gate()
        val routes = webhookRoutes[k] ?: return
        val index = routes.indexOfFirst { it.name == name }
        if (index >= 0) routes[index] = routes[index].copy(enabled = enabled)
    }

    override suspend fun webhookDelete(gatewayId: String, name: String, profile: String?) {
        val k = key(gatewayId, profile)
        record("webhookDelete ${k.replace('/', ' ')} $name")
        gate()
        webhookRoutes[k]?.removeAll { it.name == name }
    }

    // MARK: Messaging (`FakeGatewayClient.swift`'s slice 6)

    val platformsByScope = mutableMapOf<String, List<MessagingPlatformInfo>>()
    val pairingByScope = mutableMapOf<String, PairingState>()
    val relayByScope = mutableMapOf<String, RelayLinksState>()

    /** The env each platform's last update carried, values included, for assertions; the call log never has them. */
    val submittedEnv = mutableMapOf<String, List<MessagingPlatformEnvUpdate>>()
    var messagingHotServed = false
    var messagingConflict: String? = null
    var pairingLockout: String? = null

    /** Each scope's answers to a code's state, in turn; then `inactive`. An `inactive` links [relayRedeemsCode]'s account. */
    val relayPollStates = mutableMapOf<String, ArrayDeque<String>>()
    var relayRedeemsCode = true
    val telegramStatuses = ArrayDeque<TelegramOnboardingStatus>()
    var telegramExpiredOnPoll = false
    var telegramNotFoundOnPoll = false
    var telegramExpiresAt = "2099-01-01T00:00:00Z"

    /** The messaging reads wait for this when set, so a test can switch scope with one in flight. */
    var messagingReadGate: CompletableDeferred<Unit>? = null

    private fun platforms(k: String) = platformsByScope.getOrPut(k) { seedPlatforms() }

    private fun pairing(k: String) = pairingByScope.getOrPut(k) { seedPairing() }

    override suspend fun messagingPlatformsList(gatewayId: String, profile: String?): List<MessagingPlatformInfo> {
        val k = key(gatewayId, profile)
        record("messagingPlatformsList ${k.replace('/', ' ')}")
        messagingReadGate?.await()
        return platforms(k)
    }

    override suspend fun messagingPlatformUpdate(
        gatewayId: String,
        platformId: String,
        profile: String?,
        enabled: Boolean?,
        env: List<MessagingPlatformEnvUpdate>,
        clearEnv: List<String>,
    ): MessagingPlatformUpdateResult {
        val k = key(gatewayId, profile)
        record(
            "messagingPlatformUpdate ${k.replace('/', ' ')} $platformId enabled=$enabled " +
                "env=${env.joinToString(",") { it.key }} clear=${clearEnv.joinToString(",")}",
        )
        gate()
        messagingConflict?.let { throw HermesException.Rpc(409, it) }
        submittedEnv[platformId] = env
        platformsByScope[k] = platforms(k).map { platform ->
            if (platform.id != platformId) return@map platform
            platform.copy(
                enabled = enabled ?: platform.enabled,
                envVars = platform.envVars.map { v ->
                    when {
                        env.any { it.key == v.key } -> if (v.isPassword) {
                            v.copy(isSet = true, value = "", redactedPreview = "••••set")
                        } else {
                            v.copy(isSet = true, value = env.first { it.key == v.key }.value)
                        }
                        v.key in clearEnv -> v.copy(isSet = false, value = "", redactedPreview = null)
                        else -> v
                    }
                },
            )
        }
        return MessagingPlatformUpdateResult(ok = true, platform = platformId, hotServed = messagingHotServed)
    }

    override suspend fun messagingPlatformTest(gatewayId: String, platformId: String, profile: String?): MessagingPlatformTestResult {
        record("messagingPlatformTest ${key(gatewayId, profile).replace('/', ' ')} $platformId")
        return MessagingPlatformTestResult(ok = true, state = "connected", message = "Bot verified (@hermes_bot)", authPosture = "allowlist")
    }

    override suspend fun messagingRelayLinks(gatewayId: String, profile: String?): RelayLinksState {
        val k = key(gatewayId, profile)
        record("messagingRelayLinks ${k.replace('/', ' ')}")
        messagingReadGate?.await()
        return relayByScope[k] ?: RelayLinksState(
            managedBy = "gateway",
            portalUrl = null,
            platforms = listOf(RelayPlatformLinks("telegram", "https://t.me/hermes_relay_bot", emptyList())),
        )
    }

    override suspend fun messagingRelayRequestLink(gatewayId: String, platform: String, profile: String?): RelayLinkCode {
        record("messagingRelayRequestLink ${key(gatewayId, profile).replace('/', ' ')} $platform")
        return RelayLinkCode(
            code = "LINK-1234",
            command = "/link LINK-1234",
            botUrl = "https://t.me/hermes_relay_bot?start=LINK-1234",
            expiresAt = "2099-01-01T00:00:00Z",
            platform = platform,
        )
    }

    override suspend fun messagingRelayLinkState(gatewayId: String, code: String, profile: String?): RelayLinkCodeState {
        val k = key(gatewayId, profile)
        // Upstream answers `pending`, `inactive` (used or expired) or `refused` (`types/hermes.ts:415-419`);
        // a redeemed code shows only as a new account in `GET /api/messaging/relay`.
        record("messagingRelayLinkState ${k.replace('/', ' ')}")
        val next = relayPollStates[k]?.removeFirstOrNull() ?: "inactive"
        if (next == "inactive" && relayRedeemsCode) {
            val account = RelayLinkedAccount("telegram", "445566", "Relay User", "relayuser", "2026-11-13T10:00:00Z")
            relayByScope[k] = RelayLinksState("gateway", null, listOf(RelayPlatformLinks("telegram", "https://t.me/hermes_relay_bot", listOf(account))))
        }
        return RelayLinkCodeState(code, next)
    }

    override suspend fun messagingRelayUnlink(gatewayId: String, platform: String, platformUserId: String, profile: String?): Boolean {
        val k = key(gatewayId, profile)
        record("messagingRelayUnlink ${k.replace('/', ' ')} $platform $platformUserId")
        gate()
        relayByScope[k]?.let { state ->
            relayByScope[k] = state.copy(platforms = state.platforms.map { p -> p.copy(accounts = p.accounts.filter { it.platformUserId != platformUserId }) })
        }
        return true
    }

    override suspend fun telegramOnboardingStart(gatewayId: String, botName: String?, profile: String?): TelegramOnboardingStart {
        record("telegramOnboardingStart ${key(gatewayId, profile).replace('/', ' ')} ${botName ?: "auto"}")
        gate()
        return TelegramOnboardingStart(
            pairingId = "tg-onb-1",
            qrPayload = "https://t.me/BotFather?start=hermes_onb_1",
            deepLink = "https://t.me/BotFather?start=hermes_onb_1",
            expiresAt = telegramExpiresAt,
        )
    }

    override suspend fun telegramOnboardingStatus(gatewayId: String, pairingId: String, profile: String?): TelegramOnboardingStatus {
        record("telegramOnboardingStatus ${key(gatewayId, profile).replace('/', ' ')} $pairingId")
        // Upstream answers `waiting` then `ready`; expired or claimed is a 410, a pruned pairing a 404 (`messaging.py:898-934`).
        if (telegramExpiredOnPoll) throw HermesException.Rpc(410, "Telegram setup is no longer available. Start a new setup.")
        if (telegramNotFoundOnPoll) throw HermesException.Rpc(404, "Telegram setup session was not found. Start a new setup.")
        return telegramStatuses.removeFirstOrNull() ?: TelegramOnboardingStatus("ready", "hermes_demo_bot", "555666777", null)
    }

    override suspend fun telegramOnboardingApply(
        gatewayId: String,
        pairingId: String,
        allowedUserIds: List<String>,
        profile: String?,
    ): TelegramOnboardingApplyOutcome {
        record("telegramOnboardingApply ${key(gatewayId, profile).replace('/', ' ')} $pairingId ${allowedUserIds.joinToString(",")}")
        gate()
        return TelegramOnboardingApplyOutcome(ok = true, botUsername = "hermes_demo_bot", needsRestart = true, hotServed = false, restartStarted = false)
    }

    override suspend fun telegramOnboardingCancel(gatewayId: String, pairingId: String, profile: String?): Boolean {
        record("telegramOnboardingCancel ${key(gatewayId, profile).replace('/', ' ')} $pairingId")
        return true
    }

    override suspend fun pairingList(gatewayId: String, profile: String?): PairingState {
        val k = key(gatewayId, profile)
        record("pairingList ${k.replace('/', ' ')}")
        messagingReadGate?.await()
        return pairing(k)
    }

    override suspend fun pairingApprove(gatewayId: String, platform: String, requestId: String, profile: String?): PairingUser? {
        val k = key(gatewayId, profile)
        record("pairingApprove ${k.replace('/', ' ')} $platform $requestId")
        gate()
        pairingLockout?.let { throw HermesException.Rpc(429, it) }
        val state = pairing(k)
        val user = state.pending.firstOrNull { it.platform == platform && it.requestId == requestId } ?: return null
        val approved = user.copy(requestId = null, approvedAt = "2026-11-13T10:05:00Z")
        pairingByScope[k] = PairingState(state.pending - user, state.approved + approved)
        return approved
    }

    override suspend fun pairingRevoke(gatewayId: String, platform: String, userId: String, profile: String?): Boolean {
        val k = key(gatewayId, profile)
        record("pairingRevoke ${k.replace('/', ' ')} $platform $userId")
        gate()
        val state = pairing(k)
        pairingByScope[k] = state.copy(approved = state.approved.filterNot { it.platform == platform && it.userId == userId })
        return true
    }

    override suspend fun pairingClearPending(gatewayId: String, platform: String?, profile: String?): UInt {
        val k = key(gatewayId, profile)
        record("pairingClearPending ${k.replace('/', ' ')} ${platform ?: "all"}")
        gate()
        val state = pairing(k)
        val kept = state.pending.filter { platform != null && it.platform != platform }
        pairingByScope[k] = state.copy(pending = kept)
        return (state.pending.size - kept.size).toUInt()
    }

    fun emitGateway(gatewayId: String, type: String, payloadJson: String = "{}") = base.emitGateway(gatewayId, type, payloadJson)

    // MARK: Delegation

    val delegation = mutableMapOf<String, DelegationRoutingState>()
    val delegationLive = mutableMapOf<String, DelegationLiveStatus>()

    /** Reads wait for this when set, so a test can switch scope with one in flight. */
    var delegationReadGate: CompletableDeferred<Unit>? = null

    private fun routing(k: String) = delegation.getOrPut(k) { seedDelegation() }

    override suspend fun delegationRouting(gatewayId: String, profile: String?): DelegationRoutingState {
        val k = key(gatewayId, profile)
        record("delegationRouting ${k.replace('/', ' ')}")
        delegationReadGate?.await()
        return routing(k)
    }

    override suspend fun delegationStatus(gatewayId: String, profile: String?): DelegationLiveStatus {
        val k = key(gatewayId, profile)
        record("delegationStatus ${k.replace('/', ' ')}")
        delegationReadGate?.await()
        return live(k)
    }

    private fun live(k: String) = delegationLive.getOrPut(k) {
        DelegationLiveStatus(
            paused = false, maxSpawnDepth = 2u, maxConcurrentChildren = 3u,
            active = listOf(DelegationActiveSubagent("sa-1", null, 1u, "Read the logs", "running", "opus", 2u, "grep")),
        )
    }

    override suspend fun delegationSetBackend(gatewayId: String, profile: String?, backend: String): String {
        val k = key(gatewayId, profile)
        record("delegationSetBackend ${k.replace('/', ' ')} $backend")
        gate()
        delegation[k] = routing(k).copy(configured = backend)
        return backend
    }

    override suspend fun delegationSetPaused(gatewayId: String, profile: String?, paused: Boolean): Boolean {
        val k = key(gatewayId, profile)
        record("delegationSetPaused ${k.replace('/', ' ')} $paused")
        gate()
        delegationLive[k] = live(k).copy(paused = paused)
        return paused
    }

    /** The routes saved last, as the gateway took them (keys included), for assertions. */
    var lastSavedRoutes: List<DelegationModelRoute> = emptyList()

    override suspend fun delegationSaveModelMap(
        gatewayId: String,
        profile: String?,
        options: List<DelegationModelRoute>,
        defaultRoute: String?,
    ): DelegationModelMapSaveOutcome {
        val k = key(gatewayId, profile)
        record("delegationSaveModelMap ${k.replace('/', ' ')} ${options.joinToString(",") { it.name }} default=$defaultRoute")
        gate()
        lastSavedRoutes = options
        // The gateway keeps a new key and answers with its preview only.
        val saved = options.map { route ->
            val key = route.newApiKey
            route.copy(
                originalName = null,
                newApiKey = null,
                apiKeyPreview = if (key != null) "sk-••••${key.takeLast(2)}" else route.apiKeyPreview,
            )
        }
        delegation[k] = routing(k).copy(modelOptions = saved, modelDefault = defaultRoute)
        return DelegationModelMapSaveOutcome(saved, defaultRoute)
    }

    override suspend fun delegationSaveProfileRoutes(
        gatewayId: String,
        profile: String?,
        routes: List<DelegationProfileRoute>,
        defaultProfile: String?,
    ): DelegationProfileRoutesSaveOutcome {
        val k = key(gatewayId, profile)
        record("delegationSaveProfileRoutes ${k.replace('/', ' ')} ${routes.joinToString(",") { it.name }} default=$defaultProfile")
        gate()
        delegation[k] = routing(k).copy(profileRoutes = routes, profileDefault = defaultProfile)
        return DelegationProfileRoutesSaveOutcome(routes, defaultProfile)
    }

    // MARK: Models

    val mainModel = mutableMapOf<String, Pair<String, String>>()
    val auxTasks = mutableMapOf<String, List<AuxiliaryTaskAssignment>>()
    val moa = mutableMapOf<String, MoaConfig>()
    val modelSetRequests = mutableListOf<ModelAssignmentRequest>()

    /** Models the gateway marks expensive: assigning one asks for a confirmation first. */
    var expensiveModels = setOf("gpt-5-pro")

    private fun main(k: String) = mainModel.getOrPut(k) { "anthropic" to "claude-sonnet-4" }

    private fun aux(k: String) = auxTasks.getOrPut(k) { listOf(auxTask("vision", "Vision"), auxTask("compression", "Compression")) }

    override suspend fun settingsModelInfo(gatewayId: String, profile: String?): ModelInfo {
        val k = key(gatewayId, profile)
        record("settingsModelInfo ${k.replace('/', ' ')}")
        val (provider, model) = main(k)
        return ModelInfo(model, provider, 200_000u, 0u, 200_000u, SettingsModelCapabilities(supportsTools = true, supportsVision = true))
    }

    override suspend fun settingsModelOptions(
        gatewayId: String,
        profile: String?,
        refresh: Boolean,
        includeUnconfigured: Boolean,
        explicitOnly: Boolean,
    ): SettingsModelOptions {
        val k = key(gatewayId, profile)
        record("settingsModelOptions ${k.replace('/', ' ')} refresh=$refresh")
        return SettingsModelOptions(
            model = main(k).second,
            provider = main(k).first,
            providers = listOf(
                modelProvider("anthropic", "Anthropic", listOf("claude-sonnet-4", "claude-opus-4")),
                modelProvider("openai", "OpenAI", listOf("gpt-5", "gpt-5-mini", "gpt-5-pro")),
                modelProvider("custom:vllm-box", "Local vLLM", listOf("qwen3-32b"), apiUrl = "http://127.0.0.1:8000/v1"),
            ),
        )
    }

    override suspend fun modelAuxiliary(gatewayId: String, profile: String?): AuxiliaryModelsState {
        val k = key(gatewayId, profile)
        record("modelAuxiliary ${k.replace('/', ' ')}")
        return AuxiliaryModelsState(aux(k), main(k).first, main(k).second)
    }

    override suspend fun modelMoa(gatewayId: String, profile: String?): MoaConfig {
        val k = key(gatewayId, profile)
        record("modelMoa ${k.replace('/', ' ')}")
        return moa.getOrPut(k) {
            MoaConfig(
                defaultPreset = "default",
                activePreset = "",
                presets = listOf(
                    MoaPreset(
                        name = "default",
                        referenceModels = listOf(MoaModelSlot("anthropic", "claude-sonnet-4")),
                        aggregator = MoaModelSlot("openai", "gpt-5"),
                        degradedReferencePolicy = "skip",
                        enabled = true,
                    ),
                ),
            )
        }
    }

    override suspend fun modelMoaSave(gatewayId: String, config: MoaConfig, profile: String?): MoaConfig {
        val k = key(gatewayId, profile)
        record("modelMoaSave ${k.replace('/', ' ')}")
        gate()
        moa[k] = config
        return config
    }

    override suspend fun modelRecommendedDefault(gatewayId: String, provider: String, profile: String?): RecommendedDefaultModel {
        record("modelRecommendedDefault ${key(gatewayId, profile).replace('/', ' ')} $provider")
        return RecommendedDefaultModel(provider, if (provider == "openai") "gpt-5" else "claude-sonnet-4")
    }

    override suspend fun settingsModelSet(gatewayId: String, request: ModelAssignmentRequest): ModelSetOutcome {
        val k = key(gatewayId, request.profile)
        record("settingsModelSet ${k.replace('/', ' ')} ${request.scope} ${request.task} ${request.provider}/${request.model} confirm=${request.confirmExpensiveModel}")
        gate()
        modelSetRequests += request
        fun outcome(ok: Boolean = true, confirm: Boolean = false, reset: Boolean = false, stale: List<StaleAuxPin> = emptyList()) = ModelSetOutcome(
            ok = ok, confirmRequired = confirm, confirmMessage = if (confirm) "${request.model} is expensive." else null,
            scope = request.scope, provider = request.provider, model = request.model, baseUrl = request.baseUrl,
            notice = null, reset = reset, staleAux = stale,
        )
        if (request.scope == "main") {
            if (request.model in expensiveModels && !request.confirmExpensiveModel) return outcome(ok = false, confirm = true)
            mainModel[k] = request.provider to request.model
            val stale = aux(k).filter { !isAutomaticModelProvider(it.provider) && it.provider != request.provider }
                .map { StaleAuxPin(it.task, it.provider, it.model, it.baseUrl) }
            return outcome(stale = stale)
        }
        if (request.task == "__reset__") {
            auxTasks[k] = aux(k).map { it.copy(provider = "auto", model = "", baseUrl = "", reasoningEffort = null) }
            return outcome(reset = true)
        }
        auxTasks[k] = aux(k).map { task ->
            if (task.task != request.task) return@map task
            val effort = when (val e = request.reasoningEffort) {
                is AuxReasoningUpdate.Set -> e.level
                AuxReasoningUpdate.Clear -> null
                else -> task.reasoningEffort
            }
            task.copy(provider = request.provider, model = request.model, baseUrl = request.baseUrl, reasoningEffort = effort)
        }
        return outcome()
    }

    // MARK: Profiles (per gateway)

    val profileEntries = mutableMapOf<String, MutableList<ProfileListEntry>>()
    val souls = mutableMapOf<String, String>()

    private fun entries(gatewayId: String) = profileEntries.getOrPut(gatewayId) {
        mutableListOf(profileEntry("default", isDefault = true), profileEntry("work", description = "Work agent"))
    }

    private fun replaceEntry(gatewayId: String, name: String, change: (ProfileListEntry) -> ProfileListEntry) {
        val list = entries(gatewayId)
        val index = list.indexOfFirst { it.name == name }
        if (index >= 0) list[index] = change(list[index])
    }

    override suspend fun profilesListRest(gatewayId: String): List<ProfileListEntry> {
        record("profilesListRest $gatewayId")
        return entries(gatewayId).toList()
    }

    override suspend fun profileSoulGet(gatewayId: String, name: String): ProfileSoulDocument {
        record("profileSoulGet $gatewayId $name")
        val soul = souls["$gatewayId/$name"]
        return ProfileSoulDocument(soul ?: "", soul != null)
    }

    override suspend fun profileSetupCommand(gatewayId: String, name: String): String {
        record("profileSetupCommand $gatewayId $name")
        return "hermes -p $name"
    }

    override suspend fun profileSoulSet(gatewayId: String, name: String, content: String) {
        record("profileSoulSet $gatewayId $name")
        gate()
        souls["$gatewayId/$name"] = content
    }

    override suspend fun profileDescriptionSet(gatewayId: String, name: String, description: String) {
        record("profileDescriptionSet $gatewayId $name")
        gate()
        replaceEntry(gatewayId, name) { it.copy(description = description, descriptionAuto = false) }
    }

    override suspend fun profileDescribeAuto(gatewayId: String, name: String, overwrite: Boolean): ProfileDescribeAutoOutcome {
        record("profileDescribeAuto $gatewayId $name $overwrite")
        val entry = entries(gatewayId).first { it.name == name }
        if (entry.description.isNotEmpty() && !overwrite) return ProfileDescribeAutoOutcome(false, "already_has_description", "", false)
        replaceEntry(gatewayId, name) { it.copy(description = "Written by Hermes", descriptionAuto = true) }
        return ProfileDescribeAutoOutcome(true, null, "Written by Hermes", true)
    }

    override suspend fun profileModelSet(gatewayId: String, name: String, provider: String?, model: String?) {
        record("profileModelSet $gatewayId $name $provider/$model")
        gate()
        replaceEntry(gatewayId, name) { it.copy(provider = provider, model = model) }
    }

    override suspend fun profileCreateRest(gatewayId: String, req: ProfileRestCreateRequest): ProfileRestCreateOutcome {
        record("profileCreateRest $gatewayId ${req.name} clone=${req.cloneFrom} config=${req.cloneConfig}")
        gate()
        entries(gatewayId) += profileEntry(req.name, model = req.model, provider = req.provider)
        req.soul?.let { souls["$gatewayId/${req.name}"] = it }
        return ProfileRestCreateOutcome(true, req.name, "/home/h/.hermes/profiles/${req.name}", req.soul != null)
    }

    override suspend fun profileRename(gatewayId: String, name: String, newName: String): ProfileRenameOutcome {
        record("profileRename $gatewayId $name $newName")
        gate()
        if (name == "default") {
            replaceEntry(gatewayId, name) { it.copy(displayName = newName) }
            return ProfileRenameOutcome(true, name, name, newName, "/p/default")
        }
        replaceEntry(gatewayId, name) { it.copy(name = newName) }
        return ProfileRenameOutcome(true, name, newName, "", "/p/$newName")
    }

    override suspend fun profileExport(gatewayId: String, name: String, output: String?, extraFiles: Map<String, String>): ProfileExportOutcome {
        record("profileExport $gatewayId $name $output")
        gate()
        return ProfileExportOutcome(true, output ?: "/home/h/$name.tar.gz")
    }

    override suspend fun profileImport(gatewayId: String, archive: String, name: String?): ProfileImportOutcome {
        record("profileImport $gatewayId $archive $name")
        gate()
        val imported = name ?: "imported"
        entries(gatewayId) += profileEntry(imported)
        return ProfileImportOutcome(true, imported, "/p/$imported")
    }

    override suspend fun deleteProfile(gatewayId: String, name: String): ProfileDeleteOutcome {
        record("deleteProfile $gatewayId $name")
        gate()
        entries(gatewayId).removeAll { it.name == name }
        return ProfileDeleteOutcome(alreadyAbsent = false, settlementPending = false, retryCommand = null)
    }

    // MARK: Scheduled jobs (per gateway; each job names its profile)

    val cronJobsByGateway = mutableMapOf<String, MutableList<CronManageJob>>()
    val cronPatches = mutableListOf<CronJobUpdatePatch>()

    /** Run Now waits for this when set (the gateway answers when the run is over). */
    var runNowGate: CompletableDeferred<Unit>? = null
    private var nextJob = 1

    fun cronJobsOf(gatewayId: String) = cronJobsByGateway.getOrPut(gatewayId) { mutableListOf() }

    private fun replaceJob(gatewayId: String, id: String, change: (CronManageJob) -> CronManageJob): CronManageJob {
        val list = cronJobsOf(gatewayId)
        val index = list.indexOfFirst { it.id == id }
        list[index] = change(list[index])
        return list[index]
    }

    override suspend fun cronManageJobs(gatewayId: String, profile: String?): List<CronManageJob> {
        record("cronManageJobs $gatewayId ${profile ?: "all"}")
        return cronJobsOf(gatewayId).filter { profile == null || it.profile == profile }
    }

    override suspend fun cronDeliveryTargets(gatewayId: String, profile: String?): List<CronDeliveryTarget> {
        record("cronDeliveryTargets $gatewayId $profile")
        return listOf(CronDeliveryTarget("local", "This gateway", true, null), CronDeliveryTarget("telegram", "Telegram", false, "TELEGRAM_HOME"))
    }

    override suspend fun cronBlueprints(gatewayId: String, profile: String?): List<CronBlueprint> {
        record("cronBlueprints $gatewayId $profile")
        return listOf(
            CronBlueprint(
                key = "daily-digest", title = "Daily digest", description = "A morning summary.", category = "news", tags = emptyList(),
                fields = listOf(
                    CronBlueprintField("topic", "text", "Topic", null, emptyList(), optional = false, strict = false, help = ""),
                    CronBlueprintField("hour", "text", "Hour", "9", emptyList(), optional = true, strict = false, help = ""),
                ),
                source = "builtin", plugin = null, appUrl = "", command = "",
            ),
        )
    }

    override suspend fun cronJobRuns(gatewayId: String, profile: String, jobId: String, limit: UInt): List<CronRun> {
        record("cronJobRuns $gatewayId $profile $jobId")
        return listOf(CronRun("r1", "s1", "Morning run", "All good", "ok", 1_700_000_000.0))
    }

    override suspend fun cronJobCreate(gatewayId: String, profile: String?, input: CronJobCreateInput): CronManageJob {
        record("cronJobCreate $gatewayId $profile ${input.schedule}")
        gate()
        val job = cronJob("j${nextJob++}", input.name ?: input.prompt.take(20), profile ?: "default", prompt = input.prompt, schedule = input.schedule)
        cronJobsOf(gatewayId) += job
        return job
    }

    override suspend fun cronJobUpdate(gatewayId: String, profile: String?, jobId: String, patch: CronJobUpdatePatch): CronManageJob {
        record("cronJobUpdate $gatewayId $profile $jobId")
        gate()
        cronPatches += patch
        return replaceJob(gatewayId, jobId) { job ->
            job.copy(
                name = patch.name ?: job.name, title = patch.name ?: job.title, prompt = patch.prompt ?: job.prompt,
                scheduleExpr = patch.schedule ?: job.scheduleExpr, model = if (patch.clearModel) null else patch.model ?: job.model,
            )
        }
    }

    override suspend fun cronBlueprintInstantiate(gatewayId: String, profile: String?, blueprintKey: String, values: List<CronBlueprintSlotValue>): CronManageJob {
        record("cronBlueprintInstantiate $gatewayId $profile $blueprintKey ${values.joinToString(",") { "${it.name}=${it.value}" }}")
        gate()
        val job = cronJob("j${nextJob++}", "Daily digest", profile ?: "default")
        cronJobsOf(gatewayId) += job
        return job
    }

    override suspend fun cronJobAction(gatewayId: String, profile: String, jobId: String, action: CronJobAction): CronJob? {
        record("cronJobAction $gatewayId $profile $jobId $action")
        when (action) {
            CronJobAction.RUN_NOW -> {
                replaceJob(gatewayId, jobId) { it.copy(liveExecution = CronJobExecution("e1", "running", null, null)) }
                runNowGate?.await()
                replaceJob(gatewayId, jobId) { it.copy(liveExecution = null, latestExecution = CronJobExecution("e1", "succeeded", null, null)) }
            }
            CronJobAction.PAUSE -> replaceJob(gatewayId, jobId) { it.copy(enabled = false, state = "paused") }
            CronJobAction.RESUME -> replaceJob(gatewayId, jobId) { it.copy(enabled = true, state = "scheduled") }
            CronJobAction.DELETE -> cronJobsOf(gatewayId).removeAll { it.id == jobId }
        }
        return null
    }

    override suspend fun cronJobCancel(gatewayId: String, profile: String?, jobId: String): CronCancelOutcome {
        record("cronJobCancel $gatewayId $profile $jobId")
        return CronCancelOutcome(jobId, cancelled = true, executionId = "e1", detail = null)
    }

    override suspend fun cronJobs(gatewayId: String, profile: String): List<CronJob> {
        record("cronJobs $gatewayId $profile")
        return emptyList()
    }


    // MARK: Billing (`FakeGatewayClient.swift`'s slice 7)

    val billingByScope = mutableMapOf<String, BillingState>()
    val subscriptionByScope = mutableMapOf<String, SubscriptionState>()

    /** Every `billing:manage` call on a scope here answers `insufficient_scope` until `billingStepUp`. */
    val requireStepUp = mutableSetOf<String>()

    /** One-shot `subscription.upgrade` status per scope ("" = none sent); the plan changes only on "upgraded". */
    val upgradeStatusByScope = mutableMapOf<String, String>()

    /** Answers for the next `billingChargeStatus` reads, in order, before the normal flow. */
    val chargeStatusScript = ArrayDeque<BillingChargeStatus>()

    /** How many `pending` answers a new charge gets before it settles. */
    var chargePendingPolls = 1

    /** The idempotency key of every `billingCharge` / `subscriptionUpgrade`, in order; the call log never has them. */
    val chargeKeys = mutableListOf<String>()
    val upgradeKeys = mutableListOf<String>()

    /** Charges the gateway made: one per (key, amount), as the portal dedupes them. */
    val chargesMade = mutableMapOf<String, String>()
    private val chargePolls = mutableMapOf<String, Int>()
    private val chargeAmounts = mutableMapOf<String, String>()
    private var nextChargeSeq = 1

    /** The next charge reaches the gateway and is made, then its answer is lost (a dropped connection). */
    var dropNextChargeAnswer = false

    /** Refusals (`error` codes) the next charges answer, in order, after the gateway has their key. */
    val chargeRefusals = ArrayDeque<String>()

    /** When each `billingChargeStatus` read came in (ms, monotonic), to check the poller's waits. */
    val chargeStatusTimes = mutableListOf<Long>()

    /** `subscriptionPreview` waits for this when set, so a test can leave the page with a quote on its way. */
    var previewGate: CompletableDeferred<Unit>? = null

    /** The next charge is accepted with no charge id, so it can't be followed. */
    var nextChargeWithoutId = false

    /** `billingStepUp` answers this refusal (`granted: false`) instead of granting. */
    var stepUpRefusedMessage: String? = null

    /** `billingCharge` and `subscriptionUpgrade` wait for this when set, so a test can hold one in flight. */
    var paymentGate: CompletableDeferred<Unit>? = null

    /** `billingStepUp` emits this `billing.step_up.verification` payload, then waits for [stepUpGate] when set. */
    var stepUpEventPayload: String? = null
    var stepUpGate: CompletableDeferred<Unit>? = null
    var billingReadGate: CompletableDeferred<Unit>? = null

    private fun billing(k: String) = billingByScope.getOrPut(k) { seedBilling() }

    private fun subscription(k: String) = subscriptionByScope.getOrPut(k) { seedSubscription() }

    private fun stepUpRefusal(k: String): BillingMutationOutcome? = if (k in requireStepUp) {
        BillingMutationOutcome(false, "insufficient_scope", "Authorize billing scope in browser.", null, null, null, null, null)
    } else {
        null
    }

    override suspend fun billingState(gatewayId: String, profile: String?): BillingState {
        val k = key(gatewayId, profile)
        record("billingState ${k.replace('/', ' ')}")
        billingReadGate?.await()
        return billing(k)
    }

    override suspend fun subscriptionState(gatewayId: String, profile: String?): SubscriptionState {
        val k = key(gatewayId, profile)
        record("subscriptionState ${k.replace('/', ' ')}")
        billingReadGate?.await()
        return subscription(k)
    }

    override suspend fun billingCharge(gatewayId: String, amountUsd: String, idempotencyKey: String?, profile: String?): BillingChargeOutcome {
        val k = key(gatewayId, profile)
        record("billingCharge ${k.replace('/', ' ')} $amountUsd")
        paymentGate?.await()
        val idem = idempotencyKey ?: "auto_idem"
        chargeKeys += idem
        if (k in requireStepUp) {
            return BillingChargeOutcome(
                false, null, idem, "insufficient_scope", "Authorize billing scope in browser.",
                "https://portal.nousresearch.com/billing", null, null, null, null,
            )
        }
        chargeRefusals.removeFirstOrNull()?.let { code ->
            return BillingChargeOutcome(false, null, idem, code, null, null, null, null, null, null)
        }
        val cacheKey = "$idem|$amountUsd"
        val cid = chargesMade[cacheKey] ?: "chg_${nextChargeSeq++}".also { cid ->
            chargesMade[cacheKey] = cid
            chargePolls[cid] = chargePendingPolls
            chargeAmounts[cid] = amountUsd
        }
        if (dropNextChargeAnswer) {
            dropNextChargeAnswer = false
            throw HermesException.Connection("socket closed")
        }
        if (nextChargeWithoutId) {
            nextChargeWithoutId = false
            return BillingChargeOutcome(true, null, idem, null, null, null, null, null, null, null)
        }
        return BillingChargeOutcome(true, cid, idem, null, null, null, null, null, null, null)
    }

    override suspend fun billingChargeStatus(gatewayId: String, chargeId: String, profile: String?): BillingChargeStatus {
        val k = key(gatewayId, profile)
        record("billingChargeStatus ${k.replace('/', ' ')}")
        chargeStatusTimes += System.nanoTime() / 1_000_000
        chargeStatusScript.removeFirstOrNull()?.let { return it }
        val left = chargePolls[chargeId] ?: 0
        if (left > 0) {
            chargePolls[chargeId] = left - 1
            return BillingChargeStatus(true, "pending", chargeAmounts[chargeId], null, null, null, null, null, null)
        }
        val added = chargeAmounts[chargeId]?.toDoubleOrNull() ?: 0.0
        val state = billing(k)
        val total = (state.balanceUsd?.toDoubleOrNull() ?: 0.0) + added
        billingByScope[k] = state.copy(balanceUsd = "%.2f".format(total), balanceDisplay = "$%.2f".format(total))
        return BillingChargeStatus(true, "settled", chargeAmounts[chargeId], "2026-11-13T10:02:00Z", null, null, null, null, null)
    }

    override suspend fun billingAutoReload(
        gatewayId: String,
        enabled: Boolean,
        threshold: String?,
        topUpAmount: String?,
        profile: String?,
    ): BillingMutationOutcome {
        val k = key(gatewayId, profile)
        record("billingAutoReload ${k.replace('/', ' ')} $enabled ${threshold ?: "nil"} ${topUpAmount ?: "nil"}")
        gate()
        stepUpRefusal(k)?.let { return it }
        if (threshold == null || topUpAmount == null) {
            return BillingMutationOutcome(false, "invalid_request", "threshold and top_up_amount are required", null, null, null, null, null)
        }
        billingByScope[k] = billing(k).copy(
            autoReload = BillingAutoReload(enabled, threshold, "$$threshold", topUpAmount, "$$topUpAmount", BillingAutoReloadCard("default_card", null, null, null)),
        )
        return BillingMutationOutcome(true, null, if (enabled) "Auto-Reload enabled." else "Auto-Reload disabled.", null, null, null, null, null)
    }

    override suspend fun billingKeepGoingOnCredits(gatewayId: String, enabled: Boolean, profile: String?): BillingMutationOutcome {
        val k = key(gatewayId, profile)
        record("billingKeepGoingOnCredits ${k.replace('/', ' ')} $enabled")
        gate()
        stepUpRefusal(k)?.let { return it }
        billingByScope[k] = billing(k).copy(keepGoingOnCredits = enabled)
        return BillingMutationOutcome(true, null, "Updated overage credits.", null, null, null, null, null)
    }

    override suspend fun billingStepUp(gatewayId: String, profile: String?): BillingMutationOutcome {
        val k = key(gatewayId, profile)
        record("billingStepUp ${k.replace('/', ' ')}")
        stepUpEventPayload?.let { emitGateway(gatewayId, "billing.step_up.verification", it) }
        stepUpGate?.await()
        stepUpRefusedMessage?.let { return BillingMutationOutcome(false, null, it, null, null, null, null, null) }
        requireStepUp -= k
        return BillingMutationOutcome(true, null, "Step-up verification complete.", null, null, null, null, null)
    }

    override suspend fun subscriptionPreview(gatewayId: String, subscriptionTypeId: String, profile: String?): SubscriptionPreview {
        val k = key(gatewayId, profile)
        record("subscriptionPreview ${k.replace('/', ' ')} $subscriptionTypeId")
        previewGate?.await()
        stepUpRefusal(k)?.let {
            return SubscriptionPreview(false, null, null, null, null, null, null, null, null, null, it.error, it.message, null, null)
        }
        val effect = when (subscriptionTypeId) {
            "max" -> "charge_now"
            "starter" -> "scheduled"
            else -> "no_op"
        }
        return SubscriptionPreview(
            ok = true, effect = effect, reason = null, currentTierId = "pro", currentTierName = "Pro",
            targetTierId = subscriptionTypeId, targetTierName = subscriptionTypeId.replaceFirstChar { it.uppercase() },
            monthlyCreditsDelta = if (subscriptionTypeId == "max") "+$75.00" else "-$15.00",
            amountDueNowCents = if (effect == "charge_now") 7500 else null,
            effectiveAt = "2026-12-01T00:00:00Z", error = null, message = null, portalUrl = null, retryAfter = null,
        )
    }

    override suspend fun subscriptionChange(gatewayId: String, subscriptionTypeId: String?, cancel: Boolean, profile: String?): BillingMutationOutcome {
        val k = key(gatewayId, profile)
        record("subscriptionChange ${k.replace('/', ' ')} cancel=$cancel")
        gate()
        stepUpRefusal(k)?.let { return it }
        val state = subscription(k)
        val cur = state.current!!
        val next = when {
            cancel -> cur.copy(
                cancelAtPeriodEnd = true, cancellationEffectiveAt = "2026-12-01T00:00:00Z",
                cancellationEffectiveDisplay = "Dec 1, 2026", pendingDowngradeTierName = null,
            )
            subscriptionTypeId != null -> cur.copy(
                pendingDowngradeTierName = subscriptionTypeId.replaceFirstChar { it.uppercase() },
                pendingDowngradeDisplay = "Dec 1, 2026", cancelAtPeriodEnd = false,
            )
            else -> cur
        }
        subscriptionByScope[k] = state.copy(current = next)
        return BillingMutationOutcome(true, null, "Scheduled subscription change.", null, null, null, null, null)
    }

    override suspend fun subscriptionResume(gatewayId: String, profile: String?): BillingMutationOutcome {
        val k = key(gatewayId, profile)
        record("subscriptionResume ${k.replace('/', ' ')}")
        gate()
        stepUpRefusal(k)?.let { return it }
        val state = subscription(k)
        subscriptionByScope[k] = state.copy(
            current = state.current!!.copy(
                cancelAtPeriodEnd = false, cancellationEffectiveAt = null, cancellationEffectiveDisplay = null,
                pendingDowngradeTierName = null, pendingDowngradeDisplay = null,
            ),
        )
        return BillingMutationOutcome(true, null, "Subscription resumed.", null, null, null, null, null)
    }

    override suspend fun subscriptionUpgrade(
        gatewayId: String,
        subscriptionTypeId: String,
        idempotencyKey: String?,
        profile: String?,
    ): SubscriptionUpgradeOutcome {
        val k = key(gatewayId, profile)
        record("subscriptionUpgrade ${k.replace('/', ' ')} $subscriptionTypeId")
        paymentGate?.await()
        idempotencyKey?.let { upgradeKeys += it }
        val name = subscriptionTypeId.replaceFirstChar { it.uppercase() }
        stepUpRefusal(k)?.let {
            return SubscriptionUpgradeOutcome(false, null, null, null, null, idempotencyKey, it.error, it.message, null, null)
        }
        // `methods_session.py:1887-1891`: SCA, a decline or no status still answer `ok: true`.
        val status = upgradeStatusByScope.remove(k)
        if (status != null && status != "upgraded") {
            val recovery = status == "requires_action" || status == "payment_failed"
            return SubscriptionUpgradeOutcome(
                true, status.ifEmpty { null }, name, if (recovery) "https://portal.nousresearch.com/billing/sca" else null,
                if (status == "payment_failed") "card_declined" else null, idempotencyKey, null, null, null, null,
            )
        }
        val state = subscription(k)
        subscriptionByScope[k] = state.copy(
            current = state.current!!.copy(tierId = subscriptionTypeId, tierName = name),
            tiers = state.tiers.map { it.copy(isCurrent = it.tierId == subscriptionTypeId) },
        )
        return SubscriptionUpgradeOutcome(true, "upgraded", name, null, null, idempotencyKey, null, null, null, null)
    }

    companion object {
        /** The Swift fake's `defaultBillingState()`: a signed-in admin with a Visa card and usage. */
        fun seedBilling() = BillingState(
            ok = true, loggedIn = true, freeTierAccount = false, freeTierModel = null,
            orgName = "Hermes Labs", orgSlug = "hermes-labs", role = "admin", isAdmin = true,
            canChangePlan = true, canCharge = true, balanceUsd = "25.00", balanceDisplay = "$25.00",
            cliBillingEnabled = true, chargePresets = listOf("10", "25", "50"), chargePresetsDisplay = listOf("$10", "$25", "$50"),
            minUsd = "5", maxUsd = "2000",
            card = BillingCardInfo("Visa", "4242", "Visa •••• 4242", "Visa •••• 4242", "stripe"),
            paymentMethod = BillingPaymentMethod("card", "Visa", "4242", null, null, null, "stripe"),
            monthlyCap = BillingMonthlyCap("200", "$200.00", "42.00", "$42.00", false),
            autoReload = BillingAutoReload(false, "10", "$10", "50", "$50", BillingAutoReloadCard("default_card", null, null, null)),
            keepGoingOnCredits = false, portalUrl = "https://portal.nousresearch.com/billing", error = null,
            usage = UsageModel(
                available = true, status = "active", planName = "Pro", renewsAt = "2026-12-01T00:00:00Z",
                renewsDisplay = "Dec 1, 2026", subscriptionRemainingDisplay = "$18.40", topupRemainingDisplay = "$25.00",
                totalSpendableDisplay = "$43.40", hasTopup = true,
                planBar = UsageBar("plan", "$18.40", "$25.00", "$6.60", 26, 0.74),
                topupBar = UsageBar("topup", "$25.00", "$50.00", "$25.00", null, 0.5),
            ),
            planUsage = null,
        )

        /** `configureSlice7FreeTier`: not signed in, nothing to charge. */
        fun seedFreeTierBilling() = seedBilling().copy(
            loggedIn = false, freeTierAccount = true, freeTierModel = "nous/hermes-free", orgName = null, orgSlug = null, role = null,
            isAdmin = false, canChangePlan = false, canCharge = false, balanceUsd = null, balanceDisplay = null, cliBillingEnabled = false,
            chargePresets = emptyList(), chargePresetsDisplay = emptyList(), minUsd = null, maxUsd = null, card = null, paymentMethod = null,
            monthlyCap = null, autoReload = null, keepGoingOnCredits = null, portalUrl = null, usage = null,
        )

        /** `configureSlice7LinkAccount`: pays with Link rather than a card. */
        fun seedLinkBilling() = seedBilling().copy(
            balanceUsd = "12.50", balanceDisplay = "$12.50", card = null,
            paymentMethod = BillingPaymentMethod("link", null, null, null, "ada@example.org", null, "stripe"),
            monthlyCap = BillingMonthlyCap("200", "$200.00", "10.00", "$10.00", false), usage = null,
        )

        /** The Swift fake's `defaultSubscriptionState()`: on Pro, with Starter and Max on offer. */
        fun seedSubscription() = SubscriptionState(
            ok = true, loggedIn = true, isAdmin = true, canChangePlan = true, orgName = "Hermes Labs", orgId = "org_1", role = "admin",
            context = "team",
            current = CurrentSubscription(
                tierId = "pro", tierName = "Pro", monthlyCredits = "$25.00", creditsRemaining = "$18.40",
                cycleEndsAt = "2026-12-01T00:00:00Z", pendingDowngradeTierName = null, pendingDowngradeAt = null,
                pendingDowngradeDisplay = null, cancelAtPeriodEnd = false, cancellationEffectiveAt = null,
                cancellationEffectiveDisplay = null,
            ),
            tiers = listOf(
                SubscriptionTierOption("starter", "Starter", 1, "$10/mo", "$10.00", false, true),
                SubscriptionTierOption("pro", "Pro", 2, "$25/mo", "$25.00", true, true),
                SubscriptionTierOption("max", "Max", 3, "$100/mo", "$100.00", false, true),
            ),
            portalUrl = "https://portal.nousresearch.com/billing", error = null, usage = null, planUsage = null,
        )

        fun chargeStatus(status: String? = "pending", ok: Boolean = true, error: String? = null, retryAfter: Double? = null) =
            BillingChargeStatus(ok, status, "25", null, null, error, error, null, retryAfter)

        fun cronJob(id: String, title: String, profile: String, prompt: String = "Summarise the news", schedule: String = "0 9 * * *") = CronManageJob(
            id = id, name = title, title = title, prompt = prompt, script = null, noAgent = false, scheduleExpr = schedule,
            scheduleDisplay = "Every day at 09:00", deliver = "local", failureDeliver = null, model = "gpt-5", provider = "openai",
            baseUrl = null, timezone = null, catchUp = null, repeat = null, enabled = true, state = "scheduled", nextRunAt = null,
            lastRunAt = null, lastStatus = null, lastError = null, lastCancelReason = null, latestExecution = null,
            liveExecution = null, profile = profile,
        )

        fun profileEntry(
            name: String,
            isDefault: Boolean = false,
            description: String = "",
            model: String? = null,
            provider: String? = null,
        ) = ProfileListEntry(
            name = name, path = "/home/h/.hermes/profiles/$name", isDefault = isDefault, model = model, provider = provider,
            hasEnv = false, skillCount = 3u, gatewayRunning = false, description = description, descriptionAuto = false,
            displayName = "", botTitle = name, hasAlias = true,
        )

        fun auxTask(task: String, label: String) = AuxiliaryTaskAssignment(
            task = task, provider = "auto", model = "", baseUrl = "", localEndpoint = false, label = label,
        )

        fun modelProvider(slug: String, name: String, models: List<String>, apiUrl: String? = null) = SettingsModelProvider(
            slug = slug, name = name, models = models, isCurrent = false, authenticated = true, apiUrl = apiUrl,
            capabilities = emptyMap(), modelsMeta = emptyMap(),
        )

        fun seedDelegation() = DelegationRoutingState(
            configured = "builtin",
            blockedReason = null,
            backends = listOf(
                DelegationBackendInfo("builtin", "Built-in", "Runs subagents in the gateway.", true, null, true, emptyList()),
                DelegationBackendInfo("crew", "Crew", "A crew of workers.", true, null, false, emptyList()),
            ),
            modelOptions = listOf(
                DelegationModelRoute(
                    name = "fast-worker", originalName = null, description = "Quick jobs", provider = "openrouter",
                    model = "gpt-mini", baseUrl = null, apiMode = null, reasoningEffort = null, serviceTier = null,
                    daybreak = null, apiKeyPreview = "sk-••••99", newApiKey = null, preservedExtraJson = "{\"plugin_flag\":true}",
                ),
            ),
            modelDefault = "fast-worker",
            profileRoutes = listOf(DelegationProfileRoute("researcher", "Reads papers")),
            profileDefault = "researcher",
            profiles = listOf("researcher", "reviewer", "writer"),
        )

        fun seedPlatforms() = listOf(
            MessagingPlatformInfo(
                id = "telegram", name = "Telegram", description = "Telegram Bot API adapter",
                docsUrl = "https://docs.example.com/messaging/telegram", enabled = true, configured = true,
                gatewayRunning = true, state = "connected", errorCode = null, errorMessage = null,
                ingressUrl = "https://gw.example.com/webhooks/telegram", supportsPairing = true, relayFronted = true,
                envVars = listOf(
                    MessagingEnvVarInfo(
                        "TELEGRAM_BOT_TOKEN", "Bot Token", "BotFather token", "https://core.telegram.org/bots",
                        required = true, advanced = false, isPassword = true, isList = false, isSet = true, value = "",
                        redactedPreview = "1234••••90",
                    ),
                    MessagingEnvVarInfo(
                        "TELEGRAM_ALLOWED_USERS", "Allowed Users", "Comma-separated Telegram user IDs", null,
                        required = false, advanced = false, isPassword = false, isList = true, isSet = true,
                        value = "111111,222222", redactedPreview = null,
                    ),
                    MessagingEnvVarInfo(
                        "TELEGRAM_PROXY_URL", "Proxy URL", "Optional outbound proxy", null,
                        required = false, advanced = true, isPassword = false, isList = false, isSet = false, value = "",
                        redactedPreview = null,
                    ),
                ),
            ),
            MessagingPlatformInfo(
                id = "discord", name = "Discord", description = "", docsUrl = null, enabled = false, configured = false,
                gatewayRunning = true, state = "", errorCode = null, errorMessage = null, ingressUrl = null,
                supportsPairing = true, relayFronted = false,
                envVars = listOf(
                    MessagingEnvVarInfo(
                        "DISCORD_BOT_TOKEN", "Bot Token", "", null, required = true, advanced = false, isPassword = true,
                        isList = false, isSet = false, value = "", redactedPreview = null,
                    ),
                ),
            ),
        )

        fun seedPairing() = PairingState(
            pending = listOf(
                PairingUser("telegram", "900123", "req-1", "alice", "Alice", "2026-11-13T09:50:00Z", null),
                PairingUser("telegram", "900456", "req-2", "bob", "Bob", "2026-11-13T09:51:00Z", null),
            ),
            approved = listOf(PairingUser("discord", "777001", null, "charlie", "Charlie", null, "2026-11-12T18:00:00Z")),
        )

        fun route(name: String, enabled: Boolean = true, description: String = "") = WebhookRoute(
            name = name, description = description, events = emptyList(), deliver = "log", deliverOnly = false,
            prompt = "Summarise it", skills = emptyList(), enabled = enabled, url = "https://gw.test/webhooks/$name",
        )
    }
}

/** [settingsWithModel] with [SettingsPagesFakeGateway] as the app's client. */
fun settingsPagesWithModel(
    directory: TemporaryFolder,
    gateways: List<GatewayConfig> = listOf(settingsTestGateway("g1")),
    profiles: Map<String, List<String>> = mapOf("g1" to listOf("default", "work")),
    configure: (SettingsPagesFakeGateway) -> Unit = {},
    block: suspend (SettingsPagesFakeGateway, AppModel) -> Unit,
) {
    val executor = Executors.newSingleThreadExecutor()
    val dispatcher = executor.asCoroutineDispatcher()
    try {
        MultiGatewayManager(directory.newFolder("cfg").absolutePath).use { manager ->
            gateways.forEach { manager.addGateway(it) }
            HermesClient(manager).use { core ->
                val base = SettingsFakeGateway(core)
                for ((gatewayId, names) in profiles) base.sidebarRows[gatewayId] = names.map { SettingsFakeGateway.profileRow(it) }
                val fake = SettingsPagesFakeGateway(base)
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
                                settingsEventually("${gateway.id} profiles") {
                                    model.chat.profiles(gateway.id).size == (profiles[gateway.id]?.size ?: 1)
                                }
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
