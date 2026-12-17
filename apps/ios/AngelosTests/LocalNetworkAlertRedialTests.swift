import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// On a device, the first connect to a gateway on the local network brings up the Local Network
/// alert, and iOS can refuse the connect before the owner taps Allow (Apple TN3179; the Simulator
/// has no such alert). The alert makes the app inactive, not background. A dial that failed before
/// the app came back is dialled by the return (`AngelosApp` calls `appDidBecomeActive`, which
/// atomically marks the app active and calls `connectIdleGateways`); one still under way at the
/// return, which fails after it, is dialled again at once by the model. An SSH gateway the owner
/// added under the alert still asks about its host key after Allow. A network change in front
/// (`enqueueNetworkChange`) does the same as a return.
///
/// Every test here is deterministic: time advances via an injectable monotonic clock (`TestClock`)
/// and concurrency synchronises on explicit gates and model completion signals (`StepGate`,
/// `waitForConnectSettled`, `waitForConnectQueued`) with zero wall-clock sleeps or polling.
@MainActor
final class LocalNetworkAlertRedialTests: XCTestCase {
    private var configDir: URL!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var clock: TestClock!

    private let refused = HermesError.Connection(message: "IO error: No route to host (os error 65)")
    private let validServerKey = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"

    /// A gateway on the local network: its first connect brings up the Local Network alert.
    private let lan = GatewayConfig(
        id: "lan", name: "Home", endpoint: "ws://192.168.1.20:8642/api/ws", authToken: nil, operatorName: "Angelo",
        isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
        credentialKind: "session_token"
    )

    /// An SSH gateway on the local network, with a key but no known host key yet.
    private var sshLan: GatewayConfig {
        var box = GatewayConfig(
            id: "ssh-lan", name: "Box", endpoint: "", authToken: nil, operatorName: "Angelo", isActive: true,
            mode: "ssh", sshHost: "192.168.1.30", sshUser: "me", sshPort: 22, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
        box.sshKeyId = "key-1"
        return box
    }
    private let newHostKey = SshConnectOutcome.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:abc")
    private let hostKeyQuestion = HermesAppModel.SshPrompt.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprint: "SHA256:abc")
    private let hostKeyFailure = "The SSH host key needs explicit verification. Reconnect to review it."

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent("lan-alert-\(UUID().uuidString)")
        fake = FakeGatewayClient()
        clock = TestClock()
    }

    override func tearDown() async throws {
        model?.shutdown()
        try? FileManager.default.removeItem(at: configDir)
    }

    private func dials(_ gatewayId: String = "lan") -> Int { fake.calls("connect \(gatewayId)").count }
    private var sshDials: Int { fake.calls("connectSsh ssh-lan").count }

    /// A new install, for a test that tries more than one.
    private func startOver() {
        model?.shutdown()
        try? FileManager.default.removeItem(at: configDir)
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent("lan-alert-\(UUID().uuidString)")
        fake = FakeGatewayClient()
        clock = TestClock()
    }

    /// The model at launch, with these gateways already saved and a controllable clock attached.
    private func launch(saved: [GatewayConfig]) throws {
        let manager = try MultiGatewayManager(configDir: configDir.path)
        for gateway in saved { try manager.addGateway(config: gateway) }
        model = HermesAppModel(manager: manager, client: fake, defaults: UserDefaults(suiteName: UUID().uuidString)!)
        model.attachTestClock(clock)
    }

    /// A fresh install: the app starts with no gateway, then the owner adds the LAN gateway, whose
    /// first dial waits on `gate` and then fails.
    private func addLanGatewayOnAFreshInstall(gate: StepGate) async throws {
        try launch(saved: [])
        await model.start()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = refused
        try model.addGateway(lan)
        await gate.waitForEntry(1)
    }

    /// The alert comes up: `AngelosApp` passes on the inactive phase.
    private func alertShows() {
        model.setAppActive(false)
    }

    /// The owner answers the alert: `AngelosApp` is the single owner for `scenePhase == .active`,
    /// atomically marking the app active and dialling idle/failed gateways in one main-actor turn.
    private func alertCloses() {
        model.appDidBecomeActive()
    }

    // MARK: - Dials

    func testADialThatFailedUnderTheAlertIsDialledByTheReturn() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .failed(message: refused.hermesMessage))
        XCTAssertEqual(dials(), 1, "still under the alert: nothing is dialled yet")

        // The owner taps Allow.
        alertCloses()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 2)
        XCTAssertEqual(fake.calls("appForegrounded"), [], "the app never left the screen: the P2P runtime is not woken")
    }

    func testADialThatFailsAfterTheAlertClosedIsDialledAgainAtOnce() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)

        // The alert comes and goes while the dial is still under way: the return skips it
        // (it queues no connect).
        let dialUnderWay = model.connectTokens["lan"]
        alertShows()
        alertCloses()
        XCTAssertNotNil(dialUnderWay)
        XCTAssertEqual(model.connectTokens["lan"], dialUnderWay)

        // The owner tapped Allow, but the dial still fails (iOS refused it under the alert).
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 2)
    }

    /// Regression for agy 3: `RootView` only tracks window activation (`windowActivated`), while
    /// `AngelosApp` owns `appDidBecomeActive()`. Regardless of SwiftUI observer delivery order,
    /// an in-flight dial failing between the two observers can never drop the alert redial.
    func testScenePhaseWindowActivatedBeforeOrAfterAppDidBecomeActiveNeverDropsAlertRedial() async throws {
        // Order A: `RootView` fires `windowActivated` while dial is in flight, dial fails BEFORE
        // `AngelosApp` runs `appDidBecomeActive()`.
        let gateA = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gateA)
        alertShows()
        model.windowActivated("win-1")
        await gateA.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .failed(message: refused.hermesMessage))
        XCTAssertEqual(dials(), 1)

        model.appDidBecomeActive()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"), "appDidBecomeActive must redial a gateway that failed right before it ran")
        XCTAssertEqual(dials(), 2)

        // Order B: `AngelosApp` fires `appDidBecomeActive()` while dial is still in flight, then
        // dial fails and retries immediately, then `RootView` fires `windowActivated`.
        startOver()
        let gateB = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gateB)
        alertShows()
        model.appDidBecomeActive()
        await gateB.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        model.windowActivated("win-1")
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 2)
    }

    func testAppDidBecomeActiveBeforeStartDoesNotDoubleDialAtLaunch() async throws {
        try launch(saved: [lan])
        model.appDidBecomeActive()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(dials(), 0, "appDidBecomeActive before start() must not dial")

        await model.start()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 1, "launch dials once with no double dial")
    }

    func testDontAllowEndsTheDials() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()

        // The owner tapped Don't Allow: the dial after the return fails too, and nothing follows.
        fake.fail["connect"] = refused
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .failed(message: refused.hermesMessage))
        XCTAssertEqual(dials(), 2)
    }

    func testASecondAlertDuringTheDialAfterTheReturnGetsOneMore() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()

        // The dial after the return waits on gate entry 2, and also fails after another alert
        // (the notification alert of the first launch, say) came and went.
        await gate.releaseNext(1)
        await gate.waitForEntry(2)
        XCTAssertEqual(dials(), 2)
        fake.connectFailureAfterGate = refused
        alertShows()
        alertCloses()
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 3)
    }

    func testADialThatFailsWhileTheAppIsCoveredAgainWaitsForTheNextReturn() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()
        // Another alert comes up before the dial fails: nothing is dialled under it.
        alertShows()
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .failed(message: refused.hermesMessage))
        XCTAssertEqual(dials(), 1)

        alertCloses()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 2)
    }

    func testANewerConnectQueuedMeanwhileTakesThePlaceOfTheDialAfterTheReturn() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()

        // The owner taps Reconnect while the first dial is still under way: queued behind it.
        let firstToken = model.connectTokens["lan"]
        let reconnect = Task { await self.model.connect(gatewayId: "lan", interactive: true) }
        try await model.waitForConnectQueued(gatewayId: "lan", after: firstToken)
        await gate.releaseAll()
        await reconnect.value
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 2, "the queued Reconnect dials, and no dial comes on top of it")
    }

    func testADialStartedBeforeTheFirstActivePhaseIsDialledAgainIfItFailsAfterIt() async throws {
        // The app may start dialling before its first active phase, and SwiftUI does not pass on
        // the phase it starts in: the first change it passes on can be to active.
        try launch(saved: [lan])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = refused
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)

        alertCloses()
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 2)
    }

    func testARemovedGatewayIsNotDialledAgain() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()
        try model.removeGateway(id: "lan")
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(dials(), 1)
    }

    func testAP2pDialThatFailsWhileItsRuntimeSleepsWaitsForTheWake() async throws {
        let p2p = GatewayConfig(
            id: "p2p-x", name: "HomeBox", endpoint: "ws://hermes-p2p.invalid/api/ws", authToken: nil, operatorName: "Angelo",
            isActive: true, mode: "p2p", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token", p2pServerKey: validServerKey, p2pDeviceKeyId: "key-p2p-x",
            p2pDevicePublicKey: validServerKey, p2pLabel: "HomeBox", p2pPending: false
        )
        try launch(saved: [p2p])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = refused
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)

        // The app leaves the screen and the runtime sleeps; it comes back and the dial fails
        // before the runtime is awake again.
        model.setAppActive(false)
        await model.suspendP2pInBackground()?.value
        alertCloses()
        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: "p2p-x")
        XCTAssertEqual(dials("p2p-x"), 1, "no dial while the runtime sleeps")

        // The wake dials it, after the runtime is up.
        await model.enqueueAppForeground().value
        await model.waitForConnectSettled(gatewayId: "p2p-x")
        XCTAssertTrue(model.isConnected("p2p-x"))
        let calls = fake.calls
        let woke = try XCTUnwrap(calls.firstIndex(of: "appForegrounded"))
        let dialled = try XCTUnwrap(calls.lastIndex(of: "connect p2p-x"))
        XCTAssertLessThan(woke, dialled)
        XCTAssertEqual(dials("p2p-x"), 2)
    }

    // MARK: - Disconnect, removal, and updateGateway invalidation (codex 1, agy 1)

    /// Port of codex's reproducer (`ReviewDisconnectTests`): disconnecting while an in-flight dial
    /// saw a network change must invalidate the retry path and keep the gateway disconnected.
    func testDisconnectMustFenceRetryAfterNetworkChange() async throws {
        try launch(saved: [lan])
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        fake.connectFailureAfterGate = HermesError.NotConnected
        let starting = Task { await self.model.start() }
        await gate.waitForEntry(1)

        await model.enqueueNetworkChange().value
        model.disconnect(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .disconnected)

        await gate.releaseAll()
        await starting.value
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(dials("lan"), 1, "Disconnect must prevent a second dial")
        XCTAssertEqual(model.state(for: "lan"), .disconnected, "Disconnect must remain in force")
    }

    func testDisconnectMustFenceRetryAfterAppActivation() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()
        model.disconnect(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .disconnected)

        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(dials("lan"), 1, "Disconnect must prevent an activation-triggered retry")
        XCTAssertEqual(model.state(for: "lan"), .disconnected)
    }

    func testDisconnectDuringInteractiveSshDialDoesNotFailOrReArmAskOnReturn() async throws {
        try launch(saved: [])
        await model.start()
        let gate = StepGate()
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        try model.addGateway(sshLan)
        await gate.waitForEntry(1)

        model.disconnect(gatewayId: "ssh-lan")
        XCTAssertEqual(model.state(for: "ssh-lan"), .disconnected)

        // The aborted interactive SSH dial throws after disconnect: it must neither overwrite
        // `.disconnected` with `.failed` nor re-arm `askOnReturn`.
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.state(for: "ssh-lan"), .disconnected)
        XCTAssertEqual(sshDials, 1)

        // A later foreground return dials quietly without prompting.
        fake.sshOutcomes = [newHostKey]
        alertShows()
        alertCloses()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 2)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "disconnect must not allow late error to re-arm askOnReturn")
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testDisconnectInvalidatesQueuedConnectAndQueuedSshAnswers() async throws {
        try launch(saved: [])
        await model.start()
        let gate = StepGate()
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        try model.addGateway(sshLan)
        await gate.waitForEntry(1)

        let firstToken = model.connectTokens["ssh-lan"]
        let queued = Task {
            await self.model.answerSshPrompt(
                gatewayId: "ssh-lan",
                answers: SshAnswers(acceptedFingerprint: "SHA256:stale", passphrase: "old")
            )
        }
        try await model.waitForConnectQueued(gatewayId: "ssh-lan", after: firstToken)

        model.disconnect(gatewayId: "ssh-lan")
        await gate.releaseAll()
        await queued.value
        await model.waitForConnectSettled(gatewayId: "ssh-lan")

        XCTAssertEqual(sshDials, 1, "queued answerSshPrompt must never dial after disconnect")
        XCTAssertEqual(fake.sshAnswers.count, 1)
        XCTAssertNil(fake.sshAnswers[0].acceptedFingerprint)
        XCTAssertEqual(model.state(for: "ssh-lan"), .disconnected)
    }

    func testUpdateGatewayDuringInFlightAnswerSshPromptNeverReplaysStaleAnswers() async throws {
        try launch(saved: [])
        await model.start()
        fake.sshOutcomes = [newHostKey]
        try model.addGateway(sshLan)
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
        XCTAssertEqual(sshDials, 1)

        // Hold Dial 2 (`answerSshPrompt` for Host A) on gate1 and Dial 3 (`updateGateway` for
        // Host B) on gate2 so we control their exact completion order.
        let gate1 = StepGate()
        let gate2 = StepGate()
        let client: FakeGatewayClient = fake
        fake.connectSshGate = { @Sendable in
            if client.calls("connectSsh ssh-lan").count == 2 {
                await gate1.enter()
            } else {
                await gate2.enter()
            }
        }
        let answering = Task {
            await self.model.answerSshPrompt(
                gatewayId: "ssh-lan",
                answers: SshAnswers(acceptedFingerprint: "SHA256:abc", passphrase: "hostA-secret")
            )
        }
        await gate1.waitForEntry(1)
        // Even a network change during Host A's dial must not cause a stale retry after updateGateway.
        await model.enqueueNetworkChange().value

        var updated = sshLan
        updated.sshHost = "192.168.1.99"
        try model.updateGateway(updated)
        await gate2.waitForEntry(1)

        // Dial 2 (Host A) aborts with an error from disconnect; Dial 3 (Host B) is still held.
        fake.connectSshFailureAfterGate = refused
        await gate1.releaseAll()
        await answering.value

        // Dial 3 (Host B) now completes and receives Host B's unknown key.
        let hostBKey = SshConnectOutcome.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:hostB")
        fake.sshOutcomes = [hostBKey]
        await gate2.releaseAll()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")

        XCTAssertEqual(sshDials, 3, "only initial dial, cancelled Host A dial, and fresh Host B dial")
        XCTAssertEqual(fake.sshAnswers.count, 3)
        XCTAssertEqual(fake.sshAnswers[1].acceptedFingerprint, "SHA256:abc")
        XCTAssertNil(fake.sshAnswers[2].acceptedFingerprint, "Host B dial must never receive Host A's acceptedFingerprint")
        XCTAssertNil(fake.sshAnswers[2].passphrase, "Host B dial must never receive Host A's passphrase")
        XCTAssertEqual(
            model.sshPrompts["ssh-lan"],
            .hostKeyUnknown(algorithm: "ssh-ed25519", fingerprint: "SHA256:hostB")
        )
    }

    func testClearGatewayTokenDuringInFlightDialInvalidatesStaleAttempt() async throws {
        try launch(saved: [lan])
        await model.start()
        model.disconnect(gatewayId: "lan")
        let gate1 = StepGate()
        let gate2 = StepGate()
        let client: FakeGatewayClient = fake
        let dialsBefore = dials("lan")
        fake.connectGate = { @Sendable in
            if client.calls("connect lan").count == dialsBefore + 1 {
                await gate1.enter()
            } else {
                await gate2.enter()
            }
        }
        let dial1 = Task { await self.model.connect(gatewayId: "lan", interactive: true) }
        await gate1.waitForEntry(1)
        await model.enqueueNetworkChange().value

        try model.clearGatewayToken(id: "lan")
        await gate2.waitForEntry(1)

        // Release only Dial 1 and await its exit so only Dial 1 consumes `refused`.
        fake.connectFailureAfterGate = refused
        await gate1.releaseAll()
        await dial1.value

        // Now release Dial 2 (the replacement dial from clearGatewayToken): succeeds cleanly.
        await gate2.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")

        XCTAssertEqual(dials("lan"), dialsBefore + 2, "stale dial before clearGatewayToken must not spawn a retry")
        XCTAssertTrue(model.isConnected("lan"))
    }

    func testLateSuccessAfterDisconnectClosesSocketWithoutConnecting() async throws {
        try launch(saved: [])
        await model.start()
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        try model.addGateway(lan)
        await gate.waitForEntry(1)

        model.disconnect(gatewayId: "lan")
        XCTAssertEqual(fake.calls("disconnect lan").count, 1)

        // Stale dial returns success without throwing: must close the late socket and stay disconnected.
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(model.state(for: "lan"), .disconnected)
        XCTAssertEqual(fake.calls("disconnect lan").count, 2, "late-opening socket must be torn down")
        XCTAssertEqual(fake.calls("sidebar lan"), [], "stale late connect must not run didConnect")
    }

    func testLateSuccessAfterUpdateGatewayDoesNotTearDownReplacementConnection() async throws {
        try launch(saved: [])
        await model.start()
        let gate1 = StepGate()
        let client: FakeGatewayClient = fake
        fake.connectGate = { @Sendable in
            if client.calls("connect lan").count == 1 {
                await gate1.enter()
            }
        }
        try model.addGateway(lan)
        await gate1.waitForEntry(1)

        var updated = lan
        updated.endpoint = "ws://192.168.1.99:8642/api/ws"
        try model.updateGateway(updated)
        await model.waitForCurrentConnect(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(fake.calls("disconnect lan").count, 1)

        // Now the invalidated Dial 1 returns success late: it must NOT call client.disconnect on
        // the already-connected replacement socket.
        await gate1.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(fake.calls("disconnect lan").count, 1, "stale attempt must not disconnect the replacement connection")
        XCTAssertEqual(dials("lan"), 2)
    }

    // MARK: - SSH questions

    func testAnSshGatewayAddedUnderTheAlertAsksAboutItsHostKeyAfterAllow() async throws {
        // iOS may refuse the dial before the alert covers the app, or after.
        for coveredFirst in [false, true] {
            startOver()
            try launch(saved: [])
            await model.start()
            fake.fail["connectSsh"] = refused
            if coveredFirst { alertShows() }
            try model.addGateway(sshLan)
            await model.waitForConnectSettled(gatewayId: "ssh-lan")
            XCTAssertEqual(sshDials, 1)
            XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: refused.hermesMessage))
            if !coveredFirst { alertShows() }

            // The owner taps Allow: the host answers, with a host key the app has never seen.
            fake.fail["connectSsh"] = nil
            fake.sshOutcomes = [newHostKey]
            alertCloses()
            await model.waitForConnectSettled(gatewayId: "ssh-lan")
            XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion, "covered first: \(coveredFirst)")
            XCTAssertEqual(sshDials, 2)
        }
    }

    func testAnSshGatewayDialledAtLaunchStillNeverAsks() async throws {
        try launch(saved: [sshLan])
        fake.fail["connectSsh"] = refused
        await model.start()
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: refused.hermesMessage))

        alertShows()
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        alertCloses()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 2)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "the owner did not start this connect")
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    /// A fresh install where the owner adds the SSH LAN gateway and its connect fails.
    private func addSshGatewayThatFails() async throws {
        try launch(saved: [])
        await model.start()
        fake.fail["connectSsh"] = refused
        try model.addGateway(sshLan)
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 1)
    }

    /// The app leaves the front and comes back; then no dial of the SSH gateway is under way.
    private func returnToTheApp(dials expected: Int) async {
        alertShows()
        alertCloses()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, expected)
    }

    func testTheRightToAskLastsForTheWholeWindow() async throws {
        try await addSshGatewayThatFails()

        // A return while the host is still out of reach (or the alert is still up): it fails.
        clock.advance(by: .seconds(60))
        await returnToTheApp(dials: 2)

        // A later return right at the end of the 120 s window reaches the host: it still asks.
        clock.advance(by: .seconds(60))
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
    }

    func testTheRightToAskEndsWithTheWindow() async throws {
        try await addSshGatewayThatFails()
        clock.advance(by: .seconds(120) + .milliseconds(1))

        // The owner comes back after the window expires, and the host answers: background dial, asks nothing.
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 2)
        XCTAssertNil(model.sshPrompts["ssh-lan"])
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testAFailedReturnDialDoesNotMakeTheWindowLonger() async throws {
        try await addSshGatewayThatFails()
        clock.advance(by: .seconds(70))
        await returnToTheApp(dials: 2)

        // Total elapsed = 140 s (> 120 s from owner's connect, < 120 s from Dial 2).
        clock.advance(by: .seconds(70))
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "the window counts from the owner's connect")
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testAnotherFailedConnectOfTheOwnerStartsTheWindowAgain() async throws {
        try await addSshGatewayThatFails()
        clock.advance(by: .seconds(125))

        // The owner taps Reconnect, and it fails too: the window starts again at t = 125 s.
        await model.connect(gatewayId: "ssh-lan", interactive: true)
        XCTAssertEqual(sshDials, 2)
        clock.advance(by: .seconds(60))
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
    }

    func testARetriedReturnDialDoesNotMakeTheWindowLongerEither() async throws {
        try await addSshGatewayThatFails()
        clock.advance(by: .seconds(70))

        // The return's dial is still under way when another alert comes and goes, and fails after
        // it: it is dialled again at once, still as a carried-over dial, and that fails too.
        let gate = StepGate()
        fake.fail["connectSsh"] = nil
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        alertShows()
        alertCloses()
        await gate.waitForEntry(1)
        XCTAssertEqual(sshDials, 2)
        fake.fail["connectSsh"] = refused
        alertShows()
        alertCloses()
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 3)
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: refused.hermesMessage))

        // Total elapsed = 140 s (> 120 s from owner's connect, < 120 s from Dial 3).
        clock.advance(by: .seconds(70))
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 4)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "the window counts from the owner's connect")
    }

    /// Regression for claude 5 + agy 4: a carried-over SSH dial held in flight past
    /// `askOnReturnWindow` must recompute `interactive` at retry time so it never prompts late and
    /// never auto-accepts host keys.
    func testACarriedOverSshDialHeldPastWindowExpiryDowngradesRetryToNonInteractiveAndNeverAutoAccepts() async throws {
        for triggerByNetworkChange in [true, false] {
            startOver()
            try await addSshGatewayThatFails()
            clock.advance(by: .seconds(60))

            let gate = StepGate()
            fake.fail["connectSsh"] = nil
            fake.connectSshGate = { @Sendable in await gate.enter() }
            fake.connectSshFailureAfterGate = refused
            alertShows()
            alertCloses()
            await gate.waitForEntry(1)
            XCTAssertEqual(sshDials, 2)

            // Hold Dial 2 past the 120 s window (now t = 121 s), then trigger a retry condition.
            clock.advance(by: .seconds(61))
            if triggerByNetworkChange {
                await model.enqueueNetworkChange().value
            } else {
                alertShows()
                alertCloses()
            }

            fake.sshOutcomes = [newHostKey]
            await gate.releaseAll()
            await model.waitForConnectSettled(gatewayId: "ssh-lan")

            XCTAssertEqual(sshDials, 3, "networkChange: \(triggerByNetworkChange)")
            XCTAssertNil(
                model.sshPrompts["ssh-lan"],
                "expired carried-over retry must not prompt interactively (networkChange: \(triggerByNetworkChange))"
            )
            XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
            XCTAssertNil(fake.sshAnswers.last?.acceptedFingerprint, "host keys are never auto-accepted")
        }
    }

    /// Regression for agy 4: when the owner's own SSH dial fails and triggers an automatic retry,
    /// that automatic retry runs as `carriedOver`, so a second failure later in the window does
    /// not silently extend `askOnReturnWindow`.
    func testAnOwnersAutomaticRetryDoesNotExtendTheAskOnReturnWindow() async throws {
        try launch(saved: [])
        await model.start()
        let gate = StepGate()
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        try model.addGateway(sshLan)
        await gate.waitForEntry(1)

        // Network changes while the owner's Dial 1 is in flight at t = 0.
        await model.enqueueNetworkChange().value
        await gate.releaseNext(1)

        // Dial 1 fails at t = 0 (starts 120 s window) and spawns automatic retry Dial 2 (held at gate entry 2).
        await gate.waitForEntry(2)
        XCTAssertEqual(sshDials, 2)

        // Advance to t = 70 s and fail Dial 2: must NOT extend window to t = 190 s.
        clock.advance(by: .seconds(70))
        fake.connectSshFailureAfterGate = refused
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: refused.hermesMessage))

        // Advance 60 s more -> t = 130 s (past 0 + 120 s, inside 70 + 120 s).
        clock.advance(by: .seconds(60))
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "automatic retry of owner's connect must not extend the window")
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testABackgroundDialThatFailsKeepsTheRight() async throws {
        try await addSshGatewayThatFails()

        // A dial the owner did not start (selecting the gateway, say) fails before the return.
        await model.connect(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 2)
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
    }

    func testADialThatReachesTheHostEndsTheRight() async throws {
        // A background dial gets the host key question: it asks nothing, and the return neither.
        try await addSshGatewayThatFails()
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await model.connect(gatewayId: "ssh-lan")
        XCTAssertNil(model.sshPrompts["ssh-lan"])
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertNil(model.sshPrompts["ssh-lan"])
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))

        // A background dial connects, and the connection drops later: the return asks nothing.
        startOver()
        try await addSshGatewayThatFails()
        fake.fail["connectSsh"] = nil
        await model.connect(gatewayId: "ssh-lan")
        XCTAssertTrue(model.isConnected("ssh-lan"))
        model.apply(.connection(gatewayId: "ssh-lan", status: .disconnected))
        XCTAssertEqual(model.state(for: "ssh-lan"), .disconnected)
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 3)
        XCTAssertNil(model.sshPrompts["ssh-lan"])
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testADisconnectEndsTheRightToAsk() async throws {
        try await addSshGatewayThatFails()
        model.disconnect(gatewayId: "ssh-lan")
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 2)
        XCTAssertNil(model.sshPrompts["ssh-lan"])
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    // MARK: - With a network change (`enqueueNetworkChange`)

    func testANetworkChangeInFrontAsksTheSshQuestionInTheWindow() async throws {
        try await addSshGatewayThatFails()
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
        XCTAssertEqual(sshDials, 2)
        XCTAssertEqual(fake.calls("networkChanged").count, 1)
    }

    func testANetworkChangeOutsideTheWindowAsksNothing() async throws {
        try await addSshGatewayThatFails()
        // Zero window expires immediately even without advancing the fake clock.
        model.askOnReturnWindow = .zero
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 2)
        XCTAssertNil(model.sshPrompts["ssh-lan"])
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testANetworkChangeNeverAsksForAnSshGatewayDialledAtLaunch() async throws {
        try launch(saved: [sshLan])
        fake.fail["connectSsh"] = refused
        await model.start()
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: refused.hermesMessage))

        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 2)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "the owner did not start this connect")
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: hostKeyFailure))
    }

    func testANetworkChangeOutOfFrontKeepsTheRightForTheReturn() async throws {
        try await addSshGatewayThatFails()
        alertShows()
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await model.enqueueNetworkChange().value
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 1, "out of front, a change only checks the sockets")

        alertCloses()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
        XCTAssertEqual(sshDials, 2)
    }

    func testACarriedOverDialThatFailsAfterANetworkChangeIsDialledAgainAndAsks() async throws {
        try await addSshGatewayThatFails()
        let gate = StepGate()
        fake.fail["connectSsh"] = nil
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        alertShows()
        alertCloses()
        await gate.waitForEntry(1)
        XCTAssertEqual(sshDials, 2)

        // The network changes while that dial is still under way (inside the window): the change skips it.
        let dialUnderWay = model.connectTokens["ssh-lan"]
        await model.enqueueNetworkChange().value
        XCTAssertEqual(sshDials, 2)
        XCTAssertNotNil(dialUnderWay)
        XCTAssertEqual(model.connectTokens["ssh-lan"], dialUnderWay)

        // It fails: it is dialled again at once, still inside the window, and the host answers.
        fake.sshOutcomes = [newHostKey]
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
        XCTAssertEqual(sshDials, 3)
    }

    func testACarriedOverDialRetriedAfterANetworkChangeDoesNotMakeTheWindowLonger() async throws {
        try await addSshGatewayThatFails()
        clock.advance(by: .seconds(70))

        // The return's dial is still under way when the network changes, and fails after it: it is
        // dialled again at once, still as a carried-over dial, and that fails too.
        let gate = StepGate()
        fake.fail["connectSsh"] = nil
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        alertShows()
        alertCloses()
        await gate.waitForEntry(1)
        XCTAssertEqual(sshDials, 2)
        fake.fail["connectSsh"] = refused
        await model.enqueueNetworkChange().value
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(sshDials, 3)
        XCTAssertEqual(model.state(for: "ssh-lan"), .failed(message: refused.hermesMessage))

        clock.advance(by: .seconds(70))
        fake.fail["connectSsh"] = nil
        fake.sshOutcomes = [newHostKey]
        await returnToTheApp(dials: 4)
        XCTAssertNil(model.sshPrompts["ssh-lan"], "the window counts from the owner's connect")
    }

    func testAnOwnersSshConnectThatFailsAfterANetworkChangeIsDialledAgainAndAsks() async throws {
        try await addSshGatewayThatFails()
        // No window: the question can come only from the immediate retry of the owner's own connect.
        model.askOnReturnWindow = .zero
        let gate = StepGate()
        fake.fail["connectSsh"] = nil
        fake.connectSshGate = { @Sendable in await gate.enter() }
        fake.connectSshFailureAfterGate = refused
        let reconnect = Task { await self.model.connect(gatewayId: "ssh-lan", interactive: true) }
        await gate.waitForEntry(1)
        XCTAssertEqual(sshDials, 2)

        await model.enqueueNetworkChange().value
        fake.sshOutcomes = [newHostKey]
        await gate.releaseAll()
        await reconnect.value
        await model.waitForConnectSettled(gatewayId: "ssh-lan")
        XCTAssertEqual(model.sshPrompts["ssh-lan"], hostKeyQuestion)
        XCTAssertEqual(sshDials, 3)
    }

    func testAReturnAndANetworkChangeDuringOneDialGiveOneMoreDial() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()
        await model.enqueueNetworkChange().value

        // Both happened during the one dial: it fails, and it gets one more dial, not two.
        fake.fail["connect"] = refused
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertEqual(dials(), 2)
        XCTAssertEqual(model.state(for: "lan"), .failed(message: refused.hermesMessage))
    }

    func testANetworkChangeDuringTheDialAfterAReturnGetsOneMore() async throws {
        let gate = StepGate()
        try await addLanGatewayOnAFreshInstall(gate: gate)
        alertShows()
        alertCloses()

        // The dial after the return waits on gate entry 2, and fails after the network changed.
        await gate.releaseNext(1)
        await gate.waitForEntry(2)
        XCTAssertEqual(dials(), 2)
        fake.connectFailureAfterGate = refused
        await model.enqueueNetworkChange().value
        await gate.releaseAll()
        await model.waitForConnectSettled(gatewayId: "lan")
        XCTAssertTrue(model.isConnected("lan"))
        XCTAssertEqual(dials(), 3)
    }

    // MARK: - Test helper timeout (claude 2)

    func testWaitForConnectQueuedTimesOutDeterministicallyOnInjectedClockInsteadOfHanging() async throws {
        try launch(saved: [lan])

        // 1. Nothing queued -> advancing the injected clock past timeout fails deterministically
        // without relying on wall-clock time (`wallClockFallback: nil`).
        let timeoutTask = Task {
            try await self.model.waitForConnectQueued(
                gatewayId: "lan", after: nil, timeout: .seconds(5), wallClockFallback: nil
            )
        }
        await Task.yield()
        clock.advance(by: .seconds(4))
        await Task.yield()
        clock.advance(by: .seconds(1))
        do {
            try await timeoutTask.value
            XCTFail("waitForConnectQueued must throw timedOut when nothing is queued")
        } catch let error as ConnectQueueWaitError {
            XCTAssertEqual(error, .timedOut(gatewayId: "lan", timeout: .seconds(5)))
        }

        // 2. A connect queued before the deadline succeeds cleanly.
        let gate = StepGate()
        fake.connectGate = { @Sendable in await gate.enter() }
        let waitSuccess = Task {
            try await self.model.waitForConnectQueued(
                gatewayId: "lan", after: nil, timeout: .seconds(5), wallClockFallback: nil
            )
        }
        await Task.yield()
        clock.advance(by: .seconds(2))
        let dial = model.startConnectTask(gatewayId: "lan", interactive: true)
        try await waitSuccess.value
        await gate.waitForEntry(1)
        await gate.releaseAll()
        await dial.value
        await model.waitForConnectSettled(gatewayId: "lan")

        // 3. Shutdown wakes a pending waiter with `.shutDown` instead of hanging.
        let shutdownWait = Task {
            try await self.model.waitForConnectQueued(
                gatewayId: "lan", after: model.connectTokens["lan"], timeout: .seconds(5), wallClockFallback: nil
            )
        }
        await Task.yield()
        model.shutdown()
        do {
            try await shutdownWait.value
            XCTFail("waitForConnectQueued must throw shutDown on model shutdown")
        } catch let error as ConnectQueueWaitError {
            XCTAssertEqual(error, .shutDown(gatewayId: "lan"))
        }
    }
}
