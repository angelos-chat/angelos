//! SSH mode support: `~/.ssh/config` host discovery, target validation, and the ssh command lines
//! the apps run: a ControlMaster connection, port forwards on it, and a discovery script that
//! finds the Hermes home and the gateway's control socket on the SSH host.
//!
//! The ssh processes are owned by each app (they need the platform's process APIs); everything
//! that can be decided without spawning lives here so it is shared and tested.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use crate::error::{HermesError, Result};
use crate::models::GatewayConfig;

/// Path of the gateway's WebSocket when the configured endpoint does not name one.
pub const DEFAULT_WS_PATH: &str = "/api/ws";
/// Seconds ssh waits for the TCP connection before giving up.
pub const CONNECT_TIMEOUT_SECS: u32 = 15;
/// `Include` nesting ssh itself allows.
const MAX_INCLUDE_DEPTH: usize = 16;

// MARK: - ~/.ssh/config

/// Split a config line into `(keyword, arguments)`; ssh accepts `Key value` and `Key=value`.
fn keyword_line(raw: &str) -> Option<(String, &str)> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let (key, rest) = line.split_at(end);
    let rest = rest.trim_start().strip_prefix('=').unwrap_or(rest).trim();
    Some((key.to_ascii_lowercase(), rest))
}

/// Arguments of a config directive, honouring double quotes.
fn arguments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Concrete `Host` aliases in one config file: patterns (`*`, `?`) and negations (`!`) are
/// skipped because they cannot be dialled. Order is preserved, duplicates dropped.
pub fn parse_ssh_config_hosts(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut hosts = Vec::new();
    for (key, rest) in text.lines().filter_map(keyword_line) {
        if key != "host" {
            continue;
        }
        for pattern in arguments(rest) {
            if pattern.contains(['*', '?']) || pattern.starts_with('!') {
                continue;
            }
            if seen.insert(pattern.clone()) {
                hosts.push(pattern);
            }
        }
    }
    hosts
}

/// Raw `Include` arguments of one config file.
pub fn parse_ssh_config_includes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(keyword_line)
        .filter(|(key, _)| key == "include")
        .flat_map(|(_, rest)| arguments(rest))
        .collect()
}

/// `*` / `?` wildcard match of one path component.
fn wildcard_match(pattern: &[char], name: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => {
            wildcard_match(&pattern[1..], name) || (!name.is_empty() && wildcard_match(pattern, &name[1..]))
        }
        (Some('?'), Some(_)) => wildcard_match(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => wildcard_match(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// Expand wildcards in any component of `path`, returning existing matches in sorted order
/// (ssh uses `glob(3)`, which sorts too).
fn expand_glob(path: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::new()];
    for component in path.components() {
        let part = component.as_os_str().to_string_lossy();
        let is_pattern = matches!(component, Component::Normal(_)) && part.contains(['*', '?']);
        if !is_pattern {
            candidates.iter_mut().for_each(|c| c.push(component.as_os_str()));
            continue;
        }
        let pattern: Vec<char> = part.chars().collect();
        let mut next = Vec::new();
        for dir in &candidates {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                // Like glob(3), a wildcard never matches a leading dot.
                .filter(|n| !n.starts_with('.') || pattern.first() == Some(&'.'))
                .filter(|n| wildcard_match(&pattern, &n.chars().collect::<Vec<_>>()))
                .collect();
            names.sort();
            next.extend(names.into_iter().map(|n| dir.join(n)));
        }
        candidates = next;
    }
    candidates
}

/// Hosts from `root` and every file it (transitively) `Include`s. Relative includes resolve
/// against `<home>/.ssh`, like ssh does for the user config. Unreadable files are skipped.
pub fn collect_ssh_config_hosts(root: &Path, home: &Path) -> Vec<String> {
    fn walk(path: &Path, home: &Path, depth: usize, visited: &mut HashSet<PathBuf>, out: &mut Vec<String>) {
        // Canonical paths so `config.d/../config` is recognised as already visited.
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if depth > MAX_INCLUDE_DEPTH || !visited.insert(key) {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else { return };
        for host in parse_ssh_config_hosts(&text) {
            if !out.contains(&host) {
                out.push(host);
            }
        }
        for token in parse_ssh_config_includes(&text) {
            let target = if let Some(rest) = token.strip_prefix("~/") {
                home.join(rest)
            } else if Path::new(&token).is_absolute() {
                PathBuf::from(&token)
            } else {
                home.join(".ssh").join(&token)
            };
            for file in expand_glob(&target) {
                walk(&file, home, depth + 1, visited, out);
            }
        }
    }

    let mut out = Vec::new();
    walk(root, home, 0, &mut HashSet::new(), &mut out);
    out
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// `Host` aliases from `~/.ssh/config` and its includes, for the SSH host picker.
#[uniffi::export]
pub fn list_ssh_config_hosts() -> Vec<String> {
    let Some(home) = home_dir() else { return Vec::new() };
    collect_ssh_config_hosts(&home.join(".ssh").join("config"), &home)
}

// MARK: - Validation

fn invalid(message: impl Into<String>) -> HermesError {
    HermesError::InvalidConfig { message: message.into() }
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

/// Reject anything ssh could parse as an option or that is clearly not a destination. Values
/// are passed as separate argv entries after `--`, so this is defence in depth plus clearer
/// errors than ssh's own.
pub fn validate_ssh_target(host: &str, user: Option<&str>, port: Option<u16>) -> Result<()> {
    if host.is_empty() {
        return Err(invalid("SSH host is required"));
    }
    if host.starts_with('-') {
        return Err(invalid("SSH host must not start with “-”"));
    }
    if has_control_chars(host) {
        return Err(invalid("SSH host contains control characters"));
    }
    if host.chars().any(char::is_whitespace) {
        return Err(invalid("SSH host must not contain spaces — enter only the host or ~/.ssh/config alias"));
    }
    if host.contains('@') {
        return Err(invalid("enter the SSH user in the User field, not as user@host"));
    }
    if host.contains(':') {
        // Only a bare IPv6 address may contain colons; never echo the rest (could be a password).
        let ipv6 = host.matches(':').count() >= 2
            && host.split('%').next().unwrap_or("").chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
        if !ipv6 {
            return Err(invalid("SSH host contains “:” — put the port in the Port field"));
        }
    } else if !host.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err(invalid(format!("SSH host {host:?} is not a valid hostname, IP address, or alias")));
    }
    if let Some(user) = user {
        if user.starts_with('-') || has_control_chars(user) || user.chars().any(|c| c.is_whitespace() || c == '@') {
            return Err(invalid(format!("SSH user {user:?} is not valid")));
        }
    }
    if port == Some(0) {
        return Err(invalid("SSH port must be between 1 and 65535"));
    }
    Ok(())
}

fn validate_key_path(path: &str) -> Result<()> {
    if path.starts_with('-') || has_control_chars(path) {
        return Err(invalid("SSH key path is not valid"));
    }
    Ok(())
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Validate the SSH fields of an SSH-mode gateway.
pub fn validate_ssh_config(config: &GatewayConfig) -> Result<()> {
    let host = non_empty(&config.ssh_host).ok_or_else(|| invalid("SSH host is required in SSH mode"))?;
    validate_ssh_target(host, non_empty(&config.ssh_user), config.ssh_port)?;
    if let Some(key) = non_empty(&config.ssh_key_path) {
        validate_key_path(key)?;
    }
    if config.ssh_remote_port == Some(0) {
        return Err(invalid("remote Hermes port must be between 1 and 65535"));
    }
    Ok(())
}

// MARK: - Tunnel

fn expand_tilde(path: &str) -> String {
    match (path.strip_prefix("~/"), home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

/// Endpoint stored for a new SSH gateway: the gateway as seen from the SSH host.
#[uniffi::export]
pub fn default_ssh_endpoint(remote_port: Option<u16>) -> String {
    let port = remote_port.filter(|p| *p != 0).unwrap_or(crate::models::DEFAULT_SSH_REMOTE_PORT);
    format!("ws://127.0.0.1:{port}{DEFAULT_WS_PATH}")
}

// The SSH connection follows the desktop app (`apps/desktop/electron/ssh-connection.ts`): one
// OpenSSH ControlMaster per gateway does the only authentication, and every later step rides its
// control socket without logging in again: `-O check`, the discovery script, `-O forward` /
// `-O cancel` for port forwards, and `-O exit` at teardown.

/// `[user@]host` as ssh takes it.
fn destination(config: &GatewayConfig) -> String {
    let host = non_empty(&config.ssh_host).unwrap_or_default();
    match non_empty(&config.ssh_user) {
        Some(user) => format!("{user}@{host}"),
        None => host.to_owned(),
    }
}

/// Longest control path accepted: a Unix socket path holds about 104 bytes, and ssh appends a
/// `.` plus 16 random characters while it creates the socket.
const MAX_CONTROL_PATH: usize = 86;

fn validate_control_path(path: &str) -> Result<()> {
    if !path.starts_with('/') || has_control_chars(path) || path.len() > MAX_CONTROL_PATH {
        return Err(invalid(format!("SSH control path must be absolute and at most {MAX_CONTROL_PATH} bytes")));
    }
    Ok(())
}

/// Arguments (without the `ssh` program) for the master connection, which logs in once and
/// then holds the session open for the other commands:
///
/// `-M -S <control> -N -o ControlPersist=no [-p port] [-i key] -o … -- [user@]host`
///
/// No `BatchMode`: the app runs ssh with `SSH_ASKPASS_REQUIRE=force`, so a key passphrase is
/// asked for in a dialog. `accept-new` trusts a first-seen host key but refuses a changed one.
/// `ControlPersist=no` ties the session to this process, so stopping it ends everything.
#[uniffi::export]
pub fn ssh_master_arguments(config: GatewayConfig, control_path: String) -> Result<Vec<String>> {
    validate_ssh_config(&config)?;
    validate_control_path(&control_path)?;
    let mut args: Vec<String> = vec!["-M".into(), "-S".into(), control_path, "-N".into()];
    if let Some(port) = config.ssh_port {
        args.extend(["-p".into(), port.to_string()]);
    }
    if let Some(key) = non_empty(&config.ssh_key_path) {
        args.extend(["-i".into(), expand_tilde(key)]);
    }
    for option in [
        "ControlPersist=no".to_owned(),
        "ExitOnForwardFailure=yes".into(),
        "StrictHostKeyChecking=accept-new".into(),
        format!("ConnectTimeout={CONNECT_TIMEOUT_SECS}"),
        "ServerAliveInterval=15".into(),
        "ServerAliveCountMax=3".into(),
    ] {
        args.extend(["-o".into(), option]);
    }
    args.push("--".into());
    args.push(destination(&config));
    Ok(args)
}

/// Arguments for a control command on a running master: `operation` is `check` or `exit`.
/// `BatchMode` makes it fail instead of logging in again if the master has gone.
#[uniffi::export]
pub fn ssh_control_arguments(config: GatewayConfig, control_path: String, operation: String) -> Result<Vec<String>> {
    validate_ssh_config(&config)?;
    validate_control_path(&control_path)?;
    if !matches!(operation.as_str(), "check" | "exit") {
        return Err(invalid(format!("unsupported ssh control operation {operation:?}")));
    }
    Ok(vec![
        "-S".into(), control_path, "-o".into(), "BatchMode=yes".into(), "-O".into(), operation,
        "--".into(), destination(&config),
    ])
}

/// Arguments to add (or with `cancel`, remove) a forward on a running master, from
/// `127.0.0.1:<local_port>` to `target` on the SSH host: `127.0.0.1:<port>` or an absolute Unix
/// socket path such as the gateway's control socket.
#[uniffi::export]
pub fn ssh_forward_arguments(
    config: GatewayConfig,
    control_path: String,
    local_port: u16,
    target: String,
    cancel: bool,
) -> Result<Vec<String>> {
    validate_ssh_config(&config)?;
    validate_control_path(&control_path)?;
    if local_port == 0 {
        return Err(invalid("local forward port must be between 1 and 65535"));
    }
    let tcp = target
        .strip_prefix("127.0.0.1:")
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .is_some();
    let unix = target.starts_with('/') && !target.contains(':') && !has_control_chars(&target);
    if !tcp && !unix {
        return Err(invalid(format!("unsupported forward target {target:?}")));
    }
    Ok(vec![
        "-S".into(), control_path, "-o".into(), "BatchMode=yes".into(),
        "-O".into(), if cancel { "cancel" } else { "forward" }.into(),
        "-L".into(), format!("127.0.0.1:{local_port}:{target}"),
        "--".into(), destination(&config),
    ])
}

/// Arguments to run the discovery script on a running master: `… -- [user@]host sh -s`, with
/// `remote_discovery_script` on stdin. Feeding `sh` keeps the user's login shell (fish, zsh, …)
/// out of the parsing.
#[uniffi::export]
pub fn ssh_discovery_arguments(config: GatewayConfig, control_path: String) -> Result<Vec<String>> {
    validate_ssh_config(&config)?;
    validate_control_path(&control_path)?;
    Ok(vec![
        "-S".into(), control_path, "-o".into(), "BatchMode=yes".into(), "-T".into(),
        "--".into(), destination(&config), "sh".into(), "-s".into(),
    ])
}

const DISCOVER_HERMES_HOME: &str = r#"h="${HERMES_HOME:-$HOME/.hermes}"
if ! h=$(cd "$h" 2>/dev/null && pwd -P); then echo "error=no Hermes home at ${HERMES_HOME:-~/.hermes}"; exit 0; fi
echo "home=$h"
"#;

/// POSIX sh run on the SSH host. Prints `home=<canonical HERMES_HOME>` and, when a gateway runs
/// there, `socket=<its control socket>`: `$HERMES_HOME/gateway.sock`, or the path in
/// `gateway.sock.path` when the gateway had to bind elsewhere (as Hermes's own client resolves it).
#[uniffi::export]
pub fn remote_discovery_script() -> String {
    [DISCOVER_HERMES_HOME, r#"if [ -S "$h/gateway.sock" ]; then echo "socket=$h/gateway.sock"
elif [ -f "$h/gateway.sock.path" ]; then p=$(cat "$h/gateway.sock.path"); if [ -S "$p" ]; then echo "socket=$p"; fi
fi
"#].concat()
}

/// Fixed discovery script for the built-in connector. A present but unusable control path
/// fails closed instead of enabling the dashboard fallback.
pub fn built_in_discovery_script() -> String {
    [DISCOVER_HERMES_HOME, r#"unusable_control() { echo 'error=unusable-control'; exit 0; }
socket="$h/gateway.sock"
pointer="$h/gateway.sock.path"
if [ -S "$socket" ]; then
    printf 'socket=%s\n' "$socket"
elif [ -e "$socket" ] || [ -L "$socket" ]; then
    unusable_control
elif [ -e "$pointer" ] || [ -L "$pointer" ]; then
    [ -f "$pointer" ] || unusable_control
    p=$(LC_ALL=C head -c 4097 "$pointer" 2>/dev/null && printf '.') || unusable_control
    p=${p%.}
    [ "${#p}" -le 4096 ] || unusable_control
    p=$(printf '%s' "$p")
    case "$p" in /*) ;; *) unusable_control ;; esac
    [ -S "$p" ] || unusable_control
    printf 'socket=%s\n' "$p"
fi
"#].concat()
}

/// What the discovery script found on the SSH host.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteHermes {
    /// Canonical `HERMES_HOME` (the gateway's default profile id).
    pub home: String,
    /// The gateway's control socket; `None` when no gateway runs there.
    pub control_socket: Option<String>,
}

#[uniffi::export]
pub fn parse_remote_discovery(output: String) -> Result<RemoteHermes> {
    let (mut home, mut socket) = (None, None);
    for line in output.lines().map(str::trim) {
        if let Some(error) = line.strip_prefix("error=") {
            return Err(HermesError::Connection { message: format!("On the SSH host: {error}.") });
        } else if let Some(value) = line.strip_prefix("home=") {
            home = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("socket=") {
            socket = Some(value.to_owned()).filter(|s| s.starts_with('/'));
        }
    }
    let home = home.filter(|h| h.starts_with('/')).ok_or_else(|| HermesError::Connection {
        message: "Could not find the Hermes home on the SSH host.".into(),
    })?;
    Ok(RemoteHermes { home, control_socket: socket })
}

/// WebSocket URL to dial once the tunnel is up: `ws://127.0.0.1:<local_port>` plus the path and
/// query of the configured endpoint (default `/api/ws`).
#[uniffi::export]
pub fn ssh_tunnel_endpoint(config: GatewayConfig, local_port: u16) -> String {
    let (path, query) = match crate::client::websocket_url(&config.endpoint) {
        Ok(url) if url.path() != "/" && !url.path().is_empty() => {
            (url.path().to_owned(), url.query().map(|q| format!("?{q}")).unwrap_or_default())
        }
        Ok(url) => (DEFAULT_WS_PATH.to_owned(), url.query().map(|q| format!("?{q}")).unwrap_or_default()),
        Err(_) => (DEFAULT_WS_PATH.to_owned(), String::new()),
    };
    format!("ws://127.0.0.1:{local_port}{path}{query}")
}

/// Actionable message for an ssh failure, from its stderr. Host-key changes are checked first:
/// that banner also mentions keys and would otherwise read as an auth failure.
#[uniffi::export]
pub fn ssh_error_message(config: GatewayConfig, stderr: String) -> String {
    let host = non_empty(&config.ssh_host).unwrap_or("the SSH host");
    let destination = match non_empty(&config.ssh_user) {
        Some(user) => format!("{user}@{host}"),
        None => host.to_owned(),
    };
    let detail = stderr.trim();
    let lower = detail.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));

    if any(&["remote host identification has changed", "host key verification failed", "offending "]) {
        format!(
            "The host key for {destination} has changed since you last connected, so SSH refused to connect. \
             If the change is expected, run `ssh-keygen -R {host}` and try again.\n\n{detail}"
        )
    } else if any(&["permission denied", "too many authentication failures", "no supported authentication"]) {
        format!(
            "SSH authentication to {destination} failed. Check that the host accepts your key and, if \
             the key has a passphrase, that you typed it correctly.\n\n{detail}"
        )
    } else if any(&["forwarding failed", "forwarding request failed", "cannot listen to port", "address already in use"]) {
        format!("SSH connected to {destination} but could not set up the port forward.\n\n{detail}")
    } else if any(&[
        "could not resolve hostname",
        "connection refused",
        "connection timed out",
        "operation timed out",
        "no route to host",
        "network is unreachable",
    ]) {
        format!("Could not reach {destination} over SSH. Check the host, port and network.\n\n{detail}")
    } else if detail.is_empty() {
        format!("SSH to {destination} exited unexpectedly.")
    } else {
        format!("SSH to {destination} failed: {detail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh_gw(host: &str) -> GatewayConfig {
        GatewayConfig {
            id: "g".into(),
            name: "G".into(),
            endpoint: default_ssh_endpoint(None),
            auth_token: None,
            operator_name: "Ana".into(),
            is_active: true,
            mode: "ssh".into(),
            ssh_host: Some(host.into()),
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: "session_token".into(),
            runs_on_this_mac: false,
            has_auth_token: false,
            token_unreadable_reason: None,
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        }
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("hermes-ssh-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(dir.join(".ssh")).unwrap();
            Self(dir)
        }
        fn write(&self, rel: &str, text: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn host_aliases_skip_patterns_and_negations() {
        let text = "\
# comment
Host *
  ServerAliveInterval 30
Host prod staging  *.internal !bastion
  User deploy
host=gpu-box
HOST  \"quoted\" prod
Hostname ignored.example
Match host foo
";
        assert_eq!(parse_ssh_config_hosts(text), ["prod", "staging", "gpu-box", "quoted"]);
    }

    #[test]
    fn includes_are_followed_with_globs_and_cycles() {
        let home = TempDir::new();
        home.write(".ssh/config", "Include config.d/*\nInclude ~/extra.conf\nHost main\nInclude config\n");
        home.write(".ssh/config.d/b.conf", "Host bravo\n");
        home.write(".ssh/config.d/a.conf", "Host alpha main\nInclude ../config\n");
        home.write(".ssh/config.d/.hidden", "Host hidden\n");
        home.write("extra.conf", "Host extra\n");
        let hosts = collect_ssh_config_hosts(&home.0.join(".ssh/config"), &home.0);
        assert_eq!(hosts, ["main", "alpha", "bravo", "extra"]);
    }

    #[test]
    fn missing_config_lists_nothing() {
        let home = TempDir::new();
        assert!(collect_ssh_config_hosts(&home.0.join(".ssh/config"), &home.0).is_empty());
    }

    #[test]
    fn wildcard_matching() {
        let m = |p: &str, n: &str| wildcard_match(&p.chars().collect::<Vec<_>>(), &n.chars().collect::<Vec<_>>());
        assert!(m("*.conf", "a.conf"));
        assert!(m("h?st", "host"));
        assert!(m("*", ""));
        assert!(!m("*.conf", "a.conf.bak"));
        assert!(!m("h?st", "hst"));
    }

    #[test]
    fn rejects_unsafe_targets() {
        for host in ["", "-oProxyCommand=x", "a b", "user@host", "host:22", "host:secret", "a,b", "h\u{7}"] {
            assert!(validate_ssh_target(host, None, None).is_err(), "{host:?} should be rejected");
        }
        for host in ["prod", "10.0.0.1", "my_box.local", "fe80::1", "fe80::1%en0"] {
            validate_ssh_target(host, None, Some(22)).unwrap_or_else(|e| panic!("{host:?}: {e}"));
        }
        assert!(validate_ssh_target("h", Some("-l"), None).is_err());
        assert!(validate_ssh_target("h", Some("a b"), None).is_err());
        assert!(validate_ssh_target("h", None, Some(0)).is_err());

        let mut gw = ssh_gw("h");
        gw.ssh_key_path = Some("-oProxyCommand=x".into());
        assert!(validate_ssh_config(&gw).is_err());
        gw.ssh_key_path = None;
        gw.ssh_host = Some("  ".into());
        assert!(validate_ssh_config(&gw).is_err());
    }

    const CTL: &str = "/tmp/hn-test.sock";

    #[test]
    fn master_arguments_minimal() {
        let args = ssh_master_arguments(ssh_gw("prod"), CTL.into()).unwrap();
        assert_eq!(&args[..4], ["-M", "-S", CTL, "-N"]);
        assert!(!args.contains(&"-p".to_owned()), "no -p unless set, so ~/.ssh/config Port applies");
        for opt in ["ControlPersist=no", "ExitOnForwardFailure=yes", "StrictHostKeyChecking=accept-new"] {
            let i = args.iter().position(|a| a == opt).unwrap_or_else(|| panic!("missing {opt}"));
            assert_eq!(args[i - 1], "-o");
        }
        assert!(!args.iter().any(|a| a.starts_with("BatchMode")), "BatchMode would block the passphrase prompt");
        assert!(!args.contains(&"-L".to_owned()), "forwards are added later with -O forward");
        assert_eq!(&args[args.len() - 2..], ["--", "prod"]);
    }

    #[test]
    fn master_arguments_full() {
        let mut gw = ssh_gw("10.0.0.5");
        gw.ssh_user = Some(" deploy ".into());
        gw.ssh_port = Some(2222);
        gw.ssh_key_path = Some("/keys/id_ed25519".into());
        let args = ssh_master_arguments(gw, CTL.into()).unwrap();
        let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
        assert_eq!(after("-p"), "2222");
        assert_eq!(after("-i"), "/keys/id_ed25519");
        assert_eq!(args.last().unwrap(), "deploy@10.0.0.5");
        assert!(ssh_master_arguments(ssh_gw("prod"), "relative.sock".into()).is_err());
        assert!(ssh_master_arguments(ssh_gw("prod"), format!("/{}", "x".repeat(100))).is_err(), "too long for a socket");
    }

    #[test]
    fn commands_on_the_master_never_log_in_again() {
        let mut gw = ssh_gw("prod");
        gw.ssh_user = Some("ana".into());
        assert_eq!(
            ssh_control_arguments(gw.clone(), CTL.into(), "check".into()).unwrap(),
            ["-S", CTL, "-o", "BatchMode=yes", "-O", "check", "--", "ana@prod"]
        );
        assert!(ssh_control_arguments(gw.clone(), CTL.into(), "stop; rm".into()).is_err());
        assert_eq!(
            ssh_forward_arguments(gw.clone(), CTL.into(), 4000, "127.0.0.1:36725".into(), false).unwrap(),
            ["-S", CTL, "-o", "BatchMode=yes", "-O", "forward", "-L", "127.0.0.1:4000:127.0.0.1:36725", "--", "ana@prod"]
        );
        let unix = ssh_forward_arguments(gw.clone(), CTL.into(), 4001, "/home/ana/.hermes/gateway.sock".into(), true).unwrap();
        assert_eq!(&unix[4..8], ["-O", "cancel", "-L", "127.0.0.1:4001:/home/ana/.hermes/gateway.sock"]);
        for bad in ["10.0.0.1:22", "127.0.0.1:0", "relative.sock", "/a:b.sock"] {
            assert!(ssh_forward_arguments(gw.clone(), CTL.into(), 4000, bad.into(), false).is_err(), "{bad}");
        }
        assert!(ssh_forward_arguments(gw.clone(), CTL.into(), 0, "127.0.0.1:1".into(), false).is_err());
        assert_eq!(
            ssh_discovery_arguments(gw, CTL.into()).unwrap(),
            ["-S", CTL, "-o", "BatchMode=yes", "-T", "--", "ana@prod", "sh", "-s"]
        );
    }

    #[test]
    fn discovery_output_is_parsed() {
        let found = parse_remote_discovery("home=/home/ana/.hermes\nsocket=/home/ana/.hermes/gateway.sock\n".into()).unwrap();
        assert_eq!(found.home, "/home/ana/.hermes");
        assert_eq!(found.control_socket.as_deref(), Some("/home/ana/.hermes/gateway.sock"));
        let no_gateway = parse_remote_discovery("motd noise\nhome=/srv/hermes\n".into()).unwrap();
        assert_eq!(no_gateway.control_socket, None);
        let err = parse_remote_discovery("error=no Hermes home at ~/.hermes\n".into()).unwrap_err();
        assert!(err.to_string().contains("no Hermes home"), "{err}");
        assert!(parse_remote_discovery("".into()).is_err());
    }

    /// The script runs under `sh -s` on the host; check it with this machine's sh.
    #[test]
    fn discovery_script_finds_the_socket() {
        // Short, under /tmp: a Unix socket path holds only about 104 bytes.
        let home = TempDir(PathBuf::from(format!("/tmp/hn-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])));
        let hermes = home.0.join(".hermes");
        std::fs::create_dir_all(&hermes).unwrap();
        let run = || {
            let output = std::process::Command::new("sh")
                .arg("-c")
                .arg(remote_discovery_script())
                .env("HOME", &home.0)
                .env_remove("HERMES_HOME")
                .output()
                .unwrap();
            parse_remote_discovery(String::from_utf8(output.stdout).unwrap()).unwrap()
        };
        let canonical = hermes.canonicalize().unwrap().to_string_lossy().into_owned();
        assert_eq!(run(), RemoteHermes { home: canonical.clone(), control_socket: None });
        let socket = hermes.join("gateway.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(run().control_socket, Some(format!("{canonical}/gateway.sock")));
    }

    #[test]
    fn tunnel_endpoint_keeps_path_and_query() {
        let mut gw = ssh_gw("h");
        assert_eq!(ssh_tunnel_endpoint(gw.clone(), 5000), "ws://127.0.0.1:5000/api/ws");
        gw.endpoint = "https://ignored:1/custom/ws?x=1".into();
        assert_eq!(ssh_tunnel_endpoint(gw.clone(), 5000), "ws://127.0.0.1:5000/custom/ws?x=1");
        gw.endpoint = "".into();
        assert_eq!(ssh_tunnel_endpoint(gw, 5000), "ws://127.0.0.1:5000/api/ws");
    }

    #[test]
    fn classifies_ssh_errors() {
        let mut gw = ssh_gw("prod");
        gw.ssh_user = Some("ana".into());
        let msg = |stderr: &str| ssh_error_message(gw.clone(), stderr.into());
        assert!(msg("ana@prod: Permission denied (publickey).").starts_with("SSH authentication to ana@prod failed"));
        assert!(msg("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nOffending ECDSA key\nPermission denied")
            .contains("ssh-keygen -R prod"));
        assert!(msg("ssh: Could not resolve hostname prod: nodename nor servname").starts_with("Could not reach"));
        assert!(msg("Error: remote port forwarding failed").contains("port forward"));
        assert_eq!(msg("  "), "SSH to ana@prod exited unexpectedly.");
    }
}
