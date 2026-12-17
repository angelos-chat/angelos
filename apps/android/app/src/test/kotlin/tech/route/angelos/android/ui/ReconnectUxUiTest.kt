package tech.route.angelos.android.ui

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.Connectivity
import tech.route.angelos.android.model.ConnectivityEvent
import tech.route.angelos.android.platform.AndroidConnectivity
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ReconnectUxUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun failedShowsFailureMessageDisconnectedShowsConnectAndOtherChatsStaysVisibleDuringReconnect() {
        val connectivityEvents = MutableSharedFlow<ConnectivityEvent>(extraBufferCapacity = 4)
        withApp(connectivity = object : Connectivity {
            override val events = connectivityEvents
        }) { gateway, model ->
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("Plan").fetchSemanticsNodes().isNotEmpty() &&
                    model.stateFor("g1") == ConnectionState.Connected
            }
            // Open s2 first and mark it running after it loads, then switch to s1 so OtherChatsPill is shown.
            compose.onNodeWithText("Second").performClick()
            compose.waitUntil(5_000) {
                model.chat.selected.value?.ref?.sessionId == "s2" &&
                    compose.onAllNodesWithText("Here it is").fetchSemanticsNodes().isNotEmpty()
            }
            gateway.sessionEvent("s2", SessionEvent.MessageStart(null))
            compose.waitUntil(5_000) {
                tech.route.angelos.android.model.SessionRef("g1", "s2") in model.backgroundWork.value.runningRefs
            }
            compose.runOnUiThread { model.chat.showRecent() }
            compose.waitUntil(5_000) { compose.onAllNodesWithText("Plan").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithText("Plan").performClick()
            compose.waitUntil(5_000) {
                model.chat.selected.value?.ref?.sessionId == "s1" &&
                    compose.onAllNodesWithText("Here it is").fetchSemanticsNodes().isNotEmpty()
            }
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag("other-chats-pill").fetchSemanticsNodes().isNotEmpty()
            }

            // 1. Reconnecting debounces (< 1.5s hidden), then shows indicator alongside OtherChatsPill,
            //    and escalates at attempt >= 2 with reason + retry delay.
            gateway.status(ConnectionStatus.Reconnecting(0u, 500u, "transient drop"))
            compose.waitUntil(5_000) { model.stateFor("g1") is ConnectionState.Reconnecting }
            // Immediately after entering Reconnecting(0), the banner is debounced (hidden for 1.5s).
            compose.onNodeWithTag("chat-reconnecting").assertDoesNotExist()
            compose.onNodeWithTag("other-chats-pill").assertIsDisplayed()

            // Escalates on attempt >= 2 with reason + retry delay, keeping OtherChatsPill visible.
            gateway.status(ConnectionStatus.Reconnecting(2u, 4000u, "socket dropped"))
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag("chat-reconnecting").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag("chat-reconnecting").assert(hasText("socket dropped", substring = true)).assertIsDisplayed()
            compose.onNodeWithTag("chat-reconnecting").assert(hasText("Retrying in 4s", substring = true)).assertIsDisplayed()
            compose.onNodeWithTag("chat-reconnecting").assert(hasText("Reconnecting (attempt 2)…", substring = true)).assertIsDisplayed()
            compose.onNodeWithText("Reconnecting…").assertIsDisplayed() // composer placeholder
            compose.onNodeWithTag("other-chats-pill").assertIsDisplayed()

            // 2. Failed shows actual failure message, not generic "Gateway connection unavailable" alone,
            //    and composer placeholder reflects Not connected.
            gateway.status(ConnectionStatus.Failed("Invalid gateway token"))
            compose.waitUntil(5_000) { model.stateFor("g1") is ConnectionState.Failed }
            compose.onNodeWithText("Invalid gateway token", substring = true).assertIsDisplayed()
            compose.onNodeWithText("Not connected").assertIsDisplayed()
            assertTrue(
                compose.onAllNodesWithText("Gateway connection unavailable").fetchSemanticsNodes().isEmpty(),
            )

            // 3. Disconnected shows "Disconnected" + "Connect" (never a spinner) + Not connected placeholder.
            gateway.status(ConnectionStatus.Connected)
            compose.waitUntil(5_000) { model.stateFor("g1") == ConnectionState.Connected }
            gateway.status(ConnectionStatus.Disconnected)
            compose.waitUntil(5_000) { model.stateFor("g1") == ConnectionState.Disconnected }
            compose.onNodeWithText("Disconnected").assertIsDisplayed()
            compose.onNodeWithText("Connect").assertIsDisplayed()
            compose.onNodeWithText("Not connected").assertIsDisplayed()

            // 4. Offline OS path shows "No internet connection" without Retry button, and placeholder updates.
            connectivityEvents.tryEmit(ConnectivityEvent.Changed(online = false))
            compose.waitUntil(5_000) { !model.isOnline.value }
            compose.onAllNodesWithText("No internet connection").fetchSemanticsNodes().isNotEmpty().let {
                assertTrue("No internet connection should appear in banner and placeholder", it)
            }
            compose.onNodeWithTag("chat-reconnect").assertDoesNotExist()
            compose.onNodeWithTag("chat-reconnecting").assertDoesNotExist()
        }
    }

    @Test
    fun androidConnectivityReportsDistinctOnlineAndOfflineEvents() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val cm = context.getSystemService(ConnectivityManager::class.java)
        val shadowCm = shadowOf(cm)
        val connectivity = AndroidConnectivity(context)
        val collected = mutableListOf<ConnectivityEvent>()
        val job = launch {
            connectivity.events.take(3).toList(collected)
        }
        withTimeout(3_000) {
            while (collected.isEmpty()) kotlinx.coroutines.delay(10)
            val net = checkNotNull(cm.activeNetwork)
            shadowCm.networkCallbacks.toList().forEach { it.onLost(net) }
            shadowCm.networkCallbacks.toList().forEach { it.onAvailable(net) }
            job.join()
        }
        assertTrue(collected[0] is ConnectivityEvent.Initial)
        assertEquals(ConnectivityEvent.Changed(online = false), collected[1])
        assertEquals(ConnectivityEvent.Changed(online = true), collected[2])
    }

    private fun withApp(
        connectivity: Connectivity = tech.route.angelos.android.model.NoOpConnectivity,
        block: (TestGateway, AppModel) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(
                GatewayConfig(
                    id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                    operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                    sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                    runsOnThisMac = false,
                ),
            )
            HermesClient(manager).use { core ->
                val gateway = TestGateway(core)
                val model = AppModel(manager, gateway, connectivity = connectivity, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(
                            ComposeView(compose.activity).apply {
                                setContent { AngelosTheme { AngelosApp(model) } }
                            },
                        )
                    }
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class TestGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        private val profile = ProfileSummary("work", null, true, null, null)

        fun status(status: ConnectionStatus) = listener.onConnectionState("g1", status)

        fun sessionEvent(sessionId: String, event: SessionEvent) =
            listener.onSessionEvent("g1", sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(profile)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                profile,
                listOf(
                    SessionSummary("s1", "work", "Plan", 300u, 100u, 2u, false, null, null, "gui"),
                    SessionSummary("s2", "work", "Second", 200u, 90u, 2u, false, null, null, "gui"),
                ),
                null,
            ),
        )

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot = SessionSnapshot(
            sessionId, sessionId, profile ?: "work", false, 1, 1, 2u,
            listOf(
                TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
                TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
            ),
            emptyList(),
            SessionInfoUpdate(null, null, null, null, null, null, null, false, if (sessionId == "s1") "Plan" else "Second", null, null, null),
        )

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)
    }
}
