//! A project's own chat list (`HermesClient::project_sessions`) as the Projects view keeps it: which
//! read goes out next and what its answer does. Each app holds one [`ProjectList`] per project and
//! passes it through these functions on its main thread, sending the read a step names, so every
//! app pages, refreshes and recovers the same way.
//!
//! - A refresh (first show, the lists moved, a pull) reads from the newest, with room for every chat
//!   held (so the older pages stay), up to the owner's 200; past those the held chats stay.
//! - A refresh asked while a refresh is on its way is queued: one more is sent once it settles.
//! - A refresh asked while "Load older" is on its way supersedes it: the older page is dropped (the
//!   next "Load older" reads it again, after the fresh first page).
//! - "Load older" is ignored while any read of the project is on its way, so a cursor is never sent
//!   twice, nor read past a refresh.
//! - An answer to a read that was superseded is dropped, so answers never land out of order.
//! - A cursor the owner refuses (`InvalidCursorError`) is dropped and the list read again from the
//!   newest, sized to what is held; the user can then page again.
//! - A project off screen when the lists move is marked stale, and read again when it shows.

use std::collections::HashSet;

use crate::client::{PROJECT_SESSIONS_MAX_PAGE, PROJECT_SESSIONS_PAGE};
use crate::models::{ProjectSessionsPage, ProjectSessionsRead};
use crate::workspace::append_project_sessions;

/// One project's own chats and the read of them on its way. `ProjectList()` (every field's
/// default) is a project not read yet.
#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct ProjectList {
    /// Every page read so far; `None` before the first answer, or on a gateway that cannot page.
    #[uniffi(default = None)]
    pub page: Option<ProjectSessionsPage>,
    /// The read on its way; only its answer is taken.
    #[uniffi(default = None)]
    pub reading: Option<ProjectRead>,
    /// A refresh was asked while another was on its way: one more goes out when it settles.
    #[uniffi(default = false)]
    pub refresh_queued: bool,
    /// The lists moved while the project was off screen: read again when it shows.
    #[uniffi(default = false)]
    pub stale: bool,
    /// The next fresh first page replaces what is held (a refused cursor or edited folders) so its
    /// paging cursor is authoritative and held rows past it are dropped.
    #[uniffi(default = false)]
    pub cursor_reset: bool,
    /// Numbers the reads.
    #[uniffi(default = 0)]
    pub generation: u64,
}

/// A read to send: `HermesClient::project_sessions` with this cursor and limit, its answer handed
/// back with this generation ([`project_list_answered`]).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectRead {
    pub generation: u64,
    /// `None`: from the newest; else the page after it ("Load older").
    pub cursor: Option<String>,
    /// `None`: the core's page (25).
    pub limit: Option<u32>,
}

/// The list after one event, and the read to send now, if any.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectListStep {
    pub list: ProjectList,
    pub read: Option<ProjectRead>,
}

fn idle(list: ProjectList) -> ProjectListStep {
    ProjectListStep { list, read: None }
}

fn start(mut list: ProjectList, cursor: Option<String>) -> ProjectListStep {
    list.generation += 1;
    let limit = match (&cursor, &list.page) {
        (None, Some(held)) => Some((held.sessions.len() as u32).clamp(PROJECT_SESSIONS_PAGE, PROJECT_SESSIONS_MAX_PAGE)),
        _ => None,
    };
    if cursor.is_none() {
        list.refresh_queued = false;
    }
    let read = ProjectRead { generation: list.generation, cursor, limit };
    list.reading = Some(read.clone());
    ProjectListStep { list, read: Some(read) }
}

fn refreshing(list: &ProjectList) -> bool {
    list.reading.as_ref().is_some_and(|read| read.cursor.is_none())
}

/// Read the project's chats again from the newest (the lists moved, the user pulled). Queued
/// behind a refresh on its way; a "Load older" on its way is superseded.
#[uniffi::export]
pub fn project_list_refresh(list: ProjectList) -> ProjectListStep {
    if refreshing(&list) {
        let mut list = list;
        list.refresh_queued = true;
        return idle(list);
    }
    start(list, None)
}

/// "Load older": the page after the last one read. Ignored while a read of the project is on its
/// way, or when there is no older page.
#[uniffi::export]
pub fn project_list_older(list: ProjectList) -> ProjectListStep {
    if list.reading.is_some() {
        return idle(list);
    }
    match list.page.as_ref().filter(|page| page.has_more).and_then(|page| page.next_cursor.clone()) {
        Some(cursor) => start(list, Some(cursor)),
        None => idle(list),
    }
}

/// The project came on screen: read it unless its chats are held and nothing moved since, or a
/// refresh is on its way.
#[uniffi::export]
pub fn project_list_shown(list: ProjectList) -> ProjectListStep {
    if refreshing(&list) || (list.page.is_some() && !list.stale) {
        return idle(list);
    }
    project_list_refresh(list)
}

/// The lists moved (`sessions.changed`, a sidebar or project tree read): a project on screen
/// (`shown`) reads its chats again; one off screen is marked stale.
#[uniffi::export]
pub fn project_list_moved(list: ProjectList, shown: bool) -> ProjectListStep {
    if shown {
        return project_list_refresh(list);
    }
    let mut list = list;
    if list.page.is_some() || list.reading.is_some() {
        list.stale = true;
    }
    idle(list)
}

/// The gateway disconnected or paused: drop any in-flight or queued read so reconnects never queue
/// behind an answer that will not arrive, and mark a held list stale if a refresh was lost.
pub fn project_list_disconnected(mut list: ProjectList) -> ProjectList {
    let lost_refresh = refreshing(&list) || list.refresh_queued;
    if list.reading.take().is_some() {
        list.generation += 1;
    }
    list.refresh_queued = false;
    if lost_refresh && list.page.is_some() {
        list.stale = true;
    }
    list
}

/// Gate a step on whether the gateway is connected: when disconnected, no read is sent and any
/// in-flight read is cleared via [`project_list_disconnected`].
pub fn project_list_if_connected(step: ProjectListStep, connected: bool) -> ProjectListStep {
    if connected {
        step
    } else {
        idle(project_list_disconnected(step.list))
    }
}

/// A project's own membership changed (for example its folders were edited): mark it stale, drop
/// any held tail past the next fresh page, and refresh it now if shown.
pub fn project_list_invalidated(mut list: ProjectList, shown: bool) -> ProjectListStep {
    if list.page.is_some() || list.reading.is_some() {
        list.stale = true;
        list.cursor_reset = true;
    }
    if shown {
        return project_list_refresh(list);
    }
    idle(list)
}

/// The answer to the read of `generation` (`None`: it failed). An answer to a read superseded
/// since is dropped. May name the next read: a queued refresh, or a fresh first page after a
/// refused cursor.
#[uniffi::export]
pub fn project_list_answered(list: ProjectList, generation: u64, answer: Option<ProjectSessionsRead>) -> ProjectListStep {
    let mut list = list;
    let Some(read) = list.reading.take_if(|read| read.generation == generation) else {
        return idle(list);
    };
    match answer {
        Some(ProjectSessionsRead::Page { page }) => {
            let reset = read.cursor.is_none() && list.cursor_reset;
            if read.cursor.is_none() {
                list.stale = false;
                if !list.refresh_queued {
                    list.cursor_reset = false;
                }
            }
            list.page = Some(match list.page.take() {
                Some(held) if read.cursor.is_some() => append_project_sessions(held, page),
                Some(held) if !reset => refreshed(held, page),
                _ => page,
            });
        }
        Some(ProjectSessionsRead::Unsupported) => {
            list.page = None;
            list.refresh_queued = false;
            list.stale = false;
            list.cursor_reset = false;
        }
        Some(ProjectSessionsRead::CursorRefused) => {
            if let Some(page) = list.page.as_mut() {
                page.next_cursor = None;
                page.has_more = false;
            }
            list.cursor_reset = true;
            return start(list, None);
        }
        // Kept as shown; a failed refresh stays stale so re-showing reads again.
        None => {
            if read.cursor.is_none() && list.page.is_some() {
                list.stale = true;
            }
        }
    }
    if list.refresh_queued {
        return start(list, None);
    }
    idle(list)
}

/// The newest page read again. When it is cut short of what was held (past the owner's 200), the
/// held chats older than its last row stay, with their cursor.
fn refreshed(held: ProjectSessionsPage, fresh: ProjectSessionsPage) -> ProjectSessionsPage {
    if !fresh.has_more || held.sessions.len() <= fresh.sessions.len() {
        return fresh;
    }
    let Some(last) = fresh.sessions.last().map(|s| (s.updated_at, s.session_id.clone())) else {
        return fresh;
    };
    let mut seen: HashSet<String> = fresh.sessions.iter().map(|s| s.session_id.clone()).collect();
    let mut sessions = fresh.sessions;
    sessions.extend(
        held.sessions
            .into_iter()
            .filter(|s| (s.updated_at, &s.session_id) < (last.0, &last.1) && seen.insert(s.session_id.clone())),
    );
    ProjectSessionsPage { sessions, next_cursor: held.next_cursor, has_more: held.has_more }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SessionSummary;

    fn chat(id: &str, updated: u64) -> SessionSummary {
        SessionSummary {
            session_id: id.into(),
            profile: "default".into(),
            title: Some(id.into()),
            updated_at: Some(updated),
            started_at: Some(1),
            message_count: 1,
            running: false,
            preview: None,
            model: None,
            source: Some("gui".into()),
            lineage_root_id: None,
            chat_id: None,
            chat_type: None,
            chat_name: None,
            thread_id: None,
            thread_name: None,
            pinned: false,
            unread: false,
            archived: false,
            ended: false,
        }
    }

    fn page(ids: &[(&str, u64)], cursor: Option<&str>) -> ProjectSessionsRead {
        ProjectSessionsRead::Page {
            page: ProjectSessionsPage {
                sessions: ids.iter().map(|(id, t)| chat(id, *t)).collect(),
                next_cursor: cursor.map(str::to_owned),
                has_more: cursor.is_some(),
            },
        }
    }

    fn ids(list: &ProjectList) -> Vec<&str> {
        list.page.iter().flat_map(|p| p.sessions.iter().map(|s| s.session_id.as_str())).collect()
    }

    /// The first page read and answered: `c`, `b`, and a cursor for `a`.
    fn loaded() -> ProjectList {
        let step = project_list_shown(ProjectList::default());
        let read = step.read.expect("a first show reads");
        assert_eq!((read.cursor.clone(), read.limit), (None, None), "the core's page");
        let step = project_list_answered(step.list, read.generation, Some(page(&[("c", 30), ("b", 20)], Some("cur-1"))));
        assert!(step.read.is_none());
        step.list
    }

    #[test]
    fn a_project_reads_its_first_page_when_shown_and_pages_on() {
        let list = loaded();
        assert_eq!(ids(&list), ["c", "b"]);
        assert!(project_list_shown(list.clone()).read.is_none(), "held and nothing moved: not read again");
        let step = project_list_older(list);
        let read = step.read.unwrap();
        assert_eq!((read.cursor.as_deref(), read.limit), (Some("cur-1"), None));
        let step = project_list_answered(step.list, read.generation, Some(page(&[("a", 10)], None)));
        assert_eq!(ids(&step.list), ["c", "b", "a"]);
        assert!(project_list_older(step.list).read.is_none(), "no older page");
    }

    #[test]
    fn a_refresh_while_one_is_on_its_way_is_queued_and_sent_once_after() {
        let step = project_list_refresh(loaded());
        let first = step.read.unwrap();
        assert_eq!(first.limit, Some(25), "room for what is held, at least a page");
        let step = project_list_refresh(step.list);
        assert!(step.read.is_none() && step.list.refresh_queued);
        let step = project_list_refresh(step.list);
        assert!(step.read.is_none(), "still one queued");
        let step = project_list_answered(step.list, first.generation, Some(page(&[("d", 40), ("c", 30)], Some("cur-2"))));
        let second = step.read.expect("the queued refresh goes out");
        assert_eq!((second.cursor.clone(), second.limit), (None, Some(25)));
        assert_eq!(ids(&step.list), ["d", "c"]);
        let step = project_list_answered(step.list, second.generation, Some(page(&[("e", 50), ("d", 40)], Some("cur-3"))));
        assert!(step.read.is_none() && !step.list.refresh_queued);
        assert_eq!(ids(&step.list), ["e", "d"]);
    }

    /// Refresh during "Load older": the refresh goes out at once; the older page's answer, landing
    /// after it, is dropped.
    #[test]
    fn a_refresh_supersedes_load_older_and_its_late_answer_is_dropped() {
        let step = project_list_older(loaded());
        let older = step.read.unwrap();
        let step = project_list_refresh(step.list);
        let fresh = step.read.expect("a refresh does not wait for Load older");
        let step = project_list_answered(step.list, fresh.generation, Some(page(&[("d", 40), ("c", 30)], Some("cur-2"))));
        let step = project_list_answered(step.list, older.generation, Some(page(&[("a", 10)], None)));
        assert!(step.read.is_none());
        assert_eq!(ids(&step.list), ["d", "c"], "the older page of the superseded read is not appended");
        assert_eq!(step.list.page.unwrap().next_cursor.as_deref(), Some("cur-2"));
    }

    /// "Load older" during a refresh (or a second tap) sends nothing: the cursor would be read past
    /// the refresh, or twice.
    #[test]
    fn load_older_is_ignored_while_a_read_is_on_its_way() {
        let step = project_list_refresh(loaded());
        let fresh = step.read.unwrap();
        let step = project_list_older(step.list);
        assert!(step.read.is_none(), "during a refresh");
        let step = project_list_answered(step.list, fresh.generation, Some(page(&[("c", 30), ("b", 20)], Some("cur-1"))));
        let step = project_list_older(step.list);
        let older = step.read.unwrap();
        let step = project_list_older(step.list);
        assert!(step.read.is_none(), "a second tap");
        assert_eq!(step.list.reading.as_ref().map(|r| r.generation), Some(older.generation));
    }

    /// Reads answered out of order: only the newest read's answer is taken.
    #[test]
    fn answers_to_superseded_reads_are_dropped_whatever_their_order() {
        let step = project_list_older(loaded());
        let older = step.read.unwrap();
        let step = project_list_refresh(step.list);
        let fresh = step.read.unwrap();
        let step = project_list_answered(step.list, older.generation, Some(page(&[("a", 10)], None)));
        assert_eq!(ids(&step.list), ["c", "b"], "the older answer, first to land, is dropped");
        assert_eq!(step.list.reading.as_ref().map(|r| r.generation), Some(fresh.generation), "the refresh is still awaited");
        let step = project_list_answered(step.list, fresh.generation, Some(page(&[("d", 40)], None)));
        assert_eq!(ids(&step.list), ["d"]);
        let step = project_list_answered(step.list, fresh.generation, Some(page(&[("x", 1)], None)));
        assert_eq!(ids(&step.list), ["d"], "an answer taken once");
    }

    /// A refused cursor is dropped and the list read again from the newest, sized to what is held;
    /// then the user pages again.
    #[test]
    fn a_refused_cursor_is_dropped_and_the_list_read_again_from_the_newest() {
        let step = project_list_older(loaded());
        let older = step.read.unwrap();
        let step = project_list_answered(step.list, older.generation, Some(ProjectSessionsRead::CursorRefused));
        let again = step.read.expect("read again from the newest");
        assert_eq!((again.cursor.clone(), again.limit), (None, Some(25)));
        assert_eq!(ids(&step.list), ["c", "b"], "the chats shown stay meanwhile");
        assert!(project_list_older(step.list.clone()).read.is_none(), "no cursor until the fresh page lands");
        let step = project_list_answered(step.list, again.generation, Some(page(&[("c", 30), ("b", 20)], Some("cur-new"))));
        assert_eq!(project_list_older(step.list).read.unwrap().cursor.as_deref(), Some("cur-new"));
    }

    #[test]
    fn a_project_off_screen_when_the_lists_move_is_read_when_it_shows_again() {
        let list = loaded();
        let step = project_list_moved(list.clone(), true);
        assert!(step.read.is_some(), "on screen: read at once");
        let step = project_list_moved(list, false);
        assert!(step.read.is_none() && step.list.stale);
        let step = project_list_shown(step.list);
        let read = step.read.expect("stale: read when shown");
        assert!(step.list.stale, "stays stale until the page answer lands");
        let step = project_list_answered(step.list, read.generation, Some(page(&[("c", 30), ("b", 20)], Some("cur-1"))));
        assert!(!step.list.stale);
        assert!(project_list_moved(ProjectList::default(), false).read.is_none(), "never read: nothing to mark");
    }

    #[test]
    fn an_older_gateway_or_a_failed_read_keeps_the_list_and_runs_a_queued_refresh() {
        let step = project_list_shown(ProjectList::default());
        let read = step.read.unwrap();
        let step = project_list_answered(step.list, read.generation, Some(ProjectSessionsRead::Unsupported));
        assert!(step.list.page.is_none() && step.read.is_none(), "grouped from the feed");

        let step = project_list_refresh(loaded());
        let first = step.read.unwrap();
        let step = project_list_refresh(step.list);
        let step = project_list_answered(step.list, first.generation, None);
        assert_eq!(ids(&step.list), ["c", "b"], "a failed read keeps what is shown");
        assert!(step.read.is_some(), "the queued refresh still goes out");
    }

    /// Past the owner's 200 a refresh cannot re-read all that is held: the chats past it stay.
    #[test]
    fn a_refresh_past_the_owners_cap_keeps_the_older_chats_held() {
        let held: Vec<(String, u64)> = (0..230).map(|i| (format!("c{i:03}"), 10_000 - i)).collect();
        let held_ids: Vec<(&str, u64)> = held.iter().map(|(id, t)| (id.as_str(), *t)).collect();
        let mut list = loaded();
        list.page = match page(&held_ids, Some("cur-230")) {
            ProjectSessionsRead::Page { page } => Some(page),
            _ => unreachable!(),
        };
        let step = project_list_refresh(list);
        let read = step.read.unwrap();
        assert_eq!(read.limit, Some(200));
        let mut fresh_ids = vec![("new", 20_000)];
        fresh_ids.extend(held_ids[..199].iter().copied());
        let step = project_list_answered(step.list, read.generation, Some(page(&fresh_ids, Some("cur-199"))));
        let shown = step.list.page.unwrap();
        assert_eq!(shown.sessions.len(), 231, "the new chat and all 230 held");
        assert_eq!((shown.next_cursor.as_deref(), shown.sessions.last().unwrap().session_id.as_str()), (Some("cur-230"), "c229"));
    }

    #[test]
    fn a_refused_cursor_past_the_owners_cap_restores_paging_from_the_fresh_page() {
        let held: Vec<(String, u64)> = (0..230).map(|i| (format!("c{i:03}"), 10_000 - i)).collect();
        let held_ids: Vec<(&str, u64)> = held.iter().map(|(id, t)| (id.as_str(), *t)).collect();
        let mut list = loaded();
        list.page = match page(&held_ids, Some("cur-230")) {
            ProjectSessionsRead::Page { page } => Some(page),
            _ => unreachable!(),
        };
        let step = project_list_older(list);
        let older = step.read.expect("pages with cur-230");
        let step = project_list_answered(step.list, older.generation, Some(ProjectSessionsRead::CursorRefused));
        let again = step.read.expect("reads fresh first page");
        assert_eq!((again.cursor.clone(), again.limit), (None, Some(200)));

        let step = project_list_answered(step.list, again.generation, Some(page(&held_ids[..200], Some("cur-200"))));
        let shown = step.list.page.as_ref().unwrap();
        assert_eq!(shown.sessions.len(), 200, "held rows past the fresh page are dropped");
        assert!(shown.has_more);
        assert_eq!(shown.next_cursor.as_deref(), Some("cur-200"));
        assert_eq!(project_list_older(step.list).read.unwrap().cursor.as_deref(), Some("cur-200"));
    }

    #[test]
    fn a_failed_refresh_stays_stale_until_a_page_answers() {
        // Stale project whose refresh fails stays stale and reads again when re-shown.
        let step = project_list_moved(loaded(), false);
        assert!(step.list.stale);
        let step = project_list_shown(step.list);
        let first = step.read.expect("stale: reads when shown");
        assert!(step.list.stale, "not cleared before the read succeeds");
        let step = project_list_answered(step.list, first.generation, None);
        assert!(step.list.stale, "failed read keeps the project stale");
        let step = project_list_shown(step.list);
        let retry = step.read.expect("re-showing retries the failed refresh");
        let step = project_list_answered(step.list, retry.generation, Some(page(&[("d", 40)], None)));
        assert!(!step.list.stale, "cleared once a page answers");
        assert!(project_list_shown(step.list).read.is_none());

        // Non-stale loaded project whose refresh fails becomes stale so re-showing retries it.
        let step = project_list_moved(loaded(), true);
        let read = step.read.unwrap();
        let step = project_list_answered(step.list, read.generation, None);
        assert!(step.list.stale, "failed refresh on a loaded project marks it stale");
        assert!(project_list_shown(step.list).read.is_some());
    }

    #[test]
    fn disconnect_clears_in_flight_reads_and_gates_new_reads() {
        // Starting a read while disconnected leaves `reading` empty so reconnects never wedge.
        let step = project_list_if_connected(project_list_shown(ProjectList::default()), false);
        assert!(step.read.is_none() && step.list.reading.is_none());
        assert!(project_list_shown(step.list).read.is_some(), "reads once connected");

        // Refreshing a loaded list while disconnected marks it stale without wedging `reading`.
        let step = project_list_if_connected(project_list_moved(loaded(), true), false);
        assert!(step.read.is_none() && step.list.reading.is_none() && step.list.stale);
        assert!(project_list_shown(step.list).read.is_some());

        // Disconnecting mid-refresh with a queued refresh clears both and ignores late answers.
        let step = project_list_refresh(loaded());
        let first = step.read.unwrap();
        let step = project_list_refresh(step.list);
        assert!(step.list.refresh_queued);
        let after = project_list_disconnected(step.list);
        assert!(after.reading.is_none() && !after.refresh_queued && after.stale);
        let late = project_list_answered(after.clone(), first.generation, Some(page(&[("x", 1)], None)));
        assert_eq!(ids(&late.list), ["c", "b"], "late answer from old connection is dropped");
        assert!(project_list_shown(after).read.is_some(), "reconnect refreshes instead of queueing");
    }

    #[test]
    fn invalidating_a_project_marks_it_stale_and_refreshes_when_shown() {
        // Off-screen: marked stale, drops held tail past the fresh page when shown again.
        let held: Vec<(String, u64)> = (0..230).map(|i| (format!("c{i:03}"), 10_000 - i)).collect();
        let held_ids: Vec<(&str, u64)> = held.iter().map(|(id, t)| (id.as_str(), *t)).collect();
        let mut list = loaded();
        list.page = match page(&held_ids, Some("cur-230")) {
            ProjectSessionsRead::Page { page } => Some(page),
            _ => unreachable!(),
        };
        let step = project_list_invalidated(list, false);
        assert!(step.read.is_none() && step.list.stale);
        let step = project_list_shown(step.list);
        let read = step.read.expect("stale after folder edit: refreshes when shown");
        let step = project_list_answered(step.list, read.generation, Some(page(&held_ids[..200], Some("cur-200"))));
        let shown = step.list.page.as_ref().unwrap();
        assert_eq!(shown.sessions.len(), 200, "fresh page replaces held rows after folder edit");
        assert_eq!(shown.next_cursor.as_deref(), Some("cur-200"));
        assert!(!step.list.stale);

        // On-screen: refreshes immediately.
        let step = project_list_invalidated(loaded(), true);
        let read = step.read.expect("shown: refreshes immediately");
        let step = project_list_answered(step.list, read.generation, Some(page(&[("only", 50)], None)));
        assert_eq!(ids(&step.list), ["only"]);
        assert!(!step.list.stale);
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct MoveProjectChoice {
    pub project: crate::ProjectNode,
    pub current: bool,
}

/// A workspace move requires a nonempty cwd. The gateway expands "~" to home,
/// which its project tree groups under No project. Keep this escape visible
/// during search. Membership is by session, never the active project for drafts.
#[uniffi::export]
pub fn move_project_choices(
    projects: Vec<crate::ProjectNode>,
    session_ids: Vec<String>,
    query: String,
) -> Vec<MoveProjectChoice> {
    let query = query.trim().to_lowercase();
    let home = crate::ProjectNode {
        id: "__no_project__".into(),
        label: "No project".into(),
        path: Some("~".into()),
        color: None,
        icon: None,
        is_auto: false,
        is_no_project: true,
        session_count: 0,
        last_active: None,
        session_ids: Vec::new(),
    };
    let mut choices = Vec::new();
    let mut assigned = false;
    for project in projects {
        if project.is_no_project {
            continue;
        }
        let current = session_ids
            .iter()
            .any(|id| !id.is_empty() && project.session_ids.contains(id));
        assigned |= current;
        let Some(path) = project.path.as_ref().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if project.label.to_lowercase().contains(&query) || path.to_lowercase().contains(&query) {
            choices.push(MoveProjectChoice { project, current });
        }
    }
    choices.insert(
        0,
        MoveProjectChoice {
            project: home,
            current: !assigned,
        },
    );
    choices
}

#[test]
fn move_choices_keep_home_filter_paths_and_preserve_membership() {
    let mut project = move_project_choices(vec![], vec!["one".into()], "".into())
        .remove(0)
        .project;
    assert_eq!(project.path.as_deref(), Some("~"));
    project.is_no_project = false;
    project.id = "work".into();
    project.label = "Work".into();
    project.path = Some("/srv/code".into());
    project.session_ids = vec!["one".into()];
    for query in ["work", " CODE "] {
        let rows = move_project_choices(vec![project.clone()], vec!["one".into()], query.into());
        assert!(!rows[0].current && rows[1].current);
    }
    let rows = move_project_choices(vec![project], vec!["one".into()], "zzz".into());
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].current);
}

#[test]
fn move_choices_match_stored_session_id() {
    let project = crate::ProjectNode {
        id: "work".into(),
        label: "Work".into(),
        path: Some("/srv/code".into()),
        color: None,
        icon: None,
        is_auto: false,
        is_no_project: false,
        session_count: 1,
        last_active: None,
        session_ids: vec!["stored-1".into()],
    };
    let rows = move_project_choices(
        vec![project.clone()],
        vec!["runtime-1".into(), "stored-1".into()],
        "".into(),
    );
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].current, "No project must not be current when stored id matches");
    assert!(rows[1].current, "Work must be current when stored id matches");

    let filtered = move_project_choices(
        vec![project],
        vec!["runtime-1".into(), "stored-1".into()],
        "zzz".into(),
    );
    assert_eq!(filtered.len(), 1);
    assert!(!filtered[0].current, "No project stays non-current even when matching project is filtered out");
}
