//! The built-in connector for an owner-configured Hermes SSH host.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, Weak,
};
use std::time::Duration;

use russh::{
    client,
    keys::{
        self, key::PrivateKeyWithHashAlg, Algorithm, EcdsaCurve, HashAlg, PrivateKey, PublicKey,
    },
    Channel,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::{HermesError, Result};
use crate::{GatewayConfig, MultiGatewayManager, SecretStore};

pub(crate) const OP_TIMEOUT: Duration =
    Duration::from_secs(crate::ssh::CONNECT_TIMEOUT_SECS as u64);
const MAX_KEY_BYTES: usize = 128 * 1024;

#[derive(Default, uniffi::Record)]
pub struct SshAnswers {
    #[uniffi(default = None)]
    pub accepted_fingerprint: Option<String>,
    #[uniffi(default = None)]
    pub passphrase: Option<String>,
    #[uniffi(default = false)]
    pub save_passphrase: bool,
    /// The interactive ticket's profile. Omit for the gateway's launch profile.
    #[uniffi(default = None)]
    pub profile: Option<String>,
}

#[derive(Debug, PartialEq, Eq, uniffi::Enum)]
pub enum SshConnectOutcome {
    Connected,
    HostKeyUnknown {
        algorithm: String,
        fingerprint_sha256: String,
    },
    HostKeyChanged {
        algorithm: String,
        fingerprint_sha256: String,
    },
    PassphraseRequired {
        key_id: String,
    },
    PassphraseIncorrect {
        key_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct SshHostKey {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint_sha256: String,
}

#[derive(uniffi::Record)]
pub struct SshKey {
    pub key_id: String,
    pub public_key: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    pub host: String,
    pub port: u16,
    user: String,
    pub key_id: String,
}

impl Destination {
    pub fn from_gateway(gateway: &GatewayConfig) -> Result<Self> {
        if !gateway.is_ssh() {
            return Err(invalid("The gateway is not configured for SSH."));
        }
        let host = canonical_host(gateway.ssh_host.as_deref().unwrap_or_default())?;
        let port = gateway.ssh_port.unwrap_or(22);
        if port == 0 {
            return Err(invalid("Enter a nonzero SSH port."));
        }
        let user = gateway
            .ssh_user
            .as_deref()
            .ok_or_else(|| invalid("Enter the SSH login user."))?;
        if user.is_empty() || user.chars().any(char::is_control) {
            return Err(invalid("Enter a valid SSH login user."));
        }
        let key_id = gateway
            .ssh_key_id
            .as_deref()
            .ok_or_else(|| invalid("Select a stored SSH key."))?;
        validate_key_id(key_id)?;
        Ok(Self {
            host,
            port,
            user: user.into(),
            key_id: key_id.into(),
        })
    }
}

pub(crate) fn canonical_host(host: &str) -> Result<String> {
    let host = host.trim();
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(ip.to_string());
    }
    match url::Host::parse(host.trim_end_matches('.')) {
        Ok(url::Host::Domain(domain))
            if !domain.is_empty()
                && domain.len() <= 253
                && domain.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }) =>
        {
            Ok(domain)
        }
        Ok(url::Host::Ipv4(ip)) => Ok(ip.to_string()),
        Ok(url::Host::Ipv6(ip)) => Ok(ip.to_string()),
        _ => Err(invalid("Enter an SSH hostname or IP address.")),
    }
}

fn invalid(message: &str) -> HermesError {
    HermesError::InvalidConfig {
        message: message.into(),
    }
}

pub(crate) fn failure(message: &str) -> HermesError {
    HermesError::Connection {
        message: message.into(),
    }
}

fn storage(message: &str) -> HermesError {
    HermesError::Storage {
        message: message.into(),
    }
}

fn storage_io(operation: &str, error: io::Error) -> HermesError {
    HermesError::Storage {
        message: format!("{operation}: {error}"),
    }
}

fn validate_key_id(id: &str) -> Result<()> {
    if Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) {
        Ok(())
    } else {
        Err(invalid("Invalid stored SSH key identifier."))
    }
}

fn key_name(id: &str) -> String {
    format!("ssh-key/{id}")
}
fn passphrase_name(id: &str) -> String {
    format!("ssh-passphrase/{id}")
}

/// Coordinates built-in SSH work across every client of one manager.
#[derive(Default)]
pub(crate) struct Security {
    routes: Vec<Weak<Route>>,
    caches: Vec<Weak<SshKeys>>,
    revoked_keys: HashSet<String>,
    deleting_keys: HashSet<String>,
    saving: HashMap<String, Destination>,
}

fn revocation_busy() -> HermesError {
    HermesError::Unavailable {
        message: "An SSH credential update is in progress. Retry the operation.".into(),
    }
}

impl Security {
    pub fn new_cache(&mut self) -> Arc<SshKeys> {
        let cache = Arc::new(SshKeys::default());
        self.caches.retain(|cache| cache.strong_count() != 0);
        self.caches.push(Arc::downgrade(&cache));
        cache
    }

    fn cancel_matching(&mut self, matches: impl Fn(&Destination) -> bool) {
        self.routes.retain(|route| {
            let Some(route) = route.upgrade() else {
                return false;
            };
            if matches(&route.destination) {
                route.cancel();
                return false;
            }
            true
        });
    }
}

/// A foreign callback runs outside the manager lock. Matching revocations return busy until
/// it finishes, so a successful revoke cannot be followed by a stale write.
struct SavingPassphrase<'a> {
    manager: &'a MultiGatewayManager,
    key: &'a str,
}

impl Drop for SavingPassphrase<'_> {
    fn drop(&mut self) {
        self.manager
            .ssh_security
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .saving
            .remove(self.key);
    }
}

pub(crate) fn delete_key(manager: &MultiGatewayManager, id: &str) -> Result<()> {
    validate_key_id(id)?;
    let store = manager.ssh_secret_store()?;
    {
        let mut state = manager
            .ssh_security
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.saving.contains_key(id) || !state.deleting_keys.insert(id.to_owned()) {
            return Err(revocation_busy());
        }
        state.revoked_keys.insert(id.to_owned());
        state.cancel_matching(|dest| dest.key_id == id);
        state.caches.retain(|cache| {
            let Some(cache) = cache.upgrade() else {
                return false;
            };
            cache
                .passphrases
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            true
        });
    }

    struct Deleting<'a>(&'a MultiGatewayManager, &'a str);
    impl Drop for Deleting<'_> {
        fn drop(&mut self) {
            self.0
                .ssh_security
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .deleting_keys
                .remove(self.1);
        }
    }
    let _deleting = Deleting(manager, id);
    store
        .delete(passphrase_name(id))
        .map_err(|_| storage("Could not delete the saved SSH passphrase."))?;
    store
        .delete(key_name(id))
        .map_err(|_| storage("Could not delete the stored SSH key."))
}

#[derive(Default)]
pub(crate) struct SshKeys {
    passphrases: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl SshKeys {
    pub fn generate(store: &dyn SecretStore) -> Result<SshKey> {
        let key = PrivateKey::random(&mut keys::key::safe_rng(), Algorithm::Ed25519)
            .map_err(|_| failure("Could not generate the SSH key."))?;
        let pem = key
            .to_openssh(keys::ssh_key::LineEnding::LF)
            .map_err(|_| failure("Could not encode the generated SSH key."))?;
        Self::store(store, &key, pem.as_bytes().to_vec())
    }

    pub async fn import(
        store: Arc<dyn SecretStore>,
        pem: Vec<u8>,
        passphrase: Option<String>,
    ) -> Result<SshKey> {
        let pem = Zeroizing::new(pem);
        let passphrase = passphrase.map(Zeroizing::new);
        let (key, pem) = bounded(
            "SSH key import",
            tokio::task::spawn_blocking(move || {
                let key = match decode(&pem, passphrase.as_deref().map(String::as_str))? {
                    Decoded::Key(key) => key,
                    Decoded::NeedsPassphrase => {
                        return Err(invalid("The imported SSH key requires its passphrase."))
                    }
                    Decoded::WrongPassphrase => {
                        return Err(invalid(
                            "The imported SSH key could not be unlocked with that passphrase.",
                        ))
                    }
                };
                Ok((key, pem))
            }),
        )
        .await?
        .map_err(|_| storage("SSH key import failed."))??;
        Self::store(store.as_ref(), &key, pem.to_vec())
    }

    fn store(store: &dyn SecretStore, key: &PrivateKey, pem: Vec<u8>) -> Result<SshKey> {
        let pem = Zeroizing::new(pem);
        let public_key = PublicKey::new(key.public_key().key_data().clone(), "")
            .to_openssh()
            .map_err(|_| invalid("Could not encode the SSH public key."))?;
        let key_id = Uuid::new_v4().to_string();
        store
            .write(key_name(&key_id), pem.to_vec())
            .map_err(|_| storage("Could not save the SSH key."))?;
        Ok(SshKey { key_id, public_key })
    }

    async fn load(
        self: &Arc<Self>,
        store: Arc<dyn SecretStore>,
        id: String,
        supplied: Option<Zeroizing<String>>,
    ) -> Result<(Decoded, Option<Zeroizing<String>>)> {
        let cached = self
            .passphrases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();
        bounded(
            "SSH key read",
            tokio::task::spawn_blocking(move || {
                let pem = store
                    .read(key_name(&id))
                    .map_err(|_| storage("Could not read the stored SSH key."))?
                    .map(Zeroizing::new)
                    .ok_or_else(|| storage("The configured SSH key is missing."))?;
                let passphrase = match supplied.or(cached) {
                    Some(passphrase) => Some(passphrase),
                    None => store
                        .read(passphrase_name(&id))
                        .map_err(|_| storage("Could not read the saved SSH passphrase."))?
                        .map(|bytes| String::from_utf8(bytes).map(Zeroizing::new))
                        .transpose()
                        .map_err(|_| storage("The saved SSH passphrase is unreadable."))?,
                };
                let decoded = decode(&pem, passphrase.as_deref().map(String::as_str))?;
                Ok((decoded, passphrase))
            }),
        )
        .await?
        .map_err(|_| storage("Reading the SSH key failed."))?
    }

    fn remember(&self, id: String, passphrase: Zeroizing<String>) {
        self.passphrases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, passphrase);
    }
}

enum Decoded {
    Key(PrivateKey),
    NeedsPassphrase,
    WrongPassphrase,
}

fn decode(pem: &[u8], passphrase: Option<&str>) -> Result<Decoded> {
    let unsupported = || {
        invalid("Use an OpenSSH, PEM, or PKCS#8 DER private key (Ed25519, ECDSA P-256/P-384, or RSA of at least 2048 bits).")
    };
    if pem.len() > MAX_KEY_BYTES {
        return Err(invalid("The SSH key exceeds the import size limit."));
    }
    let der_pem;
    let pem = if pem.first() == Some(&0x30) {
        let der = pkcs8::SecretDocument::try_from(pem).map_err(|_| unsupported())?;
        let label = if der
            .decode_msg::<pkcs8::EncryptedPrivateKeyInfoRef<'_>>()
            .is_ok()
        {
            "ENCRYPTED PRIVATE KEY"
        } else {
            "PRIVATE KEY"
        };
        der_pem = der
            .to_pem(label, pkcs8::LineEnding::LF)
            .map_err(|_| unsupported())?;
        der_pem.as_str()
    } else {
        std::str::from_utf8(pem).map_err(|_| unsupported())?.trim()
    };
    let header = pem.lines().next().unwrap_or_default();
    if !matches!(
        header,
        "-----BEGIN OPENSSH PRIVATE KEY-----"
            | "-----BEGIN ENCRYPTED PRIVATE KEY-----"
            | "-----BEGIN PRIVATE KEY-----"
            | "-----BEGIN EC PRIVATE KEY-----"
            | "-----BEGIN RSA PRIVATE KEY-----"
    ) {
        return Err(unsupported());
    }
    let plain = if header == "-----BEGIN OPENSSH PRIVATE KEY-----" {
        let key = PrivateKey::from_openssh(pem).map_err(|_| unsupported())?;
        if let keys::ssh_key::Kdf::Bcrypt { rounds, .. } = key.kdf() {
            if !(1..=512).contains(rounds) {
                return Err(invalid("The OpenSSH key uses an unsupported bcrypt cost."));
            }
        }
        if key.is_encrypted() {
            let Some(passphrase) = passphrase else {
                return Ok(Decoded::NeedsPassphrase);
            };
            key.decrypt(passphrase).ok()
        } else {
            Some(key)
        }
    } else if header == "-----BEGIN ENCRYPTED PRIVATE KEY-----" {
        let decoded = decode_encrypted_pkcs8(pem, passphrase)?;
        if passphrase.is_none() {
            return Ok(Decoded::NeedsPassphrase);
        }
        decoded
    } else {
        match keys::decode_secret_key(pem, None) {
            Ok(key) => Some(key),
            Err(keys::Error::KeyIsEncrypted) => {
                let Some(passphrase) = passphrase else {
                    return Ok(Decoded::NeedsPassphrase);
                };
                keys::decode_secret_key(pem, Some(passphrase)).ok()
            }
            Err(_) => return Err(unsupported()),
        }
    };
    let Some(key) = plain else {
        return Ok(Decoded::WrongPassphrase);
    };
    check_strength(key.public_key())
        .then_some(Decoded::Key(key))
        .ok_or_else(unsupported)
}

fn decode_encrypted_pkcs8(pem: &str, passphrase: Option<&str>) -> Result<Option<PrivateKey>> {
    use pkcs8::der::{pem::Decoder, Decode};

    let malformed =
        || invalid("The encrypted PKCS#8 key is malformed or uses unsupported encryption.");
    // PEM writers use different line widths, including russh's 76-column MIME wrapping.
    let mut decoder = Decoder::new_detect_wrap(pem.as_bytes()).map_err(|_| malformed())?;
    let mut der = Zeroizing::new(Vec::new());
    decoder.decode_to_end(&mut der).map_err(|_| malformed())?;
    let info = pkcs8::EncryptedPrivateKeyInfoRef::from_der(&der).map_err(|_| malformed())?;
    let params = info.encryption_algorithm.pbes2().ok_or_else(malformed)?;
    let kdf = &params.kdf;
    let supported = kdf
        .pbkdf2()
        .is_some_and(|p| (1..=2_000_000).contains(&p.iteration_count))
        || kdf.scrypt().is_some_and(|p| {
            let blocks = p.cost_parameter.saturating_mul(u64::from(p.block_size));
            (1..=1_048_576).contains(&blocks)
                && (1..=4_194_304).contains(&blocks.saturating_mul(u64::from(p.parallelization)))
        });
    if !supported {
        return Err(invalid(
            "The PKCS#8 key uses an unsupported password derivation cost.",
        ));
    }
    let Some(passphrase) = passphrase else {
        return Ok(None);
    };
    let Ok(plaintext) = info.decrypt(passphrase) else {
        return Ok(None);
    };
    let key_pem = plaintext
        .to_pem("PRIVATE KEY", pkcs8::LineEnding::LF)
        .map_err(|_| malformed())?;
    keys::decode_secret_key(&key_pem, None)
        .map(Some)
        .map_err(|_| malformed())
}

fn check_strength(key: &PublicKey) -> bool {
    match key.algorithm() {
        Algorithm::Ed25519
        | Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256 | EcdsaCurve::NistP384,
        } => true,
        Algorithm::Rsa { .. } => key
            .key_data()
            .rsa()
            .is_some_and(|key| key.key_size() >= 2048),
        _ => false,
    }
}

pub(crate) struct KnownHosts {
    directory: PathBuf,
    security: Arc<Mutex<Security>>,
}

impl KnownHosts {
    pub fn new(manager: &MultiGatewayManager) -> Self {
        Self {
            directory: manager.config_dir().join("ssh-known-hosts"),
            security: manager.ssh_security.clone(),
        }
    }

    fn path(&self, host: &str, port: u16) -> PathBuf {
        let input = format!("[{host}]:{port}");
        let digest = ring::digest::digest(&ring::digest::SHA256, input.as_bytes());
        let name: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        self.directory.join(name).with_extension("json")
    }

    fn read(path: &Path) -> Result<Option<SshHostKey>> {
        match fs::read(path) {
            Ok(data) => serde_json::from_slice(&data)
                .map(Some)
                .map_err(|_| storage("A saved SSH host pin is unreadable.")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(storage_io("Could not read the saved SSH host key", e)),
        }
    }

    pub fn list(&self) -> Result<Vec<SshHostKey>> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut pins = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                pins.extend(Self::read(&path)?);
            }
        }
        pins.sort_unstable_by(|a, b| (&a.host, a.port).cmp(&(&b.host, b.port)));
        Ok(pins)
    }

    pub fn forget(&self, host: &str, port: u16) -> Result<()> {
        let mut state = self.security.lock().unwrap_or_else(|e| e.into_inner());
        let matches = |dest: &Destination| dest.host == host && dest.port == port;
        if state.saving.values().any(matches) {
            return Err(revocation_busy());
        }
        state.cancel_matching(matches);
        match fs::remove_file(self.path(host, port)) {
            Ok(()) => fs::File::open(&self.directory)?
                .sync_all()
                .map_err(Into::into),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn verify(
        &self,
        seen: &SshHostKey,
        accepted: Option<&str>,
    ) -> Result<Option<SshConnectOutcome>> {
        let path = self.path(&seen.host, seen.port);
        if let Some(saved) = Self::read(&path)? {
            return Ok((saved != *seen).then(|| SshConnectOutcome::HostKeyChanged {
                algorithm: seen.algorithm.clone(),
                fingerprint_sha256: seen.fingerprint_sha256.clone(),
            }));
        }
        if accepted != Some(seen.fingerprint_sha256.as_str()) {
            return Ok(Some(SshConnectOutcome::HostKeyUnknown {
                algorithm: seen.algorithm.clone(),
                fingerprint_sha256: seen.fingerprint_sha256.clone(),
            }));
        }
        // Publish the fully written pin without overwriting any concurrently accepted key.
        // Plain rename (not hard_link): Android's SELinux policy denies link() for every
        // third-party app, even on its own private files, with EACCES (since Android M).
        // A rename is still atomic for the content that becomes visible under `path`; it
        // just can't refuse an overwrite the way a failed hard link can, so check first.
        if Self::read(&path)?.is_some() {
            return self.verify(seen, None);
        }
        let data = serde_json::to_vec(seen)?;
        let temp = self.directory.join(Uuid::new_v4().to_string());
        let result = (|| -> io::Result<()> {
            fs::create_dir_all(&self.directory)?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            match fs::rename(&temp, &path) {
                Ok(()) => fs::File::open(&self.directory)?.sync_all()?,
                Err(e) => return Err(e),
            }
            Ok(())
        })();
        let _ = fs::remove_file(&temp);
        result.map_err(|e| storage_io("Could not save the trusted SSH host key", e))?;
        self.verify(seen, None)
    }
}

struct HostVerifier {
    destination: Destination,
    known_hosts: KnownHosts,
    accepted: Option<String>,
    refusal: Arc<Mutex<Option<Result<SshConnectOutcome>>>>,
    verified: Option<SshHostKey>,
    stop: watch::Receiver<bool>,
    pin: Arc<Mutex<Option<SshHostKey>>>,
}

impl client::Handler for HostVerifier {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        if *self.stop.borrow() {
            return Ok(false);
        }
        let public = key.public_key();
        if key.certificate().is_some() || !check_strength(&public) {
            return Ok(false);
        }
        let seen = SshHostKey {
            host: self.destination.host.clone(),
            port: self.destination.port,
            algorithm: public.algorithm().as_str().into(),
            fingerprint_sha256: public.fingerprint(HashAlg::Sha256).to_string(),
        };
        let _state = self
            .known_hosts
            .security
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *self.stop.borrow() {
            return Ok(false);
        }
        if let Some(verified) = &self.verified {
            return Ok(*verified == seen
                && self
                    .known_hosts
                    .verify(&seen, None)
                    .is_ok_and(|r| r.is_none()));
        }
        match self
            .known_hosts
            .verify(&seen, self.accepted.take().as_deref())
        {
            Ok(None) => {
                *self.pin.lock().unwrap_or_else(|e| e.into_inner()) = Some(seen.clone());
                self.verified = Some(seen);
                Ok(true)
            }
            result => {
                *self.refusal.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(result.map(Option::unwrap));
                Ok(false)
            }
        }
    }

    // russh accepts several incoming channel types by default. Dropping the reply rejects them.
    async fn server_channel_open_session(
        &mut self,
        _: Channel<client::Msg>,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
    async fn server_channel_open_direct_tcpip(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: u32,
        _: &str,
        _: u32,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: u32,
        _: &str,
        _: u32,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
    async fn server_channel_open_agent_forward(
        &mut self,
        _: Channel<client::Msg>,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
    async fn server_channel_open_x11(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: u32,
        _: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        Ok(())
    }
}

fn config() -> client::Config {
    use russh::{cipher, kex, mac};
    client::Config {
        preferred: russh::Preferred {
            kex: Cow::Borrowed(&[
                kex::MLKEM768X25519_SHA256,
                kex::CURVE25519,
                kex::CURVE25519_PRE_RFC_8731,
                kex::ECDH_SHA2_NISTP256,
                kex::ECDH_SHA2_NISTP384,
                kex::DH_G16_SHA512,
                kex::DH_G14_SHA256,
                kex::EXTENSION_SUPPORT_AS_CLIENT,
                kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
            ]),
            key: Cow::Borrowed(&[
                Algorithm::Ed25519,
                Algorithm::Ecdsa {
                    curve: EcdsaCurve::NistP256,
                },
                Algorithm::Ecdsa {
                    curve: EcdsaCurve::NistP384,
                },
                Algorithm::Rsa {
                    hash: Some(HashAlg::Sha512),
                },
                Algorithm::Rsa {
                    hash: Some(HashAlg::Sha256),
                },
            ]),
            cipher: Cow::Borrowed(&[
                cipher::AES_256_GCM,
                cipher::AES_128_GCM,
                cipher::CHACHA20_POLY1305,
                cipher::AES_256_CTR,
                cipher::AES_128_CTR,
            ]),
            mac: Cow::Borrowed(&[mac::HMAC_SHA512_ETM, mac::HMAC_SHA256_ETM]),
            ..russh::Preferred::DEFAULT
        },
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        ..Default::default()
    }
}

pub(crate) async fn bounded<T>(method: &str, f: impl std::future::Future<Output = T>) -> Result<T> {
    tokio::time::timeout(OP_TIMEOUT, f)
        .await
        .map_err(|_| HermesError::Timeout {
            method: method.into(),
        })
}

struct SocketGuard {
    pump: tokio::task::AbortHandle,
    ended: watch::Receiver<bool>,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

pub(crate) struct Session {
    handle: client::Handle<HostVerifier>,
    socket: SocketGuard,
    pub(crate) preview: Mutex<crate::ssh_preview::PreviewState>,
    closed: AtomicBool,
    pending_previews: Arc<tokio::sync::Semaphore>,
}

impl Session {
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
            || self.handle.is_closed()
            || self.socket.ended.has_changed().is_err()
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.socket.pump.abort();
        self.preview
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retire_all();
    }

    pub fn ended(&self) -> watch::Receiver<bool> {
        self.socket.ended.clone()
    }
}

pub(crate) enum Login {
    Authenticated {
        session: Session,
        passphrase: Option<Zeroizing<String>>,
        save: bool,
    },
    NeedsAnswer(SshConnectOutcome),
    AuthRefused(String),
}

pub(crate) enum EstablishOutcome {
    Session(Arc<Session>),
    NeedsAnswer(SshConnectOutcome),
    AuthRefused(String),
}

async fn login(route: &Route, mut answers: SshAnswers) -> Result<Login> {
    let manager = &route.manager;
    let keys = &route.keys;
    let destination = &route.destination;
    let supplied = answers.passphrase.take().map(Zeroizing::new);
    let save = answers.save_passphrase && supplied.is_some();
    let store = manager.ssh_secret_store()?;
    let refusal = Arc::new(Mutex::new(None));
    let pin = Arc::new(Mutex::new(None));
    let verifier = HostVerifier {
        destination: destination.clone(),
        known_hosts: KnownHosts::new(manager),
        accepted: answers.accepted_fingerprint.take(),
        refusal: refusal.clone(),
        verified: None,
        stop: route.stop.subscribe(),
        pin: pin.clone(),
    };

    let deadline = tokio::time::Instant::now() + OP_TIMEOUT;
    let dial = tokio::net::TcpStream::connect((destination.host.as_str(), destination.port));
    let mut tcp = match tokio::time::timeout_at(deadline, dial).await {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) if e.kind() != io::ErrorKind::TimedOut => {
            return Err(failure(&format!(
                "Could not connect to the configured SSH host: {e}"
            )));
        }
        _ => {
            return Err(failure(
                "The SSH host did not answer the TCP connection in time.",
            ));
        }
    };
    // Own TCP independently of russh's spawned handshake so a dropped attempt closes it.
    let (stream, mut bridge) = tokio::io::duplex(64 * 1024);
    let (ended, rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let _ended = ended;
        let _ = tokio::io::copy_bidirectional(&mut bridge, &mut tcp).await;
    });
    let socket = SocketGuard {
        pump: task.abort_handle(),
        ended: rx,
    };
    let exchange = client::connect_stream(Arc::new(config()), stream, verifier);
    let connected = tokio::time::timeout_at(deadline, exchange)
        .await
        .map_err(|_| HermesError::Timeout {
            method: "SSH handshake".into(),
        })?;
    let mut handle = match connected {
        Ok(handle) => handle,
        Err(_) => match refusal.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(outcome) => return outcome.map(Login::NeedsAnswer),
            None => {
                return Err(failure(
                    "SSH key exchange failed or the host offers no allowed algorithms.",
                ))
            }
        },
    };

    let (decoded, passphrase) = keys
        .load(store.clone(), destination.key_id.clone(), supplied)
        .await?;
    let key = match decoded {
        Decoded::Key(key) => key,
        Decoded::NeedsPassphrase => {
            return Ok(Login::NeedsAnswer(SshConnectOutcome::PassphraseRequired {
                key_id: destination.key_id.clone(),
            }))
        }
        Decoded::WrongPassphrase => {
            return Ok(Login::NeedsAnswer(SshConnectOutcome::PassphraseIncorrect {
                key_id: destination.key_id.clone(),
            }))
        }
    };
    route.check_scope()?;
    let verified = pin
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| failure("SSH host verification did not finish."))?;
    if let Some(answer) = KnownHosts::new(manager).verify(&verified, None)? {
        return Ok(Login::NeedsAnswer(answer));
    }
    let auth = async {
        let hash = if key.algorithm().is_rsa() {
            match handle.best_supported_rsa_hash().await? {
                Some(Some(hash)) => Some(hash),
                // Older servers may omit server-sig-algs. Try SHA-256 only.
                None => Some(HashAlg::Sha256),
                Some(None) => return Ok(false),
            }
        } else {
            None
        };
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        handle
            .authenticate_publickey(destination.user.clone(), key)
            .await
            .map(|auth| auth.success())
    };
    if !bounded("SSH public-key authentication", auth)
        .await?
        .map_err(|_| failure("The SSH session ended during authentication."))?
    {
        // Surfaced to callers as a plain connection error (no gateway refusal prefix), while
        // `resolve_ssh` still marks it fatal so background reconnect does not loop forever.
        return Ok(Login::AuthRefused(
            "The SSH host did not accept this key. Add its public key to the user's ~/.ssh/authorized_keys on the host.".into(),
        ));
    }
    Ok(Login::Authenticated {
        session: Session {
            handle,
            socket,
            preview: Mutex::default(),
            closed: AtomicBool::new(false),
            pending_previews: Arc::new(tokio::sync::Semaphore::new(32)),
        },
        passphrase,
        save,
    })
}

type ChannelStream = russh::ChannelStream<client::Msg>;

impl Session {
    async fn open_channel(
        &self,
        method: &str,
        open: impl std::future::Future<Output = std::result::Result<Channel<client::Msg>, russh::Error>>,
    ) -> Result<ChannelStream> {
        if self.is_closed() {
            return Err(HermesError::NotConnected);
        }
        struct PendingOpen<'a>(Option<&'a Session>);
        impl Drop for PendingOpen<'_> {
            fn drop(&mut self) {
                if let Some(session) = self.0 {
                    session.close();
                }
            }
        }
        // A cancelled channel-open has no Channel handle to close. Drop the session so a late
        // confirmation cannot leave it alive. Completed channel streams close on drop in russh.
        let mut pending = PendingOpen(Some(self));
        let channel = bounded(method, open).await?;
        pending.0 = None;
        channel
            .map(Channel::into_stream)
            .map_err(|_| failure("The SSH host refused the requested channel."))
    }

    pub async fn open_preview_channel(self: &Arc<Self>, port: u16) -> Result<ChannelStream> {
        // Keep the confirmation receiver alive when the preview lease is dropped. Limit pending
        // work across all previews, including opens whose callers have already gone away.
        let permit = self
            .pending_previews
            .clone()
            .try_acquire_owned()
            .map_err(|_| failure("Too many SSH preview channels are opening."))?;
        let session = self.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _permit = permit;
            let opened = session.open_loopback("127.0.0.1", port).await;
            // ChannelStream closes on drop. If the peer never confirms before the SSH
            // operation deadline, open_loopback retires the transport to bound cleanup.
            let _ = send.send(opened);
        });
        receive.await.map_err(|_| HermesError::NotConnected)?
    }

    pub async fn open_control(&self, path: &str) -> Result<ChannelStream> {
        self.open_channel(
            "SSH control channel",
            self.handle.channel_open_direct_streamlocal(path),
        )
        .await
    }

    pub async fn open_loopback(&self, host: &str, port: u16) -> Result<ChannelStream> {
        if port == 0
            || !host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return Err(invalid(
                "SSH channels may only reach a remote loopback port.",
            ));
        }
        self.open_channel(
            "SSH loopback channel",
            self.handle
                .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0),
        )
        .await
    }

    pub async fn discover(&self) -> Result<crate::RemoteHermes> {
        use russh::ChannelMsg;
        const MAX_DISCOVERY_BYTES: usize = 16 * 1024;
        let exchange = async {
            let mut chan = self.handle.channel_open_session().await?;
            chan.exec(true, "sh -s").await?;
            chan.data_bytes(crate::ssh::built_in_discovery_script())
                .await?;
            chan.eof().await?;
            let mut output = Vec::new();
            let mut stderr_bytes = 0;
            let mut exit = None;
            let mut accepted = false;
            while let Some(msg) = chan.wait().await {
                match msg {
                    ChannelMsg::Success => accepted = true,
                    ChannelMsg::Failure => break,
                    ChannelMsg::Data { data } => {
                        if output.len() + stderr_bytes + data.len() > MAX_DISCOVERY_BYTES {
                            let _ = chan.close().await;
                            return Ok(Err(failure("SSH discovery exceeded the output limit.")));
                        }
                        output.extend_from_slice(&data);
                    }
                    ChannelMsg::ExtendedData { data, .. } => {
                        stderr_bytes += data.len();
                        if output.len() + stderr_bytes > MAX_DISCOVERY_BYTES {
                            let _ = chan.close().await;
                            return Ok(Err(failure("SSH discovery exceeded the output limit.")));
                        }
                    }
                    ChannelMsg::ExitStatus { exit_status } => exit = Some(exit_status),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            let _ = chan.close().await;
            if !accepted || exit != Some(0) {
                return Ok(Err(failure("The SSH host could not run Hermes discovery.")));
            }
            let result = String::from_utf8(output)
                .map_err(|_| failure("SSH discovery returned invalid text."))
                .and_then(parse_discovery);
            Ok::<_, russh::Error>(result)
        };
        let result = bounded("SSH discovery", exchange).await;
        if result.is_err() {
            // The exec channel may be awaiting an open confirmation. Retiring the SSH session
            // also closes it if the peer eventually answers.
            self.close();
        }
        result?.map_err(|_| failure("The SSH discovery channel ended unexpectedly."))?
    }
}

fn parse_discovery(output: String) -> Result<crate::RemoteHermes> {
    let valid_path = |path: &str| path.starts_with('/') && !path.chars().any(char::is_control);
    let lines: Vec<_> = output.lines().map(str::trim).collect();
    for key in ["home=", "socket="] {
        let mut paths = lines.iter().filter_map(|line| line.strip_prefix(key));
        if paths.next().is_some_and(|p| !valid_path(p)) || paths.next().is_some() {
            return Err(failure(
                "SSH discovery returned an unusable Hermes home or control socket.",
            ));
        }
    }
    if lines.contains(&"error=unusable-control") {
        return Err(failure(
            "SSH discovery returned an unusable Hermes control socket.",
        ));
    }
    if lines.iter().any(|line| line.starts_with("error=")) {
        return Err(failure("Could not find the Hermes home on the SSH host."));
    }
    crate::ssh::parse_remote_discovery(output)
}

/// A connection's replay and attachments belong to one SSH destination and interactive profile.
#[derive(PartialEq, Eq)]
pub(crate) struct Scope {
    destination: Destination,
    endpoint: String,
    remote_port: u16,
    pinned_ca: Option<String>,
    credential_kind: String,
    profile: Option<String>,
}

impl Scope {
    pub fn new(gateway: &GatewayConfig, profile: Option<String>) -> Result<Self> {
        Ok(Self {
            destination: Destination::from_gateway(gateway)?,
            endpoint: gateway.endpoint.clone(),
            remote_port: gateway.remote_port(),
            pinned_ca: gateway.pinned_ca_pem.clone(),
            credential_kind: gateway.credential_kind.clone(),
            profile,
        })
    }
}

pub(crate) struct Route {
    pub destination: Destination,
    pub profile: Option<String>,
    gateway_id: String,
    scope: Arc<Scope>,
    manager: Arc<MultiGatewayManager>,
    keys: Arc<SshKeys>,
    stop: watch::Sender<bool>,
    session: Mutex<Option<Arc<Session>>>,
    login_lock: tokio::sync::Mutex<()>,
    /// A sibling's route: the SSH session comes from it, and is never logged in or closed here.
    parent: Option<Weak<Route>>,
}

impl Route {
    pub fn new(
        gateway_id: String,
        manager: Arc<MultiGatewayManager>,
        keys: Arc<SshKeys>,
        scope: Arc<Scope>,
    ) -> Result<Arc<Self>> {
        Self::build(gateway_id, manager, keys, scope, None)
    }

    /// The route of a socket bound to `profile` beside this route's: its own scope and stop, on
    /// this route's SSH session. Closing the sibling (its socket disconnecting) leaves the shared
    /// session to this route; once this route stops, the sibling cannot reach the host either.
    pub fn sibling(self: &Arc<Self>, profile: &str) -> Result<Arc<Self>> {
        let gateway = self.manager.gateway_without_credentials(&self.gateway_id).ok_or(HermesError::NotConnected)?;
        let scope = Arc::new(Scope::new(&gateway, Some(profile.to_owned()))?);
        Self::build(self.gateway_id.clone(), self.manager.clone(), self.keys.clone(), scope, Some(Arc::downgrade(self)))
    }

    fn build(
        gateway_id: String,
        manager: Arc<MultiGatewayManager>,
        keys: Arc<SshKeys>,
        scope: Arc<Scope>,
        parent: Option<Weak<Route>>,
    ) -> Result<Arc<Self>> {
        let mut changes = manager.registry_changes();
        let route = Arc::new(Self {
            destination: scope.destination.clone(),
            profile: scope.profile.clone(),
            gateway_id,
            scope,
            manager,
            keys,
            stop: watch::channel(false).0,
            session: Mutex::new(None),
            login_lock: tokio::sync::Mutex::new(()),
            parent,
        });
        let weak = Arc::downgrade(&route);
        {
            let mut state = route
                .manager
                .ssh_security
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.revoked_keys.contains(&route.destination.key_id) {
                return Err(storage("The configured SSH key has been deleted."));
            }
            state.routes.retain(|route| route.strong_count() != 0);
            state.routes.push(weak.clone());
        }
        let mut stop = route.stop.subscribe();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => return,
                    changed = changes.changed() => {
                        if changed.is_err() { return; }
                        let Some(route) = weak.upgrade() else { return };
                        if route.check_scope().is_err() { return; }
                    }
                }
            }
        });
        Ok(route)
    }

    pub fn cancel(&self) {
        self.stop.send_replace(true);
        if let Some(session) = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            session.close();
        }
    }

    pub async fn cancelled(&self) {
        let mut rx = self.stop.subscribe();
        let _ = rx.wait_for(|cancelled| *cancelled).await;
    }

    fn ticket_marker(&self) -> PathBuf {
        let digest = ring::digest::digest(&ring::digest::SHA256, self.gateway_id.as_bytes());
        let name: String = digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.manager
            .config_dir()
            .join("ssh-ticket-required")
            .join(name)
    }

    /// The observed mode belongs to the gateway ID, across reconnects, profile changes and
    /// registry reopen. Write it before relying on a ticket.
    pub fn require_ticket_auth(&self) -> Result<()> {
        let path = self.ticket_marker();
        let directory = path.parent().expect("ticket marker directory");
        let record_failure = |e| storage_io("Could not record the SSH ticket requirement", e);
        fs::create_dir_all(directory).map_err(record_failure)?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => {
                file.sync_all().map_err(record_failure)?;
                fs::File::open(directory)
                    .and_then(|dir| dir.sync_all())
                    .map_err(record_failure)?;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(record_failure(error)),
        }
        Ok(())
    }

    pub fn check_dashboard_auth(&self) -> Result<()> {
        if self.profile.is_some()
            || self
                .ticket_marker()
                .try_exists()
                .map_err(|e| storage_io("Could not check the SSH ticket requirement", e))?
        {
            return Err(failure(
                "Waiting for the gateway control socket required for SSH ticket authentication.",
            ));
        }
        Ok(())
    }

    pub fn check_scope(&self) -> Result<()> {
        if *self.stop.borrow() {
            return Err(HermesError::NotConnected);
        }
        if self
            .manager
            .gateway_without_credentials(&self.gateway_id)
            .and_then(|current| Scope::new(&current, self.profile.clone()).ok())
            .is_some_and(|current| current == *self.scope)
        {
            Ok(())
        } else {
            self.cancel();
            Err(invalid(
                "The configured SSH gateway changed. Reconnect to apply its settings.",
            ))
        }
    }

    fn publish_session(
        &self,
        session: Session,
        passphrase: Option<Zeroizing<String>>,
        save: bool,
    ) -> Result<Arc<Session>> {
        self.check_scope()?;
        let key = &self.destination.key_id;
        let _saving = if let Some(passphrase) = passphrase.as_ref().filter(|_| save) {
            {
                let mut state = self
                    .manager
                    .ssh_security
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if *self.stop.borrow() || state.revoked_keys.contains(key) {
                    return Err(HermesError::NotConnected);
                }
                if state.saving.contains_key(key) {
                    return Err(revocation_busy());
                }
                state.saving.insert(key.clone(), self.destination.clone());
            }
            let saving = SavingPassphrase {
                manager: &self.manager,
                key,
            };
            self.manager
                .ssh_secret_store()?
                .write(passphrase_name(key), passphrase.as_bytes().to_vec())
                .map_err(|_| storage("Could not save the SSH passphrase."))?;
            Some(saving)
        } else {
            None
        };

        // Publication and remembering the passphrase are atomic with revocation. Route
        // cancellation also takes the session slot, including ordinary user disconnect.
        let state = self
            .manager
            .ssh_security
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut slot = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if *self.stop.borrow() || state.revoked_keys.contains(key) {
            return Err(HermesError::NotConnected);
        }
        if let Some(passphrase) = passphrase {
            self.keys.remember(key.clone(), passphrase);
        }
        let session = Arc::new(session);
        *slot = Some(session.clone());
        Ok(session)
    }

    /// The first caller may supply answers. Subsequent dials only use stored pins and key material.
    pub async fn establish(&self, answers: SshAnswers) -> Result<EstablishOutcome> {
        let work = async {
            if let Some(parent) = &self.parent {
                self.check_scope()?;
                let parent = parent.upgrade().ok_or(HermesError::NotConnected)?;
                // The owner's route logs in (or not) with its own answers; a sibling never prompts.
                return match Box::pin(parent.establish(SshAnswers::default())).await? {
                    EstablishOutcome::Session(session) => Ok(EstablishOutcome::Session(session)),
                    _ => Err(HermesError::NotConnected),
                };
            }
            let _latch = self.login_lock.lock().await;
            self.check_scope()?;
            if let Some(session) = self
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .filter(|s| !s.is_closed())
            {
                return Ok(EstablishOutcome::Session(session.clone()));
            }
            match login(self, answers).await? {
                Login::NeedsAnswer(outcome) => Ok(EstablishOutcome::NeedsAnswer(outcome)),
                Login::AuthRefused(message) => Ok(EstablishOutcome::AuthRefused(message)),
                Login::Authenticated {
                    session,
                    passphrase,
                    save,
                } => self
                    .publish_session(session, passphrase, save)
                    .map(EstablishOutcome::Session),
            }
        };
        tokio::select! {
            biased;
            _ = self.cancelled() => Err(HermesError::NotConnected),
            result = work => result,
        }
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub route: Arc<Route>,
    pub session: Arc<Session>,
    pub control: Option<crate::gateway_control::ControlSocket>,
    pub origin: url::Url,
    pub instance_id: Option<String>,
}

impl Endpoint {
    pub async fn open(&self) -> Result<crate::tls::BoxedStream> {
        self.route.check_scope()?;
        if self.control.is_none() {
            self.route.check_dashboard_auth()?;
        }
        let host = self
            .origin
            .host_str()
            .ok_or_else(|| invalid("The SSH gateway has no API address."))?
            .trim_matches(['[', ']']);
        let port = self
            .origin
            .port_or_known_default()
            .ok_or_else(|| invalid("The SSH gateway has no API port."))?;
        Ok(Box::new(self.session.open_loopback(host, port).await?))
    }
}
