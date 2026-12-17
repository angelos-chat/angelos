package tech.route.angelos.android.model

import tech.route.angelos.android.core.NoticeLevel
import tech.route.angelos.android.core.PendingSubmission
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.core.UsageInfo
import tech.route.angelos.android.core.cronReport
import tech.route.angelos.android.core.gatewayNotice
import tech.route.angelos.android.core.noticeLevel
import tech.route.angelos.android.core.reconcileStreamedReply
import tech.route.angelos.android.core.reconcileUnstreamedInterim
import java.util.UUID

/** The values a session row, tab and top bar care about. */
data class SessionMarks(
    val title: String?,
    val isRunning: Boolean,
    val pendingRequests: Int,
    val unread: Boolean,
    val secureInput: SecureInputRequest?,
    val info: SessionInfoUpdate = emptySessionInfo,
    val usage: UsageInfo? = null,
    val error: Boolean = false,
)

/** One session's transcript and live turn. The application model's dispatcher owns this reducer. */
internal class SessionState(
    var ref: SessionRef,
    var profile: String,
    var title: String? = null,
) {
    var entries: List<TimelineEntry> = emptyList()
        private set
    var streamingText = ""
        private set
    var streamingReasoning = ""
        private set
    var isRunning = false
        private set
    var info = emptySessionInfo
        private set
    /** The gateway's stored id for the session, when it reported one (project trees may list it). */
    var storedSessionId: String? = null
        private set
    var usage: UsageInfo? = null
        private set
    var pending: List<PendingSubmission> = emptyList()
        private set
    val queued get() = if (pending.any { it.status == "started" }) {
        pending.filter { it.status != "started" && it.status != "terminal" }
    } else {
        emptyList()
    }

    /**
     * Bubbles of prompts sent while a turn ran, by admission id. Each joins [entries] when its
     * prompt starts, so it follows the reply it waited for; one steered in or removed never shows.
     * Not in [entries], so never cached.
     */
    private val heldMessages = linkedMapOf<String, ChatMessage>()

    /** Only a prompt sent here entering the live transcript can resume following. Never cached. */
    var lastLocalPromptId: String? = null
        private set

    /** Some prompt of the user's was sent here: in the history, on its way, or held in the queue. */
    val hasUserPrompt get() = heldMessages.isNotEmpty() || entries.any { it is ChatMessage && it.role == ChatMessage.Role.User }
    var todos: List<TodoItem> = emptyList()
        private set
    var statusLine: String? = null
        private set
    var historyLoaded = false
        private set
    var olderCursor: String? = null
        private set
    var needsResync = false
        private set
    var unread = false
    var secureInputs: List<SecureInputRequest> = emptyList()
        private set
    var unansweredRequests: List<UnansweredRequest> = emptyList()
        private set
    var interrupted = false
    private var turnStreamedText = false

    /** [entries] are the on-device copy, shown until the live history loads. */
    var showsCache = false
        private set

    val pendingRequestCount
        get() = entries.count { it.isPendingRequest } + if (interrupted) 0 else secureInputs.size
    val runningTools get() = entries.filterIsInstance<ToolCall>().filter { it.status == ToolCall.Status.Running }
    val marks get() = SessionMarks(
        title, isRunning, pendingRequestCount, unread, if (interrupted) null else secureInputs.firstOrNull(),
        info = info, usage = usage, error = (entries.lastOrNull() as? Notice)?.kind == Notice.Kind.Error,
    )

    internal fun removeSecureInput(requestId: String) {
        secureInputs = secureInputs.filterNot { it.requestId == requestId }
    }

    /** preparedEntries may be built off-dispatcher before applying the authoritative snapshot. */
    fun load(
        snapshot: SessionSnapshot,
        includesMessages: Boolean,
        preparedEntries: List<TimelineEntry>? = null,
    ) {
        if (includesMessages) {
            entries = preparedEntries ?: entriesFrom(snapshot.messages)
            lastLocalPromptId = null
            historyLoaded = true
            showsCache = false
            streamingText = ""
            streamingReasoning = ""
            turnStreamedText = false
        }
        profile = snapshot.profile
        snapshot.storedSessionId?.takeIf { it.isNotEmpty() }?.let { storedSessionId = it }
        pending = snapshot.pending
        // The history has the prompts that ran; only those still waiting keep a held bubble.
        if (includesMessages) {
            val waiting = pending.filter { it.status == "queued" || it.status == "unknown" }
            heldMessages.keys.retainAll(waiting.mapTo(hashSetOf()) { it.admissionId })
        }
        info = info.mergedWith(snapshot.info)
        snapshot.info.title?.let { title = it }
        isRunning = snapshot.running
        needsResync = false
        interrupted = false
        // The history replaced the rows, cards included, and the core gives a card only once:
        // the ones the gateway still lists come back from the snapshot.
        if (includesMessages) snapshot.openPrompts.forEach(::apply)
    }

    /**
     * Shows [cached] while nothing live is here yet. The history stays unloaded, so the chat
     * cannot send until the live history replaces the copy.
     */
    fun showCached(cached: CachedTranscript): Boolean {
        if (historyLoaded || entries.isNotEmpty() || cached.entries.isEmpty()) return false
        entries = cached.entries
        showsCache = true
        if (title == null) title = cached.title
        return true
    }

    fun prepend(messages: List<TranscriptMessage>, cursor: String?) {
        entries = entriesFrom(messages) + entries
        olderCursor = cursor
    }

    /** Fills in a model the gateway did not report with the sidebar's own last-known value. */
    fun applyFallbackModel(model: String) {
        if (info.model == null) info = info.copy(model = model)
    }

    /** Records a setting the gateway accepted (`/yolo`, `/reasoning`) before its info event arrives. */
    fun updateInfo(transform: (SessionInfoUpdate) -> SessionInfoUpdate) {
        info = transform(info)
    }

    fun appendUserMessage(text: String, operatorName: String?, sent: List<SentAttachment> = emptyList()): ChatMessage {
        val message = ChatMessage(
            ChatMessage.Role.User, text, operatorName = operatorName, attachments = sent.map { it.name }, sent = sent,
        )
        addLocalPrompt(message)
        return message
    }

    private fun addLocalPrompt(message: ChatMessage) {
        entries = entries + message
        lastLocalPromptId = message.id
    }

    fun removeUserMessage(message: ChatMessage) {
        entries = entries.filterNot { it.id == message.id }
        if (lastLocalPromptId == message.id) lastLocalPromptId = null
    }

    /** A prompt queued behind the running turn: its bubble waits until it starts ([heldMessages]). */
    fun holdUserMessage(admissionId: String, text: String, operatorName: String?) {
        val message = ChatMessage(ChatMessage.Role.User, text, operatorName = operatorName)
        // The queue may already have said it started, before the receipt came back.
        if (pending.any { it.admissionId == admissionId && it.status == "started" }) {
            addLocalPrompt(message)
        } else {
            heldMessages[admissionId] = message
        }
    }

    /** A queued prompt removed here (`prompt.cancel`): it leaves the queue and never shows as sent. */
    fun removePending(admissionId: String) {
        pending = pending.filterNot { it.admissionId == admissionId }
        heldMessages.remove(admissionId)
    }

    /** A queued prompt steered into the running turn: no bubble of its own. */
    fun forgetHeldMessage(admissionId: String) {
        heldMessages.remove(admissionId)
    }

    /** A queued prompt's new text (`prompt.replace_queued`), until the gateway's queue says so too. */
    fun replacePendingText(admissionId: String, text: String) {
        pending = pending.map { if (it.admissionId == admissionId) it.copy(text = text) else it }
        heldMessages[admissionId]?.let { heldMessages[admissionId] = it.copy(text = text) }
    }

    private fun releaseHeldMessages(rows: List<PendingSubmission>) {
        if (heldMessages.isEmpty()) return
        val status = rows.associate { it.admissionId to it.status }
        for ((id, message) in heldMessages.toList()) {
            when (status[id]) {
                "started", "terminal" -> {
                    heldMessages.remove(id)
                    addLocalPrompt(message.copy(date = nowSeconds()))
                }
                // Gone from the queue without starting: steered or removed (here or elsewhere).
                null -> heldMessages.remove(id)
                else -> Unit
            }
        }
    }

    fun appendNotice(text: String, kind: Notice.Kind = Notice.Kind.Info) {
        entries = entries + Notice(kind, text)
    }

    fun approval(promptId: String): ApprovalRequest? =
        entries.lastOrNull { it is ApprovalRequest && it.promptId == promptId } as? ApprovalRequest

    fun resolveApproval(request: ApprovalRequest, choice: String) = update<ApprovalRequest>(request.id) {
        if (it.executionGeneration == request.executionGeneration) it.copy(resolution = choice) else it
    }

    fun resolveClarify(requestId: String, resolution: ClarifyRequest.Resolution) =
        update<ClarifyRequest>("clarify-$requestId") { it.copy(resolution = resolution) }

    fun lockClarify(requestId: String, questionId: String, answer: String) =
        update<ClarifyRequest>("clarify-$requestId") { it.copy(locked = it.locked + (questionId to answer)) }

    fun abandonTurn(note: String?, kind: Notice.Kind = Notice.Kind.Info) {
        flushStreaming()
        interruptRunningTools()
        isRunning = false
        statusLine = null
        note?.let { appendNotice(it, kind) }
    }

    fun apply(event: SessionEvent) {
        when (event) {
            is SessionEvent.MessageStart -> {
                flushStreaming()
                isRunning = true
                interrupted = false
                turnStreamedText = false
                statusLine = null
            }
            is SessionEvent.MessageDelta -> {
                isRunning = true
                streamingText += event.text
                turnStreamedText = true
            }
            is SessionEvent.Reasoning -> {
                streamingReasoning = if (event.channel == "available") event.text else streamingReasoning + event.text
            }
            is SessionEvent.MessageInterim -> {
                if (event.alreadyStreamed) {
                    adoptStreamingText(reconcileStreamedReply(streamingText, event.text))
                    flushStreaming()
                } else if (adoptStreamingText(reconcileUnstreamedInterim(streamingText, event.text))) {
                    // The gateway counted none of it as streamed, yet it is the segment shown here.
                    flushStreaming()
                } else if (event.text.isNotEmpty()) {
                    flushStreaming()
                    entries = entries + ChatMessage(ChatMessage.Role.Assistant, event.text).pullingFiles()
                    turnStreamedText = true
                }
            }
            is SessionEvent.MessageComplete -> {
                interrupted = false
                val text = event.text
                val reasoning = event.reasoning
                var finalShown = false
                if (!turnStreamedText && !text.isNullOrBlank()) {
                    streamingText = text
                    finalShown = true
                } else if (text != null) {
                    finalShown = adoptStreamingText(reconcileStreamedReply(streamingText, text))
                }
                if (streamingReasoning.isEmpty() && !reasoning.isNullOrEmpty()) streamingReasoning = reasoning
                flushStreaming()
                if (event.status == "interrupted" || event.status == "cancelled") interruptRunningTools()
                if (event.status == "error" || !event.error.isNullOrEmpty() || event.failureReason != null) {
                    if (!finalShown && !text.isNullOrBlank()) {
                        entries = entries + ChatMessage(ChatMessage.Role.Assistant, text).pullingFiles()
                    }
                    val card = tech.route.angelos.android.core.turnFailure(event.error, event.errorSurface, event.failureReason, text)
                    entries = entries + Notice(Notice.Kind.Error, card.body?.takeIf { it == event.error } ?: card.title, failure = card)
                }
                isRunning = false
                turnStreamedText = false
                statusLine = null
            }
            is SessionEvent.ToolGenerating -> {
                statusLine = if (event.name.isEmpty()) "Preparing a tool call…" else "Preparing ${event.name}…"
            }
            is SessionEvent.ToolStart -> {
                flushStreaming()
                isRunning = true
                statusLine = null
                val base = "tool-${event.toolId.ifEmpty { UUID.randomUUID().toString() }}"
                if (entries.any { it is ToolCall && it.id == base && it.status == ToolCall.Status.Running }) return
                entries = entries + ToolCall(
                    uniqueToolEntryId(base, entries), event.toolId, event.name, event.arguments, event.context, event.preview,
                )
            }
            is SessionEvent.ToolProgress -> updateTool(event.toolId, event.name) { tool ->
                tool.copy(progressMessage = event.message ?: tool.progressMessage, percent = event.percent ?: tool.percent)
            }
            is SessionEvent.ToolComplete -> {
                updateTool(event.toolId, event.name) {
                    it.copy(
                        output = event.output, summary = event.summary, inlineDiff = event.inlineDiff,
                        todos = event.todos, status = ToolCall.Status.Completed, finishedAt = nowSeconds(),
                        reportedDuration = event.durationS,
                    )
                }
                event.todos?.let { todos = it }
            }
            is SessionEvent.TodoUpdated -> todos = event.todos
            is SessionEvent.Status -> statusLine = event.text.ifEmpty { null }
            is SessionEvent.Title -> if (event.title.isNotEmpty()) title = event.title
            is SessionEvent.Usage -> usage = event.usage
            is SessionEvent.Info -> {
                info = info.mergedWith(event.info)
                event.info.title?.takeIf { it.isNotEmpty() }?.let { title = it }
                event.info.running?.let { running ->
                    if (!running && isRunning) {
                        flushStreaming()
                        statusLine = null
                    }
                    if (!running) interrupted = false
                    isRunning = running
                }
            }
            is SessionEvent.QueueUpdated -> {
                pending = event.pending.filterNot { it.status == "terminal" }
                releaseHeldMessages(event.pending)
            }
            // Another app sent it. Not flushed: a reply already streaming stays below it.
            is SessionEvent.OtherClientPrompt -> entries = entries + ChatMessage(ChatMessage.Role.User, event.text).pullingFiles()
            is SessionEvent.ApprovalRequested -> {
                val p = event.prompt
                val existing = approval(p.promptId)
                if (existing != null && !existing.supersededBy(p.executionGeneration)) return
                val request = ApprovalRequest(
                    ref, p.promptId, p.command, p.description, p.choices,
                    executionGeneration = p.executionGeneration, occurrence = (existing?.occurrence ?: -1) + 1,
                )
                if (existing != null && existing.isPendingRequest) {
                    update<ApprovalRequest>(existing.id) { request }
                } else {
                    appendPrompt(request)
                }
            }
            is SessionEvent.ClarifyRequested -> {
                val p = event.prompt
                appendPrompt(ClarifyRequest(ref, p.requestId, p.questions, p.batch, p.answers))
            }
            is SessionEvent.SudoRequested -> {
                val p = event.prompt
                addSecureInput(SecureInputRequest(ref, p.requestId, SecureInputRequest.Kind.Sudo(p.command)))
            }
            is SessionEvent.SecretRequested -> {
                val p = event.prompt
                addSecureInput(SecureInputRequest(ref, p.requestId, SecureInputRequest.Kind.Secret(p.envVar, p.prompt)))
            }
            is SessionEvent.ServerRequestUnsupported -> {
                if (unansweredRequests.none { it.requestId == event.requestId }) {
                    unansweredRequests = unansweredRequests + UnansweredRequest(event.requestId, event.method)
                }
            }
            is SessionEvent.SideTaskComplete -> {
                flushStreaming()
                entries = entries + SideTaskAnswer(event.kind, event.taskId, event.question, event.text)
            }
            is SessionEvent.PromptSettled -> {
                val id = event.promptId
                secureInputs = secureInputs.filterNot { it.requestId == id }
                unansweredRequests = unansweredRequests.filterNot { it.requestId == id }
                approval(id)?.takeIf { it.isPendingRequest }?.let { resolveApproval(it, ApprovalRequest.SETTLED) }
                update<ClarifyRequest>("clarify-$id") {
                    if (it.isPendingRequest) it.copy(resolution = ClarifyRequest.Resolution.Settled) else it
                }
            }
            SessionEvent.ReplayGap -> needsResync = true
            is SessionEvent.Notice -> if (event.text.isNotEmpty()) {
                // Core rule R12: the gateway's level word; never Stopped, which is this app's own.
                val kind = when (noticeLevel(event.level)) {
                    NoticeLevel.REVIEW_SUMMARY -> Notice.Kind.ReviewSummary
                    NoticeLevel.ERROR -> Notice.Kind.Error
                    NoticeLevel.WARNING -> Notice.Kind.Warning
                    NoticeLevel.INFO, NoticeLevel.STOPPED -> Notice.Kind.Info
                }
                val text = if (kind == Notice.Kind.ReviewSummary) {
                    tech.route.angelos.android.core.reviewSummaryText(event.text).display
                } else event.text
                if (text.isNotEmpty()) appendNotice(text, kind)
            }
            is SessionEvent.Error -> {
                flushStreaming()
                appendNotice(event.message, Notice.Kind.Error)
            }
            is SessionEvent.ModelConfirmationRequired, is SessionEvent.Other,
            is SessionEvent.Subagent, is SessionEvent.PreviewOpen, is SessionEvent.PreviewClose,
            is SessionEvent.AgentTerminalOutput, is SessionEvent.TerminalClose -> Unit
        }
    }

    private fun appendPrompt(request: TimelineEntry) {
        if (entries.any { it.id == request.id }) return
        flushStreaming()
        entries = entries + request
    }

    private fun addSecureInput(request: SecureInputRequest) {
        if (secureInputs.none { it.requestId == request.requestId }) secureInputs = secureInputs + request
    }

    /** The gateway's own text of the segment being streamed, from the core's rule
     *  (`reconcileStreamedReply`): whitespace the stream lost comes back. Whether there was one. */
    private fun adoptStreamingText(whole: String?): Boolean {
        if (whole == null) return false
        streamingText = whole
        return true
    }

    private fun flushStreaming() {
        val text = streamingText
        val reasoning = streamingReasoning
        streamingText = ""
        streamingReasoning = ""
        if (text.isBlank() && reasoning.isBlank()) return
        entries = entries + ChatMessage(
            ChatMessage.Role.Assistant, text.takeUnless { it.isBlank() }.orEmpty(), reasoning.takeUnless { it.isBlank() },
        ).pullingFiles()
    }

    private fun interruptRunningTools() {
        entries = entries.map { entry ->
            if (entry is ToolCall && entry.status == ToolCall.Status.Running) {
                entry.copy(status = ToolCall.Status.Interrupted, finishedAt = nowSeconds())
            } else {
                entry
            }
        }
    }

    private fun updateTool(toolId: String, name: String, transform: (ToolCall) -> ToolCall) {
        val index = entries.indexOfLast { entry ->
            entry is ToolCall && if (toolId.isEmpty()) {
                entry.status == ToolCall.Status.Running && (name.isEmpty() || entry.name == name)
            } else {
                entry.toolId == toolId
            }
        }
        if (index >= 0) replace(index, transform(entries[index] as ToolCall))
    }

    private inline fun <reified T : TimelineEntry> update(id: String, transform: (T) -> T) {
        val index = entries.indexOfFirst { it.id == id }
        val entry = entries.getOrNull(index) as? T ?: return
        replace(index, transform(entry))
    }

    private fun replace(index: Int, entry: TimelineEntry) {
        if (entries[index] != entry) entries = entries.toMutableList().apply { this[index] = entry }
    }

    companion object {
        fun entriesFrom(messages: List<TranscriptMessage>): List<TimelineEntry> = buildList {
            val usedToolIds = mutableSetOf<String>()
            for (row in messages) {
                if (row.displayKind == "hidden") continue
                if (row.displayKind == "compaction") {
                    add(Notice(Notice.Kind.Info, "Earlier messages were compacted."))
                    continue
                }
                // What the gateway wrote itself (a process ended, the model changed, …) is neither the
                // owner speaking nor a reply.
                val notice = if (row.role != "tool") gatewayNotice(row) else null
                if (notice != null) {
                    add(Notice(Notice.Kind.Info, notice.title, details = notice.details.ifEmpty { null }))
                    continue
                }
                val date = row.timestamp ?: nowSeconds()
                when (row.role) {
                    "user" -> {
                        // A cron job's report is the job's Markdown, not the owner speaking.
                        val report = cronReport(row.text)
                        val message = if (report != null) {
                            ChatMessage(ChatMessage.Role.Assistant, report.text, date = date, rowId = row.rowId, cronJob = report.jobName)
                        } else {
                            ChatMessage(ChatMessage.Role.User, row.text, date = date, rowId = row.rowId)
                        }
                        add(message.pullingFiles())
                    }
                    "assistant" -> if (row.text.isNotEmpty() || !row.reasoning.isNullOrEmpty()) {
                        add(
                            ChatMessage(ChatMessage.Role.Assistant, row.text, row.reasoning, date = date, rowId = row.rowId)
                                .pullingFiles(),
                        )
                    }
                    "tool" -> {
                        val base = "tool-${row.toolCallId ?: UUID.randomUUID()}"
                        val id = uniqueToolEntryId(base, usedToolIds::contains)
                        usedToolIds.add(id)
                        val resultNotStored = row.text.isEmpty() && row.inlineDiff == null
                        add(
                            ToolCall(
                                id, row.toolCallId.orEmpty(), row.toolName ?: "tool", row.toolArgs ?: "{}",
                                context = row.toolContext, inlineDiff = row.inlineDiff,
                                output = row.text.takeUnless { resultNotStored }, status = ToolCall.Status.Completed,
                                startedAt = date, finishedAt = date, resultNotStored = resultNotStored,
                            ),
                        )
                    }
                }
            }
        }

        private fun uniqueToolEntryId(base: String, entries: List<TimelineEntry>): String {
            val used = entries.mapTo(mutableSetOf()) { it.id }
            return uniqueToolEntryId(base, used::contains)
        }

        private fun uniqueToolEntryId(base: String, contains: (String) -> Boolean): String {
            if (!contains(base)) return base
            var count = 2
            while (contains("$base-$count")) count++
            return "$base-$count"
        }
    }
}

internal val emptySessionInfo = SessionInfoUpdate(
    model = null, provider = null, reasoningEffort = null, fast = null, serviceTier = null,
    approvalMode = null, yolo = null, running = null, title = null, cwd = null,
    profileName = null, contextLength = null,
)

private fun SessionInfoUpdate.mergedWith(update: SessionInfoUpdate) = SessionInfoUpdate(
    model = update.model ?: model,
    provider = update.provider ?: provider,
    reasoningEffort = update.reasoningEffort ?: reasoningEffort,
    fast = update.fast ?: fast,
    serviceTier = update.serviceTier ?: serviceTier,
    approvalMode = update.approvalMode ?: approvalMode,
    yolo = update.yolo ?: yolo,
    running = update.running ?: running,
    title = update.title ?: title,
    cwd = update.cwd ?: cwd,
    profileName = update.profileName ?: profileName,
    contextLength = update.contextLength ?: contextLength,
)
