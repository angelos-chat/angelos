import HermesCore
import SwiftUI

/// A chat's workspace (Android's Workspace screen, the Mac's right rail), pushed over the chat from
/// its toolbar: its project's files, what changed in their git repository, and what it left
/// running in the background, one pane at a time. Files and Changes show only for a chat in a
/// stored project, rooted at the project's folders; any other chat shows its processes.
/// Everything is read through the gateway on the rail's state (`HermesAppModel+Workspace.swift`,
/// routed to this chat by `HermesAppModel+PhoneWorkspace.swift`). While it shows, its chat is not
/// on screen, so a request there notifies and shows the in-app banner.
struct WorkspaceView: View {
    @Environment(HermesAppModel.self) private var model
    let tabId: HermesAppModel.ChatTab.ID

    var body: some View {
        Group {
            // A closed chat (deleted, or its gateway removed) goes back to the list with everything
            // pushed over it: `ChatView` dismisses itself.
            if let target = model.workspaceTarget(tabId) {
                panes(target)
            } else {
                ContentUnavailableView("Chat Closed", systemImage: "bubble.left.and.text.bubble.right")
            }
        }
        .navigationTitle("Workspace")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.hidden, for: .tabBar)
    }

    private func panes(_ target: SessionTarget) -> some View {
        let pane = model.shownWorkspacePane(target)
        let offered = model.workspacePanes(target)
        let projectRoot = model.rail.projectRoots[target.ref]
        let connected = model.isConnected(target.ref.gatewayId)
        return Group {
            switch pane {
            case .review: WorkspaceChangesPane(tabId: tabId, target: target)
            case .activity: WorkspaceProcessesPane(tabId: tabId, target: target)
            case .preview: WorkspacePreviewPane(target: target)
            default: WorkspaceFilesPane(target: target)
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            if offered.count > 1 || (!connected && pane != .preview) {
                VStack(spacing: 6) {
                    if offered.count > 1 {
                        Picker("Pane", selection: Binding(get: { model.shownWorkspacePane(target) }, set: { model.showWorkspacePane($0) })) {
                            ForEach(offered) { option in
                                Text(option.phoneTitle).tag(option)
                            }
                        }
                        .pickerStyle(.segmented)
                    }
                    if RailPane.projectPanes.contains(pane), let projectRoot, projectRoot.project.folders.count > 1 {
                        ProjectFolderPicker(root: projectRoot) { model.chooseProjectFolder(target, folder: $0) }
                    }
                    if !connected && pane != .preview {
                        Label("Offline: this is what was read last.", systemImage: "bolt.horizontal.circle")
                            .font(AppFont.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .background(.bar)
            }
        }
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 0) {
                    Text("Workspace").font(AppFont.headline)
                    Text(target.title)
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                .accessibilityElement(children: .combine)
            }
        }
        // A pane is read when it first shows, again when the gateway is back after a failure, and
        // when Files and Changes move to another folder.
        .task(id: "\(pane.rawValue)/\(connected)/\(projectRoot?.folder ?? "")") {
            await model.loadWorkspacePane(target, pane)
        }
        // The chat's project is read when the workspace opens, and followed as it changes: a
        // rename, a folder taken out, an archive or a move.
        .task(id: connected) {
            if connected { await model.loadProject(target) }
        }
        .task(id: model.workspaceProject(target)) {
            model.syncProject(target)
        }
    }
}

/// Which of the project's folders Files and Changes show, when it has more than one.
private struct ProjectFolderPicker: View {
    let root: ProjectRoot
    let choose: (String) -> Void

    var body: some View {
        let folders = root.project.folders
        let labels = root.project.labels
        Picker("Folder", selection: Binding(get: { root.folder }, set: { choose($0) })) {
            ForEach(folders.indices, id: \.self) { index in
                Text(labels[index]).tag(folders[index])
            }
        }
        .pickerStyle(.menu)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A read on its way; offline, why nothing comes.
private struct ReadingRow: View {
    @Environment(HermesAppModel.self) private var model
    let text: String
    let gatewayId: String

    var body: some View {
        if model.isConnected(gatewayId) {
            Label { Text(text) } icon: { ProgressView().controlSize(.small) }
                .foregroundStyle(.secondary)
        } else {
            Label("Not read yet: the gateway is offline.", systemImage: "bolt.horizontal.circle")
                .foregroundStyle(.secondary)
        }
    }
}

// MARK: - Files

/// The chat's project folder on the gateway host as a tree. A tap opens a folder, or shows a file
/// read-only (text with its lines highlighted, or an image); a long press adds a file or folder to
/// the message, as an `@file:` reference the agent reads, or copies its path.
private struct WorkspaceFilesPane: View {
    @Environment(HermesAppModel.self) private var model
    let target: SessionTarget

    var body: some View {
        let pane = model.rail.files[target.ref]
        List {
            if let pane, let root = pane.rootPath {
                Section {
                    ForEach(pane.visibleRows()) { row in
                        switch row {
                        case .entry(let entry, let depth):
                            FileEntryRow(entry: entry, depth: depth, target: target,
                                         isOpen: pane.expanded.contains(entry.path), isSelected: pane.selected == entry.path)
                        case .loading(_, let depth):
                            Label { Text("Loading…") } icon: { ProgressView().controlSize(.small) }
                                .font(AppFont.subheadline)
                                .foregroundStyle(.secondary)
                                .padding(.leading, FileEntryRow.nameIndent(depth))
                        case .empty(_, let depth):
                            Text("Empty folder")
                                .font(AppFont.subheadline)
                                .foregroundStyle(.secondary)
                                .padding(.leading, FileEntryRow.nameIndent(depth))
                        case .failed(let folder, let depth, let message):
                            RetryRow(message: message) { Task { await model.loadFolder(target, path: folder) } }
                                .padding(.leading, FileEntryRow.nameIndent(depth))
                        }
                    }
                } header: {
                    Text(root)
                        .font(AppFont.mono(.caption))
                        .textCase(nil)
                        .lineLimit(1)
                        .truncationMode(.head)
                }
            } else if let message = pane?.root.error {
                RetryRow(message: message) { Task { await model.loadWorkspacePane(target, .files, force: true) } }
            } else {
                ReadingRow(text: "Reading the folder…", gatewayId: target.ref.gatewayId)
            }
        }
        .listStyle(.plain)
        .refreshable { await model.loadWorkspacePane(target, .files, force: true) }
    }
}

/// A file or folder in the tree, indented under its folder; a folder's chevron turns as it opens.
private struct FileEntryRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let entry: FsEntry
    let depth: Int
    let target: SessionTarget
    let isOpen: Bool
    let isSelected: Bool

    /// Where a name starts at `depth`: past the folders above it and the chevron.
    static func nameIndent(_ depth: Int) -> CGFloat { CGFloat(depth) * 16 + 18 }

    var body: some View {
        Button(action: open) {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right")
                    .font(AppFont.symbol(.caption2, .semibold))
                    .foregroundStyle(.tertiary)
                    .rotationEffect(.degrees(isOpen ? 90 : 0))
                    .frame(width: 12)
                    .opacity(entry.isDirectory ? 1 : 0)
                Image(systemName: symbol)
                    .foregroundStyle(entry.isDirectory ? AppTheme.accent : Color.secondary)
                    .frame(width: 22)
                Text(entry.name)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 0)
            }
            .padding(.leading, CGFloat(depth) * 16)
            .contentShape(Rectangle())
        }
        .foregroundStyle(.primary)
        .listRowBackground(isSelected ? AppTheme.selected : nil)
        .accessibilityLabel(entry.isDirectory ? "Folder \(entry.name)" : entry.name)
        .accessibilityValue(entry.isDirectory ? (isOpen ? "Expanded" : "Collapsed") : "")
        .accessibilityHint(entry.isDirectory ? "" : "Shows the file")
        .contextMenu {
            if !entry.isDirectory && classifyFilePreview(path: entry.path) != .sourceOnly {
                Button("Open in Preview", systemImage: "globe") {
                    model.openPreview(target.ref, source: entry.path, label: entry.name, reveal: true, provenance: .file)
                }
            }
            Button("Add to Message", systemImage: "at") {
                model.insertReference(target, path: entry.path, isDirectory: entry.isDirectory)
                // Back to the chat, whose message box takes the reference and the keyboard.
                dismiss()
            }
            Button("Copy Path", systemImage: "doc.on.doc") { UIPasteboard.general.string = entry.path }
        }
    }

    private var symbol: String {
        if entry.isDirectory { return isOpen ? "folder.fill" : "folder" }
        return FileKinds.isImage(entry.path) ? "photo" : "doc.text"
    }

    private func open() {
        if entry.isDirectory {
            Task { await model.toggleFolder(target, path: entry.path) }
        } else {
            Task { await model.openFile(target, path: entry.path) }
        }
    }
}

// MARK: - Changes

/// What changed in the chat's git repository: its branch and counts, then each changed file with
/// its status and line counts. A tap shows a file's diff. While the uncommitted changes show, a
/// swipe stages, unstages or discards a file, each after a question.
private struct WorkspaceChangesPane: View {
    @Environment(HermesAppModel.self) private var model
    let tabId: HermesAppModel.ChatTab.ID
    let target: SessionTarget

    var body: some View {
        let pane = model.rail.reviews[target.ref]
        List {
            if let pane, !pane.isRepo {
                ContentUnavailableView("Not a Git Repository", systemImage: "arrow.triangle.branch",
                                       description: Text("Changes show when the chat's folder is in a git repository."))
                    .listRowBackground(Color.clear)
            } else if let pane {
                Section {
                    if let status = pane.status {
                        Label(status.branchSummary, systemImage: "arrow.triangle.branch")
                        Text(status.countsSummary)
                            .font(AppFont.footnote)
                            .foregroundStyle(.secondary)
                    }
                    Picker("Show", selection: scope(pane)) {
                        ForEach(ReviewScope.allCases, id: \.self) { scope in
                            Text(scope.label).tag(scope)
                        }
                    }
                }
                Section(titled: "Changed Files") {
                    files(pane)
                }
            } else {
                ReadingRow(text: "Reading the changes…", gatewayId: target.ref.gatewayId)
            }
        }
        .refreshable { await model.loadWorkspacePane(target, .review, force: true) }
    }

    /// Uncommitted changes, or everything the branch changed since it left the default branch.
    private func scope(_ pane: ReviewPane) -> Binding<ReviewScope> {
        Binding(get: { pane.scope }, set: { scope in Task { await model.setReviewScope(target, scope) } })
    }

    @ViewBuilder
    private func files(_ pane: ReviewPane) -> some View {
        switch pane.files {
        case .loading:
            ReadingRow(text: "Loading…", gatewayId: target.ref.gatewayId)
        case .failed(let message):
            RetryRow(message: message) { Task { await model.loadWorkspacePane(target, .review, force: true) } }
        case .loaded(let files):
            if files.isEmpty {
                Text(pane.scope == .branch ? "This branch changes nothing yet." : "No uncommitted changes.")
                    .foregroundStyle(.secondary)
            }
            ForEach(files) { file in
                NavigationLink(value: ChatRoute.fileDiff(tabId, file)) {
                    ReviewFileRow(file: file)
                }
                .swipeActions(edge: .leading) {
                    if pane.allowsWrites {
                        Button(file.staged ? "Unstage" : "Stage", systemImage: file.staged ? "minus.circle" : "plus.circle") {
                            model.requestGitWrite(target, file.staged ? .unstage : .stage, file: file.path)
                        }
                        .tint(file.staged ? .orange : .blue)
                    }
                }
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    if pane.allowsWrites {
                        // A destructive role would take the row away before the question is answered.
                        Button("Discard", systemImage: "arrow.uturn.backward") {
                            model.requestGitWrite(target, .revert, file: file.path)
                        }
                        .tint(.red)
                    }
                }
            }
        }
    }
}

/// A changed file: its status letter, its name and folder, the lines added and removed, and
/// whether the change is staged.
private struct ReviewFileRow: View {
    let file: ReviewFile

    var body: some View {
        HStack(spacing: 10) {
            Text(file.status)
                .font(AppFont.mono(.caption, .bold))
                .foregroundStyle(tint)
                .frame(width: 24, height: 24)
                .background(tint.opacity(0.14), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            VStack(alignment: .leading, spacing: 2) {
                Text(file.fileName)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if !file.folder.isEmpty {
                    Text(file.folder)
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.head)
                }
            }
            Spacer(minLength: 4)
            VStack(alignment: .trailing, spacing: 2) {
                HStack(spacing: 4) {
                    Text(verbatim: "+\(file.added)").foregroundStyle(.green)
                    Text(verbatim: "−\(file.removed)").foregroundStyle(.red)
                }
                .font(AppFont.caption.monospacedDigit())
                if file.staged {
                    Text("Staged")
                        .font(AppFont.caption2)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(file.fileName), \(file.statusName)")
        .accessibilityValue("\(file.added) lines added, \(file.removed) removed\(file.staged ? ", staged" : "")")
    }

    private var tint: Color {
        switch file.status {
        case "A": .green
        case "D": .red
        case "R", "C": .blue
        case "U": .purple
        case "?", "??": .secondary
        default: .orange
        }
    }
}

// MARK: - Processes

/// What the chat left running on the gateway host: each background process with its state and how
/// long it has run (a tap shows its output; Stop ends it after a question), then the subagents it
/// delegated to. Read again every few seconds while it shows.
private struct WorkspaceProcessesPane: View {
    @Environment(HermesAppModel.self) private var model
    let tabId: HermesAppModel.ChatTab.ID
    let target: SessionTarget

    var body: some View {
        let pane = model.rail.activity[target.ref]
        let agents = DelegationCluster.group(pane?.subagents ?? []).flatMap(\.nodes)
        List {
            Section(titled: "Processes") {
                processes(pane)
            }
            if !agents.isEmpty {
                Section(titled: "Subagents") {
                    ForEach(agents) { node in
                        SubagentLine(node: node) { model.requestInterrupt(target, subagent: node.row) }
                    }
                }
            }
            if let error = pane?.roster?.error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .refreshable { await model.loadWorkspacePane(target, .activity, force: true) }
        .task(id: target.ref) { await model.pollWorkspaceActivity(target) }
    }

    @ViewBuilder
    private func processes(_ pane: ActivityPane?) -> some View {
        switch pane?.processes {
        case .none, .loading?:
            ReadingRow(text: "Loading…", gatewayId: target.ref.gatewayId)
        case .failed(let message)?:
            RetryRow(message: message) { Task { await model.loadWorkspacePane(target, .activity, force: true) } }
        case .loaded(let rows)?:
            if rows.isEmpty {
                Text("Nothing runs in the background.")
                    .foregroundStyle(.secondary)
            }
            ForEach(rows) { process in
                NavigationLink(value: ChatRoute.processOutput(tabId, processId: process.processId)) {
                    ProcessRow(process: process) { model.requestKill(target, process: process) }
                }
            }
            if rows.contains(where: \.isRunning) {
                // The gateway also stops the chat's background delegations with them.
                Button("Stop All", role: .destructive) { model.requestStopAll(target) }
            }
        }
    }
}

/// A background process: its command, its state and how long it has run, and Stop while it runs.
private struct ProcessRow: View {
    let process: GatewayProcess
    let stop: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: "$ " + process.commandLine)
                    .font(AppFont.mono(.callout))
                    .lineLimit(2)
                HStack(spacing: 6) {
                    Circle()
                        .fill(dot)
                        .frame(width: 7, height: 7)
                        .accessibilityHidden(true)
                    Text(process.displayStatus)
                    if process.isRunning, let started = process.startedDate {
                        Text(started, style: .timer).monospacedDigit()
                    } else if let duration = process.formattedDuration {
                        Text(duration)
                    }
                }
                .font(AppFont.caption)
                .foregroundStyle(.secondary)
            }
            Spacer(minLength: 4)
            if process.isRunning {
                Button("Stop", role: .destructive, action: stop)
                    .buttonStyle(.borderless)
                    .font(AppFont.ui(.callout, .semibold))
            }
        }
    }

    private var dot: Color {
        if process.isRunning { return .green }
        return process.isFailedOrNonZero ? .red : .secondary
    }
}

/// A subagent the chat delegated to, under the one that started it: its goal, its state and
/// current tool, and Stop while it works.
private struct SubagentLine: View {
    let node: SubagentTreeNode
    let stop: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(node.row.goal)
                    .lineLimit(2)
                Text([node.row.status.capitalized, node.row.currentTool].compactMap { $0 }.joined(separator: " · "))
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
            }
            .padding(.leading, CGFloat(node.level) * 14)
            Spacer(minLength: 4)
            if !node.row.isTerminal {
                Button("Stop", role: .destructive, action: stop)
                    .buttonStyle(.borderless)
                    .font(AppFont.ui(.callout, .semibold))
            }
        }
    }
}
