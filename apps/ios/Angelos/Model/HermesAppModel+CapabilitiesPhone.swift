import Foundation
import HermesCore

/// A detail of the phone's Capabilities page: pushed over the list on an iPhone, beside it on an
/// iPad (Android's `ListDetail`, `CapabilitiesScreen.kt`).
enum CapabilityDetail: Hashable, Sendable {
    case skill(String)
    case toolset(String)
    case connector(String)
    case mcpServer(String)
}

/// What a connector offers (desktop `connectors-tab.tsx`, `connect-element.tsx`).
enum ConnectorPhase: Equatable, Sendable {
    /// No account yet, or a sign-in that never finished: Connect.
    case notConnected
    /// A sign-in this app opened and follows: Open Sign-in Again, Stop Waiting.
    case waiting
    /// Connected: Reconnect, and its accounts.
    case connected
    /// Its account `failed`, `expired` or was `revoked`, and why: Reconnect.
    case needsReconnect(String)
}

/// A Hub skill's row (`HubSkillRow`): installed here, being installed, or offered, with why the
/// last try did not install it.
enum HubRowState: Equatable, Sendable {
    case installed
    case installing
    case available(failure: String?)
}

/// The Skills tab's bulk switches, over every installed skill (`skills-tab.tsx:238-250`).
enum SkillBulkChange: CaseIterable, Sendable {
    case allOn, allOff, unusedOff

    var title: String {
        switch self {
        case .allOn: "Turn All On"
        case .allOff: "Turn All Off"
        case .unusedOff: "Turn Off Unused"
        }
    }
}

/// The phone's Capabilities page (Settings ▸ Capabilities, `CapabilitiesView`), pushed on the
/// Settings tab's stack where the Mac showed a sheet, as Android shows a destination
/// (`CapabilitiesController.enter`, `close`). The page and the details pushed over it count as one
/// screen, left once none of them shows; a push or a pop usually shows the next screen before the
/// last one goes, and the leave waits a moment in case it does not.
extension HermesAppModel {
    /// The toolset whose detail holds the terminal backend picker (`toolset-detail.tsx:80-86`).
    static let terminalToolset = "terminal"

    // MARK: - On screen

    /// A Capabilities screen came on screen: the page, or a detail pushed over it. The first one
    /// enters the page.
    func capabilityScreenAppeared() {
        capabilityTasks.leaving?.cancel()
        capabilityTasks.leaving = nil
        capabilityTasks.screensShown += 1
        if !capabilities.shown { enterCapabilities() }
    }

    /// A Capabilities screen went. With none left (Back to Settings, another tab) the page is left
    /// after `grace`, unless one comes back meanwhile.
    func capabilityScreenDisappeared(grace: Duration = .milliseconds(400)) {
        capabilityTasks.screensShown = max(capabilityTasks.screensShown - 1, 0)
        guard capabilityTasks.screensShown == 0 else { return }
        capabilityTasks.leaving?.cancel()
        capabilityTasks.leaving = Task { [weak self] in
            try? await Task.sleep(for: grace)
            guard let self, !Task.isCancelled, self.capabilityTasks.screensShown == 0 else { return }
            self.capabilityTasks.leaving = nil
            self.leaveCapabilities()
        }
    }

    /// The page came on screen (Android's `enter`). Its scope: the one chosen last while it is
    /// still offered, else the chat on screen's profile, else the profile the focused gateway lists
    /// chats for, else the first one offered. A scope that stays is read again; another starts over.
    func enterCapabilities(tab: CapabilityTab? = nil) {
        capabilities.shown = true
        if let tab { capabilities.tab = tab }
        guard capabilities.pluginInstall?.isInstalling != true else { return }
        let offered = capabilityScopeOptions.map(\.scope)
        if let scope = capabilities.scope, gateway(scope.gatewayId) != nil, !isConnected(scope.gatewayId) { return }
        let onScreen = focusedTab.map { ProfileScope(gatewayId: $0.gatewayId, profile: $0.profile) }
        let listed = activeGateway.map { ProfileScope(gatewayId: $0.id, profile: selectedProfile(for: $0.id)) }
        let scope = [capabilities.scope, onScreen, listed].compactMap { $0 }.first { offered.contains($0) } ?? offered.first
        if scope != capabilities.scope {
            setCapabilityScope(scope)
        } else {
            refreshSelectedCapabilities()
        }
    }

    /// The page was left (Android's `close`): as `closeCapabilities`, but a plugin install on the
    /// wire is kept whole, so its answer still lands and its sheet shows again on return. Otherwise
    /// the lists read stay for the return while nothing goes on: answers still out are dropped, a
    /// sign-in is no longer followed (the list read on return shows how it ended), a Hub install is
    /// no longer tailed, and what was loading or asking goes.
    func leaveCapabilities() {
        if capabilities.pluginInstall?.isInstalling == true {
            // Keep the in-flight plugin install alive so its outcome still lands, while cancelling
            // unrelated connector/hub polls and pending read tasks.
            capabilities.shown = false
            for poll in capabilityTasks.operationPolls.values { poll.cancel() }
            capabilityTasks.operationPolls.removeAll()
            for delay in capabilityTasks.pollDelays.values { delay.cancel() }
            capabilityTasks.pollDelays.removeAll()
            capabilityTasks.hubActionRequests.removeAll()
            capabilities.operations = [:]
            capabilities.hubActions = capabilities.hubActions.filter { !$0.value.running }
            return
        }
        closeCapabilities()
        capabilities.operations = [:]
        clearCapabilityConfirmation()
        closeHubPreview()
        closeMcpForm()
        capabilities.hubActions = capabilities.hubActions.filter { !$0.value.running }
        capabilities.skillContents = capabilities.skillContents.filter { !$0.value.isLoading }
        capabilities.mcpTests = capabilities.mcpTests.filter { !$0.value.isLoading }
        capabilities.connectorTools = capabilities.connectorTools.filter { !$0.value.isLoading }
        if capabilities.hubResults?.isLoading == true { capabilities.hubResults = nil }
    }

    /// The scopes on offer changed while the page shows (a gateway connected, dropped or was
    /// removed, or its profiles changed). A scope whose gateway is only down for now stays (the tab
    /// says it is not connected) and is read again once it is back; one whose gateway was removed,
    /// or that its connected gateway no longer lists, gives way as on entering.
    func capabilityScopeOptionsChanged(from old: [CapabilityScopeOption], to new: [CapabilityScopeOption]) {
        guard capabilities.shown, capabilities.pluginInstall?.isInstalling != true else { return }
        guard let scope = capabilities.scope else {
            if !new.isEmpty { enterCapabilities() }
            return
        }
        if new.contains(where: { $0.scope == scope }) {
            if !old.contains(where: { $0.scope == scope }) { refreshSelectedCapabilities() }
        } else { reconcileCapabilityScope() }
    }

    func reconcileCapabilityScope() {
        guard capabilities.shown, capabilities.pluginInstall?.isInstalling != true,
              let scope = capabilities.scope, !capabilityScopeOptions.contains(where: { $0.scope == scope }),
              gateway(scope.gatewayId) == nil || isConnected(scope.gatewayId) else { return }
        enterCapabilities()
    }

    /// The scope as the selector names it; one whose gateway is down is named by both.
    var capabilityScopeLabel: String? {
        guard let scope = capabilities.scope else { return nil }
        if let option = capabilityScopeOptions.first(where: { $0.scope == scope }) { return option.label }
        return "\(gateway(scope.gatewayId)?.name ?? scope.gatewayId) · \(scope.profile)"
    }

    // MARK: - Details

    /// A detail came on screen, or went (`nil`): a skill's SKILL.md is read for it and a
    /// connector's tools listed. The selections the Mac kept follow it, so a scope change clears
    /// them.
    func showCapabilityDetail(_ detail: CapabilityDetail?) {
        capabilities.selectedSkill = nil
        capabilities.selectedToolset = nil
        guard let scope = capabilities.scope else { return }
        let generation = capabilityTasks.generation
        switch detail {
        case .skill(let name):
            capabilities.selectedSkill = name
            Task {
                guard stillScoped(scope, generation), capabilities.selectedSkill == name else { return }
                await selectSkill(name)
            }
        case .toolset(let name):
            capabilities.selectedToolset = name
        case .connector(let slug):
            Task {
                guard stillScoped(scope, generation) else { return }
                await loadConnectorTools(slug)
            }
        case .mcpServer, nil:
            break
        }
    }

    /// A detail's title: the skill's, server's or connector's name, the toolset's label.
    func capabilityDetailTitle(_ detail: CapabilityDetail) -> String {
        switch detail {
        case .skill(let name), .mcpServer(let name):
            return name
        case .connector(let slug):
            return slug
        case .toolset(let name):
            let label = capabilities.toolsets?.value?.first { $0.name == name }?.label ?? ""
            return label.isEmpty ? name : label
        }
    }

    // MARK: - The search field, on every tab

    private func matchesCapabilityQuery(_ fields: [String]) -> Bool {
        let query = capabilities.query.trimmingCharacters(in: .whitespaces).lowercased()
        return query.isEmpty || fields.contains { $0.lowercased().contains(query) }
    }

    /// Plugins matching the search: name, description, registry key, source or one of its tools.
    var filteredBackendPlugins: [BackendPlugin] {
        (capabilities.plugins?.value ?? []).filter { matchesCapabilityQuery([$0.name, $0.description, $0.key, $0.source] + $0.tools) }
    }

    /// Connectors matching the search: slug, status or one of its accounts' names.
    var filteredConnectors: [ConnectorInfo] {
        (capabilities.connectors?.value?.connectors ?? []).filter { info in
            matchesCapabilityQuery([info.slug, info.status ?? ""] + connectorAccounts(info.slug).map(\.label))
        }
    }

    /// MCP servers matching the search: name, address, command, or the plugin that provides one.
    var filteredMcpServers: [McpServer] {
        (capabilities.mcp?.value ?? []).filter { matchesCapabilityQuery([$0.name, Self.mcpServerSummary($0), $0.plugin ?? ""]) }
    }

    /// The MCP catalog's entries this profile has no server for yet, matching the search.
    var availableMcpCatalog: [McpCatalogEntry] {
        let have = Set((capabilities.mcp?.value ?? []).map(\.name))
        return capabilities.mcpCatalog.filter { !$0.installed && !have.contains($0.name) && matchesCapabilityQuery([$0.name, $0.description]) }
    }

    // MARK: - Skills and the Hub

    func hubRowState(_ skill: HubSkill) -> HubRowState {
        let action = capabilities.hubActions[skill.identifier]
        if action?.running == true { return .installing }
        let installedHere = capabilities.skills?.value?.contains { $0.name == skill.name }
        if skill.installed || installedHere == true { return .installed }
        if installedHere == nil, action?.kind == .install, action?.succeeded == true { return .installed }
        return .available(failure: action?.failure)
    }

    /// The installed skills a bulk switch changes: those not on already, those on, or those on
    /// that were never used (`disableUnused`).
    func skillNames(for change: SkillBulkChange) -> [String] {
        let rows = capabilities.skills?.value ?? []
        switch change {
        case .allOn: return rows.filter { !$0.enabled }.map(\.name)
        case .allOff: return rows.filter(\.enabled).map(\.name)
        case .unusedOff: return rows.filter { $0.enabled && $0.usage == 0 }.map(\.name)
        }
    }

    func applySkillBulkChange(_ change: SkillBulkChange) async {
        await setSkillsEnabled(skillNames(for: change), change == .allOn)
    }

    // MARK: - Tools

    /// What a terminal backend still needs (`TerminalBackendPanel`): its status unless ready, and
    /// the gateway's detail; `nil` for a ready one with nothing to say.
    static func terminalBackendNote(_ backend: TerminalBackend) -> String? {
        var parts: [String] = []
        if backend.status != "ready" {
            let words = backend.status.replacingOccurrences(of: "_", with: " ")
            parts.append(words.prefix(1).uppercased() + words.dropFirst())
        }
        if let detail = backend.detail?.trimmingCharacters(in: .whitespacesAndNewlines), !detail.isEmpty {
            parts.append(detail)
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    // MARK: - Connectors

    func connectorAccounts(_ slug: String) -> [ConnectorAccount] {
        capabilities.accounts.filter { $0.connector == slug }
    }

    func connectorPhase(_ info: ConnectorInfo) -> ConnectorPhase {
        if capabilities.operations[info.slug] != nil { return .waiting }
        if info.connected { return .connected }
        if let status = info.status, ["failed", "expired", "revoked"].contains(status) {
            return .needsReconnect(info.statusReason.map { "\(status.capitalized): \($0)" } ?? status.capitalized)
        }
        return .notConnected
    }

    /// The line under a connector's name.
    func connectorStatusText(_ info: ConnectorInfo) -> String {
        switch connectorPhase(info) {
        case .waiting:
            return "Waiting for you to sign in…"
        case .connected:
            let count = connectorAccounts(info.slug).count
            return count > 1 ? "Connected · \(count) accounts" : "Connected"
        case .needsReconnect(let why):
            return why
        case .notConnected:
            switch info.status ?? "" {
            case "pending": return "Sign-in not finished"
            case "inactive": return "Inactive"
            default: return "Not connected"
            }
        }
    }

    // MARK: - MCP servers

    /// Only the editor gets the raw address and argument values.
    static func mcpServerSummary(_ server: McpServer) -> String {
        if let url = server.url, !url.isEmpty { return redactedMcpAddress(url) }
        var summary = [server.command ?? ""].map { $0.contains("://") ? redactedMcpAddress($0) : $0 }
        var redactNext = false
        for argument in server.args {
            if redactNext {
                summary.append("•••")
                redactNext = false
                continue
            }
            if argument.hasPrefix("-"), let flag = argument.split(whereSeparator: \.isWhitespace).first,
               !flag.contains("="), isSensitiveMcpArgumentName(String(flag)) {
                redactNext = argument.trimmingCharacters(in: .whitespacesAndNewlines) == String(flag)
                summary.append(redactNext ? String(flag) : "\(flag) •••")
            } else if let scheme = argument.range(of: "://"), !argument[..<scheme.lowerBound].contains("=") {
                summary.append(redactedMcpAddress(argument))
            } else if let safeHeader = redactedMcpHeader(argument) {
                summary.append(safeHeader.redacted)
                if safeHeader.expectsAuthToken { redactNext = true }
            } else if let separator = argument.firstIndex(of: "=") {
                let name = String(argument[..<separator])
                if isSensitiveMcpArgumentName(name) {
                    summary.append("\(name)=•••")
                } else {
                    let value = String(argument[argument.index(after: separator)...])
                    if value.contains("://") {
                        summary.append("\(name)=\(redactedMcpAddress(value))")
                    } else if let safeHeader = redactedMcpHeader(value) {
                        summary.append("\(name)=\(safeHeader.redacted)")
                        if safeHeader.expectsAuthToken { redactNext = true }
                    } else if let innerSep = value.firstIndex(of: "="),
                              isSensitiveMcpArgumentName(String(value[..<innerSep])) {
                        summary.append("\(name)=\(value[..<innerSep])=•••")
                    } else if looksLikeSecretValue(value) {
                        summary.append("\(name)=•••")
                    } else {
                        summary.append(argument)
                    }
                }
            } else if looksLikeSecretValue(argument) {
                summary.append("•••")
            } else {
                summary.append(argument)
            }
        }
        return summary.filter { !$0.isEmpty }.joined(separator: " ")
    }

    private static func isSensitiveMcpArgumentName(_ name: String) -> Bool {
        let upper = name.uppercased()
        return ["KEY", "TOKEN", "SECRET", "PASSWORD", "AUTHORIZATION", "CREDENTIAL", "COOKIE"].contains { upper.contains($0) }
    }

    /// Recognizes secret value shapes (provider tokens, AWS access keys, JWTs, auth schemes) so
    /// leaked secrets are still redacted even without a sensitive key name.
    private static func looksLikeSecretValue(_ raw: String) -> Bool {
        let token = raw.trimmingCharacters(in: CharacterSet(charactersIn: ".,;()[]{}\"'<>"))
        guard token.count >= 8 else { return false }
        let lower = token.lowercased()
        if lower.hasPrefix("bearer ") || lower.hasPrefix("basic ") {
            return true
        }
        let prefixes = [
            "sk-", "sk_live_", "sk_test_", "rk_live_", "rk_test_", "pk_live_",
            "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_",
            "glpat-", "xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-",
            "hf_", "npm_", "AIza", "SG.",
        ]
        if prefixes.contains(where: { token.hasPrefix($0) && token.count >= $0.count + 6 }) {
            return true
        }
        if (token.hasPrefix("AKIA") || token.hasPrefix("ASIA")), token.count == 20,
           token.unicodeScalars.allSatisfy({ (65...90).contains($0.value) || (48...57).contains($0.value) }) {
            return true
        }
        if token.hasPrefix("eyJ") {
            let parts = token.split(separator: ".", omittingEmptySubsequences: false)
            if parts.count == 3, parts[1].hasPrefix("eyJ"), parts[2].count >= 4 {
                return true
            }
        }
        return false
    }

    private static func isAuthSchemeWord(_ value: String, headerName: String) -> Bool {
        guard !value.isEmpty, value.count <= 24 else { return false }
        let lower = value.lowercased()
        if ["bearer", "basic", "token", "digest", "bot", "oauth", "apikey", "api-key", "ssws", "jwt", "negotiate", "ntlm", "hoba", "mutual", "vapid"].contains(lower) {
            return true
        }
        // Authorization / Proxy-Authorization headers use `<scheme> <credentials>` syntax,
        // so any single alphabetic/hyphen scheme word expects a following credential token.
        if headerName.uppercased().contains("AUTHORIZATION") {
            return value.unicodeScalars.allSatisfy {
                (65...90).contains($0.value) || (97...122).contains($0.value) || $0.value == 0x2D
            }
        }
        return false
    }

    private static func redactedMcpHeader(_ argument: String) -> (redacted: String, expectsAuthToken: Bool)? {
        guard let separator = argument.firstIndex(of: ":") else { return nil }
        let name = argument[..<separator].trimmingCharacters(in: .whitespaces)
        guard !name.contains("="),
              !name.contains(where: \.isWhitespace),
              !name.contains(where: { "\"'{},[]".contains($0) }),
              isSensitiveMcpArgumentName(name)
        else { return nil }
        let afterColon = argument[argument.index(after: separator)...].trimmingCharacters(in: .whitespaces)
        return ("\(name): •••", isAuthSchemeWord(afterColon, headerName: name))
    }

    /// Scrub quoted JSON key/value pairs whose key is sensitive (e.g. `{"authorization":"Bearer x"}`,
    /// `{"api_key": "sk-..."}`) or whose quoted value matches a known secret shape.
    private static func redactMcpJsonSecrets(_ text: String) -> String {
        guard text.contains("\"") && text.contains(":") else { return text }
        var out = ""
        out.reserveCapacity(text.count)
        var i = text.startIndex
        while i < text.endIndex {
            if text[i] != "\"" {
                out.append(text[i])
                i = text.index(after: i)
                continue
            }
            // Scan quoted key string.
            let keyStart = i
            i = text.index(after: i)
            var escaped = false
            var keyContent = ""
            var closedKey = false
            while i < text.endIndex {
                let ch = text[i]
                i = text.index(after: i)
                if escaped {
                    keyContent.append(ch)
                    escaped = false
                } else if ch == "\\" {
                    keyContent.append(ch)
                    escaped = true
                } else if ch == "\"" {
                    closedKey = true
                    break
                } else {
                    keyContent.append(ch)
                }
            }
            guard closedKey else {
                out += text[keyStart..<i]
                continue
            }
            let sensitiveKey = isSensitiveMcpArgumentName(keyContent)
            // Check for optional whitespace, ':', optional whitespace, then a quoted string value.
            var j = i
            while j < text.endIndex, text[j] == " " || text[j] == "\t" { j = text.index(after: j) }
            guard j < text.endIndex, text[j] == ":" else {
                out += text[keyStart..<i]
                continue
            }
            j = text.index(after: j)
            while j < text.endIndex, text[j] == " " || text[j] == "\t" { j = text.index(after: j) }
            guard j < text.endIndex, text[j] == "\"" else {
                out += text[keyStart..<i]
                continue
            }
            let prefixEnd = j
            j = text.index(after: j)
            escaped = false
            var valueContent = ""
            var closedValue = false
            while j < text.endIndex {
                let ch = text[j]
                j = text.index(after: j)
                if escaped {
                    valueContent.append(ch)
                    escaped = false
                } else if ch == "\\" {
                    valueContent.append(ch)
                    escaped = true
                } else if ch == "\"" {
                    closedValue = true
                    break
                } else {
                    valueContent.append(ch)
                }
            }
            guard closedValue else {
                out += text[keyStart..<i]
                continue
            }
            if sensitiveKey || looksLikeSecretValue(valueContent) {
                out += text[keyStart..<prefixEnd]
                out += "\"•••\""
            } else {
                out += text[keyStart..<j]
            }
            i = j
        }
        return out
    }

    /// Scrub a free-form message (a server test's error) the way a summary scrubs its address and
    /// arguments: a gateway error can echo URLs, JSON payloads, headers, flags, or env assignments with secrets.
    static func redactedMcpText(_ text: String) -> String {
        let stopChars: Set<Character> = ["\"", "'", "<", ">", "(", ")", "[", "]", "{", "}", ",", ";"]
        var urlScrubbed = ""
        var rest = text[...]
        while let scheme = rest.range(of: "://") {
            var start = scheme.lowerBound
            while start > rest.startIndex {
                let prev = rest.index(before: start)
                let ch = rest[prev]
                if ch.isWhitespace || stopChars.contains(ch) { break }
                start = prev
            }
            var end = scheme.upperBound
            while end < rest.endIndex {
                let ch = rest[end]
                if ch.isWhitespace || stopChars.contains(ch) { break }
                end = rest.index(after: end)
            }
            urlScrubbed += rest[..<start] + redactedMcpAddress(String(rest[start..<end]))
            rest = rest[end...]
        }
        urlScrubbed += rest
        let jsonScrubbed = redactMcpJsonSecrets(urlScrubbed)

        return jsonScrubbed.unicodeScalars.split(separator: "\n", omittingEmptySubsequences: false).map { rawScalars -> String in
            let rawLine = String(rawScalars)
            let hasCR = rawLine.unicodeScalars.last == "\r"
            let line = hasCR ? String(rawLine.unicodeScalars.dropLast()) : rawLine
            let suffix = hasCR ? "\r" : ""
            let leading = line.prefix { $0 == " " || $0 == "\t" }
            let body = String(line.dropFirst(leading.count))
            if let safeLineHeader = redactedMcpHeader(body) {
                return String(leading) + safeLineHeader.redacted + suffix
            }
            return redactMcpLineTokens(line) + suffix
        }.joined(separator: "\n")
    }

    private static func redactMcpLineTokens(_ line: String) -> String {
        enum State { case normal, redactNextValue, afterHeaderColon(String), skipAfterAuthScheme }
        var state: State = .normal
        var out = ""
        var index = line.startIndex
        while index < line.endIndex {
            if line[index].isWhitespace {
                let start = index
                while index < line.endIndex, line[index].isWhitespace { index = line.index(after: index) }
                if case .skipAfterAuthScheme = state {
                    continue
                }
                out += line[start..<index]
                continue
            }
            let start = index
            while index < line.endIndex, !line[index].isWhitespace { index = line.index(after: index) }
            let token = String(line[start..<index])
            switch state {
            case .skipAfterAuthScheme:
                state = .normal
                continue
            case .redactNextValue:
                out += "•••"
                state = .normal
                continue
            case .afterHeaderColon(let headerName):
                if isAuthSchemeWord(token, headerName: headerName) {
                    out += "•••"
                    state = .skipAfterAuthScheme
                } else {
                    out += "•••"
                    state = .normal
                }
                continue
            case .normal:
                break
            }

            if token.hasPrefix("-"), !token.contains("="), isSensitiveMcpArgumentName(token) {
                out += token
                state = .redactNextValue
            } else if token.lowercased() == "bearer" || token.lowercased() == "basic" {
                out += token
                state = .redactNextValue
            } else if token.hasSuffix(":"), token.count > 1,
                      !token.contains(where: { "\"'{},[]".contains($0) }),
                      isSensitiveMcpArgumentName(String(token.dropLast())) {
                out += token
                state = .afterHeaderColon(String(token.dropLast()))
            } else if let safeHeader = redactedMcpHeader(token) {
                out += safeHeader.redacted
                if safeHeader.expectsAuthToken {
                    state = .skipAfterAuthScheme
                }
            } else if let separator = token.firstIndex(of: "=") {
                let name = String(token[..<separator])
                let value = String(token[token.index(after: separator)...])
                if isSensitiveMcpArgumentName(name) {
                    out += "\(name)=•••"
                } else if let innerSep = value.firstIndex(of: "="),
                          isSensitiveMcpArgumentName(String(value[..<innerSep])) {
                    out += "\(name)=\(value[..<innerSep])=•••"
                } else if let safeHeader = redactedMcpHeader(value) {
                    out += "\(name)=\(safeHeader.redacted)"
                    if safeHeader.expectsAuthToken {
                        state = .skipAfterAuthScheme
                    }
                } else if looksLikeSecretValue(value) {
                    out += "\(name)=•••"
                } else {
                    out += token
                }
            } else if looksLikeSecretValue(token) {
                out += "•••"
            } else {
                out += token
            }
        }
        return out
    }

    private static func redactedMcpAddress(_ address: String) -> String {
        guard var url = URLComponents(string: address), url.scheme != nil, url.host != nil else { return "Address hidden" }
        url.user = nil
        url.password = nil
        url.query = nil
        url.fragment = nil
        return url.string ?? "Address hidden"
    }

    /// The server can be turned on or off and edited here: not a plugin's (the plugin owns it), on
    /// a gateway whose credential reads REST (`mcpRestUnavailable`).
    func canChangeMcpServer(_ server: McpServer) -> Bool {
        server.plugin == nil && mcpRestUnavailable == nil
    }

    /// A server's last test, as its detail says it (`testMcpServer`).
    static func mcpTestSummary(_ outcome: McpTestOutcome) -> String {
        if outcome.ok {
            let count = outcome.tools.count
            return "Connected: \(count == 1 ? "1 tool" : "\(count) tools")"
        }
        if outcome.oauthNeeded { return "It needs an OAuth sign-in, which this app does not do yet." }
        return outcome.error.map(redactedMcpText) ?? "The server did not answer."
    }

    /// `setMcpEnabled`, with the server's row busy until the list is read again (the toggle is not
    /// painted first: the gateway's answer is what it shows).
    func toggleMcpServer(_ server: McpServer, _ enabled: Bool) async {
        let key = "mcp:\(server.name)"
        guard let scope = capabilities.scope, !capabilities.busy.contains(key) else { return }
        let generation = capabilityTasks.generation
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        await setMcpEnabled(server, enabled)
    }

    /// `addMcpFromCatalog`, with the entry's row busy while it is added, keyed and tested.
    func addMcpCatalogEntry(_ entry: McpCatalogEntry, keys: [String: String] = [:]) async {
        let key = "catalog:\(entry.name)"
        guard let scope = capabilities.scope, !capabilities.busy.contains(key) else { return }
        let generation = capabilityTasks.generation
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        await addMcpFromCatalog(entry, keys: keys)
    }

    // MARK: - Plugin install

    /// Back from the install's review to its source, kept to change (not while it inspects or
    /// installs).
    func pluginInstallBack() {
        guard let review = capabilities.pluginInstall?.review, !review.probing, !review.installing else { return }
        capabilities.pluginInstall?.step = .enterSource
    }
}
