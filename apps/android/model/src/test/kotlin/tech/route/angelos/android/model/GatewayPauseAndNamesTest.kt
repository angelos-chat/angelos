package tech.route.angelos.android.model

import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.core.parseP2pPairLink
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class GatewayPauseAndNamesTest {
    @get:Rule
    val temp = TemporaryFolder()

    private class MemorySecretStore : SecretStore {
        private val map = ConcurrentHashMap<String, ByteArray>()
        override fun read(name: String): ByteArray? = map[name]
        override fun write(name: String, value: ByteArray) {
            map[name] = value
        }
        override fun delete(name: String) {
            map.remove(name)
        }
    }

    private fun fixtureLink(name: String): String {
        val candidates = listOf(
            File("../../../core/tests/fixtures/qr/$name.link.txt").canonicalFile,
            File("core/tests/fixtures/qr/$name.link.txt").canonicalFile,
        )
        return candidates.firstOrNull { it.isFile }?.readText()?.trim()
            ?: error("Could not locate fixture $name.link.txt")
    }

    private fun remoteGateway(id: String, name: String, active: Boolean = false): GatewayConfig = GatewayConfig(
        id = id,
        name = name,
        endpoint = "ws://127.0.0.1:8642/api/ws",
        authToken = null,
        operatorName = "Angelo",
        isActive = active,
        mode = "remote",
        sshHost = null,
        sshUser = null,
        sshPort = null,
        sshKeyPath = null,
        sshKeyId = null,
        sshRemotePort = null,
        credentialKind = "session_token",
        runsOnThisMac = false,
        hasAuthToken = false,
        tokenUnreadableReason = null,
        pinnedCaPem = null,
        p2pServerKey = null,
        p2pBootstrap = null,
        p2pDeviceKeyId = null,
        p2pDevicePublicKey = null,
        p2pLabel = null,
        p2pPending = false,
        paused = false,
    )

    @Test
    fun suggestedDirectServerNameExtractsHostOnly() {
        assertNull(suggestedDirectServerName(""))
        assertNull(suggestedDirectServerName("   "))
        assertEquals("home.example.com", suggestedDirectServerName("home.example.com"))
        assertEquals("lab.example.com", suggestedDirectServerName("https://lab.example.com:8443/api/ws"))
        assertEquals("192.168.1.5", suggestedDirectServerName("ws://192.168.1.5:8642/"))
        assertEquals("::1", suggestedDirectServerName("[::1]:8642"))
        assertNull(suggestedDirectServerName("ftp://host"))
        assertNull(suggestedDirectServerName("wss://user:pw@host"))
    }

    @Test
    fun p2pFormStateProtectsUserTypedOrClearedNameAndRequiresBothFields() {
        val hinted = fixtureLink("bootstrap").substringAfter("code=")
        val nameless = fixtureLink("minimal").substringAfter("code=")

        // Fresh state: untouched server name adopts invite name_hint, blank for nameless invite.
        val fromHint = P2pPairingFormState.initial(defaultMakeActive = true)
            .onPasteTextChanged(hinted, hasOtherGateways = false, defaultMakeActive = true)
        assertTrue(fromHint.gatewayName.isNotBlank())
        assertTrue(fromHint.canSubmitPair("Angelo"))
        assertFalse(fromHint.canSubmitPair("   "))

        val fromNameless = P2pPairingFormState.initial(defaultMakeActive = true)
            .onPasteTextChanged(nameless, hasOtherGateways = false, defaultMakeActive = true)
        assertEquals("", fromNameless.gatewayName)
        assertFalse("blank server name must block pairing", fromNameless.canSubmitPair("Angelo"))

        // User typing Server name BEFORE pasting an invite prevents the invite hint from overwriting it.
        val typedFirst = P2pPairingFormState.initial(defaultMakeActive = true)
            .onGatewayNameChanged("My Custom Lab")
            .onPasteTextChanged(hinted, hasOtherGateways = false, defaultMakeActive = true)
        assertEquals("My Custom Lab", typedFirst.gatewayName)
        assertTrue(typedFirst.nameEditedByUser)

        // User deliberately clearing Server name BEFORE pasting/receiving an invite must NOT be overwritten.
        val clearedFirst = P2pPairingFormState.initial(defaultMakeActive = true)
            .onGatewayNameChanged("Temp")
            .onGatewayNameChanged("")
            .onInboxItem(
                item = P2pPairingInboxItem.Valid(parseP2pPairLink(fixtureLink("bootstrap"))),
                isPairingInProgress = false,
                hasOtherGateways = false,
                defaultMakeActive = true,
            )
        assertEquals("", clearedFirst.gatewayName)
        assertFalse(clearedFirst.canSubmitPair("Angelo"))
    }

    @Test
    fun connectionDisplayPausedTakesPrecedenceOverOfflineFailedAndReconnecting() {
        assertEquals(
            ConnectionBanner.Paused,
            ConnectionDisplay.resolve(ConnectionState.Failed("boom"), isOnline = false, elapsedMs = 99_000L, paused = true),
        )
        assertEquals(
            ConnectionBanner.Paused,
            ConnectionDisplay.resolve(ConnectionState.Reconnecting(3, "retry"), isOnline = true, elapsedMs = 20_000L, paused = true),
        )
        assertEquals(
            ConnectionBanner.Paused,
            ConnectionDisplay.resolve(ConnectionState.Connected, isOnline = true, elapsedMs = 0L, paused = true),
        )
        assertNull(
            ConnectionDisplay.nextThresholdDelayMs(ConnectionState.Connecting, isOnline = true, elapsedMs = 0L, paused = true),
        )
    }

    @Test(timeout = 30_000)
    fun pauseHandoffSkipsDialPreservesCacheClearsBackgroundHoldAndResumesOnce() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("pause-model")
                val manager = GatewayRegistry.open(dir, MemorySecretStore())
                val core = HermesClient(manager)
                val connects = CopyOnWriteArrayList<String>()
                val resumes = CopyOnWriteArrayList<String>()
                val client = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) {
                        connects += gatewayId
                    }

                    override suspend fun resumeSession(
                        gatewayId: String,
                        sessionId: String,
                        profile: String?,
                        includeMessages: Boolean,
                    ): SessionSnapshot {
                        resumes += "$gatewayId/$sessionId"
                        return SessionSnapshot(
                            sessionId = sessionId,
                            storedSessionId = sessionId,
                            profile = profile ?: "default",
                            running = false,
                            revision = 1L,
                            executionGeneration = 1L,
                            messageCount = 1u,
                            messages = listOf(
                                TranscriptMessage(
                                    role = "assistant",
                                    text = "cached reply",
                                    reasoning = null,
                                    toolName = null,
                                    toolCallId = null,
                                    toolArgs = null,
                                    timestamp = null,
                                    rowId = 1L,
                                    displayKind = null,
                                ),
                            ),
                            pending = emptyList(),
                            info = emptySessionInfo.copy(title = "Cached Chat"),
                        )
                    }
                }
                val prefs = InMemoryPreferences(
                    initialNotificationPreferences = NotificationPreferences(stayConnected = true),
                )
                val model = AppModel(
                    manager = manager,
                    client = client,
                    preferences = prefs,
                    chatCacheStore = InMemoryChatCacheStore(),
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    model.addGateway(remoteGateway("g1", "Alpha", active = true))
                    model.addGateway(remoteGateway("g2", "Beta", active = false))
                    delay(50)
                    model.chat.groups.setBotRelayEnabled(true)
                    assertTrue(model.chat.backgroundWork.value.stayConnected)
                    assertTrue(model.chat.backgroundWork.value.relayOn)

                    // Open a chat on g1 so its transcript is cached, and mark a turn running.
                    model.chat.openSession("g1", "s1", "default", "Cached Chat")
                    delay(50)
                    val ref = SessionRef("g1", "s1")
                    model.chat.onSessionEvent(ref, SessionEvent.MessageStart("t1"))
                    assertTrue(model.chat.backgroundWork.value.runningRefs.contains(ref))

                    // Pause g1: D5 moves focus to g2, sameGatewayConnection ignores paused, palette offers Resume.
                    val beforeG1 = model.gateways.value.first { it.id == "g1" }
                    val pausedG1 = model.setGatewayPaused("g1", true)
                    assertTrue(pausedG1.paused)
                    assertTrue(sameGatewayConnection(beforeG1, pausedG1))
                    assertEquals("g2", model.activeGateway.value?.id)
                    assertFalse(model.chat.backgroundWork.value.runningRefs.contains(ref))
                    val paletteItems = model.palette.items()
                    assertTrue(paletteItems.any { it.action == PaletteItem.Action.SetPaused("g1", false) })
                    assertTrue(paletteItems.any { it.action == PaletteItem.Action.SetPaused("g2", true) })

                    // Test connection on paused gateway fails fast with D3 error.
                    val testErr = runCatching { model.testGateway(pausedG1) }.exceptionOrNull()
                    assertTrue(testErr is HermesException.Unavailable)
                    assertEquals("Gateway is paused.", testErr?.message)

                    // Selecting paused g1, foregrounding, network change, and opening a cached chat MUST NOT dial or resume.
                    val connectsBefore = connects.count { it == "g1" }
                    val resumesBefore = resumes.size
                    model.selectGateway("g1")
                    delay(50)
                    assertEquals("g1", model.activeGateway.value?.id)
                    model.connect("g1", interactive = true)
                    model.onForeground()
                    model.onNetworkChanged()
                    model.chat.openSession("g1", "s1", "default", "Cached Chat")
                    delay(80)
                    assertEquals("paused gateway must never dial", connectsBefore, connects.count { it == "g1" })
                    assertEquals("opening cached chat on paused gateway must not resume over network", resumesBefore, resumes.size)
                    // Strengthened assertion: cached transcript content actually survives pause.
                    val cachedSession = model.chat.selected.value
                    assertEquals(ref, cachedSession?.ref)
                    assertTrue(
                        "cached transcript must stay readable while paused",
                        cachedSession?.state?.entries?.any { it is ChatMessage && it.text.contains("cached reply") } == true,
                    )

                    // Pause g2 as well: D5 keeps g2 focused when all paused; background holds clear!
                    model.selectGateway("g2")
                    delay(50)
                    model.setGatewayPaused("g2", true)
                    assertEquals("g2", model.activeGateway.value?.id)
                    assertFalse("stayConnected must be false when every gateway is paused", model.chat.backgroundWork.value.stayConnected)
                    assertFalse("relayOn must be false when every gateway is paused", model.chat.backgroundWork.value.relayOn)

                    // Resume g1: triggers exactly one connect and restores stayConnected.
                    model.setGatewayPaused("g1", false)
                    delay(80)
                    assertEquals(connectsBefore + 1, connects.count { it == "g1" })
                    assertTrue(model.chat.backgroundWork.value.stayConnected)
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

    private fun p2pGateway(id: String, name: String, paused: Boolean = false): GatewayConfig =
        remoteGateway(id, name, active = true).copy(
            endpoint = "p2p://${"ab".repeat(32)}",
            mode = "p2p",
            p2pServerKey = "ab".repeat(32),
            p2pDeviceKeyId = "dev-$id",
            p2pDevicePublicKey = "cd".repeat(32),
            paused = paused,
        )

    @Test(timeout = 30_000)
    fun doubleResumeConnectsOnceAndPauseThenResumeSerializesInOrder() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("double-resume")
                val manager = GatewayRegistry.open(dir, MemorySecretStore())
                val core = HermesClient(manager)
                val connectCount = AtomicInteger(0)
                val connectGate = CompletableDeferred<Unit>()
                val client = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) {
                        connectCount.incrementAndGet()
                        connectGate.await()
                    }
                }
                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    model.addGateway(remoteGateway("g1", "Alpha", active = true))
                    model.setGatewayPaused("g1", true)
                    connectCount.set(0)

                    // Rapid double-tapped Resume must connect exactly ONCE.
                    val r1 = async { model.setGatewayPaused("g1", false) }
                    val r2 = async { model.setGatewayPaused("g1", false) }
                    r1.await()
                    r2.await()
                    delay(50)
                    assertEquals("double Resume must connect exactly once", 1, connectCount.get())

                    // Release connect, then fire Pause -> Resume concurrently: serialized in order so
                    // the final state is unpaused and connected once more, never cancelled by Pause.
                    connectGate.complete(Unit)
                    delay(50)
                    val p = launch { model.setGatewayPaused("g1", true) }
                    val r = launch { model.setGatewayPaused("g1", false) }
                    p.join()
                    r.join()
                    delay(50)
                    assertFalse("serialized Pause->Resume must end unpaused", model.isGatewayPaused("g1"))
                    assertEquals("Pause->Resume must trigger one fresh connect", 2, connectCount.get())
                } finally {
                    connectGate.complete(Unit)
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 30_000)
    fun allP2pPausedForegroundKeepsP2pSuspendedUntilResumeWakesIt() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("p2p-wake")
                val manager = GatewayRegistry.open(dir, MemorySecretStore())
                val core = HermesClient(manager)
                val p2pSuspendCalls = AtomicInteger(0)
                val p2pResumeCalls = AtomicInteger(0)
                val connectCalls = AtomicInteger(0)
                val client = object : HermesClientInterface by core {
                    override suspend fun p2pSuspend() {
                        p2pSuspendCalls.incrementAndGet()
                    }
                    override suspend fun p2pResume() {
                        p2pResumeCalls.incrementAndGet()
                    }
                    override suspend fun appForegrounded() = Unit
                    override suspend fun connect(gatewayId: String) {
                        connectCalls.incrementAndGet()
                    }
                }
                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                    hostResolver = { emptyArray() },
                )
                try {
                    model.addGateway(p2pGateway("p1", "Lab P2P", paused = true))
                    delay(50)

                    // Background suspends P2P; foregrounding while all P2P gateways are paused
                    // must NOT call p2pResume() or dial.
                    model.onBackground()
                    delay(50)
                    assertEquals(1, p2pSuspendCalls.get())
                    model.onForeground()
                    delay(50)
                    assertEquals("foreground with all P2P paused must not wake P2P", 0, p2pResumeCalls.get())
                    assertEquals(0, connectCalls.get())

                    // Resuming the P2P gateway wakes P2P and dials once.
                    model.setGatewayPaused("p1", false)
                    delay(80)
                    assertEquals("Resume must wake suspended P2P transport", 1, p2pResumeCalls.get())
                    assertEquals("Resume must connect the P2P gateway once", 1, connectCalls.get())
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

    @Test(timeout = 30_000)
    fun pauseWithdrawsBadgeBlocksLateEventsAndSkipsUnreadRpcOnSelect() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("pause-notify")
                val manager = GatewayRegistry.open(dir, MemorySecretStore())
                val core = HermesClient(manager)
                val unreadCalls = CopyOnWriteArrayList<String>()
                val client = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun setSessionUnread(
                        gatewayId: String,
                        sessionId: String,
                        profile: String?,
                        unread: Boolean,
                    ): SessionEditOutcome {
                        unreadCalls += "$gatewayId/$sessionId=$unread"
                        return SessionEditOutcome(sessionId, 1L, null, null, emptyList(), false)
                    }
                    override suspend fun sidebar(gatewayId: String, limit: UInt): List<ProfileSessions> =
                        listOf(
                            ProfileSessions(
                                profile = ProfileSummary(
                                    name = "default",
                                    displayName = "Default",
                                    isDefault = true,
                                    model = null,
                                    provider = null,
                                ),
                                sessions = listOf(
                                    SessionSummary(
                                        sessionId = "s1",
                                        profile = "default",
                                        title = "Unread Chat",
                                        updatedAt = 2u,
                                        startedAt = 1u,
                                        messageCount = 1u,
                                        running = false,
                                        preview = null,
                                        model = null,
                                        source = "cli",
                                        unread = true,
                                    ),
                                ),
                                error = null,
                            ),
                        )
                }
                val delivered = CopyOnWriteArrayList<UserNotificationPayload>()
                val dockCounts = CopyOnWriteArrayList<Int>()
                val deliverer = object : NotificationDelivering {
                    override fun setActivationHandler(handler: (SessionRef) -> Unit) = Unit
                    override fun requestAuthorizationIfNeeded() = Unit
                    override suspend fun authorizationStatus() = NotificationAuthorizationStatus.Authorized
                    override fun deliver(payload: UserNotificationPayload) { delivered += payload }
                    override fun withdraw(identifiers: List<String>) = Unit
                    override fun updateDock(pendingCount: Int, requestAttention: Boolean) { dockCounts += pendingCount }
                    override fun deliverReply(notification: ReplyNotification) = Unit
                    override fun withdrawReplies(refs: List<SessionRef>) = Unit
                }
                val model = AppModel(
                    manager = manager,
                    client = client,
                    notifications = deliverer,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    model.addGateway(remoteGateway("g1", "Alpha", active = true))
                    model.addGateway(remoteGateway("g2", "Beta", active = false))
                    model.apply(BridgeEvent.Connection("g1", ConnectionStatus.Connected))
                    model.apply(BridgeEvent.Connection("g2", ConnectionStatus.Connected))
                    delay(50)

                    val r1 = SessionRef("g1", "s1")
                    val r2 = SessionRef("g2", "s2")
                    model.chat.openSession("g1", "s1", "default", "Unread Chat")
                    model.chat.openSession("g2", "s2", "default", "Other")
                    delay(50)
                    model.setAppActive(false)
                    model.apply(
                        BridgeEvent.Session(
                            r1,
                            SessionEvent.ApprovalRequested(
                                ApprovalPrompt("a1", 1L, "echo 1", "One", listOf("once", "deny"), false),
                            ),
                        ),
                    )
                    model.apply(
                        BridgeEvent.Session(
                            r2,
                            SessionEvent.ApprovalRequested(
                                ApprovalPrompt("a2", 1L, "echo 2", "Two", listOf("once", "deny"), false),
                            ),
                        ),
                    )
                    assertEquals(2, model.totalPendingNotificationCount)

                    // Pause g1 -> badge count immediately drops from 2 to 1.
                    model.setGatewayPaused("g1", true)
                    assertEquals("paused gateway prompts must not count toward badge", 1, model.totalPendingNotificationCount)
                    assertEquals(1, dockCounts.lastOrNull())

                    // Late inbound Connection / Session / Gateway events for paused g1 must be ignored.
                    val deliveredBefore = delivered.size
                    model.apply(BridgeEvent.Connection("g1", ConnectionStatus.Connected))
                    model.apply(
                        BridgeEvent.Session(
                            r1,
                            SessionEvent.ApprovalRequested(
                                ApprovalPrompt("a3", 2L, "echo 3", "Late", listOf("once", "deny"), false),
                            ),
                        ),
                    )
                    model.apply(BridgeEvent.Gateway("g1", "sessions.changed", "{}"))
                    delay(50)
                    assertEquals("late prompt on paused gateway must not deliver notification", deliveredBefore, delivered.size)
                    assertEquals("late Connected event must not overwrite Disconnected while paused", ConnectionState.Disconnected, model.connections.value["g1"])

                    // Selecting an unread cached session on paused g1 must not call setSessionUnread RPC.
                    unreadCalls.clear()
                    val session = model.chat.sessions.value[r1]!!
                    model.chat.select(session)
                    delay(50)
                    assertTrue("select() on paused gateway must not send setSessionUnread RPC: $unreadCalls", unreadCalls.isEmpty())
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

    @Test(timeout = 30_000)
    fun allP2pPausedForegroundBeforeGraceStillSuspendsOnNextBackground() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("p2p-grace-suspend")
                val manager = GatewayRegistry.open(dir, MemorySecretStore())
                val core = HermesClient(manager)
                val p2pSuspendCalls = AtomicInteger(0)
                val nowMs = java.util.concurrent.atomic.AtomicLong(1_000L)
                val graceTick = kotlinx.coroutines.channels.Channel<Unit>(kotlinx.coroutines.channels.Channel.CONFLATED)
                val client = object : HermesClientInterface by core {
                    override suspend fun p2pSuspend() {
                        p2pSuspendCalls.incrementAndGet()
                    }
                    override suspend fun p2pResume() = Unit
                    override suspend fun appForegrounded() = Unit
                    override suspend fun connect(gatewayId: String) = Unit
                }
                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 120_000L,
                    clockMs = { nowMs.get() },
                    delayMs = { graceTick.receive() },
                    hostResolver = { emptyArray() },
                )
                try {
                    model.addGateway(p2pGateway("p1", "Lab P2P", paused = false))
                    delay(50)
                    model.setGatewayPaused("p1", true)

                    // Background for less than the 2-minute grace period, then come back to foreground:
                    // the hub was never suspended yet, so desiredP2pSuspended must remain false.
                    model.onBackground()
                    nowMs.addAndGet(30_000L)
                    model.onForeground()
                    delay(50)
                    assertEquals(0, p2pSuspendCalls.get())

                    // Background again and let grace elapse: P2P worklet MUST suspend.
                    model.onBackground()
                    delay(30)
                    nowMs.addAndGet(125_000L)
                    graceTick.trySend(Unit)
                    delay(80)
                    assertEquals(
                        "worklet must suspend on next background after an all-P2P-paused foreground within grace",
                        1,
                        p2pSuspendCalls.get(),
                    )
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
}
