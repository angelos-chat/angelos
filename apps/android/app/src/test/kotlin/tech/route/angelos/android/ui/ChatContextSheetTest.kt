package tech.route.angelos.android.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.LayoutDirection
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.ContextCategory
import tech.route.angelos.android.core.ContextFile
import tech.route.angelos.android.core.UsageBar
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.LoadState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h740dp")
class ChatContextSheetTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val breakdown = ContextBreakdown(
        categories = listOf(
            ContextCategory("system", "System prompt", "#336699", 3_000uL),
            ContextCategory("history", "Messages", "#996633", 9_300uL),
        ),
        contextUsed = 12_300uL, contextMax = 200_000uL, contextPercent = 6u, estimatedTotal = 12_300uL,
        contextEstimated = true, contextSource = "estimate", model = "claude-fable-5-1",
        files = listOf(
            ContextFile("AGENTS.md", "/repo/AGENTS.md", 400uL, true, "loaded"),
            ContextFile("CLAUDE.md", "/repo/CLAUDE.md", 0uL, false, "not found"),
        ),
    )
    private val bars = UsageBars(
        available = true, status = null, planName = "Pro", renewsDisplay = "Dec 1", totalSpendableDisplay = "$20",
        planBar = UsageBar("plan", "$12", "$20", "$8", 40L, 0.4),
        topupBar = UsageBar("topup", "$3", "$5", "$2", 40L, 0.4),
    )
    private var retriedContext = 0
    private var retriedUsage = 0

    private fun show(context: LoadState<ContextBreakdown>?, usage: LoadState<UsageBars>?, direction: LayoutDirection = LayoutDirection.Ltr) {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        CompositionLocalProvider(LocalLayoutDirection provides direction) {
                            ContextUsageContent(context, usage, { retriedContext++ }, { retriedUsage++ })
                        }
                    }
                }
            })
        }
        compose.waitForIdle()
    }

    @Test
    fun aReadingNotStartedOrOnItsWayShowsASkeletonAndNoFigures() {
        show(null, LoadState.Loading)
        compose.onNodeWithTag("context-loading").assertIsDisplayed()
        compose.onNodeWithText("Reading the context…").assertIsDisplayed()
        compose.onNodeWithTag("usage-loading").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithTag("context-summary").fetchSemanticsNodes().isEmpty())
        assertTrue(compose.onAllNodesWithTag("usage-bars").fetchSemanticsNodes().isEmpty())
        show(LoadState.Loading, null)
        compose.onNodeWithTag("context-loading").assertIsDisplayed()
    }

    @Test
    fun aFailedReadingShowsItsMessageWithARetryForEachPart() {
        show(LoadState.Failed("The gateway is not reachable."), LoadState.Failed("Plan usage timed out."))
        compose.onNodeWithText("The gateway is not reachable.").assertIsDisplayed()
        compose.onNodeWithText("Plan usage timed out.").assertIsDisplayed()
        compose.onNodeWithTag("context-retry").performClick()
        assertEquals(1, retriedContext)
        assertEquals(0, retriedUsage)
        compose.onNodeWithTag("usage-retry").performClick()
        assertEquals(1, retriedUsage)
    }

    @Test
    fun aBreakdownShowsItsCategoriesTheSummaryTheEstimateFlagAndTheContextFiles() {
        show(LoadState.Loaded(breakdown), LoadState.Loaded(bars))
        compose.onNodeWithText("Context").assertIsDisplayed()
        compose.onNodeWithTag("context-bar").assertIsDisplayed()
        compose.onNodeWithText("System prompt").assertIsDisplayed()
        compose.onNodeWithText("3k").assertIsDisplayed()
        compose.onNodeWithText("Messages").assertIsDisplayed()
        compose.onNodeWithText("9.3k").assertIsDisplayed()
        compose.onNodeWithTag("context-summary").assertIsDisplayed()
        compose.onNodeWithText("12.3k of 200k (6%)").assertIsDisplayed()
        compose.onNodeWithText("estimated").assertIsDisplayed()
        compose.onNodeWithText("Context files").assertIsDisplayed()
        compose.onNodeWithText("AGENTS.md").assertIsDisplayed()
        compose.onNodeWithText("400").assertIsDisplayed()
        compose.onNodeWithText("CLAUDE.md").assertIsDisplayed()
        compose.onNodeWithText("not found").assertIsDisplayed()
    }

    @Test
    fun anEmptyBreakdownSaysNothingIsCountedYet() {
        show(LoadState.Loaded(breakdown.copy(categories = emptyList(), files = emptyList(), contextEstimated = false)), LoadState.Loading)
        compose.onNodeWithText("Nothing counted yet: the agent builds its context with the first turn.").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithTag("context-bar").fetchSemanticsNodes().isEmpty())
        assertTrue(compose.onAllNodesWithTag("context-estimated").fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun planUsageShowsItsBarsWithTheRemainderAndTheRenewalDate() {
        show(LoadState.Loading, LoadState.Loaded(bars))
        compose.onNodeWithText("Plan: Pro").assertIsDisplayed()
        compose.onNodeWithText("$12 left of $20").assertIsDisplayed()
        compose.onNodeWithText("$3 left of $5").assertIsDisplayed()
        compose.onNodeWithText("Top-up").assertIsDisplayed()
        compose.onNodeWithText("Renews Dec 1").assertIsDisplayed()
    }

    @Test
    fun anUnavailableAccountSaysThereIsNoPlanUsageForThisProfile() {
        show(LoadState.Loading, LoadState.Loaded(bars.copy(available = false)))
        compose.onNodeWithText("No plan usage for this profile.").assertIsDisplayed()
        show(LoadState.Loading, LoadState.Loaded(bars.copy(planBar = null, topupBar = null)))
        compose.onNodeWithText("No plan usage for this profile.").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithTag("usage-bars").fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun rightToLeftOnANarrowPhoneKeepsEveryPartOnScreen() {
        show(LoadState.Loaded(breakdown), LoadState.Loaded(bars), LayoutDirection.Rtl)
        compose.onNodeWithTag("context-summary").assertIsDisplayed()
        compose.onNodeWithText("AGENTS.md").assertIsDisplayed()
        compose.onNodeWithText("Renews Dec 1").assertIsDisplayed()
    }
}
