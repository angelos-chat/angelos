#if canImport(Security)
import Foundation
import HermesCore
import Security

/// The core's `SecretStore` on the iOS Keychain. The core keeps gateway tokens, SSH private keys,
/// saved key passphrases and P2P device keys (`p2p-key/<id>`, the 32-byte seed of each P2P
/// gateway's Ed25519 key) here instead of in `gateways.json`.
///
/// Items stay on this device (no iCloud Keychain, not in backups restored elsewhere) and can be
/// read once the phone has been unlocked after a restart, so a reconnect while the screen is
/// locked still finds its token.
final class KeychainSecretStore: SecretStore, @unchecked Sendable {
    private let service: String

    private static let initializedKey = "angelos.keychainInitialized"

    init(service: String = "tech.route.angelos.secrets") {
        self.service = service
    }

    /// Creates the default Keychain store and clears any orphaned items left behind by a previous
    /// uninstall (iOS deletes `UserDefaults` and `Application Support` on uninstall, but preserves
    /// Keychain entries). An upgrade of an existing install keeps its `gateways.json`, so existing
    /// credentials are preserved untouched.
    static func makeDefault(
        service: String = "tech.route.angelos.secrets",
        configDirectory: URL = HermesAppModel.configDirectory(),
        defaults: UserDefaults = .standard
    ) -> KeychainSecretStore {
        let store = KeychainSecretStore(service: service)
        if !defaults.bool(forKey: initializedKey) {
            let registry = configDirectory.appendingPathComponent("gateways.json")
            if !FileManager.default.fileExists(atPath: registry.path) {
                store.clearAll()
            }
            defaults.set(true, forKey: initializedKey)
        }
        return store
    }

    func clearAll() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrSynchronizable as String: kCFBooleanFalse!,
        ]
        _ = SecItemDelete(query as CFDictionary)
    }

    func read(name: String) throws -> Data? {
        var query = itemQuery(name)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let data = result as? Data else {
                throw SecretStoreError.Unreadable(message: "the Keychain item holds no data")
            }
            return data
        case errSecItemNotFound:
            return nil
        default:
            throw SecretStoreError.Unreadable(message: Self.describe(status))
        }
    }

    func write(name: String, value: Data) throws {
        let query = itemQuery(name)
        let attributes: [String: Any] = [
            kSecValueData as String: value,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        var status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(attributes) { $1 } as CFDictionary, nil)
        }
        guard status == errSecSuccess else {
            throw SecretStoreError.Failed(message: Self.describe(status))
        }
    }

    func delete(name: String) throws {
        let status = SecItemDelete(itemQuery(name) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw SecretStoreError.Failed(message: Self.describe(status))
        }
    }

    private func itemQuery(_ name: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: name,
            kSecAttrSynchronizable as String: kCFBooleanFalse!,
        ]
    }

    private static func describe(_ status: OSStatus) -> String {
        let text = SecCopyErrorMessageString(status, nil) as String? ?? "unknown error"
        return "Keychain error \(status): \(text)"
    }
}
#endif
