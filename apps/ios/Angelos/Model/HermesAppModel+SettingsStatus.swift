import Foundation
import HermesCore

/// Settings ▸ Status & usage's tabs, as Android's Command Center orders them. Its Curator tab is
/// Memory & curator's.
enum StatusUsageTab: String, CaseIterable, Identifiable, Hashable, Sendable {
    case overview, logs, usage, system

    var id: String { rawValue }

    var title: String {
        switch self {
        case .overview: "Overview"
        case .logs: "Logs"
        case .usage: "Usage"
        case .system: "System"
        }
    }
}

/// Settings ▸ Status & usage (Android's Command Center, `CommandCenterScreen.kt`, with the reads of
/// `HermesAppModel+Ops.swift`): the runtime, logs, usage and host of the gateway profile Settings
/// applies to, one tab at a time. A tab is read once and kept until a refresh or a scope switch;
/// the log filter and the usage window outlive a switch. The Logs tab is read again each time it
/// is opened, as Android's is.
struct SettingsStatusState {
    var tab: StatusUsageTab = .overview
    var status: LoadState<GatewayStatusSummary>?
    var system: LoadState<GatewaySystemStats>?
    var logs: LoadState<GatewayLogsResponse>?
    var usage: LoadState<GatewayAnalytics>?
    var logFile = StatusUsage.logFiles[0].value
    var logLevel = StatusUsage.allLevels
    var logSearch = ""
    var usageDays = StatusUsage.defaultUsageDays

    mutating func clearForScopeSwitch() {
        status = nil
        system = nil
        logs = nil
        usage = nil
    }
}

/// One labelled value of a Status & usage section.
struct StatusField: Identifiable, Equatable, Sendable {
    let label: String
    let value: String
    var id: String { label }
}

/// Status & usage's fixed lists and how it words what the gateway sent (Android's
/// `CommandCenterScreen.kt`, in its units: binary sizes, dollars to the cent, one-decimal percents).
enum StatusUsage {
    /// The log files the gateway keeps.
    static let logFiles = [
        AdminOption(value: "agent", label: "Agent"),
        AdminOption(value: "gateway", label: "Gateway"),
        AdminOption(value: "errors", label: "Errors"),
        AdminOption(value: "mcp", label: "MCP"),
    ]
    /// Every level: the read sends none.
    static let allLevels = "ALL"
    /// The levels a log can be narrowed to.
    static let logLevels = [
        AdminOption(value: allLevels, label: "All"),
        AdminOption(value: "ERROR", label: "ERROR"),
        AdminOption(value: "WARNING", label: "WARNING"),
        AdminOption(value: "INFO", label: "INFO"),
    ]
    /// The newest lines a log read brings.
    static let logLines: UInt32 = 200
    /// The usage windows offered, in days.
    static let usageWindows: [UInt32] = [7, 30, 90]
    static let defaultUsageDays: UInt32 = 30
    /// The tools Usage lists.
    static let topTools = 12

    /// "This profile shares …": the note over a profile that shares its gateway process.
    static func sharedProfileNote(_ status: GatewayStatusSummary) -> String? {
        guard status.sharedProfileWarning else { return nil }
        return "This profile shares a multiplexed gateway process with: \(status.gatewaySharedWith.joined(separator: ", "))."
    }

    /// Overview ▸ Gateway Runtime.
    static func runtimeFields(_ status: GatewayStatusSummary) -> [StatusField] {
        var fields = [
            StatusField(label: "Status", value: status.gatewayRunning ? "Running" : status.gatewayState ?? "Stopped"),
            StatusField(label: "Hermes Version", value: "\(status.version) (\(status.releaseDate))"),
            StatusField(label: "Active Sessions", value: "\(status.activeSessions)"),
        ]
        if let pid = status.gatewayPid { fields.append(StatusField(label: "PID", value: "\(pid)")) }
        if let stale = status.gatewayHeartbeatStaleS {
            fields.append(StatusField(label: "Heartbeat Stale", value: String(format: "%.1f s", stale)))
        }
        fields.append(StatusField(label: "Home", value: status.hermesHome))
        fields.append(StatusField(
            label: "Config",
            value: "\(status.configPath) (v\(status.configVersion)/v\(status.latestConfigVersion))"
        ))
        if let reason = status.gatewayExitReason { fields.append(StatusField(label: "Last Exit Reason", value: reason)) }
        return fields
    }

    /// A messaging platform's name, capitalised as Overview lists it.
    static func platformName(_ name: String) -> String {
        name.prefix(1).uppercased() + name.dropFirst()
    }

    /// What went wrong with a messaging platform, if it said.
    static func platformProblem(_ platform: GatewayPlatformStatus) -> String? {
        platform.errorMessage ?? platform.errorCode
    }

    /// System ▸ Gateway Host.
    static func hostFields(_ stats: GatewaySystemStats) -> [StatusField] {
        var fields = [
            StatusField(label: "Hostname", value: stats.hostname),
            StatusField(label: "Platform", value: "\(stats.os) \(stats.osRelease) (\(stats.arch))"),
            StatusField(label: "Hermes", value: stats.hermesVersion),
            StatusField(label: "Python", value: "\(stats.pythonVersion) (\(stats.pythonImpl))"),
        ]
        if let cores = stats.cpuCount { fields.append(StatusField(label: "CPU Cores", value: "\(cores)")) }
        if let load = stats.cpuPercent { fields.append(StatusField(label: "CPU Load", value: percent(load))) }
        if !stats.loadAvg.isEmpty {
            fields.append(StatusField(label: "Load Avg", value: stats.loadAvg.map { String(format: "%.2f", $0) }.joined(separator: ", ")))
        }
        if let uptime = stats.uptimeSeconds { fields.append(StatusField(label: "Host Uptime", value: hoursAndMinutes(uptime))) }
        return fields
    }

    /// System ▸ Gateway Server Process.
    static func processFields(_ process: SystemProcessStats) -> [StatusField] {
        [
            StatusField(label: "PID", value: "\(process.pid)"),
            StatusField(label: "Resident Memory", value: bytes(process.rss)),
            StatusField(label: "Threads", value: "\(process.numThreads)"),
        ]
    }

    /// Memory's or Disk's "used / total (percent)".
    static func usage(used: UInt64, total: UInt64, percent value: Double) -> String {
        "\(bytes(used)) / \(bytes(total)) (\(percent(value)))"
    }

    /// Usage ▸ API Calls: a dash when the gateway did not count them.
    static func apiCalls(_ totals: AnalyticsTotals) -> String {
        totals.totalApiCalls.map { "\($0)" } ?? "—"
    }

    /// Usage ▸ Models: one model's calls and estimated cost.
    static func modelLine(_ entry: AnalyticsModelEntry) -> String {
        "\(entry.apiCalls) calls · \(money(entry.estimatedCost))"
    }

    /// Usage ▸ Top Tools: one tool's count and share.
    static func toolLine(_ entry: AnalyticsToolEntry) -> String {
        "\(entry.count) (\(String(format: "%.1f", entry.percentage))%)"
    }

    /// What the Logs tab says in place of lines: the file is not there yet, or nothing matched.
    static func logsNote(_ response: GatewayLogsResponse) -> (title: String, detail: String)? {
        if !response.exists {
            return ("Log File Not Present", "No entries found yet for “\(response.file)”.")
        }
        if response.lines.isEmpty {
            return ("No Matching Lines", "Try widening the level or search filter.")
        }
        return nil
    }

    static func money(_ value: Double) -> String {
        String(format: "$%.2f", value)
    }

    static func percent(_ value: Double) -> String {
        String(format: "%.1f%%", value)
    }

    static func hoursAndMinutes(_ seconds: UInt64) -> String {
        "\(seconds / 3600)h \((seconds % 3600) / 60)m"
    }

    /// Binary units, as Android's Command Center shows host memory and disk.
    static func bytes(_ value: UInt64) -> String {
        let units = ["bytes", "KB", "MB", "GB", "TB", "PB"]
        var scaled = Double(value)
        var unit = 0
        while scaled >= 1024, unit < units.count - 1 {
            scaled /= 1024
            unit += 1
        }
        return unit == 0 ? "\(value) bytes" : String(format: "%.1f", scaled) + " " + units[unit]
    }
}

extension HermesAppModel {
    /// Open a tab, and read it unless it is read already (Logs always reads again).
    func selectSettingsStatusTab(_ tab: StatusUsageTab) {
        settings.status.tab = tab
        Task { await loadSettingsStatusTab(tab) }
    }

    /// The page shows, its scope changed, or a pull to refresh (`force`): the open tab.
    func loadSettingsStatus(force: Bool = false) async {
        await loadSettingsStatusTab(settings.status.tab, force: force)
    }

    func loadSettingsStatusTab(_ tab: StatusUsageTab, force: Bool = false) async {
        switch tab {
        case .overview:
            await readSettingsStatus(.overview, into: \.status, force: force) { scope in
                try await client.gatewayStatus(gatewayId: scope.gatewayId, profile: scope.profile)
            }
        case .system:
            await readSettingsStatus(.system, into: \.system, force: force) { scope in
                try await client.systemStats(gatewayId: scope.gatewayId, profile: scope.profile)
            }
        case .logs:
            await refreshSettingsStatusLogs()
        case .usage:
            await loadSettingsStatusUsage(days: settings.status.usageDays, force: force)
        }
    }

    /// Read the log the filter names (the Logs tab opens, Apply, a refresh).
    func refreshSettingsStatusLogs() async {
        let file = settings.status.logFile
        let level = settings.status.logLevel
        let search = settings.status.logSearch.trimmingCharacters(in: .whitespacesAndNewlines)
        await readSettingsStatus(.logs, into: \.logs, force: true) { scope in
            try await client.gatewayLogs(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                file: file,
                level: level == StatusUsage.allLevels ? nil : level,
                component: nil,
                lines: StatusUsage.logLines,
                search: search
            )
        }
    }

    /// Read usage over `days` (1 to 365); the window is kept for the next read.
    func loadSettingsStatusUsage(days: UInt32, force: Bool = false) async {
        let clamped = max(1, min(days, 365))
        if !force, settings.status.usageDays == clamped, case .loaded? = settings.status.usage { return }
        settings.status.usageDays = clamped
        await readSettingsStatus(.usage, into: \.usage, force: true) { scope in
            try await client.analyticsUsage(gatewayId: scope.gatewayId, profile: scope.profile, days: clamped)
        }
    }

    /// One tab's read for the Settings scope: skipped when that tab is read (or being read) unless
    /// `force`; a failed one is read again. Its answer, or failure, shows only while the scope it
    /// was read for is still the one shown and no newer read of the tab has started.
    private func readSettingsStatus<Value: Sendable>(
        _ tab: StatusUsageTab,
        into part: WritableKeyPath<SettingsStatusState, LoadState<Value>?>,
        force: Bool,
        _ fetch: (ProfileScope) async throws -> Value
    ) async {
        if !force, let current = settings.status[keyPath: part], current.value != nil || current.isLoading { return }
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let read = settingsTasks.statusReads[tab, default: 0] &+ 1
        settingsTasks.statusReads[tab] = read
        settings.status[keyPath: part] = .loading
        let result: LoadState<Value>
        do {
            result = .loaded(try await fetch(scope))
        } catch {
            result = .failed(error.hermesMessage)
        }
        guard stillSettingsScoped(scope, generation), settingsTasks.statusReads[tab] == read else { return }
        settings.status[keyPath: part] = result
    }
}
