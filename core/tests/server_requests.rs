//! The owner's server→client requests (`gateway/session_server_requests.py`): `sudo` and `secret`
//! cards answered with `ValueResult`, re-delivered on re-attach, withdrawn by `request.cancel`;
//! requests the app has no card for left unanswered, so another attached viewer settles them.
//! The fake settles a request on the first response frame of any viewer, an error included, as the
//! owner does. Every frame the core sends is contract-validated.

mod support;

use hermes_core::{HermesError, SessionEvent};
use serde_json::json;
use support::{connected, eventually, FakeOptions, Heard};

fn sudo_card(h: &[Heard], id: &str) -> Option<hermes_core::SudoPrompt> {
    h.iter().find_map(|x| match x {
        Heard::Session(_, _, SessionEvent::SudoRequested { prompt }) if prompt.request_id == id => Some(prompt.clone()),
        _ => None,
    })
}

fn settled_card(h: &[Heard], id: &str) -> bool {
    h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::PromptSettled { prompt_id }) if prompt_id == id))
}

#[tokio::test]
async fn sudo_and_secret_cards_round_trip_a_value_and_cancel_answers_empty() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    // sudo: the redacted command rides the card; the password goes back as `{value}`.
    fake.send_server_request("srq-sudo1", "sudo", json!({"session_id": "s1", "command": "sudo apt-get install -y jq"}));
    let heard = recorder.wait("sudo card", |h| sudo_card(h, "srq-sudo1").is_some()).await;
    let card = sudo_card(&heard, "srq-sudo1").unwrap();
    assert_eq!((card.command.as_str(), card.replayed), ("sudo apt-get install -y jq", false));
    client.respond_sudo("g1".into(), "srq-sudo1".into(), "hunter2".into()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-sudo1")).await, Some(("app".into(), Some(json!({"value": "hunter2"})))));
    recorder.wait("sudo settled", |h| settled_card(h, "srq-sudo1")).await;

    // secret: env var and prompt on the card; the value goes back as `{value}`.
    fake.send_server_request("srq-key1", "secret", json!({"session_id": "s1", "env_var": "TAVILY_API_KEY", "prompt": "Tavily API key", "metadata": null}));
    let heard = recorder
        .wait("secret card", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SecretRequested { .. }))))
        .await;
    let card = heard
        .iter()
        .find_map(|x| match x {
            Heard::Session(_, _, SessionEvent::SecretRequested { prompt }) => Some(prompt.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!((card.request_id.as_str(), card.env_var.as_str(), card.prompt.as_str()), ("srq-key1", "TAVILY_API_KEY", "Tavily API key"));
    // A sudo answer cannot be sent to a secret card.
    let err = client.respond_sudo("g1".into(), "srq-key1".into(), "x".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    client.respond_secret("g1".into(), "srq-key1".into(), "tvly-123".into()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-key1")).await, Some(("app".into(), Some(json!({"value": "tvly-123"})))));

    // Cancel is desktop's empty value (`prompt-overlays.tsx` SudoDialog / SecretDialog), never an error.
    fake.send_server_request("srq-sudo2", "sudo", json!({"session_id": "s1", "command": ""}));
    recorder.wait("second sudo card", |h| sudo_card(h, "srq-sudo2").is_some()).await;
    client.respond_sudo("g1".into(), "srq-sudo2".into(), String::new()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-sudo2")).await, Some(("app".into(), Some(json!({"value": ""})))));
    fake.send_server_request("srq-key2", "secret", json!({"session_id": "s1", "env_var": "X_TOKEN", "prompt": "X token"}));
    recorder
        .wait("second secret card", |h| {
            h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SecretRequested { prompt }) if prompt.request_id == "srq-key2"))
        })
        .await;
    client.respond_secret("g1".into(), "srq-key2".into(), String::new()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-key2")).await, Some(("app".into(), Some(json!({"value": ""})))));

    // An answered card cannot be answered twice.
    let err = client.respond_sudo("g1".into(), "srq-sudo1".into(), "again".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    assert_eq!(fake.responses().iter().filter(|r| r["id"] == "srq-sudo1").count(), 1);
    fake.assert_contract();
}

#[tokio::test]
async fn an_unsupported_server_request_gets_no_reply_and_the_other_viewers_answer_settles_it() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    // A desktop is attached to the same session.
    fake.attach_other_viewer("s1");

    // Requests the app has no card for: a desktop bridge and a vault prompt.
    fake.send_server_request("srq-read", "preview.read", json!({"session_id": "s1", "start": 0, "count": 100}));
    fake.send_server_request("srq-vault", "vault.unlock_prompt", json!({"session_id": "s1", "backend": "bitwarden", "display_name": "Bitwarden"}));
    // Frames are read in order: once this card is up, the two before it were handled.
    fake.send_server_request("srq-sudo", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    recorder.wait("sudo card", |h| sudo_card(h, "srq-sudo").is_some()).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(fake.responses().is_empty(), "no reply to a request the app cannot answer: {:?}", fake.responses());
    assert_eq!(fake.settled("srq-read"), None, "still open for another viewer");
    // Not answered, but told: a passive notice the app cannot answer (P2-3).
    let unsupported: Vec<(String, String)> = recorder
        .session("g1", "s1")
        .into_iter()
        .filter_map(|e| match e {
            SessionEvent::ServerRequestUnsupported { request_id, method } => Some((request_id, method)),
            _ => None,
        })
        .collect();
    assert_eq!(unsupported, vec![("srq-read".to_owned(), "preview.read".to_owned()), ("srq-vault".to_owned(), "vault.unlock_prompt".to_owned())]);

    // The second viewer (a desktop showing the preview) answers: its answer is the one that settles,
    // and the notice here goes with the owner's `request.cancel reason: resolved`.
    assert!(fake.other_viewer_answers("srq-read", Some(json!({"value": "page text"}))));
    assert_eq!(fake.settled("srq-read"), Some(("other".into(), Some(json!({"value": "page text"})))));
    recorder.wait("notice withdrawn", |h| settled_card(h, "srq-read")).await;
    assert!(fake.other_viewer_answers("srq-vault", Some(json!({"value": ""}))));

    // Two viewers on one sudo card: the other viewer answers first, so this app's card is withdrawn
    // (`request.cancel reason: resolved`) and nothing more is sent.
    assert!(fake.other_viewer_answers("srq-sudo", Some(json!({"value": "from-desktop"}))));
    recorder.wait("sudo withdrawn", |h| settled_card(h, "srq-sudo")).await;
    let err = client.respond_sudo("g1".into(), "srq-sudo".into(), "late".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    assert_eq!(fake.settled("srq-sudo"), Some(("other".into(), Some(json!({"value": "from-desktop"})))));
    assert!(fake.responses().is_empty(), "{:?}", fake.responses());

    // And the other way round: this app answers first, the other viewer's later answer is dropped.
    fake.send_server_request("srq-sudo-b", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    recorder.wait("second sudo card", |h| sudo_card(h, "srq-sudo-b").is_some()).await;
    client.respond_sudo("g1".into(), "srq-sudo-b".into(), "mine".into()).await.unwrap();
    eventually(|| fake.settled("srq-sudo-b")).await.unwrap();
    assert!(!fake.other_viewer_answers("srq-sudo-b", Some(json!({"value": "theirs"}))));
    assert_eq!(fake.settled("srq-sudo-b"), Some(("app".into(), Some(json!({"value": "mine"})))));
    fake.assert_contract();
}

#[tokio::test]
async fn sudo_and_secret_cards_come_back_on_reattach_and_go_with_request_cancel() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();

    // Delivered live; then the socket drops before an answer. The owner keeps the request open
    // (the agent still waits) and the re-attach's `open_requests` hands it back.
    fake.send_server_request("srq-sudo", "sudo", json!({"session_id": "s1", "command": "sudo systemctl restart nginx"}));
    fake.send_server_request("srq-key", "secret", json!({"session_id": "s1", "env_var": "API_KEY", "prompt": "API key"}));
    recorder.wait("live sudo", |h| sudo_card(h, "srq-sudo").is_some_and(|c| !c.replayed)).await;
    recorder
        .wait("live secret", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SecretRequested { prompt }) if prompt.request_id == "srq-key")))
        .await;
    fake.drop_connection();
    let heard = recorder
        .wait("re-delivered sudo", |h| h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SudoRequested { prompt }) if prompt.request_id == "srq-sudo" && prompt.replayed)))
        .await;
    assert!(heard.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SudoRequested { prompt }) if prompt.replayed)));
    recorder
        .wait("re-delivered secret", |h| {
            h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SecretRequested { prompt }) if prompt.request_id == "srq-key" && prompt.replayed))
        })
        .await;
    eventually(|| fake.is_subscribed("s1").then_some(())).await.unwrap();
    // Answered on the new socket, which is attached to the session, so it settles.
    client.respond_sudo("g1".into(), "srq-sudo".into(), "pw".into()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-sudo")).await, Some(("app".into(), Some(json!({"value": "pw"})))));

    // The owner's deadline withdraws the secret card; answering it afterwards sends nothing.
    fake.withdraw_server_request("srq-key", "timeout");
    recorder.wait("secret withdrawn", |h| settled_card(h, "srq-key")).await;
    let err = client.respond_secret("g1".into(), "srq-key".into(), "late".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    assert!(fake.responses().iter().all(|r| r["id"] != "srq-key"));
    fake.assert_contract();
}

/// A card whose request ended while no `request.cancel` could reach the app (the gateway restarted;
/// an automatic window request is never handed back, `local_desktop_ui.py:212-219`) goes when the
/// next snapshot's `open_requests`, the whole list of what still waits, no longer names it.
#[tokio::test]
async fn cards_the_next_snapshot_no_longer_lists_are_withdrawn() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.send_server_request("srq-sudo", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    fake.send_server_request("srq-read", "terminal.read", json!({"session_id": "s1", "count": 50}));
    fake.send_server_request("srq-key", "secret", json!({"session_id": "s1", "env_var": "K", "prompt": "K"}));
    recorder.wait("all three", |h| sudo_card(h, "srq-sudo").is_some()
        && h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ServerRequestUnsupported { request_id, .. }) if request_id == "srq-read"))
        && h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::SecretRequested { .. })))).await;
    fake.with(|s| {
        s.drop_connection();
        // The owner lost the sudo request without telling anyone (a restart); the secret still waits.
        s.forget_server_request("srq-sudo");
    });
    recorder.wait("the stale sudo withdrawn", |h| settled_card(h, "srq-sudo")).await;
    assert!(!settled_card(&recorder.all(), "srq-key"), "a request still listed stays");
    // A window request is never listed (`replay=False`) yet may still wait: its notice is not
    // pruned by a snapshot; its `request.cancel` takes it (review P3-3).
    assert!(!settled_card(&recorder.all(), "srq-read"));
    fake.withdraw_server_request("srq-read", "timeout");
    recorder.wait("the window notice withdrawn by its cancel", |h| settled_card(h, "srq-read")).await;
    eventually(|| fake.is_subscribed("s1").then_some(())).await.unwrap();
    let err = client.respond_sudo("g1".into(), "srq-sudo".into(), "pw".into()).await.unwrap_err();
    assert!(matches!(err, HermesError::Unavailable { .. }), "{err:?}");
    client.respond_secret("g1".into(), "srq-key".into(), "v".into()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-key")).await, Some(("app".into(), Some(json!({"value": "v"})))));
    fake.assert_contract();
}

/// A request the owner writes after listing `open_requests` but before the resume reply
/// (`session_controls.py:729-741`) arrives live, unlisted: it is not stale (review P3-4).
#[tokio::test]
async fn a_request_asked_while_the_resume_reply_is_written_is_not_withdrawn() {
    let ask = vec![("srq-race".to_owned(), "sudo".to_owned(), json!({"session_id": "s1", "command": "sudo ls"}))];
    let (fake, client, recorder) = connected(FakeOptions { ask_on_resume: ask, ..FakeOptions::default() }).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    recorder.wait("the card", |h| sudo_card(h, "srq-race").is_some()).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!settled_card(&recorder.all(), "srq-race"), "{:#?}", recorder.session("g1", "s1"));
    client.respond_sudo("g1".into(), "srq-race".into(), "pw".into()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-race")).await, Some(("app".into(), Some(json!({"value": "pw"})))));
    fake.assert_contract();
}

/// The owner's edges: with no viewer attached nothing is asked at all (`_ask`,
/// `session_server_requests.py:172-173`), and an answer from a socket no longer attached to the
/// session settles nothing (`may_settle`, `:55-69`).
#[tokio::test]
async fn nothing_is_asked_without_a_viewer_and_an_unattached_answer_settles_nothing() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.send_server_request("srq-0", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    assert_eq!(fake.settled("srq-0"), Some(("nobody".into(), None)));
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(sudo_card(&recorder.all(), "srq-0").is_none(), "never opened, so never re-delivered");

    fake.send_server_request("srq-1", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    recorder.wait("sudo card", |h| sudo_card(h, "srq-1").is_some()).await;
    client.close_session("g1".into(), "s1".into()).await.unwrap();
    eventually(|| (!fake.is_subscribed("s1")).then_some(())).await.unwrap();
    let _ = client.respond_sudo("g1".into(), "srq-1".into(), "pw".into()).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(fake.settled("srq-1"), None, "a detached socket's answer is dropped; the request still waits");
    fake.assert_contract();
}

/// A legacy sidecar drops pending approvals on an interrupt or a reap with a session-less
/// `approval.cancelled` broadcast naming the session and the queue's `request_id`s
/// (`tui_gateway/session_lifecycle.py:563-592`). Desktop clears those approval cards, or every
/// prompt of the session when no id rides along (`gateway-event/lifecycle.ts:109-132`,
/// `store/prompts.ts:524-542`). Batch 5 residual 1.
#[tokio::test]
async fn approval_cancelled_withdraws_the_named_approvals_or_every_prompt_of_the_session() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    client.resume_session("g1".into(), "s2".into(), None, false).await.unwrap();
    let approval = |id: &'static str, rid: &'static str, sid: &'static str| {
        fake.send_server_request(id, "approval", json!({"session_id": sid, "request_id": rid, "command": "rm -rf build"}));
    };
    approval("srq-a1", "r1", "s1");
    approval("srq-a2", "r2", "s1");
    approval("srq-b1", "r1", "s2");
    fake.send_server_request("srq-sudo", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    let card = |h: &[Heard], id: &str| {
        h.iter().any(|x| matches!(x, Heard::Session(_, _, SessionEvent::ApprovalRequested { prompt }) if prompt.prompt_id == id))
    };
    recorder.wait("the cards", |h| card(h, "srq-a1") && card(h, "srq-a2") && card(h, "srq-b1") && sudo_card(h, "srq-sudo").is_some()).await;

    // Named ids settle only that session's matching approvals (the card id is the request's
    // JSON-RPC id; the payload's `request_id` is the queue's).
    let cancelled = |rids: serde_json::Value| {
        json!({"session_id": "s1", "stored_session_id": "stored-s1", "reason": "interrupt", "cancelled_count": 1, "request_ids": rids})
    };
    fake.broadcast("approval.cancelled", cancelled(json!(["r1"])));
    recorder.wait("srq-a1 settled", |h| settled_card(h, "srq-a1")).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let all = recorder.all();
    assert!(!settled_card(&all, "srq-a2") && !settled_card(&all, "srq-b1") && !settled_card(&all, "srq-sudo"), "{all:#?}");

    // No ids: every prompt of the session goes (approval, sudo, secret), not other sessions'.
    fake.broadcast("approval.cancelled", cancelled(json!([])));
    recorder.wait("the rest of s1", |h| settled_card(h, "srq-a2") && settled_card(h, "srq-sudo")).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!settled_card(&recorder.all(), "srq-b1"));
    // A blank session id names nothing.
    fake.broadcast("approval.cancelled", json!({"session_id": "", "stored_session_id": "", "reason": "x", "cancelled_count": 0, "request_ids": []}));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!settled_card(&recorder.all(), "srq-b1"));
    assert!(fake.responses().is_empty(), "a withdrawn card is not answered: {:?}", fake.responses());
    fake.assert_contract();
}

/// Closing a tab and reopening the session on the same socket shows its waiting prompts again:
/// every resume hands back `prompts` and `open_requests` (`session_controls.py:737-741`) so a
/// returning viewer can answer them (`session_server_requests.py:55-69`).
#[tokio::test]
async fn a_session_closed_and_reopened_on_the_same_socket_shows_its_waiting_prompts_again() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.raise_approval("s1", "p1", "rm -rf build");
    fake.send_server_request("srq-sudo", "sudo", json!({"session_id": "s1", "command": "sudo ls"}));
    fake.send_server_request("srq-vault", "vault.code", json!({"session_id": "s1", "site": "example.com"}));
    let count = |h: &[Heard], pred: &dyn Fn(&SessionEvent) -> bool| h.iter().filter(|x| matches!(x, Heard::Session(_, _, e) if pred(e))).count();
    let sudo = |e: &SessionEvent| matches!(e, SessionEvent::SudoRequested { prompt } if prompt.request_id == "srq-sudo");
    let approval = |e: &SessionEvent| matches!(e, SessionEvent::ApprovalRequested { prompt } if prompt.prompt_id == "p1");
    let vault = |e: &SessionEvent| matches!(e, SessionEvent::ServerRequestUnsupported { request_id, .. } if request_id == "srq-vault");
    recorder.wait("the first cards", |h| count(h, &sudo) == 1 && count(h, &approval) == 1 && count(h, &vault) == 1).await;

    client.close_session("g1".into(), "s1".into()).await.unwrap();
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    recorder.wait("the cards again", |h| count(h, &sudo) == 2 && count(h, &approval) == 2 && count(h, &vault) == 2).await;
    client.respond_sudo("g1".into(), "srq-sudo".into(), "pw".into()).await.unwrap();
    assert_eq!(eventually(|| fake.settled("srq-sudo")).await, Some(("app".into(), Some(json!({"value": "pw"})))));
    client.respond_approval("g1".into(), "s1".into(), "p1".into(), "deny".into(), Some(1)).await.unwrap();
    fake.assert_contract();
}
