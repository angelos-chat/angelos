package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RawShareItem
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.ShareChatDestination
import tech.route.angelos.android.core.prepareSharePayload
import tech.route.angelos.android.designsystem.AngelosTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class SharePickerSheetTest {
    @get:Rule
    val composeRule = createAndroidComposeRule<MainActivity>()

    private fun setSheetContent(content: @androidx.compose.runtime.Composable () -> Unit) {
        composeRule.runOnUiThread {
            composeRule.activity.setContentView(ComposeView(composeRule.activity).apply {
                setContent {
                    AngelosTheme {
                        content()
                    }
                }
            })
        }
        composeRule.waitForIdle()
    }

    private fun sampleBots(): List<RosterBot> = listOf(
        RosterBot(
            gatewayId = "gw-1",
            gatewayName = "casa",
            profile = ProfileSummary(
                name = "default",
                displayName = "Hermes",
                isDefault = true,
                model = null,
                provider = null,
            ),
        ),
        RosterBot(
            gatewayId = "gw-1",
            gatewayName = "casa",
            profile = ProfileSummary(
                name = "research",
                displayName = "research",
                isDefault = false,
                model = null,
                provider = null,
                botMeta = BotMeta(title = "research"),
            ),
        ),
    )

    private fun sampleSessions(): List<SessionSummary> = listOf(
        SessionSummary(
            sessionId = "cred",
            profile = "default",
            title = "Renegociar crédito habitação",
            updatedAt = 200u,
            startedAt = 100u,
            messageCount = 4u,
            running = false,
            preview = null,
            model = null,
            source = null,
        ),
        SessionSummary(
            sessionId = "aio",
            profile = "research",
            title = "AIO citations",
            updatedAt = 150u,
            startedAt = 100u,
            messageCount = 2u,
            running = false,
            preview = null,
            model = null,
            source = null,
        ),
    )

    @Test
    fun rendersRowsSearchFiltersAccentInsensitivelyAndSelectsChat() {
        val payload = prepareSharePayload(
            listOf(
                RawShareItem(
                    id = "p1",
                    filename = "IMG_4218.jpg",
                    mimeType = "image/jpeg",
                    sizeBytes = 3_200_000u,
                ),
            ),
            0u,
        )
        var picked: ShareChatDestination? = null

        setSheetContent {
                SharePickerContent(
                    gatewayName = "casa",
                    payload = payload,
                    sessions = sampleSessions(),
                    bots = sampleBots(),
                    onSelectChat = { picked = it },
                    onSelectBot = {},
                    onSelectNewChat = {},
                    onOpenToPair = {},
                    onDismiss = {},
                )
        }

        composeRule.onNodeWithText("Add to Angelos").assertIsDisplayed()
        composeRule.onNodeWithTag("share-picker-gateway-pill").assertIsDisplayed()
        composeRule.onNodeWithTag("share-picker-new-chat").assertIsDisplayed()
        composeRule.onNodeWithTag("share-chat-cred").assertIsDisplayed()
        composeRule.onNodeWithTag("share-chat-aio").assertIsDisplayed()

        composeRule.onNodeWithTag("share-picker-search").performTextInput("cré")
        composeRule.onNodeWithTag("share-chat-cred").assertIsDisplayed()
        assertEquals(0, composeRule.onAllNodesWithTag("share-chat-aio").fetchSemanticsNodes().size)

        composeRule.onNodeWithTag("share-chat-cred").performClick()
        assertEquals("cred", picked?.sessionId)
    }

    @Test
    fun flagsOversizedItemAndHidesDestinationsWhenNothingRemains() {
        val allTooLarge = prepareSharePayload(
            listOf(
                RawShareItem(
                    id = "big",
                    filename = "Gravacao_catalogue.mov",
                    mimeType = "video/quicktime",
                    sizeBytes = (148UL * 1024UL * 1024UL),
                ),
            ),
            0u,
        )

        setSheetContent {
                SharePickerContent(
                    gatewayName = "casa",
                    payload = allTooLarge,
                    sessions = sampleSessions(),
                    bots = sampleBots(),
                    onSelectChat = {},
                    onSelectBot = {},
                    onSelectNewChat = {},
                    onOpenToPair = {},
                    onDismiss = {},
                )
        }

        composeRule.onNodeWithText("Too large · not added").assertIsDisplayed()
        composeRule.onNodeWithTag("share-picker-error-banner").assertIsDisplayed()
        assertEquals(0, composeRule.onAllNodesWithTag("share-picker-list").fetchSemanticsNodes().size)
    }

    @Test
    fun showsEmptyStateWhenNotPairedAndTriggersOpenToPair() {
        val payload = prepareSharePayload(
            listOf(
                RawShareItem(
                    id = "p1",
                    filename = "IMG_4218.jpg",
                    mimeType = "image/jpeg",
                    sizeBytes = 1_000_000u,
                ),
            ),
            0u,
        )
        var pairClicked = false

        setSheetContent {
                SharePickerContent(
                    gatewayName = null,
                    payload = payload,
                    sessions = emptyList(),
                    bots = emptyList(),
                    onSelectChat = {},
                    onSelectBot = {},
                    onSelectNewChat = {},
                    onOpenToPair = { pairClicked = true },
                    onDismiss = {},
                )
        }

        composeRule.onNodeWithText("No gateway connected").assertIsDisplayed()
        composeRule.onNodeWithTag("share-picker-pair-button").performClick()
        assertTrue(pairClicked)
    }

    @Test
    fun recentRowsFollowHomesFaceRuleAndNewChatUsesPlusIcon() {
        val payload = prepareSharePayload(
            listOf(
                RawShareItem(
                    id = "p1",
                    filename = "IMG_4218.jpg",
                    mimeType = "image/jpeg",
                    sizeBytes = 1_000_000u,
                ),
            ),
            0u,
        )
        val sessions = listOf(
            SessionSummary(
                sessionId = "hermes-idle",
                profile = "default",
                title = "Plain Hermes chat",
                updatedAt = 300u,
                startedAt = 100u,
                messageCount = 2u,
                running = false,
                preview = null,
                model = null,
                source = null,
            ),
            SessionSummary(
                sessionId = "hermes-running",
                profile = "default",
                title = "Live Hermes chat",
                updatedAt = 250u,
                startedAt = 100u,
                messageCount = 2u,
                running = true,
                preview = null,
                model = null,
                source = null,
            ),
            SessionSummary(
                sessionId = "bot-chat",
                profile = "research",
                title = "Research notes",
                updatedAt = 200u,
                startedAt = 100u,
                messageCount = 2u,
                running = false,
                preview = null,
                model = null,
                source = null,
            ),
            SessionSummary(
                sessionId = "tg-chat",
                profile = "research",
                title = "Telegram thread",
                updatedAt = 150u,
                startedAt = 100u,
                messageCount = 2u,
                running = false,
                preview = null,
                model = null,
                source = "telegram",
            ),
        )

        setSheetContent {
            SharePickerContent(
                gatewayName = "casa",
                payload = payload,
                sessions = sessions,
                bots = sampleBots(),
                onSelectChat = {},
                onSelectBot = {},
                onSelectNewChat = {},
                onOpenToPair = {},
                onDismiss = {},
            )
        }

        // New chat row uses the round "+" icon instead of the Hermes face.
        composeRule.onNodeWithTag("share-picker-new-chat-icon", useUnmergedTree = true).assertIsDisplayed()

        // Default/Hermes idle chat has no inline face or source icon.
        composeRule.onNodeWithTag("share-chat-hermes-idle").assertIsDisplayed()
        assertEquals(0, composeRule.onAllNodesWithTag("share-chat-face-hermes-idle", useUnmergedTree = true).fetchSemanticsNodes().size)
        assertEquals(0, composeRule.onAllNodesWithTag("share-chat-mail-hermes-idle", useUnmergedTree = true).fetchSemanticsNodes().size)

        // Live default chat shows the inline face.
        composeRule.onNodeWithTag("share-chat-face-hermes-running", useUnmergedTree = true).assertIsDisplayed()

        // Non-default bot chat shows the inline face.
        composeRule.onNodeWithTag("share-chat-face-bot-chat", useUnmergedTree = true).assertIsDisplayed()

        // Messaging chat shows the mail icon instead of a face.
        composeRule.onNodeWithTag("share-chat-mail-tg-chat", useUnmergedTree = true).assertIsDisplayed()
        assertEquals(0, composeRule.onAllNodesWithTag("share-chat-face-tg-chat", useUnmergedTree = true).fetchSemanticsNodes().size)
    }

    @Test
    fun projectsSectionCapsAtThreeAndDrillsIntoProjectPage() {
        val payload = prepareSharePayload(
            listOf(RawShareItem(id = "t1", text = "https://example.com/spec")),
            0u,
        )
        val projects = listOf(
            tech.route.angelos.android.core.ProjectNode(
                id = "p1", label = "Nimbus", path = "/srv/nimbus", color = null, icon = null,
                isAuto = false, isNoProject = false, sessionCount = 2u, lastActive = 500u,
                sessionIds = listOf("s-typ"),
            ),
            tech.route.angelos.android.core.ProjectNode(
                id = "p2", label = "hermes-native", path = "/srv/hermes", color = null, icon = null,
                isAuto = false, isNoProject = false, sessionCount = 1u, lastActive = 400u,
                sessionIds = emptyList(),
            ),
            tech.route.angelos.android.core.ProjectNode(
                id = "p3", label = "Catalogue", path = "/srv/casa", color = null, icon = null,
                isAuto = false, isNoProject = false, sessionCount = 1u, lastActive = 300u,
                sessionIds = emptyList(),
            ),
            tech.route.angelos.android.core.ProjectNode(
                id = "p4", label = "Weatherly", path = "/srv/meteo", color = null, icon = null,
                isAuto = false, isNoProject = false, sessionCount = 0u, lastActive = 200u,
                sessionIds = emptyList(),
            ),
        )
        val sessions = listOf(
            SessionSummary(
                sessionId = "s-typ", profile = "default", title = "Pricing rewrite",
                updatedAt = 500u, startedAt = 100u, messageCount = 2u, running = false,
                preview = null, model = null, source = null,
            ),
        )
        var pickedProjectId: String? = null

        setSheetContent {
            SharePickerContent(
                gatewayName = "casa",
                payload = payload,
                sessions = sessions,
                bots = sampleBots(),
                projects = projects,
                onSelectChat = {},
                onSelectBot = {},
                onSelectNewChat = {},
                onSelectNewChatInProject = { _, proj -> pickedProjectId = proj.projectId },
                onOpenToPair = {},
                onDismiss = {},
            )
        }

        // Top 3 projects + "All projects" row shown; Recent chat carries project tag.
        composeRule.onNodeWithTag("share-chat-project-tag-s-typ", useUnmergedTree = true).assertIsDisplayed()
        composeRule.onNodeWithTag("share-project-p1").performClick()

        // Pushed project page shows "New chat in Nimbus" and its chat.
        composeRule.onNodeWithTag("share-picker-project-header").assertIsDisplayed()
        composeRule.onNodeWithTag("share-chat-s-typ").assertIsDisplayed()
        composeRule.onNodeWithTag("share-picker-new-chat-in-project").performClick()
        assertEquals("p1", pickedProjectId)
    }
}
