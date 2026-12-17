package tech.route.angelos.android.model

import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.TimelinePartKind
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.ToolCallState
import tech.route.angelos.android.core.ToolCallStatus
import tech.route.angelos.android.core.ToolRunHeader
import tech.route.angelos.android.core.ToolRunStep
import tech.route.angelos.android.core.assistantMessageFiles
import tech.route.angelos.android.core.timelineRows
import tech.route.angelos.android.core.toolCallState
import tech.route.angelos.android.core.toolRunHeader
import tech.route.angelos.android.core.userMessageFiles
import java.util.UUID

sealed interface TimelineEntry {
    val id: String
    val isPendingRequest: Boolean get() = false
}

data class ChatMessage(
    val role: Role,
    val text: String,
    val reasoning: String? = null,
    val operatorName: String? = null,
    val attachments: List<String> = emptyList(),
    val date: Double = nowSeconds(),
    val rowId: Long? = null,
    val files: List<MessageFile> = emptyList(),
    override val id: String = "message-${UUID.randomUUID()}",
    /** What this app sent with the message, in [attachments]' order; empty for history. */
    val sent: List<SentAttachment> = emptyList(),
    /**
     * A cron job's report the gateway copied into this chat (`cron_report` in the core): the job's
     * name. Shown as a reply, since it is the job's Markdown, not the owner speaking.
     */
    val cronJob: String? = null,
) : TimelineEntry {
    enum class Role { User, Assistant }

    internal fun pullingFiles(): ChatMessage {
        // The core's file extractors have no work without the corresponding marker.
        val found = when (role) {
            Role.Assistant -> {
                if ("MEDIA:" !in text) return this
                assistantMessageFiles(text)
            }
            Role.User -> userMessageFiles(text)
        }
        return if (found.files.isEmpty()) this else copy(text = found.text, files = found.files)
    }
}

/**
 * A file this app sent with a user message: its name and type, and for an image the private copy it
 * was sent from ([preview]), kept while the chat is open for the bubble's thumbnail.
 */
data class SentAttachment(
    val name: String,
    val mime: String,
    val bytes: Long = 0,
    val pages: Int = 0,
    val preview: java.io.File? = null,
)

data class ToolCall(
    override val id: String,
    val toolId: String,
    val name: String,
    val arguments: String,
    val context: String? = null,
    val preview: String? = null,
    val progressMessage: String? = null,
    val percent: Double? = null,
    val output: String? = null,
    val summary: String? = null,
    val inlineDiff: String? = null,
    val todos: List<TodoItem>? = null,
    val status: Status = Status.Running,
    val startedAt: Double = nowSeconds(),
    val finishedAt: Double? = null,
    val reportedDuration: Double? = null,
    val resultNotStored: Boolean = false,
) : TimelineEntry {
    enum class Status { Running, Completed, Interrupted }

    /** Unknown (null) when nothing measured it: a call loaded from history has no real start. */
    val duration: Double? get() = reportedDuration ?: finishedAt?.minus(startedAt)?.takeIf { it > 0 }
}

data class ApprovalRequest(
    val ref: SessionRef,
    val promptId: String,
    val command: String,
    val description: String,
    val choices: List<String>,
    val resolution: String? = null,
    val executionGeneration: Long? = null,
    val occurrence: Int = 0,
) : TimelineEntry {
    override val id get() = if (occurrence == 0) "approval-$promptId" else "approval-$promptId-$occurrence"

    fun supersededBy(generation: Long?) = generation != null && (executionGeneration == null || generation > executionGeneration)

    override val isPendingRequest get() = resolution == null

    companion object {
        const val SETTLED = "settled"
    }
}

data class ClarifyRequest(
    val ref: SessionRef,
    val requestId: String,
    val questions: List<ClarifyQuestion>,
    val batch: Boolean,
    val locked: Map<String, String> = emptyMap(),
    val resolution: Resolution? = null,
) : TimelineEntry {
    sealed interface Resolution {
        data class Submitted(val answers: Map<String, String>) : Resolution
        data object Cancelled : Resolution
        data object Settled : Resolution
    }

    override val id get() = "clarify-$requestId"
    override val isPendingRequest get() = resolution == null
}

/**
 * An answer to an [ApprovalRequest] or a [ClarifyRequest] that is on its way to the gateway, or one
 * that did not get there. The card waits while one is [Sending] and offers a [Failed] one again as it
 * was: an approval's [Failed.choice], a clarify's [Failed.answers] (`null`: skipped).
 */
sealed interface PromptAnswer {
    data class Sending(val choice: String? = null) : PromptAnswer
    data class Failed(
        val message: String,
        val choice: String? = null,
        val answers: Map<String, String>? = null,
    ) : PromptAnswer
}

data class SecureInputRequest(val ref: SessionRef, val requestId: String, val kind: Kind) {
    sealed interface Kind {
        data class Sudo(val command: String) : Kind
        data class Secret(val envVar: String, val prompt: String) : Kind
    }

    val id get() = "secure-$requestId"
    val title get() = when (kind) {
        is Kind.Sudo -> "Administrator password"
        is Kind.Secret -> kind.envVar.ifEmpty { "Secret required" }
    }
    val message get() = when (kind) {
        is Kind.Sudo ->
            "Review the command before entering your sudo password. Your password is sent to the agent running it and cached for this session."
        is Kind.Secret -> kind.prompt.ifEmpty { "Hermes needs a credential to continue." }
    }
    val placeholder get() = when (kind) {
        is Kind.Sudo -> "sudo password"
        is Kind.Secret -> kind.envVar.ifEmpty { "secret value" }
    }
    val command get() = (kind as? Kind.Sudo)?.command?.trim()

    fun canSend(value: String) = kind is Kind.Sudo || value.isNotEmpty()

    companion object {
        const val COMMAND_UNAVAILABLE =
            "This agent did not provide the command. Cancel if you cannot verify it in the conversation."
    }
}

data class UnansweredRequest(val requestId: String, val method: String) {
    val id get() = requestId
    val message get() =
        "Hermes is waiting for a $method answer this app can't give; open the chat in Hermes Desktop or Stop."
}

data class SideTaskAnswer(
    val kind: String,
    val taskId: String,
    val question: String?,
    val text: String,
    val date: Double = nowSeconds(),
    override val id: String = "side-${UUID.randomUUID()}",
) : TimelineEntry {
    val header get() = if (kind == "btw") {
        val quoted = question?.let { " \"$it\"" }.orEmpty()
        val task = if (taskId.isEmpty()) "" else " ($taskId)"
        "[btw$quoted$task]"
    } else {
        if (taskId.isEmpty()) "" else "[bg $taskId]"
    }
}

data class Notice(
    val kind: Kind,
    val text: String,
    override val id: String = "notice-${UUID.randomUUID()}",
    /** What follows a gateway notice's first line (the command, its output), shown on a tap. */
    val details: String? = null,
    val failure: tech.route.angelos.android.core.TurnFailure? = null,
) : TimelineEntry {
    /** Its look (core rule R12): [Stopped] is the app's own notice when the owner stops a turn. */
    enum class Kind { Info, Warning, Error, Stopped, ReviewSummary }
}

/** Reasoning the model wrote before a tool call, with no reply text of its own. */
val ChatMessage.isReasoningOnly: Boolean
    get() = role == ChatMessage.Role.Assistant && text.isBlank() && files.isEmpty() && !reasoning.isNullOrBlank()

/**
 * Consecutive tool calls shown as one collapsible item (core rule R2, `timelineRows`). [steps] holds
 * the calls in order and the reasoning-only messages between them: a model that thinks before every
 * call otherwise splits each run into single cards with a reasoning row between every pair, which on
 * a phone is a wall of rows. The first step is always a call.
 */
data class ToolCallGroup(val steps: List<TimelineEntry>) {
    val tools: List<ToolCall> = steps.filterIsInstance<ToolCall>()

    /** Keyed by the first call, so calls joining the run update the row in place. */
    val id get() = "tool-group-${tools.firstOrNull()?.id.orEmpty()}"
    val latest get() = tools.last()
    val count get() = tools.size

    /** The call of a run of one, drawn as a card of its own rather than a group of one. */
    val single get() = tools.singleOrNull()?.takeIf { steps.size == 1 }
    val isRunning get() = tools.any { it.status == ToolCall.Status.Running }

    /**
     * What the run's header shows (core rule R3, `toolRunHeader`): the call it names, its state and
     * total. [states] are the calls' states in order ([ToolCall.state]); [endsRunningTurn]: the run
     * is the last row of a turn still running, so it stays live while the model works past it.
     */
    fun header(states: List<ToolCallState>, endsRunningTurn: Boolean): ToolRunHeader = toolRunHeader(
        tools.mapIndexed { index, tool ->
            ToolRunStep(
                state = states.getOrElse(index) { tool.state(null, null) },
                durationSeconds = tool.duration?.takeUnless { tool.resultNotStored },
                percent = tool.percent,
            )
        },
        endsRunningTurn,
    )
}

/** What a call's card shows (core rule R4): running, done, failed or stopped. */
fun ToolCall.state(exitCode: Long?, errorText: String?): ToolCallState = toolCallState(
    when (status) {
        ToolCall.Status.Running -> ToolCallStatus.RUNNING
        ToolCall.Status.Completed -> ToolCallStatus.COMPLETED
        ToolCall.Status.Interrupted -> ToolCallStatus.INTERRUPTED
    },
    exitCode,
    errorText,
)

sealed interface TimelineItem {
    val id: String

    /**
     * The first thing Hermes said or did after the user's message (a reply, a thought, a run, a
     * prompt): its row carries the assistant's orb. Notices never do; they sit centred.
     */
    val opensTurn: Boolean

    data class Entry(val entry: TimelineEntry, override val opensTurn: Boolean = false) : TimelineItem {
        override val id get() = entry.id
    }
    data class ToolGroup(val group: ToolCallGroup, override val opensTurn: Boolean = false) : TimelineItem {
        override val id get() = group.id
    }

    /** When the item's turn began: a message's date, or the first call's start. */
    val date: Double?
        get() = when (this) {
            is Entry -> (entry as? ChatMessage)?.date
            // A call loaded from history keeps only its finish time; its start is the load time.
            is ToolGroup -> group.tools.first().let { minOf(it.startedAt, it.finishedAt ?: it.startedAt) }
        }

    companion object {
        /**
         * The rows of a timeline (core rule R2, `timelineRows`): each run of tool calls, with the
         * reasoning between them, becomes one [ToolGroup]; every other entry is its own row, in order.
         * Reasoning before a run's first call or after its last stays a row of its own.
         */
        fun grouped(entries: List<TimelineEntry>): List<TimelineItem> {
            val rows = timelineRows(entries.map { it.partKind })
            var awaitingOpener = true
            fun opens() = awaitingOpener.also { awaitingOpener = false }
            return rows.map { row ->
                val first = row.first.toInt()
                if (row.toolCalls > 0u) {
                    ToolGroup(ToolCallGroup(entries.subList(first, first + row.count.toInt()).toList()), opens())
                } else {
                    val entry = entries[first]
                    val opener = when (entry) {
                        is ChatMessage -> {
                            if (entry.role == ChatMessage.Role.User) {
                                awaitingOpener = true
                                false
                            } else {
                                opens()
                            }
                        }
                        is Notice -> false
                        else -> opens()
                    }
                    Entry(entry, opener)
                }
            }
        }

        private val TimelineEntry.partKind: TimelinePartKind
            get() = when {
                this is ToolCall -> TimelinePartKind.TOOL_CALL
                this is ChatMessage && isReasoningOnly -> TimelinePartKind.THOUGHT
                else -> TimelinePartKind.OTHER
            }

        /** Whether a live reply would be the first thing Hermes shows since the user's latest message. */
        fun awaitsTurnOpener(items: List<TimelineItem>): Boolean {
            for (item in items.asReversed()) {
                if (item.opensTurn) return false
                if (((item as? Entry)?.entry as? ChatMessage)?.role == ChatMessage.Role.User) return true
            }
            return true
        }

        /**
         * The replies that end their turn, which carry the actions row (README "Actions row": after the
         * turn ends, under its last reply): an assistant message with text that is the last row before
         * the next user message or the end. While [working], the last turn has not ended.
         */
        fun turnEndingReplies(items: List<TimelineItem>, working: Boolean): Set<String> = buildSet {
            items.forEachIndexed { index, item ->
                val message = (item as? Entry)?.entry as? ChatMessage ?: return@forEachIndexed
                if (message.role != ChatMessage.Role.Assistant || message.text.isBlank()) return@forEachIndexed
                val next = items.getOrNull(index + 1)
                val endsTurn = if (next == null) {
                    !working
                } else {
                    ((next as? Entry)?.entry as? ChatMessage)?.role == ChatMessage.Role.User
                }
                if (endsTurn) add(message.id)
            }
        }

        /** The chat's newest assistant reply with text: the one that offers Retry (core rule R7). */
        fun newestReplyId(entries: List<TimelineEntry>): String? = entries.lastOrNull {
            it is ChatMessage && it.role == ChatMessage.Role.Assistant && it.text.isNotBlank()
        }?.id
    }
}

internal fun nowSeconds(): Double = System.currentTimeMillis() / 1000.0
