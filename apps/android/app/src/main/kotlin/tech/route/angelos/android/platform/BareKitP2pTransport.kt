package tech.route.angelos.android.platform

import android.content.Context
import android.util.Log
import tech.route.angelos.android.core.P2pInboundSink
import tech.route.angelos.android.core.P2pInboundSinkInterface
import tech.route.angelos.android.core.P2pTransport
import tech.route.angelos.android.core.P2pTransportException
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import to.holepunch.bare.kit.BareKitException
import to.holepunch.bare.kit.Ipc
import to.holepunch.bare.kit.Worklet

/**
 * Minimal handle around Bare Kit's `Worklet` + `Ipc` so `BareKitP2pTransport` can be unit-tested
 * deterministically on the JVM without booting QuickJS (backpressure, `onIpcWritable`, `terminate`,
 * start failure cleanup, and 30 s uptime crash backoff reset).
 */
internal interface BareWorkletHandle {
    val inbound: Flow<ByteArray>
    suspend fun writeIpc(frame: ByteArray)
    suspend fun waitExit(): Int
    fun suspend(lingerMs: Int)
    fun resume()
    fun terminate()
    fun close()
}

internal fun interface BareWorkletFactory {
    fun start(bundleAsset: String): BareWorkletHandle
}

private class RealBareWorkletHandle(
    private val worklet: Worklet,
    private val ipc: Ipc,
) : BareWorkletHandle {
    override val inbound: Flow<ByteArray> = ipc.data

    override suspend fun writeIpc(frame: ByteArray) {
        ipc.write(frame)
    }

    override suspend fun waitExit(): Int = worklet.wait()

    override fun suspend(lingerMs: Int) {
        worklet.suspend(lingerMs)
    }

    override fun resume() {
        worklet.resume()
    }

    override fun terminate() {
        runCatching { worklet.terminate() }
    }

    override fun close() {
        runCatching { ipc.close() }
        runCatching { worklet.close() }
    }
}

private fun realBareWorkletFactory(appContext: Context): BareWorkletFactory =
    BareWorkletFactory { bundleAsset ->
        val worklet = Worklet(appContext)
        try {
            // Bare Kit requires `worklet.start(...)` before constructing `Ipc(worklet)`.
            worklet.start(bundleAsset)
            val ipc = Ipc(worklet)
            RealBareWorkletHandle(worklet, ipc)
        } catch (e: Throwable) {
            // Always release native Worklet resources when start() or Ipc(worklet) fails (Items G, L).
            runCatching { worklet.terminate() }
            runCatching { worklet.close() }
            throw e
        }
    }

/**
 * Android host for the single shared Bare Kit (QuickJS) P2P worklet (`p2p-worklet.bundle`).
 *
 * Implements the Rust core's [P2pTransport] UniFFI trait (N1, N2, N3, N9):
 * - Generation-fenced lifecycle: every worklet start allocates a monotonically increasing
 *   generation id so stale IPC frames or exit callbacks from a dead worklet are ignored.
 * - Strictly non-blocking `sendIpc` onto a bounded FIFO channel: throws
 *   [P2pTransportException.Backpressure] when full and signals [P2pInboundSink.onIpcWritable] as
 *   soon as the writer drains capacity (never calls `runBlocking`, preventing reader-thread deadlock).
 * - Non-blocking restart backoff: returns [P2pTransportException.Backoff] instead of calling
 *   `Thread.sleep`, and resets consecutive crash count only after 30 s of continuous uptime.
 * - Never logs raw IPC payloads (frames carry ephemeral device seeds).
 */
class BareKitP2pTransport internal constructor(
    private val bundleAsset: String,
    private val factory: BareWorkletFactory,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val clockMs: () -> Long = System::currentTimeMillis,
    private val queueCapacity: Int = OUTBOUND_QUEUE_CAPACITY,
) : P2pTransport {
    constructor(
        context: Context,
        bundleAsset: String = DEFAULT_BUNDLE_ASSET,
    ) : this(
        bundleAsset = bundleAsset,
        factory = realBareWorkletFactory(context.applicationContext),
    )

    private val lock = Any()

    @Volatile
    private var sink: P2pInboundSinkInterface? = null

    private var running: RunningWorklet? = null
    private var nextGeneration: ULong = 0uL
    private var shutDown = false
    private var consecutiveCrashes = 0
    private var nextStartAllowedMs = 0L

    private class RunningWorklet(
        val generation: ULong,
        val handle: BareWorkletHandle,
        val outbound: Channel<ByteArray>,
        val scope: CoroutineScope,
        val startedAtMs: Long,
        val backpressured: AtomicBoolean = AtomicBoolean(false),
        val intentionalStop: AtomicBoolean = AtomicBoolean(false),
        val handleClosed: AtomicBoolean = AtomicBoolean(false),
        var crashRecorded: Boolean = false,
        var closedEmitted: Boolean = false,
    ) {
        fun closeOnce() {
            if (handleClosed.compareAndSet(false, true)) {
                handle.close()
            }
        }
    }

    /**
     * Atomically clears `running`, records uptime-gated crash backoff at most once, closes IPC,
     * optionally terminates the handle, and emits `onWorkletClosed` at most once (parity with
     * macOS `failGeneration` — Round-4 Item 10).
     */
    private fun failGeneration(
        instance: RunningWorklet,
        reason: String,
        terminateHandle: Boolean,
    ) {
        val (intentional, shouldTerminate, shouldEmitClosed) = synchronized(lock) {
            val isIntentional = instance.intentionalStop.get() || shutDown
            if (running === instance) {
                running = null
            }
            if (!isIntentional && !instance.crashRecorded) {
                instance.crashRecorded = true
                val uptimeMs = (clockMs() - instance.startedAtMs).coerceAtLeast(0L)
                recordCrashLocked(uptimeMs)
            }
            val emitClosed = !instance.closedEmitted
            if (emitClosed) {
                instance.closedEmitted = true
            }
            Triple(isIntentional, terminateHandle && !isIntentional, emitClosed)
        }
        instance.outbound.close()
        if (shouldTerminate) {
            instance.handle.terminate()
        }
        instance.closeOnce()
        val finalReason = if (intentional) "P2P runtime shut down" else reason
        if (!intentional && shouldEmitClosed) {
            safeLogWarn("$finalReason (gen=${instance.generation})")
        }
        if (shouldEmitClosed) {
            runCatching { sink?.onWorkletClosed(instance.generation, finalReason) }
        }
        instance.scope.cancel()
    }

    override fun attachSink(sink: P2pInboundSink) {
        this.sink = sink
    }

    internal fun attachSinkInterface(sink: P2pInboundSinkInterface) {
        this.sink = sink
    }

    override fun ensureStarted(): ULong {
        synchronized(lock) {
            if (shutDown) {
                throw P2pTransportException.Closed()
            }
            running?.let { return it.generation }
            val now = clockMs()
            val backoffWaitMs = (nextStartAllowedMs - now).coerceAtLeast(0L)
            if (backoffWaitMs > 0L) {
                // Never Thread.sleep on a Rust/Tokio worker; let P2pHub sleep asynchronously under timeout.
                throw P2pTransportException.Backoff(backoffWaitMs.toULong())
            }

            val generation = ++nextGeneration
            val handle: BareWorkletHandle = try {
                factory.start(bundleAsset)
            } catch (e: Throwable) {
                recordCrashLocked(uptimeMs = 0L)
                safeLogWarn("failed to start Bare Kit worklet: ${e.javaClass.simpleName}: ${e.message}")
                throw P2pTransportException.Unavailable(
                    "Failed to start P2P runtime: ${e.message ?: e.javaClass.simpleName}",
                )
            }

            val scope = CoroutineScope(SupervisorJob() + ioDispatcher)
            val outbound = Channel<ByteArray>(capacity = queueCapacity)
            val instance = RunningWorklet(
                generation = generation,
                handle = handle,
                outbound = outbound,
                scope = scope,
                startedAtMs = now,
            )
            running = instance

            // Single FIFO writer coroutine: preserves exact binary frame ordering on Bare.IPC and
            // signals `onIpcWritable` as soon as dequeuing `frame` actually frees a channel slot (Item 18).
            scope.launch {
                try {
                    for (frame in outbound) {
                        if (instance.backpressured.compareAndSet(true, false)) {
                            runCatching { sink?.onIpcWritable(generation) }
                        }
                        handle.writeIpc(frame)
                    }
                } catch (_: CancellationException) {
                    // Normal shutdown.
                } catch (_: BareKitException.Closed) {
                    failGeneration(
                        instance = instance,
                        reason = "P2P worklet IPC closed unexpectedly",
                        terminateHandle = true,
                    )
                } catch (_: BareKitException.PeerClosed) {
                    failGeneration(
                        instance = instance,
                        reason = "P2P worklet peer closed IPC",
                        terminateHandle = true,
                    )
                } catch (e: Throwable) {
                    failGeneration(
                        instance = instance,
                        reason = "P2P worklet IPC write error: ${e.javaClass.simpleName}",
                        terminateHandle = true,
                    )
                }
            }

            // Reader coroutine: delivers raw framed IPC bytes straight to Rust's P2pInboundSink.
            scope.launch {
                try {
                    handle.inbound.collect { bytes ->
                        if (bytes.isEmpty()) return@collect
                        sink?.onIpcBytes(generation, bytes)
                    }
                } catch (_: CancellationException) {
                    // Normal shutdown.
                } catch (e: Throwable) {
                    safeLogWarn("worklet IPC read ended (gen=$generation): ${e.javaClass.simpleName}")
                } finally {
                    // If IPC ended while the worklet wasn't intentionally stopped, tear it down
                    // atomically so `ensureStarted()` never hands back a dying generation (Item C / 10).
                    val shouldFail = synchronized(lock) {
                        !instance.intentionalStop.get() && !shutDown && running === instance
                    }
                    if (shouldFail) {
                        failGeneration(
                            instance = instance,
                            reason = "P2P worklet IPC stream ended unexpectedly",
                            terminateHandle = true,
                        )
                    }
                }
            }

            // Exit watcher: clears running state, applies uptime-gated restart backoff, notifies Rust hub.
            scope.launch {
                val exitCode = try {
                    handle.waitExit()
                } catch (_: CancellationException) {
                    return@launch
                } catch (_: Throwable) {
                    -1
                }
                failGeneration(
                    instance = instance,
                    reason = "P2P runtime exited unexpectedly (code $exitCode)",
                    terminateHandle = false,
                )
            }

            return generation
        }
    }

    override fun sendIpc(generation: ULong, data: ByteArray) {
        val instance = synchronized(lock) {
            if (shutDown) throw P2pTransportException.Closed()
            val current = running ?: throw P2pTransportException.Closed()
            if (current.generation != generation) throw P2pTransportException.StaleGeneration()
            current
        }
        val first = instance.outbound.trySend(data)
        if (first.isSuccess) return
        if (first.isClosed) throw P2pTransportException.Closed()

        // Mark backpressured and re-try once to close any race with the writer draining the last slot.
        instance.backpressured.set(true)
        val retry = instance.outbound.trySend(data)
        if (retry.isSuccess) return
        if (retry.isClosed) throw P2pTransportException.Closed()
        throw P2pTransportException.Backpressure()
    }

    override fun terminate(generation: ULong) {
        val instance = synchronized(lock) {
            val current = running
            if (current == null || current.generation != generation) {
                null
            } else {
                running = null
                current.intentionalStop.set(true)
                if (!current.crashRecorded) {
                    current.crashRecorded = true
                    val uptimeMs = (clockMs() - current.startedAtMs).coerceAtLeast(0L)
                    recordCrashLocked(uptimeMs)
                }
                current.closedEmitted = true
                current
            }
        } ?: return
        // Non-blocking teardown (safe to invoke from inside `onIpcBytes` on the reader coroutine).
        instance.outbound.close()
        instance.handle.terminate()
        instance.closeOnce()
        instance.scope.cancel()
    }

    override fun suspend() {
        val instance = synchronized(lock) { running } ?: return
        runCatching {
            instance.handle.suspend(SUSPEND_LINGER_MS)
        }.onFailure { e ->
            safeLogWarn("worklet suspend failed: ${e.javaClass.simpleName}")
        }
    }

    override fun resume() {
        val instance = synchronized(lock) { running } ?: return
        runCatching {
            instance.handle.resume()
        }.onFailure { e ->
            safeLogWarn("worklet resume failed: ${e.javaClass.simpleName}")
        }
    }

    override fun shutdown() {
        val instance = synchronized(lock) {
            shutDown = true
            val current = running
            running = null
            current?.intentionalStop?.set(true)
            current?.closedEmitted = true
            current
        } ?: return
        instance.outbound.close()
        instance.handle.terminate()
        instance.closeOnce()
        instance.scope.cancel()
    }

    private fun recordCrashLocked(uptimeMs: Long) {
        if (uptimeMs >= CRASH_BACKOFF_RESET_UPTIME_MS) {
            consecutiveCrashes = 0
        }
        consecutiveCrashes = (consecutiveCrashes + 1).coerceAtMost(6)
        val delayMs = (INITIAL_CRASH_BACKOFF_MS shl (consecutiveCrashes - 1)).coerceAtMost(MAX_CRASH_BACKOFF_MS)
        nextStartAllowedMs = clockMs() + delayMs
    }

    private fun safeLogWarn(message: String) {
        runCatching { Log.w(TAG, message) }
    }

    companion object {
        const val DEFAULT_BUNDLE_ASSET = "p2p-worklet.bundle"
        private const val TAG = "AngelosP2p"
        private const val OUTBOUND_QUEUE_CAPACITY = 256
        private const val SUSPEND_LINGER_MS = 1_000
        private const val INITIAL_CRASH_BACKOFF_MS = 250L
        private const val MAX_CRASH_BACKOFF_MS = 5_000L
        internal const val CRASH_BACKOFF_RESET_UPTIME_MS = 30_000L
    }
}
