import XCTest
import HermesCore
@testable import Angelos

@MainActor
final class Batch8ModelsProvidersTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var configDir: URL!

    override func setUp() async throws {
        fake = FakeGatewayClient()
        suiteName = "test.batch8.models.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-batch8-models-\(UUID().uuidString)")
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        try model.addGateway(GatewayConfig(
            id: "g1",
            name: "Primary",
            endpoint: "wss://gw.example/api/ws",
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
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<80 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(25))
        }
        XCTFail("timed out waiting for \(what)")
    }

    func testExpensiveModelConfirmationStaleAuxNoticeAndAuxResetConfirm() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsModels(force: true)

        let auxOk = await model.assignAuxiliaryModel(
            task: "vision",
            provider: "anthropic",
            model: "claude-sonnet-4",
            reasoningEffort: .set(level: "high")
        )
        XCTAssertTrue(auxOk)
        XCTAssertEqual(
            model.settings.models.auxiliary?.value?.tasks.first(where: { $0.task == "vision" })?.reasoningEffort,
            "high"
        )

        // Flagged expensive model pauses for user confirmation instead of auto-confirming.
        let paused = await model.assignMainModel(provider: "openai", model: "gpt-5-pro")
        XCTAssertFalse(paused)
        XCTAssertEqual(model.settings.models.expensiveConfirmation?.request.model, "gpt-5-pro")
        XCTAssertEqual(model.settings.models.info?.value?.model, "claude-sonnet-4")

        // The dialog clears the pending confirmation as it closes, before the confirm Task runs.
        let pending = try XCTUnwrap(model.settings.models.expensiveConfirmation)
        model.settings.models.expensiveConfirmation = nil
        let confirmed = await model.confirmExpensiveMainModel(pending)
        XCTAssertTrue(confirmed)
        XCTAssertEqual(fake.modelSetRequests.last?.confirmExpensiveModel, true)
        XCTAssertNil(model.settings.models.expensiveConfirmation)
        XCTAssertEqual(model.settings.models.info?.value?.model, "gpt-5-pro")
        XCTAssertEqual(model.settings.models.staleAuxNotice.map(\.task), ["vision"])

        model.requestResetAllAuxiliary()
        XCTAssertTrue(model.settings.models.resetAuxConfirmation)
        // The dialog clears its flag as it closes; the reset reads no pending value, so it still runs.
        model.settings.models.resetAuxConfirmation = false
        let resetOk = await model.confirmResetAllAuxiliary()
        XCTAssertTrue(resetOk)
        XCTAssertTrue(model.settings.models.staleAuxNotice.isEmpty)
    }

    func testMoaValidationRejectsPartialSlotBeforeSendingWrite() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsModels(force: true)
        XCTAssertTrue(model.settings.models.canSaveMoa)

        model.updateMoaDraft { cfg in
            cfg.presets[0].referenceModels[0].model = ""
        }
        XCTAssertFalse(model.settings.models.canSaveMoa)
        let moaSavesBefore = fake.calls("modelMoaSave").count
        let rejected = await model.saveMoaDraft()
        XCTAssertFalse(rejected)
        XCTAssertEqual(fake.calls("modelMoaSave").count, moaSavesBefore)
        XCTAssertNotNil(model.settings.models.error)

        model.updateMoaDraft { cfg in
            cfg.presets[0].referenceModels[0].model = "claude-sonnet-4"
        }
        let saved = await model.saveMoaDraft()
        XCTAssertTrue(saved)
        XCTAssertTrue(fake.calls.contains("modelMoaSave g1/default"))
    }

    func testOAuthOpensSafeBrowserPollsCancelsAndConfirmsDisconnect() async throws {
        var openedUrls: [URL] = []
        model.openInBrowser = { openedUrls.append($0) }
        XCTAssertFalse(model.openValidatedExternalUrl("javascript:alert(1)"))
        XCTAssertFalse(model.openValidatedExternalUrl("file:///etc/passwd"))
        XCTAssertTrue(openedUrls.isEmpty)

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsProviders(force: true)
        let nous = try XCTUnwrap(model.settings.providers.oauthProviders?.value?.first { $0.id == "nous" })
        XCTAssertFalse(nous.status.loggedIn)

        await model.startOAuthSignIn(provider: nous, pollIntervalOverride: .milliseconds(20))
        XCTAssertEqual(openedUrls.map(\.absoluteString), ["https://auth.example.com/device/nous"])

        await eventually("nous oauth completed") {
            model.settings.providers.oauthProviders?.value?.first(where: { $0.id == "nous" })?.status.loggedIn == true
        }
        XCTAssertNil(model.settings.providers.activeOAuth)

        XCTAssertEqual(model.settings.providers.notice, "Signed in to Nous Portal.")

        let updatedNous = try XCTUnwrap(model.settings.providers.oauthProviders?.value?.first { $0.id == "nous" })
        model.requestDisconnectOAuth(updatedNous)
        XCTAssertEqual(model.settings.providers.pendingOAuthDisconnect?.id, "nous")
        let pending = try XCTUnwrap(model.settings.providers.pendingOAuthDisconnect)
        model.settings.providers.pendingOAuthDisconnect = nil
        let disconnected = await model.confirmDisconnectOAuth(pending)
        XCTAssertTrue(disconnected)
        XCTAssertEqual(
            model.settings.providers.oauthProviders?.value?.first(where: { $0.id == "nous" })?.status.loggedIn,
            false
        )
    }

    func testEnvSecretsStayTransientNeverPersistedAndStaleScopeLoadIsDropped() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsKeys(force: true)

        // Masked preview write is refused.
        let maskedRejected = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "«redacted:sk-s...9999»")
        XCTAssertFalse(maskedRejected)
        XCTAssertNotNil(model.settings.providers.error)

        // Reveal keeps secret ONLY in transient memory, never UserDefaults.
        await model.revealEnvSecret(key: "OPENAI_API_KEY")
        XCTAssertEqual(model.settings.providers.revealedSecrets["OPENAI_API_KEY"], "sk-seed-openai-secret-9999")
        let persistedBlob = String(describing: defaults.dictionaryRepresentation())
        XCTAssertFalse(persistedBlob.contains("sk-seed-openai-secret-9999"))

        // Navigating away from .keys clears revealed secrets.
        model.openSettingsPane(.models)
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)

        // Delay `default` load and switch to a custom scope mid-flight -> stale response discarded.
        fake.settingsSlice2Delay = .milliseconds(120)
        let firstTask = Task { await model.loadSettingsKeys(force: true) }
        try? await Task.sleep(for: .milliseconds(15))
        fake.settingsSlice2Delay = nil
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await firstTask.value
        XCTAssertNil(model.settings.providers.envEntries)
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)

        await model.loadSettingsKeys(force: true)
        let openai = try XCTUnwrap(model.settings.providers.envEntries?.value?.first)
        model.requestDeleteEnvVar(openai)
        model.settings.providers.pendingEnvDelete = nil
        let deleted = await model.confirmDeleteEnvVar(openai)
        XCTAssertTrue(deleted)
        // `work` is not a connected scope here, so the load above fell back to `default`.
        XCTAssertEqual(fake.calls("envDelete"), ["envDelete g1/default OPENAI_API_KEY"])
    }

    func testCustomEndpointValidateUpsertActivateAndDeleteConfirmation() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsProviders(force: true)

        let req = CustomEndpointUpsertRequest(
            id: "vllm-box",
            name: "Local vLLM",
            baseUrl: "http://127.0.0.1:8000/v1",
            model: "qwen3-32b",
            apiKey: "sk-custom-vllm-secret",
            apiMode: "chat_completions",
            contextLength: 32768,
            discoverModels: true,
            makeDefault: false,
            models: ["qwen3-32b"],
            modelDetails: []
        )
        let probe = await model.validateCustomEndpoint(req)
        XCTAssertEqual(probe?.ok, true)
        let savedEp = await model.saveCustomEndpoint(req)
        XCTAssertTrue(savedEp)
        let activatedEp = await model.activateCustomEndpoint(id: "vllm-box")
        XCTAssertTrue(activatedEp)
        XCTAssertEqual(model.settings.models.info?.value?.provider, "custom:vllm-box")

        let ep = try XCTUnwrap(model.settings.providers.customEndpoints?.value?.first { $0.id == "vllm-box" })
        model.requestDeleteCustomEndpoint(ep)
        model.settings.providers.pendingEndpointDelete = nil
        let deletedEp = await model.confirmDeleteCustomEndpoint(ep)
        XCTAssertTrue(deletedEp)
        XCTAssertTrue(model.settings.providers.customEndpoints?.value?.isEmpty == true)
    }

    func testOAuthEndsOnDeniedAndCancelNamesTheSessionProfile() async throws {
        model.openInBrowser = { _ in }
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsProviders(force: true)
        let nous = try XCTUnwrap(model.settings.providers.oauthProviders?.value?.first { $0.id == "nous" })

        // `denied` ends the sign-in with a message instead of polling until the loop gives up.
        fake.oauthPollOutcome = ["nous": "denied"]
        await model.startOAuthSignIn(provider: nous, pollIntervalOverride: .milliseconds(20))
        await eventually("denied sign-in ended") { model.settings.providers.activeOAuth == nil }
        XCTAssertEqual(model.settings.providers.error, "Sign-in to Nous Portal did not finish: denied")
        XCTAssertEqual(fake.calls("oauthPoll").count, 2)
        XCTAssertNil(model.settings.providers.notice)

        // Cancel names the profile the session started with; the fake refuses any other (as
        // upstream does with 400), and the error would show in the banner.
        fake.oauthPollOutcome = [:]
        model.settings.providers.error = nil
        await model.startOAuthSignIn(provider: nous, pollIntervalOverride: .seconds(30))
        XCTAssertNotNil(model.settings.providers.activeOAuth)
        await model.cancelActiveOAuth()
        XCTAssertEqual(fake.calls("oauthCancel"), ["oauthCancel g1/default sess-nous"])
        XCTAssertNil(model.settings.providers.error)
        XCTAssertNil(model.settings.providers.activeOAuth)
    }

    func testModelsPartsLoadIndependentlyOnAnOlderGateway() async throws {
        fake.fail["modelMoa"] = .Unavailable(message: "This gateway is too old to load Mixture-of-Agents presets.")
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsModels(force: true)

        XCTAssertEqual(model.settings.models.info?.value?.model, "claude-sonnet-4")
        XCTAssertNotNil(model.settings.models.options?.value)
        XCTAssertNotNil(model.settings.models.auxiliary?.value)
        XCTAssertEqual(model.settings.models.moa?.error, "This gateway is too old to load Mixture-of-Agents presets.")
        XCTAssertNil(model.settings.models.moaDraft)
        XCTAssertNil(model.settings.models.error, "only the MoA section shows the failure")
    }

    func testAssignmentsToUserDefinedProviderCarryItsEndpoint() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        let saved = await model.saveCustomEndpoint(CustomEndpointUpsertRequest(
            id: "vllm-box", name: "Local vLLM", baseUrl: "http://127.0.0.1:8000/v1", model: "qwen3-32b",
            apiKey: nil, apiMode: "", contextLength: nil, discoverModels: true, makeDefault: false,
            models: ["qwen3-32b"], modelDetails: []
        ))
        XCTAssertTrue(saved)
        await model.loadSettingsModels(force: true)

        let auxOk = await model.assignAuxiliaryModel(task: "vision", provider: "custom:vllm-box", model: "qwen3-32b")
        XCTAssertTrue(auxOk)
        XCTAssertEqual(fake.modelSetRequests.last?.baseUrl, "http://127.0.0.1:8000/v1")
        XCTAssertEqual(
            model.settings.models.auxiliary?.value?.tasks.first(where: { $0.task == "vision" })?.baseUrl,
            "http://127.0.0.1:8000/v1"
        )
        let mainOk = await model.assignMainModel(provider: "custom:vllm-box", model: "qwen3-32b")
        XCTAssertTrue(mainOk)
        XCTAssertEqual(fake.modelSetRequests.last?.baseUrl, "http://127.0.0.1:8000/v1")

        // A built-in provider without an endpoint sends none.
        _ = await model.assignAuxiliaryModel(task: "compression", provider: "openai", model: "gpt-5-mini")
        XCTAssertEqual(fake.modelSetRequests.last?.baseUrl, "")
    }

    func testMoaSlotEditsIgnoreStaleIndexesAndKeepMoaOff() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsModels(force: true)
        XCTAssertEqual(model.settings.models.moaDraft?.activePreset, "")
        XCTAssertEqual(model.settings.models.moaDraft?.presets.first?.referenceModels.count, 1)

        // A deleted row's field can still read and commit with its old index: no crash, no change.
        model.removeMoaReference(at: 0)
        XCTAssertNil(model.moaReference(at: 0))
        model.updateMoaReference(at: 0) { $0.model = "late commit" }
        model.removeMoaReference(at: 0)
        model.removeMoaReference(at: 5)
        XCTAssertEqual(model.settings.models.moaDraft?.presets.first?.referenceModels.count, 0)

        model.addMoaReference(MoaModelSlot(provider: "openai", model: "gpt-5"))
        model.updateMoaReference(at: 0) { $0.model = "gpt-5-mini" }
        XCTAssertEqual(model.moaReference(at: 0)?.model, "gpt-5-mini")
        let saved = await model.saveMoaDraft()
        XCTAssertTrue(saved)
        XCTAssertEqual(model.settings.models.moa?.value?.activePreset, "", "saving does not turn MoA on")
    }

    func testCustomEndpointFormDefaultsToAutoDetectAndDropsTheKeyOnSubmit() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsProviders(force: true)
        XCTAssertEqual(model.settings.providers.endpointDraft.apiMode, "")

        model.settings.providers.endpointDraft.name = "Box"
        model.settings.providers.endpointDraft.baseUrl = "https://llm.internal/v1"
        model.settings.providers.endpointDraft.model = "m"
        model.settings.providers.endpointDraft.apiKey = "sk-box-secret"
        model.settings.providers.endpointDraft.apiMode = "codex_responses"
        let probe = await model.validateCustomEndpoint(model.settings.providers.endpointDraft.request)
        XCTAssertEqual(probe?.ok, true)
        let saved = await model.saveCustomEndpointDraft()
        XCTAssertTrue(saved)
        XCTAssertEqual(model.settings.providers.customEndpoints?.value?.first?.apiMode, "codex_responses")
        XCTAssertEqual(model.settings.providers.endpointDraft, CustomEndpointDraft())

        // A failed save still drops the key from the draft (Owner Decision 3).
        fake.fail["customEndpointUpsert"] = .Rpc(code: 500, message: "boom")
        model.settings.providers.endpointDraft.name = "Box"
        model.settings.providers.endpointDraft.baseUrl = "https://llm.internal/v1"
        model.settings.providers.endpointDraft.apiKey = "sk-box-secret"
        let failed = await model.saveCustomEndpointDraft()
        XCTAssertFalse(failed)
        XCTAssertEqual(model.settings.providers.endpointDraft.apiKey, "")
        XCTAssertEqual(model.settings.providers.endpointDraft.name, "Box")
    }

    func testSecretDraftsClearOnScopeSwitchPaneLeaveAndClose() async throws {
        func fillDrafts() {
            model.settings.providers.endpointDraft.name = "Box"
            model.settings.providers.endpointDraft.apiKey = "sk-endpoint"
            model.settings.providers.pkceCode = "code-1"
            model.settings.providers.editingEnvKey = "OPENAI_API_KEY"
            model.settings.providers.editingEnvValue = "sk-env"
            model.settings.providers.customEnvKey = "MY_TOKEN"
            model.settings.providers.customEnvValue = "sk-custom"
        }
        func assertCleared(_ what: String, line: UInt = #line) {
            let p = model.settings.providers
            XCTAssertEqual(p.endpointDraft, CustomEndpointDraft(), what, line: line)
            XCTAssertEqual(p.pkceCode, "", what, line: line)
            XCTAssertNil(p.editingEnvKey, what, line: line)
            XCTAssertEqual(p.editingEnvValue, "", what, line: line)
            XCTAssertEqual(p.customEnvKey, "", what, line: line)
            XCTAssertEqual(p.customEnvValue, "", what, line: line)
        }
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))

        fillDrafts()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        assertCleared("scope switch")

        fillDrafts()
        model.openSettingsPane(.providers)
        XCTAssertEqual(model.settings.providers.endpointDraft.apiKey, "sk-endpoint", "the Providers pane keeps its own drafts")
        XCTAssertEqual(model.settings.providers.editingEnvValue, "", "leaving Keys clears its drafts")
        model.openSettingsPane(.models)
        assertCleared("pane leave")

        fillDrafts()
        model.handleSettingsClosed()
        assertCleared("Settings closed")
    }

    func testWritesNeverFollowAScopeSwitch() async throws {
        // The selected gateway is not connected: a write fails instead of moving to g1.
        model.selectSettingsScope(ProfileScope(gatewayId: "gone", profile: "default"))
        let ok = await model.assignMainModel(provider: "openai", model: "gpt-5")
        XCTAssertFalse(ok)
        let saved = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "sk-new")
        XCTAssertFalse(saved)
        XCTAssertEqual(model.settings.scope?.gatewayId, "gone")
        XCTAssertTrue(fake.calls("settingsModelSet").isEmpty)
        XCTAssertTrue(fake.calls("envSet").isEmpty)
    }
}
