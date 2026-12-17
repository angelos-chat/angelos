package tech.route.angelos.android.model

import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import to.holepunch.bare.kit.Ipc
import to.holepunch.bare.kit.Worklet

/**
 * Real Bare Kit QuickJS JVM (Linux x64) runtime smoke test (N1, Item H).
 *
 * Lives in its own Gradle task (`:model:testBareKitQuickJs`) and skips cleanly via JUnit `Assume`
 * on non-linux-x64 hosts or when `angelos.p2pWorkletBundle` has not been built, so `:model:test`
 * never requires Node/npm or host-specific native Bare Kit artifacts.
 */
class BareKitQuickJsSmokeTest {
    private object Framing {
        const val CONTROL: Byte = 0x01
        data class Frame(val type: Byte, val streamId: Int, val payload: ByteArray)

        fun encode(type: Byte, streamId: Int, payload: ByteArray): ByteArray {
            val buf = ByteBuffer.allocate(9 + payload.size).order(ByteOrder.BIG_ENDIAN)
            buf.put(type)
            buf.putInt(streamId)
            buf.putInt(payload.size)
            buf.put(payload)
            return buf.array()
        }

        fun control(json: String): ByteArray = encode(CONTROL, 0, json.toByteArray(Charsets.UTF_8))

        class Decoder {
            private val acc = ByteArrayOutputStream()
            fun push(chunk: ByteArray): List<Frame> {
                acc.write(chunk)
                val all = acc.toByteArray()
                val out = mutableListOf<Frame>()
                var off = 0
                while (all.size - off >= 9) {
                    val type = all[off]
                    val bb = ByteBuffer.wrap(all, off + 1, 8).order(ByteOrder.BIG_ENDIAN)
                    val sid = bb.int
                    val len = bb.int
                    if (all.size - off < 9 + len) break
                    val payload = all.copyOfRange(off + 9, off + 9 + len)
                    out.add(Frame(type, sid, payload))
                    off += 9 + len
                }
                acc.reset()
                if (off < all.size) acc.write(all, off, all.size - off)
                return out
            }
        }
    }

    @Test(timeout = 30_000)
    fun realBareKitQuickJsRunsPackedWorkletBundle() {
        val osName = System.getProperty("os.name").orEmpty().lowercase(Locale.US)
        val osArch = System.getProperty("os.arch").orEmpty().lowercase(Locale.US)
        assumeTrue("Bare Kit JVM QuickJS smoke test requires linux-x64 (got $osName/$osArch)",
            "linux" in osName && (osArch == "amd64" || osArch == "x86_64"))

        val bundlePath = System.getProperty("angelos.p2pWorkletBundle")
        assumeTrue("angelos.p2pWorkletBundle not configured; run :model:testBareKitQuickJs", !bundlePath.isNullOrBlank())
        val bundleFile = File(bundlePath!!)
        assumeTrue("packed worklet bundle missing at $bundlePath", bundleFile.isFile && bundleFile.length() > 0)

        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
            val worklet = Worklet()
            var ipc: Ipc? = null
            val decoder = Framing.Decoder()
            val ready = CompletableDeferred<String>()
            val pong = CompletableDeferred<String>()
            val suspended = CompletableDeferred<String>()
            val resumed = CompletableDeferred<String>()
            val closed = AtomicBoolean(false)

            try {
                worklet.start(bundleFile.absolutePath)
                val liveIpc = Ipc(worklet)
                ipc = liveIpc

                val reader = scope.launch {
                    try {
                        liveIpc.data.collect { chunk ->
                            for (frame in decoder.push(chunk)) {
                                if (frame.type == Framing.CONTROL) {
                                    val msg = frame.payload.toString(Charsets.UTF_8)
                                    when {
                                        "\"op\":\"ready\"" in msg -> ready.complete(msg)
                                        "\"op\":\"pong\"" in msg -> pong.complete(msg)
                                        "\"op\":\"suspended\"" in msg -> suspended.complete(msg)
                                        "\"op\":\"resumed\"" in msg -> resumed.complete(msg)
                                    }
                                }
                            }
                        }
                    } catch (_: Throwable) {
                        // Reader ends when IPC closes.
                    }
                }

                val readyMsg = withTimeout(15_000) { ready.await() }
                assertTrue("expected proto:1 in ready frame, got $readyMsg", "\"proto\":1" in readyMsg)

                liveIpc.write(Framing.control("""{"op":"ping","proto":1,"req_id":42}"""))
                val pongMsg = withTimeout(5_000) { pong.await() }
                assertTrue("expected req_id:42 in pong frame, got $pongMsg", "\"req_id\":42" in pongMsg)

                liveIpc.write(Framing.control("""{"op":"suspend","proto":1,"req_id":43}"""))
                val suspendedMsg = withTimeout(5_000) { suspended.await() }
                assertTrue("expected req_id:43 in suspended frame, got $suspendedMsg", "\"req_id\":43" in suspendedMsg)

                liveIpc.write(Framing.control("""{"op":"resume","proto":1,"req_id":44}"""))
                val resumedMsg = withTimeout(5_000) { resumed.await() }
                assertTrue("expected req_id:44 in resumed frame, got $resumedMsg", "\"req_id\":44" in resumedMsg)

                reader.cancel()
            } finally {
                if (closed.compareAndSet(false, true)) {
                    runCatching { ipc?.close() }
                    runCatching { worklet.terminate() }
                    runCatching { worklet.close() }
                    scope.cancel()
                }
            }
        }
    }
}
