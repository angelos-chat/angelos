//! The only local listeners in the built-in SSH transport. A lease is scoped to an
//! authenticated session, a remote loopback port, and a listener generation.

use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, Weak,
};

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::error::{HermesError, Result};
use crate::ssh_client::{failure, Session};

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
const MAX_PEERS_PER_PREVIEW: usize = 32;

pub(crate) fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SshPreview {
    pub local_port: u16,
    pub remote_port: u16,
    pub generation: u64,
    pub lease_id: String,
}

#[derive(Default)]
pub(crate) struct PreviewState {
    forwards: HashMap<u16, Forward>,
}

struct Forward {
    task: JoinHandle<()>,
    local_port: u16,
    generation: u64,
    leases: HashSet<String>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn stop(mut forward: Forward) {
    forward.task.abort();
    let _ = (&mut forward.task).await;
}

impl PreviewState {
    pub fn retire_all(&mut self) {
        self.forwards.clear();
    }
}

/// Different configured names and SSH login ports do not prove separate remote loopback
/// namespaces. Conservatively reserve the union of known API ports in this manager.
#[derive(Default)]
pub(crate) struct Reservations(Mutex<ReservedPorts>);

#[derive(Default)]
struct ReservedPorts {
    ports: HashSet<u16>,
    sessions: Vec<Weak<Session>>,
}

impl Reservations {
    pub fn reserve_configured(&self, gateways: &[crate::GatewayConfig]) {
        let ports = gateways
            .iter()
            .filter(|gateway| gateway.is_ssh())
            .map(|gateway| gateway.remote_port());
        drop(self.reserve(ports));
    }

    pub async fn reserve_discovered(&self, port: u16) {
        for forward in self.reserve([port]) {
            stop(forward).await;
        }
    }

    pub fn ports(&self) -> Vec<u16> {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.ports.iter().copied().collect()
    }

    fn reserve(&self, ports: impl IntoIterator<Item = u16>) -> Vec<Forward> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let added: Vec<_> = ports
            .into_iter()
            .filter(|port| state.ports.insert(*port))
            .collect();
        let mut retired = Vec::new();
        state.sessions.retain(|session| {
            let Some(session) = session.upgrade() else {
                return false;
            };
            let mut preview = session.preview.lock().unwrap_or_else(|e| e.into_inner());
            for port in &added {
                if let Some(forward) = preview.forwards.remove(port) {
                    forward.task.abort();
                    retired.push(forward);
                }
            }
            true
        });
        retired
    }

    pub fn preview(&self, session: &Arc<Session>, port: u16) -> Result<SshPreview> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if port == 0 || state.ports.contains(&port) {
            return Err(HermesError::InvalidConfig {
                message: "This port cannot be used for an SSH preview.".into(),
            });
        }
        let preview = session.preview(port)?;
        state.sessions.retain(|session| session.strong_count() != 0);
        let weak = Arc::downgrade(session);
        if !state.sessions.iter().any(|session| session.ptr_eq(&weak)) {
            state.sessions.push(weak);
        }
        Ok(preview)
    }
}

impl Session {
    fn preview(self: &Arc<Self>, remote_port: u16) -> Result<SshPreview> {
        let mut state = self.preview.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_closed() {
            return Err(HermesError::NotConnected);
        }
        let forward = match state.forwards.entry(remote_port) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                    .map_err(|_| failure("Could not bind the loopback preview listener."))?;
                listener.set_nonblocking(true)?;
                let local_port = listener.local_addr()?.port();
                let listener = TcpListener::from_std(listener)?;
                let task = tokio::spawn(run(
                    listener,
                    Arc::downgrade(self),
                    self.ended(),
                    remote_port,
                ));
                entry.insert(Forward {
                    task,
                    local_port,
                    generation: next_generation(),
                    leases: HashSet::new(),
                })
            }
        };
        let lease_id = uuid::Uuid::new_v4().to_string();
        forward.leases.insert(lease_id.clone());
        Ok(SshPreview {
            local_port: forward.local_port,
            remote_port,
            generation: forward.generation,
            lease_id,
        })
    }

    pub async fn release_preview(&self, preview: SshPreview) {
        let retired = {
            let mut state = self.preview.lock().unwrap_or_else(|e| e.into_inner());
            match state.forwards.get_mut(&preview.remote_port) {
                Some(forward) if forward.generation == preview.generation => {
                    forward.leases.remove(&preview.lease_id);
                    if forward.leases.is_empty() {
                        state.forwards.remove(&preview.remote_port)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(forward) = retired {
            stop(forward).await;
        }
    }
}

async fn run(
    listener: TcpListener,
    session: Weak<Session>,
    mut ended: watch::Receiver<bool>,
    port: u16,
) {
    let mut peers = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = ended.changed() => return,
            _ = peers.join_next(), if !peers.is_empty() => {},
            accepted = listener.accept() => {
                let Ok((mut local, _)) = accepted else { return };
                if peers.len() >= MAX_PEERS_PER_PREVIEW {
                    continue;
                }
                let session = session.clone();
                peers.spawn(async move {
                    let Some(session) = session.upgrade() else { return };
                    let remote = session.open_preview_channel(port).await;
                    drop(session);
                    if let Ok(mut remote) = remote {
                        // A preview forwards only this peer's bytes. It has no gateway auth.
                        let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                    }
                });
            }
        }
    }
}
