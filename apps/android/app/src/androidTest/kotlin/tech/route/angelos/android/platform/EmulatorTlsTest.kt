package tech.route.angelos.android.platform

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.probeGateway
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import java.io.File
import java.util.UUID
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Verifies real TLS (`rustls` + `rustls-platform-verifier`) on the emulator against
 * `tools/fake-gateway --tls-port ... --tls-ca ...` reached via `10.0.2.2`.
 */
@RunWith(AndroidJUnit4::class)
class EmulatorTlsTest {
    private fun isLocalNetworkEndpointCheck(endpoint: String): Boolean =
        tech.route.angelos.android.model.isLocalNetworkEndpoint(endpoint)

    private class Recorder : GatewayListener {
        val states = CopyOnWriteArrayList<ConnectionStatus>()
        override fun onConnectionState(gatewayId: String, status: ConnectionStatus) {
            states.add(status)
        }
        override fun onSessionEvent(gatewayId: String, sessionId: String, event: SessionEvent) = Unit
        override fun onGatewayEvent(gatewayId: String, eventType: String, payloadJson: String) = Unit
    }

    @Test
    fun pinnedCaConnectsOverWssAndHttpsWhileUnpinnedPrivateCaIsRefused() = runBlocking {
        val args = InstrumentationRegistry.getArguments()
        if (args.getString("skipTls") == "true") {
            assumeTrue("skipTls=true was passed", false)
        }
        val endpoint = args.getString("tlsEndpoint")
        val caPemB64 = args.getString("tlsCaPemB64")
        assertTrue(
            "tlsEndpoint and tlsCaPemB64 instrumentation args must be set (or pass skipTls=true)",
            !endpoint.isNullOrBlank() && !caPemB64.isNullOrBlank(),
        )
        // `userCaInstalled=true`: the fake's CA was installed as a user CA on this device, which a
        // debuggable build trusts (network_security_config.xml `debug-overrides`) and a release
        // build must not.
        val userCaInstalled = args.getString("userCaInstalled") == "true"
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val debuggable = context.applicationInfo.flags and
            android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE != 0
        android.util.Log.i("EmulatorTlsTest", "debuggable=$debuggable userCaInstalled=$userCaInstalled")
        if (android.os.Build.VERSION.SDK_INT >= 37 && isLocalNetworkEndpointCheck(endpoint!!)) {
            instrumentation.uiAutomation.grantRuntimePermission(
                context.packageName,
                android.Manifest.permission.ACCESS_LOCAL_NETWORK,
            )
        }

        val caPem = String(java.util.Base64.getDecoder().decode(caPemB64!!), Charsets.UTF_8)
        (context.applicationContext as tech.route.angelos.android.HermesApplication).appModel.await()
        val dir = File(context.noBackupFilesDir, "tls-test-${UUID.randomUUID()}").apply { mkdirs() }
        try {
            val baseConfig = GatewayConfig(
                id = "tls-gw",
                name = "TLS Fake",
                endpoint = endpoint!!,
                authToken = "tls-test-token",
                operatorName = "Ana",
                isActive = true,
                mode = "remote",
                sshHost = null,
                sshUser = null,
                sshPort = null,
                sshKeyPath = null,
                sshRemotePort = null,
                credentialKind = "session_token",
                runsOnThisMac = false,
            )

            // 1. Without a pinned CA the private CA is refused, unless this is a debuggable build
            //    and the CA is installed as a user CA.
            val expectTrusted = userCaInstalled && debuggable
            android.util.Log.i("EmulatorTlsTest", "step 1: probing unpinned $endpoint (expect trusted=$expectTrusted)")
            try {
                probeGateway(baseConfig, 15_000uL)
                if (!expectTrusted) fail("expected unpinned private CA to be refused")
                android.util.Log.i("EmulatorTlsTest", "step 1 trusted the user-installed CA as expected")
            } catch (e: HermesException.Connection) {
                if (expectTrusted) fail("expected the user-installed CA to be trusted in a debug build: ${e.message}")
                android.util.Log.i("EmulatorTlsTest", "step 1 refused as expected: ${e.message}")
            }

            // 2. With pinned CA, wss:// + GatewayListener + https:// REST all succeed.
            android.util.Log.i("EmulatorTlsTest", "step 2: probing pinned")
            val pinned = baseConfig.copy(pinnedCaPem = caPem)
            val rtt = probeGateway(pinned, 15_000uL)
            android.util.Log.i("EmulatorTlsTest", "step 2 succeeded: $rtt ms")
            assertTrue(rtt >= 0uL)

            val store = KeystoreSecretStore(File(dir, "secrets"))
            MultiGatewayManager.withSecretStore(dir.path, store).use { manager ->
                manager.addGateway(pinned)
                HermesClient(manager).use { client ->
                    val recorder = Recorder()
                    client.setListener(recorder)
                    client.connect("tls-gw")
                    assertEquals(
                        listOf(ConnectionStatus.Connecting, ConnectionStatus.Connected),
                        recorder.states.toList(),
                    )
                    assertTrue(client.ping("tls-gw"))
                    val sessions = client.sidebar("tls-gw", 10u).flatMap { it.sessions }
                    assertTrue(sessions.any { it.sessionId == "fake-welcome" })
                    client.disconnect("tls-gw")
                    client.clearListener()
                }
            }
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test
    fun revokedLocalNetworkPermissionFailsThenConnectsWhenGranted() = runBlocking {
        val args = InstrumentationRegistry.getArguments()
        if (args.getString("skipTls") == "true") {
            assumeTrue("skipTls=true was passed", false)
        }
        val endpoint = args.getString("tlsEndpoint")
        val caPemB64 = args.getString("tlsCaPemB64")
        assertTrue(
            "tlsEndpoint and tlsCaPemB64 instrumentation args must be set (or pass skipTls=true)",
            !endpoint.isNullOrBlank() && !caPemB64.isNullOrBlank(),
        )
        assumeTrue("Requires API 37+ ACCESS_LOCAL_NETWORK", android.os.Build.VERSION.SDK_INT >= 37)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        assumeTrue(
            "Run with ACCESS_LOCAL_NETWORK revoked (adb shell pm revoke) to verify denial path",
            !hasLocalNetworkPermission(context),
        )

        val caPem = String(java.util.Base64.getDecoder().decode(caPemB64!!), Charsets.UTF_8)
        (context.applicationContext as tech.route.angelos.android.HermesApplication).appModel.await()
        val dir = File(context.noBackupFilesDir, "tls-revoked-${UUID.randomUUID()}").apply { mkdirs() }
        try {
            val config = GatewayConfig(
                id = "tls-gw",
                name = "TLS Fake",
                endpoint = endpoint!!,
                authToken = "tls-test-token",
                operatorName = "Ana",
                isActive = true,
                mode = "remote",
                sshHost = null,
                sshUser = null,
                sshPort = null,
                sshKeyPath = null,
                sshRemotePort = null,
                credentialKind = "session_token",
                runsOnThisMac = false,
                pinnedCaPem = caPem,
            )
            try {
                probeGateway(config, 5_000uL)
                fail("expected probeGateway to fail while ACCESS_LOCAL_NETWORK is revoked")
            } catch (e: Throwable) {
                android.util.Log.i("EmulatorTlsTest", "revoked-probe-error: ${e.message}")
            }
            val store = KeystoreSecretStore(File(dir, "secrets"))
            MultiGatewayManager.withSecretStore(dir.path, store).use { manager ->
                manager.addGateway(config)
                HermesClient(manager).use { client ->
                    AppModel(manager = manager, client = client).use { model ->
                        withTimeout(35_000) {
                            while (model.connections.value["tls-gw"] !is ConnectionState.Failed) {
                                delay(50)
                            }
                        }
                        val failed = model.connections.value["tls-gw"] as ConnectionState.Failed
                        android.util.Log.i(
                            "EmulatorTlsTest",
                            "revoked-local-network-error: ${failed.message}",
                        )
                        assertTrue(
                            "Expected needsLocalNetworkPermission to flag tls-gw for error: ${failed.message}",
                            "tls-gw" in model.needsLocalNetworkPermission.value,
                        )

                        instrumentation.uiAutomation.grantRuntimePermission(
                            context.packageName,
                            android.Manifest.permission.ACCESS_LOCAL_NETWORK,
                        )
                        model.clearLocalNetworkPermissionNeeded()
                        model.connectAll()
                        withTimeout(15_000) {
                            while (model.connections.value["tls-gw"] != ConnectionState.Connected) {
                                delay(50)
                            }
                        }
                        assertEquals(
                            ConnectionState.Connected,
                            model.connections.value["tls-gw"],
                        )
                    }
                }
            }
        } finally {
            dir.deleteRecursively()
        }
    }
}
