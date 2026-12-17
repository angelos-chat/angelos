//! Incremental pending-prompt counters for Transcript rows and Window alerts (A9).
//!
//! Window redraws (`Desktop::refresh_alerts`) read the cached total in O(1) without scanning
//! retained transcripts or parked sessions, and each prompt state change updates only the
//! affected session.

use std::{collections::{HashMap, HashSet}, hash::Hash};

use crate::kanban_model::KanbanTaskTarget;

/// `prompt::gateway::session::request`, as the core writes it.
pub fn prompt_notification_chat(id: &str) -> Option<(String, String)> {
    let mut parts = id.strip_prefix("prompt::")?.split("::");
    Some((parts.next()?.to_owned(), parts.next()?.to_owned()))
}

/// `kanban::gateway::board::task`, as the core writes it (D8, D9).
pub fn kanban_notification_target(id: &str) -> Option<KanbanTaskTarget> {
    let mut parts = id.strip_prefix("kanban::")?.splitn(3, "::");
    let (gateway, board, task_id) = (parts.next()?, parts.next()?, parts.next()?);
    (!gateway.is_empty() && !board.is_empty() && !task_id.is_empty())
        .then(|| KanbanTaskTarget { gateway: gateway.to_owned(), board: board.to_owned(), task_id: task_id.to_owned() })
}

/// Target of a pressed OS notification (`prompt::` chat or `kanban::` task, D9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationTarget {
    Chat { gateway: String, session: String },
    Kanban(KanbanTaskTarget),
}

pub fn notification_target(id: &str) -> Option<NotificationTarget> {
    prompt_notification_chat(id)
        .map(|(gateway, session)| NotificationTarget::Chat { gateway, session })
        .or_else(|| kanban_notification_target(id).map(NotificationTarget::Kanban))
}

/// Whether a queued OS notification should be presented (`willPresentNotification`):
/// suppress alerts whose gateway is currently paused (D2, D8).
pub fn should_present_notification(id: &str, paused_gateways: &HashSet<String>) -> bool {
    notification_target(id).is_none_or(|t| match t {
        NotificationTarget::Chat { gateway, .. } => !paused_gateways.contains(&gateway),
        NotificationTarget::Kanban(target) => !paused_gateways.contains(&target.gateway),
    })
}

/// Tracks open prompts within one `Transcript` in O(1) without scanning rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenPromptCounter {
    open: usize,
}

impl OpenPromptCounter {
    pub const fn new() -> Self {
        Self { open: 0 }
    }

    pub const fn count(self) -> usize {
        self.open
    }

    pub fn reset(&mut self) {
        self.open = 0;
    }

    pub fn on_open(&mut self) {
        self.open += 1;
    }

    pub fn on_close(&mut self) {
        self.open = self.open.saturating_sub(1);
    }

    pub fn on_transition(&mut self, was_open: bool, is_open: bool) {
        match (was_open, is_open) {
            (false, true) => self.on_open(),
            (true, false) => self.on_close(),
            _ => {}
        }
    }
}

/// Incremental per-session pending-prompt counts and running total across all live sessions.
///
/// Only sessions with a non-zero waiting count occupy map entries, so idle retained chats cost
/// zero work on redraws and zero work on `retain_sessions`.
#[derive(Clone, Debug)]
pub struct AlertBadge<K> {
    per_session: HashMap<K, usize>,
    total: usize,
    displayed: usize,
}

impl<K> Default for AlertBadge<K> {
    fn default() -> Self {
        Self {
            per_session: HashMap::new(),
            total: 0,
            displayed: 0,
        }
    }
}

impl<K: Eq + Hash> AlertBadge<K> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates a single changed session's waiting count in O(1).
    pub fn sync_session(&mut self, key: K, waiting: usize) {
        let prev = if waiting == 0 {
            self.per_session.remove(&key).unwrap_or(0)
        } else {
            self.per_session.insert(key, waiting).unwrap_or(0)
        };
        self.total = self.total - prev + waiting;
    }

    /// Removes a closed or deleted session in O(1).
    pub fn remove_session(&mut self, key: &K) {
        if let Some(prev) = self.per_session.remove(key) {
            self.total -= prev;
        }
    }

    /// Drops sessions that no longer pass `keep`, touching only sessions with open prompts.
    pub fn retain_sessions(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let total = &mut self.total;
        self.per_session.retain(|key, count| {
            if keep(key) {
                true
            } else {
                *total -= *count;
                false
            }
        });
    }

    /// Total open prompts across all live sessions, in O(1) (the Dock badge when it is shown again).
    pub fn total_waiting(&self) -> usize {
        self.total
    }

    /// Number of sessions currently holding at least one open prompt.
    #[cfg(test)]
    pub fn active_sessions(&self) -> usize {
        self.per_session.len()
    }

    /// Drops matching sessions (e.g. a paused gateway) and returns the updated badge if changed.
    pub fn withdraw_matching(&mut self, mut remove: impl FnMut(&K) -> bool) -> Option<usize> {
        self.retain_sessions(|key| !remove(key));
        self.take_badge_update()
    }

    /// Returns `Some(new_badge)` only when the Dock badge value has changed, in O(1).
    pub fn take_badge_update(&mut self) -> Option<usize> {
        if self.total != self.displayed {
            self.displayed = self.total;
            Some(self.total)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    type Key = (String, String);

    /// Tracks per-session prompt transitions against `AlertBadge` and `OpenPromptCounter`,
    /// counting how many session entries `AlertBadge` touches on each operation.
    struct TrackedBadgeStore {
        sessions: HashMap<Key, (Vec<bool>, OpenPromptCounter)>,
        badge_session_visits: Cell<usize>,
        badge: AlertBadge<Key>,
    }

    impl TrackedBadgeStore {
        fn new(gateway_count: usize, sessions_per_gateway: usize) -> Self {
            let mut sessions = HashMap::new();
            for g in 0..gateway_count {
                for s in 0..sessions_per_gateway {
                    sessions.insert(
                        (format!("gw-{g}"), format!("sess-{s}")),
                        (Vec::new(), OpenPromptCounter::new()),
                    );
                }
            }
            Self {
                sessions,
                badge_session_visits: Cell::new(0),
                badge: AlertBadge::new(),
            }
        }

        fn reset_visits(&self) {
            self.badge_session_visits.set(0);
        }

        fn open_prompt(&mut self, key: &Key) -> usize {
            self.badge_session_visits
                .set(self.badge_session_visits.get() + 1);
            let (prompts, counter) = self.sessions.get_mut(key).expect("session exists");
            prompts.push(true);
            counter.on_open();
            self.badge.sync_session(key.clone(), counter.count());
            prompts.len() - 1
        }

        fn close_prompt(&mut self, key: &Key, idx: usize) {
            self.badge_session_visits
                .set(self.badge_session_visits.get() + 1);
            let (prompts, counter) = self.sessions.get_mut(key).expect("session exists");
            let was_open = prompts[idx];
            prompts[idx] = false;
            counter.on_transition(was_open, false);
            self.badge.sync_session(key.clone(), counter.count());
        }

        fn reload_session(&mut self, key: &Key) {
            self.badge_session_visits
                .set(self.badge_session_visits.get() + 1);
            let (prompts, counter) = self.sessions.get_mut(key).expect("session exists");
            prompts.clear();
            counter.reset();
            self.badge.sync_session(key.clone(), counter.count());
        }

        fn close_session(&mut self, key: &Key) {
            self.badge_session_visits
                .set(self.badge_session_visits.get() + 1);
            self.sessions.remove(key);
            self.badge.remove_session(key);
        }

        fn drop_gateway(&mut self, gateway: &str) {
            self.sessions.retain(|k, _| k.0 != gateway);
            self.badge.retain_sessions(|k| {
                self.badge_session_visits
                    .set(self.badge_session_visits.get() + 1);
                k.0 != gateway
            });
        }

        fn reference_total(&self) -> usize {
            self.sessions
                .values()
                .map(|(prompts, _)| prompts.iter().filter(|&&open| open).count())
                .sum()
        }
    }

    #[test]
    fn alert_badge_tracks_incremental_counts_and_retains_only_waiting_sessions() {
        // 4 gateways x 16 retained sessions = 64 sessions total.
        let mut store = TrackedBadgeStore::new(4, 16);
        let k0: Key = ("gw-0".into(), "sess-0".into());
        let k1: Key = ("gw-1".into(), "sess-3".into());
        let k2: Key = ("gw-2".into(), "sess-9".into());

        // 1. Repeated redraw badge checks without prompt changes emit no updates.
        for _ in 0..500 {
            assert_eq!(store.badge.take_badge_update(), None);
        }
        assert_eq!(store.badge.total_waiting(), 0);
        assert_eq!(store.badge.active_sessions(), 0);

        // 2. Opening 2 prompts in k0 updates the total and deduplicates unchanged refreshes.
        let p0 = store.open_prompt(&k0);
        assert_eq!(store.badge.take_badge_update(), Some(1));
        assert_eq!(store.badge.take_badge_update(), None);
        let p1 = store.open_prompt(&k0);
        assert_eq!(store.badge.take_badge_update(), Some(2));
        assert_eq!(store.badge.total_waiting(), store.reference_total());
        assert_eq!(store.badge.active_sessions(), 1);

        // 3. Open prompts in k1 and k2, then close one prompt in k0 (idempotent second close).
        let _q0 = store.open_prompt(&k1);
        let _r0 = store.open_prompt(&k2);
        assert_eq!(store.badge.take_badge_update(), Some(4));
        store.close_prompt(&k0, p0);
        store.close_prompt(&k0, p0); // idempotent
        assert_eq!(store.badge.take_badge_update(), Some(3));
        assert_eq!(store.badge.total_waiting(), store.reference_total());
        assert_eq!(store.badge.active_sessions(), 3);

        // 4. Closing the remaining prompt in k0 removes k0 from active_sessions.
        store.close_prompt(&k0, p1);
        assert_eq!(store.badge.take_badge_update(), Some(2));
        assert_eq!(store.badge.active_sessions(), 2);
        assert_eq!(store.badge.total_waiting(), store.reference_total());

        // 5. Dropping gw-1 visits ONLY active waiting sessions (2), NOT all 64 retained sessions.
        store.reset_visits();
        store.drop_gateway("gw-1");
        assert_eq!(store.badge.take_badge_update(), Some(1));
        assert_eq!(
            store.badge_session_visits.get(),
            2,
            "retain_sessions must inspect only sessions with open prompts, not all 64 retained chats"
        );
        assert_eq!(store.badge.total_waiting(), store.reference_total());

        // 6. Reloading k2 resets its count to 0; closing an idle session keeps total exact.
        store.reload_session(&k2);
        assert_eq!(store.badge.take_badge_update(), Some(0));
        store.close_session(&k0);
        assert_eq!(store.badge.take_badge_update(), None);
        assert_eq!(store.badge.active_sessions(), 0);
        assert_eq!(store.badge.total_waiting(), store.reference_total());
    }

    #[test]
    fn withdraw_matching_drops_paused_gateway_badge_counts_only() {
        let mut badge = AlertBadge::<Key>::new();
        badge.sync_session(("gw-1".into(), "s1".into()), 2);
        badge.sync_session(("gw-1".into(), "s2".into()), 1);
        badge.sync_session(("gw-2".into(), "s1".into()), 3);
        assert_eq!(badge.take_badge_update(), Some(6));

        // Pausing gw-1 withdraws its 3 pending prompts and emits updated badge count 3.
        assert_eq!(badge.withdraw_matching(|k| k.0 == "gw-1"), Some(3));
        assert_eq!(badge.total_waiting(), 3);
        assert_eq!(badge.active_sessions(), 1);
        // Second withdrawal for gw-1 is a no-op.
        assert_eq!(badge.withdraw_matching(|k| k.0 == "gw-1"), None);
    }

    #[test]
    fn kanban_notification_target_parses_structured_parts_and_respects_paused_gateways() {
        let id = hermes_core::notifications::kanban_notification_identifier(
            "gw-1".into(),
            "release".into(),
            "t_42::sub".into(),
        );
        let expected = KanbanTaskTarget {
            gateway: "gw-1".into(),
            board: "release".into(),
            task_id: "t_42::sub".into(),
        };
        assert_eq!(kanban_notification_target(&id), Some(expected.clone()));
        assert_eq!(notification_target(&id), Some(NotificationTarget::Kanban(expected)));
        for bad in ["kanban::", "kanban::gw::::t1", "kanban::gw::b::", "kanban::gw", "other::a::b::c"] {
            assert_eq!(kanban_notification_target(bad), None, "{bad}");
        }
        let prompt_id = hermes_core::notifications::prompt_notification_identifier("gw-1".into(), "s1".into(), "r1".into());
        assert_eq!(
            notification_target(&prompt_id),
            Some(NotificationTarget::Chat { gateway: "gw-1".into(), session: "s1".into() })
        );

        let paused = HashSet::from(["gw-1".to_owned()]);
        assert!(!should_present_notification(&id, &paused));
        assert!(!should_present_notification(&prompt_id, &paused));
        let other = hermes_core::notifications::kanban_notification_identifier("gw-2".into(), "ops".into(), "t_1".into());
        assert!(should_present_notification(&other, &paused));
    }
}
