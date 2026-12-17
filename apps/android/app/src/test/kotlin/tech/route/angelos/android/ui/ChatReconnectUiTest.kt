package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.SettingsPage
import java.io.File
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Opening a chat over a socket Android killed in the background (the owner: "it shows a web socket
 * error and then it finally loads"): the skeleton and a quiet "Reconnecting…", never the error,
 * then the chat. And Settings ▸ Storage's downloaded files.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatReconnectUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val socketText = "WebSocket protocol error: Connection reset without closing handshake"

    @Test
    fun aSocketThatDroppedUnderTheOpenShowsReconnectingOverTheSkeletonThenTheChatWithNoError() = withApp { gateway, model ->
        waitForText("Plan")
        waitForModel { model.stateFor("g1") == ConnectionState.Connected }
        gateway.resumeFailures += HermesException.Connection(socketText)
        compose.onNodeWithText("Plan").performClick()

        waitForTag("chat-reconnecting")
        compose.onNodeWithTag("chat-reconnecting").assert(hasText("Reconnecting…")).assertIsDisplayed()
        compose.onNodeWithTag("thread-skeleton").assertIsDisplayed()
        assertNoErrorShown()

        // The core reports the redial, then the socket is back: the chat loads, once.
        gateway.status(ConnectionStatus.Reconnecting(0u, 250u, socketText))
        waitForModel { model.stateFor("g1") is ConnectionState.Reconnecting }
        compose.onNodeWithTag("chat-reconnecting").assertIsDisplayed()
        assertNoErrorShown()
        gateway.status(ConnectionStatus.Connected)
        waitForText("Here it is")
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-reconnecting").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithTag("thread-skeleton").assertDoesNotExist()
        compose.onAllNodesWithText("Here it is").assertCountEquals(1)
        assertNoErrorShown()
        assertEquals(2, gateway.resumes.get())
    }

    @Test
    fun aGatewayThatFailsShowsTheOfflineBannerAndRetryConnectsAndLoadsTheChat() = withApp { gateway, model ->
        waitForText("Plan")
        waitForModel { model.stateFor("g1") == ConnectionState.Connected }
        gateway.resumeFailures += HermesException.NotConnected()
        compose.onNodeWithText("Plan").performClick()
        waitForTag("chat-reconnecting")

        gateway.status(ConnectionStatus.Reconnecting(0u, 250u, socketText))
        gateway.status(ConnectionStatus.Failed("The gateway refused the credential."))
        waitForTag("chat-offline")
        compose.onNodeWithText("The gateway refused the credential.").assertIsDisplayed()
        compose.onNodeWithTag("chat-reconnecting").assertDoesNotExist()
        assertNoErrorShown(offline = true)

        compose.onNodeWithTag("chat-reconnect").assert(hasText("Retry")).performClick()
        waitForText("Here it is")
        compose.onNodeWithTag("chat-offline").assertDoesNotExist()
        assertEquals("Retry dialled the gateway again", 2, gateway.connects.get())
    }

    @Test
    fun clearDownloadedFilesInSettingsDeletesThemAndSaysHowMuchItFreed() = withApp { _, model ->
        val root = File(directory.root, "downloaded")
        model.chat.downloadsRoot = root
        val file = File(root, "ab12/cd34/minutes.docx").apply { parentFile!!.mkdirs(); writeBytes(ByteArray(3)) }
        waitForText("Plan")
        compose.onNode(hasText("Settings") and hasClickAction()).performClick()
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Storage)).performScrollTo().performClick()
        waitForTag("downloaded-files-size")
        compose.onNodeWithTag("downloaded-files-size").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("clear-downloaded-files").performScrollTo().assertIsDisplayed()
            .assert(hasText("Clear downloaded files")).performClick()
        waitForTag("downloaded-files-cleared")
        compose.onNodeWithTag("downloaded-files-cleared").assert(hasText("Cleared", substring = true))
        assertTrue(!file.exists())
        assertTrue(root.walkTopDown().none { it.isFile })
    }

    // MARK: - Harness

    /** Nothing on screen reads as the chat's error, or in the socket's own words; nor offline, unless [offline]. */
    private fun assertNoErrorShown(offline: Boolean = false) {
        val errors = listOf("WebSocket", "Could not open the session", "Connection failed") +
            listOf("Gateway connection unavailable").filterNot { offline }
        for (text in errors) {
            assertTrue(text, compose.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().isEmpty())
        }
    }

    private fun withApp(block: (ReconnectGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = ReconnectGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private fun waitForText(text: String) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitForTag(tag: String) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitForModel(condition: () -> Boolean) = compose.waitForModel(condition = condition)

    private class ReconnectGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val resumeFailures = ConcurrentLinkedQueue<Exception>()
        val resumes = AtomicInteger()
        val connects = AtomicInteger()
        private val profile = ProfileSummary("work", null, true, null, null)
        private val history = listOf(
            TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
            TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
        )

        /** What the core tells the app about the socket. */
        fun status(status: ConnectionStatus) = listener.onConnectionState("g1", status)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            connects.incrementAndGet()
        }

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(profile)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(profile, listOf(SessionSummary("a", "work", "Plan", 300u, 100u, 2u, false, null, null, "gui")), null))

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            resumes.incrementAndGet()
            resumeFailures.poll()?.let { throw it }
            return SessionSnapshot(
                sessionId, sessionId, "work", false, 1, 1, history.size.toUInt(), history, emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, false, "Plan", null, null, null),
            )
        }

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)
    }
}
