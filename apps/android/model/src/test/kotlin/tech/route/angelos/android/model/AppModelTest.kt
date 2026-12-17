package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.SecretStoreException
import tech.route.angelos.android.testing.FakeGatewayProcess
import java.io.File
import java.lang.reflect.Proxy
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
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

class AppModelTest {
    @get:Rule
    val temp = TemporaryFolder()

    private class InMemoryStore : SecretStore {
        val map = ConcurrentHashMap<String, ByteArray>()
        var failWrites = false
        var unreadable = false

        override fun read(name: String): ByteArray? {
            if (unreadable) throw SecretStoreException.Unreadable("key invalidated")
            return map[name]
        }

        override fun write(name: String, value: ByteArray) {
            if (failWrites) throw SecretStoreException.Failed("write failed")
            map[name] = value
        }

        override fun delete(name: String) {
            map.remove(name)
        }
    }

    private fun freePort(): Int = ServerSocket(0).use { it.localPort }

    private suspend fun awaitState(model: AppModel, gatewayId: String, predicate: (ConnectionState) -> Boolean) {
        try {
            withTimeout(5_000) {
                while (!predicate(model.stateFor(gatewayId))) {
                    delay(25)
                }
            }
        } catch (e: Throwable) {
            throw AssertionError("Timed out waiting for $gatewayId; current state = ${model.stateFor(gatewayId)}", e)
        }
    }

    @Test(timeout = 60_000)
    fun bothCredentialKindsDialAndStoreModeKeepsTokensOutOfGatewaysJson() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                FakeGatewayProcess.start().use { fakeToken ->
                    FakeGatewayProcess.start().use { fakeTicket ->
                        val dir = temp.newFolder("no_backup")
                        val store = InMemoryStore()
                        val manager = GatewayRegistry.open(dir, store)
                        val client = HermesClient(manager)
                        val model = AppModel(
                            manager = manager,
                            client = client,
                            mainDispatcher = dispatcher,
                            ioDispatcher = dispatcher,
                        )
                        try {
                            val tokenGw = remoteGateway("g-token", fakeToken.endpoint).copy(
                                authToken = "session-secret-1",
                                credentialKind = "session_token",
                            )
                            val ticketGw = remoteGateway("g-ticket", fakeTicket.endpoint).copy(
                                authToken = "ticket-secret-2",
                                credentialKind = "ticket",
                            )

                            model.addGateway(tokenGw)
                            model.addGateway(ticketGw)

                            awaitState(model, "g-token") { it is ConnectionState.Connected }
                            awaitState(model, "g-ticket") { it is ConnectionState.Connected }

                            assertTrue("session_token has REST access", client.hasRestAccess("g-token"))
                            assertFalse("ticket has no REST access", client.hasRestAccess("g-ticket"))
                            assertTrue(client.ping("g-token"))
                            assertTrue(client.ping("g-ticket"))

                            val json = File(dir, "gateways.json").readText()
                            assertFalse(json.contains("session-secret-1"))
                            assertFalse(json.contains("ticket-secret-2"))
                            assertTrue(model.gateways.value.all { it.authToken == null && it.hasAuthToken })

                            // Probe works in store mode without exposing token to Kotlin.
                            model.disconnect("g-token")
                            val rtt = model.testGateway(model.gateways.value.first { it.id == "g-token" }.copy(authToken = null))
                            assertTrue(rtt >= 0)

                            // Remove deletes secret.
                            model.removeGateway("g-ticket")
                            assertNull(store.map["gateway-token/g-ticket"])
                        } finally {
                            model.close()
                            client.close()
                            manager.close()
                        }
                    }
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 60_000)
    fun foregroundAndNetworkHooksRedialReconnectingSocketAtOnce() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val port = freePort()
                val dir = temp.newFolder("no_backup")
                val store = InMemoryStore()
                val manager = GatewayRegistry.open(dir, store)
                val client = HermesClient(manager)
                val networkFlow = MutableSharedFlow<Unit>(extraBufferCapacity = 4)
                val connectivity = object : Connectivity {
                    override val networkChanges = networkFlow
                }
                val model = AppModel(
                    manager = manager,
                    client = client,
                    connectivity = connectivity,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                )
                var fake1: FakeGatewayProcess? = FakeGatewayProcess.start(port)
                var fake2: FakeGatewayProcess? = null
                try {
                    model.addGateway(remoteGateway("g1", fake1!!.endpoint))
                    awaitState(model, "g1") { it is ConnectionState.Connected }

                    // Drop the server so the socket enters Reconnecting.
                    fake1.close()
                    fake1 = null
                    awaitState(model, "g1") { it is ConnectionState.Reconnecting }

                    // Bring the server back on the same port and trigger network change -> redials at once.
                    fake2 = FakeGatewayProcess.start(port)
                    networkFlow.emit(Unit)
                    awaitState(model, "g1") { it is ConnectionState.Connected }
                    assertEquals(ConnectionState.Connected, model.stateFor("g1"))
                } finally {
                    model.close()
                    client.close()
                    manager.close()
                    fake1?.close()
                    fake2?.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 15_000)
    fun disconnectWhileConnectIsInFlightEndsDisconnectedNotFailed() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("no_backup")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                manager.addGateway(remoteGateway("g1", "wss://127.0.0.1:47110/api/ws"))
                val connectStarted = kotlinx.coroutines.CompletableDeferred<Unit>()
                val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
                val fakeClient = java.lang.reflect.Proxy.newProxyInstance(
                    tech.route.angelos.android.core.HermesClientInterface::class.java.classLoader,
                    arrayOf(tech.route.angelos.android.core.HermesClientInterface::class.java),
                ) { _, method, args ->
                    when (method.name) {
                        "connect" -> {
                            val cont = args!!.last() as kotlin.coroutines.Continuation<Any?>
                            val job = kotlinx.coroutines.CoroutineScope(dispatcher).launch {
                                connectStarted.complete(Unit)
                                gate.await()
                            }
                            job.invokeOnCompletion { err ->
                                if (err != null) {
                                    cont.resumeWith(Result.failure(err))
                                } else {
                                    cont.resumeWith(Result.success(Unit))
                                }
                            }
                            kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
                        }
                        else -> Unit
                    }
                } as tech.route.angelos.android.core.HermesClientInterface

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    connectStarted.await()
                    assertEquals(ConnectionState.Connecting, model.stateFor("g1"))
                    model.disconnect("g1")
                    assertEquals(ConnectionState.Disconnected, model.stateFor("g1"))
                    gate.complete(Unit)
                    delay(50)
                    assertEquals(ConnectionState.Disconnected, model.stateFor("g1"))
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun localNetworkHostDetectionCoversLanTailscaleAndExcludesLoopback() {
        assertTrue(isLocalNetworkEndpoint("wss://10.0.2.2:47443/api/ws"))
        assertTrue(isLocalNetworkEndpoint("ws://192.168.1.50:8642/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://172.16.0.1/api/ws"))
        assertTrue(isLocalNetworkEndpoint("ws://169.254.1.10/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://my-box.local/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://[fd12:3456:789a::1]:8642/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://[fe80::1]/api/ws"))

        // Tailscale CGNAT (100.64.0.0/10), Tailscale ULA (fd7a:115c:a1e0::/48), MagicDNS (*.ts.net).
        assertTrue(isLocalNetworkEndpoint("wss://100.64.0.1:8642/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://100.127.255.254:8642/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://[fd7a:115c:a1e0::1]:8642/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://my-mac.tail1234.ts.net/api/ws"))
        assertFalse(isLocalNetworkEndpoint("wss://100.63.255.255:8642/api/ws"))
        assertFalse(isLocalNetworkEndpoint("wss://100.128.0.0:8642/api/ws"))
        assertFalse(isLocalNetworkEndpoint("wss://8.8.8.8:8642/api/ws"))

        assertFalse(isLocalNetworkEndpoint("ws://127.0.0.1:47110/api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://localhost:47110/api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://[::1]:47110/api/ws"))
        assertFalse(isLocalNetworkEndpoint("wss://gateway.example.com/api/ws"))
    }

    @Test
    fun endpointMayNeedLocalNetworkResolvesHostnamesOffMainThread() {
        val ioExecutor = Executors.newSingleThreadExecutor { r -> Thread(r, "test-io-dns") }
        val ioDispatcher = ioExecutor.asCoroutineDispatcher()
        try {
            runBlocking {
                val resolverThread = AtomicReference<String>()
                val cgnatHit = endpointMayNeedLocalNetwork(
                    endpoint = "wss://my-short-tailnet-name/api/ws",
                    ioDispatcher = ioDispatcher,
                ) {
                    resolverThread.set(Thread.currentThread().name)
                    arrayOf(InetAddress.getByAddress(byteArrayOf(100, 64, 0, 42)))
                }
                assertTrue(cgnatHit)
                assertTrue(resolverThread.get().startsWith("test-io-dns"))

                val lanHit = endpointMayNeedLocalNetwork(
                    endpoint = "wss://nas.internal/api/ws",
                    ioDispatcher = ioDispatcher,
                ) {
                    arrayOf(InetAddress.getByAddress(byteArrayOf(192.toByte(), 168.toByte(), 1, 10)))
                }
                assertTrue(lanHit)

                val publicMiss = endpointMayNeedLocalNetwork(
                    endpoint = "wss://gateway.example.com/api/ws",
                    ioDispatcher = ioDispatcher,
                ) {
                    arrayOf(InetAddress.getByAddress(byteArrayOf(93, 184.toByte(), 216.toByte(), 34)))
                }
                assertFalse(publicMiss)

                val loopbackMiss = endpointMayNeedLocalNetwork(
                    endpoint = "wss://localhost-alias/api/ws",
                    ioDispatcher = ioDispatcher,
                ) {
                    arrayOf(InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1)))
                }
                assertFalse(loopbackMiss)
            }
        } finally {
            ioDispatcher.close()
        }
    }

    @Test
    fun connectPermissionErrorFlagsGatewayForLocalNetworkPermission() {
        assertTrue(isLocalNetworkPermissionError("connection error: Operation not permitted (os error 1)"))
        assertTrue(isLocalNetworkPermissionError("Permission denied (os error 13)"))
        assertFalse(isLocalNetworkPermissionError("connection error: Connection refused"))
        assertTrue(isConnectionTimeoutError("The gateway did not answer the connection in time."))

        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking {
                val dir = temp.newFolder("perm-error")
                val manager = MultiGatewayManager.withSecretStore(dir.absolutePath, InMemoryStore())
                val gw = GatewayConfig(
                    id = "gw-tailscale",
                    name = "Tailscale Box",
                    endpoint = "wss://gateway.example.com/api/ws",
                    authToken = "tok",
                    operatorName = "Test",
                    isActive = true,
                    mode = "remote",
                    sshHost = null,
                    sshUser = null,
                    sshPort = null,
                    sshKeyPath = null,
                    sshRemotePort = null,
                    credentialKind = "session_token",
                    runsOnThisMac = false,
                    hasAuthToken = true,
                    tokenUnreadableReason = null,
                    pinnedCaPem = null,
                )
                manager.addGateway(gw)

                val fakeClient = Proxy.newProxyInstance(
                    HermesClientInterface::class.java.classLoader,
                    arrayOf(HermesClientInterface::class.java),
                ) { _, method, _ ->
                    when (method.name) {
                        "connect" -> throw IllegalStateException(
                            "connection error: Operation not permitted (os error 1)",
                        )
                        else -> Unit
                    }
                } as HermesClientInterface

                val model = AppModel(
                    manager = manager,
                    client = fakeClient,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                )
                try {
                    withTimeout(5_000) {
                        while ("gw-tailscale" !in model.needsLocalNetworkPermission.value) {
                            delay(20)
                        }
                    }
                    val state = model.connections.value["gw-tailscale"]
                    assertTrue(state is ConnectionState.Failed)
                    assertTrue((state as ConnectionState.Failed).message.contains("Operation not permitted"))

                    model.clearLocalNetworkPermissionNeeded("gw-tailscale")
                    assertFalse("gw-tailscale" in model.needsLocalNetworkPermission.value)
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }
}
