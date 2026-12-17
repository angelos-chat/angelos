//! Group chats the gateway runs (`gateway/session_group_controls.py`, `gateway/hosted_rooms.py`,
//! `gateway/session_group_peers.py` at upstream `bba2061988e`): enough of the room owner to drive the
//! core end to end. Rooms keep an append-only log with one `seq` per event inside an authority epoch;
//! a send is idempotent on its `event_id`; Stop fences by `cancel_id`; pending actions are answered by
//! exact `(task_id, execution_generation, request_id)`; every change pushes `groups.changed` when the
//! owner says `change_events`. Peers: a lending gateway mints a grant (`groups.peer.invite`) that the
//! home checks and binds (`groups.peer.register`). Every answer is checked against the contract.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};

use super::{contract, refusal, FakeState, Reply};

/// What a lending gateway offers (`room_link` for one profile).
#[derive(Debug, Clone)]
pub struct FakeLend {
    pub profile: String,
    pub url: String,
    pub digest: String,
}

#[derive(Debug, Clone, Default)]
pub struct FakeRoom {
    pub room: Value,
    pub events: Vec<Value>,
    pub context: Option<Value>,
    /// Live tasks a Stop would cancel.
    pub working: u32,
    pub pending_actions: Vec<Value>,
    /// member id → route status.
    pub peer_routes: BTreeMap<String, String>,
    /// `cancel_id`s already fenced.
    pub stops: HashSet<String>,
}

#[derive(Debug, Clone)]
pub struct FakeGroups {
    /// `groups.*` exists at all (`false`: every call is `-32601`).
    pub enabled: bool,
    /// The room driver runs (`driver_status` present; sends admitted).
    pub driver: bool,
    pub change_events: bool,
    pub install_id: String,
    pub epoch: i64,
    pub rooms: BTreeMap<String, FakeRoom>,
    /// client event id → the event it stored.
    pub sends: HashMap<String, Value>,
    /// The next N sends are refused before anything commits (`admitted: false`).
    pub refuse_sends: u32,
    /// Methods whose next reply is lost after the owner committed (no answer at all).
    pub lose_reply: HashSet<String>,
    /// Serve `groups.log` pages with a hole once.
    pub log_hole: bool,
    pub lend: Option<FakeLend>,
    pub grants: Vec<Value>,
    pub revoked: Vec<String>,
    /// attachment id → (meta, base64).
    pub files: HashMap<String, (Value, String)>,
    pub uploads: HashMap<String, String>,
    /// Optional deterministic barrier for `groups.send`: `(arrived, release)`.
    pub send_gate: Option<(std::sync::Arc<tokio::sync::Notify>, std::sync::Arc<tokio::sync::Notify>)>,
    next_room: u64,
    broadcasts: u64,
}

impl Default for FakeGroups {
    fn default() -> Self {
        Self {
            enabled: true,
            driver: true,
            change_events: true,
            install_id: "install:home".into(),
            epoch: 1,
            rooms: BTreeMap::new(),
            sends: HashMap::new(),
            refuse_sends: 0,
            lose_reply: HashSet::new(),
            log_hole: false,
            lend: None,
            grants: Vec::new(),
            revoked: Vec::new(),
            files: HashMap::new(),
            uploads: HashMap::new(),
            send_gate: None,
            next_room: 0,
            broadcasts: 0,
        }
    }
}

const GROUP_METHODS: [&str; 19] = [
    "groups.capabilities", "groups.list", "groups.state", "groups.log", "groups.create", "groups.rename", "groups.context",
    "groups.disband", "groups.send", "groups.attachment.upload", "groups.attachment.download", "groups.stop", "groups.continue",
    "groups.retry", "groups.discard", "groups.approve", "groups.peer.register", "groups.peer.invite", "groups.peer.revoke",
];

fn refused_with(reason: &str, data: Value) -> Reply {
    let mut d = json!({"reason": reason});
    if let (Some(d), Some(extra)) = (d.as_object_mut(), data.as_object()) {
        d.extend(extra.clone());
    }
    Err((4001, reason.into(), d))
}

impl FakeState {
    fn group_checked(&mut self, method: &str, result: Value) -> Option<Reply> {
        let problems = contract().validate_result(method, &result);
        self.violations.extend(problems.into_iter().map(|p| format!("fake answer: {p}")));
        if self.groups.lose_reply.remove(method) {
            return None;
        }
        Some(Ok(result))
    }

    fn catalog(&self, lend: &FakeLend) -> Value {
        json!({
            "installation_id": self.groups.install_id, "protocol_versions": [2], "link_modes": ["direct"], "persistent_process": true,
            "text": true, "attachments": false, "catalog_digest": lend.digest,
            "execution_policy": {"version": 1, "target_profile": lend.profile, "enabled_toolsets": [], "approval_mode": "manual", "max_iterations": 8, "policy_digest": "p"},
            "endpoint": {"available": true, "url": lend.url, "transport_security": "tls"},
        })
    }

    fn room_value(&self, room: &FakeRoom) -> Value {
        let mut v = room.room.clone();
        v["latest_seq"] = json!(room.events.len());
        v
    }

    fn driver_value(&self, id: &str, room: &FakeRoom) -> Value {
        json!({
            "running": true, "working": room.working > 0, "blocked": !room.pending_actions.is_empty(),
            "counts": {"running": room.working}, "pending_actions": room.pending_actions,
            "member_activity": [], "last_error": null, "max_rounds": 3, "max_continues": 5, "routing_modes": ["everyone", "lead", "auto"],
            "peer_routes": room.peer_routes.iter().map(|(m, s)| json!({"room_id": id, "member_id": m, "status": s})).collect::<Vec<_>>(),
        })
    }

    /// Push `groups.changed` for `rooms` (`None`: something process-wide moved).
    pub fn groups_changed(&mut self, rooms: Option<Vec<String>>) {
        if !self.groups.change_events {
            return;
        }
        self.groups.broadcasts += 1;
        let payload = json!({"room_ids": rooms, "broadcast_id": format!("b{}", self.groups.broadcasts)});
        self.send(json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "groups.changed", "session_id": "", "payload": payload}}));
    }

    /// Append an event to a room's log and push the change.
    pub fn room_append(&mut self, room_id: &str, kind: &str, actor: Value, payload: Value) -> Value {
        let epoch = self.groups.epoch;
        let room = self.groups.rooms.get_mut(room_id).expect("a known room");
        let seq = room.events.len() as i64 + 1;
        let event = json!({"room_id": room_id, "seq": seq, "event_id": format!("{room_id}:{seq}"), "kind": kind, "actor": actor,
            "authority_epoch": epoch, "payload": payload, "created_at": 1_700_000_000.0 + seq as f64});
        room.events.push(event.clone());
        room.room["updated_at"] = json!(1_700_000_000.0 + seq as f64);
        self.groups_changed(Some(vec![room_id.to_owned()]));
        event
    }

    /// A member's reply in the room.
    pub fn room_member_says(&mut self, room_id: &str, member_id: &str, text: &str, discussion: &str) -> Value {
        self.room_append(room_id, "message.member", json!({"kind": "member", "id": member_id, "profile": member_id}),
            json!({"text": text, "discussion_event_id": discussion, "member_id": member_id, "thread_id": discussion}))
    }

    pub(super) fn handle_groups(&mut self, method: &str, p: &Value) -> Option<Option<Reply>> {
        if !method.starts_with("groups.") {
            return None;
        }
        if !self.groups.enabled {
            return Some(Some(Err((-32601, format!("unknown method: {method}"), Value::Null))));
        }
        let mut params = p.as_object().cloned().unwrap_or_default();
        let profile = params.remove("profile").and_then(|v| v.as_str().map(str::to_owned));
        let p = Value::Object(params);
        let room_id = p["room_id"].as_str().unwrap_or_default().to_owned();
        let execution = ["groups.send", "groups.stop", "groups.continue", "groups.retry", "groups.discard", "groups.approve", "groups.attachment.upload"];
        if !self.groups.driver && execution.contains(&method) {
            let admitted = if method == "groups.send" { json!({"admitted": false}) } else { json!({}) };
            return Some(Some(refused_with("runtime_coordination_required", admitted)));
        }
        let known = |s: &Self| s.groups.rooms.get(&room_id).is_some_and(|r| r.room["disbanded_at"].is_null() || p["include_disbanded"] == true);
        let room_scoped = !["groups.capabilities", "groups.list", "groups.create", "groups.peer.invite", "groups.peer.revoke"].contains(&method);
        if room_scoped && !known(self) {
            return Some(Some(Err(refusal("not_found"))));
        }
        let result = match method {
            "groups.capabilities" => {
                let link = match (&self.groups.lend, profile.as_deref()) {
                    (Some(lend), Some(asked)) if lend.profile == asked => json!({"enabled": true, "profile": asked, "catalog": self.catalog(&lend.clone())}),
                    _ => json!({"enabled": false, "reason": "api_server_required"}),
                };
                let seatable: Vec<String> = self.profiles_mut().iter().map(|p| p.name.clone()).collect();
                json!({"protocol_version": 2, "driver": self.groups.driver, "persistent_process": true, "authority_gateway_id": self.groups.install_id,
                    "room_link": link, "features": ["room_identity", "monotonic_log", "replayable_disband", "peer_renewal_horizon"],
                    "methods": GROUP_METHODS, "max_log_limit": 500, "seatable_profiles": seatable})
            }
            "groups.list" => {
                let limit = p["limit"].as_u64().unwrap_or(500) as usize;
                let offset = p["offset"].as_u64().unwrap_or(0) as usize;
                let mut live: Vec<Value> = self.groups.rooms.values().filter(|r| r.room["disbanded_at"].is_null()).map(|r| self.room_value(r)).collect();
                live.sort_by(|a, b| b["updated_at"].as_f64().partial_cmp(&a["updated_at"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
                let page: Vec<Value> = live.iter().skip(offset).take(limit).cloned().collect();
                let next = (offset + page.len() < live.len()).then_some(offset + page.len());
                json!({"rooms": page, "next_offset": next})
            }
            "groups.create" => {
                let members = p["members"].as_array().cloned().unwrap_or_default();
                if !(2..=6).contains(&members.len()) {
                    return Some(Some(refused_with("invalid_params", json!({"field": "members", "detail": "a room seats two to six members"}))));
                }
                if let Some(existing) = self.groups.rooms.get(&room_id) {
                    if existing.room["members"] == p["members"] && existing.room["name"] == p["name"] {
                        let mut v = self.room_value(existing);
                        v["idempotent"] = json!(true);
                        return Some(self.group_checked(method, json!({"room": v})));
                    }
                    return Some(Some(Err((4001, "invalid_params".into(), json!({"reason": "invalid_params"})))));
                }
                self.groups.next_room += 1;
                let room = json!({"room_id": room_id, "name": p["name"], "members": members, "authority_gateway_id": self.groups.install_id,
                    "authority_epoch": self.groups.epoch, "revision": 1, "created_at": 1_700_000_000.0, "updated_at": 1_700_000_000.0 + self.groups.next_room as f64,
                    "disbanded_at": null});
                self.groups.rooms.insert(room_id.clone(), FakeRoom { room, ..FakeRoom::default() });
                self.room_append(&room_id, "room.created", json!({"kind": "system", "id": "gateway"}), json!({}));
                let v = self.room_value(&self.groups.rooms[&room_id]);
                json!({"room": v})
            }
            "groups.state" => {
                let room = &self.groups.rooms[&room_id];
                let mut out = json!({"room": self.room_value(room), "context": room.context, "change_events": self.groups.change_events});
                if self.groups.driver && room.room["disbanded_at"].is_null() {
                    out["driver_status"] = self.driver_value(&room_id, room);
                }
                out
            }
            "groups.log" => {
                let since = p["since_seq"].as_i64().unwrap_or(0);
                let limit = p["limit"].as_u64().unwrap_or(100) as usize;
                let room = &self.groups.rooms[&room_id];
                let latest = room.events.len() as i64;
                if since > latest {
                    return Some(Some(refused_with("invalid_params", json!({"detail": "since_seq is past the log"}))));
                }
                let mut page: Vec<Value> = room.events.iter().filter(|e| e["seq"].as_i64().unwrap_or(0) > since).take(limit).cloned().collect();
                let has_more = (since + page.len() as i64) < latest;
                if self.groups.log_hole && page.len() > 1 {
                    self.groups.log_hole = false;
                    page.remove(0);
                }
                let cursor = page.last().and_then(|e| e["seq"].as_i64()).unwrap_or(since);
                json!({"events": page, "cursor": cursor, "latest_seq": latest, "has_more": has_more,
                    "authority": {"gateway_id": self.groups.install_id, "epoch": self.groups.epoch}})
            }
            "groups.send" => {
                let event_id = p["event_id"].as_str().unwrap_or_default().to_owned();
                if let Some(event) = self.groups.sends.get(&event_id).cloned() {
                    return Some(self.group_checked(method, json!({"event": event, "client_event_id": event_id, "accepted": true, "driver_started": true})));
                }
                let payload = p["payload"].clone();
                let keys: HashSet<&str> = payload.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
                let allowed: HashSet<&str> = ["text", "thread_id", "attachments"].into_iter().collect();
                if !keys.is_subset(&allowed) || !keys.contains("text") || !keys.contains("thread_id") {
                    return Some(Some(refused_with("invalid_params", json!({"admitted": false}))));
                }
                if self.groups.refuse_sends > 0 {
                    self.groups.refuse_sends -= 1;
                    return Some(Some(refused_with("invalid_params", json!({"admitted": false, "detail": "text is too long"}))));
                }
                let event = self.room_append(&room_id, "message.user", json!({"kind": "user", "id": "desktop"}), payload);
                self.groups.sends.insert(event_id.clone(), event.clone());
                self.groups.rooms.get_mut(&room_id).unwrap().working += 1;
                json!({"event": event, "client_event_id": event_id, "accepted": true, "driver_started": true})
            }
            "groups.stop" => {
                let cancel_id = p["cancel_id"].as_str().unwrap_or_default().to_owned();
                let room = self.groups.rooms.get_mut(&room_id).unwrap();
                let cancelled = if room.stops.insert(cancel_id.clone()) { std::mem::take(&mut room.working) } else { 0 };
                if cancelled > 0 || room.stops.len() == 1 {
                    self.room_append(&room_id, "room.stop_requested", json!({"kind": "user", "id": "desktop"}), json!({"cancel_id": cancel_id}));
                }
                json!({"cancelled": cancelled})
            }
            "groups.continue" => {
                let discussion = p["discussion_event_id"].as_str().unwrap_or_default().to_owned();
                let event = self.room_append(&room_id, "room.continued", json!({"kind": "user", "id": "desktop"}), json!({"discussion_event_id": discussion, "grant": 1}));
                json!({"continued": true, "event": event})
            }
            "groups.retry" | "groups.discard" | "groups.approve" => {
                let kind = match method { "groups.retry" => "retry", "groups.discard" => "discard", _ => "approval" };
                let room = self.groups.rooms.get_mut(&room_id).unwrap();
                let at = room.pending_actions.iter().position(|a| a["kind"] == kind && a["task_id"] == p["task_id"]
                    && a["execution_generation"] == p["execution_generation"] && a["member_id"] == p["member_id"]
                    && (kind != "approval" || a["request_id"] == p["request_id"]));
                let Some(at) = at else {
                    return Some(Some(if kind == "approval" {
                        Err((4001, "room approval is no longer pending".into(), json!({"reason": "room approval is no longer pending"})))
                    } else {
                        Err(refusal("stale_generation"))
                    }));
                };
                let action = room.pending_actions.remove(at);
                let task = json!({"room_id": room_id, "task_id": action["task_id"], "thread_id": "t", "turn_id": "u", "status": "queued",
                    "execution_generation": action["execution_generation"], "cancel_generation": 0});
                self.groups_changed(Some(vec![room_id.clone()]));
                match kind {
                    "retry" => json!({"retried": true, "task": task}),
                    "discard" => json!({"discarded": true, "task": task}),
                    _ => json!({"approved": true, "result": {"choice": p["choice"]}}),
                }
            }
            "groups.rename" => {
                let room = self.groups.rooms.get_mut(&room_id).unwrap();
                room.room["name"] = p["name"].clone();
                room.room["revision"] = json!(room.room["revision"].as_i64().unwrap_or(1) + 1);
                self.room_append(&room_id, "room.renamed", json!({"kind": "user", "id": "desktop"}), json!({"name": p["name"]}));
                json!({"room": self.room_value(&self.groups.rooms[&room_id])})
            }
            "groups.context" => {
                let context = json!({"purpose": p["purpose"], "notes": p["notes"],
                    "routing": p["routing"].as_str().unwrap_or("everyone"), "lead_member_id": p["lead_member_id"].as_str().unwrap_or("")});
                self.groups.rooms.get_mut(&room_id).unwrap().context = Some(context.clone());
                let event = self.room_append(&room_id, "room.context_set", json!({"kind": "user", "id": "desktop"}), json!({}));
                json!({"context": context, "event": event})
            }
            "groups.disband" => {
                let at = 1_700_100_000.0;
                let room = self.groups.rooms.get_mut(&room_id).unwrap();
                room.working = 0;
                room.room["disbanded_at"] = json!(at);
                self.groups_changed(None);
                json!({"tombstone": {"room_id": room_id, "disbanded_at": at, "idempotent": false}})
            }
            "groups.attachment.upload" => {
                let upload_id = p["upload_id"].as_str().unwrap_or_default().to_owned();
                let id = self.groups.uploads.entry(upload_id).or_insert_with(|| format!("att_{:032x}", rand_id())).clone();
                let data = p["data_base64"].as_str().unwrap_or_default().to_owned();
                let meta = json!({"attachment_id": id, "kind": p["kind"], "name": p["name"], "size": data.len() / 4 * 3, "mime": p["mime"],
                    "sha256": "0".repeat(64), "state": "uploaded", "created_at": 1_700_000_000.0, "idempotent": false});
                self.groups.files.insert(id, (meta.clone(), data));
                meta
            }
            "groups.attachment.download" => {
                let id = p["attachment_id"].as_str().unwrap_or_default();
                let Some((meta, data)) = self.groups.files.get(id).cloned() else { return Some(Some(Err(refusal("not_found")))) };
                let mut out = meta;
                out["data_base64"] = json!(data);
                out["event_id"] = p["event_id"].clone();
                out
            }
            "groups.peer.invite" => {
                let Some(lend) = self.groups.lend.clone().filter(|l| Some(&l.profile) == profile.as_ref()) else {
                    return Some(Some(Err(refusal("room_link_unavailable"))));
                };
                let grant = format!("grant.{}.{}.{}.{}", p["room_id"].as_str().unwrap_or(""), p["member_id"].as_str().unwrap_or(""), self.groups.install_id, p["authority_epoch"]);
                self.groups.grants.push(p.clone());
                let catalog = self.catalog(&lend);
                json!({"grant": grant, "target_profile": lend.profile, "catalog": catalog, "endpoint": catalog["endpoint"]})
            }
            "groups.peer.register" => {
                let member_id = p["member_id"].as_str().unwrap_or_default().to_owned();
                let room = &self.groups.rooms[&room_id];
                let pinned = room.room["members"].as_array().and_then(|m| m.iter().find(|m| m["member_id"] == member_id.as_str())).cloned();
                let Some(pinned) = pinned.filter(|m| m["target"]["kind"] == "peer") else {
                    return Some(Some(refused_with("invalid_params", json!({"detail": "not a peer member"}))));
                };
                let install = pinned["target"]["installation_id"].as_str().unwrap_or_default().to_owned();
                let grant = p["grant"].as_str().unwrap_or_default();
                let fits = grant.starts_with(&format!("grant.{room_id}.{member_id}.{install}."))
                    && p["catalog"]["installation_id"] == install.as_str()
                    && p["catalog"]["catalog_digest"] == pinned["target"]["capability_digest"]
                    && p["catalog"]["endpoint"]["url"] == p["target_url"];
                if !fits {
                    return Some(Some(Err(refusal("peer_target_mismatch"))));
                }
                self.groups.rooms.get_mut(&room_id).unwrap().peer_routes.insert(member_id, "ready".into());
                self.groups_changed(Some(vec![room_id.clone()]));
                json!({"registered": true, "mode": "direct", "transport_security": "tls", "target_install_id": install, "target_profile": p["target_profile"]})
            }
            "groups.peer.revoke" => {
                self.groups.revoked.push(p["grant"].as_str().unwrap_or_default().to_owned());
                json!({"revoked": true})
            }
            _ => return Some(Some(Err((-32601, format!("unknown method: {method}"), Value::Null)))),
        };
        Some(self.group_checked(method, result))
    }
}

fn rand_id() -> u128 {
    uuid::Uuid::new_v4().as_u128()
}
