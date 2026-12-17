package tech.route.angelos.android.model

import tech.route.angelos.android.core.ChatMessageAction
import tech.route.angelos.android.core.ChatMessageAction.BRANCH
import tech.route.angelos.android.core.ChatMessageAction.COPY
import tech.route.angelos.android.core.ChatMessageAction.RETRY
import tech.route.angelos.android.core.ChatMessageAction.REWIND
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MessageActionsTest {
    private val mine = ChatMessage(ChatMessage.Role.User, "question", rowId = 4)
    private val reply = ChatMessage(ChatMessage.Role.Assistant, "answer", rowId = 5)

    @Test
    fun aStoredUserMessageOffersRewindAndBranchAndAReplyBranchAndRetryWhenNewest() {
        assertEquals(listOf(COPY, REWIND, BRANCH), messageActions(mine, idle = true, connected = true))
        assertEquals(listOf(COPY, BRANCH), messageActions(reply, idle = true, connected = true))
        assertEquals(listOf(COPY, RETRY, BRANCH), messageActions(reply, idle = true, connected = true, newestReply = true))
        // Retry needs no row id: a reply streamed this session can be retried before it reloads.
        assertEquals(listOf(COPY, RETRY), messageActions(reply.copy(rowId = null), idle = true, connected = true, newestReply = true))
        // Never on the owner's own message.
        assertEquals(listOf(COPY, REWIND, BRANCH), messageActions(mine, idle = true, connected = true, newestReply = true))
    }

    @Test
    fun onlyCopyWhenBusyDisconnectedOrTheMessageHasNoRow() {
        assertEquals(listOf(COPY), messageActions(mine, idle = false, connected = true))
        assertEquals(listOf(COPY), messageActions(reply, idle = true, connected = false, newestReply = true))
        assertEquals(listOf(COPY), messageActions(mine.copy(rowId = null), idle = true, connected = true))
        assertEquals(listOf(COPY), messageActions(reply.copy(rowId = null), idle = true, connected = true))
        assertEquals(emptyList<ChatMessageAction>(), messageActions(reply.copy(text = "", rowId = null), idle = false, connected = true))
    }

    @Test
    fun theHistoryIsOpenToActionsOnlyWhenConnectedIdleAndLive() {
        val idle = ChatTranscript()
        assertTrue(idle.allowsHistoryActions(connected = true, running = false, editing = false))
        assertFalse(idle.allowsHistoryActions(connected = false, running = false, editing = false))
        assertFalse(idle.allowsHistoryActions(connected = true, running = true, editing = false))
        assertFalse(idle.allowsHistoryActions(connected = true, running = false, editing = true))
        assertFalse(idle.copy(awaitingTurn = true).allowsHistoryActions(connected = true, running = false, editing = false))
        assertFalse(idle.copy(sending = true).allowsHistoryActions(connected = true, running = false, editing = false))
        assertFalse(idle.copy(cached = true).allowsHistoryActions(connected = true, running = false, editing = false))
        assertFalse(idle.copy(loading = true).allowsHistoryActions(connected = true, running = false, editing = false))
        assertFalse(idle.copy(loadError = "offline").allowsHistoryActions(connected = true, running = false, editing = false))
        // Idle is the same without the connection, which the core weighs on its own.
        assertTrue(idle.isIdleForHistory(running = false, editing = false))
        assertFalse(idle.copy(cached = true).isIdleForHistory(running = false, editing = false))
    }
}
