import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class Batch8ProfilesTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var suiteName: String!
    private var defaults: UserDefaults!
    private var configDir: URL!

    override func setUp() async throws {
        fake = FakeGatewayClient()
        suiteName = "test.batch8.profiles.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-profiles-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: configDir, withIntermediateDirectories: true)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        try model.addGateway(GatewayConfig(
            id: "g1",
            name: "G1",
            endpoint: "ws://127.0.0.1:8642/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: true,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("g1 connected") { model.isConnected("g1") && model.sidebar["g1"] != nil }
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        if let configDir {
            try? FileManager.default.removeItem(at: configDir)
        }
        model = nil
        fake = nil
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<200 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("timed out waiting for \(what)")
    }

    func testLoadProfilesSelectsDefaultAndLoadsSoulAndSetupCommand() async throws {
        await model.loadSettingsProfiles(force: true)
        XCTAssertEqual(model.settings.profiles.profiles.map(\.name), ["default", "work"])
        XCTAssertEqual(model.settings.profiles.selectedProfile?.name, "default")
        XCTAssertEqual(model.settings.profiles.soulDraft, "# Default Soul")
        XCTAssertFalse(model.settings.profiles.isSoulDirty)
        XCTAssertEqual(model.settings.profiles.setupCommand, "hermes setup")

        await model.selectSettingsProfile("work")
        XCTAssertEqual(model.settings.profiles.soulDraft, "# Work Soul")
        XCTAssertEqual(model.settings.profiles.setupCommand, "work setup")

        model.settings.profiles.searchQuery = "work"
        XCTAssertEqual(model.settings.profiles.filteredProfiles.map(\.name), ["work"])
    }

    func testCreateRenameSoulDescriptionModelAutoDescribeAndExportImport() async throws {
        await model.loadSettingsProfiles(force: true)

        let created = await model.createSettingsProfile(ProfileRestCreateRequest(
            name: "ops-1",
            cloneFrom: "work",
            model: "claude-opus",
            provider: "anthropic",
            soul: "# Ops Soul",
            cloneConfig: true,
            noAlias: false
        ))
        XCTAssertTrue(created)
        XCTAssertEqual(model.settings.profiles.selectedProfile?.name, "ops-1")
        XCTAssertEqual(model.settings.profiles.soulDraft, "# Ops Soul")

        // Rename custom profile slug.
        let renamed = await model.renameSettingsProfile(name: "ops-1", newName: "ops_v2")
        XCTAssertTrue(renamed)
        XCTAssertEqual(model.settings.profiles.selectedProfile?.name, "ops_v2")
        XCTAssertEqual(model.settings.profiles.soulDraft, "# Ops Soul")

        // Rename `default` updates presentation displayName while canonical `name` remains "default".
        let defaultRenamed = await model.renameSettingsProfile(name: "default", newName: "Primary Bot")
        XCTAssertTrue(defaultRenamed)
        XCTAssertEqual(model.settings.profiles.selectedProfile?.name, "default")
        XCTAssertEqual(model.settings.profiles.selectedProfile?.displayName, "Primary Bot")

        // Update SOUL.md, description, model, and test auto-describe overwrite gating.
        await model.selectSettingsProfile("ops_v2")
        model.settings.profiles.soulDraft = "# Ops Updated"
        XCTAssertTrue(model.settings.profiles.isSoulDirty)
        await model.saveSettingsProfileSoul()
        XCTAssertFalse(model.settings.profiles.isSoulDirty)

        model.settings.profiles.descriptionDraft = "Manual notes"
        await model.saveSettingsProfileDescription()
        await model.autoDescribeSettingsProfile(overwrite: false)
        XCTAssertNotNil(model.settings.profiles.error)
        await model.autoDescribeSettingsProfile(overwrite: true)
        XCTAssertEqual(model.settings.profiles.selectedProfile?.description, "Auto summary for ops_v2")

        model.settings.profiles.providerDraft = "openai"
        model.settings.profiles.modelDraft = "gpt-5"
        await model.saveSettingsProfileModel()
        XCTAssertEqual(model.settings.profiles.selectedProfile?.model, "gpt-5")

        let exported = await model.exportSettingsProfile(name: "ops_v2", output: "/tmp/ops.tar.gz")
        XCTAssertEqual(exported?.archive, "/tmp/ops.tar.gz")
        let imported = await model.importSettingsProfile(archive: "/tmp/ops.tar.gz", name: "ops-3")
        XCTAssertTrue(imported)
        XCTAssertTrue(model.settings.profiles.profiles.contains { $0.name == "ops-3" })
    }

    func testDeleteProfileRequiresConfirmationAndForbidsDefault() async throws {
        await model.loadSettingsProfiles(force: true)
        let def = try XCTUnwrap(model.settings.profiles.profiles.first(where: \.isDefault))
        let work = try XCTUnwrap(model.settings.profiles.profiles.first { $0.name == "work" })

        model.requestDeleteSettingsProfile(def)
        XCTAssertNil(model.settings.profiles.pendingDelete)
        XCTAssertNotNil(model.settings.profiles.error)

        model.requestDeleteSettingsProfile(work)
        let pending = try XCTUnwrap(model.settings.profiles.pendingDelete)
        XCTAssertEqual(pending.name, "work")
        XCTAssertTrue(fake.calls("deleteProfile").isEmpty, "nothing is deleted before the user confirms")
        // The dialog clears `pendingDelete` as it closes, before the confirm Task runs.
        model.settings.profiles.pendingDelete = nil
        await model.confirmDeleteSettingsProfile(pending)
        XCTAssertEqual(fake.calls("deleteProfile"), ["deleteProfile g1 work"])
        XCTAssertFalse(model.settings.profiles.profiles.contains { $0.name == "work" })
    }

    private func listWorkInSidebar(as name: String = "work") async {
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil),
            ProfileSessions(profile: FakeGatewayClient.profile(name), sessions: [], error: nil),
        ]
        await model.refreshSidebar(gatewayId: "g1")
    }

    /// A deleted profile leaves the app: its tabs close, and the selection and Settings scope
    /// move to the gateway's default.
    func testDeletedProfileLeavesTabsSelectionAndSettingsScope() async throws {
        await listWorkInSidebar()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        model.newSession(gatewayId: "g1", profile: "work")
        model.selectProfile("work", gatewayId: "g1")
        await model.loadSettingsProfiles(force: true)
        let work = try XCTUnwrap(model.settings.profiles.profiles.first { $0.name == "work" })

        model.requestDeleteSettingsProfile(work)
        model.settings.profiles.pendingDelete = nil
        await model.confirmDeleteSettingsProfile(work)
        XCTAssertFalse(model.tabs.contains { $0.profile == "work" })
        XCTAssertEqual(model.selectedProfiles["g1"], "default")
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g1", profile: "default"))
    }

    /// A renamed profile's tabs (a session's too), open session, selection and Settings scope
    /// follow the new name, so later calls name a profile that exists.
    func testRenamedProfileMovesTabsSessionsSelectionAndSettingsScope() async throws {
        await listWorkInSidebar()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        model.openSession(gatewayId: "g1", sessionId: "s-work", profile: "work", title: "Work chat")
        model.newSession(gatewayId: "g1", profile: "work")
        model.selectProfile("work", gatewayId: "g1")
        await model.loadSettingsProfiles(force: true)

        fake.sidebarRows["g1"]?[1] = ProfileSessions(profile: FakeGatewayClient.profile("ops"), sessions: [], error: nil)
        let renamed = await model.renameSettingsProfile(name: "work", newName: "ops")
        XCTAssertTrue(renamed)
        XCTAssertEqual(model.tabs.filter { $0.gatewayId == "g1" && $0.profile != "default" }.map(\.profile), ["ops", "ops"])
        XCTAssertEqual(model.sessions[SessionRef(gatewayId: "g1", sessionId: "s-work")]?.profile, "ops")
        XCTAssertEqual(model.selectedProfiles["g1"], "ops")
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g1", profile: "ops"))
        XCTAssertEqual(model.settings.profiles.selectedProfile?.name, "ops")
    }

    /// Another save or a refresh keeps what the user is still editing (SOUL.md, model fields).
    func testUnsavedEditsSurviveAnotherSaveAndARefresh() async throws {
        await model.loadSettingsProfiles(force: true)
        await model.selectSettingsProfile("work")
        model.settings.profiles.soulDraft = "# Work Soul, edited"
        model.settings.profiles.modelDraft = "gpt-6"
        model.settings.profiles.descriptionDraft = "New notes"

        await model.saveSettingsProfileDescription()
        XCTAssertEqual(model.settings.profiles.selectedProfile?.description, "New notes")
        XCTAssertEqual(model.settings.profiles.descriptionDraft, "New notes")
        XCTAssertEqual(model.settings.profiles.soulDraft, "# Work Soul, edited")
        XCTAssertTrue(model.settings.profiles.isSoulDirty)
        XCTAssertEqual(model.settings.profiles.modelDraft, "gpt-6")

        await model.loadSettingsProfiles(force: true)
        XCTAssertEqual(model.settings.profiles.soulDraft, "# Work Soul, edited")
        XCTAssertEqual(model.settings.profiles.modelDraft, "gpt-6")
        XCTAssertEqual(model.settings.profiles.providerDraft, "openai", "an untouched field takes the gateway's value")
    }

    /// A write never moves to another gateway: with the Settings scope gone it fails instead.
    func testWritesRefuseAGatewayThatIsNoLongerConnected() async throws {
        await model.loadSettingsProfiles(force: true)
        let work = try XCTUnwrap(model.settings.profiles.profiles.first { $0.name == "work" })
        model.requestDeleteSettingsProfile(work)

        model.settings.scope = ProfileScope(gatewayId: "gone", profile: "default")
        model.settings.profiles.pendingDelete = nil
        await model.confirmDeleteSettingsProfile(work)
        await model.saveSettingsProfileDescription()
        let renamed = await model.renameSettingsProfile(name: "work", newName: "ops")
        XCTAssertFalse(renamed)
        XCTAssertTrue(fake.calls("deleteProfile").isEmpty, "\(fake.calls)")
        XCTAssertTrue(fake.calls("profileDescriptionSet").isEmpty)
        XCTAssertTrue(fake.calls("profileRename").isEmpty)
        XCTAssertEqual(model.settings.profiles.error, "This gateway is no longer connected.")
        XCTAssertEqual(model.settings.scope?.gatewayId, "gone")
    }

    func testStaleGatewayProfileResponseIsDiscardedOnScopeSwitch() async throws {
        try model.addGateway(GatewayConfig(
            id: "g2",
            name: "G2",
            endpoint: "ws://127.0.0.1:8643/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: false,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("g2 connected") { model.isConnected("g2") && model.sidebar["g2"] != nil }
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.settingsSlice3Delay = .milliseconds(80)

        let slowLoad = Task { await self.model.loadSettingsProfiles(force: true) }
        try? await Task.sleep(for: .milliseconds(15))
        fake.settingsSlice3Delay = nil
        model.selectSettingsScope(ProfileScope(gatewayId: "g2", profile: "default"))
        await model.loadSettingsProfiles(force: true)
        await slowLoad.value

        XCTAssertEqual(model.settings.scope?.gatewayId, "g2")
        XCTAssertEqual(model.settings.profiles.selectedProfile?.name, "default")
    }
}
