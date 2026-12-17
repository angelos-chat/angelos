import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The phone's chats (`HermesAppModel+Phone.swift`): what the Chats list shows, and which chats
/// stay attached once the owner goes back to the list.
@MainActor
final class PhoneChatTests: XCTestCase {
    private var configDir: URL!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-phone-tests-\(UUID().uuidString)"
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake,
                               defaults: UserDefaults(suiteName: suite)!)
    }

    override func tearDown() async throws {
        model.shutdown()
        UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    func testTheListShowsTheSelectedProfilesChatsNewestFirstWithoutArchivedOnes() async throws {
        var archived = FakeGatewayClient.summary("old")
        archived.archived = true
        let sessions = [
            session("undated", updatedAt: nil),
            session("older", updatedAt: 10),
            archived,
            session("recent", updatedAt: 20),
            session("same-time", updatedAt: 20),
            session("epoch", updatedAt: 0),
        ]
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: sessions, error: nil),
            ProfileSessions(profile: FakeGatewayClient.profile("work"), sessions: [FakeGatewayClient.summary("w")], error: nil),
        ]
        try await connect()
        XCTAssertEqual(model.chatListSessions(gatewayId: "g1").map(\.sessionId),
                       ["recent", "same-time", "older", "epoch", "undated"])
        model.selectProfile("work", gatewayId: "g1")
        XCTAssertEqual(model.chatListSessions(gatewayId: "g1").map(\.sessionId), ["w"])
        XCTAssertEqual(model.chatListSessions(gatewayId: "nowhere"), [])
    }

    func testLeavingAChatClosesItUnlessSomethingWaitsOnIt() async throws {
        try await connect()
        let quiet = try await open("quiet")
        let running = try await open("running")
        let asking = try await open("asking")
        let typed = try await open("typed")
        let draft = try XCTUnwrap(model.startChat(gatewayId: "g1"))
        let shown = try await open("shown")

        model.apply(.session(ref("running"), .messageStart(turnId: "t1")))
        model.apply(.session(ref("asking"), .approvalRequested(prompt: ApprovalPrompt(
            promptId: "p1", executionGeneration: 1, command: "ls", description: "List", choices: ["once", "deny"], replayed: false))))
        model.setDraft("half a thought", for: typed)

        model.closeIdleTabs(keeping: [shown])
        XCTAssertEqual(Set(model.tabs.map(\.id)), [running, asking, typed, shown])
        XCTAssertFalse(model.tabs.contains { $0.id == quiet || $0.id == draft })
        await eventually("quiet detached") { self.fake.calls.contains("closeSession g1 quiet") }

        // Once the turn ends and the approval is answered, the next sweep closes them too.
        model.apply(.session(ref("running"), .messageComplete(text: "done", status: nil, reasoning: nil, error: nil)))
        model.respondApproval(try XCTUnwrap(approval("asking")), choice: "once")
        await eventually("approval settled") { self.model.sessionMarks[self.ref("asking")]?.pendingRequests == 0 }
        model.closeIdleTabs(keeping: [])
        XCTAssertEqual(model.tabs.map(\.id), [typed])
    }

    func testTheListLeavesPinnedChatsAndCronRunsToTheirOwnRows() async throws {
        var olderPin = session("older-pin", updatedAt: 10)
        olderPin.pinned = true
        var newerPin = session("newer-pin", updatedAt: 20)
        newerPin.pinned = true
        var run = FakeGatewayClient.summary("run", title: "Price watch · Nov 11 20:05")
        run.source = "cron"
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"),
                            sessions: [olderPin, FakeGatewayClient.summary("a"), newerPin, run], error: nil),
        ]
        try await connect()
        XCTAssertEqual(model.chatListSessions(gatewayId: "g1").map(\.sessionId), ["a"])
        XCTAssertEqual(model.pinnedRows(gatewayId: "g1").map(\.session.sessionId), ["newer-pin", "older-pin"])
        XCTAssertEqual(CronSessionRow.rows(model.sidebar["g1"] ?? []).map(\.session.sessionId), ["run"])
        // A project keeps its pinned chats; cron runs stay out.
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        XCTAssertEqual(Set(model.projectSessions(scope).map(\.sessionId)), ["older-pin", "newer-pin", "a"])
    }

    func testArchivedListUsesMostRecentActivityAndPutsMissingDatesLast() async throws {
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        fake.archivedRows[scope] = [
            session("undated", updatedAt: nil),
            session("older", updatedAt: 10),
            session("recent", updatedAt: 20),
        ]
        try await connect()
        await model.loadArchivedChats(scope)

        XCTAssertEqual(model.archivedChats[scope]?.value?.map(\.sessionId), ["recent", "older", "undated"])
    }

    func testMessagingListsOrderPlatformsConversationsAndTopicsByUpdatedAt() async throws {
        func messaging(_ id: String, updatedAt: UInt64?, chatId: String, threadId: String? = nil,
                       source: String = "telegram") -> SessionSummary {
            var row = session(id, updatedAt: updatedAt)
            row.source = source
            row.chatId = chatId
            row.threadId = threadId
            return row
        }

        let rows = [
            messaging("undated-session", updatedAt: nil, chatId: "-100", threadId: "42"),
            messaging("undated-topic", updatedAt: nil, chatId: "-100", threadId: "9"),
            messaging("undated-dm", updatedAt: nil, chatId: "456"),
            messaging("undated-discord", updatedAt: nil, chatId: "123", source: "discord"),
            messaging("older", updatedAt: 10, chatId: "-100", threadId: "42"),
            messaging("dm", updatedAt: 0, chatId: "123"),
            messaging("recent", updatedAt: 20, chatId: "-100", threadId: "42"),
        ]
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil,
                            messaging: rows, messagingError: nil),
        ]
        try await connect()

        let sections = model.messagingSections(gatewayId: "g1")
        XCTAssertEqual(sections.map(\.source), ["telegram", "discord"])
        let telegram = try XCTUnwrap(sections.first { $0.source == "telegram" })
        XCTAssertEqual(telegram.rows.map(\.id), ["recent", "older", "dm", "undated-session", "undated-topic", "undated-dm"])
        XCTAssertEqual(telegram.conversations.map(\.id), ["-100", "123", "456"])
        let forum = try XCTUnwrap(telegram.conversations.first)
        XCTAssertEqual(forum.rows.map(\.id), ["recent", "older", "undated-session", "undated-topic"])
        XCTAssertEqual(forum.topics.map(\.id), ["42", "9"])
        XCTAssertEqual(forum.topics.first?.rows.map(\.id), ["recent", "older", "undated-session"])
    }

    func testOpeningASearchHitOrARunGivesItsTab() async throws {
        try await connect()
        let id = try XCTUnwrap(model.openChat(ref("hit"), profile: "default", title: "Found"))
        XCTAssertEqual(model.tab(id)?.ref, ref("hit"))
        XCTAssertEqual(model.openChat(ref("hit"), profile: "default", title: "Found"), id, "an open chat is not opened twice")
    }

    func testBackOnTheListNoChatIsSelectedSoItsSudoPromptHoldsNothingBack() async throws {
        try await connect()
        let asking = try await open("asking")
        model.apply(.session(ref("asking"), .sudoRequested(prompt: SudoPrompt(requestId: "s1", command: "sudo ls", replayed: false))))
        XCTAssertNotNil(model.presentedSecureInput)
        XCTAssertFalse(model.opensSheetsNow, "in the chat, the prompt's sheet comes first")

        model.showingChats([])
        XCTAssertNil(model.selectedTabId)
        XCTAssertNotNil(model.tab(asking), "the chat waits on its prompt, so it stays open")
        XCTAssertNil(model.presentedSecureInput)
        XCTAssertTrue(model.opensSheetsNow)
        let target = model.target(ref("asking"), profile: "default", title: "Asking")
        model.requestRename(target)
        XCTAssertEqual(model.renameRequest, .session(target))
    }

    func testResumeFailureSetsHistoryLoadErrorAndRetryClearsIt() async throws {
        try await connect()
        fake.fail["resumeSession"] = .Connection(message: "timed out")
        let tabId = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("broken")))
        XCTAssertNotNil(tabId)
        let brokenRef = ref("broken")
        await eventually("historyLoadError surfaced") {
            self.model.sessionBox(for: brokenRef)?.historyLoadError != nil
        }
        XCTAssertFalse(model.sessionBox(for: brokenRef)?.historyLoaded ?? true)
        XCTAssertTrue(model.sessionBox(for: brokenRef)?.historyLoadError?.contains("timed out") == true)

        fake.fail["resumeSession"] = nil
        await model.resync(brokenRef)
        XCTAssertTrue(model.sessionBox(for: brokenRef)?.historyLoaded == true)
        XCTAssertNil(model.sessionBox(for: brokenRef)?.historyLoadError)
    }

    func testHeaderPlusDoesNotReuseUnloadedOrMissingSession() async throws {
        try await connect()
        // Missing session box: treated as having turns, starts a new chat.
        let missing = HermesAppModel.ChatTab(gatewayId: "g1", profile: "ops", sessionId: "missing-1")
        let fromMissing = model.startChat(gatewayId: "g1", profile: "ops", from: missing)
        XCTAssertNotNil(fromMissing)
        XCTAssertNotEqual(fromMissing, missing.id)

        // Session box present with historyLoaded == false and empty entries: still starts a new chat.
        fake.fail["resumeSession"] = .Connection(message: "timed out")
        var summary = FakeGatewayClient.summary("unloaded-1")
        summary.profile = "ops"
        let tabId = try XCTUnwrap(model.openChat(gatewayId: "g1", session: summary))
        let unloadedRef = ref("unloaded-1")
        await eventually("historyLoadError surfaced") {
            self.model.sessionBox(for: unloadedRef)?.historyLoadError != nil
        }
        let unloadedTab = try XCTUnwrap(model.tabs.first { $0.id == tabId })
        XCTAssertEqual(model.sessionBox(for: unloadedRef)?.historyLoaded, false)
        XCTAssertTrue(model.canStartNewChat(from: unloadedTab), "header + must stay enabled after a history load error")
        let fromUnloaded = model.startChat(gatewayId: "g1", profile: "ops", from: unloadedTab)
        XCTAssertNotNil(fromUnloaded)
        XCTAssertNotEqual(fromUnloaded, unloadedTab.id)

        // While a session has no box or is still loading without an error, header + is disabled.
        XCTAssertFalse(model.canStartNewChat(from: missing))

        // Draft chats replace empty-chat reuse: header + opens a fresh draft even from an empty loaded session.
        fake.fail["resumeSession"] = nil
        fake.resumeEmpty = true
        await model.resync(unloadedRef)
        XCTAssertEqual(model.sessionBox(for: unloadedRef)?.historyLoaded, true)
        XCTAssertTrue(model.canStartNewChat(from: unloadedTab))
        model.composerFocusRequest = nil
        let fromLoadedEmpty = model.startChat(gatewayId: "g1", profile: "ops", from: unloadedTab)
        XCTAssertNotNil(fromLoadedEmpty)
        XCTAssertNotEqual(fromLoadedEmpty, unloadedTab.id)
        XCTAssertEqual(model.composerFocusRequest, fromLoadedEmpty)
    }

    func testShareReusesOpenSessionDespiteDifferentProfileLabel() async throws {
        await model.start()
        try await connect()
        let tab = try await open("s1")
        let store = PendingShareStore(baseDirectory: configDir)
        for destination in [
            PendingShareManifest.Destination.existingChat(gatewayId: "g1", sessionId: "s1", profile: "old", title: "Chat"),
            .botChat(gatewayId: "g1", profile: "old", canonicalSessionId: "s1", label: "Bot")
        ] {
            let manifest = PendingShareManifest(id: "reuse", createdAt: Date().timeIntervalSince1970,
                                                destination: destination, items: [], composerText: "caption")
            let folder = try XCTUnwrap(store.write(manifest: manifest))
            XCTAssertTrue(model.consumePendingShare(id: manifest.id, store: store))
            XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
            XCTAssertEqual(model.chatToShow, tab)
        }
        XCTAssertEqual(model.draft(for: tab), "caption\ncaption")
        XCTAssertEqual(model.bots.chats[ref("s1")], "g1::default")
    }

    func testBotShareResolvesOnceWithoutIntroAndPreservesNavigation() async throws {
        await model.start()
        try await connect()
        fake.botChatUntitled = true
        fake.openBotChatDelay = .milliseconds(150)
        let store = PendingShareStore(baseDirectory: configDir)
        let manifest = PendingShareManifest(
            id: "bot", createdAt: Date().timeIntervalSince1970,
            destination: .botChat(gatewayId: "g1", profile: "scout", canonicalSessionId: nil, label: "Scout"),
            items: [], composerText: "caption"
        )
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        XCTAssertTrue(model.handleIncomingShareURL(URL(string: "angelos://share/bot")!, store: store))
        model.resumePendingShare(store: store)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        model.newSession(gatewayId: "g1")
        let other = model.selectedTabId
        await eventually("bot share landed") { self.model.openedByShare }
        let target = ref("botchat-scout")
        let tab = try XCTUnwrap(model.tabs.first { $0.ref == target })
        XCTAssertEqual(model.selectedTabId, other)
        XCTAssertEqual(model.draft(for: tab.id), "caption")
        XCTAssertEqual(model.bots.chats[target], "g1::scout")
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("openBotChat ") }.count, 1)
        XCTAssertFalse(fake.calls.contains { $0.hasPrefix("submitPrompt ") })
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
    }

    func testBotShareWaitsForReconnectWithoutOpeningAnOlderShare() async throws {
        await model.start()
        try await connect()
        model.disconnect(gatewayId: "g1")
        let store = PendingShareStore(baseDirectory: configDir)
        let now = Date().timeIntervalSince1970
        let older = PendingShareManifest(id: "older", createdAt: now - 60,
            destination: .newChat(gatewayId: "g1", profile: "default"), items: [], composerText: "older")
        let oldFolder = try XCTUnwrap(store.write(manifest: older))
        let manifest = PendingShareManifest(id: "waiting", createdAt: now,
            destination: .botChat(gatewayId: "g1", profile: "scout", canonicalSessionId: nil, label: "Scout"),
            items: [], composerText: "waiting")
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        let gate = StepGate()
        fake.connectGate = { await gate.enter() }
        let connecting = Task { await model.connect(gatewayId: "g1") }
        await gate.waitForEntry()
        XCTAssertTrue(model.handleIncomingShareURL(URL(string: "angelos://share/waiting")!, store: store))
        model.resumePendingShare(store: store)
        await Task.yield()
        XCTAssertTrue(fake.calls("openBotChat").isEmpty)
        XCTAssertNil(model.lastError)
        XCTAssertFalse(model.openedByShare)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        await gate.releaseNext()
        await connecting.value
        await eventually("automatic bot retry") { self.model.openedByShare }
        XCTAssertNil(model.lastError)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
        model.resumePendingShare(store: store)
        XCTAssertTrue(FileManager.default.fileExists(atPath: oldFolder.path))
        XCTAssertEqual(fake.calls("openBotChat").count, 1)
        XCTAssertEqual(model.selectedTab?.ref, ref("botchat-scout"))
        XCTAssertEqual(model.draft(for: try XCTUnwrap(model.selectedTabId)), "waiting")
    }

    func testBotShareRetriesAfterSocketDropsDuringOpen() async throws {
        await model.start()
        try await connect()
        let store = PendingShareStore(baseDirectory: configDir)
        let manifest = PendingShareManifest(id: "race", createdAt: Date().timeIntervalSince1970,
            destination: .botChat(gatewayId: "g1", profile: "scout", canonicalSessionId: nil, label: "Scout"),
            items: [], composerText: "caption")
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        fake.fail["openBotChat"] = .NotConnected
        model.resumePendingShare(store: store)
        await eventually("socket dropped") { self.model.resolvingBotShares.isEmpty }
        XCTAssertNil(model.lastError)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        fake.fail["openBotChat"] = nil
        model.setConnectionState(.disconnected, for: "g1")
        model.setConnectionState(.connected, for: "g1")
        await eventually("automatic redial") { self.model.openedByShare }
        XCTAssertEqual(fake.calls("openBotChat").count, 2)
        XCTAssertNil(model.lastError)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
    }

    func testBotShareRedialCanFinishBeforeOldOpenFails() async throws {
        await model.start()
        try await connect()
        let store = PendingShareStore(baseDirectory: configDir)
        let manifest = PendingShareManifest(id: "redial", createdAt: Date().timeIntervalSince1970,
            destination: .botChat(gatewayId: "g1", profile: "scout", canonicalSessionId: nil, label: "Scout"),
            items: [], composerText: "caption")
        _ = try XCTUnwrap(store.write(manifest: manifest))
        let gate = StepGate()
        fake.openBotChatGate = {
            await gate.enter()
            throw HermesError.NotConnected
        }
        model.resumePendingShare(store: store)
        await gate.waitForEntry()
        fake.openBotChatGate = nil
        model.setConnectionState(.disconnected, for: "g1")
        model.setConnectionState(.connected, for: "g1")
        await gate.releaseNext()
        await eventually("retried after old open failed") { self.model.openedByShare }
        XCTAssertEqual(fake.calls("openBotChat").count, 2)
        XCTAssertNil(model.lastError)
        XCTAssertEqual(model.draft(for: try XCTUnwrap(model.selectedTabId)), "caption")
    }

    func testFailedBotResolutionKeepsTheExactShareForRetry() async throws {
        await model.start()
        try await connect()
        fake.fail["openBotChat"] = .Connection(message: "offline")
        let store = PendingShareStore(baseDirectory: configDir)
        let manifest = PendingShareManifest(
            id: "retry", createdAt: Date().timeIntervalSince1970,
            destination: .botChat(gatewayId: "g1", profile: "scout", canonicalSessionId: nil, label: "Scout"),
            items: [], composerText: "caption"
        )
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        XCTAssertTrue(model.handleIncomingShareURL(URL(string: "angelos://share/retry")!, store: store))
        await eventually("open failed") { self.model.lastError?.contains("share is saved") == true }
        XCTAssertFalse(model.openedByShare)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        fake.fail["openBotChat"] = nil
        fake.botChats["g1/scout"] = "tip"
        model.resumePendingShare(store: store)
        await eventually("retried") { self.model.openedByShare }
        XCTAssertEqual(model.selectedTab?.ref, ref("tip"))
        XCTAssertEqual(model.draft(for: try XCTUnwrap(model.selectedTabId)), "caption")
    }

    func testColdShareSurvivesUntilStartAndGatewayResolution() async throws {
        let store = PendingShareStore(baseDirectory: configDir)
        let manifest = PendingShareManifest(
            id: "cold", createdAt: Date().timeIntervalSince1970,
            destination: .newChat(gatewayId: "g1", profile: "default"),
            items: [.init(id: "missing", filename: "x.zip", mimeType: "application/zip",
                          relativePath: "files/x.zip", sizeBytes: 123)], composerText: "caption"
        )
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        XCTAssertTrue(model.handleIncomingShareURL(URL(string: "angelos://share/cold")!, store: store))
        XCTAssertFalse(model.openedByShare)
        XCTAssertEqual(model.deferredShareId, manifest.id)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        await model.start()
        model.resumePendingShare(store: store)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        try await connect()
        model.resumePendingShare(store: store)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
        let tab = try XCTUnwrap(model.selectedTabId)
        XCTAssertEqual(model.draft(for: tab), "caption")
        XCTAssertTrue(model.openedByShare)
        XCTAssertNil(model.deferredShareId)
        XCTAssertEqual(model.shareFailures[tab], ["x.zip couldn't be read."])
        model.resumePendingShare(store: store)
        XCTAssertEqual(model.selectedTabId, tab)
    }

    func testLocalPromptIdChangesOnlyOnLocalUserSendNotHistoryOrPrepend() async throws {
        try await connect()
        let tabId = try await open("s1")
        let s1 = ref("s1")
        XCTAssertEqual(model.sessionBox(for: s1)?.lastLocalPromptId, nil)

        // Prepending older messages must not trigger following.
        var older = SessionState(ref: s1, profile: "default")
        older.prepend([TranscriptMessage(role: "user", text: "old", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 1, rowId: 1, displayKind: nil, toolContext: nil, inlineDiff: nil)], cursor: nil)
        XCTAssertEqual(older.lastLocalPromptId, nil)

        let sent = await model.submit("fresh question", in: tabId)
        XCTAssertTrue(sent)
        let box = try XCTUnwrap(model.sessionBox(for: s1))
        XCTAssertEqual(try XCTUnwrap(box.lastLocalPromptId), box.entries.last?.id)
    }

    func testSubmitAndSteerPreserveDraftAndAttachmentsOnFailure() async throws {
        try await connect()
        let tabId = try await open("s1")
        let s1 = ref("s1")
        model.setDraft("keep my message", for: tabId)
        model.addAttachment(ComposerAttachment(filename: "note.txt", data: Data("hello".utf8)), to: tabId)

        // 1. submitPrompt RPC refusal preserves draft & attachments and appends no phantom user row.
        fake.fail["submitPrompt"] = .Rpc(code: -32000, message: "rejected")
        let failedSubmit = await model.submit("keep my message", in: tabId)
        XCTAssertFalse(failedSubmit)
        XCTAssertEqual(model.draft(for: tabId), "keep my message")
        XCTAssertEqual(model.attachments[tabId]?.map(\.filename), ["note.txt"])
        XCTAssertFalse(model.sessions[s1]?.entries.contains(where: { if case .message(let m) = $0 { return m.role == .user && m.text == "keep my message" } else { return false } }) ?? false)
        // (The nonce did tick: the message shows before the prompt goes, so the reply's first
        // events land under it, and is taken back when the send is refused.)

        // 2. Steer failure or rejection returns false so the composer keeps the draft.
        fake.fail["steer"] = .Connection(message: "dropped")
        let failedSteer = await model.steer(s1, text: "redirect")
        XCTAssertFalse(failedSteer)
        fake.fail["steer"] = nil

        // 3. Clearing the fault lets the same draft & attachment send and clear cleanly.
        fake.fail["submitPrompt"] = nil
        let succeeded = await model.submit("keep my message", in: tabId)
        XCTAssertTrue(succeeded)
        XCTAssertEqual(model.draft(for: tabId), "")
        XCTAssertNil(model.attachments[tabId])
    }

    func testClosedTelegramChatRefusesSubmitAndSteerAndRoundTripsThroughLocalCache() async throws {
        var closed = session("tg-closed", updatedAt: 50)
        closed.source = "telegram"
        closed.chatId = "12345"
        closed.ended = true
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil,
                            messaging: [closed], messagingError: nil),
        ]
        try await connect()
        let tgRef = ref("tg-closed")
        XCTAssertTrue(model.isEndedMessagingSession(tgRef))

        let tabId = try await open("tg-closed")
        model.setDraft("hello?", for: tabId)
        let sent = await model.submit("hello?", in: tabId)
        XCTAssertFalse(sent)
        XCTAssertEqual(model.draft(for: tabId), "hello?")
        XCTAssertTrue(model.lastError?.localizedCaseInsensitiveContains("closed") == true)
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty)

        let steered = await model.steer(tgRef, text: "steer")
        XCTAssertFalse(steered)
        XCTAssertTrue(fake.calls("steer").isEmpty)

        // LocalCacheStore preserves `ended` on disk round-trip.
        let cacheDir = configDir.appendingPathComponent("cache")
        let cache = LocalCacheStore(directory: cacheDir)
        cache.saveSidebar(fake.sidebarRows["g1"]!, gatewayId: "g1")
        cache.flush()
        let reloaded = LocalCacheStore(directory: cacheDir).loadSidebar(gatewayId: "g1")
        XCTAssertEqual(reloaded?.first?.messaging.first?.ended, true)
    }

    func testLocalChatSendsPdfWholeWhileMessagingChatCapsImagesAndPdfPagesAtTen() async throws {
        var tgOpen = session("tg-open", updatedAt: 50)
        tgOpen.source = "telegram"
        tgOpen.chatId = "999"
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [FakeGatewayClient.summary("local-1")], error: nil,
                            messaging: [tgOpen], messagingError: nil),
        ]
        try await connect()

        // Local chat sends PDF whole via file.attach (no attachImage calls).
        let localTab = try await open("local-1")
        model.addAttachment(ComposerAttachment(filename: "spec.pdf", data: Data("%PDF-1.4".utf8)), to: localTab)
        let localOk = await model.submit("read spec", in: localTab)
        XCTAssertTrue(localOk)
        XCTAssertEqual(fake.calls("attachFile").count, 1)
        XCTAssertEqual(fake.calls("attachImage").count, 0)

        // >10 images refused upfront before any upload.
        for i in 1...11 {
            model.addAttachment(ComposerAttachment(filename: "img\(i).png", data: Data([0x89, 0x50]), mime: "image/png"), to: localTab)
        }
        let tooMany = await model.submit("too many", in: localTab)
        XCTAssertFalse(tooMany)
        XCTAssertEqual(fake.calls("attachImage").count, 0)
        XCTAssertEqual(model.attachments[localTab]?.count, 11, "attachments preserved on upfront refusal")

        // Messaging chat renders PDF pages within the remaining 10-image room and posts truncation notice.
        PDFPages.setTestHooks(
            pageCount: { _ in 12 },
            render: { _, maxPages in (0..<min(12, maxPages)).map { Data([UInt8($0)]) } }
        )
        defer { PDFPages.setTestHooks(pageCount: nil, render: nil) }

        let tgTab = try await open("tg-open")
        for i in 1...8 {
            model.addAttachment(ComposerAttachment(filename: "p\(i).png", data: Data([1, 2]), mime: "image/png"), to: tgTab)
        }
        model.addAttachment(ComposerAttachment(filename: "deck.pdf", data: Data("%PDF".utf8)), to: tgTab)
        let tgOk = await model.submit("check deck", in: tgTab)
        XCTAssertTrue(tgOk)
        // 8 images + 2 PDF pages = 10 attachImage calls total.
        XCTAssertEqual(fake.calls("attachImage").count, 10)
        let notices = model.sessions[ref("tg-open")]?.entries.compactMap { entry -> String? in
            if case .notice(let n) = entry { return n.text }
            return nil
        } ?? []
        XCTAssertTrue(notices.contains(where: { $0.contains("Only the first 2 pages of deck.pdf") }), "expected truncation notice: \(notices)")
    }

    // MARK: Helpers

    private func session(_ id: String, updatedAt: UInt64?) -> SessionSummary {
        var row = FakeGatewayClient.summary(id)
        row.updatedAt = updatedAt
        row.startedAt = updatedAt ?? 1_000
        return row
    }

    private func connect() async throws {
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: true,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("connected") { self.model.isConnected("g1") }
        await eventually("sidebar") { self.model.sidebar["g1"] != nil }
    }

    private func open(_ sessionId: String) async throws -> HermesAppModel.ChatTab.ID {
        let id = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary(sessionId)))
        await eventually("\(sessionId) loaded") { self.model.sessions[self.ref(sessionId)]?.historyLoaded == true }
        return id
    }

    private func ref(_ sessionId: String) -> SessionRef {
        SessionRef(gatewayId: "g1", sessionId: sessionId)
    }

    private func approval(_ sessionId: String) -> ApprovalRequest? {
        model.sessions[ref(sessionId)]?.entries.lazy.compactMap { entry -> ApprovalRequest? in
            if case .approval(let request) = entry { request } else { nil }
        }.first
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }
}
