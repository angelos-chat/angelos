//! A profile's cron jobs and their runs, as Hermes Desktop's sidebar lists them
//! (`apps/desktop/src/app/chat/sidebar/cron-jobs-section.tsx`): jobs from
//! `GET /api/cron/jobs?profile=…`, a job's recent runs from `GET /api/cron/jobs/{id}/runs`
//! (`hermes_cli/web_routers/cron.py`). A run is either a `source = cron` session (an agent run)
//! or, for a script-only job (`no_agent`), a `cron_output` row for its output file, which has no
//! session behind it.
//!
//! The jobs also say where each posts its results, so the app can list an agent run in the chat
//! it went to: the gateway keeps no copy in the target chat's conversation (`cron.mirror_delivery`
//! and the per-job `attach_to_session` are off by default, `website/docs/user-guide/features/cron.md`),
//! and the run's row does not name the target. `deliver` is comma-separated `origin`,
//! `platform:chat_id[:thread_id]`, `local`, …; `origin` is the chat the job was made in.
//!
//! A run is matched to its job by its title, which the scheduler writes as the job's name with
//! runs of whitespace made one space, cut to 60 characters, then ` · ` and the run's time, or
//! `cron <job id>` (`cron/scheduler.py` `_cron_title`); a pre-unified run's id is
//! `cron_<job id>_<time>`. `title_base` is that name part.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use serde_json::Value;

use crate::models::{ProfileSessions, SessionSummary};

/// One chat a cron job posts to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct CronDelivery {
    pub job_id: String,
    pub job_name: String,
    /// What the job's runs are titled before ` · <time>`.
    pub title_base: String,
    pub platform: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
}

/// One cron job, as the sidebar shows it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CronJob {
    pub id: String,
    /// Desktop's `jobTitle`: the name, else the first 60 characters of the prompt, then of the
    /// script, else the id.
    pub title: String,
    pub title_base: String,
    /// Desktop's `jobState`: the stored `state`, else `disabled` / `scheduled` from `enabled`.
    pub state: String,
    pub enabled: bool,
    /// The schedule as the gateway words it (`schedule_display`, e.g. `0 0 * * *`).
    pub schedule: Option<String>,
    /// ISO 8601, as stored.
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    /// A script-only job (`no_agent`): its runs are output files, not sessions.
    pub script_only: bool,
    pub deliveries: Vec<CronDelivery>,
}

/// What the sidebar can do to a job (desktop's `cron-jobs-section.tsx` actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CronJobAction {
    /// `POST …/trigger`: fire it now. The gateway answers when the run is over, with the job.
    RunNow,
    Pause,
    Resume,
    /// `DELETE /api/cron/jobs/{id}`: it stops firing; nothing comes back.
    Delete,
}

/// One run of a job, newest first in a runs answer.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CronRun {
    pub id: String,
    /// The run's session (an agent run); `None` for a script-only run's output.
    pub session_id: Option<String>,
    pub title: Option<String>,
    /// A script-only run's output, as much as the gateway previews of it.
    pub preview: Option<String>,
    /// How a script-only run ended, from its title (`COMPLETED · …`, `FAILED · Script exited
    /// with code 1`), lowercased; `None` when the title does not say.
    pub status: Option<String>,
    /// When it ran: its last activity, else its start (Unix seconds).
    pub at: Option<f64>,
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn cut(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

/// `" ".join(job_name.split())[:60].strip() or f"cron {job_id}"`.
fn title_base(name: &str, job_id: &str) -> String {
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = collapsed.chars().take(60).collect();
    let cut = cut.trim();
    if cut.is_empty() { format!("cron {job_id}") } else { cut.to_owned() }
}

/// A job's chat targets: `origin` is the chat it was created in; `platform:chat[:thread]` an
/// explicit one. `local`, broadcasts (`all`), bare platform names (a home channel the app cannot
/// place) and room tokens name no chat.
fn targets(job: &Value) -> Vec<(String, String, Option<String>)> {
    let deliver: Vec<String> = match job.get("deliver") {
        Some(Value::String(s)) => s.split(',').map(|t| t.trim().to_owned()).collect(),
        Some(Value::Array(list)) => list.iter().filter_map(|t| t.as_str()).map(|t| t.trim().to_owned()).collect(),
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for token in deliver {
        if token.eq_ignore_ascii_case("origin") {
            let origin = job.get("origin");
            let platform = text(origin.and_then(|o| o.get("platform"))).map(|p| p.to_ascii_lowercase());
            if let (Some(platform), Some(chat)) = (platform, text(origin.and_then(|o| o.get("chat_id")))) {
                out.push((platform, chat, text(origin.and_then(|o| o.get("thread_id")))));
            }
            continue;
        }
        let mut parts = token.splitn(3, ':');
        let (Some(platform), Some(chat)) = (parts.next(), parts.next()) else { continue };
        let platform = platform.trim().to_ascii_lowercase();
        if platform.is_empty() || !platform.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || platform == "room" {
            continue;
        }
        let chat = chat.trim();
        if chat.is_empty() {
            continue;
        }
        let thread = parts.next().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
        out.push((platform, chat.to_owned(), thread));
    }
    out
}

/// The jobs of a `GET /api/cron/jobs` answer (a list, or `{"jobs": […]}`).
pub fn cron_jobs(jobs: &Value) -> Vec<CronJob> {
    let list = jobs.as_array().or_else(|| jobs.get("jobs").and_then(Value::as_array));
    let mut out = Vec::new();
    for job in list.into_iter().flatten() {
        let Some(id) = text(job.get("id")).or_else(|| text(job.get("job_id"))) else { continue };
        let name = text(job.get("name")).unwrap_or_default();
        let title = if !name.is_empty() {
            name.clone()
        } else {
            text(job.get("prompt")).or_else(|| text(job.get("script"))).map(|t| cut(&t, 60)).unwrap_or_else(|| id.clone())
        };
        let enabled = job.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let state = text(job.get("state")).unwrap_or_else(|| if enabled { "scheduled".into() } else { "disabled".into() });
        let base = title_base(&name, &id);
        let mut seen = HashSet::new();
        let deliveries = targets(job)
            .into_iter()
            .map(|(platform, chat_id, thread_id)| CronDelivery {
                job_id: id.clone(), job_name: name.clone(), title_base: base.clone(), platform, chat_id, thread_id,
            })
            .filter(|d| seen.insert(d.clone()))
            .collect();
        out.push(CronJob {
            title,
            title_base: base,
            state,
            enabled,
            schedule: text(job.get("schedule_display")),
            next_run_at: text(job.get("next_run_at")),
            last_run_at: text(job.get("last_run_at")),
            last_status: text(job.get("last_status")),
            script_only: job.get("no_agent").and_then(Value::as_bool).unwrap_or(false),
            deliveries,
            id,
        });
    }
    out
}

/// The runs of a `GET /api/cron/jobs/{id}/runs` answer (`{"runs": […]}`, or a bare list).
pub fn cron_runs(answer: &Value) -> Vec<CronRun> {
    let list = answer.get("runs").and_then(Value::as_array).or_else(|| answer.as_array());
    list.into_iter()
        .flatten()
        .filter_map(|row| {
            let id = text(row.get("id")).or_else(|| text(row.get("session_id")))?;
            let is_session = row.get("source").and_then(Value::as_str) == Some("cron");
            let at = row.get("last_active").and_then(Value::as_f64).or_else(|| row.get("started_at").and_then(Value::as_f64));
            let title = text(row.get("title"));
            let status = title.as_deref().and_then(|t| t.split_once(" · ")).map(|(head, _)| head).filter(|head| {
                head.len() >= 3 && head.chars().all(|c| c.is_ascii_uppercase() || c == '_')
            });
            Some(CronRun {
                session_id: is_session.then(|| id.clone()),
                status: if is_session { None } else { status.map(str::to_ascii_lowercase) },
                title,
                preview: if is_session { None } else { text(row.get("preview")) },
                at,
                id,
            })
        })
        .collect()
}

// MARK: - CronSections & CronRuns (`apps/ios/Angelos/Model/CronSections.swift`, `HermesAppModel+MessageFiles.swift:291-313`)

/// One cron-sourced session row across profiles (`CronSections.swift:15-31`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CronSessionRow {
    pub profile: String,
    pub session: SessionSummary,
}

/// Result of `CronJobGroup.split` (`CronSections.swift:43-50`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronJobSplit {
    pub job: String,
    pub when: Option<String>,
}

/// One cron job's runs, newest first (`CronSections.swift:36-65`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CronJobGroup {
    pub id: String,
    pub profile: String,
    pub name: String,
    pub runs: Vec<CronSessionRow>,
}

pub(crate) fn is_cron_session_ref(session: &SessionSummary) -> bool {
    session
        .source
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("cron"))
}

/// Whether `session` is a cron run (`source == "cron"`, trimmed and case-insensitive).
#[uniffi::export]
pub fn is_cron_session(session: SessionSummary) -> bool {
    is_cron_session_ref(&session)
}

/// Scheduled runs stay out of both the recent and project conversation lists (`CronSections.swift:6`).
#[uniffi::export]
pub fn conversation_sessions(group: ProfileSessions) -> Vec<SessionSummary> {
    group
        .sessions
        .into_iter()
        .filter(|s| !is_cron_session_ref(s))
        .collect()
}

/// Newest updates first, with unknown update times at the end.
pub(crate) fn session_activity_order(session: &SessionSummary) -> Reverse<Option<u64>> {
    Reverse(session.updated_at)
}

/// The profile's own sessions as listed under it: cron runs go under Cron Jobs and pinned rows
/// go to the Pinned block (`HermesAppModel+SessionExtras.swift:58`).
#[uniffi::export]
pub fn listed_sessions(group: ProfileSessions) -> Vec<SessionSummary> {
    let mut rows: Vec<_> = group
        .sessions
        .into_iter()
        .filter(|s| !is_cron_session_ref(s) && !s.pinned)
        .collect();
    rows.sort_by_key(session_activity_order);
    rows
}

/// All cron-sourced session rows across `groups`, newest first (`CronSessionRow.rows`, `CronSections.swift:20-30`).
#[uniffi::export]
pub fn cron_session_rows(groups: Vec<ProfileSessions>) -> Vec<CronSessionRow> {
    let mut rows: Vec<CronSessionRow> = groups
        .into_iter()
        .flat_map(|group| {
            let profile = group.profile.name;
            group
                .sessions
                .into_iter()
                .filter(is_cron_session_ref)
                .map(move |session| CronSessionRow {
                    profile: profile.clone(),
                    session,
                })
        })
        .collect();
    rows.sort_by(|a, b| {
        let lhs = a.session.updated_at.or(a.session.started_at).unwrap_or(0);
        let rhs = b.session.updated_at.or(b.session.started_at).unwrap_or(0);
        rhs.cmp(&lhs)
            .then_with(|| a.session.session_id.cmp(&b.session.session_id))
    });
    rows
}

/// `"Price watch · Nov 11 20:05"` → `("Price watch", Some("Nov 11 20:05"))`; anything else → `(title, None)`
/// (`CronJobGroup.split`, `CronSections.swift:43-50`).
#[uniffi::export]
pub fn split_cron_job_title(title: String) -> CronJobSplit {
    let Some((before, when)) = title.rsplit_once(" · ") else {
        return CronJobSplit { job: title, when: None };
    };
    let parts: Vec<&str> = when.split(' ').filter(|s| !s.is_empty()).collect();
    let looks_like_time = parts.len() == 3
        && parts[0].chars().count() == 3
        && parts[0].chars().all(char::is_alphabetic)
        && !parts[1].is_empty()
        && parts[1].chars().all(char::is_numeric)
        && parts[2].contains(':');
    if looks_like_time {
        CronJobSplit {
            job: before.to_owned(),
            when: Some(when.to_owned()),
        }
    } else {
        CronJobSplit { job: title, when: None }
    }
}

/// `rows` (newest first) grouped by profile and job, the job with the newest run first
/// (`CronJobGroup.groups`, `CronSections.swift:53-64`).
#[uniffi::export]
pub fn cron_job_groups(rows: Vec<CronSessionRow>) -> Vec<CronJobGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, (String, String, Vec<CronSessionRow>)> = HashMap::new();
    for row in rows {
        let name = split_cron_job_title(row.session.title.clone().unwrap_or_default()).job;
        let job = if name.trim().is_empty() {
            "Untitled job".to_owned()
        } else {
            name
        };
        let key = format!("{}\u{1F}{}", row.profile, job);
        if !by_key.contains_key(&key) {
            order.push(key.clone());
        }
        by_key
            .entry(key)
            .or_insert_with(|| (row.profile.clone(), job, Vec::new()))
            .2
            .push(row);
    }
    order
        .into_iter()
        .filter_map(|key| {
            let (profile, name, runs) = by_key.remove(&key)?;
            Some(CronJobGroup {
                id: key,
                profile,
                name,
                runs,
            })
        })
        .collect()
}

pub(crate) fn cron_run_belongs_ref(run: &SessionSummary, job_id: &str, title_base: &str) -> bool {
    let title = run.title.as_deref().unwrap_or("");
    title.starts_with(&format!("{title_base} · "))
        || title == format!("cron {job_id}")
        || run.session_id.starts_with(&format!("cron_{job_id}_"))
}

pub(crate) fn cron_run_deliveries_ref(run: &SessionSummary, all: &[CronDelivery]) -> Vec<CronDelivery> {
    if all.is_empty() {
        return Vec::new();
    }
    let matching: Vec<CronDelivery> = all
        .iter()
        .filter(|d| cron_run_belongs_ref(run, &d.job_id, &d.title_base))
        .cloned()
        .collect();
    let unique_jobs: HashSet<&str> = matching.iter().map(|d| d.job_id.as_str()).collect();
    if unique_jobs.len() == 1 {
        matching
    } else {
        Vec::new()
    }
}

/// Whether `run` is one of a job's runs (`CronRuns.belongs`, `HermesAppModel+MessageFiles.swift:295-298`).
#[uniffi::export]
pub fn cron_run_belongs(run: SessionSummary, job_id: String, title_base: String) -> bool {
    cron_run_belongs_ref(&run, &job_id, &title_base)
}

/// The job `run` belongs to, when exactly one does (`CronRuns.job`, `HermesAppModel+MessageFiles.swift:301-304`).
#[uniffi::export]
pub fn cron_run_job(run: SessionSummary, jobs: Vec<CronJob>) -> Option<CronJob> {
    let mut matching: Vec<CronJob> = jobs
        .into_iter()
        .filter(|j| cron_run_belongs_ref(&run, &j.id, &j.title_base))
        .collect();
    (matching.len() == 1).then(|| matching.remove(0))
}

/// The targets of the job `run` belongs to (`CronRuns.deliveries`, `HermesAppModel+MessageFiles.swift:307-312`).
#[uniffi::export]
pub fn cron_run_deliveries(run: SessionSummary, all: Vec<CronDelivery>) -> Vec<CronDelivery> {
    cron_run_deliveries_ref(&run, &all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_jobs_title_state_and_targets_come_from_its_record() {
        let jobs = json!([
            { "id": "a1", "name": "Price  watch\nnightly", "deliver": "telegram:-1003:1678", "no_agent": true,
              "state": "scheduled", "next_run_at": "2026-11-12T00:05:00+00:00", "schedule_display": "*/5 * * * *",
              "origin": { "platform": "telegram", "chat_id": "-1003", "thread_id": "1678" } },
            { "id": "b2", "name": "Daily update", "deliver": "origin", "enabled": false,
              "origin": { "platform": "Telegram", "chat_id": 163, "thread_id": null } },
            { "id": "c3", "name": "Repair deals", "deliver": "telegram:-1003:1080, telegram:185, local, all, telegram, room:abc" },
            { "id": "d4", "prompt": "Check the backups and tell me which ones failed overnight, with the error of each one", "deliver": "local" },
            { "name": "no id", "deliver": "telegram:1" },
        ]);
        let got = cron_jobs(&jobs);
        assert_eq!(got.iter().map(|j| (j.id.as_str(), j.state.as_str(), j.script_only)).collect::<Vec<_>>(),
                   vec![("a1", "scheduled", true), ("b2", "disabled", false), ("c3", "scheduled", false), ("d4", "scheduled", false)]);
        assert_eq!((got[0].title.as_str(), got[0].title_base.as_str()), ("Price  watch\nnightly", "Price watch nightly"));
        assert_eq!((got[0].schedule.as_deref(), got[0].next_run_at.as_deref()), (Some("*/5 * * * *"), Some("2026-11-12T00:05:00+00:00")));
        let chats = |j: &CronJob| j.deliveries.iter().map(|d| (d.chat_id.clone(), d.thread_id.clone())).collect::<Vec<_>>();
        assert_eq!(chats(&got[0]), vec![("-1003".to_string(), Some("1678".to_string()))]);
        assert_eq!(chats(&got[1]), vec![("163".to_string(), None)]);
        assert_eq!(chats(&got[2]), vec![("-1003".to_string(), Some("1080".to_string())), ("185".to_string(), None)]);
        assert!(got[3].title.ends_with('…') && got[3].title.chars().count() == 61 && got[3].deliveries.is_empty());
        assert_eq!(title_base(&"x".repeat(70), "j"), "x".repeat(60));
        assert_eq!(title_base("  ", "j9"), "cron j9");
    }

    #[test]
    fn a_run_is_a_session_or_a_script_only_output() {
        let runs = cron_runs(&json!({ "runs": [
            { "id": "local-abc", "source": "cron", "title": "Watch · Nov 12 00:05", "started_at": 100.0, "last_active": 130.5, "preview": "x" },
            { "id": "cron_output:a1:2026-11-12_00-01-19", "source": "cron_output", "title": "FAILED · Script exited with code 1",
              "preview": "Backup ok: 3 files", "started_at": 90.0, "last_active": 90.0 },
        ], "limit": 5 }));
        assert_eq!(runs[0].session_id.as_deref(), Some("local-abc"));
        assert_eq!((runs[0].at, runs[0].preview.as_deref()), (Some(130.5), None));
        assert_eq!((runs[1].session_id.as_deref(), runs[1].preview.as_deref()), (None, Some("Backup ok: 3 files")));
        assert_eq!((runs[0].status.as_deref(), runs[1].status.as_deref()), (None, Some("failed")));
    }

    fn summary(id: &str, source: Option<&str>, updated: u64, profile: &str, title: Option<&str>) -> SessionSummary {
        SessionSummary {
            session_id: id.into(),
            profile: profile.into(),
            title: title.map(str::to_owned).or_else(|| Some(id.to_uppercase())),
            updated_at: Some(updated),
            started_at: Some(1),
            message_count: 2,
            running: false,
            preview: Some("last words".into()),
            model: None,
            source: source.map(str::to_owned),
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

    #[test]
    fn listed_sessions_are_newest_first_with_unknown_activity_last() {
        use crate::models::ProfileSummary;

        let mut unknown = summary("unknown", None, 100, "default", None);
        unknown.updated_at = None;
        unknown.started_at = Some(100);
        let mut pinned = summary("pinned", None, 80, "default", None);
        pinned.pinned = true;
        let rows = listed_sessions(ProfileSessions {
            profile: ProfileSummary::named("default", true),
            sessions: vec![
                unknown,
                summary("old", None, 0, "default", None),
                pinned,
                summary("new", None, 20, "default", None),
                summary("cron", Some("cron"), 50, "default", None),
                summary("same-time", None, 20, "default", None),
            ],
            error: None,
            messaging: Vec::new(),
            messaging_error: None,
        });
        let ids: Vec<_> = rows.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(ids, ["new", "same-time", "old", "unknown"]);
    }

    #[test]
    fn cron_runs_are_separate_from_conversations_across_profiles() {
        use crate::models::ProfileSummary;
        let groups = vec![
            ProfileSessions {
                profile: ProfileSummary::named("default", true),
                sessions: vec![
                    summary("chat", None, 500, "default", None),
                    summary("cron-old", Some("cron"), 100, "default", None),
                    summary("terminal", Some("cli"), 400, "default", None),
                ],
                error: None,
                messaging: Vec::new(),
                messaging_error: None,
            },
            ProfileSessions {
                profile: ProfileSummary::named("work", false),
                sessions: vec![
                    summary("cron-new", Some(" CRON\n"), 300, "work", None),
                    summary("named-cron", Some("desktop"), 200, "work", None),
                ],
                error: None,
                messaging: Vec::new(),
                messaging_error: None,
            },
        ];
        let conv_ids: Vec<String> = groups
            .iter()
            .cloned()
            .flat_map(conversation_sessions)
            .map(|s| s.session_id)
            .collect();
        assert_eq!(conv_ids, vec!["chat", "terminal", "named-cron"]);
        let cron = cron_session_rows(groups);
        assert_eq!(
            cron.iter().map(|r| r.session.session_id.as_str()).collect::<Vec<_>>(),
            vec!["cron-new", "cron-old"]
        );
        assert_eq!(
            cron.iter().map(|r| r.profile.as_str()).collect::<Vec<_>>(),
            vec!["work", "default"]
        );
        assert!(cron_session_rows(Vec::new()).is_empty());
        let cron_set: HashSet<String> = cron.into_iter().map(|r| r.session.session_id).collect();
        let conv_set: HashSet<String> = conv_ids.into_iter().collect();
        assert!(cron_set.is_disjoint(&conv_set));
    }

    #[test]
    fn cron_runs_group_by_job_newest_job_first() {
        let run = |id: &str, title: &str, at: u64| CronSessionRow {
            profile: "default".into(),
            session: summary(id, Some("cron"), at, "default", Some(title)),
        };
        let rows = vec![
            run("c", "Price watch · Nov 11 20:10", 30),
            run("b", "Backup · Nov 11 20:05", 20),
            run("a", "Price watch · Nov 11 20:00", 10),
            run("d", "cron j9", 5),
        ];
        let groups = cron_job_groups(rows);
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            vec!["Price watch", "Backup", "cron j9"]
        );
        assert_eq!(
            groups[0]
                .runs
                .iter()
                .map(|r| r.session.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["c", "a"]
        );
        assert_eq!(
            split_cron_job_title("Price watch · Nov 11 20:10".into()).when.as_deref(),
            Some("Nov 11 20:10")
        );
        assert_eq!(
            split_cron_job_title("A · B · Nov 11 20:10".into()).job,
            "A · B",
            "only the last part is the time"
        );
        assert_eq!(
            split_cron_job_title("Plain · title".into()).when,
            None,
            "a title without a time is its own job"
        );
    }
}
