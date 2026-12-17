package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.SecretStoreException
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CREDENTIAL_PASSWORD
import tech.route.angelos.android.model.ChatCache
import tech.route.angelos.android.model.ChatCacheCodec
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.InMemoryChatCacheStore
import tech.route.angelos.android.model.chatCacheScope
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.asCoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class GatewayPasswordUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun text(id: Int, vararg args: Any): String = compose.activity.getString(id, *args)

    private fun passwordGateway(
        id: String = "gw-pw",
        name: String = "Home",
        endpoint: String = "wss://gw.example/api/ws",
        hasAuthToken: Boolean = true,
        authUsername: String? = "alice",
        tokenUnreadableReason: String? = null,
    ) = GatewayConfig(
        id = id,
        name = name,
        endpoint = endpoint,
        authToken = null,
        operatorName = "Ana",
        isActive = true,
        mode = "remote",
        sshHost = null,
        sshUser = null,
        sshPort = null,
        sshKeyPath = null,
        sshRemotePort = null,
        credentialKind = CREDENTIAL_PASSWORD,
        runsOnThisMac = false,
        hasAuthToken = hasAuthToken,
        tokenUnreadableReason = tokenUnreadableReason,
        authUsername = authUsername,
    )

    private fun fakeClient(core: HermesClient, onListener: (GatewayListener) -> Unit = {}): HermesClientInterface =
        object : HermesClientInterface by core {
            override fun setListener(listener: GatewayListener) = onListener(listener)
            override suspend fun connect(gatewayId: String) = Unit
            override fun disconnect(gatewayId: String) = Unit
            override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = emptyList()
            override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = emptyList()
            override fun hasRestAccess(gatewayId: String): Boolean = false
            override suspend fun appForegrounded() = Unit
            override suspend fun networkChanged() = Unit
        }

    @Test
    fun newDirectDefaultsToPasswordShowsD13WarningProbesUnsavedAndMapsFailure() {
        val dir = directory.newFolder("new-pw")
        val manager = MultiGatewayManager(dir.absolutePath)
        val core = HermesClient(manager)
        val io = Executors.newSingleThreadExecutor()
        val probedUnsaved = CopyOnWriteArrayList<Triple<String, String, String>>()
        val signInAttempts = CopyOnWriteArrayList<Triple<String, String, String>>()
        val dismissed = AtomicBoolean(false)
        val model = AppModel(
            manager = manager,
            client = fakeClient(core),
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
            passwordProber = { cfg, u, p, _ ->
                probedUnsaved += Triple(cfg.endpoint, u, p)
                27L
            },
            gatewaySignerIn = { cfg, u, p ->
                signInAttempts += Triple(cfg.endpoint, u, p)
                throw HermesException.Refused("wrong_password", "Wrong username or password.")
            },
        )
        try {
            compose.runOnUiThread {
                compose.activity.setContentView(
                    ComposeView(compose.activity).apply {
                        setContent {
                            AngelosTheme {
                                GatewayEditorDialog(
                                    model = model,
                                    existing = null,
                                    defaultOperatorName = "Ana",
                                    isCompact = false,
                                    onDismiss = { dismissed.set(true) },
                                )
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()
            // P2P invite field shows the new helper copy (D9).
            compose.onNodeWithText(text(R.string.gateway_p2p_invite_hint)).performScrollTo().assertIsDisplayed()

            // Switch to Direct: defaults to Password chip with Username/Password fields and Sign in & Add.
            compose.onNodeWithText(text(R.string.gateway_tab_direct)).performClick()
            compose.waitForIdle()
            compose.onNode(isSelectable() and hasText(text(R.string.gateway_credential_password)))
                .performScrollTo().assertIsSelected()
            compose.onNodeWithText(text(R.string.gateway_credential_password_hint)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_sign_in_and_add)).assertIsNotEnabled()
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().assertIsNotEnabled()

            // D13: LAN cleartext shows warning on Password form; loopback does not.
            compose.onNodeWithText(text(R.string.gateway_name)).performScrollTo().performTextInput("LAN Box")
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextInput("192.168.1.5:8642")
            compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextReplacement("127.0.0.1:8642")
            compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).assertDoesNotExist()
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextReplacement("https://gw.example/hermes")
            compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).assertDoesNotExist()

            // Fill credentials -> Test Connection uses probePasswordGateway (D10), Sign in & Add enables.
            compose.onNodeWithTag(GATEWAY_USERNAME_FIELD_TAG).performScrollTo().performTextInput("alice")
            compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).performScrollTo().performTextInput("p@ss")
            compose.onNodeWithText(text(R.string.gateway_sign_in_and_add)).assertIsEnabled()
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().assertIsEnabled().performClick()
            compose.waitForModel(10_000) { probedUnsaved.isNotEmpty() }
            assertEquals(listOf(Triple("wss://gw.example/hermes", "alice", "p@ss")), probedUnsaved.toList())
            compose.onNodeWithText(text(R.string.gateway_test_reachable, 27)).performScrollTo().assertIsDisplayed()

            // Submit with wrong password -> stays open, displays error inline under password, clears password (D9).
            compose.onNodeWithText(text(R.string.gateway_sign_in_and_add)).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText("Wrong username or password.").fetchSemanticsNodes().isNotEmpty()
            }
            compose.waitForIdle()
            compose.onNodeWithText("Wrong username or password.").assertIsDisplayed()
            assertTrue(
                "auth error must render below password field",
                compose.onNodeWithText("Wrong username or password.").fetchSemanticsNode().boundsInRoot.top >=
                    compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).fetchSemanticsNode().boundsInRoot.bottom,
            )
            assertFalse("dialog must remain open on failed sign-in", dismissed.get())
            assertEquals(1, signInAttempts.size)
            compose.onNodeWithText(text(R.string.gateway_sign_in_and_add)).assertIsNotEnabled()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun signedInEditorSupportsSavedProbeTargetChangeGuardReSignInAndSignOut() {
        val dir = directory.newFolder("signed-in-pw")
        val secrets = ConcurrentHashMap<String, ByteArray>()
        val store = object : SecretStore {
            override fun read(name: String): ByteArray? = secrets[name]
            override fun write(name: String, value: ByteArray) { secrets[name] = value }
            override fun delete(name: String) { secrets.remove(name) }
        }
        val manager = MultiGatewayManager.withSecretStore(dir.absolutePath, store)
        val initial = passwordGateway(hasAuthToken = true, authUsername = "alice")
        manager.addGateway(initial)
        secrets["gateway-session/${initial.id}"] =
            """{"v":1,"access_token":"at","refresh_token":"rt","expires_at":9999999999,"refresh_after":9999999999,"provider":"basic","username":"alice","origin":"https://gw.example","path_prefix":""}"""
                .toByteArray(Charsets.UTF_8)
        val core = HermesClient(manager)
        val io = Executors.newSingleThreadExecutor()
        val savedProbes = CopyOnWriteArrayList<String>()
        val signedOutIds = CopyOnWriteArrayList<String>()
        val model = AppModel(
            manager = manager,
            client = fakeClient(core),
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
            initialGateways = manager.listGateways(),
            gatewayProber = { _, cfg, _ -> savedProbes += cfg.endpoint; 12L },
            gatewaySignerOut = { id ->
                signedOutIds += id
                secrets.remove("gateway-session/$id")
            },
        )
        try {
            compose.runOnUiThread {
                compose.activity.setContentView(
                    ComposeView(compose.activity).apply {
                        setContent {
                            AngelosTheme {
                                GatewayEditorDialog(
                                    model = model,
                                    existing = manager.listGateways().single(),
                                    defaultOperatorName = "Ana",
                                    isCompact = false,
                                    onDismiss = {},
                                )
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()
            compose.onNodeWithText(text(R.string.gateway_signed_in_as, "alice")).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_save_action)).assertIsEnabled()

            // Saved session probe works directly via probeGatewayInManager (D10).
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().assertIsEnabled().performClick()
            compose.waitForModel(10_000) { savedProbes.isNotEmpty() }
            assertEquals(listOf("wss://gw.example/api/ws"), savedProbes.toList())

            // Changing draft target requires typed credentials for both Test and Sign in & Save (D10).
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextReplacement("other.example")
            compose.onNodeWithText(text(R.string.gateway_sign_in_and_save)).assertIsNotEnabled()
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().assertIsNotEnabled()
            compose.onNodeWithTag(GATEWAY_USERNAME_FIELD_TAG).performScrollTo().assertIsDisplayed()

            // Reverting target restores signed-in state; Sign in again reveals fields with username prefilled.
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextReplacement("gw.example")
            compose.onNodeWithTag(GATEWAY_SIGN_IN_AGAIN_BUTTON_TAG).performScrollTo().performClick()
            compose.onNodeWithText("alice").performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).performScrollTo().assertIsDisplayed()

            // Sign out calls signOutGateway, reloads, and leaves the form ready with username prefilled (D11).
            compose.onNodeWithTag(GATEWAY_SIGN_OUT_BUTTON_TAG).performScrollTo().performClick()
            compose.waitForModel(10_000) { signedOutIds.isNotEmpty() && !model.gateways.value.single().hasAuthToken }
            compose.onNodeWithTag(GATEWAY_SIGN_OUT_BUTTON_TAG).assertDoesNotExist()
            compose.onNodeWithText(text(R.string.gateway_sign_in_and_save)).assertIsNotEnabled()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun expiredPasswordGatewayBannerOffersSignInAndOpensEditorWithUsernamePrefilled() {
        val dir = directory.newFolder("expired-banner")
        val manager = MultiGatewayManager(dir.absolutePath)
        val signedOut = passwordGateway(hasAuthToken = false, authUsername = "alice")
        manager.addGateway(signedOut)
        val core = HermesClient(manager)
        val io = Executors.newSingleThreadExecutor()
        lateinit var listener: GatewayListener
        val model = AppModel(
            manager = manager,
            client = fakeClient(core) { listener = it },
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
            initialGateways = manager.listGateways(),
        )
        try {
            compose.runOnUiThread {
                compose.activity.setContentView(
                    ComposeView(compose.activity).apply {
                        setContent { AngelosTheme { AngelosApp(model = model) } }
                    },
                )
            }
            compose.waitForIdle()
            listener.onConnectionState(signedOut.id, ConnectionStatus.Failed("Your sign-in to Home expired. Sign in again."))
            compose.waitUntil(10_000) { model.stateFor(signedOut.id) is ConnectionState.Failed }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("gateway-sign-in").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag("gateway-retry").assertDoesNotExist()
            compose.onNodeWithTag("gateway-sign-in").performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(GATEWAY_EDITOR_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(hasText("alice") and hasAnyAncestor(hasTestTag(GATEWAY_EDITOR_TAG)))
                .performScrollTo().assertIsDisplayed()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun cancelledReSignInThenPlainSaveKeepsUsernameAndCache() {
        val secrets = ConcurrentHashMap<String, ByteArray>()
        val store = object : SecretStore {
            override fun read(name: String): ByteArray? = secrets[name]
            override fun write(name: String, value: ByteArray) { secrets[name] = value }
            override fun delete(name: String) { secrets.remove(name) }
        }
        val manager = MultiGatewayManager.withSecretStore(directory.newFolder("cancel-resignin").absolutePath, store)
        val initial = passwordGateway(hasAuthToken = true, authUsername = "alice")
        manager.addGateway(initial)
        secrets["gateway-session/${initial.id}"] =
            """{"v":1,"access_token":"at","refresh_token":"rt","expires_at":9999999999,"refresh_after":9999999999,"provider":"basic","username":"alice","origin":"https://gw.example","path_prefix":""}""".toByteArray()
        val cacheStore = InMemoryChatCacheStore().apply {
            write(ChatCache.listSlot(initial.id), ChatCacheCodec.encodeList(chatCacheScope(initial), emptyList(), 1L))
        }
        val core = HermesClient(manager); val io = Executors.newSingleThreadExecutor(); val dismissed = AtomicBoolean(false)
        val model = AppModel(manager, fakeClient(core), chatCacheStore = cacheStore, ioDispatcher = io.asCoroutineDispatcher(), hostResolver = { emptyArray() }, initialGateways = manager.listGateways())
        try {
            compose.runOnUiThread {
                compose.activity.setContentView(ComposeView(compose.activity).apply {
                    setContent { AngelosTheme { GatewayEditorDialog(model, manager.listGateways().single(), "Ana", false, onDismiss = { dismissed.set(true) }) } }
                })
            }
            compose.waitForIdle()
            compose.onNodeWithTag(GATEWAY_SIGN_IN_AGAIN_BUTTON_TAG).performScrollTo().performClick()
            compose.onNodeWithTag(GATEWAY_USERNAME_FIELD_TAG).performScrollTo().performTextReplacement("bob")
            compose.onNodeWithText(text(R.string.gateway_cancel)).performScrollTo().performClick()
            compose.onNodeWithTag(GATEWAY_SIGN_IN_AGAIN_BUTTON_TAG).performScrollTo().performClick()
            compose.onNodeWithText("alice").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_cancel)).performScrollTo().performClick()
            // Even without Cancel (e.g. reverted target edit), plain Save keeps the live authUsername.
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextReplacement("other.example")
            compose.onNodeWithTag(GATEWAY_USERNAME_FIELD_TAG).performScrollTo().performTextReplacement("charlie")
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextReplacement("gw.example")
            compose.onNodeWithText(text(R.string.gateway_name)).performScrollTo().performTextReplacement("Home Renamed")
            compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
            compose.waitForModel(10_000) { dismissed.get() && model.gateways.value.single().name == "Home Renamed" }
            io.submit {}.get()
            assertEquals("alice", model.gateways.value.single().authUsername)
            assertNotNull("plain Save must keep cached chats", cacheStore.read(ChatCache.listSlot(initial.id)))
        } finally {
            compose.runOnUiThread { model.close() }; core.close(); manager.close(); io.shutdownNow()
        }
    }

    @Test
    fun unreadableKeystoreHidesCredentialsAndAllowsPlainSave() {
        val store = object : SecretStore {
            override fun read(name: String): ByteArray? = throw SecretStoreException.Unreadable("Keystore locked")
            override fun write(name: String, value: ByteArray) = Unit
            override fun delete(name: String) = Unit
        }
        val manager = MultiGatewayManager.withSecretStore(directory.newFolder("unreadable-pw").absolutePath, store)
        manager.addGateway(passwordGateway(hasAuthToken = false, authUsername = "alice"))
        val core = HermesClient(manager); val io = Executors.newSingleThreadExecutor(); val dismissed = AtomicBoolean(false)
        val model = AppModel(manager, fakeClient(core), ioDispatcher = io.asCoroutineDispatcher(), hostResolver = { emptyArray() }, initialGateways = manager.listGateways())
        try {
            compose.runOnUiThread {
                compose.activity.setContentView(ComposeView(compose.activity).apply {
                    setContent { AngelosTheme { GatewayEditorDialog(model, manager.listGateways().single(), "Ana", false, onDismiss = { dismissed.set(true) }) } }
                })
            }
            compose.waitForIdle()
            compose.onNodeWithText(text(R.string.gateway_sign_in_unreadable)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(GATEWAY_USERNAME_FIELD_TAG).assertDoesNotExist()
            compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).assertDoesNotExist()
            compose.onNodeWithTag(GATEWAY_SIGN_OUT_BUTTON_TAG).assertDoesNotExist()
            compose.onNodeWithTag(GATEWAY_SIGN_IN_AGAIN_BUTTON_TAG).performScrollTo().assertIsDisplayed().performClick()
            compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_cancel)).performScrollTo().performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performScrollTo().performTextReplacement("Home Unreadable")
            compose.onNodeWithText(text(R.string.gateway_save_action)).assertIsEnabled().performClick()
            compose.waitForModel(10_000) { dismissed.get() && model.gateways.value.single().name == "Home Unreadable" }
            assertEquals("alice", model.gateways.value.single().authUsername)
        } finally {
            compose.runOnUiThread { model.close() }; core.close(); manager.close(); io.shutdownNow()
        }
    }
}
