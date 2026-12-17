import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// SSH gateways go through the core's own SSH client (`connectSsh`): its questions reach the owner
/// only from a connect they started, previews ride the core's SSH session, and the Keychain keeps
/// the secrets.
@MainActor
final class SshGatewayTests: XCTestCase {
    private var configDir: URL!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        var box = GatewayConfig(
            id: "box", name: "Box", endpoint: "", authToken: nil, operatorName: "ops", isActive: true,
            mode: "ssh", sshHost: "gpu-box", sshUser: "me", sshPort: 2222, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
        box.sshKeyId = "key-1"
        try manager.addGateway(config: box)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: manager, client: fake, defaults: UserDefaults(suiteName: UUID().uuidString)!)
    }

    override func tearDown() async throws {
        model.shutdown()
        try? FileManager.default.removeItem(at: configDir)
    }

    func testAnUnknownHostKeyIsAskedAboutAndTrustedOnTheNextTry() async {
        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:abc")]
        await model.connect(gatewayId: "box", interactive: true)
        XCTAssertEqual(model.sshPrompts["box"], .hostKeyUnknown(algorithm: "ssh-ed25519", fingerprint: "SHA256:abc"))
        XCTAssertEqual(model.state(for: "box"), .failed(message: "The SSH host key needs explicit verification. Reconnect to review it."))

        await model.answerSshPrompt(gatewayId: "box", answers: SshAnswers(acceptedFingerprint: "SHA256:abc"))
        XCTAssertNil(model.sshPrompts["box"])
        XCTAssertEqual(model.state(for: "box"), .connected)
        XCTAssertEqual(fake.calls("connectSsh"), ["connectSsh box", "connectSsh box"])
        XCTAssertEqual(fake.sshAnswers.last?.acceptedFingerprint, "SHA256:abc")
    }

    func testABackgroundConnectNeverAsks() async {
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-1")]
        await model.connect(gatewayId: "box")
        XCTAssertNil(model.sshPrompts["box"])
        XCTAssertEqual(model.state(for: "box"), .failed(message: "The SSH key needs its passphrase. Reconnect to unlock it."))

        // Returning to the app retries it, still without asking.
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-1")]
        model.connectIdleGateways()
        await eventually("retried") { self.fake.calls("connectSsh").count == 2 }
        XCTAssertNil(model.sshPrompts["box"])
    }

    func testAWrongPassphraseAsksAgainAndCancelLeavesTheGatewayFailed() async {
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-1"), .passphraseIncorrect(keyId: "key-1")]
        await model.connect(gatewayId: "box", interactive: true)
        XCTAssertEqual(model.sshPrompts["box"], .passphraseRequired(keyId: "key-1", incorrect: false))
        await model.answerSshPrompt(gatewayId: "box", answers: SshAnswers(passphrase: "nope", savePassphrase: true))
        XCTAssertEqual(model.sshPrompts["box"], .passphraseRequired(keyId: "key-1", incorrect: true))
        XCTAssertEqual(fake.sshAnswers.last?.passphrase, "nope")
        XCTAssertEqual(fake.sshAnswers.last?.savePassphrase, true)

        model.cancelSshPrompt(gatewayId: "box")
        XCTAssertNil(model.sshPrompts["box"])
        XCTAssertEqual(model.state(for: "box"), .failed(message: "The SSH key's passphrase was incorrect. Reconnect to unlock it."))
        // A gateway that was asked about and then left alone is retried quietly on return.
        model.connectIdleGateways()
        await eventually("retried") { self.fake.calls("connectSsh").count == 3 }
    }

    func testAChangedHostKeyIsForgottenThenReviewedAgain() async {
        fake.sshOutcomes = [
            .hostKeyChanged(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:new"),
            .hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:new"),
        ]
        await model.connect(gatewayId: "box", interactive: true)
        XCTAssertEqual(model.sshPrompts["box"], .hostKeyChanged(algorithm: "ssh-ed25519", fingerprint: "SHA256:new"))

        await model.forgetSshHostKeyAndReconnect(gatewayId: "box")
        XCTAssertEqual(fake.calls("forgetSshHostKey"), ["forgetSshHostKey gpu-box:2222"])
        XCTAssertEqual(model.sshPrompts["box"], .hostKeyUnknown(algorithm: "ssh-ed25519", fingerprint: "SHA256:new"))
    }

    func testAnSSHErrorClearsThePromptAndShowsTheCoresMessage() async {
        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:abc")]
        await model.connect(gatewayId: "box", interactive: true)
        fake.fail["connectSsh"] = .Connection(message: "host unreachable")
        await model.answerSshPrompt(gatewayId: "box", answers: SshAnswers(acceptedFingerprint: "SHA256:abc"))
        XCTAssertNil(model.sshPrompts["box"])
        XCTAssertEqual(model.state(for: "box"), .failed(message: "Connection failed: host unreachable"))
    }

    func testPreviewsShareOneForwardPerPortAndCloseWithTheSession() async throws {
        await model.connect(gatewayId: "box", interactive: true)
        let first = try await model.forwardPreviewPort(gatewayId: "box", remotePort: 5173)
        let again = try await model.forwardPreviewPort(gatewayId: "box", remotePort: 5173)
        XCTAssertEqual(first, again)
        XCTAssertEqual(fake.calls("forwardPreview"), ["forwardPreview box 5173"])

        model.releasePreviewPort(gatewayId: "box", remotePort: 5173)
        await eventually("released") { self.fake.calls("releasePreview") == ["releasePreview box 5173"] }

        // A dropped SSH session takes its forwards with it: the next preview opens a new one.
        _ = try await model.forwardPreviewPort(gatewayId: "box", remotePort: 3000)
        model.apply(.connection(gatewayId: "box", status: .reconnecting(attempt: 1, delayMs: 1000, message: "lost")))
        model.apply(.connection(gatewayId: "box", status: .connected))
        _ = try await model.forwardPreviewPort(gatewayId: "box", remotePort: 3000)
        XCTAssertEqual(fake.calls("forwardPreview").count, 3)
    }

    func testANewTokenReconnectsEvenWithTheSameSettings() async throws {
        await model.connect(gatewayId: "box", interactive: true)
        var box = try XCTUnwrap(model.gateway("box"))
        try model.updateGateway(box)
        XCTAssertEqual(fake.calls("disconnect"), [], "nothing changed")

        box.authToken = "fresh"
        try model.updateGateway(box)
        XCTAssertEqual(fake.calls("disconnect"), ["disconnect box"])
        await eventually("reconnected") { self.fake.calls("connectSsh").count == 2 }
    }

    func testSSHKeysGoThroughTheCore() async throws {
        XCTAssertEqual(try model.generateSshKey().keyId, "key-1")
        let imported = try await model.importSshKey(data: Data("-----BEGIN".utf8), passphrase: "pw")
        XCTAssertEqual(imported.keyId, "key-2")
        try model.deleteSshKey(keyId: "key-2")
        XCTAssertEqual(fake.calls.filter { $0.contains("SshKey") }, ["generateSshKey", "importSshKey 10 pw", "deleteSshKey key-2"])
    }

    func testRemovingOrReplacingSshKeyDeletesUnreferencedKeyOnly() async throws {
        // Add a second SSH gateway sharing `key-shared` with a third gateway.
        var g2 = GatewayConfig(
            id: "box2", name: "Box 2", endpoint: "", authToken: nil, operatorName: "ops", isActive: false,
            mode: "ssh", sshHost: "host-2", sshUser: "me", sshPort: 22, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
        g2.sshKeyId = "key-shared"
        var g3 = g2
        g3.id = "box3"
        g3.name = "Box 3"
        try model.addGateway(g2)
        try model.addGateway(g3)

        // Removing sole holder (`box` -> `key-1`) deletes `key-1`.
        try model.removeGateway(id: "box")
        XCTAssertEqual(fake.calls("deleteSshKey"), ["deleteSshKey key-1"])

        // Removing one of two holders of `key-shared` keeps `key-shared`.
        try model.removeGateway(id: "box2")
        XCTAssertEqual(fake.calls("deleteSshKey"), ["deleteSshKey key-1"])

        // Switching `box3` to `key-new` deletes the now-unreferenced `key-shared`.
        g3.sshKeyId = "key-new"
        try model.updateGateway(g3)
        XCTAssertEqual(fake.calls("deleteSshKey"), ["deleteSshKey key-1", "deleteSshKey key-shared"])

        // Removing `box3` deletes `key-new`.
        try model.removeGateway(id: "box3")
        XCTAssertEqual(fake.calls("deleteSshKey"), ["deleteSshKey key-1", "deleteSshKey key-shared", "deleteSshKey key-new"])
    }

    func testSshKeyImportNeedsPassphraseDetectsCoreErrors() async {
        XCTAssertTrue(HermesAppModel.sshKeyImportNeedsPassphrase(
            HermesError.InvalidConfig(message: "The imported SSH key requires its passphrase.")
        ))
        XCTAssertTrue(HermesAppModel.sshKeyImportNeedsPassphrase(
            HermesError.InvalidConfig(message: "The imported SSH key could not be unlocked with that passphrase.")
        ))
        XCTAssertFalse(HermesAppModel.sshKeyImportNeedsPassphrase(
            HermesError.InvalidConfig(message: "Unrecognized private key format.")
        ))
        XCTAssertFalse(HermesAppModel.sshKeyImportNeedsPassphrase(
            HermesError.Connection(message: "passphrase")
        ))
    }

    /// Exercises the real Rust core's `importSshKey` against a disposable encrypted Ed25519 key
    /// (passphrase `"unit-test-pass"`), confirming `sshKeyImportNeedsPassphrase` matches the real
    /// core errors and that unlocking succeeds without storing the passphrase.
    func testRealCoreImportSshKeyDetectsEncryptedKeyAndUnlocksWithPassphrase() async throws {
        final class MemoryStore: SecretStore, @unchecked Sendable {
            private let lock = NSLock()
            private var values: [String: Data] = [:]
            func read(name: String) throws -> Data? { lock.withLock { values[name] } }
            func write(name: String, value: Data) throws { lock.withLock { values[name] = value } }
            func delete(name: String) throws { _ = lock.withLock { values.removeValue(forKey: name) } }
            func keys() -> [String] { lock.withLock { Array(values.keys).sorted() } }
        }

        // Disposable test-only Ed25519 key encrypted with passphrase "unit-test-pass" (gitleaks:allow).
        let encryptedPem = """
        -----BEGIN OPENSSH PRIVATE KEY-----
        b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABDZe2/NRi
        GmHoN0FInnmQWsAAAABAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIPl57MJjEk9YdQ4f
        Y+6S1Kx77/AHMYXLHtRPBXF+WbWxAAAAoK67Sh70eukwdJNX9aIxy4RkqmOtpIytPkba4d
        fw0ICTU8e/7UROOLYfEpm4MnrAyLdVPUbdlxbddQFev6sOEssBh9bwE3nBQdp/MiUvlPY+
        HphqZTj/IcCqEVSH8WcDmCvljLYvTMoqSf23YdgCTRamEIWNYEFLbvnANRZz5x5riaBRbB
        KGGNwFnnr/YsASuht/lrcyuVMRhTb/7PMlaA8=
        -----END OPENSSH PRIVATE KEY-----
        """ // gitleaks:allow
        let keyData = Data(encryptedPem.utf8)
        let dir = configDir.appendingPathComponent("real-ssh-core")
        let store = MemoryStore()
        let manager = try MultiGatewayManager.withSecretStore(configDir: dir.path, secretStore: store)
        let realClient = HermesClient(manager: manager)
        let testDefaults = UserDefaults(suiteName: "ssh-real-core-\(UUID().uuidString)")!
        let realModel = HermesAppModel(manager: manager, client: realClient, defaults: testDefaults)
        defer { realModel.shutdown() }

        // 1. No passphrase -> real core error matched by sshKeyImportNeedsPassphrase.
        do {
            _ = try await realModel.importSshKey(data: keyData, passphrase: nil)
            XCTFail("encrypted key without passphrase must fail")
        } catch {
            XCTAssertTrue(HermesAppModel.sshKeyImportNeedsPassphrase(error), "unexpected real-core error: \(error)")
        }

        // 2. Wrong passphrase -> real core error matched by sshKeyImportNeedsPassphrase.
        do {
            _ = try await realModel.importSshKey(data: keyData, passphrase: "wrong-passphrase")
            XCTFail("encrypted key with wrong passphrase must fail")
        } catch {
            XCTAssertTrue(HermesAppModel.sshKeyImportNeedsPassphrase(error), "unexpected real-core error: \(error)")
        }

        // 3. Garbage input -> real core error NOT matched by sshKeyImportNeedsPassphrase.
        do {
            _ = try await realModel.importSshKey(data: Data("not a private key".utf8), passphrase: nil)
            XCTFail("invalid key data must fail")
        } catch {
            XCTAssertFalse(HermesAppModel.sshKeyImportNeedsPassphrase(error))
        }

        // 4. Correct passphrase -> imports key, returns public key, does not persist passphrase.
        let imported = try await realModel.importSshKey(data: keyData, passphrase: "unit-test-pass")
        XCTAssertFalse(imported.keyId.isEmpty)
        XCTAssertTrue(imported.publicKey.hasPrefix("ssh-ed25519 "))
        XCTAssertEqual(store.keys(), ["ssh-key/\(imported.keyId)"], "only the key (not its passphrase) is stored")

        try realModel.deleteSshKey(keyId: imported.keyId)
        XCTAssertEqual(store.keys(), [])
    }

    func testConnectIdleGatewaysCoalescesRapidCalls() async {
        // Call connectIdleGateways several times synchronously before any Task executes.
        for _ in 0..<5 {
            model.connectIdleGateways()
        }
        await eventually("single connect attempt") { self.model.state(for: "box") == .connected }
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(fake.calls("connectSsh").count, 1)
    }

    #if canImport(Security)
    func testTheKeychainStoreRoundTripsAndKeepsTokensOutOfTheRegistry() throws {
        let service = "tech.route.angelos.tests.\(UUID().uuidString)"
        let store = KeychainSecretStore(service: service)
        defer {
            try? store.delete(name: "a")
            try? store.delete(name: "gateway-token/g1")
        }
        XCTAssertNil(try store.read(name: "a"))
        try store.write(name: "a", value: Data("one".utf8))
        try store.write(name: "a", value: Data("two".utf8))
        XCTAssertEqual(try store.read(name: "a"), Data("two".utf8))
        try store.delete(name: "a")
        try store.delete(name: "a")
        XCTAssertNil(try store.read(name: "a"))

        let dir = configDir.appendingPathComponent("store")
        let manager = try MultiGatewayManager.withSecretStore(configDir: dir.path, secretStore: store)
        try manager.addGateway(config: GatewayConfig(
            id: "g1", name: "G1", endpoint: "ws://127.0.0.1:1/api/ws", authToken: "s3cret", operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        XCTAssertEqual(try store.read(name: "gateway-token/g1"), Data("s3cret".utf8))
        let registry = try String(contentsOf: dir.appendingPathComponent("gateways.json"), encoding: .utf8)
        XCTAssertFalse(registry.contains("s3cret"), registry)
        XCTAssertEqual(manager.listGateways().first?.hasAuthToken, true)
    }
    #endif

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }
}
