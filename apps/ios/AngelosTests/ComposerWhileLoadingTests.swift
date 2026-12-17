import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// §3o.C: while a chat loads its new messages the composer stays usable. Typing works, Send's place
/// shows the loading mark and nothing is sent, and the model, effort, fast mode and approval mode
/// can be picked: a pick shows at once, is held on the device, and goes once the history is in,
/// once each and in the core's order, before Send comes back (Android `ComposerWhileLoadingTest`).
@MainActor
final class ComposerWhileLoadingTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-composer-loading-tests-\(UUID().uuidString)"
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

    private func connect(_ id: String, roster: [ProfileSummary]? = nil) async throws {
        if let roster { fake.botRosters[id] = BotRoster(profiles: roster, botModeProtocol: true) }
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) roster") { model.bots.rosters[id]?.value != nil }
    }

    private func scoutRoster(canonical: String?) -> [ProfileSummary] {
        [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: canonical)]
    }

    private func scout() throws -> RosterBot {
        try XCTUnwrap(model.bot("g1::scout"))
    }

    private func saveCopy(_ ref: SessionRef, profile: String, text: String) {
        let row = TranscriptMessage(role: "user", text: text, reasoning: nil, toolName: nil, toolCallId: nil,
                                    toolArgs: nil, timestamp: nil, rowId: 7, displayKind: nil)
        model.localCache.saveSession(FakeGatewayClient.snapshot(ref.sessionId, profile: profile, messages: [row]), for: ref)
    }

    private func view(_ tabId: HermesAppModel.ChatTab.ID) -> ChatHistoryView? {
        model.tab(tabId).map { model.historyView(for: $0) }
    }

    private func tab(_ tabId: HermesAppModel.ChatTab.ID) throws -> HermesAppModel.ChatTab {
        try XCTUnwrap(model.tab(tabId))
    }

    /// Every `config.set` the gateway was sent, in order.
    private func settings() -> [String] {
        fake.calls.filter { call in
            ["setModel", "setReasoning", "setFast", "setApprovalMode"].contains(String(call.prefix { $0 != " " }))
        }
    }

    private func info(model name: String?, effort: String? = nil) -> SessionInfoUpdate {
        var info = SessionInfoUpdate.empty
        info.model = name
        info.reasoningEffort = effort
        return info
    }

    /// `chat-1` opened from the device's copy, its live read held until the gate opens.
    private func openWhileLoading(_ read: FakeGatewayClient.ReadGate) async throws -> (SessionRef, HermesAppModel.ChatTab.ID) {
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        saveCopy(ref, profile: "default", text: "Saved hello")
        fake.resumeSessionGate = { @Sendable in await read.wait() }
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "default", title: "Mine")
        let tabId = try XCTUnwrap(model.selectedTabId)
        await eventually("the live read asked") { !fake.calls("resumeSession").isEmpty }
        XCTAssertEqual(view(tabId), .loadingNew)
        return (ref, tabId)
    }

    // MARK: - Typing and Send

    func testTypingWorksAndTheLoadingMarkStandsInSendsPlaceUntilTheHistoryIsIn() async throws {
        try await connect("g1")
        let read = FakeGatewayClient.ReadGate()
        let (_, tabId) = try await openWhileLoading(read)
        model.setDraft("Typed while it loads", for: tabId)
        XCTAssertEqual(model.draft(for: tabId), "Typed while it loads", "typing works")
        XCTAssertTrue(model.sendLoading(for: try tab(tabId)), "the loading mark stands in Send's place")
        XCTAssertFalse(model.sendReady(for: try tab(tabId)), "nothing can be sent or queued")
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty)

        read.open()
        await eventually("the live history") { view(tabId) == .live }
        XCTAssertFalse(model.sendLoading(for: try tab(tabId)))
        XCTAssertTrue(model.sendReady(for: try tab(tabId)), "Send is back once the history is in")
        XCTAssertEqual(model.draft(for: tabId), "Typed while it loads", "what was typed stays")
        let sent = await model.submit("Typed while it loads", in: tabId)
        XCTAssertTrue(sent)
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt chat-1 Typed while it loads"])
    }

    /// A failed read keeps its Retry (Send unavailable, no loading mark), and a new chat its Send.
    func testTheLoadingMarkIsForALoadOnlyNotAFailedReadOrADraft() async throws {
        try await connect("g1")
        fake.fail["resumeSession"] = .Unavailable(message: "read failed")
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "default", title: "Mine")
        let failed = try XCTUnwrap(model.selectedTabId)
        await eventually("the failure") { view(failed)?.failure != nil }
        XCTAssertFalse(model.sendLoading(for: try tab(failed)))
        XCTAssertFalse(model.sendReady(for: try tab(failed)))

        model.newSession(gatewayId: "g1")
        let draft = try XCTUnwrap(model.selectedTabId)
        XCTAssertFalse(model.sendLoading(for: try tab(draft)))
        XCTAssertTrue(model.sendReady(for: try tab(draft)))
        XCTAssertFalse(model.holdsPicks(for: try tab(draft)), "a draft keeps its own choices")
    }

    // MARK: - Picks

    func testPicksMadeDuringTheLoadShowAtOnceAndGoOnceTheHistoryIsInWithoutBeingOverwritten() async throws {
        try await connect("g1")
        fake.resumeInfo = info(model: "history-model", effort: "low")
        let read = FakeGatewayClient.ReadGate()
        let (ref, tabId) = try await openWhileLoading(read)
        // Picked in another order than the core's.
        await model.pickApprovalMode("smart", in: tabId)
        await model.pickFast(true, in: tabId)
        await model.pickReasoning("high", in: tabId)
        await model.pickModel("picked-model", provider: "acme", in: tabId)
        let shown = model.shownInfo(ref, in: tabId)
        XCTAssertEqual(shown.model, "picked-model", "the pick shows at once")
        XCTAssertEqual(shown.provider, "acme")
        XCTAssertEqual(shown.reasoningEffort, "high")
        XCTAssertEqual(shown.fast, true)
        XCTAssertEqual(shown.approvalMode, "smart")
        XCTAssertTrue(settings().isEmpty, "not a single config.set before the history is in")

        let applying = FakeGatewayClient.ReadGate()
        fake.setModelGate = { @Sendable in await applying.wait() }
        read.open()
        await eventually("the model applied") { !fake.calls("setModel").isEmpty }
        XCTAssertEqual(model.sessions[ref]?.info.model, "history-model", "the history is in")
        XCTAssertEqual(model.shownInfo(ref, in: tabId).model, "picked-model", "the history's model never replaces the pick")
        XCTAssertEqual(model.shownInfo(ref, in: tabId).reasoningEffort, "high")
        XCTAssertTrue(model.sendLoading(for: try tab(tabId)), "Send waits for the picks")
        XCTAssertFalse(model.sendReady(for: try tab(tabId)))

        applying.open()
        await eventually("every pick applied") { model.heldPicks[tabId] == nil }
        XCTAssertEqual(settings(), ["setModel picked-model", "setReasoning high", "setFast", "setApprovalMode smart"],
                       "once each, in the core's order")
        XCTAssertEqual(fake.settingSessions, ["chat-1", "chat-1", "chat-1", "chat-1"])
        let after = model.shownInfo(ref, in: tabId)
        XCTAssertEqual(after.model, "picked-model")
        XCTAssertEqual(after.reasoningEffort, "high")
        XCTAssertEqual(after.fast, true)
        XCTAssertEqual(after.approvalMode, "smart")
        XCTAssertTrue(model.sendReady(for: try tab(tabId)))
        XCTAssertFalse(model.sendLoading(for: try tab(tabId)))
    }

    func testAPickUnderABotsPlaceholderGoesToTheChatTheGatewayNames() async throws {
        try await connect("g1", roster: scoutRoster(canonical: nil))
        fake.botChatUntitled = true
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let placeholder = try XCTUnwrap(model.selectedTab)
        XCTAssertTrue(placeholder.isBotPlaceholder)
        XCTAssertTrue(model.sendLoading(for: placeholder))
        model.setDraft("Hi there", for: placeholder.id)
        await model.pickModel("picked-model", provider: nil, in: placeholder.id)
        await model.pickApprovalMode("off", in: placeholder.id)
        XCTAssertEqual(model.shownInfo(try XCTUnwrap(placeholder.ref), in: placeholder.id).model, "picked-model")
        XCTAssertEqual(model.shownInfo(try XCTUnwrap(placeholder.ref), in: placeholder.id).approvalMode, "off")
        XCTAssertTrue(settings().isEmpty, "a placeholder has no chat to set")

        answer.open()
        await opening.value
        XCTAssertEqual(model.tab(placeholder.id)?.sessionId, "botchat-scout")
        XCTAssertNil(model.heldPicks[placeholder.id])
        XCTAssertEqual(settings(), ["setModel picked-model", "setApprovalMode off"])
        XCTAssertEqual(fake.settingSessions, ["botchat-scout", "botchat-scout"], "to the chat the gateway named")
        XCTAssertEqual(fake.calls.filter { ["setModel", "setApprovalMode", "submitPrompt"].contains(String($0.prefix { $0 != " " })) },
                       ["setModel picked-model", "setApprovalMode off", "submitPrompt botchat-scout Hey, tell me about yourself!"],
                       "the picks go before the intro")
        XCTAssertEqual(model.draft(for: placeholder.id), "Hi there", "what was typed moves with it")
        XCTAssertTrue(model.sendReady(for: try tab(placeholder.id)))
    }

    func testACopyOfAnOlderChatHandsItsPicksToTheBotsNewerChat() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-old"))
        fake.botChats["g1/scout"] = "chat-new"
        let old = SessionRef(gatewayId: "g1", sessionId: "chat-old")
        let new = SessionRef(gatewayId: "g1", sessionId: "chat-new")
        saveCopy(old, profile: "scout", text: "Saved hello")
        model.openSession(gatewayId: "g1", sessionId: "chat-new", profile: "scout", title: "Bot Chat")
        let other = try XCTUnwrap(model.selectedTabId)
        await eventually("its history") { view(other) == .live }
        model.newSession(gatewayId: "g1")
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let copy = try XCTUnwrap(model.selectedTab)
        XCTAssertEqual(copy.ref, old)
        await model.pickReasoning("high", in: copy.id)
        XCTAssertEqual(model.shownInfo(old, in: copy.id).reasoningEffort, "high")
        XCTAssertTrue(settings().isEmpty)

        answer.open()
        await opening.value
        XCTAssertNil(model.tab(copy.id), "the copy's tab goes")
        await eventually("the pick applied") { model.heldPicks[other] == nil && !fake.calls("setReasoning").isEmpty }
        XCTAssertEqual(settings(), ["setReasoning high"])
        XCTAssertEqual(fake.settingSessions, ["chat-new"], "to the bot's newer chat, not the older one")
        XCTAssertEqual(model.sessions[new]?.info.reasoningEffort, "high")
        XCTAssertTrue(model.sendReady(for: try tab(other)))
    }

    func testPicksNeverGoToAChatOfAnotherProfileAndWaitForRetry() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "default", title: "Mine")
        let held = try XCTUnwrap(model.selectedTabId)
        await eventually("its history") { view(held) == .live }
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let placeholder = try XCTUnwrap(model.selectedTab)
        XCTAssertTrue(placeholder.isBotPlaceholder)
        model.setDraft("Hi there", for: placeholder.id)
        await model.pickModel("picked-model", provider: nil, in: placeholder.id)
        answer.open()
        await opening.value
        XCTAssertNotNil(view(placeholder.id)?.failure, "the chat under another profile is not the bot's")
        XCTAssertTrue(settings().isEmpty, "nothing goes to the chat held under another profile")
        XCTAssertEqual(model.shownInfo(try XCTUnwrap(placeholder.ref), in: placeholder.id).model, "picked-model",
                       "the pick waits for Retry")
        XCTAssertFalse(model.sendLoading(for: try tab(placeholder.id)), "a failed open keeps its Retry")

        // The chat under the other profile is closed; Retry opens the bot's chat, with the pick.
        model.closeTab(held)
        await model.retryHistory(try XCTUnwrap(placeholder.ref))
        let chat = try XCTUnwrap(model.tabs.first { $0.sessionId == "chat-1" })
        XCTAssertEqual(chat.profile, "scout")
        await eventually("the pick applied") { model.heldPicks[chat.id] == nil && !fake.calls("setModel").isEmpty }
        XCTAssertEqual(settings(), ["setModel picked-model"])
        XCTAssertEqual(fake.settingSessions, ["chat-1"])
        XCTAssertEqual(model.draft(for: chat.id), "Hi there", "what was typed moves with it")
        XCTAssertFalse(model.tabs.contains { $0.isBotPlaceholder })
    }

    func testAFailedReadKeepsThePicksAndRetryAppliesThem() async throws {
        try await connect("g1")
        let read = FakeGatewayClient.ReadGate()
        let (ref, tabId) = try await openWhileLoading(read)
        await model.pickModel("picked-model", provider: nil, in: tabId)
        fake.resumeFailure = .Unavailable(message: "read failed")
        read.open()
        await eventually("the failure") { view(tabId)?.failure != nil }
        XCTAssertTrue(settings().isEmpty)
        XCTAssertEqual(model.shownInfo(ref, in: tabId).model, "picked-model", "the pick stays for Retry")
        XCTAssertFalse(model.sendLoading(for: try tab(tabId)), "a failed read keeps its Retry, not the loading mark")
        XCTAssertFalse(model.sendReady(for: try tab(tabId)))

        fake.resumeFailure = nil
        await model.retryHistory(ref)
        await eventually("the pick applied") { model.heldPicks[tabId] == nil && view(tabId) == .live }
        XCTAssertEqual(settings(), ["setModel picked-model"])
        XCTAssertEqual(model.shownInfo(ref, in: tabId).model, "picked-model")
        XCTAssertTrue(model.sendReady(for: try tab(tabId)))
    }

    func testAPickTheGatewayRefusesSaysSoAndThePillShowsTheGatewaysValueAgain() async throws {
        try await connect("g1")
        fake.resumeInfo = info(model: "history-model")
        let read = FakeGatewayClient.ReadGate()
        let (ref, tabId) = try await openWhileLoading(read)
        await model.pickModel("picked-model", provider: nil, in: tabId)
        await model.pickReasoning("high", in: tabId)
        fake.fail["setModel"] = .Rpc(code: 400, message: "unknown model")
        read.open()
        await eventually("the picks settled") { model.heldPicks[tabId] == nil && view(tabId) == .live }
        XCTAssertEqual(settings(), ["setModel picked-model", "setReasoning high"], "the rest still goes")
        XCTAssertEqual(model.lastError, HermesError.Rpc(code: 400, message: "unknown model").message, "said as the picker says it")
        XCTAssertEqual(model.shownInfo(ref, in: tabId).model, "history-model", "the gateway's value again")
        XCTAssertEqual(model.shownInfo(ref, in: tabId).reasoningEffort, "high")
        XCTAssertTrue(model.sendReady(for: try tab(tabId)))
    }

    func testAGuardedModelPickedDuringTheLoadAsksAsThePickerDoes() async throws {
        try await connect("g1")
        fake.guardedModels = ["big-model"]
        let read = FakeGatewayClient.ReadGate()
        let (ref, tabId) = try await openWhileLoading(read)
        await model.pickModel("big-model", provider: "acme", in: tabId)
        read.open()
        await eventually("the pick settled") { model.heldPicks[tabId] == nil && view(tabId) == .live }
        let ask = try XCTUnwrap(model.modelConfirmation, "asks as the picker does")
        XCTAssertEqual(ask.ref, ref)
        XCTAssertEqual(ask.model, "big-model")
        XCTAssertNil(model.shownInfo(ref, in: tabId).model, "until the yes, the gateway's value")
        XCTAssertTrue(model.sendReady(for: try tab(tabId)))

        await model.confirmModelSwitch()
        XCTAssertEqual(settings(), ["setModel big-model", "setModel big-model"])
        XCTAssertEqual(model.shownInfo(ref, in: tabId).model, "big-model")
    }

    func testClosingTheChatDropsItsPicks() async throws {
        try await connect("g1")
        let read = FakeGatewayClient.ReadGate()
        let (ref, tabId) = try await openWhileLoading(read)
        await model.pickModel("picked-model", provider: nil, in: tabId)
        model.closeTab(tabId)
        XCTAssertNil(model.heldPicks[tabId])
        read.open()
        await eventually("the detach") { !fake.calls("closeSession").isEmpty }
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "default", title: "Mine")
        let again = try XCTUnwrap(model.selectedTabId)
        await eventually("its history") { view(again) == .live }
        XCTAssertTrue(settings().isEmpty, "a closed chat's picks are gone")
        XCTAssertNil(model.shownInfo(ref, in: again).model)
    }

    func testALiveChatStillSendsItsPicksAtOnce() async throws {
        try await connect("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "default", title: "Mine")
        let tabId = try XCTUnwrap(model.selectedTabId)
        // The read has been asked and has landed; before it is asked the tab is not loading yet.
        await eventually("its history") { !fake.calls("resumeSession").isEmpty && view(tabId) == .live }
        await model.pickModel("picked-model", provider: nil, in: tabId)
        await model.pickApprovalMode("smart", in: tabId)
        XCTAssertEqual(settings(), ["setModel picked-model", "setApprovalMode smart"])
        XCTAssertNil(model.heldPicks[tabId])
        XCTAssertEqual(model.shownInfo(ref, in: tabId).model, "picked-model")
        XCTAssertFalse(model.sendLoading(for: try tab(tabId)))
    }
}
