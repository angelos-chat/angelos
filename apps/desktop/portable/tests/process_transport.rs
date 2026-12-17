//! `ProcessP2pTransport` against real child processes: the real stdio worklet run by `node` (as
//! the core's `RealNodeWorkletTransport` test does), and small stand-ins for a slow and a crashing
//! worklet. Only loopback traffic: no public DHT.

mod support;

use std::{
    io::Read,
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use hermes_core::{
    P2pTransport, P2pTransportError,
    p2p::framing::{FrameDecoder, FrameType, encode_control},
};
use hermes_desktop_portable::transport::{Limits, ProcessP2pTransport, Runtime};
use serde_json::json;
use support::{Recorder, alive, real_worklet, stub, wait_until_gone, worklet_dir};

fn start(runtime: Runtime, limits: Limits) -> (ProcessP2pTransport, Arc<Recorder>) {
    let transport = ProcessP2pTransport::with_limits(runtime, limits);
    let recorder = Arc::new(Recorder::default());
    transport.attach(recorder.clone());
    (transport, recorder)
}

fn control(message: serde_json::Value) -> Vec<u8> {
    encode_control(&message).expect("a control frame")
}

/// Starts, waiting out any backoff the way the core does (without blocking the transport).
fn start_after_backoff(transport: &ProcessP2pTransport) -> u64 {
    loop {
        match transport.ensure_started() {
            Ok(generation) => return generation,
            Err(P2pTransportError::Backoff { retry_after_ms }) => {
                thread::sleep(Duration::from_millis(retry_after_ms));
            }
            Err(error) => panic!("could not start: {error:?}"),
        }
    }
}

#[test]
fn the_real_worklet_says_ready_and_answers_a_ping() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    let generation = transport.ensure_started().expect("started");
    assert_eq!(generation, 1);
    assert_eq!(transport.ensure_started(), Ok(1), "one worklet at a time");
    let ready = recorder.wait("ready", |seen| seen.control(1, "ready"));
    assert_eq!(ready["proto"], 1);
    transport
        .send_ipc(1, control(json!({"op": "ping", "proto": 1, "req_id": 7})))
        .expect("queued");
    let pong = recorder.wait("pong", |seen| seen.control(1, "pong"));
    assert_eq!(pong["req_id"], 7);
    transport.shutdown();
}

#[test]
fn native_suspend_and_resume_reach_the_worklet() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    let generation = transport.ensure_started().expect("started");
    recorder.wait("ready", |seen| seen.control(generation, "ready"));
    let open = |req_id: u64, bootstrap: Option<Vec<&str>>| {
        let mut message = json!({
            "op": "open",
            "proto": 1,
            "req_id": req_id,
            "stream_id": req_id,
            "gateway_id": "gw-lifecycle",
            "target_key": "11".repeat(32),
            "device_seed": "22".repeat(32),
            "timeout_ms": 500,
        });
        if let Some(bootstrap) = bootstrap {
            message["bootstrap"] = json!(bootstrap);
        }
        control(message)
    };
    let answer = |req_id: u64| {
        recorder.wait("an answer to open", |seen| {
            seen.controls(generation).into_iter().find(|message| {
                (message["op"] == "open_error" || message["op"] == "opened")
                    && message["req_id"] == req_id
            })
        })
    };

    transport.suspend();
    // Refused before any DHT exists: no traffic at all.
    transport.send_ipc(generation, open(1, None)).expect("queued");
    assert_eq!(answer(1)["code"], "SUSPENDED");

    transport.resume();
    // Bootstraps only from a closed loopback port, so it fails without leaving this machine; what
    // matters is that it is no longer refused as suspended.
    transport
        .send_ipc(generation, open(2, Some(vec!["127.0.0.1:9"])))
        .expect("queued");
    let reply = answer(2);
    assert_eq!(reply["op"], "open_error");
    assert_ne!(reply["code"], "SUSPENDED", "{reply}");
    transport.shutdown();
}

#[test]
fn a_full_queue_answers_backpressure_at_once_then_says_writable() {
    let (transport, recorder) = start(
        stub("slow-reader.cjs"),
        Limits {
            frames: 4,
            bytes: 512 * 1024,
        },
    );
    let generation = transport.ensure_started().expect("started");
    recorder.wait("ready", |seen| seen.control(generation, "ready"));
    let pid = transport.pid().expect("a child");

    // `slow-reader.cjs` reads nothing until released below, so the pipe fills and stays full:
    // 64 KiB frames saturate it quickly and `write_frames` blocks in `stdin.write_all`.
    let frame = vec![0u8; 64 * 1024];
    let mut accepted = 0usize;
    let saturated_writable_count = loop {
        let send_started = Instant::now();
        let outcome = transport.send_ipc(generation, frame.clone());
        // The child reads nothing, so a blocking send would never return; this only allows for
        // a busy machine.
        assert!(
            send_started.elapsed() < Duration::from_millis(500),
            "send_ipc blocked on the child ({:?})",
            send_started.elapsed()
        );
        match outcome {
            Ok(()) => {
                accepted += 1;
                assert!(accepted <= 1024, "pipe and queue never filled ({accepted} frames)");
            }
            Err(P2pTransportError::Backpressure) => {
                let before = recorder.with(|seen| seen.writable.len());
                // While the pipe still has room the writer finishes a write and says `writable`
                // soon after; keep pushing until a refusal goes 100 ms without it. The child is
                // not reading, so from then on the writer is blocked in `stdin.write_all`, and
                // `writable` must not come before it is released.
                let deadline = Instant::now() + Duration::from_millis(100);
                let mut drained = false;
                while Instant::now() < deadline {
                    if recorder.with(|seen| seen.writable.len() > before) {
                        drained = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                if !drained {
                    break before;
                }
            }
            Err(error) => panic!("unexpected {error:?}"),
        }
    };
    assert!(accepted >= 4, "accepted too few frames before saturation: {accepted}");
    // Still held: nothing can drain, so no `writable` however long this takes.
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        recorder.with(|seen| seen.writable.len()),
        saturated_writable_count,
        "writable must not fire while write_all is blocked on the full pipe"
    );
    std::fs::write(
        std::env::temp_dir().join(format!("angelos-slow-reader-{pid}.release")),
        b"",
    )
    .expect("release the reader");
    recorder.wait("writable after slow-reader drains", |seen| {
        (seen.writable.len() > saturated_writable_count
            && seen.writable.last() == Some(&generation))
        .then_some(())
    });
    transport
        .send_ipc(generation, frame)
        .expect("room again after writable");
    transport.shutdown();
}

#[test]
fn a_crashed_worklet_is_reported_and_restarts_after_a_growing_backoff() {
    let (transport, recorder) = start(stub("exit-at-once.cjs"), Limits::default());
    assert_eq!(transport.ensure_started(), Ok(1));
    let reason = recorder.wait("the first crash", |seen| {
        seen.closed.iter().find(|(generation, _)| *generation == 1).cloned()
    });
    let reason = reason.1.expect("a reason");
    assert!(reason.contains("exit status: 3"), "{reason}");
    assert!(reason.contains("giving up"), "the child's last words: {reason}");

    let first = match transport.ensure_started() {
        Err(P2pTransportError::Backoff { retry_after_ms }) => retry_after_ms,
        other => panic!("expected a backoff, got {other:?}"),
    };
    assert!((1..=250).contains(&first), "{first}");
    assert_eq!(
        transport.send_ipc(1, vec![0]),
        Err(P2pTransportError::Closed),
        "nothing runs"
    );

    assert_eq!(start_after_backoff(&transport), 2);
    recorder.wait("the second crash", |seen| {
        seen.closed.iter().any(|(generation, _)| *generation == 2).then_some(())
    });
    let second = match transport.ensure_started() {
        Err(P2pTransportError::Backoff { retry_after_ms }) => retry_after_ms,
        other => panic!("expected a backoff, got {other:?}"),
    };
    assert!(second > first && second <= 500, "{first} then {second}");
    assert_eq!(
        recorder.with(|seen| seen.closed.len()),
        2,
        "one report per crash"
    );
    transport.shutdown();
}

#[test]
fn a_worklet_that_stops_reading_is_reported_once_and_killed() {
    let (transport, recorder) = start(stub("closes-stdin.cjs"), Limits::default());
    let generation = transport.ensure_started().expect("started");
    let pid = transport.pid().expect("a child");
    let deadline = Instant::now() + Duration::from_secs(10);
    let reason = loop {
        // Refused once the generation is gone; the report is what counts.
        let _ = transport.send_ipc(generation, vec![0; 1024]);
        if let Some((_, reason)) = recorder.with(|seen| seen.closed.first().cloned()) {
            break reason;
        }
        assert!(Instant::now() < deadline, "the broken pipe went unnoticed");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(
        reason.as_deref().is_some_and(|reason| reason.contains("write failed")),
        "{reason:?}"
    );
    wait_until_gone(pid);
    assert_eq!(recorder.with(|seen| seen.closed.len()), 1, "reported once");
    assert!(matches!(
        transport.ensure_started(),
        Err(P2pTransportError::Backoff { .. })
    ));
    transport.shutdown();
}

#[test]
fn a_killed_worklet_is_reported_and_its_generation_goes_stale() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    assert_eq!(transport.ensure_started(), Ok(1));
    recorder.wait("ready", |seen| seen.control(1, "ready"));
    let pid = transport.pid().expect("a child");
    let killed = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .expect("kill");
    assert!(killed.success());
    let (_, reason) = recorder.wait("the crash", |seen| seen.closed.first().cloned());
    assert!(reason.as_deref().is_some_and(|reason| reason.contains("signal")), "{reason:?}");
    wait_until_gone(pid);

    assert_eq!(start_after_backoff(&transport), 2);
    assert_eq!(
        transport.send_ipc(1, control(json!({"op": "ping", "proto": 1}))),
        Err(P2pTransportError::StaleGeneration)
    );
    recorder.wait("the new worklet's ready", |seen| seen.control(2, "ready"));
    transport.shutdown();
}

#[test]
fn terminate_stops_the_worklet_quietly_and_backs_off() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    assert_eq!(transport.ensure_started(), Ok(1));
    recorder.wait("ready", |seen| seen.control(1, "ready"));
    let pid = transport.pid().expect("a child");
    transport.terminate(7);
    assert!(alive(pid), "another generation's terminate is ignored");
    transport.terminate(1);
    wait_until_gone(pid);
    assert!(matches!(
        transport.ensure_started(),
        Err(P2pTransportError::Backoff { .. })
    ));
    thread::sleep(Duration::from_millis(100));
    assert!(
        recorder.with(|seen| seen.closed.is_empty()),
        "the core asked for it: no report"
    );
    transport.shutdown();
}

#[test]
fn shutdown_kills_the_worklet_and_closes_the_transport() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    assert_eq!(transport.ensure_started(), Ok(1));
    recorder.wait("ready", |seen| seen.control(1, "ready"));
    let pid = transport.pid().expect("a child");
    transport.shutdown();
    wait_until_gone(pid);
    assert_eq!(transport.pid(), None);
    assert_eq!(transport.ensure_started(), Err(P2pTransportError::Closed));
    assert_eq!(
        transport.send_ipc(1, vec![0]),
        Err(P2pTransportError::Closed)
    );
    thread::sleep(Duration::from_millis(100));
    assert!(recorder.with(|seen| seen.closed.is_empty()));
}

#[test]
fn dropping_the_transport_kills_the_worklet() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    assert_eq!(transport.ensure_started(), Ok(1));
    recorder.wait("ready", |seen| seen.control(1, "ready"));
    let pid = transport.pid().expect("a child");
    drop(transport);
    wait_until_gone(pid);
}

/// The app died without a word: the worklet sees its stdin close, shuts down and exits.
#[test]
fn a_worklet_whose_app_is_gone_exits_by_itself() {
    let mut child = Command::new(support::node())
        .arg(worklet_dir().join("src/index-stdio.cjs"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("node");
    drop(child.stdin.take());
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_end(&mut output)
        .expect("stdout");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("status") {
            break status;
        }
        assert!(Instant::now() < deadline, "the worklet did not exit");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status}");
    let frames = FrameDecoder::new().push(&output).expect("frames only on stdout");
    let ready = frames
        .iter()
        .find(|frame| matches!(frame.kind, FrameType::Control))
        .expect("a control frame");
    let ready: serde_json::Value = serde_json::from_slice(&ready.payload).expect("JSON");
    assert_eq!(ready["op"], "ready");
}

/// A frame that breaks the framing makes the worklet report `fatal` and stop.
#[test]
fn a_garbled_frame_is_fatal() {
    let (transport, recorder) = start(real_worklet(), Limits::default());
    assert_eq!(transport.ensure_started(), Ok(1));
    recorder.wait("ready", |seen| seen.control(1, "ready"));
    // Type 0x09 does not exist.
    transport
        .send_ipc(1, vec![9, 0, 0, 0, 0, 0, 0, 0, 0])
        .expect("queued");
    let fatal = recorder.wait("fatal", |seen| seen.control(1, "fatal"));
    assert!(fatal["message"].as_str().is_some_and(|message| !message.is_empty()));
    recorder.wait("the exit", |seen| {
        seen.closed.iter().any(|(generation, _)| *generation == 1).then_some(())
    });
    transport.shutdown();
}
