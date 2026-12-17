//! Shared parser for gateway model-switch confirmation messages.

/// Gateway config key controlling the context-cache confirmation threshold.
pub const CONTEXT_CACHE_CONFIG_KEY: &str = "model.switch_context_confirm_tokens";

/// One structured warning row inside a [`ModelSwitchNotice`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ModelNoticeItem {
    ContextCache {
        tokens: Option<u64>,
        threshold: Option<u64>,
        extra: Option<String>,
        link: Option<String>,
    },
    Cost {
        model: Option<String>,
        input_price: Option<String>,
        output_price: Option<String>,
        input_limit: String,
        output_limit: String,
        source: Option<String>,
        suggestion: Option<String>,
        extra: Option<String>,
        link: Option<String>,
    },
    DataTraining {
        text: String,
        link: Option<String>,
    },
    Other {
        text: String,
        link: Option<String>,
    },
}

impl ModelNoticeItem {
    fn is_empty(&self) -> bool {
        match self {
            Self::ContextCache { .. } | Self::Cost { .. } => false,
            Self::DataTraining { text, link } | Self::Other { text, link } => {
                text.is_empty() && link.is_none()
            }
        }
    }
}

/// Structured confirmation notice produced from a gateway `confirm_message`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ModelSwitchNotice {
    pub target_model: Option<String>,
    pub items: Vec<ModelNoticeItem>,
}

/// Return the gateway config key for the context-cache confirmation threshold.
#[uniffi::export]
pub fn context_cache_config_key() -> String {
    CONTEXT_CACHE_CONFIG_KEY.to_owned()
}

/// Format a token count compactly (`999`, `1K`, `12K`, `337K`, `1.3M`, `10M`).
#[uniffi::export]
pub fn compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 999_500 {
        let k = (tokens + 500) / 1_000;
        return format!("{k}K");
    }
    let tenths = (tokens + 50_000) / 100_000;
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{whole}M")
    } else {
        format!("{whole}.{frac}M")
    }
}

/// Parse a gateway `confirm_message` and `target_model` into a structured [`ModelSwitchNotice`].
#[uniffi::export]
pub fn model_switch_notice(message: String, target_model: String) -> ModelSwitchNotice {
    let sections = split_sections(&message);
    let mut items = Vec::with_capacity(sections.len());
    let mut fallback_model: Option<String> = None;

    for section in sections {
        let (item, found_model) = parse_section(&section, &target_model);
        if fallback_model.is_none() {
            fallback_model = found_model;
        }
        if !item.is_empty() {
            items.push(item);
        }
    }

    let target = target_model.trim();
    let resolved_target = if !target.is_empty() {
        Some(target.to_owned())
    } else {
        fallback_model.filter(|m| !m.is_empty())
    };

    ModelSwitchNotice {
        target_model: resolved_target,
        items,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionKind {
    ContextCache,
    Cost,
    DataTraining,
    Other,
}

struct Section {
    kind: SectionKind,
    paragraphs: Vec<Vec<String>>,
}

fn is_banner(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= 6 && trimmed.starts_with("!!!") && trimmed.ends_with("!!!")
}

fn is_confirm_only_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == "Confirm only if" || trimmed.starts_with("Confirm only if ")
}

fn classify_banner(banner: &str) -> SectionKind {
    let upper = banner.to_ascii_uppercase();
    if upper.contains("LARGE CONTEXT") {
        SectionKind::ContextCache
    } else if upper.contains("EXPENSIVE MODEL") {
        SectionKind::Cost
    } else if upper.contains("TRAINS ON YOUR DATA") || upper.contains("CONTRIBUTOR TIER") {
        SectionKind::DataTraining
    } else {
        SectionKind::Other
    }
}

fn split_sections(message: &str) -> Vec<Section> {
    let normalized = message.replace("\r\n", "\n");
    let mut paragraphs: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();

    for raw_line in normalized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                paragraphs.push(std::mem::take(&mut current));
            }
        } else {
            current.push(trimmed.to_owned());
        }
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }

    let mut sections: Vec<Section> = Vec::new();
    for para in paragraphs {
        if let Some(first) = para.first() {
            if is_banner(first) {
                let kind = classify_banner(first);
                let mut section = Section {
                    kind,
                    paragraphs: Vec::new(),
                };
                let rest: Vec<String> = para.into_iter().skip(1).collect();
                if !rest.is_empty() {
                    section.paragraphs.push(rest);
                }
                sections.push(section);
                continue;
            }
        }
        if let Some(last) = sections.last_mut() {
            last.paragraphs.push(para);
        } else {
            sections.push(Section {
                kind: SectionKind::Other,
                paragraphs: vec![para],
            });
        }
    }

    sections
}

fn parse_u64_with_commas(s: &str) -> Option<u64> {
    let cleaned: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if cleaned.is_empty() {
        None
    } else {
        cleaned.parse::<u64>().ok()
    }
}

fn extract_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        if token.starts_with("https://") || token.starts_with("http://") {
            let trimmed = token.trim_end_matches(|c: char| matches!(c, '.' | ',' | ')' | ';' | ']'));
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn parse_section(section: &Section, target_model: &str) -> (ModelNoticeItem, Option<String>) {
    match section.kind {
        SectionKind::ContextCache => parse_context_cache(section),
        SectionKind::Cost => parse_cost(section, target_model),
        SectionKind::DataTraining => (parse_data_training(section), None),
        SectionKind::Other => (parse_other(section), None),
    }
}

fn parse_context_cache(section: &Section) -> (ModelNoticeItem, Option<String>) {
    let mut tokens: Option<u64> = None;
    let mut threshold: Option<u64> = None;
    let mut model_in_text: Option<String> = None;
    let mut extras: Vec<String> = Vec::new();
    let mut link: Option<String> = None;

    for para in &section.paragraphs {
        for line in para {
            if is_banner(line) || is_confirm_only_line(line) {
                continue;
            }
            if let Some(rest) = line.strip_prefix("This session holds ~") {
                if let Some((num_part, _)) = rest.split_once(" tokens") {
                    tokens = parse_u64_with_commas(num_part);
                    continue;
                }
            }
            if let Some(rest) = line.strip_prefix("Switching to ") {
                if let Some((model, _)) = rest.split_once(" makes ") {
                    model_in_text = Some(model.trim().to_owned());
                    continue;
                }
            }
            if let Some(rest) = line.strip_prefix("Threshold: model.switch_context_confirm_tokens (currently ") {
                if let Some((num_part, _)) = rest.split_once([';', ')']) {
                    threshold = parse_u64_with_commas(num_part);
                    continue;
                }
            }
            if link.is_none() {
                link = extract_url(line);
            }
            extras.push(line.clone());
        }
    }

    (
        ModelNoticeItem::ContextCache {
            tokens,
            threshold,
            extra: (!extras.is_empty()).then(|| extras.join(" ")),
            link,
        },
        model_in_text,
    )
}

fn strip_per_million_opt(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let stripped = trimmed.strip_suffix("/M").unwrap_or(trimmed).trim();
    if stripped.is_empty() || stripped.eq_ignore_ascii_case("unknown") {
        None
    } else {
        Some(stripped.to_owned())
    }
}

fn parse_cost_limits(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("Threshold: more than ")?;
    let (input, tail) = rest.split_once(" input tokens or more than ")?;
    let (output, _) = tail.split_once(" output tokens")?;
    Some((input.trim().to_owned(), output.trim().to_owned()))
}

fn parse_cost(section: &Section, target_model: &str) -> (ModelNoticeItem, Option<String>) {
    let mut model_in_text: Option<String> = None;
    let mut input_price: Option<String> = None;
    let mut output_price: Option<String> = None;
    let mut input_limit = "$20/M".to_owned();
    let mut output_limit = "$100/M".to_owned();
    let mut source: Option<String> = None;
    let mut suggestion: Option<String> = None;
    let mut extras: Vec<String> = Vec::new();
    let mut link: Option<String> = None;

    for para in &section.paragraphs {
        for line in para {
            if is_banner(line) || is_confirm_only_line(line) {
                continue;
            }
            if let Some((model, _)) = line.split_once(" has known pricing above ") {
                model_in_text = Some(model.trim().to_owned());
                continue;
            }
            if let Some(rest) = line.strip_prefix("Input tokens:") {
                input_price = strip_per_million_opt(rest);
                continue;
            }
            if let Some(rest) = line.strip_prefix("Output tokens:") {
                output_price = strip_per_million_opt(rest);
                continue;
            }
            if let Some((in_lim, out_lim)) = parse_cost_limits(line) {
                input_limit = in_lim;
                output_limit = out_lim;
                continue;
            }
            if let Some(rest) = line.strip_prefix("Pricing source:") {
                let src = rest.trim().trim_end_matches('.').trim();
                if !src.is_empty() {
                    source = Some(src.to_owned());
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("did you mean to select ") {
                let suggested = rest.trim().trim_end_matches('?').trim();
                if !suggested.is_empty() {
                    suggestion = Some(suggested.to_owned());
                    continue;
                }
            }
            if link.is_none() {
                link = extract_url(line);
            }
            extras.push(line.clone());
        }
    }

    let model = model_in_text
        .clone()
        .filter(|m| !m.is_empty())
        .or_else(|| {
            let t = target_model.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });

    (
        ModelNoticeItem::Cost {
            model,
            input_price,
            output_price,
            input_limit,
            output_limit,
            source,
            suggestion,
            extra: (!extras.is_empty()).then(|| extras.join(" ")),
            link,
        },
        model_in_text,
    )
}

fn parse_data_training(section: &Section) -> ModelNoticeItem {
    let mut link: Option<String> = None;
    let mut paragraphs: Vec<String> = Vec::new();

    for para in &section.paragraphs {
        let mut kept_lines: Vec<String> = Vec::new();
        for line in para {
            if is_banner(line) || is_confirm_only_line(line) {
                continue;
            }
            if let Some(url) = extract_url(line) {
                if link.is_none() {
                    link = Some(url.clone());
                }
                if line.trim() == url {
                    continue;
                }
            }
            kept_lines.push(line.clone());
        }
        if !kept_lines.is_empty() {
            paragraphs.push(kept_lines.join(" "));
        }
    }

    ModelNoticeItem::DataTraining {
        text: paragraphs.join("\n\n"),
        link,
    }
}

fn parse_other(section: &Section) -> ModelNoticeItem {
    let mut link: Option<String> = None;
    let mut paragraphs: Vec<String> = Vec::new();

    for para in &section.paragraphs {
        let mut kept_lines: Vec<String> = Vec::new();
        for line in para {
            if is_banner(line) || is_confirm_only_line(line) {
                continue;
            }
            if link.is_none() {
                link = extract_url(line);
            }
            kept_lines.push(line.clone());
        }
        if !kept_lines.is_empty() {
            paragraphs.push(kept_lines.join(" "));
        }
    }

    ModelNoticeItem::Other {
        text: paragraphs.join("\n\n"),
        link,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReviewSummaryText {
    pub label: String,
    pub detail: Option<String>,
    pub display: String,
}

/// Strip one leading emoji cluster only. Preserve the gateway's wording, including
/// additional colons and emoji within the detail.
#[uniffi::export]
pub fn review_summary_text(text: String) -> ReviewSummaryText {
    static EMOJI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(?:\p{Regional_Indicator}{2}|[0-9#*][\u{FE0E}\u{FE0F}]?\u{20E3}|",
            r"\p{Extended_Pictographic}[\u{FE0E}\u{FE0F}]?\p{Emoji_Modifier}?",
            r"(?:\u{200D}\p{Extended_Pictographic}[\u{FE0E}\u{FE0F}]?\p{Emoji_Modifier}?)*)"
        ))
        .unwrap()
    });
    let text = text.trim();
    let clean = EMOJI
        .find(text)
        .map_or(text, |m| text[m.end()..].trim_start());
    let clean = clean
        .strip_prefix([':', '：'])
        .map_or(clean, str::trim_start);
    let (label, detail) = match clean.split_once([':', '：']) {
        Some((label, detail)) if !label.trim().is_empty() && !detail.trim().is_empty() => {
            (label.trim(), Some(detail.trim().to_owned()))
        }
        _ => (clean, None),
    };
    let display = match &detail {
        Some(value) => format!("{label} · {value}"),
        None => label.to_owned(),
    };
    ReviewSummaryText {
        label: label.to_owned(),
        detail,
        display,
    }
}

#[test]
fn review_summary_keeps_free_text_and_splits_only_the_first_colon() {
    let parts = review_summary_text("  💾 Memory updated:  PT: 10:30 💡 ".into());
    assert_eq!(parts.label, "Memory updated");
    assert_eq!(parts.detail.as_deref(), Some("PT: 10:30 💡"));
    assert_eq!(parts.display, "Memory updated · PT: 10:30 💡");
    for prefix in ["", "🧑🏽‍💻 ", "🇵🇹 ", "✨", "⚙️ ", "⚙\u{FE0E} "] {
        let parts = review_summary_text(format!("{prefix}2 skills saved"));
        assert_eq!(parts.label, "2 skills saved");
        assert_eq!(parts.detail, None);
    }
    assert_eq!(review_summary_text("💾 ".into()).display, "");
    assert_eq!(review_summary_text("Saved:".into()).display, "Saved:");
}

#[test]
fn review_summary_handles_full_width_colon_leading_colon_and_rtl() {
    let zh = review_summary_text("💾 自我改进回顾：已更新 2 条记忆 (10:30)".into());
    assert_eq!(zh.label, "自我改进回顾");
    assert_eq!(zh.detail.as_deref(), Some("已更新 2 条记忆 (10:30)"));
    assert_eq!(zh.display, "自我改进回顾 · 已更新 2 条记忆 (10:30)");

    let direct_ascii = review_summary_text("💾: x".into());
    assert_eq!(direct_ascii.label, "x");
    assert_eq!(direct_ascii.detail, None);
    assert_eq!(direct_ascii.display, "x");

    let direct_fw = review_summary_text("💾： 已保存".into());
    assert_eq!(direct_fw.label, "已保存");
    assert_eq!(direct_fw.detail, None);
    assert_eq!(direct_fw.display, "已保存");

    let multi = review_summary_text("🧑🏽‍💻 Skill saved: lint".into());
    assert_eq!(multi.label, "Skill saved");
    assert_eq!(multi.detail.as_deref(), Some("lint"));

    let no_colon = review_summary_text("Memory reviewed with no changes".into());
    assert_eq!(no_colon.label, "Memory reviewed with no changes");
    assert_eq!(no_colon.detail, None);
    assert_eq!(no_colon.display, "Memory reviewed with no changes");

    let ar = review_summary_text("💾 مراجعة التحسين الذاتي: تم حفظ مهارتين".into());
    assert_eq!(ar.label, "مراجعة التحسين الذاتي");
    assert_eq!(ar.detail.as_deref(), Some("تم حفظ مهارتين"));
    assert_eq!(ar.display, "مراجعة التحسين الذاتي · تم حفظ مهارتين");
}
