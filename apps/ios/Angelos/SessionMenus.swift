import HermesCore
import SwiftUI

// MARK: - Session actions

/// A session's actions, grouped as desktop groups them (identity, work, danger). Ported from the
/// Mac's `SessionActionItems`: a list row's long press, a search hit's, and a chat's own menu.
/// Delete, Compress and Undo only ask here; the confirmation does the work.
struct SessionMenuItems: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    @Environment(\.modalWindowId) private var window
    let target: SessionTarget
    var archived = false

    var body: some View {
        let connected = model.isConnected(target.ref.gatewayId)
        let busy = model.busySessions.contains(target.ref)
        // Pins, unread marks and export are REST writes: off on a gateway whose credential reads
        // no REST (a ticket).
        let rest = model.hasRestAccess(target.ref.gatewayId)
        let sheets = model.opensSheetsNow
        let pinned = model.isPinned(target.ref)
        let unread = model.isMarkedUnread(target.ref)
        Group {
            Section {
                Button("Rename…", systemImage: "pencil") { model.requestRename(target) }
                    .disabled(!sheets)
                Button(pinned ? "Unpin" : "Pin", systemImage: pinned ? "pin.slash" : "pin") {
                    Task { await model.setPinned(target, !pinned) }
                }
                .disabled(!rest)
                Button(unread ? "Mark as Read" : "Mark as Unread", systemImage: unread ? "envelope.open" : "envelope.badge") {
                    Task { await model.setUnreadMark(target, !unread) }
                }
                // Clearing this app's own dot needs no REST.
                .disabled(!rest && !(unread && model.sidebarRow(for: target.ref)?.unread != true))
            }
            Section {
                Button("Branch", systemImage: "arrow.triangle.branch", action: branch)
                Button("Compress Context…", systemImage: "rectangle.compress.vertical") {
                    model.requestConfirmation(.compress(target))
                }
                .disabled(!sheets)
                Button("Undo Last Turn…", systemImage: "arrow.uturn.backward") { model.requestConfirmation(.undo(target)) }
                    .disabled(!sheets)
                Button("Move to project…", systemImage: "folder") {
                    model.enqueuePerWindowModal(.moveProject(target), inWindow: window)
                }.disabled(!sheets)
                Button("Export…", systemImage: "square.and.arrow.up") { Task { await model.exportSession(target) } }
                    .disabled(!rest || model.presentedSecureInput != nil)
                Button("Copy Session ID", systemImage: "number") { UIPasteboard.general.string = target.ref.sessionId }
            }
            Section {
                if archived {
                    Button("Restore from Archive", systemImage: "tray.and.arrow.up") { Task { await model.setArchived(target, false) } }
                } else {
                    Button("Archive", systemImage: "archivebox") { Task { await model.setArchived(target, true) } }
                }
                Button("Delete…", systemImage: "trash", role: .destructive) { model.requestConfirmation(.deleteSession(target)) }
                    .disabled(!sheets)
            }
        }
        .disabled(!connected || busy)
    }

    /// The branch opens as a new chat on this stack.
    private func branch() {
        let before = model.selectedTabId
        Task {
            await model.branch(target)
            if let branch = model.selectedTabId, branch != before, model.tab(branch)?.ref != target.ref {
                showChat?(branch)
            }
        }
    }
}

struct MoveProjectSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    @State private var query = ""
    let target: SessionTarget

    var body: some View {
        let scope = ProfileScope(gatewayId: target.ref.gatewayId, profile: target.profile)
        NavigationStack {
            List {
                Text(target.title).foregroundStyle(AppTheme.muted)
                switch model.projectTrees[scope] {
                case .none, .loading:
                    ProgressView("Loading projects…")
                case .failed:
                    Button("Load Projects") { Task { await model.refreshProjects(gatewayId: scope.gatewayId) } }
                case .loaded(let tree):
                    let choices = moveProjectChoices(projects: tree.projects, sessionIds: model.projectSessionIds(target.ref), query: query)
                    ForEach(choices, id: \.project.id) { choice in
                        let project = choice.project
                        Button {
                            model.dismissActiveModal(window: window)
                            if !choice.current { Task { await model.move(target, to: project) } }
                        } label: {
                            HStack {
                                Image(systemName: project.isNoProject ? "xmark" : "folder")
                                VStack(alignment: .leading) {
                                    Text(project.label)
                                    if !project.isNoProject, let path = project.path {
                                        Text(path).font(AppFont.mono(.caption)).foregroundStyle(AppTheme.muted)
                                    }
                                }
                                Spacer()
                                if choice.current { Image(systemName: "checkmark").accessibilityLabel("Current project") }
                            }
                        }
                        .listRowBackground(choice.current ? AppTheme.surfaceAlt : AppTheme.surface)
                    }
                    Button("New Project…", systemImage: "folder.badge.plus") {
                        model.enqueuePerWindowModal(.projectEditor(.create(scope)), inWindow: window, promoteIfIdle: false)
                        model.dismissActiveModal(window: window)
                    }
                }
            }
            .navigationTitle("Move to project")
            .navigationBarTitleDisplayMode(.inline)
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search projects")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.dismissActiveModal(window: window) }
                }
            }
            .task {
                if model.projectTrees[scope] == nil { await model.refreshProjects(gatewayId: scope.gatewayId) }
            }
        }
    }
}

/// A stored project's actions (auto and "no project" groups have no record to change). Ported
/// from the Mac's `ProjectActionItems`.
struct ProjectMenuItems: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    @Environment(\.showChat) private var showChat
    let project: ProjectNode
    let scope: ProfileScope

    var body: some View {
        let active = model.activeProjectId(scope) == project.id
        let sheets = model.opensSheetsNow
        Section {
            Button("New Chat in Project", systemImage: "square.and.pencil") {
                if let tabId = model.startChat(in: project, scope: scope) { showChat?(tabId) }
            }
            .disabled(project.path == nil || !model.isConnected(scope.gatewayId))
            if !project.isNoProject {
                if active {
                    Button("Clear Active Project", systemImage: "star.slash") {
                        Task { await model.setActiveProject(scope, projectId: nil) }
                    }
                } else if !project.isAuto {
                    Button("Set as Active Project", systemImage: "star") {
                        Task { await model.setActiveProject(scope, projectId: project.id) }
                    }
                }
            }
        }
        if !project.isAuto && !project.isNoProject {
            Section {
                Button("Rename…", systemImage: "pencil") {
                    model.requestRenameProject(scope, projectId: project.id, name: project.label)
                }
                .disabled(!sheets)
                Button("Add Folder…", systemImage: "folder.badge.plus") {
                    model.requestProjectEditor(.addFolder(scope, projectId: project.id, name: project.label), inWindow: window)
                }
                .disabled(!sheets)
                Button("Folders…", systemImage: "folder") {
                    model.requestProjectFolders(ProjectFoldersRequest(scope: scope, projectId: project.id, name: project.label), inWindow: window)
                }
                .disabled(!sheets)
            }
            Section {
                Button("Archive Project", systemImage: "archivebox") {
                    Task { await model.setProjectArchived(scope, projectId: project.id, name: project.label, archived: true) }
                }
                Button("Delete Project…", systemImage: "trash", role: .destructive) {
                    model.requestConfirmation(.deleteProject(scope, projectId: project.id, name: project.label))
                }
                .disabled(!sheets)
            }
        }
    }
}

// MARK: - Rows

/// A stored session in a list: tap opens it, a long press shows its actions, a swipe pins, marks
/// or archives it. `title` replaces the session's own (a cron run named by when it ran); `detail`
/// goes before the time (a profile, a platform).
struct SessionListRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    let gatewayId: String
    let profile: String
    let session: SessionSummary
    var detail: String?
    var title: String?
    var showsPin = false

    var body: some View {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: session.sessionId)
        let target = model.target(ref, profile: profile, title: session.title)
        // A chat only its project lists (not in the sidebar's rows) shows its own row's marks.
        let listed = model.sidebarRow(for: ref)
        Button {
            if let tabId = model.openChat(ref, profile: profile, title: session.title) { showChat?(tabId) }
        } label: {
            let running = model.sessionMarks[ref]?.isRunning ?? session.running
            let waiting = model.sessionMarks[ref]?.pendingRequests ?? 0
            let status = BotRowStatus(working: running && waiting == 0, needsYou: waiting > 0,
                                      error: model.sessionMarks[ref]?.endsInError == true)
            let mark = chatRowMark(profile: profile, source: session.source, status: status, inProfileFold: false)
            Group {
                SessionRowLabel(
                    title: title ?? model.title(for: ref, fallback: session.title ?? session.preview),
                    detail: detail,
                    preview: title == nil ? session.preview : nil,
                    updatedAt: session.updatedAt,
                    running: running,
                    waiting: waiting,
                    unread: model.isMarkedUnread(ref) || (listed == nil && session.unread),
                    pinned: showsPin && (listed?.pinned ?? session.pinned),
                    busy: model.busySessions.contains(ref),
                    ended: session.ended,
                    mark: mark,
                    owner: mark == .face ? (model.botForChat(ref) ?? model.chatOwner(gatewayId: gatewayId, profile: profile)) : nil,
                    status: status
                )
            }
        }
        .foregroundStyle(.primary)
        .contextMenu { SessionMenuItems(target: target) }
        .sessionSwipeActions(target)
    }
}

extension View {
    /// Leading swipe: pin and read state. Trailing: archive and delete (which asks first). A
    /// destructive role would take the row away before the question is answered, so Delete is
    /// only tinted red.
    func sessionSwipeActions(_ target: SessionTarget) -> some View {
        modifier(SessionSwipeActions(target: target))
    }
}

private struct SessionSwipeActions: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let target: SessionTarget

    func body(content: Content) -> some View {
        let usable = model.isConnected(target.ref.gatewayId) && !model.busySessions.contains(target.ref)
        let rest = model.hasRestAccess(target.ref.gatewayId)
        let pinned = model.isPinned(target.ref)
        let unread = model.isMarkedUnread(target.ref)
        content
            .swipeActions(edge: .leading) {
                if usable, rest {
                    Button(pinned ? "Unpin" : "Pin", systemImage: pinned ? "pin.slash" : "pin") {
                        Task { await model.setPinned(target, !pinned) }
                    }
                    .tint(.orange)
                    Button(unread ? "Read" : "Unread", systemImage: unread ? "envelope.open" : "envelope.badge") {
                        Task { await model.setUnreadMark(target, !unread) }
                    }
                    .tint(.blue)
                }
            }
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                if usable {
                    Button("Delete", systemImage: "trash") { model.requestConfirmation(.deleteSession(target)) }
                        .tint(.red)
                    Button("Archive", systemImage: "archivebox") { Task { await model.setArchived(target, true) } }
                        .tint(.indigo)
                }
            }
    }
}

/// How a chat shows in a list: an unread dot, its title and when it last moved, the start of its
/// last message, and whether a turn runs or waits on the owner. As in Messages and Mail, the dot
/// sits in the row's leading margin and the pin beside the time, so every title starts in line;
/// the busy ring sits trailing, by the time (§7.5). Marks change in place; nothing moves the row.
struct SessionRowLabel: View {
    let title: String
    var detail: String?
    var preview: String?
    let updatedAt: UInt64?
    let running: Bool
    let waiting: Int
    let unread: Bool
    var pinned = false
    var busy = false
    var ended = false
    let mark: ChatRowMark
    let owner: RosterBot?
    let status: BotRowStatus

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Group {
                    switch mark {
                    case .face:
                        if let owner { BotAvatar(bot: owner, size: 16, status: status) }
                    case .calendar, .mail:
                        Image(systemName: mark == .calendar ? "calendar" : "envelope")
                            .font(AppFont.symbol(size: 16)).foregroundStyle(AppTheme.muted)
                    case .plain: EmptyView()
                    }
                }
                .alignmentGuide(.firstTextBaseline) { d in d.height / 2 + 6 }
                Text(title)
                    .font(AppFont.ui(.body, unread || waiting > 0 ? .semibold : .regular))
                    .lineLimit(1)
                if ended {
                    Text("Closed")
                        .font(AppFont.ui(.caption2, .semibold))
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(AppTheme.surfaceAlt, in: Capsule())
                        .foregroundStyle(AppTheme.muted)
                }
                Spacer(minLength: 0)
                if pinned {
                    Image(systemName: "pin.fill")
                        .font(AppFont.symbol(.caption2))
                        .foregroundStyle(.orange)
                        .accessibilityLabel("Pinned")
                }
                Text(when)
                    .font(AppFont.caption)
                    .foregroundStyle(AppTheme.muted)
                    .lineLimit(1)
                    .fixedSize()
                ring
            }
            // Saving alone shows only the ring by the time: no empty second line.
            if preview?.isEmpty == false || (waiting > 0 && !busy) || running {
                HStack(alignment: .center, spacing: 8) {
                    Text(running ? "Working…" : preview ?? "")
                        .font(AppFont.subheadline)
                        .foregroundStyle(AppTheme.muted)
                        .lineLimit(2)
                    Spacer(minLength: 0)
                    waitingChip
                }
            }
        }
        .overlay(alignment: .topLeading) {
            if unread {
                Circle()
                    .fill(AppTheme.text)
                    .frame(width: 8, height: 8)
                    .offset(x: -14, y: 7)
                    .accessibilityHidden(true)
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityValue([unread ? "New activity" : nil, ended ? "Closed" : nil].compactMap { $0 }.joined(separator: ", "))
    }

    private var when: String {
        let time = updatedAt.map { RelativeTime.string(for: Date(timeIntervalSince1970: TimeInterval($0))) }
        return [detail, time].compactMap { $0 }.joined(separator: " · ")
    }

    /// Saving: the busy ring, trailing by the time (centred on the time's
    /// small letters, not standing on its baseline).
    private var ring: some View {
        Group {
            if busy {
                BusyRing(size: 14, label: "Saving")
            }
        }
        .alignmentGuide(.firstTextBaseline) { d in d.height / 2 + 4 }
    }

    /// Requests waiting on the owner (§7.8): SURFACE_ALT with TEXT, not a warning colour.
    @ViewBuilder
    private var waitingChip: some View {
        if !busy, waiting > 0 {
            Text("\(waiting)")
                .font(AppFont.ui(.caption2, .bold).monospacedDigit())
                .padding(.horizontal, 6)
                .padding(.vertical, 1)
                .frame(minWidth: 18)
                .background(AppTheme.surfaceAlt, in: Capsule())
                .foregroundStyle(AppTheme.text)
                .accessibilityLabel("\(waiting) waiting for you")
        }
    }
}

/// A list's error with a Retry button.
struct RetryRow: View {
    let message: String
    var actionTitle = "Retry"
    let retry: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label {
                Text(message).font(AppFont.footnote).foregroundStyle(AppTheme.muted).lineLimit(4)
            } icon: {
                Image(systemName: "exclamationmark.triangle").foregroundStyle(AppTheme.warning)
            }
            Button(actionTitle, action: retry)
                .font(AppFont.ui(.footnote, .semibold))
        }
    }
}

/// A heading row that folds what is under it away, kept across launches (the Mac sidebar's
/// fold state, `isSidebarExpanded`).
struct FoldingHeader: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let title: String
    let systemImage: String
    let count: Int
    let key: String
    var defaultExpanded = true

    var body: some View {
        let expanded = model.isSidebarExpanded(key, default: defaultExpanded)
        Button {
            withAnimation(reduceMotion ? nil : Motion.spring) { model.setSidebarExpanded(key, !expanded, default: defaultExpanded) }
        } label: {
            HStack(spacing: 8) {
                Label(title, systemImage: systemImage)
                    .lineLimit(1)
                Spacer()
                Text("\(count)")
                    .font(AppFont.footnote.monospacedDigit())
                    .foregroundStyle(AppTheme.muted)
                Image(systemName: "chevron.right")
                    .font(AppFont.symbol(.footnote, .semibold))
                    .foregroundStyle(AppTheme.faint)
                    .rotationEffect(.degrees(expanded ? 90 : 0))
            }
            .contentShape(Rectangle())
        }
        .foregroundStyle(.primary)
        .accessibilityValue(expanded ? "Expanded" : "Collapsed")
    }
}
