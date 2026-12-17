package tech.route.angelos.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentProvider
import android.content.ContentValues
import android.content.pm.ProviderInfo
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.CommandEntry
import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.ContextCategory
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.ModelProvider
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.MutationOutcome
import tech.route.angelos.android.core.PendingSubmission
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.core.UsageInfo
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowContentResolver

/**
 * The composer's pills on a 320dp phone (macOS `PromptInputBar`): profile for a new chat, the model
 * with its picker sheet, reasoning effort and fast mode in their own menu, approval mode with "Never
 * ask" confirmed first, Steer and the queue during a turn, `/model`, and images pasted from the
 * clipboard.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h740dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@OptIn(ExperimentalTestApi::class)
class ComposerPillsUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun onANarrowPhoneThePillsTakeTheirOwnRowAboveTheFieldInEveryState() = withApp { gateway, _ ->
        newChat()
        compose.onNodeWithTag("pill-model").assertTextContains("claude-opus")
        compose.onNodeWithTag("pill-effort").assertTextContains("High")
        // Idle, then typing: Send only.
        assertComposerFits(rtl = false, stacked = true, "composer-send")
        compose.onNodeWithTag("pill-approval").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("chat-composer").performTextInput("a draft")
        assertComposerFits(rtl = false, stacked = true, "composer-send")
        compose.onNodeWithTag("chat-composer").performTextClearance()

        // During a turn a draft gets Steer and Queue beside Stop; the pills stay where they were.
        val pillsBefore = bounds(compose.onNodeWithTag("composer-pills"))
        gateway.emit(SessionEvent.MessageStart("turn"))
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("Stop").fetchSemanticsNodes().isNotEmpty() }
        assertTrue("an empty draft keeps Build 5's one control", compose.onAllNodesWithTag("composer-steer").fetchSemanticsNodes().isEmpty())
        assertTrue(compose.onAllNodesWithContentDescription("Queue").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithText("Steer or queue…").assertIsDisplayed()
        assertComposerFits(rtl = false, stacked = true, "composer-stop")
        compose.onNodeWithTag("chat-composer").performTextInput("look at the tests")
        assertComposerFits(rtl = false, stacked = true, "composer-steer", "composer-stop", "composer-send")
        assertEquals("typing during a turn does not move the pills", pillsBefore.width, bounds(compose.onNodeWithTag("composer-pills")).width, 0.5f)
        compose.onNodeWithContentDescription("Queue").assertIsDisplayed()
        compose.onNodeWithTag("composer-steer").assertTextContains("Steer")
        // The model pill keeps its whole name now that Steer has its own room. The row scrolls, so
        // bring it back into view first.
        compose.onNodeWithTag("pill-model").performScrollTo().assertTextContains("claude-opus")
        assertTrue(
            "the model pill is not cut short",
            bounds(compose.onNodeWithTag("pill-model")).right <= bounds(compose.onNodeWithTag("composer-pills")).right + 0.5f,
        )
    }

    @Test
    fun rightToLeftAtDoubleFontScaleNothingOverlaps() = withApp(fontScale = 2f) { gateway, model ->
        compose.runOnUiThread { model.i18n.selectAppLocale("ar") }
        compose.waitForIdle()
        newChat()
        assertComposerFits(rtl = true, stacked = true, "composer-send")
        compose.onNodeWithTag("pill-approval").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("chat-composer").performTextInput("مسودة")
        assertComposerFits(rtl = true, stacked = true, "composer-send")
        compose.onNodeWithTag("chat-composer").performTextClearance()
        gateway.emit(SessionEvent.MessageStart("turn"))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("composer-stop").fetchSemanticsNodes().isNotEmpty() }
        assertComposerFits(rtl = true, stacked = true, "composer-stop")
        compose.onNodeWithTag("chat-composer").performTextInput("steer me")
        assertComposerFits(rtl = true, stacked = true, "composer-steer", "composer-stop", "composer-send")
    }

    @Test
    fun aTodoUpdatedEventShowsTheTodoPanelAboveTheComposerAndAnEmptyListRemovesIt() = withApp { gateway, _ ->
        newChat()
        assertTrue(compose.onAllNodesWithTag("todo-panel").fetchSemanticsNodes().isEmpty())
        gateway.emit(SessionEvent.TodoUpdated(listOf(
            TodoItem("1", "Read", "completed"), TodoItem("2", "Write", "in_progress"), TodoItem("3", "Ship", "pending"),
        )))
        compose.waitUntil(5_000) { compose.onAllNodesWithText("To-dos 1/3", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Write").assertIsDisplayed()
        assertTrue(
            "the panel sits above the composer",
            bounds(compose.onNodeWithTag("todo-panel")).bottom <= bounds(compose.onNodeWithTag("chat-composer-box")).top + 0.5f,
        )
        // The composer keeps its room with the panel in place.
        assertComposerFits(rtl = false, stacked = true, "composer-send")

        gateway.emit(SessionEvent.TodoUpdated(emptyList()))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("todo-panel").fetchSemanticsNodes().isEmpty() }
    }

    @Test
    @Config(qualifiers = "w900dp-h1000dp")
    fun onATabletTheContextChipReadsContextUntilTheSessionReportsItsTokensThenOpensTheSheet() = withApp { gateway, _ ->
        newChat()
        val chip = compose.onNodeWithTag("pill-context").performScrollTo()
        chip.assertTextContains("Context")
        chip.assertTouchHeightIsAtLeast48()
        // Nothing is read until the sheet opens, and nothing is made up for the figures.
        assertTrue(gateway.calls.none { it.startsWith("contextBreakdown") })

        gateway.emit(SessionEvent.Usage(UsageInfo(null, null, null, null, 12_300uL, 200_000uL, null)))
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag("pill-context").fetchSemanticsNodes().any { node ->
                node.config.getOrNull(SemanticsProperties.Text)?.any { it.text == "12.3k / 200k" } == true
            }
        }
        compose.onNodeWithTag("pill-context").performScrollTo().assertIsDisplayed()
        // The pills stay inside the composer, scrolling if they must, even with the extra chip.
        assertTrue(bounds(compose.onNodeWithTag("composer-pills")).width <= bounds(compose.onNodeWithTag("chat-composer-box")).width)

        compose.onNodeWithTag("pill-context").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("System prompt").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("context-sheet").assertIsDisplayed()
        compose.onNodeWithTag("context-summary").assertTextContains("12.3k of 200k (6%)")
        compose.onNodeWithTag("context-estimated").assertIsDisplayed()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("usage-none").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("No plan usage for this profile.").assertIsDisplayed()
        assertEquals(1, gateway.calls.count { it.startsWith("contextBreakdown") })
        assertEquals(1, gateway.calls.count { it.startsWith("usageBars") })
    }

    @Test
    fun onANarrowPhoneThePillsRowKeepsItsRoomAndTheChatMenuHoldsContextAndUsageWithTheFigures() = withApp { gateway, _ ->
        newChat()
        assertTrue("no room for a third pill at 320 dp", compose.onAllNodesWithTag("pill-context").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithContentDescription(compose.activity.getString(R.string.chat_session_actions)).performClick()
        compose.onNodeWithTag("menu-context").assertIsDisplayed()
        // Until the session reports its tokens the menu names no figures.
        assertTrue(compose.onAllNodesWithTag("menu-context-figures", useUnmergedTree = true).fetchSemanticsNodes().isEmpty())
        compose.onNodeWithTag("menu-context").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("System prompt").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("context-sheet").assertIsDisplayed()
        assertEquals(1, gateway.calls.count { it.startsWith("contextBreakdown") })
    }

    @Test
    fun onANarrowPhoneTheChatMenuNamesTheContextFiguresOnceTheSessionReportsThem() = withApp { gateway, _ ->
        newChat()
        gateway.emit(SessionEvent.Usage(UsageInfo(null, null, null, null, 12_300uL, 200_000uL, null)))
        compose.waitForIdle()
        compose.onNodeWithContentDescription(compose.activity.getString(R.string.chat_session_actions)).performClick()
        // The item merges its parts into one node; its figures are one of them.
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("menu-context-figures", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("menu-context-figures", useUnmergedTree = true).assertTextContains("12.3k / 200k")
    }

    @Test
    @Config(qualifiers = "w1280dp-h900dp")
    fun aWideComposerKeepsOneRow() = withApp { gateway, _ ->
        newChat()
        assertComposerFits(rtl = false, stacked = false, "composer-send")
        gateway.emit(SessionEvent.MessageStart("turn"))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("composer-stop").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("chat-composer").performTextInput("look at the tests")
        assertComposerFits(rtl = false, stacked = false, "composer-steer", "composer-stop", "composer-send")
    }

    @Test
    fun modelPickerListsSetsEffortAndFastAndAsksBeforeAGuardedModel() = withApp { gateway, _ ->
        newChat()
        compose.onNodeWithTag("pill-model").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("claude-haiku").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("model-picker").assertIsDisplayed()
        compose.onNodeWithText("Anthropic").assertIsDisplayed()
        compose.onNodeWithTag("model-list").performScrollToNode(hasText("private-beta"))
        compose.onNodeWithText("Sign in first.").assertIsDisplayed()
        compose.onNode(hasText("private-beta") and hasStateDescription("Sign in to this provider to use its models"))
            .assertIsNotEnabled()

        compose.onNodeWithTag("model-list").performScrollToNode(hasText("claude-haiku"))
        compose.onNodeWithText("claude-haiku").performClick()
        compose.waitForModel { "setModel claude-haiku confirmed=false" in gateway.calls }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-picker").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithTag("pill-model").assertTextContains("claude-haiku")

        // Effort and fast mode are the effort pill's menu: a level closes it, fast mode turns in place.
        compose.onNodeWithTag("pill-effort").performScrollTo().performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("effort-low").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("effort-low").performClick()
        compose.waitForModel { "setReasoning low" in gateway.calls }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("effort-menu").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithTag("pill-effort").assertTextContains("Low")
        compose.onNodeWithTag("pill-effort").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("fast-mode").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("fast-mode").performClick()
        compose.waitForModel { "setFast true" in gateway.calls }
        compose.onNodeWithTag("fast-mode").assertIsDisplayed()
        compose.onNodeWithTag("effort-high").performClick()
        compose.waitForModel { "setReasoning high" in gateway.calls }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("effort-menu").fetchSemanticsNodes().isEmpty() }

        compose.onNodeWithTag("pill-model").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-search").fetchSemanticsNodes().isNotEmpty() }
        assertTrue("the model picker lists models only", compose.onAllNodesWithTag("effort-low").fetchSemanticsNodes().isEmpty())

        // A guarded model: the alert first; Cancel sends nothing more.
        compose.onNodeWithTag("model-search").performTextInput("o3")
        // The pill names the model too: look in the picker only.
        compose.onAllNodes(hasText("claude-haiku") and hasAnyAncestor(hasTestTag("model-picker"))).fetchSemanticsNodes()
            .let { assertTrue("the search narrows the list", it.isEmpty()) }
        compose.onNodeWithText("o3-pro").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-confirmation").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("o3-pro is expensive.").assertIsDisplayed()
        compose.onNodeWithText("Cancel").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-confirmation").fetchSemanticsNodes().isEmpty() }
        compose.waitForIdle()
        assertEquals(listOf("setModel o3-pro confirmed=false"), gateway.calls.filter { it.startsWith("setModel o3-pro") })

        compose.onNodeWithTag("pill-model").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-list").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("model-list").performScrollToNode(hasText("o3-pro"))
        compose.onNodeWithText("o3-pro").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-confirmation").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Switch anyway").performClick()
        compose.waitForModel { "setModel o3-pro confirmed=true" in gateway.calls }
        compose.onNodeWithTag("pill-model").assertTextContains("o3-pro", substring = true)
    }

    @Test
    @Config(qualifiers = "w900dp-h1000dp")
    fun onATabletThePickerIsAPopupOverTheChat() = withApp { gateway, _ ->
        newChat()
        compose.onNodeWithTag("pill-model").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("claude-haiku").fetchSemanticsNodes().isNotEmpty() }
        val popup = bounds(compose.onNodeWithTag("model-picker"))
        assertTrue("a popup $popup, not a full-width sheet", popup.width <= 420 * compose.density.density + 0.5f)
        compose.onNodeWithText("claude-haiku").performClick()
        compose.waitForModel { "setModel claude-haiku confirmed=false" in gateway.calls }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-picker").fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun slashModelOpensThePickerSheet() = withApp { _, _ ->
        newChat()
        compose.onNodeWithTag("chat-composer").performTextInput("/model")
        compose.onNodeWithContentDescription("Send").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-picker").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("model-search").assertExists()
    }

    // MARK: - Hide Nous Research models (a device-local choice)

    private val nousProvider = ModelProvider("nous", "Nous Portal", listOf("hermes-4-70b"), false, true, null)

    /** Another provider whose model names say "nous": only the provider's slug decides. */
    private val openRouterProvider = ModelProvider("openrouter", "OpenRouter", listOf("nousresearch/hermes-3"), false, true, null)

    private fun openModelPicker() {
        compose.onNodeWithTag("pill-model").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-picker").fetchSemanticsNodes().isNotEmpty() }
    }

    private fun listed(text: String) = compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()

    @Test
    fun hidingNousTakesItsModelsOutOfANewChatsPickerAndKeepsEveryOtherProvider() = withApp(
        setup = { extraProviders = listOf(nousProvider, openRouterProvider) },
    ) { gateway, model ->
        newChat()
        openModelPicker()
        compose.onNodeWithTag("model-search").performTextInput("hermes")
        compose.waitUntil(5_000) { listed("hermes-4-70b") }
        compose.onNodeWithText("Nous Portal").assertIsDisplayed()
        compose.onNodeWithText("nousresearch/hermes-3").assertIsDisplayed()

        // Switched on while the picker is open, it follows at once.
        compose.runOnIdle { model.setHideNousModels(true) }
        compose.waitUntil(5_000) { !listed("hermes-4-70b") }
        assertTrue(!listed("Nous Portal"))
        compose.onNodeWithText("OpenRouter").assertIsDisplayed()
        compose.onNodeWithText("nousresearch/hermes-3").assertIsDisplayed()
        assertTrue("hiding is not a model switch", gateway.calls.none { it.startsWith("setModel") })
        compose.onNodeWithTag("pill-model").assertTextContains("claude-opus", substring = true)

        // The other provider's model still switches the chat.
        compose.onNodeWithText("nousresearch/hermes-3").performClick()
        compose.waitForModel { "setModel nousresearch/hermes-3 confirmed=false" in gateway.calls }
        assertEquals(listOf("setModel nousresearch/hermes-3 confirmed=false"), gateway.calls.filter { it.startsWith("setModel") })

        // Switched off again, Nous is listed again.
        compose.runOnIdle { model.setHideNousModels(false) }
        openModelPicker()
        compose.onNodeWithTag("model-search").performTextInput("hermes-4")
        compose.waitUntil(5_000) { listed("hermes-4-70b") }
    }

    @Test
    fun anExistingChatsPickerHidesNousToo() = withApp(
        setup = { extraProviders = listOf(nousProvider, openRouterProvider); existingChat = true },
    ) { gateway, model ->
        compose.runOnIdle { model.setHideNousModels(true) }
        compose.waitUntil(5_000) { listed("Earlier chat") }
        compose.onNodeWithText("Earlier chat").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("pill-model").fetchSemanticsNodes().isNotEmpty() }
        openModelPicker()
        compose.onNodeWithTag("model-search").performTextInput("hermes")
        compose.waitUntil(5_000) { listed("nousresearch/hermes-3") }
        assertTrue(!listed("Nous Portal") && !listed("hermes-4-70b"))
        assertTrue(gateway.calls.none { it.startsWith("setModel") })
    }

    @Test
    fun aChatOnAHiddenProvidersModelKeepsItAndSaysWhyTheListLeavesItOut() = withApp(
        setup = {
            extraProviders = listOf(nousProvider, openRouterProvider)
            info = info.copy(model = "hermes-4-70b", provider = "nous")
        },
    ) { gateway, model ->
        compose.runOnIdle { model.setHideNousModels(true) }
        newChat()
        // The pill still names what the chat really runs on.
        compose.onNodeWithTag("pill-model").assertTextContains("hermes-4-70b", substring = true)
        openModelPicker()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-current-hidden").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("model-current-hidden").assertIsDisplayed().assertTextContains("hermes-4-70b", substring = true)
        assertTrue(!listed("Nous Portal"))
        assertTrue("saying so changes nothing", gateway.calls.none { it.startsWith("setModel") })

        // The way out of it is another provider's model.
        compose.onNodeWithText("claude-haiku").performClick()
        compose.waitForModel { "setModel claude-haiku confirmed=false" in gateway.calls }
    }

    @Test
    fun whenNothingElseIsLeftThePickerExplainsAndOffersToShowNousAgain() = withApp(
        setup = {
            onlyProviders = listOf(nousProvider)
            info = info.copy(model = "hermes-4-70b", provider = "nous")
        },
    ) { gateway, model ->
        compose.runOnIdle { model.setHideNousModels(true) }
        newChat()
        openModelPicker()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("model-all-hidden").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("model-all-hidden").assertIsDisplayed()
        assertTrue(gateway.calls.none { it.startsWith("setModel") })

        compose.onNodeWithTag("model-show-nous").performScrollTo().performClick()
        compose.waitUntil(5_000) { listed("hermes-4-70b") }
        assertTrue(!model.hideNousModels.value)
        assertTrue("showing them again is not a model switch", gateway.calls.none { it.startsWith("setModel") })
    }

    @Test
    fun neverAskWarnsAndWaitsForAYes() = withApp { gateway, _ ->
        newChat()
        compose.onNodeWithTag("pill-approval").performScrollTo().assertTextContains("Ask every time").performClick()
        compose.onNodeWithTag("approval-off").performClick()
        compose.onNodeWithTag("approval-off-confirmation").assertIsDisplayed()
        compose.onNodeWithText("Never ask before running commands?").assertIsDisplayed()
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForIdle()
        assertTrue(gateway.calls.none { it.startsWith("setApprovalMode") })

        compose.onNodeWithTag("pill-approval").performScrollTo().performClick()
        compose.onNodeWithTag("approval-smart").performClick()
        compose.waitForModel { "setApprovalMode smart" in gateway.calls }
        compose.onNodeWithTag("pill-approval").performScrollTo().performClick()
        compose.onNodeWithTag("approval-off").performClick()
        compose.onNodeWithText("Never ask").performClick()
        compose.waitForModel { "setApprovalMode off" in gateway.calls }
        compose.onNodeWithTag("pill-approval").performScrollTo().assertTextContains("Never ask (yolo)")
    }

    @Test
    fun aNewChatChoosesItsProfileThenTheFirstMessageLocksIt() = withApp { gateway, model ->
        compose.onNodeWithContentDescription(compose.activity.getString(R.string.chat_new_session)).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("pill-profile").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(gateway.calls.none { it.startsWith("createSession") })
        compose.onNodeWithTag("pill-profile").assertTextContains("Hermes").performClick()
        compose.onNodeWithText("Work").performClick()
        compose.waitUntil(5_000) { compose.onAllNodes(hasTestTag("pill-profile") and hasText("Work")).fetchSemanticsNodes().isNotEmpty() }
        assertEquals("work", model.chat.selected.value?.profile)
        assertTrue(gateway.calls.none { it.startsWith("createSession") })

        compose.onNodeWithTag("chat-composer").performTextInput("hello")
        compose.onNodeWithContentDescription("Send").performClick()
        compose.waitForModel { gateway.calls.any { it.startsWith("createSession work") } }
        compose.waitForModel { "submitPrompt new1 hello" in gateway.calls }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("pill-profile").fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithTag("pill-model").assertIsDisplayed()
    }

    @Test
    fun steerAndTheQueueFromTheComposer() = withApp { gateway, _ ->
        newChat()
        gateway.emit(SessionEvent.MessageStart("turn"))
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("Stop").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("chat-composer").performTextInput("use the cache")
        compose.onNodeWithTag("composer-steer").performClick()
        compose.waitForModel { "steer new1 use the cache" in gateway.calls }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Steering: use the cache").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("Stop").assertIsDisplayed()

        gateway.receipt = SubmitReceipt("a1", "queued", "sub", 1)
        compose.onNodeWithTag("chat-composer").performTextInput("then deploy")
        compose.onNodeWithContentDescription("Queue").performClick()
        compose.waitForModel { "submitPrompt new1 then deploy" in gateway.calls }
        gateway.emit(SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a0", "started", "first", null, emptyList()),
            PendingSubmission("a1", "queued", "then deploy", null, listOf("steer", "replace")),
            PendingSubmission("a2", "queued", "and tell me", null, listOf("replace")),
        )))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("composer-queue-bar").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("2 queued", useUnmergedTree = true).assertIsDisplayed()
        compose.onNodeWithTag("composer-queue-bar").assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithTag("composer-queue-sheet").assertIsDisplayed()
        compose.onNodeWithContentDescription("Steer now: then deploy").performClick()
        compose.waitForModel { "steerQueued a1" in gateway.calls }
        assertTrue("a row without the control has no Steer", compose.onAllNodesWithContentDescription("Steer now: and tell me").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithContentDescription("Remove: and tell me").performClick()
        compose.waitForModel { "cancelQueued a2" in gateway.calls }
    }

    @Test
    fun anImageOnTheClipboardPastesIntoTheDraft() = withApp { _, model ->
        val png = directory.newFile("photo.png").apply {
            outputStream().use { Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
        compose.runOnUiThread {
            val provider = ImageFixture(png)
            provider.attachInfo(compose.activity, ProviderInfo().apply { authority = "paste.fixture" })
            ShadowContentResolver.registerProviderInternal("paste.fixture", provider)
            // Text is the field's own paste: the composer leaves it alone.
            clipboard.setPrimaryClip(ClipData.newPlainText("note", "just text"))
            assertEquals(ClipboardImage.None, clipboardImage(compose.activity))
            clipboard.setPrimaryClip(ClipData.newUri(compose.activity.contentResolver, "photo", Uri.parse("content://paste.fixture/photo")))
            assertEquals(ClipboardImage.Only, clipboardImage(compose.activity))
        }
        newChat()
        compose.onNodeWithContentDescription("Add attachment").performClick()
        compose.onNodeWithText("Choose a photo").assertIsDisplayed()
        compose.onNodeWithText("Paste image").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("photo.png").fetchSemanticsNodes().isNotEmpty() }

        // Ctrl+V from a hardware keyboard takes the image too.
        val field = compose.onNodeWithTag("chat-composer")
        field.performClick()
        field.performKeyInput { withKeyDown(Key.CtrlLeft) { pressKey(Key.V) } }
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("photo.png").fetchSemanticsNodes().size == 2 }
        assertEquals("", compose.runOnIdle { requireNotNull(model.chat.selected.value).draft.value })
    }

    // MARK: - Harness

    private var currentModel: AppModel? = null

    private fun newChat() {
        compose.runOnUiThread { currentModel!!.chat.openSession("g1", "new1", "default") }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("pill-model").fetchSemanticsNodes().isNotEmpty() }
    }

    /**
     * The composer inside the screen, the field keeping the container's width, attach at the start
     * of the bottom row and [controlTags] at its end, and the pills either on a row of their own
     * above the field ([stacked]) or between attach and the controls: no two of them overlap, in
     * either direction.
     */
    private fun assertComposerFits(rtl: Boolean, stacked: Boolean, vararg controlTags: String) {
        val screen = compose.activity.resources.configuration.screenWidthDp * compose.density.density
        val box = bounds(compose.onNodeWithTag("chat-composer-box"))
        val field = bounds(compose.onNodeWithTag("chat-composer"))
        val pills = bounds(compose.onNodeWithTag("composer-pills"))
        val attach = bounds(compose.onNodeWithTag("composer-attach"))
        val controls = controlTags.associateWith { bounds(compose.onNodeWithTag(it)) }
        assertTrue("composer $box must fit the screen", box.left >= -0.5f && box.right <= screen + 0.5f)
        assertTrue("field $field must be inside $box", box.contains(field))
        assertTrue("field $field keeps the container's width", field.width >= box.width * 0.85f)
        assertTrue("pills $pills must be inside $box", box.contains(pills))
        if (stacked) {
            assertTrue("pills $pills sit above the field $field", pills.bottom <= field.top + 0.5f)
        } else {
            assertTrue("pills $pills share the row below the field $field", pills.top >= field.bottom - 0.5f)
            if (rtl) assertTrue("attach $attach at the start (right)", attach.left >= pills.right - 0.5f)
            else assertTrue("attach $attach at the start (left)", attach.right <= pills.left + 0.5f)
        }
        assertTrue("attach $attach below the field", attach.top >= field.bottom - 0.5f)
        for ((tag, node) in controls) {
            assertTrue("$tag $node must be inside $box", box.contains(node))
            assertTrue("$tag $node below the field", node.top >= field.bottom - 0.5f)
            if (rtl) assertTrue("$tag $node at the end (left) of attach $attach", node.right <= attach.left + 0.5f)
            else assertTrue("$tag $node at the end (right) of attach $attach", node.left >= attach.right - 0.5f)
        }
        val parts = mapOf("field" to field, "pills" to pills, "attach" to attach) + controls
        for ((a, first) in parts) {
            for ((b, second) in parts) {
                if (a < b) assertTrue("$a $first overlaps $b $second", !first.overlapsBeyondHalfAPixel(second))
            }
        }
        // A pill's touch target is the full 48dp, however short the chip draws.
        assertTrue("the pill row holds 48dp targets", pills.height >= 48 * compose.density.density - 0.5f)
        compose.onNodeWithTag("pill-model").assertTouchHeightIsAtLeast48()
    }

    private fun Rect.overlapsBeyondHalfAPixel(other: Rect) =
        left < other.right - 0.5f && other.left < right - 0.5f && top < other.bottom - 0.5f && other.top < bottom - 0.5f

    /** The chip's layout node, with its minimum interactive size, not the drawn chip inside it. */
    private fun SemanticsNodeInteraction.assertTouchHeightIsAtLeast48() {
        val height = fetchSemanticsNode().layoutInfo.height
        assertTrue("touch target ${height / compose.density.density}dp", height >= 48 * compose.density.density - 0.5f)
    }

    private fun bounds(node: SemanticsNodeInteraction): Rect = node.assertIsDisplayed().fetchSemanticsNode().boundsInRoot

    private fun Rect.contains(other: Rect) =
        other.left >= left - 0.5f && other.right <= right + 0.5f && other.top >= top - 0.5f && other.bottom <= bottom + 0.5f

    /** The whole app on [PillsGateway]; right to left comes from the app's language (`i18n.isRTL`). */
    private fun withApp(
        fontScale: Float = 1f,
        setup: PillsGateway.() -> Unit = {},
        block: (PillsGateway, AppModel) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = PillsGateway(core).apply(setup)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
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
                    compose.waitForModel { model.chat.recent.value["g1"]?.rawGroups?.size == 2 }
                    currentModel = model
                    block(gateway, model)
                } finally {
                    currentModel = null
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class ImageFixture(private val file: java.io.File) : ContentProvider() {
        override fun onCreate() = true
        override fun getType(uri: Uri) = "image/png"
        override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?) =
            MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)).apply {
                addRow(arrayOf<Any>("photo.png", file.length()))
            }

        override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor =
            ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)

        override fun insert(uri: Uri, values: ContentValues?): Uri? = error("Read-only fixture")
        override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int =
            error("Read-only fixture")

        override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = error("Read-only fixture")
    }

    class PillsGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val calls = CopyOnWriteArrayList<String>()
        @Volatile var receipt = SubmitReceipt("admission", "started", "submission", 1)
        private val created = AtomicInteger()

        /** What the session reports as its model; a test may start a chat on another provider's. */
        @Volatile var info = SessionInfoUpdate(
            "claude-opus", "anthropic", "high", false, null, "manual", null, null, null, null, null, null,
        )

        /** Providers listed after the usual three, and, when set, the only ones listed. */
        @Volatile var extraProviders: List<ModelProvider> = emptyList()
        @Volatile var onlyProviders: List<ModelProvider>? = null

        /** Lists a chat that already exists (`old1`, "Earlier chat") and resumes it. */
        @Volatile var existingChat = false

        fun emit(event: SessionEvent, sessionId: String = "new1") = listener.onSessionEvent("g1", sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun commandsCatalog(gatewayId: String, sessionId: String?, profile: String?): List<CommandEntry> =
            listOf(CommandEntry("/model", "Switch model", null, "hidden", null, null, emptyList(), true))

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                ProfileSummary("default", null, true, null, null),
                sessions = if (existingChat) {
                    listOf(SessionSummary("old1", "default", "Earlier chat", 4u, null, 1u, false, null, null, "gui"))
                } else {
                    emptyList()
                },
                error = null,
            ),
            ProfileSessions(ProfileSummary("work", "Work", false, null, null), sessions = emptyList(), error = null),
        )

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean): SessionSnapshot =
            SessionSnapshot(sessionId, sessionId, profile ?: "default", false, 1, 1, 0u, emptyList(), emptyList(), info)

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot {
            calls += "createSession ${profile ?: "default"} model=${options.model ?: "-"}"
            val id = "new${created.incrementAndGet()}"
            return SessionSnapshot(id, id, profile ?: "default", false, 1, 1, 0u, emptyList(), emptyList(), info)
        }

        override suspend fun modelOptions(gatewayId: String, sessionId: String?, profile: String?) = ModelOptions(
            info.model, info.provider,
            onlyProviders ?: (
                listOf(
                    ModelProvider("anthropic", "Anthropic", listOf("claude-opus", "claude-haiku"), true, true, null),
                    ModelProvider("openai", "OpenAI", listOf("o3-pro"), false, true, null),
                    ModelProvider("locked", "Locked", listOf("private-beta"), false, false, "Sign in first."),
                ) + extraProviders
                ),
        )

        override suspend fun setModel(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            model: String,
            provider: String?,
            confirmed: Boolean,
        ): MutationOutcome {
            calls += "setModel $model confirmed=$confirmed"
            return if (model == "o3-pro" && !confirmed) {
                MutationOutcome("confirmation_required", "o3-pro is expensive.", null)
            } else {
                MutationOutcome("applied", null, 2)
            }
        }

        override suspend fun setReasoning(gatewayId: String, sessionId: String, profile: String?, effort: String): MutationOutcome {
            calls += "setReasoning $effort"
            return MutationOutcome("applied", null, 3)
        }

        override suspend fun setFast(gatewayId: String, sessionId: String, profile: String?, enabled: Boolean) {
            calls += "setFast $enabled"
        }

        override suspend fun setApprovalMode(gatewayId: String, sessionId: String?, profile: String?, mode: String) {
            calls += "setApprovalMode $mode"
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            calls += "submitPrompt $sessionId $text"
            return receipt
        }

        override suspend fun steer(gatewayId: String, sessionId: String, profile: String?, text: String): String {
            calls += "steer $sessionId $text"
            return "queued"
        }

        override suspend fun steerQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String) {
            calls += "steerQueued $admissionId"
        }

        override suspend fun cancelQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String) {
            calls += "cancelQueued $admissionId"
        }

        override suspend fun interrupt(gatewayId: String, sessionId: String, profile: String?) {
            calls += "interrupt $sessionId"
        }

        override suspend fun contextBreakdown(gatewayId: String, sessionId: String, profile: String?): ContextBreakdown {
            calls += "contextBreakdown $sessionId"
            return ContextBreakdown(
                categories = listOf(ContextCategory("system", "System prompt", "#336699", 3_000uL)),
                contextUsed = 12_300uL, contextMax = 200_000uL, contextPercent = 6u, estimatedTotal = 12_300uL,
                contextEstimated = true, contextSource = "estimate", model = "claude-opus", files = emptyList(),
            )
        }

        override suspend fun usageBars(gatewayId: String, profile: String?): UsageBars {
            calls += "usageBars ${profile ?: "-"}"
            return UsageBars(false, null, null, null, null, null, null)
        }
    }
}
