package tech.route.angelos.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.material.icons.filled.Check
import androidx.compose.ui.text.font.FontWeight
import tech.route.angelos.android.model.greetingName
import tech.route.angelos.android.model.setShowReasoning
import tech.route.angelos.android.model.loadShowReasoning
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import tech.route.angelos.android.model.requestBotEditor
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Email
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.DateRange
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.structuralEqualityPolicy
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.zIndex
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.CronJobGroup
import tech.route.angelos.android.core.MessagingGroupKind
import tech.route.angelos.android.core.MessagingRow
import tech.route.angelos.android.core.DiscoveredRepo
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.SessionSearchHit
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.core.ChatRowMark
import tech.route.angelos.android.core.chatRowMark
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.messagingRowDetail
import tech.route.angelos.android.core.shouldShowBotRow
import tech.route.angelos.android.core.splitCronJobTitle
import tech.route.angelos.android.core.visibleBotRowBots
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.EmptyState
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ChatListTab
import tech.route.angelos.android.model.BotEditorRequest
import tech.route.angelos.android.model.ProjectSidebar
import tech.route.angelos.android.model.SidebarMode
import tech.route.angelos.android.model.setSidebarMode
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.botDisplayName
import tech.route.angelos.android.model.botForChat
import tech.route.angelos.android.model.botRoster
import tech.route.angelos.android.model.botRowStatusFor
import tech.route.angelos.android.model.buildBotRowItems
import tech.route.angelos.android.model.launchRefreshBotRoster
import tech.route.angelos.android.model.requestBotEditor
import tech.route.angelos.android.model.selectBot
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.ChatHeaderStatus
import tech.route.angelos.android.model.ChatListSource
import tech.route.angelos.android.model.GatewayChatList
import tech.route.angelos.android.model.ListAnchor
import tech.route.angelos.android.model.NeedsYou
import tech.route.angelos.android.model.PlatformRows
import tech.route.angelos.android.model.chatListTabs
import tech.route.angelos.android.model.chatListView
import tech.route.angelos.android.model.kanbanTabShown
import tech.route.angelos.android.model.shownChatListTab
import tech.route.angelos.android.model.cancelChatSelection
import tech.route.angelos.android.model.cancelComposerWork
import tech.route.angelos.android.model.ChatSelection
import tech.route.angelos.android.model.SelectedChat
import tech.route.angelos.android.model.launchArchiveSelectedChats
import tech.route.angelos.android.model.pruneChatSelection
import tech.route.angelos.android.model.selectableChats
import tech.route.angelos.android.model.selectionKey
import tech.route.angelos.android.model.startChatSelection
import tech.route.angelos.android.model.toggleChatSelection
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatSession
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.HistoryView
import tech.route.angelos.android.model.CompletionTrigger
import tech.route.angelos.android.model.ConnectionBanner
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.ConnectionTiming
import tech.route.angelos.android.model.isSignedOutPassword
import tech.route.angelos.android.model.transportHint
import tech.route.angelos.android.model.FileSaveOutcome
import tech.route.angelos.android.model.FileOpener
import tech.route.angelos.android.model.FileSaver
import tech.route.angelos.android.model.FileSharer
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.PendingConfirmation
import tech.route.angelos.android.core.resolveMarkdownFileLink
import tech.route.angelos.android.model.PreviewProvenance
import tech.route.angelos.android.model.PermissionStep
import tech.route.angelos.android.model.ProfileScope
import tech.route.angelos.android.model.ProfileSidebarSection
import tech.route.angelos.android.model.ProjectEditorRequest
import tech.route.angelos.android.model.ProjectFoldersRequest
import tech.route.angelos.android.model.discardDraft
import tech.route.angelos.android.model.openDraft
import tech.route.angelos.android.model.reopenDraft
import tech.route.angelos.android.model.RecentSessions
import tech.route.angelos.android.model.RenameRequest
import tech.route.angelos.android.model.RepoReviewRequest
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.SessionTarget
import tech.route.angelos.android.model.RailPane
import tech.route.angelos.android.model.TopicTarget
import tech.route.angelos.android.model.renameTarget
import tech.route.angelos.android.model.isIdleForHistory
import tech.route.angelos.android.model.launchRetryFrom
import tech.route.angelos.android.model.openModelPicker
import tech.route.angelos.android.model.botDisplayName
import tech.route.angelos.android.model.botForChat
import tech.route.angelos.android.model.contextGauge
import tech.route.angelos.android.model.launchBranchFrom
import tech.route.angelos.android.model.requestRewindFrom
import tech.route.angelos.android.model.completions
import tech.route.angelos.android.model.editQueued
import tech.route.angelos.android.model.id
import tech.route.angelos.android.model.removeAttachment
import tech.route.angelos.android.model.removeQueued
import tech.route.angelos.android.model.steerDraft
import tech.route.angelos.android.model.steerQueued
import tech.route.angelos.android.platform.AndroidFileOpener
import tech.route.angelos.android.platform.AndroidFileSharer
import tech.route.angelos.android.platform.SharedFiles
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** Lazy item content type shared by every chat row, so a fling reuses row compositions. */
private const val SESSION_ROW = "session-row"

/** How long a cold start waits for the restored row to be on the list before it leaves the list at the top. */
private const val ANCHOR_WAIT_MS = 5_000L

/** A scroll settles this long before its row is kept as where the list was left. */
private const val ANCHOR_SAVE_DELAY_MS = 400L

/** The window width from which the context chip joins the composer's pills (see [ChatScreen]). */
internal const val CONTEXT_CHIP_MIN_WIDTH_DP = 600

private data class CreateDocumentRequest(
    val suggestedName: String,
    val contentType: String,
)

private object CreateTypedDocumentContract : ActivityResultContract<CreateDocumentRequest, Uri?>() {
    override fun createIntent(context: Context, input: CreateDocumentRequest): Intent =
        Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = input.contentType.ifBlank { "*/*" }
            putExtra(Intent.EXTRA_TITLE, input.suggestedName)
        }

    override fun parseResult(resultCode: Int, intent: Intent?): Uri? =
        if (resultCode == Activity.RESULT_OK) intent?.data else null
}

/**
 * The system's save screen (`ACTION_CREATE_DOCUMENT`). A file too large to hold in memory is
 * asked about first, then downloaded, then copied there as a stream; when the download fails or
 * is cancelled, the empty document the picker created is deleted.
 */
private class SafFileSaver(
    private val context: Context,
    private val pendingUri: MutableState<CompletableDeferred<Uri?>?>,
    private val launch: (CreateDocumentRequest) -> Unit,
) : FileSaver {
    /** Where the user picked, or the outcome that ends the save (backed out, or no picker). */
    private suspend fun pick(suggestedName: String, contentType: String): Pair<Uri?, FileSaveOutcome> {
        val deferred = CompletableDeferred<Uri?>()
        if (pendingUri.value != null) return null to FileSaveOutcome.Cancelled
        pendingUri.value = deferred
        try {
            launch(CreateDocumentRequest(suggestedName, contentType))
        } catch (e: Exception) {
            pendingUri.value = null
            return null to FileSaveOutcome.Failed(e.message ?: "Could not open file picker")
        }
        return deferred.await() to FileSaveOutcome.Cancelled
    }

    override suspend fun save(data: ByteArray, suggestedName: String, contentType: String): FileSaveOutcome {
        val (uri, ended) = pick(suggestedName, contentType)
        return if (uri == null) ended else write(uri) { it.write(data) }
    }

    override suspend fun saveFile(suggestedName: String, contentType: String, produce: suspend () -> java.io.File): FileSaveOutcome {
        val (uri, ended) = pick(suggestedName, contentType)
        if (uri == null) return ended
        val file = try {
            produce()
        } catch (e: Throwable) {
            discard(uri)
            throw e
        }
        return write(uri) { out -> file.inputStream().use { it.copyTo(out) } }
            .also { if (it is FileSaveOutcome.Failed) discard(uri) }
    }

    private suspend fun write(uri: Uri, body: (java.io.OutputStream) -> Unit): FileSaveOutcome = withContext(Dispatchers.IO) {
        try {
            val stream = context.contentResolver.openOutputStream(uri)
                ?: return@withContext FileSaveOutcome.Failed("Could not open selected location")
            stream.use(body)
            FileSaveOutcome.Saved(uri.toString())
        } catch (e: Exception) {
            FileSaveOutcome.Failed(e.message ?: "Could not write file")
        }
    }

    private suspend fun discard(uri: Uri) {
        withContext(NonCancellable + Dispatchers.IO) {
            runCatching { DocumentsContract.deleteDocument(context.contentResolver, uri) }
        }
    }
}

/**
 * Several screens bind a saver and a sharer at once (the list, the thread, Settings, a group
 * room), and on a phone they come and go in any order. Each binding is kept until its screen
 * leaves; the newest one still on screen is the chat's. Before this, the first binding won and
 * its screen leaving cleared the chat's saver while another screen still showed files ("saving
 * files is not available here"). A saver set from outside (tests) is left alone.
 */
internal object FileBindings {
    private val savers = java.util.WeakHashMap<ChatController, ArrayList<FileSaver>>()
    private val sharers = java.util.WeakHashMap<ChatController, ArrayList<FileSharer>>()
    private val openers = java.util.WeakHashMap<ChatController, ArrayList<FileOpener>>()

    fun bindSaver(chat: ChatController, saver: FileSaver): () -> Unit =
        bind(savers.getOrPut(chat) { ArrayList() }, saver, { chat.fileSaver }, { chat.fileSaver = it })

    fun bindSharer(chat: ChatController, sharer: FileSharer): () -> Unit =
        bind(sharers.getOrPut(chat) { ArrayList() }, sharer, { chat.fileSharer }, { chat.fileSharer = it })

    /** "Open with" for downloaded files needs a screen's activity, as the share sheet does. */
    fun bindOpener(chat: ChatController, opener: FileOpener): () -> Unit =
        bind(openers.getOrPut(chat) { ArrayList() }, opener, { chat.fileOpener }, { chat.fileOpener = it })

    private fun <T : Any> bind(stack: ArrayList<T>, binding: T, current: () -> T?, set: (T?) -> Unit): () -> Unit {
        val ours = current() == null || current() in stack
        stack += binding
        if (ours) set(binding)
        return {
            val wasCurrent = current() === binding
            stack.remove(binding)
            if (wasCurrent) set(stack.lastOrNull())
        }
    }
}

@Composable
internal fun BindSafFileSaver(chat: ChatController) {
    val context = LocalContext.current
    val pendingUri = remember { mutableStateOf<CompletableDeferred<Uri?>?>(null) }
    val launcher = rememberLauncherForActivityResult(CreateTypedDocumentContract) { uri ->
        pendingUri.value?.complete(uri)
        pendingUri.value = null
    }
    val safSaver = remember(context, launcher) { SafFileSaver(context, pendingUri) { launcher.launch(it) } }
    DisposableEffect(chat, safSaver) {
        val unbind = FileBindings.bindSaver(chat, safSaver)
        onDispose {
            pendingUri.value?.complete(null)
            pendingUri.value = null
            unbind()
        }
    }
}

/**
 * Share and Open with for a chat's files ([SharedFiles]): copies in `cacheDir/shared/` or the
 * file's download in `filesDir/downloads/`, offered through the system's share sheet or its "Open
 * with" chooser; files too large for one read that are saved or shared go to `cacheDir/downloads/` first.
 */
@Composable
internal fun BindFileSharer(chat: ChatController) {
    val context = LocalContext.current
    val sharer = remember(context) { AndroidFileSharer(context) }
    val openWith = stringResource(R.string.chat_file_open_with)
    val opener = remember(context, openWith) { AndroidFileOpener(context, openWith) }
    DisposableEffect(chat, sharer, opener) {
        SharedFiles.bindStorage(chat, context)
        val unbindSharer = FileBindings.bindSharer(chat, sharer)
        val unbindOpener = FileBindings.bindOpener(chat, opener)
        onDispose {
            unbindSharer()
            unbindOpener()
        }
    }
}

/**
 * What a chat row needs while the list is choosing chats to archive (`null` the rest of the time, so
 * a row then behaves as it always did): the ticks, which rows may be ticked, and how to tick one.
 */
@Stable
internal class ChatSelectionUi(
    val selection: ChatSelection,
    val selectable: Set<SelectedChat>,
    val toggle: (SessionTarget) -> Unit,
)

private val LocalChatSelectionUi = compositionLocalOf<ChatSelectionUi?> { null }

@Composable
internal fun RecentSessionsScreen(
    model: AppModel,
    recentListState: LazyListState,
    searchListState: LazyListState,
    onAddGateway: () -> Unit,
    onOpenAllBots: () -> Unit = {},
    onSettings: () -> Unit = {},
    onEditGateway: (String) -> Unit = {},
    searchOpen: Boolean? = null,
    onSearchOpenChange: ((Boolean) -> Unit)? = null,
) {
    BindSafFileSaver(model.chat)
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val activeGateway by model.activeGateway.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val connectionTimings by model.connectionTimings.collectAsStateWithLifecycle()
    val isOnline by model.isOnline.collectAsStateWithLifecycle()
    val recent by model.chat.recent.collectAsStateWithLifecycle()
    val sessions = model.chat.sessions.collectAsStateWithLifecycle()
    val draftRowsByGateway by model.chat.draftRows.collectAsStateWithLifecycle()
    val searchQuery by model.chat.searchQuery.collectAsStateWithLifecycle()
    val searchResults by model.chat.searchResults.collectAsStateWithLifecycle()
    val repoSuggestions by model.chat.repoSuggestions.collectAsStateWithLifecycle()
    val projectTrees by model.chat.projectTrees.collectAsStateWithLifecycle()
    val activeProjectIds = remember(projectTrees) { projectTrees.mapValues { it.value.value?.activeId } }
    val gateway = activeGateway ?: gateways.firstOrNull()
    val connection = gateway?.let { connections[it.id] } ?: ConnectionState.Disconnected
    val state = gateway?.let { recent[it.id] }
    val orderedGateways = remember(gateways, gateway?.id) {
        gateways.sortedByDescending { it.id == gateway?.id }
    }
    var listActionsExpanded by remember { mutableStateOf(false) }
    var localSearchOpen by rememberSaveable { mutableStateOf(false) }
    val isSearchOpen = searchOpen ?: localSearchOpen
    val setSearchOpen: (Boolean) -> Unit = onSearchOpenChange ?: { localSearchOpen = it }
    var profileFilter by rememberSaveable(gateway?.id) { mutableStateOf<String?>(null) }
    // The tab and open sections live in the model, kept on the device: they outlive this screen,
    // which leaves the composition whenever a chat opens on a phone, and the process.
    val layout by model.chat.listLayout.collectAsStateWithLifecycle()
    val showAllGateways = layout.showAllGateways
    val listedGateways = remember(gateways, activeGateway, showAllGateways) { model.chat.listedGateways }
    val gatewaySelectionPending by model.gatewaySelectionPending.collectAsStateWithLifecycle()
    val canShowArchived = listedGateways.any {
        connections[it.id] == ConnectionState.Connected && model.chat.hasRestAccess(it.id)
    }

    ChatActionDialogs(
        gateways = gateways,
        chat = model.chat,
        archivedGateways = listedGateways.filter { connections[it.id] == ConnectionState.Connected },
    )

    val attention by model.chat.attention.collectAsStateWithLifecycle()
    val restoredAnchors by model.chat.restoredListAnchors.collectAsStateWithLifecycle()
    // Kanban shows for the focused gateway while it is connected and its plugin answered; a Kanban
    // tab chosen before shows Chats until then.
    val kanbanStates by model.kanban.gateways.collectAsStateWithLifecycle()
    val kanbanNeeds by model.kanban.needs.collectAsStateWithLifecycle()
    val focusedHasKanban = kanbanTabShown(gateway, kanbanStates, connection)
    val kanbanShown = focusedHasKanban || kanbanNeeds.isNotEmpty()
    val gwNames = remember(gateways) { gateways.associate { it.id to it.name } }
    val tab = shownChatListTab(layout.tabFor(gateway?.id), kanbanShown)
    val kanbanTask by model.kanban.task.collectAsStateWithLifecycle()
    val kanbanNewTask by model.kanban.newTask.collectAsStateWithLifecycle()
    LaunchedEffect(tab, gateway?.id) {
        // M3: wait for gateway and tab selection to settle before dismissing an opened Kanban task.
        val settledGw = (model.activeGateway.value ?: model.gateways.value.firstOrNull())?.id
        val settledTab = shownChatListTab(model.chat.listLayout.value.tabFor(settledGw), kanbanShown)
        fun stale(gwId: String) = (tab != ChatListTab.Kanban || gwId != gateway?.id) && (settledTab != ChatListTab.Kanban || gwId != settledGw)
        model.kanban.task.value?.let { if (stale(it.gatewayId)) model.kanban.dismissTask() }
        model.kanban.newTask.value?.let { if (stale(it.gatewayId)) model.kanban.dismissNewTask() }
    }
    // Kanban is a pane of its own, not a list of chats: no search, anchors or selection.
    val listsChats = tab != ChatListTab.Kanban
    val isSearching = listsChats && searchQuery.isNotBlank()
    val searchLabel = when (tab) {
        ChatListTab.Chats, ChatListTab.Kanban, ChatListTab.Bots -> R.string.chat_search_sessions
        ChatListTab.Projects -> R.string.chat_search_projects
        ChatListTab.Telegram -> R.string.chat_search_telegram
    }
    LaunchedEffect(tab) {
        model.chat.setSidebarMode(SidebarMode.Sessions)
    }
    val botsState by model.chat.bots.collectAsStateWithLifecycle()
    val railPrefs by model.chat.rail.railPreferences.collectAsStateWithLifecycle()
    val selectedSession by model.chat.selected.collectAsStateWithLifecycle()
    var routinesDialogShown by remember { mutableStateOf(false) }
    val connectedGatewayIds = remember(listedGateways, connections) {
        listedGateways.filter { connections[it.id] == ConnectionState.Connected }.map { it.id }
    }
    LaunchedEffect(tab, connectedGatewayIds) {
        if (tab == ChatListTab.Chats) {
            for (gwId in connectedGatewayIds) {
                if (model.chat.bots.value.rosters[gwId] == null) {
                    model.chat.launchRefreshBotRoster(gwId)
                }
            }
        }
    }
    if (routinesDialogShown) {
        BotRoutinesDialog(chat = model.chat, onDismiss = { routinesDialogShown = false })
    }
    val view = remember(listedGateways, gateway?.id, recent, connections, attention, profileFilter, tab) {
        chatListView(
            listedGateways.map { gw ->
                ChatListSource(
                    gw.id, recent[gw.id], connections[gw.id] == ConnectionState.Connected,
                    profileFilter.takeIf { gw.id == gateway?.id },
                )
            },
            attention,
            tab,
        )
    }
    val currentTab by rememberUpdatedState(tab.id)
    val listScope = rememberCoroutineScope()
    val listKeys = remember { ListKeys() }
    val searchFocus = remember { FocusRequester() }
    val showSearch = listsChats && (isSearchOpen || isSearching)
    val closeSearch = {
        setSearchOpen(false)
        model.chat.search("")
    }
    BackHandler(enabled = showSearch) { closeSearch() }
    // Select chats: bounded to the rows this tab lists on the connected gateways it shows, so a tab,
    // a search, another gateway or a refresh that takes a row away takes its tick with it.
    val chatSelection by model.chat.chatSelection.collectAsStateWithLifecycle()
    val picking = chatSelection
    val selectable = remember(view, listedGateways, connections) {
        val shown = listedGateways.filter { connections[it.id] == ConnectionState.Connected }.map { it.id }
        model.chat.selectableChats(view, shown)
    }
    LaunchedEffect(model.chat, selectable, showSearch, tab) {
        if (model.chat.chatSelection.value == null) return@LaunchedEffect
        if (showSearch || tab != ChatListTab.Chats) model.chat.cancelChatSelection() else model.chat.pruneChatSelection(selectable)
    }
    // Back leaves the selection first; while Archive is on its way it is taken and ignored, so the screen stays to report.
    BackHandler(enabled = picking != null) { if (picking?.archiving != true) model.chat.cancelChatSelection() }
    val selectionUi = remember(picking, selectable) {
        picking?.let { current ->
            ChatSelectionUi(current, selectable.mapTo(HashSet()) { it.selectionKey }) { model.chat.toggleChatSelection(it) }
        }
    }
    // Platform rows on screen: their topics and the cron runs delivered to them load, as the
    // Messaging section did when it was opened.
    val messagingScopes = remember(view, connections) {
        if (view.tab != ChatListTab.Telegram) return@remember emptyList()
        view.gateways.flatMap { (gatewayId, list) ->
            if (connections[gatewayId] != ConnectionState.Connected) return@flatMap emptyList()
            (list.platforms.flatMap { platform -> platform.rows.map { it.profile } } +
                list.needsYou.map { it.profile }).distinct().map { ProfileScope(gatewayId, it) }
        }
    }
    LaunchedEffect(model.chat, messagingScopes) {
        messagingScopes.forEach { model.chat.loadSidebarSection(it, ChatController.SidebarSection.Messaging) }
    }
    // The Projects tab's open projects on connected gateways read their own chats (the recents list
    // holds only some), whether or not their header is scrolled into view.
    val shownProjects = remember(view, connections, layout, showSearch) {
        if (view.tab != ChatListTab.Projects || showSearch) return@remember emptySet()
        view.gateways.flatMap { (gatewayId, list) ->
            if (connections[gatewayId] != ConnectionState.Connected) return@flatMap emptyList()
            val expanded = layout.expanded(gatewayId)
            list.projects.flatMap { section ->
                val scope = ProfileScope(gatewayId, section.profile.name)
                section.entries.map { it.project.id }.filter { projectClosedKey(scope, it) !in expanded }.map { scope to it }
            }
        }.toSet()
    }
    LaunchedEffect(model.chat, shownProjects) { model.chat.showProjects(shownProjects) }
    DisposableEffect(model.chat) { onDispose { model.chat.showProjects(emptySet()) } }
    // A cold start scrolls back to the row the list was left at, once its key is on the list (the
    // cached rows draw first), unless the user scrolls before. Later the list's own saved state does.
    val pendingAnchor = gateway?.let { restoredAnchors[it.id] }
    LaunchedEffect(pendingAnchor, showSearch, tab) {
        val anchor = pendingAnchor ?: return@LaunchedEffect
        val gatewayId = gateway?.id ?: return@LaunchedEffect
        if (showSearch || !listsChats) return@LaunchedEffect
        withTimeoutOrNull(ANCHOR_WAIT_MS) {
            while (!recentListState.isScrollInProgress) {
                val target = if (currentTab == anchor.tab) anchorTarget(listKeys.keys, anchor.key, anchor.offset) else null
                if (target != null) {
                    recentListState.scrollToItem(target.first, target.second)
                    break
                }
                withFrameNanos { }
            }
        }
        model.chat.listAnchorRestored(gatewayId)
    }
    LaunchedEffect(recentListState, gateway?.id, showSearch, tab, pendingAnchor == null) {
        val gatewayId = gateway?.id ?: return@LaunchedEffect
        if (showSearch || !listsChats || pendingAnchor != null) return@LaunchedEffect
        snapshotFlow {
            val index = recentListState.firstVisibleItemIndex
            recentListState.layoutInfo.visibleItemsInfo.firstOrNull { it.index == index }?.key?.let { it to recentListState.firstVisibleItemScrollOffset }
        }.distinctUntilChanged().collectLatest { first ->
            val (key, offset) = first ?: return@collectLatest
            delay(ANCHOR_SAVE_DELAY_MS)
            if (key is String) model.chat.setListAnchor(gatewayId, ListAnchor(currentTab, key, offset))
        }
    }
    val selectTab: (ChatListTab) -> Unit = { selection ->
        if (selection != tab) {
            closeSearch()
            listScope.launch {
                recentListState.requestScrollToItem(0)
                model.selectChatListTab(selection)
            }
        }
    }
    val canCreateChat = !gatewaySelectionPending && gateway != null
    val newChat: () -> Unit = {
        val focused = model.activeGateway.value ?: model.gateways.value.firstOrNull()
        if (!model.gatewaySelectionPending.value && focused != null && focused.id == gateway?.id) {
            model.chat.newSession(focused.id, profile = profileFilter, select = true)
        }
    }
    val openNewTask = kanbanNewTask
    if (tab == ChatListTab.Kanban && openNewTask != null && openNewTask.gatewayId == gateway?.id) {
        KanbanNewTaskScreen(model.kanban, openNewTask)
        return
    }

    val openTask = kanbanTask
    if (tab == ChatListTab.Kanban && openTask != null && openTask.gatewayId == gateway?.id) {
        KanbanTaskScreen(model.kanban, openTask)
        return
    }
    val tabs = chatListTabs(kanbanShown)
    // Use the visible tabs in display order. Bots lives on Chats and Kanban can disappear.
    val swipe = Modifier.tabSwipe(enabled = picking == null && !showSearch && !gatewaySelectionPending) { step ->
        tabs.getOrNull(tabs.indexOf(tab) + step)?.let(selectTab)
    }
    DestinationScaffold(
        title = when {
            picking == null -> stringResource(if (showSearch) searchLabel else R.string.destination_chats)
            picking.count == 0 -> stringResource(R.string.chat_select_chats)
            else -> pluralStringResource(R.plurals.chat_selection_count, picking.count, picking.count)
        },
        titleMaxLines = 1,
        titleContent = if (picking == null && gateways.size > 1) {
            {
                GatewayScopeMenu(
                    gateways = orderedGateways,
                    active = gateway,
                    connections = connections,
                    showAll = showAllGateways,
                    enabled = !gatewaySelectionPending,
                    onSelect = model::selectGateway,
                    onToggleAll = { model.chat.setShowAllGateways(!showAllGateways) },
                )
            }
        } else null,
        navigationIcon = {
            if (picking != null) {
                IconButton(onClick = { model.chat.cancelChatSelection() }, enabled = !picking.archiving) {
                    Icon(Icons.Filled.Close, stringResource(R.string.chat_selection_cancel))
                }
            } else if (showSearch) {
                IconButton(onClick = closeSearch) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.chat_close_search))
                }
            }
        },
        actions = {
            if (picking != null) {
                // Archive only: there is no bulk Delete. Disabled until a chat is ticked and while it submits.
                TextButton(
                    onClick = { model.chat.launchArchiveSelectedChats() },
                    enabled = picking.count > 0 && !picking.archiving,
                    modifier = Modifier.testTag("selection-archive"),
                ) {
                    Text(stringResource(if (picking.archiving) R.string.chat_selection_archiving else R.string.chat_selection_archive))
                }
            } else if (tab == ChatListTab.Kanban && gateway != null) {
                val kanbanState = kanbanStates[gateway.id]
                var kanbanMenuOpen by remember { mutableStateOf(false) }
                IconButton(
                    onClick = { model.kanban.openNewTask(gateway.id) },
                    enabled = focusedHasKanban && kanbanState?.board != null,
                    modifier = Modifier.testTag("kanban-new-task-button"),
                ) {
                    Icon(Icons.Filled.Add, contentDescription = stringResource(R.string.kanban_new_task))
                }
                IconButton(onClick = { model.kanban.refreshNow(gateway.id) }, enabled = focusedHasKanban, modifier = Modifier.testTag("kanban-refresh-button")) {
                    Icon(Icons.Filled.Refresh, contentDescription = stringResource(R.string.chat_refresh))
                }
                Box {
                    IconButton(
                        onClick = { kanbanMenuOpen = true },
                        enabled = focusedHasKanban,
                        modifier = Modifier.testTag("kanban-board-actions"),
                    ) {
                        Icon(Icons.Filled.MoreVert, contentDescription = stringResource(R.string.kanban_board_actions))
                    }
                    DropdownMenu(expanded = kanbanMenuOpen, onDismissRequest = { kanbanMenuOpen = false }) {
                        val nudging = kanbanState?.nudging == true
                        DropdownMenuItem(
                            text = {
                                Text(stringResource(if (nudging) R.string.kanban_nudging_dispatcher else R.string.kanban_nudge_dispatcher))
                            },
                            enabled = !nudging,
                            modifier = Modifier.testTag("kanban-nudge-button"),
                            onClick = {
                                kanbanMenuOpen = false
                                model.kanban.nudgeDispatcher(gateway.id)
                            },
                        )
                    }
                }
                CommandPaletteButton(model.chat)
            } else if (gateway != null && !showSearch) {
                if (tab == ChatListTab.Projects) {
                    val profile = profileFilter ?: state?.profiles?.firstOrNull()?.profile?.name
                    IconButton(
                        enabled = !gatewaySelectionPending && connection == ConnectionState.Connected && profile != null,
                        onClick = {
                            if (profile != null) {
                                model.chat.requestProjectEditor(ProjectEditorRequest.Create(ProfileScope(gateway.id, profile)))
                            }
                        },
                    ) { Icon(Icons.Filled.Add, stringResource(R.string.chat_new_project)) }
                } else {
                    IconButton(onClick = newChat, enabled = canCreateChat) {
                        Icon(Icons.Filled.Add, stringResource(R.string.chat_new_session))
                    }
                }
                IconButton(onClick = { setSearchOpen(true) }) {
                    Icon(Icons.Filled.Search, contentDescription = stringResource(searchLabel))
                }
                Box {
                    IconButton(onClick = { listActionsExpanded = true }) {
                        Icon(Icons.Filled.MoreVert, contentDescription = stringResource(R.string.chat_list_actions))
                    }
                    DropdownMenu(expanded = listActionsExpanded, onDismissRequest = { listActionsExpanded = false }) {
                        if (tab == ChatListTab.Chats) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.chat_select_chats)) },
                                enabled = selectable.isNotEmpty(),
                                modifier = Modifier.testTag("chat-select-start"),
                                onClick = {
                                    listActionsExpanded = false
                                    model.chat.startChatSelection()
                                },
                            )
                        }
                        if (canShowArchived) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.chat_archived_chats)) },
                                onClick = {
                                    listActionsExpanded = false
                                    model.chat.showArchivedChats()
                                },
                            )
                        }
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.bot_row_all_bots)) },
                            modifier = Modifier.testTag("chat-menu-all-bots"),
                            onClick = {
                                listActionsExpanded = false
                                onOpenAllBots()
                            },
                        )
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.chat_refresh)) },
                            enabled = connection == ConnectionState.Connected,
                            onClick = {
                                listActionsExpanded = false
                                model.chat.refresh(gateway.id)
                            },
                        )
                        PaletteMenuItem(model.chat) { listActionsExpanded = false }
                    }
                }
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).imePadding().then(swipe)) {
            ChatFeedbackBanners(model.chat)
            if (gateway == null) {
                val addGateway: @Composable () -> Unit = {
                    Button(onClick = onAddGateway) {
                        Text(stringResource(R.string.gateway_add))
                    }
                }
                if (tab == ChatListTab.Telegram) {
                    EmptyState(
                        icon = TopLevelChatsIcon(),
                        text = stringResource(R.string.chat_empty_messaging),
                        detail = stringResource(R.string.chat_empty_messaging_detail),
                        action = addGateway,
                    )
                } else {
                    EmptyState(
                        icon = TopLevelChatsIcon(),
                        text = stringResource(when (tab) {
                            ChatListTab.Projects -> R.string.chat_empty_projects
                            else -> R.string.empty_chats
                        }),
                        action = addGateway,
                    )
                }
            } else if (tab == ChatListTab.Kanban) {
                KanbanPane(model.kanban, gateway.id, focusedHasKanban, gwNames) { entry ->
                    model.launchOpenKanbanTask(entry.gatewayId, entry.need.board, entry.need.taskId)
                }
            } else {
                if (showSearch) {
                    OutlinedTextField(
                        value = searchQuery,
                        onValueChange = { model.chat.search(it) },
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
                            .focusRequester(searchFocus).testTag("search-sessions-field"),
                        shape = MaterialTheme.shapes.large,
                        placeholder = { Text(stringResource(searchLabel)) },
                        singleLine = true,
                        trailingIcon = {
                            IconButton(onClick = { if (searchQuery.isEmpty()) closeSearch() else model.chat.search("") }) {
                                Icon(Icons.Filled.Close, stringResource(R.string.chat_clear_search))
                            }
                        },
                    )
                    LaunchedEffect(Unit) { searchFocus.requestFocus() }
                } else {
                    val profiles = state?.profiles.orEmpty()
                    if (profiles.size > 1) {
                        LazyRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            contentPadding = PaddingValues(horizontal = 16.dp),
                        ) {
                            item {
                                FilterChip(
                                    selected = profileFilter == null,
                                    onClick = { profileFilter = null },
                                    label = { Text(stringResource(R.string.chat_all_profiles)) },
                                )
                            }
                            items(profiles, key = { it.profile.name }) { section ->
                                FilterChip(
                                    selected = profileFilter == section.profile.name,
                                    onClick = { profileFilter = section.profile.name },
                                    label = {
                                        Text(if (section.profile.name == "default") "Hermes" else section.profile.displayName ?: section.profile.name, maxLines = 1,
                                            overflow = TextOverflow.Ellipsis)
                                    },
                                )
                            }
                        }
                    }
                    // A fixed-height slot keeps the visible anchor steady during manual refresh, and
                    // while cached rows wait for the live ones.
                    if (state?.profiles?.isNotEmpty() == true) {
                        Box(Modifier.fillMaxWidth().height(4.dp)) {
                            if (state.loading) {
                                val updating = stringResource(R.string.chat_updating)
                                LinearProgressIndicator(Modifier.fillMaxWidth().semantics { contentDescription = updating })
                            }
                        }
                    }
                }
                val listedIds = remember(listedGateways) { listedGateways.mapTo(HashSet()) { it.id } }
                // The core's projection (spec §4); it reads each gateway's reachability, so a
                // connection change re-projects it too.
                val visibleBots = remember(botsState.rosters, listedIds, connections) {
                    visibleBotRowBots(model.chat.botRoster, listedIds.toList())
                }
                val showBotRow = remember(visibleBots) { shouldShowBotRow(visibleBots) }
                // The bot row is the list's first item on Chats (not a pinned header), so it
                // scrolls away with the chats.
                val botRowItems = if (tab == ChatListTab.Chats && showBotRow && !showSearch) {
                    remember(visibleBots, botsState, railPrefs.selectedBot, selectedSession?.ref, attention) {
                        buildBotRowItems(
                            visibleBots = visibleBots,
                            displayNameFor = { model.chat.botDisplayName(it) },
                            statusFor = { bot ->
                                botRowStatusFor(
                                    bot = bot,
                                    botsState = botsState,
                                    selectedBotId = railPrefs.selectedBot,
                                    openSessionRef = selectedSession?.ref,
                                    attention = attention,
                                )
                            },
                        )
                    }
                } else null
                val botCreateGateway = listedGateways.firstOrNull { connections[it.id] == ConnectionState.Connected }
                val localNetworkMissing = rememberLocalNetworkMissing(model, listedGateways, connections)
                val requestPermission = rememberPermissionRequester(model)
                val gatewayBanners = if (!showSearch) {
                    listedGateways.associate { gw ->
                        val gwConnection = connections[gw.id] ?: ConnectionState.Disconnected
                        gw.id to rememberConnectionBanner(
                            state = gwConnection,
                            isOnline = isOnline,
                            timing = connectionTimings[gw.id],
                            nowMs = { model.currentTimeMs },
                            transportHint = gw.transportHint(),
                            paused = gw.paused,
                            localNetworkMissing = gw.id in localNetworkMissing,
                            signedOutPassword = gw.isSignedOutPassword,
                        )
                    }
                } else emptyMap()
                CompositionLocalProvider(LocalChatSelectionUi provides selectionUi) {
                    LazyColumn(
                        state = if (showSearch) searchListState else recentListState,
                        modifier = Modifier.fillMaxSize().testTag("recent-sessions-list"),
                        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 4.dp, bottom = 8.dp),
                        verticalArrangement = Arrangement.spacedBy(2.dp),
                    ) {
                        // Every key, in order, so a restored anchor finds its row's index.
                        with(KeyRecordingScope(this)) {
                            if (isSearching) {
                                val trimmedQuery = searchQuery.trim()
                                for (gw in listedGateways) {
                                    val gwConnection = connections[gw.id] ?: ConnectionState.Disconnected
                                    gatewaySearchResultsSection(
                                        gateway = gw,
                                        connection = gwConnection,
                                        query = trimmedQuery,
                                        searchState = searchResults[gw.id],
                                        chat = model.chat,
                                    )
                                }
                            } else if (!showSearch) {
                                if (botRowItems != null) {
                                    item(key = BOT_ROW_LIST_KEY, contentType = BOT_ROW_LIST_KEY) {
                                        BotAvatarRow(
                                            items = botRowItems,
                                            chat = model.chat,
                                            canCreate = botCreateGateway != null && !gatewaySelectionPending,
                                            onNewBot = { botCreateGateway?.let { model.chat.requestBotEditor(BotEditorRequest.Create(it.id)) } },
                                            onInspectRoutines = { bot ->
                                                model.chat.selectBot(bot)
                                                routinesDialogShown = true
                                            },
                                            // Edge to edge, past the list's 12 dp side padding.
                                            modifier = Modifier.bleedHorizontally(12.dp),
                                        )
                                    }
                                }
                                if (tab == ChatListTab.Chats && kanbanNeeds.isNotEmpty()) {
                                    item(key = "chats-kanban-needs-header") {
                                        Text(stringResource(R.string.kanban_chats_needs_you), style = MaterialTheme.typography.labelMedium,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp).testTag("chats-kanban-needs-header"))
                                    }
                                    for (entry in kanbanNeeds.take(3)) {
                                        item(key = "chats-kanban-need-${entry.gatewayId}-${entry.need.board}-${entry.need.taskId}") {
                                            KanbanNeedsRow(entry, gwNames[entry.gatewayId].takeIf { gateways.size > 1 }, "chats-kanban-need-${entry.need.taskId}") {
                                                model.launchOpenKanbanTask(entry.gatewayId, entry.need.board, entry.need.taskId)
                                            }
                                        }
                                    }
                                    if (kanbanNeeds.size > 3) {
                                        item(key = "chats-kanban-view-all") {
                                            TextButton(onClick = { selectTab(ChatListTab.Kanban) }, modifier = Modifier.padding(horizontal = 8.dp).testTag("chats-kanban-view-all")) {
                                                Text(stringResource(R.string.kanban_view_all, kanbanNeeds.size))
                                            }
                                        }
                                    }
                                }
                                for (gw in listedGateways) {
                                    val gwConnection = connections[gw.id] ?: ConnectionState.Disconnected
                                    val gwBanner = gatewayBanners[gw.id] ?: ConnectionBanner.Hidden
                                    gatewaySidebarSection(
                                        gateway = gw,
                                        connection = gwConnection,
                                        banner = gwBanner,
                                        isOnline = isOnline,
                                        // Not dialled yet at all: the cold start before the first attempt.
                                        dialPending = !gw.paused && !gw.isSignedOutPassword && gw.id !in connections,
                                        skeletonRows = if (gw.id == gateway.id) 7 else 3,
                                        state = recent[gw.id],
                                        list = view.gateways[gw.id] ?: GatewayChatList(),
                                        tab = view.tab,
                                        sessions = sessions,
                                        draftRows = draftRowsByGateway[gw.id].orEmpty(),
                                        repoSuggestions = repoSuggestions,
                                        activeProjectIds = activeProjectIds,
                                        showGatewayHeader = listedGateways.size > 1 || (gwBanner != ConnectionBanner.Hidden && gwConnection != ConnectionState.Connected),
                                        expandedSections = layout.expanded(gw.id),
                                        onToggleSection = { key -> model.chat.toggleListSection(gw.id, key) },
                                        chat = model.chat,
                                        onRefresh = { model.chat.refresh(gw.id) },
                                        onReconnect = { model.connect(gw.id, interactive = true) },
                                        onResume = { model.launchSetGatewayPaused(gw.id, false) },
                                        onAllowLocalNetwork = { requestPermission(PermissionStep.LocalNetwork) },
                                        onSignIn = { onEditGateway(gw.id) },
                                    )
                                }
                                listKeys.keys = keys
                            }
                        }
                    }
                }
            }
        }
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.gatewaySearchResultsSection(
    gateway: GatewayConfig,
    connection: ConnectionState,
    query: String,
    searchState: LoadState<List<SessionSearchHit>>?,
    chat: ChatController,
) {
    item(key = "search-gw-header-${gateway.id}") {
        GatewayStatusPill(gateway.name, connection, Modifier.padding(horizontal = 4.dp, vertical = 8.dp), paused = gateway.paused)
    }
    when (searchState) {
        null -> {
            item(key = "search-gw-none-${gateway.id}") {
                Text(
                    text = when {
                        gateway.paused -> stringResource(R.string.gateway_search_paused)
                        connection == ConnectionState.Connected -> "Not searched."
                        else -> "Offline: not searched."
                    },
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        is LoadState.Loading -> {
            item(key = "search-gw-loading-${gateway.id}") { SectionSkeleton("Searching…") }
        }
        is LoadState.Failed -> {
            item(key = "search-gw-error-${gateway.id}") {
                Column(Modifier.padding(horizontal = 12.dp, vertical = 4.dp)) {
                    Text(searchState.message, color = MaterialTheme.colorScheme.error)
                    TextButton(onClick = { chat.retrySearch(gateway.id) }) {
                        Text(stringResource(R.string.chat_retry))
                    }
                }
            }
        }
        is LoadState.Loaded -> {
            val hits = searchState.value
            if (hits.isEmpty()) {
                item(key = "search-gw-empty-${gateway.id}") {
                    Text(
                        text = "No sessions match “$query”.",
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                for (hit in hits) {
                    val ref = SessionRef(gateway.id, hit.sessionId)
                    item(key = "search-gw-${gateway.id}-hit-${hit.id}") {
                        SearchHitRow(
                            hit = hit,
                            title = chat.titleFor(ref, hit.title),
                            target = chat.target(ref, hit.profile, hit.title),
                            chat = chat,
                            open = { chat.openSession(gateway.id, hit.sessionId, hit.profile, hit.title) },
                        )
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SearchHitRow(
    hit: SessionSearchHit,
    title: String,
    target: SessionTarget,
    chat: ChatController,
    open: () -> Unit,
) {
    var menuExpanded by remember { mutableStateOf(false) }
    val subtitle = remember(hit.profile, hit.role) {
        buildList {
            add(hit.profile)
            hit.role?.takeIf { it.isNotBlank() }?.let { add("matched in a $it message") }
        }.joinToString(" · ")
    }
    Box {
        Surface(
            shape = MaterialTheme.shapes.medium,
            modifier = Modifier
                .fillMaxWidth()
                .combinedClickable(
                    onClick = open,
                    onLongClick = { menuExpanded = true },
                ),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = title,
                            modifier = Modifier.weight(1f),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleMedium,
                        )
                        if (hit.archived) {
                            Text(
                                text = "Archived",
                                modifier = Modifier.padding(start = 8.dp),
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.secondary,
                            )
                        }
                    }
                    if (hit.snippet.isNotBlank()) {
                        Text(
                            text = hit.snippet,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Text(
                        text = subtitle,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                IconButton(onClick = { menuExpanded = true }) {
                    Icon(Icons.Filled.MoreVert, contentDescription = "Actions for $title")
                }
            }
        }
        SessionActionsDropdownMenu(
            chat = chat,
            target = target,
            archived = hit.archived,
            expanded = menuExpanded,
            onDismiss = { menuExpanded = false },
        )
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.gatewaySidebarSection(
    gateway: GatewayConfig,
    connection: ConnectionState,
    banner: ConnectionBanner,
    isOnline: Boolean,
    dialPending: Boolean,
    skeletonRows: Int,
    state: RecentSessions?,
    list: GatewayChatList,
    tab: ChatListTab,
    sessions: State<Map<SessionRef, ChatSession>>,
    draftRows: List<tech.route.angelos.android.core.DraftListRow> = emptyList(),
    repoSuggestions: Map<ProfileScope, List<DiscoveredRepo>>,
    activeProjectIds: Map<ProfileScope, String?>,
    showGatewayHeader: Boolean,
    expandedSections: Set<String>,
    onToggleSection: (String) -> Unit,
    chat: ChatController,
    onRefresh: () -> Unit,
    onReconnect: () -> Unit,
    onResume: () -> Unit,
    onAllowLocalNetwork: () -> Unit = {},
    onSignIn: () -> Unit = {},
) {
    val allProfiles = state?.profiles.orEmpty()
    val connected = connection == ConnectionState.Connected
    if (showGatewayHeader) {
        item(key = "gw-header-${gateway.id}") {
            GatewayStatusPill(gateway.name, connection, Modifier.padding(horizontal = 4.dp, vertical = 4.dp), paused = gateway.paused)
        }
    }
    // A gateway that cannot be reached says why and offers to try again (debounced for
    // Connecting/Reconnecting); its rows, saved on the device or from before it dropped, stay below.
    val showConnectionRow = when (banner) {
        ConnectionBanner.Hidden -> false
        ConnectionBanner.Disconnected -> !dialPending
        else -> true
    }
    if (showConnectionRow) {
        item(key = "gw-offline-${gateway.id}") {
            GatewayOfflineRow(
                banner = banner,
                savedRows = state?.stale == true && allProfiles.isNotEmpty(),
                onReconnect = onReconnect,
                onResume = onResume,
                onAllowLocalNetwork = onAllowLocalNetwork,
                onSignIn = onSignIn,
            )
        }
    }
    val error = state?.error
    if (error != null) {
        item(key = "gw-error-${gateway.id}") {
            Column(Modifier.padding(horizontal = 4.dp)) {
                Text(error, color = MaterialTheme.colorScheme.error)
                TextButton(onClick = onRefresh) {
                    Text(stringResource(R.string.chat_retry))
                }
            }
        }
    }
    val loading = !gateway.paused && isOnline && when (connection) {
        ConnectionState.Connected -> state == null || state.loading || state.creating
        ConnectionState.Connecting -> true
        else -> dialPending
    }
    when (tab) {
        ChatListTab.Chats -> {
            if (draftRows.isNotEmpty()) {
                item(key = "gw-drafts-header-${gateway.id}") {
                    Text(
                        text = tech.route.angelos.android.core.draftSectionTitle(),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier
                            .padding(horizontal = 16.dp, vertical = 6.dp)
                            .testTag("drafts-section-header"),
                    )
                }
                for (draftRow in draftRows) {
                    item(key = "draft-row-${draftRow.id}") {
                        LocalDraftRow(
                            row = draftRow,
                            onOpen = { chat.reopenDraft(draftRow.id) },
                            onDiscard = { chat.discardDraft(draftRow.id) },
                        )
                    }
                }
            }
            val multipleProfiles = list.profiles.size > 1
            val needs = list.needsYou.associate { it.summary.sessionId to it.reason }
            for (profile in list.profiles) {
                val showHeader = multipleProfiles || profile.profile.name != "default" || profile.error != null
                profileSidebarItems(
                    gateway.id, profile, showHeader, sessions, connected,
                    expandedSections, onToggleSection, onRefresh, chat, needs,
                )
            }
            val hasChats = list.profiles.any {
                it.pinnedSessions.isNotEmpty() || it.sessions.isNotEmpty() || it.cron.isNotEmpty() || it.error != null
            }
            if (!hasChats && error == null) {
                if (loading) {
                    item(key = "gw-loading-${gateway.id}") { ChatListSkeleton(rows = skeletonRows) }
                } else if (connected) {
                    item(key = "gw-empty-${gateway.id}") {
                        Text(stringResource(R.string.chat_no_recent_sessions), Modifier.padding(16.dp))
                    }
                }
            }
        }
        ChatListTab.Projects -> {
            if (list.projects.isEmpty() && error == null) {
                if (loading || connected) {
                    item(key = "gw-projects-empty-${gateway.id}") {
                        if (loading) SectionSkeleton(stringResource(R.string.chat_loading_projects), rows = 4)
                        else Text(stringResource(R.string.chat_empty_projects), Modifier.padding(16.dp))
                    }
                }
            }
            val needs = list.needsYou.associate { it.summary.sessionId to it.reason }
            for (projects in list.projects) {
                val scope = ProfileScope(gateway.id, projects.profile.name)
                projectProfileItems(
                    scope, projects, list.projects.size > 1, connected, loading,
                    repoSuggestions[scope].orEmpty(), activeProjectIds[scope],
                    expandedSections, onToggleSection, sessions, chat, needs,
                )
            }
        }
        ChatListTab.Telegram -> {
            val multipleProfiles = allProfiles.size > 1
            val needs = list.needsYou.associate { it.summary.sessionId to it.reason }
            for (platform in list.platforms) {
                platformRowsItems(
                    gateway.id, platform, list.showsPlatformHeader(platform.source), multipleProfiles,
                    sessions, chat, expandedSections, onToggleSection, needs,
                )
            }
            if (list.platforms.isEmpty() && error == null &&
                (loading || connected || allProfiles.isNotEmpty())
            ) {
                item(key = "gw-messaging-empty-${gateway.id}") {
                    if (loading) ChatListSkeleton(rows = 4) else MessagingEmptyState()
                }
            }
            for ((profile, message) in list.messagingErrors) {
                item(key = "gw-${gateway.id}-prof-$profile-msg-error") {
                    Column(Modifier.padding(horizontal = 12.dp)) {
                        Text(
                            stringResource(R.string.chat_messaging_error, profile, message),
                            color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall,
                        )
                        TextButton(onClick = onRefresh, enabled = connected) { Text(stringResource(R.string.chat_retry)) }
                    }
                }
            }
        }
        ChatListTab.Bots, ChatListTab.Kanban -> Unit
    }
}

@Composable
private fun MessagingEmptyState() {
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(stringResource(R.string.chat_empty_messaging), style = MaterialTheme.typography.bodyMedium)
        Text(
            stringResource(R.string.chat_empty_messaging_detail),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.profileSidebarItems(
    gatewayId: String,
    section: ProfileSidebarSection,
    showsProfileHeader: Boolean,
    sessions: State<Map<SessionRef, ChatSession>>,
    connected: Boolean,
    expandedSections: Set<String>,
    onToggleSection: (String) -> Unit,
    onRefresh: () -> Unit,
    chat: ChatController,
    needs: Map<String, NeedsYou> = emptyMap(),
) {
    val profileName = section.profile.name
    val profilePrefix = "gw-$gatewayId-prof-$profileName"
    if (showsProfileHeader) {
        item(key = "$profilePrefix-header") {
            SidebarSectionHeader(
                title = if (profileName == "default") "Hermes" else section.profile.displayName?.takeUnless { it.isBlank() } ?: profileName,
            )
        }
    }
    section.error?.let { message ->
        item(key = "$profilePrefix-error") {
            Column(Modifier.padding(horizontal = 12.dp)) {
                Text(message, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                TextButton(onClick = onRefresh, enabled = connected) { Text(stringResource(R.string.chat_retry)) }
            }
        }
    }
    for (pinned in section.pinnedSessions) {
        item(key = sessionRowKey(gatewayId, profileName, pinned.sessionId), contentType = SESSION_ROW) {
            RecentSessionRow(gatewayId = gatewayId, summary = pinned, sessions = sessions, needs = needs[pinned.sessionId], chat = chat)
        }
    }
    for (summary in section.sessions) {
        item(key = sessionRowKey(gatewayId, profileName, summary.sessionId), contentType = SESSION_ROW) {
            RecentSessionRow(gatewayId = gatewayId, summary = summary, sessions = sessions, needs = needs[summary.sessionId], chat = chat)
        }
    }
    val scope = ProfileScope(gatewayId, profileName)
    // Scheduled lists the runs already in this profile's rows, so it appears only when there are runs.
    val scheduledKey = "$profilePrefix-scheduled"
    val scheduledOpen = scheduledKey in expandedSections
    if (section.cron.isNotEmpty()) {
        item(key = scheduledKey) {
            SidebarSectionToggle(
                stringResource(R.string.chat_section_cron), section.cron.sumOf { it.runs.size }, scheduledOpen,
                onClick = { onToggleSection(scheduledKey) },
            )
            if (scheduledOpen && connected) {
                DisposableEffect(chat, scope) {
                    chat.showScheduledSection(scope, true)
                    onDispose { chat.showScheduledSection(scope, false) }
                }
            }
        }
        if (scheduledOpen) cronSectionItems(scheduledKey, gatewayId, section.cron, sessions, chat, needs)
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.projectProfileItems(
    scope: ProfileScope,
    section: ProjectSidebar,
    showsProfileHeader: Boolean,
    connected: Boolean,
    sidebarLoading: Boolean,
    repoSuggestions: List<DiscoveredRepo>,
    activeProjectId: String?,
    expandedSections: Set<String>,
    onToggleSection: (String) -> Unit,
    sessions: State<Map<SessionRef, ChatSession>>,
    chat: ChatController,
    needs: Map<String, NeedsYou>,
) {
    val key = "gw-${scope.gatewayId}-prof-${scope.profile}-projects"
    item(key = key) {
        val trees by chat.projectTrees.collectAsStateWithLifecycle()
        val stored by chat.storedProjects.collectAsStateWithLifecycle()
        val tree = trees[scope]
        val projects = stored[scope]
        if (connected) {
            LaunchedEffect(chat, scope) {
                chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects).join()
            }
        }
        if (showsProfileHeader) SidebarSectionHeader(if (scope.profile == "default") "Hermes" else section.profile.displayName ?: scope.profile)
        val error = tree?.error ?: projects?.error
        val loading = sidebarLoading || (connected && (tree == null || projects == null ||
            tree.isLoading || projects.isLoading))
        if (error != null) {
            Text(error, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
            TextButton(
                onClick = { chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects) },
                enabled = connected,
            ) { Text(stringResource(R.string.chat_retry)) }
        } else if (section.isEmpty && loading) {
            SectionSkeleton(stringResource(R.string.chat_loading_projects), rows = 4)
        } else if (section.isEmpty && tree?.value != null && projects?.value != null) {
            Text(stringResource(R.string.chat_empty_projects), Modifier.padding(16.dp))
        }
    }
    projectsSectionItems(key, scope, section, repoSuggestions, activeProjectId, connected, expandedSections, onToggleSection, sessions, chat, needs)
}

/**
 * Why a gateway cannot be reached, and Retry/Connect, or Allow when local network access is what it
 * lacks; [savedRows] when the rows below are the device's copy.
 */
@Composable
private fun GatewayOfflineRow(
    banner: ConnectionBanner,
    savedRows: Boolean,
    onReconnect: () -> Unit,
    onResume: () -> Unit = onReconnect,
    onAllowLocalNetwork: () -> Unit = {},
    onSignIn: () -> Unit = {},
) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(start = 4.dp, top = 2.dp, bottom = 2.dp).testTag("gateway-offline"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        when (banner) {
            ConnectionBanner.Paused, ConnectionBanner.Offline -> Icon(
                painterResource(if (banner == ConnectionBanner.Paused) R.drawable.ic_pause else R.drawable.ic_wifi_off),
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.size(16.dp),
            )
            is ConnectionBanner.Quiet, is ConnectionBanner.Escalated -> BusyRing(size = 14.dp)
            else -> Unit
        }
        Column(Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite }) {
            val message = when (banner) {
                ConnectionBanner.Paused -> stringResource(R.string.gateway_status_paused)
                ConnectionBanner.Offline -> stringResource(R.string.chat_no_internet)
                is ConnectionBanner.Quiet -> stringResource(if (banner.isConnecting) R.string.chat_connecting else R.string.chat_reconnecting)
                is ConnectionBanner.Escalated -> escalatedTitle(banner)
                ConnectionBanner.Disconnected -> stringResource(R.string.gateway_status_disconnected)
                ConnectionBanner.SignedOut -> stringResource(R.string.gateway_status_signed_out)
                is ConnectionBanner.Failed -> when {
                    banner.needsSignIn -> banner.message
                    banner.needsLocalNetwork -> stringResource(R.string.connection_needs_local_network)
                    else -> "Failed: ${banner.message}"
                }
                ConnectionBanner.Hidden -> null
            }
            if (message != null) {
                Text(
                    message,
                    color = if (banner is ConnectionBanner.Failed) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            if (banner is ConnectionBanner.Escalated) {
                escalatedDetail(banner)?.let { detail ->
                    Text(detail, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.labelSmall)
                }
            }
            if (savedRows) {
                Text(
                    stringResource(R.string.chat_offline_saved_rows),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        val action: Triple<String, Int, () -> Unit>? = when (banner) {
            ConnectionBanner.Paused -> Triple("gateway-resume", R.string.gateway_resume, onResume)
            ConnectionBanner.Disconnected -> Triple("gateway-retry", R.string.chat_connect, onReconnect)
            ConnectionBanner.SignedOut -> Triple("gateway-sign-in", R.string.gateway_sign_in, onSignIn)
            is ConnectionBanner.Failed -> when {
                banner.needsSignIn -> Triple("gateway-sign-in", R.string.gateway_sign_in, onSignIn)
                banner.needsLocalNetwork -> Triple(GATEWAY_ALLOW_LOCAL_NETWORK_TAG, R.string.connection_allow, onAllowLocalNetwork)
                else -> Triple("gateway-retry", R.string.chat_retry, onReconnect)
            }
            else -> null
        }
        if (action != null) {
            TextButton(onClick = action.third, modifier = Modifier.testTag(action.first)) {
                Text(stringResource(action.second))
            }
        }
    }
}

@Composable
private fun SidebarSectionToggle(title: String, count: Int?, expanded: Boolean, onClick: () -> Unit) {
    CollapsibleHeader(title = title, expanded = expanded, onToggle = onClick, count = count)
}

/**
 * A platform's chats, newest first: on its tab, or under its name in All while there is no tab
 * row. A cron run the platform's chat lists keys its own row: it also shows in Scheduled.
 */
private fun androidx.compose.foundation.lazy.LazyListScope.platformRowsItems(
    gatewayId: String,
    platform: PlatformRows,
    showHeader: Boolean,
    showsProfile: Boolean,
    sessions: State<Map<SessionRef, ChatSession>>,
    chat: ChatController,
    expandedSections: Set<String> = emptySet(),
    onToggleSection: (String) -> Unit = {},
    needs: Map<String, NeedsYou> = emptyMap(),
) {
    if (showHeader) {
        val closedKey = "gw-$gatewayId-platform-${platform.source}-closed"
        val open = closedKey !in expandedSections
        item(key = "gw-$gatewayId-platform-${platform.source}") {
            CollapsibleHeader(
                platform.label, open, { onToggleSection(closedKey) },
                count = platform.rows.size, modifier = Modifier.testTag("messaging-platform-${platform.source}"),
            )
        }
        if (!open) return
    }
    fun rowItem(row: MessagingRow) {
        val key = if (row.cronJob == null) {
            sessionRowKey(gatewayId, row.profile, row.session.sessionId)
        } else {
            "gw-$gatewayId-prof-${row.profile}-msg-${platform.source}-run-${row.deliveredChatId}-${row.deliveredThreadId}-${row.session.sessionId}"
        }
        item(key = key, contentType = SESSION_ROW) {
            val detail = remember(row, showsProfile) { messagingRowDetail(row, showsProfile) }
            RecentSessionRow(
                gatewayId = gatewayId, summary = row.session, sessions = sessions, subtitlePrefix = detail,
                needs = if (row.cronJob == null) needs[row.session.sessionId] else null, chat = chat,
            )
        }
    }
    if (!platform.grouped) {
        platform.rows.forEach(::rowItem)
        return
    }
    // macOS's grouping (`MessagingPlatformRows`): pinned chats, then Bot DMs, Groups, and Groups
    // with Topics, each topic under its group. Groups and topics start open, like macOS; the keys
    // in [expandedSections] that end in `-closed` are the ones the reader folded, and they persist
    // with the rest of the list's layout.
    platform.pinned.forEach(::rowItem)
    val shown = HashSet<String>()
    for ((profile, group) in platform.conversations) {
        val base = "gw-$gatewayId-prof-$profile-msg-${platform.source}-conv-${group.id}"
        val closedKey = "$base-closed"
        val open = closedKey !in expandedSections
        item(key = "$base-header") {
            CollapsibleHeader(
                title = group.title,
                expanded = open,
                onToggle = { onToggleSection(closedKey) },
                count = group.rows.size,
                modifier = Modifier.testTag("messaging-group-${group.id}"),
            )
        }
        if (!open) continue
        if (group.kind == MessagingGroupKind.FORUM_GROUP && group.topics.isNotEmpty()) {
            for (topic in group.topics) {
                val topicClosed = "$base-topic-${topic.id}-closed"
                val topicOpen = topicClosed !in expandedSections
                item(key = "$base-topic-${topic.id}-header") {
                    CollapsibleHeader(
                        title = topic.title,
                        expanded = topicOpen,
                        onToggle = { onToggleSection(topicClosed) },
                        count = topic.rows.size,
                        modifier = Modifier.testTag("messaging-topic-${group.id}-${topic.id}"),
                        nested = true,
                        leading = "#",
                        // Only a topic whose name Hermes can keep (Telegram, with its chat id).
                        trailing = topic.renameTarget(gatewayId, platform.source)?.let { target ->
                            { TopicActionsMenu(target, topic.title, chat) }
                        },
                    )
                }
                if (topicOpen) topic.rows.filter { shown.add(it.profile + "/" + it.session.sessionId + "/" + it.cronJob) }.forEach(::rowItem)
            }
        } else {
            group.rows.filter { shown.add(it.profile + "/" + it.session.sessionId + "/" + it.cronJob) }.forEach(::rowItem)
        }
    }
}

/** A forum topic header's menu (macOS: its context menu): Rename Topic…, in the usual rename dialog. */
@Composable
private fun TopicActionsMenu(target: TopicTarget, title: String, chat: ChatController) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { expanded = true }, modifier = Modifier.size(48.dp).testTag("topic-menu")) {
            Icon(Icons.Filled.MoreVert, contentDescription = stringResource(R.string.chat_row_actions, title))
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_topic_rename)) },
                modifier = Modifier.testTag("topic-rename"),
                onClick = {
                    expanded = false
                    chat.requestRenameTopic(target)
                },
            )
        }
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.cronSectionItems(
    keyPrefix: String,
    gatewayId: String,
    groups: List<CronJobGroup>,
    sessions: State<Map<SessionRef, ChatSession>>,
    chat: ChatController,
    needs: Map<String, NeedsYou>,
) {
    for (job in groups) {
        item(key = "$keyPrefix-job-${job.id}-header") {
            SidebarGroupHeader(title = job.name, count = job.runs.size)
        }
        for (run in job.runs) {
            item(key = sessionRowKey(gatewayId, run.profile, run.session.sessionId), contentType = SESSION_ROW) {
                val whenText = remember(run.session.title) { splitCronJobTitle(run.session.title.orEmpty()).`when` }
                RecentSessionRow(
                    gatewayId = gatewayId,
                    summary = run.session,
                    sessions = sessions,
                    titleOverride = whenText ?: run.session.title,
                    needs = needs[run.session.sessionId],
                    chat = chat,
                )
            }
        }
    }
}

/** A project's header in the Projects tab, as the list keys it. */
private fun projectRowKey(scope: ProfileScope, projectId: String) =
    "gw-${scope.gatewayId}-prof-${scope.profile}-projects-proj-$projectId"

/** In the list's expanded sections when the reader folded the project. */
private fun projectClosedKey(scope: ProfileScope, projectId: String) = "${projectRowKey(scope, projectId)}-closed"

private fun androidx.compose.foundation.lazy.LazyListScope.projectsSectionItems(
    keyPrefix: String,
    scope: ProfileScope,
    section: ProjectSidebar,
    repoSuggestions: List<DiscoveredRepo>,
    activeProjectId: String?,
    connected: Boolean,
    expandedSections: Set<String>,
    onToggleSection: (String) -> Unit,
    sessions: State<Map<SessionRef, ChatSession>>,
    chat: ChatController,
    needs: Map<String, NeedsYou>,
) {
    for (entry in section.entries) {
        val project = entry.project
        val key = projectRowKey(scope, project.id)
        val closedKey = projectClosedKey(scope, project.id)
        val open = closedKey !in expandedSections
        item(key = key) {
            ProjectRow(
                scope = scope,
                project = project,
                isActive = activeProjectId == project.id,
                isStored = entry.isStored,
                sessionCount = entry.sessionCount ?: entry.sessions?.size,
                expanded = open,
                chat = chat,
                onToggle = { onToggleSection(closedKey) },
            )
        }
        if (open) {
            if (entry.sessions?.isEmpty() == true) {
                item(key = "$key-empty") {
                    Text(
                        stringResource(R.string.chat_project_no_sessions),
                        Modifier.padding(start = 20.dp, bottom = 6.dp),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
            for (session in entry.sessions.orEmpty()) {
                item(key = "$key-session-${session.sessionId}", contentType = SESSION_ROW) {
                    Box(Modifier.padding(start = 16.dp)) {
                        RecentSessionRow(
                            gatewayId = scope.gatewayId, summary = session, sessions = sessions,
                            needs = needs[session.sessionId], chat = chat,
                        )
                    }
                }
            }
            if (entry.hasMore && connected) {
                item(key = "$key-older") {
                    TextButton(
                        onClick = { chat.loadOlderProjectSessions(scope, project.id) },
                        modifier = Modifier.padding(start = 16.dp).testTag("project-load-older"),
                    ) {
                        Text(stringResource(R.string.chat_project_load_older))
                    }
                }
            }
        }
    }
    if (connected) item(key = "$keyPrefix-repo-suggestions") {
        val repoCount = repoSuggestions.size
        val label = when (repoCount) {
            0 -> stringResource(R.string.chat_project_find_repos)
            else -> pluralStringResource(R.plurals.chat_project_repo_suggestions, repoCount, repoCount)
        }
        TextButton(
            onClick = { chat.launchRequestRepoReview(scope, rescan = repoCount == 0) },
            modifier = Modifier.padding(horizontal = 4.dp),
        ) {
            Text(label)
        }
    }
    if (section.archivedProjects.isNotEmpty()) {
        val key = "$keyPrefix-archived-header"
        val open = key in expandedSections
        item(key = key) {
            CollapsibleHeader(
                stringResource(R.string.chat_archived_projects), open,
                { onToggleSection(key) }, count = section.archivedProjects.size,
            )
        }
        if (!open) return
        for (archived in section.archivedProjects) {
            item(key = "$keyPrefix-archived-${archived.id}") {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = archived.name,
                        modifier = Modifier.weight(1f),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    TextButton(
                        onClick = { chat.launchSetProjectArchived(scope, archived.id, archived.name, false) },
                    ) {
                        Text(stringResource(R.string.chat_restore_project))
                    }
                }
            }
        }
    }
}

@Composable
private fun SidebarSectionHeader(title: String, modifier: Modifier = Modifier, accent: Boolean = false) {
    SectionLabel(title, modifier, accent = accent)
}

/** A cron job's name over its runs: a label, nested under Scheduled. */
@Composable
private fun SidebarGroupHeader(title: String, count: Int, modifier: Modifier = Modifier) {
    SectionLabel(title, modifier, count = count, nested = true)
}

@Composable
private fun ProjectRow(
    scope: ProfileScope,
    project: ProjectInfo,
    isActive: Boolean = false,
    isStored: Boolean = true,
    sessionCount: Int?,
    expanded: Boolean,
    chat: ChatController,
    onToggle: () -> Unit,
) {
    var menuExpanded by remember { mutableStateOf(false) }
    val name = project.name
    val path = project.primaryPath
    Box {
        Row(verticalAlignment = Alignment.CenterVertically) {
            CollapsibleHeader(
                name, expanded, onToggle, modifier = Modifier.weight(1f), count = sessionCount,
            )
            IconButton(onClick = { menuExpanded = true }) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = stringResource(R.string.chat_project_actions, name),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        DropdownMenu(
            expanded = menuExpanded,
            onDismissRequest = { menuExpanded = false },
        ) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_open_project)) },
                onClick = {
                    menuExpanded = false
                    chat.openProject(scope.gatewayId, scope.profile, project)
                },
            )
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_project_new_session)) },
                enabled = !path.isNullOrBlank(),
                onClick = {
                    menuExpanded = false
                    chat.newSession(scope.gatewayId, profile = scope.profile, cwd = path)
                },
            )
            if (isStored) {
                if (isActive) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.chat_project_clear_active)) },
                        onClick = {
                            menuExpanded = false
                            chat.launchSetActiveProject(scope, null)
                        },
                    )
                } else {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.chat_project_set_active)) },
                        onClick = {
                            menuExpanded = false
                            chat.launchSetActiveProject(scope, project.id)
                        },
                    )
                }
                HorizontalDivider()
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_project_rename)) },
                    onClick = {
                        menuExpanded = false
                        chat.requestRenameProject(scope, project.id, name)
                    },
                )
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_project_add_folder)) },
                    onClick = {
                        menuExpanded = false
                        chat.requestProjectEditor(ProjectEditorRequest.AddFolder(scope, project.id, name))
                    },
                )
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_project_folders)) },
                    onClick = {
                        menuExpanded = false
                        chat.requestProjectFolders(ProjectFoldersRequest(scope, project.id, name))
                    },
                )
                HorizontalDivider()
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_project_archive)) },
                    onClick = {
                        menuExpanded = false
                        chat.launchSetProjectArchived(scope, project.id, name, true)
                    },
                )
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_project_delete), color = MaterialTheme.colorScheme.error) },
                    onClick = {
                        menuExpanded = false
                        chat.requestConfirmation(PendingConfirmation.Action.DeleteProject(scope, project.id, name))
                    },
                )
            }
        }
    }
}

/**
 * One chat in the list. It takes no callbacks: the list rebuilds its item lambdas on every pass,
 * and an unchanged [summary] (the model keeps its object) then skips recomposition. [needs] is why
 * it is in Needs you (an unread dot, a working face, "Waiting for you"). Unread and pinned marks can
 * appear together. Opening the row marks it read ([ChatController.select]).
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun RecentSessionRow(
    gatewayId: String,
    summary: SessionSummary,
    sessions: State<Map<SessionRef, ChatSession>>,
    titleOverride: String? = null,
    subtitlePrefix: String? = null,
    needs: NeedsYou? = null,
    chat: ChatController,
) {
    val open = { chat.open(gatewayId, summary); Unit }
    val ref = remember(gatewayId, summary.sessionId) { SessionRef(gatewayId, summary.sessionId) }
    val session by remember(sessions, ref) {
        derivedStateOf(structuralEqualityPolicy()) { sessions.value[ref] }
    }
    val marks = session?.marks?.collectAsStateWithLifecycle()?.value
    // A chat that needs you shows one indicator for its reason: a chat waiting for you or running
    // shows that, not an unread dot as well.
    val unread = when (needs) {
        null -> marks?.unread ?: summary.unread
        NeedsYou.Unread -> true
        else -> false
    }
    val unreadLabel = if (unread) stringResource(R.string.chat_unread) else null
    val pinnedLabel = if (summary.pinned) stringResource(R.string.chat_pinned) else null
    val rowStatus = listOfNotNull(unreadLabel, pinnedLabel).joinToString(", ")
    var menuExpanded by remember { mutableStateOf(false) }
    val resolvedTitle = titleOverride?.takeUnless { it.isBlank() }
        ?: marks?.title?.takeUnless { it.isBlank() }
        ?: summary.title?.takeUnless { it.isBlank() }
        ?: stringResource(R.string.chat_untitled)

    // While the list chooses chats to archive a tap ticks the row instead of opening it, and the
    // row's menu is out of the way; a row this list does not offer for it is inert.
    val picking = LocalChatSelectionUi.current
    val pickTarget = if (picking != null) chat.target(ref, summary.profile, summary.title) else null
    val pickable = picking != null && pickTarget != null && pickTarget.selectionKey in picking.selectable
    val ticked = picking != null && pickTarget != null && picking.selection.has(pickTarget)
    val refusal = if (picking != null && pickTarget != null) picking.selection.failures[pickTarget.selectionKey] else null

    Box {
        Surface(
            shape = MaterialTheme.shapes.medium,
            modifier = Modifier
                .fillMaxWidth()
                .then(if (rowStatus.isEmpty()) Modifier else Modifier.semantics { contentDescription = rowStatus })
                .then(
                    when {
                        picking == null -> Modifier.combinedClickable(
                            onClick = open,
                            // The same menu as the actions button; TalkBack offers it by this name.
                            onLongClickLabel = stringResource(R.string.chat_session_actions),
                            onLongClick = { menuExpanded = true },
                        )
                        pickable -> Modifier.toggleable(
                            value = ticked, enabled = !picking.selection.archiving, role = Role.Checkbox,
                        ) { pickTarget?.let(picking.toggle) }
                        else -> Modifier.alpha(0.5f)
                    },
                ),
        ) {
            Box {
                Row(
                    modifier = Modifier.fillMaxWidth().heightIn(min = 68.dp)
                        .padding(start = 12.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (pickable) {
                        // The whole row is the control; the box itself only draws its state.
                        Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) {
                            Checkbox(checked = ticked, onCheckedChange = null, enabled = picking?.selection?.archiving != true)
                        }
                    }
                    val running = needs == NeedsYou.Running
                    val status = BotRowStatus(
                        working = running,
                        needsYou = needs == NeedsYou.Waiting,
                        unread = unread,
                        error = marks?.error == true,
                    )
                    val mark = chatRowMark(summary.profile, summary.source, status, false)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            val inline = Modifier.padding(top = 4.dp)
                            if (!pickable) when (mark) {
                                ChatRowMark.FACE -> {
                                    val bots by chat.bots.collectAsStateWithLifecycle()
                                    val owner = remember(ref, summary.profile, bots.rosters, bots.chats) {
                                        chat.botForChat(ref) ?: ownerBot(gatewayId, summary.profile, bots.rosters[gatewayId]?.value)
                                    }
                                    val runningLabel = stringResource(R.string.chat_running)
                                    BotMark(owner, 16.dp,
                                        if (running) inline.semantics {
                                            contentDescription = runningLabel
                                            progressBarRangeInfo = androidx.compose.ui.semantics.ProgressBarRangeInfo.Indeterminate
                                        }.testTag("needs-you-running") else inline.testTag("chat-row-face"),
                                        status = status)
                                }
                                ChatRowMark.CALENDAR -> Icon(Icons.Filled.DateRange, null, inline.size(16.dp))
                                ChatRowMark.MAIL -> Icon(Icons.Filled.Email, null, inline.size(16.dp))
                                ChatRowMark.PLAIN -> Unit
                            }
                            Text(
                                resolvedTitle, maxLines = 2, overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.titleMedium,
                                modifier = Modifier.testTag("chat-row-title"),
                            )
                        }
                        // Its platform moved on to a newer chat: this one takes no more messages.
                        if (summary.ended) {
                            Text(
                                stringResource(R.string.chat_closed),
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.testTag("chat-row-closed"),
                            )
                        }
                        // The gateway refused this one when Archive last ran: it stays ticked to be tried again.
                        if (refusal != null) {
                            Text(
                                stringResource(R.string.chat_selection_row_failed, refusal),
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.error,
                                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                            )
                        }
                        val detail = remember(subtitlePrefix, summary.preview, resolvedTitle) {
                            summary.preview?.trim()?.takeUnless { it.isBlank() || it == resolvedTitle.trim() }
                                ?: subtitlePrefix?.takeUnless { it.isBlank() }
                        }
                        if (detail != null) {
                            Text(
                                text = detail, maxLines = 1, overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        // The widest mark goes under the text, where a narrow row has room for it.
                        if (needs == NeedsYou.Waiting) WaitingForYouChip()
                    }
                    val relativeTime = remember(summary.updatedAt, summary.startedAt) {
                        relativeSessionTime(summary.updatedAt, summary.startedAt)
                    }
                    if (needs == NeedsYou.Running || summary.pinned || relativeTime != null) {
                        Row(
                            Modifier.widthIn(max = 104.dp),
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (summary.pinned) {
                                Icon(
                                    painterResource(R.drawable.ic_chat_pin), contentDescription = null,
                                    modifier = Modifier.size(14.dp), tint = MaterialTheme.colorScheme.primary,
                                )
                            }
                            if ((mark == ChatRowMark.CALENDAR || mark == ChatRowMark.MAIL) && needs == NeedsYou.Running) RunningSpinner()
                            relativeTime?.let {
                                Text(
                                    it.toString(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                    if (picking == null) {
                        IconButton(onClick = { menuExpanded = true }) {
                            Icon(
                                Icons.Filled.MoreVert,
                                contentDescription = stringResource(R.string.chat_row_actions, resolvedTitle),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    } else {
                        Spacer(Modifier.size(8.dp))
                    }
                }
                if (unread) {
                    Box(Modifier.align(Alignment.TopStart).padding(start = 3.dp, top = 17.dp)) {
                        UnreadDot()
                    }
                }
            }
        }
        if (menuExpanded && picking == null) {
            SessionActionsDropdownMenu(
                chat = chat,
                target = chat.target(ref, summary.profile, summary.title),
                archived = summary.archived,
                expanded = true,
                onDismiss = { menuExpanded = false },
            )
        }
    }
}

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun MoveProjectSheet(
    target: SessionTarget,
    sessionIds: List<String>,
    tree: tech.route.angelos.android.core.ProjectTree?,
    error: String?,
    close: () -> Unit,
    onRetry: (() -> Unit)? = null,
    move: (tech.route.angelos.android.core.ProjectNode) -> Unit,
) {
    var query by rememberSaveable(target.ref) { mutableStateOf("") }
    val choices = remember(tree, sessionIds, query) {
        tree?.let { tech.route.angelos.android.core.moveProjectChoices(it.projects, sessionIds, query) }.orEmpty()
    }
    androidx.compose.material3.ModalBottomSheet(
        onDismissRequest = close,
        sheetState = androidx.compose.material3.rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(stringResource(R.string.chat_move_to_project), style = MaterialTheme.typography.titleLarge)
            Text(target.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
            OutlinedTextField(query, { query = it }, singleLine = true,
                leadingIcon = { Icon(Icons.Filled.Search, null) }, placeholder = { Text(stringResource(R.string.chat_move_search_projects)) },
                modifier = Modifier.fillMaxWidth().testTag("move-search"))
            if (tree == null) {
                Text(error ?: stringResource(R.string.chat_move_loading_projects))
                if (error != null && onRetry != null) {
                    TextButton(onClick = onRetry) { Text(stringResource(R.string.chat_retry)) }
                }
            }
            LazyColumn(Modifier.weight(1f, fill = false)) {
                items(choices, key = { it.project.id }) { choice ->
                    val project = choice.project
                    val fill = if (choice.current) MaterialTheme.colorScheme.secondaryContainer else MaterialTheme.colorScheme.surface
                    Row(Modifier.fillMaxWidth().background(fill).clickable {
                        if (choice.current) close() else move(project)
                    }.padding(12.dp), verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (project.isNoProject) Icon(Icons.Filled.Close, null)
                        else Icon(painterResource(R.drawable.ic_sidebar_folder), null)
                        Column(Modifier.weight(1f)) {
                            Text(project.label)
                            if (!project.isNoProject) Text(project.path.orEmpty(), fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        if (choice.current) Icon(Icons.Filled.Check, stringResource(R.string.chat_move_current_project))
                    }
                }
            }
            TextButton(onClick = close, modifier = Modifier.align(Alignment.End)) { Text(stringResource(R.string.chat_cancel)) }
        }
    }
}

@Composable
private fun SessionActionsDropdownMenu(
    chat: ChatController,
    target: SessionTarget,
    archived: Boolean,
    expanded: Boolean,
    onDismiss: () -> Unit,
    includePalette: Boolean = false,
    /** The chat's own menu: its Workspace (inside ⋯ on phones). */
    onWorkspace: (() -> Unit)? = null,
    /** The chat's own "Show reasoning" (core rule R14), once read; [onShowReasoning] sets it. */
    showReasoning: Boolean? = null,
    onShowReasoning: ((Boolean) -> Unit)? = null,
    /**
     * The chat's own menu opens the context and usage sheet, with the figures the chip would show:
     * on a phone the pills row has no room for the chip.
     */
    onContext: (() -> Unit)? = null,
    contextFigures: String? = null,
) {
    if (!expanded) return
    val busySessions by chat.busySessions.collectAsStateWithLifecycle()
    val sessions by chat.sessions.collectAsStateWithLifecycle()
    val busy = target.ref in busySessions
    val hasRest = chat.hasRestAccess(target.ref.gatewayId)
    val pinned = chat.isPinned(target.ref)
    val unread = chat.isMarkedUnread(target.ref)
    val scope = ProfileScope(target.ref.gatewayId, target.profile)
    val trees by chat.projectTrees.collectAsStateWithLifecycle()
    LaunchedEffect(chat, scope) { chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects).join() }
    var pickingProject by remember(target.ref) { mutableStateOf(false) }
    if (pickingProject) {
        val tree = trees[scope]
        val sessionIds = listOfNotNull(target.ref.sessionId, sessions[target.ref]?.storedSessionId)
        MoveProjectSheet(
            target = target,
            sessionIds = sessionIds,
            tree = tree?.value,
            error = tree?.error,
            close = onDismiss,
            onRetry = { chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects) },
        ) { project ->
            onDismiss()
            chat.launchMove(target, project)
        }
        return
    }
    // Never from a cached copy: the gateway may have turns since, and Rewind removes everything after its row.
    val rewindCandidate = sessions[target.ref]?.transcript?.value?.takeUnless { it.cached }?.entries
        ?.filterIsInstance<ChatMessage>()
        ?.lastOrNull { it.role == ChatMessage.Role.User && it.rowId != null }

    DropdownMenu(
        expanded = expanded,
        onDismissRequest = onDismiss,
    ) {
        if (includePalette) PaletteMenuItem(chat, onDismiss)
        if (onWorkspace != null) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_workspace)) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_mono_panel), null, Modifier.size(18.dp)) },
                modifier = Modifier.testTag("menu-workspace"),
                onClick = {
                    onDismiss()
                    onWorkspace()
                },
            )
        }
        if (onShowReasoning != null) {
            val label = stringResource(R.string.chat_menu_show_reasoning)
            DropdownMenuItem(
                text = { Text(label) },
                trailingIcon = {
                    Checkbox(checked = showReasoning == true, onCheckedChange = null, enabled = showReasoning != null)
                },
                enabled = showReasoning != null && !busy,
                modifier = Modifier
                    .testTag("menu-show-reasoning")
                    .semantics { toggleableState = ToggleableState(showReasoning == true) },
                onClick = {
                    onDismiss()
                    showReasoning?.let { onShowReasoning(!it) }
                },
            )
        }
        if (onContext != null) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_context_and_usage)) },
                trailingIcon = contextFigures?.let { figures ->
                    {
                        Text(
                            figures,
                            style = MaterialTheme.typography.labelMedium.copy(textDirection = TextDirection.Ltr),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("menu-context-figures"),
                        )
                    }
                },
                modifier = Modifier.testTag("menu-context"),
                onClick = {
                    onDismiss()
                    onContext()
                },
            )
        }
        DropdownMenuItem(
            text = { Text("Rename…") },
            enabled = !busy,
            onClick = {
                onDismiss()
                chat.requestRename(target)
            },
        )
        DropdownMenuItem(
            text = { Text(if (pinned) "Unpin" else "Pin") },
            enabled = !busy && hasRest,
            onClick = {
                onDismiss()
                chat.setPinned(target.ref.gatewayId, target.ref.sessionId, target.profile, !pinned)
            },
        )
        DropdownMenuItem(
            text = { Text(if (unread) "Mark as Read" else "Mark as Unread") },
            enabled = !busy && (hasRest || (unread && chat.sidebarRow(target.ref)?.unread != true)),
            onClick = {
                onDismiss()
                chat.setUnreadMark(target.ref.gatewayId, target.ref.sessionId, target.profile, !unread)
            },
        )
        HorizontalDivider()
        DropdownMenuItem(
            text = { Text("Branch") },
            enabled = !busy,
            onClick = {
                onDismiss()
                chat.launchBranch(target)
            },
        )
        DropdownMenuItem(
            text = { Text("Compress Context…") },
            enabled = !busy,
            onClick = {
                onDismiss()
                chat.requestConfirmation(PendingConfirmation.Action.Compress(target))
            },
        )
        DropdownMenuItem(
            text = { Text("Undo Last Turn…") },
            enabled = !busy,
            onClick = {
                onDismiss()
                chat.requestConfirmation(PendingConfirmation.Action.Undo(target))
            },
        )
        val rewindRowId = rewindCandidate?.rowId
        if (rewindCandidate != null && rewindRowId != null) {
            DropdownMenuItem(
                text = { Text("Rewind…") },
                enabled = !busy,
                onClick = {
                    onDismiss()
                    chat.requestConfirmation(
                        PendingConfirmation.Action.Rewind(
                            target = target,
                            rowId = rewindRowId,
                            preview = rewindCandidate.text.take(60),
                        ),
                    )
                },
            )
        }
        DropdownMenuItem(
            text = { Text("Move to project…") },
            enabled = !busy,
            onClick = { pickingProject = true },
        )
        DropdownMenuItem(
            text = { Text("Export…") },
            enabled = !busy && hasRest,
            onClick = {
                onDismiss()
                chat.launchExport(target)
            },
        )
        HorizontalDivider()
        if (archived) {
            DropdownMenuItem(
                text = { Text("Restore from Archive") },
                enabled = !busy,
                onClick = {
                    onDismiss()
                    chat.launchSetArchived(target, false)
                },
            )
        } else {
            DropdownMenuItem(
                text = { Text("Archive") },
                enabled = !busy,
                onClick = {
                    onDismiss()
                    chat.launchSetArchived(target, true)
                },
            )
        }
        DropdownMenuItem(
            text = { Text("Delete…", color = MaterialTheme.colorScheme.error) },
            enabled = !busy,
            onClick = {
                onDismiss()
                chat.requestConfirmation(PendingConfirmation.Action.DeleteSession(target))
            },
        )
    }
}

@Composable
internal fun ChatFeedbackBanners(chat: ChatController) {
    val lastError by chat.lastError.collectAsStateWithLifecycle()
    val lastNotice by chat.lastNotice.collectAsStateWithLifecycle()

    lastError?.let { error ->
        Card(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
            colors = CardDefaults.cardColors(
                containerColor = MaterialTheme.colorScheme.errorContainer,
                contentColor = MaterialTheme.colorScheme.onErrorContainer,
            ),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(error, modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodySmall)
                TextButton(onClick = { chat.clearError() }) {
                    Text("Dismiss")
                }
            }
        }
    }
    // A prompt in another chat is the top toast's notice now ([PromptNoticeToast]);
    // the model still keeps its banner for the notifications that withdraw it.
    lastNotice?.let { notice ->
        val informational = tech.route.angelos.android.model.AppNoticeStyle.classify(notice) ==
            tech.route.angelos.android.model.AppNoticeStyle.Info
        Card(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
            colors = CardDefaults.cardColors(
                containerColor = if (informational) MaterialTheme.colorScheme.surfaceVariant else MaterialTheme.colorScheme.secondaryContainer,
                contentColor = if (informational) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSecondaryContainer,
            ),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(notice, modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodySmall)
                TextButton(onClick = { chat.clearNotice() }) {
                    Text("Dismiss")
                }
            }
        }
    }
}

/** Opens the command palette by touch; Ctrl+K does the same on a hardware keyboard. */
@Composable
internal fun CommandPaletteButton(chat: ChatController) {
    IconButton(onClick = { chat.presentCommandPalette() }, modifier = Modifier.testTag("open-command-palette")) {
        Icon(Icons.Filled.Search, contentDescription = "Command palette")
    }
}

@Composable
private fun PaletteMenuItem(chat: ChatController, onDismiss: () -> Unit) {
    DropdownMenuItem(
        text = { Text(stringResource(R.string.chat_command_palette)) },
        modifier = Modifier.testTag("open-command-palette"),
        onClick = {
            onDismiss()
            chat.presentCommandPalette()
        },
    )
}

@Composable
internal fun ChatActionDialogs(
    gateways: List<GatewayConfig>,
    chat: ChatController,
    archivedGateways: List<GatewayConfig> = gateways,
) {
    val pendingConfirmation by chat.pendingConfirmation.collectAsStateWithLifecycle()
    val renameRequest by chat.renameRequest.collectAsStateWithLifecycle()
    val projectEditor by chat.projectEditor.collectAsStateWithLifecycle()
    val projectFolders by chat.projectFolders.collectAsStateWithLifecycle()
    val repoReview by chat.repoReview.collectAsStateWithLifecycle()
    val archivedChatsShown by chat.archivedChatsShown.collectAsStateWithLifecycle()

    pendingConfirmation?.let { confirmation ->
        ConfirmActionDialog(
            confirmation = confirmation,
            onConfirm = { focus -> chat.launchConfirm(confirmation, focus) },
            onDismiss = { chat.dismissConfirmation() },
        )
    }

    renameRequest?.let { request ->
        RenameDialog(request = request, chat = chat)
    }

    projectEditor?.let { request ->
        ProjectEditorDialog(request = request, gateways = gateways, chat = chat)
    }

    projectFolders?.let { request ->
        ProjectFoldersDialog(request = request, gateways = gateways, chat = chat)
    }

    repoReview?.let { request ->
        RepoReviewDialog(request = request, gateways = gateways, chat = chat)
    }

    if (archivedChatsShown) {
        ArchivedChatsDialog(gateways = archivedGateways, chat = chat)
    }
}

/**
 * Confirmation dialog for session and project actions (`SessionSheets.swift:71-109`).
 *
 * Safety rule (`testReturnConfirmsOnlyNonDestructiveActions`): pressing Enter on a hardware keyboard
 * confirms ONLY when `confirmation.returnConfirms` is true (non-destructive actions such as Compress).
 * Destructive actions consume Enter without confirming and require an explicit tap on the confirm button.
 */
@Composable
internal fun ConfirmActionDialog(
    confirmation: PendingConfirmation,
    onConfirm: (String?) -> Unit,
    onDismiss: () -> Unit,
) {
    var focus by remember(confirmation.id) { mutableStateOf("") }

    val keyGuardModifier = Modifier.onPreviewKeyEvent { event ->
        if (event.key == Key.Enter || event.key == Key.NumPadEnter) {
            if (confirmation.returnConfirms && event.type == KeyEventType.KeyUp) {
                onConfirm(focus.takeIf { confirmation.acceptsFocus })
            }
            // Always consume Enter so default focus can never trigger a destructive confirm button.
            true
        } else {
            false
        }
    }

    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
        modifier = keyGuardModifier.fillMaxWidth(0.9f).testTag("confirm-action-dialog"),
        title = { Text(confirmation.heading) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(confirmation.message)
                if (confirmation.acceptsFocus) {
                    OutlinedTextField(
                        value = focus,
                        onValueChange = { focus = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("Focus (optional)") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(
                            onDone = {
                                if (confirmation.returnConfirms) {
                                    onConfirm(focus)
                                }
                            },
                        ),
                    )
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { onConfirm(focus.takeIf { confirmation.acceptsFocus }) },
                colors = if (confirmation.isDestructive) {
                    ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    )
                } else {
                    ButtonDefaults.buttonColors()
                },
            ) {
                Text(confirmation.confirmLabel)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("Cancel")
            }
        },
    )
}

@Composable
private fun RenameDialog(request: RenameRequest, chat: ChatController) {
    var name by remember(request.id) { mutableStateOf(request.current) }
    var saving by remember(request.id) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val isProject = request is RenameRequest.Project

    AngelosAlertDialog(
        onDismissRequest = { if (!saving) chat.dismissRename() },
        title = { Text(request.heading) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Title") },
                    enabled = !saving,
                    singleLine = true,
                )
                if (request is RenameRequest.Session) {
                    Text(
                        "Leave it empty to clear the title; the gateway names the session again.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else if (request is RenameRequest.Topic) {
                    Text(
                        stringResource(R.string.chat_topic_rename_hint),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("rename-topic-hint"),
                    )
                }
            }
        },
        confirmButton = {
            Button(
                enabled = !saving && (!isProject || name.trim().isNotEmpty()),
                onClick = {
                    saving = true
                    scope.launch {
                        chat.commitRename(request, name)
                        saving = false
                    }
                },
            ) {
                Text("Save")
            }
        },
        dismissButton = {
            TextButton(
                enabled = !saving,
                onClick = { chat.dismissRename() },
            ) {
                Text("Cancel")
            }
        },
    )
}

@Composable
private fun ProjectEditorDialog(
    request: ProjectEditorRequest,
    gateways: List<GatewayConfig>,
    chat: ChatController,
) {
    var name by remember(request.id) { mutableStateOf("") }
    var path by remember(request.id) { mutableStateOf("") }
    var makeActive by remember(request.id) { mutableStateOf(true) }
    var primary by remember(request.id) { mutableStateOf(false) }
    var saving by remember(request.id) { mutableStateOf(false) }
    val coroutineScope = rememberCoroutineScope()
    val gatewayName = gateways.firstOrNull { it.id == request.scope.gatewayId }?.name ?: request.scope.gatewayId

    val heading = when (request) {
        is ProjectEditorRequest.Create -> "New Project"
        is ProjectEditorRequest.AddFolder -> "Add a Folder to “${request.name}”"
    }
    val saveLabel = when (request) {
        is ProjectEditorRequest.Create -> "Create"
        is ProjectEditorRequest.AddFolder -> "Add Folder"
    }
    val valid = when (request) {
        is ProjectEditorRequest.Create -> name.trim().isNotEmpty()
        is ProjectEditorRequest.AddFolder -> path.trim().isNotEmpty()
    }

    AngelosAlertDialog(
        onDismissRequest = { if (!saving) chat.dismissProjectEditor() },
        title = { Text(heading) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    "On $gatewayName · profile ${request.scope.profile}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (request is ProjectEditorRequest.Create) {
                    OutlinedTextField(
                        value = name,
                        onValueChange = { name = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("Name") },
                        enabled = !saving,
                        singleLine = true,
                    )
                }
                OutlinedTextField(
                    value = path,
                    onValueChange = { path = it },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Folder on the gateway host") },
                    placeholder = { Text("/home/me/code/app") },
                    enabled = !saving,
                    singleLine = true,
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        if (request is ProjectEditorRequest.Create) {
                            "Make it the active project"
                        } else {
                            "Make it the primary folder"
                        },
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Switch(
                        checked = if (request is ProjectEditorRequest.Create) makeActive else primary,
                        onCheckedChange = {
                            if (request is ProjectEditorRequest.Create) makeActive = it else primary = it
                        },
                        enabled = !saving,
                    )
                }
            }
        },
        confirmButton = {
            Button(
                enabled = !saving && valid,
                onClick = {
                    saving = true
                    val trimmedPath = path.trim()
                    coroutineScope.launch {
                        val done = when (request) {
                            is ProjectEditorRequest.Create ->
                                chat.createProject(request.scope, name.trim(), trimmedPath, makeActive)
                            is ProjectEditorRequest.AddFolder ->
                                chat.addProjectFolder(request.scope, request.projectId, trimmedPath, primary)
                        }
                        saving = false
                        if (done) chat.dismissProjectEditor()
                    }
                },
            ) {
                Text(saveLabel)
            }
        },
        dismissButton = {
            TextButton(
                enabled = !saving,
                onClick = { chat.dismissProjectEditor() },
            ) {
                Text("Cancel")
            }
        },
    )
}

@Composable
private fun ProjectFoldersDialog(
    request: ProjectFoldersRequest,
    gateways: List<GatewayConfig>,
    chat: ChatController,
) {
    val storedProjects by chat.storedProjects.collectAsStateWithLifecycle()
    val state = storedProjects[request.scope]
    val project = state?.value?.firstOrNull { it.id == request.projectId }
    val gatewayName = gateways.firstOrNull { it.id == request.scope.gatewayId }?.name ?: request.scope.gatewayId

    LaunchedEffect(request.id) {
        chat.refreshStoredProjects(request.scope)
    }

    AngelosAlertDialog(
        onDismissRequest = { chat.dismissProjectFolders() },
        title = { Text("Folders of “${request.name}”") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    "Paths on $gatewayName · profile ${request.scope.profile}. Removing a folder only takes it out of the project; nothing on disk changes.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                when (state) {
                    null, is LoadState.Loading -> SectionSkeleton("Reading the project…")
                    is LoadState.Failed -> {
                        Text(state.message, color = MaterialTheme.colorScheme.error)
                    }
                    is LoadState.Loaded -> {
                        if (project == null) {
                            Text("This project is no longer on the gateway.")
                        } else if (project.folders.isEmpty()) {
                            Text("No folders yet. Add one to start sessions in it.")
                        } else {
                            for (folder in project.folders) {
                                val isPrimary = folder == project.primaryPath
                                Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        horizontalArrangement = Arrangement.SpaceBetween,
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Text(
                                            text = folder,
                                            modifier = Modifier.weight(1f),
                                            style = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        if (isPrimary) {
                                            Text(
                                                "primary",
                                                modifier = Modifier.padding(start = 6.dp),
                                                style = MaterialTheme.typography.labelSmall,
                                                color = MaterialTheme.colorScheme.primary,
                                            )
                                        }
                                    }
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        if (!isPrimary) {
                                            TextButton(
                                                onClick = {
                                                    chat.launchSetPrimaryProjectFolder(
                                                        request.scope, request.projectId, folder,
                                                    )
                                                },
                                            ) {
                                                Text("Make Primary")
                                            }
                                        }
                                        TextButton(
                                            onClick = {
                                                chat.launchRemoveProjectFolder(
                                                    request.scope, request.projectId, folder,
                                                )
                                            },
                                        ) {
                                            Text("Remove", color = MaterialTheme.colorScheme.error)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { chat.dismissProjectFolders() }) {
                Text("Done")
            }
        },
        dismissButton = {
            TextButton(
                onClick = {
                    chat.dismissProjectFolders()
                    chat.requestProjectEditor(
                        ProjectEditorRequest.AddFolder(request.scope, request.projectId, request.name),
                    )
                },
            ) {
                Text("Add Folder…")
            }
        },
    )
}

@Composable
private fun RepoReviewDialog(
    request: RepoReviewRequest,
    gateways: List<GatewayConfig>,
    chat: ChatController,
) {
    val repoSuggestions by chat.repoSuggestions.collectAsStateWithLifecycle()
    val repos = repoSuggestions[request.scope].orEmpty()
    var picked by remember(request.id, repos) { mutableStateOf(repos.map { it.root }.toSet()) }
    var working by remember(request.id) { mutableStateOf(false) }
    val coroutineScope = rememberCoroutineScope()
    val gatewayName = gateways.firstOrNull { it.id == request.scope.gatewayId }?.name ?: request.scope.gatewayId

    AngelosAlertDialog(
        onDismissRequest = { if (!working) chat.dismissRepoReview() },
        title = { Text("Git repos found") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    "On $gatewayName · profile ${request.scope.profile}. Adding one makes a project you can rename, archive or delete. Repos you leave unticked are not offered again.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (repos.isEmpty()) {
                    Text(
                        "No new repos. Everything the gateway found is already a project or was turned down.",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                } else {
                    for (repo in repos) {
                        val isPicked = repo.root in picked
                        Row(
                            modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Checkbox(
                                checked = isPicked,
                                enabled = !working,
                                onCheckedChange = { checked ->
                                    picked = if (checked) picked + repo.root else picked - repo.root
                                },
                            )
                            Column(Modifier.weight(1f)) {
                                Text(
                                    text = repo.label.ifEmpty { repo.root },
                                    style = MaterialTheme.typography.bodyMedium,
                                )
                                Text(
                                    text = repo.root,
                                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            if (repo.sessions > 0u) {
                                Text(
                                    text = "${repo.sessions} chats",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
                TextButton(
                    enabled = !working,
                    onClick = { chat.launchScanRepos(request.scope) },
                ) {
                    Text("Scan Again")
                }
            }
        },
        confirmButton = {
            Button(
                enabled = !working && picked.isNotEmpty(),
                onClick = {
                    working = true
                    coroutineScope.launch {
                        val chosen = repos.filter { it.root in picked }
                        val skipped = repos.filter { it.root !in picked }
                        chat.addRepoProjects(request.scope, chosen, skipped)
                        working = false
                        chat.dismissRepoReview()
                    }
                },
            ) {
                Text(if (picked.isEmpty()) "Add" else "Add ${picked.size}")
            }
        },
        dismissButton = {
            TextButton(
                enabled = !working,
                onClick = { chat.dismissRepoReview() },
            ) {
                Text("Close")
            }
        },
    )
}

@Composable
private fun ArchivedChatsDialog(
    gateways: List<GatewayConfig>,
    chat: ChatController,
) {
    val archivedChats by chat.archivedChats.collectAsStateWithLifecycle()
    val archivedDeletion by chat.archivedDeletion.collectAsStateWithLifecycle()
    val busySessions by chat.busySessions.collectAsStateWithLifecycle()
    val recent by chat.recent.collectAsStateWithLifecycle()
    val scopes = remember(gateways, recent) { chat.archivedChatScopes }
    LaunchedEffect(scopes) {
        for (scope in scopes) {
            if (chat.archivedChats.value[scope] == null) chat.launchLoadArchivedChats(scope)
        }
    }

    archivedDeletion?.let { target ->
        val dialogFocusRequester = remember { FocusRequester() }
        LaunchedEffect(target) {
            runCatching { dialogFocusRequester.requestFocus() }
        }
        AngelosAlertDialog(
            onDismissRequest = { chat.dismissArchivedDeletion() },
            modifier = Modifier
                .onPreviewKeyEvent { event ->
                    event.key == Key.Enter || event.key == Key.NumPadEnter
                }
                .focusRequester(dialogFocusRequester)
                .focusable(),
            title = { Text(chat.archivedDeletionQuestion(target)) },
            confirmButton = {
                Button(
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
                    onClick = { chat.launchConfirmArchivedDeletion(target) },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { chat.dismissArchivedDeletion() }) {
                    Text("Cancel")
                }
            },
        )
        return
    }

    AngelosAlertDialog(
        onDismissRequest = { chat.hideArchivedChats() },
        title = {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Archived Chats")
                TextButton(onClick = { chat.launchReloadArchivedChats() }) {
                    Text("Refresh")
                }
            }
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth().heightIn(max = 420.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    "Archived chats are hidden from the sidebar but keep all their messages.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (scopes.isEmpty()) {
                    Text("Connect a gateway to see its archived chats.")
                } else {
                    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        for (scope in scopes) {
                            val gwName = gateways.firstOrNull { it.id == scope.gatewayId }?.name ?: scope.gatewayId
                            item(key = "arch-header-${scope.id}") {
                                Text(
                                    text = "$gwName · ${scope.profile}",
                                    style = MaterialTheme.typography.titleSmall,
                                    color = MaterialTheme.colorScheme.primary,
                                )
                            }
                            when (val state = archivedChats[scope]) {
                                null, is LoadState.Loading -> {
                                    item(key = "arch-loading-${scope.id}") { SectionSkeleton("Loading archived chats…") }
                                }
                                is LoadState.Failed -> {
                                    item(key = "arch-failed-${scope.id}") {
                                        Column {
                                            Text(
                                                "Could not load archived chats: ${state.message}",
                                                color = MaterialTheme.colorScheme.error,
                                                style = MaterialTheme.typography.bodySmall,
                                            )
                                            TextButton(onClick = { chat.launchLoadArchivedChats(scope) }) {
                                                Text(stringResource(R.string.chat_retry))
                                            }
                                        }
                                    }
                                }
                                is LoadState.Loaded -> {
                                    val rows = state.value
                                    if (rows.isEmpty()) {
                                        item(key = "arch-empty-${scope.id}") {
                                            Column {
                                                Text("Nothing archived", style = MaterialTheme.typography.bodyMedium)
                                                Text(
                                                    "Archive a chat to hide it here.",
                                                    style = MaterialTheme.typography.bodySmall,
                                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                )
                                            }
                                        }
                                    } else {
                                        items(rows, key = { "arch-row-${scope.id}-${it.sessionId}" }) { row ->
                                            val target = chat.archivedChatTarget(row, scope)
                                            val busy = target.ref in busySessions
                                            Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                                                Text(
                                                    text = target.title,
                                                    style = MaterialTheme.typography.titleSmall,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                                if (!row.preview.isNullOrBlank()) {
                                                    Text(
                                                        text = row.preview!!,
                                                        style = MaterialTheme.typography.bodySmall,
                                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                        maxLines = 2,
                                                        overflow = TextOverflow.Ellipsis,
                                                    )
                                                }
                                                Row(
                                                    modifier = Modifier.fillMaxWidth(),
                                                    horizontalArrangement = Arrangement.SpaceBetween,
                                                    verticalAlignment = Alignment.CenterVertically,
                                                ) {
                                                    Text(
                                                        text = if (row.messageCount == 1u) "1 message" else "${row.messageCount} messages",
                                                        style = MaterialTheme.typography.labelSmall,
                                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                    )
                                                    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                                                        TextButton(
                                                            enabled = !busy,
                                                            onClick = { chat.launchRestoreArchivedChat(row, scope) },
                                                        ) {
                                                            Text("Unarchive")
                                                        }
                                                        TextButton(
                                                            enabled = !busy,
                                                            onClick = { chat.requestDeleteArchivedChat(row, scope) },
                                                        ) {
                                                            Text("Delete", color = MaterialTheme.colorScheme.error)
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { chat.hideArchivedChats() }) {
                Text("Done")
            }
        },
    )
}

/**
 * One chat. While its gateway connects or reconnects, the history waits under the skeleton or the
 * cached copy with a quiet "Reconnecting…" line ([ChatTranscript.reconnecting]); only a gateway
 * that failed or was disconnected shows the offline banner, with Retry ([onReconnect]).
 */
@Composable
internal fun ChatScreen(
    session: ChatSession,
    chat: ChatController,
    connection: ConnectionState,
    onReconnect: () -> Unit = {},
    onResume: () -> Unit = onReconnect,
    paused: Boolean = false,
    isOnline: Boolean = true,
    connectionTiming: ConnectionTiming? = null,
    nowMs: () -> Long = { System.currentTimeMillis() },
    transportHint: ConnectionBanner.TransportHint? = null,
    localNetworkMissing: Boolean = false,
    onAllowLocalNetwork: () -> Unit = {},
    signedOutPassword: Boolean = false,
    onSignIn: () -> Unit = {},
    /** The chat's gateway, as the connection indicator names it: the header's line between turns. */
    gatewayName: String? = null,
    /** A prompt's row to bring into view: the chat was opened from its notice ([PromptNoticeToast]). */
    revealRow: String? = null,
    onRevealed: () -> Unit = {},
    /** Whether one of the chat's menus, sheets or dialogs stands over the top toast. */
    onCoversToast: (Boolean) -> Unit = {},
) {
    BindSafFileSaver(chat)
    BindFileSharer(chat)
    val marks by session.marks.collectAsStateWithLifecycle()
    val securePresentation = rememberSecureInputPresentation(session.ref)
    val transcript by session.transcript.collectAsStateWithLifecycle()
    val draft by session.draft.collectAsStateWithLifecycle()
    val attachments by session.attachmentDraft.collectAsStateWithLifecycle()
    val composerFocusRequest by chat.composerFocusRequest.collectAsStateWithLifecycle()
    // Only recompose when this session's closed-on-platform state actually changes, not on every sidebar refresh.
    val closedOn by remember(chat, session.ref) {
        chat.recent.map { it[session.ref.gatewayId]?.closedOn(session.ref.sessionId) }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = chat.closedOn(session.ref))
    val railPrefs by chat.rail.railPreferences.collectAsStateWithLifecycle()
    val railState by chat.rail.state.collectAsStateWithLifecycle()
    val backgroundWork by chat.backgroundWork.collectAsStateWithLifecycle()
    val botsState by chat.bots.collectAsStateWithLifecycle()
    val stream by session.streaming.collectAsStateWithLifecycle()
    val connected = connection == ConnectionState.Connected
    val connectionBanner = rememberConnectionBanner(
        state = connection,
        isOnline = isOnline,
        timing = connectionTiming,
        nowMs = nowMs,
        transportHint = transportHint,
        waitingForReconnect = transcript.reconnecting,
        paused = paused,
        localNetworkMissing = localNetworkMissing,
        signedOutPassword = signedOutPassword,
    )
    val back = { chat.showRecent(); Unit }
    val composerFocusRequester = remember { FocusRequester() }
    var menuExpanded by remember { mutableStateOf(false) }
    val showReasoning by chat.showReasoning.collectAsStateWithLifecycle()
    // The chat's own "Show reasoning" (core rule R14) is read from its gateway as its menu opens.
    LaunchedEffect(menuExpanded, connected) { if (menuExpanded && connected) chat.loadShowReasoning(session) }
    var chooseAttachmentAgain by remember { mutableStateOf(false) }
    val modelPicker by chat.modelPicker.collectAsStateWithLifecycle()
    val modelConfirmation by chat.modelConfirmation.collectAsStateWithLifecycle()
    val approvalModeChange by chat.approvalModeConfirmation.collectAsStateWithLifecycle()
    var queueShown by rememberSaveable(session.ref) { mutableStateOf(false) }
    // The sheet goes with the last queued prompt; so does the flag, or it would stay up unseen.
    val queueVisible = queueShown && transcript.queued.isNotEmpty()
    LaunchedEffect(transcript.queued.isEmpty()) {
        if (transcript.queued.isEmpty()) queueShown = false
    }
    var contextShown by rememberSaveable(session.ref) { mutableStateOf(false) }
    val gauge = contextGauge(marks.usage, marks.info)
    // The pills row has no room for a third pill below this width (the model and the approval mode
    // already fill a phone's); the chat's menu opens the same sheet there.
    val contextChip = LocalConfiguration.current.screenWidthDp >= CONTEXT_CHIP_MIN_WIDTH_DP
    val context = LocalContext.current.applicationContext
    val pasteScope = rememberCoroutineScope()
    val sessionTarget = chat.focusedTarget
        ?: SessionTarget(session.ref, session.profile, chat.titleFor(session.ref, marks.title))
    val backgroundTarget = SessionTarget(session.ref, session.profile, chat.titleFor(session.ref, marks.title))
    val chatBot = remember(session.ref, marks.title, botsState.rosters, botsState.chats) {
        chat.botForChat(session.ref)
    }
    val owner = chatBot ?: remember(session.ref, session.profile, botsState.rosters) {
        ownerBot(session.ref.gatewayId, session.profile, botsState.rosters[session.ref.gatewayId]?.value)
    }
    val uriHandler = LocalUriHandler.current
    val timelineActions = remember(session, chat, marks.info.cwd, uriHandler) {
        val files = chat.messageFiles
        fun target() = chat.target(session.ref, session.profile)
        TimelineActions(
            promptAnswers = session.promptAnswers,
            onApprove = { request, choice -> chat.respondApproval(request, choice) },
            onClarify = { request, answers -> chat.respondClarify(request, answers) },
            onRewind = { message -> chat.requestRewindFrom(session, message) },
            onBranch = { message -> chat.launchBranchFrom(session, message) },
            onRetry = { message -> chat.launchRetryFrom(session, message) },
            onSwitchModel = { chat.openModelPicker(session) },
            onOpenLink = { raw -> openMarkdownLink(chat, session.ref, raw, uriHandler) },
            files = MessageFileActions(
                key = { files.key(session.ref, it) },
                isReadable = { files.isReadable(session.ref, it) },
                gone = files.gone,
                preview = { files.preview(target(), it) },
                checkGone = { files.isGone(target(), it) },
                facts = { files.facts(session.ref, it) },
                findDownload = { files.findDownload(target(), it) },
                open = { files.launchTap(target(), it) },
                openInPreview = { files.launchOpenInPreview(target(), it) },
                save = { files.launchSave(target(), it) },
                saveToDownloads = { files.launchSaveToDownloads(target(), it) },
                share = { files.launchShare(target(), it) },
                deleteDownload = { files.launchDeleteDownload(target(), it) },
                transfers = files.transfers,
                downloaded = files.downloaded,
                failed = files.failed,
                cancelTransfer = files::cancelTransfer,
            ),
        )
    }
    val busySessions by chat.busySessions.collectAsStateWithLifecycle()
    SideEffect {
        timelineActions.connected = connected
        timelineActions.idle = transcript.isIdleForHistory(marks.isRunning, session.ref in busySessions)
    }
    val completionItems by produceState(
        initialValue = emptyList(),
        key1 = draft,
        key2 = session.ref,
        key3 = botsState.rosters,
    ) {
        value = if (CompletionTrigger.detect(draft) != null) {
            chat.completions(draft, session)
        } else {
            emptyList()
        }
    }

    LaunchedEffect(composerFocusRequest) {
        if (composerFocusRequest == session.ref) {
            runCatching { composerFocusRequester.requestFocus() }
            chat.clearComposerFocusRequest()
        }
    }

    BackHandler(onBack = back)
    val draftPhase by session.draftPhase.collectAsStateWithLifecycle()
    val draftJustPromoted by session.draftJustPromoted.collectAsStateWithLifecycle()
    val reduceMotion = AngelosTheme.reduceMotion
    var draftGlance by remember(session) { mutableStateOf(false) }
    LaunchedEffect(draftJustPromoted, reduceMotion) {
        if (draftJustPromoted) {
            if (!reduceMotion) {
                draftGlance = true
                kotlinx.coroutines.delay(450L)
                draftGlance = false
            }
            session.clearDraftPromoted()
        }
    }
    val draftSending = session.isLocalDraft && tech.route.angelos.android.core.draftIsSending(draftPhase)
    val baseTitle = if (session.isLocalDraft) {
        tech.route.angelos.android.core.draftDefaultTitle()
    } else {
        marks.title?.takeUnless { it.isBlank() } ?: stringResource(R.string.chat_untitled)
    }
    val title = session.draftProjectLabel?.takeIf { it.isNotBlank() }?.let { "$it › $baseTitle" } ?: baseTitle
    val turnRunning = marks.isRunning || transcript.awaitingTurn
    // Spec §8: model and effort as the composer's pills show them; between turns, the gateway as
    // the connection indicator words it.
    val headerModel = marks.info.model
    val headerEffort = marks.info.reasoningEffort?.takeIf { it.isNotBlank() }?.let { effortLabel(it) }
    val runningWord = stringResource(R.string.chat_running)
    val idleWords = ChatHeaderStatus.idleWords(gatewayName, paused, stringResource(R.string.gateway_status_paused))
    val ownerDisplayName = chat.botDisplayName(owner)
    val headerStatus = remember(session.isLocalDraft, draftPhase, session.draftProjectLabel, ownerDisplayName, turnRunning, headerModel, headerEffort, runningWord, idleWords) {
        if (session.isLocalDraft) {
            tech.route.angelos.android.core.draftHeaderSubtitle(draftPhase, session.draftProjectLabel, ownerDisplayName)
        } else {
            ChatHeaderStatus.line(
                busy = turnRunning,
                model = headerModel,
                effort = headerEffort,
                running = runningWord,
                idle = idleWords,
            )
        }
    }
    DestinationScaffold(
        title = title,
        titleMaxLines = 1,
        // A chat's title is often a sentence: the smaller title size shows most of it on a phone.
        titleStyle = MaterialTheme.typography.titleMedium,
        titleContent = {
            ChatHeaderTitle(
                title = title,
                busy = turnRunning || draftSending,
                status = headerStatus,
                connection = connection,
                paused = paused,
                chatBot = owner,
                botStatus = BotRowStatus(working = turnRunning || draftGlance, needsYou = marks.pendingRequests > 0, error = marks.error),
            )
        },
        navigationIcon = {
            IconButton(onClick = back) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.chat_back_to_sessions))
            }
        },
        actions = {
            val ownerName = ownerDisplayName
            val newLabel = if (session.profile.isBlank() || session.profile == "default") {
                stringResource(R.string.chat_new_chat_label)
            } else {
                stringResource(R.string.chat_new_chat_with, ownerName)
            }
            androidx.compose.material3.FilledTonalIconButton(
                modifier = Modifier.testTag("chat-header-new"),
                enabled = !transcript.loading,
                onClick = {
                    val targetProfile = session.profile.ifBlank { "default" }
                    chat.openDraft(session.ref.gatewayId, profile = targetProfile, select = true)
                },
            ) { Icon(Icons.Filled.Add, contentDescription = newLabel) }
            // A bot's chat before the gateway names it has nothing to act on yet (§3o.B round 2).
            if (!session.isBotPlaceholder) Box {
                IconButton(onClick = { menuExpanded = true }) {
                    Icon(Icons.Filled.MoreVert, contentDescription = stringResource(R.string.chat_session_actions))
                }
                SessionActionsDropdownMenu(
                    chat = chat,
                    target = sessionTarget,
                    archived = false,
                    expanded = menuExpanded,
                    onDismiss = { menuExpanded = false },
                    includePalette = true,
                    onWorkspace = { chat.rail.showRail() },
                    showReasoning = showReasoning[session.ref],
                    onShowReasoning = { chat.setShowReasoning(session, it) },
                    onContext = { contextShown = true },
                    contextFigures = gauge?.let {
                        it.totalText?.let { total -> stringResource(R.string.chat_context_chip_figures, it.usedText, total) }
                            ?: stringResource(R.string.chat_context_chip_tokens, it.usedText)
                    },
                )
            }
        },
    ) { padding ->
        // The scaffold's padding already holds the navigation bar: consume it so the keyboard's
        // inset is added on top of it, not as well as it (no gap above the keyboard).
        Column(Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding()) {
            ChatFeedbackBanners(chat)
            when (connectionBanner) {
                ConnectionBanner.Offline -> ChatBanner(
                    glyph = painterResource(R.drawable.ic_wifi_off),
                    text = stringResource(R.string.chat_no_internet),
                    modifier = Modifier.testTag("chat-offline"),
                )
                ConnectionBanner.Paused -> ChatBanner(
                    glyph = painterResource(R.drawable.ic_pause),
                    text = stringResource(R.string.chat_gateway_paused),
                    action = stringResource(R.string.gateway_resume),
                    onAction = onResume,
                    actionTag = "chat-resume",
                    modifier = Modifier.testTag("chat-paused"),
                )
                ConnectionBanner.Disconnected, ConnectionBanner.SignedOut, is ConnectionBanner.Failed -> {
                    val failed = connectionBanner as? ConnectionBanner.Failed
                    val needsSignIn = connectionBanner == ConnectionBanner.SignedOut || failed?.needsSignIn == true
                    val needsLocalNetwork = failed?.needsLocalNetwork == true
                    val label = when {
                        needsLocalNetwork -> stringResource(R.string.connection_needs_local_network)
                        failed != null -> failed.message.trim().ifEmpty { stringResource(R.string.chat_connection_unavailable) }
                        needsSignIn -> stringResource(R.string.gateway_status_signed_out)
                        else -> stringResource(R.string.gateway_status_disconnected)
                    }
                    val (actionRes, actionFn, actionTag) = when {
                        needsSignIn -> Triple(R.string.gateway_sign_in, onSignIn, "chat-sign-in")
                        needsLocalNetwork -> Triple(R.string.connection_allow, onAllowLocalNetwork, CHAT_ALLOW_LOCAL_NETWORK_TAG)
                        failed != null -> Triple(R.string.chat_retry, onReconnect, "chat-reconnect")
                        else -> Triple(R.string.chat_connect, onReconnect, "chat-reconnect")
                    }
                    // README §2: DANGER only for the glyph of a failed connection.
                    ChatBanner(
                        glyph = painterResource(if (failed != null) R.drawable.ic_mono_octagon else R.drawable.ic_wifi_off),
                        glyphTint = if (failed != null) AngelosTheme.colors.danger else AngelosTheme.colors.muted,
                        text = label,
                        action = stringResource(actionRes),
                        onAction = actionFn,
                        actionTag = actionTag,
                        modifier = Modifier.testTag("chat-offline"),
                    )
                }
                is ConnectionBanner.Escalated -> {
                    EscalatedReconnectingRow(
                        banner = connectionBanner,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)
                            .testTag("chat-reconnecting"),
                    )
                }
                ConnectionBanner.Hidden, is ConnectionBanner.Quiet -> Unit
            }
            val latest = remember(session) { LatestButtonSlot() }
            val showBotEmpty = chatBot != null &&
                transcript.entries.isEmpty() &&
                !transcript.loading &&
                transcript.loadError == null &&
                stream.text.isEmpty() &&
                stream.reasoning.isEmpty() &&
                marks.secureInput == null &&
                transcript.statusLine == null
            Box(Modifier.weight(1f).fillMaxWidth()) {
                // A placeholder only when there is nothing to show yet; a cached copy, or the history
                // before a reload, stays on screen under a thin bar until the live history lands, and
                // stays when the read fails (§3o.B).
                val historyView = transcript.historyView
                if (historyView == HistoryView.Skeleton) {
                    ThreadSkeleton(Modifier.fillMaxSize())
                } else if (historyView == HistoryView.Failed) {
                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                        Card(Modifier.padding(16.dp), colors = CardDefaults.cardColors(
                            containerColor = MaterialTheme.colorScheme.errorContainer,
                        )) {
                            Column(Modifier.padding(16.dp)) {
                                Text(transcript.loadError.orEmpty())
                                TextButton(onClick = { chat.retry(session) }, enabled = connected) {
                                    Text(stringResource(R.string.chat_retry))
                                }
                            }
                        }
                    }
                } else if (showBotEmpty) {
                    BotChatEmptyView(
                        bot = chatBot!!,
                        displayName = chat.botDisplayName(chatBot),
                        modifier = Modifier.fillMaxSize(),
                    )
                } else if (transcript.entries.isEmpty() && stream.text.isEmpty() && stream.reasoning.isEmpty() &&
                    !marks.isRunning && !transcript.awaitingTurn && marks.secureInput == null &&
                    transcript.statusLine == null && transcript.unansweredRequests.isEmpty()
                ) {
                    if (session.profile.isNotBlank() && session.profile != "default") {
                        val name = chat.botDisplayName(owner)
                        Column(Modifier.fillMaxSize().padding(24.dp), horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.Center) {
                            BotMark(owner, 64.dp)
                            Text(stringResource(R.string.chat_new_chat_with, name), style = MaterialTheme.typography.titleLarge)
                            Text(stringResource(R.string.chat_bot_fresh_context, name),
                                color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    } else EmptyChat(profile = session.profile, name = chat.greetingName(session.ref), modifier = Modifier.fillMaxSize())
                } else {
                    val botAttribution = remember(owner, marks.error) {
                        BotAttribution(owner, chat.botDisplayName(owner), marks.error)
                    }
                    CompositionLocalProvider(LocalBotAttribution provides botAttribution) {
                        FollowingTimeline(
                            composerButton = latest,
                            streaming = session.streaming,
                            transcript = transcript,
                            secureInput = marks.secureInput,
                            working = marks.isRunning || transcript.awaitingTurn,
                            onOpenProcesses = { chat.rail.showRail(RailPane.Activity) },
                            modifier = Modifier.fillMaxSize(),
                            actions = timelineActions,
                            secureInputHidden = securePresentation.hidden(marks.secureInput),
                            onShowSecureInput = securePresentation::reopen,
                            onSkipSecureInput = { marks.secureInput?.let { chat.launchRespondSecureInput(it, "") } },
                            revealRow = revealRow,
                            onRevealed = onRevealed,
                        )
                    }
                    // Over the timeline, not above it, so the rows do not move when it goes.
                    if (historyView == HistoryView.LoadingNew) {
                        val updating = stringResource(R.string.chat_updating)
                        LinearProgressIndicator(
                            Modifier.align(Alignment.TopCenter).fillMaxWidth().height(2.dp)
                                .semantics { contentDescription = updating }.testTag("chat-updating"),
                        )
                    }
                }
                // Over the thread too, over the skeleton or the cached copy alike; never hides OtherChatsPill.
                val others = otherChats(backgroundWork, session.ref) { chat.titleFor(it, chat.sidebarRow(it)?.title) }
                val showQuietPill = connectionBanner is ConnectionBanner.Quiet
                // Why the composer waits, or why the rows are the old ones (§3o.B); the reconnecting
                // line says it while the gateway is away.
                val historyNotice = historyView.takeIf {
                    !showQuietPill && (it == HistoryView.LoadingNew || it == HistoryView.LoadNewFailed)
                }
                if (showQuietPill || others.isNotEmpty() || historyNotice != null) {
                    Column(
                        modifier = Modifier.align(Alignment.TopCenter).padding(top = 8.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        if (showQuietPill) {
                            ReconnectingLine(connecting = (connectionBanner as ConnectionBanner.Quiet).isConnecting)
                        }
                        if (historyNotice == HistoryView.LoadingNew) {
                            LoadingNewMessagesLine()
                        } else if (historyNotice == HistoryView.LoadNewFailed) {
                            LoadNewMessagesFailed(
                                detail = transcript.loadError.orEmpty(),
                                retryEnabled = connected,
                                onRetry = { chat.retry(session) },
                                modifier = Modifier.padding(horizontal = 16.dp),
                            )
                        }
                        OtherChatsPill(
                            chats = others,
                            onOpen = { ref -> openOtherChat(chat, ref) },
                        )
                    }
                }
            }
            ComposerBackgroundBar(
                activity = chat.rail.backgroundActivity(session.ref),
                onOpenWorkspace = { chat.rail.showRail(RailPane.Activity) },
                onStopProcess = { chat.rail.requestKill(backgroundTarget, it) },
                onStopSubagent = { chat.rail.requestInterrupt(backgroundTarget, it) },
                onStopAll = { chat.rail.requestStopAll(backgroundTarget) },
            )
            // The turn's to-do list (macOS: above the queue); nothing while it is empty.
            key(session.ref) { TodoPanel(transcript.todos) }
            ComposerQueueBar(queued = transcript.queued, onOpen = { queueShown = true })
            val shareLanded by session.shareLandedNotice.collectAsStateWithLifecycle()
            if (shareLanded) {
                latest.Overlay(Modifier.align(Alignment.CenterHorizontally))
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = AngelosTheme.colors.surface,
                    modifier = Modifier
                        .align(Alignment.CenterHorizontally)
                        .padding(horizontal = 16.dp, vertical = 4.dp)
                        .testTag("chat-share-landed-notice"),
                ) {
                    Text(
                        text = stringResource(R.string.share_landed_notice),
                        style = MaterialTheme.typography.labelSmall,
                        color = AngelosTheme.colors.muted,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                    )
                }
            }
            val draftNotice = if (session.isLocalDraft) {
                tech.route.angelos.android.core.draftComposerNotice(draftPhase, connected, attachments.items.size.toUInt())
            } else {
                null
            }
            if (draftNotice != null) {
                val isFailure = draftPhase is tech.route.angelos.android.core.DraftPhase.Failed
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = if (isFailure) MaterialTheme.colorScheme.errorContainer else AngelosTheme.colors.surface,
                    modifier = Modifier
                        .align(Alignment.CenterHorizontally)
                        .padding(horizontal = 16.dp, vertical = 4.dp)
                        .then(
                            if (isFailure) {
                                Modifier.clickable { chat.send(session) }.testTag("chat-draft-error")
                            } else {
                                Modifier.testTag("chat-draft-notice")
                            },
                        ),
                ) {
                    Text(
                        text = draftNotice,
                        style = MaterialTheme.typography.labelSmall,
                        color = if (isFailure) MaterialTheme.colorScheme.onErrorContainer else AngelosTheme.colors.muted,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                    )
                }
            }
            // `/` and `@` completions dock directly above the composer container.
            ComposerCompletionPopup(
                modifier = Modifier.zIndex(1f),
                items = completionItems,
                onSelect = { item ->
                    val trigger = CompletionTrigger.detect(draft)
                    if (trigger != null) {
                        chat.editDraft(session, trigger.apply(item.text, draft))
                    }
                },
            )
            val baseActions = composerActions(
                draft = draft,
                attachments = attachments,
                connected = connected,
                // A cached copy is read-only: sending waits for the live history, as before, and
                // for the picks made meanwhile to be applied (§3o.C).
                transcriptReady = transcript.sendReady,
                running = marks.isRunning,
                awaitingTurn = transcript.awaitingTurn,
                sending = transcript.sending || draftSending,
                steering = transcript.steering,
                // §3o.C: the loading mark stands in Send's place until then.
                loading = !session.isLocalDraft && transcript.sendLoading(connected && !paused),
            )
            val actions = if (session.isLocalDraft) {
                val canSendDraft = tech.route.angelos.android.core.draftCanSend(
                    draftPhase,
                    draft,
                    attachments.items.size.toUInt(),
                    connected,
                )
                baseActions.copy(
                    showSend = true,
                    canSend = canSendDraft,
                    send = if (draftPhase is tech.route.angelos.android.core.DraftPhase.Failed) {
                        ComposerActions.SendKind.Retry
                    } else {
                        ComposerActions.SendKind.Send
                    },
                    attachEnabled = !draftSending,
                    attachmentsEditable = !draftSending,
                )
            } else {
                baseActions
            }
            val composerReady = (connected || session.isLocalDraft) && transcript.historyReady && !draftSending
            // §3o.C: the model, effort and approval pills work while new messages load; a pick is held.
            val picksReady = (connected || session.isLocalDraft) && !draftSending
            val shownInfo = transcript.shownInfo(marks.info)
            val composerPlaceholder = if (session.isLocalDraft) {
                stringResource(R.string.chat_message)
            } else when (connectionBanner) {
                // README §2 Notices and banners: the banner says why; the composer says "Not connected".
                ConnectionBanner.Paused, ConnectionBanner.Offline -> stringResource(R.string.chat_not_connected)
                is ConnectionBanner.Quiet -> stringResource(if (connectionBanner.isConnecting) R.string.chat_connecting else R.string.chat_reconnecting)
                is ConnectionBanner.Escalated -> stringResource(if (connectionBanner.isConnecting) R.string.chat_connecting else R.string.chat_reconnecting)
                ConnectionBanner.Disconnected, ConnectionBanner.SignedOut, is ConnectionBanner.Failed ->
                    stringResource(R.string.chat_not_connected)
                ConnectionBanner.Hidden -> stringResource(if (marks.isRunning) R.string.chat_message_running else R.string.chat_message)
            }
            if (!shareLanded) latest.Overlay(Modifier.align(Alignment.CenterHorizontally))
            val closedPlatform = closedOn
            if (closedPlatform != null) {
                ClosedChatNote(closedPlatform)
            } else ChatComposerBox(
                draft = draft,
                onDraftChange = { chat.editDraft(session, it) },
                actions = actions,
                onSend = { chat.send(session) },
                onStop = { chat.launchInterrupt(session.ref) },
                onCancelUpload = { chat.cancelComposerWork(session) },
                placeholder = composerPlaceholder,
                draftSending = draftSending,
                pills = {
                    ComposerPills(
                        chat = chat,
                        session = session,
                        info = shownInfo,
                        newChat = transcript.newChat || session.isLocalDraft,
                        profileLocked = if (session.isLocalDraft) {
                            tech.route.angelos.android.core.draftIdentityLocked(draftPhase)
                        } else {
                            transcript.changingProfile || attachments.items.isNotEmpty() || attachments.picking
                        },
                        enabled = composerReady,
                        picksEnabled = picksReady,
                        usage = marks.usage,
                        onOpenContext = if (contextChip && !session.isLocalDraft) ({ contextShown = true }) else null,
                    )
                },
                onSteer = { chat.steerDraft(session) },
                onPasteKey = {
                    actions.attachEnabled && clipboardImage(context) == ClipboardImage.Only &&
                        pasteClipboardImages(chat, session, context, pasteScope)
                },
                focusRequester = composerFocusRequester,
                attachButton = {
                    ChatAttachmentButton(
                        chat, session, enabled = actions.attachEnabled,
                        onChooseAgainChanged = { chooseAttachmentAgain = it },
                    )
                },
                attachments = {
                    ChatAttachmentTiles(
                        draft = attachments,
                        editable = actions.attachmentsEditable,
                        connected = connected,
                        chooseAgain = chooseAttachmentAgain,
                        onRemove = { id -> chat.removeAttachment(session, id) },
                        onRetry = if (actions.showSend && actions.send == ComposerActions.SendKind.Retry && actions.canSend) {
                            { chat.send(session) }
                        } else {
                            null
                        },
                    )
                },
            )
        }
    }

    if (railPrefs.inspectorVisible) {
        WorkspacePaneOverlay(
            session = session,
            marks = marks,
            chat = chat,
            connected = connected,
            paused = paused,
            onResume = onResume,
        )
    }

    railState.openFile?.let { openFile ->
        FileViewerOverlay(
            openFile = openFile,
            rail = chat.rail,
            connected = connected,
            onSave = { chat.messageFiles.launchSave(openFile) },
            onShare = { chat.messageFiles.launchShare(openFile) },
            transfers = chat.messageFiles.transfers,
            transferKey = chat.messageFiles.key(openFile.ref, openFile.path),
            onCancelTransfer = chat.messageFiles::cancelTransfer,
        )
    }
    UnopenableFileDialog(chat)
    OpenLinkDialog(chat.trustedLinks, chat::postNotice)
    VideoPlayerOverlay(chat)

    modelPicker?.takeIf { it.ref == session.ref }?.let { picker ->
        ModelPickerHost(chat, session, picker, transcript.shownInfo(marks.info), compact = currentNavigationLayout() == NavigationLayout.BottomBar)
    }
    modelConfirmation?.takeIf { it.ref == session.ref }?.let { ModelConfirmationDialog(it, chat) }
    approvalModeChange?.takeIf { it.ref == session.ref }?.let { ApprovalOffDialog(it, chat) }
    if (contextShown) {
        ContextUsageHost(chat, session.ref, ProfileScope(session.ref.gatewayId, session.profile)) { contextShown = false }
    }
    if (queueVisible) {
        ComposerQueueSheet(
            queued = transcript.queued,
            onDismiss = { queueShown = false },
            onSteer = { chat.steerQueued(session, it) },
            onEdit = { id, text -> chat.editQueued(session, id, text) },
            onRemove = { chat.removeQueued(session, it) },
        )
    }

    ChatActionDialogs(gateways = emptyList(), chat = chat)

    // Last, so it stands over every other window of the chat (macOS `SecureInputPresenter`).
    SecureInputPresenter(chat, marks.secureInput, securePresentation)

    val coversToast = menuExpanded || railPrefs.inspectorVisible || railState.openFile != null || contextShown ||
        queueVisible || modelPicker?.ref == session.ref || modelConfirmation?.ref == session.ref ||
        approvalModeChange?.ref == session.ref ||
        (marks.secureInput != null && !securePresentation.hidden(marks.secureInput))
    SideEffect { onCoversToast(coversToast) }
    DisposableEffect(Unit) { onDispose { onCoversToast(false) } }
}

/**
 * "Reconnecting…" (or "Connecting…") over the top of the thread: the gateway is on its way back
 * and the chat reads its history then. Quiet, not an error; read out once when it appears.
 */
/** Opens another chat from the running-chats popup, under the profile it is listed in. */
private fun openOtherChat(chat: ChatController, ref: SessionRef) {
    val profile = chat.sessions.value[ref]?.profile ?: chat.sidebarRow(ref)?.profile ?: return
    chat.openSession(ref.gatewayId, ref.sessionId, profile, chat.sidebarRow(ref)?.title)
}

/**
 * Chat ownership stays visible between turns.
 */
@Composable
internal fun ChatHeaderTitle(
    title: String,
    busy: Boolean,
    status: String?,
    connection: ConnectionState,
    paused: Boolean,
    chatBot: RosterBot? = null,
    botStatus: BotRowStatus = BotRowStatus(working = busy),
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        BotBallWithStatus(
            bot = chatBot ?: remember { ownerBot() },
            size = 30.dp,
            status = botStatus,
            bgCutout = AngelosTheme.colors.window,
            modifier = Modifier.testTag("chat-header-bot-mark"),
        )
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f, fill = false)) {
            Text(
                title, maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.testTag("destination-title"),
            )
            if (status != null) {
                Row(
                    Modifier.testTag("chat-header-status"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    HeaderStatusDot(busy, connection, paused)
                    Text(
                        status, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp, lineHeight = 16.sp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

/** Running: a 6 dp TEXT dot with a soft ring (mockup `.dot.ring`); idle: the connection's dot. */
@Composable
private fun HeaderStatusDot(busy: Boolean, connection: ConnectionState, paused: Boolean) {
    val colors = AngelosTheme.colors
    val dot = when {
        busy -> colors.text
        paused -> MaterialTheme.colorScheme.outline.copy(alpha = 0.65f)
        else -> connection.dotColor()
    }
    val ring = if (colors.isDark) MonoTokens.STATUS_DOT_RING_OPACITY_DARK else MonoTokens.STATUS_DOT_RING_OPACITY_LIGHT
    val halo = colors.text.copy(alpha = ring)
    Canvas(Modifier.size(MonoTokens.STATUS_DOT.dp)) {
        if (busy) drawCircle(halo, size.minDimension / 2 + MonoTokens.STATUS_DOT_RING.dp.toPx())
        drawCircle(dot)
    }
}

@Composable
private fun EscalatedReconnectingRow(banner: ConnectionBanner.Escalated, modifier: Modifier = Modifier) {
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.onSurface,
        modifier = modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
    ) {
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            BusyRing(size = 16.dp)
            Column(Modifier.weight(1f)) {
                Text(escalatedTitle(banner), style = MaterialTheme.typography.labelLarge)
                escalatedDetail(banner)?.let { detail ->
                    Text(
                        detail,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/** §3o.B: the rows on screen are older than the chat; sending waits until the new ones are in. */
@Composable
private fun LoadingNewMessagesLine(modifier: Modifier = Modifier) {
    Surface(
        shape = RoundedCornerShape(50),
        color = AngelosTheme.colors.surfaceAlt,
        contentColor = AngelosTheme.colors.muted,
        border = BorderStroke(1.dp, AngelosTheme.colors.border),
        modifier = modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }.testTag("chat-loading-new"),
    ) {
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            BusyRing(size = 12.dp)
            Text(stringResource(R.string.chat_loading_new_messages), style = MaterialTheme.typography.labelMedium)
        }
    }
}

/** §3o.B: the read failed; the rows on screen stay, and Retry reads again. */
@Composable
private fun LoadNewMessagesFailed(
    detail: String,
    retryEnabled: Boolean,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = AngelosTheme.colors.surfaceAlt,
        contentColor = AngelosTheme.colors.muted,
        border = BorderStroke(1.dp, AngelosTheme.colors.border),
        modifier = modifier.semantics { liveRegion = LiveRegionMode.Polite }.testTag("chat-load-new-failed"),
    ) {
        Row(
            Modifier.padding(start = 12.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f, fill = false)) {
                Text(
                    stringResource(R.string.chat_load_new_messages_failed),
                    style = MaterialTheme.typography.labelMedium,
                    color = AngelosTheme.colors.text,
                )
                if (detail.isNotEmpty()) {
                    Text(detail, style = MaterialTheme.typography.labelSmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
            TextButton(onClick = onRetry, enabled = retryEnabled, modifier = Modifier.testTag("chat-load-new-retry")) {
                Text(stringResource(R.string.chat_retry))
            }
        }
    }
}

@Composable
private fun ReconnectingLine(connecting: Boolean, modifier: Modifier = Modifier) {
    val label = stringResource(if (connecting) R.string.chat_connecting else R.string.chat_reconnecting)
    // README §2: a floating pill at the top of the thread, SURFACE_ALT on BORDER, so nothing in the thread moves.
    Surface(
        shape = RoundedCornerShape(50),
        color = AngelosTheme.colors.surfaceAlt,
        contentColor = AngelosTheme.colors.muted,
        border = BorderStroke(1.dp, AngelosTheme.colors.border),
        modifier = modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }.testTag("chat-reconnecting"),
    ) {
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            BusyRing(size = 12.dp)
            Text(label, style = MaterialTheme.typography.labelMedium)
        }
    }
}

/**
 * Offline, paused, disconnected or failed (README §2 Notices and banners): a banner under the header
 * on SIDEBAR with BORDER under it: the glyph, the words in 13, and the action (Retry / Connect /
 * Resume) in TEXT SemiBold.
 */
@Composable
private fun ChatBanner(
    glyph: androidx.compose.ui.graphics.painter.Painter,
    text: String,
    modifier: Modifier = Modifier,
    glyphTint: androidx.compose.ui.graphics.Color = AngelosTheme.colors.muted,
    action: String? = null,
    onAction: () -> Unit = {},
    actionTag: String? = null,
) {
    val colors = AngelosTheme.colors
    Column(modifier.fillMaxWidth().background(colors.sidebar)) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(start = 16.dp, end = 8.dp, top = 2.dp, bottom = 2.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(glyph, contentDescription = null, modifier = Modifier.size(15.dp), tint = glyphTint)
            Text(
                text,
                Modifier.weight(1f),
                style = MaterialTheme.typography.bodyMedium.copy(fontSize = 13.sp, lineHeight = 18.sp),
                color = colors.text,
            )
            if (action != null) {
                TextButton(onClick = onAction, modifier = actionTag?.let { Modifier.testTag(it) } ?: Modifier) {
                    Text(action, style = MaterialTheme.typography.labelLarge.copy(fontSize = 13.sp, fontWeight = FontWeight.SemiBold), color = colors.text)
                }
            }
        }
        HorizontalDivider(thickness = 1.dp, color = colors.border)
    }
}

/** In place of the composer in a chat its platform closed: where the talk went. */
@Composable
private fun ClosedChatNote(platform: String) {
    Surface(
        shape = MaterialTheme.shapes.large,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp).testTag("chat-closed-note"),
    ) {
        Row(
            Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(Icons.Filled.Lock, contentDescription = null, modifier = Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(
                stringResource(R.string.chat_closed_note, platform),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun LocalDraftRow(
    row: tech.route.angelos.android.core.DraftListRow,
    onOpen: () -> Unit,
    onDiscard: () -> Unit,
) {
    var menuExpanded by remember(row.id) { mutableStateOf(false) }
    Surface(
        shape = MaterialTheme.shapes.medium,
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 3.dp)
            .testTag("draft-row-${row.id}"),
        onClick = onOpen,
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(start = 14.dp, end = 4.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    text = row.title,
                    style = MaterialTheme.typography.bodyLarge,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (row.preview.isNotBlank()) {
                    Text(
                        text = row.preview,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    text = row.subtitle,
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Box {
                IconButton(
                    onClick = { menuExpanded = true },
                    modifier = Modifier.testTag("draft-row-menu-${row.id}"),
                ) {
                    Icon(Icons.Filled.MoreVert, contentDescription = "Draft options")
                }
                DropdownMenu(expanded = menuExpanded, onDismissRequest = { menuExpanded = false }) {
                    DropdownMenuItem(
                        text = { Text("Discard draft") },
                        onClick = {
                            menuExpanded = false
                            onDiscard()
                        },
                        modifier = Modifier.testTag("draft-discard-${row.id}"),
                    )
                }
            }
        }
    }
}

internal fun openMarkdownLink(
    chat: ChatController,
    ref: SessionRef,
    raw: String,
    uriHandler: androidx.compose.ui.platform.UriHandler,
    document: String? = null,
) {
    when (val dest = markdownLinkDestination(raw)) {
        is MarkdownDestination.PreviewFile -> {
            val path = if (document == null) dest.path else resolveMarkdownFileLink(document, dest.path) ?: return
            chat.rail.openPreview(
                ref = ref,
                source = path,
                reveal = true,
                provenance = PreviewProvenance.File,
            )
        }
        is MarkdownDestination.PreviewAddress -> {
            val resolved = chat.rail.resolvePreviewAddress(ref, dest.target)
            if (resolved != null) {
                val open = {
                    chat.rail.openPreview(
                        ref = ref,
                        source = dest.target,
                        reveal = true,
                        provenance = PreviewProvenance.Address,
                    )
                }
                val externalUrl = untrustedPreviewWebUrl(resolved)
                if (externalUrl != null) {
                    chat.trustedLinks.request(externalUrl, open)
                } else {
                    open()
                }
            }
        }
        is MarkdownDestination.Web -> {
            if (isLoopbackWebUrl(dest.url)) {
                chat.rail.openPreview(
                    ref = ref,
                    source = dest.url,
                    reveal = true,
                    provenance = PreviewProvenance.Address,
                )
            } else {
                chat.trustedLinks.request(dest.url) {
                    runCatching { uriHandler.openUri(Uri.parse(dest.url).normalizeScheme().toString()) }
                }
            }
        }
        null -> Unit
    }
}
