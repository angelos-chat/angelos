//! Batch 8 Slice 7: Credential Vault & Billing / Subscription integration tests
//! (`tui_gateway/methods_vault.py`, `tui_gateway/methods_session.py`, `tui_gateway/billing_view.py`).

mod support;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use hermes_core::{
    clamp_billing_amount, validate_auto_reload_inputs, validate_billing_amount, validate_vault_add,
    HermesError, VaultAddRequest,
};
use support::{connected, FakeOptions, Heard};
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn contents(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(Arc::clone(&self.0))
    }
}

fn empty_add_request(kind: &str, label: &str) -> VaultAddRequest {
    VaultAddRequest {
        kind: kind.into(),
        label: label.into(),
        origin: String::new(),
        identifier: String::new(),
        identifier_type: "username".into(),
        password: String::new(),
        otp_secret: String::new(),
        card_number: String::new(),
        exp_month: String::new(),
        exp_year: String::new(),
        cvc: String::new(),
        cardholder_name: String::new(),
        billing_zip: String::new(),
        full_name: String::new(),
        address_line1: String::new(),
        address_line2: String::new(),
        city: String::new(),
        state: String::new(),
        postal_code: String::new(),
        country: String::new(),
        phone: String::new(),
        email: String::new(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn vault_roundtrip_profile_isolation_and_secret_hygiene() {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(logs.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (server, client, _rec) = connected(FakeOptions::default()).await;

    // Seeded item never carries secrets on default profile.
    let items_default = client.vault_list("g1".into(), None).await.unwrap();
    assert_eq!(items_default.len(), 1);
    assert_eq!(items_default[0].label, "GitHub");

    // Wrong master password triggers 5095 and scrubs submitted password from error message (`Owner Decision 3`).
    let wrong_pw = "wrong-secret-pw!";
    let err = client
        .vault_unlock("g1".into(), "bitwarden".into(), wrong_pw.into(), None)
        .await
        .unwrap_err();
    match &err {
        HermesError::Rpc { code, message } => {
            assert_eq!(*code, 5095);
            assert!(!message.contains(wrong_pw));
            assert!(message.contains("<redacted>"));
        }
        other => panic!("expected 5095 Rpc error, got {other:?}"),
    }

    // Valid unlock + enable + lock roundtrip on `bitwarden`; not-installed `onepassword` fails with 5095.
    assert!(client
        .vault_unlock(
            "g1".into(),
            "bitwarden".into(),
            "bw-master-password".into(),
            None
        )
        .await
        .unwrap());
    assert!(client
        .vault_source_set("g1".into(), "bitwarden".into(), true, None)
        .await
        .unwrap());
    let op_err = client
        .vault_source_set("g1".into(), "onepassword".into(), true, None)
        .await
        .unwrap_err();
    assert!(matches!(op_err, HermesError::Rpc { code: 5095, .. }));
    assert!(client
        .vault_lock("g1".into(), Some("bitwarden".into()), None)
        .await
        .unwrap());
    let sources = client.vault_sources("g1".into(), None).await.unwrap();
    let bw = sources.iter().find(|s| s.name == "bitwarden").unwrap();
    assert!(bw.enabled);
    assert!(!bw.unlocked);

    // Add login on profile `work` and payment on `default`; verify per-profile scoping (`Owner Decision 2`).
    let mut login_req = empty_add_request("login", "Work SSO");
    login_req.origin = "https://sso.acme.test".into();
    login_req.identifier = "ada@acme.test".into();
    login_req.identifier_type = "email".into();
    login_req.password = "vault-login-pw!".into();
    login_req.otp_secret = "JBSWY3DPEHPK3PXP".into();
    assert_eq!(validate_vault_add(login_req.clone()), None);

    let added_id = client
        .vault_add("g1".into(), login_req, Some("work".into()))
        .await
        .unwrap();
    assert!(!added_id.is_empty());

    let work_items = client
        .vault_list("g1".into(), Some("work".into()))
        .await
        .unwrap();
    assert!(work_items
        .iter()
        .any(|i| i.id == added_id && i.label == "Work SSO" && i.has_otp));
    // Must not appear on `default`.
    let default_after = client.vault_list("g1".into(), None).await.unwrap();
    assert!(!default_after.iter().any(|i| i.id == added_id));

    let mut pay_req = empty_add_request("payment", "Team Card");
    pay_req.card_number = "4242999900008888".into();
    pay_req.exp_month = "11".into();
    pay_req.exp_year = "2029".into();
    pay_req.cvc = "cvc-secret-token-7931".into();
    let pay_id = client.vault_add("g1".into(), pay_req, None).await.unwrap();
    assert!(client.vault_remove("g1".into(), pay_id, None).await.unwrap());
    assert!(client
        .vault_remove("g1".into(), added_id, Some("work".into()))
        .await
        .unwrap());

    // Confirm no secrets ever leaked into tracing logs.
    let dump = logs.contents();
    for secret in [
        wrong_pw,
        "bw-master-password",
        "vault-login-pw!",
        "JBSWY3DPEHPK3PXP",
        "4242999900008888",
        "cvc-secret-token-7931",
    ] {
        assert!(
            !dump.contains(secret),
            "secret {secret:?} leaked into tracing logs"
        );
    }
    drop(server);
}

#[tokio::test(flavor = "current_thread")]
async fn billing_states_charge_polling_idempotency_and_auto_reload() {
    let (server, client, _rec) = connected(FakeOptions::default()).await;

    // 1. Free-tier account state short-circuits cleanly.
    server.with(|s| {
        let bp = s
            .settings
            .billing_profiles
            .entry("work".into())
            .or_default();
        bp.free_tier_account = true;
        bp.logged_in = false;
        bp.free_tier_model = Some("nous/hermes-free".into());
    });
    let free = client
        .billing_state("g1".into(), Some("work".into()))
        .await
        .unwrap();
    assert!(free.free_tier_account);
    assert_eq!(free.free_tier_model.as_deref(), Some("nous/hermes-free"));

    // 2. Link payment method without `card` must still serialize cleanly.
    server.with(|s| {
        let bp = s
            .settings
            .billing_profiles
            .entry("linkprof".into())
            .or_default();
        bp.payment_method_kind = "link".into();
    });
    let link_state = client
        .billing_state("g1".into(), Some("linkprof".into()))
        .await
        .unwrap();
    assert!(link_state.card.is_none());
    let pm = link_state.payment_method.unwrap();
    assert_eq!(pm.kind, "link");
    assert_eq!(pm.email.as_deref(), Some("ada@example.org"));

    // 3. Normal charge + idempotency reuse + pending -> settled + auto-reload + keep-going.
    assert_eq!(clamp_billing_amount(1.0, 5.0, 2000.0), "5");
    assert!(validate_billing_amount("25.00".into(), 5.0, 2000.0).valid);
    assert!(validate_auto_reload_inputs("10".into(), "50".into(), 5.0, 2000.0).valid);

    let c1 = client
        .billing_charge("g1".into(), "25".into(), Some("idem_k1".into()), None)
        .await
        .unwrap();
    assert!(c1.ok);
    let cid = c1.charge_id.clone().unwrap();
    assert_eq!(c1.idempotency_key.as_deref(), Some("idem_k1"));

    // Reusing the same idempotency_key + amount returns the exact same charge_id.
    let c2 = client
        .billing_charge("g1".into(), "25".into(), Some("idem_k1".into()), None)
        .await
        .unwrap();
    assert_eq!(c2.charge_id.as_deref(), Some(cid.as_str()));

    let p1 = client
        .billing_charge_status("g1".into(), cid.clone(), None)
        .await
        .unwrap();
    assert_eq!(p1.status.as_deref(), Some("pending"));
    let p2 = client
        .billing_charge_status("g1".into(), cid, None)
        .await
        .unwrap();
    assert_eq!(p2.status.as_deref(), Some("settled"));
    assert_eq!(p2.amount_usd.as_deref(), Some("25"));

    let updated = client.billing_state("g1".into(), None).await.unwrap();
    assert_eq!(updated.balance_usd.as_deref(), Some("49.50"));

    assert!(
        client
            .billing_auto_reload("g1".into(), true, Some("15".into()), Some("60".into()), None)
            .await
            .unwrap()
            .ok
    );
    assert!(
        client
            .billing_keep_going_on_credits("g1".into(), true, None)
            .await
            .unwrap()
            .ok
    );
    let refreshed = client.billing_state("g1".into(), None).await.unwrap();
    assert!(refreshed.auto_reload.unwrap().enabled);
    assert_eq!(refreshed.keep_going_on_credits, Some(true));

    // Turning it off still sends both amounts (`methods_session.py:1911-1912`).
    let off = client
        .billing_auto_reload("g1".into(), false, Some("15".into()), Some("60".into()), None)
        .await
        .unwrap();
    assert!(off.ok, "{off:?}");
    let after_off = client.billing_state("g1".into(), None).await.unwrap();
    let reload = after_off.auto_reload.unwrap();
    assert!(!reload.enabled);
    assert_eq!(reload.threshold_usd.as_deref(), Some("15"));
    // Without them the core refuses before the gateway answers `invalid_request`.
    let missing = client
        .billing_auto_reload("g1".into(), false, None, None, None)
        .await
        .unwrap_err();
    assert!(matches!(missing, HermesError::InvalidConfig { .. }));
    assert!(!server.with(|s| s.settings.billing_profiles["default"].auto_reload_enabled));

    // A 429 mid-poll is an envelope with `retry_after`, not a settled or failed charge.
    let c3 = client
        .billing_charge("g1".into(), "10".into(), Some("idem_k3".into()), None)
        .await
        .unwrap();
    server.with(|s| {
        s.settings
            .billing_profiles
            .get_mut("default")
            .unwrap()
            .charge_status_rate_limited_once = true;
    });
    let limited = client
        .billing_charge_status("g1".into(), c3.charge_id.unwrap(), None)
        .await
        .unwrap();
    assert!(!limited.ok);
    assert_eq!(limited.error.as_deref(), Some("rate_limited"));
    assert_eq!(limited.retry_after, Some(7.0));
}

#[tokio::test(flavor = "current_thread")]
async fn billing_step_up_event_and_subscription_lifecycle() {
    let (server, client, rec) = connected(FakeOptions::default()).await;

    // Require step-up before billing.charge succeeds.
    server.with(|s| {
        let bp = s
            .settings
            .billing_profiles
            .entry("default".into())
            .or_default();
        bp.require_step_up_for_charge = true;
    });
    let refused = client
        .billing_charge("g1".into(), "10".into(), Some("idem_stepup".into()), None)
        .await
        .unwrap();
    assert!(!refused.ok);
    assert_eq!(refused.error.as_deref(), Some("insufficient_scope"));

    let step_up = client.billing_step_up("g1".into(), None).await.unwrap();
    assert!(step_up.ok);
    let heard = rec
        .wait("billing.step_up.verification", |ev| {
            ev.iter().any(
                |h| matches!(h, Heard::Gateway(g, kind) if g == "g1" && kind == "billing.step_up.verification"),
            )
        })
        .await;
    assert!(!heard.is_empty());

    // Now the same charge + idempotency key succeeds.
    let retry = client
        .billing_charge("g1".into(), "10".into(), Some("idem_stepup".into()), None)
        .await
        .unwrap();
    assert!(retry.ok);

    // Usage bars & subscription preview/change/resume/upgrade.
    let usage = client.usage_bars("g1".into(), None).await.unwrap();
    assert!(usage.available);
    assert_eq!(usage.plan_bar.as_ref().map(|b| b.kind.as_str()), Some("plan"));

    let sub = client.subscription_state("g1".into(), None).await.unwrap();
    assert!(sub.ok && sub.logged_in);
    assert_eq!(
        sub.current.as_ref().and_then(|c| c.tier_id.as_deref()),
        Some("pro")
    );

    let prev_down = client
        .subscription_preview("g1".into(), "starter".into(), None)
        .await
        .unwrap();
    assert_eq!(prev_down.effect.as_deref(), Some("scheduled"));
    assert!(
        client
            .subscription_change("g1".into(), Some("starter".into()), false, None)
            .await
            .unwrap()
            .ok
    );
    let sub_after_down = client.subscription_state("g1".into(), None).await.unwrap();
    assert_eq!(
        sub_after_down
            .current
            .as_ref()
            .and_then(|c| c.pending_downgrade_tier_name.as_deref()),
        Some("Starter")
    );

    // Resume cancels the scheduled downgrade.
    assert!(client.subscription_resume("g1".into(), None).await.unwrap().ok);
    // Cancel at period end then resume.
    assert!(
        client
            .subscription_change("g1".into(), None, true, None)
            .await
            .unwrap()
            .ok
    );
    let sub_cancel = client.subscription_state("g1".into(), None).await.unwrap();
    assert!(sub_cancel.current.unwrap().cancel_at_period_end);
    assert!(client.subscription_resume("g1".into(), None).await.unwrap().ok);

    // Upgrade to Max.
    let prev_up = client
        .subscription_preview("g1".into(), "max".into(), None)
        .await
        .unwrap();
    assert_eq!(prev_up.effect.as_deref(), Some("charge_now"));
    assert_eq!(prev_up.amount_due_now_cents, Some(7500));
    let upgraded = client
        .subscription_upgrade("g1".into(), "max".into(), Some("up_1".into()), None)
        .await
        .unwrap();
    assert!(upgraded.ok);
    assert_eq!(upgraded.status.as_deref(), Some("upgraded"));

    // Bank approval still answers `ok: true`; only `status` says the plan hasn't changed.
    // Unsafe external URL injection in fake portal_url or recovery_url is stripped (`Owner Decision 4`).
    server.with(|s| {
        let bp = s
            .settings
            .billing_profiles
            .entry("default".into())
            .or_default();
        bp.upgrade_requires_recovery = true;
    });
    let rec_outcome = client
        .subscription_upgrade("g1".into(), "max".into(), Some("up_2".into()), None)
        .await
        .unwrap();
    assert!(rec_outcome.ok);
    assert_eq!(rec_outcome.status.as_deref(), Some("requires_action"));
    assert_eq!(rec_outcome.idempotency_key.as_deref(), Some("up_2"));
    assert!(rec_outcome
        .recovery_url
        .as_deref()
        .is_some_and(|u| u.starts_with("https://")));
}

#[tokio::test(flavor = "current_thread")]
async fn old_gateway_32601_maps_to_unavailable_for_vault_and_billing() {
    let (_server, client, _rec) = connected(FakeOptions {
        no_settings_routes: true,
        ..Default::default()
    })
    .await;

    let vault_err = client.vault_list("g1".into(), None).await.unwrap_err();
    assert!(matches!(
        vault_err,
        HermesError::Unavailable { ref message } if message.contains("too old")
    ));

    let billing_err = client.billing_state("g1".into(), None).await.unwrap_err();
    assert!(matches!(
        billing_err,
        HermesError::Unavailable { ref message } if message.contains("too old")
    ));

    let sub_err = client.subscription_state("g1".into(), None).await.unwrap_err();
    assert!(matches!(
        sub_err,
        HermesError::Unavailable { ref message } if message.contains("too old")
    ));
}
