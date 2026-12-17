package tech.route.angelos.android.ui

import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeLeft
import androidx.compose.ui.test.swipeRight
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.KanbanAuxOutcome
import tech.route.angelos.android.core.KanbanBoard
import tech.route.angelos.android.core.KanbanBoardInfo
import tech.route.angelos.android.core.KanbanCard
import tech.route.angelos.android.core.KanbanColumn
import tech.route.angelos.android.core.KanbanComment
import tech.route.angelos.android.core.KanbanCreateTask
import tech.route.angelos.android.core.KanbanCreatedTask
import tech.route.angelos.android.core.KanbanDispatchOutcome
import tech.route.angelos.android.core.KanbanLinkedTask
import tech.route.angelos.android.core.KanbanNeed
import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.core.KanbanNeedsScan
import tech.route.angelos.android.core.KanbanProgress
import tech.route.angelos.android.core.KanbanReplyOutcome
import tech.route.angelos.android.core.KanbanRun
import tech.route.angelos.android.core.KanbanTask
import tech.route.angelos.android.core.KanbanTaskDetail
import tech.route.angelos.android.platform.AndroidNotificationDeliverer
import tech.route.angelos.android.model.KanbanTaskTarget
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatListTab
import tech.route.angelos.android.model.KANBAN_COLUMNS
import java.util.concurrent.CopyOnWriteArrayList
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Kanban K1 in the chat list: the tab only with the plugin, the columns and their counts, lanes, a task's detail. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class KanbanUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun theKanbanTabIsHiddenWithoutThePlugin() = withApp(configure = { plugin = false }) { gateway, _ ->
        waitForTag("chat-tab-chats")
        waitFor { gateway.calls("kanbanBoards").isNotEmpty() }
        compose.waitForIdle()
        compose.onAllNodesWithTag("chat-tab-kanban").assertCountIs(0)
        compose.onAllNodesWithTag("chat-tab-bots").assertCountIs(0)
        compose.onNodeWithTag("chat-tab-telegram").assertIsDisplayed()
    }

    @Test
    fun theKanbanTabIsHiddenWithoutRestAccess() = withApp(configure = { rest = false }) { gateway, model ->
        waitForTag("chat-tab-chats")
        waitFor { model.kanban.state("g1").availability == tech.route.angelos.android.model.KanbanAvailability.NoRest }
        compose.onAllNodesWithTag("chat-tab-kanban").assertCountIs(0)
        assertTrue("the plugin is not asked for without REST", gateway.calls.isEmpty())
    }

    /** Five tabs on the narrowest phone: each label stays whole inside the screen. */
    @Test
    @Config(qualifiers = "w320dp-h640dp")
    fun theFiveTabsFitAt320Dp() = withApp { _, _ ->
        waitForTag("chat-tab-kanban")
        val width = 320 * compose.density.density
        for (tab in tech.route.angelos.android.model.chatListTabs(kanban = true)) {
            val bounds = bounds("chat-tab-${tab.id}")
            assertTrue("${tab.id} $bounds", bounds.left >= -0.5f && bounds.right <= width + 0.5f)
        }
        compose.onNodeWithTag("chat-tab-kanban").performClick()
        waitForTag("kanban-pane")
        compose.onNodeWithTag("chat-tab-kanban").assertIsSelected()
    }

    @Test
    fun swipesBetweenTelegramAndAvailableKanbanWithoutWrapping() = withApp { _, _ ->
        waitForTag("chat-tab-kanban")
        compose.onNodeWithTag("chat-tab-telegram").performClick()
        val tabs = compose.onNodeWithTag("chat-tabs")
        tabs.performTouchInput { swipeLeft(startX = width * 0.8f, endX = width * 0.2f) }
        waitForTag("kanban-pane")
        tabs.performTouchInput { swipeLeft(startX = width * 0.8f, endX = width * 0.2f) }
        compose.onNodeWithTag("chat-tab-kanban").assertIsSelected()
        tabs.performTouchInput { swipeRight(startX = width * 0.2f, endX = width * 0.8f) }
        compose.onNodeWithTag("chat-tab-telegram").assertIsSelected()
    }

    @Test
    fun theBoardShowsTheEightColumnsWithTheirCounts() = withApp { gateway, _ ->
        openKanban()
        val counts = mapOf(
            "triage" to 1, "todo" to 2, "scheduled" to 0, "ready" to 0,
            "running" to 4, "blocked" to 1, "review" to 0, "done" to 1,
        )
        val labels = listOf(
            R.string.kanban_column_triage, R.string.kanban_column_todo, R.string.kanban_column_scheduled,
            R.string.kanban_column_ready, R.string.kanban_column_running, R.string.kanban_column_blocked,
            R.string.kanban_column_review, R.string.kanban_column_done,
        ).map { str(it) }
        for ((index, key) in KANBAN_COLUMNS.withIndex()) {
            val description = str(R.string.kanban_column_description, labels[index], counts.getValue(key))
            compose.onNode(hasTestTag("kanban-column-$key") and hasContentDescription(description)).assertExists()
        }
        // In progress has cards, so the board opens on it.
        compose.onNodeWithTag("kanban-column-running").assertIsSelected()
        assertTrue(gateway.calls("kanbanBoard").isNotEmpty())

        compose.onNodeWithTag("kanban-column-todo").performScrollTo().performClick()
        waitForTag("kanban-card-t_todo")
        compose.onNodeWithTag("kanban-column-todo").assertIsSelected()
        compose.onAllNodesWithTag("kanban-card-t_build").assertCountIs(0)
        val docs = compose.onNodeWithTag("kanban-card-t_todo")
        docs.assertIsDisplayed()
        compose.onNode(hasTestTag("kanban-card-priority") and hasContentDescription(str(R.string.kanban_priority_description, 2)), useUnmergedTree = true)
            .assertExists()
        compose.onNodeWithText(str(R.string.kanban_comments, 3), useUnmergedTree = true).assertExists()
        compose.onNodeWithText("Wrote the outline and the first two chapters.", useUnmergedTree = true).assertExists()

        compose.onNodeWithTag("kanban-column-ready").performScrollTo().performClick()
        waitForText(str(R.string.kanban_empty_column))
    }

    @Test
    fun aSecondBoardIsChosenFromTheSwitcher() = withApp { gateway, model ->
        openKanban()
        compose.onAllNodesWithTag("kanban-board-switcher").assertCountIs(0)
        gateway.boards = gateway.boards + KanbanBoardInfo("research", "Research lab", null, false, false, 1u, counts = null)
        compose.onNodeWithTag("kanban-refresh-button").performClick()
        waitForTag("kanban-board-switcher")
        compose.onNodeWithText(str(R.string.kanban_board_switcher, "Default")).assertExists()
        compose.onNodeWithTag("kanban-board-switcher").performClick()
        compose.onNodeWithTag("kanban-board-research").performClick()
        waitFor { gateway.calls("kanbanBoard").lastOrNull() == "kanbanBoard g1 research" }
        waitForText(str(R.string.kanban_board_switcher, "Research lab"))
        // The current board resolves its concrete slug while still following the gateway's current board.
        compose.onNodeWithTag("kanban-board-switcher").performClick()
        compose.onNodeWithTag("kanban-board-default").performClick()
        waitFor { gateway.calls("kanbanBoard").lastOrNull() == "kanbanBoard g1 default" && model.kanban.state("g1").selectedBoard == null }
    }

    @Test
    fun inProgressShowsLanesByProfileWithRunningTimers() = withApp { _, _ ->
        openKanban()
        waitForTag("kanban-lane-coder", unmerged = true)
        val coder = bounds("kanban-lane-coder")
        val reviewer = bounds("kanban-lane-reviewer")
        val unassigned = bounds("kanban-lane-unassigned")
        assertTrue("lanes follow the board's profiles", coder.bottom <= reviewer.top)
        assertTrue("unassigned cards come last", reviewer.bottom <= unassigned.top)
        // The coder's two cards sit under the coder's lane, above the reviewer's.
        assertTrue(bounds("kanban-card-t_build").top >= coder.bottom)
        assertTrue(bounds("kanban-card-t_tests").bottom <= reviewer.top)
        compose.onNode(hasTestTag("kanban-lane-coder") and hasContentDescription(str(R.string.kanban_lane_description, "coder", 2)), useUnmergedTree = true)
            .assertExists()
        // A running card's timer ticks from its current run, by the gateway's clock.
        compose.onAllNodesWithTag("kanban-card-timer", useUnmergedTree = true).fetchSemanticsNodes().let { timers ->
            assertEquals("one timer per running card with a start", 2, timers.size)
        }
        compose.onNode(hasTestTag("kanban-card-progress") and hasContentDescription(str(R.string.kanban_progress_description, 1, 2)), useUnmergedTree = true)
            .assertExists()
    }

    @Test
    fun aCardOpensItsTaskDetailAndItsLinkedTasks() = withApp { gateway, model ->
        openKanban()
        waitForTag("kanban-card-t_build")
        compose.onNodeWithTag("kanban-card-t_build").performClick()
        waitForTag("kanban-task-assignee", unmerged = true)
        assertEquals(listOf("kanbanTask g1 t_build default"), gateway.calls("kanbanTask"))
        compose.onNodeWithTag("destination-title").assertExists()
        compose.onNode(hasTestTag("destination-title") and hasText("Build the feature")).assertExists()
        compose.onNodeWithText("${str(R.string.kanban_task_status)}: ${str(R.string.kanban_column_running)}").assertExists()
        compose.onNodeWithText("${str(R.string.kanban_task_assignee)}: coder").assertExists()
        compose.onNodeWithText("${str(R.string.kanban_task_tenant)}: acme").assertExists()
        // The body is Markdown: the heading is shown without its marks.
        compose.onNodeWithText("Goal", useUnmergedTree = true).assertExists()
        scrollTo(hasTestTag("kanban-linked-t_plan"))
        scrollTo(hasText("Please hurry."))
        // Run History: the worker and how the run ended, how long it took, its handoff.
        scrollTo(hasTestTag("kanban-run-1"))
        compose.onNodeWithText("coder · crashed", useUnmergedTree = true).assertExists()
        compose.onNodeWithText(str(R.string.kanban_run_took, "1:00"), substring = true, useUnmergedTree = true).assertExists()
        compose.onNodeWithText("Handoff notes", useUnmergedTree = true).assertExists()
        scrollTo(hasTestTag("kanban-run-2"))
        compose.onNodeWithText("coder · ${str(R.string.kanban_run_running)}", useUnmergedTree = true).assertExists()

        // A child opens in its turn; Back returns to the task it was opened from, then to the board.
        scrollTo(hasTestTag("kanban-linked-t_todo"))
        compose.onNodeWithTag("kanban-linked-t_todo").performClick()
        waitFor { gateway.calls("kanbanTask").size == 2 }
        waitForNode(hasTestTag("destination-title") and hasText("Write the docs"))
        compose.onNodeWithText("${str(R.string.kanban_task_assignee)}: writer").assertExists()
        compose.onNodeWithTag("kanban-task-back").performClick()
        waitForNode(hasTestTag("destination-title") and hasText("Build the feature"))
        assertEquals(listOf("t_build"), compose.runOnIdle { model.kanban.task.value?.stack })
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        waitForTag("kanban-pane")
        compose.onAllNodesWithTag("kanban-task").assertCountIs(0)
    }

    @Test
    fun newTaskFormValidatesTitleDefaultsTriageFromTriageColumnShowsWarningAndNudgeWorks() = withApp { gateway, _ ->
        gateway.createWarning = "No dispatcher running."
        gateway.dispatchOutcome = KanbanDispatchOutcome(2u, 0u, 0u, false)
        openKanban()

        // Opened from In progress -> Start in triage defaults OFF; blank title disables Create.
        compose.onNodeWithTag("kanban-new-task-button").performClick()
        waitForTag("kanban-new-task-dialog")
        compose.onNodeWithTag("kanban-new-triage").assertIsOff()
        compose.onNodeWithTag("kanban-new-submit").assertIsNotEnabled()
        compose.onNodeWithTag("kanban-new-cancel").performClick()
        waitForTag("kanban-pane")
        compose.onAllNodesWithTag("kanban-new-task-dialog").assertCountIs(0)

        // Opened from Triage -> Start in triage defaults ON.
        compose.onNodeWithTag("kanban-column-triage").performScrollTo().performClick()
        compose.onNodeWithTag("kanban-new-task-button").performClick()
        waitForTag("kanban-new-task-dialog")
        compose.onNodeWithTag("kanban-new-triage").assertIsOn()
        compose.onNodeWithTag("kanban-new-title").performTextInput("Draft K2 spec")
        compose.onNodeWithTag("kanban-new-priority-inc").performClick()
        compose.onNodeWithTag("kanban-new-submit").assertIsEnabled().performClick()
        waitFor { gateway.createdRequests.isNotEmpty() }
        assertEquals("default", gateway.createdRequests.first().first)
        assertEquals("Draft K2 spec", gateway.createdRequests.first().second.title)
        assertEquals(1L, gateway.createdRequests.first().second.priority)
        assertTrue(gateway.createdRequests.first().second.triage)
        waitForText("No dispatcher running.")

        // Nudge dispatcher from board menu acknowledges result.
        compose.onNodeWithTag("kanban-board-actions").performClick()
        compose.onNodeWithTag("kanban-nudge-button").performClick()
        waitFor { gateway.calls("kanbanDispatch").isNotEmpty() }
        assertEquals(listOf("kanbanDispatch g1 default"), gateway.calls("kanbanDispatch"))
        waitForText(str(R.string.kanban_dispatch_started, 2))
    }

    @Test
    fun taskDetailActionsCoverUnblockCommentSpecifyDecomposeRunningConfirmationsAndDelete() = withApp { gateway, _ ->
        openKanban()

        // 1. Blocked task: primary Unblock + comment composer.
        compose.onNodeWithTag("kanban-column-blocked").performScrollTo().performClick()
        waitForTag("kanban-card-t_key")
        compose.onNodeWithTag("kanban-card-t_key").performClick()
        waitForTag("kanban-primary-action")
        compose.onNodeWithTag("kanban-primary-action").assertIsDisplayed().performClick()
        waitFor { gateway.calls("kanbanUnblockTask").isNotEmpty() }
        assertEquals(listOf("kanbanUnblockTask g1 t_key default"), gateway.calls("kanbanUnblockTask"))

        scrollTo(hasTestTag("kanban-comment-input"))
        compose.onNodeWithTag("kanban-comment-send").assertIsNotEnabled()
        compose.onNodeWithTag("kanban-comment-input").performTextInput("Unblocked with key")
        compose.onNodeWithTag("kanban-comment-send").assertIsEnabled().performClick()
        waitFor { gateway.calls("kanbanAddComment").isNotEmpty() }
        waitForText("Unblocked with key")
        compose.onNodeWithTag("kanban-task-back").performClick()
        waitForTag("kanban-pane")

        // 2. Triage task: Specify refusal shows inline server reason; overflow offers Decompose.
        gateway.specifyOutcome = KanbanAuxOutcome(false, "t_triage", "aux model unconfigured", null, false, emptyList())
        compose.onNodeWithTag("kanban-column-triage").performScrollTo().performClick()
        waitForTag("kanban-card-t_triage")
        compose.onNodeWithTag("kanban-card-t_triage").performClick()
        waitForTag("kanban-primary-action")
        compose.onNodeWithTag("kanban-primary-action").performClick()
        waitForText("aux model unconfigured")
        compose.onNodeWithTag("kanban-task-more").performClick()
        compose.onNodeWithTag("kanban-action-decompose").performClick()
        waitFor { gateway.calls("kanbanDecomposeTask").isNotEmpty() }
        compose.onNodeWithTag("kanban-task-back").performClick()
        waitForTag("kanban-pane")

        // 3. Running task: Delete disabled ("Stop worker first"), Reassign confirms stopping worker, Stop confirms reclaim.
        compose.onNodeWithTag("kanban-column-running").performScrollTo().performClick()
        waitForTag("kanban-card-t_build")
        compose.onNodeWithTag("kanban-card-t_build").performClick()
        waitForTag("kanban-task-more")
        compose.onNodeWithTag("kanban-task-more").performClick()
        compose.onNodeWithTag("kanban-action-delete").assertIsNotEnabled()
        compose.onNodeWithText(str(R.string.kanban_delete_stop_first), useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("kanban-action-reassign").performClick()
        waitForTag("kanban-reassign-dialog")
        compose.focusWindowOf(compose.onNodeWithTag("kanban-reassign-dialog"))
        compose.onNodeWithTag("kanban-assignee-reviewer").performClick()
        waitForTag("kanban-confirm-reassign-running")
        compose.focusWindowOf(compose.onNodeWithTag("kanban-confirm-reassign-running"))
        compose.onNodeWithTag("kanban-confirm-ok").performClick()
        waitFor { gateway.calls("kanbanReassignTask").isNotEmpty() }
        assertEquals(listOf("kanbanReassignTask g1 t_build default reviewer true"), gateway.calls("kanbanReassignTask"))
        compose.onNodeWithTag("kanban-task-back").performClick()
        waitForTag("kanban-pane")

        // 4. Running task Stop worker confirmation dialog.
        waitForTag("kanban-card-t_review")
        compose.onNodeWithTag("kanban-card-t_review").performClick()
        waitForTag("kanban-primary-action")
        compose.onNodeWithTag("kanban-primary-action").performClick()
        waitForTag("kanban-confirm-stop")
        compose.focusWindowOf(compose.onNodeWithTag("kanban-confirm-stop"))
        compose.onNodeWithTag("kanban-confirm-cancel").performClick()
        assertTrue(gateway.calls("kanbanReclaimTask").isEmpty())
        compose.onNodeWithTag("kanban-primary-action").performClick()
        waitForTag("kanban-confirm-stop")
        compose.focusWindowOf(compose.onNodeWithTag("kanban-confirm-stop"))
        compose.onNodeWithTag("kanban-confirm-ok").performClick()
        waitFor { gateway.calls("kanbanReclaimTask").isNotEmpty() }
        compose.onNodeWithTag("kanban-task-back").performClick()
        waitForTag("kanban-pane")

        // 5. Non-running task: Delete confirms and closes detail back to board.
        compose.onNodeWithTag("kanban-column-todo").performScrollTo().performClick()
        waitForTag("kanban-card-t_todo")
        compose.onNodeWithTag("kanban-card-t_todo").performClick()
        waitForTag("kanban-task-more")
        compose.onNodeWithTag("kanban-task-more").performClick()
        compose.onNodeWithTag("kanban-action-delete").assertIsEnabled().performClick()
        waitForTag("kanban-confirm-delete")
        compose.focusWindowOf(compose.onNodeWithTag("kanban-confirm-delete"))
        compose.onNodeWithText(str(R.string.kanban_confirm_delete_body)).assertExists()
        compose.onNodeWithTag("kanban-confirm-ok").performClick()
        waitFor { gateway.calls("kanbanDeleteTask").isNotEmpty() }
        waitForTag("kanban-pane")
        compose.onAllNodesWithTag("kanban-task").assertCountIs(0)
    }

    @Test
    fun commentErrorStaysVisibleWhenScrolledToComposer() = withApp { gateway, _ ->
        openKanban()
        waitForTag("kanban-card-t_build")
        compose.onNodeWithTag("kanban-card-t_build").performClick()
        waitForTag("kanban-task-assignee", unmerged = true)
        scrollTo(hasTestTag("kanban-comment-input"))
        gateway.writeFailure = HermesException.Rpc(400L, "comment rejected")
        compose.onNodeWithTag("kanban-comment-input").performTextInput("Will fail")
        // Send sits under the input; on a full-height screen (no bottom bar) it can start just
        // below the fold, and a click outside the viewport lands on nothing.
        scrollTo(hasTestTag("kanban-comment-send"))
        compose.onNodeWithTag("kanban-comment-send").performClick()
        waitForTag("kanban-task-action-error")
        compose.onNodeWithTag("kanban-task-action-error").assertIsDisplayed()
        compose.onNodeWithText("comment rejected", substring = true).assertIsDisplayed()
    }

    @Test
    fun tabBadgeChatsSectionAndListTapOpenTaskOnBoardB() {
        val boardBNeeds = listOf(
            KanbanNeed("g1", "research", "Research lab", "r_need", "Pick deploy region", KanbanNeedKind.INPUT, "eu-west or us-east?"),
            KanbanNeed("g1", "default", "Default", "t_rev", "Approve copy", KanbanNeedKind.REVIEW, "Ready to ship"),
            KanbanNeed("g1", "default", "Default", "t_key", "Need an API key", KanbanNeedKind.INPUT, "Which key?"),
            KanbanNeed("g1", "default", "Default", "t_extra", "Extra review", KanbanNeedKind.REVIEW, null),
        )
        withApp(configure = {
            boards = listOf(
                KanbanBoardInfo("default", "Default", null, true, false, 9u, counts = null),
                KanbanBoardInfo("research", "Research lab", null, false, false, 1u, counts = null),
            )
            addCard(KanbanUiGateway.card("r_need", "Pick deploy region", "blocked", assignee = "coder", blockKind = "needs_input"))
            addCard(KanbanUiGateway.card("t_rev", "Approve copy", "review"))
            needsScan = KanbanNeedsScan(boardBNeeds, emptyList())
        }) { gateway, model ->
            // Kanban tab badge shows 4 and Chats shows at most 3 rows + "View all 4".
            waitForTag("chat-tab-kanban-badge", unmerged = true)
            compose.onNodeWithTag("chat-tab-kanban-badge", useUnmergedTree = true).assertExists()
            waitForTag("chats-kanban-needs-header")
            compose.onNodeWithTag("chats-kanban-need-r_need").assertIsDisplayed()
            compose.onNodeWithTag("chats-kanban-view-all").assertIsDisplayed()
            compose.onAllNodesWithTag("chats-kanban-need-t_extra").assertCountIs(0)

            // Tapping the board-B row from Chats selects board B and opens the task without M3 dismissal.
            compose.onNodeWithTag("chats-kanban-need-r_need").performClick()
            waitForTag("kanban-task")
            compose.onNode(hasTestTag("destination-title") and hasText("Pick deploy region")).assertExists()
            assertEquals("research", model.kanban.state("g1").selectedBoard)
            assertEquals("kanbanTask g1 r_need research", gateway.calls("kanbanTask").last())

            // Blocked task shows Unblock + Reply & resume beside Comment Send.
            compose.onNodeWithTag("kanban-primary-action").assertIsDisplayed()
            scrollTo(hasTestTag("kanban-comment-input"))
            compose.onNodeWithTag("kanban-comment-input").performTextInput("Use eu-west")
            scrollTo(hasTestTag("kanban-reply-resume"))
            compose.onNodeWithTag("kanban-reply-resume").performClick()
            waitFor { gateway.calls("kanbanReplyAndResume").isNotEmpty() }
            assertEquals("kanbanReplyAndResume g1 r_need research", gateway.calls("kanbanReplyAndResume").last())
        }
    }

    @Test
    fun notificationIntentRoutesToBoardBAndReviewActionsWork() {
        val deliverer = AndroidNotificationDeliverer(compose.activity)
        withApp(
            notifications = deliverer,
            configure = {
                boards = listOf(
                    KanbanBoardInfo("default", "Default", null, true, false, 9u, counts = null),
                    KanbanBoardInfo("research", "Research lab", null, false, false, 1u, counts = null),
                )
                addCard(KanbanUiGateway.card("r_rev", "Review release", "review"))
                needsScan = KanbanNeedsScan(
                    listOf(KanbanNeed("g1", "research", "Research lab", "r_rev", "Review release", KanbanNeedKind.REVIEW, "LGTM?")),
                    emptyList(),
                )
            },
        ) { gateway, model ->
            waitForTag("chat-tab-kanban")
            val intent = AndroidNotificationDeliverer.openKanbanTaskIntent(compose.activity, KanbanTaskTarget("g1", "research", "r_rev"))
            compose.runOnUiThread { assertTrue(deliverer.handleIntent(intent)) }
            waitForTag("kanban-task")
            compose.onNode(hasTestTag("destination-title") and hasText("Review release")).assertExists()
            assertEquals("research", model.kanban.state("g1").selectedBoard)
            assertEquals("kanbanTask g1 r_rev research", gateway.calls("kanbanTask").last())

            // Review task shows Approve (confirmed) and Request changes, NOT Unblock.
            compose.onNodeWithTag("kanban-primary-action").performClick()
            waitForTag("kanban-confirm-approve")
            compose.onNodeWithTag("kanban-confirm-ok").performClick()
            waitFor { gateway.calls("kanbanApproveTask").isNotEmpty() }
            assertEquals("kanbanApproveTask g1 r_rev research", gateway.calls("kanbanApproveTask").last())
        }
    }

    @Test
    fun focusedGatewayWithoutKanbanShowsOnlyNeedsListAndTapSwitchesGateway() {
        val g2 = gatewayConfig.copy(id = "g2", name = "Lab", isActive = false, endpoint = "ws://127.0.0.1:2/api/ws")
        withApp(extraGateways = listOf(g2), configure = {
            noPluginGateways = setOf("g1")
            needsScan = KanbanNeedsScan(listOf(KanbanNeed("g2", "default", "Default", "t_key", "Need an API key", KanbanNeedKind.INPUT, "Which key?")), emptyList())
        }) { _, model ->
            waitFor { model.kanban.needs.value.map { it.gatewayId } == listOf("g2") }
            waitForTag("chat-tab-kanban")
            compose.onNodeWithTag("chat-tab-kanban").performClick()
            waitForTag("kanban-needs-list")
            compose.onAllNodesWithTag("kanban-columns").assertCountIs(0)
            compose.onAllNodesWithTag("kanban-cards").assertCountIs(0)
            compose.onNodeWithTag("kanban-need-default-t_key").performClick()
            waitForTag("kanban-task")
            assertEquals("g2", model.activeGateway.value?.id)
        }
    }

    private fun openKanban() {
        waitForTag("chat-tab-kanban")
        compose.onNodeWithTag("chat-tab-kanban").performClick()
        waitForTag("kanban-pane")
        waitForTag("kanban-cards")
    }

    private fun withApp(
        notifications: tech.route.angelos.android.model.NotificationDelivering = tech.route.angelos.android.model.NoOpNotificationDeliverer,
        extraGateways: List<GatewayConfig> = emptyList(),
        configure: KanbanUiGateway.() -> Unit = {},
        block: (KanbanUiGateway, AppModel) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(gatewayConfig)
            extraGateways.forEach(manager::addGateway)
            HermesClient(manager).use { core ->
                val gateway = KanbanUiGateway(core).apply(configure)
                val model = AppModel(manager, gateway, notifications = notifications, hostResolver = { emptyArray() })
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

    private fun str(id: Int, vararg args: Any): String = compose.activity.getString(id, *args)

    /** Model-only conditions are read on an idle looper (see `robolectric-waituntil-model-state`). */
    private fun waitFor(condition: () -> Boolean) = compose.waitUntil(5_000) { compose.runOnIdle(condition) }

    private fun waitForTag(tag: String, unmerged: Boolean = false) = compose.waitUntil(5_000) {
        compose.onAllNodesWithTag(tag, useUnmergedTree = unmerged).fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitForText(text: String) = compose.waitUntil(5_000) {
        compose.onAllNodes(hasText(text), useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
    }

    private fun bounds(tag: String): Rect =
        compose.onNodeWithTag(tag, useUnmergedTree = true).assertIsDisplayed().fetchSemanticsNode().boundsInRoot

    private fun androidx.compose.ui.test.SemanticsNodeInteractionCollection.assertCountIs(count: Int) {
        assertEquals(count, fetchSemanticsNodes().size)
    }

    /** Scroll the task's detail to [matcher]'s row (a lazy list composes only what is on screen). */
    private fun scrollTo(matcher: SemanticsMatcher) {
        compose.onNodeWithTag("kanban-task-list").performScrollToNode(matcher)
        compose.onNode(matcher, useUnmergedTree = true).assertIsDisplayed()
    }

    private fun waitForNode(matcher: SemanticsMatcher) = compose.waitUntil(5_000) {
        compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
    }

    private val gatewayConfig = GatewayConfig(
        id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
        operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
        sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
        runsOnThisMac = false,
    )

    /** The `kanban` plugin's reads of a fake gateway, over the real core for everything else. */
    class KanbanUiGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val calls = CopyOnWriteArrayList<String>()

        fun calls(method: String): List<String> = calls.filter { it.startsWith("$method ") }

        @Volatile var plugin = true
        @Volatile var noPluginGateways: Set<String> = emptySet()
        @Volatile var rest = true
        @Volatile var writeFailure: Exception? = null
        @Volatile var createWarning: String? = null
        @Volatile var specifyOutcome = KanbanAuxOutcome(true, "", null, "Specified", false, emptyList())
        @Volatile var decomposeOutcome = KanbanAuxOutcome(true, "", null, null, true, listOf("c1", "c2"))
        @Volatile var dispatchOutcome = KanbanDispatchOutcome(0u, 0u, 0u, false)
        @Volatile var needsScan = KanbanNeedsScan(emptyList(), emptyList())
        val createdRequests = CopyOnWriteArrayList<Pair<String?, KanbanCreateTask>>()
        @Volatile var boards = listOf(KanbanBoardInfo("default", "Default", null, true, false, 9u, counts = null))

        fun addCard(c: KanbanCard) { cards += c }

        private val cards = mutableListOf(
            card("t_triage", "Sort the inbox", "triage"),
            card("t_todo", "Write the docs", "todo", assignee = "writer", priority = 2, comments = 3u,
                summary = "Wrote the outline and the first two chapters."),
            card("t_low", "Tidy the wiki", "todo", assignee = "writer"),
            card("t_build", "Build the feature", "running", assignee = "coder", currentRunStartedAt = 1_700_000_000,
                progress = KanbanProgress(1u, 2u)),
            card("t_review", "Review the PR", "running", assignee = "reviewer", currentRunStartedAt = 1_700_000_100),
            card("t_tests", "Fix the tests", "running", assignee = "coder", currentRunStartedAt = null),
            card("t_orphan", "Nobody's", "running", currentRunStartedAt = null),
            card("t_key", "Need an API key", "blocked", assignee = "coder"),
            card("t_plan", "Plan the work", "done", assignee = "planner"),
        )
        private val commentsByTask = mutableMapOf<String, MutableList<KanbanComment>>(
            "t_build" to mutableListOf(KanbanComment(1, "ana", "Please hurry.", 1_700_000_050)),
        )
        private val assignees = listOf("coder", "planner", "reviewer", "writer")
        private fun currentBoard(): KanbanBoard = board(*cards.toTypedArray(), assignees = assignees)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override fun hasRestAccess(gatewayId: String): Boolean = rest

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(PROFILE)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(PROFILE, emptyList(), null, emptyList()))

        override suspend fun kanbanBoards(gatewayId: String): List<KanbanBoardInfo>? {
            calls += "kanbanBoards $gatewayId"
            return boards.takeIf { plugin && gatewayId !in noPluginGateways }
        }

        override suspend fun kanbanBoard(gatewayId: String, board: String?, tenant: String?): KanbanBoard? {
            calls += "kanbanBoard $gatewayId ${board ?: "-"}"
            return currentBoard().takeIf { plugin && gatewayId !in noPluginGateways }
        }

        override suspend fun kanbanTask(gatewayId: String, taskId: String, board: String?): KanbanTaskDetail {
            calls += "kanbanTask $gatewayId $taskId ${board ?: "-"}"
            val card = cards.firstOrNull { it.id == taskId }
                ?: throw HermesException.Rpc(404L, "task $taskId not found")
            val build = taskId == "t_build"
            return KanbanTaskDetail(
                task = KanbanTask(
                    id = card.id, title = card.title, body = if (build) "## Goal\n\nBuild **it**." else null,
                    status = card.status, assignee = card.assignee, tenant = "acme".takeIf { build }, priority = card.priority,
                    createdBy = "user", createdAt = 1_700_000_000, startedAt = null, currentRunStartedAt = card.currentRunStartedAt,
                    completedAt = null, latestSummary = null, result = null, blockKind = null, lastFailureError = null,
                    warningCount = 0u, warningSeverity = null,
                ),
                comments = commentsByTask[taskId].orEmpty().toList(),
                parents = if (build) listOf(KanbanLinkedTask("t_plan", "Plan the work", "done")) else emptyList(),
                children = if (build) listOf(KanbanLinkedTask("t_todo", "Write the docs", "todo")) else emptyList(),
                childResults = emptyList(),
                runs = if (build) listOf(
                    KanbanRun(1, "coder", "crashed", "crashed", 1_700_000_000, 1_700_000_060, 60, "Handoff notes", "worker exited 1"),
                    KanbanRun(2, "coder", "running", null, 1_700_000_100, null, null, null, null),
                ) else emptyList(),
                attachments = emptyList(),
            )
        }

        private fun mutateCard(taskId: String, change: (KanbanCard) -> KanbanCard) {
            val idx = cards.indexOfFirst { it.id == taskId }
            if (idx >= 0) cards[idx] = change(cards[idx])
        }

        override suspend fun kanbanCreateTask(gatewayId: String, board: String?, task: KanbanCreateTask): KanbanCreatedTask {
            calls += "kanbanCreateTask $gatewayId ${board ?: "-"}"
            createdRequests += board to task
            val id = "t_new_${createdRequests.size}"
            val status = if (task.triage) "triage" else "ready"
            cards += card(id, task.title, status, assignee = task.assignee, priority = task.priority)
            return KanbanCreatedTask(id, status, createWarning)
        }

        override suspend fun kanbanAddComment(gatewayId: String, taskId: String, board: String?, body: String) {
            calls += "kanbanAddComment $gatewayId $taskId ${board ?: "-"}"
            writeFailure?.let { throw it }
            val list = commentsByTask.getOrPut(taskId) { mutableListOf() }
            list += KanbanComment(list.size + 10L, "dashboard", body, 1_700_000_200)
        }

        override suspend fun kanbanUnblockTask(gatewayId: String, taskId: String, board: String?) {
            calls += "kanbanUnblockTask $gatewayId $taskId ${board ?: "-"}"
            mutateCard(taskId) { it.copy(status = "ready") }
        }

        override suspend fun kanbanReassignTask(gatewayId: String, taskId: String, board: String?, assignee: String?, reclaimFirst: Boolean) {
            calls += "kanbanReassignTask $gatewayId $taskId ${board ?: "-"} ${assignee ?: "-"} $reclaimFirst"
            mutateCard(taskId) { it.copy(assignee = assignee, status = if (reclaimFirst && it.status == "running") "ready" else it.status) }
        }

        override suspend fun kanbanReclaimTask(gatewayId: String, taskId: String, board: String?) {
            calls += "kanbanReclaimTask $gatewayId $taskId ${board ?: "-"}"
            mutateCard(taskId) { it.copy(status = "ready", currentRunStartedAt = null) }
        }

        override suspend fun kanbanSpecifyTask(gatewayId: String, taskId: String, board: String?): KanbanAuxOutcome {
            calls += "kanbanSpecifyTask $gatewayId $taskId ${board ?: "-"}"
            return specifyOutcome.copy(taskId = taskId)
        }

        override suspend fun kanbanDecomposeTask(gatewayId: String, taskId: String, board: String?): KanbanAuxOutcome {
            calls += "kanbanDecomposeTask $gatewayId $taskId ${board ?: "-"}"
            return decomposeOutcome.copy(taskId = taskId)
        }

        override suspend fun kanbanDispatch(gatewayId: String, board: String?): KanbanDispatchOutcome {
            calls += "kanbanDispatch $gatewayId ${board ?: "-"}"
            return dispatchOutcome
        }

        override suspend fun kanbanDeleteTask(gatewayId: String, taskId: String, board: String?) {
            calls += "kanbanDeleteTask $gatewayId $taskId ${board ?: "-"}"
            cards.removeAll { it.id == taskId }
        }

        override suspend fun kanbanNeedsYou(gatewayId: String, priorBoards: List<String>): KanbanNeedsScan? {
            calls += "kanbanNeedsYou $gatewayId"
            return needsScan.takeIf { plugin && gatewayId !in noPluginGateways }
        }

        override suspend fun kanbanApproveTask(gatewayId: String, taskId: String, board: String?) {
            calls += "kanbanApproveTask $gatewayId $taskId ${board ?: "-"}"
            mutateCard(taskId) { it.copy(status = "done") }
        }

        override suspend fun kanbanReplyAndResume(gatewayId: String, taskId: String, board: String?, body: String): KanbanReplyOutcome {
            calls += "kanbanReplyAndResume $gatewayId $taskId ${board ?: "-"}"
            mutateCard(taskId) { it.copy(status = "ready") }
            return KanbanReplyOutcome(commentPosted = true, resumed = true, message = null)
        }

        override suspend fun kanbanRequestChanges(gatewayId: String, taskId: String, board: String?, body: String): KanbanReplyOutcome {
            calls += "kanbanRequestChanges $gatewayId $taskId ${board ?: "-"}"
            mutateCard(taskId) { it.copy(status = "ready") }
            return KanbanReplyOutcome(commentPosted = true, resumed = true, message = null)
        }

        companion object {
            val PROFILE = ProfileSummary("work", null, true, null, null)

            fun card(
                id: String,
                title: String,
                status: String,
                assignee: String? = null,
                priority: Long = 0,
                comments: UInt = 0u,
                summary: String? = null,
                currentRunStartedAt: Long? = 1_700_000_000,
                progress: KanbanProgress? = null,
                blockKind: String? = null,
            ) = KanbanCard(
                id = id, title = title, status = status, assignee = assignee, tenant = null, priority = priority,
                createdAt = 1_700_000_000, startedAt = null,
                currentRunStartedAt = currentRunStartedAt.takeIf { status == "running" }, completedAt = null,
                latestSummary = summary, blockKind = blockKind, parentCount = 0u, childCount = 0u, commentCount = comments,
                progress = progress, warningCount = 0u, warningSeverity = null,
            )

            fun board(vararg cards: KanbanCard, assignees: List<String>) = KanbanBoard(
                board = null,
                columns = KANBAN_COLUMNS.map { key -> KanbanColumn(key, cards.filter { it.status == key }) },
                tenants = emptyList(), assignees = assignees, latestEventId = 1u, now = 1_700_000_500,
            )
        }
    }
}
