//! Per-session event cursors and reconnect replay, as `apps/shared/src/json-rpc-gateway.ts`.
//!
//! Every session event carries a `seq` (and, from a canonical authority, the session's own
//! `replay_epoch`). The cursor is the highest `seq` delivered. After a reconnect the connection
//! asks `session.events.since {session_id, last_seen, replay_epoch}` for each cursor; live frames
//! for those sessions are parked meanwhile and released after the replayed window, so nothing is
//! delivered twice or out of order. An epoch change, a truncated ring, `snapshot_required` or a
//! replay that cannot be made means the window is gone: the cursor is dropped and a
//! `session.replay_gap` tells the UI to re-resume for an authoritative snapshot.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::models::PendingSubmission;
use crate::protocol::GatewayEvent;

/// Most cursors kept (least recently advanced retire first, with a `session.replay_gap`).
pub const REPLAY_CURSOR_MAX: usize = 256;

#[derive(Debug, Default)]
pub struct ReplayState {
    /// session id → last delivered seq.
    cursors: HashMap<String, u64>,
    /// Advance order, oldest first (for the cursor cap).
    order: Vec<String>,
    /// session id → the session's own replay epoch.
    session_epochs: HashMap<String, String>,
    /// The process epoch of `gateway.ready` (legacy numbering).
    process_epoch: Option<String>,
    /// While a replay runs: frames parked per session.
    hold: Option<HashMap<String, Vec<GatewayEvent>>>,
    /// The socket generation whose replay owns `hold`: an older socket's late answer, failure or
    /// release never settles a newer socket's window.
    hold_owner: u64,
    /// Sessions still owed history, and the socket on which each gap was last reported.
    lost: HashMap<String, u64>,
    /// Queue withheld behind each replay window. A successful replay supplies its own updates.
    pub(crate) deferred_queues: HashMap<String, DeferredQueue>,
    /// Sessions the app closed, until a snapshot reopens them.
    closed: HashMap<String, Closed>,
    /// Close order, oldest first (for the closed-session cap).
    closed_order: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct DeferredQueue {
    pub head: Option<u64>,
    pub pending: Vec<PendingSubmission>,
}

/// Most closed sessions remembered, and most late frames parked for one of them.
pub const CLOSED_MAX: usize = 256;
const CLOSED_PARK_MAX: usize = 256;

/// A session the app closed. Its frames still in flight (sent before the detach landed, a
/// replay answered after the close, or the owner's catch-up burst ahead of a reopen's snapshot)
/// are parked, never delivered: a reopen's snapshot is authoritative up to its head, and only
/// parked frames past it are released. `floor` is the last seq delivered before the close.
#[derive(Debug, Default)]
struct Closed {
    floor: Option<u64>,
    epoch: Option<String>,
    parked: Vec<GatewayEvent>,
}

/// What to do with a live frame.
#[derive(Debug, PartialEq)]
pub enum Live {
    /// A replay for its session is in flight: it was parked.
    Parked,
    /// Deliver it (plus any gap events the cursor cap produced first).
    Deliver(Vec<GatewayEvent>),
    /// Already delivered (its seq is not newer than the cursor).
    Duplicate,
}

pub fn replay_gap(session_id: &str, epoch: Option<&str>, latest: Option<u64>) -> GatewayEvent {
    GatewayEvent::new(
        "session.replay_gap",
        Some(session_id.to_owned()),
        json!({"replay_epoch": epoch, "latest_seq": latest}),
    )
}

impl ReplayState {
    pub fn cursor(&self, session_id: &str) -> Option<u64> {
        self.cursors.get(session_id).copied()
    }

    pub fn session_epoch(&self, session_id: &str) -> Option<&str> {
        self.session_epochs.get(session_id).map(String::as_str)
    }

    pub fn is_replaying(&self) -> bool {
        self.hold.is_some()
    }

    /// A replay for `session_id` is in flight: its live frames are parked behind the window.
    pub fn replays(&self, session_id: &str) -> bool {
        self.hold.as_ref().is_some_and(|h| h.contains_key(session_id))
    }

    /// `gateway.ready`'s process epoch. A changed one (backend restart) invalidates every cursor
    /// that is not numbered by its session's own epoch; each dropped cursor is a gap.
    pub fn adopt_process_epoch(&mut self, epoch: &str) -> Vec<GatewayEvent> {
        if epoch.is_empty() || self.process_epoch.as_deref() == Some(epoch) {
            return Vec::new();
        }
        let changed = self.process_epoch.is_some();
        self.process_epoch = Some(epoch.to_owned());
        if !changed {
            return Vec::new();
        }
        let dropped: Vec<String> = self.order.iter().filter(|sid| !self.session_epochs.contains_key(*sid)).cloned().collect();
        dropped.into_iter().filter_map(|sid| {
            self.remove_cursor(&sid);
            self.gap(&sid, Some(epoch), None)
        }).collect()
    }

    fn gap(&mut self, sid: &str, epoch: Option<&str>, latest: Option<u64>) -> Option<GatewayEvent> {
        (self.lost.insert(sid.to_owned(), self.hold_owner) != Some(self.hold_owner))
            .then(|| replay_gap(sid, epoch, latest))
    }

    /// Re-offer unresolved gaps once the next connection has restored its subscriptions.
    pub fn outstanding_gaps(&mut self, owner: u64) -> Vec<GatewayEvent> {
        if owner != self.hold_owner {
            return Vec::new();
        }
        self.lost.iter_mut().filter_map(|(sid, reported)| {
            if *reported == owner { return None }
            *reported = owner;
            Some(replay_gap(sid, None, None))
        }).collect()
    }

    /// Adopt a session's epoch; `true` when an established numbering changed (cursor dropped).
    fn adopt_session_epoch(&mut self, session_id: &str, epoch: Option<&str>) -> bool {
        let Some(epoch) = epoch.filter(|e| !e.is_empty()) else { return false };
        let changed = self.session_epochs.get(session_id).is_some_and(|prev| prev != epoch);
        if changed {
            self.remove_cursor(session_id);
        }
        self.session_epochs.insert(session_id.to_owned(), epoch.to_owned());
        changed
    }

    fn remove_cursor(&mut self, session_id: &str) {
        self.cursors.remove(session_id);
        self.order.retain(|s| s != session_id);
    }

    /// Forget a session entirely (it is gone on the owner).
    pub fn forget(&mut self, owner: u64, session_id: &str) {
        if owner != self.hold_owner { return }
        self.remove_cursor(session_id);
        self.session_epochs.remove(session_id);
        self.lost.remove(session_id);
        self.closed.remove(session_id);
        self.closed_order.retain(|s| s != session_id);
    }

    pub fn is_closed(&self, session_id: &str) -> bool {
        self.closed.contains_key(session_id)
    }

    /// The app closed `session_id`: drop its cursor (nothing replays it) and park whatever still
    /// arrives for it, behind the floor it was closed at.
    pub fn close(&mut self, session_id: &str) {
        self.deferred_queues.remove(session_id);
        let floor = self.cursors.get(session_id).copied();
        let epoch = self.session_epochs.remove(session_id);
        self.remove_cursor(session_id);
        self.lost.remove(session_id);
        // Frames a running replay parked for it were never delivered: they stay parked.
        let parked = self.hold.as_mut().and_then(|h| h.remove(session_id)).unwrap_or_default();
        if self.hold.as_ref().is_some_and(HashMap::is_empty) {
            self.hold = None;
        }
        let mut closed = self.closed.remove(session_id).unwrap_or_default();
        closed.floor = floor.or(closed.floor);
        closed.epoch = epoch.or(closed.epoch);
        closed.parked.extend(parked);
        Self::cap(&mut closed.parked);
        self.closed.insert(session_id.to_owned(), closed);
        self.closed_order.retain(|s| s != session_id);
        self.closed_order.push(session_id.to_owned());
        while self.closed_order.len() > CLOSED_MAX {
            let oldest = self.closed_order.remove(0);
            self.closed.remove(&oldest);
        }
    }

    fn cap(parked: &mut Vec<GatewayEvent>) {
        if parked.len() > CLOSED_PARK_MAX {
            parked.drain(..parked.len() - CLOSED_PARK_MAX);
        }
    }

    /// Park a closed session's frame; `false` when the session is not closed.
    fn park_closed(&mut self, event: &GatewayEvent) -> bool {
        let Some(closed) = event.session_id.as_deref().and_then(|sid| self.closed.get_mut(sid)) else { return false };
        if event.seq.is_some() {
            closed.parked.push(event.clone());
            Self::cap(&mut closed.parked);
        }
        true
    }

    /// A snapshot reopened a closed session: its head (or the floor, in the same numbering) is
    /// the cursor, and parked frames past it are released in order.
    fn reopen(&mut self, session_id: &str, closed: Closed, epoch: Option<&str>, last_sequence: Option<u64>) -> Vec<GatewayEvent> {
        self.closed_order.retain(|s| s != session_id);
        let epoch = epoch.filter(|e| !e.is_empty()).map(str::to_owned).or(closed.epoch.clone());
        let same_numbering = closed.epoch.is_none() || closed.epoch == epoch;
        if let Some(epoch) = &epoch {
            self.session_epochs.insert(session_id.to_owned(), epoch.clone());
        }
        let head = match (last_sequence, closed.floor.filter(|_| same_numbering)) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let mut out = head.map(|h| self.advance(session_id, h)).unwrap_or_default();
        for event in closed.parked {
            // A frame of an older numbering is history of the snapshot, never a newer frame.
            if event.replay_epoch.is_some() && epoch.is_some() && event.replay_epoch != epoch {
                continue;
            }
            if let Live::Deliver(gaps) = self.gate(&event) {
                out.extend(gaps);
                out.push(event);
            }
        }
        out
    }

    /// Move `session_id`'s cursor to `seq`; retire the least recently advanced past the cap.
    fn advance(&mut self, session_id: &str, seq: u64) -> Vec<GatewayEvent> {
        self.order.retain(|s| s != session_id);
        self.order.push(session_id.to_owned());
        self.cursors.insert(session_id.to_owned(), seq);
        let mut gaps = Vec::new();
        while self.cursors.len() > REPLAY_CURSOR_MAX {
            let Some(oldest) = self
                .order
                .iter()
                .find(|s| !self.hold.as_ref().is_some_and(|h| h.contains_key(*s)))
                .cloned()
            else {
                break;
            };
            let latest = self.cursors.get(&oldest).copied();
            let epoch = self.session_epochs.remove(&oldest);
            self.remove_cursor(&oldest);
            gaps.extend(self.gap(&oldest, epoch.as_deref(), latest));
        }
        gaps
    }

    /// A snapshot (`session.resume` / `session.create`) names the session's epoch and head: start
    /// a cursor there when none exists, so a drop before the first live frame still replays.
    /// An existing cursor is never moved by a snapshot: frames between it and the snapshot's
    /// head may not have been delivered (a re-attach after a reconnect), and the replay that
    /// follows fetches them from the cursor.
    ///
    /// A snapshot of a session the app had closed reopens it ([`Self::close`]). Returns the
    /// frames to deliver now: cursor-cap gaps, and a reopened session's parked frames past the
    /// snapshot's head. Only a snapshot carrying history settles a previous gap.
    pub fn adopt_snapshot(&mut self, session_id: &str, epoch: Option<&str>, last_sequence: Option<u64>, includes_messages: bool) -> Vec<GatewayEvent> {
        if includes_messages {
            self.lost.remove(session_id);
        }
        if let Some(closed) = self.closed.remove(session_id) {
            return self.reopen(session_id, closed, epoch, last_sequence);
        }
        self.adopt_session_epoch(session_id, epoch);
        if let Some(seq) = last_sequence {
            if self.cursors.get(session_id).is_none() && !self.hold.as_ref().is_some_and(|h| h.contains_key(session_id)) {
                return self.advance(session_id, seq);
            }
        }
        Vec::new()
    }

    /// Gate one frame by its seq (shared by live, replayed and parked frames).
    fn gate(&mut self, event: &GatewayEvent) -> Live {
        let Some(sid) = event.session_id.as_deref() else { return Live::Deliver(Vec::new()) };
        let sid = sid.to_owned();
        if self.park_closed(event) {
            return Live::Parked;
        }
        let changed = self.adopt_session_epoch(&sid, event.replay_epoch.as_deref());
        let Some(seq) = event.seq else { return Live::Deliver(Vec::new()) };
        if !changed && self.cursors.get(&sid).is_some_and(|prev| seq <= *prev) {
            return Live::Duplicate;
        }
        Live::Deliver(self.advance(&sid, seq))
    }

    /// A frame read off the socket.
    pub fn live(&mut self, event: GatewayEvent) -> (Live, Option<GatewayEvent>) {
        if let (Some(hold), Some(sid), Some(_)) = (self.hold.as_mut(), event.session_id.as_deref(), event.seq) {
            if let Some(parked) = hold.get_mut(sid) {
                parked.push(event);
                return (Live::Parked, None);
            }
        }
        let decision = self.gate(&event);
        let deliver = matches!(decision, Live::Deliver(_)).then_some(event);
        (decision, deliver)
    }

    /// Fence the previous socket before the replacement can receive gateway.ready or snapshots.
    pub(crate) fn socket_installed(&mut self, owner: u64) -> HashMap<String, DeferredQueue> {
        let queues = self.cancel(self.hold_owner);
        self.hold_owner = owner;
        queues
    }

    pub(crate) fn owns(&self, owner: u64) -> bool {
        self.hold_owner == owner
    }

    /// Start a replay window, owned by socket generation `owner`, for every cursor: `(session_id,
    /// last_seen, session_epoch)` to ask `session.events.since` for. Empty when there is nothing to
    /// replay, or when a newer socket already began (this one is superseded). An older socket's
    /// window still held is dropped: its parked frames were never counted.
    pub fn begin(&mut self, owner: u64) -> Vec<(String, u64, Option<String>)> {
        if owner < self.hold_owner {
            return Vec::new();
        }
        self.hold_owner = owner;
        self.hold = None;
        if self.cursors.is_empty() {
            return Vec::new();
        }
        let mut hold = HashMap::new();
        let mut asks = Vec::new();
        for sid in &self.order {
            if let Some(seq) = self.cursors.get(sid) {
                hold.insert(sid.clone(), Vec::new());
                asks.push((sid.clone(), *seq, self.session_epochs.get(sid).cloned()));
            }
        }
        self.hold = Some(hold);
        asks
    }

    /// Apply one `session.events.since` answer of socket `owner`'s replay; the frames to deliver,
    /// in order (none when a newer socket's replay owns the window: it asks again).
    pub fn apply(&mut self, owner: u64, session_id: &str, result: &Value) -> Vec<GatewayEvent> {
        if owner != self.hold_owner {
            return Vec::new();
        }
        if self.closed.contains_key(session_id) {
            // Closed while its replay was in flight: the window is parked like any late frame.
            for row in result.get("events").and_then(Value::as_array).into_iter().flatten() {
                if let Ok(mut event) = serde_json::from_value::<GatewayEvent>(row.clone()) {
                    event.session_id.get_or_insert_with(|| session_id.to_owned());
                    self.park_closed(&event);
                }
            }
            return Vec::new();
        }
        let session_epoch = result.get("replay_epoch").and_then(Value::as_str);
        let latest = result.get("latest_seq").and_then(Value::as_u64);
        if result.get("snapshot_required").and_then(Value::as_bool) == Some(true) {
            let epoch = self.session_epochs.remove(session_id);
            self.remove_cursor(session_id);
            return self.gap(session_id, session_epoch.or(epoch.as_deref()), latest).into_iter().collect();
        }
        if let Some(epoch) = session_epoch.filter(|e| !e.is_empty()) {
            if self.adopt_session_epoch(session_id, Some(epoch)) {
                return self.gap(session_id, Some(epoch), latest).into_iter().collect();
            }
        } else if let Some(epoch) = result.get("epoch").and_then(Value::as_str).filter(|e| !e.is_empty()) {
            if self.process_epoch.as_deref().is_some_and(|p| p != epoch) {
                let mut out = self.adopt_process_epoch(epoch);
                out.extend(self.gap(session_id, Some(epoch), latest));
                return out;
            }
            self.process_epoch.get_or_insert_with(|| epoch.to_owned());
        }
        let events: Vec<GatewayEvent> = result
            .get("events")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect())
            .unwrap_or_default();
        if result.get("truncated").and_then(Value::as_bool) == Some(true) {
            // The ring evicted part of the window: never paint a tail with a hole.
            let head = events.iter().filter_map(|e| e.seq).chain(latest).chain(self.cursor(session_id)).max();
            let mut out = head.map(|h| self.advance(session_id, h)).unwrap_or_default();
            out.extend(self.gap(session_id, session_epoch, latest));
            return out;
        }
        let mut out = Vec::new();
        self.deferred_queues.remove(session_id);
        for mut event in events {
            event.session_id.get_or_insert_with(|| session_id.to_owned());
            if let Live::Deliver(gaps) = self.gate(&event) {
                out.extend(gaps);
                out.push(event);
            }
        }
        out
    }

    /// Socket `owner`'s replay for `session_id` could not be made (it failed, or the re-attach
    /// before it did): nothing proves its window was delivered, so the cursor is dropped and a gap
    /// reported (once per connection until history is loaded), never moved past the window by the parked frames
    /// [`Self::finish`] releases next.
    pub fn lose(&mut self, owner: u64, session_id: &str) -> Vec<GatewayEvent> {
        if owner != self.hold_owner || self.closed.contains_key(session_id) {
            return Vec::new();
        }
        let latest = self.cursors.get(session_id).copied();
        let epoch = self.session_epochs.remove(session_id);
        self.remove_cursor(session_id);
        self.gap(session_id, epoch.as_deref(), latest).into_iter().collect()
    }

    /// The socket `owner` that ran the replay for `session_id` dropped before it answered: its
    /// parked frames were never counted, and the unmoved cursor makes the next replay fetch them again.
    pub fn abandon(&mut self, owner: u64, session_id: &str) {
        if owner != self.hold_owner {
            return;
        }
        if let Some(hold) = self.hold.as_mut() {
            hold.remove(session_id);
        }
        if self.hold.as_ref().is_some_and(HashMap::is_empty) {
            self.hold = None;
        }
    }

    /// Socket `owner`'s replay for `session_id` settled (answered, failed or gone): release its
    /// parked frames.
    pub fn finish(&mut self, owner: u64, session_id: &str) -> Vec<GatewayEvent> {
        if owner != self.hold_owner {
            return Vec::new();
        }
        let parked = self.hold.as_mut().and_then(|h| h.remove(session_id)).unwrap_or_default();
        if self.hold.as_ref().is_some_and(HashMap::is_empty) {
            self.hold = None;
        }
        let mut out = Vec::new();
        for event in parked {
            if let Live::Deliver(gaps) = self.gate(&event) {
                out.extend(gaps);
                out.push(event);
            }
        }
        out
    }

    /// The socket that owned the replay dropped. Parked frames were never counted, so the next
    /// replay fetches them again.
    pub(crate) fn cancel(&mut self, owner: u64) -> HashMap<String, DeferredQueue> {
        if owner != self.hold_owner { return HashMap::new() }
        self.hold = None;
        std::mem::take(&mut self.deferred_queues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sid: &str, seq: u64, epoch: &str, text: &str) -> GatewayEvent {
        let mut e = GatewayEvent::new("message.delta", Some(sid.into()), json!({"text": text}));
        e.seq = Some(seq);
        e.replay_epoch = Some(epoch.into());
        e
    }

    fn texts(events: &[GatewayEvent]) -> Vec<String> {
        events.iter().map(|e| e.payload["text"].as_str().unwrap_or(&e.event_type).to_owned()).collect()
    }

    #[test]
    fn live_frames_advance_and_duplicates_are_dropped() {
        let mut r = ReplayState::default();
        assert!(matches!(r.live(frame("s", 1, "e", "a")).0, Live::Deliver(_)));
        assert!(matches!(r.live(frame("s", 2, "e", "b")).0, Live::Deliver(_)));
        assert_eq!(r.live(frame("s", 2, "e", "b")).0, Live::Duplicate);
        assert_eq!(r.cursor("s"), Some(2));
    }

    #[test]
    fn replay_fills_the_gap_then_releases_parked_frames_without_duplicates() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        let asks = r.begin(1);
        assert_eq!(asks, vec![("s".into(), 3, Some("e".into()))]);
        // Live frames racing the replay are parked (including one the replay also carries).
        assert_eq!(r.live(frame("s", 5, "e", "e")).0, Live::Parked);
        assert_eq!(r.live(frame("s", 6, "e", "f")).0, Live::Parked);
        let replayed = r.apply(1, "s", &json!({
            "events": [frame("s", 4, "e", "d"), frame("s", 5, "e", "e")],
            "latest_seq": 5, "replay_epoch": "e", "epoch": "e", "truncated": false, "snapshot_required": false,
        }));
        assert_eq!(texts(&replayed), vec!["d", "e"]);
        assert_eq!(texts(&r.finish(1, "s")), vec!["f"]);
        assert!(!r.is_replaying());
        assert_eq!(r.cursor("s"), Some(6));
    }

    #[test]
    fn lost_windows_report_a_gap() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        let out = r.apply(1, "s", &json!({"events": [], "snapshot_required": true, "latest_seq": 9}));
        assert_eq!(out[0].event_type, "session.replay_gap");
        assert_eq!(r.cursor("s"), None);
        r.finish(1, "s");

        r.live(frame("t", 2, "e", "x"));
        r.begin(1);
        let out = r.apply(1, "t", &json!({"events": [], "replay_epoch": "e2", "latest_seq": 1}));
        assert_eq!(out[0].event_type, "session.replay_gap", "a new session epoch means the old numbering is gone");
        r.finish(1, "t");

        r.live(frame("u", 2, "e", "x"));
        r.begin(1);
        let out = r.apply(1, "u", &json!({"events": [frame("u", 9, "e", "late")], "replay_epoch": "e", "latest_seq": 9, "truncated": true}));
        assert_eq!(texts(&out), vec!["session.replay_gap"]);
        assert_eq!(r.cursor("u"), Some(9), "a truncated window is skipped to the head");
    }

    #[test]
    fn process_epoch_change_drops_only_unnumbered_cursors() {
        let mut r = ReplayState::default();
        r.adopt_process_epoch("p1");
        r.live(frame("own", 2, "e", "a"));
        let mut legacy = GatewayEvent::new("message.delta", Some("legacy".into()), json!({"text": "x"}));
        legacy.seq = Some(4);
        r.live(legacy);
        let gaps = r.adopt_process_epoch("p2");
        assert_eq!((r.cursor("own"), r.cursor("legacy")), (Some(2), None));
        assert_eq!(gaps.iter().map(|g| g.session_id.as_deref()).collect::<Vec<_>>(), vec![Some("legacy")], "a dropped cursor is a gap");
        assert_eq!(gaps[0].event_type, "session.replay_gap");
    }

    #[test]
    fn a_replay_that_cannot_be_made_is_a_gap_never_a_skip() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        assert_eq!(r.live(frame("s", 6, "e", "f")).0, Live::Parked);
        // The ask failed: 4 and 5 were never replayed.
        assert_eq!(texts(&r.lose(1, "s")), vec!["session.replay_gap"]);
        assert_eq!(texts(&r.finish(1, "s")), vec!["f"], "released after the gap that makes the app reload");
        assert!(!r.is_replaying());

        // A closed session has nothing to reload.
        r.close("s");
        assert!(r.lose(1, "s").is_empty());
    }

    #[test]
    fn a_superseded_sockets_replay_never_settles_the_newer_ones_hold() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        // A newer socket began its own replay before the old one's settled.
        assert_eq!(r.begin(2), vec![("s".into(), 3, Some("e".into()))]);
        assert_eq!(r.live(frame("s", 5, "e", "e")).0, Live::Parked);
        // The old socket's replay fails with its socket.
        r.abandon(1, "s");
        assert!(r.finish(1, "s").is_empty());
        assert!(r.lose(1, "s").is_empty());
        assert!(r.begin(1).is_empty(), "nor does a late begin of the old socket take the window back");
        let mut out = r.apply(2, "s", &json!({"events": [frame("s", 4, "e", "d")], "latest_seq": 4, "replay_epoch": "e"}));
        out.extend(r.finish(2, "s"));
        assert_eq!(texts(&out), vec!["d", "e"], "the newer socket's parked frame survives the old replay");
    }

    #[test]
    fn delayed_teardown_preserves_the_replacement_hold() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        r.begin(2);
        r.live(frame("s", 5, "e", "e"));
        r.cancel(1); // teardown of socket 1
        assert_eq!(texts(&r.finish(2, "s")), vec!["e"]);
    }

    #[test]
    fn late_not_found_preserves_the_replacement_cursor() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        r.begin(2);
        r.forget(1, "s"); // reply to socket 1
        assert_eq!(r.cursor("s"), Some(3));
    }

    #[test]
    fn one_unresolved_loss_is_one_gap() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        assert_eq!(r.lose(1, "s").len(), 1);
        r.adopt_snapshot("s", Some("e"), Some(9), false);
        assert!(r.lose(1, "s").is_empty(), "an omitted history leaves this socket's gap outstanding");
        r.adopt_snapshot("s", Some("e"), Some(9), true);
        assert_eq!(r.lose(1, "s").len(), 1, "attached again since: a new loss");

        // A cursor the backend restart dropped, then its re-attach failed, in one restore.
        r.adopt_process_epoch("p1");
        let mut legacy = GatewayEvent::new("message.delta", Some("legacy".into()), json!({"text": "x"}));
        legacy.seq = Some(4);
        r.live(legacy);
        assert_eq!(r.adopt_process_epoch("p2").len(), 1);
        assert!(r.lose(1, "legacy").is_empty());
    }

    #[test]
    fn a_replay_its_socket_dropped_asks_again_from_the_same_cursor() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        assert_eq!(r.live(frame("s", 6, "e", "f")).0, Live::Parked);
        r.abandon(1, "s");
        assert!(r.finish(1, "s").is_empty(), "a parked frame never moves the cursor past an unreplayed window");
        assert!(!r.is_replaying());
        assert_eq!(r.begin(1), vec![("s".into(), 3, Some("e".into()))]);
    }

    #[test]
    fn a_closed_session_parks_late_frames_and_a_reopen_releases_only_those_past_its_head() {
        let mut r = ReplayState::default();
        r.adopt_snapshot("s", Some("e"), Some(2), true);
        r.live(frame("s", 3, "e", "c"));
        r.close("s");
        assert!(r.is_closed("s"));
        assert_eq!(r.cursor("s"), None, "nothing replays a closed session");
        // In flight before the detach, then the owner's catch-up burst ahead of the reopen.
        assert_eq!(r.live(frame("s", 4, "e", "d")).0, Live::Parked);
        assert_eq!(r.live(frame("s", 3, "e", "c")).0, Live::Parked);
        assert_eq!(r.live(frame("s", 5, "e", "e")).0, Live::Parked);
        assert!(r.begin(1).is_empty(), "a reconnect asks nothing for it");
        let out = r.adopt_snapshot("s", Some("e"), Some(4), true);
        assert_eq!(texts(&out), vec!["e"], "only what the snapshot (head 4) does not hold");
        assert_eq!(r.cursor("s"), Some(5));
        assert!(!r.is_closed("s"));
    }

    #[test]
    fn a_replay_answered_after_the_close_is_parked() {
        let mut r = ReplayState::default();
        r.live(frame("s", 3, "e", "c"));
        r.begin(1);
        assert_eq!(r.live(frame("s", 6, "e", "f")).0, Live::Parked);
        r.close("s");
        let window = json!({"events": [frame("s", 4, "e", "d"), frame("s", 5, "e", "e")], "latest_seq": 6, "replay_epoch": "e"});
        assert!(r.apply(1, "s", &window).is_empty());
        assert!(r.finish(1, "s").is_empty());
        assert!(!r.is_replaying());
        let out = r.adopt_snapshot("s", Some("e"), Some(5), true);
        assert_eq!(texts(&out), vec!["f"]);
    }

    #[test]
    fn a_reopen_in_a_new_numbering_drops_frames_of_the_old_one() {
        let mut r = ReplayState::default();
        r.live(frame("s", 9, "e1", "old"));
        r.close("s");
        r.live(frame("s", 10, "e1", "stale"));
        let out = r.adopt_snapshot("s", Some("e2"), Some(1), true);
        assert!(out.is_empty(), "{:?}", texts(&out));
        assert_eq!(r.cursor("s"), Some(1), "the floor belongs to the old numbering");
        assert!(matches!(r.live(frame("s", 2, "e2", "new")).0, Live::Deliver(_)));
    }

    #[test]
    fn snapshots_start_a_cursor() {
        let mut r = ReplayState::default();
        r.adopt_snapshot("s", Some("e"), Some(7), true);
        assert_eq!(r.cursor("s"), Some(7));
        assert_eq!(r.live(frame("s", 7, "e", "dup")).0, Live::Duplicate);
        r.adopt_snapshot("s", Some("e"), Some(12), true);
        assert_eq!(r.cursor("s"), Some(7), "an existing cursor stays: 8..12 may be undelivered");
        r.adopt_snapshot("s", Some("e2"), Some(1), true);
        assert_eq!(r.cursor("s"), Some(1), "a new epoch restarts the numbering");
    }
}
