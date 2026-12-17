//! Pure composer rules shared with the clients.

use icu_properties::{
    props::{ExtendedPictographic, GraphemeClusterBreak as Break, IndicConjunctBreak as Indic},
    CodePointMapData, CodePointSetData,
};

pub const MAX_ATTACHMENT_BYTES: u32 = 25 * 1024 * 1024;
pub const REASONING_LEVELS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Apply the device-local model picker preference by gateway provider slug.
pub fn model_provider_hidden(slug: &str, hide_nous_models: bool) -> bool {
    hide_nous_models && slug == "nous"
}

/// What the composer's completion popover shows for the word being typed (`ComposerModels.swift`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CompletionTrigger {
    Slash(String),
    Path(String),
}

impl CompletionTrigger {
    pub fn detect(text: &str) -> Option<Self> {
        let last_word = || text.rsplit(' ').next().unwrap_or_default();
        if text.starts_with('/') && !text.contains(['\n', ' ']) {
            return Some(Self::Slash(text.into()));
        }
        last_word()
            .strip_prefix('@')
            .filter(|word| !word.contains('\n'))
            .map(|word| Self::Path(word.into()))
    }

    pub fn apply(&self, item: &str, text: &str) -> String {
        match self {
            Self::Slash(_) => {
                let slash = if item.starts_with('/') { "" } else { "/" };
                let space = if item.ends_with(' ') { "" } else { " " };
                format!("{slash}{item}{space}")
            }
            Self::Path(word) => {
                let keep = grapheme_starts(text)
                    .count()
                    .saturating_sub(grapheme_starts(word).count() + 1);
                let end = grapheme_starts(text).nth(keep).unwrap_or(text.len());
                format!("{}@{item}", &text[..end])
            }
        }
    }
}

pub fn attachment_mime(filename: &str) -> &'static str {
    let basename = filename
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let extension = basename
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("pdf") => "application/pdf",
        Some("txt" | "md" | "log") => "text/plain",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        _ => "application/octet-stream",
    }
}

/// The completion trigger at the end of `text`: `/command` alone, or the `@path` word being typed.
#[uniffi::export]
pub fn completion_trigger_detect(text: String) -> Option<CompletionTrigger> {
    CompletionTrigger::detect(&text)
}

/// `text` with the completed `item` in place of the trigger word.
#[uniffi::export]
pub fn completion_trigger_apply(trigger: CompletionTrigger, item: String, text: String) -> String {
    trigger.apply(&item, &text)
}

/// The MIME type an attachment is sent with, from its file name.
#[uniffi::export]
pub fn composer_attachment_mime(filename: String) -> String {
    attachment_mime(&filename).to_owned()
}

/// The largest attachment one upload may carry (25 MiB).
#[uniffi::export]
pub fn composer_max_attachment_bytes() -> u32 {
    MAX_ATTACHMENT_BYTES
}

/// The reasoning effort words the model picker and `/reasoning` offer.
#[uniffi::export]
pub fn composer_reasoning_levels() -> Vec<String> {
    REASONING_LEVELS.iter().map(|level| (*level).to_owned()).collect()
}

/// Swift measures a String in extended grapheme clusters. Apply the UAX #29 boundary
/// rules using the Unicode properties already shipped by the core's ICU dependency.
pub(crate) fn grapheme_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    let breaks = CodePointMapData::<Break>::new();
    let indic = CodePointMapData::<Indic>::new();
    let pictographs = CodePointSetData::new::<ExtendedPictographic>();
    let mut previous = Break::Other;
    let mut regional_count = 0usize;
    let mut pictograph_with_extends = false;
    let mut pictograph_before_zwj = false;
    let mut indic_consonant = false;
    let mut indic_linker = false;

    text.char_indices().filter_map(move |(index, ch)| {
        use Break as B;
        let current = breaks.get(ch);
        let current_indic = indic.get(ch);
        let pictograph = pictographs.contains(ch);
        let boundary = match (previous, current) {
            (B::CR, B::LF) => false,
            (B::Control | B::CR | B::LF, _) | (_, B::Control | B::CR | B::LF) => true,
            (B::L, B::L | B::V | B::LV | B::LVT)
            | (B::LV | B::V, B::V | B::T)
            | (B::LVT | B::T, B::T)
            | (_, B::Extend | B::ZWJ | B::SpacingMark)
            | (B::Prepend, _) => false,
            _ if current_indic == Indic::Consonant && indic_linker => false,
            (B::ZWJ, _) if pictograph_before_zwj && pictograph => false,
            (B::RegionalIndicator, B::RegionalIndicator) => regional_count % 2 == 0,
            _ => true,
        };
        previous = current;
        regional_count = if current == B::RegionalIndicator {
            regional_count + 1
        } else {
            0
        };
        pictograph_before_zwj = current == B::ZWJ && pictograph_with_extends;
        pictograph_with_extends = pictograph || (current == B::Extend && pictograph_with_extends);
        match current_indic {
            Indic::Consonant => {
                indic_consonant = true;
                indic_linker = false;
            }
            Indic::Linker => indic_linker = indic_consonant,
            Indic::Extend => {}
            _ => {
                indic_consonant = false;
                indic_linker = false;
            }
        }
        (index == 0 || boundary).then_some(index)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_nous_filters_only_the_nous_provider() {
        let catalog = [("nous", "hermes-4"), ("openrouter", "nousresearch/hermes-4")];
        let shown = |hide| {
            catalog
                .into_iter()
                .filter(|(slug, _)| !model_provider_hidden(slug, hide))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(false), catalog);
        assert_eq!(shown(true), [catalog[1]]);
    }

    #[test]
    fn composer_triggers() {
        assert_eq!(
            CompletionTrigger::detect("/mo"),
            Some(CompletionTrigger::Slash("/mo".into()))
        );
        assert_eq!(CompletionTrigger::detect("/model big"), None);
        assert_eq!(
            CompletionTrigger::detect("look at @src/ma"),
            Some(CompletionTrigger::Path("src/ma".into()))
        );
        for text in ["plain text", "look at @src/ma ", "look\n@src", "/mo\n"] {
            assert_eq!(CompletionTrigger::detect(text), None);
        }
        assert_eq!(
            CompletionTrigger::detect("/mo\t"),
            Some(CompletionTrigger::Slash("/mo\t".into()))
        );
        for (text, item, result) in [
            ("look at @src/ma", "src/main.rs", "look at @src/main.rs"),
            ("/mo", "/model", "/model "),
            ("/us", "usage", "/usage "),
            ("ask @wri", "writer ", "ask @writer "),
            ("ask @", "readme", "ask @readme"),
            ("ask @e\u{301}👩‍💻", "readme", "ask @readme"),
        ] {
            assert_eq!(
                CompletionTrigger::detect(text).unwrap().apply(item, text),
                result
            );
        }
    }

    #[test]
    fn attachment_mime_and_reasoning_choices() {
        for (name, mime) in [
            ("shot.PNG", "image/png"),
            ("paper.pdf", "application/pdf"),
            ("notes.md", "text/plain"),
            ("folder.v1/noext", "application/octet-stream"),
            (".png", "application/octet-stream"),
            ("image.jpg/", "image/jpeg"),
        ] {
            assert_eq!(attachment_mime(name), mime);
        }
        assert_eq!(MAX_ATTACHMENT_BYTES, 26_214_400);
        assert_eq!(
            REASONING_LEVELS,
            ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
    }
}
