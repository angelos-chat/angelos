package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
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
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.GatewayRegistry
import tech.route.angelos.android.model.SettingsPage
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.asCoroutineDispatcher
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class GatewayPauseAndNamesUiTest {
    @get:Rule
    val temp = TemporaryFolder()

    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private class MemoryStore : SecretStore {
        private val map = ConcurrentHashMap<String, ByteArray>()
        override fun read(name: String): ByteArray? = map[name]
        override fun write(name: String, value: ByteArray) {
            map[name] = value
        }
        override fun delete(name: String) {
            map.remove(name)
        }
    }

    private fun text(id: Int): String = compose.activity.getString(id)

    private fun fixtureInviteCode(name: String): String {
        val candidates = listOf(
            File("../../../core/tests/fixtures/qr/$name.link.txt").canonicalFile,
            File("core/tests/fixtures/qr/$name.link.txt").canonicalFile,
        )
        return candidates.firstOrNull { it.isFile }?.readText()?.trim()?.substringAfter("code=")
            ?: error("Could not locate fixture $name.link.txt")
    }

    private fun remoteGateway(id: String, name: String, paused: Boolean = false): GatewayConfig = GatewayConfig(
        id = id,
        name = name,
        endpoint = "ws://127.0.0.1:8642/api/ws",
        authToken = null,
        operatorName = "Angelo",
        isActive = true,
        mode = "remote",
        sshHost = null,
        sshUser = null,
        sshPort = null,
        sshKeyPath = null,
        sshKeyId = null,
        sshRemotePort = null,
        credentialKind = "session_token",
        runsOnThisMac = false,
        hasAuthToken = false,
        tokenUnreadableReason = null,
        pinnedCaPem = null,
        p2pServerKey = null,
        p2pBootstrap = null,
        p2pDeviceKeyId = null,
        p2pDevicePublicKey = null,
        p2pLabel = null,
        p2pPending = false,
        paused = paused,
    )

    @Test
    fun p2pFormShowsTopServerAndOperatorFieldsWithInlineHintsAndUserEditProtection() {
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
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                GatewayEditorDialog(
                                    model = model,
                                    existing = null,
                                    defaultOperatorName = "",
                                    isCompact = false,
                                    onDismiss = {},
                                )
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            // D7: Server name & Operator name are immediately visible at the top BEFORE any invite.
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_OPERATOR_NAME_FIELD_TAG).assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_server_name_required)).assertIsDisplayed()
            compose.onNodeWithText(text(R.string.gateway_operator_name_required)).assertIsDisplayed()
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsNotEnabled()

            // User types Server name before pasting a hinted invite -> invite must not overwrite it.
            compose.onNodeWithTag(ADD_P2P_SERVER_NAME_FIELD_TAG).performTextInput("Custom Home")
            compose.onNodeWithTag(ADD_P2P_INVITE_FIELD_TAG).performScrollTo().performTextInput(fixtureInviteCode("bootstrap"))
            compose.waitForIdle()
            compose.onAllNodesWithText("Custom Home").onFirst().performScrollTo().assertIsDisplayed()
            // Still disabled while Operator name is blank (no silent "Operator" fill).
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsNotEnabled()

            compose.onNodeWithTag(ADD_P2P_OPERATOR_NAME_FIELD_TAG).performScrollTo().performTextInput("Angelo")
            compose.onNodeWithTag(ADD_P2P_PAIR_BUTTON_TAG).assertIsEnabled()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun editorPauseToggleAndSettingsRowPauseResumeAndDisableTestConnection() {
        val dir = temp.newFolder()
        val manager = GatewayRegistry.open(dir, MemoryStore())
        val existing = remoteGateway("gw-1", "Home Mac", paused = false)
        manager.addGateway(existing)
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
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                GatewayEditorDialog(
                                    model = model,
                                    existing = existing,
                                    defaultOperatorName = "Angelo",
                                    isCompact = false,
                                    onDismiss = {},
                                )
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            // Initially unpaused: toggle OFF, Test Connection enabled.
            compose.onNodeWithTag(GATEWAY_PAUSE_SWITCH_TAG).performScrollTo().assertIsOff()
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().assertIsEnabled()

            // Toggle pause ON -> persists via setGatewayPaused, disables Test Connection.
            compose.onNodeWithTag(GATEWAY_PAUSE_SWITCH_TAG).performScrollTo().performClick()
            compose.waitForModel(5_000) { model.gateways.value.firstOrNull { it.id == "gw-1" }?.paused == true }
            compose.onNodeWithTag(GATEWAY_PAUSE_SWITCH_TAG).performScrollTo().assertIsOn()
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().assertIsNotEnabled()
            compose.onNodeWithText(text(R.string.gateway_resume_to_test)).performScrollTo().assertIsDisplayed()

            // Render Settings Gateways page: paused row shows Paused badge, Resume button, disabled Test.
            model.settings.openPage(SettingsPage.Gateways)
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                SettingsScreen(model = model, onAddGateway = {}, onOpen = {}, onEditGateway = {})
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()
            compose.onNodeWithTag("gateway-card-resume-gw-1").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Test").performScrollTo().assertIsNotEnabled()

            // Tap Resume on card -> clears paused and shows Pause button.
            compose.onNodeWithTag("gateway-card-resume-gw-1").performScrollTo().performClick()
            compose.waitForModel(5_000) { model.gateways.value.firstOrNull { it.id == "gw-1" }?.paused == false }
            assertFalse(manager.getGateway("gw-1")!!.paused)
            compose.onNodeWithTag("gateway-card-pause-gw-1").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Test").performScrollTo().assertIsEnabled()
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun savingEditorAfterPausingFocusedGatewayPreservesD5FocusOnNextGateway() {
        val dir = temp.newFolder()
        val manager = GatewayRegistry.open(dir, MemoryStore())
        val g1 = remoteGateway("gw-1", "Home Mac", paused = false).copy(isActive = true)
        val g2 = remoteGateway("gw-2", "Work Mac", paused = false).copy(isActive = false)
        manager.addGateway(g1)
        manager.addGateway(g2)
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
        var dismissed = false
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                GatewayEditorDialog(
                                    model = model,
                                    existing = g1,
                                    defaultOperatorName = "Angelo",
                                    isCompact = false,
                                    onDismiss = { dismissed = true },
                                )
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            // Pause focused gw-1 inside the editor: D5 hands active focus to gw-2.
            compose.onNodeWithTag(GATEWAY_PAUSE_SWITCH_TAG).performScrollTo().performClick()
            compose.waitForModel(5_000) {
                model.gateways.value.firstOrNull { it.id == "gw-1" }?.paused == true &&
                    model.activeGateway.value?.id == "gw-2"
            }

            // Even if user resumes gw-1 in the editor and saves an edit, stale initial isActive=true
            // must NOT steal focus back from gw-2 (and saving while paused must keep gw-2 focused).
            compose.onNodeWithTag(GATEWAY_PAUSE_SWITCH_TAG).performScrollTo().performClick()
            compose.waitForModel(5_000) {
                model.gateways.value.firstOrNull { it.id == "gw-1" }?.paused == false
            }
            compose.onNodeWithText(text(R.string.gateway_save_action)).performClick()
            compose.waitForModel(5_000) { dismissed }
            assertFalse("saving after pausing in editor must not steal focus back to gw-1", manager.getGateway("gw-1")!!.isActive)
            assertTrue("gw-2 must remain focused", manager.getGateway("gw-2")!!.isActive)
        } finally {
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }

    @Test
    fun staleTestResultCannotOverwriteNewerEditorState() {
        val dir = temp.newFolder()
        val manager = GatewayRegistry.open(dir, MemoryStore())
        val existing = remoteGateway("gw-1", "Home Mac", paused = false)
        manager.addGateway(existing)
        val core = HermesClient(manager)
        val io = Executors.newCachedThreadPool()
        val probeStarted = kotlinx.coroutines.CompletableDeferred<Unit>()
        val probeResult = kotlinx.coroutines.CompletableDeferred<Long>()
        val model = AppModel(
            manager = manager,
            client = object : HermesClientInterface by core {
                override suspend fun connect(gatewayId: String) = Unit
            },
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = io.asCoroutineDispatcher(),
            hostResolver = { emptyArray() },
            gatewayProber = { _, _, _ ->
                probeStarted.complete(Unit)
                probeResult.await()
            },
        )
        try {
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme {
                                GatewayEditorDialog(
                                    model = model,
                                    existing = existing,
                                    defaultOperatorName = "Angelo",
                                    isCompact = false,
                                    onDismiss = {},
                                )
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            // Start Test Connection; while probe is in flight, change credential kind (resets probeState to Idle).
            compose.onNodeWithText(text(R.string.gateway_test_connection)).performScrollTo().performClick()
            compose.waitForModel(5_000) { probeStarted.isCompleted }
            compose.onNodeWithText(text(R.string.gateway_credential_ticket)).performScrollTo().performClick()
            compose.waitForIdle()

            // Now let the earlier probe complete: stale result must NOT overwrite Idle.
            probeResult.complete(42L)
            compose.waitForIdle()
            val staleLabel = compose.activity.getString(R.string.gateway_test_reachable, 42)
            assertTrue(
                "stale Test result must not overwrite newer Idle editor state",
                compose.onAllNodesWithText(staleLabel).fetchSemanticsNodes().isEmpty(),
            )
        } finally {
            probeResult.cancel()
            compose.runOnUiThread { model.close() }
            core.close()
            manager.close()
            io.shutdownNow()
        }
    }
}
