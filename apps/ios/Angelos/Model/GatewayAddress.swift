import Foundation
import HermesCore
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

struct GatewayAddress: Equatable {
    static let defaultPath = "/api/ws"

    let secure: Bool?
    let hostPort: String
    let path: String

    static func parseAddress(_ input: String) -> GatewayAddress? {
        let address = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !address.isEmpty else {
            return GatewayAddress(secure: nil, hostPort: "", path: defaultPath)
        }

        var authorityAndPath = address[...]
        var secure: Bool? = nil
        if let separator = address.range(of: "://"),
           !address[..<separator.lowerBound].contains(where: { "/?#".contains($0) }) {
            switch address[..<separator.lowerBound].lowercased() {
            case "ws", "http": secure = false
            case "wss", "https": secure = true
            default: return nil
            }
            authorityAndPath = address[separator.upperBound...]
        }

        let authorityEnd = authorityAndPath.firstIndex(where: { "/?#".contains($0) })
            ?? authorityAndPath.endIndex
        let authority = authorityAndPath[..<authorityEnd]
        guard !authority.isEmpty,
              !authority.contains(where: { $0 == "@" || $0 == "\\" || $0.isWhitespace }) else { return nil }

        let pathAndQuery = authorityAndPath[authorityEnd...].prefix(while: { $0 != "#" })
        return GatewayAddress(secure: secure, hostPort: String(authority), path: normalizedPath(String(pathAndQuery)))
    }

    static func normalizedPath(_ input: String) -> String {
        let value = input.trimmingCharacters(in: .whitespacesAndNewlines)
        let queryStart = value.firstIndex(of: "?") ?? value.endIndex
        let path = value[..<queryStart]
        let query = value[queryStart...]
        if path.isEmpty || path == "/" { return defaultPath + String(query) }
        return value.hasPrefix("/") ? value : "/" + value
    }

    static func defaultSecure(_ hostPort: String) -> Bool {
        let host = hostWithoutPort(hostPort).lowercased()
        var ipv6 = in6_addr()
        if inet_pton(AF_INET6, host, &ipv6) == 1 {
            return withUnsafeBytes(of: &ipv6) { bytes in
                let loopback = bytes.prefix(15).allSatisfy { $0 == 0 } && bytes[15] == 1
                let uniqueLocal = (bytes[0] & 0xfe) == 0xfc
                let linkLocal = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80
                return !(loopback || uniqueLocal || linkLocal)
            }
        }

        var ipv4 = in_addr()
        if inet_pton(AF_INET, host, &ipv4) == 1 {
            return withUnsafeBytes(of: &ipv4) { bytes in
                switch (bytes[0], bytes[1]) {
                case (10, _), (172, 16...31), (192, 168), (127, _), (169, 254), (100, 64...127): return false
                default: return true
                }
            }
        }

        if host.isEmpty || host.contains(":") { return true }
        return host.contains(".") && ![".local", ".lan", ".home.arpa"].contains(where: { host.hasSuffix($0) })
    }

    static func compose(secure: Bool, hostPort: String, path: String) -> String {
        "\(secure ? "wss" : "ws")://\(hostPort)\(path)"
    }

    static func isLoopback(_ hostPort: String) -> Bool {
        let host = hostWithoutPort(hostPort).lowercased()
        if host == "localhost" { return true }
        var ipv6 = in6_addr()
        if inet_pton(AF_INET6, host, &ipv6) == 1 { return withUnsafeBytes(of: &ipv6) { $0.prefix(15).allSatisfy { $0 == 0 } && $0[15] == 1 } }
        var ipv4 = in_addr()
        return inet_pton(AF_INET, host, &ipv4) == 1 && withUnsafeBytes(of: &ipv4) { $0[0] == 127 }
    }

    /// D13: warn on non-HTTPS, non-loopback Password addresses (and public unencrypted token/ticket hosts).
    static func isInsecureHost(secure: Bool, hostPort: String, isPassword: Bool) -> Bool {
        !hostPort.isEmpty && !secure && (isPassword ? !isLoopback(hostPort) : defaultSecure(hostPort))
    }

    static func samePasswordTarget(_ a: GatewayConfig, _ b: GatewayConfig) -> Bool {
        a.connectionMode == .remote && b.connectionMode == .remote
            && passwordTarget(a).flatMap { ta in passwordTarget(b).map { ta == $0 } } == true
    }

    private static func passwordTarget(_ config: GatewayConfig) -> (Bool, String, Int, String, String?)? {
        guard let parsed = parseAddress(config.endpoint), !parsed.hostPort.isEmpty, let secure = parsed.secure else { return nil }
        let path = parsed.path.split(separator: "?", maxSplits: 1).first.map(String.init) ?? parsed.path
        guard let url = URL(string: "\(secure ? "https" : "http")://\(parsed.hostPort)\(path)")?.standardized,
              let host = url.host, !host.isEmpty else { return nil }
        let trimmed = url.path.replacingOccurrences(of: "/+$", with: "", options: .regularExpression)
        let prefix = trimmed.hasSuffix("/api/ws") ? String(trimmed.dropLast(7)) : trimmed
        let ca = config.pinnedCaPem?.trimmingCharacters(in: .whitespacesAndNewlines)
        return (secure, host.lowercased(), url.port ?? (secure ? 443 : 80), prefix, ca?.isEmpty == true ? nil : ca)
    }

    /// Clean host name extracted from a Direct address input for Server name prefill (D8).
    static func suggestedHost(_ input: String) -> String? {
        guard let parsed = parseAddress(input), !parsed.hostPort.isEmpty else { return nil }
        let host = hostWithoutPort(parsed.hostPort).trimmingCharacters(in: .whitespacesAndNewlines)
        return host.isEmpty ? nil : host
    }

    private static func hostWithoutPort(_ hostPort: String) -> String {
        if hostPort.hasPrefix("["), let closingBracket = hostPort.firstIndex(of: "]") {
            return String(hostPort[hostPort.index(after: hostPort.startIndex)..<closingBracket])
        }
        if let colon = hostPort.firstIndex(of: ":"), !hostPort[hostPort.index(after: colon)...].contains(":") {
            return String(hostPort[..<colon])
        }
        return hostPort
    }
}

/// Shared Server name + Operator name state for Add/Edit/Pair gateway forms (D7–D10).
struct GatewayFormIdentityState: Equatable, Sendable {
    private(set) var serverName: String
    private(set) var serverNameEdited: Bool
    var operatorName: String

    init(existing: GatewayConfig?, defaultOperatorName: String = "") {
        if let existing {
            self.serverName = existing.name
            self.serverNameEdited = true
            self.operatorName = existing.operatorName
        } else {
            self.serverName = ""
            self.serverNameEdited = false
            self.operatorName = defaultOperatorName.trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }

    var trimmedServerName: String {
        serverName.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var trimmedOperatorName: String {
        operatorName.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var isValid: Bool {
        !trimmedServerName.isEmpty && !trimmedOperatorName.isEmpty
    }

    var validationHint: String? {
        switch (trimmedServerName.isEmpty, trimmedOperatorName.isEmpty) {
        case (true, true): "Enter both a server name and an operator name."
        case (true, false): "Enter a server name."
        case (false, true): "Enter an operator name."
        case (false, false): nil
        }
    }

    mutating func userEditedServerName(_ value: String) {
        serverName = value
        serverNameEdited = true
    }

    /// Prefill server name from the current mode's source (D8) only while untouched.
    /// Never overwrites user input (typed or cleared) and never falls back to a fingerprint.
    mutating func applyPrefill(_ value: String?) {
        guard !serverNameEdited else { return }
        serverName = value?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    }

    /// Re-sync untouched server name when switching between P2P, Direct, and SSH tabs (D8).
    mutating func syncForModeSwitch(
        mode: GatewayConfig.ConnectionMode,
        directAddress: String,
        sshHost: String,
        p2pNameHint: String?
    ) {
        let value: String? = switch mode {
        case .remote: GatewayAddress.suggestedHost(directAddress)
        case .ssh: sshHost
        case .p2p: p2pNameHint
        }
        applyPrefill(value)
    }
}
