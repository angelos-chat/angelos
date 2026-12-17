package tech.route.angelos.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import tech.route.angelos.android.core.TurnFailureAction
import tech.route.angelos.android.core.TurnFailureKind
import tech.route.angelos.android.core.turnResetLine
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ChatMessageAction
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.TimelineFollowState
import tech.route.angelos.android.designsystem.JetBrainsMonoFontFamily
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ApprovalRequest
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatPromptNotices
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.ClarifyRequest
import tech.route.angelos.android.model.DayPart
import tech.route.angelos.android.model.Notice
import tech.route.angelos.android.model.SecureInputRequest
import tech.route.angelos.android.model.SideTaskAnswer
import tech.route.angelos.android.model.StreamingMessage
import tech.route.angelos.android.model.TimelineEntry
import tech.route.angelos.android.model.TimelineFollow
import tech.route.angelos.android.model.TimelineItem
import tech.route.angelos.android.model.ToolCall
import tech.route.angelos.android.model.ToolCallGroup
import tech.route.angelos.android.model.messageActions
import tech.route.angelos.android.platform.copyToClipboard
import java.util.Calendar
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

// The open chat's thread (sketch-chat README §2): the owner's bubbles, full-width replies under
// the turn header, the live row, and what floats over the thread's bottom edge.

/** Between two turns (and around a notice); between the parts of one turn it is [PART_GAP]. */
private val TURN_GAP = 18.dp
private val PART_GAP = 10.dp

/** The owner's bubble leaves this much at the leading edge. */
private val BUBBLE_LEADING_ROOM = 48.dp

/** The timeline owns the scroll action, but the composer owns its position. */
internal class LatestButtonSlot {
    var content by mutableStateOf<(@Composable () -> Unit)?>(null)

    @Composable
    fun Overlay(modifier: Modifier) {
        // Draw upwards from the surface without taking space from the transcript.
        Box(modifier.layout { measurable, constraints ->
            val button = measurable.measure(constraints)
            layout(button.width, 0) { button.place(0, ComposerTopInset.roundToPx() - button.height) }
        }) { content?.invoke() }
    }
}

@Composable
internal fun FollowingTimeline(
    streaming: StateFlow<StreamingMessage>,
    transcript: ChatTranscript,
    secureInput: SecureInputRequest?,
    modifier: Modifier,
    working: Boolean = false,
    onOpenProcesses: () -> Unit = {},
    actions: TimelineActions = remember { TimelineActions() },
    /** The sudo / secret sheet is hidden ([SecureInputPresentation]): the pending bar opens it. */
    secureInputHidden: Boolean = false,
    onShowSecureInput: () -> Unit = {},
    /** Skip on the thread's sudo / secret card: an empty answer, as the sheet's Cancel. */
    onSkipSecureInput: () -> Unit = {},
    /** A prompt's row (`ChatPromptNotice.rowId`) to bring into view, from a tapped notice; [onRevealed] once it is, or is gone. */
    revealRow: String? = null,
    onRevealed: () -> Unit = {},
    composerButton: LatestButtonSlot? = null,
) {
    val list = rememberLazyListState()
    // Whether new text pulls the thread down, and whether rows came while it did not (core rule R5,
    // `timelineFollow`): only the reader's own scrolling, the button or pill and the owner's own
    // message change it, never new text arriving.
    var follow by remember { mutableStateOf(TimelineFollowState(following = true, unseenRows = false)) }
    // Runs of tool calls are one row each; regrouped only when the entries change, not per chunk.
    val items = remember(transcript.entries) { TimelineItem.grouped(transcript.entries) }
    val scope = rememberCoroutineScope()
    val reduce = LocalReduceMotion.current
    var jumping by remember { mutableStateOf(false) }
    LaunchedEffect(list) {
        // Exclude the button animation from reader scrolls, including its final settling frame.
        var wasScrolling = false
        var last = list.scrollPosition()
        snapshotFlow { (list.isScrollInProgress && !jumping) to list.scrollPosition() }
            .collect { (scrolling, position) ->
                if (!jumping && (scrolling || wasScrolling) && position != last) {
                    follow = TimelineFollow.afterUserScroll(follow, towardEarlier = position < last, atEnd = !list.canScrollForward)
                }
                last = position
                wasScrolling = scrolling
            }
    }
    // A user row can also come from a peer or a history refresh. Seed on entry so reopening
    // a running turn never replays its send.
    var presentedPrompt by remember { mutableStateOf(transcript.lastLocalPromptId) }
    LaunchedEffect(transcript.lastLocalPromptId) {
        val prompt = transcript.lastLocalPromptId
        if (prompt != null && prompt != presentedPrompt) follow = TimelineFollow.ownMessageAdded(follow)
        presentedPrompt = prompt
    }
    // Rows the reader has not seen: a new row, or the reply starting to stream (its text growing is
    // not a new row).
    val streamStarted by remember(streaming) {
        streaming.map { it.text.isNotEmpty() || it.reasoning.isNotEmpty() }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(streaming.value.text.isNotEmpty() || streaming.value.reasoning.isNotEmpty())
    val rows = items.size + if (streamStarted) 1 else 0
    val rowsBefore = remember { intArrayOf(rows) }
    LaunchedEffect(rows) {
        if (rows > rowsBefore[0]) follow = TimelineFollow.rowsAdded(follow)
        rowsBefore[0] = rows
    }
    LaunchedEffect(list, transcript, streaming, secureInput) {
        // The viewport shrinks when the composer grows, attachments stage or the keyboard opens:
        // a timeline that was following keeps its end in view then too.
        val scroll = snapshotFlow { Triple(list.isScrollInProgress || jumping, follow.following, list.layoutInfo.viewportSize.height) }
        combine(streaming, scroll) { _, (scrolling, shouldFollow) -> scrolling to shouldFollow }
            .collect { (scrolling, shouldFollow) ->
                if (shouldFollow && !scrolling) {
                    // The small last item also follows replies taller than the viewport.
                    list.requestScrollToItem(items.size + 1)
                }
            }
    }

    // The rows of this chat's own prompts, and whether one is out of view: the scroll arrow wears a
    // dot then (core `prompt_arrow_dot`). The sudo / secret card is in the live row.
    val prompts = remember(transcript.entries, secureInput) { ChatPromptNotices.open(transcript.entries, secureInput) }
    val promptOutOfView by remember(list, prompts) {
        derivedStateOf {
            if (prompts.isEmpty()) return@derivedStateOf false
            val rows = list.layoutInfo.visibleItemsInfo.mapNotNullTo(HashSet()) { it.key as? String }
            if (LIVE_ROW in rows) secureInput?.let { rows += it.id }
            ChatPromptNotices.arrowDot(prompts, rows)
        }
    }
    // A notice tapped elsewhere opened this chat: bring its card to the middle of the thread once
    // the history holds it, as a reader scrolling up to it would.
    LaunchedEffect(revealRow, items, secureInput, transcript.loading) {
        val row = revealRow ?: return@LaunchedEffect
        val index = if (row == secureInput?.id) items.size else items.indexOfFirst { it.id == row }
        if (index < 0) {
            // Answered or settled before the chat read it: nothing to bring back.
            if (!transcript.loading && items.isNotEmpty()) onRevealed()
            return@LaunchedEffect
        }
        val atBottom = index == items.size || (index == items.lastIndex && secureInput == null && !streamStarted)
        if (!atBottom) {
            follow = TimelineFollow.afterUserScroll(follow, towardEarlier = true, atEnd = false)
        }
        jumping = true
        try {
            if (atBottom) {
                if (reduce) list.scrollToItem(items.size + 1) else list.animateScrollToItem(items.size + 1)
            } else {
                val offset = -list.layoutInfo.viewportSize.height / 3
                if (reduce) list.scrollToItem(index, offset) else list.animateScrollToItem(index, offset)
            }
        } finally {
            jumping = false
        }
        if (atBottom || !list.canScrollForward) {
            follow = TimelineFollow.afterUserScroll(follow, towardEarlier = false, atEnd = true)
        }
        // Not when new rows cancelled the scroll: the effect runs again with them.
        onRevealed()
    }

    val latest: @Composable () -> Unit = {
        AnimatedVisibility(
            modifier = Modifier.drawWithContent {
                val room = 24.dp.toPx()
                clipRect(-room, -room, size.width + room, size.height) {
                    this@drawWithContent.drawContent()
                }
            },
            visible = !follow.following,
            enter = if (reduce) fadeIn(Motion.reducedFade()) else slideInVertically(Motion.spring()) { it } + fadeIn(Motion.smooth()),
            exit = if (reduce) fadeOut(Motion.reducedFade()) else slideOutVertically(Motion.spring()) { it } + fadeOut(Motion.smooth(Motion.MICRO_MS)),
        ) {
            ScrollToLatest(
                unseen = follow.unseenRows,
                promptWaiting = promptOutOfView,
                onClick = {
                    scope.launch {
                        if (jumping) return@launch
                        jumping = true
                        follow = TimelineFollow.jumpedToLatest(follow)
                        try {
                            if (reduce) list.scrollToItem(items.size + 1) else list.animateScrollToItem(items.size + 1)
                        } finally {
                            jumping = false
                        }
                    }
                },
            )
        }
    }
    val markdownCache = remember { MarkdownCache() }
    val toolCache = remember { ToolPresentationCache() }
    val previewCache = remember { MessagePreviewCache() }
    // Before the rows compose: a row appended now arrives moving (spec §7.9).
    val arrivals = remember { TimelineArrivals() }
    remember(transcript.entries) { arrivals.update(transcript.entries) }
    val thoughtTimes = remember { ThoughtTimes() }
    CompositionLocalProvider(
        LocalMarkdownCache provides markdownCache,
        LocalToolPresentationCache provides toolCache,
        LocalTimelineActions provides actions,
        LocalMessagePreviews provides previewCache,
        LocalTimelineArrivals provides arrivals,
        LocalThoughtTimes provides thoughtTimes,
    ) {
        Box(modifier) {
            Timeline(
                list, items, transcript, streaming, secureInput, working, onOpenProcesses,
                secureInputHidden, onShowSecureInput, onSkipSecureInput, Modifier.fillMaxSize(),
            )
            if (composerButton == null) {
                Box(Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp)) { latest() }
            } else {
                val current by androidx.compose.runtime.rememberUpdatedState(latest)
                androidx.compose.runtime.DisposableEffect(composerButton) {
                    composerButton.content = { current() }
                    onDispose { composerButton.content = null }
                }
            }
        }
    }
}

/** The thread's live row (status, the sudo / secret card, the streaming reply). */
private const val LIVE_ROW = "chat-live-content"

/** Where the list is, in one number that grows toward the end: the first visible row and how far into it. */
private fun LazyListState.scrollPosition(): Long = firstVisibleItemIndex * 1_000_000_000L + firstVisibleItemScrollOffset

/**
 * Away from the newest message (README §2 Scroll): a 36 round arrow on SURFACE_ALT, or, when rows
 * came while the reader was away, a "New messages" pill in the same fill. A finger gets 48 either way.
 */
@Composable
private fun ScrollToLatest(unseen: Boolean, promptWaiting: Boolean, onClick: () -> Unit) {
    val colors = AngelosTheme.colors
    Box {
        ScrollToLatestButton(unseen, promptWaiting, onClick)
        // One of this chat's prompts is out of view: an amber dot.
        if (promptWaiting) {
            Box(
                Modifier.align(Alignment.TopEnd).size(10.dp)
                    .background(colors.warning, CircleShape)
                    .border(2.dp, colors.surfaceAlt, CircleShape)
                    .testTag("scroll-prompt-dot"),
            )
        }
    }
}

@Composable
private fun ScrollToLatestButton(unseen: Boolean, promptWaiting: Boolean, onClick: () -> Unit) {
    val colors = AngelosTheme.colors
    val shadow = if (colors.isDark) 6.dp else 4.dp
    if (unseen) {
        Surface(
            onClick = onClick,
            shape = RoundedCornerShape(50),
            color = colors.surfaceAlt,
            contentColor = colors.text,
            border = BorderStroke(1.dp, colors.border),
            shadowElevation = shadow,
            modifier = Modifier.height(34.dp).testTag("new-messages-pill"),
        ) {
            Row(
                Modifier.height(34.dp).padding(horizontal = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(painterResource(R.drawable.ic_mono_arrow_down), null, Modifier.size(15.dp))
                val words = stringResource(R.string.chat_new_messages)
                val label = if (promptWaiting) stringResource(R.string.chat_scroll_prompt_waiting, words) else words
                Text(
                    words,
                    Modifier.semantics { contentDescription = label },
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                    maxLines = 1,
                )
            }
        }
    } else {
        val arrow = stringResource(R.string.chat_scroll_to_bottom)
        val label = if (promptWaiting) stringResource(R.string.chat_scroll_prompt_waiting, arrow) else arrow
        Surface(
            onClick = onClick,
            shape = CircleShape,
            color = colors.surfaceAlt,
            contentColor = colors.text,
            border = BorderStroke(1.dp, colors.border),
            shadowElevation = shadow,
            modifier = Modifier.size(36.dp)
                .semantics { contentDescription = label }.testTag("scroll-to-bottom"),
        ) {
            Box(contentAlignment = Alignment.Center) {
                Icon(painterResource(R.drawable.ic_mono_arrow_down), null, Modifier.size(16.dp))
            }
        }
    }
}

@Composable
private fun Timeline(
    list: LazyListState,
    items: List<TimelineItem>,
    transcript: ChatTranscript,
    streaming: StateFlow<StreamingMessage>,
    secureInput: SecureInputRequest?,
    working: Boolean,
    onOpenProcesses: () -> Unit,
    secureInputHidden: Boolean,
    onShowSecureInput: () -> Unit,
    onSkipSecureInput: () -> Unit,
    modifier: Modifier,
) {
    val waits = secureInput != null || transcript.unansweredRequests.isNotEmpty() ||
        items.any { (it as? TimelineItem.Entry)?.entry?.isPendingRequest == true }
    val endsOnTools = items.lastOrNull() is TimelineItem.ToolGroup
    val liveOpensTurn = remember(items) { TimelineItem.awaitsTurnOpener(items) }
    val lastUser = remember(items) { items.indexOfLast { it.isUserMessage } }
    val turnEnding = remember(items, working) { TimelineItem.turnEndingReplies(items, working) }
    val newestReply = remember(transcript.entries) { TimelineItem.newestReplyId(transcript.entries) }
    val arrivals = LocalTimelineArrivals.current
    LazyColumn(
        state = list,
        modifier = modifier.fillMaxWidth().testTag("chat-timeline"),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 14.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        itemsIndexed(items, key = { _, item -> item.id }, contentType = { _, item -> item.contentType }) { index, item ->
            // Taken once, by the row's first composition: scrolled back into view, it stays still.
            val arrival = remember(item.id) {
                when (item) {
                    is TimelineItem.Entry -> arrivals?.take(item.entry.id)
                    // The run moves only if its first call is new; the calls after it are claimed too.
                    is TimelineItem.ToolGroup -> {
                        val tools = item.group.tools
                        val first = tools.firstOrNull()?.let { arrivals?.take(it.id) }
                        for (tool in tools.drop(1)) arrivals?.take(tool.id)
                        first
                    }
                }
            }
            // A turn, and a notice, stand off from what came before; a turn's parts sit closer.
            val review = ((item as? TimelineItem.Entry)?.entry as? Notice)?.kind == Notice.Kind.ReviewSummary
            val gap = when {
                index == 0 || review -> 0.dp
                item.isUserMessage || item.opensTurn || item.isNotice -> TURN_GAP - 6.dp
                else -> PART_GAP - 6.dp
            }
            val rowModifier = if (review) Modifier.arrive(arrival, fadeOnly = true) else Modifier.padding(top = gap).arrive(arrival)
            val liveTurn = working && index > lastUser
            CompositionLocalProvider(LocalTurnWaiting provides (waits && index > lastUser), LocalTurnError provides (index > lastUser && LocalBotAttribution.current?.error == true)) {
                when (item) {
                    // The entry itself, not its wrapper, so an unchanged row skips when the run regroups.
                    is TimelineItem.Entry -> EntryRow(
                        item.entry, item.opensTurn, liveTurn, onOpenProcesses,
                        actionsRow = item.entry.id in turnEnding, newestReply = item.entry.id == newestReply,
                        modifier = rowModifier,
                    )
                    is TimelineItem.ToolGroup -> {
                        // The run the working turn ends on stands for the turn until a reply streams (macOS
                        // `trailingRunningGroupId`): it stays live and carries the status line.
                        val trailing = working && item === items.last() && streaming.isIdle()
                        AssistantRow(item.opensTurn, liveTurn, rowModifier) {
                            ToolGroupCard(
                                item.group,
                                trailingStatusLine = if (trailing) transcript.statusLine else null,
                                turnIsRunning = trailing,
                                onOpenProcesses = onOpenProcesses,
                            )
                        }
                    }
                }
            }
        }
        item(key = LIVE_ROW) {
            CompositionLocalProvider(LocalTurnWaiting provides waits) {
                val stream by streaming.collectAsStateWithLifecycle()
                val streamed = stream.reasoning.isNotEmpty() || stream.text.isNotEmpty()
                val sawIdle = remember { booleanArrayOf(false) }
                if (!streamed) sawIdle[0] = true
                val waitsOnPrompt = (items.lastOrNull() as? TimelineItem.Entry)?.entry?.isPendingRequest == true
                // "Thinking" while nothing has streamed; a run of tools, or a card the turn waits on,
                // already shows where the turn is.
                val thinking = liveOpensTurn && working && !streamed && !endsOnTools && !waitsOnPrompt && secureInput == null &&
                    transcript.unansweredRequests.isEmpty()
                // When the turn began thinking: the reasoning that follows keeps counting from it.
                val since = remember { longArrayOf(0L) }
                if ((thinking || (streamed && stream.text.isEmpty())) && since[0] == 0L) since[0] = System.currentTimeMillis()
                if (!thinking && !streamed) since[0] = 0L
                val statusLine = transcript.statusLine?.takeIf { it.isNotBlank() }
                Column(Modifier.padding(top = if (items.isEmpty()) 0.dp else PART_GAP - 6.dp), verticalArrangement = Arrangement.spacedBy(PART_GAP)) {
                    if (!thinking && !(working && endsOnTools && !streamed) && statusLine != null) {
                        AssistantRow(opensTurn = false, turnRunning = false) { QuietLine(statusLine) }
                    }
                    secureInput?.let { request ->
                        AssistantRow(opensTurn = liveOpensTurn, turnRunning = working) {
                            SecurePromptCard(request, hidden = secureInputHidden, onEnter = onShowSecureInput, onSkip = onSkipSecureInput)
                        }
                    }
                    for ((index, request) in transcript.unansweredRequests.withIndex()) {
                        AssistantRow(opensTurn = index == 0 && liveOpensTurn && !streamed && secureInput == null, turnRunning = false) {
                            QuietLine(stringResource(R.string.chat_waiting_for_request, request.method))
                        }
                    }
                    if (streamed) {
                        // Hermes' block rises in as it starts (spec §7.9); a chat opened mid-reply shows it still.
                        val rise = remember { if (sawIdle[0]) Arrival.Rise else null }
                        AssistantRow(opensTurn = liveOpensTurn && secureInput == null, turnRunning = working, modifier = Modifier.arrive(rise)) {
                            ReplyContent(
                                text = stream.text,
                                reasoning = stream.reasoning,
                                streaming = true,
                                reasoningSinceMs = since[0].takeIf { it > 0L },
                            )
                        }
                    } else if (thinking) {
                        val rise = remember { Arrival.Rise }
                        AssistantRow(true, true, Modifier.arrive(rise), thinkingSince = since[0], statusLine = statusLine) {}
                    }
                }
            }
        }
        item(key = "chat-bottom-anchor") { Spacer(Modifier.height(1.dp)) }
    }
}

/** Whether nothing streams; read by the last row only, and it changes once per segment, not per chunk. */
@Composable
private fun StateFlow<StreamingMessage>.isIdle(): Boolean {
    val idle = remember(this) { map { it.text.isEmpty() && it.reasoning.isEmpty() }.distinctUntilChanged() }
    return idle.collectAsStateWithLifecycle(value.text.isEmpty() && value.reasoning.isEmpty()).value
}

private val TimelineItem.isUserMessage: Boolean
    get() = ((this as? TimelineItem.Entry)?.entry as? ChatMessage)?.role == ChatMessage.Role.User

private val TimelineItem.isNotice: Boolean
    get() = (this as? TimelineItem.Entry)?.entry is Notice

private val TimelineItem.contentType: String
    get() = when (this) {
        is TimelineItem.ToolGroup -> "tools"
        is TimelineItem.Entry -> when (val entry = entry) {
            is ChatMessage -> if (entry.role == ChatMessage.Role.User) "user" else "reply"
            is Notice -> "notice"
            else -> "status"
        }
    }

@Composable
private fun EntryRow(
    entry: TimelineEntry,
    opensTurn: Boolean,
    liveTurn: Boolean,
    onOpenProcesses: () -> Unit,
    actionsRow: Boolean,
    newestReply: Boolean,
    modifier: Modifier = Modifier,
) {
    when (entry) {
        is ChatMessage -> if (entry.role == ChatMessage.Role.User) {
            UserMessageRow(entry, modifier)
        } else {
            AssistantRow(opensTurn, liveTurn, modifier) {
                ReplyContent(
                    text = entry.text,
                    reasoning = entry.reasoning,
                    files = entry.files,
                    cronJob = entry.cronJob,
                    actions = if (actionsRow) ({ ReplyActionsRow(entry, newestReply) }) else null,
                )
            }
        }
        is Notice -> if (entry.kind == Notice.Kind.ReviewSummary) {
            ReviewSummaryLine(entry, modifier)
        } else Box(modifier.fillMaxWidth(), contentAlignment = Alignment.Center) { NoticeCapsule(entry) }
        // Grouping makes every call part of a run; a lone entry still draws as one.
        is ToolCall -> AssistantRow(opensTurn, liveTurn, modifier) {
            ToolGroupCard(ToolCallGroup(listOf(entry)), onOpenProcesses = onOpenProcesses)
        }
        is ApprovalRequest -> AssistantRow(opensTurn, liveTurn, modifier) { ApprovalCard(entry) }
        is ClarifyRequest -> AssistantRow(opensTurn, liveTurn, modifier) { ClarifyCard(entry) }
        is SideTaskAnswer -> AssistantRow(opensTurn, liveTurn, modifier) { SideTaskCard(entry) }
    }
}

/**
 * Hermes' part of a turn, on the window with no bubble (README §2 Assistant reply): a cron job's
 * caption, the reasoning, the Markdown, the files, and, once the turn ended, the actions row.
 */
@Composable
private fun ReplyContent(
    text: String,
    reasoning: String?,
    files: List<MessageFile> = emptyList(),
    streaming: Boolean = false,
    cronJob: String? = null,
    reasoningSinceMs: Long? = null,
    actions: (@Composable () -> Unit)? = null,
) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(PART_GAP)) {
        if (cronJob != null) CronCaption(cronJob)
        if (!reasoning.isNullOrEmpty()) {
            // Thinking with its latest line until the reply itself starts streaming.
            ReasoningBlock(reasoning, streaming = streaming && text.isEmpty(), startedAtMs = reasoningSinceMs)
        }
        // Whether the reply's text began while it was shown (it thought first).
        val awaitedText = remember { booleanArrayOf(false) }
        if (text.isEmpty()) awaitedText[0] = true
        if (text.isNotEmpty()) {
            ChatMarkdownReply(text, streaming = streaming, fadeFirst = streaming && awaitedText[0])
        }
        if (files.isNotEmpty()) MessageFileList(files)
        actions?.let { Box(Modifier.offset(y = (-4).dp)) { it() } }
    }
}

/** "Cron · job" with a clock, MUTED, above a cron job's report. */
@Composable
private fun CronCaption(job: String) {
    val colors = AngelosTheme.colors
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Icon(painterResource(R.drawable.ic_mono_clock), null, Modifier.size(14.dp), tint = colors.muted)
        Text(
            "Cron · $job",
            style = MaterialTheme.typography.labelMedium,
            color = colors.muted,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/**
 * Under the reply that ends a turn (toggle 3): Copy · Retry (the newest reply
 * only, sending `/retry`) · Branch, then the time in FAINT. Words only, 36 high, in line with the
 * reply's text; each keeps a finger's 48 dp. What it offers is the core's (rule R7).
 */
@Composable
private fun ReplyActionsRow(message: ChatMessage, newestReply: Boolean) {
    val actions = LocalTimelineActions.current
    val offered = messageActions(message, idle = actions.idle, connected = actions.connected, newestReply = newestReply)
    val context = LocalContext.current
    val colors = AngelosTheme.colors
    val time = remember(message.date) { messageTime(context, message.date) }
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_500)
            copied = false
        }
    }
    val copyLabel = stringResource(R.string.chat_message_copy)
    Row(
        Modifier.offset(x = (-8).dp).testTag("reply-actions"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (ChatMessageAction.COPY in offered) {
            ActionWord(stringResource(if (copied) R.string.chat_copied else R.string.chat_message_copy), "reply-copy") {
                copyToClipboard(context, copyLabel, message.text)
                copied = true
            }
        }
        if (ChatMessageAction.RETRY in offered) {
            ActionWord(stringResource(R.string.chat_retry), "reply-retry") { actions.onRetry(message) }
        }
        if (ChatMessageAction.BRANCH in offered) {
            ActionWord(stringResource(R.string.chat_reply_branch), "reply-branch") { actions.onBranch(message) }
        }
        if (time != null) {
            Text(
                time,
                Modifier.padding(horizontal = 8.dp),
                style = MaterialTheme.typography.labelMedium.copy(fontSize = MaterialTheme.typography.labelLarge.fontSize * 13f / 14f, fontFeatureSettings = "tnum", fontWeight = FontWeight.Normal),
                color = colors.faint,
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun ActionWord(label: String, tag: String, onClick: () -> Unit) {
    val colors = AngelosTheme.colors
    Box(
        Modifier
            .heightIn(min = 48.dp)
            .clip(RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp)
            .testTag(tag),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            Modifier.heightIn(min = 36.dp).padding(vertical = 9.dp),
            style = MaterialTheme.typography.labelLarge.copy(fontSize = MaterialTheme.typography.labelLarge.fontSize * 13f / 14f, fontWeight = FontWeight.Medium),
            color = colors.muted,
            maxLines = 1,
        )
    }
}

/**
 * The owner's message (README §2 User message): what was sent with it above, trailing; then the
 * bubble, plain text as typed, SURFACE_ALT with its corner by the composer tucked in (spec §7.3).
 * Not selectable: a long press opens Copy · Rewind to here… · Branch from here.
 */
@Composable
private fun UserMessageRow(message: ChatMessage, modifier: Modifier = Modifier) {
    Column(
        modifier.fillMaxWidth().padding(start = BUBBLE_LEADING_ROOM),
        horizontalAlignment = Alignment.End,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        // What this app sent: a thumbnail or a name and type card, never a gateway path.
        if (message.sent.isNotEmpty()) {
            for (file in message.sent) SentAttachmentCard(file)
        } else {
            for (attachment in message.attachments) {
                val name = attachment.substringAfterLast('/').substringAfterLast('\\')
                if (name.isNotBlank()) SentNameCard(name)
            }
        }
        if (message.files.isNotEmpty()) MessageFileList(message.files, alignEnd = true)
        if (message.text.isNotEmpty()) UserBubble(message)
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun UserBubble(message: ChatMessage) {
    val actions = LocalTimelineActions.current
    val colors = AngelosTheme.colors
    val haptics = LocalHapticFeedback.current
    var menu by remember { mutableStateOf(false) }
    val label = stringResource(R.string.chat_message_actions)
    Box {
        Surface(
            color = colors.surfaceAlt,
            contentColor = colors.text,
            shape = UserBubbleShape,
            modifier = Modifier
                .clip(UserBubbleShape)
                .combinedClickable(
                    onClickLabel = null,
                    onLongClickLabel = label,
                    onLongClick = {
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        menu = true
                    },
                    onClick = {},
                )
                .testTag("user-bubble"),
        ) {
            Text(
                message.text,
                Modifier.padding(horizontal = 15.dp, vertical = 11.dp),
                style = MaterialTheme.typography.bodyLarge,
            )
        }
        MessageMenu(
            message = message,
            offered = messageActions(message, idle = actions.idle, connected = actions.connected),
            expanded = menu,
            onDismiss = { menu = false },
        )
    }
}

internal val UserBubbleShape = RoundedCornerShape(
    topStart = MonoTokens.BUBBLE_RADIUS.dp,
    topEnd = MonoTokens.BUBBLE_RADIUS.dp,
    bottomEnd = MonoTokens.BUBBLE_TAIL_RADIUS.dp,
    bottomStart = MonoTokens.BUBBLE_RADIUS.dp,
)

@Composable
private fun ReviewSummaryLine(notice: Notice, modifier: Modifier) {
    var open by remember(notice.id) { mutableStateOf(false) }
    val state = stringResource(if (open) R.string.chat_section_expanded else R.string.chat_section_collapsed)
    Row(modifier.fillMaxWidth().clickable { open = !open }.semantics { stateDescription = state }
        .heightIn(min = 24.dp).testTag("review-summary"),
        horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Icon(painterResource(R.drawable.ic_review_sparkles), null, Modifier.padding(top = 2.dp).size(12.dp),
            tint = AngelosTheme.colors.muted)
        Text(notice.text, color = AngelosTheme.colors.muted, fontSize = 12.sp, lineHeight = 16.sp,
            maxLines = if (open) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis)
    }
}

/** A gateway notice, a turn's error or "Stopped" (README §2 Notices): a centred capsule on SURFACE. */
@Composable
internal fun NoticeCapsule(notice: Notice) {
    if (notice.failure != null) {
        FailureCard(notice)
        return
    }
    val colors = AngelosTheme.colors
    val (glyph, glyphTint) = when (notice.kind) {
        Notice.Kind.ReviewSummary -> error("Review summaries are inline")
        Notice.Kind.Info -> R.drawable.ic_mono_info to colors.muted
        Notice.Kind.Warning -> R.drawable.ic_mono_warn to colors.warning
        Notice.Kind.Error -> R.drawable.ic_mono_octagon to colors.danger
        Notice.Kind.Stopped -> R.drawable.ic_mono_stop to colors.muted
    }
    val text = if (notice.kind == Notice.Kind.Stopped) stringResource(R.string.chat_notice_stopped) else notice.text
    val ink = if (notice.kind == Notice.Kind.Error) colors.danger else colors.muted
    val style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal, lineHeight = MaterialTheme.typography.labelMedium.lineHeight * 17f / 16f)
    val details = notice.details
    var open by remember(notice.id) { mutableStateOf(false) }
    Surface(
        shape = if (details == null) RoundedCornerShape(50) else RoundedCornerShape(14.dp),
        color = colors.surface,
        contentColor = ink,
        modifier = Modifier.maxWidthFraction(0.92f).testTag("notice-${notice.kind.name.lowercase()}"),
    ) {
        Column {
            val openState = stringResource(if (open) R.string.chat_section_expanded else R.string.chat_section_collapsed)
            Row(
                (if (details != null) Modifier.clickable { open = !open }.semantics { stateDescription = openState } else Modifier)
                    .heightIn(min = if (details != null) 48.dp else 0.dp)
                    .padding(horizontal = 12.dp, vertical = 5.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
            ) {
                Icon(
                    painterResource(glyph), null,
                    Modifier.size(if (notice.kind == Notice.Kind.Stopped) 10.dp else 14.dp),
                    tint = glyphTint,
                )
                Text(text, Modifier.weight(1f, fill = false), style = style)
                if (details != null) Chevron(open, size = 14.dp, tint = colors.muted)
            }
            if (details != null && open) {
                CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
                    SelectionContainer {
                        Text(
                            details,
                            Modifier.padding(start = 12.dp, end = 12.dp, bottom = 9.dp),
                            style = style.copy(
                                fontFamily = JetBrainsMonoFontFamily,
                                fontSize = style.fontSize * 11.5f / 12f,
                                textDirection = TextDirection.Ltr,
                            ),
                            color = colors.muted,
                        )
                    }
                }
            }
        }
    }
}

/** At most [fraction] of the width it is given; it sizes to its content below that. */
private fun Modifier.maxWidthFraction(fraction: Float): Modifier = layout { measurable, constraints ->
    val max = if (constraints.hasBoundedWidth) (constraints.maxWidth * fraction).toInt() else constraints.maxWidth
    val placeable = measurable.measure(constraints.copy(minWidth = 0, maxWidth = max))
    layout(placeable.width, placeable.height) { placeable.place(0, 0) }
}

/** A `/btw` or `/bg` answer (README §2): a card on SURFACE with its caption header. */
@Composable
private fun SideTaskCard(entry: SideTaskAnswer) {
    val colors = AngelosTheme.colors
    Surface(
        shape = RoundedCornerShape(MonoTokens.TOOL_CARD_RADIUS.dp),
        color = colors.surface,
        border = BorderStroke(1.dp, colors.border),
        modifier = Modifier.fillMaxWidth().testTag("side-task-card"),
    ) {
        Column(Modifier.padding(horizontal = 14.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (entry.header.isNotBlank()) {
                Text(entry.header, style = MaterialTheme.typography.labelMedium, color = colors.muted, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            SelectionContainer { Text(entry.text, style = MaterialTheme.typography.bodyLarge, color = colors.text) }
        }
    }
}

/** A quiet line in the assistant's column: the status line, a request this app cannot answer. */
@Composable
private fun QuietLine(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = AngelosTheme.colors.muted,
        modifier = Modifier.testTag("chat-quiet-line"),
    )
}

/**
 * The owner's message menu (README §2: long-press the bubble): an anchored dropdown, r12, 48 rows,
 * each with its glyph leading in MUTED. Only what the core offers (rule R7).
 */
@Composable
private fun MessageMenu(
    message: ChatMessage,
    offered: List<ChatMessageAction>,
    expanded: Boolean,
    onDismiss: () -> Unit,
) {
    val actions = LocalTimelineActions.current
    val context = LocalContext.current
    val colors = AngelosTheme.colors
    val copyLabel = stringResource(R.string.chat_message_copy)
    DropdownMenu(
        expanded = expanded,
        onDismissRequest = onDismiss,
        shape = RoundedCornerShape(12.dp),
        containerColor = colors.surfaceAlt,
        modifier = Modifier.testTag("message-menu"),
    ) {
        @Composable
        fun item(action: ChatMessageAction, text: Int, glyph: Int, run: () -> Unit) {
            if (action !in offered) return
            DropdownMenuItem(
                text = { Text(stringResource(text)) },
                leadingIcon = { Icon(painterResource(glyph), null, Modifier.size(16.dp), tint = colors.muted) },
                onClick = {
                    onDismiss()
                    run()
                },
                modifier = Modifier.testTag("message-menu-${action.name.lowercase()}"),
            )
        }
        item(ChatMessageAction.COPY, R.string.chat_message_copy, R.drawable.ic_mono_copy) {
            copyToClipboard(context, copyLabel, message.text)
        }
        item(ChatMessageAction.REWIND, R.string.chat_message_rewind, R.drawable.ic_mono_rewind) { actions.onRewind(message) }
        item(ChatMessageAction.BRANCH, R.string.chat_message_branch, R.drawable.ic_mono_branch) { actions.onBranch(message) }
    }
}

/**
 * A chat with nothing in it yet (approved `mono-*-empty`, owner decision: no suggestion cards):
 * "Good evening," and the owner's name, "What should we look at?" in MUTED, then which profile
 * the first message starts the chat on. Low in the thread, by the composer, where the first
 * message will be.
 */
@Composable
internal fun EmptyChat(profile: String, name: String?, modifier: Modifier = Modifier) {
    val colors = AngelosTheme.colors
    val part = remember { DayPart.of(Calendar.getInstance().get(Calendar.HOUR_OF_DAY)) }
    val greeting = stringResource(
        when (part) {
            DayPart.Morning -> R.string.chat_empty_morning
            DayPart.Afternoon -> R.string.chat_empty_afternoon
            DayPart.Evening -> R.string.chat_empty_evening
        },
    )
    val body = MaterialTheme.typography.bodyLarge
    val big = body.copy(
        fontSize = body.fontSize * 2.1f,
        lineHeight = body.fontSize * 2.1f * 1.15f,
        fontWeight = FontWeight.Medium,
        letterSpacing = (-0.6).sp,
    )
    Box(modifier.padding(start = 20.dp, end = 20.dp, bottom = 14.dp).testTag("chat-empty"), contentAlignment = Alignment.BottomStart) {
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                if (name != null) stringResource(R.string.chat_empty_greeting_name, greeting) + "\n" + name else greeting,
                style = big,
                color = colors.text,
                modifier = Modifier.semantics { heading() },
            )
            Text(stringResource(R.string.chat_empty_ask), style = big, color = colors.muted)
            Text(
                stringResource(R.string.chat_empty_profile, profile),
                Modifier.padding(top = 10.dp),
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
                color = colors.muted,
            )
        }
    }
}

@Composable
private fun FailureCard(notice: Notice) {
    val card = notice.failure ?: return
    val actions = LocalTimelineActions.current
    val colors = AngelosTheme.colors
    val tint = if (card.retryable || card.kind == TurnFailureKind.RATE_LIMIT) colors.warning else colors.danger
    val reset = card.resetsAt
    var now by remember(reset) { mutableStateOf(System.currentTimeMillis() / 1000) }
    LaunchedEffect(reset) {
        while (reset != null && reset > now) {
            delay(minOf(60L, reset - now) * 1000)
            now = System.currentTimeMillis() / 1000
        }
    }
    Surface(
        modifier = Modifier.maxWidthFraction(0.92f).testTag("turn-failure"),
        shape = RoundedCornerShape(14.dp), color = colors.surface, border = BorderStroke(1.dp, tint.copy(alpha = 0.4f)),
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(card.title, color = tint, style = MaterialTheme.typography.labelLarge)
            card.body?.let { Text(it, color = colors.muted, style = MaterialTheme.typography.bodySmall) }
            if (reset != null) {
                val clock = java.text.SimpleDateFormat("HH:mm", java.util.Locale.ROOT).format(java.util.Date(reset * 1000))
                Text(turnResetLine(clock, reset, now), color = tint, style = MaterialTheme.typography.bodySmall)
            }
            if (TurnFailureAction.ADD_FALLBACK in card.actions) {
                Text("Add a fallback with hermes fallback add", color = colors.muted, style = MaterialTheme.typography.bodySmall)
            }
            if (TurnFailureAction.SWITCH_MODEL in card.actions) {
                TextButton(onClick = actions.onSwitchModel, enabled = actions.connected && actions.idle) {
                    Text("Switch model")
                }
            }
        }
    }
}
