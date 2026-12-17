package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.P2pInboundSink
import tech.route.angelos.android.core.P2pInviteException
import tech.route.angelos.android.core.P2pRedeemListener
import tech.route.angelos.android.core.P2pRedeemOutcome
import tech.route.angelos.android.core.P2pRedeemStage
import tech.route.angelos.android.core.P2pTransport
import tech.route.angelos.android.core.P2pTransportException
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.parseP2pInvite
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Native P2P pairing, lifecycle, and Bare Kit QuickJS runtime verification for Android `:model`.
 */
class AppModelP2pTest {
    @get:Rule
    val temp = TemporaryFolder()

    private class InMemorySecretStore : SecretStore {
        val map = ConcurrentHashMap<String, ByteArray>()
        override fun read(name: String): ByteArray? = map[name]
        override fun write(name: String, value: ByteArray) {
            map[name] = value
        }
        override fun delete(name: String) {
            map.remove(name)
        }
    }

    /**
     * Minimal binary IPC frame helper matching `core/src/p2p/framing.rs` and `p2p-worklet/src/protocol.cjs`:
     * `[type:u8][stream_id:u32be][len:u32be][payload]`.
     */
    private object Framing {
        const val CONTROL: Byte = 0x01
        const val DATA: Byte = 0x02
        const val EOF: Byte = 0x03

        fun encode(type: Byte, streamId: Int, payload: ByteArray): ByteArray {
            val buf = ByteBuffer.allocate(9 + payload.size).order(ByteOrder.BIG_ENDIAN)
            buf.put(type)
            buf.putInt(streamId)
            buf.putInt(payload.size)
            buf.put(payload)
            return buf.array()
        }

        fun control(json: String): ByteArray = encode(CONTROL, 0, json.toByteArray(Charsets.UTF_8))

        data class Frame(val type: Byte, val streamId: Int, val payload: ByteArray)

        class Decoder {
            private val acc = ByteArrayOutputStream()

            fun push(chunk: ByteArray): List<Frame> {
                acc.write(chunk)
                val bytes = acc.toByteArray()
                val out = mutableListOf<Frame>()
                var off = 0
                while (bytes.size - off >= 9) {
                    val bb = ByteBuffer.wrap(bytes, off, 9).order(ByteOrder.BIG_ENDIAN)
                    val type = bb.get()
                    val sid = bb.getInt()
                    val len = bb.getInt()
                    if (bytes.size - off < 9 + len) break
                    val payload = bytes.copyOfRange(off + 9, off + 9 + len)
                    out.add(Frame(type, sid, payload))
                    off += 9 + len
                }
                acc.reset()
                if (off < bytes.size) {
                    acc.write(bytes, off, bytes.size - off)
                }
                return out
            }
        }
    }

    /**
     * In-memory fake [P2pTransport] speaking the binary IPC framing protocol directly to Rust's
     * real `HermesClient` + `P2pHub`.
     */
    private class FakeP2pTransport(
        private val onStreamData: (streamId: Int, targetKey: String, payload: String, reply: (ByteArray) -> Unit) -> Unit,
    ) : P2pTransport {
        @Volatile
        private var sink: P2pInboundSink? = null
        private val gen = AtomicLong(0)
        private val decoder = Framing.Decoder()
        private val streamTargets = ConcurrentHashMap<Int, String>()
        val suspendCalls = AtomicInteger(0)
        val resumeCalls = AtomicInteger(0)
        val shutdownCalls = AtomicInteger(0)

        override fun attachSink(sink: P2pInboundSink) {
            this.sink = sink
        }

        override fun ensureStarted(): ULong {
            val current = gen.get()
            if (current > 0L) return current.toULong()
            val next = gen.incrementAndGet().toULong()
            sink?.onIpcBytes(next, Framing.control("""{"op":"ready","proto":1,"version":1}"""))
            return next
        }

        override fun sendIpc(generation: ULong, data: ByteArray) {
            if (generation.toLong() != gen.get()) throw P2pTransportException.StaleGeneration()
            val frames = synchronized(decoder) { decoder.push(data) }
            for (f in frames) {
                when (f.type) {
                    Framing.CONTROL -> {
                        val json = f.payload.toString(Charsets.UTF_8)
                        when {
                            "\"op\":\"open\"" in json -> {
                                val reqId = Regex(""""req_id"\s*:\s*(\d+)""").find(json)!!.groupValues[1].toInt()
                                val sid = Regex(""""stream_id"\s*:\s*(\d+)""").find(json)!!.groupValues[1].toInt()
                                val targetKey = Regex(""""target_key"\s*:\s*"([0-9a-f]{64})"""").find(json)!!.groupValues[1]
                                streamTargets[sid] = targetKey
                                sink?.onIpcBytes(
                                    generation,
                                    Framing.control(
                                        """{"op":"opened","proto":1,"req_id":$reqId,"stream_id":$sid,"remote_key":"$targetKey"}""",
                                    ),
                                )
                            }
                            "\"op\":\"suspend\"" in json -> {
                                val reqId = Regex(""""req_id"\s*:\s*(\d+)""").find(json)?.groupValues?.get(1)
                                val ack = if (reqId != null) """{"op":"suspended","proto":1,"req_id":$reqId}""" else """{"op":"suspended","proto":1}"""
                                sink?.onIpcBytes(generation, Framing.control(ack))
                            }
                            "\"op\":\"resume\"" in json -> {
                                val reqId = Regex(""""req_id"\s*:\s*(\d+)""").find(json)?.groupValues?.get(1)
                                val ack = if (reqId != null) """{"op":"resumed","proto":1,"req_id":$reqId}""" else """{"op":"resumed","proto":1}"""
                                sink?.onIpcBytes(generation, Framing.control(ack))
                            }
                        }
                    }
                    Framing.DATA -> {
                        val target = streamTargets[f.streamId] ?: continue
                        val text = f.payload.toString(Charsets.UTF_8)
                        onStreamData(f.streamId, target, text) { replyBytes ->
                            sink?.onIpcBytes(generation, replyBytes)
                        }
                    }
                }
            }
        }

        override fun terminate(generation: ULong) {
            gen.compareAndSet(generation.toLong(), 0L)
        }

        override fun suspend() {
            suspendCalls.incrementAndGet()
        }

        override fun resume() {
            resumeCalls.incrementAndGet()
        }

        override fun shutdown() {
            shutdownCalls.incrementAndGet()
            gen.set(0)
        }
    }

    private fun readFirstValidInviteVector(): Pair<String, String> {
        val fixtures = File("../../../core/tests/fixtures/p2p-invite-vectors.json").canonicalFile
        val text = fixtures.readText()
        val codeMatch = Regex(""""code"\s*:\s*"(hermes-p2p-v1:[^"]+)"""").find(text)
            ?: error("no valid invite vector in $fixtures")
        val idMatch = Regex(""""id"\s*:\s*"([0-9a-f]{32})"""").find(text)
            ?: error("no id in $fixtures")
        return codeMatch.groupValues[1] to idMatch.groupValues[1]
    }

    @Test(timeout = 20_000)
    fun parseInviteAndGatewayHelpersWorkOffline() {
        val (validCode, expectedInviteId) = readFirstValidInviteVector()
        val preview = parseP2pInvite(validCode)
        assertEquals(1u, preview.version)
        assertEquals(expectedInviteId, preview.inviteId)
        assertEquals(64, preview.serverKey.length)
        assertTrue(preview.serverFingerprint.contains("…"))

        try {
            parseP2pInvite("hermes-p2p-v1:not-valid.checksum")
            fail("expected P2pInviteException")
        } catch (_: P2pInviteException) {
            // Expected
        }

        val gw = GatewayConfig(
            id = "gw-p2p",
            name = "HomeBox",
            endpoint = "ws://hermes-p2p.invalid/api/ws",
            authToken = null,
            operatorName = "Angelo",
            isActive = true,
            mode = "p2p",
            sshHost = null,
            sshUser = null,
            sshPort = null,
            sshKeyPath = null,
            sshRemotePort = null,
            credentialKind = "session_token",
            p2pServerKey = preview.serverKey,
            p2pLabel = "Pixel9",
            p2pPending = false,
        )
        assertTrue(gw.isP2p)
        assertEquals("P2P · ${preview.serverFingerprint}", gw.addressSummary)
        assertEquals("hermes-p2p unpair 'Pixel9'", gw.p2pUnpairCommandHint())
        assertFalse("[--instance" in requireNotNull(gw.p2pUnpairCommandHint()))

        // Item K & Round-3 Item 11: POSIX shell-quote labels containing quotes/spaces, runnable as
        // pasted (no optional-bracket placeholder), and fall back to full device key.
        val quotedGw = gw.copy(p2pLabel = "Bob's Pixel 9")
        assertEquals("hermes-p2p unpair 'Bob'\\''s Pixel 9'", quotedGw.p2pUnpairCommandHint())

        val devKey = "ab".repeat(32)
        val noLabelGw = gw.copy(p2pLabel = null, p2pDevicePublicKey = devKey)
        assertEquals("hermes-p2p unpair '$devKey'", noLabelGw.p2pUnpairCommandHint())

        // Item 22: return null when neither label nor device public key is available.
        val missingBothGw = gw.copy(p2pLabel = "  ", p2pDevicePublicKey = null)
        assertNull(missingBothGw.p2pUnpairCommandHint())

        // Item S: typed Timeout errors render cleanly without raw "method=…" text.
        val timeoutMsg = formatUserError(
            tech.route.angelos.android.core.HermesException.Timeout(
                method = "Timed out reaching the invite — check UDP.",
            ),
        )
        assertEquals("Timed out reaching the invite — check UDP.", timeoutMsg)
        assertFalse("method=" in timeoutMsg)
        assertEquals(
            "Timed out waiting for connect.",
            formatUserError(tech.route.angelos.android.core.HermesException.Timeout(method = "connect")),
        )
    }

    @Test(timeout = 20_000)
    fun redeemInvitePairedRejectedAndLifecycleSuspendResume() {
        val (validCode, _) = readFirstValidInviteVector()
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-redeem")
                val manager = GatewayRegistry.open(dir, store)
                val client = HermesClient(manager)

                val mode = AtomicInteger(0) // 0 = reject "expired", 1 = accept, 2 = ambiguous EOF (pending)
                val transport = FakeP2pTransport { sid, _, payload, reply ->
                    if (payload.startsWith("{")) {
                        when (mode.get()) {
                            0 -> {
                                reply(Framing.encode(Framing.DATA, sid, """{"ok":false,"error":"expired"}""" .plus("\n").toByteArray()))
                                reply(Framing.encode(Framing.EOF, sid, ByteArray(0)))
                            }
                            1 -> {
                                reply(Framing.encode(Framing.DATA, sid, """{"ok":true,"label":"AndroidTest"}""" .plus("\n").toByteArray()))
                                reply(Framing.encode(Framing.EOF, sid, ByteArray(0)))
                            }
                            2 -> {
                                // Drop connection immediately after receiving request -> ambiguous -> Pending.
                                reply(Framing.encode(Framing.EOF, sid, ByteArray(0)))
                            }
                        }
                    }
                }
                client.setP2pTransport(transport)

                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    // 1. Definite rejection deletes provisional device key and leaves registry empty.
                    mode.set(0)
                    val stages = CopyOnWriteArrayList<P2pRedeemStage>()
                    try {
                        model.redeemP2pInvite(validCode, "RejectedBox", "Angelo", makeActive = true) {
                            stages.add(it)
                        }
                        fail("expected expired invite rejection")
                    } catch (e: Throwable) {
                        assertTrue("unexpected error: ${e.message}", e.message?.contains("expired", ignoreCase = true) == true)
                    }
                    assertTrue(stages.contains(P2pRedeemStage.CREATING_IDENTITY))
                    assertTrue(stages.contains(P2pRedeemStage.REDEEMING))
                    assertTrue("provisional key must be deleted on definite rejection", store.map.isEmpty())
                    assertTrue(model.gateways.value.isEmpty())

                    // 2. Successful pairing saves key in secret store and gateway in registry.
                    mode.set(1)
                    val outcome = model.redeemP2pInvite(validCode, "PairedBox", "Angelo", makeActive = true)
                    assertTrue("expected Paired, got $outcome", outcome is P2pRedeemOutcome.Paired)
                    val paired = (outcome as P2pRedeemOutcome.Paired).gateway
                    assertEquals("PairedBox", paired.name)
                    assertEquals("p2p", paired.mode)
                    assertEquals("AndroidTest", paired.p2pLabel)
                    assertFalse(paired.p2pPending)
                    assertNotNull(paired.p2pDeviceKeyId)
                    assertNotNull(paired.p2pDevicePublicKey)
                    assertTrue(store.map.containsKey("p2p-key/${paired.p2pDeviceKeyId}"))

                    // 3. Backgrounding with no active work suspends P2P; foregrounding resumes it.
                    model.onBackground()
                    withTimeout(3_000) {
                        while (transport.suspendCalls.get() < 1) delay(20)
                    }
                    assertEquals(1, transport.suspendCalls.get())

                    model.onForeground()
                    withTimeout(3_000) {
                        while (transport.resumeCalls.get() < 1) delay(20)
                    }
                    assertTrue(transport.resumeCalls.get() >= 1)

                    // 4. Removing the P2P gateway deletes its device key from SecretStore (N7).
                    val keyId = paired.p2pDeviceKeyId!!
                    model.removeGateway(paired.id)
                    assertNull(store.map["p2p-key/$keyId"])

                    // 5. Ambiguous drop after request sent saves gateway with p2pPending = true.
                    mode.set(2)
                    val pendingOutcome = model.redeemP2pInvite(validCode, "PendingBox", "Angelo", makeActive = false)
                    assertTrue("expected Pending, got $pendingOutcome", pendingOutcome is P2pRedeemOutcome.Pending)
                    val pendingGw = (pendingOutcome as P2pRedeemOutcome.Pending).gateway
                    assertTrue(pendingGw.p2pPending)
                    assertTrue(store.map.containsKey("p2p-key/${pendingGw.p2pDeviceKeyId}"))
                } finally {
                    model.close()
                    manager.close()
                }
                assertTrue("shutdownP2p must terminate transport", transport.shutdownCalls.get() >= 1)
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun lifecycleRaceNetworkChangedWhileSuspendedAndBackgroundForegroundSerialization() {
        val (validCode, _) = readFirstValidInviteVector()
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-lifecycle-race")
                val manager = GatewayRegistry.open(dir, store)
                val client = HermesClient(manager)

                val delaySuspendAck = AtomicBoolean(false)
                val isCurrentlySuspended = AtomicBoolean(false)
                val transport = object : P2pTransport {
                    @Volatile var sink: P2pInboundSink? = null
                    val gen = AtomicLong(0)
                    val decoder = Framing.Decoder()
                    val suspendCalls = AtomicInteger(0)
                    val resumeCalls = AtomicInteger(0)
                    val ipcResumeFrames = AtomicInteger(0)

                    override fun attachSink(sink: P2pInboundSink) { this.sink = sink }

                    override fun ensureStarted(): ULong {
                        if (gen.get() == 0L) {
                            gen.set(1L)
                            sink?.onIpcBytes(1uL, Framing.control("""{"op":"ready","proto":1}"""))
                        }
                        return gen.get().toULong()
                    }

                    override fun sendIpc(generation: ULong, data: ByteArray) {
                        for (f in decoder.push(data)) {
                            if (f.type == Framing.CONTROL) {
                                val json = f.payload.toString(Charsets.UTF_8)
                                when {
                                    "\"op\":\"open\"" in json -> {
                                        val reqId = Regex(""""req_id"\s*:\s*(\d+)""").find(json)!!.groupValues[1].toInt()
                                        val sid = Regex(""""stream_id"\s*:\s*(\d+)""").find(json)!!.groupValues[1].toInt()
                                        val targetKey = Regex(""""target_key"\s*:\s*"([0-9a-f]{64})"""").find(json)!!.groupValues[1]
                                        sink?.onIpcBytes(
                                            generation,
                                            Framing.control("""{"op":"opened","proto":1,"req_id":$reqId,"stream_id":$sid,"remote_key":"$targetKey"}"""),
                                        )
                                    }
                                    "\"op\":\"suspend\"" in json -> {
                                        if (!delaySuspendAck.get()) {
                                            val reqId = Regex(""""req_id"\s*:\s*(\d+)""").find(json)?.groupValues?.get(1)
                                            val ack = if (reqId != null) """{"op":"suspended","proto":1,"req_id":$reqId}""" else """{"op":"suspended","proto":1}"""
                                            sink?.onIpcBytes(generation, Framing.control(ack))
                                        }
                                    }
                                    "\"op\":\"resume\"" in json -> {
                                        ipcResumeFrames.incrementAndGet()
                                        val reqId = Regex(""""req_id"\s*:\s*(\d+)""").find(json)?.groupValues?.get(1)
                                        val ack = if (reqId != null) """{"op":"resumed","proto":1,"req_id":$reqId}""" else """{"op":"resumed","proto":1}"""
                                        sink?.onIpcBytes(generation, Framing.control(ack))
                                    }
                                }
                            } else if (f.type == Framing.DATA) {
                                sink?.onIpcBytes(
                                    generation,
                                    Framing.encode(Framing.DATA, f.streamId, """{"ok":true,"label":"RaceDev"}""".plus("\n").toByteArray()),
                                )
                                sink?.onIpcBytes(generation, Framing.encode(Framing.EOF, f.streamId, ByteArray(0)))
                            }
                        }
                    }

                    override fun terminate(generation: ULong) { gen.compareAndSet(generation.toLong(), 0L) }
                    override fun suspend() { suspendCalls.incrementAndGet(); isCurrentlySuspended.set(true) }
                    override fun resume() { resumeCalls.incrementAndGet(); isCurrentlySuspended.set(false) }
                    override fun shutdown() { gen.set(0L) }
                }
                client.setP2pTransport(transport)

                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    val outcome = model.redeemP2pInvite(validCode, "RaceBox", "Angelo", makeActive = true)
                    assertTrue(outcome is P2pRedeemOutcome.Paired)

                    // 1. Background -> suspended, then network change in background MUST NOT resume P2P (Item D).
                    model.onBackground()
                    withTimeout(3_000) {
                        while (!isCurrentlySuspended.get()) delay(20)
                    }
                    val resumesBefore = transport.resumeCalls.get()
                    val ipcResumesBefore = transport.ipcResumeFrames.get()
                    model.onNetworkChanged()
                    delay(150)
                    assertTrue("network change while suspended must leave P2P suspended", isCurrentlySuspended.get())
                    assertEquals(resumesBefore, transport.resumeCalls.get())
                    assertEquals(ipcResumesBefore, transport.ipcResumeFrames.get())

                    // 2. Rapid background (delayed suspend ack) followed immediately by foreground MUST end Active!
                    model.onForeground()
                    withTimeout(3_000) {
                        while (isCurrentlySuspended.get()) delay(20)
                    }
                    val resumesBeforeRace = transport.resumeCalls.get()
                    delaySuspendAck.set(true)
                    model.onBackground()
                    delay(25)
                    model.onForeground()
                    // Deterministically wait for the foreground resume transition (no fixed sleep race, Item 21).
                    withTimeout(3_000) {
                        while (transport.resumeCalls.get() <= resumesBeforeRace) delay(15)
                    }
                    assertFalse("foreground after slow background suspend must end Active, not suspended", isCurrentlySuspended.get())
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun kotlinLifecycleMutexSerializesCallsGatewaysObserverAndBotScreensKeepP2pAlive() {
        val (_, _) = readFirstValidInviteVector()
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-kotlin-lifecycle")
                val manager = GatewayRegistry.open(dir, store)
                val baseClient = HermesClient(manager)

                val suspendStarted = CompletableDeferred<Unit>()
                val releaseSuspend = CompletableDeferred<Unit>()
                val inFlight = AtomicInteger(0)
                val maxConcurrent = AtomicInteger(0)
                val events = CopyOnWriteArrayList<String>()
                var gateFirstSuspend = true

                // Fake client delegating to real baseClient EXCEPT lifecycle methods, so this test
                // directly verifies Kotlin's `p2pLifecycleMutex` / `p2pLifecycleSeq` (Item 21) and
                // `_gateways` / `chat.screens` observers (Items 8, 14) without relying on Rust's hub!
                val fakeClient = object : HermesClientInterface by baseClient {
                    override suspend fun p2pSuspend() {
                        val cur = inFlight.incrementAndGet()
                        maxConcurrent.updateAndGet { maxOf(it, cur) }
                        events.add("suspend:start")
                        try {
                            if (gateFirstSuspend) {
                                gateFirstSuspend = false
                                suspendStarted.complete(Unit)
                                releaseSuspend.await()
                            }
                            events.add("suspend:end")
                        } finally {
                            inFlight.decrementAndGet()
                        }
                    }

                    override suspend fun p2pResume() {
                        val cur = inFlight.incrementAndGet()
                        maxConcurrent.updateAndGet { maxOf(it, cur) }
                        events.add("resume")
                        inFlight.decrementAndGet()
                    }

                    override suspend fun appForegrounded() {
                        val cur = inFlight.incrementAndGet()
                        maxConcurrent.updateAndGet { maxOf(it, cur) }
                        events.add("foreground")
                        inFlight.decrementAndGet()
                    }
                }

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    // Round-3 Item 9: backgrounding even BEFORE any P2P gateway is loaded MUST suspend P2P
                    // immediately (worklet may already be running or cold-started), and Kotlin's
                    // `p2pLifecycleMutex` MUST prevent concurrent `appForegrounded()` until suspend finishes!
                    model.onBackground()
                    withTimeout(3_000) { suspendStarted.await() }

                    // Trigger `onForeground()` while `p2pSuspend()` is in flight: Kotlin's
                    // `p2pLifecycleMutex` MUST prevent concurrent `appForegrounded()` until suspend finishes!
                    model.onForeground()
                    delay(40)
                    assertEquals(1, maxConcurrent.get())
                    assertFalse("appForegrounded must wait for p2pLifecycleMutex", events.contains("foreground"))

                    releaseSuspend.complete(Unit)
                    withTimeout(3_000) {
                        while (!events.contains("foreground")) delay(15)
                    }
                    assertEquals(1, maxConcurrent.get())
                    assertTrue(events.indexOf("suspend:end") < events.indexOf("foreground"))

                    // Now add a P2P gateway and verify BotScreen keep-alive.
                    val p2pGw = GatewayConfig(
                        id = "gw-p2p-obs",
                        name = "ObserverBox",
                        endpoint = "ws://hermes-p2p.invalid/api/ws",
                        authToken = null,
                        operatorName = "Angelo",
                        isActive = true,
                        mode = "p2p",
                        sshHost = null,
                        sshUser = null,
                        sshPort = null,
                        sshKeyPath = null,
                        sshRemotePort = null,
                        credentialKind = "session_token",
                        p2pServerKey = "aa".repeat(32),
                        p2pDeviceKeyId = "k-obs",
                        p2pDevicePublicKey = "bb".repeat(32),
                        p2pLabel = "ObsDev",
                        p2pPending = false,
                    )
                    manager.addGateway(p2pGw)
                    model.reloadGateways()

                    // Item 8: an open BotScreen keeps P2P alive even when `onBackground()` is called,
                    // and closing the BotScreen suspends P2P!
                    val screenKey = BotScreenKey("gw-p2p-obs", "default")
                    model.chat.screens.opened(screenKey)
                    val suspendsBeforeScreenBg = events.count { it == "suspend:start" }
                    model.onBackground()
                    delay(60)
                    assertEquals(
                        "open BotScreen must prevent P2P suspend",
                        suspendsBeforeScreenBg,
                        events.count { it == "suspend:start" },
                    )
                    model.chat.screens.closed(screenKey)
                    withTimeout(3_000) {
                        while (events.count { it == "suspend:start" } <= suspendsBeforeScreenBg) delay(15)
                    }
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun startP2pRedeemIgnoresLateStagesAndPreservesPairedOnReloadFailure() {
        val (validCode, _) = readFirstValidInviteVector()
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-redeem-state")
                val manager = GatewayRegistry.open(dir, store)
                val baseClient = HermesClient(manager)

                val savedGw = GatewayConfig(
                    id = "gw-paired-ui",
                    name = "PairedUI",
                    endpoint = "ws://hermes-p2p.invalid/api/ws",
                    authToken = null,
                    operatorName = "Angelo",
                    isActive = true,
                    mode = "p2p",
                    sshHost = null,
                    sshUser = null,
                    sshPort = null,
                    sshKeyPath = null,
                    sshRemotePort = null,
                    credentialKind = "session_token",
                    p2pServerKey = "aa".repeat(32),
                    p2pDeviceKeyId = "k-ui",
                    p2pDevicePublicKey = "bb".repeat(32),
                    p2pLabel = "UiDev",
                    p2pPending = false,
                )
                var capturedListener: P2pRedeemListener? = null
                val fakeClient = object : HermesClientInterface by baseClient {
                    override suspend fun redeemP2pInvite(
                        inviteCode: String,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome {
                        capturedListener = listener
                        listener.onStage(P2pRedeemStage.CONNECTING)
                        return P2pRedeemOutcome.Paired(savedGw)
                    }
                }

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    // Round-3 Item 10 (Claude finding 8): force `reloadGateways()` to fail inside
                    // `redeemP2pInvite`'s finally block -> `startP2pRedeem` MUST still report `Paired`!
                    model.gatewayListReader = { throw java.io.IOException("simulated registry read failure") }
                    val job = model.startP2pRedeem(validCode, "PairedUI", "Angelo", makeActive = true)
                    job.join()
                    assertTrue(
                        "expected Paired state even when reloadGateways throws, got ${model.p2pRedeemState.value}",
                        model.p2pRedeemState.value is AppModel.P2pRedeemState.Paired,
                    )

                    // Item 15: a late `onStage` callback arriving AFTER completion must NEVER overwrite Paired!
                    capturedListener?.onStage(P2pRedeemStage.REDEEMING)
                    delay(40)
                    assertTrue(
                        "late onStage must not overwrite Paired, got ${model.p2pRedeemState.value}",
                        model.p2pRedeemState.value is AppModel.P2pRedeemState.Paired,
                    )

                    // Clearing resets terminal state to Idle; late stage still ignored!
                    model.clearP2pRedeemState()
                    assertEquals(AppModel.P2pRedeemState.Idle, model.p2pRedeemState.value)
                    capturedListener?.onStage(P2pRedeemStage.SAVING)
                    delay(40)
                    assertEquals(AppModel.P2pRedeemState.Idle, model.p2pRedeemState.value)

                    // Round-3 Item 9: `redeemP2pInvite` finally block MUST rethrow CancellationException!
                    model.gatewayListReader = { throw kotlinx.coroutines.CancellationException("cancelled reload") }
                    var sawCancellation = false
                    try {
                        model.redeemP2pInvite(validCode, "PairedUI", "Angelo", makeActive = true)
                    } catch (_: kotlinx.coroutines.CancellationException) {
                        sawCancellation = true
                    }
                    assertTrue("redeemP2pInvite must rethrow CancellationException from reloadGateways", sawCancellation)
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun performConnectKeepsConnectedOnReloadErrorAndHeadlessStartSuspendsP2pBeforeConnect() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-r3-item9")
                val manager = GatewayRegistry.open(dir, store)
                val baseClient = HermesClient(manager)

                val pendingGw = GatewayConfig(
                    id = "gw-p2p-pending",
                    name = "PendingBox",
                    endpoint = "ws://hermes-p2p.invalid/api/ws",
                    authToken = null,
                    operatorName = "Angelo",
                    isActive = true,
                    mode = "p2p",
                    sshHost = null,
                    sshUser = null,
                    sshPort = null,
                    sshKeyPath = null,
                    sshRemotePort = null,
                    credentialKind = "session_token",
                    p2pServerKey = "aa".repeat(32),
                    p2pDeviceKeyId = "k-pend",
                    p2pDevicePublicKey = "bb".repeat(32),
                    p2pLabel = "PendDev",
                    p2pPending = true,
                )
                manager.addGateway(pendingGw)

                val events = CopyOnWriteArrayList<String>()
                val fakeClient = object : HermesClientInterface by baseClient {
                    override suspend fun p2pSuspend() {
                        events.add("p2pSuspend")
                    }
                    override suspend fun p2pResume() {
                        events.add("p2pResume")
                    }
                    override suspend fun appForegrounded() {
                        events.add("appForegrounded")
                    }
                    override suspend fun connect(gatewayId: String) {
                        events.add("connect:$gatewayId")
                    }
                }

                // 1. Cold/headless start (`initiallyActive = false`): must start backgrounded,
                //    call `p2pSuspend()` BEFORE `connectAll()`, and NOT dial P2P while suspended!
                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    initiallyActive = false,
                )
                try {
                    withTimeout(3_000) {
                        while (!events.contains("p2pSuspend")) delay(15)
                    }
                    delay(60)
                    assertFalse("headless start must keep appActive = false", model.isAppActive)
                    assertFalse(
                        "headless start must NOT dial P2P gateway while backgrounded; events=$events",
                        events.contains("connect:gw-p2p-pending"),
                    )

                    // 2. Foregrounding resumes P2P, and connecting a `p2pPending = true` gateway whose
                    //    follow-up `reloadGateways()` throws MUST stay `Connected` (NOT `Failed`)!
                    model.onForeground()
                    withTimeout(3_000) {
                        while (!events.contains("appForegrounded")) delay(15)
                    }
                    model.gatewayListReader = { throw java.io.IOException("disk busy") }
                    model.connect("gw-p2p-pending")
                    withTimeout(3_000) {
                        while (model.stateFor("gw-p2p-pending") !is ConnectionState.Connected) {
                            if (model.stateFor("gw-p2p-pending") is ConnectionState.Failed) {
                                fail("performConnect turned Connected into ${model.stateFor("gw-p2p-pending")} on reload error!")
                            }
                            delay(15)
                        }
                    }
                    delay(40)
                    assertEquals(ConnectionState.Connected, model.stateFor("gw-p2p-pending"))
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun headlessInitFromIoThreadConfinesP2pLifecycleSyncToMainDispatcher() {
        val mainThreadName = "p2p-test-main"
        val ioThreadName = "p2p-test-io"
        val mainExec = Executors.newSingleThreadExecutor { r -> Thread(r, mainThreadName) }
        val ioExec = Executors.newSingleThreadExecutor { r -> Thread(r, ioThreadName) }
        val mainDispatcher = mainExec.asCoroutineDispatcher()
        val ioDispatcher = ioExec.asCoroutineDispatcher()
        try {
            runBlocking(ioDispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-r4-item9-thread")
                val manager = GatewayRegistry.open(dir, store)
                val baseClient = HermesClient(manager)

                val suspendThreads = CopyOnWriteArrayList<String>()
                val dialed = CopyOnWriteArrayList<String>()
                val fakeClient = object : HermesClientInterface by baseClient {
                    override suspend fun p2pSuspend() {
                        suspendThreads.add(Thread.currentThread().name)
                    }
                    override suspend fun p2pResume() {}
                    override suspend fun appForegrounded() {}
                    override suspend fun connect(gatewayId: String) {
                        dialed.add(gatewayId)
                    }
                }
                manager.addGateway(
                    GatewayConfig(
                        id = "gw-headless-io",
                        name = "HeadlessBox",
                        endpoint = "ws://hermes-p2p.invalid/api/ws",
                        authToken = null,
                        operatorName = "Angelo",
                        isActive = true,
                        mode = "p2p",
                        sshHost = null,
                        sshUser = null,
                        sshPort = null,
                        sshKeyPath = null,
                        sshRemotePort = null,
                        credentialKind = "session_token",
                        p2pServerKey = "aa".repeat(32),
                        p2pDeviceKeyId = "k-hl",
                        p2pDevicePublicKey = "bb".repeat(32),
                        p2pLabel = "HlDev",
                        p2pPending = false,
                    ),
                )

                // Block mainDispatcher on a latch while constructing AppModel on ioDispatcher
                // (matching HermesApplication.onCreate) so any unsafe IO-thread mutation of
                // `desiredP2pSuspended` / `p2pLifecycleSeq` / `appActive` is caught deterministically (Delta 3)!
                val mainBlocked = java.util.concurrent.CountDownLatch(1)
                val releaseMain = java.util.concurrent.CountDownLatch(1)
                mainExec.execute {
                    mainBlocked.countDown()
                    releaseMain.await(5, java.util.concurrent.TimeUnit.SECONDS)
                }
                assertTrue(
                    "main thread must block before AppModel construction",
                    mainBlocked.await(2, java.util.concurrent.TimeUnit.SECONDS),
                )

                assertTrue(
                    "test must construct AppModel from ioDispatcher, was ${Thread.currentThread().name}",
                    Thread.currentThread().name.startsWith(ioThreadName),
                )
                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = mainDispatcher,
                    ioDispatcher = ioDispatcher,
                    initiallyActive = false,
                )
                try {
                    // While mainDispatcher is STILL blocked, ZERO lifecycle state mutations may have
                    // happened on the IO thread!
                    assertEquals(
                        "p2pLifecycleSeq must NOT be mutated on IO thread during AppModel.init",
                        0L,
                        model.p2pLifecycleSeqForTest,
                    )
                    assertFalse(
                        "desiredP2pSuspended must NOT be mutated on IO thread during AppModel.init",
                        model.desiredP2pSuspendedForTest,
                    )
                    assertTrue(
                        "appActive must NOT be mutated on IO thread during AppModel.init",
                        model.isAppActive,
                    )

                    // Release mainDispatcher -> headless suspend now runs strictly on mainDispatcher
                    // BEFORE connectAll(), and P2P gateway is NOT dialed!
                    releaseMain.countDown()
                    withTimeout(3_000) {
                        while (suspendThreads.isEmpty()) delay(15)
                    }
                    delay(60)
                    assertTrue("mainDispatcher must advance p2pLifecycleSeq", model.p2pLifecycleSeqForTest >= 1L)
                    assertTrue("mainDispatcher must mark desiredP2pSuspended = true", model.desiredP2pSuspendedForTest)
                    assertFalse("mainDispatcher must mark appActive = false", model.isAppActive)
                    assertEquals(1, suspendThreads.size)
                    assertTrue(
                        "initial headless p2pSuspend must run on mainDispatcher, not IO thread; got $suspendThreads",
                        suspendThreads.all { it.startsWith(mainThreadName) },
                    )
                    assertTrue(
                        "headless start must not dial P2P gateway while suspended; dialed=$dialed",
                        dialed.isEmpty(),
                    )
                } finally {
                    releaseMain.countDown()
                    kotlinx.coroutines.withContext(mainDispatcher) { model.close() }
                    manager.close()
                }
            }
        } finally {
            mainDispatcher.close()
            ioDispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun backgroundingDuringInFlightP2pRedemptionDoesNotSuspendHyperDhtUntilDone() {
        val (validCode, _) = readFirstValidInviteVector()
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-redeem-bg")
                val manager = GatewayRegistry.open(dir, store)
                val coreClient = HermesClient(manager)
                val redeemGate = CompletableDeferred<Unit>()
                val redeemStarted = CompletableDeferred<Unit>()
                val suspendCalls = AtomicInteger(0)

                val fakeClient = object : HermesClientInterface by coreClient {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun p2pSuspend() {
                        suspendCalls.incrementAndGet()
                    }
                    override suspend fun p2pResume() = Unit
                    override suspend fun redeemP2pInvite(
                        inviteCode: String,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome {
                        listener.onStage(P2pRedeemStage.CONNECTING)
                        redeemStarted.complete(Unit)
                        redeemGate.await()
                        val gw = GatewayConfig(
                            id = "p2p-new",
                            name = gatewayName ?: "Paired",
                            endpoint = "p2p://abcd",
                            authToken = null,
                            operatorName = operatorName,
                            isActive = makeActive,
                            mode = "p2p",
                            sshHost = null,
                            sshUser = null,
                            sshPort = null,
                            sshKeyPath = null,
                            sshRemotePort = null,
                            credentialKind = "session_token",
                            p2pServerKey = "aa".repeat(32),
                            p2pDeviceKeyId = "dev-key-1",
                        )
                        return P2pRedeemOutcome.Paired(gw)
                    }
                }

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    model.startP2pRedeem(validCode, "Paired", "Angelo", makeActive = true)
                    withTimeout(5_000) { redeemStarted.await() }
                    assertTrue(model.p2pRedeemState.value is AppModel.P2pRedeemState.InProgress)

                    // Backgrounding while invite redemption is in progress must NOT suspend HyperDHT.
                    model.onBackground()
                    delay(60)
                    assertFalse("must stay awake while pairing", model.desiredP2pSuspendedForTest)
                    assertEquals(0, suspendCalls.get())

                    // Once redemption finishes while still backgrounded, HyperDHT suspends cleanly.
                    redeemGate.complete(Unit)
                    withTimeout(5_000) {
                        while (model.p2pRedeemState.value !is AppModel.P2pRedeemState.Paired) delay(15)
                    }
                    withTimeout(5_000) {
                        while (suspendCalls.get() == 0) delay(15)
                    }
                    assertTrue("should suspend once pairing finishes in background", model.desiredP2pSuspendedForTest)
                    assertEquals(1, suspendCalls.get())
                } finally {
                    redeemGate.complete(Unit)
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 15_000)
    fun gatewayMayNeedLocalNetworkSkipsP2pAndChecksSshHost() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("p2p-local-net")
                val manager = GatewayRegistry.open(dir, InMemorySecretStore())
                val client = HermesClient(manager)
                var resolverCalls = 0
                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = {
                        resolverCalls++
                        emptyArray()
                    },
                )
                try {
                    val p2pGw = GatewayConfig(
                        id = "g-p2p", name = "P2P", endpoint = "ws://192.168.1.50:8642/api/ws",
                        authToken = null, operatorName = "Op", isActive = false, mode = "p2p",
                        sshHost = null, sshUser = null, sshPort = null, sshKeyPath = null, sshRemotePort = null,
                        credentialKind = "session_token",
                    )
                    val sshLanGw = p2pGw.copy(
                        id = "g-ssh-lan", mode = "ssh", endpoint = "ws://127.0.0.1:8642/api/ws",
                        sshHost = "192.168.1.10", sshUser = "root",
                    )
                    val sshIpv6LanGw = sshLanGw.copy(id = "g-ssh-v6", sshHost = "fe80::1")
                    val sshPublicGw = sshLanGw.copy(id = "g-ssh-pub", sshHost = "8.8.8.8")
                    val directLanGw = p2pGw.copy(id = "g-dir-lan", mode = "remote", endpoint = "ws://192.168.1.5:8642/api/ws")

                    assertFalse(model.gatewayMayNeedLocalNetwork(p2pGw))
                    assertEquals("P2P must never trigger DNS resolution", 0, resolverCalls)
                    assertTrue(model.gatewayMayNeedLocalNetwork(sshLanGw))
                    assertTrue(model.gatewayMayNeedLocalNetwork(sshIpv6LanGw))
                    assertFalse(model.gatewayMayNeedLocalNetwork(sshPublicGw))
                    assertTrue(model.gatewayMayNeedLocalNetwork(directLanGw))
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 15_000)
    fun removeGatewayStorageErrorKeepsGatewayListedAndAllowsRetry() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("p2p-remove-storage-err")
                val failDelete = AtomicBoolean(true)
                val backing = InMemorySecretStore()
                val flakyStore = object : SecretStore {
                    override fun read(name: String): ByteArray? = backing.read(name)
                    override fun write(name: String, value: ByteArray) = backing.write(name, value)
                    override fun delete(name: String) {
                        if (failDelete.get()) {
                            throw tech.route.angelos.android.core.SecretStoreException.Failed("Keystore locked")
                        }
                        backing.delete(name)
                    }
                }
                val manager = GatewayRegistry.open(dir, flakyStore)
                val coreClient = HermesClient(manager)
                val client = object : tech.route.angelos.android.core.HermesClientInterface by coreClient {
                    override suspend fun connect(gatewayId: String) = Unit
                }
                val gw = GatewayConfig(
                    id = "g-p2p-rm",
                    name = "Studio P2P",
                    endpoint = "p2p://${"11".repeat(32)}",
                    authToken = null,
                    operatorName = "Angelo",
                    isActive = true,
                    mode = "p2p",
                    sshHost = null,
                    sshUser = null,
                    sshPort = null,
                    sshKeyPath = null,
                    sshRemotePort = null,
                    credentialKind = "session_token",
                    p2pServerKey = "11".repeat(32),
                    p2pDeviceKeyId = "g-p2p-rm",
                    p2pDevicePublicKey = "22".repeat(32),
                    p2pLabel = "Studio",
                    p2pPending = false,
                )
                flakyStore.write("p2p-key/g-p2p-rm", ByteArray(32) { 0x42 })
                manager.addGateway(gw)
                val model = AppModel(
                    manager = manager,
                    client = client,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    model.reloadGateways()
                    assertEquals(listOf("g-p2p-rm"), model.gateways.value.map { it.id })
                    val caught = try {
                        model.removeGateway("g-p2p-rm")
                        null
                    } catch (e: tech.route.angelos.android.core.HermesException.Storage) {
                        e
                    }
                    assertNotNull("Keystore delete failure must propagate as Storage error", caught)
                    assertEquals(
                        "Failed removal must keep the gateway listed for retry",
                        listOf("g-p2p-rm"),
                        model.gateways.value.map { it.id },
                    )
                    assertNotNull(manager.getGateway("g-p2p-rm"))

                    // Once Keystore unlocks, retrying removeGateway succeeds and clears the list.
                    failDelete.set(false)
                    model.removeGateway("g-p2p-rm")
                    assertTrue(model.gateways.value.isEmpty())
                    assertNull(manager.getGateway("g-p2p-rm"))
                    assertNull(backing.read("p2p-key/g-p2p-rm"))
                } finally {
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun backgroundGraceUsesElapsedClockChecksLivenessWithinGraceAndHandlesDeepSleepAndResumeReconciliation() {
        assertEquals(120_000L, AppModel.P2P_BACKGROUND_GRACE_MS)
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-grace-timer")
                val manager = GatewayRegistry.open(dir, store)
                val coreClient = HermesClient(manager)

                var nowMs = 1_000L
                val delayRequests = CopyOnWriteArrayList<Long>()
                var pendingWake = CompletableDeferred<Unit>()
                var delayEntered = CompletableDeferred<Unit>()

                val suspendCalls = AtomicInteger(0)
                val foregroundCalls = AtomicInteger(0)
                val connectCalls = ConcurrentHashMap<String, AtomicInteger>()
                val coreStatuses = ConcurrentHashMap<String, ConnectionStatus>()
                var foregroundGate: CompletableDeferred<Unit>? = null
                var foregroundStarted: CompletableDeferred<Unit>? = null

                val fakeClient = object : HermesClientInterface by coreClient {
                    override fun connectionStatus(gatewayId: String): ConnectionStatus =
                        coreStatuses[gatewayId] ?: ConnectionStatus.Disconnected

                    override fun isConnected(gatewayId: String): Boolean =
                        coreStatuses[gatewayId] is ConnectionStatus.Connected

                    override suspend fun connect(gatewayId: String) {
                        connectCalls.computeIfAbsent(gatewayId) { AtomicInteger(0) }.incrementAndGet()
                        coreStatuses[gatewayId] = ConnectionStatus.Connected
                    }

                    override fun disconnect(gatewayId: String) {
                        coreStatuses[gatewayId] = ConnectionStatus.Disconnected
                    }

                    override suspend fun p2pSuspend() {
                        suspendCalls.incrementAndGet()
                    }

                    override suspend fun p2pResume() = Unit

                    override suspend fun appForegrounded() {
                        foregroundCalls.incrementAndGet()
                        foregroundStarted?.complete(Unit)
                        foregroundGate?.await()
                    }
                }

                fun makeP2pGw(id: String, active: Boolean) = GatewayConfig(
                    id = id,
                    name = id,
                    endpoint = "ws://hermes-p2p.invalid/api/ws",
                    authToken = null,
                    operatorName = "Angelo",
                    isActive = active,
                    mode = "p2p",
                    sshHost = null,
                    sshUser = null,
                    sshPort = null,
                    sshKeyPath = null,
                    sshRemotePort = null,
                    credentialKind = "session_token",
                    p2pServerKey = "aa".repeat(32),
                    p2pDeviceKeyId = "k-$id",
                    p2pDevicePublicKey = "bb".repeat(32),
                    p2pLabel = "GraceDev",
                    p2pPending = false,
                )
                manager.addGateway(makeP2pGw("gw-alive", active = true))
                manager.addGateway(makeP2pGw("gw-dead", active = false))

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    clockMs = { nowMs },
                    delayMs = { ms ->
                        delayRequests.add(ms)
                        delayEntered.complete(Unit)
                        pendingWake.await()
                    },
                )
                try {
                    withTimeout(3_000) {
                        while (model.stateFor("gw-alive") != ConnectionState.Connected ||
                            model.stateFor("gw-dead") != ConnectionState.Connected
                        ) {
                            delay(15)
                        }
                    }
                    val aliveAfterStart = connectCalls["gw-alive"]!!.get()
                    val deadAfterStart = connectCalls["gw-dead"]!!.get()

                    // 1. Backgrounding starts the 2-minute grace timer without suspending P2P.
                    model.onBackground()
                    withTimeout(3_000) { delayEntered.await() }
                    assertEquals(listOf(AppModel.P2P_BACKGROUND_GRACE_MS), delayRequests)
                    assertTrue(model.isP2pGracePendingForTest)
                    assertFalse(model.desiredP2pSuspendedForTest)
                    assertEquals(0, suspendCalls.get())

                    // Halfway through (60 s): clock has not reached deadline, so P2P stays alive!
                    nowMs += 60_000L
                    delayEntered = CompletableDeferred()
                    val firstWake = pendingWake
                    pendingWake = CompletableDeferred()
                    firstWake.complete(Unit)
                    withTimeout(3_000) { delayEntered.await() }
                    assertEquals(60_000L, delayRequests.last())
                    assertEquals(0, suspendCalls.get())

                    // 2. Returning within grace STILL calls appForegrounded() (cheap 2 s ping),
                    //    with ZERO "Reconnecting…" flicker and ZERO redial when sockets stayed alive!
                    val fgStarted1 = CompletableDeferred<Unit>()
                    val fgGate1 = CompletableDeferred<Unit>()
                    foregroundStarted = fgStarted1
                    foregroundGate = fgGate1
                    model.onForeground()
                    withTimeout(3_000) { fgStarted1.await() }
                    assertFalse(model.isP2pGracePendingForTest)
                    assertEquals(0, suspendCalls.get())
                    assertEquals(
                        "within-grace return must not flicker overlay while sockets are alive",
                        ConnectionState.Connected,
                        model.stateFor("gw-alive"),
                    )
                    fgGate1.complete(Unit)
                    delay(40)
                    assertEquals(1, foregroundCalls.get())
                    assertEquals(aliveAfterStart, connectCalls["gw-alive"]!!.get())
                    assertEquals(deadAfterStart, connectCalls["gw-dead"]!!.get())

                    // 2b. Within grace when a socket silently died (core reports Disconnected):
                    //     appForegrounded() + reconciliation catches it and redials gw-dead while
                    //     leaving gw-alive untouched!
                    delayEntered = CompletableDeferred()
                    pendingWake = CompletableDeferred()
                    model.onBackground()
                    withTimeout(3_000) { delayEntered.await() }
                    nowMs += 5_000L // still well within 2-minute grace
                    coreStatuses["gw-dead"] = ConnectionStatus.Disconnected
                    foregroundStarted = null
                    foregroundGate = null
                    model.onForeground()
                    withTimeout(3_000) {
                        while (connectCalls["gw-dead"]!!.get() < deadAfterStart + 1 ||
                            model.stateFor("gw-dead") != ConnectionState.Connected
                        ) {
                            delay(15)
                        }
                    }
                    assertEquals(2, foregroundCalls.get())
                    assertEquals(aliveAfterStart, connectCalls["gw-alive"]!!.get())

                    // 3. Deep sleep / Doze: p2pGraceJob is STILL active (delay paused in Doze),
                    //    but elapsedRealtime clock jumped 3 hours past the 2-minute deadline!
                    //    onForeground() must detect overdue grace by clockMs, show calm Reconnecting,
                    //    call appForegrounded(), and redial any socket core reports Disconnected!
                    delayEntered = CompletableDeferred()
                    pendingWake = CompletableDeferred()
                    model.onBackground()
                    withTimeout(3_000) { delayEntered.await() }
                    assertTrue(model.isP2pGracePendingForTest)
                    nowMs += 3 * 60 * 60 * 1_000L // 3 hours of deep sleep while coroutine never woke
                    coreStatuses["gw-dead"] = ConnectionStatus.Disconnected

                    val fgStarted2 = CompletableDeferred<Unit>()
                    val fgGate2 = CompletableDeferred<Unit>()
                    foregroundStarted = fgStarted2
                    foregroundGate = fgGate2
                    model.onForeground()
                    withTimeout(3_000) { fgStarted2.await() }
                    assertTrue(
                        "overdue deep-sleep return must show calm Reconnecting while checking sockets",
                        model.stateFor("gw-alive") is ConnectionState.Reconnecting,
                    )
                    fgGate2.complete(Unit)
                    withTimeout(3_000) {
                        while (model.stateFor("gw-alive") != ConnectionState.Connected ||
                            model.stateFor("gw-dead") != ConnectionState.Connected
                        ) {
                            delay(15)
                        }
                    }
                    assertEquals(3, foregroundCalls.get())
                    assertEquals(aliveAfterStart, connectCalls["gw-alive"]!!.get())
                    assertEquals(
                        "core Disconnected must NEVER map to Connected — it must redial",
                        deadAfterStart + 2,
                        connectCalls["gw-dead"]!!.get(),
                    )

                    // 4. Full grace expiry -> suspends P2P -> superseded foreground reconciles EVERY
                    //    gateway cleanly from core status without staying stuck on Reconnecting!
                    delayEntered = CompletableDeferred()
                    pendingWake = CompletableDeferred()
                    model.onBackground()
                    withTimeout(3_000) { delayEntered.await() }
                    nowMs += AppModel.P2P_BACKGROUND_GRACE_MS
                    pendingWake.complete(Unit)
                    withTimeout(3_000) {
                        while (suspendCalls.get() < 1) delay(15)
                    }
                    assertTrue(model.desiredP2pSuspendedForTest)

                    coreStatuses["gw-alive"] = ConnectionStatus.Connected
                    coreStatuses["gw-dead"] = ConnectionStatus.Disconnected
                    val fgStarted3 = CompletableDeferred<Unit>()
                    val fgGate3 = CompletableDeferred<Unit>()
                    foregroundStarted = fgStarted3
                    foregroundGate = fgGate3
                    model.onForeground()
                    withTimeout(3_000) { fgStarted3.await() }
                    // Supersede with a second onForeground before #1 finishes.
                    foregroundStarted = null
                    foregroundGate = null
                    model.onForeground()
                    fgGate3.complete(Unit)
                    withTimeout(3_000) {
                        while (foregroundCalls.get() < 5 ||
                            model.stateFor("gw-alive") != ConnectionState.Connected ||
                            model.stateFor("gw-dead") != ConnectionState.Connected
                        ) {
                            delay(15)
                        }
                    }
                    assertEquals(aliveAfterStart, connectCalls["gw-alive"]!!.get())
                    assertEquals(deadAfterStart + 3, connectCalls["gw-dead"]!!.get())
                } finally {
                    foregroundGate?.complete(Unit)
                    pendingWake.complete(Unit)
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun focusedP2pGatewayStartsFirstWithoutBlockingHealthySecondaryBehindHangingFocused() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-focused-first")
                val manager = GatewayRegistry.open(dir, store)
                val coreClient = HermesClient(manager)
                val dialOrder = CopyOnWriteArrayList<String>()
                val focusedEntered = CompletableDeferred<Unit>()
                val focusedRelease = CompletableDeferred<Unit>()
                val coreStatuses = ConcurrentHashMap<String, ConnectionStatus>()

                val fakeClient = object : HermesClientInterface by coreClient {
                    override fun connectionStatus(gatewayId: String): ConnectionStatus =
                        coreStatuses[gatewayId] ?: ConnectionStatus.Disconnected

                    override suspend fun connect(gatewayId: String) {
                        dialOrder.add(gatewayId)
                        if (gatewayId == "gw-focused") {
                            focusedEntered.complete(Unit)
                            focusedRelease.await()
                            coreStatuses[gatewayId] = ConnectionStatus.Failed("Server not reachable")
                            throw tech.route.angelos.android.core.HermesException.P2p(
                                tech.route.angelos.android.core.P2pDialErrorKind.PEER_NOT_FOUND,
                                "Server not reachable over P2P — it may be offline or UDP may be blocked.",
                            )
                        }
                        coreStatuses[gatewayId] = ConnectionStatus.Connected
                    }
                }

                fun p2pCfg(id: String, active: Boolean) = GatewayConfig(
                    id = id,
                    name = id,
                    endpoint = "ws://hermes-p2p.invalid/api/ws",
                    authToken = null,
                    operatorName = "Angelo",
                    isActive = active,
                    mode = "p2p",
                    sshHost = null,
                    sshUser = null,
                    sshPort = null,
                    sshKeyPath = null,
                    sshRemotePort = null,
                    credentialKind = "session_token",
                    p2pServerKey = "aa".repeat(32),
                    p2pDeviceKeyId = "k-$id",
                    p2pDevicePublicKey = "bb".repeat(32),
                    p2pLabel = "Dev",
                    p2pPending = false,
                )
                manager.addGateway(p2pCfg("gw-secondary", active = false))
                manager.addGateway(p2pCfg("gw-focused", active = true))

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    withTimeout(3_000) { focusedEntered.await() }
                    // Healthy secondary MUST connect while focused is still hanging!
                    withTimeout(3_000) {
                        while (model.stateFor("gw-secondary") != ConnectionState.Connected) delay(15)
                    }
                    assertEquals("gw-focused", dialOrder.first())
                    assertEquals(listOf("gw-focused", "gw-secondary"), dialOrder.toList())

                    focusedRelease.complete(Unit)
                    withTimeout(3_000) {
                        while (model.stateFor("gw-focused") !is ConnectionState.Failed) delay(15)
                    }
                    val failed = model.stateFor("gw-focused") as ConnectionState.Failed
                    assertTrue(failed.message.contains("Server not reachable"))
                } finally {
                    focusedRelease.complete(Unit)
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun realFailuresSurfaceTypedSuspendHoldsQuietAndRedundantDialSkipsConnected() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("p2p-typed-errors")
                val manager = GatewayRegistry.open(dir, store)
                val coreClient = HermesClient(manager)

                val connectCount = AtomicInteger(0)
                val coreStatuses = ConcurrentHashMap<String, ConnectionStatus>()
                var nextError: Throwable? = null

                val fakeClient = object : HermesClientInterface by coreClient {
                    override fun connectionStatus(gatewayId: String): ConnectionStatus =
                        coreStatuses[gatewayId] ?: ConnectionStatus.Disconnected

                    override suspend fun connect(gatewayId: String) {
                        connectCount.incrementAndGet()
                        val err = nextError
                        if (err != null) {
                            coreStatuses[gatewayId] = ConnectionStatus.Failed(err.message ?: "failed")
                            throw err
                        }
                        coreStatuses[gatewayId] = ConnectionStatus.Connected
                    }
                }

                manager.addGateway(
                    GatewayConfig(
                        id = "gw-typed",
                        name = "TypedBox",
                        endpoint = "ws://hermes-p2p.invalid/api/ws",
                        authToken = null,
                        operatorName = "Angelo",
                        isActive = true,
                        mode = "p2p",
                        sshHost = null,
                        sshUser = null,
                        sshPort = null,
                        sshKeyPath = null,
                        sshRemotePort = null,
                        credentialKind = "session_token",
                        p2pServerKey = "aa".repeat(32),
                        p2pDeviceKeyId = "k-typed",
                        p2pDevicePublicKey = "bb".repeat(32),
                        p2pLabel = "Dev",
                        p2pPending = false,
                    ),
                )

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    withTimeout(3_000) {
                        while (model.stateFor("gw-typed") != ConnectionState.Connected) delay(15)
                    }
                    val countAfterStart = connectCount.get()

                    // 1. Redundant automatic dial while Connected skips without dropping or flashing red.
                    nextError = tech.route.angelos.android.core.HermesException.P2p(
                        tech.route.angelos.android.core.P2pDialErrorKind.HOLEPUNCH_ABORTED,
                        "Mobile network NAT traversal is temporarily busy — wait a moment and try again.",
                    )
                    model.connect("gw-typed", interactive = false).join()
                    assertEquals(countAfterStart, connectCount.get())
                    assertEquals(ConnectionState.Connected, model.stateFor("gw-typed"))

                    // 2. Unpaired/revoked P2P error surfaces as Failed.
                    nextError = tech.route.angelos.android.core.HermesException.P2p(
                        tech.route.angelos.android.core.P2pDialErrorKind.PEER_CONNECTION_FAILED,
                        "Could not connect to server over P2P — this device may not be paired, or the network cannot connect.",
                    )
                    model.connect("gw-typed", interactive = true).join()
                    val unpairedState = model.stateFor("gw-typed")
                    assertTrue("unpaired error must surface Failed: $unpairedState", unpairedState is ConnectionState.Failed)
                    assertTrue((unpairedState as ConnectionState.Failed).message.contains("not be paired"))

                    // 3. Unrelated error containing English word "suspended" must NOT be classified as P2P suspend!
                    nextError = tech.route.angelos.android.core.HermesException.Connection(
                        "Account suspended by administrator",
                    )
                    model.connect("gw-typed", interactive = true).join()
                    val acctState = model.stateFor("gw-typed")
                    assertTrue("unrelated 'suspended' text must surface Failed: $acctState", acctState is ConnectionState.Failed)
                    assertTrue((acctState as ConnectionState.Failed).message.contains("Account suspended"))

                    // 4. Only typed P2p(SUSPENDED) holds calm Reconnecting.
                    nextError = tech.route.angelos.android.core.HermesException.P2p(
                        tech.route.angelos.android.core.P2pDialErrorKind.SUSPENDED,
                        "P2P runtime is suspended.",
                    )
                    model.connect("gw-typed", interactive = false).join()
                    assertTrue(
                        "typed SUSPENDED must hold calm Reconnecting, got ${model.stateFor("gw-typed")}",
                        model.stateFor("gw-typed") is ConnectionState.Reconnecting,
                    )
                } finally {
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun p2pAndTimeoutExceptionsFormatCleanlyInChatMessageAndUserError() {
        val p2p = tech.route.angelos.android.core.HermesException.P2p(
            tech.route.angelos.android.core.P2pDialErrorKind.HOLEPUNCH_ABORTED,
            "Mobile network NAT traversal is temporarily busy — wait a moment and try again.",
        )
        assertEquals(
            "Mobile network NAT traversal is temporarily busy — wait a moment and try again.",
            p2p.chatMessage(),
        )
        assertEquals(
            "Mobile network NAT traversal is temporarily busy — wait a moment and try again.",
            formatUserError(p2p),
        )
        val sentence = tech.route.angelos.android.core.HermesException.Timeout(
            "Timed out connecting to server over P2P — check your network or whether UDP is blocked.",
        )
        assertEquals(
            "Timed out connecting to server over P2P — check your network or whether UDP is blocked.",
            sentence.chatMessage(),
        )
        val rpc = tech.route.angelos.android.core.HermesException.Timeout("gateway.ping")
        assertEquals("The gateway did not answer “gateway.ping” in time.", rpc.chatMessage())
    }

    @Test(timeout = 20_000)
    fun wakeReconciliationDoesNotDuplicateConnectWhenCoreReportsReconnecting() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val store = InMemorySecretStore()
                val dir = temp.newFolder("angelos-wake-nodup")
                val manager = GatewayRegistry.open(dir, store)
                val coreClient = HermesClient(manager)
                val connectCalls = mapOf(
                    "gw-core-owned" to AtomicInteger(0),
                    "gw-failed-asleep" to AtomicInteger(0),
                )
                val statuses = ConcurrentHashMap<String, ConnectionStatus>().apply {
                    put("gw-core-owned", ConnectionStatus.Disconnected)
                    put("gw-failed-asleep", ConnectionStatus.Disconnected)
                }
                val errors = ConcurrentHashMap<String, Throwable>()

                val fakeClient = object : HermesClientInterface by coreClient {
                    override suspend fun connect(gatewayId: String) {
                        connectCalls[gatewayId]?.incrementAndGet()
                        val err = errors[gatewayId]
                        if (err != null) throw err
                        statuses[gatewayId] = ConnectionStatus.Connected
                    }
                    override fun connectionStatus(gatewayId: String): ConnectionStatus =
                        statuses[gatewayId] ?: ConnectionStatus.Disconnected
                    override suspend fun p2pSuspend() = Unit
                    override suspend fun p2pResume() = Unit
                    override suspend fun appForegrounded() = Unit
                }

                for ((id, active) in listOf("gw-core-owned" to true, "gw-failed-asleep" to false)) {
                    manager.addGateway(
                        GatewayConfig(
                            id = id,
                            name = id,
                            endpoint = "ws://hermes-p2p.invalid/api/ws",
                            authToken = null,
                            operatorName = "Angelo",
                            isActive = active,
                            mode = "p2p",
                            sshHost = null,
                            sshUser = null,
                            sshPort = null,
                            sshKeyPath = null,
                            sshRemotePort = null,
                            credentialKind = "session_token",
                            p2pServerKey = "aa".repeat(32),
                            p2pDeviceKeyId = "k-$id",
                            p2pDevicePublicKey = "bb".repeat(32),
                            p2pLabel = "Dev",
                            p2pPending = false,
                        ),
                    )
                }

                errors["gw-core-owned"] = tech.route.angelos.android.core.HermesException.P2p(
                    tech.route.angelos.android.core.P2pDialErrorKind.SUSPENDED,
                    "P2P runtime is suspended.",
                )
                errors["gw-failed-asleep"] = tech.route.angelos.android.core.HermesException.P2p(
                    tech.route.angelos.android.core.P2pDialErrorKind.PEER_CONNECTION_FAILED,
                    "socket dropped during sleep",
                )

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    initiallyActive = false,
                    p2pBackgroundGraceMs = 0L,
                )
                try {
                    withTimeout(3_000) {
                        while (!model.gatewaysLoaded.value || !model.desiredP2pSuspendedForTest) delay(10)
                    }
                    model.connect("gw-core-owned", interactive = false).join()
                    model.connect("gw-failed-asleep", interactive = false).join()
                    assertTrue(model.stateFor("gw-core-owned") is ConnectionState.Reconnecting)
                    assertTrue(model.stateFor("gw-failed-asleep") is ConnectionState.Reconnecting)

                    // Core owns reconnect_loop for gw-core-owned (status == Reconnecting);
                    // gw-failed-asleep has no reconnect_loop (status == Failed).
                    errors.clear()
                    statuses["gw-core-owned"] = ConnectionStatus.Reconnecting(0u, 0uL, "Paused while app is in background.")
                    statuses["gw-failed-asleep"] = ConnectionStatus.Failed("socket dropped during sleep")
                    val coreOwnedBefore = connectCalls["gw-core-owned"]!!.get()
                    val failedAsleepBefore = connectCalls["gw-failed-asleep"]!!.get()

                    model.onForeground()
                    withTimeout(3_000) {
                        while (model.stateFor("gw-failed-asleep") != ConnectionState.Connected) delay(15)
                    }

                    assertEquals(
                        "wake must not call connect() when core already reports Reconnecting",
                        coreOwnedBefore,
                        connectCalls["gw-core-owned"]!!.get(),
                    )
                    assertTrue(
                        "expected Reconnecting while core reconnect_loop owns recovery, got ${model.stateFor("gw-core-owned")}",
                        model.stateFor("gw-core-owned") is ConnectionState.Reconnecting,
                    )
                    assertEquals(
                        "masked asleep failure without core reconnect_loop must redial quietly on wake",
                        failedAsleepBefore + 1,
                        connectCalls["gw-failed-asleep"]!!.get(),
                    )
                    model.apply(BridgeEvent.Connection("gw-core-owned", ConnectionStatus.Connected))
                    assertEquals(ConnectionState.Connected, model.stateFor("gw-core-owned"))
                } finally {
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun p2pDiagnosticsReportForwardsGatewayId() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val manager = tech.route.angelos.android.core.MultiGatewayManager.withP2pKeyStore(
                    temp.newFolder("p2p-diag-model").absolutePath,
                    InMemorySecretStore(),
                )
                val coreClient = HermesClient(manager)
                val requestedIds = CopyOnWriteArrayList<String>()
                val expected = "Hermes P2P Diagnostics [00263722]\nworklet=running keepalive=open events=1"
                val fakeClient = object : HermesClientInterface by coreClient {
                    override suspend fun p2pDiagnosticsReport(gatewayId: String): String {
                        requestedIds.add(gatewayId)
                        return expected
                    }
                }
                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    val gwId = "00263722-aaaa-bbbb-cccc-111111111111"
                    assertEquals(expected, model.p2pDiagnosticsReport(gwId))
                    assertEquals(listOf(gwId), requestedIds.toList())
                } finally {
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun p2pDebugLogExportForwardsAppVersion() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val manager = tech.route.angelos.android.core.MultiGatewayManager.withP2pKeyStore(
                    temp.newFolder("p2p-debug-export-model").absolutePath,
                    InMemorySecretStore(),
                )
                val coreClient = HermesClient(manager)
                val versions = CopyOnWriteArrayList<String>()
                val expected = "Hermes P2P Debug Log\napp=android 0.2.2 (32)"
                val fakeClient = object : HermesClientInterface by coreClient {
                    override suspend fun p2pDebugLogExport(appVersion: String): String {
                        versions.add(appVersion)
                        return expected
                    }
                }
                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                try {
                    assertEquals(expected, model.p2pDebugLogExport("android 0.2.2 (32)"))
                    assertEquals(listOf("android 0.2.2 (32)"), versions.toList())
                } finally {
                    model.close()
                    coreClient.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }
}
