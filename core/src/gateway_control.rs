//! The gateway's private control socket (`$HERMES_HOME/gateway.sock`), reached through an SSH
//! forward from a local TCP port.
//!
//! One JSON request line gets one JSON answer line. `identify` names the gateway's API listener
//! and runtime instance; `session-ticket` mints a one-use, 30-second ticket for `/api/ws`
//! (`interactive`) or for one REST request (`native-http`). The
//! socket answers `session-ticket` only to the same OS user, which an SSH forward is: sshd
//! connects to it as the logged-in user. This is how Hermes's own CLI attaches to a running
//! gateway (`hermes_cli/gateway_client.py`, `connect_gateway`).

use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use url::Url;

use crate::error::{HermesError, Result};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ANSWER_BYTES: u64 = 512 * 1024;
/// The capability a gateway must list to mint session tickets.
const SESSION_AUTHORITY: &str = "session-authority-v1";

/// Who answered on the control socket, and where its `/api/ws` listens.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GatewayIdentity {
    /// Port of the gateway's HTTP/WebSocket listener on the SSH host's loopback.
    pub api_port: u16,
    pub instance_id: String,
    /// The served profile to mint tickets for: the gateway's own (launch) home.
    pub profile_id: String,
    /// Every profile this gateway serves (a multiplexer serves several).
    pub served_profiles: Vec<ServedProfile>,
    /// The served profile living at the Hermes root: what a request names `default`. `None` when
    /// the gateway was launched in a named profile and does not serve the root.
    pub root_profile_id: Option<String>,
}

/// One `served_profiles` row of `identify`: a profile's home and the id tickets name it by.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServedProfile {
    pub home: String,
    pub profile_id: String,
}

impl GatewayIdentity {
    /// The ticket `profile_id` for the profile named `profile`. `None` is the gateway's own
    /// (launch) home, which an unnamed request reads. `default` is the Hermes root, whatever the
    /// gateway was launched in (`profiles.get_profile_dir`); a named profile lives at
    /// `<root>/profiles/<name>` (`hermes_constants`), and a multiplexer may also id it by name.
    ///
    /// A profile the gateway does not serve is `Unavailable`, not a connection failure: its ticket
    /// store mints only for served profiles (`gateway/runtime_bootstrap.py`, `mint`), so nothing
    /// can read that profile through this gateway, while every served profile still works. The
    /// sidebar then reports it on that profile alone.
    pub fn profile_id_for(&self, profile: Option<&str>) -> Result<String> {
        let Some(name) = profile.map(str::trim).filter(|p| !p.is_empty()) else {
            return Ok(self.profile_id.clone());
        };
        let not_served = |name: &str| HermesError::Unavailable {
            message: format!("The gateway on the SSH host does not serve the profile {name:?}."),
        };
        if name == "default" {
            return self.root_profile_id.clone().ok_or_else(|| not_served(name));
        }
        let suffix = format!("/profiles/{name}");
        self.served_profiles
            .iter()
            .find(|p| p.profile_id == name || p.home.trim_end_matches('/').ends_with(&suffix))
            .map(|p| p.profile_id.clone())
            .ok_or_else(|| not_served(name))
    }
}

fn failure(message: impl Into<String>) -> HermesError {
    HermesError::Connection { message: message.into() }
}

/// A private control socket reached through the platform's SSH transport.
#[derive(Clone)]
pub(crate) enum ControlSocket {
    Tcp(u16),
    Ssh { session: std::sync::Arc<crate::ssh_client::Session>, path: String },
}

async fn query(socket: &ControlSocket, request: Value) -> Result<Value> {
    let exchange = async {
        use crate::tls::BoxedStream;
        let mut stream: BoxedStream = match socket {
            ControlSocket::Tcp(port) => Box::new(tokio::net::TcpStream::connect(("127.0.0.1", *port)).await
                .map_err(|_| failure("Could not reach the gateway's control socket."))?),
            ControlSocket::Ssh { session, path } => Box::new(session.open_control(path).await?),
        };
        stream.write_all(format!("{request}\n").as_bytes()).await
            .map_err(|_| failure("Could not write to the gateway's control socket."))?;
        let mut line = String::new();
        BufReader::new(stream.take(MAX_ANSWER_BYTES)).read_line(&mut line).await
            .map_err(|_| failure("Could not read the gateway's control socket."))?;
        if !line.ends_with('\n') {
            return Err(failure("The gateway's control socket sent an incomplete or oversized answer."));
        }
        Ok::<_, HermesError>(line)
    };
    let line = tokio::time::timeout(CONTROL_TIMEOUT, exchange)
        .await
        .map_err(|_| failure("The gateway's control socket did not answer."))??;
    let answer: Value = serde_json::from_str(line.trim())
        .map_err(|_| failure("The gateway's control socket sent an answer this app can't read."))?;
    if answer.get("ok") != Some(&Value::Bool(true)) {
        let error = answer.get("error").and_then(Value::as_str).unwrap_or("no reason given");
        return Err(failure(format!("The gateway refused the request: {error}")));
    }
    answer
        .get("result")
        .filter(|r| r.is_object())
        .cloned()
        .ok_or_else(|| failure("The gateway's control socket sent an answer this app can't read."))
}

/// Check an `identify` result the way Hermes's own client does (`gateway_runtime._endpoint`).
pub fn parse_identity(result: &Value) -> Result<GatewayIdentity> {
    if result.get("runtime_protocol").and_then(Value::as_i64) != Some(1) {
        return Err(failure("The gateway on the SSH host speaks a runtime protocol this app doesn't know."));
    }
    match result.get("state").and_then(Value::as_str) {
        Some("ready") => {}
        Some(state) => return Err(failure(format!("The gateway on the SSH host is {state}. Try again shortly."))),
        None => return Err(failure("The gateway on the SSH host did not report its state.")),
    }
    let capable = result
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|caps| caps.iter().any(|c| c.as_str() == Some(SESSION_AUTHORITY)));
    if !capable {
        return Err(failure("The gateway on the SSH host is too old to issue session tickets. Update Hermes there."));
    }
    let instance_id = result
        .get("instance_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| failure("The gateway on the SSH host did not report its instance."))?;

    let origin = result.get("api_origin").and_then(Value::as_str).unwrap_or_default();
    let api_port = Url::parse(origin)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .filter(|u| u.host_str().and_then(|h| h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok()).is_some_and(|ip| ip.is_loopback()))
        .and_then(|u| u.port())
        .ok_or_else(|| failure(format!("The gateway on the SSH host reported an unusable API address {origin:?}.")))?;

    // The gateway serves its own home as the default profile; a multiplexer lists more.
    let home = result.get("hermes_home").and_then(Value::as_str);
    let profiles: Vec<(&str, &str)> = result
        .get("served_profiles")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|p| Some((p.get("home")?.as_str()?, p.get("profile_id")?.as_str()?)))
                .filter(|(_, id)| !id.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let profile_id = match profiles.iter().find(|(h, _)| Some(*h) == home) {
        Some((_, id)) => *id,
        None if profiles.len() == 1 => profiles[0].1,
        None => return Err(failure("The gateway on the SSH host did not say which profile it serves.")),
    };

    // `default` is the root home. A gateway launched in `<root>/profiles/<name>` names it only if
    // it serves the root too; one launched elsewhere is the root itself.
    let root_profile_id = match home.map(|h| h.trim_end_matches('/')).and_then(named_profile_root) {
        Some(root) => profiles.iter().find(|(h, _)| h.trim_end_matches('/') == root).map(|(_, id)| (*id).to_owned()),
        None => Some(profile_id.to_owned()),
    };

    let served_profiles = profiles
        .iter()
        .map(|(home, id)| ServedProfile { home: (*home).to_owned(), profile_id: (*id).to_owned() })
        .collect();
    Ok(GatewayIdentity {
        api_port,
        instance_id: instance_id.to_owned(),
        profile_id: profile_id.to_owned(),
        served_profiles,
        root_profile_id,
    })
}

/// `<root>` for a named profile's home `<root>/profiles/<name>`; `None` for any other home.
fn named_profile_root(home: &str) -> Option<&str> {
    let (parent, name) = home.rsplit_once('/')?;
    let root = parent.strip_suffix("/profiles")?;
    (!name.is_empty() && !root.is_empty()).then_some(root)
}

/// Ask the control socket forwarded to `127.0.0.1:<control_port>` who it is.
#[uniffi::export(async_runtime = "tokio")]
pub async fn gateway_identify(control_port: u16) -> Result<GatewayIdentity> {
    ControlSocket::Tcp(control_port).identify().await.map(|(identity, _)| identity)
}

impl ControlSocket {
    pub async fn identify(&self) -> Result<(GatewayIdentity, Url)> {
        let owner = query(self, json!({"protocol": 1, "verb": "identify", "id": 1})).await?;
        let identity = parse_identity(&owner)?;
        let origin = Url::parse(owner["api_origin"].as_str().unwrap_or_default())
            .map_err(|_| failure("The gateway reported an unusable API origin."))?;
        Ok((identity, origin))
    }
}

/// Mint a one-use ticket for `identity` (valid 30 seconds: use it right away). `purpose` is
/// `interactive` for an `/api/ws` dial and `native-http` for one REST request
/// (`X-Hermes-Gateway-Ticket`); creating a profile and renaming or deleting one take
/// `native-profile-create` and `native-profile-registry` (`gateway/runtime_bootstrap.py`,
/// `_PURPOSE_CAPABILITIES`; `crate::http::native_grant` picks).
///
/// `profile` names the profile the ticket is for (`None`: the gateway's own home). A
/// `native-http` grant only reads its own profile (`dashboard_auth/native_http.py`,
/// `_own_profile`), so a REST call for another profile needs that profile's ticket; the control
/// socket mints for any `profile_id` it is given (`gateway/control_socket.py`, `_session_ticket`).
pub async fn session_ticket(control_port: u16, identity: &GatewayIdentity, profile: Option<&str>, purpose: &str) -> Result<String> {
    ControlSocket::Tcp(control_port).ticket(identity, profile, purpose).await
}

impl ControlSocket {
    pub async fn ticket(&self, identity: &GatewayIdentity, profile: Option<&str>, purpose: &str) -> Result<String> {
        let profile_id = identity.profile_id_for(profile)?;
        let request = json!({
            "protocol": 1, "verb": "session-ticket", "id": 1,
            "params": {"profile_id": profile_id, "instance_id": identity.instance_id, "purpose": purpose},
        });
        let grant = query(self, request).await?;
        let same_runtime = grant.get("instance_id").and_then(Value::as_str) == Some(identity.instance_id.as_str())
            && grant.get("profile_id").and_then(Value::as_str) == Some(profile_id.as_str())
            && grant.get("runtime_protocol").and_then(Value::as_i64) == Some(1);
        if !same_runtime {
            return Err(failure("The gateway on the SSH host restarted while connecting. Try again."));
        }
        grant
            .get("ticket")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| failure("The gateway on the SSH host did not issue a ticket."))
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn identify_result() -> Value {
        json!({
            "runtime_protocol": 1, "state": "ready", "kind": "hermes-gateway",
            "hermes_home": "/home/ana/.hermes", "api_origin": "http://127.0.0.1:36725",
            "instance_id": "i-1", "authority_epoch": 5,
            "capabilities": ["session-authority-v1", "event-replay-v1"],
            "served_profiles": [{"home": "/home/ana/.hermes/profiles/work", "profile_id": "work"},
                                {"home": "/home/ana/.hermes", "profile_id": "/home/ana/.hermes"}],
        })
    }

    #[test]
    fn identity_names_the_api_port_and_default_profile() {
        let identity = parse_identity(&identify_result()).unwrap();
        assert_eq!(
            (identity.api_port, identity.instance_id.as_str(), identity.profile_id.as_str()),
            (36725, "i-1", "/home/ana/.hermes")
        );
        assert_eq!(identity.profile_id_for(None).unwrap(), "/home/ana/.hermes");
        assert_eq!(identity.profile_id_for(Some("default")).unwrap(), "/home/ana/.hermes");
        assert_eq!(identity.profile_id_for(Some("work")).unwrap(), "work");
        // Not served: unavailable on its own, never a connection failure that ends the whole sidebar.
        let err = identity.profile_id_for(Some("other")).unwrap_err();
        assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("\"other\"")), "{err:?}");
    }

    /// P2-C: launched in a named profile, `default` is still the root home's profile.
    #[test]
    fn default_names_the_root_home_even_when_launched_in_a_named_profile() {
        let mut r = identify_result();
        r["hermes_home"] = json!("/home/ana/.hermes/profiles/work");
        let identity = parse_identity(&r).unwrap();
        assert_eq!(identity.profile_id, "work", "tickets for the socket are the launch profile's");
        assert_eq!(identity.profile_id_for(None).unwrap(), "work");
        assert_eq!(identity.profile_id_for(Some("default")).unwrap(), "/home/ana/.hermes");
        assert_eq!(identity.profile_id_for(Some("work")).unwrap(), "work");

        let mut lone = r.clone();
        lone["served_profiles"] = json!([{"home": "/home/ana/.hermes/profiles/work", "profile_id": "work"}]);
        let identity = parse_identity(&lone).unwrap();
        let err = identity.profile_id_for(Some("default")).unwrap_err();
        assert!(matches!(&err, HermesError::Unavailable { .. }), "{err:?}");
        assert!(err.to_string().contains("does not serve the profile \"default\""), "{err}");
    }

    #[test]
    fn identity_rejects_what_hermes_own_client_rejects() {
        let with = |key: &str, value: Value| {
            let mut r = identify_result();
            r[key] = value;
            parse_identity(&r).unwrap_err().to_string()
        };
        assert!(with("state", json!("draining")).contains("is draining"));
        assert!(with("runtime_protocol", json!(2)).contains("runtime protocol"));
        assert!(with("capabilities", json!([])).contains("too old"));
        assert!(with("api_origin", json!("http://10.0.0.5:36725")).contains("unusable API address"));
        assert!(with("api_origin", json!("http://127.0.0.1")).contains("unusable API address"));
        assert!(with("instance_id", json!("")).contains("instance"));
        let mut lone = identify_result();
        lone["hermes_home"] = json!("/elsewhere");
        lone["served_profiles"] = json!([{"home": "/x", "profile_id": "x"}]);
        assert_eq!(parse_identity(&lone).unwrap().profile_id, "x");
    }
}
