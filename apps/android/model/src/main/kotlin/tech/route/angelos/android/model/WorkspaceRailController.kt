package tech.route.angelos.android.model

import tech.route.angelos.android.core.Artifact
import tech.route.angelos.android.core.ArtifactKind
import tech.route.angelos.android.core.CodeHighlight
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.FilePreviewKind
import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.DiffLine
import tech.route.angelos.android.core.GatewayProcess
import tech.route.angelos.android.core.GitCommitContext
import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.GitShipInfo
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.PreviewLinkAccess
import tech.route.angelos.android.core.PreviewOriginMode
import tech.route.angelos.android.core.PreviewRoot
import tech.route.angelos.android.core.PreviewStatDecision
import tech.route.angelos.android.core.PreviewTarget
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.RollbackCheckpoint
import tech.route.angelos.android.core.SubagentRosterSession
import tech.route.angelos.android.core.SubagentTail
import tech.route.angelos.android.core.ArtifactScan
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SshPreview
import tech.route.angelos.android.core.choosePreviewFileRoot
import tech.route.angelos.android.core.classifyFilePreview
import tech.route.angelos.android.core.detectCodeLanguage
import tech.route.angelos.android.core.diffGutterMarks
import tech.route.angelos.android.core.fsListingErrorMessage
import tech.route.angelos.android.core.highlightCode
import tech.route.angelos.android.core.isReservedGatewayWebUrl
import tech.route.angelos.android.core.p2pDefaultForwardPortsLabel
import tech.route.angelos.android.core.parseUnifiedDiff
import tech.route.angelos.android.core.previewFileEntryUrl
import tech.route.angelos.android.core.previewFileOrigin
import tech.route.angelos.android.core.previewFileRequestPath
import tech.route.angelos.android.core.previewFileRequestRelativePath
import tech.route.angelos.android.core.previewForwardedUrl
import tech.route.angelos.android.core.previewLinkAccess
import tech.route.angelos.android.core.previewStatDecision
import tech.route.angelos.android.core.resolvePreviewFileTarget
import tech.route.angelos.android.core.resolvePreviewTarget
import tech.route.angelos.android.core.selectPreviewProjectFolders
import tech.route.angelos.android.core.workspaceContains
import tech.route.angelos.android.core.workspaceParent
import tech.route.angelos.android.core.workspaceReference
import tech.route.angelos.android.core.workspaceRelativePath
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CompletableJob
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Thread-safe binding from a file tab's opaque synthetic-origin UUID token to its gateway, profile,
 * session, confined [PreviewRoot], entry path, and cancellable per-load [loadJob]. Accessed directly
 * on WebView's background IO thread inside `shouldInterceptRequest` (never Main).
 */
class PreviewFileBinding(
    val ref: SessionRef,
    val tabId: String,
    val profile: String,
    val token: String,
    val root: PreviewRoot,
    val entryPath: String,
    val reloadToken: Int,
    val loadJob: CompletableJob = SupervisorJob(),
) {
    fun cancel() {
        loadJob.cancel()
    }
}

/**
 * Workspace rail controller (`HermesAppModel+Workspace.swift`). Phase A6 Pass 1: Details, Files
 * (tree, viewer, editor), Preview (URL resolution, SSH forwarding, tab lifecycle) and session
 * background activity. Pass 2: Review with the ship bar, Artifacts, Agents & Processes (agents
 * tree, terminal streams, kill/stop/steer) and Checkpoints.
 */
class WorkspaceRailController internal constructor(
    private val client: HermesClientInterface,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher,
    private val preferences: Preferences,
    private val trustedLinks: TrustedLinks,
    private val gateways: () -> List<GatewayConfig>,
    private val isConnected: (String) -> Boolean,
    private val sessionFor: (SessionRef) -> ChatSession?,
    private val selectedSession: () -> ChatSession?,
    private val titleFor: (SessionRef, String?) -> String,
    private val requestConfirmation: (PendingConfirmation.Action) -> Unit,
    private val reportError: (String) -> Unit,
    private val reportNotice: (String) -> Unit,
    private val appendToComposer: (SessionRef, String) -> Unit,
    private val resync: suspend (SessionRef) -> Unit = {},
    private val opensSheetsNow: () -> Boolean = { true },
    private val loadRoutinesForRail: suspend (Boolean) -> Unit = {},
    private val isGatewayPaused: (String) -> Boolean = { id -> gateways().any { it.id == id && it.paused } },
    private val isP2pSuspended: () -> Boolean = { false },
    private val isAppActive: () -> Boolean = { true },
    private val canRevealPreview: () -> Boolean = opensSheetsNow,
    private val profileHomesFor: (String) -> List<String> = { emptyList() },
    private val discoveredPorts: () -> List<UShort> = { emptyList() },
    /** A profile's project tree and stored projects as last read (`null` until read). */
    private val projectsOf: (ProfileScope) -> Pair<ProjectTree?, List<ProjectInfo>?> = { null to null },
    /** Reads a profile's projects unless they are read already; `true` reads them again. */
    private val readProjects: suspend (ProfileScope, Boolean) -> Unit = { _, _ -> },
) {
    private val _preferences = MutableStateFlow(WorkspacePreferences.fromJson(preferences.workspacePreferencesJson()))
    val railPreferences: StateFlow<WorkspacePreferences> = _preferences.asStateFlow()

    private val _state = MutableStateFlow(WorkspaceRailState())
    val state: StateFlow<WorkspaceRailState> = _state.asStateFlow()

    internal val refreshTasks = mutableMapOf<RailRefreshKey, Job>()
    private val activePreviewForwards = mutableMapOf<Pair<String, UShort>, SshPreview>()
    private val fileBindings = ConcurrentHashMap<String, PreviewFileBinding>()
    private val previewForwardJobs = mutableMapOf<Pair<SessionRef, String>, Job>()
    private val previewNativeFileJobs = mutableMapOf<Pair<SessionRef, String>, Job>()
    private var previewStatPollJob: Job? = null
    private var pollOwner: Pair<SessionRef, String>? = null
    private var previewStatRequestJob: Job? = null
    private var activeStatTarget: Triple<SessionRef, String, Int>? = null
    private val revisionCounter = AtomicLong(0L)
    private val reviewDiffRevisions = mutableMapOf<SessionRef, Long>()
    internal var openFileGutterJob: Job? = null
    internal var codeHighlighter: suspend (String, CodeLanguage?) -> CodeHighlight = ::highlightCode

    /** Stat poll base/max cadence; tests may shorten these to exercise polling without multi-second waits. */
    internal var previewStatPollBaseMs: Long = PREVIEW_STAT_POLL_BASE_MS
    internal var previewStatPollMaxMs: Long = PREVIEW_STAT_POLL_MAX_MS

    /** Optional test hook for preview forwarding; defaults to `client.forwardPreview`. */
    var previewForwarder: (suspend (gatewayId: String, remotePort: UShort) -> UShort)? = null

    /** Optional test hook for releasing preview forwards; defaults to `client.releasePreview`. */
    var previewForwardReleaser: (suspend (gatewayId: String, remotePort: UShort) -> Unit)? = null

    val railPane: RailPane
        get() {
            val prefs = _preferences.value
            return if (prefs.railPane == RailPane.Routines && prefs.sidebarMode != SidebarMode.Bots) {
                RailPane.Details
            } else {
                prefs.railPane
            }
        }

    val railPanes: List<RailPane>
        get() = RailPane.offered(
            _preferences.value.sidebarMode,
            inProject = selectedSession()?.ref?.let { it in _state.value.projectRoots } == true,
        )

    val isRailVisible: Boolean
        get() = _preferences.value.inspectorVisible

    val railTarget: SessionTarget?
        get() = selectedSession()?.let { session ->
            SessionTarget(
                ref = session.ref,
                profile = session.profile,
                title = titleFor(session.ref, session.marks.value.title),
            )
        }

    fun railTarget(ref: SessionRef): SessionTarget? {
        val session = sessionFor(ref) ?: return null
        return SessionTarget(
            ref = ref,
            profile = session.profile,
            title = titleFor(ref, session.marks.value.title),
        )
    }

    fun setRailPane(pane: RailPane) {
        updatePreferences { it.copy(railPane = pane) }
        syncPreviewActivity(reconcileNow = pane == RailPane.Preview)
    }

    fun showRail(pane: RailPane = railPane): Job {
        updatePreferences { it.copy(railPane = pane, inspectorVisible = true) }
        syncPreviewActivity(reconcileNow = pane == RailPane.Preview)
        return scope.launch { loadRailPane(pane) }
    }

    fun closeRail() {
        updatePreferences { it.copy(inspectorVisible = false) }
        syncPreviewActivity()
    }

    fun toggleRail(): Job? {
        val nextVisible = !isRailVisible
        updatePreferences { it.copy(inspectorVisible = nextVisible) }
        syncPreviewActivity(reconcileNow = nextVisible && railPane == RailPane.Preview)
        return if (nextVisible) scope.launch { loadRailPane(railPane) } else null
    }

    suspend fun loadRailPane(pane: RailPane, force: Boolean = false) {
        if (pane == RailPane.Routines) {
            loadRoutinesForRail(force)
            return
        }
        val target = railTarget ?: return
        if (!isConnected(target.ref.gatewayId)) return
        when (pane) {
            RailPane.Files -> {
                if (force || _state.value.files[target.ref] == null) {
                    refreshFiles(target)
                }
            }
            RailPane.Activity -> {
                if (force || _state.value.activity[target.ref]?.roster == null) {
                    refreshActivity(target)
                }
            }
            RailPane.Review -> {
                if (force || _state.value.reviews[target.ref] == null) refreshReview(target)
            }
            RailPane.Artifacts -> {
                if (force || _state.value.artifacts[target.ref] == null) refreshArtifacts(target)
            }
            RailPane.Rollback -> {
                if (force || _state.value.rollback[target.ref] == null) refreshCheckpoints(target)
            }
            RailPane.Details, RailPane.Preview, RailPane.Routines -> Unit
        }
    }

    // MARK: - Project

    /** Chats the projects were read again for because the tree did not list them. */
    private val rereadProjectsFor = mutableSetOf<SessionRef>()

    /** The ids the project tree may list a chat by: its runtime id and its stored one. */
    private fun sessionIds(ref: SessionRef): List<String> =
        listOfNotNull(ref.sessionId, sessionFor(ref)?.state?.storedSessionId)

    /** The chat's stored project as last read; `null` outside one, or before the projects are read. */
    fun projectOf(target: SessionTarget): ProjectFolders? {
        val (tree, stored) = projectsOf(ProfileScope(target.ref.gatewayId, target.profile))
        return projectFolders(sessionIds(target.ref), tree, stored)
    }

    /**
     * Reads the profile's projects unless they are read already, or once more when the tree does
     * not list the chat (it was read before the chat existed), then follows them ([syncProject]).
     */
    suspend fun loadProject(target: SessionTarget): ProjectRoot? {
        val scope = ProfileScope(target.ref.gatewayId, target.profile)
        readProjects(scope, false)
        val ids = sessionIds(target.ref)
        val listed = projectsOf(scope).first?.projects?.any { node -> node.sessionIds.any { it in ids } }
        if (listed == false && rereadProjectsFor.add(target.ref)) readProjects(scope, true)
        return syncProject(target)
    }

    /**
     * Follows the chat's project as last read. A rename keeps the folder shown; a folder taken out
     * falls back to the primary, and its tree and changes go to be read afresh; a chat out of
     * every project (moved out, or its project archived or deleted) drops Files and Review.
     */
    fun syncProject(target: SessionTarget): ProjectRoot? {
        val ref = target.ref
        if (sessionFor(ref) == null) return null
        val previous = _state.value.projectRoots[ref]
        val project = projectOf(target)
        val folder = nextProjectFolder(previous, project, sessionFor(ref)?.marks?.value?.info?.cwd)
        if (project == null || folder == null) {
            _state.update { it.copy(projectRoots = it.projectRoots - ref, files = it.files - ref, reviews = it.reviews - ref) }
            return null
        }
        val root = ProjectRoot(project, folder)
        if (root != previous) {
            val moved = previous != null && previous.folder != folder
            _state.update {
                it.copy(
                    projectRoots = it.projectRoots + (ref to root),
                    files = if (moved) it.files - ref else it.files,
                    reviews = if (moved) it.reviews - ref else it.reviews,
                )
            }
        }
        return root
    }

    /** Shows another of the project's folders in Files and Review, which read it afresh. */
    fun chooseProjectFolder(target: SessionTarget, folder: String) {
        val ref = target.ref
        val current = _state.value.projectRoots[ref] ?: return
        if (folder == current.folder || folder !in current.project.folders) return
        _state.update {
            it.copy(
                projectRoots = it.projectRoots + (ref to current.copy(folder = folder)),
                files = it.files - ref,
                reviews = it.reviews - ref,
            )
        }
    }

    // MARK: - Files (`HermesAppModel+Workspace.swift:80-338`)

    suspend fun refreshFiles(target: SessionTarget) {
        if (sessionFor(target.ref) == null) return
        // The chat's project folder, never its working folder or the gateway's home folder.
        val root = loadProject(target)?.folder ?: return
        if (sessionFor(target.ref) == null) return
        val existing = _state.value.files[target.ref] ?: FilesPane()
        updateFilesPane(target.ref) {
            existing.copy(root = LoadState.Loaded(root), listings = emptyMap())
        }
        loadFolder(target, root)
        val expanded = _state.value.files[target.ref]?.expanded?.sorted().orEmpty()
        for (folder in expanded) {
            if (folder != root && workspaceContains(root, folder)) {
                loadFolder(target, folder)
            }
        }
    }

    suspend fun loadFolder(target: SessionTarget, path: String) {
        val root = _state.value.files[target.ref]?.rootPath ?: return
        updateFilesPane(target.ref) { it.copy(listings = it.listings + (path to LoadState.Loading)) }
        val result: LoadState<List<FsEntry>> = try {
            val listing = client.fsList(target.ref.gatewayId, target.profile, root, path)
            val code = listing.error
            if (code != null && listing.entries.isEmpty()) {
                LoadState.Failed(fsListingErrorMessage(code))
            } else {
                LoadState.Loaded(listing.entries)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (_state.value.files[target.ref]?.rootPath != root) return
        updateFilesPane(target.ref) { it.copy(listings = it.listings + (path to result)) }
    }

    suspend fun toggleFolder(target: SessionTarget, path: String) {
        val pane = _state.value.files[target.ref] ?: return
        if (path in pane.expanded) {
            updateFilesPane(target.ref) { it.copy(expanded = it.expanded - path) }
            return
        }
        updateFilesPane(target.ref) { it.copy(expanded = it.expanded + path) }
        when (pane.listings[path]) {
            is LoadState.Loaded, LoadState.Loading -> Unit
            else -> loadFolder(target, path)
        }
    }

    suspend fun openFile(target: SessionTarget, path: String, root: String? = null) {
        if (!opensSheetsNow()) return
        val resolvedRoot = root ?: _state.value.files[target.ref]?.rootPath ?: "/"
        if (_state.value.files[target.ref] != null) {
            updateFilesPane(target.ref) { it.copy(selected = path) }
        }
        openFileGutterJob?.cancel()
        val rev = revisionCounter.incrementAndGet()
        val file = OpenFile(ref = target.ref, profile = target.profile, root = resolvedRoot, path = path, revision = rev)
        _state.update { it.copy(openFile = file) }
        loadOpenFileAndGutter(target, file.id, rev, resolvedRoot, path) { open, loaded -> open.copy(content = loaded) }
    }

    fun launchOpenFile(target: SessionTarget, path: String, root: String? = null): Job =
        scope.launch { openFile(target, path, root) }

    fun closeOpenFile() {
        openFileGutterJob?.cancel()
        openFileGutterJob = null
        _state.update { it.copy(openFile = null) }
    }

    fun beginEditingOpenFile() {
        val open = _state.value.openFile ?: return
        val loaded = open.loadedText ?: return
        _state.update {
            it.copy(
                openFile = open.copy(
                    draftText = loaded,
                    saveError = null,
                    isEditing = true,
                ),
            )
        }
    }

    fun cancelEditingOpenFile() {
        val open = _state.value.openFile ?: return
        _state.update {
            it.copy(
                openFile = open.copy(
                    isEditing = false,
                    draftText = open.loadedText ?: "",
                    saveError = null,
                ),
            )
        }
    }

    fun updateOpenFileDraft(text: String) {
        val open = _state.value.openFile ?: return
        if (!open.isEditing) return
        _state.update { it.copy(openFile = open.copy(draftText = text)) }
    }

    suspend fun reloadOpenFile() {
        val open = _state.value.openFile ?: return
        val target = railTarget(open.ref) ?: SessionTarget(open.ref, open.profile, titleFor(open.ref, null))
        val id = open.id
        openFileGutterJob?.cancel()
        val rev = revisionCounter.incrementAndGet()
        updateOpenFileIfMatches(id) { it.copy(revision = rev, saveError = null, gutterMarks = emptyMap()) }
        loadOpenFileAndGutter(target, id, rev, open.root, open.path) { current, loaded ->
            val updated = current.copy(content = loaded, isEditing = false)
            updated.copy(draftText = updated.loadedText ?: "")
        }
    }

    fun launchReloadOpenFile(): Job = scope.launch { reloadOpenFile() }

    /**
     * Ask for confirmation before writing an edited file back through `/api/fs/write-text`
     * (`HermesAppModel+Workspace.swift:202-216`).
     */
    fun requestSaveOpenFile(content: String) {
        val open = _state.value.openFile ?: return
        requestFileWrite(open, content)
    }

    // A save publishes plain text before highlighting completes. Keep the watcher out until
    // both the refreshed content and its new stat stamp have been committed.
    private val OpenFile?.hasActiveEdit: Boolean
        get() = this != null && (isEditing || saving)

    private fun rawMarkdown(ref: SessionRef, id: String): OpenFile? {
        val pane = _state.value.previews[ref] ?: return null
        val tab = pane.selected ?: return null
        if (tab.id != id || !tab.showsSource || tab.fileKind != FilePreviewKind.MARKDOWN) return null
        return pane.files[id]?.takeIf { it.isEditable && !it.saving && it.profile == sessionFor(ref)?.profile }
    }

    fun editMarkdown(ref: SessionRef, id: String, draft: String?) {
        val file = rawMarkdown(ref, id) ?: return
        updateOpenFileIfMatches(file.id) {
            it.copy(isEditing = draft != null, draftText = draft ?: it.loadedText.orEmpty(), saveError = null)
        }
        if (draft == null) syncPreviewActivity(reconcileNow = true)
    }

    fun requestSaveMarkdown(ref: SessionRef, id: String) {
        val file = rawMarkdown(ref, id)?.takeIf { it.isEditing } ?: return
        requestFileWrite(file, file.draftText, file.id)
    }

    private fun requestFileWrite(open: OpenFile, content: String, previewFileId: String? = null) {
        val loaded = open.loadedText ?: return
        if (!isConnected(open.ref.gatewayId)) {
            val message = "Cannot save while the gateway is disconnected."
            updateOpenFileIfMatches(open.id) { it.copy(saveError = message) }
            reportError(message)
            return
        }
        updateOpenFileIfMatches(open.id) { it.copy(draftText = content, saveError = null) }
        val target = railTarget(open.ref) ?: SessionTarget(open.ref, open.profile, titleFor(open.ref, null))
        requestConfirmation(
            PendingConfirmation.Action.WriteFile(
                target = target,
                root = open.root,
                path = open.path,
                expectedOriginal = loaded,
                previewFileId = previewFileId,
                content = content,
            ),
        )
    }

    suspend fun saveEditedFile(
        target: SessionTarget,
        root: String,
        path: String,
        expectedOriginal: String?,
        content: String,
        previewFileId: String? = null,
    ) {
        val previewId = if (previewFileId != null) _state.value.previews[target.ref]?.selectedId ?: return else null
        val openId = if (previewId != null) {
            val file = rawMarkdown(target.ref, previewId) ?: return
            if (file.id != previewFileId || file.path != path || file.root != root || file.profile != target.profile ||
                !file.isEditing || file.draftText != content || file.loadedText != expectedOriginal
            ) return
            previewFileId
        } else _state.value.openFile?.takeIf { it.ref == target.ref && it.path == path }?.id
        if (!isConnected(target.ref.gatewayId)) {
            val message = "Cannot save while the gateway is disconnected."
            updateOpenFileIfMatches(openId) { it.copy(saveError = message) }
            reportError(message)
            return
        }
        updateOpenFileIfMatches(openId) { it.copy(saving = true, saveError = null) }
        try {
            if (expectedOriginal != null) {
                val latest = client.fsReadText(
                    target.ref.gatewayId,
                    target.profile,
                    target.ref.sessionId,
                    root,
                    path,
                )
                if (latest.truncated || latest.binary || latest.text != expectedOriginal) {
                    val message = "This file changed on the gateway host since you opened it. Reload before saving."
                    updateOpenFileIfMatches(openId) { it.copy(saveError = message) }
                    reportError(message)
                    return
                }
            }
            val outcome = client.fsWriteText(
                target.ref.gatewayId,
                target.profile,
                target.ref.sessionId,
                root,
                path,
                content,
            )
            if (openId != null && (previewFileId != null || _state.value.openFile?.id == openId)) {
                if (previewFileId == null) openFileGutterJob?.cancel()
                // Capture the baseline before the read so a subsequent external edit remains visible.
                val stamp = if (previewFileId != null && isGatewayLive(target.ref.gatewayId)) {
                    try {
                        client.fsStat(target.ref.gatewayId, target.profile, target.ref.sessionId, root, path).stamp
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        null
                    }
                } else null
                val rev = revisionCounter.incrementAndGet()
                updateOpenFileIfMatches(openId) { it.copy(revision = rev, gutterMarks = emptyMap()) }
                loadOpenFileAndGutter(target, openId, rev, root, path) { current, loaded ->
                    current.copy(content = loaded, draftText = content, isEditing = false, saveError = null)
                }
                if (previewId != null && _state.value.previews[target.ref]?.files?.get(previewId)?.revision == rev) {
                    updatePreviewTab(target.ref, previewId) {
                        it.copy(watch = PreviewTabWatch(
                            stamp = stamp, needsBaseline = false, missedBaseline = stamp == null,
                            backoffMs = previewStatPollBaseMs,
                        ))
                    }
                }
            }
            val name = path.trimEnd('/').substringAfterLast('/').ifEmpty { path }
            reportNotice("Saved “$name” (${outcome.byteSize} bytes).")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            val message = e.chatMessage()
            updateOpenFileIfMatches(openId) { it.copy(saveError = message) }
            reportError(message)
        } finally {
            updateOpenFileIfMatches(openId) { it.copy(saving = false) }
            if (previewId != null && _state.value.previews[target.ref]?.selectedId == previewId) syncPreviewActivity()
        }
    }

    suspend fun readFileContent(
        target: SessionTarget,
        root: String,
        path: String,
        onPlain: ((FileContent.Text) -> Unit)? = null,
    ): LoadState<FileContent> {
        return try {
            if (FileKinds.isImage(path)) {
                val image = client.fsReadImage(
                    target.ref.gatewayId,
                    target.profile,
                    target.ref.sessionId,
                    root,
                    path,
                )
                LoadState.Loaded(FileContent.Image(image))
            } else if (FileKinds.isPdf(path)) {
                val file = client.fsReadFile(target.ref.gatewayId, target.profile, target.ref.sessionId, root, path)
                if (file.data.size > CHAT_ATTACHMENT_MAX_BYTES) {
                    LoadState.Failed("This PDF is larger than 25 MiB; save it to read it.")
                } else {
                    LoadState.Loaded(FileContent.Pdf(file))
                }
            } else {
                readTextContent(
                    target = target,
                    root = root,
                    path = path,
                    binaryMessage = { "This file is binary ($it); the viewer shows text and images only." },
                    onPlain = onPlain,
                )
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
    }

    private suspend fun readTextContent(
        target: SessionTarget,
        root: String,
        path: String,
        binaryMessage: (String) -> String,
        onPlain: ((FileContent.Text) -> Unit)? = null,
    ): LoadState<FileContent> {
        val text = client.fsReadText(target.ref.gatewayId, target.profile, target.ref.sessionId, root, path)
        if (text.binary) return LoadState.Failed(binaryMessage(text.mimeType))
        val language = detectCodeLanguage(path, text.language.takeIf { it.isNotBlank() })
        onPlain?.invoke(FileContent.Text(text, plainCodeHighlight(text.text), language))
        val code = withContext(ioDispatcher) { codeHighlighter(text.text, language) }
        return LoadState.Loaded(FileContent.Text(text, code, language))
    }

    private suspend fun loadOpenFileAndGutter(
        target: SessionTarget,
        openId: String,
        revision: Long,
        root: String,
        path: String,
        apply: (OpenFile, LoadState<FileContent>) -> OpenFile,
    ) {
        var appliedPlain = false
        val loaded = readFileContent(target, root, path) { plain ->
            appliedPlain = true
            updateOpenFileIfMatches(openId, revision) { apply(it, LoadState.Loaded(plain)) }
        }
        updateOpenFileIfMatches(openId, revision) {
            if (appliedPlain) it.copy(content = loaded) else apply(it, loaded)
        }
        val text = (loaded as? LoadState.Loaded)?.value as? FileContent.Text ?: return
        if (_state.value.openFile?.let { it.id == openId && it.revision == revision } == true) {
            launchOpenFileGutter(target, openId, revision, root, path, text.code.lines.size)
        }
    }

    /** Best-effort open-file diff gutter (D7: Files only, silent on failure or non-git). */
    private fun launchOpenFileGutter(target: SessionTarget, openId: String, revision: Long, root: String, path: String, lineCount: Int) {
        openFileGutterJob?.cancel()
        if (root == "/" || !isConnected(target.ref.gatewayId)) return
        openFileGutterJob = scope.launch {
            try {
                val g = target.ref.gatewayId
                val repo = client.fsGitRoot(g, target.profile, root) ?: return@launch
                val rel = workspaceRelativePath(repo, path) ?: return@launch
                val scopeName = ReviewScope.Uncommitted.rawValue
                val files = client.gitReviewList(g, target.profile, repo, scopeName).files
                val staged = gutterDiffStagedChoice(files, rel) ?: return@launch
                var diff = client.gitReviewDiff(g, target.profile, repo, rel, scopeName, staged)
                if (diff.isBlank() && !staged && files.any { it.path == rel && it.staged }) {
                    diff = client.gitReviewDiff(g, target.profile, repo, rel, scopeName, true)
                }
                if (diff.isBlank()) return@launch
                val marks = withContext(ioDispatcher) { gutterMarksByLine(diffGutterMarks(diff), lineCount) }
                updateOpenFileIfMatches(openId, revision) { it.copy(gutterMarks = marks) }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // Silent by design (D7): non-git folders or git errors show no gutter.
            }
        }
    }

    fun insertReference(target: SessionTarget, path: String, isDirectory: Boolean) {
        val root = _state.value.files[target.ref]?.rootPath
            ?: sessionFor(target.ref)?.marks?.value?.info?.cwd
            ?: "/"
        val reference = workspaceReference(root, path, isDirectory)
        if (reference == null) {
            reportError("“$path” is not a path on the gateway host that can be referenced.")
            return
        }
        appendToComposer(target.ref, reference)
    }

    suspend fun revealInFiles(target: SessionTarget, path: String) {
        setRailPane(RailPane.Files)
        if (_state.value.files[target.ref]?.rootPath == null) {
            refreshFiles(target)
        }
        val root = _state.value.files[target.ref]?.rootPath ?: return
        if (!workspaceContains(root, path)) {
            reportError("“$path” is outside the session’s folder ($root).")
            return
        }
        val folders = mutableListOf<String>()
        var current = workspaceParent(path)
        while (current != null && workspaceContains(root, current) && current != root) {
            folders.add(0, current)
            current = workspaceParent(current)
        }
        for (folder in folders) {
            updateFilesPane(target.ref) { it.copy(expanded = it.expanded + folder) }
            if (_state.value.files[target.ref]?.listings?.get(folder)?.value == null) {
                loadFolder(target, folder)
            }
        }
        updateFilesPane(target.ref) { it.copy(selected = path) }
    }

    // MARK: - Preview (`HermesAppModel+Workspace.swift:340-505`, Mobile Preview MR A D2/D4/D5/D6/D7)

    fun previewFileBinding(token: String): PreviewFileBinding? = fileBindings[token]

    /**
     * Reads one confined file inside [binding]'s bound root. Called directly on WebView's
     * background IO thread from `PreviewFileInterceptor` (never dispatched to Main).
     */
    suspend fun readPreviewFile(binding: PreviewFileBinding, hostPath: String): FsImage {
        if (binding.loadJob.isCancelled) throw CancellationException("Preview load cancelled")
        if (isGatewayPaused(binding.ref.gatewayId)) throw HermesException.Unavailable("Gateway is paused.")
        if (!isConnected(binding.ref.gatewayId)) throw HermesException.Unavailable("Not connected to the gateway.")
        return client.fsReadFile(
            binding.ref.gatewayId,
            binding.profile,
            binding.ref.sessionId,
            binding.root.confinePath,
            hostPath,
        )
    }

    private fun isGatewayLive(gatewayId: String): Boolean =
        isConnected(gatewayId) && !isGatewayPaused(gatewayId) &&
            !(isP2pSuspended() && gateways().any { it.id == gatewayId && it.isP2p })

    private fun isPreviewVisibleFor(ref: SessionRef): Boolean =
        isRailVisible && railPane == RailPane.Preview && isAppActive() && selectedSession()?.ref == ref

    private fun ensureProjectsLoaded(profileScope: ProfileScope) {
        scope.launch { readProjects(profileScope, false) }
    }

    private fun chooseTabFileRoot(ref: SessionRef, filePath: String): PreviewRoot? {
        val session = sessionFor(ref)
        val profile = session?.profile ?: "default"
        val profileScope = ProfileScope(ref.gatewayId, profile)
        val cwd = session?.marks?.value?.info?.cwd
        val profileHomes = profileHomesFor(ref.gatewayId)
        val (tree, stored) = projectsOf(profileScope)
        // Prefer the shared stored-project lookup (covers storedSessionId too); fall back to
        // core's Preview folder selector for auto git-root projects and cwd-matched stored
        // projects when the tree is absent or has not listed the chat yet.
        val folders = projectFolders(sessionIds(ref), tree, stored)?.folders
            ?: selectPreviewProjectFolders(
                nodes = tree?.projects.orEmpty(),
                stored = stored.orEmpty(),
                sessionId = ref.sessionId,
                cwd = cwd,
                profileHomes = profileHomes,
            )
        return choosePreviewFileRoot(filePath, folders, profileHomes)
    }

    private fun ensureFileBinding(ref: SessionRef, tab: PreviewTab): PreviewFileBinding? {
        if (!tab.usesWebView) return null
        val fileTarget = tab.target as? PreviewTarget.File ?: return null
        val token = tab.fileToken ?: return null
        val root = tab.fileRoot ?: return null
        val profile = sessionFor(ref)?.profile ?: "default"
        val existing = fileBindings[token]
        if (existing != null &&
            !existing.loadJob.isCancelled &&
            existing.ref == ref &&
            existing.tabId == tab.id &&
            existing.profile == profile &&
            existing.root == root &&
            existing.entryPath == fileTarget.path &&
            existing.reloadToken == tab.reloadToken
        ) {
            return existing
        }
        cancelFileBindings { it.token == token || (it.ref == ref && it.tabId == tab.id) }
        val created = PreviewFileBinding(
            ref = ref,
            tabId = tab.id,
            profile = profile,
            token = token,
            root = root,
            entryPath = fileTarget.path,
            reloadToken = tab.reloadToken,
        )
        fileBindings[token] = created
        return created
    }

    private fun cancelFileBindings(predicate: (PreviewFileBinding) -> Boolean) {
        val iterator = fileBindings.entries.iterator()
        while (iterator.hasNext()) {
            val entry = iterator.next()
            if (predicate(entry.value)) {
                entry.value.cancel()
                iterator.remove()
            }
        }
    }

    private fun stopPreviewStatWork() {
        previewStatPollJob?.cancel()
        previewStatPollJob = null
        pollOwner = null
        previewStatRequestJob?.cancel()
        previewStatRequestJob = null
        activeStatTarget = null
    }

    private fun cancelPreviewJobs(keep: Pair<SessionRef, String>? = null) {
        previewForwardJobs.keys.filter { it != keep }.forEach {
            previewForwardJobs.remove(it)?.cancel()
        }
        previewNativeFileJobs.keys.filter { it != keep }.forEach { key ->
            previewNativeFileJobs.remove(key)?.cancel()
            updatePreviewPane(key.first) { pane ->
                if (pane.files[key.second]?.content is LoadState.Loading) {
                    pane.copy(files = pane.files - key.second)
                } else {
                    pane
                }
            }
        }
    }

    fun resolvePreviewAddress(ref: SessionRef, source: String): PreviewTarget? {
        val gateway = gateways().firstOrNull { it.id == ref.gatewayId } ?: return null
        val trimmed = source.trim()
        if (trimmed.isEmpty()) return null
        return resolvePreviewTarget(trimmed, sessionFor(ref)?.marks?.value?.info?.cwd, gateway)
    }

    fun openPreview(
        ref: SessionRef,
        source: String,
        label: String = "",
        reveal: Boolean = true,
        provenance: PreviewProvenance = PreviewProvenance.Address,
    ) {
        val gateway = gateways().firstOrNull { it.id == ref.gatewayId } ?: return
        val trimmed = source.trim()
        if (trimmed.isEmpty()) return
        val cwd = sessionFor(ref)?.marks?.value?.info?.cwd
        var target = when (provenance) {
            PreviewProvenance.File -> resolvePreviewFileTarget(trimmed, cwd)
            PreviewProvenance.Address -> resolvePreviewTarget(trimmed, cwd, gateway)
        }
        if (target is PreviewTarget.Web && isReservedGatewayWebUrl(target.url, gateways(), discoveredPorts())) {
            target = PreviewTarget.Unsupported(target = target.url, reason = RESERVED_GATEWAY_PORT_REASON)
        }
        val dedupeKey = when (val t = target) {
            is PreviewTarget.File -> "file:${t.path}"
            is PreviewTarget.Web -> "web:${t.url.trimEnd('/')}"
            else -> "msg:$trimmed"
        }
        val currentPane = _state.value.previews[ref] ?: PreviewPane()
        val existing = currentPane.tabs.firstOrNull { it.dedupeKey == dedupeKey || it.source == trimmed }
        if (existing != null) {
            if (existing.target is PreviewTarget.File) {
                val updatedRoot = chooseTabFileRoot(ref, existing.target.path)
                if (updatedRoot != null && updatedRoot != existing.fileRoot && !currentPane.files[existing.id].hasActiveEdit) {
                    cancelFileBindings { it.ref == ref && it.tabId == existing.id }
                    previewNativeFileJobs.remove(ref to existing.id)?.cancel()
                    updatePreviewPane(ref) { pane ->
                        pane.copy(
                            tabs = pane.tabs.map { tab ->
                                if (tab.id != existing.id) tab else tab.copy(
                                    fileRoot = updatedRoot,
                                    page = if (tab.usesWebView) LoadState.Loading else null,
                                    watch = PreviewTabWatch(backoffMs = previewStatPollBaseMs),
                                    reloadToken = tab.reloadToken + 1,
                                    crashed = false,
                                    loadError = null,
                                )
                            },
                            selectedId = existing.id,
                            files = pane.files - existing.id,
                        )
                    }
                } else {
                    updatePreviewPane(ref) { it.copy(selectedId = existing.id) }
                }
            } else {
                updatePreviewPane(ref) { it.copy(selectedId = existing.id) }
            }
            if (reveal && selectedSession()?.ref == ref && canRevealPreview()) {
                showRail(RailPane.Preview)
            } else {
                syncPreviewActivity(reconcileNow = true)
            }
            return
        }
        val tab = buildPreviewTab(ref, trimmed, dedupeKey, label, target)
        updatePreviewPane(ref) { pane ->
            pane.copy(tabs = pane.tabs + tab, selectedId = tab.id)
        }
        if (reveal && selectedSession()?.ref == ref && canRevealPreview()) {
            showRail(RailPane.Preview)
        } else {
            syncPreviewActivity()
        }
    }

    private fun buildPreviewTab(
        ref: SessionRef,
        source: String,
        dedupeKey: String,
        label: String,
        target: PreviewTarget,
    ): PreviewTab = when (target) {
        is PreviewTarget.File -> {
            val root = chooseTabFileRoot(ref, target.path)
            if (root == null) {
                PreviewTab(
                    source = source,
                    dedupeKey = "msg:$source",
                    label = label,
                    target = PreviewTarget.Unsupported(source, "This path cannot be opened in Preview."),
                )
            } else {
                val token = UUID.randomUUID().toString().lowercase()
                val kind = classifyFilePreview(target.path)
                val mode = if (kind == FilePreviewKind.SOURCE_ONLY) PreviewMode.Source else PreviewMode.Preview
                val origin = previewFileOrigin(token, PreviewOriginMode.SYNTHETIC_HTTPS)
                PreviewTab(
                    source = source,
                    dedupeKey = dedupeKey,
                    label = label,
                    target = target,
                    page = if (kind == FilePreviewKind.WEB_DOCUMENT) LoadState.Loading else null,
                    origin = origin,
                    fileToken = token,
                    fileRoot = root,
                    fileKind = kind,
                    mode = mode,
                    watch = PreviewTabWatch(backoffMs = previewStatPollBaseMs),
                )
            }
        }
        is PreviewTarget.Web -> {
            if (target.forwardPort == null) {
                PreviewTab(
                    source = source,
                    dedupeKey = dedupeKey,
                    label = label,
                    target = target,
                    page = LoadState.Loaded(target.url),
                    origin = target.origin,
                    currentUrl = target.url,
                )
            } else {
                PreviewTab(
                    source = source,
                    dedupeKey = dedupeKey,
                    label = label,
                    target = target,
                    page = LoadState.Loading,
                    currentUrl = target.url,
                )
            }
        }
        else -> PreviewTab(source = source, dedupeKey = dedupeKey, label = label, target = target)
    }

    /**
     * Reconciles every open file tab's [PreviewRoot] when project metadata finishes loading or
     * changes for [scope], upgrading `ExactFile` tabs to `Project` so sibling assets load (D5).
     */
    internal fun reconcilePreviewRoots(scope: ProfileScope) {
        var affectedVisible = false
        for ((ref, pane) in _state.value.previews) {
            if (ref.gatewayId != scope.gatewayId) continue
            val session = sessionFor(ref) ?: continue
            if (session.profile != scope.profile) continue
            val changedIds = mutableSetOf<String>()
            val updatedTabs = pane.tabs.map { tab ->
                val fileTarget = tab.target as? PreviewTarget.File ?: return@map tab
                val nextRoot = chooseTabFileRoot(ref, fileTarget.path) ?: return@map tab
                if (nextRoot == tab.fileRoot || pane.files[tab.id].hasActiveEdit) return@map tab
                changedIds += tab.id
                cancelFileBindings { it.ref == ref && it.tabId == tab.id }
                previewNativeFileJobs.remove(ref to tab.id)?.cancel()
                tab.copy(
                    fileRoot = nextRoot,
                    page = if (tab.usesWebView) LoadState.Loading else null,
                    watch = PreviewTabWatch(backoffMs = previewStatPollBaseMs),
                    reloadToken = tab.reloadToken + 1,
                    crashed = false,
                    loadError = null,
                )
            }
            if (changedIds.isNotEmpty()) {
                updatePreviewPane(ref) { current ->
                    current.copy(tabs = updatedTabs, files = current.files - changedIds)
                }
                if (isPreviewVisibleFor(ref) && pane.selected?.id in changedIds) {
                    affectedVisible = true
                }
            }
        }
        if (affectedVisible) {
            stopPreviewStatWork()
            syncPreviewActivity()
        }
    }

    /** Single visibility-driven lifecycle sync for loading, forwarding, bindings, and stat watch (D5/D6). */
    internal fun syncPreviewActivity(reconcileNow: Boolean = false) {
        val session = selectedSession()
        val visible = session != null && isPreviewVisibleFor(session.ref)
        val tab = if (visible) _state.value.previews[session.ref]?.selected else null
        val live = session != null && isGatewayLive(session.ref.gatewayId)

        if (!visible || tab == null || !live) {
            stopPreviewStatWork()
            cancelFileBindings { true }
            cancelPreviewJobs()
            return
        }

        val ref = session.ref
        val keep = ref to tab.id
        cancelFileBindings { it.ref != ref || it.tabId != tab.id }
        cancelPreviewJobs(keep = keep)

        when (val target = tab.target) {
            is PreviewTarget.Web -> {
                stopPreviewStatWork()
                val port = target.forwardPort ?: return
                val key = ref to tab.id
                if (tab.page !is LoadState.Loaded && tab.page !is LoadState.Failed && previewForwardJobs[key]?.isActive != true) {
                    val job = scope.launch {
                        try {
                            forwardPreview(ref, tab.id, target.url, port)
                        } finally {
                            if (previewForwardJobs[key] === coroutineContext[Job]) previewForwardJobs.remove(key)
                        }
                    }
                    if (job.isActive) previewForwardJobs[key] = job
                }
            }
            is PreviewTarget.File -> {
                val root = tab.fileRoot ?: return
                val token = tab.fileToken ?: return
                if (root is PreviewRoot.ExactFile) {
                    ensureProjectsLoaded(ProfileScope(ref.gatewayId, session.profile))
                }
                if (tab.usesWebView) {
                    ensureFileBinding(ref, tab)
                } else {
                    cancelFileBindings { it.ref == ref && it.tabId == tab.id }
                }
                // On reconnect, keep the draft and its original text for the save conflict check.
                if (_state.value.previews[ref]?.files?.get(tab.id).hasActiveEdit) return
                val watch = tab.watch ?: PreviewTabWatch(backoffMs = previewStatPollBaseMs)
                if (watch.needsBaseline) {
                    dispatchPreviewStat(ref, tab.id, tab.reloadToken, root.confinePath, target.path, isBaseline = true)
                    return
                }
                if (tab.crashed || tab.restRefused) {
                    stopPreviewStatWork()
                    return
                }
                if (tab.usesWebView) {
                    val entryUrl = previewFileEntryUrl(root, token, PreviewOriginMode.SYNTHETIC_HTTPS)
                    if (entryUrl != null && tab.page !is LoadState.Loaded && tab.page !is LoadState.Failed) {
                        updatePreviewTab(ref, tab.id) { it.copy(page = LoadState.Loaded(entryUrl)) }
                    }
                } else if (_state.value.previews[ref]?.files?.get(tab.id) == null) {
                    launchLoadPreviewNativeFile(ref, tab.id, root.confinePath, target.path)
                }
                if (reconcileNow) {
                    dispatchPreviewStat(ref, tab.id, tab.reloadToken, root.confinePath, target.path, isBaseline = false)
                }
                ensurePreviewStatPoller(ref, tab.id)
            }
            else -> stopPreviewStatWork()
        }
    }

    private fun ensurePreviewStatPoller(ref: SessionRef, tabId: String) {
        val owner = ref to tabId
        if (previewStatPollJob?.isActive == true && pollOwner == owner) {
            return
        }
        previewStatPollJob?.cancel()
        pollOwner = owner
        previewStatPollJob = scope.launch {
            try {
                while (isActive) {
                    val tab = _state.value.previews[ref]?.selected
                    if (!isPreviewVisibleFor(ref) || !isGatewayLive(ref.gatewayId) || tab == null || tab.id != tabId || !tab.isFile || tab.crashed || tab.restRefused) {
                        break
                    }
                    val delayMs = (tab.watch?.backoffMs ?: previewStatPollBaseMs)
                        .coerceIn(previewStatPollBaseMs.coerceAtLeast(1L), previewStatPollMaxMs.coerceAtLeast(previewStatPollBaseMs))
                    delay(delayMs)
                    val latest = _state.value.previews[ref]?.selected
                    if (!isPreviewVisibleFor(ref) || !isGatewayLive(ref.gatewayId) || latest == null || latest.id != tabId || latest.crashed || latest.restRefused) {
                        break
                    }
                    val fileTarget = latest.target as? PreviewTarget.File ?: break
                    val root = latest.fileRoot ?: break
                    if (latest.watch?.needsBaseline == true) continue
                    dispatchPreviewStat(ref, tabId, latest.reloadToken, root.confinePath, fileTarget.path, isBaseline = false)
                }
            } finally {
                if (pollOwner == owner) {
                    pollOwner = null
                }
            }
        }
    }

    private fun dispatchPreviewStat(
        ref: SessionRef,
        tabId: String,
        reloadToken: Int,
        rootPath: String,
        filePath: String,
        isBaseline: Boolean,
    ) {
        if (_state.value.previews[ref]?.files?.get(tabId).hasActiveEdit) return
        val requestKey = Triple(ref, tabId, reloadToken)
        if (previewStatRequestJob?.isActive == true && activeStatTarget == requestKey) return
        previewStatRequestJob?.cancel()
        activeStatTarget = requestKey
        val profile = sessionFor(ref)?.profile ?: "default"
        previewStatRequestJob = scope.launch {
            try {
                val stat = client.fsStat(ref.gatewayId, profile, ref.sessionId, rootPath, filePath)
                if (!isPreviewVisibleFor(ref) || !isGatewayLive(ref.gatewayId)) return@launch
                val current = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == tabId } ?: return@launch
                val currentTarget = current.target as? PreviewTarget.File ?: return@launch
                if (current.reloadToken != reloadToken || currentTarget.path != filePath) return@launch
                val watch = current.watch ?: PreviewTabWatch(backoffMs = previewStatPollBaseMs)
                // Keep the original text for the conflict check until the draft is saved or cancelled.
                if (_state.value.previews[ref]?.files?.get(tabId).hasActiveEdit) return@launch
                val decision = previewStatDecision(watch.stamp, watch.missedBaseline, stat.stamp)
                val nextWatch = watch.copy(
                    stamp = stat.stamp,
                    needsBaseline = false,
                    missedBaseline = false,
                    backoffMs = previewStatPollBaseMs,
                )
                when (decision) {
                    PreviewStatDecision.BASELINE_SET -> {
                        val root = current.fileRoot ?: return@launch
                        val token = current.fileToken ?: return@launch
                        val entryUrl = previewFileEntryUrl(root, token, PreviewOriginMode.SYNTHETIC_HTTPS)
                        updatePreviewTab(ref, tabId) { tab ->
                            tab.copy(
                                watch = nextWatch,
                                loadError = null,
                                page = if (tab.usesWebView && entryUrl != null) LoadState.Loaded(entryUrl) else tab.page,
                            )
                        }
                        val updated = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == tabId } ?: return@launch
                        if (updated.usesWebView) {
                            ensureFileBinding(ref, updated)
                        } else {
                            launchLoadPreviewNativeFile(ref, tabId, root.confinePath, filePath)
                        }
                        ensurePreviewStatPoller(ref, tabId)
                    }
                    PreviewStatDecision.UNCHANGED -> {
                        updatePreviewTab(ref, tabId) { it.copy(watch = nextWatch) }
                        if (isBaseline) {
                            syncPreviewActivity()
                        } else {
                            ensurePreviewStatPoller(ref, tabId)
                        }
                    }
                    PreviewStatDecision.CHANGED -> {
                        val root = current.fileRoot ?: return@launch
                        val token = current.fileToken ?: return@launch
                        val entryUrl = previewFileEntryUrl(root, token, PreviewOriginMode.SYNTHETIC_HTTPS)
                        cancelFileBindings { it.ref == ref && it.tabId == tabId }
                        previewNativeFileJobs.remove(ref to tabId)?.cancel()
                        updatePreviewPane(ref) { pane ->
                            pane.copy(
                                tabs = pane.tabs.map { tab ->
                                    if (tab.id != tabId) tab else tab.copy(
                                        watch = nextWatch,
                                        reloadToken = tab.reloadToken + 1,
                                        crashed = false,
                                        loadError = null,
                                        page = if (tab.usesWebView && entryUrl != null) LoadState.Loaded(entryUrl) else tab.page,
                                    )
                                },
                                files = pane.files - tabId,
                            )
                        }
                        val reloaded = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == tabId } ?: return@launch
                        if (reloaded.usesWebView) {
                            ensureFileBinding(ref, reloaded)
                        } else {
                            launchLoadPreviewNativeFile(ref, tabId, root.confinePath, filePath)
                        }
                        ensurePreviewStatPoller(ref, tabId)
                    }
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                val current = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == tabId } ?: return@launch
                if (current.reloadToken != reloadToken || _state.value.previews[ref]?.files?.get(tabId).hasActiveEdit) return@launch
                val watch = current.watch ?: PreviewTabWatch(backoffMs = previewStatPollBaseMs)
                if (isRequireRestError(e)) {
                    val message = e.chatMessage()
                    cancelFileBindings { it.ref == ref && it.tabId == tabId }
                    updatePreviewPane(ref) { pane ->
                        pane.copy(
                            tabs = pane.tabs.map { tab ->
                                if (tab.id != tabId) tab else tab.copy(
                                    watch = watch.copy(needsBaseline = false),
                                    restRefused = true,
                                    loadError = message,
                                    page = if (tab.usesWebView) LoadState.Failed(message) else tab.page,
                                )
                            },
                            files = if (current.usesNativeFileView) {
                                pane.files + (tabId to OpenFile(ref = ref, profile = profile, root = rootPath, path = filePath, content = LoadState.Failed(message)))
                            } else {
                                pane.files
                            },
                        )
                    }
                    stopPreviewStatWork()
                    return@launch
                }
                val isNotFound = (e as? HermesException.Rpc)?.code == 404L
                val nextBackoff = (watch.backoffMs * 2L).coerceAtMost(previewStatPollMaxMs)
                val nextWatch = watch.copy(
                    needsBaseline = false,
                    missedBaseline = watch.missedBaseline || (watch.stamp == null) || isNotFound,
                    backoffMs = nextBackoff,
                )
                val root = current.fileRoot
                val token = current.fileToken
                val entryUrl = if (root != null && token != null) {
                    previewFileEntryUrl(root, token, PreviewOriginMode.SYNTHETIC_HTTPS)
                } else {
                    null
                }
                updatePreviewTab(ref, tabId) { tab ->
                    tab.copy(
                        watch = nextWatch,
                        page = if (isBaseline && tab.usesWebView && entryUrl != null) LoadState.Loaded(entryUrl) else tab.page,
                    )
                }
                if (isBaseline) {
                    val updated = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == tabId }
                    if (updated != null) {
                        if (updated.usesWebView) {
                            ensureFileBinding(ref, updated)
                        } else if (root != null) {
                            launchLoadPreviewNativeFile(ref, tabId, root.confinePath, filePath)
                        }
                    }
                }
                if (isPreviewVisibleFor(ref) && isGatewayLive(ref.gatewayId)) {
                    ensurePreviewStatPoller(ref, tabId)
                }
            } finally {
                if (activeStatTarget == requestKey) {
                    activeStatTarget = null
                }
            }
        }
    }

    internal fun reconcilePreviewStat(ref: SessionRef) {
        if (!isPreviewVisibleFor(ref) || !isGatewayLive(ref.gatewayId)) return
        val selected = _state.value.previews[ref]?.selected ?: return
        val fileTarget = selected.target as? PreviewTarget.File ?: return
        val root = selected.fileRoot ?: return
        if (selected.crashed || selected.watch?.needsBaseline == true) return
        dispatchPreviewStat(ref, selected.id, selected.reloadToken, root.confinePath, fileTarget.path, isBaseline = false)
    }

    private fun launchLoadPreviewNativeFile(ref: SessionRef, tabId: String, rootPath: String, path: String) {
        val key = ref to tabId
        previewNativeFileJobs.remove(key)?.cancel()
        val job = scope.launch {
            try {
                loadPreviewFile(ref, tabId, rootPath, path)
            } finally {
                if (previewNativeFileJobs[key] === coroutineContext[Job]) previewNativeFileJobs.remove(key)
            }
        }
        if (job.isActive) previewNativeFileJobs[key] = job
    }

    private fun forwardedPorts(gatewayId: String): Set<UShort> {
        val ports = mutableSetOf<UShort>()
        for ((ref, pane) in _state.value.previews) {
            if (ref.gatewayId != gatewayId) continue
            for (tab in pane.tabs) {
                val web = tab.target as? PreviewTarget.Web ?: continue
                web.forwardPort?.let { ports.add(it) }
            }
        }
        return ports
    }

    private fun changingPreviewTabs(gatewayId: String, change: () -> Unit) {
        val before = forwardedPorts(gatewayId)
        change()
        val after = forwardedPorts(gatewayId)
        for (port in (before - after).sorted()) {
            releasePreviewPort(gatewayId, port)
        }
    }

    private fun releasePreviewPort(gatewayId: String, remotePort: UShort) {
        val releaser = previewForwardReleaser
        val active = activePreviewForwards.remove(gatewayId to remotePort)
        scope.launch {
            try {
                if (releaser != null) {
                    releaser(gatewayId, remotePort)
                } else if (active != null) {
                    client.releasePreview(gatewayId, active)
                }
            } catch (_: Exception) {
            }
        }
    }

    suspend fun forwardPreview(ref: SessionRef, tabId: String, url: String, port: UShort) {
        if (!isGatewayLive(ref.gatewayId)) return
        updatePreviewTab(ref, tabId) { it.copy(page = LoadState.Loading, loadError = null) }
        try {
            val key = ref.gatewayId to port
            var acquiredLease: SshPreview? = null
            val localPort = previewForwarder?.invoke(ref.gatewayId, port)
                ?: activePreviewForwards[key]?.localPort
                ?: run {
                    val lease = client.forwardPreview(ref.gatewayId, port)
                    acquiredLease = lease
                    lease.localPort
                }
            val tabStillOpen = _state.value.previews[ref]?.tabs?.any { it.id == tabId } == true
            if (!isGatewayLive(ref.gatewayId) || !tabStillOpen) {
                acquiredLease?.let { lease ->
                    if (isGatewayLive(ref.gatewayId) && forwardedPorts(ref.gatewayId).contains(port) && !activePreviewForwards.containsKey(key)) {
                        activePreviewForwards[key] = lease
                    } else {
                        scope.launch {
                            try { client.releasePreview(ref.gatewayId, lease) } catch (_: Exception) {}
                        }
                    }
                }
                return
            }
            val effectiveLocalPort = acquiredLease?.let { lease ->
                val existing = activePreviewForwards[key]
                if (existing == null) {
                    activePreviewForwards[key] = lease
                    lease.localPort
                } else {
                    if (existing.leaseId != lease.leaseId) {
                        scope.launch {
                            try { client.releasePreview(ref.gatewayId, lease) } catch (_: Exception) {}
                        }
                    }
                    existing.localPort
                }
            } ?: localPort
            val forwarded = previewForwardedUrl(url, effectiveLocalPort)
                ?: throw IllegalStateException("the forwarded address could not be built")
            updatePreviewTab(ref, tabId) {
                it.copy(
                    page = LoadState.Loaded(forwarded),
                    origin = "http://127.0.0.1:$effectiveLocalPort",
                )
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            val tabStillOpen = _state.value.previews[ref]?.tabs?.any { it.id == tabId } == true
            if (!tabStillOpen || !isGatewayLive(ref.gatewayId)) return
            val message = if (e is HermesException.Unavailable) {
                e.chatMessage()
            } else {
                "This page is on the gateway host’s port $port: ${e.chatMessage()}"
            }
            updatePreviewTab(ref, tabId) {
                it.copy(page = LoadState.Failed(message))
            }
        }
    }

    private fun PreviewTab.withMarkdownLimit(content: LoadState<FileContent>): PreviewTab {
        if (fileKind != FilePreviewKind.MARKDOWN) return this
        val truncated = (content.value as? FileContent.Text)?.file?.truncated == true
        return copy(markdownTruncated = truncated, mode = if (truncated) PreviewMode.Source else mode)
    }

    private suspend fun loadPreviewFile(ref: SessionRef, tabId: String, root: String, path: String) {
        if (!isGatewayLive(ref.gatewayId)) return
        val target = railTarget(ref) ?: return
        val tab = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == tabId } ?: return
        val rev = revisionCounter.incrementAndGet()
        val initial = OpenFile(ref = ref, profile = target.profile, root = root, path = path, revision = rev)
        updatePreviewPane(ref) { it.copy(files = it.files + (tabId to initial)) }
        fun commit(content: LoadState<FileContent>) = updatePreviewPane(ref) { pane ->
            val ex = pane.files[tabId]?.takeIf { it.id == initial.id && it.revision == rev } ?: return@updatePreviewPane pane
            pane.copy(
                files = pane.files + (tabId to ex.copy(content = content)),
                tabs = pane.tabs.map { if (it.id == tabId) it.withMarkdownLimit(content) else it },
            )
        }
        val onPlain: (FileContent.Text) -> Unit = { commit(LoadState.Loaded(it)) }
        val content = if (tab.showsSource || tab.fileKind == FilePreviewKind.MARKDOWN) readTextFileOnly(target, root, path, onPlain) else readFileContent(target, root, path, onPlain)
        commit(content)
    }

    private suspend fun readTextFileOnly(
        target: SessionTarget,
        root: String,
        path: String,
        onPlain: ((FileContent.Text) -> Unit)? = null,
    ): LoadState<FileContent> = try {
        readTextContent(target, root, path, { "This file is binary ($it); source view shows text only." }, onPlain)
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        LoadState.Failed(e.chatMessage())
    }

    fun setPreviewMode(ref: SessionRef, id: String, mode: PreviewMode) {
        val tab = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == id } ?: return
        if (!tab.canToggleSource || tab.mode == mode) return
        if (tab.fileKind == FilePreviewKind.MARKDOWN) {
            updatePreviewTab(ref, id) { it.copy(mode = mode) }
            return
        }
        val root = tab.fileRoot ?: return
        val fileTarget = tab.target as? PreviewTarget.File ?: return
        cancelFileBindings { it.ref == ref && it.tabId == id }
        previewNativeFileJobs.remove(ref to id)?.cancel()
        updatePreviewPane(ref) { pane ->
            pane.copy(
                tabs = pane.tabs.map { t ->
                    if (t.id != id) t else t.copy(
                        mode = mode,
                        crashed = false,
                        loadError = null,
                        page = if (mode == PreviewMode.Preview && t.fileToken != null) {
                            previewFileEntryUrl(root, t.fileToken, PreviewOriginMode.SYNTHETIC_HTTPS)
                                ?.let { LoadState.Loaded(it) } ?: LoadState.Loading
                        } else {
                            t.page
                        },
                    )
                },
                files = if (mode == PreviewMode.Source) pane.files - id else pane.files,
            )
        }
        if (mode == PreviewMode.Source && isGatewayLive(ref.gatewayId)) {
            launchLoadPreviewNativeFile(ref, id, root.confinePath, fileTarget.path)
        }
        syncPreviewActivity()
    }

    fun onPreviewRenderProcessGone(ref: SessionRef, id: String) {
        cancelFileBindings { it.ref == ref && it.tabId == id }
        stopPreviewStatWork()
        updatePreviewTab(ref, id) { it.copy(crashed = true) }
    }

    fun onPreviewEntryError(ref: SessionRef, id: String, message: String) {
        scope.launch {
            updatePreviewTab(ref, id) { it.copy(loadError = message) }
        }
    }

    fun onPreviewPageFinished(ref: SessionRef, id: String, loadedUrl: String) {
        val tab = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == id } ?: return
        when (val target = tab.target) {
            is PreviewTarget.Web -> {
                if (loadedUrl.startsWith("http://") || loadedUrl.startsWith("https://")) {
                    val displayUrl = if (target.forwardPort != null) {
                        val localOrigin = tab.origin ?: return
                        if (!loadedUrl.startsWith(localOrigin)) return
                        val rest = loadedUrl.substring(localOrigin.length)
                        if (rest.isNotEmpty() && rest[0] != '/' && rest[0] != '?' && rest[0] != '#') return
                        target.origin + rest
                    } else {
                        loadedUrl
                    }
                    updatePreviewTab(ref, id) { it.copy(currentUrl = displayUrl) }
                }
            }
            is PreviewTarget.File -> {
                val root = tab.fileRoot ?: return
                val token = tab.fileToken ?: return
                val resolvedPath = previewFileRequestPath(root, token, PreviewOriginMode.SYNTHETIC_HTTPS, loadedUrl)
                    ?: return
                if (resolvedPath == target.path) return
                val rel = previewFileRequestRelativePath(token, PreviewOriginMode.SYNTHETIC_HTTPS, loadedUrl)
                val nextRoot = if (root is PreviewRoot.Project && rel != null) {
                    root.copy(relativePath = rel)
                } else {
                    root
                }
                val nextKind = classifyFilePreview(resolvedPath)
                val native = nextKind == FilePreviewKind.MARKDOWN
                if (native) cancelFileBindings { it.ref == ref && it.tabId == id }
                updatePreviewPane(ref) { pane ->
                    pane.copy(
                        tabs = pane.tabs.map { t ->
                            if (t.id != id) t else t.copy(
                                target = PreviewTarget.File(resolvedPath),
                                dedupeKey = "file:$resolvedPath",
                                fileRoot = nextRoot,
                                fileKind = nextKind,
                                mode = if (native || nextKind == FilePreviewKind.BINARY_RENDERABLE) PreviewMode.Preview else t.mode,
                                page = if (native) null else t.page,
                                reloadToken = if (native) t.reloadToken + 1 else t.reloadToken,
                                watch = PreviewTabWatch(needsBaseline = native, backoffMs = previewStatPollBaseMs),
                                loadError = null,
                            )
                        },
                        files = pane.files - id,
                    )
                }
                if (native) {
                    if (_state.value.previews[ref]?.selectedId == id && isPreviewVisibleFor(ref)) syncPreviewActivity()
                    return
                }
                val updated = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == id }
                if (updated != null && updated.usesWebView) {
                    ensureFileBinding(ref, updated)
                }
                reconcilePreviewStat(ref)
            }
            else -> Unit
        }
    }

    fun reloadPreview(ref: SessionRef, id: String) {
        if (_state.value.previews[ref]?.files?.get(id).hasActiveEdit) {
            reportNotice("Save or cancel the Raw edit before reloading.")
            return
        }
        val tab = _state.value.previews[ref]?.tabs?.firstOrNull { it.id == id } ?: return
        if (isGatewayPaused(ref.gatewayId)) return
        cancelFileBindings { it.ref == ref && it.tabId == id }
        previewNativeFileJobs.remove(ref to id)?.cancel()
        when (val target = tab.target) {
            is PreviewTarget.Web -> {
                val port = target.forwardPort
                if (port == null) {
                    updatePreviewTab(ref, id) { it.copy(reloadToken = it.reloadToken + 1, crashed = false, loadError = null) }
                } else {
                    val key = ref to id
                    previewForwardJobs.remove(key)?.cancel()
                    updatePreviewTab(ref, id) {
                        it.copy(page = LoadState.Loading, origin = null, crashed = false, loadError = null, reloadToken = it.reloadToken + 1)
                    }
                    if (isGatewayLive(ref.gatewayId)) {
                        val job = scope.launch {
                            try {
                                forwardPreview(ref, id, target.url, port)
                            } finally {
                                if (previewForwardJobs[key] === coroutineContext[Job]) previewForwardJobs.remove(key)
                            }
                        }
                        if (job.isActive) previewForwardJobs[key] = job
                    }
                }
            }
            is PreviewTarget.File -> {
                val nextRoot = chooseTabFileRoot(ref, target.path) ?: tab.fileRoot
                stopPreviewStatWork()
                updatePreviewPane(ref) { pane ->
                    pane.copy(
                        tabs = pane.tabs.map { t ->
                            if (t.id != id) t else t.copy(
                                fileRoot = nextRoot,
                                page = if (t.usesWebView) LoadState.Loading else null,
                                watch = PreviewTabWatch(backoffMs = previewStatPollBaseMs),
                                reloadToken = t.reloadToken + 1,
                                crashed = false,
                                restRefused = false,
                                loadError = null,
                            )
                        },
                        files = pane.files - id,
                    )
                }
                syncPreviewActivity()
            }
            else -> Unit
        }
    }

    fun selectPreviewTab(ref: SessionRef, id: String) {
        updatePreviewPane(ref) { it.copy(selectedId = id) }
        stopPreviewStatWork()
        syncPreviewActivity(reconcileNow = true)
    }

    private fun canClosePreview(file: OpenFile?): Boolean {
        if (file == null || (!file.saving && !file.hasUnsavedChanges)) return true
        reportNotice("Save or cancel the Raw edit before closing this preview.")
        return false
    }

    fun closePreviewTab(ref: SessionRef, id: String) {
        if (!canClosePreview(_state.value.previews[ref]?.files?.get(id))) return
        cancelFileBindings { it.ref == ref && it.tabId == id }
        previewForwardJobs.remove(ref to id)?.cancel()
        previewNativeFileJobs.remove(ref to id)?.cancel()
        changingPreviewTabs(ref.gatewayId) {
            val pane = _state.value.previews[ref] ?: return@changingPreviewTabs
            val nextTabs = pane.tabs.filterNot { it.id == id }
            val nextSelected = if (pane.selectedId == id) nextTabs.lastOrNull()?.id else pane.selectedId
            updatePreviewPane(ref) {
                it.copy(
                    tabs = nextTabs,
                    selectedId = nextSelected,
                    files = it.files - id,
                )
            }
        }
        stopPreviewStatWork()
        syncPreviewActivity(reconcileNow = true)
    }

    fun closePreviews(ref: SessionRef, matchingUrl: String) {
        val pane = _state.value.previews[ref] ?: return
        val gone = pane.tabs.filter { tab ->
            if (matchingUrl.isEmpty() || tab.source == matchingUrl) return@filter true
            when (val target = tab.target) {
                is PreviewTarget.Web -> {
                    target.url == matchingUrl || target.url.trim('/') == matchingUrl.trim('/')
                }
                is PreviewTarget.Unreachable -> {
                    target.url == matchingUrl || target.url.trim('/') == matchingUrl.trim('/')
                }
                is PreviewTarget.External -> {
                    target.url == matchingUrl || target.url.trim('/') == matchingUrl.trim('/')
                }
                is PreviewTarget.File -> target.path == matchingUrl
                is PreviewTarget.Unsupported -> false
            }
        }.map { it.id }.filter { canClosePreview(pane.files[it]) }.toSet()
        for (id in gone) {
            cancelFileBindings { it.ref == ref && it.tabId == id }
            previewForwardJobs.remove(ref to id)?.cancel()
            previewNativeFileJobs.remove(ref to id)?.cancel()
        }
        changingPreviewTabs(ref.gatewayId) {
            val nextTabs = pane.tabs.filterNot { it.id in gone }
            val nextSelected = if (pane.selectedId != null && pane.selectedId in gone) {
                nextTabs.lastOrNull()?.id
            } else {
                pane.selectedId
            }
            updatePreviewPane(ref) {
                it.copy(
                    tabs = nextTabs,
                    selectedId = nextSelected,
                    files = it.files - gone,
                )
            }
        }
        if (gone.isNotEmpty()) {
            stopPreviewStatWork()
            syncPreviewActivity(reconcileNow = true)
        }
    }

    internal fun onAppActiveChanged(active: Boolean) {
        if (!active) {
            stopPreviewStatWork()
            cancelFileBindings { true }
            cancelPreviewJobs()
        } else {
            syncPreviewActivity(reconcileNow = true)
        }
    }

    internal fun onSelectedSessionChanged() {
        stopPreviewStatWork()
        syncPreviewActivity(reconcileNow = true)
    }

    internal fun onGatewayConnected(gatewayId: String) {
        if (selectedSession()?.ref?.gatewayId == gatewayId) {
            syncPreviewActivity(reconcileNow = true)
        }
    }

    internal fun onGatewayInactive(gatewayId: String) {
        cancelFileBindings { it.ref.gatewayId == gatewayId }
        previewForwardJobs.keys.filter { it.first.gatewayId == gatewayId }.forEach {
            previewForwardJobs.remove(it)?.cancel()
        }
        previewNativeFileJobs.keys.filter { it.first.gatewayId == gatewayId }.forEach {
            previewNativeFileJobs.remove(it)?.cancel()
        }
        if (selectedSession()?.ref?.gatewayId == gatewayId || activeStatTarget?.first?.gatewayId == gatewayId) {
            stopPreviewStatWork()
        }
        // Reset file tabs on this gateway to capture a fresh baseline once reconnected/resumed.
        _state.update { current ->
            val updated = current.previews.mapValues { (ref, pane) ->
                if (ref.gatewayId != gatewayId) return@mapValues pane
                pane.copy(
                    tabs = pane.tabs.map { tab ->
                        if (tab.isFile) {
                            tab.copy(
                                watch = PreviewTabWatch(backoffMs = previewStatPollBaseMs),
                                page = if (tab.usesWebView) LoadState.Loading else tab.page,
                                restRefused = false,
                                loadError = null,
                            )
                        } else {
                            tab
                        }
                    },
                    files = pane.files.filterValues { it.hasActiveEdit },
                )
            }
            current.copy(previews = updated)
        }
        dropForwardedPreviews(gatewayId)
    }

    fun dropForwardedPreviews(gatewayId: String) {
        activePreviewForwards.keys.removeAll { it.first == gatewayId }
        cancelFileBindings { it.ref.gatewayId == gatewayId }
        previewForwardJobs.keys.filter { it.first.gatewayId == gatewayId }.forEach {
            previewForwardJobs.remove(it)?.cancel()
        }
        _state.update { current ->
            val updated = current.previews.mapValues { (ref, pane) ->
                if (ref.gatewayId != gatewayId) return@mapValues pane
                pane.copy(
                    tabs = pane.tabs.map { tab ->
                        val web = tab.target as? PreviewTarget.Web
                        if (web?.forwardPort != null) {
                            tab.copy(
                                page = LoadState.Loading,
                                origin = null,
                                loadError = null,
                            )
                        } else {
                            tab
                        }
                    },
                )
            }
            current.copy(previews = updated)
        }
    }

    /**
     * Called when real P2P suspension runs after background grace expires (`client.p2pSuspend()`):
     * core has retired all P2P preview listeners, so clear cached P2P leases and mark forwarded
     * tabs to re-acquire automatically when the app resumes and the gateway is live.
     */
    internal fun onP2pSuspended() {
        val p2pIds = gateways().filter { it.isP2p }.map { it.id }.toSet()
        if (p2pIds.isEmpty()) return
        activePreviewForwards.keys.removeAll { it.first in p2pIds }
        previewForwardJobs.keys.filter { it.first.gatewayId in p2pIds }.forEach {
            previewForwardJobs.remove(it)?.cancel()
        }
        _state.update { current ->
            val updated = current.previews.mapValues { (ref, pane) ->
                if (ref.gatewayId !in p2pIds) return@mapValues pane
                pane.copy(
                    tabs = pane.tabs.map { tab ->
                        val web = tab.target as? PreviewTarget.Web
                        if (web?.forwardPort != null && tab.page !is LoadState.Failed) {
                            tab.copy(page = LoadState.Loading, origin = null)
                        } else {
                            tab
                        }
                    },
                )
            }
            current.copy(previews = updated)
        }
    }

    // MARK: - Events & Background Activity (`HermesAppModel+Workspace.swift:507-595`)

    internal fun onSessionEvent(ref: SessionRef, event: SessionEvent) {
        when (event) {
            is SessionEvent.Subagent -> {
                if (sessionFor(ref) == null) return
                updateActivityPane(ref) { it.apply(event.eventType, event.update) }
            }
            is SessionEvent.PreviewOpen -> {
                openPreview(
                    ref = ref,
                    source = event.url,
                    label = event.label,
                    reveal = selectedSession()?.ref == ref,
                )
            }
            is SessionEvent.PreviewClose -> {
                if (selectedSession()?.ref != ref) return
                closePreviews(ref, event.url)
            }
            is SessionEvent.AgentTerminalOutput -> {
                if (sessionFor(ref) == null) return
                updateActivityPane(ref) {
                    it.copy(terminalStreams = it.terminalStreams.append(event.processId, event.chunk))
                }
            }
            is SessionEvent.TerminalClose -> {
                if (sessionFor(ref) == null) return
                updateActivityPane(ref) { it.copy(terminalStreams = it.terminalStreams.close(event.processId)) }
                val known = _state.value.activity[ref]?.processes?.value?.any { it.processId == event.processId } == true
                if (known) scheduleRailRefresh(ref, RailPane.Activity)
            }
            is SessionEvent.ToolComplete -> {
                if (_state.value.reviews[ref] != null && (event.inlineDiff != null || changesFiles(event.name))) {
                    scheduleRailRefresh(ref, RailPane.Review)
                }
                if (event.name == "terminal" || event.name.startsWith("process")) {
                    scheduleRailRefresh(ref, RailPane.Activity)
                }
                if (isPreviewVisibleFor(ref) && (event.inlineDiff != null || changesFiles(event.name))) {
                    reconcilePreviewStat(ref)
                }
            }
            is SessionEvent.MessageComplete -> {
                if (_state.value.reviews[ref] != null) scheduleRailRefresh(ref, RailPane.Review)
                if (_state.value.activity[ref]?.roster != null || !backgroundActivity(ref).isEmpty) {
                    scheduleRailRefresh(ref, RailPane.Activity)
                }
            }
            is SessionEvent.Status -> {
                if (event.kind == "process") {
                    scheduleRailRefresh(ref, RailPane.Activity)
                }
            }
            else -> Unit
        }
    }

    fun backgroundActivity(ref: SessionRef): BackgroundActivity {
        val pane = _state.value.activity[ref]
        return BackgroundActivity(
            processes = pane?.processes?.value?.filter { it.isRunning }.orEmpty(),
            subagents = pane?.subagents?.filterNot { it.isTerminal }.orEmpty(),
        )
    }

    suspend fun refreshActivity(target: SessionTarget) {
        if (sessionFor(target.ref) == null) return
        refreshProcesses(target)
        refreshSubagents(target)
    }

    suspend fun refreshProcesses(target: SessionTarget) {
        if (sessionFor(target.ref) == null) return
        // Create the pane first (only for an open session): its id lets an answer that comes back
        // after a close (and maybe a reopen) be dropped.
        updateActivityPane(target.ref) { it }
        val existing = _state.value.activity.getValue(target.ref)
        val paneId = existing.id
        if (existing.processes == null) {
            updateActivityPane(target.ref) { it.copy(processes = LoadState.Loading) }
        }
        try {
            val rows = client.processList(target.ref.gatewayId, target.ref.sessionId, target.profile)
            if (_state.value.activity[target.ref]?.id != paneId || sessionFor(target.ref) == null) return
            updateActivityPane(target.ref) { it.seedProcesses(rows) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (_state.value.activity[target.ref]?.id != paneId || sessionFor(target.ref) == null) return
            updateActivityPane(target.ref) { it.copy(processes = LoadState.Failed(e.chatMessage())) }
        }
    }

    suspend fun refreshSubagents(target: SessionTarget) {
        if (sessionFor(target.ref) == null) return
        // Create the pane first (only for an open session): its id lets an answer that comes back
        // after a close (and maybe a reopen) be dropped.
        updateActivityPane(target.ref) { it }
        val existing = _state.value.activity.getValue(target.ref)
        val paneId = existing.id
        if (existing.roster == null) {
            updateActivityPane(target.ref) { it.copy(roster = LoadState.Loading) }
        }
        try {
            val roster = client.subagentList(target.ref.gatewayId, target.ref.sessionId, target.profile)
            if (_state.value.activity[target.ref]?.id != paneId || sessionFor(target.ref) == null) return
            updateActivityPane(target.ref) { it.reconcile(roster).copy(roster = LoadState.Loaded(true)) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (_state.value.activity[target.ref]?.id != paneId || sessionFor(target.ref) == null) return
            updateActivityPane(target.ref) { it.copy(roster = LoadState.Failed(e.chatMessage())) }
        }
    }

    internal fun scheduleRailRefresh(ref: SessionRef, pane: RailPane, delayMs: Long = 300L) {
        val key = RailRefreshKey(ref, pane)
        refreshTasks.remove(key)?.cancel()
        refreshTasks[key] = scope.launch {
            delay(delayMs)
            refreshTasks.remove(key)
            if (sessionFor(ref) == null || !isConnected(ref.gatewayId)) return@launch
            val target = railTarget(ref) ?: return@launch
            when (pane) {
                RailPane.Review -> refreshReview(target)
                RailPane.Activity -> refreshActivity(target)
                else -> Unit
            }
        }
    }

    // MARK: - Review (`HermesAppModel+Workspace.swift:598-809`)

    suspend fun refreshReview(target: SessionTarget) {
        val ref = target.ref
        if (sessionFor(ref) == null) return
        // The chat's project folder, never its working folder or the gateway's home folder.
        val folder = loadProject(target)?.folder ?: return
        if (sessionFor(ref) == null) return
        updateReviewPane(ref) { if (it.files.value == null) it.copy(files = LoadState.Loading) else it }
        val scope = _state.value.reviews.getValue(ref).scope
        try {
            // git names files relative to the repository root and the routes read `file` relative to
            // the `path` sent: from a subfolder of the repo the same name is another file. So every
            // git call names the root (`/api/fs/git-root`).
            val repo = client.fsGitRoot(ref.gatewayId, target.profile, folder)
            if (sessionFor(ref) == null || _state.value.reviews[ref] == null) return
            if (repo == null) {
                markNotARepo(ref, repo = null, status = null)
                return
            }
            val status = client.gitStatus(ref.gatewayId, target.profile, repo)
            if (sessionFor(ref) == null || _state.value.reviews[ref] == null) return
            if (status == null) {
                markNotARepo(ref, repo = repo, status = null)
                return
            }
            updateReviewPane(ref) { it.copy(repo = repo, status = status, isRepo = true) }
            val list = client.gitReviewList(ref.gatewayId, target.profile, repo, scope.rawValue)
            if (_state.value.reviews[ref]?.scope != scope) return
            updateReviewPane(ref) { it.copy(files = LoadState.Loaded(list.files)) }
            val selected = _state.value.reviews[ref]?.selected
            if (selected != null) {
                val still = list.files.firstOrNull { it.sameEntryAs(selected) }
                if (still != null) {
                    selectReviewFile(target, still)
                } else {
                    clearReviewSelection(ref)
                }
            }
            refreshShipInfo(target)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (_state.value.reviews[ref] == null) return
            val message = e.chatMessage()
            updateReviewPane(ref) { it.copy(files = LoadState.Failed(message)) }
        }
    }

    private fun markNotARepo(ref: SessionRef, repo: String?, status: GitRepoStatus?) {
        reviewDiffRevisions[ref] = revisionCounter.incrementAndGet()
        updateReviewPane(ref) {
            it.copy(
                repo = repo,
                status = status,
                isRepo = false,
                files = LoadState.Loaded(emptyList()),
                selected = null,
                diff = null,
            )
        }
    }

    suspend fun setReviewScope(target: SessionTarget, scope: ReviewScope) {
        val pane = _state.value.reviews[target.ref] ?: ReviewPane()
        if (pane.scope == scope && pane.files.value != null) return
        reviewDiffRevisions[target.ref] = revisionCounter.incrementAndGet()
        updateReviewPane(target.ref) {
            pane.copy(scope = scope, selected = null, diff = null, files = LoadState.Loading)
        }
        refreshReview(target)
    }

    fun clearReviewSelection(ref: SessionRef) {
        reviewDiffRevisions[ref] = revisionCounter.incrementAndGet()
        updateReviewPaneIfPresent(ref) { it.copy(selected = null, diff = null) }
    }

    suspend fun selectReviewFile(target: SessionTarget, file: ReviewFile) {
        val pane = _state.value.reviews[target.ref] ?: return
        val repo = pane.repo ?: return
        val scope = pane.scope
        val rev = revisionCounter.incrementAndGet()
        reviewDiffRevisions[target.ref] = rev
        updateReviewPane(target.ref) {
            val keepLoaded = it.selected?.sameEntryAs(file) == true && it.diff is LoadState.Loaded
            it.copy(selected = file, diff = if (keepLoaded) it.diff else LoadState.Loading)
        }
        val result: LoadState<List<DiffLine>> = try {
            val text = client.gitReviewDiff(
                target.ref.gatewayId,
                target.profile,
                repo,
                file.path,
                scope.rawValue,
                file.staged,
            )
            LoadState.Loaded(parseUnifiedDiff(text))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        val current = _state.value.reviews[target.ref]
        if (reviewDiffRevisions[target.ref] != rev || current?.scope != scope || current.selected?.sameEntryAs(file) != true) return
        updateReviewPane(target.ref) { it.copy(diff = result) }
    }

    /**
     * Ask before a git write (stage / unstage / revert in the Review pane; every write confirms).
     * Only the uncommitted scope of a repository offers them.
     */
    fun requestGitWrite(target: SessionTarget, action: GitWrite, file: String?) {
        val pane = _state.value.reviews[target.ref] ?: return
        if (!pane.allowsWrites) return
        val repo = pane.repo ?: return
        requestConfirmation(
            when (action) {
                GitWrite.Stage -> PendingConfirmation.Action.GitStage(target, repo, file)
                GitWrite.Unstage -> PendingConfirmation.Action.GitUnstage(target, repo, file)
                GitWrite.Revert -> PendingConfirmation.Action.GitRevert(target, repo, file)
            },
        )
    }

    suspend fun runGitWrite(target: SessionTarget, repo: String, file: String?, action: GitWrite) {
        val g = target.ref.gatewayId
        try {
            when (action) {
                GitWrite.Stage -> client.gitStage(g, target.profile, repo, file)
                GitWrite.Unstage -> client.gitUnstage(g, target.profile, repo, file)
                GitWrite.Revert -> client.gitRevert(g, target.profile, repo, file)
            }
            val what = file?.let { "“$it”" } ?: "all changes"
            reportNotice(
                when (action) {
                    GitWrite.Stage -> "Staged $what."
                    GitWrite.Unstage -> "Unstaged $what."
                    GitWrite.Revert -> "Discarded $what."
                },
            )
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
        }
        refreshReview(target)
    }

    suspend fun refreshShipInfo(target: SessionTarget) {
        val ref = target.ref
        if (sessionFor(ref) == null || !isConnected(ref.gatewayId)) return
        val pane = _state.value.reviews[ref] ?: return
        val repo = pane.repo ?: return
        if (!pane.isRepo) return
        if (pane.shipInfo?.value == null) {
            updateReviewPane(ref) { it.copy(shipInfo = LoadState.Loading) }
        }
        val result: LoadState<GitShipInfo> = try {
            LoadState.Loaded(client.gitShipInfo(ref.gatewayId, target.profile, repo))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (sessionFor(ref) == null || _state.value.reviews[ref]?.repo != repo) return
        updateReviewPane(ref) { it.copy(shipInfo = result) }
    }

    suspend fun loadCommitContext(target: SessionTarget) {
        val ref = target.ref
        if (sessionFor(ref) == null || !isConnected(ref.gatewayId)) return
        val pane = _state.value.reviews[ref] ?: return
        val repo = pane.repo ?: return
        if (!pane.isRepo) return
        updateReviewPane(ref) { it.copy(commitContext = LoadState.Loading) }
        val result: LoadState<GitCommitContext> = try {
            LoadState.Loaded(client.gitCommitContext(ref.gatewayId, target.profile, repo))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (sessionFor(ref) == null || _state.value.reviews[ref]?.repo != repo) return
        updateReviewPane(ref) { it.copy(commitContext = result) }
    }

    private fun shipPane(target: SessionTarget): ReviewPane? {
        if (!isConnected(target.ref.gatewayId)) return null
        val pane = _state.value.reviews[target.ref] ?: return null
        return pane.takeIf { it.isRepo && it.repo != null }
    }

    fun requestGitCommit(target: SessionTarget, message: String, push: Boolean) {
        val trimmed = message.trim()
        if (trimmed.isEmpty()) {
            reportError("Commit message cannot be empty.")
            return
        }
        val pane = shipPane(target) ?: return
        updateReviewPane(target.ref) { it.copy(commitDraft = trimmed) }
        requestConfirmation(PendingConfirmation.Action.GitCommit(target, pane.repo!!, trimmed, push))
    }

    fun requestGitPush(target: SessionTarget) {
        val pane = shipPane(target) ?: return
        requestConfirmation(PendingConfirmation.Action.GitPush(target, pane.repo!!, pane.status?.branch))
    }

    fun requestGitCreatePr(target: SessionTarget) {
        val pane = shipPane(target) ?: return
        requestConfirmation(PendingConfirmation.Action.GitCreatePr(target, pane.repo!!, pane.status?.branch))
    }

    private suspend fun shipping(target: SessionTarget, block: suspend () -> Unit) {
        if (!isConnected(target.ref.gatewayId)) {
            reportError("Not connected to the gateway.")
            return
        }
        updateReviewPaneIfPresent(target.ref) { it.copy(shipping = true) }
        try {
            block()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
        } finally {
            updateReviewPaneIfPresent(target.ref) { it.copy(shipping = false) }
        }
        refreshReview(target)
    }

    suspend fun runGitCommit(target: SessionTarget, repo: String, message: String, push: Boolean) {
        shipping(target) {
            client.gitCommit(target.ref.gatewayId, target.profile, repo, message, push)
            updateReviewPaneIfPresent(target.ref) { it.copy(commitDraft = "", commitContext = null) }
            reportNotice(if (push) "Committed and pushed changes." else "Committed changes.")
        }
    }

    suspend fun runGitPush(target: SessionTarget, repo: String) {
        shipping(target) {
            client.gitPush(target.ref.gatewayId, target.profile, repo)
            reportNotice("Pushed commits to remote.")
        }
    }

    suspend fun runGitCreatePr(target: SessionTarget, repo: String) {
        shipping(target) {
            val url = client.gitCreatePr(target.ref.gatewayId, target.profile, repo)
            reportNotice(if (url.isEmpty()) "Pull request created." else "Created PR: $url")
        }
    }

    // MARK: - Agents & processes extras (`HermesAppModel+Workspace.swift:865-984`)

    suspend fun refreshGlobalAgentRoster(gatewayId: String, profile: String? = null) {
        if (!isConnected(gatewayId)) return
        if (_state.value.globalAgents[gatewayId]?.value == null) {
            _state.update { it.copy(globalAgents = it.globalAgents + (gatewayId to LoadState.Loading)) }
        }
        val result: LoadState<List<SubagentRosterSession>> = try {
            LoadState.Loaded(client.subagentGlobalRoster(gatewayId, profile))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (!isConnected(gatewayId)) return
        _state.update { it.copy(globalAgents = it.globalAgents + (gatewayId to result)) }
    }

    /** The pane is current while its session is open and the pane is the one the request started on. */
    private fun activityStillCurrent(ref: SessionRef, paneId: String): Boolean =
        sessionFor(ref) != null && _state.value.activity[ref]?.id == paneId

    suspend fun loadSubagentTail(target: SessionTarget, subagentId: String) {
        if (sessionFor(target.ref) == null) return
        updateActivityPane(target.ref) { it }
        val paneId = _state.value.activity.getValue(target.ref).id
        if (_state.value.activity[target.ref]?.tails?.get(subagentId)?.value == null) {
            updateActivityPane(target.ref) { it.copy(tails = it.tails + (subagentId to LoadState.Loading)) }
        }
        val result: LoadState<SubagentTail> = try {
            LoadState.Loaded(
                client.subagentTail(target.ref.gatewayId, target.ref.sessionId, target.profile, subagentId),
            )
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (!activityStillCurrent(target.ref, paneId)) return
        updateActivityPane(target.ref) { it.copy(tails = it.tails + (subagentId to result)) }
    }

    /** Steer one child; `true` when the owner queued it. */
    suspend fun steerSubagent(target: SessionTarget, subagentId: String, text: String): Boolean {
        return try {
            val status = client.subagentSteer(
                target.ref.gatewayId,
                target.ref.sessionId,
                target.profile,
                subagentId,
                text,
            )
            val queued = status == "queued"
            reportNotice(
                if (queued) {
                    "Steer queued for the subagent (it reads it after its current tool)."
                } else {
                    "The subagent no longer takes steers."
                },
            )
            queued
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
            false
        }
    }

    fun requestKill(target: SessionTarget, process: GatewayProcess) {
        requestConfirmation(PendingConfirmation.Action.KillProcess(target, process.processId, process.command))
    }

    fun requestStopAll(target: SessionTarget) {
        val running = _state.value.activity[target.ref]?.processes?.value?.count { it.isRunning } ?: 0
        requestConfirmation(PendingConfirmation.Action.StopAllProcesses(target, maxOf(running, 1)))
    }

    fun requestInterrupt(target: SessionTarget, subagent: SubagentRow) {
        requestConfirmation(PendingConfirmation.Action.InterruptSubagent(target, subagent.id, subagent.goal))
    }

    suspend fun killProcess(target: SessionTarget, processId: String) {
        try {
            val outcome = client.processKill(target.ref.gatewayId, target.ref.sessionId, target.profile, processId)
            when (outcome.status) {
                "killed" -> reportNotice("Process killed.")
                "already_exited" -> reportNotice("The process had already exited.")
                else -> reportError("The process could not be killed: ${outcome.error ?: outcome.status}.")
            }
        } catch (e: HermesException.Refused) {
            if (e.reason == "process_not_found") {
                reportError("This session no longer owns that process.")
            } else {
                reportError(e.chatMessage())
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
        }
        refreshProcesses(target)
    }

    suspend fun stopAllProcesses(target: SessionTarget) {
        try {
            val outcome = client.processStopAll(target.ref.gatewayId, target.ref.sessionId, target.profile)
            val parts = mutableListOf("Stopped ${outcome.killed} process${if (outcome.killed == 1u) "" else "es"}")
            if (outcome.delegations > 0u) {
                parts.add(
                    "interrupted ${outcome.delegations} background delegation${if (outcome.delegations == 1u) "" else "s"}",
                )
            }
            reportNotice(parts.joinToString(" and ") + ".")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
        }
        refreshProcesses(target)
    }

    suspend fun interruptSubagent(target: SessionTarget, subagentId: String) {
        try {
            val found = client.subagentInterrupt(target.ref.gatewayId, target.ref.sessionId, target.profile, subagentId)
            if (found) {
                updateActivityPaneIfPresent(target.ref) { pane ->
                    pane.copy(
                        subagents = pane.subagents.map {
                            if (it.id == subagentId) it.copy(status = "interrupted", currentTool = null) else it
                        },
                    )
                }
            }
            reportNotice(if (found) "Subagent stopped." else "The subagent had already finished.")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
        }
    }

    // MARK: - Checkpoints (`HermesAppModel+Workspace.swift:986-1058`)

    suspend fun refreshCheckpoints(target: SessionTarget) {
        val ref = target.ref
        if (sessionFor(ref) == null) return
        val pane = _state.value.rollback[ref] ?: RollbackPane()
        updateRollbackPane(ref) {
            if (pane.listing.value == null) pane.copy(listing = LoadState.Loading) else pane
        }
        try {
            val listing = client.rollbackList(ref.gatewayId, ref.sessionId, target.profile)
            val current = _state.value.rollback[ref] ?: return
            val selectedGone = current.selected != null && listing.checkpoints.none { it.hash == current.selected }
            updateRollbackPane(ref) {
                val loaded = it.copy(listing = LoadState.Loaded(listing))
                if (selectedGone) loaded.copy(selected = null, diff = null) else loaded
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (_state.value.rollback[ref] == null) return
            val message = e.chatMessage()
            updateRollbackPane(ref) { it.copy(listing = LoadState.Failed(message)) }
        }
    }

    suspend fun selectCheckpoint(target: SessionTarget, hash: String) {
        val ref = target.ref
        updateRollbackPane(ref) { it.copy(selected = hash, diff = LoadState.Loading, stat = null) }
        try {
            val diff = client.rollbackDiff(ref.gatewayId, ref.sessionId, target.profile, hash)
            if (_state.value.rollback[ref]?.selected != hash) return
            updateRollbackPane(ref) {
                it.copy(diff = LoadState.Loaded(parseUnifiedDiff(diff.diff)), stat = diff.stat)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (_state.value.rollback[ref]?.selected != hash) return
            val message = e.chatMessage()
            updateRollbackPane(ref) { it.copy(diff = LoadState.Failed(message)) }
        }
    }

    fun requestRestore(
        target: SessionTarget,
        checkpoint: RollbackCheckpoint,
        file: String? = null,
        all: Boolean = false,
    ) {
        val label = checkpoint.message.ifEmpty { checkpoint.hash.take(8) }
        val trimmedFile = file?.trim()?.takeIf { it.isNotEmpty() }
        requestConfirmation(
            PendingConfirmation.Action.RollbackRestore(target, checkpoint.hash, label, trimmedFile, all),
        )
    }

    /**
     * `rollback.restore`. A whole-tree restore also rewound the newest turn on the owner, so the
     * transcript is read again.
     */
    suspend fun restoreCheckpoint(target: SessionTarget, hash: String, file: String?, all: Boolean) {
        val ref = target.ref
        try {
            val outcome = client.rollbackRestore(ref.gatewayId, ref.sessionId, target.profile, hash, file, all)
            if (!outcome.success) {
                val why = outcome.error ?: outcome.reason ?: "the gateway gave no reason"
                reportError("The checkpoint was not restored: $why.")
                return
            }
            val what = file?.let { "“$it”" } ?: "the files"
            var notice = "Restored $what to ${outcome.restoredTo ?: hash.take(8)}."
            val kept = outcome.skippedUserEdits.size
            if (kept > 0) notice += " Kept your own edits to $kept file${if (kept == 1) "" else "s"}."
            val removed = outcome.historyRemoved ?: 0u
            if (removed > 0u) notice += " The newest turn was removed from the conversation."
            reportNotice(notice)
            if (removed > 0u) resync(ref)
            if (_state.value.reviews[ref] != null) refreshReview(target)
        } catch (e: HermesException.Refused) {
            if (e.reason == "session_busy" && file == null) {
                // The owner refuses a whole-tree restore mid-turn before touching disk, but its
                // transcript rewind can also be refused after the files were restored. The reason is
                // the same, so say what may have happened and show the real state.
                reportError(
                    "The gateway refused part of the restore because the session is busy. Files may have been " +
                        "restored; the conversation was not rewound. Check Review before trying again.",
                )
                resync(ref)
                if (_state.value.reviews[ref] != null) refreshReview(target)
            } else {
                reportError(e.chatMessage())
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            reportError(e.chatMessage())
        }
        refreshCheckpoints(target)
    }

    // MARK: - Artifacts (`HermesAppModel+Workspace.swift:1060-1102`)

    suspend fun refreshArtifacts(target: SessionTarget) {
        val ref = target.ref
        if (sessionFor(ref) == null) return
        if (_state.value.artifacts[ref]?.value == null) {
            _state.update { it.copy(artifacts = it.artifacts + (ref to LoadState.Loading)) }
        }
        val result: LoadState<ArtifactScan> = try {
            LoadState.Loaded(client.sessionArtifacts(ref.gatewayId, ref.sessionId, target.profile))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (sessionFor(ref) == null) return
        _state.update { it.copy(artifacts = it.artifacts + (ref to result)) }
    }

    /**
     * Open an artifact: a file or image in the viewer (read through the gateway), a link in the
     * Preview pane (a web link once the "Open link?" dialog says so, unless its site is trusted).
     */
    suspend fun openArtifact(target: SessionTarget, artifact: Artifact) {
        val path = artifactPath(artifact)
        if (path != null) {
            if (!workspaceContains("/", path)) {
                reportError("“${artifact.value}” is not an absolute path on the gateway host.")
                return
            }
            if (classifyFilePreview(path) in listOf(FilePreviewKind.WEB_DOCUMENT, FilePreviewKind.MARKDOWN)) {
                openPreview(target.ref, path, label = artifact.label, reveal = true, provenance = PreviewProvenance.File)
            } else {
                openFile(target, path, "/")
            }
        } else if (artifact.kind == ArtifactKind.LINK) {
            if (artifactLinkAccess(target.ref, artifact) == PreviewLinkAccess.GatewayReserved) {
                reportNotice(RESERVED_GATEWAY_PORT_REASON)
                return
            }
            val open = { openPreview(target.ref, artifact.value, artifact.label, reveal = true) }
            if (!trustedLinks.request(artifact.value.trim(), open)) open()
        }
    }

    /**
     * How the Artifacts pane offers [artifact] for preview in [ref]'s chat (core
     * `previewLinkAccess`): never for a gateway's own API/dashboard, flagged on a port a P2P
     * gateway does not forward by default. `null` for files, or when the gateway is gone.
     */
    fun artifactLinkAccess(ref: SessionRef, artifact: Artifact): PreviewLinkAccess? {
        if (artifact.kind != ArtifactKind.LINK) return null
        val gateway = gateways().firstOrNull { it.id == ref.gatewayId } ?: return null
        return previewLinkAccess(artifact.value.trim(), gateway, gateways(), discoveredPorts())
    }

    /**
     * The Preview address field's supporting text in a P2P chat: the ports such a gateway forwards
     * by default (its owner may change them, which the app cannot see).
     */
    fun previewAddressHint(ref: SessionRef): String? =
        gateways().firstOrNull { it.id == ref.gatewayId && it.isP2p }
            ?.let { "P2P forwards dev servers on ${p2pDefaultForwardPortsLabel()} by default" }

    fun insertArtifact(target: SessionTarget, artifact: Artifact) {
        val path = artifactPath(artifact)
        if (path != null) {
            insertReference(target, path, isDirectory = false)
        } else {
            appendToComposer(target.ref, artifact.value)
        }
    }

    internal fun forget(ref: SessionRef) {
        if (_state.value.openFile?.ref == ref) {
            openFileGutterJob?.cancel()
            openFileGutterJob = null
        }
        reviewDiffRevisions.remove(ref)
        rereadProjectsFor.remove(ref)
        cancelFileBindings { it.ref == ref }
        previewForwardJobs.keys.filter { it.first == ref }.forEach { previewForwardJobs.remove(it)?.cancel() }
        previewNativeFileJobs.keys.filter { it.first == ref }.forEach { previewNativeFileJobs.remove(it)?.cancel() }
        if (activeStatTarget?.first == ref) stopPreviewStatWork()
        changingPreviewTabs(ref.gatewayId) {
            _state.update { it.forget(ref) }
        }
        val keys = refreshTasks.keys.filter { it.ref == ref }
        for (key in keys) {
            refreshTasks.remove(key)?.cancel()
        }
        syncPreviewActivity()
    }

    internal fun forgetGateway(gatewayId: String) {
        if (_state.value.openFile?.ref?.gatewayId == gatewayId) {
            openFileGutterJob?.cancel()
            openFileGutterJob = null
        }
        reviewDiffRevisions.keys.removeAll { it.gatewayId == gatewayId }
        rereadProjectsFor.removeAll { it.gatewayId == gatewayId }
        cancelFileBindings { it.ref.gatewayId == gatewayId }
        previewForwardJobs.keys.filter { it.first.gatewayId == gatewayId }.forEach { previewForwardJobs.remove(it)?.cancel() }
        previewNativeFileJobs.keys.filter { it.first.gatewayId == gatewayId }.forEach { previewNativeFileJobs.remove(it)?.cancel() }
        if (activeStatTarget?.first?.gatewayId == gatewayId) stopPreviewStatWork()
        activePreviewForwards.keys.removeAll { it.first == gatewayId }
        _state.update { it.forgetGateway(gatewayId) }
        val keys = refreshTasks.keys.filter { it.ref.gatewayId == gatewayId }
        for (key in keys) {
            refreshTasks.remove(key)?.cancel()
        }
        syncPreviewActivity()
    }

    internal fun updatePreferences(transform: (WorkspacePreferences) -> WorkspacePreferences) {
        val next = transform(_preferences.value)
        _preferences.value = next
        preferences.setWorkspacePreferencesJson(next.toJson())
    }

    private fun updateFilesPane(ref: SessionRef, transform: (FilesPane) -> FilesPane) {
        _state.update { current ->
            val pane = current.files[ref] ?: FilesPane()
            current.copy(files = current.files + (ref to transform(pane)))
        }
    }

    private fun updatePreviewPane(ref: SessionRef, transform: (PreviewPane) -> PreviewPane) {
        _state.update { current ->
            val pane = current.previews[ref] ?: PreviewPane()
            current.copy(previews = current.previews + (ref to transform(pane)))
        }
    }

    private fun updatePreviewTab(ref: SessionRef, id: String, transform: (PreviewTab) -> PreviewTab) {
        updatePreviewPane(ref) { pane ->
            val index = pane.tabs.indexOfFirst { it.id == id }
            if (index < 0) return@updatePreviewPane pane
            val updated = pane.tabs.toMutableList()
            updated[index] = transform(updated[index])
            pane.copy(tabs = updated)
        }
    }

    private fun updateActivityPane(ref: SessionRef, transform: (ActivityPane) -> ActivityPane) {
        _state.update { current ->
            val pane = current.activity[ref] ?: ActivityPane()
            current.copy(activity = current.activity + (ref to transform(pane)))
        }
    }

    private fun updateReviewPane(ref: SessionRef, transform: (ReviewPane) -> ReviewPane) {
        _state.update { current ->
            val pane = current.reviews[ref] ?: ReviewPane()
            current.copy(reviews = current.reviews + (ref to transform(pane)))
        }
    }

    private fun updateReviewPaneIfPresent(ref: SessionRef, transform: (ReviewPane) -> ReviewPane) {
        _state.update { current ->
            val pane = current.reviews[ref] ?: return@update current
            current.copy(reviews = current.reviews + (ref to transform(pane)))
        }
    }

    private fun updateRollbackPane(ref: SessionRef, transform: (RollbackPane) -> RollbackPane) {
        _state.update { current ->
            val pane = current.rollback[ref] ?: RollbackPane()
            current.copy(rollback = current.rollback + (ref to transform(pane)))
        }
    }

    private fun updateActivityPaneIfPresent(ref: SessionRef, transform: (ActivityPane) -> ActivityPane) {
        _state.update { current ->
            val pane = current.activity[ref] ?: return@update current
            current.copy(activity = current.activity + (ref to transform(pane)))
        }
    }

    private fun updateOpenFileIfMatches(openId: String?, revision: Long? = null, transform: (OpenFile) -> OpenFile) {
        if (openId == null) return
        _state.update { current ->
            val open = current.openFile
            if (open?.id == openId && (revision == null || open.revision == revision)) return@update current.copy(openFile = transform(open))
            for ((ref, pane) in current.previews) {
                val (id, file) = pane.files.entries.firstOrNull { it.value.id == openId && (revision == null || it.value.revision == revision) } ?: continue
                val next = transform(file)
                val updated = pane.copy(
                    files = pane.files + (id to next),
                    tabs = if (file.content === next.content) pane.tabs else pane.tabs.map {
                        if (it.id == id) it.withMarkdownLimit(next.content) else it
                    },
                )
                return@update current.copy(previews = current.previews + (ref to updated))
            }
            current
        }
    }

    companion object {
        /** Why a gateway's own API/dashboard address is never previewed. */
        const val RESERVED_GATEWAY_PORT_REASON =
            "This address is a Hermes gateway API/dashboard port and cannot be opened inside Preview."

        private fun isRequireRestError(e: Throwable): Boolean =
            e is HermesException.Unavailable && e.message.contains("REST API", ignoreCase = true)

        /** Tools whose completion can change the working tree (`HermesAppModel+Workspace.swift:577`). */
        fun changesFiles(tool: String): Boolean = tool in setOf(
            "write_file", "patch", "edit_file", "apply_patch", "terminal", "create_file", "delete_file", "move_file",
        )

        /** The artifact's path on the gateway host (`file://` URLs decoded), or `null` for a link. */
        fun artifactPath(artifact: Artifact): String? {
            if (artifact.kind == ArtifactKind.LINK || artifact.value.startsWith("data:")) return null
            if (artifact.value.lowercase().startsWith("file:")) {
                val decoded = try {
                    java.net.URI(artifact.value).path
                } catch (_: java.net.URISyntaxException) {
                    null
                }
                if (decoded != null) return decoded
            }
            return artifact.value
        }
    }
}
