package tech.route.angelos.android.model

import tech.route.angelos.android.core.ChatMessageAction
import tech.route.angelos.android.core.ChatMessageRole
import tech.route.angelos.android.core.MessageActionsInput
import kotlinx.coroutines.Job

/**
 * The actions [message] offers, in the order the chat shows them (core rule R7, `messageActions`):
 * Copy when it has text; Rewind for the owner's stored message and Branch for any stored one (a row
 * id; a streamed message gets one once the session is reloaded), while the chat is [idle] and
 * [connected]; Retry under the [newestReply] while the chat is idle and connected (it sends `/retry`).
 */
fun messageActions(
    message: ChatMessage,
    idle: Boolean,
    connected: Boolean,
    newestReply: Boolean = false,
): List<ChatMessageAction> = tech.route.angelos.android.core.messageActions(
    MessageActionsInput(
        role = if (message.role == ChatMessage.Role.User) ChatMessageRole.USER else ChatMessageRole.ASSISTANT,
        hasText = message.text.isNotEmpty(),
        stored = message.rowId != null,
        newestReply = newestReply,
        idle = idle,
        connected = connected,
    ),
)

/**
 * Whether the chat is idle for its history: no turn running or on its way, no edit of this session
 * in flight, and the live history loaded (never a cached copy: the gateway may have turns since, and
 * Rewind removes everything after its row).
 */
fun ChatTranscript.isIdleForHistory(running: Boolean, editing: Boolean): Boolean =
    !running && !editing && !awaitingTurn && !sending && !cached && !loading && loadError == null

/** Whether the chat may be rewound or branched now: connected and [isIdleForHistory]. */
fun ChatTranscript.allowsHistoryActions(connected: Boolean, running: Boolean, editing: Boolean): Boolean =
    connected && isIdleForHistory(running, editing)

private fun ChatController.allows(session: ChatSession, message: ChatMessage, action: ChatMessageAction): Boolean {
    if (sessions.value[session.ref] !== session) return false
    val transcript = session.transcript.value
    val idle = transcript.isIdleForHistory(running = session.state.isRunning, editing = session.ref in busySessions.value)
    val newest = TimelineItem.newestReplyId(transcript.entries) == message.id
    return action in messageActions(message, idle, isConnected(session.ref.gatewayId), newestReply = newest)
}

/** Rewind to Here…: asks first, as the chat menu's Rewind does (`HermesAppModel.requestConfirmation(.rewind)`). */
fun ChatController.requestRewindFrom(session: ChatSession, message: ChatMessage) {
    val rowId = message.rowId ?: return
    if (!allows(session, message, ChatMessageAction.REWIND)) return
    requestConfirmation(
        PendingConfirmation.Action.Rewind(
            target = target(session.ref, session.profile),
            rowId = rowId,
            preview = message.text.take(60),
        ),
    )
}

/** Branch from Here: a new session holding the history through this message, opened in place of this one. */
fun ChatController.launchBranchFrom(session: ChatSession, message: ChatMessage): Job = onModel {
    val rowId = message.rowId ?: return@onModel
    if (!allows(session, message, ChatMessageAction.BRANCH)) return@onModel
    branch(target(session.ref, session.profile), rowId)
}

/** Retry under the newest reply: sends the existing `/retry` command, as typing it would. */
fun ChatController.launchRetryFrom(session: ChatSession, message: ChatMessage): Job = onModel {
    if (!allows(session, message, ChatMessageAction.RETRY)) return@onModel
    submit("/retry", session)
}
