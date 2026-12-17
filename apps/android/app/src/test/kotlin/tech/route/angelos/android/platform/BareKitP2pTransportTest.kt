package tech.route.angelos.android.platform

import tech.route.angelos.android.core.P2pInboundSinkInterface
import tech.route.angelos.android.core.P2pTransportException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import to.holepunch.bare.kit.BareKitException

/**
 * Unit tests for [BareKitP2pTransport] (Items C, F, G, L, R):
 * - non-blocking `sendIpc` throws `Backpressure` when full and signals `onIpcWritable` on drain
 * - `terminate(generation)` fences only the matching generation so next start spawns a fresh one
 * - unexpected crash backoff never sleeps (`Backoff` exception) and resets only after 30 s uptime
 */
class BareKitP2pTransportTest {
    private class FakeWorkletHandle(
        private val writeGate: CompletableDeferred<Unit>? = null,
    ) : BareWorkletHandle {
        val inboundChannel = Channel<ByteArray>(Channel.UNLIMITED)
        override val inbound: Flow<ByteArray> = inboundChannel.receiveAsFlow()
        val exitCode = CompletableDeferred<Int>()
        val written = CopyOnWriteArrayList<ByteArray>()
        val terminateCalls = AtomicInteger(0)
        val closeCalls = AtomicInteger(0)

        override suspend fun writeIpc(frame: ByteArray) {
            writeGate?.await()
            written.add(frame)
        }

        override suspend fun waitExit(): Int = exitCode.await()

        override fun suspend(lingerMs: Int) {}
        override fun resume() {}
        override fun terminate() {
            terminateCalls.incrementAndGet()
            exitCode.complete(1)
        }

        override fun close() {
            closeCalls.incrementAndGet()
            inboundChannel.close()
        }
    }

    @Test(timeout = 10_000)
    fun sendIpcNeverBlocksThrowsBackpressureAndSignalsOnIpcWritableOnDrain() = runBlocking {
        val gate = CompletableDeferred<Unit>()
        val handle = FakeWorkletHandle(writeGate = gate)
        val writableSignals = CopyOnWriteArrayList<ULong>()
        val closedSignals = CopyOnWriteArrayList<Pair<ULong, String?>>()
        val transport = BareKitP2pTransport(
            bundleAsset = "test.bundle",
            factory = { handle },
            ioDispatcher = Dispatchers.IO,
            queueCapacity = 2,
        )
        transport.attachSinkInterface(
            object : P2pInboundSinkInterface {
                override fun onIpcBytes(generation: ULong, data: ByteArray) {}
                override fun onWorkletClosed(generation: ULong, reason: String?) {
                    closedSignals.add(generation to reason)
                }
                override fun onIpcWritable(generation: ULong) {
                    writableSignals.add(generation)
                }
            },
        )

        val gen = transport.ensureStarted()
        assertEquals(1uL, gen)

        // Writer coroutine blocks on `gate` inside writeIpc for frame 1, leaving 2 buffer slots
        // for frames 2 and 3; frame 4 MUST throw Backpressure immediately without blocking.
        var threwBackpressure = false
        for (i in 1..6) {
            try {
                transport.sendIpc(gen, byteArrayOf(i.toByte()))
            } catch (_: P2pTransportException.Backpressure) {
                threwBackpressure = true
                break
            }
            // Give writer coroutine a chance to pick up frame 1 into writeIpc.
            if (i == 1) delay(30)
        }
        assertTrue("sendIpc must throw Backpressure instead of blocking when queue is full", threwBackpressure)

        // Unblock writer and confirm queued frames drain cleanly and `onIpcWritable` fires.
        gate.complete(Unit)
        withTimeout(3_000) {
            while (handle.written.size < 2 || writableSignals.isEmpty()) delay(15)
        }
        assertTrue("onIpcWritable(gen) must fire once bounded queue drains", writableSignals.contains(gen))
        // Now sendIpc succeeds again without throwing Backpressure.
        transport.sendIpc(gen, byteArrayOf(99))
        withTimeout(3_000) {
            while (handle.written.none { it.contentEquals(byteArrayOf(99)) }) delay(15)
        }

        transport.shutdown()
    }

    @Test(timeout = 10_000)
    fun onIpcWritableFiresAsSoonAsChannelSlotFreesBeforeWriteIpcCompletes() = runBlocking {
        val firstGate = CompletableDeferred<Unit>()
        val secondGate = CompletableDeferred<Unit>()
        val writeCount = AtomicInteger(0)
        val handle = object : BareWorkletHandle {
            val inboundChannel = Channel<ByteArray>(Channel.UNLIMITED)
            override val inbound: Flow<ByteArray> = inboundChannel.receiveAsFlow()
            val exitCode = CompletableDeferred<Int>()
            override suspend fun writeIpc(frame: ByteArray) {
                when (writeCount.incrementAndGet()) {
                    1 -> firstGate.await()
                    2 -> secondGate.await()
                }
            }
            override suspend fun waitExit(): Int = exitCode.await()
            override fun suspend(lingerMs: Int) {}
            override fun resume() {}
            override fun terminate() { exitCode.complete(0) }
            override fun close() { inboundChannel.close() }
        }
        val writableSignals = CopyOnWriteArrayList<ULong>()
        val transport = BareKitP2pTransport(
            bundleAsset = "test.bundle",
            factory = { handle },
            ioDispatcher = Dispatchers.IO,
            queueCapacity = 1,
        )
        transport.attachSinkInterface(
            object : P2pInboundSinkInterface {
                override fun onIpcBytes(generation: ULong, data: ByteArray) {}
                override fun onWorkletClosed(generation: ULong, reason: String?) {}
                override fun onIpcWritable(generation: ULong) {
                    writableSignals.add(generation)
                }
            },
        )
        val gen = transport.ensureStarted()
        // Frame 1 enters writeIpc (blocked on firstGate); frame 2 fills the single channel slot;
        // frame 3 triggers Backpressure.
        var hitBp = false
        for (i in 1..4) {
            try {
                transport.sendIpc(gen, byteArrayOf(i.toByte()))
            } catch (_: P2pTransportException.Backpressure) {
                hitBp = true
                break
            }
            if (i == 1) delay(30)
        }
        assertTrue(hitBp)
        // Release frame 1 -> writer receives frame 2 from channel (freeing the slot) and blocks on
        // secondGate inside writeIpc. `onIpcWritable` MUST already have fired BEFORE secondGate opens (Item 18)!
        firstGate.complete(Unit)
        withTimeout(3_000) {
            while (writableSignals.isEmpty()) delay(15)
        }
        assertTrue(writableSignals.contains(gen))
        secondGate.complete(Unit)
        transport.shutdown()
    }

    @Test(timeout = 10_000)
    fun terminateGenerationFencesMatchingGenAndAllowsRestartAfterBackoff() = runBlocking {
        val now = AtomicLong(1_000L)
        val handles = CopyOnWriteArrayList<FakeWorkletHandle>()
        val transport = BareKitP2pTransport(
            bundleAsset = "test.bundle",
            factory = {
                FakeWorkletHandle().also { handles.add(it) }
            },
            ioDispatcher = Dispatchers.IO,
            clockMs = { now.get() },
        )

        val gen1 = transport.ensureStarted()
        assertEquals(1uL, gen1)

        // Stale terminate(999) is ignored.
        transport.terminate(999uL)
        assertEquals(0, handles[0].terminateCalls.get())

        // Matching terminate(gen1) kills gen1 and records crash backoff.
        transport.terminate(gen1)
        assertEquals(1, handles[0].terminateCalls.get())
        assertEquals(1, handles[0].closeCalls.get())

        // Immediate ensureStarted throws Backoff (never sleeps on caller thread!).
        try {
            transport.ensureStarted()
            fail("expected Backoff immediately after crash")
        } catch (e: P2pTransportException.Backoff) {
            assertEquals(250uL, e.retryAfterMs)
        }

        // Advance clock past 250ms backoff -> gen2 starts cleanly.
        now.addAndGet(300L)
        val gen2 = transport.ensureStarted()
        assertEquals(2uL, gen2)

        // Crash gen2 after only 1 second of uptime (even if bytes arrived!) -> backoff doubles to 500ms (Item L).
        handles[1].inboundChannel.trySend(byteArrayOf(1, 2, 3))
        delay(20)
        now.addAndGet(1_000L)
        handles[1].exitCode.complete(1)
        withTimeout(3_000) {
            while (handles[1].closeCalls.get() == 0) delay(15)
        }
        try {
            transport.ensureStarted()
            fail("expected escalated Backoff after short-lived crash")
        } catch (e: P2pTransportException.Backoff) {
            assertEquals(500uL, e.retryAfterMs)
        }

        // Advance past 500ms -> gen3 starts, stays up for 35 seconds (>= 30s reset threshold), then crashes ->
        // backoff resets back to 250ms!
        now.addAndGet(600L)
        val gen3 = transport.ensureStarted()
        assertEquals(3uL, gen3)
        now.addAndGet(35_000L)
        handles[2].exitCode.complete(1)
        withTimeout(3_000) {
            while (handles[2].closeCalls.get() == 0) delay(15)
        }
        try {
            transport.ensureStarted()
            fail("expected reset Backoff after 35s uptime")
        } catch (e: P2pTransportException.Backoff) {
            assertEquals(250uL, e.retryAfterMs)
        }

        transport.shutdown()
    }

    @Test(timeout = 10_000)
    fun writerBareKitClosedClosesOutboundAndTerminatesUnexpectedHandle() = runBlocking {
        // Round-3 Item 4: if `writeIpc` throws `BareKitException.Closed` unexpectedly, the writer
        // MUST close `outbound` (so `sendIpc` fails with `Closed`, NEVER `Backpressure` forever)
        // AND call `handle.terminate()` so the generation dies cleanly.
        val throwClosed = java.util.concurrent.atomic.AtomicBoolean(true)
        val terminateCalls = AtomicInteger(0)
        val closeCalls = AtomicInteger(0)
        val handle = object : BareWorkletHandle {
            val inboundChannel = Channel<ByteArray>(Channel.UNLIMITED)
            override val inbound: Flow<ByteArray> = inboundChannel.receiveAsFlow()
            val exitCode = CompletableDeferred<Int>()
            override suspend fun writeIpc(frame: ByteArray) {
                if (throwClosed.get()) {
                    throw BareKitException.Closed()
                }
            }
            override suspend fun waitExit(): Int = exitCode.await()
            override fun suspend(lingerMs: Int) {}
            override fun resume() {}
            override fun terminate() {
                terminateCalls.incrementAndGet()
                // Intentionally do NOT immediately complete exitCode first, to prove `outbound.close()`
                // happens directly inside the writer's `BareKitException.Closed` catch block!
            }
            override fun close() {
                closeCalls.incrementAndGet()
                inboundChannel.close()
            }
        }
        val transport = BareKitP2pTransport(
            bundleAsset = "test.bundle",
            factory = { handle },
            ioDispatcher = Dispatchers.IO,
            queueCapacity = 1,
        )
        val gen = transport.ensureStarted()
        assertEquals(1uL, gen)

        // First frame enters writer -> throws BareKitException.Closed -> writer closes outbound + terminates handle!
        transport.sendIpc(gen, byteArrayOf(1))
        withTimeout(3_000) {
            while (terminateCalls.get() < 1) delay(15)
        }
        assertEquals("unexpected BareKitException.Closed must terminate handle", 1, terminateCalls.get())

        // Subsequent sendIpc MUST fail with Closed (NOT Backpressure forever!) even before waitExit() resolves!
        var sawClosed = false
        for (i in 1..4) {
            try {
                transport.sendIpc(gen, byteArrayOf(i.toByte()))
                delay(15)
            } catch (_: P2pTransportException.Closed) {
                sawClosed = true
                break
            } catch (bp: P2pTransportException.Backpressure) {
                fail("outbound was not closed after BareKitException.Closed; got Backpressure: $bp")
            }
        }
        assertTrue("sendIpc after BareKitException.Closed must throw Closed, not Backpressure", sawClosed)

        // Round-4 Item 10 (parity with macOS atomic failGeneration): even while `waitExit()` is
        // still hanging, `running` was already cleared so `ensureStarted()` throws `Backoff`
        // instead of handing back the dying generation!
        try {
            transport.ensureStarted()
            fail("ensureStarted() must NOT hand back a dying generation while waitExit() hangs")
        } catch (_: P2pTransportException.Backoff) {
            // Expected!
        }

        handle.exitCode.complete(1)
        withTimeout(3_000) {
            while (closeCalls.get() < 1) delay(15)
        }
        transport.shutdown()
    }
}
