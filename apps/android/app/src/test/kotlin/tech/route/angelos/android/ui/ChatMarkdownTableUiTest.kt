package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.width
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.AngelosTheme
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ChatMarkdownTableUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private fun showInColumn(markdown: String, columnWidthDp: Int = 360) {
        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            Box(Modifier.fillMaxSize()) {
                                Box(Modifier.width(columnWidthDp.dp)) {
                                    ChatMarkdownReply(text = markdown, streaming = false)
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()
    }

    @Test
    fun threeColumnTableWithLongCellWrapsInsideColumnWithoutHorizontalScroll() {
        val longCell = "This cell carries roughly two hundred characters of prose so that " +
            "an unwrapped table would spill far past a phone screen, whereas auto table layout " +
            "wraps it onto multiple lines inside the message column cleanly."
        val markdown = """
            | Key | Description | Status |
            |:---|:---|---:|
            | alpha | $longCell | 42 |
        """.trimIndent()

        showInColumn(markdown, columnWidthDp = 360)

        val table = compose.onNodeWithTag("markdown-table")
        val bounds = table.getUnclippedBoundsInRoot()
        assertTrue(
            "Expected table width <= 360.dp, got ${bounds.width}",
            bounds.width <= 360.5.dp,
        )
        assertTrue(
            "Expected wrapped table to be taller than two single-line rows, got ${bounds.height}",
            bounds.height > 80.dp,
        )
        table.assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.HorizontalScrollAxisRange))
    }

    @Test
    fun twelveColumnTableFallsBackToHorizontalScroll() {
        val headers = (1..12).joinToString(" | ") { "C$it" }
        val delimiter = (1..12).joinToString(" | ") { "---" }
        val row = (1..12).joinToString(" | ") { "val$it" }
        val markdown = "| $headers |\n| $delimiter |\n| $row |"

        showInColumn(markdown, columnWidthDp = 360)

        val table = compose.onNodeWithTag("markdown-table")
        val bounds = table.getUnclippedBoundsInRoot()
        assertTrue(
            "Expected table frame width <= 360.dp, got ${bounds.width}",
            bounds.width <= 360.5.dp,
        )
        table.assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.HorizontalScrollAxisRange))
        val axisRange = table.fetchSemanticsNode().config[SemanticsProperties.HorizontalScrollAxisRange]
        assertTrue(
            "Expected 12-column table to have positive horizontal scroll range, got ${axisRange.maxValue()}",
            axisRange.maxValue() > 0f,
        )
    }
}
