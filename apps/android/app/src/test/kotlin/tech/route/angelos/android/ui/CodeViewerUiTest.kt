package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.DiffGutterKind
import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.RollbackCheckpoint
import tech.route.angelos.android.core.RollbackListing
import tech.route.angelos.android.core.highlightCode
import tech.route.angelos.android.core.parseUnifiedDiff
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CODE_DISPLAY_LINE_CAP
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.ReviewPane
import tech.route.angelos.android.model.RollbackPane
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.SessionTarget
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class CodeViewerUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun showContent(content: @Composable () -> Unit) {
        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent { AngelosTheme(content = content) }
                },
            )
        }
        compose.waitForIdle()
    }

    @Test
    fun fileViewerSupportsFindCaseToggleGoToWrapDisplayCapAndGutter() {
        val longLine = "let long = \"" + "x".repeat(CODE_DISPLAY_LINE_CAP + 25) + "\";"
        val text = "fn main() {\n    let foo = 1;\n    let FOO = 2;\n    let foo2 = foo;\n}\n$longLine"
        val code = highlightCode(text, CodeLanguage.RUST)
        showContent {
            SyntaxHighlightedCodeView(
                documentKey = "test:main.rs",
                revision = 1L,
                fullText = text,
                code = code,
                language = CodeLanguage.RUST,
                gutterMarks = mapOf(1 to DiffGutterKind.ADDED, 2 to DiffGutterKind.MODIFIED),
                modifier = Modifier.fillMaxSize(),
            )
        }

        compose.onNodeWithTag("code-view-language").assertIsDisplayed()
        compose.onNodeWithText("Rust").assertIsDisplayed()
        compose.onNodeWithTag("code-gutter-2-added").assertIsDisplayed()
        compose.onNodeWithTag("code-gutter-3-modified").assertIsDisplayed()
        // Display cap tail renders on line 6 without losing Copy/Find.
        compose.onNodeWithText("more chars", substring = true).assertExists()
        compose.onNodeWithTag("code-view-wrap").assertIsNotSelected().performClick()
        compose.onNodeWithTag("code-view-wrap").assertIsSelected()

        // Find: count, next, case sensitivity toggle.
        compose.onNodeWithTag("code-view-find").performClick()
        compose.onNodeWithTag("code-find-input").performTextReplacement("foo")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("1/4").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("code-find-next").performClick()
        compose.onNodeWithText("2/4").assertIsDisplayed()
        compose.onNodeWithTag("code-find-case").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("1/3").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("code-find-close").performClick()

        // Go to line: inline error for 0, then valid jump closes bar.
        compose.onNodeWithTag("code-view-goto").performClick()
        compose.onNodeWithTag("code-goto-input").performTextReplacement("0")
        compose.onNodeWithTag("code-goto-submit").performClick()
        compose.onNodeWithTag("code-goto-error").assertIsDisplayed()
        compose.onNodeWithTag("code-goto-input").performTextReplacement("5")
        compose.onNodeWithTag("code-goto-submit").performClick()
        assertTrue(compose.onAllNodesWithTag("code-goto-bar").fetchSemanticsNodes().isEmpty())
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Config(qualifiers = "w411dp-h891dp-xxxhdpi")
    fun longLineAtHighDensityRendersWithoutConstraintsCrash() {
        val text = "x".repeat(CODE_DISPLAY_LINE_CAP + 50) + "\nshort"
        val code = highlightCode(text, CodeLanguage.JSON)
        showContent {
            SyntaxHighlightedCodeView(
                documentKey = "test:min.json",
                revision = 1L,
                fullText = text,
                code = code,
                language = CodeLanguage.JSON,
                modifier = Modifier.fillMaxSize(),
            )
        }
        compose.onNodeWithTag("code-line-1").assertIsDisplayed()
        compose.onNodeWithTag("code-line-2").assertIsDisplayed()
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun goToLineResetsHorizontalScrollAndClearsFindNavigation() {
        val text = "a".repeat(200) + "needle\nshort"
        showContent {
            SyntaxHighlightedCodeView("test:scroll.txt", 1L, text, highlightCode(text, null), null, Modifier.fillMaxSize())
        }
        compose.onNodeWithTag("code-view-find").performClick()
        compose.onNodeWithTag("code-find-input").performTextReplacement("needle")
        compose.waitUntil(5_000) { compose.onAllNodesWithText("1/1").fetchSemanticsNodes().isNotEmpty() }
        compose.waitForIdle()
        assertTrue(compose.onNodeWithTag("code-line-2").getUnclippedBoundsInRoot().left < (-100).dp)

        compose.onNodeWithTag("code-view-goto").performClick()
        compose.onNodeWithTag("code-goto-input").performTextReplacement("2")
        compose.onNodeWithTag("code-goto-submit").performClick()
        compose.waitForIdle()
        assertTrue(compose.onNodeWithTag("code-line-2").getUnclippedBoundsInRoot().left >= 0.dp)

        // Toggling Wrap off -> on -> off must not jump back to the cleared Find match.
        compose.onNodeWithTag("code-view-wrap").performClick()
        compose.onNodeWithTag("code-view-wrap").performClick()
        compose.waitForIdle()
        assertTrue(compose.onNodeWithTag("code-line-2").getUnclippedBoundsInRoot().left >= 0.dp)
    }

    @Test
    fun diffViewerShowsBothLineNumbersHidesGoToAndSupportsFullPaneReviewAndBoundedCheckpoints() {
        val diff = parseUnifiedDiff("diff --git a/a.rs b/a.rs\n@@ -10,2 +20,2 @@\n-old_line\n+new_line\n keep_line\n")
        val target = SessionTarget(SessionRef("g1", "s1"), "default", "S1")
        val reviewFile = ReviewFile("a.rs", 1u, 1u, "M", staged = true)
        val reviewPane = ReviewPane(
            repo = "/srv/app",
            status = GitRepoStatus("main", "main", false, 0u, 0u, 1u, 0u, 0u, 0u, 1u, 1u, 1u, emptyList()),
            files = LoadState.Loaded(listOf(reviewFile)),
            isRepo = true,
            selected = reviewFile,
            diff = LoadState.Loaded(diff),
        )
        MultiGatewayManager(directory.newFolder("cfg").absolutePath).use { manager ->
            HermesClient(manager).use { core ->
                val model = AppModel(manager, core, hostResolver = { emptyArray() })
                try {
                    showContent {
                        ReviewPaneContent(target = target, pane = reviewPane, rail = model.chat.rail, connected = true)
                    }
                    compose.onNodeWithTag("review-diff-pane").assertIsDisplayed()
                    compose.onNodeWithTag("diff-view-list").assertIsDisplayed()
                    compose.onNodeWithTag("review-diff-back").assertIsDisplayed()
                    // Both old (10) and new (20) line numbers appear, and Go to line is hidden in diff mode.
                    compose.onNodeWithText("10").assertIsDisplayed()
                    compose.onNodeWithText("20").assertIsDisplayed()
                    assertTrue(compose.onAllNodesWithTag("code-view-goto").fetchSemanticsNodes().isEmpty())

                    // Find works inside diffs too.
                    compose.onNodeWithTag("code-view-find").performClick()
                    compose.onNodeWithTag("code-find-input").performTextReplacement("new_line")
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("1/1").fetchSemanticsNodes().isNotEmpty() }
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun checkpointsDiffRendersBoundedInsideOuterLazyColumn() {
        val diff = parseUnifiedDiff("diff --git a/x.txt b/x.txt\n@@ -1 +1 @@\n-before\n+after\n")
        val target = SessionTarget(SessionRef("g1", "s1"), "default", "S1")
        val cp = RollbackCheckpoint("abc12345", "2026-12-14T10:00", "checkpoint one")
        val pane = RollbackPane(
            listing = LoadState.Loaded(RollbackListing(true, listOf(cp))),
            selected = cp.hash,
            stat = " x.txt | 2 +-",
            diff = LoadState.Loaded(diff),
        )
        MultiGatewayManager(directory.newFolder("cfg2").absolutePath).use { manager ->
            HermesClient(manager).use { core ->
                val model = AppModel(manager, core, hostResolver = { emptyArray() })
                try {
                    showContent {
                        CheckpointsPaneContent(target = target, pane = pane, rail = model.chat.rail, connected = true)
                    }
                    compose.onNodeWithTag("checkpoints-pane").assertIsDisplayed()
                    compose.onNodeWithTag("diff-view-list").assertIsDisplayed()
                    compose.onNodeWithText("after").assertIsDisplayed()
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }
}
