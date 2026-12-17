import HermesCore
import SwiftUI

/// The Projects tab: the chosen gateway's projects (every gateway's with All Gateways, see
/// `GatewaySwitch`) for its selected profile (`projects.tree`), with the chats no project holds
/// last. A project opens its chats; its menu starts a chat in it, makes it the active project,
/// renames it, edits its folders, archives or deletes it. Below: the git repos the gateway found
/// that no project holds yet, and the archived projects. Ported from the Mac sidebar's Projects
/// mode.
struct ProjectsView: View {
    var body: some View {
        ChatStack(id: "projects") { ProjectsList() }
    }
}

private struct ProjectsList: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window

    var body: some View {
        content
            .navigationTitle("Projects")
            .gatewaySwitch(profiles: true)
            .toolbar {
                ToolbarItem(placement: .primaryAction) { newProjectButton }
            }
    }

    @ViewBuilder
    private var content: some View {
        if model.gateways.isEmpty {
            ContentUnavailableView("No Gateways", systemImage: "server.rack",
                                   description: Text("Add a gateway in Settings to see its projects."))
        } else {
            let listed = model.listedGateways
            List {
                ForEach(listed) { gateway in
                    Section {
                        GatewayProjectRows(gateway: gateway)
                    } header: {
                        // One gateway: its switch and profile filter sit in the top bar instead.
                        if listed.count > 1 {
                            GatewaySectionHeader(gateway: gateway)
                                .font(AppFont.footnote)
                        }
                    }
                }
                .monoListRows()
            }
            .monoListBackground()
            .refreshable {
                for gateway in listed where model.isConnected(gateway.id) {
                    await model.refreshSidebar(gatewayId: gateway.id, userInitiated: true)
                    await model.refreshProjects(gatewayId: gateway.id)
                }
            }
            .onAppear { model.projectsViewsShown += 1 }
            .onDisappear { model.projectsViewsShown -= 1 }
        }
    }

    @ViewBuilder
    private var newProjectButton: some View {
        let connected = model.listedGateways.filter { model.isConnected($0.id) }
        if connected.count > 1 {
            Menu {
                ForEach(connected) { gateway in
                    Button(gateway.name) { create(gateway.id) }
                }
            } label: {
                Label("New Project", systemImage: "folder.badge.plus")
            }
            .disabled(!model.opensSheetsNow)
        } else {
            Button("New Project", systemImage: "folder.badge.plus") {
                if let gateway = connected.first { create(gateway.id) }
            }
            .disabled(connected.isEmpty || !model.opensSheetsNow)
        }
    }

    private func create(_ gatewayId: String) {
        model.requestProjectEditor(.create(ProfileScope(gatewayId: gatewayId, profile: model.selectedProfile(for: gatewayId))), inWindow: window)
    }
}

private struct GatewayProjectRows: View {
    @Environment(HermesAppModel.self) private var model
    let gateway: GatewayConfig

    var body: some View {
        let scope = ProfileScope(gatewayId: gateway.id, profile: model.selectedProfile(for: gateway.id))
        if model.isConnected(gateway.id) {
            switch model.projectTrees[scope] {
            case .none, .loading:
                Label { Text("Loading projects…") } icon: { ProgressView() }
                    .foregroundStyle(.secondary)
                    .task(id: scope) {
                        if model.projectTrees[scope] == nil { await model.refreshProjects(gatewayId: scope.gatewayId) }
                    }
            case .failed(let message):
                RetryRow(message: message) { Task { await model.refreshProjects(gatewayId: scope.gatewayId) } }
            case .loaded:
                let groups = model.projectGroups(scope, sessions: model.projectSessions(scope)) ?? []
                ForEach(groups) { group in
                    NavigationLink(value: ChatRoute.project(scope, groupId: group.id)) {
                        ProjectRowLabel(group: group, active: group.project.map { model.activeProjectId(scope) == $0.id } ?? false)
                    }
                    .contextMenu {
                        if let project = group.project { ProjectMenuItems(project: project, scope: scope) }
                    }
                }
                RepoSuggestionsRow(scope: scope)
                ArchivedProjectsRows(scope: scope)
            }
        } else {
            GatewayStateRow(gateway: gateway, emptyText: "", isEmpty: false)
        }
    }
}

private struct ProjectRowLabel: View {
    let group: ProjectGroup
    let active: Bool

    var body: some View {
        let stored = group.project?.isNoProject == false
        HStack(spacing: 12) {
            Image(systemName: stored ? "folder.fill" : "tray")
                .foregroundStyle(group.project?.color.flatMap { Color(hexString: $0) } ?? (active ? AppTheme.accent : (stored ? AppTheme.accent : AppTheme.muted)))
                .frame(width: 24)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(group.title)
                        .font(AppFont.ui(.body, .medium))
                        .foregroundStyle(AppTheme.text)
                        .lineLimit(1)
                    if active {
                        Text("Active")
                            .font(AppFont.ui(.caption2, .semibold))
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(AppTheme.accentSoft, in: Capsule())
                            .foregroundStyle(AppTheme.accent)
                    }
                }
                if let path = group.project?.path, !path.isEmpty {
                    Text(path)
                        .font(AppFont.code)
                        .foregroundStyle(AppTheme.muted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: 4)
            Text("\(group.chatCount)")
                .font(AppFont.footnote.monospacedDigit())
                .foregroundStyle(AppTheme.faint)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(AppTheme.surfaceAlt, in: Capsule())
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}

/// Opens the review of git repos the gateway found that no project holds yet; with none waiting,
/// scans again.
private struct RepoSuggestionsRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    let scope: ProfileScope

    var body: some View {
        let count = model.repoSuggestions[scope]?.count ?? 0
        Button {
            Task { await model.requestRepoReview(scope, rescan: count == 0, inWindow: window) }
        } label: {
            Label(count == 0 ? "Find Git Repos…" : count == 1 ? "1 Git Repo Found" : "\(count) Git Repos Found",
                  systemImage: "sparkle.magnifyingglass")
        }
        .disabled(!model.opensSheetsNow)
    }
}

/// Archived projects (out of the tree, still stored): each can be restored.
private struct ArchivedProjectsRows: View {
    @Environment(HermesAppModel.self) private var model
    let scope: ProfileScope

    var body: some View {
        let archived = model.archivedProjects(scope)
        if !archived.isEmpty {
            let key = "archived-projects:\(scope.gatewayId):\(scope.profile)"
            FoldingHeader(title: "Archived Projects", systemImage: "archivebox", count: archived.count, key: key, defaultExpanded: false)
            if model.isSidebarExpanded(key, default: false) {
                ForEach(archived) { project in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(project.name).lineLimit(1)
                            if let path = project.primaryPath {
                                Text(path).font(AppFont.mono(.caption)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                            }
                        }
                        Spacer()
                        Button("Restore") {
                            Task { await model.setProjectArchived(scope, projectId: project.id, name: project.name, archived: false) }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .accessibilityLabel("Restore the project \(project.name)")
                    }
                    .padding(.leading, 28)
                }
            }
        }
    }
}

/// One project's chats, newest first, with the project's actions in the top bar. The group of
/// chats in no project has no actions. A project lists its own chats (`projectSessions`), not only
/// the ones the sidebar's rows hold, a page at a time.
struct ProjectDetailView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    @Environment(\.dismiss) private var dismiss
    let scope: ProfileScope
    let groupId: String

    private var group: ProjectGroup? {
        model.projectGroups(scope, sessions: model.projectSessions(scope))?.first { $0.id == groupId }
    }

    /// The project whose own chats this view reads; none for the chats in no project.
    private var projectRef: ProjectRef? {
        guard let project = group?.project, !project.isNoProject else { return nil }
        return ProjectRef(scope: scope, projectId: project.id)
    }

    var body: some View {
        Group {
            if let group {
                list(group)
            } else {
                ContentUnavailableView("Project Gone", systemImage: "folder.badge.questionmark",
                                       description: Text("The gateway no longer lists this project."))
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: group == nil) { _, gone in
            if gone { dismiss() }
        }
        .task(id: projectRef) {
            if let projectRef { await model.showProject(projectRef) }
        }
        .onAppear { model.projectsViewsShown += 1 }
        .onDisappear {
            model.projectsViewsShown -= 1
            if let projectRef { model.hideProject(projectRef) }
        }
    }

    private func list(_ group: ProjectGroup) -> some View {
        List {
            Group {
                if let path = group.project?.path, !path.isEmpty {
                    Section {
                        LabeledContent("Folder") {
                            Text(path).font(AppFont.mono(.callout)).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
                        }
                    }
                }
                Section {
                    if group.sessions.isEmpty {
                        Text("No chats yet.").foregroundStyle(.secondary)
                    }
                    ForEach(group.sessions, id: \.sessionId) { session in
                        SessionListRow(gatewayId: scope.gatewayId, profile: scope.profile, session: session, showsPin: true)
                    }
                    if group.hasMore, let projectRef {
                        Button("Load Older Chats") {
                            Task { await model.loadOlderProjectSessions(projectRef) }
                        }
                        .disabled(!model.isConnected(scope.gatewayId))
                    }
                }
            }
            .monoListRows()
        }
        .monoListBackground()
        .navigationTitle(group.title)
        .refreshable {
            await model.refreshSidebar(gatewayId: scope.gatewayId, userInitiated: true)
            await model.refreshProjects(gatewayId: scope.gatewayId)
        }
        .toolbar {
            if let project = group.project {
                ToolbarItemGroup(placement: .primaryAction) {
                    Menu {
                        ProjectMenuItems(project: project, scope: scope)
                    } label: {
                        Label("Project Actions", systemImage: "ellipsis")
                    }
                    if project.path != nil {
                        Button("New Chat in Project", systemImage: "square.and.pencil") {
                            if let tabId = model.startChat(in: project, scope: scope) { showChat?(tabId) }
                        }
                        .disabled(!model.isConnected(scope.gatewayId))
                    }
                }
            }
        }
    }
}

// MARK: - Sheets

/// A new project, or another folder for one. Folders are paths on the gateway host; the app
/// cannot browse that disk, so they are typed. Ported from the Mac's `ProjectEditorSheet`.
struct ProjectEditorSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    let request: ProjectEditorRequest
    @State private var name = ""
    @State private var path = ""
    @State private var makeActive = true
    @State private var primary = false
    @State private var saving = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    if case .create = request {
                        TextField("Name", text: $name)
                    }
                    TextField("Folder on the gateway host", text: $path, prompt: Text("/home/me/code/app"))
                        .font(AppFont.mono(.body))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } footer: {
                    Text("On \(model.gateway(request.scope.gatewayId)?.name ?? request.scope.gatewayId) · profile \(request.scope.profile)")
                        .font(AppFont.footnote)
                }
                Section {
                    if case .create = request {
                        Toggle("Make It the Active Project", isOn: $makeActive)
                    } else {
                        Toggle("Make It the Primary Folder", isOn: $primary)
                    }
                }
            }
            .disabled(saving)
            .navigationTitle(heading)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.dismissProjectEditor(request, inWindow: window) }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if saving {
                        ProgressView()
                    } else {
                        Button(saveLabel, action: save).disabled(!valid)
                    }
                }
            }
        }
        .interactiveDismissDisabled(saving)
    }

    private var heading: String {
        switch request {
        case .create: "New Project"
        case .addFolder(_, _, let name): "Add a Folder to “\(name)”"
        }
    }

    private var saveLabel: String {
        if case .create = request { "Create" } else { "Add" }
    }

    private var valid: Bool {
        switch request {
        case .create: !name.trimmingCharacters(in: .whitespaces).isEmpty
        case .addFolder: !path.trimmingCharacters(in: .whitespaces).isEmpty
        }
    }

    private func save() {
        saving = true
        let path = self.path.trimmingCharacters(in: .whitespaces)
        Task {
            let done: Bool
            switch request {
            case .create(let scope):
                done = await model.createProject(scope, name: name.trimmingCharacters(in: .whitespaces), folder: path, makeActive: makeActive)
            case let .addFolder(scope, id, _):
                done = await model.addProjectFolder(scope, projectId: id, path: path, primary: primary)
            }
            if done { model.dismissProjectEditor(request, inWindow: window) }
            saving = false
        }
    }
}

/// A stored project's folders: which one is primary, Make Primary, Remove (nothing on disk
/// changes) and Add. Ported from the Mac's `ProjectFoldersSheet`.
struct ProjectFoldersSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    let request: ProjectFoldersRequest
    @State private var working = false

    var body: some View {
        NavigationStack {
            List {
                Section {
                    content
                } footer: {
                    Text("Paths on \(model.gateway(request.scope.gatewayId)?.name ?? request.scope.gatewayId) · profile \(request.scope.profile). Removing a folder only takes it out of the project; nothing on disk changes.")
                        .font(AppFont.footnote)
                }
            }
            .disabled(working)
            .navigationTitle("Folders of “\(request.name)”")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { model.dismissProjectFolders(request, inWindow: window) }
                }
                ToolbarItem(placement: .topBarLeading) {
                    Button("Add Folder", systemImage: "plus") {
                        model.switchProjectFoldersToEditor(.addFolder(request.scope, projectId: request.projectId, name: request.name), inWindow: window)
                    }
                }
            }
            .task { await model.refreshStoredProjects(request.scope) }
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.storedProjects[request.scope] {
        case .none, .loading:
            Label { Text("Reading the project…") } icon: { ProgressView() }
                .foregroundStyle(.secondary)
        case .failed(let message):
            RetryRow(message: message) { Task { await model.refreshStoredProjects(request.scope) } }
        case .loaded:
            if let project = model.storedProject(request.scope, id: request.projectId) {
                if project.folders.isEmpty {
                    Text("No folders yet. Add one to start chats in it.").foregroundStyle(.secondary)
                }
                ForEach(project.folders, id: \.self) { path in
                    folderRow(path, isPrimary: path == project.primaryPath)
                }
            } else {
                Text("This project is no longer on the gateway.").foregroundStyle(.secondary)
            }
        }
    }

    private func folderRow(_ path: String, isPrimary: Bool) -> some View {
        HStack(spacing: 10) {
            Image(systemName: isPrimary ? "folder.fill" : "folder")
                .foregroundStyle(AppTheme.accent)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(path).font(AppFont.mono(.callout)).lineLimit(2).truncationMode(.middle)
                if isPrimary { Text("Primary").font(AppFont.caption).foregroundStyle(.secondary) }
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            Button("Remove", systemImage: "folder.badge.minus") {
                run { await model.removeProjectFolder(request.scope, projectId: request.projectId, path: path) }
            }
            .tint(.red)
            if !isPrimary {
                Button("Primary", systemImage: "star") {
                    run { await model.setPrimaryProjectFolder(request.scope, projectId: request.projectId, path: path) }
                }
                .tint(.blue)
            }
        }
        .contextMenu {
            if !isPrimary {
                Button("Make Primary", systemImage: "star") {
                    run { await model.setPrimaryProjectFolder(request.scope, projectId: request.projectId, path: path) }
                }
            }
            Button("Copy Path", systemImage: "doc.on.doc") { UIPasteboard.general.string = path }
            Button("Remove from Project", systemImage: "folder.badge.minus", role: .destructive) {
                run { await model.removeProjectFolder(request.scope, projectId: request.projectId, path: path) }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(isPrimary ? "\(path), primary folder" : path)
    }

    private func run(_ work: @escaping () async -> Void) {
        working = true
        Task {
            await work()
            working = false
        }
    }
}

/// Git repos the gateway found that no project holds: tick the ones to add as projects; the
/// others are not offered again. Ported from the Mac's `RepoReviewSheet`.
struct RepoReviewSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window
    let request: RepoReviewRequest
    @State private var picked: Set<String> = []
    @State private var seeded = false
    @State private var working = false

    private var repos: [DiscoveredRepo] { model.repoSuggestions[request.scope] ?? [] }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    if repos.isEmpty {
                        Text("No new repos. Everything the gateway found is already a project or was turned down.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(repos, id: \.root) { repo in
                        Toggle(isOn: Binding(get: { picked.contains(repo.root) }, set: { on in
                            if on { picked.insert(repo.root) } else { picked.remove(repo.root) }
                        })) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(repo.label.isEmpty ? repo.root : repo.label)
                                Text(repo.root).font(AppFont.mono(.caption)).foregroundStyle(.secondary)
                                    .lineLimit(1).truncationMode(.middle)
                                if repo.sessions > 0 {
                                    Text(repo.sessions == 1 ? "1 chat" : "\(repo.sessions) chats")
                                        .font(AppFont.caption).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                } footer: {
                    Text("On \(model.gateway(request.scope.gatewayId)?.name ?? request.scope.gatewayId) · profile \(request.scope.profile). Adding one makes a project you can rename, archive or delete. Repos you leave unticked are not offered again.")
                        .font(AppFont.footnote)
                }
                Section {
                    Button("Scan Again", systemImage: "arrow.clockwise") { run { await model.scanRepos(request.scope) } }
                }
            }
            .disabled(working)
            .navigationTitle("Git Repos Found")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { model.dismissRepoReview(request, inWindow: window) }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if working {
                        ProgressView()
                    } else {
                        Button(picked.isEmpty ? "Add" : "Add \(picked.count)") {
                            run {
                                let chosen = repos.filter { picked.contains($0.root) }
                                let skipped = repos.filter { !picked.contains($0.root) }
                                await model.addRepoProjects(request.scope, chosen: chosen, skipped: skipped)
                                model.dismissRepoReview(request, inWindow: window)
                            }
                        }
                        .disabled(picked.isEmpty)
                    }
                }
            }
        }
        .onAppear {
            guard !seeded else { return }
            seeded = true
            picked = Set(repos.map(\.root))
        }
    }

    private func run(_ work: @escaping () async -> Void) {
        working = true
        Task {
            await work()
            working = false
        }
    }
}
