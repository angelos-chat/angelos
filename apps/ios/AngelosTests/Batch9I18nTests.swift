import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class Batch9I18nTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-i18n-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(
            manager: try MultiGatewayManager(configDir: configDir.path),
            client: fake,
            defaults: defaults
        )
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
            id: id,
            name: id.uppercased(),
            endpoint: "wss://gw.example/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: isActive,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) sidebar") { model.sidebar[id] != nil }
    }

    func testBundledLanguagesCoverAllNineLocalesAndNormalizeAliases() async throws {
        let bundled = AppLocaleOption.bundled
        XCTAssertEqual(bundled.map(\.id), ["en", "zh", "zh-hant", "ja", "ar", "ru", "fr", "de", "es"])
        XCTAssertEqual(bundled.filter(\.isRTL).map(\.id), ["ar"])

        XCTAssertEqual(AppLocaleOption.normalize("zh-TW"), "zh-hant")
        XCTAssertEqual(AppLocaleOption.normalize("zh_HK"), "zh-hant")
        XCTAssertEqual(AppLocaleOption.normalize("zh-CN"), "zh")
        XCTAssertEqual(AppLocaleOption.normalize("ja-JP"), "ja")
        XCTAssertEqual(AppLocaleOption.normalize("ar-SA"), "ar")
        XCTAssertEqual(AppLocaleOption.normalize("xx-UNKNOWN"), "en")

        for locale in bundled {
            XCTAssertFalse(
                LocalizationCatalog.resolve(key: "settings.title", lang: locale.id).isEmpty,
                "Missing settings.title for \(locale.id)"
            )
            XCTAssertFalse(
                LocalizationCatalog.resolve(key: "common.save", lang: locale.id).isEmpty,
                "Missing common.save for \(locale.id)"
            )
            XCTAssertFalse(
                LocalizationCatalog.resolve(key: "language.label", lang: locale.id).isEmpty,
                "Missing language.label for \(locale.id)"
            )
            XCTAssertFalse(
                LocalizationCatalog.resolve(key: "language.description", lang: locale.id).isEmpty,
                "Missing language.description for \(locale.id)"
            )
            XCTAssertNil(
                LocalizationCatalog.bundledMessages[locale.id]?["settings.general.language"],
                "Invented settings.general.language must not exist in \(locale.id)"
            )
            XCTAssertNil(
                LocalizationCatalog.bundledMessages[locale.id]?["settings.general.lockedNotice"],
                "Invented settings.general.lockedNotice must not exist in \(locale.id)"
            )
        }
        XCTAssertEqual(LocalizationCatalog.resolve(key: "language.label", lang: "en"), "Language")
        XCTAssertEqual(LocalizationCatalog.resolve(key: "language.label", lang: "ja"), "言語")
        XCTAssertEqual(LocalizationCatalog.resolve(key: "settings.title", lang: "ja"), "設定")
        XCTAssertEqual(LocalizationCatalog.resolve(key: "settings.title", lang: "ar"), "الإعدادات")
        XCTAssertEqual(LocalizationCatalog.resolve(key: "nav.capabilities", lang: "fr"), "Capacités")
    }

    func testLocaleSelectionPersistsAcrossModelRestartAndSwitchesRTL() async throws {
        XCTAssertEqual(model.i18n.selectedLocale, "en")
        XCTAssertFalse(model.i18n.isRTL)

        model.selectAppLocale("ar-EG")
        XCTAssertEqual(model.i18n.selectedLocale, "ar")
        XCTAssertTrue(model.i18n.isRTL)
        XCTAssertEqual(defaults.string(forKey: I18nDefaults.localeKey), "ar")
        XCTAssertEqual(model.localized("settings.title"), "الإعدادات")

        // New model instance backed by the same UserDefaults restores RTL Arabic cleanly.
        let reloaded = HermesAppModel(
            manager: try MultiGatewayManager(configDir: configDir.path),
            client: FakeGatewayClient(),
            defaults: defaults
        )
        XCTAssertEqual(reloaded.i18n.selectedLocale, "ar")
        XCTAssertTrue(reloaded.i18n.isRTL)
        reloaded.shutdown()

        model.selectAppLocale("zh-TW")
        XCTAssertEqual(model.i18n.selectedLocale, "zh-hant")
        XCTAssertFalse(model.i18n.isRTL)
        XCTAssertEqual(model.localized("settings.title"), "設定")
    }

    func testLockedEnglishOnlyKeysNeverTranslateLocally() async {
        let lockedKeys = model.lockedEnglishOnlyKeys
        XCTAssertTrue(lockedKeys.contains("billingBlock.titleNous"))
        XCTAssertTrue(lockedKeys.contains("butterbar.legal.terms"))
        XCTAssertTrue(lockedKeys.contains("settings.gateway.sshTrustHint"))
        XCTAssertTrue(lockedKeys.contains("shell.statusbar.yoloOn"))
        XCTAssertTrue(lockedKeys.contains("desktop.yoloArmed"))

        for key in [
            "billingBlock.titleNous",
            "butterbar.legal.terms",
            "skills.plugins.updateConsentConfirm",
            "settings.gateway.sshTrustHint",
            "sendDiagnostics.privacyNotice",
            "shell.statusbar.yoloOn",
            "desktop.yoloArmed",
            "skillDeepLink.installDescription",
            "assistant.catalogInstall.securityHeading",
            "settings.model.subagents.routing.daybreakHint",
            "connectors.disclaimer",
            "commandCenter.maintenance.securityAuditDesc",
        ] {
            XCTAssertTrue(model.isLockedEnglishOnlyKey(key), "Expected locked key: \(key)")
            let expectedEnglish = LocalizationCatalog.englishOnlyMessages[key]
            XCTAssertNotNil(expectedEnglish)
            XCTAssertEqual(model.localized(key), expectedEnglish)
            XCTAssertEqual(
                LocalizationCatalog.resolve(
                    key: key,
                    lang: "ar",
                    gatewayOverlay: [key: "محاولة ترجمة"]
                ),
                expectedEnglish
            )
        }
        XCTAssertTrue(model.isLockedEnglishOnlyKey("skills.plugins.updateScanBlocked"))
        XCTAssertTrue(model.isLockedEnglishOnlyKey("settings.gateway.modeLanDetail"))
    }

    func testGatewayCatalogOverlayMergesTranslatableKeysAndLocksSecurityBillingLegalEnglishOnly() async throws {
        try XCTSkipUnless(HermesAppModel.syncsPetAndLanguagePacks, "The iOS app does not fetch the gateway language packs.")
        fake.i18nStorage.catalogs["ja"] = [
            "settings.title": "設定（ゲートウェイ）",
            "language.label": "表示言語",
            "language.description": "UIの言語を選びます。",
            "nav.commandCenter": "コマンドセンター（拡張）",
            "billingBlock.titleNous": "クレジット切れ（日本語禁止）",
            "billingBlock.customExtension": "カスタム請求（日本語禁止）",
            "butterbar.legal.terms": "利用規約（日本語禁止）",
            "skills.plugins.updateConsentConfirm": "プラグイン同意（日本語禁止）",
            "skills.plugins.updateScanBlocked": "ブロック済み（日本語禁止）",
            "settings.gateway.sshTrustHint": "SSH信頼（日本語禁止）",
            "sendDiagnostics.privacyNotice": "プライバシー（日本語禁止）",
            "shell.statusbar.yoloOn": "YOLO警告（日本語禁止）",
            "desktop.yoloArmed": "YOLOチャット（日本語禁止）",
            "skillDeepLink.installDescription": "スキルインストール（日本語禁止）",
            "assistant.catalogInstall.securityHeading": "セキュリティスキャン（日本語禁止）",
            "settings.gateway.modeLanDetail": "LAN公開（日本語禁止）",
            "settings.model.subagents.routing.daybreakHint": "委任ヒント（日本語禁止）",
            "connectors.disclaimer": "コネクタ（日本語禁止）",
            "commandCenter.maintenance.securityAuditDesc": "監査（日本語禁止）",
        ]

        try await connect("g1")
        model.selectAppLocale("ja")

        await eventually("ja overlay synced") { model.i18n.syncedLocale == "ja" }

        XCTAssertEqual(model.localized("settings.title"), "設定（ゲートウェイ）")
        XCTAssertEqual(model.localized("language.label"), "表示言語")
        XCTAssertEqual(model.localized("language.description"), "UIの言語を選びます。")
        XCTAssertEqual(model.localized("nav.commandCenter"), "コマンドセンター（拡張）")

        let lockedKeys = model.lockedEnglishOnlyKeys
        XCTAssertTrue(lockedKeys.contains("billingBlock.titleNous"))
        XCTAssertTrue(lockedKeys.contains("butterbar.legal.terms"))
        XCTAssertTrue(lockedKeys.contains("settings.gateway.sshTrustHint"))
        XCTAssertTrue(lockedKeys.contains("shell.statusbar.yoloOn"))
        XCTAssertTrue(lockedKeys.contains("desktop.yoloArmed"))

        for key in [
            "billingBlock.titleNous",
            "butterbar.legal.terms",
            "skills.plugins.updateConsentConfirm",
            "settings.gateway.sshTrustHint",
            "sendDiagnostics.privacyNotice",
            "shell.statusbar.yoloOn",
            "desktop.yoloArmed",
            "skillDeepLink.installDescription",
            "assistant.catalogInstall.securityHeading",
            "settings.model.subagents.routing.daybreakHint",
            "connectors.disclaimer",
            "commandCenter.maintenance.securityAuditDesc",
        ] {
            XCTAssertTrue(model.isLockedEnglishOnlyKey(key), "Expected locked key: \(key)")
            XCTAssertNil(model.i18n.gatewayOverlay[key], "Locked key \(key) leaked into gatewayOverlay")
            let expectedEnglish = LocalizationCatalog.englishOnlyMessages[key]
            XCTAssertNotNil(expectedEnglish)
            XCTAssertEqual(model.localized(key), expectedEnglish)
            XCTAssertEqual(
                LocalizationCatalog.resolve(
                    key: key,
                    lang: "ar",
                    gatewayOverlay: [key: "محاولة ترجمة"]
                ),
                expectedEnglish
            )
        }
        XCTAssertTrue(model.isLockedEnglishOnlyKey("skills.plugins.updateScanBlocked"))
        XCTAssertNil(model.i18n.gatewayOverlay["skills.plugins.updateScanBlocked"])
        XCTAssertTrue(model.isLockedEnglishOnlyKey("settings.gateway.modeLanDetail"))
        XCTAssertNil(model.i18n.gatewayOverlay["settings.gateway.modeLanDetail"])
        XCTAssertTrue(model.i18n.blockedLockedKeys.contains("billingBlock.titleNous"))
        XCTAssertTrue(model.i18n.blockedLockedKeys.contains("billingBlock.customExtension"))
        XCTAssertTrue(model.i18n.blockedLockedKeys.contains("skills.plugins.updateScanBlocked"))
    }

    func testOlderGatewayMinus32601ShowsGatewayTooOldAndKeepsBundledLocales() async throws {
        try XCTSkipUnless(HermesAppModel.syncsPetAndLanguagePacks, "The iOS app does not fetch the gateway language packs.")
        fake.i18nStorage.languagesError = HermesError.Rpc(code: -32601, message: "Method not found")
        try await connect("g1")

        model.selectAppLocale("fr")
        await eventually("gateway too old notice") { model.i18n.gatewayTooOldMessage != nil }

        XCTAssertTrue(model.i18n.gatewayTooOldMessage?.localizedCaseInsensitiveContains("too old") == true)
        XCTAssertEqual(model.i18n.availableLanguages.map(\.id), AppLocaleOption.bundled.map(\.id))
        XCTAssertEqual(model.localized("settings.title"), "Paramètres")
    }

    func testDisconnectCancelsSlowCatalogSyncWithoutApplyingStaleOverlay() async throws {
        try XCTSkipUnless(HermesAppModel.syncsPetAndLanguagePacks, "The iOS app does not fetch the gateway language packs.")
        fake.i18nStorage.catalogDelayNanos = 150_000_000
        fake.i18nStorage.catalogs["es"] = [
            "common.save": "Guardar desde gateway",
        ]
        try await connect("g1")

        model.selectAppLocale("es")
        model.disconnect(gatewayId: "g1")

        try await Task.sleep(nanoseconds: 220_000_000)
        XCTAssertNil(model.i18n.syncedGatewayId)
        XCTAssertTrue(model.i18n.gatewayOverlay.isEmpty)
        // Local user locale stays Spanish with bundled strings intact.
        XCTAssertEqual(model.i18n.selectedLocale, "es")
        XCTAssertEqual(model.localized("common.save"), "Guardar cambios")
    }
}
