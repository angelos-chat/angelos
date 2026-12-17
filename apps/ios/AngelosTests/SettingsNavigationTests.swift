import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Settings' one structure on the phone (`SettingsNavigation.swift`): the core's tree for the pages
/// iOS has built, where every pane now opens, and the tree's names in one place.
final class SettingsNavigationTests: XCTestCase {
    func testTheHomeIsTheCoresTreeForThePagesIosHasBuilt() {
        let groups = SettingsHome.groups
        XCTAssertEqual(groups.map(\.id.title), ["Connection", "This device", "Agent", "Automation", "Tools & account", nil])
        XCTAssertEqual(groups.map { $0.pages.map(\.id.title) }, [
            ["Gateways", "SSH host keys"],
            ["General", "Notifications", "Permissions", "Trusted sites", "Storage"],
            ["Models", "Providers & keys", "Configuration", "Profiles", "Memory & curator", "Delegation"],
            ["Scheduled jobs", "Messaging", "Webhooks", "Bot relay"],
            ["Capabilities", "Status & usage", "Vault", "Billing"],
            ["About"],
        ])
        XCTAssertEqual(groups.map(\.scope), [.device, .device, .gateway, .gateway, .gateway, .device])
        XCTAssertEqual(groups.map(\.hasHeader), [true, true, true, true, true, false])
    }

    /// No "coming soon" rows: a page with no screen on the phone would simply be absent. With SSH
    /// host keys, Storage and Status & usage built, the phone shows every page of the tree.
    func testThePhoneShowsEveryPageOfTheTree() {
        let shown = Set(SettingsHome.groups.flatMap { $0.pages.map(\.id) })
        XCTAssertEqual(shown, Set(SettingsHome.available))
        XCTAssertEqual(shown, Set(settingsPageIds()))
        XCTAssertEqual(SettingsHome.available.count, Set(SettingsHome.available).count, "no row twice")
    }

    /// The three pages S2 adds: this device's two open with no gateway, Status & usage once one is
    /// connected (as every gateway profile's page); none holds a secret.
    @MainActor
    func testTheNewRowsOpenWhenTheirScopeAllows() async throws {
        let configDir = FileManager.default.temporaryDirectory.appendingPathComponent("hermes-nav-\(UUID().uuidString)")
        let suite = "test.settings.nav.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: FakeGatewayClient(),
                                   defaults: defaults)
        defer {
            model.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: configDir)
        }
        XCTAssertEqual(SettingsHome.groups.first { $0.id == .connection }?.pages.map(\.id), [.gateways, .sshHostKeys])
        XCTAssertEqual(SettingsHome.groups.first { $0.id == .thisDevice }?.pages.last?.id, .storage)
        XCTAssertEqual(SettingsHome.groups.first { $0.id == .toolsAndAccount }?.pages.map(\.id),
                       [.capabilities, .statusAndUsage, .vault, .billing])
        XCTAssertTrue(model.settingsRowEnabled(.sshHostKeys))
        XCTAssertTrue(model.settingsRowEnabled(.storage))
        XCTAssertFalse(model.settingsRowEnabled(.statusAndUsage), "no gateway connected")
        XCTAssertEqual(SettingsPageId.statusAndUsage.info.scope, .gateway)
        for page in [SettingsPageId.sshHostKeys, .storage, .statusAndUsage] {
            XCTAssertFalse(page.info.holdsSecrets, "\(page)")
            XCTAssertFalse(page.systemImage.isEmpty, "\(page)")
        }
        // "Open Settings at Status & usage" selects the page itself, as the other whole pages.
        XCTAssertEqual(SettingsPageId.statusAndUsage.panes, [.statusAndUsage])
        XCTAssertTrue(SettingsPaneId.statusAndUsage.opensAsPage)
        XCTAssertFalse(SettingsPaneId.statusAndUsage.holdsSecrets)
        XCTAssertEqual(SettingsPaneId.statusAndUsage.label, "Status & usage")
    }

    /// "Open Settings at X" for every pane: the tree's page that shows it, or no screen at all.
    func testEveryPaneOpensOnItsTreePage() {
        let expected: [SettingsPaneId: SettingsPageId?] = [
            .gateways: .gateways,
            .general: .general,
            .models: .models,
            .providers: .providersAndKeys,
            .keys: .providersAndKeys,
            .profiles: .profiles,
            .cronManage: .scheduledJobs,
            .memory: .memoryAndCurator,
            .delegation: .delegation,
            .messaging: .messaging,
            .webhooks: .webhooks,
            .vault: .vault,
            .billing: .billing,
            .statusAndUsage: .statusAndUsage,
            .voiceWake: nil,
            .pet: nil,
        ]
        for (pane, page) in expected {
            XCTAssertEqual(pane.page, page, "\(pane)")
        }
        for pane in SettingsPaneId.configPanes {
            XCTAssertEqual(pane.page, .configuration, "\(pane)")
        }
        // Every pane with a page lands on a row the phone shows.
        for pane in SettingsPaneId.allCases {
            if let page = pane.page {
                XCTAssertTrue(SettingsHome.available.contains(page), "\(pane)")
                XCTAssertTrue(page.panes.contains(pane), "\(pane)")
            }
        }
        XCTAssertEqual(SettingsPageId.providersAndKeys.panes, [.providers, .keys])
        XCTAssertEqual(SettingsPageId.configuration.panes, SettingsPaneId.configPanes)
    }

    /// A deep link selects a whole page on an iPad (never a second copy pushed over the split);
    /// only Providers & keys' parts and the panes with no screen are pushed.
    func testOnlyProvidersAndKeysPartsAndScreenlessPanesArePushedOverAPage() {
        let pushed = Set(SettingsPaneId.allCases.filter { !$0.opensAsPage })
        XCTAssertEqual(pushed, [.providers, .keys, .voiceWake, .pet])
        for pane in SettingsPaneId.allCases where pane.opensAsPage {
            XCTAssertNotNil(pane.page, "\(pane)")
        }
    }

    /// The panes that are whole pages take the tree's names; Providers & keys keeps its two parts'.
    func testRenamedPanesTakeTheTreesNames() {
        XCTAssertEqual(SettingsPaneId.models.label, "Models")
        XCTAssertEqual(SettingsPaneId.cronManage.label, "Scheduled jobs")
        XCTAssertEqual(SettingsPaneId.memory.label, "Memory & curator")
        XCTAssertEqual(SettingsPaneId.delegation.label, "Delegation")
        XCTAssertEqual(SettingsPaneId.messaging.label, "Messaging")
        XCTAssertEqual(SettingsPaneId.billing.label, "Billing")
        XCTAssertEqual(SettingsPaneId.providers.label, "Providers & OAuth")
        XCTAssertEqual(SettingsPaneId.keys.label, "API Keys & Env")
    }

    func testEveryPageHasOneNameAndASymbol() {
        let ids = settingsPageIds()
        XCTAssertEqual(ids.count, 22)
        XCTAssertEqual(Set(ids.map(\.title)).count, ids.count)
        for id in ids {
            XCTAssertFalse(id.systemImage.isEmpty, "\(id)")
            XCTAssertEqual(id.info, settingsPageInfo(page: id))
        }
    }
}
