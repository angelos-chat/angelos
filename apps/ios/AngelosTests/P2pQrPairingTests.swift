import Foundation
import HermesCore
import Observation
import XCTest
@testable import Angelos
#if canImport(UIKit) && canImport(Vision)
import ImageIO
import UIKit
#endif

/// End-to-end iOS model tests for QR pairing & `hermes-p2p://pair` deep links (D3 / D7 / D11 / D12):
/// - Monotonic clock for pending link TTL (zero wall-clock dependency; never drifts after 2027-01-15)
/// - URL -> in-memory UUID one-shot box -> per-window `GatewayEditorTarget.newFromLink(token)` routing
///   (warm launch, cold launch, iPad multi-window isolation, spent-token cover dismissal, expiry & cleanup)
/// - Cross-window duplicate detection, per-window busy guards (confirming, empty `.new`, `.edit`, in-flight)
/// - Single input generation for P2P form (`P2pPairingFormState`) preventing late photo/camera replacement
/// - Camera lifecycle (`QrCameraScanGate`, `QrCameraLifecycleCore`): stop-before-deliver ordering,
///   backgrounding invalidation & recovery, live directive re-check, teardown
/// - Bounded photo loader (`QrImageDecodeBounds`): 36 MP / 16,384 px caps, subsampling, stat-before-read
///   file bounds, inverted-pass fallback with unrelated normal QR
/// - Full-preview deduplication (`P2pQrBatchEvaluator`)
/// - Sheet/cover feedback overlay ownership (`rootOwnsFeedback` / `coverOwnsFeedback`)
/// - External-link warning banner single-source copy & make-active default (non-link stays OFF)
/// - Shared confirmation & opaque `P2pInviteSecret` redemption path (zero `reveal()`) against fake and real core
/// - Zero secret leakage across descriptions, reflection, `dump()`, modal IDs, errors, and notices
/// - Strict env & `#filePath` CLI QR fixture resolution + `.link.txt` (all platforms) and normal/inverted
///   `.png` Vision round-trip (`#if canImport(UIKit) && canImport(Vision)`)
final class P2pQrPairingTests: XCTestCase {
    private var tempDirs: [URL] = []
    private let fixedClock = Date(timeIntervalSince1970: 1_800_000_000)
    private let fixedClockSecs: UInt64 = 1_800_000_000

    /// Controllable sleep-inclusive `ContinuousClock` injected into `HermesAppModel.pendingLinkClock`
    /// (verifying both expiry timestamps and scheduled expiry ticks without real waits).
    private final class ManualContinuousClock: PendingLinkClocking, @unchecked Sendable {
        private struct Waiter {
            let id: UUID
            let deadline: ContinuousClock.Instant
            let continuation: CheckedContinuation<Void, any Error>
        }

        private let lock = NSLock()
        private var current: ContinuousClock.Instant
        private var waiters: [Waiter] = []

        init(_ initial: ContinuousClock.Instant = .now) {
            self.current = initial
        }

        var now: ContinuousClock.Instant {
            get { lock.withLock { current } }
            set {
                let ready: [CheckedContinuation<Void, any Error>] = lock.withLock {
                    current = newValue
                    return drainReadyLocked()
                }
                for cont in ready {
                    cont.resume()
                }
            }
        }

        var pendingWaiterCount: Int {
            lock.withLock { waiters.count }
        }

        func advance(by duration: Duration) {
            let ready: [CheckedContinuation<Void, any Error>] = lock.withLock {
                current = current.advanced(by: duration)
                return drainReadyLocked()
            }
            for cont in ready {
                cont.resume()
            }
        }

        func sleep(until deadline: ContinuousClock.Instant) async throws {
            try Task.checkCancellation()
            let waiterId = UUID()
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, any Error>) in
                    enum Action {
                        case resumeNow
                        case cancelNow
                        case suspended
                    }
                    let action: Action = lock.withLock {
                        if Task.isCancelled {
                            return .cancelNow
                        }
                        if current >= deadline {
                            return .resumeNow
                        }
                        waiters.append(Waiter(id: waiterId, deadline: deadline, continuation: cont))
                        return .suspended
                    }
                    switch action {
                    case .resumeNow:
                        cont.resume()
                    case .cancelNow:
                        cont.resume(throwing: CancellationError())
                    case .suspended:
                        break
                    }
                }
            } onCancel: {
                let cancelled: CheckedContinuation<Void, any Error>? = self.lock.withLock {
                    guard let idx = self.waiters.firstIndex(where: { $0.id == waiterId }) else {
                        return nil
                    }
                    return self.waiters.remove(at: idx).continuation
                }
                cancelled?.resume(throwing: CancellationError())
            }
        }

        private func drainReadyLocked() -> [CheckedContinuation<Void, any Error>] {
            var ready: [CheckedContinuation<Void, any Error>] = []
            waiters.removeAll { waiter in
                if current >= waiter.deadline {
                    ready.append(waiter.continuation)
                    return true
                }
                return false
            }
            return ready
        }
    }

    /// Mutable monotonic seconds box injected into `QrCameraScanGate`.
    private final class ManualClock: @unchecked Sendable {
        private let lock = NSLock()
        private var current: TimeInterval

        init(_ initial: TimeInterval = 1_000) {
            self.current = initial
        }

        var now: TimeInterval {
            get { lock.withLock { current } }
            set { lock.withLock { current = newValue } }
        }

        func advance(by seconds: TimeInterval) {
            lock.withLock { current += seconds }
        }
    }

    // Appendix A golden invites (from `core/tests/fixtures/p2p-invite-vectors.json`).
    private let validCode1 =
        "hermes-p2p-v1:eyJ2IjoxLCJzIjoiZDc1YTk4MDE4MmIxMGFiN2Q1NGJmZWQzYzk2NDA3M2EwZWUxNzJmM2RhYTYyMzI1YWYwMjFhNjhmNzA3NTExYSIsInQiOiJBQUVDQXdRRkJnY0lDUW9MREEwT0R4QVJFaE1VRlJZWEdCa2FHeHdkSGg4IiwiZSI6MTg5MzQ1NjAwMH0.C6U3rw"
    private let validCode2 =
        "hermes-p2p-v1:eyJ2IjoxLCJzIjoiM2Q0MDE3YzNlODQzODk1YTkyYjcwYWE3NGQxYjdlYmM5Yzk4MmNjZjJlYzQ5NjhjYzBjZDU1ZjEyYWY0NjYwYyIsInQiOiJvS0dpbzZTbHBxZW9xYXFycksydXI3Q3hzck8wdGJhM3VMbTZ1N3k5dnI4IiwiZSI6MTg5MzU0MjQwMCwibiI6IkhvbWUgSGVybWVzIiwiYiI6WyIxMjcuMC4wLjE6NDk3MzciLCI4OC45OS4zLjg2QG5vZGUxLmh5cGVyZGh0Lm9yZzo0OTczNyJdfQ.x7DO_A"
    private let validCode3 =
        "hermes-p2p-v1:eyJ2IjoxLCJzIjoiZmM1MWNkOGU2MjE4YTFhMzhkYTQ3ZWQwMDIzMGYwNTgwODE2ZWQxM2JhMzMwM2FjNWRlYjkxMTU0ODkwODAyNSIsInQiOiJfLTdkekx1cW1ZaDNabFZFTXlJUkFBRWpSV2VKcTgzdkFTTkZaNG1yemU4IiwiZSI6MTg5MzYyODgwMCwibiI6IkNhZsOpIEhlcm1lcyDigJQgcHJvZCJ9.HRJErA"

    private var validLink1: String { "hermes-p2p://pair?code=\(validCode1)" }
    private var validLink2: String { "hermes-p2p://pair?code=\(validCode2)" }
    private var validLink3: String { "hermes-p2p://pair?code=\(validCode3)" }

    override func tearDown() {
        for dir in tempDirs {
            try? FileManager.default.removeItem(at: dir)
        }
        tempDirs.removeAll()
        super.tearDown()
    }

    private func makeTempDir(_ name: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-qr-ios-test-\(name)-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDirs.append(dir)
        return dir
    }

    private func makeDefaults() -> UserDefaults {
        UserDefaults(suiteName: UUID().uuidString)!
    }

    @MainActor
    private func makeModel(
        name: String,
        client: (any GatewayClient)? = nil,
        clock: ManualContinuousClock = ManualContinuousClock()
    ) throws -> (HermesAppModel, MultiGatewayManager, FakeGatewayClient, ManualContinuousClock) {
        let dir = try makeTempDir(name)
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: client ?? fake, defaults: makeDefaults())
        model.pendingLinkClock = clock
        return (model, manager, fake, clock)
    }

    @MainActor
    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func invitePayloadBody(_ canonicalCode: String) -> String {
        let prefix = "hermes-p2p-v1:"
        guard canonicalCode.hasPrefix(prefix), let dot = canonicalCode.lastIndex(of: ".") else {
            return canonicalCode
        }
        return String(canonicalCode[canonicalCode.index(canonicalCode.startIndex, offsetBy: prefix.count)..<dot])
    }

    private func sampleGateway(_ id: String, name: String, active: Bool = true) -> GatewayConfig {
        GatewayConfig(
            id: id, name: name, endpoint: "wss://example.com/api/ws", authToken: nil,
            operatorName: "Victor", isActive: active, mode: "remote",
            sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
    }

    private func sampleP2pGateway(_ id: String, name: String) -> GatewayConfig {
        GatewayConfig(
            id: id, name: name, endpoint: "ws://hermes-p2p.invalid/api/ws", authToken: nil,
            operatorName: "Victor", isActive: false, mode: "p2p",
            sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token",
            p2pServerKey: "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            p2pDeviceKeyId: "key-\(id)",
            p2pDevicePublicKey: "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            p2pLabel: name,
            p2pPending: false
        )
    }

    private static func base64UrlNoPad(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    /// Synthesizes a valid checksummed `hermes-p2p-v1:` invite code per `core/src/p2p/invite.rs`
    /// so tests can craft controlled pairs (e.g. identical `t` with distinct `s` or `b`).
    private static func makeInviteCode(
        serverKeyHex: String,
        tokenBase64Url: String,
        expiresAt: UInt64 = 1_893_456_000,
        nameHint: String? = nil,
        bootstrap: [String]? = nil
    ) -> String {
        var fields: [String] = [
            "\"v\":1",
            "\"s\":\"\(serverKeyHex)\"",
            "\"t\":\"\(tokenBase64Url)\"",
            "\"e\":\(expiresAt)",
        ]
        if let nameHint {
            fields.append("\"n\":\"\(nameHint)\"")
        }
        if let bootstrap {
            let quoted = bootstrap.map { "\"\($0)\"" }.joined(separator: ",")
            fields.append("\"b\":[\(quoted)]")
        }
        let json = "{\(fields.joined(separator: ","))}"
        let body = base64UrlNoPad(Data(json.utf8))
        let digest = sha256Bytes(Data("hermes-p2p-v1:\(body)".utf8))
        let checksum = base64UrlNoPad(Data(digest.prefix(4)))
        return "hermes-p2p-v1:\(body).\(checksum)"
    }

    // MARK: - Deep-link URL -> One-Shot Box -> Modal Routing

    @MainActor
    func testDeepLinkUrlRoutesThroughOneShotTokenBoxAndNeverAutoRedeems() async throws {
        let (model, _, fake, _) = try makeModel(name: "deeplink-oneshot")
        defer { model.shutdown() }

        model.windowActivated("win-main")
        let url = try XCTUnwrap(URL(string: validLink2))
        let outcome = model.handleIncomingPairingURL(url, inWindow: "win-main", now: fixedClock)

        guard case .enqueued(let token) = outcome else {
            return XCTFail("Expected .enqueued, got \(outcome)")
        }
        XCTAssertEqual(model.activeModal(window: "win-main"), .gatewayEditor(.newFromLink(token)))
        XCTAssertTrue(model.hasValidPendingP2pLink(token))
        // D3: opening a link must NEVER auto-redeem or connect.
        XCTAssertEqual(fake.calls("redeemP2pInviteSecret"), [])
        XCTAssertEqual(fake.calls("redeemP2pInvite"), [])
        XCTAssertFalse(fake.calls.contains { $0.hasPrefix("connect ") })

        // Strictly one-shot consumption.
        let consumed = try XCTUnwrap(model.consumePendingP2pLink(token))
        XCTAssertEqual(consumed.source, .externalLink)
        XCTAssertTrue(consumed.fromLink)
        XCTAssertTrue(consumed.showsExternalLinkBanner)
        XCTAssertEqual(consumed.externalLinkBanner, P2pPairingCopy.externalLinkBanner)
        XCTAssertEqual(consumed.preview.nameHint, "Home Hermes")
        XCTAssertEqual(consumed.preview.bootstrap?.count, 2)
        XCTAssertNil(model.consumePendingP2pLink(token), "second consumption must return nil")

        // After the open editor consumes its one-shot token, modal-queue sync keeps the active sheet alive.
        model.syncModalQueue()
        XCTAssertEqual(model.activeModal(window: "win-main"), .gatewayEditor(.newFromLink(token)))
        XCTAssertTrue(model.isPendingP2pLinkTokenAlive(token))
        XCTAssertFalse(model.hasValidPendingP2pLink(token))

        // Dismissing the editor cleans up the consumed token tracking.
        model.dismissActiveModal(window: "win-main")
        XCTAssertNil(model.activeModal(window: "win-main"))
        XCTAssertFalse(model.isPendingP2pLinkTokenAlive(token))
    }

    @MainActor
    func testColdLaunchDeepLinkQueuesBeforeWindowRegistrationAndDrainsOnActivation() async throws {
        let (model, _, _, _) = try makeModel(name: "deeplink-cold")
        defer { model.shutdown() }

        let url = try XCTUnwrap(URL(string: validLink1))
        let outcome = model.handleIncomingPairingURL(url, inWindow: nil, now: fixedClock)
        guard case .enqueued(let token) = outcome else {
            return XCTFail("Expected .enqueued on cold launch, got \(outcome)")
        }
        XCTAssertNil(model.activeModal(window: "win-cold"))
        XCTAssertTrue(model.hasValidPendingP2pLink(token))

        // Duplicate delivery before window activation (no window) is deduplicated silently.
        model.lastNotice = nil
        XCTAssertEqual(model.handleIncomingPairingURL(url, inWindow: nil, now: fixedClock), .duplicateIgnored)
        XCTAssertNil(model.lastNotice)

        // Duplicate delivery targeting a specific window while the invite is still held before any
        // window registered surfaces the cross-window duplicate notice instead of staying silent (Claude 3).
        XCTAssertEqual(model.handleIncomingPairingURL(url, inWindow: "win-early", now: fixedClock), .duplicateIgnored)
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.duplicateLinkInAnotherWindowNotice)
        model.lastNotice = nil

        // A different link arriving before activation shows a notice instead of replacing.
        let otherUrl = try XCTUnwrap(URL(string: validLink2))
        XCTAssertEqual(
            model.handleIncomingPairingURL(otherUrl, inWindow: nil, now: fixedClock),
            .busy(notice: P2pPairingCopy.confirmationAlreadyOpenNotice)
        )
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.confirmationAlreadyOpenNotice)

        // First window activates -> drains the cold-launch modal and presents it immediately.
        model.windowActivated("win-cold")
        XCTAssertEqual(model.activeModal(window: "win-cold"), .gatewayEditor(.newFromLink(token)))

        let parsed = try XCTUnwrap(model.consumePendingP2pLink(token))
        XCTAssertEqual(parsed.preview.inviteId, "590d1cc7d032b3319a766dd6c10383b7")
        XCTAssertEqual(parsed.source, .externalLink)
    }

    @MainActor
    func testIpadMultiWindowRoutesToReceivingWindowAndCleansUpOnWindowClose() async throws {
        let (model, _, _, _) = try makeModel(name: "deeplink-multiwindow")
        defer { model.shutdown() }

        model.windowActivated("win-a")
        model.windowActivated("win-b")

        let urlB = try XCTUnwrap(URL(string: validLink2))
        guard case .enqueued(let tokenB) = model.handleIncomingPairingURL(urlB, inWindow: "win-b", now: fixedClock) else {
            return XCTFail("Expected link for win-b to enqueue")
        }
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.newFromLink(tokenB)))
        XCTAssertNil(model.activeModal(window: "win-a"), "unrelated iPad window must stay untouched")

        let urlA = try XCTUnwrap(URL(string: validLink1))
        guard case .enqueued(let tokenA) = model.handleIncomingPairingURL(urlA, inWindow: "win-a", now: fixedClock) else {
            return XCTFail("Expected link for win-a to enqueue")
        }
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.newFromLink(tokenA)))
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.newFromLink(tokenB)))

        // Closing win-b immediately purges tokenB without disturbing win-a or tokenA.
        model.windowClosed("win-b")
        XCTAssertFalse(model.hasValidPendingP2pLink(tokenB))
        XCTAssertNil(model.consumePendingP2pLink(tokenB))
        XCTAssertTrue(model.hasValidPendingP2pLink(tokenA))
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.newFromLink(tokenA)))

        // A late URL targeting the closed window is rejected without leaking into pendingLinks.
        let urlClosed = try XCTUnwrap(URL(string: validLink3))
        if case .rejected = model.handleIncomingPairingURL(urlClosed, inWindow: "win-b", now: fixedClock) {
            // Expected.
        } else {
            XCTFail("Expected link targeting a closed window to be rejected")
        }
        XCTAssertEqual(model.p2pTasks.pendingLinks.count, 1)
    }

    @MainActor
    func testPendingLinkExpiryUsesMonotonicClockIndependentOfWallClockAndClearsOnShutdown() async throws {
        let (model, _, _, clock) = try makeModel(name: "deeplink-ttl")
        defer { model.shutdown() }

        model.windowActivated("win-ttl")
        let url = try XCTUnwrap(URL(string: validLink1))
        // Even with a wall-clock parse timestamp far in the past/future relative to real Date(),
        // TTL relies strictly on `pendingLinkClock` (Claude 1).
        let distantParseDate = Date(timeIntervalSince1970: 1_700_000_000)
        guard case .enqueued(let token) = model.handleIncomingPairingURL(url, inWindow: "win-ttl", now: distantParseDate) else {
            return XCTFail("Expected enqueue")
        }
        XCTAssertEqual(model.activeModal(window: "win-ttl"), .gatewayEditor(.newFromLink(token)))

        // Valid right at the monotonic ContinuousClock TTL boundary (600 s, sleep-inclusive); syncModalQueue keeps it alive.
        XCTAssertEqual(P2pTasks.pendingLinkTTL, .seconds(600))
        clock.advance(by: P2pTasks.pendingLinkTTL)
        model.syncModalQueue()
        XCTAssertTrue(model.hasValidPendingP2pLink(token))
        XCTAssertEqual(model.activeModal(window: "win-ttl"), .gatewayEditor(.newFromLink(token)))

        // 1 second past the monotonic ContinuousClock TTL -> expires in both one-shot box and modal queue.
        clock.advance(by: .seconds(1))
        model.syncModalQueue()
        XCTAssertFalse(model.hasValidPendingP2pLink(token))
        XCTAssertNil(model.consumePendingP2pLink(token))
        XCTAssertNil(model.activeModal(window: "win-ttl"))

        // Shutdown clears all unconsumed links, consumed tracking, and confirming owners.
        let url2 = try XCTUnwrap(URL(string: validLink2))
        guard case .enqueued(let token2) = model.handleIncomingPairingURL(url2, inWindow: "win-ttl", now: fixedClock) else {
            return XCTFail("Expected second enqueue")
        }
        XCTAssertTrue(model.hasValidPendingP2pLink(token2))
        model.shutdown()
        XCTAssertTrue(model.p2pTasks.pendingLinks.isEmpty)
        XCTAssertTrue(model.p2pTasks.consumedLinkTokens.isEmpty)
        XCTAssertTrue(model.p2pTasks.consumedLinkInvites.isEmpty)
        XCTAssertTrue(model.p2pTasks.confirmingInvites.isEmpty)
        XCTAssertNil(model.consumePendingP2pLink(token2))
    }

    @MainActor
    func testExpiredUnconsumedPendingLinkPrunesModalsAcrossColdLaunchQueueAndActive() async throws {
        let (model, _, _, clock) = try makeModel(name: "deeplink-expire-prune")
        defer { model.shutdown() }

        let url1 = try XCTUnwrap(URL(string: validLink1))
        let url2 = try XCTUnwrap(URL(string: validLink2))
        let url3 = try XCTUnwrap(URL(string: validLink3))

        // 1. Cold launch (`pendingRegistrationModals`): expired unconsumed link is pruned so fresh link is NOT `.busy` (Agy 3).
        guard case .enqueued(let coldToken1) = model.handleIncomingPairingURL(url1, inWindow: nil, now: fixedClock) else {
            return XCTFail("Expected cold enqueue")
        }
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.lastNotice = nil
        guard case .enqueued(let coldToken2) = model.handleIncomingPairingURL(url2, inWindow: nil, now: fixedClock) else {
            return XCTFail("Expected fresh cold link to enqueue instead of .busy after expiry")
        }
        XCTAssertNotEqual(coldToken1, coldToken2)
        XCTAssertNil(model.lastNotice)
        XCTAssertEqual(model.pendingRegistrationModals.count, 1)
        model.windowActivated("win-cold")
        XCTAssertEqual(model.activeModal(window: "win-cold"), .gatewayEditor(.newFromLink(coldToken2)))
        model.dismissActiveModal(window: "win-cold")

        // 2. Queued behind a mounting Bot Screen cover in `windowModals[win].queue`: expired entry is pruned.
        let gw = sampleGateway("gw-q", name: "QueueHost")
        try model.addGateway(gw)
        model.windowActivated("win-q")
        model.openScreenCover(BotScreenKey(gatewayId: gw.id, profile: "default"), window: "win-q")
        // Cover is requested (mounting), not yet visible -> deep link queues behind it.
        guard case .enqueued(let queuedToken1) = model.handleIncomingPairingURL(url1, inWindow: "win-q", now: fixedClock) else {
            return XCTFail("Expected queued link behind mounting cover")
        }
        XCTAssertEqual(model.queuedModals(inWindow: "win-q").count, 1)
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.lastNotice = nil
        guard case .enqueued(let queuedToken2) = model.handleIncomingPairingURL(url2, inWindow: "win-q", now: fixedClock) else {
            return XCTFail("Expected fresh queued link to enqueue instead of .busy after expiry")
        }
        XCTAssertNotEqual(queuedToken1, queuedToken2)
        XCTAssertNil(model.lastNotice)
        XCTAssertEqual(model.queuedModals(inWindow: "win-q").count, 1)
        if case .modal(.gatewayEditor(.newFromLink(let onlyToken))) = model.queuedModals(inWindow: "win-q").first?.request {
            XCTAssertEqual(onlyToken, queuedToken2)
        } else {
            XCTFail("Expected only fresh queued token in queue")
        }

        // 3. Unmounted in `windowModals[win].active`: expired entry is pruned and replaced immediately.
        model.windowActivated("win-u")
        guard case .enqueued(let activeToken1) = model.handleIncomingPairingURL(url1, inWindow: "win-u", now: fixedClock) else {
            return XCTFail("Expected active link in win-u")
        }
        XCTAssertEqual(model.activeModal(window: "win-u"), .gatewayEditor(.newFromLink(activeToken1)))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-u"))
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.lastNotice = nil
        guard case .enqueued(let activeToken2) = model.handleIncomingPairingURL(url3, inWindow: "win-u", now: fixedClock) else {
            return XCTFail("Expected fresh link in win-u instead of .busy after unmounted active expiry")
        }
        XCTAssertNotEqual(activeToken1, activeToken2)
        XCTAssertNil(model.lastNotice)
        XCTAssertEqual(model.activeModal(window: "win-u"), .gatewayEditor(.newFromLink(activeToken2)))

        // 4. Mounted but still unconsumed active modal: expiry clears active, raises dismissing fence,
        //    fires teardown, and enqueues fresh link to promote cleanly on `modalDidDismiss`.
        let mountedModal = AppModal.gatewayEditor(.newFromLink(activeToken2))
        model.modalDidAppear(mountedModal, window: "win-u")
        var teardownCount = 0
        model.registerModalTeardown(window: "win-u", modalId: mountedModal.id, token: UUID()) {
            teardownCount += 1
        }
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.lastNotice = nil
        guard case .enqueued(let activeToken3) = model.handleIncomingPairingURL(url1, inWindow: "win-u", now: fixedClock) else {
            return XCTFail("Expected fresh link to queue behind dismissing expired mounted modal")
        }
        XCTAssertEqual(teardownCount, 1)
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-u"))
        XCTAssertNil(model.activeModal(window: "win-u"))
        model.modalDidDismiss(window: "win-u")
        XCTAssertEqual(model.activeModal(window: "win-u"), .gatewayEditor(.newFromLink(activeToken3)))
    }

    @MainActor
    func testExpiredLinkConsumeBeforeModalDidAppearNeverPrunesReentrantlyAndRespectsDismissingFence() async throws {
        let (model, _, _, clock) = try makeModel(name: "repro1-onappear-before-mount")
        defer { model.shutdown() }

        let gw = sampleGateway("gw-r1", name: "CoverHost")
        try model.addGateway(gw)
        model.windowActivated("win-r1")

        let url1 = try XCTUnwrap(URL(string: validLink1))
        let url2 = try XCTUnwrap(URL(string: validLink2))
        guard case .enqueued(let token1) = model.handleIncomingPairingURL(url1, inWindow: "win-r1", now: fixedClock) else {
            return XCTFail("Expected .enqueued")
        }
        let modal1 = AppModal.gatewayEditor(.newFromLink(token1))
        XCTAssertEqual(model.activeModal(window: "win-r1"), modal1)
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-r1"))

        let coverKey = BotScreenKey(gatewayId: gw.id, profile: "default")
        model.openScreenCover(coverKey, window: "win-r1")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-r1"))
        XCTAssertEqual(model.queuedModals(inWindow: "win-r1").count, 1)

        var teardownCount = 0
        model.registerModalTeardown(window: "win-r1", modalId: modal1.id, token: UUID()) {
            teardownCount += 1
        }

        // Advance past TTL: pure validity checks report invalid WITHOUT mutating pendingLinks or windowModals.
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        XCTAssertFalse(model.hasValidPendingP2pLink(token1))
        XCTAssertFalse(model.isPendingP2pLinkTokenAlive(token1))
        XCTAssertNotNil(model.p2pTasks.pendingLinks[token1], "pure validity checks must not mutate pendingLinks")
        XCTAssertEqual(model.activeModal(window: "win-r1"), modal1, "pure validity checks must not mutate windowModals")
        XCTAssertEqual(teardownCount, 0)
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-r1"))

        // Agy Repro 1: `GatewayEditorView.onAppear` runs BEFORE `AppModalSheetPresenter`'s `modalDidAppear`.
        // `consumePendingP2pLink` returns nil for the expired token, NEVER runs teardown mid-onAppear,
        // NEVER clears `activeModal`, and NEVER promotes the queued cover behind the visible sheet.
        XCTAssertNil(model.consumePendingP2pLink(token1))
        XCTAssertEqual(teardownCount, 0, "consumePendingP2pLink must not fire teardown re-entrantly during onAppear")
        XCTAssertEqual(model.activeModal(window: "win-r1"), modal1, "active modal must stay intact during onAppear")
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-r1"))
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-r1"), "queued cover must not promote while editor is visibly appearing")

        // Outer `AppModalSheetPresenter.onAppear` runs next and marks the sheet mounted.
        model.modalDidAppear(modal1, window: "win-r1")
        XCTAssertTrue(model.isActiveModalMounted(inWindow: "win-r1"))

        // Next top-level sync prunes the expired mounted modal through the `dismissing` fence.
        model.syncModalQueue()
        XCTAssertNil(model.activeModal(window: "win-r1"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-r1"), "mounted expired sheet must raise dismissing fence")
        XCTAssertEqual(teardownCount, 1)
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-r1"), "queued cover must wait for modalDidDismiss")

        // UIKit finishes dismissing the expired sheet -> queued cover promotes cleanly.
        model.modalDidDismiss(window: "win-r1")
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-r1"))
        XCTAssertEqual(model.presentedScreenCover(inWindow: "win-r1")?.key, coverKey)

        // Dismiss cover so we can test `consumePendingP2pLink` while `dismissing == true`.
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-r1"))
        model.screenCoverDidAppear(cover, window: "win-r1")
        model.beginScreenCoverDismissal(window: "win-r1")
        model.screenCoverDidDismiss(window: "win-r1")

        // Raise `dismissing` fence on a mounted `.new` editor, then enqueue a fresh link behind it.
        model.presentGatewayEditor(.new, inWindow: "win-r1")
        model.modalDidAppear(.gatewayEditor(.new), window: "win-r1")
        model.dismissActiveModal(window: "win-r1")
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-r1"))

        guard case .enqueued(let token2) = model.handleIncomingPairingURL(url2, inWindow: "win-r1", now: fixedClock) else {
            return XCTFail("Expected fresh link to queue behind dismissing editor")
        }
        XCTAssertNil(model.activeModal(window: "win-r1"))
        // `consumePendingP2pLink` must respect the dismissing fence and leave the queued token intact.
        XCTAssertNil(model.consumePendingP2pLink(token2), "must not consume queued link while window is behind dismissing fence")
        XCTAssertTrue(model.hasValidPendingP2pLink(token2), "refused consume behind dismissing fence must keep token intact")

        model.modalDidDismiss(window: "win-r1")
        XCTAssertEqual(model.activeModal(window: "win-r1"), .gatewayEditor(.newFromLink(token2)))
        let parsed2 = try XCTUnwrap(model.consumePendingP2pLink(token2))
        XCTAssertEqual(parsed2.preview.nameHint, "Home Hermes")
    }

    @MainActor
    func testSyncModalQueueWithExpiringActiveLinkMintsSingleCoverAndPreservesMountedFence() async throws {
        let (model, _, _, clock) = try makeModel(name: "repro3-sync-modal-queue")
        defer { model.shutdown() }

        let gw = sampleGateway("gw-r3", name: "SyncCoverHost")
        try model.addGateway(gw)
        model.windowActivated("win-r3")

        let url1 = try XCTUnwrap(URL(string: validLink1))
        guard case .enqueued(let token1) = model.handleIncomingPairingURL(url1, inWindow: "win-r3", now: fixedClock) else {
            return XCTFail("Expected .enqueued")
        }
        let modal1 = AppModal.gatewayEditor(.newFromLink(token1))
        let coverKey = BotScreenKey(gatewayId: gw.id, profile: "default")
        model.openScreenCover(coverKey, window: "win-r3")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-r3"))

        var teardownCount = 0
        var coverIdDuringTeardown: UUID?
        model.registerModalTeardown(window: "win-r3", modalId: modal1.id, token: UUID()) {
            teardownCount += 1
            coverIdDuringTeardown = model.presentedScreenCover(inWindow: "win-r3")?.id
        }

        // Track every observed `PresentedScreenCover.id` across both `windowModals` and `groups`
        // during a single `syncModalQueue()` call so any re-entrant stale-copy clobber (`cover1 -> nil -> cover2`)
        // or double UUID minting fails deterministically.
        final class CoverObserver: @unchecked Sendable {
            private let lock = NSLock()
            private var seenWindowNonNil = false
            private var _clobberedWindowCoverToNil = false
            private var _distinctNonNilIds: [UUID] = []

            var clobberedWindowCoverToNil: Bool { lock.withLock { _clobberedWindowCoverToNil } }
            var distinctNonNilIds: [UUID] { lock.withLock { _distinctNonNilIds } }

            func sample(windowCoverId: UUID?, groupsCoverId: UUID?) {
                lock.withLock {
                    if let windowCoverId {
                        seenWindowNonNil = true
                        if !_distinctNonNilIds.contains(windowCoverId) {
                            _distinctNonNilIds.append(windowCoverId)
                        }
                    } else if seenWindowNonNil {
                        _clobberedWindowCoverToNil = true
                    }
                    if let groupsCoverId, !_distinctNonNilIds.contains(groupsCoverId) {
                        _distinctNonNilIds.append(groupsCoverId)
                    }
                }
            }
        }
        let observer = CoverObserver()
        @MainActor func observeWindowAndGroups() {
            withObservationTracking {
                _ = model.windowModals
                _ = model.groups.presentedScreenCover
            } onChange: {
                MainActor.assumeIsolated {
                    observer.sample(
                        windowCoverId: model.presentedScreenCover(inWindow: "win-r3")?.id,
                        groupsCoverId: model.groups.presentedScreenCover?.id
                    )
                    observeWindowAndGroups()
                }
            }
        }
        observeWindowAndGroups()

        // Agy Repro 3: unmounted expired active link + queued cover -> `syncModalQueue()` must prune
        // before copying state, run teardown before promotion, never clobber `windowModals`, and
        // mint exactly ONE cover UUID.
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.syncModalQueue()
        observer.sample(
            windowCoverId: model.presentedScreenCover(inWindow: "win-r3")?.id,
            groupsCoverId: model.groups.presentedScreenCover?.id
        )

        XCTAssertEqual(teardownCount, 1)
        XCTAssertNil(coverIdDuringTeardown, "cover must not promote prematurely before step-4 promotion")
        XCTAssertFalse(observer.clobberedWindowCoverToNil, "syncModalQueue must never clobber a promoted cover back to nil")
        XCTAssertEqual(
            observer.distinctNonNilIds.count,
            1,
            "syncModalQueue must mint exactly one PresentedScreenCover UUID, saw \(observer.distinctNonNilIds)"
        )
        let promotedCover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-r3"))
        XCTAssertEqual(observer.distinctNonNilIds, [promotedCover.id])
        XCTAssertEqual(promotedCover.key, coverKey)
        XCTAssertEqual(model.groups.presentedScreenCover, promotedCover, "groups cover mirror must stay in sync with windowModals")
        XCTAssertNil(model.activeModal(window: "win-r3"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-r3"))
        XCTAssertTrue(model.queuedModals(inWindow: "win-r3").isEmpty)

        // Mounted expired active link + queued cover in another window: `syncModalQueue()` must raise
        // `dismissing = true` and hold the cover until `modalDidDismiss`.
        model.windowActivated("win-r3b")
        let url2 = try XCTUnwrap(URL(string: validLink2))
        guard case .enqueued(let token2) = model.handleIncomingPairingURL(url2, inWindow: "win-r3b", now: fixedClock) else {
            return XCTFail("Expected .enqueued in win-r3b")
        }
        let modal2 = AppModal.gatewayEditor(.newFromLink(token2))
        model.modalDidAppear(modal2, window: "win-r3b")
        var teardown2 = 0
        model.registerModalTeardown(window: "win-r3b", modalId: modal2.id, token: UUID()) {
            teardown2 += 1
        }
        model.openScreenCover(coverKey, window: "win-r3b")

        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.syncModalQueue()

        XCTAssertEqual(teardown2, 1)
        XCTAssertNil(model.activeModal(window: "win-r3b"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-r3b"))
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-r3b"))
        XCTAssertEqual(model.queuedModals(inWindow: "win-r3b").count, 1)

        model.modalDidDismiss(window: "win-r3b")
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-r3b"))
        XCTAssertEqual(model.presentedScreenCover(inWindow: "win-r3b")?.key, coverKey)
    }

    @MainActor
    func testTrailingModalDidDismissWithExpiredMountedLinkRaisesDismissingFence() async throws {
        let (model, _, _, clock) = try makeModel(name: "repro2-trailing-dismiss")
        defer { model.shutdown() }

        model.windowActivated("win-r2")
        let url1 = try XCTUnwrap(URL(string: validLink1))
        guard case .enqueued(let token) = model.handleIncomingPairingURL(url1, inWindow: "win-r2", now: fixedClock) else {
            return XCTFail("Expected .enqueued")
        }
        let modal = AppModal.gatewayEditor(.newFromLink(token))
        model.modalDidAppear(modal, window: "win-r2")

        var teardownCount = 0
        model.registerModalTeardown(window: "win-r2", modalId: modal.id, token: UUID()) {
            teardownCount += 1
        }

        // Queue another modal behind the mounted link editor.
        model.presentGatewayEditor(.new, inWindow: "win-r2")
        XCTAssertEqual(model.activeModal(window: "win-r2"), modal)
        XCTAssertEqual(model.queuedModals(inWindow: "win-r2").count, 1)

        // Agy Repro 2: link expires while mounted, and a trailing `modalDidDismiss` arrives before
        // any top-level sync. Clearing the mounted invalid modal MUST raise `dismissing = true` and
        // keep `.gatewayEditor(.new)` queued until UIKit delivers the sheet's real `modalDidDismiss`.
        clock.advance(by: P2pTasks.pendingLinkTTL + .seconds(1))
        model.modalDidDismiss(window: "win-r2")

        XCTAssertNil(model.activeModal(window: "win-r2"), "must not promote queued modal while mounted expired sheet is dismissing")
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-r2"), "dismissing fence must stay raised")
        XCTAssertEqual(model.queuedModals(inWindow: "win-r2").count, 1, "queued modal must wait behind dismissing fence")
        XCTAssertEqual(teardownCount, 1)
        XCTAssertFalse(model.hasValidPendingP2pLink(token))
        XCTAssertNil(model.p2pTasks.pendingLinks[token])

        // Real `modalDidDismiss` from the dismissed expired sheet lowers the fence and promotes `.new`.
        model.modalDidDismiss(window: "win-r2")
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-r2"))
        XCTAssertEqual(model.activeModal(window: "win-r2"), .gatewayEditor(.new))
        XCTAssertTrue(model.queuedModals(inWindow: "win-r2").isEmpty)
        XCTAssertEqual(teardownCount, 1)
    }

    @MainActor
    func testScheduledPendingLinkExpiryTickPrunesViaSyncModalQueueAndCancelsCleanly() async throws {
        let (model, _, _, clock) = try makeModel(name: "scheduled-expiry-tick")
        defer { model.shutdown() }

        let gw = sampleGateway("gw-tick", name: "TickHost")
        try model.addGateway(gw)
        model.windowActivated("win-t1")
        model.windowActivated("win-t2")

        let url1 = try XCTUnwrap(URL(string: validLink1))
        let url2 = try XCTUnwrap(URL(string: validLink2))
        let url3 = try XCTUnwrap(URL(string: validLink3))

        // Link 1 (unmounted) arrives at t0; cover waits behind it.
        guard case .enqueued(let token1) = model.handleIncomingPairingURL(url1, inWindow: "win-t1", now: fixedClock) else {
            return XCTFail("Expected token1 enqueue")
        }
        let coverKey = BotScreenKey(gatewayId: gw.id, profile: "default")
        model.openScreenCover(coverKey, window: "win-t1")
        await eventually("expiry waiter registered for token1") { clock.pendingWaiterCount == 1 }

        // Link 2 (mounted) arrives 100 s later in win-t2; `.new` editor waits behind it.
        clock.advance(by: .seconds(100))
        guard case .enqueued(let token2) = model.handleIncomingPairingURL(url2, inWindow: "win-t2", now: fixedClock) else {
            return XCTFail("Expected token2 enqueue")
        }
        let modal2 = AppModal.gatewayEditor(.newFromLink(token2))
        model.modalDidAppear(modal2, window: "win-t2")
        var teardown2 = 0
        model.registerModalTeardown(window: "win-t2", modalId: modal2.id, token: UUID()) {
            teardown2 += 1
        }
        model.presentGatewayEditor(.new, inWindow: "win-t2")
        XCTAssertEqual(clock.pendingWaiterCount, 1, "multiple pending links must share one scheduled earliest-expiry tick")

        // Right at token1's exact 600 s TTL boundary, the tick has not fired yet.
        clock.advance(by: P2pTasks.pendingLinkTTL - .seconds(100))
        for _ in 0..<5 { await Task.yield() }
        XCTAssertEqual(model.activeModal(window: "win-t1"), .gatewayEditor(.newFromLink(token1)))
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-t1"))

        // 1 s past token1's TTL: WITHOUT calling syncModalQueue() manually, the scheduled expiry tick
        // fires on the injected clock, prunes token1, promotes coverKey, and reschedules for token2.
        clock.advance(by: .seconds(1))
        await eventually("scheduled tick prunes unmounted token1 and promotes cover") {
            model.activeModal(window: "win-t1") == nil
                && model.presentedScreenCover(inWindow: "win-t1")?.key == coverKey
        }
        XCTAssertNil(model.p2pTasks.pendingLinks[token1])
        XCTAssertEqual(model.activeModal(window: "win-t2"), modal2)
        await eventually("scheduled tick rescheduled for token2") { clock.pendingWaiterCount == 1 }

        // 100 s later (past token2's TTL): tick fires for mounted token2, raises dismissing fence,
        // runs teardown once, holds `.new` in queue, and leaves zero pending waiters.
        clock.advance(by: .seconds(100))
        await eventually("scheduled tick prunes mounted token2 with dismissing fence") {
            model.activeModal(window: "win-t2") == nil
                && model.isDismissingModal(inWindow: "win-t2")
                && teardown2 == 1
        }
        XCTAssertEqual(model.queuedModals(inWindow: "win-t2").count, 1)
        XCTAssertEqual(clock.pendingWaiterCount, 0)
        model.modalDidDismiss(window: "win-t2")
        XCTAssertEqual(model.activeModal(window: "win-t2"), .gatewayEditor(.new))

        // Consuming a pending link cancels the scheduled expiry tick cleanly.
        model.windowActivated("win-t3")
        guard case .enqueued(let token3) = model.handleIncomingPairingURL(url3, inWindow: "win-t3", now: fixedClock) else {
            return XCTFail("Expected token3 enqueue")
        }
        await eventually("expiry waiter registered for token3") { clock.pendingWaiterCount == 1 }
        XCTAssertNotNil(model.consumePendingP2pLink(token3))
        await eventually("consuming last pending link cancels expiry tick") { clock.pendingWaiterCount == 0 }
    }

    // MARK: - One-Shot Token on Cover Dismissal (Agy 6), Empty Editor Guard (Agy 7), Cross-Window Dedupe (Claude 3)

    @MainActor
    func testSpentOneShotLinkTokenIsNeverRequeuedWhenScreenCoverDismisses() async throws {
        let (model, _, _, _) = try makeModel(name: "cover-spent-token")
        defer { model.shutdown() }

        let gw = sampleGateway("gw-cover", name: "CoverHost")
        try model.addGateway(gw)
        model.windowActivated("win-cover")

        let key = BotScreenKey(gatewayId: gw.id, profile: "default")
        model.openScreenCover(key, window: "win-cover")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-cover"))
        model.screenCoverDidAppear(cover, window: "win-cover")

        // Deep link opens a cover-hosted `.gatewayEditor(.newFromLink(token))` and consumes its one-shot token.
        let url = try XCTUnwrap(URL(string: validLink1))
        guard case .enqueued(let token) = model.handleIncomingPairingURL(url, inWindow: "win-cover", now: fixedClock) else {
            return XCTFail("Expected .enqueued on cover")
        }
        let modal = AppModal.gatewayEditor(.newFromLink(token))
        XCTAssertEqual(model.activeModal(window: "win-cover", onCover: true), modal)
        model.modalDidAppear(modal, window: "win-cover")
        _ = try XCTUnwrap(model.consumePendingP2pLink(token))
        XCTAssertNil(model.consumePendingP2pLink(token))

        // Dismissing the Bot Screen cover must NOT re-enqueue the already-spent token (Agy 6),
        // AND surfaces a clear notice so the user knows the consumed link confirmation closed (Claude 4).
        model.lastNotice = nil
        model.dismissAllScreenCovers()
        model.modalDidDismiss(window: "win-cover")
        model.screenCoverDidDismiss(window: "win-cover")

        XCTAssertNil(model.activeModal(window: "win-cover"))
        XCTAssertTrue(model.queuedModals(inWindow: "win-cover").isEmpty)
        XCTAssertFalse(model.isPendingP2pLinkTokenAlive(token))
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.linkConfirmationClosedNotice)

        // Contrast 1: if the cover dismisses BEFORE the one-shot token was consumed, it transfers cleanly with no closed notice.
        model.lastNotice = nil
        model.openScreenCover(key, window: "win-cover")
        let cover2 = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-cover"))
        model.screenCoverDidAppear(cover2, window: "win-cover")
        guard case .enqueued(let unconsumedToken) = model.handleIncomingPairingURL(url, inWindow: "win-cover", now: fixedClock) else {
            return XCTFail("Expected .enqueued for unconsumed transfer")
        }
        let modal2 = AppModal.gatewayEditor(.newFromLink(unconsumedToken))
        model.modalDidAppear(modal2, window: "win-cover")
        model.dismissAllScreenCovers()
        model.modalDidDismiss(window: "win-cover")
        model.screenCoverDidDismiss(window: "win-cover")

        XCTAssertEqual(model.activeModal(window: "win-cover", onCover: false), .gatewayEditor(.newFromLink(unconsumedToken)))
        XCTAssertNil(model.lastNotice)
        XCTAssertNotNil(model.consumePendingP2pLink(unconsumedToken))
        model.dismissActiveModal(window: "win-cover")

        // Contrast 2: if the user already cleared the consumed invite before cover dismissal, no closed notice fires.
        model.lastNotice = nil
        model.openScreenCover(key, window: "win-cover")
        let cover3 = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-cover"))
        model.screenCoverDidAppear(cover3, window: "win-cover")
        guard case .enqueued(let clearedToken) = model.handleIncomingPairingURL(url, inWindow: "win-cover", now: fixedClock) else {
            return XCTFail("Expected .enqueued for cleared-invite cover case")
        }
        let modal3 = AppModal.gatewayEditor(.newFromLink(clearedToken))
        model.modalDidAppear(modal3, window: "win-cover")
        _ = try XCTUnwrap(model.consumePendingP2pLink(clearedToken))
        model.clearConsumedP2pLinkInvite(clearedToken)
        model.dismissAllScreenCovers()
        model.modalDidDismiss(window: "win-cover")
        model.screenCoverDidDismiss(window: "win-cover")
        XCTAssertNil(model.activeModal(window: "win-cover"))
        XCTAssertNil(model.lastNotice)
    }

    @MainActor
    func testIncomingLinkWhileEmptyOrEditGatewayEditorIsOpenShowsNoticeWithoutStacking() async throws {
        let (model, _, _, _) = try makeModel(name: "editor-open-guard")
        defer { model.shutdown() }

        let gw = sampleGateway("gw-edit", name: "Existing")
        try model.addGateway(gw)
        model.windowActivated("win-ed")
        let url = try XCTUnwrap(URL(string: validLink1))

        // 1. Empty `.new` gateway editor open -> clear busy notice, zero silent stacking (Agy 7).
        model.presentGatewayEditor(.new, inWindow: "win-ed")
        XCTAssertEqual(model.activeModal(window: "win-ed"), .gatewayEditor(.new))
        model.lastNotice = nil
        XCTAssertEqual(
            model.handleIncomingPairingURL(url, inWindow: "win-ed", now: fixedClock),
            .busy(notice: P2pPairingCopy.gatewayEditorAlreadyOpenNotice)
        )
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.gatewayEditorAlreadyOpenNotice)
        XCTAssertEqual(model.activeModal(window: "win-ed"), .gatewayEditor(.new))
        XCTAssertTrue(model.queuedModals(inWindow: "win-ed").isEmpty)
        XCTAssertTrue(model.p2pTasks.pendingLinks.isEmpty)

        model.dismissActiveModal(window: "win-ed")

        // 2. `.edit(gatewayId:)` editor open -> clear busy notice, zero silent stacking.
        model.presentGatewayEditor(.edit(gatewayId: gw.id), inWindow: "win-ed")
        model.lastNotice = nil
        XCTAssertEqual(
            model.handleIncomingPairingURL(url, inWindow: "win-ed", now: fixedClock),
            .busy(notice: P2pPairingCopy.gatewayEditorAlreadyOpenNotice)
        )
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.gatewayEditorAlreadyOpenNotice)
        XCTAssertEqual(model.activeModal(window: "win-ed"), .gatewayEditor(.edit(gatewayId: gw.id)))
        XCTAssertTrue(model.queuedModals(inWindow: "win-ed").isEmpty)
        XCTAssertTrue(model.p2pTasks.pendingLinks.isEmpty)
    }

    @MainActor
    func testDuplicateLinkDetectionWorksAcrossWindowsWhileBusyGuardStaysPerWindow() async throws {
        let (model, _, _, _) = try makeModel(name: "cross-window-dedupe")
        defer { model.shutdown() }

        model.windowActivated("win-a")
        model.windowActivated("win-b")
        model.windowActivated("win-c")

        let url1 = try XCTUnwrap(URL(string: validLink1))
        let url2 = try XCTUnwrap(URL(string: validLink2))

        // Window A receives link 1.
        guard case .enqueued(let tokenA) = model.handleIncomingPairingURL(url1, inWindow: "win-a", now: fixedClock) else {
            return XCTFail("Expected win-a to enqueue link 1")
        }

        // Same link 1 arriving in the SAME Window A stays silently deduplicated.
        model.lastNotice = nil
        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-a", now: fixedClock), .duplicateIgnored)
        XCTAssertNil(model.lastNotice)

        // Same link 1 arriving in ANOTHER Window B while pending in Window A is deduplicated AND surfaces a notice (Claude 3).
        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-b", now: fixedClock), .duplicateIgnored)
        XCTAssertNil(model.activeModal(window: "win-b"))
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.duplicateLinkInAnotherWindowNotice)

        // Even after Window A consumes its one-shot token (before AND after setting confirmingInvite),
        // Window B still deduplicates link 1 with the cross-window notice while Window A stays silent.
        let parsed1 = try XCTUnwrap(model.consumePendingP2pLink(tokenA))
        model.lastNotice = nil
        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-a", now: fixedClock), .duplicateIgnored)
        XCTAssertNil(model.lastNotice)

        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-b", now: fixedClock), .duplicateIgnored)
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.duplicateLinkInAnotherWindowNotice)

        let ownerA = UUID()
        model.registerP2pRedeemOwner(ownerA)
        model.setP2pConfirmingInvite(parsed1.preview.inviteId, forOwner: ownerA, inWindow: "win-a")
        model.lastNotice = nil
        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-b", now: fixedClock), .duplicateIgnored)
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.duplicateLinkInAnotherWindowNotice)

        // A DIFFERENT invite (link 2) in Window B still opens cleanly (busy check stays per-window).
        guard case .enqueued(let tokenB) = model.handleIncomingPairingURL(url2, inWindow: "win-b", now: fixedClock) else {
            return XCTFail("Expected different link 2 to open in win-b")
        }
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.newFromLink(tokenB)))

        // Dismissing Window A's editor releases invite 1 so another idle window can open it later.
        model.unregisterP2pRedeemOwner(ownerA)
        model.dismissActiveModal(window: "win-a")
        guard case .enqueued(let tokenC) = model.handleIncomingPairingURL(url1, inWindow: "win-c", now: fixedClock) else {
            return XCTFail("Expected link 1 to open in win-c after win-a dismissed")
        }
        XCTAssertEqual(model.activeModal(window: "win-c"), .gatewayEditor(.newFromLink(tokenC)))
    }

    // MARK: - Sheet / Cover Feedback Overlay Ownership (Agy 5)

    @MainActor
    func testFeedbackOwnershipTransfersToPresentedSheetAndCover() async throws {
        let (model, _, _, _) = try makeModel(name: "feedback-ownership")
        defer { model.shutdown() }

        let gw = sampleGateway("gw-fb", name: "FeedbackBox")
        try model.addGateway(gw)
        model.windowActivated("win-fb")

        // 1. Bare root owns notices & error alerts.
        XCTAssertTrue(model.rootOwnsFeedback(inWindow: "win-fb"))
        XCTAssertFalse(model.coverOwnsFeedback(inWindow: "win-fb"))

        // 2. While GatewayEditorView sheet is open on root, root yields feedback to the sheet.
        model.presentGatewayEditor(.new, inWindow: "win-fb")
        XCTAssertFalse(model.rootOwnsFeedback(inWindow: "win-fb"))
        XCTAssertFalse(model.coverOwnsFeedback(inWindow: "win-fb"))
        model.dismissActiveModal(window: "win-fb")
        XCTAssertTrue(model.rootOwnsFeedback(inWindow: "win-fb"))

        // 3. While Bot Screen cover is open without a child sheet, the cover owns feedback.
        let key = BotScreenKey(gatewayId: gw.id, profile: "default")
        model.openScreenCover(key, window: "win-fb")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-fb"))
        model.screenCoverDidAppear(cover, window: "win-fb")
        XCTAssertFalse(model.rootOwnsFeedback(inWindow: "win-fb"))
        XCTAssertTrue(model.coverOwnsFeedback(inWindow: "win-fb"))

        // 4. Sheet presented on top of cover -> both root and cover yield to the sheet.
        let url = try XCTUnwrap(URL(string: validLink1))
        _ = model.handleIncomingPairingURL(url, inWindow: "win-fb", now: fixedClock)
        XCTAssertFalse(model.rootOwnsFeedback(inWindow: "win-fb"))
        XCTAssertFalse(model.coverOwnsFeedback(inWindow: "win-fb"))

        // Dismiss sheet -> cover owns feedback again; dismiss cover -> root owns feedback again.
        model.dismissActiveModal(window: "win-fb")
        XCTAssertTrue(model.coverOwnsFeedback(inWindow: "win-fb"))
        model.dismissAllScreenCovers()
        model.screenCoverDidDismiss(window: "win-fb")
        XCTAssertTrue(model.rootOwnsFeedback(inWindow: "win-fb"))
    }

    // MARK: - Single Input Generation for P2P Form (Claude 2, Codex 1, Agy 4)

    func testP2pPairingFormStateSingleInputGenerationAndNoSilentReplacement() throws {
        let parsed1 = try XCTUnwrap(P2pInviteCheck(validLink1, source: .photoImport, now: fixedClock).parsed)
        let parsed2 = try XCTUnwrap(P2pInviteCheck(validLink2, source: .photoImport, now: fixedClock).parsed)
        let parsedCam = try XCTUnwrap(P2pInviteCheck(validLink3, source: .cameraScan, now: fixedClock).parsed)

        var form = P2pPairingFormState(isP2pNewMode: true)
        XCTAssertFalse(form.canPair(isAnyPairingInProgress: false))

        // 1. Start photo B decode, then user pastes code A before B finishes (Claude 2 / Codex 1 / Agy 4).
        let photoGenB = try XCTUnwrap(form.beginPhotoImport(isPairing: false, isPairedPending: false))
        XCTAssertTrue(form.decodingPhoto)
        XCTAssertFalse(form.canPair(isAnyPairingInProgress: false))

        form.userEditedInviteText(validCode1, now: fixedClock)
        XCTAssertFalse(form.decodingPhoto)
        XCTAssertEqual(form.inviteCheck.preview?.inviteId, parsed1.preview.inviteId)
        XCTAssertTrue(form.canPair(isAnyPairingInProgress: false))

        // Late photo B completion (single, multiple, or error) MUST be discarded and never replace A.
        XCTAssertFalse(form.applyPhotoOutcome(.single(parsed2), generation: photoGenB, isPairing: false, isPairedPending: false))
        XCTAssertFalse(form.applyPhotoOutcome(.multiple([parsed2, parsedCam]), generation: photoGenB, isPairing: false, isPairedPending: false))
        XCTAssertFalse(form.applyPhotoOutcome(.failed("stale error"), generation: photoGenB, isPairing: false, isPairedPending: false))
        XCTAssertEqual(form.inviteCheck.preview?.inviteId, parsed1.preview.inviteId)
        XCTAssertNil(form.auxSheet)
        XCTAssertNil(form.photoError)

        // 2. While a confirmation is enabled (Pair enabled), new imports cannot start or replace it
        //    without explicit clearing first (Codex 1).
        XCTAssertNil(form.beginPhotoImport(isPairing: false, isPairedPending: false))
        XCTAssertNil(form.beginCameraScan(isPairing: false, isPairedPending: false))
        XCTAssertFalse(form.applyCameraResult(parsedCam, generation: form.inputGeneration, isPairing: false, isPairedPending: false))
        XCTAssertFalse(form.applyExternalLink(parsed2, isPairing: false, isPairedPending: false))
        XCTAssertEqual(form.inviteCheck.preview?.inviteId, parsed1.preview.inviteId)

        // 3. Starting pairing bumps generation and blocks any late result during active or pending pairing.
        let genBeforePair = form.inputGeneration
        form.beginPairing()
        XCTAssertNotEqual(form.inputGeneration, genBeforePair)
        XCTAssertFalse(form.applyPhotoOutcome(.single(parsed2), generation: form.inputGeneration, isPairing: true, isPairedPending: false))
        XCTAssertFalse(form.applyCameraResult(parsedCam, generation: form.inputGeneration, isPairing: false, isPairedPending: true))

        // 4. Explicit clear unlocks imports; mode switch invalidates in-flight photo decode.
        form.clearLoadedPairing()
        XCTAssertFalse(form.hasConfirmedCandidate)
        let modePhotoGen = try XCTUnwrap(form.beginPhotoImport(isPairing: false, isPairedPending: false))
        form.setP2pNewMode(false) // switched to Direct / SSH
        XCTAssertFalse(form.decodingPhoto)
        XCTAssertFalse(form.applyPhotoOutcome(.single(parsed2), generation: modePhotoGen, isPairing: false, isPairedPending: false))
        form.setP2pNewMode(true) // switched back to P2P
        XCTAssertFalse(form.applyPhotoOutcome(.single(parsed2), generation: modePhotoGen, isPairing: false, isPairedPending: false))
        XCTAssertNil(form.inviteCheck.preview)

        // 5. Multi-QR photo chooser & camera scan respect generation and dismissal.
        let multiGen = try XCTUnwrap(form.beginPhotoImport(isPairing: false, isPairedPending: false))
        XCTAssertTrue(form.applyPhotoOutcome(.multiple([parsed1, parsed2]), generation: multiGen, isPairing: false, isPairedPending: false))
        guard case .chooseCandidate(_, let chooserGen, let list) = form.auxSheet else {
            return XCTFail("Expected .chooseCandidate auxSheet")
        }
        XCTAssertEqual(chooserGen, multiGen)
        XCTAssertEqual(list.count, 2)
        // Dismissing chooser bumps generation -> stale candidate pick is discarded.
        form.dismissAuxSheet()
        XCTAssertFalse(form.applyCandidatePick(parsed2, generation: chooserGen, isPairing: false, isPairedPending: false))
        XCTAssertNil(form.inviteCheck.preview)

        // Camera scan happy path, then dismiss invalidates any later callbacks.
        let camGen = try XCTUnwrap(form.beginCameraScan(isPairing: false, isPairedPending: false))
        XCTAssertTrue(form.applyCameraResult(parsedCam, generation: camGen, isPairing: false, isPairedPending: false))
        XCTAssertEqual(form.inviteCheck.preview?.inviteId, parsedCam.preview.inviteId)

        form.clearLoadedPairing()
        let dismissGen = try XCTUnwrap(form.beginPhotoImport(isPairing: false, isPairedPending: false))
        form.markDismissed()
        XCTAssertFalse(form.isAlive)
        XCTAssertFalse(form.decodingPhoto)
        XCTAssertFalse(form.applyPhotoOutcome(.single(parsed1), generation: dismissGen, isPairing: false, isPairedPending: false))
    }

    @MainActor
    func testEditorTransientDisappearancePreservesNestedAuxSheetAndRealDismissalAlwaysCleansUp() async throws {
        let (model, _, fake, _) = try makeModel(name: "editor-teardown-vs-auxsheet")
        defer { model.shutdown() }

        let parsed1 = try XCTUnwrap(P2pInviteCheck(validLink1, source: .cameraScan, now: fixedClock).parsed)
        let parsed2 = try XCTUnwrap(P2pInviteCheck(validLink2, source: .photoImport, now: fixedClock).parsed)
        let parsed3 = try XCTUnwrap(P2pInviteCheck(validLink3, source: .photoImport, now: fixedClock).parsed)

        model.windowActivated("win-ed")
        model.presentGatewayEditor(.new, inWindow: "win-ed")
        let modal = AppModal.gatewayEditor(.new)
        model.modalDidAppear(modal, window: "win-ed")

        // 1. Codex 2 / Agy 1: Nested `QrScannerSheet` (`auxSheet = .scanner`) covering editor in iPhone landscape.
        var form = P2pPairingFormState(isP2pNewMode: true)
        let scanGen = try XCTUnwrap(form.beginCameraScan(isPairing: false, isPairedPending: false))
        XCTAssertEqual(form.auxSheet, .scanner(generation: scanGen))

        let presented = model.isGatewayEditorPresented(.new, inWindow: "win-ed", onCover: false)
        XCTAssertTrue(presented)
        XCTAssertTrue(form.isTransientDisappearance(showingSystemPicker: false, isEditorStillPresentedInModel: presented))
        XCTAssertFalse(form.handleViewDisappear(showingSystemPicker: false, isEditorStillPresentedInModel: presented))
        // Transient disappear MUST preserve auxSheet, inputGeneration, and isAlive so the scan completes cleanly.
        XCTAssertTrue(form.isAlive)
        XCTAssertEqual(form.auxSheet, .scanner(generation: scanGen))
        XCTAssertEqual(form.inputGeneration, scanGen)
        XCTAssertTrue(form.applyCameraResult(parsed1, generation: scanGen, isPairing: false, isPairedPending: false))
        XCTAssertEqual(form.inviteCheck.preview?.inviteId, parsed1.preview.inviteId)
        XCTAssertNil(form.auxSheet)

        // 2. Codex 2 / Agy 1: Nested `QrCandidatePickerList` (`auxSheet = .chooseCandidate`) in iPhone landscape.
        form.clearLoadedPairing()
        let photoGen = try XCTUnwrap(form.beginPhotoImport(isPairing: false, isPairedPending: false))
        XCTAssertTrue(form.applyPhotoOutcome(.multiple([parsed2, parsed3]), generation: photoGen, isPairing: false, isPairedPending: false))
        guard case .chooseCandidate(_, let pickGen, _) = form.auxSheet else {
            return XCTFail("Expected .chooseCandidate auxSheet")
        }
        XCTAssertFalse(form.handleViewDisappear(showingSystemPicker: false, isEditorStillPresentedInModel: presented))
        XCTAssertTrue(form.isAlive)
        XCTAssertNotNil(form.auxSheet)
        XCTAssertTrue(form.applyCandidatePick(parsed3, generation: pickGen, isPairing: false, isPairedPending: false))
        XCTAssertEqual(form.inviteCheck.preview?.inviteId, parsed3.preview.inviteId)

        // 3. System picker (`PhotosPicker` / `fileImporter`) covering a still-presented editor is transient.
        form.clearLoadedPairing()
        XCTAssertFalse(form.handleViewDisappear(showingSystemPicker: true, isEditorStillPresentedInModel: presented))
        XCTAssertTrue(form.isAlive)

        // 4. Interactive swipe-down / Cancel (no child sheet or picker open) ALWAYS tears down even if
        //    `onDisappear` fires one tick before `presentationControllerDidDismiss` clears `state.active`.
        XCTAssertTrue(form.handleViewDisappear(showingSystemPicker: false, isEditorStillPresentedInModel: true))
        XCTAssertFalse(form.isAlive)
        model.dismissActiveModal(window: "win-ed")
        model.modalDidDismiss(window: "win-ed")

        // 5. Claude 1: Programmatic dismissal (`dismissAllScreenCovers`) WHILE a system picker or `auxSheet`
        //    is open (even after landscape `onDisappear` already fired transiently!) MUST run full editor cleanup.
        let gw = sampleGateway("gw-prog", name: "ProgHost")
        try model.addGateway(gw)
        model.openScreenCover(BotScreenKey(gatewayId: gw.id, profile: "default"), window: "win-ed")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-ed"))
        model.screenCoverDidAppear(cover, window: "win-ed")

        model.presentGatewayEditor(.new, inWindow: "win-ed")
        model.modalDidAppear(.gatewayEditor(.new), window: "win-ed")
        XCTAssertTrue(model.isGatewayEditorPresented(.new, inWindow: "win-ed", onCover: true))

        var coverForm = P2pPairingFormState(isP2pNewMode: true)
        _ = coverForm.beginCameraScan(isPairing: false, isPairedPending: false)
        let editorId = UUID()
        let box = GatewayEditorTeardownBox()
        box.uncommittedSshKeyIds.insert("ssh-uncommitted-1")
        let photoTask = Task<Void, Never> { try? await Task.sleep(for: .seconds(60)) }
        let keyTask = Task<Void, Never> { try? await Task.sleep(for: .seconds(60)) }
        box.qrPhotoDecodeTask = photoTask
        box.keyImportTask = keyTask
        model.registerP2pRedeemOwner(editorId)
        model.setP2pConfirmingInvite(parsed1.preview.inviteId, forOwner: editorId, inWindow: "win-ed")
        model.registerModalTeardown(window: "win-ed", modalId: AppModal.gatewayEditor(.new).id, token: editorId) {
            box.teardown(
                onDismissForm: { coverForm.markDismissed() },
                deleteSshKey: { keyId in try? model.deleteSshKey(keyId: keyId) },
                unregisterOwner: { model.unregisterP2pRedeemOwner(editorId) }
            )
        }

        // Landscape transient `onDisappear` while scanner + picker cover the still-presented editor: no teardown yet.
        XCTAssertFalse(
            coverForm.handleViewDisappear(
                showingSystemPicker: true,
                isEditorStillPresentedInModel: model.isGatewayEditorPresented(.new, inWindow: "win-ed", onCover: true)
            )
        )
        XCTAssertFalse(box.didTeardown)
        XCTAssertTrue(model.p2pTasks.liveOwners.contains(editorId))
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("deleteSshKey") }, [])

        // Notification tap -> `dismissAllScreenCovers()` dismisses the cover-hosted editor programmatically!
        model.dismissAllScreenCovers()
        XCTAssertFalse(model.isGatewayEditorPresented(.new, inWindow: "win-ed", onCover: true))
        XCTAssertTrue(box.didTeardown, "model-driven dismissal must run cleanup even when already covered in landscape")
        XCTAssertFalse(coverForm.isAlive)
        XCTAssertNil(coverForm.auxSheet)
        XCTAssertTrue(photoTask.isCancelled)
        XCTAssertTrue(keyTask.isCancelled)
        XCTAssertEqual(fake.calls.filter { $0 == "deleteSshKey ssh-uncommitted-1" }, ["deleteSshKey ssh-uncommitted-1"])
        XCTAssertFalse(model.p2pTasks.liveOwners.contains(editorId))
        XCTAssertNil(model.p2pTasks.confirmingInvites[editorId])

        // Portrait programmatic dismissal (`onDisappear` fires while `showingSystemPicker == true` and model no longer presents it):
        var portraitForm = P2pPairingFormState(isP2pNewMode: true)
        XCTAssertTrue(portraitForm.handleViewDisappear(showingSystemPicker: true, isEditorStillPresentedInModel: false))
        XCTAssertFalse(portraitForm.isAlive)

        // 6. Saved SSH key is preserved while unused uncommitted keys are deleted.
        let saveBox = GatewayEditorTeardownBox()
        saveBox.uncommittedSshKeyIds = ["ssh-kept", "ssh-discarded"]
        var deleted: [String] = []
        saveBox.markSaved(keepingSshKeyId: "ssh-kept") { deleted.append($0) }
        XCTAssertEqual(deleted, ["ssh-discarded"])
        XCTAssertTrue(saveBox.teardown(onDismissForm: {}, deleteSshKey: { deleted.append($0) }, unregisterOwner: {}))
        XCTAssertEqual(deleted, ["ssh-discarded"], "saved key must never be deleted on teardown")
        XCTAssertFalse(saveBox.teardown(onDismissForm: {}, deleteSshKey: { deleted.append($0) }, unregisterOwner: {}), "teardown must be idempotent")

        // 7. `purgeModals(gatewayId:)` and `windowClosed(_:)` also fire registered modal teardowns synchronously.
        model.modalDidDismiss(window: "win-ed")
        model.screenCoverDidDismiss(window: "win-ed")
        // `.new` re-presented on root after cover dismissal; dismiss it before presenting `.edit`.
        XCTAssertEqual(model.activeModal(window: "win-ed"), .gatewayEditor(.new))
        model.dismissActiveModal(window: "win-ed")
        model.presentGatewayEditor(.edit(gatewayId: gw.id), inWindow: "win-ed")
        XCTAssertEqual(model.activeModal(window: "win-ed"), .gatewayEditor(.edit(gatewayId: gw.id)))
        model.modalDidAppear(.gatewayEditor(.edit(gatewayId: gw.id)), window: "win-ed")
        var purgeTeardowns = 0
        model.registerModalTeardown(window: "win-ed", modalId: AppModal.gatewayEditor(.edit(gatewayId: gw.id)).id, token: UUID()) {
            purgeTeardowns += 1
        }
        model.purgeModals(gatewayId: gw.id)
        XCTAssertEqual(purgeTeardowns, 1)

        model.windowActivated("win-close-td")
        model.presentGatewayEditor(.new, inWindow: "win-close-td")
        model.modalDidAppear(.gatewayEditor(.new), window: "win-close-td")
        var windowCloseTeardowns = 0
        model.registerModalTeardown(window: "win-close-td", modalId: AppModal.gatewayEditor(.new).id, token: UUID()) {
            windowCloseTeardowns += 1
        }
        model.windowClosed("win-close-td")
        XCTAssertEqual(windowCloseTeardowns, 1)
    }

    // MARK: - Deduplication, Busy Guards, and No Silent Replacement

    @MainActor
    func testDeepLinkDeduplicatesAndNeverReplacesOpenConfirmationOrInFlightPairing() async throws {
        let (model, manager, fake, _) = try makeModel(name: "deeplink-guards")
        defer { model.shutdown() }

        model.windowActivated("win-a")
        let url1 = try XCTUnwrap(URL(string: validLink1))
        let url2 = try XCTUnwrap(URL(string: validLink2))

        // 1. Open link 1, verify duplicate is ignored and different link shows notice instead of replacing.
        guard case .enqueued(let token1) = model.handleIncomingPairingURL(url1, inWindow: "win-a", now: fixedClock) else {
            return XCTFail("Expected link 1 to enqueue")
        }
        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-a", now: fixedClock), .duplicateIgnored)
        XCTAssertNil(model.lastNotice)

        XCTAssertEqual(
            model.handleIncomingPairingURL(url2, inWindow: "win-a", now: fixedClock),
            .busy(notice: P2pPairingCopy.confirmationAlreadyOpenNotice)
        )
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.confirmationAlreadyOpenNotice)
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.newFromLink(token1)))

        let parsed1 = try XCTUnwrap(model.consumePendingP2pLink(token1))
        XCTAssertEqual(parsed1.preview.inviteId, "590d1cc7d032b3319a766dd6c10383b7")
        model.dismissActiveModal(window: "win-a")

        // 2. Manual `.new` editor holding a confirmed candidate under an enabled Pair button:
        //    same invite deduplicates; different invite shows notice and never replaces `.new`.
        model.lastNotice = nil
        model.presentGatewayEditor(.new, inWindow: "win-a")
        let editorOwner = UUID()
        model.registerP2pRedeemOwner(editorOwner)
        model.setP2pConfirmingInvite(parsed1.preview.inviteId, forOwner: editorOwner, inWindow: "win-a")

        XCTAssertEqual(model.handleIncomingPairingURL(url1, inWindow: "win-a", now: fixedClock), .duplicateIgnored)
        XCTAssertEqual(
            model.handleIncomingPairingURL(url2, inWindow: "win-a", now: fixedClock),
            .busy(notice: P2pPairingCopy.confirmationAlreadyOpenNotice)
        )
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new))

        // Unregistering the editor frees the guard.
        model.unregisterP2pRedeemOwner(editorOwner)
        model.dismissActiveModal(window: "win-a")

        // 3. Active redemption in progress -> incoming link shows notice instead of opening or replacing.
        let redeemStarted = AsyncStream<Void>.makeStream()
        let releaseRedeem = AsyncStream<Void>.makeStream()
        let pairedGw = sampleP2pGateway("gw-live", name: "LiveBox")
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            redeemStarted.continuation.yield(())
            for await _ in releaseRedeem.stream { break }
            try manager.addGateway(config: pairedGw)
            return .paired(gateway: pairedGw)
        }

        XCTAssertTrue(model.startP2pRedeem(
            secret: parsed1.secret,
            gatewayName: "LiveBox",
            operatorName: "Victor",
            makeActive: false,
            owner: editorOwner
        ))
        for await _ in redeemStarted.stream { break }

        model.lastNotice = nil
        XCTAssertEqual(
            model.handleIncomingPairingURL(url2, inWindow: "win-a", now: fixedClock),
            .busy(notice: P2pPairingCopy.pairingInProgressNotice)
        )
        XCTAssertEqual(model.lastNotice, P2pPairingCopy.pairingInProgressNotice)
        XCTAssertNil(model.activeModal(window: "win-a"))
        XCTAssertTrue(model.p2pTasks.pendingLinks.isEmpty)

        releaseRedeem.continuation.yield(())
        releaseRedeem.continuation.finish()
        await eventually("redeem finished") { !model.p2pRedeemState.isPairing }
    }

    @MainActor
    func testInvalidExternalLinksRejectWithNonEchoingErrorAndNeverOpenEditor() async throws {
        let (model, _, _, _) = try makeModel(name: "deeplink-invalid")
        defer { model.shutdown() }
        model.windowActivated("win-a")

        let badCases: [(raw: String, expectedSubstring: String, forbiddenEcho: String)] = [
            ("https://example.com/secret-123456", "not a hermes", "secret-123456"),
            (validCode1, "not a hermes", "hermes-p2p-v1:"),
            ("hermes-p2p://pair?code=a&code=b", "duplicate", "hermes-p2p://"),
            ("hermes-p2p://future?code=\(validCode1)", "update angelos", "hermes-p2p-v1:"),
            ("hermes-p2p://pair?code=\(validCode1)#frag-secret", "fragment", "frag-secret"),
        ]

        for item in badCases {
            model.lastError = nil
            let url = try XCTUnwrap(URL(string: item.raw))
            let outcome = model.handleIncomingPairingURL(url, inWindow: "win-a", now: fixedClock)
            guard case .rejected(let message) = outcome else {
                XCTFail("Expected .rejected for \(item.raw), got \(outcome)")
                continue
            }
            XCTAssertEqual(model.lastError, message)
            XCTAssertTrue(
                message.lowercased().contains(item.expectedSubstring),
                "Expected '\(item.expectedSubstring)' in '\(message)'"
            )
            XCTAssertFalse(message.contains(item.forbiddenEcho), "Error echoed untrusted input: \(message)")
            XCTAssertNil(model.activeModal(window: "win-a"))
            XCTAssertTrue(model.p2pTasks.pendingLinks.isEmpty)
        }
    }

    // MARK: - External-Link Banner (Claude 6), Make-Active Default (Claude 7), and Shared Confirmation Path

    @MainActor
    func testExternalLinkBannerAndMakeActiveDefaultWhenGatewaysExist() async throws {
        let (model, _, _, _) = try makeModel(name: "banner-defaults")
        defer { model.shutdown() }

        // Single source of truth for external-link banner prose (Claude 6).
        XCTAssertEqual(
            P2pPairingCopy.externalLinkBanner,
            P2pPairingCopy.externalLinkBannerPrefix
                + P2pPairingCopy.externalLinkCommand
                + P2pPairingCopy.externalLinkBannerSuffix
        )

        // No existing gateways -> external link defaults ON; non-link gateways stay OFF (Claude 7).
        XCTAssertTrue(model.defaultMakeActiveForNewP2pGateway(source: .externalLink))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .pasteOrType))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .cameraScan))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .photoImport))

        // Add an existing gateway -> external link (and non-link gateways) default make-active OFF.
        try model.addGateway(sampleGateway("gw-1", name: "Existing"))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .externalLink))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .pasteOrType))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .cameraScan))
        XCTAssertFalse(model.defaultMakeActiveForNewP2pGateway(source: .photoImport))

        // Banner only displays for `.externalLink` (NOT for in-app QR scan / photo / paste even when `fromLink == true`).
        let fromExternal = try model.parseP2pPairing(validLink1, source: .externalLink, now: fixedClock)
        XCTAssertTrue(fromExternal.fromLink)
        XCTAssertTrue(fromExternal.showsExternalLinkBanner)
        XCTAssertEqual(fromExternal.externalLinkBanner, P2pPairingCopy.externalLinkBanner)
        XCTAssertTrue(P2pPairingCopy.externalLinkBanner.contains("outside Angelos"))
        XCTAssertTrue(P2pPairingCopy.externalLinkBanner.contains("hermes-p2p invite"))
        XCTAssertEqual(
            P2pPairingCopy.persistentAccessNotice,
            "Pairing gives this device persistent owner access until revoked."
        )
        XCTAssertTrue(P2pPairingCopy.nameHintUnverifiedLabel.lowercased().contains("unverified"))
        XCTAssertTrue(P2pPairingCopy.clockSkewAdvice.lowercased().contains("server's clock"))

        for inAppSource: P2pPairingSource in [.pasteOrType, .cameraScan, .photoImport] {
            let parsed = try model.parseP2pPairing(validLink1, source: inAppSource, now: fixedClock)
            XCTAssertTrue(parsed.fromLink)
            XCTAssertFalse(parsed.showsExternalLinkBanner, "\(inAppSource) must not show external-link banner")
            XCTAssertNil(parsed.externalLinkBanner)
        }
    }

    @MainActor
    func testSharedConfirmationAndOpaqueSecretRedemptionAcrossAllEntryPoints() async throws {
        let (model, manager, fake, _) = try makeModel(name: "shared-path")
        defer { model.shutdown() }
        model.windowActivated("win-shared")

        // 1. Paste raw code
        let pastedRaw = try XCTUnwrap(P2pInviteCheck(validCode2, source: .pasteOrType, now: fixedClock).parsed)
        // 2. Paste pairing link
        let pastedLink = try XCTUnwrap(P2pInviteCheck(validLink2, source: .pasteOrType, now: fixedClock).parsed)
        // 3. Camera scan
        guard case .single(let scanned) = P2pQrBatchEvaluator.evaluate(payloads: [validLink2], source: .cameraScan, now: fixedClock) else {
            return XCTFail("Expected .single from camera scan")
        }
        // 4. Photo import
        guard case .single(let fromPhoto) = P2pQrBatchEvaluator.evaluate(payloads: [validLink2], source: .photoImport, now: fixedClock) else {
            return XCTFail("Expected .single from photo import")
        }
        // 5. External deep link
        let url = try XCTUnwrap(URL(string: validLink2))
        guard case .enqueued(let token) = model.handleIncomingPairingURL(url, inWindow: "win-shared", now: fixedClock) else {
            return XCTFail("Expected .enqueued from external link")
        }
        let fromDeepLink = try XCTUnwrap(model.consumePendingP2pLink(token))

        // Every entry point lands on the exact same confirmation preview.
        let all = [pastedRaw, pastedLink, scanned, fromPhoto, fromDeepLink]
        for candidate in all {
            XCTAssertEqual(candidate.preview, pastedRaw.preview)
            XCTAssertEqual(candidate.preview.nameHint, "Home Hermes")
            XCTAssertEqual(candidate.preview.bootstrap?.count, 2)
            XCTAssertTrue(candidate.preview.serverFingerprint.contains("…"))
        }

        // Redeem via the opaque secret path (`client.redeemP2pInviteSecret`, never `redeemP2pInvite`).
        let pairedGw = sampleP2pGateway("gw-secret", name: "Home Hermes")
        fake.p2pRedeemHandler = { code, name, operatorName, makeActive, listener in
            XCTAssertEqual(code, self.validCode2)
            XCTAssertEqual(name, "Home Hermes")
            XCTAssertEqual(operatorName, "Victor")
            XCTAssertFalse(makeActive)
            listener.onStage(stage: .redeeming)
            try manager.addGateway(config: pairedGw)
            return .paired(gateway: pairedGw)
        }

        let owner = UUID()
        model.registerP2pRedeemOwner(owner)
        XCTAssertTrue(model.startP2pRedeem(
            secret: fromDeepLink.secret,
            gatewayName: fromDeepLink.preview.nameHint,
            operatorName: "Victor",
            makeActive: false,
            owner: owner
        ))
        await eventually("paired via opaque secret") {
            model.p2pRedeemState(forOwner: owner) == .paired(pairedGw)
        }
        XCTAssertEqual(fake.calls.filter { $0 == "redeemP2pInviteSecret" }, ["redeemP2pInviteSecret"])
        XCTAssertEqual(fake.calls.filter { $0 == "redeemP2pInvite" }, [])
        XCTAssertEqual(model.consumePairedP2pRedeem(forOwner: owner), pairedGw)
    }

    @MainActor
    func testRealCoreRedeemP2pInviteSecretFromExternalLinkEndToEnd() async throws {
        let dir = try makeTempDir("real-core-secret")
        final class MemoryStore: SecretStore, @unchecked Sendable {
            private let lock = NSLock()
            private var values: [String: Data] = [:]
            func read(name: String) throws -> Data? { lock.withLock { values[name] } }
            func write(name: String, value: Data) throws { lock.withLock { values[name] = value } }
            func delete(name: String) throws { _ = lock.withLock { values.removeValue(forKey: name) } }
            func value(_ name: String) -> Data? { lock.withLock { values[name] } }
        }
        final class PairTransport: P2pTransport, @unchecked Sendable {
            private let lock = NSLock()
            private var sink: P2pInboundSink?
            private var generation: UInt64 = 0
            private var buf = Data()

            private func frame(type: UInt8, sid: UInt32, payload: Data) -> Data {
                var out = Data(capacity: 9 + payload.count)
                out.append(type)
                var s = sid.bigEndian
                var l = UInt32(payload.count).bigEndian
                withUnsafeBytes(of: &s) { out.append(contentsOf: $0) }
                withUnsafeBytes(of: &l) { out.append(contentsOf: $0) }
                out.append(payload)
                return out
            }

            func attachSink(sink: P2pInboundSink) { lock.withLock { self.sink = sink } }

            func ensureStarted() throws -> UInt64 {
                let (gen, s, fresh): (UInt64, P2pInboundSink?, Bool) = lock.withLock {
                    if generation > 0 { return (generation, sink, false) }
                    generation += 1
                    return (generation, sink, true)
                }
                if fresh {
                    s?.onIpcBytes(generation: gen, data: frame(type: 1, sid: 0, payload: Data(#"{"op":"ready","proto":1,"version":1}"#.utf8)))
                }
                return gen
            }

            func sendIpc(generation: UInt64, data: Data) throws {
                let (frames, s): ([(UInt8, UInt32, Data)], P2pInboundSink?) = try lock.withLock {
                    guard generation == self.generation else { throw P2pTransportError.StaleGeneration }
                    buf.append(data)
                    var parsed: [(UInt8, UInt32, Data)] = []
                    while buf.count >= 9 {
                        let start = buf.startIndex
                        let type = buf[start]
                        let sid = (UInt32(buf[start + 1]) << 24) | (UInt32(buf[start + 2]) << 16)
                            | (UInt32(buf[start + 3]) << 8) | UInt32(buf[start + 4])
                        let len = (UInt32(buf[start + 5]) << 24) | (UInt32(buf[start + 6]) << 16)
                            | (UInt32(buf[start + 7]) << 8) | UInt32(buf[start + 8])
                        let total = 9 + Int(len)
                        if buf.count < total { break }
                        parsed.append((type, sid, buf.subdata(in: start + 9 ..< start + total)))
                        buf.removeFirst(total)
                    }
                    return (parsed, sink)
                }
                for (type, sid, payload) in frames {
                    if type == 1, let json = String(data: payload, encoding: .utf8), json.contains(#""op":"open""#) {
                        let reqId = Self.extractInt(json, key: "req_id") ?? 1
                        let streamId = Self.extractInt(json, key: "stream_id") ?? 1
                        s?.onIpcBytes(
                            generation: generation,
                            data: frame(type: 1, sid: 0, payload: Data(#"{"op":"opened","proto":1,"req_id":\#(reqId),"stream_id":\#(streamId)}"#.utf8))
                        )
                    } else if type == 2, let text = String(data: payload, encoding: .utf8), text.hasPrefix("{") {
                        s?.onIpcBytes(
                            generation: generation,
                            data: frame(type: 2, sid: sid, payload: Data("{\"ok\":true,\"label\":\"QrLinkPhone\"}\n".utf8))
                        )
                        s?.onIpcBytes(generation: generation, data: frame(type: 3, sid: sid, payload: Data()))
                    }
                }
            }

            func terminate(generation: UInt64) { lock.withLock { if self.generation == generation { self.generation = 0 } } }
            func suspend() {}
            func resume() {}
            func shutdown() { lock.withLock { generation = 0 } }

            private static func extractInt(_ json: String, key: String) -> Int? {
                guard let range = json.range(of: #""\#(key)":\s*(\d+)"#, options: .regularExpression) else { return nil }
                let sub = json[range]
                guard let colon = sub.lastIndex(of: ":") else { return nil }
                return Int(sub[sub.index(after: colon)...].trimmingCharacters(in: .whitespaces))
            }
        }

        let store = MemoryStore()
        let manager = try MultiGatewayManager.withSecretStore(configDir: dir.path, secretStore: store)
        let client = HermesClient(manager: manager)
        client.setP2pTransport(transport: PairTransport())
        let clock = ManualContinuousClock()
        let model = HermesAppModel(manager: manager, client: client, defaults: makeDefaults())
        model.pendingLinkClock = clock
        defer { model.shutdown() }

        model.windowActivated("win-real")
        let url = try XCTUnwrap(URL(string: validLink1))
        guard case .enqueued(let token) = model.handleIncomingPairingURL(url, inWindow: "win-real", now: fixedClock) else {
            return XCTFail("Expected .enqueued")
        }
        let parsed = try XCTUnwrap(model.consumePendingP2pLink(token))

        let outcome = try await model.redeemP2pInviteSecret(
            secret: parsed.secret,
            gatewayName: "QR Real Core",
            operatorName: "Victor",
            makeActive: true
        )
        guard case .paired(let gateway) = outcome else {
            return XCTFail("Expected .paired, got \(outcome)")
        }
        XCTAssertEqual(gateway.name, "QR Real Core")
        XCTAssertEqual(gateway.p2pLabel, "QrLinkPhone")
        XCTAssertTrue(gateway.isP2P)
        let keyId = try XCTUnwrap(gateway.p2pDeviceKeyId)
        XCTAssertEqual(store.value("p2p-key/\(keyId)")?.count, 32)
    }

    // MARK: - Batch Evaluator (Agy 10), Camera Lifecycle (Codex 2 / Agy 1 / Agy 2), and Image Bounds (Claude 4 / Codex 3 / Agy 8)

    func testQrBatchEvaluatorHandlesEmptySingleDuplicateMultipleFullPreviewAndErrorPriority() {
        XCTAssertEqual(P2pQrBatchEvaluator.evaluate(payloads: [], source: .photoImport, now: fixedClock), .noCodesFound)
        XCTAssertEqual(P2pQrBatchEvaluator.evaluate(payloads: ["  \t\r\n "], source: .photoImport, now: fixedClock), .noCodesFound)

        // Single valid link.
        guard case .single(let one) = P2pQrBatchEvaluator.evaluate(payloads: [validLink1], source: .photoImport, now: fixedClock) else {
            return XCTFail("Expected .single")
        }
        XCTAssertEqual(one.source, .photoImport)
        XCTAssertTrue(one.fromLink)

        // Duplicate representations of the SAME invite (link + raw) deduplicate to `.single`.
        guard case .single(let deduped) = P2pQrBatchEvaluator.evaluate(
            payloads: [validLink1, validCode1, validLink1],
            source: .photoImport,
            now: fixedClock
        ) else {
            return XCTFail("Expected duplicate invite payloads to deduplicate to .single")
        }
        XCTAssertEqual(deduped.preview, one.preview)

        // Multiple DISTINCT valid invites -> `.multiple` (never guesses).
        guard case .multiple(let candidates) = P2pQrBatchEvaluator.evaluate(
            payloads: ["https://unrelated.example", validLink1, validLink2, validCode1],
            source: .photoImport,
            now: fixedClock
        ) else {
            return XCTFail("Expected .multiple for two distinct Hermes invites")
        }
        XCTAssertEqual(candidates.count, 2)
        XCTAssertEqual(candidates[0].preview.inviteId, "590d1cc7d032b3319a766dd6c10383b7")
        XCTAssertEqual(candidates[1].preview.nameHint, "Home Hermes")

        // Agy 10: Two invites sharing the EXACT SAME `t` (`inviteId`) with different serverKey or
        // different bootstrap MUST stay distinct (dedupe on full `P2pInvitePreview`, not `inviteId`).
        let sharedToken = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
        let keyA = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        let keyB = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        let sameTokenDiffServer = Self.makeInviteCode(serverKeyHex: keyB, tokenBase64Url: sharedToken)
        let sameTokenDiffBootstrap = Self.makeInviteCode(
            serverKeyHex: keyA,
            tokenBase64Url: sharedToken,
            bootstrap: ["127.0.0.1:49737"]
        )
        guard case .multiple(let diffServerList) = P2pQrBatchEvaluator.evaluate(
            payloads: [validCode1, sameTokenDiffServer],
            source: .photoImport,
            now: fixedClock
        ) else {
            return XCTFail("Expected .multiple when inviteId matches but serverKey differs")
        }
        XCTAssertEqual(diffServerList.count, 2)
        XCTAssertEqual(diffServerList[0].preview.inviteId, diffServerList[1].preview.inviteId)
        XCTAssertNotEqual(diffServerList[0].preview.serverFingerprint, diffServerList[1].preview.serverFingerprint)

        guard case .multiple(let diffBootstrapList) = P2pQrBatchEvaluator.evaluate(
            payloads: [validCode1, sameTokenDiffBootstrap],
            source: .photoImport,
            now: fixedClock
        ) else {
            return XCTFail("Expected .multiple when inviteId and serverKey match but bootstrap differs")
        }
        XCTAssertEqual(diffBootstrapList.count, 2)
        XCTAssertEqual(diffBootstrapList[0].preview.inviteId, diffBootstrapList[1].preview.inviteId)
        XCTAssertNotEqual(diffBootstrapList[0].preview.bootstrap, diffBootstrapList[1].preview.bootstrap)

        // Mixed non-Hermes QR + unsupported Hermes link -> surfaces the more specific Hermes error.
        guard case .invalid(let specificError) = P2pQrBatchEvaluator.evaluate(
            payloads: ["https://example.com/wifi", "hermes-p2p://v2?code=\(validCode1)"],
            source: .photoImport,
            now: fixedClock
        ) else {
            return XCTFail("Expected .invalid")
        }
        XCTAssertTrue(specificError.lowercased().contains("update angelos"), specificError)

        // Non-ASCII whitespace (U+00A0) is NOT trimmed by P2pInviteCheck (normative D1).
        guard case .invalid = P2pInviteCheck("\u{00A0}\(validCode1)", now: fixedClock) else {
            return XCTFail("U+00A0 NBSP must not be silently trimmed before core parsing")
        }
    }

    func testCameraScanGateStopsOnValidCodeBackgroundAndDismissAndDebouncesHints() throws {
        let clock = ManualClock(100)
        let gate = QrCameraScanGate(hintDebounceInterval: 2.0, clock: { clock.now })

        // Inactive initially -> discards frames.
        XCTAssertFalse(gate.isAcceptingFrames)
        XCTAssertNil(gate.processFrame(payloads: [validLink1], clockForParser: fixedClock))

        // Activate -> non-Hermes QR emits a debounced hint.
        gate.setActive(true)
        XCTAssertTrue(gate.isAcceptingFrames)
        let firstHint = try XCTUnwrap(gate.processFrame(payloads: ["https://example.com"], clockForParser: fixedClock))
        guard case .hint(let msg) = firstHint.event else {
            return XCTFail("Expected .hint, got \(firstHint)")
        }
        XCTAssertTrue(msg.lowercased().contains("not a hermes"), msg)
        XCTAssertTrue(gate.confirmDelivery(firstHint))

        // Same hint within 2.0 s monotonic is debounced.
        clock.advance(by: 0.5)
        XCTAssertNil(gate.processFrame(payloads: ["https://another.example"], clockForParser: fixedClock))

        // After debounce interval, emits again.
        clock.advance(by: 2.0)
        let secondHint = try XCTUnwrap(gate.processFrame(payloads: ["https://another.example"], clockForParser: fixedClock))
        XCTAssertTrue(gate.confirmDelivery(secondHint))

        // Backgrounding pauses capture and discards frames; foregrounding before completion resumes.
        gate.setActive(false)
        XCTAssertFalse(gate.isAcceptingFrames)
        XCTAssertNil(gate.processFrame(payloads: [validLink1], clockForParser: fixedClock))
        gate.setActive(true)
        XCTAssertTrue(gate.isAcceptingFrames)

        // Multi-QR frame pauses and delivers `.foundMultiple`; late frames are discarded until resetForRescan().
        let multi = try XCTUnwrap(gate.processFrame(payloads: [validLink1, validLink2], clockForParser: fixedClock))
        guard case .foundMultiple(let list) = multi.event else {
            return XCTFail("Expected .foundMultiple, got \(multi)")
        }
        XCTAssertEqual(list.count, 2)
        XCTAssertFalse(gate.isAcceptingFrames)
        XCTAssertTrue(gate.canDeliver(multi))
        XCTAssertTrue(gate.confirmDelivery(multi))
        XCTAssertFalse(gate.confirmDelivery(multi), "terminal delivery must be strictly one-shot")
        XCTAssertNil(gate.processFrame(payloads: [validLink1], clockForParser: fixedClock))

        // Re-arm for rescan -> single valid code stops permanently once delivered.
        gate.resetForRescan()
        let single = try XCTUnwrap(gate.processFrame(payloads: [validLink1], clockForParser: fixedClock))
        guard case .foundSingle(let parsed) = single.event else {
            return XCTFail("Expected .foundSingle, got \(single)")
        }
        XCTAssertEqual(parsed.source, .cameraScan)
        XCTAssertFalse(gate.isAcceptingFrames)
        XCTAssertTrue(gate.confirmDelivery(single))
        // Spurious setActive(true) after confirmed completion never restarts.
        gate.setActive(true)
        XCTAssertFalse(gate.isAcceptingFrames)
        XCTAssertNil(gate.processFrame(payloads: [validLink2], clockForParser: fixedClock))

        // Dismiss gate permanently discards frames and invalidates in-flight deliveries.
        let gate2 = QrCameraScanGate(clock: { clock.now })
        gate2.setActive(true)
        let inFlight = try XCTUnwrap(gate2.processFrame(payloads: [validLink1], clockForParser: fixedClock))
        gate2.dismiss()
        XCTAssertFalse(gate2.canDeliver(inFlight))
        XCTAssertFalse(gate2.confirmDelivery(inFlight))
        gate2.setActive(true)
        gate2.resetForRescan()
        XCTAssertFalse(gate2.isAcceptingFrames)
        XCTAssertNil(gate2.processFrame(payloads: [validLink1], clockForParser: fixedClock))
    }

    @MainActor
    func testCameraLifecycleEnforcesStopBeforeDeliverDiscardsAfterBackgroundAndReconcilesLiveState() async {
        final class Recorder: @unchecked Sendable {
            private let lock = NSLock()
            private var _trace: [String] = []
            private var _stopQueue: [@Sendable () -> Void] = []
            private var _mainQueue: [@MainActor @Sendable () -> Void] = []

            var trace: [String] { lock.withLock { _trace } }
            var mainQueueCount: Int { lock.withLock { _mainQueue.count } }

            func log(_ item: String) { lock.withLock { _trace.append(item) } }
            func clearTrace() { lock.withLock { _trace.removeAll() } }
            func enqueueStop(_ work: @escaping @Sendable () -> Void) { lock.withLock { _stopQueue.append(work) } }
            func enqueueMain(_ work: @escaping @MainActor @Sendable () -> Void) { lock.withLock { _mainQueue.append(work) } }

            func pumpStopQueue() {
                let pending = lock.withLock {
                    let copy = _stopQueue
                    _stopQueue.removeAll()
                    return copy
                }
                for work in pending { work() }
            }

            @MainActor
            func pumpMainQueue() {
                let pending = lock.withLock {
                    let copy = _mainQueue
                    _mainQueue.removeAll()
                    return copy
                }
                for work in pending { work() }
            }
        }

        let clock = ManualClock(200)
        let lifecycle = QrCameraLifecycleCore(gate: QrCameraScanGate(clock: { clock.now }))
        let rec = Recorder()

        // 1. Live directive + Agy 2 stale snapshot protection + foreground recovery.
        lifecycle.update(isScanning: true, torchOn: true, scanGeneration: 0)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: true))

        // Transient resign-active pauses camera & torch; didBecomeActive reconciles back using desiredScanning.
        lifecycle.pauseForLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))
        lifecycle.resumeFromLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: true))

        // 2. Codex 2: Backgrounding AFTER processFrame accepted a valid QR, BEFORE capture stops.
        lifecycle.handleFrame(
            payloads: [validLink1],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in
                rec.enqueueStop {
                    rec.log("stop")
                    afterStop()
                }
            },
            deliverOnMain: { work in
                rec.enqueueMain(work)
            },
            onEvent: { _ in
                rec.log("ui")
                return true
            }
        )
        // Immediately after frame acceptance, live directive is ALREADY false (stale update() cannot restart!).
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))
        // App backgrounds before stopQueue runs -> invalidates delivery.
        lifecycle.pauseForLifecycle()
        rec.pumpStopQueue()
        rec.pumpMainQueue()
        XCTAssertEqual(rec.trace, ["stop"], "capture must stop, and UI must NOT receive result after backgrounding")

        // Returning to foreground recovers cleanly because UI never received the discarded result.
        lifecycle.resumeFromLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: true))

        // 3. Codex 2: Backgrounding AFTER capture stopped, BEFORE MainActor callback executes.
        rec.clearTrace()
        lifecycle.handleFrame(
            payloads: [validLink1],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in
                rec.enqueueStop {
                    rec.log("stop")
                    afterStop()
                }
            },
            deliverOnMain: { work in
                rec.enqueueMain(work)
            },
            onEvent: { _ in
                rec.log("ui")
                return true
            }
        )
        rec.pumpStopQueue()
        XCTAssertEqual(rec.trace, ["stop"])
        XCTAssertEqual(rec.mainQueueCount, 1)
        // Background right before MainActor drains -> MainActor callback MUST discard.
        lifecycle.pauseForLifecycle()
        rec.pumpMainQueue()
        XCTAssertEqual(rec.trace, ["stop"], "queued MainActor delivery must be discarded after backgrounding")

        // Recover again on foreground.
        lifecycle.resumeFromLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: true))

        // 4. Normal happy path: strict stop-before-deliver ordering (Codex 2).
        rec.clearTrace()
        lifecycle.handleFrame(
            payloads: [validLink2],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in
                rec.enqueueStop {
                    rec.log("stop")
                    afterStop()
                }
            },
            deliverOnMain: { work in
                rec.log("enqueue-main")
                rec.enqueueMain(work)
            },
            onEvent: { event in
                if case .foundSingle(let parsed) = event {
                    rec.log("ui:\(parsed.preview.nameHint ?? "")")
                }
                return true
            }
        )
        XCTAssertEqual(rec.mainQueueCount, 0, "UI delivery must not even be queued before capture stops")
        rec.pumpStopQueue()
        XCTAssertEqual(rec.trace, ["stop", "enqueue-main"])
        rec.pumpMainQueue()
        XCTAssertEqual(rec.trace, ["stop", "enqueue-main", "ui:Home Hermes"])
        // Once delivered, camera stays stopped even across pause/resume until explicit rescan.
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))
        lifecycle.pauseForLifecycle()
        lifecycle.resumeFromLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))

        // 5. PhotosPicker pause & return (Agy 3): scanGeneration rescan, pause while picker open, resume.
        lifecycle.update(isScanning: true, torchOn: false, scanGeneration: 1)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: false))
        lifecycle.update(isScanning: false, torchOn: false, scanGeneration: 1)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))
        lifecycle.update(isScanning: true, torchOn: false, scanGeneration: 1)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: false))

        // 6. Teardown permanently stops everything and discards queued UI callbacks.
        rec.clearTrace()
        lifecycle.handleFrame(
            payloads: [validLink1],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in
                rec.enqueueStop {
                    rec.log("stop")
                    afterStop()
                }
            },
            deliverOnMain: { work in
                rec.enqueueMain(work)
            },
            onEvent: { _ in
                rec.log("ui")
                return true
            }
        )
        rec.pumpStopQueue()
        lifecycle.beginTeardown()
        rec.pumpMainQueue()
        XCTAssertEqual(rec.trace, ["stop"])
        XCTAssertTrue(lifecycle.isTornDown)
        lifecycle.update(isScanning: true, torchOn: true, scanGeneration: 2)
        lifecycle.resumeFromLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))
    }

    @MainActor
    func testCameraLifecycleDoesNotCommitCompletionWhenUiRejectsDeliveryAndResumesCleanly() async {
        final class QueueHarness: @unchecked Sendable {
            private let lock = NSLock()
            private var stops: [@Sendable () -> Void] = []
            private var mains: [@MainActor @Sendable () -> Void] = []

            func enqueueStop(_ work: @escaping @Sendable () -> Void) { lock.withLock { stops.append(work) } }
            func enqueueMain(_ work: @escaping @MainActor @Sendable () -> Void) { lock.withLock { mains.append(work) } }
            func pumpStops() {
                let copy = lock.withLock { let c = stops; stops.removeAll(); return c }
                for w in copy { w() }
            }
            @MainActor func pumpMains() {
                let copy = lock.withLock { let c = mains; mains.removeAll(); return c }
                for w in copy { w() }
            }
        }

        let clock = ManualClock(300)
        let lifecycle = QrCameraLifecycleCore(gate: QrCameraScanGate(clock: { clock.now }))
        let harness = QueueHarness()

        // 1. Codex 3 / Agy 2 / Claude 2 trace:
        //    accept frame -> stop capture -> user taps Choose Photo -> queued MainActor delivery runs
        //    BEFORE `updateUIView` and UI rejects (`return false`) -> picker closes -> capture MUST resume
        //    even with the same `scanGeneration: 0`!
        lifecycle.update(isScanning: true, torchOn: true, scanGeneration: 0)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: true))

        var received: [QrCameraScanEvent] = []
        lifecycle.handleFrame(
            payloads: [validLink1],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in harness.enqueueStop(afterStop) },
            deliverOnMain: { work in harness.enqueueMain(work) },
            onEvent: { event in
                received.append(event)
                return false // Rejected by UI guard (e.g. `showingPhotoPicker == true`)
            }
        )
        harness.pumpStops()
        harness.pumpMains()
        XCTAssertEqual(received.count, 1)

        // SwiftUI pauses for PhotosPicker, then user cancels PhotosPicker with unchanged `scanGeneration: 0`.
        lifecycle.update(isScanning: false, torchOn: false, scanGeneration: 0)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: false, wantTorch: false))
        lifecycle.update(isScanning: true, torchOn: false, scanGeneration: 0)
        XCTAssertEqual(
            lifecycle.currentSessionDirective(),
            .init(shouldRun: true, wantTorch: false),
            "rejected delivery must not leave the camera permanently completed"
        )

        // 2. Multi-QR rejection on `scenePhase == .inactive` race recovers on foreground return.
        lifecycle.handleFrame(
            payloads: [validLink1, validLink2],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in harness.enqueueStop(afterStop) },
            deliverOnMain: { work in harness.enqueueMain(work) },
            onEvent: { _ in false }
        )
        harness.pumpStops()
        harness.pumpMains()
        lifecycle.pauseForLifecycle()
        lifecycle.resumeFromLifecycle()
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: false))

        // 3. Subsequent frame ACCEPTED by UI (`return true`) commits completion even if UI synchronously
        //    pauses scanning during its callback, and stays stopped until explicit rescan.
        var acceptedName: String?
        lifecycle.handleFrame(
            payloads: [validLink2],
            clockForParser: fixedClock,
            scheduleStopAndThen: { afterStop in harness.enqueueStop(afterStop) },
            deliverOnMain: { work in harness.enqueueMain(work) },
            onEvent: { event in
                if case .foundSingle(let parsed) = event {
                    acceptedName = parsed.preview.nameHint
                }
                lifecycle.update(isScanning: false, torchOn: false, scanGeneration: 0)
                return true
            }
        )
        harness.pumpStops()
        harness.pumpMains()
        XCTAssertEqual(acceptedName, "Home Hermes")
        lifecycle.update(isScanning: true, torchOn: false, scanGeneration: 0)
        XCTAssertEqual(
            lifecycle.currentSessionDirective(),
            .init(shouldRun: false, wantTorch: false),
            "accepted delivery must commit completion permanently until explicit scanGeneration rescan"
        )
        lifecycle.update(isScanning: true, torchOn: false, scanGeneration: 1)
        XCTAssertEqual(lifecycle.currentSessionDirective(), .init(shouldRun: true, wantTorch: false))
    }

    func testQrImageDecodeBoundsEnforcesSizePixelPerAxisSubsampleAndFileLimits() throws {
        XCTAssertEqual(QrImageDecodeBounds.validateCompressedSize(0), .unreadable)
        XCTAssertEqual(QrImageDecodeBounds.validateCompressedSize(-1), .unreadable)
        XCTAssertNil(QrImageDecodeBounds.validateCompressedSize(1024))
        XCTAssertNil(QrImageDecodeBounds.validateCompressedSize(QrImageDecodeBounds.maxCompressedBytes))
        XCTAssertEqual(QrImageDecodeBounds.validateCompressedSize(QrImageDecodeBounds.maxCompressedBytes + 1), .tooLargeBytes)

        // Total pixel limit (50 MP, allowing 48 MP iPhone Pro 8064x6048 photos) + per-axis cap (16,384 px) (Claude 4 / Claude 5 / Agy 8).
        XCTAssertEqual(QrImageDecodeBounds.maxSourcePixels, 50_000_000)
        XCTAssertEqual(QrImageDecodeBounds.validateSourceDimensions(width: 0, height: 100), .unreadable)
        XCTAssertEqual(QrImageDecodeBounds.validateSourceDimensions(width: 100, height: -5), .unreadable)
        XCTAssertNil(QrImageDecodeBounds.validateSourceDimensions(width: 8064, height: 6048), "48 MP iPhone photo must be accepted")
        XCTAssertNil(QrImageDecodeBounds.validateSourceDimensions(width: 10_000, height: 5_000))
        XCTAssertEqual(QrImageDecodeBounds.validateSourceDimensions(width: 10_001, height: 5_000), .tooManyPixels)
        XCTAssertEqual(QrImageDecodeBounds.validateSourceDimensions(width: 8000, height: 8000), .tooManyPixels)
        XCTAssertNil(QrImageDecodeBounds.validateSourceDimensions(width: QrImageDecodeBounds.maxSourceDimension, height: 1))
        XCTAssertEqual(
            QrImageDecodeBounds.validateSourceDimensions(width: QrImageDecodeBounds.maxSourceDimension + 1, height: 1),
            .tooManyPixels
        )
        XCTAssertEqual(
            QrImageDecodeBounds.validateSourceDimensions(width: 1, height: QrImageDecodeBounds.maxSourceDimension + 1),
            .tooManyPixels
        )
        XCTAssertEqual(QrImageDecodeBounds.validateSourceDimensions(width: 50_000_000, height: 1), .tooManyPixels)
        XCTAssertEqual(QrImageDecodeBounds.validateSourceDimensions(width: Int.max, height: 2), .tooManyPixels)

        // Safe subsample factors for large JPEG/HEIF sources (including 48 MP 8064x6048 -> 2x) (Claude 4 / Claude 5).
        XCTAssertNil(QrImageDecodeBounds.subsampleFactor(width: 2560, height: 1440))
        XCTAssertNil(QrImageDecodeBounds.subsampleFactor(width: 5119, height: 2000))
        XCTAssertEqual(QrImageDecodeBounds.subsampleFactor(width: 5120, height: 2000), 2)
        XCTAssertEqual(QrImageDecodeBounds.subsampleFactor(width: 8064, height: 6048), 2)
        XCTAssertEqual(QrImageDecodeBounds.subsampleFactor(width: 10240, height: 2000), 4)
        XCTAssertEqual(QrImageDecodeBounds.subsampleFactor(width: 20480, height: 1000), 8)

        // Bounded file loader checks file size via URLResourceValues BEFORE opening or reading bytes
        // directly (no redundant temp-file disk copy) (Codex 1 / Codex 3 / Claude 7 / Agy 2).
        let dir = try makeTempDir("bounded-file-loader")
        let emptyFile = dir.appendingPathComponent("empty.bin")
        try Data().write(to: emptyFile)
        XCTAssertEqual(QrImageDecodeBounds.validateImageFile(at: emptyFile), .failure(.unreadable))
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: emptyFile), .failure(.unreadable))
        XCTAssertEqual(QrImageDecodeBounds.validateImageFile(at: dir), .failure(.unreadable))
        XCTAssertEqual(QrImageDecodeBounds.validateImageFile(at: dir.appendingPathComponent("missing.png")), .failure(.unreadable))

        let smallData = Data("valid-image-bytes".utf8)
        let smallFile = dir.appendingPathComponent("small.png")
        try smallData.write(to: smallFile)
        XCTAssertEqual(QrImageDecodeBounds.validateImageFile(at: smallFile), .success(smallData.count))
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: smallFile, chunkSize: 4), .success(smallData))

        // Symlink to a valid regular file resolves and reads within bounds; symlinks to directories
        // or missing targets are rejected cleanly.
        let linkToSmall = dir.appendingPathComponent("link-small.png")
        try FileManager.default.createSymbolicLink(at: linkToSmall, withDestinationURL: smallFile)
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: linkToSmall, chunkSize: 4), .success(smallData))

        let linkToDir = dir.appendingPathComponent("link-dir")
        try FileManager.default.createSymbolicLink(at: linkToDir, withDestinationURL: dir)
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: linkToDir), .failure(.unreadable))

        let brokenLink = dir.appendingPathComponent("broken-link.png")
        try FileManager.default.createSymbolicLink(at: brokenLink, withDestinationURL: dir.appendingPathComponent("nope.png"))
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: brokenLink), .failure(.unreadable))

        // Sparse oversized file (> 16 MiB) and symlink to it are rejected instantly via URLResourceValues
        // without allocating 16+ MiB.
        let hugeFile = dir.appendingPathComponent("huge.png")
        XCTAssertTrue(FileManager.default.createFile(atPath: hugeFile.path, contents: nil))
        let handle = try FileHandle(forWritingTo: hugeFile)
        try handle.truncate(atOffset: UInt64(QrImageDecodeBounds.maxCompressedBytes) + 1)
        try handle.close()
        let linkToHuge = dir.appendingPathComponent("link-huge.png")
        try FileManager.default.createSymbolicLink(at: linkToHuge, withDestinationURL: hugeFile)
        XCTAssertEqual(QrImageDecodeBounds.validateImageFile(at: hugeFile), .failure(.tooLargeBytes))
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: hugeFile), .failure(.tooLargeBytes))
        XCTAssertEqual(QrImageDecodeBounds.readBoundedBytes(from: linkToHuge), .failure(.tooLargeBytes))

        // Unsupported photo type has a clear user-facing rejection message (no unbounded DataRepresentation fallback).
        XCTAssertFalse(QrImageDecodeBounds.message(for: .unsupportedType).isEmpty)
        XCTAssertTrue(QrImageDecodeBounds.message(for: .unsupportedType).lowercased().contains("not supported"))
    }

    func testEvaluateWithInvertedFallbackHandlesUnrelatedNormalQrAndPreservesSpecificErrors() {
        // 1. Valid normal pass -> skips inverted pass completely.
        var invertedCalls = 0
        let normalOk = QrImageDecodeBounds.evaluateWithInvertedFallback(
            normalPayloads: [validLink1],
            now: fixedClock
        ) {
            invertedCalls += 1
            return []
        }
        guard case .single(let one) = normalOk else {
            return XCTFail("Expected .single, got \(normalOk)")
        }
        XCTAssertEqual(one.preview.inviteId, "590d1cc7d032b3319a766dd6c10383b7")
        XCTAssertEqual(invertedCalls, 0)

        // 2. Empty normal pass -> runs inverted pass and succeeds.
        let fromEmpty = QrImageDecodeBounds.evaluateWithInvertedFallback(
            normalPayloads: [],
            now: fixedClock
        ) {
            invertedCalls += 1
            return [validLink2]
        }
        guard case .single(let two) = fromEmpty else {
            return XCTFail("Expected .single from inverted pass, got \(fromEmpty)")
        }
        XCTAssertEqual(two.preview.nameHint, "Home Hermes")
        XCTAssertEqual(invertedCalls, 1)

        // 3. Agy 8: Unrelated non-Hermes QR in normal pass MUST still run the inverted pass so an
        //    inverted Hermes QR in the same image is still decoded.
        let mixedInverted = QrImageDecodeBounds.evaluateWithInvertedFallback(
            normalPayloads: ["https://unrelated.example/wifi"],
            now: fixedClock
        ) {
            invertedCalls += 1
            return [validLink1]
        }
        guard case .single(let recovered) = mixedInverted else {
            return XCTFail("Expected inverted Hermes QR to be found despite unrelated normal QR, got \(mixedInverted)")
        }
        XCTAssertEqual(recovered.preview.inviteId, "590d1cc7d032b3319a766dd6c10383b7")
        XCTAssertEqual(invertedCalls, 2)

        // 4. Specific invalid Hermes error in normal pass + empty inverted pass -> keeps specific error.
        let specificErr = QrImageDecodeBounds.evaluateWithInvertedFallback(
            normalPayloads: ["hermes-p2p://v99?code=\(validCode1)"],
            now: fixedClock
        ) {
            invertedCalls += 1
            return []
        }
        guard case .failed(let msg) = specificErr else {
            return XCTFail("Expected .failed, got \(specificErr)")
        }
        XCTAssertTrue(msg.lowercased().contains("update angelos"), msg)
        XCTAssertEqual(invertedCalls, 3)
    }

    // MARK: - Zero Secret Leakage Across Descriptions, Dump, Modal IDs, and Model State

    @MainActor
    func testNoSecretLeakageInDescriptionsDumpModalIdsOrState() async throws {
        let (model, _, _, _) = try makeModel(name: "no-leak")
        defer { model.shutdown() }
        model.windowActivated("win-sec")

        let payloadBody = invitePayloadBody(validCode2)
        let url = try XCTUnwrap(URL(string: validLink2))
        guard case .enqueued(let token) = model.handleIncomingPairingURL(url, inWindow: "win-sec", now: fixedClock) else {
            return XCTFail("Expected .enqueued")
        }

        let modal = try XCTUnwrap(model.activeModal(window: "win-sec"))
        let target = GatewayEditorTarget.newFromLink(token)
        let pendingEntry = try XCTUnwrap(model.p2pTasks.pendingLinks[token])
        let check = P2pInviteCheck(parsed: pendingEntry.parsed)
        let batch = P2pQrBatchEvaluator.evaluate(payloads: [validLink2], source: .cameraScan, now: fixedClock)
        let outcome = QrImageDecodeOutcome(batch: batch)
        let gate = QrCameraScanGate()
        gate.setActive(true)
        let delivery = try XCTUnwrap(gate.processFrame(payloads: [validLink2], at: 10, clockForParser: fixedClock))

        func assertRedacted(_ label: String, _ value: Any, requireRedactedMarker: Bool = false) {
            let desc = String(describing: value)
            let refl = String(reflecting: value)
            var dumped = ""
            dump(value, to: &dumped)
            for (kind, text) in [("describing", desc), ("reflecting", refl), ("dump", dumped)] {
                XCTAssertFalse(text.contains(validCode2), "\(label) (\(kind)) leaked full invite code")
                XCTAssertFalse(text.contains(payloadBody), "\(label) (\(kind)) leaked invite payload body")
            }
            if requireRedactedMarker {
                XCTAssertTrue(desc.contains("<redacted>"), "\(label) missing <redacted> marker: \(desc)")
            }
        }

        XCTAssertFalse(target.id.contains(validCode2))
        XCTAssertFalse(target.id.contains(payloadBody))
        XCTAssertFalse(modal.id.contains(validCode2))
        XCTAssertFalse(modal.id.contains(payloadBody))

        assertRedacted("GatewayEditorTarget", target)
        assertRedacted("AppModal", modal)
        assertRedacted("windowModals", model.windowModals)
        assertRedacted("P2pParsedPairing", pendingEntry.parsed, requireRedactedMarker: true)
        assertRedacted("PendingP2pLinkEntry", pendingEntry, requireRedactedMarker: true)
        assertRedacted("P2pInviteCheck", check, requireRedactedMarker: true)
        assertRedacted("P2pQrBatchResult", batch, requireRedactedMarker: true)
        assertRedacted("QrImageDecodeOutcome", outcome, requireRedactedMarker: true)
        assertRedacted("QrCameraScanDelivery", delivery, requireRedactedMarker: true)
        assertRedacted("QrCameraScanEvent", delivery.event, requireRedactedMarker: true)
    }

    // MARK: - CLI-Generated QR Fixtures (Links on All Platforms, Vision Normal + Inverted PNG Decode on iOS)

    private static let qrFixtures: [(name: String, pngSha256: String, linkSha256: String)] = [
        ("minimal",
         "560f5cb8fa203fa7ad6b058981ad143971e1fd3556fe2e82dc18ed1efdbcf11c",
         "2e341798dd948b8d1d4f5172b41e4a3686a35be500a4bb7069c7fe8f75123899"),
        ("unicode-name",
         "ab13c0f8f6cf39479bc73a2b2c4c683d81961675e5842c8e3205b02dc89b5c38",
         "e117f4a48c53b24137e56b9336d7d3ce166793d674ab718a59abc5ee79278156"),
        ("bootstrap",
         "4afdeb65ed2791a7a955ba6068c307c0cb6e0d745d9facf2350a649f311872fb",
         "986589e46a0a03fc27d6bab2e639ee0550387d234b2f84dc2a6f2eb4257db8ff"),
        ("version-15",
         "9449f71e16cc284b7454cb9a7a6b203fa2e14972520fc023ac58eb7b9fbc4fad",
         "a8c136134bc082bbc8c97e04590d0ea813c5b4dfb05097e1400b8e0dd03b32b9"),
    ]

    private struct FixtureResolutionError: Error, CustomStringConvertible {
        let description: String
    }

    private static func isQrFixturesDirectory(_ url: URL) -> Bool {
        let probe = url.appendingPathComponent("minimal.link.txt").path
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: probe, isDirectory: &isDir) && !isDir.boolValue
    }

    /// Strict explicit-env resolution matching `P2pPairingInputTests` (Claude 8):
    /// 1. `HERMES_QR_FIXTURES` (strict: must point directly to a QR fixtures directory)
    /// 2. `HERMES_FIXTURES_DIR` (strict: `<dir>/qr` must exist)
    /// 3. `HERMES_NATIVE_REPO` (strict: `<repo>/core/tests/fixtures/qr` must exist)
    /// 4. Fallback candidates (derived from `#filePath`, then cwd/legacy `OLDPWD`).
    private static func resolveQrFixturesDirectory(
        environment: [String: String],
        fallbackCandidates: [URL],
        isValidDirectory: (URL) -> Bool = isQrFixturesDirectory
    ) throws -> URL {
        if let rawExplicit = environment["HERMES_QR_FIXTURES"] {
            let trimmed = rawExplicit.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                throw FixtureResolutionError(
                    description: "HERMES_QR_FIXTURES is set but empty/whitespace-only"
                )
            }
            let url = URL(fileURLWithPath: trimmed)
            guard isValidDirectory(url) else {
                throw FixtureResolutionError(
                    description: "HERMES_QR_FIXTURES is set (\(trimmed)) but does not contain minimal.link.txt"
                )
            }
            return url
        }

        if let rawFixtures = environment["HERMES_FIXTURES_DIR"] {
            let trimmed = rawFixtures.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                throw FixtureResolutionError(
                    description: "HERMES_FIXTURES_DIR is set but empty/whitespace-only"
                )
            }
            let url = URL(fileURLWithPath: trimmed).appendingPathComponent("qr")
            guard isValidDirectory(url) else {
                throw FixtureResolutionError(
                    description: "HERMES_FIXTURES_DIR is set (\(trimmed)) but \(url.path) does not contain minimal.link.txt"
                )
            }
            return url
        }

        if let rawRepo = environment["HERMES_NATIVE_REPO"] {
            let trimmed = rawRepo.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                throw FixtureResolutionError(
                    description: "HERMES_NATIVE_REPO is set but empty/whitespace-only"
                )
            }
            let url = URL(fileURLWithPath: trimmed).appendingPathComponent("core/tests/fixtures/qr")
            guard isValidDirectory(url) else {
                throw FixtureResolutionError(
                    description: "HERMES_NATIVE_REPO is set (\(trimmed)) but \(url.path) does not contain minimal.link.txt"
                )
            }
            return url
        }

        for dir in fallbackCandidates where isValidDirectory(dir) {
            return dir
        }

        let searched = fallbackCandidates.map(\.path).joined(separator: ", ")
        throw FixtureResolutionError(
            description: "Could not locate core/tests/fixtures/qr; set HERMES_QR_FIXTURES, HERMES_FIXTURES_DIR, or HERMES_NATIVE_REPO (searched: \(searched))"
        )
    }

    private static func defaultQrFallbackCandidates(
        sourceFilePath: String = #filePath,
        cwdPath: String = FileManager.default.currentDirectoryPath,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> [URL] {
        var candidates: [URL] = []
        let thisFile = URL(fileURLWithPath: sourceFilePath)
        // Linux harness (`scripts/test-swift-linux.sh`): `<harness>/Tests/AngelosTests/<file>.swift` -> `<harness>/Fixtures/qr`
        let harnessRoot = thisFile
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        candidates.append(harnessRoot.appendingPathComponent("Fixtures/qr"))

        // Direct repo / Xcode checkout: `<repo>/apps/ios/AngelosTests/<file>.swift` -> `<repo>/core/tests/fixtures/qr`
        let repoRoot = harnessRoot.deletingLastPathComponent()
        candidates.append(repoRoot.appendingPathComponent("core/tests/fixtures/qr"))

        let cwd = URL(fileURLWithPath: cwdPath)
        candidates.append(cwd.appendingPathComponent("Fixtures/qr"))
        candidates.append(cwd.appendingPathComponent("core/tests/fixtures/qr"))

        // Legacy fallback for external nodocker wrappers that don't copy `Fixtures/` or set `HERMES_NATIVE_REPO`.
        if let oldPwd = environment["OLDPWD"], !oldPwd.isEmpty {
            candidates.append(URL(fileURLWithPath: oldPwd).appendingPathComponent("core/tests/fixtures/qr"))
        }
        return candidates
    }

    private static func sha256Bytes(_ data: Data) -> [UInt8] {
        let k: [UInt32] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
            0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
            0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
            0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ]
        @inline(__always) func rotr(_ x: UInt32, _ n: UInt32) -> UInt32 { (x >> n) | (x << (32 - n)) }
        var msg = [UInt8](data)
        let bitLen = UInt64(msg.count) &* 8
        msg.append(0x80)
        while (msg.count % 64) != 56 { msg.append(0) }
        for shift in stride(from: 56, through: 0, by: -8) { msg.append(UInt8((bitLen >> UInt64(shift)) & 0xff)) }
        var h0: UInt32 = 0x6a09e667, h1: UInt32 = 0xbb67ae85, h2: UInt32 = 0x3c6ef372, h3: UInt32 = 0xa54ff53a
        var h4: UInt32 = 0x510e527f, h5: UInt32 = 0x9b05688c, h6: UInt32 = 0x1f83d9ab, h7: UInt32 = 0x5be0cd19
        var w = [UInt32](repeating: 0, count: 64)
        for chunkStart in stride(from: 0, to: msg.count, by: 64) {
            for i in 0..<16 {
                let j = chunkStart + i * 4
                w[i] = (UInt32(msg[j]) << 24) | (UInt32(msg[j + 1]) << 16) | (UInt32(msg[j + 2]) << 8) | UInt32(msg[j + 3])
            }
            for i in 16..<64 {
                let s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3)
                let s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10)
                w[i] = w[i - 16] &+ s0 &+ w[i - 7] &+ s1
            }
            var a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7
            for i in 0..<64 {
                let s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)
                let ch = (e & f) ^ ((~e) & g)
                let t1 = h &+ s1 &+ ch &+ k[i] &+ w[i]
                let s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)
                let maj = (a & b) ^ (a & c) ^ (b & c)
                let t2 = s0 &+ maj
                h = g; g = f; f = e; e = d &+ t1; d = c; c = b; b = a; a = t1 &+ t2
            }
            h0 = h0 &+ a; h1 = h1 &+ b; h2 = h2 &+ c; h3 = h3 &+ d
            h4 = h4 &+ e; h5 = h5 &+ f; h6 = h6 &+ g; h7 = h7 &+ h
        }
        var out: [UInt8] = []
        out.reserveCapacity(32)
        for word in [h0, h1, h2, h3, h4, h5, h6, h7] {
            out.append(UInt8((word >> 24) & 0xff))
            out.append(UInt8((word >> 16) & 0xff))
            out.append(UInt8((word >> 8) & 0xff))
            out.append(UInt8(word & 0xff))
        }
        return out
    }

    private static func sha256Hex(_ data: Data) -> String {
        sha256Bytes(data).map { String(format: "%02x", $0) }.joined()
    }

    func testResolveQrFixturesDirectoryEnforcesStrictEnvAndFilePathIndependence() throws {
        let scratch = try makeTempDir("qr-fixture-lookup")
        let explicitQr = scratch.appendingPathComponent("explicit-qr", isDirectory: true)
        let fixturesDir = scratch.appendingPathComponent("fixtures-root", isDirectory: true)
        let fixturesQr = fixturesDir.appendingPathComponent("qr", isDirectory: true)
        let repoDir = scratch.appendingPathComponent("repo", isDirectory: true)
        let repoQr = repoDir.appendingPathComponent("core/tests/fixtures/qr", isDirectory: true)
        let harnessDir = scratch.appendingPathComponent("harness", isDirectory: true)
        let harnessQr = harnessDir.appendingPathComponent("Fixtures/qr", isDirectory: true)

        for dir in [explicitQr, fixturesQr, repoQr, harnessQr] {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            try Data("link\n".utf8).write(to: dir.appendingPathComponent("minimal.link.txt"))
        }

        // Strict explicit env vars win in priority order and fail without fallback when invalid.
        XCTAssertEqual(
            try Self.resolveQrFixturesDirectory(
                environment: [
                    "HERMES_QR_FIXTURES": explicitQr.path,
                    "HERMES_FIXTURES_DIR": fixturesDir.path,
                    "HERMES_NATIVE_REPO": repoDir.path,
                ],
                fallbackCandidates: [harnessQr]
            ).path,
            explicitQr.path
        )
        XCTAssertEqual(
            try Self.resolveQrFixturesDirectory(
                environment: [
                    "HERMES_FIXTURES_DIR": fixturesDir.path,
                    "HERMES_NATIVE_REPO": repoDir.path,
                ],
                fallbackCandidates: [harnessQr]
            ).path,
            fixturesQr.path
        )
        XCTAssertEqual(
            try Self.resolveQrFixturesDirectory(
                environment: ["HERMES_NATIVE_REPO": repoDir.path],
                fallbackCandidates: [harnessQr]
            ).path,
            repoQr.path
        )
        for key in ["HERMES_QR_FIXTURES", "HERMES_FIXTURES_DIR", "HERMES_NATIVE_REPO"] {
            for bad in ["", "   ", scratch.appendingPathComponent("missing").path] {
                XCTAssertThrowsError(
                    try Self.resolveQrFixturesDirectory(
                        environment: [key: bad],
                        fallbackCandidates: [harnessQr]
                    ),
                    "Expected strict error for \(key)=\(bad.debugDescription)"
                )
            }
        }

        // `#filePath` resolves both harness `Fixtures/qr` and repo `core/tests/fixtures/qr`
        // regardless of cwd or OLDPWD being `/tmp` (Claude 8).
        let harnessSource = harnessDir.appendingPathComponent("Tests/AngelosTests/P2pQrPairingTests.swift").path
        let harnessFallback = Self.defaultQrFallbackCandidates(
            sourceFilePath: harnessSource,
            cwdPath: "/tmp",
            environment: ["OLDPWD": "/tmp"]
        )
        XCTAssertEqual(
            try Self.resolveQrFixturesDirectory(environment: [:], fallbackCandidates: harnessFallback).path,
            harnessQr.path
        )

        let xcodeSource = repoDir.appendingPathComponent("apps/ios/AngelosTests/P2pQrPairingTests.swift").path
        let xcodeFallback = Self.defaultQrFallbackCandidates(
            sourceFilePath: xcodeSource,
            cwdPath: "/tmp",
            environment: ["OLDPWD": "/tmp"]
        )
        XCTAssertEqual(
            try Self.resolveQrFixturesDirectory(environment: [:], fallbackCandidates: xcodeFallback).path,
            repoQr.path
        )
    }

    @MainActor
    func testCliQrFixtureLinksThroughDeepLinkAndSharedConfirmationPath() async throws {
        let env = ProcessInfo.processInfo.environment
        let dir = try Self.resolveQrFixturesDirectory(
            environment: env,
            fallbackCandidates: Self.defaultQrFallbackCandidates(environment: env)
        )
        let (model, _, _, _) = try makeModel(name: "cli-qr-links")
        defer { model.shutdown() }
        model.windowActivated("win-fx")

        for fixture in Self.qrFixtures {
            let linkData = try Data(contentsOf: dir.appendingPathComponent("\(fixture.name).link.txt"))
            XCTAssertEqual(Self.sha256Hex(linkData), fixture.linkSha256, "\(fixture.name).link.txt sha256 drifted")
            let link = try XCTUnwrap(String(data: linkData, encoding: .utf8))
                .trimmingCharacters(in: .whitespacesAndNewlines)

            let expected = try parseP2pPairLinkAt(link: link, nowUnixSecs: fixedClockSecs)
            let url = try XCTUnwrap(URL(string: link))
            guard case .enqueued(let token) = model.handleIncomingPairingURL(url, inWindow: "win-fx", now: fixedClock) else {
                return XCTFail("\(fixture.name): expected .enqueued")
            }
            let consumed = try XCTUnwrap(model.consumePendingP2pLink(token))
            XCTAssertEqual(consumed.preview, expected.preview, "\(fixture.name): preview mismatch")
            XCTAssertEqual(P2pInviteCheck(link, now: fixedClock).preview, expected.preview, "\(fixture.name): paste check mismatch")
            model.dismissActiveModal(window: "win-fx")
        }
    }

    #if canImport(UIKit) && canImport(Vision)
    func testCliQrFixturePngsDecodeViaVisionNormalAndInvertedToIdenticalLinks() throws {
        let env = ProcessInfo.processInfo.environment
        let dir = try Self.resolveQrFixturesDirectory(
            environment: env,
            fallbackCandidates: Self.defaultQrFallbackCandidates(environment: env)
        )

        for fixture in Self.qrFixtures {
            let pngUrl = dir.appendingPathComponent("\(fixture.name).png")
            let pngData = try Data(contentsOf: pngUrl)
            XCTAssertEqual(Self.sha256Hex(pngData), fixture.pngSha256, "\(fixture.name).png sha256 drifted")
            let linkData = try Data(contentsOf: dir.appendingPathComponent("\(fixture.name).link.txt"))
            let expectedLink = try XCTUnwrap(String(data: linkData, encoding: .utf8))
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let expected = try parseP2pPairLinkAt(link: expectedLink, nowUnixSecs: fixedClockSecs)

            // Normal polarity via both Data and bounded File URL entry points.
            for (label, outcome) in [
                ("data", QrImageDecoderUIKit.decode(imageData: pngData, now: fixedClock)),
                ("fileURL", QrImageDecoderUIKit.decode(imageFileURL: pngUrl, now: fixedClock)),
            ] {
                guard case .single(let decoded) = outcome else {
                    XCTFail("\(fixture.name) (\(label)): expected .single from Vision decode, got \(outcome)")
                    continue
                }
                XCTAssertEqual(decoded.source, .photoImport)
                XCTAssertTrue(decoded.fromLink)
                XCTAssertEqual(decoded.preview, expected.preview, "\(fixture.name) (\(label)): preview mismatch")
                XCTAssertEqual(decoded.secret.reveal(), expected.secret.reveal(), "\(fixture.name) (\(label)): canonical code mismatch")
            }

            // Inverted polarity fixture test (Agy 10): invert the CLI PNG and decode via Vision fallback.
            let source = try XCTUnwrap(CGImageSourceCreateWithData(pngData as CFData, [kCGImageSourceShouldCache: false] as CFDictionary))
            let cg = try XCTUnwrap(CGImageSourceCreateImageAtIndex(source, 0, nil))
            let invertedCg = try XCTUnwrap(QrImageDecoderUIKit.invertedImage(from: cg))
            let invertedData = try XCTUnwrap(UIImage(cgImage: invertedCg).pngData())
            let invertedOutcome = QrImageDecoderUIKit.decode(imageData: invertedData, now: fixedClock)
            guard case .single(let invertedDecoded) = invertedOutcome else {
                XCTFail("\(fixture.name) (inverted): expected .single from inverted Vision decode, got \(invertedOutcome)")
                continue
            }
            XCTAssertEqual(invertedDecoded.preview, expected.preview, "\(fixture.name) (inverted): preview mismatch")
            XCTAssertEqual(invertedDecoded.secret.reveal(), expected.secret.reveal(), "\(fixture.name) (inverted): canonical code mismatch")
        }

        // Oversized and corrupted inputs fail cleanly via both Data and File URL entry points.
        let oversized = Data(repeating: 0, count: QrImageDecodeBounds.maxCompressedBytes + 1)
        XCTAssertEqual(
            QrImageDecoderUIKit.decode(imageData: oversized, now: fixedClock),
            .failed(QrImageDecodeBounds.message(for: .tooLargeBytes))
        )
        XCTAssertEqual(
            QrImageDecoderUIKit.decode(imageData: Data("not a png".utf8), now: fixedClock),
            .failed(QrImageDecodeBounds.message(for: .unreadable))
        )
        let scratch = try makeTempDir("vision-oversized-file")
        let hugeFile = scratch.appendingPathComponent("huge.png")
        XCTAssertTrue(FileManager.default.createFile(atPath: hugeFile.path, contents: nil))
        let handle = try FileHandle(forWritingTo: hugeFile)
        try handle.truncate(atOffset: UInt64(QrImageDecodeBounds.maxCompressedBytes) + 1)
        try handle.close()
        XCTAssertEqual(
            QrImageDecoderUIKit.decode(imageFileURL: hugeFile, now: fixedClock),
            .failed(QrImageDecodeBounds.message(for: .tooLargeBytes))
        )
    }
    #endif
}
