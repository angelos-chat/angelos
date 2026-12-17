package tech.route.angelos.android.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.BotAvatarPick
import tech.route.angelos.android.core.BotChatOpen
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.CapabilityPick
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileDetails
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.RoutineJob
import tech.route.angelos.android.core.RoutineList
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BotAvatarImage
import tech.route.angelos.android.model.bot
import tech.route.angelos.android.model.refreshBotRoster
import tech.route.angelos.android.model.requestBotEditor
import tech.route.angelos.android.model.selectBot
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Instrumented / Robolectric verification for Phase A8:
 * - Bots tab Compose UI (roster, filter, editor with capability picks, routines)
 */
@RunWith(RobolectricTestRunner::class)
class BotsUiAndAvatarTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val temp = TemporaryFolder()

    @Test
    fun botsDestinationRendersRosterOpensEditorAndRoutines() {
        val manager = MultiGatewayManager(temp.newFolder("bots-ui").absolutePath)
        val gatewayConfig = tech.route.angelos.android.core.GatewayConfig(
            id = "g1",
            name = "Studio Mac",
            endpoint = "ws://127.0.0.1:8642/api/ws",
            authToken = "tok",
            operatorName = "Alexei",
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
        manager.addGateway(gatewayConfig)
        val core = HermesClient(manager)
        val writerProfile = ProfileSummary(
            name = "writer",
            displayName = null,
            isDefault = false,
            model = "claude-sonnet-4-6",
            provider = "anthropic",
            description = "Writes clean Kotlin & Rust",
            path = null,
            hasAvatar = false,
            previousNames = emptyList(),
            canonicalSession = BotSession(
                id = "s-writer",
                resolvedId = "s-writer",
                title = "Bot Chat",
                rootTitle = "Bot Chat",
                preview = "Ready to ship Phase A8.",
                lastActive = 100.0,
                messageCount = 2u,
                liveMessageCount = 2u,
            ),
            lastSession = null,
            botMeta = BotMeta(
                title = "Code Writer",
                description = "Writes clean Kotlin & Rust",
                color = "#6366f1",
                shape = "squircle",
                custom = true,
                hidden = false,
                pinned = true,
            ),
            uiMetaJson = null,
            botMetaRevision = 1L,
        )
        val writerBot = RosterBot(
            gatewayId = "g1",
            gatewayName = "Studio Mac",
            profile = writerProfile,
            hermesHandleTaken = false,
            reachable = true,
        )
        val fakeClient = object : HermesClientInterface by core {
            override fun setListener(listener: GatewayListener) {}
            override fun hasRestAccess(gatewayId: String): Boolean = true
            override suspend fun connect(gatewayId: String) {}
            override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
                listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))
            override suspend fun botRoster(gatewayId: String): BotRoster =
                BotRoster(profiles = listOf(writerProfile), botModeProtocol = true, installId = "inst-1")
            override suspend fun openBotChat(
                gatewayId: String,
                profile: String,
                canonicalSessionId: String?,
                create: Boolean,
            ): BotChatOpen = BotChatOpen(
                sessionId = "writer-chat",
                registryId = "writer-chat",
                snapshot = SessionSnapshot(
                    "writer-chat", "writer-chat", profile, false, 1, 1, 0u, emptyList(), emptyList(),
                    SessionInfoUpdate(null, null, null, null, null, null, null, false, null, null, null, null),
                ),
                created = false,
                titled = true,
                adopted = false,
                messageCount = 0u,
            )
            override suspend fun describeProfile(gatewayId: String, name: String): ProfileDetails =
                ProfileDetails(
                    name = name,
                    description = "Writes clean Kotlin & Rust",
                    soul = "You write code.",
                    modelProvider = "anthropic",
                    model = "claude-sonnet-4-6",
                    skills = listOf(CapabilityPick(name = "commit", enabled = true, label = "Git Commit")),
                    toolsets = listOf(CapabilityPick(name = "web", enabled = true, label = "Web")),
                    mcpServers = emptyList(),
                    toolsetsPinned = false,
                )
            override suspend fun botRoutines(gatewayId: String, profile: String): RoutineList =
                RoutineList(
                    jobs = listOf(
                        RoutineJob(
                            jobId = "r1",
                            name = "[bot:writer] Morning Digest",
                            schedule = "Daily at 9:00 AM",
                            enabled = true,
                            state = "scheduled",
                            nextRunAt = "tomorrow",
                            lastRunAt = null,
                            lastStatus = "ok",
                            promptPreview = "Summarize commits",
                            deliver = "local",
                            model = null,
                            workdir = null,
                            repeat = null,
                            pausedReason = null,
                            lastFireError = null,
                            lastDeliveryError = null,
                        ),
                    ),
                    scoped = "writer",
                    pausedLegacy = emptyList(),
                )
        }
        val model = AppModel(
            manager = manager,
            client = fakeClient,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = Dispatchers.Main.immediate,
        )
        try {
            runBlocking {
                model.chat.refreshBotRoster("g1")
                model.chat.selectBot(writerBot)
            }
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme(useDynamicColor = false) {
                                AngelosApp(model)
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            compose.onAllNodesWithTag("chat-tab-bots").assertCountEquals(0)
            compose.onNodeWithTag("bot-avatar-row").assertIsDisplayed()
            compose.onNodeWithContentDescription("Chat list actions").performClick()
            compose.onNodeWithTag("chat-menu-all-bots").performClick()
            compose.onNodeWithTag("bots-roster-list").assertIsDisplayed()

            // Roster row is displayed with title and preview subtitle.
            compose.onNodeWithText("Code Writer").assertIsDisplayed()
            compose.onNodeWithText("@writer · Ready to ship Phase A8.").assertIsDisplayed()

            val search = compose.onNodeWithTag("filter-bots-field")
            search.assertIsDisplayed().performTextInput("missing")
            compose.onAllNodesWithText("Code Writer").assertCountEquals(0)
            search.performTextClearance()
            compose.onNodeWithText("Code Writer").performClick()
            compose.waitUntil(5_000) { model.chat.selected.value?.ref?.sessionId == "writer-chat" }
            compose.onNodeWithContentDescription("Back to sessions").performClick()
            compose.onNodeWithTag("bot-avatar-row").assertIsDisplayed()
            compose.onNodeWithTag("bot-row-item-g1::writer").assertIsDisplayed()

            // Return to All bots via overflow menu to inspect routines & New Bot dialog.
            compose.onNodeWithContentDescription("Chat list actions").performClick()
            compose.onNodeWithTag("chat-menu-all-bots").performClick()
            compose.onNodeWithTag("bots-roster-list").assertIsDisplayed()

            // Inspect Routines from the roster toolbar.
            compose.onNodeWithTag("bots-routines-button").performClick()
            compose.waitForIdle()
            compose.onNodeWithText("Morning Digest").assertIsDisplayed()
            compose.onNodeWithText("Done").performClick()
            compose.waitForIdle()

            // Open the New Bot editor dialog and verify capability picks & slug preview.
            compose.onNodeWithTag("bots-new-button").performClick()
            compose.waitForIdle()
            compose.onNodeWithTag("bot-editor-page").assertIsDisplayed()
            compose.onNodeWithText("Shape").assertIsDisplayed()
            compose.onNodeWithText("Eyes").assertDoesNotExist()
            compose.onNodeWithText("Custom").assertDoesNotExist()
            compose.onNodeWithText("Display title").assertDoesNotExist()
            compose.onNodeWithText("Choose Image…").assertDoesNotExist()
            compose.onNodeWithTag("bot-shape-cloud").performScrollTo().performClick()
            compose.onNodeWithTag("bot-colour-violet").performScrollTo().performClick()
            compose.onNodeWithTag("bot-editor-name").performScrollTo().performTextInput("Reviewer")
            compose.waitForIdle()
            compose.onNodeWithText("Profile: reviewer · mention as @reviewer").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Capabilities").performScrollTo().performClick()
            compose.onNodeWithTag("bot-capability-picks").performScrollTo().assertIsDisplayed()
            compose.onNodeWithTag("bot-editor-back").performClick()
            compose.onNodeWithTag("bot-editor-back").performClick()
            compose.waitForIdle()

            // Navigate back to Chats and verify the BotAvatarRow:
            // - shown on Chats, hidden on Projects
            // - hidden bot excluded, + New opens editor, tapping bot opens chat with BotMark header
            compose.onNodeWithTag("all-bots-back").performClick()
            compose.waitForIdle()
            compose.onNodeWithTag("bot-avatar-row").assertIsDisplayed()
            compose.onAllNodesWithTag("bot-row-item-g1::hidden").assertCountEquals(0)
            compose.onNodeWithTag("chat-tab-projects").performClick()
            compose.onAllNodesWithTag("bot-avatar-row").assertCountEquals(0)
            compose.onNodeWithTag("chat-tab-chats").performClick()
            compose.onNodeWithTag("bot-avatar-row").assertIsDisplayed()
            compose.onNodeWithTag("bot-row-new").performClick()
            compose.onNodeWithTag("bot-editor-page").assertIsDisplayed()
            compose.onNodeWithTag("bot-editor-back").performClick()
            compose.waitForIdle()
            compose.onNodeWithTag("bot-row-item-g1::writer").performClick()
            compose.waitUntil(5_000) { model.chat.selected.value?.ref?.sessionId == "writer-chat" }
            compose.onNodeWithTag("chat-header-bot-mark").assertIsDisplayed()
        } finally {
            model.close()
            core.close()
            manager.close()
        }
    }

    @Test
    fun botEditorCreatesWithTypedNameAndStylingAndEditsExistingShapeWithoutCrashing() {
        val manager = MultiGatewayManager(temp.newFolder("bots-editor-ui").absolutePath)
        val gatewayConfig = tech.route.angelos.android.core.GatewayConfig(
            id = "g1",
            name = "Studio Mac",
            endpoint = "ws://127.0.0.1:8642/api/ws",
            authToken = "tok",
            operatorName = "Alexei",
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
        manager.addGateway(gatewayConfig)
        val core = HermesClient(manager)
        val createRequests = mutableListOf<tech.route.angelos.android.core.ProfileCreateRequest>()
        val metaPatches = mutableListOf<Pair<String, tech.route.angelos.android.core.BotMetaPatch>>()
        val profiles = mutableListOf(
            ProfileSummary("default", null, true, null, null),
        )
        val fakeClient = object : HermesClientInterface by core {
            override fun setListener(listener: GatewayListener) {}
            override fun hasRestAccess(gatewayId: String): Boolean = true
            override suspend fun connect(gatewayId: String) {}
            override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
                listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))
            override suspend fun botRoster(gatewayId: String): BotRoster =
                BotRoster(profiles = profiles.toList(), botModeProtocol = true, installId = "inst-1")
            override suspend fun createProfile(
                gatewayId: String,
                request: tech.route.angelos.android.core.ProfileCreateRequest,
            ): tech.route.angelos.android.core.ProfileCreateOutcome {
                createRequests += request
                profiles += ProfileSummary(
                    name = request.name,
                    displayName = null,
                    isDefault = false,
                    model = request.model,
                    provider = request.provider,
                    description = request.description,
                )
                return tech.route.angelos.android.core.ProfileCreateOutcome(
                    name = request.name,
                    path = "/tmp/${request.name}",
                    soulWritten = true,
                    modelSet = false,
                    warnings = emptyList(),
                    receipt = null,
                    receiptUnreadable = false,
                )
            }
            override suspend fun saveBotMeta(
                gatewayId: String,
                name: String,
                patch: tech.route.angelos.android.core.BotMetaPatch,
            ): tech.route.angelos.android.core.BotMetaSaveOutcome {
                metaPatches += name to patch
                val idx = profiles.indexOfFirst { it.name == name }
                if (idx >= 0) {
                    val cur = profiles[idx].botMeta ?: BotMeta()
                    profiles[idx] = profiles[idx].copy(
                        botMeta = cur.copy(
                            title = patch.title ?: cur.title,
                            color = patch.color?.ifEmpty { null } ?: cur.color,
                            shape = patch.shape?.ifEmpty { null } ?: cur.shape,
                            custom = patch.custom ?: cur.custom,
                            imageKind = patch.imageKind ?: cur.imageKind,
                        ),
                    )
                }
                return tech.route.angelos.android.core.BotMetaSaveOutcome.Persisted(1L)
            }
            override suspend fun botRuntimeProblem(gatewayId: String, profile: String): String? = "No provider"
            override suspend fun openBotChat(
                gatewayId: String,
                profile: String,
                canonicalSessionId: String?,
                create: Boolean,
            ): BotChatOpen = BotChatOpen(
                sessionId = "chat-$profile",
                registryId = "chat-$profile",
                snapshot = SessionSnapshot(
                    "chat-$profile", "chat-$profile", profile, false, 1, 1, 0u, emptyList(), emptyList(),
                    SessionInfoUpdate(null, null, null, null, null, null, null, false, null, null, null, null),
                ),
                created = true,
                titled = true,
                adopted = false,
                messageCount = 0u,
            )
            override suspend fun describeProfile(gatewayId: String, name: String): ProfileDetails =
                ProfileDetails(
                    name = name,
                    description = "",
                    soul = "",
                    modelProvider = "",
                    model = "",
                    skills = emptyList(),
                    toolsets = emptyList(),
                    mcpServers = emptyList(),
                    toolsetsPinned = false,
                )
        }
        val model = AppModel(
            manager = manager,
            client = fakeClient,
            mainDispatcher = Dispatchers.Main.immediate,
            ioDispatcher = Dispatchers.Main.immediate,
        )
        try {
            runBlocking { model.chat.refreshBotRoster("g1") }
            compose.runOnUiThread {
                val activity = compose.activity
                activity.setContentView(
                    ComposeView(activity).apply {
                        setContent {
                            AngelosTheme(useDynamicColor = false) {
                                AngelosApp(model)
                            }
                        }
                    },
                )
            }
            compose.waitForIdle()

            // Open Create Bot editor
            compose.runOnUiThread {
                model.chat.requestBotEditor(tech.route.angelos.android.model.BotEditorRequest.Create("g1"))
            }
            compose.waitForIdle()
            compose.onNodeWithTag("bot-editor-page").assertIsDisplayed()

            // Type "Marketing", pick every shape and colour, then settle on cloud + violet and save
            compose.onNodeWithTag("bot-editor-name").performScrollTo().performTextInput("Marketing")
            for (shape in listOf("auto", "circle", "pebble", "squircle", "capsule", "triangle", "hexagon", "cloud", "droplet")) {
                compose.onNodeWithTag("bot-shape-$shape").performScrollTo().performClick()
            }
            compose.onNodeWithTag("bot-shape-cloud").performScrollTo().performClick()
            compose.onNodeWithTag("bot-shape-cloud").assertIsSelected()
            for (colour in listOf("auto", "coral", "ember", "amber", "lime", "forest", "lagoon", "sky", "ocean", "violet", "rose", "graphite", "sand")) {
                compose.onNodeWithTag("bot-colour-$colour").performScrollTo().performClick()
            }
            compose.onNodeWithTag("bot-colour-violet").performScrollTo().performClick()
            compose.onNodeWithTag("bot-editor-save").performClick()
            compose.waitUntil(5_000) { model.chat.bots.value.editor == null }

            assertEquals("marketing", createRequests.single().name)
            val createdMeta = metaPatches.last()
            assertEquals("marketing", createdMeta.first)
            assertEquals("Marketing", createdMeta.second.title)
            assertEquals("cloud", createdMeta.second.shape)
            assertEquals("#9b7bff", createdMeta.second.color)

            // Open Edit Bot on the created marketing bot; Name should show "Marketing", shape "cloud" selected
            val marketingBot = model.chat.bot("g1::marketing")
            assertNotNull(marketingBot)
            compose.runOnUiThread {
                model.chat.requestBotEditor(tech.route.angelos.android.model.BotEditorRequest.Edit(marketingBot!!))
            }
            compose.waitForIdle()
            compose.onNodeWithTag("bot-editor-page").assertIsDisplayed()
            compose.onNodeWithTag("bot-shape-cloud").performScrollTo().assertIsSelected()
            compose.onNodeWithTag("bot-shape-droplet").performScrollTo().performClick()
            compose.onNodeWithTag("bot-shape-droplet").assertIsSelected()
            compose.onNodeWithTag("bot-editor-save").performClick()
            compose.waitUntil(5_000) { model.chat.bots.value.editor == null }

            val editedMeta = metaPatches.last()
            assertEquals("marketing", editedMeta.first)
            assertEquals("droplet", editedMeta.second.shape)
        } finally {
            model.close()
            core.close()
            manager.close()
        }
    }
}
