import Foundation

// Regression: a cancelled automatic attempt queued between an in-flight dial and a newer
// owner tap must keep the per-gateway connect chain serialized.
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class ConnectQueueOrderingTests: XCTestCase {
    func testCancelledAutomaticBridgeMustPreserveOwnerSerialization() async throws {
        try await reproduce(viaStartup: false)
    }

    func testCancelledStartupConnectMustPreserveOwnerSerialization() async throws {
        try await reproduce(viaStartup: true)
    }

    private func reproduce(viaStartup: Bool) async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        try manager.addGateway(config: GatewayConfig(
            id: "lan", name: "Review fake", endpoint: "ws://192.0.2.1/api/ws", authToken: nil,
            operatorName: "test", isActive: true, mode: "remote", sshHost: nil, sshUser: nil,
            sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        let model = HermesAppModel(manager: manager, client: fake, defaults: UserDefaults(suiteName: UUID().uuidString)!)
        defer { model.shutdown(); try? FileManager.default.removeItem(at: dir) }
        let firstGate = StepGate()
        let newerFinished = expectation(description: "newer owner connect must wait for first dial")
        newerFinished.isInverted = true
        fake.connectGate = {
            if fake.calls("connect lan").count == 1 { await firstGate.enter() }
        }
        let first = model.startConnectTask(gatewayId: "lan", interactive: true)
        await firstGate.waitForEntry()
        let automatic: Task<Void, Never>
        let owner: Task<Void, Never>
        if viaStartup {
            // Force the legal ordering: launch queues its automatic attempt; an owner tap
            // and initial offline report arrive before that automatic task executes.
            var queuedOwner: Task<Void, Never>?
            let startupQueued = expectation(description: "startup connect queued")
            model.connectQueueObserverForTesting = { event in
                guard event != nil else { return }
                model.connectQueueObserverForTesting = nil
                queuedOwner = model.startConnectTask(gatewayId: "lan", interactive: true)
                _ = model.enqueueNetworkChange(isOnline: false)
                startupQueued.fulfill()
            }
            automatic = Task { await model.start() }
            await fulfillment(of: [startupQueued], timeout: 1)
            owner = try XCTUnwrap(queuedOwner)
        } else {
            automatic = model.startConnectTask(gatewayId: "lan", automatic: true)
            owner = model.startConnectTask(gatewayId: "lan", interactive: true)
            _ = model.enqueueNetworkChange(isOnline: false)
        }
        let finished = Task {
            await owner.value
            newerFinished.fulfill()
        }
        await fulfillment(of: [newerFinished], timeout: 0.2)
        XCTAssertEqual(fake.calls("connect lan").count, 1, "new owner dial must not bypass an unfinished predecessor via a cancelled automatic task")
        // The older dial fails after the newer dial succeeds if serialization is broken.
        fake.connectFailureAfterGate = HermesError.NotConnected
        await firstGate.releaseAll()
        await first.value
        await automatic.value
        await owner.value
        await finished.value
        await model.waitForAllConnectsSettled()
        XCTAssertTrue(model.isConnected("lan"), "older failure must not overwrite newer owner's successful connection")
    }
}
