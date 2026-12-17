import Foundation
import HermesCore

/// Settings' one structure on the phone: the core's tree (`settingsTree`, the settings sketch's
/// `TREE`) for the pages iOS has built, so the three apps show the same groups in the same order.
/// A page with no screen here would be left out, never shown as "coming soon"; today iOS has every
/// page of the tree.
enum SettingsHome {
    /// The rows iOS has.
    static let available: [SettingsPageId] = [
        .gateways, .sshHostKeys, .general, .notifications, .permissions, .trustedSites, .storage,
        .models, .providersAndKeys, .configuration, .profiles, .memoryAndCurator, .delegation,
        .scheduledJobs, .messaging, .webhooks, .botRelay,
        .capabilities, .statusAndUsage, .vault, .billing,
        .about,
    ]

    /// The groups and their rows, in order. The core is pure; read once, never from a view's body.
    static let groups: [SettingsGroup] = settingsTree(platform: .ios, available: available)

    /// Every page's place, scope and secrecy, read once.
    static let infos: [SettingsPageId: SettingsPageInfo] = Dictionary(
        uniqueKeysWithValues: settingsPageIds().map { ($0, settingsPageInfo(page: $0)) }
    )
}

extension SettingsPageId {
    /// The page's name, as its row and its screen's title show it: the tree's, in one place.
    var title: String {
        switch self {
        case .gateways: "Gateways"
        case .sshHostKeys: "SSH host keys"
        case .general: "General"
        case .notifications: "Notifications"
        case .permissions: "Permissions"
        case .trustedSites: "Trusted sites"
        case .storage: "Storage"
        case .models: "Models"
        case .providersAndKeys: "Providers & keys"
        case .configuration: "Configuration"
        case .profiles: "Profiles"
        case .memoryAndCurator: "Memory & curator"
        case .delegation: "Delegation"
        case .scheduledJobs: "Scheduled jobs"
        case .messaging: "Messaging"
        case .webhooks: "Webhooks"
        case .botRelay: "Bot relay"
        case .capabilities: "Capabilities"
        case .statusAndUsage: "Status & usage"
        case .vault: "Vault"
        case .billing: "Billing"
        case .about: "About"
        }
    }

    /// The row's SF Symbol, the nearest to the settings sketch's icon.
    var systemImage: String {
        switch self {
        case .gateways: "server.rack"
        case .sshHostKeys: "key"
        case .general: "slider.horizontal.3"
        case .notifications: "bell"
        case .permissions: "hand.raised"
        case .trustedSites: "checkmark.shield"
        case .storage: "cylinder"
        case .models: "cpu"
        case .providersAndKeys: "powerplug"
        case .configuration: "doc.text"
        case .profiles: "person"
        case .memoryAndCurator: "brain"
        case .delegation: "arrow.triangle.branch"
        case .scheduledJobs: "clock"
        case .messaging: "paperplane"
        case .webhooks: "link"
        case .botRelay: "point.3.connected.trianglepath.dotted"
        case .capabilities: "puzzlepiece.extension"
        case .statusAndUsage: "gauge.with.dots.needle.33percent"
        case .vault: "lock"
        case .billing: "creditcard"
        case .about: "info.circle"
        }
    }

    /// Where the page sits, what it applies to and whether it holds secrets (the core's).
    var info: SettingsPageInfo { SettingsHome.infos[self] ?? settingsPageInfo(page: self) }

    /// The panes the page opens, for "open Settings at this pane": the gateway-profile panes, and
    /// the device's own General.
    var panes: [SettingsPaneId] {
        SettingsPaneId.allCases.filter { $0.page == self }
    }
}

extension SettingsGroupId {
    /// A group's heading; About's group sits under none.
    var title: String? {
        switch self {
        case .connection: "Connection"
        case .thisDevice: "This device"
        case .agent: "Agent"
        case .automation: "Automation"
        case .toolsAndAccount: "Tools & account"
        case .about: nil
        }
    }
}

extension SettingsPaneId {
    /// The tree's page that shows this pane; nil for the panes with no screen on the phone (voice
    /// and wake word, the pet), which a deep link answers with "no screen for that".
    var page: SettingsPageId? {
        switch self {
        case .gateways: .gateways
        case .general: .general
        case .models: .models
        case .providers, .keys: .providersAndKeys
        case .profiles: .profiles
        case .cronManage: .scheduledJobs
        case .memory: .memoryAndCurator
        case .delegation: .delegation
        case .messaging: .messaging
        case .webhooks: .webhooks
        case .vault: .vault
        case .billing: .billing
        case .statusAndUsage: .statusAndUsage
        case .configModel, .configChat, .configWorkspace, .configSafety, .configBrowser, .configMemory, .configVoice,
             .configAdvanced: .configuration
        case .voiceWake, .pet: nil
        }
    }

    /// "Open Settings at this pane" shows its whole page (on an iPad, selected beside the rows).
    /// Providers & keys' two parts open their own screens over it, and the panes with no screen
    /// say so.
    var opensAsPage: Bool {
        page != nil && self != .providers && self != .keys
    }
}

extension HermesAppModel {
    /// The gateway profile the scoped groups act on, as their headers show it (`gateway / profile`):
    /// the one the panes' "Applies to" picker shows, or nil while no gateway is connected.
    var settingsScopeHeader: String? {
        let options = settingsScopeOptions
        let current = settings.scope.flatMap { scope in options.first { $0.scope == scope } }
        guard let scope = (current ?? options.first)?.scope else { return nil }
        return "\(gateway(scope.gatewayId)?.name ?? scope.gatewayId) / \(scope.profile)"
    }

    /// The value a row shows on its right, where this device already knows it: the focused
    /// gateway, notifications and the relay on or off, and how many sites are trusted. Rows whose
    /// value would need a gateway read show none (About's version is the view's).
    func settingsRowValue(_ page: SettingsPageId) -> String? {
        switch page {
        case .gateways:
            guard let gateway = activeGateway else { return nil }
            return gateway.paused ? "\(gateway.name) · Paused" : gateway.name
        case .notifications:
            return notificationPreferences.enabled ? "On" : "Off"
        case .trustedSites:
            return trustedLinkSites.isEmpty ? nil : "\(trustedLinkSites.count)"
        case .botRelay:
            return groups.relayEnabled ? "On" : "Off"
        default:
            return nil
        }
    }

    /// A gateway profile's pane opens only once a gateway is connected (Capabilities says so on
    /// its own screen); this device's pages always open.
    func settingsRowEnabled(_ page: SettingsPageId) -> Bool {
        page.info.scope == .device || page == .capabilities || !settingsScopeOptions.isEmpty
    }
}
