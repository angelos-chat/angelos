//! One gateway's canonical connection: the socket and its lifecycle (readiness, heartbeat,
//! jittered auto-reconnect), per-session replay cursors, attach-before-control, and prompt
//! delivery. A [`crate::client::HermesClient`] keeps one of these per configured gateway, so
//! several gateways — and several sessions on each — stream at once.
//!
//! Mirrors Hermes Desktop's `HermesGateway` (`apps/desktop/src/api/client.ts`) over the shared
//! `JsonRpcGatewayClient` (`apps/shared/src/json-rpc-gateway.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::canonical::{session_key, CanonicalState, EventEffect, Params, ATTACH_REQUIRED, REVISION_REQUIRED};
use crate::error::{HermesError, Result};
use crate::events;
use crate::manager::PauseToken;
use crate::models::{ConnectionPolicy, ConnectionStatus, GatewayConfig, SessionEvent};
use crate::p2p::transport::{core_log, CloseGatewayReason};
use crate::protocol::{
    self, GatewayEvent, IncomingFrame, JsonRpcRequest, JsonRpcResponse, RequestId, CANONICAL_REFUSAL,
};
use crate::replay::{DeferredQueue, Live, ReplayState};

/// Receives everything the core learns from the gateways. Called from background tasks;
/// implementations hop to their UI thread themselves and must not block.
#[uniffi::export(callback_interface)]
pub trait GatewayListener: Send + Sync {
    fn on_connection_state(&self, gateway_id: String, status: ConnectionStatus);
    /// A session's stream, already deduplicated and ordered (replay included).
    fn on_session_event(&self, gateway_id: String, session_id: String, event: SessionEvent);
    /// Session-less events: `sessions.changed`, `skin.changed`, `cron.changed`, …
    fn on_gateway_event(&self, gateway_id: String, event_type: String, payload_json: String);
}

pub(crate) type SharedListener = Arc<RwLock<Option<Arc<dyn GatewayListener>>>>;

/// How to (re)dial this gateway. Re-resolved on every attempt: a control-socket ticket is
/// one-use and lives 30 seconds.
#[derive(Clone)]
pub(crate) enum DialPlan {
    Direct,
    Tunneled { local_port: u16, control_port: Option<u16> },
    Ssh(Arc<crate::ssh_client::Route>),
    P2p(Arc<crate::p2p::P2pHub>),
}

/// How REST requests authenticate, learned at dial time.
#[derive(Debug, Clone)]
pub(crate) enum HttpAuth {
    None,
    /// `X-Hermes-Session-Token` (a token-mode gateway's credential, or a served dashboard token).
    SessionToken(String),
    /// Mint a `native-http` ticket on the control socket for every request.
    ControlTicket { control_port: u16 },
    /// The P2P sidecar authenticates the device keypair over Noise and mints per-request tickets upstream.
    P2pProxy,
    /// Password sign-in bearer session (`Authorization: Bearer <access_token>` with single-flight refresh).
    Bearer(crate::native_auth::BearerAuth),
}

#[derive(Clone)]
pub(crate) struct HttpTarget {
    pub base: Url,
    pub auth: HttpAuth,
    pub pinned_ca_pem: Option<String>,
    pub ssh: Option<crate::ssh_client::Endpoint>,
    pub p2p: Option<Arc<crate::p2p::endpoint::P2pEndpoint>>,
    pub cancel: watch::Receiver<bool>,
}

impl HttpTarget {
    fn new(
        base: Url,
        auth: HttpAuth,
        pinned_ca_pem: Option<String>,
        ssh: Option<crate::ssh_client::Endpoint>,
        p2p: Option<Arc<crate::p2p::endpoint::P2pEndpoint>>,
    ) -> Self {
        let (_, cancel) = watch::channel(false);
        Self { base, auth, pinned_ca_pem, ssh, p2p, cancel }
    }
}

/// A request's failure, keeping the owner's refusal data for the canonical fences.
#[derive(Debug)]
pub(crate) enum Failure {
    Rpc { code: i64, message: String, data: Option<Value> },
    Other(HermesError),
}

impl Failure {
    fn data(&self) -> Option<&Value> {
        match self {
            Failure::Rpc { data, .. } => data.as_ref(),
            Failure::Other(_) => None,
        }
    }
}

impl From<Failure> for HermesError {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Rpc { code, message, data } => {
                match data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str) {
                    Some(reason) if code == CANONICAL_REFUSAL || code >= 4000 => {
                        // The check that fired, when the owner named it (`_refusal_data`'s `detail`,
                        // e.g. "Run `hermes backup --quick` in a terminal."), says more than the code.
                        let detail = data.as_ref().and_then(|d| d.get("detail")).and_then(Value::as_str)
                            .map(str::trim).filter(|d| !d.is_empty());
                        HermesError::Refused { reason: reason.to_owned(), message: detail.map_or(message, str::to_owned) }
                    }
                    _ => HermesError::Rpc { code, message },
                }
            }
            Failure::Other(e) => e,
        }
    }
}

type Pending = Mutex<HashMap<String, oneshot::Sender<std::result::Result<Value, Failure>>>>;

/// Readiness of a socket: `gateway.ready` seen, or the socket closed first.
#[derive(Debug, Clone)]
enum Readiness {
    Pending,
    Ready,
    Closed,
}

/// One open socket.
struct Transport {
    generation: u64,
    dial_epoch: u64,
    pause_gen: PauseToken,
    outbound: mpsc::UnboundedSender<Message>,
    /// Pending replies. Its lock also orders `closed` against `established` and new requests.
    pending: Pending,
    closed: AtomicBool,
    /// Set when this side closes it on purpose (disconnect, replacement): no reconnect.
    closing: AtomicBool,
    /// The dial finished (ready, restored, reported Connected). Only an established socket's
    /// loss starts a reconnect loop; a dial that loses its socket earlier fails by itself.
    established: AtomicBool,
    last_inbound: Mutex<Instant>,
    opened_at: Instant,
    ready: watch::Sender<Readiness>,
    /// The reader and writer tasks, aborted when the socket ends (a dead peer never wakes them).
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    runtime: tokio::runtime::Handle,
}

/// How long a socket closed on purpose may take to say goodbye before its tasks are aborted.
const CLOSE_GRACE: Duration = Duration::from_secs(2);
/// P2P dials on mobile CGNAT may wait behind a queued dial or HyperDHT's 20 s random-punch
/// cooldown before the ~35 s random-punch window completes.
const P2P_DIAL_TIMEOUT: Duration = Duration::from_secs(60);
const P2P_BACKGROUND_DIAL_TIMEOUT: Duration = Duration::from_secs(90);

impl Transport {
    fn send_json(&self, value: &impl serde::Serialize) -> Result<()> {
        let text = serde_json::to_string(value).map_err(|e| HermesError::Unavailable {
            message: format!("request could not be serialized before sending: {e}"),
        })?;
        self.outbound.send(Message::Text(text)).map_err(|_| HermesError::NotConnected)
    }

    fn close(&self, on_purpose: bool) {
        if on_purpose {
            self.closing.store(true, Ordering::SeqCst);
        }
        let _ = self.outbound.send(Message::Close(None));
    }

    fn abort_tasks(&self) {
        for task in self.tasks.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            task.abort();
        }
    }

    /// Mark the socket closed and fail every waiting request, under the pending lock (so a
    /// request racing the close is either failed here or sees `closed` when it registers).
    /// `None` when the socket had already ended; else whether it was established.
    fn end(&self, message: &str) -> Option<bool> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // The reader, the heartbeat and a purposeful close may all end a socket; only the first counts.
        if self.closed.swap(true, Ordering::SeqCst) {
            return None;
        }
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(Failure::Other(HermesError::Connection { message: message.to_owned() })));
        }
        Some(self.established.load(Ordering::SeqCst))
    }

    /// Close on purpose. Waiting requests fail now: nothing this side still wants can arrive on
    /// a socket it is closing, and a silent peer would leave them waiting out their timeouts
    /// (1 800 s for `prompt.submit`). The close frame gets a grace to be answered; then the
    /// reader and writer are aborted.
    fn retire(self: &Arc<Self>) {
        self.close(true);
        if self.end("connection closed").is_some() {
            self.ready.send_replace(Readiness::Closed);
        }
        let this = self.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(CLOSE_GRACE).await;
            this.abort_tasks();
        });
    }
}

/// A server→client request the UI may answer (a batch clarify, a legacy approval, sudo, secret).
#[derive(Debug, Clone)]
struct ServerRequest {
    generation: u64,
    method: String,
}

#[derive(Clone)]
struct DeliveredPrompt {
    session_id: String,
    profile: Option<String>,
    is_approval: bool,
    generation: Option<i64>,
    /// The approval / clarify card as the app was given it, in the order it arrived: a history
    /// read replaces the app's rows, so the snapshot hands the waiting ones back (`open_prompts`).
    card: Option<(u64, SessionEvent)>,
}

/// An approval / sudo / secret card shown on this socket generation, so a legacy sidecar's
/// `approval.cancelled` can find it: the card id is the prompt or JSON-RPC id, while the broadcast
/// names the approval queue's `request_id` (`ApprovalRequestParams.request_id`).
struct PromptCard {
    session_id: String,
    approval: bool,
    request_id: Option<String>,
}

/// A failed dial; `fatal` stops the reconnect ladder (refused credential, bad configuration).
/// `slow_backoff` slows the reconnect ladder (e.g. P2P peer rejected / unpaired, N9).
/// `min_retry_delay_ms` enforces a floor on the next reconnect delay (e.g. HyperDHT's 20 s
/// `randomPunchInterval` on mobile CGNAT).
/// `suspended` pauses the reconnect ladder until `P2pHub::resume()` without growing backoff.
pub(crate) struct DialError {
    pub error: HermesError,
    pub fatal: bool,
    pub slow_backoff: bool,
    pub min_retry_delay_ms: Option<u64>,
    pub suspended: bool,
}

impl DialError {
    fn new(error: HermesError, fatal: bool) -> Self {
        Self {
            error,
            fatal,
            slow_backoff: false,
            min_retry_delay_ms: None,
            suspended: false,
        }
    }
}

pub(crate) struct Connection {
    pub gateway_id: String,
    pub(crate) ssh_scope: Option<Arc<crate::ssh_client::Scope>>,
    retired: AtomicBool,
    gateway: RwLock<GatewayConfig>,
    policy: Arc<RwLock<ConnectionPolicy>>,
    listener: SharedListener,
    dial: Mutex<Option<DialPlan>>,
    /// Bumped by every `connect` / `disconnect`: a reconnect loop of an older epoch stops.
    dial_epoch: AtomicU64,
    attempt: AtomicU32,
    transport: Mutex<Option<Arc<Transport>>>,
    generation: AtomicU64,
    status: Mutex<ConnectionStatus>,
    http: Mutex<Option<HttpTarget>>,
    http_cancel: Mutex<watch::Sender<bool>>,
    canonical: Mutex<CanonicalState>,
    /// Which running prompts another app sent (`OtherClientPrompt`).
    authors: Mutex<crate::authors::Authors>,
    /// Held while gating and delivering a frame, so live and replayed frames stay in order.
    replay: Mutex<ReplayState>,
    /// Session keys attached (resumed) over the current socket.
    attached: Mutex<HashSet<String>>,
    /// Sessions the app opened (sid → route profile); re-attached after a reconnect.
    subscribed: Mutex<HashMap<String, Option<String>>>,
    /// sid → the `subscription_id` of this socket's attachment (for `session.detach`).
    subscriptions: Mutex<HashMap<String, String>>,
    /// sid → its route profile, for events (which carry no profile).
    routes: Mutex<HashMap<String, String>>,
    /// sid → how many times the app closed it. An attach whose reply comes back after a close it
    /// did not know about is stale: it is not adopted, and its subscription is released.
    closes: Mutex<HashMap<String, u64>>,
    /// sid → attaches (`session.resume`) in flight.
    attaching: Mutex<HashMap<String, u32>>,
    /// Sessions the app itself opened (`resume` / `create`), as opposed to attached only for an
    /// edit: the owner gives one actor the same subscription on every attach, so an edit may
    /// release its attachment only while no tab shares it.
    app_open: Mutex<HashSet<String>>,
    /// sid → edits in flight that may have attached it (`begin_edit` / `end_edit`).
    editing: Mutex<HashMap<String, u32>>,
    /// Prompts delivered on this socket, keyed by prompt id.
    delivered: Mutex<HashMap<String, DeliveredPrompt>>,
    server_requests: Mutex<HashMap<String, ServerRequest>>,
    /// Card id → approval / sudo / secret card, for `approval.cancelled`.
    prompt_cards: Mutex<HashMap<String, PromptCard>>,
    /// sid → sudo / secret request ids shown to the app, across sockets: a snapshot
    /// whose `open_requests` no longer lists one withdraws its card (the old socket's
    /// `request.cancel` may never have arrived: a replay gap, a gateway restart).
    shown_requests: Mutex<HashMap<String, HashSet<String>>>,
    clarify_batch: AtomicBool,
    /// Arrival order of the cards kept in `delivered`.
    card_order: AtomicU64,
    next_id: AtomicU64,
    /// A relay socket's profile (Batch 7): its control-socket ticket is minted for this profile,
    /// so the socket's home is that bot's (`gateway/run_api.py`: the ticket names the served
    /// profile the connection binds to). `None`: the gateway's own home.
    bound_profile: Option<String>,
    /// Set at dial when the socket rides a control-socket ticket: the gateway's identity and the
    /// `profile_id` the ticket was minted for. Such a ticket acts for that profile only (the
    /// owner refuses another profile's requests: `session_listing.py` `stored_picker_sessions`,
    /// `actor.profile_id != authority.profile_id` → `profile_mismatch`).
    ticket_scope: Mutex<Option<(crate::gateway_control::GatewayIdentity, String)>>,
    /// Woken by `bot_relay.outbox.pending` and by `gateway.ready` (the relay drains then).
    relay_wake: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// Registry that owns this connection's credentials (outside the `gateway` snapshot).
    manager: Arc<crate::manager::MultiGatewayManager>,
    /// Woken by `app_foregrounded` / `network_changed` to skip any pending reconnect backoff.
    wake_reconnect: Arc<tokio::sync::Notify>,
}

/// A route profile as the `profile` param. `default` rides too: a gateway launched in a named
/// profile reads an omitted one as its own (`session_controls.py` `_sibling_for`), and strips it
/// for its own home (`_PROFILE_IMPLICIT`).
fn route_value(profile: &Option<String>) -> Option<Value> {
    profile.as_ref().filter(|p| !p.is_empty()).map(|p| json!(p))
}

/// The id a `prompt.submit` goes out under.
fn submission_id(prepared: &Params) -> Option<&str> {
    prepared.get("submission_id").or_else(|| prepared.get("input_id")).and_then(Value::as_str)
}

impl Connection {
    pub fn new(
        gateway: GatewayConfig,
        policy: Arc<RwLock<ConnectionPolicy>>,
        listener: SharedListener,
        manager: Arc<crate::manager::MultiGatewayManager>,
    ) -> Arc<Self> {
        Self::new_scoped(gateway, policy, listener, manager, None)
    }

    pub(crate) fn new_scoped(
        gateway: GatewayConfig, policy: Arc<RwLock<ConnectionPolicy>>, listener: SharedListener,
        manager: Arc<crate::manager::MultiGatewayManager>, ssh_scope: Option<Arc<crate::ssh_client::Scope>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            gateway_id: gateway.id.clone(),
            ssh_scope,
            retired: AtomicBool::new(false),
            gateway: RwLock::new(gateway),
            policy,
            listener,
            dial: Mutex::new(None),
            dial_epoch: AtomicU64::new(0),
            attempt: AtomicU32::new(0),
            transport: Mutex::new(None),
            generation: AtomicU64::new(0),
            status: Mutex::new(ConnectionStatus::Disconnected),
            http: Mutex::new(None),
            http_cancel: Mutex::new(watch::channel(false).0),
            canonical: Mutex::default(),
            authors: Mutex::default(),
            replay: Mutex::default(),
            attached: Mutex::default(),
            subscribed: Mutex::default(),
            subscriptions: Mutex::default(),
            routes: Mutex::default(),
            closes: Mutex::default(),
            attaching: Mutex::default(),
            app_open: Mutex::default(),
            editing: Mutex::default(),
            delivered: Mutex::default(),
            server_requests: Mutex::default(),
            prompt_cards: Mutex::default(),
            shown_requests: Mutex::default(),
            clarify_batch: AtomicBool::new(false),
            card_order: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            bound_profile: None,
            ticket_scope: Mutex::new(None),
            relay_wake: Mutex::new(None),
            manager,
            wake_reconnect: Arc::new(tokio::sync::Notify::new()),
        })
    }

    /// A socket bound to `profile` (a relay route): only a control-socket ticket can bind one.
    pub(crate) fn new_bound(
        gateway: GatewayConfig,
        policy: Arc<RwLock<ConnectionPolicy>>,
        listener: SharedListener,
        manager: Arc<crate::manager::MultiGatewayManager>,
        profile: String,
    ) -> Arc<Self> {
        let mut connection = Arc::into_inner(Self::new(gateway, policy, listener, manager))
            .expect("a fresh connection has one owner");
        connection.bound_profile = Some(profile);
        Arc::new(connection)
    }

    /// How this connection dials (set by `connect`).
    pub(crate) fn dial_plan(&self) -> Option<DialPlan> {
        self.dial.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Bumped by every explicit `connect` / `disconnect` (not by the reconnect loop).
    pub(crate) fn dial_epoch(&self) -> u64 {
        self.dial_epoch.load(Ordering::SeqCst)
    }

    /// The socket rides a control-socket ticket, which acts for one profile only.
    pub(crate) fn rides_tickets(&self) -> bool {
        self.ticket_scope.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The profile a request naming `profile` needs a socket of its own for: `Some(name)` when
    /// this socket rides a control-socket ticket minted for another served profile. `None` when
    /// this socket's credential covers it: its own profile, an unnamed request, a bound socket,
    /// or a credential that reaches every profile (a P2P device key, a configured token). A
    /// profile the gateway does not serve is `Unavailable`, as its REST grants are.
    pub(crate) fn foreign_profile(&self, profile: Option<&str>) -> Result<Option<String>> {
        let Some(name) = profile.map(str::trim).filter(|p| !p.is_empty()) else { return Ok(None) };
        if self.bound_profile.is_some() {
            return Ok(None);
        }
        let scope = self.ticket_scope.lock().unwrap_or_else(|e| e.into_inner());
        let Some((identity, own)) = scope.as_ref() else { return Ok(None) };
        Ok((identity.profile_id_for(Some(name))? != *own).then(|| name.to_owned()))
    }

    /// How a socket bound to `profile` dials beside this one: the same forwards (its own ticket
    /// is minted on the same control socket), or an SSH route riding this route's session.
    pub(crate) fn bound_plan(&self, profile: &str) -> Result<DialPlan> {
        match self.dial_plan() {
            Some(plan @ DialPlan::Tunneled { control_port: Some(_), .. }) => Ok(plan),
            Some(DialPlan::Ssh(route)) if self.rides_tickets() => Ok(DialPlan::Ssh(route.sibling(profile)?)),
            _ => Err(HermesError::NotConnected),
        }
    }

    /// Record that this dial's ticket was minted for `profile` (`None`: the launch home).
    fn set_ticket_scope_for(&self, identity: crate::gateway_control::GatewayIdentity, profile: Option<&str>) {
        let scope = identity.profile_id_for(profile).ok().map(|id| (identity, id));
        *self.ticket_scope.lock().unwrap_or_else(|e| e.into_inner()) = scope;
    }

    /// This dial rides no control-socket ticket.
    fn clear_ticket_scope(&self) {
        *self.ticket_scope.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Ask the control socket again which profiles the gateway serves (one created or renamed
    /// since the dial), keeping the profile this socket's ticket was minted for.
    pub(crate) async fn refresh_ticket_identity(&self) -> Result<()> {
        if !self.rides_tickets() {
            return Ok(());
        }
        let identity = match self.dial_plan() {
            Some(DialPlan::Tunneled { control_port: Some(port), .. }) => crate::gateway_control::gateway_identify(port).await?,
            Some(DialPlan::Ssh(_)) => {
                let control = self.http_target().and_then(|t| t.ssh).and_then(|e| e.control).ok_or(HermesError::NotConnected)?;
                control.identify().await?.0
            }
            _ => return Ok(()),
        };
        if let Some((current, _)) = self.ticket_scope.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            *current = identity;
        }
        Ok(())
    }

    pub(crate) fn set_relay_wake(&self, wake: Arc<tokio::sync::Notify>) {
        *self.relay_wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake);
    }

    fn wake_relay(&self) {
        if let Some(wake) = self.relay_wake.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            wake.notify_one();
        }
    }

    fn policy(&self) -> ConnectionPolicy {
        self.policy.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn gateway(&self) -> GatewayConfig {
        self.gateway.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn status(&self) -> ConnectionStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn http_target(&self) -> Option<HttpTarget> {
        self.http.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn transport_generation(&self) -> Option<u64> {
        self.transport
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|t| !t.closed.load(Ordering::SeqCst))
            .map(|t| t.generation)
    }

    fn take_http(&self) -> Option<HttpTarget> {
        let taken = self.http.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut cancel = self.http_cancel.lock().unwrap_or_else(|e| e.into_inner());
        let _ = cancel.send(true);
        *cancel = watch::channel(false).0;
        taken
    }

    fn listener(&self) -> Option<Arc<dyn GatewayListener>> {
        self.listener.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn update_status_locked(&self, status: ConnectionStatus) -> Option<ConnectionStatus> {
        let mut current = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if self.retired.load(Ordering::SeqCst) || *current == status {
            return None;
        }
        *current = status.clone();
        Some(status)
    }

    fn notify_status(&self, pause_gen: Option<&PauseToken>, notify: Option<ConnectionStatus>) {
        // A bound socket rides beside the gateway's own: the gateway's state is that socket's.
        if self.bound_profile.is_some() {
            return;
        }
        if let Some(next) = notify {
            if pause_gen.is_none_or(|g| self.manager.check_pause_generation(&self.gateway_id, g).is_ok()) {
                if let Some(listener) = self.listener() {
                    listener.on_connection_state(self.gateway_id.clone(), next);
                }
            }
        }
    }

    /// Update status atomically with `self.dial` only while `epoch` and `pause_gen` still hold,
    /// preventing a late dial/reconnect write from overwriting a Paused/Disconnected gateway.
    fn set_status_for_epoch(&self, epoch: u64, pause_gen: &PauseToken, status: ConnectionStatus) -> bool {
        let notify = {
            let _dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.retired.load(Ordering::SeqCst)
                || self.dial_epoch.load(Ordering::SeqCst) != epoch
                || self.manager.check_pause_generation(&self.gateway_id, pause_gen).is_err()
            {
                return false;
            }
            self.update_status_locked(status)
        };
        self.notify_status(Some(pause_gen), notify);
        true
    }

    fn emit(&self, session_id: &str, event: SessionEvent) {
        if self.retired.load(Ordering::SeqCst) || self.manager.is_gateway_paused(&self.gateway_id) {
            return;
        }
        if let Some(listener) = self.listener() {
            listener.on_session_event(self.gateway_id.clone(), session_id.to_owned(), event);
        }
    }

    fn open_transport(&self) -> Result<Arc<Transport>> {
        self.transport
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|t| !t.closed.load(Ordering::SeqCst))
            .ok_or(HermesError::NotConnected)
    }

    pub fn is_open(&self) -> bool {
        self.open_transport().is_ok() && matches!(self.status(), ConnectionStatus::Connected)
    }

    // MARK: - Lifecycle

    /// Dial with `plan`, replacing any socket and cancelling a pending reconnect.
    pub async fn connect(self: &Arc<Self>, gateway: GatewayConfig, plan: DialPlan) -> Result<()> {
        self.connect_with(gateway, plan, false).await
    }

    /// `connect`; with `keep_trying`, a first dial that fails for a reason that may pass (a
    /// timeout, a lost path, a busy server) hands over to the reconnect loop, as a dropped socket
    /// does, and still returns the error.
    pub async fn connect_with(self: &Arc<Self>, gateway: GatewayConfig, plan: DialPlan, keep_trying: bool) -> Result<()> {
        let (epoch, pause_gen) = self.begin_connect(gateway, plan)?;
        self.finish_connect(epoch, pause_gen, keep_trying).await
    }

    fn begin_connect(&self, gateway: GatewayConfig, plan: DialPlan) -> Result<(u64, PauseToken)> {
        let (epoch, pause_gen, notify) = {
            let mut dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.retired.load(Ordering::SeqCst) {
                return Err(HermesError::NotConnected);
            }
            let pause_gen = self.manager.pause_token(&self.gateway_id)?;
            let builtin = matches!(plan, DialPlan::Ssh(_));
            let previous = dial.replace(plan);
            if let Some(DialPlan::Ssh(route)) = &previous {
                route.cancel();
            }
            if let Some(DialPlan::P2p(hub)) = &previous {
                hub.close_gateway_streams_with_reason(&self.gateway_id, CloseGatewayReason::Reconnect);
            }
            if let Some(DialPlan::P2p(hub)) = dial.as_ref() {
                core_log!(hub, Some(&self.gateway_id), "conn_connect", "reason" => if previous.is_some() { "reconnect" } else { "initial" });
            }
            if builtin || matches!(previous, Some(DialPlan::Ssh(_) | DialPlan::P2p(_))) {
                self.retire_ssh_transport();
            }
            *self.gateway.write().unwrap_or_else(|e| e.into_inner()) = gateway;
            self.attempt.store(0, Ordering::SeqCst);
            let epoch = self.dial_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            let notify = self.update_status_locked(ConnectionStatus::Connecting);
            (epoch, pause_gen, notify)
        };
        self.notify_status(Some(&pause_gen), notify);
        Ok((epoch, pause_gen))
    }

    pub(crate) fn retire_for_scope_change(&self) {
        self.teardown_connection(CloseGatewayReason::ScopeChange, true, None, None);
    }

    pub(crate) fn disconnect_and_retire(&self) {
        self.teardown_connection(CloseGatewayReason::Disconnect, true, Some(ConnectionStatus::Disconnected), None);
    }

    fn retire_ssh_transport(&self) {
        let _ = self.take_http();
        if let Some(transport) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).take() {
            transport.retire();
        }
    }

    pub(crate) async fn connect_ssh(
        self: &Arc<Self>, gateway: GatewayConfig, route: Arc<crate::ssh_client::Route>, answers: crate::SshAnswers,
    ) -> Result<crate::SshConnectOutcome> {
        let (epoch, pause_gen) = self.begin_connect(gateway, DialPlan::Ssh(route.clone()))?;
        // Dropping the foreground future (including UniFFI cancellation) closes its SSH session.
        struct Attempt<'a> {
            connection: &'a Connection,
            epoch: u64,
            armed: bool,
        }
        impl Drop for Attempt<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.connection.clear_ssh_attempt(self.epoch, true);
                }
            }
        }
        let mut attempt = Attempt { connection: self, epoch, armed: true };
        let established = tokio::select! {
            biased;
            _ = self.manager.wait_for_pause(&self.gateway_id, &pause_gen) => {
                route.cancel();
                Err(crate::error::gateway_paused_error())
            }
            res = route.establish(answers) => res,
        };
        let result = if self.manager.check_pause_generation(&self.gateway_id, &pause_gen).is_err() {
            route.cancel();
            Err(crate::error::gateway_paused_error())
        } else {
            match established {
                Ok(crate::ssh_client::EstablishOutcome::Session(_)) => {
                    self.finish_connect(epoch, pause_gen, false).await.map(|()| crate::SshConnectOutcome::Connected)
                }
                Ok(crate::ssh_client::EstablishOutcome::NeedsAnswer(answer)) => {
                    self.set_status_for_epoch(epoch, &pause_gen, ConnectionStatus::Disconnected);
                    Ok(answer)
                }
                Ok(crate::ssh_client::EstablishOutcome::AuthRefused(message)) => {
                    let error = crate::ssh_client::failure(&message);
                    self.set_status_for_epoch(epoch, &pause_gen, ConnectionStatus::Failed { message: error.to_string() });
                    Err(error)
                }
                Err(error) => {
                    self.set_status_for_epoch(epoch, &pause_gen, ConnectionStatus::Failed { message: error.to_string() });
                    Err(error)
                }
            }
        };
        attempt.armed = false;
        if !matches!(result, Ok(crate::SshConnectOutcome::Connected)) {
            self.clear_ssh_attempt(epoch, false);
        }
        result
    }

    fn clear_ssh_attempt(&self, epoch: u64, set_disconnected: bool) {
        let notify = {
            let mut dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.dial_epoch.load(Ordering::SeqCst) != epoch { return; }
            if let Some(DialPlan::Ssh(route)) = dial.take() { route.cancel(); }
            self.dial_epoch.fetch_add(1, Ordering::SeqCst);
            self.retire_ssh_transport();
            set_disconnected.then(|| self.update_status_locked(ConnectionStatus::Disconnected)).flatten()
        };
        self.notify_status(None, notify);
    }

    fn handle_paused_dial_error(&self, epoch: u64, pause_gen: &PauseToken) -> bool {
        if self.manager.check_pause_generation(&self.gateway_id, pause_gen).is_ok() { return false; }
        let notify = {
            let _dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.retired.load(Ordering::SeqCst) || self.dial_epoch.load(Ordering::SeqCst) != epoch || !self.manager.is_gateway_paused(&self.gateway_id) {
                return true;
            }
            self.update_status_locked(ConnectionStatus::Disconnected)
        };
        self.notify_status(None, notify);
        true
    }

    /// Atomically verify attempt ownership under `self.dial` before closing P2P streams and setting `Failed`.
    fn fail_attempt_for_epoch(&self, epoch: u64, pause_gen: &PauseToken, reason: CloseGatewayReason, message: String, log: Option<(bool, bool, u64)>) {
        let notify = {
            let dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.retired.load(Ordering::SeqCst)
                || self.dial_epoch.load(Ordering::SeqCst) != epoch
                || self.manager.check_pause_generation(&self.gateway_id, pause_gen).is_err()
            { return; }
            if let Some(DialPlan::P2p(hub)) = dial.as_ref() {
                if let Some((fatal, slow, floor_ms)) = log {
                    core_log!(hub, Some(&self.gateway_id), "conn_dial_fail", "fatal" => fatal, "slow" => slow, "floor_ms" => floor_ms);
                }
                hub.close_gateway_streams_with_reason(&self.gateway_id, reason);
            }
            self.update_status_locked(ConnectionStatus::Failed { message })
        };
        self.notify_status(Some(pause_gen), notify);
    }

    async fn finish_connect(self: &Arc<Self>, epoch: u64, pause_gen: PauseToken, keep_trying: bool) -> Result<()> {
        match self.dial(epoch, &pause_gen, false).await {
            Ok(()) => Ok(()),
            Err(e) => {
                if self.handle_paused_dial_error(epoch, &pause_gen) {
                    return Err(crate::error::gateway_paused_error());
                }
                if e.suspended && self.policy().auto_reconnect {
                    if self.set_status_for_epoch(epoch, &pause_gen, ConnectionStatus::Reconnecting {
                        attempt: 0, delay_ms: 0, message: "Paused while app is in background.".into(),
                    }) {
                        let this = self.clone();
                        tokio::spawn(async move { this.reconnect_loop(epoch, pause_gen, String::new()).await; });
                    }
                } else if keep_trying && !e.fatal && !e.slow_backoff && self.policy().auto_reconnect {
                    // May pass: dial again with backoff, as after a drop. A refusal (an unpaired
                    // device, an incompatible server) still fails here, so its message shows.
                    let message = e.error.to_string();
                    if let Some(hub) = self.p2p_hub() {
                        core_log!(hub, Some(&self.gateway_id), "conn_dial_fail", "fatal" => false, "slow" => false, "floor_ms" => e.min_retry_delay_ms.unwrap_or(0), "keep_trying" => true);
                    }
                    self.attempt.store(1, Ordering::SeqCst);
                    if self.set_status_for_epoch(epoch, &pause_gen, ConnectionStatus::Reconnecting {
                        attempt: 1, delay_ms: 0, message: message.clone(),
                    }) {
                        let (this, floor) = (self.clone(), e.min_retry_delay_ms);
                        tokio::spawn(async move { this.reconnect_loop_from(epoch, pause_gen, message, floor).await; });
                    }
                } else {
                    self.fail_attempt_for_epoch(epoch, &pause_gen, CloseGatewayReason::DialFailed, dial_failure_message(&e.error),
                        Some((e.fatal, e.slow_backoff, e.min_retry_delay_ms.unwrap_or(0))));
                }
                Err(e.error)
            }
        }
    }

    fn p2p_hub(&self) -> Option<Arc<crate::p2p::P2pHub>> {
        let dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
        match dial.as_ref() {
            Some(DialPlan::P2p(hub)) => Some(hub.clone()),
            _ => None,
        }
    }

    /// Ping an open socket with a short deadline and redial a dead one at once (or wake a
    /// pending reconnect backoff). Called on `app_foregrounded` / `network_changed`.
    pub async fn check_liveness(self: &Arc<Self>) {
        let Ok(pause_gen) = self.manager.pause_token(&self.gateway_id) else {
            return;
        };
        // Skip P2P liveness checks and reconnect wakes while the P2P runtime is intentionally suspended.
        if let Some(hub) = self.p2p_hub() {
            if hub.is_suspended() {
                return;
            }
        }
        if matches!(self.status(), ConnectionStatus::Reconnecting { .. }) {
            self.wake_reconnect.notify_one();
            return;
        }
        let Ok(transport) = self.open_transport() else { return };
        if !self.is_open() {
            return;
        }
        const LIVENESS_PING_MS: u64 = 2_000;
        let deadline = self.policy().request_timeout_ms.min(LIVENESS_PING_MS).max(1);
        let failed = tokio::select! {
            biased;
            _ = self.manager.wait_for_pause(&self.gateway_id, &pause_gen) => return,
            res = self.send(&transport, "gateway.ping", json!({}), deadline) => res.is_err(),
        };
        if failed {
            if transport.closing.load(Ordering::SeqCst)
                || self.manager.check_pause_generation(&self.gateway_id, &pause_gen).is_err()
            {
                return;
            }
            tracing::warn!(gateway = %self.gateway_id, "liveness ping failed; redialling at once");
            if let Some(hub) = self.p2p_hub() {
                core_log!(hub, Some(&self.gateway_id), "conn_liveness_timeout", "deadline_ms" => deadline);
                hub.invalidate_routes(Some(&self.gateway_id), "liveness_failed");
            }
            transport.close(false);
            // Pass an empty reason when auto-reconnecting so the UI displays a calm "Reconnecting…"
            // instead of an alarming timeout string during foreground resume.
            self.transport_ended(&transport, String::new());
            self.wake_reconnect.notify_one();
        }
    }

    /// Close one gateway's socket and stop redialling it.
    pub fn disconnect(&self) {
        self.disconnect_with_reason(CloseGatewayReason::Disconnect);
    }

    pub(crate) fn disconnect_with_reason(&self, reason: CloseGatewayReason) -> bool {
        self.teardown_connection(reason, false, Some(ConnectionStatus::Disconnected), None)
    }

    pub(crate) fn expire_auth_for_epoch(&self, epoch: u64, message: String) {
        if !self.manager.is_gateway_paused(&self.gateway_id) {
            self.teardown_connection(CloseGatewayReason::Disconnect, false, Some(ConnectionStatus::Failed { message }), Some(epoch));
        }
    }

    fn teardown_connection(&self, reason: CloseGatewayReason, retire: bool, final_status: Option<ConnectionStatus>, expected_epoch: Option<u64>) -> bool {
        let (p2p_endpoint, mut closed_p2p, notify) = {
            let mut dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if expected_epoch.is_some_and(|e| self.retired.load(Ordering::SeqCst) || self.dial_epoch.load(Ordering::SeqCst) != e) {
                return false;
            }
            self.dial_epoch.fetch_add(1, Ordering::SeqCst);
            let old_http = self.take_http();
            let closed_p2p = match dial.take() {
                Some(DialPlan::Ssh(route)) => {
                    route.cancel();
                    false
                }
                Some(DialPlan::P2p(hub)) => {
                    if !retire {
                        core_log!(hub, Some(&self.gateway_id), "conn_disconnect", "reason" => reason.as_str());
                    }
                    hub.close_gateway_streams_with_reason(&self.gateway_id, reason);
                    true
                }
                _ => false,
            };
            if let Some(t) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).take() {
                t.retire();
            }
            let notify = final_status.and_then(|s| self.update_status_locked(s));
            if retire {
                self.retired.store(true, Ordering::SeqCst);
            }
            (old_http.and_then(|h| h.p2p), closed_p2p, notify)
        };
        if let Some(ep) = p2p_endpoint {
            ep.retire_previews();
            ep.clear_idle();
            if !closed_p2p {
                ep.hub.close_gateway_streams_with_reason(&self.gateway_id, reason);
                closed_p2p = true;
            }
        }
        self.wake_reconnect.notify_one();
        self.notify_status(None, notify);
        closed_p2p
    }

    async fn resolve_credential(&self) -> Option<String> {
        let (manager, gid) = (self.manager.clone(), self.gateway_id.clone());
        tokio::task::spawn_blocking(move || manager.resolve_gateway_credential(&gid))
            .await
            .ok()
            .flatten()
    }

    /// Resolve the plan into a URL and subprotocols, and the REST target beside it.
    async fn resolve(self: &Arc<Self>, plan: &DialPlan, pause_gen: &PauseToken, gw_epoch: u64, epoch: u64) -> std::result::Result<(Url, Option<String>, HttpTarget), DialError> {
        let gateway = self.gateway();
        let fatal = |error: HermesError| DialError::new(error, true);
        let retryable = |error: HermesError| DialError::new(error, false);
        let pinned_ca_pem = gateway.pinned_ca_pem.clone();
        // `ticket_scope` is replaced as each branch learns its credential, not cleared up front: the
        // socket being replaced still serves requests until the new one is installed.
        match plan {
            DialPlan::Direct => {
                self.clear_ticket_scope();
                if gateway.credential_is_password() {
                    let url = crate::native_auth::normalize_password_endpoint(&gateway.endpoint).map_err(fatal)?;
                    let base = crate::http::http_base(&url);
                    let bearer = crate::native_auth::BearerAuth::for_connection(
                        self.manager.clone(), gateway.id.clone(), gateway.name.clone(), base.clone(),
                        pinned_ca_pem.clone(), Arc::downgrade(self), epoch,
                    );
                    let timeout = Duration::from_secs(u64::from(crate::ssh::CONNECT_TIMEOUT_SECS));
                    let ticket = Box::pin(bearer.mint_ws_ticket(timeout)).await.map_err(|e| {
                        let is_fatal = matches!(e, HermesError::Refused { .. } | HermesError::InvalidConfig { .. } | HermesError::Storage { .. } | HermesError::Protocol { .. });
                        DialError::new(e, is_fatal)
                    })?;
                    let protocols = Some(crate::client::ticket_subprotocol(&ticket).map_err(fatal)?);
                    return Ok((url, protocols, HttpTarget::new(base, HttpAuth::Bearer(bearer), pinned_ca_pem, None, None)));
                }
                let mut url = crate::client::websocket_url(&gateway.endpoint).map_err(fatal)?;
                let base = crate::http::http_base(&url);
                let credential = self.resolve_credential().await;
                let (protocols, auth) = configured_credential(credential.as_deref(), gateway.credential_is_ticket(), &mut url)
                    .map_err(fatal)?;
                Ok((url, protocols, HttpTarget::new(base, auth, pinned_ca_pem, None, None)))
            }
            DialPlan::P2p(hub) => {
                self.clear_ticket_scope();
                let server_key = gateway.p2p_server_key.clone().ok_or_else(|| {
                    fatal(HermesError::InvalidConfig { message: "P2P gateway is missing p2p_server_key".into() })
                })?;
                let device_key_id = gateway.p2p_device_key_id.clone().ok_or_else(|| {
                    fatal(HermesError::InvalidConfig { message: "P2P gateway is missing p2p_device_key_id".into() })
                })?;
                let endpoint = crate::p2p::endpoint::P2pEndpoint::new(
                    gateway.id.clone(),
                    server_key,
                    device_key_id,
                    gateway.p2p_bootstrap.clone(),
                    hub.clone(),
                    self.manager.clone(),
                    pause_gen.clone(),
                    gw_epoch,
                );
                let url = Url::parse(crate::p2p::endpoint::P2P_INTERNAL_WS_URL).map_err(|e| fatal(HermesError::InvalidConfig { message: e.to_string() }))?;
                let base = Url::parse(crate::p2p::endpoint::P2P_INTERNAL_HTTP_BASE).map_err(|e| fatal(HermesError::InvalidConfig { message: e.to_string() }))?;
                // N3: WS offers `hermes-gateway-v1` only; the sidecar injects the upstream ticket.
                let protocols = Some(crate::protocol::GATEWAY_SUBPROTOCOL.to_owned());
                Ok((
                    url,
                    protocols,
                    HttpTarget::new(base, HttpAuth::P2pProxy, None, None, Some(endpoint)),
                ))
            }
            DialPlan::Ssh(route) => {
                tokio::select! {
                    biased;
                    _ = route.cancelled() => Err(fatal(HermesError::NotConnected)),
                    result = self.resolve_ssh(&gateway, route) => result,
                }
            }
            DialPlan::Tunneled { local_port, control_port } => {
                let mut url = crate::client::websocket_url(&crate::ssh::ssh_tunnel_endpoint(gateway.clone(), *local_port))
                    .map_err(fatal)?;
                let base = crate::http::http_base(&url);
                if let Some(control_port) = control_port {
                    let identity = crate::gateway_control::gateway_identify(*control_port).await.map_err(retryable)?;
                    let ticket = crate::gateway_control::session_ticket(*control_port, &identity, self.bound_profile.as_deref(), "interactive")
                        .await
                        .map_err(retryable)?;
                    self.set_ticket_scope_for(identity, self.bound_profile.as_deref());
                    let protocols = Some(crate::client::ticket_subprotocol(&ticket).map_err(fatal)?);
                    let http = HttpTarget::new(base, HttpAuth::ControlTicket { control_port: *control_port }, None, None, None);
                    return Ok((url, protocols, http));
                }
                self.clear_ticket_scope();
                match crate::client::served_session_token(*local_port, &crate::client::index_path(&url)).await {
                    Some(token) => {
                        url.query_pairs_mut().append_pair("token", &token);
                        Ok((url, None, HttpTarget::new(base, HttpAuth::SessionToken(token), None, None, None)))
                    }
                    None => {
                        let credential = self.resolve_credential().await;
                        let (protocols, auth) = configured_credential(credential.as_deref(), gateway.credential_is_ticket(), &mut url)
                            .map_err(fatal)?;
                        Ok((url, protocols, HttpTarget::new(base, auth, None, None, None)))
                    }
                }
            }
        }
    }

    async fn resolve_ssh(
        &self, gateway: &GatewayConfig, route: &Arc<crate::ssh_client::Route>,
    ) -> std::result::Result<(Url, Option<String>, HttpTarget), DialError> {
        use crate::gateway_control::ControlSocket;
        use crate::ssh_client::{failure, Endpoint};
        let fatal = |error| DialError::new(error, true);
        let retryable = |error| DialError::new(error, false);
        let session = match route.establish(crate::SshAnswers::default()).await.map_err(|error| DialError {
            fatal: !matches!(error, HermesError::Connection { .. } | HermesError::Timeout { .. }),
            error,
            slow_backoff: false,
            min_retry_delay_ms: None,
            suspended: false,
        })? {
            crate::ssh_client::EstablishOutcome::Session(session) => session,
            crate::ssh_client::EstablishOutcome::AuthRefused(message) => {
                return Err(fatal(failure(&message)));
            }
            crate::ssh_client::EstablishOutcome::NeedsAnswer(answer) => {
                return Err(fatal(failure(match answer {
                    crate::SshConnectOutcome::HostKeyChanged { .. } => "The SSH host key changed. Reconnect to review it.",
                    crate::SshConnectOutcome::HostKeyUnknown { .. } => "The SSH host key needs explicit verification.",
                    _ => "The SSH key needs its passphrase. Reconnect to unlock it.",
                })));
            }
        };
        let remote = session.discover().await.map_err(retryable)?;
        let control = remote.control_socket.map(|path| ControlSocket::Ssh { session: session.clone(), path });
        let mut url = crate::client::websocket_url(&gateway.endpoint)
            .map_err(|_| fatal(failure("The configured SSH API URL is invalid.")))?;
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return Err(fatal(failure("The configured SSH API URL cannot contain user information or a fragment.")));
        }
        if url.path() == "/" {
            url.set_path("/api/ws");
        }
        let (origin, identity) = match &control {
            Some(control) => {
                let (identity, origin) = control.identify().await.map_err(retryable)?;
                route.require_ticket_auth().map_err(fatal)?;
                self.manager.ssh_previews.reserve_discovered(identity.api_port).await;
                // A configured TLS endpoint cannot be downgraded by the discovered origin.
                if url.scheme() == "wss" && origin.scheme() != "https" {
                    return Err(fatal(failure("The identified SSH gateway does not offer the configured TLS.")));
                }
                (origin, Some(identity))
            }
            None => {
                route.check_dashboard_auth().map_err(retryable)?;
                let scheme = if url.scheme() == "wss" { "https" } else { "http" };
                let origin = Url::parse(&format!("{scheme}://127.0.0.1:{}", gateway.remote_port())).map_err(|_| fatal(failure("Invalid SSH API origin.")))?;
                (origin, None)
            }
        };
        if !origin.username().is_empty() || origin.password().is_some() || origin.path() != "/"
            || origin.query().is_some() || origin.fragment().is_some()
        {
            return Err(fatal(failure("The SSH gateway reported an unusable API origin.")));
        }
        let scheme = if origin.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| fatal(failure("Invalid SSH API scheme.")))?;
        url.set_host(origin.host_str()).map_err(|_| fatal(failure("Invalid SSH API address.")))?;
        let port = origin.port_or_known_default().ok_or_else(|| fatal(failure("Invalid SSH API port.")))?;
        url.set_port(Some(port)).map_err(|_| fatal(failure("Invalid SSH API port.")))?;
        let kept_query: Vec<_> = url.query_pairs().into_owned().filter(|(k, _)| k != "token").collect();
        url.set_query(None);
        if !kept_query.is_empty() { url.query_pairs_mut().extend_pairs(kept_query); }
        let base = crate::http::http_base(&url);
        let pinned_ca_pem = gateway.pinned_ca_pem.clone();
        let endpoint = Endpoint {
            route: route.clone(), session, control, origin,
            instance_id: identity.as_ref().map(|i| i.instance_id.clone()),
        };
        let profile = self.bound_profile.as_deref().or(route.profile.as_deref());
        let (protocols, auth) = match (&endpoint.control, identity) {
            (Some(control), Some(identity)) => {
                let ticket = control.ticket(&identity, profile, "interactive").await.map_err(retryable)?;
                self.set_ticket_scope_for(identity, profile);
                (Some(crate::client::ticket_subprotocol(&ticket).map_err(fatal)?), HttpAuth::None)
            }
            _ => {
                self.clear_ticket_scope();
                let token = crate::http::ssh_index(&endpoint, &url, pinned_ca_pem.as_deref()).await.map_err(retryable)?;
                if let Some(token) = token {
                    url.query_pairs_mut().append_pair("token", &token);
                    (None, HttpAuth::SessionToken(token))
                } else {
                    let credential = self.resolve_credential().await;
                    configured_credential(credential.as_deref(), gateway.credential_is_ticket(), &mut url).map_err(fatal)?
                }
            }
        };
        Ok((url, protocols, HttpTarget::new(base, auth, pinned_ca_pem, Some(endpoint), None)))
    }

    /// One dial attempt of `epoch`, fenced across every await by a single pause-generation race.
    async fn dial(self: &Arc<Self>, epoch: u64, pause_gen: &PauseToken, is_background: bool) -> std::result::Result<(), DialError> {
        let check = || self.manager.check_pause_generation(&self.gateway_id, pause_gen).map_err(|e| DialError::new(e, true));
        check()?;
        let res = tokio::select! {
            biased;
            _ = self.manager.wait_for_pause(&self.gateway_id, pause_gen) => Err(DialError::new(crate::error::gateway_paused_error(), true)),
            res = self.dial_inner(epoch, pause_gen, is_background) => res,
        };
        if check().is_err() {
            return Err(DialError::new(crate::error::gateway_paused_error(), true));
        }
        res
    }

    async fn dial_inner(self: &Arc<Self>, epoch: u64, pause_gen: &PauseToken, is_background: bool) -> std::result::Result<(), DialError> {
        // Attempt-owned cleanup only: retires this attempt's transport and clears its pooled idle
        // streams, never sending a gateway-wide `close_gateway` that could hit a newer attempt.
        struct DialGuard {
            p2p: Option<Arc<crate::p2p::endpoint::P2pEndpoint>>,
            transport: Option<Arc<Transport>>,
        }
        impl Drop for DialGuard {
            fn drop(&mut self) {
                if let Some(t) = self.transport.take() { t.retire(); }
                if let Some(p2p) = self.p2p.take() {
                    p2p.retire_previews();
                    p2p.clear_idle();
                }
            }
        }
        let check_pause = || self.manager.check_pause_generation(&self.gateway_id, pause_gen).map_err(|e| DialError::new(e, true));
        let (plan, gw_epoch) = {
            let plan = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.dial_epoch.load(Ordering::SeqCst) != epoch {
                return Err(DialError::new(HermesError::NotConnected, true));
            }
            let gw_epoch = match plan.as_ref() {
                Some(DialPlan::P2p(hub)) => hub.gateway_epoch(&self.gateway_id),
                _ => 0,
            };
            check_pause()?;
            (plan.clone(), gw_epoch)
        };
        let Some(plan) = plan else {
            return Err(DialError::new(HermesError::NotConnected, true));
        };
        let (url, protocols, mut http) = self.resolve(&plan, pause_gen, gw_epoch, epoch).await?;
        if self.dial_epoch.load(Ordering::SeqCst) != epoch {
            return Err(DialError::new(HermesError::NotConnected, true));
        }
        let mut guard = DialGuard { p2p: http.p2p.clone(), transport: None };
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|e| DialError::new(HermesError::Connection { message: e.to_string() }, true))?;
        if let Some(protocols) = protocols {
            let mut value = HeaderValue::from_str(&protocols)
                .map_err(|e| DialError::new(HermesError::InvalidConfig { message: e.to_string() }, true))?;
            value.set_sensitive(true);
            request.headers_mut().insert("Sec-WebSocket-Protocol", value);
        }
        let policy = self.policy();
        let pinned_ca_pem = if http.ssh.is_some() { http.pinned_ca_pem.clone() } else { self.gateway().pinned_ca_pem };
        let dial_timeout = if http.p2p.is_some() {
            if is_background { P2P_BACKGROUND_DIAL_TIMEOUT } else { P2P_DIAL_TIMEOUT }
        } else {
            Duration::from_secs(u64::from(crate::ssh::CONNECT_TIMEOUT_SECS))
        };
        let dial_started = Instant::now();
        let timeout_err = || DialError::new(
            HermesError::Connection { message: "The gateway did not answer the connection in time.".into() },
            false,
        );
        let (socket, _) = if let Some(p2p) = &http.p2p {
            // N3: P2P NEVER falls back to direct networking; share one dial deadline across open + WS.
            let attempt = self.attempt.load(Ordering::SeqCst);
            core_log!(p2p.hub, Some(&self.gateway_id), "conn_dial_start", "bg" => is_background, "deadline_ms" => dial_timeout.as_millis() as u64, "attempt" => u64::from(attempt));
            let deadline = tokio::time::Instant::now() + dial_timeout;
            let stream = p2p.open_boxed_stream(dial_timeout).await.map_err(|e| DialError {
                fatal: e.is_fatal(),
                slow_backoff: e.should_slow_reconnect(),
                min_retry_delay_ms: e.min_reconnect_delay_ms(),
                suspended: e.is_suspended(),
                error: e.into_hermes_error(),
            })?;
            let ws_started = Instant::now();
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let ws_res = tokio::time::timeout(
                remaining,
                crate::tls::connect_websocket_on(request, pinned_ca_pem.as_deref(), Some(stream)),
            )
            .await;
            let ws_outcome = match &ws_res { Ok(Ok(_)) => "ok", Ok(Err(_)) => "err", Err(_) => "timeout" };
            core_log!(p2p.hub, Some(&self.gateway_id), "conn_ws_upgrade", "outcome" => ws_outcome, "dur_ms" => ws_started.elapsed().as_millis() as u64);
            match ws_res {
                Err(_) => return Err(timeout_err()),
                Ok(Err(e)) => return Err(dial_error(e)),
                Ok(Ok(s)) => s,
            }
        } else {
            let connecting = async {
                let stream = match &http.ssh {
                    Some(endpoint) => Some(endpoint.open().await.map_err(|error| std::io::Error::other(error.to_string()))?),
                    None => None,
                };
                crate::tls::connect_websocket_on(request, pinned_ca_pem.as_deref(), stream).await
            };
            match tokio::time::timeout(dial_timeout, connecting).await {
                Err(_) => return Err(timeout_err()),
                Ok(Err(e)) => return Err(dial_error(e)),
                Ok(Ok(s)) => s,
            }
        };
        let transport = {
            let _dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            check_pause()?;
            if self.dial_epoch.load(Ordering::SeqCst) != epoch {
                return Err(DialError::new(HermesError::Connection { message: "superseded by a newer connection".into() }, true));
            }
            tracing::info!(gateway = %self.gateway_id, "connected to {}", crate::client::redacted(&url));
            // Share the current connection-level cancel channel across redials so healthy in-flight
            // REST/download/screen work survives redials while disconnect/pause cancels all of them.
            http.cancel = self.http_cancel.lock().unwrap_or_else(|e| e.into_inner()).subscribe();
            let prev_http = self.http.lock().unwrap_or_else(|e| e.into_inner()).replace(http);
            if let Some(prev_p2p) = prev_http.and_then(|h| h.p2p) {
                prev_p2p.retire_previews();
            }
            self.install(socket, epoch, pause_gen.clone())
        };
        guard.transport = Some(transport.clone());
        let mut ready = transport.ready.subscribe();
        let closed_early = || DialError::new(
            HermesError::Connection { message: "The gateway closed the connection before it was ready.".into() },
            false,
        );
        let ready_started = Instant::now();
        let ready_wait = tokio::time::timeout(
            Duration::from_millis(policy.ready_timeout_ms),
            ready.wait_for(|r| !matches!(r, Readiness::Pending)),
        )
        .await
        .map(|inner| inner.map(|state| state.clone()));
        let ready_outcome = match ready_wait {
            Ok(Ok(Readiness::Closed)) => Some(("closed", true)),
            Ok(Ok(_)) => Some(("ready", false)),
            Ok(Err(_)) => return Err(closed_early()),
            Err(_) if transport.closed.load(Ordering::SeqCst) => return Err(closed_early()),
            Err(_) => {
                tracing::warn!(gateway = %self.gateway_id, "no gateway.ready within {} ms", policy.ready_timeout_ms);
                Some(("timeout", false))
            }
        };
        if let Some((outcome, failed)) = ready_outcome {
            if let Some(hub) = self.p2p_hub() {
                core_log!(hub, Some(&self.gateway_id), "conn_ready_wait", "outcome" => outcome, "dur_ms" => ready_started.elapsed().as_millis() as u64);
            }
            if failed { return Err(closed_early()); }
        }
        self.restore(&transport).await;
        // Decide under the pending lock, which `transport_ended` also holds while it marks the
        // socket closed: either this dial sees the close (and fails), or the close sees an
        // established socket (and starts the one reconnect loop). Never both, never neither.
        let pending = transport.pending.lock().unwrap_or_else(|e| e.into_inner());
        if transport.closed.load(Ordering::SeqCst) {
            return Err(DialError::new(HermesError::Connection { message: "connection closed".into() }, false));
        }
        if self.dial_epoch.load(Ordering::SeqCst) != epoch {
            return Err(DialError::new(HermesError::Connection { message: "superseded by a newer connection".into() }, true));
        }
        check_pause()?;
        transport.established.store(true, Ordering::SeqCst);
        drop(pending);
        if self.dial_epoch.load(Ordering::SeqCst) == epoch && !transport.closed.load(Ordering::SeqCst) {
            let should_clear_pending = {
                let mut gw = self.gateway.write().unwrap_or_else(|e| e.into_inner());
                let clear = gw.is_p2p() && gw.p2p_pending;
                if clear { gw.p2p_pending = false; }
                clear
            };
            if should_clear_pending {
                let (manager, gid) = (self.manager.clone(), self.gateway_id.clone());
                let _ = tokio::task::spawn_blocking(move || manager.clear_p2p_pending(&gid)).await;
            }
            if !self.set_status_for_epoch(epoch, pause_gen, ConnectionStatus::Connected) {
                return Err(DialError::new(HermesError::Connection { message: "superseded by a newer connection".into() }, true));
            }
            if let Some(hub) = self.p2p_hub() {
                core_log!(hub, Some(&self.gateway_id), "conn_established", "dur_ms" => dial_started.elapsed().as_millis() as u64);
            }
        }
        guard.transport = None;
        guard.p2p = None;
        Ok(())
    }

    /// Wire up a fresh socket as the current transport (closing the previous one on purpose).
    fn install(self: &Arc<Self>, socket: crate::tls::WebSocket, dial_epoch: u64, pause_gen: PauseToken) -> Arc<Transport> {
        let (mut sink, mut stream) = socket.split();
        let (outbound, mut outbound_rx) = mpsc::unbounded_channel::<Message>();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (ready, _) = watch::channel(Readiness::Pending);
        let transport = Arc::new(Transport {
            generation,
            dial_epoch,
            pause_gen,
            outbound,
            pending: Mutex::default(),
            closed: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            established: AtomicBool::new(false),
            last_inbound: Mutex::new(Instant::now()),
            opened_at: Instant::now(),
            ready,
            tasks: Mutex::default(),
            runtime: tokio::runtime::Handle::current(),
        });
        {
            let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
            for (sid, queue) in replay.socket_installed(generation) {
                self.emit(&sid, SessionEvent::QueueUpdated { pending: queue.pending });
            }
        }
        // A new socket generation: its subscriptions and delivered prompts start empty.
        self.attached.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.delivered.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.prompt_cards.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if let Some(old) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).replace(transport.clone()) {
            old.retire();
        }

        let writer = tokio::spawn(async move {
            while let Some(msg) = outbound_rx.recv().await {
                let is_close = matches!(msg, Message::Close(_));
                if sink.send(msg).await.is_err() || is_close {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let this = self.clone();
        let reader = transport.clone();
        let reading = tokio::spawn(async move {
            let is_dead = || {
                reader.closed.load(Ordering::SeqCst)
                    || this.manager.check_pause_generation(&this.gateway_id, &reader.pause_gen).is_err()
            };
            let mut failure = None;
            while let Some(msg) = stream.next().await {
                if is_dead() { break; }
                *reader.last_inbound.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                match msg {
                    Ok(Message::Text(text)) => this.handle_text(&reader, &text),
                    Ok(Message::Binary(bytes)) => {
                        if let Ok(text) = std::str::from_utf8(&bytes) {
                            this.handle_text(&reader, text)
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(e) => {
                        failure = Some(e.to_string());
                        break;
                    }
                }
            }
            this.transport_ended(&reader, failure.unwrap_or_else(|| "connection closed".into()));
        });
        transport.tasks.lock().unwrap_or_else(|e| e.into_inner()).extend([writer.abort_handle(), reading.abort_handle()]);
        transport
    }

    fn transport_ended(self: &Arc<Self>, transport: &Arc<Transport>, message: String) {
        let Some(established) = transport.end(&message) else { return };
        transport.ready.send_replace(Readiness::Closed);
        // Let the writer exit, and stop both tasks: a dead peer would park them forever.
        transport.close(false);
        transport.abort_tasks();
        let current = self.transport.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|t| t.generation);
        if current != Some(transport.generation) || transport.closing.load(Ordering::SeqCst) {
            return;
        }
        // Parked replay frames were never counted: the next replay fetches them again.
        {
            let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
            if !replay.owns(transport.generation) { return }
            self.attached.lock().unwrap_or_else(|e| e.into_inner()).clear();
            for (sid, queue) in replay.cancel(transport.generation) {
                self.emit(&sid, SessionEvent::QueueUpdated { pending: queue.pending });
            }
        }
        if !established {
            // The dial that opened this socket is still running; it reports the failure (and a
            // reconnect loop, if one is driving it, tries again).
            return;
        }
        // Preview leases are pinned to this gateway connection generation: retire on disconnect.
        if let Some(ep) = self.http_target().and_then(|h| h.p2p) {
            ep.retire_previews();
        }
        let stable = crate::backoff::is_stable_open(transport.opened_at.elapsed(), Duration::from_millis(self.policy().stable_open_ms));
        let attempt = if stable { 0 } else { self.attempt.load(Ordering::SeqCst).saturating_add(1) };
        self.attempt.store(attempt, Ordering::SeqCst);
        let policy = self.policy();
        let (should_reconnect, notify_status, notify_gen) = {
            let dial = self.dial.lock().unwrap_or_else(|e| e.into_inner());
            if self.retired.load(Ordering::SeqCst) || self.dial_epoch.load(Ordering::SeqCst) != transport.dial_epoch { return; }
            let has_plan = dial.is_some();
            let paused = self.manager.check_pause_generation(&self.gateway_id, &transport.pause_gen).is_err();
            if let Some(DialPlan::P2p(hub)) = dial.as_ref() {
                core_log!(hub, Some(&self.gateway_id), "conn_ended", "stable" => stable, "attempt" => u64::from(attempt), "auto_reconnect" => policy.auto_reconnect && has_plan && !paused);
            }
            if paused {
                (false, self.manager.is_gateway_paused(&self.gateway_id).then(|| self.update_status_locked(ConnectionStatus::Disconnected)).flatten(), None)
            } else if !policy.auto_reconnect || !has_plan {
                if let Some(DialPlan::P2p(hub)) = dial.as_ref() {
                    hub.close_gateway_streams_with_reason(&self.gateway_id, CloseGatewayReason::AutoReconnectOff);
                }
                let failure_msg = if message.is_empty() { "Connection check timed out".into() } else { message.clone() };
                (false, self.update_status_locked(ConnectionStatus::Failed { message: failure_msg }), Some(transport.pause_gen.clone()))
            } else {
                (true, None, None)
            }
        };
        self.notify_status(notify_gen.as_ref(), notify_status);
        if !should_reconnect { return; }
        let (epoch, pause_gen, this) = (transport.dial_epoch, transport.pause_gen.clone(), self.clone());
        tokio::spawn(async move { this.reconnect_loop(epoch, pause_gen, message).await });
    }

    async fn reconnect_loop(self: Arc<Self>, epoch: u64, pause_gen: PauseToken, message: String) {
        self.reconnect_loop_from(epoch, pause_gen, message, None).await
    }

    /// Dials until one sticks. `floor` is the least wait before the first try (a P2P cooldown).
    async fn reconnect_loop_from(self: Arc<Self>, epoch: u64, pause_gen: PauseToken, mut message: String, floor: Option<u64>) {
        let mut consecutive_rejections: u32 = 0;
        let mut min_retry_delay_ms: Option<u64> = floor;
        let mut paused_for_suspend = false;
        loop {
            if self.dial_epoch.load(Ordering::SeqCst) != epoch
                || self.manager.check_pause_generation(&self.gateway_id, &pause_gen).is_err()
            {
                return;
            }
            // If P2P is suspended or still applying resume, pause here without growing backoff (I1 / Item 6).
            if let Some(hub) = self.p2p_hub() {
                if !hub.is_active_and_applied() {
                    paused_for_suspend = true;
                    let attempt = self.attempt.load(Ordering::SeqCst);
                    let is_susp = hub.is_suspended();
                    core_log!(hub, Some(&self.gateway_id), "conn_reconnect_paused", "attempt" => u64::from(attempt), "state" => if is_susp { "suspended" } else { "resuming" });
                    let status_msg = if is_susp {
                        "Paused while app is in background."
                    } else {
                        "Resuming P2P connection…"
                    };
                    if !self.set_status_for_epoch(
                        epoch,
                        &pause_gen,
                        ConnectionStatus::Reconnecting {
                            attempt,
                            delay_ms: 0,
                            message: status_msg.into(),
                        },
                    ) {
                        return;
                    }
                    tokio::select! {
                        biased;
                        _ = self.manager.wait_for_pause(&self.gateway_id, &pause_gen) => return,
                        _ = hub.wait_until_resumed() => {}
                        _ = self.wake_reconnect.notified() => {}
                    }
                    continue;
                }
            }
            let policy = self.policy();
            let attempt = self.attempt.load(Ordering::SeqCst);
            let skip_delay = paused_for_suspend && attempt == 0 && min_retry_delay_ms.is_none();
            paused_for_suspend = false;
            let pace_persistent_rejection = consecutive_rejections >= 2;
            let delay = if skip_delay {
                0
            } else {
                let mut d = crate::backoff::reconnect_delay_ms(attempt, policy.reconnect_base_ms, policy.reconnect_cap_ms);
                // Persistent rejection (revoked/unpaired device): pace at policy cap without a generic 15 s floor.
                if pace_persistent_rejection {
                    d = d.max(policy.reconnect_cap_ms);
                }
                if let Some(floor_ms) = min_retry_delay_ms {
                    d = d.max(floor_ms);
                }
                d
            };
            if let Some(hub) = self.p2p_hub() {
                core_log!(hub, Some(&self.gateway_id), "conn_reconnect_wait", "attempt" => u64::from(attempt), "delay_ms" => delay, "slow" => pace_persistent_rejection, "floor_ms" => min_retry_delay_ms.unwrap_or(0), "skip" => skip_delay);
            }
            if !self.set_status_for_epoch(
                epoch,
                &pause_gen,
                ConnectionStatus::Reconnecting { attempt, delay_ms: delay, message: message.clone() },
            ) {
                return;
            }
            if !skip_delay {
                tokio::select! {
                    biased;
                    _ = self.manager.wait_for_pause(&self.gateway_id, &pause_gen) => return,
                    _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                    _ = self.wake_reconnect.notified() => {}
                }
            }
            if self.dial_epoch.load(Ordering::SeqCst) != epoch
                || self.manager.check_pause_generation(&self.gateway_id, &pause_gen).is_err()
            {
                return;
            }
            if let Some(hub) = self.p2p_hub() {
                if !hub.is_active_and_applied() {
                    continue;
                }
            }
            match self.dial(epoch, &pause_gen, true).await {
                Ok(()) => return,
                Err(e) if e.suspended => {
                    // Suspended mid-dial: loop back to wait for resume without incrementing backoff.
                    continue;
                }
                Err(e) if e.fatal => {
                    if !self.handle_paused_dial_error(epoch, &pause_gen) {
                        self.fail_attempt_for_epoch(epoch, &pause_gen, CloseGatewayReason::FatalReconnect, dial_failure_message(&e.error),
                            Some((true, e.slow_backoff, e.min_retry_delay_ms.unwrap_or(0))));
                    }
                    return;
                }
                Err(e) => {
                    consecutive_rejections = if e.slow_backoff { consecutive_rejections.saturating_add(1) } else { 0 };
                    min_retry_delay_ms = e.min_retry_delay_ms;
                    if let Some(hub) = self.p2p_hub() {
                        core_log!(hub, Some(&self.gateway_id), "conn_dial_fail", "fatal" => false, "slow" => e.slow_backoff, "floor_ms" => e.min_retry_delay_ms.unwrap_or(0));
                    }
                    self.attempt.store(attempt.saturating_add(1), Ordering::SeqCst);
                    message = e.error.to_string();
                }
            }
        }
    }

    /// After the socket is ready: advertise capabilities, replay what was missed, re-attach the
    /// sessions the app has open (their snapshots re-deliver pending prompts).
    async fn restore(self: &Arc<Self>, transport: &Arc<Transport>) {
        let caps = self
            .send(transport, "client.capabilities", json!({"server_requests": true}), 5_000)
            .await;
        let batch = caps.as_ref().ok().and_then(|v| v.get("canonical_clarify_batch")).and_then(Value::as_bool) == Some(true);
        self.clarify_batch.store(batch, Ordering::SeqCst);

        // Hold every cursored session's live frames first, then re-attach (which subscribes this
        // socket), then replay from the old cursors. Replaying before the re-attach would lose
        // whatever the session published in between: no subscription delivers it, and the
        // snapshot's head is past it. Parked frames are released after the replayed window.
        let owner = transport.generation;
        let asks = self.replay.lock().unwrap_or_else(|e| e.into_inner()).begin(owner);

        let subscribed: Vec<(String, Option<String>)> =
            self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut unattached = HashSet::new();
        for (sid, profile) in subscribed {
            let mut params = Params::new();
            params.insert("session_id".into(), json!(sid));
            params.insert("defer_history".into(), json!(true));
            params.insert("omit_messages".into(), json!(true));
            if let Some(p) = route_value(&profile) {
                params.insert("profile".into(), p);
            }
            if let Err(e) = self.call_on(transport, "session.resume", params, None).await {
                tracing::warn!(gateway = %self.gateway_id, session = %sid, "re-attach failed: {e}");
                if matches!(&e, HermesError::Refused { reason, .. } if reason == "not_found") {
                    let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
                    if !replay.owns(owner) { return }
                    replay.forget(owner, &sid);
                    self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).remove(&sid);
                    self.authors.lock().unwrap_or_else(|e| e.into_inner()).clear_session(&sid);
                } else if !transport.closed.load(Ordering::SeqCst) {
                    unattached.insert(sid);
                }
            }
        }

        // Not attached on this socket, nothing live arrives for it: a gap, so the app re-resumes
        // it (which attaches it with an authoritative snapshot) instead of following a silent chat.
        // Unless the socket died since (a later re-attach found it gone): then nothing was lost
        // but the socket, and the next one re-attaches and replays from the kept cursor.
        if !unattached.is_empty() {
            let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
            let closed = transport.closed.load(Ordering::SeqCst);
            for sid in &unattached {
                if closed {
                    replay.abandon(owner, sid);
                } else {
                    for event in replay.lose(owner, sid) {
                        self.deliver(event, true);
                    }
                }
                self.finish_replay(&mut replay, owner, sid);
            }
        }

        let replays = asks.into_iter().filter(|(sid, ..)| !unattached.contains(sid)).map(|(sid, last_seen, epoch)| {
            let this = self.clone();
            let transport = transport.clone();
            async move { this.replay_session(&transport, &sid, last_seen, epoch).await }
        });
        futures_util::future::join_all(replays).await;
        let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
        if !transport.closed.load(Ordering::SeqCst) {
            for gap in replay.outstanding_gaps(owner) {
                self.deliver(gap, true);
            }
        }
    }

    async fn replay_session(self: &Arc<Self>, transport: &Arc<Transport>, sid: &str, last_seen: u64, epoch: Option<String>) {
        let mut params = json!({"session_id": sid, "last_seen": last_seen});
        if let Some(epoch) = epoch {
            params["replay_epoch"] = json!(epoch);
        }
        let profile = self.routes.lock().unwrap_or_else(|e| e.into_inner()).get(sid).cloned();
        if let Some(p) = route_value(&profile) {
            params["profile"] = p;
        }
        let timeout = self.policy().replay_timeout_ms;
        let answer = self.send(transport, "session.events.since", params, timeout).await;
        let owner = transport.generation;
        let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
        if !replay.owns(owner) { return }
        match answer {
            Ok(result) => {
                for event in replay.apply(owner, sid, &result) {
                    self.deliver(event, true);
                }
                for request in result.get("open_requests").and_then(Value::as_array).cloned().unwrap_or_default() {
                    self.open_request(transport, &request, Some(sid));
                }
            }
            Err(Failure::Rpc { data, .. }) if data.as_ref().and_then(|d| d.get("reason")) == Some(&json!("not_found")) => {
                replay.forget(owner, sid);
            }
            Err(e) if transport.closed.load(Ordering::SeqCst) => {
                tracing::debug!(gateway = %self.gateway_id, session = %sid, "replay interrupted: {e:?}");
                replay.abandon(owner, sid);
            }
            Err(e) => {
                tracing::warn!(gateway = %self.gateway_id, session = %sid, "replay failed: {e:?}");
                for event in replay.lose(owner, sid) {
                    self.deliver(event, true);
                }
            }
        }
        self.finish_replay(&mut replay, owner, sid);
    }

    fn finish_replay(self: &Arc<Self>, replay: &mut ReplayState, owner: u64, sid: &str) {
        if !replay.owns(owner) { return }
        let mut held = replay.finish(owner, sid).into_iter().peekable();
        if let Some(queue) = replay.deferred_queues.remove(sid) {
            // Held frames through the snapshot head may contain an older queue. Later live
            // changes still win, even when the replay itself failed.
            while let Some(event) = held.next_if(|e| e.seq.zip(queue.head).is_some_and(|(seq, head)| seq <= head)) {
                self.deliver(event, true);
            }
            self.emit(sid, SessionEvent::QueueUpdated { pending: queue.pending });
        }
        for event in held {
            self.deliver(event, true);
        }
    }

    // MARK: - Inbound

    fn handle_text(self: &Arc<Self>, transport: &Arc<Transport>, text: &str) {
        let frame = match protocol::parse_frame(text) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("dropping malformed frame: {e}");
                return;
            }
        };
        match frame {
            IncomingFrame::Response(resp) => {
                let tx = transport.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&resp.id.key());
                let Some(tx) = tx else { return };
                let outcome = match resp.error {
                    Some(e) => Err(Failure::Rpc { code: e.code, message: e.message, data: e.data }),
                    None => Ok(resp.result.unwrap_or(Value::Null)),
                };
                let _ = tx.send(outcome);
            }
            IncomingFrame::Event(event) => {
                if event.event_type == "gateway.ready" {
                    self.on_ready(transport, &event.payload);
                }
                // Broadcasts (change events, `session.reclaimed`, `gateway.ready`) carry
                // `"session_id": ""` (`tui_gateway/server.py:587-590,643` `_event_frame(event, "", …)`):
                // blank is session-less, as absent is.
                if event.session_id.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    if event.event_type == "approval.cancelled" {
                        self.approvals_cancelled(&event.payload, None);
                    }
                    if event.event_type == "bot_relay.outbox.pending" || event.event_type == "gateway.ready" {
                        self.wake_relay();
                    }
                    // Broadcasts reach every socket (`tui_gateway/server.py` `_broadcast_global_event`):
                    // the gateway's own socket reports them, so a bound one would only repeat them.
                    // A few session-less events go only to the socket whose request raised them
                    // (`_emit(event, "")` in that request's context): a bound socket reports those.
                    const TRANSPORT_SCOPED: [&str; 3] = ["wake.detected", "pet.generate.progress", "pet.hatch.progress"];
                    if !transport.closed.load(Ordering::SeqCst)
                        && (self.bound_profile.is_none() || TRANSPORT_SCOPED.contains(&event.event_type.as_str()))
                        && self.manager.check_pause_generation(&self.gateway_id, &transport.pause_gen).is_ok()
                    {
                        if let Some(listener) = self.listener() {
                            listener.on_gateway_event(self.gateway_id.clone(), event.event_type.clone(), event.payload.to_string());
                        }
                    }
                    return;
                }
                let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
                if !replay.owns(transport.generation) { return }
                let (decision, event) = replay.live(event);
                if let (Live::Deliver(gaps), Some(event)) = (decision, event) {
                    for gap in gaps {
                        self.deliver(gap, false);
                    }
                    self.deliver(event, false);
                }
            }
            IncomingFrame::ServerRequest(req) => {
                let value = json!({"id": req.id.key(), "method": req.method, "params": req.params});
                if !self.open_request(transport, &value, None) {
                    // No reply at all. The owner sends each request to every viewer attached to the
                    // session and settles it on the first response frame, an error included (as
                    // `""`: `gateway/session_server_requests.py:78-97`, `session_controls.py`
                    // `_resolve_response`), so a `-32601` here would pre-empt a desktop that can
                    // answer it (a `4404` decline, which desktop sends to a backend advertising
                    // `declines_not_shown`, `json-rpc-channel.ts:42-49,420-424`, settles it the same
                    // way here). The owner withdraws it itself on its deadline (`request.cancel`).
                    tracing::debug!(gateway = %self.gateway_id, method = %req.method, "left a server request for another viewer");
                }
            }
            IncomingFrame::Unknown(_) => {}
        }
    }

    fn on_ready(self: &Arc<Self>, transport: &Arc<Transport>, payload: &Value) {
        if let Some(epoch) = payload.get("replay_epoch").and_then(Value::as_str) {
            let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
            if !replay.owns(transport.generation) { return }
            for gap in replay.adopt_process_epoch(epoch) {
                self.deliver(gap, false);
            }
        }
        if payload.get("heartbeat").and_then(Value::as_bool) == Some(true) {
            self.start_heartbeat(transport.clone());
        }
        transport.ready.send_replace(Readiness::Ready);
    }

    /// `gateway.ping` keepalive: any inbound frame counts as liveness; a full deadline of
    /// silence drops the socket (and so reconnects).
    fn start_heartbeat(self: &Arc<Self>, transport: Arc<Transport>) {
        let policy = self.policy();
        if policy.heartbeat_interval_ms == 0 || policy.heartbeat_deadline_ms == 0 {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let mut sequence = 0u64;
            let mut ticker = tokio::time::interval(Duration::from_millis(policy.heartbeat_interval_ms));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                if transport.closed.load(Ordering::SeqCst) {
                    return;
                }
                let silent = transport.last_inbound.lock().unwrap_or_else(|e| e.into_inner()).elapsed();
                if silent >= Duration::from_millis(policy.heartbeat_deadline_ms) {
                    tracing::warn!(gateway = %this.gateway_id, "heartbeat deadline passed; dropping the socket");
                    transport.close(false);
                    // A silent peer may never close the TCP stream: end it from this side.
                    this.transport_ended(&transport, "WebSocket heartbeat acknowledgement timed out".into());
                    return;
                }
                sequence += 1;
                let ping = JsonRpcRequest::new(RequestId::Str(format!("heartbeat-{sequence}")), "gateway.ping", json!({}));
                if transport.send_json(&ping).is_err() {
                    return;
                }
            }
        });
    }

    /// Handle a server→client request (live, or re-delivered via `open_requests`). `false` when
    /// nobody here answers it: a method the app has no card for (desktop's `preview.*`,
    /// `terminal.read`, `vault.*`, `theme.*`, `tour`, `setup_beat`, …), or a sessionless one. Such
    /// a request of a session is still told to the app, as a notice that cannot answer it
    /// (`ServerRequestUnsupported`), so a turn waiting on it is not a silent stall.
    fn open_request(self: &Arc<Self>, transport: &Arc<Transport>, request: &Value, sid_hint: Option<&str>) -> bool {
        let (Some(id), Some(method)) = (
            request.get("id").map(protocol::value_text).filter(|s| !s.is_empty()),
            request.get("method").and_then(Value::as_str),
        ) else {
            return false;
        };
        if self.listener().is_none() {
            return false;
        }
        let answerable = matches!(method, "clarify" | "approval" | "sudo" | "secret");
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let Some(sid) = params.get("session_id").and_then(Value::as_str).or(sid_hint).map(str::to_owned) else {
            return false;
        };
        // A canonical prompt also listed as an open request is the same card.
        let replayed = sid_hint.is_some();
        let profile = self.routes.lock().unwrap_or_else(|e| e.into_inner()).get(&sid).cloned();
        let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
        if delivered.contains_key(&id) {
            return answerable;
        }
        let event = match method {
            "clarify" => SessionEvent::ClarifyRequested { prompt: events::clarify_prompt(&params, id.clone(), true, replayed) },
            "sudo" => SessionEvent::SudoRequested { prompt: events::sudo_prompt(&params, id.clone(), replayed) },
            "secret" => SessionEvent::SecretRequested { prompt: events::secret_prompt(&params, id.clone(), replayed) },
            _ => SessionEvent::ApprovalRequested { prompt: events::approval_prompt(&params, id.clone(), None, replayed) },
        };
        // Sudo / secret sheets are not chat rows, so a history read leaves them alone.
        let card = (answerable && matches!(method, "clarify" | "approval"))
            .then(|| (self.card_order.fetch_add(1, Ordering::Relaxed), event.clone()));
        delivered.insert(id.clone(), DeliveredPrompt {
            session_id: sid.clone(), profile, is_approval: method == "approval", generation: None, card,
        });
        // Only sudo / secret cards are pruned by a later snapshot. An unsupported request may be a
        // window request the owner never lists (`replay=False`, `local_desktop_ui.py:217-220`,
        // `session_server_requests.py:130-131`) while it still waits; its notice goes with its
        // `request.cancel`, which the event ring and replay carry.
        if matches!(method, "sudo" | "secret") {
            self.shown_requests.lock().unwrap_or_else(|e| e.into_inner()).entry(sid.clone()).or_default().insert(id.clone());
        }
        if !answerable {
            drop(delivered);
            self.emit(&sid, SessionEvent::ServerRequestUnsupported { request_id: id, method: method.to_owned() });
            return false;
        }
        self.server_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), ServerRequest { generation: transport.generation, method: method.to_owned() });
        drop(delivered);
        if method != "clarify" {
            let request_id = params.get("request_id").map(protocol::value_text).filter(|r| !r.is_empty());
            self.remember_card(&id, &sid, method == "approval", request_id);
        }
        self.emit(&sid, event);
        true
    }

    fn remember_card(&self, id: &str, sid: &str, approval: bool, request_id: Option<String>) {
        let delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
        let mut cards = self.prompt_cards.lock().unwrap_or_else(|e| e.into_inner());
        cards.retain(|card, _| delivered.contains_key(card));
        cards.insert(id.to_owned(), PromptCard { session_id: sid.to_owned(), approval, request_id });
    }

    /// A legacy sidecar dropped pending approvals of an interrupted or reaped session
    /// (`tui_gateway/session_lifecycle.py:563-592`, a broadcast with the runtime `session_id` and
    /// the queue's `request_ids`). As desktop (`gateway-event/lifecycle.ts:109-132`): named ids
    /// settle that session's matching approval cards only; with none, every approval / sudo /
    /// secret card of the session goes (`clearAllPrompts`, `store/prompts.ts:524-542`). Nothing is
    /// answered: the sidecar withdraws the requests itself.
    fn approvals_cancelled(self: &Arc<Self>, payload: &Value, sid_hint: Option<&str>) {
        let sid = payload.get("session_id").map(protocol::value_text).filter(|s| !s.is_empty()).or(sid_hint.map(str::to_owned));
        let Some(sid) = sid else { return };
        let request_ids: HashSet<String> = protocol::str_list(payload.get("request_ids")).into_iter().filter(|r| !r.is_empty()).collect();
        let settled: Vec<String> = {
            let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
            let mut cards = self.prompt_cards.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = cards
                .iter()
                .filter(|(id, card)| {
                    card.session_id == sid
                        && delivered.contains_key(*id)
                        && if request_ids.is_empty() {
                            true
                        } else {
                            card.approval && card.request_id.as_ref().is_some_and(|r| request_ids.contains(r))
                        }
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                cards.remove(id);
                delivered.remove(id);
            }
            ids
        };
        for id in settled {
            self.forget_shown(&sid, &id);
            self.emit(&sid, SessionEvent::PromptSettled { prompt_id: id });
        }
    }

    /// Deliver one gated session frame: canonical bookkeeping, then the typed event.
    fn deliver(self: &Arc<Self>, event: GatewayEvent, replayed: bool) {
        let Some(sid) = event.session_id.clone() else { return };
        let route = self.routes.lock().unwrap_or_else(|e| e.into_inner()).get(&sid).cloned();
        let profile = route.as_ref().map(|p| json!(p));
        let p = &event.payload;
        let effect = self.canonical.lock().unwrap_or_else(|e| e.into_inner()).event(
            &event.event_type, &sid, profile.as_ref(), event.execution_generation, p,
        );
        match event.event_type.as_str() {
            "approval.request" | "clarify.request" => {
                let EventEffect::Requested(generation) = effect else { return };
                let Some(prompt_id) = p.get("prompt_id").and_then(Value::as_str).map(str::to_owned) else { return };
                let prompt = if event.event_type == "approval.request" {
                    SessionEvent::ApprovalRequested { prompt: events::approval_prompt(p, prompt_id.clone(), generation, replayed) }
                } else {
                    SessionEvent::ClarifyRequested { prompt: events::clarify_prompt(p, prompt_id.clone(), false, replayed) }
                };
                {
                    let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
                    let is_approval = event.event_type == "approval.request";
                    if let Some(old) = delivered.get(&prompt_id) {
                        if !is_approval || !old.is_approval || old.session_id != sid || old.profile != route || generation <= old.generation {
                            return;
                        }
                    }
                    if is_approval && generation.is_some() {
                        // A versioned canonical card supersedes a legacy JSON-RPC request of the same id.
                        self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).remove(&prompt_id);
                    }
                    delivered.insert(prompt_id.clone(), DeliveredPrompt {
                        session_id: sid.clone(), profile: route.clone(), is_approval, generation,
                        card: Some((self.card_order.fetch_add(1, Ordering::Relaxed), prompt.clone())),
                    });
                }
                if event.event_type == "approval.request" {
                    let request_id = p.get("request_id").map(protocol::value_text).filter(|r| !r.is_empty());
                    self.remember_card(&prompt_id, &sid, true, request_id.or_else(|| Some(prompt_id.clone())));
                }
                self.emit(&sid, prompt);
            }
            "approval.cancelled" => self.approvals_cancelled(p, Some(&sid)),
            kind if kind.ends_with(".settled") => {
                let EventEffect::Settled { ids, generation } = effect else { return };
                for id in ids {
                    let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
                    if delivered.get(&id).is_some_and(|old| {
                        old.session_id != sid || old.profile != route || (generation.is_some() && generation < old.generation)
                    }) {
                        continue;
                    }
                    delivered.remove(&id);
                    self.prompt_cards.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    drop(delivered);
                    self.emit(&sid, SessionEvent::PromptSettled { prompt_id: id });
                }
            }
            "request.cancel" => {
                // The owner withdrew a server request (timeout, interrupt, another viewer
                // answered: `gateway/session_server_requests.py`): close its card.
                let Some(id) = p.get("id").map(protocol::value_text).filter(|id| !id.is_empty()) else { return };
                let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
                // A legacy request's eventual timeout cannot withdraw its canonical replacement.
                if delivered.get(&id).is_some_and(|p| p.is_approval && p.generation.is_some()) {
                    return;
                }
                self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                delivered.remove(&id);
                drop(delivered);
                self.forget_shown(&sid, &id);
                self.emit(&sid, SessionEvent::PromptSettled { prompt_id: id });
            }
            "session.info" => {
                self.emit(&sid, SessionEvent::Info { info: events::info(p) });
                if let Some(pending) = events::pending(p.get("pending")) {
                    self.queue_updated(&sid, pending);
                }
            }
            "session.updated" => {
                if let EventEffect::Confirmation(c) = effect {
                    self.emit(
                        &sid,
                        SessionEvent::ModelConfirmationRequired {
                            model: c.payload.get("model").map(protocol::value_text).unwrap_or_default(),
                            provider: c.payload.get("provider").and_then(Value::as_str).map(str::to_owned),
                            message: c.message,
                        },
                    );
                } else {
                    if let Some(title) = p.get("title").and_then(Value::as_str) {
                        self.emit(&sid, SessionEvent::Title { title: title.to_owned() });
                    }
                    if let Some(pending) = events::pending(p.get("pending")) {
                        self.queue_updated(&sid, pending);
                    }
                    self.emit(&sid, SessionEvent::Other { event_type: event.event_type.clone(), payload_json: p.to_string() });
                }
            }
            _ => {
                if let Some(ev) = events::session_event(&event) {
                    self.emit(&sid, ev);
                }
            }
        }
    }

    // MARK: - Requests

    /// Send one request on `transport` and wait for its answer.
    async fn send(&self, transport: &Arc<Transport>, method: &str, params: Value, timeout_ms: u64) -> std::result::Result<Value, Failure> {
        let id = format!("hn-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = transport.pending.lock().unwrap_or_else(|e| e.into_inner());
            // A socket that closed after `open_transport` already failed its waiters: fail now
            // with `NotConnected` (definitely unsent) instead of waiting out this request's timeout.
            if transport.closed.load(Ordering::SeqCst) {
                return Err(Failure::Other(HermesError::NotConnected));
            }
            pending.insert(id.clone(), tx);
        }
        if let Err(e) = transport.send_json(&JsonRpcRequest::new(RequestId::Str(id.clone()), method, params)) {
            transport.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(Failure::Other(e));
        }
        match tokio::time::timeout(Duration::from_millis(timeout_ms.max(1)), rx).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(Failure::Other(HermesError::Connection { message: "connection closed before reply".into() })),
            Err(_) => {
                transport.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(Failure::Other(HermesError::Timeout { method: method.into() }))
            }
        }
    }

    /// A canonical request on the current socket: attach first when the method needs it, then
    /// prepare, send (one retry on a fresh fence), and adopt the result.
    pub async fn call(self: &Arc<Self>, method: &str, params: Params) -> Result<Value> {
        let transport = self.open_transport()?;
        self.call_on(&transport, method, params, None).await
    }

    /// Like [`Self::call`], with an explicit per-call timeout override (ms).
    pub async fn call_with_timeout(self: &Arc<Self>, method: &str, params: Params, timeout_ms: u64) -> Result<Value> {
        let transport = self.open_transport()?;
        self.call_on(&transport, method, params, Some(timeout_ms.max(1))).await
    }

    /// One request that is not a session verb, answered with the owner's refusal data intact
    /// (`groups.send`'s `data.admitted`, a peer join's `data.reason`): no attach, no fences.
    pub(crate) async fn call_detailed(self: &Arc<Self>, method: &str, params: Params, timeout_ms: Option<u64>) -> std::result::Result<Value, Failure> {
        let transport = self.open_transport().map_err(Failure::Other)?;
        let timeout = timeout_ms.unwrap_or_else(|| protocol::request_timeout_ms(method, &self.policy()));
        self.send(&transport, method, Value::Object(params), timeout).await
    }

    fn call_on<'a>(
        self: &'a Arc<Self>,
        transport: &'a Arc<Transport>,
        method: &'a str,
        mut params: Params,
        timeout_override: Option<u64>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'a>> {
        Box::pin(async move {
            // A single canonical clarify's per-question lock is that prompt's respond.
            if method == "clarify.lock" {
                let request_id = params.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let owner = self.delivered.lock().unwrap_or_else(|e| e.into_inner()).get(&request_id).cloned();
                let is_canonical = !self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&request_id);
                if let (Some(DeliveredPrompt { session_id: sid, profile, .. }), true) = (owner, is_canonical) {
                    let mut respond = Params::new();
                    respond.insert("session_id".into(), json!(sid));
                    respond.insert("request_id".into(), json!(request_id));
                    respond.insert("answer".into(), params.get("answer").cloned().unwrap_or_else(|| json!("")));
                    if let Some(p) = route_value(&profile) {
                        respond.insert("profile".into(), p);
                    }
                    return self.call_on(transport, "clarify.respond", respond, None).await;
                }
            }
            let sid = params.get("session_id").and_then(Value::as_str).map(str::to_owned);
            if let Some(sid) = &sid {
                if !params.contains_key("profile") {
                    let route = self.routes.lock().unwrap_or_else(|e| e.into_inner()).get(sid).cloned();
                    if let Some(p) = route_value(&route) {
                        params.insert("profile".into(), p);
                    }
                }
                let key = session_key(sid, params.get("profile"));
                let attached = self.attached.lock().unwrap_or_else(|e| e.into_inner()).contains(&key);
                let revision_unknown = REVISION_REQUIRED.contains(&method)
                    && self.canonical.lock().unwrap_or_else(|e| e.into_inner()).revision(sid, params.get("profile")).is_none();
                if (ATTACH_REQUIRED.contains(&method) && !attached) || revision_unknown {
                    let mut resume = Params::new();
                    resume.insert("session_id".into(), json!(sid));
                    resume.insert("defer_history".into(), json!(true));
                    resume.insert("omit_messages".into(), json!(true));
                    if let Some(p) = params.get("profile") {
                        resume.insert("profile".into(), p.clone());
                    }
                    self.call_on(transport, "session.resume", resume, None).await?;
                }
            }
            if method == "prompt.submit" && self.clarify_batch.load(Ordering::SeqCst) {
                params.insert("clarify_batch".into(), json!(true));
            }
            let policy = self.policy();
            let timeout = timeout_override.unwrap_or_else(|| protocol::request_timeout_ms(method, &policy));
            let mut prepared = self.canonical.lock().unwrap_or_else(|e| e.into_inner()).prepare(method, &params)?;
            let wire = self.canonical.lock().unwrap_or_else(|e| e.into_inner()).wire(method, &prepared);
            // A prompt this app sends: track its submission id and in-flight lifetime with a Drop
            // guard so early `?` returns or future cancellations never leave stale in-flight state.
            struct PromptSendGuard {
                connection: Arc<Connection>,
                sid: String,
                send_id: u64,
                finished: bool,
            }
            impl PromptSendGuard {
                fn finish(mut self, admission: Option<&str>) {
                    self.finished = true;
                    self.connection.finish_prompt_send(&self.sid, self.send_id, admission);
                }
            }
            impl Drop for PromptSendGuard {
                fn drop(&mut self) {
                    if !self.finished {
                        self.connection.finish_prompt_send(&self.sid, self.send_id, None);
                    }
                }
            }
            let prompt_guard = if method == "prompt.submit" {
                let mut authors = self.authors.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(id) = submission_id(&prepared) {
                    authors.own(id);
                }
                sid.as_ref().map(|sid| PromptSendGuard {
                    connection: self.clone(),
                    sid: sid.clone(),
                    send_id: authors.begin_send(sid),
                    finished: false,
                })
            } else {
                None
            };
            let attach = (method == "session.resume").then(|| sid.clone()).flatten().map(|sid| {
                let mark = self.attach_started(&sid);
                (sid, mark)
            });
            // The cards shown before this attach went out: only these may be pruned by its
            // snapshot. A request written after the owner listed `open_requests` but before its
            // reply (`session_controls.py:729-741`) arrives live, unlisted, and is not stale.
            let shown_before: HashSet<String> = sid
                .as_ref()
                .and_then(|sid| self.shown_requests.lock().unwrap_or_else(|e| e.into_inner()).get(sid).cloned())
                .unwrap_or_default();
            let mut outcome = self.send(transport, &wire, Value::Object(prepared.clone()), timeout).await;
            if let Err(failure) = &outcome {
                let retry = self.canonical.lock().unwrap_or_else(|e| e.into_inner()).retryable_fence(&prepared, failure.data());
                if retry {
                    prepared = {
                        let mut canonical = self.canonical.lock().unwrap_or_else(|e| e.into_inner());
                        canonical.failure(&prepared, failure.data());
                        canonical.prepare(method, &params)?
                    };
                    if let Some(id) = submission_id(&prepared).filter(|_| method == "prompt.submit") {
                        self.authors.lock().unwrap_or_else(|e| e.into_inner()).own(id);
                    }
                    outcome = self.send(transport, &wire, Value::Object(prepared.clone()), timeout).await;
                }
            }
            if let Some(guard) = prompt_guard {
                let admission = outcome.as_ref().ok().and_then(|v| v.get("admission_id")).and_then(Value::as_str);
                guard.finish(admission);
            }
            // Was the session closed while this attach was in flight?
            let wanted = attach.map(|(sid, mark)| self.attach_finished(&sid, mark)).unwrap_or(true);
            if transport.generation != self.generation.load(Ordering::SeqCst) {
                return Err(HermesError::Connection { message: "Hermes gateway connection changed; reopen the session".into() });
            }
            match outcome {
                Ok(value) => {
                    let value = self.canonical.lock().unwrap_or_else(|e| e.into_inner()).result(method, &prepared, value)?;
                    let profile = prepared.get("profile").and_then(Value::as_str);
                    let omit_messages = prepared.get("omit_messages").and_then(Value::as_bool) == Some(true);
                    if matches!(method, "session.resume" | "session.create") {
                        if wanted {
                            self.adopt_snapshot(transport, &value, profile, &shown_before, omit_messages);
                        } else {
                            self.release_stale_attach(&value, profile);
                        }
                    }
                    Ok(value)
                }
                Err(failure) => {
                    self.canonical.lock().unwrap_or_else(|e| e.into_inner()).failure(&prepared, failure.data());
                    Err(failure.into())
                }
            }
        })
    }

    fn finish_prompt_send(&self, sid: &str, send_id: u64, admission: Option<&str>) {
        let released = self.authors.lock().unwrap_or_else(|e| e.into_inner()).finish_send(sid, send_id, admission);
        if !released.is_empty() && self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).contains_key(sid) {
            for (admission_id, text) in released {
                self.emit(sid, SessionEvent::OtherClientPrompt { admission_id, text });
            }
        }
    }

    /// A queue change of `sid`, then a bubble for each prompt another app sent that started.
    fn queue_updated(self: &Arc<Self>, sid: &str, pending: Vec<crate::models::PendingSubmission>) {
        let news = if self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).contains_key(sid) {
            self.authors.lock().unwrap_or_else(|e| e.into_inner()).news(sid, &pending)
        } else {
            Vec::new()
        };
        self.emit(sid, SessionEvent::QueueUpdated { pending });
        for (admission_id, text) in news {
            self.emit(sid, SessionEvent::OtherClientPrompt { admission_id, text });
        }
    }

    /// A snapshot attached the session on this socket: remember its route, start its replay
    /// cursor, and (re)deliver its open prompts and live settings.
    fn adopt_snapshot(
        self: &Arc<Self>,
        transport: &Arc<Transport>,
        value: &Value,
        profile: Option<&str>,
        shown_before: &HashSet<String>,
        omit_messages: bool,
    ) {
        let Some(sid) = value.get("session_id").and_then(Value::as_str).map(str::to_owned) else { return };
        // Held throughout, so a live frame read meanwhile is delivered after the snapshot's state
        // and the frames it releases, never between them.
        let mut replay = self.replay.lock().unwrap_or_else(|e| e.into_inner());
        if !replay.owns(transport.generation) { return }
        let route = profile.map(str::to_owned);
        let key = session_key(&sid, route.as_ref().map(|p| json!(p)).as_ref());
        self.attached.lock().unwrap_or_else(|e| e.into_inner()).insert(key);
        if let Some(p) = route.as_ref().filter(|p| !p.is_empty()) {
            self.routes.lock().unwrap_or_else(|e| e.into_inner()).insert(sid.clone(), p.clone());
        }
        let was_subscribed = self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).insert(sid.clone(), route.clone()).is_some();
        if let Some(subscription) = value.get("subscription_id").and_then(Value::as_str) {
            self.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).insert(sid.clone(), subscription.to_owned());
        }
        let replaying = replay.replays(&sid);
        let released = replay.adopt_snapshot(
            &sid,
            value.get("replay_epoch").and_then(Value::as_str),
            value.get("last_sequence").and_then(Value::as_u64),
            !omit_messages && value.get("messages").is_some_and(Value::is_array),
        );
        let generation = value.get("execution_generation").and_then(Value::as_i64);
        for prompt in value.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default() {
            let kind = prompt.get("kind").and_then(Value::as_str).unwrap_or("approval");
            let mut event = GatewayEvent::new(format!("{kind}.request"), Some(sid.clone()), prompt.clone());
            event.execution_generation = generation;
            self.deliver(event, true);
        }
        let open = value.get("open_requests").and_then(Value::as_array).cloned().unwrap_or_default();
        for request in &open {
            self.open_request(transport, request, Some(&sid));
        }
        // The snapshot lists every replayable request still waiting (`session_server_requests.py:125-134`):
        // a sudo / secret card shown before the attach went out that it does not list is gone.
        let listed: HashSet<String> = open.iter().filter_map(|r| r.get("id").map(protocol::value_text)).collect();
        let stale: Vec<String> = match self.shown_requests.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&sid) {
            Some(shown) => {
                let stale: Vec<String> = shown.iter().filter(|id| shown_before.contains(*id) && !listed.contains(*id)).cloned().collect();
                shown.retain(|id| !stale.contains(id));
                stale
            }
            None => Vec::new(),
        };
        for id in stale {
            self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            self.delivered.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            self.emit(&sid, SessionEvent::PromptSettled { prompt_id: id });
        }
        let mut info = events::info(value.get("info").unwrap_or(&Value::Null));
        info.running = value.get("running").and_then(Value::as_bool).or(info.running);
        self.emit(&sid, SessionEvent::Info { info });
        if let Some(pending) = events::pending(value.get("pending")) {
            // Only baseline when the snapshot carries transcript history or attaches a newly
            // opened session. Re-attaching an already-subscribed session with `omit_messages: true`
            // (such as `restore()` before `replay_session()`) must leave missed admissions unseen
            // so the replayed `session.info` events still emit `OtherClientPrompt` in order.
            if !omit_messages || !was_subscribed {
                self.authors.lock().unwrap_or_else(|e| e.into_inner()).baseline(&sid, &pending);
            }
            // Nor, when its replay is still to come, show today's queue ahead of the replayed one:
            // a prompt that started and finished meanwhile would read as never started. The
            // replayed `session.info` events bring the queue there in order. Keep a fallback if replay fails.
            if omit_messages && replaying {
                let head = value.get("last_sequence").and_then(Value::as_u64);
                replay.deferred_queues.insert(sid.clone(), DeferredQueue { head, pending });
            } else {
                replay.deferred_queues.remove(&sid);
                self.emit(&sid, SessionEvent::QueueUpdated { pending });
            }
        }
        // Gaps from the cursor cap, and a reopened session's frames past the snapshot's head.
        for event in released {
            self.deliver(event, false);
        }
    }

    /// An attach is going out for `sid`: the close count it was sent under.
    fn attach_started(&self, sid: &str) -> u64 {
        *self.attaching.lock().unwrap_or_else(|e| e.into_inner()).entry(sid.to_owned()).or_default() += 1;
        self.closes.lock().unwrap_or_else(|e| e.into_inner()).get(sid).copied().unwrap_or(0)
    }

    /// The attach of `sid` sent under close count `mark` came back: `false` when the app closed
    /// the session meanwhile.
    fn attach_finished(&self, sid: &str, mark: u64) -> bool {
        {
            let mut attaching = self.attaching.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = attaching.get_mut(sid) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    attaching.remove(sid);
                }
            }
        }
        self.closes.lock().unwrap_or_else(|e| e.into_inner()).get(sid).copied().unwrap_or(0) == mark
    }

    /// A snapshot for a session the app closed while it was attaching: leave the session closed and
    /// release the subscription it created, unless a newer attach is on its way (or already
    /// adopted), which owns the socket's attachment now.
    fn release_stale_attach(self: &Arc<Self>, value: &Value, profile: Option<&str>) {
        let Some(sid) = value.get("session_id").and_then(Value::as_str).map(str::to_owned) else { return };
        let Some(subscription) = value.get("subscription_id").and_then(Value::as_str).map(str::to_owned) else { return };
        let newer = self.attaching.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&sid)
            || self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&sid);
        if newer {
            return;
        }
        let mut params = Params::new();
        params.insert("session_id".into(), json!(sid));
        params.insert("subscription_id".into(), json!(subscription));
        if let Some(p) = route_value(&profile.map(str::to_owned)) {
            params.insert("profile".into(), p);
        }
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(e) = this.call("session.detach", params).await {
                tracing::debug!(gateway = %this.gateway_id, session = %sid, "releasing a stale attach failed: {e}");
            }
        });
    }

    /// The app closed `session_id` (its last tab): stop following it. `session.detach` ends this
    /// socket's subscription (a viewer leaving: no `end_reason`, so the session itself lives on),
    /// and its cursor and route are dropped so nothing re-attaches or replays it. Frames still in
    /// flight for it are parked behind the close (`ReplayState::close`), and an attach that was
    /// in flight is released when it lands.
    pub async fn close_session(self: &Arc<Self>, session_id: &str) -> Result<()> {
        self.app_open.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
        *self.closes.lock().unwrap_or_else(|e| e.into_inner()).entry(session_id.to_owned()).or_default() += 1;
        let profile = self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id).flatten();
        let subscription = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
        self.routes.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
        self.replay.lock().unwrap_or_else(|e| e.into_inner()).close(session_id);
        self.authors.lock().unwrap_or_else(|e| e.into_inner()).clear_session(session_id);
        // Its cards go with the tab: after the detach no `request.cancel` reaches this socket, and a
        // reopen's snapshot lists the prompts and requests still waiting (`session_controls.py:737-741`),
        // which must be delivered again, not skipped as already shown. A reopen re-records them.
        self.delivered.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, prompt| prompt.session_id != session_id);
        self.shown_requests.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
        let profile_value = route_value(&profile);
        self.attached.lock().unwrap_or_else(|e| e.into_inner()).remove(&session_key(session_id, profile_value.as_ref()));
        let (Some(subscription), Ok(_)) = (subscription, self.open_transport()) else { return Ok(()) };
        let mut params = Params::new();
        params.insert("session_id".into(), json!(session_id));
        params.insert("subscription_id".into(), json!(subscription));
        if let Some(p) = profile_value {
            params.insert("profile".into(), p);
        }
        self.call("session.detach", params).await.map(|_| ())
    }

    pub fn route_of(&self, session_id: &str) -> Option<String> {
        self.routes.lock().unwrap_or_else(|e| e.into_inner()).get(session_id).cloned()
    }

    /// The app is opening `session_id` itself (a tab). `true` when it was not open before.
    pub fn mark_app_open(&self, session_id: &str) -> bool {
        self.app_open.lock().unwrap_or_else(|e| e.into_inner()).insert(session_id.to_owned())
    }

    /// An edit of `session_id` is starting (it may attach the session for its revision).
    pub fn begin_edit(&self, session_id: &str) {
        *self.editing.lock().unwrap_or_else(|e| e.into_inner()).entry(session_id.to_owned()).or_default() += 1;
    }

    /// An edit of `session_id` finished: `true` when its attachment should be released now (the
    /// last edit in flight, no tab of the app open on it, and still attached).
    pub fn end_edit(&self, session_id: &str) -> bool {
        let last = {
            let mut editing = self.editing.lock().unwrap_or_else(|e| e.into_inner());
            let n = editing.entry(session_id.to_owned()).or_default();
            *n = n.saturating_sub(1);
            let last = *n == 0;
            if last {
                editing.remove(session_id);
            }
            last
        };
        last && !self.app_open.lock().unwrap_or_else(|e| e.into_inner()).contains(session_id) && self.is_following(session_id)
    }

    /// The app has `session_id` open (attached and re-attached after a reconnect).
    pub fn is_following(&self, session_id: &str) -> bool {
        self.subscribed.lock().unwrap_or_else(|e| e.into_inner()).contains_key(session_id)
    }

    /// This socket carries `session_id`: the app opened it here, it follows it, or an attach or
    /// an edit of it is in flight here.
    pub(crate) fn holds_session(&self, session_id: &str) -> bool {
        self.is_following(session_id)
            || self.app_open.lock().unwrap_or_else(|e| e.into_inner()).contains(session_id)
            || self.attaching.lock().unwrap_or_else(|e| e.into_inner()).contains_key(session_id)
            || self.editing.lock().unwrap_or_else(|e| e.into_inner()).contains_key(session_id)
    }

    /// REST requests carry a credential (a session token, or control-socket tickets).
    pub fn has_rest_credential(&self) -> bool {
        self.http_target().is_some_and(|t| !matches!(t.auth, HttpAuth::None) || crate::http::mints_tickets(&t))
    }

    /// A typed /undo whose reply was lost is retained for its exact retry.
    pub fn retains_derived_rewind(&self, session_id: &str, profile: Option<&str>) -> bool {
        self.canonical.lock().unwrap_or_else(|e| e.into_inner()).retains_derived_rewind(session_id, profile.map(|p| json!(p)).as_ref())
    }

    /// Answer a server→client request the UI was shown. `false` when `id` is not one.
    pub fn answer_server_request(&self, id: &str, result: Value, approval: Option<(&str, Option<i64>)>) -> Result<bool> {
        let transport = self.open_transport()?;
        let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
        let request = self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned();
        let Some(request) = request else { return Ok(false) };
        // A snapshot can install the canonical record before its card has replaced the
        // legacy route. Hold the same lock through enqueue so a legacy tap cannot race it.
        let canonical = approval.map(|_| self.canonical.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some((sid, displayed)) = approval {
            let Some(card) = delivered.get(id) else { return Err(crate::error::stale_prompt()) };
            if request.method != "approval" || !card.is_approval || card.session_id != sid {
                return Err(crate::error::stale_prompt());
            }
            if canonical.as_ref().is_some_and(|state| state.has_prompt(id, route_value(&card.profile).as_ref())) {
                return Ok(false);
            }
            if displayed.is_some() {
                return Err(crate::error::stale_prompt());
            }
        } else if request.method == "approval" {
            return Err(crate::error::stale_prompt());
        }
        if request.generation != transport.generation {
            return Err(HermesError::Unavailable { message: "Prompt is stale or unavailable; reconnect before responding".into() });
        }
        transport.send_json(&JsonRpcResponse::success(RequestId::Str(id.to_owned()), result))?;
        self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let owner = delivered.remove(id);
        drop(canonical);
        drop(delivered);
        if let Some(DeliveredPrompt { session_id: sid, .. }) = owner {
            self.forget_shown(&sid, id);
            self.emit(&sid, SessionEvent::PromptSettled { prompt_id: id.to_owned() });
        }
        tracing::debug!(gateway = %self.gateway_id, method = %request.method, "answered server request {id}");
        Ok(true)
    }

    fn forget_shown(&self, sid: &str, id: &str) {
        let mut shown = self.shown_requests.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ids) = shown.get_mut(sid) {
            ids.remove(id);
            if ids.is_empty() {
                shown.remove(sid);
            }
        }
    }

    /// The approval / clarify cards of `sid` that `snapshot` (a `session.resume` result) still
    /// lists, as the app was given them and in that order, marked replayed. A history read
    /// replaces the app's rows and the core never delivers the same card twice, so without these
    /// a card that arrived before the read is gone while the turn still waits on it.
    pub fn open_prompts(&self, sid: &str, snapshot: &Value) -> Vec<SessionEvent> {
        let ids = |key: &str, field: &str| -> Vec<String> {
            snapshot.get(key).and_then(Value::as_array).into_iter().flatten()
                .filter_map(|entry| entry.get(field).map(protocol::value_text)).filter(|id| !id.is_empty()).collect()
        };
        let listed: HashSet<String> = ids("prompts", "prompt_id").into_iter().chain(ids("open_requests", "id")).collect();
        let delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
        let mut cards: Vec<(u64, SessionEvent)> = delivered.iter()
            .filter(|(id, prompt)| prompt.session_id == sid && listed.contains(*id))
            .filter_map(|(_, prompt)| prompt.card.clone())
            .collect();
        cards.sort_by_key(|(order, _)| *order);
        cards.into_iter().map(|(_, card)| match card {
            SessionEvent::ApprovalRequested { mut prompt } => { prompt.replayed = true; SessionEvent::ApprovalRequested { prompt } }
            SessionEvent::ClarifyRequested { mut prompt } => { prompt.replayed = true; SessionEvent::ClarifyRequested { prompt } }
            other => other,
        }).collect()
    }

    pub fn is_server_request(&self, id: &str) -> bool {
        self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).contains_key(id)
    }

    /// Prompt `id` (a card or a server request) was shown to the app from this socket.
    pub(crate) fn delivered_prompt(&self, id: &str) -> bool {
        self.is_server_request(id) || self.delivered.lock().unwrap_or_else(|e| e.into_inner()).contains_key(id)
    }

    /// The method of the open server request `id` (`sudo`, `secret`, …).
    pub fn server_request_method(&self, id: &str) -> Option<String> {
        self.server_requests.lock().unwrap_or_else(|e| e.into_inner()).get(id).map(|r| r.method.clone())
    }

    /// A prompt answer whose reply was lost may have committed: forget the card and re-resume, so
    /// it comes back only if the authority still lists it (never resent from a cached event).
    pub fn recover_prompt(self: &Arc<Self>, prompt_id: &str, generation: Option<i64>) {
        let mut delivered = self.delivered.lock().unwrap_or_else(|e| e.into_inner());
        if delivered.get(prompt_id).is_some_and(|p| p.is_approval && generation != p.generation) {
            return;
        }
        let Some(DeliveredPrompt { session_id: sid, profile, .. }) = delivered.remove(prompt_id) else { return };
        drop(delivered);
        let this = self.clone();
        tokio::spawn(async move {
            let mut params = Params::new();
            params.insert("session_id".into(), json!(sid));
            params.insert("defer_history".into(), json!(true));
            params.insert("omit_messages".into(), json!(true));
            if let Some(p) = route_value(&profile) {
                params.insert("profile".into(), p);
            }
            let _ = this.call("session.resume", params).await;
        });
    }
}

/// Present the configured credential by its kind: a session token rides `?token=` on the socket
/// and `X-Hermes-Session-Token` on REST (desktop's token mode, `connection-config.ts`); a ticket
/// is the ticket subprotocol (and REST gets no credential from it).
fn configured_credential(credential: Option<&str>, is_ticket: bool, url: &mut Url) -> Result<(Option<String>, HttpAuth)> {
    let Some(credential) = credential.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok((None, HttpAuth::None));
    };
    if is_ticket {
        return Ok((Some(crate::client::ticket_subprotocol(credential)?), HttpAuth::None));
    }
    url.query_pairs_mut().append_pair("token", credential);
    Ok((None, HttpAuth::SessionToken(credential.to_owned())))
}

fn dial_failure_message(error: &HermesError) -> String {
    match error {
        HermesError::Refused { reason, message } if reason == "sign_in_required" => message.clone(),
        other => other.to_string(),
    }
}

fn dial_error(e: tokio_tungstenite::tungstenite::Error) -> DialError {
    match &e {
        tokio_tungstenite::tungstenite::Error::Http(response) if matches!(response.status().as_u16(), 401 | 403) => DialError::new(
            HermesError::Connection {
                message: format!(
                    "The gateway refused the connection (HTTP {}): it did not accept this app's credential.",
                    response.status().as_u16()
                ),
            },
            true,
        ),
        _ => DialError::new(HermesError::Connection { message: e.to_string() }, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_keeps_the_check_the_owner_named() {
        let named: HermesError = Failure::Rpc {
            code: 4001,
            message: "unsupported_command".into(),
            data: Some(serde_json::json!({"reason": "unsupported_command", "detail": " Run it in a terminal. "})),
        }.into();
        assert!(matches!(named, HermesError::Refused { ref reason, ref message }
            if reason == "unsupported_command" && message == "Run it in a terminal."));
        let bare: HermesError = Failure::Rpc {
            code: 4001,
            message: "permission_denied".into(),
            data: Some(serde_json::json!({"reason": "permission_denied", "detail": ""})),
        }.into();
        assert!(matches!(bare, HermesError::Refused { ref message, .. } if message == "permission_denied"));
    }

    #[tokio::test]
    async fn pre_send_failures_return_not_connected_or_unavailable() {
        struct FailingSerialize;
        impl serde::Serialize for FailingSerialize {
            fn serialize<S: serde::Serializer>(&self, _s: S) -> std::result::Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("cannot serialize"))
            }
        }

        let (outbound, _rx) = mpsc::unbounded_channel();
        let (ready_tx, _) = watch::channel(Readiness::Ready);
        let transport = Arc::new(Transport {
            generation: 1,
            dial_epoch: 0,
            pause_gen: PauseToken::detached(),
            outbound,
            pending: Mutex::new(HashMap::new()),
            closing: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            established: AtomicBool::new(true),
            last_inbound: Mutex::new(Instant::now()),
            opened_at: Instant::now(),
            ready: ready_tx,
            tasks: Mutex::new(Vec::new()),
            runtime: tokio::runtime::Handle::current(),
        });

        let ser_err = transport.send_json(&FailingSerialize).unwrap_err();
        assert!(
            matches!(ser_err, HermesError::Unavailable { .. }),
            "expected Unavailable for pre-send serialization failure, got {ser_err:?}"
        );

        transport.closed.store(true, Ordering::SeqCst);
        let gateway = GatewayConfig {
            id: "g1".into(),
            name: "G1".into(),
            endpoint: "ws://127.0.0.1:1/api/ws".into(),
            mode: "remote".into(),
            credential_kind: "session_token".into(),
            auth_token: None,
            has_auth_token: false,
            token_unreadable_reason: None,
            operator_name: String::new(),
            runs_on_this_mac: false,
            pinned_ca_pem: None,
            ssh_host: None,
            ssh_port: None,
            ssh_user: None,
            ssh_remote_port: None,
            ssh_key_id: None,
            ssh_key_path: None,
            p2p_server_key: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_invite_id: None,
            p2p_bootstrap: None,
            p2p_pending: false,
            is_active: true,
            paused: false,
            auth_username: None,
        };
        let conn = Connection::new_scoped(
            gateway,
            Arc::new(RwLock::new(ConnectionPolicy::default())),
            Arc::new(RwLock::new(None)),
            crate::manager::MultiGatewayManager::in_memory(),
            None,
        );
        let closed_err = conn.send(&transport, "prompt.submit", serde_json::json!({}), 1_000).await.unwrap_err();
        assert!(
            matches!(closed_err, Failure::Other(HermesError::NotConnected)),
            "expected NotConnected when transport is closed before send_json, got {closed_err:?}"
        );
    }
}
