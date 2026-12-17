package tech.route.angelos.android.model

import tech.route.angelos.android.core.CommandEntry
import tech.route.angelos.android.core.ConfirmationKind
import tech.route.angelos.android.core.ConfirmationText
import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.CronJob
import tech.route.angelos.android.core.CronJobGroup
import tech.route.angelos.android.core.DiscoveredRepo
import tech.route.angelos.android.core.DraftListRow
import tech.route.angelos.android.core.DraftPhase
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HeldPicks
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessagingMark
import tech.route.angelos.android.core.MessagingSection
import tech.route.angelos.android.core.PendingSubmission
import tech.route.angelos.android.core.PinnedRow
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectGroup
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProjectList
import tech.route.angelos.android.core.ProjectListStep
import tech.route.angelos.android.core.ProjectSessionsPage
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.RewindOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSearchHit
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.TopicName
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.core.archivedDeletionQuestion
import tech.route.angelos.android.core.composerHoldsPicks
import tech.route.angelos.android.core.composerSendLoading
import tech.route.angelos.android.core.confirmationText
import tech.route.angelos.android.core.conversationSessions
import tech.route.angelos.android.core.cronJobGroups
import tech.route.angelos.android.core.cronSessionRows
import tech.route.angelos.android.core.groupProjectSessions
import tech.route.angelos.android.core.heldPicksShown
import tech.route.angelos.android.core.projectListAnswered
import tech.route.angelos.android.core.projectListMoved
import tech.route.angelos.android.core.projectListOlder
import tech.route.angelos.android.core.projectListShown
import tech.route.angelos.android.core.isMessagingSource
import tech.route.angelos.android.core.listedSessions
import tech.route.angelos.android.core.liveSyncChangeDebounceMs
import tech.route.angelos.android.core.liveSyncChangeEvents
import tech.route.angelos.android.core.liveSyncCronJobsIntervalMs
import tech.route.angelos.android.core.liveSyncFlagWriteGuardMs
import tech.route.angelos.android.core.messagingMark
import tech.route.angelos.android.core.messagingPlatformForSession
import tech.route.angelos.android.core.messagingRowForSession
import tech.route.angelos.android.core.messagingSections
import tech.route.angelos.android.core.pinnedRows
import tech.route.angelos.android.core.sessionSourceLabel
import java.util.UUID
import java.util.regex.Pattern
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext

/**
 * A value loaded from a gateway on demand (`WorkspaceModels.swift:4-24`).
 */
sealed interface LoadState<out T> {
    data object Loading : LoadState<Nothing>
    data class Loaded<T>(override val value: T) : LoadState<T>
    data class Failed(val message: String) : LoadState<Nothing>

    val value: T? get() = null
    val isLoading: Boolean get() = this is Loading
    val error: String? get() = (this as? Failed)?.message
}

/** One profile on one gateway (`WorkspaceModels.swift:27-33`). */
data class ProfileScope(val gatewayId: String, val profile: String) {
    val id: String get() = "$gatewayId/$profile"
}

/** A session as an action names it (`WorkspaceModels.swift:36-40`). */
data class SessionTarget(
    val ref: SessionRef,
    val profile: String,
    val title: String,
)

/**
 * An action that changes or destroys something on the gateway, waiting for the user's yes
 * (`WorkspaceModels.swift:127-279`). All wording is delegated to the core's `confirmationText`.
 */
data class PendingConfirmation(
    val action: Action,
    val id: String = UUID.randomUUID().toString(),
) {
    sealed interface Action {
        data class DeleteSession(val target: SessionTarget) : Action
        data class Compress(val target: SessionTarget) : Action
        data class Undo(val target: SessionTarget) : Action
        data class Rewind(val target: SessionTarget, val rowId: Long, val preview: String) : Action
        data class DeleteProject(val scope: ProfileScope, val projectId: String, val name: String) : Action
        data class WriteFile(
            val target: SessionTarget,
            val root: String,
            val path: String,
            val expectedOriginal: String?,
            val content: String,
            val previewFileId: String? = null,
        ) : Action
        data class KillProcess(val target: SessionTarget, val processId: String, val command: String) : Action
        data class StopAllProcesses(val target: SessionTarget, val running: Int) : Action
        data class InterruptSubagent(val target: SessionTarget, val subagentId: String, val goal: String) : Action
        data class GitStage(val target: SessionTarget, val repo: String, val file: String?) : Action
        data class GitUnstage(val target: SessionTarget, val repo: String, val file: String?) : Action
        data class GitRevert(val target: SessionTarget, val repo: String, val file: String?) : Action
        data class GitCommit(val target: SessionTarget, val repo: String, val message: String, val push: Boolean) : Action
        data class GitPush(val target: SessionTarget, val repo: String, val branch: String?) : Action
        data class GitCreatePr(val target: SessionTarget, val repo: String, val branch: String?) : Action
        data class RollbackRestore(
            val target: SessionTarget,
            val hash: String,
            val label: String,
            val file: String?,
            val all: Boolean,
        ) : Action
        data class DeleteBot(val scope: ProfileScope, val title: String) : Action
        data class DeleteRoutine(val scope: ProfileScope, val jobId: String, val title: String) : Action
    }

    val kind: ConfirmationKind
        get() = when (action) {
            is Action.DeleteSession -> ConfirmationKind.DeleteSession(action.target.title)
            is Action.Compress -> ConfirmationKind.Compress(action.target.title)
            is Action.Undo -> ConfirmationKind.Undo
            is Action.Rewind -> ConfirmationKind.Rewind(action.preview)
            is Action.DeleteProject -> ConfirmationKind.DeleteProject(action.name)
            is Action.WriteFile -> ConfirmationKind.WriteFile(action.path)
            is Action.KillProcess -> ConfirmationKind.KillProcess(action.command)
            is Action.StopAllProcesses -> ConfirmationKind.StopAllProcesses(action.running.toUInt())
            is Action.InterruptSubagent -> ConfirmationKind.InterruptSubagent(action.goal)
            is Action.GitStage -> ConfirmationKind.GitStage(action.repo, action.file)
            is Action.GitUnstage -> ConfirmationKind.GitUnstage(action.repo, action.file)
            is Action.GitRevert -> ConfirmationKind.GitRevert(action.repo, action.file)
            is Action.GitCommit -> ConfirmationKind.GitCommit(action.repo, action.message, action.push)
            is Action.GitPush -> ConfirmationKind.GitPush(action.repo, action.branch)
            is Action.GitCreatePr -> ConfirmationKind.GitCreatePr(action.repo, action.branch)
            is Action.RollbackRestore -> ConfirmationKind.RollbackRestore(action.label, action.file, action.all)
            is Action.DeleteBot -> ConfirmationKind.DeleteBot(action.scope.profile, action.title)
            is Action.DeleteRoutine -> ConfirmationKind.DeleteRoutine(action.title)
        }

    private val text: ConfirmationText = confirmationText(kind)
    val heading: String get() = text.heading
    val message: String get() = text.message
    val confirmLabel: String get() = text.confirmLabel
    val isDestructive: Boolean get() = text.isDestructive
    val returnConfirms: Boolean get() = text.returnConfirms
    val acceptsFocus: Boolean get() = text.acceptsFocus
}

/** A name to edit in the rename dialog (`WorkspaceModels.swift:292-320`). */
sealed interface RenameRequest {
    val id: String
    val current: String
    val heading: String

    data class Session(val target: SessionTarget) : RenameRequest {
        override val id: String get() = "session-${target.ref.gatewayId}-${target.ref.sessionId}"
        override val current: String get() = target.title
        override val heading: String get() = "Rename Session"
    }

    data class Project(val scope: ProfileScope, val projectId: String, val name: String) : RenameRequest {
        override val id: String get() = "project-${scope.gatewayId}-${scope.profile}-$projectId"
        override val current: String get() = name
        override val heading: String get() = "Rename Project"
    }

    data class Topic(val target: TopicTarget) : RenameRequest {
        override val id: String
            get() = "topic-${target.gatewayId}-${target.profile}-${target.chatId}-${target.threadId}"
        override val current: String get() = target.name
        override val heading: String get() = "Rename Topic"
    }
}

/**
 * A Telegram forum topic to name in Hermes's settings: where it is, and the name it has now (empty
 * when it shows the "Topic #…" stand-in) (`WorkspaceModels.swift:242-254`).
 */
data class TopicTarget(
    val gatewayId: String,
    val profile: String,
    val chatId: String,
    val threadId: String,
    val name: String,
)

/** The project editor dialog: a new project, or another folder for an existing one (`WorkspaceModels.swift:324-340`). */
sealed interface ProjectEditorRequest {
    val id: String
    val scope: ProfileScope

    data class Create(override val scope: ProfileScope) : ProjectEditorRequest {
        override val id: String get() = "create-${scope.gatewayId}-${scope.profile}"
    }

    data class AddFolder(override val scope: ProfileScope, val projectId: String, val name: String) : ProjectEditorRequest {
        override val id: String get() = "folder-${scope.gatewayId}-${scope.profile}-$projectId"
    }
}

/** The folders dialog of one stored project (`WorkspaceModels.swift:343-349`). */
data class ProjectFoldersRequest(
    val scope: ProfileScope,
    val projectId: String,
    val name: String,
) {
    val id: String get() = "folders-${scope.gatewayId}-${scope.profile}-$projectId"
}

/** The dialog that offers detected git repos as projects (`WorkspaceModels.swift:352-356`). */
data class RepoReviewRequest(val scope: ProfileScope) {
    val id: String get() = "repos-${scope.gatewayId}-${scope.profile}"
}

/** Stable identity and sort time for a search hit (`HermesCore+Extensions.swift:60`, `WorkspaceModels.swift:388`). */
val SessionSearchHit.id: String
    get() = "$profile\u001F$sessionId"

val SessionSearchHit.sortTime: ULong
    get() = lastActive ?: startedAt ?: 0uL

data class ProfileSidebarSection(
    val profile: ProfileSummary,
    /** Pinned non-cron conversation sessions of this profile, newest first. */
    val pinnedSessions: List<SessionSummary> = emptyList(),
    /** Unpinned non-cron conversation sessions of this profile (`listedSessions`). */
    val sessions: List<SessionSummary> = emptyList(),
    /** Messaging-platform sections for this profile (`MessagingSections`). */
    val messaging: List<MessagingSection> = emptyList(),
    /** Cron job groups for this profile (`CronSections`). */
    val cron: List<CronJobGroup> = emptyList(),
    /** Active stored projects for this profile (`listProjects`). */
    val projects: List<ProjectInfo> = emptyList(),
    /** Archived stored projects for this profile (`listProjects`). */
    val archivedProjects: List<ProjectInfo> = emptyList(),
    /** Sessions grouped under the profile's project tree (`ProjectGroup.group`). */
    val projectGroups: List<ProjectGroup> = emptyList(),
    val error: String? = null,
    val messagingError: String? = null,
)

data class RecentSessions(
    val rows: List<SessionSummary> = emptyList(),
    val profiles: List<ProfileSidebarSection> = emptyList(),
    val rawGroups: List<ProfileSessions> = emptyList(),
    val pinned: List<PinnedRow> = emptyList(),
    val messaging: List<MessagingSection> = emptyList(),
    val cron: List<CronJobGroup> = emptyList(),
    val cronJobs: List<CronJob> = emptyList(),
    val loading: Boolean = false,
    val error: String? = null,
    val creating: Boolean = false,
    /** The rows are the on-device copy; no live read has settled since. */
    val stale: Boolean = false,
) {
    fun sidebarRow(sessionId: String): SessionSummary? =
        rawGroups.firstNotNullOfOrNull { group ->
            (group.sessions + group.messaging).firstOrNull { it.sessionId == sessionId }
        }

    fun closedOn(sessionId: String): String? =
        messagingPlatformForSession(rawGroups, sessionId)?.takeIf { sidebarRow(sessionId)?.ended == true }
}

data class ChatTranscript(
    val entries: List<TimelineEntry> = emptyList(),
    val statusLine: String? = null,
    val unansweredRequests: List<UnansweredRequest> = emptyList(),
    val loading: Boolean = false,
    val loadError: String? = null,
    val sending: Boolean = false,
    val awaitingTurn: Boolean = false,
    /** [entries] are the on-device copy, read-only until the live history replaces them. */
    val cached: Boolean = false,
    /** Prompts waiting behind the running turn, in the order they run (macOS `QueuePanel`). */
    val queued: List<PendingSubmission> = emptyList(),
    /**
     * A chat this device created with no prompt sent yet (macOS's draft tab): its profile can still
     * change ([chooseNewChatProfile]); the first message locks it.
     */
    val newChat: Boolean = false,
    /** The new chat is moving to another profile. */
    val changingProfile: Boolean = false,
    /** A Steer from the composer is on its way. */
    val steering: Boolean = false,
    /** The turn's to-do list (`todo.updated`); empty hides the panel above the composer. */
    val todos: List<TodoItem> = emptyList(),
    /**
     * The history waits for the gateway's connection: it is (re)connecting, or the socket dropped
     * under the read. Not an error; the chat reads again when the gateway is back.
     */
    val reconnecting: Boolean = false,
    val lastLocalPromptId: String? = null,
    /**
     * Picks made in the composer while the live history was not in (§3o.C, core `held_picks`):
     * shown at once ([shownInfo]), applied once it lands, before Send comes back.
     */
    val heldPicks: HeldPicks = HeldPicks(),
) {
    /**
     * What the thread shows while the live history is not in (§3o.B), the same on every app: the
     * skeleton with nothing to show yet; the rows on screen (the device's copy, or the history before
     * a reload) under "Loading new messages…" while it loads; those rows with the failure and Retry
     * when it fails; the error card when it fails with nothing to show.
     */
    val historyView: HistoryView
        get() = when {
            loading && entries.isEmpty() -> HistoryView.Skeleton
            loading -> HistoryView.LoadingNew
            loadError != null && entries.isEmpty() -> HistoryView.Failed
            loadError != null -> HistoryView.LoadNewFailed
            else -> HistoryView.Live
        }

    /** Sending waits for the live history, as it always has: a copy on screen is read-only. */
    val historyReady: Boolean get() = !loading && loadError == null && !cached

    /** A pick is held, not sent: the live history is not in, or earlier picks are being applied (§3o.C). */
    val holdsPicks: Boolean get() = composerHoldsPicks(historyReady, heldPicks)

    /** Send may go: the live history is in and nothing picked meanwhile waits to be applied. */
    val sendReady: Boolean get() = !holdsPicks

    /**
     * Send's place shows the loading mark, not Send (§3o.C): the history is on its way, or the
     * picks made meanwhile are being applied. [connected] is false for a paused gateway too.
     */
    fun sendLoading(connected: Boolean): Boolean = composerSendLoading(connected, loading, historyReady, heldPicks)

    /** What the model, effort and approval pills show: the chat's [info] with the held picks over it. */
    fun shownInfo(info: SessionInfoUpdate): SessionInfoUpdate = heldPicksShown(heldPicks, info)
}

/** [ChatTranscript.historyView]. */
enum class HistoryView { Skeleton, LoadingNew, LoadNewFailed, Failed, Live }

data class StreamingMessage(val text: String = "", val reasoning: String = "")

internal data class FlagWrite(
    val pinned: Boolean? = null,
    val unread: Boolean? = null,
    val atMs: Long,
)

/** Its stable flows can be shared by a detail screen and any future second pane or tab. */
class ChatSession internal constructor(
    internal val state: SessionState,
    isMessaging: () -> Boolean = { false },
) {
    val ref: SessionRef get() = state.ref
    val profile: String get() = state.profile
    val storedSessionId: String? get() = state.storedSessionId

    private val _transcript = MutableStateFlow(ChatTranscript())
    val transcript = _transcript.asStateFlow()

    private val _streaming = MutableStateFlow(StreamingMessage())
    val streaming = _streaming.asStateFlow()

    // StateFlow already applies distinctUntilChanged with equality.
    private val _marks = MutableStateFlow(state.marks)
    val marks = _marks.asStateFlow()

    private val _draft = MutableStateFlow("")
    val draft = _draft.asStateFlow()

    private val _shareLandedNotice = MutableStateFlow(false)
    /** Quiet "Added from Share · not sent. Review, then send." line until send or clear. */
    val shareLandedNotice = _shareLandedNotice.asStateFlow()

    /** Non-null while this chat is a local draft (not yet created on the gateway). */
    internal var localDraftId: String? = null
    val isLocalDraft: Boolean get() = localDraftId != null

    private val _draftPhase = MutableStateFlow<DraftPhase>(DraftPhase.Draft)
    val draftPhase = _draftPhase.asStateFlow()

    private val _draftJustPromoted = MutableStateFlow(false)
    /** True briefly right after a local draft succeeds on first send (drives single face glance). */
    val draftJustPromoted = _draftJustPromoted.asStateFlow()

    var draftProjectId: String? = null
        internal set
    var draftProjectLabel: String? = null
        internal set
    internal var draftUpdatedAtSecs: Long = 0L
    internal var draftCreateRequestId: String = java.util.UUID.randomUUID().toString()
    internal var draftCreatedSessionId: String? = null
    internal var uploadedDraftAttachments: UploadedDraftBatch? = null

    internal fun setDraftPhase(phase: DraftPhase) {
        _draftPhase.value = phase
    }

    internal fun markDraftPromoted() {
        _draftJustPromoted.value = true
    }

    fun clearDraftPromoted() {
        _draftJustPromoted.value = false
    }

    internal val outgoing = SessionAttachments(isMessaging)
    val attachmentDraft = outgoing.draft
    internal var draftRevision = 0L
        private set

    private val _promptAnswers = MutableStateFlow<Map<String, PromptAnswer>>(emptyMap())

    /** Answers to this chat's approvals and clarifies on their way or failed, by entry id. */
    val promptAnswers = _promptAnswers.asStateFlow()

    /**
     * Whether an answer to the request [id] may go now: it still waits in this chat and no answer to
     * it is on its way. Then it is marked [sending]. Runs on the model dispatcher.
     */
    internal fun beginAnswer(id: String, sending: PromptAnswer.Sending): Boolean {
        if (state.entries.lastOrNull { it.id == id }?.isPendingRequest == false) return false
        if (_promptAnswers.value[id] is PromptAnswer.Sending) return false
        _promptAnswers.value += id to sending
        return true
    }

    internal fun endAnswer(id: String, failed: PromptAnswer.Failed? = null) {
        _promptAnswers.value = if (failed == null) _promptAnswers.value - id else _promptAnswers.value + (id to failed)
    }

    internal var connectionEpoch = 0L
    internal var openingEvents: MutableList<SessionEvent>? = null
    internal var loadError: String? = null

    /**
     * A bot's known chat, shown from the device's copy while the gateway confirms it is still the
     * bot's chat (`openBotChat`); its history is read once that answers (§3o.B).
     */
    internal var confirmingBot = false

    /** The bot whose open failed under this chat: Retry opens the bot again, not only this history. */
    internal var retryBotId: String? = null

    /**
     * A bot's chat before the gateway names it (§3o.B round 2): on screen at the tap, under the
     * skeleton, never in [ChatController.sessions], so nothing reads, sends to or keeps it. The
     * chat the gateway answers takes its place.
     */
    val isBotPlaceholder: Boolean get() = state.ref.sessionId.isEmpty()

    /** The history waits for the gateway to (re)connect ([ChatTranscript.reconnecting]). */
    internal var waitingForConnection = false
    internal var submitting = false
    internal var awaitingTurn = false
    internal var turnObserved = false

    /** Created by New chat on this device, in [createdCwd] ([ChatController.newSession]). */
    internal var createdHere = false
    internal var createdCwd: String? = null

    /**
     * Positive attachment-mode classification remembered whenever this session is opened from a
     * [SessionSummary] (sidebar, pinned, archived) or observed in a sidebar listing, so an older
     * session does not lose its known type on a later REST failure or sidebar truncation.
     */
    internal var knownMode: SessionAttachmentMode? = null

    /** The model, effort and fast picked before the first prompt; a profile change creates the chat with them. */
    internal var newChatOptions = NewChatOptions()

    /** Picks made while the live history was not in, applied once it is (§3o.C, [applyHeldPicks]). */
    internal var heldPicks = HeldPicks()
    internal var applyingPicks = false

    /** [ChatTranscript.historyReady], read from the chat itself. A bot's placeholder has none of its own. */
    internal val historyIn: Boolean
        get() = !isBotPlaceholder && openingEvents == null && !waitingForConnection && !confirmingBot &&
            loadError == null && !state.showsCache

    /** [ChatTranscript.holdsPicks], read from the chat itself. A local draft keeps its own choices. */
    internal val holdsPicks: Boolean get() = !isLocalDraft && composerHoldsPicks(historyIn, heldPicks)
    internal var changingProfile = false
    internal var steering = false

    internal val isNewChat: Boolean
        get() = createdHere && !submitting && !awaitingTurn && !state.isRunning && state.pending.isEmpty() && !state.hasUserPrompt

    internal fun editDraft(text: String) {
        if (_draft.value != text) {
            draftRevision++
            _draft.value = text
            if (text.isEmpty() && outgoing.items.isEmpty()) {
                _shareLandedNotice.value = false
            }
        }
    }

    internal fun setShareLandedNotice(shown: Boolean) {
        _shareLandedNotice.value = shown
    }

    internal fun publish() {
        _transcript.value = ChatTranscript(
            state.entries, state.statusLine, state.unansweredRequests,
            openingEvents != null || waitingForConnection || confirmingBot,
            loadError, submitting || awaitingTurn, awaitingTurn, state.showsCache,
            queued = state.queued, newChat = isNewChat, changingProfile = changingProfile, steering = steering,
            reconnecting = waitingForConnection, todos = state.todos, lastLocalPromptId = state.lastLocalPromptId,
            heldPicks = heldPicks,
        )
        _marks.value = state.marks
        publishStream()
    }

    internal fun apply(event: SessionEvent, visible: Boolean) {
        val wasRunning = state.isRunning
        if (event is SessionEvent.ApprovalRequested) {
            val old = state.approval(event.prompt.promptId)
            if (old != null && old.supersededBy(event.prompt.executionGeneration)) endAnswer(old.id)
        }
        state.apply(event)
        if (!visible && event.isActivity()) state.unread = true
        val turnEvent = when (event) {
            is SessionEvent.MessageStart, is SessionEvent.MessageDelta,
            is SessionEvent.MessageComplete, is SessionEvent.Error -> true
            is SessionEvent.Info -> event.info.running == true
            else -> false
        }
        if (turnEvent) {
            if (submitting) turnObserved = true
            if (awaitingTurn) {
                awaitingTurn = false
                publish()
                return
            }
        }
        if (event is SessionEvent.Reasoning || (event is SessionEvent.MessageDelta && wasRunning)) {
            publishStream()
        } else {
            publish()
        }
    }

    private fun publishStream() {
        _streaming.value = StreamingMessage(state.streamingText, state.streamingReasoning)
    }
}

/** Chat actions and callbacks share AppModel's dispatcher and lifetime. */
class ChatController internal constructor(
    internal val client: HermesClientInterface,
    internal val scope: CoroutineScope,
    internal val ioDispatcher: CoroutineDispatcher,
    internal val gateways: () -> List<GatewayConfig>,
    internal val activeGatewayId: () -> String?,
    internal val isConnected: (String) -> Boolean,
    internal val preferences: Preferences = InMemoryPreferences(),
    internal val notificationDeliverer: NotificationDelivering = NoOpNotificationDeliverer,
    private val sidebarTrace: SidebarTrace = SidebarTrace.None,
    /** Sidebar grouping runs here on captured inputs; results are published on [scope]. */
    private val projectionDispatcher: CoroutineDispatcher = Dispatchers.Default,
    chatCacheStore: ChatCacheStore = NoChatCacheStore,
    chatCacheLimits: ChatCacheLimits = ChatCacheLimits(),
    private val isP2pSuspended: () -> Boolean = { false },
) {
    /** The chat list and recent chats on this device, shown until the live reads land. */
    internal val draftStore: ChatCacheStore = chatCacheStore
    internal var draftClockSecs: () -> Long = { System.currentTimeMillis() / 1000L }
    internal val draftWriteLock = Mutex()
    internal val storedDrafts = mutableMapOf<String, StoredDraftRecord>()
    internal val _draftRows = MutableStateFlow<Map<String, List<DraftListRow>>>(emptyMap())
    val draftRows: StateFlow<Map<String, List<DraftListRow>>> = _draftRows.asStateFlow()

    internal val chatCache = ChatCache(
        chatCacheStore, scope, ioDispatcher, { id -> gateways().firstOrNull { it.id == id } }, chatCacheLimits,
    )

    init {
        onModel { loadPersistedDrafts() }
    }

    internal val attachmentUploadLock = Mutex()
    internal val _sessions = MutableStateFlow<Map<SessionRef, ChatSession>>(emptyMap())
    val sessions = _sessions.asStateFlow()

    /**
     * Each chat open on this device: running, waiting for an answer (the counts the dock badge and
     * notifications use), unread. The chat list's Needs you reads it ([chatListView]); it changes
     * only when one of those does, not with every token.
     */
    @OptIn(ExperimentalCoroutinesApi::class)
    val attention: StateFlow<Map<SessionRef, ChatAttention>> = _sessions
        .flatMapLatest { open ->
            if (open.isEmpty()) {
                flowOf(emptyMap())
            } else {
                combine(
                    open.values.map { session ->
                        session.marks.map { session.ref to ChatAttention(it.isRunning, it.pendingRequests > 0, it.unread, it.error) }
                            .distinctUntilChanged()
                    },
                ) { it.toMap() }
            }
        }
        .distinctUntilChanged()
        .stateIn(scope, SharingStarted.Eagerly, emptyMap())

    /**
     * Each chat open on this device that has a prompt waiting (the source of the Needs you marks,
     * [attention]), paused gateways left out: what the top toast's notices are read from
     * ([ChatPromptNotices.notices]). Changes only when a chat's prompts or title do.
     */
    @OptIn(ExperimentalCoroutinesApi::class)
    val openPrompts: StateFlow<List<ChatPrompts>> = _sessions
        .flatMapLatest { open ->
            if (open.isEmpty()) {
                flowOf(emptyList())
            } else {
                combine(
                    open.values.map { session ->
                        combine(session.transcript, session.marks) { transcript, marks ->
                            ChatPrompts(
                                session.ref,
                                marks.title.orEmpty(),
                                transcript.entries.filter { it.isPendingRequest },
                                marks.secureInput,
                            )
                        }.distinctUntilChanged()
                    },
                ) { chats ->
                    chats.filter { (it.entries.isNotEmpty() || it.secureInput != null) && !isGatewayPaused(it.ref.gatewayId) }
                        .sortedWith(compareBy({ it.ref.gatewayId }, { it.ref.sessionId }))
                }
            }
        }
        .distinctUntilChanged()
        .stateIn(scope, SharingStarted.Eagerly, emptyList())
    private val refreshJobs = mutableMapOf<String, Job>()
    private val invalidatedSidebars = mutableSetOf<String>()
    private val sidebarProjections = mutableMapOf<String, Pair<SidebarInput, Job>>()
    private val sectionReads = mutableMapOf<Pair<ProfileScope, SidebarSection>, Job>()
    private val invalidatedSections = mutableSetOf<Pair<ProfileScope, SidebarSection>>()
    private val loadedProjects = mutableSetOf<ProfileScope>()
    private val loadedMessaging = mutableSetOf<ProfileScope>()
    private val visibleCron = mutableSetOf<ProfileScope>()
    private val repoDiscoveryJobs = mutableMapOf<ProfileScope, Job>()
    private val searchRequests = mutableMapOf<String, Any>()
    private val liveSyncJobs = mutableMapOf<String, Job>()
    private val debouncedSidebarJobs = mutableMapOf<String, Job>()
    private val debouncedCronJobs = mutableMapOf<String, Job>()
    private val debouncedProjectJobs = mutableMapOf<String, Job>()
    private var searchJob: Job? = null

    private data class TrackedPromptNotification(
        val ref: SessionRef,
        val requestId: String,
    )

    private val activePromptNotifications = mutableMapOf<String, TrackedPromptNotification>()
    private var lastDockBadgeCount = 0

    private val _secureInputAnswers = MutableStateFlow<Map<String, PromptAnswer>>(emptyMap())

    /**
     * Sudo / secret answers on their way ([PromptAnswer.Sending]) and the last one that did not get
     * there ([PromptAnswer.Failed]), by request id (macOS `secureInputsBusy`). Never holds the value.
     */
    val secureInputAnswers = _secureInputAnswers.asStateFlow()

    private val _appActive = MutableStateFlow(true)
    val appActive = _appActive.asStateFlow()
    val isAppActive: Boolean get() = _appActive.value

    private val _promptBanner = MutableStateFlow<PromptBanner?>(null)
    val promptBanner = _promptBanner.asStateFlow()

    private val _backgroundWork = MutableStateFlow(BackgroundWorkSummary())
    val backgroundWork = _backgroundWork.asStateFlow()

    /** Which listed chats were unread, to notify new replies ([noteReplies]). */
    private val replyWatcher = ReplyWatcher()
    /** Chats with a reply notification up. */
    private val activeReplyNotifications = LinkedHashSet<SessionRef>()

    private val _gatewayActivity = MutableSharedFlow<String>(extraBufferCapacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    /**
     * A gateway sent something (a change event, a chat's event). While the app is closed the
     * service holds the CPU awake for a moment, so the read it starts and its notification finish.
     */
    val gatewayActivity: SharedFlow<String> = _gatewayActivity.asSharedFlow()

    val notificationPreferences: kotlinx.coroutines.flow.StateFlow<NotificationPreferences> =
        preferences.notificationPreferences

    init {
        notificationDeliverer.setActivationHandler { ref ->
            onModel { openSessionFromNotification(ref).join() }
        }
    }

    internal val _recent = MutableStateFlow<Map<String, RecentSessions>>(emptyMap())
    val recent = _recent.asStateFlow()

    internal val _selected = MutableStateFlow<ChatSession?>(null)
    val selected = _selected.asStateFlow()

    /** The chat on screen and each chat's unsent text, kept in the chat cache across a cold start. */
    internal val restore = ChatRestore(this)

    /**
     * The app was put on screen by the user ([setAppActive]) and still is. [isAppActive] reads `true`
     * before anyone said so (a process a service started); this does not.
     */
    val screenShown: Boolean get() = restore.screenShown

    // MARK: - Batch 5: Hermes Bots (`HermesAppModel+Bots.swift`)

    internal val _bots = MutableStateFlow(BotsState())
    val bots = _bots.asStateFlow()
    val botTasks = BotTasks()

    // MARK: - Batch 7: group chats, the relay and Bot Screen (`HermesAppModel+Groups.swift`, `+Screen.swift`)

    val groups = GroupChats(this)
    val screens = BotScreens(this)

    internal val _modelOptions = MutableStateFlow<Map<String, tech.route.angelos.android.core.ModelOptions>>(emptyMap())
    val modelOptions = _modelOptions.asStateFlow()

    /**
     * Whether the model pickers leave Nous Research's provider out (a device-local choice, off by
     * default). It only filters what a picker lists: the chat's model, the gateway's config and
     * keys, and the other providers' models stay as they are.
     */
    val hideNousModels: StateFlow<Boolean> get() = preferences.hideNousModels

    fun setHideNousModels(hidden: Boolean) = preferences.setHideNousModels(hidden)

    internal val _chatSelection = MutableStateFlow<ChatSelection?>(null)

    /** The Chats list's multi-select while it is on, `null` otherwise (`ChatSelection.kt`). */
    val chatSelection = _chatSelection.asStateFlow()

    // MARK: - The composer's pills (`PromptInputBar.swift`; `ChatComposerControls.kt`)

    internal val _modelPicker = MutableStateFlow<ModelPickerState?>(null)

    /** The model picker on screen, and for which chat (`ModelPill`'s popover, `modelPickerRequest`). */
    val modelPicker = _modelPicker.asStateFlow()

    internal val _modelConfirmation = MutableStateFlow<ModelConfirmation?>(null)

    /** A guarded model waiting for the user's yes (`HermesAppModel.modelConfirmation`). */
    val modelConfirmation = _modelConfirmation.asStateFlow()

    internal val _approvalModeConfirmation = MutableStateFlow<ApprovalModeChange?>(null)

    /** "Never ask" waiting for the user's yes. */
    val approvalModeConfirmation = _approvalModeConfirmation.asStateFlow()

    /** The sites whose links open without asking, and the link the "Open link?" dialog asks about. */
    val trustedLinks = TrustedLinks(preferences)

    val rail = WorkspaceRailController(
        client = client,
        scope = scope,
        ioDispatcher = ioDispatcher,
        preferences = preferences,
        trustedLinks = trustedLinks,
        gateways = gateways,
        isConnected = isConnected,
        sessionFor = { _sessions.value[it] },
        selectedSession = { _selected.value },
        titleFor = ::titleFor,
        requestConfirmation = ::requestConfirmation,
        reportError = { _lastError.value = it },
        reportNotice = { _lastNotice.value = it },
        appendToComposer = ::appendToComposer,
        resync = ::resync,
        opensSheetsNow = { opensSheetsNow },
        loadRoutinesForRail = { force ->
            val owner = routinesOwner
            if (owner != null && (force || _bots.value.routines[owner.id] == null)) {
                loadRoutines(owner)
            }
        },
        isGatewayPaused = { isGatewayPaused(it) },
        isP2pSuspended = isP2pSuspended,
        isAppActive = { isAppActive },
        canRevealPreview = { opensSheetsNow && presentedSecureInput == null },
        profileHomesFor = { gwId -> profiles(gwId).mapNotNull { it.path } },
        projectsOf = { scope -> _projectTrees.value[scope]?.value to _storedProjects.value[scope]?.value },
        readProjects = { scope, force -> loadProjects(scope, force).join() },
    )

    /** Files chat messages name: previews, open and save (`HermesAppModel+MessageFiles.swift`). */
    val messageFiles = MessageFiles(this)

    /** Gateways whose `gateway.ready` advertised `change_events` (`LiveSync`). */
    private val _changeEvents = MutableStateFlow<Map<String, Boolean>>(emptyMap())
    val changeEvents = _changeEvents.asStateFlow()

    /** Bumped once per debounced `cron.changed` burst on a gateway (`$cronChangeTick`). */
    private val _cronChangeTick = MutableStateFlow<Map<String, Int>>(emptyMap())
    val cronChangeTick = _cronChangeTick.asStateFlow()

    /**
     * Bumped on each `platforms.changed` / `pairing.changed` of a gateway: an open Settings ▸
     * Messaging re-reads that part (`platformsChangeTick` / `pairingChangeTick`). Nothing else reads.
     */
    private val _platformsChangeTick = MutableStateFlow<Map<String, Int>>(emptyMap())
    val platformsChangeTick = _platformsChangeTick.asStateFlow()
    private val _pairingChangeTick = MutableStateFlow<Map<String, Int>>(emptyMap())
    val pairingChangeTick = _pairingChangeTick.asStateFlow()

    /** Settings ▸ Billing's `billing.step_up.verification` handler (gateway id, payload), set by Settings. */
    internal var billingStepUpVerification: ((String, String) -> Unit)? = null

    // MARK: - Search, session actions, projects & Archived Chats state

    private val _searchQuery = MutableStateFlow("")
    val searchQuery = _searchQuery.asStateFlow()

    private val _searchResults = MutableStateFlow<Map<String, LoadState<List<SessionSearchHit>>>>(emptyMap())
    val searchResults = _searchResults.asStateFlow()

    val isSearching: Boolean
        get() = _searchQuery.value.trim().isNotEmpty()

    private val _projectTrees = MutableStateFlow<Map<ProfileScope, LoadState<ProjectTree>>>(emptyMap())
    val projectTrees = _projectTrees.asStateFlow()

    private val _storedProjects = MutableStateFlow<Map<ProfileScope, LoadState<List<ProjectInfo>>>>(emptyMap())
    val storedProjects = _storedProjects.asStateFlow()

    private val _repoSuggestions = MutableStateFlow<Map<ProfileScope, List<DiscoveredRepo>>>(emptyMap())
    val repoSuggestions = _repoSuggestions.asStateFlow()

    private val scannedRepoScopes = mutableSetOf<ProfileScope>()

    private val _busySessions = MutableStateFlow<Set<SessionRef>>(emptySet())
    val busySessions = _busySessions.asStateFlow()

    /** Each chat's own "Show reasoning" (core rule R14), once read from its gateway ([loadShowReasoning]). */
    internal val _showReasoning = MutableStateFlow<Map<SessionRef, Boolean>>(emptyMap())
    val showReasoning = _showReasoning.asStateFlow()

    private val _pendingConfirmation = MutableStateFlow<PendingConfirmation?>(null)
    val pendingConfirmation = _pendingConfirmation.asStateFlow()

    private val _renameRequest = MutableStateFlow<RenameRequest?>(null)
    val renameRequest = _renameRequest.asStateFlow()

    private val _projectEditor = MutableStateFlow<ProjectEditorRequest?>(null)
    val projectEditor = _projectEditor.asStateFlow()

    private val _projectFolders = MutableStateFlow<ProjectFoldersRequest?>(null)
    val projectFolders = _projectFolders.asStateFlow()

    private val _repoReview = MutableStateFlow<RepoReviewRequest?>(null)
    val repoReview = _repoReview.asStateFlow()

    internal val _lastNotice = MutableStateFlow<String?>(null)
    val lastNotice = _lastNotice.asStateFlow()

    internal val _lastError = MutableStateFlow<String?>(null)
    val lastError = _lastError.asStateFlow()

    private val _composerFocusRequest = MutableStateFlow<SessionRef?>(null)
    val composerFocusRequest = _composerFocusRequest.asStateFlow()

    internal fun requestComposerFocus(ref: SessionRef) {
        _composerFocusRequest.value = ref
    }

    /** Each connected gateway's slash-command catalog (`commands.catalog`, `HermesAppModel.swift:1028-1033`). */
    internal val _commands = MutableStateFlow<Map<String, List<CommandEntry>>>(emptyMap())
    val commands = _commands.asStateFlow()

    /** The Ctrl+K palette and Ctrl+Shift+K gateway switcher (`isCommandPalettePresented`, `isGatewaySwitcherPresented`). */
    private val _commandPalettePresented = MutableStateFlow(false)
    val commandPalettePresented = _commandPalettePresented.asStateFlow()

    private val _gatewaySwitcherPresented = MutableStateFlow(false)
    val gatewaySwitcherPresented = _gatewaySwitcherPresented.asStateFlow()

    internal val slash = SlashRouter(this, client)

    private val _archivedChats = MutableStateFlow<Map<ProfileScope, LoadState<List<SessionSummary>>>>(emptyMap())
    val archivedChats = _archivedChats.asStateFlow()

    /** What fills each open session's context window, read when its sheet opens (`session.context_breakdown`). */
    internal val _contextBreakdowns = MutableStateFlow<Map<SessionRef, LoadState<ContextBreakdown>>>(emptyMap())
    val contextBreakdowns = _contextBreakdowns.asStateFlow()

    /** Each profile's plan usage (`usage.bars`). */
    internal val _usage = MutableStateFlow<Map<ProfileScope, LoadState<UsageBars>>>(emptyMap())
    val usage = _usage.asStateFlow()

    /** Bumped when a context changes, so a reading already under way for the old one is dropped. */
    internal var contextEpoch = 0

    private val _archivedChatsShown = MutableStateFlow(false)
    val archivedChatsShown = _archivedChatsShown.asStateFlow()

    private val _archivedDeletion = MutableStateFlow<SessionTarget?>(null)
    val archivedDeletion = _archivedDeletion.asStateFlow()

    /** Where an exported session is saved (`PlatformSeams.kt`; SAF on Android, fake in tests). */
    var fileSaver: FileSaver? = null

    /** Offers a message's file to another app (`FileProvider` on Android, fake in tests). */
    var fileSharer: FileSharer? = null

    /**
     * Where a file too large for one read is downloaded before it is saved or shared: private to
     * the app, never shared or backed up, emptied at launch (`cacheDir/downloads/` on Android).
     */
    var downloadFolder: java.io.File? = null

    /**
     * Where message files downloaded to this device are kept, one folder per gateway and file
     * ([MessageFiles.downloaded]): private to the app, not backed up, served only to the app the
     * user opens or shares one with (`filesDir/downloads/` on Android).
     */
    var downloadsRoot: java.io.File? = null

    /** Opens a downloaded file with an app the user picks (`ACTION_VIEW` on Android, fake in tests). */
    var fileOpener: FileOpener? = null

    /** The device's Downloads folder (`MediaStore.Downloads` on Android, fake in tests). */
    var publicDownloads: PublicDownloads? = null

    /**
     * How long a read the socket dropped under waits for the gateway to report its reconnect
     * before it is tried once more (`resume`); tests shorten it.
     */
    internal var reconnectGraceMs = RECONNECT_GRACE_MS

    /** Each chat's wait for a reconnect after its read dropped ([awaitReconnect]). */
    private val reconnectWaits = mutableMapOf<SessionRef, Job>()

    /** Each gateway's connection as [onConnectionChanged] last told it. */
    private val connectionStates = mutableMapOf<String, ConnectionState>()

    private val topicNamesByGateway = mutableMapOf<String, MutableMap<String, List<TopicName>>>()
    private val topicNamesAsked = mutableMapOf<String, MutableSet<String>>()
    private val cronJobsByGateway = mutableMapOf<String, MutableMap<String, List<CronJob>>>()

    private val projectsByGateway = mutableMapOf<String, MutableMap<String, List<ProjectInfo>>>()
    private val projectTreesByGateway = mutableMapOf<String, MutableMap<String, ProjectTree>>()

    /** Each project's own chat list (`projectSessions`), as the core's list rules keep it. */
    private val projectLists = mutableMapOf<Pair<ProfileScope, String>, ProjectList>()

    /** The open projects of the Projects tab on screen ([showProjects]). */
    private var shownProjects = emptySet<Pair<ProfileScope, String>>()
    internal val messagingSeen = mutableMapOf<SessionRef, MessagingMark>()
    private val retryDrafts = mutableMapOf<SessionRef, Pair<String, String>>()
    internal val flagWrites = mutableMapOf<SessionRef, FlagWrite>()

    /** The list each gateway last handed the chat cache, so an unchanged list is not written again. */
    private val savedLists = mutableMapOf<String, List<ProfileSessions>>()

    fun clearNotice() {
        _lastNotice.value = null
    }

    fun clearError() {
        _lastError.value = null
    }

    fun clearComposerFocusRequest() {
        _composerFocusRequest.value = null
    }

    fun profiles(gatewayId: String): List<ProfileSummary> =
        _recent.value[gatewayId]?.rawGroups?.map { it.profile }.orEmpty()

    /** The sidebar row's title, preferring what the session itself reported (`HermesAppModel.swift:247-249`). */
    fun titleFor(ref: SessionRef, fallback: String? = null): String =
        sessions.value[ref]?.marks?.value?.title?.takeIf { it.isNotEmpty() }
            ?: fallback?.takeIf { it.isNotEmpty() }
            ?: UNTITLED_SESSION

    /** A sidebar row or open session as session actions name it (`HermesAppModel.swift:1754-1756`). */
    fun target(ref: SessionRef, profile: String, title: String? = null): SessionTarget =
        SessionTarget(ref, profile, titleFor(ref, title))

    /** The currently selected session, as session actions name it (`HermesAppModel.swift:1544-1547`). */
    val focusedTarget: SessionTarget?
        get() {
            val session = _selected.value ?: return null
            return SessionTarget(session.ref, session.state.profile, titleFor(session.ref, null))
        }

    fun hasRestAccess(gatewayId: String): Boolean = client.hasRestAccess(gatewayId)

    fun refresh(gatewayId: String) = onModel {
        refreshRecent(gatewayId, manual = true)
        refreshJobs[gatewayId]?.join()
    }

    fun pinnedRows(gatewayId: String): List<PinnedRow> =
        _recent.value[gatewayId]?.pinned.orEmpty()

    fun messagingSections(gatewayId: String): List<MessagingSection> =
        _recent.value[gatewayId]?.messaging.orEmpty()

    fun messagingRow(ref: SessionRef): SessionSummary? =
        messagingRowForSession(_recent.value[ref.gatewayId]?.rawGroups.orEmpty(), ref.sessionId)

    fun messagingPlatform(ref: SessionRef): String? =
        messagingPlatformForSession(_recent.value[ref.gatewayId]?.rawGroups.orEmpty(), ref.sessionId)

    /**
     * The messaging platform that closed this chat (a newer session took it over there), or `null`.
     * A closed chat takes no more messages.
     */
    fun closedOn(ref: SessionRef): String? =
        _recent.value[ref.gatewayId]?.closedOn(ref.sessionId)

    fun sidebarRow(ref: SessionRef): SessionSummary? =
        _recent.value[ref.gatewayId]?.sidebarRow(ref.sessionId)

    internal fun attachmentMode(session: ChatSession): SessionAttachmentMode {
        val ref = session.ref
        messagingPlatform(ref)?.let { platform ->
            val resolved = SessionAttachmentMode.Messaging(platform)
            session.knownMode = resolved
            return resolved
        }
        if (session.createdHere || _bots.value.chats.containsKey(ref) || botForChat(ref) != null) {
            return SessionAttachmentMode.Native
        }
        val recent = _recent.value[ref.gatewayId]
        val group = recent?.rawGroups?.firstOrNull { it.profile.name == session.profile }
        if (group != null && group.sessions.any { it.sessionId == ref.sessionId }) {
            session.knownMode = SessionAttachmentMode.Native
            return SessionAttachmentMode.Native
        }
        session.knownMode?.let { return it }
        val reason = when {
            recent == null || recent.loading || recent.stale -> AttachmentModeUnknownReason.SidebarNotLoaded
            recent.error != null || group == null || group.error != null -> AttachmentModeUnknownReason.SidebarFailed
            group.messagingError != null -> AttachmentModeUnknownReason.MessagingListFailed
            else -> AttachmentModeUnknownReason.NotInLoadedSidebar
        }
        return SessionAttachmentMode.Unknown(reason)
    }

    internal fun sidebarRefreshJob(gatewayId: String): Job? = refreshJobs[gatewayId]

    fun isPinned(ref: SessionRef): Boolean = sidebarRow(ref)?.pinned == true

    fun isMarkedUnread(ref: SessionRef): Boolean =
        sessions.value[ref]?.marks?.value?.unread == true || sidebarRow(ref)?.unread == true

    fun setPinned(
        gatewayId: String,
        sessionId: String,
        profile: String,
        pinned: Boolean,
        nowMs: Long = System.currentTimeMillis(),
    ) = onModel {
        val ref = SessionRef(gatewayId, sessionId)
        val before = sidebarRow(ref)?.pinned ?: !pinned
        updateSidebarRows(ref) { it.copy(pinned = pinned) }
        noteFlagWrite(ref, pinned = pinned, nowMs = nowMs)
        try {
            client.setSessionPinned(gatewayId, sessionId, profile, pinned)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            clearFlagWrite(ref, clearPinned = true)
            updateSidebarRows(ref) { it.copy(pinned = before) }
            updateRecent(gatewayId) { it.copy(error = e.chatMessage()) }
        }
    }

    fun setUnreadMark(
        gatewayId: String,
        sessionId: String,
        profile: String,
        unread: Boolean,
        nowMs: Long = System.currentTimeMillis(),
    ) = onModel {
        val ref = SessionRef(gatewayId, sessionId)
        if (!unread) {
            sessions.value[ref]?.let { session ->
                session.state.unread = false
                session.publish()
            }
            if (sidebarRow(ref)?.unread != true) return@onModel
        }
        updateSidebarRows(ref) { it.copy(unread = unread) }
        noteFlagWrite(ref, unread = unread, nowMs = nowMs)
        try {
            client.setSessionUnread(gatewayId, sessionId, profile, unread)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            clearFlagWrite(ref, clearUnread = true)
            updateSidebarRows(ref) { it.copy(unread = !unread) }
            updateRecent(gatewayId) { it.copy(error = e.chatMessage()) }
        }
    }

    fun open(gatewayId: String, summary: SessionSummary): Job = onModel {
        val mode = summaryAttachmentMode(summary)
        openSessionInternal(gatewayId, summary.sessionId, summary.profile, summary.title, mode)
    }

    fun openSession(gatewayId: String, sessionId: String, profile: String, title: String? = null): Job = onModel {
        openSessionInternal(gatewayId, sessionId, profile, title, knownMode = null)
    }

    internal suspend fun openSessionInternal(
        gatewayId: String,
        sessionId: String,
        profile: String,
        title: String?,
        knownMode: SessionAttachmentMode? = null,
        foreground: Boolean = true,
        backgroundResume: Boolean = false,
    ) {
        val ref = SessionRef(gatewayId, sessionId)
        if (gateways().none { it.id == gatewayId }) return
        val existing = sessions.value[ref]
        if (existing != null && existing.profile != profile) {
            pauseComposerWork(existing)
            _lastError.value = "This session is already open under a different profile."
            return
        }
        val session = existing ?: ChatSession(SessionState(ref, profile, title)) {
            attachmentModeForRef(ref) is SessionAttachmentMode.Messaging
        }.also {
            _sessions.update { current -> current + (ref to it) }
        }
        if (knownMode != null) {
            session.knownMode = knownMode
        } else if (session.knownMode == null) {
            sidebarRow(ref)?.let { row -> session.knownMode = summaryAttachmentMode(row) }
        }
        if (foreground) select(session)
        chatCache.noteOpened(ref, session.profile)
        if (!session.state.historyLoaded && session.state.entries.isEmpty()) showCachedTranscript(session)
        if (!isGatewayPaused(gatewayId) && !hasCurrentHistory(session)) {
            if (backgroundResume) onModel { resume(session) } else resume(session)
        } else {
            restoreRetryDraft(session)
        }
    }

    internal fun isGatewayPaused(gatewayId: String): Boolean =
        gateways().any { it.id == gatewayId && it.paused }

    private fun attachmentModeForRef(ref: SessionRef): SessionAttachmentMode? {
        messagingPlatform(ref)?.let { return SessionAttachmentMode.Messaging(it) }
        return _sessions.value[ref]?.knownMode
    }

    private fun summaryAttachmentMode(summary: SessionSummary): SessionAttachmentMode? {
        val source = summary.source?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        return if (isMessagingSource(source)) {
            SessionAttachmentMode.Messaging(sessionSourceLabel(source) ?: source)
        } else {
            SessionAttachmentMode.Native
        }
    }

    /**
     * The chat's on-device copy, decrypted only now that it is opened, shown while its live history
     * has not loaded. The copy is read-only: sending waits for the live history, as it always has.
     */
    internal fun showCachedTranscript(session: ChatSession) {
        if (!chatCache.isEnabled) return
        onModel {
            val cached = chatCache.readTranscript(session.ref, session.profile) ?: return@onModel
            if (sessions.value[session.ref] === session && session.state.showCached(cached)) session.publish()
        }
    }

    /** Keeps the chat's settled timeline on the device once the write delay passes, never mid-turn. */
    private fun saveTranscript(session: ChatSession) {
        if (!chatCache.isEnabled) return
        val ref = session.ref
        chatCache.saveTranscript(ref, session.profile) {
            val settled = sessions.value[ref] === session && hasCurrentHistory(session) &&
                !session.state.isRunning && !session.submitting && !session.awaitingTurn
            if (settled) session.state.title to session.state.entries else null
        }
    }

    /** Keeps the gateway's live list on the device; a copy still waiting for its live read is not rewritten. */
    private fun saveList(gatewayId: String) {
        if (!chatCache.isEnabled) return
        chatCache.saveList(gatewayId) {
            val groups = _recent.value[gatewayId]?.takeUnless { it.stale }?.rawGroups
            groups?.takeIf { it.isNotEmpty() && savedLists[gatewayId] != it }?.also { savedLists[gatewayId] = it }
        }
    }

    /**
     * Shows each gateway's on-device chat list while its live read has not landed (a cold start).
     * Only the lists are decrypted now; a chat's timeline waits until it is opened. The list's
     * layout comes first, so the rows draw once, under the tab and in the sections they were left in.
     */
    fun showCachedLists(): Job = onModel {
        if (!chatCache.isEnabled) return@onModel
        chatCache.readLayout()?.let(::restoreListLayout)
        val active = activeGatewayId()
        for (gateway in gateways().sortedByDescending { it.id == active }) {
            val groups = chatCache.readList(gateway.id) ?: continue
            if (gateways().none { it.id == gateway.id } || !_recent.value[gateway.id]?.rawGroups.isNullOrEmpty()) continue
            updateRecent(gateway.id) { it.copy(stale = true) }
            rebuildSidebarSections(gateway.id, groups)
        }
        // The chat on screen and the unsent text come after the list, apart from it: the list draws first.
        onModel { restore.restore() }
    }

    /**
     * The gateway was edited to lead elsewhere or its credentials changed: its copies go, and what
     * it shows now is not written back until a live read from it settles.
     */
    fun forgetCachedGateway(gatewayId: String) {
        savedLists.remove(gatewayId)
        forgetListLayout(gatewayId)
        chatCache.forgetGateway(gatewayId)
        restore.gatewayLeft(gatewayId, removed = false)
        // Another server's files may sit at the same paths: its downloads are not these.
        messageFiles.forget(gatewayId, deleteDownloads = true)
        if (gatewayId in _recent.value) updateRecent(gatewayId) { it.copy(stale = true) }
    }

    /** Deletes every chat list and chat kept on this device; returns the bytes freed. The screen keeps what it shows. */
    suspend fun clearChatCache(): Long {
        savedLists.clear()
        return chatCache.clear()
    }

    /** The bytes the chat cache takes on this device. */
    suspend fun chatCacheSize(): Long = chatCache.sizeBytes()

    /** Settings ▸ Clear downloaded files: deletes every message file downloaded to this device; the bytes freed. */
    suspend fun clearDownloadedFiles(): Long = messageFiles.clearDownloads()

    /** The bytes the downloaded message files take on this device. */
    suspend fun downloadedFilesSize(): Long = messageFiles.downloadsSize()

    /** The app left the screen: lists and chats still waiting out the write delay are written now. */
    fun flushChatCache(): Job? = chatCache.flush()

    // MARK: - The Chats list's layout (Build 13)

    private val _listLayout = MutableStateFlow(ChatListLayout())

    /** The tab, open sections and scroll the Chats list was left with; it outlives the screen. */
    val listLayout = _listLayout.asStateFlow()

    private val _restoredListAnchors = MutableStateFlow<Map<String, ListAnchor>>(emptyMap())

    /** The rows an earlier run's list was scrolled to, by gateway, until the screen has scrolled back once. */
    val restoredListAnchors = _restoredListAnchors.asStateFlow()

    fun selectListTab(tab: ChatListTab): Job = onModel {
        changeListLayout { it.selected(activeGatewayId() ?: gateways().firstOrNull()?.id, tab) }
    }

    /** "All gateways" is chosen for the lists and kept on the device. */
    val showAllGateways: Boolean get() = _listLayout.value.showAllGateways

    /** The shared scope for chat, project, messaging, bot, and related lists. */
    val listedGateways: List<GatewayConfig>
        get() {
            val all = gateways()
            val active = activeGatewayId() ?: all.firstOrNull()?.id
            return scopedGateways(all.sortedByDescending { it.id == active }, active, showAllGateways) { it.id }
        }

    fun setShowAllGateways(showAll: Boolean): Job = onModel { updateShowAllGateways(showAll) }

    internal fun updateShowAllGateways(showAll: Boolean) {
        changeListLayout { it.copy(showAllGateways = showAll) }
    }

    fun toggleListSection(gatewayId: String, key: String): Job = onModel { changeListLayout { it.toggled(gatewayId, key) } }

    fun setListAnchor(gatewayId: String, anchor: ListAnchor?): Job = onModel { changeListLayout { it.anchored(gatewayId, anchor) } }

    /** The screen scrolled back to [gatewayId]'s restored row, or gave up on it. */
    fun listAnchorRestored(gatewayId: String): Job = onModel { _restoredListAnchors.update { it - gatewayId } }

    /** Every change waits out the cache's write delay, then the layout as it is then is written. */
    private fun changeListLayout(change: (ChatListLayout) -> ChatListLayout) {
        val next = change(_listLayout.value)
        if (next == _listLayout.value) return
        val scopeChanged = next.showAllGateways != showAllGateways
        _listLayout.value = next
        if (scopeChanged) refreshSearchScope()
        chatCache.saveLayout { _listLayout.value }
    }

    /** A choice made in this run before the copy was read stays. */
    private fun restoreListLayout(saved: ChatListLayout) {
        val current = _listLayout.value
        val restored = saved.copy(
            tab = current.tab.takeUnless { it == ChatListTab.Chats } ?: saved.tab,
            showAllGateways = current.showAllGateways || saved.showAllGateways,
            gateways = saved.gateways + current.gateways.mapValues { (id, part) ->
                val previous = saved.gateways[id]
                part.copy(
                    tab = part.tab ?: previous?.tab,
                    expanded = (previous?.expanded.orEmpty() + part.expanded).toList().takeLast(ChatListLayout.MAX_SECTIONS).toSet(),
                    anchor = part.anchor ?: previous?.anchor,
                )
            },
        )
        _listLayout.value = restored
        refreshSearchScope()
        _restoredListAnchors.value = saved.gateways.mapNotNull { (id, part) -> part.anchor?.let { id to it } }.toMap()
    }

    private fun forgetListLayout(gatewayId: String) {
        _restoredListAnchors.update { it - gatewayId }
        changeListLayout { it.withoutGateway(gatewayId) }
    }

    /**
     * A live list of [gatewayId] arrived: the chats it no longer has lose their copies on the device
     * now. Only profiles it read are looked at, so other profiles' copies stay. A profile listed in
     * full names every chat it has; one cut at [RECENT_LIMIT] (or whose messaging rows were not all
     * read) only drops the chats the list shown before placed inside the new one's window: a chat
     * that merely aged out of the window is still on the gateway. Open chats keep their copies.
     */
    private fun forgetChatsNoLongerListed(gatewayId: String, listed: List<ProfileSessions>) {
        if (!chatCache.isEnabled) return
        val before = _recent.value[gatewayId]?.rawGroups.orEmpty().associateBy { it.profile.name }
        val open = sessions.value.keys.filter { it.gatewayId == gatewayId }.mapTo(hashSetOf()) { it.sessionId }
        val profiles = mutableMapOf<String, ListedProfile>()
        for (group in listed) {
            if (group.error != null) continue
            val ids = (group.sessions + group.messaging).mapTo(hashSetOf()) { it.sessionId }
            val cut = group.sessions.size >= RECENT_LIMIT || group.messaging.size >= RECENT_LIMIT || group.messagingError != null
            val oldest = group.sessions.mapNotNull { it.updatedAt }.minOrNull()
            val gone = if (!cut) {
                null
            } else {
                before[group.profile.name]?.sessions.orEmpty()
                    .filter { it.sessionId !in ids && oldest != null && (it.updatedAt ?: 0u) >= oldest }
                    .mapTo(hashSetOf()) { it.sessionId }
            }
            profiles[group.profile.name] = ListedProfile(ids, gone)
        }
        if (profiles.isEmpty()) return
        chatCache.forgetMissing(gatewayId) { profile, sessionId ->
            val rule = profiles[profile] ?: return@forgetMissing false
            sessionId !in open && sessionId !in rule.ids && (rule.gone == null || sessionId in rule.gone)
        }
    }

    /** A profile's chats in a live list; [gone] is `null` when the list names all of them. */
    private class ListedProfile(val ids: Set<String>, val gone: Set<String>?)

    /** Open the newest session in [project] if one exists, or create a new session in [project]'s primary folder. */
    fun openProject(gatewayId: String, profile: String, project: ProjectInfo) = onModel {
        val existing = _recent.value[gatewayId]?.profiles
            ?.firstOrNull { it.profile.name == profile }
            ?.projectGroups
            ?.firstOrNull { it.project?.id == project.id }
            ?.sessions
            ?.firstOrNull()
        if (existing != null) {
            open(gatewayId, existing).join()
        } else {
            openDraft(
                gatewayId = gatewayId,
                profile = profile,
                projectId = project.id,
                projectLabel = project.name,
                cwd = project.primaryPath,
                select = true,
            ).join()
        }
    }

    /** Start a new local draft chat in [project]'s folder (session created on first send). */
    fun newSession(project: ProjectNode, scope: ProfileScope): Job =
        openDraft(
            gatewayId = scope.gatewayId,
            profile = scope.profile,
            projectId = project.id.takeUnless { project.isNoProject },
            projectLabel = project.label.takeUnless { project.isNoProject },
            cwd = project.path,
            select = true,
        )

    /** Open a new local draft chat immediately (no gateway `session.create` until first send). */
    fun newSession(gatewayId: String, profile: String? = null, cwd: String? = null, select: Boolean = false) =
        openDraft(gatewayId = gatewayId, profile = profile, cwd = cwd, select = select)

    /** A session just created by New chat, open in this app; until its first prompt it is a new chat. */
    internal fun addNewChat(gatewayId: String, snapshot: SessionSnapshot, cwd: String?): ChatSession {
        val ref = SessionRef(gatewayId, snapshot.sessionId)
        val session = ChatSession(SessionState(ref, snapshot.profile)) { messagingPlatform(ref) != null }
        session.createdHere = true
        session.createdCwd = cwd
        session.state.load(snapshot, includesMessages = true)
        session.publish()
        _sessions.update { it + (ref to session) }
        return session
    }

    fun showRecent() = onModel {
        restore.navigated()
        val previous = _selected.value
        previous?.let(::pauseComposerWork)
        _selected.value = null
        if (previous != null && previous.isLocalDraft) {
            onLeaveDraft(previous)
        }
        dismissComposerControls(except = null)
        rail.onSelectedSessionChanged()
    }

    fun retry(session: ChatSession) = onModel {
        // A bot's placeholder is never listed: only its bot can be opened again.
        if (sessions.value[session.ref] !== session && !session.isBotPlaceholder) return@onModel
        // A bot's chat whose open failed opens the bot again, as the tap did.
        val bot = session.retryBotId?.let { bot(it) }
        if (bot != null) openBotChat(bot) else if (!session.isBotPlaceholder) resume(session)
    }

    fun editDraft(session: ChatSession, text: String) = onModel {
        session.editDraft(text)
        if (session.isLocalDraft) saveDraftRecord(session)
    }

    internal fun appendToComposer(ref: SessionRef, text: String) {
        val session = _sessions.value[ref] ?: return
        val current = session.draft.value
        val separator = if (current.isEmpty() || current.last().isWhitespace()) "" else " "
        session.editDraft("$current$separator$text ")
        if (session.isLocalDraft) saveDraftRecord(session)
        _composerFocusRequest.value = ref
    }

    fun send(session: ChatSession) = onModel {
        val ref = session.ref
        if (selected.value !== session || sessions.value[ref] !== session) return@onModel
        if (session.isLocalDraft) {
            sendDraft(session)
            return@onModel
        }
        // §3o.C: nor while the picks made during the load are applied.
        if (!isConnected(ref.gatewayId) || !hasCurrentHistory(session) || session.holdsPicks) return@onModel
        closedOn(ref)?.let { platform ->
            _lastError.value = "This chat is closed in $platform; it takes no more messages."
            return@onModel
        }
        session.setShareLandedNotice(false)
        val draft = session.draft.value
        if (!draft.trimStart().startsWith("/") && session.outgoing.items.isNotEmpty()) {
            sendWithAttachments(session, draft)
        } else if (!session.outgoing.promptBlocked && session.outgoing.pick == null) {
            submit(draft, session, clearDraft = draft, composer = ChatAttachmentPick(session, session.profile, activeGatewayId()))
        }
    }

    /**
     * Send [raw] from [session] (`HermesAppModel.swift:1097-1152`). What the user typed passes
     * Hermes Bots' composer middleware first (`/new` in a Bot Chat, `@bot` notes) before slash
     * routing or prompt submission.
     */
    suspend fun submit(
        raw: String,
        session: ChatSession,
        display: String? = null,
        asCommand: Boolean = true,
        clearDraft: String? = null,
    ) = submit(raw, session, display, asCommand, clearDraft, composer = null)

    private suspend fun submit(
        raw: String,
        session: ChatSession,
        display: String? = null,
        asCommand: Boolean = true,
        clearDraft: String? = null,
        composer: ChatAttachmentPick?,
    ) {
        val ref = session.ref
        if (sessions.value[ref] !== session || session.outgoing.promptBlocked) return
        var text = raw.trim()
        if (text.isEmpty()) return
        if (!isConnected(ref.gatewayId)) {
            _lastError.value = HermesException.NotConnected().chatMessage()
            return
        }
        if (asCommand && display == null) {
            val rewritten = applyBotMiddleware(text, session)
            if (rewritten != null) {
                text = rewritten
            }
        }
        if (session.outgoing.promptBlocked || (composer != null && !isAttachmentOwnerCurrent(composer))) return
        // A typed `/command` runs instead (`HermesAppModel.swift:1112-1115`), even during a turn:
        // `/stop`, `/steer` and `/queue` are for exactly then.
        if (asCommand && text.startsWith("/")) {
            if (clearDraft != null && session.draft.value == clearDraft) session.editDraft("")
            slash.run(text, session)
            return
        }
        // During a turn the gateway queues it to run after (macOS: "Send — queues behind the running turn").
        if (session.submitting || session.awaitingTurn) return
        submitPrompt(session, text, display = display, clearDraft = clearDraft)
    }

    internal enum class SubmitOutcome { Sent, Ambiguous, Unsent }

    /**
     * Send [text] as a prompt in [session] (`submit(_:in:display:asCommand: false)`). [display] is
     * what the chat shows when it is not the text sent (a skill's invocation, not its body).
     */
    internal suspend fun submitPrompt(
        session: ChatSession,
        text: String,
        display: String? = null,
        clearDraft: String? = null,
        prepared: PreparedChatAttachments? = null,
    ): SubmitOutcome {
        val state = session.state
        val ref = session.ref
        val gateway = gateways().firstOrNull { it.id == ref.gatewayId } ?: return SubmitOutcome.Unsent
        if (!isConnected(ref.gatewayId)) {
            _lastError.value = HermesException.NotConnected().chatMessage()
            return SubmitOutcome.Unsent
        }
        val outgoing = session.outgoing
        if (session.submitting || (prepared == null && outgoing.promptBlocked) ||
            (prepared != null && (outgoing.attempt !== prepared.attempt || !isAttachmentOwnerCurrent(prepared.attempt.owner)))
        ) return SubmitOutcome.Unsent
        val shown = if (prepared == null) display?.trim()?.takeIf { it.isNotEmpty() } ?: text else display.orEmpty()
        val profile = prepared?.attempt?.owner?.profile ?: state.profile
        val epoch = session.connectionEpoch
        val turnWasRunning = state.isRunning
        session.submitting = true
        session.turnObserved = false
        // Behind a running turn the bubble waits for its turn (`SessionState.holdUserMessage`), so the
        // reply being written comes first.
        val queues = turnWasRunning && prepared == null
        val optimistic = if (queues) null else state.appendUserMessage(shown, gateway.operatorName, prepared?.sent.orEmpty())
        if (prepared == null && state.title == null) state.title = titleFromPrompt(shown)
        state.interrupted = false
        session.publish()
        syncDockBadge(requestAttention = false)
        try {
            val receipt = client.submitPrompt(ref.gatewayId, ref.sessionId, profile, text, prepared?.rows.orEmpty())
            if (prepared != null) {
                if (receipt.status !in listOf("started", "queued", "terminal") || receipt.admissionId.isBlank()) {
                    throw HermesException.Protocol("The gateway did not confirm prompt admission.")
                }
                // A sent image's copy stays for its bubble's thumbnail until the chat closes.
                val kept = prepared.sent.mapNotNull { it.preview }
                outgoing.sentPreviews += kept
                deleteComposerFiles(outgoing.items.mapNotNull { it.local?.file }.filterNot { it in kept })
                outgoing.items.clear()
                outgoing.publish()
            }
            if (sessions.value[ref] !== session || session.profile != profile) return SubmitOutcome.Ambiguous
            val waits = receipt.status == "queued" && turnWasRunning
            // A prompt queued behind a running turn has nothing to await: that turn already shows Stop.
            session.awaitingTurn = session.connectionEpoch == epoch && !session.turnObserved && !(queues && waits) &&
                (receipt.status == "started" || receipt.status == "queued")
            if (prepared != null && state.title == null) state.title = titleFromPrompt(shown.ifBlank { prepared.names.first() })
            if (queues) {
                if (waits && receipt.admissionId.isNotBlank()) {
                    state.holdUserMessage(receipt.admissionId, shown, gateway.operatorName)
                } else {
                    state.appendUserMessage(shown, gateway.operatorName)
                }
            }
            if (waits) state.appendNotice("Queued — runs after the current turn.")
            if (clearDraft != null && session.draft.value == clearDraft &&
                (prepared == null || prepared.draftRevision == session.draftRevision)
            ) session.editDraft("")
            return SubmitOutcome.Sent
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (prepared != null) {
                val refused = e.definiteAttachmentRefusal()
                if (refused) {
                    optimistic?.let(state::removeUserMessage)
                    outgoing.error = "Could not send the message. " + e.chatMessage()
                } else {
                    outgoing.blocked = true
                    outgoing.error = "The gateway may have received the message. Sending is paused in this draft."
                }
                outgoing.publish()
                return if (refused) SubmitOutcome.Unsent else SubmitOutcome.Ambiguous
            } else if (e.isAmbiguousSubmitError()) {
                val note = "Delivery unconfirmed — check before retrying"
                _lastError.value = note
                state.appendNotice(note, Notice.Kind.Error)
                return SubmitOutcome.Ambiguous
            } else {
                optimistic?.let(state::removeUserMessage)
                val message = e.chatMessage()
                _lastError.value = message
                state.appendNotice(message, Notice.Kind.Error)
                return SubmitOutcome.Unsent
            }
        } finally {
            session.submitting = false
            session.publish()
            syncBackgroundWork()
        }
    }

    /** Replace [session]'s draft and focus its composer (`insertIntoComposer`). */
    fun setDraft(session: ChatSession, text: String) {
        session.editDraft(text)
        _composerFocusRequest.value = session.ref
    }

    /** A line in [session]'s transcript: a slash command's answer. */
    internal fun appendNotice(session: ChatSession, text: String, kind: Notice.Kind = Notice.Kind.Info) {
        session.state.appendNotice(text, kind)
        session.publish()
    }

    // MARK: - Command palette, gateway switcher & slash commands (A7)

    fun presentCommandPalette(presented: Boolean = true) {
        if (presented) _gatewaySwitcherPresented.value = false
        _commandPalettePresented.value = presented
    }

    fun presentGatewaySwitcher(presented: Boolean = true) {
        if (presented) _commandPalettePresented.value = false
        _gatewaySwitcherPresented.value = presented
    }

    /** The gateway's command catalog, for routing and the palette (`loadCommands`). */
    internal suspend fun loadCommands(gatewayId: String) {
        if (!isConnected(gatewayId)) return
        val catalog = try {
            client.commandsCatalog(gatewayId, null, null)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            return
        }
        if (gateways().any { it.id == gatewayId }) _commands.update { it + (gatewayId to catalog) }
    }

    /** Stop the selected chat's turn (Ctrl+., `interruptFocused`). */
    fun launchInterruptFocused(): Job = onModel {
        val ref = _selected.value?.ref ?: return@onModel
        interrupt(ref)
    }

    /** Ctrl+R: refresh every connected gateway's sessions (`refreshAllSidebars`). */
    fun refreshAll(): Job = onModel {
        for (gateway in gateways()) {
            if (isConnected(gateway.id)) {
                refreshRecent(gateway.id, manual = true)
                refreshJobs[gateway.id]?.join()
            }
        }
    }

    /**
     * `/steer` and the composer's Steer while a turn runs (`HermesAppModel.swift:1216-1225`): `true`
     * when the turn took it, `false` when it did not or the call failed.
     */
    internal suspend fun steer(session: ChatSession, text: String): Boolean {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) return false
        val ref = session.ref
        return try {
            val status = client.steer(ref.gatewayId, ref.sessionId, session.state.profile, trimmed)
            appendNotice(session, if (status == "rejected") "The turn did not take the steer." else "Steering: $trimmed")
            status != "rejected"
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            false
        }
    }

    /** `true` when the gateway took [mode] (`setApprovalMode`). */
    internal suspend fun setApprovalMode(session: ChatSession, mode: String): Boolean {
        val ref = session.ref
        return try {
            client.setApprovalMode(ref.gatewayId, ref.sessionId, session.state.profile, mode)
            session.state.updateInfo { it.copy(approvalMode = mode) }
            session.publish()
            true
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            false
        }
    }

    /** `true` when the gateway took [effort] (`setReasoning`). */
    internal suspend fun setReasoning(session: ChatSession, effort: String): Boolean {
        val ref = session.ref
        return try {
            client.setReasoning(ref.gatewayId, ref.sessionId, session.state.profile, effort)
            session.state.updateInfo { it.copy(reasoningEffort = effort) }
            session.publish()
            true
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            false
        }
    }

    /**
     * `/retry`: remove the last user turn and send its text again (`HermesAppModel.swift:1991-2003`).
     */
    internal suspend fun retry(target: SessionTarget) {
        // A closed messaging chat takes no resend: refuse before the undo removes the turn.
        closedOn(target.ref)?.let { platform ->
            _lastError.value = "This chat is closed in $platform; it takes no more messages."
            return
        }
        val outcome = edit(target.ref) {
            client.undoTurns(target.ref.gatewayId, target.ref.sessionId, target.profile, 1u)
        } ?: return
        val text = outcome.targetText?.trim().orEmpty()
        if (outcome.rewoundCount == 0u || text.isEmpty()) {
            sessions.value[target.ref]?.let {
                appendNotice(it, "Nothing to retry: the session has no user message yet.")
            }
            return
        }
        fun keepUndone() {
            if (gateways().none { it.id == target.ref.gatewayId }) return
            retryDrafts[target.ref] = target.profile to text
            sessions.value[target.ref]?.let(::restoreRetryDraft)
            postNotice(RETRY_UNDONE_NOTICE)
        }
        val session = sessions.value[target.ref]
        if (session == null || session.profile != target.profile) {
            keepUndone()
            return
        }
        resume(session)
        if (sessions.value[target.ref] !== session || session.profile != target.profile) {
            keepUndone()
            return
        }
        if (closedOn(target.ref) != null || session.outgoing.promptBlocked || session.submitting) {
            keepUndone()
            return
        }
        if (submitPrompt(session, text) == SubmitOutcome.Unsent) {
            keepUndone()
        }
    }

    private fun restoreRetryDraft(session: ChatSession) {
        val ref = session.ref
        val saved = retryDrafts[ref] ?: return
        if (sessions.value[ref] !== session || session.profile != saved.first || session.openingEvents != null) return
        retryDrafts.remove(ref)
        val draft = session.draft.value
        session.editDraft(if (draft.isEmpty()) saved.second else "$draft\n${saved.second}")
        appendNotice(session, RETRY_UNDONE_NOTICE)
    }

    // MARK: - Controls & prompt responses (`HermesAppModel.swift:1196-1331`)

    suspend fun interrupt(ref: SessionRef) {
        val session = sessions.value[ref] ?: return
        if (session.outgoing.attempt?.isAdmitting == false) {
            pauseComposerWork(session)
            if (!session.state.isRunning) return
        }
        session.state.interrupted = true
        session.publish()
        syncDockBadge(requestAttention = false)
        try {
            client.interrupt(ref.gatewayId, ref.sessionId, session.state.profile)
            session.awaitingTurn = false
            session.turnObserved = true
            session.state.abandonTurn(note = "Stopped.", kind = Notice.Kind.Stopped)
            session.publish()
            syncBackgroundWork()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            session.state.interrupted = false
            session.publish()
            syncDockBadge(requestAttention = false)
            _lastError.value = e.chatMessage()
        }
    }

    fun launchInterrupt(ref: SessionRef): Job = onModel {
        interrupt(ref)
    }

    suspend fun interruptRunningSessions() {
        val running = sessions.value.values.filter { it.state.isRunning || it.submitting || it.awaitingTurn }.map { it.ref }
        for (ref in running) {
            interrupt(ref)
        }
    }

    fun launchInterruptRunningSessions(): Job = onModel {
        interruptRunningSessions()
    }

    /**
     * Answer an approval with one of its choices. One answer at a time, and none to a request this
     * chat already shows answered or settled; a failure stays on the request's card
     * ([ChatSession.promptAnswers]) for the user to send again.
     */
    fun respondApproval(request: ApprovalRequest, choice: String): Job = onModel {
        sendApproval(request, choice)
    }

    /** [respondApproval]'s work; `false` when another answer to [request] is already on its way. */
    private suspend fun sendApproval(request: ApprovalRequest, choice: String): Boolean {
        val ref = request.ref
        val session = sessions.value[ref]
        val shown = session?.state?.approval(request.promptId)
        if (shown != null && shown.executionGeneration != request.executionGeneration) {
            _lastError.value = "This request changed. Review it again."
            return false
        }
        if (session != null && !session.beginAnswer(request.id, PromptAnswer.Sending(choice))) return false
        try {
            client.respondApproval(ref.gatewayId, ref.sessionId, request.promptId, choice, request.executionGeneration)
            session?.endAnswer(request.id)
            if (session != null && sessions.value[ref] === session &&
                session.state.approval(request.promptId)?.executionGeneration == request.executionGeneration
            ) {
                session.state.resolveApproval(request, choice)
                session.publish()
                withdrawPromptNotification(ref, request.promptId)
            }
        } catch (e: HermesException.StalePrompt) {
            session?.endAnswer(request.id)
            _lastError.value = e.chatMessage()
        } catch (e: Exception) {
            val current = session?.state?.approval(request.promptId)
            session?.endAnswer(request.id, PromptAnswer.Failed(e.chatMessage(), choice = choice).takeIf {
                e !is CancellationException && current?.id == request.id && current.isPendingRequest
            })
            if (e is CancellationException) throw e
            if (session == null) _lastError.value = e.chatMessage()
        }
        return true
    }

    /**
     * Answer an approval from its notification's action; [choice] is one of the gateway's choice ids.
     * The guards of the chat's own card: nothing is sent for a request this process does not show
     * waiting (answered, settled or withdrawn: [NotificationAnswer.Stale]; a chat not open since the
     * app restarted: [NotificationAnswer.Unknown]), for a choice the gateway did not offer, or while
     * another answer to it is on its way. A failure also shows on the chat's card, with Retry.
     */
    fun answerApprovalFromNotification(ref: SessionRef, promptId: String, choice: String, executionGeneration: Long?): Deferred<NotificationAnswer> =
        scope.async {
            val session = sessions.value[ref] ?: return@async NotificationAnswer.Unknown
            val request = session.state.approval(promptId)
            if (request != null && request.executionGeneration != executionGeneration) {
                _lastError.value = "This request changed. Review it again."
                return@async NotificationAnswer.Stale
            }
            if (request == null || !request.isPendingRequest || choice !in request.choices) return@async NotificationAnswer.Stale
            if (!sendApproval(request, choice)) return@async NotificationAnswer.InFlight
            val failed = sessions.value[ref]?.promptAnswers?.value?.get(request.id) as? PromptAnswer.Failed
            val answered = sessions.value[ref]?.state?.approval(promptId)
            when {
                answered?.executionGeneration != executionGeneration -> NotificationAnswer.Stale
                failed != null -> NotificationAnswer.Failed(failed.message)
                answered?.resolution == choice -> NotificationAnswer.Sent(choice)
                else -> NotificationAnswer.Stale
            }
        }

    /** Answer a clarify ([answers] by question id), or skip it with `null`; as [respondApproval]. */
    fun respondClarify(request: ClarifyRequest, answers: Map<String, String>?): Job = onModel {
        val ref = request.ref
        val session = sessions.value[ref]
        if (session != null && !session.beginAnswer(request.id, PromptAnswer.Sending())) return@onModel
        try {
            client.respondClarify(ref.gatewayId, ref.sessionId, request.requestId, answers)
            sessions.value[ref]?.let { current ->
                val resolution = answers?.let(ClarifyRequest.Resolution::Submitted)
                    ?: ClarifyRequest.Resolution.Cancelled
                current.state.resolveClarify(request.requestId, resolution)
                current.publish()
            }
            session?.endAnswer(request.id)
            withdrawPromptNotification(ref, request.requestId)
        } catch (e: Exception) {
            session?.endAnswer(request.id, PromptAnswer.Failed(e.chatMessage(), answers = answers).takeUnless { e is CancellationException })
            if (e is CancellationException) throw e
            if (session == null) _lastError.value = e.chatMessage()
        }
    }

    /**
     * Answer a sudo / secret prompt (`HermesAppModel.swift:1297-1318`); `""` is Cancel. One answer at
     * a time per request. The value goes to the gateway and nowhere else: not into state, the chat
     * cache, a failure or a log.
     */
    suspend fun respondSecureInput(request: SecureInputRequest, value: String) {
        val ref = request.ref
        val id = request.requestId
        if (_secureInputAnswers.value[id] is PromptAnswer.Sending) return
        // Answered or withdrawn meanwhile (a second tap on a closing sheet): nothing to send.
        if (sessions.value[ref]?.state?.secureInputs?.none { it.requestId == id } == true) return
        _secureInputAnswers.update { it + (id to PromptAnswer.Sending()) }
        var failure: PromptAnswer.Failed? = null
        try {
            when (request.kind) {
                is SecureInputRequest.Kind.Sudo -> client.respondSudo(ref.gatewayId, id, value)
                is SecureInputRequest.Kind.Secret -> client.respondSecret(ref.gatewayId, id, value)
            }
            sessions.value[ref]?.let { session ->
                session.state.removeSecureInput(id)
                session.publish()
            }
            withdrawPromptNotification(ref, id)
        } catch (e: HermesException.Unavailable) {
            sessions.value[ref]?.let { session ->
                session.state.removeSecureInput(id)
                session.publish()
            }
            withdrawPromptNotification(ref, id)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            val message = e.chatMessage()
            failure = PromptAnswer.Failed(message)
            _lastError.value = when (request.kind) {
                is SecureInputRequest.Kind.Sudo -> "Could not send sudo password: $message"
                is SecureInputRequest.Kind.Secret -> "Could not send secret: $message"
            }
        } finally {
            val failed = failure
            _secureInputAnswers.update { if (failed != null) it + (id to failed) else it - id }
        }
    }

    fun launchRespondSecureInput(request: SecureInputRequest, value: String): Job = onModel {
        respondSecureInput(request, value)
    }

    fun closeSession(ref: SessionRef) {
        closeSessionLocal(ref)
    }

    suspend fun resync(ref: SessionRef) {
        val session = sessions.value[ref] ?: return
        resume(session)
    }

    /** Jump to or open a session named in the cross-session global roster (`HermesAppModel+Workspace.swift:880`). */
    fun openGlobalRosterSession(gatewayId: String, sessionId: String, fallbackProfile: String): Job {
        var profile = fallbackProfile
        var title: String? = null
        for (group in _recent.value[gatewayId]?.rawGroups.orEmpty()) {
            val match = group.sessions.firstOrNull { it.sessionId == sessionId } ?: continue
            profile = group.profile.name
            title = match.title
            break
        }
        return openSession(gatewayId, sessionId, profile, title)
    }

    fun launchResync(ref: SessionRef): Job = onModel {
        resync(ref)
    }

    // MARK: - Notifications & background work (`HermesAppModel+Notifications.swift`)

    fun setAppActive(active: Boolean) {
        val woke = active && !botTasks.appActive
        botTasks.appActive = active
        _appActive.value = active
        restore.screenChanged(active)
        handleAppActiveChanged(active)
        rail.onAppActiveChanged(active)
        if (woke && botTasks.panesShown > 0) {
            onModel { botPollTick() }
        }
    }

    fun setNotificationsEnabled(enabled: Boolean) {
        val current = notificationPreferences.value
        if (current.enabled == enabled) return
        preferences.setNotificationPreferences(current.copy(enabled = enabled))
        if (enabled) {
            notificationDeliverer.requestAuthorizationIfNeeded()
        } else {
            val ids = activePromptNotifications.keys.toList()
            activePromptNotifications.clear()
            notificationDeliverer.withdraw(ids)
            withdrawReplyNotifications { true }
        }
        syncDockBadge(requestAttention = false)
    }

    fun setNotificationSoundEnabled(enabled: Boolean) {
        val current = notificationPreferences.value
        if (current.soundEnabled == enabled) return
        preferences.setNotificationPreferences(current.copy(soundEnabled = enabled))
    }

    fun setDockBadgeEnabled(enabled: Boolean) {
        val current = notificationPreferences.value
        if (current.dockBadgeEnabled == enabled) return
        preferences.setNotificationPreferences(current.copy(dockBadgeEnabled = enabled))
        syncDockBadge(requestAttention = false)
    }

    fun setReplyNotificationsEnabled(enabled: Boolean) {
        val current = notificationPreferences.value
        if (current.repliesEnabled == enabled) return
        preferences.setNotificationPreferences(current.copy(repliesEnabled = enabled))
        if (enabled) {
            notificationDeliverer.requestAuthorizationIfNeeded()
        } else {
            withdrawReplyNotifications { true }
        }
    }

    /** Keeps the gateways connected while the app is closed (`ActiveWorkService`). */
    fun setStayConnected(enabled: Boolean) {
        val current = notificationPreferences.value
        if (current.stayConnected == enabled) return
        preferences.setNotificationPreferences(current.copy(stayConnected = enabled))
        if (enabled) notificationDeliverer.requestAuthorizationIfNeeded()
        syncBackgroundWork()
    }

    /**
     * Notifies the chats the gateway now lists as unread with a finished reply ([ReplyWatcher]),
     * unless the chat is on screen, and withdraws the notifications of chats read since. Reads
     * every row of the list, the platform chats' too.
     */
    private fun noteReplies(gatewayId: String, groups: List<ProfileSessions>) {
        if (isGatewayPaused(gatewayId)) return
        val rows = groups.filter { it.error == null }.flatMap { group ->
            group.sessions.map { ReplyWatcher.Row(group.profile.name, it) } +
                group.messaging.map { ReplyWatcher.Row(group.profile.name, it, it.source?.takeIf(String::isNotBlank)) }
        }
        val changes = replyWatcher.observe(gatewayId, rows)
        val read = changes.read.map { SessionRef(gatewayId, it) }.filter { it in activeReplyNotifications }
        if (read.isNotEmpty()) {
            activeReplyNotifications.removeAll(read.toSet())
            notificationDeliverer.withdrawReplies(read)
        }
        val prefs = notificationPreferences.value
        if (!prefs.enabled || !prefs.repliesEnabled) return
        val gatewayName = gateways().firstOrNull { it.id == gatewayId }?.name
        for (row in changes.unread) {
            val ref = SessionRef(gatewayId, row.summary.sessionId)
            if (isAppActive && _selected.value?.ref == ref) continue
            // A chat with a request waiting already has that request's notification.
            if ((sessions.value[ref]?.state?.pendingRequestCount ?: 0) > 0) continue
            val title = row.summary.title?.takeIf { it.isNotBlank() }
                ?: row.summary.chatName?.takeIf { it.isNotBlank() }
                ?: UNTITLED_SESSION
            notificationDeliverer.requestAuthorizationIfNeeded()
            activeReplyNotifications += ref
            notificationDeliverer.deliverReply(
                ReplyNotification(
                    ref = ref,
                    profile = row.profile,
                    title = title,
                    subtitle = replySubtitle(row, gatewayName),
                    body = if (row.platform != null) REPLY_BODY_MESSAGE else REPLY_BODY_HERMES,
                    sound = prefs.soundEnabled,
                ),
            )
        }
    }

    private fun withdrawReplyNotifications(which: (SessionRef) -> Boolean) {
        val refs = activeReplyNotifications.filter(which)
        if (refs.isEmpty()) return
        activeReplyNotifications.removeAll(refs.toSet())
        notificationDeliverer.withdrawReplies(refs)
    }

    fun requestNotificationAuthorization() {
        notificationDeliverer.requestAuthorizationIfNeeded()
    }

    fun requestNotificationAuthorizationIfEnabled() {
        if (!notificationPreferences.value.enabled) return
        notificationDeliverer.requestAuthorizationIfNeeded()
    }

    suspend fun notificationAuthorizationStatus(): NotificationAuthorizationStatus =
        notificationDeliverer.authorizationStatus()

    val totalPendingNotificationCount: Int
        get() = sessions.value.values
            .filterNot { isGatewayPaused(it.ref.gatewayId) }
            .sumOf { it.state.pendingRequestCount }

    internal fun preparePromptNotification(
        event: SessionEvent,
        state: SessionState,
        ref: SessionRef,
    ): AppNotificationFormatter.PreparedPrompt? {
        if (state.interrupted) return null
        when (event) {
            is SessionEvent.ApprovalRequested -> {
                if (state.approval(event.prompt.promptId)?.supersededBy(event.prompt.executionGeneration) == false) return null
            }
            is SessionEvent.ClarifyRequested -> {
                if (state.entries.any { it.id == "clarify-${event.prompt.requestId}" }) return null
            }
            is SessionEvent.SudoRequested -> {
                if (state.secureInputs.any { it.requestId == event.prompt.requestId }) return null
            }
            is SessionEvent.SecretRequested -> {
                if (state.secureInputs.any { it.requestId == event.prompt.requestId }) return null
            }
            else -> return null
        }
        val sessionTitle = state.title ?: sidebarRow(ref)?.title
        val gatewayName = gateways().firstOrNull { it.id == ref.gatewayId }?.name
        return AppNotificationFormatter.prepare(
            event = event,
            ref = ref,
            sessionTitle = sessionTitle,
            gatewayName = gatewayName,
            sound = notificationPreferences.value.soundEnabled,
        )
    }

    internal fun handleSessionNotification(
        ref: SessionRef,
        event: SessionEvent,
        prepared: AppNotificationFormatter.PreparedPrompt?,
        onScreen: Boolean,
    ) {
        var requestAttention = false
        val prefs = notificationPreferences.value
        if (prepared != null) {
            val id = prepared.payload.identifier
            val alreadyTracked = activePromptNotifications.containsKey(id)
            if (!alreadyTracked) {
                if (!isAppActive || !onScreen) {
                    if (prefs.enabled) {
                        notificationDeliverer.requestAuthorizationIfNeeded()
                        activePromptNotifications[id] = TrackedPromptNotification(ref, prepared.payload.requestId)
                        notificationDeliverer.deliver(prepared.payload)
                        if (!isAppActive) {
                            requestAttention = true
                        }
                    } else if (!isAppActive && prefs.dockBadgeEnabled) {
                        requestAttention = true
                    }
                }
                if (!onScreen) {
                    _promptBanner.value = prepared.banner
                }
            }
        }

        if (event is SessionEvent.PromptSettled) {
            withdrawPromptNotification(ref, event.promptId, syncDock = false)
            if (_secureInputAnswers.value[event.promptId] is PromptAnswer.Failed) {
                _secureInputAnswers.update { it - event.promptId }
            }
        }

        syncDockBadge(requestAttention = requestAttention)
    }

    fun withdrawPromptNotification(ref: SessionRef, requestId: String, syncDock: Boolean = true) {
        val id = AppNotificationFormatter.notificationIdentifier(ref, requestId)
        activePromptNotifications.remove(id)
        notificationDeliverer.withdraw(listOf(id))
        if (_promptBanner.value?.id == id) {
            _promptBanner.value = null
        }
        if (syncDock) {
            syncDockBadge(requestAttention = false)
        }
    }

    fun withdrawNotifications(forRef: SessionRef) =
        withdrawNotificationsMatching { it == forRef }

    fun withdrawNotifications(gatewayId: String) {
        withdrawReplyNotifications { it.gatewayId == gatewayId }
        withdrawNotificationsMatching { it.gatewayId == gatewayId }
    }

    private fun withdrawNotificationsMatching(matches: (SessionRef) -> Boolean) {
        val matching = activePromptNotifications.entries
            .filter { matches(it.value.ref) }
            .map { it.key }
        matching.forEach(activePromptNotifications::remove)
        if (matching.isNotEmpty()) notificationDeliverer.withdraw(matching)
        if (_promptBanner.value?.ref?.let(matches) == true) _promptBanner.value = null
        syncDockBadge(requestAttention = false)
    }

    fun reconcileLoadedNotifications(ref: SessionRef) {
        val stillPending = pendingRequestIds(sessions.value[ref]?.state)
        val stale = activePromptNotifications.entries
            .filter { it.value.ref == ref && it.value.requestId !in stillPending }
            .map { it.key }
        for (id in stale) {
            activePromptNotifications.remove(id)
        }
        if (stale.isNotEmpty()) {
            notificationDeliverer.withdraw(stale)
        }
        val banner = _promptBanner.value
        if (banner != null && banner.ref == ref && banner.requestId !in stillPending) {
            _promptBanner.value = null
        }
        syncDockBadge(requestAttention = false)
    }

    fun clearDeliveredNotificationsOnScreen(ref: SessionRef) {
        if (_promptBanner.value?.ref == ref) {
            _promptBanner.value = null
        }
        if (!isAppActive) return
        val matching = activePromptNotifications.entries
            .filter { it.value.ref == ref }
            .map { it.key }
        if (matching.isEmpty()) return
        for (id in matching) {
            activePromptNotifications.remove(id)
        }
        notificationDeliverer.withdraw(matching)
    }

    fun handleAppActiveChanged(active: Boolean) {
        if (!active) return
        _selected.value?.ref?.let { ref ->
            clearDeliveredNotificationsOnScreen(ref)
            withdrawReplyNotifications { it == ref }
        }
    }

    fun openSessionFromNotification(ref: SessionRef): Job {
        val profile = sessions.value[ref]?.state?.profile
            ?: sidebarRow(ref)?.profile
            ?: profiles(ref.gatewayId).firstOrNull { it.isDefault }?.name
            ?: profiles(ref.gatewayId).firstOrNull()?.name
            ?: DEFAULT_PROFILE
        val sessionTitle = sessions.value[ref]?.state?.title ?: sidebarRow(ref)?.title
        if (_promptBanner.value?.ref == ref) {
            _promptBanner.value = null
        }
        val matching = activePromptNotifications.entries
            .filter { it.value.ref == ref }
            .map { it.key }
        if (matching.isNotEmpty()) {
            for (id in matching) {
                activePromptNotifications.remove(id)
            }
            notificationDeliverer.withdraw(matching)
        }
        return openSession(ref.gatewayId, ref.sessionId, profile, sessionTitle)
    }

    fun openPromptBanner(banner: PromptBanner): Job =
        openSessionFromNotification(banner.ref)

    fun dismissPromptBanner() {
        _promptBanner.value = null
    }

    fun postNotice(message: String) {
        _lastNotice.value = message
    }

    fun clearNotificationsOnShutdown() {
        retryDrafts.clear()
        val ids = activePromptNotifications.keys.toList()
        activePromptNotifications.clear()
        _promptBanner.value = null
        if (ids.isNotEmpty()) {
            notificationDeliverer.withdraw(ids)
        }
        lastDockBadgeCount = 0
        notificationDeliverer.updateDock(pendingCount = 0, requestAttention = false)
        _backgroundWork.value = BackgroundWorkSummary()
    }

    fun syncDockBadge(requestAttention: Boolean = false) {
        val count = if (notificationPreferences.value.dockBadgeEnabled) totalPendingNotificationCount else 0
        if (count != lastDockBadgeCount || requestAttention) {
            lastDockBadgeCount = count
            notificationDeliverer.updateDock(pendingCount = count, requestAttention = requestAttention)
        }
        syncBackgroundWork()
    }

    internal fun syncBackgroundWork() {
        val configured = gateways()
        val unpausedIds = configured.filterNot { it.paused }.mapTo(HashSet()) { it.id }
        val allSessions = sessions.value.values.filter { it.ref.gatewayId in unpausedIds }
        val runningRefs = allSessions
            .filter { it.state.isRunning || it.submitting || it.awaitingTurn }
            .map { it.ref }
        val waitingRefs = allSessions
            .filter { it.state.pendingRequestCount > 0 }
            .map { it.ref }
        val activeGatewayIds = (runningRefs + waitingRefs).map { it.gatewayId }.toSet()
        val gatewayNames = configured
            .filter { it.id in activeGatewayIds }
            .map { it.name }
        val primaryRef = waitingRefs.firstOrNull()
            ?: _selected.value?.ref?.takeIf { it in runningRefs }
            ?: runningRefs.firstOrNull()
        val hasUnpaused = unpausedIds.isNotEmpty()
        val allConfiguredPaused = configured.isNotEmpty() && !hasUnpaused
        _backgroundWork.value = BackgroundWorkSummary(
            runningRefs = runningRefs,
            waitingRefs = waitingRefs,
            gatewayNames = gatewayNames,
            primaryRef = primaryRef,
            relayOn = groups.state.value.relayEnabled && !allConfiguredPaused,
            stayConnected = notificationPreferences.value.stayConnected && hasUnpaused,
            connectedGatewayNames = configured.filter { !it.paused && isConnected(it.id) }.map { it.name },
        )
    }

    private fun pendingRequestIds(state: SessionState?): Set<String> {
        if (state == null) return emptySet()
        val ids = mutableSetOf<String>()
        for (entry in state.entries) {
            if (!entry.isPendingRequest) continue
            when (entry) {
                is ApprovalRequest -> ids += entry.promptId
                is ClarifyRequest -> ids += entry.requestId
                else -> Unit
            }
        }
        if (!state.interrupted) {
            for (item in state.secureInputs) {
                ids += item.requestId
            }
        }
        return ids
    }

    // MARK: - Session actions & confirmations (`HermesAppModel.swift:1753-2026`)

    /** The sudo / secret prompt currently shown on the selected session (`HermesAppModel.swift:1285-1292`). */
    val presentedSecureInput: SecureInputRequest?
        get() = _selected.value?.marks?.value?.secureInput

    /** Sheets owned outside this controller (Session Import) report whether they are open. */
    internal val openSheetSources = mutableListOf<() -> Boolean>()

    /** Whether a modal dialog/sheet is already open (`HermesAppModel+SessionExtras.swift:71-75`). */
    val hasOpenSheet: Boolean
        get() = rail.state.value.openFile != null || _renameRequest.value != null ||
            _pendingConfirmation.value != null || _projectEditor.value != null ||
            _projectFolders.value != null || _repoReview.value != null ||
            _archivedChatsShown.value || _bots.value.editor != null ||
            openSheetSources.any { it() }

    /** A sheet opened while a sudo/secret prompt shows waits until the prompt is answered (`HermesAppModel.swift:1761`). */
    val opensSheetsNow: Boolean
        get() = presentedSecureInput == null || hasOpenSheet

    fun requestRename(target: SessionTarget) {
        if (!opensSheetsNow) return
        _renameRequest.value = RenameRequest.Session(target)
    }

    fun requestRenameProject(scope: ProfileScope, projectId: String, name: String) {
        if (!opensSheetsNow) return
        _renameRequest.value = RenameRequest.Project(scope, projectId, name)
    }

    fun requestRenameTopic(target: TopicTarget) {
        if (!opensSheetsNow) return
        _renameRequest.value = RenameRequest.Topic(target)
    }

    fun dismissRename() {
        _renameRequest.value = null
    }

    fun requestProjectEditor(request: ProjectEditorRequest) {
        if (!opensSheetsNow) return
        _projectEditor.value = request
    }

    fun dismissProjectEditor() {
        _projectEditor.value = null
    }

    fun requestProjectFolders(request: ProjectFoldersRequest) {
        if (!opensSheetsNow) return
        _projectFolders.value = request
    }

    fun dismissProjectFolders() {
        _projectFolders.value = null
    }

    fun requestConfirmation(action: PendingConfirmation.Action) {
        if (!opensSheetsNow) return
        _pendingConfirmation.value = PendingConfirmation(action)
    }

    fun requestDeleteFocusedSession() {
        focusedTarget?.let { requestConfirmation(PendingConfirmation.Action.DeleteSession(it)) }
    }

    fun requestCompressFocusedSession() {
        focusedTarget?.let { requestConfirmation(PendingConfirmation.Action.Compress(it)) }
    }

    fun requestUndoFocusedSession() {
        focusedTarget?.let { requestConfirmation(PendingConfirmation.Action.Undo(it)) }
    }

    fun dismissConfirmation() {
        _pendingConfirmation.value = null
    }

    /** The user confirmed [confirmation] (`HermesAppModel.swift:1791-1815`). */
    suspend fun confirm(confirmation: PendingConfirmation, focus: String? = null) {
        if (_pendingConfirmation.value?.id == confirmation.id) {
            _pendingConfirmation.value = null
        }
        when (val action = confirmation.action) {
            is PendingConfirmation.Action.DeleteSession -> delete(action.target)
            is PendingConfirmation.Action.Compress -> compress(action.target, focus)
            is PendingConfirmation.Action.Undo -> undo(action.target)
            is PendingConfirmation.Action.Rewind -> rewind(action.target, action.rowId)
            is PendingConfirmation.Action.DeleteProject -> deleteProject(action.scope, action.projectId, action.name)
            is PendingConfirmation.Action.WriteFile -> rail.saveEditedFile(
                action.target,
                action.root,
                action.path,
                action.expectedOriginal,
                action.content,
                action.previewFileId,
            )
            is PendingConfirmation.Action.KillProcess -> rail.killProcess(action.target, action.processId)
            is PendingConfirmation.Action.StopAllProcesses -> rail.stopAllProcesses(action.target)
            is PendingConfirmation.Action.InterruptSubagent -> rail.interruptSubagent(action.target, action.subagentId)
            is PendingConfirmation.Action.GitStage ->
                rail.runGitWrite(action.target, action.repo, action.file, GitWrite.Stage)
            is PendingConfirmation.Action.GitUnstage ->
                rail.runGitWrite(action.target, action.repo, action.file, GitWrite.Unstage)
            is PendingConfirmation.Action.GitRevert ->
                rail.runGitWrite(action.target, action.repo, action.file, GitWrite.Revert)
            is PendingConfirmation.Action.GitCommit ->
                rail.runGitCommit(action.target, action.repo, action.message, action.push)
            is PendingConfirmation.Action.GitPush -> rail.runGitPush(action.target, action.repo)
            is PendingConfirmation.Action.GitCreatePr -> rail.runGitCreatePr(action.target, action.repo)
            is PendingConfirmation.Action.RollbackRestore ->
                rail.restoreCheckpoint(action.target, action.hash, action.file, action.all)
            is PendingConfirmation.Action.DeleteBot ->
                deleteBot(action.scope, action.title)
            is PendingConfirmation.Action.DeleteRoutine ->
                routineAction(action.scope, action.jobId, tech.route.angelos.android.core.RoutineAction.REMOVE)
        }
    }

    fun launchConfirm(confirmation: PendingConfirmation, focus: String? = null): Job = onModel {
        confirm(confirmation, focus)
    }

    /** Save a rename dialog; `false` keeps the dialog open (`HermesAppModel.swift:1818-1824`). */
    suspend fun commitRename(request: RenameRequest, to: String): Boolean {
        val ok = when (request) {
            is RenameRequest.Session -> rename(request.target, to)
            is RenameRequest.Project -> renameProject(request.scope, request.projectId, to)
            is RenameRequest.Topic -> renameTopic(request.target, to)
        }
        if (ok && _renameRequest.value == request) {
            _renameRequest.value = null
        }
        return ok
    }

    /** Runs [work] with [ref] marked busy; a failure goes to [onError] (the app-wide error unless a caller reports it itself) and gives `null`. */
    private suspend fun <T> edit(ref: SessionRef, onError: (String) -> Unit = { _lastError.value = it }, work: suspend () -> T): T? {
        _busySessions.update { it + ref }
        return try {
            work()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            onError(e.chatMessage())
            null
        } finally {
            _busySessions.update { it - ref }
        }
    }

    private fun removeSidebarRow(ref: SessionRef) {
        val current = _recent.value[ref.gatewayId]?.rawGroups
        if (current != null) {
            val updated = current.map { group ->
                group.copy(sessions = group.sessions.filterNot { it.sessionId == ref.sessionId })
            }
            rebuildSidebarSections(ref.gatewayId, updated)
        }
        val currentSearch = _searchResults.value[ref.gatewayId]
        if (currentSearch is LoadState.Loaded) {
            val filtered = currentSearch.value.filterNot { it.sessionId == ref.sessionId }
            _searchResults.update { it + (ref.gatewayId to LoadState.Loaded(filtered)) }
        }
    }

    internal fun closeSessionLocal(ref: SessionRef) {
        if (_selected.value?.ref == ref) {
            _selected.value = null
        }
        val closing = _sessions.value[ref]
        closing?.let(::discardComposerFiles)
        val hadSession = closing != null
        invalidateContext(ref)
        _sessions.update { it - ref }
        restore.chatClosed(ref)
        forgetComposerControls { it == ref }
        messagingSeen.remove(ref)
        withdrawNotifications(ref)
        rail.forget(ref)
        rail.onSelectedSessionChanged()
        if (hadSession) {
            onModel {
                try {
                    client.closeSession(ref.gatewayId, ref.sessionId)
                } catch (_: Exception) {
                }
            }
        }
    }

    /** Rename a session (`HermesAppModel.swift:1912-1923`). */
    suspend fun rename(target: SessionTarget, to: String): Boolean {
        val title = to.trim()
        if (title == target.title) return true
        val outcome = edit(target.ref) {
            client.renameSession(target.ref.gatewayId, target.ref.sessionId, target.profile, title)
        } ?: return false
        val applied = outcome.title ?: title
        val normalized = applied.ifEmpty { null }
        sessions.value[target.ref]?.let { session ->
            session.state.title = normalized
            session.publish()
        }
        updateSidebarRows(target.ref) { it.copy(title = normalized) }
        _lastNotice.value = if (applied.isEmpty()) "Title cleared." else "Renamed to “$applied”."
        return true
    }

    /**
     * Save a topic's name in Hermes's settings on the gateway; an empty name clears it
     * (`HermesAppModel.swift:1959-1970`). `false` keeps the dialog open, with the error shown.
     */
    suspend fun renameTopic(target: TopicTarget, to: String): Boolean {
        val names = try {
            client.setTopicName(target.gatewayId, target.profile, target.chatId, target.threadId, to)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            return false
        }
        topicNamesByGateway.getOrPut(target.gatewayId) { mutableMapOf() }[target.profile] = names
        _recent.value[target.gatewayId]?.rawGroups?.let { rebuildSidebarSections(target.gatewayId, it)?.join() }
        val trimmed = to.trim()
        _lastNotice.value = if (trimmed.isEmpty()) "Cleared the topic’s name in Hermes." else "Saved “$trimmed” in Hermes."
        return true
    }

    /** Archive or restore a session (`HermesAppModel.swift:1926-1941`). */
    suspend fun setArchived(target: SessionTarget, archived: Boolean) {
        archiveOnGateway(target, archived)?.let {
            _lastError.value = it
            return
        }
        _lastNotice.value = if (archived) "Archived “${target.title}”." else "Restored “${target.title}”."
        scheduleSidebarRefresh(target.ref.gatewayId)
    }

    /**
     * The one request that archives or restores [target], on the gateway and profile it names, and
     * what the device shows of it afterwards; `null` once the gateway took it, else the reason it
     * did not. Said nothing, refreshed nothing: [setArchived] and the Chats list's multi-select
     * ([archiveSelectedChats]) each report in their own words and refresh once.
     */
    internal suspend fun archiveOnGateway(target: SessionTarget, archived: Boolean): String? {
        var reason: String? = null
        edit(target.ref, onError = { reason = it }) {
            client.setSessionArchived(target.ref.gatewayId, target.ref.sessionId, target.profile, archived)
        } ?: return reason ?: "The gateway did not archive the chat."
        if (archived) {
            retryDrafts.remove(target.ref)
        chatCache.forgetSession(target.ref, target.profile)
            removeSidebarRow(target.ref)
        } else {
            forgetArchivedChat(target.ref)
        }
        val currentSearch = _searchResults.value[target.ref.gatewayId]
        if (!archived && currentSearch is LoadState.Loaded) {
            val updatedHits = currentSearch.value.map { hit ->
                if (hit.sessionId == target.ref.sessionId) hit.copy(archived = false) else hit
            }
            _searchResults.update { it + (target.ref.gatewayId to LoadState.Loaded(updatedHits)) }
        }
        return null
    }

    fun launchSetArchived(target: SessionTarget, archived: Boolean): Job = onModel {
        setArchived(target, archived)
    }

    /** Delete a session for good after confirmation (`HermesAppModel.swift:1944-1953`). */
    suspend fun delete(target: SessionTarget) {
        val outcome = edit(target.ref) {
            client.deleteSession(target.ref.gatewayId, target.ref.sessionId, target.profile)
        } ?: return
        retryDrafts.remove(target.ref)
        chatCache.forgetSession(target.ref, target.profile)
        closeSessionLocal(target.ref)
        removeSidebarRow(target.ref)
        forgetArchivedChat(target.ref)
        _lastNotice.value = if (outcome.alreadyAbsent) {
            "“${target.title}” was already deleted on the gateway."
        } else {
            "Deleted “${target.title}”."
        }
        scheduleSidebarRefresh(target.ref.gatewayId)
    }

    /** Branch into a new session and open it (`HermesAppModel.swift:1956-1965`). */
    suspend fun branch(target: SessionTarget, throughRowId: Long? = null) {
        val outcome = edit(target.ref) {
            client.branchSession(
                target.ref.gatewayId, target.ref.sessionId, target.profile, throughRowId, null,
            )
        } ?: return
        invalidateContext(target.ref)
        openSessionInternal(
            gatewayId = target.ref.gatewayId,
            sessionId = outcome.sessionId,
            profile = target.profile,
            title = outcome.title ?: "Branch of ${target.title}",
        )
        _lastNotice.value = "Branched “${target.title}”."
        scheduleSidebarRefresh(target.ref.gatewayId)
    }

    fun launchBranch(target: SessionTarget, throughRowId: Long? = null): Job = onModel {
        branch(target, throughRowId)
    }

    /** Compress the session's context after confirmation (`HermesAppModel.swift:1968-1978`). */
    suspend fun compress(target: SessionTarget, focus: String? = null) {
        val trimmedFocus = focus?.trim()?.takeIf { it.isNotEmpty() }
        val outcome = edit(target.ref) {
            client.compressSession(target.ref.gatewayId, target.ref.sessionId, target.profile, trimmedFocus)
        } ?: return
        val kept = outcome.messageCount?.let { " $it messages retained." }.orEmpty()
        invalidateContext(target.ref)
        sessions.value[target.ref]?.let { session ->
            session.state.appendNotice("Context compressed.$kept")
            session.publish()
            resume(session)
        }
    }

    /** Undo the last [turns] user turns after confirmation (`HermesAppModel.swift:1982-1987`). */
    suspend fun undo(target: SessionTarget, turns: UInt = 1u) {
        val outcome = edit(target.ref) {
            client.undoTurns(target.ref.gatewayId, target.ref.sessionId, target.profile, turns)
        } ?: return
        finishRewind(target, outcome, nothing = "Nothing to undo: the session has no user turn yet.")
    }

    /** Remove a durable user message and everything after it (`HermesAppModel.swift:2006-2011`). */
    suspend fun rewind(target: SessionTarget, toRowId: Long) {
        val outcome = edit(target.ref) {
            client.rewindSession(target.ref.gatewayId, target.ref.sessionId, target.profile, toRowId)
        } ?: return
        finishRewind(target, outcome, nothing = "Nothing was rewound.")
    }

    private suspend fun finishRewind(target: SessionTarget, outcome: RewindOutcome, nothing: String) {
        if (outcome.rewoundCount == 0u) {
            _lastNotice.value = nothing
            return
        }
        invalidateContext(target.ref)
        val session = sessions.value[target.ref]
        if (session != null) {
            resume(session)
            val turns = if (outcome.rewoundCount == 1u) "1 turn" else "${outcome.rewoundCount} turns"
            session.state.appendNotice("Removed $turns. Files changed by them were not restored.")
            session.publish()
        }
        val text = outcome.targetText
        if (!text.isNullOrEmpty() && session != null) {
            session.editDraft(text)
            _composerFocusRequest.value = target.ref
        }
    }

    // MARK: - Search (`HermesAppModel.swift:2030-2083`)

    private var searchGatewayIds = emptySet<String>()

    internal fun refreshSearchScope() {
        if (isSearching && listedGateways.mapTo(HashSet()) { it.id } != searchGatewayIds) {
            search(_searchQuery.value)
        }
    }

    /** Search the listed, connected gateways' sessions across their known profiles. */
    fun search(query: String) {
        _searchQuery.value = query
        searchJob?.cancel()
        searchRequests.clear()
        val trimmed = query.trim()
        if (trimmed.isEmpty()) {
            _searchResults.value = emptyMap()
            return
        }
        val listed = listedGateways.map { it.id }
        searchGatewayIds = listed.toSet()
        val targets = listed.filter(isConnected).associateWith { Any() }
        searchRequests.putAll(targets)
        _searchResults.value = targets.mapValues { LoadState.Loading }
        searchJob = onModel {
            delay(SEARCH_DEBOUNCE_MS)
            coroutineScope {
                targets.forEach { (id, request) -> launch { runSearch(id, trimmed, request) } }
            }
        }
    }

    fun retrySearch(gatewayId: String): Job {
        val trimmed = _searchQuery.value.trim()
        if (trimmed.isEmpty() || !isConnected(gatewayId) || listedGateways.none { it.id == gatewayId }) return onModel {}
        val request = Any()
        searchRequests[gatewayId] = request
        _searchResults.update { it + (gatewayId to LoadState.Loading) }
        return onModel { runSearch(gatewayId, trimmed, request) }
    }

    private suspend fun runSearch(gatewayId: String, query: String, request: Any) {
        if (searchRequests[gatewayId] !== request || !isConnected(gatewayId)) return
        // Search can begin before the first sidebar snapshot; discover the other profiles in that case.
        val listed = profiles(gatewayId).ifEmpty {
            try {
                client.listProfiles(gatewayId)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                profiles(gatewayId)
            }
        }.map { it.name }.distinct()
        val hits = mutableListOf<SessionSearchHit>()
        var failure: String? = null
        for (profile in listed.ifEmpty { listOf(DEFAULT_PROFILE) }) {
            coroutineContext.ensureActive()
            if (searchRequests[gatewayId] !== request || !isConnected(gatewayId)) return
            try {
                hits += client.searchSessions(gatewayId, profile, query, 20u)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (failure == null) failure = e.chatMessage()
            }
        }
        coroutineContext.ensureActive()
        if (searchRequests[gatewayId] !== request || !isConnected(gatewayId)) return
        if (hits.isEmpty() && failure != null) {
            _searchResults.update { it + (gatewayId to LoadState.Failed(failure)) }
            return
        }
        val seen = mutableSetOf<String>()
        val deduped = hits.filter { seen.add(it.id) }.sortedByDescending { it.sortTime }
        _searchResults.update { it + (gatewayId to LoadState.Loaded(deduped)) }
    }

    // MARK: - Projects management & repo discovery (`HermesAppModel.swift:2085-2244`, `+RepoDiscovery.swift`)

    fun dismissedRepoRoots(scope: ProfileScope): Set<String> =
        preferences.dismissedRepoRoots(scope.gatewayId, scope.profile)

    private fun isHeldByStoredProject(root: String, scope: ProfileScope): Boolean {
        val want = root.trim('/')
        val projects = _storedProjects.value[scope]?.value
            ?: projectsByGateway[scope.gatewayId]?.get(scope.profile)
            ?: emptyList()
        return projects.any { project ->
            project.folders.any { folder ->
                val have = folder.trim('/')
                have == want || have.startsWith("$want/")
            }
        }
    }

    /** Ask the gateway for its repos and keep the ones to suggest (`HermesAppModel+RepoDiscovery.swift:37-45`). */
    suspend fun scanRepos(scope: ProfileScope) {
        if (!isConnected(scope.gatewayId)) return
        scannedRepoScopes.add(scope)
        val found = try {
            client.discoverRepos(scope.gatewayId, scope.profile, true)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            return
        }
        coroutineContext.ensureActive()
        if (!isConnected(scope.gatewayId)) return
        val dismissed = dismissedRepoRoots(scope)
        val suggestions = found.repos
            .filter { !dismissed.contains(it.root) && !isHeldByStoredProject(it.root, scope) }
            .sortedWith(
                compareByDescending<DiscoveredRepo> { it.lastActive ?: 0uL }
                    .thenByDescending { it.root },
            )
        _repoSuggestions.update { it + (scope to suggestions) }
    }

    fun launchScanRepos(scope: ProfileScope): Job = onModel { scanRepos(scope) }

    suspend fun requestRepoReview(scope: ProfileScope, rescan: Boolean = false) {
        if (!opensSheetsNow) return
        if (rescan) {
            // Repos already held by a stored project are not suggested, so read the projects first.
            requestSidebarSection(scope, SidebarSection.Projects)?.join()
            scanRepos(scope)
        }
        _repoReview.value = RepoReviewRequest(scope)
    }

    fun launchRequestRepoReview(scope: ProfileScope, rescan: Boolean = false): Job = onModel {
        requestRepoReview(scope, rescan)
    }

    fun dismissRepoReview() {
        _repoReview.value = null
    }

    /** Create a stored project for each chosen repo; [skipped] are not offered again (`+RepoDiscovery.swift:57-80`). */
    suspend fun addRepoProjects(
        scope: ProfileScope,
        chosen: List<DiscoveredRepo>,
        skipped: List<DiscoveredRepo>,
    ): Int {
        var created = 0
        var firstError: String? = null
        for (repo in chosen) {
            val name = repo.label.ifEmpty {
                repo.root.trimEnd('/').substringAfterLast('/').ifEmpty { repo.root }
            }
            try {
                client.createProject(scope.gatewayId, scope.profile, name, repo.root, false)
                created += 1
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (firstError == null) firstError = e.chatMessage()
            }
        }
        preferences.addDismissedRepoRoots(scope.gatewayId, scope.profile, skipped.map { it.root })
        if (firstError != null) _lastError.value = firstError
        if (created > 0) _lastNotice.value = if (created == 1) "Added 1 project." else "Added $created projects."
        refreshStoredProjects(scope)
        refreshProjects(scope)
        val dismissed = dismissedRepoRoots(scope)
        _repoSuggestions.update { current ->
            val remaining = current[scope].orEmpty().filter { r ->
                !dismissed.contains(r.root) && !isHeldByStoredProject(r.root, scope)
            }
            current + (scope to remaining)
        }
        return created
    }

    private suspend fun refreshProjects(scope: ProfileScope) {
        requestSidebarSection(scope, SidebarSection.Projects, force = true)?.join()
    }

    /** Re-read the profile's stored projects, archived included (`HermesAppModel.swift:2108-2116`). */
    suspend fun refreshStoredProjects(scope: ProfileScope) {
        if (!isConnected(scope.gatewayId)) return
        if (_storedProjects.value[scope]?.value == null) {
            _storedProjects.update { it + (scope to LoadState.Loading) }
        }
        try {
            val stored = client.listProjects(scope.gatewayId, scope.profile)
            coroutineContext.ensureActive()
            projectsByGateway.getOrPut(scope.gatewayId) { mutableMapOf() }[scope.profile] = stored
            _storedProjects.update { it + (scope to LoadState.Loaded(stored)) }
            rail.reconcilePreviewRoots(scope)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            coroutineContext.ensureActive()
            if (_storedProjects.value[scope]?.value == null) {
                _storedProjects.update { it + (scope to LoadState.Failed(e.chatMessage())) }
            }
        }
    }

    fun storedProject(scope: ProfileScope, id: String): ProjectInfo? =
        _storedProjects.value[scope]?.value?.firstOrNull { it.id == id }

    fun archivedProjects(scope: ProfileScope): List<ProjectInfo> =
        _storedProjects.value[scope]?.value.orEmpty().filter { it.archived }

    private fun storeProject(project: ProjectInfo?, scope: ProfileScope) {
        if (project == null) return
        val rows = _storedProjects.value[scope]?.value ?: return
        val index = rows.indexOfFirst { it.id == project.id }
        val updated = if (index >= 0) {
            rows.toMutableList().apply { this[index] = project }
        } else {
            rows + project
        }
        projectsByGateway.getOrPut(scope.gatewayId) { mutableMapOf() }[scope.profile] = updated
        _storedProjects.update { it + (scope to LoadState.Loaded(updated)) }
        rail.reconcilePreviewRoots(scope)
    }

    private suspend fun <T> projectEdit(work: suspend () -> T): T? = try {
        work()
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        _lastError.value = e.chatMessage()
        null
    }

    suspend fun removeProjectFolder(scope: ProfileScope, projectId: String, path: String) {
        val updated = projectEdit {
            client.removeProjectFolder(scope.gatewayId, scope.profile, projectId, path)
        } ?: return
        storeProject(updated, scope)
        _lastNotice.value = "Removed $path from the project."
        refreshProjects(scope)
    }

    fun launchRemoveProjectFolder(scope: ProfileScope, projectId: String, path: String): Job = onModel {
        removeProjectFolder(scope, projectId, path)
    }

    suspend fun setPrimaryProjectFolder(scope: ProfileScope, projectId: String, path: String) {
        val updated = projectEdit {
            client.setProjectPrimaryFolder(scope.gatewayId, scope.profile, projectId, path)
        } ?: return
        storeProject(updated, scope)
        refreshProjects(scope)
    }

    fun launchSetPrimaryProjectFolder(scope: ProfileScope, projectId: String, path: String): Job = onModel {
        setPrimaryProjectFolder(scope, projectId, path)
    }

    suspend fun setProjectArchived(scope: ProfileScope, projectId: String, name: String, archived: Boolean) {
        val all = projectEdit {
            client.setProjectArchived(scope.gatewayId, scope.profile, projectId, archived)
        } ?: return
        projectsByGateway.getOrPut(scope.gatewayId) { mutableMapOf() }[scope.profile] = all
        _storedProjects.update { it + (scope to LoadState.Loaded(all)) }
        rail.reconcilePreviewRoots(scope)
        _lastNotice.value = if (archived) {
            "Archived the project “$name”. Restore it from Archived Projects."
        } else {
            "Restored the project “$name”."
        }
        refreshProjects(scope)
    }

    fun launchSetProjectArchived(scope: ProfileScope, projectId: String, name: String, archived: Boolean): Job = onModel {
        setProjectArchived(scope, projectId, name, archived)
    }

    fun activeProjectId(scope: ProfileScope): String? =
        _projectTrees.value[scope]?.value?.activeId

    /** Stored projects a session can move into (`HermesAppModel.swift:2174-2176`). */
    fun moveTargets(scope: ProfileScope): List<ProjectNode> =
        _projectTrees.value[scope]?.value?.projects.orEmpty()
            .filter { !it.isNoProject && !it.path.isNullOrEmpty() }

    suspend fun createProject(scope: ProfileScope, name: String, folder: String, makeActive: Boolean): Boolean {
        var succeeded = false
        val created = try {
            val res = client.createProject(
                scope.gatewayId, scope.profile, name, folder.ifEmpty { null }, makeActive,
            )
            succeeded = true
            res
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            null
        }
        if (!succeeded) return false
        _lastNotice.value = "Created the project “${created?.name ?: name}”."
        refreshProjects(scope)
        return true
    }

    suspend fun addProjectFolder(scope: ProfileScope, projectId: String, path: String, primary: Boolean): Boolean {
        try {
            client.addProjectFolder(scope.gatewayId, scope.profile, projectId, path, primary)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            return false
        }
        refreshProjects(scope)
        return true
    }

    suspend fun renameProject(scope: ProfileScope, projectId: String, name: String): Boolean {
        try {
            client.renameProject(scope.gatewayId, scope.profile, projectId, name)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            return false
        }
        refreshProjects(scope)
        return true
    }

    suspend fun deleteProject(scope: ProfileScope, projectId: String, name: String) {
        try {
            client.deleteProject(scope.gatewayId, scope.profile, projectId)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            return
        }
        _lastNotice.value = "Deleted the project “$name”."
        refreshProjects(scope)
    }

    suspend fun setActiveProject(scope: ProfileScope, projectId: String?) {
        try {
            client.setActiveProject(scope.gatewayId, scope.profile, projectId)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = e.chatMessage()
            return
        }
        refreshProjects(scope)
    }

    fun launchSetActiveProject(scope: ProfileScope, projectId: String?): Job = onModel {
        setActiveProject(scope, projectId)
    }

    /** Move a session into a project's root folder (`HermesAppModel.swift:2231-2238`). */
    suspend fun move(target: SessionTarget, to: ProjectNode) {
        val path = to.path?.takeIf { it.isNotEmpty() } ?: return
        edit(target.ref) {
            client.moveSessionToFolder(target.ref.gatewayId, target.ref.sessionId, target.profile, path)
        } ?: return
        _lastNotice.value = "Moved “${target.title}” to ${to.label}."
        refreshProjects(ProfileScope(target.ref.gatewayId, target.profile))
    }

    fun launchMove(target: SessionTarget, to: ProjectNode): Job = onModel {
        move(target, to)
    }

    // MARK: - Export (`HermesAppModel+SessionExtras.swift:186-205`)

    suspend fun exportSession(target: SessionTarget) {
        if (presentedSecureInput != null) return
        val title = sidebarRow(target.ref)?.title
            ?: sessions.value[target.ref]?.marks?.value?.title
            ?: target.title
        val export = edit(target.ref) {
            client.exportSession(target.ref.gatewayId, target.ref.sessionId, target.profile, title)
        }
        if (export == null) {
            _lastError.value = _lastError.value?.let { "Could not export session: $it" }
            return
        }
        val saver = fileSaver
        if (saver == null) {
            _lastError.value = "Could not export session: saving files is not available here."
            return
        }
        when (val outcome = saver.save(export.json.toByteArray(Charsets.UTF_8), export.filename, "application/json")) {
            is FileSaveOutcome.Saved -> _lastNotice.value = "Session exported"
            is FileSaveOutcome.Cancelled -> Unit
            is FileSaveOutcome.Failed -> _lastError.value = "Could not export session: ${outcome.message}"
        }
    }

    fun launchExport(target: SessionTarget): Job = onModel {
        exportSession(target)
    }

    // MARK: - Archived Chats (`HermesAppModel+SessionExtras.swift:209-279`)

    val canShowArchivedChats: Boolean
        get() = presentedSecureInput == null && listedGateways.any { isConnected(it.id) && hasRestAccess(it.id) }

    val archivedChatScopes: List<ProfileScope>
        get() = listedGateways
            .filter { isConnected(it.id) && hasRestAccess(it.id) }
            .flatMap { gateway ->
                _recent.value[gateway.id]?.rawGroups.orEmpty().map {
                    ProfileScope(gateway.id, it.profile.name)
                }
            }

    fun showArchivedChats() {
        if (!canShowArchivedChats) return
        _archivedChatsShown.value = true
        onModel { reloadArchivedChats() }
    }

    fun hideArchivedChats() {
        _archivedChatsShown.value = false
        _archivedDeletion.value = null
    }

    suspend fun reloadArchivedChats() {
        archivedChatScopes.map { scope ->
            this.scope.launch { loadArchivedChats(scope) }
        }.forEach { it.join() }
    }

    fun launchReloadArchivedChats(): Job = onModel { reloadArchivedChats() }

    suspend fun loadArchivedChats(scope: ProfileScope) {
        _archivedChats.update { it + (scope to LoadState.Loading) }
        try {
            val rows = client.archivedSessions(scope.gatewayId, scope.profile)
            _archivedChats.update { it + (scope to LoadState.Loaded(rows)) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _archivedChats.update { it + (scope to LoadState.Failed(e.chatMessage())) }
        }
    }

    fun launchLoadArchivedChats(scope: ProfileScope): Job = onModel { loadArchivedChats(scope) }

    fun archivedChatTarget(row: SessionSummary, scope: ProfileScope): SessionTarget {
        val ref = SessionRef(scope.gatewayId, row.sessionId)
        return SessionTarget(ref, scope.profile, titleFor(ref, row.title))
    }

    suspend fun restoreArchivedChat(row: SessionSummary, scope: ProfileScope) {
        setArchived(archivedChatTarget(row, scope), false)
    }

    fun launchRestoreArchivedChat(row: SessionSummary, scope: ProfileScope): Job = onModel {
        restoreArchivedChat(row, scope)
    }

    fun requestDeleteArchivedChat(row: SessionSummary, scope: ProfileScope) {
        _archivedDeletion.value = archivedChatTarget(row, scope)
    }

    fun dismissArchivedDeletion() {
        _archivedDeletion.value = null
    }

    suspend fun confirmArchivedDeletion(confirmed: SessionTarget? = null) {
        val target = confirmed ?: _archivedDeletion.value ?: return
        _archivedDeletion.value = null
        delete(target)
    }

    fun launchConfirmArchivedDeletion(confirmed: SessionTarget? = null): Job = onModel {
        confirmArchivedDeletion(confirmed)
    }

    fun archivedDeletionQuestion(target: SessionTarget): String =
        archivedDeletionQuestion(target.title)

    internal fun forgetArchivedChat(ref: SessionRef) {
        _archivedChats.update { current ->
            val updated = current.toMutableMap()
            for ((scope, state) in current) {
                if (scope.gatewayId == ref.gatewayId && state is LoadState.Loaded) {
                    if (state.value.any { it.sessionId == ref.sessionId }) {
                        updated[scope] = LoadState.Loaded(state.value.filterNot { it.sessionId == ref.sessionId })
                    }
                }
            }
            updated
        }
    }

    // MARK: - Core events

    internal fun onSessionEvent(ref: SessionRef, event: SessionEvent) {
        if (isGatewayPaused(ref.gatewayId)) return
        if (!isAppActive) _gatewayActivity.tryEmit(ref.gatewayId)
        val session = sessions.value[ref] ?: return
        session.openingEvents?.let { events ->
            events.add(event)
            return
        }
        apply(session, event)
        if (event == SessionEvent.ReplayGap) onModel { resume(session) }
    }

    internal fun pauseGatewayComposer(gatewayId: String) {
        sessions.value.values.filter { it.ref.gatewayId == gatewayId }.forEach { session ->
            pauseComposerWork(session)
            session.connectionEpoch++
        }
        rail.onGatewayInactive(gatewayId)
    }

    internal fun onConnectionChanged(gatewayId: String, connection: ConnectionState) {
        if (isGatewayPaused(gatewayId) && connection == ConnectionState.Connected) return
        connectionStates[gatewayId] = connection
        if (connection != ConnectionState.Connected) pauseGatewayComposer(gatewayId)
        when (connection) {
            ConnectionState.Connected -> {
                topicNamesAsked.remove(gatewayId)
                scannedRepoScopes.removeAll { it.gatewayId == gatewayId }
                refreshRecent(gatewayId)
                startLiveSyncLoop(gatewayId)
                onModel { loadCommands(gatewayId) }
                onModel { refreshBotRoster(gatewayId) }
                onModel { groups.refreshRooms(gatewayId) }
                screens.gatewayConnected(gatewayId)
                rail.onGatewayConnected(gatewayId)
                syncBackgroundWork()
                // Chats waiting for the connection among them. Asked again when the read starts: a
                // read that dropped under a reconnect may have gone again already ([awaitReconnect]).
                sessions.value.values.filter { it.ref.gatewayId == gatewayId && !hasCurrentHistory(it) }
                    .forEach { session -> onModel { if (!hasCurrentHistory(session)) resume(session) } }
            }
            ConnectionState.Disconnected, is ConnectionState.Failed -> {
                stopSidebarRefresh(gatewayId)
                searchRequests.remove(gatewayId)
                if (_searchResults.value[gatewayId]?.isLoading == true) {
                    _searchResults.update { it - gatewayId }
                }
                if (_recent.value[gatewayId]?.loading == true) {
                    updateRecent(gatewayId) { it.copy(loading = false) }
                }
                stopLiveSyncLoop(gatewayId)
                rail.onGatewayInactive(gatewayId)
                sessions.value.values.filter { it.ref.gatewayId == gatewayId }.forEach { session ->
                    session.awaitingTurn = false
                    // No longer on its way: the chat shows the gateway offline, with Retry.
                    session.waitingForConnection = false
                    reconnectWaits.remove(session.ref)?.cancel()
                    session.state.abandonTurn(note = null)
                    session.state.apply(SessionEvent.ReplayGap)
                    session.publish()
                }
                syncBackgroundWork()
            }
            else -> Unit
        }
    }

    internal fun onGatewayEvent(gatewayId: String, type: String, payloadJson: String) {
        if (isGatewayPaused(gatewayId)) return
        if (!isAppActive) _gatewayActivity.tryEmit(gatewayId)
        when (type) {
            "gateway.ready" -> {
                val hasChangeEvents = liveSyncChangeEvents(payloadJson)
                _changeEvents.update { it + (gatewayId to hasChangeEvents) }
                if (isConnected(gatewayId)) startLiveSyncLoop(gatewayId)
            }
            "sessions.changed" -> {
                scheduleSidebarRefresh(gatewayId)
                botRosterChanged(gatewayId)
            }
            "session.reclaimed" -> botChatReclaimed(gatewayId, payloadJson)
            "projects.changed" -> scheduleProjectRefresh(gatewayId)
            "cron.changed" -> scheduleCronRefresh(gatewayId)
            "groups.changed" -> groups.changed(gatewayId, payloadJson)
            "display.status", "display.lease" -> screens.gatewayEvent(gatewayId, type, payloadJson)
            // `gateway_state.json` moved (as often as every 5 s) or a pairing did: only an open
            // Settings ▸ Messaging re-reads, so neither reads anything here (`Batch4Tests`).
            "platforms.changed" -> _platformsChangeTick.update { it + (gatewayId to ((it[gatewayId] ?: 0) + 1)) }
            "pairing.changed" -> _pairingChangeTick.update { it + (gatewayId to ((it[gatewayId] ?: 0) + 1)) }
            // A Billing step-up's code and approval page (`use-step-up.ts`): only Settings ▸ Billing reads it.
            "billing.step_up.verification" -> billingStepUpVerification?.invoke(gatewayId, payloadJson)
            else -> Unit
        }
    }

    internal fun onSessionsChanged(gatewayId: String) = scheduleSidebarRefresh(gatewayId)

    /**
     * Stops the gateway's reads. A grouping already under way still publishes: its rows are what
     * the gateway sent or the device kept, and dropping it would leave the list empty until the next
     * read, which a gateway that failed never makes (a cold start offline showed no rows at all).
     * Only a removed gateway ([forget]) drops it.
     */
    private fun stopSidebarRefresh(gatewayId: String, forget: Boolean = false) {
        invalidatedSidebars.remove(gatewayId)
        refreshJobs.remove(gatewayId)?.cancel()
        if (forget) sidebarProjections.remove(gatewayId)?.second?.cancel()
        sectionReads.keys.filter { it.first.gatewayId == gatewayId }.forEach {
            sectionReads.remove(it)?.cancel()
        }
        invalidatedSections.removeAll { it.first.gatewayId == gatewayId }
        // Reads on their way are forgotten: their answers are dropped, and the next ones go out.
        projectLists.replaceAll { key, list ->
            if (key.first.gatewayId == gatewayId) list.copy(reading = null, refreshQueued = false) else list
        }
        loadedProjects.removeAll { it.gatewayId == gatewayId }
        loadedMessaging.removeAll { it.gatewayId == gatewayId }
        repoDiscoveryJobs.keys.filter { it.gatewayId == gatewayId }.forEach {
            repoDiscoveryJobs.remove(it)?.cancel()
        }
    }

    internal fun removeGateway(gatewayId: String) {
        savedLists.remove(gatewayId)
        forgetListLayout(gatewayId)
        chatCache.forgetGateway(gatewayId)
        searchRequests.remove(gatewayId)
        visibleCron.removeAll { it.gatewayId == gatewayId }
        stopSidebarRefresh(gatewayId, forget = true)
        stopLiveSyncLoop(gatewayId)
        topicNamesByGateway.remove(gatewayId)
        topicNamesAsked.remove(gatewayId)
        cronJobsByGateway.remove(gatewayId)
        projectsByGateway.remove(gatewayId)
        projectTreesByGateway.remove(gatewayId)
        projectLists.keys.removeAll { it.first.gatewayId == gatewayId }
        shownProjects = shownProjects.filterTo(HashSet()) { it.first.gatewayId != gatewayId }
        scannedRepoScopes.removeAll { it.gatewayId == gatewayId }
        _searchResults.update { it - gatewayId }
        _projectTrees.update { map -> map.filterKeys { it.gatewayId != gatewayId } }
        _storedProjects.update { map -> map.filterKeys { it.gatewayId != gatewayId } }
        _repoSuggestions.update { map -> map.filterKeys { it.gatewayId != gatewayId } }
        _archivedChats.update { map -> map.filterKeys { it.gatewayId != gatewayId } }
        contextEpoch++
        _contextBreakdowns.update { map -> map.filterKeys { it.gatewayId != gatewayId } }
        _usage.update { map -> map.filterKeys { it.gatewayId != gatewayId } }
        _changeEvents.update { it - gatewayId }
        _commands.update { it - gatewayId }
        _modelOptions.update { it - gatewayId }
        forgetComposerControls { it.gatewayId == gatewayId }
        _cronChangeTick.update { it - gatewayId }
        _platformsChangeTick.update { it - gatewayId }
        _pairingChangeTick.update { it - gatewayId }
        forgetBots(gatewayId)
        groups.forget(gatewayId)
        screens.screens.value.keys.filter { it.gatewayId == gatewayId }.forEach(screens::closed)
        messagingSeen.keys.removeAll { it.gatewayId == gatewayId }
        retryDrafts.keys.removeAll { it.gatewayId == gatewayId }
        flagWrites.keys.removeAll { it.gatewayId == gatewayId }
        messageFiles.forget(gatewayId, deleteDownloads = true)
        connectionStates.remove(gatewayId)
        reconnectWaits.keys.filter { it.gatewayId == gatewayId }.forEach { reconnectWaits.remove(it)?.cancel() }
        sessions.value.values.filter { it.ref.gatewayId == gatewayId }.forEach(::discardComposerFiles)
        removeDraftsForGateway(gatewayId)
        _sessions.update { sessions -> sessions.filterKeys { it.gatewayId != gatewayId } }
        if (_selected.value?.ref?.gatewayId == gatewayId) _selected.value = null
        rail.onSelectedSessionChanged()
        restore.gatewayLeft(gatewayId, removed = true)
        _recent.update { it - gatewayId }
        withdrawNotifications(gatewayId = gatewayId)
        withdrawReplyNotifications { it.gatewayId == gatewayId }
        replyWatcher.forget(gatewayId)
        rail.forgetGateway(gatewayId)
    }

    private fun startLiveSyncLoop(gatewayId: String) {
        liveSyncJobs.remove(gatewayId)?.cancel()
        if (isGatewayPaused(gatewayId)) return
        liveSyncJobs[gatewayId] = onModel {
            while (coroutineContext.isActive && isConnected(gatewayId) && !isGatewayPaused(gatewayId)) {
                val hasChangeEvents = _changeEvents.value[gatewayId] ?: false
                val intervalMs = liveSyncCronJobsIntervalMs(hasChangeEvents).toLong()
                delay(intervalMs)
                if (!isConnected(gatewayId)) break
                // Session sync also detects unread messaging changes on legacy gateways and
                // provides a repair read when a gateway misses a change event.
                refreshRecent(gatewayId)
                if (isAppActive) {
                    visibleCron.filter { it.gatewayId == gatewayId }.forEach {
                        requestSidebarSection(it, SidebarSection.Scheduled, force = true)
                    }
                }
            }
        }
    }

    private fun stopLiveSyncLoop(gatewayId: String) {
        liveSyncJobs.remove(gatewayId)?.cancel()
        debouncedSidebarJobs.remove(gatewayId)?.cancel()
        debouncedCronJobs.remove(gatewayId)?.cancel()
        debouncedProjectJobs.remove(gatewayId)?.cancel()
    }

    internal fun scheduleSidebarRefresh(gatewayId: String) {
        debouncedSidebarJobs.remove(gatewayId)?.cancel()
        debouncedSidebarJobs[gatewayId] = onModel {
            delay(liveSyncChangeDebounceMs().toLong())
            if (isConnected(gatewayId)) refreshRecent(gatewayId, invalidate = true)
        }
    }

    private fun scheduleProjectRefresh(gatewayId: String) {
        debouncedProjectJobs.remove(gatewayId)?.cancel()
        debouncedProjectJobs[gatewayId] = onModel {
            delay(liveSyncChangeDebounceMs().toLong())
            if (!isConnected(gatewayId)) return@onModel
            val scopes = loadedProjects + sectionReads.keys
                .filter { it.second == SidebarSection.Projects }.map { it.first }
            scopes.filter { it.gatewayId == gatewayId }.forEach {
                requestSidebarSection(it, SidebarSection.Projects, force = true, invalidate = true)
            }
        }
    }

    private fun scheduleCronRefresh(gatewayId: String) {
        debouncedCronJobs.remove(gatewayId)?.cancel()
        debouncedCronJobs[gatewayId] = onModel {
            delay(liveSyncChangeDebounceMs().toLong())
            if (!isConnected(gatewayId)) return@onModel
            _cronChangeTick.update { current -> current + (gatewayId to ((current[gatewayId] ?: 0) + 1)) }
            // Re-read only the profiles whose jobs are on screen: the Scheduled section, or the
            // deliveries that place cron runs in a messaging topic. Others read again when opened.
            val inUse = (visibleCron + loadedMessaging).filter { it.gatewayId == gatewayId }.toSet()
            cronJobsByGateway[gatewayId]?.keys?.retainAll(inUse.map { it.profile }.toSet())
            inUse.forEach {
                requestSidebarSection(it, SidebarSection.Scheduled, force = true, invalidate = true)
            }
        }
    }

    internal fun select(session: ChatSession) {
        restore.navigated()
        // Opening a chat takes the place of the open group chat (`HermesAppModel.select`).
        if (groups.state.value.open != null) groups.closeRoom()
        session.state.unread = false
        session.publish()
        val previous = _selected.value?.takeUnless { it === session }
        previous?.let(::pauseComposerWork)
        _selected.value = session
        if (previous != null && previous.isLocalDraft) {
            onLeaveDraft(previous)
        }
        dismissComposerControls(except = session.ref)
        rail.onSelectedSessionChanged()
        if (!session.isLocalDraft) {
            clearUnreadMarkOnOpen(session.ref, session.state.profile)
            clearDeliveredNotificationsOnScreen(session.ref)
            if (isAppActive) withdrawReplyNotifications { it == session.ref }
        }
        syncBackgroundWork()
    }

    private fun clearUnreadMarkOnOpen(ref: SessionRef, profile: String) {
        if (isGatewayPaused(ref.gatewayId) || sidebarRow(ref)?.unread != true) return
        updateSidebarRows(ref) { it.copy(unread = false) }
        noteFlagWrite(ref, unread = false, nowMs = System.currentTimeMillis())
        onModel {
            try {
                client.setSessionUnread(ref.gatewayId, ref.sessionId, profile, false)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                clearFlagWrite(ref, clearUnread = true)
                updateSidebarRows(ref) { it.copy(unread = true) }
            }
        }
    }

    private fun noteFlagWrite(
        ref: SessionRef,
        pinned: Boolean? = null,
        unread: Boolean? = null,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val current = flagWrites[ref]
        flagWrites[ref] = FlagWrite(
            pinned = pinned ?: current?.pinned,
            unread = unread ?: current?.unread,
            atMs = nowMs,
        )
    }

    private fun clearFlagWrite(ref: SessionRef, clearPinned: Boolean = false, clearUnread: Boolean = false) {
        val current = flagWrites[ref] ?: return
        val next = current.copy(
            pinned = if (clearPinned) null else current.pinned,
            unread = if (clearUnread) null else current.unread,
        )
        if (next.pinned == null && next.unread == null) {
            flagWrites.remove(ref)
        } else {
            flagWrites[ref] = next
        }
    }

    internal fun reapplyFlagWrites(gatewayId: String, nowMs: Long = System.currentTimeMillis()) {
        val current = _recent.value[gatewayId]?.rawGroups.orEmpty()
        val updated = reconcileFlagWrites(gatewayId, current, nowMs)
        if (updated != current) rebuildSidebarSections(gatewayId, updated)
    }

    private fun reconcileFlagWrites(
        gatewayId: String,
        groups: List<ProfileSessions>,
        nowMs: Long = System.currentTimeMillis(),
    ): List<ProfileSessions> {
        val writes = flagWrites.filterKeys { it.gatewayId == gatewayId }
        if (writes.isEmpty()) return groups
        val rows = groups.asSequence().flatMap { (it.sessions + it.messaging).asSequence() }
            .associateBy { it.sessionId }
        val windowMs = liveSyncFlagWriteGuardMs().toLong()
        val pending = mutableMapOf<String, FlagWrite>()
        for ((ref, write) in writes) {
            if (nowMs - write.atMs >= windowMs) {
                flagWrites.remove(ref)
                continue
            }
            val row = rows[ref.sessionId] ?: continue
            val updated = write.copy(
                pinned = write.pinned.takeUnless { it == row.pinned },
                unread = write.unread.takeUnless { it == row.unread },
            )
            if (updated.pinned == null && updated.unread == null) {
                flagWrites.remove(ref)
            } else {
                flagWrites[ref] = updated
                pending[ref.sessionId] = updated
            }
        }
        if (pending.isEmpty()) return groups
        fun apply(row: SessionSummary): SessionSummary {
            val write = pending[row.sessionId] ?: return row
            return row.copy(pinned = write.pinned ?: row.pinned, unread = write.unread ?: row.unread)
        }
        return groups.map { it.copy(sessions = it.sessions.map(::apply), messaging = it.messaging.map(::apply)) }
    }

    private fun updateSidebarRows(ref: SessionRef, transform: (SessionSummary) -> SessionSummary) {
        val current = _recent.value[ref.gatewayId]?.rawGroups ?: return
        val updated = current.map { group ->
            group.copy(
                sessions = group.sessions.map { if (it.sessionId == ref.sessionId) transform(it) else it },
                messaging = group.messaging.map { if (it.sessionId == ref.sessionId) transform(it) else it },
            )
        }
        rebuildSidebarSections(ref.gatewayId, updated)
    }

    internal fun hasCurrentHistory(session: ChatSession) =
        session.state.historyLoaded && !session.state.needsResync && session.openingEvents == null &&
            session.loadError == null && !session.waitingForConnection && !session.confirmingBot

    /** Whether the gateway is on its way to being connected: dialling, redialling, or not dialled yet at launch. */
    private fun awaitsConnection(gatewayId: String) = when (connectionStates[gatewayId]) {
        null, ConnectionState.Connecting, is ConnectionState.Reconnecting -> true
        else -> false
    }

    /**
     * Reads [session]'s history. While the gateway dials or redials it waits for it, under the
     * skeleton or the cached copy, instead of failing ([ChatTranscript.reconnecting]); so does a
     * read the socket dropped under ([awaitReconnect]). Only what the gateway answered (a refusal, a
     * profile mismatch, an error) is the chat's [ChatTranscript.loadError]. [lastTry] is the read
     * [awaitReconnect] makes when no reconnect came.
     */
    internal suspend fun resume(session: ChatSession, lastTry: Boolean = false) {
        val ref = session.ref
        // A bot's chat still being confirmed is read once `openBotChat` answers.
        if (sessions.value[ref] !== session || session.openingEvents != null || session.confirmingBot) return
        if (!isConnected(ref.gatewayId)) {
            if (awaitsConnection(ref.gatewayId) && !session.waitingForConnection) {
                session.waitingForConnection = true
                session.publish()
            }
            restoreRetryDraft(session)
            return
        }
        reconnectWaits.remove(ref)?.cancel()
        val epoch = session.connectionEpoch
        val events = mutableListOf<SessionEvent>()
        session.openingEvents = events
        session.loadError = null
        session.retryBotId = null
        session.waitingForConnection = false
        session.publish()
        var dropped = false
        try {
            val snapshot = client.resumeSession(ref.gatewayId, ref.sessionId, session.state.profile, includeMessages = true)
            // What the chat showed (its cached copy, or the history before a reload) lends the
            // live entries its ids, so the rows stay put.
            val shown = session.state.entries
            val entries = withContext(ioDispatcher) { adoptingIds(shown, SessionState.entriesFrom(snapshot.messages)) }
            if (isConnected(ref.gatewayId)) {
                if (session.profile != snapshot.profile) {
                    pauseComposerWork(session)
                    throw HermesException.Protocol("The gateway returned a different session profile.")
                }
                session.state.load(snapshot, includesMessages = true, preparedEntries = entries)
                reconcileLoadedNotifications(ref)
                if (snapshot.info.model == null) {
                    val rowModel = sidebarRow(ref)?.model?.takeIf { it.isNotEmpty() }
                    if (rowModel != null) {
                        session.state.applyFallbackModel(rowModel)
                    }
                }
                noteMessagingLoaded(ref)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            val changed = session.connectionEpoch != epoch || !isConnected(ref.gatewayId)
            when {
                !e.isDroppedConnection(changed) -> {
                    session.loadError = "Could not open the session. ${e.chatMessage()}"
                    // The gateway no longer has it: nor should this device.
                    if (e is HermesException.Refused && e.reason == "not_found") chatCache.forgetSession(ref, session.profile)
                }
                // Read once more, and no reconnect in sight: say so plainly, not in the socket's words.
                lastTry && !changed -> session.loadError = DROPPED_READ_ERROR
                else -> dropped = true
            }
        } finally {
            session.openingEvents = null
        }
        if (sessions.value[ref] !== session) return
        if (dropped) {
            // The frames were the dead socket's; the next read's snapshot holds them.
            awaitReconnect(session, epoch)
            return
        }
        // The listener can deliver post-attach frames while the history is being decoded.
        if (!isGatewayPaused(ref.gatewayId)) {
            for (event in events) apply(session, event)
        }
        if (session.state.needsResync && session.loadError == null && isConnected(ref.gatewayId)) {
            session.loadError = "Some chat updates were missed. Retry to reload the conversation."
        }
        session.publish()
        restoreRetryDraft(session)
        if (hasCurrentHistory(session)) saveTranscript(session)
        // §3o.C: what was picked while it loaded goes now, before Send comes back.
        applyHeldPicks(session)
    }

    /**
     * The socket dropped under [session]'s read (begun at connection [epoch]). The core fails a
     * dead socket's requests before it reports the reconnect, so the gateway may still read
     * Connected: the chat waits, not as an error, and [onConnectionChanged] reads it again once the
     * gateway is back, or shows it offline if it fails. A reconnect that landed while the read
     * waited found it busy, so the read goes again now. When the gateway reports nothing for
     * [reconnectGraceMs], it is read once more ([resume]'s `lastTry`).
     */
    private fun awaitReconnect(session: ChatSession, epoch: Long) {
        val ref = session.ref
        session.waitingForConnection = awaitsConnection(ref.gatewayId) || isConnected(ref.gatewayId)
        session.publish()
        if (!isConnected(ref.gatewayId)) return
        if (session.connectionEpoch != epoch) {
            onModel { if (!hasCurrentHistory(session)) resume(session) }
            return
        }
        reconnectWaits.remove(ref)?.cancel()
        reconnectWaits[ref] = onModel {
            delay(reconnectGraceMs)
            if (reconnectWaits[ref] === coroutineContext[Job]) reconnectWaits.remove(ref)
            val quiet = sessions.value[ref] === session && session.waitingForConnection &&
                session.connectionEpoch == epoch && isConnected(ref.gatewayId)
            if (quiet) resume(session, lastTry = true)
        }
    }

    private fun noteMessagingLoaded(ref: SessionRef) {
        if (sessions.value[ref] == null) return
        messagingRow(ref)?.let { messagingSeen[ref] = messagingMark(it) }
    }

    /** The model each open chat's list row named when last listed. */
    private val listedModels = HashMap<SessionRef, String>()

    /**
     * An open chat follows a model switched on another client (the Mac): the gateway sends that
     * client the `session.info`, and only the list tells this one. A model the row did not change
     * is left alone, so a pick made here is never undone by a list that has not caught up yet.
     */
    private fun adoptListedModels(gatewayId: String) {
        for ((ref, session) in sessions.value) {
            if (ref.gatewayId != gatewayId) continue
            val listed = sidebarRow(ref)?.model?.takeIf { it.isNotBlank() } ?: continue
            val seen = listedModels.put(ref, listed)
            val current = session.state.info.model
            when {
                current == null -> session.state.applyFallbackModel(listed)
                seen != null && seen != listed && current != listed ->
                    session.state.updateInfo { it.copy(model = listed, provider = null) }
                else -> continue
            }
            session.publish()
        }
    }

    private fun reloadChangedMessagingChats(gatewayId: String) {
        for ((ref, session) in sessions.value) {
            if (ref.gatewayId != gatewayId) continue
            val row = messagingRow(ref) ?: continue
            if (session.state.info.model == null && !row.model.isNullOrEmpty()) {
                session.state.applyFallbackModel(row.model!!)
                session.publish()
            }
            val mark = messagingMark(row)
            val seen = messagingSeen[ref]
            if (seen == null) {
                messagingSeen[ref] = mark
                continue
            }
            if (mark != seen && session.state.historyLoaded && !session.state.isRunning &&
                session.state.pendingRequestCount == 0
            ) {
                messagingSeen[ref] = mark
                val newMessages = mark.messageCount > seen.messageCount
                onModel {
                    resume(session)
                    if (newMessages && _selected.value !== session) {
                        session.state.unread = true
                        session.publish()
                    }
                }
            }
        }
    }

    private fun apply(session: ChatSession, event: SessionEvent) {
        val wasRunning = session.state.isRunning
        val onScreen = _selected.value === session
        if (event is SessionEvent.ApprovalRequested &&
            session.state.approval(event.prompt.promptId)?.supersededBy(event.prompt.executionGeneration) == true
        ) {
            withdrawPromptNotification(session.ref, event.prompt.promptId, syncDock = false)
        }
        val prepared = preparePromptNotification(event, session.state, session.ref)
        session.apply(event, onScreen)
        if (event is SessionEvent.ModelConfirmationRequired) {
            // The gateway's own ask for a guarded model (`HermesAppModel.swift:1580-1583`).
            _modelConfirmation.value = ModelConfirmation(
                session.ref, event.model, event.provider, event.message ?: "Switch to ${event.model}?",
            )
        }
        rail.onSessionEvent(session.ref, event)
        handleSessionNotification(session.ref, event, prepared, onScreen)
        if (wasRunning && !session.state.isRunning) {
            refreshRecent(session.ref.gatewayId, invalidate = true)
            saveTranscript(session)
        }
    }

    internal fun refreshRecent(gatewayId: String, invalidate: Boolean = false, manual: Boolean = false) {
        if (!isConnected(gatewayId) || isGatewayPaused(gatewayId)) return
        if (manual) {
            val scopes = loadedProjects.filter { it.gatewayId == gatewayId }
            scopes.forEach { requestSidebarSection(it, SidebarSection.Projects, force = true) }
            visibleCron.filter { it.gatewayId == gatewayId }.forEach {
                requestSidebarSection(it, SidebarSection.Scheduled, force = true)
            }
        }
        if (refreshJobs[gatewayId]?.isActive == true) {
            // A second reader shares the result. A change event during the read needs another snapshot.
            if (invalidate) invalidatedSidebars.add(gatewayId)
            return
        }
        refreshJobs[gatewayId] = onModel {
            do {
                // A cached copy on screen shows the thin "updating" bar until the live rows land.
                val shown = _recent.value[gatewayId]
                if (manual || shown?.rawGroups.isNullOrEmpty() || shown.stale) {
                    updateRecent(gatewayId) { it.copy(loading = true, error = null) }
                }
                try {
                    val response = sidebarTrace.request { client.sidebar(gatewayId, RECENT_LIMIT.toUInt()) }
                    coroutineContext.ensureActive()
                    if (!isConnected(gatewayId)) return@onModel
                    if (response.isEmpty()) throw IllegalStateException("No profiles were returned.")
                    if (response.none { it.error == null }) throw IllegalStateException(response.first().error.orEmpty())
                    val listed = response.map { group ->
                        val own = group.sessions.distinctBy { it.sessionId }
                        val ids = own.mapTo(hashSetOf()) { it.sessionId }
                        group.copy(sessions = own, messaging = group.messaging.filter { ids.add(it.sessionId) })
                    }
                    val reconciled = reconcileFlagWrites(gatewayId, listed)
                    noteReplies(gatewayId, reconciled)
                    // Before the rebuild: the list shown until now is what the new one is compared with.
                    forgetChatsNoLongerListed(gatewayId, listed)
                    rebuildSidebarSections(gatewayId, reconciled, settlesRead = true)
                    while (true) {
                        val projection = sidebarProjections[gatewayId]?.second ?: break
                        projection.join()
                        if (sidebarProjections[gatewayId]?.second === projection) break
                    }
                    adoptListedModels(gatewayId)
                    reloadChangedMessagingChats(gatewayId)
                    updateRecent(gatewayId) { it.copy(loading = false, error = null) }
                    projectListsMoved(gatewayId)
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    coroutineContext.ensureActive()
                    val existing = _recent.value[gatewayId]
                    val keepQuiet = !manual && isConnected(gatewayId) && existing != null && existing.rawGroups.isNotEmpty()
                    updateRecent(gatewayId) {
                        it.copy(
                            loading = false,
                            error = if (keepQuiet) it.error else "Could not load sessions. ${e.chatMessage()}",
                        )
                    }
                }
            } while (invalidatedSidebars.remove(gatewayId) && isConnected(gatewayId))
        }
    }

    enum class SidebarSection { Messaging, Scheduled, Projects }

    fun loadSidebarSection(profile: ProfileScope, section: SidebarSection): Job = onModel {
        requestSidebarSection(profile, section)?.join()
    }

    /** Reads the profile's projects unless they are read already; `force` reads them again. */
    fun loadProjects(profile: ProfileScope, force: Boolean = false): Job = onModel {
        requestSidebarSection(profile, SidebarSection.Projects, force = force)?.join()
    }

    /**
     * The open projects of the Projects tab on screen ([shown]; none when the tab is not). One that
     * comes on screen reads its own chats (`projectSessions`) unless they are held and the lists did
     * not move since: the recents list holds only some of them, so a project grouped from it alone
     * can miss its newest chat. While shown they are read again whenever the lists move.
     */
    fun showProjects(shown: Set<Pair<ProfileScope, String>>): Job = onModel {
        val newly = shown - shownProjects
        shownProjects = shown
        newly.forEach { stepProject(it, projectListShown(projectList(it))) }
    }

    /** Reads the next, older page of the project's chats ("Load older"); ignored while a read is on its way. */
    fun loadOlderProjectSessions(profile: ProfileScope, projectId: String): Job = onModel {
        val key = profile to projectId
        stepProject(key, projectListOlder(projectList(key)))?.join()
    }

    private fun projectList(key: Pair<ProfileScope, String>): ProjectList = projectLists[key] ?: ProjectList()

    /** The lists moved: projects on screen read their chats again, the others are marked stale. */
    private fun projectListsMoved(gatewayId: String, profile: String? = null) {
        val keys = (projectLists.keys + shownProjects).filter {
            it.first.gatewayId == gatewayId && (profile == null || it.first.profile == profile)
        }
        keys.forEach { stepProject(it, projectListMoved(projectList(it), it in shownProjects)) }
    }

    /**
     * Keeps [step]'s list and sends the read it names; the answer is the next step (the core's
     * rules drop an answer superseded meanwhile, and may name one more read).
     */
    private fun stepProject(key: Pair<ProfileScope, String>, step: ProjectListStep): Job? {
        val gatewayId = key.first.gatewayId
        val shownBefore = projectLists[key]?.page
        projectLists[key] = step.list
        if (step.list.page != shownBefore) _recent.value[gatewayId]?.rawGroups?.let { rebuildSidebarSections(gatewayId, it) }
        val read = step.read ?: return null
        if (!isConnected(gatewayId) || isGatewayPaused(gatewayId)) {
            return stepProject(key, projectListAnswered(step.list, read.generation, null))
        }
        return onModel {
            val answer = try {
                client.projectSessions(gatewayId, key.first.profile, key.second, read.cursor, read.limit)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                null
            }
            val list = projectLists[key] ?: return@onModel
            stepProject(key, projectListAnswered(list, read.generation, answer))?.join()
        }
    }

    fun showScheduledSection(profile: ProfileScope, visible: Boolean): Job = onModel {
        if (visible) {
            visibleCron.add(profile)
            requestSidebarSection(profile, SidebarSection.Scheduled)
        } else {
            visibleCron.remove(profile)
        }
    }

    fun discoverSidebarRepos(profile: ProfileScope): Job = onModel {
        if (!isConnected(profile.gatewayId) || repoDiscoveryJobs[profile]?.isActive == true) return@onModel
        val job = onModel {
            requestSidebarSection(profile, SidebarSection.Projects)?.join()
            if (isConnected(profile.gatewayId)) scanRepos(profile)
        }
        repoDiscoveryJobs[profile] = job
        job.join()
    }

    private fun requestSidebarSection(
        profile: ProfileScope,
        section: SidebarSection,
        force: Boolean = false,
        invalidate: Boolean = false,
    ): Job? {
        val gatewayId = profile.gatewayId
        if (!isConnected(gatewayId)) return null
        val key = profile to section
        sectionReads[key]?.takeIf { it.isActive }?.let {
            if (invalidate) invalidatedSections.add(key)
            return it
        }
        val cached = when (section) {
            SidebarSection.Messaging -> profile in loadedMessaging
            SidebarSection.Scheduled -> profile.profile in cronJobsByGateway[gatewayId].orEmpty()
            SidebarSection.Projects -> profile in loadedProjects
        }
        if (cached && !force) return null
        val job = scope.launch(start = CoroutineStart.LAZY) {
            do {
                val group = _recent.value[gatewayId]?.rawGroups?.firstOrNull { it.profile.name == profile.profile }
                sidebarTrace.section {
                    when (section) {
                        SidebarSection.Messaging -> {
                            group?.let { fetchTopicNamesIfNeeded(gatewayId, it) }
                            // A cron run is listed in the topic its job delivers to.
                            if (profile.profile !in cronJobsByGateway[gatewayId].orEmpty()) fetchCronJobsForProfile(profile)
                            if (profile.profile in cronJobsByGateway[gatewayId].orEmpty()) loadedMessaging.add(profile)
                        }
                        SidebarSection.Scheduled -> fetchCronJobsForProfile(profile)
                        SidebarSection.Projects -> fetchProjectsForProfile(gatewayId, profile.profile)
                    }
                }
                _recent.value[gatewayId]?.rawGroups?.let { rebuildSidebarSections(gatewayId, it)?.join() }
            } while (invalidatedSections.remove(key) && isConnected(gatewayId))
        }
        sectionReads[key] = job
        job.start()
        return job
    }

    private suspend fun fetchTopicNamesIfNeeded(gatewayId: String, group: ProfileSessions) {
        val profileName = group.profile.name
        val hasTelegramTopics = group.messaging.any {
            it.source?.trim()?.equals("telegram", ignoreCase = true) == true && !it.threadId.isNullOrBlank()
        }
        val asked = topicNamesAsked.getOrPut(gatewayId) { mutableSetOf() }
        if (!hasTelegramTopics || !asked.add(profileName)) return
        try {
            val names = client.topicNames(gatewayId, profileName)
            coroutineContext.ensureActive()
            topicNamesByGateway.getOrPut(gatewayId) { mutableMapOf() }[profileName] = names
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            asked.remove(profileName)
        }
    }

    private suspend fun fetchCronJobsForProfile(profile: ProfileScope) {
        try {
            val jobs = client.cronJobs(profile.gatewayId, profile.profile)
            coroutineContext.ensureActive()
            cronJobsByGateway.getOrPut(profile.gatewayId) { mutableMapOf() }[profile.profile] = jobs
        } catch (e: Exception) {
            if (e is CancellationException) throw e
        }
    }

    /**
     * Settings ▸ Scheduled jobs changed a job: the sidebar's Scheduled section reads the profile's
     * jobs again (`syncSidebarCronJobs`). A failed read leaves it as it was.
     */
    internal suspend fun syncCronJobs(scope: ProfileScope) {
        fetchCronJobsForProfile(scope)
        _recent.value[scope.gatewayId]?.rawGroups?.let { rebuildSidebarSections(scope.gatewayId, it)?.join() }
    }

    private suspend fun fetchProjectsForProfile(gatewayId: String, profileName: String) {
        coroutineContext.ensureActive()
        if (!isConnected(gatewayId)) return
        val scope = ProfileScope(gatewayId, profileName)
        refreshStoredProjects(scope)
        if (_projectTrees.value[scope]?.value == null) {
            _projectTrees.update { it + (scope to LoadState.Loading) }
        }
        try {
            val tree = client.projectTree(gatewayId, profileName)
            coroutineContext.ensureActive()
            projectTreesByGateway.getOrPut(gatewayId) { mutableMapOf() }[profileName] = tree
            _projectTrees.update { it + (scope to LoadState.Loaded(tree)) }
            rail.reconcilePreviewRoots(scope)
            if (_storedProjects.value[scope]?.value != null) loadedProjects.add(scope)
            projectListsMoved(gatewayId, profileName)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            coroutineContext.ensureActive()
            if (_projectTrees.value[scope]?.value == null) {
                _projectTrees.update { it + (scope to LoadState.Failed(e.chatMessage())) }
            }
        }
    }

    private data class SidebarInput(
        val groups: List<ProfileSessions>,
        val topics: Map<String, List<TopicName>>,
        val cron: Map<String, List<CronJob>>,
        val projects: Map<String, List<ProjectInfo>>,
        val trees: Map<String, ProjectTree>,
        /** Profile → project id → the project's own chats. */
        val pages: Map<String, Map<String, ProjectSessionsPage>>,
    )

    /**
     * Groups [listed] off the model thread and publishes it. [settlesRead] is set by the sidebar
     * read itself, so its rows and the end of its loading state arrive in one update.
     */
    private fun rebuildSidebarSections(
        gatewayId: String,
        listed: List<ProfileSessions>,
        settlesRead: Boolean = false,
    ): Job? {
        val input = SidebarInput(
            listed,
            topicNamesByGateway[gatewayId].orEmpty().toMap(),
            cronJobsByGateway[gatewayId].orEmpty().toMap(),
            projectsByGateway[gatewayId].orEmpty().toMap(),
            projectTreesByGateway[gatewayId].orEmpty().toMap(),
            projectLists.entries
                .mapNotNull { (key, list) -> list.page?.takeIf { key.first.gatewayId == gatewayId }?.let { key to it } }
                .groupBy({ it.first.first.profile }, { it.first.second to it.second })
                .mapValues { (_, pages) -> pages.toMap() },
        )
        val previous = sidebarProjections[gatewayId]
        // A settled read makes the rows live, even one identical to the cached copy on screen;
        // only live rows are written to the device.
        if (settlesRead && _recent.value[gatewayId]?.stale == true) updateRecent(gatewayId) { it.copy(stale = false) }
        if (previous?.first == input) {
            if (settlesRead) saveList(gatewayId)
            return previous.second
        }
        previous?.second?.cancel()
        // Local actions reconcile against the newest raw rows even while grouping is in flight.
        updateRecent(gatewayId) { it.copy(rawGroups = listed) }
        if (_recent.value[gatewayId]?.stale == false) saveList(gatewayId)
        val shown = _recent.value[gatewayId]
        lateinit var projection: Job
        projection = scope.launch(start = CoroutineStart.LAZY) {
            val result = withContext(projectionDispatcher) {
                sidebarTrace.project { projectSidebar(input).reusing(shown) }
            }
            // Only the newest projection for a still-listed gateway may publish.
            if (sidebarProjections[gatewayId]?.second !== projection || gatewayId !in _recent.value) return@launch
            updateRecent(gatewayId) { current ->
                result.copy(
                    loading = current.loading && !settlesRead,
                    creating = current.creating,
                    error = if (settlesRead) null else current.error,
                    stale = current.stale,
                )
            }
        }
        sidebarProjections[gatewayId] = input to projection
        projection.start()
        return projection
    }

    /** Keeps unchanged rows and lists as the same objects, so the list skips their items. */
    private fun RecentSessions.reusing(previous: RecentSessions?): RecentSessions {
        if (previous == null || previous.profiles.isEmpty()) return this
        val known = HashMap<String, SessionSummary>()
        previous.rows.forEach { known.putIfAbsent(it.sessionId, it) }
        previous.profiles.forEach { section ->
            section.pinnedSessions.forEach { known.putIfAbsent(it.sessionId, it) }
            section.sessions.forEach { known.putIfAbsent(it.sessionId, it) }
        }
        fun rows(next: List<SessionSummary>, old: List<SessionSummary>?): List<SessionSummary> =
            if (old != null && old == next) old else next.map { row -> known[row.sessionId]?.takeIf { it == row } ?: row }
        fun <T> same(next: List<T>, old: List<T>?): List<T> = if (old != null && old == next) old else next
        val oldProfiles = previous.profiles.associateBy { it.profile.name }
        val sections = profiles.map { section ->
            val old = oldProfiles[section.profile.name]
            if (old != null && old == section) {
                old
            } else {
                section.copy(
                    pinnedSessions = rows(section.pinnedSessions, old?.pinnedSessions),
                    sessions = rows(section.sessions, old?.sessions),
                    messaging = same(section.messaging, old?.messaging),
                    cron = same(section.cron, old?.cron),
                    projects = same(section.projects, old?.projects),
                    archivedProjects = same(section.archivedProjects, old?.archivedProjects),
                    projectGroups = same(section.projectGroups, old?.projectGroups),
                )
            }
        }
        return copy(
            rows = rows(rows, previous.rows),
            profiles = same(sections, previous.profiles),
            pinned = same(pinned, previous.pinned),
            messaging = same(messaging, previous.messaging),
            cron = same(cron, previous.cron),
            cronJobs = same(cronJobs, previous.cronJobs),
        )
    }

    private fun projectSidebar(input: SidebarInput): RecentSessions {
        val (listed, topics, cronJobsMap, storedProjectsMap, projectTreesMap) = input
        val projectPages = input.pages
        val cronDeliveries = cronJobsMap.mapValues { (_, jobs) -> jobs.flatMap { it.deliveries } }

        val allPinned = pinnedRows(listed)
        val allMessaging = messagingSections(listed, topics, cronDeliveries)
        val allCron = cronJobGroups(cronSessionRows(listed))
        val allCronJobs = cronJobsMap.values.flatten()

        val profileSections = listed.map { group ->
            val profileName = group.profile.name
            val ownConversations = conversationSessions(group)
            val pinnedInProfile = ownConversations
                .filter { it.pinned }
                .sortedByDescending { it.updatedAt ?: it.startedAt ?: 0uL }
            val unpinnedInProfile = listedSessions(group)
            val profileMessaging = messagingSections(listOf(group), topics, cronDeliveries)
            val profileCron = cronJobGroups(cronSessionRows(listOf(group)))
            val allProfileProjects = storedProjectsMap[profileName].orEmpty()
            val profileProjects = allProfileProjects.filterNot { it.archived }
            val profileArchivedProjects = allProfileProjects.filter { it.archived }
            // A project read on its own lists its chats, not only those the recents list holds.
            val profileProjectGroups = projectTreesMap[profileName]
                ?.let { tree -> groupProjectSessions(unpinnedInProfile, tree, projectPages[profileName].orEmpty(), false) }
                .orEmpty()
            ProfileSidebarSection(
                profile = group.profile,
                pinnedSessions = pinnedInProfile,
                sessions = unpinnedInProfile,
                messaging = profileMessaging,
                cron = profileCron,
                projects = profileProjects,
                archivedProjects = profileArchivedProjects,
                projectGroups = profileProjectGroups,
                error = group.error,
                messagingError = group.messagingError,
            )
        }

        val flatRecent = listed
            .flatMap { conversationSessions(it) }
            .distinctBy { it.sessionId }
            .sortedWith(
                compareByDescending<SessionSummary> { it.pinned }
                    .thenByDescending { it.updatedAt ?: it.startedAt ?: 0uL },
            )
            .take(RECENT_LIMIT)

        return RecentSessions(
            rows = flatRecent,
            profiles = profileSections,
            rawGroups = listed,
            pinned = allPinned,
            messaging = allMessaging,
            cron = allCron,
            cronJobs = allCronJobs,
        )
    }

    private fun updateRecent(gatewayId: String, change: (RecentSessions) -> RecentSessions) {
        _recent.update { it + (gatewayId to change(it[gatewayId] ?: RecentSessions())) }
        val rawGroups = _recent.value[gatewayId]?.rawGroups.orEmpty()
        for (session in _sessions.value.values) {
            if (session.ref.gatewayId != gatewayId) continue
            messagingPlatform(session.ref)?.let { platform ->
                session.knownMode = SessionAttachmentMode.Messaging(platform)
            } ?: run {
                val group = rawGroups.firstOrNull { it.profile.name == session.profile }
                if (group != null && group.sessions.any { it.sessionId == session.ref.sessionId }) {
                    session.knownMode = SessionAttachmentMode.Native
                }
            }
            if (session.outgoing.items.isNotEmpty()) {
                session.outgoing.publish()
            }
        }
    }

    internal fun onModel(block: suspend () -> Unit): Job = scope.launch { block() }

    private companion object {
        const val RECENT_LIMIT = 30
        const val REPLY_BODY_HERMES = "Hermes replied"
        const val REPLY_BODY_MESSAGE = "New message"
        const val SEARCH_DEBOUNCE_MS = 250L
        const val DEFAULT_PROFILE = "default"
        const val UNTITLED_SESSION = "Untitled session"
        const val RECONNECT_GRACE_MS = 8_000L
        const val DROPPED_READ_ERROR = "Could not open the session: the connection to the gateway keeps dropping. Retry to open it."
        const val RETRY_UNDONE_NOTICE = "Couldn't resend; the message was undone."
        val grapheme = Pattern.compile("\\X")

        fun titleFromPrompt(text: String): String {
            val clusters = grapheme.matcher(text)
            repeat(80) { if (!clusters.find()) return text }
            return text.substring(0, clusters.end())
        }
    }
}

private fun SessionEvent.isActivity(): Boolean = when (this) {
    is SessionEvent.MessageComplete, is SessionEvent.ApprovalRequested, is SessionEvent.ClarifyRequested,
    is SessionEvent.SudoRequested, is SessionEvent.SecretRequested, is SessionEvent.SideTaskComplete -> true
    else -> false
}

/**
 * Whether the socket dropped under a request, by the core's error kind, never its words: it fails
 * a dead socket's requests with [HermesException.Connection] (the transport's text, such as
 * "WebSocket protocol error: …" or "heartbeat acknowledgement timed out") and one sent after the
 * socket closed with [HermesException.NotConnected]. A [HermesException.Timeout] counts only when
 * the connection [changed] while it waited; on a live socket it is the gateway being slow. A
 * refusal, an RPC or protocol error is the gateway's answer.
 */
internal fun Exception.isDroppedConnection(changed: Boolean): Boolean = when (this) {
    is HermesException.Connection, is HermesException.P2p, is HermesException.NotConnected -> true
    is HermesException.Timeout -> changed
    else -> false
}

/**
 * Whether an error from `submitPrompt` may have occurred after the prompt was written to the
 * transport (aligned with iOS `HermesAppModel.isAmbiguousSubmitError`).
 */
internal fun Throwable.isAmbiguousSubmitError(): Boolean = when (this) {
    is HermesException.NotConnected, is HermesException.Unavailable -> false
    is HermesException.Timeout -> method != "session.resume"
    is HermesException.Connection, is HermesException.P2p, is HermesException.Protocol -> true
    else -> false
}

/** Human-readable error message matching `HermesError.message` (`HermesCore+Extensions.swift:296-339`). */
internal fun Exception.chatMessage(): String = when (this) {
    is HermesException.GatewayNotFound -> "Gateway “$id” was not found."
    is HermesException.DuplicateGateway -> "A gateway with id “$id” already exists."
    is HermesException.NoActiveGateway -> "No active gateway is configured."
    is HermesException.InvalidConfig -> "Invalid configuration: $message"
    is HermesException.Storage -> "Could not save settings: $message"
    is HermesException.Connection -> "Connection failed: $message"
    is HermesException.P2p -> message
    is HermesException.NotConnected -> "Not connected to a gateway."
    is HermesException.Timeout ->
        if (method.endsWith(".")) method else "The gateway did not answer “$method” in time."
    is HermesException.Rpc -> "Gateway error $code: $message"
    is HermesException.Refused -> refusalText(reason, message)
    is HermesException.StalePrompt -> message
    is HermesException.Unavailable -> message
    is HermesException.Protocol -> "Unexpected gateway response: $message"
    else -> message ?: toString()
}

private fun refusalText(reason: String, message: String): String = when (reason) {
    "revision_conflict" -> "Someone else changed this session first. Try again."
    "stale_generation" -> "That turn has already moved on."
    "session_busy" -> "The session is busy with a turn. Try again when it finishes."
    "not_found" -> "The gateway no longer has this session."
    "permission_denied" -> "This gateway does not let this app do that."
    "profile_mismatch" -> "This connection may not use that profile."
    "runtime_draining" -> "The gateway is restarting. Try again shortly."
    "invalid_params" -> "The gateway rejected the request ($message)."
    "process_not_found" -> "This session no longer owns that process."
    "invalid_checkpoint" -> "The gateway has no such checkpoint."
    "unsupported_projection" -> "This session runs in a separate worker; the gateway cannot show its agents or processes."
    "unsupported_terminal_backend" -> "Checkpoints of this session's sandbox cannot be shown from the gateway host."
    "SESSION_OWNER_BUSY", "SESSION_OWNER_UNCONFIRMED", "SESSION_NOT_OWNED" -> message
    else -> "The gateway refused ($reason): $message"
}
