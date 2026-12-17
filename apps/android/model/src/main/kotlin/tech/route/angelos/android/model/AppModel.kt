package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.P2pDialErrorKind
import tech.route.angelos.android.core.P2pInvitePreview
import tech.route.angelos.android.core.P2pInviteSecret
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pRedeemListener
import tech.route.angelos.android.core.P2pRedeemOutcome
import tech.route.angelos.android.core.P2pRedeemStage
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.core.SshConnectOutcome
import tech.route.angelos.android.core.SshHostKey
import tech.route.angelos.android.core.SshKey
import tech.route.angelos.android.core.groupForgetGateway
import tech.route.angelos.android.core.parseP2pInvite
import tech.route.angelos.android.core.parseP2pPairLink
import tech.route.angelos.android.core.parseP2pPairingInput
import tech.route.angelos.android.core.probeGatewayInManager
import tech.route.angelos.android.core.probePasswordGateway
import tech.route.angelos.android.core.signInGateway
import tech.route.angelos.android.core.signOutGateway
import java.io.Closeable
import java.net.InetAddress
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Process-scoped application model owning gateway registry state, per-gateway connections, and
 * app preferences (ANDROID-PLAN §3.4).
 *
 * All state mutations happen on [mainDispatcher]; disk and Keystore calls run on [ioDispatcher].
 */
class AppModel(
    private val manager: MultiGatewayManager,
    private val client: HermesClientInterface,
    private val preferences: Preferences = InMemoryPreferences(),
    private val connectivity: Connectivity = NoOpConnectivity,
    private val notifications: NotificationDelivering = NoOpNotificationDeliverer,
    private val mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    sidebarTrace: SidebarTrace = SidebarTrace.None,
    private val hostResolver: (String) -> Array<InetAddress> = { InetAddress.getAllByName(it) },
    /** The encrypted on-device chat cache (none by default; `:app` passes the Keystore-sealed one). */
    chatCacheStore: ChatCacheStore = NoChatCacheStore,
    chatCacheLimits: ChatCacheLimits = ChatCacheLimits(),
    /** False for cold headless/background Android process starts with zero started activities (Item 9). */
    initiallyActive: Boolean = true,
    /** Overridable in tests so UI probe tests inspect the exact config without touching the network. */
    private val gatewayProber: suspend (MultiGatewayManager, GatewayConfig, ULong) -> Long = { mgr, cfg, timeout ->
        probeGatewayInManager(mgr, cfg, timeout).toLong()
    },
    private val passwordProber: suspend (GatewayConfig, String, String, ULong) -> Long = { cfg, user, pass, t -> probePasswordGateway(cfg, user, pass, t).toLong() },
    private val gatewaySignerIn: suspend (GatewayConfig, String, String) -> GatewayConfig = { cfg, user, pass ->
        signInGateway(client as? HermesClient ?: throw HermesException.Unavailable("Password sign-in requires a Hermes client."), cfg, user, pass)
    },
    private val gatewaySignerOut: suspend (String) -> Unit = { id ->
        signOutGateway(client as? HermesClient ?: throw HermesException.Unavailable("Password sign-out requires a Hermes client."), id)
    },
    /** Pre-loaded gateways when the caller already read the registry on a background thread (e.g. cold launch). */
    initialGateways: List<GatewayConfig>? = null,
    /**
     * How long P2P sockets and the HyperDHT runtime stay alive after leaving the foreground with
     * no active background work before suspending (default ~2 minutes; overridable in tests).
     */
    private val p2pBackgroundGraceMs: Long = P2P_BACKGROUND_GRACE_MS,
    /**
     * Elapsed real-time clock used by the P2P background grace deadline (`HermesApplication`
     * injects `SystemClock::elapsedRealtime`, which keeps counting through Android deep sleep).
     */
    private val clockMs: () -> Long = { System.currentTimeMillis() },
    /** Delay seam used by the P2P background grace timer (injectable in tests). */
    private val delayMs: suspend (Long) -> Unit = { kotlinx.coroutines.delay(it) },
) : Closeable {
    companion object {
        /**
         * Grace period (~2 minutes) before suspending P2P when the app is backgrounded without
         * active turns, waiting requests, open screens, or stay-connected mode. Returning within
         * this window cancels the timer so sockets stay open with zero redial or status flicker.
         */
        const val P2P_BACKGROUND_GRACE_MS: Long = 120_000L
        private const val KANBAN_TAP_WAIT_MS: Long = 10_000L
    }

    internal var gatewayListReader: () -> List<GatewayConfig> = { manager.listGateways() }
    private val scope = CoroutineScope(SupervisorJob() + mainDispatcher)
    private val initialChatLayoutLoaded = CompletableDeferred<Unit>(scope.coroutineContext[Job])
    private val bridge = StreamBridge()
    private val connectJobs = mutableMapOf<String, Job>()
    private val localNetworkCandidateGateways = mutableSetOf<String>()
    private val p2pLifecycleMutex = Mutex()
    private val pauseToggleMutex = Mutex()
    private var desiredP2pSuspended = false
    private var p2pLifecycleSeq = 0L
    private var p2pLifecycleJob: Job? = null
    private var hasEverBeenActive = initiallyActive
    private var p2pGraceSeq = 0L
    private var p2pGraceJob: Job? = null
    private var p2pGraceDeadlineMs = 0L
    private var networkOfflineEpoch = 0L
    private var networkChangeSeq = 0L

    internal val desiredP2pSuspendedForTest: Boolean get() = desiredP2pSuspended
    internal val p2pLifecycleSeqForTest: Long get() = p2pLifecycleSeq
    internal val isP2pGracePendingForTest: Boolean get() = p2pGraceJob?.isActive == true

    /** Observable state of an invite redemption launched in [AppModel]'s application scope (Item E). */
    sealed interface P2pRedeemState {
        data object Idle : P2pRedeemState
        data class InProgress(val stage: P2pRedeemStage) : P2pRedeemState
        data class Paired(val gateway: GatewayConfig) : P2pRedeemState
        data class Pending(val gateway: GatewayConfig, val message: String) : P2pRedeemState
        data class Failed(val message: String) : P2pRedeemState
    }

    private val _p2pRedeemState = MutableStateFlow<P2pRedeemState>(P2pRedeemState.Idle)
    val p2pRedeemState: StateFlow<P2pRedeemState> = _p2pRedeemState.asStateFlow()
    private var p2pRedeemJob: Job? = null
    private var p2pRedeemAttemptId = 0L

    private val _gateways = MutableStateFlow<List<GatewayConfig>>(initialGateways.orEmpty())
    val gateways: StateFlow<List<GatewayConfig>> = _gateways.asStateFlow()

    private val _gatewaysLoaded = MutableStateFlow(initialGateways != null)
    val gatewaysLoaded: StateFlow<Boolean> = _gatewaysLoaded.asStateFlow()

    private val _activeGateway = MutableStateFlow<GatewayConfig?>(initialGateways?.firstOrNull { it.isActive })
    val activeGateway: StateFlow<GatewayConfig?> = _activeGateway.asStateFlow()

    private val _gatewaySelectionPending = MutableStateFlow(false)
    val gatewaySelectionPending = _gatewaySelectionPending.asStateFlow()

    private val _connections = MutableStateFlow<Map<String, ConnectionState>>(emptyMap())
    val connections: StateFlow<Map<String, ConnectionState>> = _connections.asStateFlow()

    private val _connectionTimings = MutableStateFlow<Map<String, ConnectionTiming>>(emptyMap())
    val connectionTimings: StateFlow<Map<String, ConnectionTiming>> = _connectionTimings.asStateFlow()

    private val _isOnline = MutableStateFlow(true)
    val isOnline: StateFlow<Boolean> = _isOnline.asStateFlow()

    val currentTimeMs: Long get() = clockMs()

    /** The first-run permission onboarding (PLAN item 11), saved in [preferences]. */
    val permissionOnboarding = PermissionOnboarding(preferences)

    private val _needsLocalNetworkPermission = MutableStateFlow<Set<String>>(emptySet())
    val needsLocalNetworkPermission: StateFlow<Set<String>> =
        _needsLocalNetworkPermission.asStateFlow()

    private val _sshPrompts = MutableStateFlow<Map<String, SshPrompt>>(emptyMap())
    val sshPrompts: StateFlow<Map<String, SshPrompt>> = _sshPrompts.asStateFlow()

    private val _lastError = MutableStateFlow<String?>(null)
    val lastError: StateFlow<String?> = _lastError.asStateFlow()

    /** The Settings destination's gateway-profile panes and their race guards (A11). */
    val settings: SettingsController by lazy { SettingsController(chat) }

    val themeMode: StateFlow<ThemeMode> = preferences.themeMode
    val useDynamicColor: StateFlow<Boolean> = preferences.useDynamicColor
    val defaultOperatorName: StateFlow<String> = preferences.defaultOperatorName
    val notificationPreferences: StateFlow<NotificationPreferences> = preferences.notificationPreferences

    val chat = ChatController(
        client, scope, ioDispatcher, { gateways.value }, { activeGateway.value?.id },
        { stateFor(it) == ConnectionState.Connected },
        preferences = preferences,
        notificationDeliverer = notifications,
        sidebarTrace = sidebarTrace,
        chatCacheStore = chatCacheStore,
        chatCacheLimits = chatCacheLimits,
        isP2pSuspended = { desiredP2pSuspended },
    )

    /** The Capabilities destination: Skills, Plugins and Tools for one gateway profile (A10). */
    val capabilities = CapabilitiesController(chat)

    /** The Ctrl+K palette, the gateway switcher and the keyboard shortcuts' dispatcher (A7). */
    val palette = CommandPalette(this)

    /** The app language and right-to-left layout (`HermesAppModel+I18n.swift`). */
    val i18n = AppI18n(
        client, scope, preferences, { gateways.value },
        { stateFor(it) == ConnectionState.Connected },
        { chat.selected.value?.ref?.gatewayId },
    )

    /** The Command Center destination and Session Import (`HermesAppModel+Ops.swift`). */
    val commandCenter = CommandCenter(chat)

    /** The chat list's Kanban tab: board, actions, and needs-you watcher (K1–K3). */
    val kanban = KanbanController(chat)

    init {
        client.setListener(bridge)
        notifications.setKanbanActivationHandler { target ->
            launchOpenKanbanTask(target.gatewayId, target.board, target.taskId)
        }
        scope.launch {
            for (event in bridge.events) {
                apply(event)
            }
        }
        scope.launch {
            var previous = emptyMap<String, ConnectionState>()
            connections.collect { current ->
                for ((gatewayId, connection) in current) {
                    if (previous[gatewayId] != connection) {
                        chat.onConnectionChanged(gatewayId, connection)
                        if (connection == ConnectionState.Connected && !isGatewayPaused(gatewayId)) {
                            i18n.gatewayConnected(gatewayId)
                            kanban.gatewayConnected(gatewayId)
                        } else {
                            kanban.gatewayConnectionLost(gatewayId)
                        }
                    }
                }
                previous = current
            }
        }
        scope.launch {
            connectivity.events.collect { event ->
                onConnectivityEvent(event)
            }
        }
        scope.launch {
            backgroundWork.collect {
                syncP2pLifecycle()
            }
        }
        scope.launch {
            appActive.collect {
                syncP2pLifecycle()
            }
        }
        scope.launch {
            chat.screens.screens.collect {
                syncP2pLifecycle()
            }
        }
        scope.launch {
            gateways.collect {
                syncP2pLifecycle()
            }
        }
        scope.launch {
            p2pRedeemState.collect {
                syncP2pLifecycle()
            }
        }
        scope.launch {
            // Keep both `setAppActive(false)` (which updates ChatController state) and
            // `syncP2pLifecycle()` strictly confined to `mainDispatcher`, and never overwrite an
            // Activity `onForeground()` that already bumped `p2pLifecycleSeq` (Item 9 / Delta 3).
            if (!initiallyActive && p2pLifecycleSeq == 0L) {
                setAppActive(false)
                syncP2pLifecycle()
            }
            val cachedLists = try {
                reloadGateways()
                chat.showCachedLists()
            } catch (error: Throwable) {
                _gatewaysLoaded.value = true
                initialChatLayoutLoaded.complete(Unit)
                throw error
            }
            cachedLists.invokeOnCompletion { initialChatLayoutLoaded.complete(Unit) }
            // Ensure any initial headless P2P suspend has completed before connectAll runs.
            p2pLifecycleJob?.join()
            p2pLifecycleMutex.withLock {}
            // The lists kept on the device draw while the gateways dial; they do not hold them up.
            connectAll()
            chat.groups.applyStoredBotRelay()
        }
    }

    fun stateFor(gatewayId: String): ConnectionState =
        _connections.value[gatewayId] ?: ConnectionState.Disconnected

    private fun setConnectionState(gatewayId: String, state: ConnectionState, delayMs: Long? = null) {
        val prev = _connections.value[gatewayId]
        _connections.update { it + (gatewayId to state) }
        val inPhase = state == ConnectionState.Connecting || state is ConnectionState.Reconnecting
        if (inPhase) {
            val wasInPhase = prev == ConnectionState.Connecting || prev is ConnectionState.Reconnecting
            val startedAt = if (wasInPhase) _connectionTimings.value[gatewayId]?.startedAtMs ?: clockMs() else clockMs()
            val normalizedDelay = delayMs?.takeIf { it > 0L }
            _connectionTimings.update { it + (gatewayId to ConnectionTiming(startedAt, normalizedDelay)) }
        } else {
            _connectionTimings.update { it - gatewayId }
        }
    }

    fun clearError() {
        _lastError.value = null
    }

    fun reportError(error: Throwable) {
        _lastError.value = formatUserError(error)
    }

    fun setThemeMode(mode: ThemeMode) = preferences.setThemeMode(mode)

    fun setUseDynamicColor(enabled: Boolean) = preferences.setUseDynamicColor(enabled)

    fun setDefaultOperatorName(name: String) = preferences.setDefaultOperatorName(name)

    /** Settings ▸ General ▸ "Hide Nous Research models": this device's pickers only, never a gateway's config. */
    val hideNousModels: StateFlow<Boolean> get() = preferences.hideNousModels

    fun setHideNousModels(hidden: Boolean) = preferences.setHideNousModels(hidden)

    val appActive: StateFlow<Boolean> get() = chat.appActive
    val isAppActive: Boolean get() = chat.isAppActive
    val promptBanner: StateFlow<PromptBanner?> get() = chat.promptBanner
    val backgroundWork: StateFlow<BackgroundWorkSummary> get() = chat.backgroundWork
    val totalPendingNotificationCount: Int get() = chat.totalPendingNotificationCount

    fun setAppActive(active: Boolean) {
        if (active) hasEverBeenActive = true
        chat.setAppActive(active)
        kanban.onAppActiveChanged(active)
    }

    fun setStayConnectedServiceRunning(running: Boolean) = kanban.setStayConnectedServiceRunning(running)

    fun setNotificationsEnabled(enabled: Boolean) {
        chat.setNotificationsEnabled(enabled)
        if (!enabled) kanban.withdrawAllNotifications()
    }

    fun setNotificationSoundEnabled(enabled: Boolean) = chat.setNotificationSoundEnabled(enabled)

    fun setDockBadgeEnabled(enabled: Boolean) = chat.setDockBadgeEnabled(enabled)

    fun setReplyNotificationsEnabled(enabled: Boolean) = chat.setReplyNotificationsEnabled(enabled)

    fun setStayConnected(enabled: Boolean) = chat.setStayConnected(enabled)

    fun requestNotificationAuthorization() = chat.requestNotificationAuthorization()

    fun requestNotificationAuthorizationIfEnabled() = chat.requestNotificationAuthorizationIfEnabled()

    suspend fun notificationAuthorizationStatus(): NotificationAuthorizationStatus =
        chat.notificationAuthorizationStatus()

    fun openPromptBanner(banner: PromptBanner): Job = chat.openPromptBanner(banner)

    fun dismissPromptBanner() = chat.dismissPromptBanner()

    fun openSessionFromNotification(ref: SessionRef): Job = chat.openSessionFromNotification(ref)

    /**
     * Called when the app comes on screen: cancels any pending background grace timer and ALWAYS
     * runs `client.appForegrounded()` (a cheap 2 s liveness ping plus DHT resume when needed),
     * then reconciles every P2P gateway from authoritative core status.
     * - "Within grace" is decided strictly from elapsed real time (`clockMs() < p2pGraceDeadlineMs`),
     *   not from whether the coroutine job is still alive (which freezes during Android Doze).
     * - When within grace and not suspended, skips the `"Reconnecting…"` overlay so live sockets
     *   return with zero flicker and zero redial.
     */
    fun onForeground() {
        hasEverBeenActive = true
        val wasSuspended = desiredP2pSuspended
        val deadlineMs = p2pGraceDeadlineMs
        val withinGrace = !wasSuspended
            && deadlineMs > 0L
            && clockMs() < deadlineMs
            && p2pLifecycleJob?.isActive != true
        p2pGraceSeq++
        p2pGraceJob?.cancel()
        p2pGraceJob = null
        p2pGraceDeadlineMs = 0L

        // Update sequence and suspension target BEFORE `setAppActive(true)` so any synchronous
        // `appActive` collector invocation of `syncP2pLifecycle()` never supersedes this foreground.
        // Only keep `desiredP2pSuspended` true when the hub was actually suspended (`wasSuspended`).
        val keepP2pSuspended = wasSuspended && allP2pGatewaysPaused()
        val seq = ++p2pLifecycleSeq
        desiredP2pSuspended = keepP2pSuspended

        if (!withinGrace && (wasSuspended || deadlineMs > 0L)) {
            for (gateway in _gateways.value) {
                if (!gateway.isP2p || gateway.paused) continue
                when (val st = stateFor(gateway.id)) {
                    is ConnectionState.Connected -> {
                        setConnectionState(gateway.id, ConnectionState.Reconnecting(0, null))
                    }
                    is ConnectionState.Reconnecting -> {
                        setConnectionState(gateway.id, ConnectionState.Reconnecting(st.attempt, null))
                    }
                    else -> Unit
                }
            }
        }
        setAppActive(true)

        p2pLifecycleJob = scope.launch {
            val ran = p2pLifecycleMutex.withLock {
                if (seq != p2pLifecycleSeq || (!keepP2pSuspended && desiredP2pSuspended)) {
                    false
                } else {
                    client.appForegrounded()
                    true
                }
            }
            // Re-check sequence and suspension state after releasing the mutex so a newer
            // background/foreground transition cannot be clobbered by stale reconciliation.
            if (!ran || seq != p2pLifecycleSeq || (!keepP2pSuspended && desiredP2pSuspended)) return@launch
            val quietRedialIds = reconcileP2pFromCoreStatus()
            connectIdleGateways(retrying = quietRedialIds)
        }
    }

    /** Reconciles every idle P2P gateway from authoritative core `connectionStatus`, returning any
     *  gateways whose failure was masked while suspended and need a quiet app-side redial. */
    private fun reconcileP2pFromCoreStatus(): Set<String> {
        val quietRedialIds = mutableSetOf<String>()
        for (gateway in _gateways.value) {
            if (!gateway.isP2p || gateway.paused) continue
            if (connectJobs[gateway.id]?.isActive == true) continue
            when (val coreStatus = client.connectionStatus(gateway.id)) {
                is ConnectionStatus.Connected -> {
                    setConnectionState(gateway.id, ConnectionState.Connected)
                    chat.rail.onGatewayConnected(gateway.id)
                }
                is ConnectionStatus.Connecting -> {
                    setConnectionState(gateway.id, ConnectionState.Connecting)
                }
                is ConnectionStatus.Reconnecting -> {
                    // Core's reconnect_loop already owns recovery; do not start a duplicate connect().
                    setConnectionState(
                        gateway.id,
                        ConnectionState.Reconnecting(coreStatus.attempt.toInt(), coreStatus.message),
                        delayMs = coreStatus.delayMs.toLong(),
                    )
                }
                is ConnectionStatus.Disconnected -> {
                    // Never map core Disconnected to UI Connected.
                    setConnectionState(gateway.id, ConnectionState.Disconnected)
                }
                is ConnectionStatus.Failed -> {
                    if (stateFor(gateway.id) is ConnectionState.Reconnecting) {
                        quietRedialIds.add(gateway.id)
                    } else {
                        setConnectionState(gateway.id, ConnectionState.Failed(coreStatus.message))
                    }
                }
            }
        }
        return quietRedialIds
    }

    /** Called when the app leaves the screen; cache writes still waiting out their delay go now. */
    fun onBackground() {
        setAppActive(false)
        chat.flushChatCache()
        syncP2pLifecycle()
    }

    private fun commitP2pSuspended(wantSuspended: Boolean) {
        if (wantSuspended == desiredP2pSuspended) return
        val seq = ++p2pLifecycleSeq
        desiredP2pSuspended = wantSuspended
        p2pLifecycleJob = scope.launch {
            p2pLifecycleMutex.withLock {
                if (seq != p2pLifecycleSeq || desiredP2pSuspended != wantSuspended) {
                    return@withLock
                }
                try {
                    if (wantSuspended) {
                        client.p2pSuspend()
                        chat.rail.onP2pSuspended()
                    } else {
                        client.p2pResume()
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Throwable) {
                    // Best-effort lifecycle notification.
                }
            }
        }
    }

    private fun allP2pGatewaysPaused(): Boolean {
        val p2p = _gateways.value.filter { it.isP2p }
        return p2p.isNotEmpty() && p2p.all { it.paused } && _p2pRedeemState.value !is P2pRedeemState.InProgress
    }

    /**
     * Suspends the Bare Kit P2P worklet after [p2pBackgroundGraceMs] (~2 minutes) without the app
     * being active or holding real background work (active turns, waiting requests, open screens,
     * pairing, or stay-connected service). Returning within the grace cancels the timer cleanly.
     * Cold headless process starts ([initiallyActive] == false) suspend immediately.
     */
    private fun syncP2pLifecycle() {
        val summary = backgroundWork.value
        val hasOpenScreens = chat.screens.screens.value.isNotEmpty()
        val isPairingP2p = _p2pRedeemState.value is P2pRedeemState.InProgress
        val keepAlive = isAppActive || hasOpenScreens || summary.isActive || summary.keepsService || isPairingP2p
        if (keepAlive) {
            p2pGraceSeq++
            p2pGraceJob?.cancel()
            p2pGraceJob = null
            p2pGraceDeadlineMs = 0L
            if (desiredP2pSuspended && !allP2pGatewaysPaused()) {
                commitP2pSuspended(wantSuspended = false)
            }
            return
        }
        if (desiredP2pSuspended) return
        if (!hasEverBeenActive || p2pBackgroundGraceMs <= 0L) {
            p2pGraceSeq++
            p2pGraceJob?.cancel()
            p2pGraceJob = null
            p2pGraceDeadlineMs = 0L
            commitP2pSuspended(wantSuspended = true)
            return
        }
        if (p2pGraceJob?.isActive == true) return
        val graceSeq = ++p2pGraceSeq
        val deadlineMs = clockMs() + p2pBackgroundGraceMs
        p2pGraceDeadlineMs = deadlineMs
        p2pGraceJob = scope.launch {
            while (coroutineContext.isActive) {
                val remaining = deadlineMs - clockMs()
                if (remaining <= 0L) break
                delayMs(remaining)
            }
            if (graceSeq != p2pGraceSeq) return@launch
            p2pGraceJob = null
            p2pGraceDeadlineMs = 0L
            val stillKeepAlive = isAppActive
                || chat.screens.screens.value.isNotEmpty()
                || backgroundWork.value.isActive
                || backgroundWork.value.keepsService
                || _p2pRedeemState.value is P2pRedeemState.InProgress
            if (!stillKeepAlive && !desiredP2pSuspended) {
                commitP2pSuspended(wantSuspended = true)
            }
        }
    }

    private fun onConnectivityEvent(event: ConnectivityEvent) {
        _isOnline.value = event.online
        if (!event.online) {
            networkOfflineEpoch++
            networkChangeSeq++
            return
        }
        if (event is ConnectivityEvent.Changed) {
            onNetworkChanged(online = true)
        }
    }

    /**
     * Called when the system reports a network change: serialized with suspend/resume; core's
     * `network_changed()` only re-announces P2P DHT when Active (never wakes a suspended worklet).
     * When connectivity is online, also redials idle/failed gateways focused-first.
     */
    fun onNetworkChanged(online: Boolean = true) {
        _isOnline.value = online
        if (!online) {
            networkOfflineEpoch++
            networkChangeSeq++
            return
        }
        val offlineEpoch = networkOfflineEpoch
        val seq = ++networkChangeSeq
        scope.launch {
            p2pLifecycleMutex.withLock {
                if (seq != networkChangeSeq || offlineEpoch != networkOfflineEpoch || !_isOnline.value) {
                    return@withLock
                }
                val unpaused = _gateways.value.filterNot { it.paused }
                if (unpaused.isEmpty()) {
                    return@withLock
                }
                if (desiredP2pSuspended && unpaused.all { it.isP2p }) {
                    return@withLock
                }
                client.networkChanged()
            }
            if (seq != networkChangeSeq || offlineEpoch != networkOfflineEpoch || !_isOnline.value) {
                return@launch
            }
            connectIdleGateways()
        }
    }

    fun isGatewayPaused(gatewayId: String): Boolean =
        _gateways.value.any { it.id == gatewayId && it.paused }

    /** Orders unpaused saved gateways so the focused ([activeGateway]) dials first on startup and resume. */
    private fun gatewaysOrderedForConnect(): List<GatewayConfig> {
        val list = _gateways.value.filterNot { it.paused }
        val activeId = _activeGateway.value?.id ?: return list
        val active = list.firstOrNull { it.id == activeId } ?: return list
        return listOf(active) + list.filter { it.id != activeId }
    }

    /** Dials every idle gateway focused-first, with secondary gateways starting right behind it. */
    fun connectAll() {
        connectIdleGateways()
    }

    private fun connectIdleGateways(retrying: Set<String> = emptySet()) {
        if (!_isOnline.value) return
        for (gateway in gatewaysOrderedForConnect()) {
            if (gateway.isP2p && desiredP2pSuspended) continue
            if (gateway.isSignedOutPassword) continue
            val state = stateFor(gateway.id)
            val idle = connectJobs[gateway.id]?.isActive != true
            val shouldDial = idle && (
                state is ConnectionState.Disconnected
                    || state is ConnectionState.Failed
                    || (gateway.id in retrying && state is ConnectionState.Reconnecting)
            )
            if (shouldDial) {
                connect(gateway.id, interactive = false)
            }
        }
    }

    /**
     * (Re)connect one gateway. Calls per gateway are serialised so a slow older attempt never
     * replaces a newer socket. [interactive] must be true only for a connection explicitly started
     * from the UI the user is looking at: for an SSH gateway it allows [sshPrompts] dialogs (host
     * key, passphrase); a background redial (foreground/network-change/auto-connect) must pass
     * false, so it can only ever surface as [ConnectionState.Failed].
     */
    fun connect(gatewayId: String, interactive: Boolean = false, sshAnswers: SshAnswers = SshAnswers()): Job {
        if (isGatewayPaused(gatewayId)) return Job().apply { complete() }
        val previous = connectJobs[gatewayId]
        val job = scope.launch {
            previous?.join()
            performConnect(gatewayId, interactive, sshAnswers)
        }
        connectJobs[gatewayId] = job
        return job
    }

    private fun teardownGateway(gatewayId: String) {
        i18n.resetOnDisconnect(gatewayId)
        kanban.gatewayDisconnected(gatewayId)
        chat.pauseGatewayComposer(gatewayId)
        connectJobs.remove(gatewayId)?.cancel()
        _sshPrompts.update { it - gatewayId }
        setConnectionState(gatewayId, ConnectionState.Disconnected)
    }

    /**
     * Pause or resume connections to one gateway via the dedicated core setter (D1/D2/D5).
     * Toggles serialize in order; Resume is idempotent and wakes deferred P2P transport.
     */
    suspend fun setGatewayPaused(id: String, paused: Boolean): GatewayConfig = pauseToggleMutex.withLock {
        val wasPaused = isGatewayPaused(id)
        val updated = withContext(ioDispatcher) { client.setGatewayPaused(id, paused) }
        if (paused) {
            // Publish paused flag before suspending on `reloadGateways()` so no queued prompt event
            // slips through the notification gate during IO suspend.
            _gateways.update { list -> list.map { if (it.id == id) updated else it } }
            teardownGateway(id)
            chat.withdrawNotifications(id)
        }
        reloadGateways()
        if (paused) chat.withdrawNotifications(id)
        syncP2pLifecycle()
        if (!paused && wasPaused) {
            val state = stateFor(id)
            val liveOrDialing = connectJobs[id]?.isActive == true
                || state is ConnectionState.Connected
                || state is ConnectionState.Connecting
                || state is ConnectionState.Reconnecting
            if (!liveOrDialing && _gateways.value.none { it.id == id && it.isSignedOutPassword }) {
                connect(id, interactive = true)
            }
        }
        updated
    }

    fun launchSetGatewayPaused(id: String, paused: Boolean): Job = scope.launch {
        try {
            setGatewayPaused(id, paused)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            _lastError.value = formatUserError(e)
        }
    }

    fun disconnect(gatewayId: String) {
        teardownGateway(gatewayId)
        client.disconnect(gatewayId)
    }

    /** Dismiss a pending SSH dialog without retrying; leaves the gateway disconnected. */
    fun cancelSshPrompt(gatewayId: String) {
        disconnect(gatewayId)
    }

    /** Accept, forget, or supply a passphrase for a pending SSH prompt, then retry at once. */
    fun answerSshPrompt(gatewayId: String, answers: SshAnswers) {
        connect(gatewayId, interactive = true, sshAnswers = answers)
    }

    /** "Forget and reconnect" for [SshPrompt.HostKeyChanged]: there is no accept path for it. */
    suspend fun forgetSshHostKeyAndReconnect(gatewayId: String) {
        val gateway = _gateways.value.firstOrNull { it.id == gatewayId } ?: return
        val host = gateway.sshHost?.takeIf { it.isNotBlank() } ?: return
        val port = gateway.sshPort ?: 22u
        withContext(ioDispatcher) {
            client.forgetSshHostKey(host, port)
        }
        connect(gatewayId, interactive = true)
    }

    /** Generate an Ed25519 key in the platform secret store; its id goes into `sshKeyId`. */
    suspend fun generateSshKey(): SshKey = withContext(ioDispatcher) { client.generateSshKey() }

    /** Validate and store an imported OpenSSH/PEM/PKCS#8 private key; its id goes into `sshKeyId`. */
    suspend fun importSshKey(data: ByteArray, passphrase: String?): SshKey =
        withContext(ioDispatcher) { client.importSshKey(data, passphrase) }

    /** Remove a stored private key and any saved passphrase for it. */
    suspend fun deleteSshKey(keyId: String) = withContext(ioDispatcher) { client.deleteSshKey(keyId) }

    /** Every SSH host key this device has trusted (across all gateways), for a Forget list. */
    suspend fun listSshHostKeys(): List<SshHostKey> = withContext(ioDispatcher) { client.listSshHostKeys() }

    /** Forget a trusted host key outright (not tied to a pending prompt). */
    suspend fun forgetSshHostKey(host: String, port: UShort) =
        withContext(ioDispatcher) { client.forgetSshHostKey(host, port) }

    suspend fun addGateway(config: GatewayConfig) {
        withContext(ioDispatcher) {
            manager.addGateway(config)
        }
        reloadGateways()
        if (!config.paused) {
            connect(config.id, interactive = true)
        }
    }

    suspend fun updateGateway(config: GatewayConfig) {
        val before = _gateways.value.firstOrNull { it.id == config.id }
        withContext(ioDispatcher) {
            manager.updateGateway(config)
        }
        reloadGateways()
        val after = _gateways.value.firstOrNull { it.id == config.id }
        val credentialsEdited = !config.authToken.isNullOrBlank()
        if (after != null && (credentialsEdited || before == null || !sameGatewayConnection(before, after))) {
            // Another address or identity may be another server: its chats are not these.
            chat.forgetCachedGateway(config.id)
            disconnect(config.id)
            if (!after.paused && !after.isSignedOutPassword) {
                connect(config.id, interactive = true)
            }
        }
    }

    /** Sign in to a password Direct gateway (D9); on failure nothing is saved or cleared. */
    suspend fun signInGateway(config: GatewayConfig, username: String, password: String): GatewayConfig {
        val before = _gateways.value.firstOrNull { it.id == config.id }
        val saved = gatewaySignerIn(config, username, password)
        reloadGateways()
        val sameIdentity = before != null && before.credentialKind == saved.credentialKind &&
            before.authUsername == saved.authUsername && samePasswordTarget(before, saved.endpoint, saved.pinnedCaPem)
        if (before != null && !sameIdentity) chat.forgetCachedGateway(saved.id)
        disconnect(saved.id)
        if (!saved.paused) connect(saved.id, interactive = true)
        return saved
    }

    /** Local sign-out: disconnects, deletes the stored session, keeps config; no auto-redial (D11). */
    suspend fun signOutGateway(id: String) {
        gatewaySignerOut(id)
        teardownGateway(id)
        reloadGateways()
    }

    suspend fun clearGatewayToken(id: String) {
        withContext(ioDispatcher) {
            manager.clearGatewayToken(id)
        }
        reloadGateways()
        chat.forgetCachedGateway(id)
        disconnect(id)
        if (!isGatewayPaused(id)) {
            connect(id, interactive = true)
        }
    }

    /** Settings ▸ Clear cached chats: deletes every chat list and chat kept on this device; the bytes freed. */
    suspend fun clearChatCache(): Long = withContext(mainDispatcher) { chat.clearChatCache() }

    /** The bytes the chat cache takes on this device. */
    suspend fun chatCacheSize(): Long = chat.chatCacheSize()

    /** Settings ▸ Clear downloaded files: deletes every downloaded message file; the bytes freed. */
    suspend fun clearDownloadedFiles(): Long = withContext(mainDispatcher) { chat.clearDownloadedFiles() }

    /** The bytes the downloaded message files take on this device. */
    suspend fun downloadedFilesSize(): Long = chat.downloadedFilesSize()

    suspend fun removeGateway(id: String) {
        try {
            withContext(ioDispatcher) {
                manager.removeGateway(id)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // Core keeps the gateway registered if secret-store cleanup fails (Storage error);
            // refresh the list so the gateway stays visible and the user can retry.
            reloadGateways()
            throw e
        }
        // Drop from `_gateways` immediately so in-flight coroutines (e.g. group sends or room
        // reads resuming while `groupForgetGateway` suspends) observe removal right away.
        _gateways.update { it.filterNot { g -> g.id == id } }
        disconnect(id)
        kanban.gatewayRemoved(id)
        chat.removeGateway(id)
        (client as? HermesClient)?.let { real ->
            withContext(ioDispatcher) {
                groupForgetGateway(real, id)
            }
        }
        _connections.update { it - id }
        _connectionTimings.update { it - id }
        _needsLocalNetworkPermission.update { it - id }
        _sshPrompts.update { it - id }
        clearError()
        reloadGateways()
    }

    suspend fun endpointMayNeedLocalNetwork(endpoint: String): Boolean =
        tech.route.angelos.android.model.endpointMayNeedLocalNetwork(
            endpoint = endpoint,
            ioDispatcher = ioDispatcher,
            resolver = hostResolver,
        )

    /**
     * Checks whether [gateway] may require Android's local-network permission: never for P2P
     * gateways, against `sshHost` (with IPv6 bracketing) for SSH gateways, and against `endpoint`
     * for Direct gateways.
     */
    suspend fun gatewayMayNeedLocalNetwork(gateway: GatewayConfig): Boolean = when {
        gateway.isP2p -> false
        gateway.isSsh -> sshHostLocalNetworkUrl(gateway.sshHost)?.let { endpointMayNeedLocalNetwork(it) } ?: false
        else -> endpointMayNeedLocalNetwork(gateway.endpoint)
    }

    fun clearLocalNetworkPermissionNeeded(gatewayId: String? = null) {
        _needsLocalNetworkPermission.update { current ->
            if (gatewayId == null) emptySet() else current - gatewayId
        }
    }

    /** Apply a tab request after the gateway registry and saved layout are available. */
    suspend fun selectChatListTab(tab: ChatListTab) {
        initialChatLayoutLoaded.await()
        chat.selectListTab(tab).join()
    }

    fun selectGateway(id: String) {
        if (gatewaySelectionPending.value) return
        if (id == _activeGateway.value?.id) {
            chat.setShowAllGateways(false)
            return
        }
        scope.launch { selectGatewayAndWait(id) }
    }

    internal suspend fun selectGatewayAndWait(id: String): Boolean {
        while (gatewaySelectionPending.value) gatewaySelectionPending.first { !it }
        if (id == _activeGateway.value?.id) {
            chat.setShowAllGateways(false)
            return true
        }
        _gatewaySelectionPending.value = true
        chat.selected.value?.let(chat::pauseComposerWork)
        return try {
            withContext(ioDispatcher) { manager.setActiveGateway(id) }
            reloadGateways(scopeToActive = true)
            if (!isGatewayPaused(id) && _gateways.value.none { it.id == id && it.isSignedOutPassword }) {
                when (stateFor(id)) {
                    is ConnectionState.Disconnected, is ConnectionState.Failed -> connect(id, interactive = true)
                    else -> Unit
                }
            }
            _activeGateway.value?.id == id
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            _lastError.value = e.message ?: e.toString()
            false
        } finally {
            _gatewaySelectionPending.value = false
        }
    }

    /** Route a tap (notification, Chats section, or Needs-you list) to an exact task after gateway & tab settle (D9, M3). */
    suspend fun openKanbanTask(gatewayId: String, board: String, taskId: String) {
        initialChatLayoutLoaded.await()
        fun unavailable() { chat.postNotice(KANBAN_TASK_UNAVAILABLE) }
        fun rejected() = _gateways.value.firstOrNull { it.id == gatewayId }?.paused != false
        if (rejected()) return unavailable()
        if (stateFor(gatewayId) != ConnectionState.Connected) {
            if (!_isOnline.value) return unavailable()
            withTimeoutOrNull(KANBAN_TAP_WAIT_MS) {
                combine(connections, gateways) { c, g -> c[gatewayId] to g.firstOrNull { it.id == gatewayId } }
                    .first { (st, gw) -> gw == null || gw.paused || st == ConnectionState.Connected || st is ConnectionState.Failed }
            }
        }
        if (rejected() || stateFor(gatewayId) != ConnectionState.Connected || !chat.hasRestAccess(gatewayId)) return unavailable()
        if (kanban.state(gatewayId).availability == KanbanAvailability.Unknown) {
            withTimeoutOrNull(KANBAN_TAP_WAIT_MS) {
                if (kanban.state(gatewayId).error != null) kanban.probe(gatewayId)
                else combine(kanban.gateways, connections) { s, c -> s[gatewayId]?.availability to c[gatewayId] }
                    .first { (a, st) -> (a != null && a != KanbanAvailability.Unknown) || st != ConnectionState.Connected }
            }
        }
        if (kanban.state(gatewayId).availability != KanbanAvailability.Available) return unavailable()
        val slug = board.trim().lowercase()
        if (slug.isNotEmpty() && kanban.state(gatewayId).boards.none { it.slug == slug }) {
            withTimeoutOrNull(KANBAN_TAP_WAIT_MS) { kanban.probe(gatewayId) }
            if (kanban.state(gatewayId).boards.none { it.slug == slug }) return unavailable()
        }
        chat.showRecent().join()
        if (!selectGatewayAndWait(gatewayId)) return unavailable()
        chat.selectListTab(ChatListTab.Kanban).join()
        kanban.openTask(gatewayId, board, taskId).join()
    }

    fun launchOpenKanbanTask(gatewayId: String, board: String, taskId: String): Job =
        scope.launch { openKanbanTask(gatewayId, board, taskId) }

    /** Offline validation and preview of a `hermes-p2p-v1:` invite code (Appendix A). */
    fun parseP2pInviteCode(code: String): P2pInvitePreview = parseP2pInvite(code)

    /** Offline validation and preview of a `hermes-p2p://pair?code=...` link or raw `hermes-p2p-v1:` code (D1/D2). */
    fun parseP2pPairingInput(input: String): P2pPairingInput =
        tech.route.angelos.android.core.parseP2pPairingInput(input)

    /** Offline validation of a strict `hermes-p2p://pair?code=...` pairing link (D1/D2). */
    fun parseP2pPairLink(link: String): P2pPairingInput =
        tech.route.angelos.android.core.parseP2pPairLink(link)

    /** Reset any finished redemption state when reopening or dismissing the P2P add dialog. */
    fun clearP2pRedeemState() {
        if (p2pRedeemJob?.isActive != true) {
            p2pRedeemAttemptId++
            _p2pRedeemState.value = P2pRedeemState.Idle
        }
    }

    /**
     * Launch P2P invite redemption in [AppModel]'s application-scoped coroutine [scope] so
     * Compose dialog dismissal or Activity recreation cannot cancel an in-flight pairing (Item E).
     * UI observes [p2pRedeemState].
     */
    fun startP2pRedeem(
        inviteCode: String,
        gatewayName: String?,
        operatorName: String,
        makeActive: Boolean,
        timeoutMs: ULong = 45_000uL,
    ): Job = startP2pRedeemInternal { onStage ->
        redeemP2pInvite(
            inviteCode = inviteCode,
            gatewayName = gatewayName,
            operatorName = operatorName,
            makeActive = makeActive,
            timeoutMs = timeoutMs,
            onStage = onStage,
        )
    }

    /**
     * Launch P2P invite redemption using an opaque [P2pInviteSecret] so the bearer invite string
     * never needs to be revealed into app code, logs, or UI state (D2/D3/Item E).
     */
    fun startP2pRedeem(
        secret: P2pInviteSecret,
        gatewayName: String?,
        operatorName: String,
        makeActive: Boolean,
        timeoutMs: ULong = 45_000uL,
    ): Job = startP2pRedeemInternal { onStage ->
        redeemP2pInviteSecret(
            secret = secret,
            gatewayName = gatewayName,
            operatorName = operatorName,
            makeActive = makeActive,
            timeoutMs = timeoutMs,
            onStage = onStage,
        )
    }

    private fun startP2pRedeemInternal(
        perform: suspend ((P2pRedeemStage) -> Unit) -> P2pRedeemOutcome,
    ): Job {
        p2pRedeemJob?.takeIf { it.isActive }?.let { return it }
        val attemptId = ++p2pRedeemAttemptId
        _p2pRedeemState.value = P2pRedeemState.InProgress(P2pRedeemStage.CREATING_IDENTITY)
        syncP2pLifecycle()
        val job = scope.launch {
            try {
                val outcome = perform { stage ->
                    if (attemptId == p2pRedeemAttemptId && _p2pRedeemState.value is P2pRedeemState.InProgress) {
                        _p2pRedeemState.value = P2pRedeemState.InProgress(stage)
                    }
                }
                if (attemptId == p2pRedeemAttemptId) {
                    _p2pRedeemState.value = when (outcome) {
                        is P2pRedeemOutcome.Paired -> P2pRedeemState.Paired(outcome.gateway)
                        is P2pRedeemOutcome.Pending -> P2pRedeemState.Pending(outcome.gateway, outcome.message)
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                if (attemptId == p2pRedeemAttemptId) {
                    _p2pRedeemState.value = P2pRedeemState.Failed(formatUserError(e))
                }
            }
        }
        p2pRedeemJob = job
        return job
    }

    /**
     * Pairs this device with a Hermes P2P server using a single-use invite code, persists the
     * resulting gateway (or pending gateway on ambiguous reply), reloads the gateway list, and
     * starts connecting immediately. Stage callbacks are dispatched on [scope] (`mainDispatcher`).
     */
    suspend fun redeemP2pInvite(
        inviteCode: String,
        gatewayName: String?,
        operatorName: String,
        makeActive: Boolean,
        timeoutMs: ULong = 45_000uL,
        onStage: (P2pRedeemStage) -> Unit = {},
    ): P2pRedeemOutcome = performP2pRedeem(operatorName, onStage) { cleanOperator, listener ->
        client.redeemP2pInvite(
            inviteCode = inviteCode,
            gatewayName = gatewayName?.trim()?.ifEmpty { null },
            operatorName = cleanOperator,
            makeActive = makeActive,
            timeoutMs = timeoutMs,
            listener = listener,
        )
    }

    /**
     * Pairs this device using an opaque [P2pInviteSecret] returned by [parseP2pPairingInput] or
     * [parseP2pPairLink] without revealing the bearer string.
     */
    suspend fun redeemP2pInviteSecret(
        secret: P2pInviteSecret,
        gatewayName: String?,
        operatorName: String,
        makeActive: Boolean,
        timeoutMs: ULong = 45_000uL,
        onStage: (P2pRedeemStage) -> Unit = {},
    ): P2pRedeemOutcome = performP2pRedeem(operatorName, onStage) { cleanOperator, listener ->
        client.redeemP2pInviteSecret(
            secret = secret,
            gatewayName = gatewayName?.trim()?.ifEmpty { null },
            operatorName = cleanOperator,
            makeActive = makeActive,
            timeoutMs = timeoutMs,
            listener = listener,
        )
    }

    private suspend fun performP2pRedeem(
        operatorName: String,
        onStage: (P2pRedeemStage) -> Unit,
        redeemCall: suspend (String, P2pRedeemListener) -> P2pRedeemOutcome,
    ): P2pRedeemOutcome {
        val cleanOperator = operatorName.trim()
        if (cleanOperator.isEmpty()) {
            throw HermesException.InvalidConfig("Enter an operator name.")
        }
        val listener = object : P2pRedeemListener {
            override fun onStage(stage: P2pRedeemStage) {
                scope.launch { onStage(stage) }
            }
        }
        val outcome = try {
            redeemCall(cleanOperator, listener)
        } finally {
            // Always refresh gateways (even on failure, a pending record may have been saved or cleaned up),
            // never turn an already-succeeded Paired/Pending outcome into Failed on a transient reload error,
            // and never swallow CancellationException (Item 9).
            try {
                reloadGateways()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Throwable) {
                // Keep Paired/Pending outcome intact.
            }
        }
        val saved = when (outcome) {
            is P2pRedeemOutcome.Paired -> outcome.gateway
            is P2pRedeemOutcome.Pending -> outcome.gateway
        }
        if (!saved.paused) {
            connect(saved.id, interactive = true)
        }
        return outcome
    }

    suspend fun testGateway(
        config: GatewayConfig,
        timeoutMs: ULong = if (config.isP2p) 30_000uL else 10_000uL,
    ): Long {
        if (config.paused || (config.id.isNotEmpty() && isGatewayPaused(config.id))) {
            throw HermesException.Unavailable("Gateway is paused.")
        }
        return if (config.isP2p) {
            client.probeP2pGateway(config.id, timeoutMs).toLong()
        } else {
            gatewayProber(manager, config, timeoutMs)
        }
    }

    suspend fun testPasswordGateway(config: GatewayConfig, username: String, password: String, timeoutMs: ULong = 15_000uL): Long {
        if (config.paused || (config.id.isNotEmpty() && isGatewayPaused(config.id))) throw HermesException.Unavailable("Gateway is paused.")
        return passwordProber(config, username, password, timeoutMs)
    }

    /** Fetch a sanitized plain-text P2P diagnostics report for clipboard copy. */
    suspend fun p2pDiagnosticsReport(gatewayId: String): String =
        client.p2pDiagnosticsReport(gatewayId)

    /** Fetch a sanitized plain-text P2P debug log covering all gateways for sharing/export. */
    suspend fun p2pDebugLogExport(appVersion: String): String =
        client.p2pDebugLogExport(appVersion)

    suspend fun reloadGateways(scopeToActive: Boolean = false) {
        val list = withContext(ioDispatcher) {
            gatewayListReader()
        }
        _gateways.value = list
        _gatewaysLoaded.value = true
        val nextActive = list.firstOrNull { it.isActive }
        if (nextActive?.id != _activeGateway.value?.id) chat.selected.value?.let(chat::pauseComposerWork)
        _activeGateway.value = nextActive
        if (scopeToActive) chat.updateShowAllGateways(false)
        chat.refreshSearchScope()
        chat.syncBackgroundWork()
    }

    private fun isP2pSuspendedError(error: Throwable): Boolean =
        error is HermesException.P2p && error.kind == P2pDialErrorKind.SUSPENDED

    private suspend fun performConnect(gatewayId: String, interactive: Boolean, sshAnswers: SshAnswers) {
        val gateway = _gateways.value.firstOrNull { it.id == gatewayId } ?: return
        if (gateway.paused) return
        if (gateway.isSsh) {
            attemptSshConnect(gateway, sshAnswers, interactive)
            return
        }
        // Redundant automatic dial while already connected: leave working connection untouched.
        if (!interactive && stateFor(gatewayId) is ConnectionState.Connected) {
            return
        }
        _needsLocalNetworkPermission.update { it - gatewayId }
        val mayNeedLocal = if (gateway.isP2p) false else endpointMayNeedLocalNetwork(gateway.endpoint)
        if (mayNeedLocal) {
            localNetworkCandidateGateways.add(gatewayId)
        } else {
            localNetworkCandidateGateways.remove(gatewayId)
        }
        if (!interactive && gateway.isP2p && stateFor(gatewayId) is ConnectionState.Reconnecting) {
            // Keep quiet "Reconnecting…" instead of flickering back to "Connecting…".
        } else {
            setConnectionState(gatewayId, ConnectionState.Connecting)
        }
        try {
            client.connect(gatewayId)
            if (coroutineContext.isActive) {
                _needsLocalNetworkPermission.update { it - gatewayId }
                setConnectionState(gatewayId, ConnectionState.Connected)
                if (gateway.p2pPending || gateway.tokenUnreadableReason != null) {
                    try {
                        reloadGateways()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Throwable) {
                        // Do not mark a newly Connected gateway as Failed if a follow-up reload throws (Item 9).
                    }
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            if (!coroutineContext.isActive) return
            // Never overwrite a working connection on an automatic/background dial.
            if (!interactive && stateFor(gatewayId) is ConnectionState.Connected) {
                return
            }
            // Never flip inline status to red Failed when P2P was suspended in background.
            if (gateway.isP2p && (desiredP2pSuspended || isP2pSuspendedError(e))) {
                setConnectionState(gatewayId, ConnectionState.Reconnecting(0, null))
                return
            }
            val msg = formatUserError(e)
            flagLocalNetworkPermissionIfNeeded(gatewayId, msg)
            setConnectionState(gatewayId, ConnectionState.Failed(msg))
            if (gateway.isPassword) try { reloadGateways() } catch (ce: CancellationException) { throw ce } catch (_: Throwable) {}
        }
    }

    /**
     * One `connect_ssh` attempt. A non-[SshConnectOutcome.Connected] outcome only opens an
     * [sshPrompts] dialog when [interactive]; otherwise it is reported as a plain
     * [ConnectionState.Failed] with no dialog, matching the core's own background-redial wording
     * (`resolve_ssh`'s "Reconnect to …" messages) so a backgrounded reconnect never prompts.
     */
    private suspend fun attemptSshConnect(gateway: GatewayConfig, answers: SshAnswers, interactive: Boolean) {
        val gatewayId = gateway.id
        if (interactive) _sshPrompts.update { it - gatewayId }
        _needsLocalNetworkPermission.update { it - gatewayId }
        // Wrap a bare IPv6 address for the URI-based host classifier.
        val mayNeedLocal = sshHostLocalNetworkUrl(gateway.sshHost)?.let { endpointMayNeedLocalNetwork(it) } ?: false
        if (mayNeedLocal) {
            localNetworkCandidateGateways.add(gatewayId)
        } else {
            localNetworkCandidateGateways.remove(gatewayId)
        }
        setConnectionState(gatewayId, ConnectionState.Connecting)
        try {
            val outcome = client.connectSsh(gatewayId, answers)
            if (!coroutineContext.isActive) return
            _needsLocalNetworkPermission.update { it - gatewayId }
            when (outcome) {
                is SshConnectOutcome.Connected -> {
                    _sshPrompts.update { it - gatewayId }
                    setConnectionState(gatewayId, ConnectionState.Connected)
                    if (gateway.tokenUnreadableReason != null) {
                        try { reloadGateways() } catch (e: CancellationException) { throw e } catch (_: Throwable) {}
                    }
                }
                is SshConnectOutcome.HostKeyUnknown -> if (interactive) {
                    _sshPrompts.update {
                        it + (gatewayId to SshPrompt.HostKeyUnknown(outcome.algorithm, outcome.fingerprintSha256))
                    }
                } else {
                    setConnectionState(
                        gatewayId,
                        ConnectionState.Failed("The SSH host key needs explicit verification. Reconnect to review it."),
                    )
                }
                is SshConnectOutcome.HostKeyChanged -> if (interactive) {
                    _sshPrompts.update {
                        it + (gatewayId to SshPrompt.HostKeyChanged(outcome.algorithm, outcome.fingerprintSha256))
                    }
                } else {
                    setConnectionState(
                        gatewayId,
                        ConnectionState.Failed("The SSH host key changed. Reconnect to review it."),
                    )
                }
                is SshConnectOutcome.PassphraseRequired -> if (interactive) {
                    _sshPrompts.update { it + (gatewayId to SshPrompt.PassphraseRequired(outcome.keyId, incorrect = false)) }
                } else {
                    setConnectionState(
                        gatewayId,
                        ConnectionState.Failed("The SSH key needs its passphrase. Reconnect to unlock it."),
                    )
                }
                is SshConnectOutcome.PassphraseIncorrect -> if (interactive) {
                    _sshPrompts.update { it + (gatewayId to SshPrompt.PassphraseRequired(outcome.keyId, incorrect = true)) }
                } else {
                    setConnectionState(
                        gatewayId,
                        ConnectionState.Failed("The SSH key's passphrase was incorrect. Reconnect to unlock it."),
                    )
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            if (coroutineContext.isActive) {
                val msg = e.message ?: e.toString()
                flagLocalNetworkPermissionIfNeeded(gatewayId, msg)
                _sshPrompts.update { it - gatewayId }
                setConnectionState(gatewayId, ConnectionState.Failed(msg))
            }
        }
    }

    private fun flagLocalNetworkPermissionIfNeeded(gatewayId: String, message: String) {
        if (_gateways.value.any { it.id == gatewayId && it.isP2p }) return
        val mayNeedLocal = gatewayId in localNetworkCandidateGateways
        val isSsh = _gateways.value.any { it.id == gatewayId && it.isSsh }
        val shouldFlag = if (isSsh) {
            mayNeedLocal && isSshTcpConnectTimeoutError(message)
        } else {
            isLocalNetworkPermissionError(message) || (mayNeedLocal && isConnectionTimeoutError(message))
        }
        if (shouldFlag) {
            _needsLocalNetworkPermission.update { it + gatewayId }
        }
    }

    internal fun apply(event: BridgeEvent) {
        when (event) {
            is BridgeEvent.Connection -> {
                if (isGatewayPaused(event.gatewayId)) {
                    if (event.status is ConnectionStatus.Disconnected) {
                        setConnectionState(event.gatewayId, ConnectionState.Disconnected)
                    }
                    return
                }
                val previous = stateFor(event.gatewayId)
                var delayMs: Long? = null
                val next = when (val s = event.status) {
                    is ConnectionStatus.Disconnected -> {
                        if (previous is ConnectionState.Connected) ConnectionState.Disconnected else previous
                    }
                    is ConnectionStatus.Connecting -> ConnectionState.Connecting
                    is ConnectionStatus.Connected -> {
                        _needsLocalNetworkPermission.update { it - event.gatewayId }
                        if (_gateways.value.any { it.id == event.gatewayId && (it.p2pPending || it.tokenUnreadableReason != null) }) {
                            scope.launch { runCatching { reloadGateways() } }
                        }
                        ConnectionState.Connected
                    }
                    is ConnectionStatus.Reconnecting -> {
                        flagLocalNetworkPermissionIfNeeded(event.gatewayId, s.message)
                        delayMs = s.delayMs.toLong()
                        ConnectionState.Reconnecting(s.attempt.toInt(), s.message)
                    }
                    is ConnectionStatus.Failed -> {
                        if (_gateways.value.any { it.id == event.gatewayId && it.isP2p } && desiredP2pSuspended) {
                            setConnectionState(event.gatewayId, ConnectionState.Reconnecting(0, null))
                            return
                        }
                        flagLocalNetworkPermissionIfNeeded(event.gatewayId, s.message)
                        if (_gateways.value.any { it.id == event.gatewayId && it.isPassword }) scope.launch { runCatching { reloadGateways() } }
                        ConnectionState.Failed(s.message)
                    }
                }
                setConnectionState(event.gatewayId, next, delayMs = delayMs)
            }
            is BridgeEvent.Session -> chat.onSessionEvent(event.ref, event.event)
            is BridgeEvent.Gateway -> chat.onGatewayEvent(event.gatewayId, event.type, event.payloadJson)
        }
    }

    override fun close() {
        i18n.resetOnDisconnect()
        kanban.close()
        chat.screens.closeAll()
        chat.groups.closeRoom()
        chat.clearNotificationsOnShutdown()
        chat.sessions.value.values.forEach { session ->
            // Local draft files remain owned by the persisted record until send, discard or expiry.
            if (session.isLocalDraft) chat.pauseComposerWork(session) else chat.discardComposerFiles(session)
        }
        client.clearListener()
        client.disconnectAll()
        runCatching { client.shutdownP2p() }
        bridge.close()
        scope.cancel()
    }
}
