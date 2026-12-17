package tech.route.angelos.android.model

import tech.route.angelos.android.core.Artifact
import tech.route.angelos.android.core.ArtifactScan
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.DefaultCwd
import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.FsListing
import tech.route.angelos.android.core.FsStat
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.FsWriteOutcome
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.GatewayProcess
import tech.route.angelos.android.core.GitCommitContext
import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.GitShipInfo
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProcessKillOutcome
import tech.route.angelos.android.core.ProcessStopOutcome
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.ReviewList
import tech.route.angelos.android.core.RollbackCheckpoint
import tech.route.angelos.android.core.RollbackDiff
import tech.route.angelos.android.core.RollbackListing
import tech.route.angelos.android.core.RollbackRestoreOutcome
import kotlinx.coroutines.CompletableDeferred
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubagentInfo
import tech.route.angelos.android.core.SubagentRoster
import tech.route.angelos.android.core.SubagentRosterSession
import tech.route.angelos.android.core.SubagentTail
import tech.route.angelos.android.core.SubagentUpdate
import java.util.concurrent.Executors
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.rules.TemporaryFolder

/** Shared harness for the workspace-rail JVM suites (`WorkspaceRailTests`, `Batch9*Tests`). */

fun railTestGateway(id: String) = GatewayConfig(
    id = id,
    name = id.uppercase(),
    endpoint = "ws://127.0.0.1:1/api/ws",
    authToken = null,
    operatorName = "ops",
    isActive = true,
    mode = "remote",
    sshHost = null,
    sshUser = null,
    sshPort = null,
    sshKeyPath = null,
    sshKeyId = null,
    sshRemotePort = null,
    credentialKind = "session_token",
    runsOnThisMac = false,
    hasAuthToken = false,
    tokenUnreadableReason = null,
    pinnedCaPem = null,
)

suspend fun railOpenSession(
    model: AppModel,
    fake: FakeRailGateway,
    sessionId: String,
    gatewayId: String = "g1",
    cwd: String? = "/srv/app",
): SessionRef {
    val ref = SessionRef(gatewayId, sessionId)
    fake.cwds[sessionId] = cwd
    model.chat.open(gatewayId, SessionSummary(sessionId, "default", sessionId.uppercase(), 1u, null, 0u, false, null, null, "gui"))
        .join()
    return ref
}

fun railWithModel(
    directory: TemporaryFolder,
    gateway: GatewayConfig = railTestGateway("g1"),
    prefs: InMemoryPreferences = InMemoryPreferences(),
    p2pBackgroundGraceMs: Long = AppModel.P2P_BACKGROUND_GRACE_MS,
    block: suspend (MultiGatewayManager, FakeRailGateway, AppModel) -> Unit,
) {
    val executor = Executors.newSingleThreadExecutor()
    val dispatcher = executor.asCoroutineDispatcher()
    try {
        MultiGatewayManager(directory.newFolder("cfg").absolutePath).use { manager ->
            manager.addGateway(gateway)
            HermesClient(manager).use { core ->
                val fake = FakeRailGateway(core)
                val model = AppModel(
                    manager = manager,
                    client = fake,
                    preferences = prefs,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    hostResolver = { emptyArray() },
                    p2pBackgroundGraceMs = p2pBackgroundGraceMs,
                )
                try {
                    runBlocking(dispatcher) {
                        withTimeout(20_000) {
                            model.connections.first { it[gateway.id] == ConnectionState.Connected }
                            block(manager, fake, model)
                        }
                    }
                } finally {
                    runBlocking(dispatcher) { model.close() }
                }
            }
        }
    } finally {
        executor.shutdownNow()
    }
}

fun fakeProcess(id: String, running: Boolean = true) = GatewayProcess(
    processId = id,
    command = "npm run $id",
    status = if (running) "running" else "exited",
    exitCode = if (running) null else 0L,
    startedEpoch = 1_700_000_000.0,
    exitedAt = null,
    completionReason = null,
    outputTail = "$id output",
)

fun fakeSubagent(id: String, status: String = "running", accepting: Boolean = true) = SubagentInfo(
    subagentId = id,
    parentId = null,
    depth = 0u,
    goal = "goal $id",
    delegationId = "d1",
    model = "m",
    startedAt = 1_700_000_000.0,
    status = status,
    toolCount = 2u,
    lastTool = "read_file",
    acceptingSteer = accepting,
    childSessionId = "child-$id",
)

fun subagentUpdate(
    id: String?,
    parent: String? = null,
    delegation: String? = "d1",
    depth: UInt? = 0u,
    taskCount: UInt = 1u,
    status: String? = null,
    tool: String? = null,
    preview: String? = null,
    summary: String? = null,
) = SubagentUpdate(
    subagentId = id,
    parentId = parent,
    delegationId = delegation,
    childSessionId = null,
    goal = "goal $id",
    taskIndex = 0u,
    taskCount = taskCount,
    depth = depth,
    model = null,
    status = status,
    toolName = tool,
    toolPreview = preview,
    text = null,
    summary = summary,
    toolCount = null,
    durationSeconds = null,
    filesWritten = emptyList(),
)

class FakeRailGateway(
    private val delegate: HermesClientInterface,
) : HermesClientInterface by delegate {
    private lateinit var listener: GatewayListener
    val calls = mutableListOf<String>()
    val fail = mutableMapOf<String, HermesException>()
    val folders = mutableMapOf<String, Map<String, List<FsEntry>>>()
    val listingErrors = mutableMapOf<String, String>()
    val textFiles = mutableMapOf<String, String>()
    val binaryFiles = mutableSetOf<String>()
    val truncatedFiles = mutableSetOf<String>()
    val images = mutableMapOf<String, ByteArray>()
    val cwds = mutableMapOf<String, String?>()
    val textByteSizes = mutableMapOf<String, Long>()
    val statStamps = mutableMapOf<String, String>()
    val statErrors = mutableMapOf<String, HermesException>()
    var storedProjectsList: List<ProjectInfo>? = null
    var projectTreeNodes: List<ProjectNode>? = null
    var sidebarRows: Map<String, List<ProfileSessions>> = emptyMap()
    var forwardPreviewGate: CompletableDeferred<Unit>? = null
    var nextForwardOffset: UShort = 0u
    val statuses = mutableMapOf<String, ConnectionStatus>()

    // Review / ship bar
    var gitRoot: String? = "/srv/app"
    var repoStatus: GitRepoStatus? = null
    var reviewFiles: List<ReviewFile> = emptyList()
    val diffs = mutableMapOf<String, String>()
    val stagedDiffs = mutableMapOf<Pair<String, Boolean>, String>()
    var diffGate: CompletableDeferred<Unit>? = null
    var shipInfo = GitShipInfo(ghReady = true, pr = null)
    var commitContext = GitCommitContext(diff = "diff", recent = "abc123 recent commit")
    data class Commit(val repo: String, val message: String, val push: Boolean)
    val committedMessages = mutableListOf<Commit>()

    // Agents & processes
    val processes = mutableMapOf<String, List<GatewayProcess>>()
    val rosters = mutableMapOf<String, SubagentRoster>()
    val tails = mutableMapOf<String, String>()
    var tailDelay = 0L
    var steerStatus = "queued"
    val globalAgentRoster = mutableMapOf<String, List<SubagentRosterSession>>()

    // Checkpoints / artifacts
    val checkpoints = mutableMapOf<String, RollbackListing>()
    var restoreOutcome: RollbackRestoreOutcome? = null
    val artifactScans = mutableMapOf<String, ArtifactScan>()

    // Projects: Files and Review show only a stored project's folders, so every chat opened here
    // is in the stored project "app" at /srv/app unless a test says otherwise.
    var projectName = "App"
    var projectPrimary: String? = "/srv/app"
    var projectFolders: List<String> = listOf("/srv/app")
    var projectArchived = false

    /** Chats the tree lists under "No project". */
    val outsideProject = mutableSetOf<String>()

    /** Chats the tree does not list yet (it was read before they existed). */
    val unlisted = mutableSetOf<String>()
    var projectTreeReads = 0

    fun calls(prefix: String): List<String> = calls.filter { it.startsWith("$prefix ") || it == prefix }

    private fun record(name: String, detail: String = "") {
        calls += if (detail.isEmpty()) name else "$name $detail"
        fail[name]?.let { throw it }
    }

    override fun setListener(listener: GatewayListener) {
        this.listener = listener
    }

    override suspend fun connect(gatewayId: String) {
        statuses[gatewayId] = ConnectionStatus.Connected
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
    }

    override fun connectionStatus(gatewayId: String): ConnectionStatus =
        statuses[gatewayId] ?: delegate.connectionStatus(gatewayId)

    override suspend fun p2pSuspend() {
        calls += "p2pSuspend"
    }

    override suspend fun p2pResume() {
        calls += "p2pResume"
    }

    override suspend fun appForegrounded() {
        calls += "appForegrounded"
    }

    override suspend fun forwardPreview(gatewayId: String, remotePort: UShort): tech.route.angelos.android.core.SshPreview {
        forwardPreviewGate?.await()
        record("forwardPreview", "$gatewayId $remotePort")
        val offset = nextForwardOffset++
        val local = (40_000u + (remotePort.toUInt() % 1000u) + offset.toUInt()).toUShort()
        return tech.route.angelos.android.core.SshPreview(
            localPort = local,
            remotePort = remotePort,
            generation = offset.toULong() + 1uL,
            leaseId = "lease-$remotePort-$offset",
        )
    }

    override suspend fun releasePreview(gatewayId: String, preview: tech.route.angelos.android.core.SshPreview) {
        calls += "releasePreview $gatewayId ${preview.remotePort} ${preview.leaseId}"
    }

    override suspend fun connectSsh(
        gatewayId: String,
        answers: tech.route.angelos.android.core.SshAnswers,
    ): tech.route.angelos.android.core.SshConnectOutcome {
        listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        return tech.route.angelos.android.core.SshConnectOutcome.Connected
    }

    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
        sidebarRows[gatewayId]
            ?: listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

    override suspend fun resumeSession(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        includeMessages: Boolean,
    ): SessionSnapshot {
        calls += "resumeSession $sessionId"
        val info = emptySessionInfo.copy(
            title = sessionId.uppercase(),
            model = "claude-sonnet",
            cwd = cwds[sessionId],
            profileName = profile ?: "default",
        )
        return SessionSnapshot(
            sessionId = sessionId,
            storedSessionId = sessionId,
            profile = profile ?: "default",
            running = false,
            revision = 1,
            executionGeneration = 1,
            messageCount = 0u,
            pending = emptyList(),
            messages = emptyList(),
            info = info,
        )
    }

    override suspend fun projectTree(gatewayId: String, profile: String?): ProjectTree {
        calls += "projectTree $gatewayId"
        projectTreeReads++
        fail["projectTree"]?.let { throw it }
        projectTreeNodes?.let { return ProjectTree(activeId = null, projects = it) }
        if (storedProjectsList != null) return ProjectTree(activeId = null, projects = emptyList())
        val listed = cwds.keys.filter { it !in unlisted }
        val (outside, inside) = listed.partition { it in outsideProject || projectArchived }
        // The tree leaves an archived project out.
        val app = ProjectNode("app", projectName, projectPrimary, null, null, false, false, inside.size.toUInt(), null, inside)
        val none = ProjectNode("none", "No project", null, null, null, false, true, outside.size.toUInt(), null, outside)
        return ProjectTree(listOfNotNull(app.takeUnless { projectArchived }, none), null)
    }

    override suspend fun listProjects(gatewayId: String, profile: String?): List<ProjectInfo> {
        calls += "listProjects $gatewayId"
        storedProjectsList?.let { return it }
        return listOf(ProjectInfo("app", projectName, projectPrimary, projectArchived, projectFolders))
    }

    override suspend fun fsDefaultCwd(gatewayId: String, profile: String?): DefaultCwd {
        calls += "fsDefaultCwd $gatewayId"
        fail["fsDefaultCwd"]?.let { throw it }
        return DefaultCwd("/home/ana", "main")
    }

    override suspend fun fsList(gatewayId: String, profile: String?, root: String, path: String): FsListing {
        calls += "fsList $gatewayId ${profile ?: "default"} $root $path"
        fail["fsList"]?.let { throw it }
        listingErrors[path]?.let { return FsListing(path, emptyList(), it) }
        val entries = folders[gatewayId]?.get(path).orEmpty()
        return FsListing(path, entries, null)
    }

    override suspend fun fsReadText(
        gatewayId: String,
        profile: String?,
        sessionId: String?,
        root: String,
        path: String,
    ): FsTextFile {
        calls += "fsReadText $gatewayId $root $path"
        fail["fsReadText"]?.let { throw it }
        val text = textFiles[path] ?: throw HermesException.Rpc(404L, "File not found")
        val binary = path in binaryFiles
        val truncated = path in truncatedFiles
        val lang = when {
            path.endsWith(".rs") -> "rust"
            path.endsWith(".py") -> "python"
            else -> "text"
        }
        return FsTextFile(
            path = path,
            text = text,
            language = lang,
            mimeType = if (binary) "application/octet-stream" else "text/plain",
            byteSize = (textByteSizes[path] ?: text.toByteArray(Charsets.UTF_8).size.toLong()).toULong(),
            truncated = truncated,
            binary = binary,
        )
    }

    override suspend fun fsReadImage(
        gatewayId: String,
        profile: String?,
        sessionId: String?,
        root: String,
        path: String,
    ): FsImage {
        calls += "fsReadImage $gatewayId $root $path"
        fail["fsReadImage"]?.let { throw it }
        val data = images[path] ?: throw HermesException.Rpc(404L, "Image not found")
        return FsImage(path, "image/png", data)
    }

    /** Any file's bytes: [files], else an image's. */
    val files = mutableMapOf<String, ByteArray>()

    /** Optional gate suspending `fsReadFile` until completed or cancelled. */
    @Volatile var fileReadGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    override suspend fun fsStat(
        gatewayId: String,
        profile: String?,
        sessionId: String?,
        root: String,
        path: String,
    ): FsStat {
        calls += "fsStat $gatewayId $root $path"
        fail["fsStat"]?.let { throw it }
        statErrors[path]?.let { throw it }
        val explicitStamp = statStamps[path]
        val text = textFiles[path]
        val bytes = files[path] ?: images[path]
        if (explicitStamp == null && text == null && bytes == null) {
            throw HermesException.Rpc(404L, "File not found")
        }
        val size = (textByteSizes[path] ?: bytes?.size?.toLong() ?: text?.toByteArray(Charsets.UTF_8)?.size?.toLong() ?: 0L).toULong()
        return FsStat(path = path, size = size, stamp = explicitStamp ?: "fake:$size", mtimeMs = null)
    }

    override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) {
        calls += "respondSudo $gatewayId $requestId"
    }

    override suspend fun fsReadFile(
        gatewayId: String,
        profile: String?,
        sessionId: String?,
        root: String,
        path: String,
    ): FsImage {
        calls += "fsReadFile $gatewayId $root $path"
        fileReadGate?.await()
        fail["fsReadFile"]?.let { throw it }
        // The gateway's `read-data-url` refuses files over 16 MB (`textByteSizes` stands for a big one).
        if ((textByteSizes[path] ?: 0L) > 16L * 1024 * 1024) throw HermesException.Rpc(413L, "File too large")
        val data = files[path] ?: images[path] ?: throw HermesException.Rpc(404L, "File not found")
        return FsImage(path, if (path.endsWith(".pdf")) "application/pdf" else "application/octet-stream", data)
    }

    /** What `fsDownload` streams for a path: [downloads], else [files]. */
    val downloads = mutableMapOf<String, ByteArray>()

    /** Holds a download halfway (its first half written) until completed. */
    @Volatile var downloadGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    /** As the core does: the body goes to `.name.download` beside [destination], renamed when whole. */
    override suspend fun fsDownload(
        gatewayId: String,
        profile: String?,
        sessionId: String?,
        root: String,
        path: String,
        destination: String,
    ): ULong {
        calls += "fsDownload $gatewayId $root $path"
        fail["fsDownload"]?.let { throw it }
        val data = downloads[path] ?: files[path] ?: throw HermesException.Rpc(404L, "File not found")
        val target = java.io.File(destination)
        val partial = java.io.File(target.parentFile, ".${target.name}.download")
        partial.outputStream().use { out ->
            out.write(data, 0, data.size / 2)
            out.flush()
            downloadGate?.await()
            out.write(data, data.size / 2, data.size - data.size / 2)
        }
        check(partial.renameTo(target))
        return data.size.toULong()
    }

    override suspend fun fsWriteText(
        gatewayId: String,
        profile: String?,
        sessionId: String?,
        root: String,
        path: String,
        content: String,
    ): FsWriteOutcome {
        calls += "fsWriteText $gatewayId $root $path"
        fail["fsWriteText"]?.let { throw it }
        textFiles[path] = content
        return FsWriteOutcome(true, path, content.toByteArray(Charsets.UTF_8).size.toULong())
    }

    // MARK: Git

    override suspend fun fsGitRoot(gatewayId: String, profile: String?, path: String): String? {
        record("fsGitRoot", path)
        return gitRoot
    }

    override suspend fun gitStatus(gatewayId: String, profile: String?, repo: String): GitRepoStatus? {
        record("gitStatus", "$gatewayId $repo")
        return repoStatus
    }

    override suspend fun gitReviewList(gatewayId: String, profile: String?, repo: String, scope: String): ReviewList {
        record("gitReviewList", "$repo $scope")
        return ReviewList(reviewFiles, null)
    }

    override suspend fun gitReviewDiff(
        gatewayId: String,
        profile: String?,
        repo: String,
        file: String,
        scope: String,
        staged: Boolean,
    ): String {
        record("gitReviewDiff", "$file staged=$staged")
        diffGate?.await()
        return stagedDiffs[file to staged] ?: diffs[file].orEmpty()
    }

    override suspend fun gitStage(gatewayId: String, profile: String?, repo: String, file: String?) =
        record("gitStage", "$repo ${file ?: "*"}")

    override suspend fun gitUnstage(gatewayId: String, profile: String?, repo: String, file: String?) =
        record("gitUnstage", "$repo ${file ?: "*"}")

    override suspend fun gitRevert(gatewayId: String, profile: String?, repo: String, file: String?) =
        record("gitRevert", "$repo ${file ?: "*"}")

    override suspend fun gitShipInfo(gatewayId: String, profile: String?, repo: String): GitShipInfo {
        record("gitShipInfo", repo)
        return shipInfo
    }

    override suspend fun gitCommitContext(gatewayId: String, profile: String?, repo: String): GitCommitContext {
        record("gitCommitContext", repo)
        return commitContext
    }

    override suspend fun gitCommit(
        gatewayId: String,
        profile: String?,
        repo: String,
        message: String,
        push: Boolean,
    ) {
        record("gitCommit", repo)
        committedMessages += Commit(repo, message, push)
    }

    override suspend fun gitPush(gatewayId: String, profile: String?, repo: String) = record("gitPush", repo)

    override suspend fun gitCreatePr(gatewayId: String, profile: String?, repo: String): String {
        record("gitCreatePr", repo)
        return "https://github.com/nous/hermes/pull/42"
    }

    // MARK: Agents & processes

    override suspend fun processList(gatewayId: String, sessionId: String, profile: String?): List<GatewayProcess> {
        record("processList", sessionId)
        return processes[sessionId].orEmpty()
    }

    override suspend fun processKill(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        processId: String,
    ): ProcessKillOutcome {
        record("processKill", "$sessionId $processId")
        processes[sessionId] = processes[sessionId].orEmpty().filterNot { it.processId == processId }
        return ProcessKillOutcome("killed", null, null)
    }

    override suspend fun processStopAll(gatewayId: String, sessionId: String, profile: String?): ProcessStopOutcome {
        record("processStopAll", sessionId)
        return ProcessStopOutcome(1u, 1u)
    }

    override suspend fun subagentList(gatewayId: String, sessionId: String, profile: String?): SubagentRoster {
        record("subagentList", sessionId)
        return rosters[sessionId] ?: SubagentRoster(emptyList(), emptyList())
    }

    override suspend fun subagentTail(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        subagentId: String,
    ): SubagentTail {
        record("subagentTail", subagentId)
        if (tailDelay > 0) delay(tailDelay)
        return SubagentTail(subagentId, true, tails[subagentId].orEmpty(), false)
    }

    override suspend fun subagentSteer(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        subagentId: String,
        text: String,
    ): String {
        record("subagentSteer", subagentId)
        return steerStatus
    }

    override suspend fun subagentInterrupt(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        subagentId: String,
    ): Boolean {
        record("subagentInterrupt", subagentId)
        return true
    }

    override suspend fun subagentGlobalRoster(gatewayId: String, profile: String?): List<SubagentRosterSession> {
        record("subagentGlobalRoster", "$gatewayId ${profile ?: "-"}")
        return globalAgentRoster[gatewayId].orEmpty()
    }

    // MARK: Checkpoints & artifacts

    override suspend fun rollbackList(gatewayId: String, sessionId: String, profile: String?): RollbackListing {
        record("rollbackList", sessionId)
        return checkpoints[sessionId] ?: RollbackListing(true, emptyList())
    }

    override suspend fun rollbackDiff(gatewayId: String, sessionId: String, profile: String?, hash: String): RollbackDiff {
        record("rollbackDiff", "$sessionId $hash")
        return RollbackDiff(" a.txt | 2 +-", "diff --git a/a.txt b/a.txt\n@@ -1 +1 @@\n-old\n+new\n")
    }

    override suspend fun rollbackRestore(
        gatewayId: String,
        sessionId: String,
        profile: String?,
        hash: String,
        filePath: String?,
        all: Boolean,
    ): RollbackRestoreOutcome {
        record("rollbackRestore", "$sessionId $hash file=${filePath ?: "-"} all=$all")
        return restoreOutcome ?: RollbackRestoreOutcome(
            success = true,
            restoredTo = "abcdef12",
            reason = null,
            error = null,
            file = filePath,
            restoredFiles = emptyList(),
            skippedUserEdits = emptyList(),
            skippedOversize = emptyList(),
            failedDeletes = emptyList(),
            historyRemoved = if (all) 1u else null,
        )
    }

    override suspend fun sessionArtifacts(gatewayId: String, sessionId: String, profile: String?): ArtifactScan {
        record("sessionArtifacts", sessionId)
        return artifactScans[sessionId] ?: ArtifactScan(emptyList(), 0u, true)
    }

    fun dropConnection(gatewayId: String) {
        emitConnection(gatewayId, ConnectionStatus.Disconnected)
    }

    fun emitConnection(gatewayId: String, status: ConnectionStatus) {
        statuses[gatewayId] = status
        listener.onConnectionState(gatewayId, status)
    }

    fun emit(ref: SessionRef, event: SessionEvent) {
        listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)
    }
}
