//! Pure password sign-in helpers shared between Settings, Gateway worker, Window, and `portable/`.

use hermes_core::{
    ConnectionStatus, GatewayConfig, HermesError,
    models::{CREDENTIAL_PASSWORD, CREDENTIAL_SESSION_TOKEN},
};

pub const PASSWORD_HELP: &str = "The username and password set with `hermes webapp password`. Your password isn't stored on this device.";
pub const SESSION_TOKEN_HELP: &str = "The gateway's `HERMES_DASHBOARD_SESSION_TOKEN`, not your webapp password. Leave empty if the gateway needs none.";
pub const TICKET_HELP: &str = "A one-use ticket from the gateway host. Rarely needed.";
pub const P2P_INVITE_HELP: &str = "An invite code from the gateway host, not a password or token.";
pub const INSECURE_PASSWORD_WARNING: &str = "Unencrypted connection — your password will be sent without encryption.";

/// Signed-out predicate (D8): an unreadable Keychain/Keystore is NOT signed out.
pub fn is_password_signed_out(config: &GatewayConfig) -> bool {
    config.credential_is_password() && !config.has_auth_token && config.token_unreadable_reason.is_none()
}

/// Whether automatic startup/resume/foreground redial is allowed for `config`.
pub fn should_auto_redial(config: &GatewayConfig) -> bool {
    !config.paused && !is_password_signed_out(config)
}

/// Whether the connection banner action should be **Sign in** instead of **Retry** (D8).
pub fn banner_action_is_sign_in(config: &GatewayConfig, status: Option<&ConnectionStatus>) -> bool {
    is_password_signed_out(config)
        && matches!(status, Some(ConnectionStatus::Failed { .. } | ConnectionStatus::Disconnected) | None)
}

/// Effective credential kind for Direct vs SSH: SSH coerces Password to Session token
/// without mutating the Direct selection.
pub fn effective_credential_kind(kind: &str, ssh: bool) -> &str {
    if ssh && kind == CREDENTIAL_PASSWORD { CREDENTIAL_SESSION_TOKEN } else { kind }
}

/// Validates `secure::read` input: passwords preserve whitespace; other credentials reject blank text.
pub fn accept_secret_input(value: &str, preserve_whitespace: bool) -> bool {
    if preserve_whitespace { !value.is_empty() } else { !value.trim().is_empty() }
}

/// Enables **Sign in & Add** / **Sign in & Save** when identity, username, and password are filled.
pub fn can_submit_password_sign_in(server: &str, operator: &str, user: &str, password: Option<&str>) -> bool {
    !server.trim().is_empty() && !operator.trim().is_empty() && !user.trim().is_empty() && password.is_some_and(|p| !p.is_empty())
}

/// Formats core errors from password sign-in / sign-out into user-facing copy (D9).
pub fn sign_in_error_text(error: &HermesError) -> String {
    match error {
        HermesError::Refused { message, .. } if message.trim().is_empty() => "Sign-in was refused.".into(),
        HermesError::Timeout { method } if method == "auth request" => "Sign-in timed out. Check the gateway address and try again.".into(),
        _ => crate::pairing::error_text(error),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

    use hermes_core::{
        HermesClient, MultiGatewayManager, SecretStore, SecretStoreError,
        models::{CREDENTIAL_TICKET, MODE_P2P, MODE_REMOTE},
    };

    use super::*;

    fn sample_gateway(kind: &str, has_auth_token: bool, unreadable: Option<&str>) -> GatewayConfig {
        GatewayConfig {
            id: "gw-pw".into(),
            name: "Lab".into(),
            endpoint: "https://lab.example/api/ws".into(),
            auth_token: None,
            operator_name: "Ana".into(),
            is_active: true,
            mode: MODE_REMOTE.into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: kind.into(),
            runs_on_this_mac: false,
            has_auth_token,
            token_unreadable_reason: unreadable.map(str::to_owned),
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: Some("alice".into()),
        }
    }

    #[test]
    fn direct_defaults_to_password_and_ssh_forbids_password() {
        // Direct -> SSH -> Direct keeps the stored Password kind intact while SSH drafts get Session token.
        let stored = CREDENTIAL_PASSWORD;
        assert_eq!(effective_credential_kind(stored, false), CREDENTIAL_PASSWORD);
        assert_eq!(effective_credential_kind(stored, true), CREDENTIAL_SESSION_TOKEN);
        assert_eq!(effective_credential_kind(stored, false), CREDENTIAL_PASSWORD);
        // Existing or explicitly picked kinds stay intact across Direct and SSH.
        assert_eq!(effective_credential_kind(CREDENTIAL_SESSION_TOKEN, false), CREDENTIAL_SESSION_TOKEN);
        assert_eq!(effective_credential_kind(CREDENTIAL_SESSION_TOKEN, true), CREDENTIAL_SESSION_TOKEN);
        assert_eq!(effective_credential_kind(CREDENTIAL_TICKET, false), CREDENTIAL_TICKET);
        assert_eq!(effective_credential_kind(CREDENTIAL_TICKET, true), CREDENTIAL_TICKET);
    }

    #[test]
    fn signed_out_predicate_redial_exclusion_and_banner_action() {
        let failed = ConnectionStatus::Failed { message: "Your sign-in to Lab expired. Sign in again.".into() };
        let signed_out = sample_gateway(CREDENTIAL_PASSWORD, false, None);
        assert!(is_password_signed_out(&signed_out));
        assert!(!should_auto_redial(&signed_out));
        assert!(banner_action_is_sign_in(&signed_out, Some(&failed)));
        assert!(banner_action_is_sign_in(&signed_out, Some(&ConnectionStatus::Disconnected)));
        assert!(banner_action_is_sign_in(&signed_out, None));
        assert!(!banner_action_is_sign_in(&signed_out, Some(&ConnectionStatus::Connected)));

        // Unreadable Keychain is NOT signed out: no Sign in prompt and not excluded as signed out.
        let unreadable = sample_gateway(CREDENTIAL_PASSWORD, false, Some("Keychain locked"));
        assert!(!is_password_signed_out(&unreadable));
        assert!(should_auto_redial(&unreadable));
        assert!(!banner_action_is_sign_in(&unreadable, Some(&failed)));

        // Signed-in password gateway and non-password gateways are not signed out.
        let signed_in = sample_gateway(CREDENTIAL_PASSWORD, true, None);
        assert!(!is_password_signed_out(&signed_in));
        assert!(should_auto_redial(&signed_in));
        assert!(!banner_action_is_sign_in(&signed_in, Some(&failed)));

        let mut paused = signed_in.clone();
        paused.paused = true;
        assert!(!should_auto_redial(&paused));

        for kind in [CREDENTIAL_SESSION_TOKEN, CREDENTIAL_TICKET] {
            let legacy = sample_gateway(kind, false, None);
            assert!(!is_password_signed_out(&legacy));
            assert!(should_auto_redial(&legacy));
            assert!(!banner_action_is_sign_in(&legacy, Some(&failed)));
        }
        let mut p2p = sample_gateway(CREDENTIAL_SESSION_TOKEN, false, None);
        p2p.mode = MODE_P2P.into();
        assert!(!is_password_signed_out(&p2p));
    }

    #[test]
    fn password_input_preserves_whitespace_and_requires_both_fields() {
        assert!(accept_secret_input("   ", true));
        assert!(!accept_secret_input("", true));
        assert!(!accept_secret_input("   ", false));
        assert!(accept_secret_input("tok", false));

        assert!(can_submit_password_sign_in("Lab", "Ana", "alice", Some("   ")));
        assert!(can_submit_password_sign_in("Lab", "Ana", "alice", Some(" p w ")));
        assert!(!can_submit_password_sign_in("Lab", "Ana", "   ", Some("pw")));
        assert!(!can_submit_password_sign_in("Lab", "Ana", "alice", None));
        assert!(!can_submit_password_sign_in("Lab", "Ana", "alice", Some("")));
        assert!(!can_submit_password_sign_in(" ", "Ana", "alice", Some("pw")));
        assert!(!can_submit_password_sign_in("Lab", "", "alice", Some("pw")));
    }

    #[test]
    fn error_mapping_preserves_core_refused_copy_and_formats_timeout_and_storage() {
        let cases = [
            ("wrong_password", "Wrong username or password."),
            ("rate_limited", "Too many sign-in attempts. Wait a few minutes and try again."),
            ("no_password_login", "This gateway doesn't offer password sign-in. Use Session token, or set one up with `hermes webapp password`."),
            ("no_sign_in", "This gateway has no sign-in. Choose Session token and leave it empty."),
            ("auth_unavailable", "The gateway couldn't check your password right now. Try again later."),
            ("sign_in_interrupted", "Sign-in was interrupted. Try again."),
            ("wrong_host", "This gateway signs in at gw.example. Use that address."),
            ("browser_sign_in_only", "This gateway signs in through a browser, which this app doesn't support yet."),
            ("needs_secure_storage", "Password sign-in needs secure storage on this device."),
            ("sign_in_required", "Your sign-in to Lab expired. Sign in again."),
        ];
        for (reason, message) in cases {
            let err = HermesError::Refused { reason: reason.into(), message: message.into() };
            assert_eq!(sign_in_error_text(&err), message, "{reason}");
        }
        assert_eq!(
            sign_in_error_text(&HermesError::Refused { reason: "other".into(), message: " ".into() }),
            "Sign-in was refused."
        );
        assert_eq!(
            sign_in_error_text(&HermesError::Timeout { method: "auth request".into() }),
            "Sign-in timed out. Check the gateway address and try again."
        );
        assert_eq!(
            sign_in_error_text(&HermesError::Storage { message: "secret store failed: Keychain locked.".into() }),
            "Keychain locked."
        );
    }

    struct MemStore {
        unreadable: AtomicBool,
        items: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl SecretStore for MemStore {
        fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
            if self.unreadable.load(Ordering::SeqCst) {
                return Err(SecretStoreError::Unreadable { message: "Keychain locked".into() });
            }
            Ok(self.items.lock().unwrap().get(&name).cloned())
        }
        fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
            self.items.lock().unwrap().insert(name, value);
            Ok(())
        }
        fn delete(&self, name: String) -> Result<(), SecretStoreError> {
            self.items.lock().unwrap().remove(&name);
            Ok(())
        }
    }

    #[tokio::test]
    async fn sign_out_deletes_session_keeps_config_and_unreadable_store_is_not_signed_out() {
        let dir = std::env::temp_dir().join(format!(
            "hermes-desktop-gw-auth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(MemStore { unreadable: AtomicBool::new(false), items: Mutex::new(HashMap::new()) });
        let session = br#"{"v":1,"access_token":"at-1","refresh_token":"rt-1","expires_at":4000000000,"refresh_after":3999999000,"provider":"basic","username":"alice","origin":"https://lab.example","path_prefix":""}"#;
        store.write("gateway-session/gw-pw".into(), session.to_vec()).unwrap();

        let manager = MultiGatewayManager::with_p2p_key_store(dir.to_string_lossy().into_owned(), store.clone()).unwrap();
        manager.add_gateway(sample_gateway(CREDENTIAL_PASSWORD, false, None)).unwrap();
        let client = HermesClient::new(manager.clone());

        // Signed-in state.
        let loaded = manager.get_gateway("gw-pw".into()).unwrap();
        assert!(loaded.has_auth_token);
        assert_eq!(loaded.auth_username.as_deref(), Some("alice"));
        assert!(!is_password_signed_out(&loaded));
        assert!(should_auto_redial(&loaded));

        // Unreadable Keychain must NOT look signed out and must NOT delete the secret.
        store.unreadable.store(true, Ordering::SeqCst);
        let locked = manager.get_gateway("gw-pw".into()).unwrap();
        assert!(!locked.has_auth_token);
        assert!(locked.token_unreadable_reason.is_some());
        assert!(!is_password_signed_out(&locked));
        let failed = ConnectionStatus::Failed { message: "err".into() };
        assert!(!banner_action_is_sign_in(&locked, Some(&failed)));

        // Unlock and sign out: session deleted, config + username kept, now signed out & excluded from redial.
        store.unreadable.store(false, Ordering::SeqCst);
        hermes_core::sign_out_gateway(client, "gw-pw".into()).await.unwrap();
        assert_eq!(store.read("gateway-session/gw-pw".into()).unwrap(), None);
        let after = manager.get_gateway("gw-pw".into()).unwrap();
        assert!(!after.has_auth_token);
        assert_eq!(after.token_unreadable_reason, None);
        assert_eq!(after.auth_username.as_deref(), Some("alice"));
        assert!(is_password_signed_out(&after));
        assert!(!should_auto_redial(&after));
        assert!(banner_action_is_sign_in(&after, Some(&failed)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
