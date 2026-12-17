//! Fenced session edits over REST (`PATCH` / `DELETE /api/sessions/{id}`), a port of Hermes
//! Desktop's `createSessionMutationClient` (`apps/shared/src/session-http-mutations.ts`) and
//! `mutateSessionHttp` (`apps/desktop/src/api/sessions.ts`).
//!
//! Every write presents a precondition read from `GET /api/sessions/{id}/mutation-snapshot`
//! (`runtime_revision`, `runtime_generation`) plus a fresh `request_id`. The owner commits it once
//! (`hermes_cli/web_server_sessions.py` `_mutate_session_request`): a retry with the same identity
//! replays the receipt, so an ambiguous failure (transport, timeout) keeps the identity for the
//! exact retry. A definitive refusal drops it; only a later explicit edit reads a new precondition.
//! An acknowledged write retires the session's other retained identities.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::connection::HttpTarget;
use crate::error::{HermesError, Result};

/// Refusals that settle a write (`session-http-mutations.ts`): nothing was committed, or the
/// owner answered for good. Anything else (a lost reply) may have committed.
const DEFINITIVE: &[&str] = &[
    "revision_conflict", "stale_generation", "permission_denied", "profile_mismatch", "invalid_params", "admission_conflict",
    "session_busy", "retained_receipts", "runtime_coordination_required", "unknown_execution", "not_found",
    "mutation_identity_required",
];

#[derive(Debug, Clone, PartialEq)]
struct Identity {
    request_id: String,
    expected_revision: i64,
    expected_generation: Option<i64>,
}

#[derive(Default)]
pub(crate) struct RestEdits {
    /// `[[gateway, profile], session, method, payload]` → the identity of an unacknowledged write.
    pending: Mutex<HashMap<String, Identity>>,
}

fn session_path(session_id: &str) -> Result<String> {
    Ok(format!("/api/sessions/{}", crate::http::path_segment(session_id)?))
}

fn query(pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return String::new();
    }
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        q.append_pair(k, v);
    }
    format!("?{}", q.finish())
}

/// The owner's refusal reason in an HTTP error, if it is one (`detail` carries it).
fn refusal_reason(error: &HermesError) -> Option<&str> {
    match error {
        HermesError::Rpc { message, .. } | HermesError::Refused { reason: message, .. } => {
            DEFINITIVE.iter().find(|r| message.contains(*r)).copied()
        }
        _ => None,
    }
}

/// Words for a refusal, so the UI can say what happened.
fn refusal_message(reason: &str) -> String {
    match reason {
        "revision_conflict" | "stale_generation" => {
            "The session changed on the gateway (another window or viewer edited it). Refresh and try again.".into()
        }
        "session_busy" => "The session is running a turn. Try again when it finishes.".into(),
        "not_found" => "The session no longer exists on the gateway.".into(),
        "permission_denied" | "profile_mismatch" => "This gateway credential may not edit that session.".into(),
        other => format!("The gateway refused the edit ({other})."),
    }
}

impl RestEdits {
    /// Run one fenced edit. `method` is `PATCH` (with `payload` as the body fields) or `DELETE`.
    pub async fn run(
        &self,
        target: &HttpTarget,
        gateway_id: &str,
        session_id: &str,
        profile: Option<&str>,
        method: &str,
        payload: Value,
    ) -> Result<Value> {
        let profile = profile.map(str::trim).filter(|p| !p.is_empty());
        let owner = json!([gateway_id, profile]);
        let key = json!([owner, session_id, method, payload]).to_string();
        let path = session_path(session_id)?;
        let profile_query: Vec<(&str, String)> = profile.map(|p| vec![("profile", p.to_owned())]).unwrap_or_default();

        let retained = self.pending.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
        let identity = match retained {
            Some(identity) => identity,
            None => {
                let snapshot_path = format!("{path}/mutation-snapshot{}", query(&profile_query));
                let snapshot = crate::http::request_json(target, "GET", &snapshot_path, profile, None).await?;
                let identity = identity_from(&snapshot)?;
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), identity.clone());
                identity
            }
        };

        let sent = match method {
            "DELETE" => {
                let mut pairs = profile_query.clone();
                pairs.push(("request_id", identity.request_id.clone()));
                pairs.push(("expected_revision", identity.expected_revision.to_string()));
                if let Some(g) = identity.expected_generation {
                    pairs.push(("expected_generation", g.to_string()));
                }
                crate::http::request_json(target, "DELETE", &format!("{path}{}", query(&pairs)), profile, None).await
            }
            _ => {
                let mut body = payload.as_object().cloned().unwrap_or_default();
                body.insert("request_id".into(), json!(identity.request_id));
                body.insert("expected_revision".into(), json!(identity.expected_revision));
                if let Some(g) = identity.expected_generation {
                    body.insert("expected_generation".into(), json!(g));
                }
                if let Some(p) = profile {
                    body.insert("profile".into(), json!(p));
                }
                crate::http::request_json(target, method, &path, profile, Some(Value::Object(body))).await
            }
        };
        match sent {
            Ok(value) => {
                let owner_key = json!([owner, session_id]);
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).retain(|k, _| {
                    serde_json::from_str::<Value>(k).ok().and_then(|k| k.as_array().map(|a| json!(a[..2.min(a.len())]))) != Some(owner_key.clone())
                });
                Ok(value)
            }
            Err(error) => match refusal_reason(&error) {
                Some(reason) => {
                    self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                    Err(HermesError::Refused { reason: reason.to_owned(), message: refusal_message(reason) })
                }
                // Outcome unknown: keep the identity, so a retry is the same request.
                None => Err(error),
            },
        }
    }

    #[cfg(test)]
    fn retained(&self) -> usize {
        self.pending.lock().unwrap().len()
    }
}

/// The precondition of a `mutation-snapshot` answer (`{session_id, exists, runtime_revision,
/// runtime_generation}`); an edit needs an existing session.
fn identity_from(snapshot: &Value) -> Result<Identity> {
    let unavailable = || HermesError::Unavailable { message: "Session mutation snapshot unavailable; refresh before trying again".into() };
    let exists = snapshot.get("exists").and_then(Value::as_bool).ok_or_else(unavailable)?;
    let revision = snapshot.get("runtime_revision").and_then(Value::as_i64).filter(|r| *r >= 0).ok_or_else(unavailable)?;
    if !exists {
        return Err(HermesError::Refused { reason: "not_found".into(), message: refusal_message("not_found") });
    }
    let generation = snapshot.get("runtime_generation").and_then(Value::as_i64).filter(|g| *g >= 0).ok_or_else(unavailable)?;
    Ok(Identity { request_id: uuid::Uuid::new_v4().to_string(), expected_revision: revision, expected_generation: Some(generation) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_become_identities_and_absent_sessions_are_refused() {
        let id = identity_from(&json!({"session_id": "s", "exists": true, "runtime_revision": 4, "runtime_generation": 2})).unwrap();
        assert_eq!((id.expected_revision, id.expected_generation), (4, Some(2)));
        assert_eq!(id.request_id.len(), 36);
        let gone = identity_from(&json!({"session_id": "s", "exists": false, "runtime_revision": 0, "runtime_generation": null}));
        assert!(matches!(gone, Err(HermesError::Refused { reason, .. }) if reason == "not_found"));
        assert!(identity_from(&json!({"exists": true, "runtime_revision": -1, "runtime_generation": 0})).is_err());
        assert!(identity_from(&json!({"exists": true, "runtime_revision": 1})).is_err(), "an existing row names its generation");
    }

    #[test]
    fn only_owner_refusals_are_definitive() {
        assert_eq!(refusal_reason(&HermesError::Rpc { code: 409, message: "revision_conflict".into() }), Some("revision_conflict"));
        assert_eq!(refusal_reason(&HermesError::Rpc { code: 404, message: "not_found".into() }), Some("not_found"));
        assert_eq!(refusal_reason(&HermesError::Connection { message: "reset".into() }), None);
        assert_eq!(refusal_reason(&HermesError::Rpc { code: 503, message: "storage_unavailable".into() }), None);
        assert_eq!(RestEdits::default().retained(), 0);
    }
}
