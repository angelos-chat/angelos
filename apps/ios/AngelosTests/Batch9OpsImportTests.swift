import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 9 Slice 3: Command Center (status, logs, analytics, system stats, curator) and
/// Session Import (`session.foreign.list` / `preview` / `import`).
@MainActor
final class Batch9OpsImportTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-slice3-\(UUID().uuidString)"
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

    func testCommandCenterLoadsAllConnectorTabsAndExcludesDroppedHostOps() async throws {
        try await connectedGateway("g1")
        model.showCommandCenter()
        XCTAssertTrue(model.commandCenter.shown)
        XCTAssertTrue(model.hasOpenSheet)

        await eventually("status loaded") { model.commandCenter.status?.value != nil }
        XCTAssertEqual(model.commandCenter.status?.value?.version, "1.9.0")
        XCTAssertFalse(CommandCenterState.droppedCapabilities.isEmpty)

        model.commandCenter.logLevel = "ERROR"
        model.commandCenter.logSearch = "timeout"
        model.selectCommandCenterTab(.logs)
        await eventually("logs loaded") { model.commandCenter.logs?.value != nil }
        XCTAssertEqual(model.commandCenter.logs?.value?.lines, ["ERROR upstream timeout"])
        XCTAssertEqual(model.commandCenter.logs?.value?.exists, true)

        model.commandCenter.logFile = "missing"
        model.commandCenter.logLevel = "ALL"
        model.commandCenter.logSearch = ""
        await model.refreshCommandCenterLogs()
        XCTAssertEqual(model.commandCenter.logs?.value?.lines, [])
        XCTAssertEqual(model.commandCenter.logs?.value?.exists, false)

        model.selectCommandCenterTab(.usage)
        await eventually("analytics loaded") { model.commandCenter.analytics?.value != nil }
        XCTAssertEqual(model.commandCenter.analytics?.value?.totals.totalSessions, 4)

        await model.loadCommandCenterAnalytics(days: 90, force: true)
        XCTAssertEqual(model.commandCenter.analytics?.value?.periodDays, 90)

        model.selectCommandCenterTab(.system)
        await eventually("system stats loaded") { model.commandCenter.systemStats?.value != nil }
        XCTAssertEqual(model.commandCenter.systemStats?.value?.hostname, "hermes-box")

        model.selectCommandCenterTab(.curator)
        await eventually("curator loaded") { model.commandCenter.curator?.value != nil }
        await model.setCommandCenterCuratorPaused(true)
        XCTAssertEqual(model.commandCenter.curator?.value?.paused, true)
        await model.runCommandCenterCurator()
        XCTAssertTrue(model.commandCenter.curatorNotice?.contains("Started curator run") == true)

        model.closeCommandCenter()
        XCTAssertFalse(model.commandCenter.shown)
        XCTAssertFalse(model.hasOpenSheet)
    }

    func testSessionImportFiltersPreviewsImportsAndOpensSession() async throws {
        try await connectedGateway("g1")
        model.showSessionImport()
        XCTAssertTrue(model.sessionImport.shown)

        await eventually("foreign sessions loaded") { model.sessionImport.rows.count == 2 }
        XCTAssertEqual(model.sessionImport.host, "hermes-box")

        model.setSessionImportSource(.claude)
        await eventually("filtered to claude") {
            model.sessionImport.rows.count == 1 && model.sessionImport.rows.first?.source == "claude"
        }

        model.selectForeignSession("claude:1")
        await eventually("preview loaded") { model.sessionImport.preview?.value != nil }
        XCTAssertEqual(model.sessionImport.preview?.value?.messages.count, 2)
        XCTAssertNil(model.sessionImport.preview?.value?.alreadyImported)

        await model.importOrOpenSelectedForeignSession()
        XCTAssertFalse(model.sessionImport.shown)
        XCTAssertEqual(fake.opsStorage.importedIds["claude:1"], "imported-1")
        XCTAssertEqual(model.selectedTab?.ref, SessionRef(gatewayId: "g1", sessionId: "imported-1"))

        // Opening an already-imported row does not re-import; it opens the existing session directly.
        model.showSessionImport()
        await eventually("reopened rows") { model.sessionImport.rows.count == 2 }
        model.selectForeignSession("claude:1")
        await eventually("preview shows alreadyImported") {
            model.sessionImport.preview?.value?.alreadyImported == "imported-1"
        }
        let callsBefore = fake.calls("sessionForeignImport").count
        await model.importOrOpenSelectedForeignSession()
        XCTAssertEqual(fake.calls("sessionForeignImport").count, callsBefore)
        XCTAssertEqual(model.selectedTab?.ref, SessionRef(gatewayId: "g1", sessionId: "imported-1"))
    }
}
