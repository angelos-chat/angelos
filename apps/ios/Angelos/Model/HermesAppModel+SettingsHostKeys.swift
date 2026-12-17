import Foundation
import HermesCore

/// Settings ▸ SSH host keys (Android's `SshHostKeysPane`): the SSH hosts this device trusts, as the
/// core's SSH client pinned them when the owner accepted their key, each to forget. A forgotten
/// host asks for its key again on its next connection. The device's own list: no gateway is read.
struct SettingsHostKeysState {
    /// The pinned keys, in the core's order (by host, then port); nil until the first read.
    var keys: [SshHostKey]?
    /// The last read or forget that failed. A failed read keeps the list it had.
    var error: String?
}

extension SshHostKey {
    /// The host and port a key is pinned for, as its row and the question about it name it.
    var hostAndPort: String { "\(host):\(port)" }
}

extension HermesAppModel {
    /// Read the pinned keys (the page shows, or a forget finished). A small folder of the core's,
    /// read where the owner looks, as the SSH prompt's forget is.
    func loadSshHostKeys() {
        do {
            settings.hostKeys.keys = try client.listSshHostKeys()
            settings.hostKeys.error = nil
        } catch {
            settings.hostKeys.error = error.hermesMessage
        }
    }

    /// Forget one host's key, once the owner confirmed. The list is read again either way; a
    /// forget that failed (the host's key is being saved by a connection right now) says why.
    @discardableResult
    func forgetSshHostKey(_ key: SshHostKey) -> Bool {
        do {
            try client.forgetSshHostKey(host: key.host, port: key.port)
        } catch {
            let message = error.hermesMessage
            loadSshHostKeys()
            settings.hostKeys.error = message
            return false
        }
        loadSshHostKeys()
        return true
    }
}
