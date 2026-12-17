//! OpenSSH transport for gateways saved by the Swift app.

use std::{
    net::TcpListener,
    path::PathBuf,
    process::Stdio,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use hermes_core::{
    GatewayConfig,
    gateway_control::gateway_identify,
    ssh::{
        parse_remote_discovery, remote_discovery_script, ssh_control_arguments,
        ssh_discovery_arguments, ssh_error_message, ssh_forward_arguments, ssh_master_arguments,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    time,
};

const SSH: &str = "/usr/bin/ssh";

/// The ssh to run. Tests stand a script in for it.
fn program() -> std::ffi::OsString {
    #[cfg(test)]
    if let Some(path) = std::env::var_os("HERMES_TEST_SSH") {
        return path;
    }
    SSH.into()
}

/// The ssh processes running, each with its folder. Quitting ends the app without dropping
/// them, so they are stopped from here.
static RUNNING: Mutex<Vec<(u32, PathBuf)>> = Mutex::new(Vec::new());

fn running() -> std::sync::MutexGuard<'static, Vec<(u32, PathBuf)>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps one ssh listed for as long as it is ours.
struct Listed(Option<u32>);

impl Drop for Listed {
    fn drop(&mut self) {
        running().retain(|(pid, _)| Some(*pid) != self.0);
    }
}

/// Stops every ssh this app started: for quitting.
pub fn close_all() {
    for (pid, folder) in running().drain(..) {
        let _ = std::process::Command::new("/bin/kill")
            .arg(pid.to_string())
            .status();
        let _ = std::fs::remove_dir_all(folder);
    }
}

pub struct Tunnel {
    // Drop the master before removing the directory containing its control socket.
    master: Child,
    _listed: Listed,
    _dir: tempfile::TempDir,
    pub api_port: u16,
    pub remote_api_port: u16,
    pub control_port: Option<u16>,
}

impl Tunnel {
    /// ssh has exited (sleep, network change, server restart): its forwards went with it.
    pub fn is_dead(&mut self) -> bool {
        !matches!(self.master.try_wait(), Ok(None))
    }
}

pub struct Failure {
    pub message: String,
    /// The login asked for a secret and still failed: trying again by itself would only
    /// ask again.
    pub asked: bool,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            asked: false,
        }
    }
}

pub async fn connect(config: &GatewayConfig) -> Result<Tunnel, Failure> {
    let dir = tempfile::Builder::new()
        .prefix("hermes-ssh-")
        .tempdir_in("/tmp")
        .map_err(error)?;
    let socket = dir.path().join("control").to_string_lossy().into_owned();
    let args = ssh_master_arguments(config.clone(), socket.clone()).map_err(error)?;
    let executable = std::env::current_exe().map_err(error)?;
    let askpass_state = dir.path().join("askpass");
    std::fs::create_dir(&askpass_state).map_err(error)?;
    let mut master = Command::new(program())
        .args(args)
        .env("SSH_ASKPASS", executable)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("HERMES_DESKTOP_ASKPASS", "1")
        .env("HERMES_DESKTOP_ASKPASS_STATE", &askpass_state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(error)?;
    let listed = Listed(master.id());
    if let Some(pid) = master.id() {
        running().push((pid, dir.path().to_owned()));
    }
    let mut stderr = master.stderr.take().expect("piped SSH stderr");
    let stderr = tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        let mut tail = Vec::new();
        while let Ok(n) = stderr.read(&mut buffer).await {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buffer[..n]);
            if tail.len() > 8192 {
                tail.drain(..tail.len() - 8192);
            }
        }
        String::from_utf8_lossy(&tail).into_owned()
    });
    let check =
        ssh_control_arguments(config.clone(), socket.clone(), "check".into()).map_err(error)?;
    let login = time::timeout(Duration::from_secs(120), async {
        loop {
            if master.try_wait().map_err(error)?.is_some() {
                return Err(ssh_error_message(
                    config.clone(),
                    stderr.await.unwrap_or_default(),
                ));
            }
            if std::path::Path::new(&socket).exists() && run(&check, None).await?.status.success() {
                return Ok(());
            }
            time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .map_err(|_| "Timed out waiting for SSH login.".to_owned())
    .and_then(|login| login);
    if let Err(message) = login {
        // The askpass helper leaves a mark for each secret asked of it.
        let asked = std::fs::read_dir(&askpass_state).is_ok_and(|mut marks| marks.next().is_some());
        return Err(Failure { message, asked });
    }

    let args = ssh_discovery_arguments(config.clone(), socket.clone()).map_err(error)?;
    let response = run(&args, Some(remote_discovery_script())).await?;
    if !response.status.success() {
        return Err(ssh_error_message(
            config.clone(),
            String::from_utf8_lossy(&response.stderr).into_owned(),
        )
        .into());
    }
    let remote = parse_remote_discovery(String::from_utf8_lossy(&response.stdout).into_owned())
        .map_err(error)?;
    let (port, control_port) = match remote.control_socket {
        Some(target) => {
            let control = forward(config, &socket, target).await?;
            let identity = gateway_identify(control).await.map_err(error)?;
            (identity.api_port, Some(control))
        }
        None => (config.remote_port(), None),
    };
    let api_port = forward(config, &socket, format!("127.0.0.1:{port}")).await?;
    Ok(Tunnel {
        master,
        _listed: listed,
        _dir: dir,
        api_port,
        remote_api_port: port,
        control_port,
    })
}

async fn forward(config: &GatewayConfig, socket: &str, target: String) -> Result<u16, String> {
    let port = TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map_err(error)?
        .port();
    let args = ssh_forward_arguments(config.clone(), socket.to_owned(), port, target, false)
        .map_err(error)?;
    let response = run(&args, None).await?;
    if !response.status.success() {
        return Err(ssh_error_message(
            config.clone(),
            String::from_utf8_lossy(&response.stderr).into_owned(),
        ));
    }
    Ok(port)
}

async fn run(args: &[String], input: Option<String>) -> Result<std::process::Output, String> {
    time::timeout(Duration::from_secs(20), async {
        let mut child = Command::new(program())
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(error)?;
        if let Some(input) = input {
            child
                .stdin
                .take()
                .expect("piped SSH stdin")
                .write_all(input.as_bytes())
                .await
                .map_err(error)?;
        }
        child.wait_with_output().await.map_err(error)
    })
    .await
    .map_err(|_| "Timed out waiting for SSH.".to_owned())?
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// OpenSSH invokes this binary as a separate helper, so its modal runs without blocking GPUI.
pub fn askpass() -> std::process::ExitCode {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
        NSControlStateValueOn, NSSecureTextField,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
        io::Write,
        process::ExitCode,
    };
    use zeroize::Zeroizing;

    const SERVICE: &str = "Hermes SSH";

    let Some(prompt) = std::env::args().nth(1) else {
        return ExitCode::FAILURE;
    };
    let prompt = prompt.trim();
    let Some(main) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.activate();
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str(prompt));

    match std::env::var("SSH_ASKPASS_PROMPT").as_deref() {
        Ok("confirm") => {
            alert.addButtonWithTitle(&NSString::from_str("Yes"));
            alert.addButtonWithTitle(&NSString::from_str("No"));
            return if alert.runModal() == NSAlertFirstButtonReturn {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Ok("none") => {
            alert.addButtonWithTitle(&NSString::from_str("OK"));
            alert.runModal();
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    let reply = |answer: &[u8]| {
        let mut out = std::io::stdout().lock();
        if out
            .write_all(answer)
            .and_then(|_| out.write_all(b"\n"))
            .is_ok()
        {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    };
    let first_try = std::env::var_os("HERMES_DESKTOP_ASKPASS_STATE").is_some_and(|directory| {
        let mut hash = DefaultHasher::new();
        prompt.hash(&mut hash);
        let marker = std::path::Path::new(&directory).join(format!("{:016x}", hash.finish()));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker)
            .is_ok()
    });
    if first_try && let Ok(saved) = get_generic_password(SERVICE, prompt) {
        let saved = Zeroizing::new(saved);
        return reply(&saved);
    }

    alert.setInformativeText(&NSString::from_str(
        "Hermes is opening an SSH tunnel to a gateway.",
    ));
    alert.addButtonWithTitle(&NSString::from_str("Continue"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    alert.setShowsSuppressionButton(true);
    let save = alert.suppressionButton();
    if let Some(save) = &save {
        save.setTitle(&NSString::from_str("Save in Keychain"));
    }
    let field = NSSecureTextField::initWithFrame(
        NSSecureTextField::alloc(main),
        NSRect::new(NSPoint::new(0., 0.), NSSize::new(280., 24.)),
    );
    alert.setAccessoryView(Some(&field));
    alert.layout();
    alert.window().setInitialFirstResponder(Some(&field));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return ExitCode::FAILURE;
    }
    let answer = Zeroizing::new(field.stringValue().to_string());
    if !answer.is_empty()
        && save
            .as_ref()
            .is_some_and(|save| save.state() == NSControlStateValueOn)
    {
        let _ = set_generic_password(SERVICE, prompt, answer.as_bytes());
    }
    reply(answer.as_bytes())
}
