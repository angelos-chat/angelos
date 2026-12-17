import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Settings ▸ Status & usage (`HermesAppModel+SettingsStatus.swift`, Android's Command Center minus
/// its Curator): each tab read for the profile "Applies to" names, read once and kept, a late
/// answer never shown for another profile or over a newer read, and Android's wording and units.
@MainActor
final class SettingsStatusUsageTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var configDir: URL!

    private let main = ProfileScope(gatewayId: "g1", profile: "default")
    private let work = ProfileScope(gatewayId: "g1", profile: "work")

    override func setUp() async throws {
        fake = FakeGatewayClient()
        fake.sidebarRows["g1"] = ["default", "work"].map {
            ProfileSessions(profile: FakeGatewayClient.profile($0), sessions: [], error: nil)
        }
        suiteName = "test.settings.status.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-status-\(UUID().uuidString)")
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        try model.addGateway(GatewayConfig(
            id: "g1", name: "Casa", endpoint: "wss://g1.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("g1 and its profiles") { self.model.isConnected("g1") && self.model.sidebar["g1"]?.count == 2 }
        model.selectSettingsScope(main)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<200 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("timed out waiting for \(what)")
    }

    /// Overview, System and Usage each read the Settings profile once and keep it; a refresh
    /// (`force`) reads again.
    func testEachTabReadsTheSettingsProfileOnceAndKeepsIt() async {
        XCTAssertEqual(model.settings.status.tab, .overview)
        await model.loadSettingsStatus()
        XCTAssertEqual(model.settings.status.status?.value?.version, "1.9.0")
        await model.loadSettingsStatus()
        XCTAssertEqual(fake.calls("gatewayStatus"), ["gatewayStatus g1 default"], "kept, not read again")
        await model.loadSettingsStatus(force: true)
        XCTAssertEqual(fake.calls("gatewayStatus").count, 2)

        await model.loadSettingsStatusTab(.system)
        XCTAssertEqual(model.settings.status.system?.value?.hostname, "hermes-box")
        XCTAssertEqual(fake.calls("systemStats"), ["systemStats g1 default"])

        await model.loadSettingsStatusTab(.usage)
        XCTAssertEqual(model.settings.status.usage?.value?.periodDays, 30)
        XCTAssertEqual(fake.calls("analyticsUsage"), ["analyticsUsage g1 days=30"])
        await model.loadSettingsStatusTab(.usage)
        XCTAssertEqual(fake.calls("analyticsUsage").count, 1)
    }

    /// Opening a tab reads it (the tab is the page's state, its read follows).
    func testOpeningATabShowsItAndReadsIt() async {
        model.selectSettingsStatusTab(.system)
        XCTAssertEqual(model.settings.status.tab, .system)
        await eventually("system read") { self.model.settings.status.system?.value != nil }
        XCTAssertNil(model.settings.status.status, "only the open tab is read")
    }

    /// Logs read the filter (no level for All, the text trimmed), say why there are no lines, and
    /// are read again each time the tab opens.
    func testLogsReadTheFilterAndSayWhyWhenThereAreNoLines() async throws {
        model.settings.status.logLevel = "ERROR"
        model.settings.status.logSearch = "  timeout "
        await model.refreshSettingsStatusLogs()
        XCTAssertEqual(fake.calls("gatewayLogs"), ["gatewayLogs g1 file=agent level=ERROR search=timeout"])
        let found = try XCTUnwrap(model.settings.status.logs?.value)
        XCTAssertEqual(found.lines, ["ERROR upstream timeout"])
        XCTAssertNil(StatusUsage.logsNote(found))

        model.settings.status.logFile = "missing"
        model.settings.status.logLevel = StatusUsage.allLevels
        model.settings.status.logSearch = ""
        await model.refreshSettingsStatusLogs()
        XCTAssertEqual(fake.calls("gatewayLogs").last, "gatewayLogs g1 file=missing level=ALL search=")
        let missing = try XCTUnwrap(model.settings.status.logs?.value)
        XCTAssertEqual(StatusUsage.logsNote(missing)?.title, "Log File Not Present")
        XCTAssertEqual(StatusUsage.logsNote(missing)?.detail, "No entries found yet for “missing”.")

        model.settings.status.logFile = "agent"
        model.settings.status.logSearch = "nothing like this"
        await model.loadSettingsStatusTab(.logs)
        let none = try XCTUnwrap(model.settings.status.logs?.value)
        XCTAssertEqual(StatusUsage.logsNote(none)?.title, "No Matching Lines")
        await model.loadSettingsStatusTab(.logs)
        XCTAssertEqual(fake.calls("gatewayLogs").count, 4, "Logs read again each time")
    }

    /// The usage window is kept and read only when it changes, within 1 to 365 days.
    func testUsageKeepsItsWindowAndReadsWhenItChanges() async {
        await model.loadSettingsStatusUsage(days: 7)
        XCTAssertEqual(model.settings.status.usageDays, 7)
        XCTAssertEqual(model.settings.status.usage?.value?.periodDays, 7)
        await model.loadSettingsStatusUsage(days: 7)
        XCTAssertEqual(fake.calls("analyticsUsage"), ["analyticsUsage g1 days=7"])
        await model.loadSettingsStatusUsage(days: 0)
        XCTAssertEqual(model.settings.status.usageDays, 1)
        await model.loadSettingsStatusUsage(days: 900)
        XCTAssertEqual(model.settings.status.usageDays, 365)
        XCTAssertEqual(fake.calls("analyticsUsage").suffix(2), ["analyticsUsage g1 days=1", "analyticsUsage g1 days=365"])
    }

    /// Another profile in "Applies to": what was read goes, the filter and the window stay, and
    /// the next read is the new profile's.
    func testAScopeSwitchClearsTheReadsButKeepsTheFilters() async {
        await model.loadSettingsStatus()
        model.settings.status.logLevel = "WARNING"
        await model.loadSettingsStatusUsage(days: 90)
        model.selectSettingsScope(work)
        XCTAssertNil(model.settings.status.status)
        XCTAssertNil(model.settings.status.usage)
        XCTAssertEqual(model.settings.status.logLevel, "WARNING")
        XCTAssertEqual(model.settings.status.usageDays, 90)

        await model.loadSettingsStatus()
        XCTAssertEqual(fake.calls("gatewayStatus").last, "gatewayStatus g1 work")
    }

    /// A read still out when "Applies to" changes is never shown for the new profile.
    func testAnAnswerForTheProfileLeftBehindIsNotShown() async {
        let gate = StepGate()
        fake.gatewayStatusGate = { @Sendable in await gate.enter() }
        let late = Task { await self.model.loadSettingsStatus() }
        await gate.waitForEntry()
        XCTAssertEqual(model.settings.status.status?.isLoading, true)

        model.selectSettingsScope(work)
        XCTAssertNil(model.settings.status.status)
        await gate.releaseAll()
        await late.value
        XCTAssertNil(model.settings.status.status, "default's answer is not work's")

        await model.loadSettingsStatus()
        XCTAssertEqual(fake.calls("gatewayStatus"), ["gatewayStatus g1 default", "gatewayStatus g1 work"])
        XCTAssertNotNil(model.settings.status.status?.value)
    }

    /// Two reads of one tab (Apply, then Apply again with other text): the newer one's answer
    /// stays even when the older one comes back last.
    func testTheNewerReadOfATabWins() async throws {
        let gate = StepGate()
        fake.gatewayLogsGate = { @Sendable in await gate.enter() }
        model.settings.status.logSearch = "upstream"
        let older = Task { await self.model.refreshSettingsStatusLogs() }
        await gate.waitForEntry()

        fake.gatewayLogsGate = nil
        model.settings.status.logSearch = "started"
        await model.refreshSettingsStatusLogs()
        XCTAssertEqual(model.settings.status.logs?.value?.lines, ["INFO agent started"])

        await gate.releaseAll()
        await older.value
        XCTAssertEqual(model.settings.status.logs?.value?.lines, ["INFO agent started"])
    }

    /// A failed read says why on its own tab; the others keep what they read, and the failed tab is
    /// read again next time it is asked for.
    func testAFailedTabSaysWhyOnItsOwnAndIsReadAgain() async {
        await model.loadSettingsStatus()
        fake.fail["systemStats"] = HermesError.Rpc(code: 404, message: "Not Found")
        await model.loadSettingsStatusTab(.system)
        XCTAssertEqual(model.settings.status.system?.error, "Gateway error 404: Not Found")
        XCTAssertNotNil(model.settings.status.status?.value)

        fake.fail["systemStats"] = nil
        await model.loadSettingsStatusTab(.system)
        XCTAssertEqual(model.settings.status.system?.value?.hostname, "hermes-box")
        XCTAssertEqual(fake.calls("systemStats").count, 2)
    }

    /// No connected gateway: nothing is read (the row does not open either).
    func testNothingIsReadWithoutAConnectedGateway() async throws {
        let bareDir = configDir.appendingPathComponent("bare")
        let bareClient = FakeGatewayClient()
        let bare = HermesAppModel(manager: try MultiGatewayManager(configDir: bareDir.path), client: bareClient, defaults: defaults)
        defer { bare.shutdown() }
        await bare.loadSettingsStatus()
        await bare.refreshSettingsStatusLogs()
        await bare.loadSettingsStatusTab(.system)
        XCTAssertNil(bare.settings.status.status)
        XCTAssertNil(bare.settings.status.logs)
        XCTAssertNil(bare.settings.status.system)
        XCTAssertEqual(bareClient.calls("gatewayStatus") + bareClient.calls("gatewayLogs") + bareClient.calls("systemStats"), [])
        XCTAssertFalse(bare.settingsRowEnabled(.statusAndUsage))
        XCTAssertTrue(model.settingsRowEnabled(.statusAndUsage))
    }

    /// Android's Command Center fields, in its words and units.
    func testTheFieldsReadAsAndroidShowsThem() async throws {
        let storage = FakeGatewayClient.Batch9OpsFakeStorage()
        XCTAssertEqual(StatusUsage.runtimeFields(storage.status).map { "\($0.label): \($0.value)" }, [
            "Status: Running",
            "Hermes Version: 1.9.0 (2026-11-12)",
            "Active Sessions: 2",
            "PID: 4242",
            "Home: /srv/hermes",
            "Config: /srv/hermes/config.yaml (v12/v12)",
        ])
        var stopped = storage.status
        stopped.gatewayRunning = false
        stopped.gatewayState = nil
        stopped.gatewayHeartbeatStaleS = 12.34
        stopped.gatewayExitReason = "SIGTERM"
        let fields = StatusUsage.runtimeFields(stopped)
        XCTAssertEqual(fields.first?.value, "Stopped")
        XCTAssertTrue(fields.contains(StatusField(label: "Heartbeat Stale", value: "12.3 s")))
        XCTAssertEqual(fields.last, StatusField(label: "Last Exit Reason", value: "SIGTERM"))
        XCTAssertNil(StatusUsage.sharedProfileNote(storage.status))
        var shared = storage.status
        shared.sharedProfileWarning = true
        shared.gatewaySharedWith = ["default", "ops"]
        XCTAssertEqual(StatusUsage.sharedProfileNote(shared), "This profile shares a multiplexed gateway process with: default, ops.")
        XCTAssertEqual(StatusUsage.platformName("telegram"), "Telegram")

        let stats = storage.systemStats
        XCTAssertEqual(StatusUsage.hostFields(stats).map { "\($0.label): \($0.value)" }, [
            "Hostname: hermes-box",
            "Platform: Linux 6.8.0 (x86_64)",
            "Hermes: 1.9.0",
            "Python: 3.12.7 (CPython)",
            "CPU Cores: 8",
            "CPU Load: 12.5%",
            "Load Avg: 0.30, 0.20, 0.10",
            "Host Uptime: 2h 0m",
        ])
        let memory = try XCTUnwrap(stats.memory)
        XCTAssertEqual(StatusUsage.usage(used: memory.used, total: memory.total, percent: memory.percent), "7.5 GB / 14.9 GB (50.0%)")
        let process = try XCTUnwrap(stats.process)
        XCTAssertEqual(StatusUsage.processFields(process).map(\.value), ["4242", "190.7 MB", "8"])
        XCTAssertEqual(StatusUsage.bytes(512), "512 bytes")
        XCTAssertEqual(StatusUsage.bytes(1536), "1.5 KB")
        XCTAssertEqual(StatusUsage.hoursAndMinutes(3 * 3600 + 25 * 60 + 59), "3h 25m")

        let usage = storage.analytics
        XCTAssertEqual(StatusUsage.apiCalls(usage.totals), "18")
        var uncounted = usage.totals
        uncounted.totalApiCalls = nil
        XCTAssertEqual(StatusUsage.apiCalls(uncounted), "—")
        XCTAssertEqual(StatusUsage.money(usage.totals.estimatedCost), "$1.25")
        XCTAssertEqual(StatusUsage.modelLine(usage.byModel[0]), "18 calls · $1.25")
        XCTAssertEqual(StatusUsage.toolLine(usage.tools[0]), "9 (50.0%)")
        XCTAssertEqual(StatusUsage.usageWindows, [7, 30, 90])
        XCTAssertEqual(StatusUsage.logFiles.map(\.value), ["agent", "gateway", "errors", "mcp"])
        XCTAssertEqual(StatusUsage.logLevels.map(\.value), ["ALL", "ERROR", "WARNING", "INFO"])
        XCTAssertEqual(StatusUsageTab.allCases.map(\.title), ["Overview", "Logs", "Usage", "System"])
    }
}
