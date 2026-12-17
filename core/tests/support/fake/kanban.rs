//! Fake handlers for Kanban K1 (read the board): the bundled `kanban` dashboard plugin's read
//! routes under `/api/plugins/kanban/` (`plugins/kanban/dashboard/plugin_api.py`: `get_board`
//! `:292-358`, `get_task` `:381-413`, `list_boards` `:1414-1430`), over a small in-memory board.
//! Rows are built as the plugin serialises them (`_task_dict` `:179-192`, `asdict` of
//! `kanban_db.py` `Task` `:595`, `Run` `:682`, `Comment` `:719`; `_attachment_dict` `:195-199`).

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{workspace::json_reply, FakeState};

/// `kanban_workflow.DEFAULT_WORKFLOW` keys (`plugin_api.py:217` `BOARD_COLUMNS`).
pub const BOARD_COLUMNS: [&str; 8] = [
    "triage",
    "todo",
    "scheduled",
    "ready",
    "running",
    "blocked",
    "review",
    "done",
];
const PREFIX: &str = "/api/plugins/kanban/";
const SUMMARY_PREVIEW_CHARS: usize = 200;

/// One board's rows (its own `kanban.db`).
#[derive(Clone, Default)]
pub struct FakeKanbanBoard {
    pub slug: String,
    pub name: String,
    pub archived: bool,
    /// `asdict(Task)` rows; [`task`] builds one.
    pub tasks: Vec<Value>,
    /// `task_links` (parent, child).
    pub links: Vec<(String, String)>,
    /// `asdict(Comment)` rows.
    pub comments: Vec<Value>,
    /// `asdict(Run)` rows, in start order.
    pub runs: Vec<Value>,
    /// `_attachment_dict` rows.
    pub attachments: Vec<Value>,
    /// task id → `_attach_diagnostics`' card summary (`warnings`).
    pub warnings: HashMap<String, Value>,
    pub latest_event_id: u64,
}

/// The plugin on the fake's host. `installed: false` (the default): its routes are not mounted,
/// so each answers the dashboard's unknown-endpoint 404.
#[derive(Clone, Default)]
pub struct FakeKanban {
    pub installed: bool,
    /// When `installed == false`, optional 404 `detail` (e.g. `"Plugin not found"`).
    pub missing_plugin_detail: Option<String>,
    /// Action route names to treat as unmounted (404) even while installed (e.g. `"decompose"`).
    pub missing_routes: Vec<String>,
    /// `kanban_db.get_current_board()`.
    pub current: String,
    pub boards: Vec<FakeKanbanBoard>,
    pub now: i64,
    /// When `false`, creating a ready assigned task includes a dispatcher `warning`.
    pub dispatcher_running: bool,
    pub specify_refusal: Option<String>,
    pub decompose_refusal: Option<String>,
    /// `true`: Decompose fans out into two children; `false`: refines in place.
    pub decompose_fanout: bool,
    pub dispatch_locked: bool,
    /// Recorded write requests: `(verb, route, body_json)`.
    pub writes: Vec<(String, String, Value)>,
    pub next_task_seq: u64,
    pub next_comment_id: i64,
    /// Omit `counts` on `GET /boards` to simulate an older plugin (D4).
    pub omit_counts: bool,
    /// Return `{}` for `counts` on these board slugs to simulate `_board_counts` error (D4).
    pub empty_counts_boards: Vec<String>,
    /// Return 500 on `GET /board?board=<slug>` for these slugs (D4 per-board error isolation).
    pub failing_boards: Vec<String>,
    /// After `POST /comments` succeeds for task id, move its status to simulate a concurrent transition (M1).
    pub status_after_comment: HashMap<String, String>,
    /// Refuse `PATCH {"status":"ready"}` with 409 for these task ids (M1 partial-failure test).
    pub fail_ready_patch: Vec<String>,
}

/// An `asdict(Task)` row with the dataclass's defaults (`kanban_db.py:595-642`).
pub fn task(id: &str, title: &str, status: &str) -> Value {
    json!({
        "id": id, "title": title, "body": null, "assignee": null, "status": status, "priority": 0,
        "created_by": "user", "created_at": 1_000, "started_at": null, "completed_at": null,
        "workspace_kind": "scratch", "workspace_path": null, "claim_lock": null, "claim_expires": null,
        "tenant": null, "branch_name": null, "project_id": null, "result": null, "idempotency_key": null,
        "consecutive_failures": 0, "worker_pid": null, "last_failure_error": null, "max_runtime_seconds": null,
        "last_heartbeat_at": null, "current_run_id": null, "workflow_template_id": null, "current_step_key": null,
        "skills": null, "model_override": null, "provider_override": null, "reasoning_effort": null,
        "max_retries": null, "goal_mode": false, "goal_max_turns": null, "session_id": null, "block_kind": null,
        "block_recurrences": 0, "completion_contract": null, "scheduled_until": null,
    })
}

/// An `asdict(Run)` row (`kanban_db.py:682-700`).
pub fn run(id: i64, task_id: &str, profile: &str, status: &str, started_at: i64, ended_at: Option<i64>) -> Value {
    json!({
        "id": id, "task_id": task_id, "profile": profile, "step_key": null, "status": status, "claim_lock": null,
        "claim_expires": null, "worker_pid": 4242, "max_runtime_seconds": null, "last_heartbeat_at": null,
        "started_at": started_at, "ended_at": ended_at, "outcome": null, "summary": null, "metadata": null, "error": null,
    })
}

impl FakeKanban {
    /// The plugin installed with a `default` board (the current one), a `research` board and an
    /// archived `old` one. `default` holds a card in every column, three running cards for two
    /// profiles, a parent with two children, comments, runs and an attachment.
    pub fn sample() -> Self {
        let mut default = FakeKanbanBoard { slug: "default".into(), name: "Default".into(), latest_event_id: 77, ..Default::default() };
        let with = |id: &str, title: &str, status: &str, f: &dyn Fn(&mut Value)| {
            let mut t = task(id, title, status);
            f(&mut t);
            t
        };
        default.tasks = vec![
            with("t_triage", "Sort the inbox", "triage", &|_| {}),
            with("t_todo", "Write the docs", "todo", &|t| {
                t["assignee"] = json!("writer");
                t["priority"] = json!(1);
                t["created_at"] = json!(1_100);
            }),
            with("t_low", "Tidy the wiki", "todo", &|t| {
                t["assignee"] = json!("writer");
                t["created_at"] = json!(1_050);
            }),
            // A status this client does not know: the plugin buckets it into `todo` (`:342`).
            with("t_odd", "Someday maybe", "someday", &|t| t["created_at"] = json!(1_200)),
            with("t_later", "Run nightly sync", "scheduled", &|t| t["created_at"] = json!(1_250)),
            with("t_ready", "Ship the release", "ready", &|t| {
                t["assignee"] = json!("ops");
                t["priority"] = json!(5);
                t["tenant"] = json!("acme");
            }),
            with("t_build", "Build the feature", "running", &|t| {
                t["assignee"] = json!("coder");
                t["tenant"] = json!("acme");
                t["priority"] = json!(3);
                t["body"] = json!("## Goal\n\nBuild **it**.");
                t["started_at"] = json!(1_300);
                t["current_run_id"] = json!(2);
            }),
            with("t_review", "Review the PR", "running", &|t| {
                t["assignee"] = json!("reviewer");
                t["started_at"] = json!(1_400);
            }),
            with("t_tests", "Fix the tests", "running", &|t| {
                t["assignee"] = json!("coder");
                t["started_at"] = json!(1_450);
            }),
            with("t_key", "Need an API key", "blocked", &|t| {
                t["assignee"] = json!("coder");
                t["block_kind"] = json!("needs_input");
            }),
            with("t_rev", "Approve release notes", "review", &|t| {
                t["created_at"] = json!(1_480);
            }),
            with("t_plan", "Plan the work", "done", &|t| {
                t["assignee"] = json!("planner");
                t["completed_at"] = json!(900);
                t["result"] = json!("Planned.");
            }),
            with("t_research", "Research options", "done", &|t| {
                t["assignee"] = json!("researcher");
                t["completed_at"] = json!(950);
            }),
            // Archived rows stay off the board (`list_tasks(include_archived=False)`).
            with("t_gone", "Archived task", "archived", &|_| {}),
        ];
        default.links = vec![
            ("t_plan".into(), "t_build".into()),
            ("t_build".into(), "t_research".into()),
            ("t_build".into(), "t_todo".into()),
        ];
        default.comments = vec![
            json!({"id": 1, "task_id": "t_build", "author": "ana", "body": "Please hurry.", "created_at": 1_310}),
            json!({"id": 2, "task_id": "t_key", "author": "coder", "body": "Which key?", "created_at": 1_320}),
        ];
        let long_summary = format!("Handoff: {}", "x".repeat(250));
        let mut first = run(1, "t_build", "coder", "crashed", 1_300, Some(1_360));
        first["outcome"] = json!("crashed");
        first["summary"] = json!(long_summary);
        first["error"] = json!("worker exited 1");
        let second = run(2, "t_build", "coder", "running", 1_500, None);
        let mut plan = run(3, "t_plan", "planner", "done", 800, Some(900));
        plan["outcome"] = json!("completed");
        plan["summary"] = json!("Planned it all.");
        let review = run(4, "t_review", "reviewer", "running", 1_400, None);
        let mut rev_run = run(5, "t_rev", "writer", "done", 1_460, Some(1_480));
        rev_run["outcome"] = json!("review_requested");
        rev_run["summary"] = json!("Ready for final sign-off.");
        default.runs = vec![first, second, plan, review, rev_run];
        default.attachments = vec![json!({
            "id": 9, "task_id": "t_build", "filename": "spec.pdf", "content_type": "application/pdf", "size": 2048,
            "uploaded_by": "ana", "stored_path": "/srv/hermes/kanban/attachments/t_build/spec.pdf", "created_at": 1_305,
        })];
        default.warnings.insert(
            "t_key".into(),
            json!({"count": 2, "kinds": {"stale_heartbeat": 2}, "latest_at": 1_330, "highest_severity": "warning"}),
        );
        let research = FakeKanbanBoard {
            slug: "research".into(),
            name: "Research lab".into(),
            tasks: vec![with("r_read", "Read the papers", "ready", &|t| t["assignee"] = json!("researcher"))],
            latest_event_id: 5,
            ..Default::default()
        };
        let old = FakeKanbanBoard { slug: "old".into(), name: "Old".into(), archived: true, ..Default::default() };
        Self {
            installed: true,
            current: "default".into(),
            boards: vec![default, research, old],
            now: 2_000,
            dispatcher_running: true,
            decompose_fanout: true,
            next_task_seq: 1,
            next_comment_id: 10,
            ..Default::default()
        }
    }

    fn board(&self, slug: &str) -> Option<&FakeKanbanBoard> {
        self.boards.iter().find(|b| b.slug == slug)
    }

    fn resolve_slug(&self, board: Option<&String>) -> Result<String, (&'static str, String)> {
        let Some(raw) = board.filter(|b| !b.is_empty()) else {
            return self.board(&self.current).map(|b| b.slug.clone()).ok_or(("404 Not Found", "board does not exist".into()));
        };
        let slug = raw.trim().to_lowercase();
        let valid = !slug.is_empty()
            && slug.len() <= 64
            && slug.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !valid {
            return Err(("400 Bad Request", format!("invalid board slug {raw:?}")));
        }
        match self.board(&slug) {
            None => Err(("404 Not Found", format!("board '{slug}' does not exist"))),
            Some(b) if b.archived => Err(("404 Not Found", format!("board '{slug}' is archived"))),
            Some(_) => Ok(slug),
        }
    }

    /// `_resolve_board` (`plugin_api.py:64-78`): omitted → the active board; malformed → 400;
    /// unknown or archived → 404.
    fn resolve(&self, board: Option<&String>) -> Result<&FakeKanbanBoard, (&'static str, String)> {
        let slug = self.resolve_slug(board)?;
        Ok(self.board(&slug).unwrap())
    }

    fn resolve_mut(&mut self, board: Option<&String>) -> Result<&mut FakeKanbanBoard, (&'static str, String)> {
        let slug = self.resolve_slug(board)?;
        Ok(self.boards.iter_mut().find(|b| b.slug == slug).unwrap())
    }
}

impl FakeKanbanBoard {
    fn task(&self, id: &str) -> Option<&Value> {
        self.tasks.iter().find(|t| t["id"] == id)
    }

    fn task_mut(&mut self, id: &str) -> Option<&mut Value> {
        self.tasks.iter_mut().find(|t| t["id"] == id)
    }

    fn parents_satisfied(&self, id: &str) -> bool {
        let (parents, _) = self.links_for(id);
        parents
            .iter()
            .all(|pid| self.task(pid).is_some_and(|p| matches!(p["status"].as_str(), Some("done" | "archived"))))
    }

    /// `kanban_db.latest_summary`: the newest run's non-null summary.
    fn latest_summary(&self, id: &str) -> Option<String> {
        self.runs.iter().rev().filter(|r| r["task_id"] == id).find_map(|r| r["summary"].as_str().map(str::to_owned))
    }

    /// `kanban_db.current_run_started_ats`: the open run's start.
    fn current_run_started_at(&self, id: &str) -> Option<i64> {
        self.runs.iter().rev().find(|r| r["task_id"] == id && r["ended_at"].is_null()).and_then(|r| r["started_at"].as_i64())
    }

    /// `_task_dict` (`plugin_api.py:179-192`).
    fn task_dict(&self, t: &Value, latest_summary: Option<String>) -> Value {
        let mut d = t.clone();
        let id = t["id"].as_str().unwrap_or_default();
        d["age"] = json!({"created_age_seconds": null, "started_age_seconds": null, "time_to_complete_seconds": null});
        d["latest_summary"] = json!(latest_summary);
        d["current_run_started_at"] = json!(self.current_run_started_at(id));
        d
    }

    /// `_links_for` (`plugin_api.py:271-275`), each list ordered by id.
    fn links_for(&self, id: &str) -> (Vec<String>, Vec<String>) {
        let mut parents: Vec<String> = self.links.iter().filter(|(_, c)| c == id).map(|(p, _)| p.clone()).collect();
        let mut children: Vec<String> = self.links.iter().filter(|(p, _)| p == id).map(|(_, c)| c.clone()).collect();
        parents.sort();
        children.sort();
        (parents, children)
    }

    /// `get_board` (`plugin_api.py:292-358`).
    fn board_json(&self, tenant: Option<&String>, now: i64) -> Value {
        let mut tasks: Vec<&Value> = self.tasks.iter()
            .filter(|t| t["status"] != "archived" && tenant.is_none_or(|x| t["tenant"] == x.as_str()))
            .collect();
        // `list_tasks`' dispatch order: priority DESC, created_at ASC.
        tasks.sort_by_key(|t| (-t["priority"].as_i64().unwrap_or(0), t["created_at"].as_i64().unwrap_or(0)));
        let mut columns: Vec<(String, Vec<Value>)> = BOARD_COLUMNS.iter().map(|c| (c.to_string(), Vec::new())).collect();
        for t in tasks {
            let id = t["id"].as_str().unwrap_or_default();
            let full = self.latest_summary(id);
            let mut d = self.task_dict(t, full.map(|s| s.chars().take(SUMMARY_PREVIEW_CHARS).collect()));
            let (parents, children) = self.links_for(id);
            d["link_counts"] = json!({"parents": parents.len(), "children": children.len()});
            d["comment_count"] = json!(self.comments.iter().filter(|c| c["task_id"] == id).count());
            d["progress"] = if children.is_empty() {
                Value::Null
            } else {
                let done = children.iter().filter(|c| self.task(c).is_some_and(|t| t["status"] == "done")).count();
                json!({"done": done, "total": children.len()})
            };
            if let Some(w) = self.warnings.get(id) {
                d["diagnostics"] = json!([{"kind": "stale_heartbeat", "severity": w["highest_severity"], "count": w["count"]}]);
                d["warnings"] = w.clone();
            }
            let status = t["status"].as_str().unwrap_or_default();
            let at = columns.iter().position(|(c, _)| c == status).unwrap_or(1);
            columns[at].1.push(d);
        }
        // Done is history: newest-completed first (lookup by key, never hard-coded index).
        if let Some((_, done_cards)) = columns.iter_mut().find(|(c, _)| c == "done") {
            done_cards.sort_by_key(|d| std::cmp::Reverse(d["completed_at"].as_i64().unwrap_or(0)));
        }
        let mut tenants: Vec<String> = self.tasks.iter().filter_map(|t| t["tenant"].as_str().map(str::to_owned)).collect();
        tenants.sort();
        tenants.dedup();
        let mut assignees: Vec<String> = self.tasks.iter().filter_map(|t| t["assignee"].as_str().map(str::to_owned)).collect();
        assignees.sort();
        assignees.dedup();
        json!({
            "columns": columns.into_iter().map(|(name, tasks)| json!({"name": name, "tasks": tasks})).collect::<Vec<_>>(),
            "tenants": tenants, "assignees": assignees, "latest_event_id": self.latest_event_id, "now": now,
        })
    }

    /// `get_task` (`plugin_api.py:381-413`).
    fn task_json(&self, id: &str) -> Option<Value> {
        let t = self.task(id)?;
        let mut d = self.task_dict(t, self.latest_summary(id));
        if let Some(w) = self.warnings.get(id) {
            d["warnings"] = w.clone();
        }
        let (parents, children) = self.links_for(id);
        let link_tasks: Vec<Value> = parents.iter().chain(children.iter())
            .filter_map(|lid| self.task(lid))
            .map(|l| json!({"id": l["id"], "title": l["title"], "status": l["status"]}))
            .collect();
        let child_results: Vec<Value> = children.iter().filter_map(|cid| self.task(cid)).map(|c| {
            let cid = c["id"].as_str().unwrap_or_default();
            json!({"id": c["id"], "title": c["title"], "status": c["status"], "latest_summary": self.latest_summary(cid), "result": c["result"]})
        }).collect();
        Some(json!({
            "task": d,
            "comments": self.comments.iter().filter(|c| c["task_id"] == id).cloned().collect::<Vec<_>>(),
            "events": [{"id": 1, "task_id": id, "kind": "created", "payload": null, "created_at": 1_000, "run_id": null}],
            "attachments": self.attachments.iter().filter(|a| a["task_id"] == id).cloned().collect::<Vec<_>>(),
            "links": {"parents": parents, "children": children},
            "link_tasks": link_tasks,
            "child_results": child_results,
            "runs": self.runs.iter().filter(|r| r["task_id"] == id).cloned().collect::<Vec<_>>(),
        }))
    }
}

fn decode_segment(raw: &str) -> String {
    url::form_urlencoded::parse(raw.as_bytes()).next().map(|(k, _)| k.into_owned()).unwrap_or_default()
}

impl FakeState {
    /// The plugin's read and write routes, while it is installed.
    pub(super) fn rest_kanban(
        &mut self,
        verb: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &Value,
    ) -> Option<(&'static str, &'static str, String)> {
        let route = path.strip_prefix(PREFIX)?;
        let refuse = |(status, detail): (&'static str, String)| json_reply(status, json!({"detail": detail}));
        if !self.kanban.installed {
            return self.kanban.missing_plugin_detail.clone().map(|d| refuse(("404 Not Found", d)));
        }
        if verb != "GET" {
            self.kanban.writes.push((verb.to_owned(), route.to_owned(), body.clone()));
        }
        if verb == "GET" {
            let kanban = &self.kanban;
            return Some(match route {
                "boards" => {
                    // `list_boards`: live boards unless `include_archived`, each with `is_current`,
                    // `counts` and `total` (live cards).
                    let all = query.get("include_archived").is_some_and(|v| v == "true");
                    let boards: Vec<Value> = kanban.boards.iter().filter(|b| all || !b.archived).map(|b| {
                        let mut counts = serde_json::Map::new();
                        if !kanban.empty_counts_boards.iter().any(|s| s == &b.slug) {
                            for t in &b.tasks {
                                let status = t["status"].as_str().unwrap_or_default().to_owned();
                                let n = counts.get(&status).and_then(Value::as_u64).unwrap_or(0) + 1;
                                counts.insert(status, json!(n));
                            }
                        }
                        let total = b.tasks.iter().filter(|t| t["status"] != "archived").count();
                        let mut row = json!({
                            "slug": b.slug, "name": b.name, "description": null, "icon": null, "color": null,
                            "created_at": 100, "archived": b.archived, "project_id": null, "is_current": b.slug == kanban.current,
                            "total": total, "default_workspace_kind": "scratch", "project_name": null,
                        });
                        if !kanban.omit_counts {
                            row["counts"] = Value::Object(counts);
                        }
                        row
                    }).collect();
                    json_reply("200 OK", json!({"boards": boards, "current": kanban.current}))
                }
                "board" => match kanban.resolve(query.get("board")) {
                    Ok(board) if kanban.failing_boards.iter().any(|s| s == &board.slug) => {
                        refuse(("500 Internal Server Error", format!("board '{}' read failed", board.slug)))
                    }
                    Ok(board) => json_reply("200 OK", board.board_json(query.get("tenant"), kanban.now)),
                    Err(e) => refuse(e),
                },
                _ => {
                    let raw = route.strip_prefix("tasks/").filter(|id| !id.is_empty() && !id.contains('/'))?;
                    let id = decode_segment(raw);
                    match kanban.resolve(query.get("board")) {
                        Ok(board) => match board.task_json(&id) {
                            Some(v) => json_reply("200 OK", v),
                            None => refuse(("404 Not Found", format!("task {id} not found"))),
                        },
                        Err(e) => refuse(e),
                    }
                }
            });
        }

        // Write routes.
        if route == "tasks" && verb == "POST" {
            if self.kanban.missing_routes.iter().any(|r| r == "create") {
                return None;
            }
            let title = body.get("title").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if title.is_empty() {
                return Some(refuse(("400 Bad Request", "title is required".into())));
            }
            let dispatcher_running = self.kanban.dispatcher_running;
            let now = self.kanban.now;
            let next_seq = self.kanban.next_task_seq;
            let board = match self.kanban.resolve_mut(query.get("board")) {
                Ok(b) => b,
                Err(e) => return Some(refuse(e)),
            };
            let idem = body.get("idempotency_key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            if let Some(key) = idem {
                if let Some(existing) = board.tasks.iter().find(|t| t["idempotency_key"].as_str() == Some(key) && t["status"] != "archived") {
                    let existing = existing.clone();
                    let mut reply = json!({"task": board.task_dict(&existing, None)});
                    if !dispatcher_running && existing["status"] == "ready" && existing["assignee"].is_string() {
                        reply["warning"] = json!("No dispatcher is running; ready tasks will sit idle.");
                    }
                    return Some(json_reply("200 OK", reply));
                }
            }
            let parents: Vec<String> = body
                .get("parents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                .collect();
            for pid in &parents {
                if board.task(pid).is_none() {
                    return Some(refuse(("400 Bad Request", format!("parent {pid} not found"))));
                }
            }
            let triage = body.get("triage").and_then(Value::as_bool).unwrap_or(false);
            let parents_done = parents
                .iter()
                .all(|pid| board.task(pid).is_some_and(|p| matches!(p["status"].as_str(), Some("done" | "archived"))));
            let status = if triage {
                "triage"
            } else if parents_done {
                "ready"
            } else {
                "todo"
            };
            let id = format!("t_new_{next_seq}");
            let mut row = task(&id, title, status);
            row["created_by"] = json!("dashboard");
            row["created_at"] = json!(now);
            row["priority"] = json!(body.get("priority").and_then(Value::as_i64).unwrap_or(0));
            if let Some(b) = body.get("body").and_then(Value::as_str) {
                row["body"] = json!(b);
            }
            if let Some(a) = body.get("assignee").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                row["assignee"] = json!(a);
            }
            if let Some(t) = body.get("tenant").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                row["tenant"] = json!(t);
            }
            if let Some(k) = idem {
                row["idempotency_key"] = json!(k);
            }
            for pid in parents {
                board.links.push((pid, id.clone()));
            }
            board.tasks.push(row.clone());
            let task_dict = board.task_dict(&row, None);
            let mut reply = json!({"task": task_dict});
            if !dispatcher_running && status == "ready" && row["assignee"].is_string() {
                reply["warning"] = json!("No dispatcher is running; ready tasks will sit idle.");
            }
            self.kanban.next_task_seq += 1;
            return Some(json_reply("200 OK", reply));
        }

        if route == "dispatch" && verb == "POST" {
            if self.kanban.missing_routes.iter().any(|r| r == "dispatch") {
                return None;
            }
            let locked = self.kanban.dispatch_locked;
            let now = self.kanban.now;
            let board = match self.kanban.resolve_mut(query.get("board")) {
                Ok(b) => b,
                Err(e) => return Some(refuse(e)),
            };
            if locked {
                return Some(json_reply("200 OK", json!({"spawned": [], "promoted": 0, "reclaimed": 0, "skipped_locked": true})));
            }
            let mut spawned = Vec::new();
            let mut next_run_id = board.runs.iter().filter_map(|r| r["id"].as_i64()).max().unwrap_or(0) + 1;
            for t in &mut board.tasks {
                if t["status"] == "ready" {
                    if let Some(assignee) = t["assignee"].as_str().map(str::to_owned) {
                        let tid = t["id"].as_str().unwrap_or_default().to_owned();
                        t["status"] = json!("running");
                        t["started_at"] = json!(now);
                        t["current_run_id"] = json!(next_run_id);
                        board.runs.push(run(next_run_id, &tid, &assignee, "running", now, None));
                        next_run_id += 1;
                        spawned.push(json!([tid, assignee, "/tmp/ws"]));
                    }
                }
            }
            return Some(json_reply("200 OK", json!({"spawned": spawned, "promoted": 0, "reclaimed": 0, "skipped_locked": false})));
        }

        let rest = route.strip_prefix("tasks/")?;
        let (raw_id, action) = match rest.split_once('/') {
            Some((id, act)) if !id.is_empty() && !act.contains('/') => (id, Some(act)),
            None if !rest.is_empty() => (rest, None),
            _ => return None,
        };
        let id = decode_segment(raw_id);

        match (verb, action) {
            ("PATCH", None) => {
                if self.kanban.missing_routes.iter().any(|r| r == "patch") {
                    return None;
                }
                let now = self.kanban.now;
                let fail_ready = self.kanban.fail_ready_patch.iter().any(|x| x == &id);
                let board = match self.kanban.resolve_mut(query.get("board")) {
                    Ok(b) => b,
                    Err(e) => return Some(refuse(e)),
                };
                if board.task(&id).is_none() {
                    return Some(refuse(("404 Not Found", format!("task {id} not found"))));
                }
                // Mirror `plugin_api.py:701-703`: only assigns when `assignee` is present and non-null.
                if let Some(assignee_val) = body.get("assignee").filter(|v| !v.is_null()) {
                    let is_running = board.task(&id).is_some_and(|t| t["status"] == "running");
                    if is_running {
                        return Some(refuse((
                            "409 Conflict",
                            format!("cannot reassign {id}: currently running (claimed). Wait for completion or reclaim the stale lock first."),
                        )));
                    }
                    let new_assignee = assignee_val.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                    if let Some(t) = board.task_mut(&id) {
                        t["assignee"] = match new_assignee {
                            Some(a) => json!(a),
                            None => Value::Null,
                        };
                    }
                }
                if let Some(status) = body.get("status").and_then(Value::as_str) {
                    let current = board.task(&id).and_then(|t| t["status"].as_str()).unwrap_or("").to_owned();
                    let parents_ok = board.parents_satisfied(&id);
                    if status == "ready" && fail_ready {
                        return Some(refuse(("409 Conflict", "Cannot resume: open parent dependency".into())));
                    } else if status == "ready" && matches!(current.as_str(), "blocked" | "scheduled" | "review") {
                        let landing = if parents_ok { "ready" } else { "todo" };
                        if let Some(t) = board.task_mut(&id) {
                            t["status"] = json!(landing);
                            t["consecutive_failures"] = json!(0);
                            t["last_failure_error"] = Value::Null;
                        }
                    } else if status == "ready" && matches!(current.as_str(), "todo" | "triage") {
                        if !parents_ok {
                            return Some(refuse((
                                "409 Conflict",
                                "Cannot move to 'ready': blocked by parent(s) not done".into(),
                            )));
                        }
                        if let Some(t) = board.task_mut(&id) {
                            t["status"] = json!("ready");
                        }
                    } else if status == "done" {
                        if current == "done" {
                            return Some(refuse(("409 Conflict", format!("task {id} is already done"))));
                        }
                        let has_body_evidence = ["result", "summary"].iter().any(|k| {
                            body.get(*k).and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
                        });
                        let has_stored_result = board
                            .task(&id)
                            .and_then(|t| t["result"].as_str())
                            .is_some_and(|s| !s.trim().is_empty());
                        // Mirror upstream `_gate_empty_completion` (`kanban_db.py:2757-2770`).
                        if current != "review" && !has_body_evidence && !has_stored_result {
                            return Some(refuse((
                                "400 Bad Request",
                                "cannot complete task without a result or summary".into(),
                            )));
                        }
                        if let Some(t) = board.task_mut(&id) {
                            t["status"] = json!("done");
                            t["completed_at"] = json!(now);
                        }
                    } else {
                        return Some(refuse((
                            "409 Conflict",
                            format!("status transition to '{status}' not valid from current state"),
                        )));
                    }
                }
                let updated = board.task(&id).cloned().unwrap();
                Some(json_reply("200 OK", json!({"task": board.task_dict(&updated, None)})))
            }
            ("DELETE", None) => {
                if self.kanban.missing_routes.iter().any(|r| r == "delete") {
                    return None;
                }
                let board = match self.kanban.resolve_mut(query.get("board")) {
                    Ok(b) => b,
                    Err(e) => return Some(refuse(e)),
                };
                let before = board.tasks.len();
                board.tasks.retain(|t| t["id"] != id);
                if board.tasks.len() == before {
                    return Some(refuse(("404 Not Found", format!("task {id} not found"))));
                }
                board.comments.retain(|c| c["task_id"] != id);
                board.runs.retain(|r| r["task_id"] != id);
                board.attachments.retain(|a| a["task_id"] != id);
                board.links.retain(|(p, c)| p != &id && c != &id);
                Some(json_reply("200 OK", json!({"deleted": true, "task_id": id})))
            }
            ("POST", Some("comments")) => {
                if self.kanban.missing_routes.iter().any(|r| r == "comments") {
                    return None;
                }
                let text = body.get("body").and_then(Value::as_str).unwrap_or("");
                if text.trim().is_empty() {
                    return Some(refuse(("400 Bad Request", "body is required".into())));
                }
                let author = body
                    .get("author")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("dashboard")
                    .to_owned();
                let now = self.kanban.now;
                let cid = self.kanban.next_comment_id;
                let next_status = self.kanban.status_after_comment.remove(&id);
                let board = match self.kanban.resolve_mut(query.get("board")) {
                    Ok(b) => b,
                    Err(e) => return Some(refuse(e)),
                };
                if board.task(&id).is_none() {
                    return Some(refuse(("404 Not Found", format!("task {id} not found"))));
                }
                board.comments.push(json!({"id": cid, "task_id": id, "author": author, "body": text, "created_at": now}));
                if let Some(next_status) = next_status {
                    if let Some(t) = board.task_mut(&id) {
                        t["status"] = json!(next_status);
                    }
                }
                self.kanban.next_comment_id += 1;
                Some(json_reply("200 OK", json!({"ok": true})))
            }
            ("POST", Some("reclaim")) => {
                if self.kanban.missing_routes.iter().any(|r| r == "reclaim") {
                    return None;
                }
                let now = self.kanban.now;
                let board = match self.kanban.resolve_mut(query.get("board")) {
                    Ok(b) => b,
                    Err(e) => return Some(refuse(e)),
                };
                let is_running = board.task(&id).is_some_and(|t| t["status"] == "running");
                if !is_running {
                    return Some(refuse((
                        "409 Conflict",
                        format!("cannot reclaim {id}: not in a claimable state (not running, or unknown id)"),
                    )));
                }
                for r in &mut board.runs {
                    if r["task_id"] == id && r["ended_at"].is_null() {
                        r["ended_at"] = json!(now);
                        r["status"] = json!("reclaimed");
                        r["outcome"] = json!("reclaimed");
                    }
                }
                if let Some(t) = board.task_mut(&id) {
                    t["status"] = json!("ready");
                    t["current_run_id"] = Value::Null;
                }
                Some(json_reply("200 OK", json!({"ok": true, "task_id": id})))
            }
            ("POST", Some("specify")) => {
                if self.kanban.missing_routes.iter().any(|r| r == "specify") {
                    return None;
                }
                let refusal = self.kanban.specify_refusal.clone();
                let board = match self.kanban.resolve_mut(query.get("board")) {
                    Ok(b) => b,
                    Err(e) => return Some(refuse(e)),
                };
                if let Some(reason) = refusal {
                    return Some(json_reply("200 OK", json!({"ok": false, "task_id": id, "reason": reason, "new_title": null})));
                }
                let Some(t) = board.task_mut(&id) else {
                    return Some(json_reply("200 OK", json!({"ok": false, "task_id": id, "reason": "task not found", "new_title": null})));
                };
                if t["status"] != "triage" {
                    return Some(json_reply("200 OK", json!({"ok": false, "task_id": id, "reason": "task is not in triage", "new_title": null})));
                }
                let new_title = format!("Specified: {}", t["title"].as_str().unwrap_or_default());
                t["title"] = json!(new_title);
                t["status"] = json!("ready");
                Some(json_reply("200 OK", json!({"ok": true, "task_id": id, "reason": null, "new_title": new_title})))
            }
            ("POST", Some("decompose")) => {
                if self.kanban.missing_routes.iter().any(|r| r == "decompose") {
                    return None;
                }
                let refusal = self.kanban.decompose_refusal.clone();
                let fanout = self.kanban.decompose_fanout;
                let now = self.kanban.now;
                let board = match self.kanban.resolve_mut(query.get("board")) {
                    Ok(b) => b,
                    Err(e) => return Some(refuse(e)),
                };
                if let Some(reason) = refusal {
                    return Some(json_reply("200 OK", json!({
                        "ok": false, "task_id": id, "reason": reason, "fanout": false, "child_ids": [], "new_title": null,
                    })));
                }
                let Some(old_title) = board.task(&id).filter(|t| t["status"] == "triage").map(|t| t["title"].as_str().unwrap_or_default().to_owned()) else {
                    return Some(json_reply("200 OK", json!({
                        "ok": false, "task_id": id, "reason": "task is not in triage", "fanout": false, "child_ids": [], "new_title": null,
                    })));
                };
                if fanout {
                    let c1 = format!("{id}_c1");
                    let c2 = format!("{id}_c2");
                    let mut t1 = task(&c1, "Subtask 1", "ready");
                    let mut t2 = task(&c2, "Subtask 2", "ready");
                    t1["created_at"] = json!(now);
                    t2["created_at"] = json!(now);
                    board.tasks.push(t1);
                    board.tasks.push(t2);
                    board.links.push((id.clone(), c1.clone()));
                    board.links.push((id.clone(), c2.clone()));
                    if let Some(t) = board.task_mut(&id) {
                        t["status"] = json!("todo");
                    }
                    Some(json_reply("200 OK", json!({
                        "ok": true, "task_id": id, "reason": null, "fanout": true, "child_ids": [c1, c2], "new_title": null,
                    })))
                } else {
                    let new_title = format!("Refined: {old_title}");
                    if let Some(t) = board.task_mut(&id) {
                        t["title"] = json!(new_title);
                        t["status"] = json!("ready");
                    }
                    Some(json_reply("200 OK", json!({
                        "ok": true, "task_id": id, "reason": null, "fanout": false, "child_ids": [], "new_title": new_title,
                    })))
                }
            }
            _ => None,
        }
    }
}
