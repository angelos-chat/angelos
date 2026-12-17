import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Saves nothing; remembers what it was asked to save and answers `outcome`.
@MainActor
final class FakeFileSaver: FileSaving {
    var outcome: FileSaveOutcome = .saved(URL(fileURLWithPath: "/tmp/export.json"))
    private(set) var saved: [(name: String, data: Data, type: String)] = []

    func save(_ data: Data, suggestedName: String, contentType: String) async -> FileSaveOutcome {
        saved.append((suggestedName, data, contentType))
        return outcome
    }

    /// Where `export` copies a file (a fresh temporary folder), or `nil` to cancel.
    var location: URL? = FileManager.default.temporaryDirectory
        .appendingPathComponent("hermes-saver-\(UUID().uuidString)", isDirectory: true)
    /// The names of the files `export` was handed.
    private(set) var exported: [String] = []

    func export(_ file: URL) async -> FileSaveOutcome {
        exported.append(file.lastPathComponent)
        guard let location else { return .cancelled }
        try? FileManager.default.createDirectory(at: location, withIntermediateDirectories: true)
        let copy = location.appendingPathComponent(file.lastPathComponent)
        try? FileManager.default.removeItem(at: copy)
        do {
            try FileManager.default.copyItem(at: file, to: copy)
            return .saved(copy)
        } catch {
            return .failed(error.localizedDescription)
        }
    }
}

/// Batch 4: sudo / secret prompts, live change events, pins and unread marks, export, Archived
/// Chats, and `/btw` / `/bg`, through the recording client double.
@MainActor
final class Batch4ModelTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch4-tests-\(UUID().uuidString)"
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

    private func connect(_ id: String = "g1") async throws {
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) sidebar") { model.sidebar[id] != nil }
    }

    private func open(_ sessionId: String) async -> SessionRef {
        let ref = SessionRef(gatewayId: "g1", sessionId: sessionId)
        model.openSession(gatewayId: "g1", sessionId: sessionId, profile: "default", title: nil)
        await eventually("\(sessionId) loaded") { model.sessions[ref]?.historyLoaded == true }
        return ref
    }

    private func notices(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in if case .notice(let n) = entry { n.text } else { nil } } ?? []
    }

    private static func row(_ id: String, updated: UInt64 = 2000, source: String? = nil, pinned: Bool = false, unread: Bool = false,
                            archived: Bool = false, title: String? = nil) -> SessionSummary {
        SessionSummary(sessionId: id, profile: "default", title: title, updatedAt: updated, startedAt: 1000, messageCount: 2,
                       running: false, preview: "about \(id)", model: nil, source: source, pinned: pinned, unread: unread, archived: archived)
    }

    // MARK: Sudo and secret

    /// Desktop's `SudoDialog` / `SecretDialog`: shown for the session on screen, the oldest first;
    /// Send answers the value, Cancel an empty one; a prompt settled elsewhere (another viewer, the
    /// owner's deadline) goes without an answer; a re-delivery is the same prompt.
    func testSudoAndSecretPromptsShowForTheSessionOnScreenAndCancelAnswersEmpty() async throws {
        try await connect()
        let s1 = await open("s1")
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-1", command: "sudo apt-get install jq", replayed: false))))
        model.apply(.session(s1, .secretRequested(prompt: SecretPrompt(requestId: "srq-2", envVar: "TAVILY_API_KEY", prompt: "Tavily key", replayed: false))))
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-1", command: "sudo apt-get install jq", replayed: true))))
        XCTAssertEqual(model.sessions[s1]?.secureInputs.map(\.requestId), ["srq-1", "srq-2"], "a re-delivery is the same prompt")
        XCTAssertEqual(model.sessions[s1]?.pendingRequestCount, 2, "the row shows them waiting")
        let sudo = try XCTUnwrap(model.presentedSecureInput)
        XCTAssertEqual(sudo.requestId, "srq-1")
        XCTAssertEqual(sudo.command, "sudo apt-get install jq")
        XCTAssertEqual(sudo.title, "Administrator password")
        XCTAssertTrue(sudo.canSend(""), "an empty sudo password may be sent (the gateway runs nothing)")

        await model.respondSecureInput(sudo, value: "hunter2")
        XCTAssertEqual(fake.calls("respondSudo"), ["respondSudo srq-1 hunter2"])
        let secret = try XCTUnwrap(model.presentedSecureInput)
        XCTAssertEqual([secret.requestId, secret.title, secret.message], ["srq-2", "TAVILY_API_KEY", "Tavily key"])
        XCTAssertNil(secret.command)
        XCTAssertFalse(secret.canSend(""), "Send is off until a secret is typed")
        await model.respondSecureInput(secret, value: "")
        XCTAssertEqual(fake.calls("respondSecret"), ["respondSecret srq-2 "], "Cancel answers an empty value")
        XCTAssertNil(model.presentedSecureInput)

        // Settled elsewhere: withdrawn with no answer from here.
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-3", command: "", replayed: false))))
        XCTAssertEqual(model.presentedSecureInput?.command, "", "the agent named no command")
        model.apply(.session(s1, .promptSettled(promptId: "srq-3")))
        XCTAssertNil(model.presentedSecureInput)
        XCTAssertEqual(fake.calls("respondSudo").count, 1)

        // Answered or withdrawn while sending: closed quietly. Any other failure keeps it.
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-4", command: "sudo ls", replayed: false))))
        fake.fail["respondSudo"] = .Connection(message: "socket closed")
        await model.respondSecureInput(try XCTUnwrap(model.presentedSecureInput), value: "pw")
        XCTAssertEqual(model.presentedSecureInput?.requestId, "srq-4")
        XCTAssertEqual(model.lastError?.hasPrefix("Could not send sudo password"), true)
        fake.fail["respondSudo"] = .Unavailable(message: "stale")
        await model.respondSecureInput(try XCTUnwrap(model.presentedSecureInput), value: "pw")
        XCTAssertNil(model.presentedSecureInput)
        fake.fail["respondSudo"] = nil

        // A session off screen keeps its prompt and is marked; it shows once that session is.
        let s2 = await open("s2")
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-5", command: "sudo ls", replayed: false))))
        XCTAssertNil(model.presentedSecureInput, "s1 is not on screen")
        XCTAssertEqual(model.sessions[s1]?.unread, true)
        XCTAssertEqual(model.focusedTab?.ref, s2)
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        XCTAssertEqual(model.presentedSecureInput?.requestId, "srq-5")
    }

    // MARK: Live change events

    /// Desktop's change-watcher routing (`gateway-event/lifecycle.ts:77-104`, `store/live-sync.ts`):
    /// `cron.changed` reads the jobs now and re-reads an open runs list; `platforms.changed` reads
    /// the sidebar (and its messaging slice); `pairing.changed` has no UI yet. `gateway.ready`'s
    /// `change_events` turns the timers into desktop's backstops.
    func testChangeEventsRefreshCronAndMessagingAndPickDesktopsBackstops() async throws {
        fake.storedCronJobs["g1"] = [Self.job("a")]
        try await connect()
        model.askForCronJobs(gatewayId: "g1")
        await eventually("one job") { model.cronJobEntries(gatewayId: "g1")?.count == 1 }
        fake.storedCronJobs["g1"] = [Self.job("a"), Self.job("b")]
        let reads = fake.calls("cronJobs g1").count
        // A burst (the watcher looks each second) is one read once it settles.
        for _ in 0..<3 { model.apply(.gateway(gatewayId: "g1", type: "cron.changed", payloadJson: "{}")) }
        await eventually("the new job") { model.cronJobEntries(gatewayId: "g1")?.count == 2 }
        XCTAssertEqual(model.cronChangeTick["g1"], 1, "an open runs list re-reads on the tick, once for the burst")
        XCTAssertEqual(fake.calls("cronJobs g1").count, reads + 1)

        // Neither platform status nor pairing has a view here: no reads (`platforms.changed` can
        // fire every 5 s while an agent works).
        let before = fake.calls.count
        model.apply(.gateway(gatewayId: "g1", type: "platforms.changed", payloadJson: "{}"))
        model.apply(.gateway(gatewayId: "g1", type: "pairing.changed", payloadJson: "{}"))
        try? await Task.sleep(for: .milliseconds(450))
        XCTAssertEqual(fake.calls.count, before, "nothing reads platform status or pairing yet")

        XCTAssertNil(model.changeEvents["g1"])
        model.apply(.gateway(gatewayId: "g1", type: "gateway.ready", payloadJson: #"{"change_events": true, "heartbeat": true}"#))
        XCTAssertEqual(model.changeEvents["g1"], true)
        XCTAssertEqual(LiveSync.cronJobsInterval(changeEvents: true), .seconds(300))
        XCTAssertEqual(LiveSync.cronRunsInterval(changeEvents: true), .seconds(60))
        XCTAssertEqual(LiveSync.cronJobsInterval(changeEvents: false), .seconds(30))
        XCTAssertEqual(LiveSync.cronRunsInterval(changeEvents: false), .seconds(8))
        model.apply(.gateway(gatewayId: "g1", type: "gateway.ready", payloadJson: "{}"))
        XCTAssertEqual(model.changeEvents["g1"], false)
    }

    private static func job(_ id: String) -> CronJob {
        CronJob(id: id, title: id, titleBase: id, state: "scheduled", enabled: true, schedule: "0 0 * * *",
                nextRunAt: nil, lastRunAt: nil, lastStatus: nil, scriptOnly: false, deliveries: [])
    }

    // MARK: Pins and unread marks

    /// Pinned rows leave their profile, project and platform lists for the gateway's Pinned block
    /// (`sidebar/index.tsx:729-756`); pin and unread writes paint first and roll back on a refusal;
    /// opening a session clears its gateway mark (`clearUnreadOnOpen`).
    func testPinnedRowsLeaveTheirGroupsAndPinAndUnreadWritesRollBack() async throws {
        let telegram = Self.row("tg1", updated: 3000, source: "telegram", pinned: true)
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                  sessions: [Self.row("a", updated: 1500, pinned: true), Self.row("b", unread: true), Self.row("c")],
                                                  error: nil, messaging: [telegram, Self.row("tg2", source: "telegram")], messagingError: nil)]
        try await connect()
        XCTAssertEqual(model.pinnedRows(gatewayId: "g1").map(\.id), ["tg1", "a"], "newest first, messaging included")
        XCTAssertEqual(model.pinnedRows(gatewayId: "g1").map(\.isMessaging), [true, false])
        XCTAssertEqual(model.sidebar["g1"]?.first?.listedSessions.map(\.sessionId), ["b", "c"])
        XCTAssertEqual(model.messagingSections(gatewayId: "g1").flatMap { $0.rows.map(\.session.sessionId) }, ["tg2"])
        let b = SessionRef(gatewayId: "g1", sessionId: "b")
        let c = SessionRef(gatewayId: "g1", sessionId: "c")
        XCTAssertTrue(model.isMarkedUnread(b))

        await model.setPinned(model.target(c, profile: "default", title: nil), true)
        XCTAssertEqual(fake.calls("setSessionPinned"), ["setSessionPinned c true"])
        XCTAssertTrue(model.isPinned(c))
        fake.fail["setSessionPinned"] = .Refused(reason: "revision_conflict", message: "The session changed on the gateway.")
        await model.setPinned(model.target(c, profile: "default", title: nil), false)
        XCTAssertTrue(model.isPinned(c), "a refused unpin puts the pin back")
        XCTAssertNotNil(model.lastError)
        fake.fail["setSessionPinned"] = nil

        await model.setUnreadMark(model.target(c, profile: "default", title: nil), true)
        XCTAssertTrue(model.isMarkedUnread(c))
        // "Mark as Read" of a session with only this app's dot (a turn that finished off screen)
        // clears the dot and sends nothing.
        let x = await open("x")
        _ = await open("y")
        model.apply(.session(x, .messageComplete(text: "done", status: nil, reasoning: nil, error: nil)))
        XCTAssertTrue(model.isMarkedUnread(x))
        await model.setUnreadMark(model.target(x, profile: "default", title: nil), false)
        XCTAssertFalse(model.isMarkedUnread(x))
        XCTAssertEqual(fake.calls("setSessionUnread"), ["setSessionUnread c true"])

        // Opening a row with the gateway's mark clears it there.
        _ = await open("b")
        await eventually("b marked read") { fake.calls("setSessionUnread b false").count == 1 }
        XCTAssertFalse(model.isMarkedUnread(b))
    }

    // MARK: Export

    /// Desktop's Export (`lib/session-export.ts`): the core's JSON, saved where the user picks,
    /// under desktop's file name; Cancel saves nothing and says nothing.
    func testAnExportIsSavedWhereTheUserPicks() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [Self.row("s1", title: "Plan")],
                                                  error: nil, messaging: [], messagingError: nil)]
        try await connect()
        let saver = FakeFileSaver()
        model.fileSaver = saver
        let t = model.target(SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default", title: nil)
        await model.exportSession(t)
        XCTAssertEqual(fake.calls("exportSession"), ["exportSession s1 Plan"])
        XCTAssertEqual(saver.saved.map(\.name), ["Plan-s1.json"])
        XCTAssertEqual(saver.saved.first?.type, "application/json")
        XCTAssertEqual(saver.saved.first.map { String(decoding: $0.data, as: UTF8.self) }, #"{"session_id": "s1"}"#)
        XCTAssertEqual(model.lastNotice, "Session exported")

        model.lastNotice = nil
        saver.outcome = .cancelled
        await model.exportSession(t)
        XCTAssertNil(model.lastNotice)
        XCTAssertNil(model.lastError)
        saver.outcome = .failed("disk full")
        await model.exportSession(t)
        XCTAssertEqual(model.lastError, "Could not export session: disk full")
        fake.fail["exportSession"] = .Unavailable(message: "too large")
        await model.exportSession(t)
        XCTAssertEqual(model.lastError, "Could not export session: too large")
        XCTAssertEqual(saver.saved.count, 3, "nothing to save when the gateway refused")
    }

    // MARK: Archived Chats

    /// "Switch model?" still switches although the alert clears its pending switch as it
    /// closes, before the confirm Task runs.
    func testModelSwitchConfirmRunsAfterTheAlertClearsIt() async throws {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.apply(.session(ref, .modelConfirmationRequired(model: "big", provider: "acme", message: "Costly")))
        let pending = try XCTUnwrap(model.modelConfirmation)
        model.modelConfirmation = nil
        await model.confirmModelSwitch(pending)
        XCTAssertEqual(fake.calls("setModel"), ["setModel big"])
        XCTAssertNil(model.modelConfirmation)
    }

    /// Desktop's Settings → Sessions list: each connected gateway's profiles, with loading,
    /// error + Retry and empty states; Unarchive restores; Delete asks first.
    func testArchivedChatsListEachProfileAndRestoreOrDeleteAfterConfirmation() async throws {
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil, messaging: [], messagingError: nil),
            ProfileSessions(profile: FakeGatewayClient.profile("work"), sessions: [], error: nil, messaging: [], messagingError: nil),
        ]
        let main = ProfileScope(gatewayId: "g1", profile: "default")
        let work = ProfileScope(gatewayId: "g1", profile: "work")
        fake.archivedRows[main] = [Self.row("x1", archived: true, title: "Old plan"), Self.row("x2", archived: true, title: "Older")]
        try await connect()
        XCTAssertEqual(model.archivedChatScopes, [main, work])
        model.showArchivedChats()
        XCTAssertTrue(model.archivedChatsShown)
        await eventually("both lists") { model.archivedChats[main]?.value != nil && model.archivedChats[work]?.value != nil }
        XCTAssertEqual(model.archivedChats[main]?.value?.map(\.sessionId), ["x1", "x2"])
        XCTAssertEqual(model.archivedChats[work]?.value?.count, 0, "an empty list, not an error")

        await model.restoreArchivedChat(try XCTUnwrap(model.archivedChats[main]?.value?.first), in: main)
        XCTAssertEqual(fake.calls("setSessionArchived"), ["setSessionArchived x1 false"])
        XCTAssertEqual(model.archivedChats[main]?.value?.map(\.sessionId), ["x2"])

        model.requestDeleteArchivedChat(try XCTUnwrap(model.archivedChats[main]?.value?.first), in: main)
        let pending = try XCTUnwrap(model.archivedDeletion)
        XCTAssertEqual(HermesAppModel.archivedDeletionQuestion(pending), "Permanently delete “Older”? This cannot be undone.")
        XCTAssertEqual(fake.calls("deleteSession"), [], "nothing is deleted before the user confirms")
        // The dialog clears `archivedDeletion` as it closes, before the confirm Task runs.
        model.archivedDeletion = nil
        await model.confirmArchivedDeletion(pending)
        XCTAssertEqual(fake.calls("deleteSession"), ["deleteSession x2"])
        XCTAssertEqual(model.archivedChats[main]?.value?.count, 0)
        XCTAssertNil(model.archivedDeletion)

        fake.fail["archivedSessions"] = .Rpc(code: 502, message: "bad gateway")
        await model.loadArchivedChats(work)
        guard case .failed(let message) = model.archivedChats[work] else { return XCTFail("no failure shown") }
        XCTAssertTrue(message.contains("bad gateway"), message)
        fake.fail["archivedSessions"] = nil
        await model.loadArchivedChats(work)
        XCTAssertEqual(model.archivedChats[work]?.value?.count, 0, "Retry reads it again")
    }

    // MARK: /btw and /bg

    /// Desktop's `/btw` and `/background` (`use-prompt-actions/slash.ts:706-800`, answers
    /// `gateway-event/status.ts:179-272`): the gateway starts the task, the chat says so, the answer
    /// joins the chat with desktop's header; a gateway without the method gets `slash.exec`.
    func testSideTaskCommandsStartOnTheGatewayAndTheirAnswersJoinTheChat() async throws {
        try await connect()
        let ref = await open("s1")
        let tab = try XCTUnwrap(model.tabs.first { $0.ref == ref }).id

        await model.submit("/btw what did we decide?", in: tab)
        XCTAssertEqual(fake.calls("promptBtw"), ["promptBtw s1 what did we decide?"])
        XCTAssertEqual(notices(ref).last, "btw btw_1 — answering from a conversation snapshot")
        model.apply(.session(ref, .sideTaskComplete(kind: "btw", taskId: "btw_1", question: "what did we decide?", text: "Ship on Friday.")))
        guard case .sideTask(let answer) = model.sessions[ref]?.entries.last else { return XCTFail("no answer row") }
        XCTAssertEqual([answer.header, answer.text], [#"[btw "what did we decide?" (btw_1)]"#, "Ship on Friday."])

        await model.submit("/bg summarise the repo", in: tab)
        XCTAssertEqual(fake.calls("promptBackground"), ["promptBackground s1 summarise the repo"])
        XCTAssertEqual(notices(ref).last, "Background task bg_1 started — you can continue chatting; the result will appear here when done.")
        model.apply(.session(ref, .sideTaskComplete(kind: "background", taskId: "bg_1", question: nil, text: "Done.")))
        guard case .sideTask(let done) = model.sessions[ref]?.entries.last else { return XCTFail("no answer row") }
        XCTAssertEqual(done.header, "[bg bg_1]")

        await model.submit("/btw", in: tab)
        XCTAssertEqual(notices(ref).last, "Usage: /btw <question> — answered from a snapshot of this conversation without interrupting it.")
        XCTAssertEqual(fake.calls("promptBtw").count, 1)
        XCTAssertEqual(fake.calls("slashExec"), [], "neither went through slash.exec")

        fake.fail["promptBtw"] = .Rpc(code: -32601, message: "unknown method: prompt.btw")
        await model.submit("/btw again?", in: tab)
        XCTAssertEqual(fake.calls("slashExec"), ["slashExec /btw again?"], "an older gateway gets the command")
        fake.fail["promptBackground"] = .Refused(reason: "permission_denied", message: "permission_denied")
        await model.submit("/bg x", in: tab)
        XCTAssertEqual(notices(ref).last?.hasPrefix("error: "), true)
    }

    // MARK: Review fixes

    /// P2-1: while any sheet of the main window is open, that sheet presents the prompt (the main
    /// window presents it only with none open); a prompt keeps Archived Chats and Export from
    /// opening over it.
    func testAPromptWaitingKeepsOtherSheetsAndTheSavePanelFromOpeningOverIt() async throws {
        try await connect()
        let s1 = await open("s1")
        XCTAssertFalse(model.hasOpenSheet)
        model.requestRename(model.target(s1, profile: "default", title: nil))
        XCTAssertTrue(model.hasOpenSheet, "the rename sheet then presents the prompt itself")
        model.renameRequest = nil
        XCTAssertTrue(model.canShowArchivedChats)
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-1", command: "sudo ls", replayed: false))))
        XCTAssertFalse(model.canShowArchivedChats)
        // Final-review P3-1: sheets opened over the window's prompt would close it and lose the
        // typed value; Rename, Compress, Undo and Delete wait.
        XCTAssertFalse(model.opensSheetsNow)
        model.requestRename(model.target(s1, profile: "default", title: nil))
        model.requestConfirmation(.deleteSession(model.target(s1, profile: "default", title: nil)))
        XCTAssertNil(model.renameRequest)
        XCTAssertNil(model.pendingConfirmation)
        model.showArchivedChats()
        XCTAssertFalse(model.archivedChatsShown, "Archived Chats waits for the prompt")
        let saver = FakeFileSaver()
        model.fileSaver = saver
        await model.exportSession(model.target(s1, profile: "default", title: nil))
        XCTAssertEqual(fake.calls("exportSession"), [], "the modal save panel waits too")
        await model.respondSecureInput(try XCTUnwrap(model.presentedSecureInput), value: "pw")
        model.showArchivedChats()
        XCTAssertTrue(model.archivedChatsShown)
        XCTAssertTrue(model.hasOpenSheet)
    }

    /// P2-3: a request this app cannot answer is told, not answered, and goes with its
    /// `request.cancel`.
    func testARequestThisAppCannotAnswerIsShownAsWaitingUntilWithdrawn() async throws {
        try await connect()
        let s1 = await open("s1")
        model.apply(.session(s1, .serverRequestUnsupported(requestId: "srq-v", method: "vault.unlock_prompt")))
        model.apply(.session(s1, .serverRequestUnsupported(requestId: "srq-v", method: "vault.unlock_prompt")))
        XCTAssertEqual(model.sessions[s1]?.unansweredRequests.map(\.requestId), ["srq-v"], "a re-delivery is the same notice")
        XCTAssertEqual(model.sessions[s1]?.unansweredRequests.first?.message,
                       "Hermes is waiting for a vault.unlock_prompt answer this app can't give; open the chat in Hermes Desktop or Stop.")
        XCTAssertNil(model.presentedSecureInput, "nothing to answer with")
        XCTAssertEqual(model.sessions[s1]?.pendingRequestCount, 0)
        model.apply(.session(s1, .promptSettled(promptId: "srq-v")))
        XCTAssertEqual(model.sessions[s1]?.unansweredRequests.count, 0)
    }

    /// P3-8: after Stop, a sudo / secret prompt of the stopped turn is not shown (the owner
    /// withdraws it at once); the next turn's are.
    func testAPromptArrivingAfterStopIsNotShown() async throws {
        try await connect()
        let s1 = await open("s1")
        model.apply(.session(s1, .messageStart(turnId: "t1")))
        await model.interrupt(s1)
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-late", command: "sudo ls", replayed: false))))
        XCTAssertNil(model.presentedSecureInput)
        // The owner withdraws the stopped turn's prompt (`request.cancel`) before it ever shows.
        model.apply(.session(s1, .promptSettled(promptId: "srq-late")))
        model.apply(.session(s1, .messageStart(turnId: "t2")))
        model.apply(.session(s1, .secretRequested(prompt: SecretPrompt(requestId: "srq-next", envVar: "K", prompt: "K", replayed: false))))
        XCTAssertEqual(model.presentedSecureInput?.requestId, "srq-next")
        // A Stop the gateway refused leaves the turn running and its prompts shown.
        fake.fail["interrupt"] = .Connection(message: "closed")
        await model.interrupt(s1)
        XCTAssertEqual(model.sessions[s1]?.interrupted, false)
    }

    /// Final-review P2-A: after Stop, a reconnect's re-attach hands back a new turn's sudo from
    /// `open_requests` before that turn's `message.start` is released; it is held, not dropped,
    /// and shows once the stopped turn is over (desktop clears its latch on a newer execution and
    /// on every send, `gateway-event/index.ts:129-139`, `submit.ts:646-649`).
    func testAPromptOfANewTurnAfterStopIsHeldAndShownNotDropped() async throws {
        try await connect()
        let s1 = await open("s1")
        let tab = try XCTUnwrap(model.tabs.first { $0.ref == s1 }).id
        model.apply(.session(s1, .messageStart(turnId: "t1")))
        await model.interrupt(s1)
        // The socket dropped; on reconnect the re-attach re-delivers the new turn's sudo first.
        model.apply(.session(s1, .sudoRequested(prompt: SudoPrompt(requestId: "srq-new", command: "sudo ls", replayed: true))))
        XCTAssertNil(model.presentedSecureInput, "not over the stopped turn")
        XCTAssertEqual(model.sessions[s1]?.secureInputs.map(\.requestId), ["srq-new"], "held, not dropped")
        model.apply(.session(s1, .messageStart(turnId: "t2")))
        XCTAssertEqual(model.presentedSecureInput?.requestId, "srq-new")
        // The stopped turn's own prompt goes with its `request.cancel`.
        await model.respondSecureInput(try XCTUnwrap(model.presentedSecureInput), value: "pw")

        // Every other end of the stopped turn lifts the latch too: its completion, the owner saying
        // nothing runs, a snapshot, and a send.
        let ends: [(String, () async -> Void)] = [
            ("message.complete", { self.model.apply(.session(s1, .messageComplete(text: nil, status: "interrupted", reasoning: nil, error: nil))) }),
            ("running false", {
                var idle = SessionInfoUpdate.empty
                idle.running = false
                self.model.apply(.session(s1, .info(info: idle)))
            }),
            ("a snapshot", { await self.model.resync(s1) }),
            ("a send", { await self.model.submit("next please", in: tab) }),
        ]
        for (name, end) in ends {
            model.apply(.session(s1, .messageStart(turnId: "t-\(name)")))
            await model.interrupt(s1)
            XCTAssertEqual(model.sessions[s1]?.interrupted, true, name)
            await end()
            XCTAssertEqual(model.sessions[s1]?.interrupted, false, name)
        }
    }

    /// P3-4: a sidebar read that left before a pin / unread write lands with the old value; the
    /// written value holds until a read confirms it or 10 s pass (desktop's write guards).
    func testAPinOrUnreadWriteOutranksAnOlderReadUntilConfirmed() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [Self.row("c")],
                                                  error: nil, messaging: [], messagingError: nil)]
        try await connect()
        let c = SessionRef(gatewayId: "g1", sessionId: "c")
        await model.setPinned(model.target(c, profile: "default", title: nil), true)
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertTrue(model.isPinned(c), "an older read does not unpin it")
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [Self.row("c", pinned: true)],
                                                  error: nil, messaging: [], messagingError: nil)]
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertNil(model.flagWrites[c], "a read showing the value releases the guard")

        await model.setUnreadMark(model.target(c, profile: "default", title: nil), true)
        XCTAssertNotNil(model.flagWrites[c]?.unread)
        model.reapplyFlagWrites(gatewayId: "g1", now: Date().addingTimeInterval(FlagWrite.window + 1))
        XCTAssertNil(model.flagWrites[c], "the guard lasts 10 s")
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertFalse(model.isMarkedUnread(c), "after it, the gateway's read wins")
    }

    /// P3-5: selecting a tab (not only opening a session) clears its gateway unread mark, as
    /// desktop's selection does (`store/session.ts:1594-1609`).
    func testSelectingATabClearsItsGatewayUnreadMark() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                  sessions: [Self.row("a"), Self.row("b")], error: nil, messaging: [], messagingError: nil)]
        try await connect()
        let a = await open("a")
        _ = await open("b")
        let tabA = try XCTUnwrap(model.tabs.first { $0.ref == a }).id
        await model.setUnreadMark(model.target(a, profile: "default", title: nil), true)
        XCTAssertTrue(model.isMarkedUnread(a))
        model.select(tabA)
        await eventually("a marked read") { fake.calls("setSessionUnread a false").count == 1 }
        XCTAssertFalse(model.isMarkedUnread(a))
    }

    /// P3-7: a gateway whose credential reads no REST (a ticket) offers no Archived Chats, and its
    /// profiles are not listed there.
    func testRestOnlyActionsAreOffOnAGatewayWithoutRestAccess() async throws {
        fake.noRestGateways = ["g1"]
        try await connect()
        XCTAssertFalse(model.hasRestAccess("g1"))
        XCTAssertFalse(model.canShowArchivedChats)
        XCTAssertEqual(model.archivedChatScopes, [])
        model.showArchivedChats()
        XCTAssertFalse(model.archivedChatsShown)
        fake.noRestGateways = []
        XCTAssertTrue(model.canShowArchivedChats)
    }
}
