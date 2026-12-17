//! A gateway reached over SSH serves several profiles through one control socket, but each
//! ticket it mints acts for one profile only: the owner refuses a socket any other profile's
//! sessions (`gateway/session_listing.py` `stored_picker_sessions`, `profile_mismatch`). The core
//! reads and drives each other profile over a socket bound with that profile's ticket.

mod support;

use serde_json::{json, Value};
use support::control::{connected_ssh_scoped, ROOT_HOME, WORK_HOME};
use hermes_core::SessionEvent;
use support::{FakeGateway, FakeOptions, Heard};

/// `(purpose, profile_id)` of every ticket minted, in order.
fn minted(requests: &std::sync::Arc<std::sync::Mutex<Vec<Value>>>) -> Vec<(String, String)> {
    requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r["verb"] == "session-ticket")
        .map(|r| (r["params"]["purpose"].as_str().unwrap().to_owned(), r["params"]["profile_id"].as_str().unwrap().to_owned()))
        .collect()
}

fn interactive(requests: &std::sync::Arc<std::sync::Mutex<Vec<Value>>>) -> Vec<String> {
    minted(requests).into_iter().filter(|(purpose, _)| purpose == "interactive").map(|(_, id)| id).collect()
}

/// The ticket profile of the socket each `method` request arrived on, in order.
fn sockets_of(fake: &FakeGateway, method: &str) -> Vec<(Option<String>, String)> {
    fake.with(|s| {
        s.frames
            .iter()
            .filter(|(_, f)| f["method"] == method)
            .map(|(conn, f)| (f["params"]["profile"].as_str().map(str::to_owned), s.conn_tickets.get(conn).cloned().unwrap_or_default()))
            .collect()
    })
}

fn states(recorder: &support::Recorder) -> Vec<Heard> {
    recorder.all().into_iter().filter(|h| matches!(h, Heard::State(..))).collect()
}

#[tokio::test]
async fn the_sidebar_reads_each_profile_over_a_socket_bound_to_it() {
    let (fake, client, _, requests) = connected_ssh_scoped(FakeOptions::default()).await;
    fake.add_session("d1", "default");
    fake.add_session("w1", "work");

    let sidebar = client.sidebar("box".into(), 50).await.unwrap();
    for group in &sidebar {
        assert_eq!(group.error, None, "{} was refused", group.profile.name);
    }
    let ids = |name: &str| -> Vec<String> {
        sidebar.iter().find(|g| g.profile.name == name).unwrap().sessions.iter().map(|s| s.session_id.clone()).collect()
    };
    assert_eq!(ids("default"), ["d1"]);
    assert_eq!(ids("work"), ["w1"]);

    assert_eq!(interactive(&requests), [ROOT_HOME, WORK_HOME], "one bound socket for `work`, minted for it");
    for (profile, socket) in sockets_of(&fake, "session.list") {
        let want = if profile.as_deref() == Some("work") { WORK_HOME } else { ROOT_HOME };
        assert_eq!(socket, want, "session.list for {profile:?}");
    }

    // A second read reuses the bound socket.
    client.sidebar("box".into(), 50).await.unwrap();
    assert_eq!(interactive(&requests).len(), 2);
    fake.assert_contract();
}

#[tokio::test]
async fn a_profiles_chat_opens_streams_sends_and_closes_over_its_socket() {
    let (fake, client, recorder, _) = connected_ssh_scoped(FakeOptions::default()).await;
    let connected_states = states(&recorder);
    fake.add_session("w1", "work");
    fake.add_session("d1", "default");

    client.resume_session("box".into(), "w1".into(), Some("work".into()), true).await.unwrap();
    fake.publish("w1", "message.delta", json!({"text": "from work"}));
    recorder.wait("the work chat's live event", |_| !recorder.session("box", "w1").is_empty()).await;

    let receipt = client.submit_prompt("box".into(), "w1".into(), Some("work".into()), "hello".into(), Vec::new()).await.unwrap();
    assert!(!receipt.submission_id.is_empty());
    client.close_session("box".into(), "w1".into()).await.unwrap();

    for method in ["session.resume", "prompt.submit", "session.detach"] {
        let sockets = sockets_of(&fake, method);
        assert!(!sockets.is_empty(), "{method} was not sent");
        assert!(sockets.iter().all(|(_, socket)| socket == WORK_HOME), "{method} rode {sockets:?}");
    }

    // The launch profile's chats stay on the gateway's own socket.
    client.resume_session("box".into(), "d1".into(), Some("default".into()), true).await.unwrap();
    assert_eq!(sockets_of(&fake, "session.resume").last().unwrap().1, ROOT_HOME);

    // The bound socket never reports the gateway's state.
    assert_eq!(states(&recorder), connected_states);
    fake.assert_contract();
}

#[tokio::test]
async fn profile_sockets_go_with_the_gateways_socket() {
    let (fake, client, _, requests) = connected_ssh_scoped(FakeOptions::default()).await;
    fake.add_session("w1", "work");
    client.list_sessions("box".into(), Some("work".into()), None, None, None, false).await.unwrap();
    assert_eq!(interactive(&requests), [ROOT_HOME, WORK_HOME]);

    client.disconnect("box".into());
    assert!(client.list_sessions("box".into(), Some("work".into()), None, None, None, false).await.is_err());

    // A new connect (another control forward) gets new profile sockets beside it.
    let (control_port, control) = support::control::spawn_control_socket(fake.port).await;
    let ids = std::collections::HashMap::from([("default".to_owned(), ROOT_HOME.to_owned()), ("work".to_owned(), WORK_HOME.to_owned())]);
    fake.with(|s| s.ticket_scopes = Some(support::fake::TicketScopes { minted: control.clone(), ids }));
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    let rows = client.list_sessions("box".into(), Some("work".into()), None, None, None, false).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.session_id.as_str()).collect::<Vec<_>>(), ["w1"]);
    assert_eq!(interactive(&control), [ROOT_HOME, WORK_HOME]);
}

#[tokio::test]
async fn a_profile_the_gateway_does_not_serve_is_reported_as_such() {
    let (_fake, client, _, _) = connected_ssh_scoped(FakeOptions::default()).await;
    let err = client.list_sessions("box".into(), Some("ghost".into()), None, None, None, false).await.unwrap_err();
    assert!(err.to_string().contains("does not serve the profile"), "{err}");
}

#[tokio::test]
async fn prompts_raised_in_a_profiles_chat_are_answered_on_its_socket() {
    let (fake, client, recorder, _) = connected_ssh_scoped(FakeOptions::default()).await;
    fake.add_session("w1", "work");
    client.resume_session("box".into(), "w1".into(), Some("work".into()), true).await.unwrap();

    fake.raise_approval("w1", "a1", "ls");
    recorder.wait("the approval", |_| recorder.session("box", "w1").iter().any(|e| matches!(e, SessionEvent::ApprovalRequested { .. }))).await;
    client.respond_approval("box".into(), "w1".into(), "a1".into(), "once".into(), Some(1)).await.unwrap();
    assert_eq!(sockets_of(&fake, "approval.respond"), [(Some("work".to_owned()), WORK_HOME.to_owned())]);

    // A single canonical clarify's per-question lock (no session or profile in the call) is that
    // prompt's respond, on the socket that was shown it.
    fake.raise_clarify("w1", "c1", "Why?", &[]);
    recorder.wait("the clarify", |_| recorder.session("box", "w1").iter().any(|e| matches!(e, SessionEvent::ClarifyRequested { .. }))).await;
    client.lock_clarify_answer("box".into(), "c1".into(), "c1".into(), "because".into()).await.unwrap();
    assert_eq!(sockets_of(&fake, "clarify.respond"), [(Some("work".to_owned()), WORK_HOME.to_owned())]);
    assert!(fake.requests("clarify.lock").is_empty());
    fake.assert_contract();
}

#[tokio::test]
async fn a_profile_created_after_the_connect_is_reached_over_its_own_socket() {
    let fake = FakeGateway::start(FakeOptions { allow_multiple_connections: true, ..FakeOptions::default() }).await;
    let served = std::sync::Arc::new(std::sync::Mutex::new(vec![(ROOT_HOME.to_owned(), ROOT_HOME.to_owned())]));
    let (control_port, requests) = support::control::spawn_control_socket_serving(fake.port, served.clone()).await;
    let ids = std::collections::HashMap::from([("default".to_owned(), ROOT_HOME.to_owned()), ("work".to_owned(), WORK_HOME.to_owned())]);
    fake.with(|s| s.ticket_scopes = Some(support::fake::TicketScopes { minted: requests.clone(), ids }));
    let (client, _) = support::client_with(&[support::control::ssh_gateway("box")]);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();

    // `work` is created on the host while the app is connected.
    served.lock().unwrap().push((WORK_HOME.to_owned(), WORK_HOME.to_owned()));
    fake.add_session("w1", "work");
    let rows = client.list_sessions("box".into(), Some("work".into()), None, None, None, false).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.session_id.as_str()).collect::<Vec<_>>(), ["w1"]);
    assert_eq!(interactive(&requests), [ROOT_HOME, WORK_HOME]);
}

#[tokio::test]
async fn a_bound_socket_reports_only_the_session_less_events_raised_for_it() {
    let (fake, client, recorder, _) = connected_ssh_scoped(FakeOptions::default()).await;
    client.list_sessions("box".into(), Some("work".into()), None, None, None, false).await.unwrap();
    // The fake's newest socket is the bound one. A broadcast also reaches the gateway's own
    // socket (not modelled here), so the bound socket drops it; pet progress goes only to the
    // socket whose `pet.generate` raised it.
    fake.broadcast("skills.changed", json!({}));
    fake.broadcast("pet.generate.progress", json!({"token": "t", "count": 4}));
    recorder.wait("pet progress", |h| h.iter().any(|x| matches!(x, Heard::Gateway(g, e) if g == "box" && e == "pet.generate.progress"))).await;
    assert!(!recorder.all().iter().any(|x| matches!(x, Heard::Gateway(_, e) if e == "skills.changed")));
}
