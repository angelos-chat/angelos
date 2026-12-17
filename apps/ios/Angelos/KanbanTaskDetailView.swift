import HermesCore
import SwiftUI

/// Kanban K1–K2 task detail (D2, D5): facts, status-relevant primary action, overflow menu
/// (Reassign, Decompose, Add child task, Delete), Markdown body, summary/result, tappable
/// parents/children, comments with inline composer, Run History, and attachments.
struct KanbanTaskDetailView: View {
    @Environment(HermesAppModel.self) private var model
    let route: KanbanTaskRoute
    let scene: KanbanSceneState
    let showInlineHeader: Bool

    private struct PendingRunningReassign: Equatable {
        let assignee: String?
    }

    @State private var confirmStop = false
    @State private var confirmDelete = false
    @State private var pendingRunningReassign: PendingRunningReassign? = nil

    private var detail: LoadState<KanbanTaskDetail> { scene.detail(for: route) }
    private var viewState: KanbanTaskViewState { scene.viewState(for: route) }
    private var pendingAction: KanbanTaskAction? { scene.pendingAction(for: route, in: model) }
    private var busy: Bool { pendingAction != nil }
    private var nowMs: Int64 { model.kanbanNowMs() }
    private var canAct: Bool { model.isKanbanLive(route.gatewayId) && model.hasRestAccess(route.gatewayId) }
    private var boardAssignees: [String] { model.kanbanState(for: route.gatewayId).board?.assignees ?? [] }

    private var headerTitle: String {
        detail.value.map { KanbanRules.displayTitle($0.task.title, fallback: $0.task.id) } ?? route.taskId
    }

    var body: some View {
        chromeBody
            .confirmationDialog("Approve task?", isPresented: Binding(get: { viewState.confirmApprove }, set: { if !$0 { scene.dismissApproveConfirmation(for: route) } }), titleVisibility: .visible) {
                Button("Approve") { _ = scene.confirmApproveTask(using: model) }
                Button("Cancel", role: .cancel) { scene.dismissApproveConfirmation(for: route) }
            } message: {
                Text("Mark this review task done?")
            }
            .confirmationDialog("Stop worker?", isPresented: $confirmStop, titleVisibility: .visible) {
                Button("Stop worker", role: .destructive) { _ = scene.reclaimTask(using: model) }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Stop the running worker and return this task to the queue?")
            }
            .confirmationDialog("Delete task?", isPresented: $confirmDelete, titleVisibility: .visible) {
                Button("Delete", role: .destructive) { _ = scene.deleteTask(using: model) }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("This permanently removes the task, its comments and run history; tasks waiting on it stop waiting.")
            }
            .alert(
                "Stop worker and reassign?",
                isPresented: Binding(
                    get: { pendingRunningReassign != nil },
                    set: { if !$0 { pendingRunningReassign = nil } }
                ),
                presenting: pendingRunningReassign
            ) { target in
                Button("Stop and reassign", role: .destructive) {
                    pendingRunningReassign = nil
                    _ = scene.reassignTask(assignee: target.assignee, reclaimFirst: true, using: model)
                }
                Button("Cancel", role: .cancel) { pendingRunningReassign = nil }
            } message: { target in
                if let assignee = target.assignee {
                    Text("Stop the running worker and reassign this task to \(assignee)?")
                } else {
                    Text("Stop the running worker and unassign this task?")
                }
            }
            .onChange(of: route) { _, _ in
                confirmStop = false
                confirmDelete = false
                pendingRunningReassign = nil
            }
    }

    @ViewBuilder
    private var chromeBody: some View {
        if showInlineHeader {
            taskBody.safeAreaInset(edge: .top, spacing: 0) { inlineHeader }
        } else {
            taskBody.toolbar {
                ToolbarItemGroup(placement: .primaryAction) { toolbarControls }
            }
        }
    }

    private var inlineHeader: some View {
        HStack(spacing: 10) {
            if scene.canGoBack {
                Button { _ = scene.popTask(using: model) } label: {
                    Label("Back", systemImage: "chevron.backward").labelStyle(.iconOnly)
                }
                .accessibilityLabel("Back to previous task")
            }
            Text(headerTitle).font(AppFont.headline).lineLimit(1)
            Spacer()
            toolbarControls
            Button("Close", systemImage: "xmark") { scene.dismissTasks() }.labelStyle(.iconOnly)
        }
        .padding(.horizontal, 16).padding(.vertical, 10).background(.bar)
    }

    @ViewBuilder
    private var toolbarControls: some View {
        Button("Refresh", systemImage: "arrow.clockwise") { _ = scene.reloadCurrentTask(using: model) }
            .labelStyle(.iconOnly)
            .disabled(busy)
        if canAct, let task = detail.value?.task {
            overflowMenu(for: task)
        }
    }

    private func overflowMenu(for task: KanbanTask) -> some View {
        let actions = KanbanRules.taskActions(for: task.status)
        return Menu {
            if actions.canReassign { reassignSubmenu(task: task, actions: actions) }
            if actions.canDecompose {
                Button("Decompose", systemImage: "arrow.triangle.branch") { _ = scene.decomposeTask(using: model) }
                    .disabled(busy || viewState.needsReloadBeforeRetry)
            }
            if actions.canAddChild {
                Button("Add child task", systemImage: "plus.square.on.square") {
                    scene.openNewTask(
                        gatewayId: route.gatewayId,
                        parent: KanbanLinkedTask(id: task.id, title: KanbanRules.displayTitle(task.title, fallback: task.id), status: task.status),
                        using: model
                    )
                }
                .disabled(busy)
            }
            Divider()
            Button(role: .destructive) { confirmDelete = true } label: {
                Label("Delete", systemImage: "trash")
                if actions.deleteBlockedByRunning {
                    Text("Stop worker first")
                }
            }
            .disabled(!actions.canDelete || busy)
        } label: {
            Label("Task actions", systemImage: "ellipsis.circle").labelStyle(.iconOnly)
        }
        .disabled(busy)
    }

    private func reassignSubmenu(task: KanbanTask, actions: KanbanTaskActionSet) -> some View {
        let current = KanbanRules.nonBlank(task.assignee)
        let options = KanbanRules.reassignOptions(boardAssignees: boardAssignees, current: task.assignee)
        return Menu {
            Button { pickAssignee(nil, current: current, actions: actions) } label: {
                pickerLabel("Unassigned", selected: current == nil)
            }
            ForEach(options, id: \.self) { name in
                Button { pickAssignee(name, current: current, actions: actions) } label: {
                    pickerLabel(name, selected: current == name)
                }
            }
        } label: {
            Label("Reassign", systemImage: "person.badge.key")
        }
        .disabled(busy)
    }

    @ViewBuilder
    private func pickerLabel(_ title: String, selected: Bool) -> some View {
        if selected { Label(title, systemImage: "checkmark") } else { Text(title) }
    }

    private func pickAssignee(_ chosen: String?, current: String?, actions: KanbanTaskActionSet) {
        guard chosen != current else { return }
        if actions.reassignRequiresStopConfirm {
            pendingRunningReassign = PendingRunningReassign(assignee: chosen)
        } else {
            _ = scene.reassignTask(assignee: chosen, reclaimFirst: false, using: model)
        }
    }

    private var taskBody: some View {
        VStack(spacing: 0) {
            statusBanner
            switch detail {
            case .loading:
                ProgressView("Reading task…").frame(maxWidth: .infinity, maxHeight: .infinity)
            case .failed(let message):
                ContentUnavailableView {
                    Label("Could Not Read Task", systemImage: "exclamationmark.triangle")
                } description: { Text(message) } actions: {
                    Button("Retry") { _ = scene.reloadCurrentTask(using: model) }.buttonStyle(.bordered)
                }
            case .loaded(let loaded):
                detailScroll(loaded)
            }
        }
    }

    @ViewBuilder
    private var statusBanner: some View {
        let errorText = KanbanRules.taskBannerErrorText(viewState)
        if detail.value != nil || busy, busy || errorText != nil || viewState.actionNotice != nil {
            VStack(alignment: .leading, spacing: 4) {
                if busy {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Working…").font(AppFont.caption).foregroundStyle(.secondary)
                    }
                }
                if let errorText {
                    Text(errorText).font(AppFont.caption).foregroundStyle(AppTheme.danger)
                }
                if let notice = viewState.actionNotice {
                    Text(KanbanRules.taskNoticeText(notice)).font(AppFont.caption).foregroundStyle(AppTheme.accent)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16).padding(.vertical, 8)
            .background(AppTheme.surfaceAlt)
            Divider()
        }
    }

    private func detailScroll(_ loaded: KanbanTaskDetail) -> some View {
        let task = loaded.task
        let actions = KanbanRules.taskActions(for: task.status)
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                factsSection(task)
                if canAct, let primary = actions.primary { primaryActionButton(primary) }
                if let body = KanbanRules.nonBlank(task.body) {
                    MarkdownView(text: body)
                } else {
                    Text("No description.").font(AppFont.body).foregroundStyle(.secondary)
                }
                if let summary = KanbanRules.nonBlank(task.latestSummary) {
                    sectionBlock("Latest handoff") { Text(summary).font(AppFont.body).textSelection(.enabled) }
                }
                if let result = KanbanRules.nonBlank(task.result) {
                    sectionBlock("Result") { Text(result).font(AppFont.body).textSelection(.enabled) }
                }
                if !loaded.parents.isEmpty { linkedSection("Parents", tasks: loaded.parents) }
                if !loaded.children.isEmpty { linkedSection("Children", tasks: loaded.children) }
                if canAct || !loaded.comments.isEmpty {
                    sectionBlock("Comments") {
                        VStack(alignment: .leading, spacing: 12) {
                            ForEach(Array(loaded.comments.enumerated()), id: \.offset) { _, c in commentRow(c) }
                            if canAct { commentComposer(actions: actions) }
                        }
                    }
                }
                if !loaded.runs.isEmpty {
                    sectionBlock("Run history") {
                        VStack(alignment: .leading, spacing: 12) {
                            ForEach(Array(loaded.runs.enumerated()), id: \.offset) { _, r in runRow(r) }
                        }
                    }
                }
                if !loaded.attachments.isEmpty {
                    sectionBlock("Attachments") {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(Array(loaded.attachments.enumerated()), id: \.offset) { _, file in
                                HStack(spacing: 8) {
                                    Image(systemName: "paperclip").font(AppFont.symbol(.caption)).foregroundStyle(.secondary)
                                    Text("\(file.filename) · \(KanbanRules.formatFileSize(file.size))")
                                        .font(AppFont.subheadline).textSelection(.enabled)
                                }
                            }
                        }
                    }
                }
            }
            .padding(16)
        }
        .scrollDismissesKeyboard(.interactively)
    }

    @ViewBuilder
    private func primaryActionButton(_ action: KanbanTaskAction) -> some View {
        switch action {
        case .unblock:
            Button("Unblock") { _ = scene.unblockTask(using: model) }
                .buttonStyle(.monoProminent)
                .disabled(busy)
        case .approve:
            Button("Approve") { _ = scene.requestApproveConfirmation(using: model) }
                .buttonStyle(.monoProminent)
                .disabled(busy)
        case .stopWorker:
            Button("Stop worker", role: .destructive) { confirmStop = true }
                .buttonStyle(.borderedProminent)
                .disabled(busy)
        case .specify:
            Button("Specify") { _ = scene.specifyTask(using: model) }
                .buttonStyle(.monoProminent)
                .disabled(busy || viewState.needsReloadBeforeRetry)
        default:
            EmptyView()
        }
    }

    private func commentComposer(actions: KanbanTaskActionSet) -> some View {
        let draft = Binding<String>(
            get: { scene.viewState(for: route).commentDraft },
            set: { scene.setCommentDraft($0, for: route) }
        )
        let canSend = KanbanRules.canSendComment(draft: viewState.commentDraft, pendingAction: pendingAction)
        return VStack(alignment: .leading, spacing: 8) {
            TextField("Add a comment…", text: draft, axis: .vertical)
                .lineLimit(2...4)
                .textFieldStyle(.roundedBorder)
                .disabled(busy)
            FlowLayout(spacing: 8) {
                Button("Send") { _ = scene.addComment(using: model) }
                    .buttonStyle(.monoProminent).disabled(!canSend)
                if actions.canReplyAndResume {
                    Button("Reply & resume") { _ = scene.replyAndResume(using: model) }
                        .buttonStyle(.monoProminent).disabled(!canSend)
                }
                if actions.canRequestChanges {
                    Button("Request changes") { _ = scene.requestChanges(using: model) }
                        .buttonStyle(.monoProminent).disabled(!canSend)
                }
            }
        }
        .padding(.top, 4)
    }

    private func factsSection(_ task: KanbanTask) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(KanbanRules.displayTitle(task.title, fallback: task.id))
                .font(AppFont.ui(.title3, .semibold)).textSelection(.enabled).accessibilityAddTraits(.isHeader)
            factRow("Status", value: KanbanRules.statusLabel(task.status))
            if let assignee = KanbanRules.nonBlank(task.assignee) { factRow("Assignee", value: assignee) }
            if let tenant = KanbanRules.nonBlank(task.tenant) { factRow("Tenant", value: tenant) }
            if task.priority != 0 { factRow("Priority", value: "\(task.priority)") }
            if task.status == "blocked", let kind = KanbanRules.nonBlank(task.blockKind) { factRow("Blocked", value: kind) }
            if task.warningCount > 0 { factRow("Warnings", value: "\(task.warningCount)") }
            if let failure = KanbanRules.nonBlank(task.lastFailureError) {
                Text(failure).font(AppFont.caption).foregroundStyle(AppTheme.danger).padding(.top, 2)
            }
        }
    }

    private func factRow(_ label: String, value: String) -> some View {
        Text("\(label): \(value)").font(AppFont.subheadline).foregroundStyle(.secondary)
    }

    private func sectionBlock<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Divider()
            Text(title).font(AppFont.headline).accessibilityAddTraits(.isHeader)
            content()
        }
    }

    private func linkedSection(_ title: String, tasks: [KanbanLinkedTask]) -> some View {
        sectionBlock(title) {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(tasks) { linked in
                    Button { _ = scene.openLinkedTask(linked.id, using: model) } label: {
                        HStack(spacing: 8) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(KanbanRules.linkedTitle(linked)).font(AppFont.body).foregroundStyle(AppTheme.text).lineLimit(2)
                                if let status = KanbanRules.nonBlank(linked.status) {
                                    Text(KanbanRules.statusLabel(status)).font(AppFont.caption).foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Image(systemName: "chevron.right").font(AppFont.symbol(.caption, .semibold)).foregroundStyle(.secondary)
                        }
                        .padding(.horizontal, 12).padding(.vertical, 8)
                        .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                    }.buttonStyle(.plain)
                }
            }
        }
    }

    private func commentRow(_ comment: KanbanComment) -> some View {
        let header = [KanbanRules.nonBlank(comment.author), KanbanRules.relativeTime(epochSeconds: comment.createdAt, nowMs: nowMs)]
            .compactMap { $0 }.joined(separator: " · ")
        return VStack(alignment: .leading, spacing: 2) {
            if !header.isEmpty { Text(header).font(AppFont.caption).foregroundStyle(.secondary) }
            Text(comment.body).font(AppFont.body).textSelection(.enabled)
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func runRow(_ run: KanbanRun) -> some View {
        let title = [KanbanRules.nonBlank(run.profile), KanbanRules.runOutcomeLabel(run)].compactMap { $0 }.joined(separator: " · ")
        let started = KanbanRules.relativeTime(epochSeconds: run.startedAt, nowMs: nowMs).map { "Started \($0)" }
        let duration: String? = if let elapsed = run.elapsedSeconds { "Took \(KanbanRules.formatDuration(elapsed))" }
            else if let open = KanbanRules.openRunSeconds(run: run, nowMs: nowMs) { "Running for \(KanbanRules.formatDuration(open))" }
            else { nil }
        let meta = [started, duration].compactMap { $0 }.joined(separator: " · ")
        return VStack(alignment: .leading, spacing: 2) {
            Text(title).font(AppFont.ui(.subheadline, .semibold))
            if !meta.isEmpty { Text(meta).font(AppFont.caption).foregroundStyle(.secondary) }
            if let summary = KanbanRules.nonBlank(run.summary) { Text(summary).font(AppFont.subheadline).textSelection(.enabled) }
            if let error = KanbanRules.nonBlank(run.error) { Text(error).font(AppFont.caption).foregroundStyle(AppTheme.danger) }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}
