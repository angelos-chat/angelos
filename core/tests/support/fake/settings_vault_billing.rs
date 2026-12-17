//! Fake gateway RPC handlers for Credential Vault & Billing / Subscription
//! (`tui_gateway/methods_vault.py`, `tui_gateway/methods_session.py`, `tui_gateway/billing_view.py`).

use std::collections::HashMap;

use serde_json::{json, Value};

use super::super::{FakeState, Reply};

#[derive(Debug, Clone)]
pub struct FakeVaultEntry {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub origin: Option<String>,
    pub created_at: String,
    pub identifier: Option<String>,
    pub identifier_type: Option<String>,
    pub has_otp: bool,
    pub backend: String,
    /// Stored server-side only; never returned in `vault.list`.
    pub secret: Value,
}

#[derive(Debug, Clone)]
pub struct FakeVaultSourceState {
    pub name: String,
    pub display_name: String,
    pub enabled: bool,
    pub needs_unlock: bool,
    pub unlocked: bool,
    pub installed: bool,
    pub expected_password: String,
}

#[derive(Debug, Clone)]
pub struct FakeVaultProfile {
    pub items: Vec<FakeVaultEntry>,
    pub sources: Vec<FakeVaultSourceState>,
    pub next_seq: usize,
}

impl Default for FakeVaultProfile {
    fn default() -> Self {
        Self {
            items: vec![FakeVaultEntry {
                id: "v_1".into(),
                kind: "login".into(),
                label: "GitHub".into(),
                origin: Some("https://github.com".into()),
                created_at: "2026-11-01T12:00:00Z".into(),
                identifier: Some("octocat".into()),
                identifier_type: Some("username".into()),
                has_otp: true,
                backend: "local".into(),
                secret: json!({ "password": "seeded-password" }),
            }],
            sources: vec![
                FakeVaultSourceState {
                    name: "local".into(),
                    display_name: "Local Encrypted Vault".into(),
                    enabled: true,
                    needs_unlock: false,
                    unlocked: true,
                    installed: true,
                    expected_password: String::new(),
                },
                FakeVaultSourceState {
                    name: "bitwarden".into(),
                    display_name: "Bitwarden".into(),
                    enabled: false,
                    needs_unlock: true,
                    unlocked: false,
                    installed: true,
                    expected_password: "bw-master-password".into(),
                },
                FakeVaultSourceState {
                    name: "onepassword".into(),
                    display_name: "1Password".into(),
                    enabled: false,
                    needs_unlock: true,
                    unlocked: false,
                    installed: false,
                    expected_password: "1p-master-password".into(),
                },
            ],
            next_seq: 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FakeChargeRecord {
    pub charge_id: String,
    pub amount_usd: String,
    pub polls_remaining: usize,
    pub fail_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FakeBillingProfile {
    pub logged_in: bool,
    pub free_tier_account: bool,
    pub free_tier_model: Option<String>,
    pub is_admin: bool,
    pub can_charge: bool,
    pub can_change_plan: bool,
    pub require_step_up_for_charge: bool,
    pub step_up_granted: bool,
    pub step_up_verification_url: String,
    pub step_up_user_code: String,
    pub forced_charge_error: Option<String>,
    pub balance_cents: i64,
    pub keep_going_on_credits: bool,
    pub auto_reload_enabled: bool,
    pub auto_reload_threshold: String,
    pub auto_reload_to: String,
    pub payment_method_kind: String, // "card" | "link" | "none"
    pub current_tier_id: String,
    pub pending_downgrade_tier_name: Option<String>,
    pub cancel_at_period_end: bool,
    pub upgrade_requires_recovery: bool,
    /// The next `billing.charge_status` answers a 429 envelope with `retry_after`.
    pub charge_status_rate_limited_once: bool,
    pub next_charge_seq: usize,
    pub charges: HashMap<String, FakeChargeRecord>,
    pub idempotency_cache: HashMap<(String, String), String>,
    pub charge_calls: usize,
    pub step_up_calls: usize,
}

impl Default for FakeBillingProfile {
    fn default() -> Self {
        Self {
            logged_in: true,
            free_tier_account: false,
            free_tier_model: None,
            is_admin: true,
            can_charge: true,
            can_change_plan: true,
            require_step_up_for_charge: false,
            step_up_granted: true,
            step_up_verification_url: "https://nousresearch.com/device?code=HERM-4242".into(),
            step_up_user_code: "HERM-4242".into(),
            forced_charge_error: None,
            balance_cents: 2450,
            keep_going_on_credits: false,
            auto_reload_enabled: false,
            auto_reload_threshold: "10".into(),
            auto_reload_to: "50".into(),
            payment_method_kind: "card".into(),
            current_tier_id: "pro".into(),
            pending_downgrade_tier_name: None,
            cancel_at_period_end: false,
            upgrade_requires_recovery: false,
            charge_status_rate_limited_once: false,
            next_charge_seq: 1,
            charges: HashMap::new(),
            idempotency_cache: HashMap::new(),
            charge_calls: 0,
            step_up_calls: 0,
        }
    }
}

fn scope_key(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        "default".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn format_cents_str(cents: i64) -> String {
    if cents % 100 == 0 {
        format!("{}", cents / 100)
    } else {
        format!("{:.2}", (cents as f64) / 100.0)
    }
}

fn format_cents_display(cents: i64) -> String {
    format!("${:.2}", (cents as f64) / 100.0)
}

fn parse_cents(raw: &str) -> Option<i64> {
    let s = raw.trim().trim_start_matches('$');
    let f: f64 = s.parse().ok()?;
    if !f.is_finite() || f <= 0.0 {
        return None;
    }
    Some((f * 100.0).round() as i64)
}

fn usage_payload(b: &FakeBillingProfile) -> Value {
    let balance = format_cents_display(b.balance_cents);
    json!({
        "ok": true,
        "available": true,
        "status": "active",
        "plan_name": if b.current_tier_id == "max" { "Max" } else if b.current_tier_id == "starter" { "Starter" } else { "Pro" },
        "renews_at": "2026-12-01T00:00:00Z",
        "renews_display": "Dec 1, 2026",
        "subscription_remaining_display": "$18.40",
        "topup_remaining_display": balance,
        "total_spendable_display": format_cents_display(b.balance_cents + 1840),
        "has_topup": b.balance_cents > 0,
        "plan_bar": {
            "kind": "plan",
            "remaining_display": "$18.40",
            "total_display": "$25.00",
            "spent_display": "$6.60",
            "pct_used": 26,
            "fill_fraction": 0.74
        },
        "topup_bar": {
            "kind": "topup",
            "remaining_display": format_cents_display(b.balance_cents),
            "total_display": "$50.00",
            "spent_display": "$25.50",
            "pct_used": null,
            "fill_fraction": ((b.balance_cents as f64) / 5000.0).clamp(0.0, 1.0)
        }
    })
}

fn plan_usage_payload(b: &FakeBillingProfile) -> Value {
    json!({
        "kind": "usage_window",
        "plan": b.current_tier_id,
        "gauges": [
            {
                "label": "day",
                "left_fraction": 0.82,
                "style": "percent",
                "resets_at_ms": 1794600000000_i64,
                "scope": "all",
                "title": "Daily"
            }
        ],
        "top_tier_model_ids": ["nous/hermes-4"],
        "subscription_model_ids": ["nous/hermes-4"],
        "featured_model_ids": ["nous/hermes-4"],
        "paused_reason": null,
        "credits_pay": b.keep_going_on_credits
    })
}

fn vault_profile_mut<'a>(
    map: &'a mut HashMap<String, FakeVaultProfile>,
    key: &str,
) -> &'a mut FakeVaultProfile {
    map.entry(key.to_owned()).or_default()
}

fn billing_profile_mut<'a>(
    map: &'a mut HashMap<String, FakeBillingProfile>,
    key: &str,
) -> &'a mut FakeBillingProfile {
    map.entry(key.to_owned()).or_default()
}

impl FakeState {
    pub(in super::super) fn handle_vault_billing_rpc(
        &mut self,
        method: &str,
        p: &Value,
    ) -> Option<Reply> {
        let is_vault = matches!(
            method,
            "vault.list"
                | "vault.sources"
                | "vault.source.set"
                | "vault.unlock"
                | "vault.lock"
                | "vault.add"
                | "vault.remove"
        );
        let is_billing = matches!(
            method,
            "billing.state"
                | "billing.charge"
                | "billing.charge_status"
                | "billing.auto_reload"
                | "billing.keep_going_on_credits"
                | "billing.step_up"
                | "subscription.state"
                | "subscription.preview"
                | "subscription.change"
                | "subscription.resume"
                | "subscription.upgrade"
        );
        if !is_vault && !is_billing {
            return None;
        }
        if self.options.no_settings_routes {
            return Some(Err((
                -32601,
                format!("Method not found: {method}"),
                json!(null),
            )));
        }

        let profile = p.get("profile").and_then(Value::as_str).unwrap_or("");
        let key = scope_key(profile);

        if is_vault {
            return Some(self.handle_vault_rpc(method, p, &key));
        }
        Some(self.handle_billing_rpc(method, p, &key))
    }

    fn handle_vault_rpc(&mut self, method: &str, p: &Value, key: &str) -> Reply {
        let vp = vault_profile_mut(&mut self.settings.vault_profiles, key);
        match method {
            "vault.list" => {
                let items: Vec<Value> = vp
                    .items
                    .iter()
                    .map(|item| {
                        json!({
                            "id": item.id,
                            "kind": item.kind,
                            "label": item.label,
                            "origin": item.origin,
                            "created_at": item.created_at,
                            "identifier": item.identifier,
                            "identifier_type": item.identifier_type,
                            "has_otp": item.has_otp,
                            "allowed_origins": [],
                            "backend": item.backend
                        })
                    })
                    .collect();
                Ok(json!({ "items": items }))
            }
            "vault.sources" => {
                let sources: Vec<Value> = vp
                    .sources
                    .iter()
                    .map(|s| {
                        json!({
                            "name": s.name,
                            "display_name": s.display_name,
                            "enabled": s.enabled,
                            "needs_unlock": s.needs_unlock,
                            "unlocked": s.unlocked,
                            "installed": s.installed
                        })
                    })
                    .collect();
                Ok(json!({ "sources": sources }))
            }
            "vault.source.set" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("");
                let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                let Some(src) = vp.sources.iter_mut().find(|s| s.name == name) else {
                    return Err((5095, format!("Unknown vault source '{name}'."), json!(null)));
                };
                if enabled && !src.installed {
                    return Err((
                        5095,
                        format!("{} CLI is not installed on the gateway.", src.display_name),
                        json!(null),
                    ));
                }
                src.enabled = enabled;
                Ok(json!({ "name": src.name, "enabled": src.enabled }))
            }
            "vault.unlock" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("");
                let password = p.get("password").and_then(Value::as_str).unwrap_or("");
                let Some(src) = vp.sources.iter_mut().find(|s| s.name == name) else {
                    return Err((5095, format!("Unknown vault source '{name}'."), json!(null)));
                };
                if src.needs_unlock && password != src.expected_password {
                    return Err((
                        5095,
                        format!("Incorrect master password for {} (submitted {}).", src.display_name, password),
                        json!(null),
                    ));
                }
                src.unlocked = true;
                Ok(json!({ "name": src.name, "unlocked": true }))
            }
            "vault.lock" => {
                let name = p.get("name").and_then(Value::as_str).filter(|s| !s.is_empty());
                if let Some(target) = name {
                    let Some(src) = vp.sources.iter_mut().find(|s| s.name == target) else {
                        return Err((5095, format!("Unknown vault source '{target}'."), json!(null)));
                    };
                    if src.needs_unlock {
                        src.unlocked = false;
                    }
                } else {
                    for src in &mut vp.sources {
                        if src.needs_unlock {
                            src.unlocked = false;
                        }
                    }
                }
                Ok(json!({ "locked": true }))
            }
            "vault.add" => {
                let kind = p.get("kind").and_then(Value::as_str).unwrap_or("");
                let label = p.get("label").and_then(Value::as_str).unwrap_or("");
                let origin = p
                    .get("origin")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let secret = p.get("secret").cloned().unwrap_or_else(|| json!({}));
                if !matches!(kind, "login" | "payment" | "address") || label.trim().is_empty() {
                    return Err((5095, "Invalid vault item payload.".into(), json!(null)));
                }
                let id = format!("v_{}", vp.next_seq);
                vp.next_seq += 1;
                let identifier = secret
                    .get("identifier")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        secret
                            .get("card_number")
                            .and_then(Value::as_str)
                            .and_then(|n| n.get(n.len().saturating_sub(4)..))
                            .map(|last4| format!("•••• {last4}"))
                    })
                    .or_else(|| {
                        secret
                            .get("city")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
                let identifier_type = secret
                    .get("identifier_type")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let has_otp = secret
                    .get("otp_secret")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                vp.items.push(FakeVaultEntry {
                    id: id.clone(),
                    kind: kind.to_owned(),
                    label: label.trim().to_owned(),
                    origin,
                    created_at: "2026-11-13T09:50:00Z".into(),
                    identifier,
                    identifier_type,
                    has_otp,
                    backend: "local".into(),
                    secret,
                });
                Ok(json!({ "id": id }))
            }
            "vault.remove" => {
                let id = p.get("id").and_then(Value::as_str).unwrap_or("");
                let before = vp.items.len();
                vp.items.retain(|i| i.id != id);
                Ok(json!({ "removed": vp.items.len() < before }))
            }
            _ => unreachable!(),
        }
    }

    fn handle_billing_rpc(&mut self, method: &str, p: &Value, key: &str) -> Reply {
        if method == "billing.step_up" {
            let (url, code) = {
                let bp = billing_profile_mut(&mut self.settings.billing_profiles, key);
                bp.step_up_calls += 1;
                bp.step_up_granted = true;
                bp.require_step_up_for_charge = false;
                (
                    bp.step_up_verification_url.clone(),
                    bp.step_up_user_code.clone(),
                )
            };
            // Mirror `tui_gateway/methods_session.py`: emit session-less broadcast before resolving.
            self.send(json!({
                "jsonrpc": "2.0",
                "method": "event",
                "params": {
                    "type": "billing.step_up.verification",
                    "session_id": "",
                    "payload": {
                        "verification_url": url,
                        "user_code": code
                    }
                }
            }));
            return Ok(json!({
                "ok": true,
                "granted": true,
                "message": "Step-up verification complete."
            }));
        }

        let bp = billing_profile_mut(&mut self.settings.billing_profiles, key);
        match method {
            "billing.state" => {
                if bp.free_tier_account {
                    return Ok(json!({
                        "ok": true,
                        "logged_in": bp.logged_in,
                        "free_tier_account": true,
                        "free_tier_model": bp.free_tier_model.clone().unwrap_or_else(|| "nous/hermes-3-free".into())
                    }));
                }
                if !bp.logged_in {
                    return Ok(json!({
                        "ok": true,
                        "logged_in": false,
                        "free_tier_account": false,
                        "portal_url": "https://portal.nousresearch.com/login"
                    }));
                }
                let card = match bp.payment_method_kind.as_str() {
                    "card" => json!({
                        "brand": "Visa",
                        "last4": "4242",
                        "masked": "Visa •••• 4242",
                        "display": "Visa •••• 4242",
                        "resolved_via": "stripe"
                    }),
                    _ => json!(null),
                };
                let payment_method = match bp.payment_method_kind.as_str() {
                    "card" => json!({
                        "kind": "card",
                        "brand": "Visa",
                        "last4": "4242",
                        "resolved_via": "stripe"
                    }),
                    "link" => json!({
                        "kind": "link",
                        "email": "ada@example.org",
                        "resolved_via": "stripe"
                    }),
                    _ => json!(null),
                };
                Ok(json!({
                    "ok": true,
                    "logged_in": true,
                    "free_tier_account": false,
                    "org_name": "Hermes Labs",
                    "org_slug": "hermes-labs",
                    "role": if bp.is_admin { "admin" } else { "member" },
                    "is_admin": bp.is_admin,
                    "can_change_plan": bp.can_change_plan,
                    "can_charge": bp.can_charge,
                    "balance_usd": format_cents_str(bp.balance_cents),
                    "balance_display": format_cents_display(bp.balance_cents),
                    "cli_billing_enabled": true,
                    "charge_presets": ["10", "25", "50", "100"],
                    "charge_presets_display": ["$10", "$25", "$50", "$100"],
                    "min_usd": "5",
                    "max_usd": "2000",
                    "card": card,
                    "payment_method": payment_method,
                    "monthly_cap": {
                        "limit_usd": "200",
                        "limit_display": "$200.00",
                        "spent_this_month_usd": "42.00",
                        "spent_display": "$42.00",
                        "is_default_ceiling": false
                    },
                    "auto_reload": {
                        "enabled": bp.auto_reload_enabled,
                        "threshold_usd": bp.auto_reload_threshold,
                        "threshold_display": format!("${}", bp.auto_reload_threshold),
                        "reload_to_usd": bp.auto_reload_to,
                        "reload_to_display": format!("${}", bp.auto_reload_to),
                        "card": { "kind": "default_card" }
                    },
                    "keep_going_on_credits": bp.keep_going_on_credits,
                    "portal_url": "https://portal.nousresearch.com/billing",
                    "usage": usage_payload(bp),
                    "plan_usage": plan_usage_payload(bp)
                }))
            }
            "billing.charge" => {
                bp.charge_calls += 1;
                let amount_usd = p.get("amount_usd").and_then(Value::as_str).unwrap_or("25");
                let idem_key = p
                    .get("idempotency_key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("idem_{}", bp.charge_calls));

                if let Some(ref forced_err) = bp.forced_charge_error {
                    let retry_after = if forced_err == "rate_limited" {
                        Some(0.05)
                    } else {
                        None
                    };
                    return Ok(json!({
                        "ok": false,
                        "error": forced_err,
                        "message": format!("Charge blocked: {forced_err}"),
                        "portal_url": "https://portal.nousresearch.com/billing",
                        "retry_after": retry_after,
                        "idempotency_key": idem_key
                    }));
                }

                if bp.require_step_up_for_charge {
                    return Ok(json!({
                        "ok": false,
                        "error": "insufficient_scope",
                        "message": "Authorize additional billing scope to charge your card.",
                        "portal_url": "https://portal.nousresearch.com/billing",
                        "idempotency_key": idem_key
                    }));
                }

                if let Some(existing_id) = bp
                    .idempotency_cache
                    .get(&(idem_key.clone(), amount_usd.to_owned()))
                    .cloned()
                {
                    return Ok(json!({
                        "ok": true,
                        "charge_id": existing_id,
                        "idempotency_key": idem_key
                    }));
                }

                let cid = format!("chg_{}", bp.next_charge_seq);
                bp.next_charge_seq += 1;
                bp.charges.insert(
                    cid.clone(),
                    FakeChargeRecord {
                        charge_id: cid.clone(),
                        amount_usd: amount_usd.to_owned(),
                        polls_remaining: 1,
                        fail_reason: None,
                    },
                );
                bp.idempotency_cache
                    .insert((idem_key.clone(), amount_usd.to_owned()), cid.clone());
                Ok(json!({
                    "ok": true,
                    "charge_id": cid,
                    "idempotency_key": idem_key
                }))
            }
            "billing.charge_status" => {
                if bp.charge_status_rate_limited_once {
                    bp.charge_status_rate_limited_once = false;
                    return Ok(json!({
                        "ok": false,
                        "error": "rate_limited",
                        "message": "Too many requests.",
                        "retry_after": 7
                    }));
                }
                let cid = p.get("charge_id").and_then(Value::as_str).unwrap_or("");
                let Some(rec) = bp.charges.get_mut(cid) else {
                    return Ok(json!({
                        "ok": false,
                        "error": "not_found",
                        "message": format!("Unknown charge '{cid}'.")
                    }));
                };
                if rec.polls_remaining > 0 {
                    rec.polls_remaining -= 1;
                    return Ok(json!({
                        "ok": true,
                        "status": "pending",
                        "amount_usd": rec.amount_usd
                    }));
                }
                if let Some(ref reason) = rec.fail_reason {
                    return Ok(json!({
                        "ok": true,
                        "status": "failed",
                        "amount_usd": rec.amount_usd,
                        "reason": reason
                    }));
                }
                if let Some(add_cents) = parse_cents(&rec.amount_usd) {
                    bp.balance_cents += add_cents;
                    rec.amount_usd = format_cents_str(add_cents);
                }
                Ok(json!({
                    "ok": true,
                    "status": "settled",
                    "amount_usd": rec.amount_usd,
                    "settled_at": "2026-11-13T09:51:00Z"
                }))
            }
            "billing.auto_reload" => {
                // `methods_session.py:1911-1912`: both amounts, even to turn it off.
                if p.get("threshold").is_none_or(Value::is_null)
                    || p.get("top_up_amount").is_none_or(Value::is_null)
                {
                    return Ok(json!({
                        "ok": false,
                        "error": "invalid_request",
                        "message": "threshold and top_up_amount are required"
                    }));
                }
                let enabled = bool_val(p, "enabled");
                bp.auto_reload_enabled = enabled;
                if let Some(th) = p.get("threshold").and_then(Value::as_str) {
                    bp.auto_reload_threshold = th.to_owned();
                } else if let Some(n) = p.get("threshold").and_then(Value::as_f64) {
                    bp.auto_reload_threshold = format!("{n}");
                }
                if let Some(amt) = p.get("top_up_amount").and_then(Value::as_str) {
                    bp.auto_reload_to = amt.to_owned();
                } else if let Some(n) = p.get("top_up_amount").and_then(Value::as_f64) {
                    bp.auto_reload_to = format!("{n}");
                }
                Ok(json!({
                    "ok": true,
                    "message": if enabled { "Auto-reload enabled." } else { "Auto-reload disabled." }
                }))
            }
            "billing.keep_going_on_credits" => {
                let enabled = bool_val(p, "enabled");
                bp.keep_going_on_credits = enabled;
                Ok(json!({
                    "ok": true,
                    "message": if enabled { "Overage credits enabled." } else { "Overage credits disabled." }
                }))
            }
            "subscription.state" => {
                if !bp.logged_in {
                    return Ok(json!({
                        "ok": true,
                        "logged_in": false,
                        "portal_url": "https://portal.nousresearch.com/login"
                    }));
                }
                Ok(json!({
                    "ok": true,
                    "logged_in": true,
                    "is_admin": bp.is_admin,
                    "can_change_plan": bp.can_change_plan,
                    "org_name": "Hermes Labs",
                    "org_id": "org_1",
                    "role": if bp.is_admin { "admin" } else { "member" },
                    "context": "team",
                    "current": {
                        "tier_id": bp.current_tier_id,
                        "tier_name": tier_name_for(&bp.current_tier_id),
                        "monthly_credits": if bp.current_tier_id == "max" { "$100.00" } else if bp.current_tier_id == "starter" { "$10.00" } else { "$25.00" },
                        "credits_remaining": "$18.40",
                        "cycle_ends_at": "2026-12-01T00:00:00Z",
                        "pending_downgrade_tier_name": bp.pending_downgrade_tier_name,
                        "pending_downgrade_at": bp.pending_downgrade_tier_name.as_ref().map(|_| "2026-12-01T00:00:00Z"),
                        "pending_downgrade_display": bp.pending_downgrade_tier_name.as_ref().map(|_| "Dec 1, 2026"),
                        "cancel_at_period_end": bp.cancel_at_period_end,
                        "cancellation_effective_at": if bp.cancel_at_period_end { Some("2026-12-01T00:00:00Z") } else { None },
                        "cancellation_effective_display": if bp.cancel_at_period_end { Some("Dec 1, 2026") } else { None }
                    },
                    "tiers": [
                        {
                            "tier_id": "starter",
                            "name": "Starter",
                            "tier_order": 1,
                            "dollars_per_month_display": "$10/mo",
                            "monthly_credits": "$10.00",
                            "is_current": bp.current_tier_id == "starter",
                            "is_enabled": true
                        },
                        {
                            "tier_id": "pro",
                            "name": "Pro",
                            "tier_order": 2,
                            "dollars_per_month_display": "$25/mo",
                            "monthly_credits": "$25.00",
                            "is_current": bp.current_tier_id == "pro",
                            "is_enabled": true
                        },
                        {
                            "tier_id": "max",
                            "name": "Max",
                            "tier_order": 3,
                            "dollars_per_month_display": "$100/mo",
                            "monthly_credits": "$100.00",
                            "is_current": bp.current_tier_id == "max",
                            "is_enabled": true
                        }
                    ],
                    "portal_url": "https://portal.nousresearch.com/billing",
                    "usage": usage_payload(bp),
                    "plan_usage": plan_usage_payload(bp)
                }))
            }
            "subscription.preview" => {
                let target = p.get("subscription_type_id").and_then(Value::as_str).unwrap_or("");
                let cur_order = tier_order_for(&bp.current_tier_id);
                let tgt_order = tier_order_for(target);
                let effect = if target == bp.current_tier_id {
                    "no_op"
                } else if tgt_order > cur_order {
                    "charge_now"
                } else {
                    "scheduled"
                };
                Ok(json!({
                    "ok": true,
                    "effect": effect,
                    "current_tier_id": bp.current_tier_id,
                    "current_tier_name": tier_name_for(&bp.current_tier_id),
                    "target_tier_id": target,
                    "target_tier_name": tier_name_for(target),
                    "monthly_credits_delta": if tgt_order > cur_order { "+$75.00" } else { "-$15.00" },
                    "amount_due_now_cents": if effect == "charge_now" { Some(7500) } else { None },
                    "effective_at": "2026-12-01T00:00:00Z"
                }))
            }
            "subscription.change" => {
                let cancel = bool_val(p, "cancel");
                if cancel {
                    bp.cancel_at_period_end = true;
                    bp.pending_downgrade_tier_name = None;
                    return Ok(json!({
                        "ok": true,
                        "message": "Subscription cancellation scheduled for Dec 1, 2026.",
                        "payload": { "cancel_at_period_end": true }
                    }));
                }
                let target = p.get("subscription_type_id").and_then(Value::as_str).unwrap_or("starter");
                bp.pending_downgrade_tier_name = Some(tier_name_for(target).to_owned());
                bp.cancel_at_period_end = false;
                Ok(json!({
                    "ok": true,
                    "message": format!("Downgrade to {} scheduled for Dec 1, 2026.", tier_name_for(target)),
                    "payload": { "pending_downgrade_tier_name": tier_name_for(target) }
                }))
            }
            "subscription.resume" => {
                bp.cancel_at_period_end = false;
                bp.pending_downgrade_tier_name = None;
                Ok(json!({
                    "ok": true,
                    "message": "Scheduled subscription change cancelled.",
                    "payload": { "resumed": true }
                }))
            }
            "subscription.upgrade" => {
                let target = p.get("subscription_type_id").and_then(Value::as_str).unwrap_or("max");
                let idem = p
                    .get("idempotency_key")
                    .and_then(Value::as_str)
                    .unwrap_or("sub_idem_1");
                // `methods_session.py:1889-1891`: SCA / decline still answer `ok: true`, with
                // `status` and `recovery_url`.
                if bp.upgrade_requires_recovery {
                    return Ok(json!({
                        "ok": true,
                        "status": "requires_action",
                        "target_tier_name": tier_name_for(target),
                        "recovery_url": "https://portal.nousresearch.com/billing/sca",
                        "reason": "Bank authentication required.",
                        "idempotency_key": idem
                    }));
                }
                bp.current_tier_id = target.to_owned();
                bp.pending_downgrade_tier_name = None;
                bp.cancel_at_period_end = false;
                Ok(json!({
                    "ok": true,
                    "status": "upgraded",
                    "target_tier_name": tier_name_for(target),
                    "idempotency_key": idem
                }))
            }
            _ => unreachable!(),
        }
    }
}

fn bool_val(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn tier_name_for(id: &str) -> &'static str {
    match id {
        "starter" => "Starter",
        "max" => "Max",
        _ => "Pro",
    }
}

fn tier_order_for(id: &str) -> i32 {
    match id {
        "starter" => 1,
        "max" => 3,
        _ => 2,
    }
}
