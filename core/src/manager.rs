//! Registry of configured gateways, persisted as `gateways.json` in a config directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};

use crate::error::{HermesError, Result};
use crate::models::{GatewayConfig, CREDENTIAL_PASSWORD, CREDENTIAL_SESSION_TOKEN, CREDENTIAL_TICKET, MODE_P2P, MODE_REMOTE, MODE_SSH};
use crate::native_auth::{normalize_password_endpoint, same_password_target, RefreshCoordinator, StoredSession};
use crate::p2p::{crypto::hex_decode_lower_fixed, p2p_device_key_secret_name, short_key_fingerprint, validate_bootstrap_list};
use crate::secrets::{gateway_session_secret_name, gateway_token_secret_name, SecretStore, UNREADABLE_TOKEN_REASON};

pub const GATEWAYS_FILE: &str = "gateways.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PendingSecretKind {
    GatewayToken,
    P2pDeviceKey,
    GatewaySession,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingSecretDeletion {
    kind: PendingSecretKind,
    name: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GatewayStore {
    #[serde(default)]
    gateways: Vec<GatewayConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_secret_deletions: Vec<PendingSecretDeletion>,
}

impl GatewayStore {
    /// Exactly one active gateway whenever any exist: `active_id` if it exists, else the existing
    /// active gateway, else the first unpaused gateway, else the first.
    fn normalize_active(&mut self, active_id: Option<&str>) {
        let target = active_id
            .filter(|id| self.gateways.iter().any(|g| g.id == *id))
            .map(str::to_owned)
            .or_else(|| self.gateways.iter().find(|g| g.is_active).map(|g| g.id.clone()))
            .or_else(|| self.gateways.iter().find(|g| !g.paused).map(|g| g.id.clone()))
            .or_else(|| self.gateways.first().map(|g| g.id.clone()));
        for g in &mut self.gateways {
            g.is_active = Some(&g.id) == target.as_ref();
        }
    }

    fn push_pending(&mut self, kind: PendingSecretKind, name: String) {
        let entry = PendingSecretDeletion { kind, name };
        if !self.pending_secret_deletions.contains(&entry) {
            self.pending_secret_deletions.push(entry);
        }
    }

    fn clear_pending_session(&mut self, slot: &str) {
        self.pending_secret_deletions.retain(|p| !(p.kind == PendingSecretKind::GatewaySession && p.name == slot));
    }

    fn push_gateway(&mut self, config: GatewayConfig) {
        let active = config.is_active.then(|| config.id.clone());
        clear_pending_deletions_for(self, &config);
        self.gateways.push(config);
        self.normalize_active(active.as_deref());
    }

    fn replace_slot(&mut self, config: &GatewayConfig, keep_legacy_token: Option<bool>) -> Result<GatewayConfig> {
        let slot = self.gateways.iter_mut().find(|g| g.id == config.id)
            .ok_or_else(|| HermesError::GatewayNotFound { id: config.id.clone() })?;
        let (was_active, was_paused) = (slot.is_active, slot.paused);
        let legacy_token = match keep_legacy_token {
            Some(true) => slot.auth_token.take(),
            Some(false) => None,
            None => config.auth_token.clone(),
        };
        let mut next = config.clone();
        if slot.is_p2p() && next.is_p2p() { preserve_p2p_fields(&mut next, slot); }
        *slot = next;
        slot.is_active = was_active;
        slot.paused = was_paused;
        slot.auth_token = legacy_token;
        self.normalize_active((config.is_active && !was_paused).then_some(config.id.as_str()));
        Ok(self.gateways.iter().find(|g| g.id == config.id).cloned().unwrap())
    }
}

fn write_verified(store: &dyn SecretStore, slot: &str, expected: &[u8], err_msg: &str) -> Result<()> {
    store.write(slot.to_owned(), expected.to_vec())?;
    if store.read(slot.to_owned())?.map(zeroize::Zeroizing::new).as_deref().map(Vec::as_slice) != Some(expected) {
        return Err(HermesError::Storage { message: err_msg.to_owned() });
    }
    Ok(())
}

enum PauseGenOp<'a> { None, Bump(&'a str), Prune(&'a str) }

/// Monotonic pause-cancellation token captured for a gateway operation.
///
/// Backed by a per-gateway `watch::Receiver<u64>` so pruning the gateway's map entry on delete
/// drops the `Sender` without losing any prior pause bump (`*rx.borrow() != gen`), while an
/// unpaused delete preserves `*rx.borrow() == gen` (so post-send invite redemption still reads
/// the server reply and reports `gateway_removed` with the server-assigned label).
#[derive(Clone)]
pub(crate) struct PauseToken {
    gen: u64,
    rx: tokio::sync::watch::Receiver<u64>,
}

impl std::fmt::Debug for PauseToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PauseToken").field("gen", &self.gen).finish()
    }
}

impl PauseToken {
    pub(crate) fn detached() -> Self {
        let (_, rx) = tokio::sync::watch::channel(0);
        Self { gen: 0, rx }
    }

    pub(crate) fn was_paused(&self) -> bool {
        *self.rx.borrow() != self.gen
    }
}

#[derive(Default)]
struct PauseGenerations {
    next: u64,
    by_gateway: HashMap<String, tokio::sync::watch::Sender<u64>>,
}

impl PauseGenerations {
    fn alloc(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        if self.next == 0 {
            self.next = 1;
        }
        self.next
    }

    fn current(&self, id: &str) -> Option<u64> {
        self.by_gateway.get(id).map(|tx| *tx.borrow())
    }

    fn subscribe(&mut self, id: &str) -> PauseToken {
        let rx = if let Some(tx) = self.by_gateway.get(id) {
            tx.subscribe()
        } else {
            let gen = self.alloc();
            let (tx, rx) = tokio::sync::watch::channel(gen);
            self.by_gateway.insert(id.to_owned(), tx);
            rx
        };
        let gen = *rx.borrow();
        PauseToken { gen, rx }
    }

    fn bump(&mut self, id: &str) {
        let gen = self.alloc();
        if let Some(tx) = self.by_gateway.get(id) {
            tx.send_replace(gen);
        } else {
            self.by_gateway.insert(id.to_owned(), tokio::sync::watch::channel(gen).0);
        }
    }

    fn prune(&mut self, id: &str) {
        self.by_gateway.remove(id);
    }
}

/// Thread-safe gateway registry. Every mutation is written to disk before returning.
#[derive(uniffi::Object)]
pub struct MultiGatewayManager {
    config_dir: Option<PathBuf>,
    store: Arc<RwLock<GatewayStore>>,
    secret_store: Option<Arc<dyn SecretStore>>,
    /// Dedicated store for P2P device seeds (`p2p-key/<id>`). Kept strictly separate from
    /// `secret_store` so installing a P2P key store on macOS NEVER triggers legacy token migration
    /// or strips `auth_token` from `gateways.json` (N7).
    p2p_key_store: Option<Arc<dyn SecretStore>>,
    changes: tokio::sync::watch::Sender<u64>,
    /// Monotonic per-gateway pause/cancel generations. Bumped only when a gateway is persisted as
    /// paused; pruned on delete without invalidating prior pause signals held by live `PauseToken`s.
    pause_generations: Mutex<PauseGenerations>,
    /// Per-gateway single-flight bearer refresh locks (shared by REST, downloads, WS dial, probes).
    session_coordinators: Mutex<HashMap<String, Arc<RefreshCoordinator>>>,
    pub(crate) ssh_previews: crate::ssh_preview::Reservations,
    pub(crate) ssh_security: Arc<std::sync::Mutex<crate::ssh_client::Security>>,
}

impl std::fmt::Debug for MultiGatewayManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiGatewayManager")
            .field("config_dir", &self.config_dir)
            .field("has_secret_store", &self.secret_store.is_some())
            .field("has_p2p_key_store", &self.p2p_key_store.is_some())
            .finish()
    }
}

impl MultiGatewayManager {
    fn build(
        config_dir: Option<PathBuf>,
        store: GatewayStore,
        secret_store: Option<Arc<dyn SecretStore>>,
        p2p_key_store: Option<Arc<dyn SecretStore>>,
    ) -> Arc<Self> {
        let ssh_previews = crate::ssh_preview::Reservations::default();
        ssh_previews.reserve_configured(&store.gateways);
        Arc::new(Self {
            config_dir,
            store: Arc::new(RwLock::new(store)),
            secret_store,
            p2p_key_store,
            changes: tokio::sync::watch::channel(0).0,
            pause_generations: Mutex::default(),
            session_coordinators: Mutex::default(),
            ssh_previews,
            ssh_security: Arc::default(),
        })
    }

    /// An ephemeral registry for native Rust clients. Configuration stays in memory.
    pub fn in_memory() -> Arc<Self> {
        Self::build(None, GatewayStore::default(), None, None)
    }

    /// Ephemeral registry backed by a P2P key store (used by `probe_p2p_gateway` and tests).
    pub fn in_memory_with_p2p_key_store(p2p_key_store: Option<Arc<dyn SecretStore>>) -> Arc<Self> {
        Self::build(None, GatewayStore::default(), None, p2p_key_store)
    }

    pub(crate) fn p2p_key_store_handle(&self) -> Option<Arc<dyn SecretStore>> {
        self.p2p_key_store.clone()
    }

    /// D5: password sessions use `secret_store` (iOS/Android) or `p2p_key_store` (desktop Keychain)
    /// without disturbing desktop's legacy token isolation (N7).
    pub(crate) fn session_store(&self) -> Option<&Arc<dyn SecretStore>> {
        self.secret_store.as_ref().or(self.p2p_key_store.as_ref())
    }
    pub(crate) fn require_session_store(&self) -> Result<Arc<dyn SecretStore>> {
        self.session_store().cloned().ok_or_else(|| HermesError::Refused {
            reason: "needs_secure_storage".into(),
            message: "Password sign-in needs secure storage on this device.".into(),
        })
    }
    pub(crate) fn session_coordinator(&self, gateway_id: &str) -> Arc<RefreshCoordinator> {
        self.session_coordinators.lock().unwrap_or_else(|e| e.into_inner()).entry(gateway_id.to_owned()).or_default().clone()
    }
    pub(crate) fn read_gateway_session(&self, gateway_id: &str) -> Result<Option<StoredSession>> {
        let slot = gateway_session_secret_name(gateway_id);
        if self.read().pending_secret_deletions.iter().any(|p| p.kind == PendingSecretKind::GatewaySession && p.name == slot) {
            if self.session_store().is_some_and(|s| s.delete(slot.clone()).is_ok()) {
                let _ = self.mutate(|s| { s.clear_pending_session(&slot); Ok(()) });
            }
            return Ok(None);
        }
        let Some(store) = self.session_store() else { return Ok(None) };
        store.read(slot)?.map(|b| StoredSession::from_bytes(&zeroize::Zeroizing::new(b))).transpose()
    }
    pub(crate) fn write_gateway_session(&self, gateway_id: &str, session: &StoredSession) -> Result<()> {
        let (store, bytes, slot) = (self.require_session_store()?, session.to_bytes()?, gateway_session_secret_name(gateway_id));
        write_verified(&*store, &slot, &bytes, &format!("secret store verification failed for gateway {gateway_id}"))
    }
    fn delete_secret_deferred(&self, store: Option<&Arc<dyn SecretStore>>, kind: PendingSecretKind, name: String) {
        if store.is_none_or(|s| s.delete(name.clone()).map_err(|e| tracing::warn!(secret = %name, "secret delete failed: {e}")).is_err()) {
            self.record_pending_secret_deletion(kind, name);
        }
    }
    pub(crate) fn delete_gateway_session_deferred(&self, gateway_id: &str) {
        self.delete_secret_deferred(self.session_store(), PendingSecretKind::GatewaySession, gateway_session_secret_name(gateway_id));
    }
    fn delete_session_locked(&self, id: &str, defer_on_err: bool) -> Result<Option<String>> {
        let coord = self.session_coordinator(id);
        let mut gen = coord.lock_gen();
        let slot = gateway_session_secret_name(id);
        let res = match self.session_store() {
            Some(store) => match store.delete(slot.clone()) {
                Ok(()) => Ok(None),
                Err(err) => {
                    if defer_on_err { *gen = gen.wrapping_add(1); self.record_pending_secret_deletion(PendingSecretKind::GatewaySession, slot); }
                    Err(err.into())
                }
            },
            None => Ok(Some(slot)),
        };
        if res.is_ok() { *gen = gen.wrapping_add(1); }
        res
    }
    pub(crate) fn sign_out_gateway_session(&self, gateway_id: &str) -> Result<()> {
        if !self.read().gateways.iter().any(|g| g.id == gateway_id) { return Err(HermesError::GatewayNotFound { id: gateway_id.to_owned() }); }
        if let Some(slot) = self.delete_session_locked(gateway_id, true)? { self.record_pending_secret_deletion(PendingSecretKind::GatewaySession, slot); }
        Ok(())
    }
    pub(crate) fn prepare_password_draft(&self, mut config: GatewayConfig) -> Result<(GatewayConfig, url::Url)> {
        config.credential_kind = CREDENTIAL_PASSWORD.into();
        config.auth_token = None;
        let config = normalize(config);
        validate(&config)?;
        let base = crate::http::http_base(&normalize_password_endpoint(&config.endpoint)?);
        Ok((config, base))
    }
    pub(crate) fn save_signed_in_gateway(&self, mut config: GatewayConfig, username: String, session: &StoredSession) -> Result<GatewayConfig> {
        config.auth_username = Some(username);
        let store = self.require_session_store()?;
        let (id, slot) = (config.id.clone(), gateway_session_secret_name(&config.id));
        let coord = self.session_coordinator(&id);
        let mut gen = coord.lock_gen();
        let prev_raw = store.read(slot.clone())?.map(zeroize::Zeroizing::new);
        let bytes = session.to_bytes()?;
        let commit = (|| -> Result<(GatewayConfig, bool)> {
            write_verified(&*store, &slot, &bytes, &format!("secret store verification failed for gateway {id}"))?;
            let mut was_legacy = false;
            let saved = self.mutate_skip_legacy(Some(&id), |reg| {
                reg.clear_pending_session(&slot);
                was_legacy = reg.gateways.iter().find(|g| g.id == id).is_some_and(|g| !g.credential_is_password());
                if reg.gateways.iter().any(|g| g.id == id) { reg.replace_slot(&config, Some(false)) }
                else { reg.push_gateway(config.clone()); Ok(reg.gateways.iter().find(|g| g.id == id).cloned().unwrap()) }
            })?;
            Ok((saved, was_legacy))
        })();
        let (saved, was_legacy) = match commit {
            Ok(v) => { *gen = gen.wrapping_add(1); v }
            Err(err) => {
                let _ = match prev_raw.as_deref() { Some(b) => store.write(slot, b.to_vec()), None => store.delete(slot) };
                return Err(err);
            }
        };
        drop(gen);
        if was_legacy && self.secret_store.is_some() {
            self.delete_secret_deferred(self.secret_store.as_ref(), PendingSecretKind::GatewayToken, gateway_token_secret_name(&id));
        }
        Ok(self.enrich_for_read(saved))
    }

    pub(crate) fn require_p2p_key_store(&self) -> Result<Arc<dyn SecretStore>> {
        self.p2p_key_store.clone().ok_or_else(|| HermesError::Storage {
            message: "P2P gateways require a platform P2P key store.".into(),
        })
    }

    pub(crate) fn write_p2p_device_seed(&self, key_id: &str, seed: &[u8; 32]) -> Result<()> {
        let store = self.require_p2p_key_store()?;
        write_verified(&*store, &p2p_device_key_secret_name(key_id), seed, "P2P device key verification failed after writing to key store.")
    }

    pub(crate) fn read_p2p_device_seed(&self, key_id: &str) -> Result<Option<zeroize::Zeroizing<[u8; 32]>>> {
        let store = self.require_p2p_key_store()?;
        let slot = p2p_device_key_secret_name(key_id);
        match store.read(slot)?.map(zeroize::Zeroizing::new) {
            None => Ok(None),
            Some(bytes) => {
                if bytes.len() != 32 {
                    return Err(HermesError::Storage {
                        message: "Stored P2P device key has invalid length.".into(),
                    });
                }
                let mut seed = zeroize::Zeroizing::new([0u8; 32]);
                seed.copy_from_slice(&bytes);
                Ok(Some(seed))
            }
        }
    }

    pub(crate) fn delete_p2p_device_seed(&self, key_id: &str) {
        self.delete_secret_deferred(self.p2p_key_store.as_ref(), PendingSecretKind::P2pDeviceKey, p2p_device_key_secret_name(key_id));
    }

    fn record_pending_secret_deletion(&self, kind: PendingSecretKind, name: String) {
        let _ = self.mutate(|store| { store.push_pending(kind, name); Ok(()) });
    }

    fn flush_pending_secret_deletions(&self) {
        let pending = self.read().pending_secret_deletions.clone();
        if pending.is_empty() {
            return;
        }
        let mut completed = Vec::new();
        for entry in pending {
            let store = match entry.kind {
                PendingSecretKind::GatewayToken => self.secret_store.as_ref(),
                PendingSecretKind::P2pDeviceKey => self.p2p_key_store.as_ref(),
                PendingSecretKind::GatewaySession => self.session_store(),
            };
            let Some(store) = store else { continue };
            match store.delete(entry.name.clone()) {
                Ok(()) => completed.push(entry),
                Err(e) => {
                    tracing::warn!(secret = %entry.name, "retrying pending secret deletion failed: {e}");
                }
            }
        }
        if completed.is_empty() {
            return;
        }
        let _ = self.mutate(|store| {
            store.pending_secret_deletions.retain(|p| !completed.contains(p));
            Ok(())
        });
    }

    /// Clear `p2p_pending` after a pending P2P gateway connects successfully (N5).
    pub(crate) fn clear_p2p_pending(&self, gateway_id: &str) {
        let is_pending = self
            .read()
            .gateways
            .iter()
            .any(|g| g.id == gateway_id && g.is_p2p() && g.p2p_pending);
        if !is_pending {
            return;
        }
        let _ = self.mutate(|store| {
            if let Some(slot) = store.gateways.iter_mut().find(|g| g.id == gateway_id) {
                slot.p2p_pending = false;
                slot.p2p_invite_id = None;
            }
            Ok(())
        });
    }

    /// Find an existing pending P2P gateway for `(server_key, invite_id)` so retries reuse the
    /// exact same persisted device key and gateway record instead of minting a new identity.
    pub(crate) fn find_pending_p2p_for_invite(
        &self,
        server_key: &str,
        invite_id: &str,
    ) -> Option<GatewayConfig> {
        self.read()
            .gateways
            .iter()
            .find(|g| {
                g.is_p2p()
                    && g.p2p_pending
                    && g.p2p_server_key.as_deref() == Some(server_key)
                    && g.p2p_invite_id.as_deref() == Some(invite_id)
            })
            .cloned()
    }

    /// Transition a persisted pending P2P gateway to paired (`p2p_pending = false`), storing its
    /// server-assigned label and clearing `p2p_invite_id`.
    pub(crate) fn mark_p2p_paired(
        &self,
        gateway_id: &str,
        label: Option<String>,
        make_active: bool,
        updated_name: Option<String>,
        expected_pause_gen: Option<&PauseToken>,
    ) -> Result<GatewayConfig> {
        self.mutate(|store| {
            let slot = store
                .gateways
                .iter_mut()
                .find(|g| g.id == gateway_id)
                .ok_or_else(|| HermesError::GatewayNotFound { id: gateway_id.to_owned() })?;
            if let Some(expected) = expected_pause_gen {
                if slot.paused
                    || expected.was_paused()
                    || self
                        .pause_generations
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .current(gateway_id)
                        .is_some_and(|current| current != expected.gen)
                {
                    return Err(crate::error::gateway_paused_error());
                }
            }
            slot.p2p_pending = false;
            slot.p2p_invite_id = None;
            if let Some(lbl) = label {
                slot.p2p_label = Some(lbl);
            }
            if let Some(name) = updated_name {
                slot.name = name;
            }
            let should_focus = make_active && !slot.paused;
            store.normalize_active(should_focus.then_some(gateway_id));
            let updated = store
                .gateways
                .iter()
                .find(|g| g.id == gateway_id)
                .cloned()
                .ok_or_else(|| HermesError::GatewayNotFound { id: gateway_id.to_owned() })?;
            Ok(updated)
        })
    }

    pub(crate) fn config_dir(&self) -> PathBuf {
        self.config_dir.clone().unwrap_or_default()
    }

    pub(crate) fn ssh_secret_store(&self) -> Result<Arc<dyn SecretStore>> {
        self.secret_store.clone().ok_or_else(|| HermesError::Storage {
            message: "Built-in SSH requires a platform secret store.".into(),
        })
    }

    pub(crate) fn registry_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub(crate) fn gateway_without_credentials(&self, id: &str) -> Option<GatewayConfig> {
        self.read().gateways.iter().find(|g| g.id == id).cloned().map(|mut gateway| {
            gateway.auth_token = None;
            gateway
        })
    }

    pub(crate) fn is_gateway_paused(&self, id: &str) -> bool {
        self.read().gateways.iter().any(|g| g.id == id && g.paused)
    }

    /// Capture the gateway's current monotonic pause token, failing fast if paused.
    pub(crate) fn pause_token(&self, id: &str) -> Result<PauseToken> {
        let guard = self.read();
        let Some(gateway) = guard.gateways.iter().find(|g| g.id == id) else {
            return Ok(PauseToken::detached());
        };
        if gateway.paused {
            return Err(crate::error::gateway_paused_error());
        }
        Ok(self.pause_generations.lock().unwrap_or_else(|e| e.into_inner()).subscribe(id))
    }

    /// Fail if `id` is currently paused or was paused since `expected_gen` (even after Resume or
    /// subsequent Delete + pruning).
    pub(crate) fn check_pause_generation(&self, id: &str, expected_gen: &PauseToken) -> Result<()> {
        let guard = self.read();
        if guard.gateways.iter().any(|g| g.id == id && g.paused) || expected_gen.was_paused() {
            return Err(crate::error::gateway_paused_error());
        }
        if self
            .pause_generations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current(id)
            .is_some_and(|current| current != expected_gen.gen)
        {
            return Err(crate::error::gateway_paused_error());
        }
        Ok(())
    }

    pub(crate) fn has_any_p2p_gateway(&self) -> bool {
        self.read().gateways.iter().any(GatewayConfig::is_p2p)
    }

    pub(crate) fn has_unpaused_p2p_gateway(&self) -> bool {
        self.read().gateways.iter().any(|g| g.is_p2p() && !g.paused)
    }

    /// Resolves as soon as `id` is paused or its pause generation advances past `expected_gen`.
    pub(crate) async fn wait_for_pause(&self, id: &str, expected_gen: &PauseToken) {
        let mut rx = expected_gen.rx.clone();
        let mut reg = self.registry_changes();
        let mut channel_open = true;
        while self.check_pause_generation(id, expected_gen).is_ok() {
            if channel_open {
                tokio::select! {
                    res = rx.changed() => {
                        if res.is_err() {
                            channel_open = false;
                        }
                    }
                    res = reg.changed() => {
                        if res.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                }
            } else if reg.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Run `fut` while fenced by `expected_gen`, aborting immediately on pause (including a
    /// coalesced pause->resume or pause->delete) and re-checking after completion.
    pub(crate) async fn run_until_paused<T, F>(&self, id: &str, expected_gen: &PauseToken, fut: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        self.check_pause_generation(id, expected_gen)?;
        tokio::select! {
            biased;
            _ = self.wait_for_pause(id, expected_gen) => Err(crate::error::gateway_paused_error()),
            res = fut => {
                self.check_pause_generation(id, expected_gen)?;
                res
            }
        }
    }

    /// Persist `paused` without running `validate()`, so legacy blank-name gateways remain
    /// pauseable. Pausing the focused gateway moves focus to the next unpaused gateway in
    /// registry order (wrapping once), or leaves it focused when none remain unpaused.
    pub(crate) fn set_gateway_paused(&self, id: &str, paused: bool) -> Result<GatewayConfig> {
        let updated = self.mutate_inner(None, if paused { PauseGenOp::Bump(id) } else { PauseGenOp::None }, |store| {
            let idx = store.gateways.iter().position(|g| g.id == id)
                .ok_or_else(|| HermesError::GatewayNotFound { id: id.to_owned() })?;
            let was_active = store.gateways[idx].is_active;
            store.gateways[idx].paused = paused;
            if paused && was_active {
                let target = store.gateways[idx + 1..].iter().chain(&store.gateways[..idx])
                    .find(|g| !g.paused).map(|g| g.id.clone());
                store.normalize_active(Some(target.as_deref().unwrap_or(id)));
            } else {
                store.normalize_active(None);
            }
            Ok(store.gateways[idx].clone())
        })?;
        Ok(self.enrich_for_read(updated))
    }

    fn path(&self) -> PathBuf {
        self.config_dir().join(GATEWAYS_FILE)
    }

    fn load(path: &Path) -> Result<GatewayStore> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut store: GatewayStore = serde_json::from_str(&text)
                    .map_err(|e| HermesError::Storage { message: format!("{}: {e}", path.display()) })?;
                store.normalize_active(None);
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GatewayStore::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Write via temp file + rename so a crash never leaves a truncated registry.
    fn persist(&self, store: &GatewayStore) -> Result<()> {
        let Some(config_dir) = &self.config_dir else {
            return Ok(());
        };
        std::fs::create_dir_all(config_dir)?;
        let path = config_dir.join(GATEWAYS_FILE);
        let tmp = path.with_extension("json.tmp");
        if self.secret_store.is_some() {
            // In store mode, `gateways.json` never holds a token.
            let stripped = GatewayStore {
                gateways: store
                    .gateways
                    .iter()
                    .map(|g| {
                        let mut copy = g.clone();
                        copy.auth_token = None;
                        copy
                    })
                    .collect(),
                pending_secret_deletions: store.pending_secret_deletions.clone(),
            };
            std::fs::write(&tmp, serde_json::to_vec_pretty(&stripped)?)?;
        } else {
            std::fs::write(&tmp, serde_json::to_vec_pretty(store)?)?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Move any pre-store plain-text tokens into `SecretStore` (write, read back, compare)
    /// outside the registry lock before a mutation persists `gateways.json` without them.
    fn move_legacy_tokens_to_store(&self, skip_id: Option<&str>) -> Result<Vec<String>> {
        let Some(secret_store) = &self.secret_store else {
            return Ok(Vec::new());
        };
        let legacy: Vec<(String, String)> = {
            let guard = self.read();
            guard
                .gateways
                .iter()
                .filter(|g| skip_id != Some(g.id.as_str()))
                .filter_map(|g| g.credential().map(|t| (g.id.clone(), t.to_owned())))
                .collect()
        };
        let mut moved = Vec::with_capacity(legacy.len());
        for (id, token) in legacy {
            write_verified(&**secret_store, &gateway_token_secret_name(&id), token.as_bytes(), &format!("secret store verification failed for gateway {id}"))?;
            moved.push(id);
        }
        Ok(moved)
    }

    /// Apply `f` to a copy of the store, persist it, and only then publish it.
    fn mutate<T>(&self, f: impl FnOnce(&mut GatewayStore) -> Result<T>) -> Result<T> {
        self.mutate_inner(None, PauseGenOp::None, f)
    }

    fn mutate_skip_legacy<T>(&self, skip_legacy_id: Option<&str>, f: impl FnOnce(&mut GatewayStore) -> Result<T>) -> Result<T> {
        self.mutate_inner(skip_legacy_id, PauseGenOp::None, f)
    }

    fn mutate_inner<T>(
        &self,
        skip_legacy_id: Option<&str>,
        pause_op: PauseGenOp<'_>,
        f: impl FnOnce(&mut GatewayStore) -> Result<T>,
    ) -> Result<T> {
        let moved = self.move_legacy_tokens_to_store(skip_legacy_id)?;
        let mut guard = self.store.write().unwrap_or_else(|e| e.into_inner());
        let mut next = GatewayStore {
            gateways: guard.gateways.clone(),
            pending_secret_deletions: guard.pending_secret_deletions.clone(),
        };
        for g in &mut next.gateways {
            if moved.iter().any(|id| id == &g.id) {
                g.auth_token = None;
            }
        }
        let out = f(&mut next)?;
        self.persist(&next)?;
        self.ssh_previews.reserve_configured(&next.gateways);
        *guard = next;
        match pause_op {
            PauseGenOp::None => {}
            PauseGenOp::Bump(id) => {
                self.pause_generations.lock().unwrap_or_else(|e| e.into_inner()).bump(id);
            }
            PauseGenOp::Prune(id) => {
                self.pause_generations.lock().unwrap_or_else(|e| e.into_inner()).prune(id);
            }
        }
        self.changes.send_modify(|version| *version = version.wrapping_add(1));
        Ok(out)
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, GatewayStore> {
        self.store.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Populate `has_auth_token` / `token_unreadable_reason` and strip `auth_token` in store mode.
    /// Called outside the registry lock.
    fn enrich_for_read(&self, mut config: GatewayConfig) -> GatewayConfig {
        if config.credential_is_password() {
            config.auth_token = None;
            (config.has_auth_token, config.token_unreadable_reason) = match self.read_gateway_session(&config.id) {
                Ok(Some(s)) => (s.matches_gateway(&config), None),
                Ok(None) => (false, None),
                Err(e) => { tracing::warn!(gateway = %config.id, "session store read failed: {e}"); (false, Some(UNREADABLE_TOKEN_REASON.into())) }
            };
            return config;
        }
        let Some(secret_store) = &self.secret_store else {
            config.has_auth_token = config.credential().is_some();
            config.token_unreadable_reason = None;
            return config;
        };
        let legacy_token = config.auth_token.take();
        match secret_store.read(gateway_token_secret_name(&config.id)) {
            Ok(Some(bytes)) => {
                let valid = String::from_utf8(bytes)
                    .ok()
                    .is_some_and(|s| !s.trim().is_empty());
                config.has_auth_token = valid;
                config.token_unreadable_reason = None;
            }
            Ok(None) => {
                config.has_auth_token = legacy_token.as_deref().map(str::trim).is_some_and(|t| !t.is_empty());
                config.token_unreadable_reason = None;
            }
            Err(e) => {
                tracing::warn!(gateway = %config.id, "secret store read failed: {e}");
                config.has_auth_token = false;
                config.token_unreadable_reason = Some(UNREADABLE_TOKEN_REASON.into());
            }
        }
        config
    }

    /// Read the credential to present on the wire for `gateway_id`. Called outside the registry lock.
    /// Never reads `gateway-session/<id>` (D3 isolation).
    pub(crate) fn resolve_gateway_credential(&self, gateway_id: &str) -> Option<String> {
        let (is_password, legacy) = {
            let guard = self.read();
            match guard.gateways.iter().find(|g| g.id == gateway_id) {
                Some(g) => (g.credential_is_password(), g.credential().map(str::to_owned)),
                None => (false, None),
            }
        };
        if is_password {
            return None;
        }
        let Some(secret_store) = &self.secret_store else {
            return legacy;
        };
        match secret_store.read(gateway_token_secret_name(gateway_id)) {
            Ok(Some(bytes)) => String::from_utf8(bytes)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            Ok(None) => legacy,
            Err(e) => {
                tracing::warn!(gateway = %gateway_id, "secret store read failed while dialling: {e}");
                None
            }
        }
    }
}

fn clear_pending_deletions_for(store: &mut GatewayStore, config: &GatewayConfig) {
    let token_slot = gateway_token_secret_name(&config.id);
    let p2p_slot = config
        .p2p_device_key_id
        .as_deref()
        .map(p2p_device_key_secret_name);
    store.pending_secret_deletions.retain(|pending| {
        !(pending.kind == PendingSecretKind::GatewayToken && pending.name == token_slot)
            && !(pending.kind == PendingSecretKind::P2pDeviceKey
                && p2p_slot.as_deref() == Some(pending.name.as_str()))
    });
}

fn validate_pinned_ca(pem: &str) -> Result<()> {
    // Decode every certificate block in the bundle to DER and validate through the active TLS
    // stack via `from_der` (never `from_pem`, which panics on iOS).
    let _ders = crate::tls::decode_pem_certificates_der(pem)?;
    #[cfg(feature = "tls-rustls")]
    {
        crate::tls::parse_pinned_ca_certs(pem)?;
    }
    #[cfg(not(feature = "tls-rustls"))]
    {
        crate::tls::parse_native_pinned_ca_certs(pem)?;
    }
    Ok(())
}

fn validate(config: &GatewayConfig) -> Result<()> {
    let invalid = |message: &str| Err(HermesError::InvalidConfig { message: message.into() });
    if config.id.trim().is_empty() {
        return invalid("gateway id must not be empty");
    }
    if config.name.trim().is_empty() {
        return invalid("gateway name must not be empty");
    }
    if config.operator_name.trim().is_empty() {
        return invalid("operator_name must not be empty");
    }
    if config.credential_kind != CREDENTIAL_SESSION_TOKEN
        && config.credential_kind != CREDENTIAL_TICKET
        && config.credential_kind != CREDENTIAL_PASSWORD
    {
        return invalid(&format!(
            "unknown credential kind {:?} (expected \"session_token\", \"ticket\", or \"password\")",
            config.credential_kind
        ));
    }
    if config.credential_is_password() {
        if config.mode != MODE_REMOTE { return invalid("password credential is only supported in remote (Direct) mode"); }
        if config.auth_token.is_some() { return invalid("auth_token must be None when credential_kind is \"password\""); }
    }
    match config.mode.as_str() {
        MODE_REMOTE => {
            if config.credential_is_password() {
                normalize_password_endpoint(&config.endpoint)?;
            } else {
                crate::client::websocket_url(&config.endpoint)?;
            }
        }
        MODE_SSH => {
            crate::ssh::validate_ssh_config(config)?;
            // Only path and query matter in SSH mode, but they must still parse.
            crate::client::websocket_url(&config.endpoint)?;
        }
        MODE_P2P => {
            let Some(ref server_key) = config.p2p_server_key else {
                return invalid("P2P gateway requires p2p_server_key");
            };
            if hex_decode_lower_fixed::<32>(server_key).is_none() {
                return invalid("p2p_server_key must be 64 lowercase hex characters");
            }
            if config.p2p_device_key_id.as_deref().map(str::trim).is_none_or(str::is_empty) {
                return invalid("P2P gateway requires p2p_device_key_id");
            }
            if let Some(ref pubkey) = config.p2p_device_public_key {
                if hex_decode_lower_fixed::<32>(pubkey).is_none() {
                    return invalid("p2p_device_public_key must be 64 lowercase hex characters");
                }
            }
            if let Some(ref bootstrap) = config.p2p_bootstrap {
                validate_bootstrap_list(bootstrap)
                    .map_err(|e| HermesError::InvalidConfig { message: e.message().to_owned() })?;
            }
        }
        other => return invalid(&format!("unknown gateway mode {other:?} (expected \"remote\", \"ssh\", or \"p2p\")")),
    }
    if let Some(pem) = &config.pinned_ca_pem {
        validate_pinned_ca(pem)?;
    }
    Ok(())
}

/// Copy authoritative P2P identity & pairing fields from `stored` onto `target`.
fn preserve_p2p_fields(target: &mut GatewayConfig, stored: &GatewayConfig) {
    target.p2p_server_key = stored.p2p_server_key.clone();
    target.p2p_bootstrap = stored.p2p_bootstrap.clone();
    target.p2p_device_key_id = stored.p2p_device_key_id.clone();
    target.p2p_device_public_key = stored.p2p_device_public_key.clone();
    target.p2p_label = stored.p2p_label.clone();
    target.p2p_pending = stored.p2p_pending;
    target.p2p_invite_id = stored.p2p_invite_id.clone();
    if let Some(ref pk) = target.p2p_server_key {
        target.endpoint = format!("p2p://{}", short_key_fingerprint(pk));
    }
}

/// Fill defaults the UI may leave blank: an SSH gateway's endpoint, empty optional SSH fields.
fn normalize(mut config: GatewayConfig) -> GatewayConfig {
    let trim = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    config.ssh_host = trim(config.ssh_host);
    config.ssh_user = trim(config.ssh_user);
    config.ssh_key_path = trim(config.ssh_key_path);
    config.ssh_key_id = trim(config.ssh_key_id);
    config.pinned_ca_pem = trim(config.pinned_ca_pem);
    config.p2p_server_key = trim(config.p2p_server_key).map(|s| s.to_ascii_lowercase());
    config.p2p_device_key_id = trim(config.p2p_device_key_id);
    config.p2p_device_public_key = trim(config.p2p_device_public_key).map(|s| s.to_ascii_lowercase());
    config.p2p_label = trim(config.p2p_label);
    config.p2p_invite_id = trim(config.p2p_invite_id);
    config.auth_username = trim(config.auth_username);
    if config.credential_kind.trim().is_empty() {
        config.credential_kind = CREDENTIAL_SESSION_TOKEN.into();
    }
    if !config.credential_is_password() { config.auth_username = None; }
    else if config.mode == MODE_REMOTE { if let Ok(url) = normalize_password_endpoint(&config.endpoint) { config.endpoint = url.to_string(); } }
    if config.mode == MODE_SSH && config.endpoint.trim().is_empty() {
        config.endpoint = crate::ssh::default_ssh_endpoint(config.ssh_remote_port);
    }
    if config.mode == MODE_P2P {
        config.ssh_host = None;
        config.ssh_user = None;
        config.ssh_port = None;
        config.ssh_key_path = None;
        config.ssh_key_id = None;
        config.ssh_remote_port = None;
        if config.endpoint.trim().is_empty() {
            if let Some(ref pk) = config.p2p_server_key {
                config.endpoint = format!("p2p://{}", short_key_fingerprint(pk));
            }
        }
    }
    config
}

impl MultiGatewayManager {
    fn open_with(
        config_dir: String,
        secret_store: Option<Arc<dyn SecretStore>>,
        p2p_key_store: Option<Arc<dyn SecretStore>>,
    ) -> Result<Arc<Self>> {
        let config_dir = PathBuf::from(config_dir);
        let store = Self::load(&config_dir.join(GATEWAYS_FILE))?;
        let manager = Self::build(Some(config_dir), store, secret_store, p2p_key_store);
        if manager.secret_store.is_some() || manager.p2p_key_store.is_some() {
            manager.flush_pending_secret_deletions();
        }
        Ok(manager)
    }
}

#[uniffi::export]
impl MultiGatewayManager {
    /// Open (or create) the registry stored in `config_dir`.
    #[uniffi::constructor]
    pub fn new(config_dir: String) -> Result<Arc<Self>> {
        Self::open_with(config_dir, None, None)
    }

    /// Open (or create) the registry stored in `config_dir` backed by a platform `SecretStore`
    /// (used for gateway tokens, SSH keys, and P2P device seeds — e.g. Android Keystore).
    #[uniffi::constructor]
    pub fn with_secret_store(config_dir: String, secret_store: Arc<dyn SecretStore>) -> Result<Arc<Self>> {
        Self::open_with(config_dir, Some(secret_store.clone()), Some(secret_store))
    }

    /// Open (or create) the registry stored in `config_dir` with a dedicated P2P key store ONLY.
    /// Does NOT change gateway token behaviour or run legacy token migration / stripping (N7, macOS).
    #[uniffi::constructor]
    pub fn with_p2p_key_store(config_dir: String, p2p_key_store: Arc<dyn SecretStore>) -> Result<Arc<Self>> {
        Self::open_with(config_dir, None, Some(p2p_key_store))
    }

    pub fn config_path(&self) -> String {
        self.path().to_string_lossy().into_owned()
    }

    /// Add a gateway. It becomes active if `is_active` is set or it is the first one.
    pub fn add_gateway(&self, config: GatewayConfig) -> Result<()> {
        let mut config = normalize(config);
        validate(&config)?;
        let stored_token = if let Some(secret_store) = &self.secret_store {
            if self.read().gateways.iter().any(|g| g.id == config.id) {
                return Err(HermesError::DuplicateGateway { id: config.id.clone() });
            }
            let token = config.auth_token.take().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
            if let Some(ref t) = token {
                secret_store.write(gateway_token_secret_name(&config.id), t.as_bytes().to_vec())?;
            }
            token.is_some()
        } else {
            false
        };
        let id = config.id.clone();
        let result = self.mutate(|store| {
            if store.gateways.iter().any(|g| g.id == config.id) {
                return Err(HermesError::DuplicateGateway { id: config.id.clone() });
            }
            store.push_gateway(config);
            Ok(())
        });
        if result.is_err() && stored_token {
            if let Some(secret_store) = &self.secret_store {
                let _ = secret_store.delete(gateway_token_secret_name(&id));
            }
        }
        result
    }

    /// Replace an existing gateway's settings (keeps its active state unless `is_active` is set).
    /// In store mode, `config.auth_token` is input-only: `Some` writes the store, `None` keeps
    /// the stored token (`clear_gateway_token` removes it).
    /// For P2P gateways, authoritative stored `p2p_*` identity and pairing fields are always
    /// preserved so editor saves can never reset `p2p_pending` or overwrite pairing state.
    pub fn update_gateway(&self, config: GatewayConfig) -> Result<()> {
        let mut config = normalize(config);
        let existing = self.read().gateways.iter().find(|g| g.id == config.id).cloned();
        if let Some(ref prev) = existing {
            if config.is_p2p() && prev.is_p2p() {
                preserve_p2p_fields(&mut config, prev);
            }
            if prev.credential_is_password() && config.credential_is_password() && same_password_target(prev, &config) && config.auth_username.is_none() {
                config.auth_username = prev.auth_username.clone();
            }
        }
        validate(&config)?;
        let Some(prev) = existing else {
            return Err(HermesError::GatewayNotFound { id: config.id.clone() });
        };
        let delete_session = prev.credential_is_password()
            && (!config.credential_is_password() || !same_password_target(&prev, &config));
        let switching_to_password = !prev.credential_is_password() && config.credential_is_password();
        let defer_session_deletion = if delete_session { self.delete_session_locked(&config.id, false)? } else { None };
        let (skip_legacy, keep_legacy_token) = if config.credential_is_password() {
            (Some(config.id.clone()), Some(false))
        } else if let Some(secret_store) = &self.secret_store {
            let new_token = config.auth_token.take().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
            if let Some(ref t) = new_token {
                secret_store.write(gateway_token_secret_name(&config.id), t.as_bytes().to_vec())?;
            }
            (new_token.as_ref().map(|_| config.id.clone()), Some(new_token.is_none()))
        } else {
            (None, None)
        };
        let id = config.id.clone();
        self.mutate_skip_legacy(skip_legacy.as_deref(), |store| {
            store.replace_slot(&config, keep_legacy_token)?;
            if let Some(name) = defer_session_deletion {
                store.push_pending(PendingSecretKind::GatewaySession, name);
            } else if delete_session {
                store.clear_pending_session(&gateway_session_secret_name(&id));
            }
            Ok(())
        })?;
        if switching_to_password && self.secret_store.is_some() {
            self.delete_secret_deferred(self.secret_store.as_ref(), PendingSecretKind::GatewayToken, gateway_token_secret_name(&id));
        }
        Ok(())
    }

    /// Remove the stored credential for `id` (leaving the gateway itself configured).
    pub fn clear_gateway_token(&self, id: String) -> Result<()> {
        let is_password = self.read().gateways.iter().find(|g| g.id == id)
            .ok_or_else(|| HermesError::GatewayNotFound { id: id.clone() })?.credential_is_password();
        if is_password { let _ = self.delete_session_locked(&id, false)?; }
        if let Some(secret_store) = &self.secret_store { secret_store.delete(gateway_token_secret_name(&id))?; }
        self.mutate(|store| {
            let slot = store.gateways.iter_mut().find(|g| g.id == id)
                .ok_or_else(|| HermesError::GatewayNotFound { id: id.clone() })?;
            slot.auth_token = None;
            Ok(())
        })
    }

    /// Remove a gateway; if it was active, the first remaining one becomes active.
    ///
    /// Deletes stored secrets (gateway token, password session, and P2P device seed) before
    /// removing the registry entry, propagating any store deletion failure while keeping the entry
    /// intact so removal can be retried. If a P2P or password gateway is removed while no store is
    /// attached, a durable cleanup record is saved in `gateways.json` and flushed once opened.
    pub fn remove_gateway(&self, id: String) -> Result<()> {
        let (p2p_key_id, was_password) = {
            let guard = self.read();
            let gateway = guard
                .gateways
                .iter()
                .find(|g| g.id == id)
                .ok_or_else(|| HermesError::GatewayNotFound { id: id.clone() })?;
            (gateway.p2p_device_key_id.clone(), gateway.credential_is_password())
        };
        let mut defer_p2p_key_deletion = None;
        let mut p2p_seed_deleted = false;
        // Delete the P2P device seed first so a P2P key-store failure keeps any gateway token and
        // registry entry completely intact for retry.
        if let Some(key_id) = p2p_key_id {
            let slot = p2p_device_key_secret_name(&key_id);
            if let Some(store) = &self.p2p_key_store {
                store.delete(slot)?;
                p2p_seed_deleted = true;
            } else {
                defer_p2p_key_deletion = Some(slot);
            }
        }
        let defer_session_deletion = if was_password { self.delete_session_locked(&id, false)? } else { None };
        let session_deleted = was_password && defer_session_deletion.is_none();
        let mut defer_token_deletion = None;
        if let Some(secret_store) = &self.secret_store {
            let slot = gateway_token_secret_name(&id);
            if let Err(err) = secret_store.delete(slot.clone()) {
                if p2p_seed_deleted || session_deleted {
                    // An earlier secret is already gone; finish removal and durably queue token
                    // deletion rather than leaving a broken gateway registered.
                    tracing::warn!(gateway_id = %id, "gateway token delete failed after earlier secret delete; deferring cleanup: {err}");
                    defer_token_deletion = Some(slot);
                } else {
                    return Err(err.into());
                }
            }
        }
        self.mutate_inner(Some(&id), PauseGenOp::Prune(&id), |store| {
            let before = store.gateways.len();
            store.gateways.retain(|g| g.id != id);
            if store.gateways.len() == before {
                return Err(HermesError::GatewayNotFound { id: id.clone() });
            }
            for (kind, name) in [
                (PendingSecretKind::P2pDeviceKey, defer_p2p_key_deletion),
                (PendingSecretKind::GatewaySession, defer_session_deletion),
                (PendingSecretKind::GatewayToken, defer_token_deletion),
            ] {
                if let Some(name) = name { store.push_pending(kind, name); }
            }
            store.normalize_active(None);
            Ok(())
        })?;
        if let Some(c) = self.session_coordinators.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            c.bump_generation();
        }
        self.flush_pending_secret_deletions();
        if let Some(dir) = &self.config_dir {
            crate::groups::purge_gateway_journal(dir, &id);
        }
        Ok(())
    }

    pub fn list_gateways(&self) -> Vec<GatewayConfig> {
        let gateways = self.read().gateways.clone();
        gateways.into_iter().map(|g| self.enrich_for_read(g)).collect()
    }

    pub fn get_gateway(&self, id: String) -> Option<GatewayConfig> {
        let gateway = self.read().gateways.iter().find(|g| g.id == id).cloned();
        gateway.map(|g| self.enrich_for_read(g))
    }

    pub fn get_active_gateway(&self) -> Option<GatewayConfig> {
        let gateway = self.read().gateways.iter().find(|g| g.is_active).cloned();
        gateway.map(|g| self.enrich_for_read(g))
    }

    pub fn set_active_gateway(&self, id: String) -> Result<()> {
        self.mutate(|store| {
            if !store.gateways.iter().any(|g| g.id == id) {
                return Err(HermesError::GatewayNotFound { id: id.clone() });
            }
            store.normalize_active(Some(&id));
            Ok(())
        })
    }
}

impl MultiGatewayManager {
    pub(crate) fn active_gateway_id(&self) -> Option<String> {
        self.read()
            .gateways
            .iter()
            .find(|g| g.is_active)
            .map(|g| g.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_gateway_prunes_pause_generations() {
        let manager = MultiGatewayManager::in_memory();
        let gw: GatewayConfig = serde_json::from_value(serde_json::json!({
            "id": "gw-prune", "name": "Prune", "endpoint": "wss://example.com/api/ws",
            "auth_token": null, "operator_name": "Ana", "is_active": true,
            "mode": "remote", "credential_kind": "session_token"
        })).unwrap();
        manager.add_gateway(gw).unwrap();
        manager.set_gateway_paused("gw-prune", true).unwrap();
        assert!(manager.pause_generations.lock().unwrap().by_gateway.contains_key("gw-prune"));
        manager.remove_gateway("gw-prune".into()).unwrap();
        assert!(!manager.pause_generations.lock().unwrap().by_gateway.contains_key("gw-prune"));

        // A token captured before Pause -> Delete stays cancelled even after the entry is pruned.
        let gw2: GatewayConfig = serde_json::from_value(serde_json::json!({
            "id": "gw-prune-2", "name": "Prune2", "endpoint": "wss://example.com/api/ws",
            "auth_token": null, "operator_name": "Ana", "is_active": true,
            "mode": "remote", "credential_kind": "session_token"
        })).unwrap();
        manager.add_gateway(gw2).unwrap();
        let token = manager.pause_token("gw-prune-2").unwrap();
        manager.set_gateway_paused("gw-prune-2", true).unwrap();
        manager.remove_gateway("gw-prune-2".into()).unwrap();
        assert!(!manager.pause_generations.lock().unwrap().by_gateway.contains_key("gw-prune-2"));
        assert!(manager.check_pause_generation("gw-prune-2", &token).is_err());
    }
}
