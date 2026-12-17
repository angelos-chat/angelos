//! Kanban K1 (read the board) against the fake `kanban` dashboard plugin (`support/fake/kanban.rs`).

mod support;

use hermes_core::kanban::{
    needs_you_from_board, KanbanBoard, KanbanCard, KanbanCreateTask, KanbanNeedKind,
    KanbanProgress, KanbanReplyOutcome, KanbanStatusCounts,
};
use hermes_core::HermesError;
use serde_json::json;
use support::fake::{FakeKanban, FakeKanbanBoard};
use support::{client_with, connected, gateway, FakeGateway, FakeOptions};

async fn with_plugin() -> (FakeGateway, std::sync::Arc<hermes_core::HermesClient>) {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| s.kanban = FakeKanban::sample());
    (fake, client)
}

/// Request lines of the plugin's routes the fake saw.
fn kanban_requests(fake: &FakeGateway) -> Vec<String> {
    fake.with(|s| s.http.iter().map(|(line, _)| line.clone()).filter(|l| l.contains("/api/plugins/kanban/")).collect())
}

fn card<'a>(board: &'a KanbanBoard, id: &str) -> &'a KanbanCard {
    board.columns.iter().flat_map(|c| &c.cards).find(|c| c.id == id).unwrap_or_else(|| panic!("no card {id}"))
}

fn ids(board: &KanbanBoard, column: &str) -> Vec<String> {
    let column = board.columns.iter().find(|c| c.key == column).unwrap_or_else(|| panic!("no column {column}"));
    column.cards.iter().map(|c| c.id.clone()).collect()
}

#[tokio::test]
async fn the_board_comes_in_its_eight_columns_in_board_order() {
    let (fake, client) = with_plugin().await;
    let board = client.kanban_board("g1".into(), None, None).await.unwrap().expect("the plugin is installed");

    let keys: Vec<&str> = board.columns.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["triage", "todo", "scheduled", "ready", "running", "blocked", "review", "done"]);
    assert_eq!(ids(&board, "triage"), ["t_triage"]);
    // The plugin's dispatch order (priority, then age) is kept; an unknown status sits in Todo.
    assert_eq!(ids(&board, "todo"), ["t_todo", "t_low", "t_odd"]);
    assert_eq!(card(&board, "t_odd").status, "someday");
    assert_eq!(ids(&board, "scheduled"), ["t_later"]);
    assert_eq!(ids(&board, "ready"), ["t_ready"]);
    assert_eq!(ids(&board, "running"), ["t_build", "t_review", "t_tests"]);
    assert_eq!(ids(&board, "blocked"), ["t_key"]);
    assert_eq!(card(&board, "t_key").block_kind.as_deref(), Some("needs_input"));
    assert_eq!(ids(&board, "review"), ["t_rev"]);
    // Done is newest-completed first.
    assert_eq!(ids(&board, "done"), ["t_research", "t_plan"]);
    assert!(board.columns.iter().all(|c| c.cards.iter().all(|card| card.id != "t_gone")), "archived tasks stay off the board");

    assert_eq!(board.board, None, "no board asked for: the gateway's current one");
    assert_eq!(board.tenants, ["acme"]);
    assert_eq!(board.assignees, ["coder", "ops", "planner", "researcher", "reviewer", "writer"]);
    assert_eq!(board.latest_event_id, 77);
    assert_eq!(board.now, Some(2_000));
    assert_eq!(kanban_requests(&fake), ["GET /api/plugins/kanban/board HTTP/1.1"]);
}

#[tokio::test]
async fn a_card_carries_what_the_board_shows() {
    let (_fake, client) = with_plugin().await;
    let board = client.kanban_board("g1".into(), None, None).await.unwrap().unwrap();

    let build = card(&board, "t_build");
    assert_eq!(build.title, "Build the feature");
    assert_eq!(build.status, "running");
    assert_eq!(build.assignee.as_deref(), Some("coder"));
    assert_eq!(build.tenant.as_deref(), Some("acme"));
    assert_eq!(build.priority, 3);
    assert_eq!(build.created_at, Some(1_000));
    assert_eq!(build.started_at, Some(1_300));
    // The run clock ticks from the current run, not the task's first start.
    assert_eq!(build.current_run_started_at, Some(1_500));
    assert_eq!(build.completed_at, None);
    assert_eq!((build.parent_count, build.child_count, build.comment_count), (1, 2, 1));
    assert_eq!(build.progress, Some(KanbanProgress { done: 1, total: 2 }));
    // A card's summary is the plugin's 200-character preview.
    let preview = build.latest_summary.as_deref().unwrap();
    assert!(preview.starts_with("Handoff: xxx"));
    assert_eq!(preview.chars().count(), 200);
    assert_eq!((build.warning_count, build.warning_severity.as_deref()), (0, None));

    let blocked = card(&board, "t_key");
    assert_eq!((blocked.warning_count, blocked.warning_severity.as_deref()), (2, Some("warning")));
    assert_eq!(blocked.progress, None, "no children, no progress");
    assert_eq!(card(&board, "t_plan").completed_at, Some(900));
    assert_eq!(card(&board, "t_triage").assignee, None);
}

#[tokio::test]
async fn another_board_and_a_tenant_are_asked_for_in_the_query() {
    let (fake, client) = with_plugin().await;
    let research = client.kanban_board("g1".into(), Some("research".into()), None).await.unwrap().unwrap();
    assert_eq!(research.board.as_deref(), Some("research"));
    assert_eq!(ids(&research, "ready"), ["r_read"]);
    assert_eq!(research.latest_event_id, 5);

    let acme = client.kanban_board("g1".into(), Some("  ".into()), Some("acme & co".into())).await.unwrap().unwrap();
    assert_eq!(acme.board, None, "a blank board is the current one");
    assert!(acme.columns.iter().all(|c| c.cards.is_empty()), "no task has that tenant");
    let acme = client.kanban_board("g1".into(), None, Some("acme".into())).await.unwrap().unwrap();
    let shown: Vec<&str> = acme.columns.iter().flat_map(|c| &c.cards).map(|c| c.id.as_str()).collect();
    assert_eq!(shown, ["t_ready", "t_build"]);
    assert_eq!(
        kanban_requests(&fake),
        [
            "GET /api/plugins/kanban/board?board=research HTTP/1.1",
            "GET /api/plugins/kanban/board?tenant=acme+%26+co HTTP/1.1",
            "GET /api/plugins/kanban/board?tenant=acme HTTP/1.1",
        ]
    );

    // A board the gateway does not have is the plugin's own 404, not a missing plugin.
    match client.kanban_board("g1".into(), Some("nope".into()), None).await {
        Err(HermesError::Rpc { code: 404, message }) => assert!(message.contains("does not exist"), "{message}"),
        other => panic!("expected the board's 404, got {other:?}"),
    }
    match client.kanban_board("g1".into(), Some("old".into()), None).await {
        Err(HermesError::Rpc { code: 404, message }) => assert!(message.contains("archived"), "{message}"),
        other => panic!("expected the archived board's 404, got {other:?}"),
    }
}

#[tokio::test]
async fn a_task_detail_has_its_body_comments_links_runs_and_attachments() {
    let (fake, client) = with_plugin().await;
    let detail = client.kanban_task("g1".into(), "t_build".into(), None).await.unwrap();
    assert_eq!(kanban_requests(&fake), ["GET /api/plugins/kanban/tasks/t_build HTTP/1.1"]);

    let task = &detail.task;
    assert_eq!(task.id, "t_build");
    assert_eq!(task.title, "Build the feature");
    assert_eq!(task.body.as_deref(), Some("## Goal\n\nBuild **it**."));
    assert_eq!(task.status, "running");
    assert_eq!(task.assignee.as_deref(), Some("coder"));
    assert_eq!(task.tenant.as_deref(), Some("acme"));
    assert_eq!(task.created_by.as_deref(), Some("user"));
    assert_eq!(task.current_run_started_at, Some(1_500));
    // The drawer gets the whole summary, not the card's preview.
    assert_eq!(task.latest_summary.as_deref().map(|s| s.chars().count()), Some(259));

    assert_eq!(detail.comments.len(), 1);
    assert_eq!(detail.comments[0].author, "ana");
    assert_eq!(detail.comments[0].body, "Please hurry.");
    assert_eq!(detail.comments[0].created_at, 1_310);

    let parents: Vec<(&str, Option<&str>, Option<&str>)> =
        detail.parents.iter().map(|l| (l.id.as_str(), l.title.as_deref(), l.status.as_deref())).collect();
    assert_eq!(parents, [("t_plan", Some("Plan the work"), Some("done"))]);
    let children: Vec<(&str, Option<&str>)> = detail.children.iter().map(|l| (l.id.as_str(), l.status.as_deref())).collect();
    assert_eq!(children, [("t_research", Some("done")), ("t_todo", Some("todo"))]);
    assert_eq!(detail.child_results.len(), 2);
    assert_eq!(detail.child_results[1].title, "Write the docs");

    // Run History: oldest first, with how each ended and how long it took.
    assert_eq!(detail.runs.len(), 2);
    let crashed = &detail.runs[0];
    assert_eq!((crashed.id, crashed.profile.as_deref(), crashed.status.as_str()), (1, Some("coder"), "crashed"));
    assert_eq!(crashed.outcome.as_deref(), Some("crashed"));
    assert_eq!((crashed.started_at, crashed.ended_at, crashed.elapsed_seconds), (1_300, Some(1_360), Some(60)));
    assert_eq!(crashed.error.as_deref(), Some("worker exited 1"));
    assert!(crashed.summary.as_deref().unwrap().starts_with("Handoff: "));
    let open = &detail.runs[1];
    assert_eq!((open.status.as_str(), open.ended_at, open.elapsed_seconds), ("running", None, None));

    assert_eq!(detail.attachments.len(), 1);
    let file = &detail.attachments[0];
    assert_eq!((file.id, file.filename.as_str(), file.size), (9, "spec.pdf", 2048));
    assert_eq!(file.content_type.as_deref(), Some("application/pdf"));
    assert_eq!(file.uploaded_by.as_deref(), Some("ana"));

    // A link to a task the board no longer has falls back to its id.
    fake.with(|s| s.kanban.boards[0].links.push(("t_build".into(), "t_vanished".into())));
    let detail = client.kanban_task("g1".into(), "t_build".into(), Some("default".into())).await.unwrap();
    let vanished = detail.children.iter().find(|l| l.id == "t_vanished").expect("the link is kept");
    assert_eq!((vanished.title.as_deref(), vanished.status.as_deref()), (None, None));

    let key = client.kanban_task("g1".into(), "t_key".into(), None).await.unwrap();
    assert_eq!(key.task.block_kind.as_deref(), Some("needs_input"));
    assert_eq!((key.task.warning_count, key.task.warning_severity.as_deref()), (2, Some("warning")));
    assert!(key.runs.is_empty() && key.attachments.is_empty() && key.parents.is_empty());

    // A task the board does not have is the plugin's 404.
    match client.kanban_task("g1".into(), "t_missing".into(), None).await {
        Err(HermesError::Rpc { code: 404, message }) => assert!(message.contains("not found"), "{message}"),
        other => panic!("expected the task's 404, got {other:?}"),
    }
}

#[tokio::test]
async fn the_boards_list_names_the_current_board_and_leaves_archived_ones_out() {
    let (fake, client) = with_plugin().await;
    let boards = client.kanban_boards("g1".into()).await.unwrap().expect("the plugin is installed");
    let rows: Vec<(&str, &str, bool, bool, u32, Option<KanbanStatusCounts>)> = boards
        .iter()
        .map(|b| (b.slug.as_str(), b.name.as_str(), b.current, b.archived, b.total, b.counts))
        .collect();
    assert_eq!(
        rows,
        [
            ("default", "Default", true, false, 13, Some(KanbanStatusCounts { blocked: 1, review: 1 })),
            ("research", "Research lab", false, false, 1, Some(KanbanStatusCounts { blocked: 0, review: 0 })),
        ]
    );
    assert_eq!(kanban_requests(&fake), ["GET /api/plugins/kanban/boards HTTP/1.1"]);

    fake.with(|s| s.kanban.current = "research".into());
    let boards = client.kanban_boards("g1".into()).await.unwrap().unwrap();
    assert_eq!(boards.iter().filter(|b| b.current).map(|b| b.slug.as_str()).collect::<Vec<_>>(), ["research"]);
}

#[tokio::test]
async fn without_the_plugin_the_board_reads_none_and_a_task_is_unavailable() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    assert!(!fake.with(|s| s.kanban.installed), "the fake has no plugin by default");

    assert_eq!(client.kanban_boards("g1".into()).await.unwrap(), None);
    assert_eq!(client.kanban_board("g1".into(), None, None).await.unwrap(), None);
    assert_eq!(client.kanban_board("g1".into(), Some("research".into()), Some("acme".into())).await.unwrap(), None);
    match client.kanban_task("g1".into(), "t_build".into(), None).await {
        Err(HermesError::Unavailable { message }) => assert!(message.contains("Kanban"), "{message}"),
        other => panic!("expected Unavailable, got {other:?}"),
    }
    assert_eq!(kanban_requests(&fake).len(), 4, "each read asked the gateway");
}

#[tokio::test]
async fn kanban_needs_a_rest_credential() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    fake.with(|s| s.kanban = FakeKanban::sample());
    let mut ticket = gateway("t1", &fake.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (client, _) = client_with(&[ticket]);
    client.connect("t1".into()).await.unwrap();

    for result in [
        client.kanban_boards("t1".into()).await.map(|_| ()),
        client.kanban_board("t1".into(), None, None).await.map(|_| ()),
        client.kanban_task("t1".into(), "t_build".into(), None).await.map(|_| ()),
    ] {
        match result {
            Err(HermesError::Unavailable { message }) => assert!(message.contains("REST"), "{message}"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
    assert!(kanban_requests(&fake).is_empty(), "nothing was sent");
    assert!(matches!(client.kanban_boards("nope".into()).await, Err(HermesError::NotConnected)));
}

#[tokio::test]
async fn a_task_id_is_one_encoded_path_segment() {
    let (fake, client) = with_plugin().await;
    let odd = "t 1/../x?y#z%";
    fake.with(|s| s.kanban.boards[0].tasks.push(support::fake::kanban_task(odd, "Odd id", "todo")));
    let detail = client.kanban_task("g1".into(), odd.into(), Some("default".into())).await.unwrap();
    assert_eq!(detail.task.id, odd);
    assert_eq!(kanban_requests(&fake), ["GET /api/plugins/kanban/tasks/t%201%2F..%2Fx%3Fy%23z%25?board=default HTTP/1.1"]);

    for bad in ["", "   ", ".", ".."] {
        assert!(
            matches!(client.kanban_task("g1".into(), bad.into(), None).await, Err(HermesError::InvalidConfig { .. })),
            "{bad:?} is refused"
        );
        assert!(
            matches!(client.kanban_add_comment("g1".into(), bad.into(), Some("default".into()), "hi".into()).await, Err(HermesError::InvalidConfig { .. })),
            "{bad:?} write is refused"
        );
    }
    assert_eq!(kanban_requests(&fake).len(), 1, "a refused id is never sent");
    client.kanban_add_comment("g1".into(), odd.into(), Some("default".into()), "encoded ok".into()).await.unwrap();
    client.kanban_delete_task("g1".into(), odd.into(), Some("default".into())).await.unwrap();
    assert_eq!(
        kanban_requests(&fake)[1..],
        [
            "POST /api/plugins/kanban/tasks/t%201%2F..%2Fx%3Fy%23z%25/comments?board=default HTTP/1.1",
            "DELETE /api/plugins/kanban/tasks/t%201%2F..%2Fx%3Fy%23z%25?board=default HTTP/1.1",
        ]
    );
}

fn new_task(title: &str) -> KanbanCreateTask {
    KanbanCreateTask {
        title: title.into(),
        body: None,
        assignee: None,
        tenant: None,
        priority: 0,
        parent: None,
        triage: false,
        idempotency_key: None,
    }
}

#[tokio::test]
async fn create_task_supports_fields_idempotency_parents_triage_and_warning() {
    let (fake, client) = with_plugin().await;
    fake.with(|s| s.kanban.dispatcher_running = false);

    // Blank title is refused before any HTTP request.
    assert!(matches!(
        client.kanban_create_task("g1".into(), Some("default".into()), new_task("   ")).await,
        Err(HermesError::InvalidConfig { .. })
    ));
    assert!(kanban_requests(&fake).is_empty());

    // Ready + assigned with no dispatcher surfaces `warning`; retrying with the same key reuses the task.
    let mut ready = new_task("Ship K2");
    ready.body = Some("Implement writes".into());
    ready.assignee = Some("coder".into());
    ready.tenant = Some("acme".into());
    ready.priority = 4;
    ready.idempotency_key = Some("idem-1".into());
    let created = client.kanban_create_task("g1".into(), Some("default".into()), ready.clone()).await.unwrap();
    assert!(!created.task_id.is_empty());
    assert_eq!(created.status.as_deref(), Some("ready"));
    assert!(created.warning.as_deref().is_some_and(|w| w.contains("dispatcher")), "{created:?}");

    let retried = client.kanban_create_task("g1".into(), Some("default".into()), ready).await.unwrap();
    assert_eq!(retried.task_id, created.task_id, "reusing idempotency_key avoids duplicates");

    // Child of an unfinished parent starts in `todo` with no dispatcher warning.
    let mut child = new_task("Follow-up");
    child.parent = Some("t_build".into());
    child.assignee = Some("coder".into());
    let created_child = client.kanban_create_task("g1".into(), Some("default".into()), child).await.unwrap();
    assert_eq!(created_child.status.as_deref(), Some("todo"));
    assert_eq!(created_child.warning, None);
    let detail = client.kanban_task("g1".into(), created_child.task_id.clone(), Some("default".into())).await.unwrap();
    assert_eq!(detail.parents.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["t_build"]);

    // Start in triage lands on the explicit target board (`research`).
    let mut tri = new_task("Explore idea");
    tri.triage = true;
    let created_tri = client.kanban_create_task("g1".into(), Some("research".into()), tri).await.unwrap();
    assert_eq!(created_tri.status.as_deref(), Some("triage"));
    let research = client.kanban_board("g1".into(), Some("research".into()), None).await.unwrap().unwrap();
    assert!(ids(&research, "triage").contains(&created_tri.task_id));
}

#[tokio::test]
async fn comments_reject_blank_omit_author_and_persist() {
    let (fake, client) = with_plugin().await;

    assert!(matches!(
        client.kanban_add_comment("g1".into(), "t_build".into(), Some("default".into()), " \n\t ".into()).await,
        Err(HermesError::InvalidConfig { .. })
    ));
    assert!(kanban_requests(&fake).is_empty());

    client.kanban_add_comment("g1".into(), "t_build".into(), Some("default".into()), "Ship it!".into()).await.unwrap();
    let detail = client.kanban_task("g1".into(), "t_build".into(), Some("default".into())).await.unwrap();
    let last = detail.comments.last().expect("comment added");
    assert_eq!(last.body, "Ship it!");
    assert_eq!(last.author, "dashboard", "author omitted so server applies its default");

    // Verify wire payload omitted `author` and had no `profile`.
    let writes = fake.with(|s| s.kanban.writes.clone());
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "POST");
    assert_eq!(writes[0].1, "tasks/t_build/comments");
    assert!(writes[0].2.get("author").is_none(), "author must be omitted: {:?}", writes[0].2);
    assert!(writes[0].2.get("profile").is_none());

    assert!(matches!(
        client.kanban_add_comment("g1".into(), "t_missing".into(), Some("default".into()), "Hi".into()).await,
        Err(HermesError::Rpc { code: 404, .. })
    ));
}

#[tokio::test]
async fn unblock_handles_blocked_scheduled_parent_regating_and_conflicts() {
    let (fake, client) = with_plugin().await;
    fake.with(|s| {
        s.kanban.boards[0].tasks.push(support::fake::kanban_task("t_sched", "Scheduled task", "scheduled"));
        s.kanban.boards[0].tasks.push(support::fake::kanban_task("t_gated", "Gated blocked", "blocked"));
        s.kanban.boards[0].links.push(("t_build".into(), "t_gated".into()));
    });

    client.kanban_unblock_task("g1".into(), "t_key".into(), Some("default".into())).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_key".into(), Some("default".into())).await.unwrap().task.status, "ready");

    client.kanban_unblock_task("g1".into(), "t_sched".into(), Some("default".into())).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_sched".into(), Some("default".into())).await.unwrap().task.status, "ready");

    // Unfinished parent -> server re-gates into `todo`.
    client.kanban_unblock_task("g1".into(), "t_gated".into(), Some("default".into())).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_gated".into(), Some("default".into())).await.unwrap().task.status, "todo");

    // Done task refuses transition with 409.
    match client.kanban_unblock_task("g1".into(), "t_plan".into(), Some("default".into())).await {
        Err(HermesError::Rpc { code: 409, message }) => assert!(message.contains("not valid"), "{message}"),
        other => panic!("expected 409 conflict, got {other:?}"),
    }
}

#[tokio::test]
async fn reassign_uses_patch_assignee_reclaims_only_when_confirmed_and_never_sends_profile() {
    let (fake, client) = with_plugin().await;

    // Idle task: reassign and unassign via PATCH {assignee}, never `profile`.
    client.kanban_reassign_task("g1".into(), "t_todo".into(), Some("default".into()), Some("ops".into()), false).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_todo".into(), Some("default".into())).await.unwrap().task.assignee.as_deref(), Some("ops"));

    client.kanban_reassign_task("g1".into(), "t_todo".into(), Some("default".into()), None, false).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_todo".into(), Some("default".into())).await.unwrap().task.assignee, None);

    // Running task without `reclaim_first` fails with 409 and keeps the running worker intact.
    match client.kanban_reassign_task("g1".into(), "t_build".into(), Some("default".into()), Some("reviewer".into()), false).await {
        Err(HermesError::Rpc { code: 409, message }) => assert!(message.contains("currently running"), "{message}"),
        other => panic!("expected 409 running refusal, got {other:?}"),
    }
    assert_eq!(client.kanban_task("g1".into(), "t_build".into(), Some("default".into())).await.unwrap().task.status, "running");

    // Confirmed "Stop worker and reassign" sends POST /reclaim then PATCH {assignee}.
    client.kanban_reassign_task("g1".into(), "t_build".into(), Some("default".into()), Some("reviewer".into()), true).await.unwrap();
    let updated = client.kanban_task("g1".into(), "t_build".into(), Some("default".into())).await.unwrap();
    assert_eq!(updated.task.status, "ready");
    assert_eq!(updated.task.assignee.as_deref(), Some("reviewer"));

    // If a task stopped right before a confirmed reclaim+reassign, reclaim's 409 is tolerated and PATCH still runs.
    client.kanban_reassign_task("g1".into(), "t_build".into(), Some("default".into()), Some("ops".into()), true).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_build".into(), Some("default".into())).await.unwrap().task.assignee.as_deref(), Some("ops"));

    // Assert the exact routes and that NO write body ever includes a `"profile"` key (SSH 403 guard).
    let writes = fake.with(|s| s.kanban.writes.clone());
    assert!(writes.iter().all(|(_, route, _)| !route.ends_with("/reassign")), "must never hit /reassign: {writes:?}");
    for (verb, route, body) in &writes {
        assert!(body.get("profile").is_none(), "{verb} {route} must never send a `profile` field: {body}");
    }
    assert_eq!(writes[1].2, json!({"assignee": ""}), "unassign sends empty string so server runs assign_task(None)");
}

#[tokio::test]
async fn reclaim_specify_decompose_dispatch_and_delete_work_end_to_end() {
    let (fake, client) = with_plugin().await;

    // Stop worker (reclaim) on running task succeeds; on non-running task returns 409.
    client.kanban_reclaim_task("g1".into(), "t_review".into(), Some("default".into())).await.unwrap();
    let reclaimed = client.kanban_task("g1".into(), "t_review".into(), Some("default".into())).await.unwrap();
    assert_eq!(reclaimed.task.status, "ready");
    assert_eq!(reclaimed.runs[0].outcome.as_deref(), Some("reclaimed"));
    assert!(matches!(
        client.kanban_reclaim_task("g1".into(), "t_review".into(), Some("default".into())).await,
        Err(HermesError::Rpc { code: 409, .. })
    ));

    // Specify refusal returns Ok(outcome) with ok=false and reason; success rewrites title & status.
    fake.with(|s| s.kanban.specify_refusal = Some("auxiliary model not configured".into()));
    let refused = client.kanban_specify_task("g1".into(), "t_triage".into(), Some("default".into())).await.unwrap();
    assert!(!refused.ok);
    assert_eq!(refused.reason.as_deref(), Some("auxiliary model not configured"));

    fake.with(|s| s.kanban.specify_refusal = None);
    let specified = client.kanban_specify_task("g1".into(), "t_triage".into(), Some("default".into())).await.unwrap();
    assert!(specified.ok);
    assert_eq!(specified.new_title.as_deref(), Some("Specified: Sort the inbox"));

    // Decompose: fanout with child_ids, refine in place, and ok=false refusal.
    fake.with(|s| {
        s.kanban.boards[0].tasks.push(support::fake::kanban_task("t_fan", "Big epic", "triage"));
        s.kanban.boards[0].tasks.push(support::fake::kanban_task("t_ref", "Small item", "triage"));
        s.kanban.decompose_fanout = true;
    });
    let fanout = client.kanban_decompose_task("g1".into(), "t_fan".into(), Some("default".into())).await.unwrap();
    assert!(fanout.ok && fanout.fanout);
    assert_eq!(fanout.child_ids, ["t_fan_c1", "t_fan_c2"]);

    fake.with(|s| s.kanban.decompose_fanout = false);
    let refined = client.kanban_decompose_task("g1".into(), "t_ref".into(), Some("default".into())).await.unwrap();
    assert!(refined.ok && !refined.fanout);
    assert!(refined.child_ids.is_empty());
    assert_eq!(refined.new_title.as_deref(), Some("Refined: Small item"));

    fake.with(|s| s.kanban.decompose_refusal = Some("decomposer unavailable".into()));
    let dec_refused = client.kanban_decompose_task("g1".into(), "t_ref".into(), Some("default".into())).await.unwrap();
    assert!(!dec_refused.ok);
    assert_eq!(dec_refused.reason.as_deref(), Some("decomposer unavailable"));

    // Dispatch (Nudge): spawns ready+assigned tasks, then 0, then locked.
    let first = client.kanban_dispatch("g1".into(), Some("default".into())).await.unwrap();
    assert!(first.spawned >= 1 && !first.skipped_locked);
    let second = client.kanban_dispatch("g1".into(), Some("default".into())).await.unwrap();
    assert_eq!(second.spawned, 0);
    fake.with(|s| s.kanban.dispatch_locked = true);
    let locked = client.kanban_dispatch("g1".into(), Some("default".into())).await.unwrap();
    assert!(locked.skipped_locked && locked.spawned == 0);

    // Delete removes the task and subsequent reads/deletes return 404.
    client.kanban_delete_task("g1".into(), "t_low".into(), Some("default".into())).await.unwrap();
    assert!(matches!(
        client.kanban_task("g1".into(), "t_low".into(), Some("default".into())).await,
        Err(HermesError::Rpc { code: 404, .. })
    ));
    assert!(matches!(
        client.kanban_delete_task("g1".into(), "t_low".into(), Some("default".into())).await,
        Err(HermesError::Rpc { code: 404, .. })
    ));

    // Confirm no write across the entire workflow ever sent a `profile` key.
    for (verb, route, body) in fake.with(|s| s.kanban.writes.clone()) {
        assert!(body.get("profile").is_none(), "{verb} {route} leaked `profile`: {body}");
    }
}

#[tokio::test]
async fn missing_plugin_or_write_route_maps_to_unavailable_and_norest_sends_nothing() {
    // 1. Plugin disabled returning `"Plugin not found"`: discovery returns None, writes return Unavailable.
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| s.kanban.missing_plugin_detail = Some("Plugin not found".into()));
    assert_eq!(client.kanban_boards("g1".into()).await.unwrap(), None);
    assert_eq!(client.kanban_needs_you("g1".into(), vec![]).await.unwrap(), None);
    assert_eq!(client.kanban_board("g1".into(), None, None).await.unwrap(), None);
    fn assert_unavailable<T: std::fmt::Debug>(res: Result<T, HermesError>) {
        assert!(matches!(res, Err(HermesError::Unavailable { .. })), "expected Unavailable, got {res:?}");
    }
    assert_unavailable(client.kanban_create_task("g1".into(), Some("default".into()), new_task("X")).await);
    assert_unavailable(client.kanban_add_comment("g1".into(), "t_1".into(), Some("default".into()), "hi".into()).await);
    assert_unavailable(client.kanban_unblock_task("g1".into(), "t_1".into(), Some("default".into())).await);
    assert_unavailable(client.kanban_reassign_task("g1".into(), "t_1".into(), Some("default".into()), Some("ops".into()), false).await);
    assert_unavailable(client.kanban_reclaim_task("g1".into(), "t_1".into(), Some("default".into())).await);
    assert_unavailable(client.kanban_specify_task("g1".into(), "t_1".into(), Some("default".into())).await);
    assert_unavailable(client.kanban_decompose_task("g1".into(), "t_1".into(), Some("default".into())).await);
    assert_unavailable(client.kanban_dispatch("g1".into(), Some("default".into())).await);
    assert_unavailable(client.kanban_delete_task("g1".into(), "t_1".into(), Some("default".into())).await);

    // 2. Installed plugin lacking a newer write route: board still reads, missing action is Unavailable.
    fake.with(|s| {
        s.kanban = FakeKanban::sample();
        s.kanban.missing_routes.push("decompose".into());
    });
    assert!(client.kanban_board("g1".into(), Some("default".into()), None).await.unwrap().is_some());
    assert_unavailable(client.kanban_decompose_task("g1".into(), "t_triage".into(), Some("default".into())).await);

    // 3. Ticket-only gateway (no REST): every write fails with Unavailable and sends zero requests.
    let fake_t = FakeGateway::start(FakeOptions::default()).await;
    fake_t.with(|s| s.kanban = FakeKanban::sample());
    let mut ticket = gateway("t1", &fake_t.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (ticket_client, _) = client_with(&[ticket]);
    ticket_client.connect("t1".into()).await.unwrap();
    fn assert_rest_unavailable<T: std::fmt::Debug>(res: Result<T, HermesError>) {
        match res {
            Err(HermesError::Unavailable { message }) => assert!(message.contains("REST"), "{message}"),
            other => panic!("expected REST Unavailable, got {other:?}"),
        }
    }
    assert_rest_unavailable(ticket_client.kanban_create_task("t1".into(), Some("default".into()), new_task("X")).await);
    assert_rest_unavailable(ticket_client.kanban_add_comment("t1".into(), "t_build".into(), Some("default".into()), "hi".into()).await);
    assert_rest_unavailable(ticket_client.kanban_unblock_task("t1".into(), "t_key".into(), Some("default".into())).await);
    assert_rest_unavailable(ticket_client.kanban_reassign_task("t1".into(), "t_todo".into(), Some("default".into()), Some("ops".into()), false).await);
    assert_rest_unavailable(ticket_client.kanban_reclaim_task("t1".into(), "t_build".into(), Some("default".into())).await);
    assert_rest_unavailable(ticket_client.kanban_specify_task("t1".into(), "t_triage".into(), Some("default".into())).await);
    assert_rest_unavailable(ticket_client.kanban_decompose_task("t1".into(), "t_triage".into(), Some("default".into())).await);
    assert_rest_unavailable(ticket_client.kanban_dispatch("t1".into(), Some("default".into())).await);
    assert_rest_unavailable(ticket_client.kanban_delete_task("t1".into(), "t_low".into(), Some("default".into())).await);
    assert!(kanban_requests(&fake_t).is_empty(), "ticket-only gateway must send zero writes");
}

#[tokio::test]
async fn k3_methods_respect_missing_plugin_and_norest() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| s.kanban.missing_plugin_detail = Some("Plugin not found".into()));
    assert_eq!(client.kanban_needs_you("g1".into(), vec![]).await.unwrap(), None);
    assert!(matches!(client.kanban_approve_task("g1".into(), "t_1".into(), Some("default".into())).await, Err(HermesError::Unavailable { .. })));
    assert!(matches!(client.kanban_reply_and_resume("g1".into(), "t_1".into(), Some("default".into()), "hi".into()).await, Err(HermesError::Unavailable { .. })));
    assert!(matches!(client.kanban_request_changes("g1".into(), "t_1".into(), Some("default".into()), "fix".into()).await, Err(HermesError::Unavailable { .. })));

    let fake_t = FakeGateway::start(FakeOptions::default()).await;
    fake_t.with(|s| s.kanban = FakeKanban::sample());
    let mut ticket = gateway("t1", &fake_t.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (ticket_client, _) = client_with(&[ticket]);
    ticket_client.connect("t1".into()).await.unwrap();
    assert!(matches!(ticket_client.kanban_needs_you("t1".into(), vec![]).await, Err(HermesError::Unavailable { .. })));
    assert!(matches!(ticket_client.kanban_approve_task("t1".into(), "t_rev".into(), Some("default".into())).await, Err(HermesError::Unavailable { .. })));
    assert!(matches!(ticket_client.kanban_reply_and_resume("t1".into(), "t_key".into(), Some("default".into()), "hi".into()).await, Err(HermesError::Unavailable { .. })));
    assert!(matches!(ticket_client.kanban_request_changes("t1".into(), "t_rev".into(), Some("default".into()), "fix".into()).await, Err(HermesError::Unavailable { .. })));
    assert!(kanban_requests(&fake_t).is_empty(), "ticket-only gateway must send zero K3 requests");
}

#[tokio::test]
async fn needs_you_filter_checks_every_status_and_block_kind_combination() {
    let (fake, client) = with_plugin().await;
    fake.with(|s| {
        let mut add = |id: &str, status: &str, block_kind: Option<&str>, assignee: Option<&str>, summary: Option<&str>| {
            let mut t = support::fake::kanban_task(id, id, status);
            if let Some(k) = block_kind { t["block_kind"] = json!(k); }
            if let Some(a) = assignee { t["assignee"] = json!(a); }
            s.kanban.boards[0].tasks.push(t);
            if let Some(text) = summary {
                let mut r = support::fake::kanban_run(100 + s.kanban.boards[0].runs.len() as i64, id, "coder", "done", 1_500, Some(1_510));
                r["summary"] = json!(text);
                s.kanban.boards[0].runs.push(r);
            }
        };
        add("b_input", "blocked", Some("needs_input"), Some("coder"), Some("Pick a region"));
        add("b_cap", "blocked", Some("capability"), Some("coder"), Some("Missing tool"));
        add("b_dep", "blocked", Some("dependency"), Some("coder"), Some("Waiting on parent"));
        add("b_trans", "blocked", Some("transient"), Some("coder"), Some("Retry soon"));
        add("b_null", "blocked", None, Some("coder"), Some("Breaker parked"));
        // Sticky block_kind after unblock must NOT count once status leaves blocked.
        add("r_sticky", "ready", Some("needs_input"), Some("coder"), Some("Old question"));
        add("run_sticky", "running", Some("needs_input"), Some("coder"), Some("Old question"));
        add("done_sticky", "done", Some("needs_input"), Some("coder"), Some("Old question"));
        // Review counts ONLY when unassigned.
        add("rev_assigned", "review", None, Some("reviewer"), Some("Agent will pick up"));
        add("rev_unassigned", "review", Some("needs_input"), None, Some("Human check please"));
    });

    let board = client.kanban_board("g1".into(), Some("default".into()), None).await.unwrap().unwrap();
    let needs = needs_you_from_board("default".into(), "Default".into(), board);
    let pairs: Vec<(&str, KanbanNeedKind, Option<&str>)> =
        needs.iter().map(|n| (n.task_id.as_str(), n.kind, n.reason.as_deref())).collect();
    assert_eq!(
        pairs,
        [
            ("t_key", KanbanNeedKind::Input, None),
            ("b_input", KanbanNeedKind::Input, Some("Pick a region")),
            ("rev_unassigned", KanbanNeedKind::Review, Some("Human check please")),
            ("t_rev", KanbanNeedKind::Review, Some("Ready for final sign-off.")),
        ]
    );
}

#[tokio::test]
async fn needs_you_scan_skips_zero_count_boards_confirms_prior_isolates_errors_and_falls_back() {
    let (fake, client) = with_plugin().await;

    // 1. `research` has blocked=0, review=0 and is not in prior_boards -> never fetched.
    let scan = client.kanban_needs_you("g1".into(), vec![]).await.unwrap().expect("plugin installed");
    assert!(scan.failed_boards.is_empty());
    let ids: Vec<(&str, &str, KanbanNeedKind)> =
        scan.items.iter().map(|n| (n.board.as_str(), n.task_id.as_str(), n.kind)).collect();
    assert_eq!(ids, [("default", "t_key", KanbanNeedKind::Input), ("default", "t_rev", KanbanNeedKind::Review)]);
    assert!(scan.items.iter().all(|n| n.gateway.as_deref() == Some("g1")));
    assert_eq!(
        kanban_requests(&fake),
        [
            "GET /api/plugins/kanban/boards HTTP/1.1",
            "GET /api/plugins/kanban/board?board=default HTTP/1.1",
        ]
    );

    // 2. Transient `{}` counts on `default` + `research` in `prior_boards` -> both fetched to confirm.
    fake.with(|s| {
        s.http.clear();
        s.kanban.empty_counts_boards.push("default".into());
    });
    let scan = client.kanban_needs_you("g1".into(), vec!["default".into(), "research".into()]).await.unwrap().unwrap();
    assert_eq!(scan.items.len(), 2, "prior_boards forced read despite empty counts");
    assert_eq!(
        kanban_requests(&fake),
        [
            "GET /api/plugins/kanban/boards HTTP/1.1",
            "GET /api/plugins/kanban/board?board=default HTTP/1.1",
            "GET /api/plugins/kanban/board?board=research HTTP/1.1",
        ]
    );

    // 3. Per-board error isolation: `broken` 500s while `default` still succeeds.
    fake.with(|s| {
        s.http.clear();
        s.kanban.empty_counts_boards.clear();
        let mut broken = FakeKanbanBoard { slug: "broken".into(), name: "Broken".into(), ..Default::default() };
        broken.tasks.push(support::fake::kanban_task("b1", "Waiting", "review"));
        s.kanban.boards.push(broken);
        s.kanban.failing_boards.push("broken".into());
    });
    let scan = client.kanban_needs_you("g1".into(), vec![]).await.unwrap().unwrap();
    assert_eq!(scan.failed_boards, ["broken"]);
    assert_eq!(scan.items.len(), 2, "healthy boards are still returned");

    // 4. Older plugin without `counts` -> fetches current board only (not `research` or `broken`, even if in `prior_boards`).
    fake.with(|s| {
        s.http.clear();
        s.kanban.failing_boards.clear();
        s.kanban.omit_counts = true;
    });
    let scan = client.kanban_needs_you("g1".into(), vec!["research".into()]).await.unwrap().unwrap();
    assert!(scan.failed_boards.is_empty());
    assert_eq!(scan.items.len(), 2);
    assert_eq!(
        kanban_requests(&fake),
        [
            "GET /api/plugins/kanban/boards HTTP/1.1",
            "GET /api/plugins/kanban/board?board=default HTTP/1.1",
        ]
    );

    // 5. At most 10 boards fetched per scan, current board first.
    fake.with(|s| {
        s.http.clear();
        s.kanban.omit_counts = false;
        for i in 0..12 {
            let mut b = FakeKanbanBoard { slug: format!("b{i}"), name: format!("Board {i}"), ..Default::default() };
            b.tasks.push(support::fake::kanban_task(&format!("rev_{i}"), "Review", "review"));
            s.kanban.boards.push(b);
        }
    });
    let scan = client.kanban_needs_you("g1".into(), vec!["b11".into()]).await.unwrap().unwrap();
    let board_gets: Vec<String> = kanban_requests(&fake).into_iter().filter(|r| r.contains("/board?")).collect();
    assert_eq!(board_gets.len(), 10, "at most 10 boards fetched per scan");
    assert_eq!(board_gets[0], "GET /api/plugins/kanban/board?board=default HTTP/1.1", "current board first");
    assert!(scan.failed_boards.contains(&"b11".to_owned()), "skipped prior board stays preserved");
}

#[tokio::test]
async fn approve_sends_only_status_done_and_stale_non_review_is_refused() {
    let (fake, client) = with_plugin().await;

    // Review task approves cleanly with exact body `{"status":"done"}`.
    client.kanban_approve_task("g1".into(), "t_rev".into(), Some("default".into())).await.unwrap();
    assert_eq!(client.kanban_task("g1".into(), "t_rev".into(), Some("default".into())).await.unwrap().task.status, "done");
    let writes = fake.with(|s| s.kanban.writes.clone());
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "PATCH");
    assert_eq!(writes[0].1, "tasks/t_rev");
    assert_eq!(writes[0].2, json!({"status": "done"}));
    assert!(writes[0].2.get("result").is_none());
    assert!(writes[0].2.get("summary").is_none());
    assert!(writes[0].2.get("profile").is_none());

    // Stale Approve on a non-review task (e.g. running, no stored result) hits upstream's 400 empty-completion gate.
    match client.kanban_approve_task("g1".into(), "t_build".into(), Some("default".into())).await {
        Err(HermesError::Rpc { code: 400, message }) => assert!(message.contains("result or summary"), "{message}"),
        other => panic!("expected 400 empty-completion gate, got {other:?}"),
    }
}

#[tokio::test]
async fn reply_and_resume_and_request_changes_enforce_m1_guard_and_partial_outcomes() {
    let (fake, client) = with_plugin().await;

    // 1. Failed comment (blank or 404): NO GET and NO PATCH are sent.
    assert!(matches!(
        client.kanban_reply_and_resume("g1".into(), "t_key".into(), Some("default".into()), "   ".into()).await,
        Err(HermesError::InvalidConfig { .. })
    ));
    assert!(matches!(
        client.kanban_reply_and_resume("g1".into(), "t_missing".into(), Some("default".into()), "Use prod key".into()).await,
        Err(HermesError::Rpc { code: 404, .. })
    ));
    assert!(fake.with(|s| s.kanban.writes.iter().all(|(v, _, _)| v != "PATCH")), "no PATCH after failed comment");

    // 2. Stale Reply & resume: task moves to `running` after comment -> fresh GET sees `running` -> NO PATCH.
    fake.with(|s| {
        s.http.clear();
        s.kanban.writes.clear();
        s.kanban.status_after_comment.insert("t_key".into(), "running".into());
    });
    let stale_reply = client
        .kanban_reply_and_resume("g1".into(), "t_key".into(), Some("default".into()), "Use prod key".into())
        .await
        .unwrap();
    assert_eq!(
        stale_reply,
        KanbanReplyOutcome {
            comment_posted: true,
            resumed: false,
            message: Some("Reply posted; the task is now running".into()),
        }
    );
    assert!(fake.with(|s| s.kanban.writes.iter().all(|(v, _, _)| v != "PATCH")), "must not PATCH a running task");
    assert_eq!(
        kanban_requests(&fake),
        [
            "POST /api/plugins/kanban/tasks/t_key/comments?board=default HTTP/1.1",
            "GET /api/plugins/kanban/tasks/t_key?board=default HTTP/1.1",
        ]
    );

    // 3. Stale Request changes: task moves to `done` after comment -> fresh GET sees `done` -> NO PATCH.
    fake.with(|s| {
        s.http.clear();
        s.kanban.writes.clear();
        s.kanban.status_after_comment.insert("t_rev".into(), "done".into());
    });
    let stale_review = client
        .kanban_request_changes("g1".into(), "t_rev".into(), Some("default".into()), "Please fix typo".into())
        .await
        .unwrap();
    assert_eq!(
        stale_review,
        KanbanReplyOutcome {
            comment_posted: true,
            resumed: false,
            message: Some("Reply posted; the task is now done".into()),
        }
    );
    assert!(fake.with(|s| s.kanban.writes.iter().all(|(v, _, _)| v != "PATCH")), "must not reopen a done task");

    // 4. Happy path Reply & resume (blocked) and Request changes (review) send POST -> GET -> PATCH ready.
    fake.with(|s| {
        s.http.clear();
        s.kanban.writes.clear();
        s.kanban.boards[0].tasks.iter_mut().find(|t| t["id"] == "t_key").unwrap()["status"] = json!("blocked");
        s.kanban.boards[0].tasks.iter_mut().find(|t| t["id"] == "t_rev").unwrap()["status"] = json!("review");
    });
    let ok_reply = client
        .kanban_reply_and_resume("g1".into(), "t_key".into(), Some("default".into()), "Key is in vault".into())
        .await
        .unwrap();
    assert_eq!(ok_reply, KanbanReplyOutcome { comment_posted: true, resumed: true, message: None });
    assert_eq!(client.kanban_task("g1".into(), "t_key".into(), Some("default".into())).await.unwrap().task.status, "ready");

    let ok_changes = client
        .kanban_request_changes("g1".into(), "t_rev".into(), Some("default".into()), "Add tests".into())
        .await
        .unwrap();
    assert_eq!(ok_changes, KanbanReplyOutcome { comment_posted: true, resumed: true, message: None });
    assert_eq!(client.kanban_task("g1".into(), "t_rev".into(), Some("default".into())).await.unwrap().task.status, "ready");

    // 5. Partial failure: comment succeeds, status is still blocked, but PATCH fails with 409.
    fake.with(|s| {
        s.kanban.boards[0].tasks.iter_mut().find(|t| t["id"] == "t_key").unwrap()["status"] = json!("blocked");
        s.kanban.fail_ready_patch.push("t_key".into());
    });
    let partial = client
        .kanban_reply_and_resume("g1".into(), "t_key".into(), Some("default".into()), "Still blocked by parent".into())
        .await
        .unwrap();
    assert!(partial.comment_posted && !partial.resumed);
    assert!(partial.message.as_deref().is_some_and(|m| m.contains("open parent")), "{partial:?}");
}
