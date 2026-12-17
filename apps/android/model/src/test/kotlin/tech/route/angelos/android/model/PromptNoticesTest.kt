package tech.route.angelos.android.model

import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.PendingPromptKind
import tech.route.angelos.android.core.PromptNoticeBoard
import tech.route.angelos.android.core.PromptNoticeTone
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The top toast only tells of prompts in OTHER chats; the open chat answers in its cards. */
class PromptNoticesTest {
    private val deploy = SessionRef("g1", "deploy")
    private val docs = SessionRef("g1", "docs")

    private fun approval(ref: SessionRef, id: String, generation: Long? = 1) =
        ApprovalRequest(ref, id, "pwd", "", listOf("once", "deny"), executionGeneration = generation)

    private fun clarify(ref: SessionRef, id: String) =
        ClarifyRequest(ref, id, listOf(ClarifyQuestion("q", "Which?", listOf("a"), false)), batch = false)

    private fun chat(ref: SessionRef, title: String, vararg entries: TimelineEntry, secure: SecureInputRequest? = null) =
        ChatPrompts(ref, title, entries.toList(), secure)

    @Test
    fun theVisibleChatsPromptIsNoNoticeAndSwitchingToAChatRemovesItsNotice() {
        val board = PromptNoticeBoard()
        val chats = listOf(chat(deploy, "Deploy", approval(deploy, "p1")))
        assertTrue(ChatPromptNotices.notices(board, chats, setOf(deploy)).isEmpty())
        assertEquals(1, ChatPromptNotices.notices(board, chats, setOf(docs)).size)
        assertTrue("switching to it takes it off the toast", ChatPromptNotices.notices(board, chats, setOf(deploy)).isEmpty())
    }

    @Test
    fun anotherChatsPromptNamesItsKindAndChatAndTargetsItsCard() {
        val notice = ChatPromptNotices.notices(PromptNoticeBoard(), listOf(chat(deploy, "Deploy", approval(deploy, "p1"))), setOf(docs)).single()
        assertEquals(deploy, notice.ref)
        assertEquals("approval-p1", notice.rowId)
        assertEquals("p1", notice.notice.promptId)
        assertEquals(PromptNoticeTone.WARNING, notice.notice.tone)
        assertEquals("Approval needed · Deploy", notice.notice.title)
    }

    @Test
    fun twoOtherChatsAreNewestFirstWithoutDuplicatesOnReplay() {
        val board = PromptNoticeBoard()
        val one = chat(deploy, "Deploy", approval(deploy, "p1"))
        ChatPromptNotices.notices(board, listOf(one), emptySet())
        val two = listOf(one, chat(docs, "Docs", clarify(docs, "c1")))
        val both = ChatPromptNotices.notices(board, two, emptySet())
        assertEquals(listOf(docs, deploy), both.map { it.ref })
        // A replay lists the same prompt twice (a reconnect read the history again).
        val replayed = listOf(chat(deploy, "Deploy", approval(deploy, "p1"), approval(deploy, "p1")), two[1])
        assertEquals(both, ChatPromptNotices.notices(board, replayed, emptySet()))
    }

    @Test
    fun aSettledOrAnsweredPromptLeavesTheToast() {
        val board = PromptNoticeBoard()
        val open = approval(deploy, "p1")
        assertEquals(1, ChatPromptNotices.notices(board, listOf(chat(deploy, "Deploy", open)), emptySet()).size)
        val settled = chat(deploy, "Deploy", open.copy(resolution = ApprovalRequest.SETTLED))
        assertTrue(ChatPromptNotices.notices(board, listOf(settled), emptySet()).isEmpty())
        val answered = chat(deploy, "Deploy", open.copy(resolution = "once"))
        assertTrue(ChatPromptNotices.notices(board, listOf(answered), emptySet()).isEmpty())
    }

    @Test
    fun aNewerApprovalGenerationIsStillOneNotice() {
        val board = PromptNoticeBoard()
        val first = ChatPromptNotices.notices(board, listOf(chat(deploy, "Deploy", approval(deploy, "p1"))), emptySet()).single()
        val both = chat(deploy, "Deploy", approval(deploy, "p1"), approval(deploy, "p1", 2).copy(occurrence = 1))
        val next = ChatPromptNotices.notices(board, listOf(both), emptySet()).single()
        assertEquals(2L, next.notice.executionGeneration)
        assertTrue(next.notice.identity != first.notice.identity)
    }

    @Test
    fun secretsAreDangerApprovalsWarningAndQuestionsNeutral() {
        val sudo = SecureInputRequest(deploy, "r1", SecureInputRequest.Kind.Sudo("apt upgrade"))
        val secret = SecureInputRequest(docs, "r2", SecureInputRequest.Kind.Secret("GITHUB_TOKEN", ""))
        val chats = listOf(
            chat(deploy, "Deploy", approval(deploy, "p1"), clarify(deploy, "c1"), secure = sudo),
            chat(docs, "Docs", secure = secret),
        )
        val tones = ChatPromptNotices.notices(PromptNoticeBoard(), chats, emptySet()).associate { it.notice.kind to it.notice.tone }
        assertEquals(
            mapOf(
                PendingPromptKind.APPROVAL to PromptNoticeTone.WARNING,
                PendingPromptKind.CLARIFY to PromptNoticeTone.NEUTRAL,
                PendingPromptKind.SUDO to PromptNoticeTone.DANGER,
                PendingPromptKind.SECRET to PromptNoticeTone.DANGER,
            ),
            tones,
        )
    }

    @Test
    fun anOwnPromptScrolledOutOfViewDotsTheScrollArrow() {
        val sudo = SecureInputRequest(deploy, "r1", SecureInputRequest.Kind.Sudo("apt upgrade"))
        val prompts = ChatPromptNotices.open(listOf(approval(deploy, "p1"), clarify(deploy, "c1")), sudo)
        assertEquals(listOf("approval-p1", "clarify-c1", "secure-r1"), prompts.map { it.rowId })
        assertFalse(ChatPromptNotices.arrowDot(prompts, setOf("approval-p1", "clarify-c1", "secure-r1")))
        assertTrue(ChatPromptNotices.arrowDot(prompts, setOf("clarify-c1", "secure-r1")))
        assertFalse(ChatPromptNotices.arrowDot(emptyList(), emptySet()))
    }
}
