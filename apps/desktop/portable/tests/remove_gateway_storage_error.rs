//! Verifies the desktop `remove_gateway` Storage-error contract (A2):
//! - when key-store deletion fails (`HermesError::Storage`), the gateway stays registered so the
//!   UI keeps it listed, displays the error, and retains its session state for retry;
//! - once the key store succeeds on retry, removal completes, removes the gateway from the
//!   registry, and sweeps both core's group journal and desktop's `GroupDraftStore`.

use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use hermes_core::{
    GatewayConfig, HermesClient, HermesError, MultiGatewayManager, SecretStore, SecretStoreError,
};
use hermes_desktop_portable::group_drafts::{CompleteGroupDraft, GroupDraftStore, GroupRoomKey};

struct FlakySecretStore {
    fail_delete: AtomicBool,
    secrets: Mutex<HashMap<String, Vec<u8>>>,
}

impl FlakySecretStore {
    fn new() -> Self {
        Self {
            fail_delete: AtomicBool::new(true),
            secrets: Mutex::new(HashMap::new()),
        }
    }
}

impl SecretStore for FlakySecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.secrets.lock().unwrap().get(&name).cloned())
    }

    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.secrets.lock().unwrap().insert(name, value);
        Ok(())
    }

    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Failed {
                message: "Keychain locked".into(),
            });
        }
        self.secrets.lock().unwrap().remove(&name);
        Ok(())
    }
}

fn p2p_gateway(id: &str) -> GatewayConfig {
    GatewayConfig {
        id: id.into(),
        name: "Studio P2P".into(),
        endpoint: format!("p2p://{}", "11".repeat(32)),
        auth_token: None,
        operator_name: "Ana".into(),
        is_active: true,
        mode: "p2p".into(),
        ssh_host: None,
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
        p2p_server_key: Some("11".repeat(32)),
        p2p_bootstrap: None,
        p2p_device_key_id: Some(id.into()),
        p2p_device_public_key: Some("22".repeat(32)),
        p2p_label: Some("Studio".into()),
        p2p_pending: false,
        p2p_invite_id: None,
        paused: false,
        auth_username: None,
    }
}

#[test]
fn remove_gateway_storage_error_keeps_gateway_listed_and_allows_retry() {
    let dir = std::env::temp_dir().join(format!(
        "hermes-desktop-remove-err-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let store = Arc::new(FlakySecretStore::new());
    store
        .write("p2p-key/gw-p2p".into(), vec![0x42; 32])
        .unwrap();
    let manager = MultiGatewayManager::with_p2p_key_store(
        dir.to_string_lossy().into_owned(),
        store.clone(),
    )
    .unwrap();
    manager.add_gateway(p2p_gateway("gw-p2p")).unwrap();
    let client = HermesClient::new(manager.clone());

    let mut drafts = GroupDraftStore::default();
    let room_key = GroupRoomKey::new("gw-p2p", None, "room-1");
    drafts.stash(&room_key, CompleteGroupDraft::text_only("Unsent".into()));

    // 1. Keychain deletion fails -> core returns Storage error and keeps the gateway registered.
    let err = manager
        .remove_gateway("gw-p2p".into())
        .expect_err("locked keychain must fail gateway removal");
    assert!(
        matches!(err, HermesError::Storage { .. }),
        "expected Storage error, got {err:?}"
    );
    assert!(
        manager.get_gateway("gw-p2p".into()).is_some(),
        "gateway must remain registered so desktop keeps it listed for retry"
    );
    let listed = manager.list_gateways();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "gw-p2p");
    // Desktop refreshes `group_drafts.keep_gateways(...)` from the registry snapshot -> retained!
    drafts.keep_gateways(listed.iter().map(|g| g.id.as_str()));
    assert_eq!(drafts.retained(&room_key).len(), 1);

    // 2. Keychain unlocks -> retry succeeds, gateway leaves the registry, and state is swept.
    store.fail_delete.store(false, Ordering::SeqCst);
    manager
        .remove_gateway("gw-p2p".into())
        .expect("retry after keychain unlock must succeed");
    assert!(manager.get_gateway("gw-p2p".into()).is_none());
    assert!(manager.list_gateways().is_empty());
    client.group_forget_gateway("gw-p2p");
    drafts.keep_gateways(std::iter::empty::<&str>());
    assert!(drafts.retained(&room_key).is_empty());
    assert_eq!(store.read("p2p-key/gw-p2p".into()).unwrap(), None);

    let _ = std::fs::remove_dir_all(&dir);
}
