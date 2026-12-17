// App localization state, RTL tracking, UserDefaults persistence, and gateway pack overlay sync.
// Upstream: `tui_gateway/methods_i18n.py:1-66`, `apps/desktop/src/i18n/{registry.ts,backend-packs.ts}`.

import Foundation
import HermesCore

struct I18nState: Sendable {
    var selectedLocale: String = "en"
    var isRTL: Bool = false
    var availableLanguages: [AppLocaleOption] = AppLocaleOption.bundled
    var gatewayLanguages: [I18nLanguageEntry] = []
    var syncedLocale: String?
    var syncedGatewayId: String?
    var gatewayOverlay: [String: String] = [:]
    var blockedLockedKeys: [String] = []
    var gatewayTooOldMessage: String?
    var lastError: String?
    var isSyncing: Bool = false
}

final class I18nTasks {
    var syncTask: Task<Void, Never>?
    var generation: UInt64 = 0

    func cancelSync() {
        syncTask?.cancel()
        syncTask = nil
        generation &+= 1
    }
}

extension HermesAppModel {
    func restoreI18nPreferences() {
        let normalized = AppLocaleOption.normalize(defaults.string(forKey: I18nDefaults.localeKey))
        i18n.selectedLocale = normalized
        i18n.isRTL = AppLocaleOption.isRTL(normalized)
    }

    func selectAppLocale(_ rawLocale: String) {
        let normalized = AppLocaleOption.normalize(rawLocale, registeredIds: Set(i18n.availableLanguages.map(\.id)))
        defaults.set(normalized, forKey: I18nDefaults.localeKey)
        i18n.selectedLocale = normalized
        i18n.isRTL = AppLocaleOption.isRTL(normalized)
        i18n.gatewayOverlay = [:]
        i18n.blockedLockedKeys = []
        i18n.syncedLocale = nil
        i18n.gatewayTooOldMessage = nil
        i18n.lastError = nil
        i18nTasks.cancelSync()

        if Self.syncsPetAndLanguagePacks, let gatewayId = preferredConnectedGatewayId() {
            i18nTasks.syncTask = Task { [weak self] in
                await self?.syncLanguagePacks(gatewayId: gatewayId)
            }
        } else {
            i18n.isSyncing = false
        }
    }

    func syncLanguagePacks(gatewayId: String, surface: String? = nil) async {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        let targetLocale = AppLocaleOption.normalize(i18n.selectedLocale)
        guard isConnected(gatewayId) else { return }

        i18nTasks.generation &+= 1
        let gen = i18nTasks.generation
        let profile = selectedProfile(for: gatewayId)

        i18n.isSyncing = true
        i18n.lastError = nil
        i18n.gatewayTooOldMessage = nil

        do {
            let languagesOutcome = try await client.i18nLanguages(
                gatewayId: gatewayId,
                profile: profile
            )
            guard !Task.isCancelled,
                  isLifecycleActive(lifecycle),
                  i18nTasks.generation == gen,
                  isConnected(gatewayId),
                  i18n.selectedLocale == targetLocale
            else {
                if i18nTasks.generation == gen { i18n.isSyncing = false }
                return
            }

            i18n.gatewayLanguages = languagesOutcome.languages
            i18n.availableLanguages = AppLocaleOption.merged(with: languagesOutcome.languages)

            if targetLocale == "en" {
                i18n.gatewayOverlay = [:]
                i18n.blockedLockedKeys = []
                i18n.syncedLocale = "en"
                i18n.syncedGatewayId = gatewayId
                i18n.isSyncing = false
                return
            }

            let catalogOutcome = try await client.i18nCatalog(
                gatewayId: gatewayId,
                profile: profile,
                lang: targetLocale,
                surface: surface
            )
            guard !Task.isCancelled,
                  i18nTasks.generation == gen,
                  isConnected(gatewayId),
                  i18n.selectedLocale == targetLocale
            else {
                if i18nTasks.generation == gen { i18n.isSyncing = false }
                return
            }

            let filtered = LocalizationCatalog.filterOverlay(catalogOutcome.messages)
            i18n.gatewayOverlay = filtered.filtered
            var blocked = Set(catalogOutcome.blockedLockedKeys)
            blocked.formUnion(filtered.blocked)
            i18n.blockedLockedKeys = blocked.sorted()
            i18n.syncedLocale = AppLocaleOption.normalize(catalogOutcome.lang)
            i18n.syncedGatewayId = gatewayId
            i18n.isSyncing = false
        } catch {
            guard i18nTasks.generation == gen,
                  isConnected(gatewayId),
                  i18n.selectedLocale == targetLocale
            else {
                if i18nTasks.generation == gen { i18n.isSyncing = false }
                return
            }
            i18n.isSyncing = false
            if error.isGatewayTooOld {
                i18n.gatewayOverlay = [:]
                i18n.gatewayTooOldMessage = "This gateway is too old to serve backend language packs (\(error.hermesMessage)). Bundled desktop languages remain active."
            } else {
                i18n.lastError = error.hermesMessage
            }
        }
    }

    func resetI18nOnDisconnect(gatewayId: String? = nil) {
        let shouldClear: Bool
        if let gatewayId {
            shouldClear = i18n.syncedGatewayId == gatewayId
                || !gateways.contains(where: { $0.id != gatewayId && isConnected($0.id) })
        } else {
            shouldClear = true
        }
        guard shouldClear else { return }

        i18nTasks.cancelSync()
        i18n.gatewayOverlay = [:]
        i18n.blockedLockedKeys = []
        i18n.gatewayLanguages = []
        i18n.availableLanguages = AppLocaleOption.bundled
        i18n.syncedLocale = nil
        i18n.syncedGatewayId = nil
        i18n.gatewayTooOldMessage = nil
        i18n.lastError = nil
        i18n.isSyncing = false
    }

    func localized(_ key: String, fallback: String? = nil) -> String {
        LocalizationCatalog.resolve(
            key: key,
            lang: i18n.selectedLocale,
            gatewayOverlay: i18n.gatewayOverlay,
            fallback: fallback
        )
    }

    func isLockedEnglishOnlyKey(_ key: String) -> Bool {
        i18nIsLockedEnglishOnlyKey(key: key)
    }

    var lockedEnglishOnlyKeys: [String] {
        i18nLockedEnglishOnlyKeys()
    }

    private func preferredConnectedGatewayId() -> String? {
        if let id = focusedTab?.gatewayId, isConnected(id) { return id }
        if let id = selectedTab?.gatewayId, isConnected(id) { return id }
        return gateways.first(where: { isConnected($0.id) })?.id
    }
}

extension Error {
    /// True when the gateway rejected a newer RPC or REST route (`-32601` / missing endpoint).
    var isGatewayTooOld: Bool {
        if let hermes = self as? HermesError {
            switch hermes {
            case .Rpc(code: -32601, _), .Unavailable:
                return true
            default:
                break
            }
        }
        let msg = hermesMessage
        return msg.localizedCaseInsensitiveContains("gateway is too old")
            || msg.localizedCaseInsensitiveContains("method not found")
            || msg.contains("-32601")
    }
}
