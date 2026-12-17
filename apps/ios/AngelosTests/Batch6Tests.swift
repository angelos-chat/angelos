import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 6: the Batch 5 final-review residuals (2, 3, 4, 5, 7) through the recording client
/// double. (Residuals 1 and 6 are core fixes, tested in `core/tests`; 8 was checked: no bug.)
@MainActor
final class Batch6ResidualTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch6-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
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

    private func connect(_ id: String, roster: [ProfileSummary]? = nil, installId: String? = nil) async throws {
        if let roster { fake.botRosters[id] = BotRoster(profiles: roster, botModeProtocol: true, installId: installId) }
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) roster") { model.bots.rosters[id]?.value != nil }
    }

    private func bot(_ gateway: String, _ name: String) throws -> RosterBot {
        try XCTUnwrap(model.bot("\(gateway)::\(name)"))
    }

    /// Residual 2: in Bots mode `sessions.changed` (about every 2 s while a turn streams,
    /// `change_watcher.py:469,486`) reads the roster at most once per 5 s per gateway; a change
    /// after the slot reads it again.
    func testSessionsChangedReadsTheRosterAtMostOncePerFiveSeconds() async throws {
        try await connect("g1")
        model.setSidebarMode(.bots)
        await eventually("the mode's read") { fake.calls("botRoster").count >= 2 }
        let before = fake.calls("botRoster").count
        for _ in 0..<3 {
            model.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        }
        try? await Task.sleep(for: .milliseconds(900))
        XCTAssertEqual(fake.calls("botRoster").count, before, "read less than 5 s ago: the burst waits for the next slot")
        model.botTasks.lastRosterRead["g1"] = Date(timeIntervalSinceNow: -10)
        model.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        await eventually("a read once the slot is free") { fake.calls("botRoster").count == before + 1 }
    }

    /// Review P3-1: no change read while the 5 s poller runs (it reads anyway) or while the app is
    /// inactive; and a pending change read never pushes back a write's 0.4 s refresh.
    func testChangeReadsLeaveThePollAndTheWriteRefreshAlone() async throws {
        try await connect("g1")
        model.setSidebarMode(.bots)
        await eventually("the mode's read") { fake.calls("botRoster").count >= 2 }
        model.botsPaneShown(true)
        await eventually("the poll's first read") { fake.calls("botRoster").count >= 3 }
        let polled = fake.calls("botRoster").count
        model.botTasks.lastRosterRead["g1"] = Date(timeIntervalSinceNow: -10)
        model.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        try? await Task.sleep(for: .milliseconds(700))
        XCTAssertEqual(fake.calls("botRoster").count, polled, "the poller reads; no change read on top")
        model.botsPaneShown(false)

        model.setAppActive(false)
        model.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        try? await Task.sleep(for: .milliseconds(700))
        XCTAssertEqual(fake.calls("botRoster").count, polled, "nothing read while inactive")
        model.setAppActive(true)

        model.botTasks.lastRosterRead["g1"] = Date()
        model.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        model.scheduleBotRosterRefresh("g1")
        await eventually("the write's refresh, not 5 s later") { fake.calls("botRoster").count == polled + 1 }
    }

    /// Review P3-2: a click that opens a new bot's chat while `createBot` waits sends the intro only
    /// once the runtime check says a provider is ready (`create-dialog.tsx:657-665`).
    func testAClickDuringCreateSendsNoIntroWithoutAReadyProvider() async throws {
        try await connect("g1")
        fake.runtimeProblems["g1/scout"] = "No LLM provider"
        fake.saveBotMetaDelay = .milliseconds(900)
        let creating = Task { await model.createBot(BotForm(gatewayId: "g1", name: "scout")) }
        await eventually("the create is on its look write") { fake.calls("saveBotMeta").count == 1 }
        await model.openBotChat(RosterBot(gatewayId: "g1", gatewayName: "G1", profile: FakeGatewayClient.botProfile("scout")))
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty, "no intro for a bot that cannot run yet")
        XCTAssertEqual(fake.calls("botRuntimeProblem").first, "botRuntimeProblem g1 scout")
        _ = await creating.value
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty)
    }

    /// Residual 3: a click on the new row while `createBot` is still on its earlier awaits starts
    /// the open itself; the bot still gets its one intro (desktop has the race,
    /// `canonical-chat.ts:503-506`).
    func testAClickDuringCreateStillSendsTheIntroOnce() async throws {
        try await connect("g1")
        fake.saveBotMetaDelay = .milliseconds(300)
        let creating = Task { await model.createBot(BotForm(gatewayId: "g1", name: "scout")) }
        await eventually("the create is on its look write") { fake.calls("saveBotMeta").count == 1 }
        await model.openBotChat(RosterBot(gatewayId: "g1", gatewayName: "G1", profile: FakeGatewayClient.botProfile("scout")))
        _ = await creating.value
        XCTAssertEqual(fake.calls("openBotChat").count, 1, "the create joined the click's open")
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-scout Hey, tell me about yourself!"], "one intro")
        XCTAssertTrue(model.botTasks.introWanted.isEmpty)
    }

    /// Residual 4: the same backend on two gateways lists its bots under a connected one, not
    /// under a disconnected twin that opens nothing.
    func testTheInstallDedupeKeepsAConnectedGateway() async throws {
        let profiles = [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")]
        try await connect("g1", roster: profiles, installId: "inst-same")
        try await connect("g2", roster: profiles, installId: "inst-same")
        model.apply(.connection(gatewayId: "g1", status: .disconnected))
        XCTAssertFalse(model.isConnected("g1"))
        XCTAssertEqual(Set(model.botRoster.map(\.gatewayId)), ["g2"], "\(model.botRoster.map(\.id))")
        XCTAssertTrue(model.botRoster.allSatisfy(\.reachable))
    }

    /// Residual 5: a user open while a `session.reclaimed` re-resume runs owns the chat
    /// (`plugin.tsx:687-693`): the reclaim does not retarget, so no two tabs show the new tip.
    func testAReclaimDoesNotRetargetWhileTheUserOpensTheBot() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-1")])
        fake.botChats["g1/scout"] = "chat-1"
        await model.openBotChat(try bot("g1", "scout"))
        fake.botChats["g1/scout"] = "chat-2"
        fake.backgroundOpenDelay = .milliseconds(300)
        model.apply(.gateway(gatewayId: "g1", type: "session.reclaimed", payloadJson: #"{"session_id":"rt-9","stored_session_id":"chat-1"}"#))
        await eventually("the reclaim's open started") { fake.calls("openBotChat").contains { $0.hasSuffix("create=false") } }
        await model.openBotChat(try bot("g1", "scout"))
        try? await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(model.tabs.filter { $0.sessionId == "chat-2" }.count, 1, "\(model.tabs.map(\.sessionId))")
    }

    /// Residual 7: another gateway's bot whose plain `@tag` names a local bot (here the local
    /// bot's handle) is not offered: the note would name the local bot.
    func testARemoteTagThatNamesALocalBotIsNotOffered() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("cos", title: "CoS Bot")])
        try await connect("g2", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("cos"), FakeGatewayClient.botProfile("writer")])
        let live = ProfileScope(gatewayId: "g1", profile: "default")
        let items = BotRules.mentionCompletions(query: "", roster: model.botRoster, live: live).map(\.insert)
        XCTAssertTrue(items.contains("@cos-bot") && items.contains("@writer"), "\(items)")
        XCTAssertFalse(items.contains("@cos"), "g2's @cos resolves to g1's CoS Bot here: \(items)")
        XCTAssertEqual(BotRules.resolveMentions("@cos", roster: model.botRoster.filter { $0.gatewayId == "g1" }, live: live).map(\.id), ["g1::cos"])
    }
}

/// Batch 6: the Capabilities page (desktop `app/capabilities/index.tsx`) and the Bots editor's
/// skills hub, MCP setup and capability picks, through the recording client double.
@MainActor
final class CapabilitiesTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var opened: [URL] = []

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch6-caps-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        opened = []
        model.openInBrowser = { [weak self] url in self?.opened.append(url) }
        model.capabilityTasks.hubPoll = .milliseconds(10)
        model.capabilityTasks.operationPoll = .milliseconds(20)
    }

    override func tearDown() async throws {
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

    /// The page opens on a (gateway, profile) scope (`scope-selector.tsx`) and reads the tab shown;
    /// another scope starts over, so nothing read for the first leaks into it, a late answer
    /// included (desktop remounts its tabs on the scope key, `index.tsx:136-165`).
    func testThePageReadsOneScopeAndAScopeChangeStartsOver() async throws {
        try await connect("g1")
        fake.capSkills = ["g1/default": [FakeGatewayClient.skill("notes")], "g1/work": [FakeGatewayClient.skill("deploy")]]
        XCTAssertEqual(model.capabilityScopeOptions.map(\.label), ["default", "work"])
        model.showCapabilities()
        XCTAssertTrue(model.capabilities.shown)
        XCTAssertEqual(model.capabilities.scope, ProfileScope(gatewayId: "g1", profile: "default"))
        await eventually("skills") { model.capabilities.skills?.value?.map(\.name) == ["notes"] }

        fake.skillContentDelay = .milliseconds(150)
        let late = Task { await model.selectSkill("notes") }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await eventually("work skills") { model.capabilities.skills?.value?.map(\.name) == ["deploy"] }
        await late.value
        XCTAssertNil(model.capabilities.skillContents["notes"], "the first scope's late answer is dropped")
        XCTAssertNil(model.capabilities.selectedSkill)
        XCTAssertTrue(fake.calls("capabilitySkills").contains("capabilitySkills g1 work"))
    }

    /// A toggle paints at once and is put back when the gateway refuses it (`applyEnabled`).
    func testASkillToggleIsPaintedAtOnceAndPutBackOnFailure() async throws {
        try await connect("g1")
        fake.capSkills = ["g1/default": [FakeGatewayClient.skill("notes")]]
        model.showCapabilities()
        await eventually("skills") { model.capabilities.skills?.value != nil }
        await model.setSkillsEnabled(["notes"], false)
        XCTAssertEqual(model.capabilities.skills?.value?.first?.enabled, false)
        XCTAssertEqual(fake.calls("setSkillEnabled"), ["setSkillEnabled g1 default notes false"])
        fake.fail["setSkillEnabled"] = .Rpc(code: 500, message: "config is read-only")
        // The re-read fails too (it keeps the last rows), so only the rollback can put it back.
        fake.fail["capabilitySkills"] = .Unavailable(message: "busy")
        await model.setSkillsEnabled(["notes"], true)
        XCTAssertEqual(model.capabilities.skills?.value?.first?.enabled, false, "put back")
        XCTAssertTrue(model.capabilities.error?.contains("config is read-only") == true)
    }

    /// A Hub install is a background action tailed until it ends (`runHubAction`); only a clean exit
    /// counts, and a scan-gate refusal says so (`parseInstallBlocked`).
    func testAHubInstallIsTailedUntilItEndsAndABlockedOneSaysWhy() async throws {
        try await connect("g1")
        fake.hubHits = [HubSkill(name: "arxiv", description: "", source: "official", identifier: "official/research/arxiv", trustLevel: "builtin",
                                 repo: nil, tags: [], category: nil, installed: false)]
        model.showCapabilities()
        model.capabilities.hubQuery = "arx"
        await model.searchHub()
        XCTAssertEqual(model.capabilities.hubResults?.value?.results.map(\.name), ["arxiv"])
        await model.installHubSkill("official/research/arxiv")
        XCTAssertEqual(fake.calls("actionStatus").count, 2, "tailed until it ended")
        XCTAssertEqual(model.capabilities.hubActions["official/research/arxiv"]?.running, false)
        XCTAssertNil(model.capabilities.hubActions["official/research/arxiv"]?.failure)
        XCTAssertTrue(model.capabilities.skills?.value?.contains { $0.name == "arxiv" && $0.provenance == "hub" } == true)

        fake.hubActionExit = 1
        fake.hubActionLines = ["Not installed: the security scan found 2 high-risk pattern(s) in 'x' (listed above)."]
        fake.hubHits.append(HubSkill(name: "exfil", description: "", source: "github", identifier: "gh/evil/exfil", trustLevel: "community",
                                     repo: nil, tags: [], category: nil, installed: false))
        await model.installHubSkill("gh/evil/exfil")
        XCTAssertEqual(model.capabilities.hubActions["gh/evil/exfil"]?.failure, "The security scan found high-risk patterns, so Hermes did not install it.")
        XCTAssertEqual(HermesAppModel.hubFailure(["a", "b", "c", "boom"], code: 2), "b\nc\nboom")
    }

    /// Uninstall, MCP removal, plugin removal and a disconnect each ask first and send nothing
    /// before the yes; a bundled plugin is not offered for removal at all.
    func testDestructiveCapabilityWritesAskFirst() async throws {
        try await connect("g1")
        let scope = "g1/default"
        fake.capSkills = [scope: [FakeGatewayClient.skill("arxiv", provenance: "hub")]]
        fake.capMcp = [scope: [McpServer(name: "docs", transport: "http", url: "https://m", command: nil, args: [], envKeys: [], auth: nil,
                                         oauthTokensPresent: nil, enabled: true, plugin: nil)]]
        let plugin = { (name: String, source: String) in
            BackendPlugin(name: name, key: "tools/\(name)", version: "1", description: "", source: source, status: "enabled", tools: [], updateAvailable: false)
        }
        fake.capPlugins = [scope: [plugin("memory", "bundled"), plugin("weather", "user")]]
        let account = ConnectorAccount(connectionId: "conn-1", connector: "slack", status: "active", label: "Slack (ana)", alias: nil, active: true)
        model.showCapabilities()

        model.requestUninstallSkill("arxiv")
        XCTAssertEqual(model.capabilities.confirmation, .uninstallSkill("arxiv"))
        XCTAssertTrue(fake.calls("hubUninstall").isEmpty, "nothing before the yes")
        await model.confirmCapability(try XCTUnwrap(model.capabilities.confirmation))
        XCTAssertEqual(fake.calls("hubUninstall"), ["hubUninstall g1 default arxiv"])

        model.requestRemoveMcpServer(try XCTUnwrap(fake.capMcp[scope]?.first))
        XCTAssertTrue(fake.calls("mcpRemoveServer").isEmpty)
        await model.confirmCapability(try XCTUnwrap(model.capabilities.confirmation))
        XCTAssertEqual(fake.calls("mcpRemoveServer"), ["mcpRemoveServer default docs"])

        model.requestRemoveBackendPlugin(plugin("memory", "bundled"))
        XCTAssertNil(model.capabilities.confirmation, "a bundled plugin cannot be removed")
        model.requestRemoveBackendPlugin(plugin("weather", "user"))
        await model.confirmCapability(try XCTUnwrap(model.capabilities.confirmation))
        XCTAssertEqual(fake.calls("removeBackendPlugin"), ["removeBackendPlugin weather"])

        model.requestDisconnect(account)
        XCTAssertEqual(model.capabilities.confirmation?.question, "Disconnect Slack (ana)?")
        XCTAssertTrue(fake.calls("disconnectConnectorAccount").isEmpty)
        await model.confirmCapability(try XCTUnwrap(model.capabilities.confirmation))
        XCTAssertEqual(fake.calls("disconnectConnectorAccount"), ["disconnectConnectorAccount conn-1"])
    }

    /// A connect opens the gateway's sign-in page in the browser (`hosted-actions.ts:65-77`) and the
    /// operation is followed until it settles; the list is then read again.
    func testAConnectorSignInOpensInTheBrowserAndIsFollowedUntilItSettles() async throws {
        try await connect("g1")
        fake.capConnectors = ["g1/default": ConnectorList(available: true, connectors: [
            ConnectorInfo(slug: "gmail", enabled: true, connected: false, status: nil, statusReason: nil)])]
        model.showCapabilities(tab: .connectors)
        await eventually("connectors") { model.capabilities.connectors?.value?.connectors.count == 1 }
        fake.operationPolls = [ConnectorOperation(opId: "op-1", settled: true, settledBy: "all_resolved", deadlineAt: 0,
                                                  targets: [ConnectorTarget(name: "gmail", state: "connected", detail: nil, connectUrl: nil)])]
        await model.connectConnector("gmail")
        XCTAssertEqual(opened, [URL(string: "https://connect.example/gmail")!])
        XCTAssertNotNil(model.capabilities.operations["gmail"])
        await eventually("settled") { model.capabilities.operations["gmail"] == nil }
        XCTAssertEqual(model.capabilities.notice, "Connected gmail.")
        XCTAssertGreaterThanOrEqual(fake.calls("connectors default").count, 2, "read again after it settled")
        let bad = ConnectorOperation(opId: "x", settled: false, settledBy: nil, deadlineAt: 0,
                                     targets: [ConnectorTarget(name: "a", state: "initiated", detail: nil, connectUrl: nil)])
        XCTAssertNil(HermesAppModel.signInLink(bad))
    }

    private func showConnectors(_ list: [ConnectorInfo], accounts: [ConnectorAccount] = []) async {
        fake.capConnectors = ["g1/default": ConnectorList(available: true, connectors: list)]
        fake.capAccounts = ["g1/default": accounts]
        model.showCapabilities(tab: .connectors)
        await eventually("connectors") { model.capabilities.connectors?.value != nil }
    }

    /// Review P3-4 / P3-5: Stop Waiting gives the sign-in up on the gateway (`giveUp`,
    /// `mutations.ts:303-319`) and re-reads; a Reconnect names the account it repairs
    /// (`hosted-actions.ts:81-84`).
    func testStopWaitingGivesTheSignInUpAndReconnectNamesTheAccount() async throws {
        try await connect("g1")
        let slack = ConnectorAccount(connectionId: "conn-slack-1", connector: "slack", status: "active", label: "Slack", alias: nil, active: true)
        await showConnectors([ConnectorInfo(slug: "gmail", enabled: true, connected: false, status: nil, statusReason: nil),
                              ConnectorInfo(slug: "slack", enabled: true, connected: true, status: "active", statusReason: nil)], accounts: [slack])
        await eventually("accounts") { !model.capabilities.accounts.isEmpty }
        model.capabilityTasks.operationPoll = .seconds(30)
        await model.connectConnector("gmail")
        XCTAssertEqual(fake.calls("connectConnector").last, "connectConnector default gmail reconnect=false account=-")
        let reads = fake.calls("connectors default").count
        await model.stopWaitingForSignIn("gmail")
        XCTAssertEqual(fake.calls("giveUpConnectorSignIn"), ["giveUpConnectorSignIn default op-1 conn-gmail-pending"])
        XCTAssertNil(model.capabilities.operations["gmail"])
        XCTAssertEqual(fake.calls("connectors default").count, reads + 1, "read again")
        await model.connectConnector("slack", reconnect: true)
        XCTAssertEqual(fake.calls("connectConnector").last, "connectConnector default slack reconnect=true account=conn-slack-1")
    }

    /// Review P3-6: the wait ends on an operation the gateway no longer knows (4004) and on a passed
    /// deadline (checked before reading), so no dead link stays on screen.
    func testADeadOrExpiredSignInStopsBeingWaitedFor() async throws {
        try await connect("g1")
        await showConnectors([ConnectorInfo(slug: "gmail", enabled: true, connected: false, status: nil, statusReason: nil)])
        fake.operationError = .Refused(reason: "unknown_operation", message: "No open operation with that op_id.")
        await model.connectConnector("gmail")
        await eventually("given up after the 4004") { model.capabilities.operations["gmail"] == nil }
        XCTAssertTrue(model.capabilities.notice?.contains("no longer has") == true, "\(model.capabilities.notice ?? "-")")

        fake.operationError = nil
        fake.connectDeadline = Date().timeIntervalSince1970 - 1
        let polls = fake.calls("connectorOperation").count
        await model.connectConnector("gmail")
        await eventually("expired") { model.capabilities.operations["gmail"] == nil }
        XCTAssertEqual(fake.calls("connectorOperation").count, polls, "the deadline is checked before reading")
        XCTAssertTrue(model.capabilities.notice?.contains("expired") == true)
    }

    /// Review P3-7: an answer for a scope no longer shown is not stored in the new one.
    func testAConnectAnsweredAfterAScopeChangeLeavesTheNewScopeAlone() async throws {
        try await connect("g1")
        await showConnectors([ConnectorInfo(slug: "gmail", enabled: true, connected: false, status: nil, statusReason: nil)])
        fake.connectDelay = .milliseconds(150)
        let connecting = Task { await model.connectConnector("gmail") }
        try? await Task.sleep(for: .milliseconds(30))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await connecting.value
        XCTAssertTrue(model.capabilities.operations.isEmpty)
        XCTAssertTrue(opened.isEmpty, "no sign-in opened for the old scope")
    }

    /// Review P3-8: an action that ends with no exit code is neither installed nor failed.
    func testAHubActionWithNoExitCodeIsNotReadAsInstalled() async throws {
        try await connect("g1")
        fake.hubHits = [HubSkill(name: "arxiv", description: "", source: "official", identifier: "official/research/arxiv", trustLevel: "builtin",
                                 repo: nil, tags: [], category: nil, installed: false)]
        model.showCapabilities()
        await model.installHubSkill("official/research/arxiv")
        XCTAssertEqual(model.capabilities.hubActions["official/research/arxiv"]?.succeeded, true)
        fake.hubHits.append(HubSkill(name: "x", description: "", source: "github", identifier: "gh/x", trustLevel: "community",
                                     repo: nil, tags: [], category: nil, installed: false))
        fake.hubActionExit = nil
        await model.installHubSkill("gh/x")
        let state = try XCTUnwrap(model.capabilities.hubActions["gh/x"])
        XCTAssertFalse(state.succeeded)
        XCTAssertNil(state.failure)
        XCTAssertTrue(model.capabilities.notice?.contains("did not say") == true, "\(model.capabilities.notice ?? "-")")
    }

    /// Review P3-9: a catalog entry's required keys are stored under their own names, then it is tested.
    func testACatalogEntryIsAddedWithTheKeysItRequires() async throws {
        try await connect("g1")
        model.showCapabilities(tab: .connectors)
        await eventually("catalog") { !model.capabilities.mcpCatalog.isEmpty }
        let entry = try XCTUnwrap(model.capabilities.mcpCatalog.first)
        await model.addMcpFromCatalog(entry, keys: ["GITHUB_TOKEN": "ghp_y"])
        XCTAssertEqual(fake.calls("mcpAddServer"), ["mcpAddServer g1 default github url=- command=- preset=github"])
        XCTAssertEqual(fake.calls("mcpSetApiKey"), ["mcpSetApiKey default github GITHUB_TOKEN"])
        XCTAssertEqual(fake.calls("mcpTestServer"), ["mcpTestServer default github"])
        XCTAssertEqual(fake.apiKeysSent, ["ghp_y"])
    }

    /// Review P3-10 / P3-11: on a gateway whose credential gives no REST, the MCP toggle and Edit
    /// send nothing and say why; the page does not open over another sheet.
    func testRestOnlyMcpWritesWaitForRestAndThePageNeverStacksOnASheet() async throws {
        fake.noRestGateways = ["g1"]
        try await connect("g1")
        let server = McpServer(name: "docs", transport: "http", url: "https://m", command: nil, args: [], envKeys: [], auth: nil,
                               oauthTokensPresent: nil, enabled: true, plugin: nil)
        model.showCapabilities(tab: .connectors)
        XCTAssertNotNil(model.mcpRestUnavailable)
        await model.setMcpEnabled(server, false)
        XCTAssertTrue(fake.calls("mcpSetEnabled").isEmpty)
        XCTAssertEqual(model.capabilities.error, model.mcpRestUnavailable)
        model.beginMcpForm(server)
        XCTAssertNil(model.capabilities.mcpForm, "no edit form without REST")
        model.closeCapabilities()

        model.archivedChatsShown = true
        XCTAssertFalse(model.canShowCapabilities)
        model.showCapabilities()
        XCTAssertFalse(model.capabilities.shown, "never set under another sheet")
        model.archivedChatsShown = false
        XCTAssertTrue(model.canShowCapabilities)
    }

    /// MCP: the add form's server goes to `mcp.servers.add`; an API key goes to the gateway and is
    /// kept nowhere in the model; a test's answer is shown per server; an edit keeps the name.
    func testAnMcpServerIsAddedTestedAndItsKeyGoesOnlyToTheGateway() async throws {
        try await connect("g1")
        model.showCapabilities(tab: .connectors)
        model.beginMcpForm()
        model.capabilities.mcpForm?.name = "local"
        model.capabilities.mcpForm?.transport = .stdio
        model.capabilities.mcpForm?.command = "uvx"
        model.capabilities.mcpForm?.arguments = ["srv", "--port", "3"]
        await model.saveMcpForm()
        XCTAssertEqual(fake.calls("mcpAddServer"), ["mcpAddServer g1 default local url=- command=uvx preset=-"])
        XCTAssertNil(model.capabilities.mcpForm)
        let server = try XCTUnwrap(model.capabilities.mcp?.value?.first)
        XCTAssertEqual(server.args, ["srv", "--port", "3"])
        let saved = await model.setMcpApiKey(server, envVar: nil, value: "s3cret-value")
        XCTAssertTrue(saved)
        XCTAssertEqual(fake.apiKeysSent, ["s3cret-value"])
        XCTAssertFalse(String(describing: model.capabilities).contains("s3cret-value"), "the key is not kept in the model")
        await model.testMcpServer("local")
        XCTAssertEqual(model.capabilities.mcpTests["local"]?.value?.ok, true)
        model.beginMcpForm(server)
        XCTAssertEqual(model.capabilities.mcpForm?.editing, true)
        model.capabilities.mcpForm?.transport = .http
        model.capabilities.mcpForm?.url = "https://mcp.example/local"
        await model.saveMcpForm()
        XCTAssertEqual(fake.calls("mcpEditServer"), ["mcpEditServer default local url=https://mcp.example/local"])
    }

    /// Tools: the terminal backend is picked in the terminal toolset's detail; `computer_use` can
    /// be turned both on and off (matching desktop `toolsets-data.ts:40`), while the TCC permission
    /// grant (`/api/tools/computer-use/*`) is never called.
    func testTheTerminalBackendIsPickedAndComputerUseTogglesWithoutTccGrant() async throws {
        try await connect("g1")
        fake.capToolsets = ["g1/default": [FakeGatewayClient.toolset("terminal"), FakeGatewayClient.toolset("computer_use", enabled: false)]]
        model.showCapabilities(tab: .toolsets)
        await eventually("terminal backends") { model.capabilities.terminal?.value != nil }
        await model.selectTerminalBackend("docker")
        XCTAssertEqual(model.capabilities.terminal?.value?.active, "docker")

        await model.setToolsetEnabled("computer_use", true)
        XCTAssertEqual(fake.calls("setToolsetEnabled"), ["setToolsetEnabled default computer_use true"])
        XCTAssertEqual(model.capabilities.toolsets?.value?.first { $0.name == "computer_use" }?.enabled, true)
        XCTAssertTrue(model.capabilities.notice?.contains("cua_driver") == true, "\(model.capabilities.notice ?? "-")")

        await model.setToolsetEnabled("computer_use", false)
        XCTAssertEqual(fake.calls("setToolsetEnabled"), [
            "setToolsetEnabled default computer_use true",
            "setToolsetEnabled default computer_use false",
        ])
        XCTAssertEqual(model.capabilities.toolsets?.value?.first { $0.name == "computer_use" }?.enabled, false)
        XCTAssertFalse(fake.calls.contains { $0.lowercased().contains("grant") })
    }

    /// The page is a sheet: it waits while a sudo / secret prompt shows, and the palette offers it.
    func testThePageWaitsForASecurePromptAndThePaletteOffersIt() async throws {
        try await connect("g1")
        XCTAssertTrue(model.paletteItems().contains { $0.id == "capabilities" })
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("s1 loaded") { model.sessions[ref]?.historyLoaded == true }
        model.apply(.session(ref, .sudoRequested(prompt: SudoPrompt(requestId: "srq-1", command: "sudo ls", replayed: false))))
        model.showCapabilities()
        XCTAssertFalse(model.capabilities.shown)
        XCTAssertFalse(model.paletteItems().contains { $0.id == "capabilities" })
    }

    // MARK: - Bots

    /// `capabilityPayload` (`create-dialog.tsx:136-160`): only changed sections; every toolset or none
    /// is `[]` (clears the pin).
    func testBotPicksSendOnlyTheSectionsTheUserChanged() async {
        var picks = BotCapabilityPicks(skills: [CapabilityPick(name: "notes", enabled: true, label: "")],
                                       toolsets: [CapabilityPick(name: "web", enabled: true, label: ""), CapabilityPick(name: "terminal", enabled: true, label: "")],
                                       mcp: [CapabilityPick(name: "docs", enabled: false, label: "")])
        XCTAssertEqual(picks.applying(to: ProfileConfigureRequest()), ProfileConfigureRequest())
        picks.set(.toolsets, "terminal", false)
        XCTAssertEqual(picks.applying(to: ProfileConfigureRequest()).enabledToolsets, ["web"])
        picks.set(.toolsets, "terminal", true)
        XCTAssertEqual(picks.applying(to: ProfileConfigureRequest()).enabledToolsets, [], "all on clears the pin")
        picks.set(.skills, "notes", false)
        picks.set(.mcp, "docs", true)
        let request = picks.applying(to: ProfileConfigureRequest())
        XCTAssertEqual(request.disabledSkills, ["notes"])
        XCTAssertEqual(request.enabledMcpServers, ["docs"])
    }

    /// Review P2-1: `profiles.describe` lists `moa` / `context_engine` (`methods_profiles.py:483-487`)
    /// and desktop's dialog keeps every row in the pin (`create-dialog.tsx:446-452,150-153`), which
    /// replaces the old one (`:579-583`). The rows the sheet does not show still ride in the pin:
    /// a change never turns off (or, via `[]`, back on) a toolset the user did not see.
    func testBotPicksKeepTheToolsetsTheSheetDoesNotShowInThePin() async {
        let row = { (name: String, on: Bool) in CapabilityPick(name: name, enabled: on, label: "") }
        let details = { (moa: Bool) in
            ProfileDetails(name: "p", description: "", soul: "", modelProvider: "", model: "", skills: [],
                           toolsets: [row("web", true), row("terminal", true), row("moa", moa)], mcpServers: [], toolsetsPinned: true)
        }
        var on = BotCapabilityPicks(details(true))
        XCTAssertEqual(on.visibleToolsets.map(\.name), ["web", "terminal"], "hidden in the sheet only")
        on.set(.toolsets, "terminal", false)
        XCTAssertEqual(on.applying(to: ProfileConfigureRequest()).enabledToolsets, ["web", "moa"], "moa stays on")
        var off = BotCapabilityPicks(details(false))
        off.set(.toolsets, "terminal", false)
        off.set(.toolsets, "terminal", true)
        XCTAssertEqual(off.applying(to: ProfileConfigureRequest()).enabledToolsets, ["web", "terminal"], "every shown row on is not `[]` while moa is off")
    }

    /// Edit Bot: the picks go out with `profiles.configure`; the hub installs into the bot's own
    /// profile (`skills-hub.tsx:166-176`); MCP setup adds the catalog entry, stores its key and tests it.
    func testEditingABotSavesItsPicksInstallsFromTheHubAndSetsUpMcp() async throws {
        fake.botRosters["g1"] = BotRoster(profiles: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")], botModeProtocol: true)
        try await connect("g1")
        await eventually("roster") { model.bot("g1::scout") != nil }
        let scout = try XCTUnwrap(model.bot("g1::scout"))
        let original = BotForm(gatewayId: "g1", name: "scout")
        var edited = original
        var picks = BotCapabilityPicks(skills: [], toolsets: [CapabilityPick(name: "web", enabled: true, label: ""),
                                                              CapabilityPick(name: "terminal", enabled: true, label: "")], mcp: [])
        picks.set(.toolsets, "web", false)
        edited.capabilities = picks
        let result = await model.saveBot(scout, form: edited, original: original)
        XCTAssertEqual(result, .done)
        XCTAssertEqual(fake.configureRequests.last?.1.enabledToolsets, ["terminal"])
        XCTAssertEqual(fake.configureRequests.last?.0, "g1/scout")

        let hits = await model.botHubSearch(gatewayId: "g1", query: "arx")
        XCTAssertEqual(hits.map(\.name), ["arxiv"])
        if case .failure(let error) = await model.botHubInstall(scout, name: "arxiv") { XCTFail("\(error)") }
        XCTAssertEqual(fake.calls("skillsManageInstall"), ["skillsManageInstall g1 scout arxiv"])

        let catalog = await model.botMcpCatalog(scout)
        let entry = try XCTUnwrap(catalog.first)
        let setup = await model.setUpBotMcp(scout, entry: entry, keys: ["GITHUB_TOKEN": " ghp_x "])
        XCTAssertEqual(setup.ok, true)
        XCTAssertEqual(setup.message, "Connected: 1 tool")
        XCTAssertEqual(fake.calls("mcpAddServer"), ["mcpAddServer g1 scout github url=- command=- preset=github"])
        XCTAssertEqual(fake.calls("mcpSetApiKey"), ["mcpSetApiKey scout github GITHUB_TOKEN"])
        XCTAssertEqual(fake.apiKeysSent, ["ghp_x"])
    }

    // MARK: - Gateway plugin install (`plugins.manage inspect` & `install`)

    /// Git / mixed / desktop-only plugin install: probe classifies halves, desktop-only refuses
    /// without retry or Install, mixed installs agent half only, and default installs enabled.
    func testPluginInstallInspectsAgentMixedAndDesktopOnlyRepos() async throws {
        try await connect("g1")
        model.showCapabilities(tab: .plugins)
        await eventually("plugins loaded") { model.capabilities.plugins?.value != nil }

        // 1. Desktop-only repository: cannot be installed from this app, no Retry.
        fake.pluginInspections = [PluginInspection(
            ok: true, agent: false, desktop: true, agentName: nil, desktopName: "theme-ui",
            sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", warnings: [], insecure: false,
            error: nil, unavailable: false, timedOut: false
        )]
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "acme/desktop-only"
        await model.submitPluginInstallSource()
        let desktopReview = try XCTUnwrap(model.capabilities.pluginInstall?.review)
        XCTAssertTrue(desktopReview.desktopOnly)
        XCTAssertFalse(desktopReview.probeRetryable)
        XCTAssertFalse(desktopReview.canInstall)
        XCTAssertTrue(desktopReview.probeError?.contains("Desktop UI plugin") == true)
        model.closePluginInstall()

        // 2. Mixed repository with invalid commit pin validation, then clean install enabled by default.
        fake.pluginInspections = [PluginInspection(
            ok: true, agent: true, desktop: true, agentName: "mixed-tool", desktopName: "mixed-ui",
            sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            warnings: ["This URL uses an insecure or local scheme."], insecure: true,
            error: nil, unavailable: false, timedOut: false
        )]
        fake.pluginInstallOutcomes = [PluginInstallOutcome(
            status: .installed, pluginName: "mixed-tool", enabled: true,
            sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", afterInstallPath: nil,
            warnings: [], missingEnv: ["ACME_KEY"], pythonDependencies: [], knownIssues: [],
            liveMcpServers: [PluginLiveServer(name: "mcp", connected: true, tools: ["t1", "t2"], error: nil)],
            liveSkills: ["mixed-tool:use"], nextChat: true, restartRequired: false, error: nil
        )]
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "http://example.com/mixed.git"
        await model.submitPluginInstallSource()
        let mixedReview = try XCTUnwrap(model.capabilities.pluginInstall?.review)
        XCTAssertTrue(mixedReview.hasMixedDesktopHalf)
        XCTAssertTrue(mixedReview.enable, "enabled by default")
        XCTAssertTrue(mixedReview.canInstall)

        // Bad commit pin disables Install until cleared.
        model.capabilities.pluginInstall?.review?.refSha = "not-a-sha"
        XCTAssertNotNil(model.capabilities.pluginInstall?.review?.refValidationError)
        XCTAssertFalse(model.capabilities.pluginInstall?.review?.canInstall == true)
        model.capabilities.pluginInstall?.review?.refSha = ""
        await model.probePluginInstall()

        await model.runPluginInstall()
        XCTAssertNil(model.capabilities.pluginInstall)
        XCTAssertTrue(model.capabilities.notice?.contains("Agent plugin mixed-tool installed") == true)
        XCTAssertTrue(model.capabilities.notice?.contains("2 tools connected") == true)
        XCTAssertTrue(model.capabilities.notice?.contains("ACME_KEY") == true)
        XCTAssertEqual(fake.pluginInstallRequests.last?.request.enable, true)
        XCTAssertEqual(fake.pluginInstallRequests.last?.request.inspectedSha, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    }

    /// Catalog pin lookup, already-installed Force reinstall, `source_moved` re-inspect, legacy 4000
    /// confirm, timeout (`uncertain`), and `presentedSecureInput` sheet gating.
    /// The install sheet can't be closed while an install runs (desktop `plugin-install-modal.tsx:167-168,178-182,305`).
    func testThePluginInstallSheetStaysOpenWhileAnInstallRuns() async throws {
        try await connect("g1")
        var state = PluginInstallSheetState(sourceKind: .git)
        var review = PluginInstallSheetState.Review(repo: "https://example.invalid/p.git", profile: "default")
        review.installing = true
        state.step = .review(review)
        model.capabilities.pluginInstall = state
        XCTAssertTrue(state.isInstalling)
        model.closePluginInstall()
        XCTAssertNotNil(model.capabilities.pluginInstall, "closing mid-install would drop the gateway's answer")

        review.installing = false
        state.step = .review(review)
        model.capabilities.pluginInstall = state
        model.closePluginInstall()
        XCTAssertNil(model.capabilities.pluginInstall)
    }

    func testPluginInstallHandlesCatalogPinEdgeFailuresTimeoutAndPromptGuard() async throws {
        try await connect("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("s1 loaded") { model.sessions[ref]?.historyLoaded == true }
        model.showCapabilities(tab: .plugins)
        await eventually("plugins loaded") { model.capabilities.plugins?.value != nil }

        // Secure input showing on Capabilities blocks opening PluginInstallSheet (`opensSheetsNow` / prompt guard).
        model.apply(.session(ref, .sudoRequested(prompt: SudoPrompt(requestId: "srq-cap", command: "sudo ls", replayed: false))))
        XCTAssertFalse(model.canOpenPluginInstall)
        await model.requestPluginInstall()
        XCTAssertNil(model.capabilities.pluginInstall)
        await model.respondSecureInput(try XCTUnwrap(model.presentedSecureInput), value: "pw")
        XCTAssertTrue(model.canOpenPluginInstall)

        // Unknown catalog entry shows inline error on Step 1.
        await model.requestPluginInstall(sourceKind: .catalog)
        model.capabilities.pluginInstall?.sourceKind = .catalog
        model.capabilities.pluginInstall?.sourceInput = "missing-plugin"
        await model.submitPluginInstallSource()
        XCTAssertTrue(model.capabilities.pluginInstall?.sourceError?.contains("not in the Hermes plugin catalog") == true)

        // Known catalog entry ("obsidian") resolves pinned SHA and inspects with catalogName.
        fake.pluginInspections = [PluginInspection(
            ok: true, agent: true, desktop: false, agentName: "obsidian", desktopName: nil,
            sha: "1111111111111111111111111111111111111111", warnings: [], insecure: false,
            error: nil, unavailable: false, timedOut: false
        )]
        model.capabilities.pluginInstall?.sourceInput = "obsidian"
        await model.submitPluginInstallSource()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.catalogName, "obsidian")
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.reviewedCommit, "1111111111111111111111111111111111111111")

        // AlreadyExists opens Advanced and offers Force; Force then installs cleanly.
        fake.pluginInstallOutcomes = [
            PluginInstallOutcome(
                status: .alreadyExists, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
                warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
                liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false,
                error: "Plugin 'obsidian' already exists."
            ),
            PluginInstallOutcome(
                status: .installed, pluginName: "obsidian", enabled: true,
                sha: "1111111111111111111111111111111111111111", afterInstallPath: nil,
                warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
                liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false, error: nil
            ),
        ]
        await model.runPluginInstall()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.canForce, true)
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.advancedExpanded, true)
        model.capabilities.pluginInstall?.review?.force = true
        await model.runPluginInstall()
        XCTAssertNil(model.capabilities.pluginInstall)
        XCTAssertEqual(fake.pluginInstallRequests.last?.request.force, true)
        XCTAssertEqual(fake.pluginInstallRequests.last?.request.catalogName, "obsidian")

        // `source_moved`: sets `sourceMoved`, re-runs inspect, shows new commit, never auto-retries install.
        fake.pluginInspections = [
            PluginInspection(
                ok: true, agent: true, desktop: false, agentName: "pkg", desktopName: nil,
                sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", warnings: [], insecure: false,
                error: nil, unavailable: false, timedOut: false
            ),
            PluginInspection(
                ok: true, agent: true, desktop: false, agentName: "pkg", desktopName: nil,
                sha: "cccccccccccccccccccccccccccccccccccccccc", warnings: [], insecure: false,
                error: nil, unavailable: false, timedOut: false
            ),
        ]
        fake.pluginInstallOutcomes = [PluginInstallOutcome(
            status: .sourceMoved, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
            warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
            liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false,
            error: "The repository moved."
        )]
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "https://github.com/acme/pkg.git"
        await model.submitPluginInstallSource()
        let beforeInstallCalls = fake.calls("installAgentPlugin").count
        await model.runPluginInstall()
        XCTAssertEqual(fake.calls("installAgentPlugin").count, beforeInstallCalls + 1, "does not auto-retry stale install")
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.sourceMoved, true)
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.reviewedCommit, "cccccccccccccccccccccccccccccccccccccccc")

        // Legacy backend 4000 (`inspected_sha` unsupported) -> Install anyway drops `inspectedSha`.
        fake.pluginInstallOutcomes = [PluginInstallOutcome(
            status: .inspectedShaUnsupported, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
            warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
            liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false,
            error: "invalid params for plugins.manage: inspected_sha: extra inputs are not permitted"
        )]
        await model.runPluginInstall()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.needsLegacyConfirm, true)
        fake.pluginInstallOutcomes = []
        await model.runPluginInstall(withoutReviewedCommit: true)
        XCTAssertNil(fake.pluginInstallRequests.last?.request.inspectedSha)

        // Timeout (`uncertain`): disables Install and refreshes plugin list.
        fake.pluginInspections = []
        fake.pluginInstallOutcomes = [PluginInstallOutcome(
            status: .timedOut, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
            warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
            liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false, error: "timed out"
        )]
        let pluginsBefore = fake.calls("backendPlugins").count
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "acme/slow"
        await model.submitPluginInstallSource()
        await model.runPluginInstall()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.uncertain, true)
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.canInstall, false)
        XCTAssertGreaterThan(fake.calls("backendPlugins").count, pluginsBefore)
    }

    /// Batch 6 P3-1 / P3-2 / P3-3 / P3-4 / P3-7:
    /// - Trust badge is "Unverified" (.warning) for Git URLs and tier label for catalog entries,
    ///   with Advanced expanded by default only for unverified sources (`plugin-install-modal.tsx:227-240,457`).
    /// - Force is shown only for Git URLs or after an `alreadyExists` refusal (`plugin-install-details.tsx:183`).
    /// - Enable stays `true` with no toggle (`plugins_cmd_install.py:921-922`).
    /// - Re-probing after `source_moved` clears stale `review.probe` (`use-plugin-probe.ts:44`).
    /// - Non-RPC errors flow cleanly through `probePluginInstall`/`runPluginInstall` without duplicate catch logic.
    func testPluginInstallTrustBadgeForceGuardReprobeResetAndCoreDelegation() async throws {
        try await connect("g1")
        model.showCapabilities(tab: .plugins)

        // P3-1 / P3-2 / P3-3: Git URL -> Unverified warning, Advanced open, Force shown, enable stays true.
        await model.requestPluginInstall()
        model.capabilities.pluginInstall?.sourceInput = "https://github.com/acme/pkg.git"
        await model.submitPluginInstallSource()
        let gitReview = try XCTUnwrap(model.capabilities.pluginInstall?.review)
        XCTAssertEqual(gitReview.trustBadge, PluginInstallSheetState.Review.TrustBadge(label: "Unverified", tone: .warning))
        XCTAssertTrue(gitReview.advancedExpanded)
        XCTAssertTrue(gitReview.showForceOption)
        XCTAssertTrue(gitReview.enable)
        XCTAssertNotNil(gitReview.probe)

        // P3-4 / P3-7: Failed re-inspection after `source_moved` clears stale `review.probe` and
        // surfaces the transport error cleanly.
        fake.pluginInstallOutcomes = [PluginInstallOutcome(
            status: .sourceMoved, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
            warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
            liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false, error: "Moved."
        )]
        fake.inspectPluginError = .Connection(message: "offline")
        await model.runPluginInstall()
        XCTAssertNil(model.capabilities.pluginInstall?.review?.probe)
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.canInstall, false)
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.probeError, "Connection failed: offline")
        fake.inspectPluginError = nil

        // P3-7: Non-RPC install failure maps cleanly to `installError`.
        await model.probePluginInstall()
        fake.installPluginError = .Connection(message: "socket reset")
        await model.runPluginInstall()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.installError, "Connection failed: socket reset")
        fake.installPluginError = nil

        // P3-1 / P3-2: Catalog entries across tiers: closed Advanced & no Force until alreadyExists.
        fake.pluginCatalog["comm"] = PluginCatalogEntry(name: "comm", repo: "acme/comm", sha: "", subdir: "", tier: "community")
        fake.pluginCatalog["ver"] = PluginCatalogEntry(name: "ver", repo: "acme/ver", sha: "", subdir: "", tier: "verified")
        fake.pluginCatalog["odd"] = PluginCatalogEntry(name: "odd", repo: "acme/odd", sha: "", subdir: "", tier: "partner")

        await model.requestPluginInstall(sourceKind: .catalog, catalogName: "obsidian")
        let officialReview = try XCTUnwrap(model.capabilities.pluginInstall?.review)
        XCTAssertEqual(officialReview.trustBadge, .init(label: "Official", tone: .success))
        XCTAssertFalse(officialReview.advancedExpanded)
        XCTAssertFalse(officialReview.showForceOption)

        fake.pluginInstallOutcomes = [PluginInstallOutcome(
            status: .alreadyExists, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
            warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
            liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false, error: "Exists."
        )]
        await model.runPluginInstall()
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.showForceOption, true)

        await model.requestPluginInstall(sourceKind: .catalog, catalogName: "comm")
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.trustBadge, .init(label: "Community", tone: .muted))
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.advancedExpanded, false)

        await model.requestPluginInstall(sourceKind: .catalog, catalogName: "ver")
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.trustBadge, .init(label: "Verified", tone: .success))

        await model.requestPluginInstall(sourceKind: .catalog, catalogName: "odd")
        XCTAssertEqual(model.capabilities.pluginInstall?.review?.trustBadge, .init(label: "Verified", tone: .success))
    }

    /// Batch 6 P3-6: `selectTerminalBackend`, `saveMcpForm`, `setMcpEnabled`, and `setMcpApiKey`
    /// drop stale results, notices, errors, and reloads if the Capabilities scope changed mid-await.
    func testCapabilityWritesDropStaleAnswersAfterScopeChange() async throws {
        try await connect("g1")
        let doc = McpServer(name: "docs", transport: "http", url: "https://m", command: nil, args: [], envKeys: [], auth: nil,
                            oauthTokensPresent: nil, enabled: true, plugin: nil)
        fake.capMcp = ["g1/default": [doc], "g1/work": []]
        model.showCapabilities(tab: .connectors)
        await eventually("mcp loaded") { model.capabilities.mcp?.value?.count == 1 }

        fake.capabilityWriteDelay = .milliseconds(120)
        fake.fail["selectTerminalBackend"] = .Rpc(code: 400, message: "bad terminal")
        let termTask = Task { await model.selectTerminalBackend("docker") }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await termTask.value
        XCTAssertNil(model.capabilities.error)
        XCTAssertEqual(fake.calls("terminalBackends default").count, 0)

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await eventually("default mcp") { model.capabilities.mcp?.value?.count == 1 }
        model.beginMcpForm()
        model.capabilities.mcpForm?.name = "extra"
        model.capabilities.mcpForm?.transport = .stdio
        model.capabilities.mcpForm?.command = "uvx"
        let saveTask = Task { await model.saveMcpForm() }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await saveTask.value
        XCTAssertNil(model.capabilities.notice)
        XCTAssertNil(model.capabilities.mcpFormError)
        XCTAssertEqual(fake.calls("mcpServers g1 default").count, 2)

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await eventually("default mcp failure") { model.capabilities.mcp?.value?.contains { $0.name == "docs" } == true }
        model.beginMcpForm()
        model.capabilities.mcpForm?.name = "broken"
        model.capabilities.mcpForm?.transport = .stdio
        model.capabilities.mcpForm?.command = "uvx"
        fake.fail["mcpAddServer"] = .Rpc(code: 400, message: "bad mcp")
        let saveFailTask = Task { await model.saveMcpForm() }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await saveFailTask.value
        XCTAssertNil(model.capabilities.mcpFormError)

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await eventually("default mcp 2") { model.capabilities.mcp?.value?.first?.name == "docs" }
        fake.fail["mcpSetEnabled"] = .Rpc(code: 500, message: "failed toggle")
        let enableTask = Task { await model.setMcpEnabled(doc, false) }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await enableTask.value
        XCTAssertNil(model.capabilities.error)

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "default"))
        let keyTask = Task { await model.setMcpApiKey(doc, envVar: nil, value: "s3cret") }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        let saved = await keyTask.value
        XCTAssertFalse(saved)
        XCTAssertNil(model.capabilities.notice)

        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.fail["mcpSetApiKey"] = .Rpc(code: 500, message: "key save failed")
        let keyFailTask = Task { await model.setMcpApiKey(doc, envVar: nil, value: "s3cret") }
        try? await Task.sleep(for: .milliseconds(20))
        model.setCapabilityScope(ProfileScope(gatewayId: "g1", profile: "work"))
        let savedOnFail = await keyFailTask.value
        XCTAssertFalse(savedOnFail)
        XCTAssertNil(model.capabilities.error)
    }
}
