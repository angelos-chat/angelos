//! The core's `P2pHub` through `ProcessP2pTransport` to the real stdio worklet (run by `node`) and
//! real HyperDHT, on a loopback testnet with an echo server: what the app does when it reaches a
//! P2P gateway, minus the gateway. Bootstrap stays on 127.0.0.1 only and no public DHT is used;
//! the temporary echo server binds `0.0.0.0` (so it briefly listens on LAN interfaces for the
//! duration of the test) because the worklet's DHT advertises all local interfaces
//! (see `fixtures/testnet-echo.cjs`).

mod support;

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    time::Duration,
};

use hermes_core::p2p::P2pHub;
use hermes_desktop_portable::transport::ProcessP2pTransport;
use serde_json::Value;
use support::{node, real_worklet, wait_until_gone, worklet_dir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Testnet {
    child: Child,
    bootstrap: Vec<String>,
    server: String,
}

impl Testnet {
    fn start() -> Self {
        let mut child = Command::new(node())
            .arg(support::fixture("testnet-echo.cjs"))
            .arg(worklet_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("node");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = sender.send(line);
        });
        let line = receiver
            .recv_timeout(Duration::from_secs(60))
            .expect("the testnet started");
        let started: Value = serde_json::from_str(&line).expect("the testnet's JSON line");
        Self {
            child,
            bootstrap: started["bootstrap"]
                .as_array()
                .expect("bootstrap")
                .iter()
                .map(|node| node.as_str().expect("host:port").to_owned())
                .collect(),
            server: started["server"].as_str().expect("server key").to_owned(),
        }
    }
}

impl Drop for Testnet {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_core_reaches_a_hyperdht_echo_server_through_the_child_worklet() {
    let testnet = Testnet::start();
    let transport = Arc::new(ProcessP2pTransport::new(real_worklet()));
    let hub = P2pHub::new();
    hub.set_transport(transport.clone());
    let seed = "22".repeat(32);
    let open = |gateway: &'static str| {
        let hub = hub.clone();
        let (server, seed, bootstrap) = (testnet.server.clone(), seed.clone(), testnet.bootstrap.clone());
        async move {
            hub.open_stream(
                gateway,
                &server,
                &seed,
                Some(bootstrap.as_slice()),
                Duration::from_secs(30),
                false,
            )
            .await
            .unwrap_or_else(|error| panic!("open {gateway}: {}", error.message))
        }
    };

    let mut stream = open("gw-echo").await;
    assert_eq!(stream.generation(), 1);
    stream.write_all(b"ping").await.expect("write");
    let mut echo = [0u8; 4];
    stream.read_exact(&mut echo).await.expect("read");
    assert_eq!(&echo, b"ping");

    // More than one stream window (256 KiB) each way: credit, WINDOW_UPDATE, the transport's
    // queue and `writable` all take part. EOF comes back once the server echoed everything.
    let payload: Vec<u8> = (0..600 * 1024).map(|i| (i % 251) as u8).collect();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let sent = payload.clone();
    let writing = tokio::spawn(async move {
        writer.write_all(&sent).await.expect("write a lot");
        writer.shutdown().await.expect("EOF");
    });
    let mut received = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), reader.read_to_end(&mut received))
        .await
        .expect("the echo in time")
        .expect("read a lot");
    writing.await.expect("writer");
    assert_eq!(received.len(), payload.len());
    assert!(received == payload, "the echo differs");

    // Sleep and wake with the real worklet's acknowledgements, then a new stream on the same child.
    hub.suspend().await;
    hub.resume().await;
    assert!(hub.is_active_and_applied());
    let mut again = open("gw-echo-2").await;
    assert_eq!(again.generation(), 1, "the same child after resuming");
    again.write_all(b"awake").await.expect("write");
    let mut echo = [0u8; 5];
    again.read_exact(&mut echo).await.expect("read");
    assert_eq!(&echo, b"awake");
    drop(again);

    let pid = transport.pid().expect("a child");
    hub.clear_transport();
    tokio::task::spawn_blocking(move || wait_until_gone(pid))
        .await
        .expect("gone");
    drop(testnet);
}
