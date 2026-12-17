//! Which running prompts another app sent. The gateway has no event that carries another
//! client's prompt: the first sign of one is a queue row (`pending`) whose status turns
//! `started`. Rows this connection sent are not news, nor are rows a full history snapshot
//! already listed as running or done, since their text comes with the chat's history.
//!
//! Ownership is determined exclusively from authoritative submission / admission identifiers
//! (`submission_id` / `input_id` and `admission_id`), never by text equality. When a gateway omits
//! `input_id` and a `started` row arrives while a local `prompt.submit` is still awaiting its
//! receipt, classification of that row is deferred until the in-flight send(s) resolve.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::models::PendingSubmission;

const MAX_OWN_IDS: usize = 4_096;
const MAX_SEEN_PER_SESSION: usize = 2_048;
const MAX_DEFERRED_PER_SESSION: usize = 256;

/// Insertion-ordered FIFO-bounded set so long-lived connections never retain unbounded history.
struct BoundedSet {
    set: HashSet<String>,
    order: VecDeque<String>,
    cap: usize,
}

impl BoundedSet {
    fn new(cap: usize) -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    fn insert(&mut self, value: String) -> bool {
        if !self.set.insert(value.clone()) {
            return false;
        }
        self.order.push_back(value);
        while self.order.len() > self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
        true
    }

    fn contains(&self, value: &str) -> bool {
        self.set.contains(value)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.set.len()
    }
}

pub(crate) struct Authors {
    /// Submission ids and admission ids of prompts this connection sent (bounded FIFO).
    own: BoundedSet,
    /// Monotonic token generator for in-flight `prompt.submit` calls.
    next_send_id: u64,
    /// sid → tokens of local `prompt.submit` calls still awaiting their receipt.
    in_flight: HashMap<String, Vec<u64>>,
    /// sid → started rows with `input_id: None` deferred until in-flight sends on `sid` settle.
    deferred: HashMap<String, Vec<(String, String)>>,
    /// sid → admission ids already accounted for (bounded FIFO per session).
    seen: HashMap<String, BoundedSet>,
}

impl Default for Authors {
    fn default() -> Self {
        Self {
            own: BoundedSet::new(MAX_OWN_IDS),
            next_send_id: 0,
            in_flight: HashMap::new(),
            deferred: HashMap::new(),
            seen: HashMap::new(),
        }
    }
}

impl Authors {
    fn seen_for(&mut self, sid: &str) -> &mut BoundedSet {
        self.seen
            .entry(sid.to_owned())
            .or_insert_with(|| BoundedSet::new(MAX_SEEN_PER_SESSION))
    }

    /// Record a submission id (or admission id) sent by this connection.
    pub fn own(&mut self, id: &str) {
        self.own.insert(id.to_owned());
    }

    /// Begin an in-flight `prompt.submit` to `sid`, returning a unique token to pass to
    /// [`Self::finish_send`] once the request completes, fails, or is cancelled.
    pub fn begin_send(&mut self, sid: &str) -> u64 {
        self.next_send_id = self.next_send_id.wrapping_add(1);
        let send_id = self.next_send_id;
        self.in_flight.entry(sid.to_owned()).or_default().push(send_id);
        send_id
    }

    /// Complete an in-flight `prompt.submit` for `sid`, recording `admission` if the gateway
    /// accepted it and returning any deferred rows that are now confirmed to belong to another
    /// client.
    pub fn finish_send(
        &mut self,
        sid: &str,
        send_id: u64,
        admission: Option<&str>,
    ) -> Vec<(String, String)> {
        if let Some(id) = admission {
            self.own.insert(id.to_owned());
        }
        let was_registered = if let Some(tokens) = self.in_flight.get_mut(sid) {
            if let Some(i) = tokens.iter().position(|&id| id == send_id) {
                tokens.remove(i);
                if tokens.is_empty() {
                    self.in_flight.remove(sid);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !was_registered {
            return Vec::new();
        }
        if let Some(id) = admission {
            self.seen_for(sid).insert(id.to_owned());
            if let Some(deferred) = self.deferred.get_mut(sid) {
                deferred.retain(|(adm, _)| adm != id);
                if deferred.is_empty() {
                    self.deferred.remove(sid);
                }
            }
        }
        if self.in_flight.contains_key(sid) {
            return Vec::new();
        }
        let Some(pending) = self.deferred.remove(sid) else {
            return Vec::new();
        };
        let mut released = Vec::new();
        for (adm, text) in pending {
            if self.own.contains(&adm) {
                self.seen_for(sid).insert(adm);
                continue;
            }
            if self.seen_for(sid).insert(adm.clone()) {
                released.push((adm, text));
            }
        }
        released
    }

    /// A snapshot attached `sid` with history: its running and finished rows are in the history.
    pub fn baseline(&mut self, sid: &str, rows: &[PendingSubmission]) {
        {
            let seen = self.seen_for(sid);
            for row in rows.iter().filter(|r| r.status == "started" || r.status == "terminal") {
                seen.insert(row.admission_id.clone());
            }
        }
        if let Some(deferred) = self.deferred.get_mut(sid) {
            let seen = self.seen.get(sid);
            deferred.retain(|(adm, _)| !seen.is_some_and(|s| s.contains(adm)));
            if deferred.is_empty() {
                self.deferred.remove(sid);
            }
        }
    }

    /// Release all per-session state when `sid` is closed or no longer subscribed.
    pub fn clear_session(&mut self, sid: &str) {
        self.seen.remove(sid);
        self.in_flight.remove(sid);
        self.deferred.remove(sid);
    }

    /// The rows of `sid` that started since last time and that another app sent: (admission id, text).
    pub fn news(&mut self, sid: &str, rows: &[PendingSubmission]) -> Vec<(String, String)> {
        let has_in_flight = self.in_flight.get(sid).is_some_and(|v| !v.is_empty());
        let mut news = Vec::new();
        for row in rows.iter().filter(|r| r.status == "started") {
            if self.seen.get(sid).is_some_and(|s| s.contains(&row.admission_id)) {
                continue;
            }
            let is_own = self.own.contains(&row.admission_id)
                || row.input_id.as_ref().is_some_and(|id| self.own.contains(id));
            if is_own {
                self.own.insert(row.admission_id.clone());
                self.seen_for(sid).insert(row.admission_id.clone());
                if let Some(deferred) = self.deferred.get_mut(sid) {
                    deferred.retain(|(adm, _)| adm != &row.admission_id);
                    if deferred.is_empty() {
                        self.deferred.remove(sid);
                    }
                }
                continue;
            }
            // A hidden or empty admission has no user bubble. A subsequent update can still
            // supply public text for a previously blank row.
            if row.text.trim().is_empty() {
                continue;
            }
            // When `input_id` is absent and a local send on `sid` is still awaiting its receipt,
            // defer classification until the receipt names our `admission_id`. Text equality is
            // never used to claim ownership.
            if row.input_id.is_none() && has_in_flight {
                let deferred = self.deferred.entry(sid.to_owned()).or_default();
                if !deferred.iter().any(|(adm, _)| adm == &row.admission_id) {
                    if deferred.len() >= MAX_DEFERRED_PER_SESSION {
                        deferred.remove(0);
                    }
                    deferred.push((row.admission_id.clone(), row.text.clone()));
                }
                continue;
            }
            if self.seen_for(sid).insert(row.admission_id.clone()) {
                news.push((row.admission_id.clone(), row.text.clone()));
            }
        }
        news
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, status: &str, input: Option<&str>, text: &str) -> PendingSubmission {
        PendingSubmission {
            admission_id: id.into(),
            status: status.into(),
            text: text.into(),
            input_id: input.map(Into::into),
            controls: Vec::new(),
        }
    }

    #[test]
    fn only_visible_started_prompts_are_news_even_when_classification_is_deferred() {
        let pending = crate::events::pending(Some(&serde_json::json!([
            {"admission_id": "hidden", "status": "started", "display_kind": "hidden", "text": "internal"},
            {"admission_id": "empty", "status": "started", "text": "   "},
            {"admission_id": "later", "status": "queued", "text": "next"},
            {"admission_id": "peer", "status": "started", "text": "question"},
        ]))).unwrap();
        assert_eq!(pending.len(), 4);
        assert!(pending[0].text.is_empty());
        let mut authors = Authors::default();
        let sending = authors.begin_send("s");
        assert!(authors.news("s", &pending).is_empty());
        assert_eq!(authors.finish_send("s", sending, Some("mine")), [("peer".into(), "question".into())]);
        assert!(authors.news("s", &pending).is_empty());
        assert_eq!(authors.news("s", &[row("later", "started", None, "next")]), [("later".into(), "next".into())]);
    }

    #[test]
    fn another_apps_prompt_is_news_once_when_it_starts() {
        let mut a = Authors::default();
        assert!(a.news("s", &[row("a1", "queued", Some("x"), "hi")]).is_empty());
        assert_eq!(a.news("s", &[row("a1", "started", Some("x"), "hi")]), vec![("a1".into(), "hi".into())]);
        assert!(a.news("s", &[row("a1", "started", Some("x"), "hi")]).is_empty());
        assert!(a.news("s", &[row("a1", "terminal", Some("x"), "hi")]).is_empty());
    }

    #[test]
    fn own_prompts_are_not_news_by_submission_admission_or_deferred_receipt() {
        let mut a = Authors::default();
        a.own("sub1");
        let s1 = a.begin_send("s");
        assert!(a.news("s", &[row("a1", "started", Some("sub1"), "one")]).is_empty());
        assert!(a.finish_send("s", s1, Some("a1")).is_empty());

        a.own("sub2");
        let s2 = a.begin_send("s");
        assert!(a.finish_send("s", s2, Some("a2")).is_empty());
        assert!(a.news("s", &[row("a2", "started", Some("other-id"), "two")]).is_empty());

        // The row starts without `input_id` before the receipt arrives: deferred until receipt
        // confirms it is ours, never claimed by text equality.
        let s3 = a.begin_send("s");
        assert!(a.news("s", &[row("a3", "started", None, "three")]).is_empty());
        assert!(a.finish_send("s", s3, Some("a3")).is_empty());
        assert_eq!(a.news("s", &[row("a4", "started", None, "three")]), vec![("a4".into(), "three".into())]);
    }

    #[test]
    fn concurrent_identical_prompt_from_another_client_is_never_swallowed() {
        // Case 1: gateway supplies authoritative foreign input_id while local identical prompt is in flight.
        let mut a = Authors::default();
        a.own("sub-local");
        let s1 = a.begin_send("s");
        assert_eq!(
            a.news("s", &[row("adm-foreign", "started", Some("sub-foreign"), "continue")]),
            vec![("adm-foreign".into(), "continue".into())],
            "foreign input_id must immediately emit OtherClientPrompt even with matching text"
        );
        assert!(a.finish_send("s", s1, Some("adm-local")).is_empty());
        assert!(a.news("s", &[row("adm-local", "started", Some("sub-local"), "continue")]).is_empty());

        // Case 2: gateway omits input_id while local identical prompt is in flight -> deferred
        // until local receipt arrives, then foreign prompt is emitted and local prompt is skipped.
        let mut b = Authors::default();
        b.own("sub-local-2");
        let s2 = b.begin_send("s");
        assert!(b.news("s", &[row("adm-foreign-2", "started", None, "continue")]).is_empty());
        assert!(b.news("s", &[row("adm-foreign-2", "started", None, "continue")]).is_empty());
        assert_eq!(
            b.finish_send("s", s2, Some("adm-local-2")),
            vec![("adm-foreign-2".into(), "continue".into())],
            "foreign admission without input_id must be released once local receipt resolves"
        );
        assert!(b.news("s", &[row("adm-local-2", "started", None, "continue")]).is_empty());
    }

    #[test]
    fn overlapping_local_sends_resolve_by_send_token_and_admission_id() {
        let mut a = Authors::default();
        let s1 = a.begin_send("s");
        let s2 = a.begin_send("s");
        assert!(a.news("s", &[row("a1", "started", None, "continue")]).is_empty());
        assert!(a.news("s", &[row("a-foreign", "started", None, "continue")]).is_empty());
        assert!(a.news("s", &[row("a2", "started", None, "continue")]).is_empty());

        // First local send resolves while second is still in flight: foreign prompt stays deferred.
        assert!(a.finish_send("s", s1, Some("a1")).is_empty());
        // Second local send resolves: both local admissions are skipped and foreign is emitted.
        assert_eq!(
            a.finish_send("s", s2, Some("a2")),
            vec![("a-foreign".into(), "continue".into())]
        );
    }

    #[test]
    fn a_failed_or_cancelled_send_releases_deferred_foreign_prompts() {
        let mut a = Authors::default();
        a.own("sub");
        let s1 = a.begin_send("s");
        assert!(a.news("s", &[row("a0", "started", None, "same")]).is_empty());
        assert_eq!(
            a.finish_send("s", s1, None),
            vec![("a0".into(), "same".into())]
        );
        assert_eq!(a.news("s", &[row("a1", "started", Some("theirs"), "same")]).len(), 1);
    }

    #[test]
    fn a_snapshot_marks_running_and_done_rows_but_not_queued_ones() {
        let mut a = Authors::default();
        a.baseline("s", &[row("a1", "started", None, "old"), row("a2", "terminal", None, "older"), row("a3", "queued", None, "next")]);
        let rows = [row("a1", "terminal", None, "old"), row("a3", "started", None, "next")];
        assert_eq!(a.news("s", &rows), vec![("a3".into(), "next".into())]);
        // Another session is its own.
        assert_eq!(a.news("t", &[row("a1", "started", None, "old")]).len(), 1);
    }

    #[test]
    fn clear_session_and_bounded_sets_prevent_unbounded_growth() {
        let mut a = Authors::default();
        for i in 0..(MAX_OWN_IDS + 50) {
            a.own(&format!("sub-{i}"));
        }
        assert_eq!(a.own.len(), MAX_OWN_IDS);
        assert!(!a.own.contains("sub-0"));
        assert!(a.own.contains(&format!("sub-{}", MAX_OWN_IDS + 49)));

        for i in 0..(MAX_SEEN_PER_SESSION + 20) {
            let _ = a.news("s", &[row(&format!("adm-{i}"), "started", Some("other"), "hi")]);
        }
        assert_eq!(a.seen["s"].len(), MAX_SEEN_PER_SESSION);

        let _tok = a.begin_send("s");
        let _ = a.news("s", &[row("deferred-1", "started", None, "wait")]);
        a.clear_session("s");
        assert!(!a.seen.contains_key("s"));
        assert!(!a.in_flight.contains_key("s"));
        assert!(!a.deferred.contains_key("s"));
    }

    #[test]
    fn late_receipt_after_clear_session_does_not_recreate_closed_session_history() {
        let mut a = Authors::default();
        let s1 = a.begin_send("s");
        let _ = a.news("s", &[row("deferred-1", "started", None, "wait")]);
        a.clear_session("s");

        assert!(a.finish_send("s", s1, Some("adm-late")).is_empty());
        assert!(!a.seen.contains_key("s"), "late receipt must not recreate seen[sid] for closed session");
        assert!(!a.in_flight.contains_key("s"));
        assert!(!a.deferred.contains_key("s"));
        assert!(a.own.contains("adm-late"), "late receipt still records global own id");

        // Also ensure a late failed/cancelled receipt does not recreate per-session state.
        let s2 = a.begin_send("t");
        a.clear_session("t");
        assert!(a.finish_send("t", s2, None).is_empty());
        assert!(!a.seen.contains_key("t"));
    }

    #[test]
    fn close_and_reopen_before_late_receipt_preserves_new_session_state() {
        let mut a = Authors::default();
        let s_old = a.begin_send("s");
        a.clear_session("s");

        // Session is reopened with a fresh send in flight and a deferred foreign row.
        let s_new = a.begin_send("s");
        assert!(a.news("s", &[row("adm-foreign", "started", None, "hello")]).is_empty());

        // The stale pre-close send finishes late: it must not clear `s_new`, must not release
        // `adm-foreign` early, and must record `adm-old` in `own` so reopening never misclassifies it.
        assert!(a.finish_send("s", s_old, Some("adm-old")).is_empty());
        assert!(a.in_flight.get("s").is_some_and(|v| v == &[s_new]));
        assert!(!a.seen.contains_key("s"));

        // Now the reopened session's send finishes: only the foreign row is released.
        assert_eq!(
            a.finish_send("s", s_new, Some("adm-new")),
            vec![("adm-foreign".into(), "hello".into())]
        );
        // If `adm-old` later surfaces in queue updates on the reopened session, it is recognized as own.
        assert!(a.news("s", &[row("adm-old", "started", None, "old")]).is_empty());
    }
}
