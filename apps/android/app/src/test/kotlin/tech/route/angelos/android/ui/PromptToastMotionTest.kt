package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.PendingPromptKind
import tech.route.angelos.android.core.PromptNoticeBoard
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ApprovalRequest
import tech.route.angelos.android.model.ChatPromptNotice
import tech.route.angelos.android.model.ChatPromptNotices
import tech.route.angelos.android.model.ChatPrompts
import tech.route.angelos.android.model.SessionRef
import java.util.concurrent.CopyOnWriteArrayList
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The notice toast: its motion gates, its held keys, and the toast on screen. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class PromptToastMotionTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val deploy = SessionRef("g", "deploy")
    private val docs = SessionRef("g", "docs")

    private fun approval(ref: SessionRef, id: String, generation: Long = 1) =
        ApprovalRequest(ref, id, "pwd", "", listOf("once"), executionGeneration = generation)

    /** Notices as the shell reads them, newest first, from one board fed in order. */
    private fun notices(board: PromptNoticeBoard, vararg chats: ChatPrompts): List<ChatPromptNotice> =
        ChatPromptNotices.notices(board, chats.toList(), emptySet())

    private val board = PromptNoticeBoard()
    private val first = notices(board, ChatPrompts(deploy, "Deploy", listOf(approval(deploy, "a")))).single()
    private val both = notices(
        board,
        ChatPrompts(deploy, "Deploy", listOf(approval(deploy, "a"))),
        ChatPrompts(docs, "Docs", listOf(approval(docs, "b"))),
    )
    private val second = both.first()

    @Test
    fun entrySwapAndExitOnlyOpenTheFullyVisibleNotice() {
        assertEquals(listOf(second, first), both)
        val entry = PromptToastMotion().sync(both, false)
        assertFalse(entry.canOpen(second))
        assertEquals(1, entry.lips)
        val ready = entry.moved()
        assertTrue(ready.canOpen(second))
        assertFalse(ready.canOpen(first))
        val swap = ready.sync(listOf(first), false)
        assertEquals(second, swap.outgoing)
        assertFalse(swap.canOpen(first))
        val done = swap.copy(outgoing = null)
        assertTrue(done.canOpen(first))
        val exit = done.sync(emptyList(), false)
        assertEquals(first, exit.snapshot.single())
        assertFalse(exit.canOpen(first))
        assertTrue(exit.moved().snapshot.isEmpty())
    }

    @Test
    fun reducingMotionDropsTheSwapAndANewerGenerationReopensThePill() {
        val ready = PromptToastMotion().sync(both, false).moved()
        val next = ready.sync(listOf(first), true)
        assertNull(next.outgoing)
        assertTrue(next.canOpen(first))

        val pill = ready.minimise()
        assertTrue("one went: still put away", pill.sync(listOf(first), false).minimised)
        val newer = notices(
            board,
            ChatPrompts(deploy, "Deploy", listOf(approval(deploy, "a", 2))),
            ChatPrompts(docs, "Docs", listOf(approval(docs, "b"))),
        )
        assertEquals(2, newer.size)
        assertFalse("a newer generation is new: it comes out again", pill.sync(newer, false).minimised)
        val expanded = pill.expand()
        assertFalse(expanded.canOpen(second))
        assertTrue(expanded.copy(expanding = false).canOpen(second))
    }

    @Test
    fun compactChatStartsMinimisedStaysMinimisedOnArrivalAndPillReservesClearance() {
        val started = PromptToastMotion().sync(listOf(first), false, preferMinimised = true).moved()
        assertTrue(started.minimised)
        assertFalse(started.canOpen(first))
        // A new prompt arriving while in a compact phone chat does not re-expand over the header.
        val arrived = started.sync(both, false, preferMinimised = true)
        assertTrue(arrived.minimised)
        // The user can still expand manually.
        val expanded = arrived.expand().copy(expanding = false)
        assertFalse(expanded.minimised)
        assertTrue(expanded.canOpen(second))
        // Opening a compact chat while expanded on the list collapses back to the pill.
        val fromList = PromptToastMotion().sync(listOf(first), false, preferMinimised = false).moved()
        assertFalse(fromList.minimised)
        assertTrue(fromList.sync(listOf(first), false, preferMinimised = true).minimised)

        // Pill width matches iOS toolbar clearance rule and drops to glyph + count on narrow widths.
        val phoneWide = minimisedPillLayout(393f, isPhone = true)
        assertFalse(phoneWide.compact)
        assertEquals(201f, phoneWide.maxWidthDp)
        val phoneNarrow = minimisedPillLayout(320f, isPhone = true)
        assertTrue(phoneNarrow.compact)
        assertEquals(128f, phoneNarrow.maxWidthDp)
        assertTrue(phoneNarrow.maxWidthDp + PILL_TOOLBAR_CLEARANCE_PHONE_DP * 2 <= 320f)
        val wide = minimisedPillLayout(820f, isPhone = false)
        assertFalse(wide.compact)
        assertEquals(560f, wide.maxWidthDp)
    }

    @Test
    fun heldActivationKeysCannotOpenAgainButOtherKeysRepeat() {
        val keys = PromptKeys(promptActivationKeys)
        // Android Enter, numpad Enter, Space, D-pad centre and gamepad A.
        for (code in listOf(66, 160, 62, 23, 96)) {
            assertFalse(keys.consume(code, true, 0))
            assertTrue(keys.consume(code, true, 1))
            assertTrue(keys.consume(code, false, 0))
            assertFalse(keys.consume(code, true, 0))
            assertFalse(keys.consume(code, false, 0))
        }
        // Tab and the arrows move focus; a letter types: none is held back.
        for (code in listOf(61, 19, 20, 21, 22, 29)) {
            assertFalse(keys.consume(code, true, 0))
            assertFalse(keys.consume(code, true, 1))
            assertFalse(keys.consume(code, false, 0))
        }
    }

    @Test
    fun theToastNamesTheOtherChatOpensItAndMinimisesToAPill() {
        val opened = CopyOnWriteArrayList<ChatPromptNotice>()
        var shown by mutableStateOf(both)
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        Box(Modifier.fillMaxSize()) {
                            PromptNoticeToast(
                                state = remember { PromptToastState() },
                                notices = shown,
                                onOpen = { opened += it },
                                modifier = Modifier.align(Alignment.TopCenter),
                            )
                        }
                    }
                }
            })
        }
        compose.waitForIdle()
        compose.onNodeWithText("Approval needed · Docs").assertIsDisplayed()
        compose.onNodeWithTag("prompt-toast").performClick()
        compose.waitForIdle()
        assertEquals(listOf(docs), opened.map { it.ref })
        assertEquals(PendingPromptKind.APPROVAL, opened.single().notice.kind)

        compose.onNodeWithTag("prompt-minimise").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("prompt-pill").assertIsDisplayed().assertTextContains("2 waiting", substring = true)
        compose.onNodeWithTag("prompt-pill").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("prompt-toast").assertIsDisplayed()

        // Answered elsewhere, or that chat opened: the notice goes.
        compose.runOnIdle { shown = emptyList() }
        compose.waitForIdle()
        assertTrue(compose.onAllNodesWithTag("prompt-toast").fetchSemanticsNodes().isEmpty())
    }
}
