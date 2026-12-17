//! A fake Hermes gateway on a fixed port, for device, JVM and manual tests.
//!
//! It is the core's test fake (`core/tests/support/fake.rs`), included here unchanged: modelled on
//! the gateway's own handlers, it checks every frame the client sends against the vendored
//! contract (`protocol/gateway-contract.openrpc.json`). It is not a gateway; nothing it answers
//! counts as checked against one.
//!
//! ```text
//! cargo run -p fake-gateway -- [--port N] [--tls-port N --tls-ca FILE] [--until-stdin-closes]
//! ```
//!
//! - `--port N`: listen on `127.0.0.1:N` (default 47110; 0 picks a free port).
//! - `--tls-port N --tls-ca FILE`: also serve `wss://` / `https://` on `127.0.0.1:N` with a
//!   certificate from a new private CA, whose certificate (PEM) is written to FILE.
//! - `--until-stdin-closes`: stop when standard input closes (a test harness's pipe), else on
//!   Ctrl-C.
//! - `--stream-replies`: send a short deterministic reply in chunks for each accepted prompt.
//!
//! It prints one `listening <url>` line per socket once it accepts connections. Any session token
//! is accepted. On stop it prints the contract violations it saw and exits 1 if there were any.
//! For an emulator: `adb reverse tcp:47110 tcp:47110`, then `ws://127.0.0.1:47110/api/ws`.

use std::io::Read;
use std::process::ExitCode;

use fake_gateway::support;
use support::fake::{FakeGateway, FakeOptions};
use support::tls::{TestCa, TlsFront};

const DEFAULT_PORT: u16 = 47110;

struct Args {
    port: u16,
    tls: Option<(u16, String)>,
    until_stdin_closes: bool,
    stream_replies: bool,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut port = DEFAULT_PORT;
    let (mut tls_port, mut tls_ca) = (None, None);
    let mut until_stdin_closes = false;
    let mut stream_replies = false;
    let number = |flag: &str, value: Option<String>| -> Result<u16, String> {
        value.and_then(|v| v.parse().ok()).ok_or_else(|| format!("{flag} needs a port number"))
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => port = number("--port", args.next())?,
            "--tls-port" => tls_port = Some(number("--tls-port", args.next())?),
            "--tls-ca" => tls_ca = Some(args.next().ok_or("--tls-ca needs a file")?),
            "--until-stdin-closes" => until_stdin_closes = true,
            "--stream-replies" => stream_replies = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let tls = match (tls_port, tls_ca) {
        (Some(port), Some(ca)) => Some((port, ca)),
        (None, None) => None,
        _ => return Err("--tls-port and --tls-ca go together".into()),
    };
    Ok(Args { port, tls, until_stdin_closes, stream_replies })
}

/// One stored conversation, so a client has something to list and open, and a project with two
/// chats: one `session.list` offers, and its newest one, which the gateway retired without ending
/// it, so only the project's own list (`projects.project_sessions`) has it.
fn seed(fake: &FakeGateway) {
    fake.add_session("fake-welcome", "default");
    fake.add_session("fake-project-chat", "default");
    fake.add_session("fake-project-retired", "default");
    fake.with(|s| {
        let session = s.sessions.get_mut("fake-welcome").expect("seeded");
        session.title = Some("Fake gateway".into());
        session.push_message("user", "Hello?");
        session.push_message("assistant", "This is the fake gateway from tools/fake-gateway. Nothing here is real.");
        for (id, title, seq, retired) in [
            ("fake-project-chat", "Listed project chat", 1, false),
            ("fake-project-retired", "Retired project chat", 2, true),
        ] {
            let session = s.sessions.get_mut(id).expect("seeded");
            session.title = Some(title.into());
            session.cwd = Some("/srv/fake-project".into());
            session.seq = seq;
            session.retired = retired;
            session.push_message("user", "What is in this project?");
            session.push_message("assistant", "Nothing real: it is the fake gateway's.");
        }
        s.projects.push(serde_json::json!({"id": "proj-fake", "slug": "proj-fake", "name": "Fake project",
            "primary_path": "/srv/fake-project", "archived": false, "created_at": 1, "folders": [{"path": "/srv/fake-project"}]}));
    });
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(problem) => {
            if !problem.is_empty() {
                eprintln!("fake-gateway: {problem}");
            }
            eprintln!("usage: fake-gateway [--port N] [--tls-port N --tls-ca FILE] [--until-stdin-closes] [--stream-replies]");
            return ExitCode::from(2);
        }
    };
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    runtime.block_on(async {
        let options = FakeOptions { stream_replies: args.stream_replies, ..FakeOptions::default() };
        let fake = FakeGateway::start_at(&format!("127.0.0.1:{}", args.port), options).await;
        seed(&fake);
        println!("listening ws://127.0.0.1:{}/api/ws", fake.port);
        let _front = match &args.tls {
            Some((port, ca_file)) => {
                let ca = TestCa::new("fake-gateway test CA");
                if let Err(e) = std::fs::write(ca_file, &ca.ca_pem) {
                    eprintln!("fake-gateway: cannot write {ca_file}: {e}");
                    return ExitCode::from(2);
                }
                let front = TlsFront::start_at(&format!("127.0.0.1:{port}"), fake.port, &ca.loopback_cert()).await;
                println!("listening wss://127.0.0.1:{}/api/ws", front.port);
                Some(front)
            }
            None => None,
        };
        if args.until_stdin_closes {
            let _ = tokio::task::spawn_blocking(|| std::io::stdin().read_to_end(&mut Vec::new())).await;
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
        let violations = fake.with(|s| s.violations.clone());
        if violations.is_empty() {
            println!("stopped: no contract violations");
            ExitCode::SUCCESS
        } else {
            eprintln!("stopped: {} contract violation(s):\n{}", violations.len(), violations.join("\n"));
            ExitCode::FAILURE
        }
    })
}
