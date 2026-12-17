package tech.route.angelos.android.ui

import androidx.compose.runtime.MutableState
import android.view.ViewGroup
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.swipe
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.compose.ui.test.performScrollToNode
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProjectSessionsPage
import tech.route.angelos.android.core.ProjectSessionsRead
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TopicName
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatCache
import tech.route.angelos.android.model.ChatCacheLimits
import tech.route.angelos.android.model.ChatListTab
import tech.route.angelos.android.model.chatListTabs
import tech.route.angelos.android.model.RenameRequest
import tech.route.angelos.android.model.TopicTarget
import tech.route.angelos.android.platform.CacheKeys
import tech.route.angelos.android.platform.EncryptedChatCacheStore
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import kotlinx.coroutines.CompletableDeferred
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
import org.robolectric.annotation.Config

/** The Chats list's order and attention marks, its messaging tabs, and the layout it remembers. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatListLayoutUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val store by lazy { EncryptedChatCacheStore(File(directory.root, "chat-cache"), SoftwareKeys()) }

    @Test
    fun headerPlusKeepsProfileAndReusesEmptyChat() = withApp(
        configure = { rows = listOf(row("a", "Plan", tenDaysAgo)) },
    ) { gateway, model ->
        waitForText("Plan")
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        compose.onNodeWithTag("chat-header-new").performClick()
        compose.waitUntil(5_000) { model.chat.selected.value?.isLocalDraft == true }
        assertEquals("work", model.chat.selected.value?.profile)
        assertTrue("Header + opens a local draft without createSession", gateway.createdOn.isEmpty())
    }

    @Test
    fun onlyMarkedTitlesShiftForInlineFaces() = withApp(
        configure = { rows = listOf(row("a", "Plan", tenDaysAgo + 60u), row("d", "Build", tenDaysAgo, running = true),
            row("e", "Plain", tenDaysAgo).copy(profile = "default", unread = true)) },
    ) { _, _ ->
        waitForText("Build")
        // The owner's face leads the row and sways while it runs (no trailing spinner any more); it
        // keeps the spinner's "Running" semantics.
        val face = compose.onNodeWithTag("needs-you-running", useUnmergedTree = true)
            .assert(hasProgressBarRangeInfo(ProgressBarRangeInfo.Indeterminate))
        val faceBounds = bounds(face)
        val title = rowBounds("Build")
        assertTrue("face $faceBounds leads the title $title", faceBounds.right <= title.left + 0.5f)
        assertEquals(rowBounds("Plan").left, title.left, 0.5f)
        assertEquals(rowBounds("Plain").left, faceBounds.left, 0.5f)
        assertTrue(rowBounds("Plain").left < title.left)
        compose.onAllNodesWithTag("needs-you-running", useUnmergedTree = true).assertCountEquals(1)
        compose.onNodeWithTag("chat-row-face", useUnmergedTree = true).assertExists()
    }

    @Test
    fun staleRunningRowShowsNoRunningFaceOrSemantics() {
        withApp(
            configure = { rows = listOf(row("d", "Build", tenDaysAgo, running = true)) },
        ) { _, model ->
            waitForText("Build")
            compose.onNodeWithTag("needs-you-running", useUnmergedTree = true).assertExists()
            compose.runOnUiThread { model.onBackground() }
            compose.waitForModel { store.read(ChatCache.LAYOUT_SLOT) != null }
        }
        withApp(configure = { sidebarGate = CompletableDeferred() }) { _, model ->
            waitForText("Build")
            assertTrue(model.chat.recent.value.getValue("g1").stale)
            compose.onAllNodesWithTag("needs-you-running", useUnmergedTree = true).assertCountEquals(0)
            compose.onAllNodes(hasContentDescription(str(R.string.chat_running)), useUnmergedTree = true)
                .assertCountEquals(0)
            compose.onAllNodes(
                hasProgressBarRangeInfo(ProgressBarRangeInfo.Indeterminate) and
                    hasAnyAncestor(hasTestTag("recent-sessions-list")),
                useUnmergedTree = true,
            ).assertCountEquals(0)
        }
    }

    /** A time the list shows as a date, the same all through a run. */
    private val tenDaysAgo: ULong by lazy { (System.currentTimeMillis() / 1_000 - 10 * 86_400).toULong() }

    @Test
    fun chatsStayInLastActivityOrderAndShowWhyTheyNeedYouInPlace() = withApp(
        configure = {
            rows = listOf(
                row("a", "Plan", 300u, unread = true), row("b", "Notes", 200u), row("c", "Old idea", 100u),
                row("d", "Build", 50u, running = true),
                row("e", "Pinned plan", 70u).copy(pinned = true),
            )
        },
    ) { gateway, _ ->
        waitForText("Build")
        // No Needs you section: every row stays in last-activity order, marked where it is.
        compose.onAllNodesWithTag("needs-you-header").assertCountEquals(0)
        assertAbove(rowBounds("Plan"), rowBounds("Notes"))
        assertAbove(rowBounds("Notes"), rowBounds("Old idea"))
        assertAbove(rowBounds("Old idea"), rowBounds("Build"))
        compose.onNodeWithTag("needs-you-running", useUnmergedTree = true).assertExists()
        val unreadDot = bounds(compose.onNodeWithTag("needs-you-unread", useUnmergedTree = true))
        assertTrue(unreadDot.right < rowBounds("Plan").left)
        assertEquals(rowBounds("Old idea").left, rowBounds("Plan").left, 0.5f)
        assertEquals(rowBounds("Old idea").left, rowBounds("Pinned plan").left, 0.5f)
        compose.onNode(hasText("Plan") and hasContentDescription(str(R.string.chat_unread))).assertExists()
        compose.onNode(hasText("Pinned plan") and hasContentDescription(str(R.string.chat_pinned))).assertExists()
        compose.onAllNodesWithText(str(R.string.chat_pinned)).assertCountEquals(0)
        compose.onAllNodesWithText(str(R.string.chat_recent)).assertCountEquals(0)
        compose.onAllNodesWithText("Plan").assertCountEquals(1)
        compose.onAllNodesWithText("Build").assertCountEquals(1)

        // An approval waits in a chat open on this device: marked in its own place, not moved.
        compose.onNodeWithText("Notes").performClick()
        waitForText("Here it is")
        compose.onNodeWithContentDescription("Back to sessions").performClick()
        waitForText("Notes")
        gateway.emit("b", SessionEvent.ApprovalRequested(ApprovalPrompt("p1", 1, "ls /srv", "List the folder", listOf("once", "deny"), false)))
        waitForTag("needs-you-waiting", unmerged = true)
        assertAbove(rowBounds("Plan"), rowBounds("Notes"))
        assertAbove(rowBounds("Notes"), rowBounds("Build"))
        compose.onAllNodesWithText("Notes").assertCountEquals(1)

        // Opening "Plan" marks it read where the gateway keeps it; its dot goes, the row stays.
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        compose.waitForModel { "a" in gateway.markedRead }
        // Notes' approval starts minimised as a pill over an open phone chat, leaving Back clear.
        compose.onNodeWithTag("prompt-pill").assertIsDisplayed()
        compose.onNodeWithContentDescription("Back to sessions").performClick()
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag("needs-you-unread", useUnmergedTree = true).fetchSemanticsNodes().isEmpty()
        }
        compose.onAllNodesWithText("Plan").assertCountEquals(1)
        assertAbove(rowBounds("Plan"), rowBounds("Notes"))
        assertAbove(rowBounds("Old idea"), rowBounds("Build"))
    }

    @Test
    fun fixedTabsSeparateOrdinaryProjectAndMessagingRows() = withApp(
        configure = {
            rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u))
            withProject = true
            projectsGate = CompletableDeferred()
        },
    ) { gateway, model ->
        waitForText("Notes")
        compose.onNodeWithTag("chat-tab-chats").assertIsSelected()
        compose.onNodeWithTag("chat-tab-telegram").assertIsNotSelected().assert(hasText("Telegram"))
        compose.onAllNodesWithText("Release project").assertCountEquals(0)

        gateway.messaging = listOf(
            messaging("t1", "Family", 400u, "telegram", unread = true),
            messaging("t2", "Work group", 250u, "telegram"),
            messaging("d1", "Raid night", 150u, "discord"),
        )
        compose.runOnUiThread { model.chat.refresh("g1") }
        waitForTag("chat-tab-telegram-dot", unmerged = true)
        compose.onAllNodesWithText("Family").assertCountEquals(0)
        compose.onAllNodesWithTag("needs-you-header").assertCountEquals(0)

        compose.onNodeWithTag("chat-tab-projects").performClick()
        compose.onNodeWithTag("section-skeleton").assert(hasContentDescription("Loading projects"))
        compose.onAllNodesWithText("No projects yet.").assertCountEquals(0)
        gateway.projectsGate!!.complete(Unit)
        waitForText("Release project")
        compose.onNodeWithText("Plan").assertIsDisplayed()
        compose.onAllNodesWithText("Notes").assertCountEquals(0)
        compose.onAllNodesWithText("Family").assertCountEquals(0)
        compose.onNodeWithContentDescription("New Project").assertIsDisplayed()
        compose.onNodeWithContentDescription("Search projects & chats").assertIsDisplayed()
        compose.onNodeWithText("Archived Projects").assert(hasStateDescription("Collapsed")).performClick()
        compose.onNodeWithText("Previous release").assertIsDisplayed()

        compose.onNodeWithTag("chat-tab-telegram").performClick()
        waitForText("Work group")
        compose.onNodeWithTag("chat-tab-telegram").assertIsSelected()
        compose.onNodeWithText("Family").assertIsDisplayed()
        compose.onNodeWithTag("messaging-platform-telegram").assertIsDisplayed()
        assertAbove(rowBounds("Family"), rowBounds("Work group"))
        compose.onAllNodesWithText("Notes").assertCountEquals(0)
        compose.onAllNodesWithText("Release project").assertCountEquals(0)
        compose.onNodeWithTag("recent-sessions-list").performScrollToNode(hasText("Raid night"))
        compose.onNodeWithText("Raid night").assertIsDisplayed()
        assertEquals(ChatListTab.Telegram, model.chat.listLayout.value.tabFor("g1"))

        compose.onNodeWithContentDescription("Search Telegram & chats").performClick()
        compose.onNodeWithTag("search-sessions-field").assert(hasText("Search Telegram & chats"))
        compose.onNodeWithTag("chat-tabs").assertIsDisplayed()
    }

    /**
     * A project lists its own chats: its newest, which the recents list leaves out (open nowhere,
     * never ended), shows above the others in last-activity order; a running chat is marked where
     * it is; and tapping the newest opens it.
     */
    @Test
    fun theProjectsTabShowsAChatOnlyTheProjectListsAndOpensIt() = withApp(
        configure = {
            rows = listOf(row("a", "Plan", 300u, running = true), row("b", "Notes", 200u))
            withProject = true
            projectIds = listOf("retired", "a")
            projectChats = listOf(row("retired", "Price per mail", 400u), row("a", "Plan", 300u))
        },
    ) { gateway, _ ->
        waitForText("Notes")
        compose.onAllNodesWithText("Price per mail").assertCountEquals(0)
        compose.onNodeWithTag("chat-tab-projects").performClick()
        waitForText("Price per mail")
        assertAbove(rowBounds("Price per mail"), rowBounds("Plan"))
        compose.onAllNodesWithText("Notes").assertCountEquals(0)
        compose.onNodeWithTag("needs-you-running", useUnmergedTree = true).assertExists()
        compose.onAllNodesWithTag("project-load-older").assertCountEquals(0)

        compose.onNodeWithText("Price per mail").performClick()
        waitForText("Here it is")
        assertEquals(listOf("retired"), gateway.resumed.toList())
    }

    /** "Load Older Chats" under a project reads its next page into the list, in last-activity order. */
    @Test
    fun loadOlderChatsReadsTheProjectsNextPageIntoItsList() = withApp(
        configure = {
            rows = listOf(row("a", "Plan", 300u))
            withProject = true
            projectIds = listOf("retired", "a", "older")
            projectChats = listOf(row("retired", "Price per mail", 400u), row("a", "Plan", 300u), row("older", "Old notes", 100u))
            projectPageSize = 2
        },
    ) { gateway, _ ->
        waitForText("Plan")
        compose.onNodeWithTag("chat-tab-projects").performClick()
        waitForText("Price per mail")
        compose.onAllNodesWithText("Old notes").assertCountEquals(0)
        assertEquals("release - -", gateway.projectReads.first())

        compose.onNodeWithTag("recent-sessions-list").performScrollToNode(hasTestTag("project-load-older"))
        compose.onNodeWithTag("project-load-older").performClick()
        waitForText("Old notes")
        compose.onAllNodesWithTag("project-load-older").assertCountEquals(0)
        assertAbove(rowBounds("Plan"), rowBounds("Old notes"))
        assertEquals("release 2 -", gateway.projectReads.last())
    }

    private fun forumTopicRow(thread: String, title: String, source: String = "telegram") =
        messaging("t$thread", title, 400u, source).copy(chatId = "-1003", chatType = "group", chatName = "Forum", threadId = thread)

    private val topicHeader = SemanticsMatcher("a forum topic header") {
        it.config.getOrNull(SemanticsProperties.TestTag)?.startsWith("messaging-topic-") == true
    }

    private fun openTelegramTab() {
        waitForTag("chat-tab-telegram")
        compose.onNodeWithTag("chat-tab-telegram").performClick()
        compose.waitUntil(5_000) { compose.onAllNodes(topicHeader).fetchSemanticsNodes().isNotEmpty() }
    }

    // The dialog itself is not opened here: a text field in a dialog window never lets this
    // Robolectric harness go idle (a bare AlertDialog with an OutlinedTextField hangs it too), so the
    // save, the notice and the dialog staying open on failure are tested on the controller.
    @Test
    fun aTelegramForumTopicHeaderHasAFingerWideMenuThatAsksToRenameItAndStillFolds() = withApp(
        configure = { messaging = listOf(forumTopicRow("779", "Docker alternatives")) },
    ) { _, model ->
        openTelegramTab()
        compose.onNode(topicHeader).assert(hasText("Topic #779", substring = true))
        val menu = bounds(compose.onNodeWithTag("topic-menu"))
        assertTrue("menu ${menu.width}x${menu.height} px", menu.width >= 48 * compose.density.density - 0.5f && menu.height >= 48 * compose.density.density - 0.5f)
        // The header still folds and unfolds on its own tap, the menu button beside it.
        compose.onNode(topicHeader).assert(hasStateDescription("Expanded")).performClick()
        compose.onNode(topicHeader).assert(hasStateDescription("Collapsed")).performClick()
        compose.onNode(topicHeader).assert(hasStateDescription("Expanded"))

        compose.onNodeWithTag("topic-menu").performClick()
        compose.onNodeWithTag("topic-rename").assertIsDisplayed().performClick()
        assertEquals(
            RenameRequest.Topic(TopicTarget("g1", "work", "-1003", "779", "")),
            model.chat.renameRequest.value,
        )
        compose.runOnUiThread { model.chat.dismissRename() }
    }

    @Test
    fun aTopicOnAnotherPlatformHasNoRenameMenu() = withApp(
        configure = { messaging = listOf(forumTopicRow("779", "Standup", source = "discord")) },
    ) { _, _ ->
        waitForTag("chat-tab-telegram")
        compose.onNodeWithTag("chat-tab-telegram").performClick()
        waitForText("Standup")
        compose.onAllNodesWithTag("topic-menu").assertCountEquals(0)
    }

    private val twoGateways: ListGateway.() -> Unit = {
        rows = listOf(row("a", "Home plan", 300u))
        officeRows = listOf(row("o1", "Office plan", 200u))
    }

    private fun waitForGone(text: String) = compose.waitUntil(5_000) {
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isEmpty()
    }

    @Test
    fun gatewayMenuScopesTheListAndPersistsAllGatewaysAcrossColdStart() {
        withApp(configure = twoGateways, secondGateway = true) { _, model ->
            waitForText("Home plan")
            compose.onAllNodesWithText("Office plan").assertCountEquals(0)
            compose.onNodeWithTag("gateway-switch").assertIsDisplayed().performClick()
            compose.onNodeWithTag("gateway-switch-item-g1").assertIsSelected()
            compose.onNodeWithTag("gateway-switch-item-g2").assertIsNotSelected()
            compose.onNodeWithTag("gateway-switch-all").assertIsOff().performClick()
            waitForText("Office plan")
            compose.onNodeWithText("Home plan").assertIsDisplayed()
            assertTrue(model.chat.showAllGateways)
        }
        withApp(configure = twoGateways, secondGateway = true) { gateway, model ->
            waitForText("Office plan")
            compose.onNodeWithText("Home plan").assertIsDisplayed()
            compose.onNodeWithTag("gateway-switch").assert(hasText(str(R.string.chat_all_gateways))).performClick()
            compose.onNodeWithTag("gateway-switch-all").assertIsOn()
            compose.onNodeWithTag("gateway-switch-item-g2").performClick()
            waitForGone("Home plan")
            compose.onNodeWithText("Office plan").assertIsDisplayed()
            compose.waitForModel { model.activeGateway.value?.id == "g2" && !model.gatewaySelectionPending.value }
            compose.onNodeWithTag("gateway-switch").assert(hasText("Office"))
            assertFalse(model.chat.showAllGateways)

            compose.onNodeWithContentDescription(str(R.string.chat_new_session)).performClick()
            compose.waitForModel { model.chat.selected.value?.let { it.ref.gatewayId == "g2" && it.isLocalDraft } == true }
            assertTrue("New session opens a local draft on g2 without createSession", gateway.createdOn.isEmpty())
        }
    }

    @Test
    fun aSingleGatewayHasNoGatewaySwitch() = withApp(configure = twoGateways) { _, _ ->
        waitForText("Home plan")
        compose.onAllNodesWithTag("gateway-switch").assertCountEquals(0)
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    fun gatewaySwitchFitsOnAllFourTabsAndMirrorsAt320Dp() =
        withApp(configure = twoGateways, secondGateway = true, officeName = "Office gateway with a deliberately long display name") { _, model ->
            waitForText("Home plan")
            val width = 320 * compose.density.density
            val switch = compose.onNodeWithTag("gateway-switch")
            val add = compose.onNodeWithContentDescription(str(R.string.chat_new_session))
            val more = compose.onNodeWithContentDescription(str(R.string.chat_list_actions))
            compose.onNodeWithTag("gateway-switch").performClick()
            compose.onNodeWithTag("gateway-switch-item-g2").performClick()
            compose.waitForModel { model.activeGateway.value?.id == "g2" && !model.gatewaySelectionPending.value }
            val name = requireNotNull(model.activeGateway.value).name
            val label = compose.onNodeWithText(name, useUnmergedTree = true)
            val layoutResults = mutableListOf<TextLayoutResult>()
            label.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layoutResults) }
            assertTrue(layoutResults.single().hasVisualOverflow)

            assertTrue(bounds(switch).right <= bounds(add).left + 0.5f)
            assertTrue(bounds(more).right <= width + 0.5f)
            // Kanban is not offered here: this gateway has no Kanban plugin.
            for (tab in chatListTabs(kanban = false)) {
                compose.onNodeWithTag("chat-tab-${tab.id}").performClick().assertIsSelected()
                switch.assertIsDisplayed()
            }

            compose.onNodeWithTag("chat-tab-chats").performClick().assertIsSelected()
            compose.runOnIdle { model.i18n.selectAppLocale("ar") }
            assertTrue(bounds(add).right <= bounds(switch).left + 0.5f)
            assertTrue(bounds(more).left >= -0.5f)
        }

    @Test
    fun theTabAndOpenSectionsSurviveAnActivityRecreate() = withApp(
        restoring = true,
        configure = {
            rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u))
            withProject = true
            messaging = listOf(messaging("t1", "Family", 400u, "telegram"))
        },
    ) { _, _, restoration ->
        waitForTag("chat-tabs")
        compose.onNodeWithTag("chat-tab-projects").performClick()
        waitForText("Release project")
        compose.onNodeWithText("Release project").assert(hasStateDescription("Expanded")).performClick()
        compose.onNodeWithText("Release project").assert(hasStateDescription("Collapsed"))
        compose.onNodeWithTag("chat-tab-telegram").performClick()
        waitForText("Family")
        compose.onAllNodesWithTag("messaging-platform-telegram").assertCountEquals(0)

        restoration!!.emulateSavedInstanceStateRestore()
        waitForText("Family")
        compose.onNodeWithTag("chat-tab-telegram").assertIsSelected()
        compose.onAllNodesWithText("Notes").assertCountEquals(0)
        compose.onNodeWithTag("chat-tab-projects").performClick()
        waitForText("Release project")
        compose.onNodeWithText("Release project").assert(hasStateDescription("Collapsed"))
        compose.onAllNodesWithText("Plan").assertCountEquals(0)
    }

    @Test
    fun aColdStartDrawsTheCachedListUnderItsTabWithItsSectionsOpenAndScrolledBack() {
        val chats = (1..30).map { messaging("t$it", "Group $it", (500 - it).toULong(), "telegram") }
        lateinit var anchorTitle: String
        withApp(configure = {
            rows = listOf(row("a", "Plan", 300u))
            messaging = chats
            withProject = true
        }) { _, model ->
            waitForText("Plan")
            compose.onNodeWithTag("chat-tab-projects").performClick()
            waitForText("Release project")
            compose.onNodeWithText("Release project").performClick()
            compose.onNodeWithText("Release project").assert(hasStateDescription("Collapsed"))
            compose.onNodeWithTag("chat-tab-telegram").performClick()
            waitForText("Group 1")
            compose.onNodeWithTag("recent-sessions-list").performScrollToNode(hasText("Group 24"))
            compose.waitForModel {
                model.chat.listLayout.value.gateways["g1"]?.anchor?.let {
                    it.tab == ChatListTab.Telegram.id && it.key.contains("-row-t") && !it.key.endsWith("-row-t1")
                } == true
            }
            val anchor = model.chat.listLayout.value.gateways["g1"]?.anchor
            assertNotNull(anchor)
            assertEquals("telegram", anchor!!.tab)
            anchorTitle = "Group " + anchor.key.substringAfterLast("-row-t")
            // The app leaves the screen: the layout waiting out its write delay is sealed now.
            compose.runOnUiThread { model.onBackground() }
            compose.waitForModel { store.read(ChatCache.LAYOUT_SLOT) != null }
        }
        // The next process: the live list is held back, so all it has is the device's copy.
        withApp(configure = { sidebarGate = CompletableDeferred() }) { _, model ->
            waitForText(anchorTitle)
            compose.onNodeWithTag("chat-tab-telegram").assertIsSelected()
            compose.onNodeWithText(anchorTitle).assertIsDisplayed()
            assertTrue("the list is not at its top", compose.onAllNodesWithText("Group 1").fetchSemanticsNodes().isEmpty())
            assertTrue(model.chat.recent.value.getValue("g1").stale)
            assertTrue("the project stays folded in the encrypted layout", model.chat.listLayout.value.expanded("g1")
                .contains("gw-g1-prof-work-projects-proj-release-closed"))
            compose.onNodeWithTag("chat-tab-chats").performClick()
            waitForText("Plan")
            assertEquals(ChatListTab.Chats, model.chat.listLayout.value.tabFor("g1"))
        }
    }

    @Test
    fun theBotRowIsTheListsFirstItemAndScrollsAwayWithTheChats() = withApp(configure = {
        rows = (1..40).map { row("c$it", "Chat $it", (1000 - it).toULong()) }
        roster = BotRoster(profiles = listOf(PROFILE, WRITER), botModeProtocol = true, installId = "inst-1")
    }) { _, model ->
        waitForText("Chat 1")
        // The roster is read on connect.
        waitForTag("bot-avatar-row")
        // Part of the scrolled content, not a header pinned above it.
        compose.onNode(hasTestTag("bot-avatar-row") and hasAnyAncestor(hasTestTag("recent-sessions-list")))
            .assertIsDisplayed()
        val list = bounds(compose.onNodeWithTag("recent-sessions-list"))
        val row = bounds(compose.onNodeWithTag("bot-avatar-row"))
        assertTrue("the row sits at the list's top", row.top - list.top < 12f * compose.density.density)
        assertTrue("edge to edge", row.left <= list.left + 0.5f && row.right >= list.right - 0.5f)
        assertAbove(row, rowBounds("Chat 1"))
        fun rowShown() = compose.onAllNodesWithTag("bot-avatar-row").fetchSemanticsNodes()
            .any { it.boundsInRoot.bottom > list.top + 0.5f && it.boundsInRoot.height > 0f }

        compose.onNodeWithTag("recent-sessions-list").performScrollToNode(hasText("Chat 40"))
        compose.waitForIdle()
        assertFalse("the bot row scrolled away with the chats", rowShown())
        compose.onNodeWithTag("chat-tabs").assertIsDisplayed()
        compose.waitForModel {
            model.chat.listLayout.value.gateways["g1"]?.anchor?.key?.contains("-row-c") == true
        }

        compose.onNodeWithTag("recent-sessions-list").performScrollToIndex(0)
        compose.waitForIdle()
        assertTrue(rowShown())
        // Back at the top, the anchor is the bot row, which a restore reads as the top.
        compose.waitForModel { model.chat.listLayout.value.gateways["g1"]?.anchor?.key == BOT_ROW_LIST_KEY }
        compose.onNodeWithTag("bot-row-item-g1::writer").assertIsDisplayed()
        // Only on Chats.
        compose.onNodeWithTag("chat-tab-projects").performClick()
        compose.onAllNodesWithTag("bot-avatar-row").assertCountEquals(0)
    }

    @Test
    fun anAnchorOnTheBotRowRestoresTheTop() {
        val keys = listOf(BOT_ROW_LIST_KEY, "gw-g1-row-a", "gw-g1-row-b")
        assertEquals(0 to 30, anchorTarget(keys, BOT_ROW_LIST_KEY, 30))
        assertEquals(0 to 0, anchorTarget(listOf("gw-g1-row-a"), BOT_ROW_LIST_KEY, 30))
        assertEquals(0 to 0, anchorTarget(emptyList(), BOT_ROW_LIST_KEY, 30))
        assertEquals(2 to 5, anchorTarget(keys, "gw-g1-row-b", 5))
        assertNull(anchorTarget(keys, "gw-g1-row-z", 5))
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    fun theTabRowFitsANarrowPhoneAtDoubleTextRightToLeft() {
        var selected by mutableStateOf(ChatListTab.Chats)
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        val density = LocalDensity.current
                        CompositionLocalProvider(
                            LocalDensity provides Density(density.density, 2f),
                            LocalLayoutDirection provides LayoutDirection.Rtl,
                        ) {
                            ChatListNavigationBar(selected, chatsAttentionCount = 120, messagingAttention = true) { selected = it }
                        }
                    }
                }
            })
        }
        val width = 320 * compose.density.density
        val row = bounds(compose.onNodeWithTag("chat-tabs"))
        assertTrue("tab row $row fits the screen", row.left >= -0.5f && row.right <= width + 0.5f)
        val chats = bounds(compose.onNodeWithTag("chat-tab-chats"))
        val projects = bounds(compose.onNodeWithTag("chat-tab-projects"))
        assertTrue("RTL puts Chats on the right", chats.left >= projects.right - 0.5f)
        val labels = listOf("Chats", "Projects", "Telegram")
        for ((tab, label) in tech.route.angelos.android.model.chatListTabs(kanban = false).zip(labels)) {
            val node = compose.onNodeWithTag("chat-tab-${tab.id}").assertIsDisplayed()
            assertTrue(node.fetchSemanticsNode().layoutInfo.height >= 48 * compose.density.density - 0.5f)
            val layouts = mutableListOf<TextLayoutResult>()
            compose.onNodeWithText(label, useUnmergedTree = true).assertIsDisplayed()
                .performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
            assertFalse("the whole $label label fits", layouts.single().hasVisualOverflow)
        }
        compose.onNodeWithTag("chat-tab-telegram-dot", useUnmergedTree = true)
            .assert(hasContentDescription("Unread messaging chats or replies needed"))
        compose.onNodeWithTag("chat-tab-projects").performClick().assertIsSelected()
        compose.onNodeWithTag("chat-tab-chats").assert(hasContentDescription("120 chats need you"))
    }

    @Test
    fun aSavedBotsDestinationOpensAllBotsScreen() = withApp { _, model ->
        fun mount(registry: SaveableStateRegistry) {
            compose.runOnUiThread {
                compose.activity.setContentView(ComposeView(compose.activity).apply {
                    setContent {
                        CompositionLocalProvider(LocalSaveableStateRegistry provides registry) {
                            AngelosTheme { AngelosApp(model) }
                        }
                    }
                })
            }
        }

        val registry = SaveableStateRegistry(null) { true }
        mount(registry)
        waitForTag("chat-tab-chats")
        val saved = compose.runOnIdle { registry.performSave() }
        // rememberSaveable(stateSaver) stores the stack (destination names) inside a MutableState,
        // among the other values saved under the same composition key.
        fun isStack(value: Any?) = (value as? MutableState<*>)?.value == listOf("Chats")
        val stackKey = saved.entries.single { entry -> entry.value.any(::isStack) }.key
        val legacyValues = saved.getValue(stackKey).map { if (isStack(it)) mutableStateOf(arrayListOf("Chats", "Bots")) else it }
        val legacy = SaveableStateRegistry(saved + (stackKey to legacyValues)) { true }
        mount(legacy)

        waitForTag("bots-roster-list")
        compose.onAllNodesWithTag("chat-tab-bots").assertCountEquals(0)
        assertEquals(null, model.chat.selected.value)
    }

    // MARK: - Harness

    private val gatewayConfig = GatewayConfig(
        id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
        operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
        sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
        runsOnThisMac = false,
    )

    // MARK: - Select chats (Archive only)

    private fun str(id: Int, vararg args: Any): String = compose.activity.getString(id, *args)

    private fun selectedCount(count: Int): String =
        compose.activity.resources.getQuantityString(R.plurals.chat_selection_count, count, count)

    /** Select chats from the list's menu, as a person finds it. */
    private fun startSelecting() {
        compose.onNodeWithContentDescription(str(R.string.chat_list_actions)).performClick()
        compose.onNodeWithText(str(R.string.chat_select_chats)).performClick()
        waitForTag("selection-archive")
    }

    @Test
    fun selectChatsTicksRowsWithoutOpeningThemAndArchivesOnlyThoseOnTheirOwnGateway() = withApp(
        configure = { rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u), row("c", "Old idea", 100u)) },
    ) { gateway, model ->
        waitForText("Old idea")
        startSelecting()
        // Selection mode: its title, a way out and Archive, which waits for a chat.
        compose.onNodeWithText(str(R.string.chat_select_chats)).assertIsDisplayed()
        compose.onNodeWithContentDescription(str(R.string.chat_selection_cancel)).assertIsDisplayed()
        compose.onNodeWithTag("selection-archive").assertIsNotEnabled()

        compose.onNodeWithText("Plan").performClick()
        compose.onNodeWithText("Notes").performClick()
        compose.onNodeWithText(selectedCount(2)).assertIsDisplayed()
        // A tick opens nothing and writes nothing.
        assertNull(compose.runOnIdle { model.chat.selected.value })
        assertTrue(gateway.archiveCalls.isEmpty())
        compose.onNodeWithText("Plan").assertIsOn()
        compose.onNodeWithText("Notes").assertIsOn()
        compose.onNodeWithText("Old idea").assertIsOff()

        compose.onNodeWithTag("selection-archive").assertIsEnabled().performClick()
        compose.waitForModel { gateway.archiveCalls.size == 2 }
        assertEquals(listOf("g1/work/a=true", "g1/work/b=true"), gateway.archiveCalls.toList())
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Plan").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithText("Old idea").assertIsDisplayed()
        waitForText("Archived 2 chats.")
        assertEquals("the mode is over", 0, compose.onAllNodesWithTag("selection-archive").fetchSemanticsNodes().size)
        assertNull(compose.runOnIdle { model.chat.chatSelection.value })
    }

    @Test
    fun aChatTheGatewayRefusesStaysTickedWithItsReasonAndArchivesOnRetry() = withApp(
        configure = {
            rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u), row("c", "Old idea", 100u))
            archiveRefused += "b"
        },
    ) { gateway, model ->
        waitForText("Old idea")
        startSelecting()
        compose.onNodeWithText("Plan").performClick()
        compose.onNodeWithText("Notes").performClick()
        compose.onNodeWithTag("selection-archive").performClick()

        // Truthful: one of two went, the other says why and waits to be tried again.
        compose.waitUntil(5_000) {
            compose.onAllNodesWithText("Archived 1 of 2 chats.", substring = true).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Archived 1 of 2 chats.", substring = true).assert(hasText("“Notes”", substring = true))
        compose.onNodeWithText(selectedCount(1)).assertIsDisplayed()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Plan").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithText("Notes").assertIsOn()
        compose.onNodeWithText(str(R.string.chat_selection_row_failed, "archive is not served"), substring = true, useUnmergedTree = true)
            .assertIsDisplayed()
        compose.onNodeWithText("Old idea").assertIsOff()
        compose.onNodeWithTag("selection-archive").assertIsEnabled()

        gateway.archiveRefused.clear()
        compose.onNodeWithTag("selection-archive").performClick()
        compose.waitForModel { gateway.archiveCalls.size == 3 }
        assertEquals(listOf("g1/work/a=true", "g1/work/b=true", "g1/work/b=true"), gateway.archiveCalls.toList())
        waitForText("Archived “Notes”.")
        compose.onNodeWithText("Old idea").assertIsDisplayed()
        assertNull(compose.runOnIdle { model.chat.chatSelection.value })
    }

    @Test
    fun backAndTheCloseButtonLeaveSelectionFirstAndWriteNothing() = withApp(
        configure = { rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u)) },
    ) { gateway, model ->
        waitForText("Notes")
        startSelecting()
        compose.onNodeWithText("Plan").performClick()
        compose.onNodeWithText(selectedCount(1)).assertIsDisplayed()

        // Back leaves the mode, not the list, and does not open or write anything.
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
        assertNull(compose.runOnIdle { model.chat.chatSelection.value })
        assertEquals(0, compose.onAllNodesWithTag("selection-archive").fetchSemanticsNodes().size)
        compose.onNodeWithText("Plan").assertIsDisplayed()
        assertNull(compose.runOnIdle { model.chat.selected.value })

        startSelecting()
        compose.onNodeWithText("Notes").performClick()
        compose.onNodeWithContentDescription(str(R.string.chat_selection_cancel)).performClick()
        compose.waitForIdle()
        assertNull(compose.runOnIdle { model.chat.chatSelection.value })
        assertTrue(gateway.archiveCalls.isEmpty())

        // Opening a chat still works once the mode is over.
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
    }

    @Test
    fun leavingTheChatsTabEndsSelectionAndNothingTickedFollowsToAnotherList() = withApp(
        configure = { rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u)) },
    ) { gateway, model ->
        waitForText("Notes")
        startSelecting()
        compose.onNodeWithText("Plan").performClick()
        compose.onNodeWithTag("chat-tab-projects").performClick()
        compose.waitUntil(5_000) { compose.runOnIdle { model.chat.chatSelection.value } == null }
        compose.onNodeWithTag("chat-tab-chats").performClick()
        waitForText("Plan")
        assertEquals("back on Chats nothing is ticked", 0, compose.onAllNodesWithTag("selection-archive").fetchSemanticsNodes().size)
        assertTrue(gateway.archiveCalls.isEmpty())
    }

    @Test
    fun movePickerSearchesPathsAndMovesToHome() = withApp(
        configure = { rows = listOf(row("a", "Plan", 300u)); withProject = true },
    ) { gateway, _ ->
        waitForText("Plan")
        compose.onNodeWithText("Plan").performTouchInput { longClick() }
        compose.onNodeWithText("Move to project…").performScrollTo().performClick()
        waitForText("Release project")
        compose.onNodeWithText("Cancel").assertIsDisplayed()
        compose.onNodeWithTag("move-search").performTextInput("SRV")
        compose.onNodeWithText("/srv/release").assertIsDisplayed()
        compose.onNodeWithText("No project").performClick()
        compose.waitUntil(5_000) { gateway.moves.isNotEmpty() }
        assertEquals(listOf("g1/work/a=~"), gateway.moves.toList())
    }

    @Test
    fun longPressStillOpensTheRowMenuAndStartsNoSelection() = withApp(
        configure = { rows = listOf(row("a", "Plan", 300u)) },
    ) { _, model ->
        waitForText("Plan")
        compose.onNodeWithText("Plan").performTouchInput { longClick() }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Rename…").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Archive").assertIsDisplayed()
        assertNull(compose.runOnIdle { model.chat.chatSelection.value })
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    fun theSelectionBarFitsANarrowPhoneAtDoubleTextSize() = withApp(
        configure = { rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u)) },
        fontScale = 2f,
    ) { _, _ ->
        waitForText("Notes")
        startSelecting()
        compose.onNodeWithText("Plan").performClick()
        compose.onNodeWithText("Notes").performClick()
        val width = 320 * compose.density.density
        val close = bounds(compose.onNodeWithContentDescription(str(R.string.chat_selection_cancel)))
        val archive = bounds(compose.onNodeWithTag("selection-archive"))
        val title = bounds(compose.onNodeWithText(selectedCount(2)))
        for ((name, box) in mapOf("close" to close, "archive" to archive, "title" to title)) {
            assertTrue("$name $box fits the screen", box.left >= -0.5f && box.right <= width + 0.5f)
        }
        assertTrue("the title $title does not run under Archive $archive", title.right <= archive.left + 0.5f)
        assertTrue("the title $title does not run under the close button $close", title.left >= close.right - 0.5f)
        assertTrue("Archive keeps a finger-wide target", archive.height >= 48 * compose.density.density - 0.5f)
    }

    // MARK: - Tab swipe

    /** A finger across the screen: [from] and [to] are fractions of its width, [drop] one of its height. */
    private fun swipeBody(from: Float, to: Float, drop: Float = 0f, y: Float = 0.5f) = compose.onRoot().performTouchInput {
        swipe(Offset(width * from, height * y), Offset(width * to, height * (y + drop)), durationMillis = 200)
    }

    private fun fingerLeft(y: Float = 0.5f) = swipeBody(0.8f, 0.2f, y = y)

    private fun fingerRight(y: Float = 0.5f) = swipeBody(0.2f, 0.8f, y = y)

    /** [tab] is the one selected: in the tab row and where the model keeps it. */
    private fun assertTab(model: AppModel, tab: ChatListTab) {
        compose.waitForModel { model.chat.listLayout.value.tabFor("g1") == tab }
        compose.onNodeWithTag("chat-tab-${tab.id}").assertIsSelected()
    }

    private val swipeRows: ListGateway.() -> Unit = {
        rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u))
        withProject = true
        messaging = listOf(messaging("t1", "Family", 400u, "telegram"))
    }

    @Test
    fun bottomBarTapsAndSwipesSelectTheSameTab() = withApp(configure = swipeRows) { _, model ->
        waitForText("Notes")
        assertAbove(rowBounds("Notes"), bounds(compose.onNodeWithTag("chat-tabs")))
        compose.onNodeWithTag("chat-settings").assertIsDisplayed()
        compose.onNodeWithTag("chat-tab-projects").performClick()
        assertTab(model, ChatListTab.Projects)
        fingerRight()
        assertTab(model, ChatListTab.Chats)
    }

    @Test
    fun swipeStepsToTheAdjacentTabBothWaysAndDoesNotWrapAtEitherEnd() = withApp(configure = swipeRows) { _, model ->
        waitForText("Notes")
        assertTab(model, ChatListTab.Chats)

        // A thumb's arc is not a vertical gesture: a little drop still counts.
        swipeBody(0.8f, 0.2f, drop = 0.05f)
        assertTab(model, ChatListTab.Projects)
        waitForText("Release project")
        compose.onAllNodesWithText("Notes").assertCountEquals(0)
        fingerLeft()
        assertTab(model, ChatListTab.Telegram)
        waitForText("Family")
        fingerLeft()
        // No Kanban plugin on this gateway. Telegram is last and Bots stays a row.
        assertTab(model, ChatListTab.Telegram)
        compose.onAllNodesWithTag("chat-tab-bots").assertCountEquals(0)
        compose.onAllNodesWithTag("chat-tab-kanban").assertCountEquals(0)
        fingerRight()
        assertTab(model, ChatListTab.Projects)
        fingerRight()
        assertTab(model, ChatListTab.Chats)
        waitForText("Notes")
        // Chats is the first: a further swipe stays too (the swipe after it proves it did not wrap to Telegram).
        fingerRight()
        assertTab(model, ChatListTab.Chats)
        fingerLeft()
        assertTab(model, ChatListTab.Projects)
    }

    @Test
    fun swipeThatStartsOnAChatRowSwitchesTheTabAndOpensNothing() = withApp(configure = swipeRows) { _, model ->
        waitForText("Plan")
        val y = rowBounds("Plan").center.y
        compose.onRoot().performTouchInput { swipe(Offset(width * 0.75f, y), Offset(width * 0.2f, y), durationMillis = 200) }
        assertTab(model, ChatListTab.Projects)
        assertNull(compose.runOnIdle { model.chat.selected.value })
        compose.onAllNodesWithText("Here it is").assertCountEquals(0)
        compose.onNodeWithTag("chat-tabs").assertIsDisplayed()
    }

    @Test
    fun tapsStillSelectATabAndOpenARow() = withApp(configure = swipeRows) { _, model ->
        waitForText("Plan")
        compose.onNodeWithTag("chat-tab-telegram").performClick()
        assertTab(model, ChatListTab.Telegram)
        compose.onNodeWithTag("chat-tab-chats").performClick()
        assertTab(model, ChatListTab.Chats)
        waitForText("Plan")
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        assertEquals("a", compose.runOnIdle { model.chat.selected.value }?.ref?.sessionId)
    }

    @Test
    fun swipeLeavesAMostlyVerticalGestureToTheListAndStaysOnTheTab() = withApp(
        configure = { rows = (1..30).map { row("r$it", "Chat $it", (1_000 - it).toULong()) } },
    ) { _, model ->
        waitForText("Chat 1")
        // Mostly vertical: far more drop than run. The list scrolls under it, the tab stays.
        swipeBody(0.65f, 0.4f, drop = -0.45f, y = 0.8f)
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Chat 1").fetchSemanticsNodes().isEmpty() }
        assertTab(model, ChatListTab.Chats)
        // So does a slanted one, past a thumb's arc.
        swipeBody(0.8f, 0.4f, drop = 0.25f, y = 0.4f)
        assertTab(model, ChatListTab.Chats)
        // Where nothing under the finger scrolls (the tab row), the slant alone decides: far down
        // and a little across is not a swipe, nor is straight across and then far down.
        val tabs = bounds(compose.onNodeWithTag("chat-tabs")).center
        compose.onRoot().performTouchInput { swipe(tabs, Offset(tabs.x - 100f, tabs.y + 300f), durationMillis = 200) }
        compose.onRoot().performTouchInput {
            down(tabs)
            moveTo(Offset(tabs.x - 100f, tabs.y))
            moveTo(Offset(tabs.x - 100f, tabs.y + 400f))
            up()
        }
        compose.waitForIdle()
        assertTab(model, ChatListTab.Chats)
        // The same finger straight across still moves the tab: nothing is left stuck.
        fingerLeft()
        assertTab(model, ChatListTab.Projects)
    }

    @Test
    fun swipeIsOffWhileChoosingChatsToArchive() = withApp(configure = swipeRows) { _, model ->
        waitForText("Notes")
        startSelecting()
        compose.onNodeWithText("Plan").performClick()
        compose.onNodeWithText(selectedCount(1)).assertIsDisplayed()

        fingerLeft()
        fingerRight()
        compose.waitForIdle()
        assertTab(model, ChatListTab.Chats)
        assertEquals("the tick stays", 1, compose.runOnIdle { model.chat.chatSelection.value }?.count)
        compose.onNodeWithTag("selection-archive").assertIsEnabled()

        // Once the mode is over the swipe is back.
        compose.onNodeWithContentDescription(str(R.string.chat_selection_cancel)).performClick()
        compose.waitUntil(5_000) { compose.runOnIdle { model.chat.chatSelection.value } == null }
        fingerLeft()
        assertTab(model, ChatListTab.Projects)
    }

    @Test
    fun swipeIsOffWhileSearching() = withApp(configure = swipeRows) { _, model ->
        waitForText("Notes")
        compose.onNodeWithContentDescription(str(R.string.chat_search_sessions)).performClick()
        waitForTag("search-sessions-field")

        fingerLeft()
        fingerRight()
        compose.waitForIdle()
        assertTab(model, ChatListTab.Chats)
        compose.onNodeWithTag("search-sessions-field").assertIsDisplayed()

        compose.onNodeWithContentDescription(str(R.string.chat_close_search)).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("search-sessions-field").fetchSemanticsNodes().isEmpty() }
        fingerLeft()
        assertTab(model, ChatListTab.Projects)
    }

    @Test
    fun swipeThatBeginsInASystemBackGestureEdgeIsLeftToTheSystem() = withApp(configure = swipeRows) { _, model ->
        waitForText("Notes")
        // Reserve ten percent of the screen at each edge, independent of display density.
        val edge = (compose.onRoot().fetchSemanticsNode().boundsInRoot.width * 0.1f).toInt()
        compose.runOnUiThread {
            val content = compose.activity.findViewById<ViewGroup>(android.R.id.content).getChildAt(0)
            ViewCompat.dispatchApplyWindowInsets(
                content,
                WindowInsetsCompat.Builder()
                    .setInsets(WindowInsetsCompat.Type.systemGestures(), Insets.of(edge, 0, edge, 0))
                    .build(),
            )
        }
        compose.waitForIdle()

        // Next tab, begun at the right edge: the system's. Begun inside the edge, the app's.
        swipeBody(0.95f, 0.3f)
        compose.waitForIdle()
        assertTab(model, ChatListTab.Chats)
        fingerLeft()
        assertTab(model, ChatListTab.Projects)
        // The same at the left edge, going back.
        swipeBody(0.05f, 0.7f)
        compose.waitForIdle()
        assertTab(model, ChatListTab.Projects)
        fingerRight()
        assertTab(model, ChatListTab.Chats)
    }

    @Test
    fun swipeFollowsTheLayoutDirection() = withApp(configure = swipeRows) { _, model ->
        waitForText("Notes")
        compose.runOnUiThread { model.i18n.selectAppLocale("ar") }
        compose.waitForIdle()
        assertTrue(model.i18n.state.value.isRTL)
        // Mirrored: Chats at the right, so the next tab is where a finger going right is heading.
        assertTrue(bounds(compose.onNodeWithTag("chat-tab-chats")).left > bounds(compose.onNodeWithTag("chat-tab-projects")).left)

        fingerRight()
        assertTab(model, ChatListTab.Projects)
        fingerRight()
        assertTab(model, ChatListTab.Telegram)
        fingerLeft()
        assertTab(model, ChatListTab.Projects)
        fingerLeft()
        assertTab(model, ChatListTab.Chats)
        // The first tab is at the right now: going further that way stays.
        fingerLeft()
        assertTab(model, ChatListTab.Chats)
        fingerRight()
        assertTab(model, ChatListTab.Projects)
    }

    /** A finger dragged left, far enough to swipe, from the middle of [node]. */
    private fun dragLeftFrom(node: SemanticsNodeInteraction) {
        val start = bounds(node).center
        compose.onRoot().performTouchInput { swipe(start, Offset(start.x - 120f, start.y), durationMillis = 200) }
    }

    @Test
    fun swipeOnTheGatewaySwitchLeavesTheTabAlone() = withApp(configure = twoGateways, secondGateway = true) { _, model ->
        waitForText("Home plan")
        // Gateway selection moved to the toolbar, outside the swipe area.
        dragLeftFrom(compose.onNodeWithTag("gateway-switch"))
        compose.waitForIdle()
        assertTab(model, ChatListTab.Chats)
        compose.onNodeWithTag("gateway-switch").assertIsDisplayed()
        // Below the toolbar the same swipe is the list's.
        fingerLeft(y = 0.6f)
        assertTab(model, ChatListTab.Projects)
    }

    @Test
    fun swipeOnTheProfileChipsLeavesTheTabToTheChipRowAndTheChipsStillTap() = withApp(
        configure = { swipeRows(); secondProfile = true },
    ) { _, model ->
        waitForText("Plan")
        val all = str(R.string.chat_all_profiles)
        waitForText(all)
        // The chip is the first "side" on screen: the list's own header for that profile is the second.
        val sideChip = compose.onAllNodesWithText("side")[0]
        dragLeftFrom(sideChip)
        compose.waitForIdle()
        assertTab(model, ChatListTab.Chats)
        compose.onNodeWithText("Plan").assertIsDisplayed()

        // A tap on a chip is still a tap: the list narrows to that profile and back.
        sideChip.performClick()
        waitForGone("Plan")
        compose.onNodeWithText(all).performClick()
        waitForText("Plan")
        // Below the chips the swipe is the list's.
        fingerLeft(y = 0.6f)
        assertTab(model, ChatListTab.Projects)
    }

    @Test
    fun shortAndMultiTouchDragsDoNotChangeTabs() = withApp(configure = swipeRows) { _, model ->
        waitForText("Plan")
        swipeBody(0.6f, 0.5f)
        assertTab(model, ChatListTab.Chats)
        compose.onRoot().performTouchInput {
            down(0, center)
            down(1, center + Offset(0f, 30f))
            moveTo(0, Offset(width * 0.1f, center.y))
            up(1)
            up(0)
        }
        assertTab(model, ChatListTab.Chats)
    }

    private fun withApp(
        configure: ListGateway.() -> Unit = {},
        secondGateway: Boolean = false,
        fontScale: Float = 1f,
        officeName: String = "Office",
        block: (ListGateway, AppModel) -> Unit,
    ) = withApp(restoring = false, configure = configure, secondGateway = secondGateway, fontScale = fontScale, officeName = officeName) { gateway, model, _ -> block(gateway, model) }

    /** The app over [store]; a second call is a cold start. [restoring] sets it up to emulate a recreate. */
    private fun withApp(
        restoring: Boolean,
        configure: ListGateway.() -> Unit,
        secondGateway: Boolean = false,
        fontScale: Float = 1f,
        officeName: String = "Office",
        block: (ListGateway, AppModel, StateRestorationTester?) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            if (manager.listGateways().none { it.id == "g1" }) manager.addGateway(gatewayConfig)
            if (secondGateway && manager.listGateways().none { it.id == "g2" }) {
                manager.addGateway(gatewayConfig.copy(id = "g2", name = officeName, isActive = false, endpoint = "ws://127.0.0.1:2/api/ws"))
            }
            HermesClient(manager).use { core ->
                val gateway = ListGateway(core).apply(configure)
                val model = AppModel(
                    manager, gateway, hostResolver = { emptyArray() },
                    chatCacheStore = store, chatCacheLimits = ChatCacheLimits(writeDelayMs = 0),
                )
                try {
                    val restoration = if (restoring) StateRestorationTester(compose) else null
                    if (restoration != null) {
                        compose.runOnUiThread {
                            compose.activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
                        }
                        restoration.setContent { AngelosTheme { AngelosApp(model) } }
                    } else {
                        compose.runOnUiThread {
                            compose.activity.setContentView(ComposeView(compose.activity).apply {
                                setContent {
                                    AngelosTheme {
                                        val density = LocalDensity.current
                                        CompositionLocalProvider(LocalDensity provides Density(density.density, fontScale)) {
                                            AngelosApp(model)
                                        }
                                    }
                                }
                            })
                        }
                    }
                    block(gateway, model, restoration)
                } finally {
                    gateway.sidebarGate?.complete(Unit)
                    gateway.projectsGate?.complete(Unit)
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private fun waitForText(text: String) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitForTag(tag: String, unmerged: Boolean = false) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithTag(tag, useUnmergedTree = unmerged).fetchSemanticsNodes().isNotEmpty()
    }

    private fun bounds(node: SemanticsNodeInteraction): Rect = node.assertIsDisplayed().fetchSemanticsNode().boundsInRoot

    private fun rowBounds(title: String): Rect = bounds(compose.onNode(hasTestTag("chat-row-title") and hasText(title), useUnmergedTree = true))

    private fun assertAbove(upper: Rect, lower: Rect) = assertTrue("$upper must be above $lower", upper.bottom <= lower.top + 0.5f)

    private fun row(id: String, title: String, updated: ULong, unread: Boolean = false, running: Boolean = false) =
        SessionSummary(id, "work", title, updated, 100u, 2u, running, null, null, "gui", unread = unread)

    private fun messaging(id: String, title: String, updated: ULong, source: String, unread: Boolean = false) =
        SessionSummary(id, "work", title, updated, 100u, 2u, false, null, null, source, unread = unread)

    /** A software AES key: what AndroidKeyStore holds on a device. One for the test, so a cold start opens what the first run sealed. */
    private class SoftwareKeys : CacheKeys {
        private var key: SecretKey? = null
        override fun existing(): SecretKey? = key
        override fun getOrCreate(): SecretKey =
            key ?: KeyGenerator.getInstance("AES").apply { init(256) }.generateKey().also { key = it }
        override fun delete() {
            key = null
        }
    }

    inner class ListGateway(private val core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val markedRead = CopyOnWriteArrayList<String>()
        @Volatile var sidebarGate: CompletableDeferred<Unit>? = null
        @Volatile var rows: List<SessionSummary> = emptyList()
        @Volatile var messaging: List<SessionSummary> = emptyList()

        /** The bot roster served; `null`: the core's own answer, as before. */
        @Volatile var roster: BotRoster? = null

        override suspend fun botRoster(gatewayId: String): BotRoster = roster ?: core.botRoster(gatewayId)
        var withProject = false
        var projectsGate: CompletableDeferred<Unit>? = null

        /** The release project's chats in the tree. */
        var projectIds = listOf("a")

        /** The release project's own chats, newest first (`projectSessions`); `null`: a gateway that cannot page them. */
        @Volatile var projectChats: List<SessionSummary>? = null

        /** The page a read without a limit gets (the core's default). */
        @Volatile var projectPageSize = 25

        /** Each `projectSessions` read as `project cursor limit`. */
        val projectReads = CopyOnWriteArrayList<String>()
        val resumed = CopyOnWriteArrayList<String>()

        override suspend fun projectSessions(
            gatewayId: String,
            profile: String?,
            projectId: String,
            cursor: String?,
            limit: UInt?,
        ): ProjectSessionsRead {
            projectReads += "$projectId ${cursor ?: "-"} ${limit ?: "-"}"
            val rows = projectChats?.takeIf { projectId == "release" } ?: return ProjectSessionsRead.Unsupported
            val from = if (cursor == null) 0 else cursor.toIntOrNull() ?: return ProjectSessionsRead.CursorRefused
            val page = rows.drop(from).take(limit?.toInt() ?: projectPageSize)
            val next = from + page.size
            return ProjectSessionsRead.Page(ProjectSessionsPage(page, next.takeIf { it < rows.size }?.toString(), next < rows.size))
        }

        override suspend fun listProjects(gatewayId: String, profile: String?): List<ProjectInfo> {
            projectsGate?.await()
            return if (withProject) listOf(
                ProjectInfo("release", "Release project", "/srv/release", false, listOf("/srv/release")),
                ProjectInfo("previous", "Previous release", null, true, emptyList()),
            ) else emptyList()
        }

        override suspend fun projectTree(gatewayId: String, profile: String?): ProjectTree =
            ProjectTree(
                if (withProject) listOf(
                    ProjectNode("release", "Release project", "/srv/release", null, null, false, false, projectIds.size.toUInt(), 300u, projectIds),
                ) else emptyList(),
                activeId = null,
            )

        override suspend fun cronJobs(gatewayId: String, profile: String) =
            emptyList<tech.route.angelos.android.core.CronJob>()

        @Volatile var topicNamesStored: List<TopicName> = emptyList()
        @Volatile var topicFailure: Exception? = null
        val topicCalls = CopyOnWriteArrayList<String>()

        override suspend fun topicNames(gatewayId: String, profile: String?): List<TopicName> = topicNamesStored

        override suspend fun setTopicName(
            gatewayId: String,
            profile: String?,
            chatId: String,
            threadId: String,
            name: String,
        ): List<TopicName> {
            topicCalls += "$gatewayId ${profile ?: "-"} $chatId $threadId [$name]"
            topicFailure?.let { throw it }
            val kept = topicNamesStored.filterNot { it.chatId == chatId && it.threadId == threadId }
            topicNamesStored = if (name.isBlank()) kept else kept + TopicName(chatId, threadId, name.trim())
            return topicNamesStored
        }

        private val history = listOf(
            TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
            TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
        )

        fun emit(sessionId: String, event: SessionEvent) = listener.onSessionEvent("g1", sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(PROFILE)

        /** What the second gateway ("Office", `g2`) lists. */
        @Volatile var officeRows: List<SessionSummary> = emptyList()

        @Volatile var secondProfile = false

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            sidebarGate?.await()
            return if (gatewayId == "g2") listOf(ProfileSessions(PROFILE, officeRows, null, emptyList()))
            else listOf(ProfileSessions(PROFILE, rows, null, messaging)) +
                listOfNotNull(ProfileSessions(SIDE_PROFILE, emptyList(), null, emptyList()).takeIf { secondProfile })
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            resumed += sessionId
            return SessionSnapshot(
                sessionId, sessionId, "work", false, 1, 1, history.size.toUInt(), history, emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, false, null, null, null, null),
            )
        }

        val moves = CopyOnWriteArrayList<String>()
        override suspend fun moveSessionToFolder(gatewayId: String, sessionId: String, profile: String?, cwd: String): String {
            moves += "$gatewayId/$profile/$sessionId=$cwd"
            return cwd
        }

        val createdOn = CopyOnWriteArrayList<String>()
        val createdProfiles = CopyOnWriteArrayList<String>()

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot {
            createdOn += gatewayId
            createdProfiles += profile.orEmpty()
            return resumeSession(gatewayId, "new-session", profile, includeMessages = false).copy(messageCount = 0u, messages = emptyList())
        }

        /** Each archive request as `gateway/profile/session=bool`, the refused ones included. */
        val archiveCalls = CopyOnWriteArrayList<String>()

        /** Sessions whose archive the gateway refuses. */
        val archiveRefused: MutableSet<String> = java.util.concurrent.ConcurrentHashMap.newKeySet()

        override suspend fun setSessionArchived(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            archived: Boolean,
        ): SessionEditOutcome {
            archiveCalls += "$gatewayId/${profile ?: "-"}/$sessionId=$archived"
            if (sessionId in archiveRefused) throw HermesException.Unavailable("archive is not served")
            rows = rows.filterNot { it.sessionId == sessionId }
            return SessionEditOutcome(sessionId, 1, null, archived, emptyList(), false)
        }

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome {
            if (!unread) markedRead += sessionId
            rows = rows.map { if (it.sessionId == sessionId) it.copy(unread = unread) else it }
            messaging = messaging.map { if (it.sessionId == sessionId) it.copy(unread = unread) else it }
            return SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)
        }
    }

    private companion object {
        val SIDE_PROFILE = ProfileSummary("side", null, false, null, null)
        val PROFILE = ProfileSummary("work", null, true, null, null)
        val WRITER = ProfileSummary("writer", null, false, null, null)
    }
}
