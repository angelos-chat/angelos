import Foundation
import HermesCore
import XCTest
@testable import Angelos

final class ConnectionDisplayTests: XCTestCase {
    func testDebounceThresholdsAndEscalationCopy() {
        XCTAssertEqual(
            ConnectionDisplay.resolve(status: .connected, isOnline: true, elapsed: 10).level,
            .hidden
        )
        XCTAssertEqual(
            ConnectionDisplay.resolve(status: .connecting, isOnline: true, elapsed: 0).level,
            .hidden
        )
        XCTAssertEqual(
            ConnectionDisplay.resolve(
                status: .reconnecting(attempt: 0, message: "blip"),
                isOnline: true,
                elapsed: 1.49
            ).level,
            .hidden
        )

        let quietConnecting = ConnectionDisplay.resolve(
            status: .connecting,
            isOnline: true,
            elapsed: 1.5,
            transport: .p2p
        )
        XCTAssertEqual(quietConnecting.level, .quiet)
        XCTAssertEqual(quietConnecting.title, "Finding the server over P2P…")
        XCTAssertTrue(quietConnecting.showsSpinner)

        // Idle chat: plain "Reconnecting…" without claiming a turn continues on the gateway.
        let quietIdle = ConnectionDisplay.resolve(
            status: .reconnecting(attempt: 1, message: "blip"),
            isOnline: true,
            elapsed: 3.0,
            isRunning: false
        )
        XCTAssertEqual(quietIdle.level, .quiet)
        XCTAssertEqual(quietIdle.title, "Reconnecting…")
        XCTAssertTrue(quietIdle.showsSpinner)

        // Running chat: notes that the turn continues on the gateway.
        let quietRunning = ConnectionDisplay.resolve(
            status: .reconnecting(attempt: 1, message: "blip"),
            isOnline: true,
            elapsed: 3.0,
            isRunning: true
        )
        XCTAssertEqual(quietRunning.level, .quiet)
        XCTAssertEqual(quietRunning.title, "Reconnecting… Turn continues on gateway.")

        // Escalated at >= 5s or attempt >= 2 with reason and retry delay.
        let escalatedByTime = ConnectionDisplay.resolve(
            status: .reconnecting(attempt: 1, message: "socket reset"),
            isOnline: true,
            elapsed: 5.0,
            delayMs: 3_500,
            isRunning: false
        )
        XCTAssertEqual(escalatedByTime.level, .escalated)
        XCTAssertEqual(escalatedByTime.title, "Reconnecting (attempt 2)")
        XCTAssertEqual(escalatedByTime.detail, "socket reset · Retrying in 4s")
        XCTAssertTrue(escalatedByTime.showsSpinner)

        let escalatedByAttempt = ConnectionDisplay.resolve(
            status: .reconnecting(attempt: 2, message: "timeout"),
            isOnline: true,
            elapsed: 0.2,
            delayMs: 8_000,
            isRunning: true
        )
        XCTAssertEqual(escalatedByAttempt.level, .escalated)
        XCTAssertEqual(escalatedByAttempt.title, "Reconnecting (attempt 3)")
        XCTAssertEqual(escalatedByAttempt.detail, "Turn continues on gateway. · timeout · Retrying in 8s")
    }

    func testDisconnectedFailedAndOfflineCopy() {
        let disconnected = ConnectionDisplay.resolve(
            status: .disconnected,
            isOnline: true,
            elapsed: 0
        )
        XCTAssertEqual(disconnected.level, .disconnected)
        XCTAssertEqual(disconnected.title, "Disconnected")
        XCTAssertEqual(disconnected.actionTitle, "Connect")
        XCTAssertFalse(disconnected.showsSpinner)

        let failed = ConnectionDisplay.resolve(
            status: .failed(message: "Bad token"),
            isOnline: true,
            elapsed: 0
        )
        XCTAssertEqual(failed.level, .failed)
        XCTAssertEqual(failed.title, "Bad token")
        XCTAssertEqual(failed.actionTitle, "Reconnect")
        XCTAssertTrue(failed.isError)
        XCTAssertFalse(failed.showsSpinner)

        let offline = ConnectionDisplay.resolve(
            status: .reconnecting(attempt: 4, message: "dropped"),
            isOnline: false,
            elapsed: 12,
            delayMs: 8_000,
            isRunning: true
        )
        XCTAssertEqual(offline.level, .offline)
        XCTAssertEqual(offline.title, "No internet connection")
        XCTAssertEqual(offline.systemImage, "wifi.slash")
        XCTAssertNil(offline.actionTitle)
        XCTAssertFalse(offline.showsSpinner)
    }

    func testNextThresholdDelay() {
        XCTAssertEqual(
            ConnectionDisplay.nextThresholdDelay(status: .connecting, isOnline: true, elapsed: 0.5) ?? -1,
            1.0,
            accuracy: 0.001
        )
        XCTAssertEqual(
            ConnectionDisplay.nextThresholdDelay(status: .reconnecting(attempt: 1, message: ""), isOnline: true, elapsed: 2.0) ?? -1,
            3.0,
            accuracy: 0.001
        )
        XCTAssertNil(
            ConnectionDisplay.nextThresholdDelay(status: .reconnecting(attempt: 2, message: ""), isOnline: true, elapsed: 0.5)
        )
        XCTAssertNil(
            ConnectionDisplay.nextThresholdDelay(status: .connecting, isOnline: false, elapsed: 0.5)
        )
    }

    /// The rows show nothing in the first 1.5 s, so no view of theirs can wait for it: the model
    /// must move the time they go by.
    @MainActor
    func testTheModelMovesTheRowsPastTheDebounceWhileAGatewayConnects() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let suite = "hermes-conn-looks-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        let model = HermesAppModel(
            manager: try MultiGatewayManager(configDir: dir.path), client: FakeGatewayClient(), defaults: defaults
        )
        defer {
            model.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: dir)
        }
        func shown() -> ConnectionDisplay.Level {
            model.connectionBanner(for: "g1", at: model.connectionLooks["g1"]).level
        }

        model.apply(.connection(gatewayId: "g1", status: .connecting))
        XCTAssertNotNil(model.connectionLooks["g1"])
        XCTAssertEqual(shown(), .hidden)
        for _ in 0..<60 where shown() == .hidden { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertEqual(shown(), .quiet, "nobody touched the model: it looked again by itself")

        model.apply(.connection(gatewayId: "g1", status: .connected))
        XCTAssertNil(model.connectionLooks["g1"])
        XCTAssertEqual(shown(), .hidden)
    }

    @MainActor
    func testAppModelTracksPhaseStartDelayOfflineAndHistoryLoading() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let suite = "hermes-conn-display-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        let fake = FakeGatewayClient()
        let model = HermesAppModel(
            manager: try MultiGatewayManager(configDir: dir.path),
            client: fake,
            defaults: defaults
        )
        defer {
            model.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: dir)
        }

        let base = ContinuousClock.now
        var clock = base
        model.now = { clock }

        model.apply(.connection(gatewayId: "g1", status: .connecting))
        XCTAssertEqual(model.connectionPhaseStarts["g1"], base)
        XCTAssertEqual(model.connectionBanner(for: "g1", at: base.advanced(by: .seconds(1))).level, .hidden)
        XCTAssertEqual(model.connectionBanner(for: "g1", at: base.advanced(by: .seconds(2))).level, .quiet)

        clock = base.advanced(by: .seconds(2))
        model.apply(.connection(gatewayId: "g1", status: .reconnecting(attempt: 0, delayMs: 4_000, message: "blip")))
        XCTAssertEqual(model.connectionPhaseStarts["g1"], base, "Connecting -> Reconnecting preserves start timestamp")
        XCTAssertEqual(model.reconnectDelaysMs["g1"], 4_000)
        let escalated = model.connectionBanner(for: "g1", at: base.advanced(by: .seconds(5)))
        XCTAssertEqual(escalated.level, .escalated)
        XCTAssertEqual(escalated.detail, "blip · Retrying in 4s")

        _ = model.handleNetworkPathEvent(.changed(.unsatisfied))
        XCTAssertFalse(model.isNetworkOnline)
        XCTAssertEqual(model.connectionBanner(for: "g1", at: base.advanced(by: .seconds(6))).level, .offline)
        _ = model.handleNetworkPathEvent(.changed(.satisfied))
        XCTAssertTrue(model.isNetworkOnline)

        model.apply(.connection(gatewayId: "g1", status: .connected))
        XCTAssertNil(model.connectionPhaseStarts["g1"])
        XCTAssertNil(model.reconnectDelaysMs["g1"])

        // History reload toggles historyLoading while resumeSession is in flight.
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        _ = model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1"))
        for _ in 0..<400 where model.sessions[SessionRef(gatewayId: "g1", sessionId: "s1")]?.historyLoaded != true {
            try? await Task.sleep(for: .milliseconds(5))
        }
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        XCTAssertEqual(model.sessionBox(for: ref)?.historyLoading, false)

        let gate = StepGate()
        fake.resumeSessionGate = { @Sendable in await gate.enter() }
        let resyncTask = Task { await model.resync(ref) }
        await gate.waitForEntry(1)
        XCTAssertEqual(model.sessionBox(for: ref)?.historyLoading, true)
        fake.resumeSessionGate = nil
        await gate.releaseAll()
        await resyncTask.value
        XCTAssertEqual(model.sessionBox(for: ref)?.historyLoading, false)
    }

    func testPausedTakesPrecedenceOverOfflineFailedAndReconnecting() {
        for status in [
            ConnectionDisplay.InputStatus.disconnected,
            .connecting,
            .connected,
            .reconnecting(attempt: 3, message: "timeout"),
            .failed(message: "Connection refused"),
        ] {
            let p = ConnectionDisplay.resolve(status: status, isOnline: false, elapsed: 10, paused: true)
            XCTAssertEqual(p.level, .paused)
            XCTAssertEqual(p.title, "Paused")
            XCTAssertEqual(p.actionTitle, "Resume")
            XCTAssertFalse(p.isError)
            XCTAssertNil(ConnectionDisplay.nextThresholdDelay(status: status, isOnline: true, elapsed: 0, paused: true))
        }
    }
}
