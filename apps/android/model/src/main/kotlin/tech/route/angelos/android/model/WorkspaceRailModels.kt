package tech.route.angelos.android.model

import tech.route.angelos.android.core.ArtifactScan
import tech.route.angelos.android.core.CodeHighlight
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.DiffGutterKind
import tech.route.angelos.android.core.DiffLine
import tech.route.angelos.android.core.FilePreviewKind
import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.GatewayProcess
import tech.route.angelos.android.core.GitCommitContext
import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.GitShipInfo
import tech.route.angelos.android.core.PreviewRoot
import tech.route.angelos.android.core.PreviewTarget
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.RollbackListing
import tech.route.angelos.android.core.SubagentRoster
import tech.route.angelos.android.core.SubagentRosterSession
import tech.route.angelos.android.core.SubagentTail
import tech.route.angelos.android.core.SubagentUpdate
import tech.route.angelos.android.core.fileHasLossyUtf8
import tech.route.angelos.android.core.fileIsEditable
import tech.route.angelos.android.core.formatRunningSummary as coreFormatRunningSummary
import tech.route.angelos.android.core.isImageFile
import tech.route.angelos.android.core.processCommandLine
import tech.route.angelos.android.core.processDisplayStatus
import tech.route.angelos.android.core.processDurationSeconds
import tech.route.angelos.android.core.processFormattedDuration
import tech.route.angelos.android.core.processHasMultilineCommand
import tech.route.angelos.android.core.processIsFailedOrNonZero
import tech.route.angelos.android.core.processIsRunning
import tech.route.angelos.android.core.processStartedEpochSeconds
import tech.route.angelos.android.core.subagentStatus
import tech.route.angelos.android.core.subagentToolLine
import tech.route.angelos.android.core.workspaceContains
import java.util.Locale
import java.util.UUID

/** Which workspace pane is focused (`WorkspaceModels.swift:43-47`). */
enum class WorkspacePane {
    Primary,
    Secondary,
}

/** How the sidebar groups a profile's sessions (`WorkspaceModels.swift:50-60`). */
enum class SidebarGrouping(val rawValue: String, val label: String) {
    Recent("recent", "Recent"),
    Project("project", "Projects"),
    ;

    companion object {
        fun fromRaw(raw: String?): SidebarGrouping =
            entries.firstOrNull { it.rawValue.equals(raw, ignoreCase = true) } ?: Recent
    }
}

/** Which top-level surface the sidebar shows (`WorkspaceModels.swift:62-75`). */
enum class SidebarMode(val rawValue: String, val label: String) {
    Sessions("sessions", "Chats"),
    Bots("bots", "Bots"),
    ;

    companion object {
        fun fromRaw(raw: String?): SidebarMode =
            entries.firstOrNull { it.rawValue.equals(raw, ignoreCase = true) } ?: Sessions
    }
}

/**
 * The workspace rail's panes (`WorkspaceRail.swift:7-51`).
 * The rail always follows the focused pane's session, and every pane's state is kept per session.
 */
enum class RailPane(val rawValue: String, val title: String) {
    Details("details", "Details"),
    Files("files", "Files"),
    Preview("preview", "Preview"),
    Review("review", "Review"),
    Artifacts("artifacts", "Artifacts"),
    Activity("activity", "Agents & Processes"),
    Rollback("rollback", "Checkpoints"),
    Routines("routines", "Routines"),
    ;

    val id: String get() = rawValue

    companion object {
        fun fromRaw(raw: String?): RailPane =
            entries.firstOrNull { it.rawValue.equals(raw, ignoreCase = true) } ?: Details

        /** The panes the rail offers: Routines only in Bots mode (`WorkspaceRail.swift:48-50`). */
        fun offered(inMode: SidebarMode): List<RailPane> =
            entries.filter { it != Routines || inMode == SidebarMode.Bots }

        /** Files and Review show only a stored project's folders, so only for a chat in one. */
        val projectPanes: List<RailPane> = listOf(Files, Review)

        fun offered(inMode: SidebarMode, inProject: Boolean): List<RailPane> =
            offered(inMode).filter { inProject || it !in projectPanes }

        /** Panes built in Phase A6 Pass 1 (Details, Files, Preview). */
        val pass1Panes: List<RailPane> = listOf(Details, Files, Preview)

        /** Panes added in Phase A6 Pass 2 (Review, Artifacts, Agents & Processes, Checkpoints). */
        val pass2Panes: List<RailPane> = listOf(Review, Artifacts, Activity, Rollback)
    }
}

/**
 * Local UI preferences only — never gateway data (`WorkspaceModels.swift:78-124`).
 */
data class WorkspacePreferences(
    val inspectorVisible: Boolean = false,
    val sidebarGrouping: SidebarGrouping = SidebarGrouping.Recent,
    val railPane: RailPane = RailPane.Details,
    val sidebarMode: SidebarMode = SidebarMode.Sessions,
    val selectedBot: String? = null,
) {
    fun toJson(): String = buildString {
        append("{")
        append("\"inspectorVisible\":$inspectorVisible,")
        append("\"sidebarGrouping\":${quoteJson(sidebarGrouping.rawValue)},")
        append("\"railPane\":${quoteJson(railPane.rawValue)},")
        append("\"sidebarMode\":${quoteJson(sidebarMode.rawValue)}")
        if (selectedBot != null) {
            append(",\"selectedBot\":${quoteJson(selectedBot)}")
        }
        append("}")
    }

    companion object {
        private fun quoteJson(value: String): String =
            "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""

        private fun extractBool(raw: String, key: String): Boolean? =
            Regex(""""$key"\s*:\s*(true|false)""")
                .find(raw)
                ?.groupValues
                ?.get(1)
                ?.toBooleanStrictOrNull()

        private fun extractString(raw: String, key: String): String? =
            Regex(""""$key"\s*:\s*"((?:\\.|[^"\\])*)"""")
                .find(raw)
                ?.groupValues
                ?.get(1)
                ?.replace("\\\"", "\"")
                ?.replace("\\\\", "\\")

        fun fromJson(raw: String?): WorkspacePreferences {
            if (raw.isNullOrBlank()) return WorkspacePreferences()
            return WorkspacePreferences(
                inspectorVisible = extractBool(raw, "inspectorVisible") ?: false,
                sidebarGrouping = SidebarGrouping.fromRaw(extractString(raw, "sidebarGrouping")),
                railPane = RailPane.fromRaw(extractString(raw, "railPane")),
                sidebarMode = SidebarMode.fromRaw(extractString(raw, "sidebarMode")),
                selectedBot = extractString(raw, "selectedBot"),
            )
        }
    }
}

// MARK: - Project

/**
 * The stored project a chat belongs to, and the folders the workspace's Files and Review may
 * root at: the primary first, no blanks, no repeats, never empty. A chat outside one has no
 * Files or Review; its working folder and the gateway's home folder are never browsed.
 */
data class ProjectFolders(
    val id: String,
    val name: String,
    val folders: List<String>,
)

/** The project folder a chat's Files and Review show. */
data class ProjectRoot(val project: ProjectFolders, val folder: String)

/**
 * The project of the chat named by [sessionIds] (its runtime id and its stored one: the tree may
 * list either). Only a stored project the owner made counts, while it is listed, not archived,
 * and has a folder; an auto (git root) project and "No project" are none. Paths are the gateway
 * host's, compared by the core's rules.
 */
fun projectFolders(sessionIds: Collection<String>, tree: ProjectTree?, stored: List<ProjectInfo>?): ProjectFolders? {
    if (tree == null || stored == null) return null
    val node = tree.projects.firstOrNull { node ->
        !node.isAuto && !node.isNoProject && node.sessionIds.any { it.isNotEmpty() && it in sessionIds }
    } ?: return null
    val info = stored.firstOrNull { it.id == node.id && !it.archived } ?: return null
    val folders = mutableListOf<String>()
    for (raw in listOfNotNull(info.primaryPath) + info.folders) {
        val folder = raw.trim()
        if (folder.isNotEmpty() && folders.none { sameFolder(it, folder) }) folders += folder
    }
    return if (folders.isEmpty()) null else ProjectFolders(info.id, info.name, folders)
}

/**
 * The folder a chat shows once it or its project changed. [previous] is what the same chat showed.
 * The same project keeps its folder while it still lists it, else goes to the primary; another
 * project starts at the innermost folder holding the chat's [cwd], else the primary; no project
 * shows no folder.
 */
fun nextProjectFolder(previous: ProjectRoot?, project: ProjectFolders?, cwd: String?): String? {
    project ?: return null
    if (previous != null && previous.project.id == project.id) {
        return project.folders.firstOrNull { sameFolder(it, previous.folder) } ?: project.folders.first()
    }
    val holding = if (cwd == null) emptyList() else project.folders.filter { workspaceContains(it, cwd) }
    return holding.fold(null as String?) { best, folder ->
        if (best != null && best.length >= folder.length) best else folder
    } ?: project.folders.first()
}

/** One folder on the gateway host, however it is spelled (`/a/` and `/a` are the same). */
private fun sameFolder(a: String, b: String): Boolean =
    a == b || (workspaceContains(a, b) && workspaceContains(b, a))

/** The folder picker's names: each folder's last segment, or its whole path where two share one. */
fun projectFolderLabels(folders: List<String>): List<String> {
    val names = folders.map { folder ->
        folder.trimEnd('/').substringAfterLast('/').ifEmpty { folder }
    }
    return folders.mapIndexed { index, folder ->
        if (names.count { it == names[index] } > 1) folder else names[index]
    }
}

// MARK: - Files (`WorkspaceRail.swift:53-120`)

/**
 * One session's file tree on the gateway host: the root (its working folder), and each folder's
 * entries loaded lazily when it is first expanded.
 */
data class FilesPane(
    val root: LoadState<String> = LoadState.Loading,
    val listings: Map<String, LoadState<List<FsEntry>>> = emptyMap(),
    val expanded: Set<String> = emptySet(),
    val selected: String? = null,
) {
    val rootPath: String? get() = root.value
}

/** What the file viewer shows (`WorkspaceRail.swift:66-70`). */
sealed interface FileContent {
    data class Text(
        val file: FsTextFile,
        val code: CodeHighlight,
        val language: CodeLanguage?,
    ) : FileContent
    data class Image(val image: FsImage) : FileContent

    /** A PDF read whole (the gateway's read stops at 16 MB), shown page by page. */
    data class Pdf(val file: FsImage) : FileContent
}

/**
 * A file open in the viewer, read through the gateway (`WorkspaceRail.swift:75-112`).
 * `root` is the folder the read is confined to (the session's folder for the tree; `/` for paths
 * the gateway itself named: message files, artifacts and previews).
 */
data class OpenFile(
    val id: String = UUID.randomUUID().toString(),
    val ref: SessionRef,
    val profile: String,
    val root: String,
    val path: String,
    val revision: Long = 0L,
    val content: LoadState<FileContent> = LoadState.Loading,
    val gutterMarks: Map<Int, DiffGutterKind> = emptyMap(),
    val isEditing: Boolean = false,
    val draftText: String = "",
    val saveError: String? = null,
    val saving: Boolean = false,
) {
    val name: String
        get() = path.trimEnd('/').substringAfterLast('/').ifEmpty { path }

    val loadedText: String?
        get() {
            val loaded = (content as? LoadState.Loaded)?.value as? FileContent.Text ?: return null
            return if (fileIsEditable(loaded.file)) loaded.file.text else null
        }

    val hasLossyUtf8: Boolean
        get() {
            val loaded = (content as? LoadState.Loaded)?.value as? FileContent.Text ?: return false
            return fileHasLossyUtf8(loaded.file)
        }

    val isEditable: Boolean get() = loadedText != null
    val hasUnsavedChanges: Boolean get() = isEditing && loadedText != draftText
}

object FileKinds {
    fun isImage(path: String): Boolean = isImageFile(path)
    fun isPdf(path: String): Boolean = path.lowercase().endsWith(".pdf")
}

// MARK: - Preview (`WorkspaceRail.swift:122-148`)

/** Base `/api/fs/stat` poll cadence for the visible file preview tab (D6). */
const val PREVIEW_STAT_POLL_BASE_MS: Long = 1_500L

/** Maximum backoff cadence on stat errors (including older gateways without `/api/fs/stat`). */
const val PREVIEW_STAT_POLL_MAX_MS: Long = 15_000L

/** How a preview open request originated (D4/D7). */
enum class PreviewProvenance {
    /** URL bar or agent `preview.open`: accepts web URLs and gateway paths. */
    Address,
    /** File card, Files/Artifacts pane, or Markdown file link: always a gateway file path. */
    File,
}

/** Per-tab Preview/Source mode, labelled Formatted/Raw for native Markdown. */
enum class PreviewMode {
    Preview,
    Source,
}

/** Per-tab `/api/fs/stat` baseline and error backoff state (D6). */
data class PreviewTabWatch(
    val stamp: String? = null,
    val needsBaseline: Boolean = true,
    val missedBaseline: Boolean = false,
    val backoffMs: Long = PREVIEW_STAT_POLL_BASE_MS,
)

/** Confinement root path passed to core's `/api/fs` calls for this [PreviewRoot]. */
val PreviewRoot.confinePath: String
    get() = when (this) {
        is PreviewRoot.Project -> root
        is PreviewRoot.ExactFile -> path
    }

/** One preview tab: a page or file the agent opened (`preview.open`) or the user tapped/typed. */
data class PreviewTab(
    val id: String = UUID.randomUUID().toString(),
    val source: String,
    val dedupeKey: String = source,
    val label: String = "",
    val target: PreviewTarget,
    val page: LoadState<String>? = null,
    val origin: String? = null,
    val currentUrl: String? = null,
    val reloadToken: Int = 0,
    /** Opaque lowercase UUID host authority for synthetic HTTPS file origins (D2). */
    val fileToken: String? = null,
    /** Confined project root or exact-file root bound to this file tab (D4/D5). */
    val fileRoot: PreviewRoot? = null,
    /** Core file classification (HTML/SVG, image/PDF, or source-only text). */
    val fileKind: FilePreviewKind? = null,
    val markdownTruncated: Boolean = false,
    /** Active mode for file tabs (Preview vs Source). */
    val mode: PreviewMode = PreviewMode.Preview,
    /** Baseline/watch state for file tabs (D6). */
    val watch: PreviewTabWatch? = null,
    /** Set when Android's `onRenderProcessGone` fires until reloaded. */
    val crashed: Boolean = false,
    /** Set when the gateway refused `/api/fs` for lacking REST credentials (`require_rest`). */
    val restRefused: Boolean = false,
    /** Load error surfaced inline (e.g. `require_rest` refusal, >16 MB, entry fetch error). */
    val loadError: String? = null,
) {
    val title: String
        get() = label.ifEmpty {
            when (val t = target) {
                is PreviewTarget.File -> t.path.trimEnd('/').substringAfterLast('/').ifEmpty { t.path }
                is PreviewTarget.Web -> t.url.removePrefix("https://").removePrefix("http://").trimEnd('/')
                else -> source
            }
        }

    /** Logical gateway path or web URL shown in the address bar and copied — never the synthetic token origin. */
    val displayAddress: String
        get() = when (val t = target) {
            is PreviewTarget.File -> t.path
            is PreviewTarget.Web -> currentUrl ?: t.url
            is PreviewTarget.External -> t.url
            is PreviewTarget.Unreachable -> t.url
            is PreviewTarget.Unsupported -> t.target
        }

    val isFile: Boolean get() = target is PreviewTarget.File

    val canToggleSource: Boolean
        get() = isFile && (fileKind == FilePreviewKind.WEB_DOCUMENT ||
            (fileKind == FilePreviewKind.MARKDOWN && !markdownTruncated))

    val showsSource: Boolean
        get() = target is PreviewTarget.File && mode == PreviewMode.Source

    /** Whether this tab renders inside Android's `WebView` (web pages and HTML/SVG in Preview mode). */
    val usesWebView: Boolean
        get() = when (target) {
            is PreviewTarget.Web -> true
            is PreviewTarget.File -> fileKind == FilePreviewKind.WEB_DOCUMENT && mode == PreviewMode.Preview
            else -> false
        }

    /** Whether this file tab renders in Android's native viewer (`ZoomableImage`, `PdfPages`, or Source). */
    val usesNativeFileView: Boolean
        get() = target is PreviewTarget.File && !usesWebView

    val isExactFile: Boolean
        get() = fileRoot is PreviewRoot.ExactFile
}

data class PreviewPane(
    val tabs: List<PreviewTab> = emptyList(),
    val selectedId: String? = null,
    val files: Map<String, OpenFile> = emptyMap(),
) {
    val selected: PreviewTab?
        get() = tabs.firstOrNull { it.id == selectedId } ?: tabs.lastOrNull()
}

// MARK: - Review (`WorkspaceRail.swift:150-180`)

enum class ReviewScope(val rawValue: String, val label: String) {
    Uncommitted("uncommitted", "Uncommitted"),
    Branch("branch", "Branch"),
}

/** The git write a Review action asks for (`HermesAppModel+Workspace.swift:681`). */
enum class GitWrite { Stage, Unstage, Revert }

data class ReviewPane(
    val scope: ReviewScope = ReviewScope.Uncommitted,
    /** The repository folder the git routes run in (the session's working folder's git root). */
    val repo: String? = null,
    val status: GitRepoStatus? = null,
    val files: LoadState<List<ReviewFile>> = LoadState.Loading,
    val isRepo: Boolean = true,
    val selected: ReviewFile? = null,
    val diff: LoadState<List<DiffLine>>? = null,
    val shipInfo: LoadState<GitShipInfo>? = null,
    val commitContext: LoadState<GitCommitContext>? = null,
    val commitDraft: String = "",
    val shipping: Boolean = false,
) {
    /** Stage, unstage and revert act on the working tree: only the uncommitted scope offers them. */
    val allowsWrites: Boolean get() = scope == ReviewScope.Uncommitted && isRepo
}

/** Matches a review entry by both path and staged half so staged/unstaged edits never collide. */
fun ReviewFile.sameEntryAs(other: ReviewFile?): Boolean =
    other != null && path == other.path && staged == other.staged

// MARK: - Subagents & processes (`WorkspaceRail.swift:182-460`)

data class SubagentRow(
    val id: String,
    val parentId: String? = null,
    val goal: String,
    val status: String,
    val model: String? = null,
    val taskIndex: UInt = 0u,
    val taskCount: UInt = 1u,
    val toolCount: UInt? = null,
    val currentTool: String? = null,
    val summary: String? = null,
    val durationSeconds: Double? = null,
    val childSessionId: String? = null,
    val acceptingSteer: Boolean = false,
    val filesWritten: List<String> = emptyList(),
    val stream: List<String> = emptyList(),
    val delegationId: String? = null,
    val depth: UInt? = null,
) {
    val isTerminal: Boolean get() = status in TERMINAL

    fun withAppendedLine(rawLine: String): SubagentRow {
        val line = rawLine
            .split('\n', '\r')
            .filter { it.isNotEmpty() }
            .joinToString(" ")
            .trim()
        if (line.isEmpty() || stream.lastOrNull() == line) return this
        val next = (stream + line.take(220)).takeLast(MAX_STREAM)
        return copy(stream = next)
    }

    companion object {
        const val MAX_STREAM = 24
        val TERMINAL = setOf("completed", "failed", "interrupted")

        fun status(raw: String?, terminalEvent: Boolean): String =
            subagentStatus(raw, terminalEvent)

        fun idFor(update: SubagentUpdate): String =
            update.subagentId ?: "${update.parentId ?: "root"}:${update.taskIndex}:${update.goal}"
    }
}

/** What a session has running in the background, for the indicator above its composer (`WorkspaceRail.swift:238-261`). */
data class BackgroundActivity(
    val processes: List<GatewayProcess> = emptyList(),
    val subagents: List<SubagentRow> = emptyList(),
) {
    val isEmpty: Boolean get() = processes.isEmpty() && subagents.isEmpty()

    /** "2 background processes · 1 subagent running", or null when nothing runs. */
    val summary: String?
        get() = ActivityPane.formatRunningSummary(
            processes = processes.size,
            subagents = subagents.size,
            processNoun = "background process",
            processPlural = "background processes",
            agentNoun = "subagent",
            agentPlural = "subagents",
        )

    /** One line per item: a process's first command line, a subagent's goal and current tool. */
    val lines: List<String>
        get() = processes.map { "$ ${it.commandLine}" } +
            subagents.map { row -> row.currentTool?.let { "${row.goal} — $it" } ?: row.goal }
}

val GatewayProcess.isRunning: Boolean
    get() = processIsRunning(this)

val GatewayProcess.isFailedOrNonZero: Boolean
    get() = processIsFailedOrNonZero(this)

val GatewayProcess.commandLine: String
    get() = processCommandLine(this)

val GatewayProcess.hasMultilineCommand: Boolean
    get() = processHasMultilineCommand(this)

val GatewayProcess.startedEpochSeconds: Double?
    get() = processStartedEpochSeconds(this)

fun GatewayProcess.durationSeconds(
    nowEpochSeconds: Double = System.currentTimeMillis() / 1000.0,
): Double? = processDurationSeconds(this, nowEpochSeconds)

fun GatewayProcess.formattedDuration(
    nowEpochSeconds: Double = System.currentTimeMillis() / 1000.0,
): String? = processFormattedDuration(this, nowEpochSeconds)

val GatewayProcess.displayStatus: String
    get() = processDisplayStatus(this)

data class ActivityPane(
    val id: String = UUID.randomUUID().toString(),
    val subagents: List<SubagentRow> = emptyList(),
    val roster: LoadState<Boolean>? = null,
    val processes: LoadState<List<GatewayProcess>>? = null,
    val tails: Map<String, LoadState<SubagentTail>> = emptyMap(),
    val terminalStreams: AgentTerminalStreamBuffer = AgentTerminalStreamBuffer(),
    val retired: Set<String> = emptySet(),
) {
    val runningCount: Int
        get() = subagents.count { !it.isTerminal } +
            (processes?.value?.count { it.isRunning } ?: 0)

    val runningSummary: String?
        get() = formatRunningSummary(
            processes = processes?.value?.count { it.isRunning } ?: 0,
            subagents = subagents.count { !it.isTerminal },
            processNoun = "process",
            processPlural = "processes",
            agentNoun = "agent",
            agentPlural = "agents",
        )

    fun apply(eventType: String, update: SubagentUpdate): ActivityPane {
        val id = SubagentRow.idFor(update)
        if (id in retired) return this
        val index = subagents.indexOfFirst { it.id == id }
        if (index >= 0 && subagents[index].isTerminal) return this
        val base = if (index >= 0) {
            subagents[index]
        } else {
            SubagentRow(
                id = id,
                goal = update.goal.ifEmpty { "Subagent" },
                status = "running",
            )
        }
        val nextStatus = SubagentRow.status(update.status, terminalEvent = eventType == "subagent.complete")
        var row = base.copy(
            status = nextStatus,
            goal = update.goal.ifEmpty { base.goal },
            parentId = update.parentId ?: base.parentId,
            delegationId = update.delegationId ?: base.delegationId,
            depth = update.depth ?: base.depth,
            model = update.model ?: base.model,
            taskIndex = update.taskIndex,
            taskCount = update.taskCount,
            toolCount = update.toolCount ?: base.toolCount,
            childSessionId = update.childSessionId ?: base.childSessionId,
            durationSeconds = update.durationSeconds ?: base.durationSeconds,
            filesWritten = update.filesWritten.ifEmpty { base.filesWritten },
        )
        val tool = update.toolName
        if (!tool.isNullOrEmpty()) {
            row = row
                .withAppendedLine(toolLine(tool, update.toolPreview ?: update.text))
                .copy(currentTool = tool)
        }
        when (eventType) {
            "subagent.progress" -> update.text?.let { row = row.withAppendedLine(it) }
            "subagent.thinking" -> update.text?.let { row = row.withAppendedLine("💭 $it") }
        }
        if (row.isTerminal) {
            row = row.copy(currentTool = null)
            val summary = update.summary
                ?: update.text
                ?: if (update.status == "timeout") {
                    val secs = update.durationSeconds?.let { String.format(Locale.US, "%.0f", it) } ?: "?"
                    "Timed out after ${secs}s"
                } else {
                    null
                }
            if (!summary.isNullOrEmpty()) {
                row = row.copy(summary = summary).withAppendedLine(summary)
            }
        }
        val nextList = subagents.toMutableList()
        if (index >= 0) {
            nextList[index] = row
        } else {
            nextList.add(row)
        }
        return copy(subagents = nextList)
    }

    /** Merge a `process.list` answer into the terminal streams (`WorkspaceRail.swift:442-451`). */
    fun seedProcesses(rows: List<GatewayProcess>): ActivityPane {
        var next = terminalStreams
        for (process in rows) {
            next = next.seed(
                processId = process.processId,
                command = process.commandLine,
                outputTail = process.outputTail,
                running = process.isRunning,
            )
        }
        return copy(processes = LoadState.Loaded(rows), terminalStreams = next)
    }

    fun reconcile(roster: SubagentRoster): ActivityPane {
        val ids = roster.subagents.map { it.subagentId }.toSet()
        val nextRetired = retired + subagents.filter { it.isTerminal }.map { it.id }
        val nextSubagents = subagents.filter { it.isTerminal || it.id in ids }.toMutableList()
        for (child in roster.subagents) {
            if (child.subagentId in nextRetired) continue
            val status = SubagentRow.status(child.status, terminalEvent = false)
            val i = nextSubagents.indexOfFirst { it.id == child.subagentId }
            if (i >= 0) {
                if (nextSubagents[i].isTerminal) continue
                val existing = nextSubagents[i]
                nextSubagents[i] = existing.copy(
                    status = status,
                    parentId = child.parentId ?: existing.parentId,
                    delegationId = child.delegationId ?: existing.delegationId,
                    depth = child.depth ?: existing.depth,
                    model = child.model ?: existing.model,
                    toolCount = child.toolCount ?: existing.toolCount,
                    acceptingSteer = child.acceptingSteer,
                    childSessionId = child.childSessionId ?: existing.childSessionId,
                )
            } else {
                var row = SubagentRow(
                    id = child.subagentId,
                    parentId = child.parentId,
                    goal = child.goal.ifEmpty { "Subagent" },
                    status = status,
                    model = child.model,
                    toolCount = child.toolCount,
                    acceptingSteer = child.acceptingSteer,
                    childSessionId = child.childSessionId,
                    delegationId = child.delegationId,
                    depth = child.depth,
                )
                child.lastTool?.let { row = row.withAppendedLine(toolLine(it, null)) }
                nextSubagents.add(row)
            }
        }
        for (failure in roster.delegations) {
            val id = "delegation:${failure.delegationId}:${failure.taskIndex}"
            if (id in nextRetired || nextSubagents.any { it.id == id }) continue
            var row = SubagentRow(
                id = id,
                goal = failure.goal.ifEmpty { "Delegated task" },
                status = "failed",
                taskIndex = failure.taskIndex,
                summary = failure.error,
                delegationId = failure.delegationId,
            )
            failure.error?.let { row = row.withAppendedLine(it) }
            nextSubagents.add(row)
        }
        return copy(subagents = nextSubagents, retired = nextRetired)
    }

    companion object {
        fun formatRunningSummary(
            processes: Int,
            subagents: Int,
            processNoun: String,
            processPlural: String,
            agentNoun: String,
            agentPlural: String,
        ): String? = coreFormatRunningSummary(
            processes = processes.coerceAtLeast(0).toUInt(),
            subagents = subagents.coerceAtLeast(0).toUInt(),
            processNoun = processNoun,
            processPlural = processPlural,
            agentNoun = agentNoun,
            agentPlural = agentPlural,
        )

        fun toolLine(name: String, preview: String?): String =
            subagentToolLine(name, preview)
    }
}

data class RailRefreshKey(
    val ref: SessionRef,
    val pane: RailPane,
)

// MARK: - Checkpoints (`WorkspaceRail.swift:462-470`)

data class RollbackPane(
    val listing: LoadState<RollbackListing> = LoadState.Loading,
    val selected: String? = null,
    val diff: LoadState<List<DiffLine>>? = null,
    /** The diff's `--stat` summary. */
    val stat: String? = null,
)

/** Every session's rail state, keyed by session (`WorkspaceRail.swift:481-514`). */
data class WorkspaceRailState(
    val files: Map<SessionRef, FilesPane> = emptyMap(),
    val previews: Map<SessionRef, PreviewPane> = emptyMap(),
    val reviews: Map<SessionRef, ReviewPane> = emptyMap(),
    val artifacts: Map<SessionRef, LoadState<ArtifactScan>> = emptyMap(),
    val activity: Map<SessionRef, ActivityPane> = emptyMap(),
    val rollback: Map<SessionRef, RollbackPane> = emptyMap(),
    /** Gateway-wide active session/background roster (`subagent.roster`). */
    val globalAgents: Map<String, LoadState<List<SubagentRosterSession>>> = emptyMap(),
    val openFile: OpenFile? = null,
    /** Each chat's project folder for Files and Review; none outside a stored project. */
    val projectRoots: Map<SessionRef, ProjectRoot> = emptyMap(),
) {
    fun forget(ref: SessionRef): WorkspaceRailState = copy(
        projectRoots = projectRoots - ref,
        files = files - ref,
        previews = previews - ref,
        reviews = reviews - ref,
        artifacts = artifacts - ref,
        activity = activity - ref,
        rollback = rollback - ref,
        openFile = openFile?.takeUnless { it.ref == ref },
    )

    fun forgetGateway(gatewayId: String): WorkspaceRailState = copy(
        projectRoots = projectRoots.filterKeys { it.gatewayId != gatewayId },
        files = files.filterKeys { it.gatewayId != gatewayId },
        previews = previews.filterKeys { it.gatewayId != gatewayId },
        reviews = reviews.filterKeys { it.gatewayId != gatewayId },
        artifacts = artifacts.filterKeys { it.gatewayId != gatewayId },
        activity = activity.filterKeys { it.gatewayId != gatewayId },
        rollback = rollback.filterKeys { it.gatewayId != gatewayId },
        globalAgents = globalAgents - gatewayId,
        openFile = openFile?.takeUnless { it.ref.gatewayId == gatewayId },
    )
}

/** One node in the subagent hierarchy (`WorkspaceRail.swift:516-521`). */
data class SubagentTreeNode(val row: SubagentRow, val level: Int) {
    val id: String get() = row.id
}

/** A delegation batch or standalone root subtree (`WorkspaceRail.swift:523-610`). */
data class DelegationCluster(
    val id: String,
    val delegationId: String?,
    val nodes: List<SubagentTreeNode>,
) {
    val isBatch: Boolean
        get() {
            if (delegationId.isNullOrEmpty()) return false
            return nodes.size > 1 || (nodes.firstOrNull()?.row?.taskCount ?: 1u) > 1u
        }

    val activeCount: Int get() = nodes.count { !it.row.isTerminal }
    val completedCount: Int get() = nodes.count { it.row.status == "completed" }
    val failedCount: Int get() = nodes.count { it.row.status == "failed" || it.row.status == "interrupted" }

    companion object {
        /**
         * Build a cycle-safe tree grouping top-level roots by `delegationId` while expanding child
         * subtrees beneath parents.
         */
        fun group(rows: List<SubagentRow>): List<DelegationCluster> {
            if (rows.isEmpty()) return emptyList()
            val byId = LinkedHashMap<String, SubagentRow>()
            for (row in rows) byId.putIfAbsent(row.id, row)
            val childrenOf = mutableMapOf<String, MutableList<SubagentRow>>()
            val roots = mutableListOf<SubagentRow>()
            for (row in rows) {
                val pid = row.parentId
                if (!pid.isNullOrEmpty() && pid != row.id && byId.containsKey(pid)) {
                    childrenOf.getOrPut(pid) { mutableListOf() }.add(row)
                } else {
                    roots.add(row)
                }
            }

            val visited = mutableSetOf<String>()

            fun walk(node: SubagentRow, level: Int, out: MutableList<SubagentTreeNode>) {
                if (!visited.add(node.id)) return
                out.add(SubagentTreeNode(node, level))
                for (child in childrenOf[node.id].orEmpty()) walk(child, level + 1, out)
            }

            // Preserve arrival order of clusters; merge top-level roots sharing a non-empty `delegationId`.
            val clusterOrder = mutableListOf<String>()
            val clusterDelegation = mutableMapOf<String, String?>()
            val clusterRoots = mutableMapOf<String, MutableList<SubagentRow>>()
            for (root in roots) {
                val raw = root.delegationId
                val key = if (!raw.isNullOrEmpty()) "batch:$raw" else "single:${root.id}"
                if (key !in clusterRoots) {
                    clusterOrder.add(key)
                    clusterDelegation[key] = raw?.takeIf { it.isNotEmpty() }
                }
                clusterRoots.getOrPut(key) { mutableListOf() }.add(root)
            }

            val clusters = mutableListOf<DelegationCluster>()
            for (key in clusterOrder) {
                val nodes = mutableListOf<SubagentTreeNode>()
                for (root in clusterRoots[key].orEmpty()) {
                    walk(root, maxOf(0, (root.depth ?: 0u).toInt()), nodes)
                }
                if (nodes.isNotEmpty()) {
                    clusters.add(DelegationCluster(key, clusterDelegation[key], nodes))
                }
            }

            // Any node caught in a parent cycle still surfaces at root rather than vanishing silently.
            for (row in rows) {
                if (row.id in visited) continue
                val orphans = mutableListOf<SubagentTreeNode>()
                walk(row, maxOf(0, (row.depth ?: 0u).toInt()), orphans)
                if (orphans.isNotEmpty()) {
                    clusters.add(DelegationCluster("single:${row.id}", row.delegationId, orphans))
                }
            }
            return clusters
        }
    }
}

/** Bounded terminal output of one background process (`WorkspaceRail.swift:614-618`). */
data class ProcessTerminalStream(
    val processId: String,
    val content: String,
    val closed: Boolean,
)

/**
 * Bounded terminal output state per background process
 * (`WorkspaceRail.swift:620-779`; upstream `agent-terminal-stream.ts:1-168`).
 *
 * Immutable: every operation returns the next buffer. Sizes count Unicode code points (Swift
 * counts `Character`s; the two agree for the text a terminal streams, bar a `\r\n` pair).
 */
data class AgentTerminalStreamBuffer(
    val streams: Map<String, ProcessTerminalStream> = emptyMap(),
    private val commandHeaders: Map<String, String> = emptyMap(),
    private val lastSnapshots: Map<String, String> = emptyMap(),
    /** MRU order: oldest process id first, newest last. */
    val order: List<String> = emptyList(),
    private val closedIds: Set<String> = emptySet(),
    val totalChars: Int = 0,
) {
    fun append(processId: String, chunk: String): AgentTerminalStreamBuffer {
        if (processId.isEmpty()) return this
        return work { w ->
            val prior = w.streams[processId]?.content.orEmpty()
            val reset = chunk.lastIndexOf(RESET_ESCAPE)
            val nextRaw = if (reset >= 0) chunk.substring(reset + RESET_ESCAPE.length) else prior + chunk
            val trimmed = capSuffix(nextRaw, MAX_PROCESS_CHARS)
            w.totalChars += trimmed.cpCount() - prior.cpCount()
            w.closedIds.remove(processId)
            w.streams[processId] = ProcessTerminalStream(processId, trimmed, closed = false)
            w.touch(processId)
            w.evictIfNeeded(keeping = processId)
        }
    }

    /**
     * Merge a `process.list` snapshot into the stream buffer (`agent-terminal-stream.ts:107-168`):
     * seeds new streams with `$ cmd`, appends growing tail deltas on subsequent polls, avoids
     * duplicating output already present via live chunks, and resets when a rolling tail slides.
     */
    fun seed(processId: String, command: String?, outputTail: String?, running: Boolean): AgentTerminalStreamBuffer {
        if (processId.isEmpty()) return this
        return work { w ->
            val cmd = command.orEmpty().trim()
            if (cmd.isNotEmpty()) w.commandHeaders[processId] = "$ $cmd\r\n"
            val header = w.commandHeaders[processId].orEmpty()
            val output = outputTail.orEmpty()
            val shouldClose = !running || processId in w.closedIds

            val existing = w.streams[processId]
            if (existing == null) {
                if (header.isEmpty() && output.isEmpty()) return@work
                val trimmed = capSuffix(header + output, MAX_PROCESS_CHARS)
                val cappedSnap = capSuffix(output, MAX_PROCESS_CHARS)
                val prevSnapLen = w.lastSnapshots[processId]?.cpCount() ?: 0
                w.totalChars += trimmed.cpCount() + cappedSnap.cpCount() - prevSnapLen
                if (output.isNotEmpty()) w.lastSnapshots[processId] = cappedSnap else w.lastSnapshots.remove(processId)
                w.streams[processId] = ProcessTerminalStream(processId, trimmed, shouldClose)
                w.touch(processId)
                w.evictIfNeeded(keeping = processId)
                return@work
            }

            var current = existing
            if (shouldClose && !current.closed) {
                current = current.copy(closed = true)
                w.streams[processId] = current
            }
            if (output.isEmpty()) return@work

            val previous = w.lastSnapshots[processId].orEmpty()
            val body = if (header.isNotEmpty() && current.content.startsWith(header)) {
                current.content.substring(header.length)
            } else {
                current.content
            }

            val cappedSnap = capSuffix(output, MAX_PROCESS_CHARS)
            if (output == previous || output == body || body.endsWith(output)) {
                if (cappedSnap != previous) {
                    w.totalChars += cappedSnap.cpCount() - previous.cpCount()
                    w.lastSnapshots[processId] = cappedSnap
                    w.touch(processId)
                    w.evictIfNeeded(keeping = processId)
                }
                return@work
            }

            val nextRaw = when {
                output.startsWith(body) -> current.content + output.substring(body.length)
                previous.isNotEmpty() && output.startsWith(previous) -> current.content + output.substring(previous.length)
                else -> header + output
            }

            val trimmed = capSuffix(nextRaw, MAX_PROCESS_CHARS)
            w.totalChars += (trimmed.cpCount() - current.content.cpCount()) + (cappedSnap.cpCount() - previous.cpCount())
            w.lastSnapshots[processId] = cappedSnap
            w.streams[processId] = ProcessTerminalStream(processId, trimmed, shouldClose || current.closed)
            w.touch(processId)
            w.evictIfNeeded(keeping = processId)
        }
    }

    fun close(processId: String): AgentTerminalStreamBuffer {
        if (processId.isEmpty()) return this
        return work { w ->
            w.closedIds.add(processId)
            w.streams[processId]?.let { w.streams[processId] = it.copy(closed = true) }
        }
    }

    fun snapshot(processId: String): ProcessTerminalStream? = streams[processId]

    fun isClosed(processId: String): Boolean = streams[processId]?.closed ?: (processId in closedIds)

    fun displayText(processId: String, fallbackTail: String): String {
        val live = streams[processId]
        return if (live != null && live.content.isNotEmpty()) live.content else fallbackTail
    }

    private class Work(buffer: AgentTerminalStreamBuffer) {
        val streams = LinkedHashMap(buffer.streams)
        val commandHeaders = HashMap(buffer.commandHeaders)
        val lastSnapshots = HashMap(buffer.lastSnapshots)
        val order = ArrayList(buffer.order)
        val closedIds = HashSet(buffer.closedIds)
        var totalChars = buffer.totalChars

        fun touch(processId: String) {
            order.remove(processId)
            order.add(processId)
        }

        fun evictIfNeeded(keeping: String) {
            while (streams.size > MAX_PROCESSES || totalChars > MAX_TOTAL_CHARS) {
                val victimIndex = order.indexOfFirst { it != keeping }
                if (victimIndex < 0) break
                val victim = order.removeAt(victimIndex)
                val removedStream = streams.remove(victim)
                val removedSnap = lastSnapshots.remove(victim)
                commandHeaders.remove(victim)
                totalChars = maxOf(0, totalChars - (removedStream?.content?.cpCount() ?: 0) - (removedSnap?.cpCount() ?: 0))
            }
        }

        fun build() = AgentTerminalStreamBuffer(streams, commandHeaders, lastSnapshots, order, closedIds, totalChars)
    }

    private inline fun work(block: (Work) -> Unit): AgentTerminalStreamBuffer {
        val w = Work(this)
        block(w)
        return w.build()
    }

    companion object {
        const val MAX_PROCESS_CHARS = 256_000
        const val MAX_PROCESSES = 24
        const val MAX_TOTAL_CHARS = 2_000_000
        const val RESET_ESCAPE = "\u001Bc"

        private fun String.cpCount(): Int = codePointCount(0, length)

        private fun capSuffix(text: String, maxChars: Int): String {
            val count = text.cpCount()
            if (count <= maxChars) return text
            return text.substring(text.offsetByCodePoints(0, count - maxChars))
        }
    }
}
