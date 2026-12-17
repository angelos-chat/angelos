import Foundation
import HermesCore

/// The right rail's panes (desktop's right sidebar plus the session surfaces it hosts). The rail
/// always shows the focused pane's session; every pane's state is kept per session, so switching
/// tabs, panes or gateways shows each session's own files, diffs and processes.
enum RailPane: String, CaseIterable, Codable, Sendable, Identifiable {
    case details
    case files
    case preview
    case review
    case artifacts
    case activity
    case rollback
    /// Hermes Bots' Routines: the bot's cron jobs, offered only in Bots mode (desktop registers the
    /// pane only while Bot Mode is on screen, `plugin.tsx:501-612`).
    case routines

    var id: String { rawValue }

    var title: String {
        switch self {
        case .details: "Details"
        case .files: "Files"
        case .preview: "Preview"
        case .review: "Review"
        case .artifacts: "Artifacts"
        case .activity: "Agents & Processes"
        case .rollback: "Checkpoints"
        case .routines: "Routines"
        }
    }

    var symbol: String {
        switch self {
        case .details: "info.circle"
        case .files: "folder"
        case .preview: "globe"
        case .review: "plusminus"
        case .artifacts: "shippingbox"
        case .activity: "person.2.wave.2"
        case .rollback: "clock.arrow.circlepath"
        case .routines: "calendar.badge.clock"
        }
    }

    /// The panes the rail offers: Routines only in Bots mode.
    static func offered(in mode: SidebarMode) -> [RailPane] {
        allCases.filter { $0 != .routines || mode == .bots }
    }
}

// MARK: - Files

/// One session's file tree on the gateway host: the root (its working folder), and each folder's
/// entries loaded lazily when it is first expanded.
struct FilesPane: Sendable {
    var root: LoadState<String> = .loading
    var listings: [String: LoadState<[FsEntry]>] = [:]
    var expanded: Set<String> = []
    var selected: String?

    var rootPath: String? { root.value }
}

/// What the read-only viewer shows.
enum FileContent: Sendable {
    case text(FsTextFile, code: CodeDocument)
    case image(FsImage)
}

/// A file open in the viewer, read through the gateway. `root` is the folder the read is confined
/// to (the session's folder for the tree; `/` for paths the gateway itself named: artifacts and
/// previews, which the client still refuses to climb out of).
struct OpenFile: Identifiable, Sendable {
    let id = UUID()
    let ref: SessionRef
    let profile: String
    let root: String
    let path: String
    var revision: UInt64 = 0
    var content: LoadState<FileContent> = .loading
    var gutterMarks: [DiffGutterMark] = []
    var isEditing = false
    var draftText = ""
    var saveError: String?
    var saving = false

    var name: String { path.split(separator: "/").last.map(String.init) ?? path }

    /// The text the editor may change: whole, not binary, and decoded without loss.
    var loadedText: String? {
        if case .loaded(.text(let file, let code)) = content, code.isEditable { return file.text }
        return nil
    }

    var hasLossyUtf8: Bool {
        if case .loaded(.text(_, let code)) = content { return code.isLossyUtf8 }
        return false
    }

    var isEditable: Bool { loadedText != nil }
    var hasUnsavedChanges: Bool { isEditing && loadedText != draftText }

    @discardableResult
    mutating func applyContent(_ next: LoadState<FileContent>, forRevision rev: UInt64) -> Bool {
        guard rev == revision else { return false }
        content = next
        return true
    }

    @discardableResult
    mutating func applyGutterMarks(_ marks: [DiffGutterMark], forRevision rev: UInt64) -> Bool {
        guard rev == revision else { return false }
        gutterMarks = marks
        return true
    }
}

enum FileKinds {
    static func isImage(_ path: String) -> Bool { isImageFile(path: path) }
}

// MARK: - Preview

enum PreviewProvenance: Equatable, Sendable { case address, file }

enum PreviewMode: String, Equatable, Sendable { case preview, source }

/// Per-tab `/api/fs/stat` baseline and exponential backoff state (D6).
struct PreviewTabWatch: Equatable, Sendable {
    static let baseIntervalMs: UInt64 = 1_500
    static let maxIntervalMs: UInt64 = 15_000
    var stamp: String? = nil
    var needsBaseline = true
    var missedBaseline = false
    var backoffMs: UInt64 = baseIntervalMs
}

extension PreviewRoot {
    /// Confinement root path passed to `/api/fs` calls (`root` for Project, `path` for ExactFile).
    var confinePath: String {
        switch self {
        case .project(let root, _): root
        case .exactFile(let path, _): path
        }
    }
    var isExactFile: Bool { if case .exactFile = self { true } else { false } }
}

/// One-shot signal asking `RootView` to reveal a chat's Workspace on the Preview pane (D5).
struct PreviewRevealRequest: Identifiable, Equatable, Sendable {
    let id = UUID()
    let tabId: HermesAppModel.ChatTab.ID
    let window: String?
}

/// One preview tab: a page or file the agent opened (`preview.open`) or the user opened.
struct PreviewTab: Identifiable, Equatable, Sendable {
    let id = UUID()
    let source: String
    var dedupeKey: String
    var label: String = ""
    var target: PreviewTarget
    /// URL the web view loads (`angelos-preview://<token>/...`, web URL, or SSH-forwarded URL).
    var page: LoadState<String>? = nil
    /// Origin navigation is confined to (`angelos-preview://<token>`, web origin, or forwarded origin).
    var origin: String? = nil
    var currentUrl: String? = nil
    var fileToken: String? = nil
    var fileRoot: PreviewRoot? = nil
    var fileKind: FilePreviewKind? = nil
    var mode: PreviewMode = .preview
    var markdownTruncated = false
    var watch: PreviewTabWatch? = nil
    /// Bumped on Reload, root change, stat change, or crash recovery: recreates the WKWebView (D8).
    var reloadToken = 0
    var crashed = false
    var restRefused = false
    var loadError: String? = nil

    var title: String {
        if !label.isEmpty { return label }
        switch target {
        case .file(let path): return path.split(separator: "/").last.map(String.init) ?? path
        case .web(let url, _, _):
            return url.replacingOccurrences(of: "https://", with: "").replacingOccurrences(of: "http://", with: "")
                .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        default: return source
        }
    }

    /// Logical gateway path or web URL for Copy and display; never exposes `angelos-preview://<token>`.
    var displayAddress: String {
        switch target {
        case .file(let path): path
        case .web(let url, _, _): currentUrl ?? url
        case .external(let url, _), .unreachable(let url, _): url
        case .unsupported(let raw, _): raw
        }
    }

    /// Compact address for the browser bar (project-relative path for project files, else `displayAddress`).
    var barAddress: String {
        if case .project(_, let relativePath) = fileRoot { return relativePath }
        if case .exactFile(_, let filename) = fileRoot { return filename }
        return displayAddress
    }

    var isFile: Bool { if case .file = target { true } else { false } }
    var isExactFile: Bool { fileRoot?.isExactFile == true }
    var isForwardedWeb: Bool { if case .web(_, _, _?) = target { true } else { false } }
    var canToggleSource: Bool { isFile && (fileKind == .webDocument || (fileKind == .markdown && !markdownTruncated)) }
    var showsSource: Bool { isFile && mode == .source }
    /// D7: Web pages, HTML/SVG in Preview mode, and images/PDF all render in `WKWebView`.
    var usesWebView: Bool {
        switch target {
        case .web: true
        case .file: mode == .preview && fileKind != .markdown
        case .unreachable, .external, .unsupported: false
        }
    }
    var canReload: Bool {
        switch target {
        case .web, .file: true
        case .unreachable, .external, .unsupported: false
        }
    }
}

struct PreviewPane: Sendable {
    static let maxTabs = 12
    var tabs: [PreviewTab] = []
    var selectedId: PreviewTab.ID?
    /// A file target's read-only Source content, per tab.
    var files: [PreviewTab.ID: OpenFile] = [:]

    var selected: PreviewTab? { tabs.first { $0.id == selectedId } ?? tabs.last }
}

// MARK: - Review

enum ReviewScope: String, CaseIterable, Sendable {
    case uncommitted
    case branch

    var label: String {
        switch self {
        case .uncommitted: "Uncommitted"
        case .branch: "Branch"
        }
    }
}

struct ReviewPane: Sendable {
    var scope: ReviewScope = .uncommitted
    /// The repository folder the git routes run in (the session's working folder).
    var repo: String?
    var status: GitRepoStatus?
    var files: LoadState<[ReviewFile]> = .loading
    var isRepo = true
    var selected: ReviewFile?
    var diff: LoadState<[DiffLine]>?
    var shipInfo: LoadState<GitShipInfo>?
    var commitContext: LoadState<GitCommitContext>?
    var commitDraft = ""
    var shipping = false

    /// Stage, unstage and revert act on the working tree: only the uncommitted scope offers them.
    var allowsWrites: Bool { scope == .uncommitted && isRepo }
}

// MARK: - Subagents & processes

/// One delegated child, fed by `subagent.*` events and reconciled with `subagent.list`
/// (desktop's `store/subagents.ts` `toProgress` / `reconcileSubagentSnapshot`).
struct SubagentRow: Identifiable, Equatable, Sendable {
    let id: String
    var parentId: String?
    var goal: String
    /// `queued`, `running`, `completed`, `failed` or `interrupted`.
    var status: String
    var model: String?
    var taskIndex: UInt32 = 0
    var taskCount: UInt32 = 1
    var toolCount: UInt32?
    var currentTool: String?
    var summary: String?
    var durationSeconds: Double?
    var childSessionId: String?
    var acceptingSteer = false
    var filesWritten: [String] = []
    /// The newest activity lines (tools, progress, thinking), at most `maxStream`.
    var stream: [String] = []
    var delegationId: String? = nil
    var depth: UInt32? = nil

    static let maxStream = 24
    static let terminal: Set<String> = ["completed", "failed", "interrupted"]

    var isTerminal: Bool { Self.terminal.contains(status) }

    /// Desktop's `asStatus`: `timeout` / `error` read as failed, `cancelled` as interrupted, and an
    /// unrecognised status on `subagent.complete` as failed (a dead row never spins).
    static func status(_ raw: String?, terminalEvent: Bool) -> String {
        subagentStatus(raw: raw, terminalEvent: terminalEvent)
    }

    static func id(for update: SubagentUpdate) -> String {
        update.subagentId ?? "\(update.parentId ?? "root"):\(update.taskIndex):\(update.goal)"
    }

    mutating func append(_ line: String) {
        let line = line.split(whereSeparator: \.isNewline).joined(separator: " ").trimmingCharacters(in: .whitespaces)
        guard !line.isEmpty, stream.last != line else { return }
        stream.append(String(line.prefix(220)))
        if stream.count > Self.maxStream { stream.removeFirst(stream.count - Self.maxStream) }
    }
}

/// What a session has running in the background, for the indicator above its composer.
struct BackgroundActivity: Equatable {
    let processes: [GatewayProcess]
    let subagents: [SubagentRow]

    var isEmpty: Bool { processes.isEmpty && subagents.isEmpty }

    /// "2 processes · 1 agent running" (the chat's processes row, README §Over the composer), or
    /// nil when nothing runs.
    var summary: String? {
        ProcessesWords.summary(processes: processes.count, agents: subagents.count)
    }

    /// The row's trailing words: the first process's program and how long it has run ("tcpdump ·
    /// 14s"), else the first agent's goal.
    func lead(now: Date = Date()) -> String? {
        if let process = processes.first {
            return ProcessesWords.lead(name: ProcessesWords.shortName(process.commandLine), seconds: process.durationSeconds(now: now))
        }
        return subagents.first?.goal
    }

    /// One line per item: a process's first command line, a subagent's goal and current tool.
    var lines: [String] {
        processes.map { "$ " + $0.commandLine }
            + subagents.map { row in row.currentTool.map { "\(row.goal) — \($0)" } ?? row.goal }
    }
}

/// How the rail shows a background process; the rules live in the core (`workspace_rail.rs`).
extension GatewayProcess {
    var isRunning: Bool { processIsRunning(process: self) }

    var isFailedOrNonZero: Bool { processIsFailedOrNonZero(process: self) }

    /// First non-empty trimmed line of the command, falling back to `processId`.
    var commandLine: String { processCommandLine(process: self) }

    var hasMultilineCommand: Bool { processHasMultilineCommand(process: self) }

    var startedDate: Date? {
        processStartedEpochSeconds(process: self).map { Date(timeIntervalSince1970: $0) }
    }

    func durationSeconds(now: Date = Date()) -> TimeInterval? {
        processDurationSeconds(process: self, nowEpochSeconds: now.timeIntervalSince1970)
    }

    var formattedDuration: String? {
        formattedDuration(now: Date())
    }

    func formattedDuration(now: Date) -> String? {
        processFormattedDuration(process: self, nowEpochSeconds: now.timeIntervalSince1970)
    }

    var displayStatus: String { processDisplayStatus(process: self) }
}

struct ActivityPane: Sendable {
    /// Identity of this pane: a reopened session gets a new one, so late answers meant for the
    /// closed one are dropped.
    let id = UUID()
    var subagents: [SubagentRow] = []
    var roster: LoadState<Bool>?
    var processes: LoadState<[GatewayProcess]>?
    var tails: [String: LoadState<SubagentTail>] = [:]
    var terminalStreams = AgentTerminalStreamBuffer()
    /// Ids of children that ended and must not come back from a late roster.
    var retired: Set<String> = []

    var runningCount: Int { subagents.filter { !$0.isTerminal }.count + (processes?.value?.filter(\.isRunning).count ?? 0) }

    /// Compact summary of currently running work for `RailHeader.subtitle`.
    var runningSummary: String? {
        let runningProcesses = processes?.value?.filter(\.isRunning).count ?? 0
        let runningAgents = subagents.filter { !$0.isTerminal }.count
        return Self.formatRunningSummary(
            processes: runningProcesses,
            subagents: runningAgents,
            processNoun: "process",
            processPlural: "processes",
            agentNoun: "agent",
            agentPlural: "agents"
        )
    }

    static func formatRunningSummary(
        processes: Int,
        subagents: Int,
        processNoun: String,
        processPlural: String,
        agentNoun: String,
        agentPlural: String
    ) -> String? {
        HermesCore.formatRunningSummary(processes: UInt32(processes), subagents: UInt32(subagents), processNoun: processNoun,
                                        processPlural: processPlural, agentNoun: agentNoun, agentPlural: agentPlural)
    }

    /// A live `subagent.*` event (desktop `upsertSubagent`): a retired child is not recreated.
    mutating func apply(_ eventType: String, _ update: SubagentUpdate) {
        let id = SubagentRow.id(for: update)
        if retired.contains(id) { return }
        let index = subagents.firstIndex { $0.id == id }
        if let index, subagents[index].isTerminal { return }
        var row = index.map { subagents[$0] } ?? SubagentRow(id: id, goal: update.goal.isEmpty ? "Subagent" : update.goal, status: "running")
        row.status = SubagentRow.status(update.status, terminalEvent: eventType == "subagent.complete")
        if !update.goal.isEmpty { row.goal = update.goal }
        row.parentId = update.parentId ?? row.parentId
        row.delegationId = update.delegationId ?? row.delegationId
        row.depth = update.depth ?? row.depth
        row.model = update.model ?? row.model
        row.taskIndex = update.taskIndex
        row.taskCount = update.taskCount
        row.toolCount = update.toolCount ?? row.toolCount
        row.childSessionId = update.childSessionId ?? row.childSessionId
        row.durationSeconds = update.durationSeconds ?? row.durationSeconds
        if !update.filesWritten.isEmpty { row.filesWritten = update.filesWritten }
        if let tool = update.toolName, !tool.isEmpty {
            row.append(Self.toolLine(tool, update.toolPreview ?? update.text))
            row.currentTool = tool
        }
        switch eventType {
        case "subagent.progress": if let text = update.text { row.append(text) }
        case "subagent.thinking": if let text = update.text { row.append("💭 " + text) }
        default: break
        }
        if row.isTerminal {
            row.currentTool = nil
            let summary = update.summary ?? update.text
                ?? (update.status == "timeout" ? "Timed out after \(update.durationSeconds.map { String(format: "%.0f", $0) } ?? "?")s" : nil)
            if let summary, !summary.isEmpty {
                row.summary = summary
                row.append(summary)
            }
        }
        if let index { subagents[index] = row } else { subagents.append(row) }
    }

    /// A `subagent.list` answer (desktop `reconcileSubagentSnapshot`): finished rows stay, live rows
    /// the roster no longer holds go, roster rows update the live ones; failed async delegations
    /// become terminal failed rows unless a live row covers that task.
    mutating func reconcile(_ roster: SubagentRoster) {
        let ids = Set(roster.subagents.map(\.subagentId))
        for row in subagents where row.isTerminal { retired.insert(row.id) }
        subagents = subagents.filter { $0.isTerminal || ids.contains($0.id) }
        for child in roster.subagents where !retired.contains(child.subagentId) {
            let status = SubagentRow.status(child.status, terminalEvent: false)
            if let i = subagents.firstIndex(where: { $0.id == child.subagentId }) {
                if subagents[i].isTerminal { continue }
                subagents[i].status = status
                subagents[i].parentId = child.parentId ?? subagents[i].parentId
                subagents[i].delegationId = child.delegationId ?? subagents[i].delegationId
                subagents[i].depth = child.depth ?? subagents[i].depth
                subagents[i].model = child.model ?? subagents[i].model
                subagents[i].toolCount = child.toolCount ?? subagents[i].toolCount
                subagents[i].acceptingSteer = child.acceptingSteer
                subagents[i].childSessionId = child.childSessionId ?? subagents[i].childSessionId
            } else {
                var row = SubagentRow(id: child.subagentId, parentId: child.parentId, goal: child.goal.isEmpty ? "Subagent" : child.goal,
                                      status: status, model: child.model, delegationId: child.delegationId, depth: child.depth)
                row.toolCount = child.toolCount
                row.acceptingSteer = child.acceptingSteer
                row.childSessionId = child.childSessionId
                if let last = child.lastTool { row.append(Self.toolLine(last, nil)) }
                subagents.append(row)
            }
        }
        for failure in roster.delegations {
            let id = "delegation:\(failure.delegationId):\(failure.taskIndex)"
            guard !retired.contains(id), !subagents.contains(where: { $0.id == id }) else { continue }
            var row = SubagentRow(id: id, goal: failure.goal.isEmpty ? "Delegated task" : failure.goal, status: "failed")
            row.delegationId = failure.delegationId
            row.taskIndex = failure.taskIndex
            row.summary = failure.error
            if let error = failure.error { row.append(error) }
            subagents.append(row)
        }
    }

    mutating func seedProcesses(_ rows: [GatewayProcess]) {
        for process in rows {
            terminalStreams.seed(
                processId: process.processId,
                command: process.commandLine,
                outputTail: process.outputTail,
                running: process.isRunning
            )
        }
    }

    /// Desktop's `formatTool`: `Read File("src/a.rs")`.
    static func toolLine(_ name: String, _ preview: String?) -> String {
        subagentToolLine(name: name, preview: preview)
    }
}

// MARK: - Rollback

struct RollbackPane: Sendable {
    var listing: LoadState<RollbackListing> = .loading
    var selected: String?
    var diff: LoadState<[DiffLine]>?
    /// The diff's `--stat` summary.
    var stat: String?
}

// MARK: - The rail

/// A pending debounced refresh of one pane of one session.
struct RailRefreshKey: Hashable, Sendable {
    let ref: SessionRef
    let pane: RailPane
}

/// Every session's rail state, keyed by session (on any gateway).
struct WorkspaceRailState: Sendable {
    var files: [SessionRef: FilesPane] = [:]
    var previews: [SessionRef: PreviewPane] = [:]
    var reviews: [SessionRef: ReviewPane] = [:]
    var artifacts: [SessionRef: LoadState<ArtifactScan>] = [:]
    var activity: [SessionRef: ActivityPane] = [:]
    var rollback: [SessionRef: RollbackPane] = [:]
    /// Gateway-wide active session/background roster (`subagent.roster`).
    var globalAgents: [String: LoadState<[SubagentRosterSession]>] = [:]
    /// The file open in the viewer sheet.
    var openFile: OpenFile?
    /// Each chat's project folder for Files and Review; none outside a stored project.
    var projectRoots: [SessionRef: ProjectRoot] = [:]
    /// Chats the projects were read again for because the tree did not list them.
    var projectRereads: Set<SessionRef> = []

    /// A session's last tab closed: forget everything the rail held for it.
    mutating func forget(_ ref: SessionRef) {
        projectRoots[ref] = nil
        projectRereads.remove(ref)
        files[ref] = nil
        previews[ref] = nil
        reviews[ref] = nil
        artifacts[ref] = nil
        activity[ref] = nil
        rollback[ref] = nil
        if openFile?.ref == ref { openFile = nil }
    }

    mutating func forgetGateway(_ gatewayId: String) {
        projectRoots = projectRoots.filter { $0.key.gatewayId != gatewayId }
        projectRereads = projectRereads.filter { $0.gatewayId != gatewayId }
        files = files.filter { $0.key.gatewayId != gatewayId }
        previews = previews.filter { $0.key.gatewayId != gatewayId }
        reviews = reviews.filter { $0.key.gatewayId != gatewayId }
        artifacts = artifacts.filter { $0.key.gatewayId != gatewayId }
        activity = activity.filter { $0.key.gatewayId != gatewayId }
        rollback = rollback.filter { $0.key.gatewayId != gatewayId }
        globalAgents[gatewayId] = nil
        if openFile?.ref.gatewayId == gatewayId { openFile = nil }
    }
}

/// One node in the subagent hierarchy (upstream `apps/desktop/src/app/agents/index.tsx`).
struct SubagentTreeNode: Identifiable, Equatable, Sendable {
    let row: SubagentRow
    let level: Int
    var id: String { row.id }
}

/// A delegation batch or standalone root subtree (`apps/desktop/src/store/subagents.ts`).
struct DelegationCluster: Identifiable, Equatable, Sendable {
    let id: String
    let delegationId: String?
    let nodes: [SubagentTreeNode]

    var isBatch: Bool {
        guard let delegationId, !delegationId.isEmpty else { return false }
        return nodes.count > 1 || (nodes.first?.row.taskCount ?? 1) > 1
    }

    var activeCount: Int { nodes.filter { !$0.row.isTerminal }.count }
    var completedCount: Int { nodes.filter { $0.row.status == "completed" }.count }
    var failedCount: Int { nodes.filter { $0.row.status == "failed" || $0.row.status == "interrupted" }.count }

    /// Build a cycle-safe tree grouping top-level roots by `delegationId` while expanding child subtrees beneath parents.
    static func group(_ rows: [SubagentRow]) -> [DelegationCluster] {
        guard !rows.isEmpty else { return [] }
        let byId = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var childrenOf: [String: [SubagentRow]] = [:]
        var roots: [SubagentRow] = []

        for row in rows {
            if let pid = row.parentId, !pid.isEmpty, pid != row.id, byId[pid] != nil {
                childrenOf[pid, default: []].append(row)
            } else {
                roots.append(row)
            }
        }

        var visited: Set<String> = []

        func walk(_ node: SubagentRow, level: Int, into out: inout [SubagentTreeNode]) {
            guard visited.insert(node.id).inserted else { return }
            out.append(SubagentTreeNode(row: node, level: level))
            for child in childrenOf[node.id] ?? [] {
                walk(child, level: level + 1, into: &out)
            }
        }

        // Preserve arrival order of clusters; merge top-level roots sharing a non-empty `delegationId`.
        var clusterOrder: [String] = []
        var clusterDelegation: [String: String?] = [:]
        var clusterRoots: [String: [SubagentRow]] = [:]

        func appendRoot(_ root: SubagentRow) {
            let key: String
            let did: String?
            if let raw = root.delegationId, !raw.isEmpty {
                key = "batch:\(raw)"
                did = raw
            } else {
                key = "single:\(root.id)"
                did = nil
            }
            if clusterRoots[key] == nil {
                clusterOrder.append(key)
                clusterDelegation[key] = did
            }
            clusterRoots[key, default: []].append(root)
        }

        for root in roots { appendRoot(root) }

        var clusters: [DelegationCluster] = []
        for key in clusterOrder {
            var nodes: [SubagentTreeNode] = []
            for root in clusterRoots[key] ?? [] {
                let baseLevel = max(0, Int(root.depth ?? 0))
                walk(root, level: baseLevel, into: &nodes)
            }
            if !nodes.isEmpty {
                clusters.append(DelegationCluster(id: key, delegationId: clusterDelegation[key] ?? nil, nodes: nodes))
            }
        }

        // Any node caught in a parent cycle still surfaces at root rather than vanishing silently.
        for row in rows where !visited.contains(row.id) {
            var orphanNodes: [SubagentTreeNode] = []
            walk(row, level: max(0, Int(row.depth ?? 0)), into: &orphanNodes)
            if !orphanNodes.isEmpty {
                clusters.append(DelegationCluster(id: "single:\(row.id)", delegationId: row.delegationId, nodes: orphanNodes))
            }
        }

        return clusters
    }
}

/// Bounded terminal output state per background process.
/// Upstream: `apps/desktop/src/app/right-sidebar/terminal/agent-terminal-stream.ts:1-168`.
struct ProcessTerminalStream: Equatable, Sendable {
    let processId: String
    var content: String
    var closed: Bool
}

struct AgentTerminalStreamBuffer: Equatable, Sendable {
    static let maxProcessChars = 256_000
    static let maxProcesses = 24
    static let maxTotalChars = 2_000_000
    static let resetEscape = "\u{1B}c"

    private(set) var streams: [String: ProcessTerminalStream] = [:]
    private(set) var commandHeaders: [String: String] = [:]
    private(set) var lastSnapshots: [String: String] = [:]
    /// MRU order: oldest process id at index 0, newest at end.
    private(set) var order: [String] = []
    private(set) var closedIds: Set<String> = []
    private(set) var totalChars: Int = 0

    mutating func append(processId: String, chunk: String) {
        guard !processId.isEmpty else { return }
        let prior = streams[processId]?.content ?? ""
        let nextRaw: String
        if let resetRange = chunk.range(of: Self.resetEscape, options: .backwards) {
            nextRaw = String(chunk[resetRange.upperBound...])
        } else {
            nextRaw = prior + chunk
        }
        let trimmed = Self.capSuffix(nextRaw, maxChars: Self.maxProcessChars)
        totalChars += trimmed.count - prior.count
        closedIds.remove(processId)
        streams[processId] = ProcessTerminalStream(processId: processId, content: trimmed, closed: false)
        touch(processId)
        evictIfNeeded(keeping: processId)
    }

    /// Merge a `process.list` snapshot into the stream buffer (`agent-terminal-stream.ts:107-168`):
    /// seeds new streams with `$ cmd`, appends growing tail deltas on subsequent polls, avoids
    /// duplicating output already present via live chunks, and resets when a rolling tail slides.
    mutating func seed(processId: String, command: String?, outputTail: String?, running: Bool) {
        guard !processId.isEmpty else { return }
        let cmd = (command ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if !cmd.isEmpty {
            commandHeaders[processId] = "$ \(cmd)\r\n"
        }
        let header = commandHeaders[processId] ?? ""
        let output = outputTail ?? ""
        let shouldClose = !running || closedIds.contains(processId)

        guard var existing = streams[processId] else {
            guard !header.isEmpty || !output.isEmpty else { return }
            let trimmed = Self.capSuffix(header + output, maxChars: Self.maxProcessChars)
            let cappedSnap = Self.capSuffix(output, maxChars: Self.maxProcessChars)
            let prevSnapLen = lastSnapshots[processId]?.count ?? 0
            totalChars += trimmed.count + cappedSnap.count - prevSnapLen
            if !output.isEmpty {
                lastSnapshots[processId] = cappedSnap
            } else {
                lastSnapshots.removeValue(forKey: processId)
            }
            streams[processId] = ProcessTerminalStream(processId: processId, content: trimmed, closed: shouldClose)
            touch(processId)
            evictIfNeeded(keeping: processId)
            return
        }

        if shouldClose && !existing.closed {
            existing.closed = true
            streams[processId] = existing
        }
        guard !output.isEmpty else { return }

        let previous = lastSnapshots[processId] ?? ""
        let body = (!header.isEmpty && existing.content.hasPrefix(header))
            ? String(existing.content.dropFirst(header.count))
            : existing.content

        let cappedSnap = Self.capSuffix(output, maxChars: Self.maxProcessChars)
        if output == previous || output == body || body.hasSuffix(output) {
            if cappedSnap != previous {
                totalChars += cappedSnap.count - previous.count
                lastSnapshots[processId] = cappedSnap
                touch(processId)
                evictIfNeeded(keeping: processId)
            }
            return
        }

        let nextRaw: String
        if output.hasPrefix(body) {
            nextRaw = existing.content + String(output.dropFirst(body.count))
        } else if !previous.isEmpty, output.hasPrefix(previous) {
            nextRaw = existing.content + String(output.dropFirst(previous.count))
        } else {
            nextRaw = header + output
        }

        let trimmed = Self.capSuffix(nextRaw, maxChars: Self.maxProcessChars)
        totalChars += (trimmed.count - existing.content.count) + (cappedSnap.count - previous.count)
        lastSnapshots[processId] = cappedSnap
        streams[processId] = ProcessTerminalStream(
            processId: processId,
            content: trimmed,
            closed: shouldClose || existing.closed
        )
        touch(processId)
        evictIfNeeded(keeping: processId)
    }

    mutating func seedProcesses(_ rows: [GatewayProcess]) {
        for row in rows {
            seed(
                processId: row.processId,
                command: row.command,
                outputTail: row.outputTail,
                running: row.status == "running"
            )
        }
    }

    mutating func close(processId: String) {
        guard !processId.isEmpty else { return }
        closedIds.insert(processId)
        if var existing = streams[processId] {
            existing.closed = true
            streams[processId] = existing
        }
    }

    func snapshot(for processId: String) -> ProcessTerminalStream? {
        streams[processId]
    }

    func isClosed(_ processId: String) -> Bool {
        streams[processId]?.closed ?? closedIds.contains(processId)
    }

    func displayText(for processId: String, fallbackTail: String) -> String {
        if let live = streams[processId], !live.content.isEmpty {
            return live.content
        }
        return fallbackTail
    }

    private mutating func touch(_ processId: String) {
        order.removeAll { $0 == processId }
        order.append(processId)
    }

    private mutating func evictIfNeeded(keeping currentId: String) {
        while (streams.count > Self.maxProcesses || totalChars > Self.maxTotalChars),
              let victimIdx = order.firstIndex(where: { $0 != currentId }) {
            let victimId = order.remove(at: victimIdx)
            let removedStream = streams.removeValue(forKey: victimId)
            let removedSnap = lastSnapshots.removeValue(forKey: victimId)
            commandHeaders.removeValue(forKey: victimId)
            totalChars = max(0, totalChars - (removedStream?.content.count ?? 0) - (removedSnap?.count ?? 0))
        }
    }

    private static func capSuffix(_ text: String, maxChars: Int) -> String {
        guard text.count > maxChars else { return text }
        return String(text.suffix(maxChars))
    }
}
