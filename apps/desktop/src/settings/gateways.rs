use hermes_core::{
    GatewayConfig, MultiGatewayManager,
    models::{CREDENTIAL_SESSION_TOKEN, MODE_P2P, MODE_REMOTE, MODE_SSH},
    ssh::default_ssh_endpoint,
};
use zeroize::Zeroizing;

/// How a gateway is reached: the Add gateway form's three tabs, P2P first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    P2p,
    Direct,
    Ssh,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::P2p, Self::Direct, Self::Ssh];

    pub fn of(config: &GatewayConfig) -> Self {
        match config.mode.as_str() {
            MODE_P2P => Self::P2p,
            MODE_SSH => Self::Ssh,
            _ => Self::Direct,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::P2p => "P2P",
            Self::Direct => "Direct",
            Self::Ssh => "SSH",
        }
    }
}

pub struct Draft {
    pub id: Option<String>,
    pub mode: Mode,
    pub name: String,
    pub operator: String,
    pub endpoint: String,
    pub host: String,
    pub user: String,
    pub port: String,
    pub key: String,
    pub remote_port: String,
    pub credential_kind: String,
    pub credential: Credential,
    pub local: bool,
}

#[derive(Clone, Default)]
pub enum Credential {
    #[default]
    Keep,
    Replace(Zeroizing<String>),
    Clear,
}

pub fn summaries(manager: &MultiGatewayManager) -> Vec<GatewayConfig> {
    manager
        .list_gateways()
        .into_iter()
        .map(|mut gateway| {
            if let Some(secret) = gateway.auth_token.take() {
                drop(Zeroizing::new(secret));
            }
            gateway
        })
        .collect()
}

pub fn build_config(manager: &MultiGatewayManager, draft: Draft) -> Result<(GatewayConfig, bool), String> {
    if let Some(error) = crate::pairing::validate_gateway_identity(&draft.name, &draft.operator) {
        return Err(error.into());
    }
    if draft.mode == Mode::P2p {
        // A P2P gateway comes from pairing, and its keys and server stay as paired: only its name
        // and operator change here.
        let id = draft.id.ok_or("Pair a P2P gateway with its invite code.")?;
        let mut settings = manager.get_gateway(id).ok_or("This gateway was removed.")?;
        settings.name = draft.name.trim().to_owned();
        settings.operator_name = draft.operator.trim().to_owned();
        return Ok((settings, true));
    }
    let ssh = draft.mode == Mode::Ssh;
    let ports = if ssh { (port(&draft.port, "SSH port")?, port(&draft.remote_port, "Gateway port")?) } else { (None, None) };
    let exists = draft.id.is_some();
    let mut settings = match draft.id {
        Some(id) => manager.get_gateway(id).ok_or("This gateway was removed.")?,
        None => GatewayConfig {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            endpoint: String::new(),
            auth_token: None,
            operator_name: String::new(),
            is_active: false,
            mode: MODE_REMOTE.into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: CREDENTIAL_SESSION_TOKEN.into(),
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
        },
    };
    settings.name = draft.name.trim().to_owned();
    settings.operator_name = draft.operator.trim().to_owned();
    settings.mode = if ssh { MODE_SSH } else { MODE_REMOTE }.into();
    settings.endpoint = draft.endpoint.trim().to_owned();
    if ssh && settings.endpoint.is_empty() { settings.endpoint = default_ssh_endpoint(ports.1); }
    settings.ssh_host = ssh.then(|| nonempty(draft.host)).flatten();
    settings.ssh_user = ssh.then(|| nonempty(draft.user)).flatten();
    settings.ssh_port = if ssh { ports.0 } else { None };
    settings.ssh_key_path = ssh.then(|| nonempty(draft.key)).flatten();
    settings.ssh_remote_port = if ssh { ports.1 } else { None };
    settings.credential_kind = draft.credential_kind;
    settings.runs_on_this_mac = !ssh && draft.local;
    if settings.credential_is_password() {
        settings.auth_token = None;
    } else {
        match draft.credential {
            Credential::Keep => {}
            Credential::Replace(mut token) => settings.auth_token = Some(std::mem::take(&mut *token)),
            Credential::Clear => settings.auth_token = None,
        }
    }
    Ok((settings, exists))
}

pub fn save(manager: &MultiGatewayManager, draft: Draft) -> Result<String, String> {
    let (settings, exists) = build_config(manager, draft)?;
    let id = settings.id.clone();
    if exists { manager.update_gateway(settings) } else { manager.add_gateway(settings) }
        .map_err(|error| error.to_string())?;
    Ok(id)
}

fn nonempty(value: String) -> Option<String> {
    let value = value.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn port(input: &str, label: &str) -> Result<Option<u16>, String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    input
        .parse::<u16>()
        .ok()
        .filter(|&value| value > 0)
        .map(Some)
        .ok_or_else(|| format!("{label} must be between 1 and 65535."))
}
