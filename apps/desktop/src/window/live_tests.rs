//! The window holding several chats and gateways at once, driven without a screen against two
//! fake gateways on loopback:
//!
//! ```text
//! cargo run -p fake-gateway -- --port 47110 --stream-replies   (in tools/)
//! cargo run -p fake-gateway -- --port 47111 --stream-replies
//! cargo test live_chats -- --ignored
//! ```

use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, TestAppContext};
use hermes_core::{
    GatewayConfig, MultiGatewayManager,
    models::{ApprovalPrompt, PendingSubmission, SessionEvent},
};

use super::{Desktop, chats::Mark, compose::queued};
use crate::composing::ComposeWork;
use crate::gateway::{Request, Update};

fn registry(directory: &std::path::Path, ports: &[(&str, String)]) {
    let manager = MultiGatewayManager::new(directory.to_string_lossy().into_owned()).unwrap();
    for (index, (id, port)) in ports.iter().enumerate() {
        let mut config: GatewayConfig = serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "endpoint": format!("ws://127.0.0.1:{port}/api/ws"),
            "auth_token": "check-token", "operator_name": "Check", "is_active": index == 0,
            "mode": "remote", "credential_kind": "session_token"
        }))
        .unwrap();
        config.has_auth_token = true;
        manager.add_gateway(config).unwrap();
    }
}

/// Lets the worker thread and the window run until `done` holds.
fn wait(
    cx: &mut TestAppContext,
    window: &Entity<Desktop>,
    what: &str,
    done: impl Fn(&Desktop) -> bool,
) {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        if window.read_with(cx, |desktop, _| done(desktop)) {
            return;
        }
        let notice = window.read_with(cx, |desktop, _| desktop.notice.clone());
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what} (notice: {notice})"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn idle(desktop: &Desktop) -> bool {
    desktop.connected && !desktop.busy && !desktop.editing
}

fn new_chat(cx: &mut TestAppContext, window: &Entity<Desktop>) -> String {
    let before = window.read_with(cx, |desktop, _| desktop.chat.id.clone());
    window.update(cx, |desktop, cx| desktop.open(Request::New(None), cx));
    wait(cx, window, "a new chat", |desktop| {
        idle(desktop) && desktop.session.is_some() && desktop.chat.id != before
    });
    window.read_with(cx, |desktop, _| desktop.chat.id.clone())
}

#[gpui::test]
#[ignore = "requires two fake gateways on loopback"]
fn live_chats(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let port = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let directory = tempfile::tempdir().unwrap();
    registry(
        directory.path(),
        &[
            ("one", port("HERMES_FAKE_PORT", "47110")),
            ("two", port("HERMES_FAKE_PORT_2", "47111")),
        ],
    );
    let path = directory.path().to_path_buf();
    let window = cx.new(|cx| Desktop::new(path, None, cx));
    wait(cx, &window, "the first gateway", |desktop| {
        idle(desktop) && !desktop.profiles.is_empty()
    });

    // A reply keeps arriving after the owner moves to another chat.
    let first = new_chat(cx, &window);
    window.update(cx, |desktop, cx| desktop.submit("hello".into(), cx));
    let second = new_chat(cx, &window);
    let first_key = ("one".to_owned(), first.clone());
    wait(cx, &window, "the set-aside reply", |desktop| {
        desktop
            .live
            .get(&first_key)
            .is_some_and(|chat| chat.unread && !chat.streaming && !chat.submit.sending)
    });
    window.read_with(cx, |desktop, _| {
        assert_eq!(desktop.chat.id, second);
        assert!(!desktop.chat.transcript.has_activity());
    });

    // Switching back is immediate and keeps each composer's words.
    window.update(cx, |desktop, cx| {
        desktop.composer.update(cx, |input, cx| {
            input.restore_draft("for the second".into(), cx)
        });
        desktop.open_chat(first.clone(), desktop.chat.profile.clone(), cx);
        assert_eq!(desktop.chat.id, first, "no round trip");
        assert!(!desktop.chat.unread);
        assert_eq!(desktop.composer.read(cx).content, "");
        desktop.open_chat(second.clone(), desktop.chat.profile.clone(), cx);
        assert_eq!(desktop.composer.read(cx).content, "for the second");
    });

    // A second gateway connects without dropping the first or its chats.
    window.update(cx, |desktop, cx| desktop.connect("two".into(), cx));
    wait(cx, &window, "the second gateway", |desktop| {
        idle(desktop) && desktop.gateway.as_deref() == Some("two") && !desktop.profiles.is_empty()
    });
    window.read_with(cx, |desktop, _| {
        assert!(desktop.session.is_none());
        assert!(desktop.live.keys().filter(|key| key.0 == "one").count() >= 2);
    });
    let third = new_chat(cx, &window);
    window.update(cx, |desktop, cx| desktop.submit("over there".into(), cx));
    window.update(cx, |desktop, cx| desktop.connect("one".into(), cx));
    wait(cx, &window, "back on the first gateway", |desktop| {
        idle(desktop) && desktop.gateway.as_deref() == Some("one")
    });
    let third_key = ("two".to_owned(), third.clone());
    wait(cx, &window, "the other gateway's reply", |desktop| {
        desktop
            .live
            .get(&third_key)
            .is_some_and(|chat| chat.unread && !chat.streaming)
    });
    // The first gateway was still connected: its chats are current, not reloaded.
    window.update(cx, |desktop, cx| {
        let profile = desktop.live[&first_key].profile.clone();
        assert!(!desktop.live[&first_key].stale);
        desktop.open_chat(first.clone(), profile, cx);
        assert_eq!(desktop.chat.id, first, "no round trip");
    });
    // And it can still send.
    window.update(cx, |desktop, cx| desktop.submit("again".into(), cx));
    wait(cx, &window, "a reply after switching gateways", |desktop| {
        !desktop.chat.streaming && !desktop.chat.submit.sending && desktop.chat.transcript.waiting() == 0
    });
    window.read_with(cx, |desktop, _| {
        assert!(desktop.notice.is_empty(), "{}", desktop.notice)
    });

    // The fakes cannot raise an approval or lose events on request: hand the window those
    // events for a set-aside chat, as the worker would.
    let second_key = ("one".to_owned(), second.clone());
    window.update(cx, |desktop, cx| {
        let prompt = ApprovalPrompt {
            prompt_id: "approval-1".into(),
            execution_generation: Some(1),
            command: "rm -rf build".into(),
            description: String::new(),
            choices: vec!["once".into(), "deny".into()],
            replayed: false,
        };
        desktop.receive(
            Update::Event(
                "one".into(),
                second.clone(),
                SessionEvent::ApprovalRequested { prompt },
            ),
            None,
            cx,
        );
        assert_eq!(desktop.chat.id, first, "the shown chat stays");
        assert_eq!(desktop.chat.transcript.waiting(), 0);
        assert!(desktop.mark(&second_key) == Some(Mark::Waiting));
        assert!(desktop.gateway_mark("one") == Some(Mark::Waiting));
        desktop.receive(
            Update::Event("one".into(), second.clone(), SessionEvent::ReplayGap),
            None,
            cx,
        );
        let chat = &desktop.live[&second_key];
        assert!(chat.stale, "lost events: not to be shown as current");
        assert_eq!(chat.draft, "for the second", "the words are kept");
        let profile = chat.profile.clone();
        desktop.open_chat(second.clone(), profile, cx);
        assert!(desktop.busy, "read again from the gateway");
    });
    wait(cx, &window, "the stale chat reloaded", |desktop| {
        idle(desktop) && desktop.chat.id == second && !desktop.chat.stale
    });
    window.read_with(cx, |desktop, cx| {
        assert_eq!(desktop.composer.read(cx).content, "for the second");
        assert!(desktop.live.contains_key(&first_key));
    });

    // Regression: switching to a stale tab on a second already-connected gateway must route
    // `Request::Open` (and worker gateway state) to that second gateway, not the previous one.
    window.update(cx, |desktop, cx| {
        desktop.receive(
            Update::Event("two".into(), third.clone(), SessionEvent::ReplayGap),
            None,
            cx,
        );
        let profile = desktop.live[&third_key].profile.clone();
        assert!(desktop.live[&third_key].stale);
        desktop.focus_chat(third_key.clone(), profile, cx);
        assert!(desktop.busy, "reloading stale tab on second gateway");
    });
    wait(cx, &window, "stale tab on second gateway reloaded", |desktop| {
        idle(desktop)
            && desktop.gateway.as_deref() == Some("two")
            && desktop.chat.gateway == "two"
            && desktop.chat.id == third
            && !desktop.chat.stale
    });
    // Switch back to gateway "one" for the rest of the test.
    window.update(cx, |desktop, cx| {
        let profile = desktop.live[&second_key].profile.clone();
        desktop.focus_chat(second_key.clone(), profile, cx);
    });

    // The composer's controls act on the shown chat.
    window.update(cx, |desktop, cx| {
        assert!(desktop.compose(ComposeWork::Models, cx));
    });
    wait(cx, &window, "the model list", |desktop| {
        matches!(desktop.chat.models, Some(Ok(_)))
    });
    window.update(cx, |desktop, cx| {
        desktop.compose(
            ComposeWork::Model {
                model: "big".into(),
                provider: "acme".into(),
            },
            cx,
        );
        desktop.compose(ComposeWork::Reasoning("high".into()), cx);
        desktop.compose(ComposeWork::Fast(true), cx);
    });
    wait(cx, &window, "model, reasoning and fast", |desktop| {
        desktop.chat.model.as_deref() == Some("big")
            && desktop.chat.effort.as_deref() == Some("high")
            && desktop.chat.fast
    });
    // A reopened chat the gateway says nothing about keeps what was picked.
    window.update(cx, |desktop, _| {
        desktop.apply_picks(None, None);
        assert_eq!(desktop.chat.effort.as_deref(), Some("high"));
        assert!(desktop.chat.fast);
    });
    window.read_with(cx, |desktop, _| {
        assert!(desktop.notice.is_empty(), "{}", desktop.notice)
    });
    // Files: dropped ones are attached once, folders are refused.
    let dropped = directory.path().join("notes.txt");
    std::fs::write(&dropped, "notes").unwrap();
    window.update(cx, |desktop, cx| {
        desktop.attach_paths(
            &[dropped.clone(), dropped.clone(), directory.path().into()],
            cx,
        );
        assert_eq!(desktop.chat.attachments, std::slice::from_ref(&dropped));
        assert_eq!(desktop.notice, "Folders cannot be attached.");
        desktop.chat.attachments.clear();
        desktop.notice.clear();
    });
    // The queue shows what waits behind a running turn, and nothing otherwise.
    let row = |id: &str, status: &str| PendingSubmission {
        admission_id: id.into(),
        status: status.into(),
        text: id.into(),
        input_id: None,
        controls: Vec::new(),
    };
    assert!(queued(&[row("next", "queued")]).is_empty());
    let pending = [
        row("running", "started"),
        row("next", "queued"),
        row("done", "terminal"),
    ];
    assert_eq!(queued(&pending).len(), 1);

    // Tabs: every opened chat, across gateways, in the order opened.
    window.read_with(cx, |desktop, _| {
        assert_eq!(
            desktop.tabs,
            [first_key.clone(), second_key.clone(), third_key.clone()]
        );
    });
    window.update(cx, |desktop, cx| {
        // A tab on the other connected gateway shows at once.
        let profile = desktop.live[&third_key].profile.clone();
        desktop.focus_chat(third_key.clone(), profile, cx);
        assert_eq!(desktop.gateway.as_deref(), Some("two"));
        assert_eq!(desktop.chat.id, third);
        assert!(!desktop.busy, "no reconnect, no reload");
    });
    wait(cx, &window, "the other gateway's lists", |desktop| {
        !desktop.profiles.is_empty()
    });
    // It can send there, so the worker followed the switch.
    window.update(cx, |desktop, cx| desktop.submit("from a tab".into(), cx));
    wait(cx, &window, "a reply on the tab's gateway", |desktop| {
        !desktop.chat.streaming && !desktop.chat.submit.sending
    });
    window.read_with(cx, |desktop, _| {
        assert!(desktop.notice.is_empty(), "{}", desktop.notice)
    });

    // Split puts another tab beside the shown one; choosing it swaps the panes' roles.
    window.update(cx, |desktop, cx| {
        desktop.toggle_split(cx);
        let beside = desktop.split.clone().expect("split");
        assert!(!beside.left);
        assert_ne!(beside.key, third_key);
        let profile = desktop.live[&beside.key].profile.clone();
        desktop.focus_chat(beside.key.clone(), profile, cx);
        assert_eq!(desktop.chat.key(), beside.key);
        let other = desktop.split.clone().expect("still split");
        assert_eq!(other.key, third_key);
        assert!(other.left, "the panes stayed where they were");
        desktop.toggle_split(cx);
        assert!(desktop.split.is_none());
    });

    // Closing a tab detaches the chat and moves to a neighbour.
    window.update(cx, |desktop, cx| {
        let shown = desktop.chat.key();
        let others = desktop.tabs.len() - 1;
        desktop.close_tab(&shown, cx);
        assert_eq!(desktop.tabs.len(), others);
        assert!(desktop.chat_for(&shown).is_none());
        assert!(desktop.session.is_none() || desktop.chat.key() != shown);
    });
    wait(cx, &window, "the neighbour tab", |desktop| {
        idle(desktop) && desktop.session.is_some()
    });
    window.update(cx, |desktop, cx| {
        while let Some(key) = desktop.tabs.first().cloned() {
            desktop.close_tab(&key, cx);
            assert!(!desktop.tabs.contains(&key), "closes");
        }
        assert!(desktop.session.is_none() && desktop.live.is_empty());
    });
}

/// A tunnel that dies is logged in again, and the open chat carries on over it:
///
/// ```text
/// HERMES_TEST_SSH=$PWD/../../tools/fake-ssh.py HERMES_FAKE_SSH_PID=/tmp/fake-ssh.pid \
///     cargo test live_tunnel -- --ignored
/// ```
#[gpui::test]
#[ignore = "requires a fake gateway on loopback and the stand-in ssh"]
fn live_tunnel(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let port: u16 = std::env::var("HERMES_FAKE_PORT").map_or(47110, |port| port.parse().unwrap());
    let pid_file = std::env::var("HERMES_FAKE_SSH_PID").expect("HERMES_FAKE_SSH_PID");
    std::env::var_os("HERMES_TEST_SSH").expect("HERMES_TEST_SSH: never the real ssh");
    let directory = tempfile::tempdir().unwrap();
    let manager =
        MultiGatewayManager::new(directory.path().to_string_lossy().into_owned()).unwrap();
    let mut config: GatewayConfig = serde_json::from_value(serde_json::json!({
        "id": "far", "name": "far", "endpoint": "ws://127.0.0.1/api/ws",
        "auth_token": "check-token", "operator_name": "Check", "is_active": true,
        "mode": "ssh", "ssh_host": "fake", "ssh_remote_port": port,
        "credential_kind": "session_token"
    }))
    .unwrap();
    config.has_auth_token = true;
    manager.add_gateway(config).unwrap();

    let path = directory.path().to_path_buf();
    let window = cx.new(|cx| Desktop::new(path, None, cx));
    wait(cx, &window, "the tunnelled gateway", |desktop| {
        idle(desktop) && !desktop.profiles.is_empty()
    });
    let chat = new_chat(cx, &window);

    let master = || std::fs::read_to_string(&pid_file).unwrap();
    let kill = |pid: &str| {
        assert!(
            std::process::Command::new("/bin/kill")
                .arg(pid)
                .status()
                .unwrap()
                .success()
        );
    };
    let first = master();
    kill(&first);
    wait(cx, &window, "the cut to be noticed", |desktop| {
        !desktop.connected
    });
    wait(cx, &window, "a new tunnel", idle);
    assert_ne!(master(), first, "ssh was started again");
    window.update(cx, |desktop, cx| desktop.submit("still there?".into(), cx));
    wait(cx, &window, "a reply over the new tunnel", |desktop| {
        desktop.chat.id == chat
            // The message and the finished reply.
            && desktop.chat.transcript.list.item_count() >= 2
            && !desktop.chat.submit.sending
            && !desktop.chat.streaming
    });

    // Asked for by hand while cut off, it does not wait for the retry.
    let second = master();
    kill(&second);
    wait(cx, &window, "the second cut", |desktop| {
        // The status line offers to reconnect.
        desktop.reconnectable().as_deref() == Some("far")
    });
    window.update(cx, |desktop, cx| {
        desktop.connect_gateway("far".into(), true, cx)
    });
    wait(cx, &window, "reconnected by hand", idle);
    assert_ne!(master(), second);

    // Quitting stops the ssh still running.
    crate::ssh::close_all();
    wait(cx, &window, "ssh stopped on quit", |desktop| {
        !desktop.connected
    });
}

/// Replay the worker's typed events without a socket. The core's Authors tests cover which
/// admissions produce OtherClientPrompt, including replay, repeated text and local receipts.
#[gpui::test]
fn peer_prompts(cx: &mut TestAppContext) {
    use hermes_core::models::SessionSnapshot;

    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let window = cx.new(|cx| {
        let mut desktop = Desktop::new(dir.path().to_path_buf(), None, cx);
        desktop.requests = tx;
        desktop.connected = true;
        desktop.gateway = Some("one".into());
        desktop
    });
    let open = |id: &str| {
        let snapshot = SessionSnapshot {
            session_id: id.into(),
            stored_session_id: None,
            profile: "default".into(),
            running: false,
            revision: None,
            execution_generation: None,
            message_count: Some(0),
            messages: Vec::new(),
            pending: Vec::new(),
            info: Default::default(),
            open_prompts: Vec::new(),
        };
        Update::Opened("one".into(), Box::new(snapshot))
    };
    let event = |event| Update::Event("one".into(), "first".into(), event);
    let start = || event(SessionEvent::MessageStart { turn_id: None });
    let prompt = |id: &str, text: &str| {
        event(SessionEvent::OtherClientPrompt {
            admission_id: id.into(),
            text: text.into(),
        })
    };
    let end = |text: &str| {
        event(SessionEvent::MessageComplete {
            text: Some(text.into()),
            status: None,
            reasoning: None,
            error: None,
            error_surface: None, recoverable: None, failure_reason: None,
        })
    };

    window.update(cx, |desktop, cx| {
        desktop.receive(open("first"), None, cx);
        let first = desktop.chat.key();
        desktop.composer.update(cx, |input, cx| {
            input.restore_draft("unsent words".into(), cx)
        });
        let notes = std::path::PathBuf::from("/synthetic/notes.txt");
        desktop.chat.attachments.push(notes.clone());
        desktop.receive(start(), None, cx);
        desktop.receive(prompt("a1", "from the phone"), None, cx);
        desktop.receive(
            event(SessionEvent::MessageDelta {
                text: "on it".into(),
            }),
            None,
            cx,
        );
        desktop.receive(end("on it"), None, cx);
        assert_eq!(
            desktop.chat.transcript.said(),
            ["user: from the phone", "assistant: on it"]
        );
        assert_eq!(desktop.composer.read(cx).content, "unsent words");
        assert_eq!(desktop.chat.attachments, [notes]);
        assert!(!desktop.chat.stale && !desktop.busy && desktop.opening.is_none());

        // The first chat still hears its own events while the second is in front.
        desktop.receive(open("second"), None, cx);
        desktop.composer.update(cx, |input, cx| {
            input.restore_draft("second draft".into(), cx)
        });
        desktop.receive(start(), None, cx);
        desktop.receive(
            event(SessionEvent::MessageDelta {
                text: "noted".into(),
            }),
            None,
            cx,
        );
        desktop.receive(prompt("a2", "from telegram"), None, cx);
        desktop.receive(end("noted"), None, cx);
        assert_eq!(
            desktop.live[&first].transcript.said(),
            [
                "user: from the phone",
                "assistant: on it",
                "user: from telegram",
                "assistant: noted"
            ]
        );
        assert_eq!(desktop.live[&first].draft, "unsent words");
        assert!(desktop.chat.transcript.said().is_empty());
        assert_eq!(desktop.composer.read(cx).content, "second draft");
    });
}
