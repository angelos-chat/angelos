// Localization catalog, 9 bundled desktop languages, and English-only security/billing/legal locklist.
// Upstream: `agent/i18n_languages.py:23-62`, `tui_gateway/methods_i18n.py:1-66`,
// `apps/desktop/src/i18n/{languages.ts,registry.ts,backend-packs.ts,en_*.ts}`.
// Owner Decision 4: wire the 9 desktop languages; security, billing, and legal keys stay English-only.
// The rules, languages and strings live in the core (`core/src/i18n.rs`).

import Foundation
import HermesCore

enum I18nDefaults {
    static let localeKey = "hermes.app.locale"
}

/// A language the app can show.
typealias AppLocaleOption = I18nLocaleOption

extension I18nLocaleOption: Identifiable, @unchecked Sendable {}

extension AppLocaleOption {
    var isRTL: Bool { isRtl }

    /// The exact 9 languages bundled by Hermes desktop, in desktop's order.
    static var bundled: [AppLocaleOption] { i18nBundledLocales() }

    /// A user/config locale string as an app language: desktop's alias table first, then a bundled
    /// or registered id, falling back to `"en"` (`apps/desktop/src/i18n/languages.ts:220-234`).
    static func normalize(_ raw: String?, registeredIds: Set<String> = []) -> String {
        i18nNormalizeAppLocale(raw: raw, registeredIds: Array(registeredIds))
    }

    /// Canonicalize a gateway-offered pack id while preserving unknown pack ids (`registry.ts:73`).
    static func normalizeForRegistration(_ raw: String) -> String { i18nNormalizeForRegistration(raw: raw) }

    static func isRTL(_ lang: String) -> Bool { i18nAppLocaleIsRtl(lang: lang) }

    static func option(for lang: String) -> AppLocaleOption { i18nAppLocaleOption(lang: lang) }

    /// The bundled languages with the gateway's packs merged in.
    static func merged(with entries: [I18nLanguageEntry]) -> [AppLocaleOption] {
        i18nMergeAvailableLocales(entries: entries)
    }
}

enum LocalizationCatalog {
    /// Canonical English-only strings for every static locked security, billing, and legal key.
    /// Owner Decision 4: these are never machine-translated and never overridden by gateway overlays.
    static var englishOnlyMessages: [String: String] { i18nEnglishOnlyMessages() }

    /// Bundled UI translations sourced verbatim from desktop locales, by language.
    static var bundledMessages: [String: [String: String]] {
        Dictionary(uniqueKeysWithValues: AppLocaleOption.bundled.map { ($0.id, i18nBundledMessages(lang: $0.id)) })
    }

    /// Strips any locked security, billing, or legal keys so gateway overlay tables never hold
    /// translated overrides for protected wording.
    static func filterOverlay(_ raw: [String: String]) -> (filtered: [String: String], blocked: [String]) {
        let result = i18nFilterOverlay(raw: raw)
        return (result.filtered, result.blocked)
    }

    static func resolve(
        key: String,
        lang: String,
        gatewayOverlay: [String: String] = [:],
        fallback: String? = nil
    ) -> String {
        i18nResolve(key: key, lang: lang, gatewayOverlay: gatewayOverlay, fallback: fallback)
    }
}
