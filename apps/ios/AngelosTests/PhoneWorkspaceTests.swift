import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The phone's workspace screen and the strips over a chat (`HermesAppModel+PhoneWorkspace.swift`,
/// `PhoneWorkspace.swift`): the panes read for a chat no tab is selected for, the pane kept, the
/// file tree's rows, a reference into the covered chat, the processes polled while they show and
/// their output as plain lines, a diff that does not blink when read again, the diff page's rows,
/// the other chats at work, and how a stack shows a screen it holds.
@MainActor
final class PhoneWorkspaceTests: XCTestCase {
    private var configDir: URL!
    private var suite: String!
    private var defaults: UserDefaults!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-phone-workspace-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    // MARK: The workspace's panes

    func testTheWorkspaceReadsItsChatsPanesWithNoChatSelected() async throws {
        try await connect()
        fake.folders["g1"] = ["/srv/app": [FakeGatewayClient.entry("/srv/app/src", dir: true), FakeGatewayClient.entry("/srv/app/README.md")]]
        fake.processes["s1"] = [FakeGatewayClient.process("p1")]
        let tabId = try await open("s1")
        // The workspace covers its chat: no chat is on screen, so no tab is selected.
        model.showingChats([tabId])
        XCTAssertNil(model.selectedTabId)
        XCTAssertNil(model.railTarget, "the Mac's rail would have nothing to read")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        XCTAssertEqual(t.ref, ref("s1"))

        await model.loadWorkspacePane(t, .files)
        XCTAssertEqual(model.rail.files[ref("s1")]?.listings["/srv/app"]?.value?.map(\.name), ["src", "README.md"])
        await model.loadWorkspacePane(t, .files)
        XCTAssertEqual(fake.calls("fsList").count, 1, "a pane already read is not read again")
        await model.loadWorkspacePane(t, .files, force: true)
        XCTAssertEqual(fake.calls("fsList").count, 2, "pulling to refresh reads it again")

        await model.loadWorkspacePane(t, .review)
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.isRepo, false, "not a repository: an empty state, not an error")

        await model.loadWorkspacePane(t, .activity)
        XCTAssertEqual(model.rail.activity[ref("s1")]?.processes?.value?.map(\.processId), ["p1"])
        XCTAssertEqual(fake.calls("subagentList"), ["subagentList s1"], "the subagents are read when the pane first shows")
        await model.loadWorkspacePane(t, .activity)
        XCTAssertEqual(fake.calls("subagentList").count, 1)

        // A new chat has no session until its first message: no workspace yet.
        let draft = try XCTUnwrap(model.startChat(gatewayId: "g1"))
        XCTAssertNil(model.workspaceTarget(draft))
    }

    func testAFailedPaneIsReadAgainWhenItShowsAndNothingIsReadOffline() async throws {
        try await connect()
        let tabId = try await open("s1")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        fake.fail["fsGitRoot"] = .Connection(message: "gone")
        await model.loadWorkspacePane(t, .review)
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.files.error, "Connection failed: gone")
        fake.fail["fsGitRoot"] = nil
        await model.loadWorkspacePane(t, .review)
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.files.value?.count, 0, "shown again, a failed pane is read again")

        fake.folders["g1"] = ["/srv/app": [FakeGatewayClient.entry("/srv/app/a.txt")]]
        await model.loadWorkspacePane(t, .files)
        let listings = fake.calls("fsList").count
        let rosters = fake.calls("subagentList").count
        model.disconnect(gatewayId: "g1")
        await model.loadWorkspacePane(t, .files, force: true)
        await model.loadWorkspacePane(t, .activity)
        XCTAssertEqual(fake.calls("fsList").count, listings, "offline, nothing is read")
        XCTAssertEqual(fake.calls("subagentList").count, rosters)
        XCTAssertEqual(model.rail.files[ref("s1")]?.listings["/srv/app"]?.value?.map(\.name), ["a.txt"], "what was read last stays")
    }

    func testThePaneShownIsKeptAndTheMacRailsOtherPanesFallBackToFiles() async {
        XCTAssertEqual(model.workspacePane, .files)
        model.showWorkspacePane(.activity)
        XCTAssertEqual(model.workspacePane, .activity)
        XCTAssertEqual(WorkspacePreferences.load(from: defaults).railPane, .activity, "kept for the next launch")
        model.showWorkspacePane(.preview)
        XCTAssertEqual(model.workspacePane, .preview, "Preview is the 4th phone pane")
        model.showWorkspacePane(.artifacts)
        XCTAssertEqual(model.workspacePane, .preview, "a pane the phone does not offer is not taken")
        model.setRailPane(.rollback)
        XCTAssertEqual(model.workspacePane, .files, "the Mac's last pane is not on the phone")
        XCTAssertEqual(RailPane.phone.map(\.phoneTitle), ["Files", "Changes", "Processes", "Preview"])
    }

    // MARK: Files and Changes only within a project

    func testWhichStoredProjectAChatIsInAndItsFolders() async {
        let tree = ProjectTree(projects: [
            projectNode("none", ["plain"], noProject: true),
            projectNode("repo", ["auto"], auto: true),
            projectNode("app", ["inside", "stored-1"]),
        ], activeId: nil)
        let stored = [
            ProjectInfo(id: "none", name: "None", primaryPath: "/home/me", archived: false, folders: ["/home/me"]),
            ProjectInfo(id: "repo", name: "Repo", primaryPath: "/home/me/repo", archived: false, folders: ["/home/me/repo"]),
            ProjectInfo(id: "app", name: "App", primaryPath: "/srv/b", archived: false, folders: ["/srv/a", "  ", "/srv/b/", "/srv/c", "/srv/a", ""]),
        ]
        XCTAssertNil(ProjectFolders(sessionIds: ["plain"], tree: tree, stored: stored), "No project")
        XCTAssertNil(ProjectFolders(sessionIds: ["auto"], tree: tree, stored: stored), "an auto (git root) project")
        XCTAssertNil(ProjectFolders(sessionIds: ["elsewhere"], tree: tree, stored: stored))
        XCTAssertNil(ProjectFolders(sessionIds: [""], tree: tree, stored: stored))
        XCTAssertNil(ProjectFolders(sessionIds: ["inside"], tree: nil, stored: stored), "projects not read yet")
        XCTAssertNil(ProjectFolders(sessionIds: ["inside"], tree: tree, stored: nil), "stored projects not read yet")
        XCTAssertEqual(ProjectFolders(sessionIds: ["inside"], tree: tree, stored: stored),
                       ProjectFolders(id: "app", name: "App", folders: ["/srv/b", "/srv/a", "/srv/c"]),
                       "the primary first, without blanks or repeats")
        XCTAssertNotNil(ProjectFolders(sessionIds: ["runtime-1", "stored-1"], tree: tree, stored: stored), "the stored id finds it too")
        XCTAssertNil(ProjectFolders(sessionIds: ["runtime-1"], tree: tree, stored: stored))

        var archived = stored
        archived[2].archived = true
        XCTAssertNil(ProjectFolders(sessionIds: ["inside"], tree: tree, stored: archived), "archived")
        XCTAssertNil(ProjectFolders(sessionIds: ["inside"], tree: tree, stored: []), "not stored")
        var folderless = stored
        folderless[2].primaryPath = " "
        folderless[2].folders = ["", " "]
        XCTAssertNil(ProjectFolders(sessionIds: ["inside"], tree: tree, stored: folderless), "no folder")
    }

    func testTheFolderShownStartsWhereTheCwdIsAndStaysUntilItGoes() async {
        let app = ProjectFolders(id: "app", name: "App", folders: ["/srv/a", "/srv/b", "/srv/b/deep"])
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: "/srv/b/sub"), "/srv/b")
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: "/srv/b"), "/srv/b")
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: "/srv/b/deep/x"), "/srv/b/deep", "the innermost folder holding it")
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: "/srv/bb"), "/srv/a", "segment boundaries: /srv/bb is not in /srv/b")
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: "/tmp/other"), "/srv/a")
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: "relative/path"), "/srv/a")
        XCTAssertEqual(ProjectRoot.folder(after: nil, in: app, cwd: nil), "/srv/a")
        XCTAssertNil(ProjectRoot.folder(after: nil, in: nil, cwd: "/srv/a"))

        let shown = ProjectRoot(project: ProjectFolders(id: "app", name: "App", folders: ["/srv/a", "/srv/b"]), folder: "/srv/b")
        let renamed = ProjectFolders(id: "app", name: "Renamed", folders: ["/srv/a", "/srv/b"])
        XCTAssertEqual(ProjectRoot.folder(after: shown, in: renamed, cwd: "/srv/a"), "/srv/b")
        let removed = ProjectFolders(id: "app", name: "App", folders: ["/srv/c", "/srv/a"])
        XCTAssertEqual(ProjectRoot.folder(after: shown, in: removed, cwd: "/srv/a"), "/srv/c", "its folder taken out: the primary")
        let other = ProjectFolders(id: "web", name: "Web", folders: ["/srv/w", "/srv/x"])
        XCTAssertEqual(ProjectRoot.folder(after: shown, in: other, cwd: "/srv/x/src"), "/srv/x", "moved: the new project's folder holding the cwd")
        XCTAssertNil(ProjectRoot.folder(after: shown, in: nil, cwd: "/srv/b"), "out of every project")
    }

    func testFilesAndChangesAreOfferedOnlyInAProjectAndFoldersHaveShortNames() async {
        XCTAssertEqual(RailPane.phone(inProject: true), [.files, .review, .activity, .preview])
        XCTAssertEqual(RailPane.phone(inProject: false), [.activity, .preview])
        let folders = ProjectFolders(id: "p", name: "P", folders: ["/srv/a/app", "/srv/b/app", "/srv/web/", "/"])
        XCTAssertEqual(folders.labels, ["/srv/a/app", "/srv/b/app", "web", "/"])
    }

    func testOutsideAProjectTheWorkspaceShowsProcessesOnlyAndReadsNoFolder() async throws {
        try await connect()
        fake.putOutsideProjects(["s1"])
        fake.folders["g1"] = ["/home/ana": [FakeGatewayClient.entry("/home/ana/secret.txt")]]
        fake.processes["s1"] = [FakeGatewayClient.process("p1")]
        let tabId = try await open("s1", cwd: "/home/ana")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        model.showWorkspacePane(.files)
        await model.loadProject(t)
        XCTAssertNil(model.rail.projectRoots[t.ref])
        XCTAssertEqual(model.workspacePanes(t), [.activity, .preview])
        XCTAssertEqual(model.shownWorkspacePane(t), .activity, "Processes in Files' place")
        XCTAssertEqual(model.workspacePane, .files, "the owner's Files waits for a project chat")

        await model.loadWorkspacePane(t, .files)
        await model.loadWorkspacePane(t, .review)
        XCTAssertNil(model.rail.files[t.ref])
        XCTAssertNil(model.rail.reviews[t.ref])
        XCTAssertEqual(fake.calls("fsList"), [])
        XCTAssertEqual(fake.calls("fsDefaultCwd"), [])
        XCTAssertEqual(fake.calls("fsGitRoot"), [])
        await model.loadWorkspacePane(t, .activity)
        XCTAssertEqual(model.rail.activity[t.ref]?.processes?.value?.map(\.processId), ["p1"], "the session's own pane needs no folder")
    }

    func testAProjectChatsFilesAndChangesRootAtTheProjectFolderNotItsCwd() async throws {
        try await connect()
        fake.folders["g1"] = ["/srv/app": [FakeGatewayClient.entry("/srv/app/a.txt")]]
        let tabId = try await open("s1", cwd: "/home/ana")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        await model.loadWorkspacePane(t, .files)
        XCTAssertEqual(model.rail.files[t.ref]?.rootPath, "/srv/app")
        XCTAssertEqual(fake.calls("fsList"), ["fsList g1 default /srv/app /srv/app"])
        await model.loadWorkspacePane(t, .review)
        XCTAssertEqual(fake.calls("fsGitRoot"), ["fsGitRoot /srv/app"])
        XCTAssertEqual(fake.calls("fsDefaultCwd"), [])
        XCTAssertEqual(model.rail.projectRoots[t.ref],
                       ProjectRoot(project: ProjectFolders(id: "app", name: "app", folders: ["/srv/app"]), folder: "/srv/app"))
        XCTAssertEqual(model.workspacePanes(t), [.files, .review, .activity, .preview])
    }

    func testACwdInsideASecondaryFolderPreselectsItAndAnotherFolderCanBeChosen() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/a", "/srv/b"])
        let tabId = try await open("s1", cwd: "/srv/b/src")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        await model.loadWorkspacePane(t, .files)
        XCTAssertEqual(model.rail.files[t.ref]?.rootPath, "/srv/b")

        model.chooseProjectFolder(t, folder: "/srv/a")
        XCTAssertEqual(model.rail.projectRoots[t.ref]?.folder, "/srv/a")
        XCTAssertNil(model.rail.files[t.ref], "the other folder's tree goes")
        await model.loadWorkspacePane(t, .files)
        XCTAssertEqual(model.rail.files[t.ref]?.rootPath, "/srv/a")
        await model.loadWorkspacePane(t, .review)
        XCTAssertEqual(fake.calls("fsGitRoot").last, "fsGitRoot /srv/a")

        model.chooseProjectFolder(t, folder: "/etc")
        XCTAssertEqual(model.rail.projectRoots[t.ref]?.folder, "/srv/a", "a folder the project does not list is refused")
    }

    func testARenameAFolderTakenOutAnArchiveAndAMoveAreFollowed() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/a", "/srv/b"])
        let tabId = try await open("s1", cwd: "/srv/b")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.loadWorkspacePane(t, .files)
        await model.loadWorkspacePane(t, .review)

        fake.putInProject(["s1"], folders: ["/srv/a", "/srv/b"], name: "Renamed")
        await model.refreshProjectTree(scope)
        model.syncProject(t)
        XCTAssertEqual(model.rail.projectRoots[t.ref]?.project.name, "Renamed")
        XCTAssertEqual(model.rail.files[t.ref]?.rootPath, "/srv/b", "a rename keeps the folder and its tree")

        fake.putInProject(["s1"], folders: ["/srv/a"])
        await model.refreshProjectTree(scope)
        model.syncProject(t)
        XCTAssertEqual(model.rail.projectRoots[t.ref]?.folder, "/srv/a", "its folder taken out: the primary")
        XCTAssertNil(model.rail.files[t.ref])
        XCTAssertNil(model.rail.reviews[t.ref])

        _ = try await fake.setProjectArchived(gatewayId: "g1", profile: "default", projectId: "app", archived: true)
        await model.refreshProjectTree(scope)
        model.syncProject(t)
        XCTAssertNil(model.rail.projectRoots[t.ref], "archived: out of every project")
        XCTAssertEqual(model.shownWorkspacePane(t), .activity)

        _ = try await fake.setProjectArchived(gatewayId: "g1", profile: "default", projectId: "app", archived: false)
        await model.refreshProjectTree(scope)
        model.syncProject(t)
        XCTAssertEqual(model.rail.projectRoots[t.ref]?.folder, "/srv/a")

        fake.putOutsideProjects(["s1"])
        await model.refreshProjectTree(scope)
        model.syncProject(t)
        XCTAssertNil(model.rail.projectRoots[t.ref], "moved out of the project")
    }

    func testAChatTheTreeDoesNotListYetReadsTheProjectsAgainOnce() async throws {
        try await connect()
        let firstTab = try await open("s1")
        let first = try XCTUnwrap(model.workspaceTarget(firstTab))
        await model.loadWorkspacePane(first, .files)
        let reads = fake.calls("projectTree").count

        // Made after the tree was read: one more read finds it.
        fake.putInProject(["s1", "s2"])
        let secondTab = try await open("s2")
        let second = try XCTUnwrap(model.workspaceTarget(secondTab))
        await model.loadWorkspacePane(second, .files)
        XCTAssertEqual(model.rail.files[second.ref]?.rootPath, "/srv/app")
        XCTAssertEqual(fake.calls("projectTree").count, reads + 1)

        // One the gateway never lists: read again once, not on every refresh.
        let thirdTab = try await open("s3")
        let third = try XCTUnwrap(model.workspaceTarget(thirdTab))
        await model.loadWorkspacePane(third, .files)
        await model.loadWorkspacePane(third, .files, force: true)
        XCTAssertNil(model.rail.files[third.ref])
        XCTAssertEqual(fake.calls("projectTree").count, reads + 2)
    }

    // MARK: Files

    func testTheTreeListsAnOpenFoldersEntriesUnderItAndWhatAFolderStillLacks() async {
        var pane = FilesPane()
        XCTAssertEqual(pane.visibleRows(), [], "nothing before the root is known")
        pane.root = .loaded("/r")
        XCTAssertEqual(pane.visibleRows(), [.loading(folder: "/r", depth: 0)])

        let src = FakeGatewayClient.entry("/r/src", dir: true)
        let docs = FakeGatewayClient.entry("/r/docs", dir: true)
        let readme = FakeGatewayClient.entry("/r/README.md")
        let lib = FakeGatewayClient.entry("/r/src/lib", dir: true)
        let main = FakeGatewayClient.entry("/r/src/main.rs")
        let gone = "This folder no longer exists on the gateway host."
        pane.listings["/r"] = .loaded([src, docs, readme])
        pane.listings["/r/src"] = .loaded([lib, main])
        pane.listings["/r/docs"] = .failed(gone)
        XCTAssertEqual(pane.visibleRows(), [.entry(src, depth: 0), .entry(docs, depth: 0), .entry(readme, depth: 0)],
                       "a closed folder shows only itself")

        pane.expanded = ["/r/src", "/r/src/lib", "/r/docs"]
        let rows = pane.visibleRows()
        XCTAssertEqual(rows, [
            .entry(src, depth: 0),
            .entry(lib, depth: 1), .loading(folder: "/r/src/lib", depth: 2),
            .entry(main, depth: 1),
            .entry(docs, depth: 0), .failed(folder: "/r/docs", depth: 1, message: gone),
            .entry(readme, depth: 0),
        ])
        XCTAssertEqual(rows.map(\.depth), [0, 1, 2, 1, 0, 1, 0])
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count, "every row has its own identity")

        pane.listings["/r/src/lib"] = .loaded([])
        XCTAssertEqual(pane.visibleRows()[2], .empty(folder: "/r/src/lib", depth: 2))

        // A gateway listing a folder inside itself: it shows once, not without end.
        let loop = FakeGatewayClient.entry("/r", dir: true)
        pane.listings["/r"] = .loaded([loop])
        pane.expanded.insert("/r")
        XCTAssertEqual(pane.visibleRows(), [.entry(loop, depth: 0)])
    }

    func testAddToMessagePutsAReferenceInTheCoveredChatsMessageBox() async throws {
        try await connect()
        let tabId = try await open("s1")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        await model.loadWorkspacePane(t, .files)
        model.showingChats([tabId])
        model.setDraft("look at", for: tabId)
        model.insertReference(t, path: "/srv/app/src/main.rs", isDirectory: false)
        XCTAssertEqual(model.draft(for: tabId), "look at @file:src/main.rs ")
        XCTAssertEqual(model.composerFocusRequest, tabId, "its message box takes the keyboard once the chat is back")
    }

    // MARK: Processes

    func testProcessesAreReadWhileTheirPaneShowsAndNotOnceItGoes() async throws {
        let model = self.model!
        try await connect()
        fake.processes["s1"] = [FakeGatewayClient.process("p1")]
        let tabId = try await open("s1")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        let before = fake.calls("processList").count
        let poll = Task { await model.pollWorkspaceActivity(t, every: .milliseconds(10)) }
        await eventually("read twice") { self.fake.calls("processList").count >= before + 2 }
        XCTAssertGreaterThanOrEqual(fake.calls("subagentList").count, 2, "the subagents with them")
        poll.cancel()
        await poll.value
        let stopped = fake.calls("processList").count
        try await Task.sleep(for: .milliseconds(60))
        XCTAssertEqual(fake.calls("processList").count, stopped, "leaving the pane ends the reads")
    }

    func testAProcessesOutputIsItsLiveStreamAsPlainLines() async throws {
        try await connect()
        var p1 = FakeGatewayClient.process("p1")
        p1.outputTail = "compiling\r\n\u{1B}[32mok\u{1B}[0m\r\n"
        fake.processes["s1"] = [p1]
        _ = try await open("s1")
        var output = try XCTUnwrap(model.processOutput(ref("s1"), processId: "p1"))
        XCTAssertEqual(output.lines, ["$ npm run p1", "compiling", "ok"], "its command, then its tail without the colours")
        XCTAssertTrue(output.isRunning)
        XCTAssertEqual(output.process?.processId, "p1")

        model.apply(.session(ref("s1"), .agentTerminalOutput(processId: "p1", chunk: "10%\r50%\r100%\r\n")))
        output = try XCTUnwrap(model.processOutput(ref("s1"), processId: "p1"))
        XCTAssertEqual(output.lines.last, "100%", "a progress bar shows its last state")
        XCTAssertEqual(output.text, "$ npm run p1\ncompiling\nok\n100%")

        model.apply(.session(ref("s1"), .terminalClose(processId: "p1")))
        XCTAssertEqual(model.processOutput(ref("s1"), processId: "p1")?.isRunning, false)
        XCTAssertNil(model.processOutput(ref("s1"), processId: "p9"), "a process neither the list nor a stream knows")
    }

    func testTerminalTextDropsEscapesAndRedrawsAsATerminalWould() async {
        XCTAssertEqual(TerminalText.lines(""), [])
        XCTAssertEqual(TerminalText.lines("a\nb\n"), ["a", "b"])
        XCTAssertEqual(TerminalText.lines("a\r\n\r\nb"), ["a", "", "b"])
        XCTAssertEqual(TerminalText.lines("\u{1B}[1;31merror\u{1B}[0m: x"), ["error: x"], "colours")
        XCTAssertEqual(TerminalText.lines("\u{1B}]0;title\u{07}ready"), ["ready"], "a window title, ended by BEL")
        XCTAssertEqual(TerminalText.lines("\u{1B}]8;;https://x\u{1B}\\link\u{1B}]8;;\u{1B}\\"), ["link"], "a link, ended by ST")
        XCTAssertEqual(TerminalText.lines("\u{1B}(Bplain"), ["plain"], "a character set choice")
        XCTAssertEqual(TerminalText.lines("10%\r55%\r100%"), ["100%"], "a progress bar")
        XCTAssertEqual(TerminalText.lines("\u{1B}[2K\rnew"), ["new"], "a line erased and written again")
        XCTAssertEqual(TerminalText.lines("abc\u{08}d"), ["abd"], "a backspace")
        XCTAssertEqual(TerminalText.lines("tab\there\u{07}"), ["tab\there"], "a tab stays, a bell goes")
        XCTAssertEqual(TerminalText.lines("cut \u{1B}["), ["cut "], "an escape cut off at the end")
    }

    // MARK: Changes

    func testReadingTheShownDiffAgainKeepsItsLinesUntilTheNewOnesCome() async throws {
        let model = self.model!
        try await connect()
        let tabId = try await open("s1")
        let t = try XCTUnwrap(model.workspaceTarget(tabId))
        fake.repoStatus = GitRepoStatus(branch: "main", defaultBranch: "main", detached: false, ahead: 0, behind: 0, staged: 0, unstaged: 1,
                                        untracked: 0, conflicted: 0, changed: 1, added: 1, removed: 1, files: [])
        let file = ReviewFile(path: "src/a.rs", added: 1, removed: 1, status: "M", staged: false)
        fake.reviewFiles = [file]
        fake.diffs["src/a.rs"] = "@@ -1 +1 @@\n-old\n+new\n"
        await model.loadWorkspacePane(t, .review)
        await model.selectReviewFile(t, file)
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.diff?.value?.map(\.text), ["@@ -1 +1 @@", "old", "new"])

        // The agent wrote again: the refresh reads the shown file again.
        fake.diffs["src/a.rs"] = "@@ -1 +1,2 @@\n-old\n+new\n+more\n"
        fake.diffDelay = .milliseconds(300)
        let again = Task { await model.selectReviewFile(t, file) }
        await eventually("asked again") { self.fake.calls("gitReviewDiff").count == 2 }
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.diff?.value?.count, 3, "the shown lines stay while the file is read again")
        await again.value
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.diff?.value?.map(\.text), ["@@ -1 +1,2 @@", "old", "new", "more"])

        // Another file shows nothing of this one while it loads.
        let other = ReviewFile(path: "b.rs", added: 1, removed: 0, status: "A", staged: true)
        let switching = Task { await model.selectReviewFile(t, other) }
        await eventually("asked for b.rs") { self.fake.calls("gitReviewDiff").count == 3 }
        XCTAssertEqual(model.rail.reviews[ref("s1")]?.diff?.isLoading, true)
        await switching.value
    }

    func testADiffPageShowsItsHunksOnAlignedLineNumbers() async {
        let text = """
        diff --git a/src/a.rs b/src/a.rs
        index 1111111..2222222 100644
        --- a/src/a.rs
        +++ b/src/a.rs
        @@ -9,3 +9,3 @@ fn main() {
         let a = 1;
        -let b = 2;
        +let b = 3;
         let c = 4;
        \\ No newline at end of file
        """
        let lines = parseUnifiedDiff(diff: text)
        let rows = DiffLine.fileDiffRows(lines)
        XCTAssertEqual(rows.map(\.kind), [.hunk, .context, .removed, .added, .context, .meta], "the headers go: the page's title names the file")
        let digits = DiffLine.gutterDigits(rows)
        XCTAssertEqual(digits, 2)
        XCTAssertEqual(rows.map { $0.gutter(digits: digits) }, ["     ", " 9  9", "10   ", "   10", "11 11", "     "])
        XCTAssertEqual(rows.map(\.marker), ["", " ", "-", "+", " ", ""])
        XCTAssertEqual(DiffLine.unifiedText(lines), text, "Copy gives the diff back as it came")
        XCTAssertEqual(DiffLine.gutterDigits([]), 1)
    }

    func testTheRepositoryLineSaysTheBranchAndItsCounts() async {
        var status = GitRepoStatus(branch: "main", defaultBranch: "main", detached: false, ahead: 2, behind: 1, staged: 1, unstaged: 2,
                                   untracked: 3, conflicted: 0, changed: 3, added: 10, removed: 4, files: [])
        XCTAssertEqual(status.branchSummary, "main ↑2 ↓1")
        XCTAssertEqual(status.countsSummary, "1 staged · 2 unstaged · 3 untracked")
        status = GitRepoStatus(branch: nil, defaultBranch: "main", detached: true, ahead: 0, behind: 0, staged: 0, unstaged: 0,
                               untracked: 0, conflicted: 1, changed: 1, added: 0, removed: 0, files: [])
        XCTAssertEqual(status.branchSummary, "Detached HEAD")
        XCTAssertEqual(status.countsSummary, "1 conflicted")
        status.conflicted = 0
        XCTAssertEqual(status.countsSummary, "No uncommitted changes")

        let file = ReviewFile(path: "src/views/a.swift", added: 3, removed: 1, status: "M", staged: false)
        XCTAssertEqual([file.fileName, file.folder, file.statusName], ["a.swift", "src/views", "Modified"])
        let top = ReviewFile(path: "notes.md", added: 1, removed: 0, status: "?", staged: false)
        XCTAssertEqual([top.fileName, top.folder, top.statusName], ["notes.md", "", "Untracked"])
    }

    // MARK: Other chats at work

    func testOtherChatsAtWorkAreTheOpenOnesThatRunOrWaitTheWaitingOnesFirst() async throws {
        try await connect()
        let quiet = try await open("quiet", title: "Quiet")
        let build = try await open("build", title: "Build")
        let deploy = try await open("deploy", title: "Deploy")
        _ = try await open("current", title: "Current")
        XCTAssertTrue(model.chatsAtWork(besides: ref("current")).isEmpty)

        model.apply(.session(ref("build"), .messageStart(turnId: "t1")))
        model.apply(.session(ref("current"), .messageStart(turnId: "t2")))
        model.apply(.session(ref("deploy"), .approvalRequested(prompt: ApprovalPrompt(
            promptId: "p1", executionGeneration: 1, command: "ls", description: "List", choices: ["once", "deny"], replayed: false))))

        let others = model.chatsAtWork(besides: ref("current"))
        XCTAssertEqual(others.chats.map(\.tabId), [deploy, build], "waiting first; the chat on screen and the idle one stay out")
        XCTAssertEqual(others.chats.map(\.title), ["Deploy", "Build"])
        XCTAssertEqual(others.chats.map(\.waiting), [true, false])
        XCTAssertEqual(others.summary, "1 other chat running · 1 waiting for you")
        XCTAssertEqual(model.chatsAtWork(besides: nil).chats.count, 3, "a new chat's strip lists every one")

        model.apply(.session(ref("build"), .messageComplete(text: "done", status: nil, reasoning: nil, error: nil)))
        let after = model.chatsAtWork(besides: ref("current"))
        XCTAssertEqual(after.summary, "1 other chat waiting for you")
        XCTAssertFalse(after.chats.contains { $0.tabId == quiet || $0.tabId == build })
    }

    func testTheStripSaysHowManyOtherChatsRunOrWait() async {
        func chat(_ id: String, waiting: Bool) -> OtherChat {
            OtherChat(tabId: UUID(), ref: SessionRef(gatewayId: "g1", sessionId: id), title: id, waiting: waiting)
        }
        XCTAssertNil(ChatsAtWork().summary)
        XCTAssertEqual(ChatsAtWork(chats: [chat("a", waiting: false)]).summary, "1 other chat running")
        XCTAssertEqual(ChatsAtWork(chats: [chat("a", waiting: false), chat("b", waiting: false)]).summary, "2 other chats running")
        XCTAssertEqual(ChatsAtWork(chats: [chat("a", waiting: true), chat("b", waiting: true)]).summary, "2 other chats waiting for you")
        XCTAssertEqual(ChatsAtWork(chats: [chat("w", waiting: true), chat("a", waiting: false), chat("b", waiting: false)]).summary,
                       "2 other chats running · 1 waiting for you")
    }

    // MARK: Navigation

    func testShowingAScreenTheStackHoldsGoesBackToIt() async {
        XCTAssertEqual(ScreenStack.showing("chat", on: []), ["chat"])
        XCTAssertEqual(ScreenStack.showing("other", on: ["chat", "workspace"]), ["chat", "workspace", "other"])
        XCTAssertEqual(ScreenStack.showing("chat", on: ["project", "chat", "workspace", "diff"]), ["project", "chat"],
                       "a notice for a chat under its own workspace")
        XCTAssertEqual(ScreenStack.showing("chat", on: ["chat"]), ["chat"], "on top already")
        XCTAssertEqual(ScreenStack.showing("a", on: ["a", "b", "a", "c"]), ["a", "b", "a"], "the nearest one")
    }

    // MARK: Helpers

    private func projectNode(_ id: String, _ sessions: [String], noProject: Bool = false, auto: Bool = false) -> ProjectNode {
        ProjectNode(id: id, label: id, path: "/srv/\(id)", color: nil, icon: nil, isAuto: auto, isNoProject: noProject,
                    sessionCount: UInt32(sessions.count), lastActive: nil, sessionIds: sessions)
    }

    private func connect() async throws {
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: true,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("connected") { self.model.isConnected("g1") }
        // Files and Changes show only a stored project's folders: s1 is in one.
        fake.putInProject(["s1"])
    }

    /// Open a chat as the phone does, and wait for its history and for the processes it reads on
    /// opening; `cwd` is the folder the session reports.
    private func open(_ sessionId: String, title: String? = nil, cwd: String? = "/srv/app") async throws -> HermesAppModel.ChatTab.ID {
        let id = try XCTUnwrap(model.openChat(ref(sessionId), profile: "default", title: title))
        await eventually("\(sessionId) loaded") { self.model.sessions[self.ref(sessionId)]?.historyLoaded == true }
        await eventually("\(sessionId)'s processes") { self.model.rail.activity[self.ref(sessionId)]?.processes?.value != nil }
        if let cwd {
            var info = SessionInfoUpdate.empty
            info.cwd = cwd
            model.apply(.session(ref(sessionId), .info(info: info)))
        }
        return id
    }

    private func ref(_ sessionId: String) -> SessionRef {
        SessionRef(gatewayId: "g1", sessionId: sessionId)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }
}
