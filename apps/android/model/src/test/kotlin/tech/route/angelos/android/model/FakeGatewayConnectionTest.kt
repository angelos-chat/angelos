package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.testing.FakeGatewayProcess
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * The core, driven from Kotlin through the generated bindings, against `tools/fake-gateway` over
 * a real socket: a suspend call, a callback interface and REST beside the socket. The fake checks
 * every frame against the gateway contract and fails [FakeGatewayProcess.close] if one breaks it.
 */
class FakeGatewayConnectionTest {
    @get:Rule
    val temp = TemporaryFolder()

    private class Recorder : GatewayListener {
        val states = CopyOnWriteArrayList<ConnectionStatus>()

        override fun onConnectionState(gatewayId: String, status: ConnectionStatus) {
            states.add(status)
        }

        override fun onSessionEvent(gatewayId: String, sessionId: String, event: SessionEvent) = Unit

        override fun onGatewayEvent(gatewayId: String, eventType: String, payloadJson: String) = Unit
    }

    // The time limit also covers a fake that never starts listening.
    @Test(timeout = 60_000)
    fun theCoreConnectsToTheFakeGatewayAndListsItsStoredSession() = runBlocking {
        FakeGatewayProcess.start().use { fake ->
            val registry = GatewayRegistry.open(temp.newFolder("no_backup"))
            registry.addGateway(remoteGateway("g1", fake.endpoint))
            HermesClient(registry).use { client ->
                val recorder = Recorder()
                client.setListener(recorder)

                withTimeout(30.seconds) { client.connect("g1") }
                assertEquals(listOf(ConnectionStatus.Connecting, ConnectionStatus.Connected), recorder.states.toList())
                assertTrue(client.ping("g1"))

                val sessions = client.sidebar("g1", 10u).flatMap { it.sessions }
                val welcome = sessions.single { it.sessionId == "fake-welcome" }
                assertEquals("Fake gateway", welcome.title)

                client.disconnect("g1")
                assertEquals(ConnectionStatus.Disconnected, recorder.states.last())
                client.clearListener()
            }
            registry.close()
        }
    }
}
