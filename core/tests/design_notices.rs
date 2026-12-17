use hermes_core::design::{
    compact_tokens, context_cache_config_key, model_switch_notice, ModelNoticeItem,
    ModelSwitchNotice, CONTEXT_CACHE_CONFIG_KEY,
};

const CONTEXT_CACHE_MSG: &str = "\
!!! LARGE CONTEXT MODEL SWITCH !!!

This session holds ~337,103 tokens of context.
Switching to claude-opus-5-5 makes the next reply re-read all of it uncached (providers key prompt caches per model) — a one-time full-price input cost.

Threshold: model.switch_context_confirm_tokens (currently 100,000; 0 disables this check).
Confirm only if you intend to switch now.";

const COST_KNOWN_MSG: &str = "\
!!! EXPENSIVE MODEL WARNING !!!

claude-opus-5-5 has known pricing above Hermes' safety threshold.
Input tokens: $30.00/M
Output tokens: $150.00/M
Threshold: more than $20/M input tokens or more than $100/M output tokens.
Pricing source: models.dev.
Confirm only if you intend to use this model.";

const COST_UNKNOWN_WITH_SUGGESTION_MSG: &str = "\
!!! EXPENSIVE MODEL WARNING !!!

openai/gpt-5.5-pro has known pricing above Hermes' safety threshold.
Input tokens: unknown
Output tokens: $120.00/M
Threshold: more than $20/M input tokens or more than $100/M output tokens.
did you mean to select openai/gpt-5.5?
Confirm only if you intend to use this model.";

const CONTRIBUTOR_MSG: &str = "\
!!! CONTRIBUTOR TIER — TRAINS ON YOUR DATA !!!

This is Meta's contributor tier. Selecting it permits Meta to use your
prompts and completions to train future Meta models.

See current pricing and rate limits for the Meta Model API here:
  https://dev.meta.ai/docs/pricing-rate-limits/

It lowers the barrier to entry for prototyping, testing integrations, and
scaling experiments where training on your data is acceptable. Do NOT use it
for confidential, proprietary, personal, or otherwise sensitive data. For the
same model with no training on your data, select the standard variant
(without the -contributor suffix).

Confirm only if training on your prompts and completions is acceptable.";

#[test]
fn context_cache_message_parses_exact_notice() {
    assert_eq!(
        CONTEXT_CACHE_CONFIG_KEY,
        "model.switch_context_confirm_tokens"
    );
    assert_eq!(
        context_cache_config_key(),
        "model.switch_context_confirm_tokens"
    );

    let notice = model_switch_notice(CONTEXT_CACHE_MSG.into(), "claude-opus-5-5".into());
    assert_eq!(
        notice,
        ModelSwitchNotice {
            target_model: Some("claude-opus-5-5".into()),
            items: vec![ModelNoticeItem::ContextCache {
                tokens: Some(337_103),
                threshold: Some(100_000),
                extra: None,
                link: None,
            }],
        }
    );
}

#[test]
fn cost_known_and_unknown_messages_parse_exact_notices() {
    let known = model_switch_notice(COST_KNOWN_MSG.into(), String::new());
    assert_eq!(
        known,
        ModelSwitchNotice {
            target_model: Some("claude-opus-5-5".into()),
            items: vec![ModelNoticeItem::Cost {
                model: Some("claude-opus-5-5".into()),
                input_price: Some("$30.00".into()),
                output_price: Some("$150.00".into()),
                input_limit: "$20/M".into(),
                output_limit: "$100/M".into(),
                source: Some("models.dev".into()),
                suggestion: None,
                extra: None,
                link: None,
            }],
        }
    );

    let unknown = model_switch_notice(
        COST_UNKNOWN_WITH_SUGGESTION_MSG.into(),
        "openai/gpt-5.5-pro".into(),
    );
    assert_eq!(
        unknown,
        ModelSwitchNotice {
            target_model: Some("openai/gpt-5.5-pro".into()),
            items: vec![ModelNoticeItem::Cost {
                model: Some("openai/gpt-5.5-pro".into()),
                input_price: None,
                output_price: Some("$120.00".into()),
                input_limit: "$20/M".into(),
                output_limit: "$100/M".into(),
                source: None,
                suggestion: Some("openai/gpt-5.5".into()),
                extra: None,
                link: None,
            }],
        }
    );
}

#[test]
fn contributor_message_reflows_paragraphs_and_extracts_link() {
    let notice = model_switch_notice(CONTRIBUTOR_MSG.into(), "llama-4-contributor".into());
    assert_eq!(
        notice,
        ModelSwitchNotice {
            target_model: Some("llama-4-contributor".into()),
            items: vec![ModelNoticeItem::DataTraining {
                text: concat!(
                    "This is Meta's contributor tier. Selecting it permits Meta to use your prompts and completions to train future Meta models.\n\n",
                    "See current pricing and rate limits for the Meta Model API here:\n\n",
                    "It lowers the barrier to entry for prototyping, testing integrations, and scaling experiments where training on your data is acceptable. ",
                    "Do NOT use it for confidential, proprietary, personal, or otherwise sensitive data. ",
                    "For the same model with no training on your data, select the standard variant (without the -contributor suffix)."
                )
                .into(),
                link: Some("https://dev.meta.ai/docs/pricing-rate-limits/".into()),
            }],
        }
    );
}

#[test]
fn combined_two_warning_message_preserves_both_items() {
    let combined = format!("{COST_KNOWN_MSG}\n\n{CONTEXT_CACHE_MSG}");
    let notice = model_switch_notice(combined, "claude-opus-5-5".into());
    assert_eq!(notice.target_model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(notice.items.len(), 2);
    assert!(matches!(notice.items[0], ModelNoticeItem::Cost { .. }));
    assert!(matches!(
        notice.items[1],
        ModelNoticeItem::ContextCache { .. }
    ));
}

#[test]
fn message_without_banner_and_empty_message() {
    let plain = model_switch_notice(
        "The gateway requires confirmation for this model.\nConfirm only if you are sure.".into(),
        "o3-pro".into(),
    );
    assert_eq!(
        plain,
        ModelSwitchNotice {
            target_model: Some("o3-pro".into()),
            items: vec![ModelNoticeItem::Other {
                text: "The gateway requires confirmation for this model.".into(),
                link: None,
            }],
        }
    );

    let empty = model_switch_notice("   \n\n ".into(), String::new());
    assert_eq!(
        empty,
        ModelSwitchNotice {
            target_model: None,
            items: Vec::new(),
        }
    );
}

#[test]
fn compact_tokens_vectors() {
    let cases = [
        (999, "999"),
        (1_000, "1K"),
        (12_345, "12K"),
        (337_103, "337K"),
        (1_250_000, "1.3M"),
        (10_000_000, "10M"),
    ];
    for (input, expected) in cases {
        assert_eq!(compact_tokens(input), expected, "for input {input}");
    }
}
