use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hermes_core::{GatewayConfig, HermesError, MultiGatewayManager, SecretStore, SecretStoreError};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("hermes-core-test-{}", uuid::Uuid::new_v4())))
    }
    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn gw(id: &str, active: bool) -> GatewayConfig {
    GatewayConfig {
        id: id.into(),
        name: format!("Gateway {id}"),
        endpoint: format!("wss://{id}.example/api/ws"),
        auth_token: None,
        operator_name: "Ana".into(),
        is_active: active,
        mode: "remote".into(),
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

fn ssh_gw(id: &str, host: Option<&str>) -> GatewayConfig {
    GatewayConfig {
        endpoint: String::new(),
        mode: "ssh".into(),
        ssh_host: host.map(Into::into),
        ..gw(id, false)
    }
}

fn active_id(m: &MultiGatewayManager) -> Option<String> {
    m.get_active_gateway().map(|g| g.id)
}

#[test]
fn starts_empty_without_creating_files() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    assert!(m.list_gateways().is_empty());
    assert!(m.get_active_gateway().is_none());
    assert!(!dir.0.exists());
}

#[test]
fn first_gateway_becomes_active() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    m.add_gateway(gw("a", false)).unwrap();
    m.add_gateway(gw("b", false)).unwrap();
    assert_eq!(active_id(&m).as_deref(), Some("a"));
    assert_eq!(m.list_gateways().iter().filter(|g| g.is_active).count(), 1);
}

#[test]
fn adding_active_gateway_deactivates_others() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    m.add_gateway(gw("a", true)).unwrap();
    m.add_gateway(gw("b", true)).unwrap();
    assert_eq!(active_id(&m).as_deref(), Some("b"));
    assert!(!m.get_gateway("a".into()).unwrap().is_active);
}

#[test]
fn rejects_duplicates_and_invalid_configs() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    m.add_gateway(gw("a", false)).unwrap();
    assert!(matches!(m.add_gateway(gw("a", false)), Err(HermesError::DuplicateGateway { id }) if id == "a"));

    let mut bad = gw("x", false);
    bad.endpoint = "ftp://nope".into();
    assert!(matches!(m.add_gateway(bad), Err(HermesError::InvalidConfig { .. })));

    let mut nameless = gw("y", false);
    nameless.operator_name = " ".into();
    assert!(matches!(m.add_gateway(nameless), Err(HermesError::InvalidConfig { .. })));
    assert_eq!(m.list_gateways().len(), 1);
}

#[test]
fn select_and_remove() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    for id in ["a", "b", "c"] {
        m.add_gateway(gw(id, false)).unwrap();
    }
    m.set_active_gateway("c".into()).unwrap();
    assert_eq!(active_id(&m).as_deref(), Some("c"));
    assert!(matches!(m.set_active_gateway("zz".into()), Err(HermesError::GatewayNotFound { .. })));
    assert_eq!(active_id(&m).as_deref(), Some("c"));

    // Removing a non-active gateway keeps the selection.
    m.remove_gateway("a".into()).unwrap();
    assert_eq!(active_id(&m).as_deref(), Some("c"));
    // Removing the active one falls back to the first remaining.
    m.remove_gateway("c".into()).unwrap();
    assert_eq!(active_id(&m).as_deref(), Some("b"));
    m.remove_gateway("b".into()).unwrap();
    assert!(m.get_active_gateway().is_none());
    assert!(matches!(m.remove_gateway("b".into()), Err(HermesError::GatewayNotFound { .. })));
}

#[test]
fn update_keeps_or_moves_selection() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    m.add_gateway(gw("a", false)).unwrap();
    m.add_gateway(gw("b", false)).unwrap();

    let mut renamed = gw("b", false);
    renamed.name = "Office".into();
    m.update_gateway(renamed).unwrap();
    assert_eq!(m.get_gateway("b".into()).unwrap().name, "Office");
    assert_eq!(active_id(&m).as_deref(), Some("a"));

    m.update_gateway(gw("b", true)).unwrap();
    assert_eq!(active_id(&m).as_deref(), Some("b"));
    assert!(matches!(m.update_gateway(gw("q", false)), Err(HermesError::GatewayNotFound { .. })));
}

#[test]
fn persists_across_instances() {
    let dir = TempDir::new();
    {
        let m = MultiGatewayManager::new(dir.path()).unwrap();
        let mut a = gw("a", false);
        a.auth_token = Some("secret".into());
        a.operator_name = "João".into();
        m.add_gateway(a).unwrap();
        m.add_gateway(gw("b", false)).unwrap();
        m.set_active_gateway("b".into()).unwrap();
        assert!(std::path::Path::new(&m.config_path()).exists());
    }
    let reopened = MultiGatewayManager::new(dir.path()).unwrap();
    let all = reopened.list_gateways();
    assert_eq!(all.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(all[0].auth_token.as_deref(), Some("secret"));
    assert_eq!(all[0].operator_name, "João");
    assert_eq!(active_id(&reopened).as_deref(), Some("b"));
}

#[test]
fn failed_mutation_is_not_persisted() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    m.add_gateway(gw("a", false)).unwrap();
    let _ = m.add_gateway(gw("a", true));
    let reopened = MultiGatewayManager::new(dir.path()).unwrap();
    assert_eq!(reopened.list_gateways(), vec![gw("a", true)]);
}

#[test]
fn corrupt_file_is_reported() {
    let dir = TempDir::new();
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("gateways.json"), "{not json").unwrap();
    assert!(matches!(MultiGatewayManager::new(dir.path()), Err(HermesError::Storage { .. })));
}

#[test]
fn concurrent_adds_are_all_kept() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let m = m.clone();
            std::thread::spawn(move || m.add_gateway(gw(&format!("g{i}"), false)).unwrap())
        })
        .collect();
    handles.into_iter().for_each(|h| h.join().unwrap());
    assert_eq!(m.list_gateways().len(), 8);
    assert_eq!(MultiGatewayManager::new(dir.path()).unwrap().list_gateways().len(), 8);
}

#[test]
fn legacy_registry_loads_as_remote_gateways() {
    let dir = TempDir::new();
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(
        dir.0.join("gateways.json"),
        r#"{"gateways":[{"id":"old","name":"Old","endpoint":"wss://old.example/api/ws","auth_token":null,"operator_name":"Ana","is_active":true}]}"#,
    )
    .unwrap();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    let old = m.get_gateway("old".into()).unwrap();
    assert_eq!(old.mode, "remote");
    assert_eq!((old.ssh_host, old.ssh_port, old.ssh_remote_port), (None, None, None));
    assert_eq!(old.credential_kind, "session_token", "a registry without the field reads as token mode");
    assert!(!old.runs_on_this_mac, "P2-8: a registry without the field never assumes the gateway is this Mac");
}

/// P2-8: "Runs on this Mac" is the user's explicit choice and survives a reload.
#[test]
fn runs_on_this_mac_is_persisted() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    m.add_gateway(GatewayConfig { runs_on_this_mac: true, endpoint: "ws://127.0.0.1:8642/api/ws".into(), ..gw("local", true) }).unwrap();
    m.add_gateway(gw("other", false)).unwrap();
    let reloaded = MultiGatewayManager::new(dir.path()).unwrap();
    assert!(reloaded.get_gateway("local".into()).unwrap().runs_on_this_mac);
    assert!(!reloaded.get_gateway("other".into()).unwrap().runs_on_this_mac);
}

#[test]
fn credential_kind_is_validated() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    let mut bad = gw("bad", true);
    bad.credential_kind = "oauth".into();
    assert!(matches!(m.add_gateway(bad), Err(HermesError::InvalidConfig { .. })));
    let mut pw_ssh = ssh_gw("pw-ssh", Some("box"));
    pw_ssh.credential_kind = "password".into();
    assert!(matches!(m.add_gateway(pw_ssh), Err(HermesError::InvalidConfig { .. })));
    let mut pw_tok = gw("pw-tok", false);
    pw_tok.credential_kind = "password".into();
    pw_tok.auth_token = Some("nope".into());
    assert!(matches!(m.add_gateway(pw_tok), Err(HermesError::InvalidConfig { .. })));
    let mut pw = gw("pw", false);
    pw.credential_kind = "password".into();
    m.add_gateway(pw).unwrap();
    assert_eq!(m.get_gateway("pw".into()).unwrap().credential_kind, "password");
    let mut blank = gw("blank", true);
    blank.credential_kind = String::new();
    m.add_gateway(blank).unwrap();
    assert_eq!(m.get_gateway("blank".into()).unwrap().credential_kind, "session_token");
    let mut ticket = gw("ticket", false);
    ticket.credential_kind = "ticket".into();
    m.add_gateway(ticket).unwrap();
    assert_eq!(m.get_gateway("ticket".into()).unwrap().credential_kind, "ticket");
}

#[test]
fn ssh_gateways_are_validated_and_defaulted() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    assert!(matches!(m.add_gateway(ssh_gw("none", None)), Err(HermesError::InvalidConfig { .. })));
    assert!(matches!(m.add_gateway(ssh_gw("dash", Some("-oProxyCommand=evil"))), Err(HermesError::InvalidConfig { .. })));
    assert!(matches!(
        m.add_gateway(GatewayConfig { mode: "telnet".into(), ..gw("t", false) }),
        Err(HermesError::InvalidConfig { .. })
    ));

    let mut box1 = ssh_gw("box", Some(" gpu-box "));
    box1.ssh_user = Some("".into());
    box1.ssh_port = Some(2222);
    box1.ssh_remote_port = Some(9000);
    m.add_gateway(box1).unwrap();

    let stored = MultiGatewayManager::new(dir.path()).unwrap().get_gateway("box".into()).unwrap();
    assert_eq!(stored.mode, "ssh");
    assert_eq!(stored.ssh_host.as_deref(), Some("gpu-box"), "host is trimmed");
    assert_eq!(stored.ssh_user, None, "blank optional fields are stored as None");
    assert_eq!(stored.ssh_port, Some(2222));
    assert_eq!(stored.endpoint, "ws://127.0.0.1:9000/api/ws", "blank SSH endpoint is auto-filled");
}

#[derive(Default)]
struct InMemorySecretStore {
    slots: Mutex<HashMap<String, Vec<u8>>>,
    fail_writes: Mutex<bool>,
    fail_deletes: Mutex<bool>,
    unreadable: Mutex<bool>,
}

impl InMemorySecretStore {
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        self.slots.lock().unwrap().get(name).cloned()
    }
}

impl SecretStore for InMemorySecretStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        if *self.unreadable.lock().unwrap() {
            return Err(SecretStoreError::Unreadable { message: "key invalidated".into() });
        }
        Ok(self.slots.lock().unwrap().get(&name).cloned())
    }

    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        if *self.fail_writes.lock().unwrap() {
            return Err(SecretStoreError::Failed { message: "keystore unavailable".into() });
        }
        self.slots.lock().unwrap().insert(name, value);
        Ok(())
    }

    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        if *self.fail_deletes.lock().unwrap() {
            return Err(SecretStoreError::Failed { message: "keychain locked".into() });
        }
        self.slots.lock().unwrap().remove(&name);
        Ok(())
    }
}

#[test]
fn store_mode_never_writes_tokens_to_gateways_json_and_handles_failures() {
    let dir = TempDir::new();
    let store = Arc::new(InMemorySecretStore::default());
    let m = MultiGatewayManager::with_secret_store(dir.path(), store.clone()).unwrap();

    let mut g = gw("g1", true);
    g.auth_token = Some("super-secret-token-1".into());
    m.add_gateway(g).unwrap();

    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(!raw.contains("super-secret-token-1"), "gateways.json must never contain a token: {raw}");
    assert_eq!(store.get("gateway-token/g1").as_deref(), Some(b"super-secret-token-1".as_slice()));

    let listed = m.list_gateways();
    assert_eq!(listed[0].auth_token, None);
    assert!(listed[0].has_auth_token);
    assert_eq!(listed[0].token_unreadable_reason, None);

    // Update without a token keeps the stored token; update with a new token replaces it.
    let mut keep = gw("g1", true);
    keep.name = "Renamed".into();
    keep.auth_token = None;
    m.update_gateway(keep).unwrap();
    assert_eq!(store.get("gateway-token/g1").as_deref(), Some(b"super-secret-token-1".as_slice()));

    let mut rotate = gw("g1", true);
    rotate.auth_token = Some("super-secret-token-2".into());
    m.update_gateway(rotate).unwrap();
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(!raw.contains("super-secret-token-1"));
    assert!(!raw.contains("super-secret-token-2"));
    assert_eq!(store.get("gateway-token/g1").as_deref(), Some(b"super-secret-token-2".as_slice()));

    // Reopening in store mode preserves has_auth_token without exposing auth_token.
    let reopened = MultiGatewayManager::with_secret_store(dir.path(), store.clone()).unwrap();
    let g1 = reopened.get_gateway("g1".into()).unwrap();
    assert_eq!(g1.auth_token, None);
    assert!(g1.has_auth_token);

    // Unreadable token reads as no token with a reason, never crashing.
    *store.unreadable.lock().unwrap() = true;
    let unreadable = reopened.get_gateway("g1".into()).unwrap();
    assert!(!unreadable.has_auth_token);
    assert!(unreadable.token_unreadable_reason.is_some());
    *store.unreadable.lock().unwrap() = false;

    // A failing store fails the add and writes nothing.
    *store.fail_writes.lock().unwrap() = true;
    let mut failing = gw("g2", false);
    failing.auth_token = Some("never-persisted".into());
    assert!(matches!(reopened.add_gateway(failing), Err(HermesError::Storage { .. })));
    assert!(reopened.get_gateway("g2".into()).is_none());
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(!raw.contains("g2"));
    *store.fail_writes.lock().unwrap() = false;

    // clear_gateway_token and remove_gateway delete the secret.
    reopened.clear_gateway_token("g1".into()).unwrap();
    assert!(store.get("gateway-token/g1").is_none());
    assert!(!reopened.get_gateway("g1".into()).unwrap().has_auth_token);

    let mut g3 = gw("g3", false);
    g3.auth_token = Some("delete-me".into());
    reopened.add_gateway(g3).unwrap();
    assert!(store.get("gateway-token/g3").is_some());
    reopened.remove_gateway("g3".into()).unwrap();
    assert!(store.get("gateway-token/g3").is_none());
}

#[test]
fn store_mode_reads_a_pre_store_token_and_keeps_it_until_migrated() {
    let dir = TempDir::new();
    {
        let legacy = MultiGatewayManager::new(dir.path()).unwrap();
        let mut g = gw("legacy", true);
        g.auth_token = Some("legacy-plain-token".into());
        legacy.add_gateway(g).unwrap();
    }

    let store = Arc::new(InMemorySecretStore::default());
    let m = MultiGatewayManager::with_secret_store(dir.path(), store.clone()).unwrap();
    let loaded = m.get_gateway("legacy".into()).unwrap();
    assert_eq!(loaded.auth_token, None);
    assert!(loaded.has_auth_token, "pre-A1 plain token is still recognised");

    // If the secret store fails while migrating the legacy token during a rewrite, the file is
    // left untouched and the error surfaces.
    *store.fail_writes.lock().unwrap() = true;
    assert!(matches!(m.set_active_gateway("legacy".into()), Err(HermesError::Storage { .. })));
    *store.fail_writes.lock().unwrap() = false;

    // A rewrite of the registry moves the pre-store token into the secret store (verified),
    // strips it from gateways.json, and keeps it readable afterwards.
    let mut fresh = gw("new", false);
    fresh.auth_token = Some("store-mode-token".into());
    m.add_gateway(fresh).unwrap();
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(!raw.contains("legacy-plain-token"), "plain token must never be written back: {raw}");
    assert!(!raw.contains("store-mode-token"), "a store-mode token never reaches the file: {raw}");
    assert_eq!(store.get("gateway-token/legacy").as_deref(), Some(b"legacy-plain-token".as_slice()));
    assert!(store.get("gateway-token/new").is_some());

    // Reopening in store mode still reads the moved token.
    let reopened = MultiGatewayManager::with_secret_store(dir.path(), store.clone()).unwrap();
    assert!(reopened.get_gateway("legacy".into()).unwrap().has_auth_token);

    // Replacing it through the store supersedes it, and the file still holds no token.
    let mut update = gw("legacy", true);
    update.auth_token = Some("replacement-token".into());
    reopened.update_gateway(update).unwrap();
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(!raw.contains("legacy-plain-token") && !raw.contains("replacement-token"), "{raw}");
    assert_eq!(store.get("gateway-token/legacy").as_deref(), Some(b"replacement-token".as_slice()));
}

#[test]
fn pinned_ca_rejects_private_keys_and_non_pem() {
    let dir = TempDir::new();
    let m = MultiGatewayManager::new(dir.path()).unwrap();
    let mut bad_key = gw("bad1", true);
    bad_key.pinned_ca_pem = Some("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----".into());
    assert!(matches!(m.add_gateway(bad_key), Err(HermesError::InvalidConfig { .. })));

    let mut bad_text = gw("bad2", true);
    bad_text.pinned_ca_pem = Some("not a pem certificate".into());
    assert!(matches!(m.add_gateway(bad_text), Err(HermesError::InvalidConfig { .. })));

    // Valid PEM framing & base64, but not an ASN.1 X.509 certificate.
    let mut bad_der = gw("bad3", true);
    bad_der.pinned_ca_pem = Some("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".into());
    assert!(matches!(m.add_gateway(bad_der), Err(HermesError::InvalidConfig { .. })));
}

fn p2p_gw(id: &str, key_id: &str, active: bool) -> GatewayConfig {
    GatewayConfig {
        endpoint: String::new(),
        mode: "p2p".into(),
        p2p_server_key: Some("a".repeat(64)),
        p2p_device_key_id: Some(key_id.into()),
        p2p_device_public_key: Some("b".repeat(64)),
        p2p_label: Some("Laptop".into()),
        ..gw(id, active)
    }
}

#[test]
fn remove_gateway_propagates_key_store_delete_errors_and_allows_retry() {
    let dir = TempDir::new();
    let p2p_store = Arc::new(InMemorySecretStore::default());
    let m = MultiGatewayManager::with_p2p_key_store(dir.path(), p2p_store.clone()).unwrap();

    p2p_store.write("p2p-key/k1".into(), vec![9u8; 32]).unwrap();
    m.add_gateway(p2p_gw("p2p-1", "k1", true)).unwrap();

    // When the P2P key store rejects deletion, remove_gateway must fail and keep the registry
    // entry intact so the seed is not orphaned and removal can be retried.
    *p2p_store.fail_deletes.lock().unwrap() = true;
    let err = m.remove_gateway("p2p-1".into()).unwrap_err();
    assert!(matches!(err, HermesError::Storage { .. }), "{err:?}");
    assert!(m.get_gateway("p2p-1".into()).is_some(), "gateway must remain registered on delete error");
    assert!(p2p_store.get("p2p-key/k1").is_some(), "seed still present in rejecting store");

    // Reopening from disk still retains the gateway for retry.
    let reopened = MultiGatewayManager::with_p2p_key_store(dir.path(), p2p_store.clone()).unwrap();
    assert!(reopened.get_gateway("p2p-1".into()).is_some());

    // Once the store accepts deletion, retrying remove_gateway cleans up both seed and entry.
    *p2p_store.fail_deletes.lock().unwrap() = false;
    reopened.remove_gateway("p2p-1".into()).unwrap();
    assert!(reopened.get_gateway("p2p-1".into()).is_none());
    assert!(p2p_store.get("p2p-key/k1").is_none());

    // Same guarantee for gateway-token deletion in secret-store mode.
    let dir2 = TempDir::new();
    let secret_store = Arc::new(InMemorySecretStore::default());
    let m2 = MultiGatewayManager::with_secret_store(dir2.path(), secret_store.clone()).unwrap();
    let mut g = gw("tok-1", true);
    g.auth_token = Some("secret-token".into());
    m2.add_gateway(g).unwrap();

    *secret_store.fail_deletes.lock().unwrap() = true;
    assert!(matches!(m2.remove_gateway("tok-1".into()), Err(HermesError::Storage { .. })));
    assert!(m2.get_gateway("tok-1".into()).is_some());
    assert!(secret_store.get("gateway-token/tok-1").is_some());

    *secret_store.fail_deletes.lock().unwrap() = false;
    m2.remove_gateway("tok-1".into()).unwrap();
    assert!(m2.get_gateway("tok-1".into()).is_none());
    assert!(secret_store.get("gateway-token/tok-1").is_none());
}

#[test]
fn remove_p2p_gateway_without_key_store_persists_durable_cleanup_for_reopen() {
    let dir = TempDir::new();
    let p2p_store = Arc::new(InMemorySecretStore::default());
    p2p_store.write("p2p-key/k2".into(), vec![5u8; 32]).unwrap();

    {
        let m = MultiGatewayManager::with_p2p_key_store(dir.path(), p2p_store.clone()).unwrap();
        m.add_gateway(p2p_gw("p2p-2", "k2", true)).unwrap();
    }

    // Remove via a manager opened without a P2P key store: a durable cleanup record is written.
    {
        let plain = MultiGatewayManager::new(dir.path()).unwrap();
        plain.remove_gateway("p2p-2".into()).unwrap();
        assert!(plain.get_gateway("p2p-2".into()).is_none());
    }
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(raw.contains("p2p-key/k2"), "durable cleanup record must be persisted: {raw}");

    // If the key store rejects deletion on reopen, the durable record stays persisted.
    *p2p_store.fail_deletes.lock().unwrap() = true;
    let _still_failing = MultiGatewayManager::with_p2p_key_store(dir.path(), p2p_store.clone()).unwrap();
    assert!(p2p_store.get("p2p-key/k2").is_some());
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(raw.contains("p2p-key/k2"));

    // Once the store recovers, reopening flushes the durable cleanup record and clears it.
    *p2p_store.fail_deletes.lock().unwrap() = false;
    let _cleaned = MultiGatewayManager::with_p2p_key_store(dir.path(), p2p_store.clone()).unwrap();
    assert!(p2p_store.get("p2p-key/k2").is_none());
    let raw = std::fs::read_to_string(dir.0.join("gateways.json")).unwrap();
    assert!(!raw.contains("p2p-key/k2"), "cleanup record cleared after successful deletion: {raw}");
}

#[derive(Default)]
struct SelectiveFailSecretStore {
    values: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
    fail_delete_prefix: std::sync::Mutex<Option<String>>,
}

impl hermes_core::SecretStore for SelectiveFailSecretStore {
    fn read(&self, name: String) -> std::result::Result<Option<Vec<u8>>, hermes_core::SecretStoreError> {
        Ok(self.values.lock().unwrap().get(&name).cloned())
    }
    fn write(&self, name: String, value: Vec<u8>) -> std::result::Result<(), hermes_core::SecretStoreError> {
        self.values.lock().unwrap().insert(name, value);
        Ok(())
    }
    fn delete(&self, name: String) -> std::result::Result<(), hermes_core::SecretStoreError> {
        if self
            .fail_delete_prefix
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|prefix| name.starts_with(prefix))
        {
            return Err(SecretStoreError::Failed {
                message: format!("locked for {name}"),
            });
        }
        self.values.lock().unwrap().remove(&name);
        Ok(())
    }
}

#[test]
fn remove_p2p_gateway_deletes_seed_first_and_defers_token_cleanup_if_token_delete_fails() {
    // 1. If P2P seed deletion fails, any gateway token must NOT be deleted (all-or-nothing) and
    // the gateway stays intact for retry.
    let dir1 = TempDir::new();
    let store1 = Arc::new(SelectiveFailSecretStore::default());
    let m1 = MultiGatewayManager::with_secret_store(dir1.path(), store1.clone()).unwrap();
    store1.write("p2p-key/k-atomic".into(), vec![7u8; 32]).unwrap();
    let mut g1 = p2p_gw("p2p-atomic", "k-atomic", true);
    g1.auth_token = Some("legacy-tok".into());
    m1.add_gateway(g1).unwrap();
    assert!(store1.read("gateway-token/p2p-atomic".into()).unwrap().is_some());

    *store1.fail_delete_prefix.lock().unwrap() = Some("p2p-key/".into());
    let err = m1.remove_gateway("p2p-atomic".into()).unwrap_err();
    assert!(matches!(err, HermesError::Storage { .. }), "{err:?}");
    assert!(m1.get_gateway("p2p-atomic".into()).is_some());
    assert!(
        store1.read("p2p-key/k-atomic".into()).unwrap().is_some(),
        "seed must still be present"
    );
    assert!(
        store1.read("gateway-token/p2p-atomic".into()).unwrap().is_some(),
        "token must NOT have been deleted before P2P seed delete succeeded"
    );

    *store1.fail_delete_prefix.lock().unwrap() = None;
    m1.remove_gateway("p2p-atomic".into()).unwrap();
    assert!(m1.get_gateway("p2p-atomic".into()).is_none());
    assert!(store1.read("p2p-key/k-atomic".into()).unwrap().is_none());
    assert!(store1.read("gateway-token/p2p-atomic".into()).unwrap().is_none());

    // 2. If P2P seed deletion succeeds and gateway-token deletion then fails, the gateway is
    // removed (never left seedless) and token cleanup is durably queued and flushed on recovery.
    let dir2 = TempDir::new();
    let store2 = Arc::new(SelectiveFailSecretStore::default());
    let m2 = MultiGatewayManager::with_secret_store(dir2.path(), store2.clone()).unwrap();
    store2.write("p2p-key/k-defer".into(), vec![8u8; 32]).unwrap();
    let mut g2 = p2p_gw("p2p-defer", "k-defer", true);
    g2.auth_token = Some("legacy-tok-2".into());
    m2.add_gateway(g2).unwrap();

    *store2.fail_delete_prefix.lock().unwrap() = Some("gateway-token/".into());
    m2.remove_gateway("p2p-defer".into()).unwrap();
    assert!(m2.get_gateway("p2p-defer".into()).is_none());
    assert!(store2.read("p2p-key/k-defer".into()).unwrap().is_none());
    let raw = std::fs::read_to_string(dir2.0.join("gateways.json")).unwrap();
    assert!(
        raw.contains("gateway-token/p2p-defer"),
        "deferred token cleanup must be persisted: {raw}"
    );

    *store2.fail_delete_prefix.lock().unwrap() = None;
    let _reopened = MultiGatewayManager::with_secret_store(dir2.path(), store2.clone()).unwrap();
    assert!(
        store2.read("gateway-token/p2p-defer".into()).unwrap().is_none(),
        "deferred token cleanup must flush when store recovers"
    );
}
