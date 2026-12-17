import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Native P2P on the phone: the invite check, the gateway helpers and error text; pairing and the
/// P2P runtime's sleep and wake around the app's background, against the fake client and against
/// the real Rust core over an in-memory transport; and the Bare Kit transport's state machine
/// (`P2pWorkletTransportCore`), which runs here without Bare Kit; and the check of the worklet file
/// before Bare Kit gets it. Runs on the Linux harness too, but for the one test that needs Bare Kit.
final class P2pTests: XCTestCase {
    private var tempDirs: [URL] = []

    override func tearDown() {
        for dir in tempDirs {
            try? FileManager.default.removeItem(at: dir)
        }
        tempDirs.removeAll()
        super.tearDown()
    }

    private func makeTempDir(_ name: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-p2p-test-\(name)-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDirs.append(dir)
        return dir
    }

    private func defaults() -> UserDefaults {
        UserDefaults(suiteName: UUID().uuidString)!
    }

    @MainActor
    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    /// Minimal binary IPC framing matching `core/src/p2p/framing.rs`:
    /// `[type:u8][stream_id:u32be][len:u32be][payload]`.
    private enum Framing {
        static let control: UInt8 = 0x01
        static let data: UInt8 = 0x02
        static let eof: UInt8 = 0x03

        static func encode(type: UInt8, streamId: UInt32, payload: Data) -> Data {
            var out = Data(capacity: 9 + payload.count)
            out.append(type)
            var sidBE = streamId.bigEndian
            var lenBE = UInt32(payload.count).bigEndian
            withUnsafeBytes(of: &sidBE) { out.append(contentsOf: $0) }
            withUnsafeBytes(of: &lenBE) { out.append(contentsOf: $0) }
            out.append(payload)
            return out
        }

        static func controlJSON(_ json: String) -> Data {
            encode(type: control, streamId: 0, payload: Data(json.utf8))
        }

        struct Frame {
            let type: UInt8
            let streamId: UInt32
            let payload: Data
        }

        final class Decoder {
            private var buf = Data()

            func push(_ chunk: Data) -> [Frame] {
                buf.append(chunk)
                var out: [Frame] = []
                while buf.count >= 9 {
                    let s = buf.startIndex
                    let type = buf[s]
                    let sid = (UInt32(buf[s + 1]) << 24)
                        | (UInt32(buf[s + 2]) << 16)
                        | (UInt32(buf[s + 3]) << 8)
                        | UInt32(buf[s + 4])
                    let len = (UInt32(buf[s + 5]) << 24)
                        | (UInt32(buf[s + 6]) << 16)
                        | (UInt32(buf[s + 7]) << 8)
                        | UInt32(buf[s + 8])
                    let total = 9 + Int(len)
                    if buf.count < total { break }
                    let payload = buf.subdata(in: s + 9 ..< s + total)
                    out.append(Frame(type: type, streamId: sid, payload: payload))
                    buf.removeFirst(total)
                }
                return out
            }
        }
    }

    /// The Keychain as the app uses it (`makeDefault(secretStore:)`): one store for gateway tokens,
    /// SSH keys and P2P device keys.
    private final class InMemorySecretStore: SecretStore, @unchecked Sendable {
        private let lock = NSLock()
        private var secrets: [String: Data] = [:]
        private var _failDelete: String?

        var failDelete: String? {
            get { lock.withLock { _failDelete } }
            set { lock.withLock { _failDelete = newValue } }
        }

        func read(name: String) throws -> Data? { lock.withLock { secrets[name] } }
        func write(name: String, value: Data) throws { lock.withLock { secrets[name] = value } }
        func delete(name: String) throws {
            try lock.withLock {
                if let err = _failDelete {
                    throw SecretStoreError.Failed(message: err)
                }
                _ = secrets.removeValue(forKey: name)
            }
        }

        func value(_ name: String) -> Data? { lock.withLock { secrets[name] } }
        func names(prefix: String) -> [String] { lock.withLock { secrets.keys.filter { $0.hasPrefix(prefix) }.sorted() } }
    }

    /// In-memory `P2pTransport` speaking our binary IPC framing directly to real Rust `HermesClient`.
    private final class FakeP2pTransport: P2pTransport, @unchecked Sendable {
        private let lock = NSLock()
        private var sink: P2pInboundSink?
        private var generation: UInt64 = 0
        private let decoder = Framing.Decoder()
        private let onStreamData: (UInt32, String, @escaping (Data) -> Void) -> Void

        init(onStreamData: @escaping (UInt32, String, @escaping (Data) -> Void) -> Void) {
            self.onStreamData = onStreamData
        }

        func attachSink(sink: P2pInboundSink) {
            lock.withLock { self.sink = sink }
        }

        func ensureStarted() throws -> UInt64 {
            let (gen, s, startedNow): (UInt64, P2pInboundSink?, Bool) = lock.withLock {
                if generation > 0 { return (generation, sink, false) }
                generation += 1
                return (generation, sink, true)
            }
            if startedNow {
                s?.onIpcBytes(generation: gen, data: Framing.controlJSON(#"{"op":"ready","proto":1,"version":1}"#))
            }
            return gen
        }

        func sendIpc(generation: UInt64, data: Data) throws {
            let (frames, s): ([Framing.Frame], P2pInboundSink?) = try lock.withLock {
                guard generation == self.generation else { throw P2pTransportError.StaleGeneration }
                return (decoder.push(data), sink)
            }
            for f in frames {
                if f.type == Framing.control, let json = String(data: f.payload, encoding: .utf8) {
                    if json.contains(#""op":"open""#),
                       let reqId = Self.extractInt(json, key: "req_id"),
                       let sid = Self.extractInt(json, key: "stream_id"),
                       let target = Self.extractHex64(json, key: "target_key") {
                        s?.onIpcBytes(
                            generation: generation,
                            data: Framing.controlJSON(
                                #"{"op":"opened","proto":1,"req_id":\#(reqId),"stream_id":\#(sid),"remote_key":"\#(target)"}"#
                            )
                        )
                    } else if json.contains(#""op":"suspend""#) {
                        let ack = Self.extractInt(json, key: "req_id").map { #"{"op":"suspended","proto":1,"req_id":\#($0)}"# } ?? #"{"op":"suspended","proto":1}"#
                        s?.onIpcBytes(generation: generation, data: Framing.controlJSON(ack))
                    } else if json.contains(#""op":"resume""#) {
                        let ack = Self.extractInt(json, key: "req_id").map { #"{"op":"resumed","proto":1,"req_id":\#($0)}"# } ?? #"{"op":"resumed","proto":1}"#
                        s?.onIpcBytes(generation: generation, data: Framing.controlJSON(ack))
                    }
                } else if f.type == Framing.data, let text = String(data: f.payload, encoding: .utf8) {
                    onStreamData(f.streamId, text) { reply in
                        s?.onIpcBytes(generation: generation, data: reply)
                    }
                }
            }
        }

        func terminate(generation: UInt64) {
            lock.withLock {
                if self.generation == generation {
                    self.generation = 0
                }
            }
        }
        func suspend() {}
        func resume() {}
        func shutdown() { lock.withLock { generation = 0 } }

        static func extractInt(_ json: String, key: String) -> Int? {
            guard let range = json.range(of: #""\#(key)":\s*(\d+)"#, options: .regularExpression) else { return nil }
            let sub = json[range]
            guard let colon = sub.lastIndex(of: ":") else { return nil }
            return Int(sub[sub.index(after: colon)...].trimmingCharacters(in: .whitespaces))
        }

        static func extractHex64(_ json: String, key: String) -> String? {
            guard let range = json.range(of: #""\#(key)":"([0-9a-f]{64})""#, options: .regularExpression) else { return nil }
            let sub = String(json[range])
            let parts = sub.split(separator: "\"")
            return parts.count >= 3 ? String(parts[2]) : nil
        }
    }

    /// A transport that records the core's suspend and resume of the worklet, and can hold back
    /// the worklet's `suspended` acknowledgement (a slow suspend).
    private final class LifecycleRaceTransport: P2pTransport, @unchecked Sendable {
        private let lock = NSLock()
        private var sink: P2pInboundSink?
        private var generation: UInt64 = 0
        private let decoder = Framing.Decoder()
        private var _delaySuspendAck = false
        private var _isSuspended = false
        private var _resumeCalls = 0
        private var _ipcResumeCount = 0
        private var _suspendIpcCount = 0

        var delaySuspendAck: Bool {
            get { lock.withLock { _delaySuspendAck } }
            set { lock.withLock { _delaySuspendAck = newValue } }
        }
        var isSuspended: Bool { lock.withLock { _isSuspended } }
        var resumeCalls: Int { lock.withLock { _resumeCalls } }
        var ipcResumeCount: Int { lock.withLock { _ipcResumeCount } }
        var suspendIpcCount: Int { lock.withLock { _suspendIpcCount } }

        func attachSink(sink: P2pInboundSink) { lock.withLock { self.sink = sink } }

        func ensureStarted() throws -> UInt64 {
            let (gen, s, started): (UInt64, P2pInboundSink?, Bool) = lock.withLock {
                if generation > 0 { return (generation, sink, false) }
                generation += 1
                return (generation, sink, true)
            }
            if started {
                s?.onIpcBytes(generation: gen, data: Framing.controlJSON(#"{"op":"ready","proto":1}"#))
            }
            return gen
        }

        func sendIpc(generation: UInt64, data: Data) throws {
            let (frames, s, delayed): ([Framing.Frame], P2pInboundSink?, Bool) = try lock.withLock {
                guard generation == self.generation else { throw P2pTransportError.StaleGeneration }
                return (decoder.push(data), sink, _delaySuspendAck)
            }
            for f in frames {
                if f.type == Framing.control, let json = String(data: f.payload, encoding: .utf8) {
                    let reqId = FakeP2pTransport.extractInt(json, key: "req_id")
                    if json.contains(#""op":"open""#), let reqId, let sid = FakeP2pTransport.extractInt(json, key: "stream_id") {
                        s?.onIpcBytes(
                            generation: generation,
                            data: Framing.controlJSON(#"{"op":"opened","proto":1,"req_id":\#(reqId),"stream_id":\#(sid)}"#)
                        )
                    } else if json.contains(#""op":"suspend""#) {
                        lock.withLock { _suspendIpcCount += 1 }
                        if !delayed {
                            let ack = reqId.map { #"{"op":"suspended","proto":1,"req_id":\#($0)}"# } ?? #"{"op":"suspended","proto":1}"#
                            s?.onIpcBytes(generation: generation, data: Framing.controlJSON(ack))
                        }
                    } else if json.contains(#""op":"resume""#) {
                        lock.withLock { _ipcResumeCount += 1 }
                        let ack = reqId.map { #"{"op":"resumed","proto":1,"req_id":\#($0)}"# } ?? #"{"op":"resumed","proto":1}"#
                        s?.onIpcBytes(generation: generation, data: Framing.controlJSON(ack))
                    }
                } else if f.type == Framing.data {
                    s?.onIpcBytes(
                        generation: generation,
                        data: Framing.encode(type: Framing.data, streamId: f.streamId, payload: Data("{\"ok\":true,\"label\":\"SleepTest\"}\n".utf8))
                    )
                    s?.onIpcBytes(generation: generation, data: Framing.encode(type: Framing.eof, streamId: f.streamId, payload: Data()))
                }
            }
        }

        func terminate(generation: UInt64) { lock.withLock { if self.generation == generation { self.generation = 0 } } }
        func suspend() { lock.withLock { _isSuspended = true } }
        func resume() { lock.withLock { _resumeCalls += 1; _isSuspended = false } }
        func shutdown() { lock.withLock { generation = 0 } }
    }

    // Valid Appendix A golden invite vectors from `core/tests/fixtures/p2p-invite-vectors.json`.
    private let validVectorCode =
        "hermes-p2p-v1:eyJ2IjoxLCJzIjoiZDc1YTk4MDE4MmIxMGFiN2Q1NGJmZWQzYzk2NDA3M2EwZWUxNzJmM2RhYTYyMzI1YWYwMjFhNjhmNzA3NTExYSIsInQiOiJBQUVDQXdRRkJnY0lDUW9MREEwT0R4QVJFaE1VRlJZWEdCa2FHeHdkSGg4IiwiZSI6MTg5MzQ1NjAwMH0.C6U3rw"
    private let validVectorCodeWithBootstrap =
        "hermes-p2p-v1:eyJ2IjoxLCJzIjoiM2Q0MDE3YzNlODQzODk1YTkyYjcwYWE3NGQxYjdlYmM5Yzk4MmNjZjJlYzQ5NjhjYzBjZDU1ZjEyYWY0NjYwYyIsInQiOiJvS0dpbzZTbHBxZW9xYXFycksydXI3Q3hzck8wdGJhM3VMbTZ1N3k5dnI4IiwiZSI6MTg5MzU0MjQwMCwibiI6IkhvbWUgSGVybWVzIiwiYiI6WyIxMjcuMC4wLjE6NDk3MzciLCI4OC45OS4zLjg2QG5vZGUxLmh5cGVyZGh0Lm9yZzo0OTczNyJdfQ.x7DO_A"
    private let validVectorCodeWithUnicode =
        "hermes-p2p-v1:eyJ2IjoxLCJzIjoiZmM1MWNkOGU2MjE4YTFhMzhkYTQ3ZWQwMDIzMGYwNTgwODE2ZWQxM2JhMzMwM2FjNWRlYjkxMTU0ODkwODAyNSIsInQiOiJfLTdkekx1cW1ZaDNabFZFTXlJUkFBRWpSV2VKcTgzdkFTTkZaNG1yemU4IiwiZSI6MTg5MzYyODgwMCwibiI6IkNhZsOpIEhlcm1lcyDigJQgcHJvZCJ9.HRJErA"
    private let validVectorId = "590d1cc7d032b3319a766dd6c10383b7"
    private let validServerKey = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"

    private func p2pGateway(_ id: String, name: String, pending: Bool = false) -> GatewayConfig {
        GatewayConfig(
            id: id, name: name, endpoint: "ws://hermes-p2p.invalid/api/ws", authToken: nil, operatorName: "Angelo",
            isActive: true, mode: "p2p", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token", p2pServerKey: validServerKey, p2pDeviceKeyId: "key-\(id)",
            p2pDevicePublicKey: validServerKey, p2pLabel: name, p2pPending: pending
        )
    }

    // Fixed reference clock before the Appendix A golden vector expiries (1–2 Jan 2030) so expiry
    // assertions stay deterministic independent of wall-clock time.
    private let fixedInviteClock = Date(timeIntervalSince1970: 1_800_000_000)

    // MARK: - Invite check, gateway helpers, error text

    @MainActor
    func testInviteCheckGatewayHelpersAndErrorText() async throws {
        let dir = try makeTempDir("helpers")
        let model = HermesAppModel(manager: try MultiGatewayManager(configDir: dir.path), client: FakeGatewayClient(), defaults: defaults())
        defer { model.shutdown() }

        let preview = try model.parseP2pInviteCode("  \(validVectorCode)\n", now: fixedInviteClock)
        XCTAssertEqual(preview.version, 1)
        XCTAssertEqual(preview.inviteId, validVectorId)
        XCTAssertEqual(preview.serverKey, validServerKey)
        XCTAssertFalse(preview.likelyExpired)
        // Deterministic expiry checks directly via core's `parseP2pInviteAt` (60s clock-skew tolerance).
        XCTAssertFalse(try parseP2pInviteAt(code: validVectorCode, nowUnixSecs: preview.expiresAt + 60).likelyExpired)
        XCTAssertTrue(try parseP2pInviteAt(code: validVectorCode, nowUnixSecs: preview.expiresAt + 61).likelyExpired)
        XCTAssertFalse(try model.parseP2pInviteCode(validVectorCode, now: Date(timeIntervalSince1970: TimeInterval(preview.expiresAt + 60))).likelyExpired)
        XCTAssertTrue(try model.parseP2pInviteCode(validVectorCode, now: Date(timeIntervalSince1970: TimeInterval(preview.expiresAt + 61))).likelyExpired)
        XCTAssertTrue(preview.serverFingerprint.contains("…"))
        XCTAssertThrowsError(try model.parseP2pInviteCode("hermes-p2p-v1:bad.checksum"))

        // What the form shows as the code or link is typed or pasted: nothing, a preview, or the core's words.
        XCTAssertEqual(P2pInviteCheck("", now: fixedInviteClock), .empty)
        XCTAssertEqual(P2pInviteCheck(" \n ", now: fixedInviteClock), .empty)
        XCTAssertEqual(P2pInviteCheck(validVectorCode, now: fixedInviteClock).preview, preview)
        XCTAssertEqual(P2pInviteCheck("hermes-p2p://pair?code=\(validVectorCode)", now: fixedInviteClock).preview, preview)
        XCTAssertEqual(P2pInviteCheck("hermes-p2p://pair?code=\(validVectorCode)", now: fixedInviteClock).parsed?.fromLink, true)
        XCTAssertEqual(P2pInviteCheck(validVectorCode, now: fixedInviteClock).parsed?.fromLink, false)
        XCTAssertEqual(P2pInviteCheck("\(validVectorCode)\n", now: fixedInviteClock).preview?.inviteId, validVectorId)
        XCTAssertEqual(
            P2pInviteCheck(validVectorCode, now: Date(timeIntervalSince1970: TimeInterval(preview.expiresAt + 61))).preview?.likelyExpired,
            true
        )
        guard case .invalid(let malformed) = P2pInviteCheck("hermes-p2p-v1:bad.checksum") else {
            return XCTFail("a malformed code must not pass")
        }
        XCTAssertTrue(malformed.lowercased().contains("malformed"), malformed)
        let badChecksumCode = String(validVectorCode.dropLast()) + (validVectorCode.hasSuffix("w") ? "x" : "w")
        guard case .invalid(let checksum) = P2pInviteCheck(badChecksumCode) else {
            return XCTFail("a code with a bad checksum must not pass")
        }
        XCTAssertTrue(checksum.contains("checksum"), checksum)
        XCTAssertFalse(checksum.contains("P2pInviteError"), "the core's words, not a debug dump: \(checksum)")
        XCTAssertFalse(checksum.contains("P2pPairingInputError"), "the core's words, not a debug dump: \(checksum)")
        guard case .invalid(let notHermes) = P2pInviteCheck("https://example.com/api/ws") else {
            return XCTFail("an address is not an invite code or pairing link")
        }
        XCTAssertTrue(notHermes.lowercased().contains("not a hermes"), notHermes)
        XCTAssertFalse(notHermes.contains("example.com"), "errors must never echo untrusted input: \(notHermes)")
        XCTAssertNil(P2pInviteCheck("https://example.com/api/ws").preview)

        var gw = p2pGateway("p2p-1", name: "Studio Mac", pending: true)
        gw.p2pLabel = "MacBookPro"
        XCTAssertTrue(gw.isP2P)
        XCTAssertFalse(gw.isSSH)
        XCTAssertEqual(gw.connectionMode, .p2p)
        XCTAssertEqual(gw.connectionSystemImage, "point.3.connected.trianglepath.dotted")
        XCTAssertEqual(gw.addressSummary, "P2P · \(preview.serverFingerprint)")
        XCTAssertEqual(gw.p2pUnpairCommandHint, "hermes-p2p unpair 'MacBookPro'")
        XCTAssertFalse(gw.p2pUnpairCommandHint!.contains("[--instance"))
        XCTAssertTrue(gw.removalConfirmationMessage.contains("hermes-p2p unpair 'MacBookPro'"))
        XCTAssertTrue(gw.removalConfirmationMessage.contains("--instance NAME"))
        XCTAssertTrue(gw.removalConfirmationMessage.contains("non-default instance"))

        // POSIX single quotes, runnable as pasted (no optional-bracket placeholder), device key when label is unknown.
        var quoted = gw
        quoted.p2pLabel = "Angelo's Mac"
        XCTAssertEqual(quoted.p2pUnpairCommandHint, "hermes-p2p unpair 'Angelo'\\''s Mac'")
        var unknownLabel = gw
        unknownLabel.p2pLabel = nil
        XCTAssertEqual(unknownLabel.p2pUnpairCommandHint, "hermes-p2p unpair '\(validServerKey)'")
        var missingBoth = gw
        missingBoth.p2pLabel = "  "
        missingBoth.p2pDevicePublicKey = nil
        XCTAssertNil(missingBoth.p2pUnpairCommandHint)
        XCTAssertTrue(missingBoth.removalConfirmationMessage.contains("hermes-p2p unpair"))
        XCTAssertTrue(missingBoth.removalConfirmationMessage.contains("--instance NAME"))
        var direct = gw
        direct.mode = "remote"
        XCTAssertNil(direct.p2pUnpairCommandHint)
        XCTAssertEqual(direct.connectionSystemImage, "globe")

        XCTAssertTrue(P2pTransportError.Unavailable(message: "no bundle").hermesMessage.contains("no bundle"))
        XCTAssertTrue(P2pTransportError.Backoff(retryAfterMs: 500).hermesMessage.contains("restarting"))
        XCTAssertTrue(SecretStoreError.Unreadable(message: "locked").hermesMessage.contains("locked"))
        // The core's invite refusals and P2P timeouts are already sentences for people.
        let used = "Invite code has already been used. Generate a new invite on the server. If you didn't use it, run hermes-p2p list on the server and unpair devices you don't recognise."
        XCTAssertEqual(HermesError.Refused(reason: "invite_used", message: used).hermesMessage, used)
        let timedOut = "Timed out connecting to server over P2P — check your network or whether UDP is blocked."
        XCTAssertEqual(HermesError.Timeout(method: timedOut).hermesMessage, timedOut)
        XCTAssertEqual(HermesError.Timeout(method: "SSH handshake").hermesMessage, "The gateway did not answer “SSH handshake” in time.")

        // A pairing confirmed on its first connect keeps the connection; so does a new name.
        var cleared = gw
        cleared.p2pPending = false
        XCTAssertTrue(HermesAppModel.sameConnection(gw, cleared))
        gw.name = "Renamed"
        XCTAssertTrue(HermesAppModel.sameConnection(gw, cleared))
    }

    // MARK: - Lifecycle with the fake client

    @MainActor
    func testProbeSuspendForegroundNetworkAndShutdown() async throws {
        let dir = try makeTempDir("lifecycle")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        fake.p2pProbeLatencyMs = 77
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        await model.start()
        let p2pGw = p2pGateway("p2p-live", name: "HomeBox")
        try manager.addGateway(config: p2pGw)
        try manager.addGateway(config: GatewayConfig(
            id: "direct", name: "Office", endpoint: "ws://127.0.0.1:9/api/ws", authToken: nil, operatorName: "Angelo",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        model.reloadGateways()

        // Test Connection reaches a P2P gateway through the app's runtime.
        let latency = try await model.testGateway(p2pGw)
        XCTAssertEqual(latency, .milliseconds(77))
        XCTAssertTrue(fake.calls.contains("probeP2pGateway p2p-live"))

        // In the background with nothing to keep up, the runtime sleeps, once.
        await model.suspendP2pInBackground()?.value
        XCTAssertEqual(fake.calls("p2pSuspend"), ["p2pSuspend"])
        XCTAssertNil(model.suspendP2pInBackground(), "already asleep")

        // A window coming back dials the direct gateway, but the P2P one waits for the wake.
        model.connectIdleGateways()
        await eventually("the direct gateway dialled") { fake.calls.contains("connect direct") }
        XCTAssertFalse(fake.calls.contains("connect p2p-live"))

        // Asleep with a direct gateway, a network change still checks the sockets.
        await model.enqueueNetworkChange().value
        XCTAssertTrue(fake.calls.contains("networkChanged"))

        // Back in front: the DHT resumes with the liveness checks, then the P2P gateway is dialled.
        await model.enqueueAppForeground().value
        await eventually("the P2P gateway dialled") { fake.calls.contains("connect p2p-live") }
        let calls = fake.calls
        let resumed = try XCTUnwrap(calls.firstIndex(of: "appForegrounded"))
        let dialled = try XCTUnwrap(calls.firstIndex(of: "connect p2p-live"))
        XCTAssertLessThan(resumed, dialled)
        XCTAssertNotNil(model.suspendP2pInBackground(), "awake again, so the next background suspends")

        model.shutdown()
        XCTAssertTrue(fake.calls.contains("shutdownP2p"))
    }

    @MainActor
    func testANetworkChangeWhileAsleepWithOnlyP2pGatewaysChecksNothing() async throws {
        let dir = try makeTempDir("network-asleep")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }
        await model.start()
        try manager.addGateway(config: p2pGateway("p2p-only", name: "HomeBox"))
        model.reloadGateways()

        await model.enqueueNetworkChange().value
        XCTAssertEqual(fake.calls("networkChanged"), ["networkChanged"], "awake, a change is passed on")

        await model.suspendP2pInBackground()?.value
        await model.enqueueNetworkChange().value
        XCTAssertEqual(fake.calls("networkChanged"), ["networkChanged"], "asleep with only P2P gateways: nothing to check")
        XCTAssertEqual(fake.calls("appForegrounded"), [])
    }

    // MARK: - Pairing from the form (fake client)

    @MainActor
    func testStartP2pRedeemFollowsStagesIgnoresLateOnesAndKeepsTheAppUp() async throws {
        let dir = try makeTempDir("redeem-ui")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        // The runtime sleeps in the background even before any P2P gateway exists.
        await model.suspendP2pInBackground()?.value
        XCTAssertTrue(fake.calls.contains("p2pSuspend"))
        await model.enqueueAppForeground().value

        let pairedGw = p2pGateway("ios-ui-gw", name: "PhoneUI")
        var capturedListener: P2pRedeemListener?
        fake.p2pRedeemHandler = { code, name, operatorName, makeActive, listener in
            XCTAssertEqual(code, self.validVectorCode, "sent trimmed")
            XCTAssertEqual(name, "PhoneUI")
            XCTAssertEqual(operatorName, "Angelo", "operator name is trimmed without silent fallback")
            XCTAssertTrue(makeActive)
            capturedListener = listener
            listener.onStage(stage: .connecting)
            // The core saves the gateway it paired.
            try manager.addGateway(config: pairedGw)
            return .paired(gateway: pairedGw)
        }

        // Blank operator name must fail rather than silently defaulting to "Operator" (D9).
        model.startP2pRedeem(inviteCode: validVectorCode, gatewayName: "PhoneUI", operatorName: "   ", makeActive: true)
        await eventually("blank operator rejected") {
            if case .failed = model.p2pRedeemState { return true }
            return false
        }
        XCTAssertEqual(fake.calls("redeemP2pInvite"), [], "blank operator must not dial core")
        model.clearP2pRedeemState()

        model.startP2pRedeem(inviteCode: " \(validVectorCode) ", gatewayName: " PhoneUI ", operatorName: " Angelo ", makeActive: true)
        XCTAssertEqual(model.p2pRedeemState, .inProgress(.creatingIdentity))
        XCTAssertTrue(model.hasBackgroundWork, "a pairing under way keeps the app up in the background")
        await eventually("paired") {
            if case .paired = model.p2pRedeemState { return true }
            return false
        }
        XCTAssertEqual(model.p2pRedeemState, .paired(pairedGw))
        XCTAssertFalse(model.hasBackgroundWork)
        XCTAssertEqual(model.gateway("ios-ui-gw")?.name, "PhoneUI", "the list is read again")
        await eventually("the paired gateway dialled") { fake.calls.contains("connect ios-ui-gw") }

        // A stage reported after the end changes nothing.
        capturedListener?.onStage(stage: .redeeming)
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(model.p2pRedeemState, .paired(pairedGw))

        // The form forgets the outcome; a late stage still changes nothing.
        model.clearP2pRedeemState()
        XCTAssertEqual(model.p2pRedeemState, .idle)
        capturedListener?.onStage(stage: .saving)
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(model.p2pRedeemState, .idle)
    }

    @MainActor
    func testARefusedInviteShowsTheCoresWordsAndPairingAgainWorks() async throws {
        let dir = try makeTempDir("redeem-refused")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        let expired = "Invite code has expired. Generate a new invite on the server."
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            throw HermesError.Refused(reason: "invite_expired", message: expired)
        }
        model.startP2pRedeem(inviteCode: validVectorCode, gatewayName: nil, operatorName: "Angelo", makeActive: false)
        // Only one pairing at a time.
        model.startP2pRedeem(inviteCode: validVectorCode, gatewayName: nil, operatorName: "Angelo", makeActive: false)
        await eventually("failed") {
            if case .failed = model.p2pRedeemState { return true }
            return false
        }
        XCTAssertEqual(model.p2pRedeemState, .failed(expired))
        XCTAssertEqual(fake.calls("redeemP2pInvite"), ["redeemP2pInvite"])
        XCTAssertFalse(fake.calls.contains { $0.hasPrefix("connect ") })

        // A pending outcome (the answer lost) is kept for the form, with the gateway saved.
        let pendingGw = p2pGateway("ios-pending", name: "Pending", pending: true)
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            try manager.addGateway(config: pendingGw)
            return .pending(gateway: pendingGw, message: "Saved as pending.")
        }
        model.startP2pRedeem(inviteCode: validVectorCode, gatewayName: nil, operatorName: "Angelo", makeActive: false)
        await eventually("pending") {
            if case .pending = model.p2pRedeemState { return true }
            return false
        }
        XCTAssertEqual(model.p2pRedeemState, .pending(pendingGw, message: "Saved as pending."))
        XCTAssertEqual(model.gateway("ios-pending")?.p2pPending, true)
        await eventually("the pending gateway dialled") { fake.calls.contains("connect ios-pending") }
    }

    /// Reproduction of codex 2: independent GatewayEditorView sheets in multiple windows must not
    /// share, clear, or dismiss on another editor's P2P redemption completion or lifecycle.
    @MainActor
    func testIndependentGatewayEditorsDoNotShareP2pRedemptionCompletionOrLifecycle() async throws {
        let dir = try makeTempDir("redeem-multi-editor")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        let editorA = UUID()
        let editorB = UUID()
        let pairedGw = p2pGateway("ios-owned-gw", name: "OwnedServer")
        let redeemStarted = AsyncStream<Void>.makeStream()
        let releaseRedeem = AsyncStream<Void>.makeStream()

        fake.p2pRedeemHandler = { _, _, _, _, listener in
            listener.onStage(stage: .connecting)
            redeemStarted.continuation.yield(())
            for await _ in releaseRedeem.stream { break }
            try manager.addGateway(config: pairedGw)
            return .paired(gateway: pairedGw)
        }

        // Editor A starts pairing; editor B (e.g. a Direct/SSH editor in another window) sees `.idle`.
        XCTAssertTrue(model.startP2pRedeem(
            inviteCode: validVectorCode,
            gatewayName: "OwnedServer",
            operatorName: "Angelo",
            makeActive: true,
            owner: editorA
        ))
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorA), .inProgress(.creatingIdentity))
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorB), .idle)
        XCTAssertFalse(model.startP2pRedeem(
            inviteCode: validVectorCode,
            gatewayName: "Second",
            operatorName: "Angelo",
            makeActive: false,
            owner: editorB
        ), "only one pairing runs at a time in the core")

        for await _ in redeemStarted.stream { break }

        // Opening or closing editor B while editor A is pairing changes nothing.
        model.clearP2pRedeemState(forOwner: editorB)
        XCTAssertTrue(model.p2pRedeemState(forOwner: editorA).isPairing)
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorB), .idle)

        // Pairing completes for editor A.
        releaseRedeem.continuation.yield(())
        releaseRedeem.continuation.finish()
        await eventually("paired for editorA") {
            model.p2pRedeemState(forOwner: editorA) == .paired(pairedGw)
        }

        // Unrelated editor B sees `.idle`, cannot clear editor A's completed pairing on appear/disappear,
        // and cannot consume editor A's `.paired` completion (so editor B never dismisses itself).
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorB), .idle)
        model.clearP2pRedeemState(forOwner: editorB)
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorA), .paired(pairedGw),
                       "opening or closing another window's editor must not clear a sibling's completed pairing")
        XCTAssertNil(model.consumePairedP2pRedeem(forOwner: editorB),
                     "unrelated editor must never consume another editor's P2P completion")
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorA), .paired(pairedGw))

        // Only editor A consumes its completion once and resets state back to `.idle`.
        XCTAssertEqual(model.consumePairedP2pRedeem(forOwner: editorA), pairedGw)
        XCTAssertEqual(model.p2pRedeemState, .idle)
        XCTAssertNil(model.p2pRedeemOwner)
        XCTAssertNil(model.consumePairedP2pRedeem(forOwner: editorA))

        // Same isolation holds for `.pending` and `.failed` outcomes.
        let pendingGw = p2pGateway("ios-owned-pending", name: "OwnedPending", pending: true)
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            try manager.addGateway(config: pendingGw)
            return .pending(gateway: pendingGw, message: "Saved pending.")
        }
        XCTAssertTrue(model.startP2pRedeem(
            inviteCode: validVectorCode,
            gatewayName: nil,
            operatorName: "Angelo",
            makeActive: false,
            owner: editorA
        ))
        await eventually("pending for editorA") {
            model.p2pRedeemState(forOwner: editorA) == .pending(pendingGw, message: "Saved pending.")
        }
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorB), .idle)
        model.clearP2pRedeemState(forOwner: editorB)
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorA), .pending(pendingGw, message: "Saved pending."))
        model.clearP2pRedeemState(forOwner: editorA)
        XCTAssertEqual(model.p2pRedeemState, .idle)
        XCTAssertNil(model.p2pRedeemOwner)
    }

    /// Reproduction of claude r10 4 & agy r10 2:
    /// - A second window's gateway editor knows another pairing is in progress
    ///   (`isP2pRedeemInProgressElsewhere(forOwner:)`) so it explains why its Pair button is disabled.
    /// - If the owning editor closes mid-pairing, late `.paired` / `.pending` / `.failed` outcomes
    ///   never remain stored under the dead owner (they reset to `.idle` and surface a notice/error).
    /// - Opening a new editor sweeps any finished result whose owner is dead while leaving a live
    ///   sibling editor's finished result untouched.
    @MainActor
    func testDeadP2pOwnerDoesNotStrandLateResultAndSecondWindowExplainsDisabledPair() async throws {
        let dir = try makeTempDir("redeem-dead-owner")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        let editorA = UUID()
        let editorB = UUID()
        model.registerP2pRedeemOwner(editorA)
        model.registerP2pRedeemOwner(editorB)

        // 1. Editor A closes mid-pairing -> late `.paired` resets to `.idle` + surfaces notice.
        let pairedGw = p2pGateway("ios-dead-paired", name: "ClosedWindowServer")
        let started1 = AsyncStream<Void>.makeStream()
        let release1 = AsyncStream<Void>.makeStream()
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            started1.continuation.yield(())
            for await _ in release1.stream { break }
            try manager.addGateway(config: pairedGw)
            return .paired(gateway: pairedGw)
        }

        XCTAssertTrue(model.startP2pRedeem(
            inviteCode: validVectorCode, gatewayName: "ClosedWindowServer",
            operatorName: "Angelo", makeActive: true, owner: editorA
        ))
        XCTAssertFalse(model.isP2pRedeemInProgressElsewhere(forOwner: editorA))
        XCTAssertTrue(model.isP2pRedeemInProgressElsewhere(forOwner: editorB),
                      "second window explains why its Pair button is disabled while window A pairs")

        for await _ in started1.stream { break }
        model.unregisterP2pRedeemOwner(editorA)
        XCTAssertTrue(model.p2pRedeemState.isPairing, "in-flight pairing keeps running when editor closes")
        XCTAssertTrue(model.isP2pRedeemInProgressElsewhere(forOwner: editorB))

        release1.continuation.yield(())
        release1.continuation.finish()
        await eventually("dead-owner paired clears to idle") { !model.p2pRedeemState.isPairing }
        XCTAssertEqual(model.p2pRedeemState, .idle, "late .paired must not stay stored under a dead owner")
        XCTAssertNil(model.p2pRedeemOwner)
        XCTAssertEqual(model.lastNotice, "Paired with “ClosedWindowServer”.")
        XCTAssertFalse(model.isP2pRedeemInProgressElsewhere(forOwner: editorB))

        // 2. Editor closes mid-pairing -> late `.pending` resets to `.idle` + surfaces notice.
        let editorPending = UUID()
        model.registerP2pRedeemOwner(editorPending)
        let pendingGw = p2pGateway("ios-dead-pending", name: "PendingBox", pending: true)
        let started2 = AsyncStream<Void>.makeStream()
        let release2 = AsyncStream<Void>.makeStream()
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            started2.continuation.yield(())
            for await _ in release2.stream { break }
            try manager.addGateway(config: pendingGw)
            return .pending(gateway: pendingGw, message: "Saved pending.")
        }
        XCTAssertTrue(model.startP2pRedeem(
            inviteCode: validVectorCode, gatewayName: nil,
            operatorName: "Angelo", makeActive: false, owner: editorPending
        ))
        for await _ in started2.stream { break }
        model.unregisterP2pRedeemOwner(editorPending)
        release2.continuation.yield(())
        release2.continuation.finish()
        await eventually("dead-owner pending clears to idle") { !model.p2pRedeemState.isPairing }
        XCTAssertEqual(model.p2pRedeemState, .idle, "late .pending must not stay stored under a dead owner")
        XCTAssertNil(model.p2pRedeemOwner)
        XCTAssertEqual(model.lastNotice, "Saved “PendingBox” as pending.")

        // 3. Editor closes mid-pairing -> late `.failed` resets to `.idle` + surfaces error.
        let editorFail = UUID()
        model.registerP2pRedeemOwner(editorFail)
        let started3 = AsyncStream<Void>.makeStream()
        let release3 = AsyncStream<Void>.makeStream()
        fake.p2pRedeemHandler = { _, _, _, _, _ in
            started3.continuation.yield(())
            for await _ in release3.stream { break }
            throw HermesError.Refused(reason: "invite_expired", message: "Invite expired.")
        }
        XCTAssertTrue(model.startP2pRedeem(
            inviteCode: validVectorCode, gatewayName: nil,
            operatorName: "Angelo", makeActive: false, owner: editorFail
        ))
        for await _ in started3.stream { break }
        model.unregisterP2pRedeemOwner(editorFail)
        release3.continuation.yield(())
        release3.continuation.finish()
        await eventually("dead-owner failed clears to idle") { !model.p2pRedeemState.isPairing }
        XCTAssertEqual(model.p2pRedeemState, .idle, "late .failed must not stay stored under a dead owner")
        XCTAssertNil(model.p2pRedeemOwner)
        XCTAssertEqual(model.lastError, "Invite expired.")

        // 4. Opening a new editor sweeps a finished result whose owner is dead, while preserving
        // a live sibling editor's finished result.
        let deadOwner = UUID()
        model.p2pRedeemOwner = deadOwner
        model.p2pRedeemState = .pending(pendingGw, message: "Stale")
        let editorC = UUID()
        model.registerP2pRedeemOwner(editorC)
        XCTAssertEqual(model.p2pRedeemState, .idle, "new editor must sweep finished result under a dead owner")
        XCTAssertNil(model.p2pRedeemOwner)

        model.p2pRedeemOwner = editorB
        model.p2pRedeemState = .pending(pendingGw, message: "Live sibling")
        let editorD = UUID()
        model.registerP2pRedeemOwner(editorD)
        XCTAssertEqual(model.p2pRedeemState(forOwner: editorB), .pending(pendingGw, message: "Live sibling"),
                       "new editor must NOT wipe a live sibling editor's finished result")
    }

    // MARK: - Real Rust core

    @MainActor
    func testRealCoreRedeemRejectedPairedPendingAndDeviceKeyCustody() async throws {
        let dir = try makeTempDir("real-core")
        let store = InMemorySecretStore()
        // As the app opens it: one store for gateway tokens, SSH keys and P2P device keys.
        let manager = try MultiGatewayManager.withSecretStore(configDir: dir.path, secretStore: store)
        try manager.addGateway(config: GatewayConfig(
            id: "direct-1", name: "Office", endpoint: "wss://example.com/api/ws", authToken: "direct-token",
            operatorName: "Angelo", isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil,
            sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        XCTAssertEqual(store.value("gateway-token/direct-1"), Data("direct-token".utf8))
        let registry = try String(contentsOf: dir.appendingPathComponent("gateways.json"), encoding: .utf8)
        XCTAssertFalse(registry.contains("direct-token"), "tokens live in the store, not in gateways.json")

        let client = HermesClient(manager: manager)
        // 0 = reject "used", 1 = paired, 2 = ambiguous EOF -> pending. The transport answers on the
        // core's threads: the mode is read under a lock, or a step may still see the previous one.
        let modeLock = NSLock()
        nonisolated(unsafe) var modeValue = 0
        var mode: Int {
            get { modeLock.withLock { modeValue } }
            set { modeLock.withLock { modeValue = newValue } }
        }
        let transport = FakeP2pTransport { sid, payload, reply in
            guard payload.hasPrefix("{") else { return }
            switch modeLock.withLock({ modeValue }) {
            case 0:
                reply(Framing.encode(type: Framing.data, streamId: sid, payload: Data("{\"ok\":false,\"error\":\"used\"}\n".utf8)))
                reply(Framing.encode(type: Framing.eof, streamId: sid, payload: Data()))
            case 1:
                reply(Framing.encode(type: Framing.data, streamId: sid, payload: Data("{\"ok\":true,\"label\":\"PhoneTest\"}\n".utf8)))
                reply(Framing.encode(type: Framing.eof, streamId: sid, payload: Data()))
            default:
                reply(Framing.encode(type: Framing.eof, streamId: sid, payload: Data()))
            }
        }
        client.setP2pTransport(transport: transport)
        let model = HermesAppModel(manager: manager, client: client, defaults: defaults())
        defer { model.shutdown() }

        // 1. A definite rejection deletes the provisional device key and saves no gateway.
        mode = 0
        do {
            _ = try await model.redeemP2pInvite(inviteCode: validVectorCode, gatewayName: "Rejected", operatorName: "Angelo", makeActive: false)
            XCTFail("expected the invite to be refused")
        } catch {
            XCTAssertTrue(error.hermesMessage.lowercased().contains("used"), "unexpected error: \(error.hermesMessage)")
            XCTAssertFalse(error.hermesMessage.hasPrefix("The gateway refused"), error.hermesMessage)
        }
        XCTAssertEqual(store.names(prefix: "p2p-key/"), [], "the provisional device key goes with a definite rejection")
        XCTAssertEqual(model.gateways.map(\.id), ["direct-1"])

        // 2. Immediate retry with the SAME invite code right after definite rejection (zero sleep)
        // proves core drops `InFlightGuard` before waking callers, so retrying pairs cleanly.
        mode = 1
        let outcome = try await model.redeemP2pInvite(inviteCode: validVectorCode, gatewayName: "PhonePaired", operatorName: "Angelo", makeActive: true)
        guard case .paired(let paired) = outcome else {
            return XCTFail("expected .paired, got \(outcome)")
        }
        XCTAssertEqual(paired.name, "PhonePaired")
        XCTAssertTrue(paired.isP2P)
        XCTAssertEqual(paired.p2pLabel, "PhoneTest")
        XCTAssertFalse(paired.p2pPending)
        let keyId = try XCTUnwrap(paired.p2pDeviceKeyId)
        XCTAssertEqual(store.value("p2p-key/\(keyId)")?.count, 32)
        XCTAssertEqual(model.gateway(paired.id)?.p2pLabel, "PhoneTest", "the list is read again")
        XCTAssertEqual(store.value("gateway-token/direct-1"), Data("direct-token".utf8))

        // 3. Removing the P2P gateway deletes its device key, and nothing else.
        try model.removeGateway(id: paired.id)
        XCTAssertNil(store.value("p2p-key/\(keyId)"))
        XCTAssertEqual(store.value("gateway-token/direct-1"), Data("direct-token".utf8))

        // 4. The request went out and the answer was lost: saved as pending, with its device key.
        mode = 2
        let pendingOutcome = try await model.redeemP2pInvite(inviteCode: validVectorCodeWithUnicode, gatewayName: "PhonePending", operatorName: "Angelo", makeActive: false)
        guard case .pending(let pendingGw, _) = pendingOutcome else {
            return XCTFail("expected .pending, got \(pendingOutcome)")
        }
        XCTAssertTrue(pendingGw.p2pPending)
        let pendingKeyId = try XCTUnwrap(pendingGw.p2pDeviceKeyId)
        XCTAssertNotNil(store.value("p2p-key/\(pendingKeyId)"))
        XCTAssertEqual(model.gateway(pendingGw.id)?.p2pPending, true)
    }

    /// A2: When `removeGateway` fails with `HermesError.Storage` (e.g. locked Keychain rejecting
    /// secret deletion), the gateway stays listed and its runtime/group journal state stays intact;
    /// once storage succeeds on retry, the gateway, its secrets, and any unloaded room send-journal
    /// entries for that gateway are removed via `groupForgetGateway`.
    @MainActor
    func testRemoveGatewayStorageErrorKeepsGatewayListedAllowsRetryAndSweepsGroupJournal() async throws {
        let dir = try makeTempDir("remove-storage-error")
        let store = InMemorySecretStore()
        let manager = try MultiGatewayManager.withSecretStore(configDir: dir.path, secretStore: store)
        let client = HermesClient(manager: manager)
        let transport = FakeP2pTransport { sid, payload, reply in
            guard payload.hasPrefix("{") else { return }
            reply(Framing.encode(type: Framing.data, streamId: sid, payload: Data("{\"ok\":true,\"label\":\"RetryBox\"}\n".utf8)))
            reply(Framing.encode(type: Framing.eof, streamId: sid, payload: Data()))
        }
        client.setP2pTransport(transport: transport)
        let model = HermesAppModel(manager: manager, client: client, defaults: defaults())
        defer { model.shutdown() }

        try model.addGateway(GatewayConfig(
            id: "other-gw", name: "Survivor", endpoint: "wss://example.com/api/ws", authToken: "survivor-tok",
            operatorName: "Angelo", isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil,
            sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        let outcome = try await model.redeemP2pInvite(
            inviteCode: validVectorCode,
            gatewayName: "LockedP2p",
            operatorName: "Angelo",
            makeActive: true
        )
        guard case .paired(let paired) = outcome else {
            return XCTFail("expected .paired, got \(outcome)")
        }
        let keyId = try XCTUnwrap(paired.p2pDeviceKeyId)
        XCTAssertNotNil(store.value("p2p-key/\(keyId)"))

        // Seed persisted group send-journal entries for rooms NEVER opened in `model.groups`.
        let journal: [String: Any] = [
            "version": 1,
            "sends": [
                #"["\#(paired.id)","","unloaded-room"]"#: [
                    "event_id": "ev-removed",
                    "text": "pending on removed gateway",
                    "thread_id": NSNull(),
                    "attachments": [],
                    "attempts": 1,
                    "handed_back": false,
                ],
                #"["other-gw","","other-room"]"#: [
                    "event_id": "ev-survivor",
                    "text": "pending on surviving gateway",
                    "thread_id": NSNull(),
                    "attachments": [],
                    "attempts": 1,
                    "handed_back": false,
                ],
            ],
        ]
        let journalData = try JSONSerialization.data(withJSONObject: journal)
        try journalData.write(to: dir.appendingPathComponent("group-sends.json"))
        XCTAssertNotNil(client.groupPendingSend(gatewayId: paired.id, profile: nil, roomId: "unloaded-room"))
        XCTAssertNotNil(client.groupPendingSend(gatewayId: "other-gw", profile: nil, roomId: "other-room"))

        // Locked Keychain -> `removeGateway` throws `HermesError.Storage` and keeps the gateway listed.
        store.failDelete = "Keychain is locked"
        do {
            try model.removeGateway(id: paired.id)
            XCTFail("expected Storage error when Keychain refuses deletion")
        } catch HermesError.Storage(let message) {
            XCTAssertTrue(message.contains("Keychain is locked"), message)
        }
        XCTAssertNotNil(model.gateway(paired.id), "failed removal must keep gateway listed for retry")
        XCTAssertNotNil(manager.getGateway(id: paired.id))
        XCTAssertNotNil(store.value("p2p-key/\(keyId)"))
        XCTAssertNotNil(
            client.groupPendingSend(gatewayId: paired.id, profile: nil, roomId: "unloaded-room"),
            "failed removal must not sweep the gateway's group send journal"
        )

        // Unlock Keychain -> retrying succeeds, deletes secret, and sweeps unloaded room journals.
        store.failDelete = nil
        try model.removeGateway(id: paired.id)
        XCTAssertNil(model.gateway(paired.id))
        XCTAssertNil(manager.getGateway(id: paired.id))
        XCTAssertNil(store.value("p2p-key/\(keyId)"))
        XCTAssertNil(
            client.groupPendingSend(gatewayId: paired.id, profile: nil, roomId: "unloaded-room"),
            "successful removal must sweep unloaded room journals for the removed gateway"
        )
        XCTAssertNotNil(
            client.groupPendingSend(gatewayId: "other-gw", profile: nil, roomId: "other-room"),
            "surviving gateway's group send journal must stay intact"
        )
        XCTAssertEqual(store.value("gateway-token/other-gw"), Data("survivor-tok".utf8))
    }

    @MainActor
    func testRealCoreSuspendForegroundAndNetworkChangeAreSerialized() async throws {
        let dir = try makeTempDir("lifecycle-serialization")
        let manager = try MultiGatewayManager.withSecretStore(configDir: dir.path, secretStore: InMemorySecretStore())
        let client = HermesClient(manager: manager)
        let transport = LifecycleRaceTransport()
        client.setP2pTransport(transport: transport)
        let model = HermesAppModel(manager: manager, client: client, defaults: defaults())
        defer { model.shutdown() }
        await model.start()

        let outcome = try await model.redeemP2pInvite(inviteCode: validVectorCode, gatewayName: "SleepBox", operatorName: "Angelo", makeActive: true)
        guard case .paired = outcome else {
            return XCTFail("expected paired outcome, got \(outcome)")
        }

        // 1. The background suspends the runtime; a network change meanwhile must not wake it.
        await model.suspendP2pInBackground()?.value
        XCTAssertTrue(transport.isSuspended)
        let resumesBefore = transport.resumeCalls
        let ipcResumesBefore = transport.ipcResumeCount
        await model.enqueueNetworkChange().value
        XCTAssertTrue(transport.isSuspended, "a network change while asleep keeps the runtime asleep")
        XCTAssertEqual(transport.resumeCalls, resumesBefore)
        XCTAssertEqual(transport.ipcResumeCount, ipcResumesBefore)

        // 2. Back in front, it wakes; a slow suspend followed at once by a return ends awake.
        await model.enqueueAppForeground().value
        XCTAssertFalse(transport.isSuspended)

        let suspendsBefore = transport.suspendIpcCount
        transport.delaySuspendAck = true
        let suspending = model.suspendP2pInBackground()
        XCTAssertNotNil(suspending)
        await eventually("slow suspend IPC dispatched") { transport.suspendIpcCount > suspendsBefore }
        let foreground = model.enqueueAppForeground()
        await suspending?.value
        await foreground.value
        XCTAssertFalse(transport.isSuspended, "a return to the screen supersedes a slow suspend")
    }

    // MARK: - Transport state machine (no Bare Kit)

    func testBoundedFrameQueueBackpressureAndWritableSignal() async throws {
        let queue = P2pBoundedFrameQueue(capacity: 2)
        if case .failure(let err) = queue.tryEnqueue(Data([1])) {
            return XCTFail("expected first enqueue to succeed, got \(err)")
        }
        if case .failure(let err) = queue.tryEnqueue(Data([2])) {
            return XCTFail("expected second enqueue to succeed, got \(err)")
        }
        // Third enqueue must fail immediately with Backpressure (non-blocking).
        switch queue.tryEnqueue(Data([3])) {
        case .failure(.Backpressure):
            break
        case let other:
            return XCTFail("expected .failure(.Backpressure), got \(other)")
        }

        // First drain frees a slot and signals writable once.
        let first = await queue.next()
        XCTAssertEqual(first?.frame, Data([1]))
        XCTAssertEqual(first?.shouldSignalWritable, true)

        // Second drain preserves FIFO order without duplicate writable signal.
        let second = await queue.next()
        XCTAssertEqual(second?.frame, Data([2]))
        XCTAssertEqual(second?.shouldSignalWritable, false)

        // Parked consumer resumes immediately when a frame arrives, then finishes cleanly on finish().
        let waiting = Task { await queue.next() }
        try await Task.sleep(nanoseconds: 15_000_000)
        if case .failure(let err) = queue.tryEnqueue(Data([9])) {
            return XCTFail("expected enqueue to parked consumer to succeed, got \(err)")
        }
        let third = await waiting.value
        XCTAssertEqual(third?.frame, Data([9]))

        let waitingForClose = Task { await queue.next() }
        try await Task.sleep(nanoseconds: 15_000_000)
        queue.finish()
        let closedItem = await waitingForClose.value
        XCTAssertNil(closedItem)
        switch queue.tryEnqueue(Data([10])) {
        case .failure(.Closed):
            break
        case let other:
            XCTFail("expected .failure(.Closed) after finish, got \(other)")
        }
    }

    private final class FakeWorkletHandle: P2pWorkletHandle, @unchecked Sendable {
        private let lock = NSLock()
        private var inboundChunks: [Data] = []
        private var inboundClosed = false
        private var readWaiter: CheckedContinuation<Data?, Never>?
        private var _readCount = 0
        private var exitContinuation: CheckedContinuation<Int32, Never>?
        private var exitResult: Int32?
        private var _writeError: Error?
        private var writeGate: CheckedContinuation<Void, Never>?
        private var writeReleased = false
        private var _shouldBlockFirstWrite = false
        private var _hangWaitExitOnTerminate = false
        private var _closeCount = 0
        private var _terminateCount = 0

        var writeError: Error? {
            get { lock.withLock { _writeError } }
            set { lock.withLock { _writeError = newValue } }
        }
        var shouldBlockFirstWrite: Bool {
            get { lock.withLock { _shouldBlockFirstWrite } }
            set { lock.withLock { _shouldBlockFirstWrite = newValue } }
        }
        var hangWaitExitOnTerminate: Bool {
            get { lock.withLock { _hangWaitExitOnTerminate } }
            set { lock.withLock { _hangWaitExitOnTerminate = newValue } }
        }
        var closeCount: Int { lock.withLock { _closeCount } }
        var terminateCount: Int { lock.withLock { _terminateCount } }
        var readCount: Int { lock.withLock { _readCount } }

        func pushInbound(_ chunk: Data) {
            let waiter: CheckedContinuation<Data?, Never>? = lock.withLock {
                if inboundClosed { return nil }
                if let w = readWaiter {
                    readWaiter = nil
                    _readCount += 1
                    return w
                }
                inboundChunks.append(chunk)
                return nil
            }
            waiter?.resume(returning: chunk)
        }

        private func finishInbound() {
            let waiter: CheckedContinuation<Data?, Never>? = lock.withLock {
                inboundClosed = true
                let w = readWaiter
                readWaiter = nil
                return w
            }
            waiter?.resume(returning: nil)
        }

        func readNextChunk() async -> Data? {
            await withTaskCancellationHandler {
                await withCheckedContinuation { (cont: CheckedContinuation<Data?, Never>) in
                    enum Decision {
                        case value(Data?)
                        case park
                    }
                    let decision: Decision = lock.withLock {
                        if !inboundChunks.isEmpty {
                            let next = inboundChunks.removeFirst()
                            _readCount += 1
                            return .value(next)
                        }
                        if inboundClosed {
                            return .value(nil)
                        }
                        readWaiter = cont
                        return .park
                    }
                    if case .value(let v) = decision {
                        cont.resume(returning: v)
                    }
                }
            } onCancel: {
                let waiter: CheckedContinuation<Data?, Never>? = lock.withLock {
                    let w = readWaiter
                    readWaiter = nil
                    return w
                }
                waiter?.resume(returning: nil)
            }
        }

        func writeIpc(_ data: Data) async throws {
            if let err = writeError { throw err }
            let blockNow: Bool = lock.withLock {
                if _shouldBlockFirstWrite {
                    _shouldBlockFirstWrite = false
                    return true
                }
                return false
            }
            if blockNow {
                await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
                    let alreadyReleased: Bool = lock.withLock {
                        if writeReleased {
                            writeReleased = false
                            return true
                        }
                        writeGate = c
                        return false
                    }
                    if alreadyReleased {
                        c.resume()
                    }
                }
            }
        }

        func releaseFirstWrite() {
            let c: CheckedContinuation<Void, Never>? = lock.withLock {
                if let gate = writeGate {
                    writeGate = nil
                    return gate
                }
                writeReleased = true
                return nil
            }
            c?.resume()
        }

        func closeIpc() {
            lock.withLock { _closeCount += 1 }
            finishInbound()
        }

        func suspend(lingerMs: Int32) {}
        func resume() {}

        func terminate() {
            let hang: Bool = lock.withLock {
                _terminateCount += 1
                return _hangWaitExitOnTerminate
            }
            if !hang {
                completeExit(1)
            }
        }

        func completeExit(_ code: Int32) {
            let cont: CheckedContinuation<Int32, Never>? = lock.withLock {
                if exitResult != nil { return nil }
                exitResult = code
                defer { exitContinuation = nil }
                return exitContinuation
            }
            cont?.resume(returning: code)
            finishInbound()
        }

        func waitExit() async -> Int32 {
            await withCheckedContinuation { cont in
                let existing: Int32? = lock.withLock {
                    if let r = exitResult { return r }
                    exitContinuation = cont
                    return nil
                }
                if let existing {
                    cont.resume(returning: existing)
                }
            }
        }
    }

    private final class ClockBox: @unchecked Sendable {
        private let lock = NSLock()
        private var now: Date

        init(_ start: Date) { now = start }

        func get() -> Date { lock.withLock { now } }
        func advance(_ seconds: TimeInterval) { lock.withLock { now = now.addingTimeInterval(seconds) } }
    }

    /// What the transport's callbacks (on its own tasks) record for the test to read.
    private final class Locked<Value>: @unchecked Sendable {
        private let lock = NSLock()
        private var value: Value

        init(_ value: Value) { self.value = value }

        var current: Value { lock.withLock { value } }
        func mutate(_ body: (inout Value) -> Void) { lock.withLock { body(&value) } }
    }

    func testWorkletTransportCoreBackpressureClosedTeardownAndCrashBackoffReset() async throws {
        let clock = ClockBox(Date(timeIntervalSince1970: 10_000))
        let handles = Locked<[FakeWorkletHandle]>([])
        let writableGens = Locked<[UInt64]>([])
        let closedEvents = Locked<[(UInt64, String?)]>([])

        let core = P2pWorkletTransportCore(queueCapacity: 1, clock: { clock.get() }) {
            let h = FakeWorkletHandle()
            handles.mutate { $0.append(h) }
            return h
        }
        core.attachTestCallbacks(
            onBytes: { _, _ in },
            onWritable: { gen in writableGens.mutate { $0.append(gen) } },
            onClosed: { gen, reason in closedEvents.mutate { $0.append((gen, reason)) } }
        )

        // 1. Start gen 1, hit backpressure while the writer blocks, and see onIpcWritable on drain.
        let gen1 = try core.ensureStarted()
        XCTAssertEqual(gen1, 1)
        let h1 = handles.current[0]
        h1.shouldBlockFirstWrite = true

        var hitBackpressure = false
        for i in UInt8(1)...UInt8(4) {
            do {
                try core.sendIpc(generation: gen1, data: Data([i]))
            } catch P2pTransportError.Backpressure {
                hitBackpressure = true
                break
            }
            if i == 1 {
                try await Task.sleep(nanoseconds: 25_000_000)
            }
        }
        XCTAssertTrue(hitBackpressure, "sendIpc must throw Backpressure when the bounded queue is full")
        h1.releaseFirstWrite()
        for _ in 0..<40 {
            if !writableGens.current.isEmpty { break }
            try await Task.sleep(nanoseconds: 15_000_000)
        }
        XCTAssertTrue(writableGens.current.contains(gen1))

        // 2. A writer meeting `.closed` finishes the outbound queue and terminates the handle.
        h1.writeError = P2pWorkletIpcWriteError.closed
        try core.sendIpc(generation: gen1, data: Data([42]))
        for _ in 0..<40 {
            if h1.terminateCount >= 1 && !closedEvents.current.isEmpty { break }
            try await Task.sleep(nanoseconds: 15_000_000)
        }
        XCTAssertGreaterThanOrEqual(h1.terminateCount, 1, "writer .closed must terminate the handle")
        XCTAssertGreaterThanOrEqual(h1.closeCount, 1)

        // An immediate restart throws Backoff (250 ms) and never sleeps.
        do {
            _ = try core.ensureStarted()
            XCTFail("expected Backoff immediately after a crash")
        } catch P2pTransportError.Backoff(let retryMs) {
            XCTAssertGreaterThan(retryMs, 0)
            XCTAssertLessThanOrEqual(retryMs, 250)
        }

        // Past the backoff gen 2 starts; alive 35 s (>= 30 s uptime) then crashing resets the backoff.
        clock.advance(1.0)
        let gen2 = try core.ensureStarted()
        XCTAssertEqual(gen2, 2)
        let h2 = handles.current[1]
        clock.advance(35.0)
        h2.completeExit(2)
        for _ in 0..<40 {
            if closedEvents.current.contains(where: { $0.0 == gen2 }) { break }
            try await Task.sleep(nanoseconds: 15_000_000)
        }
        do {
            _ = try core.ensureStarted()
            XCTFail("expected a reset Backoff after 35 s of uptime")
        } catch P2pTransportError.Backoff(let retryMs) {
            XCTAssertLessThanOrEqual(retryMs, 250)
        }

        core.shutdown()
    }

    func testWorkletTransportCoreClearsRunningAtomicallyEvenIfWaitExitHangs() async throws {
        // When the writer fails (`.closed`) and `waitExit()` never returns, `ensureStarted()` must
        // not hand back the dying generation, `onWorkletClosed` fires once, and past the crash
        // backoff a fresh generation 2 starts.
        let clock = ClockBox(Date(timeIntervalSince1970: 20_000))
        let handles = Locked<[FakeWorkletHandle]>([])
        let closedEvents = Locked<[(UInt64, String?)]>([])

        let core = P2pWorkletTransportCore(queueCapacity: 2, clock: { clock.get() }) {
            let h = FakeWorkletHandle()
            handles.mutate { $0.append(h) }
            return h
        }
        core.attachTestCallbacks(
            onBytes: { _, _ in },
            onWritable: { _ in },
            onClosed: { gen, reason in closedEvents.mutate { $0.append((gen, reason)) } }
        )

        let gen1 = try core.ensureStarted()
        XCTAssertEqual(gen1, 1)
        let h1 = handles.current[0]
        h1.hangWaitExitOnTerminate = true
        h1.writeError = P2pWorkletIpcWriteError.closed

        try core.sendIpc(generation: gen1, data: Data([7]))
        for _ in 0..<40 {
            if !closedEvents.current.isEmpty { break }
            try await Task.sleep(nanoseconds: 15_000_000)
        }
        XCTAssertEqual(closedEvents.current.count, 1, "onWorkletClosed must fire at once on a writer failure")
        XCTAssertEqual(h1.terminateCount, 1)

        // While `waitExit()` still hangs, `ensureStarted()` throws Backoff rather than return gen 1.
        do {
            _ = try core.ensureStarted()
            XCTFail("ensureStarted() must not return a dying generation while waitExit() hangs")
        } catch P2pTransportError.Backoff {
            // Expected.
        }

        clock.advance(1.0)
        let gen2 = try core.ensureStarted()
        XCTAssertEqual(gen2, 2, "a fresh generation 2 starts after the dying one's teardown")

        // When h1's `waitExit()` returns at last, no second onWorkletClosed and no second backoff.
        h1.completeExit(1)
        try await Task.sleep(nanoseconds: 30_000_000)
        XCTAssertEqual(closedEvents.current.filter { $0.0 == gen1 }.count, 1)

        core.shutdown()
    }

    func testWorkletTransportCoreFencesGenerationsAndMissingRuntime() async throws {
        let core = P2pWorkletTransportCore(factory: {
            throw P2pTransportError.Unavailable(message: "This build of Angelos has no P2P worklet (p2p-worklet.bundle).")
        })
        do {
            _ = try core.ensureStarted()
            XCTFail("a missing worklet must not start")
        } catch P2pTransportError.Unavailable(let message) {
            XCTAssertTrue(message.contains("p2p-worklet.bundle"))
        }
        // A permanent `.Unavailable` error must not record crash backoff or mask itself with `.Backoff`.
        do {
            _ = try core.ensureStarted()
            XCTFail("a missing worklet must stay Unavailable on immediate retry")
        } catch P2pTransportError.Unavailable(let message) {
            XCTAssertTrue(message.contains("p2p-worklet.bundle"))
        }
        // Nothing runs: a send names no live generation.
        XCTAssertThrowsError(try core.sendIpc(generation: 1, data: Data([1]))) { error in
            XCTAssertEqual(error as? P2pTransportError, .Closed)
        }

        let made = Locked<[FakeWorkletHandle]>([])
        let running = P2pWorkletTransportCore {
            let h = FakeWorkletHandle()
            made.mutate { $0.append(h) }
            return h
        }
        let gen = try running.ensureStarted()
        XCTAssertEqual(try running.ensureStarted(), gen, "one worklet per app")
        XCTAssertThrowsError(try running.sendIpc(generation: gen + 1, data: Data([1]))) { error in
            XCTAssertEqual(error as? P2pTransportError, .StaleGeneration)
        }
        running.shutdown()
        XCTAssertEqual(made.current.first?.terminateCount, 1)
        XCTAssertThrowsError(try running.ensureStarted()) { error in
            XCTAssertEqual(error as? P2pTransportError, .Closed, "after shutdown nothing starts again")
        }
    }

    func testWorkletTransportCorePullsInboundChunksOnlyAsConsumerFinishes() async throws {
        let handles = Locked<[FakeWorkletHandle]>([])
        let received = Locked<[Data]>([])
        let firstChunkEntered = DispatchSemaphore(value: 0)
        let allowFirstChunkFinish = DispatchSemaphore(value: 0)

        let core = P2pWorkletTransportCore {
            let h = FakeWorkletHandle()
            h.pushInbound(Data([1]))
            h.pushInbound(Data([2]))
            h.pushInbound(Data([3]))
            handles.mutate { $0.append(h) }
            return h
        }
        core.attachTestCallbacks(
            onBytes: { _, data in
                received.mutate { $0.append(data) }
                if data == Data([1]) {
                    firstChunkEntered.signal()
                    allowFirstChunkFinish.wait()
                }
            },
            onWritable: { _ in },
            onClosed: { _, _ in }
        )

        _ = try core.ensureStarted()
        let h = try XCTUnwrap(handles.current.first)
        XCTAssertEqual(firstChunkEntered.wait(timeout: .now() + 2.0), .success)
        // Give the reader loop a beat: because reads are pull-based, chunk 2 must NOT be pulled
        // while chunk 1's sink callback is still running.
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(h.readCount, 1, "pull-based IPC must not drain ahead into an unbounded buffer")
        XCTAssertEqual(received.current, [Data([1])])

        allowFirstChunkFinish.signal()
        for _ in 0..<80 {
            if received.current.count == 3 { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(received.current, [Data([1]), Data([2]), Data([3])])
        XCTAssertEqual(h.readCount, 3)
        core.shutdown()
    }

    private func makeWorkletBundle(files: [String: Any], main: String = "/a.cjs", contents: String) throws -> Data {
        let json = try JSONSerialization.data(withJSONObject: ["version": 0, "main": main, "files": files])
        let header = Data("\n".utf8) + json + Data("\n".utf8)
        return Data(String(header.count).utf8) + header + Data(contents.utf8)
    }

    func testWorkletBundleCheckAcceptsCompleteAndRejectsDamagedBundles() throws {
        let files: [String: Any] = ["/a.cjs": ["offset": 0, "length": 4], "/b.cjs": ["offset": 4, "length": 3]]
        let good = try makeWorkletBundle(files: files, contents: "abcdefg")
        XCTAssertNil(P2pWorkletBundle.problem(in: good))

        XCTAssertEqual(P2pWorkletBundle.problem(in: Data()), "no header")
        XCTAssertEqual(P2pWorkletBundle.problem(in: Data("garbage".utf8)), "no header")
        XCTAssertEqual(P2pWorkletBundle.problem(in: Data("99999999999999999999{}".utf8)), "the header is cut short")
        XCTAssertEqual(P2pWorkletBundle.problem(in: Data("4\n{]\n".utf8)), "the header is not valid")
        // Every cut-short version of a good bundle must be caught.
        for length in 0..<good.count {
            XCTAssertNotNil(P2pWorkletBundle.problem(in: good.prefix(length)), "cut to \(length) of \(good.count) bytes")
        }
        let noMain = try makeWorkletBundle(files: files, main: "/c.cjs", contents: "abcdefg")
        XCTAssertEqual(P2pWorkletBundle.problem(in: noMain), "the main file is missing")
        let hostile: [[String: Any]] = [
            ["offset": -1, "length": 1], ["offset": 0, "length": -1],
            ["offset": Int.max, "length": 1], ["offset": 1, "length": Int.max], ["offset": "0", "length": 1],
        ]
        for entry in hostile {
            let bad = try makeWorkletBundle(files: ["/a.cjs": entry], contents: "abcdefg")
            XCTAssertNotNil(P2pWorkletBundle.problem(in: bad), "\(entry)")
        }
    }

    func testWorkletBundleLoadThrowsUnavailableForUnreadableFiles() throws {
        let dir = try makeTempDir("worklet-bundle")
        let good = try makeWorkletBundle(files: ["/a.cjs": ["offset": 0, "length": 2]], contents: "ab")
        let goodURL = dir.appendingPathComponent("good.bundle")
        try good.write(to: goodURL)
        XCTAssertEqual(try P2pWorkletBundle.load(from: goodURL), good)

        let cutURL = dir.appendingPathComponent("cut.bundle")
        try good.dropLast().write(to: cutURL)
        let folderURL = dir.appendingPathComponent("folder.bundle", isDirectory: true)
        try FileManager.default.createDirectory(at: folderURL, withIntermediateDirectories: true)
        for url in [cutURL, folderURL, dir.appendingPathComponent("missing.bundle")] {
            XCTAssertThrowsError(try P2pWorkletBundle.load(from: url), url.lastPathComponent) { error in
                guard case P2pTransportError.Unavailable = error else {
                    return XCTFail("\(url.lastPathComponent): expected Unavailable, got \(error)")
                }
            }
        }
    }

    #if os(iOS)
    /// Proves the app uses the check: without it, Bare Kit aborts the whole test process here.
    func testTransportRefusesDamagedWorkletBundleInsteadOfAborting() throws {
        let dir = try makeTempDir("worklet-transport")
        let good = try makeWorkletBundle(files: ["/a.cjs": ["offset": 0, "length": 2]], contents: "ab")
        try good.dropLast().write(to: dir.appendingPathComponent("p2p-worklet.bundle"))
        let bundle = try XCTUnwrap(Bundle(url: dir))
        XCTAssertThrowsError(try BareKitP2pTransport(bundle: bundle).ensureStarted()) { error in
            guard case P2pTransportError.Unavailable(let message) = error else {
                return XCTFail("expected Unavailable, got \(error)")
            }
            XCTAssertTrue(message.contains("damaged"), message)
        }
    }
    #endif

    // MARK: - Mobile P2P resilience & background grace hold

    @MainActor
    func testBackgroundWorkHoldGraceKeepsTaskThroughSuspendAndHandlesExpiry() async {
        XCTAssertEqual(BackgroundWorkHoldCore.graceDuration(backgroundTimeRemaining: 30), 25)
        XCTAssertEqual(BackgroundWorkHoldCore.graceDuration(backgroundTimeRemaining: 20), 15)
        XCTAssertEqual(BackgroundWorkHoldCore.graceDuration(backgroundTimeRemaining: 5), 0)
        XCTAssertEqual(BackgroundWorkHoldCore.graceDuration(backgroundTimeRemaining: .greatestFiniteMagnitude), 25)
        XCTAssertEqual(BackgroundWorkHoldCore.graceDuration(backgroundTimeRemaining: nil), 25)

        var events: [String] = []
        var beginCount = 0
        var endCount = 0
        var suspendCount = 0
        var remaining: TimeInterval = 30
        var scheduledFire: (@MainActor () -> Void)?
        var scheduledDurations: [TimeInterval] = []
        var cancelledTimers = 0
        var finishSuspendCallbacks: [@MainActor () -> Void] = []

        let hold = BackgroundWorkHoldCore(
            beginTask: {
                beginCount += 1
                events.append("begin")
                return true
            },
            endTask: {
                endCount += 1
                events.append("end")
            },
            backgroundTimeRemaining: { remaining },
            scheduleGrace: { duration, fire in
                scheduledDurations.append(duration)
                scheduledFire = fire
                return {
                    cancelledTimers += 1
                    scheduledFire = nil
                }
            },
            suspendP2p: { onComplete in
                suspendCount += 1
                events.append("suspend")
                finishSuspendCallbacks.append(onComplete)
            }
        )

        // 1. Background with NO work -> holds grace task (~25 s), keeps P2P awake.
        hold.follow(inBackground: true, hasBackgroundWork: false)
        XCTAssertEqual(beginCount, 1)
        XCTAssertEqual(suspendCount, 0)
        XCTAssertEqual(hold.state, .holdingGrace)
        XCTAssertTrue(hold.isHoldingTask)
        XCTAssertTrue(hold.isGraceTimerActive)
        XCTAssertEqual(scheduledDurations, [25])

        // 2. Quick return (.background -> .inactive -> .active): cancels grace, no P2P suspend,
        //    and preserves keptP2pAliveThroughLastBackground across the second non-background call!
        hold.follow(inBackground: false, hasBackgroundWork: false)
        hold.follow(inBackground: false, hasBackgroundWork: false)
        XCTAssertEqual(cancelledTimers, 1)
        XCTAssertEqual(endCount, 1)
        XCTAssertEqual(suspendCount, 0)
        XCTAssertTrue(hold.keptP2pAliveThroughLastBackground)

        // 3. Grace timer expires -> starts suspendP2p BEFORE ending the OS task!
        //    The OS task remains held until p2pSuspend finishes (no handoff gap, no double begin).
        events.removeAll()
        remaining = 18
        hold.follow(inBackground: true, hasBackgroundWork: false)
        XCTAssertEqual(scheduledDurations.last, 13)
        scheduledFire?()
        XCTAssertEqual(events, ["begin", "suspend"], "must begin suspend BEFORE ending the grace task")
        XCTAssertEqual(hold.state, .suspending)
        XCTAssertTrue(hold.isHoldingTask, "OS task must stay held while p2pSuspend() runs")
        XCTAssertEqual(endCount, 1)
        XCTAssertEqual(suspendCount, 1)
        // Repeated evaluate/update while suspending must never double-suspend or double-begin.
        hold.update(hasBackgroundWork: false)
        XCTAssertEqual(beginCount, 2)
        XCTAssertEqual(suspendCount, 1)
        // Once p2pSuspend completes, the OS task ends cleanly.
        finishSuspendCallbacks.removeFirst()()
        XCTAssertEqual(events, ["begin", "suspend", "end"])
        XCTAssertEqual(hold.state, .suspended)
        XCTAssertFalse(hold.isHoldingTask)
        XCTAssertEqual(endCount, 2)
        hold.follow(inBackground: false, hasBackgroundWork: false)
        XCTAssertFalse(hold.keptP2pAliveThroughLastBackground)

        // 4. duration <= 0 -> ALSO keeps the OS task held through p2pSuspend(), then ends it.
        events.removeAll()
        remaining = 3
        hold.follow(inBackground: true, hasBackgroundWork: false)
        XCTAssertEqual(events, ["begin", "suspend"])
        XCTAssertTrue(hold.isHoldingTask)
        finishSuspendCallbacks.removeFirst()()
        XCTAssertEqual(events, ["begin", "suspend", "end"])
        XCTAssertFalse(hold.isHoldingTask)
        hold.follow(inBackground: false, hasBackgroundWork: false)

        // 5. OS expiration while holding real work ends task immediately and suspends once.
        events.removeAll()
        remaining = 30
        hold.follow(inBackground: true, hasBackgroundWork: false)
        hold.update(hasBackgroundWork: true)
        XCTAssertEqual(hold.state, .holdingWork)
        XCTAssertFalse(hold.isGraceTimerActive)
        hold.handleExpiration()
        XCTAssertEqual(hold.state, .suspended)
        XCTAssertFalse(hold.isHoldingTask)
        XCTAssertEqual(events, ["begin", "end", "suspend"])
        // Calling expiration a second time or finishing stale callback must be a safe no-op.
        let endBefore = endCount
        let suspendBefore = suspendCount
        hold.handleExpiration()
        finishSuspendCallbacks.removeFirst()()
        XCTAssertEqual(endCount, endBefore)
        XCTAssertEqual(suspendCount, suspendBefore)
        hold.follow(inBackground: false, hasBackgroundWork: false)
        XCTAssertFalse(hold.keptP2pAliveThroughLastBackground)
    }

    @MainActor
    func testBackgroundRefreshSidebarFailureNeverRaisesModalAlertWhileUserRefreshDoes() async throws {
        let dir = try makeTempDir("sidebar-no-alert")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gw = p2pGateway("p2p-connected", name: "HomeBox")
        try manager.addGateway(config: gw)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        await model.start()
        XCTAssertTrue(model.isConnected(gw.id))

        fake.fail["sidebar"] = HermesError.P2p(
            kind: .peerConnectionFailed,
            message: "Could not connect to server over P2P"
        )

        // Background/automatic sidebar refresh (default userInitiated: false) must never alert.
        await model.refreshSidebar(gatewayId: gw.id)
        XCTAssertNil(model.lastError, "background sidebar refresh failure must not raise modal alert")
        XCTAssertEqual(model.state(for: gw.id), .connected)

        // Explicit user-initiated refresh surfaces the error.
        await model.refreshSidebar(gatewayId: gw.id, userInitiated: true)
        XCTAssertNotNil(model.lastError, "explicit user refresh failure should surface alert")
    }

    @MainActor
    func testRedundantAutomaticDialNeverDropsConnectedGatewayOrFlashesFailed() async throws {
        let dir = try makeTempDir("redundant-dial")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gw = p2pGateway("p2p-live", name: "HomeBox")
        try manager.addGateway(config: gw)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        await model.start()
        XCTAssertEqual(model.state(for: gw.id), .connected)
        let dialsBefore = fake.calls.filter { $0 == "connect \(gw.id)" }.count

        fake.fail["connect"] = HermesError.P2p(
            kind: .holepunchAborted,
            message: "Mobile network NAT traversal is temporarily busy — wait a moment and try again."
        )
        await model.startConnectTask(gatewayId: gw.id, automatic: true).value

        XCTAssertEqual(fake.calls.filter { $0 == "connect \(gw.id)" }.count, dialsBefore)
        XCTAssertEqual(model.state(for: gw.id), .connected)
        XCTAssertNil(model.lastError)
    }

    @MainActor
    func testReturnWithinGraceStillChecksLivenessWithoutFlickerOrRedialWhenAlive() async throws {
        let dir = try makeTempDir("grace-liveness")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gw = p2pGateway("p2p-grace", name: "HomeBox")
        try manager.addGateway(config: gw)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        await model.start()
        XCTAssertEqual(model.state(for: gw.id), .connected)
        XCTAssertEqual(fake.connectionStatus(gatewayId: gw.id), .connected)
        let dialsBefore = fake.calls.filter { $0 == "connect \(gw.id)" }.count

        // Returning within grace MUST still call appForegrounded() (cheap 2 s ping) without
        // showing a Reconnecting overlay or redialling when core confirms Connected.
        let gate = StepGate()
        fake.appForegroundedGate = { @Sendable in await gate.enter() }
        let fgTask = model.enqueueAppForeground(keptAliveWithinGrace: true)
        await gate.waitForEntry(1)
        XCTAssertEqual(model.state(for: gw.id), .connected, "within-grace return must not flicker overlay")
        await gate.releaseAll()
        await fgTask.value

        XCTAssertEqual(fake.calls.filter { $0 == "appForegrounded" }.count, 1)
        XCTAssertEqual(fake.calls.filter { $0 == "connect \(gw.id)" }.count, dialsBefore)
        XCTAssertEqual(model.state(for: gw.id), .connected)

        // If the socket actually died during the grace (core reports Disconnected), return MUST
        // NOT lie Connected: it reconciles from core status and redials!
        fake.appForegroundedGate = nil
        fake.gatewayStatuses[gw.id] = .disconnected
        await model.enqueueAppForeground(keptAliveWithinGrace: true).value
        await model.waitForConnectSettled(gatewayId: gw.id)

        XCTAssertEqual(fake.calls.filter { $0 == "appForegrounded" }.count, 2)
        XCTAssertEqual(fake.calls.filter { $0 == "connect \(gw.id)" }.count, dialsBefore + 1)
        XCTAssertEqual(model.state(for: gw.id), .connected)
    }

    @MainActor
    func testQuietResumeReconcilesCoreConnectedDisconnectedAndSupersededForeground() async throws {
        let dir = try makeTempDir("quiet-resume")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gwAlive = p2pGateway("p2p-alive", name: "AliveBox")
        var gwDead = p2pGateway("p2p-dead", name: "DeadBox")
        gwDead.isActive = false
        try manager.addGateway(config: gwAlive)
        try manager.addGateway(config: gwDead)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        await model.start()
        XCTAssertEqual(model.state(for: gwAlive.id), .connected)
        XCTAssertEqual(model.state(for: gwDead.id), .connected)
        let aliveDialsBefore = fake.calls.filter { $0 == "connect \(gwAlive.id)" }.count
        let deadDialsBefore = fake.calls.filter { $0 == "connect \(gwDead.id)" }.count

        await model.suspendP2pInBackground()?.value
        XCTAssertTrue(model.isP2pSuspended)

        // Simulate gwAlive keeping its socket in core, while gwDead dropped to Disconnected.
        fake.gatewayStatuses[gwAlive.id] = .connected
        fake.gatewayStatuses[gwDead.id] = .disconnected

        // Supersede foreground #1 with foreground #2 while #1 is in appForegrounded(): neither
        // gateway may stay stuck on "Reconnecting…" after #2 finishes!
        let gate = StepGate()
        fake.appForegroundedGate = { @Sendable in await gate.enter() }
        let fg1 = model.enqueueAppForeground(keptAliveWithinGrace: false)
        await gate.waitForEntry(1)
        if case .reconnecting = model.state(for: gwAlive.id) {} else {
            XCTFail("expected calm .reconnecting while waking, got \(model.state(for: gwAlive.id))")
        }
        let fg2 = model.enqueueAppForeground(keptAliveWithinGrace: false)
        fake.appForegroundedGate = nil
        await gate.releaseAll()
        await fg1.value
        await fg2.value
        await model.waitForConnectSettled(gatewayId: gwDead.id)

        XCTAssertFalse(model.isP2pSuspended)
        XCTAssertEqual(model.state(for: gwAlive.id), .connected, "alive gateway must reconcile back to .connected even after superseded foreground")
        XCTAssertEqual(fake.calls.filter { $0 == "connect \(gwAlive.id)" }.count, aliveDialsBefore, "alive gateway must not be redialled")
        XCTAssertEqual(fake.calls.filter { $0 == "connect \(gwDead.id)" }.count, deadDialsBefore + 1, "disconnected gateway must NOT map to Connected — it must redial")
        XCTAssertEqual(model.state(for: gwDead.id), .connected)
    }

    @MainActor
    func testAReplayGapSeenWhileWakingResyncsOnceTheForegroundFindsTheCoreConnected() async throws {
        let dir = try makeTempDir("foreground-gap")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gw = p2pGateway("p2p-gap", name: "GapBox")
        try manager.addGateway(config: gw)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        await model.start()
        XCTAssertEqual(model.state(for: gw.id), .connected)
        let ref = SessionRef(gatewayId: gw.id, sessionId: "s1")
        model.openSession(gatewayId: gw.id, sessionId: "s1", profile: "default", title: nil)
        await eventually("history") { model.sessions[ref]?.historyLoaded == true }
        let resumesBefore = fake.calls("resumeSession \(gw.id) s1").count

        await model.suspendP2pInBackground()?.value
        fake.gatewayStatuses[gw.id] = .connected
        let gate = StepGate()
        fake.appForegroundedGate = { @Sendable in await gate.enter() }
        let foreground = model.enqueueAppForeground(keptAliveWithinGrace: false)
        await gate.waitForEntry(1)
        // The core redialled while waking; its replay lost the session's window. The app still
        // shows Reconnecting…, so the gap waits for the connection.
        model.apply(.session(ref, .replayGap))
        XCTAssertEqual(model.sessions[ref]?.needsResync, true)
        fake.appForegroundedGate = nil
        await gate.releaseAll()
        await foreground.value
        XCTAssertEqual(model.state(for: gw.id), .connected)
        // The core's own `.connected` lands after the foreground already showed it.
        model.apply(.connection(gatewayId: gw.id, status: .connected))

        await eventually("resync") { fake.calls("resumeSession \(gw.id) s1").count == resumesBefore + 1 }
        await eventually("fresh history") { model.sessions[ref]?.needsResync == false }
    }

    @MainActor
    func testAppStartDialsFocusedFirstWithoutBlockingHealthySecondaryBehindHangingFocused() async throws {
        let dir = try makeTempDir("focused-first-no-block")
        let manager = try MultiGatewayManager(configDir: dir.path)
        var secondary = p2pGateway("p2p-secondary", name: "Secondary")
        secondary.isActive = false
        var focused = p2pGateway("p2p-focused", name: "Focused")
        focused.isActive = true
        try manager.addGateway(config: secondary)
        try manager.addGateway(config: focused)

        let fake = FakeGatewayClient()
        let focusedGate = StepGate()
        fake.connectGateByGateway[focused.id] = { @Sendable in await focusedGate.enter() }
        fake.connectFailByGateway[focused.id] = HermesError.P2p(
            kind: .peerNotFound,
            message: "Server not reachable over P2P — it may be offline or UDP may be blocked."
        )

        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        let startTask = Task { await model.start() }
        await focusedGate.waitForEntry(1)

        // Healthy secondary MUST connect while unreachable focused gateway is still hanging!
        let deadline = ContinuousClock.now + .seconds(2)
        while model.state(for: secondary.id) != .connected && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(model.state(for: secondary.id), .connected, "healthy secondary must open without waiting for hanging focused gateway")

        await focusedGate.releaseAll()
        await startTask.value

        let connectCalls = fake.calls.filter { $0.hasPrefix("connect ") }
        XCTAssertEqual(connectCalls.first, "connect p2p-focused", "focused gateway must still start first")
        XCTAssertTrue(connectCalls.contains("connect p2p-secondary"))
        if case .failed(let msg) = model.state(for: focused.id) {
            XCTAssertTrue(msg.contains("Server not reachable"), "offline focused gateway failure must still surface: \(msg)")
        } else {
            XCTFail("expected .failed for unreachable focused gateway, got \(model.state(for: focused.id))")
        }
    }

    @MainActor
    func testRealFailuresStillSurfaceAndUnrelatedSuspendedTextIsNotMisclassified() async throws {
        let dir = try makeTempDir("real-failures")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gw = p2pGateway("p2p-real-err", name: "HomeBox")
        try manager.addGateway(config: gw)
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        // 1. Unpaired / revoked P2P device surfaces `.failed`.
        fake.fail["connect"] = HermesError.P2p(
            kind: .peerConnectionFailed,
            message: "Could not connect to server over P2P — this device may not be paired, or the network cannot connect."
        )
        await model.connect(gatewayId: gw.id, interactive: true)
        if case .failed(let msg) = model.state(for: gw.id) {
            XCTAssertTrue(msg.contains("not be paired"))
        } else {
            XCTFail("expected .failed for unpaired device, got \(model.state(for: gw.id))")
        }

        // 2. Unrelated error containing the English word "suspended" MUST NOT be misclassified as P2P suspend!
        fake.fail["connect"] = HermesError.Connection(message: "Account suspended by server administrator")
        await model.connect(gatewayId: gw.id, interactive: true)
        if case .failed(let msg) = model.state(for: gw.id) {
            XCTAssertTrue(msg.contains("Account suspended"))
        } else {
            XCTFail("unrelated 'suspended' string must still surface .failed, got \(model.state(for: gw.id))")
        }

        // 3. Only typed `HermesError.P2p(kind: .suspended, ...)` transitions calmly to `.reconnecting`.
        fake.fail["connect"] = HermesError.P2p(kind: .suspended, message: "P2P runtime is suspended.")
        await model.connect(gatewayId: gw.id, interactive: false)
        if case .reconnecting = model.state(for: gw.id) {} else {
            XCTFail("typed .suspended P2P error should hold calm .reconnecting, got \(model.state(for: gw.id))")
        }
    }

    @MainActor
    func testWakeDoesNotDuplicateConnectWhenCoreReportsReconnectingAfterSuspendedInitialDial() async throws {
        let dir = try makeTempDir("wake-no-dup-dial")
        let manager = try MultiGatewayManager(configDir: dir.path)
        let gwCoreOwned = p2pGateway("p2p-core-owned", name: "CoreOwned")
        var gwFailedAsleep = p2pGateway("p2p-failed-asleep", name: "FailedAsleep")
        gwFailedAsleep.isActive = false
        try manager.addGateway(config: gwCoreOwned)
        try manager.addGateway(config: gwFailedAsleep)

        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        // Initial connect suspends: core spawns reconnect_loop (status == .reconnecting) for
        // gwCoreOwned, while gwFailedAsleep failed while suspended so core reports .failed.
        await model.suspendP2pInBackground()?.value
        fake.connectFailByGateway[gwCoreOwned.id] = HermesError.P2p(kind: .suspended, message: "P2P runtime is suspended.")
        fake.connectFailByGateway[gwFailedAsleep.id] = HermesError.P2p(kind: .peerConnectionFailed, message: "socket dropped during sleep")
        await model.connect(gatewayId: gwCoreOwned.id, interactive: false)
        await model.connect(gatewayId: gwFailedAsleep.id, interactive: false)

        fake.connectFailByGateway.removeAll()
        fake.gatewayStatuses[gwCoreOwned.id] = .reconnecting(attempt: 0, delayMs: 0, message: "Paused while app is in background.")
        fake.gatewayStatuses[gwFailedAsleep.id] = .failed(message: "socket dropped during sleep")
        let coreOwnedDialsBefore = fake.calls.filter { $0 == "connect \(gwCoreOwned.id)" }.count
        let failedAsleepDialsBefore = fake.calls.filter { $0 == "connect \(gwFailedAsleep.id)" }.count

        // Wake: gwCoreOwned MUST NOT receive a duplicate connect() call (core's reconnect_loop owns it);
        // gwFailedAsleep (core .failed, masked as .reconnecting while asleep) DOES redial quietly!
        await model.enqueueAppForeground(keptAliveWithinGrace: false).value
        await model.waitForConnectSettled(gatewayId: gwFailedAsleep.id)

        XCTAssertEqual(
            fake.calls.filter { $0 == "connect \(gwCoreOwned.id)" }.count,
            coreOwnedDialsBefore,
            "wake must not call connect() when core already reports .reconnecting"
        )
        if case .reconnecting = model.state(for: gwCoreOwned.id) {} else {
            XCTFail("expected .reconnecting while core reconnect_loop runs, got \(model.state(for: gwCoreOwned.id))")
        }
        XCTAssertEqual(
            fake.calls.filter { $0 == "connect \(gwFailedAsleep.id)" }.count,
            failedAsleepDialsBefore + 1,
            "masked failure while asleep without core reconnect_loop must quietly redial on wake"
        )
        XCTAssertEqual(model.state(for: gwFailedAsleep.id), .connected)

        // Core's reconnect_loop completes and delivers .connected -> UI updates cleanly.
        model.apply(.connection(gatewayId: gwCoreOwned.id, status: .connected))
        XCTAssertEqual(model.state(for: gwCoreOwned.id), .connected)
    }

    @MainActor
    func testP2pDiagnosticsReportForwardsGatewayId() async throws {
        let dir = try makeTempDir("p2p-diag")
        let manager = try MultiGatewayManager.withP2pKeyStore(
            configDir: dir.path,
            p2pKeyStore: InMemorySecretStore()
        )
        let gw = p2pGateway("00263722-1111-2222-3333-444444444444", name: "Home 192.0.2.10:8443")
        try manager.addGateway(config: gw)

        let expected = "Hermes P2P Diagnostics [00263722]\nworklet=running nat=randomized:false,firewalled:true keepalive=open events=1"
        let fake = FakeGatewayClient()
        fake.p2pDiagnosticsReportByGateway[gw.id] = expected
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        let report = await model.p2pDiagnosticsReport(gatewayId: gw.id)
        XCTAssertEqual(report, expected)
        XCTAssertTrue(fake.calls.contains("p2pDiagnosticsReport \(gw.id)"))
    }

    @MainActor
    func testP2pDebugLogExportForwardsAppVersion() async throws {
        let dir = try makeTempDir("p2p-debug-log")
        let manager = try MultiGatewayManager.withP2pKeyStore(
            configDir: dir.path,
            p2pKeyStore: InMemorySecretStore()
        )
        let expected = "Hermes P2P Debug Log\nexported_at=2026-12-08T03:00:00.000Z app=ios 0.1.0 (6) core=0.1.0"
        let fake = FakeGatewayClient()
        fake.p2pDebugLogExportResult = expected
        let model = HermesAppModel(manager: manager, client: fake, defaults: defaults())
        defer { model.shutdown() }

        let exported = await model.p2pDebugLogExport(appVersion: "ios 0.1.0 (6)")
        XCTAssertEqual(exported, expected)
        XCTAssertTrue(fake.calls.contains("p2pDebugLogExport ios 0.1.0 (6)"))
    }
}
