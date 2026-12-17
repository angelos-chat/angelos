package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class GatewayPasswordAuthTest {
    @get:Rule
    val temp = TemporaryFolder()

    private fun passwordGateway(
        id: String = "g-pw",
        endpoint: String = "https://gw.example/hermes/api/ws",
        hasAuthToken: Boolean = true,
        tokenUnreadableReason: String? = null,
        authUsername: String? = "alice",
        pinnedCaPem: String? = null,
        paused: Boolean = false,
    ): GatewayConfig = remoteGateway(id, endpoint).copy(
        authToken = null,
        credentialKind = CREDENTIAL_PASSWORD,
        hasAuthToken = hasAuthToken,
        tokenUnreadableReason = tokenUnreadableReason,
        authUsername = authUsername,
        pinnedCaPem = pinnedCaPem,
        paused = paused,
    )

    @Test
    fun signedOutPredicateCoversSignedInSignedOutUnreadableAndLegacyKinds() {
        assertTrue(passwordGateway(hasAuthToken = false, tokenUnreadableReason = null).isSignedOutPassword)
        assertFalse(passwordGateway(hasAuthToken = true, tokenUnreadableReason = null).isSignedOutPassword)
        // Unreadable Keystore is NOT signed out: no prompt and no silent wipe (D8).
        assertFalse(passwordGateway(hasAuthToken = false, tokenUnreadableReason = "Keystore key invalidated").isSignedOutPassword)
        assertFalse(remoteGateway("g-tok", "wss://gw.example/api/ws").copy(hasAuthToken = false).isSignedOutPassword)
        assertFalse(remoteGateway("g-tkt", "wss://gw.example/api/ws").copy(credentialKind = "ticket", hasAuthToken = false).isSignedOutPassword)
    }

    @Test
    fun samePasswordTargetComparesNormalizedOriginPrefixAndPinnedCa() {
        val saved = passwordGateway(endpoint = "https://gw.example:443/hermes/api/ws", pinnedCaPem = "PEM-A")
        assertTrue(samePasswordTarget(saved, "wss://GW.EXAMPLE/hermes", "  PEM-A  "))
        assertTrue(samePasswordTarget(saved, "wss://gw.example/hermes/api/ws?foo=1", "PEM-A"))
        assertFalse(samePasswordTarget(saved, "ws://gw.example/hermes/api/ws", "PEM-A"))
        assertFalse(samePasswordTarget(saved, "wss://gw.example/other/api/ws", "PEM-A"))
        assertFalse(samePasswordTarget(saved, "wss://gw.example/hermes/api/ws", "PEM-B"))
        assertFalse(samePasswordTarget(saved, "wss://gw.example/hermes/api/ws", null))
        assertFalse(samePasswordTarget(saved.copy(mode = "ssh"), "wss://gw.example/hermes/api/ws", "PEM-A"))

        val rootSaved = passwordGateway(endpoint = "wss://gw.example/api/ws")
        assertTrue(samePasswordTarget(rootSaved, "https://gw.example/", null))
        assertTrue(samePasswordTarget(rootSaved, "https://gw.example", null))
    }

    @Test
    fun insecureNonLoopbackCoversLanAndPublicExcludesHttpsAndLoopback() {
        assertTrue(DirectAddressState.initial(null).onAddressChange("192.168.1.5:8642").insecureNonLoopback)
        assertTrue(DirectAddressState.initial(null).onAddressChange("http://100.64.0.1:8642").insecureNonLoopback)
        assertTrue(DirectAddressState.initial(null).onAddressChange("ws://gateway.example.com/api/ws").insecureNonLoopback)
        assertFalse(DirectAddressState.initial(null).onAddressChange("https://192.168.1.5:8642").insecureNonLoopback)
        assertFalse(DirectAddressState.initial(null).onAddressChange("gateway.example.com").insecureNonLoopback)
        assertFalse(DirectAddressState.initial(null).onAddressChange("localhost:8642").insecureNonLoopback)
        assertFalse(DirectAddressState.initial(null).onAddressChange("127.0.0.1:8642").insecureNonLoopback)
        assertFalse(DirectAddressState.initial(null).onAddressChange("[::1]:8642").insecureNonLoopback)
    }

    @Test
    fun formatUserErrorPreservesCoreMessagesForAllPasswordRefusedReasons() {
        val reasons = listOf(
            "wrong_password" to "Wrong username or password.",
            "rate_limited" to "Too many sign-in attempts. Wait a few minutes and try again.",
            "no_password_login" to "This gateway doesn't offer password sign-in. Use Session token, or set one up with `hermes webapp password`.",
            "no_sign_in" to "This gateway has no sign-in. Choose Session token and leave it empty.",
            "auth_unavailable" to "The gateway couldn't check your password right now. Try again later.",
            "sign_in_interrupted" to "Sign-in was interrupted. Try again.",
            "wrong_host" to "This gateway signs in at auth.example.com. Use that address.",
            "browser_sign_in_only" to "This gateway signs in through a browser, which this app doesn't support yet.",
            "needs_secure_storage" to "Password sign-in needs secure storage on this device.",
            "sign_in_required" to "Your sign-in to Home expired. Sign in again.",
        )
        for ((reason, msg) in reasons) {
            assertEquals(msg, formatUserError(HermesException.Refused(reason, msg)))
        }
        assertEquals("Timed out waiting for auth request.", formatUserError(HermesException.Timeout("auth request")))
    }

    @Test
    fun connectionDisplayPromptsSignInOnlyForSignedOutPasswordGateways() {
        val expired = ConnectionState.Failed("Your sign-in to Home expired. Sign in again.")
        assertEquals(
            ConnectionBanner.Failed(expired.message, needsLocalNetwork = false, needsSignIn = true),
            ConnectionDisplay.resolve(expired, isOnline = true, elapsedMs = 0L, localNetworkMissing = true, signedOutPassword = true),
        )
        assertEquals(
            ConnectionBanner.Failed(expired.message, needsLocalNetwork = false, needsSignIn = false),
            ConnectionDisplay.resolve(expired, isOnline = true, elapsedMs = 0L, signedOutPassword = false),
        )
        assertEquals(
            ConnectionBanner.SignedOut,
            ConnectionDisplay.resolve(ConnectionState.Disconnected, isOnline = true, elapsedMs = 0L, signedOutPassword = true),
        )
        assertEquals(
            ConnectionBanner.Paused,
            ConnectionDisplay.resolve(expired, isOnline = true, elapsedMs = 0L, paused = true, signedOutPassword = true),
        )
        assertEquals(
            ConnectionBanner.Offline,
            ConnectionDisplay.resolve(expired, isOnline = false, elapsedMs = 0L, signedOutPassword = true),
        )
    }

    @Test(timeout = 15_000)
    fun redialSkipsSignedOutPasswordAndSignInSignOutFlowsRespectD8D9D11() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("pw-flow")
                val manager = MultiGatewayManager(dir.absolutePath)
                val core = HermesClient(manager)
                val dials = CopyOnWriteArrayList<String>()
                val signedOutIds = CopyOnWriteArrayList<String>()
                val probedPasswords = CopyOnWriteArrayList<Triple<String, String, String>>()
                val tokenGw = remoteGateway("g-tok", "wss://tok.example/api/ws").copy(isActive = true)
                val initialPw = passwordGateway("g-pw", "wss://pw.example/api/ws", hasAuthToken = false, authUsername = "alice")
                val readableUnreadablePw = passwordGateway(
                    "g-unreadable",
                    "wss://lock.example/api/ws",
                    hasAuthToken = false,
                    tokenUnreadableReason = "Keystore locked",
                )
                val registryView = AtomicReference(listOf(tokenGw, initialPw, readableUnreadablePw))
                var failToken = true
                lateinit var gwListener: GatewayListener
                val fake = object : HermesClientInterface by core {
                    override fun setListener(listener: GatewayListener) { gwListener = listener }
                    override suspend fun connect(gatewayId: String) {
                        dials += gatewayId
                        if (gatewayId == "g-tok" && failToken) throw HermesException.Connection("unreachable")
                        if (gatewayId == "g-unreadable") {
                            registryView.set(registryView.get().map {
                                if (it.id == gatewayId) it.copy(hasAuthToken = true, tokenUnreadableReason = null) else it
                            })
                        }
                        gwListener.onConnectionState(gatewayId, ConnectionStatus.Connected)
                    }
                    override fun disconnect(gatewayId: String) = Unit
                    override suspend fun networkChanged() = Unit
                    override suspend fun appForegrounded() = Unit
                    override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = emptyList()
                    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = emptyList()
                    override fun hasRestAccess(gatewayId: String): Boolean = false
                }
                var signInError: Throwable? = null
                val networkFlow = MutableSharedFlow<Unit>(extraBufferCapacity = 4)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    connectivity = object : Connectivity { override val networkChanges = networkFlow },
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    initialGateways = registryView.get(),
                    passwordProber = { cfg, user, pass, _ ->
                        probedPasswords += Triple(cfg.endpoint, user, pass)
                        19L
                    },
                    gatewaySignerIn = { cfg, user, _ ->
                        signInError?.let { throw it }
                        val saved = cfg.copy(authToken = null, credentialKind = CREDENTIAL_PASSWORD, hasAuthToken = true, authUsername = user)
                        registryView.set(registryView.get().map { if (it.id == saved.id) saved else it })
                        saved
                    },
                    gatewaySignerOut = { id ->
                        signedOutIds += id
                        registryView.set(registryView.get().map { if (it.id == id) it.copy(hasAuthToken = false) else it })
                    },
                )
                model.gatewayListReader = { registryView.get() }
                try {
                    withTimeout(3_000) {
                        while (model.stateFor("g-tok") !is ConnectionState.Failed ||
                            model.stateFor("g-unreadable") != ConnectionState.Connected
                        ) {
                            delay(10)
                        }
                    }
                    assertFalse("signed-out password gateway must be skipped on startup", "g-pw" in dials)
                    assertTrue("unreadable Keystore gateway is NOT signed out", "g-unreadable" in dials)
                    withTimeout(3_000) {
                        while (model.gateways.value.first { it.id == "g-unreadable" }.tokenUnreadableReason != null) delay(10)
                    }
                    assertTrue("successful connect must clear unreadable state", model.gateways.value.first { it.id == "g-unreadable" }.hasAuthToken)

                    // Foreground and network-change redials skip signed-out password gateway (D8).
                    dials.clear()
                    failToken = false
                    model.onForeground()
                    networkFlow.emit(Unit)
                    withTimeout(3_000) { while (model.stateFor("g-tok") != ConnectionState.Connected) delay(10) }
                    delay(50)
                    assertFalse("signed-out password gateway must be skipped on foreground/network redial", "g-pw" in dials)

                    // Unsaved password probe passes typed credentials to probePasswordGateway (D10).
                    assertEquals(19L, model.testPasswordGateway(initialPw, "alice", "s3cr3t"))
                    assertEquals(listOf(Triple("wss://pw.example/api/ws", "alice", "s3cr3t")), probedPasswords.toList())

                    // Failed sign-in leaves config & connection untouched (D9).
                    signInError = HermesException.Refused("wrong_password", "Wrong username or password.")
                    val failedErr = runCatching { model.signInGateway(initialPw, "alice", "wrong") }.exceptionOrNull()
                    assertEquals("Wrong username or password.", formatUserError(failedErr!!))
                    assertFalse("failed sign-in must not dial", "g-pw" in dials)

                    // Successful sign-in reloads gateways and connects (D9).
                    signInError = null
                    model.signInGateway(initialPw, "alice", "correct")
                    withTimeout(3_000) { while (model.stateFor("g-pw") != ConnectionState.Connected) delay(10) }
                    assertTrue(model.gateways.value.first { it.id == "g-pw" }.hasAuthToken)

                    // Sign out disconnects, reloads, and does NOT auto-redial (D11).
                    dials.clear()
                    model.signOutGateway("g-pw")
                    assertEquals(listOf("g-pw"), signedOutIds.toList())
                    assertEquals(ConnectionState.Disconnected, model.stateFor("g-pw"))
                    assertTrue(model.gateways.value.first { it.id == "g-pw" }.isSignedOutPassword)
                    model.onForeground()
                    networkFlow.emit(Unit)
                    delay(80)
                    assertTrue("sign-out must not auto-redial", dials.isEmpty())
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
