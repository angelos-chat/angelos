import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
private final class RecordingKanbanDeliverer: NotificationDelivering, NoticePresentationAsking {
    private(set) var deliveredKanban: [KanbanNotificationPayload] = []
    private(set) var withdrawn: [String] = []
    private(set) var dockUpdates: [Int] = []
    private var activation: (@MainActor (NotificationTarget) -> Void)?
    private var presentation: (@MainActor (NotificationTarget, String) -> NoticePresentation)?

    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) { activation = handler }
    func setPresentationHandler(_ handler: @escaping @MainActor (NotificationTarget, String) -> NoticePresentation) { presentation = handler }
    func requestAuthorizationIfNeeded() {}
    func authorizationStatus() async -> NotificationAuthorizationStatus { .authorized }
    func deliver(_ payload: UserNotificationPayload) {}
    func deliverKanban(_ payload: KanbanNotificationPayload) { deliveredKanban.append(payload) }
    func withdraw(identifiers: [String]) { withdrawn += identifiers }
    func updateDock(pendingCount: Int, requestAttention: Bool) { dockUpdates.append(pendingCount) }
    func tapKanban(_ route: KanbanTaskRoute, sceneSessionId: String? = nil) { activation?(.kanban(route, sceneSessionId: sceneSessionId)) }
    func presentation(for route: KanbanTaskRoute, id: String = "") -> NoticePresentation? { presentation?(.kanban(route), id) }
}

/// Kanban K1–K3 on iOS/iPadOS (`KanbanModel.swift`, `HermesAppModel+Kanban.swift`): mirrors
/// Android's `KanbanTests.kt` plus iOS multi-gateway, backgrounding, and iPad multi-window rules.
@MainActor
final class KanbanTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var notices: RecordingKanbanDeliverer!
    private var model: HermesAppModel!
    private var nowMs: Int64 = 1_700_000_000_000

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-kanban-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        notices = RecordingKanbanDeliverer()
        let manager = try MultiGatewayManager(configDir: configDir.path)
        fake.pauseManager = manager
        model = HermesAppModel(
            manager: manager,
            client: fake,
            defaults: defaults,
            notifications: notices
        )
        model.kanbanTasks.clockMs = { [weak self] in self?.nowMs ?? 0 }
        model.kanbanTasks.pollInterval = .milliseconds(25)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    // MARK: - Pure Rules

    func testInProgressLanesFollowBoardProfilesThenOthersSortedThenUnassigned() async {
        let cards = [
            makeCard("a", status: "running", assignee: "reviewer"),
            makeCard("b", status: "running", assignee: "coder"),
            makeCard("c", status: "running", assignee: nil),
            makeCard("d", status: "running", assignee: "zeta"),
            makeCard("e", status: "running", assignee: "coder"),
            makeCard("f", status: "running", assignee: "alpha"),
            makeCard("g", status: "running", assignee: "   "),
        ]
        let lanes = KanbanRules.lanes(cards: cards, assignees: ["coder", "ops", "reviewer"])
        XCTAssertEqual(lanes.map(\.assignee), ["coder", "reviewer", "alpha", "zeta", nil])
        XCTAssertEqual(lanes[0].cards.map(\.id), ["b", "e"])
        XCTAssertEqual(lanes.last?.cards.map(\.id), ["c", "g"])
        XCTAssertFalse(lanes.contains { $0.assignee == "ops" }, "empty profile gets no lane")
        XCTAssertTrue(KanbanRules.lanes(cards: [], assignees: ["coder"]).isEmpty)
    }

    func testRunningCardTimerOpenRunTimerAndFormatting() async {
        let board = makeBoard(now: 10_000)
        let retried = makeCard("r", status: "running", startedAt: 9_000, currentRunStartedAt: 9_900)
        // Received at device 50 s; 7.5 s later gateway clock reads 10_007 -> 107 s elapsed.
        XCTAssertEqual(KanbanRules.runSeconds(card: retried, board: board, receivedAtMs: 50_000, nowMs: 57_500), 107)
        var firstRun = retried
        firstRun.currentRunStartedAt = nil
        XCTAssertEqual(KanbanRules.runSeconds(card: firstRun, board: board, receivedAtMs: 50_000, nowMs: 57_500), 1_007)
        var done = retried
        done.status = "done"
        XCTAssertNil(KanbanRules.runSeconds(card: done, board: board, receivedAtMs: 50_000, nowMs: 57_500))
        firstRun.startedAt = nil
        XCTAssertNil(KanbanRules.runSeconds(card: firstRun, board: board, receivedAtMs: 50_000, nowMs: 57_500))

        // Without gateway clock, falls back to device clock; never negative.
        var noClockBoard = board
        noClockBoard.now = nil
        XCTAssertEqual(KanbanRules.runSeconds(card: retried, board: noClockBoard, receivedAtMs: 0, nowMs: 10_000_000), 100)
        var futureStart = retried
        futureStart.currentRunStartedAt = 20_000
        XCTAssertEqual(KanbanRules.runSeconds(card: futureStart, board: board, receivedAtMs: 50_000, nowMs: 57_500), 0)

        XCTAssertEqual(KanbanRules.formatDuration(-5), "0:00")
        XCTAssertEqual(KanbanRules.formatDuration(107), "1:47")
        XCTAssertEqual(KanbanRules.formatDuration(3_599), "59:59")
        XCTAssertEqual(KanbanRules.formatDuration(3_600), "1:00:00")
        XCTAssertEqual(KanbanRules.formatDuration(100_000), "27:46:40")

        let openRun = KanbanRun(id: 1, profile: "coder", status: "running", outcome: nil, startedAt: 1_000, endedAt: nil, elapsedSeconds: nil, summary: nil, error: nil)
        XCTAssertEqual(KanbanRules.openRunSeconds(run: openRun, nowMs: 1_075_000), 75)
        XCTAssertEqual(KanbanRules.runOutcomeLabel(openRun), "Running")
        let closedRun = KanbanRun(id: 2, profile: "coder", status: "done", outcome: "completed", startedAt: 1_000, endedAt: 1_042, elapsedSeconds: 42, summary: "Done", error: nil)
        XCTAssertNil(KanbanRules.openRunSeconds(run: closedRun, nowMs: 1_075_000))
        XCTAssertEqual(KanbanRules.runOutcomeLabel(closedRun), "completed")

        XCTAssertEqual(KanbanRules.displayTitle("   ", fallback: "t_1"), "t_1")
        XCTAssertEqual(KanbanRules.displayTitle("Ship it", fallback: "t_1"), "Ship it")
        XCTAssertEqual(KanbanRules.linkedTitle(KanbanLinkedTask(id: "p1", title: nil, status: nil)), "p1")
        XCTAssertEqual(KanbanRules.statusLabel("running"), "In progress")
        XCTAssertEqual(KanbanRules.statusLabel("scheduled"), "Scheduled")
        XCTAssertEqual(KanbanRules.statusLabel("review"), "Review")
        XCTAssertEqual(KanbanRules.statusLabel("custom"), "custom")
        XCTAssertFalse(KanbanRules.formatFileSize(2_048).isEmpty)
    }

    func testDefaultColumnAndShownColumnRules() async {
        XCTAssertEqual(KanbanRules.defaultColumn(for: nil), "triage")
        XCTAssertEqual(KanbanRules.defaultColumn(for: makeBoard()), "triage")
        XCTAssertEqual(
            KanbanRules.defaultColumn(for: makeBoard(cards: [makeCard("x", status: "ready"), makeCard("y", status: "done")])),
            "ready"
        )
        XCTAssertEqual(
            KanbanRules.defaultColumn(for: makeBoard(cards: [makeCard("x", status: "todo"), makeCard("y", status: "running")])),
            "running"
        )
        var state = KanbanGatewayState(board: makeBoard(cards: [makeCard("x", status: "ready")]))
        XCTAssertEqual(state.shownColumn, "ready")
        state.column = "done"
        XCTAssertEqual(state.shownColumn, "done")
        state.column = "nonsense"
        XCTAssertEqual(state.shownColumn, "ready")
    }

    func testTabVisibilityFallbackGatewayResolutionAndPollingRules() async {
        XCTAssertTrue(KanbanRules.tabShown(availability: .available, connected: true, paused: false))
        XCTAssertFalse(KanbanRules.tabShown(availability: .available, connected: false, paused: false))
        XCTAssertFalse(KanbanRules.tabShown(availability: .available, connected: true, paused: true))
        for other: KanbanAvailability? in [.unknown, .missing, .noRest, nil] {
            XCTAssertFalse(KanbanRules.tabShown(availability: other, connected: true, paused: false))
        }

        // Tab hide only returns to Chats if Kanban was the selected tab.
        XCTAssertTrue(KanbanRules.shouldReturnToChats(selectedIsKanban: true, kanbanShown: false))
        XCTAssertFalse(KanbanRules.shouldReturnToChats(selectedIsKanban: true, kanbanShown: true))
        XCTAssertFalse(KanbanRules.shouldReturnToChats(selectedIsKanban: false, kanbanShown: false))

        // Gateway resolution: single gateway follows active; All Gateways respects scene pick, defaulting to active.
        XCTAssertEqual(KanbanRules.resolvedGatewayId(picked: "g2", available: ["g1", "g2"], activeId: "g1", showsAll: false), "g1")
        XCTAssertEqual(KanbanRules.resolvedGatewayId(picked: "g2", available: ["g1", "g2"], activeId: "g1", showsAll: true), "g2")
        XCTAssertEqual(KanbanRules.resolvedGatewayId(picked: nil, available: ["g1", "g2"], activeId: "g2", showsAll: true), "g2")
        XCTAssertEqual(KanbanRules.resolvedGatewayId(picked: "gone", available: ["g1", "g2"], activeId: "g3", showsAll: true), "g1")
        XCTAssertNil(KanbanRules.resolvedGatewayId(picked: "g1", available: [], activeId: "g1", showsAll: true))

        // Polling pauses on iPhone when a task covers the board, continues on iPad side-by-side.
        XCTAssertEqual(KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: "g1", sideBySide: false, hasOpenTask: false), "g1")
        XCTAssertNil(KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: "g1", sideBySide: false, hasOpenTask: true))
        XCTAssertEqual(KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: "g1", sideBySide: true, hasOpenTask: true), "g1")
        XCTAssertNil(KanbanRules.polledGatewayId(paneVisible: false, resolvedGatewayId: "g1", sideBySide: true, hasOpenTask: false))
    }

    // MARK: - Discovery, Reads & 404 Recovery

    func testConnectedGatewayWithPluginShowsKanbanAndReadsBoard() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("plugin probed") { self.model.isKanbanShown("g1") }

        XCTAssertTrue(model.isKanbanTabShown)
        XCTAssertEqual(model.kanbanState(for: "g1").boards.map(\.slug), ["default", "research"])
        XCTAssertEqual(fake.calls("kanbanBoards "), ["kanbanBoards g1"])

        await model.refreshKanbanBoard(gatewayId: "g1", manual: true)
        let state = model.kanbanState(for: "g1")
        XCTAssertEqual(fake.calls("kanbanBoard "), ["kanbanBoard g1 default"])
        XCTAssertEqual(state.board?.columns.map(\.key), KanbanRules.columns)
        XCTAssertEqual(state.shownColumn, "running")
        XCTAssertEqual(state.boardReceivedAtMs, nowMs)
        XCTAssertFalse(state.refreshing)
        XCTAssertNil(state.error)
        XCTAssertEqual(fake.calls("kanbanBoards ").count, 2, "manual refresh re-probes switcher")

        model.selectKanbanColumn(gatewayId: "g1", key: "done")
        XCTAssertEqual(model.kanbanState(for: "g1").shownColumn, "done")
    }

    func testEmptyBoardsListStillMeansPluginIsPresent() async throws {
        fake.kanbanBoardsByGateway["g1"] = []
        fake.kanbanBoardByKey["g1/-"] = makeBoard(now: 2_000)
        try await connectGateway("g1")
        await eventually("available with empty boards") {
            self.model.kanbanState(for: "g1").availability == .available
        }
        XCTAssertTrue(model.isKanbanTabShown)
        XCTAssertTrue(model.kanbanState(for: "g1").boards.isEmpty)
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertNotNil(model.kanbanState(for: "g1").board)
        XCTAssertEqual(model.kanbanState(for: "g1").shownColumn, "triage")
    }

    func testGatewayWithoutPluginHidesKanbanAndSkipsBoardReads() async throws {
        try await connectGateway("g1")
        await eventually("probed missing") {
            self.model.kanbanState(for: "g1").availability == .missing
        }
        XCTAssertFalse(model.isKanbanShown("g1"))
        XCTAssertFalse(model.isKanbanTabShown)
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertTrue(fake.calls("kanbanBoard ").isEmpty)
    }

    func testGatewayWithoutRestAccessHidesKanbanWithZeroRequests() async throws {
        fake.noRestGateways.insert("g1")
        try await connectGateway("g1")
        await eventually("marked noRest") {
            self.model.kanbanState(for: "g1").availability == .noRest
        }
        XCTAssertFalse(model.isKanbanShown("g1"))
        XCTAssertTrue(fake.calls("kanbanBoards ").isEmpty)
        XCTAssertTrue(fake.calls("kanbanBoard ").isEmpty)
        await model.refreshKanbanBoard(gatewayId: "g1", manual: true)
        XCTAssertTrue(fake.calls("kanbanBoards ").isEmpty)
        XCTAssertTrue(fake.calls("kanbanBoard ").isEmpty)
        let loadedTask = await model.loadKanbanTask(gatewayId: "g1", taskId: "t1", board: nil)
        XCTAssertNil(loadedTask)
        XCTAssertTrue(fake.calls("kanbanTask ").isEmpty)
    }

    func testUnavailableErrorDoesNotMarkNoRestAndInitialProbeFailureRetriesOnSelection() async throws {
        fake.kanbanBoardsFailure["g1"] = .Unavailable(message: "temporary unavailable")
        try await connectGateway("g1")
        await eventually("initial probe recorded error") {
            self.model.kanbanState(for: "g1").error != nil
        }
        XCTAssertEqual(
            model.kanbanState(for: "g1").availability,
            .unknown,
            "NoRest is reserved for the credential check; transient Unavailable stays unknown"
        )
        XCTAssertFalse(model.isKanbanTabShown)

        // Recover and select the gateway -> re-probes automatically.
        fake.kanbanBoardsFailure["g1"] = nil
        configurePlugin(gatewayId: "g1")
        model.selectGateway(id: "g1")
        await eventually("retried probe succeeded") { self.model.isKanbanShown("g1") }
        XCTAssertTrue(model.isKanbanTabShown)
    }

    func testPluginRemovedMidSessionHidesTab() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        fake.kanbanBoardsByGateway.removeValue(forKey: "g1")
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertEqual(model.kanbanState(for: "g1").availability, .missing)
        XCTAssertFalse(model.isKanbanTabShown)
    }

    func testNamedBoard404RefreshesSwitcherAndFallsBackOnceToCurrent() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        await model.selectKanbanBoard(gatewayId: "g1", slug: "research")
        XCTAssertEqual(model.kanbanState(for: "g1").selectedBoard, "research")
        XCTAssertEqual(
            model.kanbanState(for: "g1").board?.columns.flatMap(\.cards).map(\.id),
            ["r1"]
        )

        // Archive "research" on the server: 404 refreshes switcher and falls back once to current board.
        fake.kanbanBoardByKey.removeValue(forKey: "g1/research")
        fake.kanbanBoardsByGateway["g1"] = [
            KanbanBoardInfo(slug: "default", name: "Default", description: nil, current: true, archived: false, total: 3, counts: nil)
        ]
        await model.refreshKanbanBoard(gatewayId: "g1")
        let recovered = model.kanbanState(for: "g1")
        XCTAssertNil(recovered.selectedBoard)
        XCTAssertEqual(recovered.boards.map(\.slug), ["default"])
        XCTAssertTrue(recovered.board?.columns.flatMap(\.cards).contains { $0.id == "t_build" } == true)
        XCTAssertEqual(fake.calls("kanbanBoard ").last, "kanbanBoard g1 default")
        XCTAssertNil(recovered.error)

        // If even the fallback current board 404s, fall back at most once and surface inline error.
        fake.kanbanBoardByKey.removeValue(forKey: "g1/-")
        fake.kanbanBoardByKey.removeValue(forKey: "g1/default")
        await model.selectKanbanBoard(gatewayId: "g1", slug: "vanished")
        let failed = model.kanbanState(for: "g1")
        XCTAssertNil(failed.selectedBoard)
        XCTAssertNotNil(failed.error)
        XCTAssertFalse(failed.refreshing)
    }

    func testFailedRefreshKeepsLastGoodBoardAndShowsInlineError() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")
        let lastGood = try XCTUnwrap(model.kanbanState(for: "g1").board)

        fake.kanbanBoardFailure["g1"] = .Connection(message: "reset by peer")
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertEqual(model.kanbanState(for: "g1").board, lastGood)
        XCTAssertTrue(model.kanbanState(for: "g1").error?.contains("reset by peer") == true)
        XCTAssertTrue(model.isKanbanShown("g1"))

        fake.kanbanBoardFailure["g1"] = nil
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertNil(model.kanbanState(for: "g1").error)
    }

    func testStaleBoardReplyDroppedAfterBoardSwitch() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        let slowDefaultGate = FakeGatewayClient.ReadGate()
        let fastResearchGate = FakeGatewayClient.ReadGate()
        fake.kanbanBoardGates = [slowDefaultGate, fastResearchGate]

        let staleRead = Task { await self.model.refreshKanbanBoard(gatewayId: "g1") }
        await eventually("first board read waiting") { slowDefaultGate.isWaiting }

        // Switch board while the first read is still in flight.
        let switchRead = Task { await self.model.selectKanbanBoard(gatewayId: "g1", slug: "research") }
        await eventually("research read waiting") { fastResearchGate.isWaiting }

        // Let the newer "research" board finish first, then release the stale default board reply.
        fastResearchGate.open()
        await switchRead.value
        XCTAssertEqual(model.kanbanState(for: "g1").selectedBoard, "research")
        XCTAssertEqual(model.kanbanState(for: "g1").board?.columns.flatMap(\.cards).map(\.id), ["r1"])

        slowDefaultGate.open()
        await staleRead.value
        XCTAssertEqual(model.kanbanState(for: "g1").selectedBoard, "research")
        XCTAssertEqual(
            model.kanbanState(for: "g1").board?.columns.flatMap(\.cards).map(\.id),
            ["r1"],
            "late reply from previous board must be dropped"
        )
    }

    // MARK: - Polling, Backgrounding, Pause & Disconnect

    func testPollingRunsOnlyWhileVisibleAndActive() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        model.setKanbanPaneVisible(paneId: "win-1", gatewayId: "g1")
        XCTAssertTrue(model.isPollingKanban)
        await eventually("polled three times") { self.fake.calls("kanbanBoard g1").count >= 3 }

        // Backgrounding stops polling immediately.
        model.setAppActive(false)
        XCTAssertFalse(model.isPollingKanban)
        let afterBackground = fake.calls("kanbanBoard g1").count
        try await Task.sleep(for: .milliseconds(90))
        XCTAssertEqual(fake.calls("kanbanBoard g1").count, afterBackground, "no polls in background")

        // Returning to foreground resumes polling immediately.
        model.setAppActive(true)
        XCTAssertTrue(model.isPollingKanban)
        await eventually("resumed on foreground") { self.fake.calls("kanbanBoard g1").count > afterBackground }

        // Hiding the pane stops polling.
        model.setKanbanPaneVisible(paneId: "win-1", gatewayId: nil)
        XCTAssertFalse(model.isPollingKanban)
        let afterHide = fake.calls("kanbanBoard g1").count
        try await Task.sleep(for: .milliseconds(90))
        XCTAssertEqual(fake.calls("kanbanBoard g1").count, afterHide, "no polls when hidden")
    }

    func testPausedGatewayStopsPollingBlocksAllReadsAndDismissesSceneTasks() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", board: nil, taskId: "t_build", using: model)?.value
        XCTAssertEqual(scene.currentRoute?.taskId, "t_build")

        model.setKanbanPaneVisible(paneId: "win-1", gatewayId: "g1")
        await eventually("polled before pause") { !self.fake.calls("kanbanBoard g1").isEmpty }

        _ = try model.setGatewayPaused(id: "g1", paused: true)
        XCTAssertFalse(model.isKanbanShown("g1"))
        XCTAssertFalse(model.isKanbanTabShown)
        XCTAssertFalse(model.isPollingKanban)

        scene.reconcile(
            availableIds: model.kanbanAvailableGateways.map(\.id),
            activeId: model.activeGateway?.id,
            showsAll: model.sidebarShowsAllGateways
        )
        XCTAssertTrue(scene.taskStack.isEmpty, "open task dismissed on pause")

        let kanbanCallsAtPause = fake.calls.filter { $0.hasPrefix("kanban") }.count
        try await Task.sleep(for: .milliseconds(90))
        await model.probeKanban(gatewayId: "g1")
        await model.refreshKanbanBoard(gatewayId: "g1", manual: true)
        let pausedTask = await model.loadKanbanTask(gatewayId: "g1", taskId: "t_build", board: nil)
        XCTAssertNil(pausedTask)
        XCTAssertNil(scene.openTask(gatewayId: "g1", board: nil, taskId: "t_build", using: model))
        XCTAssertEqual(
            fake.calls.filter { $0.hasPrefix("kanban") }.count,
            kanbanCallsAtPause,
            "zero kanban REST calls while paused"
        )
    }

    func testDisconnectStopsPollingAndDismissesOpenTask() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", board: nil, taskId: "t_build", using: model)?.value
        model.setKanbanPaneVisible(paneId: "win-1", gatewayId: "g1")
        await eventually("polled") { !self.fake.calls("kanbanBoard g1").isEmpty }

        model.disconnect(gatewayId: "g1")
        XCTAssertFalse(model.isKanbanTabShown)
        XCTAssertFalse(model.isPollingKanban)

        scene.reconcile(
            availableIds: model.kanbanAvailableGateways.map(\.id),
            activeId: model.activeGateway?.id,
            showsAll: model.sidebarShowsAllGateways
        )
        XCTAssertTrue(scene.taskStack.isEmpty)
    }

    // MARK: - Task Back Stack, 404 & Multi-Window iPad Scenes

    func testTaskStackOpensLinkedTasksAnd404KeepsBackAvailable() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.selectKanbanBoard(gatewayId: "g1", slug: "research")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", board: "research", taskId: "r1", using: model)?.value
        XCTAssertEqual(fake.calls("kanbanTask "), ["kanbanTask g1 r1 research"])
        XCTAssertEqual(scene.detail(for: try XCTUnwrap(scene.currentRoute)).value?.task.title, "Read the papers")

        await scene.openLinkedTask("r2", using: model)?.value
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1", "r2"])
        XCTAssertEqual(scene.detail(for: try XCTUnwrap(scene.currentRoute)).value?.task.title, "Summarise")
        XCTAssertNil(scene.openLinkedTask("r2", using: model), "re-opening top task is a no-op")

        // Linked task 404 shows error, keeps Back available, and never hides the board.
        await scene.openLinkedTask("gone", using: model)?.value
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1", "r2", "gone"])
        XCTAssertTrue(scene.canGoBack)
        XCTAssertTrue(scene.detail(for: try XCTUnwrap(scene.currentRoute)).error?.contains("404") == true)
        XCTAssertTrue(model.isKanbanTabShown)

        // Pop back down the stack: gone -> r2 -> r1 -> board.
        await scene.popTask(using: model)?.value
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1", "r2"])
        await scene.popTask(using: model)?.value
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1"])
        XCTAssertEqual(scene.detail(for: try XCTUnwrap(scene.currentRoute)).value?.task.title, "Read the papers")
        XCTAssertNil(scene.popTask(using: model))
        XCTAssertTrue(scene.taskStack.isEmpty)
    }

    func testStaleTaskReplyDroppedWhenNavigatingQuickly() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        let slowGate = FakeGatewayClient.ReadGate()
        let fastGate = FakeGatewayClient.ReadGate()
        fake.kanbanTaskGates = [slowGate, fastGate]

        let scene = KanbanSceneState()
        let firstLoad = scene.openTask(gatewayId: "g1", board: "research", taskId: "r1", using: model)
        await eventually("r1 task waiting") { slowGate.isWaiting }

        let secondLoad = scene.openLinkedTask("r2", using: model)
        await eventually("r2 task waiting") { fastGate.isWaiting }

        fastGate.open()
        await secondLoad?.value
        slowGate.open()
        await firstLoad?.value

        XCTAssertEqual(scene.currentRoute?.taskId, "r2")
        XCTAssertEqual(scene.detail(for: try XCTUnwrap(scene.currentRoute)).value?.task.title, "Summarise")
    }

    func testMultiWindowIpadScenesKeepIndependentGatewaysAndTaskStacksWithIdenticalIds() async throws {
        configurePlugin(gatewayId: "g1", sharedTaskTitle: "Task on G1")
        configurePlugin(gatewayId: "g2", sharedTaskTitle: "Task on G2")
        try await connectGateway("g1")
        try await connectGateway("g2")
        await eventually("both plugins probed") {
            self.model.isKanbanShown("g1") && self.model.isKanbanShown("g2")
        }

        // Single-gateway mode follows activeGateway ("g1").
        XCTAssertEqual(model.kanbanAvailableGateways.map(\.id), ["g1"])

        // Under "All Gateways", both eligible gateways are available for per-scene picking.
        model.setSidebarShowsAllGateways(true)
        XCTAssertEqual(model.kanbanAvailableGateways.map(\.id), ["g1", "g2"])

        let sceneA = KanbanSceneState()
        let sceneB = KanbanSceneState()
        sceneA.pickGateway("g1")
        sceneB.pickGateway("g2")

        // Open the same task id ("shared") on two different gateways in two windows.
        await sceneA.openTask(gatewayId: "g1", board: nil, taskId: "shared", using: model)?.value
        await sceneB.openTask(gatewayId: "g2", board: nil, taskId: "shared", using: model)?.value
        XCTAssertEqual(sceneA.detail(for: try XCTUnwrap(sceneA.currentRoute)).value?.task.title, "Task on G1")
        XCTAssertEqual(sceneB.detail(for: try XCTUnwrap(sceneB.currentRoute)).value?.task.title, "Task on G2")

        // Two scenes watching the same gateway coalesce into one poll target.
        model.setKanbanPaneVisible(paneId: "win-A", gatewayId: "g1")
        model.setKanbanPaneVisible(paneId: "win-B", gatewayId: "g1")
        XCTAssertEqual(model.kanbanPollTargets(), ["g1"])

        // Window B switches to g2 -> both gateways are polled; closing Window A leaves only g2.
        model.setKanbanPaneVisible(paneId: "win-B", gatewayId: "g2")
        XCTAssertEqual(model.kanbanPollTargets(), ["g1", "g2"])
        model.windowClosed("win-A")
        XCTAssertEqual(model.kanbanPollTargets(), ["g2"])

        // Pausing g1 dismisses Scene A's task while Scene B's task on g2 stays intact.
        _ = try model.setGatewayPaused(id: "g1", paused: true)
        let availableAfterPause = model.kanbanAvailableGateways.map(\.id)
        XCTAssertEqual(availableAfterPause, ["g2"])
        let resolvedA = sceneA.reconcile(
            availableIds: availableAfterPause,
            activeId: model.activeGateway?.id,
            showsAll: model.sidebarShowsAllGateways
        )
        let resolvedB = sceneB.reconcile(
            availableIds: availableAfterPause,
            activeId: model.activeGateway?.id,
            showsAll: model.sidebarShowsAllGateways
        )
        XCTAssertEqual(resolvedA, "g2")
        XCTAssertTrue(sceneA.taskStack.isEmpty, "Scene A dismissed its paused g1 task")
        XCTAssertEqual(resolvedB, "g2")
        XCTAssertEqual(sceneB.currentRoute?.taskId, "shared", "Scene B kept its g2 task")
    }

    func testIphoneOpenTaskPausesPollingAndSwipeBackResumes() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        let scene = KanbanSceneState()
        // Compact (iPhone) visible without task -> polls.
        model.setKanbanPaneVisible(
            paneId: "phone",
            gatewayId: KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: "g1", sideBySide: false, hasOpenTask: false)
        )
        await eventually("polled before opening task") { !self.fake.calls("kanbanBoard g1").isEmpty }

        // Open task on iPhone -> polledGatewayId becomes nil -> polling stops.
        await scene.openTask(gatewayId: "g1", board: "research", taskId: "r1", using: model)?.value
        await scene.openLinkedTask("r2", using: model)?.value
        model.setKanbanPaneVisible(
            paneId: "phone",
            gatewayId: KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: "g1", sideBySide: false, hasOpenTask: !scene.taskStack.isEmpty)
        )
        XCTAssertFalse(model.isPollingKanban)
        let readsWhileTaskOpen = fake.calls("kanbanBoard g1").count
        try await Task.sleep(for: .milliseconds(90))
        XCTAssertEqual(fake.calls("kanbanBoard g1").count, readsWhileTaskOpen, "no board poll while iPhone task covers board")

        // Swipe-back via NavigationStack syncs stack from [r1, r2] -> [r1] -> [].
        scene.syncTaskStack([scene.taskStack[0]], using: model)
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1"])
        scene.syncTaskStack([], using: model)
        XCTAssertTrue(scene.taskStack.isEmpty)

        // Back on board -> polling resumes immediately.
        model.setKanbanPaneVisible(
            paneId: "phone",
            gatewayId: KanbanRules.polledGatewayId(paneVisible: true, resolvedGatewayId: "g1", sideBySide: false, hasOpenTask: !scene.taskStack.isEmpty)
        )
        XCTAssertTrue(model.isPollingKanban)
        await eventually("resumed polling after closing task") { self.fake.calls("kanbanBoard g1").count > readsWhileTaskOpen }
    }

    // MARK: - K2 Pure Rules & Write Flows

    func testTaskActionRulesDeleteStackPruningAndFormHelpersMatchSpec() async {
        let triage = KanbanRules.taskActions(for: "triage")
        XCTAssertEqual(triage.primary, .specify)
        XCTAssertTrue(triage.canDecompose && triage.canReassign && triage.canDelete && !triage.deleteBlockedByRunning)

        for status in ["blocked", "scheduled"] {
            let act = KanbanRules.taskActions(for: status)
            XCTAssertEqual(act.primary, .unblock, status)
            XCTAssertTrue(act.canReassign && act.canDelete && !act.canDecompose)
        }

        let running = KanbanRules.taskActions(for: "running")
        XCTAssertEqual(running.primary, .stopWorker)
        XCTAssertTrue(running.canReassign && running.reassignRequiresStopConfirm)
        XCTAssertFalse(running.canDelete)
        XCTAssertTrue(running.deleteBlockedByRunning)

        for terminal in ["done", "archived"] {
            let act = KanbanRules.taskActions(for: terminal)
            XCTAssertNil(act.primary)
            XCTAssertFalse(act.canReassign)
            XCTAssertTrue(act.canDelete && act.canAddChild)
        }

        let todo = KanbanRules.taskActions(for: "todo")
        XCTAssertNil(todo.primary)
        XCTAssertTrue(todo.canReassign && !todo.reassignRequiresStopConfirm && todo.canDelete)

        XCTAssertEqual(KanbanRules.pruneDeletedTaskStack(["a"], deleting: "a"), [])
        XCTAssertEqual(KanbanRules.pruneDeletedTaskStack(["a", "b"], deleting: "b"), ["a"])
        XCTAssertEqual(KanbanRules.pruneDeletedTaskStack(["a", "b", "a"], deleting: "a"), ["b"])
        XCTAssertEqual(KanbanRules.pruneDeletedTaskStack(["a", "b", "c", "b"], deleting: "c"), ["a", "b"])

        XCTAssertFalse(KanbanRules.canSendComment(draft: "   \n", pendingAction: nil))
        XCTAssertFalse(KanbanRules.canSendComment(draft: "hi", pendingAction: .comment))
        XCTAssertTrue(KanbanRules.canSendComment(draft: "hi", pendingAction: nil))
        XCTAssertEqual(KanbanRules.reassignOptions(boardAssignees: ["reviewer", "coder"], current: "ops"), ["coder", "ops", "reviewer"])
        XCTAssertEqual(KanbanRules.dispatchNoticeText(KanbanDispatchOutcome(spawned: 1, promoted: 0, reclaimed: 0, skippedLocked: false)), "Started 1 worker.")
        XCTAssertEqual(KanbanRules.dispatchNoticeText(KanbanDispatchOutcome(spawned: 2, promoted: 0, reclaimed: 0, skippedLocked: false)), "Started 2 workers.")
        XCTAssertEqual(KanbanRules.dispatchNoticeText(KanbanDispatchOutcome(spawned: 0, promoted: 0, reclaimed: 0, skippedLocked: false)), "Nothing ready to start.")
        XCTAssertEqual(KanbanRules.dispatchNoticeText(KanbanDispatchOutcome(spawned: 0, promoted: 0, reclaimed: 0, skippedLocked: true)), "Dispatcher is already running.")
        XCTAssertEqual(KanbanRules.taskNoticeText(.specified(newTitle: nil)), "Task specified.")
        XCTAssertEqual(KanbanRules.taskNoticeText(.decomposed(childCount: 2, newTitle: nil)), "Created 2 subtasks.")
        XCTAssertEqual(KanbanRules.taskNoticeText(.decomposed(childCount: 0, newTitle: nil)), "Refined in place.")
        XCTAssertEqual(KanbanRules.taskNoticeText(.savedRefreshFailed("offline")), "Saved, but could not refresh: offline")
    }

    func testNewTaskPinsBoardSlugDefaultsTriageFromTriageColumnReusesIdempotencyKeyAndShowsWarning() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertEqual(model.kanbanState(for: "g1").pinnedBoard, "default")

        var keys = ["key-1", "key-2", "key-3"]
        model.kanbanTasks.newIdempotencyKey = { keys.removeFirst() }
        let scene = KanbanSceneState()

        // Non-triage column -> triage defaults OFF; triage column -> ON.
        model.selectKanbanColumn(gatewayId: "g1", key: "running")
        scene.openNewTask(gatewayId: "g1", using: model)
        XCTAssertEqual(scene.newTaskForm?.triage, false)
        XCTAssertEqual(scene.newTaskForm?.board, "default")
        scene.dismissNewTask()

        model.selectKanbanColumn(gatewayId: "g1", key: "triage")
        scene.openNewTask(gatewayId: "g1", using: model)
        let firstKey = try XCTUnwrap(scene.newTaskForm?.idempotencyKey)
        XCTAssertEqual(scene.newTaskForm?.triage, true)
        XCTAssertEqual(scene.newTaskForm?.canSubmit, false, "blank title cannot submit")

        scene.updateNewTask {
            $0.title = "  Ship K2  "
            $0.assignee = "coder"
            $0.priority = 2
            $0.tenant = "acme"
        }
        fake.kanbanWriteFailure = .Connection(message: "offline")
        await scene.submitNewTask(using: model).value
        XCTAssertTrue(scene.newTaskForm?.error?.contains("offline") == true)
        XCTAssertEqual(scene.newTaskForm?.submitting, false)
        XCTAssertEqual(scene.newTaskForm?.idempotencyKey, firstKey, "retry keeps same idempotency key")

        fake.kanbanWriteFailure = nil
        fake.kanbanCreateWarning = "No dispatcher running"
        await scene.submitNewTask(using: model).value
        XCTAssertNil(scene.newTaskForm, "form closes on success")
        XCTAssertEqual(model.kanbanState(for: "g1").notice, .warning("No dispatcher running"))
        XCTAssertEqual(fake.kanbanCreatedRequests.count, 2)
        XCTAssertEqual(fake.kanbanCreatedRequests[0].1.idempotencyKey, firstKey)
        XCTAssertEqual(fake.kanbanCreatedRequests[1].1.idempotencyKey, firstKey)
        XCTAssertEqual(fake.kanbanCreatedRequests[1].0, "default")
        XCTAssertEqual(fake.kanbanCreatedRequests[1].1.title, "Ship K2")

        // Adding a child task from triage column keeps triage OFF and reloads the open parent task.
        await scene.openTask(gatewayId: "g1", taskId: "t_triage", using: model)?.value
        let parentRoute = try XCTUnwrap(scene.currentRoute)
        scene.openNewTask(
            gatewayId: "g1",
            parent: KanbanLinkedTask(id: "t_triage", title: "Sort inbox", status: "triage"),
            using: model
        )
        XCTAssertEqual(scene.newTaskForm?.triage, false)
        XCTAssertEqual(scene.newTaskForm?.parentId, "t_triage")
        scene.updateNewTask { $0.title = "Child item" }
        let taskReadsBefore = fake.calls("kanbanTask ").count
        await scene.submitNewTask(using: model).value
        XCTAssertGreaterThan(fake.calls("kanbanTask ").count, taskReadsBefore)
        XCTAssertEqual(scene.viewState(for: parentRoute).actionNotice, .warning("No dispatcher running"))
    }

    func testTaskWritesPinBoardSlugLockInFlightPreserveDraftOnErrorAndRefreshAfterWrite() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "t_blocked", using: model)?.value
        let route = try XCTUnwrap(scene.currentRoute)
        XCTAssertEqual(route.board, "default")

        // Blank comment is ignored with zero calls.
        scene.setCommentDraft("   ", for: route)
        await scene.addComment(using: model).value
        XCTAssertTrue(fake.calls("kanbanAddComment ").isEmpty)

        // Failed comment preserves draft and shows server message inline.
        scene.setCommentDraft("Check logs", for: route)
        fake.kanbanWriteFailure = .Rpc(code: 400, message: "comment rejected")
        await scene.addComment(using: model).value
        XCTAssertEqual(scene.viewState(for: route).commentDraft, "Check logs")
        XCTAssertTrue(scene.viewState(for: route).actionError?.contains("comment rejected") == true)

        // Successful comment clears draft, reloads detail and refreshes board.
        fake.kanbanWriteFailure = nil
        let boardReadsBefore = fake.calls("kanbanBoard ").count
        await scene.addComment(using: model).value
        XCTAssertEqual(scene.viewState(for: route).commentDraft, "")
        XCTAssertNil(scene.viewState(for: route).actionError)
        XCTAssertEqual(fake.calls("kanbanAddComment ").count, 2)
        XCTAssertTrue(fake.calls("kanbanAddComment ").allSatisfy { $0 == "kanbanAddComment g1 t_blocked default" })
        XCTAssertGreaterThan(fake.calls("kanbanBoard ").count, boardReadsBefore)

        // Unblock + one-in-flight lock.
        let gate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [gate]
        let first = scene.unblockTask(using: model)
        XCTAssertEqual(scene.pendingAction(for: route, in: model), .unblock)
        await eventually("unblock waiting on gate") { gate.isWaiting }
        await scene.reassignTask(assignee: "ops", reclaimFirst: false, using: model).value
        XCTAssertTrue(fake.calls("kanbanReassignTask ").isEmpty, "competing write ignored while busy")
        gate.open()
        await first.value
        XCTAssertNil(scene.pendingAction(for: route, in: model))
        XCTAssertEqual(scene.detail(for: route).value?.task.status, "ready")
        XCTAssertEqual(fake.calls("kanbanUnblockTask "), ["kanbanUnblockTask g1 t_blocked default"])

        // 409 conflict refreshes detail and board while showing server message inline.
        fake.kanbanWriteFailure = .Rpc(code: 409, message: "parent still open")
        let taskReadsBefore409 = fake.calls("kanbanTask ").count
        let boardReadsBefore409 = fake.calls("kanbanBoard ").count
        await scene.unblockTask(using: model).value
        XCTAssertTrue(scene.viewState(for: route).actionError?.contains("parent still open") == true)
        XCTAssertGreaterThan(fake.calls("kanbanTask ").count, taskReadsBefore409)
        XCTAssertGreaterThan(fake.calls("kanbanBoard ").count, boardReadsBefore409)
    }

    func testSpecifyDecomposeRefusalTimeoutRefreshReassignRunningReclaimAndDeleteStackPruning() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "t_triage", using: model)?.value
        let triageRoute = try XCTUnwrap(scene.currentRoute)

        // Specify refusal shows reason inline; timeout refreshes before offering retry.
        fake.kanbanSpecifyOutcome = KanbanAuxOutcome(ok: false, taskId: "t_triage", reason: "aux model not configured", newTitle: nil, fanout: false, childIds: [])
        await scene.specifyTask(using: model).value
        XCTAssertEqual(scene.viewState(for: triageRoute).actionError, "aux model not configured")

        fake.kanbanWriteFailure = .Timeout(method: "HTTP request")
        let taskReadsBefore = fake.calls("kanbanTask ").count
        let boardReadsBefore = fake.calls("kanbanBoard ").count
        await scene.specifyTask(using: model).value
        XCTAssertGreaterThan(fake.calls("kanbanTask ").count, taskReadsBefore, "timed-out specify refreshed task")
        XCTAssertGreaterThan(fake.calls("kanbanBoard ").count, boardReadsBefore, "timed-out specify refreshed board")
        XCTAssertTrue(scene.viewState(for: triageRoute).actionTimedOut)
        XCTAssertFalse(scene.viewState(for: triageRoute).needsReloadBeforeRetry)
        XCTAssertNil(scene.pendingAction(for: triageRoute, in: model))

        // Decompose fanout surfaces child count notice; refine-in-place reports 0 children.
        fake.kanbanWriteFailure = nil
        fake.kanbanDecomposeOutcome = KanbanAuxOutcome(ok: true, taskId: "t_triage", reason: nil, newTitle: nil, fanout: true, childIds: ["c1", "c2"])
        await scene.decomposeTask(using: model).value
        XCTAssertEqual(scene.viewState(for: triageRoute).actionNotice, .decomposed(childCount: 2, newTitle: nil))

        // Running task: delete refused, reclaim works, confirmed reassign passes reclaimFirst=true.
        await scene.openTask(gatewayId: "g1", taskId: "t_build", using: model)?.value
        await scene.deleteTask(using: model).value
        XCTAssertTrue(fake.calls("kanbanDeleteTask ").isEmpty, "running task cannot be deleted")
        await scene.reassignTask(assignee: "reviewer", reclaimFirst: true, using: model).value
        XCTAssertEqual(fake.calls("kanbanReassignTask "), ["kanbanReassignTask g1 t_build default reviewer true"])
        await scene.reclaimTask(using: model).value
        XCTAssertEqual(fake.calls("kanbanReclaimTask "), ["kanbanReclaimTask g1 t_build default"])

        // Delete on nested Back stack removes id from stack and reloads parent; deleting root closes detail.
        await model.selectKanbanBoard(gatewayId: "g1", slug: "research")
        await scene.openTask(gatewayId: "g1", taskId: "r1", using: model)?.value
        await scene.openLinkedTask("r2", using: model)?.value
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1", "r2"])
        await scene.deleteTask(using: model).value
        XCTAssertEqual(fake.calls("kanbanDeleteTask "), ["kanbanDeleteTask g1 r2 research"])
        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r1"])
        await scene.deleteTask(using: model).value
        XCTAssertTrue(scene.taskStack.isEmpty, "deleting last task closes detail")

        // Nudge dispatcher acknowledges result with pinned board slug and can be dismissed.
        fake.kanbanDispatchOutcome = KanbanDispatchOutcome(spawned: 2, promoted: 0, reclaimed: 0, skippedLocked: false)
        await model.nudgeKanbanDispatcher(gatewayId: "g1")
        XCTAssertEqual(fake.calls("kanbanDispatch "), ["kanbanDispatch g1 research"])
        XCTAssertEqual(model.kanbanState(for: "g1").notice, .dispatched(KanbanDispatchOutcome(spawned: 2, promoted: 0, reclaimed: 0, skippedLocked: false)))
        model.dismissKanbanBoardNotice(gatewayId: "g1")
        XCTAssertNil(model.kanbanState(for: "g1").notice)
    }

    func testPausedAndNoRestGatewaysRefuseAllWritesWithZeroCalls() async throws {
        fake.noRestGateways.insert("g1")
        try await connectGateway("g1")
        await eventually("marked noRest") { self.model.kanbanState(for: "g1").availability == .noRest }

        let scene = KanbanSceneState()
        scene.openNewTask(gatewayId: "g1", using: model)
        XCTAssertNil(scene.newTaskForm)
        await model.nudgeKanbanDispatcher(gatewayId: "g1")
        XCTAssertTrue(fake.calls("kanban").isEmpty)

        // Paused gateway also refuses all writes with zero calls.
        configurePlugin(gatewayId: "g2")
        try await connectGateway("g2")
        await eventually("g2 shown") { self.model.isKanbanShown("g2") }
        await model.refreshKanbanBoard(gatewayId: "g2")
        await scene.openTask(gatewayId: "g2", taskId: "t_blocked", using: model)?.value

        _ = try model.setGatewayPaused(id: "g2", paused: true)
        let kanbanCallsAtPause = fake.calls("kanban").count
        scene.openNewTask(gatewayId: "g2", using: model)
        XCTAssertNil(scene.newTaskForm)
        await model.nudgeKanbanDispatcher(gatewayId: "g2")
        await scene.unblockTask(using: model).value
        await scene.deleteTask(using: model).value
        XCTAssertEqual(fake.calls("kanban").count, kanbanCallsAtPause, "zero kanban write calls while paused")
    }

    func testCurrentBoardSwitchResolvesConcreteSlugForReadsAndWrites() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertEqual(model.kanbanState(for: "g1").pinnedBoard, "default")
        XCTAssertEqual(fake.calls("kanbanBoard ").last, "kanbanBoard g1 default")

        // Server switches current board to "research": background refresh resolves and pins concrete slug.
        fake.kanbanBoardsByGateway["g1"] = [
            KanbanBoardInfo(slug: "default", name: "Default", description: nil, current: false, archived: false, total: 5, counts: nil),
            KanbanBoardInfo(slug: "research", name: "Research lab", description: nil, current: true, archived: false, total: 2, counts: nil),
        ]
        fake.kanbanBoardByKey["g1/-"] = fake.kanbanBoardByKey["g1/research"]
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertEqual(model.kanbanState(for: "g1").pinnedBoard, "research")
        XCTAssertEqual(fake.calls("kanbanBoard ").last, "kanbanBoard g1 research")
        XCTAssertEqual(model.kanbanState(for: "g1").board?.columns.flatMap(\.cards).map(\.id), ["r1"])

        // Even if the server switches back before the next load, task reads and writes stay on the displayed board.
        fake.kanbanBoardsByGateway["g1"] = [
            KanbanBoardInfo(slug: "default", name: "Default", description: nil, current: true, archived: false, total: 5, counts: nil),
            KanbanBoardInfo(slug: "research", name: "Research lab", description: nil, current: false, archived: false, total: 2, counts: nil),
        ]
        fake.kanbanBoardByKey["g1/-"] = fake.kanbanBoardByKey["g1/default"]
        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "r1", using: model)?.value
        let route = try XCTUnwrap(scene.currentRoute)
        XCTAssertEqual(fake.calls("kanbanTask ").last, "kanbanTask g1 r1 research")
        scene.openNewTask(gatewayId: "g1", using: model)
        XCTAssertEqual(scene.newTaskForm?.board, "research")
        scene.dismissNewTask()

        fake.kanbanWriteFailure = .Connection(message: "offline")
        await model.nudgeKanbanDispatcher(gatewayId: "g1")
        XCTAssertEqual(fake.calls("kanbanDispatch ").last, "kanbanDispatch g1 research")

        fake.kanbanWriteFailure = nil
        scene.setCommentDraft("Pinned check", for: route)
        await scene.addComment(using: model).value
        XCTAssertEqual(fake.calls("kanbanAddComment ").last, "kanbanAddComment g1 r1 research")
        XCTAssertEqual(model.kanbanState(for: "g1").pinnedBoard, "default")
        XCTAssertEqual(fake.calls("kanbanBoard ").last, "kanbanBoard g1 default")
    }

    func testDisconnectDuringWritesClearsInFlightFlagsAndPreservesDraft() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        func setOnline(_ online: Bool) {
            fake.gatewayStatuses["g1"] = online ? .connected : .reconnecting(attempt: 1, delayMs: 1_000, message: "dropped")
            model.apply(.connection(
                gatewayId: "g1",
                status: online ? .connected : .reconnecting(attempt: 1, delayMs: 1_000, message: "dropped")
            ))
        }

        let scene = KanbanSceneState()
        // New-task failure across disconnect clears submitting and keeps draft + key; racing success closes form.
        scene.openNewTask(gatewayId: "g1", using: model)
        let key = try XCTUnwrap(scene.newTaskForm?.idempotencyKey)
        scene.updateNewTask { $0.title = "Keep draft" }
        let failGate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [failGate]
        let failTask = scene.submitNewTask(using: model)
        XCTAssertEqual(scene.newTaskForm?.submitting, true)
        await eventually("create waiting") { failGate.isWaiting }
        setOnline(false)
        scene.dismissNewTask()
        XCTAssertNotNil(scene.newTaskForm, "cannot dismiss while submitting")
        fake.kanbanWriteFailure = .Connection(message: "dropped")
        let readsBefore = fake.calls("kanbanBoard ").count
        failGate.open()
        await failTask.value
        XCTAssertEqual(scene.newTaskForm?.submitting, false)
        XCTAssertEqual(scene.newTaskForm?.title, "Keep draft")
        XCTAssertEqual(scene.newTaskForm?.idempotencyKey, key)
        XCTAssertTrue(scene.newTaskForm?.error?.contains("dropped") == true)
        XCTAssertEqual(fake.calls("kanbanBoard ").count, readsBefore, "no board read while offline")

        fake.kanbanWriteFailure = nil
        setOnline(true)
        let okGate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [okGate]
        let okTask = scene.submitNewTask(using: model)
        await eventually("retry create waiting") { okGate.isWaiting }
        setOnline(false)
        let readsBeforeOk = fake.calls("kanbanBoard ").count
        okGate.open()
        await okTask.value
        XCTAssertNil(scene.newTaskForm, "form closed on racing success")
        XCTAssertEqual(fake.kanbanCreatedRequests.last?.1.idempotencyKey, key)
        XCTAssertEqual(fake.calls("kanbanBoard ").count, readsBeforeOk, "no board read while offline after racing success")

        // Nudge clears nudging across disconnect.
        setOnline(true)
        let nudgeGate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [nudgeGate]
        let nudgeTask = Task { await self.model.nudgeKanbanDispatcher(gatewayId: "g1") }
        await eventually("nudge waiting") { nudgeGate.isWaiting }
        XCTAssertTrue(model.kanbanState(for: "g1").nudging)
        setOnline(false)
        fake.kanbanWriteFailure = .Connection(message: "dropped")
        nudgeGate.open()
        await nudgeTask.value
        XCTAssertFalse(model.kanbanState(for: "g1").nudging)

        // Task write clears pending guard across disconnect and shows inline error without follow-up reads.
        setOnline(true)
        await scene.openTask(gatewayId: "g1", taskId: "t_blocked", using: model)?.value
        let route = try XCTUnwrap(scene.currentRoute)
        let taskGate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [taskGate]
        let unblockTask = scene.unblockTask(using: model)
        XCTAssertEqual(scene.pendingAction(for: route, in: model), .unblock)
        await eventually("unblock waiting") { taskGate.isWaiting }
        setOnline(false)
        let taskReadsBefore = fake.calls("kanbanTask ").count
        taskGate.open()
        await unblockTask.value
        XCTAssertNil(scene.pendingAction(for: route, in: model))
        XCTAssertTrue(scene.viewState(for: route).actionError?.contains("dropped") == true)
        XCTAssertEqual(fake.calls("kanbanTask ").count, taskReadsBefore)
    }

    func testFailedTimeoutRecoveryShowsFailureAndBlocksRetryUntilReload() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "t_triage", using: model)?.value
        let route = try XCTUnwrap(scene.currentRoute)

        fake.kanbanWriteFailure = .Timeout(method: "HTTP request")
        fake.kanbanTaskFailure["g1"] = .Connection(message: "gateway unreachable")
        await scene.specifyTask(using: model).value
        let afterTimeout = scene.viewState(for: route)
        XCTAssertNil(scene.pendingAction(for: route, in: model))
        XCTAssertFalse(afterTimeout.actionTimedOut, "must not claim refresh succeeded")
        XCTAssertTrue(afterTimeout.needsReloadBeforeRetry, "retry stays blocked until reload")
        XCTAssertTrue(afterTimeout.actionError?.contains("gateway unreachable") == true)

        // Retrying Specify or Decompose is blocked until a reload succeeds.
        fake.kanbanWriteFailure = nil
        await scene.specifyTask(using: model).value
        await scene.decomposeTask(using: model).value
        XCTAssertEqual(fake.calls("kanbanSpecifyTask ").count, 1)
        XCTAssertTrue(fake.calls("kanbanDecomposeTask ").isEmpty)

        // A failed reload keeps retry disabled; a successful reload clears the block.
        await scene.reloadCurrentTask(using: model)?.value
        XCTAssertTrue(scene.viewState(for: route).needsReloadBeforeRetry)
        fake.kanbanTaskFailure["g1"] = nil
        await scene.reloadCurrentTask(using: model)?.value
        XCTAssertFalse(scene.viewState(for: route).needsReloadBeforeRetry)
        XCTAssertNil(scene.viewState(for: route).actionError)
        await scene.specifyTask(using: model).value
        XCTAssertEqual(fake.calls("kanbanSpecifyTask ").count, 2)
    }

    func testInFlightTaskActionGuardPersistsAcrossBackReopenAndIpadWindows() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        let sceneA = KanbanSceneState()
        let sceneB = KanbanSceneState()
        await sceneA.openTask(gatewayId: "g1", taskId: "t_triage", using: model)?.value
        let route = try XCTUnwrap(sceneA.currentRoute)

        let gate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [gate]
        let first = sceneA.specifyTask(using: model)
        XCTAssertEqual(sceneA.pendingAction(for: route, in: model), .specify)
        await eventually("specify waiting") { gate.isWaiting }

        // A second iPad window viewing the same task also sees the active guard.
        await sceneB.openTask(gatewayId: "g1", taskId: "t_triage", using: model)?.value
        XCTAssertEqual(sceneB.pendingAction(for: route, in: model), .specify)
        await sceneB.decomposeTask(using: model).value
        XCTAssertTrue(fake.calls("kanbanDecomposeTask ").isEmpty)

        // Navigating Back and reopening preserves the guard.
        XCTAssertNil(sceneA.popTask(using: model))
        XCTAssertTrue(sceneA.taskStack.isEmpty)
        await sceneA.openTask(gatewayId: "g1", taskId: "t_triage", using: model)?.value
        XCTAssertEqual(sceneA.pendingAction(for: route, in: model), .specify)

        await sceneA.specifyTask(using: model).value
        await sceneA.decomposeTask(using: model).value
        XCTAssertEqual(fake.calls("kanbanSpecifyTask ").count, 1, "duplicate specify prevented")
        XCTAssertTrue(fake.calls("kanbanDecomposeTask ").isEmpty, "competing decompose prevented")

        gate.open()
        await first.value
        XCTAssertNil(sceneA.pendingAction(for: route, in: model))
        XCTAssertNil(sceneB.pendingAction(for: route, in: model))
        XCTAssertEqual(sceneA.viewState(for: route).actionNotice, .specified(newTitle: "Specified"))
    }

    func testNewTaskDraftSurvivesSceneTeardownAcrossDisconnectAndClearsOnDismissOrGatewayRemoval() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        func setOnline(_ online: Bool) {
            fake.gatewayStatuses["g1"] = online ? .connected : .reconnecting(attempt: 1, delayMs: 1_000, message: "dropped")
            model.apply(.connection(
                gatewayId: "g1",
                status: online ? .connected : .reconnecting(attempt: 1, delayMs: 1_000, message: "dropped")
            ))
        }

        var firstScene: KanbanSceneState? = KanbanSceneState()
        firstScene?.openNewTask(gatewayId: "g1", using: model)
        let key = try XCTUnwrap(firstScene?.newTaskForm?.idempotencyKey)
        firstScene?.updateNewTask { $0.title = "Keep across teardown" }

        let gate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [gate]
        let failTask = try XCTUnwrap(firstScene?.submitNewTask(using: model))
        await eventually("create waiting") { gate.isWaiting }

        // Disconnect removes the Kanban tab and tears down the scene while submit is in flight.
        setOnline(false)
        XCTAssertFalse(model.isKanbanTabShown)
        firstScene = nil
        fake.kanbanWriteFailure = .Connection(message: "dropped")
        gate.open()
        await failTask.value

        // Reconnect creates a new scene that restores the draft, error, and idempotency key.
        fake.kanbanWriteFailure = nil
        setOnline(true)
        let secondScene = KanbanSceneState()
        secondScene.reconcile(
            availableIds: model.kanbanAvailableGateways.map(\.id),
            activeId: model.activeGateway?.id,
            showsAll: model.sidebarShowsAllGateways,
            using: model
        )
        XCTAssertEqual(secondScene.newTaskForm?.title, "Keep across teardown")
        XCTAssertEqual(secondScene.newTaskForm?.idempotencyKey, key)
        XCTAssertEqual(secondScene.newTaskForm?.submitting, false)
        XCTAssertTrue(secondScene.newTaskForm?.error?.contains("dropped") == true)

        await secondScene.submitNewTask(using: model).value
        XCTAssertNil(secondScene.newTaskForm)
        XCTAssertNil(model.kanban.newTaskForms["g1"])
        XCTAssertEqual(fake.kanbanCreatedRequests.last?.1.idempotencyKey, key)

        // Dismissal and gateway removal both clear retained forms.
        secondScene.openNewTask(gatewayId: "g1", using: model)
        XCTAssertNotNil(model.kanban.newTaskForms["g1"])
        secondScene.dismissNewTask()
        XCTAssertNil(model.kanban.newTaskForms["g1"])

        secondScene.openNewTask(gatewayId: "g1", using: model)
        XCTAssertNotNil(model.kanban.newTaskForms["g1"])
        try model.removeGateway(id: "g1")
        XCTAssertNil(model.kanban.newTaskForms["g1"])
    }

    func testSupersededBackgroundProbeDoesNotClearManualRefreshing() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }

        let pollGate = FakeGatewayClient.ReadGate()
        let manualGate = FakeGatewayClient.ReadGate()
        let boardGate = FakeGatewayClient.ReadGate()
        fake.kanbanBoardsGates = [pollGate, manualGate]
        fake.kanbanBoardGates = [boardGate]

        let pollTask = Task { await self.model.refreshKanbanBoard(gatewayId: "g1", manual: false) }
        await eventually("poll probe waiting") { pollGate.isWaiting }
        let manualTask = Task { await self.model.refreshKanbanBoard(gatewayId: "g1", manual: true) }
        await eventually("manual probe waiting") { manualGate.isWaiting }
        XCTAssertTrue(model.kanbanState(for: "g1").refreshing)

        pollGate.open()
        await pollTask.value
        XCTAssertTrue(model.kanbanState(for: "g1").refreshing, "superseded non-manual probe must not clear manual spinner")

        manualGate.open()
        boardGate.open()
        await manualTask.value
        XCTAssertFalse(model.kanbanState(for: "g1").refreshing)
    }

    func testDeleteBehindLinkedTaskReloadsSurvivingTopInsteadOfStrandingLoading() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.selectKanbanBoard(gatewayId: "g1", slug: "research")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "r1", using: model)?.value

        let deleteGate = FakeGatewayClient.ReadGate()
        let linkGate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [deleteGate]
        fake.kanbanTaskGates = [linkGate]

        let deleteTask = scene.deleteTask(using: model)
        await eventually("delete waiting") { deleteGate.isWaiting }
        let linkTask = scene.openLinkedTask("r2", using: model)
        let r2Route = try XCTUnwrap(scene.currentRoute)
        await eventually("linked read waiting") { linkGate.isWaiting }
        XCTAssertEqual(scene.detail(for: r2Route), .loading)

        deleteGate.open()
        await deleteTask.value
        linkGate.open()
        await linkTask?.value

        XCTAssertEqual(scene.taskStack.map(\.taskId), ["r2"])
        XCTAssertEqual(scene.detail(for: r2Route).value?.task.title, "Summarise")
    }

    // MARK: - Kanban K3: Needs-You Tracker, Monitor, Tap Routing, Review & Reply Actions

    func testNeedsTrackerBaselineDiffReentryKindSwitchPerBoardIsolationAndLifecycle() async {
        var tracker = KanbanNeedsTracker()
        let a1 = KanbanNeed(gateway: nil, board: "default", boardName: "Default", taskId: "t1", title: "Ask key", kind: .input, reason: "Which key?")
        let b1 = KanbanNeed(gateway: nil, board: "research", boardName: "Research", taskId: "r1", title: "Check draft", kind: .review, reason: nil)

        // First scan per gateway is a silent baseline: rows populate, zero notifications.
        let base = tracker.reconcileGateway("g1", scanned: [a1, b1])
        XCTAssertTrue(base.notify.isEmpty && base.withdraw.isEmpty)
        XCTAssertEqual(tracker.items.map(\.taskId), ["t1", "r1"])
        XCTAssertEqual(tracker.priorBoards(for: "g1"), ["default", "research"])

        // Per-board error preserves `research` while `default` updates cleanly.
        let a2 = KanbanNeed(gateway: nil, board: "default", boardName: "Default", taskId: "t2", title: "New question", kind: .input, reason: "Region?")
        let isolated = tracker.reconcileGateway("g1", scanned: [a2], failedBoards: ["research"])
        XCTAssertEqual(isolated.notify.map(\.taskId), ["t2"])
        XCTAssertEqual(isolated.withdraw, [kanbanNotificationIdentifier(gatewayId: "g1", board: "default", taskId: "t1")])
        XCTAssertEqual(Set(tracker.items.map(\.taskId)), ["t2", "r1"])

        // Single-board read reconciles ONLY that board; `t2` leaves, `r1` stays untouched.
        let singleClear = tracker.reconcileBoard("g1", board: "default", boardNeeds: [])
        XCTAssertTrue(singleClear.notify.isEmpty)
        XCTAssertEqual(singleClear.withdraw, [kanbanNotificationIdentifier(gatewayId: "g1", board: "default", taskId: "t2")])
        XCTAssertEqual(tracker.items.map(\.taskId), ["r1"])

        // Re-entering notifies again.
        let reenter = tracker.reconcileBoard("g1", board: "default", boardNeeds: [a2])
        XCTAssertEqual(reenter.notify.map(\.taskId), ["t2"])

        // Kind transition on same task withdraws old key and notifies new key.
        let t2Review = KanbanNeed(gateway: nil, board: "default", boardName: "Default", taskId: "t2", title: "New question", kind: .review, reason: "Ready")
        let switched = tracker.reconcileBoard("g1", board: "default", boardNeeds: [t2Review])
        XCTAssertEqual(switched.withdraw, [kanbanNotificationIdentifier(gatewayId: "g1", board: "default", taskId: "t2")])
        XCTAssertEqual(switched.notify.map(\.kind), [.review])

        // Pause/disconnect hides items & withdraws alerts while keeping dedupe state.
        let hidden = tracker.hideGateway("g1")
        XCTAssertTrue(tracker.items.isEmpty)
        XCTAssertEqual(hidden.count, 2)
        let afterReconnect = tracker.reconcileGateway("g1", scanned: [t2Review, b1])
        XCTAssertTrue(afterReconnect.notify.isEmpty, "dedupe state survived disconnect")
        XCTAssertEqual(tracker.items.count, 2)

        // Removing the gateway forgets dedupe state, so re-adding behaves as a fresh silent baseline.
        XCTAssertEqual(tracker.forgetGateway("g1").count, 2)
        XCTAssertTrue(tracker.items.isEmpty)
        let fresh = tracker.reconcileGateway("g1", scanned: [a1])
        XCTAssertTrue(fresh.notify.isEmpty && fresh.withdraw.isEmpty)
    }

    func testK3TaskActionRulesNeedCopyAndWindowClaimRules() async {
        let blocked = KanbanRules.taskActions(for: "blocked")
        XCTAssertEqual(blocked.primary, .unblock)
        XCTAssertTrue(blocked.canReplyAndResume)
        XCTAssertFalse(blocked.canRequestChanges)

        let scheduled = KanbanRules.taskActions(for: "scheduled")
        XCTAssertEqual(scheduled.primary, .unblock)
        XCTAssertFalse(scheduled.canReplyAndResume)

        let review = KanbanRules.taskActions(for: "review")
        XCTAssertEqual(review.primary, .approve)
        XCTAssertTrue(review.canRequestChanges)
        XCTAssertFalse(review.canReplyAndResume)

        let inputNeed = KanbanNeed(gateway: "g1", board: "default", boardName: "Default", taskId: "t1", title: "Key", kind: .input, reason: "Which key?")
        XCTAssertEqual(KanbanRules.needDetailLine(inputNeed), "Needs input · Which key?")
        XCTAssertEqual(kanbanNotificationText(need: inputNeed, gatewayName: "Work").subtitle, "Default · Work")
        XCTAssertEqual(kanbanNotificationText(need: inputNeed, gatewayName: nil).subtitle, "Default")
        let reviewNeed = KanbanNeed(gateway: "g1", board: "ops", boardName: "", taskId: "t2", title: "PR", kind: .review, reason: "  ")
        XCTAssertEqual(KanbanRules.needDetailLine(reviewNeed), "Waiting for review")
        XCTAssertEqual(kanbanNotificationText(need: reviewNeed, gatewayName: nil).subtitle, "ops")

        let route = KanbanTaskRoute(gatewayId: "g1", board: "default", taskId: "t1")
        let winReq = KanbanTaskRevealRequest(route: route, window: "w2", sceneSessionId: nil)
        XCTAssertFalse(KanbanRules.shouldClaimTaskReveal(winReq, window: "w1", sceneSessionId: "s1", activeWindow: "w1"))
        XCTAssertTrue(KanbanRules.shouldClaimTaskReveal(winReq, window: "w2", sceneSessionId: "s2", activeWindow: "w1"))

        let sceneReq = KanbanTaskRevealRequest(route: route, window: nil, sceneSessionId: "s2")
        XCTAssertFalse(KanbanRules.shouldClaimTaskReveal(sceneReq, window: "w1", sceneSessionId: "s1", activeWindow: "w1"))
        XCTAssertTrue(KanbanRules.shouldClaimTaskReveal(sceneReq, window: "w2", sceneSessionId: "s2", activeWindow: "w1"))

        let anyReq = KanbanTaskRevealRequest(route: route, window: nil, sceneSessionId: nil)
        XCTAssertTrue(KanbanRules.shouldClaimTaskReveal(anyReq, window: "w1", sceneSessionId: nil, activeWindow: nil))
        XCTAssertFalse(KanbanRules.shouldClaimTaskReveal(anyReq, window: "w1", sceneSessionId: nil, activeWindow: "w2"))
        XCTAssertTrue(KanbanRules.shouldClaimTaskReveal(anyReq, window: "w2", sceneSessionId: nil, activeWindow: "w2"))
    }

    func testNeedsLoopBaselinesNotifiesSuppressesOnScreenAndWithdrawsOnLeaveDisconnectPauseDisableAndRemove() async throws {
        let need1 = KanbanNeed(gateway: "g1", board: "default", boardName: "Default", taskId: "t_blocked", title: "Need key", kind: .input, reason: "Which key?")
        let need2 = KanbanNeed(gateway: "g1", board: "research", boardName: "Research lab", taskId: "r1", title: "Review draft", kind: .review, reason: "Ready")
        configurePlugin(gatewayId: "g1")
        fake.kanbanNeedsByGateway["g1"] = KanbanNeedsScan(items: [need1], failedBoards: [])
        try await connectGateway("g1")

        await eventually("initial silent baseline loaded") { self.model.kanban.needs.map(\.taskId) == ["t_blocked"] }
        XCTAssertTrue(notices.deliveredKanban.isEmpty, "first scan is silent")
        XCTAssertTrue(notices.dockUpdates.isEmpty, "app-icon badge is unchanged by Kanban needs")

        // New item enters -> delivers OS notification with core identifier and structured route.
        fake.kanbanNeedsByGateway["g1"] = KanbanNeedsScan(items: [need1, need2], failedBoards: [])
        await model.triggerKanbanNeedsScan(gatewayId: "g1").value
        XCTAssertEqual(notices.deliveredKanban.map(\.route), [KanbanTaskRoute(gatewayId: "g1", board: "research", taskId: "r1")])
        XCTAssertEqual(notices.deliveredKanban.first?.identifier, kanbanNotificationIdentifier(gatewayId: "g1", board: "research", taskId: "r1"))
        XCTAssertEqual(notices.deliveredKanban.first?.title, "Waiting for your review")

        // Presentation is hidden while viewing that exact task, and banner otherwise.
        let r1Route = KanbanTaskRoute(gatewayId: "g1", board: "research", taskId: "r1")
        XCTAssertEqual(notices.presentation(for: r1Route), .banner)
        model.setKanbanVisibleTask(paneId: "win-1", route: r1Route)
        XCTAssertEqual(notices.presentation(for: r1Route), .hidden)
        model.setKanbanVisibleTask(paneId: "win-1", route: nil)

        // Item leaves -> withdraws notification.
        fake.kanbanNeedsByGateway["g1"] = KanbanNeedsScan(items: [need1], failedBoards: [])
        await model.triggerKanbanNeedsScan(gatewayId: "g1").value
        XCTAssertTrue(notices.withdrawn.contains(kanbanNotificationIdentifier(gatewayId: "g1", board: "research", taskId: "r1")))
        XCTAssertEqual(model.kanban.needs.map(\.taskId), ["t_blocked"])

        // Single-board 5 s refresh feeds `needsYouFromBoard` and clears only that board.
        fake.kanbanBoardByKey["g1/default"] = makeBoard(cards: [makeCard("t_blocked", title: "Need key", status: "ready")], now: 2_100)
        await model.refreshKanbanBoard(gatewayId: "g1")
        XCTAssertTrue(model.kanban.needs.isEmpty)
        XCTAssertTrue(notices.withdrawn.contains(kanbanNotificationIdentifier(gatewayId: "g1", board: "default", taskId: "t_blocked")))

        // Re-enter item, then spontaneous disconnect hides items and withdraws alerts while keeping dedupe state.
        await model.triggerKanbanNeedsScan(gatewayId: "g1").value
        XCTAssertEqual(model.kanban.needs.map(\.taskId), ["t_blocked"])
        let deliveredBeforeDisconnect = notices.deliveredKanban.count
        fake.emitConnectionState(gatewayId: "g1", status: .disconnected)
        await eventually("hidden on disconnect") { self.model.kanban.needs.isEmpty }
        XCTAssertTrue(notices.withdrawn.contains(kanbanNotificationIdentifier(gatewayId: "g1", board: "default", taskId: "t_blocked")))

        // Reconnect restores silently (dedupe preserved).
        fake.emitConnectionState(gatewayId: "g1", status: .connected)
        await eventually("restored on reconnect") { self.model.kanban.needs.map(\.taskId) == ["t_blocked"] }
        XCTAssertEqual(notices.deliveredKanban.count, deliveredBeforeDisconnect, "already-seen item does not re-notify")

        // Turning notifications off withdraws Kanban alerts while keeping rows/tab shown.
        model.setNotificationsEnabled(false)
        XCTAssertEqual(model.kanban.needs.map(\.taskId), ["t_blocked"])
        XCTAssertTrue(model.isKanbanTabShown)
        model.setNotificationsEnabled(true)

        // Pausing hides items, suppresses presentation, and withdraws alerts.
        _ = try model.setGatewayPaused(id: "g1", paused: true)
        XCTAssertTrue(model.kanban.needs.isEmpty)
        XCTAssertEqual(notices.presentation(for: KanbanTaskRoute(gatewayId: "g1", board: "default", taskId: "t_blocked")), .hidden)
    }

    func testNeedsCadenceForegroundOnlyChecksOnActivationAndNeverHoldsBackground() async throws {
        let need = KanbanNeed(gateway: "g1", board: "default", boardName: "Default", taskId: "t_blocked", title: "Need key", kind: .input, reason: "Which key?")
        configurePlugin(gatewayId: "g1")
        fake.kanbanNeedsByGateway["g1"] = KanbanNeedsScan(items: [need], failedBoards: [])
        model.kanbanTasks.needsInterval = .milliseconds(40)
        try await connectGateway("g1")
        await eventually("needs loop scheduled") { self.model.kanbanTasks.needsLoops["g1"] != nil && !self.model.kanban.needs.isEmpty }
        XCTAssertFalse(model.hasBackgroundWork, "Kanban never extends iOS background hold")

        // Going inactive stops the needs loop and sends zero scans while inactive.
        model.setAppActive(false)
        XCTAssertNil(model.kanbanTasks.needsLoops["g1"])
        let scansWhileInactive = fake.calls("kanbanNeedsYou g1").count
        try await Task.sleep(for: .milliseconds(90))
        XCTAssertEqual(fake.calls("kanbanNeedsYou g1").count, scansWhileInactive, "foreground-only on iOS")

        // Returning active withdraws open-task alert, checks immediately, and restarts the loop.
        model.setKanbanVisibleTask(paneId: "win-1", route: KanbanTaskRoute(gatewayId: "g1", board: "default", taskId: "t_blocked"))
        model.setAppActive(true)
        await eventually("immediate scan on activation") {
            self.fake.calls("kanbanNeedsYou g1").count > scansWhileInactive && self.model.kanbanTasks.needsLoops["g1"] != nil
        }
        XCTAssertTrue(notices.withdrawn.contains(kanbanNotificationIdentifier(gatewayId: "g1", board: "default", taskId: "t_blocked")))
    }

    func testTransientDiscoveryFailureRetriesOnNeedsCadenceAndStopsWhenMissing() async throws {
        let need = KanbanNeed(gateway: "g1", board: "default", boardName: "Default", taskId: "t_blocked", title: "Need key", kind: .input, reason: "Which key?")
        configurePlugin(gatewayId: "g1")
        fake.kanbanBoardsFailure["g1"] = .Connection(message: "timeout")
        fake.kanbanNeedsByGateway["g1"] = KanbanNeedsScan(items: [need], failedBoards: [])
        try await connectGateway("g1")

        await eventually("retry scheduled despite unknown availability") { self.model.kanbanTasks.needsLoops["g1"] != nil }
        XCTAssertEqual(model.kanbanState(for: "g1").availability, .unknown)
        XCTAssertTrue(fake.calls("kanbanNeedsYou g1").isEmpty)

        // Failure clears -> next cadence tick discovers plugin and scans needs.
        fake.kanbanBoardsFailure["g1"] = nil
        await model.triggerKanbanNeedsScan(gatewayId: "g1").value
        XCTAssertEqual(model.kanbanState(for: "g1").availability, .available)
        XCTAssertEqual(model.kanban.needs.map(\.taskId), ["t_blocked"])
        XCTAssertNotNil(model.kanbanTasks.needsLoops["g1"])

        // If retry later discovers plugin is missing, loop stops and sends zero further probes.
        model.forgetKanban(gatewayId: "g1")
        fake.kanbanBoardsByGateway.removeValue(forKey: "g1")
        fake.kanbanBoardsFailure["g1"] = .Connection(message: "timeout")
        model.onKanbanGatewayConnected("g1")
        await eventually("retry loop scheduled") { self.model.kanbanTasks.needsLoops["g1"] != nil }
        fake.kanbanBoardsFailure["g1"] = nil
        await model.triggerKanbanNeedsScan(gatewayId: "g1").value
        XCTAssertEqual(model.kanbanState(for: "g1").availability, .missing)
        XCTAssertNil(model.kanbanTasks.needsLoops["g1"])
        let probesBefore = fake.calls("kanbanBoards g1").count
        await model.triggerKanbanNeedsScan(gatewayId: "g1").value
        XCTAssertEqual(fake.calls("kanbanBoards g1").count, probesBefore)
    }

    func testOpenKanbanTaskPinsBoardRefusesPausedNeverFallsBackAndRoutesIpadWindowAndNoCrossGatewayBoard() async throws {
        // Gateway g1 has NO Kanban plugin; gateway g2 has Kanban + a need on board B ("research").
        configurePlugin(gatewayId: "g2")
        let needB = KanbanNeed(gateway: "g2", board: "research", boardName: "Research lab", taskId: "r1", title: "Review", kind: .review, reason: nil)
        fake.kanbanNeedsByGateway["g2"] = KanbanNeedsScan(items: [needB], failedBoards: [])
        try await connectGateway("g1")
        try await connectGateway("g2")
        await eventually("g2 need loaded") { self.model.kanban.needs.map(\.taskId) == ["r1"] }

        // Focused gateway g1 has no Kanban -> tab IS shown (for Needs you), but available gateways for g1 is EMPTY (never shows g2's board under g1).
        XCTAssertEqual(model.activeGateway?.id, "g1")
        XCTAssertTrue(model.isKanbanTabShown)
        XCTAssertTrue(model.kanbanAvailableGateways.isEmpty)

        // Notification tap on iPad scene S2 routes exclusively to window W2 (claimed via sceneSessionId).
        let r1Route = KanbanTaskRoute(gatewayId: "g2", board: "research", taskId: "r1")
        notices.tapKanban(r1Route, sceneSessionId: "S2")
        await eventually("task reveal routed to S2") { self.model.kanbanTaskToShow != nil }
        XCTAssertNil(model.claimKanbanTaskToShow(window: "W1", sceneSessionId: "S1"))
        let reveal = try XCTUnwrap(model.claimKanbanTaskToShow(window: "W2", sceneSessionId: "S2"))
        XCTAssertEqual(reveal.sceneSessionId, "S2")
        XCTAssertEqual(reveal.route, r1Route)
        XCTAssertEqual(model.activeGateway?.id, "g2")
        XCTAssertEqual(model.kanbanState(for: "g2").selectedBoard, "research")
        XCTAssertEqual(model.kanbanState(for: "g2").pinnedBoard, "research")

        // Scene opens pinned task -> reads task on board B, selects its column, and loads board B.
        let scene = KanbanSceneState()
        await scene.openPinnedTask(reveal.route, using: model)?.value
        XCTAssertEqual(scene.currentRoute, r1Route)
        XCTAssertEqual(model.kanbanState(for: "g2").shownColumn, "ready")
        XCTAssertNotNil(model.kanbanState(for: "g2").board)

        // Missing board never falls back to current board.
        model.lastNotice = nil
        await model.openKanbanTask(gatewayId: "g2", board: "vanished", taskId: "r1", inWindow: "W2")
        XCTAssertEqual(model.lastNotice, KanbanRules.taskUnavailableMessage)
        XCTAssertEqual(model.kanbanState(for: "g2").selectedBoard, "research")

        // Missing task (404) on pinned tap shows unavailable message and triggers rescan.
        let scansBefore404 = fake.calls("kanbanNeedsYou g2").count
        await scene.openPinnedTask(KanbanTaskRoute(gatewayId: "g2", board: "research", taskId: "gone"), using: model)?.value
        XCTAssertEqual(scene.detail(for: KanbanTaskRoute(gatewayId: "g2", board: "research", taskId: "gone")), .failed(KanbanRules.taskUnavailableMessage))
        await eventually("404 triggers rescan") { self.fake.calls("kanbanNeedsYou g2").count > scansBefore404 }

        // Paused gateway is never resumed on tap.
        model.lastNotice = nil
        _ = try model.setGatewayPaused(id: "g2", paused: true)
        await model.openKanbanTask(gatewayId: "g2", board: "research", taskId: "r1", inWindow: "W2")
        XCTAssertTrue(model.isGatewayPaused("g2"))
        XCTAssertEqual(model.lastNotice, KanbanRules.taskUnavailableMessage)
    }

    func testOpenKanbanTaskWaitsForColdStartDiscoveryAndReconnectWhileRejectingMissingAndFailed() async throws {
        configurePlugin(gatewayId: "g1")
        let connectGate = FakeGatewayClient.ReadGate()
        let boardsGate = FakeGatewayClient.ReadGate()
        fake.connectGate = { @Sendable in await connectGate.wait() }
        fake.kanbanBoardsGates = [boardsGate]
        model.kanbanTasks.tapWaitTimeout = .seconds(3)

        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("dialing") { connectGate.isWaiting }

        // Cold-start tap waits while connecting + discovering boards instead of failing immediately.
        let coldTap = model.launchOpenKanbanTask(KanbanTaskRoute(gatewayId: "g1", board: "research", taskId: "r1"), inWindow: "W1")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(model.lastNotice)
        XCTAssertNil(model.kanbanTaskToShow)
        connectGate.open()
        await eventually("probing boards") { boardsGate.isWaiting }
        XCTAssertNil(model.lastNotice)
        boardsGate.open()
        await coldTap.value
        XCTAssertEqual(model.kanbanTaskToShow?.route, KanbanTaskRoute(gatewayId: "g1", board: "research", taskId: "r1"))
        XCTAssertEqual(model.kanbanState(for: "g1").selectedBoard, "research")

        // Reconnect wait succeeds once connected again.
        model.kanbanTaskToShow = nil
        fake.connectGate = nil
        fake.emitConnectionState(gatewayId: "g1", status: .reconnecting(attempt: 1, delayMs: 1000, message: "resuming"))
        await eventually("reconnecting") { !self.model.isConnected("g1") }
        let resumeTap = model.launchOpenKanbanTask(KanbanTaskRoute(gatewayId: "g1", board: "default", taskId: "t_blocked"), inWindow: "W1")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(model.lastNotice)
        fake.emitConnectionState(gatewayId: "g1", status: .connected)
        await resumeTap.value
        XCTAssertEqual(model.kanbanTaskToShow?.route, KanbanTaskRoute(gatewayId: "g1", board: "default", taskId: "t_blocked"))

        // Missing gateway and failed gateway reject immediately.
        model.lastNotice = nil
        await model.openKanbanTask(gatewayId: "unknown", board: "default", taskId: "t1")
        XCTAssertEqual(model.lastNotice, KanbanRules.taskUnavailableMessage)

        model.lastNotice = nil
        fake.emitConnectionState(gatewayId: "g1", status: .failed(message: "offline"))
        await eventually("failed") { if case .failed = self.model.state(for: "g1") { true } else { false } }
        await model.openKanbanTask(gatewayId: "g1", board: "default", taskId: "t_blocked")
        XCTAssertEqual(model.lastNotice, KanbanRules.taskUnavailableMessage)
    }

    func testApprovePreReadConfirmationAndM1ReplyTransitions() async throws {
        configurePlugin(gatewayId: "g1")
        let revCard = makeCard("t_rev", title: "Approve copy", status: "review")
        fake.kanbanTaskByKey["g1/default/t_rev"] = makeDetail(revCard)
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "t_rev", using: model)?.value
        let revRoute = try XCTUnwrap(scene.currentRoute)

        // 1. Approve pre-read succeeds while task is in review -> opens confirm dialog; confirm calls kanbanApproveTask.
        await scene.requestApproveConfirmation(using: model).value
        XCTAssertTrue(scene.viewState(for: revRoute).confirmApprove)
        XCTAssertTrue(fake.calls("kanbanApproveTask").isEmpty)
        await scene.confirmApproveTask(using: model).value
        XCTAssertEqual(fake.calls("kanbanApproveTask"), ["kanbanApproveTask g1 t_rev default"])
        XCTAssertEqual(scene.detail(for: revRoute).value?.task.status, "done")
        XCTAssertFalse(scene.viewState(for: revRoute).confirmApprove)

        // 2. Stale Approve: task moved to running -> refused before dialog opens.
        fake.kanbanTaskByKey["g1/default/t_rev"] = makeDetail(makeCard("t_rev", title: "Approve copy", status: "running"))
        await scene.requestApproveConfirmation(using: model).value
        XCTAssertFalse(scene.viewState(for: revRoute).confirmApprove)
        XCTAssertTrue(scene.viewState(for: revRoute).actionError?.contains("running") == true)
        XCTAssertEqual(fake.calls("kanbanApproveTask").count, 1)

        // 3. Reply & resume partial failure (comment posted, not resumed): clears draft and shows server message (M1).
        await scene.openTask(gatewayId: "g1", taskId: "t_blocked", using: model)?.value
        let blkRoute = try XCTUnwrap(scene.currentRoute)
        scene.setCommentDraft("Use prod key", for: blkRoute)
        fake.kanbanReplyOutcome = KanbanReplyOutcome(commentPosted: true, resumed: false, message: "Reply posted; the task is now running")
        await scene.replyAndResume(using: model).value
        XCTAssertEqual(scene.viewState(for: blkRoute).commentDraft, "", "draft cleared once comment posted")
        XCTAssertEqual(scene.viewState(for: blkRoute).actionError, "Reply posted; the task is now running")

        // 4. Request changes happy path clears draft and moves to ready.
        fake.kanbanReplyOutcome = KanbanReplyOutcome(commentPosted: true, resumed: true, message: nil)
        scene.setCommentDraft("Please fix edge case", for: blkRoute)
        await scene.requestChanges(using: model).value
        XCTAssertEqual(scene.viewState(for: blkRoute).commentDraft, "")
        XCTAssertNil(scene.viewState(for: blkRoute).actionError)
        XCTAssertEqual(scene.detail(for: blkRoute).value?.task.status, "ready")

        // 5. Failed comment keeps draft intact and shows error.
        scene.setCommentDraft("Keep me", for: blkRoute)
        fake.kanbanWriteFailure = .Connection(message: "offline")
        await scene.requestChanges(using: model).value
        XCTAssertEqual(scene.viewState(for: blkRoute).commentDraft, "Keep me")
        XCTAssertTrue(scene.viewState(for: blkRoute).actionError?.contains("offline") == true)
    }

    func testP2pForegroundResumeRestoresNeedsLoopAndSuspendedTapWaitsForWake() async throws {
        configurePlugin(gatewayId: "p1")
        let need = KanbanNeed(gateway: "p1", board: "default", boardName: "Default", taskId: "t_blocked", title: "Need key", kind: .input, reason: "Key?")
        fake.kanbanNeedsByGateway["p1"] = KanbanNeedsScan(items: [need], failedBoards: [])
        var p2p = GatewayConfig(
            id: "p1", name: "P2P", endpoint: "", authToken: nil, operatorName: "ops", isActive: true,
            mode: "p2p", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        )
        p2p.p2pServerKey = String(repeating: "11", count: 32)
        p2p.p2pDeviceKeyId = "dev1"
        p2p.p2pDevicePublicKey = String(repeating: "22", count: 32)
        try model.addGateway(p2p)
        await eventually("p1 baselined") { self.model.kanban.needs.map(\.taskId) == ["t_blocked"] }

        // Background + suspend P2P; a notification tap arriving before wake waits instead of opening early.
        model.setAppActive(false)
        await model.suspendP2pInBackground()?.value
        model.kanbanTasks.tapWaitTimeout = .seconds(3)
        let fgGate = FakeGatewayClient.ReadGate()
        fake.appForegroundedGate = { @Sendable in await fgGate.wait() }
        let tap = model.launchOpenKanbanTask(KanbanTaskRoute(gatewayId: "p1", board: "research", taskId: "r1"), inWindow: "W1")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(model.kanbanTaskToShow, "suspended P2P tap waits for foreground wake")

        // Foreground resume: appDidBecomeActive + enqueueAppForeground restores .connected -> activation scan runs & tap opens.
        let scansBefore = fake.calls("kanbanNeedsYou p1").count
        model.setAppActive(true)
        let fg = model.enqueueAppForeground(keptAliveWithinGrace: false)
        await eventually("foreground waiting") { fgGate.isWaiting }
        fake.gatewayStatuses["p1"] = .connected
        fgGate.open()
        await fg.value
        await tap.value
        XCTAssertEqual(model.kanbanTaskToShow?.route, KanbanTaskRoute(gatewayId: "p1", board: "research", taskId: "r1"))
        await eventually("activation scan ran after P2P resume") {
            self.fake.calls("kanbanNeedsYou p1").count > scansBefore && self.model.kanbanTasks.needsLoops["p1"] != nil
        }

        // Foreground resume discovering core .disconnected hides needs and stops loop.
        fake.appForegroundedGate = nil
        fake.gatewayStatuses["p1"] = .disconnected
        await model.enqueueAppForeground(keptAliveWithinGrace: false).value
        XCTAssertTrue(model.kanban.needs.isEmpty)
        XCTAssertNil(model.kanbanTasks.needsLoops["p1"])
    }

    func testCancelledNeedsLoopAndStopAllNeedsDoNotClearReplacementHandles() async throws {
        configurePlugin(gatewayId: "g1")
        model.kanbanTasks.needsInterval = .milliseconds(40)
        try await connectGateway("g1")
        await eventually("loop scheduled") { self.model.kanbanTasks.needsLoops["g1"] != nil }

        // Replacing a sleeping loop must not let the cancelled old loop clear the replacement handle.
        model.syncKanbanNeedsLoop(gatewayId: "g1")
        model.syncKanbanNeedsLoop(gatewayId: "g1")
        try await Task.sleep(for: .milliseconds(60))
        XCTAssertNotNil(model.kanbanTasks.needsLoops["g1"])

        // stopAllKanbanNeeds bumps needsGenerations so an unwinding cancelled scan cannot clear a new scan's slot.
        let gate1 = FakeGatewayClient.ReadGate()
        let gate2 = FakeGatewayClient.ReadGate()
        fake.kanbanNeedsGates = [gate1, gate2]
        _ = model.triggerKanbanNeedsScan(gatewayId: "g1")
        await eventually("scan 1 waiting") { gate1.isWaiting }
        model.setAppActive(false)
        model.setAppActive(true)
        await eventually("scan 2 waiting") { gate2.isWaiting }
        let scansAtTwo = fake.calls("kanbanNeedsYou g1").count
        gate1.open()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertNotNil(model.kanbanTasks.activeNeedsScans["g1"])
        _ = model.triggerKanbanNeedsScan(gatewayId: "g1")
        XCTAssertEqual(fake.calls("kanbanNeedsYou g1").count, scansAtTwo, "single in-flight scan preserved")
        gate2.open()
        await eventually("scan 2 done") { self.model.kanbanTasks.activeNeedsScans["g1"] == nil }
    }

    func testReplyAndResumeClearsOriginatingDraftAndKeepsOutcomeAfterNavigatingToLinkedTask() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.selectKanbanBoard(gatewayId: "g1", slug: "research")

        let scene = KanbanSceneState()
        await scene.openTask(gatewayId: "g1", taskId: "r1", using: model)?.value
        let r1Route = try XCTUnwrap(scene.currentRoute)
        scene.setCommentDraft("Use prod key", for: r1Route)
        fake.kanbanReplyOutcome = KanbanReplyOutcome(commentPosted: true, resumed: false, message: "Reply posted; the task is now running")

        let writeGate = FakeGatewayClient.ReadGate()
        fake.kanbanWriteGates = [writeGate]
        let replyTask = scene.replyAndResume(using: model)
        await eventually("reply waiting") { writeGate.isWaiting }

        // User navigates to child task r2 while reply is still running.
        await scene.openLinkedTask("r2", using: model)?.value
        XCTAssertEqual(scene.currentRoute?.taskId, "r2")

        // Once commentPosted is true, r1's draft clears and outcome error stores even before reload finishes.
        let reloadGate = FakeGatewayClient.ReadGate()
        fake.kanbanTaskGates = [reloadGate]
        writeGate.open()
        await eventually("r1 reload waiting") { reloadGate.isWaiting }
        XCTAssertEqual(scene.viewState(for: r1Route).commentDraft, "")
        XCTAssertEqual(scene.viewState(for: r1Route).actionError, "Reply posted; the task is now running")

        reloadGate.open()
        await replyTask.value
        await scene.popTask(using: model)?.value
        XCTAssertEqual(scene.currentRoute, r1Route)
        XCTAssertEqual(scene.viewState(for: r1Route).commentDraft, "")
        XCTAssertEqual(scene.viewState(for: r1Route).actionError, "Reply posted; the task is now running")
    }

    func testIpadSecondWindowTapPreservesOtherWindowTaskDraftAndCover() async throws {
        configurePlugin(gatewayId: "g1")
        try await connectGateway("g1")
        await eventually("shown") { self.model.isKanbanShown("g1") }
        await model.refreshKanbanBoard(gatewayId: "g1")

        model.showingChats([], window: "W1")
        model.showingChats([], window: "W2")
        let coverKey = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(coverKey, window: "W1")
        model.screenCoverDidAppear(try XCTUnwrap(model.presentedScreenCover(inWindow: "W1")), window: "W1")
        model.openScreenCover(coverKey, window: "W2")
        model.screenCoverDidAppear(try XCTUnwrap(model.presentedScreenCover(inWindow: "W2")), window: "W2")

        let sceneA = KanbanSceneState()
        let sceneB = KanbanSceneState()
        await sceneA.openTask(gatewayId: "g1", taskId: "t_blocked", using: model)?.value
        let routeA = try XCTUnwrap(sceneA.currentRoute)
        sceneA.setCommentDraft("WIP reply", for: routeA)

        // Tap in window W2 for board B ("research") claims only W2 and dismisses only W2's cover.
        let routeB = KanbanTaskRoute(gatewayId: "g1", board: "research", taskId: "r1")
        notices.tapKanban(routeB, sceneSessionId: "S2")
        await eventually("reveal ready") { self.model.kanbanTaskToShow != nil }
        XCTAssertNil(model.claimKanbanTaskToShow(window: "W1", sceneSessionId: "S1"))
        let claimed = try XCTUnwrap(model.claimKanbanTaskToShow(window: "W2", sceneSessionId: "S2"))
        XCTAssertNil(model.presentedScreenCover(inWindow: "W2"), "receiving window cover dismissed")
        XCTAssertNotNil(model.presentedScreenCover(inWindow: "W1"), "other window cover preserved")

        // Window B opens board B task; Window A reconciles and keeps its pinned board A task and draft.
        await sceneB.openPinnedTask(claimed.route, using: model)?.value
        sceneA.reconcile(availableIds: model.kanbanAvailableGateways.map(\.id), activeId: model.activeGateway?.id, showsAll: model.sidebarShowsAllGateways)
        XCTAssertEqual(sceneB.currentRoute, routeB)
        XCTAssertEqual(sceneA.currentRoute, routeA)
        XCTAssertEqual(sceneA.viewState(for: routeA).commentDraft, "WIP reply")
    }

    // MARK: - Helpers

    private func connectGateway(_ id: String) async throws {
        let config = GatewayConfig(
            id: id,
            name: id.uppercased(),
            endpoint: "wss://gw.example/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: model.gateways.isEmpty,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        )
        try model.addGateway(config)
        await eventually("connected \(id)") { self.model.isConnected(id) }
    }

    private func configurePlugin(gatewayId: String, sharedTaskTitle: String = "Shared") {
        fake.kanbanBoardsByGateway[gatewayId] = [
            KanbanBoardInfo(slug: "default", name: "Default", description: nil, current: true, archived: false, total: 3, counts: nil),
            KanbanBoardInfo(slug: "research", name: "Research lab", description: nil, current: false, archived: false, total: 2, counts: nil),
        ]
        let currentBoard = makeBoard(
            cards: [
                makeCard("t_triage", title: "Sort inbox", status: "triage"),
                makeCard("t_todo", title: "Write docs", status: "todo", assignee: "writer"),
                makeCard("t_build", title: "Build feature", status: "running", assignee: "coder", currentRunStartedAt: 1_500),
                makeCard("t_review", title: "Review PR", status: "running", assignee: "reviewer"),
                makeCard("t_blocked", title: "Need key", status: "blocked", assignee: "coder"),
            ],
            now: 2_000
        )
        let researchBoard = makeBoard(
            cards: [makeCard("r1", title: "Read the papers", status: "ready")],
            now: 2_000
        )
        fake.kanbanBoardByKey["\(gatewayId)/-"] = currentBoard
        fake.kanbanBoardByKey["\(gatewayId)/default"] = currentBoard
        fake.kanbanBoardByKey["\(gatewayId)/research"] = researchBoard

        for board in ["-", "default"] {
            fake.kanbanTaskByKey["\(gatewayId)/\(board)/t_triage"] = makeDetail(
                makeCard("t_triage", title: "Sort inbox", status: "triage")
            )
            fake.kanbanTaskByKey["\(gatewayId)/\(board)/t_build"] = makeDetail(
                makeCard("t_build", title: "Build feature", status: "running", assignee: "coder")
            )
            fake.kanbanTaskByKey["\(gatewayId)/\(board)/t_blocked"] = makeDetail(
                makeCard("t_blocked", title: "Need key", status: "blocked", assignee: "coder")
            )
            fake.kanbanTaskByKey["\(gatewayId)/\(board)/shared"] = makeDetail(
                makeCard("shared", title: sharedTaskTitle, status: "todo")
            )
        }
        fake.kanbanTaskByKey["\(gatewayId)/research/r1"] = makeDetail(
            makeCard("r1", title: "Read the papers", status: "ready"),
            children: ["r2"]
        )
        fake.kanbanTaskByKey["\(gatewayId)/research/r2"] = makeDetail(
            makeCard("r2", title: "Summarise", status: "todo"),
            parents: ["r1"]
        )
    }

    private func makeCard(
        _ id: String,
        title: String? = nil,
        status: String = "todo",
        assignee: String? = nil,
        startedAt: Int64? = nil,
        currentRunStartedAt: Int64? = nil
    ) -> KanbanCard {
        KanbanCard(
            id: id,
            title: title ?? id.uppercased(),
            status: status,
            assignee: assignee,
            tenant: nil,
            priority: 0,
            createdAt: 1_000,
            startedAt: startedAt,
            currentRunStartedAt: currentRunStartedAt,
            completedAt: nil,
            latestSummary: nil,
            blockKind: nil,
            parentCount: 0,
            childCount: 0,
            commentCount: 0,
            progress: nil,
            warningCount: 0,
            warningSeverity: nil
        )
    }

    private func makeBoard(cards: [KanbanCard] = [], now: Int64? = nil) -> KanbanBoard {
        KanbanBoard(
            board: nil,
            columns: KanbanRules.columns.map { key in
                KanbanColumn(key: key, cards: cards.filter { $0.status == key })
            },
            tenants: [],
            assignees: Array(Set(cards.compactMap(\.assignee))).sorted(),
            latestEventId: 1,
            now: now
        )
    }

    private func makeDetail(
        _ card: KanbanCard,
        parents: [String] = [],
        children: [String] = []
    ) -> KanbanTaskDetail {
        KanbanTaskDetail(
            task: KanbanTask(
                id: card.id,
                title: card.title,
                body: "Body of \(card.id)",
                status: card.status,
                assignee: card.assignee,
                tenant: nil,
                priority: 0,
                createdBy: "user",
                createdAt: 1_000,
                startedAt: nil,
                currentRunStartedAt: nil,
                completedAt: nil,
                latestSummary: nil,
                result: nil,
                blockKind: nil,
                lastFailureError: nil,
                warningCount: 0,
                warningSeverity: nil
            ),
            comments: [],
            parents: parents.map { KanbanLinkedTask(id: $0, title: $0.uppercased(), status: "ready") },
            children: children.map { KanbanLinkedTask(id: $0, title: $0.uppercased(), status: "todo") },
            childResults: [],
            runs: [],
            attachments: []
        )
    }

    private func eventually(
        _ what: String,
        timeoutMs: Int = 5_000,
        file: StaticString = #filePath,
        line: UInt = #line,
        _ condition: () -> Bool
    ) async {
        let deadline = ContinuousClock.now + .milliseconds(timeoutMs)
        while !condition() {
            if ContinuousClock.now >= deadline {
                XCTFail("Timed out waiting for \(what); calls: \(fake.calls)", file: file, line: line)
                return
            }
            try? await Task.sleep(for: .milliseconds(10))
        }
    }
}
