//! Error type shared by every exported API.

/// Errors surfaced across the FFI boundary.
#[derive(Debug, Clone, thiserror::Error, uniffi::Error)]
pub enum HermesError {
    #[error("gateway not found: {id}")]
    GatewayNotFound { id: String },
    #[error("gateway already exists: {id}")]
    DuplicateGateway { id: String },
    #[error("no active gateway configured")]
    NoActiveGateway,
    #[error("invalid configuration: {message}")]
    InvalidConfig { message: String },
    #[error("storage error: {message}")]
    Storage { message: String },
    #[error("connection error: {message}")]
    Connection { message: String },
    /// Typed P2P dial error carrying `P2pDialErrorKind` across UniFFI so apps classify P2P
    /// failures (e.g. `Suspended`, `PeerNotFound`, `HolepunchAborted`) without matching English text.
    #[error("{message}")]
    P2p { kind: crate::p2p::P2pDialErrorKind, message: String },
    #[error("not connected")]
    NotConnected,
    #[error("request timed out: {method}")]
    Timeout { method: String },
    #[error("rpc error {code}: {message}")]
    Rpc { code: i64, message: String },
    /// A canonical owner's typed refusal (`code 4001`, `data.reason`): `revision_conflict`,
    /// `stale_generation`, `session_busy`, `not_found`, `permission_denied`, `invalid_params`, …
    #[error("refused ({reason}): {message}")]
    Refused { reason: String, message: String },
    /// Refused here, before anything was sent: a stale prompt, unknown fences, an option the
    /// shared gateway does not serve.
    #[error("{message}")]
    Unavailable { message: String },
    #[error("protocol error: {message}")]
    Protocol { message: String },
    #[error("{message}")]
    StalePrompt { message: String },
}

pub(crate) fn stale_prompt() -> HermesError {
    HermesError::StalePrompt { message: "This request changed. Review it again.".into() }
}

impl From<serde_json::Error> for HermesError {
    fn from(e: serde_json::Error) -> Self {
        HermesError::Protocol { message: e.to_string() }
    }
}

impl From<std::io::Error> for HermesError {
    fn from(e: std::io::Error) -> Self {
        HermesError::Storage { message: e.to_string() }
    }
}

impl From<crate::secrets::SecretStoreError> for HermesError {
    fn from(e: crate::secrets::SecretStoreError) -> Self {
        HermesError::Storage { message: e.to_string() }
    }
}

pub type Result<T> = std::result::Result<T, HermesError>;

pub(crate) fn gateway_paused_error() -> HermesError {
    HermesError::Unavailable {
        message: "Gateway is paused.".into(),
    }
}
