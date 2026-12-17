package tech.route.angelos.android.ui

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.text.TextLayoutResult
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h720dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ChatTitlesTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val long = "Git pull latest changes and check the release build on the emulator"

    private fun layout(node: SemanticsNodeInteraction): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        val semantics = node.fetchSemanticsNode()
        compose.runOnIdle { assertTrue(semantics.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
        return layouts.single()
    }

    @Test
    fun aThreadsTitleRunsOnOneLineUpToItsActions() {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        DestinationScaffold(
                            title = long,
                            titleMaxLines = 1,
                            titleStyle = MaterialTheme.typography.titleMedium,
                            navigationIcon = { IconButton(onClick = {}) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") } },
                            actions = {
                                IconButton(onClick = {}) { Icon(Icons.Filled.Info, "Workspace") }
                                IconButton(onClick = {}) { Icon(Icons.Filled.MoreVert, "Session actions") }
                            },
                        ) {}
                    }
                }
            })
        }
        val title = compose.onNodeWithTag("destination-title", useUnmergedTree = true).assertIsDisplayed()
        val text = layout(title)
        assertEquals(1, text.lineCount)
        assertTrue(text.isLineEllipsized(0))
        // It ends where the actions begin, not short of them.
        val right = title.fetchSemanticsNode().boundsInRoot.right
        val actions = compose.onNodeWithContentDescription("Workspace").fetchSemanticsNode().boundsInRoot.left
        val density = compose.activity.resources.displayMetrics.density
        assertTrue("title ends at $right, actions start at $actions", actions - right <= 24 * density)
        // A smaller title than the bar's own shows more of a sentence (the bar's titleLarge showed
        // "Git pull latest c…", 17 characters, in evidence/build7-timeline.png).
        assertTrue("only ${text.getLineEnd(0, visibleEnd = true)} characters show", text.getLineEnd(0, visibleEnd = true) > 17)
    }

    @Test
    fun aChatRowShowsItsTitleOnTwoLinesAndNoDateItDoesNotHave() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val model = AppModel(manager, ListGateway(core, long), hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-row-title", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
                    val row = layout(compose.onNodeWithTag("chat-row-title", useUnmergedTree = true))
                    assertEquals(2, row.lineCount)
                    assertTrue("the first line is cut", !row.isLineEllipsized(0))
                    // Zero times: no "January 1, 1970", no date at all.
                    assertTrue(compose.onAllNodesWithText("1970", substring = true, useUnmergedTree = true).fetchSemanticsNodes().isEmpty())
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class ListGateway(core: HermesClientInterface, private val title: String) : HermesClientInterface by core {
        override fun setListener(listener: GatewayListener) = Unit
        override fun hasRestAccess(gatewayId: String): Boolean = true
        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                ProfileSummary("default", null, true, null, null),
                sessions = listOf(
                    SessionSummary(
                        sessionId = "s1", profile = "default", title = title, updatedAt = 0u, startedAt = 0u,
                        messageCount = 2u, running = false, preview = null, model = null, source = "gui",
                    ),
                ),
                error = null,
            ),
        )
    }
}
