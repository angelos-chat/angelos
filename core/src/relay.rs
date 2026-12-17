//! The bot-to-bot relay across gateways (desktop `plugins/hermes-bots/relay.ts`, upstream
//! `bba2061988e`). A bot that messages a bot on another gateway leaves an envelope in its own
//! profile's outbox on its gateway; the relay drains it there, delivers it on the target gateway
//! (`bot_relay.deliver`, as the target profile) and posts the answer back to the sender's outbox
//! (`bot_relay.reply`). Each gateway learns which bots the others have from the roster the relay
//! pushes (`bot_relay.roster.sync`, the bots on every *other* gateway).
//!
//! Exactly once: a drained envelope stays pinned here by id until its reply is acknowledged; the
//! owner replays every claimed envelope without a reply on each drain; the target owner admits one
//! turn per delivery id and answers a repeated id from its receipt; the first reply wins. So a
//! socket lost mid-delivery is answered on a later pass by re-delivering the same id.
//!
//! Routes: the owner keeps the outbox, roster and replies per profile home and refuses a `profile`
//! key on those three verbs (`gateway/session_bot.py` `relay_operation`), so each needs a socket
//! whose home is that profile. On a gateway reached with control-socket tickets every bot profile
//! gets its own socket (the ticket names the profile). On any other gateway only the gateway's
//! own home is relayed, over its usual socket.
//!
//! Off by default: nothing on the wire tells one client that another (a Hermes Desktop) already
//! relays, and two relays undo each other's work (each replaces the other's roster wholesale).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::client::{params, HermesClient};
use crate::connection::{Connection, Failure};
use crate::protocol::{opt_str_field, str_field};

/// `ROSTER_SYNC_MS`, `DRAIN_POLL_MS`, `PUSH_DEBOUNCE_MS` (`relay.ts:31,39,44`). The poll is kept even
/// with pushes: the owner's push watches only the install root's outbox (`change_watcher.py`).
const ROSTER_EVERY: Duration = Duration::from_secs(60);
const DRAIN_EVERY: Duration = Duration::from_secs(30);
const PUSH_DEBOUNCE: Duration = Duration::from_millis(250);
/// The canonical deliver answers at once (`queued` / `claimed`); a later pass asks again.
const DELIVER_TIMEOUT_MS: u64 = 120_000;

/// What the relay is doing, for the settings row.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BotRelayStatus {
    pub enabled: bool,
    /// Outboxes it watches (gateway × profile).
    pub routes: u32,
    pub gateways: u32,
    /// Messages carried since it started.
    pub delivered: u64,
    /// Messages drained and waiting for their answer.
    pub waiting: u32,
    pub last_error: Option<String>,
}

/// One pass: roster push (when due), drain, deliver, reply.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct BotRelayPass {
    pub routes: u32,
    pub synced: u32,
    pub drained: u32,
    pub delivered: u32,
    pub waiting: u32,
}

#[derive(Debug, Clone)]
struct Pin {
    envelope: Value,
    /// The route (gateway, profile) whose outbox it came from: its reply goes there.
    sender: (String, String),
}

#[derive(Clone)]
struct Route {
    gateway_id: String,
    profile: String,
    connection: Arc<Connection>,
}

#[derive(Default)]
pub(crate) struct RelayState {
    enabled: AtomicBool,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    wake: Arc<tokio::sync::Notify>,
    /// (gateway, profile) → its bound socket.
    bound: Mutex<HashMap<(String, String), Arc<Connection>>>,
    pins: Mutex<HashMap<String, Pin>>,
    last_sync: Mutex<Option<(Instant, Vec<(String, String)>)>>,
    /// Routes already told "no other gateways" (`agents: []`), once each.
    cleared: Mutex<HashSet<(String, String)>>,
    delivered: AtomicU64,
    last_error: Mutex<Option<String>>,
    routes_seen: Mutex<(u32, u32)>,
    pass: tokio::sync::Mutex<()>,
}

impl RelayState {
    /// Snapshot all currently bound per-profile relay sockets (for foreground/network liveness probes).
    pub(crate) fn bound_connections(&self) -> Vec<Arc<Connection>> {
        lock(&self.bound).values().cloned().collect()
    }

    /// Drop and disconnect every bound relay socket belonging to `gateway_id`.
    /// Preserves pending pins so a temporary disconnect retries once the gateway reconnects.
    pub(crate) fn drop_gateway(&self, gateway_id: &str) {
        let removed: Vec<Arc<Connection>> = {
            let mut bound = lock(&self.bound);
            let keys: Vec<(String, String)> = bound
                .keys()
                .filter(|(g, _)| g == gateway_id)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| bound.remove(&k)).collect()
        };
        for c in removed {
            c.disconnect();
        }
        lock(&self.cleared).retain(|(g, _)| g != gateway_id);
        let mut last_sync = lock(&self.last_sync);
        if last_sync.as_ref().is_some_and(|(_, seen)| seen.iter().any(|(g, _)| g == gateway_id)) {
            *last_sync = None;
        }
    }

    /// Permanently forget a removed gateway: drop its bound sockets, clear its roster state, and
    /// purge any pending pins originating from it so removed gateways can never trigger future
    /// deliveries.
    pub(crate) fn purge_gateway(&self, gateway_id: &str) {
        self.drop_gateway(gateway_id);
        lock(&self.pins).retain(|_, pin| pin.sender.0 != gateway_id);
    }

    /// Drop and disconnect every bound relay socket across all gateways.
    pub(crate) fn drop_all_bound(&self) {
        let removed: Vec<Arc<Connection>> = lock(&self.bound).drain().map(|(_, c)| c).collect();
        for c in removed {
            c.disconnect();
        }
        lock(&self.cleared).clear();
        *lock(&self.last_sync) = None;
    }

    /// Purge bound sockets, originating pins, and roster sync state belonging to gateways no
    /// longer present according to `keep`.
    pub(crate) fn retain_gateways(&self, keep: impl Fn(&str) -> bool) {
        let mut stale: HashSet<String> = lock(&self.bound)
            .keys()
            .map(|(g, _)| g)
            .filter(|g| !keep(g))
            .cloned()
            .collect();
        for pin in lock(&self.pins).values() {
            if !keep(&pin.sender.0) {
                stale.insert(pin.sender.0.clone());
            }
        }
        for (g, _) in lock(&self.cleared).iter() {
            if !keep(g) {
                stale.insert(g.clone());
            }
        }
        if let Some((_, seen)) = lock(&self.last_sync).as_ref() {
            for (g, _) in seen {
                if !keep(g) {
                    stale.insert(g.clone());
                }
            }
        }
        for gid in stale {
            self.purge_gateway(&gid);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$` (`_HANDLE_RE`, `RELAY_HANDLE`).
fn relay_handle(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && value.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `botHandle`: the default profile answers to `hermes` unless a real `hermes` exists.
fn bot_handle(name: &str, hermes_taken: bool) -> String {
    if name.eq_ignore_ascii_case("default") && !hermes_taken { "hermes".into() } else { name.to_owned() }
}

/// `RELAY_SENDER_STAMP`: qualify the `Message from 🤖 … (@handle): ` stamp with the sender's
/// connection, so a reply never lands on the recipient's own same-named bot.
fn qualify_stamp(message: &str, handle: &str, connection: &str) -> String {
    const PREFIX: &str = "Message from 🤖 ";
    if !relay_handle(handle) || !relay_handle(connection) || !message.starts_with(PREFIX) {
        return message.to_owned();
    }
    let mut from = PREFIX.len();
    while let Some(at) = message[from..].find(" (@").map(|i| i + from) {
        let rest = &message[at + 3..];
        let word: usize = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').map(char::len_utf8).sum();
        if at > PREFIX.len() && word > 0 && rest[word..].starts_with("): ") {
            return format!("{}{handle}@{connection}{}", &message[..at + 3], &rest[word..]);
        }
        from = at + 3;
    }
    message.to_owned()
}

fn reason_of(f: &Failure) -> Option<String> {
    match f {
        Failure::Rpc { data, .. } => data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str).map(str::to_owned),
        Failure::Other(_) => None,
    }
}

fn text_of(f: &Failure) -> String {
    match f {
        Failure::Rpc { message, .. } => message.clone(),
        Failure::Other(e) => e.to_string(),
    }
}

/// What to post back for a delivery, or `None` to keep it pinned and ask again later.
fn delivery_answer(id: &str, outcome: std::result::Result<Value, Failure>) -> Option<Value> {
    match outcome {
        Ok(receipt) => {
            if receipt.get("delivery_id").and_then(Value::as_str) != Some(id) {
                return None;
            }
            match receipt.get("status").and_then(Value::as_str) {
                Some("settled") => Some(json!({"id": id, "reply": str_field(&receipt, "reply")})),
                Some("failed") if receipt.get("admission_id").is_some_and(|a| !a.is_null()) || receipt.get("refused") == Some(&json!(true)) => {
                    let mut answer = json!({"id": id, "error": opt_str_field(&receipt, "error").unwrap_or_else(|| "The delivery failed.".into())});
                    if let Some(reason) = opt_str_field(&receipt, "reason") {
                        answer["reason"] = json!(reason);
                    }
                    Some(answer)
                }
                // queued, claimed, ambiguous: the turn is still running or its outcome unknown.
                _ => None,
            }
        }
        // A transport failure, an untyped refusal or an owner mid-restart: deliver the same id again.
        Err(f) => match reason_of(&f) {
            None => None,
            Some(r) if r == "runtime_unavailable" => None,
            Some(reason) => Some(json!({"id": id, "error": text_of(&f), "reason": reason})),
        },
    }
}

impl HermesClient {
    fn relay(&self) -> &RelayState {
        self.relay_state()
    }

    /// True if `gateway_id` still exists and is unpaused; purges removed gateways (dropping pins)
    /// and drops paused gateways (preserving pins across pause/resume).
    fn relay_gateway_live(&self, gateway_id: &str) -> bool {
        match self.manager_handle().get_gateway(gateway_id.to_owned()) {
            None => {
                self.relay().purge_gateway(gateway_id);
                false
            }
            Some(g) if g.paused => {
                self.relay().drop_gateway(gateway_id);
                false
            }
            Some(_) => true,
        }
    }

    /// The bound socket for (gateway, profile), dialled on first use beside the gateway's socket.
    async fn bound_route(&self, gateway_id: &str, profile: &str, main: &Connection) -> Option<Arc<Connection>> {
        let key = (gateway_id.to_owned(), profile.to_owned());
        let existing = lock(&self.relay().bound).get(&key).cloned();
        if let Some(c) = existing {
            if c.is_open() {
                return Some(c);
            }
            c.disconnect();
        }
        let manager = self.manager_handle();
        let pause_gen = manager.pause_token(gateway_id).ok()?;
        let plan = main.bound_plan(profile).ok()?;
        let (gateway, policy) = self.relay_dial_parts(gateway_id).ok()?;
        let connection = Connection::new_bound(
            gateway.clone(),
            policy,
            Arc::new(RwLock::new(None)),
            manager.clone(),
            profile.to_owned(),
        );
        connection.set_relay_wake(self.relay().wake.clone());
        let connect_result = tokio::select! {
            biased;
            _ = manager.wait_for_pause(gateway_id, &pause_gen) => {
                connection.disconnect_with_reason(crate::p2p::CloseGatewayReason::Paused);
                return None;
            }
            res = connection.connect(gateway, plan) => res,
        };
        match connect_result {
            Ok(()) => {
                if manager.check_pause_generation(gateway_id, &pause_gen).is_err()
                    || !self.relay_gateway_live(gateway_id)
                    || !self.connection(gateway_id).is_ok_and(|c| c.is_open())
                {
                    connection.disconnect();
                    return None;
                }
                lock(&self.relay().bound).insert(key, connection.clone());
                Some(connection)
            }
            Err(e) => {
                connection.disconnect();
                *lock(&self.relay().last_error) = Some(format!("{profile} on {gateway_id}: {e}"));
                None
            }
        }
    }

    /// Every outbox this client can relay, and every bot it knows (the roster rows).
    async fn relay_routes(&self) -> (Vec<Route>, Vec<Value>) {
        self.relay().retain_gateways(|gid| self.manager_handle().get_gateway(gid.to_owned()).is_some());
        let mut routes = Vec::new();
        let mut agents = Vec::new();
        for gateway_id in self.connected_gateways() {
            if !self.relay_gateway_live(&gateway_id) {
                continue;
            }
            let Ok(main) = self.connection(&gateway_id) else { continue };
            main.set_relay_wake(self.relay().wake.clone());
            let label = self.relay_dial_parts(&gateway_id).map(|(g, _)| g.name).unwrap_or_else(|_| gateway_id.clone());
            let Ok(listed) = self.call(&gateway_id, "profiles.list", params(json!({"include_sessions": false}))).await else { continue };
            if !self.relay_gateway_live(&gateway_id) {
                continue;
            }
            let rows = listed.get("profiles").and_then(Value::as_array).cloned().unwrap_or_default();
            let hermes_taken = rows.iter().any(|r| r.get("name").and_then(Value::as_str) == Some("hermes"));
            // A control-socket ticket acts for one profile: each bot gets a socket bound to it.
            let tickets = main.rides_tickets();
            for row in &rows {
                let Some(name) = opt_str_field(row, "name") else { continue };
                let handle = bot_handle(&name, hermes_taken);
                if !relay_handle(&handle) {
                    continue;
                }
                let meta = row.get("ui_meta").and_then(|m| m.get("hermes-bots")).cloned().unwrap_or(Value::Null);
                let title = opt_str_field(&meta, "title").or_else(|| opt_str_field(row, "display_name")).unwrap_or_else(|| name.clone());
                agents.push(json!({"profile": name, "handle": handle, "connection_id": gateway_id, "connection_label": label,
                    "title": title, "description": str_field(row, "description")}));
                if tickets {
                    if let Some(connection) = self.bound_route(&gateway_id, &name, &main).await {
                        routes.push(Route { gateway_id: gateway_id.clone(), profile: name.clone(), connection });
                    }
                } else if row.get("is_default").and_then(Value::as_bool) == Some(true) {
                    routes.push(Route { gateway_id: gateway_id.clone(), profile: name.clone(), connection: main.clone() });
                }
            }
        }
        (routes, agents)
    }

    async fn relay_sync(&self, routes: &[Route], agents: &[Value]) -> u32 {
        let gateways: HashSet<&str> = routes.iter().map(|r| r.gateway_id.as_str()).collect();
        let mut synced = 0;
        if gateways.len() < 2 {
            // Nothing to relay to: clear each route's roster once.
            for route in routes {
                let key = (route.gateway_id.clone(), route.profile.clone());
                if lock(&self.relay().cleared).contains(&key) || !self.relay_gateway_live(&route.gateway_id) {
                    continue;
                }
                if route.connection.call_detailed("bot_relay.roster.sync", params(json!({"agents": []})), None).await.is_ok() {
                    lock(&self.relay().cleared).insert(key);
                    synced += 1;
                }
            }
            return synced;
        }
        lock(&self.relay().cleared).clear();
        for route in routes {
            if !self.relay_gateway_live(&route.gateway_id) {
                continue;
            }
            let others: Vec<Value> = agents.iter().filter(|a| a.get("connection_id").and_then(Value::as_str) != Some(route.gateway_id.as_str())).cloned().collect();
            match route.connection.call_detailed("bot_relay.roster.sync", params(json!({"agents": others})), None).await {
                Ok(_) => synced += 1,
                Err(f) => *lock(&self.relay().last_error) = Some(format!("roster on {}: {}", route.gateway_id, text_of(&f))),
            }
        }
        synced
    }

    /// Deliver one pinned envelope; `true` once its reply was posted.
    async fn relay_deliver(&self, id: &str, pin: &Pin, routes: &HashMap<(String, String), Arc<Connection>>) -> bool {
        let (sender_gateway, _) = &pin.sender;
        // Validate sender gateway membership and route BEFORE dispatching to the target, so a
        // permanently removed gateway (including via a stale pass snapshot) or temporarily offline
        // sender never executes work on the target.
        if !self.relay_gateway_live(sender_gateway) {
            return false;
        }
        let Some(sender) = routes.get(&pin.sender) else { return false };
        if !sender.is_open() {
            return false;
        }
        if !lock(&self.relay().pins).contains_key(id) {
            return false;
        }
        let envelope = &pin.envelope;
        let target = str_field(envelope, "target_connection");
        let target_profile = str_field(envelope, "target_profile");
        let target_open = self.manager_handle().get_gateway(target.clone()).is_some_and(|g| !g.paused)
            && self.connection(&target).is_ok_and(|c| c.is_open());
        let answer = if target_open {
            let from_profile = str_field(envelope, "from_profile");
            let handle = str_field(envelope, "from_handle").trim_start_matches('@').to_owned();
            let message = qualify_stamp(&str_field(envelope, "message"), &handle, sender_gateway);
            let author = json!({"id": format!("bot:{sender_gateway}/{from_profile}"), "name": if handle.is_empty() { from_profile.clone() } else { handle }, "is_bot": true});
            let request = params(json!({"id": id, "profile": target_profile, "message": message, "author": author}));
            delivery_answer(id, self.call_detailed(&target, "bot_relay.deliver", request, Some(DELIVER_TIMEOUT_MS)).await)
        } else {
            Some(json!({"id": id, "error": format!("connection '{target}' is not connected to this app right now")}))
        };
        let Some(answer) = answer else { return false };
        if !self.relay_gateway_live(sender_gateway) || !sender.is_open() {
            return false;
        }
        match sender.call_detailed("bot_relay.reply", params(answer), None).await {
            Ok(_) => {
                lock(&self.relay().pins).remove(id);
                self.relay().delivered.fetch_add(1, Ordering::SeqCst);
                true
            }
            Err(f) => {
                *lock(&self.relay().last_error) = Some(format!("reply on {}: {}", pin.sender.0, text_of(&f)));
                false
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn relay_bound_count(&self, gateway_id: &str) -> usize {
        lock(&self.relay().bound).keys().filter(|(g, _)| g == gateway_id).count()
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Turn the relay on or off (off by default). On: one pass now, then a pass on every
    /// `bot_relay.outbox.pending` push (after 250 ms) and every 30 seconds. Leave it off while a
    /// Hermes Desktop relays the same gateways.
    pub async fn set_bot_relay(self: Arc<Self>, enabled: bool) {
        let was = self.relay().enabled.swap(enabled, Ordering::SeqCst);
        if was == enabled {
            return;
        }
        if let Some(task) = lock(&self.relay().task).take() {
            task.abort();
        }
        if !enabled {
            self.relay().drop_all_bound();
            return;
        }
        let weak = Arc::downgrade(&self);
        let wake = self.relay().wake.clone();
        let task = tokio::spawn(async move {
            loop {
                let Some(client) = weak.upgrade() else { return };
                if !client.relay().enabled.load(Ordering::SeqCst) {
                    return;
                }
                let _ = client.clone().bot_relay_pass().await;
                drop(client);
                tokio::select! {
                    _ = wake.notified() => tokio::time::sleep(PUSH_DEBOUNCE).await,
                    _ = tokio::time::sleep(DRAIN_EVERY) => {}
                }
            }
        });
        *lock(&self.relay().task) = Some(task);
    }

    /// One relay pass now (the timer and pushes run these; tests call it directly). Runs whether or
    /// not the relay is switched on; passes never overlap.
    pub async fn bot_relay_pass(self: Arc<Self>) -> BotRelayPass {
        let _one = self.relay().pass.lock().await;
        let (routes, agents) = self.relay_routes().await;
        let keys: Vec<(String, String)> = routes.iter().map(|r| (r.gateway_id.clone(), r.profile.clone())).collect();
        *lock(&self.relay().routes_seen) = (routes.len() as u32, routes.iter().map(|r| r.gateway_id.as_str()).collect::<HashSet<_>>().len() as u32);
        let mut pass = BotRelayPass { routes: routes.len() as u32, ..BotRelayPass::default() };

        let due = match &*lock(&self.relay().last_sync) {
            Some((at, seen)) => at.elapsed() >= ROSTER_EVERY || *seen != keys,
            None => true,
        };
        if due {
            pass.synced = self.relay_sync(&routes, &agents).await;
            *lock(&self.relay().last_sync) = Some((Instant::now(), keys));
        }

        // Claim every outbox before delivering anything (the owner's TTL runs from the claim).
        for route in &routes {
            if !self.relay_gateway_live(&route.gateway_id) {
                continue;
            }
            match route.connection.call_detailed("bot_relay.outbox.drain", params(json!({})), None).await {
                Ok(v) => {
                    if !self.relay_gateway_live(&route.gateway_id) {
                        continue;
                    }
                    for envelope in v.get("envelopes").and_then(Value::as_array).cloned().unwrap_or_default() {
                        let Some(id) = opt_str_field(&envelope, "id") else { continue };
                        pass.drained += 1;
                        lock(&self.relay().pins).entry(id).or_insert(Pin { envelope, sender: (route.gateway_id.clone(), route.profile.clone()) });
                    }
                }
                Err(f) => *lock(&self.relay().last_error) = Some(format!("outbox on {}: {}", route.gateway_id, text_of(&f))),
            }
        }

        // Prune any gateway removed during roster sync or outbox draining before dispatching.
        self.relay().retain_gateways(|gid| self.manager_handle().get_gateway(gid.to_owned()).is_some());

        // One lane per target bot: serial within a lane, lanes at once.
        let by_route: HashMap<(String, String), Arc<Connection>> = routes.iter().map(|r| ((r.gateway_id.clone(), r.profile.clone()), r.connection.clone())).collect();
        let pins: Vec<(String, Pin)> = lock(&self.relay().pins).iter().map(|(id, p)| (id.clone(), p.clone())).collect();
        let mut lanes: HashMap<String, Vec<(String, Pin)>> = HashMap::new();
        for (id, pin) in pins {
            let lane = format!("{}::{}", str_field(&pin.envelope, "target_connection"), str_field(&pin.envelope, "target_profile"));
            lanes.entry(lane).or_default().push((id, pin));
        }
        for lane in lanes.values_mut() {
            lane.sort_by(|a, b| a.1.envelope.get("created_at").and_then(Value::as_f64).partial_cmp(&b.1.envelope.get("created_at").and_then(Value::as_f64)).unwrap_or(std::cmp::Ordering::Equal));
        }
        let this = &self;
        let by_route = &by_route;
        let done = futures_util::future::join_all(lanes.into_values().map(|lane| async move {
            let mut n = 0;
            for (id, pin) in lane {
                if this.relay_deliver(&id, &pin, by_route).await {
                    n += 1;
                }
            }
            n
        })).await;
        self.relay().retain_gateways(|gid| self.manager_handle().get_gateway(gid.to_owned()).is_some());
        pass.delivered = done.into_iter().sum();
        pass.waiting = lock(&self.relay().pins).len() as u32;
        pass
    }

    pub fn bot_relay_status(&self) -> BotRelayStatus {
        self.relay().retain_gateways(|gid| self.manager_handle().get_gateway(gid.to_owned()).is_some());
        let (routes, gateways) = *lock(&self.relay().routes_seen);
        BotRelayStatus {
            enabled: self.relay().enabled.load(Ordering::SeqCst),
            routes,
            gateways,
            delivered: self.relay().delivered.load(Ordering::SeqCst),
            waiting: lock(&self.relay().pins).len() as u32,
            last_error: lock(&self.relay().last_error).clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sender_stamp_names_the_sender_connection() {
        let m = "Message from 🤖 Ada (@ada): can you check the build?";
        assert_eq!(qualify_stamp(m, "ada", "mac-mini"), "Message from 🤖 Ada (@ada@mac-mini): can you check the build?");
        assert_eq!(qualify_stamp("hello", "ada", "mac"), "hello");
        assert_eq!(qualify_stamp(m, "ada", "has space"), m, "a connection that is not a handle is left alone");
        assert_eq!(qualify_stamp("Message from 🤖 A (@x) (@ada): hi", "ada", "c"), "Message from 🤖 A (@x) (@ada@c): hi");
    }

    #[test]
    fn handles_follow_the_owner_rule() {
        assert!(relay_handle("ada-2") && !relay_handle("-ada") && !relay_handle(&"a".repeat(65)));
        assert_eq!(bot_handle("default", false), "hermes");
        assert_eq!(bot_handle("default", true), "default");
    }

    #[test]
    fn only_a_terminal_receipt_is_answered() {
        let ok = |v: Value| delivery_answer("d1", Ok(v));
        assert_eq!(ok(json!({"delivery_id": "d1", "status": "settled", "reply": "pong"})), Some(json!({"id": "d1", "reply": "pong"})));
        assert_eq!(ok(json!({"delivery_id": "d1", "status": "queued"})), None);
        assert_eq!(ok(json!({"delivery_id": "d2", "status": "settled"})), None, "another delivery's receipt");
        assert_eq!(ok(json!({"delivery_id": "d1", "status": "failed"})), None, "failed without an admission or refusal");
        assert!(ok(json!({"delivery_id": "d1", "status": "failed", "refused": true, "error": "busy"})).is_some());
        let refused = |reason: &str| delivery_answer("d1", Err(Failure::Rpc { code: 4001, message: reason.into(), data: Some(json!({"reason": reason})) }));
        assert_eq!(refused("runtime_unavailable"), None);
        assert_eq!(refused("profile_mismatch").unwrap()["reason"], "profile_mismatch");
        assert_eq!(delivery_answer("d1", Err(Failure::Other(crate::error::HermesError::NotConnected))), None);
    }

    #[test]
    fn retain_gateways_purges_pins_cleared_and_last_sync_even_when_bound_is_empty() {
        let state = RelayState::default();
        lock(&state.pins).insert(
            "p-removed".into(),
            Pin {
                envelope: json!({"id": "p-removed", "target_connection": "b", "target_profile": "work"}),
                sender: ("a".into(), "default".into()),
            },
        );
        lock(&state.pins).insert(
            "p-kept".into(),
            Pin {
                envelope: json!({"id": "p-kept", "target_connection": "c", "target_profile": "work"}),
                sender: ("b".into(), "default".into()),
            },
        );
        lock(&state.cleared).insert(("a".into(), "default".into()));
        lock(&state.cleared).insert(("b".into(), "default".into()));
        *lock(&state.last_sync) = Some((
            Instant::now(),
            vec![("a".into(), "default".into()), ("b".into(), "default".into())],
        ));

        // Temporary drop_gateway leaves pins intact for reconnect retry while clearing roster state.
        state.drop_gateway("a");
        assert!(lock(&state.pins).contains_key("p-removed"));
        assert!(!lock(&state.cleared).contains(&("a".into(), "default".into())));
        assert!(lock(&state.last_sync).is_none());

        // Re-populate cleared and last_sync referencing `a`, with `bound` still empty.
        lock(&state.cleared).insert(("a".into(), "default".into()));
        *lock(&state.last_sync) = Some((
            Instant::now(),
            vec![("a".into(), "default".into()), ("b".into(), "default".into())],
        ));

        // Permanent removal via retain_gateways purges `a`'s pins, `cleared`, and `last_sync`,
        // while keeping `b`'s state untouched.
        state.retain_gateways(|gid| gid != "a");
        assert!(!lock(&state.pins).contains_key("p-removed"));
        assert!(lock(&state.pins).contains_key("p-kept"));
        assert!(!lock(&state.cleared).contains(&("a".into(), "default".into())));
        assert!(lock(&state.cleared).contains(&("b".into(), "default".into())));
        assert!(lock(&state.last_sync).is_none());
    }

    #[tokio::test]
    async fn relay_deliver_validates_sender_route_and_stale_snapshot_before_dispatch() {
        let manager = crate::manager::MultiGatewayManager::in_memory();
        let mut gw_a = crate::models::GatewayConfig {
            id: "a".into(),
            name: "A".into(),
            endpoint: "ws://127.0.0.1:9/api/ws".into(),
            auth_token: Some("tkt".into()),
            has_auth_token: true,
            token_unreadable_reason: None,
            operator_name: "ops".into(),
            is_active: true,
            mode: "remote".into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: "session_token".into(),
            runs_on_this_mac: false,
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        };
        manager.add_gateway(gw_a.clone()).unwrap();
        let client = HermesClient::new(manager.clone());
        let pin = Pin {
            envelope: json!({
                "id": "d-stale",
                "from_profile": "default",
                "from_handle": "hermes",
                "target_connection": "b",
                "target_profile": "work",
                "message": "queued work"
            }),
            sender: ("a".into(), "default".into()),
        };
        lock(&client.relay().pins).insert("d-stale".into(), pin.clone());

        // 1. Gateway `a` still registered, but sender route missing (temporary disconnect):
        // returns false WITHOUT dispatching and keeps the pin for reconnect retry.
        let empty_routes = HashMap::new();
        assert!(!client.relay_deliver("d-stale", &pin, &empty_routes).await);
        assert!(lock(&client.relay().pins).contains_key("d-stale"));

        // 2. Gateway `a` permanently removed, while a stale pass snapshot still holds a route
        // entry for `("a", "default")`: purges the pin and returns false BEFORE dispatching.
        let (_, policy) = client.relay_dial_parts("a").unwrap();
        gw_a.id = "a".into();
        let stale_conn = Connection::new_bound(
            gw_a,
            policy,
            Arc::new(RwLock::new(None)),
            manager.clone(),
            "default".into(),
        );
        let mut stale_routes = HashMap::new();
        stale_routes.insert(("a".into(), "default".into()), stale_conn);
        manager.remove_gateway("a".into()).unwrap();

        assert!(!client.relay_deliver("d-stale", &pin, &stale_routes).await);
        assert!(lock(&client.relay().pins).is_empty());
        assert_eq!(client.relay_bound_count("a"), 0);
    }
}
