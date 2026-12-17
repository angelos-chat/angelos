//! Invite redemption orchestration (N5, Appendix A).
//!
//! Durability & safety invariants:
//! - Before sending the redemption payload over HyperDHT, persists BOTH:
//!   1. the 32-byte device seed in the P2P key store (`p2p-key/<id>`), AND
//!   2. a recoverable pending `GatewayConfig` (`p2p_pending = true`, `p2p_invite_id = Some(id)`).
//! - Retrying the same invite code reuses any existing pending gateway record + seed instead of
//!   minting a new device identity.
//! - Runs the wire exchange + final persistence inside a detached `tokio::spawn` task so caller /
//!   UI cancellation (e.g. Android Activity recreation) cannot strand an already-sent redemption.
//! - On `{"ok":true,"label":...}`, transitions the pending gateway to paired (`p2p_pending = false`);
//!   if updating local metadata fails after `ok`, keeps the pending record + seed recoverable.
//! - On pre-send failure or definite server reject (`invalid|expired|used|busy|bad_request`) for a
//!   fresh attempt, removes both the provisional gateway record and the device seed.
//! - On ambiguous outcome (post-send timeout, EOF, reset, garbled reply), keeps the pending record
//!   and seed so connecting to the main server confirms admission with that exact identity.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

use super::crypto::{ed25519_public_key, generate_seed, hex_encode, short_key_fingerprint};
use super::invite::{parse_invite_internal, sanitise_device_label, ParsedInvite};
use super::pairing_input::{parse_pairing_input_internal, P2pPairingInputError};
use super::transport::P2pHub;
use crate::error::{HermesError, Result};
use crate::manager::{MultiGatewayManager, PauseToken};
use crate::models::{GatewayConfig, CREDENTIAL_SESSION_TOKEN, MODE_P2P};

const MAX_REPLY_BYTES: usize = 4096;
const DEFAULT_REDEEM_TIMEOUT_MS: u64 = 45_000;

/// Staged progress reported during `redeem_p2p_invite` (N8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum P2pRedeemStage {
    CreatingIdentity,
    Connecting,
    Redeeming,
    Saving,
}

/// Progress listener for invite redemption (called from background tasks).
#[uniffi::export(callback_interface)]
pub trait P2pRedeemListener: Send + Sync {
    fn on_stage(&self, stage: P2pRedeemStage);
}

/// Outcome of `redeem_p2p_invite`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum P2pRedeemOutcome {
    /// Server confirmed pairing (`{"ok":true,"label":...}`); gateway saved with `p2p_pending = false`.
    Paired { gateway: GatewayConfig },
    /// Redemption request was sent, then the reply was lost/timed out (or post-ok save failed).
    /// Device key and gateway are persisted with `p2p_pending = true`; connect to the main server
    /// with this identity to confirm.
    Pending { gateway: GatewayConfig, message: String },
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn gateway_removed_err(target: &str, completed_on_server: bool) -> HermesError {
    let quoted = shell_single_quote(target);
    let message = if completed_on_server {
        format!(
            "This gateway was removed while pairing completed on the server. Unpair it on the server (`hermes-p2p [--instance NAME] unpair {quoted}`) to revoke its access."
        )
    } else {
        format!(
            "This gateway was removed while pairing was in progress. If the server admitted this device, unpair it on the server (`hermes-p2p [--instance NAME] unpair {quoted}`) to revoke its access."
        )
    };
    HermesError::Refused {
        reason: "gateway_removed".into(),
        message,
    }
}

/// Redeem a P2P invite code per Appendix A and N5 inside a detached `tokio::spawn` task so
/// dropping/cancelling the caller's future after sending cannot strand the device key or pairing.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn redeem_invite(
    hub: &Arc<P2pHub>,
    manager: &Arc<MultiGatewayManager>,
    invite_code: &str,
    gateway_name: Option<String>,
    operator_name: String,
    make_active: bool,
    timeout_ms: u64,
    listener: Option<Arc<dyn P2pRedeemListener>>,
) -> Result<P2pRedeemOutcome> {
    let parsed = match parse_pairing_input_internal(invite_code) {
        Ok((parsed, _canonical_code, _from_link)) => parsed,
        Err(P2pPairingInputError::NotHermes { message }) => {
            // Transition compatibility: apps still preview raw invites via `parse_p2p_invite`,
            // which strips ASCII whitespace anywhere (including inside the `hermes-p2p-v1:`
            // prefix). Fall back to `parse_invite_internal` so every previewed code redeems
            // identically while still returning a fixed non-echoing error on rejection.
            parse_invite_internal(invite_code).map_err(|_| HermesError::InvalidConfig { message })?
        }
        Err(e) => {
            return Err(HermesError::InvalidConfig {
                message: e.message().to_owned(),
            });
        }
    };
    let op_name = operator_name.trim().to_owned();
    if op_name.is_empty() {
        return Err(HermesError::InvalidConfig {
            message: "Operator name must not be empty.".into(),
        });
    }
    if !hub.has_transport() {
        return Err(HermesError::Unavailable {
            message: "P2P transport is not available in this build.".into(),
        });
    }
    // Verify P2P key store is available before generating anything.
    manager.require_p2p_key_store()?;
    let initial_pending_pause = match manager.find_pending_p2p_for_invite(&parsed.server_key, &parsed.invite_id) {
        Some(g) => Some((g.id.clone(), manager.pause_token(&g.id)?)),
        None => None,
    };

    // Deduplicate concurrent redemptions of the same invite so two simultaneous callers never
    // mint two identities: the second caller awaits the first detached task's outcome (Item 10),
    // unless that task was already invalidated by a Pause (e.g. Pause -> Resume -> immediate retry).
    let dedupe_key = format!("{}:{}", parsed.server_key, parsed.invite_id);
    let mut rx = {
        let mut inflight = hub
            .in_flight_redeems
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let joinable = inflight.get(&dedupe_key).and_then(|existing| {
            let doomed = existing
                .pause_token
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|(gid, tok)| manager.check_pause_generation(gid, tok).is_err());
            (!doomed).then(|| existing.rx.clone())
        });
        if let Some(existing_rx) = joinable {
            existing_rx
        } else {
            let (tx, rx) = tokio::sync::watch::channel(None);
            let tracked_pause = Arc::new(Mutex::new(initial_pending_pause.clone()));
            inflight.insert(
                dedupe_key.clone(),
                super::transport::InFlightRedeem {
                    rx: rx.clone(),
                    pause_token: tracked_pause.clone(),
                },
            );
            let hub_task = hub.clone();
            let manager_task = manager.clone();
            let key_task = dedupe_key.clone();
            let guard_pause = tracked_pause.clone();
            tokio::spawn(async move {
                struct InFlightGuard {
                    hub: Arc<P2pHub>,
                    key: String,
                    pause_token: Arc<Mutex<Option<(String, PauseToken)>>>,
                }
                impl Drop for InFlightGuard {
                    fn drop(&mut self) {
                        let mut map = self
                            .hub
                            .in_flight_redeems
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if map
                            .get(&self.key)
                            .is_some_and(|e| Arc::ptr_eq(&e.pause_token, &self.pause_token))
                        {
                            map.remove(&self.key);
                        }
                    }
                }
                let guard = InFlightGuard {
                    hub: hub_task.clone(),
                    key: key_task,
                    pause_token: guard_pause,
                };
                let outcome = run_redeem_detached(
                    hub_task,
                    manager_task,
                    parsed,
                    gateway_name,
                    op_name,
                    make_active,
                    timeout_ms,
                    listener,
                    initial_pending_pause,
                    tracked_pause,
                )
                .await;
                // Remove the dedupe entry before waking callers so an immediate retry after a
                // definite refusal starts a fresh attempt instead of reading the finished outcome.
                drop(guard);
                let _ = tx.send(Some(outcome));
            });
            rx
        }
    };

    let result = rx
        .wait_for(|v| v.is_some())
        .await
        .map_err(|_| HermesError::Connection {
            message: "Invite redemption task terminated unexpectedly.".into(),
        })?
        .as_ref()
        .cloned()
        .expect("watch signaled Some");
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_redeem_detached(
    hub: Arc<P2pHub>,
    manager: Arc<MultiGatewayManager>,
    parsed: ParsedInvite,
    gateway_name: Option<String>,
    op_name: String,
    make_active: bool,
    timeout_ms: u64,
    listener: Option<Arc<dyn P2pRedeemListener>>,
    initial_pending_pause: Option<(String, PauseToken)>,
    tracked_pause: Arc<Mutex<Option<(String, PauseToken)>>>,
) -> Result<P2pRedeemOutcome> {
    let emit = |stage: P2pRedeemStage| {
        if let Some(ref l) = listener {
            l.on_stage(stage);
        }
    };

    let clean_override = gateway_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    emit(P2pRedeemStage::CreatingIdentity);

    // Reuse any existing recoverable pending gateway + device seed for this exact invite so a
    // retry after an ambiguous drop or UI cancellation NEVER mints a second device identity.
    // If a pending record exists but its seed cannot be read or is missing, return a typed error
    // and keep the record intact — NEVER silently mint a replacement key (Item 5 / N5).
    let (gateway_id, device_key_id, seed, device_pub_hex, reused_pending, pending_config, mut pause_gen) =
        match manager.find_pending_p2p_for_invite(&parsed.server_key, &parsed.invite_id) {
            Some(existing_gw) => {
                let gen = match initial_pending_pause {
                    Some((ref id, ref tok)) if id == &existing_gw.id => {
                        manager.check_pause_generation(&existing_gw.id, tok)?;
                        tok.clone()
                    }
                    _ => {
                        let tok = manager.pause_token(&existing_gw.id)?;
                        *tracked_pause.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some((existing_gw.id.clone(), tok.clone()));
                        tok
                    }
                };
                let key_id = existing_gw.p2p_device_key_id.clone().ok_or_else(|| {
                    HermesError::Storage {
                        message: "The pending P2P gateway for this invite is missing its device key reference. Remove the pending gateway before pairing again.".into(),
                    }
                })?;
                let seed = match manager.read_p2p_device_seed(&key_id) {
                    Ok(Some(seed)) => seed,
                    Ok(None) => {
                        return Err(HermesError::Storage {
                            message: "The device key for this pending P2P pairing is missing from the key store. Remove the pending gateway before pairing again.".into(),
                        });
                    }
                    Err(e) => {
                        return Err(HermesError::Storage {
                            message: format!(
                                "Could not read the device key for this pending P2P pairing ({e}). Unlock your key store and retry, or remove the pending gateway to start over."
                            ),
                        });
                    }
                };
                let pubkey = ed25519_public_key(&seed)?;
                let pub_hex = hex_encode(&pubkey);
                let gw_id = existing_gw.id.clone();
                (gw_id, key_id, seed, pub_hex, true, existing_gw, Some(gen))
            }
            None => {
                let seed = generate_seed()?;
                let pubkey = ed25519_public_key(&seed)?;
                let device_pub_hex = hex_encode(&pubkey);
                let gateway_id = uuid::Uuid::new_v4().to_string();
                let device_key_id = gateway_id.clone();

                // Persist the device seed BEFORE dialing or sending (N5).
                manager.write_p2p_device_seed(&device_key_id, &seed)?;

                let initial_name = clean_override
                    .clone()
                    .or_else(|| parsed.name_hint.clone())
                    .unwrap_or_else(|| format!("P2P {}", short_key_fingerprint(&parsed.server_key)));
                // Persist provisional pending record with `is_active: false` so a definite
                // rejection never clobbers the previously focused gateway (Item 13).
                let pending_cfg = GatewayConfig {
                    id: gateway_id.clone(),
                    name: initial_name,
                    endpoint: format!("p2p://{}", short_key_fingerprint(&parsed.server_key)),
                    auth_token: None,
                    operator_name: op_name.clone(),
                    is_active: false,
                    mode: MODE_P2P.into(),
                    ssh_host: None,
                    ssh_user: None,
                    ssh_port: None,
                    ssh_key_path: None,
                    ssh_key_id: None,
                    ssh_remote_port: None,
                    credential_kind: CREDENTIAL_SESSION_TOKEN.into(),
                    runs_on_this_mac: false,
                    has_auth_token: false,
                    token_unreadable_reason: None,
                    pinned_ca_pem: None,
                    p2p_server_key: Some(parsed.server_key.clone()),
                    p2p_bootstrap: parsed.bootstrap.clone(),
                    p2p_device_key_id: Some(device_key_id.clone()),
                    p2p_device_public_key: Some(device_pub_hex.clone()),
                    p2p_label: None,
                    p2p_pending: true,
                    p2p_invite_id: Some(parsed.invite_id.clone()),
                    paused: false,
                    auth_username: None,
                };
                (
                    gateway_id,
                    device_key_id,
                    seed,
                    device_pub_hex,
                    false,
                    pending_cfg,
                    None,
                )
            }
        };

    let seed_hex = Zeroizing::new(hex_encode(&seed[..]));
    let total_timeout = Duration::from_millis(if timeout_ms == 0 {
        DEFAULT_REDEEM_TIMEOUT_MS
    } else {
        timeout_ms.clamp(1_000, 120_000)
    });
    let started = tokio::time::Instant::now();
    let invite_gw_tag = format!("invite:{}", parsed.invite_id);
    let invite_gw_epoch = pause_gen
        .as_ref()
        .map(|gen| -> Result<u64> {
            let epoch = hub.gateway_epoch(&invite_gw_tag);
            manager.check_pause_generation(&gateway_id, gen)?;
            Ok(epoch)
        })
        .transpose()?;

    emit(P2pRedeemStage::Connecting);
    let open_fut = hub.open_stream_with_kind_at_epoch(
        &invite_gw_tag,
        &parsed.listener_key,
        &seed_hex,
        parsed.bootstrap.as_deref(),
        total_timeout,
        true,
        true,
        super::transport::P2pStreamKind::Invite,
        invite_gw_epoch,
    );
    let open_res = if let Some(ref gen) = pause_gen {
        tokio::select! {
            biased;
            _ = manager.wait_for_pause(&gateway_id, gen) => return Err(crate::error::gateway_paused_error()),
            res = open_fut => res,
        }
    } else {
        open_fut.await
    };
    if let Some(ref gen) = pause_gen {
        if manager.check_pause_generation(&gateway_id, gen).is_err() {
            return Err(crate::error::gateway_paused_error());
        }
    }
    let mut stream = match open_res {
        Ok(s) => s,
        Err(e) => {
            if !reused_pending {
                // Nothing sent yet for this fresh attempt: safe to delete the provisional seed.
                manager.delete_p2p_device_seed(&device_key_id);
                return Err(e.into_hermes_error());
            }
            // Existing pending attempt could not reach the invite listener again (e.g. server
            // already admitted this key on the earlier attempt and closed the listener).
            let Some(gw) = manager.get_gateway(gateway_id.clone()) else {
                return Err(gateway_removed_err(&device_pub_hex, false));
            };
            return Ok(P2pRedeemOutcome::Pending {
                gateway: gw,
                message: "Could not reach the invite listener again. Keeping your pending device key so connecting to the server can verify pairing.".into(),
            });
        }
    };

    let auth_b64u = parsed.auth_b64u();
    let req_line = Zeroizing::new(format!(
        "{}\n",
        json!({
            "v": 1,
            "s": parsed.server_key,
            "auth": &*auth_b64u,
        })
    ));
    if req_line.len() > 1024 {
        if !reused_pending {
            manager.delete_p2p_device_seed(&device_key_id);
        }
        return Err(HermesError::Protocol {
            message: "Redemption payload exceeded 1024-byte wire cap.".into(),
        });
    }

    // Persist the recoverable pending gateway record BEFORE sending a single redemption byte so
    // cancellation, crash, or post-ok storage failure can NEVER strand the device seed.
    if !reused_pending {
        if let Err(e) = manager.add_gateway(pending_config.clone()) {
            manager.delete_p2p_device_seed(&device_key_id);
            return Err(e);
        }
        let tok = match manager.pause_token(&gateway_id) {
            Ok(gen) => gen,
            Err(_) => {
                drop(stream);
                return Err(crate::error::gateway_paused_error());
            }
        };
        *tracked_pause.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((gateway_id.clone(), tok.clone()));
        pause_gen = Some(tok);
    }
    let pause_gen = pause_gen.expect("pending gateway pause generation captured");

    let finish_pending =
        |message: String, server_label: Option<&str>| -> Result<P2pRedeemOutcome> {
            let Some(mut gw) = manager.get_gateway(gateway_id.clone()) else {
                let target = server_label.unwrap_or(&device_pub_hex);
                return Err(gateway_removed_err(target, false));
            };
            if make_active && !gw.paused && manager.set_active_gateway(gateway_id.clone()).is_ok() {
                if let Some(updated) = manager.get_gateway(gateway_id.clone()) {
                    gw = updated;
                }
            }
            Ok(P2pRedeemOutcome::Pending { gateway: gw, message })
        };

    // Single overall deadline spanning send, flush, half-close, and reply reading (Item 6 / I2).
    let deadline = started + total_timeout;

    emit(P2pRedeemStage::Redeeming);
    let payload = req_line.as_bytes();
    let mut accepted_bytes = 0usize;
    let Ok(write_res) = manager
        .run_until_paused(&gateway_id, &pause_gen, async {
            Ok(tokio::time::timeout_at(deadline, async {
                while accepted_bytes < payload.len() {
                    let n = stream.write(&payload[accepted_bytes..]).await?;
                    if n == 0 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::WriteZero,
                            "failed to write invite redemption request",
                        ));
                    }
                    accepted_bytes += n;
                }
                Ok::<(), std::io::Error>(())
            })
            .await)
        })
        .await
    else {
        drop(stream);
        return Err(crate::error::gateway_paused_error());
    };

    match write_res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            if accepted_bytes == 0 {
                // Zero bytes entered the outbound queue: nothing left the app.
                if !reused_pending {
                    let _ = manager.remove_gateway(gateway_id.clone());
                }
                return Err(HermesError::Connection {
                    message: format!("Could not send invite redemption request: {e}"),
                });
            }
            // At least one byte was accepted into the outbound queue (I2): ambiguous!
            emit(P2pRedeemStage::Saving);
            return finish_pending(
                "Pairing request transmission was interrupted after bytes were accepted. Saved as pending — connecting with this device key to verify.".into(),
                None,
            );
        }
        Err(_elapsed) => {
            if accepted_bytes == 0 {
                // Timed out before a single byte entered the outbound queue.
                if !reused_pending {
                    let _ = manager.remove_gateway(gateway_id.clone());
                }
                return Err(HermesError::Timeout {
                    method: "Timed out sending invite redemption request.".into(),
                });
            }
            emit(P2pRedeemStage::Saving);
            return finish_pending(
                "Pairing request timed out after bytes were accepted. Saved as pending — connecting with this device key to verify.".into(),
                None,
            );
        }
    }

    // From this point on, the request frame entered the outbound queue and may have reached the
    // server. Bound flush, half-close (`EOF`), and reply reading under the single deadline while
    // continuing to observe pause; any pause, timeout, or I/O error keeps the pending identity.
    let Ok(exchange_result) = manager
        .run_until_paused(&gateway_id, &pause_gen, async {
            Ok(tokio::time::timeout_at(deadline, async {
                stream.flush().await?;
                stream.shutdown().await?;
                read_reply_line(&mut stream).await
            })
            .await)
        })
        .await
    else {
        drop(stream);
        return Err(crate::error::gateway_paused_error());
    };

    match exchange_result {
        Ok(Ok(line)) => {
            if let Ok(val) = serde_json::from_str::<Value>(&line) {
                if val.get("ok").and_then(Value::as_bool) == Some(true) {
                    let label = val
                        .get("label")
                        .and_then(Value::as_str)
                        .and_then(sanitise_device_label);
                    emit(P2pRedeemStage::Saving);
                    // Only adopt server label as display name if neither explicit name nor name_hint was set.
                    let updated_name = if clean_override.is_none() && parsed.name_hint.is_none() {
                        label.clone()
                    } else {
                        None
                    };
                    match manager.mark_p2p_paired(
                        &gateway_id,
                        label.clone(),
                        make_active,
                        updated_name,
                        Some(&pause_gen),
                    ) {
                        Ok(paired_gw) => {
                            return Ok(P2pRedeemOutcome::Paired { gateway: paired_gw });
                        }
                        Err(e @ HermesError::Unavailable { .. }) => {
                            drop(stream);
                            return Err(e);
                        }
                        Err(HermesError::GatewayNotFound { .. }) => {
                            // Gateway (and its seed) was removed while pairing completed on the
                            // server: return a definite error instead of a misleading Pending (Item 5/11).
                            let target = label.as_deref().unwrap_or(&device_pub_hex);
                            return Err(gateway_removed_err(target, true));
                        }
                        Err(e) => {
                            // Storage write error after `ok`: do NOT delete the seed or pending
                            // record — the recoverable pending record is still on disk.
                            let Some(mut fallback) = manager.get_gateway(gateway_id.clone()) else {
                                let target = label.as_deref().unwrap_or(&device_pub_hex);
                                return Err(gateway_removed_err(target, true));
                            };
                            fallback.p2p_label = label;
                            return Ok(P2pRedeemOutcome::Pending {
                                gateway: fallback,
                                message: format!(
                                    "The server confirmed pairing, but updating local gateway state failed ({e}). Keeping your pending device key so connecting to the server can complete pairing."
                                ),
                            });
                        }
                    }
                }
                if val.get("ok").and_then(Value::as_bool) == Some(false) {
                    if let Some(err_code) = val.get("error").and_then(Value::as_str) {
                        if matches!(
                            err_code,
                            "invalid" | "expired" | "used" | "busy" | "bad_request"
                        ) {
                            if reused_pending && err_code == "used" {
                                return finish_pending(
                                    "This invite was already used — keeping your pending device key and checking the server with the same identity.".into(),
                                    None,
                                );
                            }
                            if reused_pending && err_code == "busy" {
                                return finish_pending(
                                    "The server is temporarily busy handling invite requests — keeping your pending device key so you can retry or connect to verify pairing.".into(),
                                    None,
                                );
                            }
                            // Documented definite rejection where the hermes server provably did
                            // not commit this attempt (`server.mjs` + `invite.mjs:commitRedemption`):
                            // delete provisional gateway record and seed on fresh attempts.
                            if !reused_pending {
                                let _ = manager.remove_gateway(gateway_id.clone());
                            }
                            let (reason, message) = match err_code {
                                "invalid" => (
                                    "invite_invalid",
                                    "Invite code was rejected as invalid. Generate a new invite on the server.",
                                ),
                                "expired" => (
                                    "invite_expired",
                                    "Invite code has expired. Generate a new invite on the server.",
                                ),
                                "used" => (
                                    "invite_used",
                                    "Invite code has already been used. Generate a new invite on the server. If you didn't use it, run hermes-p2p list on the server and unpair devices you don't recognise.",
                                ),
                                "busy" => (
                                    "invite_busy",
                                    "The server is temporarily busy handling invite requests. Try again in a moment.",
                                ),
                                "bad_request" => (
                                    "invite_bad_request",
                                    "The server rejected the invite request format.",
                                ),
                                _ => unreachable!(),
                            };
                            return Err(HermesError::Refused {
                                reason: reason.into(),
                                message: message.into(),
                            });
                        }
                    }
                    // Missing, non-string, or undocumented `error` in `{"ok":false,...}` is treated
                    // as a malformed/ambiguous reply so we preserve the pending identity (Item 3).
                }
            }
            // Unparseable or malformed reply after send -> ambiguous! Keep persisted pending gateway.
            emit(P2pRedeemStage::Saving);
            finish_pending(
                "Pairing request was sent, but the server's confirmation could not be read. Saved as pending — connecting with this device key to verify.".into(),
                None,
            )
        }
        Ok(Err(_io_err)) => {
            emit(P2pRedeemStage::Saving);
            finish_pending(
                "Pairing request was sent, but the connection closed before confirmation arrived. Saved as pending — connecting with this device key to verify.".into(),
                None,
            )
        }
        Err(_elapsed) => {
            emit(P2pRedeemStage::Saving);
            finish_pending(
                "Pairing request was sent, but confirmation timed out. Saved as pending — connecting with this device key to verify.".into(),
                None,
            )
        }
    }
}

async fn read_reply_line<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<String> {
    let mut buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = reader.read(&mut byte).await?;
        if n == 0 {
            if buf.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "empty redemption reply",
                ));
            }
            break;
        }
        if byte[0] == b'\n' {
            break;
        }
        if buf.len() >= MAX_REPLY_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "redemption reply exceeded 4 KiB cap",
            ));
        }
        buf.push(byte[0]);
    }
    let s = String::from_utf8(buf)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "non-UTF-8 reply"))?;
    Ok(s.trim_end_matches('\r').to_owned())
}
