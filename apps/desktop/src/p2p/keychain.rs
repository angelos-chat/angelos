//! P2P device seeds (`p2p-key/<id>`) and password sign-in sessions (`gateway-session/<id>`) in
//! the macOS Keychain (N7 / D5).
//!
//! Legacy gateway session tokens stay in `gateways.json`, because the manager is built
//! `with_p2p_key_store`; core routes password sessions (`gateway-session/<id>`) to this same
//! Keychain store.
//!
//! At runtime — never via a compile-time flag — this module inspects the running process's actual
//! entitlements (`SecTaskCopyValueForEntitlement` on `keychain-access-groups` and
//! `com.apple.application-identifier`) and delegates mode selection and query construction to
//! [`super::keychain_policy`]:
//!
//! - **Entitled / provisioned Developer ID builds** (packaged with a Developer ID provisioning
//!   profile and `keychain-access-groups` entitlement via `package-angelos.sh`): use ONLY the
//!   macOS Data Protection Keychain (`kSecUseDataProtectionKeychain = true`) with
//!   `kSecAttrAccessGroup`, `kSecAttrAccessible = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`,
//!   and `kSecAttrSynchronizable = false`. Writes add/update then read back; reads and deletes
//!   query only Data Protection. Entitled builds never query the login Keychain and **fail
//!   closed** with a clear error on any Data Protection failure.
//! - **Unentitled / unsigned / ad-hoc / local dev builds** (neither `keychain-access-groups` nor
//!   `com.apple.application-identifier` present): log clearly that this is a dev-build mode and
//!   use ONLY the file-based login Keychain (`login.keychain-db`), passing
//!   `kSecUseDataProtectionKeychain = false`, `kSecAttrSynchronizable = false`,
//!   `kSecUseKeychain = login.keychain-db` on `SecItemAdd`, `kSecMatchSearchList = [login.keychain-db]`
//!   on `SecItemCopyMatching` / `SecItemUpdate` / `SecItemDelete` (per Apple TN3137, so a custom
//!   default keychain or extra search-list keychains are never touched), and
//!   `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` (the attribute is passed on writes but
//!   stripped/ignored by macOS on the file-based login Keychain, which does not enforce Data
//!   Protection device-only accessibility classes).
//!
//! There is no cross-store migration: switching a machine between a dev build and a provisioned
//! Developer ID build does not carry Keychain items over (re-pair or sign in again).

use std::{
    ffi::CString,
    os::raw::c_char,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{self, NonNull},
    sync::OnceLock,
};

use hermes_core::{SecretStore, SecretStoreError};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFError, CFRetained, CFString, CFType,
};
use security_framework::base::Error as SecError;
use zeroize::Zeroizing;

use super::keychain_policy::{
    DUPLICATE_ITEM, EntitlementQuery, FileKeychainTarget, KeychainBackend, KeychainMode,
    NO_SUCH_KEYCHAIN, NOT_FOUND, PARAM, ProcessEntitlements, SecItemAccessible, SecItemQuery,
    SecItemWrite, decide_mode, delete_with, read_with, write_with,
};

const SERVICE: &str = "tech.route.angelos.android.p2p-keys";
const SUCCESS: i32 = 0;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: &'static CFString;
    static kSecClassGenericPassword: &'static CFString;
    static kSecAttrService: &'static CFString;
    static kSecAttrAccount: &'static CFString;
    static kSecAttrAccessGroup: &'static CFString;
    static kSecAttrSynchronizable: &'static CFString;
    static kSecAttrAccessible: &'static CFString;
    static kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: &'static CFString;
    static kSecUseDataProtectionKeychain: &'static CFString;
    static kSecUseKeychain: &'static CFString;
    static kSecMatchSearchList: &'static CFString;
    static kSecValueData: &'static CFString;
    static kSecReturnData: &'static CFString;
    static kSecMatchLimit: &'static CFString;
    static kSecMatchLimitOne: &'static CFString;

    fn SecItemAdd(attributes: &CFDictionary<CFString, CFType>, result: *mut *const CFType) -> i32;
    fn SecItemUpdate(
        query: &CFDictionary<CFString, CFType>,
        attributes_to_update: &CFDictionary<CFString, CFType>,
    ) -> i32;
    fn SecItemCopyMatching(
        query: &CFDictionary<CFString, CFType>,
        result: *mut *const CFType,
    ) -> i32;
    fn SecItemDelete(query: &CFDictionary<CFString, CFType>) -> i32;

    fn SecKeychainOpen(path_name: *const c_char, keychain: *mut *const CFType) -> i32;
    fn SecKeychainGetStatus(keychain: &CFType, status: *mut u32) -> i32;
    #[cfg(test)]
    fn SecKeychainCreate(
        path_name: *const c_char,
        password_length: u32,
        password: *const std::os::raw::c_void,
        prompt_user: u8,
        initial_access: *const CFType,
        keychain: *mut *const CFType,
    ) -> i32;
    #[cfg(test)]
    fn SecKeychainDelete(keychain: &CFType) -> i32;

    fn SecTaskCreateFromSelf(allocator: *const CFType) -> *const CFType;
    fn SecTaskCopyValueForEntitlement(
        task: &CFType,
        entitlement: &CFString,
        error: *mut *mut CFError,
    ) -> *const CFType;
}

fn describe_cf_error(err: &CFError) -> String {
    match err.description() {
        Some(desc) => format!("{} (code {})", desc, err.code()),
        None => format!("CFError code {}", err.code()),
    }
}

fn copy_entitlement(task: &CFType, key: &str) -> EntitlementQuery<CFRetained<CFType>> {
    let cf_key = CFString::from_str(key);
    let mut raw_err: *mut CFError = ptr::null_mut();
    let raw_val = unsafe { SecTaskCopyValueForEntitlement(task, &cf_key, &mut raw_err) };
    let val = NonNull::new(raw_val.cast_mut()).map(|ptr| unsafe { CFRetained::from_raw(ptr) });
    if let Some(err_ptr) = NonNull::new(raw_err) {
        let err = unsafe { CFRetained::from_raw(err_ptr) };
        return EntitlementQuery::Error(describe_cf_error(&err));
    }
    match val {
        Some(value) => EntitlementQuery::Present(value),
        None => EntitlementQuery::Absent,
    }
}

fn read_string_array_entitlement(task: &CFType, key: &str) -> EntitlementQuery<Vec<String>> {
    match copy_entitlement(task, key) {
        EntitlementQuery::Absent => EntitlementQuery::Absent,
        EntitlementQuery::Error(e) => EntitlementQuery::Error(e),
        EntitlementQuery::Malformed(m) => EntitlementQuery::Malformed(m),
        EntitlementQuery::Present(value) => {
            let Ok(array) = value.downcast::<CFArray>() else {
                return EntitlementQuery::Malformed("expected CFArray of strings".into());
            };
            let len = array.len();
            let mut items = Vec::with_capacity(len);
            for idx in 0..len {
                let raw = unsafe { array.as_opaque().value_at_index(idx as isize) };
                let Some(elem_ptr) = NonNull::new(raw as *mut CFType) else {
                    return EntitlementQuery::Malformed("null entry in entitlement array".into());
                };
                // SAFETY: `CFArrayGetValueAtIndex` returns a valid borrowed `CFType` for `idx < len`.
                let elem = unsafe { elem_ptr.as_ref() };
                let Some(string) = elem.downcast_ref::<CFString>() else {
                    return EntitlementQuery::Malformed(
                        "non-string entry in entitlement array".into(),
                    );
                };
                items.push(string.to_string());
            }
            EntitlementQuery::Present(items)
        }
    }
}

fn read_string_entitlement(task: &CFType, key: &str) -> EntitlementQuery<String> {
    match copy_entitlement(task, key) {
        EntitlementQuery::Absent => EntitlementQuery::Absent,
        EntitlementQuery::Error(e) => EntitlementQuery::Error(e),
        EntitlementQuery::Malformed(m) => EntitlementQuery::Malformed(m),
        EntitlementQuery::Present(value) => match value.downcast::<CFString>() {
            Ok(string) => EntitlementQuery::Present(string.to_string()),
            Err(_) => EntitlementQuery::Malformed("expected CFString".into()),
        },
    }
}

fn read_process_entitlements() -> ProcessEntitlements {
    let raw_task = unsafe { SecTaskCreateFromSelf(ptr::null()) };
    let Some(task_ptr) = NonNull::new(raw_task.cast_mut()) else {
        return ProcessEntitlements {
            keychain_access_groups: EntitlementQuery::Error(
                "SecTaskCreateFromSelf returned NULL".into(),
            ),
            application_identifier: EntitlementQuery::Error(
                "SecTaskCreateFromSelf returned NULL".into(),
            ),
        };
    };
    // SAFETY: `SecTaskCreateFromSelf` returns a +1 Core Foundation object.
    let task = unsafe { CFRetained::<CFType>::from_raw(task_ptr) };
    ProcessEntitlements {
        keychain_access_groups: read_string_array_entitlement(&task, "keychain-access-groups"),
        application_identifier: read_string_entitlement(&task, "com.apple.application-identifier"),
    }
}

fn runtime_mode() -> &'static KeychainMode {
    static MODE: OnceLock<KeychainMode> = OnceLock::new();
    MODE.get_or_init(|| {
        let mode = decide_mode(&read_process_entitlements());
        match &mode {
            KeychainMode::DataProtection { .. } => {}
            KeychainMode::LoginFallback => {
                eprintln!(
                    "[keychain] dev-build mode: unprovisioned build (no keychain-access-groups \
                     entitlement); using file-based login Keychain (not device-only; Keychain \
                     credentials do not carry over to provisioned builds)"
                );
            }
            KeychainMode::Misconfigured(reason) => {
                eprintln!(
                    "[keychain] failing closed: could not verify Data Protection Keychain \
                     entitlement ({reason})"
                );
            }
        }
        mode
    })
}

fn login_keychain_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join("Library").join("Keychains");
    let db = dir.join("login.keychain-db");
    if db.is_file() {
        return Some(db);
    }
    let legacy = dir.join("login.keychain");
    if legacy.is_file() {
        return Some(legacy);
    }
    Some(db)
}

fn open_file_keychain(path: &Path) -> Result<CFRetained<CFType>, i32> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| PARAM)?;
    let mut raw: *const CFType = ptr::null();
    let status = unsafe { SecKeychainOpen(c_path.as_ptr(), &mut raw) };
    if status != SUCCESS {
        return Err(status);
    }
    let Some(non_null) = NonNull::new(raw.cast_mut()) else {
        return Err(NO_SUCH_KEYCHAIN);
    };
    // SAFETY: `SecKeychainOpen` returns a +1 retained `SecKeychainRef` (a Core Foundation object).
    let keychain = unsafe { CFRetained::from_raw(non_null) };
    // `SecKeychainOpen` succeeds lazily even if the path does not exist; `SecKeychainGetStatus`
    // confirms the keychain file exists (succeeding for both locked and unlocked keychains, and
    // failing with `errSecNoSuchKeychain` if absent).
    let mut kc_status: u32 = 0;
    let check = unsafe { SecKeychainGetStatus(&keychain, &mut kc_status) };
    if check != SUCCESS {
        return Err(check);
    }
    Ok(keychain)
}

fn open_login_keychain() -> Result<CFRetained<CFType>, i32> {
    let path = login_keychain_path().ok_or(NO_SUCH_KEYCHAIN)?;
    open_file_keychain(&path)
}

struct SystemKeychain {
    #[cfg(test)]
    login_keychain_override: Option<CFRetained<CFType>>,
}

impl SystemKeychain {
    fn system() -> Self {
        Self {
            #[cfg(test)]
            login_keychain_override: None,
        }
    }

    fn resolve_file_keychain(
        &self,
        query: &SecItemQuery,
    ) -> Result<Option<CFRetained<CFType>>, i32> {
        match query.file_keychain {
            None => Ok(None),
            Some(FileKeychainTarget::LoginKeychain) => {
                #[cfg(test)]
                if let Some(ref overridden) = self.login_keychain_override {
                    return Ok(Some(overridden.clone()));
                }
                open_login_keychain().map(Some)
            }
        }
    }
}

fn build_base_entries<'a>(
    service: &'a CFString,
    account: &'a CFString,
    access_group: Option<&'a CFString>,
    query: &SecItemQuery,
) -> (Vec<&'static CFString>, Vec<&'a CFType>) {
    let mut keys: Vec<&'static CFString> = Vec::with_capacity(9);
    let mut values: Vec<&CFType> = Vec::with_capacity(9);
    unsafe {
        keys.push(kSecClass);
        values.push(kSecClassGenericPassword.as_ref());
        keys.push(kSecAttrService);
        values.push(service.as_ref());
        keys.push(kSecAttrAccount);
        values.push(account.as_ref());
        if let Some(sync) = query.synchronizable {
            keys.push(kSecAttrSynchronizable);
            values.push(CFBoolean::new(sync).as_ref());
        }
        if let Some(use_dp) = query.use_data_protection {
            keys.push(kSecUseDataProtectionKeychain);
            values.push(CFBoolean::new(use_dp).as_ref());
        }
        if let Some(group) = access_group {
            keys.push(kSecAttrAccessGroup);
            values.push(group.as_ref());
        }
    }
    (keys, values)
}

fn build_lookup_entries<'a>(
    service: &'a CFString,
    account: &'a CFString,
    access_group: Option<&'a CFString>,
    search_list: Option<&'a CFArray<CFType>>,
    query: &SecItemQuery,
) -> (Vec<&'static CFString>, Vec<&'a CFType>) {
    let (mut keys, mut values) = build_base_entries(service, account, access_group, query);
    unsafe {
        if let Some(list) = search_list {
            keys.push(kSecMatchSearchList);
            values.push(list.as_ref());
        }
    }
    (keys, values)
}

fn cf_accessible(accessible: SecItemAccessible) -> &'static CFType {
    unsafe {
        match accessible {
            SecItemAccessible::AfterFirstUnlockThisDeviceOnly => {
                kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly.as_ref()
            }
        }
    }
}

fn build_add_entries<'a>(
    service: &'a CFString,
    account: &'a CFString,
    access_group: Option<&'a CFString>,
    use_keychain: Option<&'a CFType>,
    spec: &SecItemWrite,
    payload: &'a CFData,
) -> (Vec<&'static CFString>, Vec<&'a CFType>) {
    let (mut keys, mut values) = build_base_entries(service, account, access_group, &spec.query);
    unsafe {
        if let Some(keychain) = use_keychain {
            keys.push(kSecUseKeychain);
            values.push(keychain);
        }
        if let Some(accessible) = spec.accessible {
            keys.push(kSecAttrAccessible);
            values.push(cf_accessible(accessible));
        }
        keys.push(kSecValueData);
        values.push(payload.as_ref());
    }
    (keys, values)
}

impl KeychainBackend for SystemKeychain {
    fn read_item(&self, query_spec: &SecItemQuery) -> Result<Option<Zeroizing<Vec<u8>>>, i32> {
        let service = CFString::from_str(SERVICE);
        let account = CFString::from_str(&query_spec.account);
        let group = query_spec
            .access_group
            .as_deref()
            .map(CFString::from_str);
        let target_kc = self.resolve_file_keychain(query_spec)?;
        let search_list = target_kc
            .as_deref()
            .map(|kc| CFArray::from_objects(&[kc]));
        let (mut keys, mut values) = build_lookup_entries(
            &service,
            &account,
            group.as_deref(),
            search_list.as_deref(),
            query_spec,
        );
        unsafe {
            keys.push(kSecReturnData);
            values.push(CFBoolean::new(true).as_ref());
            keys.push(kSecMatchLimit);
            values.push(kSecMatchLimitOne.as_ref());
        }
        let query = CFDictionary::from_slices(&keys, &values);
        let mut raw: *const CFType = ptr::null();
        let status = unsafe { SecItemCopyMatching(&query, &mut raw) };
        match status {
            SUCCESS => {
                let Some(non_null) = NonNull::new(raw.cast_mut()) else {
                    return Err(PARAM);
                };
                // SAFETY: `SecItemCopyMatching` with `kSecReturnData = true` returns a +1 CFData.
                let retained = unsafe { CFRetained::from_raw(non_null) };
                let data = retained.downcast::<CFData>().map_err(|_| PARAM)?;
                Ok(Some(Zeroizing::new(data.to_vec())))
            }
            NOT_FOUND => Ok(None),
            other => Err(other),
        }
    }

    fn write_item(&self, spec: &SecItemWrite, value: &[u8]) -> Result<(), i32> {
        let service = CFString::from_str(SERVICE);
        let account = CFString::from_str(&spec.query.account);
        let group = spec
            .query
            .access_group
            .as_deref()
            .map(CFString::from_str);
        let payload = CFData::from_bytes(value);
        let target_kc = self.resolve_file_keychain(&spec.query)?;

        let (add_keys, add_values) = build_add_entries(
            &service,
            &account,
            group.as_deref(),
            target_kc.as_deref(),
            spec,
            &payload,
        );
        let add_dict = CFDictionary::from_slices(&add_keys, &add_values);
        let add_status = unsafe { SecItemAdd(&add_dict, ptr::null_mut()) };
        if add_status == SUCCESS {
            return Ok(());
        }
        if add_status != DUPLICATE_ITEM {
            return Err(add_status);
        }

        // Item already exists: update in place using only lookup attributes in the query
        // dictionary (constrained via `kSecMatchSearchList` to `login.keychain-db` in dev mode,
        // and keeping device-only accessibility when requested).
        let search_list = target_kc
            .as_deref()
            .map(|kc| CFArray::from_objects(&[kc]));
        let (query_keys, query_values) = build_lookup_entries(
            &service,
            &account,
            group.as_deref(),
            search_list.as_deref(),
            &spec.query,
        );
        let query = CFDictionary::from_slices(&query_keys, &query_values);
        let update_status = if let Some(accessible) = spec.accessible {
            let (update_keys, update_values): ([&CFString; 2], [&CFType; 2]) = unsafe {
                (
                    [kSecValueData, kSecAttrAccessible],
                    [payload.as_ref(), cf_accessible(accessible)],
                )
            };
            let update = CFDictionary::from_slices(&update_keys, &update_values);
            unsafe { SecItemUpdate(&query, &update) }
        } else {
            let (update_keys, update_values): ([&CFString; 1], [&CFType; 1]) =
                unsafe { ([kSecValueData], [payload.as_ref()]) };
            let update = CFDictionary::from_slices(&update_keys, &update_values);
            unsafe { SecItemUpdate(&query, &update) }
        };
        if update_status == SUCCESS {
            Ok(())
        } else {
            Err(update_status)
        }
    }

    fn delete_item(&self, query_spec: &SecItemQuery) -> Result<(), i32> {
        let service = CFString::from_str(SERVICE);
        let account = CFString::from_str(&query_spec.account);
        let group = query_spec
            .access_group
            .as_deref()
            .map(CFString::from_str);
        let target_kc = self.resolve_file_keychain(query_spec)?;
        let search_list = target_kc
            .as_deref()
            .map(|kc| CFArray::from_objects(&[kc]));
        let (keys, values) = build_lookup_entries(
            &service,
            &account,
            group.as_deref(),
            search_list.as_deref(),
            query_spec,
        );
        let query = CFDictionary::from_slices(&keys, &values);
        let status = unsafe { SecItemDelete(&query) };
        if status == SUCCESS { Ok(()) } else { Err(status) }
    }
}

fn describe(code: i32) -> String {
    SecError::from_code(code).to_string()
}

pub struct KeychainP2pKeyStore;

impl SecretStore for KeychainP2pKeyStore {
    fn read(&self, name: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        // `hermes_core::SecretStore` is a UniFFI foreign trait returning `Option<Vec<u8>>`.
        // Keep the seed inside `Zeroizing` throughout desktop's read/verify path and move the
        // buffer out without copying at the trait boundary; core wraps the returned `Vec<u8>` in
        // `Zeroizing::new` so zeroization holds across both sides of the boundary.
        let system = SystemKeychain::system();
        Ok(read_with(&system, runtime_mode(), &name, describe)?
            .map(|mut secret| std::mem::take(&mut *secret)))
    }

    fn write(&self, name: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        let value = Zeroizing::new(value);
        let system = SystemKeychain::system();
        write_with(&system, runtime_mode(), &name, &value, describe)
    }

    fn delete(&self, name: String) -> Result<(), SecretStoreError> {
        let system = SystemKeychain::system();
        delete_with(&system, runtime_mode(), &name, describe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempKeychain {
        _dir: tempfile::TempDir,
        keychain: CFRetained<CFType>,
    }

    impl TempKeychain {
        fn create(name: &str) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(name);
            let c_path = CString::new(path.as_os_str().as_bytes()).expect("cstr");
            let password = b"test-keychain-pass";
            let mut raw: *const CFType = ptr::null();
            let status = unsafe {
                SecKeychainCreate(
                    c_path.as_ptr(),
                    password.len() as u32,
                    password.as_ptr().cast(),
                    0,
                    ptr::null(),
                    &mut raw,
                )
            };
            assert_eq!(status, SUCCESS, "SecKeychainCreate({name}) failed: {status}");
            let non_null = NonNull::new(raw.cast_mut()).expect("non-null keychain");
            let keychain = unsafe { CFRetained::from_raw(non_null) };
            Self {
                _dir: dir,
                keychain,
            }
        }
    }

    impl Drop for TempKeychain {
        fn drop(&mut self) {
            unsafe {
                let _ = SecKeychainDelete(&self.keychain);
            }
        }
    }

    #[test]
    fn login_query_and_write_dictionaries_pin_use_keychain_and_search_list() {
        let write_spec = SecItemWrite::login("p2p-key/gw-1");
        let service = CFString::from_str(SERVICE);
        let account = CFString::from_str(&write_spec.query.account);
        let payload = CFData::from_bytes(b"dev-seed");
        let sentinel_kc: CFRetained<CFType> = CFString::from_str("login.keychain-db").into();
        let search_list = CFArray::from_objects(&[sentinel_kc.as_ref()]);

        let (keys, values) = build_lookup_entries(
            &service,
            &account,
            None,
            Some(&search_list),
            &write_spec.query,
        );
        let query_dict = CFDictionary::from_slices(&keys, &values);
        let (add_keys, add_values) = build_add_entries(
            &service,
            &account,
            None,
            Some(sentinel_kc.as_ref()),
            &write_spec,
            &payload,
        );
        let add_dict = CFDictionary::from_slices(&add_keys, &add_values);

        unsafe {
            for dict in [&query_dict, &add_dict] {
                assert_eq!(
                    dict.get(kSecUseDataProtectionKeychain)
                        .and_then(|v| v.downcast::<CFBoolean>().ok())
                        .map(|b| b.as_bool()),
                    Some(false),
                    "Login dictionary must explicitly set kSecUseDataProtectionKeychain = false"
                );
                assert!(
                    dict.get(kSecAttrAccessGroup).is_none(),
                    "Login dictionary must omit kSecAttrAccessGroup"
                );
                assert_eq!(
                    dict.get(kSecAttrSynchronizable)
                        .and_then(|v| v.downcast::<CFBoolean>().ok())
                        .map(|b| b.as_bool()),
                    Some(false),
                    "Login dictionary must set kSecAttrSynchronizable = false"
                );
            }
            assert!(
                query_dict.get(kSecMatchSearchList).is_some(),
                "Login lookup/update/delete dictionary must set kSecMatchSearchList"
            );
            assert!(
                query_dict.get(kSecUseKeychain).is_none(),
                "Lookup dictionary must use kSecMatchSearchList, not kSecUseKeychain"
            );
            assert!(
                add_dict.get(kSecUseKeychain).is_some(),
                "Login SecItemAdd dictionary must set kSecUseKeychain"
            );
            assert!(
                add_dict.get(kSecMatchSearchList).is_none(),
                "SecItemAdd dictionary must use kSecUseKeychain, not kSecMatchSearchList"
            );
            assert!(query_dict.get(kSecAttrAccessible).is_none());
            assert_eq!(
                add_dict
                    .get(kSecAttrAccessible)
                    .and_then(|v| v.downcast::<CFString>().ok())
                    .map(|s| s.to_string()),
                Some(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly.to_string())
            );
        }
    }

    #[test]
    fn data_protection_query_and_write_dictionaries_set_true_access_group_non_sync_and_accessible() {
        let group = "AS64UWLBLD.tech.route.macos.angelos";
        let write_spec = SecItemWrite::data_protection("p2p-key/gw-1", group);
        let service = CFString::from_str(SERVICE);
        let account = CFString::from_str(&write_spec.query.account);
        let cf_group = CFString::from_str(group);
        let payload = CFData::from_bytes(b"dp-seed");

        let (keys, values) = build_lookup_entries(
            &service,
            &account,
            Some(&cf_group),
            None,
            &write_spec.query,
        );
        let query_dict = CFDictionary::from_slices(&keys, &values);
        let (add_keys, add_values) = build_add_entries(
            &service,
            &account,
            Some(&cf_group),
            None,
            &write_spec,
            &payload,
        );
        let add_dict = CFDictionary::from_slices(&add_keys, &add_values);

        unsafe {
            for dict in [&query_dict, &add_dict] {
                assert_eq!(
                    dict.get(kSecUseDataProtectionKeychain)
                        .and_then(|v| v.downcast::<CFBoolean>().ok())
                        .map(|b| b.as_bool()),
                    Some(true)
                );
                assert_eq!(
                    dict.get(kSecAttrAccessGroup)
                        .and_then(|v| v.downcast::<CFString>().ok())
                        .map(|s| s.to_string()),
                    Some(group.to_owned())
                );
                assert_eq!(
                    dict.get(kSecAttrSynchronizable)
                        .and_then(|v| v.downcast::<CFBoolean>().ok())
                        .map(|b| b.as_bool()),
                    Some(false)
                );
                assert!(dict.get(kSecUseKeychain).is_none());
                assert!(dict.get(kSecMatchSearchList).is_none());
            }
            assert!(query_dict.get(kSecAttrAccessible).is_none());
            assert_eq!(
                add_dict
                    .get(kSecAttrAccessible)
                    .and_then(|v| v.downcast::<CFString>().ok())
                    .map(|s| s.to_string()),
                Some(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly.to_string())
            );
        }
    }

    #[test]
    fn login_file_keychain_operations_are_isolated_from_other_keychains() {
        // Exercises real Security.framework `SecItemAdd(kSecUseKeychain)` and
        // `SecItemCopyMatching` / `SecItemUpdate` / `SecItemDelete(kSecMatchSearchList)` against
        // two disposable file keychains without mutating the user's real default or login keychain.
        let login_kc = TempKeychain::create("login.keychain-db");
        let other_kc = TempKeychain::create("other.keychain-db");

        let login_backend = SystemKeychain {
            login_keychain_override: Some(login_kc.keychain.clone()),
        };
        let other_backend = SystemKeychain {
            login_keychain_override: Some(other_kc.keychain.clone()),
        };

        let account = "p2p-key/tn3137-isolation-test";
        let mode = KeychainMode::LoginFallback;

        // Seed an item with the same account in `other.keychain-db`.
        write_with(&other_backend, &mode, account, b"other-seed", describe).unwrap();

        // Reading via `login_kc` must NOT see `other_kc`'s item.
        assert_eq!(read_with(&login_backend, &mode, account, describe).unwrap(), None);

        // Writing and updating via `login_kc` must not alter `other_kc`.
        write_with(&login_backend, &mode, account, b"login-v1", describe).unwrap();
        write_with(&login_backend, &mode, account, b"login-v2", describe).unwrap();
        assert_eq!(
            read_with(&login_backend, &mode, account, describe)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"login-v2"[..])
        );
        assert_eq!(
            read_with(&other_backend, &mode, account, describe)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"other-seed"[..])
        );

        // Deleting via `login_kc` must remove only `login_kc`'s entry.
        delete_with(&login_backend, &mode, account, describe).unwrap();
        assert_eq!(read_with(&login_backend, &mode, account, describe).unwrap(), None);
        assert_eq!(
            read_with(&other_backend, &mode, account, describe)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"other-seed"[..])
        );
    }
}
