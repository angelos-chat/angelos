import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// §3o.B: a bot's chat, and any chat, opens at once from the copy on the device, under "Loading new
/// messages…", and Send waits until the live history replaced it; a failed read keeps the copy,
/// with the failure and Retry; with no copy, the skeleton.
@MainActor
final class OpenFromDeviceCopyTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-open-copy-tests-\(UUID().uuidString)"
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

    /// What an earlier visit left on the device.
    private func saveCopy(_ ref: SessionRef, profile: String, text: String) {
        let row = TranscriptMessage(role: "user", text: text, reasoning: nil, toolName: nil, toolCallId: nil,
                                    toolArgs: nil, timestamp: nil, rowId: 7, displayKind: nil)
        model.localCache.saveSession(FakeGatewayClient.snapshot(ref.sessionId, profile: profile, messages: [row]), for: ref)
    }

    private func userTexts(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in
            if case .message(let m) = entry, m.role == .user { m.text } else { nil }
        } ?? []
    }

    private func view(_ tabId: HermesAppModel.ChatTab.ID) -> ChatHistoryView? {
        model.tab(tabId).map { model.historyView(for: $0) }
    }

    // MARK: - The rule

    func testTheRuleIsTheSameOnEveryApp() async {
        XCTAssertEqual(ChatHistoryView.of(hasRows: false, loading: true, error: nil), .skeleton)
        XCTAssertEqual(ChatHistoryView.of(hasRows: true, loading: true, error: nil), .loadingNew)
        XCTAssertEqual(ChatHistoryView.of(hasRows: true, loading: true, error: "old"), .loadingNew, "a new read hides the old failure")
        XCTAssertEqual(ChatHistoryView.of(hasRows: true, loading: false, error: "boom"), .loadNewFailed("boom"))
        XCTAssertEqual(ChatHistoryView.of(hasRows: false, loading: false, error: "boom"), .failed("boom"))
        XCTAssertEqual(ChatHistoryView.of(hasRows: true, loading: false, error: nil), .live)
        XCTAssertEqual(ChatHistoryView.of(hasRows: false, loading: false, error: nil), .live)
        XCTAssertTrue(ChatHistoryView.live.sendReady)
        for blocked: ChatHistoryView in [.skeleton, .loadingNew, .loadNewFailed("x"), .failed("x")] {
            XCTAssertFalse(blocked.sendReady, "\(blocked)")
        }
        XCTAssertEqual(ChatHistoryView.loadingNewText, "Loading new messages… You can send once they’re in.")
        XCTAssertEqual(ChatHistoryView.loadNewFailedText, "Couldn’t load new messages.")
    }

    // MARK: - A bot

    func testAKnownBotChatOpensFromTheDeviceCopyBeforeTheGatewayAnswers() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        saveCopy(ref, profile: "scout", text: "Saved hello")
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let read = FakeGatewayClient.ReadGate()
        fake.resumeSessionGate = { @Sendable in await read.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertEqual(tab.ref, ref, "the bot's chat is on screen before the gateway answers")
        XCTAssertEqual(userTexts(ref), ["Saved hello"])
        XCTAssertEqual(view(tab.id), .loadingNew)
        XCTAssertFalse(model.historyReady(for: tab), "Send waits for the live history")
        XCTAssertTrue(fake.calls("resumeSession").isEmpty, "nothing is read before the gateway names the chat")

        // The gateway names the same chat: it is read under the same indicator.
        answer.open()
        await eventually("the live read") { !fake.calls("resumeSession").isEmpty }
        XCTAssertEqual(view(tab.id), .loadingNew)
        XCTAssertFalse(model.historyReady(for: tab))
        XCTAssertEqual(userTexts(ref), ["Saved hello"])

        read.open()
        await opening.value
        await eventually("the live history") { view(tab.id) == .live }
        XCTAssertTrue(model.historyReady(for: tab))
        XCTAssertEqual(userTexts(ref), ["hello"])
        XCTAssertEqual(model.selectedTabId, tab.id)
        XCTAssertEqual(fake.calls("resumeSession"), ["resumeSession g1 chat-1"])
        XCTAssertTrue(model.bots.confirming.isEmpty)
    }

    func testAKnownBotChatWithNoCopyShowsTheSkeleton() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertEqual(tab.ref, ref)
        XCTAssertEqual(view(tab.id), .skeleton)
        XCTAssertTrue(ChatScrollState.needsSkeleton(
            hasSessionId: true, historyLoaded: model.sessions[ref]?.historyLoaded == true,
            hasEntries: false, loadFailed: false, offlineUnloaded: false
        ))
        answer.open()
        await opening.value
        await eventually("the live history") { view(tab.id) == .live }
        XCTAssertEqual(userTexts(ref), ["hello"])
    }

    func testAFailedBotOpenKeepsTheCopyWithTheFailureAndRetryLoadsIt() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        saveCopy(ref, profile: "scout", text: "Saved hello")
        fake.fail["openBotChat"] = .Unavailable(message: "registry down")
        await model.openBotChat(try scout())
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertEqual(tab.ref, ref)
        XCTAssertEqual(userTexts(ref), ["Saved hello"], "the copy stays on screen")
        guard case .loadNewFailed(let message) = view(tab.id) else {
            return XCTFail("\(String(describing: view(tab.id)))")
        }
        XCTAssertTrue(message.contains("registry down"), message)
        XCTAssertFalse(model.historyReady(for: tab))
        XCTAssertFalse(model.lastError?.contains("Could not open") == true, "said in the chat, not in an alert")

        fake.fail["openBotChat"] = nil
        await model.retryHistory(ref)
        XCTAssertEqual(fake.calls("openBotChat").count, 2, "Retry opens the bot again")
        await eventually("the live history") { view(tab.id) == .live }
        XCTAssertEqual(userTexts(ref), ["hello"])
        XCTAssertEqual(model.selectedTabId, tab.id)
    }

    func testACopyOfAnOlderChatGivesItsTabToTheChatTheGatewayNames() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-old"))
        fake.botChats["g1/scout"] = "chat-new"
        let old = SessionRef(gatewayId: "g1", sessionId: "chat-old")
        saveCopy(old, profile: "scout", text: "Saved hello")
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let tabId = try XCTUnwrap(model.selectedTabId)
        XCTAssertEqual(userTexts(old), ["Saved hello"])
        answer.open()
        await opening.value
        await eventually("the tab follows") { model.tab(tabId)?.sessionId == "chat-new" }
        XCTAssertEqual(model.selectedTabId, tabId, "the tab on screen follows, in place")
        XCTAssertNil(model.sessions[old])
        await eventually("the new chat read") { fake.calls("resumeSession") == ["resumeSession g1 chat-new"] }
        await eventually("the live history") { view(tabId) == .live }
    }

    /// Round 2: a bot with no known chat is on screen at once too, as its placeholder under the
    /// skeleton, which never sends; the chat the gateway names takes its tab, with what was typed,
    /// and no placeholder is left. The intro rules are unchanged.
    func testABotWithNoKnownChatShowsItsPlaceholderThenTheChatTheGatewayNamesAndItsIntro() async throws {
        try await connect("g1", roster: scoutRoster(canonical: nil))
        model.newSession(gatewayId: "g1")
        let before = model.selectedTabId
        fake.botChatUntitled = true
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertNotEqual(tab.id, before, "the bot's chat is on screen before the gateway answers")
        XCTAssertTrue(tab.isBotPlaceholder)
        XCTAssertEqual(tab.profile, "scout")
        XCTAssertEqual(view(tab.id), .skeleton)
        XCTAssertFalse(model.historyReady(for: tab), "the placeholder never sends")
        model.setDraft("Hi there", for: tab.id)
        let sent = await model.submit("Hi there", in: tab.id)
        XCTAssertFalse(sent)
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty)

        answer.open()
        await opening.value
        XCTAssertEqual(model.selectedTabId, tab.id, "the chat the gateway names takes the placeholder's tab")
        XCTAssertEqual(model.tab(tab.id)?.sessionId, "botchat-scout")
        XCTAssertFalse(model.tabs.contains { $0.isBotPlaceholder }, "no placeholder is left")
        XCTAssertEqual(model.tabs.filter { $0.sessionId == "botchat-scout" }.count, 1)
        XCTAssertEqual(model.draft(for: tab.id), "Hi there", "what was typed stays")
        XCTAssertEqual(view(tab.id), .live)
        XCTAssertTrue(model.bots.confirming.isEmpty)
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-scout Hey, tell me about yourself!"])
    }

    func testAFailedOpenOfABotWithNoKnownChatStaysWithTheFailureAndRetryOpensIt() async throws {
        try await connect("g1", roster: scoutRoster(canonical: nil))
        fake.fail["openBotChat"] = .Unavailable(message: "registry down")
        await model.openBotChat(try scout())
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertTrue(tab.isBotPlaceholder, "the bot's chat stays on screen")
        guard case .failed(let message) = view(tab.id) else {
            return XCTFail("\(String(describing: view(tab.id)))")
        }
        XCTAssertTrue(message.contains("registry down"), message)
        XCTAssertFalse(model.historyReady(for: tab))
        XCTAssertFalse(model.lastError?.contains("Could not open") == true, "said in the chat, not in an alert")

        fake.fail["openBotChat"] = nil
        await model.retryHistory(try XCTUnwrap(tab.ref))
        XCTAssertEqual(fake.calls("openBotChat").count, 2, "Retry opens the bot again")
        XCTAssertEqual(model.selectedTabId, tab.id)
        XCTAssertEqual(model.tab(tab.id)?.sessionId, "botchat-scout")
        XCTAssertFalse(model.tabs.contains { $0.isBotPlaceholder })
        XCTAssertEqual(view(tab.id), .live)
    }

    /// A placeholder closed before the answer (another bot tapped, the chat left) leaves no
    /// placeholder behind, and the answer does not take the screen: the chat opens behind it, as
    /// an open with no tab on screen always did (the intro still needs it).
    func testAPlaceholderClosedBeforeTheAnswerLeavesNothingBehind() async throws {
        try await connect("g1", roster: scoutRoster(canonical: nil))
        model.newSession(gatewayId: "g1")
        let before = try XCTUnwrap(model.selectedTabId)
        model.setDraft("keep me", for: before)
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let placeholder = try XCTUnwrap(model.selectedTab)
        XCTAssertTrue(placeholder.isBotPlaceholder)
        model.closeTab(placeholder.id)
        XCTAssertEqual(model.selectedTabId, before)
        answer.open()
        await opening.value
        XCTAssertNil(model.tab(placeholder.id))
        XCTAssertFalse(model.tabs.contains { $0.isBotPlaceholder })
        XCTAssertEqual(model.selectedTabId, before, "the answer does not pull the user back")
        XCTAssertEqual(model.tabs.filter { $0.sessionId == "botchat-scout" }.count, 1)
        XCTAssertTrue(model.bots.confirming.isEmpty)
        XCTAssertTrue(model.bots.openFailed.isEmpty)
    }

    /// The bot's chat already open in another tab is switched to at once, under the indicator
    /// until the gateway confirms it.
    func testABotChatAlreadyOpenInAnotherTabIsShownAtOnceUnderTheIndicator() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "scout", title: "Bot Chat")
        let open = try XCTUnwrap(model.selectedTabId)
        await eventually("its history") { view(open) == .live }
        model.newSession(gatewayId: "g1")
        XCTAssertNotEqual(model.selectedTabId, open)
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        XCTAssertEqual(model.selectedTabId, open, "switched to at once")
        XCTAssertEqual(view(open), .loadingNew)
        XCTAssertFalse(model.historyReady(for: try XCTUnwrap(model.tab(open))))
        XCTAssertEqual(userTexts(ref), ["hello"])
        answer.open()
        await opening.value
        await eventually("the live history") { view(open) == .live }
        XCTAssertEqual(model.selectedTabId, open)
        XCTAssertEqual(model.tabs.filter { $0.ref == ref }.count, 1)
    }

    func testAnUnreachableBotShowsItsChatWithTheFailureAndRetryOpensIt() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        saveCopy(ref, profile: "scout", text: "Saved hello")
        var unreachable = try scout()
        unreachable.reachable = false
        await model.openBotChat(unreachable)
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertEqual(tab.ref, ref, "its chat is on screen all the same")
        XCTAssertEqual(userTexts(ref), ["Saved hello"])
        guard case .loadNewFailed(let message) = view(tab.id) else {
            return XCTFail("\(String(describing: view(tab.id)))")
        }
        XCTAssertTrue(message.contains("couldn’t reach"), message)
        XCTAssertFalse(model.historyReady(for: tab))
        XCTAssertNil(model.lastError, "said in the chat, not in an alert")
        XCTAssertTrue(fake.calls("openBotChat").isEmpty)

        // Retry opens the bot as the roster has it now.
        await model.retryHistory(ref)
        XCTAssertEqual(fake.calls("openBotChat").count, 1)
        await eventually("the live history") { view(tab.id) == .live }
        XCTAssertEqual(userTexts(ref), ["hello"])
        XCTAssertEqual(model.selectedTabId, tab.id)
    }

    func testAnUnreachableBotWithNoKnownChatShowsTheFailureOverItsPlaceholder() async throws {
        try await connect("g1", roster: scoutRoster(canonical: nil))
        var unreachable = try scout()
        unreachable.reachable = false
        await model.openBotChat(unreachable)
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertTrue(tab.isBotPlaceholder)
        guard case .failed(let message) = view(tab.id) else {
            return XCTFail("\(String(describing: view(tab.id)))")
        }
        XCTAssertTrue(message.contains("couldn’t reach"), message)
        XCTAssertNil(model.lastError)

        await model.retryHistory(try XCTUnwrap(tab.ref))
        XCTAssertEqual(model.tab(tab.id)?.sessionId, "botchat-scout", "Retry opens it in the same tab")
        XCTAssertFalse(model.tabs.contains { $0.isBotPlaceholder })
        XCTAssertEqual(view(tab.id), .live)
    }

    /// The profile guard: a chat held here under another profile is not shown as the bot's. The
    /// placeholder is on screen at once, and then says why, with Retry; the held chat is untouched.
    func testABotChatHeldUnderAnotherProfileIsNotShownAsTheBotsAndTheChatSaysWhy() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        model.openSession(gatewayId: "g1", sessionId: "chat-1", profile: "default", title: "Mine")
        let held = try XCTUnwrap(model.selectedTabId)
        await eventually("its history") { view(held) == .live }
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let bot = try scout()
        let opening = Task { await model.openBotChat(bot) }
        await eventually("the open asked") { !fake.calls("openBotChat").isEmpty }
        let tab = try XCTUnwrap(model.selectedTab)
        XCTAssertTrue(tab.isBotPlaceholder, "the held chat is not shown as the bot's")
        XCTAssertEqual(view(tab.id), .skeleton)
        answer.open()
        await opening.value
        XCTAssertEqual(model.selectedTabId, tab.id)
        guard case .failed(let message) = view(tab.id) else {
            return XCTFail("\(String(describing: view(tab.id)))")
        }
        XCTAssertTrue(message.contains("already open under a different profile"), message)
        XCTAssertEqual(model.tab(held)?.ref, ref)
        XCTAssertEqual(model.tab(held)?.profile, "default")
        XCTAssertEqual(model.sessions[ref]?.profile, "default")
        XCTAssertEqual(model.tabs.filter { $0.ref == ref }.count, 1)
    }

    /// Round 1 left two tabs on one chat when the copy was an older chat and the chat the gateway
    /// names was open in another tab: that tab shows it, and the copy's tab goes.
    func testACopyOfAnOlderChatGivesWayToTheTabAlreadyShowingTheChatTheGatewayNames() async throws {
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
        XCTAssertEqual(userTexts(old), ["Saved hello"])
        answer.open()
        await opening.value
        XCTAssertNil(model.tab(copy.id), "the copy's tab goes")
        XCTAssertEqual(model.tabs.filter { $0.ref == new }.count, 1, "one tab follows the chat")
        XCTAssertEqual(model.selectedTabId, other)
        XCTAssertEqual(model.chatToShow, other, "the phone shows that tab")
        XCTAssertNil(model.sessions[old])
        await eventually("the live history") { view(other) == .live }
    }

    /// The phone pushes the tab at once; the open goes on under it.
    func testOnThePhoneAKnownBotsTabIsGivenBeforeTheGatewayAnswers() async throws {
        try await connect("g1", roster: scoutRoster(canonical: "chat-1"))
        fake.botChats["g1/scout"] = "chat-1"
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        saveCopy(ref, profile: "scout", text: "Saved hello")
        let answer = FakeGatewayClient.ReadGate()
        fake.openBotChatGate = { @Sendable in await answer.wait() }
        let opened = await model.openBotChatTab(try scout())
        let tabId = try XCTUnwrap(opened)
        XCTAssertEqual(model.tab(tabId)?.ref, ref)
        XCTAssertEqual(userTexts(ref), ["Saved hello"])
        XCTAssertEqual(view(tabId), .loadingNew)
        answer.open()
        await eventually("the live history") { view(tabId) == .live }
        await eventually("the open is done") { model.botTasks.chatOpens.isEmpty }
        XCTAssertEqual(userTexts(ref), ["hello"])
    }

    // MARK: - A regular chat

    func testARegularChatOpensFromTheCopyUnderTheIndicatorAndSendWaits() async throws {
        try await connect("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        saveCopy(ref, profile: "default", text: "Saved hello")
        let read = FakeGatewayClient.ReadGate()
        fake.resumeSessionGate = { @Sendable in await read.wait() }
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Plan")
        let tabId = try XCTUnwrap(model.selectedTabId)
        XCTAssertEqual(userTexts(ref), ["Saved hello"], "the copy is on screen at once")
        await eventually("the live read") { !fake.calls("resumeSession").isEmpty }
        XCTAssertEqual(view(tabId), .loadingNew)
        XCTAssertFalse(model.historyReady(for: try XCTUnwrap(model.tab(tabId))))
        read.open()
        await eventually("the live history") { view(tabId) == .live }
        XCTAssertEqual(userTexts(ref), ["hello"])
        XCTAssertTrue(model.historyReady(for: try XCTUnwrap(model.tab(tabId))))
    }

    func testARegularChatWithNoCopyShowsTheSkeleton() async throws {
        try await connect("g1")
        let read = FakeGatewayClient.ReadGate()
        fake.resumeSessionGate = { @Sendable in await read.wait() }
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Plan")
        let tabId = try XCTUnwrap(model.selectedTabId)
        await eventually("the live read") { !fake.calls("resumeSession").isEmpty }
        XCTAssertEqual(view(tabId), .skeleton)
        read.open()
        await eventually("the live history") { view(tabId) == .live }
    }

    func testARegularChatsFailedReadKeepsTheCopyWithTheFailureAndRetryLoadsIt() async throws {
        try await connect("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        saveCopy(ref, profile: "default", text: "Saved hello")
        fake.fail["resumeSession"] = .Unavailable(message: "boom")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Plan")
        let tabId = try XCTUnwrap(model.selectedTabId)
        await eventually("the failure") { view(tabId)?.failure != nil }
        XCTAssertEqual(view(tabId), .loadNewFailed("boom"))
        XCTAssertEqual(userTexts(ref), ["Saved hello"], "the copy stays, with no notice row added")
        XCTAssertFalse(model.historyReady(for: try XCTUnwrap(model.tab(tabId))))

        fake.fail["resumeSession"] = nil
        await model.retryHistory(ref)
        XCTAssertEqual(view(tabId), .live)
        XCTAssertEqual(userTexts(ref), ["hello"])
    }
}
