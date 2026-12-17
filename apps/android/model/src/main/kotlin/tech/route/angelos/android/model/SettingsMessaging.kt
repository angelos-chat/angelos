package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessagingEnvVarInfo
import tech.route.angelos.android.core.MessagingPlatformEnvUpdate
import tech.route.angelos.android.core.MessagingPlatformInfo
import tech.route.angelos.android.core.MessagingPlatformTestResult
import tech.route.angelos.android.core.PairingState
import tech.route.angelos.android.core.PairingUser
import tech.route.angelos.android.core.RelayLinkCode
import tech.route.angelos.android.core.RelayLinkedAccount
import tech.route.angelos.android.core.RelayLinksState
import tech.route.angelos.android.core.TelegramOnboardingStart
import tech.route.angelos.android.core.TelegramOnboardingStatus
import tech.route.angelos.android.core.isTelegramOnboardingExpiredError
import tech.route.angelos.android.core.joinAllowlistEntries
import tech.route.angelos.android.core.splitAllowlistEntries
import tech.route.angelos.android.core.validateTelegramUserId
import java.time.Instant
import java.time.OffsetDateTime
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** A pairing row's identity (`PairingUser.id`): its request, else the platform and user. */
val PairingUser.key: String get() = requestId ?: "$platform:$userId"

/**
 * Team Relay linking under way (`ActiveRelayLinkState`, `relay-link.tsx`). Only an account id
 * not in [linkedBefore] proves a new link (`relay-link.tsx:87`). The code never prints.
 */
data class ActiveRelayLink(
    val platform: String,
    val platformName: String,
    val code: RelayLinkCode,
    val linkState: String,
    val linkedBefore: Set<String> = emptySet(),
) {
    override fun toString(): String = "ActiveRelayLink(platform=$platform, linkState=$linkState, code=<redacted>)"
}

/** Telegram's QR setup under way (`ActiveTelegramOnboardingState`, `telegram-qr-setup.tsx`). Its QR never prints. */
data class ActiveTelegramOnboarding(
    val botName: String,
    val start: TelegramOnboardingStart,
    val status: TelegramOnboardingStatus,
    val allowedUserIds: List<String>,
    val validationError: String? = null,
    val busy: Boolean = false,
) {
    /** The gateway answers `waiting` until Telegram confirms, then `ready` (`messaging.py:906-926`). */
    val canApply: Boolean get() = !busy && status.status == "ready"

    override fun toString(): String =
        "ActiveTelegramOnboarding(pairingId=${start.pairingId}, status=${status.status}, allowed=${allowedUserIds.size}, busy=$busy)"
}

/** A saved platform setting to clear, waiting for its confirmation (`MessagingClearEnvTarget`, Owner Decision 2). */
data class MessagingClearEnvTarget(val platformId: String, val platformName: String, val key: String, val label: String)

/**
 * Settings ▸ Messaging (`SettingsMessagingState`). The platform shown over the list is the
 * shell's [SettingsShellState.detail]. [edits] holds only what the user changed (platform id →
 * key → value): saved values are never seeded in, so a Save can't restore an allowlist entry
 * another client revoked (`review P2`). Password drafts in it clear on save, leaving the pane, a
 * scope switch and closing Settings (Owner Decision 3); they never print.
 */
data class SettingsMessagingState(
    val platforms: LoadState<List<MessagingPlatformInfo>>? = null,
    val pairing: LoadState<PairingState>? = null,
    val relayLinks: LoadState<RelayLinksState>? = null,
    val edits: Map<String, Map<String, String>> = emptyMap(),
    val platformTestResults: Map<String, MessagingPlatformTestResult> = emptyMap(),
    val activeRelayLink: ActiveRelayLink? = null,
    val activeTelegramOnboarding: ActiveTelegramOnboarding? = null,
    val telegramOnboardingBusy: Boolean = false,
    val isTelegramSetupPresented: Boolean = false,
    /** Destructive confirmations (Owner Decision 2). */
    val pendingClearEnv: MessagingClearEnvTarget? = null,
    val pendingRevokePairing: PairingUser? = null,
    /** The platform whose pending requests to clear; empty for every platform. */
    val pendingClearPendingPlatform: String? = null,
    val pendingUnlinkRelay: RelayLinkedAccount? = null,
    val busy: Boolean = false,
    val savingPlatformId: String? = null,
    val testingPlatformId: String? = null,
    val pairingBusyKey: String? = null,
    val relayBusy: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
) {
    /** Platforms Team Relay's shared bot carries (`relay_fronted`, desktop `index.tsx:840`). */
    val relayFrontedPlatforms: List<MessagingPlatformInfo> get() = platforms?.value.orEmpty().filter { it.relayFronted }

    fun platform(id: String?): MessagingPlatformInfo? = platforms?.value?.firstOrNull { it.id == id }

    /** What [key] of [platformId] shows: the user's edit, else the gateway's value. */
    fun editedValue(platformId: String, key: String): String? = edits[platformId]?.get(key)

    override fun toString(): String =
        "SettingsMessagingState(platforms=${platforms?.value?.map { it.id } ?: platforms}, " +
            "edits=${edits.mapValues { it.value.keys }}, relay=$activeRelayLink, telegram=$activeTelegramOnboarding, " +
            "busy=$busy, saving=$savingPlatformId, testing=$testingPlatformId, error=$error, notice=$notice)"
}

/**
 * The scope's messaging platforms and DM pairing (`HermesAppModel+SettingsMessagingWebhooks.swift`,
 * Messaging & Pairing): turn a platform on or off, save its settings (a blank password keeps the
 * saved one), clear a saved one after a confirmation, test it; link an account through Team Relay;
 * set up a Telegram bot with a QR code; approve, revoke and clear the people asking to message the
 * agent. A change the gateway can't apply live says to restart it; the app never restarts it
 * (Owner Decision 1).
 */
class SettingsMessagingController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsMessagingState())
    val state: StateFlow<SettingsMessagingState> = _state.asStateFlow()

    private var relayPoll: Job? = null
    private var telegramPoll: Job? = null

    /** Each Telegram setup attempt's token: Cancel drops it, so a late answer can't reopen or poll (`review P2`). */
    private var telegramToken: Any? = null

    internal fun clearForScopeSwitch() {
        relayPoll?.cancel()
        relayPoll = null
        telegramPoll?.cancel()
        telegramPoll = null
        telegramToken = null
        _state.value = SettingsMessagingState()
    }

    /**
     * Wipe password drafts (`clearSecretDrafts`): the platforms' password keys, or every edit when
     * the platforms are not loaded. Other edits stay.
     */
    fun clearSecretDrafts() = _state.update { s ->
        val secretKeys = s.platforms?.value.orEmpty().associate { p -> p.id to p.envVars.filter { it.isPassword }.map { it.key }.toSet() }
        val edits = if (secretKeys.isEmpty()) {
            emptyMap()
        } else {
            s.edits.mapNotNull { (platformId, map) ->
                val keys = secretKeys[platformId] ?: return@mapNotNull null
                (platformId to map.filterKeys { it !in keys }).takeIf { it.second.isNotEmpty() }
            }.toMap()
        }
        s.copy(edits = edits, pendingClearEnv = null)
    }

    /** The pane was left: its password drafts go, and an open Telegram setup is cancelled as its sheet closes. */
    internal fun left() {
        clearSecretDrafts()
        if (_state.value.isTelegramSetupPresented || _state.value.activeTelegramOnboarding != null) launchCancelTelegramOnboarding()
    }

    // MARK: Load

    /**
     * The platforms, the pairing rows and Team Relay's links, read together; each part loads or
     * fails alone. Once all three are loaded only a forced read asks again.
     */
    suspend fun load(force: Boolean = false, silent: Boolean = false) {
        val scope = settings.ensureScope() ?: return
        val generation = settings.tasks.generation
        val current = _state.value
        if (!force && current.platforms is LoadState.Loaded && current.pairing is LoadState.Loaded && current.relayLinks is LoadState.Loaded) return
        if (!silent) {
            _state.update {
                it.copy(
                    platforms = it.platforms?.takeIf { p -> p.value != null } ?: LoadState.Loading,
                    pairing = it.pairing?.takeIf { p -> p.value != null } ?: LoadState.Loading,
                    relayLinks = it.relayLinks?.takeIf { r -> r.value != null } ?: LoadState.Loading,
                    error = null,
                )
            }
        }
        val (platforms, pairing, relay) = coroutineScope {
            val platforms = async { attempt { client.messagingPlatformsList(scope.gatewayId, scope.profile) } }
            val pairing = async { attempt { client.pairingList(scope.gatewayId, scope.profile) } }
            val relay = async { attempt { client.messagingRelayLinks(scope.gatewayId, scope.profile) } }
            Triple(platforms.await(), pairing.await(), relay.await())
        }
        if (!settings.stillScoped(scope, generation)) return
        _state.update { s ->
            s.copy(
                platforms = platforms.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.failureText()) }),
                pairing = pairing.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.failureText()) }),
                relayLinks = relay.fold({ LoadState.Loaded(it) }, { LoadState.Failed(it.failureText()) }),
                error = platforms.exceptionOrNull()?.takeIf { !silent }?.failureText() ?: s.error,
            )
        }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    /**
     * Follow [gatewayId]'s `platforms.changed` and `pairing.changed` while the page shows: each
     * re-reads only its part, keeping what the user is typing (`messaging/index.tsx:294-313`).
     */
    suspend fun followChanges(gatewayId: String): Unit = coroutineScope {
        launch {
            settings.chat.platformsChangeTick.map { it[gatewayId] ?: 0 }.distinctUntilChanged().drop(1).collect { refreshPlatforms() }
        }
        launch {
            settings.chat.pairingChangeTick.map { it[gatewayId] ?: 0 }.distinctUntilChanged().drop(1).collect { refreshPairing() }
        }
    }

    /** `platforms.changed`: re-read only the platforms; a failure keeps the last rows (`refreshMessagingPlatforms`). */
    suspend fun refreshPlatforms() {
        val scope = settings.scope ?: return
        if (_state.value.platforms?.value == null) return
        val generation = settings.tasks.generation
        val list = attempt { client.messagingPlatformsList(scope.gatewayId, scope.profile) }.getOrNull() ?: return
        if (settings.stillScoped(scope, generation)) _state.update { it.copy(platforms = LoadState.Loaded(list)) }
    }

    /** `pairing.changed`: re-read only the pairing rows; a failure keeps the last ones (`refreshMessagingPairing`). */
    suspend fun refreshPairing() {
        val scope = settings.scope ?: return
        if (_state.value.pairing?.value == null) return
        val generation = settings.tasks.generation
        val pairing = attempt { client.pairingList(scope.gatewayId, scope.profile) }.getOrNull() ?: return
        if (settings.stillScoped(scope, generation)) _state.update { it.copy(pairing = LoadState.Loaded(pairing)) }
    }

    // MARK: Platforms

    fun setEdit(platformId: String, key: String, value: String) = _state.update {
        it.copy(edits = it.edits + (platformId to (it.edits[platformId].orEmpty() + (key to value))))
    }

    /** An allowlist's entries as shown: the edit if there is one, else the gateway's value. */
    fun allowlistEntries(platformId: String, key: String): List<String> {
        val s = _state.value
        val raw = s.editedValue(platformId, key) ?: s.platform(platformId)?.envVars?.firstOrNull { it.key == key }?.value ?: ""
        return splitAllowlistEntries(raw)
    }

    /** Add one or more entries (comma or space separated), each once. */
    fun addAllowlistEntry(platformId: String, key: String, rawEntry: String) {
        val additions = splitAllowlistEntries(rawEntry)
        if (additions.isEmpty()) return
        val entries = allowlistEntries(platformId, key).toMutableList()
        for (item in additions) if (item !in entries) entries += item
        setEdit(platformId, key, joinAllowlistEntries(entries))
    }

    fun removeAllowlistEntry(platformId: String, key: String, entry: String) =
        setEdit(platformId, key, joinAllowlistEntries(allowlistEntries(platformId, key).filter { it != entry }))

    /** Turn a platform on or off; a gateway that can't apply it live says to restart it. */
    suspend fun setEnabled(platform: MessagingPlatformInfo, enabled: Boolean): Boolean = write(saving = platform.id) { scope, generation ->
        val outcome = client.messagingPlatformUpdate(scope.gatewayId, platform.id, scope.profile, enabled, emptyList(), emptyList())
        if (!settings.stillScoped(scope, generation)) return@write false
        val verb = if (enabled) "Enabled" else "Disabled"
        val notice = if (outcome.hotServed) {
            "$verb ${platform.name}."
        } else {
            "$verb ${platform.name}. Restart the gateway manually to apply platform changes."
        }
        _state.update { it.copy(notice = notice) }
        load(force = true, silent = true)
        true
    }

    fun launchSetEnabled(platform: MessagingPlatformInfo, enabled: Boolean) = settings.launch { setEnabled(platform, enabled) }

    /**
     * Save a platform's edited settings (`saveMessagingPlatformEnv`). Only explicit edits are sent:
     * a typed password replaces the saved one (a blank one keeps it), and a plain value emptied
     * clears it. Password drafts leave memory as they are staged; the others go once the gateway
     * has them, unless the user typed again meanwhile.
     */
    suspend fun save(platform: MessagingPlatformInfo): Boolean {
        if (settings.writeScope() == null) return write { _, _ -> false }
        val platformEdits = _state.value.edits[platform.id].orEmpty()
        val env = mutableListOf<MessagingPlatformEnvUpdate>()
        val clear = mutableListOf<String>()
        for (envVar in platform.envVars) {
            val raw = platformEdits[envVar.key] ?: continue
            val trimmed = raw.trim()
            if (envVar.isPassword) {
                if (trimmed.isNotEmpty()) env += MessagingPlatformEnvUpdate(envVar.key, trimmed)
            } else if (trimmed != envVar.value.trim()) {
                if (trimmed.isEmpty() && envVar.isSet) clear += envVar.key else env += MessagingPlatformEnvUpdate(envVar.key, trimmed)
            }
        }
        val passwordKeys = platform.envVars.filter { it.isPassword }.map { it.key }.toSet()
        dropEdits(platform.id) { key, _ -> key in passwordKeys }
        if (env.isEmpty() && clear.isEmpty()) {
            _state.update { it.copy(notice = "No changes to save for ${platform.name}.") }
            return true
        }
        return write(saving = platform.id) { scope, generation ->
            val outcome = client.messagingPlatformUpdate(scope.gatewayId, platform.id, scope.profile, null, env, clear)
            if (!settings.stillScoped(scope, generation)) return@write false
            val notice = if (outcome.hotServed) {
                "Saved ${platform.name} configuration."
            } else {
                "Saved ${platform.name} configuration. Restart the gateway manually to apply changes."
            }
            _state.update { it.copy(notice = notice) }
            load(force = true, silent = true)
            // The gateway has them now: the page and the next Save follow it. One typed meanwhile stays.
            if (settings.stillScoped(scope, generation)) dropEdits(platform.id) { key, value -> platformEdits[key] == value }
            true
        }
    }

    fun launchSave(platform: MessagingPlatformInfo) = settings.launch { save(platform) }

    private fun dropEdits(platformId: String, drop: (String, String) -> Boolean) = _state.update { s ->
        val kept = s.edits[platformId].orEmpty().filterNot { (key, value) -> drop(key, value) }
        s.copy(edits = if (kept.isEmpty()) s.edits - platformId else s.edits + (platformId to kept))
    }

    fun requestClearEnv(platform: MessagingPlatformInfo, envVar: MessagingEnvVarInfo) = _state.update {
        it.copy(pendingClearEnv = MessagingClearEnvTarget(platform.id, platform.name, envVar.key, envVar.label.ifEmpty { envVar.key }))
    }

    fun cancelClearEnv() = _state.update { it.copy(pendingClearEnv = null) }

    /** Clear a saved setting after its confirmation; the dialog clears the target as it closes, so it travels with the call. */
    suspend fun confirmClearEnv(confirmed: MessagingClearEnvTarget? = null): Boolean {
        val target = confirmed ?: _state.value.pendingClearEnv ?: return false
        _state.update { it.copy(pendingClearEnv = null) }
        if (settings.writeScope() == null) return write { _, _ -> false }
        dropEdits(target.platformId) { key, _ -> key == target.key }
        return write(saving = target.platformId) { scope, generation ->
            val outcome = client.messagingPlatformUpdate(scope.gatewayId, target.platformId, scope.profile, null, emptyList(), listOf(target.key))
            if (!settings.stillScoped(scope, generation)) return@write false
            val notice = if (outcome.hotServed) {
                "Cleared ${target.label} for ${target.platformName}."
            } else {
                "Cleared ${target.label} for ${target.platformName}. Restart the gateway manually to apply."
            }
            _state.update { it.copy(notice = notice) }
            load(force = true, silent = true)
            true
        }
    }

    fun launchConfirmClearEnv(target: MessagingClearEnvTarget) = settings.launch { confirmClearEnv(target) }

    /** Test a platform's connection; the result (and who may message it) stays on its page. */
    suspend fun test(platform: MessagingPlatformInfo): MessagingPlatformTestResult? {
        var result: MessagingPlatformTestResult? = null
        settings.paneWrite(
            _state,
            start = { it.copy(testingPlatformId = platform.id, error = null, notice = null) },
            end = { it.copy(testingPlatformId = null) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            val tested = client.messagingPlatformTest(scope.gatewayId, platform.id, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            result = tested
            _state.update {
                val posture = tested.authPosture?.let { p -> " (auth posture: $p)" }.orEmpty()
                it.copy(
                    platformTestResults = it.platformTestResults + (platform.id to tested),
                    notice = if (tested.ok) "${platform.name}: ${tested.message}$posture" else null,
                    error = if (tested.ok) null else "${platform.name}: ${tested.message}",
                )
            }
            load(force = true, silent = true)
            true
        }
        return result
    }

    fun launchTest(platform: MessagingPlatformInfo) = settings.launch { test(platform) }

    // MARK: Team Relay

    /**
     * Get a code to send Team Relay's bot from the platform account to link (`startRelayLink`),
     * then poll until the bot has it. What is linked now is read first: a failed read must not
     * make every account "new" (`relay-link.tsx:200-210`).
     */
    suspend fun startRelayLink(platform: String, pollIntervalMs: Long = RELAY_POLL_MS): Boolean {
        relayPoll?.cancel()
        relayPoll = null
        _state.update { it.copy(activeRelayLink = null) }
        return settings.paneWrite(
            _state,
            start = { it.copy(relayBusy = true, error = null, notice = null) },
            end = { it.copy(relayBusy = false) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            val before = client.messagingRelayLinks(scope.gatewayId, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            _state.update { it.copy(relayLinks = LoadState.Loaded(before)) }
            val code = client.messagingRelayRequestLink(scope.gatewayId, platform, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            val name = _state.value.platform(platform)?.name ?: platform.replaceFirstChar { it.uppercase() }
            _state.update {
                it.copy(
                    activeRelayLink = ActiveRelayLink(
                        platform, name, code, "pending", relayAccounts(before, platform).map { a -> a.platformUserId }.toSet(),
                    ),
                )
            }
            relayPoll = settings.launch { pollRelayLink(scope, generation, code.code, pollIntervalMs) }
            true
        }
    }

    fun launchStartRelayLink(platform: String) = settings.launch { startRelayLink(platform) }

    /**
     * Desktop's poll (`relay-link.tsx:120-185`): `pending` waits; `refused` ends it; anything else
     * (`inactive`: used, expired or unknown) re-reads the accounts, and only a new account id proves
     * the link. Five failed polls in a row, or one past the code's expiry, end it.
     */
    private suspend fun pollRelayLink(scope: ProfileScope, generation: Int, code: String, intervalMs: Long) {
        fun current() = _state.value.activeRelayLink?.takeIf { settings.stillScoped(scope, generation) && it.code.code == code }
        var failures = 0
        // A backstop for a code with no readable expiry (about 30 minutes at 3 s).
        repeat(RELAY_POLL_LIMIT) {
            delay(intervalMs)
            val active = current() ?: return
            val expired = gatewayInstant(active.code.expiresAt)?.let { !Instant.now().isBefore(it) } ?: false
            val linkState = try {
                client.messagingRelayLinkState(scope.gatewayId, code, scope.profile).state.also { failures = 0 }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                current() ?: return
                failures += 1
                // A gateway too old for the route will not grow one (Owner Decision 5).
                if (failures >= 5 || expired || e is HermesException.Unavailable) {
                    endRelayLink(error = e.chatMessage())
                    return
                }
                null
            } ?: return@repeat
            current() ?: return
            _state.update { s -> s.copy(activeRelayLink = s.activeRelayLink?.copy(linkState = linkState)) }
            if (linkState == "pending" && !expired) return@repeat
            if (linkState == "refused") {
                endRelayLink(error = "${active.platformName} refused the link. Get a new code and try again.")
                return
            }
            val after = try {
                client.messagingRelayLinks(scope.gatewayId, scope.profile)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (settings.stillScoped(scope, generation)) endRelayLink(error = e.chatMessage())
                return
            }
            current() ?: return
            _state.update { it.copy(relayLinks = LoadState.Loaded(after)) }
            when {
                relayAccounts(after, active.platform).any { it.platformUserId !in active.linkedBefore } ->
                    endRelayLink(notice = "${active.platformName} account linked. Message the bot to talk to your agent.")
                expired -> endRelayLink(error = RELAY_CODE_EXPIRED)
                else -> endRelayLink(
                    notice = "The code is no longer active and no new account appeared. If your ${active.platformName} " +
                        "account isn't listed, get a new code and try again.",
                )
            }
            return
        }
        if (current() != null) endRelayLink(error = RELAY_CODE_EXPIRED)
    }

    private fun endRelayLink(error: String? = null, notice: String? = null) {
        relayPoll = null
        _state.update { it.copy(activeRelayLink = null, error = error ?: it.error, notice = notice ?: it.notice) }
    }

    /** Stop waiting for the bot. */
    fun dismissActiveRelayLink() {
        relayPoll?.cancel()
        relayPoll = null
        _state.update { it.copy(activeRelayLink = null) }
    }

    fun requestUnlinkRelay(account: RelayLinkedAccount) = _state.update { it.copy(pendingUnlinkRelay = account) }

    fun cancelUnlinkRelay() = _state.update { it.copy(pendingUnlinkRelay = null) }

    suspend fun confirmUnlinkRelay(confirmed: RelayLinkedAccount? = null): Boolean {
        val target = confirmed ?: _state.value.pendingUnlinkRelay ?: return false
        _state.update { it.copy(pendingUnlinkRelay = null) }
        return settings.paneWrite(
            _state,
            start = { it.copy(relayBusy = true, error = null, notice = null) },
            end = { it.copy(relayBusy = false) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            client.messagingRelayUnlink(scope.gatewayId, target.platform, target.platformUserId, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            val who = target.username ?: target.displayName ?: target.platformUserId
            _state.update { it.copy(notice = "Unlinked $who from Team Relay.") }
            load(force = true, silent = true)
            true
        }
    }

    fun launchConfirmUnlinkRelay(account: RelayLinkedAccount) = settings.launch { confirmUnlinkRelay(account) }

    // MARK: Telegram QR setup

    fun presentTelegramSetup() = _state.update { it.copy(error = null, isTelegramSetupPresented = true) }

    /**
     * Ask the gateway for a new Telegram bot (`startTelegramOnboarding`): it shows a QR code that
     * opens BotFather's request, then polls until Telegram confirms. A setup cancelled or rescoped
     * while starting is cancelled on its own gateway.
     */
    suspend fun startTelegramOnboarding(botName: String? = null, pollIntervalMs: Long = TELEGRAM_POLL_MS): Boolean {
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return false
        }
        val generation = settings.tasks.generation
        val token = Any()
        telegramToken = token
        telegramPoll?.cancel()
        telegramPoll = null
        _state.update { it.copy(telegramOnboardingBusy = true, error = null) }
        val name = botName?.trim()?.takeIf { it.isNotEmpty() }
        fun live() = settings.stillScoped(scope, generation) && telegramToken === token
        try {
            val start = client.telegramOnboardingStart(scope.gatewayId, name, scope.profile)
            if (!live()) {
                // Cancelled or rescoped while starting: cancel the late pairing on its own scope.
                if (settings.chat.gateways().any { it.id == scope.gatewayId }) {
                    attempt { client.telegramOnboardingCancel(scope.gatewayId, start.pairingId, scope.profile) }
                }
                return false
            }
            _state.update {
                it.copy(
                    isTelegramSetupPresented = true,
                    activeTelegramOnboarding = ActiveTelegramOnboarding(
                        botName = name.orEmpty(),
                        start = start,
                        status = TelegramOnboardingStatus("waiting", null, null, null),
                        allowedUserIds = emptyList(),
                    ),
                )
            }
            telegramPoll = settings.launch { pollTelegramOnboarding(scope, generation, start.pairingId, pollIntervalMs, token) }
            return true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (live()) _state.update { it.copy(error = e.chatMessage()) }
            return false
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(telegramOnboardingBusy = false) }
        }
    }

    fun launchStartTelegramOnboarding(botName: String?) = settings.launch { startTelegramOnboarding(botName) }

    /**
     * Desktop's poll (`telegram-qr-setup.tsx:96-150`): `waiting` until Telegram confirms, then
     * `ready`, which stops it. The bot's owner joins the allowlist first. A 410 (expired or claimed)
     * ends it; another failure keeps polling with a hint. Past its expiry the gateway has dropped
     * the pairing (`messaging.py:841-861`); with no readable expiry it stops after about six
     * minutes, and a far-off one after an hour's worth of polls.
     */
    private suspend fun pollTelegramOnboarding(scope: ProfileScope, generation: Int, pairingId: String, intervalMs: Long, token: Any) {
        fun current() = _state.value.activeTelegramOnboarding
            ?.takeIf { settings.stillScoped(scope, generation) && telegramToken === token && it.start.pairingId == pairingId }
        val expiresAt = gatewayInstant(current()?.start?.expiresAt)
        var attempt = 0
        while (true) {
            delay(intervalMs)
            current() ?: return
            val expired = expiresAt?.let { !Instant.now().isBefore(it) } ?: (attempt >= TELEGRAM_POLL_NO_EXPIRY_LIMIT)
            if (expired || attempt >= TELEGRAM_POLL_LIMIT) {
                markTelegramOnboardingExpired(pairingId)
                return
            }
            attempt += 1
            try {
                val status = client.telegramOnboardingStatus(scope.gatewayId, pairingId, scope.profile)
                val active = current() ?: return
                val owner = status.ownerUserId?.takeIf { validateTelegramUserId(it) && it !in active.allowedUserIds }
                _state.update {
                    it.copy(
                        activeTelegramOnboarding = active.copy(
                            status = status,
                            allowedUserIds = listOfNotNull(owner) + active.allowedUserIds,
                        ),
                    )
                }
                if (status.status == "ready") {
                    telegramPoll = null
                    return
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val active = current() ?: return
                val message = e.chatMessage()
                if (isTelegramOnboardingExpiredError(message)) {
                    markTelegramOnboardingExpired(pairingId)
                    return
                }
                _state.update {
                    it.copy(
                        activeTelegramOnboarding = active.copy(
                            status = active.status.copy(errorMessage = "Still waiting for Telegram. Retrying after: $message"),
                        ),
                    )
                }
            }
        }
    }

    private fun markTelegramOnboardingExpired(pairingId: String) {
        val active = _state.value.activeTelegramOnboarding?.takeIf { it.start.pairingId == pairingId } ?: return
        _state.update {
            it.copy(
                activeTelegramOnboarding = active.copy(
                    status = active.status.copy(
                        status = "expired",
                        errorMessage = "Telegram pairing expired. Start a new QR setup to try again.",
                    ),
                ),
            )
        }
        telegramPoll = null
    }

    /** Let a Telegram user id message the new bot; anything but 5 to 20 digits is refused with a reason. */
    fun addTelegramAllowedUserId(raw: String) {
        val active = _state.value.activeTelegramOnboarding ?: return
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return
        val next = if (!validateTelegramUserId(trimmed)) {
            active.copy(validationError = "Telegram user IDs must be numeric (5-20 digits).")
        } else {
            active.copy(
                allowedUserIds = if (trimmed in active.allowedUserIds) active.allowedUserIds else active.allowedUserIds + trimmed,
                validationError = null,
            )
        }
        _state.update { it.copy(activeTelegramOnboarding = next) }
    }

    fun removeTelegramAllowedUserId(id: String) = _state.update { s ->
        s.copy(activeTelegramOnboarding = s.activeTelegramOnboarding?.let { it.copy(allowedUserIds = it.allowedUserIds - id) })
    }

    /** Connect: write the confirmed bot into the gateway with the people allowed to message it. */
    suspend fun applyTelegramOnboarding(): Boolean {
        val active = _state.value.activeTelegramOnboarding ?: return false
        val token = telegramToken ?: return false
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(activeTelegramOnboarding = active.copy(validationError = SettingsController.WRITE_SCOPE_LOST)) }
            return false
        }
        val generation = settings.tasks.generation
        fun live() = settings.stillScoped(scope, generation) && telegramToken === token
        _state.update { it.copy(activeTelegramOnboarding = active.copy(busy = true, validationError = null)) }
        return try {
            val outcome = client.telegramOnboardingApply(scope.gatewayId, active.start.pairingId, active.allowedUserIds, scope.profile)
            if (!live()) return false
            telegramPoll?.cancel()
            telegramPoll = null
            val bot = outcome.botUsername?.let { "@$it" } ?: "Telegram bot"
            val notice = if (outcome.needsRestart && !outcome.hotServed && !outcome.restartStarted) {
                "Configured $bot. Restart the gateway manually to connect it."
            } else {
                "Connected $bot."
            }
            _state.update { it.copy(activeTelegramOnboarding = null, isTelegramSetupPresented = false, notice = notice) }
            load(force = true, silent = true)
            true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (live()) {
                _state.update { s ->
                    s.copy(activeTelegramOnboarding = s.activeTelegramOnboarding?.copy(busy = false, validationError = e.chatMessage()))
                }
            }
            false
        }
    }

    fun launchApplyTelegramOnboarding() = settings.launch { applyTelegramOnboarding() }

    /** Cancel or close the setup: a Start, Connect or poll still in flight is dropped, and the gateway forgets the pairing. */
    suspend fun cancelTelegramOnboarding() {
        val pairingId = closeTelegramSetup() ?: return
        val scope = settings.writeScope() ?: return
        attempt { client.telegramOnboardingCancel(scope.gatewayId, pairingId, scope.profile) }
    }

    /** [cancelTelegramOnboarding] from the screen: the setup closes now, the gateway hears after. */
    fun launchCancelTelegramOnboarding() {
        val pairingId = closeTelegramSetup() ?: return
        val scope = settings.writeScope() ?: return
        settings.launch { attempt { client.telegramOnboardingCancel(scope.gatewayId, pairingId, scope.profile) } }
    }

    /** Drop the setup's attempt, its poll and its sheet; the pairing the gateway holds, if any. */
    private fun closeTelegramSetup(): String? {
        telegramToken = null
        telegramPoll?.cancel()
        telegramPoll = null
        val pairingId = _state.value.activeTelegramOnboarding?.start?.pairingId
        _state.update { it.copy(activeTelegramOnboarding = null, isTelegramSetupPresented = false) }
        return pairingId
    }

    // MARK: DM pairing

    /** Let someone who asked message the agent. */
    suspend fun approve(request: PairingUser): Boolean {
        val requestId = request.requestId?.takeIf { it.isNotEmpty() } ?: return false
        return writePairing(request.key) { scope, generation ->
            val approved = client.pairingApprove(scope.gatewayId, request.platform, requestId, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@writePairing false
            val who = approved?.username ?: approved?.displayName ?: request.userId
            _state.update { it.copy(notice = "Approved $who on ${request.platform}.") }
            load(force = true, silent = true)
            true
        }
    }

    fun launchApprove(request: PairingUser) = settings.launch { approve(request) }

    fun requestRevoke(user: PairingUser) = _state.update { it.copy(pendingRevokePairing = user) }

    fun cancelRevoke() = _state.update { it.copy(pendingRevokePairing = null) }

    suspend fun confirmRevoke(confirmed: PairingUser? = null): Boolean {
        val user = confirmed ?: _state.value.pendingRevokePairing ?: return false
        _state.update { it.copy(pendingRevokePairing = null) }
        return writePairing(user.key) { scope, generation ->
            client.pairingRevoke(scope.gatewayId, user.platform, user.userId, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@writePairing false
            val who = user.username ?: user.displayName ?: user.userId
            _state.update { it.copy(notice = "Revoked pairing for $who on ${user.platform}.") }
            load(force = true, silent = true)
            true
        }
    }

    fun launchConfirmRevoke(user: PairingUser) = settings.launch { confirmRevoke(user) }

    /** Ask before refusing everyone waiting on [platform], or on every platform when it is `null`. */
    fun requestClearPending(platform: String? = null) = _state.update { it.copy(pendingClearPendingPlatform = platform.orEmpty()) }

    fun cancelClearPending() = _state.update { it.copy(pendingClearPendingPlatform = null) }

    suspend fun confirmClearPending(confirmed: String? = null): Boolean {
        val raw = confirmed ?: _state.value.pendingClearPendingPlatform ?: return false
        _state.update { it.copy(pendingClearPendingPlatform = null) }
        return settings.paneWrite(
            _state,
            start = { it.copy(busy = true, error = null, notice = null) },
            end = { it.copy(busy = false) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            val cleared = client.pairingClearPending(scope.gatewayId, raw.ifEmpty { null }, scope.profile)
            if (!settings.stillScoped(scope, generation)) return@paneWrite false
            _state.update { it.copy(notice = "Cleared $cleared pending pairing request(s).") }
            load(force = true, silent = true)
            true
        }
    }

    fun launchConfirmClearPending(platform: String) = settings.launch { confirmClearPending(platform) }

    // MARK: Helpers

    private suspend fun writePairing(key: String, work: suspend (ProfileScope, Int) -> Boolean): Boolean = settings.paneWrite(
        _state,
        start = { it.copy(pairingBusyKey = key, error = null, notice = null) },
        end = { it.copy(pairingBusyKey = null) },
        fail = { s, message -> s.copy(error = message) },
        work = work,
    )

    /** A platform write: [saving] marks that platform's page busy until it ends. */
    private suspend fun write(saving: String? = null, work: suspend (ProfileScope, Int) -> Boolean): Boolean = settings.paneWrite(
        _state,
        start = { it.copy(savingPlatformId = saving, error = null, notice = null) },
        end = { it.copy(savingPlatformId = null) },
        fail = { s, message -> s.copy(error = message) },
        work = work,
    )

    private fun relayAccounts(links: RelayLinksState, platform: String): List<RelayLinkedAccount> =
        links.platforms.filter { it.platform == platform }.flatMap { it.accounts }

    companion object {
        const val RELAY_POLL_MS = 3_000L
        const val TELEGRAM_POLL_MS = 2_000L
        private const val RELAY_POLL_LIMIT = 600
        private const val TELEGRAM_POLL_NO_EXPIRY_LIMIT = 180
        private const val TELEGRAM_POLL_LIMIT = 1_800
        private const val RELAY_CODE_EXPIRED = "That code expired before it was used. Get a new code and try again."
    }
}

/** A call's answer, or its failure; cancellation still cancels. */
private suspend fun <T> attempt(block: suspend () -> T): Result<T> = try {
    Result.success(block())
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    Result.failure(e)
}

private fun Throwable.failureText(): String = (this as? Exception)?.chatMessage() ?: toString()

/** A time the gateway sent (ISO 8601, `CronSchedule.date`), or `null` when it doesn't read as one. */
internal fun gatewayInstant(iso: String?): Instant? {
    if (iso.isNullOrBlank()) return null
    return runCatching { OffsetDateTime.parse(iso).toInstant() }.getOrNull() ?: runCatching { Instant.parse(iso) }.getOrNull()
}
