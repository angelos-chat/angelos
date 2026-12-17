//! Phase 2 session management end to end against the fake owner: rename / archive / delete with
//! the REST mutation-snapshot fence (or `session.mutate` without REST access), branch, compress,
//! rewind and /undo as fenced `session.mutate`, search, context breakdown, usage and projects.
//! Every frame the core sends is checked against the vendored contract.

mod support;

use std::collections::HashMap;

use hermes_core::cron_jobs::listed_sessions;
use hermes_core::models::{ProjectSessionsPage, ProjectSessionsRead};
use hermes_core::{
    append_project_sessions, group_project_sessions, group_sessions_by_project, project_list_answered, project_list_older,
    HermesError, ProjectList, SessionEvent,
};
use serde_json::{json, Value};
use support::{client_with, connected, eventually, gateway, FakeGateway, FakeOptions};

fn mutations(fake: &FakeGateway) -> Vec<Value> {
    fake.requests("session.mutate")
}

/// Requests (request line, JSON body) to `/api/sessions/…` other than transcript reads.
fn rest_edits(fake: &FakeGateway) -> Vec<(String, Value)> {
    fake.with(|s| s.http_bodies.iter().filter(|(l, _)| l.contains("/api/sessions/") && !l.contains("/messages")).cloned().collect())
}

#[tokio::test]
async fn an_open_session_is_renamed_with_a_rename_mutation_at_its_revision() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    let outcome = client.rename_session("g1".into(), "s1".into(), None, "  Ship it  ".into()).await.unwrap();
    assert_eq!((outcome.title.as_deref(), outcome.revision), (Some("Ship it"), Some(2)));
    let m = &mutations(&fake)[0];
    assert_eq!((m["operation"].clone(), m["payload"].clone(), m["expected_revision"].clone()), (json!("rename"), json!({"title": "Ship it"}), json!(1)));
    assert!(m.get("expected_generation").is_none(), "metadata edits are not generation-fenced");
    assert!(rest_edits(&fake).is_empty());
    assert_eq!(fake.with(|s| s.sessions["s1"].title.clone()).as_deref(), Some("Ship it"));
    fake.assert_contract();
}

/// The owner's revision moved under this client (another viewer edited): the edit is refused
/// with the owner's fences, which the next attempt presents.
#[tokio::test]
async fn a_rename_behind_the_owners_revision_is_refused_then_succeeds_at_the_new_one() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.with(|s| s.sessions.get_mut("s1").unwrap().revision = 5);
    let err = client.rename_session("g1".into(), "s1".into(), None, "A".into()).await.unwrap_err();
    assert!(matches!(&err, HermesError::Refused { reason, .. } if reason == "revision_conflict"), "{err:?}");
    client.rename_session("g1".into(), "s1".into(), None, "A".into()).await.unwrap();
    let revisions: Vec<_> = mutations(&fake).iter().map(|m| m["expected_revision"].clone()).collect();
    assert_eq!(revisions, vec![json!(1), json!(5)]);
    assert!(rest_edits(&fake).is_empty(), "a refusal is the owner's verdict, never retried over REST");
}

/// Sidebar rows the app has not opened: `GET …/mutation-snapshot`, then the fenced PATCH /
/// DELETE (desktop's `mutateSessionHttp`), with the profile in the body and query.
#[tokio::test]
async fn sidebar_edits_go_over_rest_behind_the_mutation_snapshot() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "work");
    fake.add_session("s2", "default");

    let renamed = client.rename_session("g1".into(), "s1".into(), Some("work".into()), "Plan".into()).await.unwrap();
    assert_eq!(renamed.title.as_deref(), Some("Plan"));
    let archived = client.set_session_archived("g1".into(), "s1".into(), Some("work".into()), true).await.unwrap();
    assert_eq!(archived.archived, Some(true));
    let deleted = client.delete_session("g1".into(), "s2".into(), Some("default".into())).await.unwrap();
    assert_eq!(deleted.deleted_ids, vec!["s2".to_owned()]);
    // Already gone (deleted from another window): the owner's snapshot says so, and that is the
    // outcome the user asked for, as the server's own `already_absent` DELETE answer.
    let again = client.delete_session("g1".into(), "s2".into(), Some("default".into())).await.unwrap();
    assert!(again.already_absent, "{again:?}");
    assert_eq!(again.deleted_ids, vec!["s2".to_owned()]);

    let edits = rest_edits(&fake);
    let lines: Vec<&str> = edits.iter().map(|(l, _)| l.split_whitespace().take(2).last().unwrap()).collect();
    assert!(lines[0].starts_with("/api/sessions/s1/mutation-snapshot?profile=work"), "{lines:?}");
    assert!(edits[1].0.starts_with("PATCH /api/sessions/s1 "));
    let body = &edits[1].1;
    assert_eq!((body["title"].clone(), body["profile"].clone(), body["expected_revision"].clone(), body["expected_generation"].clone()),
        (json!("Plan"), json!("work"), json!(1), json!(1)));
    assert_eq!(body["request_id"].as_str().map(str::len), Some(36));
    assert_eq!(edits[3].1["archived"], true);
    assert_eq!(edits[3].1["pinned"], false, "archiving unpins, as desktop does");
    assert_eq!(edits[3].1["expected_revision"], 2, "a fresh snapshot for each acknowledged intent");
    assert!(edits[5].0.starts_with("DELETE /api/sessions/s2?profile=default&request_id="), "{}", edits[5].0);
    assert!(edits[5].0.contains("expected_revision=1") && edits[5].0.contains("expected_generation=1"));
    assert!(mutations(&fake).is_empty(), "nothing went over the socket");
    assert!(fake.with(|s| s.sessions["s1"].archived));
    fake.assert_contract();
}

/// A reply lost after the owner committed: the retry presents the same identity and gets the
/// original receipt (no second commit, no conflict).
#[tokio::test]
async fn a_lost_rest_reply_is_retried_with_the_same_identity() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| s.options.lose_next_rest_reply = true);
    let first = client.set_session_archived("g1".into(), "s1".into(), None, true).await.unwrap_err();
    assert!(matches!(first, HermesError::Connection { .. }), "{first:?}");
    let outcome = client.set_session_archived("g1".into(), "s1".into(), None, true).await.unwrap();
    assert_eq!(outcome.revision, Some(2));
    let patches: Vec<Value> = rest_edits(&fake).into_iter().filter(|(l, _)| l.starts_with("PATCH")).map(|(_, b)| b).collect();
    assert_eq!(patches.len(), 2);
    assert_eq!(patches[0]["request_id"], patches[1]["request_id"], "the exact retry");
    assert_eq!(rest_edits(&fake).iter().filter(|(l, _)| l.contains("mutation-snapshot")).count(), 1, "no new precondition");
    assert_eq!(fake.with(|s| s.sessions["s1"].revision), 2, "committed once");
}

/// A gateway whose credential is a ticket gives REST nothing: the edit attaches over the socket
/// (its revision is needed), mutates, and releases the attachment it made.
#[tokio::test]
async fn without_rest_access_edits_travel_over_the_socket_and_release_their_attach() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut config = gateway("g1", &fake.endpoint(), Some("tkt"));
    config.credential_kind = "ticket".into();
    let (client, _) = client_with(&[config]);
    client.connect("g1".into()).await.unwrap();
    fake.add_session("s1", "default");
    client.set_session_archived("g1".into(), "s1".into(), None, true).await.unwrap();
    eventually(|| (!fake.is_subscribed("s1")).then_some(())).await.expect("released");
    assert_eq!(fake.methods(), vec!["client.capabilities", "session.resume", "session.mutate", "session.detach"]);
    assert_eq!(mutations(&fake)[0]["operation"], "archive");
    client.delete_session("g1".into(), "s1".into(), None).await.unwrap();
    let delete = mutations(&fake).pop().unwrap();
    assert_eq!((delete["operation"].clone(), delete["payload"].clone()), (json!("delete"), json!({})));
    assert!(delete["expected_generation"].is_i64(), "delete is generation-fenced");
    assert!(!fake.with(|s| s.sessions.contains_key("s1")));
    let gone = client.delete_session("g1".into(), "s1".into(), None).await.unwrap();
    assert!(gone.already_absent, "the owner answered not_found for the attach: {gone:?}");
    let err = client.search_sessions("g1".into(), None, "x".into(), 10).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    fake.assert_contract();
}

#[tokio::test]
async fn branch_and_compress_are_generation_fenced_mutations() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let (first, _) = fake.with(|s| {
        let x = s.sessions.get_mut("s1").unwrap();
        (x.push_message("user", "one"), x.push_message("assistant", "reply"))
    });
    fake.with(|s| s.sessions.get_mut("s1").unwrap().push_message("user", "two"));
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    let whole = client.branch_session("g1".into(), "s1".into(), None, None, None).await.unwrap();
    assert_eq!((whole.parent_session_id.as_str(), whole.copied_messages), ("s1", Some(3)));
    let partial = client.branch_session("g1".into(), "s1".into(), None, Some(first), Some("Try B".into())).await.unwrap();
    assert_eq!(partial.copied_messages, Some(1));
    let branched = client.resume_session("g1".into(), partial.session_id.clone(), None, true).await.unwrap();
    assert_eq!(branched.messages.len(), 1);
    assert_eq!(branched.info.title.as_deref(), Some("Try B"));

    let compressed = client.compress_session("g1".into(), "s1".into(), None, Some("the API".into())).await.unwrap();
    assert_eq!(compressed.status.as_deref(), Some("compressed"));
    let ops: Vec<(Value, Value)> = mutations(&fake).iter().map(|m| (m["operation"].clone(), m["payload"].clone())).collect();
    assert_eq!(ops, vec![
        (json!("branch"), json!({})),
        (json!("branch"), json!({"through_message_id": first, "title": "Try B"})),
        (json!("compress"), json!({"focus": "the API"})),
    ]);
    assert!(mutations(&fake).iter().all(|m| m["expected_generation"].is_i64()));
    let err = client.branch_session("g1".into(), "s1".into(), None, Some(0), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "an unsaved message cannot bound a branch: {err:?}");
    fake.assert_contract();
}

#[tokio::test]
async fn undo_rewinds_the_newest_user_turn_and_rewind_names_its_target() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let (first, second) = fake.with(|s| {
        let x = s.sessions.get_mut("s1").unwrap();
        let first = x.push_message("user", "first");
        x.push_message("assistant", "a1");
        let second = x.push_message("user", "second");
        x.push_message("assistant", "a2");
        (first, second)
    });
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    let undone = client.undo_turns("g1".into(), "s1".into(), None, 1).await.unwrap();
    assert_eq!((undone.status.as_str(), undone.rewound_count, undone.target_text.as_deref(), undone.target_message_id), ("rewound", 1, Some("second"), Some(second)));
    assert_eq!(fake.with(|s| s.sessions["s1"].messages.len()), 2);
    let resume = fake.requests("session.resume").pop().unwrap();
    assert!(resume.get("omit_messages").is_none(), "the target comes from a snapshot with messages");

    let rewound = client.rewind_session("g1".into(), "s1".into(), None, first).await.unwrap();
    assert_eq!(rewound.target_text.as_deref(), Some("first"));
    let nothing = client.undo_turns("g1".into(), "s1".into(), None, 1).await.unwrap();
    assert_eq!((nothing.status.as_str(), nothing.rewound_count), ("nothing", 0));
    let payloads: Vec<Value> = mutations(&fake).iter().map(|m| m["payload"].clone()).collect();
    assert_eq!(payloads, vec![json!({"target_message_id": second}), json!({"target_message_id": first})]);
    assert!(recorder.session("g1", "s1").iter().any(|e| matches!(e, SessionEvent::Info { .. })));
    fake.assert_contract();
}

/// An /undo whose reply was lost may have rewound: the next /undo re-sends that exact request
/// (same `request_id`) instead of deriving a new target from a transcript already cut.
#[tokio::test]
async fn an_undo_whose_reply_was_lost_is_resent_not_rederived() {
    let (fake, client, _) = connected(FakeOptions { drop_on_method: Some("session.mutate".into()), ..FakeOptions::default() }).await;
    fake.add_session("s1", "default");
    fake.with(|s| {
        let x = s.sessions.get_mut("s1").unwrap();
        x.push_message("user", "only");
        x.push_message("assistant", "a");
    });
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    assert!(client.undo_turns("g1".into(), "s1".into(), None, 1).await.is_err());
    fake.with(|s| s.options.drop_on_method = None);
    eventually(|| (fake.connections() == 2 && client.is_connected("g1".into())).then_some(())).await.expect("redialled");
    // Snapshots with messages: what an /undo derives its target from.
    let with_messages = || fake.requests("session.resume").iter().filter(|r| r.get("omit_messages").is_none()).count();
    let derived_before = with_messages();
    let outcome = client.undo_turns("g1".into(), "s1".into(), None, 1).await.unwrap();
    assert_eq!(outcome.target_text.as_deref(), Some("only"));
    let rewinds = mutations(&fake);
    assert_eq!(rewinds.len(), 2);
    assert_eq!(rewinds[0]["request_id"], rewinds[1]["request_id"], "the retained rewind");
    assert_eq!(with_messages(), derived_before, "no new snapshot was read to derive a target");
}

#[tokio::test]
async fn a_session_moves_to_a_project_folder() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let cwd = client.move_session_to_folder("g1".into(), "s1".into(), None, "/srv/app".into()).await.unwrap();
    assert_eq!(cwd, "/srv/app");
    let m = &mutations(&fake)[0];
    assert_eq!((m["operation"].clone(), m["payload"].clone()), (json!("workspace"), json!({"cwd": "/srv/app"})));
    eventually(|| (!fake.is_subscribed("s1")).then_some(())).await.expect("a session the app had not opened is released");
    fake.assert_contract();
}

#[tokio::test]
async fn search_reads_the_gateways_full_text_index() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "work");
    fake.add_session("s2", "work");
    fake.with(|s| {
        s.sessions.get_mut("s1").unwrap().push_message("user", "deploy the nimbus cluster");
        s.sessions.get_mut("s2").unwrap().title = Some("Nimbus notes".into());
    });
    let hits = client.search_sessions("g1".into(), Some("work".into()), "nimbus".into(), 20).await.unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.session_id.as_str()).collect();
    assert_eq!(ids, vec!["s1", "s2"]);
    assert_eq!((hits[0].snippet.as_str(), hits[0].role.as_deref(), hits[0].profile.as_str()), ("deploy the nimbus cluster", Some("user"), "work"));
    assert_eq!(hits[1].title.as_deref(), Some("Nimbus notes"));
    let line = fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).find(|l| l.contains("/search")).unwrap());
    assert!(line.starts_with("GET /api/sessions/search?q=nimbus&limit=20&profile=work "), "{line}");
    assert!(client.search_sessions("g1".into(), None, "   ".into(), 20).await.unwrap().is_empty(), "a blank query asks nothing");
}

#[tokio::test]
async fn context_breakdown_usage_and_projects_speak_the_contract() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    let breakdown = client.context_breakdown("g1".into(), "s1".into(), None).await.unwrap();
    assert_eq!((breakdown.context_used, breakdown.context_max, breakdown.categories.len(), breakdown.files.len()), (4600, 200_000, 2, 1));
    assert!(breakdown.context_estimated);
    // A real gateway names CSS variables; the core hands every app a hex colour.
    let colors: Vec<&str> = breakdown.categories.iter().map(|c| c.color.as_str()).collect();
    assert_eq!(colors, ["#7c3aed", "#32ade6"]);
    let usage = client.usage_bars("g1".into(), Some("default".into())).await.unwrap();
    assert!(usage.available);
    assert_eq!(usage.plan_bar.as_ref().map(|b| b.fill_fraction), Some(0.4));
    assert!(usage.topup_bar.is_none());

    let created = client.create_project("g1".into(), Some("default".into()), "API".into(), Some("/srv/api".into()), true).await.unwrap().unwrap();
    assert_eq!((created.name.as_str(), created.primary_path.as_deref(), created.folders.clone()), ("API", Some("/srv/api"), vec!["/srv/api".to_owned()]));
    client.move_session_to_folder("g1".into(), "s1".into(), None, "/srv/api/src".into()).await.unwrap();
    client.discover_repos("g1".into(), Some("default".into()), true).await.unwrap();
    let tree = client.project_tree("g1".into(), Some("default".into())).await.unwrap();
    assert_eq!(tree.active_id.as_deref(), Some(created.id.as_str()));
    let api = tree.projects.iter().find(|p| p.id == created.id).unwrap();
    assert_eq!((api.label.as_str(), api.session_ids.clone()), ("API", vec!["s1".to_owned()]));
    assert!(tree.projects.iter().any(|p| p.is_no_project));

    let renamed = client.rename_project("g1".into(), Some("default".into()), created.id.clone(), "API v2".into()).await.unwrap().unwrap();
    assert_eq!(renamed.name, "API v2");
    let with_folder = client.add_project_folder("g1".into(), Some("default".into()), created.id.clone(), "/srv/docs".into(), false).await.unwrap().unwrap();
    assert_eq!(with_folder.folders.len(), 2);
    assert_eq!(client.set_active_project("g1".into(), Some("default".into()), None).await.unwrap(), None);
    client.delete_project("g1".into(), Some("default".into()), created.id.clone()).await.unwrap();
    assert!(client.project_tree("g1".into(), Some("default".into())).await.unwrap().projects.iter().all(|p| p.id != created.id));
    assert!(fake.requests("projects.tree").iter().all(|p| p["profile"] == "default"), "projects name their profile, default included");
    assert!(client.create_project("g1".into(), None, "  ".into(), None, false).await.is_err());
    fake.assert_contract();
}

fn ticket_gateway(fake: &FakeGateway) -> hermes_core::GatewayConfig {
    let mut config = gateway("g1", &fake.endpoint(), Some("tkt"));
    config.credential_kind = "ticket".into();
    config
}

/// The user opens a row while an edit of it (which attached it only for the edit) is still in
/// flight: the edit must not release the attachment the open tab now shares (the owner hands one
/// actor the same subscription on every attach).
#[tokio::test]
async fn an_edit_of_an_unopened_row_does_not_detach_the_tab_opened_meanwhile() {
    let fake = FakeGateway::start(FakeOptions { mutate_delay_ms: 300, ..FakeOptions::default() }).await;
    let (client, recorder) = client_with(&[ticket_gateway(&fake)]);
    client.connect("g1".into()).await.unwrap();
    fake.add_session("s1", "default");
    fake.with(|s| {
        let x = s.sessions.get_mut("s1").unwrap();
        x.push_message("user", "one");
        x.push_message("assistant", "a1");
    });

    let archiving = {
        let client = client.clone();
        tokio::spawn(async move { client.set_session_archived("g1".into(), "s1".into(), None, true).await })
    };
    fake.wait_for_request("session.mutate", 1).await;
    client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    archiving.await.unwrap().unwrap();

    let undoing = {
        let client = client.clone();
        tokio::spawn(async move { client.undo_turns("g1".into(), "s1".into(), None, 1).await })
    };
    fake.wait_for_request("session.mutate", 2).await;
    undoing.await.unwrap().unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(fake.requests("session.detach").is_empty(), "nothing detached the open tab: {:?}", fake.methods());
    assert!(fake.is_subscribed("s1"));
    fake.publish("s1", "message.delta", json!({"text": "live"}));
    recorder.wait("the open tab's live event", |_| recorder.text("g1", "s1") == "live").await;

    // Closing the tab is what releases it.
    client.close_session("g1".into(), "s1".into()).await.unwrap();
    assert!(!fake.is_subscribed("s1"));
}

/// Two edits of the same unopened row at once: the attachment is released once, after the last.
#[tokio::test]
async fn a_failed_open_keeps_the_tab_owned_so_a_later_edit_does_not_detach_it() {
    // The Swift tab survives a failed `session.resume` (it shows a notice). Its ownership mark
    // must survive too, or a later prompt-driven attach plus an edit detaches the tab.
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let (client, recorder) = client_with(&[ticket_gateway(&fake)]);
    client.connect("g1".into()).await.unwrap();

    // The session isn't there yet, so the open fails.
    assert!(client.resume_session("g1".into(), "s1".into(), None, true).await.is_err());
    fake.add_session("s1", "default");
    // A prompt from the same tab attaches the session on its own.
    client.submit_prompt("g1".into(), "s1".into(), None, "hi".into(), vec![]).await.unwrap();
    let _ = client.compress_session("g1".into(), "s1".into(), None, None).await;

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(fake.requests("session.detach").is_empty(), "the edit detached the open tab: {:?}", fake.methods());
    assert!(fake.is_subscribed("s1"));
    fake.publish("s1", "message.delta", json!({"text": "live"}));
    recorder.wait("the open tab's live event", |_| recorder.text("g1", "s1").ends_with("live")).await;
}

/// Two edits of the same unopened row at once: the attachment is released once, after the last.
#[tokio::test]
async fn overlapping_edits_of_an_unopened_row_release_their_attach_after_the_last() {
    let fake = FakeGateway::start(FakeOptions { mutate_delay_ms: 150, ..FakeOptions::default() }).await;
    let (client, _) = client_with(&[ticket_gateway(&fake)]);
    client.connect("g1".into()).await.unwrap();
    fake.add_session("s1", "default");
    let first = {
        let client = client.clone();
        tokio::spawn(async move { client.move_session_to_folder("g1".into(), "s1".into(), None, "/srv/a".into()).await })
    };
    fake.wait_for_request("session.mutate", 1).await;
    let second = client.compress_session("g1".into(), "s1".into(), None, None).await;
    first.await.unwrap().unwrap();
    assert!(second.is_ok() || matches!(&second, Err(HermesError::Refused { .. })), "{second:?}");
    eventually(|| (!fake.is_subscribed("s1")).then_some(())).await.expect("released after the last edit");
    assert_eq!(fake.requests("session.detach").len(), 1, "{:?}", fake.methods());
}

/// A gateway launched in a named profile reads an omitted `profile` as its own: every
/// per-session frame for a `default` row names `default` (the owner strips it for its own home).
#[tokio::test]
async fn default_rows_name_their_profile_on_a_gateway_launched_in_another() {
    let fake = FakeGateway::start(FakeOptions { launch_profile: Some("work".into()), ..FakeOptions::default() }).await;
    let (client, recorder) = client_with(&[ticket_gateway(&fake)]);
    client.connect("g1".into()).await.unwrap();
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    fake.with(|s| {
        let x = s.sessions.get_mut("s1").unwrap();
        x.push_message("user", "one");
        x.push_message("assistant", "a1");
    });
    let default = || Some("default".to_owned());

    // Rows the app has not opened: attached for the edit, over the socket (a ticket gives no REST).
    client.branch_session("g1".into(), "s1".into(), default(), None, None).await.unwrap();
    client.compress_session("g1".into(), "s1".into(), default(), None).await.unwrap();
    client.set_session_archived("g1".into(), "s1".into(), default(), true).await.unwrap();
    client.rename_session("g1".into(), "s1".into(), default(), "Renamed".into()).await.unwrap();
    client.undo_turns("g1".into(), "s1".into(), default(), 1).await.unwrap();

    // An open one: its controls, prompts and the re-attach after a reconnect carry it too.
    client.resume_session("g1".into(), "s2".into(), default(), false).await.unwrap();
    client.submit_prompt("g1".into(), "s2".into(), default(), "hi".into(), Vec::new()).await.unwrap();
    fake.raise_approval("s2", "p1", "ls");
    recorder.wait("the approval", |_| recorder.session("g1", "s2").iter().any(|e| matches!(e, SessionEvent::ApprovalRequested { .. }))).await;
    client.respond_approval("g1".into(), "s2".into(), "p1".into(), "once".into(), Some(2)).await.unwrap();
    let resumes = fake.requests("session.resume").len();
    fake.drop_connection();
    eventually(|| (fake.requests("session.resume").len() > resumes).then_some(())).await.expect("re-attached");

    let frames = fake.with(|s| s.frames.clone());
    let unrouted: Vec<&Value> = frames
        .iter()
        .map(|(_, f)| f)
        .filter(|f| f["params"]["session_id"].is_string() && f["params"]["profile"] != "default")
        .collect();
    assert!(unrouted.is_empty(), "frames that would reach the launch profile: {unrouted:#?}");
    assert!(fake.with(|s| s.sessions["s1"].archived));
    fake.assert_contract();
}

/// The project operations beyond create / rename / add folder / delete: a folder taken out (the
/// owner repoints a removed primary), a primary chosen, and archive / restore (an archived
/// project leaves the tree but stays listed, so it can be restored).
#[tokio::test]
async fn project_folders_and_archive_round_trip_through_the_owner() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let work = || Some("work".to_owned());
    let created = client.create_project("g1".into(), work(), "Site".into(), Some("/srv/site".into()), false).await.unwrap().unwrap();
    client.add_project_folder("g1".into(), work(), created.id.clone(), "/srv/typo".into(), false).await.unwrap();
    client.add_project_folder("g1".into(), work(), created.id.clone(), "/srv/assets".into(), false).await.unwrap();

    let removed = client.remove_project_folder("g1".into(), work(), created.id.clone(), "/srv/typo".into()).await.unwrap().unwrap();
    assert_eq!(removed.folders, vec!["/srv/site".to_owned(), "/srv/assets".to_owned()]);
    let primary = client.set_project_primary_folder("g1".into(), work(), created.id.clone(), "/srv/assets".into()).await.unwrap().unwrap();
    assert_eq!(primary.primary_path.as_deref(), Some("/srv/assets"));
    let repointed = client.remove_project_folder("g1".into(), work(), created.id.clone(), "/srv/assets".into()).await.unwrap().unwrap();
    assert_eq!(repointed.primary_path.as_deref(), Some("/srv/site"), "a removed primary is repointed by the owner");

    let all = client.set_project_archived("g1".into(), work(), created.id.clone(), true).await.unwrap();
    assert!(all.iter().any(|p| p.id == created.id && p.archived));
    let tree = client.project_tree("g1".into(), work()).await.unwrap();
    assert!(tree.projects.iter().all(|p| p.id != created.id), "an archived project leaves the tree");
    let listed = client.list_projects("g1".into(), work()).await.unwrap();
    assert!(listed.iter().any(|p| p.id == created.id && p.archived), "and stays listed for a restore");
    let restored = client.set_project_archived("g1".into(), work(), created.id.clone(), false).await.unwrap();
    assert!(restored.iter().any(|p| p.id == created.id && !p.archived));
    assert!(client.project_tree("g1".into(), work()).await.unwrap().projects.iter().any(|p| p.id == created.id));

    let archives = fake.requests("projects.archive");
    assert_eq!((archives[0].get("restore"), archives[1]["restore"].clone()), (None, json!(true)));
    for method in ["projects.list", "projects.remove_folder", "projects.set_primary", "projects.archive"] {
        assert!(fake.requests(method).iter().all(|p| p["profile"] == "work"), "{method} names its profile");
    }
    let err = client.remove_project_folder("g1".into(), work(), "nope".into(), "/x".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Rpc { .. }), "{err:?}");
    fake.assert_contract();
}

fn default_feed(sidebar: Vec<hermes_core::models::ProfileSessions>) -> Vec<hermes_core::SessionSummary> {
    listed_sessions(sidebar.into_iter().find(|p| p.profile.name == "default").unwrap())
}

fn page_of(read: ProjectSessionsRead) -> ProjectSessionsPage {
    match read {
        ProjectSessionsRead::Page { page } => page,
        other => panic!("a page, not {other:?}"),
    }
}

/// The live case (a real project): the project's newest chat is open nowhere and was never
/// ended, so neither `session.list` feed offers it and grouping the sidebar loses it. The
/// project's own list has it, every lane read, with the owner's running mark; the feed's newer
/// state of a chat wins over the page's; and it opens like any other row.
#[tokio::test]
async fn a_chat_only_the_project_lists_is_grouped_under_it_and_opens() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let default = || Some("default".to_owned());
    let api = client.create_project("g1".into(), default(), "API".into(), Some("/srv/api".into()), false).await.unwrap().unwrap();
    seed_chat(&fake, "listed", "default", |r| {
        r.cwd = Some("/srv/api".into());
        r.seq = 1;
    });
    seed_chat(&fake, "retired", "default", |r| {
        r.cwd = Some("/srv/api".into());
        r.seq = 5;
        r.retired = true;
        r.title = Some("Calculate price per mail".into());
    });
    seed_chat(&fake, "worktree", "default", |r| {
        r.cwd = Some("/srv/api/wt-fix".into());
        r.seq = 3;
        r.running = true;
    });
    seed_chat(&fake, "elsewhere", "default", |_| {});
    // A sibling folder that only shares the name's start is not the project's.
    seed_chat(&fake, "sibling", "default", |r| r.cwd = Some("/srv/api-old".into()));

    let feed = default_feed(client.sidebar("g1".into(), 50).await.unwrap());
    assert!(ids(&feed).contains(&"listed") && !ids(&feed).contains(&"retired"), "neither feed offers it: {:?}", ids(&feed));
    let tree = client.project_tree("g1".into(), default()).await.unwrap();
    let before = group_sessions_by_project(feed.clone(), tree.clone());
    assert!(before.iter().all(|g| !ids(&g.sessions).contains(&"retired")), "grouping the feed loses it");

    let page = page_of(client.project_sessions("g1".into(), default(), api.id.clone(), None, None).await.unwrap());
    assert_eq!(ids(&page.sessions), ["retired", "worktree", "listed"], "every lane, newest first; not the sibling folder's");
    assert!(!page.has_more && page.next_cursor.is_none());
    let retired = &page.sessions[0];
    assert_eq!(
        (retired.title.as_deref(), retired.profile.as_str(), retired.source.as_deref(), retired.message_count, retired.updated_at),
        (Some("Calculate price per mail"), "default", Some("gui"), 1, Some(2005))
    );
    let running: Vec<&str> = page.sessions.iter().filter(|s| s.running).map(|s| s.session_id.as_str()).collect();
    assert_eq!(running, ["worktree"], "the owner marks a running turn");
    assert!(page.sessions.iter().all(|s| !s.ended), "an own chat is never shown closed");

    // Renamed and active since the page was read: the feed's newer state shows.
    fake.with(|s| {
        let listed = s.sessions.get_mut("listed").unwrap();
        listed.title = Some("Renamed".into());
        listed.seq = 9;
    });
    let feed = default_feed(client.sidebar("g1".into(), 50).await.unwrap());
    let groups = group_project_sessions(feed, tree, HashMap::from([(api.id.clone(), page)]), false);
    let project = groups.iter().find(|g| g.id == api.id).unwrap();
    assert_eq!(ids(&project.sessions), ["listed", "retired", "worktree"]);
    assert_eq!((project.sessions[0].title.as_deref(), project.sessions[0].updated_at), (Some("Renamed"), Some(2009)));
    assert!(groups.iter().filter(|g| g.id != api.id).all(|g| ids(&g.sessions) == ["elsewhere", "sibling"] || g.sessions.is_empty()));

    // Opening it is the usual resume.
    let snapshot = client.resume_session("g1".into(), "retired".into(), default(), false).await.unwrap();
    assert_eq!(snapshot.session_id, "retired");
    assert_eq!(fake.requests("projects.project_sessions"), [json!({"project_id": api.id, "limit": 25, "profile": "default"})]);
    fake.assert_contract();
}

/// "Load older": pages of `limit` chats, each after the previous page's cursor, until the owner
/// says there are no more. A cursor the owner refuses is answered `CursorRefused` (not an older
/// gateway), and the shared list rules read the first page again, sized to what is held.
#[tokio::test]
async fn a_projects_chats_are_read_a_page_at_a_time() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let work = || Some("work".to_owned());
    let api = client.create_project("g1".into(), work(), "API".into(), Some("/srv/api".into()), false).await.unwrap().unwrap();
    for seq in 0..5 {
        seed_chat(&fake, &format!("c{seq}"), "work", |r| {
            r.cwd = Some("/srv/api".into());
            r.seq = seq;
        });
    }
    seed_chat(&fake, "another-profiles", "default", |r| r.cwd = Some("/srv/api".into()));

    let read = |cursor: Option<String>| client.project_sessions("g1".into(), work(), api.id.clone(), cursor, Some(2));
    let first = page_of(read(None).await.unwrap());
    assert_eq!((ids(&first.sessions), first.has_more), (vec!["c4", "c3"], true));
    let second = page_of(read(first.next_cursor.clone()).await.unwrap());
    assert_eq!((ids(&second.sessions), second.has_more), (vec!["c2", "c1"], true));
    let loaded = append_project_sessions(first.clone(), second);
    let third = page_of(read(loaded.next_cursor.clone()).await.unwrap());
    assert_eq!((ids(&third.sessions), third.has_more, third.next_cursor.clone()), (vec!["c0"], false, None));
    let loaded = append_project_sessions(loaded, third);
    assert_eq!((ids(&loaded.sessions), loaded.has_more), (vec!["c4", "c3", "c2", "c1", "c0"], false));

    let sent = fake.requests("projects.project_sessions");
    assert_eq!((sent[0].get("cursor"), &sent[1]["cursor"]), (None, &json!(first.next_cursor)));
    assert!(sent.iter().all(|p| p["profile"] == "work" && p["limit"] == 2), "{sent:?}");

    // A refused cursor, through the list rules every app uses: dropped, the first page read again.
    let mut list = ProjectList { page: Some(first.clone()), ..ProjectList::default() };
    list.page.as_mut().unwrap().next_cursor = Some("not-a-cursor".into());
    let step = project_list_older(list);
    let older = step.read.unwrap();
    let answer = client.project_sessions("g1".into(), work(), api.id.clone(), older.cursor.clone(), older.limit).await.unwrap();
    assert_eq!(answer, ProjectSessionsRead::CursorRefused);
    let step = project_list_answered(step.list, older.generation, Some(answer));
    let again = step.read.expect("the first page read again");
    assert_eq!((again.cursor.clone(), again.limit), (None, Some(25)));
    let answer = client.project_sessions("g1".into(), work(), api.id.clone(), again.cursor, again.limit).await.unwrap();
    let step = project_list_answered(step.list, again.generation, Some(answer));
    assert_eq!(ids(&step.list.page.unwrap().sessions), ["c4", "c3", "c2", "c1", "c0"], "paged again from a fresh first page");
    fake.assert_contract();
}

/// A gateway without `projects.project_sessions`, or one older than its paged mode (it refuses
/// `limit` as an unknown param), answers `None`, and the app groups the feed as it did. That is
/// remembered until an explicit connect, which asks again: the gateway may have been upgraded.
#[tokio::test]
async fn an_older_gateway_falls_back_to_the_feed_until_a_reconnect() {
    for unpaged in [false, true] {
        let mut options = FakeOptions { project_sessions_unpaged: unpaged, ..FakeOptions::default() };
        if !unpaged {
            let unknown = (-32601, "unknown method: projects.project_sessions".to_owned(), json!({"reason": "unknown_method"}));
            options.refuse.insert("projects.project_sessions".into(), unknown);
        }
        let (fake, client, _) = connected(options).await;
        let default = || Some("default".to_owned());
        let api = client.create_project("g1".into(), default(), "API".into(), Some("/srv/api".into()), false).await.unwrap().unwrap();
        seed_chat(&fake, "listed", "default", |r| r.cwd = Some("/srv/api".into()));
        for _ in 0..2 {
            let read = client.project_sessions("g1".into(), default(), api.id.clone(), None, None).await.unwrap();
            assert_eq!(read, ProjectSessionsRead::Unsupported, "unpaged={unpaged}");
        }
        assert_eq!(fake.requests("projects.project_sessions").len(), 1, "unpaged={unpaged}: remembered, asked once");

        let feed = default_feed(client.sidebar("g1".into(), 50).await.unwrap());
        let tree = client.project_tree("g1".into(), default()).await.unwrap();
        let groups = group_project_sessions(feed.clone(), tree.clone(), HashMap::new(), false);
        assert_eq!(groups, group_sessions_by_project(feed, tree), "unpaged={unpaged}: today's grouping");
        assert_eq!(ids(&groups.iter().find(|g| g.id == api.id).unwrap().sessions), ["listed"]);

        fake.with(|s| {
            s.options.refuse.clear();
            s.options.project_sessions_unpaged = false;
        });
        client.disconnect("g1".into());
        client.connect("g1".into()).await.unwrap();
        let page = page_of(client.project_sessions("g1".into(), default(), api.id.clone(), None, None).await.unwrap());
        assert_eq!(ids(&page.sessions), ["listed"], "unpaged={unpaged}: asked again");
        fake.assert_contract();
    }
}

/// Repo discovery: rows without a root are dropped, a zero timestamp is no timestamp, the scan
/// flag and profile reach the owner, and the scan switch is read from the policy.
#[tokio::test]
async fn discovered_repos_are_read_with_their_scan_switch() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let found = client.discover_repos("g1".into(), Some("work".into()), true).await.unwrap();
    assert_eq!(found.scan_enabled, Some(true));
    let roots: Vec<&str> = found.repos.iter().map(|r| r.root.as_str()).collect();
    assert_eq!(roots, ["/w/api", "/w/site"]);
    assert_eq!((found.repos[0].sessions, found.repos[0].last_active), (3, Some(1_700_000_000)));
    assert_eq!(found.repos[1].last_active, None);
    let quiet = client.discover_repos("g1".into(), Some("work".into()), false).await.unwrap();
    assert_eq!(quiet.scan_enabled, Some(false));
    let sent = fake.requests("projects.discover_repos");
    assert_eq!((sent[0]["scan"].clone(), sent[0]["profile"].clone()), (json!(true), json!("work")));
    fake.assert_contract();
}

fn seed_messaging(fake: &FakeGateway) {
    for (sid, source, text) in [("app", "gui", "hello"), ("tg1", "telegram", "from my phone"), ("dc1", "discord", "a thread"),
        ("cli1", "cli", "terminal"), ("cron1", "cron", "nightly"), ("tg-empty", "telegram", "")] {
        fake.add_session(sid, "default");
        fake.with(|s| {
            let row = s.sessions.get_mut(sid).unwrap();
            row.source = source.into();
            if !text.is_empty() {
                row.push_message("user", text);
            }
        });
    }
    // The Discord thread is the newest.
    fake.publish("dc1", "status.update", json!({"kind": "status", "text": "x"}));
}

fn ids(rows: &[hermes_core::SessionSummary]) -> Vec<&str> {
    rows.iter().map(|r| r.session_id.as_str()).collect()
}

/// Messaging-platform conversations (Telegram, Discord, …) leave the profile's own list and come
/// back as their own slice, newest first, as desktop lists them: from the stored socket feed
/// (`session_listing.py:69-87`), plus desktop's REST messaging slice when the credential reads REST
/// (`/api/profiles/sessions` minus cron and the local sources, `sessions.ts:262`). A ticket
/// credential (no REST) still gets them from the socket. Opening one is an ordinary resume with its
/// whole transcript.
#[tokio::test]
async fn messaging_conversations_are_listed_apart_over_rest_and_over_the_socket() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt")), ticketed]);
    client.connect("g1".into()).await.unwrap();
    seed_messaging(&fake);

    let sidebar = client.sidebar("g1".into(), 100).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    assert!(!ids(&default.sessions).contains(&"tg1") && ids(&default.sessions).contains(&"app"), "{:?}", ids(&default.sessions));
    assert_eq!(ids(&default.messaging)[..2], ["dc1", "tg1"], "newest platform conversation first");
    assert!(default.messaging.iter().all(|m| hermes_core::is_messaging_source(m.source.clone())));
    assert_eq!(default.messaging.iter().filter(|m| m.session_id == "tg1").count(), 1, "socket and REST rows merged by id");
    assert_eq!(default.messaging_error, None);
    // One batched sidebar read per listed profile carries the messaging slice (and the flags).
    let slice = http_lines(&fake, "/api/profiles/sessions/sidebar?");
    assert_eq!(slice.len(), 2, "one per listed profile: {slice:?}");
    assert!(http_lines(&fake, "/api/profiles/sessions?").is_empty(), "no per-slice reads beside it");
    let default_slice = slice.iter().find(|l| l.contains("recents_profile=default")).unwrap();
    for part in ["messaging_limit=100", "messaging_exclude=cron%2Cacp%2Ccli%2Ccodex%2Cdesktop%2Cgateway%2Ckanban%2Clocal%2Coneshot%2Ctui"] {
        assert!(default_slice.contains(part), "{part} in {default_slice}");
    }
    assert!(!ids(&default.messaging).contains(&"tg-empty"), "the REST slice skips empty conversations (min_messages=1)");

    // A ticket gateway reads no REST: the stored socket feed alone, and no REST request leaves.
    client.connect("t1".into()).await.unwrap();
    let before = fake.with(|s| s.http.iter().filter(|(l, _)| l.contains("/api/profiles/sessions")).count());
    let socket = client.sidebar("t1".into(), 100).await.unwrap();
    let default = socket.iter().find(|p| p.profile.name == "default").unwrap();
    assert!(ids(&default.messaging).contains(&"tg1") && ids(&default.messaging).contains(&"dc1"));
    assert!(!ids(&default.sessions).contains(&"dc1"));
    assert_eq!(fake.with(|s| s.http.iter().filter(|(l, _)| l.contains("/api/profiles/sessions")).count()), before);

    // Opening one is an ordinary resume with its history; it can be written to like any other.
    let opened = client.resume_session("t1".into(), "tg1".into(), Some("default".into()), true).await.unwrap();
    assert_eq!(opened.messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["from my phone"]);
    client.submit_prompt("t1".into(), "tg1".into(), Some("default".into()), "and from the Mac".into(), vec![]).await.unwrap();
    fake.assert_contract();
}

/// A compressed Telegram chat: the socket names it by its lineage root, REST by its newest segment
/// with `_lineage_root_id`. It is one row, named by the root, in both cases.
#[tokio::test]
async fn a_compressed_messaging_conversation_is_listed_once_under_its_root() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_messaging(&fake);
    fake.with(|s| s.sessions.get_mut("tg1").unwrap().rest_tip = Some("tg1-seg3".into()));
    let sidebar = client.sidebar("g1".into(), 100).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    assert_eq!(ids(&default.messaging), vec!["dc1", "tg1"], "not listed twice");

    // REST alone (no native socket feed): the segment row is still named by its root.
    let (fake, client, _) = connected(FakeOptions { not_native_reader: true, ..FakeOptions::default() }).await;
    seed_messaging(&fake);
    fake.with(|s| s.sessions.get_mut("tg1").unwrap().rest_tip = Some("tg1-seg3".into()));
    let sidebar = client.sidebar("g1".into(), 100).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    assert_eq!(ids(&default.messaging), vec!["dc1", "tg1"]);
    assert_eq!(default.messaging[1].lineage_root_id.as_deref(), Some("tg1"));
    fake.assert_contract();
}

/// A credential the stored feed does not serve (not a native reader, `session_listing.py:60`)
/// still lists messaging conversations through the REST slice.
#[tokio::test]
async fn the_rest_slice_lists_messaging_conversations_the_socket_feed_does_not_offer() {
    let (fake, client, _) = connected(FakeOptions { not_native_reader: true, ..FakeOptions::default() }).await;
    seed_messaging(&fake);
    let sidebar = client.sidebar("g1".into(), 100).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    assert!(default.sessions.is_empty());
    assert_eq!(ids(&default.messaging), vec!["dc1", "tg1"]);
    assert_eq!(default.messaging[0].preview.as_deref(), Some("a thread"));
    assert_eq!(default.messaging[0].source.as_deref(), Some("discord"));
    fake.assert_contract();
}

/// A Telegram forum topic's name lives in Hermes's own settings (`platforms.telegram.extra.group_topics`,
/// the only place the gateway names a group topic from): the app reads it with `GET /api/config` and
/// saves one by sending the whole list back, so the other settings and a topic's skill binding stay.
#[tokio::test]
async fn a_topic_name_is_saved_in_the_gateways_settings_and_read_back() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let profile = || Some("default".to_string());
    fake.with(|s| s.config = json!({"model": "m", "platforms": {"telegram": {"extra": {"drop_pending_on_cold_boot": true,
        "group_topics": [{"chat_id": -1001, "topics": [{"thread_id": 5, "skill": "software-development"}]}]}}}}));
    assert!(client.topic_names("g1".into(), profile()).await.unwrap().is_empty());

    let names = client.set_topic_name("g1".into(), profile(), "-1001".into(), "5".into(), "Engineering".into()).await.unwrap();
    let engineering = hermes_core::TopicName { chat_id: "-1001".into(), thread_id: "5".into(), name: "Engineering".into() };
    assert_eq!(names, vec![engineering]);
    assert_eq!(client.topic_names("g1".into(), profile()).await.unwrap(), names);
    let saved = fake.with(|s| s.config.clone());
    assert_eq!((saved["model"].clone(), saved["platforms"]["telegram"]["extra"]["drop_pending_on_cold_boot"].clone()), (json!("m"), json!(true)));
    assert_eq!(saved["platforms"]["telegram"]["extra"]["group_topics"][0]["topics"][0],
        json!({"thread_id": 5, "skill": "software-development", "name": "Engineering"}));
    let put = fake.with(|s| s.http_bodies.iter().find(|(line, _)| line.starts_with("PUT /api/config")).map(|(_, b)| b.clone())).unwrap();
    assert_eq!(put["config"].as_object().map(|c| c.keys().cloned().collect::<Vec<_>>()), Some(vec!["platforms".to_owned()]), "only the topic list is sent");
}

/// Cron Jobs lists the profile's jobs from `GET /api/cron/jobs` and a job's runs from
/// `GET /api/cron/jobs/{id}/runs`, naming the profile (a native grant answers neither otherwise).
#[tokio::test]
async fn a_profiles_cron_jobs_and_a_jobs_runs_are_read_with_its_name() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| {
        s.cron_jobs = json!([
            {"id": "a1", "name": "Price watch", "deliver": "telegram:-1003:1678", "no_agent": true},
            {"id": "b2", "name": "Morning", "deliver": "origin", "origin": {"platform": "telegram", "chat_id": "163", "thread_id": null}},
            {"id": "c3", "name": "Quiet", "deliver": "local"},
        ]);
        s.cron_runs.insert("a1".into(), json!([
            {"id": "cron_output:a1:2026-11-12_00-01-19", "source": "cron_output", "preview": "BTC 1.2%", "started_at": 90.0},
            {"id": "cron_output:a1:2026-11-11_00-01-19", "source": "cron_output", "preview": "BTC 0.4%", "started_at": 80.0},
        ]));
    });
    let jobs = client.cron_jobs("g1".into(), "default".into()).await.unwrap();
    assert_eq!(jobs.iter().map(|j| (j.id.as_str(), j.deliveries.len(), j.script_only)).collect::<Vec<_>>(),
               vec![("a1", 1, true), ("b2", 1, false), ("c3", 0, false)]);
    let runs = client.cron_job_runs("g1".into(), "default".into(), "a1".into(), 1).await.unwrap();
    assert_eq!(runs.iter().map(|r| (r.session_id.clone(), r.preview.clone())).collect::<Vec<_>>(), vec![(None, Some("BTC 1.2%".into()))]);
    let asked = fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).filter(|l| l.contains("/api/cron/jobs")).collect::<Vec<_>>());
    assert!(asked.len() == 2 && asked.iter().all(|l| l.contains("profile=default")) && asked[1].contains("/a1/runs?") && asked[1].contains("limit=1"), "{asked:?}");
}

/// The sidebar's job actions, as desktop's: pause and resume answer the job, run now answers it
/// once the run is over, delete answers nothing; each names the profile.
#[tokio::test]
async fn a_cron_job_can_be_paused_resumed_run_and_deleted() {
    use hermes_core::CronJobAction::*;
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| s.cron_jobs = json!([{"id": "a1", "name": "Price watch", "state": "scheduled", "deliver": "local"}]));
    let act = |action| client.cron_job_action("g1".into(), "default".into(), "a1".into(), action);
    assert_eq!(act(Pause).await.unwrap().map(|j| j.state), Some("paused".into()));
    assert_eq!(act(Resume).await.unwrap().map(|j| j.state), Some("scheduled".into()));
    assert_eq!(act(RunNow).await.unwrap().and_then(|j| j.last_run_at), Some("2026-11-12T01:00:00+00:00".into()));
    assert_eq!(act(Delete).await.unwrap(), None);
    assert!(client.cron_jobs("g1".into(), "default".into()).await.unwrap().is_empty());
    assert!(matches!(act(Pause).await, Err(HermesError::Rpc { code: 404, .. })));
    let asked = fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).filter(|l| l.contains("/api/cron/jobs/a1")).collect::<Vec<_>>());
    assert!(asked[..4].iter().zip(["POST /api/cron/jobs/a1/pause?", "POST /api/cron/jobs/a1/resume?", "POST /api/cron/jobs/a1/trigger?", "DELETE /api/cron/jobs/a1?"])
        .all(|(line, start)| line.starts_with(start) && line.contains("profile=default")), "{asked:?}");
}

fn seed_chat(fake: &FakeGateway, sid: &str, profile: &str, apply: impl FnOnce(&mut support::fake::FakeSession)) {
    fake.add_session(sid, profile);
    fake.with(|s| {
        let row = s.sessions.get_mut(sid).unwrap();
        row.push_message("user", &format!("hello from {sid}"));
        apply(row);
    });
}

fn http_lines(fake: &FakeGateway, needle: &str) -> Vec<String> {
    fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).filter(|l| l.contains(needle)).collect())
}

/// The REST half of the sidebar is one batched read per profile (desktop `api/sessions.ts:313-354`,
/// route `profiles.py:453-582`); a backend without it (404) gets desktop's per-slice reads, and is
/// not asked again. A profile whose store fails is a failure (its socket rows stay), never an empty
/// list; Archived Chats says so too (`profiles.py:203-225,448`).
#[tokio::test]
async fn the_sidebar_reads_the_batched_route_falls_back_on_older_backends_and_reports_failed_stores() {
    for legacy in [false, true] {
        let (fake, client, _) = connected(FakeOptions { no_sidebar_route: legacy, ..FakeOptions::default() }).await;
        seed_chat(&fake, "s1", "default", |r| r.pinned = true);
        seed_chat(&fake, "tg1", "default", |r| r.source = "telegram".into());
        for _ in 0..2 {
            let sidebar = client.sidebar("g1".into(), 10).await.unwrap();
            let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
            assert!(default.sessions.iter().any(|r| r.session_id == "s1" && r.pinned), "legacy={legacy}");
            assert_eq!(ids(&default.messaging), ["tg1"], "legacy={legacy}");
        }
        let batched = http_lines(&fake, "/api/profiles/sessions/sidebar?").len();
        let per_slice = http_lines(&fake, "/api/profiles/sessions?").len();
        if legacy {
            assert_eq!(batched, 1, "a 404 is remembered: asked once");
            assert_eq!(per_slice, 2 * 2 * 2, "two slices × two profiles × two refreshes, after the first probe");
            assert!(http_lines(&fake, "exclude_sources=acp").iter().all(|l| l.contains("min_messages=1") && l.contains("archived=exclude")));
        } else {
            assert_eq!((batched, per_slice), (4, 0));
        }

        fake.with(|s| s.profile_errors.insert("default".into(), "database disk image is malformed".into()));
        // Later than the route's 5 s answer cache.
        fake.expire_sidebar_cache();
        let sidebar = client.sidebar("g1".into(), 10).await.unwrap();
        let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
        let why = default.messaging_error.clone().unwrap_or_default();
        assert!(why.contains("default") && why.contains("could not be read"), "legacy={legacy}: {why}");
        assert!(default.sessions.iter().any(|r| r.session_id == "s1" && !r.pinned), "the socket rows stay, unflagged");
        let err = client.archived_sessions("g1".into(), "default".into()).await.unwrap_err();
        assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("malformed")), "{err:?}");
        assert!(client.archived_sessions("g1".into(), "work".into()).await.unwrap().is_empty(), "another profile still reads");
        fake.assert_contract();
    }
}

/// Scheduled and webhook runs that ended in a silence marker (`[SILENT]`) are left out of the
/// lists, as the Hermes Mobile connector names them (`GET …/sessions/silent`); a chat the user
/// had is never hidden, even if named. Without the plugin (404) nothing is hidden, and the route
/// is not asked again.
#[tokio::test]
async fn silent_cron_and_webhook_runs_are_left_out_of_the_lists() {
    for installed in [true, false] {
        let (fake, client, _) = connected(FakeOptions::default()).await;
        seed_chat(&fake, "chat", "default", |_| {});
        seed_chat(&fake, "chat-named", "default", |_| {});
        seed_chat(&fake, "cron-quiet", "default", |r| r.source = "cron".into());
        seed_chat(&fake, "cron-said", "default", |r| r.source = "cron".into());
        seed_chat(&fake, "hook-quiet", "default", |r| r.source = "webhook".into());
        seed_chat(&fake, "hook-said", "default", |r| r.source = "webhook".into());
        if installed {
            fake.with(|s| s.silent_runs = Some(["cron-quiet", "hook-quiet", "chat-named"].map(String::from).into()));
        }
        for _ in 0..2 {
            let sidebar = client.sidebar("g1".into(), 50).await.unwrap();
            let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
            let mut shown: Vec<&str> = ids(&default.sessions);
            shown.extend(ids(&default.messaging));
            for id in ["chat", "chat-named", "cron-said", "hook-said"] {
                assert!(shown.contains(&id), "installed={installed}: {id} listed in {shown:?}");
            }
            for id in ["cron-quiet", "hook-quiet"] {
                assert_eq!(shown.contains(&id), !installed, "installed={installed}: {id} in {shown:?}");
            }
        }
        let asked = http_lines(&fake, "/api/plugins/hermes-mobile-app-connector/sessions/silent?profile=default").len();
        assert_eq!(asked, if installed { 2 } else { 1 }, "installed={installed}: a 404 is remembered");
        fake.assert_contract();
    }
}

/// The "no batched route" memo is about one backend: an explicit connect (edited settings, a
/// Reconnect after an upgrade) probes again (desktop `api/sessions.ts:245-249`; review P3-5).
#[tokio::test]
async fn a_reconnect_probes_the_batched_sidebar_route_again() {
    let (fake, client, _) = connected(FakeOptions { no_sidebar_route: true, ..FakeOptions::default() }).await;
    seed_chat(&fake, "s1", "default", |_| {});
    client.sidebar("g1".into(), 10).await.unwrap();
    client.sidebar("g1".into(), 10).await.unwrap();
    assert_eq!(http_lines(&fake, "/api/profiles/sessions/sidebar?").len(), 1, "remembered");
    // The gateway was upgraded; the user reconnects.
    fake.with(|s| s.options.no_sidebar_route = false);
    client.disconnect("g1".into());
    client.connect("g1".into()).await.unwrap();
    let before = http_lines(&fake, "/api/profiles/sessions?").len();
    client.sidebar("g1".into(), 10).await.unwrap();
    assert_eq!(http_lines(&fake, "/api/profiles/sessions/sidebar?").len(), 3, "probed again: one per profile");
    assert_eq!(http_lines(&fake, "/api/profiles/sessions?").len(), before, "no per-slice reads now");
    fake.assert_contract();
}

/// Pins and unread marks (desktop `api/sessions.ts:430-435`): only REST rows carry them, so the
/// sidebar reads them from the batched route's recents slice (`use-session-list-actions.ts:67-75`), lists
/// a pinned row the socket feed's limit cut off (the route back-fills pins past its window,
/// `profiles.py:189-195`), and writes them with the fenced `PATCH`. A ticket gateway has no REST,
/// and desktop no socket path: refused before anything is sent.
#[tokio::test]
async fn pins_and_unread_marks_ride_rest_rows_and_are_written_behind_the_fence() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), Some("tkt")), ticketed]);
    client.connect("g1".into()).await.unwrap();
    seed_chat(&fake, "old-pin", "default", |r| r.pinned = true);
    seed_chat(&fake, "s1", "default", |_| {});
    seed_chat(&fake, "s2", "default", |r| r.unread = true);
    seed_chat(&fake, "tg1", "default", |r| {
        r.source = "telegram".into();
        r.pinned = true;
    });
    // `old-pin` is the least recently active: a two-row sidebar's socket feed leaves it out.
    for sid in ["s1", "s2", "tg1"] {
        fake.publish(sid, "status.update", json!({"kind": "status", "text": "x"}));
    }

    let sidebar = client.sidebar("g1".into(), 2).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    let row = |id: &str| default.sessions.iter().find(|r| r.session_id == id).cloned();
    assert_eq!(row("s2").map(|r| (r.pinned, r.unread)), Some((false, true)), "{:?}", default.sessions);
    assert_eq!(row("old-pin").map(|r| r.pinned), Some(true), "a pinned row past the feed's limit is still listed");
    assert!(default.messaging.iter().any(|m| m.session_id == "tg1" && m.pinned), "messaging rows carry their pin too");
    let recents = http_lines(&fake, "/api/profiles/sessions/sidebar?");
    let line = recents.iter().find(|l| l.contains("recents_profile=default")).unwrap();
    for part in ["recents_limit=2", "recents_exclude=acp%2Ccron%2Ckanban%2Coneshot%2Csubagent%2Ctool%2Ctelegram"] {
        assert!(line.contains(part), "{part} in {line}");
    }

    client.set_session_pinned("g1".into(), "s1".into(), Some("default".into()), true).await.unwrap();
    client.set_session_unread("g1".into(), "s1".into(), Some("default".into()), true).await.unwrap();
    client.set_session_unread("g1".into(), "s2".into(), Some("default".into()), false).await.unwrap();
    let edits = rest_edits(&fake);
    let patches: Vec<&Value> = edits.iter().filter(|(l, _)| l.starts_with("PATCH /api/sessions/")).map(|(_, b)| b).collect();
    assert_eq!(patches.len(), 3);
    assert_eq!((patches[0]["pinned"].clone(), patches[0].get("unread")), (json!(true), None));
    assert_eq!((patches[1]["unread"].clone(), patches[2]["unread"].clone()), (json!(true), json!(false)));
    assert!(patches.iter().all(|b| b["request_id"].as_str().map(str::len) == Some(36) && b["profile"] == "default" && b["expected_revision"].is_i64()));
    assert!(edits.iter().filter(|(l, _)| l.contains("/mutation-snapshot")).count() >= 3, "each write is fenced");
    let sidebar = client.sidebar("g1".into(), 10).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    let s1 = default.sessions.iter().find(|r| r.session_id == "s1").unwrap();
    let s2 = default.sessions.iter().find(|r| r.session_id == "s2").unwrap();
    assert_eq!((s1.pinned, s1.unread, s2.unread), (true, true, false));

    client.connect("t1".into()).await.unwrap();
    let before = fake.with(|s| s.http.len());
    let err = client.set_session_pinned("t1".into(), "s1".into(), Some("default".into()), false).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    assert_eq!(fake.with(|s| s.http.len()), before, "no request left for a ticket gateway");
    assert!(mutations(&fake).is_empty(), "and nothing over the socket either");
    fake.assert_contract();
}

/// Archived Chats (desktop Settings → Sessions, `store/sidebar-archive.ts:38-72`): every archived
/// row of a profile, 500 a page until a page brings nothing new; the pinned live rows the route
/// back-fills (`profiles.py:438-443`) are not archived chats. Restore and Delete are the ordinary
/// fenced edits.
#[tokio::test]
async fn archived_chats_are_listed_per_profile_and_restored_or_deleted() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    for i in 0..501 {
        seed_chat(&fake, &format!("a{i:03}"), "default", |r| r.archived = true);
    }
    seed_chat(&fake, "pinned-live", "default", |r| r.pinned = true);
    seed_chat(&fake, "w1", "work", |r| r.archived = true);

    let rows = client.archived_sessions("g1".into(), "default".into()).await.unwrap();
    assert_eq!(rows.len(), 501);
    assert!(rows.iter().all(|r| r.archived && r.profile == "default"), "only archived rows of the profile asked");
    assert!(!rows.iter().any(|r| r.session_id == "pinned-live"));
    let pages = http_lines(&fake, "archived=only");
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert!(pages[0].contains("offset=0") && pages[1].contains("offset=500"));
    assert!(pages.iter().all(|l| l.contains("limit=500") && l.contains("profile=default") && l.contains("min_messages=0")));
    let work = client.archived_sessions("g1".into(), "work".into()).await.unwrap();
    assert_eq!(ids(&work), ["w1"]);

    client.set_session_archived("g1".into(), "w1".into(), Some("work".into()), false).await.unwrap();
    assert!(client.archived_sessions("g1".into(), "work".into()).await.unwrap().is_empty(), "restored");
    client.delete_session("g1".into(), "a000".into(), Some("default".into())).await.unwrap();
    assert!(!fake.with(|s| s.sessions.contains_key("a000")));
    fake.assert_contract();
}

/// Export as desktop's "Export" (`lib/session-export.ts:29-58`, `getAllSessionMessages`
/// `api/sessions.ts:671-716`): every stored message, oldest first, 500 a page with compacted rows,
/// in desktop's JSON wrapper and file name.
#[tokio::test]
async fn a_session_exports_as_desktops_json_from_every_message_page() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("20261112_abcdef99", "work");
    fake.with(|s| {
        let row = s.sessions.get_mut("20261112_abcdef99").unwrap();
        for i in 0..501 {
            row.push_message(if i % 2 == 0 { "user" } else { "assistant" }, &format!("m{i}"));
        }
    });
    let export = client
        .export_session("g1".into(), "20261112_abcdef99".into(), Some("work".into()), Some("Release Notes: v2".into()))
        .await
        .unwrap();
    assert_eq!(export.filename, "release-notes-v2-20261112.json");
    assert!(export.json.contains("\n  \"messages\": ["), "pretty-printed with two spaces");
    let v: Value = serde_json::from_str(&export.json).unwrap();
    assert_eq!(
        (v["session_id"].clone(), v["title"].clone(), v["session"].clone(), v["message_count"].clone()),
        (json!("20261112_abcdef99"), json!("Release Notes: v2"), Value::Null, json!(501))
    );
    assert_eq!((v["messages"][0]["content"].clone(), v["messages"][500]["content"].clone()), (json!("m0"), json!("m500")));
    let at = v["exported_at"].as_str().unwrap();
    assert!(at.len() == 24 && at.ends_with('Z') && at.as_bytes()[10] == b'T', "{at}");
    let pages = http_lines(&fake, "/messages?");
    assert_eq!(pages.len(), 2, "{pages:?}");
    for part in ["profile=work", "limit=500", "order=oldest", "include_compacted=true"] {
        assert!(pages.iter().all(|l| l.contains(part)), "{part}: {pages:?}");
    }
    assert!(pages[1].contains("offset=500"));
    // An unknown session is the route's 404 (`sessions.py:774-776`), not an empty export.
    let err = client.export_session("g1".into(), "gone".into(), Some("work".into()), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Rpc { code: 404, .. }), "{err:?}");
}

/// `ended` comes only from the REST merge; when a subsequent REST sidebar read fails, keep the
/// last confirmed `ended = true` state so a closed messaging chat does not reopen its composer.
#[tokio::test]
async fn sidebar_preserves_ended_flag_across_transient_rest_failure() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_chat(&fake, "tg-closed", "default", |r| {
        r.source = "telegram".into();
        r.ended_at = Some(1_700_000_000.5);
    });

    // Initial sidebar read sees `ended = true` from REST.
    let first = client.sidebar("g1".into(), 10).await.unwrap();
    let default = first.iter().find(|p| p.profile.name == "default").unwrap();
    assert!(default.messaging_error.is_none());
    assert!(
        default.messaging.iter().any(|m| m.session_id == "tg-closed" && m.ended),
        "expected ended=true on initial REST read: {:?}",
        default.messaging
    );

    // REST sidebar read fails; socket feed omits `ended`, so core must preserve `ended = true`.
    fake.with(|s| s.profile_errors.insert("default".into(), "rest read failed".into()));
    fake.expire_sidebar_cache();
    let degraded = client.sidebar("g1".into(), 10).await.unwrap();
    let default = degraded.iter().find(|p| p.profile.name == "default").unwrap();
    assert!(default.messaging_error.is_some());
    assert!(
        default.messaging.iter().any(|m| m.session_id == "tg-closed" && m.ended),
        "expected ended=true preserved across REST failure: {:?}",
        default.messaging
    );

    // Once REST recovers and reports `ended = false`, the cached ended flag clears.
    fake.with(|s| {
        s.profile_errors.remove("default");
        s.sessions.get_mut("tg-closed").unwrap().ended_at = None;
    });
    fake.expire_sidebar_cache();
    let recovered = client.sidebar("g1".into(), 10).await.unwrap();
    let default = recovered.iter().find(|p| p.profile.name == "default").unwrap();
    assert!(default.messaging_error.is_none());
    assert!(
        default.messaging.iter().any(|m| m.session_id == "tg-closed" && !m.ended),
        "expected ended=false once REST confirms reopened: {:?}",
        default.messaging
    );
    fake.assert_contract();
}
