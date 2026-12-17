import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// A network change (`NetworkPathWatch` → `handleNetworkPathEvent` / `enqueueNetworkChange`) makes
/// the core check the sockets that are open or redialling. A gateway whose dial failed has no
/// socket: with the app in front and a dial-able path (`.satisfied` or `.requiresConnection`), the
/// model dials it after that check (`connectIdleGateways`). Bursts collapse to the latest change,
/// only `.unsatisfied` blocks automatic redials (including initial offline launch status, pre-start
/// updates, and queued automatic dials), and slow network checks never block
/// `suspendP2pInBackground()`.
///
/// Every test here is deterministic: explicit gates and completion signals (`StepGate`,
/// `waitForConnectSettled`, `waitForAllConnectsSettled`) replace all wall-clock sleeps and polling.
@MainActor
final class NetworkChangeRedialTests: XCTestCase {
    private var configDir: URL!
    private var manager: MultiGatewayManager!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    private let unreachable = HermesError.Connection(message: "IO error: No route to host (os error 65)")
    private let validServerKey = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"

    /// A gateway on the home Wi-Fi: out of reach on cellular.
    private let lan = GatewayConfig(
        id: "lan", name: "Home", endpoint: "ws://192.168.1.20:8642/api/ws", authToken: nil, operatorName: "Angelo",
        isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
        credentialKind: "session_token"
    )

    /// A gateway reachable on any network.
    private let office = GatewayConfig(
        id: "office", name: "Office", endpoint: "wss://office.example.com/api/ws", authToken: nil, operatorName: "Angelo",
        isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
        credentialKind: "session_token"
    )

    private var p2p: GatewayConfig {
        GatewayConfig(
            id: "p2p", name: "HomeBox", endpoint: "ws://hermes-p2p.invalid/api/ws", authToken: nil, operatorName: "Angelo",
            isActive: false, mode: "p2p", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token", p2pServerKey: validServerKey, p2pDeviceKeyId: "key-p2p",
            p2pDevicePublicKey: validServerKey, p2pLabel: "HomeBox", p2pPending: false
        )
    }

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent("network-redial-\(UUID().uuidString)")
        fake = FakeGatewayClient()
    }

    override func tearDown() async throws {
        if let model, !model.isShutDown { model.shutdown() }
        model = nil
        manager = nil
        try? FileManager.default.removeItem(at: configDir)
    }

    private func dials(_ gatewayId: String) -> Int { fake.calls("connect \(gatewayId)").count }

    private func isFailed(_ gatewayId: String) -> Bool {
        if case .failed = model.state(for: gatewayId) { return true }
        return false
    }

    /// The model at launch, with these gateways already saved.
    private func launch(saved: [GatewayConfig]) throws {
        manager = try MultiGatewayManager(configDir: configDir.path)
        for gateway in saved { try manager.addGateway(config: gateway) }
        model = HermesAppModel(manager: manager, client: fake, defaults: UserDefaults(suiteName: UUID().uuidString)!)
    }

    /// The app at launch on cellular: every dial of `saved` fails, then the network is usable again
    /// for the dials after it.
    private func launchOnCellular(saved: [GatewayConfig]) async throws {
        try launch(saved: saved)
        fake.fail["connect"] = unreachable
        await model.start()
        for gateway in saved {
            XCTAssertTrue(isFailed(gateway.id), "\(gateway.id): the first dial failed")
            XCTAssertEqual(dials(gateway.id), 1)
        }
        fake.fail["connect"] = nil
    }

    // MARK: - In front

    func testANetworkChangeInFrontDialsTheGatewaysWhoseFirstDialFailed() async throws {
        try await launchOnCellular(saved: [lan, p2p, office])
        // The owner reconnected one by hand: the core keeps that socket, the model leaves it alone.
        await model.connect(gatewayId: office.id)
        XCTAssertEqual(model.state(for: office.id), .connected)

        // The phone joins the home Wi-Fi.
        await model.enqueueNetworkChange().value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(model.state(for: lan.id), .connected)
        XCTAssertEqual(model.state(for: p2p.id), .connected)
        XCTAssertEqual(dials(lan.id), 2)
        XCTAssertEqual(dials(p2p.id), 2, "the runtime is awake: the P2P gateway is dialled too")
        XCTAssertEqual(dials(office.id), 2, "a connected gateway is not dialled again")

        // The core's check came first.
        let calls = fake.calls
        let checked = try XCTUnwrap(calls.firstIndex(of: "networkChanged"))
        let redialled = try XCTUnwrap(calls.lastIndex(of: "connect lan"))
        XCTAssertLessThan(checked, redialled)
    }

    func testANetworkChangeLeavesAGatewayThatIsStillDiallingAlone() async throws {
        try await launchOnCellular(saved: [lan])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        let dial = Task { await self.model.connect(gatewayId: self.lan.id) }
        await gate.waitForEntry(1)
        XCTAssertEqual(dials(lan.id), 2)

        await model.enqueueNetworkChange().value
        XCTAssertTrue(fake.calls.contains("networkChanged"))
        XCTAssertEqual(dials(lan.id), 2, "the dial under way is not doubled")

        await gate.releaseAll()
        await dial.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(model.state(for: lan.id), .connected)
        XCTAssertEqual(dials(lan.id), 2)
    }

    // MARK: - Coalescing, offline path, non-blocking suspend, launch guard (agy 2, claude 2, claude 6)

    func testSynchronousBurstOfNetworkChangesCoalescesToOneCheckAndOneRedial() async throws {
        try await launchOnCellular(saved: [lan])
        fake.fail["connect"] = unreachable

        let t1 = model.enqueueNetworkChange()
        let t2 = model.enqueueNetworkChange()
        let t3 = model.enqueueNetworkChange()
        let t4 = model.enqueueNetworkChange()
        await t1.value
        await t2.value
        await t3.value
        await t4.value
        await model.waitForConnectSettled(gatewayId: lan.id)

        XCTAssertEqual(fake.calls("networkChanged").count, 1, "synchronous burst collapses to one networkChanged pass")
        XCTAssertEqual(dials(lan.id), 2, "fast-failing gateway is dialled once for the entire burst")
    }

    func testBurstDuringInFlightNetworkCheckCollapsesToOneFollowUpPassAndTriggersNoSpuriousRetry() async throws {
        try await launchOnCellular(saved: [lan])
        let checkGate = StepGate()
        fake.networkChangedGate = { @Sendable in await checkGate.enter() }
        let dialGate = StepGate()
        fake.connectGate = { @Sendable in await dialGate.enter() }
        fake.connectFailureAfterGate = unreachable

        let c1 = model.enqueueNetworkChange()
        await checkGate.waitForEntry(1)

        // Burst three more path updates while Check #1 is in flight.
        let c2 = model.enqueueNetworkChange()
        let c3 = model.enqueueNetworkChange()
        let c4 = model.enqueueNetworkChange()

        // Release Check #1: superseded by c4, so it must NOT dial; c2 and c3 skip without calling
        // networkChanged; only c4 runs the single coalesced follow-up check.
        await checkGate.releaseNext(1)
        await c1.value
        await c2.value
        await c3.value
        await checkGate.waitForEntry(2)
        XCTAssertEqual(fake.calls("networkChanged").count, 2, "in-flight check + one coalesced check for the burst")
        XCTAssertEqual(dials(lan.id), 1, "superseded Check #1 must not dial")

        // Release c4: dials once (Dial 2 held on dialGate).
        await checkGate.releaseAll()
        await c4.value
        await dialGate.waitForEntry(1)
        XCTAssertEqual(dials(lan.id), 2)

        // Dial 2 fails: there are no stale queued updates left behind to trigger a spurious retry.
        await dialGate.releaseAll()
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(isFailed(lan.id))
        XCTAssertEqual(dials(lan.id), 2, "stale queued updates must never trigger a spurious retry")
        XCTAssertEqual(fake.calls("networkChanged").count, 2)
    }

    func testUnsatisfiedPathNeverDialsAndSupersedesPendingOnlineChange() async throws {
        try await launchOnCellular(saved: [lan])

        // 1. Offline transition does not run networkChanged or dial failed gateways.
        await model.enqueueNetworkChange(isOnline: false).value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(fake.calls("networkChanged"), [])
        XCTAssertEqual(dials(lan.id), 1)
        XCTAssertTrue(isFailed(lan.id))

        // 2. Foreground return while still offline does not dial either.
        model.setAppActive(false)
        model.appDidBecomeActive()
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(dials(lan.id), 1, "never dial while path is .unsatisfied")

        // 3. An online check in flight followed by .unsatisfied before it ends must not dial.
        let checkGate = StepGate()
        fake.networkChangedGate = { @Sendable in await checkGate.enter() }
        let online = model.enqueueNetworkChange(isOnline: true)
        await checkGate.waitForEntry(1)
        await model.enqueueNetworkChange(isOnline: false).value
        await checkGate.releaseAll()
        await online.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(dials(lan.id), 1, "offline update superseded the in-flight online check")

        // 4. An in-flight dial failing while .unsatisfied does not auto-retry even after activation.
        fake.networkChangedGate = nil
        let dialGate = StepGate()
        fake.connectGate = { @Sendable in await dialGate.enter() }
        fake.connectFailureAfterGate = unreachable
        let manual = Task { await self.model.connect(gatewayId: self.lan.id, interactive: true) }
        await dialGate.waitForEntry(1)
        model.setAppActive(false)
        model.appDidBecomeActive()
        await dialGate.releaseAll()
        await manual.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(dials(lan.id), 2, "no automatic retry while path is .unsatisfied")

        // 5. Path becomes .satisfied: dials and connects.
        fake.connectGate = nil
        await model.enqueueNetworkChange(isOnline: true).value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 3)
    }

    func testInFlightNetworkChangeDoesNotBlockSuspendP2pInBackground() async throws {
        try await launchOnCellular(saved: [lan, p2p])
        let checkGate = StepGate()
        fake.networkChangedGate = { @Sendable in await checkGate.enter() }

        // Start a slow networkChanged() check and hold it open.
        let change = model.enqueueNetworkChange()
        await checkGate.waitForEntry(1)

        // Suspend in background must complete immediately WITHOUT waiting on checkGate.
        let suspend = try XCTUnwrap(model.suspendP2pInBackground())
        await suspend.value
        XCTAssertEqual(fake.calls("p2pSuspend"), ["p2pSuspend"])

        // When the slow networkChanged() eventually finishes, suspend already superseded it:
        // it must not bump networkChanges or dial any gateway.
        await checkGate.releaseAll()
        await change.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 1)
        XCTAssertEqual(dials(p2p.id), 1)
    }

    func testNetworkChangeBeforeStartIsIgnoredAndDoesNotDoubleDialAtLaunch() async throws {
        try launch(saved: [lan])
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(fake.calls("networkChanged"), [], "network changes before start() must be ignored")
        XCTAssertEqual(dials(lan.id), 0)

        await model.start()
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 1, "start() dials once without double-dialling")
    }

    func testNetworkChangeDuringLaunchDialDoesNotDoubleDial() async throws {
        try launch(saved: [lan])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)

        // Network changes while initial launch dial is still in flight; initial dial succeeds.
        await model.enqueueNetworkChange().value
        XCTAssertEqual(dials(lan.id), 1)

        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 1)
    }

    // MARK: - A dial under way during the change

    /// The app at launch on cellular, with the LAN gateway's first dial under way: it waits on
    /// `gate` (a dial to a LAN address over cellular takes a while to time out), then fails.
    private func launchWithASlowFailingDial(gate: StepGate) async throws -> Task<Void, Never> {
        try launch(saved: [lan])
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = unreachable
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)
        return starting
    }

    func testADialThatFailsAfterANetworkChangeDuringItIsDialledAgainAtOnce() async throws {
        let gate = StepGate()
        let starting = try await launchWithASlowFailingDial(gate: gate)

        // The phone joins the home Wi-Fi while the dial over cellular is still under way: the
        // change skips that gateway (it queues no connect).
        let dialUnderWay = model.connectTokens[lan.id]
        await model.enqueueNetworkChange().value
        XCTAssertNotNil(dialUnderWay)
        XCTAssertEqual(model.connectTokens[lan.id], dialUnderWay)
        XCTAssertEqual(dials(lan.id), 1)

        // The dial over cellular fails: it is dialled again at once, over the Wi-Fi.
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 2)
        XCTAssertEqual(fake.calls("appForegrounded"), [], "the app never left the screen")
    }

    func testADialThatFailsWhileTheCoreChecksItsSocketsIsDialledAfterTheCheck() async throws {
        let dialGate = StepGate()
        let starting = try await launchWithASlowFailingDial(gate: dialGate)
        let checkGate = StepGate()
        fake.networkChangedGate = { @Sendable in await checkGate.enter() }
        let change = model.enqueueNetworkChange()
        await checkGate.waitForEntry(1)

        // The dial over cellular fails while the core still checks its sockets: not dialled yet.
        await dialGate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(isFailed(lan.id))
        XCTAssertEqual(dials(lan.id), 1, "nothing is dialled before the core's check ends")

        // The check ends: the change dials it, once.
        await checkGate.releaseAll()
        await change.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 2)
    }

    func testADialThatFailsWithNoNetworkChangeDuringItIsNotDialledAgain() async throws {
        let gate = StepGate()
        let starting = try await launchWithASlowFailingDial(gate: gate)
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(isFailed(lan.id))
        XCTAssertEqual(dials(lan.id), 1)
        XCTAssertNil(model.connectTokens[lan.id], "nothing is queued")
    }

    func testADialStartedByTheChangeThatFailsIsNotDialledAgain() async throws {
        try await launchOnCellular(saved: [lan])
        // On the home Wi-Fi, but the gateway is down (switched off): the change's dial fails too.
        fake.fail["connect"] = unreachable
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(isFailed(lan.id))
        XCTAssertEqual(dials(lan.id), 2, "the change counts only for dials that were under way before it")
    }

    func testTwoNetworkChangesDuringOneDialGiveOneMoreDial() async throws {
        let gate = StepGate()
        let starting = try await launchWithASlowFailingDial(gate: gate)
        // Two sequential path updates during one in-flight dial.
        await model.enqueueNetworkChange().value
        await model.enqueueNetworkChange().value
        // The gateway is still out of reach: the dial after the first one fails at once.
        fake.fail["connect"] = unreachable
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(isFailed(lan.id))
        XCTAssertEqual(dials(lan.id), 2)
    }

    func testANetworkChangeDuringTheDialAfterThatGetsOneMore() async throws {
        try launch(saved: [lan])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = unreachable
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)
        await model.enqueueNetworkChange().value

        // The dial after the first also fails after another change came during it.
        await gate.releaseNext(1)
        await gate.waitForEntry(2)
        XCTAssertEqual(dials(lan.id), 2)
        fake.connectFailureAfterGate = unreachable
        await model.enqueueNetworkChange().value
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 3)
    }

    func testADialThatFailsOutOfFrontAfterANetworkChangeWaitsForTheReturn() async throws {
        let gate = StepGate()
        let starting = try await launchWithASlowFailingDial(gate: gate)
        await model.enqueueNetworkChange().value
        // Control Center comes down before the dial fails: nothing is dialled under it.
        model.setAppActive(false)
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(isFailed(lan.id))
        XCTAssertEqual(dials(lan.id), 1)

        // Back in front, `AngelosApp` dials what is down (`appDidBecomeActive`).
        model.appDidBecomeActive()
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertTrue(model.isConnected(lan.id))
        XCTAssertEqual(dials(lan.id), 2)
    }

    func testAP2pDialThatFailsAfterANetworkChangeWhileItsRuntimeSleepsWaitsForTheWake() async throws {
        try launch(saved: [])
        await model.start()
        try manager.addGateway(config: office)
        try manager.addGateway(config: p2p)
        model.reloadGateways()
        // The office gateway keeps the core's check going while the runtime sleeps.
        await model.connect(gatewayId: office.id)
        XCTAssertTrue(model.isConnected(office.id))
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = unreachable
        let dialling = Task { await self.model.connect(gatewayId: self.p2p.id) }
        await gate.waitForEntry(1)
        XCTAssertEqual(dials(p2p.id), 1)

        // The runtime goes to sleep and the network changes while the P2P dial is under way.
        await model.suspendP2pInBackground()?.value
        await model.enqueueNetworkChange().value
        XCTAssertEqual(fake.calls("networkChanged"), ["networkChanged"])
        await gate.releaseAll()
        await dialling.value
        await model.waitForConnectSettled(gatewayId: p2p.id)
        XCTAssertEqual(dials(p2p.id), 1, "no dial while the runtime sleeps")

        // The wake dials it, after the runtime is up.
        await model.enqueueAppForeground().value
        await model.waitForConnectSettled(gatewayId: p2p.id)
        XCTAssertTrue(model.isConnected(p2p.id))
        let calls = fake.calls
        let woke = try XCTUnwrap(calls.firstIndex(of: "appForegrounded"))
        let dialled = try XCTUnwrap(calls.lastIndex(of: "connect p2p"))
        XCTAssertLessThan(woke, dialled)
        XCTAssertEqual(dials(p2p.id), 2)
        XCTAssertEqual(dials(office.id), 1, "a connected gateway is not dialled again")
    }

    // MARK: - Not in front

    func testANetworkChangeOutOfFrontOnlyChecksTheSockets() async throws {
        try await launchOnCellular(saved: [lan])

        // Inactive (Control Center, a system alert) or in the background: the core checks its
        // sockets, the model dials nothing. The return to the screen dials what is down.
        model.setAppActive(false)
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(fake.calls("networkChanged"), ["networkChanged"])
        XCTAssertEqual(dials(lan.id), 1)
        XCTAssertTrue(isFailed(lan.id))

        // Back in front, the next change dials it.
        model.setAppActive(true)
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(model.state(for: lan.id), .connected)
        XCTAssertEqual(dials(lan.id), 2)
    }

    func testTheAppLeavingTheScreenDuringTheCheckDialsNothing() async throws {
        try await launchOnCellular(saved: [lan])
        let gate = StepGate()
        fake.networkChangedGate = { @Sendable in await gate.enter() }

        let change = model.enqueueNetworkChange()
        await gate.waitForEntry(1)
        // The app is in front when the change comes, but not when the check ends.
        model.setAppActive(false)
        await gate.releaseAll()
        await change.value
        await model.waitForConnectSettled(gatewayId: lan.id)

        XCTAssertEqual(dials(lan.id), 1)
        XCTAssertTrue(isFailed(lan.id))
    }

    func testAShutdownDuringTheCheckDialsNothing() async throws {
        try await launchOnCellular(saved: [lan])
        let gate = StepGate()
        fake.networkChangedGate = { @Sendable in await gate.enter() }

        let change = model.enqueueNetworkChange()
        await gate.waitForEntry(1)
        model.shutdown()
        await gate.releaseAll()
        await change.value
        await model.waitForConnectSettled(gatewayId: lan.id)

        XCTAssertEqual(dials(lan.id), 1)
        // After the shutdown, a change checks nothing and dials nothing.
        await model.enqueueNetworkChange().value
        XCTAssertEqual(fake.calls("networkChanged"), ["networkChanged"])
        XCTAssertEqual(dials(lan.id), 1)
    }

    // MARK: - With the P2P runtime asleep

    func testWhileTheP2pRuntimeSleepsAChangeDialsTheOtherGatewaysAndTheWakeDialsP2p() async throws {
        try await launchOnCellular(saved: [lan, p2p])
        // In the background with nothing to keep up, the runtime sleeps.
        model.setAppActive(false)
        await model.suspendP2pInBackground()?.value
        XCTAssertEqual(fake.calls("p2pSuspend"), ["p2pSuspend"])

        // The window is back in front before the runtime wakes, and the network changes: the core
        // checks the sockets, the LAN gateway is dialled, the P2P one waits for the wake.
        model.setAppActive(true)
        await model.enqueueNetworkChange().value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(model.state(for: lan.id), .connected)
        XCTAssertEqual(dials(p2p.id), 1, "a sleeping runtime is not dialled")
        XCTAssertEqual(fake.calls("appForegrounded"), [], "a network change never wakes the runtime")

        // The wake dials it, after the core resumed the DHT.
        await model.enqueueAppForeground().value
        await model.waitForConnectSettled(gatewayId: p2p.id)
        XCTAssertEqual(model.state(for: p2p.id), .connected)
        let calls = fake.calls
        let resumed = try XCTUnwrap(calls.firstIndex(of: "appForegrounded"))
        let dialled = try XCTUnwrap(calls.lastIndex(of: "connect p2p"))
        XCTAssertLessThan(resumed, dialled)
        XCTAssertEqual(dials(lan.id), 2, "the wake does not dial a connected gateway again")
    }

    func testWhileTheP2pRuntimeSleepsWithOnlyP2pGatewaysAChangeDoesNothing() async throws {
        try await launchOnCellular(saved: [p2p])
        await model.suspendP2pInBackground()?.value

        // Even with the app in front: asleep with only P2P gateways, there is nothing to check
        // and nothing to dial.
        XCTAssertTrue(model.isAppActive)
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: p2p.id)
        XCTAssertEqual(fake.calls("networkChanged"), [])
        XCTAssertEqual(dials(p2p.id), 1)
        XCTAssertTrue(isFailed(p2p.id))
    }

    // MARK: - Offline launch seeding, queued automatic fencing, and .requiresConnection (codex 1-2, claude 1)

    /// Port of codex's reproducer: an offline update observed before `start()` must be recorded
    /// (without scheduling a pre-start redial pass) and must suppress automatic dials at launch
    /// and on foreground return until the network comes back online.
    func testOfflineStatusBeforeStartMustSurviveLaunch() async throws {
        try launch(saved: [lan])
        await model.enqueueNetworkChange(isOnline: false).value
        XCTAssertEqual(fake.calls("networkChanged"), [], "pre-start updates must not schedule a redial pass")
        fake.fail["connect"] = unreachable
        await model.start()
        let before = dials(lan.id)
        XCTAssertEqual(before, 0, "automatic launch dials skip when path is already known offline")

        model.setAppActive(false)
        model.appDidBecomeActive()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), before, "An offline path observed before start must suppress foreground redials")

        // Coming back online later dials once and connects.
        fake.fail["connect"] = nil
        await model.enqueueNetworkChange(isOnline: true).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), before + 1)
        XCTAssertTrue(model.isConnected(lan.id))
    }

    /// `NetworkPathTracker` must deliver the very first `NWPathMonitor` report as `.initial(status)`
    /// so an offline launch seeds the offline flag whether the report arrives before or after
    /// `start()`, without triggering a redial pass on the initial snapshot.
    func testInitialNetworkPathReportSeedsOfflineFlagBeforeAndAfterStartWithoutRedialPass() async throws {
        // Case A: initial `.unsatisfied` arrives before `start()`.
        var trackerA = NetworkPathTracker()
        let initialOffline = try XCTUnwrap(
            trackerA.receive(.init(status: .unsatisfied, interfaces: [])),
            "first NWPathMonitor report must not be dropped"
        )
        XCTAssertEqual(initialOffline, .initial(.unsatisfied))
        XCTAssertNil(trackerA.receive(.init(status: .unsatisfied, interfaces: [])), "duplicate path is ignored")

        try launch(saved: [lan])
        await model.handleNetworkPathEvent(initialOffline).value
        await model.start()
        XCTAssertEqual(dials(lan.id), 0)
        XCTAssertEqual(fake.calls("networkChanged"), [])

        model.setAppActive(false)
        model.appDidBecomeActive()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 0, "foreground return while initially offline must not dial")

        let cameOnline = try XCTUnwrap(trackerA.receive(.init(status: .satisfied, interfaces: ["en0"])))
        XCTAssertEqual(cameOnline, .changed(.satisfied))
        await model.handleNetworkPathEvent(cameOnline).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 1)
        XCTAssertTrue(model.isConnected(lan.id))

        // Case B: `start()` dials first while offline, then the initial `.unsatisfied` report arrives.
        model.shutdown()
        try? FileManager.default.removeItem(at: configDir)
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent("network-redial-\(UUID().uuidString)")
        fake = FakeGatewayClient()
        try await launchOnCellular(saved: [lan])
        var trackerB = NetworkPathTracker()
        let lateInitialOffline = try XCTUnwrap(trackerB.receive(.init(status: .unsatisfied, interfaces: [])))
        XCTAssertEqual(lateInitialOffline, .initial(.unsatisfied))
        await model.handleNetworkPathEvent(lateInitialOffline).value
        XCTAssertEqual(fake.calls("networkChanged"), [], "initial report must not trigger a networkChanged pass")

        model.setAppActive(false)
        model.appDidBecomeActive()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 1, "seeded initial offline status must suppress foreground redial")

        let recovered = try XCTUnwrap(trackerB.receive(.init(status: .satisfied, interfaces: ["en0"])))
        await model.handleNetworkPathEvent(recovered).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 2)
        XCTAssertTrue(model.isConnected(lan.id))

        // Case C: initial `.satisfied` report never triggers a duplicate redial pass on a failed gateway.
        model.shutdown()
        try? FileManager.default.removeItem(at: configDir)
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent("network-redial-\(UUID().uuidString)")
        fake = FakeGatewayClient()
        try await launchOnCellular(saved: [lan])
        var trackerC = NetworkPathTracker()
        let initialOnline = try XCTUnwrap(trackerC.receive(.init(status: .satisfied, interfaces: ["en0"])))
        XCTAssertEqual(initialOnline, .initial(.satisfied))
        await model.handleNetworkPathEvent(initialOnline).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(fake.calls("networkChanged"), [])
        XCTAssertEqual(dials(lan.id), 1, "initial .satisfied report seeds status without triggering a redial pass")
    }

    /// Port of codex's reproducer: an automatic dial queued while online must not start if an
    /// offline update arrives before it executes, and the subsequent online transition must still
    /// perform its redial.
    func testOfflineUpdateMustFenceQueuedAutomaticDialAndPreserveNextOnlineRedial() async throws {
        try await launchOnCellular(saved: [lan])
        let before = dials(lan.id)

        model.connectIdleGateways()
        let offline = model.enqueueNetworkChange(isOnline: false)
        await offline.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), before, "Automatic dial queued online must not start after an offline update")
        XCTAssertTrue(isFailed(lan.id))

        // Next online transition must redial and connect cleanly.
        await model.enqueueNetworkChange(isOnline: true).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), before + 1)
        XCTAssertTrue(model.isConnected(lan.id))
    }

    /// Even a synchronous `connectIdleGateways -> offline -> online` burst on one main-actor turn
    /// cancels the stale queued automatic attempt without losing the online pass's redial or
    /// double-dialling.
    func testOfflineThenOnlineBurstAfterQueuedAutomaticDialRedialsOnce() async throws {
        try await launchOnCellular(saved: [lan])
        let before = dials(lan.id)

        model.connectIdleGateways()
        _ = model.enqueueNetworkChange(isOnline: false)
        let online = model.enqueueNetworkChange(isOnline: true)
        await online.value
        await model.waitForAllConnectsSettled()

        XCTAssertEqual(dials(lan.id), before + 1, "cancelled pre-offline attempt must not double-dial, and online must redial once")
        XCTAssertTrue(model.isConnected(lan.id))
    }

    /// An automatic dial awaiting a predecessor attempt must recheck reachability after that await
    /// and skip dialing if an offline update arrived while it waited, while leaving the next
    /// online redial intact.
    func testOfflineUpdateFencesAutomaticDialAfterAwaitingPredecessorAndPreservesOnlineRedial() async throws {
        try launch(saved: [lan])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = unreachable
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)
        XCTAssertEqual(dials(lan.id), 1)

        // Queue an automatic attempt behind the in-flight dial so it suspends on `await previous?.value`.
        let queuedAuto = model.startConnectTask(gatewayId: lan.id, automatic: true)
        await Task.yield()

        // Report offline while `queuedAuto` is awaiting `previous`.
        await model.enqueueNetworkChange(isOnline: false).value

        // Release the in-flight dial: it fails, and `queuedAuto` must NOT dial after waking.
        await gate.releaseAll()
        await starting.value
        await queuedAuto.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 1, "queued automatic dial must recheck reachability after awaiting predecessor")
        XCTAssertTrue(isFailed(lan.id))

        // Next online transition must redial and connect.
        fake.connectGate = nil
        await model.enqueueNetworkChange(isOnline: true).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 2)
        XCTAssertTrue(model.isConnected(lan.id))

        // Case B: if online returns while the predecessor dial is STILL in flight after offline
        // cancelled the queued automatic attempt, the predecessor's slot is restored so it still
        // retries on failure without losing the online redial.
        model.disconnect(gatewayId: lan.id)
        let gateB = StepGate()
        fake.connectGate = { @Sendable in await gateB.enter() }
        fake.connectFailureAfterGate = unreachable
        let inflight = Task { await self.model.connect(gatewayId: self.lan.id, interactive: true) }
        await gateB.waitForEntry(1)
        XCTAssertEqual(dials(lan.id), 3)

        let queuedAutoB = model.startConnectTask(gatewayId: lan.id, automatic: true)
        await Task.yield()
        await model.enqueueNetworkChange(isOnline: false).value
        await model.enqueueNetworkChange(isOnline: true).value
        await gateB.releaseAll()
        await inflight.value
        await queuedAutoB.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 4, "restored predecessor still retries after returning online")
        XCTAssertTrue(model.isConnected(lan.id))
    }

    /// Owner-initiated connects (explicit taps) are never blocked by the offline flag — whether
    /// tapped while already offline, queued just before an offline update, or queued behind a
    /// cancelled automatic dial.
    func testOwnerInitiatedConnectIsNotBlockedByOfflineFlag() async throws {
        try await launchOnCellular(saved: [lan])

        // 1. Explicit tap while already offline still dials.
        await model.enqueueNetworkChange(isOnline: false).value
        await model.connect(gatewayId: lan.id, interactive: true)
        XCTAssertEqual(dials(lan.id), 2, "owner-initiated connect must not be blocked while offline")
        XCTAssertTrue(model.isConnected(lan.id))

        // 2. Explicit tap queued online right before an offline update still dials.
        model.disconnect(gatewayId: lan.id)
        await model.enqueueNetworkChange(isOnline: true).value
        await model.waitForAllConnectsSettled()
        model.disconnect(gatewayId: lan.id)
        let beforeManual = dials(lan.id)
        let manual = model.startConnectTask(gatewayId: lan.id, interactive: true)
        _ = model.enqueueNetworkChange(isOnline: false)
        await manual.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), beforeManual + 1, "offline update must not cancel an owner-initiated connect")
        XCTAssertTrue(model.isConnected(lan.id))

        // 3. Automatic dial queued, then owner taps Reconnect behind it, then offline arrives:
        //    automatic dial is cancelled without dialing, while the owner's explicit tap dials once.
        fake.fail["connect"] = unreachable
        await model.connect(gatewayId: lan.id, interactive: true)
        XCTAssertTrue(isFailed(lan.id))
        fake.fail["connect"] = nil
        await model.enqueueNetworkChange(isOnline: true).value
        await model.waitForAllConnectsSettled()
        fake.fail["connect"] = unreachable
        await model.connect(gatewayId: lan.id, interactive: true)
        fake.fail["connect"] = nil
        let beforeCombo = dials(lan.id)
        model.connectIdleGateways()
        let ownerTap = model.startConnectTask(gatewayId: lan.id, interactive: true)
        _ = model.enqueueNetworkChange(isOnline: false)
        await ownerTap.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), beforeCombo + 1, "only the owner's tap dials; the queued automatic dial is cancelled")
        XCTAssertTrue(model.isConnected(lan.id))
    }

    /// Regression for claude 1: `.requiresConnection` (e.g. an on-demand VPN) stays dial-able;
    /// only `.unsatisfied` blocks automatic redials.
    func testRequiresConnectionPathStaysDialableWhileOnlyUnsatisfiedBlocksAutomaticRedials() async throws {
        XCTAssertTrue(NetworkPathStatus.satisfied.allowsAutomaticRedial)
        XCTAssertTrue(NetworkPathStatus.requiresConnection.allowsAutomaticRedial)
        XCTAssertFalse(NetworkPathStatus.unsatisfied.allowsAutomaticRedial)

        // 1. Initial `.requiresConnection` allows automatic launch and foreground redials.
        var tracker = NetworkPathTracker()
        let initialVpn = try XCTUnwrap(tracker.receive(.init(status: .requiresConnection, interfaces: ["utun0"])))
        XCTAssertEqual(initialVpn, .initial(.requiresConnection))

        try launch(saved: [lan])
        await model.handleNetworkPathEvent(initialVpn).value
        fake.fail["connect"] = unreachable
        await model.start()
        XCTAssertEqual(dials(lan.id), 1, "launch dials on a .requiresConnection path")

        fake.fail["connect"] = nil
        model.setAppActive(false)
        model.appDidBecomeActive()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 2, "foreground return redials on a .requiresConnection path")
        XCTAssertTrue(model.isConnected(lan.id))

        // 2. Transition to `.unsatisfied` blocks automatic redials; returning to `.requiresConnection`
        //    runs `networkChanged()` and redials idle/failed gateways.
        model.disconnect(gatewayId: lan.id)
        let wentOffline = try XCTUnwrap(tracker.receive(.init(status: .unsatisfied, interfaces: [])))
        XCTAssertEqual(wentOffline, .changed(.unsatisfied))
        await model.handleNetworkPathEvent(wentOffline).value
        model.setAppActive(false)
        model.appDidBecomeActive()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 2, ".unsatisfied blocks foreground redial")

        let vpnReady = try XCTUnwrap(tracker.receive(.init(status: .requiresConnection, interfaces: ["utun0"])))
        XCTAssertEqual(vpnReady, .changed(.requiresConnection))
        await model.handleNetworkPathEvent(vpnReady).value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(fake.calls("networkChanged").count, 1)
        XCTAssertEqual(dials(lan.id), 3, "transitioning to .requiresConnection redials failed/disconnected gateways")
        XCTAssertTrue(model.isConnected(lan.id))

        // 3. In-flight dial failing after a `.requiresConnection` network change auto-retries.
        model.disconnect(gatewayId: lan.id)
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = unreachable
        let manual = Task { await self.model.connect(gatewayId: self.lan.id, interactive: true) }
        await gate.waitForEntry(1)
        XCTAssertEqual(dials(lan.id), 4)
        await model.enqueueNetworkChange(status: .requiresConnection).value
        await gate.releaseAll()
        await manual.value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(dials(lan.id), 5, "in-flight dial auto-retries after a .requiresConnection change")
        XCTAssertTrue(model.isConnected(lan.id))
    }

    /// Port of codex's coalescing test: a dial that fails while a superseded network check is in
    /// flight still receives its needed redial from the superseding check.
    func testCoalescedPassStillRedialsAfterOldDialFails() async throws {
        try launch(saved: [lan])
        let dialGate = StepGate()
        let checkGate = StepGate()
        fake.connectGate = { @Sendable in await dialGate.enter() }
        fake.connectFailureAfterGate = unreachable
        let startup = Task { await self.model.start() }
        await dialGate.waitForEntry()
        fake.networkChangedGate = { @Sendable in await checkGate.enter() }
        let first = model.enqueueNetworkChange()
        await checkGate.waitForEntry()
        let second = model.enqueueNetworkChange()
        await dialGate.releaseAll()
        await startup.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(dials(lan.id), 1)
        await checkGate.releaseAll()
        await first.value
        await second.value
        await model.waitForConnectSettled(gatewayId: lan.id)
        XCTAssertEqual(dials(lan.id), 2)
        XCTAssertTrue(model.isConnected(lan.id))
    }
}
