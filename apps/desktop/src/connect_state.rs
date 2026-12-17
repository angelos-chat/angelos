//! Pure per-gateway connection ownership and generation fencing for `gateway::Worker`.
//!
//! Kept GPUI-free so every cancellation, gateway-switch, stale-completion, and SSH-retry race
//! is unit-tested in `portable/`.

use std::collections::HashMap;

/// Active foreground `Request::Connect` tracked by `ConnectCoordinator`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveConnect {
    pub id: String,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryPhase {
    Waiting,
    DiallingSsh,
    ConnectingTunnel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryRecord {
    pub generation: u64,
    pub attempt: u32,
    pub phase: RetryPhase,
}

/// Side effects the worker must execute when a previous foreground connect is cancelled.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CancelEffect {
    /// Abort and immediately disconnect this gateway in core so it is never left at `Connecting`.
    pub cancel_gateway: Option<String>,
}

/// Side effects the worker must execute when cancelling a gateway's SSH retry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetryCancelEffect {
    /// Abort the retry's background task (`ssh::connect` or `connect_tunneled`), if one is running.
    pub abort_retry: bool,
    /// True if the retry was already inside `client.connect_tunneled`, so core must disconnect.
    pub disconnect_core: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectFinishAction {
    /// Normal completion of the currently active foreground `Request::Connect`.
    ApplyActive,
    /// Focus moved to the same gateway via `ShowGateway`/`Focus` while its connect was finishing:
    /// preserve any SSH tunnel and refresh registry on P2P, without clobbering UI focus or
    /// disconnecting the live connection.
    AdoptSameGateway,
    /// Superseded or cancelled generation: drop any tunnel and never touch `client.disconnect`.
    IgnoreStale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetrySshDecision {
    /// SSH login succeeded for the current retry generation; proceed to `connect_tunneled`.
    ConnectTunnel { generation: u64 },
    /// SSH login failed for the current retry generation.
    Failed { next_attempt: u32 },
    /// Retry was cancelled or superseded by a manual connect; never touch `client`.
    IgnoreStale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryConnectDecision {
    /// Tunnelled connection succeeded for the current retry generation; install tunnel.
    Connected,
    /// Tunnelled connection failed for the current retry generation.
    Failed { next_attempt: u32 },
    /// Retry was cancelled or superseded; drop the tunnel and never touch `client`.
    IgnoreStale,
}

/// Coordinates manual connects and automatic SSH retries so at most one authoritative generation
/// owns each gateway's core connection state at any instant.
#[derive(Default)]
pub struct ConnectCoordinator {
    next_gen: u64,
    gateway_gen: HashMap<String, u64>,
    active_connect: Option<ActiveConnect>,
    background_connects: HashMap<String, u64>,
    retries: HashMap<String, RetryRecord>,
    core_reconnect: HashMap<String, u64>,
}

impl ConnectCoordinator {
    fn bump_gateway(&mut self, id: &str) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        if self.next_gen == 0 {
            self.next_gen = 1;
        }
        self.gateway_gen.insert(id.to_owned(), self.next_gen);
        self.core_reconnect.remove(id);
        self.next_gen
    }

    /// Marks `id` at `generation` as waiting for core's `reconnect_loop` after an initial connect
    /// that did not finish (P2P asleep, or a failure that may pass), so `complete_connect` (sidebar,
    /// commands catalog, registry refresh) runs on the first `Connected` status for it.
    pub fn await_core_reconnect(&mut self, id: &str, generation: u64) {
        if self.gateway_gen.get(id).copied() == Some(generation) {
            self.core_reconnect.insert(id.to_owned(), generation);
        }
    }

    /// Consumes a pending core-reconnect marker if `id`'s generation is still current and no
    /// foreground manual connect owns `id`.
    pub fn take_core_reconnect(&mut self, id: &str) -> bool {
        let Some(generation) = self.core_reconnect.remove(id) else {
            return false;
        };
        self.gateway_gen.get(id).copied() == Some(generation)
            && self.active_connect.as_ref().is_none_or(|p| p.id != id)
            && !self.background_connects.contains_key(id)
    }

    #[allow(dead_code)]
    pub fn active_connect(&self) -> Option<&ActiveConnect> {
        self.active_connect.as_ref()
    }

    /// Starts a background connect (e.g. after Resume) without cancelling the active foreground
    /// connect. Returns `None` if a connect for `id` is already in flight (idempotent).
    pub fn begin_background_connect(&mut self, id: &str) -> Option<u64> {
        if self.active_connect.as_ref().is_some_and(|p| p.id == id)
            || self.background_connects.contains_key(id)
        {
            return None;
        }
        let _ = self.cancel_retry(id);
        let generation = self.bump_gateway(id);
        self.background_connects.insert(id.to_owned(), generation);
        Some(generation)
    }

    /// Prepares for a manual `Request::Connect { id, force }`.
    ///
    /// Returns `(cancel_previous_connect, cancel_target_retry, reuse_in_flight)`.
    /// When `reuse_in_flight` is `true`, an identical non-forced connect for `id` is already in
    /// flight and should be allowed to finish instead of being torn down.
    pub fn prepare_connect(
        &mut self,
        id: &str,
        force: bool,
    ) -> (CancelEffect, RetryCancelEffect, bool) {
        if !force && self.active_connect.as_ref().is_some_and(|p| p.id == id) {
            return (CancelEffect::default(), RetryCancelEffect::default(), true);
        }
        let mut cancel = CancelEffect::default();
        if let Some(prev) = self.active_connect.take() {
            self.bump_gateway(&prev.id);
            cancel.cancel_gateway = Some(prev.id);
        }
        if !force && let Some(generation) = self.background_connects.remove(id) {
            self.active_connect = Some(ActiveConnect {
                id: id.to_owned(),
                generation,
            });
            return (cancel, RetryCancelEffect::default(), true);
        }
        self.background_connects.remove(id);
        let retry = self.cancel_retry(id);
        (cancel, retry, false)
    }

    /// Starts a new fresh foreground connect for `id` and returns its generation token.
    pub fn begin_fresh_connect(&mut self, id: &str) -> u64 {
        self.background_connects.remove(id);
        let generation = self.bump_gateway(id);
        self.active_connect = Some(ActiveConnect {
            id: id.to_owned(),
            generation,
        });
        generation
    }

    /// Handles `Request::ShowGateway(id)` or `Request::Focus { gateway: id, .. }`.
    ///
    /// Cancels and disconnects any in-flight connect to a *different* gateway, while leaving an
    /// in-flight/just-finished connect to the *same* gateway alive so it is never disconnected.
    pub fn on_focus_gateway(&mut self, id: &str) -> CancelEffect {
        let Some(prev) = self.active_connect.take() else {
            return CancelEffect::default();
        };
        if prev.id == id {
            CancelEffect::default()
        } else {
            self.bump_gateway(&prev.id);
            CancelEffect {
                cancel_gateway: Some(prev.id),
            }
        }
    }

    /// Decides how to handle a completed background `Request::Connect` outcome.
    pub fn finish_connect(&mut self, id: &str, generation: u64) -> ConnectFinishAction {
        if self
            .active_connect
            .as_ref()
            .is_some_and(|p| p.id == id && p.generation == generation)
        {
            self.active_connect = None;
            return ConnectFinishAction::ApplyActive;
        }
        if self.background_connects.get(id).copied() == Some(generation) {
            self.background_connects.remove(id);
        }
        if self.gateway_gen.get(id).copied() == Some(generation) {
            ConnectFinishAction::AdoptSameGateway
        } else {
            ConnectFinishAction::IgnoreStale
        }
    }

    /// Schedules an SSH retry for `id` unless a foreground or background connect owns `id`.
    pub fn schedule_retry(&mut self, id: &str, attempt: u32) -> Option<u64> {
        if self.active_connect.as_ref().is_some_and(|p| p.id == id)
            || self.background_connects.contains_key(id)
        {
            return None;
        }
        let generation = self.bump_gateway(id);
        self.retries.insert(
            id.to_owned(),
            RetryRecord {
                generation,
                attempt,
                phase: RetryPhase::Waiting,
            },
        );
        Some(generation)
    }

    /// Transitions a waiting SSH retry to `DiallingSsh`, returning its generation if still valid.
    pub fn begin_retry_ssh(&mut self, id: &str) -> Option<u64> {
        let expected = self.gateway_gen.get(id).copied()?;
        let record = self.retries.get_mut(id)?;
        if record.phase != RetryPhase::Waiting || record.generation != expected {
            return None;
        }
        record.phase = RetryPhase::DiallingSsh;
        Some(record.generation)
    }

    /// Handles completion of `ssh::connect` for a retry BEFORE `connect_tunneled` is called.
    pub fn on_retry_ssh_done(&mut self, id: &str, generation: u64, ok: bool) -> RetrySshDecision {
        let current = self.gateway_gen.get(id).copied() == Some(generation)
            && self
                .retries
                .get(id)
                .is_some_and(|r| r.generation == generation && r.phase == RetryPhase::DiallingSsh);
        if !current {
            return RetrySshDecision::IgnoreStale;
        }
        if ok {
            if let Some(record) = self.retries.get_mut(id) {
                record.phase = RetryPhase::ConnectingTunnel;
            }
            RetrySshDecision::ConnectTunnel { generation }
        } else {
            let attempt = self
                .retries
                .remove(id)
                .map(|r| r.attempt.saturating_add(1))
                .unwrap_or(1);
            RetrySshDecision::Failed {
                next_attempt: attempt,
            }
        }
    }

    /// Handles completion of `client.connect_tunneled` for an SSH retry.
    pub fn on_retry_tunnel_connected(
        &mut self,
        id: &str,
        generation: u64,
        ok: bool,
    ) -> RetryConnectDecision {
        let current = self.gateway_gen.get(id).copied() == Some(generation)
            && self.retries.get(id).is_some_and(|r| {
                r.generation == generation && r.phase == RetryPhase::ConnectingTunnel
            });
        if !current {
            return RetryConnectDecision::IgnoreStale;
        }
        let record = self.retries.remove(id);
        if ok {
            RetryConnectDecision::Connected
        } else {
            RetryConnectDecision::Failed {
                next_attempt: record.map(|r| r.attempt.saturating_add(1)).unwrap_or(1),
            }
        }
    }

    /// Cancels any scheduled or in-flight SSH retry for `id`.
    pub fn cancel_retry(&mut self, id: &str) -> RetryCancelEffect {
        let Some(record) = self.retries.remove(id) else {
            return RetryCancelEffect::default();
        };
        self.bump_gateway(id);
        RetryCancelEffect {
            abort_retry: record.phase != RetryPhase::Waiting,
            disconnect_core: record.phase == RetryPhase::ConnectingTunnel,
        }
    }

    /// Cancels any active connect or SSH retry for a removed gateway and invalidates all prior
    /// generations for `id`.
    pub fn on_remove_gateway(&mut self, id: &str) -> (CancelEffect, RetryCancelEffect) {
        let active = self.active_connect.as_ref().is_some_and(|p| p.id == id);
        if active {
            self.active_connect = None;
        }
        let background = self.background_connects.remove(id).is_some();
        let cancel = if active || background {
            CancelEffect {
                cancel_gateway: Some(id.to_owned()),
            }
        } else {
            CancelEffect::default()
        };
        let retry = self.cancel_retry(id);
        self.bump_gateway(id);
        (cancel, retry)
    }

    /// Cancels any active connect, suspended recovery, or SSH retry for a paused gateway and
    /// fences all prior generations so late completions cannot reconnect or alert (D2).
    pub fn on_pause_gateway(&mut self, id: &str) -> (CancelEffect, RetryCancelEffect) {
        self.on_remove_gateway(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_away_mid_connect_cancels_and_disconnects_previous_gateway() {
        let mut coord = ConnectCoordinator::default();
        let gen_b = coord.begin_fresh_connect("gw-b");

        // Switch to C while B is mid-dial.
        let (cancel, _, reuse) = coord.prepare_connect("gw-c", false);
        assert!(!reuse);
        assert_eq!(cancel.cancel_gateway.as_deref(), Some("gw-b"));
        let gen_c = coord.begin_fresh_connect("gw-c");

        // Switch back to B: C is cancelled & disconnected, and a new generation starts for B.
        let (cancel2, _, reuse2) = coord.prepare_connect("gw-b", false);
        assert!(!reuse2);
        assert_eq!(cancel2.cancel_gateway.as_deref(), Some("gw-c"));
        let gen_b2 = coord.begin_fresh_connect("gw-b");
        assert_ne!(gen_b, gen_b2);

        // Stale outcomes from earlier B and C attempts must be ignored without disconnecting B2.
        assert_eq!(
            coord.finish_connect("gw-b", gen_b),
            ConnectFinishAction::IgnoreStale
        );
        assert_eq!(
            coord.finish_connect("gw-c", gen_c),
            ConnectFinishAction::IgnoreStale
        );
        assert_eq!(
            coord.finish_connect("gw-b", gen_b2),
            ConnectFinishAction::ApplyActive
        );
    }

    #[test]
    fn show_or_focus_same_gateway_before_connect_finished_does_not_disconnect_it() {
        let mut coord = ConnectCoordinator::default();
        let gen_a = coord.begin_fresh_connect("gw-a");

        // ShowGateway/Focus for the same gateway arrives before `connect_finished` runs.
        let cancel = coord.on_focus_gateway("gw-a");
        assert_eq!(cancel.cancel_gateway, None);

        // When gen_a completes, it is adopted (keeps tunnel alive, never disconnects gw-a).
        assert_eq!(
            coord.finish_connect("gw-a", gen_a),
            ConnectFinishAction::AdoptSameGateway
        );
    }

    #[test]
    fn show_or_focus_other_gateway_cancels_and_disconnects_in_flight_connect() {
        let mut coord = ConnectCoordinator::default();
        let gen_b = coord.begin_fresh_connect("gw-b");

        let cancel = coord.on_focus_gateway("gw-c");
        assert_eq!(cancel.cancel_gateway.as_deref(), Some("gw-b"));
        assert_eq!(
            coord.finish_connect("gw-b", gen_b),
            ConnectFinishAction::IgnoreStale
        );
    }

    #[test]
    fn non_forced_repeat_connect_reuses_in_flight_attempt_while_forced_replaces_it() {
        let mut coord = ConnectCoordinator::default();
        let gen_1 = coord.begin_fresh_connect("gw-a");

        let (cancel, _, reuse) = coord.prepare_connect("gw-a", false);
        assert!(reuse);
        assert_eq!(cancel.cancel_gateway, None);

        let (cancel_force, _, reuse_force) = coord.prepare_connect("gw-a", true);
        assert!(!reuse_force);
        assert_eq!(cancel_force.cancel_gateway.as_deref(), Some("gw-a"));
        let gen_2 = coord.begin_fresh_connect("gw-a");

        assert_eq!(
            coord.finish_connect("gw-a", gen_1),
            ConnectFinishAction::IgnoreStale
        );
        assert_eq!(
            coord.finish_connect("gw-a", gen_2),
            ConnectFinishAction::ApplyActive
        );
    }

    #[test]
    fn obsolete_ssh_retry_is_fenced_before_connect_tunneled_and_never_replaces_manual_connect() {
        let mut coord = ConnectCoordinator::default();
        let retry_gen = coord.schedule_retry("gw-ssh", 0).unwrap();
        assert_eq!(coord.begin_retry_ssh("gw-ssh"), Some(retry_gen));

        // User triggers manual connect while SSH retry is logging in.
        let (_, retry_cancel, reuse) = coord.prepare_connect("gw-ssh", true);
        assert!(!reuse);
        assert!(retry_cancel.abort_retry);
        assert!(!retry_cancel.disconnect_core);
        let manual_gen = coord.begin_fresh_connect("gw-ssh");
        assert_eq!(
            coord.finish_connect("gw-ssh", manual_gen),
            ConnectFinishAction::ApplyActive
        );

        // Obsolete SSH retry finishes ssh::connect late: must be ignored BEFORE connect_tunneled.
        assert_eq!(
            coord.on_retry_ssh_done("gw-ssh", retry_gen, true),
            RetrySshDecision::IgnoreStale
        );
    }

    #[test]
    fn ssh_retry_in_connect_tunneled_phase_is_cancelled_and_disconnected_on_manual_connect() {
        let mut coord = ConnectCoordinator::default();
        let retry_gen = coord.schedule_retry("gw-ssh", 0).unwrap();
        assert_eq!(coord.begin_retry_ssh("gw-ssh"), Some(retry_gen));
        assert_eq!(
            coord.on_retry_ssh_done("gw-ssh", retry_gen, true),
            RetrySshDecision::ConnectTunnel {
                generation: retry_gen
            }
        );

        // Manual connect supersedes the retry while connect_tunneled is in flight.
        let (_, retry_cancel, _) = coord.prepare_connect("gw-ssh", false);
        assert!(retry_cancel.abort_retry);
        assert!(retry_cancel.disconnect_core);

        // Stale TunnelConnected outcome is ignored.
        assert_eq!(
            coord.on_retry_tunnel_connected("gw-ssh", retry_gen, true),
            RetryConnectDecision::IgnoreStale
        );
    }

    #[test]
    fn removing_gateway_invalidates_active_and_adopted_connects_and_retries() {
        let mut coord = ConnectCoordinator::default();
        let gen_a = coord.begin_fresh_connect("gw-a");
        let (cancel, retry) = coord.on_remove_gateway("gw-a");
        assert_eq!(cancel.cancel_gateway.as_deref(), Some("gw-a"));
        assert!(!retry.abort_retry);
        assert_eq!(
            coord.finish_connect("gw-a", gen_a),
            ConnectFinishAction::IgnoreStale
        );

        // Also when an active connect was adopted via ShowGateway and then removed.
        let gen_b = coord.begin_fresh_connect("gw-b");
        assert_eq!(coord.on_focus_gateway("gw-b").cancel_gateway, None);
        let _ = coord.on_remove_gateway("gw-b");
        assert_eq!(
            coord.finish_connect("gw-b", gen_b),
            ConnectFinishAction::IgnoreStale
        );
    }

    #[test]
    fn suspended_initial_connect_recovery_runs_once_and_ignores_stale_generations() {
        let mut coord = ConnectCoordinator::default();
        let gen_a = coord.begin_fresh_connect("gw-a");
        assert_eq!(
            coord.finish_connect("gw-a", gen_a),
            ConnectFinishAction::ApplyActive
        );
        coord.await_core_reconnect("gw-a", gen_a);

        // First Connected status for the matching generation triggers post-connect setup once.
        assert!(coord.take_core_reconnect("gw-a"));
        assert!(!coord.take_core_reconnect("gw-a"));

        // A newer manual connect invalidates any prior core-reconnect marker.
        let gen_b = coord.begin_fresh_connect("gw-b");
        assert_eq!(
            coord.finish_connect("gw-b", gen_b),
            ConnectFinishAction::ApplyActive
        );
        coord.await_core_reconnect("gw-b", gen_b);
        let _gen_b2 = coord.begin_fresh_connect("gw-b");
        assert!(!coord.take_core_reconnect("gw-b"));

        // Removing the gateway also clears the marker.
        let gen_c = coord.begin_fresh_connect("gw-c");
        assert_eq!(
            coord.finish_connect("gw-c", gen_c),
            ConnectFinishAction::ApplyActive
        );
        coord.await_core_reconnect("gw-c", gen_c);
        let _ = coord.on_remove_gateway("gw-c");
        assert!(!coord.take_core_reconnect("gw-c"));
    }

    #[test]
    fn pausing_gateway_fences_in_flight_connect_and_ssh_retry_then_resume_starts_cleanly() {
        let mut coord = ConnectCoordinator::default();
        let gen_1 = coord.begin_fresh_connect("gw-ssh");
        let (cancel, retry) = coord.on_pause_gateway("gw-ssh");
        assert_eq!(cancel.cancel_gateway.as_deref(), Some("gw-ssh"));
        assert!(!retry.abort_retry);
        assert_eq!(
            coord.finish_connect("gw-ssh", gen_1),
            ConnectFinishAction::IgnoreStale
        );

        // Pausing mid-SSH-retry (dialing or connecting tunnel) cancels and fences late callbacks.
        let retry_gen = coord.schedule_retry("gw-ssh", 1).unwrap();
        assert_eq!(coord.begin_retry_ssh("gw-ssh"), Some(retry_gen));
        let (_, retry_cancel) = coord.on_pause_gateway("gw-ssh");
        assert!(retry_cancel.abort_retry);
        assert_eq!(
            coord.on_retry_ssh_done("gw-ssh", retry_gen, true),
            RetrySshDecision::IgnoreStale
        );

        // Rapid resume starts a fresh generation without interference from stale ones.
        let (_, _, reuse) = coord.prepare_connect("gw-ssh", false);
        assert!(!reuse);
        let gen_2 = coord.begin_fresh_connect("gw-ssh");
        assert_ne!(gen_1, gen_2);
        assert_eq!(
            coord.finish_connect("gw-ssh", gen_2),
            ConnectFinishAction::ApplyActive
        );
    }

    #[test]
    fn background_resume_is_idempotent_keeps_active_connect_and_cancels_on_pause() {
        let mut coord = ConnectCoordinator::default();
        let gen_a = coord.begin_fresh_connect("gw-a");

        // Resuming gw-b starts a background connect without cancelling active gw-a.
        let gen_b = coord
            .begin_background_connect("gw-b")
            .expect("first resume starts background connect");
        assert_eq!(coord.active_connect().map(|a| a.id.as_str()), Some("gw-a"));

        // Second Resume for gw-b while in flight is idempotent (no duplicate connect).
        assert_eq!(coord.begin_background_connect("gw-b"), None);
        // Active gw-a also refuses a redundant background connect.
        assert_eq!(coord.begin_background_connect("gw-a"), None);

        // Background connect finishes without hijacking active gw-a.
        assert_eq!(
            coord.finish_connect("gw-b", gen_b),
            ConnectFinishAction::AdoptSameGateway
        );
        assert_eq!(
            coord.finish_connect("gw-a", gen_a),
            ConnectFinishAction::ApplyActive
        );

        // Selecting a gateway whose background resume is already in flight promotes and reuses it,
        // while cancelling any other active connect.
        let gen_other = coord.begin_fresh_connect("gw-other");
        let gen_b2 = coord
            .begin_background_connect("gw-b")
            .expect("resume starts fresh background connect");
        let (cancel, _, reuse) = coord.prepare_connect("gw-b", false);
        assert!(reuse);
        assert_eq!(cancel.cancel_gateway.as_deref(), Some("gw-other"));
        assert_eq!(
            coord.finish_connect("gw-other", gen_other),
            ConnectFinishAction::IgnoreStale
        );
        assert_eq!(
            coord.finish_connect("gw-b", gen_b2),
            ConnectFinishAction::ApplyActive
        );

        // Pausing a gateway mid-background-resume cancels and fences it.
        let gen_c = coord
            .begin_background_connect("gw-c")
            .expect("resume starts background connect for gw-c");
        let (pause_cancel, _) = coord.on_pause_gateway("gw-c");
        assert_eq!(pause_cancel.cancel_gateway.as_deref(), Some("gw-c"));
        assert_eq!(
            coord.finish_connect("gw-c", gen_c),
            ConnectFinishAction::IgnoreStale
        );
    }
}
