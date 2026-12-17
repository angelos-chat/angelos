//! Platform-backed secret storage (`Keychain` on macOS, Android Keystore AES-GCM on Android).
//!
//! Exported as a UniFFI foreign trait so the core never writes gateway tokens or SSH secrets to
//! `gateways.json` when a store is configured.

/// Errors returned by a platform `SecretStore` implementation.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum SecretStoreError {
    #[error("secret could not be read: {message}")]
    Unreadable { message: String },
    #[error("secret store failed: {message}")]
    Failed { message: String },
}

/// Implemented by each app: the Keychain on macOS, a Keystore-held AES-GCM key on Android.
#[uniffi::export(with_foreign)]
pub trait SecretStore: Send + Sync {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError>;
    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError>;
    fn delete(&self, name: String) -> Result<(), SecretStoreError>;
}

/// Message surfaced to the UI when a saved token cannot be decrypted or read.
pub const UNREADABLE_TOKEN_REASON: &str = "The saved token can't be read on this device. Enter it again.";

/// Canonical secret-store slot name for a gateway's credential (session token or ticket).
pub fn gateway_token_secret_name(gateway_id: &str) -> String {
    format!("gateway-token/{gateway_id}")
}

/// Canonical secret-store slot name for a password-authenticated gateway's session bundle.
pub fn gateway_session_secret_name(gateway_id: &str) -> String {
    format!("gateway-session/{gateway_id}")
}
