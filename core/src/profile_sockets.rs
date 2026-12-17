//! Profile-bound sockets for gateways reached with control-socket tickets (SSH).
//!
//! A control-socket ticket acts for the one profile it was minted for. The gateway's own socket
//! rides its launch home's ticket, and the owner refuses that socket every other profile
//! (`profile_mismatch`: `gateway/session_listing.py` `stored_picker_sessions`, `actor.profile_id
//! != authority.profile_id`). A P2P device key or a configured token reaches every profile, so
//! those gateways need nothing here.
//!
//! On a ticket gateway, each other served profile gets a socket of its own the first time a
//! request names it, bound with a ticket minted for that profile (as the bot relay's routes are,
//! `relay.rs`): its sidebar reads, and its chats' opens, prompts, edits and answers. Its session
//! events reach the app as the gateway's; its state and broadcasts do not (the gateway's own
//! socket reports those). Everything unnamed, and the launch profile, stays on the gateway's
//! socket.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;

use crate::canonical::Params;
use crate::client::HermesClient;
use crate::connection::Connection;
use crate::error::{HermesError, Result};

type Key = (String, String);

struct ProfileSocket {
    connection: Arc<Connection>,
    /// The gateway socket it was opened beside, at that socket's dial epoch: a new connect of the
    /// gateway (other forwards, another SSH route) replaces it.
    main: Weak<Connection>,
    epoch: u64,
}

impl ProfileSocket {
    fn beside(&self, main: &Arc<Connection>) -> bool {
        self.main.upgrade().is_some_and(|m| Arc::ptr_eq(&m, main)) && self.epoch == main.dial_epoch()
    }
}

#[derive(Default)]
pub(crate) struct ProfileSockets {
    /// (gateway, profile) → its bound socket.
    sockets: Mutex<HashMap<Key, ProfileSocket>>,
    /// (gateway, profile) → held while that socket dials, so two requests never open two.
    dialing: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ProfileSockets {
    /// Every profile socket (for foreground/network liveness probes).
    pub(crate) fn connections(&self) -> Vec<Arc<Connection>> {
        lock(&self.sockets).values().map(|s| s.connection.clone()).collect()
    }

    fn of_gateway(&self, gateway_id: &str) -> Vec<Arc<Connection>> {
        lock(&self.sockets).iter().filter(|((g, _), _)| g == gateway_id).map(|(_, s)| s.connection.clone()).collect()
    }

    /// The open socket for `key` beside `main`, if there is one.
    fn open_beside(&self, key: &Key, main: &Arc<Connection>) -> Option<Arc<Connection>> {
        lock(&self.sockets).get(key).filter(|s| s.beside(main) && s.connection.is_open()).map(|s| s.connection.clone())
    }

    fn remove_where(&self, pick: impl Fn(&Key) -> bool) {
        let removed: Vec<ProfileSocket> = {
            let mut sockets = lock(&self.sockets);
            let keys: Vec<Key> = sockets.keys().filter(|k| pick(k)).cloned().collect();
            keys.into_iter().filter_map(|k| sockets.remove(&k)).collect()
        };
        for socket in removed {
            socket.connection.disconnect();
        }
    }

    /// Close and forget `gateway_id`'s profile sockets (a disconnect, a pause, a new connect).
    pub(crate) fn drop_gateway(&self, gateway_id: &str) {
        self.remove_where(|(g, _)| g == gateway_id);
    }

    /// Close and forget one profile's socket (the profile was deleted or renamed).
    pub(crate) fn drop_profile(&self, gateway_id: &str, profile: &str) {
        self.remove_where(|(g, p)| g == gateway_id && p == profile);
    }

    pub(crate) fn drop_all(&self) {
        let removed: Vec<ProfileSocket> = lock(&self.sockets).drain().map(|(_, s)| s).collect();
        for socket in removed {
            socket.connection.disconnect();
        }
    }
}

impl HermesClient {
    /// The socket a request for `profile` rides: the gateway's own, unless that socket's ticket
    /// was minted for another profile (see the module docs).
    pub(crate) async fn socket_for(&self, gateway_id: &str, profile: Option<&str>) -> Result<Arc<Connection>> {
        let main = self.connection(gateway_id)?;
        let foreign = match main.foreign_profile(profile) {
            // Not among the profiles served at dial time: one may have been created since.
            Err(HermesError::Unavailable { .. }) => {
                main.refresh_ticket_identity().await?;
                main.foreign_profile(profile)?
            }
            other => other?,
        };
        match foreign {
            None => Ok(main),
            Some(name) => self.profile_socket(gateway_id, &main, &name).await,
        }
    }

    /// The socket a request about `session_id` rides: its `profile`'s, or with none named, the
    /// socket that has the session open.
    pub(crate) async fn socket_for_session(&self, gateway_id: &str, profile: Option<&str>, session_id: &str) -> Result<Arc<Connection>> {
        match profile.filter(|p| !p.trim().is_empty()) {
            Some(profile) => self.socket_for(gateway_id, Some(profile)).await,
            None => self.socket_where(gateway_id, |c| c.holds_session(session_id)),
        }
    }

    /// The socket a request with `p` rides: the profile it names, else the socket that has its
    /// session open or was shown its prompt (a request that names no profile reads the socket's
    /// own).
    pub(crate) async fn socket_for_params(&self, gateway_id: &str, p: &Params) -> Result<Arc<Connection>> {
        let profile = p.get("profile").and_then(Value::as_str).filter(|p| !p.trim().is_empty());
        if profile.is_none() {
            if let Some(sid) = p.get("session_id").and_then(Value::as_str) {
                return self.socket_where(gateway_id, |c| c.holds_session(sid));
            }
            if let Some(id) = p.get("request_id").and_then(Value::as_str) {
                return self.socket_where(gateway_id, |c| c.delivered_prompt(id));
            }
        }
        self.socket_for(gateway_id, profile).await
    }

    /// The gateway's socket for which `holds` is true (a session it has open, a prompt it was
    /// shown): the gateway's own first, then its profile sockets; the gateway's own when none.
    pub(crate) fn socket_where(&self, gateway_id: &str, holds: impl Fn(&Connection) -> bool) -> Result<Arc<Connection>> {
        let main = self.connection(gateway_id)?;
        if holds(&main) {
            return Ok(main);
        }
        Ok(self.profile_sockets().of_gateway(gateway_id).into_iter().find(|c| holds(c)).unwrap_or(main))
    }

    /// `profile`'s bound socket beside `main`, dialled (or redialled) when it is not open. A socket
    /// that dropped is redialled as the same connection, so its open sessions re-attach; a dial
    /// that fails for a passing reason hands over to its reconnect loop.
    async fn profile_socket(&self, gateway_id: &str, main: &Arc<Connection>, profile: &str) -> Result<Arc<Connection>> {
        let key: Key = (gateway_id.to_owned(), profile.to_owned());
        let sockets = self.profile_sockets();
        if let Some(open) = sockets.open_beside(&key, main) {
            return Ok(open);
        }
        let gate = lock(&sockets.dialing).entry(key.clone()).or_default().clone();
        let _dialing = gate.lock().await;
        if let Some(open) = sockets.open_beside(&key, main) {
            return Ok(open);
        }
        let epoch = main.dial_epoch();
        let current = {
            let mut map = lock(&sockets.sockets);
            match map.get(&key) {
                Some(socket) if socket.beside(main) => Some(socket.connection.clone()),
                Some(_) => {
                    map.remove(&key).inspect(|stale| stale.connection.disconnect());
                    None
                }
                None => None,
            }
        };
        let plan = main.bound_plan(profile)?;
        let (gateway, policy) = self.relay_dial_parts(gateway_id)?;
        let connection = match current {
            Some(connection) => connection,
            None => {
                let connection = Connection::new_bound(gateway.clone(), policy, self.shared_listener(), self.manager_handle(), profile.to_owned());
                lock(&sockets.sockets).insert(key.clone(), ProfileSocket { connection: connection.clone(), main: Arc::downgrade(main), epoch });
                connection
            }
        };
        let dialled = connection.connect_with(gateway, plan, true).await;
        // The gateway was disconnected, paused or connected anew meanwhile (which drops this
        // socket from the map): it was opened beside a socket that is gone.
        let still_beside = main.dial_epoch() == epoch
            && self.connection(gateway_id).is_ok_and(|m| Arc::ptr_eq(&m, main))
            && lock(&sockets.sockets).get(&key).is_some_and(|s| Arc::ptr_eq(&s.connection, &connection));
        if !still_beside {
            connection.disconnect();
            let mut map = lock(&sockets.sockets);
            if map.get(&key).is_some_and(|s| Arc::ptr_eq(&s.connection, &connection)) {
                map.remove(&key);
            }
            return Err(dialled.err().unwrap_or(HermesError::NotConnected));
        }
        dialled.map(|()| connection)
    }
}
