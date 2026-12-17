import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class Batch8MemoryDelegationTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var suiteName: String!
    private var defaults: UserDefaults!
    private var configDir: URL!
    private var openedUrls: [URL] = []

    override func setUp() async throws {
        fake = FakeGatewayClient()
        openedUrls = []
        suiteName = "test.batch8.memorydelegation.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-memdel-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: configDir, withIntermediateDirectories: true)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        model.openInBrowser = { [weak self] url in
            self?.openedUrls.append(url)
        }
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
        await eventually("g1 connected") { self.model.isConnected("g1") && self.model.sidebar["g1"] != nil }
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

    func testMemoryProviderSwitchResetConfirmationAndSecretWipe() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMemory(force: true)

        let initial = try XCTUnwrap(model.settings.memory.status?.value)
        XCTAssertEqual(initial.memoryBytes, 4096)
        XCTAssertEqual(initial.providers.map(\.name), ["honcho", "mem0"])

        let switched = await model.selectMemoryProvider("honcho")
        XCTAssertTrue(switched)
        XCTAssertEqual(model.settings.memory.status?.value?.active, "honcho")

        let cfg = try XCTUnwrap(model.settings.memory.providerConfig?.value)
        let secretField = try XCTUnwrap(cfg.fields.first(where: { $0.key == "api_key" }))
        XCTAssertTrue(secretField.isSet)
        XCTAssertEqual(secretField.value, "")

        XCTAssertTrue(model.openMemoryProviderDocs())
        XCTAssertEqual(openedUrls.last?.absoluteString, "https://docs.example.com/memory/honcho")

        // Write-only secret replacement is wiped immediately upon save (`Owner Decision 3`).
        model.settings.memory.providerNonSecretDrafts["workspace_id"] = "prod-ws"
        model.settings.memory.providerSecretDrafts["api_key"] = "hnc_live_secret_value_123"
        let saved = await model.saveMemoryProviderConfig()
        XCTAssertTrue(saved)
        XCTAssertTrue(model.settings.memory.providerSecretDrafts.isEmpty)
        XCTAssertEqual(
            fake.fakeMemorySubmittedValues.first(where: { $0.key == "api_key" })?.value,
            "hnc_live_secret_value_123"
        )
        XCTAssertFalse(fake.calls.contains(where: { $0.contains("hnc_live_secret_value_123") }))

        // Navigating away from `.memory` clears any unsaved secret input (`Owner Decision 3`).
        model.settings.memory.providerSecretDrafts["api_key"] = "hnc_unsaved_temp_secret"
        model.handleSettingsPaneChanged(.delegation)
        XCTAssertTrue(model.settings.memory.providerSecretDrafts.isEmpty)

        // Reset built-in memory files must be confirmed before hitting gateway (`Owner Decision 2`).
        let callsBeforeReset = fake.calls.count
        model.requestMemoryReset(.memory)
        XCTAssertEqual(model.settings.memory.pendingResetTarget, .memory)
        XCTAssertEqual(fake.calls.count, callsBeforeReset)

        // The dialog clears the pending target as it closes; the button hands it over.
        let resetTarget = model.settings.memory.pendingResetTarget
        model.settings.memory.pendingResetTarget = nil
        await model.confirmMemoryReset(resetTarget)
        XCTAssertNil(model.settings.memory.pendingResetTarget)
        XCTAssertTrue(fake.calls.contains("memoryReset g1 memory"))
        XCTAssertEqual(model.settings.memory.status?.value?.memoryBytes, 0)
        XCTAssertEqual(model.settings.memory.status?.value?.userBytes, 1024)
        XCTAssertTrue(model.settings.memory.notice?.contains("MEMORY.md") == true)
    }

    func testMemoryOAuthPollingCuratorToggleAndOldGatewayUnavailable() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMemory(force: true)

        fake.setFakeMemoryOAuthSequence([
            MemoryProviderOAuthStatus(connected: false, state: "pending", auth: nil, detail: "Waiting"),
            MemoryProviderOAuthStatus(connected: true, state: "connected", auth: "oauth", detail: "Linked"),
        ], provider: "honcho")
        await model.startMemoryProviderOAuth(provider: "honcho", pollIntervalOverride: .milliseconds(5))
        await eventually("honcho memory oauth connected") {
            self.model.settings.memory.providerOAuth["honcho"]??.connected == true
        }
        XCTAssertNil(model.settings.memory.activeOAuthProvider)

        await model.setCuratorPaused(true)
        XCTAssertEqual(model.settings.memory.curator?.value?.paused, true)
        await model.runCuratorNow()
        XCTAssertTrue(model.settings.memory.notice?.contains("4242") == true)
        XCTAssertNotNil(model.settings.memory.curator?.value?.lastRunAt)

        fake.setFakeMemoryMissingRoute(true)
        await model.loadSettingsMemory(force: true)
        XCTAssertTrue(model.settings.memory.error?.contains("too old") == true)
    }

    func testDelegationValidationRenamePreservesPreviewAndConfirmDelete() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsDelegation(force: true)

        XCTAssertEqual(model.settings.delegation.routing?.value?.configured, "builtin")
        XCTAssertEqual(model.settings.delegation.liveStatus?.value?.paused, false)

        let backendChanged = await model.selectDelegationBackend("crew")
        XCTAssertTrue(backendChanged)
        XCTAssertEqual(model.settings.delegation.routing?.value?.configured, "crew")

        await model.setDelegationPaused(true)
        XCTAssertEqual(model.settings.delegation.liveStatus?.value?.paused, true)

        // Invalid model route fails local validation without sending a write request.
        let callsBeforeInvalid = fake.calls.count
        model.beginCreateDelegationModelRoute()
        let invalidSaved = await model.saveDelegationModelRouteDraft(DelegationModelRouteDraft.newEmpty())
        XCTAssertFalse(invalidSaved)
        XCTAssertNotNil(model.settings.delegation.error)
        XCTAssertEqual(fake.calls.count, callsBeforeInvalid)
        model.dismissDelegationModelRouteEditor()

        // Renaming an existing route without entering a new API key preserves preview, extra JSON, and default pointer.
        let existing = try XCTUnwrap(model.settings.delegation.routing?.value?.modelOptions.first)
        model.beginEditDelegationModelRoute(existing)
        var renamedDraft = try XCTUnwrap(model.settings.delegation.editingRoute)
        renamedDraft.name = "turbo-worker"
        let renameSaved = await model.saveDelegationModelRouteDraft(renamedDraft)
        XCTAssertTrue(renameSaved)
        XCTAssertNil(model.settings.delegation.editingRoute)

        let updatedRouting = try XCTUnwrap(model.settings.delegation.routing?.value)
        XCTAssertEqual(updatedRouting.modelDefault, "turbo-worker")
        let turbo = try XCTUnwrap(updatedRouting.modelOptions.first(where: { $0.name == "turbo-worker" }))
        XCTAssertEqual(turbo.apiKeyPreview, "sk-••••99")
        XCTAssertEqual(turbo.preservedExtraJson, "{\"plugin_flag\":true}")

        // Adding a new route with a write-only API key wipes draft key and returns redacted preview only.
        model.beginCreateDelegationModelRoute()
        var addedDraft = DelegationModelRouteDraft.newEmpty()
        addedDraft.name = "deep-reasoner"
        addedDraft.description = "Deep reasoning route"
        addedDraft.provider = "anthropic"
        addedDraft.model = "claude-sonnet-4"
        addedDraft.newApiKey = "sk-brandnew-42"
        let addedSaved = await model.saveDelegationModelRouteDraft(addedDraft)
        XCTAssertTrue(addedSaved)
        XCTAssertNil(model.settings.delegation.editingRoute)
        let addedRoute = try XCTUnwrap(model.settings.delegation.routing?.value?.modelOptions.first(where: { $0.name == "deep-reasoner" }))
        XCTAssertEqual(addedRoute.apiKeyPreview, "sk-••••42")
        XCTAssertNil(addedRoute.newApiKey)

        // Delete requires confirmation (`Owner Decision 2`).
        let countBeforeDelete = fake.calls.count
        model.requestDeleteDelegationModelRoute("turbo-worker")
        XCTAssertEqual(fake.calls.count, countBeforeDelete)
        let routeName = model.settings.delegation.pendingDeleteModelRouteName
        model.settings.delegation.pendingDeleteModelRouteName = nil
        await model.confirmDeleteDelegationModelRoute(routeName)
        XCTAssertTrue(fake.calls.dropFirst(countBeforeDelete).contains { $0.hasPrefix("delegationSaveModelMap") })
        XCTAssertFalse(model.settings.delegation.routing?.value?.modelOptions.contains(where: { $0.name == "turbo-worker" }) == true)
        XCTAssertNil(model.settings.delegation.routing?.value?.modelDefault)

        // Profile routes: add reviewer, confirm removing researcher, persist.
        model.addDelegationProfileRouteDraft(name: "reviewer", description: "Code reviewer")
        model.requestRemoveDelegationProfileRoute("researcher")
        XCTAssertEqual(model.settings.delegation.profileRoutesDraft.map(\.name), ["researcher", "reviewer"])
        model.confirmRemoveDelegationProfileRoute()
        model.setDelegationProfileDefaultDraft("reviewer")
        let profileSaved = await model.saveDelegationProfileRoutes()
        XCTAssertTrue(profileSaved)
        XCTAssertEqual(model.settings.delegation.routing?.value?.profileRoutes.map(\.name), ["reviewer"])
        XCTAssertEqual(model.settings.delegation.routing?.value?.profileDefault, "reviewer")
    }

    func testMemorySaveSendsOnlyEditsAndSaysItActivates() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMemory(force: true)
        await model.openMemoryProviderConfig(name: "honcho")
        XCTAssertEqual(model.settings.memory.status?.value?.active, "")
        // The gateway activates any provider whose config is saved, so the button says so.
        XCTAssertTrue(model.settings.memory.saveActivatesProvider)

        // Nothing changed, and a blank secret keeps the stored one: no write at all.
        model.settings.memory.providerSecretDrafts["api_key"] = "   "
        let callsBefore = fake.calls.count
        let savedNothing = await model.saveMemoryProviderConfig()
        XCTAssertFalse(savedNothing)
        XCTAssertEqual(fake.calls.count, callsBefore)

        // Only the secret changed, so `workspace_id` (still its default) is not pinned.
        model.settings.memory.providerSecretDrafts["api_key"] = "hnc_rotated_secret"
        let saved = await model.saveMemoryProviderConfig()
        XCTAssertTrue(saved)
        XCTAssertEqual(fake.fakeMemorySubmittedValues.map(\.key), ["api_key"])
        XCTAssertEqual(model.settings.memory.status?.value?.active, "honcho")
        XCTAssertTrue(model.settings.memory.notice?.contains("active memory provider") == true)
        XCTAssertFalse(model.settings.memory.saveActivatesProvider)

        // Clearing a field sends just that key, blank, so the gateway falls back to the default.
        model.settings.memory.providerNonSecretDrafts["workspace_id"] = ""
        _ = await model.saveMemoryProviderConfig()
        XCTAssertEqual(fake.fakeMemorySubmittedValues, [MemoryProviderConfigValue(key: "workspace_id", value: "")])
    }

    func testUnrelatedActionsKeepProviderAndRouteDrafts() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMemory(force: true)
        _ = await model.selectMemoryProvider("honcho")
        XCTAssertEqual(model.settings.memory.providerConfig?.value?.name, "honcho")
        model.settings.memory.providerNonSecretDrafts["workspace_id"] = "edited-ws"
        model.settings.memory.providerSecretDrafts["api_key"] = "hnc_typed_not_saved"

        await model.setCuratorPaused(true)
        await model.runCuratorNow()
        await model.loadSettingsMemory(force: true)
        XCTAssertEqual(model.settings.memory.providerNonSecretDrafts["workspace_id"], "edited-ws")
        XCTAssertEqual(model.settings.memory.providerSecretDrafts["api_key"], "hnc_typed_not_saved")

        // Activating another provider keeps the open panel and its edits.
        _ = await model.selectMemoryProvider("mem0")
        XCTAssertEqual(model.settings.memory.providerConfig?.value?.name, "honcho")
        XCTAssertEqual(model.settings.memory.providerNonSecretDrafts["workspace_id"], "edited-ws")

        // Opening another provider starts clean.
        await model.openMemoryProviderConfig(name: "mem0")
        XCTAssertEqual(model.settings.memory.providerNonSecretDrafts["workspace_id"], "main-ws")
        XCTAssertTrue(model.settings.memory.providerSecretDrafts.isEmpty)

        await model.loadSettingsDelegation(force: true)
        model.addDelegationProfileRouteDraft(name: "reviewer", description: "Code reviewer")
        _ = await model.selectDelegationBackend("crew")
        await model.setDelegationPaused(true)
        await model.loadSettingsDelegation(force: true)
        XCTAssertEqual(model.settings.delegation.profileRoutesDraft.map(\.name), ["researcher", "reviewer"])
        XCTAssertTrue(model.settings.delegation.profileRoutesDirty)

        // A scope switch drops them.
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "alt"))
        XCTAssertTrue(model.settings.delegation.profileRoutesDraft.isEmpty)
        XCTAssertTrue(model.settings.memory.providerNonSecretDrafts.isEmpty)
    }

    func testMemoryOAuthWithStoredApiKeyWaitsForTheFlow() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMemory(force: true)
        _ = await model.selectMemoryProvider("honcho")

        // With an API key stored, `connected` is true while consent is still pending.
        fake.setFakeMemoryOAuthStart(MemoryProviderOAuthStatus(connected: true, state: "pending", auth: "apikey", detail: ""))
        fake.setFakeMemoryOAuthSequence([
            MemoryProviderOAuthStatus(connected: true, state: "pending", auth: "apikey", detail: ""),
            MemoryProviderOAuthStatus(connected: true, state: "error", auth: "apikey", detail: "Consent denied"),
        ], provider: "honcho")
        await model.startMemoryProviderOAuth(provider: "honcho", pollIntervalOverride: .milliseconds(5))
        XCTAssertEqual(model.settings.memory.activeOAuthProvider, "honcho")
        XCTAssertNil(model.settings.memory.notice)

        await eventually("memory oauth reports the flow's error") {
            self.model.settings.memory.error == "Consent denied"
        }
        XCTAssertNil(model.settings.memory.activeOAuthProvider)
        XCTAssertNil(model.settings.memory.notice)
    }

    func testConfirmedWritesNeverMoveToAnotherScope() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMemory(force: true)
        await model.loadSettingsDelegation(force: true)
        model.requestMemoryReset(.all)
        let target = model.settings.memory.pendingResetTarget
        model.requestDeleteDelegationModelRoute("fast-worker")
        let route = model.settings.delegation.pendingDeleteModelRouteName

        // The confirmed scope drops out before the click lands; the writes must not switch.
        let gone = ProfileScope(gatewayId: "gone", profile: "default")
        model.settings.scope = gone
        let callsBefore = fake.calls.count
        await model.confirmMemoryReset(target)
        await model.confirmDeleteDelegationModelRoute(route)
        await model.setCuratorPaused(true)
        XCTAssertEqual(model.settings.scope, gone)
        let writes = fake.calls.dropFirst(callsBefore).filter {
            $0.hasPrefix("memoryReset") || $0.hasPrefix("delegationSaveModelMap") || $0.hasPrefix("curatorSetPaused")
        }
        XCTAssertTrue(writes.isEmpty, "writes moved scope: \(writes)")
    }

    func testStaleScopeDiscardsInFlightMemoryAndDelegationResponses() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.settingsSlice5Delay = .milliseconds(60)

        let slowMemTask = Task { await self.model.loadSettingsMemory(force: true) }
        let slowDelTask = Task { await self.model.loadSettingsDelegation(force: true) }
        try await Task.sleep(for: .milliseconds(10))

        // Switch profile scope while requests are still in flight.
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "alt"))
        await slowMemTask.value
        await slowDelTask.value

        XCTAssertNil(model.settings.memory.status)
        XCTAssertNil(model.settings.delegation.routing)
        fake.settingsSlice5Delay = nil
    }

    private func eventually(_ message: String, timeout: Duration = .seconds(3), _ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + timeout
        while ContinuousClock.now < deadline {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(15))
        }
        XCTFail("Timed out waiting for: \(message)")
    }
}
