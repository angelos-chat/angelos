import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 9 Slice 4: Menu Bar Extra summary, floating Quick Entry targeting/draft persistence,
/// and collapsible HUD activity/focus/grace-hold/Game-Overlay-Mode state machine.
@MainActor
final class Batch9OverlaysTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-slice4-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String = "g1") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func connectedGateway(_ id: String = "g1") async throws {
        try model.addGateway(gateway(id))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    func testMenuBarSummaryReflectsGatewaysRunningPendingAndSortedRecentSessions() async throws {
        XCTAssertEqual(model.menuBarIconName, "bolt.slash")
        XCTAssertEqual(model.menuBarSummary.statusLine, "No gateways configured")

        fake.sidebarRows["g1"] = [
            ProfileSessions(
                profile: FakeGatewayClient.profile("default"),
                sessions: [
                    SessionSummary(
                        sessionId: "s-old", profile: "default", title: "Older chat",
                        updatedAt: 100, startedAt: 50, messageCount: 2, running: false,
                        preview: nil, model: nil, source: nil
                    ),
                    SessionSummary(
                        sessionId: "s-new", profile: "default", title: "Active chat",
                        updatedAt: 500, startedAt: 200, messageCount: 5, running: true,
                        preview: nil, model: nil, source: nil
                    ),
                ],
                error: nil
            ),
        ]

        try await connectedGateway("g1")
        try model.addGateway(gateway("g2"))
        model.disconnect(gatewayId: "g2")
        await eventually("g2 disconnected") { !model.isConnected("g2") }
        await model.refreshSidebar(gatewayId: "g1")

        let idleSummary = model.menuBarSummary
        XCTAssertEqual(idleSummary.connectedCount, 1)
        XCTAssertEqual(idleSummary.totalGateways, 2)
        XCTAssertEqual(idleSummary.recentSessions.map(\.ref.sessionId), ["s-new", "s-old"])
        XCTAssertEqual(idleSummary.recentSessions.map(\.isRunning), [true, false])
        XCTAssertEqual(model.menuBarIconName, "terminal.fill")

        let ref = SessionRef(gatewayId: "g1", sessionId: "s-new")
        model.openSession(gatewayId: "g1", sessionId: "s-new", profile: "default", title: "Active chat")
        model.apply(.session(ref, .messageStart(turnId: "t1")))
        XCTAssertEqual(model.menuBarSummary.runningCount, 1)
        XCTAssertEqual(model.menuBarIconName, "sparkles")

        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "p1", executionGeneration: 1, command: "ls", description: "", choices: ["once"], replayed: false
        ))))
        XCTAssertEqual(model.menuBarSummary.pendingPromptCount, 1)
        XCTAssertEqual(model.menuBarIconName, "bubble.left.and.exclamationmark.bubble.right.fill")
        XCTAssertTrue(model.menuBarSummary.statusLine.contains("1/2 connected"))
        XCTAssertTrue(model.menuBarSummary.statusLine.contains("1 running"))
        XCTAssertTrue(model.menuBarSummary.statusLine.contains("1 awaiting input"))
    }

    func testQuickEntryPreservesDraftOnCloseBlocksDisconnectedTargetAndRoutesSubmissions() async throws {
        model.openQuickEntry()
        model.quickEntry.draft = "unsent thought"
        model.closeQuickEntry()
        XCTAssertFalse(model.quickEntry.isOpen)
        XCTAssertEqual(model.quickEntry.draft, "unsent thought")

        // No connected gateway: submit sets error, preserves draft, sends nothing.
        XCTAssertFalse(model.quickEntryHasConnectedTarget)
        await model.submitQuickEntry()
        XCTAssertNotNil(model.quickEntry.error)
        XCTAssertEqual(model.quickEntry.draft, "unsent thought")
        XCTAssertEqual(fake.calls("submitPrompt"), [])

        fake.sidebarRows["g1"] = [
            ProfileSessions(
                profile: FakeGatewayClient.profile("default"),
                sessions: [FakeGatewayClient.summary("s-existing", title: "Existing")],
                error: nil
            ),
        ]
        try await connectedGateway("g1")
        await model.refreshSidebar(gatewayId: "g1")

        // Route to New Session: clears draft, closes Quick Entry, submits into created-1.
        model.openQuickEntry()
        model.selectQuickEntryTarget(QuickEntryTarget.newSession.id)
        model.quickEntry.draft = "Start fresh task"
        await model.submitQuickEntry()
        XCTAssertFalse(model.quickEntry.isOpen)
        XCTAssertEqual(model.quickEntry.draft, "")
        await eventually("new session prompt submitted") {
            fake.calls("submitPrompt").contains("submitPrompt created-1 Start fresh task")
        }

        // Route to specific recent session target.
        let sessionTarget = QuickEntryTarget.session(
            SessionRef(gatewayId: "g1", sessionId: "s-existing"),
            profile: "default",
            title: "Existing"
        )
        model.openQuickEntry()
        model.selectQuickEntryTarget(sessionTarget.id)
        model.quickEntry.draft = "Continue thread"
        await model.submitQuickEntry()
        await eventually("existing session prompt submitted") {
            fake.calls("submitPrompt").contains("submitPrompt s-existing Continue thread")
        }
    }

    func testHudBandExpandsOnFocusRunningFallingEdgeHoldPendingInputAndGameOverlay() async throws {
        try await connectedGateway("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "s-hud")
        model.openSession(gatewayId: "g1", sessionId: "s-hud", profile: "default", title: "HUD")
        model.hud.holdDuration = .milliseconds(50)

        model.openHud()
        XCTAssertTrue(model.hud.isOpen)
        XCTAssertTrue(model.hudBandVisible, "opening HUD bumps recent activity")

        await eventually("band collapses after recent hold elapses") { !self.model.hudBandVisible }

        model.setHudComposerFocus(true)
        XCTAssertTrue(model.hudBandVisible)
        model.setHudComposerFocus(false)
        await eventually("band collapses after focus leaves") { !self.model.hudBandVisible }

        // Running keeps band visible; falling edge keeps graceHold until holdDuration elapses.
        model.apply(.session(ref, .messageStart(turnId: "t1")))
        XCTAssertTrue(model.hudBandVisible)
        model.apply(.session(ref, .messageComplete(text: "Done", status: "complete", reasoning: nil, error: nil)))
        XCTAssertTrue(model.hudBandVisible, "falling edge holds transcript across HUD_RECENT_HOLD_MS")

        await eventually("band collapses after falling-edge hold expires") { !self.model.hudBandVisible }

        // Pending approval keeps HUD open indefinitely until settled.
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "ap1", executionGeneration: 1, command: "pwd", description: "", choices: ["once"], replayed: false
        ))))
        await eventually("recent activity hold elapses while approval pins HUD") { !self.model.hud.recentActivity }
        XCTAssertTrue(model.hudBandVisible)
        model.apply(.session(ref, .promptSettled(promptId: "ap1")))
        XCTAssertFalse(model.hudBandVisible)

        // Game Overlay Mode pins transcript visible regardless of idle timers.
        model.setHudGameOverlayMode(true)
        XCTAssertTrue(model.hudBandVisible)
        model.setHudGameOverlayMode(false)
        XCTAssertFalse(model.hudBandVisible)

        model.closeHud()
        XCTAssertFalse(model.hud.isOpen)
    }
}
