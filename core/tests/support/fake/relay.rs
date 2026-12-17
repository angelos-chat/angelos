//! The bot relay's owner side (`gateway/session_bot.py` `relay_operation` and the canonical
//! `bot_relay.deliver`, `tools/bot_relay.py`, upstream `bba2061988e`): the outbox, the pushed
//! roster and the replies of the socket's own home; a drain claims fresh envelopes and replays every
//! claimed one without a reply; the first reply wins; deliver admits one turn per id and answers a
//! repeated id from its receipt. `roster.sync`, `outbox.drain` and `reply` refuse a `profile` key,
//! as the canonical owner does.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{contract, refusal, FakeState, Reply};

#[derive(Debug, Clone)]
pub struct FakeRelay {
    /// Fresh envelopes, oldest first.
    pub outbox: Vec<Value>,
    /// Claimed envelopes (each drain offers again every one without a reply).
    pub claimed: Vec<Value>,
    /// id → the first reply posted.
    pub replies: HashMap<String, Value>,
    pub reply_calls: u32,
    /// The last roster pushed, and how many pushes.
    pub roster: Option<Value>,
    pub roster_syncs: u32,
    /// Delivery receipts by id, and how many turns were admitted.
    pub receipts: HashMap<String, Value>,
    pub admissions: u32,
    /// Every deliver's params.
    pub delivered: Vec<Value>,
    /// What a new delivery becomes: `settled` (with `reply_text`), `queued`, or a refusal reason.
    pub outcome: String,
    pub reply_text: String,
    /// The next deliver commits its receipt, then the socket drops before the answer.
    pub drop_after_deliver: bool,
}

impl Default for FakeRelay {
    fn default() -> Self {
        Self {
            outbox: Vec::new(),
            claimed: Vec::new(),
            replies: HashMap::new(),
            reply_calls: 0,
            roster: None,
            roster_syncs: 0,
            receipts: HashMap::new(),
            admissions: 0,
            delivered: Vec::new(),
            outcome: "settled".into(),
            reply_text: "pong".into(),
            drop_after_deliver: false,
        }
    }
}

impl FakeState {
    fn relay_checked(&mut self, method: &str, result: Value) -> Reply {
        let problems = contract().validate_result(method, &result);
        self.violations.extend(problems.into_iter().map(|p| format!("fake answer: {p}")));
        Ok(result)
    }

    /// An envelope from `from_profile` on this gateway to `target_profile` on the client's gateway
    /// `target_connection` (`enqueue_envelope`).
    pub fn relay_enqueue(&mut self, id: &str, from_profile: &str, target_connection: &str, target_profile: &str, message: &str) {
        self.relay.outbox.push(json!({
            "id": id, "created_at": 1_700_000_000.0 + self.relay.outbox.len() as f64, "from_profile": from_profile,
            "from_handle": if from_profile == "default" { "hermes" } else { from_profile }, "target_connection": target_connection,
            "target_profile": target_profile, "target_handle": target_profile, "message": message, "canonical_delivery_v1": true,
        }));
    }

    pub(super) fn handle_relay(&mut self, method: &str, p: &Value) -> Option<Option<Reply>> {
        if !method.starts_with("bot_relay.") {
            return None;
        }
        let keys: Vec<&str> = p.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
        let closed: &[&str] = match method {
            "bot_relay.roster.sync" => &["agents"],
            "bot_relay.outbox.drain" => &[],
            "bot_relay.reply" => &["id", "reply", "error", "reason"],
            _ => &["profile", "message", "id", "session_id", "author", "notification_category"],
        };
        if keys.iter().any(|k| !closed.contains(k)) {
            return Some(Some(Err(refusal("invalid_params"))));
        }
        let result = match method {
            "bot_relay.roster.sync" => {
                let agents = p["agents"].clone();
                let count = agents.as_array().map_or(0, Vec::len);
                self.relay.roster = Some(agents);
                self.relay.roster_syncs += 1;
                json!({"count": count})
            }
            "bot_relay.outbox.drain" => {
                let fresh = std::mem::take(&mut self.relay.outbox);
                self.relay.claimed.extend(fresh);
                let replies = &self.relay.replies;
                let offered: Vec<Value> = self.relay.claimed.iter().filter(|e| !replies.contains_key(e["id"].as_str().unwrap_or(""))).cloned().collect();
                json!({"envelopes": offered})
            }
            "bot_relay.reply" => {
                self.relay.reply_calls += 1;
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                self.relay.replies.entry(id).or_insert_with(|| p.clone());
                json!({"ok": true})
            }
            "bot_relay.deliver" => {
                self.relay.delivered.push(p.clone());
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                let receipt = match self.relay.receipts.get(&id) {
                    Some(r) => r.clone(),
                    None => {
                        let outcome = self.relay.outcome.clone();
                        if outcome != "settled" && outcome != "queued" {
                            return Some(Some(Err(refusal(&outcome))));
                        }
                        self.relay.admissions += 1;
                        let mut r = json!({"status": outcome, "delivery_id": id, "profile_home": "/home/ana/.hermes",
                            "session_id": format!("bot-{}", self.relay.admissions), "message": p["message"],
                            "admission_id": format!("adm-{}", self.relay.admissions)});
                        if outcome == "settled" {
                            r["reply"] = json!(self.relay.reply_text);
                        }
                        self.relay.receipts.insert(id.clone(), r.clone());
                        r
                    }
                };
                if self.relay.drop_after_deliver {
                    self.relay.drop_after_deliver = false;
                    self.drop_connection();
                    return Some(None);
                }
                receipt
            }
            _ => return Some(Some(Err((-32601, format!("unknown method: {method}"), Value::Null)))),
        };
        Some(Some(self.relay_checked(method, result)))
    }
}
