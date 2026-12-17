//! A gateway reached over SSH: a mock of its control socket (as forwarded to a local TCP port)
//! beside the fake gateway, so tests can see which grant each REST request rode.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hermes_core::{GatewayConfig, HermesClient};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::{client_with, FakeGateway, FakeOptions};

/// The root home and `work`, as `identify` lists them (a multiplexer serving both).
pub const ROOT_HOME: &str = "/home/ana/.hermes";
pub const WORK_HOME: &str = "/home/ana/.hermes/profiles/work";

pub fn ssh_gateway(id: &str) -> GatewayConfig {
    GatewayConfig {
        mode: "ssh".into(),
        endpoint: String::new(),
        ssh_host: Some("gpu-box".into()),
        is_active: true,
        ..super::gateway(id, "", None)
    }
}

/// Answers `identify` for a gateway launched in the root home and mints `Tk-<n>` tickets,
/// recording each request line.
pub async fn spawn_control_socket(api_port: u16) -> (u16, Arc<Mutex<Vec<Value>>>) {
    let served = Arc::new(Mutex::new(vec![(ROOT_HOME.to_owned(), ROOT_HOME.to_owned()), (WORK_HOME.to_owned(), WORK_HOME.to_owned())]));
    spawn_control_socket_serving(api_port, served).await
}

/// `spawn_control_socket` whose `identify` lists `served` (home, profile_id) as it is when asked.
pub async fn spawn_control_socket_serving(api_port: u16, served: Arc<Mutex<Vec<(String, String)>>>) -> (u16, Arc<Mutex<Vec<Value>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    tokio::spawn(async move {
        let mut minted = 0;
        loop {
            let Ok((tcp, _)) = listener.accept().await else { return };
            let (read, mut write) = tcp.into_split();
            let mut line = String::new();
            if BufReader::new(read).read_line(&mut line).await.is_err() {
                continue;
            }
            let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
            seen.lock().unwrap().push(request.clone());
            let result = match request["verb"].as_str() {
                Some("identify") => json!({
                    "runtime_protocol": 1, "state": "ready", "hermes_home": ROOT_HOME,
                    "api_origin": format!("http://127.0.0.1:{api_port}"), "instance_id": "inst-1",
                    "capabilities": ["session-authority-v1"],
                    "served_profiles": served.lock().unwrap().iter().map(|(home, id)| json!({"home": home, "profile_id": id})).collect::<Vec<_>>(),
                }),
                Some("session-ticket") => {
                    minted += 1;
                    json!({"ticket": format!("Tk-{minted}"), "expires_in_seconds": 30, "instance_id": "inst-1",
                        "profile_id": request["params"]["profile_id"], "runtime_protocol": 1})
                }
                _ => json!({}),
            };
            let answer = json!({"ok": true, "protocol": 1, "id": request["id"], "result": result});
            let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
        }
    });
    (port, requests)
}

/// A fake gateway plus a client connected to it over a (mock) SSH control socket as `box`.
pub async fn connected_ssh(options: FakeOptions) -> (FakeGateway, Arc<HermesClient>, Arc<Mutex<Vec<Value>>>) {
    let fake = FakeGateway::start(options).await;
    let (control_port, requests) = spawn_control_socket(fake.port).await;
    let (client, _) = client_with(&[ssh_gateway("box")]);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    (fake, client, requests)
}

/// `connected_ssh` against a multiplexer that scopes each socket to its ticket's profile
/// (`TicketScopes`: `default` is the root home, `work` its named profile), several sockets at once.
pub async fn connected_ssh_scoped(options: FakeOptions) -> (FakeGateway, Arc<HermesClient>, Arc<super::Recorder>, Arc<Mutex<Vec<Value>>>) {
    let fake = FakeGateway::start(FakeOptions { allow_multiple_connections: true, ..options }).await;
    let (control_port, requests) = spawn_control_socket(fake.port).await;
    let ids = HashMap::from([("default".to_owned(), ROOT_HOME.to_owned()), ("work".to_owned(), WORK_HOME.to_owned())]);
    fake.with(|s| s.ticket_scopes = Some(super::fake::TicketScopes { minted: requests.clone(), ids }));
    let (client, recorder) = client_with(&[ssh_gateway("box")]);
    client.connect_tunneled("box".into(), fake.port, Some(control_port)).await.unwrap();
    (fake, client, recorder, requests)
}

/// Each REST request line the fake saw that contains `needle`, with the (purpose, profile_id)
/// of the ticket it carried.
pub fn grants_for(fake: &FakeGateway, requests: &Arc<Mutex<Vec<Value>>>, needle: &str) -> Vec<(String, String, String)> {
    let minted: HashMap<String, (String, String)> = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r["verb"] == "session-ticket")
        .enumerate()
        .map(|(i, r)| {
            let p = &r["params"];
            (format!("Tk-{}", i + 1), (p["purpose"].as_str().unwrap_or("").to_owned(), p["profile_id"].as_str().unwrap_or("").to_owned()))
        })
        .collect();
    fake.with(|s| s.http.clone())
        .into_iter()
        .filter(|(line, _)| line.contains(needle))
        .filter_map(|(line, headers)| {
            let (purpose, profile) = minted.get(headers.get("x-hermes-gateway-ticket")?)?.clone();
            Some((line.split(' ').take(2).collect::<Vec<_>>().join(" "), purpose, profile))
        })
        .collect()
}
