import Foundation
import HermesCore

/// A value loaded from a gateway on demand, with the states a view shows (spinner, error with
/// Retry, the value).
enum LoadState<Value: Sendable>: Sendable {
    case loading
    case loaded(Value)
    case failed(String)

    var value: Value? {
        if case .loaded(let value) = self { value } else { nil }
    }

    var isLoading: Bool {
        if case .loading = self { true } else { false }
    }

    var error: String? {
        if case .failed(let message) = self { message } else { nil }
    }
}

extension LoadState: Equatable where Value: Equatable {}

/// One profile on one gateway: projects, usage and search are per profile.
struct ProfileScope: Hashable, Sendable {
    let gatewayId: String
    let profile: String

    /// A string key for `.task(id:)`: changes when the gateway or the profile does.
    var id: String { "\(gatewayId)/\(profile)" }
}

/// A session as an action names it: where it lives and what to call it in dialogs.
struct SessionTarget: Equatable, Sendable {
    let ref: SessionRef
    let profile: String
    let title: String
}

/// The two panes of the split workspace. The primary pane shows the selected tab; the secondary
/// one, when open, another tab beside it.
enum WorkspacePane: Sendable {
    case primary
    case secondary
}

/// How the sessions pane groups each profile's sessions.
enum SidebarGrouping: String, Codable, CaseIterable, Sendable {
    case recent
    case project

    var label: String {
        switch self {
        case .recent: "Recent"
        case .project: "By Project"
        }
    }
}

/// What the left column shows: Chats (Sessions), Projects, Telegram (messaging), or Bots.
enum SidebarMode: String, Codable, CaseIterable, Sendable {
    case sessions
    case projects
    case telegram
    case bots

    var label: String {
        switch self {
        case .sessions: "Sessions"
        case .projects: "Projects"
        case .telegram: "Telegram"
        case .bots: "Bots"
        }
    }

    var shortLabel: String {
        switch self {
        case .sessions: "Chats"
        case .projects: "Projects"
        case .telegram: "Telegram"
        case .bots: "Bots"
        }
    }

    var systemImage: String {
        switch self {
        case .sessions: "bubble.left.and.bubble.right"
        case .projects: "folder"
        case .telegram: "paperplane"
        case .bots: "cpu"
        }
    }
}

/// Workspace preferences kept between launches (`UserDefaults`, key `workspace.preferences`).
/// Only layout choices: never credentials, session content or gateway data.
struct WorkspacePreferences: Codable, Equatable, Sendable {
    /// Whether the right rail is shown (the Phase 2 key: it opened Session Details, now the rail).
    var inspectorVisible = false
    var sidebarGrouping: SidebarGrouping = .recent
    /// The rail pane last shown.
    var railPane: RailPane = .details
    /// Sessions or Bots (desktop keeps the pane's tab in its layout tree).
    var sidebarMode: SidebarMode = .sessions
    /// The last selected bot, `gateway::profile` (desktop `selected-roster-bot-v1`, `plugin.tsx:219-239`).
    /// Restoring it only paints the highlight: it never opens a chat or creates a session.
    var selectedBot: String?
    /// Remembered expand/collapse state of sidebar accordions (only non-default entries are stored).
    var sidebarExpanded: [String: Bool] = [:]
    /// Whether the sidebar shows every gateway stacked together instead of scoping to the active one.
    var sidebarShowsAllGateways = false

    static let defaultsKey = "workspace.preferences"

    init(inspectorVisible: Bool = false, sidebarGrouping: SidebarGrouping = .recent, railPane: RailPane = .details,
         sidebarMode: SidebarMode = .sessions, selectedBot: String? = nil, sidebarExpanded: [String: Bool] = [:],
         sidebarShowsAllGateways: Bool = false) {
        self.inspectorVisible = inspectorVisible
        self.sidebarGrouping = sidebarGrouping
        self.railPane = railPane
        self.sidebarMode = sidebarMode
        self.selectedBot = selectedBot
        self.sidebarExpanded = sidebarExpanded
        self.sidebarShowsAllGateways = sidebarShowsAllGateways
    }

    /// Keys a build did not write yet (or an unknown pane) fall back to their defaults, so an
    /// older saved value never resets the others.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        inspectorVisible = (try? c.decodeIfPresent(Bool.self, forKey: .inspectorVisible)) ?? false
        sidebarGrouping = (try? c.decodeIfPresent(SidebarGrouping.self, forKey: .sidebarGrouping)) ?? .recent
        railPane = (try? c.decodeIfPresent(RailPane.self, forKey: .railPane)) ?? .details
        sidebarMode = (try? c.decodeIfPresent(SidebarMode.self, forKey: .sidebarMode)) ?? .sessions
        selectedBot = try? c.decodeIfPresent(String.self, forKey: .selectedBot)
        sidebarExpanded = (try? c.decodeIfPresent([String: Bool].self, forKey: .sidebarExpanded)) ?? [:]
        sidebarShowsAllGateways = (try? c.decodeIfPresent(Bool.self, forKey: .sidebarShowsAllGateways)) ?? false
    }

    static func load(from defaults: UserDefaults) -> WorkspacePreferences {
        guard let data = defaults.data(forKey: defaultsKey),
              let stored = try? JSONDecoder().decode(WorkspacePreferences.self, from: data)
        else { return WorkspacePreferences() }
        return stored
    }

    func save(to defaults: UserDefaults) {
        if let data = try? JSONEncoder().encode(self) {
            defaults.set(data, forKey: Self.defaultsKey)
        }
    }
}

/// An action that changes or destroys something on the gateway, waiting for the user's yes.
struct PendingConfirmation: Identifiable, Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        /// Delete a session for good (`DELETE /api/sessions/{id}`).
        case deleteSession(SessionTarget)
        /// Compress a session's context (`session.mutate compress`), with an optional focus.
        case compress(SessionTarget)
        /// Remove the last user turn and its reply (`/undo`).
        case undo(SessionTarget)
        /// Remove one user turn and everything after it.
        case rewind(SessionTarget, rowId: Int64, preview: String)
        /// Delete a stored project (its sessions stay).
        case deleteProject(ProfileScope, projectId: String, name: String)
        /// Kill one background process of the session (`process.kill`).
        case killProcess(SessionTarget, processId: String, command: String)
        /// Stop every background process of the session and its async delegations (`process.stop`).
        case stopAllProcesses(SessionTarget, running: Int)
        /// Stop one delegated child (`subagent.interrupt`).
        case interruptSubagent(SessionTarget, subagentId: String, goal: String)
        /// Stage / unstage one file (or every change) in the session's repository.
        case gitStage(SessionTarget, repo: String, file: String?)
        case gitUnstage(SessionTarget, repo: String, file: String?)
        /// Discard working-tree changes back to HEAD, untracked files included.
        case gitRevert(SessionTarget, repo: String, file: String?)
        /// Save modified UTF-8 text through `POST /api/fs/write-text`.
        case writeFile(SessionTarget, root: String, path: String, expectedOriginal: String?, content: String)
        /// Commit working tree / index changes (`POST /api/git/review/commit`), optionally pushing.
        case gitCommit(SessionTarget, repo: String, message: String, push: Bool)
        /// Push local commits (`POST /api/git/review/push`).
        case gitPush(SessionTarget, repo: String, branch: String?)
        /// Create a pull request (`POST /api/git/review/create-pr`).
        case gitCreatePr(SessionTarget, repo: String, branch: String?)
        /// Restore a checkpoint (`rollback.restore`): one file, or the whole tree (which also
        /// rewinds the newest turn); `all` also overwrites the user's own edits.
        case rollbackRestore(SessionTarget, hash: String, label: String, file: String?, all: Bool)
        /// Delete a cron job (`DELETE /api/cron/jobs/{id}`); it stops firing.
        case deleteCronJob(ProfileScope, jobId: String, title: String)
        /// Delete a bot's profile for good (`DELETE /api/profiles/{name}`).
        case deleteBot(ProfileScope, title: String)
        /// Remove one of a bot's routines (`cron.manage remove`).
        case deleteRoutine(ProfileScope, jobId: String, title: String)
    }

    let id = UUID()
    let kind: Kind

    /// The dialog's wording and behaviour, from the core (`confirmation_text`, `workspace.rs`).
    private var text: ConfirmationText { confirmationText(kind: coreKind) }

    var heading: String { text.heading }
    var message: String { text.message }
    var confirmLabel: String { text.confirmLabel }
    var isDestructive: Bool { text.isDestructive }
    /// Return confirms only what can't destroy anything.
    var returnConfirms: Bool { text.returnConfirms }
    /// Compress takes an optional focus topic.
    var acceptsFocus: Bool { text.acceptsFocus }

    /// What the wording depends on.
    private var coreKind: ConfirmationKind {
        switch kind {
        case .deleteSession(let t): .deleteSession(title: t.title)
        case .compress(let t): .compress(title: t.title)
        case .undo: .undo
        case .rewind(_, _, let preview): .rewind(preview: preview)
        case .deleteProject(_, _, let name): .deleteProject(name: name)
        case .killProcess(_, _, let command): .killProcess(command: command)
        case .stopAllProcesses(_, let running): .stopAllProcesses(running: UInt32(max(0, running)))
        case .interruptSubagent(_, _, let goal): .interruptSubagent(goal: goal)
        case let .gitStage(_, repo, file): .gitStage(repo: repo, file: file)
        case let .gitUnstage(_, repo, file): .gitUnstage(repo: repo, file: file)
        case let .gitRevert(_, repo, file): .gitRevert(repo: repo, file: file)
        case let .writeFile(_, _, path, _, _): .writeFile(path: path)
        case let .gitCommit(_, repo, message, push): .gitCommit(repo: repo, message: message, push: push)
        case let .gitPush(_, repo, branch): .gitPush(repo: repo, branch: branch)
        case let .gitCreatePr(_, repo, branch): .gitCreatePr(repo: repo, branch: branch)
        case let .rollbackRestore(_, _, label, file, all): .rollbackRestore(label: label, file: file, all: all)
        case .deleteCronJob(_, _, let title): .deleteCronJob(title: title)
        case .deleteBot(let scope, let title): .deleteBot(profile: scope.profile, title: title)
        case .deleteRoutine(_, _, let title): .deleteRoutine(title: title)
        }
    }
}

/// A Telegram forum topic to name in Hermes's settings: where it is, and the name it has now
/// (empty when it shows the "Topic #…" stand-in).
struct TopicTarget: Equatable, Sendable {
    let gatewayId: String
    let profile: String
    let chatId: String
    let threadId: String
    let name: String
}

/// A name to edit in the rename sheet.
enum RenameRequest: Identifiable, Equatable, Sendable {
    case session(SessionTarget)
    case project(ProfileScope, projectId: String, name: String)
    case topic(TopicTarget)

    var id: String {
        switch self {
        case .session(let t): "session-\(t.ref.gatewayId)-\(t.ref.sessionId)"
        case .project(let scope, let id, _): "project-\(scope.gatewayId)-\(scope.profile)-\(id)"
        case .topic(let t): "topic-\(t.gatewayId)-\(t.profile)-\(t.chatId)-\(t.threadId)"
        }
    }

    var current: String {
        switch self {
        case .session(let t): t.title
        case .project(_, _, let name): name
        case .topic(let t): t.name
        }
    }

    var heading: String {
        switch self {
        case .session: "Rename Session"
        case .project: "Rename Project"
        case .topic: "Rename Topic"
        }
    }
}

/// The project sheet: a new project, or another folder for an existing one. Paths are on the
/// gateway host (the app has no view of that filesystem yet), so they are typed.
enum ProjectEditorRequest: Identifiable, Equatable, Sendable {
    case create(ProfileScope)
    case addFolder(ProfileScope, projectId: String, name: String)

    var id: String {
        switch self {
        case .create(let s): "create-\(s.gatewayId)-\(s.profile)"
        case .addFolder(let s, let id, _): "folder-\(s.gatewayId)-\(s.profile)-\(id)"
        }
    }

    var scope: ProfileScope {
        switch self {
        case .create(let s), .addFolder(let s, _, _): s
        }
    }
}

/// The folders sheet of one stored project: its folders, the primary one, Remove / Make Primary.
struct ProjectFoldersRequest: Identifiable, Equatable, Sendable {
    let scope: ProfileScope
    let projectId: String
    let name: String

    var id: String { "folders-\(scope.gatewayId)-\(scope.profile)-\(projectId)" }
}

/// The sheet that offers detected git repos as projects.
struct RepoReviewRequest: Identifiable, Equatable, Sendable {
    let scope: ProfileScope

    var id: String { "repos-\(scope.gatewayId)-\(scope.profile)" }
}

/// One project of one profile: the key of its own chats (`HermesAppModel.projectPages`).
struct ProjectRef: Hashable, Sendable {
    let scope: ProfileScope
    let projectId: String
}

/// One profile's sessions grouped under its projects (the sessions pane's "By Project" view).
extension ProjectGroup: Identifiable {
    /// Group `sessions` (newest first, as listed) by `tree`: each project in the tree's order, then
    /// the sessions no project holds. Empty projects are kept (a fresh project shows up at once).
    static func group(_ sessions: [SessionSummary], by tree: ProjectTree) -> [ProjectGroup] {
        groupSessionsByProject(sessions: sessions, tree: tree)
    }

    /// As above, except that a project whose own chats were read (`pages`, by project id) lists
    /// those, with the live state of the same chat in `sessions` (`groupProjectSessions`): the
    /// sidebar's rows hold only some of a project's chats. Pinned chats stay in their project.
    static func group(_ sessions: [SessionSummary], by tree: ProjectTree, pages: [String: ProjectSessionsPage]) -> [ProjectGroup] {
        groupProjectSessions(sessions: sessions, tree: tree, pages: pages, includePinned: true)
    }

    /// The count a project's row shows: the tree's, as its list may hold only the newest page.
    var chatCount: Int {
        guard let project, !project.isNoProject else { return sessions.count }
        return Int(project.sessionCount)
    }
}

extension SessionSearchHit {
    /// Newest activity first; hits without any time sort last.
    var sortTime: UInt64 { lastActive ?? startedAt ?? 0 }
}
