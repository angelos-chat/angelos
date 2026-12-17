import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Phase 3's right rail, driven through the recording client double: routing to the focused
/// pane's session across panes and gateways, lazy Files with error / retry, the viewer and
/// `@file:` insertion, Preview events (loopback forwarding over SSH, refusal elsewhere, the
/// on-screen rule), Review with confirmed writes, processes and subagents with confirmed stops,
/// checkpoints with a confirmed restore that reloads the transcript, artifacts, and cleanup.
@MainActor
final class WorkspaceRailTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-rail-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String, endpoint: String = "wss://gw.example/api/ws", mode: String = "remote") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: endpoint, authToken: nil, operatorName: "ops", isActive: false,
            mode: mode, sshHost: mode == "ssh" ? "box" : nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connectedGateway(_ id: String) async throws {
        // Files and Review show only a stored project's folders: these chats are in one.
        fake.putInProject(["a", "b", "c", "s1"], gatewayId: id)
        try model.addGateway(gateway(id))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    private func open(_ sessionId: String, on gatewayId: String = "g1", cwd: String? = "/srv/app", inSplit: Bool = false) async -> SessionRef {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        model.openSession(gatewayId: gatewayId, sessionId: sessionId, profile: "default", title: sessionId.uppercased(), inSplit: inSplit)
        await eventually("\(sessionId) loaded") { model.sessions[ref]?.historyLoaded == true }
        if let cwd { setCwd(ref, cwd) }
        return ref
    }

    private func setCwd(_ ref: SessionRef, _ cwd: String) {
        var info = SessionInfoUpdate.empty
        info.cwd = cwd
        model.apply(.session(ref, .info(info: info)))
    }

    private func target(_ ref: SessionRef) -> SessionTarget {
        model.target(ref, profile: "default", title: nil)
    }

    private func tabId(_ ref: SessionRef) -> UUID {
        model.tabs.first { $0.ref == ref }!.id
    }

    // MARK: Routing

    func testTheRailFollowsTheFocusedPanesSessionAcrossPanesAndGateways() async throws {
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        fake.putInProject(["b"], folders: ["/data/b"], id: "data", gatewayId: "g2")
        fake.folders["g1"] = ["/srv/app": [FakeGatewayClient.entry("/srv/app/a.rs")]]
        fake.folders["g2"] = ["/data/b": [FakeGatewayClient.entry("/data/b/b.rs")]]
        let a = await open("a", on: "g1")
        let b = await open("b", on: "g2", cwd: "/data/b", inSplit: true)
        XCTAssertEqual(model.railTarget?.ref, b, "the split pane took focus")

        model.showRail(.files)
        await eventually("b's tree") { model.rail.files[b]?.listings["/data/b"]?.value != nil }
        XCTAssertTrue(model.isRailVisible)
        XCTAssertNil(model.rail.files[a], "only the focused session's pane loads")

        model.focus(.primary)
        XCTAssertEqual(model.railTarget?.ref, a)
        await model.loadRailPane(.files)
        XCTAssertEqual(model.rail.files[a]?.listings["/srv/app"]?.value?.map(\.name), ["a.rs"])
        XCTAssertEqual(model.rail.files[b]?.listings["/data/b"]?.value?.map(\.name), ["b.rs"], "each session keeps its own tree")
        XCTAssertEqual(fake.calls("fsList"), ["fsList g2 default /data/b /data/b", "fsList g1 default /srv/app /srv/app"])

        await model.loadRailPane(.files)
        XCTAssertEqual(fake.calls("fsList").count, 2, "a loaded pane is not read again unless refreshed")

        // A draft tab has no session: the rail has nothing to route to.
        model.newSession(gatewayId: "g1")
        XCTAssertNil(model.railTarget)
    }

    func testTheRailPanePersistsAndAnOlderPreferenceStillLoads() async throws {
        model.setRailPane(.review)
        XCTAssertEqual(WorkspacePreferences.load(from: defaults), WorkspacePreferences(inspectorVisible: true, railPane: .review))
        defaults.set(#"{"inspectorVisible":true,"sidebarGrouping":"project"}"#.data(using: .utf8), forKey: WorkspacePreferences.defaultsKey)
        XCTAssertEqual(WorkspacePreferences.load(from: defaults), WorkspacePreferences(inspectorVisible: true, sidebarGrouping: .project),
                       "a value written before the rail existed keeps its other choices")
        defaults.set(#"{"inspectorVisible":false,"railPane":"terminal"}"#.data(using: .utf8), forKey: WorkspacePreferences.defaultsKey)
        XCTAssertEqual(WorkspacePreferences.load(from: defaults).railPane, .details, "an unknown pane falls back")
    }

    // MARK: Files

    func testFilesLoadLazilyAndAFailedFolderCanBeRetried() async throws {
        try await connectedGateway("g1")
        fake.putInProject(["s1"], folders: ["/home/ana"])
        fake.folders["g1"] = [
            "/home/ana": [FakeGatewayClient.entry("/home/ana/src", dir: true), FakeGatewayClient.entry("/home/ana/x.md")],
            "/home/ana/src": [FakeGatewayClient.entry("/home/ana/src/main.rs")],
        ]
        let ref = await open("s1", cwd: nil)
        let t = target(ref)
        await model.refreshFiles(t)
        XCTAssertEqual(model.rail.files[ref]?.rootPath, "/home/ana", "no reported folder: the project's folder")
        XCTAssertNil(model.rail.files[ref]?.listings["/home/ana/src"], "folders load when first opened")

        fake.fail["fsList"] = .Connection(message: "gone")
        await model.toggleFolder(t, path: "/home/ana/src")
        XCTAssertEqual(model.rail.files[ref]?.listings["/home/ana/src"]?.error, "Connection failed: gone")
        await model.toggleFolder(t, path: "/home/ana/src")
        XCTAssertFalse(model.rail.files[ref]!.expanded.contains("/home/ana/src"))
        fake.fail["fsList"] = nil
        await model.toggleFolder(t, path: "/home/ana/src")
        XCTAssertEqual(model.rail.files[ref]?.listings["/home/ana/src"]?.value?.map(\.name), ["main.rs"], "reopening retries")

        fake.listingErrors["/home/ana/gone"] = "ENOENT"
        await model.toggleFolder(t, path: "/home/ana/gone")
        XCTAssertEqual(model.rail.files[ref]?.listings["/home/ana/gone"]?.error, "This folder no longer exists on the gateway host.")

        // The session reports a folder later: a refresh stays at the project's folder, folders stay
        // open, and the gateway's default folder is never asked.
        setCwd(ref, "/home/ana/src")
        fake.fail["fsDefaultCwd"] = .Connection(message: "must not be asked")
        await model.refreshFiles(t)
        XCTAssertEqual(model.rail.files[ref]?.listings["/home/ana/src"]?.value?.count, 1)
    }

    func testAFailedProjectReadShowsNoFilesAndALaterReadDoes() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1", cwd: nil)
        fake.fail["projectTree"] = .Unavailable(message: "No REST access")
        await model.refreshFiles(target(ref))
        XCTAssertNil(model.rail.files[ref], "no project known: no folder to read")
        XCTAssertEqual(fake.calls("fsList"), [])
        fake.fail["projectTree"] = nil
        await model.refreshFiles(target(ref))
        XCTAssertEqual(model.rail.files[ref]?.rootPath, "/srv/app")
    }

    func testTheViewerShowsHighlightedTextOrAnImageAndRefusesBinaryFiles() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        fake.textFiles["/srv/app/main.rs"] = "fn main() { let x = 1; } // hi"
        fake.images["/srv/app/logo.png"] = Data([0x89, 0x50])
        fake.textFiles["/srv/app/blob.bin"] = "\u{0}\u{1}"
        fake.binaryFiles = ["/srv/app/blob.bin"]
        await model.refreshFiles(t)

        await model.openFile(t, path: "/srv/app/main.rs")
        guard case .text(let file, let code)? = model.rail.openFile?.content.value else { return XCTFail("no text") }
        XCTAssertEqual(file.language, "rust")
        XCTAssertEqual(code.language, .rust)
        XCTAssertEqual(code.lines[0].spans.first?.kind, .keyword)
        XCTAssertEqual(code.lines[0].spans.last?.kind, .comment)
        XCTAssertEqual(model.rail.files[ref]?.selected, "/srv/app/main.rs")

        await model.openFile(t, path: "/srv/app/logo.png")
        guard case .image(let image)? = model.rail.openFile?.content.value else { return XCTFail("no image") }
        XCTAssertEqual(image.data, Data([0x89, 0x50]))
        XCTAssertEqual(fake.calls("fsReadImage"), ["fsReadImage g1 /srv/app /srv/app/logo.png"], "read inside the session's folder")

        await model.openFile(t, path: "/srv/app/blob.bin")
        XCTAssertEqual(model.rail.openFile?.content.error?.contains("binary"), true)
        await model.openFile(t, path: "/srv/app/missing.txt")
        XCTAssertEqual(model.rail.openFile?.content.error, "Gateway error 404: File not found")
        model.closeOpenFile()
        XCTAssertNil(model.rail.openFile)
    }

    func testAReferenceGoesIntoTheComposerOfTheTabShowingTheSession() async throws {
        try await connectedGateway("g1")
        let a = await open("a")
        let b = await open("b", inSplit: true)
        await model.refreshFiles(target(a))
        model.setDraft("look at", for: tabId(a))
        model.insertReference(target(a), path: "/srv/app/src/my file.rs", isDirectory: false)
        XCTAssertEqual(model.draft(for: tabId(a)), "look at @file:`src/my file.rs` ", "relative to the folder, quoted as the gateway quotes refs")
        XCTAssertEqual(model.composerFocusRequest, tabId(a))
        XCTAssertEqual(model.draft(for: tabId(b)), "", "the other pane's composer is untouched")
        model.insertReference(target(a), path: "/srv/app/src", isDirectory: true)
        XCTAssertTrue(model.draft(for: tabId(a)).hasSuffix("@folder:src "))
        model.insertReference(target(b), path: "/tmp/out.png", isDirectory: false)
        XCTAssertEqual(model.draft(for: tabId(b)), "@file:/tmp/out.png ", "a file outside the folder keeps its absolute path")
        model.insertReference(target(b), path: "relative", isDirectory: false)
        XCTAssertNotNil(model.lastError)
    }

    func testRevealInFilesOpensEveryFolderAboveThePath() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        fake.folders["g1"] = ["/srv/app": [], "/srv/app/a": [], "/srv/app/a/b": [FakeGatewayClient.entry("/srv/app/a/b/c.txt")]]
        await model.revealInFiles(target(ref), path: "/srv/app/a/b/c.txt")
        XCTAssertEqual(model.rail.files[ref]?.expanded, ["/srv/app/a", "/srv/app/a/b"])
        XCTAssertEqual(model.rail.files[ref]?.selected, "/srv/app/a/b/c.txt")
        XCTAssertEqual(model.railPane, .files)
        await model.revealInFiles(target(ref), path: "/etc/passwd")
        XCTAssertEqual(model.lastError?.contains("outside"), true)
    }

    // MARK: Preview

    func testPreviewEventsOpenTabsAndOnlyTheFocusedSessionBringsThePaneForward() async throws {
        try await connectedGateway("g1")
        let a = await open("a")
        let b = await open("b", inSplit: true)
        model.setRailPane(.details)

        model.apply(.session(a, .previewOpen(url: "https://example.com/docs", label: "Docs")))
        XCTAssertEqual(model.rail.previews[a]?.tabs.map(\.title), ["Docs"])
        XCTAssertEqual(model.railPane, .details, "the unfocused session's open does not take the rail")
        model.apply(.session(b, .previewOpen(url: "https://example.com/b", label: "")))
        XCTAssertEqual(model.railPane, .preview, "the focused session's open brings the pane forward")
        let tab = try XCTUnwrap(model.rail.previews[b]?.selected)
        XCTAssertEqual(tab.page?.value, "https://example.com/b")
        XCTAssertEqual(tab.origin, "https://example.com")

        model.apply(.session(b, .previewOpen(url: "https://example.com/b", label: "")))
        XCTAssertEqual(model.rail.previews[b]?.tabs.count, 1, "the same page is focused, not opened twice")

        // The gateway is remote: the agent's localhost is the gateway host's, not this Mac's.
        model.apply(.session(b, .previewOpen(url: "http://localhost:5173", label: "Dev")))
        guard case .unreachable? = model.rail.previews[b]?.selected?.target else { return XCTFail("a loopback page must not load here") }
        XCTAssertNil(model.rail.previews[b]?.selected?.page)

        fake.textFiles["/srv/app/index.html"] = "<h1>Hi</h1>"
        model.apply(.session(b, .previewOpen(url: "/srv/app/index.html", label: "")))
        await eventually("file preview") { model.rail.previews[b]?.selected?.page?.value != nil }
        let fileTab = try XCTUnwrap(model.rail.previews[b]?.selected)
        XCTAssertTrue(fileTab.page?.value?.hasPrefix("angelos-preview://") == true, "HTML opens via confined custom scheme")
        XCTAssertTrue(fake.calls("fsReadText").isEmpty, "never reads HTML eagerly with root /")
        XCTAssertEqual(fake.calls("fsStat").last?.contains(" / /srv/app/index.html"), false, "stat is confined to project or exact file, never /")

        model.apply(.session(b, .previewClose(url: "https://example.com/b")))
        XCTAssertEqual(model.rail.previews[b]?.tabs.count, 2)
        model.apply(.session(b, .previewClose(url: "")))
        XCTAssertEqual(model.rail.previews[b]?.tabs.count, 0, "an empty close closes every tab")

        // A session in no pane cannot close the user's previews.
        model.select(tabId(a))
        model.closeSplit()
        let c = await open("c")
        model.select(tabId(c))
        model.apply(.session(a, .previewClose(url: "")))
        XCTAssertEqual(model.rail.previews[a]?.tabs.count, 1)
    }

    func testALoopbackPreviewOnAnSSHGatewayIsForwardedAndConfinedToTheForwardedOrigin() async throws {
        let manager = try MultiGatewayManager(configDir: configDir.appendingPathComponent("ssh").path)
        try manager.addGateway(config: gateway("box", endpoint: "ws://127.0.0.1/api/ws", mode: "ssh"))
        let sshModel = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        defer { sshModel.shutdown() }
        var forwarded: [UInt16] = []
        sshModel.previewForwarder = { gatewayId, port in
            XCTAssertEqual(gatewayId, "box")
            forwarded.append(port)
            return 61_234
        }
        let ref = SessionRef(gatewayId: "box", sessionId: "s1")
        sshModel.apply(.connection(gatewayId: "box", status: .connected))
        sshModel.openSession(gatewayId: "box", sessionId: "s1", profile: "default", title: nil)
        await eventually("loaded") { sshModel.sessions[ref]?.historyLoaded == true }
        sshModel.apply(.session(ref, .previewOpen(url: "http://localhost:5173/app?x=1", label: "Dev server")))
        await eventually("forwarded") { sshModel.rail.previews[ref]?.selected?.page?.value != nil }
        let tab = try XCTUnwrap(sshModel.rail.previews[ref]?.selected)
        XCTAssertEqual(forwarded, [5173])
        XCTAssertEqual(tab.page?.value, "http://127.0.0.1:61234/app?x=1")
        XCTAssertEqual(tab.origin, "http://127.0.0.1:61234")
        XCTAssertTrue(previewNavigationAllowed(origin: tab.origin!, url: "http://127.0.0.1:61234/next"))
        XCTAssertFalse(previewNavigationAllowed(origin: tab.origin!, url: "http://127.0.0.1:5173/"), "never this Mac's own port")

        sshModel.previewForwarder = { _, _ in throw HermesError.Connection(message: "ssh exited") }
        sshModel.reloadPreview(ref, id: tab.id)
        await eventually("failed") { sshModel.rail.previews[ref]?.selected?.page?.error != nil }
        XCTAssertEqual(sshModel.rail.previews[ref]?.selected?.page?.error?.contains("port 5173"), true)
    }

    // MARK: Review

    func testReviewListsChangesShowsDiffsAndAsksBeforeEveryWrite() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        await model.refreshReview(t)
        XCTAssertEqual(model.rail.reviews[ref]?.isRepo, false, "not a repository: an empty state, not an error")
        XCTAssertEqual(model.rail.reviews[ref]?.files.value?.count, 0)

        fake.repoStatus = GitRepoStatus(branch: "main", defaultBranch: "main", detached: false, ahead: 0, behind: 0, staged: 1, unstaged: 1,
                                        untracked: 0, conflicted: 0, changed: 2, added: 3, removed: 1, files: [])
        fake.reviewFiles = [ReviewFile(path: "a.rs", added: 2, removed: 1, status: "M", staged: false),
                            ReviewFile(path: "b.rs", added: 1, removed: 0, status: "A", staged: true)]
        fake.diffs["a.rs"] = "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-old\n+new\n"
        await model.refreshReview(t)
        XCTAssertEqual(model.rail.reviews[ref]?.files.value?.map(\.path), ["a.rs", "b.rs"])
        XCTAssertEqual(fake.calls("gitReviewList").last, "gitReviewList /srv/app uncommitted", "the repository root the gateway named")
        XCTAssertEqual(fake.calls("fsGitRoot").last, "fsGitRoot /srv/app")

        await model.selectReviewFile(t, fake.reviewFiles[0])
        XCTAssertEqual(model.rail.reviews[ref]?.diff?.value?.map(\.kind), [.file, .hunk, .removed, .added])
        await model.selectReviewFile(t, fake.reviewFiles[1])
        XCTAssertEqual(fake.calls("gitReviewDiff"), ["gitReviewDiff a.rs staged=false", "gitReviewDiff b.rs staged=true"])

        model.requestGitWrite(t, .revert, file: "a.rs")
        let revert = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(revert.kind, .gitRevert(t, repo: "/srv/app", file: "a.rs"))
        XCTAssertTrue(revert.isDestructive)
        XCTAssertFalse(revert.returnConfirms)
        XCTAssertTrue(fake.calls("gitRevert").isEmpty, "nothing is written before the confirmation")
        await model.confirm(revert)
        XCTAssertEqual(fake.calls("gitRevert"), ["gitRevert /srv/app a.rs"])
        XCTAssertEqual(model.lastNotice, "Discarded “a.rs”.")

        model.requestGitWrite(t, .stage, file: nil)
        let stage = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertFalse(stage.isDestructive)
        XCTAssertEqual(stage.heading, "Stage all changes?")
        await model.confirm(stage)
        XCTAssertEqual(fake.calls("gitStage"), ["gitStage /srv/app *"])

        fake.fail["gitUnstage"] = .Rpc(code: 400, message: "git operation failed")
        model.requestGitWrite(t, .unstage, file: "b.rs")
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertEqual(model.lastError, "Gateway error 400: git operation failed")

        await model.setReviewScope(t, .branch)
        XCTAssertEqual(fake.calls("gitReviewList").last, "gitReviewList /srv/app branch")
        XCTAssertNil(model.rail.reviews[ref]?.selected)
        model.pendingConfirmation = nil
        model.requestGitWrite(t, .revert, file: "a.rs")
        XCTAssertNil(model.pendingConfirmation, "the branch scope is read-only (desktop: writes are uncommitted-only)")
    }

    func testAFileChangingToolRefreshesAnOpenReview() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        await model.refreshReview(target(ref))
        let before = fake.calls("fsGitRoot").count
        model.apply(.session(ref, .toolComplete(toolId: "t1", name: "write_file", output: "", summary: nil, inlineDiff: "+x", durationS: nil, todos: nil)))
        await eventually("review refreshed") { fake.calls("fsGitRoot").count == before + 1 }
    }

    // MARK: Agents & processes

    func testProcessesAreKilledAndStoppedOnlyAfterConfirmation() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        fake.processes["s1"] = [FakeGatewayClient.process("p1"), FakeGatewayClient.process("p2"), FakeGatewayClient.process("p3", running: false)]
        model.showRail(.activity)
        await eventually("processes") { model.rail.activity[ref]?.processes?.value?.count == 3 }

        model.requestKill(t, process: fake.processes["s1"]![0])
        let kill = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(kill.heading, "Kill “npm run p1”?")
        XCTAssertTrue(kill.isDestructive)
        XCTAssertTrue(fake.calls("processKill").isEmpty)
        await model.confirm(kill)
        XCTAssertEqual(fake.calls("processKill"), ["processKill s1 p1"])
        XCTAssertEqual(model.rail.activity[ref]?.processes?.value?.map(\.processId), ["p2", "p3"], "the list is read again")

        model.requestStopAll(t)
        let stop = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(stop.heading, "Stop the running process?")
        await model.confirm(stop)
        XCTAssertEqual(model.lastNotice, "Stopped 1 process and interrupted 1 background delegation.")

        fake.fail["processList"] = .Refused(reason: "not_found", message: "gone")
        await model.refreshProcesses(t)
        XCTAssertEqual(model.rail.activity[ref]?.processes?.error, "The gateway no longer has this session.")
    }

    func testSubagentEventsBuildTheStackAndTheRosterReconcilesWithoutResurrectingFinishedChildren() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        func update(_ id: String, status: String? = nil, tool: String? = nil, preview: String? = nil, summary: String? = nil) -> SubagentUpdate {
            SubagentUpdate(subagentId: id, parentId: nil, delegationId: "d1", childSessionId: nil, goal: "goal \(id)", taskIndex: 0, taskCount: 1,
                           depth: 0, model: nil, status: status, toolName: tool, toolPreview: preview, text: nil, summary: summary, toolCount: nil,
                           durationSeconds: nil, filesWritten: [])
        }
        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: update("a", status: "running"))))
        model.apply(.session(ref, .subagent(eventType: "subagent.tool", update: update("a", tool: "read_file", preview: "src/a.rs"))))
        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: update("b", status: "running"))))
        model.apply(.session(ref, .subagent(eventType: "subagent.complete", update: update("b", status: "timeout"))))
        var rows = try XCTUnwrap(model.rail.activity[ref]?.subagents)
        XCTAssertEqual(rows.map(\.status), ["running", "failed"], "a timeout is a failure")
        XCTAssertEqual(rows[0].stream, ["Read File(“src/a.rs”)"])
        XCTAssertEqual(rows[0].currentTool, "read_file")
        XCTAssertEqual(rows[1].summary, "Timed out after ?s")

        // The roster still lists b (its record is not cleaned up yet) and a new child c.
        fake.rosters["s1"] = SubagentRoster(subagents: [FakeGatewayClient.subagent("a"), FakeGatewayClient.subagent("b"), FakeGatewayClient.subagent("c", accepting: false)],
                                            delegations: [FailedDelegationInfo(delegationId: "d9", taskIndex: 2, status: "failed", goal: "lost",
                                                                               error: "boom", dispatchedAt: nil, completedAt: nil)])
        await model.refreshSubagents(t)
        rows = try XCTUnwrap(model.rail.activity[ref]?.subagents)
        XCTAssertEqual(rows.map(\.id), ["a", "b", "c", "delegation:d9:2"])
        XCTAssertEqual(rows.map(\.status), ["running", "failed", "running", "failed"], "a finished child is never revived by a roster")
        XCTAssertEqual(rows[2].stream, ["Read File"], "a cold row is seeded with its last tool")

        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: update("b", status: "running"))))
        XCTAssertEqual(model.rail.activity[ref]?.subagents[1].status, "failed", "nor by a late event")

        fake.tails["a"] = "child transcript"
        await model.loadSubagentTail(t, subagentId: "a")
        XCTAssertEqual(model.rail.activity[ref]?.tails["a"]?.value?.text, "child transcript")
        let queued = await model.steerSubagent(t, subagentId: "a", text: "focus")
        XCTAssertTrue(queued)
        fake.steerStatus = "rejected"
        let rejected = await model.steerSubagent(t, subagentId: "c", text: "focus")
        XCTAssertFalse(rejected)
        XCTAssertEqual(model.lastNotice, "The subagent no longer takes steers.")

        model.requestInterrupt(t, subagent: rows[0])
        let stop = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(stop.heading, "Stop the subagent “goal a”?")
        XCTAssertTrue(fake.calls("subagentInterrupt").isEmpty)
        await model.confirm(stop)
        XCTAssertEqual(fake.calls("subagentInterrupt"), ["subagentInterrupt a"])
        XCTAssertEqual(model.rail.activity[ref]?.subagents[0].status, "interrupted")
    }

    // MARK: Checkpoints

    func testARestoreAsksFirstAndAWholeTreeRestoreReloadsTheTranscript() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        let checkpoint = RollbackCheckpoint(hash: "abcdef1234", timestamp: "2026-11-10T10:00", message: "before edit")
        fake.checkpoints["s1"] = RollbackListing(enabled: true, checkpoints: [checkpoint])
        await model.refreshCheckpoints(t)
        XCTAssertEqual(model.rail.rollback[ref]?.listing.value?.checkpoints.map(\.hash), ["abcdef1234"])
        await model.selectCheckpoint(t, hash: "abcdef1234")
        XCTAssertEqual(model.rail.rollback[ref]?.diff?.value?.filter { $0.kind == .added }.map(\.text), ["new"])
        XCTAssertEqual(model.rail.rollback[ref]?.stat, " a.txt | 2 +-")

        model.requestRestore(t, checkpoint: checkpoint, file: "a.txt")
        let fileRestore = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(fileRestore.heading, "Restore “a.txt” from “before edit”?")
        XCTAssertTrue(fake.calls("rollbackRestore").isEmpty)
        let resumes = fake.calls("resumeSession").count
        await model.confirm(fileRestore)
        XCTAssertEqual(fake.calls("rollbackRestore"), ["rollbackRestore s1 abcdef1234 file=a.txt all=false"])
        XCTAssertEqual(fake.calls("resumeSession").count, resumes, "a file restore leaves the conversation alone")

        model.requestRestore(t, checkpoint: checkpoint, all: true)
        let whole = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertTrue(whole.message.contains("your own edits included"))
        await model.confirm(whole)
        XCTAssertEqual(fake.calls("rollbackRestore").last, "rollbackRestore s1 abcdef1234 file=- all=true")
        XCTAssertEqual(fake.calls("resumeSession").count, resumes + 1, "the rewound turn leaves the screen")
        XCTAssertEqual(model.lastNotice?.contains("newest turn was removed"), true)

        // P2-6: a whole-tree restore refused as busy may still have restored files (the owner
        // restores, then its transcript rewind is refused): say so and show the real state.
        fake.fail["rollbackRestore"] = .Refused(reason: "session_busy", message: "busy")
        let resumesBeforeBusy = fake.calls("resumeSession").count
        await model.refreshReview(t)
        let reviewsBeforeBusy = fake.calls("fsGitRoot").count
        model.requestRestore(t, checkpoint: checkpoint)
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertEqual(model.lastError?.contains("Files may have been restored; the conversation was not rewound"), true, model.lastError ?? "nil")
        XCTAssertEqual(fake.calls("resumeSession").count, resumesBeforeBusy + 1, "the transcript is read again")
        XCTAssertEqual(fake.calls("fsGitRoot").count, reviewsBeforeBusy + 1, "the open Review is read again")
        // A file restore refused as busy is the plain refusal (only disk is touched, so nothing is unknown).
        model.requestRestore(t, checkpoint: checkpoint, file: "a.txt")
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertEqual(model.lastError, "The session is busy with a turn. Try again when it finishes.")

        fake.fail["rollbackRestore"] = nil
        fake.restoreOutcome = RollbackRestoreOutcome(success: false, restoredTo: nil, reason: nil, error: "Checkpoint not found", file: nil,
                                                     restoredFiles: [], skippedUserEdits: [], skippedOversize: [], failedDeletes: [], historyRemoved: nil)
        model.requestRestore(t, checkpoint: checkpoint)
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertEqual(model.lastError, "The checkpoint was not restored: Checkpoint not found.")
    }

    // MARK: Artifacts

    func testArtifactsOpenInTheViewerOrThePreviewAndInsertAsReferences() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        let image = Artifact(kind: .image, value: "/tmp/out/chart.png", label: "chart.png", timestamp: 2)
        let link = Artifact(kind: .link, value: "https://example.com/report", label: "report", timestamp: 1)
        fake.artifactScans["s1"] = ArtifactScan(artifacts: [image, link], scannedMessages: 10, complete: true)
        fake.fail["sessionArtifacts"] = .Connection(message: "down")
        await model.refreshArtifacts(t)
        XCTAssertEqual(model.rail.artifacts[ref]?.error, "Connection failed: down")
        fake.fail["sessionArtifacts"] = nil
        await model.refreshArtifacts(t)
        XCTAssertEqual(model.rail.artifacts[ref]?.value?.artifacts.map(\.label), ["chart.png", "report"])

        fake.images["/tmp/out/chart.png"] = Data([1])
        await model.openArtifact(t, image)
        XCTAssertEqual(fake.calls("fsReadImage").last, "fsReadImage g1 / /tmp/out/chart.png", "a path the gateway named is read with the root `/`")
        await model.openArtifact(t, link)
        XCTAssertNil(model.rail.previews[ref]?.selected, "a link artifact asks first")
        let pending = try XCTUnwrap(model.pendingChatLink)
        XCTAssertEqual(pending.site, "example.com")
        model.openPendingChatLink(pending)
        XCTAssertEqual(model.rail.previews[ref]?.selected?.source, "https://example.com/report")
        XCTAssertEqual(model.railPane, .preview)

        model.insertArtifact(t, image)
        XCTAssertEqual(model.draft(for: tabId(ref)), "@file:/tmp/out/chart.png ")
        model.insertArtifact(t, link)
        XCTAssertEqual(model.draft(for: tabId(ref)), "@file:/tmp/out/chart.png https://example.com/report ")
    }

    // MARK: Cleanup

    func testClosingTheLastTabForgetsTheRailAndRemovingAGatewayClearsIt() async throws {
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        let a = await open("a", on: "g1")
        let b = await open("b", on: "g2")
        for ref in [a, b] {
            await model.refreshFiles(target(ref))
            model.openPreview(ref, source: "https://example.com", reveal: false)
        }
        await model.openFile(target(a), path: "/srv/app/x.rs")
        model.closeTab(tabId(a))
        XCTAssertNil(model.rail.files[a])
        XCTAssertNil(model.rail.previews[a])
        XCTAssertNil(model.rail.openFile, "the viewer of a closed session closes")
        XCTAssertNotNil(model.rail.files[b])
        try model.removeGateway(id: "g2")
        XCTAssertNil(model.rail.files[b])
        XCTAssertNil(model.rail.previews[b])
    }

    // MARK: Batch 2 review fixes

    /// P1-1: a project whose folder is a subfolder of a repository reviews and writes against the
    /// repository root, never the subfolder (git's paths are root-relative, `web_git.py:81/116`).
    func testReviewUsesTheRepositoryRootWhenTheProjectFolderIsASubfolder() async throws {
        try await connectedGateway("g1")
        fake.putInProject(["s1"], folders: ["/srv/app/pkg"])
        let ref = await open("s1", cwd: "/srv/app/pkg")
        let t = target(ref)
        fake.gitRoot = "/srv/app"
        fake.repoStatus = GitRepoStatus(branch: "main", defaultBranch: "main", detached: false, ahead: 0, behind: 0, staged: 0, unstaged: 1,
                                        untracked: 0, conflicted: 0, changed: 1, added: 1, removed: 1, files: [])
        fake.reviewFiles = [ReviewFile(path: "src/index.ts", added: 1, removed: 1, status: "M", staged: false)]
        await model.refreshReview(t)
        XCTAssertEqual(fake.calls("fsGitRoot"), ["fsGitRoot /srv/app/pkg"])
        XCTAssertEqual(fake.calls("gitStatus"), ["gitStatus g1 /srv/app"])
        XCTAssertEqual(fake.calls("gitReviewList"), ["gitReviewList /srv/app uncommitted"])
        XCTAssertEqual(model.rail.reviews[ref]?.repo, "/srv/app")
        model.requestGitWrite(t, .revert, file: nil)
        let revert = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(revert.kind, .gitRevert(t, repo: "/srv/app", file: nil))
        XCTAssertTrue(revert.message.contains("/srv/app"), "the confirmation names the folder the revert acts on")
        await model.confirm(revert)
        XCTAssertEqual(fake.calls("gitRevert"), ["gitRevert /srv/app *"])

        fake.gitRoot = nil
        fake.repoStatus = nil
        await model.refreshReview(t)
        XCTAssertEqual(model.rail.reviews[ref]?.isRepo, false, "no repository root: not a repository")
        XCTAssertNil(model.rail.reviews[ref]?.repo)
    }

    /// P2-10: an answer that arrives after its session closed recreates nothing, and the session's
    /// pending refreshes are cancelled with it.
    func testLateAnswersAfterACloseRecreateNothingAndPendingRefreshesAreCancelled() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        fake.tails["a"] = "late"
        fake.tailDelay = .milliseconds(150)
        let tail = Task { await model.loadSubagentTail(t, subagentId: "a") }
        await eventually("tail asked") { !fake.calls("subagentTail").isEmpty }
        await model.refreshReview(t)
        model.scheduleRailRefresh(ref, .review, delay: .seconds(30))
        XCTAssertNotNil(model.railRefreshTasks[RailRefreshKey(ref: ref, pane: .review)])
        model.closeTab(tabId(ref))
        XCTAssertTrue(model.railRefreshTasks.isEmpty, "the closed session's refreshes are cancelled")
        await tail.value
        XCTAssertNil(model.rail.activity[ref], "the late tail did not recreate the pane")
        await model.refreshProcesses(t)
        await model.refreshSubagents(t)
        await model.refreshFiles(t)
        XCTAssertNil(model.rail.activity[ref])
        XCTAssertNil(model.rail.files[ref])

        // Reopened meanwhile: an answer meant for the closed pane does not land in the new one.
        let reopened = await open("s1")
        fake.tails["a"] = "stale"
        let stale = Task { await model.loadSubagentTail(t, subagentId: "a") }
        await eventually("asked again") { fake.calls("subagentTail").count == 2 }
        model.closeTab(tabId(reopened))
        _ = await open("s1")
        await stale.value
        XCTAssertNil(model.rail.activity[reopened]?.tails["a"]?.value, "the answer belonged to the closed pane")
    }

    /// P2-11: a preview's SSH forward is closed when the last tab showing its port closes, on any
    /// session of that gateway.
    func testAPreviewForwardIsReleasedWhenItsLastTabCloses() async throws {
        let manager = try MultiGatewayManager(configDir: configDir.appendingPathComponent("ssh").path)
        try manager.addGateway(config: gateway("box", endpoint: "ws://127.0.0.1/api/ws", mode: "ssh"))
        let sshModel = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        defer { sshModel.shutdown() }
        var released: [UInt16] = []
        sshModel.previewForwarder = { _, port in port + 50_000 }
        sshModel.previewForwardReleaser = { _, port in released.append(port) }
        let a = SessionRef(gatewayId: "box", sessionId: "a")
        let b = SessionRef(gatewayId: "box", sessionId: "b")
        for ref in [a, b] {
            sshModel.openSession(gatewayId: "box", sessionId: ref.sessionId, profile: "default", title: nil)
            await eventually("loaded") { sshModel.sessions[ref]?.historyLoaded == true }
            sshModel.openPreview(ref, source: "http://localhost:5173/", reveal: false)
        }
        sshModel.openPreview(a, source: "http://localhost:8000/", reveal: false)
        let tab8000 = try XCTUnwrap(sshModel.rail.previews[a]?.tabs.last?.id)
        sshModel.closePreviewTab(a, id: tab8000)
        XCTAssertEqual(released, [8000])
        sshModel.closePreviews(a, matching: "")
        XCTAssertEqual(released, [8000], "session b still shows port 5173")
        sshModel.closeTab(try XCTUnwrap(sshModel.tabs.first { $0.ref == b }?.id))
        XCTAssertEqual(released, [8000, 5173], "the last tab of 5173 went with its session")
    }

    /// P2-9: Reload of a page loaded as is bumps the token the web view watches.
    func testReloadingADirectPageBumpsItsReloadToken() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        model.openPreview(ref, source: "https://example.com/", reveal: false)
        let tab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(tab.reloadToken, 0)
        model.reloadPreview(ref, id: tab.id)
        model.reloadPreview(ref, id: tab.id)
        XCTAssertEqual(model.rail.previews[ref]?.selected?.reloadToken, 2)
    }

    /// P2-7 / P2-8: plain http off the loopback is offered to the browser; a direct gateway's
    /// localhost loads here only when the user said it runs on this Mac (a 127.0.0.1 endpoint alone
    /// may be a port forward), and that setting does not reconnect the gateway.
    func testPlainHttpGoesToTheBrowserAndLocalhostNeedsRunsOnThisMac() async throws {
        let manager = try MultiGatewayManager(configDir: configDir.appendingPathComponent("local").path)
        var forwarded = gateway("fwd", endpoint: "ws://127.0.0.1:8642/api/ws")
        try manager.addGateway(config: forwarded)
        var local = gateway("here", endpoint: "ws://127.0.0.1:8643/api/ws")
        local.runsOnThisMac = true
        try manager.addGateway(config: local)
        let localModel = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        defer { localModel.shutdown() }
        for id in ["fwd", "here"] {
            let ref = SessionRef(gatewayId: id, sessionId: "s")
            localModel.openSession(gatewayId: id, sessionId: "s", profile: "default", title: nil)
            await eventually("loaded") { localModel.sessions[ref]?.historyLoaded == true }
            localModel.openPreview(ref, source: "http://localhost:5173/", reveal: false)
            localModel.openPreview(ref, source: "http://intranet.example/", reveal: false)
        }
        let fwdTabs = try XCTUnwrap(localModel.rail.previews[SessionRef(gatewayId: "fwd", sessionId: "s")]?.tabs)
        guard case .unreachable = fwdTabs[0].target else { return XCTFail("a loopback endpoint alone is not this Mac") }
        guard case .external = fwdTabs[1].target else { return XCTFail("plain http elsewhere goes to the browser") }
        XCTAssertNil(fwdTabs[1].page, "never loaded in the web view")
        let hereTabs = try XCTUnwrap(localModel.rail.previews[SessionRef(gatewayId: "here", sessionId: "s")]?.tabs)
        XCTAssertEqual(hereTabs[0].page?.value, "http://localhost:5173/")

        forwarded.runsOnThisMac = true
        XCTAssertTrue(HermesAppModel.sameConnection(gateway("fwd", endpoint: "ws://127.0.0.1:8642/api/ws"), forwarded),
                      "the setting changes previews, not the connection")
    }

    // MARK: Pure helpers

    func testSubagentStatusesMapAsDesktopMapsThem() async {
        XCTAssertEqual(SubagentRow.status("timeout", terminalEvent: false), "failed")
        XCTAssertEqual(SubagentRow.status("cancelled", terminalEvent: false), "interrupted")
        XCTAssertEqual(SubagentRow.status("queued", terminalEvent: false), "queued")
        XCTAssertEqual(SubagentRow.status("running", terminalEvent: true), "failed", "a completion that still says running is a failure")
        XCTAssertEqual(SubagentRow.status(nil, terminalEvent: false), "running")
        XCTAssertEqual(ActivityPane.toolLine("web_search", "swift\nconcurrency"), "Web Search(“swift concurrency”)")
    }

    func testTheHighlighterMarksKeywordsStringsCommentsAndNumbers() async {
        let lines = SyntaxHighlighter.highlight("let s = \"a // b\" # c\nx = 42 /* note */ y", language: "python")
        XCTAssertEqual(lines[0], [SyntaxToken(kind: .plain, text: "let s = "), SyntaxToken(kind: .string, text: "\"a // b\""),
                                  SyntaxToken(kind: .plain, text: " "), SyntaxToken(kind: .comment, text: "# c")])
        XCTAssertTrue(lines[1].contains(SyntaxToken(kind: .number, text: "42")))
        XCTAssertTrue(lines[1].contains(SyntaxToken(kind: .comment, text: "/* note */")))
        XCTAssertEqual(SyntaxHighlighter.highlight("plain words", language: "markdown"), [[SyntaxToken(kind: .plain, text: "plain words")]])
    }

    func testGatewayProcessPresentationHelpers() async {
        let multiline = GatewayProcess(
            processId: "proc-1",
            command: "\n  cd apps/macos  \n  swift build\n",
            status: "running",
            exitCode: nil,
            startedEpoch: 1_700_000_000,
            exitedAt: nil,
            completionReason: nil,
            outputTail: "building..."
        )
        XCTAssertTrue(multiline.isRunning)
        XCTAssertFalse(multiline.isFailedOrNonZero)
        XCTAssertEqual(multiline.commandLine, "cd apps/macos")
        XCTAssertTrue(multiline.hasMultilineCommand)
        XCTAssertEqual(multiline.displayStatus, "Running")
        XCTAssertEqual(multiline.startedDate, Date(timeIntervalSince1970: 1_700_000_000))
        XCTAssertEqual(multiline.formattedDuration(now: Date(timeIntervalSince1970: 1_700_000_003.4)), "3.4 s")

        let blankCommand = GatewayProcess(
            processId: "proc-empty",
            command: "  \n  ",
            status: "exited",
            exitCode: 0,
            startedEpoch: 1_700_000_000_000,
            exitedAt: 1_700_000_065_000,
            completionReason: nil,
            outputTail: ""
        )
        XCTAssertFalse(blankCommand.isRunning)
        XCTAssertFalse(blankCommand.isFailedOrNonZero)
        XCTAssertEqual(blankCommand.commandLine, "proc-empty")
        XCTAssertFalse(blankCommand.hasMultilineCommand)
        XCTAssertEqual(blankCommand.displayStatus, "exit 0")
        XCTAssertEqual(blankCommand.startedDate, Date(timeIntervalSince1970: 1_700_000_000))
        XCTAssertEqual(blankCommand.formattedDuration, "1m 5s")

        let failed = GatewayProcess(
            processId: "proc-fail",
            command: "npm test\n",
            status: "exited",
            exitCode: 2,
            startedEpoch: 1_700_000_000,
            exitedAt: 1_700_003_720,
            completionReason: nil,
            outputTail: "failed"
        )
        XCTAssertFalse(failed.hasMultilineCommand)
        XCTAssertTrue(failed.isFailedOrNonZero)
        XCTAssertEqual(failed.displayStatus, "exit 2")
        XCTAssertEqual(failed.formattedDuration, "1h 2m")

        let stopped = GatewayProcess(
            processId: "proc-stop",
            command: "sleep 100",
            status: "killed",
            exitCode: nil,
            startedEpoch: 1_700_000_000,
            exitedAt: 1_700_000_000.42,
            completionReason: "killed",
            outputTail: ""
        )
        XCTAssertFalse(stopped.isFailedOrNonZero)
        XCTAssertEqual(stopped.displayStatus, "Stopped")
        XCTAssertEqual(stopped.formattedDuration, "420 ms")

        let completed = GatewayProcess(
            processId: "proc-done",
            command: "echo ok",
            status: "exited",
            exitCode: nil,
            startedEpoch: nil,
            exitedAt: nil,
            completionReason: nil,
            outputTail: "ok"
        )
        XCTAssertEqual(completed.displayStatus, "Completed")
        XCTAssertNil(completed.startedDate)
        XCTAssertNil(completed.formattedDuration)
    }

    func testActivityPaneRunningSummary() async {
        var pane = ActivityPane()
        XCTAssertNil(pane.runningSummary)

        pane.processes = .loaded([FakeGatewayClient.process("done", running: false)])
        pane.subagents = [SubagentRow(id: "s1", goal: "done", status: "completed")]
        XCTAssertNil(pane.runningSummary)

        pane.processes = .loaded([FakeGatewayClient.process("p1", running: true), FakeGatewayClient.process("done", running: false)])
        XCTAssertEqual(pane.runningSummary, "1 process running")

        pane.subagents = [SubagentRow(id: "s1", goal: "g1", status: "running"), SubagentRow(id: "s2", goal: "g2", status: "completed")]
        XCTAssertEqual(pane.runningSummary, "1 process · 1 agent running")

        pane.processes = .loaded([FakeGatewayClient.process("p1"), FakeGatewayClient.process("p2")])
        pane.subagents.append(SubagentRow(id: "s3", goal: "g3", status: "queued"))
        XCTAssertEqual(pane.runningSummary, "2 processes · 2 agents running")
    }
}
