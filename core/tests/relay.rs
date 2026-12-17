//! The bot-to-bot relay across two gateways (Batch 7), end to end against two fake owners: the
//! roster push, drain → deliver → reply, exactly once across a reconnect, the terminal answers, and
//! the background loop woken by `bot_relay.outbox.pending`. Every frame is contract-checked.

mod support;

use std::sync::Arc;

use hermes_core::HermesClient;
use serde_json::json;
use support::{client_with, eventually, gateway, FakeGateway, FakeOptions};

async fn two() -> (FakeGateway, FakeGateway, Arc<HermesClient>) {
    let a = FakeGateway::start(FakeOptions::default()).await;
    let b = FakeGateway::start(FakeOptions::default()).await;
    let (client, _) = client_with(&[gateway("a", &a.endpoint(), Some("tkt")), gateway("b", &b.endpoint(), Some("tkt"))]);
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();
    (a, b, client)
}

const ID: &str = "0123456789abcdef0123456789abcdef";

/// Each gateway is told about the bots on the *other* one (with the default bot as `hermes`), over
/// its own home's socket and with no `profile` key.
#[tokio::test]
async fn each_gateway_learns_the_other_gateways_bots() {
    let (a, b, client) = two().await;
    let pass = client.clone().bot_relay_pass().await;
    assert_eq!((pass.routes, pass.synced), (2, 2));
    let roster = a.with(|s| s.relay.roster.clone()).unwrap();
    let rows = roster.as_array().unwrap();
    assert!(rows.iter().all(|r| r["connection_id"] == "b"), "{roster}");
    assert!(rows.iter().any(|r| r["profile"] == "default" && r["handle"] == "hermes"), "{roster}");
    assert!(b.with(|s| s.relay.roster.clone()).unwrap().as_array().unwrap().iter().all(|r| r["connection_id"] == "a"));
    let sync = a.requests("bot_relay.roster.sync").pop().unwrap();
    assert!(sync.get("profile").is_none(), "{sync}");
    // Not due again within the minute.
    assert_eq!(client.clone().bot_relay_pass().await.synced, 0);
    a.assert_contract();
    b.assert_contract();
}

/// One gateway: nothing to relay to, so its roster is cleared once.
#[tokio::test]
async fn a_lone_gateway_has_its_roster_cleared_once() {
    let a = FakeGateway::start(FakeOptions::default()).await;
    let (client, _) = client_with(&[gateway("a", &a.endpoint(), Some("tkt"))]);
    client.connect("a".into()).await.unwrap();
    client.clone().bot_relay_pass().await;
    client.clone().bot_relay_pass().await;
    assert_eq!(a.with(|s| (s.relay.roster.clone(), s.relay.roster_syncs)), (Some(json!([])), 1));
}

/// Acceptance: an envelope drained on A is delivered on B and its answer posted on A exactly once,
/// although B's socket dropped after it admitted the turn and before it answered: the next pass finds
/// the envelope replayed by A's drain, delivers the same id again, B answers from its receipt, and
/// A gets one reply.
#[tokio::test]
async fn an_envelope_is_delivered_and_answered_exactly_once_across_a_reconnect() {
    let (a, b, client) = two().await;
    a.with(|s| s.relay_enqueue(ID, "default", "b", "work", "Message from 🤖 Hermes (@hermes): ping"));
    b.with(|s| s.relay.drop_after_deliver = true);

    let first = client.clone().bot_relay_pass().await;
    assert_eq!((first.drained, first.delivered, first.waiting), (1, 0, 1), "{first:?}");
    assert_eq!(b.with(|s| s.relay.admissions), 1);
    assert!(a.with(|s| s.relay.replies.is_empty()));

    eventually(|| client.is_connected("b".into()).then_some(())).await.expect("b reconnects");
    let second = client.clone().bot_relay_pass().await;
    assert_eq!((second.drained, second.delivered, second.waiting), (1, 1, 0), "{second:?}");
    let third = client.clone().bot_relay_pass().await;
    assert_eq!((third.drained, third.delivered), (0, 0));

    assert_eq!(b.with(|s| s.relay.admissions), 1, "one turn on B");
    let delivers = b.requests("bot_relay.deliver");
    assert_eq!(delivers.iter().map(|d| d["id"].clone()).collect::<Vec<_>>(), [json!(ID), json!(ID)], "the same id both times");
    assert_eq!(delivers[0]["profile"], "work");
    assert_eq!(delivers[0]["author"], json!({"id": "bot:a/default", "name": "hermes", "is_bot": true}));
    assert_eq!(delivers[0]["message"], "Message from 🤖 Hermes (@hermes@a): ping");
    assert_eq!(a.with(|s| (s.relay.reply_calls, s.relay.replies[ID]["reply"].clone())), (1, json!("pong")));
    a.assert_contract();
    b.assert_contract();
}

/// A target gateway this app is not connected to, and a typed refusal there, are answered as
/// failures (the sender's turn learns it); an owner mid-restart (`runtime_unavailable`) and a
/// still-running turn (`queued`) are asked again later.
#[tokio::test]
async fn terminal_and_retried_outcomes() {
    let (a, b, client) = two().await;
    a.with(|s| s.relay_enqueue(ID, "work", "nowhere", "work", "hi"));
    client.clone().bot_relay_pass().await;
    let reply = a.with(|s| s.relay.replies[ID].clone());
    assert!(reply["error"].as_str().unwrap().contains("'nowhere' is not connected"), "{reply}");

    let queued = "1123456789abcdef0123456789abcdef";
    b.with(|s| s.relay.outcome = "queued".into());
    a.with(|s| s.relay_enqueue(queued, "work", "b", "work", "hi"));
    assert_eq!(client.clone().bot_relay_pass().await.waiting, 1);
    b.with(|s| s.relay.outcome = "runtime_unavailable".into());
    let restarting = "2123456789abcdef0123456789abcdef";
    a.with(|s| s.relay_enqueue(restarting, "work", "b", "default", "hi"));
    assert_eq!(client.clone().bot_relay_pass().await.waiting, 2);
    assert!(a.with(|s| !s.relay.replies.contains_key(restarting)));

    b.with(|s| s.relay.outcome = "profile_mismatch".into());
    let refused = "3123456789abcdef0123456789abcdef";
    a.with(|s| s.relay_enqueue(refused, "work", "b", "ghost", "hi"));
    client.clone().bot_relay_pass().await;
    assert_eq!(a.with(|s| s.relay.replies[refused]["reason"].clone()), json!("profile_mismatch"));
    a.assert_contract();
    b.assert_contract();
}

/// Switched on, the relay runs by itself: a `bot_relay.outbox.pending` push drains and delivers
/// without waiting for the 30-second poll. Switched off, it stops.
#[tokio::test]
async fn the_relay_runs_on_pushes_once_switched_on() {
    let (a, b, client) = two().await;
    client.clone().set_bot_relay(true).await;
    eventually(|| a.with(|s| (s.relay.roster_syncs > 0).then_some(()))).await.expect("the first pass");
    a.with(|s| s.relay_enqueue(ID, "default", "b", "default", "hello"));
    a.broadcast("bot_relay.outbox.pending", json!({}));
    eventually(|| a.with(|s| s.relay.replies.get(ID).cloned())).await.expect("delivered after the push");
    assert_eq!(b.with(|s| s.relay.admissions), 1);
    assert!(client.bot_relay_status().enabled);
    client.clone().set_bot_relay(false).await;
    assert!(!client.bot_relay_status().enabled);
}

/// Foregrounding probes `relay.bound` sockets too; disconnecting or removing a gateway drops its
/// bound sockets while leaving other gateways' routes intact.
#[tokio::test]
async fn bound_relay_sockets_are_probed_on_foreground_and_dropped_on_disconnect_and_removal() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    async fn spawn_control(api_port: u16) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let minted = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            loop {
                let Ok((tcp, _)) = listener.accept().await else { break };
                let minted = minted.clone();
                tokio::spawn(async move {
                    let (read, mut write) = tcp.into_split();
                    let mut line = String::new();
                    if BufReader::new(read).read_line(&mut line).await.is_err() {
                        return;
                    }
                    let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else { return };
                    let result = match req["verb"].as_str() {
                        Some("identify") => json!({
                            "runtime_protocol": 1, "state": "ready", "hermes_home": "/home/ana/.hermes",
                            "api_origin": format!("http://127.0.0.1:{api_port}"), "instance_id": "inst-a",
                            "capabilities": ["session-authority-v1"],
                            "served_profiles": [
                                {"home": "/home/ana/.hermes", "profile_id": "/home/ana/.hermes"},
                                {"home": "/home/ana/.hermes/profiles/work", "profile_id": "/home/ana/.hermes/profiles/work"},
                            ],
                        }),
                        Some("session-ticket") => {
                            let n = minted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                            json!({
                                "ticket": format!("Tk-relay-{n}"),
                                "expires_in_seconds": 30,
                                "instance_id": "inst-a",
                                "profile_id": req["params"]["profile_id"],
                                "runtime_protocol": 1,
                            })
                        }
                        _ => json!({}),
                    };
                    let answer = json!({"ok": true, "protocol": 1, "id": req["id"], "result": result});
                    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
                });
            }
        });
        port
    }

    let opts = FakeOptions { allow_multiple_connections: true, ..FakeOptions::default() };
    let a = FakeGateway::start(opts.clone()).await;
    let b = FakeGateway::start(opts).await;
    let control_a = spawn_control(a.port).await;
    let control_b = spawn_control(b.port).await;

    let mut gw_a = gateway("a", "ws://127.0.0.1:8642/api/ws", None);
    gw_a.mode = "ssh".into();
    gw_a.ssh_host = Some("box-a".into());
    let mut gw_b = gateway("b", "ws://127.0.0.1:8642/api/ws", None);
    gw_b.mode = "ssh".into();
    gw_b.ssh_host = Some("box-b".into());

    let manager = hermes_core::MultiGatewayManager::in_memory();
    manager.add_gateway(gw_a).unwrap();
    manager.add_gateway(gw_b).unwrap();
    let client = HermesClient::new(manager.clone());
    // Long heartbeat interval so background heartbeats do not mask foreground liveness probes.
    let mut policy = support::fast_policy();
    policy.heartbeat_interval_ms = 60_000;
    policy.heartbeat_deadline_ms = 5_000;
    client.set_connection_policy(policy);
    client.connect_tunneled("a".into(), a.port, Some(control_a)).await.unwrap();
    client.connect_tunneled("b".into(), b.port, Some(control_b)).await.unwrap();

    // A relay pass over control-socket gateways opens bound per-profile sockets (`default` + `work`).
    let pass = client.clone().bot_relay_pass().await;
    assert_eq!(pass.routes, 4, "{pass:?} status={:?}", client.bot_relay_status());

    // Foregrounding probes both the main socket AND the 2 bound sockets on gateway `a` (3 pings)
    // and gateway `b` (3 pings).
    let a_before = a.requests("gateway.ping").len();
    let b_before = b.requests("gateway.ping").len();
    client.app_foregrounded().await;
    assert_eq!(
        a.requests("gateway.ping").len() - a_before,
        3,
        "expected main + 2 bound relay sockets on `a` to be pinged on foreground"
    );
    assert_eq!(
        b.requests("gateway.ping").len() - b_before,
        3,
        "expected main + 2 bound relay sockets on `b` to be pinged on foreground"
    );

    // Disconnecting `a` drops `a`'s bound sockets while keeping `b`'s bound sockets intact.
    client.disconnect("a".into());
    let a_before = a.requests("gateway.ping").len();
    let b_before = b.requests("gateway.ping").len();
    client.app_foregrounded().await;
    assert_eq!(a.requests("gateway.ping").len() - a_before, 0, "disconnected `a` gets no pings");
    assert_eq!(b.requests("gateway.ping").len() - b_before, 3, "`b` keeps main + 2 bound sockets");

    // Reconnecting `a` and removing it from the manager (even without calling `disconnect`) drops
    // its bound entries on the next foreground/liveness check (only main socket still open -> 1 ping).
    client.connect_tunneled("a".into(), a.port, Some(control_a)).await.unwrap();
    let pass = client.clone().bot_relay_pass().await;
    assert_eq!(pass.routes, 4);
    manager.remove_gateway("a".into()).unwrap();
    let a_before = a.requests("gateway.ping").len();
    let b_before = b.requests("gateway.ping").len();
    client.app_foregrounded().await;
    assert_eq!(
        a.requests("gateway.ping").len() - a_before,
        1,
        "removed `a` must have 0 bound sockets probed (only its unclosed main socket)"
    );
    assert_eq!(b.requests("gateway.ping").len() - b_before, 3, "`b` keeps main + 2 bound sockets");

    client.disconnect_all();
    let b_before = b.requests("gateway.ping").len();
    client.app_foregrounded().await;
    assert_eq!(b.requests("gateway.ping").len() - b_before, 0);
}

/// Permanently removing a gateway purges its originating relay pins so later relay passes never
/// dispatch its queued work to a surviving target gateway (two-loopback-gateway regression).
#[tokio::test]
async fn removed_gateway_must_not_relay_queued_work_after_removal() {
    let a = FakeGateway::start(FakeOptions::default()).await;
    let b = FakeGateway::start(FakeOptions::default()).await;
    let manager =
        hermes_core::MultiGatewayManager::new(support::temp_dir().to_string_lossy().into_owned())
            .unwrap();
    manager.add_gateway(gateway("a", &a.endpoint(), Some("tkt"))).unwrap();
    manager.add_gateway(gateway("b", &b.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();
    b.with(|s| s.relay.outcome = "runtime_unavailable".into());
    a.with(|s| s.relay_enqueue(ID, "default", "b", "work", "perform queued work"));
    assert_eq!(client.clone().bot_relay_pass().await.waiting, 1);
    assert_eq!(b.with(|s| s.relay.admissions), 0);

    manager.remove_gateway("a".into()).unwrap();
    client.disconnect("a".into());
    client.group_forget_gateway("a");
    assert_eq!(client.bot_relay_status().waiting, 0, "removal must immediately purge pins");

    b.with(|s| s.relay.outcome = "settled".into());
    let pass = client.clone().bot_relay_pass().await;
    let admitted = b.with(|s| s.relay.admissions);
    client.disconnect_all();
    assert_eq!(admitted, 0, "removed gateway's work executed after removal; {pass:?}");
    assert_eq!(pass.waiting, 0, "no orphaned pin may remain waiting; {pass:?}");
    assert_eq!(b.with(|s| s.relay.roster.clone()), Some(json!([])), "surviving gateway roster must clear");
}

/// Removing a gateway without calling `disconnect` still prevents any queued or stale-socket work
/// from being drained or delivered on the surviving target gateway.
#[tokio::test]
async fn removed_gateway_with_still_open_socket_is_ignored_and_purged() {
    let a = FakeGateway::start(FakeOptions::default()).await;
    let b = FakeGateway::start(FakeOptions::default()).await;
    let manager = hermes_core::MultiGatewayManager::in_memory();
    manager.add_gateway(gateway("a", &a.endpoint(), Some("tkt"))).unwrap();
    manager.add_gateway(gateway("b", &b.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();

    b.with(|s| s.relay.outcome = "runtime_unavailable".into());
    a.with(|s| s.relay_enqueue(ID, "default", "b", "work", "queued before removal"));
    assert_eq!(client.clone().bot_relay_pass().await.waiting, 1);

    // Permanently remove `a` from the registry without disconnecting its socket first.
    manager.remove_gateway("a".into()).unwrap();
    b.with(|s| s.relay.outcome = "settled".into());
    let pass = client.clone().bot_relay_pass().await;
    client.disconnect_all();
    assert_eq!(b.with(|s| s.relay.admissions), 0, "removed sender must not dispatch; {pass:?}");
    assert_eq!(pass.waiting, 0, "pins from removed sender must be purged; {pass:?}");
}

/// A temporary sender disconnect (gateway still configured) must NOT dispatch work to the target
/// while the sender route is absent, yet must preserve the pin and succeed once reconnected.
#[tokio::test]
async fn temporary_sender_disconnect_waits_without_dispatching_and_retries_after_reconnect() {
    let a = FakeGateway::start(FakeOptions::default()).await;
    let b = FakeGateway::start(FakeOptions::default()).await;
    let manager = hermes_core::MultiGatewayManager::in_memory();
    manager.add_gateway(gateway("a", &a.endpoint(), Some("tkt"))).unwrap();
    manager.add_gateway(gateway("b", &b.endpoint(), Some("tkt"))).unwrap();
    let client = HermesClient::new(manager.clone());
    client.connect("a".into()).await.unwrap();
    client.connect("b".into()).await.unwrap();

    b.with(|s| s.relay.outcome = "runtime_unavailable".into());
    a.with(|s| s.relay_enqueue(ID, "default", "b", "work", "retry after reconnect"));
    assert_eq!(client.clone().bot_relay_pass().await.waiting, 1);
    assert_eq!(b.with(|s| s.relay.admissions), 0);

    // Temporarily disconnect `a` while leaving it registered.
    client.disconnect("a".into());
    b.with(|s| s.relay.outcome = "settled".into());
    let offline_pass = client.clone().bot_relay_pass().await;
    assert_eq!(
        b.with(|s| s.relay.admissions),
        0,
        "must not dispatch to target while sender route is absent"
    );
    assert_eq!(offline_pass.waiting, 1, "temporary disconnect must preserve pin for retry");

    // Reconnect `a`: the next pass delivers to `b` and posts the reply back to `a`.
    client.connect("a".into()).await.unwrap();
    let online_pass = client.clone().bot_relay_pass().await;
    assert_eq!(online_pass.delivered, 1);
    assert_eq!(online_pass.waiting, 0);
    assert_eq!(b.with(|s| s.relay.admissions), 1);
    assert_eq!(a.with(|s| s.relay.replies[ID]["reply"].clone()), json!("pong"));
    client.disconnect_all();
    a.assert_contract();
    b.assert_contract();
}
