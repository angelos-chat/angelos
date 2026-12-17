//! Pure layout and copy helpers for rendering a [`hermes_core::design::ModelSwitchNotice`].

use hermes_core::design::{
    compact_tokens, model_switch_notice, ModelNoticeItem, ModelSwitchNotice,
    CONTEXT_CACHE_CONFIG_KEY,
};

pub const NOTICE_CARD_RADIUS: f32 = 16.0;
pub const NOTICE_ICON_CIRCLE_SIZE: f32 = 24.0;
pub const NOTICE_ICON_SIZE: f32 = 13.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeGlyph {
    Icon(&'static str),
    Text(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeRowContent {
    pub glyph: NoticeGlyph,
    pub headline: Option<&'static str>,
    pub body: String,
    pub footnote: Option<String>,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeCardLayout {
    pub title: String,
    pub rows: Vec<NoticeRowContent>,
    pub confirm_label: &'static str,
}

pub fn item_glyph(item: &ModelNoticeItem) -> NoticeGlyph {
    match item {
        ModelNoticeItem::ContextCache { .. } => NoticeGlyph::Icon("server"),
        ModelNoticeItem::Cost { .. } => NoticeGlyph::Text("$"),
        ModelNoticeItem::DataTraining { .. } => NoticeGlyph::Icon("eye-off"),
        ModelNoticeItem::Other { .. } => NoticeGlyph::Icon("info"),
    }
}

pub fn format_notice_card(notice: &ModelSwitchNotice) -> NoticeCardLayout {
    let title = match notice.target_model.as_deref() {
        Some(model) if !model.is_empty() => format!("Switch to {model}?"),
        _ => "Switch model?".to_owned(),
    };

    let rows = notice
        .items
        .iter()
        .map(|item| {
            let glyph = item_glyph(item);
            match item {
                ModelNoticeItem::ContextCache {
                    tokens,
                    threshold,
                    extra,
                    link,
                } => {
                    let mut body = if let Some(count) = tokens {
                        format!(
                            "This chat holds about {} tokens. The next reply re-reads all of it without the cache, a one-time full-price input cost.",
                            compact_tokens(*count)
                        )
                    } else {
                        "The next reply re-reads all of this chat without the cache, a one-time full-price input cost.".to_owned()
                    };
                    if let Some(extra_text) = extra.as_deref().filter(|s| !s.is_empty()) {
                        body.push(' ');
                        body.push_str(extra_text);
                    }
                    let footnote = threshold.map(|t| {
                        format!(
                            "Asks above {} tokens. Change {CONTEXT_CACHE_CONFIG_KEY} in the gateway config, 0 turns this off.",
                            compact_tokens(t)
                        )
                    });
                    NoticeRowContent {
                        glyph,
                        headline: Some("Large context"),
                        body,
                        footnote,
                        link: link.clone(),
                    }
                }
                ModelNoticeItem::Cost {
                    model,
                    input_price,
                    output_price,
                    input_limit,
                    output_limit,
                    source,
                    suggestion,
                    extra,
                    link,
                } => {
                    let model_name = model.as_deref().filter(|m| !m.is_empty()).unwrap_or("This model");
                    let input = input_price.as_deref().unwrap_or("unknown");
                    let output = output_price.as_deref().unwrap_or("unknown");
                    let mut body = format!(
                        "{model_name} costs {input} input and {output} output per million tokens."
                    );
                    if let Some(suggested) = suggestion.as_deref().filter(|s| !s.is_empty()) {
                        body.push_str(&format!(" did you mean to select {suggested}?"));
                    }
                    if let Some(extra_text) = extra.as_deref().filter(|s| !s.is_empty()) {
                        body.push(' ');
                        body.push_str(extra_text);
                    }
                    let mut footnote =
                        format!("Asks above {input_limit} input or {output_limit} output.");
                    if let Some(src) = source.as_deref().filter(|s| !s.is_empty()) {
                        footnote.push_str(&format!(" Pricing: {src}."));
                    }
                    NoticeRowContent {
                        glyph,
                        headline: Some("Expensive model"),
                        body,
                        footnote: Some(footnote),
                        link: link.clone(),
                    }
                }
                ModelNoticeItem::DataTraining { text, link } => NoticeRowContent {
                    glyph,
                    headline: Some("Trains on your data"),
                    body: text.clone(),
                    footnote: None,
                    link: link.clone(),
                },
                ModelNoticeItem::Other { text, link } => NoticeRowContent {
                    glyph,
                    headline: None,
                    body: text.clone(),
                    footnote: None,
                    link: link.clone(),
                },
            }
        })
        .collect();

    NoticeCardLayout {
        title,
        rows,
        confirm_label: "Switch anyway",
    }
}

pub fn build_notice_card_layout(message: &str, target_model: &str) -> NoticeCardLayout {
    let notice = model_switch_notice(message.to_owned(), target_model.to_owned());
    format_notice_card(&notice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_glyph_maps_every_notice_kind() {
        assert_eq!(
            item_glyph(&ModelNoticeItem::ContextCache {
                tokens: Some(1000),
                threshold: None,
                extra: None,
                link: None,
            }),
            NoticeGlyph::Icon("server")
        );
        assert_eq!(
            item_glyph(&ModelNoticeItem::Cost {
                model: None,
                input_price: None,
                output_price: None,
                input_limit: "$20/M".into(),
                output_limit: "$100/M".into(),
                source: None,
                suggestion: None,
                extra: None,
                link: None,
            }),
            NoticeGlyph::Text("$")
        );
        assert_eq!(
            item_glyph(&ModelNoticeItem::DataTraining {
                text: "x".into(),
                link: None,
            }),
            NoticeGlyph::Icon("eye-off")
        );
        assert_eq!(
            item_glyph(&ModelNoticeItem::Other {
                text: "x".into(),
                link: None,
            }),
            NoticeGlyph::Icon("info")
        );
    }

    #[test]
    fn layout_preserves_notice_title_items_and_confirm_label() {
        let raw = "!!! EXPENSIVE MODEL WARNING !!!\n\no3-pro has known pricing above Hermes' safety threshold.\nInput tokens: $30.00/M\nOutput tokens: $120.00/M\nThreshold: more than $20/M input tokens or more than $100/M output tokens.\nPricing source: models.dev.\nConfirm only if you intend to use this model.";
        let layout = build_notice_card_layout(raw, "o3-pro");
        assert_eq!(layout.title, "Switch to o3-pro?");
        assert_eq!(layout.confirm_label, "Switch anyway");
        assert_eq!(layout.rows.len(), 1);
        assert_eq!(layout.rows[0].headline, Some("Expensive model"));
        assert_eq!(
            layout.rows[0].body,
            "o3-pro costs $30.00 input and $120.00 output per million tokens."
        );
        assert_eq!(
            layout.rows[0].footnote.as_deref(),
            Some("Asks above $20/M input or $100/M output. Pricing: models.dev.")
        );
        assert_eq!(NOTICE_CARD_RADIUS, 16.0);
    }

    #[test]
    fn layout_formats_context_cache_and_unknown_cost_with_suggestion() {
        let context_raw = "!!! LARGE CONTEXT MODEL SWITCH !!!\n\nThis session holds ~337,103 tokens of context.\nSwitching to claude-opus-5-5 makes the next reply re-read all of it uncached — a one-time full-price input cost.\n\nThreshold: model.switch_context_confirm_tokens (currently 100,000; 0 disables this check).\nConfirm only if you intend to switch now.";
        let context_layout = build_notice_card_layout(context_raw, "claude-opus-5-5");
        assert_eq!(context_layout.title, "Switch to claude-opus-5-5?");
        assert_eq!(context_layout.rows[0].headline, Some("Large context"));
        assert_eq!(
            context_layout.rows[0].body,
            "This chat holds about 337K tokens. The next reply re-reads all of it without the cache, a one-time full-price input cost."
        );
        assert_eq!(
            context_layout.rows[0].footnote.as_deref(),
            Some("Asks above 100K tokens. Change model.switch_context_confirm_tokens in the gateway config, 0 turns this off.")
        );

        let unknown_raw = "!!! EXPENSIVE MODEL WARNING !!!\n\nopenai/gpt-5.5-pro has known pricing above Hermes' safety threshold.\nInput tokens: unknown\nOutput tokens: $120.00/M\nThreshold: more than $20/M input tokens or more than $100/M output tokens.\ndid you mean to select openai/gpt-5.5?\nConfirm only if you intend to use this model.";
        let unknown_layout = build_notice_card_layout(unknown_raw, "openai/gpt-5.5-pro");
        assert_eq!(
            unknown_layout.rows[0].body,
            "openai/gpt-5.5-pro costs unknown input and $120.00 output per million tokens. did you mean to select openai/gpt-5.5?"
        );
    }
}
