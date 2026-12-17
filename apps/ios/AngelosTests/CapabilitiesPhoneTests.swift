import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The phone's Capabilities page (`HermesAppModel+CapabilitiesPhone.swift`): a screen pushed on the
/// Settings tab instead of the Mac's sheet, its scope across connections, its details, and the
/// rules its rows follow. The Mac's flows themselves are `CapabilitiesTests` (Batch 6).
@MainActor
final class CapabilitiesPhoneTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var opened: [URL] = []

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-caps-phone-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        opened = []
        model.openInBrowser = { [weak self] url in self?.opened.append(url) }
        model.capabilityTasks.hubPoll = .milliseconds(10)
        model.capabilityTasks.operationPoll = .milliseconds(20)
    }

    override func tearDown() async throws {
        model.leaveCapabilities()
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connect(_ id: String, profiles: [String] = ["default", "work"]) async throws {
        fake.sidebarRows[id] = profiles.map { ProfileSessions(profile: FakeGatewayClient.profile($0), sessions: [], error: nil) }
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) sidebar") { model.sidebar[id]?.count == profiles.count }
    }

    private static let docs = McpServer(name: "docs", transport: "http", url: "https://docs.example/mcp", command: nil, args: [], envKeys: [],
                                        auth: nil, oauthTokensPresent: nil, enabled: true, plugin: nil)

    // MARK: - On screen

    /// The page and a detail pushed over it are one screen: the first to show enters the page, a
    /// push or a pop reads nothing again, a return within the grace keeps it, and once none shows the
    /// page is left (the palette may offer it again). Coming back keeps the scope chosen last and
    /// reads it again.
    func testThePageIsEnteredByItsFirstScreenAndLeftOnceNoneShows() async throws {
        try await connect("g1")
        fake.capSkills = ["g1/default": [FakeGatewayClient.skill("notes")], "g1/work": [FakeGatewayClient.skill("deploy")]]
        model.capabilityScreenAppeared()
        XCTAssertTrue(model.capabilities.shown)
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "default"))
        XCTAssertFalse(model.canShowCapabilities, "already on screen")
        await eventually("skills") { model.capabilities.skills?.value?.map(\.name) == ["notes"] }
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await eventually("work skills") { model.capabilities.skills?.value?.map(\.name) == ["deploy"] }
        let reads = fake.calls("capabilitySkills").count

        // A detail is pushed (it shows before the page goes), then popped (the page shows first).
        model.capabilityScreenAppeared()
        model.capabilityScreenDisappeared(grace: .zero)
        model.capabilityScreenAppeared()
        model.capabilityScreenDisappeared(grace: .zero)
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(model.capabilities.shown, "a push or a pop does not leave the page")
        XCTAssertEqual(fake.calls("capabilitySkills").count, reads, "nor reads it again")

        // Gone and back before the grace is over (the screens came in the other order).
        model.capabilityScreenDisappeared(grace: .seconds(5))
        model.capabilityScreenAppeared()
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertTrue(model.capabilities.shown)
        XCTAssertNil(model.capabilityTasks.leaving)
        XCTAssertEqual(fake.calls("capabilitySkills").count, reads, "the push and pop may report appearances out of order")

        // Back to Settings.
        let generation = model.capabilityTasks.generation
        model.capabilityScreenDisappeared(grace: .zero)
        await eventually("left") { !model.capabilities.shown }
        XCTAssertGreaterThan(model.capabilityTasks.generation, generation, "answers still out are dropped")
        XCTAssertTrue(model.canShowCapabilities, "the palette may offer the page again")

        model.capabilityScreenAppeared()
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "work"), "the scope chosen last")
        await eventually("read again") { fake.calls("capabilitySkills").count > reads }
        XCTAssertEqual(model.capabilities.skills?.value?.map(\.name), ["deploy"])
    }

    /// With no scope chosen yet, the page opens on the profile the Chats list shows for the focused
    /// gateway (desktop opens on the active profile).
    func testThePageOpensOnTheProfileTheChatsListShows() async throws {
        try await connect("g1")
        model.selectProfile("work", gatewayId: "g1")
        model.capabilityScreenAppeared()
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "work"))
        await eventually("work read") { fake.calls("capabilitySkills").contains("capabilitySkills g1 work") }
    }

    /// With no gateway connected the page waits, saying so, and opens once one connects.
    func testThePageWaitsForAGatewayAndOpensOnceOneConnects() async throws {
        model.capabilityScreenAppeared()
        XCTAssertTrue(model.capabilities.shown)
        XCTAssertNil(model.capabilities.scope)
        XCTAssertNotNil(model.capabilityTabUnavailable(.skills))
        let before = model.capabilityScopeOptions
        try await connect("g1")
        model.capabilityScopeOptionsChanged(from: before, to: model.capabilityScopeOptions)
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "default"))
        await eventually("skills read") { fake.calls("capabilitySkills").contains("capabilitySkills g1 default") }
    }

    /// Leaving with a plugin install on the wire keeps it whole: its answer still lands (no new
    /// generation) and its sheet shows again on return. Without one in flight the sheet goes.
    func testLeavingKeepsAPluginInstallInFlight() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        var sheet = PluginInstallSheetState(sourceKind: .git)
        var review = PluginInstallSheetState.Review(repo: "acme/slow", profile: "default")
        review.installing = true
        sheet.step = .review(review)
        model.capabilities.pluginInstall = sheet
        let generation = model.capabilityTasks.generation

        model.capabilityScreenDisappeared(grace: .zero)
        await eventually("left") { !model.capabilities.shown }
        XCTAssertEqual(model.capabilities.pluginInstall?.id, sheet.id)
        XCTAssertEqual(model.capabilityTasks.generation, generation, "the install's answer still lands")
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await model.requestPluginInstall()
        XCTAssertEqual(model.capabilities.scope?.profile, "default")
        XCTAssertEqual(model.capabilities.pluginInstall?.id, sheet.id, "the running install keeps its profile and flow")

        model.capabilityScreenAppeared()
        XCTAssertEqual(model.capabilities.pluginInstall?.id, sheet.id, "its sheet shows again")
        review.installing = false
        sheet.step = .review(review)
        model.capabilities.pluginInstall = sheet
        model.capabilityScreenDisappeared(grace: .zero)
        await eventually("left again") { !model.capabilities.shown }
        XCTAssertNil(model.capabilities.pluginInstall)
    }

    /// Leaving stops what goes on in the background: the sign-in is no longer followed, a Hub
    /// install no longer tailed, and what was loading or asking goes. The lists stay for the return.
    func testLeavingStopsWhatGoesOnAndKeepsTheLists() async throws {
        try await connect("g1")
        fake.capConnectors = ["g1/default": ConnectorList(available: true, connectors: [
            ConnectorInfo(slug: "gmail", enabled: true, connected: false, status: nil, statusReason: nil)])]
        model.capabilityScreenAppeared()
        model.selectCapabilityTab(.connectors)
        await eventually("connectors") { model.capabilities.connectors?.value != nil }
        model.capabilityTasks.operationPoll = .seconds(30)
        await model.connectConnector("gmail")
        XCTAssertNotNil(model.capabilities.operations["gmail"])
        XCTAssertFalse(model.capabilityTasks.operationPolls.isEmpty)
        model.capabilities.hubActions["gh/x"] = HubActionState(kind: .install, running: true, lines: [], failure: nil)
        model.capabilities.hubActions["gh/y"] = HubActionState(kind: .install, running: false, lines: [], failure: "blocked", exitCode: 1)
        model.capabilities.mcpTests["docs"] = .loading
        model.capabilities.skillContents["notes"] = .loading
        model.capabilities.hubPreview = .loading
        model.requestRemoveMcpServer(Self.docs)

        model.capabilityScreenDisappeared(grace: .zero)
        await eventually("left") { !model.capabilities.shown }
        XCTAssertTrue(model.capabilities.operations.isEmpty)
        XCTAssertTrue(model.capabilityTasks.operationPolls.isEmpty)
        XCTAssertEqual(Array(model.capabilities.hubActions.keys), ["gh/y"], "a failure stays; a tail that stopped goes")
        XCTAssertNil(model.capabilities.mcpTests["docs"])
        XCTAssertNil(model.capabilities.skillContents["notes"])
        XCTAssertNil(model.capabilities.hubPreview)
        XCTAssertNil(model.capabilities.confirmation)
        XCTAssertEqual(model.capabilities.connectors?.value?.connectors.map(\.slug), ["gmail"], "kept for the return")

        // Gone, the page no longer follows the scopes on offer.
        let options = model.capabilityScopeOptions
        model.capabilityScopeOptionsChanged(from: options, to: [])
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "default"))
    }

    /// A scope whose gateway drops stays (the tab says it is not connected) and is read again once
    /// the gateway is back; a profile its gateway no longer lists, or a gateway removed, gives way.
    func testTheScopeOutlivesADropButNotARemoval() async throws {
        try await connect("g1")
        try await connect("g2", profiles: ["default"])
        model.capabilityScreenAppeared()
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await eventually("work read") { fake.calls("capabilitySkills").contains("capabilitySkills g1 work") }

        var before = model.capabilityScopeOptions
        model.apply(.connection(gatewayId: "g1", status: .disconnected))
        var after = model.capabilityScopeOptions
        XCTAssertFalse(after.contains { $0.scope.gatewayId == "g1" })
        model.capabilityScopeOptionsChanged(from: before, to: after)
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "work"), "kept while g1 is down")
        XCTAssertNotNil(model.capabilityTabUnavailable(.skills))
        XCTAssertEqual(model.capabilityScopeLabel, "G1 · work")
        model.capabilityScreenDisappeared(grace: .zero)
        await eventually("off screen") { !model.capabilities.shown }
        model.capabilityScreenAppeared()
        XCTAssertEqual(model.capabilities.scope?.profile, "work", "returning while g1 is down keeps the profile")

        let reads = fake.calls("capabilitySkills g1 work").count
        let sidebarReads = fake.calls("sidebar g1").count
        model.apply(.connection(gatewayId: "g1", status: .connected))
        // The reconnect reads g1's sidebar again; let it land before the next step changes it.
        await eventually("the reconnect's sidebar read") {
            fake.calls("sidebar g1").count > sidebarReads && !model.loadingSidebar.contains("g1")
        }
        before = after
        after = model.capabilityScopeOptions
        model.capabilityScopeOptionsChanged(from: before, to: after)
        await eventually("read again once back") { fake.calls("capabilitySkills g1 work").count > reads }
        XCTAssertEqual(model.capabilityScopeLabel, "G1 · work")

        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil)]
        await model.refreshSidebar(gatewayId: "g1")
        before = after
        after = model.capabilityScopeOptions
        model.capabilityScopeOptionsChanged(from: before, to: after)
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "default"), "g1 no longer lists work")

        try model.removeGateway(id: "g1")
        before = after
        after = model.capabilityScopeOptions
        model.capabilityScopeOptionsChanged(from: before, to: after)
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g2", profile: "default"))
        XCTAssertEqual(model.capabilityScopeLabel, "default")
    }

    func testRemovingAnOfflineGatewayReconcilesTheScopeEvenIfTheOptionsStayTheSame() async throws {
        try await connect("g1")
        try await connect("g2", profiles: ["default"])
        model.capabilityScreenAppeared()
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        model.apply(.connection(gatewayId: "g1", status: .disconnected))
        let options = model.capabilityScopeOptions
        try model.removeGateway(id: "g1")
        XCTAssertEqual(model.capabilityScopeOptions, options)
        model.reconcileCapabilityScope()
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g2", profile: "default"))
    }

    // MARK: - Details

    /// A skill's detail reads its SKILL.md, a connector's lists its tools, and the Mac's selections
    /// follow; a tool set's detail is titled by its label.
    func testADetailReadsWhatItShows() async throws {
        try await connect("g1")
        fake.capSkills = ["g1/default": [FakeGatewayClient.skill("notes")]]
        fake.capToolsets = ["g1/default": [FakeGatewayClient.toolset("terminal")]]
        model.capabilityScreenAppeared()
        model.showCapabilityDetail(.skill("notes"))
        XCTAssertEqual(model.capabilities.selectedSkill, "notes")
        await eventually("SKILL.md") { model.capabilities.skillContents["notes"]?.value?.content == "# notes (default)" }
        XCTAssertEqual(model.capabilityDetailTitle(.skill("notes")), "notes")

        model.selectCapabilityTab(.toolsets)
        await eventually("toolsets") { model.capabilities.toolsets?.value != nil }
        model.showCapabilityDetail(.toolset("terminal"))
        XCTAssertNil(model.capabilities.selectedSkill)
        XCTAssertEqual(model.capabilities.selectedToolset, "terminal")
        XCTAssertEqual(model.capabilityDetailTitle(.toolset("terminal")), "Terminal")

        model.showCapabilityDetail(.connector("gmail"))
        XCTAssertNil(model.capabilities.selectedToolset)
        await eventually("tools") { model.capabilities.connectorTools["gmail"]?.value?.map(\.name) == ["Send"] }
        model.showCapabilityDetail(nil)
        XCTAssertNil(model.capabilities.selectedSkill)
        XCTAssertNil(model.capabilities.selectedToolset)
    }

    // MARK: - Rows

    /// The search field filters every tab: a plugin by one of its tools, a connector by an
    /// account's name, a server by its address; the catalog offers only what the profile lacks.
    func testTheSearchFiltersPluginsConnectorsServersAndTheCatalog() async throws {
        try await connect("g1")
        let scope = "g1/default"
        fake.capPlugins = [scope: [
            BackendPlugin(name: "weather", key: "tools/weather", version: "1", description: "Forecasts", source: "user", status: "enabled",
                          tools: ["forecast"], updateAvailable: false),
            BackendPlugin(name: "memory", key: "core/memory", version: "1", description: "", source: "bundled", status: "enabled",
                          tools: [], updateAvailable: false),
        ]]
        fake.capConnectors = [scope: ConnectorList(available: true, connectors: [
            ConnectorInfo(slug: "gmail", enabled: true, connected: true, status: "active", statusReason: nil),
            ConnectorInfo(slug: "slack", enabled: true, connected: false, status: nil, statusReason: nil),
        ])]
        fake.capAccounts = [scope: [ConnectorAccount(connectionId: "c1", connector: "gmail", status: "active", label: "ana@work", alias: nil, active: true)]]
        fake.capMcp = [scope: [Self.docs]]
        model.capabilityScreenAppeared()
        model.selectCapabilityTab(.plugins)
        await eventually("plugins") { model.capabilities.plugins?.value?.count == 2 }
        model.selectCapabilityTab(.connectors)
        await eventually("catalog") { !model.capabilities.mcpCatalog.isEmpty && !model.capabilities.accounts.isEmpty }

        XCTAssertEqual(model.filteredBackendPlugins.map(\.name), ["weather", "memory"])
        XCTAssertEqual(model.availableMcpCatalog.map(\.name), ["github"])
        model.capabilities.query = "forecast"
        XCTAssertEqual(model.filteredBackendPlugins.map(\.name), ["weather"], "a tool's name finds its plugin")
        model.capabilities.query = "ANA@"
        XCTAssertEqual(model.filteredConnectors.map(\.slug), ["gmail"], "an account's name finds its connector")
        model.capabilities.query = "docs.example"
        XCTAssertEqual(model.filteredMcpServers.map(\.name), ["docs"])
        XCTAssertTrue(model.availableMcpCatalog.isEmpty)
        model.capabilities.query = " git "
        XCTAssertEqual(model.availableMcpCatalog.map(\.name), ["github"])
        XCTAssertTrue(model.filteredMcpServers.isEmpty)

        // Added, the entry is the profile's: the catalog no longer offers it.
        model.capabilities.query = ""
        await model.addMcpCatalogEntry(try XCTUnwrap(model.availableMcpCatalog.first), keys: ["GITHUB_TOKEN": "ghp_z"])
        XCTAssertEqual(fake.calls("mcpAddServer"), ["mcpAddServer g1 default github url=- command=- preset=github"])
        XCTAssertEqual(fake.apiKeysSent, ["ghp_z"])
        XCTAssertFalse(model.capabilities.busy.contains("catalog:github"))
        XCTAssertTrue(model.availableMcpCatalog.isEmpty)
    }

    /// A connector says what it offers: connected (with its accounts), one to reconnect and why, a
    /// sign-in never finished, none yet, and the sign-in this app opened and waits on.
    func testAConnectorSaysWhatItOffers() async throws {
        try await connect("g1")
        let gmail = ConnectorInfo(slug: "gmail", enabled: true, connected: true, status: "active", statusReason: nil)
        let slack = ConnectorInfo(slug: "slack", enabled: true, connected: false, status: "expired", statusReason: "token revoked upstream")
        let notion = ConnectorInfo(slug: "notion", enabled: true, connected: false, status: "pending", statusReason: nil)
        let drive = ConnectorInfo(slug: "drive", enabled: true, connected: false, status: nil, statusReason: nil)
        fake.capConnectors = ["g1/default": ConnectorList(available: true, connectors: [gmail, slack, notion, drive])]
        fake.capAccounts = ["g1/default": [
            ConnectorAccount(connectionId: "c1", connector: "gmail", status: "active", label: "Work", alias: nil, active: true),
            ConnectorAccount(connectionId: "c2", connector: "gmail", status: "active", label: "Home", alias: nil, active: false),
        ]]
        model.capabilityScreenAppeared()
        model.selectCapabilityTab(.connectors)
        await eventually("accounts") { model.capabilities.accounts.count == 2 }

        XCTAssertEqual(model.connectorPhase(gmail), .connected)
        XCTAssertEqual(model.connectorStatusText(gmail), "Connected · 2 accounts")
        XCTAssertEqual(model.connectorAccounts("gmail").map(\.connectionId), ["c1", "c2"])
        XCTAssertEqual(model.connectorPhase(slack), .needsReconnect("Expired: token revoked upstream"))
        XCTAssertEqual(model.connectorPhase(notion), .notConnected)
        XCTAssertEqual(model.connectorStatusText(notion), "Sign-in not finished")
        XCTAssertEqual(model.connectorStatusText(drive), "Not connected")

        model.capabilityTasks.operationPoll = .seconds(30)
        await model.connectConnector("drive")
        XCTAssertEqual(opened, [URL(string: "https://connect.example/drive")!])
        XCTAssertEqual(model.connectorPhase(drive), .waiting)
        XCTAssertEqual(model.connectorStatusText(drive), "Waiting for you to sign in…")
    }

    /// A Hub row is installed (by its flag, or by name among the installed skills), installing, or
    /// offered with why it failed; the bulk switches pick the skills they change.
    func testHubRowsAndTheBulkSwitches() async throws {
        try await connect("g1")
        fake.capSkills = ["g1/default": [FakeGatewayClient.skill("notes", usage: 3), FakeGatewayClient.skill("arxiv", provenance: "hub"),
                                         FakeGatewayClient.skill("old", enabled: false)]]
        model.capabilityScreenAppeared()
        await eventually("skills") { model.capabilities.skills?.value?.count == 3 }
        let hub = { (name: String, installed: Bool) in
            HubSkill(name: name, description: "", source: "github", identifier: "gh/\(name)", trustLevel: "community",
                     repo: nil, tags: [], category: nil, installed: installed)
        }
        XCTAssertEqual(model.hubRowState(hub("arxiv", false)), .installed, "installed here, by name")
        XCTAssertEqual(model.hubRowState(hub("pdf", true)), .installed)
        XCTAssertEqual(model.hubRowState(hub("pdf", false)), .available(failure: nil))
        model.capabilities.hubActions["gh/pdf"] = HubActionState(kind: .install, running: true, lines: [], failure: nil)
        XCTAssertEqual(model.hubRowState(hub("pdf", false)), .installing)
        model.capabilities.hubActions["gh/pdf"] = HubActionState(kind: .install, running: false, lines: [], failure: "blocked", exitCode: 1)
        XCTAssertEqual(model.hubRowState(hub("pdf", false)), .available(failure: "blocked"))

        fake.hubHits = [hub("pdf", false)]
        await model.previewHubSkill("gh/pdf")
        XCTAssertEqual(model.capabilities.hubPreview?.value?.skill.name, "pdf")
        model.closeHubPreview()
        XCTAssertNil(model.capabilities.hubPreview)

        await model.installHubSkill("gh/pdf")
        XCTAssertEqual(model.hubRowState(hub("pdf", false)), .installed)
        model.requestUninstallSkill("pdf")
        await model.confirmCapability(try XCTUnwrap(model.capabilities.confirmation))
        XCTAssertEqual(model.hubRowState(hub("pdf", false)), .available(failure: nil), "a successful past install does not hide reinstall")

        XCTAssertEqual(model.skillNames(for: .allOn), ["old"])
        XCTAssertEqual(model.skillNames(for: .allOff), ["notes", "arxiv"])
        XCTAssertEqual(model.skillNames(for: .unusedOff), ["arxiv"])
        await model.applySkillBulkChange(.unusedOff)
        XCTAssertEqual(fake.calls("setSkillEnabled"), ["setSkillEnabled g1 default arxiv false"])
        XCTAssertEqual(model.capabilities.skills?.value?.first { $0.name == "arxiv" }?.enabled, false)
    }

    /// What a terminal backend still needs, how a server is reached and how its test went; a
    /// plugin's server, and any server on a gateway without REST, cannot be switched or edited.
    func testToolAndServerRowsSayWhatTheyNeed() async throws {
        XCTAssertNil(HermesAppModel.terminalBackendNote(TerminalBackend(name: "local", label: "Local", description: "", active: true,
                                                                        status: "ready", detail: nil)))
        XCTAssertEqual(HermesAppModel.terminalBackendNote(TerminalBackend(name: "docker", label: "Docker", description: "", active: false,
                                                                          status: "needs_setup", detail: " not set up ")),
                       "Needs setup · not set up")
        let local = McpServer(name: "local", transport: "stdio", url: nil, command: "uvx", args: ["srv", "--port", "3"], envKeys: [],
                              auth: nil, oauthTokensPresent: nil, enabled: true, plugin: "acme")
        XCTAssertEqual(HermesAppModel.mcpServerSummary(Self.docs), "https://docs.example/mcp")
        XCTAssertEqual(HermesAppModel.mcpServerSummary(local), "uvx srv --port 3")
        let outcome = { (ok: Bool, error: String?, oauth: Bool) in
            McpTestOutcome(ok: ok, error: error, tools: ok ? [McpTool(name: "read", description: "")] : [], prompts: nil, resources: nil,
                           oauthNeeded: oauth)
        }
        XCTAssertEqual(HermesAppModel.mcpTestSummary(outcome(true, nil, false)), "Connected: 1 tool")
        XCTAssertEqual(HermesAppModel.mcpTestSummary(outcome(false, "refused", false)), "refused")
        XCTAssertEqual(HermesAppModel.mcpTestSummary(outcome(false, "ConnectError https://user:pass@host/mcp?token=abc KEY=secret", false)),
                       "ConnectError https://host/mcp KEY=•••")
        XCTAssertEqual(HermesAppModel.mcpTestSummary(outcome(false, nil, true)), "It needs an OAuth sign-in, which this app does not do yet.")

        fake.noRestGateways = ["g2"]
        try await connect("g1")
        try await connect("g2", profiles: ["default"])
        model.capabilityScreenAppeared()
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "default"))
        XCTAssertTrue(model.canChangeMcpServer(Self.docs))
        XCTAssertFalse(model.canChangeMcpServer(local), "a plugin's server is the plugin's")
        model.setCapabilityScope(ProfileScope(gatewayId: "g2", profile: "default"))
        XCTAssertFalse(model.canChangeMcpServer(Self.docs), "switching and editing need REST")
    }

    /// An MCP switch keeps its row busy until the list is read again; a second tap meanwhile sends
    /// nothing.
    func testAnMcpSwitchKeepsItsRowBusyUntilTheListIsReadAgain() async throws {
        try await connect("g1")
        fake.capMcp = ["g1/default": [Self.docs]]
        model.capabilityScreenAppeared()
        model.selectCapabilityTab(.connectors)
        await eventually("servers") { model.capabilities.mcp?.value?.count == 1 }
        fake.capabilityWriteDelay = .milliseconds(100)
        let switching = Task { await model.toggleMcpServer(Self.docs, false) }
        await eventually("busy") { model.capabilities.busy.contains("mcp:docs") }
        await model.toggleMcpServer(Self.docs, false)
        await switching.value
        XCTAssertEqual(fake.calls("mcpSetEnabled"), ["mcpSetEnabled docs false"])
        XCTAssertFalse(model.capabilities.busy.contains("mcp:docs"))
    }

    func testEditingAnMcpCommandPreservesExistingArgumentBoundaries() async {
        let args = ["serve", "--label", "two words", ""]
        let server = McpServer(name: "local", transport: "stdio", url: nil, command: "uvx", args: args,
                               envKeys: [], auth: nil, oauthTokensPresent: nil, enabled: true, plugin: nil)
        var form = McpServerForm(editing: server)
        form.command = "uv"
        XCTAssertEqual(form.draft.command, "uv")
        XCTAssertEqual(form.draft.args, args)
        form.arguments[0] = "serve now"
        XCTAssertEqual(form.draft.args, ["serve now", "--label", "two words", ""])
    }

    func testAnMcpWriteInTheOldProfileCannotClearTheNewProfilesBusyRow() async throws {
        try await connect("g1")
        fake.capMcp = ["g1/default": [Self.docs], "g1/work": [Self.docs]]
        model.capabilityScreenAppeared()
        model.selectCapabilityTab(.connectors)
        await eventually("servers") { model.capabilities.mcp?.value?.count == 1 }
        fake.capabilityWriteDelay = .milliseconds(250)
        let oldWrite = Task { await model.toggleMcpServer(Self.docs, false) }
        await eventually("first write started") { model.capabilities.busy.contains("mcp:docs") }

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await eventually("work servers") { model.capabilities.mcp?.value?.count == 1 }
        try await Task.sleep(for: .milliseconds(35))
        let newWrite = Task { await model.toggleMcpServer(Self.docs, true) }
        await eventually("second write started") { model.capabilities.busy.contains("mcp:docs") }
        await oldWrite.value
        XCTAssertTrue(model.capabilities.busy.contains("mcp:docs"))
        await newWrite.value
        XCTAssertFalse(model.capabilities.busy.contains("mcp:docs"))
    }

    /// Back from the install's review to its source, kept to change; not while it inspects or
    /// installs.
    func testPluginInstallBackReturnsToTheSourceButNotMidway() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "acme/tool"
        await model.submitPluginInstallSource()
        XCTAssertNotNil(model.capabilities.pluginInstall?.review?.probe)

        model.capabilities.pluginInstall?.review?.installing = true
        model.pluginInstallBack()
        XCTAssertNotNil(model.capabilities.pluginInstall?.review, "not while it installs")
        model.capabilities.pluginInstall?.review?.installing = false
        model.capabilities.pluginInstall?.review?.probing = true
        model.pluginInstallBack()
        XCTAssertNotNil(model.capabilities.pluginInstall?.review, "nor while it inspects")
        model.capabilities.pluginInstall?.review?.probing = false
        model.capabilities.pluginInstall?.review?.needsLegacyConfirm = true
        await model.runPluginInstall()
        XCTAssertTrue(fake.calls("installAgentPlugin").isEmpty, "a legacy gateway requires the explicit Install Anyway action")
        model.capabilities.pluginInstall?.review?.refSha = "invalid"
        await model.runPluginInstall(withoutReviewedCommit: true)
        XCTAssertTrue(fake.calls("installAgentPlugin").isEmpty, "the fallback still validates the pin")
        model.pluginInstallBack()
        XCTAssertNil(model.capabilities.pluginInstall?.review)
        XCTAssertEqual(model.capabilities.pluginInstall?.sourceInput, "acme/tool", "the source stays to change")
    }

    func testPluginPinRequiresAnInspectionOfTheExactCommitOrExplicitConsent() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "example/tool"
        await model.submitPluginInstallSource()
        XCTAssertTrue(model.capabilities.pluginInstall?.review?.canInstall == true)

        let pin = String(repeating: "b", count: 40)
        model.capabilities.pluginInstall?.review?.refSha = pin.uppercased()
        XCTAssertNil(model.capabilities.pluginInstall?.review?.probe)
        await model.runPluginInstall(withoutReviewedCommit: true)
        XCTAssertTrue(fake.pluginInstallRequests.isEmpty, "consent is offered only after an inspection attempt")

        let otherCommit = String(repeating: "a", count: 40)
        fake.pluginPinInspectionResult = #"{"ok":true,"agent":true,"sha":"\#(otherCommit)","warnings":["Different commit"]}"#
        await model.probePluginInstall()
        let payload = try XCTUnwrap(fake.pluginPinInspections.last)
        let params = try JSONDecoder().decode([String: String].self, from: Data(payload.utf8))
        XCTAssertEqual(params, ["action": "inspect", "identifier": "example/tool", "ref": pin, "profile": "default"])
        XCTAssertNil(model.capabilities.pluginInstall?.review?.probe, "another commit's warnings cannot become the review")
        XCTAssertTrue(model.capabilities.pluginInstall?.review?.canInstallUnreviewedPin == true)
        await model.runPluginInstall()
        XCTAssertTrue(fake.pluginInstallRequests.isEmpty)
        fake.fail["callRaw"] = .Rpc(code: 4000, message: "Unsupported ref")
        await model.probePluginInstall()
        XCTAssertTrue(model.capabilities.pluginInstall?.review?.canInstallUnreviewedPin == true)
        await model.runPluginInstall(withoutReviewedCommit: true)
        XCTAssertEqual(fake.pluginInstallRequests.last?.request.refSha, pin)
        XCTAssertNil(fake.pluginInstallRequests.last?.request.inspectedSha)
    }

    func testChangingThePinDropsAnInspectionStillInFlight() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "example/tool"
        await model.submitPluginInstallSource()

        let first = String(repeating: "b", count: 40)
        let next = String(repeating: "c", count: 40)
        model.capabilities.pluginInstall?.review?.refSha = first
        fake.pluginPinInspectionResult = #"{"ok":true,"agent":true,"sha":"\#(first)"}"#
        fake.inspectPluginDelay = .milliseconds(150)
        let oldProbe = Task { await model.probePluginInstall() }
        await eventually("pin inspection sent") { !fake.calls("callRaw plugins.manage").isEmpty }
        model.capabilities.pluginInstall?.review?.refSha = next
        await oldProbe.value
        XCTAssertNil(model.capabilities.pluginInstall?.review?.probe)
        XCTAssertFalse(model.capabilities.pluginInstall?.review?.canInstallUnreviewedPin == true)

        fake.inspectPluginDelay = nil
        fake.pluginPinInspectionResult = #"{"ok":true,"agent":true,"sha":"\#(next)","warnings":["Reviewed warning"]}"#
        await model.probePluginInstall()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.probe?.warnings, ["Reviewed warning"])
        await model.runPluginInstall()
        XCTAssertEqual(fake.pluginInstallRequests.last?.request.refSha, next)
    }

    func testStaleRowActionsAndConfirmationsCannotDispatchToAnotherProfile() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        let original = try XCTUnwrap(model.capabilityActionContext)
        model.requestRemoveMcpServer(Self.docs)
        let confirmation = try XCTUnwrap(model.capabilities.confirmationRequest)

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await model.performCapabilityAction(original) { await self.model.toggleMcpServer(Self.docs, false) }
        await model.confirmCapability(confirmation)
        XCTAssertTrue(fake.calls("mcpSetEnabled").isEmpty)
        XCTAssertTrue(fake.calls("mcpRemoveServer").isEmpty)

        model.setCapabilityScope(original.scope)
        model.requestRemoveMcpServer(Self.docs)
        let current = try XCTUnwrap(model.capabilities.confirmationRequest)
        await model.confirmCapability(confirmation)
        XCTAssertEqual(model.capabilities.confirmationRequest, current)
        XCTAssertTrue(fake.calls("mcpRemoveServer").isEmpty)
        await model.confirmCapability(current)
        XCTAssertEqual(fake.calls("mcpRemoveServer"), ["mcpRemoveServer default docs"])
    }

    func testConnectorReconnectRequiresAnAccountChoiceAndSendsItsID() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        model.capabilityTasks.operationPoll = .seconds(30)
        let work = ConnectorAccount(connectionId: "c1", connector: "drive", status: "expired", label: "Work", alias: "work", active: true)
        let personal = ConnectorAccount(connectionId: "c2", connector: "drive", status: "expired", label: "Personal", alias: "home", active: false)
        fake.capAccounts = ["g1/default": [work, personal]]
        model.capabilities.accounts = [work]

        await model.connectConnector("drive", reconnect: true)
        XCTAssertEqual(model.connectorAccounts("drive").map(\.label), ["Work", "Personal"])
        XCTAssertTrue(fake.calls("connectConnector").isEmpty)
        await model.connectConnector("drive", reconnect: true, account: personal)
        XCTAssertEqual(fake.calls("connectConnector"), ["connectConnector default drive reconnect=true account=c2"])
        await model.stopWaitingForSignIn("drive", operationID: "older-operation")
        XCTAssertTrue(fake.calls("giveUpConnectorSignIn").isEmpty)
    }

    func testMcpSummariesHideAddressCredentialsAndSensitiveArgumentValues() async {
        var server = Self.docs
        server.url = "https://private-user:private-password@docs.example/mcp?token=private-query&x=secret#private-fragment"
        XCTAssertEqual(HermesAppModel.mcpServerSummary(server), "https://docs.example/mcp")
        server.url = nil
        server.command = "uvx"
        server.args = ["serve", "--token", "one", "--api-key=two", "MY_KEY=three", "ACCESS_TOKEN=four", "APP_SECRET=five",
                       "DB_PASSWORD=six", "--password seven==", "--port", "6000",
                       "https://arg-user:arg-pass@arg.example/mcp?token=eight", "--url=https://another.example/mcp?key=nine",
                       "--header=Authorization: Bearer ten"]
        XCTAssertEqual(HermesAppModel.mcpServerSummary(server),
                       "uvx serve --token ••• --api-key=••• MY_KEY=••• ACCESS_TOKEN=••• APP_SECRET=••• DB_PASSWORD=••• --password ••• --port 6000 https://arg.example/mcp --url=https://another.example/mcp --header=Authorization: •••")
    }

    func testToolsetToggleRefreshWinsOverAPreMutationRead() async throws {
        try await connect("g1")
        fake.capToolsets = ["g1/default": [FakeGatewayClient.toolset("web", enabled: false)]]
        model.capabilityScreenAppeared()
        model.selectCapabilityTab(.toolsets)
        await eventually("toolset list") { model.capabilities.toolsets?.value?.first?.enabled == false }
        let scope = try XCTUnwrap(model.capabilities.scope)
        let reads = fake.calls("capabilityToolsets").count
        fake.toolsetReadDelays = [.milliseconds(150)]
        let oldRead = Task { await model.loadToolsets(scope) }
        await eventually("old toolset read sent") { fake.calls("capabilityToolsets").count > reads }

        await model.setToolsetEnabled("web", true)
        XCTAssertEqual(fake.calls("capabilityToolsets").count, reads + 2, "the write triggers a fresh read")
        await oldRead.value
        XCTAssertEqual(model.capabilities.toolsets?.value?.first?.enabled, true)
    }

    func testSavingAnMcpEditInvalidatesATestAlreadyInFlight() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        fake.capMcp = ["g1/default": [Self.docs]]
        fake.mcpTestDelay = .milliseconds(150)
        let oldTest = Task { await model.testMcpServer("docs") }
        await eventually("test sent") { !fake.calls("mcpTestServer").isEmpty }

        model.beginMcpForm(Self.docs)
        model.capabilities.mcpForm?.url = "https://docs.example/new"
        await model.saveMcpForm()
        XCTAssertEqual(fake.calls("mcpEditServer"), ["mcpEditServer default docs url=https://docs.example/new"])
        await oldTest.value
        XCTAssertNil(model.capabilities.mcpTests["docs"], "the old address's test must stay cleared")
        await model.testMcpServer("docs")
        XCTAssertEqual(model.capabilities.mcpTests["docs"]?.value?.ok, true)
    }

    func testConnectorAndHubPollingPauseAndCheckImmediatelyOnReturn() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        model.capabilityTasks.operationPoll = .milliseconds(150)
        model.capabilityTasks.hubPoll = .milliseconds(150)
        let hub = Task { await model.installHubSkill("example/tool") }
        await eventually("initial Hub poll") { model.capabilities.hubActions["example/tool"]?.lines == ["working"] }
        await model.connectConnector("drive")
        model.setAppActive(false)
        try await Task.sleep(for: .milliseconds(225))
        XCTAssertTrue(fake.calls("connectorOperation").isEmpty)
        XCTAssertEqual(fake.calls("actionStatus").count, 1)

        fake.operationPolls = [ConnectorOperation(opId: "op-1", settled: true, settledBy: "all_resolved", deadlineAt: 0,
                                                  targets: [ConnectorTarget(name: "drive", state: "connected", detail: nil, connectUrl: nil)])]
        model.capabilityTasks.operationPoll = .seconds(30)
        model.capabilityTasks.hubPoll = .seconds(30)
        model.setAppActive(true)
        await eventually("connector rechecked") { model.capabilities.operations["drive"] == nil }
        await eventually("Hub rechecked") { model.capabilities.hubActions["example/tool"]?.succeeded == true }
        XCTAssertEqual(fake.calls("connectorOperation").count, 1)
        XCTAssertEqual(fake.calls("actionStatus").count, 2)
        await hub.value
    }

    func testAHubActionKeepsFollowingThroughADroppedSocket() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        // Back from the background the socket is still reconnecting: a status read fails with
        // NotConnected, which must not end the install.
        fake.fail["actionStatus"] = .NotConnected
        let hub = Task { await model.installHubSkill("example/tool") }
        await eventually("a status read failed") { fake.calls("actionStatus").count >= 1 }
        XCTAssertNil(model.capabilities.hubActions["example/tool"]?.failure)
        fake.fail["actionStatus"] = nil
        await eventually("install finished") { model.capabilities.hubActions["example/tool"]?.succeeded == true }
        await hub.value
    }

    func testHubWaitEndsEvenWhenAStatusRequestIsStillInFlight() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        model.capabilityTasks.hubWaitLimit = .milliseconds(100)
        fake.hubStatusDelay = .milliseconds(250)
        fake.hubActionStaysRunning = true
        let hub = Task { await model.installHubSkill("example/slow") }
        await eventually("timed out") { model.capabilities.hubActions["example/slow"]?.failure?.contains("Stopped waiting") == true }
        XCTAssertEqual(fake.calls("actionStatus").count, 1)
        await hub.value
        XCTAssertFalse(model.capabilities.hubActions["example/slow"]?.running == true, "late status cannot reopen a timed-out action")
    }

    func testMcpDraftBecomesCleanAgainWhenEditsAreRevertedOrDiscarded() async throws {
        try await connect("g1")
        model.capabilityScreenAppeared()
        model.beginMcpForm(Self.docs)
        XCTAssertFalse(model.capabilities.mcpFormIsDirty)
        model.capabilities.mcpForm?.url = "https://example.com/edited"
        XCTAssertTrue(model.capabilities.mcpFormIsDirty)
        model.capabilities.mcpForm?.url = try XCTUnwrap(Self.docs.url)
        XCTAssertFalse(model.capabilities.mcpFormIsDirty)
        model.beginMcpForm()
        XCTAssertFalse(model.capabilities.mcpFormIsDirty)
        model.capabilities.mcpForm?.arguments.append("")
        XCTAssertTrue(model.capabilities.mcpFormIsDirty)
        model.closeMcpForm()
        XCTAssertFalse(model.capabilities.mcpFormIsDirty)
    }

    func testRedactedMcpTextScrubsMultilineHeadersFlagsNestedEnvAndCatalogErrors() async throws {
        let raw = """
        ConnectError https://user:pw@host.example/mcp?api_key=abc
        Authorization: Bearer sk-live-secret-1
        failed with --token sk-live-secret-2 and --env=API_KEY=sk-live-secret-3
        header X-API-Key: sk-live-secret-4 inline Authorization: Bearer sk-live-secret-5
        Missing key: GITHUB_TOKEN
        Unknown token: sk-live-secret-99
        Set password: super-secret-password
        Missing token: missing-secret-100
        Required secret: required-api-secret
        Required authorization: Bearer abc123secret
        Empty key: unknown_prod_secret_42
        Configure key: REQUIRED_PROD_SECRET_123
        rejected standalone sk-live-standalone-88 and ghp_1234567890abcdef and AKIAIOSFODNN7EXAMPLE
        jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.sig12345
        {"authorization":"Bearer sk-live-secret-6","api_key": "sk-live-secret-7","error":"sk-live-secret-8","header":"Bearer json-bearer-9","status":"unauthorized"}
        """
        let scrubbed = HermesAppModel.redactedMcpText(raw)
        XCTAssertFalse(scrubbed.contains("sk-live-secret"))
        XCTAssertFalse(scrubbed.contains("sk-live-standalone-88"))
        XCTAssertFalse(scrubbed.contains("ghp_1234567890abcdef"))
        XCTAssertFalse(scrubbed.contains("AKIAIOSFODNN7EXAMPLE"))
        XCTAssertFalse(scrubbed.contains("eyJhbGciOiJIUzI1NiJ9"))
        XCTAssertFalse(scrubbed.contains("super-secret-password"))
        XCTAssertFalse(scrubbed.contains("missing-secret-100"))
        XCTAssertFalse(scrubbed.contains("required-api-secret"))
        XCTAssertFalse(scrubbed.contains("abc123secret"))
        XCTAssertFalse(scrubbed.contains("unknown_prod_secret_42"))
        XCTAssertFalse(scrubbed.contains("REQUIRED_PROD_SECRET_123"))
        XCTAssertFalse(scrubbed.contains("json-bearer-9"))
        XCTAssertFalse(scrubbed.contains("user:pw"))
        XCTAssertFalse(scrubbed.contains("api_key=abc"))
        XCTAssertTrue(scrubbed.contains("https://host.example/mcp"))
        XCTAssertTrue(scrubbed.contains("Authorization: •••"))
        XCTAssertTrue(scrubbed.contains("--token •••"))
        XCTAssertTrue(scrubbed.contains("--env=API_KEY=•••"))
        XCTAssertTrue(scrubbed.contains("X-API-Key: •••"))
        XCTAssertTrue(scrubbed.contains("Missing key: •••"), "sensitive key values are redacted conservatively even after prose prefixes: \(scrubbed)")
        XCTAssertTrue(scrubbed.contains("Unknown token: •••"))
        XCTAssertTrue(scrubbed.contains("Set password: •••"))
        XCTAssertTrue(scrubbed.contains("Required authorization: •••"))
        XCTAssertTrue(scrubbed.contains(#""authorization":"•••""#), "must redact JSON authorization value: \(scrubbed)")
        XCTAssertTrue(scrubbed.contains(#""api_key": "•••""#), "must redact JSON api_key value: \(scrubbed)")
        XCTAssertTrue(scrubbed.contains(#""error":"•••""#), "must redact secret-shaped JSON value even under a non-sensitive key: \(scrubbed)")
        XCTAssertTrue(scrubbed.contains(#""header":"•••""#), "must redact Bearer JSON value even under a non-sensitive key: \(scrubbed)")
        XCTAssertTrue(scrubbed.contains(#""status":"unauthorized""#))

        // Secrets that themselves start with prose-looking words must also be redacted.
        let proseShapedSecrets = HermesAppModel.redactedMcpText("""
        key: missing-real-secret
        token: unknown-live-token
        password: set_real_password
        secret=required_secret_value
        """)
        XCTAssertFalse(proseShapedSecrets.contains("missing-real-secret"))
        XCTAssertFalse(proseShapedSecrets.contains("unknown-live-token"))
        XCTAssertFalse(proseShapedSecrets.contains("set_real_password"))
        XCTAssertFalse(proseShapedSecrets.contains("required_secret_value"))

        // Inline no-space `Authorization:Bearer <raw>` / `Authorization:Basic <raw>` and CRLF multiline headers.
        let noSpaceAuth = HermesAppModel.redactedMcpText("401 Authorization:Bearer myrawsecretvalue123 failed")
        XCTAssertEqual(noSpaceAuth, "401 Authorization: ••• failed")
        XCTAssertFalse(noSpaceAuth.contains("myrawsecretvalue123"))

        let noSpaceBasic = HermesAppModel.redactedMcpText("401 Authorization:Basic dXNlcjpwYXNz failed")
        XCTAssertEqual(noSpaceBasic, "401 Authorization: ••• failed")
        XCTAssertFalse(noSpaceBasic.contains("dXNlcjpwYXNz"))

        // Other auth schemes (`Token`, `Bot`, `ApiKey`, custom scheme words) inline in the middle of a line.
        let noSpaceToken = HermesAppModel.redactedMcpText("401 Authorization:Token mytokenxyz123 failed")
        XCTAssertEqual(noSpaceToken, "401 Authorization: ••• failed")
        XCTAssertFalse(noSpaceToken.contains("mytokenxyz123"))

        let spacedToken = HermesAppModel.redactedMcpText("401 Authorization: Token mytokenxyz456 failed")
        XCTAssertEqual(spacedToken, "401 Authorization: ••• failed")
        XCTAssertFalse(spacedToken.contains("mytokenxyz456"))

        let customScheme = HermesAppModel.redactedMcpText("401 Authorization:CustomScheme secretval789 failed")
        XCTAssertEqual(customScheme, "401 Authorization: ••• failed")
        XCTAssertFalse(customScheme.contains("secretval789"))

        let xApiKeyWord = HermesAppModel.redactedMcpText("401 X-Api-Key: secretword failed")
        XCTAssertEqual(xApiKeyWord, "401 X-Api-Key: ••• failed")
        XCTAssertFalse(xApiKeyWord.contains("secretword"))

        let crlfHeaders = HermesAppModel.redactedMcpText("401 failed\r\nAuthorization: Bearer crlfsecret1\r\nX-Api-Key: crlfsecret2")
        XCTAssertFalse(crlfHeaders.contains("crlfsecret1"))
        XCTAssertFalse(crlfHeaders.contains("crlfsecret2"))
        XCTAssertTrue(crlfHeaders.contains("Authorization: •••"))
        XCTAssertTrue(crlfHeaders.contains("X-Api-Key: •••"))

        var headerArgServer = Self.docs
        headerArgServer.url = nil
        headerArgServer.command = "curl"
        headerArgServer.args = ["-H", "Authorization:Bearer", "myrawsecretvalue123", "https://api.example/v1"]
        let headerSummary = HermesAppModel.mcpServerSummary(headerArgServer)
        XCTAssertFalse(headerSummary.contains("myrawsecretvalue123"))
        XCTAssertTrue(headerSummary.contains("Authorization: •••"))

        // signInLink rejects unsafe URL schemes and accepts http(s).
        let badOp = ConnectorOperation(
            opId: "op1", settled: false, settledBy: nil, deadlineAt: 0,
            targets: [ConnectorTarget(name: "github", action: "connect", state: "initiated", detail: nil, connectUrl: "javascript:alert(1)")]
        )
        XCTAssertNil(HermesAppModel.signInLink(badOp))
        let fileOp = ConnectorOperation(
            opId: "op2", settled: false, settledBy: nil, deadlineAt: 0,
            targets: [ConnectorTarget(name: "github", action: "connect", state: "initiated", detail: nil, connectUrl: "file:///etc/passwd")]
        )
        XCTAssertNil(HermesAppModel.signInLink(fileOp))
        let goodOp = ConnectorOperation(
            opId: "op3", settled: false, settledBy: nil, deadlineAt: 0,
            targets: [ConnectorTarget(name: "github", action: "connect", state: "initiated", detail: nil, connectUrl: "https://auth.example/device")]
        )
        XCTAssertEqual(HermesAppModel.signInLink(goodOp)?.absoluteString, "https://auth.example/device")

        var nestedServer = Self.docs
        nestedServer.url = nil
        nestedServer.command = "uvx"
        nestedServer.args = ["--env=GITHUB_TOKEN=ghp_supersecret", "serve"]
        let summary = HermesAppModel.mcpServerSummary(nestedServer)
        XCTAssertFalse(summary.contains("ghp_supersecret"))
        XCTAssertTrue(summary.contains("--env=GITHUB_TOKEN=•••"))

        try await connect("g1")
        let entry = McpCatalogEntry(name: "github", description: "GitHub", installed: false, enabled: false, requires: ["GITHUB_TOKEN"], transport: "stdio")
        fake.mcpTestOutcome = McpTestOutcome(
            ok: false, error: "401 Authorization: Bearer ghp_leaked", tools: [], prompts: nil, resources: nil, oauthNeeded: false
        )
        let res = await model.setUpMcpCatalogEntry(gatewayId: "g1", profile: "default", entry: entry, keys: ["GITHUB_TOKEN": "ghp_leaked"])
        XCTAssertFalse(res.ok)
        XCTAssertFalse(res.message.contains("ghp_leaked"))

        fake.mcpTestOutcome = McpTestOutcome(
            ok: false, error: nil, tools: [], prompts: nil, resources: nil, oauthNeeded: true
        )
        let oauthRes = await model.setUpMcpCatalogEntry(gatewayId: "g1", profile: "default", entry: entry, keys: [:])
        XCTAssertFalse(oauthRes.ok)
        XCTAssertTrue(oauthRes.message.localizedCaseInsensitiveContains("OAuth"))
    }
}
