//! Batch 9 Slice 7: Internationalization (`i18n.languages`, `i18n.catalog`) and
//! English-only security/billing/legal locklist.
//!
//! Upstream references:
//! - `tui_gateway/methods_i18n.py:1-66` (`i18n.languages`, `i18n.catalog`)
//! - `tui_gateway/contracts/i18n.py:1-58` (`LanguageOption`, `I18nLanguagesResult`, `I18nCatalogParams`)
//! - `agent/i18n_languages.py:22-78` (`BUNDLED_LANGUAGE_INFO`: `"ar"` RTL)
//! - `apps/desktop/src/i18n/languages.ts:15-72` (9 desktop locales)
//! - `apps/desktop/src/i18n/backend-packs.ts:1-136`
//!
//! Owner Decision 4: never machine-translate security, billing, or legal wording —
//! those keys remain strictly English-only and any backend overlay overriding them is filtered.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{str_field, str_list};
use crate::settings::map_old_gateway_error;

/// Canonical locked i18n keys that must always remain in English (Owner Decision 4),
/// sourced verbatim from `apps/desktop/src/i18n/en*.ts`.
pub const LOCKED_ENGLISH_ONLY_KEYS: &[&str] = &[
    // Legal / Terms / Privacy / Disclosures (`en_notices.ts`, `en_connector_card.ts`, `en_catalog.ts`, `en.ts`)
    "butterbar.legal.before",
    "butterbar.legal.terms",
    "butterbar.legal.between",
    "butterbar.legal.privacy",
    "butterbar.legal.after",
    "connectors.disclaimer",
    "catalog.license",
    "catalog.installDescription",
    "catalog.installHint",
    "sendDiagnostics.privacyNotice",
    // Billing / Credits / Plan (`en_billing.ts`, `en_error_codes.ts`, `en_error_layers.ts`, `en.ts`)
    "billingBlock.titleNous",
    "billingBlock.titleProvider",
    "billingBlock.fallbackMessage",
    "billingBlock.openBilling",
    "billingBlock.addCredits",
    "billingBlock.dismiss",
    "assistant.thread.errorCodes.billing.title",
    "assistant.thread.errorCodes.billing.body",
    "assistant.thread.errorLayers.billing",
    "assistant.thread.errorLayerBodies.billing",
    "assistant.thread.errorOpenBillingSettings",
    // Plugin update consent, security scans & deep links (`en_plugin_update.ts`, `en_catalog_install.ts`, `en_deep_links.ts`)
    "skills.plugins.updateConsentTitle",
    "skills.plugins.updateConsentBody",
    "skills.plugins.updateConsentConfirm",
    "skills.plugins.updateScanTitle",
    "skills.plugins.updateScanBody",
    "skills.plugins.updateScanBlocked",
    "skills.plugins.updateScanConfirm",
    "assistant.catalogInstall.securityHeading",
    "assistant.catalogInstall.scan.passed",
    "assistant.catalogInstall.scan.warnings",
    "assistant.catalogInstall.scan.failed",
    "skillDeepLink.installDescription",
    // Security, trust, Daybreak & YOLO (`en.ts`, `en_gateway_host.ts`, `en_delegation_routing.ts`)
    "settings.gateway.sshTrustHint",
    "settings.gateway.lanUnencrypted",
    "settings.gateway.modeLanDetail",
    "settings.gateway.plainTextConfirmTitle",
    "settings.gateway.plainTextConfirmDesc",
    "commandCenter.maintenance.securityAudit",
    "commandCenter.maintenance.securityAuditDesc",
    "settings.model.subagents.routing.daybreakHint",
    "shell.statusbar.yoloOn",
    "shell.statusbar.yoloOff",
    "desktop.yoloArmed",
    "desktop.yoloOff",
    "desktop.yoloSystem",
    "desktop.yoloTitle",
    "desktop.yoloToggleFailed",
];

const LOCKED_ENGLISH_PREFIXES: &[&str] = &[
    "butterbar.legal.",
    "billingBlock.",
    "assistant.thread.errorCodes.billing.",
    "skills.plugins.updateConsent",
    "skills.plugins.updateScan",
    "assistant.catalogInstall.scan.",
];

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct I18nLanguageEntry {
    pub id: String,
    pub endonym: String,
    pub rtl: bool,
    pub source: String,
    pub surfaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct I18nLanguagesOutcome {
    pub languages: Vec<I18nLanguageEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct I18nCatalogOutcome {
    pub lang: String,
    pub surface: String,
    pub messages: HashMap<String, String>,
    pub blocked_locked_keys: Vec<String>,
}

/// Normalize a locale tag matching desktop's `normalizeLocaleId` (`registry.ts:73`).
#[uniffi::export]
pub fn i18n_normalize_locale(raw: String) -> String {
    raw.trim().to_ascii_lowercase().replace('_', "-")
}

/// Whether `lang` uses right-to-left layout (`ar` and regional subtags per `BUNDLED_LANGUAGE_INFO`).
#[uniffi::export]
pub fn i18n_is_rtl_locale(lang: String) -> bool {
    let norm = i18n_normalize_locale(lang);
    let base = norm.split('-').next().unwrap_or("");
    matches!(base, "ar" | "he" | "fa" | "ur")
}

/// Whether a dotted translation key is security/billing/legal wording restricted to English only.
#[uniffi::export]
pub fn i18n_is_locked_english_only_key(key: String) -> bool {
    let trimmed = key.trim();
    if LOCKED_ENGLISH_ONLY_KEYS.contains(&trimmed) {
        return true;
    }
    LOCKED_ENGLISH_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// Canonical English-only locked keys exported for SwiftUI / tests / diagnostics.
#[uniffi::export]
pub fn i18n_locked_english_only_keys() -> Vec<String> {
    LOCKED_ENGLISH_ONLY_KEYS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

// MARK: - App-language rules (moved from `AppLocalization.swift` / `HermesAppModel+I18n.swift`)
//
// What follows is locale-independent: the 9 bundled desktop languages, desktop's alias table, how a
// raw locale string becomes an app language, how a gateway overlay is filtered, how a key resolves
// (locked English-only wording first, then overlay, bundled, English) and how gateway packs merge
// into the language list. Each platform keeps its own UI string resources around these rules.

/// One language the app can show (`AppLocalization.swift:13-33`, `apps/desktop/src/i18n/languages.ts:17-71`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct I18nLocaleOption {
    pub id: String,
    pub endonym: String,
    pub english_name: String,
    pub is_rtl: bool,
}

/// A gateway catalog split into what may overlay the bundled strings and the locked keys it tried to override.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct I18nOverlayFilter {
    pub filtered: HashMap<String, String>,
    /// Sorted.
    pub blocked: Vec<String>,
}

/// The exact 9 languages bundled by Hermes desktop (`agent/i18n_languages.py:23-41`).
const BUNDLED_LOCALES: &[(&str, &str, &str, bool)] = &[
    ("en", "English", "English", false),
    ("zh", "简体中文", "Simplified Chinese", false),
    ("zh-hant", "繁體中文", "Traditional Chinese", false),
    ("ja", "日本語", "Japanese", false),
    ("ar", "العربية", "Arabic", true),
    ("ru", "Русский", "Russian", false),
    ("fr", "Français", "French", false),
    ("de", "Deutsch", "German", false),
    ("es", "Español", "Spanish", false),
];

/// Desktop's alias mapping (`apps/desktop/src/i18n/languages.ts:133-210`), keyed by normalized tag.
const LOCALE_ALIASES: &[(&str, &str)] = &[
    ("en", "en"), ("en-us", "en"), ("en-gb", "en"), ("english", "en"),
    ("zh", "zh"), ("zh-cn", "zh"), ("zh-hans", "zh"), ("zh-hans-cn", "zh"), ("zh-sg", "zh"),
    ("chinese", "zh"), ("mandarin", "zh"),
    ("zh-tw", "zh-hant"), ("zh-hk", "zh-hant"), ("zh-mo", "zh-hant"),
    ("zh-hant", "zh-hant"), ("zh-hant-tw", "zh-hant"), ("zh-hant-hk", "zh-hant"),
    ("ja", "ja"), ("ja-jp", "ja"), ("japanese", "ja"),
    ("ar", "ar"), ("ar-sa", "ar"), ("ar-ae", "ar"), ("ar-eg", "ar"), ("arabic", "ar"), ("العربية", "ar"),
    ("ru", "ru"), ("ru-ru", "ru"), ("ru-by", "ru"), ("ru-kz", "ru"),
    ("russian", "ru"), ("russian-russian", "ru"), ("русский", "ru"), ("руский", "ru"),
    ("fr", "fr"), ("fr-fr", "fr"), ("fr-be", "fr"), ("fr-ca", "fr"), ("fr-ch", "fr"),
    ("french", "fr"), ("français", "fr"), ("francais", "fr"),
    ("de", "de"), ("de-de", "de"), ("de-at", "de"), ("de-ch", "de"), ("german", "de"), ("deutsch", "de"),
    ("es", "es"), ("es-es", "es"), ("es-mx", "es"), ("es-ar", "es"), ("es-419", "es"),
    ("spanish", "es"), ("español", "es"), ("espanol", "es"),
];

/// Canonical English wording for the static locked keys, verbatim from `apps/desktop/src/i18n/en*.ts`.
/// Owner Decision 4: never machine-translated and never overridden by gateway overlays.
const ENGLISH_ONLY_MESSAGES: &[(&str, &str)] = &[
    ("butterbar.legal.before", "Use of Hermes Agent is subject to our "),
    ("butterbar.legal.terms", "Terms of Service"),
    ("butterbar.legal.between", " and "),
    ("butterbar.legal.privacy", "Privacy Policy"),
    ("butterbar.legal.after", "."),
    ("connectors.disclaimer", "Connecting is optional. Only authorize the apps you want Hermes to use."),
    ("catalog.license", "License"),
    ("catalog.installDescription", "This skill will be available in new sessions. Only install sources you trust."),
    ("catalog.installHint", "Review the source before installing. Changes apply to new sessions."),
    ("sendDiagnostics.privacyNotice", "This uploads a debug bundle to Nous-internal storage (not a public paste). It includes system info (OS, versions, provider, which API keys are configured — never the keys themselves) and full agent, gateway, and desktop logs (up to 512 KB each), which likely contain conversation content, tool outputs, and file paths. Secrets are redacted before upload. The bundle is viewable only by Nous staff and allowlisted Discord moderators, and auto-deletes after 14 days."),
    ("billingBlock.titleNous", "Out of Nous credits"),
    ("billingBlock.fallbackMessage", "Your account is out of credits. Add credits to keep going."),
    ("billingBlock.openBilling", "Open billing"),
    ("billingBlock.addCredits", "Add credits"),
    ("billingBlock.dismiss", "Dismiss"),
    ("assistant.thread.errorLayers.billing", "Out of credits"),
    ("assistant.thread.errorLayerBodies.billing", "Your account has no credits left for this provider. Top up or switch provider, then send again."),
    ("assistant.thread.errorOpenBillingSettings", "Open billing settings"),
    ("skills.plugins.updateConsentConfirm", "Apply update"),
    ("skills.plugins.updateScanConfirm", "Update anyway"),
    ("assistant.catalogInstall.securityHeading", "Security"),
    ("assistant.catalogInstall.scan.passed", "Scan passed"),
    ("assistant.catalogInstall.scan.warnings", "Scan found warnings"),
    ("assistant.catalogInstall.scan.failed", "Scan failed"),
    ("skillDeepLink.installDescription", "This skill will be available in new sessions. Only install sources you trust."),
    ("settings.gateway.sshTrustHint", "The first presented host key is trusted and pinned; later changes fail closed."),
    ("settings.gateway.lanUnencrypted", "The connection is not encrypted: others on this network could read what you send and receive."),
    ("settings.gateway.plainTextConfirmTitle", "Store the gateway token in plain text?"),
    ("settings.gateway.plainTextConfirmDesc", "No OS keyring service was found on this machine, so the token would be saved unencrypted in the app’s connection settings file, readable by any process running as this user. Install or enable your system keychain (GNOME Keyring or KWallet on Linux) for encrypted storage."),
    ("commandCenter.maintenance.securityAudit", "Security audit"),
    ("commandCenter.maintenance.securityAuditDesc", "Scan config and skills for risky settings"),
    ("settings.model.subagents.routing.daybreakHint", "OpenAI trusted access with reduced guardrails, for this route only."),
    ("shell.statusbar.yoloOn", "YOLO on — auto-approving dangerous commands. Shift+click toggles globally."),
    ("shell.statusbar.yoloOff", "YOLO off. Shift+click toggles globally."),
    ("desktop.yoloArmed", "YOLO armed for this chat"),
    ("desktop.yoloOff", "YOLO off"),
    ("desktop.yoloTitle", "YOLO"),
    ("desktop.yoloToggleFailed", "Could not toggle YOLO"),
];

type Catalog = &'static [(&'static str, &'static str)];

/// Bundled translations for the shared dotted keys, verbatim from desktop's locales (`apps/desktop/src/i18n/`).
const BUNDLED_MESSAGES: &[(&str, Catalog)] = &[
    ("en", &[
        ("common.save", "Save"), ("common.cancel", "Cancel"), ("common.close", "Close"),
        ("common.confirm", "Confirm"), ("common.delete", "Delete"), ("common.done", "Done"),
        ("common.refresh", "Refresh"), ("common.send", "Send"), ("common.stop", "Stop"), ("common.copy", "Copy"),
        ("settings.title", "Settings"), ("settings.general.appearance", "Appearance"),
        ("language.label", "Language"), ("language.description", "Choose the language for the desktop interface."),
        ("nav.capabilities", "Capabilities"), ("nav.commandCenter", "Command Center"),
    ]),
    ("zh", &[
        ("common.save", "保存"), ("common.cancel", "取消"), ("common.close", "关闭"),
        ("common.confirm", "确认"), ("common.delete", "删除"), ("common.done", "完成"),
        ("common.refresh", "刷新"), ("common.send", "发送"), ("common.stop", "停止"), ("common.copy", "复制"),
        ("settings.title", "设置"), ("settings.general.appearance", "外观"),
        ("language.label", "语言"), ("language.description", "选择桌面界面的语言。"),
        ("nav.capabilities", "技能与工具"), ("nav.commandCenter", "命令中心"),
    ]),
    ("zh-hant", &[
        ("common.save", "儲存"), ("common.cancel", "取消"), ("common.close", "關閉"),
        ("common.confirm", "確認"), ("common.delete", "刪除"), ("common.done", "完成"),
        ("common.refresh", "重新整理"), ("common.send", "傳送"), ("common.stop", "停止"), ("common.copy", "複製"),
        ("settings.title", "設定"), ("settings.general.appearance", "外觀"),
        ("language.label", "語言"), ("language.description", "選擇桌面介面的語言。"),
        ("nav.capabilities", "技能與工具"), ("nav.commandCenter", "命令中心"),
    ]),
    ("ja", &[
        ("common.save", "保存"), ("common.cancel", "キャンセル"), ("common.close", "閉じる"),
        ("common.confirm", "確認"), ("common.delete", "削除"), ("common.done", "完了"),
        ("common.refresh", "更新"), ("common.send", "送信"), ("common.stop", "停止"), ("common.copy", "コピー"),
        ("settings.title", "設定"), ("settings.general.appearance", "外観"),
        ("language.label", "言語"), ("language.description", "デスクトップインターフェイスの言語を選択します。"),
        ("nav.capabilities", "スキルとツール"), ("nav.commandCenter", "コマンドセンター"),
    ]),
    ("ar", &[
        ("common.save", "حفظ"), ("common.cancel", "إلغاء"), ("common.close", "إغلاق"),
        ("common.confirm", "تأكيد"), ("common.delete", "حذف"), ("common.done", "تم"),
        ("common.refresh", "تحديث"), ("common.send", "إرسال"), ("common.stop", "إيقاف"), ("common.copy", "نسخ"),
        ("settings.title", "الإعدادات"), ("settings.general.appearance", "المظهر"),
        ("language.label", "اللغة"), ("language.description", "اختر لغة واجهة سطح المكتب."),
        ("nav.capabilities", "المهارات"), ("nav.commandCenter", "مركز الأوامر"),
    ]),
    ("ru", &[
        ("common.save", "Сохранить"), ("common.cancel", "Отмена"), ("common.close", "Закрыть"),
        ("common.confirm", "Подтвердить"), ("common.delete", "Удалить"), ("common.done", "Готово"),
        ("common.refresh", "Обновить"), ("common.send", "Отправить"), ("common.stop", "Стоп"), ("common.copy", "Копировать"),
        ("settings.title", "Настройки"), ("settings.general.appearance", "Внешний вид"),
        ("language.label", "Язык"), ("language.description", "Выберите язык интерфейса приложения."),
        ("nav.capabilities", "Возможности"), ("nav.commandCenter", "Командный центр"),
    ]),
    ("fr", &[
        ("common.save", "Enregistrer les modifications"), ("common.cancel", "Annuler"), ("common.close", "Fermer"),
        ("common.confirm", "Confirmer"), ("common.delete", "Supprimer"), ("common.done", "Terminé"),
        ("common.refresh", "Actualiser"), ("common.send", "Envoyer"), ("common.stop", "Arrêter"), ("common.copy", "Copier"),
        ("settings.title", "Paramètres"), ("settings.general.appearance", "Apparence"),
        ("language.label", "Langue"), ("language.description", "Choisissez la langue de l'interface du desktop."),
        ("nav.capabilities", "Capacités"), ("nav.commandCenter", "Centre de commandes"),
    ]),
    ("de", &[
        ("common.save", "Änderungen speichern"), ("common.cancel", "Abbrechen"), ("common.close", "Schließen"),
        ("common.confirm", "Bestätigen"), ("common.delete", "Löschen"), ("common.done", "Fertig"),
        ("common.refresh", "Aktualisieren"), ("common.send", "Senden"), ("common.stop", "Stopp"), ("common.copy", "Kopieren"),
        ("settings.title", "Einstellungen"), ("settings.general.appearance", "Darstellung"),
        ("language.label", "Sprache"), ("language.description", "Wählen Sie die Sprache der Desktop-Oberfläche."),
        ("nav.capabilities", "Fähigkeiten"), ("nav.commandCenter", "Command Center"),
    ]),
    ("es", &[
        ("common.save", "Guardar cambios"), ("common.cancel", "Cancelar"), ("common.close", "Cerrar"),
        ("common.confirm", "Confirmar"), ("common.delete", "Eliminar"), ("common.done", "Listo"),
        ("common.refresh", "Actualizar"), ("common.send", "Enviar"), ("common.stop", "Detener"), ("common.copy", "Copiar"),
        ("settings.title", "Configuración"), ("settings.general.appearance", "Apariencia"),
        ("language.label", "Idioma"), ("language.description", "Elige el idioma de la interfaz de escritorio."),
        ("nav.capabilities", "Capacidades"), ("nav.commandCenter", "Centro de comandos"),
    ]),
];

fn locale_option(&(id, endonym, english_name, is_rtl): &(&str, &str, &str, bool)) -> I18nLocaleOption {
    I18nLocaleOption {
        id: id.to_owned(),
        endonym: endonym.to_owned(),
        english_name: english_name.to_owned(),
        is_rtl,
    }
}

fn locale_alias(normalized: &str) -> Option<&'static str> {
    LOCALE_ALIASES.iter().find(|(k, _)| *k == normalized).map(|(_, v)| *v)
}

fn lookup(catalog: Catalog, key: &str) -> Option<&'static str> {
    catalog.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn bundled_catalog(lang: &str) -> Option<Catalog> {
    BUNDLED_MESSAGES.iter().find(|(id, _)| *id == lang).map(|(_, c)| *c)
}

/// The 9 bundled desktop languages, in desktop's order.
#[uniffi::export]
pub fn i18n_bundled_locales() -> Vec<I18nLocaleOption> {
    BUNDLED_LOCALES.iter().map(locale_option).collect()
}

/// A user/config locale string as an app language: desktop's alias table first, then a bundled or
/// [registered_ids] id, else `"en"` (`apps/desktop/src/i18n/languages.ts:220-234`).
#[uniffi::export]
pub fn i18n_normalize_app_locale(raw: Option<String>, registered_ids: Vec<String>) -> String {
    let trimmed = raw.as_deref().unwrap_or("").trim();
    if trimmed.is_empty() {
        return "en".into();
    }
    let normalized = i18n_normalize_locale(trimmed.to_owned());
    if let Some(alias) = locale_alias(&normalized) {
        return alias.into();
    }
    let known = BUNDLED_LOCALES.iter().any(|(id, ..)| *id == normalized)
        || registered_ids.iter().any(|id| *id == normalized);
    if known { normalized } else { "en".into() }
}

/// A gateway-offered pack id, canonicalized but kept when unknown (`registry.ts:73`).
#[uniffi::export]
pub fn i18n_normalize_for_registration(raw: String) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = i18n_normalize_locale(trimmed.to_owned());
    locale_alias(&normalized).map(str::to_owned).unwrap_or(normalized)
}

/// Whether the app language [lang] normalizes to is laid out right to left.
#[uniffi::export]
pub fn i18n_app_locale_is_rtl(lang: String) -> bool {
    i18n_is_rtl_locale(i18n_normalize_app_locale(Some(lang), Vec::new()))
}

/// The bundled language [lang] normalizes to, else English.
#[uniffi::export]
pub fn i18n_app_locale_option(lang: String) -> I18nLocaleOption {
    let normalized = i18n_normalize_app_locale(Some(lang), Vec::new());
    locale_option(
        BUNDLED_LOCALES
            .iter()
            .find(|(id, ..)| *id == normalized)
            .unwrap_or(&BUNDLED_LOCALES[0]),
    )
}

/// Canonical English wording for every static locked key.
#[uniffi::export]
pub fn i18n_english_only_messages() -> HashMap<String, String> {
    ENGLISH_ONLY_MESSAGES
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// The bundled translations for exactly [lang] (an app-language id); empty when none are bundled.
#[uniffi::export]
pub fn i18n_bundled_messages(lang: String) -> HashMap<String, String> {
    bundled_catalog(&lang)
        .unwrap_or(&[])
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// Drop locked keys (reported in `blocked`) and empty values from a gateway catalog, so an overlay
/// never holds a translated override for protected wording.
#[uniffi::export]
pub fn i18n_filter_overlay(raw: HashMap<String, String>) -> I18nOverlayFilter {
    let mut filtered = HashMap::new();
    let mut blocked = Vec::new();
    for (key, value) in raw {
        if i18n_is_locked_english_only_key(key.clone()) {
            blocked.push(key);
        } else if !value.is_empty() {
            filtered.insert(key, value);
        }
    }
    blocked.sort();
    I18nOverlayFilter { filtered, blocked }
}

/// The text for [key] in [lang]: a locked key is always its English wording; otherwise the
/// gateway overlay (never for English), the bundled translation, bundled English, then
/// [fallback], then the key itself (`AppLocalization.swift` `LocalizationCatalog.resolve`).
#[uniffi::export]
pub fn i18n_resolve(
    key: String,
    lang: String,
    gateway_overlay: HashMap<String, String>,
    fallback: Option<String>,
) -> String {
    let english = bundled_catalog("en").and_then(|c| lookup(c, &key));
    let english_only = lookup(ENGLISH_ONLY_MESSAGES, &key);
    if i18n_is_locked_english_only_key(key.clone()) {
        return english_only.or(english).map(str::to_owned).or(fallback).unwrap_or(key);
    }
    let normalized = i18n_normalize_app_locale(Some(lang), Vec::new());
    if normalized != "en" {
        if let Some(overlay) = gateway_overlay.get(&key).filter(|v| !v.is_empty()) {
            return overlay.clone();
        }
    }
    if let Some(localized) = bundled_catalog(&normalized).and_then(|c| lookup(c, &key)).filter(|v| !v.is_empty()) {
        return localized.to_owned();
    }
    english.or(english_only).map(str::to_owned).or(fallback).unwrap_or(key)
}

/// The language list once a gateway's packs are known: the bundled 9 first (a gateway endonym or
/// RTL flag refines a bundled entry), then each new pack id once (`HermesAppModel+I18n.swift`
/// `mergeAvailableLocales`).
#[uniffi::export]
pub fn i18n_merge_available_locales(entries: Vec<I18nLanguageEntry>) -> Vec<I18nLocaleOption> {
    let mut result = i18n_bundled_locales();
    for entry in entries {
        let normalized = i18n_normalize_for_registration(entry.id);
        if let Some(existing) = result.iter_mut().find(|o| o.id == normalized) {
            if !entry.endonym.is_empty() {
                existing.endonym = entry.endonym;
            }
            existing.is_rtl = existing.is_rtl || entry.rtl;
        } else if !normalized.is_empty() {
            let endonym = if entry.endonym.is_empty() { normalized.clone() } else { entry.endonym };
            let is_rtl = entry.rtl || i18n_app_locale_is_rtl(normalized.clone());
            result.push(I18nLocaleOption {
                id: normalized.clone(),
                endonym,
                english_name: normalized,
                is_rtl,
            });
        }
    }
    result
}

fn validate_surface(surface: Option<&str>) -> Result<&'static str> {
    let raw = surface.unwrap_or("desktop").trim();
    match raw {
        "" | "desktop" => Ok("desktop"),
        "core" => Ok("core"),
        "tui" => Ok("tui"),
        other => Err(HermesError::InvalidConfig {
            message: format!("Unsupported i18n surface: {other}"),
        }),
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Fetch all languages offered by gateway/overlay/plugin packs (`i18n.languages`, `methods_i18n.py`).
    pub async fn i18n_languages(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<I18nLanguagesOutcome> {
        let p = with_profile(params(json!({})), &profile);
        let v = self
            .call(&gateway_id, "i18n.languages", p)
            .await
            .map_err(|e| map_old_gateway_error("list available languages", e))?;
        let rows = v
            .get("languages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let languages = rows
            .iter()
            .filter_map(|row| {
                let id = i18n_normalize_locale(str_field(row, "id"));
                if id.is_empty() {
                    return None;
                }
                let endonym = {
                    let e = str_field(row, "endonym");
                    if e.is_empty() { id.clone() } else { e }
                };
                Some(I18nLanguageEntry {
                    id: id.clone(),
                    endonym,
                    rtl: row
                        .get("rtl")
                        .and_then(Value::as_bool)
                        .unwrap_or_else(|| i18n_is_rtl_locale(id)),
                    source: {
                        let s = str_field(row, "source");
                        if s.is_empty() { "bundled".into() } else { s }
                    },
                    surfaces: str_list(row.get("surfaces")),
                })
            })
            .collect();
        Ok(I18nLanguagesOutcome { languages })
    }

    /// Fetch overlay/pack catalog strings (`i18n.catalog`, `methods_i18n.py`), dropping any
    /// translation override on English-only security/billing/legal keys (`Owner Decision 4`).
    pub async fn i18n_catalog(
        &self,
        gateway_id: String,
        profile: Option<String>,
        lang: String,
        surface: Option<String>,
    ) -> Result<I18nCatalogOutcome> {
        let clean_lang = i18n_normalize_locale(lang);
        if clean_lang.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Language id is required.".into(),
            });
        }
        let surf = validate_surface(surface.as_deref())?;
        let p = with_profile(params(json!({ "lang": clean_lang, "surface": surf })), &profile);
        let v = self
            .call(&gateway_id, "i18n.catalog", p)
            .await
            .map_err(|e| map_old_gateway_error("load language catalog", e))?;
        let resolved_lang = {
            let l = i18n_normalize_locale(str_field(&v, "lang"));
            if l.is_empty() { clean_lang } else { l }
        };
        let resolved_surface = {
            let s = str_field(&v, "surface");
            if s.is_empty() { surf.to_owned() } else { s }
        };
        let mut messages = HashMap::new();
        let mut blocked = Vec::new();
        if let Some(obj) = v.get("messages").and_then(Value::as_object) {
            for (k, val) in obj {
                let Some(text) = val.as_str() else { continue };
                if resolved_lang != "en" && i18n_is_locked_english_only_key(k.clone()) {
                    blocked.push(k.clone());
                } else {
                    messages.insert(k.clone(), text.to_owned());
                }
            }
        }
        blocked.sort();
        Ok(I18nCatalogOutcome {
            lang: resolved_lang,
            surface: resolved_surface,
            messages,
            blocked_locked_keys: blocked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_locales_and_detects_rtl() {
        assert_eq!(i18n_normalize_locale(" zh_Hant ".into()), "zh-hant");
        assert!(i18n_is_rtl_locale("ar".into()));
        assert!(i18n_is_rtl_locale("ar_EG".into()));
        assert!(!i18n_is_rtl_locale("ja".into()));
    }

    #[test]
    fn locklist_covers_legal_billing_and_security_keys() {
        assert!(i18n_is_locked_english_only_key("butterbar.legal.terms".into()));
        assert!(i18n_is_locked_english_only_key("billingBlock.titleNous".into()));
        assert!(i18n_is_locked_english_only_key("skills.plugins.updateScanBlocked".into()));
        assert!(i18n_is_locked_english_only_key("settings.gateway.sshTrustHint".into()));
        assert!(i18n_is_locked_english_only_key("shell.statusbar.yoloOn".into()));
        assert!(i18n_is_locked_english_only_key("desktop.yoloArmed".into()));
        assert!(!i18n_is_locked_english_only_key("common.save".into()));
    }

    fn ids(options: &[I18nLocaleOption]) -> Vec<&str> {
        options.iter().map(|o| o.id.as_str()).collect()
    }

    #[test]
    fn bundles_nine_desktop_languages_with_only_arabic_rtl() {
        let bundled = i18n_bundled_locales();
        assert_eq!(ids(&bundled), ["en", "zh", "zh-hant", "ja", "ar", "ru", "fr", "de", "es"]);
        let rtl: Vec<_> = bundled.iter().filter(|o| o.is_rtl).map(|o| o.id.as_str()).collect();
        assert_eq!(rtl, ["ar"]);
        // Every bundled language has a catalog, and every catalog has the same keys as English.
        let en = i18n_bundled_messages("en".into());
        for option in &bundled {
            let catalog = i18n_bundled_messages(option.id.clone());
            let mut keys: Vec<_> = catalog.keys().collect();
            let mut en_keys: Vec<_> = en.keys().collect();
            keys.sort();
            en_keys.sort();
            assert_eq!(keys, en_keys, "{}", option.id);
            assert!(catalog.values().all(|v| !v.is_empty()), "{}", option.id);
        }
        assert!(i18n_bundled_messages("xx".into()).is_empty());
    }

    #[test]
    fn normalizes_app_locales_through_aliases_then_registered_ids() {
        let n = |raw: &str| i18n_normalize_app_locale(Some(raw.into()), Vec::new());
        assert_eq!(n("zh-TW"), "zh-hant");
        assert_eq!(n("zh_HK"), "zh-hant");
        assert_eq!(n("zh-CN"), "zh");
        assert_eq!(n("ja-JP"), "ja");
        assert_eq!(n("ar-SA"), "ar");
        assert_eq!(n("ar-EG"), "ar");
        assert_eq!(n(" Deutsch "), "de");
        assert_eq!(n("العربية"), "ar");
        assert_eq!(n("xx-UNKNOWN"), "en");
        assert_eq!(n("   "), "en");
        assert_eq!(i18n_normalize_app_locale(None, Vec::new()), "en");
        // An unknown id is kept once a gateway pack registered it.
        assert_eq!(i18n_normalize_app_locale(Some("Pt_BR".into()), vec!["pt-br".into()]), "pt-br");
        // Registration canonicalizes known aliases but keeps unknown pack ids.
        assert_eq!(i18n_normalize_for_registration(" ZH_tw ".into()), "zh-hant");
        assert_eq!(i18n_normalize_for_registration("pt_BR".into()), "pt-br");
        assert_eq!(i18n_normalize_for_registration("  ".into()), "");
    }

    #[test]
    fn app_locale_rtl_and_option_follow_normalization() {
        assert!(i18n_app_locale_is_rtl("ar-EG".into()));
        assert!(i18n_app_locale_is_rtl("arabic".into()));
        assert!(!i18n_app_locale_is_rtl("zh-TW".into()));
        // An app language that is not bundled falls back to English, so it lays out left to right.
        assert!(!i18n_app_locale_is_rtl("he".into()));
        assert_eq!(i18n_app_locale_option("ja-JP".into()).endonym, "日本語");
        assert_eq!(i18n_app_locale_option("nope".into()).id, "en");
    }

    #[test]
    fn resolves_overlay_then_bundled_then_english_and_keeps_locked_keys_english() {
        let none = HashMap::new;
        assert_eq!(i18n_resolve("language.label".into(), "en".into(), none(), None), "Language");
        assert_eq!(i18n_resolve("language.label".into(), "ja".into(), none(), None), "言語");
        assert_eq!(i18n_resolve("settings.title".into(), "ar".into(), none(), None), "الإعدادات");
        assert_eq!(i18n_resolve("nav.capabilities".into(), "fr".into(), none(), None), "Capacités");
        assert_eq!(i18n_resolve("settings.title".into(), "zh-TW".into(), none(), None), "設定");

        let overlay = HashMap::from([
            ("settings.title".to_owned(), "設定（ゲートウェイ）".to_owned()),
            ("common.save".to_owned(), String::new()),
        ]);
        assert_eq!(i18n_resolve("settings.title".into(), "ja".into(), overlay.clone(), None), "設定（ゲートウェイ）");
        // An empty overlay value falls through to the bundled translation.
        assert_eq!(i18n_resolve("common.save".into(), "ja".into(), overlay.clone(), None), "保存");
        // English never takes an overlay.
        assert_eq!(i18n_resolve("settings.title".into(), "en".into(), overlay, None), "Settings");

        // Missing keys: fallback, then the key.
        assert_eq!(i18n_resolve("x.unknown".into(), "de".into(), none(), Some("Fb".into())), "Fb");
        assert_eq!(i18n_resolve("x.unknown".into(), "de".into(), none(), None), "x.unknown");

        // Locked wording ignores both the overlay and the language.
        let english_only = i18n_english_only_messages();
        for key in ["billingBlock.titleNous", "butterbar.legal.terms", "settings.gateway.sshTrustHint", "desktop.yoloArmed"] {
            let attack = HashMap::from([(key.to_owned(), "محاولة ترجمة".to_owned())]);
            assert_eq!(i18n_resolve(key.into(), "ar".into(), attack, None), english_only[key]);
        }
        // A locked key with no canonical wording uses the fallback, never an overlay.
        let attack = HashMap::from([("billingBlock.customExtension".to_owned(), "x".to_owned())]);
        assert_eq!(i18n_resolve("billingBlock.customExtension".into(), "ja".into(), attack, Some("Fb".into())), "Fb");
    }

    #[test]
    fn english_only_wording_covers_only_locked_keys() {
        for key in i18n_english_only_messages().keys() {
            assert!(i18n_is_locked_english_only_key(key.clone()), "{key}");
        }
    }

    #[test]
    fn filters_locked_and_empty_overlay_values() {
        let raw = HashMap::from([
            ("settings.title".to_owned(), "設定".to_owned()),
            ("common.save".to_owned(), String::new()),
            ("billingBlock.titleNous".to_owned(), "x".to_owned()),
            ("billingBlock.customExtension".to_owned(), "x".to_owned()),
            ("butterbar.legal.terms".to_owned(), "x".to_owned()),
        ]);
        let out = i18n_filter_overlay(raw);
        assert_eq!(out.filtered, HashMap::from([("settings.title".to_owned(), "設定".to_owned())]));
        assert_eq!(out.blocked, ["billingBlock.customExtension", "billingBlock.titleNous", "butterbar.legal.terms"]);
    }

    fn entry(id: &str, endonym: &str, rtl: bool) -> I18nLanguageEntry {
        I18nLanguageEntry { id: id.into(), endonym: endonym.into(), rtl, source: "plugin".into(), surfaces: vec![] }
    }

    #[test]
    fn merges_gateway_packs_after_bundled_languages() {
        let merged = i18n_merge_available_locales(vec![
            entry("ja_JP", "日本語（拡張）", false),
            entry("fr", "", true),
            entry("pt_BR", "Português", false),
            entry("pt-br", "", false),
            entry("he", "", true),
            entry("  ", "blank", false),
        ]);
        assert_eq!(ids(&merged), ["en", "zh", "zh-hant", "ja", "ar", "ru", "fr", "de", "es", "pt-br", "he"]);
        let ja = &merged[3];
        assert_eq!((ja.endonym.as_str(), ja.english_name.as_str(), ja.is_rtl), ("日本語（拡張）", "Japanese", false));
        let fr = &merged[6];
        assert_eq!((fr.endonym.as_str(), fr.is_rtl), ("Français", true));
        let pt = &merged[9];
        assert_eq!((pt.endonym.as_str(), pt.english_name.as_str(), pt.is_rtl), ("Português", "pt-br", false));
        let he = &merged[10];
        assert_eq!((he.endonym.as_str(), he.is_rtl), ("he", true));
        assert_eq!(ids(&i18n_merge_available_locales(vec![])), ids(&i18n_bundled_locales()));
    }
}
