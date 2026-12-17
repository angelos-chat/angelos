package tech.route.angelos.android.model

import tech.route.angelos.android.core.OpenChatPrompt
import tech.route.angelos.android.core.PendingPromptItem
import tech.route.angelos.android.core.PendingPromptKind
import tech.route.angelos.android.core.PromptNotice
import tech.route.angelos.android.core.PromptNoticeBoard
import tech.route.angelos.android.core.promptArrowDot

/** One chat the app holds and the prompts open in it: its pending cards and its sudo / secret prompt. */
data class ChatPrompts(
    val ref: SessionRef,
    val title: String,
    val entries: List<TimelineEntry>,
    val secureInput: SecureInputRequest? = null,
)

/**
 * A prompt waiting in a chat that is not on screen: the top toast says so, and a tap
 * opens [ref] with the card in [rowId] brought into view. The open chat's own prompts are answered
 * in their cards.
 */
data class ChatPromptNotice(val notice: PromptNotice, val ref: SessionRef, val rowId: String)

/** One open prompt of a chat: what the core board and the scroll arrow read. */
data class OpenPrompt(val kind: PendingPromptKind, val promptId: String, val generation: Long?, val rowId: String)

/**
 * The notices for the prompts of every chat the app holds. The core's [PromptNoticeBoard] picks them
 * (chats on screen get none), orders them (newest first), keeps one per prompt across replays and
 * newer generations, and gives each its tone; this only adapts the app's types (iOS
 * `ChatPromptNotices`).
 */
object ChatPromptNotices {
    /** The board's id for a chat. */
    fun chatId(ref: SessionRef): String = "${ref.gatewayId}\u001f${ref.sessionId}"

    /** The open prompts of [chat], in thread order, then its sudo / secret prompt. */
    fun open(chat: ChatPrompts): List<OpenPrompt> = open(chat.entries, chat.secureInput)

    fun open(entries: List<TimelineEntry>, secureInput: SecureInputRequest?): List<OpenPrompt> =
        entries.mapNotNull { entry ->
            if (!entry.isPendingRequest) return@mapNotNull null
            when (entry) {
                is ApprovalRequest -> OpenPrompt(PendingPromptKind.APPROVAL, entry.promptId, entry.executionGeneration, entry.id)
                is ClarifyRequest -> OpenPrompt(PendingPromptKind.CLARIFY, entry.requestId, null, entry.id)
                else -> null
            }
        } + listOfNotNull(
            secureInput?.let {
                val kind = if (it.kind is SecureInputRequest.Kind.Sudo) PendingPromptKind.SUDO else PendingPromptKind.SECRET
                OpenPrompt(kind, it.requestId, null, it.id)
            },
        )

    /** The notices for [chats] outside the chats on screen ([visible]), newest first. */
    fun notices(board: PromptNoticeBoard, chats: List<ChatPrompts>, visible: Set<SessionRef>): List<ChatPromptNotice> {
        val prompts = mutableListOf<OpenChatPrompt>()
        val lookup = mutableMapOf<Triple<String, String, Long?>, Pair<SessionRef, String>>()
        for (chat in chats) {
            val id = chatId(chat.ref)
            for (prompt in open(chat)) {
                prompts += OpenChatPrompt(id, chat.title, prompt.promptId, prompt.kind, prompt.generation)
                lookup[Triple(id, prompt.promptId, prompt.generation)] = chat.ref to prompt.rowId
            }
        }
        return board.update(prompts, visible.map(::chatId)).mapNotNull { notice ->
            val (ref, row) = lookup[Triple(notice.chatId, notice.promptId, notice.executionGeneration)] ?: return@mapNotNull null
            ChatPromptNotice(notice, ref, row)
        }
    }

    /**
     * Whether the open chat's scroll arrow wears its amber dot: one
     * of its prompts' cards ([OpenPrompt.rowId]) is not among the rows on screen.
     */
    fun arrowDot(prompts: List<OpenPrompt>, visibleRows: Set<String>): Boolean =
        promptArrowDot(prompts.map { PendingPromptItem(it.kind, it.rowId in visibleRows) })
}
