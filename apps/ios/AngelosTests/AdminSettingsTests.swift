import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// I10 on the phone (`HermesAppModel+Admin.swift`): the rows Settings shows, the scope helpers,
/// secret hygiene as panes come and go, the timed reveal, the Keys and Providers drafts, the
/// configuration's values, import and export, and the Profiles, Cron, Delegation and Billing helpers.
@MainActor
final class AdminSettingsTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var configDir: URL!
    private var scratch: URL!

    override func setUp() async throws {
        fake = FakeGatewayClient()
        suiteName = "test.admin.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-admin-\(UUID().uuidString)")
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-admin-files-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        try model.addGateway(Self.gateway("g1", name: "Primary", active: true))
        await eventually("g1 connected") { model.isConnected("g1") && model.sidebar["g1"] != nil }
    }

    override func tearDown() async throws {
        model.adminPaneLeft()
        model.stopFollowingLiveCronRuns()
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        try? FileManager.default.removeItem(at: configDir)
        try? FileManager.default.removeItem(at: scratch)
    }

    private static func gateway(_ id: String, name: String, active: Bool) -> GatewayConfig {
        GatewayConfig(
            id: id,
            name: name,
            endpoint: "wss://\(id).example/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: active,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        )
    }

    private static func profiles(_ names: String...) -> [ProfileSessions] {
        names.map { ProfileSessions(profile: FakeGatewayClient.profile($0), sessions: [], error: nil) }
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<120 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(25))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func useDefaultScope() {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
    }

    private func write(_ data: Data, named name: String) throws -> URL {
        let url = scratch.appendingPathComponent(name)
        try data.write(to: url)
        return url
    }

    // MARK: - Rows

    /// Every gateway-profile pane opens on one of the tree's pages (Providers & keys holds two,
    /// Configuration the eight sections); voice and wake word and the pet have no screen here.
    func testEveryBatch8PaneHasExactlyOnePage() async {
        let shown = SettingsHome.available.flatMap(\.panes)
        XCTAssertEqual(shown.count, Set(shown).count, "no pane shows twice")
        let noScreen: Set<SettingsPaneId> = [.voiceWake, .pet]
        XCTAssertEqual(Set(shown), Set(SettingsPaneId.allCases).subtracting(noScreen))
        XCTAssertEqual(SettingsPageId.configuration.panes, SettingsPaneId.configPanes)
        XCTAssertEqual(SettingsPageId.configuration.title, "Configuration")
        XCTAssertEqual(SettingsPageId.scheduledJobs.title, SettingsPaneId.cronManage.label)
    }

    /// The home's scoped headings name the profile the panes act on, and rows show what this
    /// device already knows.
    func testTheHomeNamesTheScopeAndTheDevicesOwnValues() async {
        XCTAssertEqual(model.settingsScopeHeader, "Primary / default")
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        await eventually("g1 profiles") { model.sidebar["g1"]?.count == 2 }
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        XCTAssertEqual(model.settingsScopeHeader, "Primary / work")

        XCTAssertEqual(model.settingsRowValue(.gateways), "Primary")
        XCTAssertNil(model.settingsRowValue(.trustedSites), "no site trusted yet")
        model.trustLinkSite("example.com")
        XCTAssertEqual(model.settingsRowValue(.trustedSites), "1")
        model.notificationPreferences.enabled = false
        XCTAssertEqual(model.settingsRowValue(.notifications), "Off")
        model.notificationPreferences.enabled = true
        XCTAssertEqual(model.settingsRowValue(.notifications), "On")
        XCTAssertEqual(model.settingsRowValue(.botRelay), "Off", "the relay is off until chosen")
        XCTAssertNil(model.settingsRowValue(.models), "a gateway read would be needed")

        // Connected: every row opens.
        for page in SettingsHome.available {
            XCTAssertTrue(model.settingsRowEnabled(page), "\(page)")
        }
    }

    func testPanesThatHoldSecretsAreCovered() async {
        let covered = Set(SettingsPaneId.allCases.filter(\.holdsSecrets))
        XCTAssertEqual(covered, [.providers, .keys, .memory, .delegation, .messaging, .webhooks, .vault, .billing])
    }

    // MARK: - Scope

    func testGatewayChoiceKeepsTheProfileByNameElseTakesTheFirst() async throws {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        fake.sidebarRows["g2"] = Self.profiles("ops", "work")
        await model.refreshSidebar(gatewayId: "g1")
        try model.addGateway(Self.gateway("g2", name: "Second", active: false))
        await eventually("g2 connected") { model.isConnected("g2") && model.sidebar["g2"]?.count == 2 }
        await eventually("g1 profiles") { model.sidebar["g1"]?.count == 2 }

        XCTAssertEqual(model.settingsGatewayOptions, [
            AdminGatewayOption(id: "g1", name: "Primary"),
            AdminGatewayOption(id: "g2", name: "Second"),
        ])

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        model.selectSettingsGateway("g2")
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g2", profile: "work"))

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.selectSettingsGateway("g2")
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g2", profile: "ops"))

        // The same gateway, or one that isn't connected, changes nothing (no drafts dropped).
        let generation = model.settingsTasks.generation
        model.selectSettingsGateway("g2")
        model.selectSettingsGateway("gone")
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g2", profile: "ops"))
        XCTAssertEqual(model.settingsTasks.generation, generation)
    }

    func testAPaneShownSettlesItsScopeAndSelection() async {
        XCTAssertNil(model.settings.scope)
        model.adminPaneShown(.models)
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g1", profile: "default"))
        XCTAssertEqual(model.settings.selectedPane, .models)
    }

    func testDisconnectedScopeStaysPinnedUntilTheUserChoosesAnother() async throws {
        try model.addGateway(Self.gateway("g2", name: "Second", active: false))
        await eventually("g2 connected") { model.isConnected("g2") }
        useDefaultScope()
        let target = try XCTUnwrap(model.adminSettingsTarget)
        XCTAssertTrue(model.isCurrentAdminTarget(target))

        model.disconnect(gatewayId: "g1")
        await model.loadSettingsKeys(force: true)
        await model.loadSettingsProfiles(force: true)
        XCTAssertEqual(model.settings.scope, target.scope)
        XCTAssertFalse(model.isCurrentAdminTarget(target))
        XCTAssertTrue(fake.calls("envList g2").isEmpty)
        XCTAssertTrue(fake.calls("profilesListRest g2").isEmpty)

        model.selectSettingsGateway("g2")
        XCTAssertEqual(model.settings.scope?.gatewayId, "g2")
        XCTAssertTrue(model.isCurrentAdminTarget(model.adminSettingsTarget))
        XCTAssertFalse(model.isCurrentAdminTarget(target))
    }

    func testReadFallbackStaysOnTheSameGatewayAndInvalidatesTheOldTarget() async throws {
        try model.addGateway(Self.gateway("g2", name: "Second", active: false))
        await eventually("g2 connected") { model.isConnected("g2") }
        let missing = ProfileScope(gatewayId: "g2", profile: "missing")
        model.selectSettingsScope(missing)
        let target = try XCTUnwrap(model.adminSettingsTarget)

        await model.revealEnvSecret(key: "OPENAI_API_KEY")
        await model.beginPlanChange(tierId: "starter")
        XCTAssertEqual(model.settings.scope, missing)
        XCTAssertTrue(fake.calls("envReveal").isEmpty)
        XCTAssertTrue(fake.calls("subscriptionPreview").isEmpty)

        await model.loadSettingsKeys(force: true)
        XCTAssertEqual(model.settings.scope, ProfileScope(gatewayId: "g2", profile: "default"))
        XCTAssertEqual(fake.calls("envList"), ["envList g2/default"])
        XCTAssertFalse(model.isCurrentAdminTarget(target))
        XCTAssertTrue(model.isCurrentAdminTarget(model.adminSettingsTarget))
    }

    func testAnActionStagedBeforeSwitchingAwayAndBackIsStale() async throws {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        useDefaultScope()
        let target = try XCTUnwrap(model.adminSettingsTarget)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        useDefaultScope()
        XCTAssertEqual(model.settings.scope, target.scope)
        XCTAssertFalse(model.isCurrentAdminTarget(target))
    }

    // MARK: - Secret hygiene

    private func fillEverySecret() {
        model.settings.providers.endpointDraft.apiKey = "sk-endpoint"
        model.settings.providers.pkceCode = "pkce-code"
        model.settings.providers.editingEnvKey = "OPENAI_API_KEY"
        model.settings.providers.editingEnvValue = "sk-env"
        model.settings.providers.customEnvValue = "sk-custom"
        model.settings.providers.revealedSecrets["OPENAI_API_KEY"] = "sk-revealed"
        model.settings.memory.providerSecretDrafts["api_key"] = "sk-memory"
        model.settings.delegation.editingRoute = .newEmpty()
        model.settings.delegation.editingRoute?.newApiKey = "sk-delegation"
        model.settings.messaging.edits["telegram"] = ["TELEGRAM_BOT_TOKEN": "123:abc"]
        model.settings.webhooks.createdSecret = WebhookCreatedSecretReveal(name: "gh", url: "https://gw/hook", secret: "whsec")
        model.settings.vault.addPassword = "vault-pw"
        model.settings.vault.isAddFormPresented = true
    }

    func testShowingAPaneClearsTheOtherPanesSecretsAndLeavingItClearsAll() async {
        useDefaultScope()
        fillEverySecret()
        model.adminPaneShown(.keys)
        XCTAssertEqual(model.settings.providers.editingEnvValue, "sk-env", "Keys keeps its own drafts")
        XCTAssertEqual(model.settings.providers.revealedSecrets["OPENAI_API_KEY"], "sk-revealed")
        XCTAssertEqual(model.settings.providers.endpointDraft.apiKey, "")
        XCTAssertEqual(model.settings.providers.pkceCode, "")
        XCTAssertTrue(model.settings.memory.providerSecretDrafts.isEmpty)
        XCTAssertNil(model.settings.delegation.editingRoute)
        XCTAssertTrue(model.settings.messaging.edits.isEmpty)
        XCTAssertNil(model.settings.webhooks.createdSecret)
        XCTAssertEqual(model.settings.vault.addPassword, "")
        XCTAssertFalse(model.settings.vault.isAddFormPresented)

        fillEverySecret()
        model.adminPaneLeft()
        XCTAssertNil(model.settings.providers.editingEnvKey)
        XCTAssertEqual(model.settings.providers.editingEnvValue, "")
        XCTAssertEqual(model.settings.providers.customEnvValue, "")
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)
        XCTAssertEqual(model.settings.providers.endpointDraft.apiKey, "")
        XCTAssertEqual(model.settings.providers.pkceCode, "")
        XCTAssertTrue(model.settings.memory.providerSecretDrafts.isEmpty)
        XCTAssertNil(model.settings.delegation.editingRoute)
        XCTAssertTrue(model.settings.messaging.edits.isEmpty)
        XCTAssertNil(model.settings.webhooks.createdSecret)
        XCTAssertEqual(model.settings.vault.addPassword, "")
    }

    func testLeavingTheForegroundMasksRevealedKeysButKeepsTypedDrafts() async {
        useDefaultScope()
        model.settings.providers.revealedSecrets["OPENAI_API_KEY"] = "sk-revealed"
        model.settings.providers.editingEnvKey = "OPENAI_API_KEY"
        model.settings.providers.editingEnvValue = "sk-half-typed"
        model.adminAppLeftForeground()
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)
        XCTAssertEqual(model.settings.providers.editingEnvValue, "sk-half-typed")
    }

    // MARK: - Timed reveal

    func testARevealedKeyIsMaskedAgainAfterItsTimeout() async throws {
        useDefaultScope()
        let saved = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "sk-timed-1")
        XCTAssertTrue(saved)

        await model.revealEnvSecretForAWhile(key: "OPENAI_API_KEY", timeout: .milliseconds(60))
        XCTAssertEqual(model.settings.providers.revealedSecrets["OPENAI_API_KEY"], "sk-timed-1")
        await eventually("masked again") { model.settings.providers.revealedSecrets["OPENAI_API_KEY"] == nil }
        XCTAssertTrue(model.adminTasks.revealTimeouts.isEmpty)
    }

    func testRevealingAgainRestartsTheTimerAndHideCancelsIt() async throws {
        useDefaultScope()
        _ = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "sk-timed-2")

        await model.revealEnvSecretForAWhile(key: "OPENAI_API_KEY", timeout: .milliseconds(150))
        try await Task.sleep(for: .milliseconds(100))
        await model.revealEnvSecretForAWhile(key: "OPENAI_API_KEY", timeout: .milliseconds(400))
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(model.settings.providers.revealedSecrets["OPENAI_API_KEY"], "sk-timed-2",
                       "the first timer was cancelled by the second reveal")

        model.hideRevealedEnvSecret(key: "OPENAI_API_KEY")
        XCTAssertNil(model.settings.providers.revealedSecrets["OPENAI_API_KEY"])
        XCTAssertTrue(model.adminTasks.revealTimeouts.isEmpty)
    }

    func testLeavingThePaneCancelsRevealTimers() async throws {
        useDefaultScope()
        _ = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "sk-timed-3")
        await model.revealEnvSecretForAWhile(key: "OPENAI_API_KEY", timeout: .seconds(30))
        XCTAssertEqual(model.adminTasks.revealTimeouts.count, 1)
        model.adminPaneLeft()
        XCTAssertTrue(model.adminTasks.revealTimeouts.isEmpty)
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)
    }

    func testRevealThatFinishesInTheBackgroundDoesNotUnmaskTheKey() async {
        useDefaultScope()
        _ = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "sk-delayed")
        fake.settingsSlice2Delay = .milliseconds(300)
        let reveal = Task { await model.revealEnvSecretForAWhile(key: "OPENAI_API_KEY") }
        await eventually("reveal started") { !fake.calls("envReveal").isEmpty }

        model.adminAppLeftForeground()
        await reveal.value
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)
        XCTAssertTrue(model.adminTasks.revealTimeouts.isEmpty)
        XCTAssertNil(model.settings.providers.revealBusyKey)
    }

    func testSwitchingScopeCancelsExistingRevealTimers() async {
        useDefaultScope()
        _ = await model.saveEnvVar(key: "OPENAI_API_KEY", value: "sk-switch")
        await model.revealEnvSecretForAWhile(key: "OPENAI_API_KEY")
        XCTAssertFalse(model.adminTasks.revealTimeouts.isEmpty)

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        XCTAssertTrue(model.settings.providers.revealedSecrets.isEmpty)
        XCTAssertTrue(model.adminTasks.revealTimeouts.isEmpty)
    }

    // MARK: - Keys drafts

    func testEditingAKeyClearsWhatWasTypedOnToggleAndAsItIsSent() async throws {
        useDefaultScope()
        await model.loadSettingsKeys(force: true)
        let entry = try XCTUnwrap(model.settings.providers.envEntries?.value?.first { $0.key == "OPENAI_API_KEY" })

        model.toggleEditingEnv(entry.key)
        XCTAssertEqual(model.settings.providers.editingEnvKey, entry.key)
        model.settings.providers.editingEnvValue = "sk-draft"
        model.toggleEditingEnv(entry.key)
        XCTAssertNil(model.settings.providers.editingEnvKey)
        XCTAssertEqual(model.settings.providers.editingEnvValue, "")

        // Nothing typed: nothing sent.
        model.toggleEditingEnv(entry.key)
        let empty = await model.submitEditingEnv(entry)
        XCTAssertFalse(empty)
        XCTAssertTrue(fake.calls("envSet").isEmpty)

        model.settings.providers.editingEnvValue = "sk-new-key"
        let saved = await model.submitEditingEnv(entry)
        XCTAssertTrue(saved)
        XCTAssertEqual(fake.calls("envSet"), ["envSet g1/default OPENAI_API_KEY"])
        XCTAssertEqual(model.settings.providers.editingEnvValue, "")
        XCTAssertNil(model.settings.providers.editingEnvKey, "a saved row closes")

        // A refused save still drops the value; the row stays open to try again.
        fake.fail["envSet"] = .Rpc(code: 500, message: "boom")
        model.toggleEditingEnv(entry.key)
        model.settings.providers.editingEnvValue = "sk-refused"
        let refused = await model.submitEditingEnv(entry)
        XCTAssertFalse(refused)
        XCTAssertEqual(model.settings.providers.editingEnvValue, "")
        XCTAssertEqual(model.settings.providers.editingEnvKey, entry.key)
        XCTAssertNotNil(model.settings.providers.error)

        model.cancelEditingEnv()
        XCTAssertNil(model.settings.providers.editingEnvKey)
    }

    func testValidatingTheOpenRowSendsWhatWasTypedAndKeepsIt() async throws {
        useDefaultScope()
        await model.validateEditingEnv(key: "OPENAI_API_KEY")
        XCTAssertTrue(fake.calls("providerValidate").isEmpty, "nothing typed, nothing checked")

        model.toggleEditingEnv("OPENAI_API_KEY")
        model.settings.providers.editingEnvValue = "sk-check"
        await model.validateEditingEnv(key: "OPENAI_API_KEY")
        XCTAssertEqual(fake.calls("providerValidate"), ["providerValidate g1 OPENAI_API_KEY"])
        XCTAssertEqual(model.settings.providers.providerValidation?.ok, true)
        XCTAssertEqual(model.settings.providers.editingEnvValue, "sk-check")
    }

    func testTheCustomVariableFormTrimsItsNameAndDropsItsValueAsItIsSent() async throws {
        useDefaultScope()
        model.settings.providers.customEnvKey = "  MY_TOKEN "
        model.settings.providers.customEnvValue = "secret-value"
        let saved = await model.submitCustomEnv()
        XCTAssertTrue(saved)
        XCTAssertEqual(fake.calls("envSet"), ["envSet g1/default MY_TOKEN"])
        XCTAssertEqual(model.settings.providers.customEnvKey, "")
        XCTAssertEqual(model.settings.providers.customEnvValue, "")

        fake.fail["envSet"] = .Rpc(code: 500, message: "boom")
        model.settings.providers.customEnvKey = "MY_TOKEN"
        model.settings.providers.customEnvValue = "again"
        let refused = await model.submitCustomEnv()
        XCTAssertFalse(refused)
        XCTAssertEqual(model.settings.providers.customEnvKey, "MY_TOKEN", "the name stays to try again")
        XCTAssertEqual(model.settings.providers.customEnvValue, "")

        model.cancelCustomEnv()
        XCTAssertEqual(model.settings.providers.customEnvKey, "")
    }

    // MARK: - Providers & OAuth

    func testACliManagedSignInShowsItsCommandAndIsNeverDisconnectedHere() async throws {
        useDefaultScope()
        await model.loadSettingsProviders(force: true)
        let providers = try XCTUnwrap(model.settings.providers.oauthProviders?.value)
        let external = try XCTUnwrap(providers.first { $0.id == "anthropic" })
        let nous = try XCTUnwrap(providers.first { $0.id == "nous" })

        let manual = try XCTUnwrap(model.requestOAuthDisconnect(external))
        XCTAssertEqual(manual.providerName, "Claude Code (External)")
        XCTAssertEqual(manual.command, "claude logout")
        XCTAssertEqual(manual.hint, "Disconnect via Claude CLI")
        XCTAssertNil(model.settings.providers.pendingOAuthDisconnect, "nothing is staged to disconnect")

        XCTAssertNil(model.requestOAuthDisconnect(nous))
        XCTAssertEqual(model.settings.providers.pendingOAuthDisconnect?.id, "nous")

        // Without a disconnect command, an external sign-in points at its own command.
        var cliOnly = external
        cliOnly.disconnectCommand = nil
        cliOnly.disconnectHint = ""
        cliOnly.cliCommand = "x auth login"
        XCTAssertEqual(ManualOAuthDisconnect(cliOnly)?.command, "x auth login")
        XCTAssertNil(ManualOAuthDisconnect(cliOnly)?.hint)
        var noCommand = cliOnly
        noCommand.flow = "device_code"
        XCTAssertNotNil(ManualOAuthDisconnect(noCommand))
        XCTAssertNil(ManualOAuthDisconnect(noCommand)?.command)
        XCTAssertNil(ManualOAuthDisconnect(nous), "Hermes disconnects its own sign-ins")
    }

    func testEachProviderRowOffersSignInDisconnectOrNothing() async throws {
        useDefaultScope()
        await model.loadSettingsProviders(force: true)
        let providers = try XCTUnwrap(model.settings.providers.oauthProviders?.value)
        let nous = try XCTUnwrap(providers.first { $0.id == "nous" })
        let external = try XCTUnwrap(providers.first { $0.id == "anthropic" })

        XCTAssertEqual(nous.adminAction, .signIn)
        var signedIn = nous
        signedIn.status.loggedIn = true
        XCTAssertEqual(signedIn.adminAction, .disconnect)
        XCTAssertEqual(external.adminAction, .disconnect)
        var signedOutExternal = external
        signedOutExternal.status.loggedIn = false
        XCTAssertEqual(signedOutExternal.adminAction, .external)
    }

    func testThePastedCodeIsTrimmedSentOnceAndDropped() async throws {
        var opened: [URL] = []
        model.openInBrowser = { opened.append($0) }
        XCTAssertFalse(model.reopenOAuthBrowser(), "no sign-in under way")

        useDefaultScope()
        await model.loadSettingsProviders(force: true)
        let pkce = try XCTUnwrap(model.settings.providers.oauthProviders?.value?.first { $0.id == "claude-pkce" })
        await model.startOAuthSignIn(provider: pkce, pollIntervalOverride: .seconds(30))
        XCTAssertEqual(model.settings.providers.activeOAuth?.session.flow, "pkce")
        XCTAssertTrue(model.reopenOAuthBrowser())
        XCTAssertEqual(opened.count, 2)
        XCTAssertEqual(opened.last?.absoluteString, "https://console.anthropic.com/oauth/authorize?state=1")

        model.settings.providers.pkceCode = "   "
        let blank = await model.submitPkceCode()
        XCTAssertFalse(blank)
        XCTAssertTrue(fake.calls("oauthSubmit").isEmpty)

        model.settings.providers.pkceCode = "  code-1\n"
        let submitted = await model.submitPkceCode()
        XCTAssertTrue(submitted)
        XCTAssertEqual(model.settings.providers.pkceCode, "")
        XCTAssertEqual(fake.calls("oauthSubmit"), ["oauthSubmit g1/default claude-pkce sess-pkce"])
        XCTAssertNil(model.settings.providers.activeOAuth)
    }

    func testNousFreeTierReadsTheHandOff() async throws {
        useDefaultScope()
        await model.loadSettingsProviders(force: true)
        XCTAssertEqual(model.nousFreeTier, true)
        model.settings.providers.nousHandoffJson = "{}"
        XCTAssertNil(model.nousFreeTier)
        model.settings.providers.nousHandoffJson = "not json"
        XCTAssertNil(model.nousFreeTier)
    }

    func testTheEndpointFormStartsAndEndsWithoutTheLastProbe() async {
        let probe = CustomEndpointValidationOutcome(ok: true, reachable: true, message: "Reachable", models: [], modelDetails: [],
                                                    transportChecked: nil, resolvedBaseUrl: nil)
        let endpoint = CustomEndpoint(id: "box", name: "Box", baseUrl: "https://llm.internal/v1", model: "m", models: [],
                                      apiMode: "chat_completions", discoverModels: true, hasApiKey: true, isCurrent: true, source: "config")
        model.settings.providers.endpointValidation = probe
        model.beginEditingCustomEndpoint(endpoint)
        XCTAssertEqual(model.settings.providers.endpointDraft.id, "box")
        XCTAssertEqual(model.settings.providers.endpointDraft.apiKey, "", "a saved key never comes back")
        XCTAssertNil(model.settings.providers.endpointValidation)
        XCTAssertTrue(model.settings.providers.endpointDraft.canSubmit)

        model.settings.providers.endpointDraft.apiKey = "sk-typed"
        model.settings.providers.endpointValidation = probe
        model.cancelEndpointDraft()
        XCTAssertEqual(model.settings.providers.endpointDraft, CustomEndpointDraft())
        XCTAssertNil(model.settings.providers.endpointValidation)
        XCTAssertFalse(model.settings.providers.endpointDraft.canSubmit)

        model.beginNewCustomEndpoint()
        model.settings.providers.endpointDraft.name = "Box"
        model.settings.providers.endpointDraft.baseUrl = "   "
        XCTAssertFalse(model.settings.providers.endpointDraft.canSubmit)
    }

    // MARK: - Configuration

    func testConfigurationValuesAsTheControlsSetThem() async {
        XCTAssertTrue(AdminConfigValue.bool("true"))
        XCTAssertTrue(AdminConfigValue.bool(" true\n"))
        XCTAssertFalse(AdminConfigValue.bool("false"))
        XCTAssertFalse(AdminConfigValue.bool(nil))
        XCTAssertEqual(AdminConfigValue.json(true), "true")
        XCTAssertEqual(AdminConfigValue.json(false), "false")

        XCTAssertEqual(AdminConfigValue.json(string: "a/b \"q\""), "\"a/b \\\"q\\\"\"")
        XCTAssertEqual(AdminConfigValue.json(string: ""), "\"\"")

        XCTAssertEqual(AdminConfigValue.json(number: ""), "0")
        XCTAssertEqual(AdminConfigValue.json(number: " 42 "), "42")
        XCTAssertEqual(AdminConfigValue.json(number: "-7"), "-7")
        XCTAssertEqual(AdminConfigValue.json(number: "1.5"), "1.5")
        XCTAssertNil(AdminConfigValue.json(number: "abc"))
        XCTAssertNil(AdminConfigValue.json(number: "inf"))
        XCTAssertEqual(AdminConfigValue.numberText("null"), "")
        XCTAssertEqual(AdminConfigValue.numberText(" 12 "), "12")
        XCTAssertEqual(AdminConfigValue.numberText(nil), "")

        XCTAssertEqual(AdminConfigValue.listText("[\"a\",\"b\"]"), "a, b")
        XCTAssertEqual(AdminConfigValue.listText("{}"), "")
        XCTAssertEqual(AdminConfigValue.listText(nil), "")
        XCTAssertEqual(AdminConfigValue.json(list: " a, ,b ,"), "[\"a\",\"b\"]")
        XCTAssertEqual(AdminConfigValue.json(list: ""), "[]")

        XCTAssertEqual(AdminConfigValue.optionLabel(key: "timezone", option: ""), "System default")
        XCTAssertEqual(AdminConfigValue.optionLabel(key: "memory.provider", option: ""), "Built-in only")
        XCTAssertEqual(AdminConfigValue.optionLabel(key: "display.personality", option: ""), "None")
        XCTAssertEqual(AdminConfigValue.optionLabel(key: "approvals.mode", option: ""), "(none)")
        XCTAssertEqual(AdminConfigValue.optionLabel(key: "approvals.mode", option: "smart"), "smart")

        XCTAssertEqual(AdminConfigValue.exportFileName(profile: "work"), "hermes-config-work.json")
        XCTAssertEqual(AdminConfigValue.exportFileName(profile: "my profile/é"), "hermes-config-my_profile__.json")
    }

    func testAnImportFileIsCappedAndMustBeText() async throws {
        let small = try write(Data("{\"a\":1}".utf8), named: "small.json")
        XCTAssertEqual(try AdminConfigValue.readImport(small), "{\"a\":1}")
        XCTAssertThrowsError(try AdminConfigValue.readImport(small, maxBytes: 4)) { error in
            XCTAssertEqual(error as? AdminFileError, .tooLarge)
        }
        let binary = try write(Data([0x7B, 0xC3, 0x28, 0x7D]), named: "binary.json")
        XCTAssertThrowsError(try AdminConfigValue.readImport(binary)) { error in
            XCTAssertEqual(error as? AdminFileError, .notText)
        }
    }

    func testImportingAFileAsksFirstAndAnUnreadableOneSaysWhy() async throws {
        useDefaultScope()
        await model.loadSettingsConfig()
        XCTAssertNotNil(model.settings.config.draftJson)

        let binary = try write(Data([0x7B, 0xC3, 0x28, 0x7D]), named: "binary.json")
        model.importConfigFile(binary)
        XCTAssertEqual(model.settings.config.error, "Could not import configuration: The file is not text.")
        XCTAssertNil(model.settings.config.confirmation)

        let file = try write(Data("{\"display\":{\"personality\":\"concise\"}}".utf8), named: "config.json")
        model.importConfigFile(file)
        guard case .importConfig = model.settings.config.confirmation else {
            return XCTFail("an import asks first, got \(String(describing: model.settings.config.confirmation))")
        }
        XCTAssertNil(model.settings.config.error)
        XCTAssertTrue(fake.calls("configWrite").isEmpty, "nothing is written before the answer")
    }

    func testExportingSavesTheProfilesOwnSettingsToFiles() async throws {
        useDefaultScope()
        let saver = FakeFileSaver()
        model.fileSaver = saver

        let exported = await model.exportConfigFile()
        XCTAssertTrue(exported)
        let file = try XCTUnwrap(saver.saved.first)
        XCTAssertEqual(file.name, "hermes-config-default.json")
        XCTAssertEqual(file.type, "application/json")
        let expected = try await model.exportConfigJson()
        XCTAssertEqual(String(data: file.data, encoding: .utf8), expected)
        XCTAssertEqual(model.settings.config.notice, "Exported configuration.")

        saver.outcome = .cancelled
        let cancelled = await model.exportConfigFile()
        XCTAssertFalse(cancelled)
        XCTAssertNil(model.settings.config.notice)
        XCTAssertNil(model.settings.config.error)

        saver.outcome = .failed("disk full")
        _ = await model.exportConfigFile()
        XCTAssertEqual(model.settings.config.error, "Could not export configuration: disk full")

        model.fileSaver = nil
        _ = await model.exportConfigFile()
        XCTAssertEqual(model.settings.config.error, "Could not export configuration: there is nowhere to save it.")
    }

    // MARK: - Profiles

    func testTheNewProfileFormChecksTheNameAndSendsOnlyWhatWasFilledIn() async {
        var draft = AdminProfileDraft()
        XCTAssertEqual(draft.nameProblem, "Name the profile.")
        draft.name = "default"
        XCTAssertNotNil(draft.nameProblem)
        draft.name = "Bad Name"
        XCTAssertEqual(draft.nameProblem, "Use lowercase letters, digits, “-” and “_”.")
        draft.name = "  research-2 "
        XCTAssertNil(draft.nameProblem)

        draft.provider = "  "
        draft.model = " gpt-5 "
        draft.soul = "  \n"
        draft.cloneFrom = "work"
        draft.cloneConfig = false
        draft.noAlias = true
        let request = draft.request
        XCTAssertEqual(request.name, "research-2")
        XCTAssertNil(request.provider)
        XCTAssertEqual(request.model, "gpt-5")
        XCTAssertNil(request.soul)
        XCTAssertEqual(request.cloneFrom, "work")
        XCTAssertFalse(request.cloneConfig)
        XCTAssertTrue(request.noAlias)

        draft.soul = "# Researcher"
        XCTAssertEqual(draft.request.soul, "# Researcher")
        XCTAssertTrue(AdminProfileDraft().request.cloneConfig, "the core's default")
    }

    func testProfileExportCompletionDoesNotUpdateTheNextGateway() async throws {
        try model.addGateway(Self.gateway("g2", name: "Second", active: false))
        await eventually("g2 connected") { model.isConnected("g2") }
        useDefaultScope()
        fake.settingsSlice3Delay = .milliseconds(300)
        let export = Task { await model.exportSettingsProfile(name: "default", output: nil) }
        await eventually("export started") { !fake.calls("profileExport").isEmpty }
        model.selectSettingsGateway("g2")
        let outcome = await export.value
        XCTAssertNil(outcome)
        XCTAssertNil(model.settings.profiles.lastExportArchive)
        XCTAssertNil(model.settings.profiles.notice)
    }

    // MARK: - Cron Jobs & Blueprints

    func testBlueprintValuesFollowTheFieldsAndRequiredOnesAreChecked() async throws {
        useDefaultScope()
        await model.loadCronManage(force: true)
        let blueprint = try XCTUnwrap(model.settings.cronManage.blueprints.first)

        var values = AdminCron.initialBlueprintValues(blueprint.fields)
        XCTAssertEqual(values["time"], "08:00")
        XCTAssertEqual(AdminCron.blueprintValues(blueprint.fields, values).map(\.name), ["time", "deliver"])
        XCTAssertTrue(AdminCron.missingBlueprintFields(blueprint.fields, values).isEmpty)

        values["time"] = "  "
        XCTAssertEqual(AdminCron.missingBlueprintFields(blueprint.fields, values), ["Time"])
        let slots = AdminCron.blueprintValues(blueprint.fields, ["deliver": "local"])
        XCTAssertEqual(slots.first { $0.name == "time" }?.value, "", "a field with no value is sent empty")
    }

    func testTheListIsReadWhileARunIsLiveAndTheFollowingEndsWithIt() async throws {
        useDefaultScope()
        await model.loadCronManage(force: true)
        XCTAssertFalse(model.settings.cronManage.pollsLiveRuns)
        await model.followLiveCronRuns(every: .milliseconds(10))
        XCTAssertEqual(fake.calls("cronManageJobs").count, 1, "nothing live: no polling")

        fake.setSlice4JobExecution(gatewayId: "g1", jobId: "cron-1",
                                   execution: CronJobExecution(id: "exec-1", status: "running", claimedAt: nil, error: nil))
        await model.pollCronManageJobs()
        XCTAssertTrue(model.settings.cronManage.pollsLiveRuns)

        let following = Task { await model.followLiveCronRuns(every: .milliseconds(20)) }
        await eventually("a few polls") { fake.calls("cronManageJobs").count >= 4 }
        fake.setSlice4JobExecution(gatewayId: "g1", jobId: "cron-1",
                                   execution: CronJobExecution(id: "exec-1", status: "succeeded", claimedAt: nil, error: nil))
        await following.value
        XCTAssertFalse(model.settings.cronManage.pollsLiveRuns)
    }

    func testTheLivePollRunsWhileACronScreenShowsAndStopsWithTheLast() async throws {
        useDefaultScope()
        await model.loadCronManage(force: true)
        model.cronScreenShown(every: .milliseconds(20))
        XCTAssertNil(model.adminTasks.cronLivePoll, "nothing live: no poll")

        fake.setSlice4JobExecution(gatewayId: "g1", jobId: "cron-1",
                                   execution: CronJobExecution(id: "exec-2", status: "running", claimedAt: nil, error: nil))
        await model.pollCronManageJobs()
        model.keepFollowingLiveCronRuns(every: .milliseconds(20))
        let poll = try XCTUnwrap(model.adminTasks.cronLivePoll)

        // A job's screen comes on before the list leaves (a phone's push): the poll goes on.
        model.cronScreenShown(every: .milliseconds(20))
        XCTAssertEqual(model.adminTasks.cronScreens, 2)
        model.keepFollowingLiveCronRuns(every: .milliseconds(20))
        model.cronScreenLeft()
        XCTAssertNotNil(model.adminTasks.cronLivePoll, "one Cron screen still shows")
        let before = fake.calls("cronManageJobs").count
        await eventually("still polling") { fake.calls("cronManageJobs").count >= before + 2 }

        model.cronScreenLeft()
        XCTAssertEqual(model.adminTasks.cronScreens, 0)
        XCTAssertNil(model.adminTasks.cronLivePoll)
        await poll.value
        let after = fake.calls("cronManageJobs").count
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(fake.calls("cronManageJobs").count, after, "no reads once the last screen left")
        model.cronScreenLeft()
        XCTAssertEqual(model.adminTasks.cronScreens, 0, "never below zero")
    }

    func testEveryProfilesJobsReadsTheListAgainOnlyWhenItChanges() async throws {
        useDefaultScope()
        await model.loadCronManage(force: true)
        await model.setCronShowsAllProfiles(true)
        XCTAssertTrue(model.settings.cronManage.showAllProfiles)
        XCTAssertEqual(fake.calls("cronManageJobs").last, "cronManageJobs g1 all")
        let reads = fake.calls("cronManageJobs").count
        await model.setCronShowsAllProfiles(true)
        XCTAssertEqual(fake.calls("cronManageJobs").count, reads)
        await model.setCronShowsAllProfiles(false)
        XCTAssertEqual(fake.calls("cronManageJobs").last, "cronManageJobs g1 default")
    }

    func testOlderCronPollDoesNotReplaceTheAllProfilesList() async {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await model.loadCronManage(force: true)
        XCTAssertTrue(model.settings.cronManage.allJobs.isEmpty)
        fake.settingsSlice4Delay = .milliseconds(300)
        let first = Task { await model.pollCronManageJobs() }
        await eventually("the scoped poll started") { fake.calls("cronManageJobs").count == 2 }

        fake.settingsSlice4Delay = nil
        await model.setCronShowsAllProfiles(true)
        let allJobs = model.settings.cronManage.allJobs
        XCTAssertEqual(allJobs.map(\.id), ["cron-1"])
        await first.value
        XCTAssertTrue(model.settings.cronManage.showAllProfiles)
        XCTAssertEqual(model.settings.cronManage.allJobs, allJobs)
    }

    func testMissingMessagingDraftLeavesSavedAllowlistAlone() async throws {
        useDefaultScope()
        await model.loadSettingsMessaging()
        let platform = try XCTUnwrap(model.settings.messaging.platforms?.value?.first)
        let key = "TELEGRAM_ALLOWED_USERS"
        let savedAllowlist = try XCTUnwrap(platform.envVars.first { $0.key == key }?.value)
        XCTAssertFalse(savedAllowlist.isEmpty)

        model.settings.messaging.edits[platform.id] = [:]
        let saved = await model.saveMessagingPlatformEnv(platform)
        XCTAssertTrue(saved)
        XCTAssertTrue(fake.calls("messagingPlatformUpdate").isEmpty)

        model.setMessagingEdit(platformId: platform.id, key: key, value: "")
        let cleared = await model.saveMessagingPlatformEnv(platform)
        XCTAssertTrue(cleared)
        XCTAssertEqual(fake.calls("messagingPlatformUpdate"), ["messagingPlatformUpdate g1 telegram"])
    }

    // MARK: - Delegation

    func testProfileRouteEditsCanBeDiscardedAndARemovalTravelsWithItsName() async throws {
        useDefaultScope()
        await model.loadSettingsDelegation(force: true)
        XCTAssertEqual(model.delegationProfilesToRoute, ["default", "reviewer"])

        model.addDelegationProfileRouteDraft(name: "reviewer", description: "Reviews diffs")
        XCTAssertTrue(model.settings.delegation.profileRoutesDirty)
        XCTAssertEqual(model.delegationProfilesToRoute, ["default"])
        model.discardDelegationProfileRoutes()
        XCTAssertFalse(model.settings.delegation.profileRoutesDirty)
        XCTAssertEqual(model.settings.delegation.profileRoutesDraft.map(\.name), ["researcher"])
        XCTAssertEqual(model.settings.delegation.profileDefaultDraft, "researcher")

        // The alert clears the staged name as it closes; the removal still lands.
        model.requestRemoveDelegationProfileRoute("researcher")
        model.settings.delegation.pendingDeleteProfileRouteName = nil
        model.confirmRemoveDelegationProfileRoute(named: "researcher")
        XCTAssertTrue(model.settings.delegation.profileRoutesDraft.isEmpty)
        XCTAssertNil(model.settings.delegation.profileDefaultDraft)
        XCTAssertTrue(model.settings.delegation.profileRoutesDirty)
        XCTAssertTrue(fake.calls("delegationSaveProfileRoutes").isEmpty, "nothing is saved before Save")
    }

    // MARK: - Billing

    func testOlderChargeDoesNotClearTheNewProfilesBusyState() async {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        useDefaultScope()
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "work")
        fake.configureSlice7Delay(.milliseconds(300))
        let first = Task { await model.executeConfirmedCharge("25") }
        await eventually("first charge started") { !fake.calls("billingCharge g1 25").isEmpty }

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        fake.configureSlice7Delay(.milliseconds(600))
        let second = Task { await model.executeConfirmedCharge("50") }
        await eventually("second charge started") { !fake.calls("billingCharge g1 50").isEmpty }
        await first.value
        XCTAssertTrue(model.settings.billing.busy)
        XCTAssertEqual(model.settings.billing.chargePhase, .charging)

        await second.value
        XCTAssertFalse(model.settings.billing.busy)
        XCTAssertTrue(model.settings.billing.needsStepUp)
    }

    func testCentsReadAsDollars() async {
        XCTAssertEqual(AdminBilling.dollars(cents: 1234), "$12.34")
        XCTAssertEqual(AdminBilling.dollars(cents: 5), "$0.05")
        XCTAssertEqual(AdminBilling.dollars(cents: 0), "$0.00")
        XCTAssertEqual(AdminBilling.dollars(cents: 100_000), "$1000.00")
        XCTAssertEqual(AdminBilling.dollars(cents: -250), "-$2.50")
    }

    // MARK: - Review P2 fixes

    /// P2: an unresolved charge keeps its idempotency key per billing target, so switching scope
    /// and back reuses the original key instead of charging the same amount twice.
    func testSwitchingScopeBackReusesTheUnresolvedChargesIdempotencyKey() async throws {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        useDefaultScope()
        fake.fail["billingCharge"] = .Unavailable(message: "connection lost")
        await model.executeConfirmedCharge("25")
        guard case .unconfirmed = model.settings.billing.chargePhase else {
            return XCTFail("expected an unconfirmed charge, got \(model.settings.billing.chargePhase)")
        }
        let key = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)
        XCTAssertEqual(model.settings.billing.pendingCharges["g1/default"]?.idempotencyKey, key)

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        XCTAssertNil(model.settings.billing.lastIdempotencyKey, "the working mirror follows the new scope")
        XCTAssertNotNil(model.settings.billing.pendingCharges["g1/default"], "the record survives the switch")
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        XCTAssertEqual(model.settings.billing.lastIdempotencyKey, key)
        XCTAssertEqual(model.settings.billing.lastIdempotencyAmount, "25")

        fake.fail["billingCharge"] = nil
        model.settings.billing.pollIntervalOverride = .milliseconds(5)
        await model.executeConfirmedCharge("25")
        XCTAssertEqual(fake.calls("billingCharge ").count, 2)
        XCTAssertEqual(fake.slice7ChargeIdempotencyKeys(), [key], "the retry replays the original key instead of minting a new one")
        XCTAssertNil(model.settings.billing.lastIdempotencyKey, "an accepted charge drops its key")
        XCTAssertNil(model.settings.billing.pendingCharges["g1/default"])
    }

    /// P2: a `billing.step_up.verification` event presents its code/URL only while the Billing pane
    /// that started the step-up is still current; one outstanding step-up per gateway.
    func testStepUpEventIsPresentedOnlyOnTheCurrentBillingPane() async throws {
        var opened: [URL] = []
        model.openInBrowser = { opened.append($0) }
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        useDefaultScope()
        model.adminPaneShown(.billing)
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        await model.executeConfirmedCharge("25")
        XCTAssertTrue(model.settings.billing.needsStepUp)
        XCTAssertEqual(model.settings.billing.stepUpTargets["g1"]?.scope.profile, "default")

        let payload = #"{"verification_url":"https://nousresearch.com/device?code=HERM-1","user_code":"HERM-1"}"#
        // Another pane showing (one pushed over Billing shows before Billing leaves): dropped entirely.
        model.settings.selectedPane = .models
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: payload)
        XCTAssertNil(model.settings.billing.stepUpVerificationUrl)
        XCTAssertTrue(opened.isEmpty)

        // On the Billing pane, still the same scope: presented.
        model.settings.selectedPane = .billing
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: payload)
        XCTAssertEqual(model.settings.billing.stepUpVerificationUrl, "https://nousresearch.com/device?code=HERM-1")
        XCTAssertEqual(model.settings.billing.stepUpUserCode, "HERM-1")
        XCTAssertEqual(opened.map(\.absoluteString), ["https://nousresearch.com/device?code=HERM-1"])

        // After switching profile the outstanding step-up went with the pane: nothing opens.
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        XCTAssertTrue(model.settings.billing.stepUpTargets.isEmpty)
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: payload)
        XCTAssertEqual(opened.count, 1, "a delayed event after leaving Billing opens nothing")
        XCTAssertNil(model.settings.billing.stepUpUserCode)

        // A new step-up on the same gateway replaces the old one: still one outstanding.
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "work")
        await model.executeConfirmedCharge("25")
        XCTAssertTrue(model.settings.billing.needsStepUp)
        XCTAssertEqual(model.settings.billing.stepUpTargets.count, 1)
        XCTAssertEqual(model.settings.billing.stepUpTargets["g1"]?.scope.profile, "work")
    }

    private static func stepUpPayload(_ code: String) -> String {
        #"{"verification_url":"https://nousresearch.com/device?code=\#(code)","user_code":"\#(code)"}"#
    }

    /// A charge refused with `insufficient_scope` after the user went Back out of Billing arms no
    /// step-up: a later verification event for the gateway (a step-up started from another device)
    /// opens nothing and stores no code. The charge keeps its idempotency key for the retry.
    func testALateStepUpRefusalAfterLeavingBillingArmsNothingAndKeepsTheChargeKey() async throws {
        var opened: [URL] = []
        model.openInBrowser = { opened.append($0) }
        useDefaultScope()
        model.adminPaneShown(.billing)
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        let gate = StepGate()
        fake.billingChargeGate = { @Sendable in await gate.enter() }
        let charge = Task { await model.executeConfirmedCharge("25") }
        await gate.waitForEntry()
        let key = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)

        model.adminPaneLeft(.billing)            // Back to Settings while the charge is out
        await gate.releaseAll()
        await charge.value
        XCTAssertTrue(model.settings.billing.needsStepUp, "the refusal still shows when Billing comes back")
        XCTAssertTrue(model.settings.billing.stepUpTargets.isEmpty, "a refusal that lands off Billing arms nothing")
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: Self.stepUpPayload("LATE-1"))
        XCTAssertTrue(opened.isEmpty, "nothing opens off Billing")
        XCTAssertNil(model.settings.billing.stepUpUserCode)
        XCTAssertNil(model.settings.billing.stepUpVerificationUrl)
        XCTAssertEqual(model.settings.billing.lastIdempotencyKey, key, "leaving keeps the charge's key")
        XCTAssertEqual(model.settings.billing.lastIdempotencyAmount, "25")
        XCTAssertEqual(model.settings.billing.pendingCharges["g1/default"]?.idempotencyKey, key)

        // Back on Billing, the step-up taken: the retry replays the kept key.
        fake.billingChargeGate = nil
        model.adminPaneShown(.billing)
        await model.startBillingStepUp()
        XCTAssertFalse(model.settings.billing.needsStepUp)
        model.settings.billing.pollIntervalOverride = .milliseconds(5)
        await model.executeConfirmedCharge("25")
        XCTAssertEqual(fake.slice7ChargeIdempotencyKeys(), [key, key], "the retry replays the kept key")
    }

    /// Settings closed (another tab: every mounted admin screen leaves, the stack keeps Billing)
    /// while an upgrade is out: its late `insufficient_scope` arms nothing, nor does any other
    /// refusal that lands off Billing, so a verification event opens nothing even once the same
    /// Billing shows again. A step-up the user starts there still shows its code and opens its page.
    func testALateStepUpRefusalAfterSettingsClosedArmsNothingAndTheStepUpOnBillingStillWorks() async throws {
        var opened: [URL] = []
        model.openInBrowser = { opened.append($0) }
        useDefaultScope()
        model.adminPaneShown(.billing)
        await model.beginPlanChange(tierId: "max")
        let preview = try XCTUnwrap(model.settings.billing.pendingPreview)
        XCTAssertEqual(preview.effect, "charge_now")
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        let gate = StepGate()
        fake.subscriptionUpgradeGate = { @Sendable in await gate.enter() }
        let upgrade = Task { await model.executeConfirmedPlanChange(preview) }
        await gate.waitForEntry()
        let upgradeKey = try XCTUnwrap(model.settings.billing.lastUpgradeIdempotencyKey)

        model.adminPaneLeft(.billing)            // another tab: Settings closes
        await gate.releaseAll()
        await upgrade.value
        fake.subscriptionUpgradeGate = nil
        XCTAssertTrue(model.settings.billing.needsStepUp)
        XCTAssertTrue(model.settings.billing.stepUpTargets.isEmpty, "a refusal that lands off Billing arms nothing")
        await model.beginPlanChange(tierId: "starter")
        await model.executeCancelSubscription()
        await model.executeResumeSubscription()
        XCTAssertEqual(fake.calls("subscriptionChange").count, 1)
        XCTAssertEqual(fake.calls("subscriptionResume").count, 1)
        XCTAssertTrue(model.settings.billing.stepUpTargets.isEmpty, "no refusal path arms a step-up off Billing")
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: Self.stepUpPayload("LATE-2"))
        XCTAssertTrue(opened.isEmpty, "nothing opens while Settings is closed")
        XCTAssertNil(model.settings.billing.stepUpUserCode)

        // The Settings tab again: the same Billing, scope and generation. Nothing was armed.
        model.adminPaneShown(.billing)
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: Self.stepUpPayload("OTHER-DEVICE"))
        XCTAssertTrue(opened.isEmpty, "a step-up this pane never asked for opens nothing")
        XCTAssertNil(model.settings.billing.stepUpUserCode)

        // The user's own step-up on Billing: its code shows and its page opens.
        let stepUpGate = StepGate()
        fake.billingStepUpGate = { @Sendable in await stepUpGate.enter() }
        let stepUp = Task { await model.startBillingStepUp() }
        await stepUpGate.waitForEntry()
        XCTAssertTrue(model.settings.billing.stepUpInProgress)
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: Self.stepUpPayload("ON-PANE"))
        XCTAssertEqual(model.settings.billing.stepUpUserCode, "ON-PANE")
        XCTAssertEqual(model.settings.billing.stepUpVerificationUrl, "https://nousresearch.com/device?code=ON-PANE")
        XCTAssertEqual(opened.map(\.absoluteString), ["https://nousresearch.com/device?code=ON-PANE"])
        await stepUpGate.releaseAll()
        await stepUp.value
        fake.billingStepUpGate = nil
        XCTAssertFalse(model.settings.billing.needsStepUp)
        XCTAssertFalse(model.settings.billing.stepUpInProgress)
        XCTAssertEqual(model.settings.billing.lastUpgradeIdempotencyKey, upgradeKey, "the upgrade's key is kept for the retry")
    }

    /// Leaving Billing (here a palette row pushes another pane over it) takes its step-up along:
    /// the code and approval page go, the wait ends so it can be asked again, and the abandoned
    /// step-up's late answer lands nowhere. The charge's kept key stays.
    func testLeavingBillingDropsItsStepUpAndItsLateAnswerButKeepsTheChargeKey() async throws {
        var opened: [URL] = []
        model.openInBrowser = { opened.append($0) }
        useDefaultScope()
        model.adminPaneShown(.billing)
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        await model.executeConfirmedCharge("25")
        let key = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)
        let gate = StepGate()
        fake.billingStepUpGate = { @Sendable in await gate.enter() }
        let stepUp = Task { await model.startBillingStepUp() }
        await gate.waitForEntry()
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: Self.stepUpPayload("HERM-9"))
        XCTAssertEqual(model.settings.billing.stepUpUserCode, "HERM-9")
        XCTAssertEqual(opened.count, 1)

        model.adminPaneShown(.models)            // the pushed pane shows first
        model.adminPaneLeft(.billing)            // then Billing leaves under it
        XCTAssertNil(model.settings.billing.stepUpUserCode, "the code goes with the pane")
        XCTAssertNil(model.settings.billing.stepUpVerificationUrl)
        XCTAssertFalse(model.settings.billing.stepUpInProgress, "the wait ends, so the step-up can be asked again")
        XCTAssertTrue(model.settings.billing.stepUpTargets.isEmpty)
        XCTAssertEqual(model.settings.billing.lastIdempotencyKey, key, "leaving keeps the charge's key")
        XCTAssertEqual(model.settings.billing.pendingCharges["g1/default"]?.idempotencyKey, key)

        await gate.releaseAll()
        await stepUp.value
        fake.billingStepUpGate = nil
        XCTAssertTrue(model.settings.billing.needsStepUp, "the abandoned step-up's answer lands nowhere")
        XCTAssertNil(model.settings.billing.notice)
        XCTAssertFalse(model.settings.billing.stepUpInProgress)
        model.billingGatewayEvent(gatewayId: "g1", payloadJson: Self.stepUpPayload("LATE-3"))
        XCTAssertEqual(opened.count, 1, "nothing more opens off Billing")
        XCTAssertNil(model.settings.billing.stepUpUserCode)

        // Back on Billing the step-up starts afresh.
        model.adminPaneShown(.billing)
        model.adminPaneLeft(.models)
        await model.startBillingStepUp()
        XCTAssertEqual(fake.calls("billingStepUp").count, 2)
        XCTAssertFalse(model.settings.billing.needsStepUp)
        XCTAssertEqual(model.settings.billing.lastIdempotencyKey, key)
    }

    /// A plan quote that lands after the user left Billing stages no alert: back on Billing,
    /// nothing asks. On screen, a quote asks as before.
    func testAPlanQuoteThatLandsAfterLeavingBillingStagesNoAlert() async throws {
        useDefaultScope()
        model.adminPaneShown(.billing)
        let gate = StepGate()
        fake.subscriptionPreviewGate = { @Sendable in await gate.enter() }
        let quote = Task { await model.beginPlanChange(tierId: "max") }
        await gate.waitForEntry()

        model.adminPaneLeft(.billing)            // Back to Settings while the quote is out
        await gate.releaseAll()
        await quote.value
        fake.subscriptionPreviewGate = nil
        XCTAssertNil(model.settings.billing.pendingPreview, "a quote that lands off Billing stages no alert")

        model.adminPaneShown(.billing)
        XCTAssertNil(model.settings.billing.pendingPreview, "coming back asks nothing")
        XCTAssertFalse(model.settings.billing.previewBusy)
        XCTAssertTrue(fake.calls("subscriptionUpgrade").isEmpty)

        await model.beginPlanChange(tierId: "max")
        XCTAssertEqual(model.settings.billing.pendingPreview?.targetTierId, "max")
    }

    /// Leaving Billing drops every question it staged for an alert, so coming back asks nothing,
    /// but never a kept idempotency key: the charge and upgrade retries still replay theirs.
    func testLeavingBillingDropsEveryStagedQuestionButKeepsTheKeys() async throws {
        useDefaultScope()
        model.adminPaneShown(.billing)
        await model.loadBillingPane()
        await model.beginPlanChange(tierId: "max")
        let upgrade = try XCTUnwrap(model.settings.billing.pendingPreview)
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        await model.executeConfirmedPlanChange(upgrade)
        await model.executeConfirmedCharge("25")
        let upgradeKey = try XCTUnwrap(model.settings.billing.lastUpgradeIdempotencyKey)
        let chargeKey = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)

        model.settings.billing.customAmountText = "25"
        model.requestTopUpConfirmation()
        model.settings.billing.autoReloadThresholdText = "10"
        model.settings.billing.autoReloadTargetText = "60"
        model.requestSaveAutoReload()
        model.requestKeepGoingChange(enabled: true)
        model.settings.billing.pendingPreview = upgrade
        model.settings.billing.pendingAutoReloadDisableConfirmation = true
        model.settings.billing.pendingCancelConfirmation = true
        model.requestResumeSubscription()
        XCTAssertEqual(model.settings.billing.pendingChargeConfirmationAmount, "25")
        XCTAssertNotNil(model.settings.billing.pendingAutoReloadSave)
        XCTAssertEqual(model.settings.billing.pendingKeepGoingConfirmation, true)
        XCTAssertTrue(model.settings.billing.pendingResumeConfirmation)

        model.adminPaneLeft(.billing)
        let billing = model.settings.billing
        XCTAssertNil(billing.pendingChargeConfirmationAmount)
        XCTAssertNil(billing.pendingAutoReloadSave)
        XCTAssertFalse(billing.pendingAutoReloadDisableConfirmation)
        XCTAssertNil(billing.pendingKeepGoingConfirmation)
        XCTAssertNil(billing.pendingPreview)
        XCTAssertFalse(billing.pendingCancelConfirmation)
        XCTAssertFalse(billing.pendingResumeConfirmation)
        XCTAssertEqual(billing.lastIdempotencyKey, chargeKey)
        XCTAssertEqual(billing.lastIdempotencyAmount, "25")
        XCTAssertEqual(billing.pendingCharges["g1/default"]?.idempotencyKey, chargeKey)
        XCTAssertEqual(billing.lastUpgradeIdempotencyKey, upgradeKey)
        XCTAssertEqual(billing.lastUpgradeTierId, "max")
        XCTAssertEqual(billing.pendingUpgrades["g1/default"]?.idempotencyKey, upgradeKey)

        // Back on Billing, the step-up taken: both retries replay their kept keys.
        model.adminPaneShown(.billing)
        await model.startBillingStepUp()
        await model.executeConfirmedPlanChange(upgrade)
        XCTAssertEqual(fake.upgradeCallKeys, [upgradeKey, upgradeKey])
        model.settings.billing.pollIntervalOverride = .milliseconds(5)
        await model.executeConfirmedCharge("25")
        XCTAssertEqual(fake.slice7ChargeIdempotencyKeys(), [chargeKey, chargeKey])
    }

    /// P2: Messaging stores only explicit edits, so a Save after another client revoked an
    /// allowlist entry can't restore it; an explicit edit is sent as written.
    func testMessagingSaveSendsOnlyExplicitEditsAndNeverRestoresARevokedEntry() async throws {
        useDefaultScope()
        await model.loadSettingsMessaging(force: true)
        let platform = try XCTUnwrap(model.settings.messaging.platforms?.value?.first { $0.id == "telegram" })
        let key = "TELEGRAM_ALLOWED_USERS"
        XCTAssertEqual(platform.envVars.first { $0.key == key }?.value, "111111,222222")
        XCTAssertNil(model.settings.messaging.edits["telegram"]?[key], "saved values are not seeded into the edit buffer")

        // Another client revokes 111111; a `platforms.changed` re-read brings the new saved value.
        _ = try await fake.messagingPlatformUpdate(
            gatewayId: "g1", platformId: "telegram", profile: "default", enabled: nil,
            env: [MessagingPlatformEnvUpdate(key: key, value: "222222")], clearEnv: []
        )
        await model.refreshMessagingPlatforms()
        let refreshed = try XCTUnwrap(model.settings.messaging.platforms?.value?.first { $0.id == "telegram" })
        XCTAssertEqual(refreshed.envVars.first { $0.key == key }?.value, "222222")

        // An unedited Save sends nothing: it can't restore the revoked entry.
        let updatesBefore = fake.calls("messagingPlatformUpdate g1 telegram").count
        let saved = await model.saveMessagingPlatformEnv(refreshed)
        XCTAssertTrue(saved)
        XCTAssertEqual(fake.calls("messagingPlatformUpdate g1 telegram").count, updatesBefore)

        // An explicit edit is sent as the user wrote it.
        model.addMessagingAllowlistEntry(platformId: "telegram", key: key, rawEntry: "333333")
        let edited = await model.saveMessagingPlatformEnv(refreshed)
        XCTAssertTrue(edited)
        XCTAssertEqual(fake.calls("messagingPlatformUpdate g1 telegram").count, updatesBefore + 1)
        XCTAssertEqual(
            fake.fakeMessagingSubmittedEnv(platformId: "telegram").first { $0.key == key }?.value,
            "222222,333333"
        )
        XCTAssertNil(model.settings.messaging.edits["telegram"]?[key], "a saved edit leaves the buffer")

        // Another client then revokes 222222: the screen follows, and a Save can't bring it back.
        _ = try await fake.messagingPlatformUpdate(
            gatewayId: "g1", platformId: "telegram", profile: "default", enabled: nil,
            env: [MessagingPlatformEnvUpdate(key: key, value: "333333")], clearEnv: []
        )
        await model.refreshMessagingPlatforms()
        XCTAssertEqual(model.messagingAllowlistEntries(platformId: "telegram", key: key), ["333333"])
        let latest = try XCTUnwrap(model.settings.messaging.platforms?.value?.first { $0.id == "telegram" })
        let updatesAfter = fake.calls("messagingPlatformUpdate g1 telegram").count
        _ = await model.saveMessagingPlatformEnv(latest)
        XCTAssertEqual(fake.calls("messagingPlatformUpdate g1 telegram").count, updatesAfter)
    }

    /// P2: Cancel during Telegram setup start keeps the sheet closed, cancels the late pairing on
    /// its original scope, and starts no polling.
    func testCancelDuringTelegramSetupStartKeepsTheSheetClosedAndCancelsTheLatePairing() async throws {
        useDefaultScope()
        fake.configureSlice6Delay(.milliseconds(300))
        let start = Task { await model.startTelegramOnboarding() }
        await eventually("start sent") { !fake.calls("telegramOnboardingStart").isEmpty }
        await model.cancelTelegramOnboarding()
        let started = await start.value
        XCTAssertFalse(started)
        XCTAssertFalse(model.settings.messaging.showTelegramOnboardingSheet)
        XCTAssertNil(model.settings.messaging.activeTelegramOnboarding)
        XCTAssertEqual(fake.calls("telegramOnboardingCancel g1 tg-onb-1").count, 1,
                       "the late pairing is cancelled on the scope it started on")
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertTrue(fake.calls("telegramOnboardingStatus").isEmpty, "no polling after cancel")
    }

    /// P2: an Apply cancelled mid-flight is dropped; the sheet stays closed.
    func testTelegramApplyCancelledMidFlightIsDropped() async throws {
        useDefaultScope()
        let started = await model.startTelegramOnboarding(pollIntervalOverride: .milliseconds(20))
        XCTAssertTrue(started)
        XCTAssertTrue(model.settings.messaging.showTelegramOnboardingSheet)
        fake.configureSlice6Delay(.milliseconds(300))
        let apply = Task { await model.applyTelegramOnboarding() }
        await eventually("apply sent") { !fake.calls("telegramOnboardingApply").isEmpty }
        await model.cancelTelegramOnboarding()
        let applied = await apply.value
        XCTAssertFalse(applied)
        XCTAssertFalse(model.settings.messaging.showTelegramOnboardingSheet)
        XCTAssertNil(model.settings.messaging.activeTelegramOnboarding)
    }

    /// P2: OAuth completion for provider A refreshes A's status but doesn't reopen A's editor when
    /// the user moved to provider B, so B's draft survives.
    func testMemoryOAuthCompletionLeavesAnotherProvidersEditorAlone() async throws {
        useDefaultScope()
        await model.loadSettingsMemory(force: true)
        await model.openMemoryProviderConfig(name: "honcho")
        model.settings.memory.providerNonSecretDrafts["workspace_id"] = "edited-honcho"
        await model.openMemoryProviderConfig(name: "mem0")
        XCTAssertEqual(model.settings.memory.selectedConfigProvider, "mem0")
        model.settings.memory.providerNonSecretDrafts["workspace_id"] = "edited-mem0"

        fake.setFakeMemoryOAuthSequence([
            MemoryProviderOAuthStatus(connected: true, state: "connected", auth: "oauth", detail: "Linked"),
        ], provider: "honcho")
        await model.startMemoryProviderOAuth(provider: "honcho", pollIntervalOverride: .milliseconds(5))
        await eventually("honcho connected") { model.settings.memory.providerOAuth["honcho"]??.connected == true }
        XCTAssertEqual(model.settings.memory.providerOAuth["honcho"]??.state, "connected", "A's status refreshes")
        XCTAssertEqual(model.settings.memory.selectedConfigProvider, "mem0", "A's completion must not reopen A's editor")
        XCTAssertEqual(model.settings.memory.providerNonSecretDrafts["workspace_id"], "edited-mem0", "B's draft survives")
    }

    /// P2: the cron live poll stops while the app is inactive and refreshes once when it returns.
    func testTheLivePollStopsWhileTheAppIsInactiveAndRefreshesOnceWhenItReturns() async throws {
        useDefaultScope()
        await model.loadCronManage(force: true)
        fake.setSlice4JobExecution(gatewayId: "g1", jobId: "cron-1",
                                   execution: CronJobExecution(id: "exec-9", status: "running", claimedAt: nil, error: nil))
        await model.pollCronManageJobs()
        XCTAssertTrue(model.settings.cronManage.pollsLiveRuns)
        model.cronScreenShown(every: .milliseconds(20))
        model.keepFollowingLiveCronRuns(every: .milliseconds(20))
        let poll = try XCTUnwrap(model.adminTasks.cronLivePoll)
        await eventually("polling") { fake.calls("cronManageJobs").count >= 3 }

        model.setAppActive(false)
        XCTAssertNil(model.adminTasks.cronLivePoll, "an inactive app stops the poll")
        await poll.value
        let count = fake.calls("cronManageJobs").count
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(fake.calls("cronManageJobs").count, count, "no reads while inactive")

        model.setAppActive(true)
        await eventually("refreshed then following again") { fake.calls("cronManageJobs").count >= count + 2 }
        XCTAssertNotNil(model.adminTasks.cronLivePoll)
        model.stopFollowingLiveCronRuns()
    }

    /// P2: the cron live poll stops when the gateway disconnects, and one refresh happens before
    /// it resumes after reconnect.
    func testTheLivePollStopsWhenTheGatewayDisconnectsAndRefreshesOnReconnect() async throws {
        useDefaultScope()
        await model.loadCronManage(force: true)
        fake.setSlice4JobExecution(gatewayId: "g1", jobId: "cron-1",
                                   execution: CronJobExecution(id: "exec-10", status: "running", claimedAt: nil, error: nil))
        await model.pollCronManageJobs()
        model.cronScreenShown(every: .milliseconds(20))
        model.keepFollowingLiveCronRuns(every: .milliseconds(20))
        await eventually("polling") { fake.calls("cronManageJobs").count >= 3 }
        XCTAssertTrue(model.cronLivePollMayRun)

        model.disconnect(gatewayId: "g1")
        await eventually("the poll ended") { model.adminTasks.cronLivePoll == nil }
        XCTAssertFalse(model.cronLivePollMayRun)
        let count = fake.calls("cronManageJobs").count
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(fake.calls("cronManageJobs").count, count, "no reads against cached running state while disconnected")

        Task { await model.connect(gatewayId: "g1", interactive: false) }
        await eventually("g1 reconnected") { model.isConnected("g1") }
        XCTAssertTrue(model.cronLivePollMayRun)
        await model.resumeFollowingLiveCronRuns(every: .milliseconds(20))
        XCTAssertGreaterThan(fake.calls("cronManageJobs").count, count, "one refresh before following again")
        model.stopFollowingLiveCronRuns()
    }

    /// P2: the scope picker and the Profiles pane can name what a switch would drop.
    func testUnsavedEditLabelsNameWhatAScopeOrProfileSwitchWouldDrop() async throws {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        useDefaultScope()
        XCTAssertTrue(model.settingsUnsavedEditLabels().isEmpty)

        model.settings.config.baselineJson = "{}"
        model.settings.config.draftJson = "{\"a\":1}"
        XCTAssertEqual(model.settingsUnsavedEditLabels(), ["Configuration"])

        model.settings.models.moa = .loaded(MoaConfig(defaultPreset: "a", activePreset: "", presets: []))
        model.settings.models.moaDraft = MoaConfig(defaultPreset: "b", activePreset: "", presets: [])
        model.settings.delegation.profileRoutesDirty = true
        XCTAssertEqual(model.settingsUnsavedEditLabels(), ["Configuration", "Mixture of Agents", "Delegation"])

        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        XCTAssertTrue(model.settingsUnsavedEditLabels().isEmpty, "a confirmed switch drops them")

        // The Profiles pane's own edits.
        await model.loadSettingsProfiles(force: true)
        await model.selectSettingsProfile("default")
        XCTAssertTrue(model.profileUnsavedEditLabels().isEmpty)
        model.settings.profiles.descriptionDraft = "edited"
        model.settings.profiles.modelDraft = "other-model"
        model.settings.profiles.soulDraft = "changed"
        model.settings.profiles.providerDraft = "other-provider"
        XCTAssertEqual(model.profileUnsavedEditLabels(), ["description", "default model", "provider", "SOUL.md"])
    }

    /// P2: Reset to Defaults re-validates the captured scope and generation immediately before the
    /// write, so a scope switch during the defaults fetch writes nothing.
    func testResetToDefaultsRevalidatesTheScopeBeforeWriting() async throws {
        fake.sidebarRows["g1"] = Self.profiles("default", "work")
        await model.refreshSidebar(gatewayId: "g1")
        useDefaultScope()
        fake.configDefaultsDelay = .milliseconds(300)
        let reset = Task {
            model.requestResetConfigToDefaults()
            await model.confirmSettingsConfig(.resetToDefaults)
        }
        await eventually("defaults fetch started") { !fake.calls("configDefaults").isEmpty }
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await reset.value
        XCTAssertTrue(fake.calls("configWrite").isEmpty, "no write after the scope changed during the fetch")

        // Control: on an unchanged scope the write goes through.
        fake.configDefaultsDelay = nil
        model.requestResetConfigToDefaults()
        await model.confirmSettingsConfig(.resetToDefaults)
        XCTAssertEqual(fake.calls("configWrite").count, 1)
    }
}
