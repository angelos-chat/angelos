import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The model's Phase 2 flows and the split workspace, driven through a recording client double:
/// close/reopen ordering, focus targeting, drafts, preferences, confirmed session actions,
/// gateway search, projects, context breakdown.
@MainActor
final class WorkspaceModelTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String) -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "ws://127.0.0.1:1/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    /// Poll `condition` on the main actor (2 s budget).
    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connectedGateway(_ id: String) async throws {
        try model.addGateway(gateway(id))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) sidebar") { model.sidebar[id] != nil }
    }

    private func open(_ sessionId: String, on gatewayId: String = "g1") async -> SessionRef {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        model.openSession(gatewayId: gatewayId, sessionId: sessionId, profile: "default", title: sessionId.uppercased())
        await eventually("\(sessionId) loaded") { model.sessions[ref]?.historyLoaded == true }
        return ref
    }

    private func tabId(_ ref: SessionRef) -> UUID {
        model.tabs.first { $0.ref == ref }!.id
    }

    private func texts(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in
            if case .message(let m) = entry { return m.text } else { return nil }
        } ?? []
    }

    // MARK: Close / reopen

    func testAReopenWaitsForTheDetachOfTheTabJustClosed() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        fake.closeDelay = .milliseconds(150)
        model.closeTab(tabId(ref))
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("reopened") { fake.calls("resumeSession").count == 2 }
        let order = fake.calls.filter { $0.hasPrefix("closeSession") || $0.hasPrefix("resumeSession") }
        XCTAssertEqual(order, ["resumeSession g1 s1", "closeSession g1 s1", "resumeSession g1 s1"],
                       "the detach is sent before the reopen's attach")
        await eventually("reopen loaded") { model.sessions[ref]?.historyLoaded == true }
    }

    func testRepeatedCloseAndReopenKeepsTheOrderAndOneTab() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        fake.closeDelay = .milliseconds(20)
        for _ in 0..<3 {
            model.closeTab(tabId(ref))
            model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        }
        await eventually("reopened") { fake.calls("resumeSession").count == 2 }
        try await Task.sleep(for: .milliseconds(100))
        let order = fake.calls.filter { $0.hasPrefix("closeSession") || $0.hasPrefix("resumeSession") }.map { $0.prefix(6) }
        XCTAssertEqual(order, ["resume", "closeS", "closeS", "closeS", "resume"],
                       "every detach goes out before the one attach of the newest open; superseded opens attach nothing")
        XCTAssertEqual(model.tabs.filter { $0.ref == ref }.count, 1)
        await eventually("loaded") { model.sessions[ref]?.historyLoaded == true }
    }

    func testASnapshotLandingAfterItsTabClosedDoesNotRecreateTheSession() async throws {
        try await connectedGateway("g1")
        fake.resumeDelay = .milliseconds(100)
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("resume sent") { !fake.calls("resumeSession").isEmpty }
        model.closeTab(tabId(ref))
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertNil(model.sessions[ref], "the late snapshot is dropped")
        XCTAssertTrue(model.tabs.isEmpty)
    }

    /// A resync's snapshot that lands after the tab closed and reopened belongs to the old open:
    /// it must not overwrite the reopened session's newer snapshot.
    func testALateResyncSnapshotDoesNotLandInTheReopenedSession() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        fake.resumeText = "stale"
        fake.resumeDelay = .milliseconds(300)
        let resync = Task { await model.resync(ref) }
        await eventually("resync sent") { fake.calls("resumeSession").count == 2 }
        model.closeTab(tabId(ref))
        fake.resumeText = "fresh"
        fake.resumeDelay = .milliseconds(20)
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("reopened") { self.texts(ref) == ["fresh"] }
        await resync.value
        XCTAssertEqual(texts(ref), ["fresh"], "the late snapshot of the closed open is dropped")
    }

    // MARK: Split workspace

    func testTheSplitPaneTakesFocusAndCommandsTargetTheFocusedPane() async throws {
        try await connectedGateway("g1")
        let a = await open("s1")
        let b = await open("s2")
        XCTAssertEqual(model.selectedTab?.ref, b)
        model.openInSplit(tabId(a))
        XCTAssertEqual(model.splitTab?.ref, a)
        XCTAssertEqual(model.focusedTab?.ref, a, "the pane just opened is focused")

        await model.interruptFocused()
        model.focus(.primary)
        await model.interruptFocused()
        XCTAssertEqual(fake.calls("interrupt"), ["interrupt g1 s1", "interrupt g1 s2"], "⌘. stops the focused pane only")

        model.focus(.secondary)
        model.perform(.insertCommand("/compress"))
        XCTAssertEqual(model.draft(for: tabId(a)), "/compress ")
        XCTAssertEqual(model.draft(for: tabId(b)), "", "the other pane's composer is untouched")
        XCTAssertEqual(model.composerFocusRequest, tabId(a))

        model.select(tabId(a))
        XCTAssertEqual(model.selectedTab?.ref, a, "selecting the split tab swaps the panes")
        XCTAssertEqual(model.splitTab?.ref, b)

        model.closeTab(tabId(b))
        XCTAssertNil(model.splitTabId, "closing the split tab closes the split")
        XCTAssertEqual(model.focusedPane, .primary)
        let c = await open("s3")
        model.openInSplit(tabId(a))
        XCTAssertEqual(model.selectedTab?.ref, c)
        model.closeTab(tabId(c))
        XCTAssertEqual(model.selectedTab?.ref, a, "closing the primary tab promotes the split one")
        XCTAssertNil(model.splitTabId)
    }

    func testRemovingAGatewayClearsItsPanes() async throws {
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        let a = await open("s1", on: "g1")
        _ = await open("s9", on: "g2")
        model.openInSplit(tabId(a))
        try model.removeGateway(id: "g1")
        XCTAssertNil(model.splitTabId)
        XCTAssertEqual(model.tabs.map(\.gatewayId), ["g2"])
        XCTAssertEqual(model.focusedTab?.gatewayId, "g2")
    }

    /// Removing the gateway of the primary pane: the split tab becomes the primary one, and no
    /// split points at the removed tab (P2-4).
    func testRemovingThePrimaryPanesGatewayPromotesTheSplitTab() async throws {
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        let a = await open("s1", on: "g1")
        let b = await open("s9", on: "g2")
        model.select(tabId(a))
        model.openInSplit(tabId(b))
        XCTAssertEqual(model.focusedTab?.ref, b)
        try model.removeGateway(id: "g1")
        XCTAssertNil(model.splitTabId, "no split left pointing at a removed tab")
        XCTAssertEqual(model.selectedTab?.ref, b)
        XCTAssertEqual(model.focusedPane, .primary)
        XCTAssertEqual(model.focusedTab?.ref, b, "⌘W, ⌘. and the Session menu have a target")
        model.focus(.secondary)
        XCTAssertEqual(model.focusedPane, .primary, "there is no secondary pane to focus")
    }

    func testDraftsSurviveSwitchingTabsAndGoWithTheirTab() async throws {
        try await connectedGateway("g1")
        let a = await open("s1")
        let b = await open("s2")
        model.setDraft("half a thought", for: tabId(a))
        model.select(tabId(b))
        model.select(tabId(a))
        XCTAssertEqual(model.draft(for: tabId(a)), "half a thought")
        let closed = tabId(a)
        model.closeTab(closed)
        XCTAssertEqual(model.draft(for: closed), "")
        model.setDraft("ignored", for: closed)
        XCTAssertEqual(model.draft(for: closed), "", "no draft for a closed tab")
    }

    func testWorkspacePreferencesPersistAndHoldNoGatewayData() async throws {
        model.setInspectorVisible(true)
        model.setSidebarGrouping(.project)
        let reopened = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: FakeGatewayClient(), defaults: defaults)
        XCTAssertEqual(reopened.preferences, WorkspacePreferences(inspectorVisible: true, sidebarGrouping: .project))
        let stored = try XCTUnwrap(defaults.data(forKey: WorkspacePreferences.defaultsKey))
        let keys = try XCTUnwrap(JSONSerialization.jsonObject(with: stored) as? [String: Any]).keys.sorted()
        // `selectedBot` (a `gateway::profile` key, desktop's `selected-roster-bot-v1`) joins once a
        // bot is selected (`Batch5Tests`).
        XCTAssertEqual(keys, ["inspectorVisible", "railPane", "sidebarExpanded", "sidebarGrouping", "sidebarMode", "sidebarShowsAllGateways"],
                       "layout choices only")
        reopened.shutdown()
    }

    // MARK: Session actions

    func testDestructiveActionsWaitForConfirmation() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let target = try XCTUnwrap(model.focusedTarget)
        XCTAssertEqual(target.title, "S1")
        model.perform(.deleteSession)
        let pending = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertTrue(pending.isDestructive)
        XCTAssertEqual(pending.heading, "Delete “S1”?")
        XCTAssertTrue(fake.calls("deleteSession").isEmpty, "nothing is deleted before the user confirms")
        model.perform(.compressSession)
        model.perform(.undoTurn)
        XCTAssertTrue(fake.calls("compressSession").isEmpty && fake.calls("undoTurns").isEmpty)

        model.requestConfirmation(.deleteSession(target))
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertNil(model.pendingConfirmation)
        XCTAssertEqual(fake.calls("deleteSession"), ["deleteSession s1"])
        XCTAssertNil(model.sessions[ref])
        XCTAssertTrue(model.tabs.isEmpty, "a deleted session's tabs close")
        XCTAssertEqual(model.lastNotice, "Deleted “S1”.")
    }

    /// Deleted from another window first: the owner says it is already absent, which is still the
    /// outcome asked for: the tabs close and the row goes, with a notice saying so (P2-5).
    func testDeletingASessionAlreadyGoneClosesItsTabsAndRow() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                   sessions: [FakeGatewayClient.summary("s1", title: "Gone")], error: nil)]
        try await connectedGateway("g1")
        let ref = await open("s1")
        fake.deleteAbsent = true
        await model.delete(model.target(ref, profile: "default", title: "Gone"))
        XCTAssertNil(model.lastError)
        XCTAssertTrue(model.tabs.isEmpty)
        XCTAssertEqual(model.sidebar["g1"]?.first?.sessions.count, 0)
        // The resumed snapshot's title (S1) takes precedence over the stale sidebar fallback.
        XCTAssertEqual(model.lastNotice, "“S1” was already deleted on the gateway.")
    }

    func testRenameUpdatesTheTabAndTheRowAndReportsFailures() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                   sessions: [FakeGatewayClient.summary("s1", title: "Old")], error: nil)]
        try await connectedGateway("g1")
        let ref = await open("s1")
        let target = model.target(ref, profile: "default", title: "Old")
        let ok = await model.rename(target, to: "  New name ")
        XCTAssertTrue(ok)
        XCTAssertEqual(fake.calls("renameSession"), ["renameSession s1 New name"])
        XCTAssertEqual(model.sessions[ref]?.title, "New name")
        XCTAssertEqual(model.sidebar["g1"]?.first?.sessions.first?.title, "New name")

        fake.fail["renameSession"] = .Refused(reason: "revision_conflict", message: "x")
        let failed = await model.commitRename(.session(model.target(ref, profile: "default", title: nil)), to: "Again")
        XCTAssertFalse(failed, "the sheet stays open")
        XCTAssertEqual(model.lastError, "Someone else changed this session first. Try again.")
        XCTAssertTrue(model.busySessions.isEmpty)
    }

    func testArchiveRemovesTheRowAndRestoreFromSearchClearsTheBadge() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                   sessions: [FakeGatewayClient.summary("s1", title: "Plan")], error: nil)]
        fake.searchHits["g1/default"] = [FakeGatewayClient.hit("s1", title: "Plan", archived: true)]
        try await connectedGateway("g1")
        let target = model.target(SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default", title: "Plan")
        await model.setArchived(target, true)
        XCTAssertEqual(model.sidebar["g1"]?.first?.sessions.count, 0)
        XCTAssertEqual(model.lastNotice, "Archived “Plan”.")
        model.search("plan")
        await eventually("search") { model.searchResults["g1"]?.value != nil }
        await model.setArchived(target, false)
        XCTAssertEqual(model.searchResults["g1"]?.value?.first?.archived, false)
        XCTAssertEqual(fake.calls("setSessionArchived"), ["setSessionArchived s1 true", "setSessionArchived s1 false"])
    }

    func testBranchOpensTheBranchInANewTab() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        await model.branch(model.focusedTarget!, throughRowId: 41)
        XCTAssertEqual(fake.calls("branchSession"), ["branchSession s1 through=41"])
        XCTAssertEqual(model.selectedTab?.sessionId, "branch-1")
        XCTAssertEqual(model.tabs.count, 2)
        XCTAssertNotNil(model.sessions[ref], "the parent stays open")
    }

    func testUndoPutsTheMessageBackInTheComposerAndReloads() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        model.requestConfirmation(.undo(model.focusedTarget!))
        await model.confirm(model.pendingConfirmation!)
        XCTAssertEqual(fake.calls("undoTurns"), ["undoTurns s1 1"])
        XCTAssertEqual(fake.calls("resumeSession").count, 2, "the transcript is reloaded from the owner")
        XCTAssertEqual(model.draft(for: tabId(ref)), "the undone message")
        XCTAssertEqual(model.composerFocusRequest, tabId(ref))

        fake.rewound = RewindOutcome(status: "nothing", rewoundCount: 0, targetText: nil, targetMessageId: nil)
        await model.undo(model.focusedTarget!)
        XCTAssertEqual(model.lastNotice, "Nothing to undo: the session has no user turn yet.")
        XCTAssertEqual(fake.calls("resumeSession").count, 2, "nothing changed, nothing reloaded")
    }

    func testRewindAndCompressNameTheirTargets() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let row = model.sessions[ref]?.entries.compactMap { entry -> Int64? in
            if case .message(let m) = entry { return m.rowId } else { return nil }
        }.first
        XCTAssertEqual(row, 41, "snapshot rows carry their durable id")
        model.requestConfirmation(.rewind(model.focusedTarget!, rowId: 41, preview: "hello"))
        XCTAssertTrue(model.pendingConfirmation?.message.contains("“hello”") == true)
        await model.confirm(model.pendingConfirmation!)
        model.requestConfirmation(.compress(model.focusedTarget!))
        XCTAssertTrue(model.pendingConfirmation?.acceptsFocus == true)
        await model.confirm(model.pendingConfirmation!, focus: " the API ")
        XCTAssertEqual(fake.calls("rewindSession"), ["rewindSession s1 41"])
        XCTAssertEqual(fake.calls("compressSession"), ["compressSession s1 focus=the API"])
    }

    // MARK: Search

    func testSearchAsksEveryGatewayProfileAndShowsAFailureWithRetry() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil),
                                  ProfileSessions(profile: FakeGatewayClient.profile("work"), sessions: [], error: nil)]
        fake.searchHits["g1/default"] = [FakeGatewayClient.hit("old", lastActive: 10)]
        fake.searchHits["g1/work"] = [FakeGatewayClient.hit("new", profile: "work", lastActive: 99)]
        fake.searchFailures["g2"] = .Unavailable(message: "Search reads the gateway's REST API")
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        model.search("deploy")
        XCTAssertEqual(Array(model.searchResults.keys), ["g1"], "the gateway the switch picked alone")
        model.setSidebarShowsAllGateways(true)
        model.search("deploy")
        XCTAssertTrue(model.searchResults["g1"]?.isLoading == true, "loading at once")
        await eventually("results") { model.searchResults["g1"]?.value != nil && model.searchResults["g2"]?.error != nil }
        XCTAssertEqual(model.searchResults["g1"]?.value?.map(\.sessionId), ["new", "old"], "newest first across profiles")
        XCTAssertEqual(Set(fake.calls("searchSessions g1")), ["searchSessions g1 default deploy", "searchSessions g1 work deploy"])

        fake.searchFailures["g2"] = nil
        model.retrySearch(gatewayId: "g2")
        await eventually("retried") { model.searchResults["g2"]?.value != nil }
        XCTAssertEqual(model.searchResults["g2"]?.value?.count, 0, "an empty result, not an error")

        model.search("  ")
        XCTAssertTrue(model.searchResults.isEmpty)
        XCTAssertFalse(model.isSearching)
    }

    // MARK: Projects

    private func node(_ id: String, label: String, path: String?, sessions: [String], noProject: Bool = false) -> ProjectNode {
        ProjectNode(id: id, label: label, path: path, color: nil, icon: nil, isAuto: false, isNoProject: noProject,
                    sessionCount: UInt32(sessions.count), lastActive: nil, sessionIds: sessions)
    }

    func testSessionsGroupByProjectInTheTreesOrder() async {
        let rows = ["a", "b", "c", "d"].map { FakeGatewayClient.summary($0) }
        let tree = ProjectTree(projects: [node("p1", label: "API", path: "/srv/api", sessions: ["c", "a"]),
                                          node("p2", label: "Empty", path: "/srv/e", sessions: []),
                                          node("home", label: "Home", path: nil, sessions: ["d"], noProject: true)], activeId: "p1")
        let groups = ProjectGroup.group(rows, by: tree)
        XCTAssertEqual(groups.map(\.title), ["API", "Empty", "No Project"])
        XCTAssertEqual(groups[0].sessions.map(\.sessionId), ["a", "c"], "listing order kept inside a project")
        XCTAssertEqual(groups[2].sessions.map(\.sessionId), ["b", "d"], "everything else lands outside any project")
    }

    /// The live case: the project's newest chat is in neither of the sidebar's feeds (open nowhere,
    /// never ended). The project's own chats list it, and a chat the sidebar also holds takes the
    /// sidebar's live state (running, a newer title and activity).
    func testAProjectsOwnChatsGroupUnderItWithTheSidebarsLiveState() async {
        var listed = FakeGatewayClient.summary("listed", title: "Listed")
        listed.updatedAt = 3000
        listed.running = true
        var stale = FakeGatewayClient.summary("listed", title: "Old title")
        stale.updatedAt = 1000
        let retired = FakeGatewayClient.summary("retired", title: "Price per mail")
        let rows = [listed, FakeGatewayClient.summary("x")]
        let tree = ProjectTree(projects: [node("p1", label: "Backend", path: "/srv/b", sessions: ["retired", "listed"]),
                                          node("home", label: "Home", path: nil, sessions: ["x"], noProject: true)], activeId: nil)
        XCTAssertEqual(ProjectGroup.group(rows, by: tree)[0].sessions.map(\.sessionId), ["listed"], "the sidebar's rows alone lose it")

        let page = ProjectSessionsPage(sessions: [retired, stale], nextCursor: nil, hasMore: false)
        let groups = ProjectGroup.group(rows, by: tree, pages: ["p1": page])
        XCTAssertEqual(groups.map(\.title), ["Backend", "No Project"])
        XCTAssertEqual(groups[0].sessions.map(\.sessionId), ["listed", "retired"], "last activity first")
        XCTAssertEqual(groups[0].sessions[0].title, "Listed")
        XCTAssertEqual(groups[0].sessions[0].updatedAt, 3000)
        XCTAssertTrue(groups[0].sessions[0].running)
        XCTAssertEqual(groups[0].chatCount, 2, "the tree's count")
        XCTAssertEqual(groups[1].sessions.map(\.sessionId), ["x"])
    }

    /// A project on screen reads its own chats a page at a time, again with the tree (room for all
    /// it holds), not while off screen; a gateway that cannot page them keeps the sidebar's rows.
    func testAShownProjectReadsItsOwnChatsAPageAtATime() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                  sessions: [FakeGatewayClient.summary("listed", title: "Listed"),
                                                             FakeGatewayClient.summary("site-chat")], error: nil)]
        fake.projectTrees["g1/default"] = ProjectTree(projects: [node("p1", label: "Backend", path: "/srv/b", sessions: ["retired", "listed", "older"]),
                                                                 node("p2", label: "Site", path: "/srv/site", sessions: ["site-chat"])], activeId: nil)
        var retired = FakeGatewayClient.summary("retired", title: "Price per mail")
        retired.updatedAt = 5000
        var older = FakeGatewayClient.summary("older", title: "Older chat")
        older.updatedAt = 100
        fake.projectChats["g1/default/p1"] = [retired, FakeGatewayClient.summary("listed", title: "Listed"), older]
        try await connectedGateway("g1")
        await model.refreshProjectTree(scope)
        func group(_ id: String) -> ProjectGroup? {
            model.projectGroups(scope, sessions: model.projectSessions(scope))?.first { $0.id == id }
        }
        XCTAssertEqual(group("p1")?.sessions.map(\.sessionId), ["listed"], "not on screen yet: the sidebar's rows")

        let p1 = ProjectRef(scope: scope, projectId: "p1")
        await model.showProject(p1)
        XCTAssertEqual(group("p1")?.sessions.map(\.sessionId), ["retired", "listed"])
        XCTAssertEqual(group("p1")?.hasMore, true)
        await model.loadOlderProjectSessions(p1)
        XCTAssertEqual(group("p1")?.sessions.map(\.sessionId), ["retired", "listed", "older"])
        XCTAssertEqual(group("p1")?.hasMore, false)
        XCTAssertEqual(fake.calls("projectSessions"), ["projectSessions p1 - -", "projectSessions p1 2 -"])

        await model.refreshProjectTree(scope)
        XCTAssertEqual(fake.calls("projectSessions").last, "projectSessions p1 - 25", "read again with room for all it holds")
        XCTAssertEqual(group("p1")?.sessions.map(\.sessionId), ["retired", "listed", "older"])

        model.hideProject(p1)
        await model.refreshProjectTree(scope)
        XCTAssertEqual(fake.calls("projectSessions").count, 3, "off screen: not read")
        await model.showProject(p1)
        XCTAssertEqual(fake.calls("projectSessions").count, 4, "read when it shows again")

        await model.showProject(ProjectRef(scope: scope, projectId: "p2"))
        XCTAssertEqual(fake.calls("projectSessions").last, "projectSessions p2 - -")
        XCTAssertEqual(group("p2")?.sessions.map(\.sessionId), ["site-chat"], "a gateway that cannot page it keeps the sidebar's rows")
    }

    /// The core's list rules, wired: "Load older" during a read sends nothing; a refresh during
    /// "Load older" goes out at once and the older page, answering last, is dropped; a
    /// `sessions.changed` re-reads a shown project although the sidebar is not in Projects mode; a
    /// refused cursor reads the first page again, sized to what is held, and paging works after.
    func testProjectReadsNeverLandOutOfOrderAndARefusedCursorRecovers() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        let p1 = ProjectRef(scope: scope, projectId: "p1")
        fake.projectTrees["g1/default"] = ProjectTree(projects: [node("p1", label: "Backend", path: "/srv/b", sessions: [])], activeId: nil)
        func chat(_ id: String, _ updated: UInt64) -> SessionSummary {
            var row = FakeGatewayClient.summary(id)
            row.updatedAt = updated
            return row
        }
        fake.projectChats["g1/default/p1"] = [chat("c", 300), chat("b", 200), chat("a", 100)]
        try await connectedGateway("g1")
        await model.refreshProjectTree(scope)
        func ids() -> [String]? {
            model.projectGroups(scope, sessions: model.projectSessions(scope))?.first { $0.id == "p1" }?.sessions.map(\.sessionId)
        }
        func reads() -> [String] { fake.calls("projectSessions") }

        // Load older while the first read is on its way: nothing is sent.
        let first = FakeGatewayClient.ReadGate()
        fake.projectSessionsGates = [first]
        let shown = Task { await model.showProject(p1) }
        await eventually("the first read") { first.isWaiting }
        await model.loadOlderProjectSessions(p1)
        XCTAssertEqual(reads().count, 1)
        first.open()
        await shown.value
        XCTAssertEqual(ids(), ["c", "b"])

        // A refresh during Load older goes out at once; the older page, answering last, is dropped.
        let older = FakeGatewayClient.ReadGate()
        fake.projectSessionsGates = [older]
        let olderRead = Task { await model.loadOlderProjectSessions(p1) }
        await eventually("the older read") { older.isWaiting }
        fake.projectChats["g1/default/p1"] = [chat("d", 400), chat("c", 300), chat("b", 200)]
        model.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        await eventually("the refresh after sessions.changed") { ids() == ["d", "c", "b"] }
        older.open()
        await olderRead.value
        XCTAssertEqual(ids(), ["d", "c", "b"], "the superseded older page is not appended")
        XCTAssertEqual(reads(), ["projectSessions p1 - -", "projectSessions p1 2 -", "projectSessions p1 - 25"])

        // A refused cursor: the first page is read again, sized to what is held; then paging works.
        fake.projectChats["g1/default/p1"] = (1...30).map { chat("c\($0)", UInt64(1000 - $0)) }
        await model.refreshProjectTree(scope)
        XCTAssertEqual(ids()?.count, 25)
        fake.refusedCursors = ["25"]
        await model.loadOlderProjectSessions(p1)
        XCTAssertEqual(Array(reads().suffix(2)), ["projectSessions p1 25 -", "projectSessions p1 - 25"])
        fake.refusedCursors = []
        await model.loadOlderProjectSessions(p1)
        XCTAssertEqual(ids()?.count, 27, "the fake's page is 2")
    }

    /// Concurrent `projectListsMoved` calls commit the first read's generation on the main actor
    /// before spawning tasks, so the second call queues behind the first instead of firing a
    /// duplicate read with the same generation.
    func testConcurrentProjectListsMovedQueuesBehindTheFirstRead() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        let p1 = ProjectRef(scope: scope, projectId: "p1")
        fake.projectTrees["g1/default"] = ProjectTree(projects: [node("p1", label: "Backend", path: "/srv/b", sessions: [])], activeId: nil)
        fake.projectChats["g1/default/p1"] = [FakeGatewayClient.summary("c"), FakeGatewayClient.summary("b")]
        try await connectedGateway("g1")
        await model.refreshProjectTree(scope)
        await model.showProject(p1)
        let before = fake.calls("projectSessions").count

        let first = FakeGatewayClient.ReadGate()
        fake.projectSessionsGates = [first]
        let move1 = Task { await model.projectListsMoved(gatewayId: "g1") }
        let move2 = Task { await model.projectListsMoved(gatewayId: "g1") }
        await eventually("the first move's read") { first.isWaiting }
        try? await Task.sleep(for: .milliseconds(20))
        XCTAssertEqual(fake.calls("projectSessions").count, before + 1, "second concurrent move queues instead of firing a duplicate read")
        XCTAssertTrue(model.projectList(p1).refreshQueued)
        first.open()
        await move1.value
        await move2.value
        XCTAssertEqual(fake.calls("projectSessions").count, before + 2, "the queued refresh runs once the first settles")
    }

    func testProjectOperationsRefreshTheTreeAndNewSessionsStartInTheProjectFolder() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        fake.projectTrees["g1/default"] = ProjectTree(projects: [node("p1", label: "API", path: "/srv/api", sessions: []),
                                                                 node("home", label: "Home", path: nil, sessions: [], noProject: true)], activeId: nil)
        try await connectedGateway("g1")
        model.setSidebarGrouping(.project)
        await eventually("tree") { model.projectTrees[scope]?.value != nil }
        XCTAssertEqual(model.moveTargets(scope).map(\.id), ["p1"], "only stored projects with a folder")

        let created = await model.createProject(scope, name: "Docs", folder: "/srv/docs", makeActive: true)
        XCTAssertTrue(created)
        XCTAssertEqual(fake.calls("createProject"), ["createProject Docs /srv/docs active=true"])
        await model.setActiveProject(scope, projectId: "p1")
        _ = await model.renameProject(scope, projectId: "p1", name: "API v2")
        model.requestConfirmation(.deleteProject(scope, projectId: "p1", name: "API v2"))
        XCTAssertTrue(fake.calls("deleteProject").isEmpty)
        await model.confirm(model.pendingConfirmation!)
        XCTAssertEqual(fake.calls("deleteProject"), ["deleteProject p1"])
        XCTAssertGreaterThanOrEqual(fake.calls("projectTree").count, 5, "each operation re-reads the tree")

        let ref = await open("s1")
        await model.move(model.target(ref, profile: "default", title: nil), to: model.moveTargets(scope)[0])
        XCTAssertEqual(fake.calls("moveSessionToFolder"), ["moveSessionToFolder s1 /srv/api"])

        model.newSession(in: model.moveTargets(scope)[0], scope: scope)
        await model.submit("hi", in: model.selectedTabId!)
        XCTAssertEqual(fake.calls("createSession"), ["createSession g1 default cwd=/srv/api"])
    }

    func testDetectedReposAreOfferedOnceAddedOnRequestAndTurnedDownReposStayGone() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        fake.storedProjects["default"] = [ProjectInfo(id: "p1", name: "API", primaryPath: "/w/api", archived: false, folders: ["/w/api"])]
        fake.discovered = [
            DiscoveredRepo(root: "/w/api", label: "api", sessions: 3, lastActive: 10),
            DiscoveredRepo(root: "/w/site", label: "site", sessions: 1, lastActive: 30),
            DiscoveredRepo(root: "/w/old", label: "old", sessions: 0, lastActive: nil),
            DiscoveredRepo(root: "/w/lab", label: "", sessions: 2, lastActive: 20),
        ]
        try await connectedGateway("g1")
        model.setSidebarGrouping(.project)
        await eventually("repos offered") { model.repoSuggestions[scope] != nil }
        XCTAssertEqual(model.repoSuggestions[scope]?.map(\.root), ["/w/site", "/w/lab", "/w/old"], "a repo a project holds is not offered; newest first")
        XCTAssertEqual(fake.calls("discoverRepos"), ["discoverRepos default true"])

        let site = model.repoSuggestions[scope]![0], lab = model.repoSuggestions[scope]![1], old = model.repoSuggestions[scope]![2]
        let made = await model.addRepoProjects(scope, chosen: [site, lab], skipped: [old])
        XCTAssertEqual(made, 2)
        XCTAssertEqual(fake.calls("createProject"), ["createProject site /w/site active=false", "createProject lab /w/lab active=false"],
                       "an empty label falls back to the folder's name")
        XCTAssertEqual(model.dismissedRepoRoots(scope), ["/w/old"])
        XCTAssertEqual(model.repoSuggestions[scope]?.map(\.root), [], "the turned-down repo stays gone")
        await model.scanRepos(scope)
        XCTAssertFalse(model.repoSuggestions[scope]!.contains { $0.root == "/w/old" }, "even after a new scan")
    }

    func testProjectFoldersCanBeRemovedAndMadePrimaryAndProjectsArchivedAndRestored() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        fake.projectTrees["g1/default"] = ProjectTree(projects: [node("p1", label: "API", path: "/srv/api", sessions: [])], activeId: nil)
        fake.storedProjects["default"] = [ProjectInfo(id: "p1", name: "API", primaryPath: "/srv/api", archived: false,
                                                     folders: ["/srv/api", "/srv/typo", "/srv/docs"])]
        try await connectedGateway("g1")
        model.setSidebarGrouping(.project)
        await eventually("stored projects") { model.storedProject(scope, id: "p1") != nil }

        await model.removeProjectFolder(scope, projectId: "p1", path: "/srv/typo")
        XCTAssertEqual(model.storedProject(scope, id: "p1")?.folders, ["/srv/api", "/srv/docs"], "a mistyped folder can be taken out")
        await model.setPrimaryProjectFolder(scope, projectId: "p1", path: "/srv/docs")
        XCTAssertEqual(model.storedProject(scope, id: "p1")?.primaryPath, "/srv/docs")
        XCTAssertEqual(fake.calls("removeProjectFolder"), ["removeProjectFolder p1 /srv/typo"])
        XCTAssertEqual(fake.calls("setProjectPrimaryFolder"), ["setProjectPrimaryFolder p1 /srv/docs"])

        await model.setProjectArchived(scope, projectId: "p1", name: "API", archived: true)
        XCTAssertEqual(model.archivedProjects(scope).map(\.id), ["p1"], "listed for Restore")
        XCTAssertEqual(model.lastNotice, "Archived the project “API”. Restore it from Archived Projects.")
        await model.setProjectArchived(scope, projectId: "p1", name: "API", archived: false)
        XCTAssertTrue(model.archivedProjects(scope).isEmpty)
        XCTAssertEqual(fake.calls("setProjectArchived"), ["setProjectArchived p1 true", "setProjectArchived p1 false"])

        fake.fail["removeProjectFolder"] = .Rpc(code: 5062, message: "no such project")
        await model.removeProjectFolder(scope, projectId: "p1", path: "/srv/docs")
        XCTAssertNotNil(model.lastError)
        XCTAssertEqual(model.storedProject(scope, id: "p1")?.folders, ["/srv/api", "/srv/docs"], "a refused edit changes nothing")
    }

    func testReturnConfirmsOnlyNonDestructiveActions() async throws {
        let t = SessionTarget(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default", title: "S1")
        XCTAssertFalse(PendingConfirmation(kind: .deleteSession(t)).returnConfirms)
        XCTAssertFalse(PendingConfirmation(kind: .undo(t)).returnConfirms)
        XCTAssertFalse(PendingConfirmation(kind: .deleteProject(ProfileScope(gatewayId: "g1", profile: "default"), projectId: "p", name: "P")).returnConfirms)
        XCTAssertTrue(PendingConfirmation(kind: .compress(t)).returnConfirms)
    }

    func testAProjectsChangedEventRefreshesTheTree() async throws {
        try await connectedGateway("g1")
        let before = fake.calls("projectTree").count
        model.apply(.gateway(gatewayId: "g1", type: "projects.changed", payloadJson: "{}"))
        await eventually("refreshed") { fake.calls("projectTree").count > before }
    }

    // MARK: Context

    func testContextBreakdownLoadsAndAFailureCanBeRetried() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        fake.fail["contextBreakdown"] = .Timeout(method: "session.context_breakdown")
        await model.loadContextBreakdown(ref)
        XCTAssertEqual(model.contextBreakdowns[ref]?.error, "The gateway did not answer “session.context_breakdown” in time.")
        fake.fail["contextBreakdown"] = nil
        await model.loadContextBreakdown(ref)
        XCTAssertEqual(model.contextBreakdowns[ref]?.value?.contextUsed, 900)
        model.closeTab(tabId(ref))
        XCTAssertNil(model.contextBreakdowns[ref], "forgotten with the session")
    }
}
