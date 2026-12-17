//! Group chats the gateway runs (Batch 7), end to end against the fake owner (`fake/groups.rs`):
//! create / list / read by delta, `groups.changed`, the durable send journal, Stop's kept
//! `cancel_id`, pending actions, files, disband, the create intent across a lost reply, and peers
//! joining across two connections. Every frame the core sends is checked against the contract, and
//! every answer the fake gives against the contract's result schema.

mod support;

use std::sync::Arc;

use hermes_core::{
    GroupDraft, GroupEventRole, GroupMemberPick, GroupPendingAction, GroupSendOutcome, GroupsMode, HermesClient, HermesError,
    MultiGatewayManager,
};
use serde_json::{json, Value};
use support::fake::FakeLend;
use support::{client_with, connected, fast_policy, gateway, FakeGateway, FakeOptions, Heard, Listener, Recorder};

fn pick(gateway_id: &str, profile: &str) -> GroupMemberPick {
    GroupMemberPick { gateway_id: gateway_id.into(), profile: profile.into(), handle: profile.into(), display_name: None, connection_label: Some(gateway_id.to_uppercase()) }
}

fn draft(text: &str) -> GroupDraft {
    GroupDraft { text: text.into(), thread_id: None, attachments: vec![] }
}

async fn room(client: &HermesClient) -> String {
    client.group_create("g1".into(), None, "Team".into(), vec![pick("g1", "work"), pick("g1", "default")]).await.unwrap().room.room_id
}

fn kinds(events: &[hermes_core::GroupEvent]) -> Vec<String> {
    events.iter().map(|e| e.kind.clone()).collect()
}

// MARK: - Rooms and reads

/// Capabilities name the canonical mode and the methods; a create seats local bots as their own
/// profiles; the list shows the room; a first read is the whole log, the next only what is new.
#[tokio::test]
async fn a_room_is_created_listed_and_read_by_delta() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let caps = client.group_capabilities("g1".into(), None).await.unwrap();
    assert_eq!(caps.mode, GroupsMode::Canonical);
    assert!(caps.methods.as_ref().is_some_and(|m| m.iter().any(|m| m == "groups.peer.register")) && caps.seats_peers);
    assert_eq!(caps.seatable_profiles.as_deref().map(|p| p.len()), Some(2));

    let made = client.group_create("g1".into(), None, "Team".into(), vec![pick("g1", "work"), pick("g1", "default")]).await.unwrap();
    assert!(made.unjoined.is_empty());
    let create = fake.requests("groups.create").pop().unwrap();
    assert_eq!(create["members"][0], json!({"member_id": "work", "profile": "work", "handle": "work", "target": {"kind": "local", "profile": "work"}}));
    let listed = client.group_rooms("g1".into(), None).await.unwrap();
    assert_eq!(listed.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Team"]);

    let id = made.room.room_id;
    let first = client.group_read("g1".into(), None, id.clone(), true).await.unwrap();
    assert!(first.replaced && first.state.driver.is_some() && first.state.change_events);
    assert_eq!(kinds(&first.events), ["room.created"]);

    fake.with(|s| s.room_member_says(&id, "work", "hello", "d1"));
    let next = client.group_read("g1".into(), None, id.clone(), false).await.unwrap();
    assert!(!next.replaced);
    assert_eq!(kinds(&next.events), ["message.member"]);
    assert_eq!((next.events[0].role, next.events[0].text.as_str(), next.events[0].member_id.as_deref()), (GroupEventRole::Message, "hello", Some("work")));
    let log = fake.requests("groups.log").pop().unwrap();
    assert_eq!(log["since_seq"], 1, "the delta starts after the cursor: {log}");

    // Nothing new: the state names no newer event, so no log page is read.
    let pages = fake.requests("groups.log").len();
    let idle = client.group_read("g1".into(), None, id, false).await.unwrap();
    assert!(idle.events.is_empty() && fake.requests("groups.log").len() == pages);
    fake.assert_contract();
}

/// Acceptance: a room moving on the gateway pushes `groups.changed` naming it, which reaches the app
/// as a gateway event, and the re-read it triggers brings exactly the new events.
#[tokio::test]
async fn a_room_re_reads_on_groups_changed() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    client.group_read("g1".into(), None, id.clone(), true).await.unwrap();
    let heard_before = recorder.all().iter().filter(|h| matches!(h, Heard::Gateway(_, t) if t == "groups.changed")).count();

    fake.with(|s| s.room_member_says(&id, "default", "a reply", "d1"));
    recorder.wait("groups.changed", |all| all.iter().filter(|h| matches!(h, Heard::Gateway(g, t) if g == "g1" && t == "groups.changed")).count() > heard_before).await;
    let read = client.group_read("g1".into(), None, id, false).await.unwrap();
    assert_eq!(kinds(&read.events), ["message.member"]);
    fake.assert_contract();
}

/// A re-hosted room (new authority epoch) or a log behind the view starts again from the first event;
/// a page with a hole is refused and leaves the cursor where it was.
#[tokio::test]
async fn a_new_epoch_restarts_the_log_and_a_hole_is_refused() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    client.group_read("g1".into(), None, id.clone(), true).await.unwrap();
    fake.with(|s| {
        s.room_member_says(&id, "work", "one", "d1");
        s.room_member_says(&id, "work", "two", "d1");
        s.groups.log_hole = true;
    });
    let refused = client.group_read("g1".into(), None, id.clone(), false).await;
    assert!(matches!(refused, Err(HermesError::Protocol { .. })), "{refused:?}");
    let recovered = client.group_read("g1".into(), None, id.clone(), false).await.unwrap();
    assert_eq!(kinds(&recovered.events), ["message.member", "message.member"]);

    fake.with(|s| {
        s.groups.epoch += 1;
        let r = s.groups.rooms.get_mut(&id).unwrap();
        r.room["authority_epoch"] = json!(2);
    });
    let rehosted = client.group_read("g1".into(), None, id, false).await.unwrap();
    assert!(rehosted.replaced);
    assert_eq!(rehosted.events.len(), 3, "the whole log again");
    fake.assert_contract();
}

/// A gateway without `groups.*` is `Unsupported` and has no rooms.
#[tokio::test]
async fn a_gateway_without_groups_has_none() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| s.groups.enabled = false);
    assert_eq!(client.group_capabilities("g1".into(), None).await.unwrap().mode, GroupsMode::Unsupported);
    assert!(client.group_rooms("g1".into(), None).await.unwrap().is_empty());
}

// MARK: - Sending

/// A send whose reply is lost is kept with its `event_id`; Retry sends the same id, which the owner
/// answers with the event it stored, so the room has the message once. A new client over the same
/// folder finds the kept send (it needs an explicit Retry).
#[tokio::test]
async fn an_uncertain_send_is_retried_with_its_event_id_and_posts_once() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = support::temp_dir();
    let open = |dir: &std::path::Path| {
        let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
        let _ = manager.add_gateway(gateway("g1", &fake.endpoint(), Some("tkt")));
        let client = HermesClient::new(manager);
        client.set_connection_policy(fast_policy());
        client.set_listener(Box::new(Listener(Arc::new(Recorder::default()))));
        client
    };
    let client = open(&dir);
    client.connect("g1".into()).await.unwrap();
    let id = room(&client).await;

    fake.with(|s| s.groups.lose_reply.insert("groups.send".into()));
    let kept = client.group_send("g1".into(), None, id.clone(), draft("ship it")).await.unwrap();
    let GroupSendOutcome::Kept { pending, .. } = kept else { panic!("{kept:?}") };
    assert_eq!((pending.text.as_str(), pending.attempts, pending.handed_back), ("ship it", 1, false));
    assert_eq!(pending.thread_id.as_deref(), Some(pending.event_id.as_str()), "a new conversation's thread is its own event id");

    // Another launch of the app finds it.
    let later = open(&dir);
    later.connect("g1".into()).await.unwrap();
    let restored = later.group_pending_send("g1".into(), None, id.clone()).unwrap();
    assert_eq!(restored.event_id, pending.event_id);
    // Retry: what was typed since is ignored while the kept send is unconfirmed.
    let sent = later.group_send("g1".into(), None, id.clone(), draft("something else")).await.unwrap();
    let GroupSendOutcome::Sent { event } = sent else { panic!("{sent:?}") };
    assert_eq!((event.text.as_str(), event.own), ("ship it", true));
    let sends = fake.requests("groups.send");
    assert_eq!(sends.iter().map(|s| s["event_id"].clone()).collect::<Vec<_>>(), [json!(pending.event_id), json!(pending.event_id)]);
    let posted = fake.with(|s| s.groups.rooms[&id].events.iter().filter(|e| e["kind"] == "message.user").count());
    assert_eq!(posted, 1, "posted once");
    assert!(later.group_pending_send("g1".into(), None, id).is_none(), "settled");
    fake.assert_contract();
}

/// A refusal before anything committed (`admitted: false`) hands the words back; the next Send
/// replaces them under a new event id. A handed-back send can be dropped; a kept one cannot.
#[tokio::test]
async fn a_refused_send_hands_the_words_back() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    fake.with(|s| s.groups.refuse_sends = 1);
    let refused = client.group_send("g1".into(), None, id.clone(), draft("too long")).await.unwrap();
    let GroupSendOutcome::HandedBack { pending, message } = refused else { panic!("{refused:?}") };
    assert!(pending.handed_back && message.contains("Edit it"), "{message}");

    let sent = client.group_send("g1".into(), None, id.clone(), draft("shorter")).await.unwrap();
    assert!(matches!(sent, GroupSendOutcome::Sent { ref event } if event.text == "shorter"), "{sent:?}");
    let ids: Vec<Value> = fake.requests("groups.send").iter().map(|s| s["event_id"].clone()).collect();
    assert_ne!(ids[0], ids[1]);

    fake.with(|s| s.groups.refuse_sends = 1);
    client.group_send("g1".into(), None, id.clone(), draft("again")).await.unwrap();
    assert!(client.group_drop_send("g1".into(), None, id.clone()).unwrap());
    fake.with(|s| s.groups.lose_reply.insert("groups.send".into()));
    client.group_send("g1".into(), None, id.clone(), draft("maybe")).await.unwrap();
    assert!(!client.group_drop_send("g1".into(), None, id).unwrap(), "a send that may have posted is kept");
    fake.assert_contract();
}

/// No driver: sending is refused with `admitted: false`, so the words come back.
#[tokio::test]
async fn a_room_without_its_driver_hands_sends_back() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    fake.with(|s| s.groups.driver = false);
    let read = client.group_read("g1".into(), None, id.clone(), true).await.unwrap();
    assert!(read.state.driver.is_none());
    let out = client.group_send("g1".into(), None, id, draft("hi")).await.unwrap();
    assert!(matches!(out, GroupSendOutcome::HandedBack { .. }), "{out:?}");
}

// MARK: - Stop and pending actions

/// Stop keeps its `cancel_id` across a lost reply; the retry fences at the same point. A fresh Stop
/// mints a new id.
#[tokio::test]
async fn stop_keeps_its_cancel_id_across_a_lost_reply() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    client.group_send("g1".into(), None, id.clone(), draft("work")).await.unwrap();
    fake.with(|s| s.groups.lose_reply.insert("groups.stop".into()));
    assert!(client.group_stop("g1".into(), None, id.clone(), false, true).await.is_err());
    assert_eq!(client.group_stop("g1".into(), None, id.clone(), false, false).await.unwrap(), 0, "the first try already stopped it");
    client.group_stop("g1".into(), None, id, true, false).await.unwrap();
    let ids: Vec<Value> = fake.requests("groups.stop").iter().map(|s| s["cancel_id"].clone()).collect();
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    fake.assert_contract();
}

/// Approvals answer the exact request with a choice the driver offered; Allow once needs a reviewable
/// command; Retry and Discard carry the execution generation.
#[tokio::test]
async fn pending_actions_are_answered_exactly() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    fake.with(|s| {
        let r = s.groups.rooms.get_mut(&id).unwrap();
        r.pending_actions = vec![
            json!({"kind": "approval", "member_id": "work", "task_id": "t1", "execution_generation": 2, "request_id": "q1",
                   "approval": {"request_id": "q1", "command": "rm -rf build", "choices": ["once", "deny"]}}),
            json!({"kind": "retry", "member_id": "default", "task_id": "t2", "execution_generation": 1}),
        ];
    });
    let state = client.group_read("g1".into(), None, id.clone(), true).await.unwrap().state;
    let actions = state.driver.unwrap().pending_actions;
    let approval = actions.iter().find(|a| a.kind == "approval").unwrap().clone();
    assert!(approval.reviewable && approval.command.as_deref() == Some("rm -rf build"));

    let mut stale = approval.clone();
    stale.choices = vec!["deny".into()];
    assert!(matches!(client.group_act("g1".into(), None, id.clone(), stale, Some("once".into()), "Work".into()).await, Err(HermesError::Unavailable { .. })));
    client.group_act("g1".into(), None, id.clone(), approval.clone(), Some("once".into()), "Work".into()).await.unwrap();
    let approve = fake.requests("groups.approve").pop().unwrap();
    assert_eq!((approve["request_id"].clone(), approve["choice"].clone(), approve["execution_generation"].clone()), (json!("q1"), json!("once"), json!(2)));
    // Answered: a second answer is refused by the owner.
    assert!(client.group_act("g1".into(), None, id.clone(), approval, Some("deny".into()), "Work".into()).await.is_err());

    let retry: GroupPendingAction = actions.into_iter().find(|a| a.kind == "retry").unwrap();
    client.group_act("g1".into(), None, id, retry, None, "Default".into()).await.unwrap();
    fake.assert_contract();
}

/// Continue, rename and context reach the owner as the contract wants them.
#[tokio::test]
async fn continue_rename_and_context() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    client.group_continue("g1".into(), None, id.clone(), "d1".into()).await.unwrap();
    let renamed = client.group_rename("g1".into(), None, id.clone(), " Launch crew ".into()).await.unwrap();
    assert_eq!(renamed.name, "Launch crew");
    assert!(client.group_set_context("g1".into(), None, id.clone(), "Ship".into(), "x".repeat(5000), None, None).await.is_err(), "notes over 4096 bytes");
    assert!(client.group_set_context("g1".into(), None, id.clone(), "Ship".into(), "".into(), Some("lead".into()), None).await.is_err(), "lead needs a member");
    let context = client.group_set_context("g1".into(), None, id.clone(), "Ship".into(), "Notes".into(), Some("lead".into()), Some("work".into())).await.unwrap();
    assert_eq!((context.routing.as_deref(), context.lead_member_id.as_deref()), (Some("lead"), Some("work")));
    let read = client.group_read("g1".into(), None, id, true).await.unwrap();
    assert!(read.events.iter().any(|e| e.role == GroupEventRole::Continued));
    fake.assert_contract();
}

/// Files upload one at a time; a message carries the five-field manifest; a committed message's file
/// downloads by its event id.
#[tokio::test]
async fn files_upload_send_and_download() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    let attachment = client.group_upload("g1".into(), None, id.clone(), "notes.txt".into(), "text/plain".into(), "aGVsbG8=".into()).await.unwrap();
    assert_eq!((attachment.kind.as_str(), attachment.name.as_str()), ("file", "notes.txt"));
    let out = client.group_send("g1".into(), None, id.clone(), GroupDraft { text: String::new(), thread_id: None, attachments: vec![attachment.clone()] }).await.unwrap();
    let GroupSendOutcome::Sent { event } = out else { panic!("{out:?}") };
    let sent = fake.requests("groups.send").pop().unwrap();
    assert_eq!(sent["payload"]["attachments"][0].as_object().unwrap().len(), 5, "{sent}");
    let bytes = client.group_download("g1".into(), None, id, event.event_id, attachment.attachment_id).await.unwrap();
    assert_eq!(bytes, b"hello");
    fake.assert_contract();
}

/// Disband is confirmed only by the matching tombstone; the room then leaves the list.
#[tokio::test]
async fn disband_ends_the_room() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    let id = room(&client).await;
    client.group_disband("g1".into(), None, id.clone()).await.unwrap();
    assert!(client.group_rooms("g1".into(), None).await.unwrap().is_empty());
    assert!(fake.requests("groups.disband")[0]["cancel_id"].is_string());
    fake.assert_contract();
}

/// A create whose reply is lost keeps its request: trying again sends the same `room_id`, which opens
/// the room the first try made, so there is one room.
#[tokio::test]
async fn a_create_keeps_its_request_across_a_lost_reply() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| s.groups.lose_reply.insert("groups.create".into()));
    let picks = vec![pick("g1", "work"), pick("g1", "default")];
    let lost = client.group_create("g1".into(), None, "Team".into(), picks.clone()).await;
    assert!(matches!(&lost, Err(HermesError::Unavailable { message }) if message.contains("may already exist")), "{lost:?}");
    let made = client.group_create("g1".into(), None, "Team".into(), picks).await.unwrap();
    let ids: Vec<Value> = fake.requests("groups.create").iter().map(|c| c["room_id"].clone()).collect();
    assert_eq!(ids, [json!(made.room.room_id.clone()), json!(made.room.room_id)]);
    assert_eq!(fake.with(|s| s.groups.rooms.len()), 1);
    // The roster is checked before anything is sent.
    let one = client.group_create("g1".into(), None, "Solo".into(), vec![pick("g1", "work")]).await;
    assert!(matches!(one, Err(HermesError::Unavailable { .. })));
    fake.assert_contract();
}

// MARK: - Peers

async fn two_gateways() -> (FakeGateway, FakeGateway, Arc<HermesClient>) {
    let home = FakeGateway::start(FakeOptions::default()).await;
    let lender = FakeGateway::start(FakeOptions::default()).await;
    lender.with(|s| {
        s.groups.install_id = "install:lender".into();
        s.groups.lend = Some(FakeLend { profile: "hermes".into(), url: "https://lender.example/room".into(), digest: "dig-1".into() });
    });
    let (client, _) = client_with(&[gateway("a", &home.endpoint(), Some("tkt")), gateway("b", &lender.endpoint(), Some("tkt"))]);
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();
    (home, lender, client)
}

/// Acceptance: a bot on another gateway joins a room across two connections. The room is created on
/// the home with the member pinned to the lender's installation and catalog; the lender mints the
/// grant (`groups.peer.invite`, as that bot's profile); the home binds it (`groups.peer.register`);
/// the room then reports the member ready. Retry seats it again after its access ended.
#[tokio::test]
async fn a_peer_joins_across_two_connections() {
    let (home, lender, client) = two_gateways().await;
    let made = client.group_create("a".into(), None, "Across".into(), vec![pick("a", "work"), pick("b", "hermes")]).await.unwrap();
    assert!(made.unjoined.is_empty(), "{:?}", made.unjoined);
    let id = made.room.room_id.clone();
    let peer = made.room.members.iter().find(|m| m.peer.is_some()).unwrap().clone();
    let pin = peer.peer.clone().unwrap();
    assert_eq!((pin.installation_id.as_str(), pin.capability_digest.as_str(), pin.profile.as_str()), ("install:lender", "dig-1", "hermes"));

    let invite = lender.requests("groups.peer.invite").pop().unwrap();
    assert_eq!((invite["profile"].clone(), invite["home_install_id"].clone(), invite["member_id"].clone()), (json!("hermes"), json!("install:home"), json!(peer.member_id)));
    assert_eq!(invite["status_ttl_seconds"], json!(30 * 86_400), "the lender grants the renewal horizon");
    let register = home.requests("groups.peer.register").pop().unwrap();
    assert!(register["grant"].as_str().unwrap().starts_with(&format!("grant.{id}.")), "{register}");
    assert_eq!(register["target_url"], json!("https://lender.example/room"));

    let state = client.group_read("a".into(), None, id.clone(), true).await.unwrap().state;
    assert_eq!(state.peers.iter().map(|p| (p.member_id.as_str(), p.status.as_str())).collect::<Vec<_>>(), [(peer.member_id.as_str(), "ready")]);

    home.with(|s| { s.groups.rooms.get_mut(&id).unwrap().peer_routes.insert(peer.member_id.clone(), "needs_reauthorization".into()); });
    client.group_rejoin_peer("a".into(), None, id.clone(), peer.member_id.clone()).await.unwrap();
    assert_eq!(lender.requests("groups.peer.invite").len(), 2);
    assert_eq!(home.with(|s| s.groups.rooms[&id].peer_routes[&peer.member_id].clone()), "ready");
    home.assert_contract();
    lender.assert_contract();
}

/// A lender that cannot host the bot is refused before anything is created, with what to change there.
#[tokio::test]
async fn a_lender_that_cannot_host_refuses_before_create() {
    let (home, lender, client) = two_gateways().await;
    lender.with(|s| s.groups.lend = None);
    let out = client.group_create("a".into(), None, "Across".into(), vec![pick("a", "work"), pick("b", "hermes")]).await;
    assert!(matches!(&out, Err(HermesError::Unavailable { message }) if message.contains("API server")), "{out:?}");
    assert!(home.requests("groups.create").is_empty());
}

/// Atomic event-id-matched drop removes a handed-back entry only when its `event_id` matches, and
/// never touches a newer handed-back entry or an unconfirmed (`handed_back = false`) entry.
#[tokio::test]
async fn group_drop_send_if_matching_checks_event_id_and_handed_back() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = support::temp_dir();
    let manager = MultiGatewayManager::new(dir.to_string_lossy().into_owned()).unwrap();
    manager.add_gateway(gateway("g1", &fake.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager);
    client.set_connection_policy(fast_policy());
    client.connect("g1".into()).await.unwrap();
    let id = room(&client).await;

    // First refused send -> handed back with `ev1`.
    fake.with(|s| s.groups.refuse_sends = 1);
    let GroupSendOutcome::HandedBack { pending: first, .. } =
        client.group_send("g1".into(), None, id.clone(), draft("draft 1")).await.unwrap()
    else {
        panic!("expected HandedBack");
    };
    assert!(!hermes_core::group_drop_send_if_matching(
        client.clone(),
        "g1".into(),
        None,
        id.clone(),
        "wrong-event-id".into(),
    )
    .unwrap());
    assert_eq!(
        client.group_pending_send("g1".into(), None, id.clone()).unwrap().event_id,
        first.event_id
    );

    // Second refused send replaces journal with `ev2`; dropping stale `ev1` must leave `ev2` intact.
    fake.with(|s| s.groups.refuse_sends = 1);
    let GroupSendOutcome::HandedBack { pending: second, .. } =
        client.group_send("g1".into(), None, id.clone(), draft("draft 2")).await.unwrap()
    else {
        panic!("expected HandedBack");
    };
    assert_ne!(first.event_id, second.event_id);
    assert!(!client
        .group_drop_send_if_matching("g1".into(), None, id.clone(), first.event_id)
        .unwrap());
    assert_eq!(
        client.group_pending_send("g1".into(), None, id.clone()).unwrap().event_id,
        second.event_id
    );

    // Dropping matching `ev2` succeeds and clears the journal.
    assert!(hermes_core::group_drop_send_if_matching(
        client.clone(),
        "g1".into(),
        None,
        id.clone(),
        second.event_id,
    )
    .unwrap());
    assert!(client.group_pending_send("g1".into(), None, id.clone()).is_none());

    // An unconfirmed (`Kept`, handed_back = false) send is never dropped even with matching event_id.
    fake.with(|s| s.groups.lose_reply.insert("groups.send".into()));
    let GroupSendOutcome::Kept { pending: kept, .. } =
        client.group_send("g1".into(), None, id.clone(), draft("maybe sent")).await.unwrap()
    else {
        panic!("expected Kept");
    };
    assert!(!client
        .group_drop_send_if_matching("g1".into(), None, id.clone(), kept.event_id.clone())
        .unwrap());
    assert_eq!(
        client.group_pending_send("g1".into(), None, id).unwrap().event_id,
        kept.event_id
    );
    fake.assert_contract();
}

/// Gateway-scoped `group_forget_gateway` and `MultiGatewayManager::remove_gateway` both sweep
/// persisted send-journal entries for rooms that were never loaded in memory, without disturbing
/// other gateways' journals.
#[tokio::test]
async fn group_forget_gateway_and_remove_gateway_sweep_unloaded_journals() {
    let fake_a = FakeGateway::start(FakeOptions::default()).await;
    let fake_b = FakeGateway::start(FakeOptions::default()).await;
    let dir = support::temp_dir();
    let dir_str = dir.to_string_lossy().into_owned();

    let manager = MultiGatewayManager::new(dir_str.clone()).unwrap();
    manager.add_gateway(gateway("g1", &fake_a.endpoint(), Some("tkt"))).unwrap();
    manager.add_gateway(gateway("g2", &fake_b.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager);
    client.set_connection_policy(fast_policy());
    client.connect("g1".into()).await.unwrap();
    client.connect("g2".into()).await.unwrap();

    let r1 = client
        .group_create("g1".into(), None, "Room 1".into(), vec![pick("g1", "work"), pick("g1", "default")])
        .await
        .unwrap()
        .room
        .room_id;
    let r2 = client
        .group_create("g1".into(), None, "Room 2".into(), vec![pick("g1", "work"), pick("g1", "default")])
        .await
        .unwrap()
        .room
        .room_id;
    let r_other = client
        .group_create("g2".into(), None, "Other".into(), vec![pick("g2", "work"), pick("g2", "default")])
        .await
        .unwrap()
        .room
        .room_id;

    fake_a.with(|s| s.groups.refuse_sends = 2);
    fake_b.with(|s| s.groups.refuse_sends = 1);
    client.group_send("g1".into(), None, r1.clone(), draft("a1")).await.unwrap();
    client.group_send("g1".into(), None, r2.clone(), draft("a2")).await.unwrap();
    client.group_send("g2".into(), None, r_other.clone(), draft("b1")).await.unwrap();
    client.disconnect_all();

    // Reopen fresh client (rooms are completely unloaded in memory) and call `group_forget_gateway`.
    let reopened_manager = MultiGatewayManager::new(dir_str.clone()).unwrap();
    let reopened = HermesClient::new(reopened_manager.clone());
    assert!(reopened.group_pending_send("g1".into(), None, r1.clone()).is_some());
    assert!(reopened.group_pending_send("g1".into(), None, r2.clone()).is_some());
    assert!(reopened.group_pending_send("g2".into(), None, r_other.clone()).is_some());

    hermes_core::group_forget_gateway(reopened.clone(), "g1".into());
    assert!(reopened.group_pending_send("g1".into(), None, r1.clone()).is_none());
    assert!(reopened.group_pending_send("g1".into(), None, r2.clone()).is_none());
    assert!(reopened.group_pending_send("g2".into(), None, r_other.clone()).is_some());

    // Now write another journal entry for g1, then remove g1 via `MultiGatewayManager::remove_gateway`
    // directly without calling `group_forget_gateway` — the on-disk journal for g1 must be swept.
    reopened.set_connection_policy(fast_policy());
    reopened.connect("g1".into()).await.unwrap();
    fake_a.with(|s| s.groups.refuse_sends = 1);
    reopened.group_send("g1".into(), None, r1.clone(), draft("a3")).await.unwrap();
    assert!(reopened.group_pending_send("g1".into(), None, r1.clone()).is_some());
    reopened.disconnect_all();

    reopened_manager.remove_gateway("g1".into()).unwrap();
    assert!(reopened.group_pending_send("g1".into(), None, r1).is_none());
    assert!(reopened.group_pending_send("g2".into(), None, r_other).is_some());
}

/// On an `admitted: false` refusal, `group_send` must never resurrect a journal entry that was
/// purged while the send was in flight, nor flip `handed_back` on a superseding entry with a
/// different `event_id`.
#[tokio::test]
async fn group_send_admitted_false_does_not_resurrect_purged_or_corrupt_superseded_journal() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let dir = support::temp_dir();
    let dir_str = dir.to_string_lossy().into_owned();
    let manager = MultiGatewayManager::new(dir_str.clone()).unwrap();
    manager.add_gateway(gateway("g1", &fake.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.set_connection_policy(fast_policy());
    client.connect("g1".into()).await.unwrap();

    let room_id = client
        .group_create("g1".into(), None, "Race Room".into(), vec![pick("g1", "work"), pick("g1", "default")])
        .await
        .unwrap()
        .room
        .room_id;

    // Case 1: gateway journal is purged while `groups.send` is in flight, then `groups.send`
    // returns `admitted: false`. The purged entry must NOT be resurrected onto disk.
    let arrived1 = std::sync::Arc::new(tokio::sync::Notify::new());
    let release1 = std::sync::Arc::new(tokio::sync::Notify::new());
    fake.with(|s| {
        s.groups.refuse_sends = 1;
        s.groups.send_gate = Some((arrived1.clone(), release1.clone()));
    });
    let send_task = {
        let client = client.clone();
        let room_id = room_id.clone();
        tokio::spawn(async move { client.group_send("g1".into(), None, room_id, draft("purged draft")).await })
    };
    arrived1.notified().await;
    assert!(client.group_pending_send("g1".into(), None, room_id.clone()).is_some());
    hermes_core::group_forget_gateway(client.clone(), "g1".into());
    assert!(client.group_pending_send("g1".into(), None, room_id.clone()).is_none());
    release1.notify_one();

    let outcome = send_task.await.unwrap().unwrap();
    assert!(matches!(outcome, GroupSendOutcome::HandedBack { .. }), "{outcome:?}");
    assert!(
        client.group_pending_send("g1".into(), None, room_id.clone()).is_none(),
        "admitted:false must not resurrect a purged journal entry"
    );
    let journal_path = dir.join("group-sends.json");
    if let Ok(raw) = std::fs::read_to_string(&journal_path) {
        assert!(!raw.contains("purged draft"), "purged draft leaked back onto disk: {raw}");
    }

    // Case 2: journal entry is superseded by a newer event_id while the older `groups.send` is
    // in flight, then the older send returns `admitted: false`. The newer entry must remain intact
    // with `handed_back == false`.
    let arrived2 = std::sync::Arc::new(tokio::sync::Notify::new());
    let release2 = std::sync::Arc::new(tokio::sync::Notify::new());
    fake.with(|s| {
        s.groups.refuse_sends = 1;
        s.groups.send_gate = Some((arrived2.clone(), release2.clone()));
    });
    let stale_task = {
        let client = client.clone();
        let room_id = room_id.clone();
        tokio::spawn(async move { client.group_send("g1".into(), None, room_id, draft("stale draft")).await })
    };
    arrived2.notified().await;
    let stale_event_id = client
        .group_pending_send("g1".into(), None, room_id.clone())
        .unwrap()
        .event_id;
    // Simulate a superseding entry written to the same room key with a newer `event_id`.
    let raw = std::fs::read_to_string(&journal_path).unwrap();
    let mut parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let key = parsed["sends"]
        .as_object()
        .unwrap()
        .iter()
        .find_map(|(k, v)| (v["event_id"] == stale_event_id).then(|| k.clone()))
        .expect("journal must contain the in-flight stale_event_id");
    parsed["sends"][&key]["event_id"] = serde_json::json!("newer-event-id");
    parsed["sends"][&key]["text"] = serde_json::json!("newer draft");
    parsed["sends"][&key]["handed_back"] = serde_json::json!(false);
    std::fs::write(&journal_path, serde_json::to_string_pretty(&parsed).unwrap()).unwrap();
    release2.notify_one();

    let stale_outcome = stale_task.await.unwrap().unwrap();
    match stale_outcome {
        GroupSendOutcome::HandedBack { pending, .. } => {
            assert_eq!(pending.event_id, stale_event_id);
            assert!(pending.handed_back);
        }
        other => panic!("expected HandedBack, got {other:?}"),
    }
    let current = client.group_pending_send("g1".into(), None, room_id).unwrap();
    assert_eq!(current.event_id, "newer-event-id");
    assert_eq!(current.text, "newer draft");
    assert!(!current.handed_back, "stale refusal must not flip handed_back on a newer entry");
    client.disconnect_all();
}
