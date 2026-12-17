package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Opening a chat over a socket Android killed in the background, or while the gateway still
 * connects (the owner: "it shows a web socket error and then it finally loads"). The core fails a
 * dead socket's requests with `HermesException.Connection` before it reports the reconnect, so the
 * gateway still reads Connected when the history read fails.
 */
class ChatReconnectTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val ref = SessionRef("g1", "a")
    private val socketText = "WebSocket protocol error: Connection reset without closing handshake"

    @Test
    fun aDeadSocketWhileConnectedWaitsForTheReconnectWithoutAnErrorAndLoadsOnce() = appProcess { gateway, model ->
        connected(model)
        gateway.resumeFailures += HermesException.Connection(socketText)
        val seen = watch(model)

        model.chat.openSession("g1", "a", "work", "Plan").join()
        val session = model.chat.sessions.value.getValue(ref)
        assertEquals("the read failed while the gateway still read Connected", ConnectionState.Connected, model.stateFor("g1"))
        assertEquals(1, gateway.resumes())
        val waiting = session.transcript.value
        assertNull("a dropped socket is not the chat's error", waiting.loadError)
        assertTrue("the skeleton stays", waiting.loading)
        assertTrue("it says it is reconnecting", waiting.reconnecting)
        assertNull(model.chat.lastError.value)

        // The core noticed and redials, then the socket is back.
        gateway.status(ConnectionStatus.Reconnecting(0u, 250u, socketText))
        eventually { model.stateFor("g1") is ConnectionState.Reconnecting }
        assertNull(session.transcript.value.loadError)
        assertTrue(session.transcript.value.loading)
        gateway.status(ConnectionStatus.Connected)
        val loaded = session.transcript.first { !it.loading && it.entries.isNotEmpty() }
        assertNull(loaded.loadError)
        assertFalse(loaded.reconnecting)
        assertEquals(listOf("Plan the release", "Here it is"), loaded.entries.filterIsInstance<ChatMessage>().map { it.text })
        assertEquals("no row twice", loaded.entries.size, loaded.entries.map { it.id }.toSet().size)
        // Settled: read once more, not once per path that noticed the reconnect.
        delay(300)
        assertEquals(2, gateway.resumes())
        assertTrue("no frame ever showed the error", seen.none { it.loadError != null })
        assertTrue("no raw socket text anywhere", seen.none { it.loadError.orEmpty().contains("WebSocket") })
        assertNull(model.chat.lastError.value)
    }

    @Test
    fun aReadCutByAReconnectThatAlreadyLandedIsReadAgainAtOnce() = appProcess({ resumeGate = CompletableDeferred() }) { gateway, model ->
        connected(model)
        val open = model.chat.openSession("g1", "a", "work", "Plan")
        eventually { gateway.resumes() == 1 }
        // The socket drops and comes back while the first read waits; the read then fails as the
        // core fails reads of a replaced socket.
        gateway.status(ConnectionStatus.Reconnecting(0u, 0u, socketText))
        eventually { model.stateFor("g1") is ConnectionState.Reconnecting }
        gateway.status(ConnectionStatus.Connected)
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        delay(50)
        gateway.resumeFailures += HermesException.Connection("Hermes gateway connection changed; reopen the session")
        gateway.resumeGate!!.complete(Unit)
        open.join()
        val session = model.chat.sessions.value.getValue(ref)
        val loaded = session.transcript.first { !it.loading && it.entries.isNotEmpty() }
        assertNull(loaded.loadError)
        delay(300)
        assertEquals(2, gateway.resumes())
        assertNull(model.chat.lastError.value)
    }

    @Test
    fun openingWhileTheGatewayConnectsWaitsForItInsteadOfShowingAnEmptyChat() = appProcess({ connectGate = CompletableDeferred() }) { gateway, model ->
        eventually { model.stateFor("g1") == ConnectionState.Connecting }
        model.chat.openSession("g1", "a", "work", "Plan").join()
        val session = model.chat.sessions.value.getValue(ref)
        val waiting = session.transcript.value
        assertTrue("the skeleton, not an empty chat", waiting.loading)
        assertTrue(waiting.reconnecting)
        assertNull(waiting.loadError)
        assertEquals(0, gateway.resumes())

        gateway.connectGate!!.complete(Unit)
        val loaded = session.transcript.first { !it.loading && it.entries.isNotEmpty() }
        assertNull(loaded.loadError)
        assertFalse(loaded.reconnecting)
        delay(300)
        assertEquals(1, gateway.resumes())
        assertNull(model.chat.lastError.value)
    }

    @Test
    fun aRefusalStillShowsItsError() = appProcess { gateway, model ->
        connected(model)
        gateway.resumeFailures += HermesException.Refused("not_found", "no such session")
        model.chat.openSession("g1", "a", "work", "Plan").join()
        val transcript = model.chat.sessions.value.getValue(ref).transcript.value
        assertEquals("Could not open the session. The gateway no longer has this session.", transcript.loadError)
        assertFalse(transcript.loading)
        assertFalse(transcript.reconnecting)

        // A gateway error is the gateway's answer, not a dropped socket.
        model.chat.sessions.value.getValue(ref).let { session ->
            gateway.resumeFailures += HermesException.Rpc(500L, "boom")
            model.chat.retry(session).join()
            assertEquals("Could not open the session. Gateway error 500: boom", session.transcript.value.loadError)
            assertFalse(session.transcript.value.reconnecting)
        }
    }

    @Test
    fun aTimeoutOnALiveSocketIsTheGatewaysError() = appProcess { gateway, model ->
        connected(model)
        gateway.resumeFailures += HermesException.Timeout("session.resume")
        model.chat.openSession("g1", "a", "work", "Plan").join()
        val transcript = model.chat.sessions.value.getValue(ref).transcript.value
        assertEquals("Could not open the session. The gateway did not answer “session.resume” in time.", transcript.loadError)
        assertFalse(transcript.reconnecting)
    }

    @Test
    fun aGatewayThatEndsUpFailedShowsTheOfflineStateAndLoadsAfterRetry() = appProcess { gateway, model ->
        connected(model)
        gateway.resumeFailures += HermesException.NotConnected()
        model.chat.openSession("g1", "a", "work", "Plan").join()
        val session = model.chat.sessions.value.getValue(ref)
        assertTrue(session.transcript.value.reconnecting)

        gateway.status(ConnectionStatus.Reconnecting(0u, 250u, socketText))
        gateway.status(ConnectionStatus.Failed("The gateway refused the credential."))
        eventually { model.stateFor("g1") is ConnectionState.Failed }
        val offline = session.transcript.first { !it.reconnecting }
        assertFalse("no skeleton forever: the offline banner and Retry show", offline.loading)
        assertNull("still not the chat's error", offline.loadError)
        assertNull(model.chat.lastError.value)

        // Retry reconnects the gateway, and the chat loads.
        model.connect("g1", interactive = true).join()
        val loaded = session.transcript.first { !it.loading && it.entries.isNotEmpty() }
        assertNull(loaded.loadError)
        assertEquals(2, gateway.resumes())
    }

    @Test
    fun aSecondDroppedReadWithNoReconnectInSightEndsInAPlainError() = appProcess { gateway, model ->
        connected(model)
        model.chat.reconnectGraceMs = 100
        gateway.resumeFailures += HermesException.Connection(socketText)
        gateway.resumeFailures += HermesException.Connection(socketText)
        model.chat.openSession("g1", "a", "work", "Plan").join()
        val session = model.chat.sessions.value.getValue(ref)
        assertTrue(session.transcript.value.reconnecting)
        // No reconnect came: the chat reads once more, then says so plainly, without the socket's words.
        val failed = session.transcript.first { it.loadError != null }
        assertEquals(2, gateway.resumes())
        assertFalse(failed.reconnecting)
        assertFalse(failed.loading)
        assertFalse(failed.loadError!!.contains("WebSocket"))
        assertNull(model.chat.lastError.value)
    }

    // MARK: - Harness

    private suspend fun connected(model: AppModel) {
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true && it["g1"]?.loading == false }
    }

    /** Every transcript the chat publishes from now on, once it is open. */
    private fun kotlinx.coroutines.CoroutineScope.watch(model: AppModel): List<ChatTranscript> {
        val seen = CopyOnWriteArrayList<ChatTranscript>()
        launch {
            val session = model.chat.sessions.first { ref in it }.getValue(ref)
            session.transcript.collect { seen += it }
        }
        return seen
    }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(600) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private fun appProcess(
        configure: ReconnectGateway.() -> Unit = {},
        block: suspend kotlinx.coroutines.CoroutineScope.(ReconnectGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val process = this
                val manager = MultiGatewayManager(directory.root.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws"))
                val core = HermesClient(manager)
                val gateway = ReconnectGateway(core).apply(configure)
                val model = AppModel(manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    // Collectors the test starts belong to the process, not to the timeout.
                    withTimeout(10_000) { process.block(gateway, model) }
                } finally {
                    gateway.release()
                    model.close()
                    core.close()
                    manager.close()
                    process.coroutineContext[kotlinx.coroutines.Job]?.children?.forEach { it.cancel() }
                }
            }
        }
    }

    class ReconnectGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        private val calls = CopyOnWriteArrayList<String>()
        @Volatile var connectGate: CompletableDeferred<Unit>? = null
        @Volatile var resumeGate: CompletableDeferred<Unit>? = null

        /** Thrown by the next reads, one each. */
        val resumeFailures = ConcurrentLinkedQueue<Exception>()
        private val history = listOf(
            TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
            TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
        )

        fun resumes() = calls.count { it.startsWith("resumeSession") }

        fun release() {
            connectGate?.complete(Unit)
            resumeGate?.complete(Unit)
        }

        /** What the core tells the app about the socket. */
        fun status(status: ConnectionStatus) = listener.onConnectionState("g1", status)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            connectGate?.await()
        }

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(profile)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(profile, listOf(SessionSummary("a", "work", "Plan", 300u, 100u, 2u, false, null, null, "gui")), null))

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            calls += "resumeSession $sessionId"
            resumeGate?.await()
            resumeFailures.poll()?.let { throw it }
            return SessionSnapshot(
                sessionId, sessionId, "work", false, 1, 1, history.size.toUInt(), history, emptyList(),
                emptySessionInfo.copy(title = "Plan"),
            )
        }

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)

        private companion object {
            val profile = ProfileSummary("work", null, true, null, null)
        }
    }
}
