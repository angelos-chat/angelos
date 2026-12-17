//! Billing, top-ups, usage bars & Subscription plans RPC connector
//! (`tui_gateway/methods_session.py:1765-1934`, `tui_gateway/billing_view.py:1-233`,
//! `tui_gateway/contracts/billing_delegation_pets.py:1-445`,
//! `apps/shared/src/billing-types.ts:1-365`,
//! `apps/desktop/src/app/settings/billing/*`,
//! `protocol/gateway-contract.openrpc.json:5844-7362, 44812-45550`).

use serde_json::{json, Map, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::models::UsageBar;
use crate::protocol::{opt_str_field, str_field, str_list};
use crate::settings::{bool_field, map_old_gateway_error, safe_external_browser_url};

// MARK: - UniFFI Types

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct UsageModel {
    pub available: bool,
    pub status: Option<String>,
    pub plan_name: Option<String>,
    pub renews_at: Option<String>,
    pub renews_display: Option<String>,
    pub subscription_remaining_display: Option<String>,
    pub topup_remaining_display: Option<String>,
    pub total_spendable_display: Option<String>,
    pub has_topup: bool,
    pub plan_bar: Option<UsageBar>,
    pub topup_bar: Option<UsageBar>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlanUsageGauge {
    pub label: String,
    pub left_fraction: f64,
    pub style: String,
    pub resets_at_ms: Option<i64>,
    pub scope: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlanUsage {
    pub kind: String,
    pub plan: Option<String>,
    pub gauges: Vec<PlanUsageGauge>,
    pub top_tier_model_ids: Vec<String>,
    pub subscription_model_ids: Vec<String>,
    pub featured_model_ids: Vec<String>,
    pub paused_reason: Option<String>,
    pub credits_pay: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingCardInfo {
    pub brand: String,
    pub last4: String,
    pub masked: String,
    pub display: Option<String>,
    pub resolved_via: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingPaymentMethod {
    /// `"card"`, `"link"`, or `"unknown"`.
    pub kind: String,
    pub brand: Option<String>,
    pub last4: Option<String>,
    pub wallet: Option<String>,
    pub email: Option<String>,
    pub raw_kind: Option<String>,
    pub resolved_via: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingMonthlyCap {
    pub limit_usd: Option<String>,
    pub limit_display: String,
    pub spent_this_month_usd: Option<String>,
    pub spent_display: String,
    pub is_default_ceiling: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingAutoReloadCard {
    /// `"none"`, `"default_card"`, or `"distinct"`.
    pub kind: String,
    pub payment_method_id: Option<String>,
    pub brand: Option<String>,
    pub last4: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingAutoReload {
    pub enabled: bool,
    pub threshold_usd: Option<String>,
    pub threshold_display: String,
    pub reload_to_usd: Option<String>,
    pub reload_to_display: String,
    pub card: Option<BillingAutoReloadCard>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingState {
    pub ok: bool,
    pub logged_in: bool,
    pub free_tier_account: bool,
    pub free_tier_model: Option<String>,
    pub org_name: Option<String>,
    pub org_slug: Option<String>,
    pub role: Option<String>,
    pub is_admin: bool,
    pub can_change_plan: bool,
    pub can_charge: bool,
    pub balance_usd: Option<String>,
    pub balance_display: Option<String>,
    pub cli_billing_enabled: bool,
    pub charge_presets: Vec<String>,
    pub charge_presets_display: Vec<String>,
    pub min_usd: Option<String>,
    pub max_usd: Option<String>,
    pub card: Option<BillingCardInfo>,
    pub payment_method: Option<BillingPaymentMethod>,
    pub monthly_cap: Option<BillingMonthlyCap>,
    pub auto_reload: Option<BillingAutoReload>,
    pub keep_going_on_credits: Option<bool>,
    pub portal_url: Option<String>,
    pub error: Option<String>,
    pub usage: Option<UsageModel>,
    pub plan_usage: Option<PlanUsage>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingChargeOutcome {
    pub ok: bool,
    pub charge_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub error: Option<String>,
    pub message: Option<String>,
    pub portal_url: Option<String>,
    pub retry_after: Option<f64>,
    pub actor: Option<String>,
    pub code: Option<String>,
    pub recovery: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingChargeStatus {
    pub ok: bool,
    /// `"pending"`, `"settled"`, or `"failed"`.
    pub status: Option<String>,
    pub amount_usd: Option<String>,
    pub settled_at: Option<String>,
    pub reason: Option<String>,
    pub error: Option<String>,
    pub message: Option<String>,
    pub portal_url: Option<String>,
    pub retry_after: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingMutationOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub message: Option<String>,
    pub portal_url: Option<String>,
    pub retry_after: Option<f64>,
    pub actor: Option<String>,
    pub code: Option<String>,
    pub recovery: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CurrentSubscription {
    pub tier_id: Option<String>,
    pub tier_name: Option<String>,
    pub monthly_credits: Option<String>,
    pub credits_remaining: Option<String>,
    pub cycle_ends_at: Option<String>,
    pub pending_downgrade_tier_name: Option<String>,
    pub pending_downgrade_at: Option<String>,
    pub pending_downgrade_display: Option<String>,
    pub cancel_at_period_end: bool,
    pub cancellation_effective_at: Option<String>,
    pub cancellation_effective_display: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubscriptionTierOption {
    pub tier_id: String,
    pub name: String,
    pub tier_order: i64,
    pub dollars_per_month_display: String,
    pub monthly_credits: Option<String>,
    pub is_current: bool,
    pub is_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubscriptionState {
    pub ok: bool,
    pub logged_in: bool,
    pub is_admin: bool,
    pub can_change_plan: bool,
    pub org_name: Option<String>,
    pub org_id: Option<String>,
    pub role: Option<String>,
    pub context: Option<String>,
    pub current: Option<CurrentSubscription>,
    pub tiers: Vec<SubscriptionTierOption>,
    pub portal_url: Option<String>,
    pub error: Option<String>,
    pub usage: Option<UsageModel>,
    pub plan_usage: Option<PlanUsage>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubscriptionPreview {
    pub ok: bool,
    /// `"charge_now"`, `"scheduled"`, `"no_op"`, or `"blocked"`.
    pub effect: Option<String>,
    pub reason: Option<String>,
    pub current_tier_id: Option<String>,
    pub current_tier_name: Option<String>,
    pub target_tier_id: Option<String>,
    pub target_tier_name: Option<String>,
    pub monthly_credits_delta: Option<String>,
    pub amount_due_now_cents: Option<i64>,
    pub effective_at: Option<String>,
    pub error: Option<String>,
    pub message: Option<String>,
    pub portal_url: Option<String>,
    pub retry_after: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubscriptionUpgradeOutcome {
    pub ok: bool,
    pub status: Option<String>,
    pub target_tier_name: Option<String>,
    pub recovery_url: Option<String>,
    pub reason: Option<String>,
    pub idempotency_key: Option<String>,
    pub error: Option<String>,
    pub message: Option<String>,
    pub portal_url: Option<String>,
    pub retry_after: Option<f64>,
}

/// Pure validation result for a dollar amount (`billing-amounts.ts`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingAmountValidation {
    pub valid: bool,
    pub cents: i64,
    pub normalized_usd: Option<String>,
    pub error: Option<String>,
}

/// Pure validation result for Auto-Reload threshold + reload-to inputs (`auto-reload-row.tsx`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BillingAutoReloadValidation {
    pub valid: bool,
    pub threshold_usd: Option<String>,
    pub reload_to_usd: Option<String>,
    pub error: Option<String>,
}

// MARK: - Pure Validation Helpers (`billing-amounts.ts`)

fn format_cents(cents: i64) -> String {
    if cents % 100 == 0 {
        format!("{}", cents / 100)
    } else {
        format!("{:.2}", (cents as f64) / 100.0)
    }
}

fn bounds_cents(min_usd: f64, max_usd: f64) -> (i64, i64) {
    let min_v = if min_usd.is_finite() && min_usd >= 0.0 {
        min_usd
    } else {
        5.0
    };
    let max_v = if max_usd.is_finite() && max_usd >= min_v {
        max_usd
    } else {
        min_v.max(2000.0)
    };
    ((min_v * 100.0).round() as i64, (max_v * 100.0).round() as i64)
}

fn parse_usd_cents(raw: &str) -> std::result::Result<i64, String> {
    let trimmed = raw.trim().trim_start_matches('$').trim();
    if trimmed.is_empty() {
        return Err("Enter a dollar amount.".into());
    }
    if trimmed.starts_with('-') {
        return Err("Amount must be positive.".into());
    }
    if let Some((whole, frac)) = trimmed.split_once('.') {
        if whole.is_empty() && frac.is_empty() {
            return Err("Enter a valid dollar amount.".into());
        }
        if !whole.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) {
            return Err("Enter a valid dollar amount.".into());
        }
        if frac.len() > 2 {
            return Err("Amount cannot have more than two decimal places.".into());
        }
        let dollars: i64 = if whole.is_empty() {
            0
        } else {
            whole
                .parse()
                .map_err(|_| "Amount is out of range.".to_owned())?
        };
        let cents_part: i64 = match frac.len() {
            0 => 0,
            1 => frac
                .parse::<i64>()
                .map(|d| d * 10)
                .map_err(|_| "Enter a valid dollar amount.".to_owned())?,
            2 => frac
                .parse::<i64>()
                .map_err(|_| "Enter a valid dollar amount.".to_owned())?,
            _ => unreachable!(),
        };
        dollars
            .checked_mul(100)
            .and_then(|d| d.checked_add(cents_part))
            .ok_or_else(|| "Amount is out of range.".to_owned())
    } else {
        if !trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Err("Enter a valid dollar amount.".into());
        }
        let dollars: i64 = trimmed
            .parse()
            .map_err(|_| "Amount is out of range.".to_owned())?;
        dollars
            .checked_mul(100)
            .ok_or_else(|| "Amount is out of range.".to_owned())
    }
}

/// Clamp a dollar amount to `[min_usd, max_usd]` and return clean decimal string (`billing-amounts.ts`).
#[uniffi::export]
pub fn clamp_billing_amount(value: f64, min_usd: f64, max_usd: f64) -> String {
    let (min_c, max_c) = bounds_cents(min_usd, max_usd);
    let raw_c = if value.is_finite() {
        (value * 100.0).round() as i64
    } else {
        min_c
    };
    format_cents(raw_c.clamp(min_c, max_c))
}

/// Validate a manual dollar input against `[min_usd, max_usd]` (`billing-amounts.ts`).
#[uniffi::export]
pub fn validate_billing_amount(
    raw: String,
    min_usd: f64,
    max_usd: f64,
) -> BillingAmountValidation {
    let (min_c, max_c) = bounds_cents(min_usd, max_usd);
    match parse_usd_cents(&raw) {
        Err(error) => BillingAmountValidation {
            valid: false,
            cents: 0,
            normalized_usd: None,
            error: Some(error),
        },
        Ok(cents) if cents < min_c || cents > max_c => BillingAmountValidation {
            valid: false,
            cents,
            normalized_usd: None,
            error: Some(format!(
                "Amount must be between ${} and ${}.",
                format_cents(min_c),
                format_cents(max_c)
            )),
        },
        Ok(cents) => BillingAmountValidation {
            valid: true,
            cents,
            normalized_usd: Some(format_cents(cents)),
            error: None,
        },
    }
}

/// Validate Auto-Reload `threshold` and `reload_to` inputs (`auto-reload-row.tsx`).
#[uniffi::export]
pub fn validate_auto_reload_inputs(
    threshold_raw: String,
    reload_to_raw: String,
    min_usd: f64,
    max_usd: f64,
) -> BillingAutoReloadValidation {
    let threshold = validate_billing_amount(threshold_raw, min_usd, max_usd);
    if !threshold.valid {
        return BillingAutoReloadValidation {
            valid: false,
            threshold_usd: None,
            reload_to_usd: None,
            error: threshold.error.map(|e| format!("Threshold: {e}")),
        };
    }
    let reload_to = validate_billing_amount(reload_to_raw, min_usd, max_usd);
    if !reload_to.valid {
        return BillingAutoReloadValidation {
            valid: false,
            threshold_usd: None,
            reload_to_usd: None,
            error: reload_to.error.map(|e| format!("Reload target: {e}")),
        };
    }
    if reload_to.cents <= threshold.cents {
        return BillingAutoReloadValidation {
            valid: false,
            threshold_usd: None,
            reload_to_usd: None,
            error: Some("Reload target must be greater than the threshold.".into()),
        };
    }
    BillingAutoReloadValidation {
        valid: true,
        threshold_usd: threshold.normalized_usd,
        reload_to_usd: reload_to.normalized_usd,
        error: None,
    }
}

// MARK: - Parsers

fn sanitize_url(v: &Value, key: &str) -> Option<String> {
    opt_str_field(v, key).and_then(safe_external_browser_url)
}

fn opt_f64_field(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn opt_i64_field(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn opt_string_from_str_or_num(v: &Value, key: &str) -> Option<String> {
    match v.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_usage_bar(v: &Value) -> UsageBar {
    UsageBar {
        kind: str_field(v, "kind"),
        remaining_display: str_field(v, "remaining_display"),
        total_display: str_field(v, "total_display"),
        spent_display: str_field(v, "spent_display"),
        pct_used: opt_i64_field(v, "pct_used"),
        fill_fraction: v.get("fill_fraction").and_then(Value::as_f64).unwrap_or(0.0),
    }
}

fn parse_usage_model(v: &Value) -> UsageModel {
    UsageModel {
        available: bool_field(v, "available"),
        status: opt_str_field(v, "status"),
        plan_name: opt_str_field(v, "plan_name"),
        renews_at: opt_str_field(v, "renews_at"),
        renews_display: opt_str_field(v, "renews_display"),
        subscription_remaining_display: opt_str_field(v, "subscription_remaining_display"),
        topup_remaining_display: opt_str_field(v, "topup_remaining_display"),
        total_spendable_display: opt_str_field(v, "total_spendable_display"),
        has_topup: bool_field(v, "has_topup"),
        plan_bar: v
            .get("plan_bar")
            .filter(|x| x.is_object())
            .map(parse_usage_bar),
        topup_bar: v
            .get("topup_bar")
            .filter(|x| x.is_object())
            .map(parse_usage_bar),
    }
}

fn parse_plan_usage(v: &Value) -> PlanUsage {
    let gauges = v
        .get("gauges")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|g| PlanUsageGauge {
                    label: str_field(g, "label"),
                    left_fraction: g.get("left_fraction").and_then(Value::as_f64).unwrap_or(0.0),
                    style: str_field(g, "style"),
                    resets_at_ms: opt_i64_field(g, "resets_at_ms"),
                    scope: opt_str_field(g, "scope").unwrap_or_else(|| "all".into()),
                    title: str_field(g, "title"),
                })
                .collect()
        })
        .unwrap_or_default();

    PlanUsage {
        kind: str_field(v, "kind"),
        plan: opt_str_field(v, "plan"),
        gauges,
        top_tier_model_ids: str_list(v.get("top_tier_model_ids")),
        subscription_model_ids: str_list(v.get("subscription_model_ids")),
        featured_model_ids: str_list(v.get("featured_model_ids")),
        paused_reason: opt_str_field(v, "paused_reason"),
        credits_pay: v.get("credits_pay").and_then(Value::as_bool),
    }
}

fn parse_card_info(v: &Value) -> BillingCardInfo {
    BillingCardInfo {
        brand: str_field(v, "brand"),
        last4: str_field(v, "last4"),
        masked: str_field(v, "masked"),
        display: opt_str_field(v, "display"),
        resolved_via: opt_str_field(v, "resolved_via"),
    }
}

fn parse_payment_method(v: &Value) -> BillingPaymentMethod {
    BillingPaymentMethod {
        kind: str_field(v, "kind"),
        brand: opt_str_field(v, "brand"),
        last4: opt_str_field(v, "last4"),
        wallet: opt_str_field(v, "wallet"),
        email: opt_str_field(v, "email"),
        raw_kind: opt_str_field(v, "raw_kind"),
        resolved_via: opt_str_field(v, "resolved_via"),
    }
}

fn parse_monthly_cap(v: &Value) -> BillingMonthlyCap {
    BillingMonthlyCap {
        limit_usd: opt_str_field(v, "limit_usd"),
        limit_display: str_field(v, "limit_display"),
        spent_this_month_usd: opt_str_field(v, "spent_this_month_usd"),
        spent_display: str_field(v, "spent_display"),
        is_default_ceiling: bool_field(v, "is_default_ceiling"),
    }
}

fn parse_auto_reload(v: &Value) -> BillingAutoReload {
    let card = v
        .get("card")
        .filter(|c| c.is_object())
        .map(|c| BillingAutoReloadCard {
            kind: str_field(c, "kind"),
            payment_method_id: opt_str_field(c, "payment_method_id"),
            brand: opt_str_field(c, "brand"),
            last4: opt_str_field(c, "last4"),
        });

    BillingAutoReload {
        enabled: bool_field(v, "enabled"),
        threshold_usd: opt_str_field(v, "threshold_usd"),
        threshold_display: str_field(v, "threshold_display"),
        reload_to_usd: opt_str_field(v, "reload_to_usd"),
        reload_to_display: str_field(v, "reload_to_display"),
        card,
    }
}

fn parse_billing_state(v: &Value) -> BillingState {
    BillingState {
        ok: bool_field(v, "ok"),
        logged_in: bool_field(v, "logged_in"),
        free_tier_account: bool_field(v, "free_tier_account"),
        free_tier_model: opt_str_field(v, "free_tier_model"),
        org_name: opt_str_field(v, "org_name"),
        org_slug: opt_str_field(v, "org_slug"),
        role: opt_str_field(v, "role"),
        is_admin: bool_field(v, "is_admin"),
        can_change_plan: bool_field(v, "can_change_plan"),
        can_charge: bool_field(v, "can_charge"),
        balance_usd: opt_str_field(v, "balance_usd"),
        balance_display: opt_str_field(v, "balance_display"),
        cli_billing_enabled: bool_field(v, "cli_billing_enabled"),
        charge_presets: str_list(v.get("charge_presets")),
        charge_presets_display: str_list(v.get("charge_presets_display")),
        min_usd: opt_str_field(v, "min_usd"),
        max_usd: opt_str_field(v, "max_usd"),
        card: v
            .get("card")
            .filter(|c| c.is_object())
            .map(parse_card_info),
        payment_method: v
            .get("payment_method")
            .filter(|m| m.is_object())
            .map(parse_payment_method),
        monthly_cap: v
            .get("monthly_cap")
            .filter(|c| c.is_object())
            .map(parse_monthly_cap),
        auto_reload: v
            .get("auto_reload")
            .filter(|a| a.is_object())
            .map(parse_auto_reload),
        keep_going_on_credits: v.get("keep_going_on_credits").and_then(Value::as_bool),
        portal_url: sanitize_url(v, "portal_url"),
        error: opt_str_field(v, "error"),
        usage: v
            .get("usage")
            .filter(|u| u.is_object())
            .map(parse_usage_model),
        plan_usage: v
            .get("plan_usage")
            .filter(|p| p.is_object())
            .map(parse_plan_usage),
    }
}

fn parse_mutation_outcome(v: &Value) -> BillingMutationOutcome {
    BillingMutationOutcome {
        ok: bool_field(v, "ok"),
        error: opt_str_field(v, "error"),
        message: opt_str_field(v, "message"),
        portal_url: sanitize_url(v, "portal_url"),
        retry_after: opt_f64_field(v, "retry_after"),
        actor: opt_str_field(v, "actor"),
        code: opt_str_field(v, "code"),
        recovery: opt_str_field(v, "recovery"),
    }
}

fn parse_subscription_state(v: &Value) -> SubscriptionState {
    let current = v
        .get("current")
        .filter(|c| c.is_object())
        .map(|c| CurrentSubscription {
            tier_id: opt_str_field(c, "tier_id"),
            tier_name: opt_str_field(c, "tier_name"),
            monthly_credits: opt_str_field(c, "monthly_credits"),
            credits_remaining: opt_str_field(c, "credits_remaining"),
            cycle_ends_at: opt_str_field(c, "cycle_ends_at"),
            pending_downgrade_tier_name: opt_str_field(c, "pending_downgrade_tier_name"),
            pending_downgrade_at: opt_str_field(c, "pending_downgrade_at"),
            pending_downgrade_display: opt_str_field(c, "pending_downgrade_display"),
            cancel_at_period_end: bool_field(c, "cancel_at_period_end"),
            cancellation_effective_at: opt_str_field(c, "cancellation_effective_at"),
            cancellation_effective_display: opt_str_field(c, "cancellation_effective_display"),
        });

    let tiers = v
        .get("tiers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|t| SubscriptionTierOption {
                    tier_id: str_field(t, "tier_id"),
                    name: str_field(t, "name"),
                    tier_order: t.get("tier_order").and_then(Value::as_i64).unwrap_or(0),
                    dollars_per_month_display: str_field(t, "dollars_per_month_display"),
                    monthly_credits: opt_str_field(t, "monthly_credits"),
                    is_current: bool_field(t, "is_current"),
                    is_enabled: bool_field(t, "is_enabled"),
                })
                .collect()
        })
        .unwrap_or_default();

    SubscriptionState {
        ok: bool_field(v, "ok"),
        logged_in: bool_field(v, "logged_in"),
        is_admin: bool_field(v, "is_admin"),
        can_change_plan: bool_field(v, "can_change_plan"),
        org_name: opt_str_field(v, "org_name"),
        org_id: opt_str_field(v, "org_id"),
        role: opt_str_field(v, "role"),
        context: opt_str_field(v, "context"),
        current,
        tiers,
        portal_url: sanitize_url(v, "portal_url"),
        error: opt_str_field(v, "error"),
        usage: v
            .get("usage")
            .filter(|u| u.is_object())
            .map(parse_usage_model),
        plan_usage: v
            .get("plan_usage")
            .filter(|p| p.is_object())
            .map(parse_plan_usage),
    }
}

// MARK: - HermesClient RPC Methods

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Fetch Nous Portal billing state (`billing.state`).
    pub async fn billing_state(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<BillingState> {
        let p = with_profile(params(json!({})), &profile);
        let value = self
            .call(&gateway_id, "billing.state", p)
            .await
            .map_err(|e| map_old_gateway_error("load billing state", e))?;
        Ok(parse_billing_state(&value))
    }

    /// Start an immediate top-up charge (`billing.charge`).
    pub async fn billing_charge(
        &self,
        gateway_id: String,
        amount_usd: String,
        idempotency_key: Option<String>,
        profile: Option<String>,
    ) -> Result<BillingChargeOutcome> {
        let trimmed_amount = amount_usd.trim();
        if trimmed_amount.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Charge amount is required.".into(),
            });
        }
        let mut body = Map::new();
        body.insert("amount_usd".into(), json!(trimmed_amount));
        if let Some(key) = idempotency_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("idempotency_key".into(), json!(key));
        }
        let p = with_profile(params(Value::Object(body)), &profile);
        let value = self
            .call(&gateway_id, "billing.charge", p)
            .await
            .map_err(|e| map_old_gateway_error("charge credits", e))?;
        Ok(BillingChargeOutcome {
            ok: bool_field(&value, "ok"),
            charge_id: opt_str_field(&value, "charge_id"),
            idempotency_key: opt_str_field(&value, "idempotency_key"),
            error: opt_str_field(&value, "error"),
            message: opt_str_field(&value, "message"),
            portal_url: sanitize_url(&value, "portal_url"),
            retry_after: opt_f64_field(&value, "retry_after"),
            actor: opt_str_field(&value, "actor"),
            code: opt_str_field(&value, "code"),
            recovery: opt_str_field(&value, "recovery"),
        })
    }

    /// Poll a pending top-up charge (`billing.charge_status`).
    pub async fn billing_charge_status(
        &self,
        gateway_id: String,
        charge_id: String,
        profile: Option<String>,
    ) -> Result<BillingChargeStatus> {
        let trimmed = charge_id.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Charge id is required.".into(),
            });
        }
        let p = with_profile(params(json!({ "charge_id": trimmed })), &profile);
        let value = self
            .call(&gateway_id, "billing.charge_status", p)
            .await
            .map_err(|e| map_old_gateway_error("check charge status", e))?;
        Ok(BillingChargeStatus {
            ok: bool_field(&value, "ok"),
            status: opt_str_field(&value, "status"),
            amount_usd: opt_string_from_str_or_num(&value, "amount_usd"),
            settled_at: opt_str_field(&value, "settled_at"),
            reason: opt_str_field(&value, "reason"),
            error: opt_str_field(&value, "error"),
            message: opt_str_field(&value, "message"),
            portal_url: sanitize_url(&value, "portal_url"),
            retry_after: opt_f64_field(&value, "retry_after"),
        })
    }

    /// Configure or disable credit Auto-Reload (`billing.auto_reload`).
    /// Both amounts are required even to turn it off (`methods_session.py:1911-1912`);
    /// desktop sends the current ones (`auto-reload-row.tsx` `disable`).
    pub async fn billing_auto_reload(
        &self,
        gateway_id: String,
        enabled: bool,
        threshold: Option<String>,
        top_up_amount: Option<String>,
        profile: Option<String>,
    ) -> Result<BillingMutationOutcome> {
        let amount = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let (Some(th), Some(amt)) = (amount(&threshold), amount(&top_up_amount)) else {
            return Err(HermesError::InvalidConfig {
                message: "Auto-Reload needs both a threshold and a reload amount.".into(),
            });
        };
        let body = json!({ "enabled": enabled, "threshold": th, "top_up_amount": amt });
        let p = with_profile(params(body), &profile);
        let value = self
            .call(&gateway_id, "billing.auto_reload", p)
            .await
            .map_err(|e| map_old_gateway_error("update auto-reload settings", e))?;
        Ok(parse_mutation_outcome(&value))
    }

    /// Toggle whether plan-window overages draw from prepaid credits (`billing.keep_going_on_credits`).
    pub async fn billing_keep_going_on_credits(
        &self,
        gateway_id: String,
        enabled: bool,
        profile: Option<String>,
    ) -> Result<BillingMutationOutcome> {
        let p = with_profile(params(json!({ "enabled": enabled })), &profile);
        let value = self
            .call(&gateway_id, "billing.keep_going_on_credits", p)
            .await
            .map_err(|e| map_old_gateway_error("update keep-going credit setting", e))?;
        Ok(parse_mutation_outcome(&value))
    }

    /// Authorize expanded billing/charge scopes in the browser (`billing.step_up`).
    /// Emits `billing.step_up.verification` with `{verification_url, user_code}` while waiting.
    pub async fn billing_step_up(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<BillingMutationOutcome> {
        let p = with_profile(params(json!({})), &profile);
        let value = self
            .call(&gateway_id, "billing.step_up", p)
            .await
            .map_err(|e| map_old_gateway_error("perform billing step-up authorization", e))?;
        let mut outcome = parse_mutation_outcome(&value);
        // `granted: false` when server declines / downscopes cleanly.
        if value.get("granted").and_then(Value::as_bool) == Some(false) && outcome.ok {
            outcome.ok = false;
            if outcome.message.is_none() {
                outcome.message = Some("Step-up authorization was not granted.".into());
            }
        }
        Ok(outcome)
    }

    /// Fetch subscription plan state (`subscription.state`).
    pub async fn subscription_state(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<SubscriptionState> {
        let p = with_profile(params(json!({})), &profile);
        let value = self
            .call(&gateway_id, "subscription.state", p)
            .await
            .map_err(|e| map_old_gateway_error("load subscription state", e))?;
        Ok(parse_subscription_state(&value))
    }

    /// Preview a subscription tier change before confirming (`subscription.preview`).
    pub async fn subscription_preview(
        &self,
        gateway_id: String,
        subscription_type_id: String,
        profile: Option<String>,
    ) -> Result<SubscriptionPreview> {
        let trimmed = subscription_type_id.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Target subscription tier is required.".into(),
            });
        }
        let p = with_profile(
            params(json!({ "subscription_type_id": trimmed })),
            &profile,
        );
        let value = self
            .call(&gateway_id, "subscription.preview", p)
            .await
            .map_err(|e| map_old_gateway_error("preview subscription change", e))?;
        Ok(SubscriptionPreview {
            ok: bool_field(&value, "ok"),
            effect: opt_str_field(&value, "effect"),
            reason: opt_str_field(&value, "reason"),
            current_tier_id: opt_str_field(&value, "current_tier_id"),
            current_tier_name: opt_str_field(&value, "current_tier_name"),
            target_tier_id: opt_str_field(&value, "target_tier_id"),
            target_tier_name: opt_str_field(&value, "target_tier_name"),
            monthly_credits_delta: opt_str_field(&value, "monthly_credits_delta"),
            amount_due_now_cents: opt_i64_field(&value, "amount_due_now_cents"),
            effective_at: opt_str_field(&value, "effective_at"),
            error: opt_str_field(&value, "error"),
            message: opt_str_field(&value, "message"),
            portal_url: sanitize_url(&value, "portal_url"),
            retry_after: opt_f64_field(&value, "retry_after"),
        })
    }

    /// Schedule a downgrade, lateral switch, or period-end cancellation (`subscription.change`).
    pub async fn subscription_change(
        &self,
        gateway_id: String,
        subscription_type_id: Option<String>,
        cancel: bool,
        profile: Option<String>,
    ) -> Result<BillingMutationOutcome> {
        let cleaned_tier = subscription_type_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if !cancel && cleaned_tier.is_none() {
            return Err(HermesError::InvalidConfig {
                message: "Either a target subscription tier or cancel=true is required.".into(),
            });
        }
        let mut body = Map::new();
        body.insert("cancel".into(), json!(cancel));
        if let Some(tier) = cleaned_tier {
            body.insert("subscription_type_id".into(), json!(tier));
        }
        let p = with_profile(params(Value::Object(body)), &profile);
        let value = self
            .call(&gateway_id, "subscription.change", p)
            .await
            .map_err(|e| map_old_gateway_error("change subscription", e))?;
        Ok(parse_mutation_outcome(&value))
    }

    /// Undo a pending downgrade or scheduled cancellation (`subscription.resume`).
    pub async fn subscription_resume(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<BillingMutationOutcome> {
        let p = with_profile(params(json!({})), &profile);
        let value = self
            .call(&gateway_id, "subscription.resume", p)
            .await
            .map_err(|e| map_old_gateway_error("resume subscription", e))?;
        Ok(parse_mutation_outcome(&value))
    }

    /// Commit a subscription tier upgrade (`subscription.upgrade`).
    pub async fn subscription_upgrade(
        &self,
        gateway_id: String,
        subscription_type_id: String,
        idempotency_key: Option<String>,
        profile: Option<String>,
    ) -> Result<SubscriptionUpgradeOutcome> {
        let trimmed = subscription_type_id.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Target subscription tier is required.".into(),
            });
        }
        let mut body = Map::new();
        body.insert("subscription_type_id".into(), json!(trimmed));
        if let Some(key) = idempotency_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("idempotency_key".into(), json!(key));
        }
        let p = with_profile(params(Value::Object(body)), &profile);
        let value = self
            .call(&gateway_id, "subscription.upgrade", p)
            .await
            .map_err(|e| map_old_gateway_error("upgrade subscription", e))?;
        Ok(SubscriptionUpgradeOutcome {
            ok: bool_field(&value, "ok"),
            status: opt_str_field(&value, "status"),
            target_tier_name: opt_str_field(&value, "target_tier_name"),
            recovery_url: sanitize_url(&value, "recovery_url"),
            reason: opt_str_field(&value, "reason"),
            idempotency_key: opt_str_field(&value, "idempotency_key"),
            error: opt_str_field(&value, "error"),
            message: opt_str_field(&value, "message"),
            portal_url: sanitize_url(&value, "portal_url"),
            retry_after: opt_f64_field(&value, "retry_after"),
        })
    }
}

// MARK: - Unit Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_and_auto_reload_validation_match_desktop_rules() {
        assert_eq!(clamp_billing_amount(3.0, 5.0, 2000.0), "5");
        assert_eq!(clamp_billing_amount(25.5, 5.0, 2000.0), "25.50");
        assert_eq!(clamp_billing_amount(9999.0, 5.0, 2000.0), "2000");

        let ok = validate_billing_amount("$25.50".into(), 5.0, 2000.0);
        assert!(ok.valid);
        assert_eq!(ok.cents, 2550);
        assert_eq!(ok.normalized_usd.as_deref(), Some("25.50"));

        assert!(!validate_billing_amount("25.555".into(), 5.0, 2000.0).valid);
        assert!(!validate_billing_amount("4".into(), 5.0, 2000.0).valid);
        assert!(!validate_billing_amount("-10".into(), 5.0, 2000.0).valid);

        let ar_bad = validate_auto_reload_inputs("25".into(), "25".into(), 5.0, 2000.0);
        assert!(!ar_bad.valid);
        let ar_good = validate_auto_reload_inputs("10".into(), "50".into(), 5.0, 2000.0);
        assert!(ar_good.valid);
        assert_eq!(ar_good.threshold_usd.as_deref(), Some("10"));
        assert_eq!(ar_good.reload_to_usd.as_deref(), Some("50"));
    }

    #[test]
    fn portal_url_rejects_unsafe_schemes() {
        let parsed = parse_billing_state(&json!({
            "ok": true,
            "logged_in": true,
            "portal_url": "javascript:alert(1)"
        }));
        assert_eq!(parsed.portal_url, None);

        let ok = parse_billing_state(&json!({
            "ok": true,
            "logged_in": true,
            "portal_url": "https://portal.nousresearch.com/billing"
        }));
        assert_eq!(
            ok.portal_url.as_deref(),
            Some("https://portal.nousresearch.com/billing")
        );
    }
}
