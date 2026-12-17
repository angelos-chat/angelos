//! Fake handlers for Batch 9 Slice 7: `i18n.languages` & `i18n.catalog`.
//! Built directly from `tui_gateway/methods_i18n.py` and `agent/i18n_languages.py`.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{FakeState, Reply};

pub struct FakeI18n {
    pub custom_pack_catalogs: HashMap<String, HashMap<String, String>>,
}

impl Default for FakeI18n {
    fn default() -> Self {
        let mut pl = HashMap::new();
        pl.insert("common.save".into(), "Zapisz".into());
        // Include locked keys to prove the client filter strips them for non-English packs.
        pl.insert("butterbar.legal.terms".into(), "Translated Terms Attempt".into());
        pl.insert("billingBlock.titleNous".into(), "Translated Billing Attempt".into());
        pl.insert("skills.plugins.updateScanBlocked".into(), "Translated Security Attempt".into());

        let mut ar = HashMap::new();
        ar.insert("common.save".into(), "حفظ".into());
        ar.insert("settings.gateway.sshTrustHint".into(), "Arabic Security Override Attempt".into());

        let mut catalogs = HashMap::new();
        catalogs.insert("pl".into(), pl);
        catalogs.insert("ar".into(), ar);

        Self {
            custom_pack_catalogs: catalogs,
        }
    }
}

impl FakeState {
    pub(super) fn handle_i18n_rpc(&mut self, method: &str, p: &Value) -> Option<Reply> {
        match method {
            "i18n.languages" => Some(Ok(json!({
                "languages": [
                    { "id": "en", "endonym": "English", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "ar", "endonym": "العربية", "rtl": true, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "de", "endonym": "Deutsch", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "es", "endonym": "Español", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "fr", "endonym": "Français", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "ja", "endonym": "日本語", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "pl", "endonym": "Polski", "rtl": false, "source": "plugin:lang-pl", "surfaces": ["desktop"] },
                    { "id": "ru", "endonym": "Русский", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "zh", "endonym": "简体中文", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] },
                    { "id": "zh-hant", "endonym": "繁體中文", "rtl": false, "source": "bundled", "surfaces": ["core", "tui", "desktop"] }
                ]
            }))),
            "i18n.catalog" => {
                let raw = p["lang"].as_str().unwrap_or("en");
                let norm = raw.trim().to_ascii_lowercase().replace('_', "-");
                let surface = p["surface"].as_str().unwrap_or("desktop");
                let (resolved_lang, msgs) = if let Some(m) = self.i18n.custom_pack_catalogs.get(&norm) {
                    (norm, m.clone())
                } else {
                    ("en".into(), HashMap::new())
                };
                Some(Ok(json!({
                    "lang": resolved_lang,
                    "surface": surface,
                    "messages": msgs,
                })))
            }
            _ => None,
        }
    }
}
