package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ReconnectUxModelTest {
    @get:Rule
    val temp = TemporaryFolder()

    @Test
    fun onNetworkChangedRedialsFailedAndDisconnectedGatewaysFocusedFirst() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("redial")
                val manager = MultiGatewayManager(dir.absolutePath)
                val core = HermesClient(manager)
                val dialOrder = CopyOnWriteArrayList<String>()
                var failNextDial = true
                lateinit var gwListener: GatewayListener
                val fake = object : HermesClientInterface by core {
                    override fun setListener(listener: GatewayListener) {
                        gwListener = listener
                    }

                    override suspend fun connect(gatewayId: String) {
                        dialOrder += gatewayId
                        if (failNextDial) {
                            throw HermesException.Connection("unreachable")
                        }
                        gwListener.onConnectionState(gatewayId, ConnectionStatus.Connected)
                    }

                    override suspend fun networkChanged() = Unit
                    override suspend fun appForegrounded() = Unit
                    override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = emptyList()
                    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = emptyList()
                    override fun hasRestAccess(gatewayId: String): Boolean = false
                }
                manager.addGateway(gateway("g-secondary", active = false))
                manager.addGateway(gateway("g-focused", active = true))

                val networkFlow = MutableSharedFlow<Unit>(extraBufferCapacity = 4)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    connectivity = object : Connectivity {
                        override val networkChanges = networkFlow
                    },
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    withTimeout(3_000) {
                        while (model.stateFor("g-focused") !is ConnectionState.Failed ||
                            model.stateFor("g-secondary") !is ConnectionState.Failed
                        ) {
                            delay(10)
                        }
                    }
                    dialOrder.clear()
                    failNextDial = false
                    networkFlow.emit(Unit)

                    withTimeout(3_000) {
                        while (model.stateFor("g-focused") != ConnectionState.Connected ||
                            model.stateFor("g-secondary") != ConnectionState.Connected
                        ) {
                            delay(10)
                        }
                    }
                    assertEquals(listOf("g-focused", "g-secondary"), dialOrder.toList())
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun midSendNotConnectedRollsBackAndConnectionDropShowsDeliveryUnconfirmed() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("send-ambiguity")
                val manager = MultiGatewayManager(dir.absolutePath)
                val core = HermesClient(manager)
                var submitError: Throwable? = null
                lateinit var gwListener: GatewayListener
                val fake = object : HermesClientInterface by core {
                    override fun setListener(listener: GatewayListener) {
                        gwListener = listener
                    }

                    override suspend fun connect(gatewayId: String) {
                        gwListener.onConnectionState(gatewayId, ConnectionStatus.Connected)
                    }

                    override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> =
                        listOf(ProfileSummary("default", null, true, null, null))

                    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
                        listOf(
                            ProfileSessions(
                                ProfileSummary("default", null, true, null, null),
                                listOf(SessionSummary("s1", "default", "Chat", 100u, 100u, 0u, false, null, null, "gui")),
                                null,
                            ),
                        )

                    override suspend fun resumeSession(
                        gatewayId: String,
                        sessionId: String,
                        profile: String?,
                        includeMessages: Boolean,
                    ): SessionSnapshot = SessionSnapshot(
                        sessionId = sessionId,
                        storedSessionId = sessionId,
                        profile = profile ?: "default",
                        running = false,
                        revision = 1,
                        executionGeneration = 1,
                        messageCount = 0u,
                        messages = emptyList<TranscriptMessage>(),
                        pending = emptyList(),
                        info = SessionInfoUpdate(null, null, null, null, null, null, null, false, "Chat", null, null, null),
                    )

                    override suspend fun setSessionUnread(
                        gatewayId: String,
                        sessionId: String,
                        profile: String?,
                        unread: Boolean,
                    ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)

                    override suspend fun submitPrompt(
                        gatewayId: String,
                        sessionId: String,
                        profile: String?,
                        text: String,
                        attachments: List<tech.route.angelos.android.core.PromptAttachment>,
                    ): SubmitReceipt {
                        throw submitError!!
                    }

                    override fun hasRestAccess(gatewayId: String): Boolean = true
                }
                manager.addGateway(gateway("g1", active = true))
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    withTimeout(3_000) {
                        while (model.stateFor("g1") != ConnectionState.Connected) delay(10)
                    }
                    model.chat.openSession("g1", "s1", "default", "Chat").join()
                    val session = model.chat.sessions.value.getValue(SessionRef("g1", "s1"))

                    // 1. NotConnected failure rolls back the optimistic user row and preserves draft.
                    session.editDraft("unsent prompt")
                    submitError = HermesException.NotConnected()
                    model.chat.submitPrompt(session, "unsent prompt", clearDraft = "unsent prompt")
                    val afterNotConnected = session.transcript.value
                    assertTrue(
                        "NotConnected must roll back optimistic user message",
                        afterNotConnected.entries.none { it is ChatMessage && it.text == "unsent prompt" },
                    )
                    assertEquals("unsent prompt", session.draft.value)

                    // 2. Post-wire Connection drop keeps the optimistic row, preserves draft, and shows Delivery unconfirmed.
                    session.editDraft("maybe sent prompt")
                    submitError = HermesException.Connection("broken pipe")
                    model.chat.submitPrompt(session, "maybe sent prompt", clearDraft = "maybe sent prompt")
                    val afterDrop = session.transcript.value
                    assertTrue(
                        "Ambiguous drop keeps optimistic user message",
                        afterDrop.entries.any { it is ChatMessage && it.text == "maybe sent prompt" },
                    )
                    assertEquals("maybe sent prompt", session.draft.value)
                    val notices = afterDrop.entries.filterIsInstance<Notice>().map { it.text }
                    assertTrue(
                        "Expected Delivery unconfirmed notice, got $notices",
                        notices.any { it.contains("Delivery unconfirmed") && !it.contains("broken pipe") },
                    )
                    assertFalse(notices.any { it.contains("broken pipe") })
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun connectionDisplayDebouncesQuietAndEscalatesWithDelayAndHandlesOffline() {
        assertEquals(
            ConnectionBanner.Hidden,
            ConnectionDisplay.resolve(ConnectionState.Connected, isOnline = true, elapsedMs = 10_000L),
        )
        assertEquals(
            ConnectionBanner.Hidden,
            ConnectionDisplay.resolve(ConnectionState.Connecting, isOnline = true, elapsedMs = 0L),
        )
        assertEquals(
            ConnectionBanner.Hidden,
            ConnectionDisplay.resolve(ConnectionState.Reconnecting(0, "blip"), isOnline = true, elapsedMs = 1_499L),
        )
        assertEquals(
            ConnectionBanner.Quiet(isConnecting = true),
            ConnectionDisplay.resolve(ConnectionState.Connecting, isOnline = true, elapsedMs = 1_500L),
        )
        assertEquals(
            ConnectionBanner.Quiet(isConnecting = false),
            ConnectionDisplay.resolve(ConnectionState.Reconnecting(1, "blip"), isOnline = true, elapsedMs = 4_999L),
        )
        assertEquals(
            ConnectionBanner.Escalated(
                isConnecting = false,
                attempt = 1,
                reason = "blip",
                delaySeconds = 4,
                transportHint = ConnectionBanner.TransportHint.P2p,
            ),
            ConnectionDisplay.resolve(
                ConnectionState.Reconnecting(1, "blip"),
                isOnline = true,
                elapsedMs = 5_000L,
                delayMs = 3_500L,
                transportHint = ConnectionBanner.TransportHint.P2p,
            ),
        )
        // Attempt >= 2 escalates immediately even under 1.5s.
        assertEquals(
            ConnectionBanner.Escalated(
                isConnecting = false,
                attempt = 2,
                reason = "timeout",
                delaySeconds = 8,
            ),
            ConnectionDisplay.resolve(
                ConnectionState.Reconnecting(2, "timeout"),
                isOnline = true,
                elapsedMs = 200L,
                delayMs = 8_000L,
            ),
        )
        assertEquals(
            ConnectionBanner.Disconnected,
            ConnectionDisplay.resolve(ConnectionState.Disconnected, isOnline = true, elapsedMs = 0L),
        )
        assertEquals(
            ConnectionBanner.Failed("bad token"),
            ConnectionDisplay.resolve(ConnectionState.Failed("bad token"), isOnline = true, elapsedMs = 0L),
        )
        // Offline wins over Connecting, Reconnecting, Disconnected, and Failed without escalation.
        assertEquals(
            ConnectionBanner.Offline,
            ConnectionDisplay.resolve(ConnectionState.Reconnecting(4, "lost"), isOnline = false, elapsedMs = 12_000L, delayMs = 8_000L),
        )
        assertEquals(
            ConnectionBanner.Offline,
            ConnectionDisplay.resolve(ConnectionState.Failed("err"), isOnline = false, elapsedMs = 0L),
        )
        assertEquals(
            ConnectionBanner.Hidden,
            ConnectionDisplay.resolve(ConnectionState.Connected, isOnline = false, elapsedMs = 0L),
        )
    }

    @Test
    fun connectivityTrackerEmitsDistinctOnlineAndOfflineWithoutSwallowingOfflineStart() {
        // Starts offline -> first onAvailable must emit Changed(true).
        val offlineStart = ConnectivityTracker(initialOnline = false, initialNetworkKey = null)
        assertEquals(ConnectivityEvent.Initial(false), offlineStart.initialEvent())
        assertEquals(ConnectivityEvent.Changed(true), offlineStart.onAvailable("net1"))
        assertNull(offlineStart.onAvailable("net1"))
        assertEquals(ConnectivityEvent.Changed(false), offlineStart.onLost("net1"))
        assertNull(offlineStart.onLost("net1"))

        // Starts online with net1 -> initial onAvailable(net1) is deduplicated; switching to net2
        // emits Changed(true) and stale onLost(net1) is ignored.
        val onlineStart = ConnectivityTracker(initialOnline = true, initialNetworkKey = "net1")
        assertEquals(ConnectivityEvent.Initial(true), onlineStart.initialEvent())
        assertNull(onlineStart.onAvailable("net1"))
        assertEquals(ConnectivityEvent.Changed(true), onlineStart.onAvailable("net2"))
        assertNull(onlineStart.onLost("net1"))
        assertTrue(onlineStart.isOnline)
        assertEquals(ConnectivityEvent.Changed(false), onlineStart.onLost("net2"))
        assertFalse(onlineStart.isOnline)
    }

    @Test
    fun isAmbiguousSubmitErrorMatchesIosSemantics() {
        assertFalse(HermesException.NotConnected().isAmbiguousSubmitError())
        assertFalse(HermesException.Unavailable("bad").isAmbiguousSubmitError())
        assertFalse(HermesException.Timeout("session.resume").isAmbiguousSubmitError())
        assertFalse(HermesException.Refused("session_busy", "busy").isAmbiguousSubmitError())
        assertFalse(HermesException.Rpc(-32602, "bad params").isAmbiguousSubmitError())
        assertTrue(HermesException.Timeout("prompt.submit").isAmbiguousSubmitError())
        assertTrue(HermesException.Connection("closed").isAmbiguousSubmitError())
        assertTrue(HermesException.Protocol("bad frame").isAmbiguousSubmitError())
        assertTrue(HermesException.P2p(tech.route.angelos.android.core.P2pDialErrorKind.PEER_CONNECTION_FAILED, "drop").isAmbiguousSubmitError())
    }

    @Test
    fun onNetworkChangedRespectsP2pSuspensionAndTracksConnectionTimings() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("p2p-suspend-net")
                val manager = MultiGatewayManager(dir.absolutePath)
                val core = HermesClient(manager)
                var p2pConnects = 0
                var nowMs = 10_000L
                val fake = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) {
                        p2pConnects++
                    }
                    override suspend fun p2pSuspend() = Unit
                    override suspend fun p2pResume() = Unit
                    override suspend fun networkChanged() = Unit
                    override suspend fun appForegrounded() = Unit
                }
                manager.addGateway(
                    GatewayConfig(
                        id = "g-p2p", name = "P2P", endpoint = "ws://hermes-p2p.invalid/api/ws", authToken = null,
                        operatorName = "Ana", isActive = true, mode = "p2p", sshHost = null, sshUser = null,
                        sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                        p2pServerKey = "aa".repeat(32), p2pDeviceKeyId = "k1", p2pDevicePublicKey = "bb".repeat(32),
                        p2pLabel = "Dev", p2pPending = false,
                    ),
                )
                val eventsFlow = MutableSharedFlow<ConnectivityEvent>(extraBufferCapacity = 4)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    connectivity = object : Connectivity {
                        override val events = eventsFlow
                    },
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    initiallyActive = false,
                    p2pBackgroundGraceMs = 0L,
                    clockMs = { nowMs },
                )
                try {
                    withTimeout(3_000) {
                        while (!model.gatewaysLoaded.value || !model.desiredP2pSuspendedForTest) delay(10)
                    }
                    assertEquals(0, p2pConnects)

                    // Network returns while P2P is suspended: must NOT wake/dial P2P gateway.
                    eventsFlow.emit(ConnectivityEvent.Changed(online = false))
                    delay(30)
                    assertFalse(model.isOnline.value)
                    eventsFlow.emit(ConnectivityEvent.Changed(online = true))
                    delay(50)
                    assertTrue(model.isOnline.value)
                    assertEquals(0, p2pConnects)

                    // Timing tracking preserves startedAtMs across Connecting -> Reconnecting and clears on Connected.
                    model.apply(BridgeEvent.Connection("g-p2p", ConnectionStatus.Connecting))
                    assertEquals(10_000L, model.connectionTimings.value["g-p2p"]?.startedAtMs)
                    nowMs = 12_000L
                    model.apply(BridgeEvent.Connection("g-p2p", ConnectionStatus.Reconnecting(1u, 4_500uL, "dropped")))
                    assertEquals(10_000L, model.connectionTimings.value["g-p2p"]?.startedAtMs)
                    assertEquals(4_500L, model.connectionTimings.value["g-p2p"]?.delayMs)
                    model.apply(BridgeEvent.Connection("g-p2p", ConnectionStatus.Connected))
                    assertNull(model.connectionTimings.value["g-p2p"])
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    private fun gateway(id: String, active: Boolean) = GatewayConfig(
        id = id,
        name = id,
        endpoint = "ws://127.0.0.1:1/api/ws",
        authToken = null,
        operatorName = "Ana",
        isActive = active,
        mode = "remote",
        sshHost = null,
        sshUser = null,
        sshPort = null,
        sshKeyPath = null,
        sshRemotePort = null,
        credentialKind = "session_token",
        runsOnThisMac = false,
    )
}
