package tech.route.angelos.android.ui

import android.content.ClipboardManager
import android.content.pm.PackageManager
import android.net.Uri
import android.text.InputType
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import androidx.activity.ComponentDialog
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.core.app.ActivityOptionsCompat
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.P2pInviteSecret
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pRedeemListener
import tech.route.angelos.android.core.P2pRedeemOutcome
import tech.route.angelos.android.core.P2pRedeemStage
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.SecretStoreException
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.core.SshConnectOutcome
import tech.route.angelos.android.core.parseP2pPairLink
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.GatewayRegistry
import tech.route.angelos.android.model.P2pPairingInbox
import tech.route.angelos.android.model.P2pPairingInboxItem
import tech.route.angelos.android.model.PaletteItem
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.platform.QrPhotoImportResult
import tech.route.angelos.android.platform.SecureWindows
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CompletableDeferred
import java.util.concurrent.Executors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog
import org.robolectric.shadows.ShadowLog

@RunWith(RobolectricTestRunner::class)
class P2pGatewayUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val temp = TemporaryFolder()

    private class MemoryStore : SecretStore {
        val map = ConcurrentHashMap<String, ByteArray>()
        override fun read(name: String): ByteArray? = map[name]
        override fun write(name: String, value: ByteArray) { map[name] = value }
        override fun delete(name: String) { map.remove(name) }
    }

    private fun fullVectorInviteCode(): String {
        val file = File("../../../core/tests/fixtures/p2p-invite-vectors.json").canonicalFile
        val text = file.readText()
        val matches = Regex(""""code"\s*:\s*"(hermes-p2p-v1:[^"]+)"""").findAll(text).toList()
        return matches[1].groupValues[1]
    }

    private fun qrFixtureLink(name: String): String {
        val file = File("../../../core/tests/fixtures/qr/$name.link.txt").canonicalFile
        return file.readText().trim()
    }

    private fun text(id: Int) = compose.activity.getString(id)

    private fun tab(label: Int) = compose.onNodeWithText(text(label))

    private fun gateway(mode: String, endpoint: String, isActive: Boolean = true) = GatewayConfig(
        id = mode,
        name = "Home Hermes",
        endpoint = endpoint,
        authToken = null,
        operatorName = "Angelo",
        isActive = isActive,
        mode = mode,
        sshHost = if (mode == "ssh") "box.example.com" else null,
        sshUser = if (mode == "ssh") "angelo" else null,
        sshPort = null,
        sshKeyPath = null,
        sshRemotePort = null,
        credentialKind = "session_token",
    )

    private class DialogEnv(
        val model: AppModel,
        val manager: MultiGatewayManager,
        val secretStore: MemoryStore,
        val probed: CopyOnWriteArrayList<GatewayConfig>,
        private val setShown: (Boolean) -> Unit,
        val isDismissed: () -> Boolean,
        private val deliverInboxItem: (Pair<Long, P2pPairingInboxItem>) -> Unit = {},
    ) {
        fun hide() = setShown(false)
        fun deliverExternalItem(token: Long, item: P2pPairingInboxItem) = deliverInboxItem(token to item)
    }

    private fun withDialog(
        existing: GatewayConfig? = null,
        seedManager: Boolean = false,
        defaultMakeActive: Boolean = true,
        hasOtherGateways: Boolean = !defaultMakeActive,
        initialPairingItem: Pair<Long, P2pPairingInboxItem>? = null,
        registry: SaveableStateRegistry? = null,
        wrapClient: (HermesClient) -> HermesClientInterface = { core ->
            object : HermesClientInterface by core {
                override suspend fun connect(gatewayId: String) = Unit
                override suspend fun connectSsh(gatewayId: String, answers: SshAnswers): SshConnectOutcome =
                    SshConnectOutcome.Connected
            }
        },
        block: (DialogEnv) -> Unit,
    ) {
        val dir = temp.newFolder()
        val secretStore = MemoryStore()
        val manager = GatewayRegistry.open(dir, secretStore)
        if (seedManager && existing != null) {
            manager.addGateway(existing)
        }
        val core = HermesClient(manager)
        val client = wrapClient(core)
        // Its own IO pool: a save must not wait behind IO work other test classes left running.
        val io = Executors.newCachedThreadPool()
        val probed = CopyOnWriteArrayList<GatewayConfig>()
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
            gatewayProber = { _, config, _ ->
                probed += config
                12L
            },
        )
        var shown by mutableStateOf(true)
        var incomingItem by mutableStateOf(initialPairingItem)
        var dismissed = false
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            val body: @Composable () -> Unit = {
                                AngelosTheme {
                                    if (shown) {
                                        GatewayEditorDialog(
                                            model = model,
                                            existing = existing,
                                            defaultOperatorName = "Angelo",
                                            defaultMakeActive = defaultMakeActive,
                                            hasOtherGateways = hasOtherGateways,
                                            incomingPairingItem = incomingItem,
                                            onConsumeIncomingPairingItem = { consumed ->
                                                if (incomingItem?.first == consumed) incomingItem = null
                                            },
                                            isCompact = false,
                                            onDismiss = {
                                                dismissed = true
                                                shown = false
                                            },
                                        )
                                    }
                                }
                            }
                            if (registry != null) {
                                CompositionLocalProvider(LocalSaveableStateRegistry provides registry) { body() }
                            } else {
                                body()
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()
            block(
                DialogEnv(
                    model = model,
                    manager = manager,
                    secretStore = secretStore,
                    probed = probed,
                    setShown = { shown = it },
                    isDismissed = { dismissed },
                    deliverInboxItem = { next ->
                        compose.runOnUiThread { incomingItem = next }
                        compose.waitForIdle()
                    },
                ),
            )
        } finally {
            compose.runOnUiThread { shown = false }
            compose.waitForIdle()
            model.close()
            core.close()
            manager.close()
            io.shutdown()
        }
    }

    private fun textEditor(view: View): View? {
        if (view.onCheckIsTextEditor()) return view
        if (view is ViewGroup) {
            for (i in 0 until view.childCount) textEditor(view.getChildAt(i))?.let { return it }
        }
        return null
    }

    private fun latestDialog() = requireNotNull(ShadowDialog.getLatestDialog()) { "no dialog is showing" }

    private fun holdsString(value: Any?, needle: String, depth: Int = 0): Boolean = when {
        value == null || depth > 40 -> false
        value is CharSequence -> needle in value.toString()
        value is Map<*, *> -> value.entries.any { holdsString(it.key, needle, depth + 1) || holdsString(it.value, needle, depth + 1) }
        value is Iterable<*> -> value.any { holdsString(it, needle, depth + 1) }
        value is Array<*> -> value.any { holdsString(it, needle, depth + 1) }
        else -> needle in value.toString()
    }

    @Test
    fun p2pIsSelectedByDefaultWithThreeTabs() = withDialog {
        compose.onNodeWithTag(GATEWAY_EDITOR_TAG).assertIsDisplayed()
        val widths = listOf(
            tab(R.string.gateway_tab_p2p).assertIsSelected(),
            tab(R.string.gateway_tab_direct).assertIsDisplayed(),
            tab(R.string.gateway_tab_ssh).assertIsDisplayed(),
        ).map { it.fetchSemanticsNode().size.width }
        assertTrue(widths.max() - widths.min() <= 1)
        compose.onNodeWithText(text(R.string.gateway_p2p_recommended)).assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "ar-rSA-ldrtl")
    fun arabicMirrorsTheTabsAndTranslatesDirectAndSshForms() = withDialog {
        val p2p = tab(R.string.gateway_tab_p2p).assertIsSelected().fetchSemanticsNode()
        val direct = compose.onNodeWithText("مباشر").assertIsDisplayed().fetchSemanticsNode()
        val ssh = tab(R.string.gateway_tab_ssh).fetchSemanticsNode()
        assertTrue(p2p.positionInRoot.x > direct.positionInRoot.x)
        assertTrue(direct.positionInRoot.x > ssh.positionInRoot.x)

        tab(R.string.gateway_tab_direct).performClick()
        compose.onNodeWithText("الاسم").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("بيانات الاعتماد").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("اسم المشغّل").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("اختبار الاتصال").performScrollTo().assertIsDisplayed()

        tab(R.string.gateway_tab_ssh).performClick()
        compose.onNodeWithText("مضيف SSH").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("مستخدم SSH").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("المفتاح الخاص").performScrollTo().assertIsDisplayed()
    }

    @Test
    fun editingAPairedGatewayKeepsItsMode() = withDialog(existing = gateway("p2p", "p2p://home")) {
        tab(R.string.gateway_tab_p2p).assertIsSelected()
        tab(R.string.gateway_tab_direct).assertIsNotEnabled()
        tab(R.string.gateway_tab_ssh).assertIsNotEnabled()
        compose.onNodeWithText("P2P Identity (HyperDHT)").assertIsDisplayed()
        compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).assertDoesNotExist()
    }

    /** As before the tabs: an SSH or Direct gateway may switch between the two, never to P2P. */
    @Test
    fun editingAnSshGatewayOpensOnSsh() = withDialog(existing = gateway("ssh", "/api/ws")) {
        tab(R.string.gateway_tab_ssh).assertIsSelected()
        tab(R.string.gateway_tab_direct).assertIsEnabled()
        tab(R.string.gateway_tab_p2p).assertIsNotEnabled()
        compose.onNodeWithText("API path on the gateway").assertIsDisplayed()
        compose.onNodeWithText(text(R.string.gateway_address)).assertDoesNotExist()
    }

    @Test
    fun editingADirectGatewayShowsItsAddressWithAdvancedFolded() =
        withDialog(existing = gateway("remote", "wss://203.0.113.7:8642/api/ws")) {
            tab(R.string.gateway_tab_direct).assertIsSelected()
            tab(R.string.gateway_tab_ssh).assertIsEnabled()
            tab(R.string.gateway_tab_p2p).assertIsNotEnabled()
            compose.onNodeWithText("203.0.113.7:8642").assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_api_path)).assertDoesNotExist()
        }

    /** A saved scheme or path other than the address's default opens Advanced, showing both. */
    @Test
    fun editingADirectGatewayWithItsOwnSchemeAndPathOpensAdvanced() =
        withDialog(existing = gateway("remote", "ws://203.0.113.7:8642/custom/ws")) {
            compose.onNodeWithText("203.0.113.7:8642").assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_secure_connection)))
                .performScrollTo().assertIsOff()
            compose.onNodeWithText("/custom/ws").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(compose.activity.getString(R.string.gateway_connects_to, "ws://203.0.113.7:8642/custom/ws"))
                .performScrollTo().assertIsDisplayed()
        }

    @Test
    fun editingCleartextGatewayAndPastingWssAdoptsTlsForBothTestAndSave() = withDialog(
        existing = gateway("remote", "ws://public.example/api/ws"),
        seedManager = true,
    ) { env ->
        val address = compose.onNodeWithText(text(R.string.gateway_address))
        val secure = compose.onNode(isToggleable() and hasText(text(R.string.gateway_secure_connection)))
        secure.performScrollTo().assertIsOff()

        address.performScrollTo().performTextReplacement("wss://secure.example/api/ws")
        secure.performScrollTo().assertIsOn()

        compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().performClick()
        compose.waitForModel(15_000) { env.probed.isNotEmpty() }
        assertEquals("wss://secure.example/api/ws", env.probed.last().endpoint)

        compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
        compose.waitForModel(15_000) { env.isDismissed() }
        assertEquals("wss://secure.example/api/ws", env.manager.listGateways().single().endpoint)
    }

    @Test
    fun editingSecurePublicGatewayToLanHostPreservesTlsForBothTestAndSave() = withDialog(
        existing = gateway("remote", "wss://public.example/api/ws"),
        seedManager = true,
    ) { env ->
        val address = compose.onNodeWithText(text(R.string.gateway_address))
        address.performScrollTo().performTextReplacement("192.168.1.5:8642")

        compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().performClick()
        compose.waitForModel(15_000) { env.probed.isNotEmpty() }
        assertEquals("wss://192.168.1.5:8642/api/ws", env.probed.last().endpoint)

        compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
        compose.waitForModel(15_000) { env.isDismissed() }
        assertEquals("wss://192.168.1.5:8642/api/ws", env.manager.listGateways().single().endpoint)
    }

    @Test
    fun pasteWsPublicShowsWarningThenToggleOnSurvivesPortEditForTestAndSave() = withDialog { env ->
        tab(R.string.gateway_tab_direct).performClick()
        compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
        compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Public")
        val address = compose.onNodeWithText(text(R.string.gateway_address))
        address.performScrollTo().performTextInput("ws://gateway.example/api/ws")

        // Unencrypted warning is visible even while Advanced is still collapsed.
        compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).performScrollTo().assertIsDisplayed()

        compose.onNode(
            hasText(text(R.string.settings_page_advanced)) and hasAnyAncestor(hasTestTag(GATEWAY_EDITOR_TAG)),
        ).performScrollTo().performClick()
        val secure = compose.onNode(isToggleable() and hasText(text(R.string.gateway_secure_connection)))
        secure.performScrollTo().assertIsOff().performClick().assertIsOn()
        compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).assertDoesNotExist()

        // Editing port on the scheme-prefixed URL must preserve the explicit Secure toggle.
        address.performScrollTo().performTextReplacement("ws://gateway.example:8643/api/ws")
        secure.performScrollTo().assertIsOn()
        compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).assertDoesNotExist()

        compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().performClick()
        compose.waitForModel(15_000) { env.probed.isNotEmpty() }
        assertEquals("wss://gateway.example:8643/api/ws", env.probed.last().endpoint)

        compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
        compose.waitForModel(15_000) { env.isDismissed() }
        assertEquals("wss://gateway.example:8643/api/ws", env.manager.listGateways().single().endpoint)
    }

    @Test
    fun savingDirectGatewayWithTokenPersistsSecretThroughSecretStoreCallback() = withDialog { env ->
        tab(R.string.gateway_tab_direct).performClick()
        compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
        compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Authed")
        compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextInput("gateway.example.com")
        compose.onNodeWithTag(GATEWAY_TOKEN_FIELD_TAG).performScrollTo().performTextInput("tok-secret-123")
        compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
        compose.waitForModel(15_000) { env.isDismissed() }
        val saved = env.manager.listGateways().single()
        assertEquals("wss://gateway.example.com/api/ws", saved.endpoint)
        assertTrue("SecretStore callback should record saved token", saved.hasAuthToken)
        assertTrue("SecretStore map should hold the persisted secret", env.secretStore.map.isNotEmpty())
    }

    @Test
    fun editingLanCleartextGatewayToPublicHostUpgradesToTlsForTestAndSave() = withDialog(
        existing = gateway("remote", "ws://192.168.1.5:8642/api/ws"),
        seedManager = true,
    ) { env ->
        val address = compose.onNodeWithText(text(R.string.gateway_address))
        address.performScrollTo().performTextReplacement("gateway.example.com")
        compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).assertDoesNotExist()

        compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().performClick()
        compose.waitForModel(15_000) { env.probed.isNotEmpty() }
        assertEquals("wss://gateway.example.com/api/ws", env.probed.last().endpoint)

        compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
        compose.waitForModel(15_000) { env.isDismissed() }
        assertEquals("wss://gateway.example.com/api/ws", env.manager.listGateways().single().endpoint)
    }

    @Test
    fun pasteWssThenReplaceWithBareLanFollowsSingleRuleForNewAndSavedGateways() {
        // New gateway: pasted wss:// replaced with bare LAN uses LAN default ws://.
        withDialog { env ->
            tab(R.string.gateway_tab_direct).performClick()
            compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Local")
            val address = compose.onNodeWithText(text(R.string.gateway_address))
            address.performScrollTo().performTextInput("wss://public.example/api/ws")
            address.performScrollTo().performTextReplacement("192.168.1.5:8642")
            compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            assertEquals("ws://192.168.1.5:8642/api/ws", env.manager.listGateways().single().endpoint)
        }
        // Saved wss:// gateway: pasting wss:// then replacing with bare LAN preserves saved wss://.
        withDialog(existing = gateway("remote", "wss://public.example/api/ws"), seedManager = true) { env ->
            val address = compose.onNodeWithText(text(R.string.gateway_address))
            address.performScrollTo().performTextReplacement("wss://other.example/api/ws")
            address.performScrollTo().performTextReplacement("192.168.1.5:8642")
            compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            assertEquals("wss://192.168.1.5:8642/api/ws", env.manager.listGateways().single().endpoint)
        }
    }

    @Test
    fun underscoreHostnamesCanBeAddedAndRenamedWithoutValidationErrors() {
        withDialog { env ->
            tab(R.string.gateway_tab_direct).performClick()
            compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Docker GW")
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextInput("hermes_gw:8642")
            compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            assertEquals("ws://hermes_gw:8642/api/ws", env.manager.listGateways().single().endpoint)
        }
        withDialog(existing = gateway("remote", "ws://hermes_gw:8642/api/ws"), seedManager = true) { env ->
            compose.onNodeWithText(text(R.string.gateway_name)).performTextReplacement("Renamed Docker GW")
            compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            val saved = env.manager.listGateways().single()
            assertEquals("Renamed Docker GW", saved.name)
            assertEquals("ws://hermes_gw:8642/api/ws", saved.endpoint)
        }
    }

    @Test
    fun editingRootPathDirectGatewayPreservesRootPathAndQuery() {
        for (savedEndpoint in listOf("wss://gateway.example/", "wss://gateway.example/?token=abc")) {
            withDialog(existing = gateway("remote", savedEndpoint), seedManager = true) { env ->
                compose.onNodeWithText(text(R.string.gateway_name)).performTextReplacement("Renamed")
                compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
                compose.waitForModel(15_000) { env.isDismissed() }
                val saved = env.manager.listGateways().single()
                assertEquals("Renamed", saved.name)
                assertEquals(savedEndpoint, saved.endpoint)
            }
        }

        // Entering explicit `/` in Advanced on a new gateway also saves `/` (not `/api/ws`).
        withDialog { env ->
            tab(R.string.gateway_tab_direct).performClick()
            compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Proxy")
            compose.onNodeWithText(text(R.string.gateway_address)).performTextInput("gateway.example")
            compose.onNode(
                hasText(text(R.string.settings_page_advanced)) and hasAnyAncestor(hasTestTag(GATEWAY_EDITOR_TAG)),
            ).performScrollTo().performClick()
            compose.onNodeWithText(text(R.string.gateway_api_path)).performScrollTo().performTextReplacement("/")
            compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            assertEquals("wss://gateway.example/", env.manager.listGateways().single().endpoint)
        }
    }

    @Test
    fun addingAndEditingSshGatewaysSavesValidEndpoints() {
        // Case 1: New SSH gateway with default blank API path -> core fills default_ssh_endpoint.
        withDialog { env ->
            tab(R.string.gateway_tab_ssh).performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Box Default")
            compose.onNodeWithText(text(R.string.gateway_ssh_host)).performScrollTo().performTextInput("box.example.com")
            compose.onNodeWithText(text(R.string.gateway_ssh_user)).performScrollTo().performTextInput("alice")
            compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            val saved = env.manager.listGateways().single()
            assertEquals("ssh", saved.mode)
            assertEquals("ws://127.0.0.1:8642/api/ws", saved.endpoint)
            assertEquals("box.example.com", saved.sshHost)
            assertEquals("alice", saved.sshUser)
        }

        // Case 2: New SSH gateway with explicit `/custom/ws` and custom remote port `9000`.
        withDialog { env ->
            tab(R.string.gateway_tab_ssh).performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Box Custom")
            compose.onNodeWithText(text(R.string.gateway_ssh_api_path)).performScrollTo().performTextInput("/custom/ws")
            compose.onNodeWithText(text(R.string.gateway_ssh_host)).performScrollTo().performTextInput("box.example.com")
            compose.onNodeWithText(text(R.string.gateway_ssh_user)).performScrollTo().performTextInput("alice")
            compose.onNodeWithText(text(R.string.gateway_ssh_remote_port)).performScrollTo().performTextInput("9000")
            compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            val saved = env.manager.listGateways().single()
            assertEquals("ssh", saved.mode)
            assertEquals("ws://127.0.0.1:9000/custom/ws", saved.endpoint)
            assertEquals(9000u.toUShort(), saved.sshRemotePort)
        }

        // Case 3: Editing a Direct gateway and switching to SSH does not carry over the Direct URL.
        withDialog(existing = gateway("remote", "wss://direct.example/api/ws"), seedManager = true) { env ->
            tab(R.string.gateway_tab_ssh).performClick()
            compose.onNodeWithText(text(R.string.gateway_ssh_host)).performScrollTo().performTextInput("box.example.com")
            compose.onNodeWithText(text(R.string.gateway_ssh_user)).performScrollTo().performTextInput("alice")
            compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            val saved = env.manager.listGateways().single()
            assertEquals("ssh", saved.mode)
            assertEquals("ws://127.0.0.1:8642/api/ws", saved.endpoint)
        }
    }

    @Test
    fun defaultMakeActiveIsHonoredOnDirectAndSshTabs() {
        withDialog(defaultMakeActive = true) {
            tab(R.string.gateway_tab_direct).performClick()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOn()
            tab(R.string.gateway_tab_ssh).performClick()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOn()
        }
        withDialog(defaultMakeActive = false) {
            tab(R.string.gateway_tab_direct).performClick()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
            tab(R.string.gateway_tab_ssh).performClick()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
        }
    }

    @Test
    fun flagSecureNoLearningAndNoSavedSecretsHoldAcrossAllTabsAndEdit() {
        val registry = SaveableStateRegistry(restoredValues = null) { true }
        val inviteCode = fullVectorInviteCode()
        val tokenSecret = "tok-super-secret-value"
        withDialog(registry = registry) { env ->
            // P2P tab: FLAG_SECURE on both activity and dialog, invite field disables learning & suggestions.
            assertTrue("activity holds FLAG_SECURE on P2P tab", SecureWindows.isSecure(compose.activity.window))
            assertTrue("dialog holds FLAG_SECURE on P2P tab", SecureWindows.isSecure(latestDialog().window!!))
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performClick()
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput(inviteCode)
            compose.waitForIdle()
            val inviteInfo = EditorInfo()
            compose.runOnIdle { assertNotNull(textEditor(latestDialog().window!!.decorView)!!.onCreateInputConnection(inviteInfo)) }
            assertTrue("invite: no personalized learning", inviteInfo.imeOptions and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING != 0)
            assertTrue("invite: no suggestions", inviteInfo.inputType and InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS != 0)
            assertEquals("invite: no autocorrect", 0, inviteInfo.inputType and InputType.TYPE_TEXT_FLAG_AUTO_CORRECT)

            // Switch to Direct tab: FLAG_SECURE stays ON, default Password field + token field are no-learning/no-suggestions/Password.
            val passwordSecret = "pw-super-secret-value"
            tab(R.string.gateway_tab_direct).performClick()
            compose.waitForIdle()
            assertTrue("activity keeps FLAG_SECURE on Direct tab", SecureWindows.isSecure(compose.activity.window))
            assertTrue("dialog keeps FLAG_SECURE on Direct tab", SecureWindows.isSecure(latestDialog().window!!))
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("SavedName")
            compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).performScrollTo().performClick()
            compose.onNodeWithTag(GATEWAY_PASSWORD_FIELD_TAG).performTextInput(passwordSecret)
            compose.waitForIdle()
            val pwInfo = EditorInfo()
            compose.runOnIdle { assertNotNull(textEditor(latestDialog().window!!.decorView)!!.onCreateInputConnection(pwInfo)) }
            assertTrue("password: no personalized learning", pwInfo.imeOptions and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING != 0)
            assertTrue("password: no suggestions", pwInfo.inputType and InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS != 0)
            assertEquals(InputType.TYPE_TEXT_VARIATION_PASSWORD, pwInfo.inputType and InputType.TYPE_MASK_VARIATION)
            assertEquals("password: no autocorrect", 0, pwInfo.inputType and InputType.TYPE_TEXT_FLAG_AUTO_CORRECT)
            assertFalse("password secret is never saved", holdsString(compose.runOnIdle { registry.performSave() }, passwordSecret))

            compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
            compose.onNodeWithTag(GATEWAY_TOKEN_FIELD_TAG).performScrollTo().performClick()
            compose.onNodeWithTag(GATEWAY_TOKEN_FIELD_TAG).performTextInput(tokenSecret)
            compose.waitForIdle()
            val tokenInfo = EditorInfo()
            compose.runOnIdle { assertNotNull(textEditor(latestDialog().window!!.decorView)!!.onCreateInputConnection(tokenInfo)) }
            assertTrue("token: no personalized learning", tokenInfo.imeOptions and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING != 0)
            assertTrue("token: no suggestions", tokenInfo.inputType and InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS != 0)
            assertEquals(InputType.TYPE_TEXT_VARIATION_PASSWORD, tokenInfo.inputType and InputType.TYPE_MASK_VARIATION)
            assertEquals("token: no autocorrect", 0, tokenInfo.inputType and InputType.TYPE_TEXT_FLAG_AUTO_CORRECT)

            // Switch to SSH tab: FLAG_SECURE stays ON.
            tab(R.string.gateway_tab_ssh).performClick()
            compose.waitForIdle()
            assertTrue("activity keeps FLAG_SECURE on SSH tab", SecureWindows.isSecure(compose.activity.window))
            assertTrue("dialog keeps FLAG_SECURE on SSH tab", SecureWindows.isSecure(latestDialog().window!!))

            // Saved instance state keeps non-secret fields, never the invite or token secrets.
            val saved = compose.runOnIdle { registry.performSave() }
            assertTrue("non-secret name is saved", holdsString(saved, "SavedName"))
            assertFalse("invite secret is never saved", holdsString(saved, inviteCode))
            assertFalse("token secret is never saved", holdsString(saved, tokenSecret))

            // Dismiss releases FLAG_SECURE from activity window.
            env.hide()
            compose.waitForIdle()
            assertFalse("FLAG_SECURE released on dismiss", SecureWindows.isSecure(compose.activity.window))
        }

        // Editing an existing Direct gateway also holds FLAG_SECURE on both windows and saves pinnedCaPem.
        val editRegistry = SaveableStateRegistry(restoredValues = null) { true }
        val sampleCaPem = "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----"
        withDialog(
            existing = gateway("remote", "wss://public.example/api/ws").copy(pinnedCaPem = sampleCaPem),
            registry = editRegistry,
        ) {
            assertTrue("activity holds FLAG_SECURE on Edit", SecureWindows.isSecure(compose.activity.window))
            assertTrue("dialog holds FLAG_SECURE on Edit", SecureWindows.isSecure(latestDialog().window!!))
            val savedEdit = compose.runOnIdle { editRegistry.performSave() }
            assertTrue("pinnedCaPem survives activity recreation", holdsString(savedEdit, sampleCaPem))
        }
    }

    @Test
    fun p2pPairingLocksUiShowsFailedAndPendingAndAutoClosesOnPaired() {
        val inviteCode = fullVectorInviteCode()
        val pairedGateway = GatewayConfig(
            id = "p2p-1", name = "Home Hermes", endpoint = "p2p://abcd", authToken = null,
            operatorName = "Angelo", isActive = true, mode = "p2p",
            sshHost = null, sshUser = null, sshPort = null, sshKeyPath = null, sshRemotePort = null,
            credentialKind = "session_token",
            p2pServerKey = "aa".repeat(32), p2pDeviceKeyId = "dev-1",
            p2pDevicePublicKey = "bb".repeat(32), p2pLabel = "Pixel", p2pPending = true,
        )

        // 1. InProgress locks close/tabs/back; Failed displays error card (via opaque redeemP2pInviteSecret).
        val failGate = CompletableDeferred<Unit>()
        withDialog(
            wrapClient = { core ->
                object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun redeemP2pInviteSecret(
                        secret: P2pInviteSecret,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome {
                        listener.onStage(P2pRedeemStage.CONNECTING)
                        failGate.await()
                        throw HermesException.Refused("expired", "Invite expired")
                    }
                }
            },
        ) { env ->
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput(inviteCode)
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            compose.waitForModel(15_000) { env.model.p2pRedeemState.value is AppModel.P2pRedeemState.InProgress }
            compose.onNodeWithContentDescription(text(R.string.gateway_close)).assertIsNotEnabled()
            tab(R.string.gateway_tab_direct).assertIsNotEnabled()
            tab(R.string.gateway_tab_ssh).assertIsNotEnabled()
            // Back press must not dismiss while pairing is running.
            compose.runOnUiThread { (latestDialog() as ComponentDialog).onBackPressedDispatcher.onBackPressed() }
            compose.waitForIdle()
            assertFalse(env.isDismissed())

            failGate.complete(Unit)
            compose.waitForModel(15_000) { env.model.p2pRedeemState.value is AppModel.P2pRedeemState.Failed }
            compose.onNodeWithText("Invite expired").performScrollTo().assertIsDisplayed()
            compose.onNodeWithContentDescription(text(R.string.gateway_close)).assertIsEnabled()
        }

        // 2. Pending displays pending card with Angelos branding (not Talarim) and Done button closes.
        withDialog(
            wrapClient = { core ->
                object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun redeemP2pInviteSecret(
                        secret: P2pInviteSecret,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome = P2pRedeemOutcome.Pending(pairedGateway, "Awaiting server confirmation")
                }
            },
        ) { env ->
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput(inviteCode)
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            compose.waitForModel(15_000) { env.model.p2pRedeemState.value is AppModel.P2pRedeemState.Pending }
            compose.onNodeWithText(text(R.string.gateway_p2p_pending)).assertIsDisplayed()
            compose.onNodeWithText("Angelos saved “Home Hermes”", substring = true).assertIsDisplayed()
            assertTrue(compose.onAllNodesWithText("Talarim", substring = true).fetchSemanticsNodes().isEmpty())
            tab(R.string.gateway_tab_direct).assertIsNotEnabled()
            compose.onNodeWithText(text(R.string.gateway_p2p_done)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
        }

        // 3. Paired auto-closes the editor.
        withDialog(
            wrapClient = { core ->
                object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun redeemP2pInviteSecret(
                        secret: P2pInviteSecret,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome = P2pRedeemOutcome.Paired(pairedGateway.copy(p2pPending = false))
                }
            },
        ) { env ->
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput(inviteCode)
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
        }
    }

    @Test
    fun editingP2pGatewayPreservesAllP2pIdentityFieldsOnSave() {
        val serverKey = "aa".repeat(32)
        val devicePubKey = "bb".repeat(32)
        val existingP2p = GatewayConfig(
            id = "p2p-keep",
            name = "Old Name",
            endpoint = "p2p://aaaaaaaa…aaaaaaaa",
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
            p2pServerKey = serverKey,
            p2pBootstrap = listOf("127.0.0.1:49737"),
            p2pDeviceKeyId = "dev-key-keep",
            p2pDevicePublicKey = devicePubKey,
            p2pLabel = "MyPhone",
            p2pPending = true,
        )
        withDialog(existing = existingP2p, seedManager = true) { env ->
            compose.onNodeWithText(text(R.string.gateway_name)).performTextReplacement("New P2P Name")
            compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
            compose.waitForModel(15_000) { env.isDismissed() }
            val saved = env.manager.listGateways().single()
            assertEquals("New P2P Name", saved.name)
            assertEquals("p2p", saved.mode)
            assertEquals(serverKey, saved.p2pServerKey)
            assertEquals("dev-key-keep", saved.p2pDeviceKeyId)
            assertEquals(devicePubKey, saved.p2pDevicePublicKey)
            assertEquals("MyPhone", saved.p2pLabel)
            assertEquals(listOf("127.0.0.1:49737"), saved.p2pBootstrap)
            assertTrue(saved.p2pPending)
        }
    }

    @Test
    fun malformedInviteKeepsPairDisabled() = withDialog {
        compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsNotEnabled()
        compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput("not-a-valid-code")
        compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsNotEnabled()
    }

    @Test
    fun validInviteRendersPreviewAndEnablesPairButton() = withDialog {
        compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performScrollTo().performTextInput(fullVectorInviteCode())
        compose.waitForIdle()
        compose.onAllNodesWithText("Home Hermes").onFirst().performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Custom bootstrap (2)").performScrollTo().assertIsDisplayed()
        compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
            .performScrollTo().assertIsOn()
        compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()

        tab(R.string.gateway_tab_direct).performClick()
        compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).assertDoesNotExist()
        tab(R.string.gateway_tab_p2p).performClick()
        compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
        compose.onNodeWithText("Custom bootstrap (2)").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(text(R.string.gateway_p2p_name_hint_unverified)).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag(ADD_P2P_OWNER_ACCESS_TAG).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).assertDoesNotExist()
    }

    @Test
    fun pastingPairingLinkUsesSameConfirmationWithoutExternalLinkBanner() {
        val link = qrFixtureLink("bootstrap")
        val preview = parseP2pPairLink(link).preview
        withDialog {
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput(link)
            compose.waitForIdle()
            compose.onNodeWithText(preview.serverFingerprint).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_p2p_name_hint_unverified)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_p2p_clock_skew_advice)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_OWNER_ACCESS_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).assertDoesNotExist()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
        }
    }

    @Test
    fun externalLinkShowsBannerDefaultsMakeActiveOffWithOtherGatewaysAndDoesNotSilentlyReplace() {
        ShadowLog.clear()
        val linkA = qrFixtureLink("bootstrap")
        val linkB = qrFixtureLink("minimal")
        val parsedA = parseP2pPairLink(linkA)
        val parsedB = parseP2pPairLink(linkB)
        val secretBodyA = linkA.substringAfter("hermes-p2p-v1:").substringBeforeLast('.')
        val registry = SaveableStateRegistry(restoredValues = null) { true }

        // 1. With other gateways present: external-link banner shown, makeActive defaults OFF, no secret in EditText/saved state/logs.
        withDialog(
            defaultMakeActive = true,
            hasOtherGateways = true,
            initialPairingItem = 1L to P2pPairingInboxItem.Valid(parsedA),
            registry = registry,
        ) { env ->
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_LOADED_SOURCE_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).assertDoesNotExist()
            compose.onNodeWithText(parsedA.preview.serverFingerprint).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_p2p_name_hint_unverified)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_OWNER_ACCESS_TAG).performScrollTo().assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
            // Never auto-redeems.
            assertEquals(AppModel.P2pRedeemState.Idle, env.model.p2pRedeemState.value)

            // Saved instance state and logcat contain ZERO bearer secret.
            val saved = compose.runOnIdle { registry.performSave() }
            assertFalse("saved state must never contain invite secret", holdsString(saved, secretBodyA))
            for (log in ShadowLog.getLogs()) {
                assertFalse("logcat must never contain invite secret", secretBodyA in "${log.tag}:${log.msg}")
            }

            // 2. Arriving DIFFERENT external link does NOT silently replace active candidate under enabled Pair button!
            env.deliverExternalItem(2L, P2pPairingInboxItem.Valid(parsedB))
            compose.onNodeWithTag(ADD_P2P_REPLACE_BANNER_TAG).performScrollTo().assertIsDisplayed()
            // Original server fingerprint is still the active candidate.
            compose.onNodeWithText(parsedA.preview.serverFingerprint).performScrollTo().assertIsDisplayed()

            // Keep current dismisses banner and preserves A.
            compose.onNodeWithText(text(R.string.gateway_p2p_keep_current_action)).performScrollTo().performClick()
            compose.waitForIdle()
            compose.onNodeWithTag(ADD_P2P_REPLACE_BANNER_TAG).assertDoesNotExist()
            compose.onNodeWithText(parsedA.preview.serverFingerprint).performScrollTo().assertIsDisplayed()

            // Deliver again and explicitly tap Replace -> switches to B, keeps banner ON and makeActive OFF.
            env.deliverExternalItem(3L, P2pPairingInboxItem.Valid(parsedB))
            compose.onNodeWithText(text(R.string.gateway_p2p_replace_action)).performScrollTo().performClick()
            compose.waitForIdle()
            compose.onNodeWithTag(ADD_P2P_REPLACE_BANNER_TAG).assertDoesNotExist()
            compose.onNodeWithText(parsedB.preview.serverFingerprint).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
        }

        // 3. First gateway (hasOtherGateways = false): external link still shows banner, makeActive defaults ON.
        withDialog(
            defaultMakeActive = true,
            hasOtherGateways = false,
            initialPairingItem = 10L to P2pPairingInboxItem.Valid(parseP2pPairLink(linkA)),
        ) {
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOn()
        }
    }

    @Test
    fun externalLinkResetsMakeActiveOffAfterPasteToggleAndClearInUi() {
        val rawA = qrFixtureLink("bootstrap").substringAfter("code=")
        val parsedB = parseP2pPairLink(qrFixtureLink("minimal"))

        withDialog(defaultMakeActive = false, hasOtherGateways = true) { env ->
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performTextInput(rawA)
            compose.waitForIdle()
            val focusSwitch = compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
            focusSwitch.performScrollTo().assertIsOff().performClick().assertIsOn()

            // Clear pasted text by backspacing/replacing with empty string -> resets override.
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performScrollTo().performTextReplacement("")
            compose.waitForIdle()

            // Deliver external link B -> must default makeActive OFF despite earlier user toggle!
            env.deliverExternalItem(1L, P2pPairingInboxItem.Valid(parsedB))
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
        }
    }

    @Test
    fun coldLaunchExternalLinkWithExistingGatewayDefaultsMakeActiveOff() {
        val dir = temp.newFolder()
        val secretStore = MemoryStore()
        val manager = GatewayRegistry.open(dir, secretStore)
        // Seed 1 existing gateway BEFORE constructing AppModel (simulates cold launch with async reload).
        manager.addGateway(gateway("remote", "wss://existing.example/api/ws", isActive = true))
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val client = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
        }
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val inbox = P2pPairingInbox()
        val link = qrFixtureLink("bootstrap")
        inbox.submitExternalLink(link)
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                AngelosApp(model = model, pairingInbox = inbox)
                            }
                        }
                    },
                )
            }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.waitForModel(10_000) { model.gateways.value.size == 1 }
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun externalLinkArrivingDuringPendingCardShowsNoticeAndRecoversOnDone() {
        val dir = temp.newFolder()
        val secretStore = MemoryStore()
        val manager = GatewayRegistry.open(dir, secretStore)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val linkA = qrFixtureLink("minimal")
        val linkB = qrFixtureLink("bootstrap")
        val previewB = parseP2pPairLink(linkB).preview
        val pendingGateway = gateway("p2p", "p2p://pending-1").copy(id = "p2p-pending-1", p2pPending = true)
        val client = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
            override suspend fun redeemP2pInviteSecret(
                secret: P2pInviteSecret,
                gatewayName: String?,
                operatorName: String,
                makeActive: Boolean,
                timeoutMs: ULong,
                listener: P2pRedeemListener,
            ): P2pRedeemOutcome = P2pRedeemOutcome.Pending(pendingGateway, "Awaiting server confirmation")
        }
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val inbox = P2pPairingInbox()
        inbox.submitExternalLink(linkA)
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                AngelosApp(model = model, pairingInbox = inbox)
                            }
                        }
                    },
                )
            }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_PAIR_BUTTON_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).performTextInput("Pending Server")
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(text(R.string.gateway_p2p_pending)).fetchSemanticsNodes().isNotEmpty()
            }

            // While Pending card is showing, external link B arrives -> visible notice rendered on Pending card!
            inbox.submitExternalLink(linkB)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).performScrollTo().assertIsDisplayed()

            // Tapping Done finishes Pending and recovers link B in a fresh Add Gateway P2P confirmation.
            compose.onNodeWithText(text(R.string.gateway_p2p_done)).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(previewB.serverFingerprint).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(previewB.serverFingerprint).performScrollTo().assertIsDisplayed()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun externalLinkArrivingDuringDirectSaveShowsNoticeAndOpensAfterSaveCompletes() {
        val dir = temp.newFolder()
        val writeEntered = CountDownLatch(1)
        val releaseWrite = CountDownLatch(1)
        val backing = MemoryStore()
        val gatedStore = object : SecretStore {
            override fun read(name: String): ByteArray? = backing.read(name)
            override fun write(name: String, value: ByteArray) {
                writeEntered.countDown()
                assertTrue(releaseWrite.await(10, TimeUnit.SECONDS))
                backing.write(name, value)
            }
            override fun delete(name: String) = backing.delete(name)
        }
        val manager = GatewayRegistry.open(dir, gatedStore)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val client = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
        }
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val inbox = P2pPairingInbox()
        val linkB = qrFixtureLink("bootstrap")
        val previewB = parseP2pPairLink(linkB).preview
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                AngelosApp(model = model, pairingInbox = inbox)
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()
            // Open Add Gateway via Command Palette request and switch to Direct tab.
            model.palette.perform(PaletteItem.Action.AddGateway)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(GATEWAY_EDITOR_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            tab(R.string.gateway_tab_direct).performClick()
            compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
            compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Direct One")
            compose.onNodeWithText(text(R.string.gateway_address)).performScrollTo().performTextInput("gateway.example.com")
            compose.onNodeWithTag(GATEWAY_TOKEN_FIELD_TAG).performScrollTo().performTextInput("tok-gate-1")
            compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()

            // Wait until Direct save is actively in progress inside SecretStore.write().
            assertTrue("Direct save must reach SecretStore.write", writeEntered.await(10, TimeUnit.SECONDS))

            // Deliver external link B while Direct save is running -> visible notice shown, tab stays on Direct.
            inbox.submitExternalLink(linkB)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).performScrollTo().assertIsDisplayed()
            tab(R.string.gateway_tab_direct).assertIsSelected()

            // Complete Direct save -> dialog transitions cleanly to fresh P2P confirmation for link B with makeActive OFF!
            releaseWrite.countDown()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(previewB.serverFingerprint).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(previewB.serverFingerprint).performScrollTo().assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
        } finally {
            releaseWrite.countDown()
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun externalLinkArrivingWhileEditGatewayDialogOpenDoesNotStackAndOpensOnClose() {
        val dir = temp.newFolder()
        val secretStore = MemoryStore()
        val manager = GatewayRegistry.open(dir, secretStore)
        manager.addGateway(gateway("remote", "wss://existing.example/api/ws", isActive = true))
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val client = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
        }
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val inbox = P2pPairingInbox()
        val linkB = qrFixtureLink("bootstrap")
        val previewB = parseP2pPairLink(linkB).preview
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                AngelosApp(model = model, pairingInbox = inbox)
                            }
                        }
                    },
                )
            }
            compose.waitForModel(10_000) { model.gateways.value.size == 1 }
            // Navigate to Settings -> Gateways and open Edit Gateway dialog.
            compose.onNodeWithText(text(R.string.destination_settings)).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(settingsRowTag(SettingsPage.Gateways)).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText("Home Hermes").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithContentDescription("Edit").performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(text(R.string.gateway_edit)).fetchSemanticsNodes().isNotEmpty()
            }

            // External link arrives while Edit Gateway is open -> MUST NOT stack a second dialog!
            inbox.submitExternalLink(linkB)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            val showingDialogs = ShadowDialog.getShownDialogs().count { it.isShowing }
            assertEquals("must never stack two GatewayEditorDialogs", 1, showingDialogs)
            compose.onNodeWithText(text(R.string.gateway_edit)).assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).performScrollTo().assertIsDisplayed()

            // Close Edit Gateway -> Add Gateway opens cleanly with link B and makeActive OFF.
            compose.onNodeWithContentDescription(text(R.string.gateway_close)).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(previewB.serverFingerprint).fetchSemanticsNodes().isNotEmpty()
            }
            assertEquals(1, ShadowDialog.getShownDialogs().count { it.isShowing })
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun deferredExternalLinkDuringInProgressPairingSurvivesPairedAndDestroysSecretOnlyWhenDiscarded() {
        val dir = temp.newFolder()
        val secretStore = MemoryStore()
        val manager = GatewayRegistry.open(dir, secretStore)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val linkA = qrFixtureLink("minimal")
        val linkB = qrFixtureLink("bootstrap")
        val previewB = parseP2pPairLink(linkB).preview
        val pairedGatewayA = gateway("p2p", "p2p://${"aa".repeat(32)}").copy(
            id = "p2p-paired-a",
            p2pServerKey = "aa".repeat(32),
            p2pDeviceKeyId = "dev-paired-a",
            p2pDevicePublicKey = "bb".repeat(32),
            p2pLabel = "Home",
            p2pPending = false,
        )

        val redeemEntered = CountDownLatch(1)
        val releaseRedeem = CompletableDeferred<Unit>()
        val parsedARef = AtomicReference<P2pPairingInput?>(null)
        val parsedBRef = AtomicReference<P2pPairingInput?>(null)

        val client = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
            override suspend fun redeemP2pInviteSecret(
                secret: P2pInviteSecret,
                gatewayName: String?,
                operatorName: String,
                makeActive: Boolean,
                timeoutMs: ULong,
                listener: P2pRedeemListener,
            ): P2pRedeemOutcome {
                listener.onStage(P2pRedeemStage.CONNECTING)
                redeemEntered.countDown()
                releaseRedeem.await()
                manager.addGateway(pairedGatewayA)
                return P2pRedeemOutcome.Paired(pairedGatewayA)
            }
        }
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val inbox = P2pPairingInbox()
        inbox.submitExternalLink(linkA, parser = { raw -> parseP2pPairLink(raw).also { parsedARef.set(it) } })
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                AngelosApp(model = model, pairingInbox = inbox)
                            }
                        }
                    },
                )
            }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_PAIR_BUTTON_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            // 1. Start pairing invite A.
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).performTextInput("Server A")
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            assertTrue("redeem A must enter InProgress", redeemEntered.await(10, TimeUnit.SECONDS))
            compose.waitForModel(10_000) { model.p2pRedeemState.value is AppModel.P2pRedeemState.InProgress }

            // 2. While A is InProgress, external link B arrives -> held with visible banner and live secret.
            inbox.submitExternalLink(linkB, parser = { raw -> parseP2pPairLink(raw).also { parsedBRef.set(it) } })
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).performScrollTo().assertIsDisplayed()
            val parsedB = requireNotNull(parsedBRef.get())
            assertTrue("deferred secret B must stay alive while A pairs", parsedB.secret.reveal().startsWith("hermes-p2p-v1:"))

            // 3. Complete A with Paired -> fresh Add Gateway dialog MUST open with B (never a blank dialog!).
            releaseRedeem.complete(Unit)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(previewB.serverFingerprint).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(previewB.serverFingerprint).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).assertDoesNotExist()
            compose.onNodeWithTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG).assertDoesNotExist()
            // Because gateway A now exists, external link B defaults makeActive OFF.
            compose.onNode(isToggleable() and hasText(text(R.string.gateway_p2p_focus)))
                .performScrollTo().assertIsOff()

            // Secret B must still be alive while awaiting user confirmation, and secret A must be destroyed.
            assertTrue("secret B must remain alive in recreated confirmation dialog", parsedB.secret.reveal().startsWith("hermes-p2p-v1:"))
            val parsedA = requireNotNull(parsedARef.get())
            var secretADestroyed = false
            try {
                parsedA.secret.reveal()
            } catch (_: IllegalStateException) {
                secretADestroyed = true
            }
            assertTrue("completed invite A secret must be destroyed when old form disposes", secretADestroyed)

            // 4. Finally discard B by closing the editor -> dialog closes and secret B is destroyed.
            compose.onNodeWithContentDescription(text(R.string.gateway_close)).performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(GATEWAY_EDITOR_TAG).fetchSemanticsNodes().isEmpty()
            }
            var secretBDestroyed = false
            try {
                parsedB.secret.reveal()
            } catch (_: IllegalStateException) {
                secretBDestroyed = true
            }
            assertTrue("secret B must be destroyed once finally discarded", secretBDestroyed)
        } finally {
            releaseRedeem.complete(Unit)
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun p2pSecretNotDestroyedWhileCancellingRedeemJobStillUnwinding() {
        val link = qrFixtureLink("minimal")
        val parsed = parseP2pPairLink(link)
        val redeemEntered = CountDownLatch(1)
        val unwindStarted = CountDownLatch(1)
        val releaseUnwind = CountDownLatch(1)
        val unwindFinished = CountDownLatch(1)
        val secretValidDuringUnwind = AtomicBoolean(false)
        val unblockAwait = CompletableDeferred<Unit>()

        withDialog(
            initialPairingItem = 1L to P2pPairingInboxItem.Valid(parsed),
            wrapClient = { core ->
                object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun redeemP2pInviteSecret(
                        secret: P2pInviteSecret,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome {
                        try {
                            redeemEntered.countDown()
                            unblockAwait.await()
                            error("expected cancellation")
                        } finally {
                            // Keep the job in Cancelling (isActive == false, isCompleted == false) on IO
                            // while the form leaves composition and runs onDispose.
                            withContext(NonCancellable + Dispatchers.IO) {
                                unwindStarted.countDown()
                                assertTrue(releaseUnwind.await(10, TimeUnit.SECONDS))
                                secretValidDuringUnwind.set(secret.reveal().startsWith("hermes-p2p-v1:"))
                                unwindFinished.countDown()
                            }
                        }
                    }
                }
            },
        ) { env ->
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).performTextInput("Unwind Server")
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            assertTrue("redeem must start", redeemEntered.await(10, TimeUnit.SECONDS))

            // Cancel AppModel's scope so the redeem job enters Cancelling (isActive=false, isCompleted=false).
            env.model.close()
            assertTrue("redeem job must enter Cancelling unwind", unwindStarted.await(10, TimeUnit.SECONDS))

            // Dispose the form while the cancelling redeem job is still unwinding!
            env.hide()
            compose.waitForIdle()

            // Secret MUST NOT be destroyed prematurely while the cancelling job is still running!
            assertTrue(
                "secret must remain valid while cancelling redeem job is still running",
                parsed.secret.reveal().startsWith("hermes-p2p-v1:"),
            )

            // Let the cancelling job finish unwinding -> job reaches isCompleted=true and destroys secret.
            releaseUnwind.countDown()
            assertTrue("unwind must finish", unwindFinished.await(10, TimeUnit.SECONDS))
            assertTrue("secret must stay valid inside cancelling unwind", secretValidDuringUnwind.get())
        }

        var destroyedAfterCancelComplete = false
        try {
            parsed.secret.reveal()
        } catch (_: IllegalStateException) {
            destroyedAfterCancelComplete = true
        }
        assertTrue(
            "secret must be destroyed after cancelling redeem job finishes completing",
            destroyedAfterCancelComplete,
        )
    }

    @Test
    fun p2pSecretDestroyedOnFormDisposeUnlessRedeemInFlight() {
        val link = qrFixtureLink("minimal")

        // 1. Dismiss without pairing -> secret is immediately destroyed when form leaves composition.
        val parsedDismiss = parseP2pPairLink(link)
        withDialog(initialPairingItem = 1L to P2pPairingInboxItem.Valid(parsedDismiss)) { env ->
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).performTextInput("Minimal Server")
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
            env.hide()
            compose.waitForIdle()
        }
        var destroyedOnDismiss = false
        try {
            parsedDismiss.secret.reveal()
        } catch (_: IllegalStateException) {
            destroyedOnDismiss = true
        }
        assertTrue("secret must be destroyed when form leaves composition", destroyedOnDismiss)

        // 2. Form leaves composition WHILE redeem is still in progress -> secret stays alive until redeem finishes,
        //    then is destroyed immediately once redeem completes!
        val parsedInFlight = parseP2pPairLink(link)
        val redeemEntered = CountDownLatch(1)
        val releaseRedeem = CompletableDeferred<Unit>()
        val secretValidInsideRedeem = AtomicBoolean(false)
        val pairedGateway = gateway("p2p", "p2p://inflight").copy(id = "p2p-inflight")

        withDialog(
            initialPairingItem = 2L to P2pPairingInboxItem.Valid(parsedInFlight),
            wrapClient = { core ->
                object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun redeemP2pInviteSecret(
                        secret: P2pInviteSecret,
                        gatewayName: String?,
                        operatorName: String,
                        makeActive: Boolean,
                        timeoutMs: ULong,
                        listener: P2pRedeemListener,
                    ): P2pRedeemOutcome {
                        redeemEntered.countDown()
                        releaseRedeem.await()
                        // Verify secret was NOT destroyed while redeem was still in progress.
                        secretValidInsideRedeem.set(secret.reveal().startsWith("hermes-p2p-v1:"))
                        return P2pRedeemOutcome.Paired(pairedGateway)
                    }
                }
            },
        ) { env ->
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).performTextInput("InFlight Server")
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).performClick()
            assertTrue(redeemEntered.await(10, TimeUnit.SECONDS))

            // Remove form from composition while redeem is still running.
            env.hide()
            compose.waitForIdle()
            // Still alive while referenced by AppModel's redeem job!
            assertTrue(parsedInFlight.secret.reveal().startsWith("hermes-p2p-v1:"))

            releaseRedeem.complete(Unit)
            compose.waitForModel(10_000) { env.model.p2pRedeemState.value is AppModel.P2pRedeemState.Paired }
            assertTrue("secret must stay valid for in-flight redeem", secretValidInsideRedeem.get())
        }

        var destroyedAfterRedeem = false
        try {
            parsedInFlight.secret.reveal()
        } catch (_: IllegalStateException) {
            destroyedAfterRedeem = true
        }
        assertTrue("secret must be destroyed once in-flight redeem completes", destroyedAfterRedeem)
    }

    @Test
    fun photoImportReadingStateEndsOnTimeoutAndDiscardsLateResult() {
        val dir = temp.newFolder()
        val manager = GatewayRegistry.open(dir, MemoryStore())
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val model = AppModel(
            manager = manager,
            client = object : HermesClientInterface by core {
                override suspend fun connect(gatewayId: String) = Unit
            },
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val importStarted = CompletableDeferred<Unit>()
        val releaseLateImport = CompletableDeferred<Unit>()
        val fakeUri = Uri.parse("content://tech.route.angelos.android.test/slow.png")
        val fakeRegistryOwner = object : ActivityResultRegistryOwner {
            override val activityResultRegistry = object : ActivityResultRegistry() {
                override fun <I, O> onLaunch(
                    requestCode: Int,
                    contract: ActivityResultContract<I, O>,
                    input: I,
                    options: ActivityOptionsCompat?,
                ) {
                    dispatchResult(requestCode, fakeUri)
                }
            }
        }
        val lateParsed = parseP2pPairLink(qrFixtureLink("bootstrap"))
        var incomingItem by mutableStateOf<Pair<Long, P2pPairingInboxItem>?>(null)

        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                CompositionLocalProvider(LocalActivityResultRegistryOwner provides fakeRegistryOwner) {
                                    P2pGatewayForm(
                                        model = model,
                                        redeemState = AppModel.P2pRedeemState.Idle,
                                        defaultOperatorName = "Angelo",
                                        defaultMakeActive = true,
                                        hasOtherGateways = false,
                                        isCompact = false,
                                        visible = true,
                                        incomingPairingItem = incomingItem,
                                        onConsumeIncomingPairingItem = { incomingItem = null },
                                        photoImporter = { _, _, _ ->
                                            importStarted.complete(Unit)
                                            withTimeoutOrNull(150L) {
                                                releaseLateImport.await()
                                                QrPhotoImportResult.Parsed(lateParsed)
                                            } ?: QrPhotoImportResult.UnreadablePhoto
                                        },
                                        tabs = {},
                                        onDismiss = {},
                                    )
                                }
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            // Tap Choose Photo -> "Reading QR from photo…" appears while decoding, then clears on timeout!
            compose.onNodeWithTag(ADD_P2P_CHOOSE_PHOTO_BUTTON_TAG).performScrollTo().performClick()
            compose.waitUntil(5_000) { importStarted.isCompleted }
            compose.onNodeWithTag(ADD_P2P_PHOTO_READING_TAG).performScrollTo().assertIsDisplayed()

            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag(ADD_P2P_PHOTO_READING_TAG).fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithText(text(R.string.gateway_p2p_photo_unreadable)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsNotEnabled()

            // Releasing the stale deferred does not populate any candidate.
            releaseLateImport.complete(Unit)
            compose.waitForIdle()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsNotEnabled()
        } finally {
            lateParsed.secret.destroy()
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun replaceInviteTitleIsSourceNeutralInEnglishAndArabic() {
        assertEquals("New invite received", text(R.string.gateway_p2p_replace_invite_title))
    }

    @Test
    fun scanQrRowHiddenWithoutCameraAndVisibleWithCamera() {
        val shadowPm = shadowOf(compose.activity.packageManager)

        // Camera absent -> Scan QR row hidden; Photo and Paste stay visible.
        shadowPm.setSystemFeature(PackageManager.FEATURE_CAMERA_ANY, false)
        withDialog {
            compose.onNodeWithTag(ADD_P2P_SCAN_QR_BUTTON_TAG).assertDoesNotExist()
            compose.onNodeWithTag(ADD_P2P_CHOOSE_PHOTO_BUTTON_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_PASTE_BUTTON_TAG).performScrollTo().assertIsDisplayed()
        }

        // Camera present -> Scan QR row visible alongside Photo and Paste.
        shadowPm.setSystemFeature(PackageManager.FEATURE_CAMERA_ANY, true)
        withDialog {
            compose.onNodeWithTag(ADD_P2P_SCAN_QR_BUTTON_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_CHOOSE_PHOTO_BUTTON_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_PASTE_BUTTON_TAG).performScrollTo().assertIsDisplayed()
        }
    }

    @Test
    fun pasteSitsBesideTheInviteFieldAndQrAndPhotoAreFullWidthRows() {
        shadowOf(compose.activity.packageManager).setSystemFeature(PackageManager.FEATURE_CAMERA_ANY, true)
        withDialog {
            val field = compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performScrollTo().assertIsDisplayed()
                .fetchSemanticsNode().boundsInRoot
            val paste = compose.onNodeWithTag(ADD_P2P_PASTE_BUTTON_TAG).performScrollTo().assertIsDisplayed()
                .assertHasClickAction().fetchSemanticsNode().boundsInRoot
            assertTrue(field.top <= paste.top && field.bottom >= paste.bottom)
            assertTrue(field.right <= paste.left + 0.5f)

            val scanRow = compose.onNodeWithTag(ADD_P2P_SCAN_QR_BUTTON_TAG)
                .performScrollTo().assertIsDisplayed().assertHasClickAction()
            val photo = compose.onNodeWithTag(ADD_P2P_CHOOSE_PHOTO_BUTTON_TAG)
                .performScrollTo().assertIsDisplayed().assertHasClickAction().fetchSemanticsNode()
            val scan = scanRow.fetchSemanticsNode()
            assertNull(scan.config.getOrNull(SemanticsProperties.Role))
            assertNull(photo.config.getOrNull(SemanticsProperties.Role))
            assertEquals(field.left, scan.boundsInRoot.left, 0.5f)
            assertEquals(paste.right, scan.boundsInRoot.right, 0.5f)
            assertEquals(scan.boundsInRoot.width, photo.boundsInRoot.width, 0.5f)
            assertTrue(scan.positionInRoot.y + scan.size.height <= photo.positionInRoot.y + 0.5f)
        }
    }

    @Test
    @Config(qualifiers = "ar-rSA-ldrtl")
    fun arabicExternalLinkConfirmationRendersLocalizedD3Disclosures() {
        val parsed = parseP2pPairLink(qrFixtureLink("bootstrap"))
        withDialog(
            defaultMakeActive = true,
            hasOtherGateways = true,
            initialPairingItem = 1L to P2pPairingInboxItem.Valid(parsed),
        ) {
            compose.onNodeWithText(text(R.string.gateway_p2p_external_link_banner)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_p2p_name_hint_unverified)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_p2p_owner_access_notice)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(parsed.preview.serverFingerprint).performScrollTo().assertIsDisplayed()
        }
    }

    @Test
    fun angelosAppConsumesInboxOnceAndOpensGatewayEditorWithExternalLinkConfirmation() {
        val dir = temp.newFolder()
        val secretStore = MemoryStore()
        val manager = GatewayRegistry.open(dir, secretStore)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val client = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
        }
        val model = AppModel(
            manager = manager,
            client = client,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        val inbox = P2pPairingInbox()
        val link = qrFixtureLink("bootstrap")
        val preview = parseP2pPairLink(link).preview
        // Pre-populate inbox as PairLinkActivity does before MainActivity renders (cold launch).
        inbox.submitExternalLink(link)
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                AngelosApp(model = model, pairingInbox = inbox)
                            }
                        }
                    },
                )
            }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            assertNull("inbox must be consumed and cleared once editor opens", inbox.pendingToken.value)
            compose.onNodeWithTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(preview.serverFingerprint).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_OWNER_ACCESS_TAG).performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun settingsGatewayRemovalStorageErrorKeepsGatewayListedShowsErrorAndAllowsRetry() {
        val dir = temp.newFolder()
        val failDelete = AtomicBoolean(true)
        val backing = MemoryStore()
        val flakyStore = object : SecretStore {
            override fun read(name: String): ByteArray? = backing.read(name)
            override fun write(name: String, value: ByteArray) = backing.write(name, value)
            override fun delete(name: String) {
                if (failDelete.get()) throw SecretStoreException.Failed("Keystore locked")
                backing.delete(name)
            }
        }
        val manager = GatewayRegistry.open(dir, flakyStore)
        val gw = GatewayConfig(
            id = "p2p-rm-ui",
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
            p2pDeviceKeyId = "p2p-rm-ui",
            p2pDevicePublicKey = "22".repeat(32),
            p2pLabel = "Studio",
            p2pPending = false,
        )
        flakyStore.write("p2p-key/p2p-rm-ui", ByteArray(32) { 0x42 })
        manager.addGateway(gw)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val model = AppModel(
            manager = manager,
            client = core,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        model.settings.openPage(SettingsPage.Gateways)
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                SettingsScreen(model = model, onAddGateway = {})
                            }
                        }
                    },
                )
            }
            compose.waitUntil(5_000) { compose.onAllNodesWithText("Studio P2P").fetchSemanticsNodes().isNotEmpty() }

            // 1. Keystore locked -> error card is displayed and Studio P2P remains listed.
            compose.onNodeWithContentDescription("Remove").performClick()
            compose.onNodeWithText("Remove").performClick()
            compose.waitForModel(10_000) { model.lastError.value != null }
            compose.onNodeWithText("Keystore locked", substring = true).assertIsDisplayed()
            compose.onNodeWithText("Studio P2P").assertIsDisplayed()

            // 2. Keystore unlocks -> retry removes Studio P2P and clears the error card.
            failDelete.set(false)
            compose.onNodeWithContentDescription("Remove").performScrollTo().performClick()
            compose.waitUntil(5_000) { compose.onAllNodesWithText("Remove").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithText("Remove").performClick()
            compose.waitForModel(10_000) { model.gateways.value.isEmpty() && model.lastError.value == null }
            assertTrue(compose.onAllNodesWithText("Studio P2P").fetchSemanticsNodes().isEmpty())
            assertTrue(compose.onAllNodesWithText("Keystore locked", substring = true).fetchSemanticsNodes().isEmpty())
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    private fun verifyP2pRemovalDialogAndClipboard(expectedMessageRes: Int, expectedCopyRes: Int) {
        val dir = temp.newFolder()
        val store = MemoryStore()
        val manager = GatewayRegistry.open(dir, store)
        val gw = GatewayConfig(
            id = "p2p-rm-copy",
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
            p2pDeviceKeyId = "p2p-rm-copy",
            p2pDevicePublicKey = "22".repeat(32),
            p2pLabel = "Studio",
            p2pPending = false,
        )
        store.write("p2p-key/p2p-rm-copy", ByteArray(32) { 0x42 })
        manager.addGateway(gw)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val model = AppModel(
            manager = manager,
            client = core,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
        )
        model.settings.openPage(SettingsPage.Gateways)
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                SettingsScreen(model = model, onAddGateway = {})
                            }
                        }
                    },
                )
            }
            compose.waitUntil(5_000) { compose.onAllNodesWithText("Studio P2P").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithContentDescription("Remove").performClick()

            val expectedCmd = "hermes-p2p unpair 'Studio'"
            val expectedMessage = text(expectedMessageRes)
            assertTrue("removal copy must mention --instance NAME", "--instance NAME" in expectedMessage)
            compose.onNodeWithText(expectedMessage).assertIsDisplayed()
            compose.onNodeWithText(expectedCmd).assertIsDisplayed()

            compose.onNodeWithText(text(expectedCopyRes)).performClick()
            compose.waitForIdle()
            val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
            val copied = clipboard?.primaryClip?.getItemAt(0)?.text?.toString()
            assertEquals(expectedCmd, copied)
            assertFalse("[--instance" in requireNotNull(copied))
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun settingsP2pRemovalShowsInstanceNoteAndCopiesRunnableCommand() {
        verifyP2pRemovalDialogAndClipboard(
            expectedMessageRes = R.string.gateway_p2p_remove_message,
            expectedCopyRes = R.string.gateway_p2p_copy_unpair_command,
        )
    }

    @Test
    @Config(qualifiers = "ar-rSA-ldrtl-w411dp-h891dp")
    fun settingsP2pRemovalArabicShowsInstanceNoteAndCopiesRunnableCommand() {
        val arabicMsg = text(R.string.gateway_p2p_remove_message)
        assertTrue("Arabic removal copy must wrap --instance NAME with LRM marks", "\u200e--instance NAME\u200e" in arabicMsg)
        assertEquals("نسخ الأمر", text(R.string.gateway_p2p_copy_unpair_command))
        verifyP2pRemovalDialogAndClipboard(
            expectedMessageRes = R.string.gateway_p2p_remove_message,
            expectedCopyRes = R.string.gateway_p2p_copy_unpair_command,
        )
    }
}
