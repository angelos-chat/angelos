import Foundation
import HermesCore

// MARK: - Command Center (`app/command-center/index.tsx`, `web_routers/status.py`, `analytics.py`)

enum CommandCenterTab: String, CaseIterable, Identifiable, Sendable {
    case overview, logs, usage, system, curator

    var id: String { rawValue }

    var title: String {
        switch self {
        case .overview: "Overview"
        case .logs: "Logs"
        case .usage: "Usage"
        case .system: "System"
        case .curator: "Curator"
        }
    }
}

enum ForeignSessionSourceFilter: String, CaseIterable, Identifiable, Sendable {
    case all, claude, codex

    var id: String { rawValue }

    var title: String {
        switch self {
        case .all: "All"
        case .claude: "Claude Code"
        case .codex: "Codex"
        }
    }

    var rpcSource: String? {
        self == .all ? nil : rawValue
    }
}

struct DroppedCapabilityNote: Identifiable, Sendable {
    let id: String
    let title: String
    let reason: String
}

/// Pure connector state for Command Center (no host lifecycle/doctor/backup/update).
struct CommandCenterState: Sendable {
    static let droppedCapabilities: [DroppedCapabilityNote] = [
        DroppedCapabilityNote(
            id: "lifecycle",
            title: "Gateway Start / Stop / Restart",
            reason: "This app is a pure connector; manage gateway process lifecycle on the gateway host."
        ),
        DroppedCapabilityNote(
            id: "ops-cli",
            title: "Doctor, Security Audit & Backup",
            reason: "Local CLI ops and raw shell commands (`cli.exec`) are intentionally omitted from the native client."
        ),
        DroppedCapabilityNote(
            id: "self-update",
            title: "Hermes Self-Update & Local Models",
            reason: "Host runtime upgrades, llama.cpp management, and web-access server controls stay on the gateway host."
        ),
    ]

    var shown = false
    var scope: ProfileScope?
    var tab: CommandCenterTab = .overview
    var status: LoadState<GatewayStatusSummary>?
    var systemStats: LoadState<GatewaySystemStats>?
    var logs: LoadState<GatewayLogsResponse>?
    var analytics: LoadState<GatewayAnalytics>?
    var curator: LoadState<CuratorStatus>?

    var logFile = "agent"
    var logLevel = "ALL"
    var logComponent = ""
    var logLines: UInt32 = 200
    var logSearch = ""
    var analyticsDays: UInt32 = 30
    var curatorBusy = false
    var curatorNotice: String?
}

/// State for `session.foreign.*` discovery, bounded preview, and idempotent import (`app/session-import/`).
struct SessionImportState: Sendable {
    var shown = false
    var scope: ProfileScope?
    var source: ForeignSessionSourceFilter = .all
    var search = ""
    var rows: [ForeignSessionRow] = []
    var listLoad: LoadState<ForeignSessionPage>?
    var host: String?
    var nextOffset: UInt32?
    var unreadable: UInt32 = 0
    var loadingMore = false
    var selectedId: String?
    var preview: LoadState<ForeignSessionPreview>?
    var importing = false
    var error: String?

    var filteredRows: [ForeignSessionRow] {
        let q = search.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return rows }
        return rows.filter { row in
            row.title.lowercased().contains(q)
                || row.excerpt.lowercased().contains(q)
                || (row.cwd?.lowercased().contains(q) ?? false)
                || row.label.lowercased().contains(q)
        }
    }

    var selectedRow: ForeignSessionRow? {
        guard let selectedId else { return nil }
        return rows.first { $0.id == selectedId }
    }
}

final class OpsTasks {
    var ccGeneration = 0
    var importGeneration = 0
    var previewGeneration = 0
}

extension HermesAppModel {
    private func preferredOpsScope(requested: ProfileScope?) -> ProfileScope? {
        let options = capabilityScopeOptions.map(\.scope)
        let focused = focusedTab.map { ProfileScope(gatewayId: $0.gatewayId, profile: $0.profile) }
        return [requested, focused].compactMap { $0 }.first(where: { options.contains($0) }) ?? options.first
    }

    // MARK: - Command Center

    func showCommandCenter(scope requested: ProfileScope? = nil, tab: CommandCenterTab? = nil) {
        guard opensSheetsNow, canShowCapabilities else { return }
        let scope = preferredOpsScope(requested: requested)
        if let tab { commandCenter.tab = tab }
        commandCenter.shown = true
        if scope != commandCenter.scope || commandCenter.status == nil {
            setCommandCenterScope(scope)
        } else {
            Task { await loadCommandCenterTab(commandCenter.tab) }
        }
    }

    func closeCommandCenter() {
        commandCenter.shown = false
        opsTasks.ccGeneration &+= 1
    }

    func setCommandCenterScope(_ scope: ProfileScope?) {
        commandCenter.scope = scope
        commandCenter.status = nil
        commandCenter.systemStats = nil
        commandCenter.logs = nil
        commandCenter.analytics = nil
        commandCenter.curator = nil
        commandCenter.curatorNotice = nil
        opsTasks.ccGeneration &+= 1
        guard commandCenter.shown, scope != nil else { return }
        Task { await loadCommandCenterTab(commandCenter.tab) }
    }

    func selectCommandCenterTab(_ tab: CommandCenterTab) {
        commandCenter.tab = tab
        Task { await loadCommandCenterTab(tab) }
    }

    func loadCommandCenterTab(_ tab: CommandCenterTab, force: Bool = false) async {
        guard commandCenter.shown, let scope = commandCenter.scope else { return }
        guard isConnected(scope.gatewayId) else {
            lastError = "Gateway is not connected."
            return
        }
        let gen = opsTasks.ccGeneration
        switch tab {
        case .overview:
            if !force, case .loaded? = commandCenter.status { return }
            commandCenter.status = .loading
            do {
                let s = try await client.gatewayStatus(gatewayId: scope.gatewayId, profile: scope.profile)
                guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
                commandCenter.status = .loaded(s)
            } catch {
                guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
                commandCenter.status = .failed(error.hermesMessage)
            }
        case .system:
            if !force, case .loaded? = commandCenter.systemStats { return }
            commandCenter.systemStats = .loading
            do {
                let stats = try await client.systemStats(gatewayId: scope.gatewayId, profile: scope.profile)
                guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
                commandCenter.systemStats = .loaded(stats)
            } catch {
                guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
                commandCenter.systemStats = .failed(error.hermesMessage)
            }
        case .logs:
            await refreshCommandCenterLogs()
        case .usage:
            await loadCommandCenterAnalytics(days: commandCenter.analyticsDays, force: force)
        case .curator:
            if !force, case .loaded? = commandCenter.curator { return }
            commandCenter.curator = .loading
            do {
                let st = try await client.curatorStatus(gatewayId: scope.gatewayId, profile: scope.profile)
                guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
                commandCenter.curator = .loaded(st)
            } catch {
                guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
                commandCenter.curator = .failed(error.hermesMessage)
            }
        }
    }

    func refreshCommandCenterLogs() async {
        guard let scope = commandCenter.scope, isConnected(scope.gatewayId) else { return }
        let gen = opsTasks.ccGeneration
        commandCenter.logs = .loading
        let comp = commandCenter.logComponent.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let res = try await client.gatewayLogs(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                file: commandCenter.logFile,
                level: commandCenter.logLevel == "ALL" ? nil : commandCenter.logLevel,
                component: comp.isEmpty ? nil : comp,
                lines: commandCenter.logLines,
                search: commandCenter.logSearch.trimmingCharacters(in: .whitespacesAndNewlines)
            )
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            commandCenter.logs = .loaded(res)
        } catch {
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            commandCenter.logs = .failed(error.hermesMessage)
        }
    }

    func loadCommandCenterAnalytics(days: UInt32, force: Bool = false) async {
        let clamped = max(1, min(days, 365))
        if !force, commandCenter.analyticsDays == clamped, case .loaded? = commandCenter.analytics { return }
        commandCenter.analyticsDays = clamped
        guard let scope = commandCenter.scope, isConnected(scope.gatewayId) else { return }
        let gen = opsTasks.ccGeneration
        commandCenter.analytics = .loading
        do {
            let usage = try await client.analyticsUsage(gatewayId: scope.gatewayId, profile: scope.profile, days: clamped)
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            commandCenter.analytics = .loaded(usage)
        } catch {
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            commandCenter.analytics = .failed(error.hermesMessage)
        }
    }

    func setCommandCenterCuratorPaused(_ paused: Bool) async {
        guard let scope = commandCenter.scope, isConnected(scope.gatewayId) else {
            commandCenter.curatorNotice = "Gateway is disconnected."
            return
        }
        let gen = opsTasks.ccGeneration
        commandCenter.curatorBusy = true
        defer { commandCenter.curatorBusy = false }
        do {
            let actual = try await client.curatorSetPaused(gatewayId: scope.gatewayId, profile: scope.profile, paused: paused)
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            if var cur = commandCenter.curator?.value {
                cur.paused = actual
                commandCenter.curator = .loaded(cur)
            }
            commandCenter.curatorNotice = actual ? "Memory curator paused." : "Memory curator resumed."
        } catch {
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            commandCenter.curatorNotice = error.hermesMessage
        }
    }

    func runCommandCenterCurator() async {
        guard let scope = commandCenter.scope, isConnected(scope.gatewayId) else {
            commandCenter.curatorNotice = "Gateway is disconnected."
            return
        }
        let gen = opsTasks.ccGeneration
        commandCenter.curatorBusy = true
        defer { commandCenter.curatorBusy = false }
        do {
            let outcome = try await client.curatorRun(gatewayId: scope.gatewayId, profile: scope.profile)
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            if let pid = outcome.pid {
                commandCenter.curatorNotice = "Started curator run (PID \(pid))."
            } else {
                commandCenter.curatorNotice = "Started curator run."
            }
        } catch {
            guard opsTasks.ccGeneration == gen, commandCenter.scope == scope else { return }
            commandCenter.curatorNotice = error.hermesMessage
        }
    }

    // MARK: - Session Import (`session.foreign.*`)

    func showSessionImport(scope requested: ProfileScope? = nil) {
        guard opensSheetsNow, canShowCapabilities else { return }
        let scope = preferredOpsScope(requested: requested)
        sessionImport.source = .all
        sessionImport.search = ""
        sessionImport.shown = true
        setSessionImportScope(scope)
    }

    func closeSessionImport() {
        sessionImport.shown = false
        opsTasks.importGeneration &+= 1
        opsTasks.previewGeneration &+= 1
    }

    func setSessionImportScope(_ scope: ProfileScope?) {
        sessionImport.scope = scope
        sessionImport.rows = []
        sessionImport.nextOffset = nil
        sessionImport.host = nil
        sessionImport.unreadable = 0
        sessionImport.selectedId = nil
        sessionImport.preview = nil
        sessionImport.error = nil
        opsTasks.importGeneration &+= 1
        opsTasks.previewGeneration &+= 1
        guard sessionImport.shown, scope != nil else { return }
        Task { await refreshForeignSessions() }
    }

    func setSessionImportSource(_ source: ForeignSessionSourceFilter) {
        sessionImport.source = source
        sessionImport.selectedId = nil
        sessionImport.preview = nil
        sessionImport.error = nil
        opsTasks.importGeneration &+= 1
        opsTasks.previewGeneration &+= 1
        Task { await refreshForeignSessions() }
    }

    func refreshForeignSessions() async {
        guard let scope = sessionImport.scope, isConnected(scope.gatewayId) else {
            sessionImport.listLoad = .failed("Gateway is disconnected.")
            return
        }
        let gen = opsTasks.importGeneration
        let sourceFilter = sessionImport.source
        sessionImport.listLoad = .loading
        sessionImport.error = nil
        do {
            let page = try await client.sessionForeignList(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                source: sourceFilter.rpcSource,
                offset: 0,
                limit: 50
            )
            guard opsTasks.importGeneration == gen, sessionImport.scope == scope, sessionImport.source == sourceFilter else { return }
            sessionImport.rows = page.sessions
            sessionImport.nextOffset = page.nextOffset
            sessionImport.host = page.host
            sessionImport.unreadable = page.unreadable
            sessionImport.listLoad = .loaded(page)
        } catch {
            guard opsTasks.importGeneration == gen, sessionImport.scope == scope else { return }
            sessionImport.listLoad = .failed(error.hermesMessage)
        }
    }

    func loadMoreForeignSessions() async {
        guard let scope = sessionImport.scope, let offset = sessionImport.nextOffset, !sessionImport.loadingMore, isConnected(scope.gatewayId) else { return }
        let gen = opsTasks.importGeneration
        let sourceFilter = sessionImport.source
        sessionImport.loadingMore = true
        defer { sessionImport.loadingMore = false }
        do {
            let page = try await client.sessionForeignList(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                source: sourceFilter.rpcSource,
                offset: offset,
                limit: 50
            )
            guard opsTasks.importGeneration == gen, sessionImport.scope == scope, sessionImport.source == sourceFilter else { return }
            var seen = Set(sessionImport.rows.map(\.id))
            for row in page.sessions where seen.insert(row.id).inserted {
                sessionImport.rows.append(row)
            }
            sessionImport.nextOffset = page.nextOffset
            sessionImport.unreadable &+= page.unreadable
        } catch {
            guard opsTasks.importGeneration == gen else { return }
            sessionImport.error = error.hermesMessage
        }
    }

    func selectForeignSession(_ id: String?) {
        sessionImport.selectedId = id
        sessionImport.preview = nil
        sessionImport.error = nil
        opsTasks.previewGeneration &+= 1
        guard let id else { return }
        Task { await loadForeignSessionPreview(id: id) }
    }

    func loadForeignSessionPreview(id: String) async {
        guard let scope = sessionImport.scope, isConnected(scope.gatewayId) else { return }
        let gen = opsTasks.previewGeneration
        sessionImport.preview = .loading
        do {
            let preview = try await client.sessionForeignPreview(gatewayId: scope.gatewayId, profile: scope.profile, id: id)
            guard opsTasks.previewGeneration == gen, sessionImport.scope == scope, sessionImport.selectedId == id else { return }
            sessionImport.preview = .loaded(preview)
        } catch {
            guard opsTasks.previewGeneration == gen, sessionImport.scope == scope, sessionImport.selectedId == id else { return }
            sessionImport.preview = .failed(error.hermesMessage)
        }
    }

    func importOrOpenSelectedForeignSession() async {
        guard let scope = sessionImport.scope, let row = sessionImport.selectedRow else { return }
        if let existingId = sessionImport.preview?.value?.alreadyImported {
            closeSessionImport()
            openSession(gatewayId: scope.gatewayId, sessionId: existingId, profile: scope.profile, title: row.title.isEmpty ? row.label : row.title)
            return
        }
        guard isConnected(scope.gatewayId) else {
            sessionImport.error = "Gateway is disconnected."
            return
        }
        let gen = opsTasks.importGeneration
        sessionImport.importing = true
        sessionImport.error = nil
        defer { sessionImport.importing = false }
        do {
            let outcome = try await client.sessionForeignImport(gatewayId: scope.gatewayId, profile: scope.profile, id: row.id)
            guard opsTasks.importGeneration == gen, sessionImport.scope == scope else { return }
            let sessionTitle = row.title.isEmpty ? row.label : row.title
            closeSessionImport()
            await refreshSidebar(gatewayId: scope.gatewayId, userInitiated: true)
            openSession(gatewayId: scope.gatewayId, sessionId: outcome.sessionId, profile: scope.profile, title: sessionTitle)
            lastNotice = outcome.alreadyImported ? "Opened previously imported session." : "Imported “\(sessionTitle)”."
        } catch {
            guard opsTasks.importGeneration == gen else { return }
            sessionImport.error = error.hermesMessage
        }
    }
}
