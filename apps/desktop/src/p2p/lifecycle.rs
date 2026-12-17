//! Sleep, wake and network changes for P2P (N9). Before the Mac sleeps, the worklet suspends its
//! DHT; on waking it resumes and every gateway's socket is checked; when the network changes, the
//! DHT announces itself again and the sockets are checked. Changes run one at a time, and a later
//! sleep or wake wins over an earlier one still waiting its turn.
//!
//! macOS delivers sleep, wake, and `NWPathMonitor` network-path updates (`system.rs`) without any
//! background polling thread, and network monitoring runs only while at least one P2P gateway is
//! configured.

use std::{
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc},
    time::Duration,
};

use hermes_core::HermesClient;
use tokio::runtime::Handle;

/// Maximum time `sleep()` waits synchronously for `p2p_suspend().await` to send its frame before
/// returning control to macOS `NSWorkspaceWillSleepNotification`.
const SLEEP_SYNC_TIMEOUT: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEvent {
    Suspended,
    Resumed,
}

static CONTROL: OnceLock<Control> = OnceLock::new();

struct Control {
    runtime: Handle,
    client: Arc<HermesClient>,
    on_event: Arc<dyn Fn(LifecycleEvent) + Send + Sync>,
    state: Arc<Mutex<LifecycleState>>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// Pure coalescing state machine for sleep/wake/network/shutdown transitions.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifecycleState {
    asleep: bool,
    has_p2p: bool,
    closed: bool,
    change: u64,
}

impl LifecycleState {
    pub fn set_has_p2p(&mut self, has_p2p: bool) -> bool {
        if self.closed {
            self.has_p2p = false;
            return false;
        }
        let changed = self.has_p2p != has_p2p;
        self.has_p2p = has_p2p;
        changed
    }

    pub fn request_sleep_state(&mut self, asleep: bool) -> Option<u64> {
        if self.closed {
            return None;
        }
        self.asleep = asleep;
        self.change = self.change.wrapping_add(1);
        Some(self.change)
    }

    pub fn should_run_sleep_change(&self, seq: u64) -> bool {
        !self.closed && self.change == seq
    }

    pub fn should_run_network_change(&self) -> bool {
        !self.closed && !self.asleep && self.has_p2p
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.has_p2p = false;
        self.change = self.change.wrapping_add(1);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From here on, sleep, wake and network changes reach `client`, on `runtime` (the core's).
pub fn start(
    runtime: Handle,
    client: Arc<HermesClient>,
    on_event: impl Fn(LifecycleEvent) + Send + Sync + 'static,
) {
    let control = Control {
        runtime,
        client,
        on_event: Arc::new(on_event),
        state: Arc::default(),
        turn: Arc::default(),
    };
    let _ = CONTROL.set(control);
}

/// Records whether any P2P gateways are currently configured.
pub fn set_has_p2p(has_p2p: bool) {
    if let Some(control) = CONTROL.get() {
        lock(&control.state).set_has_p2p(has_p2p);
    }
}

/// Suspends P2P before macOS sleeps, waiting briefly so the suspend frame flushes before the
/// process freezes.
pub fn sleep() {
    change(true, Some(SLEEP_SYNC_TIMEOUT));
}

pub fn wake() {
    change(false, None);
}

/// Called by `system.rs` (`NWPathMonitor`) when the active network path changes.
pub fn on_network_changed() {
    let Some(control) = CONTROL.get() else {
        return;
    };
    if !lock(&control.state).should_run_network_change() {
        return;
    }
    let client = control.client.clone();
    let (state, turn) = (control.state.clone(), control.turn.clone());
    control.runtime.spawn(async move {
        let _turn = turn.lock().await;
        if lock(&state).should_run_network_change() {
            client.network_changed().await;
        }
    });
}

/// Quitting: stop accepting lifecycle transitions and shut down the worklet child process.
pub fn shutdown() {
    if let Some(control) = CONTROL.get() {
        lock(&control.state).close();
        control.client.shutdown_p2p();
    }
}

fn change(asleep: bool, sync_wait: Option<Duration>) {
    let Some(control) = CONTROL.get() else {
        return;
    };
    let Some(seq) = lock(&control.state).request_sleep_state(asleep) else {
        return;
    };
    let (done_tx, done_rx) = if sync_wait.is_some() {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let client = control.client.clone();
    let on_event = control.on_event.clone();
    let (state, turn) = (control.state.clone(), control.turn.clone());
    control.runtime.spawn(async move {
        let _turn = turn.lock().await;
        if lock(&state).should_run_sleep_change(seq) {
            if asleep {
                client.p2p_suspend().await;
                on_event(LifecycleEvent::Suspended);
            } else {
                client.app_foregrounded().await;
                on_event(LifecycleEvent::Resumed);
            }
        }
        if let Some(tx) = done_tx {
            let _ = tx.try_send(());
        }
    });
    if let (Some(timeout), Some(rx)) = (sync_wait, done_rx) {
        let _ = rx.recv_timeout(timeout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_wake_coalesces_to_the_latest_transition() {
        let mut state = LifecycleState::default();
        let sleep_seq = state.request_sleep_state(true).unwrap();
        assert!(state.should_run_sleep_change(sleep_seq));

        // A wake arrives before sleep starts running: sleep is superseded.
        let wake_seq = state.request_sleep_state(false).unwrap();
        assert!(!state.should_run_sleep_change(sleep_seq));
        assert!(state.should_run_sleep_change(wake_seq));
    }

    #[test]
    fn network_changes_only_fire_when_awake_open_and_p2p_configured() {
        let mut state = LifecycleState::default();
        assert!(!state.should_run_network_change());

        assert!(state.set_has_p2p(true));
        assert!(!state.set_has_p2p(true));
        assert!(state.should_run_network_change());

        state.request_sleep_state(true);
        assert!(!state.should_run_network_change());

        state.request_sleep_state(false);
        assert!(state.should_run_network_change());

        assert!(state.set_has_p2p(false));
        assert!(!state.should_run_network_change());
    }

    #[test]
    fn shutdown_suppresses_queued_and_future_transitions() {
        let mut state = LifecycleState::default();
        state.set_has_p2p(true);
        let pending = state.request_sleep_state(false).unwrap();
        assert!(state.should_run_sleep_change(pending));

        state.close();
        assert!(!state.should_run_sleep_change(pending));
        assert!(!state.should_run_network_change());
        assert!(state.request_sleep_state(true).is_none());
        assert!(!state.set_has_p2p(true));
    }
}
