import Foundation
import HermesCore
import Observation

/// The panes Settings opens (`apps/desktop/src/app/settings/index.tsx`), each shown on one page of
/// the core's tree (`page`, `SettingsNavigation.swift`).
enum SettingsPaneId: String, CaseIterable, Identifiable, Hashable, Sendable {
    case gateways
    case general
    case models
    case providers
    case keys
    case profiles
    case cronManage
    case memory
    case delegation
    case messaging
    case webhooks
    case vault
    case billing
    case statusAndUsage
    case voiceWake
    case pet
    case configModel
    case configChat
    case configWorkspace
    case configSafety
    case configBrowser
    case configMemory
    case configVoice
    case configAdvanced

    var id: String { rawValue }

    var label: String {
        switch self {
        // A pane that is a whole page takes the page's name (the tree's).
        case .gateways: SettingsPageId.gateways.title
        case .general: SettingsPageId.general.title
        case .models: SettingsPageId.models.title
        case .profiles: SettingsPageId.profiles.title
        case .cronManage: SettingsPageId.scheduledJobs.title
        case .memory: SettingsPageId.memoryAndCurator.title
        case .delegation: SettingsPageId.delegation.title
        case .messaging: SettingsPageId.messaging.title
        case .webhooks: SettingsPageId.webhooks.title
        case .vault: SettingsPageId.vault.title
        case .billing: SettingsPageId.billing.title
        case .statusAndUsage: SettingsPageId.statusAndUsage.title
        // Providers & keys' two parts.
        case .providers: "Providers & OAuth"
        case .keys: "API Keys & Env"
        case .voiceWake: "Voice & Wake Word"
        case .pet: "Pet Companion"
        case .configModel: "Model & Agents"
        case .configChat: "Chat"
        case .configWorkspace: "Workspace"
        case .configSafety: "Safety"
        case .configBrowser: "Browser"
        case .configMemory: "Memory & Context"
        case .configVoice: "Voice"
        case .configAdvanced: "Advanced"
        }
    }

    var systemImage: String {
        switch self {
        case .gateways: "network"
        case .general: "gearshape"
        case .models: "sparkles"
        case .providers: "person.badge.key"
        case .keys: "key"
        case .profiles: "person.2"
        case .cronManage: "clock.arrow.2.circlepath"
        case .memory: "brain.head.profile"
        case .delegation: "arrow.triangle.branch"
        case .messaging: "message.badge"
        case .webhooks: "antenna.radiowaves.left.and.right"
        case .vault: "lock.shield.fill"
        case .billing: "creditcard"
        case .statusAndUsage: SettingsPageId.statusAndUsage.systemImage
        case .voiceWake: "waveform"
        case .pet: "pawprint"
        case .configModel: "cpu"
        case .configChat: "bubble.left.and.bubble.right"
        case .configWorkspace: "macwindow"
        case .configSafety: "lock.shield"
        case .configBrowser: "globe"
        case .configMemory: "brain.head.profile"
        case .configVoice: "mic"
        case .configAdvanced: "wrench.and.screwdriver"
        }
    }

    /// Upstream config section id when this pane hosts schema-driven fields (`constants.ts:710-870`).
    var configSectionId: String? {
        switch self {
        case .configModel: "model"
        case .configChat: "chat"
        case .configWorkspace: "workspace"
        case .configSafety: "safety"
        case .configBrowser: "browser"
        case .configMemory: "memory"
        case .configVoice: "voice"
        case .configAdvanced: "advanced"
        case .gateways, .general, .models, .providers, .keys, .profiles, .cronManage, .memory, .delegation, .messaging, .webhooks, .vault, .billing, .statusAndUsage, .voiceWake, .pet: nil
        }
    }

    static var modelProviderPanes: [SettingsPaneId] {
        [.models, .providers, .keys]
    }

    static var adminPanes: [SettingsPaneId] {
        [.profiles, .cronManage, .memory, .delegation, .messaging, .webhooks, .vault, .billing, .voiceWake, .pet]
    }

    static var configPanes: [SettingsPaneId] {
        [.configModel, .configChat, .configWorkspace, .configSafety, .configBrowser, .configMemory, .configVoice, .configAdvanced]
    }
}

/// Destructive confirmations required by Owner Decision 2 (`config-settings.tsx:294-311`, `index.tsx:227-245`).
enum SettingsConfirmation: Identifiable, Equatable, Sendable {
    case wipeToolsets(nextJson: String)
    case resetToDefaults
    /// A validated import file; `clearsToolsets` when it empties a non-empty `toolsets` list.
    case importConfig(json: String, clearsToolsets: Bool)

    var id: String {
        switch self {
        case .wipeToolsets: "wipeToolsets"
        case .resetToDefaults: "resetToDefaults"
        case .importConfig: "importConfig"
        }
    }

    var title: String {
        switch self {
        case .wipeToolsets: "Clear all enabled toolsets?"
        case .resetToDefaults: "Reset configuration to defaults?"
        case .importConfig: "Import configuration?"
        }
    }

    var message: String {
        switch self {
        case .wipeToolsets:
            "Clearing every enabled toolset disables memory, terminal, web search, delegation, and most tools on this profile."
        case .resetToDefaults:
            "This replaces customized settings on the selected profile with Hermes default values."
        case .importConfig(_, let clearsToolsets):
            "Settings in the file replace the selected profile's settings, and unsaved changes are discarded."
                + (clearsToolsets ? " The file also clears every enabled toolset, which disables memory, terminal, web search, delegation, and most tools." : "")
        }
    }

    var confirmLabel: String {
        switch self {
        case .wipeToolsets: "Clear Toolsets"
        case .resetToDefaults: "Reset to Defaults"
        case .importConfig: "Import"
        }
    }
}

/// State for the schema-driven Config Editor (`config-settings.tsx`).
struct SettingsConfigState {
    var document: LoadState<ConfigDocument>?
    var schema: LoadState<ConfigSchema>?
    /// Baseline snapshot JSON matching what the gateway last confirmed saved (`configBaselineRef`).
    var baselineJson: String?
    /// In-memory working draft JSON edited by controls before/between saves.
    var draftJson: String?
    var saving = false
    var error: String?
    var notice: String?
    var confirmation: SettingsConfirmation?

    var hasUnsavedChanges: Bool {
        guard let baselineJson, let draftJson else { return false }
        // Untouched (the common case on every redraw): no diff through the core needed.
        if baselineJson == draftJson { return false }
        guard let patch = try? configDiffJson(baseJson: baselineJson, nextJson: draftJson)
        else { return false }
        return patch != "{}"
    }

    mutating func clearForScopeSwitch() {
        document = nil
        schema = nil
        baselineJson = nil
        draftJson = nil
        saving = false
        error = nil
        notice = nil
        confirmation = nil
    }
}

/// Root Batch 8 Settings state observed by `GatewaySettingsView`.
struct SettingsState {
    var selectedPane: SettingsPaneId = .gateways
    /// A Settings pane asked for outside the list (the command palette): Settings pushes it once
    /// the tab shows, and the destination clears it as it closes.
    var paneDeepLink: SettingsPaneId?
    var scope: ProfileScope?
    var searchQuery = ""
    var config = SettingsConfigState()
    var models = SettingsModelsState()
    var providers = SettingsProvidersState()
    var profiles = SettingsProfilesState()
    var cronManage = SettingsCronManageState()
    var memory = SettingsMemoryState()
    var delegation = SettingsDelegationState()
    var messaging = SettingsMessagingState()
    var webhooks = SettingsWebhooksState()
    var vault = SettingsVaultState()
    var billing = SettingsBillingState()
    /// This device's pinned SSH host keys (`HermesAppModel+SettingsHostKeys.swift`): not a gateway's,
    /// so a scope switch keeps them.
    var hostKeys = SettingsHostKeysState()
    /// What this device keeps of the chats (`HermesAppModel+SettingsStorage.swift`).
    var storage = SettingsStorageState()
    /// Status & usage (`HermesAppModel+SettingsStatus.swift`).
    var status = SettingsStatusState()
}

/// Non-observed cancellation/generation bookkeeping for Settings requests.
final class SettingsTasks {
    /// Incremented whenever the active scope changes so stale in-flight responses are dropped.
    var generation = 0
    var oauthPollTask: Task<Void, Never>?
    var memoryOAuthPollTask: Task<Void, Never>?
    var relayPollTask: Task<Void, Never>?
    var telegramOnboardingPollTask: Task<Void, Never>?
    var billingPollTask: Task<Void, Never>?
    /// Each Billing step-up's turn: leaving Billing moves it on, so the abandoned one's late
    /// answer lands nowhere.
    var billingStepUpAttempt = 0
    /// The Telegram setup attempt in flight; cancelled/dismissed attempts invalidate it, so a
    /// late Start/Apply/poll response can't reopen the sheet or start polling (`review P2`).
    var telegramSetupToken: UUID?
    /// Each Status & usage tab's newest read: an older one's answer is not shown over it.
    var statusReads: [StatusUsageTab: Int] = [:]
}

extension HermesAppModel {
    /// Connected gateway/profile scopes available in Settings, reusing Capabilities' ordering (`capabilityScopeOptions`).
    var settingsScopeOptions: [CapabilityScopeOption] {
        capabilityScopeOptions
    }

    /// Resolve the scope for a Settings read. If the selected profile is missing, select
    /// another profile on the same gateway. Keep the selection pinned if the gateway is down.
    @discardableResult
    func ensureSettingsScope() -> ProfileScope? {
        let options = settingsScopeOptions.map(\.scope)
        if let current = settings.scope {
            if options.contains(current) { return current }
            guard let fallback = options.first(where: { $0.gatewayId == current.gatewayId }) else { return nil }
            selectSettingsScope(fallback)
            return fallback
        }
        let next = options.first
        selectSettingsScope(next)
        return next
    }

    /// The scope a write may target: the current one if it is still connected, else `nil`.
    /// Unlike `ensureSettingsScope()` it never switches, so a write can't land on a gateway or
    /// profile the user didn't pick (a dialog confirmed for gateway A must not write to B).
    func settingsWriteScope() -> ProfileScope? {
        guard let current = settings.scope,
              settingsScopeOptions.contains(where: { $0.scope == current })
        else { return nil }
        return current
    }

    /// Switch the target gateway/profile for Settings (`$settingsRequestProfile`), dropping stale drafts.
    func selectSettingsScope(_ next: ProfileScope?) {
        guard settings.scope != next else { return }
        let prevGatewayId = settings.scope?.gatewayId
        settingsTasks.generation &+= 1
        invalidateAdminReveals()
        settingsTasks.oauthPollTask?.cancel()
        settingsTasks.oauthPollTask = nil
        settingsTasks.memoryOAuthPollTask?.cancel()
        settingsTasks.memoryOAuthPollTask = nil
        settingsTasks.relayPollTask?.cancel()
        settingsTasks.relayPollTask = nil
        settingsTasks.telegramOnboardingPollTask?.cancel()
        settingsTasks.telegramOnboardingPollTask = nil
        settingsTasks.telegramSetupToken = nil
        settingsTasks.billingPollTask?.cancel()
        settingsTasks.billingPollTask = nil
        settings.scope = next
        settings.config.clearForScopeSwitch()
        settings.models.clearForScopeSwitch()
        settings.providers.clearForScopeSwitch()
        settings.cronManage.clearForScopeSwitch()
        settings.memory.clearForScopeSwitch()
        settings.delegation.clearForScopeSwitch()
        settings.messaging.clearForScopeSwitch()
        settings.webhooks.clearForScopeSwitch()
        settings.vault.clearForScopeSwitch()
        settings.billing.clearForScopeSwitch()
        settings.status.clearForScopeSwitch()
        // An unresolved charge/upgrade keeps its idempotency key per billing target, so switching
        // back reloads it instead of minting a second key for the same payment (`review P2`).
        settings.billing.reconcilePendingPayments(for: next)
        if prevGatewayId != next?.gatewayId {
            settings.profiles.clearForGatewaySwitch()
        } else {
            settings.profiles.saving = false
            settings.profiles.soulSaving = false
            settings.profiles.soulLoading = false
            settings.profiles.pendingDelete = nil
        }
    }

    /// Clear transient in-memory secrets when navigating away from sensitive panes (`Owner Decision 3`).
    func handleSettingsPaneChanged(_ pane: SettingsPaneId) {
        if pane != .keys {
            clearRevealedEnvSecrets()
            settings.providers.clearKeyDrafts()
        }
        if pane != .providers {
            settings.providers.clearProviderDrafts()
        }
        if pane != .memory {
            settings.memory.clearSecretDrafts()
        }
        if pane != .messaging {
            settings.messaging.clearSecretDrafts()
        }
        if pane != .webhooks {
            settings.webhooks.clearCreatedSecret()
        }
        if pane != .vault {
            settings.vault.clearSecretDrafts()
        }
    }

    /// Clear every pane's secret drafts when the Settings window closes (`Owner Decision 3`).
    func handleSettingsClosed() {
        clearRevealedEnvSecrets()
        settings.providers.clearKeyDrafts()
        settings.providers.clearProviderDrafts()
        settings.memory.clearSecretDrafts()
        settings.messaging.clearSecretDrafts()
        settings.webhooks.clearCreatedSecret()
        settings.vault.clearSecretDrafts()
    }

    /// Deep-link into a specific Settings pane and optional scope.
    func openSettingsPane(_ pane: SettingsPaneId, scope: ProfileScope? = nil) {
        if let scope {
            selectSettingsScope(scope)
        }
        handleSettingsPaneChanged(pane)
        settings.selectedPane = pane
    }

    func stillSettingsScoped(_ scope: ProfileScope, _ generation: Int) -> Bool {
        !isShutDown && settingsTasks.generation == generation && settings.scope == scope
    }

    /// Open an already-validated external `http`/`https` URL in the user's browser (Owner Decision 4).
    func openValidatedExternalUrl(_ raw: String) -> Bool {
        guard let safe = safeExternalBrowserUrl(raw: raw), let url = URL(string: safe) else {
            return false
        }
        openInBrowser?(url)
        return openInBrowser != nil
    }
}
