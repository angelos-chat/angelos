import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Settings ▸ SSH host keys (`HermesAppModel+SettingsHostKeys.swift`, Android's `SshHostKeysPane`):
/// the core's pinned keys, forgetting one once confirmed, and what a failed read or forget says.
@MainActor
final class SettingsHostKeysTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var configDir: URL!

    private let box = SshHostKey(host: "gpu-box", port: 2222, algorithm: "ssh-ed25519",
                                 fingerprintSha256: "SHA256:7nFzq9mZ0rK1n2b3c4d5e6f7g8h9i0j1k2l3m4n5o6p")
    private let lab = SshHostKey(host: "lab.example.org", port: 22, algorithm: "ecdsa-sha2-nistp256",
                                 fingerprintSha256: "SHA256:Qx0aLm3pT9vY2wB6cD8eF1gH4iJ7kL0mN3oP5qR8sT1")

    override func setUp() async throws {
        fake = FakeGatewayClient()
        suiteName = "test.settings.hostkeys.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-hostkeys-\(UUID().uuidString)")
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        try? FileManager.default.removeItem(at: configDir)
    }

    /// The row lists what the core pinned, in its order; forgetting one asks the core for that
    /// host and port only, then reads the list again.
    func testThePageListsThePinnedKeysAndForgettingOneReadsThemAgain() async {
        XCTAssertNil(model.settings.hostKeys.keys, "nothing read before the page shows")
        fake.sshHostKeys = [box, lab]
        model.loadSshHostKeys()
        XCTAssertEqual(model.settings.hostKeys.keys, [box, lab])
        XCTAssertEqual(model.settings.hostKeys.keys?.map(\.hostAndPort), ["gpu-box:2222", "lab.example.org:22"])
        XCTAssertNil(model.settings.hostKeys.error)

        XCTAssertTrue(model.forgetSshHostKey(box))
        XCTAssertEqual(fake.calls("forgetSshHostKey"), ["forgetSshHostKey gpu-box:2222"])
        XCTAssertEqual(model.settings.hostKeys.keys, [lab])
        XCTAssertEqual(fake.calls("listSshHostKeys").count, 2, "read again after the forget")
    }

    /// No pins is an empty list (the page's "No trusted SSH host keys yet"), not a load that never ends.
    func testNoPinnedKeysIsAnEmptyList() async {
        model.loadSshHostKeys()
        XCTAssertEqual(model.settings.hostKeys.keys, [])
        XCTAssertNil(model.settings.hostKeys.error)
    }

    /// A read that fails says why and keeps the list it had; the next good read clears it.
    func testAFailedReadSaysWhyAndKeepsTheList() async {
        fake.sshHostKeys = [box]
        model.loadSshHostKeys()
        fake.fail["listSshHostKeys"] = HermesError.Storage(message: "known hosts unreadable")
        model.loadSshHostKeys()
        XCTAssertEqual(model.settings.hostKeys.error, "Could not update stored settings: known hosts unreadable")
        XCTAssertEqual(model.settings.hostKeys.keys, [box])

        fake.fail["listSshHostKeys"] = nil
        model.loadSshHostKeys()
        XCTAssertNil(model.settings.hostKeys.error)
    }

    /// A forget the core refuses (a connection is saving that host's key) says why after the list
    /// is read again, and the key stays listed.
    func testAFailedForgetSaysWhyAndKeepsTheKey() async {
        fake.sshHostKeys = [box, lab]
        model.loadSshHostKeys()
        fake.fail["forgetSshHostKey"] = HermesError.Storage(message: "a connection is saving this host key")
        XCTAssertFalse(model.forgetSshHostKey(lab))
        XCTAssertEqual(model.settings.hostKeys.error, "Could not update stored settings: a connection is saving this host key")
        XCTAssertEqual(model.settings.hostKeys.keys, [box, lab])
        XCTAssertEqual(fake.calls("listSshHostKeys").count, 2)

        fake.fail["forgetSshHostKey"] = nil
        XCTAssertTrue(model.forgetSshHostKey(lab))
        XCTAssertNil(model.settings.hostKeys.error, "a forget that worked clears the old failure")
        XCTAssertEqual(model.settings.hostKeys.keys, [box])
    }

    /// The keys are this device's: the row opens with no gateway, and a Settings scope switch keeps
    /// them.
    func testTheKeysAreTheDevicesNotAGatewaysOrAProfiles() async {
        XCTAssertEqual(SettingsPageId.sshHostKeys.info.scope, .device)
        XCTAssertFalse(SettingsPageId.sshHostKeys.info.holdsSecrets)
        XCTAssertTrue(model.gateways.isEmpty)
        XCTAssertTrue(model.settingsRowEnabled(.sshHostKeys))
        XCTAssertNil(model.settingsRowValue(.sshHostKeys), "a count would need a read")

        fake.sshHostKeys = [box]
        model.loadSshHostKeys()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        XCTAssertEqual(model.settings.hostKeys.keys, [box])
    }
}
