import HermesCore
import SwiftUI

/// One changed file's diff, pushed from the workspace's Changes: removed lines red and added ones
/// green, on their old and new line numbers, each hunk marked, long lines wrapped. Its menu copies
/// the diff and, while the uncommitted changes show, stages, unstages or discards the file, each
/// after a question.
struct FileDiffView: View {
    @Environment(HermesAppModel.self) private var model
    let tabId: HermesAppModel.ChatTab.ID
    let file: ReviewFile

    var body: some View {
        Group {
            if let target = model.workspaceTarget(tabId) {
                diff(target)
            } else {
                ContentUnavailableView("Chat Closed", systemImage: "bubble.left.and.text.bubble.right")
            }
        }
        .navigationTitle(file.fileName)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.hidden, for: .tabBar)
    }

    private func diff(_ target: SessionTarget) -> some View {
        let pane = model.rail.reviews[target.ref]
        // A file with staged and unstaged changes is listed twice: match the half this page shows.
        let state = pane?.selected?.path == file.path && pane?.selected?.staged == file.staged ? pane?.diff : nil
        let listed = pane?.files.value?.contains { $0.path == file.path && $0.staged == file.staged }
        let writable = pane?.allowsWrites == true && listed == true
        // Its counts as the latest read gives them (the agent may have written since the tap).
        let current = pane?.files.value?.first { $0.path == file.path && $0.staged == file.staged } ?? file
        return Group {
            switch state {
            case .loaded(let lines)?:
                diffContent(current: current, lines: lines)
            case .failed(let message)?:
                ContentUnavailableView("Could Not Show the Diff", systemImage: "exclamationmark.triangle",
                                       description: Text(message))
            case .loading?, .none:
                if listed == false {
                    // Discarded, committed or reverted meanwhile: a refresh no longer lists it.
                    ContentUnavailableView("No Longer Changed", systemImage: "checkmark.circle",
                                           description: Text("“\(file.path)” has no changes to show now."))
                } else {
                    ProgressView("Reading the diff…")
                }
            }
        }
        .task(id: file.id) { await model.selectReviewFile(target, file) }
        .toolbar {
            if state?.value != nil || writable {
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        if let lines = state?.value {
                            Button("Copy Diff", systemImage: "doc.on.doc") { UIPasteboard.general.string = DiffLine.unifiedText(lines) }
                        }
                        if writable {
                            Section {
                                if file.staged {
                                    Button("Unstage", systemImage: "minus.circle") { model.requestGitWrite(target, .unstage, file: file.path) }
                                } else {
                                    Button("Stage", systemImage: "plus.circle") { model.requestGitWrite(target, .stage, file: file.path) }
                                }
                                Button("Discard Changes…", systemImage: "arrow.uturn.backward", role: .destructive) {
                                    model.requestGitWrite(target, .revert, file: file.path)
                                }
                            }
                        }
                    } label: {
                        Label("File Actions", systemImage: "ellipsis")
                    }
                }
            }
        }
    }

    private func diffContent(current: ReviewFile, lines: [DiffLine]) -> some View {
        let rows = DiffLine.fileDiffRows(lines)
        let unified = DiffLine.unifiedText(lines)
        return VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                Text(current.path).font(AppFont.mono(.footnote))
                HStack(spacing: 6) {
                    Text(current.statusName)
                    Text(verbatim: "+\(current.added)").foregroundStyle(AppTheme.success)
                    Text(verbatim: "−\(current.removed)").foregroundStyle(AppTheme.danger)
                    if current.staged { Text("Staged") }
                }.font(AppFont.caption).foregroundStyle(.secondary)
            }.frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 12).padding(.vertical, 10)
            Divider()
            if rows.isEmpty {
                Text("Git shows no lines for this change: a binary file, or one whose mode alone changed.")
                    .font(AppFont.callout).foregroundStyle(.secondary).padding(12)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                CodeViewerView(
                    documentKey: "diff:\(current.id):\(unified.utf8.count):\(lines.hashValue)",
                    mode: .diff(rows: rows, copyText: unified),
                    onCopyNotice: { model.lastNotice = "Copied." }
                )
            }
        }
    }
}

/// One background process's output, pushed from the workspace's Processes: what it printed as
/// plain text (colours dropped, progress redraws settled), from the end and following new lines
/// while it runs. Copy takes all of it; Stop ends the process after a question. Read again every
/// few seconds while it shows, besides the chunks the gateway streams.
struct ProcessOutputView: View {
    @Environment(HermesAppModel.self) private var model
    let tabId: HermesAppModel.ChatTab.ID
    let processId: String

    var body: some View {
        Group {
            if let target = model.workspaceTarget(tabId) {
                output(target)
            } else {
                ContentUnavailableView("Chat Closed", systemImage: "bubble.left.and.text.bubble.right")
            }
        }
        .navigationTitle("Output")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.hidden, for: .tabBar)
    }

    private func output(_ target: SessionTarget) -> some View {
        let output = model.processOutput(target.ref, processId: processId)
        return Group {
            if let output {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(output.lines.enumerated()), id: \.offset) { _, line in
                            Text(line.isEmpty ? " " : line)
                                .font(AppFont.mono(.caption))
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .textSelection(.enabled)
                    .padding(12)
                }
                // From the end, and staying there as lines come.
                .defaultScrollAnchor(.bottom)
                .defaultScrollAnchor(.bottom, for: .sizeChanges)
                .overlay {
                    if output.lines.isEmpty {
                        ContentUnavailableView("No Output Yet", systemImage: "terminal")
                    }
                }
                .safeAreaInset(edge: .top, spacing: 0) { header(output) }
            } else {
                ContentUnavailableView("Process Gone", systemImage: "terminal",
                                       description: Text("The gateway no longer lists this process."))
            }
        }
        .toolbar {
            if let output {
                ToolbarItemGroup(placement: .primaryAction) {
                    Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = output.text }
                        .disabled(output.lines.isEmpty)
                    if output.isRunning, let process = output.process {
                        Button("Stop", systemImage: "stop.circle") { model.requestKill(target, process: process) }
                    }
                }
            }
        }
        .task(id: target.ref) { await model.pollWorkspaceActivity(target) }
    }

    private func header(_ output: ProcessOutput) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: "$ " + (output.process?.commandLine ?? processId))
                .font(AppFont.mono(.footnote))
                .lineLimit(2)
            HStack(spacing: 6) {
                Circle()
                    .fill(output.isRunning ? Color.green : Color.secondary)
                    .frame(width: 7, height: 7)
                    .accessibilityHidden(true)
                Text(output.isRunning ? "Running" : output.process?.displayStatus ?? "Ended")
            }
            .font(AppFont.caption)
            .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(.bar)
    }
}
