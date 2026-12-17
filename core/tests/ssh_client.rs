//! The built-in SSH connector against an owner-controlled loopback fixture.
mod support;

use std::collections::HashMap;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use hermes_core::{
    HermesClient, HermesError, MultiGatewayManager, SecretStore, SecretStoreError, SshAnswers,
    SshConnectOutcome,
};
use russh::{
    keys::{self, key::safe_rng, Algorithm, PrivateKey, PublicKey},
    server, Channel, ChannelId, ChannelMsg,
};
use tokio::io::{copy_bidirectional, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::task::JoinHandle;

#[derive(Default)]
struct Secrets(Mutex<HashMap<String, Vec<u8>>>);

impl SecretStore for Secrets {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.0.lock().unwrap().get(&name).cloned())
    }

    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.0.lock().unwrap().insert(name, value);
        Ok(())
    }

    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        self.0.lock().unwrap().remove(&name);
        Ok(())
    }
}

#[derive(Default)]
struct Gate {
    started: tokio::sync::Notify,
    proceed: tokio::sync::Notify,
    closed: tokio::sync::Notify,
    used: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
struct Owner {
    auth: Arc<AtomicUsize>,
    offers: Arc<AtomicUsize>,
    authorized: Option<PublicKey>,
    reject_auth: Arc<std::sync::atomic::AtomicBool>,
    home: Option<std::path::PathBuf>,
    api_port: u16,
    preview_port: u16,
    preview_gate: Option<Arc<Gate>>,
    auth_gate: Option<Arc<Gate>>,
    unsolicited: Arc<AtomicUsize>,
    drop_sessions: Arc<tokio::sync::watch::Sender<u64>>,
}

impl Default for Owner {
    fn default() -> Self {
        Self {
            auth: Arc::default(),
            offers: Arc::default(),
            authorized: None,
            reject_auth: Arc::default(),
            home: None,
            api_port: 0,
            preview_port: 0,
            preview_gate: None,
            auth_gate: None,
            unsolicited: Arc::default(),
            drop_sessions: Arc::new(tokio::sync::watch::channel(0).0),
        }
    }
}

struct Handler {
    owner: Owner,
    discovery: HashMap<ChannelId, Channel<server::Msg>>,
    tasks: tokio::task::JoinSet<()>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        _: server::PublicKeyOffer<'_>,
    ) -> Result<server::Auth, Self::Error> {
        self.owner.offers.fetch_add(1, Ordering::SeqCst);
        Ok(server::Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        if let Some(gate) = &self.owner.auth_gate {
            if !gate.used.swap(true, Ordering::SeqCst) {
                gate.started.notify_one();
                let _ = tokio::time::timeout(Duration::from_secs(5), gate.proceed.notified()).await;
            }
        }
        self.owner.auth.fetch_add(1, Ordering::SeqCst);
        let matches = !self.owner.reject_auth.load(Ordering::SeqCst)
            && user == "dummy"
            && self
                .owner
                .authorized
                .as_ref()
                .is_some_and(|authorized| authorized.key_data() == key.public_key.key_data());
        Ok(if matches {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn auth_succeeded(&mut self, session: &mut server::Session) -> Result<(), Self::Error> {
        let handle = session.handle();
        let count = self.owner.unsolicited.clone();
        self.tasks.spawn(async move {
            if matches!(
                tokio::time::timeout(Duration::from_secs(2), handle.channel_open_session()).await,
                Ok(Err(russh::Error::ChannelOpenFailure(_)))
            ) {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.owner.home.is_some() {
            reply.accept().await;
            self.discovery.insert(channel.id(), channel);
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Some(mut channel) = self.discovery.remove(&id) else {
            return session.channel_failure(id);
        };
        if command != b"sh -s" {
            return session.channel_failure(id);
        }
        let home = self.owner.home.clone().unwrap();
        session.channel_success(id)?;
        self.tasks.spawn(async move {
            let script = hermes_core::ssh::built_in_discovery_script();
            let mut input = Vec::new();
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } if input.len() + data.len() <= script.len() => {
                        input.extend_from_slice(&data)
                    }
                    ChannelMsg::Eof => break,
                    ChannelMsg::Open { .. } | ChannelMsg::Exec { .. } => {}
                    _ => {
                        let _ = channel.close().await;
                        return;
                    }
                }
            }
            assert_eq!(input, script.as_bytes());
            let mut process = tokio::process::Command::new("/bin/sh");
            let mut child = process
                .arg("-s")
                .env_clear()
                .env("HERMES_HOME", home)
                .kill_on_drop(true)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(&input).await.unwrap();
            let result = tokio::time::timeout(Duration::from_secs(2), child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
            let _ = channel.data_bytes(result.stdout).await;
            let _ = channel
                .exit_status(result.status.code().unwrap_or(1) as u32)
                .await;
            let _ = channel.eof().await;
            let _ = channel.close().await;
        });
        Ok(())
    }

    async fn channel_open_direct_streamlocal(
        &mut self,
        channel: Channel<server::Msg>,
        path: &str,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Some(home) = &self.owner.home else {
            return Ok(());
        };
        let expected = home.join("gateway.sock");
        if std::path::Path::new(path) != expected {
            return Ok(());
        }
        if let Ok(mut upstream) = UnixStream::connect(expected).await {
            reply.accept().await;
            self.tasks.spawn(async move {
                let _ = copy_bidirectional(&mut channel.into_stream(), &mut upstream).await;
            });
        }
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Ok(port) = u16::try_from(port) else {
            return Ok(());
        };
        if host == "127.0.0.1"
            && port != 0
            && [self.owner.api_port, self.owner.preview_port].contains(&port)
        {
            if port == self.owner.preview_port {
                if let Some(gate) = &self.owner.preview_gate {
                    if !gate.used.swap(true, Ordering::SeqCst) {
                        let gate = gate.clone();
                        self.tasks.spawn(async move {
                            gate.started.notify_one();
                            if tokio::time::timeout(Duration::from_secs(5), gate.proceed.notified())
                                .await
                                .is_ok()
                            {
                                let mut channel = channel;
                                reply.accept().await;
                                while let Some(msg) = channel.wait().await {
                                    if matches!(msg, ChannelMsg::Close) {
                                        gate.closed.notify_one();
                                        break;
                                    }
                                }
                            }
                        });
                        return Ok(());
                    }
                }
            }
            if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", port)).await {
                reply.accept().await;
                self.tasks.spawn(async move {
                    let _ = copy_bidirectional(&mut channel.into_stream(), &mut upstream).await;
                });
            }
        }
        Ok(())
    }
}

async fn serve(listener: TcpListener, key: PrivateKey, owner: Owner) -> JoinHandle<()> {
    serve_with(listener, key, owner, russh::Preferred::DEFAULT).await
}

async fn serve_with(
    listener: TcpListener,
    key: PrivateKey,
    owner: Owner,
    preferred: russh::Preferred,
) -> JoinHandle<()> {
    let config = Arc::new(server::Config {
        keys: vec![key],
        preferred,
        auth_rejection_time: Duration::ZERO,
        ..Default::default()
    });
    tokio::spawn(async move {
        let mut sessions = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, _) = accepted.unwrap();
                    let config = config.clone();
                    let owner = owner.clone();
                    sessions.spawn(async move {
                        let mut drop_sessions = owner.drop_sessions.subscribe();
                        let handler = Handler { owner, discovery: HashMap::new(), tasks: tokio::task::JoinSet::new() };
                        if let Ok(mut session) = server::run_stream(config, stream, handler).await {
                            tokio::select! {
                                _ = &mut session => {}
                                _ = drop_sessions.changed() => {
                                    let _ = session.handle().disconnect(russh::Disconnect::ByApplication, "fixture disconnect".into(), "en".into()).await;
                                    let _ = tokio::time::timeout(Duration::from_secs(2), session).await;
                                }
                            }
                        }
                    });
                }
                _ = sessions.join_next(), if !sessions.is_empty() => {}
            }
        }
    })
}

#[tokio::test]
async fn host_pins_require_exact_confirmation_and_survive_reopen() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = support::temp_dir();
        let secrets = Arc::new(Secrets::default());
        let manager = MultiGatewayManager::with_secret_store(
            dir.to_string_lossy().into_owned(),
            secrets.clone(),
        )
        .unwrap();
        let client = HermesClient::new(manager.clone());
        let key = client.generate_ssh_key().unwrap();
        let mut gateway = support::control::ssh_gateway("box");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        gateway.ssh_host = Some(addr.ip().to_string());
        gateway.ssh_port = Some(addr.port());
        gateway.ssh_user = Some("dummy".into());
        gateway.ssh_key_id = Some(key.key_id);
        manager.add_gateway(gateway).unwrap();

        let owner = Owner::default();
        let host = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
        let server = serve(listener, host.clone(), owner.clone()).await;

        // Deny search on the pin directory before any key has been trusted.
        let pins = dir.join("ssh-known-hosts");
        fs::create_dir(&pins).unwrap();
        let original = fs::metadata(&pins).unwrap().permissions();
        fs::set_permissions(&pins, Permissions::from_mode(0o600)).unwrap();
        // A privileged test runner can bypass the directory permissions.
        let probe = fs::read(pins.join("missing")).unwrap_err();
        let denied = if probe.kind() == ErrorKind::PermissionDenied {
            Some(
                client
                    .connect_ssh("box".into(), SshAnswers::default())
                    .await,
            )
        } else {
            assert_eq!(probe.kind(), ErrorKind::NotFound);
            None
        };
        fs::set_permissions(&pins, original).unwrap();
        if let Some(denied) = denied {
            let expected = format!("Could not read the saved SSH host key: {probe}");
            assert!(matches!(denied, Err(HermesError::Storage { message })
                if message == expected));
            assert_eq!(owner.offers.load(Ordering::SeqCst), 0);
        }

        let SshConnectOutcome::HostKeyUnknown {
            fingerprint_sha256, ..
        } = client
            .connect_ssh("box".into(), SshAnswers::default())
            .await
            .unwrap()
        else {
            panic!("first connection must ask for explicit confirmation");
        };
        let bad = SshAnswers {
            accepted_fingerprint: Some("SHA256:wrong".into()),
            ..Default::default()
        };
        assert!(matches!(
            client.connect_ssh("box".into(), bad).await.unwrap(),
            SshConnectOutcome::HostKeyUnknown { .. }
        ));
        assert_eq!(owner.auth.load(Ordering::SeqCst), 0);
        assert_eq!(owner.offers.load(Ordering::SeqCst), 0);
        let good = SshAnswers {
            accepted_fingerprint: Some(fingerprint_sha256),
            ..Default::default()
        };
        // The fixture rejects authentication: the owner learns what to do about it.
        let refused = client.connect_ssh("box".into(), good).await.unwrap_err();
        assert!(
            matches!(&refused, HermesError::Connection { message } if message.contains("authorized_keys")),
            "{refused:?}"
        );
        assert_eq!(
            client.connection_status("box".into()),
            hermes_core::ConnectionStatus::Failed {
                message: refused.to_string(),
            },
            "foreground SSH key refusal should format Failed status identically to other errors"
        );
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1);
        assert_eq!(owner.offers.load(Ordering::SeqCst), 1);
        server.abort();
        let _ = server.await;

        let reopened =
            MultiGatewayManager::with_secret_store(dir.to_string_lossy().into_owned(), secrets)
                .unwrap();
        let client = HermesClient::new(reopened.clone());
        let listener = TcpListener::bind(addr).await.unwrap();
        let replacement = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
        let server = serve(listener, replacement, owner.clone()).await;
        let SshConnectOutcome::HostKeyChanged {
            fingerprint_sha256, ..
        } = client
            .connect_ssh("box".into(), SshAnswers::default())
            .await
            .unwrap()
        else {
            panic!("a rotated host key must be refused")
        };
        let rotated = SshAnswers {
            accepted_fingerprint: Some(fingerprint_sha256),
            ..Default::default()
        };
        assert!(matches!(
            client.connect_ssh("box".into(), rotated).await.unwrap(),
            SshConnectOutcome::HostKeyChanged { .. }
        ));
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1);
        assert_eq!(owner.offers.load(Ordering::SeqCst), 1);

        let other_socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other_port = other_socket.local_addr().unwrap().port();
        let other_server = serve(other_socket, host, owner.clone()).await;
        let mut config = reopened.get_gateway("box".into()).unwrap();
        config.ssh_port = Some(other_port);
        reopened.update_gateway(config).unwrap();
        assert!(matches!(
            client
                .connect_ssh("box".into(), SshAnswers::default())
                .await
                .unwrap(),
            SshConnectOutcome::HostKeyUnknown { .. }
        ));
        assert_eq!(owner.offers.load(Ordering::SeqCst), 1);
        assert_eq!(client.list_ssh_host_keys().unwrap()[0].port, addr.port());
        client
            .forget_ssh_host_key("127.0.0.1".into(), addr.port())
            .unwrap();
        assert!(client.list_ssh_host_keys().unwrap().is_empty());
        other_server.abort();
        server.abort();
        let _ = other_server.await;
        let _ = server.await;
        std::fs::remove_dir_all(dir).unwrap();
    })
    .await
    .unwrap();
}

/// Over the built-in SSH transport another profile's sessions ride a socket bound with that
/// profile's ticket, on the gateway's SSH session: no second login, and a drop of the bound
/// socket redials it without touching the gateway's own.
#[tokio::test]
async fn built_in_ssh_reads_another_profile_over_a_bound_socket_on_the_same_session() {
    tokio::time::timeout(Duration::from_secs(15), async {
        use support::control::{ROOT_HOME, WORK_HOME};
        let fixture = Fixture::new();
        let fake = support::FakeGateway::start(support::FakeOptions { allow_multiple_connections: true, ..Default::default() }).await;
        let (control_port, control) = support::control::spawn_control_socket(fake.port).await;
        let ids = std::collections::HashMap::from([("default".to_owned(), ROOT_HOME.to_owned()), ("work".to_owned(), WORK_HOME.to_owned())]);
        fake.with(|s| s.ticket_scopes = Some(support::fake::TicketScopes { minted: control.clone(), ids }));
        let _bridge = unix_control(&fixture.dir, control_port).await;
        let ssh = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(ssh.local_addr().unwrap().port(), fake.port, &key);
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(fixture.dir.clone()),
            api_port: fake.port,
            ..Default::default()
        };
        let _server = serve(ssh, PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(), owner.clone()).await;
        let answers = SshAnswers { accepted_fingerprint: Some(fixture.fingerprint().await), ..Default::default() };
        let id = || "box".to_owned();
        assert_eq!(fixture.client.connect_ssh(id(), answers).await.unwrap(), SshConnectOutcome::Connected);
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1);
        fake.add_session("w1", "work");

        let work = |c: &Arc<HermesClient>| {
            let c = c.clone();
            async move { c.list_sessions(id(), Some("work".into()), None, None, None, false).await }
        };
        let rows = work(&fixture.client).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.session_id.as_str()).collect::<Vec<_>>(), ["w1"]);
        let interactive = || -> Vec<String> {
            control.lock().unwrap().iter()
                .filter(|r| r["verb"] == "session-ticket" && r["params"]["purpose"] == "interactive")
                .map(|r| r["params"]["profile_id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(interactive(), [ROOT_HOME, WORK_HOME]);
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1, "the bound socket rides the gateway's SSH session");

        // The fake's newest socket is the bound one: dropping it redials it on the same session.
        fake.drop_connection();
        support::eventually(|| (interactive().len() == 3).then_some(())).await.expect("the bound socket redialled");
        assert_eq!(interactive()[2], WORK_HOME);
        work(&fixture.client).await.unwrap();
        assert!(fixture.client.ping(id()).await.unwrap(), "the gateway's own socket is untouched");
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

async fn unix_control(home: &std::path::Path, control_port: u16) -> JoinHandle<()> {
    let listener = UnixListener::bind(home.join("gateway.sock")).unwrap();
    tokio::spawn(async move {
        while let Ok((mut local, _)) = listener.accept().await {
            let mut remote = TcpStream::connect(("127.0.0.1", control_port))
                .await
                .unwrap();
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                copy_bidirectional(&mut local, &mut remote),
            )
            .await;
        }
    })
}

struct Fixture {
    dir: std::path::PathBuf,
    client: Arc<HermesClient>,
    manager: Arc<MultiGatewayManager>,
    secrets: Arc<Secrets>,
}

impl Fixture {
    fn new() -> Self {
        // The isolated queue supplies a private /tmp. A Unix socket has a short sockaddr path
        // limit, so its fixture home cannot be nested under the coordinator's long TMPDIR.
        let dir = std::path::Path::new("/tmp").join(format!("hermes-ssh-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        let secrets = Arc::new(Secrets::default());
        let manager = MultiGatewayManager::with_secret_store(
            dir.to_string_lossy().into_owned(),
            secrets.clone(),
        )
        .unwrap();
        let client = HermesClient::new(manager.clone());
        Self {
            dir,
            client,
            manager,
            secrets,
        }
    }

    fn configure(&self, ssh_port: u16, api_port: u16, key: &hermes_core::SshKey) {
        let mut gateway = support::control::ssh_gateway("box");
        gateway.ssh_host = Some("127.0.0.1".into());
        gateway.ssh_user = Some("dummy".into());
        gateway.ssh_port = Some(ssh_port);
        gateway.ssh_remote_port = Some(api_port);
        gateway.ssh_key_id = Some(key.key_id.clone());
        self.manager.add_gateway(gateway).unwrap();
    }

    async fn fingerprint(&self) -> String {
        let SshConnectOutcome::HostKeyUnknown {
            fingerprint_sha256, ..
        } = self
            .client
            .connect_ssh("box".into(), SshAnswers::default())
            .await
            .unwrap()
        else {
            panic!("expected an unknown host")
        };
        fingerprint_sha256
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.client.disconnect_all();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test]
async fn built_in_ssh_uses_profile_tickets_for_websocket_and_rest() {
    tokio::time::timeout(Duration::from_secs(15), async {
        use support::control::{ROOT_HOME, WORK_HOME};
        let fixture = Fixture::new();
        let fake = support::FakeGateway::start(support::FakeOptions::default()).await;
        let (control_port, control) = support::control::spawn_control_socket(fake.port).await;
        let bridge = unix_control(&fixture.dir, control_port).await;
        let ssh = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(ssh.local_addr().unwrap().port(), fake.port, &key);
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(fixture.dir.clone()),
            api_port: fake.port,
            ..Default::default()
        };
        let server = serve(
            ssh,
            PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
            owner.clone(),
        )
        .await;
        let answers = SshAnswers {
            accepted_fingerprint: Some(fixture.fingerprint().await),
            profile: Some("work".into()),
            ..Default::default()
        };
        let id = || "box".to_owned();
        assert_eq!(
            fixture.client.connect_ssh(id(), answers).await.unwrap(),
            SshConnectOutcome::Connected
        );
        assert!(fixture.client.ping(id()).await.unwrap());
        assert_eq!(
            fake.with(|s| s.upgrades[0].clone()),
            (
                Some("hermes-gateway-v1, hermes-gateway-ticket.Tk-1".into()),
                "/api/ws".into()
            )
        );
        fake.add_session("s1", "default");
        for offset in [0, 10] {
            fixture
                .client
                .rest_session_messages(id(), "s1".into(), Some("default".into()), 10, offset)
                .await
                .unwrap();
        }
        let grants: Vec<_> = control
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["verb"] == "session-ticket")
            .map(|r| {
                (
                    r["params"]["purpose"].to_string(),
                    r["params"]["profile_id"].to_string(),
                )
            })
            .collect();
        assert_eq!(
            grants,
            [
                ("interactive", WORK_HOME),
                ("native-http", ROOT_HOME),
                ("native-http", ROOT_HOME)
            ]
            .map(|(purpose, profile)| (format!("\"{purpose}\""), format!("\"{profile}\"")))
        );
        fake.with(|state| {
            let tickets: Vec<_> = state
                .http
                .iter()
                .map(|(_, headers)| headers["x-hermes-gateway-ticket"].as_str())
                .collect();
            assert_eq!(tickets, ["Tk-2", "Tk-3"]);
        });
        support::eventually(|| (owner.unsolicited.load(Ordering::SeqCst) == 1).then_some(()))
            .await
            .expect("client refused a server-initiated channel");
        fake.add_session("open-work", "work");
        fixture
            .client
            .resume_session(id(), "open-work".into(), Some("work".into()), false)
            .await
            .unwrap();
        assert!(fake.is_subscribed("open-work"));
        let socket = fixture.dir.join("gateway.sock");
        let restarting = fixture.dir.join("restarting.sock");
        std::fs::rename(&socket, &restarting).unwrap();
        owner.drop_sessions.send_replace(1);
        support::eventually(|| {
            matches!(fixture.client.connection_status(id()),
                hermes_core::ConnectionStatus::Reconnecting { message, .. }
                if message.contains("ticket authentication"))
            .then_some(())
        })
        .await
        .expect("waits for the ticket control socket");
        assert_eq!(fake.connections(), 1);
        assert_eq!(fake.requests("session.resume").len(), 1);
        assert_eq!(fake.with(|state| state.http.len()), 2);
        std::fs::rename(&restarting, &socket).unwrap();
        fixture.client.network_changed().await;
        fake.wait_for_request("session.resume", 2).await;
        let replay = fake.wait_for_request("session.events.since", 1).await;
        assert_eq!(replay[0]["session_id"], "open-work");
        assert_eq!(replay[0]["profile"], "work");
        assert!(
            support::eventually(|| fixture.client.is_connected(id()).then_some(()))
                .await
                .is_some()
        );
        assert_eq!(owner.auth.load(Ordering::SeqCst), 2);
        assert_eq!(
            fake.with(|state| state.upgrades[1].0.clone()).as_deref(),
            Some("hermes-gateway-v1, hermes-gateway-ticket.Tk-4")
        );
        assert_eq!(
            control
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r["verb"] == "session-ticket")
                .last()
                .unwrap()["params"]["profile_id"],
            WORK_HOME
        );

        // A different interactive profile on the same gateway gets a fresh attachment scope.
        let root = SshAnswers {
            profile: Some("default".into()),
            ..Default::default()
        };
        assert_eq!(
            fixture.client.connect_ssh(id(), root).await.unwrap(),
            SshConnectOutcome::Connected
        );
        assert_eq!(fake.requests("session.resume").len(), 2);
        // A control identity offering plaintext cannot downgrade an explicitly configured TLS route.
        let mut config = fixture.manager.get_gateway(id()).unwrap();
        config.endpoint = format!("wss://127.0.0.1:{}/api/ws", fake.port);
        fixture.manager.update_gateway(config).unwrap();
        let error = fixture
            .client
            .connect_ssh(id(), SshAnswers::default())
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not offer the configured TLS"));
        assert_eq!(fake.connections(), 3);
        fake.assert_contract();
        fixture.client.disconnect(id());
        server.abort();
        bridge.abort();
        let _ = server.await;
        let _ = bridge.await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn encrypted_imports_require_the_right_passphrase_after_trust() {
    tokio::time::timeout(Duration::from_secs(35), async {
        let passphrase = "dummy-fixture-only";
        for format in ["openssh", "mime-pem", "canonical-pem", "der"] {
            let fixture = Fixture::new();
            let fake = support::FakeGateway::start(support::FakeOptions {
                index_page: Some(
                    r#"<script>window.__HERMES_SESSION_TOKEN__ = "fixture-token";</script>"#.into(),
                ),
                ..Default::default()
            })
            .await;
            let key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
            let mut data = Vec::new();
            if format != "openssh" {
                keys::encode_pkcs8_pem_encrypted(&key, passphrase.as_bytes(), 1000, &mut data)
                    .unwrap();
            } else {
                data.extend_from_slice(
                    key.encrypt(&mut safe_rng(), passphrase)
                        .unwrap()
                        .to_openssh(keys::ssh_key::LineEnding::LF)
                        .unwrap()
                        .as_bytes(),
                );
            }
            if matches!(format, "canonical-pem" | "der") {
                let mut der = Vec::new();
                pkcs8::der::pem::Decoder::new_wrapped(&data, 76)
                    .unwrap()
                    .decode_to_end(&mut der)
                    .unwrap();
                data = if format == "der" {
                    der
                } else {
                    pkcs8::SecretDocument::try_from(der.as_slice())
                        .unwrap()
                        .to_pem("ENCRYPTED PRIVATE KEY", pkcs8::LineEnding::LF)
                        .unwrap()
                        .as_bytes()
                        .to_vec()
                };
            }
            let imported = fixture
                .client
                .import_ssh_key(data.clone(), Some(passphrase.into()))
                .await
                .unwrap_or_else(|error| panic!("{format} import failed: {error}"));
            assert_eq!(
                fixture.secrets.0.lock().unwrap().values().next(),
                Some(&data)
            );
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.configure(listener.local_addr().unwrap().port(), fake.port, &imported);
            let owner = Owner {
                authorized: Some(key.public_key().clone()),
                home: Some(fixture.dir.clone()),
                api_port: fake.port,
                ..Default::default()
            };
            let server = serve(
                listener,
                PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
                owner.clone(),
            )
            .await;
            let fingerprint = fixture.fingerprint().await;
            let id = || "box".to_owned();
            let answer = SshAnswers {
                accepted_fingerprint: Some(fingerprint),
                ..Default::default()
            };
            assert_eq!(
                fixture.client.connect_ssh(id(), answer).await.unwrap(),
                SshConnectOutcome::PassphraseRequired {
                    key_id: imported.key_id.clone()
                }
            );
            let wrong = SshAnswers {
                passphrase: Some("dummy-wrong".into()),
                save_passphrase: true,
                ..Default::default()
            };
            assert_eq!(
                fixture.client.connect_ssh(id(), wrong).await.unwrap(),
                SshConnectOutcome::PassphraseIncorrect {
                    key_id: imported.key_id.clone()
                }
            );
            assert_eq!(owner.auth.load(Ordering::SeqCst), 0);
            let right = SshAnswers {
                passphrase: Some(passphrase.into()),
                ..Default::default()
            };
            assert_eq!(
                fixture.client.connect_ssh(id(), right).await.unwrap(),
                SshConnectOutcome::Connected
            );
            assert!(fixture.client.ping(id()).await.unwrap());
            assert_eq!(
                fake.with(|s| s.upgrades[0].clone()),
                (None, "/api/ws?token=fixture-token".into())
            );
            assert_eq!(
                fixture.secrets.0.lock().unwrap().len(),
                1,
                "saving the passphrase is opt-in"
            );
            let registry = std::fs::read_to_string(fixture.manager.config_path()).unwrap();
            assert!(
                !registry.contains(passphrase)
                    && !registry.contains("PRIVATE KEY")
                    && !registry.contains("fixture-token")
            );
            fixture.client.disconnect(id());
            let reopened = HermesClient::new(fixture.manager.clone());
            assert!(matches!(
                reopened
                    .connect_ssh(id(), SshAnswers::default())
                    .await
                    .unwrap(),
                SshConnectOutcome::PassphraseRequired { .. }
            ));
            let saved = SshAnswers {
                passphrase: Some(passphrase.into()),
                save_passphrase: true,
                ..Default::default()
            };
            assert_eq!(
                reopened.connect_ssh(id(), saved).await.unwrap(),
                SshConnectOutcome::Connected
            );
            reopened.disconnect(id());
            let reopened = HermesClient::new(fixture.manager.clone());
            assert_eq!(
                reopened
                    .connect_ssh(id(), SshAnswers::default())
                    .await
                    .unwrap(),
                SshConnectOutcome::Connected
            );
            reopened.disconnect(id());
            fixture.client.delete_ssh_key(imported.key_id).unwrap();
            assert!(fixture.secrets.0.lock().unwrap().is_empty());
            server.abort();
            let _ = server.await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn previews_share_a_listener_and_stale_leases_cannot_close_it() {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(15), async {
        let fixture = Fixture::new();
        let fake = support::FakeGateway::start(support::FakeOptions::default()).await;
        let page = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let preview_port = page.local_addr().unwrap().port();
        let pages = tokio::spawn(async move {
            while let Ok((mut peer, _)) = page.accept().await {
                let _ = peer.write_all(b"preview-fixture").await;
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(listener.local_addr().unwrap().port(), fake.port, &key);
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(fixture.dir.clone()),
            api_port: fake.port,
            preview_port,
            ..Default::default()
        };
        let server = serve(
            listener,
            PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
            owner.clone(),
        )
        .await;
        let id = || "box".to_owned();
        let client = &fixture.client;
        let answers = SshAnswers {
            accepted_fingerprint: Some(fixture.fingerprint().await),
            ..Default::default()
        };
        assert_eq!(
            client.connect_ssh(id(), answers).await.unwrap(),
            SshConnectOutcome::Connected
        );
        assert!(client.forward_ssh_preview(id(), fake.port).await.is_err());
        assert!(client.forward_ssh_preview(id(), 0).await.is_err());
        let protected = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut other = fixture.manager.get_gateway(id()).unwrap();
        other.id = "other".into();
        other.ssh_remote_port = Some(protected.local_addr().unwrap().port());
        fixture.manager.add_gateway(other.clone()).unwrap();
        assert!(client
            .forward_ssh_preview(id(), other.ssh_remote_port.unwrap())
            .await
            .is_err());
        let first = client
            .forward_ssh_preview(id(), preview_port)
            .await
            .unwrap();
        let next = client
            .forward_ssh_preview(id(), preview_port)
            .await
            .unwrap();
        assert_eq!(first.local_port, next.local_port);
        assert_eq!(first.generation, next.generation);
        assert_ne!(first.lease_id, next.lease_id);
        client.release_ssh_preview(id(), first.clone()).await;
        client.release_ssh_preview(id(), first).await;
        let mut peer = TcpStream::connect(("127.0.0.1", next.local_port))
            .await
            .unwrap();
        let mut marker = [0; 15];
        peer.read_exact(&mut marker).await.unwrap();
        assert_eq!(&marker, b"preview-fixture");
        let old_port = next.local_port;
        client.release_ssh_preview(id(), next.clone()).await;
        assert!(TcpStream::connect(("127.0.0.1", old_port)).await.is_err());
        let later = client
            .forward_ssh_preview(id(), preview_port)
            .await
            .unwrap();
        assert_ne!(next.generation, later.generation);
        client.release_ssh_preview(id(), next).await;
        assert!(TcpStream::connect(("127.0.0.1", later.local_port))
            .await
            .is_ok());
        // Register a configured port on the sibling route. Inspect only listener lifecycle.
        other.ssh_remote_port = Some(preview_port);
        fixture.manager.update_gateway(other).unwrap();
        let rebound = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(socket) = TcpListener::bind(("127.0.0.1", later.local_port)).await {
                    break socket;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("overlapping lease retired");
        drop(rebound);
        assert!(client
            .forward_ssh_preview(id(), preview_port)
            .await
            .is_err());
        owner.drop_sessions.send_replace(1);
        for _ in 0..100 {
            if TcpStream::connect(("127.0.0.1", later.local_port))
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(TcpStream::connect(("127.0.0.1", later.local_port))
            .await
            .is_err());
        client.disconnect(id());
        server.abort();
        pages.abort();
        let _ = server.await;
        let _ = pages.await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn obsolete_ssh_algorithms_do_not_reach_authentication() {
    tokio::time::timeout(Duration::from_secs(90), async {
        use std::borrow::Cow;
        let fixture = Fixture::new();
        let key = fixture.client.generate_ssh_key().unwrap();
        for cbc in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.configure(listener.local_addr().unwrap().port(), 8642, &key);
            let owner = Owner::default();
            let mut preference = russh::Preferred::DEFAULT;
            let algorithm = if cbc {
                preference.cipher = Cow::Borrowed(&[russh::cipher::AES_128_CBC]);
                Algorithm::Ed25519
            } else {
                preference.key = Cow::Borrowed(&[Algorithm::Rsa { hash: None }]);
                Algorithm::Rsa { hash: None }
            };
            let host_key = if cbc {
                PrivateKey::random(&mut safe_rng(), algorithm).unwrap()
            } else {
                tokio::task::spawn_blocking(dummy_rsa).await.unwrap()
            };
            let server = serve_with(listener, host_key, owner.clone(), preference).await;
            assert!(fixture
                .client
                .connect_ssh("box".into(), SshAnswers::default())
                .await
                .is_err());
            assert_eq!(owner.auth.load(Ordering::SeqCst), 0);
            assert!(fixture.client.list_ssh_host_keys().unwrap().is_empty());
            server.abort();
            let _ = server.await;
            fixture.manager.remove_gateway("box".into()).unwrap();
        }
    })
    .await
    .unwrap();
}

fn dummy_rsa() -> PrivateKey {
    use keys::ssh_key::private::{KeypairData, RsaKeypair};
    PrivateKey::new(
        KeypairData::Rsa(RsaKeypair::random(&mut safe_rng(), 2048).unwrap()),
        "",
    )
    .unwrap()
}

#[tokio::test]
async fn disconnect_cancels_an_inflight_handshake() {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(5), async {
        let fixture = Fixture::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(listener.local_addr().unwrap().port(), 8642, &key);
        let client = fixture.client.clone();
        let dialing = tokio::spawn(async move {
            client
                .connect_ssh("box".into(), SshAnswers::default())
                .await
        });
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut banner = [0; 4];
        peer.read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner, b"SSH-");
        fixture.client.disconnect("box".into());
        assert!(matches!(
            dialing.await.unwrap(),
            Err(hermes_core::HermesError::NotConnected)
        ));
        let mut tail = Vec::new();
        peer.read_to_end(&mut tail).await.unwrap();
        assert_eq!(
            fixture.client.connection_status("box".into()),
            hermes_core::ConnectionStatus::Disconnected
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn invalid_control_identity_does_not_fall_back_to_dashboard_credentials() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    tokio::time::timeout(Duration::from_secs(10), async {
        let fixture = Fixture::new();
        let fake = support::FakeGateway::start(support::FakeOptions {
            index_page: Some(
                r#"<script>window.__HERMES_SESSION_TOKEN__ = "unused-fixture-token";</script>"#
                    .into(),
            ),
            ..Default::default()
        })
        .await;
        let control = UnixListener::bind(fixture.dir.join("gateway.sock")).unwrap();
        let bad_control = tokio::spawn(async move {
            let (peer, _) = control.accept().await.unwrap();
            let mut peer = BufReader::new(peer);
            let mut request = String::new();
            peer.read_line(&mut request).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&request).unwrap()["verb"],
                "identify"
            );
            peer.get_mut()
                .write_all(b"{\"ok\":true,\"result\":{\"runtime_protocol\":2}}\n")
                .await
                .unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(listener.local_addr().unwrap().port(), fake.port, &key);
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(fixture.dir.clone()),
            api_port: fake.port,
            ..Default::default()
        };
        let server = serve(
            listener,
            PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
            owner,
        )
        .await;
        let answers = SshAnswers {
            accepted_fingerprint: Some(fixture.fingerprint().await),
            ..Default::default()
        };
        let error = fixture
            .client
            .connect_ssh("box".into(), answers)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("runtime protocol"));
        bad_control.await.unwrap();
        fake.with(|state| assert!(state.http.is_empty() && state.upgrades.is_empty()));
        server.abort();
        let _ = server.await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn pem_ecdsa_and_rsa_keys_authenticate_to_the_connector() {
    use russh::keys::EcdsaCurve;
    let rsa = tokio::task::spawn_blocking(dummy_rsa).await.unwrap();
    for key in [
        PrivateKey::random(
            &mut safe_rng(),
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256,
            },
        )
        .unwrap(),
        PrivateKey::random(
            &mut safe_rng(),
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP384,
            },
        )
        .unwrap(),
        rsa,
    ] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let fixture = Fixture::new();
            let fake = support::FakeGateway::start(support::FakeOptions::default()).await;
            let mut pem = Vec::new();
            keys::encode_pkcs8_pem(&key, &mut pem).unwrap();
            let imported = fixture.client.import_ssh_key(pem, None).await.unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.configure(listener.local_addr().unwrap().port(), fake.port, &imported);
            let owner = Owner {
                authorized: Some(key.public_key().clone()),
                home: Some(fixture.dir.clone()),
                api_port: fake.port,
                ..Default::default()
            };
            let server = serve(
                listener,
                PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
                owner.clone(),
            )
            .await;
            let answers = SshAnswers {
                accepted_fingerprint: Some(fixture.fingerprint().await),
                ..Default::default()
            };
            assert_eq!(
                fixture
                    .client
                    .connect_ssh("box".into(), answers)
                    .await
                    .unwrap(),
                SshConnectOutcome::Connected
            );
            assert_eq!(owner.auth.load(Ordering::SeqCst), 1);
            fixture.client.disconnect_all();
            server.abort();
            let _ = server.await;
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn inner_tls_still_checks_the_certificate_and_hostname() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let ca = support::tls::TestCa::new("dummy SSH gateway CA");
        for matching_name in [false, true] {
            let fixture = Fixture::new();
            let fake = support::FakeGateway::start(support::FakeOptions {
                index_page: Some(
                    r#"<script>window.__HERMES_SESSION_TOKEN__ = "tls-fixture";</script>"#.into(),
                ),
                ..Default::default()
            })
            .await;
            let leaf = if matching_name {
                ca.loopback_cert()
            } else {
                ca.server_cert(&["wrong.invalid"])
            };
            let tls = support::tls::TlsFront::start(fake.port, &leaf).await;
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let key = fixture.client.generate_ssh_key().unwrap();
            fixture.configure(listener.local_addr().unwrap().port(), tls.port, &key);
            let mut config = fixture.manager.get_gateway("box".into()).unwrap();
            config.endpoint = format!("wss://127.0.0.1:{}/api/ws", tls.port);
            config.pinned_ca_pem = Some(ca.ca_pem.clone());
            fixture.manager.update_gateway(config).unwrap();
            let owner = Owner {
                authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
                home: Some(fixture.dir.clone()),
                api_port: tls.port,
                ..Default::default()
            };
            let server = serve(
                listener,
                PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
                owner,
            )
            .await;
            let answers = SshAnswers {
                accepted_fingerprint: Some(fixture.fingerprint().await),
                ..Default::default()
            };
            let result = fixture.client.connect_ssh("box".into(), answers).await;
            if matching_name {
                assert_eq!(result.unwrap(), SshConnectOutcome::Connected);
                assert!(fixture.client.ping("box".into()).await.unwrap());
                assert!(fixture
                    .client
                    .http_get_json("box".into(), "/api/sessions/search?q=fixture".into(), None)
                    .await
                    .is_ok());
                assert!(
                    tls.handshakes() >= 3,
                    "TLS on index, WebSocket, and REST channels"
                );
            } else {
                assert!(result.is_err());
                assert_eq!(tls.handshakes(), 0);
                fake.with(|state| assert!(state.http.is_empty() && state.upgrades.is_empty()));
            }
            fixture.client.disconnect_all();
            server.abort();
            let _ = server.await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn discovery_distinguishes_missing_home_and_unusable_control_pointer() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let fixture = Fixture::new();
        let fake = support::FakeGateway::start(support::FakeOptions {
            index_page: Some(
                r#"<script>window.__HERMES_SESSION_TOKEN__ = "unused-fixture";</script>"#.into(),
            ),
            ..Default::default()
        })
        .await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(listener.local_addr().unwrap().port(), fake.port, &key);
        let home = fixture.dir.join("uncreated-home");
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(home.clone()),
            api_port: fake.port,
            ..Default::default()
        };
        let server = serve(
            listener,
            PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
            owner,
        )
        .await;
        let answers = SshAnswers {
            accepted_fingerprint: Some(fixture.fingerprint().await),
            ..Default::default()
        };
        let error = fixture.client.connect_ssh("box".into(), answers).await.unwrap_err();
        assert!(error.to_string().contains("Could not find the Hermes home"));
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("gateway.sock.path"), "not-a-valid-socket-path").unwrap();

        let outcome = fixture.client.connect_ssh("box".into(), SshAnswers::default()).await;
        assert!(matches!(outcome, Err(error) if error.to_string().contains("unusable Hermes control socket")));
        fake.with(|state| assert!(state.http.is_empty() && state.upgrades.is_empty()));
        server.abort();
        let _ = server.await;
    }).await.unwrap();
}

#[tokio::test]
async fn releasing_preview_during_open_closes_only_its_late_channel() {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(12), async {
        let fixture = Fixture::new();
        let fake = support::FakeGateway::start(support::FakeOptions::default()).await;
        let page = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let preview_port = page.local_addr().unwrap().port();
        let pages = tokio::spawn(async move {
            while let Ok((mut peer, _)) = page.accept().await {
                let _ = peer.write_all(b"page").await;
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(listener.local_addr().unwrap().port(), fake.port, &key);
        let gate = Arc::new(Gate::default());
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(fixture.dir.clone()),
            api_port: fake.port,
            preview_port,
            preview_gate: Some(gate.clone()),
            ..Default::default()
        };
        let server = serve(
            listener,
            PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
            owner.clone(),
        )
        .await;
        let answers = SshAnswers {
            accepted_fingerprint: Some(fixture.fingerprint().await),
            ..Default::default()
        };
        let client = &fixture.client;
        let id = || "box".to_owned();
        assert_eq!(
            client.connect_ssh(id(), answers).await.unwrap(),
            SshConnectOutcome::Connected
        );
        let first = client
            .forward_ssh_preview(id(), preview_port)
            .await
            .unwrap();
        let mut peer = TcpStream::connect(("127.0.0.1", first.local_port))
            .await
            .unwrap();
        gate.started.notified().await;
        client.release_ssh_preview(id(), first.clone()).await;
        assert_eq!(peer.read(&mut [0; 1]).await.unwrap(), 0);
        assert!(TcpStream::connect(("127.0.0.1", first.local_port))
            .await
            .is_err());

        let second = client
            .forward_ssh_preview(id(), preview_port)
            .await
            .unwrap();
        gate.proceed.notify_one();
        gate.closed.notified().await;
        let mut peer = TcpStream::connect(("127.0.0.1", second.local_port))
            .await
            .unwrap();
        let mut body = [0; 4];
        peer.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"page");
        assert!(client.ping(id()).await.unwrap());
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1);
        client.disconnect(id());
        server.abort();
        pages.abort();
        let _ = server.await;
        let _ = pages.await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn manager_revocation_cancels_an_overlapping_login_on_another_client() {
    tokio::time::timeout(Duration::from_secs(20), async {
        for delete_key in [false, true] {
            let fixture = Fixture::new();
            let fake = support::FakeGateway::start(support::FakeOptions::default()).await;
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ssh_port = listener.local_addr().unwrap().port();
            let key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
            let mut pem = Vec::new();
            let passphrase = "dummy-revocation-fixture";
            keys::encode_pkcs8_pem_encrypted(&key, passphrase.as_bytes(), 1000, &mut pem).unwrap();
            let imported = fixture
                .client
                .import_ssh_key(pem, Some(passphrase.into()))
                .await
                .unwrap();
            fixture.configure(ssh_port, fake.port, &imported);
            let gate = Arc::new(Gate::default());
            let owner = Owner {
                authorized: Some(key.public_key().clone()),
                home: Some(fixture.dir.clone()),
                api_port: fake.port,
                auth_gate: Some(gate.clone()),
                ..Default::default()
            };
            let server = serve(
                listener,
                PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
                owner,
            )
            .await;
            let client = fixture.client.clone();
            let answers = SshAnswers {
                accepted_fingerprint: Some(fixture.fingerprint().await),
                passphrase: Some(passphrase.into()),
                save_passphrase: true,
                ..Default::default()
            };
            let login =
                tokio::spawn(async move { client.connect_ssh("box".into(), answers).await });
            gate.started.notified().await;
            let other = HermesClient::new(fixture.manager.clone());
            if delete_key {
                other.delete_ssh_key(imported.key_id.clone()).unwrap();
            } else {
                other
                    .forget_ssh_host_key("127.0.0.1".into(), ssh_port)
                    .unwrap();
            }
            gate.proceed.notify_one();
            assert!(login.await.unwrap().is_err());
            assert!(fake.with(|state| state.upgrades.is_empty()));
            assert!(!fixture
                .secrets
                .0
                .lock()
                .unwrap()
                .contains_key(&format!("ssh-passphrase/{}", imported.key_id)));
            if !delete_key {
                let fresh = SshAnswers {
                    accepted_fingerprint: Some(fixture.fingerprint().await),
                    passphrase: Some(passphrase.into()),
                    ..Default::default()
                };
                assert_eq!(
                    fixture
                        .client
                        .connect_ssh("box".into(), fresh)
                        .await
                        .unwrap(),
                    SshConnectOutcome::Connected
                );
            }
            fixture.client.disconnect_all();
            server.abort();
            let _ = server.await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejected_ssh_key_on_reconnect_fails_fatally_after_one_attempt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let fixture = Fixture::new();
        let recorder = Arc::new(support::Recorder::default());
        fixture
            .client
            .set_listener(Box::new(support::Listener(recorder.clone())));
        let mut policy = support::fast_policy();
        policy.reconnect_base_ms = 20;
        policy.reconnect_cap_ms = 40;
        fixture.client.set_connection_policy(policy);

        let fake = support::FakeGateway::start(support::FakeOptions::default()).await;
        let (control_port, _control) = support::control::spawn_control_socket(fake.port).await;
        let bridge = unix_control(&fixture.dir, control_port).await;
        let ssh = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = fixture.client.generate_ssh_key().unwrap();
        fixture.configure(ssh.local_addr().unwrap().port(), fake.port, &key);
        let owner = Owner {
            authorized: Some(PublicKey::from_openssh(&key.public_key).unwrap()),
            home: Some(fixture.dir.clone()),
            api_port: fake.port,
            ..Default::default()
        };
        let server = serve(
            ssh,
            PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap(),
            owner.clone(),
        )
        .await;

        let answers = SshAnswers {
            accepted_fingerprint: Some(fixture.fingerprint().await),
            ..Default::default()
        };
        assert_eq!(
            fixture.client.connect_ssh("box".into(), answers).await.unwrap(),
            SshConnectOutcome::Connected
        );
        assert_eq!(owner.auth.load(Ordering::SeqCst), 1);

        // Simulate key removal from authorized_keys, then drop the live session and socket so
        // reconnect_loop redials via resolve_ssh.
        owner.reject_auth.store(true, Ordering::SeqCst);
        owner.drop_sessions.send_modify(|n| *n += 1);
        fake.drop_connection();

        recorder
            .wait("fatal SSH key refusal", |heard| {
                heard.iter().any(|h| {
                    matches!(
                        h,
                        support::Heard::State(gw, hermes_core::ConnectionStatus::Failed { message })
                            if gw == "box" && message.contains("authorized_keys")
                    )
                })
            })
            .await;

        assert_eq!(
            owner.auth.load(Ordering::SeqCst),
            2,
            "expected exactly 1 initial auth + 1 rejected reconnect auth"
        );
        // Wait well past multiple reconnect_cap_ms windows and confirm reconnect_loop stopped.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            owner.auth.load(Ordering::SeqCst),
            2,
            "rejected SSH key must not keep retrying in the background"
        );
        assert!(matches!(
            fixture.client.connection_status("box".into()),
            hermes_core::ConnectionStatus::Failed { ref message }
                if message.starts_with("connection error: ") && message.contains("authorized_keys")
        ));

        fixture.client.disconnect_all();
        server.abort();
        bridge.abort();
        let _ = server.await;
        let _ = bridge.await;
    })
    .await
    .unwrap();
}
