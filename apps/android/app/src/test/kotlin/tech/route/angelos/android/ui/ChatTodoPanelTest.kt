package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.LayoutDirection
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.designsystem.AngelosTheme
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h740dp")
class ChatTodoPanelTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private var todos by mutableStateOf(emptyList<TodoItem>())
    private var direction by mutableStateOf(LayoutDirection.Ltr)

    private val three = listOf(
        TodoItem("1", "Read the code", "completed"),
        TodoItem("2", "Write the tests", "in_progress"),
        TodoItem("3", "Ship it", "pending"),
    )

    private fun show(initial: List<TodoItem>) {
        todos = initial
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        CompositionLocalProvider(LocalLayoutDirection provides direction) {
                            Column { TodoPanel(todos) }
                        }
                    }
                }
            })
        }
        compose.waitForIdle()
    }

    @Test
    fun theHeaderCountsCompletedOverAllAndEveryItemShowsItsStatus() {
        show(three)
        // README §2: "To-dos 1/3" and the item in progress, folded by default.
        compose.onNodeWithTag("todo-header").assert(hasText("To-dos 1/3")).assert(hasText("Write the tests"))
        compose.onAllNodesWithTag("todo-row").assertCountEquals(0)
        compose.onNodeWithTag("todo-header").performClick()
        compose.onNodeWithText("Read the code").assertIsDisplayed()
        // In progress: in the header and as its row.
        compose.onAllNodesWithText("Write the tests").assertCountEquals(2)
        compose.onNodeWithText("Ship it").assertIsDisplayed()
        compose.onAllNodesWithTag("todo-row").assertCountEquals(3)
        compose.onNode(hasContentDescription("Completed")).assertIsDisplayed()
        compose.onNode(hasContentDescription("In progress")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Pending")).assertIsDisplayed()
    }

    @Test
    fun anUpdateChangesTheCountAndAnEmptyListHidesThePanel() {
        show(three)
        todos = three.map { it.copy(status = "completed") }
        compose.waitForIdle()
        compose.onNodeWithText("To-dos 3/3", substring = true, useUnmergedTree = true).assertIsDisplayed()
        todos = three + TodoItem("4", "Old idea", "cancelled")
        compose.waitForIdle()
        compose.onNodeWithText("To-dos 1/4", substring = true, useUnmergedTree = true).assertIsDisplayed()
        compose.onNodeWithTag("todo-header").performClick()
        compose.onNode(hasContentDescription("Cancelled")).assertIsDisplayed()

        todos = emptyList()
        compose.waitForIdle()
        assertTrue(compose.onAllNodesWithTag("todo-panel").fetchSemanticsNodes().isEmpty())
        assertTrue(compose.onAllNodesWithText("To-dos", substring = true).fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun foldingHidesTheRowsAndKeepsTheHeaderUntilOpenedAgain() {
        show(three)
        // Folded by default (README §2): the header and the item in progress only.
        compose.onNodeWithTag("todo-header").assert(hasStateDescription("Collapsed")).assert(hasText("To-dos 1/3"))
        compose.onAllNodesWithTag("todo-row").assertCountEquals(0)
        compose.onNodeWithTag("todo-header").performClick()
        compose.onNodeWithTag("todo-header").assert(hasStateDescription("Expanded"))
        compose.onAllNodesWithTag("todo-row").assertCountEquals(3)
        compose.onNode(hasText("Ship it")).assertIsDisplayed()
        compose.onNodeWithTag("todo-header").performClick()
        compose.onAllNodesWithTag("todo-row").assertCountEquals(0)
    }

    @Test
    fun aLongListScrollsInsideThePanelRightToLeftToo() {
        direction = LayoutDirection.Rtl
        show((1..30).map { TodoItem("$it", "Task number $it with a rather long description that wraps", "pending") })
        compose.onNodeWithTag("todo-header").assert(hasText("To-dos 0/30")).performClick()
        val panel = compose.onNodeWithTag("todo-panel").fetchSemanticsNode().boundsInRoot
        assertTrue("the panel stays within its cap: ${panel.height}", panel.height <= 48 * compose.density.density + 170 * compose.density.density + 28 * compose.density.density)
        assertTrue("inside the 320 dp screen", panel.right <= 320 * compose.density.density + 0.5f && panel.left >= -0.5f)
    }
}
