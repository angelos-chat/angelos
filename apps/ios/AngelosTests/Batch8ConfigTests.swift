import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class Batch8ConfigTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch8-config-tests-\(UUID().uuidString)"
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

    private func connect(_ id: String, profiles: [String] = ["default"], isActive: Bool = false) async throws {
        fake.sidebarRows[id] = profiles.map { ProfileSessions(profile: FakeGatewayClient.profile($0), sessions: [], error: nil) }
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: isActive, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) sidebar") { model.sidebar[id] != nil }
    }

    func testLoadEditSparseDiffAndSaveConfig() async throws {
        try await connect("g1", profiles: ["default", "work"], isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await model.loadSettingsConfig()

        XCTAssertFalse(model.settings.config.hasUnsavedChanges)
        model.updateConfigField(key: "approvals.mode", valueJson: #""manual""#)
        XCTAssertTrue(model.settings.config.hasUnsavedChanges)

        let saved = await model.saveConfigDraft()
        XCTAssertTrue(saved)
        XCTAssertFalse(model.settings.config.hasUnsavedChanges)

        let writes = fake.calls("configWrite g1 work ")
        XCTAssertEqual(writes.count, 1)
        // Must send ONLY the sparse diff, never unrelated fields like toolsets or timeout.
        XCTAssertFalse(writes[0].contains("timeout"))
        XCTAssertFalse(writes[0].contains("toolsets"))
        XCTAssertTrue(writes[0].contains(#""mode":"manual""#))
    }

    func testToolsetWipeRequiresConfirmationBeforeApplyingOrSaving() async throws {
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        model.updateConfigField(key: "toolsets", valueJson: "[]")
        guard case .wipeToolsets = model.settings.config.confirmation else {
            return XCTFail("expected wipeToolsets confirmation")
        }
        // Draft and gateway remain untouched until confirmed.
        XCTAssertTrue(fake.calls("configWrite").isEmpty)

        await model.confirmSettingsConfig(model.settings.config.confirmation!)
        XCTAssertNil(model.settings.config.confirmation)
        XCTAssertEqual(fake.calls("configWrite g1 default ").count, 1)
        XCTAssertTrue(fake.calls("configWrite")[0].contains(#""toolsets":[]"#))
    }

    func testScopeSwitchDiscardsStaleInFlightConfigRead() async throws {
        try await connect("g1", isActive: true)
        try await connect("g2", isActive: false)
        fake.configReadDelay = .milliseconds(80)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))

        let firstLoad = Task { @MainActor in
            await model.loadSettingsConfig()
        }
        try? await Task.sleep(for: .milliseconds(15))
        // Switch scope before first read settles; stale load must not poison g2's state.
        fake.configReadDelay = nil
        fake.storedConfigs["g2/default"] = #"{"approvals":{"mode":"off"}}"#
        model.selectSettingsScope(ProfileScope(gatewayId: "g2", profile: "default"))
        await model.loadSettingsConfig()
        await firstLoad.value

        let currentJson = model.settings.config.document?.value?.json ?? ""
        XCTAssertTrue(currentJson.contains(#""mode":"off""#), "unexpected doc: \(currentJson)")
    }

    func testResetToDefaultsAndImportRejectsInvalidJson() async throws {
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        model.requestResetConfigToDefaults()
        guard case .resetToDefaults = model.settings.config.confirmation else {
            return XCTFail("expected resetToDefaults confirmation")
        }
        await model.confirmSettingsConfig(.resetToDefaults)
        XCTAssertEqual(fake.calls("configDefaults g1").count, 1)
        XCTAssertEqual(fake.calls("configWrite g1 default ").count, 1)

        // Importing invalid JSON fails safely without touching gateway.
        let before = fake.calls("configWrite").count
        model.importConfigJson("[not a valid object]")
        XCTAssertNotNil(model.settings.config.error)
        XCTAssertNil(model.settings.config.confirmation)
        XCTAssertEqual(fake.calls("configWrite").count, before)
    }

    /// Owner Decision 2: an import overwrites the profile's settings, so it asks first.
    func testImportAsksBeforeWritingAndTheConfirmedDialogWritesTheFile() async throws {
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        model.importConfigJson(#"{"toolsets":[]}"#)
        guard case .importConfig(_, let clearsToolsets) = model.settings.config.confirmation else {
            return XCTFail("expected an import confirmation")
        }
        XCTAssertTrue(clearsToolsets)
        XCTAssertTrue(model.settings.config.confirmation?.message.contains("toolset") == true)
        model.settings.config.confirmation = nil // Cancel
        XCTAssertTrue(fake.calls("configWrite").isEmpty, "a cancelled import writes nothing")

        model.importConfigJson(#"{"approvals":{"mode":"off"},"_internal":1}"#)
        guard let pending = model.settings.config.confirmation, case .importConfig(_, false) = pending else {
            return XCTFail("expected an import confirmation without the toolsets warning")
        }
        XCTAssertTrue(fake.calls("configWrite").isEmpty, "nothing is written before the user confirms")
        // The dialog clears the pending value as it closes, before the confirm Task runs.
        model.settings.config.confirmation = nil
        await model.confirmSettingsConfig(pending)

        let writes = fake.calls("configWrite g1 default ")
        XCTAssertEqual(writes.count, 1)
        XCTAssertFalse(writes[0].contains("_internal"))
        let draft = model.settings.config.draftJson ?? "{}"
        XCTAssertEqual(configGetNestedJson(configJson: draft, dottedPath: "approvals.mode"), #""off""#, "the editor reloads the imported values")
        XCTAssertEqual(model.settings.config.notice, "Imported configuration.")
    }

    /// A failed reload after a reset used to leave the old document with no draft: a blank form that
    /// ignored edits, which a section change could not reload.
    func testFailedReloadAfterResetShowsTheErrorAndRetryRecovers() async throws {
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        fake.fail["configRead"] = .Unavailable(message: "gateway restarting")
        await model.confirmSettingsConfig(.resetToDefaults)
        XCTAssertEqual(fake.calls("configWrite g1 default ").count, 1)
        XCTAssertNil(model.settings.config.document?.value, "the view shows the error with Retry, not an empty form")
        let error = model.settings.config.error ?? ""
        XCTAssertTrue(error.contains("reset to defaults") && error.contains("gateway restarting"), error)

        fake.fail["configRead"] = nil
        await model.loadSettingsConfig()
        XCTAssertNil(model.settings.config.error)
        model.updateConfigField(key: "approvals.mode", valueJson: #""manual""#)
        XCTAssertTrue(model.settings.config.hasUnsavedChanges, "the editor takes edits again")
    }

    /// Writes never move to another scope: a scope that is no longer connected fails instead.
    func testWritesRefuseAScopeThatIsNoLongerConnected() async throws {
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()
        model.updateConfigField(key: "approvals.mode", valueJson: #""manual""#)

        model.settings.scope = ProfileScope(gatewayId: "gone", profile: "default")
        let saved = await model.saveConfigDraft()
        XCTAssertFalse(saved)
        await model.confirmSettingsConfig(.importConfig(json: #"{"approvals":{"mode":"off"}}"#, clearsToolsets: false))
        await model.confirmSettingsConfig(.resetToDefaults)
        XCTAssertTrue(fake.calls("configWrite").isEmpty, "\(fake.calls)")
        XCTAssertTrue(fake.calls("configDefaults").isEmpty)
    }

    /// Desktop shows only its curated keys (`constants.ts` `SECTIONS`); the rest of the schema holds
    /// fields it edits elsewhere or never, some of them secrets (`GET /api/config` is not redacted).
    func testSectionsShowOnlyDesktopCuratedFields() async throws {
        func field(_ key: String, _ type: String, _ category: String) -> ConfigFieldSchema {
            ConfigFieldSchema(key: key, fieldType: type, category: category, description: nil, options: [], searchable: false, clearable: false)
        }
        // Categories as upstream merges them (`web_server_config.py:197-232`).
        fake.storedConfigSchema = ConfigSchema(
            fields: [
                field("approvals.mode", "select", "security"),
                field("dashboard.basic_auth.password", "string", "display"),
                field("display.show_reasoning", "boolean", "display"),
                field("logging.level", "select", "general"),
                field("model", "string", "general"),
                field("telemetry.shared_metrics.enabled", "boolean", "security"),
                field("telemetry.shared_metrics.send", "boolean", "security"),
            ],
            categoryOrder: ["general", "display", "security"]
        )
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        XCTAssertEqual(model.visibleConfigFields(for: "chat").map(\.key), ["display.show_reasoning"])
        XCTAssertEqual(model.visibleConfigFields(for: "safety").map(\.key), ["approvals.mode"])
        XCTAssertEqual(model.visibleConfigFields(for: "advanced").map(\.key), [])
    }

    /// The sections are the core's one table (`config_sections`): each shows the table's keys in
    /// its order (a voice provider's own setting with its provider only), a field offers the
    /// table's options when the schema lists none, and the free-input choices are the table's.
    func testSectionsReadTheCoresTable() async throws {
        let table = configSections()
        let fields = table.flatMap(\.fields)
        XCTAssertEqual(table.map(\.slug), SettingsPaneId.configPanes.compactMap(\.configSectionId))
        fake.storedConfigSchema = ConfigSchema(
            fields: fields.map {
                ConfigFieldSchema(key: $0.key, fieldType: "string", category: "general", description: nil, options: [], searchable: false, clearable: false)
            },
            categoryOrder: ["general"]
        )
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        let draft = try XCTUnwrap(model.settings.config.draftJson)
        for section in table {
            let shown = section.fields.map(\.key).filter { configFieldVisible(key: $0, configJson: draft) }
            XCTAssertEqual(model.visibleConfigFields(for: section.slug).map(\.key), shown, section.slug)
        }
        XCTAssertEqual(fields.count, 106)
        XCTAssertEqual(DesktopConfigSections.freeInputKeys, Set(fields.filter(\.freeInput).map(\.key)))
        let mode = ConfigFieldSchema(key: "approvals.mode", fieldType: "select", category: "security", description: nil, options: [], searchable: false, clearable: false)
        XCTAssertEqual(DesktopConfigSections.enumOptions(for: mode, currentValue: nil, configJson: draft), fields.first { $0.key == "approvals.mode" }?.options)
        XCTAssertFalse(fields.contains(where: \.secret))
    }

    /// `fallback-models-field.tsx`: legacy string entries become rows instead of an empty chain,
    /// a half-filled row is not saved, and other routing keys ride along.
    func testFallbackRowsReadLegacyStringsAndSaveOnlyCompleteRows() async throws {
        let raw = #"["openrouter/anthropic/claude-sonnet-4.6",{"provider":"custom","model":"llama","base_url":"http://10.0.0.2:8080/v1"}]"#
        let rows = DesktopConfigSections.fallbackRows(raw)
        XCTAssertEqual(rows.map(\.provider), ["openrouter", "custom"])
        XCTAssertEqual(rows.map(\.model), ["anthropic/claude-sonnet-4.6", "llama"])

        let saved = try XCTUnwrap(DesktopConfigSections.fallbackValueJson(rows + [FallbackModelRow(provider: "openai")]))
        let items = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(saved.utf8)) as? [[String: Any]])
        XCTAssertEqual(items.count, 2, "the half-filled row stays out of the config")
        XCTAssertEqual(items[1]["base_url"] as? String, "http://10.0.0.2:8080/v1")

        // The draft's echo reads back as the same rows, so the editor keeps its half-filled row.
        let draft = try configSetNestedJson(configJson: "{}", dottedPath: "fallback_providers", valueJson: saved)
        XCTAssertEqual(DesktopConfigSections.fallbackRows(configGetNestedJson(configJson: draft, dottedPath: "fallback_providers")), rows)
    }

    func testVoiceVisibilityAndOpenAITts1VoiceNarrowing() async throws {
        try await connect("g1", isActive: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsConfig()

        let cfg = #"{"tts":{"provider":"openai","openai":{"model":"tts-1","voice":"alloy"}},"stt":{"enabled":false,"provider":"local"}}"#
        XCTAssertFalse(DesktopConfigSections.voiceFieldVisible(key: "tts.edge.voice", configJson: cfg))
        XCTAssertTrue(DesktopConfigSections.voiceFieldVisible(key: "tts.openai.voice", configJson: cfg))
        XCTAssertFalse(DesktopConfigSections.voiceFieldVisible(key: "stt.local.model", configJson: cfg))

        let voiceField = ConfigFieldSchema(key: "tts.openai.voice", fieldType: "select", category: "tts", description: nil, options: [], searchable: false, clearable: false)
        let narrowed = DesktopConfigSections.enumOptions(for: voiceField, currentValue: nil, configJson: cfg) ?? []
        XCTAssertTrue(narrowed.contains("alloy"))
        XCTAssertFalse(narrowed.contains("marin"), "tts-1 accepts 9 voices, not gpt-4o-mini-tts-only voices")
    }

    func testExternalBrowserUrlBlocksUnsafeSchemes() async throws {
        var opened: [URL] = []
        model.openInBrowser = { url in opened.append(url) }

        XCTAssertTrue(model.openValidatedExternalUrl("https://portal.nousresearch.com/auth"))
        XCTAssertFalse(model.openValidatedExternalUrl("javascript:alert(1)"))
        XCTAssertFalse(model.openValidatedExternalUrl("file:///etc/passwd"))
        XCTAssertEqual(opened.map(\.absoluteString), ["https://portal.nousresearch.com/auth"])
    }
}
