//! The canonical wire end to end against a fake session authority: attach-before-control,
//! prompts, fences, replay across reconnects, concurrent sessions and gateways. Every test
//! ends by checking that every frame the core sent validates against the vendored contract.

mod support;

use std::collections::HashMap;

use hermes_core::{ConnectionStatus, CreateSessionOptions, HermesError, PromptAttachment, SessionEvent};
use serde_json::json;
use support::{client_with, connected, eventually, gateway, FakeGateway, FakeOptions, Heard};

fn is_approval(e: &SessionEvent, id: &str) -> bool {
    matches!(e, SessionEvent::ApprovalRequested { prompt } if prompt.prompt_id == id)
}

#[tokio::test]
async fn control_waits_for_attach_and_carries_the_execution_generation() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");

    // No explicit resume: the core attaches before the first control.
    let receipt = client.submit_prompt("g1".into(), "s1".into(), None, "deploy the site".into(), vec![]).await.unwrap();
    assert_eq!(receipt.status, "started");
    assert_eq!(fake.methods(), vec!["client.capabilities", "session.resume", "prompt.submit"]);
    let resume = &fake.requests("session.resume")[0];
    assert_eq!((resume["defer_history"].clone(), resume["omit_messages"].clone()), (json!(true), json!(true)));

    let submit = &fake.requests("prompt.submit")[0];
    assert_eq!(submit["text"], "deploy the site", "no [Name] prefix: the text is verbatim");
    assert_eq!(submit["turn_author"], json!({"name": "Ana"}), "turn_author is the canonical object");
    assert_eq!(submit["submission_id"].as_str().map(str::len), Some(36));
    assert_eq!(receipt.submission_id, submit["submission_id"].as_str().unwrap());

    // The turn's frames carry its generation; Stop presents it.
    fake.publish("s1", "message.start", json!({}));
    recorder.wait("message.start", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::MessageStart { .. })))).await;
    client.interrupt("g1".into(), "s1".into(), None).await.unwrap();
    assert_eq!(fake.requests("session.interrupt")[0], json!({"session_id": "s1", "execution_generation": 2}));
    assert_eq!(fake.requests("session.resume").len(), 1, "already attached on this socket");

    // A generation the owner moved past is refused, typed.
    fake.with(|s| s.sessions.get_mut("s1").unwrap().generation = 9);
    let err = client.interrupt("g1".into(), "s1".into(), None).await.unwrap_err();
    assert!(matches!(&err, HermesError::Refused { reason, .. } if reason == "stale_generation"), "{err:?}");
    // The refusal named the owner's generation: the next Stop presents it.
    client.interrupt("g1".into(), "s1".into(), None).await.unwrap();
    assert_eq!(fake.requests("session.interrupt").last().unwrap()["execution_generation"], 9);
    fake.assert_contract();
}

#[tokio::test]
async fn approvals_and_clarifies_are_prompt_events_answered_with_responds() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    fake.raise_approval("s1", "p1", "rm -rf build");
    recorder.wait("approval", |h| h.iter().any(|x| matches!(x, Heard::Session(_, s, e) if s == "s1" && is_approval(e, "p1")))).await;
    let Some(SessionEvent::ApprovalRequested { prompt }) = recorder.session("g1", "s1").into_iter().find(|e| is_approval(e, "p1")) else { panic!() };
    assert_eq!((prompt.command.as_str(), prompt.execution_generation, prompt.replayed), ("rm -rf build", Some(1), false));
    assert_eq!(prompt.choices, vec!["once", "deny", "session", "always"]);

    let status = client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), Some(1)).await.unwrap();
    assert_eq!(status, "resolved");
    assert_eq!(fake.requests("approval.respond")[0], json!({"session_id": "s1", "execution_generation": 1, "prompt_id": "p1", "choice": "once"}));
    recorder.wait("settled", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::PromptSettled { prompt_id }) if prompt_id == "p1"))).await;

    // A single canonical clarify: one question keyed by its prompt id.
    fake.raise_clarify("s1", "c1", "Which env?", &["dev", "prod"]);
    recorder.wait("clarify", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ClarifyRequested { .. })))).await;
    let clarify = recorder.session("g1", "s1").into_iter().find_map(|e| match e {
        SessionEvent::ClarifyRequested { prompt } => Some(prompt),
        _ => None,
    });
    let clarify = clarify.unwrap();
    assert!(!clarify.batch);
    assert_eq!((clarify.questions[0].qid.as_str(), clarify.questions[0].choices.clone()), ("c1", vec!["dev".to_owned(), "prod".to_owned()]));
    client.respond_clarify("g1".into(), "s1".into(), "c1".into(), Some(HashMap::from([("c1".into(), "prod".into())]))).await.unwrap();
    assert_eq!(fake.requests("clarify.respond")[0], json!({"session_id": "s1", "execution_generation": 1, "prompt_id": "c1", "answer": "prod"}));

    // Per-question lock on a single canonical question is that prompt's respond.
    fake.raise_clarify("s1", "c2", "Why?", &[]);
    recorder.wait("c2", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ClarifyRequested { prompt }) if prompt.request_id == "c2"))).await;
    client.lock_clarify_answer("g1".into(), "c2".into(), "c2".into(), "because".into()).await.unwrap();
    assert_eq!(fake.requests("clarify.respond")[1]["answer"], "because");
    assert!(fake.requests("clarify.lock").is_empty());

    // A batch (server request): lock answers one by one, then finish with the JSON-RPC response.
    fake.send_server_request("srv-9", "clarify", json!({"session_id": "s1", "questions": [
        {"qid": "a", "question": "Name?"}, {"qid": "b", "question": "Pick", "choices": ["x", "y"], "multi_select": true}]}));
    recorder.wait("batch", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ClarifyRequested { prompt }) if prompt.batch))).await;
    client.lock_clarify_answer("g1".into(), "srv-9".into(), "a".into(), "Bo".into()).await.unwrap();
    assert_eq!(fake.requests("clarify.lock")[0], json!({"request_id": "srv-9", "question_id": "a", "answer": "Bo"}));
    let answers = HashMap::from([("a".to_owned(), "Bo".to_owned()), ("b".to_owned(), "x, y".to_owned())]);
    client.respond_clarify("g1".into(), "s1".into(), "srv-9".into(), Some(answers)).await.unwrap();
    let response = eventually(|| fake.responses().into_iter().find(|r| r["id"] == "srv-9")).await.unwrap();
    assert_eq!(response["result"]["outcome"], "submitted");
    assert_eq!(response["result"]["answers"]["b"], "x, y");

    // A stale prompt is refused before the wire.
    let err = client.respond_approval("g1".into(), "s1".into(), "nope".into(), "once".into(), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    fake.assert_contract();
}

#[tokio::test]
async fn clarify_batch_is_declared_only_to_owners_that_advertise_it() {
    for advertised in [true, false] {
        let (fake, client, _) = connected(FakeOptions { clarify_batch: advertised, ..FakeOptions::default() }).await;
        fake.add_session("s1", "default");
        client.submit_prompt("g1".into(), "s1".into(), None, "one".into(), vec![]).await.unwrap();
        let submit = &fake.requests("prompt.submit")[0];
        assert_eq!(submit.get("clarify_batch").cloned(), advertised.then_some(json!(true)));
        fake.assert_contract();
    }
}

#[tokio::test]
async fn a_dropped_socket_reconnects_and_replays_without_losing_or_duplicating_tokens() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    client.submit_prompt("g1".into(), "s1".into(), None, "go".into(), vec![]).await.unwrap();
    fake.publish("s1", "message.start", json!({}));
    fake.publish("s1", "message.delta", json!({"text": "Hel"}));
    fake.publish("s1", "message.delta", json!({"text": "lo"}));
    recorder.wait("first tokens", |_| recorder.text("g1", "s1") == "Hello").await;

    // The socket drops mid-turn; the turn keeps streaming into the owner's ring meanwhile.
    fake.with(|s| {
        s.drop_connection();
        s.publish("s1", "message.delta", json!({"text": " wor"}));
        s.publish("s1", "message.delta", json!({"text": "ld"}));
    });

    eventually(|| (fake.connections() == 2 && fake.is_subscribed("s1")).then_some(())).await.expect("redialled and re-attached");
    fake.publish("s1", "message.delta", json!({"text": "!"}));
    fake.publish("s1", "message.complete", json!({"text": "Hello world!", "status": "complete"}));
    recorder
        .wait("turn end", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::MessageComplete { .. }))))
        .await;
    assert_eq!(recorder.text("g1", "s1"), "Hello world!", "every token exactly once, in order");

    let since = fake.requests("session.events.since");
    assert_eq!(since.len(), 1);
    assert_eq!((since[0]["session_id"].clone(), since[0]["replay_epoch"].clone()), (json!("s1"), json!("ep-s1")));
    // Re-attach first (subscribing the new socket), then replay from the old cursor.
    let methods = fake.methods();
    let replay_at = methods.iter().position(|m| m == "session.events.since").unwrap();
    let reattach_at = methods.iter().rposition(|m| m == "session.resume").unwrap();
    assert!(reattach_at < replay_at, "{methods:?}");
    let states = recorder.states("g1");
    assert!(states.iter().any(|s| matches!(s, ConnectionStatus::Reconnecting { .. })), "{states:?}");
    assert_eq!(states.last(), Some(&ConnectionStatus::Connected));
    fake.assert_contract();
}

#[tokio::test]
async fn an_approval_raised_while_disconnected_reappears_and_can_be_answered() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.with(|s| {
        s.drop_connection();
        s.raise_approval("s1", "p9", "git push --force");
    });

    recorder.wait("re-delivered approval", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, e) if is_approval(e, "p9")))).await;
    let deliveries = recorder.session("g1", "s1").into_iter().filter(|e| is_approval(e, "p9")).count();
    assert_eq!(deliveries, 1, "replay and snapshot describe one card");
    let Some(SessionEvent::ApprovalRequested { prompt }) = recorder.session("g1", "s1").into_iter().find(|e| is_approval(e, "p9")) else { panic!() };
    assert!(prompt.replayed);
    eventually(|| fake.is_subscribed("s1").then_some(())).await.unwrap();
    client.respond_approval("g1".into(), "s1".into(), "p9".into(), "deny".into(), Some(1)).await.unwrap();
    assert_eq!(fake.requests("approval.respond")[0]["choice"], "deny");
    fake.assert_contract();
}

#[tokio::test]
async fn a_lost_replay_window_reports_a_gap() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;
    // The owner restarted the session's numbering while we were away.
    fake.drop_connection();
    fake.with(|s| {
        let session = s.sessions.get_mut("s1").unwrap();
        session.epoch = "ep-new".into();
        session.ring.clear();
        session.seq = 0;
    });
    recorder.wait("gap", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ReplayGap)))).await;
    fake.assert_contract();
}

fn heard_gap(recorder: &support::Recorder, sid: &str) -> bool {
    recorder.session("g1", sid).iter().any(|e| matches!(e, SessionEvent::ReplayGap))
}

#[tokio::test]
async fn a_failed_replay_reports_a_gap_instead_of_skipping_the_missed_window() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;
    // The owner cannot answer the replay (a transient failure, not a missing session), and `b`
    // was published while the socket was down.
    fake.with(|s| {
        s.options.refuse.insert("session.events.since".into(), (-32603, "internal error".into(), json!({})));
        s.drop_connection();
        s.publish("s1", "message.delta", json!({"text": "b"}));
    });
    eventually(|| (fake.connections() == 2 && !fake.requests("session.events.since").is_empty()).then_some(()))
        .await
        .expect("redialled and asked for the replay");
    fake.publish("s1", "message.delta", json!({"text": "c"}));
    recorder.wait("c", |_| recorder.text("g1", "s1").ends_with('c')).await;
    assert!(!recorder.text("g1", "s1").contains('b'), "the window was never replayed");
    assert!(heard_gap(&recorder, "s1"), "an unproven window is a gap, so the app reloads instead of skipping `b`");
    fake.assert_contract();
}

#[tokio::test]
async fn a_failed_re_attach_reports_a_gap() {
    // The app's own resume succeeds; the reconnect's re-attach is refused (not `not_found`).
    let mut options = FakeOptions::default();
    options.refuse_from.insert("session.resume".into(), (1, (-32603, "internal error".into(), json!({}))));
    let (fake, client, recorder) = connected(options).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;
    fake.drop_connection();
    eventually(|| (fake.connections() == 2 && fake.requests("session.resume").len() == 2).then_some(()))
        .await
        .expect("redialled and tried to re-attach");
    // Not attached on the new socket, nothing live arrives for it: the app must re-resume.
    recorder.wait("gap", |_| heard_gap(&recorder, "s1")).await;
    assert!(!fake.is_subscribed("s1"));
    // The app's reload fails too. The next connection must signal the outstanding loss again.
    assert!(client.resume_session("g1".into(), "s1".into(), None, true).await.is_err());
    fake.drop_connection();
    eventually(|| (fake.connections() == 3 && fake.requests("session.resume").len() == 4).then_some(()))
        .await
        .expect("redialled and tried to re-attach again");
    recorder.wait("connected again", |_| recorder.states("g1").last() == Some(&ConnectionStatus::Connected)).await;
    let gaps = recorder.session("g1", "s1").iter().filter(|e| matches!(e, SessionEvent::ReplayGap)).count();
    assert_eq!(gaps, 2, "a failed reload is still owed on the next socket");
    fake.with(|s| {
        s.options.refuse_from.clear();
        s.drop_connection();
    });
    recorder.wait("omitted history still owes a gap", |_| {
        recorder.session("g1", "s1").iter().filter(|e| matches!(e, SessionEvent::ReplayGap)).count() == 3
    }).await;
    client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    fake.drop_connection();
    eventually(|| (fake.connections() == 5 && fake.is_subscribed("s1")).then_some(())).await.unwrap();
    recorder.wait("restored", |_| recorder.states("g1").last() == Some(&ConnectionStatus::Connected)).await;
    assert_eq!(recorder.session("g1", "s1").iter().filter(|e| matches!(e, SessionEvent::ReplayGap)).count(), 3);
    fake.assert_contract();
}

#[tokio::test]
async fn a_re_attach_failure_settled_after_its_socket_dropped_keeps_the_cursor() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    for sid in ["s1", "s2"] {
        fake.add_session(sid, "default");
        client.resume_session("g1".into(), sid.into(), None, false).await.unwrap();
        fake.publish(sid, "message.delta", json!({"text": "a"}));
    }
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a" && recorder.text("g1", "s2") == "a").await;
    // The next socket's first re-attach is refused while it is up, then it drops on the second:
    // the refused one was never lost, its socket was.
    fake.with(|s| {
        s.options.refuse_call = Some(("session.resume".into(), 2, (-32603, "internal error".into(), json!({}))));
        s.options.drop_on_call = Some(("session.resume".into(), 3));
        s.drop_connection();
        s.publish("s1", "message.delta", json!({"text": "x"}));
        s.publish("s2", "message.delta", json!({"text": "x"}));
    });
    eventually(|| (fake.connections() == 3 && fake.is_subscribed("s1") && fake.is_subscribed("s2")).then_some(()))
        .await
        .expect("a third socket re-attached both");
    recorder.wait("connected again", |_| recorder.states("g1").last() == Some(&ConnectionStatus::Connected)).await;
    assert!(!heard_gap(&recorder, "s1") && !heard_gap(&recorder, "s2"), "a dead socket's failures are retried, not reloaded");
    assert_eq!((recorder.text("g1", "s1"), recorder.text("g1", "s2")), ("ax".to_owned(), "ax".to_owned()), "both replayed from their cursors");
    fake.assert_contract();
}

fn queues(recorder: &support::Recorder) -> Vec<Vec<(String, String)>> {
    recorder
        .session("g1", "s1")
        .into_iter()
        .filter_map(|e| match e {
            SessionEvent::QueueUpdated { pending } => Some(pending.into_iter().map(|r| (r.admission_id, r.status)).collect()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_reconnect_never_shows_todays_queue_ahead_of_the_replayed_window() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    // A turn runs and this app's next prompt waits behind it.
    fake.publish("s1", "session.info", json!({"pending": [
        admission("adm-1", "started", "in-1", "first"),
        admission("adm-2", "queued", "in-2", "next step"),
    ]}));
    recorder.wait("queued", |_| queues(&recorder).iter().any(|q| q.contains(&("adm-2".into(), "queued".into())))).await;
    // While the socket is down `adm-2` starts and finishes: today's queue is empty.
    fake.with(|s| {
        s.drop_connection();
        s.publish("s1", "session.info", json!({"pending": [admission("adm-2", "started", "in-2", "next step")]}));
        s.publish("s1", "message.delta", json!({"text": "done"}));
        s.publish("s1", "session.info", json!({"pending": []}));
        s.sessions.get_mut("s1").unwrap().pending = Vec::new();
    });
    recorder.wait("replayed", |_| recorder.text("g1", "s1") == "done" && queues(&recorder).last().is_some_and(Vec::is_empty)).await;
    // Every queue after the one it waited in: it is seen to start before it is seen gone.
    let seen = queues(&recorder);
    let waited = seen.iter().position(|q| q.contains(&("adm-2".into(), "queued".into()))).unwrap();
    let started = seen.iter().position(|q| q.contains(&("adm-2".into(), "started".into()))).expect("seen to start");
    assert!(seen[waited..started].iter().all(|q| q.iter().any(|(id, _)| id == "adm-2")), "{seen:?}");
    fake.assert_contract();
}

async fn assert_queue_fallback(interrupt: impl FnOnce(&mut support::fake::FakeState)) {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "session.info", json!({"pending": [admission("adm-2", "queued", "in-2", "next step")]}));
    recorder.wait("queued", |_| queues(&recorder).last().is_some_and(|q| !q.is_empty())).await;
    fake.with(|s| {
        interrupt(s);
        s.drop_connection();
        s.sessions.get_mut("s1").unwrap().pending.clear();
    });
    recorder.wait("restore ended", |_| heard_gap(&recorder, "s1") && recorder.states("g1").last() == Some(&ConnectionStatus::Connected)).await;
    assert_eq!(queues(&recorder).last(), Some(&Vec::new()), "the re-attach already saw the empty queue");
}

#[tokio::test]
async fn a_failed_replay_publishes_the_reattached_queue() {
    assert_queue_fallback(|s| {
        s.options.refuse.insert("session.events.since".into(), (-32603, "internal error".into(), json!({})));
    }).await;
}

#[tokio::test]
async fn a_snapshot_required_replay_publishes_the_reattached_queue() {
    assert_queue_fallback(|s| {
        s.sessions.get_mut("s1").unwrap().epoch = "new-epoch".into();
    }).await;
}

#[tokio::test]
async fn an_abandoned_replay_publishes_the_reattached_queue() {
    assert_queue_fallback(|s| {
        s.options.drop_on_call = Some(("session.events.since".into(), 0));
        // The third socket cannot refresh the queue either.
        s.options.refuse_from.insert("session.resume".into(), (2, (-32603, "internal error".into(), json!({}))));
    }).await;
}

#[tokio::test]
async fn a_backend_restart_reports_a_gap_for_a_cursor_numbered_by_the_process_epoch() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    // A session without an epoch of its own: its seqs are numbered by `gateway.ready`'s.
    fake.add_session("s1", "default");
    fake.with(|s| s.sessions.get_mut("s1").unwrap().epoch = String::new());
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;
    // The backend restarts while the socket is down: a new process epoch, a fresh ring.
    fake.with(|s| {
        s.drop_connection();
        s.options.process_epoch = "proc-2".into();
        let session = s.sessions.get_mut("s1").unwrap();
        session.ring.clear();
        session.seq = 0;
    });
    eventually(|| (fake.connections() == 2 && fake.is_subscribed("s1")).then_some(())).await.expect("redialled and re-attached");
    recorder.wait("connected again", |_| recorder.states("g1").last() == Some(&ConnectionStatus::Connected)).await;
    assert!(heard_gap(&recorder, "s1"), "the old numbering is gone and nothing replays it: the app must reload");
    fake.assert_contract();
}

#[tokio::test]
async fn a_fence_refusal_of_a_value_pick_is_retried_once_at_the_owners_fences() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    // Another viewer edited the session: our cached revision (1) is stale.
    fake.with(|s| s.sessions.get_mut("s1").unwrap().revision = 5);
    let outcome = client.set_reasoning("g1".into(), "s1".into(), None, "high".into()).await.unwrap();
    assert_eq!(outcome.status, "applied");
    let mutations = fake.requests("session.mutate");
    assert_eq!(mutations.len(), 2);
    assert_eq!((mutations[0]["expected_revision"].clone(), mutations[1]["expected_revision"].clone()), (json!(1), json!(5)));
    assert_ne!(mutations[0]["request_id"], mutations[1]["request_id"]);
    assert_eq!(mutations[1]["payload"], json!({"effort": "high"}));
    fake.assert_contract();
}

#[tokio::test]
async fn a_guarded_model_asks_for_confirmation_and_the_confirmed_resend_carries_the_token() {
    let (fake, client, _) = connected(FakeOptions { guarded_models: vec!["big".into()], ..FakeOptions::default() }).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    let ask = client.set_model("g1".into(), "s1".into(), None, "big".into(), Some("acme".into()), false).await.unwrap();
    assert_eq!(ask.status, "confirmation_required");
    assert_eq!(ask.confirm_message.as_deref(), Some("big is expensive. Switch anyway?"));
    assert_eq!(fake.with(|s| s.sessions["s1"].model.clone()), "base-model", "nothing was written");

    let applied = client.set_model("g1".into(), "s1".into(), None, "big".into(), Some("acme".into()), true).await.unwrap();
    assert_eq!(applied.status, "applied");
    let mutations = fake.requests("session.mutate");
    assert_eq!(mutations[0]["payload"], json!({"model": "big", "provider": "acme"}));
    assert_eq!(mutations[1]["payload"], json!({"model": "big", "provider": "acme", "confirm": "tok-big"}));
    assert_eq!(fake.with(|s| s.sessions["s1"].model.clone()), "big");
    fake.assert_contract();
}

#[tokio::test]
async fn two_sessions_stream_at_once() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    client.resume_session("g1".into(), "s2".into(), None, false).await.unwrap();
    for (a, b) in [("A1", "B1"), ("A2", "B2"), ("A3", "B3")] {
        fake.publish("s1", "message.delta", json!({"text": a}));
        fake.publish("s2", "message.delta", json!({"text": b}));
    }
    recorder.wait("both streams", |_| recorder.text("g1", "s1") == "A1A2A3" && recorder.text("g1", "s2") == "B1B2B3").await;
    fake.assert_contract();
}

#[tokio::test]
async fn two_gateways_are_connected_concurrently_and_events_carry_their_gateway() {
    let one = FakeGateway::start(FakeOptions::default()).await;
    let two = FakeGateway::start(FakeOptions { process_epoch: "proc-2".into(), ..FakeOptions::default() }).await;
    let (client, recorder) = client_with(&[gateway("g1", &one.endpoint(), Some("t1")), gateway("g2", &two.endpoint(), Some("t2"))]);
    client.connect("g1".into()).await.unwrap();
    client.connect("g2".into()).await.unwrap();
    assert_eq!(client.connected_gateway_ids(), vec!["g1", "g2"]);

    // The same session id on both gateways stays two separate streams.
    one.add_session("s", "default");
    two.add_session("s", "default");
    client.resume_session("g1".into(), "s".into(), None, false).await.unwrap();
    client.resume_session("g2".into(), "s".into(), None, false).await.unwrap();
    one.publish("s", "message.delta", json!({"text": "one"}));
    two.publish("s", "message.delta", json!({"text": "two"}));
    recorder.wait("both gateways", |_| recorder.text("g1", "s") == "one" && recorder.text("g2", "s") == "two").await;

    client.disconnect("g1".into());
    assert!(!client.is_connected("g1".into()));
    assert!(client.is_connected("g2".into()));
    client.submit_prompt("g2".into(), "s".into(), None, "still here".into(), vec![]).await.unwrap();
    assert!(matches!(client.ping("g1".into()).await, Err(HermesError::NotConnected)));
    one.assert_contract();
    two.assert_contract();
}

#[tokio::test]
async fn the_heartbeat_drops_a_silent_socket_and_reconnects() {
    let (fake, _client, recorder) = connected(FakeOptions { heartbeat: true, answer_pings: false, ..FakeOptions::default() }).await;
    fake.wait_for_request("gateway.ping", 1).await;
    eventually(|| (fake.connections() >= 2).then_some(())).await.expect("a silent peer is dropped and redialled");
    let states = recorder.states("g1");
    assert!(states.iter().any(|s| matches!(s, ConnectionStatus::Reconnecting { message, .. } if message.contains("heartbeat"))), "{states:?}");
    fake.assert_contract();
}

#[tokio::test]
async fn an_answered_heartbeat_keeps_the_socket() {
    let (fake, _client, _) = connected(FakeOptions { heartbeat: true, ..FakeOptions::default() }).await;
    fake.wait_for_request("gateway.ping", 8).await;
    assert_eq!(fake.connections(), 1);
}

#[tokio::test]
async fn the_sidebar_lists_stored_sessions_per_profile() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("a", "default");
    fake.add_session("b", "work");
    let sidebar = client.sidebar("g1".into(), 50).await.unwrap();
    let names: Vec<&str> = sidebar.iter().map(|p| p.profile.name.as_str()).collect();
    assert_eq!(names, vec!["default", "work"], "default first");
    assert_eq!(sidebar[0].sessions[0].session_id, "a");
    assert_eq!(sidebar[1].sessions[0].session_id, "b");
    assert_eq!(sidebar[1].sessions[0].updated_at, Some(2000), "last activity, not start time");
    let mut scopes: Vec<(String, String)> = fake
        .requests("session.list")
        .iter()
        .map(|l| (l["profile"].as_str().unwrap_or_default().to_owned(), l["scope"].as_str().unwrap_or_default().to_owned()))
        .collect();
    scopes.sort();
    assert_eq!(
        scopes,
        [("default", "live"), ("default", "stored"), ("work", "live"), ("work", "stored")]
            .map(|(p, s)| (p.to_owned(), s.to_owned())),
        "both feeds of every profile"
    );
    fake.assert_contract();
}

/// The chat list follows the last message, not when a chat began: an older chat that just got
/// a reply comes first. The gateway sends `last_active_at` only to a `picker` listing.
#[tokio::test]
async fn the_sidebar_orders_chats_by_their_last_activity() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("a-older", "default");
    fake.add_session("b-newer", "default");
    fake.publish("a-older", "message.delta", json!({"text": "a reply just now"}));
    let sidebar = client.sidebar("g1".into(), 50).await.unwrap();
    let ids: Vec<&str> = sidebar[0].sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids, ["a-older", "b-newer"], "the chat with the latest activity first");
    assert_eq!(sidebar[0].sessions[0].updated_at, Some(2001));
    assert!(fake.requests("session.list").iter().all(|l| l["picker"] == true), "every listing asks for the picker fields");
    fake.assert_contract();
}

/// A gateway older than `picker` refuses it as an unknown param (code 4000); the listing asks
/// again without it instead of failing.
#[tokio::test]
async fn a_gateway_without_the_picker_field_still_lists_chats() {
    let (fake, client, _) = connected(FakeOptions { list_without_picker: true, ..FakeOptions::default() }).await;
    fake.add_session("a", "default");
    let sidebar = client.sidebar("g1".into(), 50).await.unwrap();
    assert_eq!(sidebar[0].error, None);
    assert_eq!(sidebar[0].sessions.len(), 1);
    assert_eq!(sidebar[0].sessions[0].updated_at, Some(1000), "start time when the gateway sends nothing newer");
    let asked: Vec<bool> = fake.requests("session.list").iter().map(|l| l["picker"] == true).collect();
    assert!(asked.contains(&true) && asked.contains(&false), "{asked:?}");
}

/// A session made here is open on the gateway, so only the live feed lists it until its last
/// viewer closes it (`session_listing.py`: "canonical sessions are already in the live feed").
/// The sidebar shows it beside the stored ones straight away, once.
#[tokio::test]
async fn the_sidebar_shows_a_session_made_here_before_it_is_closed() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("closed-earlier", "default");
    let made = client.create_session("g1".into(), Some("default".into()), CreateSessionOptions::default()).await.unwrap();
    client.submit_prompt("g1".into(), made.session_id.clone(), Some("default".into()), "hello".into(), vec![]).await.unwrap();

    let stored = client.list_sessions("g1".into(), Some("default".into()), Some("stored".into()), Some(50), None, false).await.unwrap();
    assert!(stored.iter().all(|s| s.session_id != made.session_id), "the stored feed does not list an open session");

    let sidebar = client.sidebar("g1".into(), 50).await.unwrap();
    let default = sidebar.iter().find(|p| p.profile.name == "default").unwrap();
    let ids: Vec<&str> = default.sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert!(ids.contains(&made.session_id.as_str()) && ids.contains(&"closed-earlier"), "{ids:?}");
    assert_eq!(ids.iter().filter(|id| **id == made.session_id).count(), 1);
    assert_eq!(default.error, None);
    fake.assert_contract();
}

#[tokio::test]
async fn sessions_are_created_and_resumed_with_history() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    let created = client
        .create_session("g1".into(), Some("work".into()), CreateSessionOptions { model: Some("m".into()), fast: Some(true), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(created.session_id, "new-1");
    let create = &fake.requests("session.create")[0];
    assert_eq!((create["source"].clone(), create["profile"].clone(), create["service_tier"].clone()), (json!("gui"), json!("work"), json!("priority")));
    // A session in a named profile keeps its route on later calls.
    client.submit_prompt("g1".into(), created.session_id.clone(), Some("work".into()), "hi".into(), vec![]).await.unwrap();
    assert_eq!(fake.requests("prompt.submit")[0]["profile"], "work");

    fake.add_session("old", "default");
    fake.with(|s| {
        s.sessions.get_mut("old").unwrap().messages = vec![
            json!({"role": "user", "text": "earlier"}),
            json!({"role": "assistant", "text": "reply", "reasoning": "thought"}),
        ]
    });
    let snapshot = client.resume_session("g1".into(), "old".into(), None, true).await.unwrap();
    assert_eq!(snapshot.messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["earlier", "reply"]);
    assert_eq!(snapshot.messages[1].reasoning.as_deref(), Some("thought"));
    assert_eq!(snapshot.info.model.as_deref(), Some("base-model"));
    let page = client.session_transcript("g1".into(), "old".into(), None, None, 50).await.unwrap();
    assert_eq!(page.messages.len(), 2);
    recorder.wait("info", |h| h.iter().any(|x| matches!(x, Heard::Session(_, s, SessionEvent::Info { .. }) if s == "old"))).await;
    fake.assert_contract();
}

fn seed_tool_turn(fake: &FakeGateway, sid: &str) {
    fake.add_session(sid, "default");
    fake.with(|s| {
        let session = s.sessions.get_mut(sid).unwrap();
        session.push_message("user", "list the folder and fix the typo");
        session.messages.push(json!({"role": "assistant", "content": "", "row_id": 900, "tool_calls": [
            {"id": "call-1", "type": "function", "function": {"name": "terminal", "arguments": "{\"command\": \"ls -la /srv/app\"}"}},
            {"id": "call-2", "type": "function", "function": {"name": "patch", "arguments": "{\"path\": \"/srv/app/a.txt\"}"}}]}));
        session.messages.push(json!({"role": "tool", "tool_call_id": "call-1", "tool_name": "terminal", "row_id": 901,
            "content": "{\"output\": \"total 8\\ndrwxr-xr-x a.txt\", \"exit_code\": 0, \"error\": null}"}));
        session.messages.push(json!({"role": "tool", "tool_call_id": "call-2", "tool_name": "patch", "row_id": 902,
            "content": "{\"success\": true}", "display_metadata": {"tool_result_metadata": {"inline_diff": "-teh\n+the"}}}));
        session.push_message("assistant", "Fixed.");
    });
}

/// The socket's history rows drop a tool's result (`session_history.py:333-346`, modelled by the
/// fake's `display_rows`), so with REST access a resume fills each tool row's result from the
/// stored rows desktop reads (`/api/sessions/{id}/messages?order=latest&include_compacted=true`).
/// A ticket gateway (no REST) still shows the command, its context and an edit's stored diff.
#[tokio::test]
async fn a_resumed_transcript_shows_each_command_and_its_output_where_the_gateway_keeps_it() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = support::client_with(&[gateway("g1", &fake.endpoint(), Some("tkt")), ticketed]);
    client.connect("g1".into()).await.unwrap();
    seed_tool_turn(&fake, "s1");

    let rest = client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    let tools: Vec<_> = rest.messages.iter().filter(|m| m.role == "tool").collect();
    assert_eq!(tools.len(), 2, "{:?}", rest.messages);
    assert_eq!(tools[0].tool_name.as_deref(), Some("terminal"));
    assert!(tools[0].text.contains("drwxr-xr-x a.txt"), "the command's output came from the stored row: {:?}", tools[0].text);
    assert!(tools[0].tool_args.as_deref().unwrap().contains("ls -la /srv/app"));
    assert_eq!(tools[1].inline_diff.as_deref(), Some("-teh\n+the"));
    let page = fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).find(|l| l.contains("/api/sessions/s1/messages")).unwrap());
    for part in ["order=latest", "include_compacted=true", "limit=500", "inline_images=false"] {
        assert!(page.contains(part), "{part} in {page}");
    }

    // The fake serves one socket at a time: the ticket gateway's connect takes it over.
    client.connect("t1".into()).await.unwrap();
    let reads = fake.with(|s| s.http.len());
    let socket = client.resume_session("t1".into(), "s1".into(), None, true).await.unwrap();
    let tools: Vec<_> = socket.messages.iter().filter(|m| m.role == "tool").collect();
    assert_eq!(tools[0].text, "", "the socket projection keeps no terminal output");
    assert_eq!(tools[0].tool_context.as_deref(), Some("ls -la /srv/app"));
    assert!(tools[0].tool_args.as_deref().unwrap().contains("ls -la /srv/app"));
    assert_eq!(tools[1].text, "{\"success\": true}", "an edit tool keeps its result on the socket too");
    assert_eq!(tools[1].inline_diff.as_deref(), Some("-teh\n+the"));
    assert_eq!(fake.with(|s| s.http.len()), reads, "a ticket gateway sends no REST read");
    fake.assert_contract();
}

#[tokio::test]
async fn composer_model_queue_and_attachment_calls_speak_the_contract() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let g = || "g1".to_owned();
    let sid = || "s1".to_owned();

    let commands = client.commands_catalog(g(), Some(sid()), None).await.unwrap();
    assert_eq!(commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["/model", "/compress"]);
    assert_eq!(client.complete_slash(g(), Some(sid()), None, "/mo".into()).await.unwrap().items[0].text, "/model");
    assert_eq!(client.complete_path(g(), Some(sid()), None, "sr".into()).await.unwrap().items[0].text, "src/");
    assert_eq!(client.slash_exec(g(), sid(), None, "/help".into()).await.unwrap().output.as_deref(), Some("done"));
    let options = client.model_options(g(), Some(sid()), None).await.unwrap();
    assert_eq!(options.providers[0].models, vec!["base-model", "big"]);

    let image = client.attach_image(g(), sid(), None, "aGk=".into(), "shot.png".into()).await.unwrap();
    let methods = fake.methods();
    let staged = methods.iter().position(|m| m == "image.attach_bytes").unwrap();
    assert_eq!(methods[staged - 1], "session.resume", "staging attaches first: {methods:?}");
    assert_eq!(image.attachments, vec![PromptAttachment { path: "/home/ana/.hermes/cache/images/a.png".into(), mime: "image/png".into() }]);
    client.submit_prompt(g(), sid(), None, "look".into(), image.attachments.clone()).await.unwrap();
    assert_eq!(fake.requests("prompt.submit")[0]["attachments"], json!([{"path": "/home/ana/.hermes/cache/images/a.png", "mime": "image/png"}]));

    // A zip on a session this socket has not attached: the core attaches it first.
    fake.add_session("s2", "default");
    let file = client.attach_file(g(), "s2".into(), None, "a.zip".into(), "data:application/zip;base64,UEs=".into()).await.unwrap();
    let methods = fake.methods();
    let staged = methods.iter().position(|m| m == "file.attach").unwrap();
    assert_eq!(methods[staged - 1], "session.resume", "a file upload attaches first: {methods:?}");
    assert_eq!(file.ref_text.as_deref(), Some("@file:a.zip"));

    client.set_approval_mode(g(), Some(sid()), None, "smart".into()).await.unwrap();
    client.set_fast(g(), sid(), None, true).await.unwrap();
    client.cancel_queued(g(), sid(), None, "adm-1".into()).await.unwrap();
    client.replace_queued(g(), sid(), None, "adm-1".into(), "edited".into()).await.unwrap();
    client.steer_queued(g(), sid(), None, "adm-1".into()).await.unwrap();
    // The running turn's generation reaches the core with its first frame.
    fake.publish("s1", "message.start", json!({}));
    // The core records the generation before it emits the event (not a fixed sleep: flaky under load).
    recorder.wait("message.start", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::MessageStart { .. })))).await;
    assert_eq!(client.steer(g(), sid(), None, "faster".into()).await.unwrap(), "queued");
    assert_eq!(fake.requests("config.set").iter().map(|c| c["key"].clone()).collect::<Vec<_>>(), vec![json!("approvals.mode"), json!("fast")]);
    fake.assert_contract();
}

#[tokio::test]
async fn rest_requests_carry_the_gateway_credential_only_in_its_header() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| s.sessions.get_mut("s1").unwrap().messages = vec![json!({"role": "user", "text": "hi"})]);
    let page = client.rest_session_messages("g1".into(), "s1".into(), Some("default".into()), 120, 0).await.unwrap();
    assert_eq!(page.messages[0].text, "hi");
    let (line, headers) = fake.with(|s| s.http.last().cloned()).unwrap();
    assert_eq!(line, "GET /api/sessions/s1/messages?profile=default&limit=120&offset=0&order=latest HTTP/1.1");
    assert_eq!(headers.get("x-hermes-session-token").map(String::as_str), Some("tkt"));
    assert!(!line.contains("tkt"), "never in the URL");
    assert!(client.http_get_json("g1".into(), "https://elsewhere.example/api/x".into(), None).await.is_err());
    assert!(matches!(client.http_get_json("g1".into(), "/api/nope".into(), None).await, Err(HermesError::Rpc { code: 404, .. })));
    let requests = fake.with(|s| s.http.len());
    for escape in ["/api/../", "/api/%2e%2e/index.html", "/api/%2E%2e/%2e%2E/etc"] {
        let err = client.http_get_json("g1".into(), escape.into(), None).await.unwrap_err();
        assert!(matches!(err, HermesError::InvalidConfig { .. }), "{escape}: {err:?}");
    }
    assert!(client.rest_session_messages("g1".into(), "..".into(), None, 10, 0).await.is_err(), "a dot id is not a path segment");
    assert_eq!(fake.with(|s| s.http.len()), requests, "nothing escaping /api/ was sent");
}

#[tokio::test]
async fn rest_transcript_pages_go_from_newest_to_oldest() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| s.sessions.get_mut("s1").unwrap().messages = (1..=5).map(|i| json!({"role": "user", "text": format!("m{i}")})).collect());
    let texts = |p: &hermes_core::TranscriptPage| p.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>();
    let newest = client.rest_session_messages("g1".into(), "s1".into(), None, 2, 0).await.unwrap();
    assert_eq!(texts(&newest), vec!["m4", "m5"], "the first page is the newest, in chronological order");
    assert_eq!(newest.next_cursor.as_deref(), Some("2"));
    let older = client.rest_session_messages("g1".into(), "s1".into(), None, 2, 2).await.unwrap();
    assert_eq!(texts(&older), vec!["m2", "m3"]);
    let oldest = client.rest_session_messages("g1".into(), "s1".into(), None, 2, 4).await.unwrap();
    assert_eq!((texts(&oldest), oldest.next_cursor), (vec!["m1".to_owned()], None));
}

#[tokio::test]
async fn a_socket_closing_before_ready_never_multiplies_reconnect_loops() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    // The next three redials are accepted and closed before `gateway.ready`.
    fake.with(|s| s.options.drop_before_ready = 3);
    fake.drop_connection();
    eventually(|| (client.is_connected("g1".into()) && fake.connections() == 5).then_some(())).await.expect("redialled after three failed opens");
    // One loop: once connected, no other loop keeps dialling.
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(fake.connections(), 5, "every early close was one failed attempt of the same loop");
    assert_eq!(recorder.states("g1").last(), Some(&ConnectionStatus::Connected));
    fake.assert_contract();
}

#[tokio::test]
async fn a_first_connect_that_closes_before_ready_fails_at_once_and_is_not_retried() {
    let fake = FakeGateway::start(FakeOptions { drop_before_ready: 1, ..FakeOptions::default() }).await;
    let (client, _) = client_with(&[gateway("g1", &fake.endpoint(), None)]);
    let started = std::time::Instant::now();
    let err = client.connect("g1".into()).await.unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_millis(900), "the close wakes the ready wait");
    assert!(err.to_string().contains("before it was ready"), "{err}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(fake.connections(), 1, "no reconnect loop for a first connect");
    assert!(matches!(client.connection_status("g1".into()), ConnectionStatus::Failed { .. }));
}

#[tokio::test]
async fn a_disconnect_during_restore_is_not_reported_as_connected() {
    let fake = FakeGateway::start(FakeOptions { capabilities_delay_ms: 300, ..FakeOptions::default() }).await;
    let (client, recorder) = client_with(&[gateway("g1", &fake.endpoint(), None)]);
    let dialling = {
        let client = client.clone();
        tokio::spawn(async move { client.connect("g1".into()).await })
    };
    eventually(|| (fake.connections() == 1).then_some(())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    client.disconnect("g1".into());
    assert!(dialling.await.unwrap().is_err(), "the superseded dial fails");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(client.connection_status("g1".into()), ConnectionStatus::Disconnected);
    assert!(!recorder.states("g1").contains(&ConnectionStatus::Connected), "{:?}", recorder.states("g1"));
}

#[tokio::test]
async fn events_published_between_replay_and_reattach_are_not_lost() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.start", json!({}));
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;
    fake.with(|s| {
        s.drop_connection();
        s.publish("s1", "message.delta", json!({"text": "b"}));
        // Published while the redial re-attaches, before the new socket is subscribed.
        s.options.publish_on_resume = vec![("s1".into(), "message.delta".into(), json!({"text": "c"}))];
    });
    eventually(|| (fake.connections() == 2 && fake.is_subscribed("s1")).then_some(())).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "d"}));
    recorder.wait("abcd", |_| recorder.text("g1", "s1") == "abcd").await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(recorder.text("g1", "s1"), "abcd", "every delta once, in order");
    fake.assert_contract();
}

#[tokio::test]
async fn request_cancel_withdraws_a_server_request_card() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.send_server_request("srq-1", "clarify", json!({"session_id": "s1", "questions": [{"qid": "a", "question": "Name?"}]}));
    recorder.wait("batch", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ClarifyRequested { .. })))).await;
    // The owner timed it out (`gateway/session_server_requests.py`).
    fake.publish("s1", "request.cancel", json!({"id": "srq-1", "method": "clarify", "reason": "timeout"}));
    recorder
        .wait("settled", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::PromptSettled { prompt_id }) if prompt_id == "srq-1")))
        .await;
    // The card is gone: answering it now is refused locally instead of a discarded response.
    let err = client.respond_clarify("g1".into(), "s1".into(), "srq-1".into(), None).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    assert!(fake.responses().iter().all(|r| r["id"] != "srq-1"));
    fake.assert_contract();
}

#[tokio::test]
async fn fast_mode_sends_a_tier_word() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.set_fast("g1".into(), "s1".into(), None, true).await.unwrap();
    client.set_fast("g1".into(), "s1".into(), None, false).await.unwrap();
    let values: Vec<_> = fake.requests("config.set").into_iter().map(|p| p["value"].clone()).collect();
    assert_eq!(values, vec![json!("fast"), json!("normal")], "`parse_exact_service_tier` words, not booleans");
}

#[tokio::test]
async fn the_spinner_line_never_reaches_the_reasoning() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.start", json!({}));
    // The agent's live status line (`thinking.delta`): its spinner, a wait notice, a clear.
    fake.publish("s1", "thinking.delta", json!({"text": "(⊙_⊙) formulating..."}));
    fake.publish("s1", "thinking.delta", json!({"text": "Waiting for the provider…"}));
    fake.publish("s1", "thinking.delta", json!({"text": ""}));
    fake.publish("s1", "reasoning.delta", json!({"text": "Look at the log"}));
    fake.publish("s1", "reasoning.available", json!({"text": "Look at the log first"}));
    recorder
        .wait("reasoning", |h| {
            h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::Reasoning { channel, .. }) if channel == "available"))
        })
        .await;
    let reasoning: Vec<_> = recorder
        .session("g1", "s1")
        .into_iter()
        .filter_map(|e| match e {
            SessionEvent::Reasoning { channel, text } => Some((channel, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        reasoning,
        vec![("reasoning".into(), "Look at the log".into()), ("available".into(), "Look at the log first".into())]
    );
    fake.assert_contract();
}

#[tokio::test]
async fn a_chat_shows_or_hides_its_own_reasoning() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    let g = || "g1".to_owned();
    // Unset, the session reports what it launched with.
    assert!(client.session_show_reasoning(g(), "s1".into(), None).await.unwrap());
    assert!(!client.set_session_show_reasoning(g(), "s1".into(), None, false).await.unwrap());
    assert!(!client.session_show_reasoning(g(), "s1".into(), None).await.unwrap());
    assert!(client.session_show_reasoning(g(), "s2".into(), None).await.unwrap(), "only that chat");
    assert!(client.set_session_show_reasoning(g(), "s1".into(), Some("default".into()), true).await.unwrap());

    // The session control: no `scope` (the owner refuses one for this key), never the global
    // `display.show_reasoning`, never a settings write.
    let sets = fake.requests("config.set");
    assert_eq!(sets[0], json!({"session_id": "s1", "key": "show_reasoning", "value": "off"}));
    assert_eq!(sets[1], json!({"session_id": "s1", "key": "show_reasoning", "value": "on", "profile": "default"}));
    assert_eq!(fake.requests("config.get")[0], json!({"session_id": "s1", "key": "show_reasoning"}));
    assert_eq!(fake.with(|s| (s.sessions["s1"].show_reasoning, s.sessions["s2"].show_reasoning)), (Some(true), None));
    assert!(fake.with(|s| s.config.pointer("/display/show_reasoning").is_none()));
    fake.assert_contract();
}

#[tokio::test]
async fn a_request_whose_socket_closes_fails_at_once() {
    let (fake, client, _) = connected(FakeOptions { drop_on_method: Some("prompt.submit".into()), ..FakeOptions::default() }).await;
    let mut policy = client.connection_policy();
    policy.prompt_submit_timeout_ms = 20_000;
    policy.auto_reconnect = false;
    client.set_connection_policy(policy);
    fake.add_session("s1", "default");
    let started = std::time::Instant::now();
    let err = client.submit_prompt("g1".into(), "s1".into(), None, "hi".into(), vec![]).await.unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(3), "not the 20 s submit timeout");
    assert!(matches!(err, HermesError::Connection { .. }), "{err:?}");
    let err = client.ping("g1".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::NotConnected | HermesError::Connection { .. }), "{err:?}");
}

#[tokio::test]
async fn closing_a_session_detaches_it_and_it_is_not_reattached() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    client.resume_session("g1".into(), "s2".into(), None, false).await.unwrap();
    client.close_session("g1".into(), "s1".into()).await.unwrap();
    assert_eq!(fake.requests("session.detach"), vec![json!({"session_id": "s1", "subscription_id": "sub-s1-1"})]);
    assert!(!fake.is_subscribed("s1"));

    fake.drop_connection();
    eventually(|| (fake.connections() == 2 && fake.is_subscribed("s2")).then_some(())).await.unwrap();
    let resumed: Vec<_> = fake.requests("session.resume").into_iter().map(|p| p["session_id"].clone()).collect();
    assert_eq!(resumed, vec![json!("s1"), json!("s2"), json!("s2")], "only the open session is re-attached");
    assert!(fake.requests("session.events.since").iter().all(|p| p["session_id"] != "s1"), "nor replayed");
    fake.assert_contract();
}

// MARK: - Phase 0+1 residuals

/// P2-A: closing a socket on purpose fails every request still waiting on it, even when the
/// peer has gone silent and never answers the close (no 1 800 s `prompt.submit` wait).
#[tokio::test]
async fn a_disconnect_fails_requests_waiting_on_a_silent_peer() {
    let (fake, client, _) = connected(FakeOptions { hang_on_method: Some("prompt.submit".into()), ..FakeOptions::default() }).await;
    let mut policy = client.connection_policy();
    policy.prompt_submit_timeout_ms = 60_000;
    client.set_connection_policy(policy);
    fake.add_session("s1", "default");
    let submitting = {
        let client = client.clone();
        tokio::spawn(async move { client.submit_prompt("g1".into(), "s1".into(), None, "hi".into(), vec![]).await })
    };
    fake.wait_for_request("prompt.submit", 1).await;
    let started = std::time::Instant::now();
    client.disconnect("g1".into());
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), submitting)
        .await
        .expect("the submit must not keep waiting on a socket this side closed")
        .unwrap();
    assert!(matches!(outcome, Err(HermesError::Connection { .. })), "{outcome:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(3), "{:?}", started.elapsed());
    assert_eq!(client.connection_status("g1".into()), ConnectionStatus::Disconnected);
}

/// P2-B: a close that lands while the session's attach is still in flight wins. The late
/// snapshot is not adopted (no cursor, no re-attach after a reconnect) and the subscription it
/// created is released.
#[tokio::test]
async fn a_close_during_an_attach_is_not_undone_by_the_late_snapshot() {
    let (fake, client, recorder) = connected(FakeOptions { resume_delay_ms: 200, ..FakeOptions::default() }).await;
    fake.add_session("s1", "default");
    let resuming = {
        let client = client.clone();
        tokio::spawn(async move { client.resume_session("g1".into(), "s1".into(), None, false).await })
    };
    fake.wait_for_request("session.resume", 1).await;
    client.close_session("g1".into(), "s1".into()).await.unwrap();
    resuming.await.unwrap().expect("the caller still gets its answer");
    eventually(|| (!fake.is_subscribed("s1")).then_some(())).await.expect("the stray attachment is detached");

    fake.drop_connection();
    eventually(|| (fake.connections() == 2 && client.is_connected("g1".into())).then_some(())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(fake.requests("session.resume").len(), 1, "a closed session is not re-attached");
    assert!(fake.requests("session.events.since").is_empty(), "nor replayed");
    assert!(recorder.session("g1", "s1").iter().all(|e| !matches!(e, SessionEvent::MessageDelta { .. })));
    fake.assert_contract();
}

/// P2-B: closing and reopening, over and over, leaves exactly one live attachment; frames
/// published while it is closed never arrive, and nothing is delivered twice.
#[tokio::test]
async fn closing_and_reopening_repeatedly_keeps_exactly_one_attachment() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let mut expected = String::new();
    for round in 0..5 {
        client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
        assert!(fake.is_subscribed("s1"));
        fake.publish("s1", "message.delta", json!({"text": round.to_string()}));
        expected.push_str(&round.to_string());
        recorder.wait("round delta", |_| recorder.text("g1", "s1") == expected).await;
        client.close_session("g1".into(), "s1".into()).await.unwrap();
        assert!(!fake.is_subscribed("s1"), "round {round}: detached");
        fake.publish("s1", "message.delta", json!({"text": "x"}));
    }
    client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    fake.drop_connection();
    eventually(|| (fake.connections() == 2 && fake.is_subscribed("s1")).then_some(())).await.expect("re-attached");
    fake.publish("s1", "message.delta", json!({"text": "z"}));
    expected.push('z');
    recorder.wait("z", |_| recorder.text("g1", "s1") == expected).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(recorder.text("g1", "s1"), expected);
    let detaches = fake.requests("session.detach");
    assert_eq!(detaches.len(), 5);
    assert!(detaches.iter().all(|d| d["subscription_id"].as_str().is_some_and(|s| s.starts_with("sub-s1-"))));
    fake.assert_contract();
}

/// P2-D: after a reconnect, the owner remembers this socket's replay cursor; a later reopen of
/// the (meanwhile closed) session makes it catch the socket up from there before the snapshot
/// (`session_controls.py` `resume` → `catch_up`). Those frames are already in the snapshot and
/// must not be delivered again.
#[tokio::test]
async fn reopening_a_session_after_a_reconnect_replays_no_stale_catch_up_burst() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;

    fake.drop_connection();
    eventually(|| (fake.connections() == 2 && fake.is_subscribed("s1") && !fake.requests("session.events.since").is_empty()).then_some(()))
        .await
        .expect("re-attached and replayed");
    fake.publish("s1", "message.delta", json!({"text": "b"}));
    recorder.wait("ab", |_| recorder.text("g1", "s1") == "ab").await;

    client.close_session("g1".into(), "s1".into()).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "c"}));
    let snapshot = client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    assert!(snapshot.info.running.is_some());
    fake.publish("s1", "message.delta", json!({"text": "d"}));
    recorder.wait("d", |_| recorder.text("g1", "s1").ends_with('d')).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(recorder.text("g1", "s1"), "abd", "b and c are history in the reopen's snapshot");
    fake.assert_contract();
}

/// A session closed while its gateway is disconnected is forgotten (nothing to detach), is not
/// re-attached by the next connect, and reopens cleanly afterwards.
#[tokio::test]
async fn a_session_closed_while_disconnected_reopens_cleanly() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "a"}));
    recorder.wait("a", |_| recorder.text("g1", "s1") == "a").await;
    client.disconnect("g1".into());
    client.close_session("g1".into(), "s1".into()).await.unwrap();
    client.connect("g1".into()).await.unwrap();
    assert_eq!(fake.requests("session.resume").len(), 1, "not re-attached by the connect");
    client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "b"}));
    recorder.wait("ab", |_| recorder.text("g1", "s1") == "ab").await;
    fake.assert_contract();
}

fn side_answers(recorder: &support::Recorder) -> Vec<(String, String, Option<String>, String)> {
    recorder
        .session("g1", "s1")
        .into_iter()
        .filter_map(|e| match e {
            SessionEvent::SideTaskComplete { kind, task_id, question, text } => Some((kind, task_id, question, text)),
            _ => None,
        })
        .collect()
}

/// `/btw` and `/bg` (desktop `use-prompt-actions/slash.ts:706-800`): `prompt.btw` /
/// `prompt.background` answer a task id at once; the answer lands later on the session's stream as
/// `btw.complete` / `background.complete` (`gateway/session_tui_side.py`). The owner refuses a
/// socket not subscribed to the session, so the core attaches first.
#[tokio::test]
async fn btw_and_background_tasks_start_after_attach_and_their_answers_are_typed() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    let task = client.prompt_btw("g1".into(), "s1".into(), None, "  what did we decide?  ".into()).await.unwrap();
    assert_eq!(task, "btw_000001");
    assert_eq!(fake.methods(), vec!["client.capabilities", "session.resume", "prompt.btw"]);
    assert_eq!(fake.requests("prompt.btw")[0], json!({"session_id": "s1", "text": "what did we decide?"}));
    let bg = client.prompt_background("g1".into(), "s1".into(), Some("default".into()), "summarise the repo".into()).await.unwrap();
    assert_eq!(bg, "bg_000002");
    assert_eq!(fake.requests("session.resume").len(), 1, "already attached");

    fake.publish("s1", "btw.complete", json!({"task_id": task, "question": "what did we decide?", "text": "  Ship on Friday.  "}));
    // A side task with no text shows nothing (desktop `gateway-event/status.ts:183-185,252-254`).
    fake.publish("s1", "background.complete", json!({"task_id": "bg_empty", "text": "  "}));
    fake.publish("s1", "background.complete", json!({"task_id": bg, "text": "error: workspace_unavailable"}));
    recorder.wait("two answers", |_| side_answers(&recorder).len() == 2).await;
    assert_eq!(side_answers(&recorder), vec![
        ("btw".into(), "btw_000001".into(), Some("what did we decide?".into()), "Ship on Friday.".into()),
        ("background".into(), "bg_000002".into(), None, "error: workspace_unavailable".into()),
    ]);

    let err = client.prompt_btw("g1".into(), "s1".into(), None, "   ".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    assert_eq!(fake.requests("prompt.btw").len(), 1, "blank text never leaves (the owner refuses it: invalid_params)");
    fake.add_session("s2", "default");
    fake.with(|s| s.sessions.remove("s2"));
    let err = client.prompt_background("g1".into(), "s2".into(), None, "x".into()).await.unwrap_err();
    assert!(matches!(&err, HermesError::Refused { reason, .. } if reason == "not_found"), "{err:?}");
    fake.assert_contract();
}

/// The change watcher's session-less broadcasts reach the app as gateway events, which desktop
/// routes to its live-sync ticks (`gateway-event/lifecycle.ts:77-104`).
#[tokio::test]
async fn change_broadcasts_reach_the_app_as_gateway_events() {
    let (fake, _client, recorder) = connected(FakeOptions::default()).await;
    for kind in ["cron.changed", "platforms.changed", "pairing.changed"] {
        fake.broadcast(kind, json!({}));
    }
    recorder
        .wait("three change events", |h| {
            ["cron.changed", "platforms.changed", "pairing.changed"]
                .iter()
                .all(|k| h.iter().any(|x| matches!(x, Heard::Gateway(g, t) if g == "g1" && t == k)))
        })
        .await;
    fake.assert_contract();
}

/// Review P1-1: a broadcast names its session as `""` (`tui_gateway/server.py:587-590,643`), so a
/// blank `session_id` is session-less like a missing one: `sessions.changed`, `cron.changed` and
/// `session.reclaimed` reach the app as gateway events and never as events of a session `""`.
#[tokio::test]
async fn broadcasts_with_a_blank_session_id_are_routed_as_gateway_events() {
    let (fake, _client, recorder) = connected(FakeOptions::default()).await;
    let kinds = ["sessions.changed", "cron.changed", "session.reclaimed"];
    fake.broadcast("sessions.changed", json!({}));
    fake.broadcast("cron.changed", json!({}));
    fake.broadcast("session.reclaimed", json!({"session_id": "rt-1", "stored_session_id": "s1"}));
    recorder
        .wait("three broadcasts", |h| kinds.iter().all(|k| h.iter().any(|x| matches!(x, Heard::Gateway(g, t) if g == "g1" && t == k))))
        .await;
    assert!(
        !recorder.all().iter().any(|x| matches!(x, Heard::Session(_, sid, _) if sid.is_empty())),
        "no event of a session named \"\""
    );
    fake.assert_contract();
}

/// A queue row as the owner sends it.
fn admission(id: &str, status: &str, input_id: &str, text: &str) -> serde_json::Value {
    json!({"admission_id": id, "ref": {"profile_id": "/home/ana/.hermes", "session_id": "s1"}, "sequence": 1,
        "status": status, "outcome": null, "authority_epoch": 1, "execution_generation": 1, "input_id": input_id, "text": text})
}

fn other_prompts(recorder: &support::Recorder) -> Vec<(String, String)> {
    recorder
        .session("g1", "s1")
        .into_iter()
        .filter_map(|e| match e {
            SessionEvent::OtherClientPrompt { admission_id, text } => Some((admission_id, text)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_prompt_another_app_sent_is_told_once_when_it_starts_and_this_apps_own_never() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    let receipt = client.submit_prompt("g1".into(), "s1".into(), None, "mine".into(), Vec::new()).await.unwrap();
    let submission = fake.requests("prompt.submit")[0]["submission_id"].as_str().unwrap().to_owned();
    fake.publish("s1", "session.info", json!({"pending": [admission(&receipt.admission_id, "started", &submission, "mine")]}));
    // Queued behind it: not news yet.
    fake.publish("s1", "session.info", json!({"pending": [
        admission(&receipt.admission_id, "started", &submission, "mine"),
        admission("adm-phone", "queued", "phone-1", "from the phone"),
    ]}));
    fake.publish("s1", "session.info", json!({"pending": [
        admission(&receipt.admission_id, "terminal", &submission, "mine"),
        admission("adm-phone", "started", "phone-1", "from the phone"),
    ]}));
    fake.publish("s1", "session.updated", json!({"pending": [admission("adm-phone", "started", "phone-1", "from the phone")]}));
    fake.publish("s1", "message.delta", json!({"text": "done"}));
    recorder.wait("the last frame", |_| recorder.text("g1", "s1") == "done").await;

    assert_eq!(other_prompts(&recorder), vec![("adm-phone".to_owned(), "from the phone".to_owned())]);
    // The bubble comes after the queue change that showed it start.
    let events = recorder.session("g1", "s1");
    let told = events.iter().position(|e| matches!(e, SessionEvent::OtherClientPrompt { .. })).unwrap();
    assert!(matches!(&events[told - 1], SessionEvent::QueueUpdated { pending } if pending.iter().any(|r| r.admission_id == "adm-phone" && r.status == "started")));
    fake.assert_contract();
}

#[tokio::test]
async fn other_client_prompt_started_while_disconnected_is_replayed_after_reconnect() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| {
        s.sessions.get_mut("s1").unwrap().pending = vec![admission("adm-old", "started", "old-1", "already in history")];
    });
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "message.delta", json!({"text": "before "}));
    recorder.wait("before disconnect", |_| recorder.text("g1", "s1") == "before ").await;
    assert!(other_prompts(&recorder).is_empty(), "pre-existing started row was baselined");

    // Disconnect; while away, another client starts a prompt and the assistant replies.
    // The gateway's current snapshot already lists `adm-phone` in `pending`, and `events.since`
    // replays the missed `session.info` (started) followed by `message.delta`.
    let before_reconnects = fake.connections();
    fake.with(|s| {
        s.sessions.get_mut("s1").unwrap().pending = vec![
            admission("adm-old", "terminal", "old-1", "already in history"),
            admission("adm-phone", "started", "phone-2", "from phone while away"),
        ];
    });
    fake.drop_connection();
    fake.publish("s1", "session.info", json!({"pending": [admission("adm-phone", "started", "phone-2", "from phone while away")]}));
    fake.publish("s1", "message.delta", json!({"text": "after"}));

    recorder
        .wait("replayed reply after reconnect", |_| {
            fake.connections() > before_reconnects && recorder.text("g1", "s1") == "before after"
        })
        .await;

    assert_eq!(
        other_prompts(&recorder),
        vec![("adm-phone".to_owned(), "from phone while away".to_owned())],
        "reconnect re-attach (omit_messages: true) must not baseline missed prompts before replay"
    );
    let events = recorder.session("g1", "s1");
    let prompt_idx = events
        .iter()
        .position(|e| matches!(e, SessionEvent::OtherClientPrompt { admission_id, .. } if admission_id == "adm-phone"))
        .unwrap();
    let delta_idx = events
        .iter()
        .position(|e| matches!(e, SessionEvent::MessageDelta { text } if text == "after"))
        .unwrap();
    assert!(prompt_idx < delta_idx, "replayed user prompt must arrive before its assistant reply");
    fake.assert_contract();
}

#[tokio::test]
async fn cancelled_prompt_submit_releases_deferred_other_client_prompt() {
    let (fake, client, recorder) = connected(FakeOptions {
        // Long delay ensures the normal receipt cannot arrive before the abort assertion completes,
        // proving the deferred foreign prompt was released by `PromptSendGuard::drop`.
        prompt_delay_ms: 30_000,
        ..Default::default()
    })
    .await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    // Start a local prompt submission whose receipt is delayed on the gateway.
    let client_for_send = client.clone();
    let send_task = tokio::spawn(async move {
        client_for_send
            .submit_prompt("g1".into(), "s1".into(), None, "local".into(), Vec::new())
            .await
    });

    // Wait until the gateway has received `prompt.submit` so `PromptSendGuard` is definitely active.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while fake.requests("prompt.submit").is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for prompt.submit");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    // Another client's prompt starts without `input_id` while our local send is in flight: it must
    // be deferred until our send finishes or is cancelled.
    fake.publish(
        "s1",
        "session.info",
        json!({
            "pending": [{
                "admission_id": "adm-phone-cancel",
                "ref": {"profile_id": "/home/ana/.hermes", "session_id": "s1"},
                "sequence": 1,
                "status": "started",
                "outcome": null,
                "authority_epoch": 1,
                "execution_generation": 1,
                "text": "from phone while local send cancelled"
            }]
        }),
    );
    recorder
        .wait("queue update with deferred foreign row", |_| {
            recorder.session("g1", "s1").iter().any(|e| {
                matches!(e, SessionEvent::QueueUpdated { pending }
                    if pending.iter().any(|r| r.admission_id == "adm-phone-cancel"))
            })
        })
        .await;
    assert!(
        other_prompts(&recorder).is_empty(),
        "foreign prompt without input_id should stay deferred while local send is in flight"
    );

    // Abort and drop the in-flight `submit_prompt` future: `PromptSendGuard::drop` must clear the
    // in-flight token and release the deferred foreign prompt immediately (well before the 30 s delay).
    let aborted_at = tokio::time::Instant::now();
    send_task.abort();
    let _ = send_task.await;

    recorder
        .wait("deferred foreign prompt released on cancel", |_| {
            other_prompts(&recorder)
                == vec![("adm-phone-cancel".to_owned(), "from phone while local send cancelled".to_owned())]
        })
        .await;
    assert!(
        aborted_at.elapsed() < std::time::Duration::from_secs(5),
        "deferred prompt should release immediately via PromptSendGuard::drop, not after the 30 s gateway delay (took {:?})",
        aborted_at.elapsed()
    );
    fake.assert_contract();
}

#[tokio::test]
async fn approval_generations_fence_replay_settlement_and_answers_including_reconnect() {
    for reconnect in [false, true] {
        let (fake, client, recorder) = connected(FakeOptions::default()).await;
        fake.add_session("s1", "default");
        client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
        fake.raise_approval("s1", "p1", "ls");
        recorder.wait("first approval", |h| h.iter().any(|e| matches!(e, Heard::Session(_, _, ev) if is_approval(ev, "p1")))).await;
        fake.with(|s| {
            if reconnect {
                s.drop_connection();
                s.publish("s1", "approval.settled", json!({"prompt_id":"p1","execution_generation":1}));
            }
            let session = s.sessions.get_mut("s1").unwrap();
            session.generation = 2;
            session.prompts.clear();
            s.raise_approval("s1", "p1", "rm");
            // New session stamp, old prompt payload, including the prune path on the owner.
            s.publish("s1", "approval.request", json!({"prompt_id":"p1","execution_generation":1,"command":"ls"}));
            s.publish("s1", "approval.settled", json!({"prompt_id":"p1","execution_generation":1}));
            s.publish("s1", "approval.request", json!({"prompt_id":"p1","execution_generation":2,"command":"rm"}));
            s.publish("s1", "message.delta", json!({"text":"caught up"}));
        });
        recorder.wait("all replay frames", |_| recorder.text("g1", "s1") == "caught up").await;
        let cards: Vec<_> = recorder.session("g1", "s1").into_iter().filter_map(|e| match e {
            SessionEvent::ApprovalRequested { prompt } => Some((prompt.prompt_id, prompt.execution_generation, prompt.command, prompt.replayed)),
            SessionEvent::PromptSettled { .. } => panic!("stale settlement reached the app"),
            _ => None,
        }).collect();
        assert_eq!(cards, vec![("p1".into(), Some(1), "ls".into(), false), ("p1".into(), Some(2), "rm".into(), reconnect)]);
        assert_eq!(fake.requests("session.events.since").len(), usize::from(reconnect));
        let resumes = fake.requests("session.resume").len();
        let err = client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), Some(1)).await.unwrap_err();
        assert!(matches!(err, HermesError::StalePrompt { .. }));
        assert_eq!(err.to_string(), "This request changed. Review it again.");
        assert!(fake.requests("approval.respond").is_empty());
        let choice = if reconnect { "once" } else { "deny" };
        assert_eq!(client.respond_approval("g1".into(), "s1".into(), "p1".into(), choice.into(), Some(2)).await.unwrap(), "resolved");
        recorder.wait("current settlement", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::PromptSettled { prompt_id }) if prompt_id == "p1"))).await;
        assert_eq!(fake.requests("session.resume").len(), resumes, "no recovery on a stale tap");
        assert_eq!(fake.requests("approval.respond"), vec![json!({"session_id":"s1","prompt_id":"p1","execution_generation":2,"choice":choice})]);
        fake.assert_contract();
    }
}

#[tokio::test]
async fn legacy_approval_upgrades_once_and_cannot_downgrade_or_redirect_an_answer() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.send_server_request("p1", "approval", json!({"session_id":"s1","request_id":"r1","command":"legacy"}));
    recorder.wait("legacy", |h| h.iter().any(|e| matches!(e, Heard::Session(_, _, ev) if is_approval(ev, "p1")))).await;
    assert!(matches!(client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), Some(1)).await,
        Err(HermesError::StalePrompt { .. })));
    fake.raise_approval("s1", "p1", "ls");
    fake.withdraw_server_request("p1", "timeout");
    fake.publish("s1", "approval.request", json!({"prompt_id":"p1","command":"ls"}));
    fake.with(|s| s.publish_with_generation("s1", "approval.request", json!({"prompt_id":"p1","command":"legacy"}), None));
    fake.publish("s1", "message.delta", json!({"text":"done"}));
    recorder.wait("upgrade", |_| recorder.text("g1", "s1") == "done").await;
    let cards: Vec<_> = recorder.session("g1", "s1").into_iter().filter_map(|e| match e {
        SessionEvent::ApprovalRequested { prompt } => Some((prompt.execution_generation, prompt.command)),
        SessionEvent::PromptSettled { .. } => panic!("a legacy withdrawal closed a canonical prompt"),
        _ => None,
    }).collect();
    assert_eq!(cards, vec![(None, "legacy".into()), (Some(1), "ls".into())]);
    assert!(matches!(client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), None).await,
        Err(HermesError::StalePrompt { .. })));
    assert!(fake.requests("approval.respond").is_empty());
    assert_eq!(client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), Some(1)).await.unwrap(), "resolved");
    assert_eq!(fake.requests("approval.respond").len(), 1);
    assert!(fake.responses().is_empty());
    fake.assert_contract();
}

#[tokio::test]
async fn clarify_reuses_one_card_but_answers_at_the_current_generation() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.raise_clarify("s1", "c1", "Q?", &[]);
    fake.with(|s| {
        let session = s.sessions.get_mut("s1").unwrap();
        session.generation = 2;
        session.prompts.clear();
    });
    fake.raise_clarify("s1", "c1", "Q?", &[]);
    fake.publish("s1", "message.delta", json!({"text":"done"}));
    recorder.wait("both clarifies", |_| recorder.text("g1", "s1") == "done").await;
    let events = recorder.session("g1", "s1");
    assert_eq!(events.iter().filter(|e| matches!(e, SessionEvent::ClarifyRequested { .. })).count(), 1);
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::PromptSettled { .. })));
    client.respond_clarify("g1".into(), "s1".into(), "c1".into(), Some(HashMap::from([("c1".into(), "yes".into())]))).await.unwrap();
    assert_eq!(fake.requests("clarify.respond"), vec![json!({"session_id":"s1","prompt_id":"c1","execution_generation":2,"answer":"yes"})]);
    fake.assert_contract();
}

#[tokio::test]
async fn replay_and_older_approval_requests_cannot_change_the_answer_generation() {
    for generation in [1, 2] {
        let (fake, client, recorder) = connected(FakeOptions::default()).await;
        fake.add_session("s1", "default");
        fake.with(|s| s.sessions.get_mut("s1").unwrap().generation = generation);
        client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
        fake.raise_approval("s1", "p1", "ls");
        fake.publish("s1", "approval.request", json!({"prompt_id":"p1","execution_generation":1,"command":"ls"}));
        fake.publish("s1", "message.delta", json!({"text":"seen"}));
        recorder.wait("replay processed", |_| recorder.text("g1", "s1") == "seen").await;
        let events = recorder.session("g1", "s1");
        assert_eq!(events.iter().filter(|e| is_approval(e, "p1")).count(), 1);
        assert_eq!(client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), Some(generation)).await.unwrap(), "resolved");
        assert_eq!(fake.requests("approval.respond")[0]["execution_generation"], generation);
        fake.assert_contract();
    }
}

#[tokio::test]
async fn legacy_answers_and_unstamped_settlements_still_work() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.send_server_request("legacy", "approval", json!({"session_id":"s1","request_id":"r1","command":"ls"}));
    recorder.wait("legacy", |h| h.iter().any(|e| matches!(e, Heard::Session(_, _, ev) if is_approval(ev, "legacy")))).await;
    assert_eq!(client.respond_approval("g1".into(), "s1".into(), "legacy".into(), "once".into(), None).await.unwrap(), "resolved");
    assert_eq!(eventually(|| fake.settled("legacy")).await, Some(("app".into(), Some(json!({"choice":"once"})))));
    fake.raise_approval("s1", "p1", "ls");
    fake.with(|s| s.publish_with_generation("s1", "approval.settled", json!({"prompt_id":"p1"}), None));
    recorder.wait("unscoped withdrawal", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::PromptSettled { prompt_id }) if prompt_id == "p1"))).await;
    assert!(matches!(client.respond_approval("g1".into(), "s1".into(), "p1".into(), "once".into(), Some(1)).await,
        Err(HermesError::Unavailable { .. })));
    assert!(fake.requests("approval.respond").is_empty());
    fake.assert_contract();
}

/// §3o.A: a history read replaces the app's rows, and a card the app already has is not delivered
/// twice, so the snapshot hands the waiting cards back.
#[tokio::test]
async fn a_history_read_hands_back_the_cards_still_waiting() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| s.sessions.get_mut("s1").unwrap().generation = 7);
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.raise_approval("s1", "wait", "ls");
    fake.raise_clarify("s1", "ask", "Which?", &["a", "b"]);
    recorder.wait("cards", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ClarifyRequested { .. })))).await;
    let live: Vec<SessionEvent> = recorder.session("g1", "s1").into_iter()
        .filter(|e| matches!(e, SessionEvent::ApprovalRequested { .. } | SessionEvent::ClarifyRequested { .. })).collect();
    assert_eq!(live.len(), 2);

    let snap = client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    // Not delivered a second time: the snapshot is the only way back.
    assert_eq!(recorder.session("g1", "s1").iter().filter(|e| is_approval(e, "wait")).count(), 1);
    assert_eq!(snap.open_prompts.len(), 2);
    let SessionEvent::ApprovalRequested { prompt: card } = &snap.open_prompts[0] else { panic!("{:?}", snap.open_prompts) };
    let SessionEvent::ApprovalRequested { prompt: seen } = &live[0] else { panic!("{live:?}") };
    assert!(card.replayed && !seen.replayed);
    assert_eq!((card.prompt_id.as_str(), card.execution_generation, card.command.as_str()), ("wait", Some(7), "ls"));
    assert_eq!(card.choices, seen.choices);
    assert!(matches!(&snap.open_prompts[1], SessionEvent::ClarifyRequested { prompt } if prompt.request_id == "ask" && prompt.replayed));

    // The card answers with the id and generation the user saw.
    client.respond_approval("g1".into(), "s1".into(), card.prompt_id.clone(), "once".into(), card.execution_generation).await.unwrap();
    assert_eq!(fake.requests("approval.respond")[0], json!({"session_id":"s1","prompt_id":"wait","execution_generation":7,"choice":"once"}));

    // A card the gateway no longer lists is not handed back.
    fake.with(|s| s.sessions.get_mut("s1").unwrap().prompts.clear());
    let snap = client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    assert!(snap.open_prompts.is_empty(), "{:?}", snap.open_prompts);
    fake.assert_contract();
}

/// §3o.A: a chat opened cold gets its waiting card both as an event and in the snapshot.
#[tokio::test]
async fn a_cold_history_read_lists_the_waiting_card() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.raise_approval("s1", "wait", "ls");
    let snap = client.resume_session("g1".into(), "s1".into(), None, true).await.unwrap();
    assert_eq!(recorder.session("g1", "s1").iter().filter(|e| is_approval(e, "wait")).count(), 1);
    assert!(matches!(&snap.open_prompts[..], [SessionEvent::ApprovalRequested { prompt }] if prompt.prompt_id == "wait" && prompt.replayed));
    fake.assert_contract();
}
