package tech.route.angelos.android.model

import tech.route.angelos.android.core.SessionEvent
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamBridgeTest {
    @Test
    fun bridgeKeepsOrderAcrossTwoSessionsOnTwoGatewaysUnderConcurrentCallbacks() = runBlocking {
        val bridge = StreamBridge()
        val countPerSession = 200
        val targets = listOf(
            SessionRef("gw-1", "s-a"),
            SessionRef("gw-1", "s-b"),
            SessionRef("gw-2", "s-a"),
            SessionRef("gw-2", "s-b"),
        )
        val pool = Executors.newFixedThreadPool(targets.size)
        val start = CountDownLatch(1)
        val done = CountDownLatch(targets.size)

        for (ref in targets) {
            pool.submit {
                try {
                    start.await()
                    for (i in 0 until countPerSession) {
                        bridge.onSessionEvent(
                            ref.gatewayId,
                            ref.sessionId,
                            SessionEvent.MessageDelta("${ref.gatewayId}:${ref.sessionId}:$i"),
                        )
                    }
                } finally {
                    done.countDown()
                }
            }
        }
        start.countDown()
        assertTrue(done.await(10, TimeUnit.SECONDS))
        bridge.close()
        pool.shutdown()

        val received = mutableMapOf<SessionRef, MutableList<String>>()
        for (event in bridge.events) {
            val session = event as BridgeEvent.Session
            val delta = session.event as SessionEvent.MessageDelta
            received.getOrPut(session.ref) { mutableListOf() }.add(delta.text)
        }

        assertEquals(0L, bridge.droppedCount)
        assertEquals(targets.toSet(), received.keys)
        for (ref in targets) {
            val expected = (0 until countPerSession).map { "${ref.gatewayId}:${ref.sessionId}:$it" }
            assertEquals("order preserved for $ref", expected, received[ref])
        }
    }
}
