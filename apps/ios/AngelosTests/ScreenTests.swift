import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Bot Screen, watch only (desktop `screen-pane.tsx`, `screen-state.ts`): the state ladder, the
/// stream's attach / detach, the event filter and the picture, through the recording client double.
@MainActor
final class ScreenTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private let key = BotScreenKey(gatewayId: "g1", profile: "work")

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-screen-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connect(_ id: String) async throws {
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    private var phase: ScreenPhase? { model.screens[key]?.phase }

    /// Open the window on a connected gateway with `status`; wait for the first read.
    private func openWindow(_ status: DisplayStatus?) async throws {
        try await connect("g1")
        if let status { fake.screenStatuses["g1/work"] = status }
        model.screenWindowOpened(key)
        await eventually("the status read") { model.screens[key]?.phase != .checking }
    }

    private func lease(_ holder: DisplayLeaseHolder, epoch: Int64, profile: String = "work") -> String {
        """
        {"profile_key": "/home/ana/.hermes/profiles/\(profile)", "lease": {"holder": "\(holder == .human ? "human" : "agent")", \
        "viewer_id": null, "viewer_hash": "a1b2c3d4e5f6", "since": 2.0, "epoch": \(epoch), "reason": "Log in, please"}}
        """
    }

    private func statusEvent(_ status: DisplayStatus) -> String {
        """
        {"profile": "\(status.profile)", "supported": \(status.supported), "installed": \(status.installed), "missing": [], \
        "running": \(status.running), "geometry": "\(status.geometry)", "lease": {"holder": "agent", "viewer_id": null, \
        "since": 1.0, "epoch": \(status.lease.epoch), "reason": ""}, "profile_key": "\(status.profileKey)"}
        """
    }

    // MARK: - The ladder

    /// Desktop's order: an older Hermes, then no screen on the host, not installed (the command to
    /// run), off (the blocker), then the stream's own states.
    func testTheLadderFollowsDesktopsOrder() async {
        var state = BotScreenState()
        XCTAssertEqual(state.phase, .checking)
        state.statusError = "G1 is not connected."
        XCTAssertEqual(state.phase, .failed("G1 is not connected."))
        state.status = FakeGatewayClient.displayStatus(supported: false)
        XCTAssertEqual(state.phase, .unsupported)
        state.status = FakeGatewayClient.displayStatus(running: false, installed: false)
        XCTAssertEqual(state.phase, .notInstalled(command: "sudo apt-get install -y tigervnc-standalone-server xfce4"))
        state.status = FakeGatewayClient.displayStatus(running: false, blocker: "Only 312 MB free.")
        XCTAssertEqual(state.phase, .off(blocker: "Only 312 MB free."))
        state.status = FakeGatewayClient.displayStatus()
        XCTAssertEqual(state.phase, .connecting)
        state.stream = .live(width: 1280, height: 800)
        XCTAssertEqual(state.phase, .live)
        state.stream = .ended(reason: "Screen stream ended", code: 1006)
        XCTAssertEqual(state.phase, .ended(reason: "Screen stream ended"))
        state.unavailable = true
        XCTAssertEqual(state.phase, .needsNewerHermes, "an older Hermes wins over everything")

        XCTAssertEqual(ScreenRules.displayLabel(FakeGatewayClient.displayStatus()), ":20 · 1280x800")
        XCTAssertNil(ScreenRules.displayLabel(FakeGatewayClient.displayStatus(running: false)))
        XCTAssertEqual(ScreenRules.controlLabel(FakeGatewayClient.displayStatus(holder: .agent).lease), "Bot in control")
        XCTAssertEqual(ScreenRules.controlLabel(FakeGatewayClient.displayStatus(holder: .human).lease), "Someone has control")
    }

    /// -32601: the bot's Hermes predates Screen. Nothing is observed.
    func testAnOlderHermesNeedsANewerOne() async throws {
        fake.fail["displayStatus"] = .Rpc(code: -32601, message: "method not found")
        try await openWindow(nil)
        XCTAssertEqual(phase, .needsNewerHermes)
        XCTAssertTrue(fake.calls("openBotScreen").isEmpty)
    }

    func testAMissingInstallShowsTheCommandAndNoStream() async throws {
        try await openWindow(FakeGatewayClient.displayStatus(running: false, installed: false))
        guard case .notInstalled(let command) = phase else { return XCTFail("\(String(describing: phase))") }
        XCTAssertTrue(command?.contains("tigervnc") == true)
        XCTAssertTrue(fake.calls("openBotScreen").isEmpty)
    }

    /// Off: Start runs `display.start` and the stream follows; a blocker keeps Start from sending,
    /// and a refused start shows the gateway's own words.
    func testAStoppedScreenStartsAndABlockerOrARefusalIsShown() async throws {
        try await openWindow(FakeGatewayClient.displayStatus(running: false))
        XCTAssertEqual(phase, .off(blocker: nil))
        await model.startScreen(key)
        XCTAssertEqual(fake.calls("displayStart"), ["displayStart work"])
        await eventually("the stream opened") { fake.calls("openBotScreen").count == 1 }
        XCTAssertEqual(phase, .connecting)

        model.screenWindowClosed(key)
        fake.screenStatuses["g1/work"] = FakeGatewayClient.displayStatus(running: false, blocker: "Only 312 MB free.")
        model.screenWindowOpened(key)
        await eventually("the blocker") { phase == .off(blocker: "Only 312 MB free.") }
        await model.startScreen(key)
        XCTAssertEqual(fake.calls("displayStart").count, 1, "a blocker means no start")

        fake.screenStatuses["g1/work"] = FakeGatewayClient.displayStatus(running: false)
        await model.refreshScreenStatus(key)
        fake.fail["displayStart"] = .Rpc(code: 5300, message: "Bot Desktop runs on Linux gateway hosts only")
        await model.startScreen(key)
        XCTAssertEqual(model.screens[key]?.actionError, "Bot Desktop runs on Linux gateway hosts only")
        XCTAssertEqual(model.screens[key]?.starting, false)
    }

    // MARK: - The stream

    /// A running screen attaches by itself; the core's states and frames drive the window; closing
    /// the window closes the stream.
    func testARunningScreenAttachesShowsItsFramesAndClosesWithTheWindow() async throws {
        try await openWindow(FakeGatewayClient.displayStatus())
        await eventually("the stream opened") { fake.screens.count == 1 }
        XCTAssertEqual(phase, .connecting)
        let (listener, handle) = fake.screens[0]
        listener.onScreenState(state: .live(width: 4, height: 2))
        await eventually("live") { phase == .live }
        XCTAssertEqual(model.screens[key]?.stream, .live(width: 4, height: 2))

        // A full frame, then a dirty region: the canvas keeps the rest.
        let full = ScreenUpdate(frameWidth: 4, frameHeight: 2, x: 0, y: 0, width: 4, height: 2,
                                pixels: Data([UInt8](repeating: 0, count: 4 * 2 * 4)))
        listener.onScreenFrame(update: full)
        listener.onScreenFrame(update: ScreenUpdate(frameWidth: 4, frameHeight: 2, x: 2, y: 1, width: 2, height: 1,
                                                    pixels: Data([9, 8, 7, 255, 6, 5, 4, 255])))
        let canvas = model.screenCanvas(key)
        await eventually("the frames painted") { canvas.pixel(x: 3, y: 1) == [6, 5, 4, 255] }
        XCTAssertEqual(canvas.pixel(x: 2, y: 1), [9, 8, 7, 255])
        XCTAssertEqual(canvas.pixel(x: 0, y: 0), [0, 0, 0, 0])
        XCTAssertEqual([canvas.width, canvas.height], [4, 2])
        #if canImport(CoreGraphics)
        XCTAssertEqual(canvas.makeImage()?.width, 4)
        XCTAssertEqual(canvas.makeImage()?.height, 2)
        #endif

        model.screenWindowClosed(key)
        XCTAssertEqual(handle.closes, 1, "closing the window closes the stream (1000)")
        XCTAssertNil(model.screens[key])
        // A late callback after close changes nothing.
        listener.onScreenState(state: .live(width: 4, height: 2))
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertNil(model.screens[key])
    }

    /// An ended stream re-reads the status: still running shows the end and Reconnect (which starts
    /// over on the same handle); stopped shows "Screen is off".
    func testAnEndedStreamRereadsTheStatusAndReconnectStartsOver() async throws {
        try await openWindow(FakeGatewayClient.displayStatus())
        await eventually("the stream opened") { fake.screens.count == 1 }
        let (listener, handle) = fake.screens[0]
        let reads = fake.calls("displayStatus").count
        listener.onScreenState(state: .ended(reason: "Screen stream ended: the connection was lost", code: nil))
        await eventually("the status re-read") { fake.calls("displayStatus").count >= reads + 1 }
        await eventually("the end shown") { phase == .ended(reason: "Screen stream ended: the connection was lost") }
        model.reconnectScreen(key)
        XCTAssertEqual(handle.reconnects, 1)
        XCTAssertEqual(phase, .connecting)

        fake.screenStatuses["g1/work"] = FakeGatewayClient.displayStatus(running: false)
        listener.onScreenState(state: .ended(reason: "The bot's screen is not running.", code: 4001))
        await eventually("off") { phase == .off(blocker: nil) }
        XCTAssertEqual(handle.closes, 1, "a stopped screen's stream is closed")
    }

    /// The frame queue is bounded: a consumer that has not caught up sees only the newest region,
    /// while states and statuses ride their own unbounded stream.
    func testTheFrameQueueKeepsOnlyTheNewestUpdate() async {
        let bridge = ScreenBridge()
        func region(_ tag: UInt8) -> ScreenUpdate {
            ScreenUpdate(frameWidth: 2, frameHeight: 1, x: 0, y: 0, width: 1, height: 1, pixels: Data([tag, 0, 0, 255]))
        }
        bridge.onScreenFrame(update: region(1))
        bridge.onScreenFrame(update: region(2))
        bridge.onScreenFrame(update: region(3))
        var received: [UInt8] = []
        for await frame in bridge.frames {
            received.append(frame.pixels.first ?? 0)
            break
        }
        XCTAssertEqual(received, [3], "a slow consumer keeps only the newest frame")
        bridge.onScreenState(state: .live(width: 4, height: 2))
        var sawLive = false
        for await event in bridge.events {
            if case .state(.live) = event { sawLive = true }
            break
        }
        XCTAssertTrue(sawLive, "states are not dropped by the frame queue")
        bridge.finish()
    }

    /// A dropped dirty rect is never resent by the core: the bridge recovers the drop from the
    /// handle's full snapshot, so no tile stays stale.
    func testADroppedFrameIsRecoveredFromTheCoresSnapshot() async throws {
        try await openWindow(FakeGatewayClient.displayStatus())
        await eventually("the stream opened") { fake.screens.count == 1 }
        let (listener, handle) = fake.screens[0]
        // The bridge holds the handle once `openBotScreen` has returned and the model attached it.
        await eventually("the handle attached") { model.screenTasks.handles[key] != nil }
        handle.snapshotUpdate = ScreenUpdate(frameWidth: 2, frameHeight: 1, x: 0, y: 0, width: 2, height: 1,
                                              pixels: Data([UInt8](repeating: 7, count: 2 * 1 * 4)))
        // Three frames in the same turn: the first goes straight to the waiting drain, the second
        // is buffered and the third drops it, which the bridge answers with the snapshot.
        let dirty = ScreenUpdate(frameWidth: 2, frameHeight: 1, x: 1, y: 0, width: 1, height: 1, pixels: Data([9, 9, 9, 255]))
        listener.onScreenFrame(update: dirty)
        listener.onScreenFrame(update: dirty)
        listener.onScreenFrame(update: dirty)
        let canvas = model.screenCanvas(key)
        await eventually("the snapshot painted") { canvas.pixel(x: 1, y: 0) == [7, 7, 7, 7] }
        XCTAssertEqual(canvas.pixel(x: 0, y: 0), [7, 7, 7, 7])
    }

    /// The gateway came back: a stream that is not live observes again (a new stream); a live one
    /// keeps going.
    func testAGatewayReconnectObservesAgainUnlessTheStreamIsLive() async throws {
        try await openWindow(FakeGatewayClient.displayStatus())
        await eventually("the stream opened") { fake.screens.count == 1 }
        let (listener, first) = fake.screens[0]
        listener.onScreenState(state: .ended(reason: "Screen stream ended", code: nil))
        await eventually("ended") { model.screens[key]?.stream == .ended(reason: "Screen stream ended", code: nil) }

        model.apply(.connection(gatewayId: "g1", status: .reconnecting(attempt: 1, delayMs: 10, message: "dropped")))
        model.apply(.connection(gatewayId: "g1", status: .connected))
        await eventually("a new stream") { fake.screens.count == 2 }
        XCTAssertEqual(first.closes, 1)
        let (second, secondHandle) = fake.screens[1]
        second.onScreenState(state: .live(width: 1280, height: 800))
        await eventually("live") { phase == .live }

        model.apply(.connection(gatewayId: "g1", status: .reconnecting(attempt: 1, delayMs: 10, message: "dropped")))
        model.apply(.connection(gatewayId: "g1", status: .connected))
        let reads = fake.calls("displayStatus").count
        await eventually("the status re-read") { fake.calls("displayStatus").count > reads }
        XCTAssertEqual(fake.screens.count, 2, "a live stream is left alone")
        XCTAssertEqual(secondHandle.closes, 0)
    }

    // MARK: - Events

    /// `display.lease` / `display.status` count only for the window's profile key on its own
    /// gateway; an older lease epoch is dropped; a status saying the screen stopped closes the stream.
    func testStatusAndLeaseEventsAreFilteredByProfileKeyAndGateway() async throws {
        try await openWindow(FakeGatewayClient.displayStatus(epoch: 2))
        try await connect("g2")
        await eventually("the stream opened") { fake.screens.count == 1 }
        let handle = fake.screens[0].handle

        model.apply(.gateway(gatewayId: "g1", type: "display.lease", payloadJson: lease(.human, epoch: 9, profile: "play")))
        model.apply(.gateway(gatewayId: "g2", type: "display.lease", payloadJson: lease(.human, epoch: 9)))
        XCTAssertEqual(ScreenRules.controlLabel(model.screens[key]?.lease), "Bot in control", "another screen's, another gateway's")

        model.apply(.gateway(gatewayId: "g1", type: "display.lease", payloadJson: lease(.human, epoch: 3)))
        XCTAssertEqual(model.screens[key]?.lease?.epoch, 3)
        XCTAssertEqual(ScreenRules.controlLabel(model.screens[key]?.lease), "Someone has control")
        XCTAssertEqual(model.screens[key]?.lease?.reason, "Log in, please")
        model.apply(.gateway(gatewayId: "g1", type: "display.lease", payloadJson: lease(.agent, epoch: 1)))
        XCTAssertEqual(model.screens[key]?.lease?.holder, .human, "an older epoch is about the past")

        let stopped = FakeGatewayClient.displayStatus(running: false, epoch: 3)
        model.apply(.gateway(gatewayId: "g2", type: "display.status", payloadJson: statusEvent(stopped)))
        XCTAssertEqual(handle.closes, 0)
        model.apply(.gateway(gatewayId: "g1", type: "display.status", payloadJson: statusEvent(stopped)))
        XCTAssertEqual(phase, .off(blocker: nil))
        XCTAssertEqual(handle.closes, 1)

        // Started elsewhere (CLI, another desktop): the window attaches by itself.
        model.apply(.gateway(gatewayId: "g1", type: "display.status", payloadJson: statusEvent(FakeGatewayClient.displayStatus(epoch: 3))))
        await eventually("a new stream") { fake.screens.count == 2 }
    }

    /// A read overtaken by an event is a slower answer about the past and is dropped.
    func testAStatusReadOvertakenByAnEventIsDropped() async throws {
        final class StatusGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuations: [CheckedContinuation<Void, Never>] = []
            private var released = false
            private var entered = 0

            nonisolated var enteredCount: Int { lock.withLock { entered } }

            nonisolated func wait() async {
                await withCheckedContinuation { c in
                    let shouldResumeNow: Bool = lock.withLock {
                        entered += 1
                        if released { return true }
                        continuations.append(c)
                        return false
                    }
                    if shouldResumeNow { c.resume() }
                }
            }

            nonisolated func release() {
                let waiting: [CheckedContinuation<Void, Never>] = lock.withLock {
                    released = true
                    let current = continuations
                    continuations.removeAll()
                    return current
                }
                for c in waiting { c.resume() }
            }
        }

        try await openWindow(FakeGatewayClient.displayStatus(running: false))
        let gate = StatusGate()
        fake.screenStatusGate = { @Sendable in await gate.wait() }
        let read = Task { await model.refreshScreenStatus(key) }
        await eventually("the read on its way") { gate.enteredCount >= 1 }
        model.apply(.gateway(gatewayId: "g1", type: "display.status", payloadJson: statusEvent(FakeGatewayClient.displayStatus())))
        fake.screenStatusGate = nil
        gate.release()
        await read.value
        XCTAssertEqual(model.screens[key]?.status?.running, true, "the stopped answer was about the past")
        await eventually("the stream opened") { fake.screens.count == 1 }
    }

    // MARK: - The picture

    func testTheCanvasPaintsRegionsAndStartsOverOnANewSize() async {
        let canvas = ScreenCanvas()
        canvas.apply(ScreenUpdate(frameWidth: 2, frameHeight: 2, x: 0, y: 0, width: 2, height: 2,
                                  pixels: Data([1, 1, 1, 255, 2, 2, 2, 255, 3, 3, 3, 255, 4, 4, 4, 255])))
        XCTAssertEqual(canvas.pixel(x: 1, y: 1), [4, 4, 4, 255])
        canvas.apply(ScreenUpdate(frameWidth: 2, frameHeight: 2, x: 1, y: 0, width: 1, height: 1, pixels: Data([9, 9, 9, 255])))
        XCTAssertEqual(canvas.pixel(x: 1, y: 0), [9, 9, 9, 255])
        XCTAssertEqual(canvas.pixel(x: 0, y: 1), [3, 3, 3, 255])
        // A region that does not fit, or whose bytes do not match, is ignored.
        canvas.apply(ScreenUpdate(frameWidth: 2, frameHeight: 2, x: 1, y: 1, width: 2, height: 1, pixels: Data(count: 8)))
        canvas.apply(ScreenUpdate(frameWidth: 2, frameHeight: 2, x: 0, y: 0, width: 1, height: 1, pixels: Data(count: 3)))
        XCTAssertEqual(canvas.pixel(x: 1, y: 1), [4, 4, 4, 255])
        canvas.apply(ScreenUpdate(frameWidth: 3, frameHeight: 1, x: 0, y: 0, width: 3, height: 1, pixels: Data(count: 12)))
        XCTAssertEqual([canvas.width, canvas.height], [3, 1])
        #if canImport(CoreGraphics)
        XCTAssertEqual(canvas.makeImage()?.width, 3)
        #endif
        XCTAssertEqual(canvas.pixel(x: 2, y: 0), [0, 0, 0, 0])
    }
}
