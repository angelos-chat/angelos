//! Runtime Keychain mode selection, query construction, and per-mode storage policy (N7).
//!
//! Pure and GPUI/macOS-free so `portable/` tests:
//! - runtime entitlement mode selection (`decide_mode`),
//! - exact `SecItem*` query and write flags (`kSecUseDataProtectionKeychain` explicitly `true` or
//!   `false`, `kSecAttrAccessGroup` on every Data Protection query and omitted on login,
//!   `kSecAttrSynchronizable = false`, and `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` on
//!   writes),
//! - strict store isolation: entitled builds use ONLY the Data Protection Keychain (write =
//!   add/update then read back; read = DP only; delete = DP only; zero login Keychain calls;
//!   fail-closed with a clear error on any DP failure), and unentitled dev builds use ONLY the
//!   login Keychain (zero Data Protection calls),
//! against a fake Keychain backend modeling Apple's `SecItemCategorizeQuery` / `SecItemAdd` /
//! `SecItemDelete` / `SecItemMergeResults` dispatch rules on any host.

use hermes_core::SecretStoreError;
use zeroize::Zeroizing;

/// `errSecParam`.
pub const PARAM: i32 = -50;
/// `errSecNoSuchKeychain`.
pub const NO_SUCH_KEYCHAIN: i32 = -25294;
/// `errSecDuplicateItem`.
pub const DUPLICATE_ITEM: i32 = -25299;
/// `errSecItemNotFound`.
pub const NOT_FOUND: i32 = -25300;
/// `errSecMissingEntitlement`.
#[cfg(test)]
pub const MISSING_ENTITLEMENT: i32 = -34018;

/// Explicit file-based keychain target for dev-mode macOS Keychain calls (Apple TN3137).
///
/// Setting `kSecUseDataProtectionKeychain = false` alone selects the file-based keychain
/// subsystem, where `SecItemAdd` defaults to the user's configured default keychain and
/// `SecItemCopyMatching` / `SecItemUpdate` / `SecItemDelete` search the entire search list.
/// Targeting `LoginKeychain` pins additions via `kSecUseKeychain` and lookup/update/delete
/// queries via `kSecMatchSearchList` strictly to `login.keychain-db`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKeychainTarget {
    LoginKeychain,
}

/// Result of inspecting one process entitlement at runtime via `SecTaskCopyValueForEntitlement`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntitlementQuery<T> {
    /// Entitlement key is present and parsed to `T`.
    Present(T),
    /// Entitlement key is absent (NULL return with NULL CFError).
    Absent,
    /// Entitlement key is present with an unexpected Core Foundation type or invalid element.
    Malformed(String),
    /// `SecTaskCreateFromSelf` or `SecTaskCopyValueForEntitlement` reported an error.
    Error(String),
}

/// Entitlements inspected from the running process at runtime (never a compile-time flag).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessEntitlements {
    pub keychain_access_groups: EntitlementQuery<Vec<String>>,
    pub application_identifier: EntitlementQuery<String>,
}

/// Runtime Keychain mode decided strictly from the entitlements present on the running process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeychainMode {
    /// Provisioned build: MUST store P2P keys ONLY in the Data Protection Keychain with
    /// `access_group`, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, and
    /// `kSecAttrSynchronizable = false`. Never queries the login Keychain and fails closed with a
    /// clear error on any Data Protection failure.
    DataProtection { access_group: String },
    /// Unprovisioned / unsigned / ad-hoc / local dev build (neither `keychain-access-groups`
    /// nor `com.apple.application-identifier` is present): dev-build mode using ONLY the
    /// file-based login Keychain (never touches Data Protection) and logging clearly that this is
    /// a dev-build mode.
    LoginFallback,
    /// Entitlement lookup failed or an entitlement was present but empty/malformed: fail closed.
    Misconfigured(String),
}

/// Decides at runtime whether this process must enforce the Data Protection Keychain (fail-closed)
/// or is an unprovisioned dev/ad-hoc build using dev-build login Keychain mode.
pub fn decide_mode(entitlements: &ProcessEntitlements) -> KeychainMode {
    let app_id_hint = match &entitlements.application_identifier {
        EntitlementQuery::Present(id) => {
            let trimmed = id.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        _ => None,
    };

    match &entitlements.keychain_access_groups {
        EntitlementQuery::Present(groups) => {
            let non_empty: Vec<&str> = groups
                .iter()
                .map(|g| g.trim())
                .filter(|g| !g.is_empty())
                .collect();
            if non_empty.is_empty() {
                return KeychainMode::Misconfigured(
                    "keychain-access-groups entitlement is present but empty".into(),
                );
            }
            let chosen = app_id_hint
                .and_then(|id| non_empty.iter().copied().find(|g| *g == id))
                .unwrap_or(non_empty[0]);
            KeychainMode::DataProtection {
                access_group: chosen.to_owned(),
            }
        }
        EntitlementQuery::Malformed(msg) => KeychainMode::Misconfigured(format!(
            "keychain-access-groups entitlement is malformed ({msg})"
        )),
        EntitlementQuery::Error(msg) => KeychainMode::Misconfigured(format!(
            "could not inspect keychain-access-groups entitlement ({msg})"
        )),
        EntitlementQuery::Absent => match &entitlements.application_identifier {
            EntitlementQuery::Present(id) => {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    KeychainMode::Misconfigured(
                        "com.apple.application-identifier entitlement is present but empty".into(),
                    )
                } else {
                    KeychainMode::DataProtection {
                        access_group: trimmed.to_owned(),
                    }
                }
            }
            EntitlementQuery::Malformed(msg) => KeychainMode::Misconfigured(format!(
                "com.apple.application-identifier entitlement is malformed ({msg})"
            )),
            EntitlementQuery::Error(msg) => KeychainMode::Misconfigured(format!(
                "could not inspect com.apple.application-identifier entitlement ({msg})"
            )),
            EntitlementQuery::Absent => KeychainMode::LoginFallback,
        },
    }
}

/// Exact low-level lookup dictionary passed to macOS `SecItemCopyMatching` / `SecItemAdd` /
/// `SecItemUpdate` / `SecItemDelete`.
///
/// `SystemKeychain` translates each field directly to its corresponding `CFDictionary` key without
/// extra routing conditionals, so portable tests exercise the exact flags Apple's
/// `SecItemCategorizeQuery` sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecItemQuery {
    pub account: String,
    /// `kSecUseDataProtectionKeychain`:
    /// - `Some(true)` targets ONLY the Data Protection Keychain (`can_target_ios = true`,
    ///   `can_target_osx = false`).
    /// - `Some(false)` targets ONLY the file-based login Keychain (`can_target_ios = false`,
    ///   `can_target_osx = true`); Apple's bridge strips the key before calling `_osx`.
    /// - `None` is ambiguous: Apple's `SecItemCategorizeQuery` permits BOTH stores, so on
    ///   entitled builds `SecItemDelete` deletes from Data Protection as well.
    pub use_data_protection: Option<bool>,
    /// `kSecAttrAccessGroup` (always set on Data Protection queries; omitted on Login queries).
    pub access_group: Option<String>,
    /// `kSecAttrSynchronizable` (`Some(false)` on both Data Protection and Login queries).
    pub synchronizable: Option<bool>,
    /// File-based keychain target (`Some(LoginKeychain)` on Login queries so `SecItemAdd` sets
    /// `kSecUseKeychain` and lookup/update/delete set `kSecMatchSearchList = [login.keychain-db]`;
    /// always `None` on Data Protection queries).
    pub file_keychain: Option<FileKeychainTarget>,
}

impl SecItemQuery {
    /// Query targeting ONLY the macOS Data Protection Keychain in `access_group`.
    pub fn data_protection(account: &str, access_group: &str) -> Self {
        Self {
            account: account.to_owned(),
            use_data_protection: Some(true),
            access_group: Some(access_group.to_owned()),
            synchronizable: Some(false),
            file_keychain: None,
        }
    }

    /// Query targeting ONLY the file-based login Keychain (`login.keychain-db`): sets
    /// `kSecUseDataProtectionKeychain = false`, non-synchronizable, and pins add/lookup/update/delete
    /// specifically to `login.keychain-db` (`kSecUseKeychain` / `kSecMatchSearchList`).
    pub fn login(account: &str) -> Self {
        Self {
            account: account.to_owned(),
            use_data_protection: Some(false),
            access_group: None,
            synchronizable: Some(false),
            file_keychain: Some(FileKeychainTarget::LoginKeychain),
        }
    }
}

/// `kSecAttrAccessible` class for Keychain writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecItemAccessible {
    AfterFirstUnlockThisDeviceOnly,
}

/// Exact attributes for a Keychain add/update operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecItemWrite {
    pub query: SecItemQuery,
    /// `kSecAttrAccessible` (always passed on writes; enforced on Data Protection, stripped and
    /// ignored by macOS on the file-based login Keychain).
    pub accessible: Option<SecItemAccessible>,
}

impl SecItemWrite {
    pub fn data_protection(account: &str, access_group: &str) -> Self {
        Self {
            query: SecItemQuery::data_protection(account, access_group),
            accessible: Some(SecItemAccessible::AfterFirstUnlockThisDeviceOnly),
        }
    }

    pub fn login(account: &str) -> Self {
        Self {
            query: SecItemQuery::login(account),
            accessible: Some(SecItemAccessible::AfterFirstUnlockThisDeviceOnly),
        }
    }
}

pub trait KeychainBackend {
    fn read_item(&self, query: &SecItemQuery) -> Result<Option<Zeroizing<Vec<u8>>>, i32>;
    fn write_item(&self, spec: &SecItemWrite, value: &[u8]) -> Result<(), i32>;
    fn delete_item(&self, query: &SecItemQuery) -> Result<(), i32>;
}

pub fn read_with(
    backend: &impl KeychainBackend,
    mode: &KeychainMode,
    name: &str,
    describe: impl Fn(i32) -> String,
) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
    match mode {
        KeychainMode::Misconfigured(reason) => Err(SecretStoreError::Unreadable {
            message: format!(
                "Angelos cannot access the Data Protection Keychain ({reason})."
            ),
        }),
        KeychainMode::LoginFallback => backend
            .read_item(&SecItemQuery::login(name))
            .map_err(|code| SecretStoreError::Unreadable {
                message: format!(
                    "The login Keychain did not give Angelos this gateway's credential ({}).",
                    describe(code)
                ),
            }),
        KeychainMode::DataProtection { access_group } => {
            let dp = SecItemQuery::data_protection(name, access_group);
            // Fail closed: entitled builds query ONLY the Data Protection Keychain and never
            // fall back to or query the file-based login Keychain.
            backend
                .read_item(&dp)
                .map_err(|code| SecretStoreError::Unreadable {
                    message: format!(
                        "The Data Protection Keychain did not give Angelos this gateway's credential ({}).",
                        describe(code)
                    ),
                })
        }
    }
}

pub fn write_with(
    backend: &impl KeychainBackend,
    mode: &KeychainMode,
    name: &str,
    value: &[u8],
    describe: impl Fn(i32) -> String,
) -> Result<(), SecretStoreError> {
    match mode {
        KeychainMode::Misconfigured(reason) => Err(SecretStoreError::Failed {
            message: format!(
                "Angelos cannot save this gateway's credential in the Data Protection Keychain ({reason})."
            ),
        }),
        KeychainMode::LoginFallback => {
            let spec = SecItemWrite::login(name);
            // Explicitly target only the file-based login Keychain (`kSecUseDataProtectionKeychain
            // = false`, `kSecAttrSynchronizable = false`). `kSecAttrAccessible` is passed on
            // writes and silently stripped/ignored by macOS's `SecItemCopyTranslatedAttributes`
            // on the file-based login path.
            backend
                .write_item(&spec, value)
                .map_err(|code| SecretStoreError::Failed {
                    message: format!(
                        "Angelos could not save this gateway's credential in the login Keychain ({}).",
                        describe(code)
                    ),
                })?;
            let read_back = backend
                .read_item(&spec.query)
                .map_err(|code| SecretStoreError::Failed {
                    message: format!(
                        "Angelos could not verify the saved gateway credential in the login Keychain ({}).",
                        describe(code)
                    ),
                })?;
            if read_back.as_deref().map(Vec::as_slice) != Some(value) {
                return Err(SecretStoreError::Failed {
                    message: "Angelos could not verify the saved gateway credential in the login Keychain (read-back mismatch).".into(),
                });
            }
            Ok(())
        }
        KeychainMode::DataProtection { access_group } => {
            let dp = SecItemWrite::data_protection(name, access_group);
            // Fail closed on any error — never write to or query the login Keychain in an
            // entitled build. Add/update in Data Protection, then read back to verify.
            backend
                .write_item(&dp, value)
                .map_err(|code| SecretStoreError::Failed {
                    message: format!(
                        "Angelos could not save this gateway's credential in the Data Protection Keychain ({}).",
                        describe(code)
                    ),
                })?;
            let read_back = backend
                .read_item(&dp.query)
                .map_err(|code| SecretStoreError::Failed {
                    message: format!(
                        "Angelos could not verify the saved gateway credential in the Data Protection Keychain ({}).",
                        describe(code)
                    ),
                })?;
            if read_back.as_deref().map(Vec::as_slice) != Some(value) {
                return Err(SecretStoreError::Failed {
                    message: "Angelos could not verify the saved gateway credential in the Data Protection Keychain (read-back mismatch).".into(),
                });
            }
            Ok(())
        }
    }
}

pub fn delete_with(
    backend: &impl KeychainBackend,
    mode: &KeychainMode,
    name: &str,
    describe: impl Fn(i32) -> String,
) -> Result<(), SecretStoreError> {
    match mode {
        KeychainMode::Misconfigured(reason) => Err(SecretStoreError::Failed {
            message: format!(
                "Angelos cannot delete this gateway's credential from the Data Protection Keychain ({reason})."
            ),
        }),
        KeychainMode::LoginFallback => match backend.delete_item(&SecItemQuery::login(name)) {
            Ok(()) | Err(NOT_FOUND) => Ok(()),
            Err(code) => Err(SecretStoreError::Failed {
                message: format!(
                    "Angelos could not delete this gateway's credential from the login Keychain ({}).",
                    describe(code)
                ),
            }),
        },
        KeychainMode::DataProtection { access_group } => {
            let dp = SecItemQuery::data_protection(name, access_group);
            match backend.delete_item(&dp) {
                Ok(()) | Err(NOT_FOUND) => Ok(()),
                Err(code) => Err(SecretStoreError::Failed {
                    message: format!(
                        "Angelos could not delete this gateway's credential from the Data Protection Keychain ({}).",
                        describe(code)
                    ),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    const GROUP: &str = "AS64UWLBLD.tech.route.macos.angelos";
    const OTHER_GROUP: &str = "AS64UWLBLD.shared.group";

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct StoredDpItem {
        bytes: Vec<u8>,
        accessible: Option<SecItemAccessible>,
        synchronizable: Option<bool>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Op {
        Read {
            query: SecItemQuery,
            hit_dp: bool,
            hit_login: bool,
        },
        Write {
            spec: SecItemWrite,
            hit_dp: bool,
            hit_login: bool,
        },
        Delete {
            query: SecItemQuery,
            hit_dp: bool,
            hit_login: bool,
        },
    }

    impl Op {
        fn hit_dp(&self) -> bool {
            match self {
                Op::Read { hit_dp, .. } | Op::Write { hit_dp, .. } | Op::Delete { hit_dp, .. } => {
                    *hit_dp
                }
            }
        }

        fn hit_login(&self) -> bool {
            match self {
                Op::Read { hit_login, .. }
                | Op::Write { hit_login, .. }
                | Op::Delete { hit_login, .. } => *hit_login,
            }
        }
    }

    /// Fake macOS Keychain modeling Apple's `SecItemCategorizeQuery`, `SecItemCopyMatching`,
    /// `SecItemAdd`, `SecItemDelete`, and `SecItemMergeResults` (`SecItem.cpp`).
    ///
    /// Critically:
    /// - A query with `use_data_protection: None` hits BOTH Data Protection and Login stores
    ///   (unless `synchronizable == Some(true)` which disables Login; `Some(false)` does NOT
    ///   disable Data Protection).
    /// - A Data Protection query with `access_group: None` matches ALL `entitled_groups`.
    /// - On an unentitled process (`entitled_groups.is_empty()`), Data Protection returns
    ///   `MISSING_ENTITLEMENT` (`-34018`), which `SecItemMergeResults` ignores when Login was
    ///   also targeted.
    #[derive(Default)]
    struct FakeAppleKeychain {
        entitled_groups: Vec<String>,
        dp: RefCell<HashMap<(String, String), StoredDpItem>>,
        /// Items in `login.keychain-db`.
        login: RefCell<HashMap<String, Vec<u8>>>,
        /// Optional custom default file-based keychain name (simulating a user whose default
        /// keychain is not `login.keychain-db`).
        default_file_keychain: RefCell<Option<String>>,
        /// Other file-based keychains present in the user's keychain search list (ordered
        /// deterministically by name), used to model TN3137 search-list and default-keychain rules.
        other_file_keychains: RefCell<HashMap<String, HashMap<String, Vec<u8>>>>,
        dp_read_error: RefCell<Option<i32>>,
        /// Optional override for Data Protection reads (e.g. simulating read-back failure/mismatch).
        dp_read_override: RefCell<Option<Result<Option<Vec<u8>>, i32>>>,
        dp_write_error: RefCell<Option<i32>>,
        dp_delete_error: RefCell<Option<i32>>,
        login_read_error: RefCell<Option<i32>>,
        login_write_error: RefCell<Option<i32>>,
        login_delete_error: RefCell<Option<i32>>,
        ops: RefCell<Vec<Op>>,
    }

    impl FakeAppleKeychain {
        fn entitled(groups: &[&str]) -> Self {
            Self {
                entitled_groups: groups.iter().map(|g| (*g).to_owned()).collect(),
                ..Default::default()
            }
        }

        fn unentitled() -> Self {
            Self::default()
        }

        /// Models `SecItemCategorizeQuery` (`SecItem.cpp:4095-4202`).
        fn categorize(query: &SecItemQuery) -> (bool, bool) {
            match query.use_data_protection {
                Some(true) => (true, false),
                Some(false) => (false, true),
                None => {
                    let can_target_osx = query.synchronizable != Some(true);
                    (true, can_target_osx)
                }
            }
        }

        /// Resolves which Data Protection access groups a query is permitted to touch.
        fn dp_matching_groups(&self, query_group: Option<&str>) -> Result<Vec<String>, i32> {
            if self.entitled_groups.is_empty() {
                return Err(MISSING_ENTITLEMENT);
            }
            match query_group {
                Some(g) => {
                    if self.entitled_groups.iter().any(|eg| eg == g) {
                        Ok(vec![g.to_owned()])
                    } else {
                        Err(MISSING_ENTITLEMENT)
                    }
                }
                None => Ok(self.entitled_groups.clone()),
            }
        }

        fn dp_bytes(&self, group: &str, account: &str) -> Option<Vec<u8>> {
            self.dp
                .borrow()
                .get(&(group.to_owned(), account.to_owned()))
                .map(|item| item.bytes.clone())
        }

        fn dp_item(&self, group: &str, account: &str) -> Option<StoredDpItem> {
            self.dp
                .borrow()
                .get(&(group.to_owned(), account.to_owned()))
                .cloned()
        }
    }

    impl KeychainBackend for FakeAppleKeychain {
        fn read_item(&self, query: &SecItemQuery) -> Result<Option<Zeroizing<Vec<u8>>>, i32> {
            let (mut can_dp, can_login) = Self::categorize(query);
            self.ops.borrow_mut().push(Op::Read {
                query: query.clone(),
                hit_dp: can_dp,
                hit_login: can_login,
            });

            let dp_res: Result<Option<Zeroizing<Vec<u8>>>, i32> = if can_dp {
                if let Some(err) = *self.dp_read_error.borrow() {
                    Err(err)
                } else {
                    match self.dp_matching_groups(query.access_group.as_deref()) {
                        Err(err) => Err(err),
                        Ok(groups) => {
                            if let Some(over) = self.dp_read_override.borrow().clone() {
                                over.map(|opt| opt.map(Zeroizing::new))
                            } else {
                                let dp = self.dp.borrow();
                                let found = groups.iter().find_map(|g| {
                                    dp.get(&(g.clone(), query.account.clone()))
                                        .map(|item| Zeroizing::new(item.bytes.clone()))
                                });
                                Ok(found)
                            }
                        }
                    }
                }
            } else {
                Ok(None)
            };

            let login_res: Result<Option<Zeroizing<Vec<u8>>>, i32> = if can_login {
                if let Some(err) = *self.login_read_error.borrow() {
                    Err(err)
                } else if query.file_keychain == Some(FileKeychainTarget::LoginKeychain) {
                    // Explicit `kSecMatchSearchList = [login.keychain-db]`: search ONLY login.
                    Ok(self
                        .login
                        .borrow()
                        .get(&query.account)
                        .cloned()
                        .map(Zeroizing::new))
                } else {
                    // Unconstrained file-based lookup searches the user's configured default
                    // keychain and full search list (TN3137).
                    let from_default = self.default_file_keychain.borrow().as_ref().and_then(
                        |default_name| {
                            self.other_file_keychains
                                .borrow()
                                .get(default_name)
                                .and_then(|kc| kc.get(&query.account).cloned())
                        },
                    );
                    let found = from_default
                        .or_else(|| self.login.borrow().get(&query.account).cloned())
                        .or_else(|| {
                            let others = self.other_file_keychains.borrow();
                            let mut names: Vec<&String> = others.keys().collect();
                            names.sort();
                            names
                                .into_iter()
                                .find_map(|name| others[name].get(&query.account).cloned())
                        });
                    Ok(found.map(Zeroizing::new))
                }
            } else {
                Ok(None)
            };

            // Model `SecItemMergeResults` (`SecItem.cpp:4889-4947`).
            if can_dp && can_login && dp_res == Err(MISSING_ENTITLEMENT) {
                can_dp = false;
            }
            match (can_dp, can_login) {
                (true, true) => match dp_res {
                    Ok(Some(bytes)) => Ok(Some(bytes)),
                    _ => login_res,
                },
                (true, false) => dp_res,
                (false, true) => login_res,
                (false, false) => Err(PARAM),
            }
        }

        fn write_item(&self, spec: &SecItemWrite, value: &[u8]) -> Result<(), i32> {
            let (can_dp, can_login) = Self::categorize(&spec.query);
            // Model `SecItemAdd` (`SecItem.cpp:5026`): if `can_target_osx`, prefers Login;
            // only routes to Data Protection when `!can_target_osx`.
            let write_dp = can_dp && !can_login;
            let write_login = can_login;
            self.ops.borrow_mut().push(Op::Write {
                spec: spec.clone(),
                hit_dp: write_dp,
                hit_login: write_login,
            });

            if write_dp {
                if let Some(err) = *self.dp_write_error.borrow() {
                    return Err(err);
                }
                let groups = self.dp_matching_groups(spec.query.access_group.as_deref())?;
                let target_group = groups[0].clone();
                self.dp.borrow_mut().insert(
                    (target_group, spec.query.account.clone()),
                    StoredDpItem {
                        bytes: value.to_vec(),
                        accessible: spec.accessible,
                        synchronizable: spec.query.synchronizable,
                    },
                );
                Ok(())
            } else if write_login {
                if let Some(err) = *self.login_write_error.borrow() {
                    return Err(err);
                }
                if spec.query.file_keychain == Some(FileKeychainTarget::LoginKeychain) {
                    // Explicit `kSecUseKeychain` / `kSecMatchSearchList = [login.keychain-db]`.
                    self.login
                        .borrow_mut()
                        .insert(spec.query.account.clone(), value.to_vec());
                } else if let Some(default_name) = self.default_file_keychain.borrow().clone() {
                    // Unconstrained `SecItemAdd` writes to the user's configured default keychain.
                    self.other_file_keychains
                        .borrow_mut()
                        .entry(default_name)
                        .or_default()
                        .insert(spec.query.account.clone(), value.to_vec());
                } else {
                    self.login
                        .borrow_mut()
                        .insert(spec.query.account.clone(), value.to_vec());
                }
                Ok(())
            } else {
                Err(PARAM)
            }
        }

        fn delete_item(&self, query: &SecItemQuery) -> Result<(), i32> {
            let (mut can_dp, can_login) = Self::categorize(query);
            self.ops.borrow_mut().push(Op::Delete {
                query: query.clone(),
                hit_dp: can_dp,
                hit_login: can_login,
            });

            let dp_res: Result<(), i32> = if can_dp {
                if let Some(err) = *self.dp_delete_error.borrow() {
                    Err(err)
                } else {
                    match self.dp_matching_groups(query.access_group.as_deref()) {
                        Err(err) => Err(err),
                        Ok(groups) => {
                            let mut dp = self.dp.borrow_mut();
                            let mut removed = false;
                            for g in groups {
                                if dp.remove(&(g, query.account.clone())).is_some() {
                                    removed = true;
                                }
                            }
                            if removed { Ok(()) } else { Err(NOT_FOUND) }
                        }
                    }
                }
            } else {
                Err(NOT_FOUND)
            };

            let login_res: Result<(), i32> = if can_login {
                if let Some(err) = *self.login_delete_error.borrow() {
                    Err(err)
                } else if query.file_keychain == Some(FileKeychainTarget::LoginKeychain) {
                    // Explicit `kSecMatchSearchList = [login.keychain-db]`: delete ONLY from login.
                    self.login
                        .borrow_mut()
                        .remove(&query.account)
                        .map(|_| ())
                        .ok_or(NOT_FOUND)
                } else {
                    // Unconstrained file-based delete matches across the full search list.
                    let mut removed = self.login.borrow_mut().remove(&query.account).is_some();
                    for kc in self.other_file_keychains.borrow_mut().values_mut() {
                        if kc.remove(&query.account).is_some() {
                            removed = true;
                        }
                    }
                    if removed { Ok(()) } else { Err(NOT_FOUND) }
                }
            } else {
                Err(NOT_FOUND)
            };

            // Model `SecItemMergeResults` (`SecItem.cpp:4889-4947`): both deletes already ran!
            if can_dp && can_login && dp_res == Err(MISSING_ENTITLEMENT) {
                can_dp = false;
            }
            match (can_dp, can_login) {
                (true, true) => {
                    if dp_res.is_ok() {
                        Ok(())
                    } else {
                        login_res
                    }
                }
                (true, false) => dp_res,
                (false, true) => login_res,
                (false, false) => Err(PARAM),
            }
        }
    }

    fn fmt_code(code: i32) -> String {
        format!("OSStatus {code}")
    }

    #[test]
    fn runtime_mode_decision_follows_actual_entitlements() {
        let provisioned = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Present(vec![GROUP.into()]),
            application_identifier: EntitlementQuery::Present(GROUP.into()),
        };
        assert_eq!(
            decide_mode(&provisioned),
            KeychainMode::DataProtection {
                access_group: GROUP.into()
            }
        );

        let multi_group = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Present(vec![
                OTHER_GROUP.into(),
                GROUP.into(),
            ]),
            application_identifier: EntitlementQuery::Present(GROUP.into()),
        };
        assert_eq!(
            decide_mode(&multi_group),
            KeychainMode::DataProtection {
                access_group: GROUP.into()
            }
        );

        let app_id_only = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Absent,
            application_identifier: EntitlementQuery::Present(GROUP.into()),
        };
        assert_eq!(
            decide_mode(&app_id_only),
            KeychainMode::DataProtection {
                access_group: GROUP.into()
            }
        );

        let unsigned = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Absent,
            application_identifier: EntitlementQuery::Absent,
        };
        assert_eq!(decide_mode(&unsigned), KeychainMode::LoginFallback);

        let empty_groups = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Present(vec!["  ".into()]),
            application_identifier: EntitlementQuery::Absent,
        };
        assert!(matches!(
            decide_mode(&empty_groups),
            KeychainMode::Misconfigured(_)
        ));

        let malformed = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Malformed("not an array".into()),
            application_identifier: EntitlementQuery::Absent,
        };
        assert!(matches!(
            decide_mode(&malformed),
            KeychainMode::Misconfigured(_)
        ));

        let query_error = ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Error("SecTask failed".into()),
            application_identifier: EntitlementQuery::Absent,
        };
        assert!(matches!(
            decide_mode(&query_error),
            KeychainMode::Misconfigured(_)
        ));
    }

    #[test]
    fn apple_routing_fake_catches_missing_data_protection_flag_blocker() {
        // Prove the fake backend faithfully reproduces Apple's SecItemCategorizeQuery /
        // SecItemDelete routing: omitting `kSecUseDataProtectionKeychain` with no access group
        // deletes Data Protection items across ALL entitled access groups!
        let store = FakeAppleKeychain::entitled(&[GROUP, OTHER_GROUP]);
        store
            .write_item(&SecItemWrite::data_protection("gw-1", GROUP), b"dp-primary")
            .unwrap();
        store
            .write_item(
                &SecItemWrite::data_protection("gw-1", OTHER_GROUP),
                b"dp-other",
            )
            .unwrap();
        store
            .login
            .borrow_mut()
            .insert("gw-1".into(), b"dev-seed".to_vec());

        // Explicit Login query sets `use_data_protection = Some(false)`: deletes ONLY Login.
        store.delete_item(&SecItemQuery::login("gw-1")).unwrap();
        assert!(store.login.borrow().is_empty());
        assert_eq!(store.dp_bytes(GROUP, "gw-1").as_deref(), Some(&b"dp-primary"[..]));
        assert_eq!(
            store.dp_bytes(OTHER_GROUP, "gw-1").as_deref(),
            Some(&b"dp-other"[..])
        );

        // Buggy Login query omitting `kSecUseDataProtectionKeychain` (even with
        // `synchronizable = Some(false)`!) deletes BOTH Data Protection groups on entitled builds.
        let buggy_query = SecItemQuery {
            account: "gw-1".into(),
            use_data_protection: None,
            access_group: None,
            synchronizable: Some(false),
            file_keychain: None,
        };
        store.delete_item(&buggy_query).unwrap();
        assert!(
            store.dp.borrow().is_empty(),
            "Apple's SecItemDelete deletes entitled DP items when kSecUseDataProtectionKeychain is omitted"
        );
    }

    #[test]
    fn entitled_mode_write_read_delete_uses_only_data_protection_and_zero_login_calls() {
        let mode = KeychainMode::DataProtection {
            access_group: GROUP.into(),
        };
        let store = FakeAppleKeychain::entitled(&[GROUP, OTHER_GROUP]);
        // Seed unrelated items in another entitled access group and in the login Keychain, and
        // lock the login Keychain to prove entitled mode never queries or depends on it.
        store
            .write_item(
                &SecItemWrite::data_protection("p2p-key/gw-1", OTHER_GROUP),
                b"other-group-seed",
            )
            .unwrap();
        store
            .login
            .borrow_mut()
            .insert("p2p-key/gw-1".into(), b"dev-seed".to_vec());
        store
            .login
            .borrow_mut()
            .insert("p2p-key/dev-only".into(), b"dev-only-seed".to_vec());
        *store.login_read_error.borrow_mut() = Some(-25308);
        *store.login_write_error.borrow_mut() = Some(-25308);
        *store.login_delete_error.borrow_mut() = Some(-25308);
        store.ops.borrow_mut().clear();

        // Missing DP key returns Ok(None) even if a dev-build key exists in the login Keychain.
        assert_eq!(
            read_with(&store, &mode, "p2p-key/dev-only", fmt_code).unwrap(),
            None
        );

        // Write = add/update then read back, carrying all required N7 DP flags. Keep `ops` intact
        // from the start of the test so the missing-key read is checked alongside all later ops.
        write_with(&store, &mode, "p2p-key/gw-1", b"fresh-seed-v1", fmt_code).unwrap();
        assert_eq!(
            *store.ops.borrow(),
            vec![
                Op::Read {
                    query: SecItemQuery::data_protection("p2p-key/dev-only", GROUP),
                    hit_dp: true,
                    hit_login: false,
                },
                Op::Write {
                    spec: SecItemWrite::data_protection("p2p-key/gw-1", GROUP),
                    hit_dp: true,
                    hit_login: false,
                },
                Op::Read {
                    query: SecItemQuery::data_protection("p2p-key/gw-1", GROUP),
                    hit_dp: true,
                    hit_login: false,
                },
            ]
        );
        assert_eq!(
            store.dp_item(GROUP, "p2p-key/gw-1"),
            Some(StoredDpItem {
                bytes: b"fresh-seed-v1".to_vec(),
                accessible: Some(SecItemAccessible::AfterFirstUnlockThisDeviceOnly),
                synchronizable: Some(false),
            })
        );

        // Read returns the DP value (wrapped in Zeroizing).
        assert_eq!(
            read_with(&store, &mode, "p2p-key/gw-1", fmt_code)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"fresh-seed-v1"[..])
        );

        // Overwrite/update writes and reads back the updated seed.
        write_with(&store, &mode, "p2p-key/gw-1", b"fresh-seed-v2", fmt_code).unwrap();
        assert_eq!(
            read_with(&store, &mode, "p2p-key/gw-1", fmt_code)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"fresh-seed-v2"[..])
        );

        // Delete removes ONLY our DP access-group item (and treats NOT_FOUND as Ok).
        delete_with(&store, &mode, "p2p-key/gw-1", fmt_code).unwrap();
        assert_eq!(
            read_with(&store, &mode, "p2p-key/gw-1", fmt_code).unwrap(),
            None
        );
        delete_with(&store, &mode, "p2p-key/gw-1", fmt_code).unwrap();

        // Other entitled access group and login Keychain items remain completely untouched.
        assert_eq!(
            store.dp_bytes(OTHER_GROUP, "p2p-key/gw-1").as_deref(),
            Some(&b"other-group-seed"[..])
        );
        assert_eq!(
            store.login.borrow().get("p2p-key/gw-1").map(Vec::as_slice),
            Some(&b"dev-seed"[..])
        );
        assert_eq!(
            store
                .login
                .borrow()
                .get("p2p-key/dev-only")
                .map(Vec::as_slice),
            Some(&b"dev-only-seed"[..])
        );

        // Assert zero login-keychain calls across the entire entitled lifecycle.
        assert!(
            !store.ops.borrow().is_empty()
                && store
                    .ops
                    .borrow()
                    .iter()
                    .all(|op| op.hit_dp() && !op.hit_login()),
            "entitled mode must make ZERO login-keychain calls: {:?}",
            store.ops.borrow()
        );
    }

    #[test]
    fn unentitled_mode_write_read_delete_uses_only_login_and_zero_dp_calls() {
        let mode = KeychainMode::LoginFallback;
        let store = FakeAppleKeychain::unentitled();
        // Pre-seed a DP item (as if a provisioned build also stored a key on this Mac) and inject
        // DP errors to prove unentitled mode never queries, modifies, or deletes Data Protection.
        store.dp.borrow_mut().insert(
            (GROUP.into(), "p2p-key/dev-1".into()),
            StoredDpItem {
                bytes: b"provisioned-seed".to_vec(),
                accessible: Some(SecItemAccessible::AfterFirstUnlockThisDeviceOnly),
                synchronizable: Some(false),
            },
        );
        *store.dp_read_error.borrow_mut() = Some(MISSING_ENTITLEMENT);
        *store.dp_write_error.borrow_mut() = Some(MISSING_ENTITLEMENT);
        *store.dp_delete_error.borrow_mut() = Some(MISSING_ENTITLEMENT);

        assert_eq!(
            read_with(&store, &mode, "p2p-key/dev-1", fmt_code).unwrap(),
            None
        );

        write_with(&store, &mode, "p2p-key/dev-1", b"dev-seed-v1", fmt_code).unwrap();
        assert_eq!(
            read_with(&store, &mode, "p2p-key/dev-1", fmt_code)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"dev-seed-v1"[..])
        );

        // Overwrite/update in dev mode.
        write_with(&store, &mode, "p2p-key/dev-1", b"dev-seed-v2", fmt_code).unwrap();
        assert_eq!(
            read_with(&store, &mode, "p2p-key/dev-1", fmt_code)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"dev-seed-v2"[..])
        );

        // Delete (and idempotent NOT_FOUND delete).
        delete_with(&store, &mode, "p2p-key/dev-1", fmt_code).unwrap();
        assert!(store.login.borrow().is_empty());
        assert_eq!(
            read_with(&store, &mode, "p2p-key/dev-1", fmt_code).unwrap(),
            None
        );
        delete_with(&store, &mode, "p2p-key/dev-1", fmt_code).unwrap();
        assert_eq!(
            store.dp_bytes(GROUP, "p2p-key/dev-1").as_deref(),
            Some(&b"provisioned-seed"[..]),
            "dev-mode operations must never touch Data Protection items"
        );

        // Every op must set kSecUseDataProtectionKeychain=false, non-synchronizable, omit access
        // group, set accessible on writes, and make ZERO DP calls.
        assert!(!store.ops.borrow().is_empty());
        for op in store.ops.borrow().iter() {
            assert!(!op.hit_dp() && op.hit_login(), "unexpected DP call: {op:?}");
            match op {
                Op::Read { query, .. } | Op::Delete { query, .. } => {
                    assert_eq!(query.use_data_protection, Some(false));
                    assert_eq!(query.access_group, None);
                    assert_eq!(query.synchronizable, Some(false));
                    assert_eq!(query.file_keychain, Some(FileKeychainTarget::LoginKeychain));
                }
                Op::Write { spec, .. } => {
                    assert_eq!(spec.query.use_data_protection, Some(false));
                    assert_eq!(spec.query.access_group, None);
                    assert_eq!(spec.query.synchronizable, Some(false));
                    assert_eq!(
                        spec.query.file_keychain,
                        Some(FileKeychainTarget::LoginKeychain)
                    );
                    assert_eq!(
                        spec.accessible,
                        Some(SecItemAccessible::AfterFirstUnlockThisDeviceOnly)
                    );
                }
            }
        }

        // Login errors surface cleanly without touching DP.
        *store.login_read_error.borrow_mut() = Some(-25308);
        *store.login_write_error.borrow_mut() = Some(-25308);
        *store.login_delete_error.borrow_mut() = Some(-25308);
        store.ops.borrow_mut().clear();
        assert!(matches!(
            read_with(&store, &mode, "p2p-key/dev-2", fmt_code),
            Err(SecretStoreError::Unreadable { .. })
        ));
        assert!(matches!(
            write_with(&store, &mode, "p2p-key/dev-2", b"x", fmt_code),
            Err(SecretStoreError::Failed { .. })
        ));
        assert!(matches!(
            delete_with(&store, &mode, "p2p-key/dev-2", fmt_code),
            Err(SecretStoreError::Failed { .. })
        ));
        assert!(
            !store.ops.borrow().is_empty()
                && store
                    .ops
                    .borrow()
                    .iter()
                    .all(|op| !op.hit_dp() && op.hit_login())
        );
    }

    #[test]
    fn entitled_mode_fails_closed_on_any_dp_failure_with_no_fallback() {
        let mode = KeychainMode::DataProtection {
            access_group: GROUP.into(),
        };

        for err_code in [MISSING_ENTITLEMENT, PARAM, -25308] {
            let store = FakeAppleKeychain::entitled(&[GROUP]);
            *store.dp_read_error.borrow_mut() = Some(err_code);
            *store.dp_write_error.borrow_mut() = Some(err_code);
            *store.dp_delete_error.borrow_mut() = Some(err_code);
            store
                .login
                .borrow_mut()
                .insert("k1".into(), b"dev-login-seed".to_vec());

            assert!(matches!(
                write_with(&store, &mode, "k1", b"new-seed", fmt_code),
                Err(SecretStoreError::Failed { .. })
            ));
            assert!(matches!(
                read_with(&store, &mode, "k1", fmt_code),
                Err(SecretStoreError::Unreadable { .. })
            ));
            assert!(matches!(
                delete_with(&store, &mode, "k1", fmt_code),
                Err(SecretStoreError::Failed { .. })
            ));
            assert_eq!(
                store.login.borrow().get("k1").map(Vec::as_slice),
                Some(&b"dev-login-seed"[..]),
                "failed DP operations must never write to or delete login Keychain items"
            );
            assert!(
                !store.ops.borrow().is_empty()
                    && store
                        .ops
                        .borrow()
                        .iter()
                        .all(|op| op.hit_dp() && !op.hit_login()),
                "entitled mode must never touch login Keychain on DP error {err_code}: {:?}",
                store.ops.borrow()
            );
        }

        // Write succeeds on DP, but immediate read-back fails, returns None, or mismatches ->
        // must fail closed with clear error and zero login calls.
        let bad_read_backs: Vec<(&str, Result<Option<Vec<u8>>, i32>)> = vec![
            ("missing read-back", Ok(None)),
            ("corrupted read-back", Ok(Some(b"wrong-bytes".to_vec()))),
            ("error read-back", Err(PARAM)),
        ];
        for (label, override_result) in bad_read_backs {
            let store = FakeAppleKeychain::entitled(&[GROUP]);
            *store.dp_read_override.borrow_mut() = Some(override_result);
            let err = write_with(&store, &mode, "k1", b"new-seed", fmt_code).expect_err(label);
            assert!(matches!(err, SecretStoreError::Failed { .. }), "{label}");
            assert!(
                store
                    .ops
                    .borrow()
                    .iter()
                    .all(|op| op.hit_dp() && !op.hit_login()),
                "{label}: entitled write read-back failure must make ZERO login calls: {:?}",
                store.ops.borrow()
            );
        }

        // Misconfigured mode fails closed without touching any store at all.
        let broken = KeychainMode::Misconfigured("entitlement lookup failed".into());
        let store = FakeAppleKeychain::entitled(&[GROUP]);
        assert!(read_with(&store, &broken, "k1", fmt_code).is_err());
        assert!(write_with(&store, &broken, "k1", b"seed", fmt_code).is_err());
        assert!(delete_with(&store, &broken, "k1", fmt_code).is_err());
        assert!(store.ops.borrow().is_empty());
    }

    #[test]
    fn dev_mode_targets_login_keychain_only_despite_custom_default_and_search_list() {
        let store = FakeAppleKeychain::unentitled();
        let mode = KeychainMode::LoginFallback;
        // User has configured a custom default file-based keychain AND another keychain in the
        // search list already contains a matching item for the same account.
        *store.default_file_keychain.borrow_mut() = Some("custom-default.keychain-db".into());
        store
            .other_file_keychains
            .borrow_mut()
            .entry("work.keychain-db".into())
            .or_default()
            .insert("p2p-key/gw-1".into(), b"work-other-seed".to_vec());

        // Read must NOT return the matching item from `work.keychain-db`.
        assert_eq!(read_with(&store, &mode, "p2p-key/gw-1", fmt_code).unwrap(), None);

        // Write must add to `login.keychain-db`, NOT `custom-default.keychain-db`, and must leave
        // `work.keychain-db` untouched.
        write_with(&store, &mode, "p2p-key/gw-1", b"login-seed-1", fmt_code).unwrap();
        assert_eq!(
            store.login.borrow().get("p2p-key/gw-1").map(Vec::as_slice),
            Some(&b"login-seed-1"[..])
        );
        assert!(
            store
                .other_file_keychains
                .borrow()
                .get("custom-default.keychain-db")
                .is_none_or(|kc| kc.is_empty()),
            "add must target login.keychain-db, not the user's custom default keychain"
        );
        assert_eq!(
            store.other_file_keychains.borrow()["work.keychain-db"]
                .get("p2p-key/gw-1")
                .map(Vec::as_slice),
            Some(&b"work-other-seed"[..])
        );

        // Update must modify only `login.keychain-db`.
        write_with(&store, &mode, "p2p-key/gw-1", b"login-seed-2", fmt_code).unwrap();
        assert_eq!(
            read_with(&store, &mode, "p2p-key/gw-1", fmt_code)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"login-seed-2"[..])
        );
        assert_eq!(
            store.other_file_keychains.borrow()["work.keychain-db"]
                .get("p2p-key/gw-1")
                .map(Vec::as_slice),
            Some(&b"work-other-seed"[..])
        );

        // Delete must remove only `login.keychain-db`'s entry, sparing `work.keychain-db`.
        delete_with(&store, &mode, "p2p-key/gw-1", fmt_code).unwrap();
        assert!(store.login.borrow().get("p2p-key/gw-1").is_none());
        assert_eq!(
            store.other_file_keychains.borrow()["work.keychain-db"]
                .get("p2p-key/gw-1")
                .map(Vec::as_slice),
            Some(&b"work-other-seed"[..])
        );

        // Negative control: an unconstrained file-based query (`file_keychain: None`, the pre-TN3137
        // behavior) WOULD see `work.keychain-db`, write to `custom-default.keychain-db`, and delete
        // across the whole search list.
        let unconstrained = SecItemQuery {
            account: "p2p-key/gw-1".into(),
            use_data_protection: Some(false),
            access_group: None,
            synchronizable: Some(false),
            file_keychain: None,
        };
        assert_eq!(
            store.read_item(&unconstrained).unwrap().as_deref().map(Vec::as_slice),
            Some(&b"work-other-seed"[..])
        );
        store
            .write_item(
                &SecItemWrite {
                    query: unconstrained.clone(),
                    accessible: Some(SecItemAccessible::AfterFirstUnlockThisDeviceOnly),
                },
                b"leaked-into-default",
            )
            .unwrap();
        assert_eq!(
            store.other_file_keychains.borrow()["custom-default.keychain-db"]
                .get("p2p-key/gw-1")
                .map(Vec::as_slice),
            Some(&b"leaked-into-default"[..])
        );
    }

    #[test]
    fn shared_keychain_errors_avoid_p2p_only_wording() {
        let modes = [
            KeychainMode::LoginFallback,
            KeychainMode::DataProtection { access_group: GROUP.into() },
            KeychainMode::Misconfigured("entitlement error".into()),
        ];
        for mode in &modes {
            let store = FakeAppleKeychain::entitled(&[GROUP]);
            *store.dp_read_error.borrow_mut() = Some(-25308);
            *store.dp_write_error.borrow_mut() = Some(-25308);
            *store.dp_delete_error.borrow_mut() = Some(-25308);
            *store.login_read_error.borrow_mut() = Some(-25308);
            *store.login_write_error.borrow_mut() = Some(-25308);
            *store.login_delete_error.borrow_mut() = Some(-25308);
            for err in [
                read_with(&store, mode, "gateway-session/gw-1", fmt_code).unwrap_err(),
                write_with(&store, mode, "gateway-session/gw-1", b"s", fmt_code).unwrap_err(),
                delete_with(&store, mode, "gateway-session/gw-1", fmt_code).unwrap_err(),
            ] {
                let text = err.to_string();
                assert!(!text.contains("P2P"), "unexpected P2P-only wording in {text:?}");
            }
        }
    }
}
