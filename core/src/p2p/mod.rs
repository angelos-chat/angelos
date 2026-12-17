//! Native HyperDHT P2P support: invite codec (Appendix A), Ed25519/HKDF crypto,
//! versioned Bare Kit IPC framing & flow control, generation-fenced stream multiplexer,
//! HTTP/1.1 keep-alive pooling, and invite redemption.

pub mod crypto;
pub(crate) mod endpoint;
pub mod framing;
pub mod invite;
pub mod pairing_input;
pub(crate) mod preview;
pub mod redeem;
pub mod transport;

pub use crypto::short_key_fingerprint;
pub use invite::{
    encode_invite_code, parse_invite_internal, parse_p2p_invite, parse_p2p_invite_at,
    validate_bootstrap_list, validate_bootstrap_spec, validate_name_hint, P2pInviteError,
    P2pInviteErrorKind, P2pInvitePreview,
};
pub use pairing_input::{
    parse_p2p_pair_link, parse_p2p_pair_link_at, parse_p2p_pairing_input,
    parse_p2p_pairing_input_at, P2pInviteSecret, P2pPairingInput, P2pPairingInputError,
};
pub use redeem::{P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage};
pub use transport::{
    CloseGatewayReason, P2pDialError, P2pDialErrorKind, P2pHub, P2pInboundSink, P2pStream,
    P2pStreamKind, P2pTransport, P2pTransportError,
};

/// Canonical secret-store slot name for a P2P gateway's 32-byte Ed25519 device seed (N7).
pub fn p2p_device_key_secret_name(key_id: &str) -> String {
    format!("p2p-key/{key_id}")
}

/// Format a 64-hex P2P public key as a short fingerprint (`abcd1234…ef56`) for UI display.
#[uniffi::export]
pub fn p2p_key_fingerprint(hex_key: String) -> String {
    short_key_fingerprint(&hex_key)
}
