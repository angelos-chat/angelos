import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The Mono chat surface's model decisions (sketch-chat README): one
/// duration format, tool runs, the thread's turns and actions rows, the pending-prompt bar, the
/// words the cards use, and the "New messages" pill. Plain values: no main actor, so these run in
/// the Linux harness.
final class ChatSurfaceTests: XCTestCase {
    private let ref = SessionRef(gatewayId: "g1", sessionId: "s1")

    private func tool(_ name: String = "terminal", args: String = #"{"command": "ls"}"#, output: String? = #"{"output": "a"}"#,
                      status: ToolCall.Status = .completed, seconds: TimeInterval? = nil) -> ToolCall {
        var t = ToolCall(id: "tool-\(UUID().uuidString)", toolId: UUID().uuidString, name: name, arguments: args)
        t.output = output
        t.status = status
        t.reportedDuration = seconds
        return t
    }

    private func thought(_ text: String) -> ChatMessage {
        ChatMessage(role: .assistant, text: "", reasoning: text)
    }

    private func reply(_ text: String, rowId: Int64? = nil) -> ChatMessage {
        ChatMessage(role: .assistant, text: text, rowId: rowId)
    }

    private func user(_ text: String, rowId: Int64? = nil) -> ChatMessage {
        ChatMessage(role: .user, text: text, rowId: rowId)
    }

    // MARK: R1 durations

    func testDurationsReadAsTheReadmeSays() {
        XCTAssertEqual(ChatDuration.text(0, style: .tenths), "0.0s")
        XCTAssertEqual(ChatDuration.text(0.8, style: .tenths), "0.8s")
        XCTAssertEqual(ChatDuration.text(4.27, style: .tenths), "4.2s")
        XCTAssertEqual(ChatDuration.text(59.99, style: .tenths), "59.9s")
        XCTAssertEqual(ChatDuration.text(60, style: .tenths), "1m 00s")
        XCTAssertEqual(ChatDuration.text(65, style: .tenths), "1m 05s")
        XCTAssertEqual(ChatDuration.text(3725, style: .tenths), "1h 02m")
        XCTAssertEqual(ChatDuration.text(12.7, style: .whole), "12s")
        XCTAssertEqual(ChatDuration.text(0.04, style: .finished), "<0.1s")
        XCTAssertEqual(ChatDuration.text(3.0, style: .finished), "3.0s")
        XCTAssertEqual(ChatDuration.text(-2, style: .tenths), "0.0s")
        XCTAssertEqual(ChatDuration.text(.nan, style: .tenths), "0.0s")
    }

    // MARK: R2-R4 tool runs

    /// A thought between two calls is a step of their run; one before the first call or after the
    /// last stays a row of its own; a run keeps the first call's id as it grows.
    func testThoughtsBetweenCallsAreStepsOfTheirRun() {
        let r1 = thought("Read the log first.")
        let t1 = tool(seconds: 0.8)
        let r2 = thought("Then the channels.")
        let t2 = tool(seconds: 1.2)
        let r3 = thought("That settles it.")
        let entries: [TimelineEntry] = [.message(user("why?")), .message(r1), .tool(t1), .message(r2), .tool(t2), .message(r3), .message(reply("Done."))]
        let items = TimelineEntry.grouped(entries)
        XCTAssertEqual(items.count, 5)
        XCTAssertEqual(items[1], .entry(.message(r1)), "a thought before the run stays a row")
        guard case .toolGroup(let run) = items[2] else { return XCTFail("expected the run") }
        XCTAssertEqual(run.id, "tool-group-\(t1.id)")
        XCTAssertEqual(run.parts, [.tool(t1), .thought(r2), .tool(t2)])
        XCTAssertEqual(run.count, 2, "steps count calls")
        XCTAssertEqual(items[3], .entry(.message(r3)), "a thought after the run stays a row")

        // Until another call follows, the thought after a lone call is its own row.
        let partial = TimelineEntry.grouped([.message(user("why?")), .tool(t1), .message(r2)])
        XCTAssertEqual(partial.count, 3)
        guard case .toolGroup(let lone) = partial[1] else { return XCTFail("expected a lone card") }
        XCTAssertEqual(lone.id, run.id, "the card keeps its id when the run grows")
        XCTAssertEqual(lone.count, 1)
    }

    func testAReplyOrAPromptEndsARun() {
        let approval = ApprovalRequest(ref: ref, promptId: "p1", command: "ls", description: "", choices: ["once", "deny"])
        let items = TimelineEntry.grouped([.tool(tool()), .tool(tool()), .approval(approval), .tool(tool()), .message(reply("ok"))])
        XCTAssertEqual(items.count, 4)
        guard case .toolGroup(let first) = items[0], case .toolGroup(let second) = items[2] else { return XCTFail("expected two runs") }
        XCTAssertEqual(first.count, 2)
        XCTAssertEqual(second.count, 1)
    }

    func testACallsStateComesFromItsStatusAndOutput() {
        XCTAssertEqual(tool(status: .running, seconds: nil).callState, .running)
        XCTAssertEqual(tool().callState, .done)
        XCTAssertEqual(tool(output: #"{"output": "", "exit_code": 1}"#).callState, .failed)
        XCTAssertEqual(tool(status: .interrupted).callState, .stopped)
        var history = tool()
        history.resultNotStored = true
        history.reportedDuration = 3
        XCTAssertNil(history.measuredDuration, "history keeps no times")
        XCTAssertEqual(tool(seconds: 0.8).measuredDuration, 0.8)
    }

    func testARunsHeaderNamesItsRunningCallThenItsState() {
        var running = tool(status: .running)
        running.percent = 42
        let live = ToolCallGroup(tools: [tool(seconds: 0.8), running])
        let header = live.header(endsRunningTurn: false)
        XCTAssertEqual(header.state, .running)
        XCTAssertEqual(header.lead, 1)
        XCTAssertEqual(header.steps, 2)
        XCTAssertEqual(header.percent, 42)
        XCTAssertEqual(live.lead(header).id, running.id)

        let failed = ToolCallGroup(tools: [tool(seconds: 1.0), tool(output: #"{"output": "", "exit_code": 1}"#, seconds: 3.0)])
        let failedHeader = failed.header(endsRunningTurn: false)
        XCTAssertEqual(failedHeader.state, .failed)
        XCTAssertEqual(ToolWords.run(failedHeader), "1 failed · 4.0s")

        let done = ToolCallGroup(tools: [tool(seconds: 0.5), tool(seconds: 1.5)])
        XCTAssertEqual(ToolWords.run(done.header(endsRunningTurn: false)), "2.0s")
        XCTAssertEqual(done.header(endsRunningTurn: true).state, .running, "a run stays live while its turn works past it")

        let stopped = ToolCallGroup(tools: [tool(seconds: 0.8), tool(status: .interrupted)])
        XCTAssertEqual(ToolWords.run(stopped.header(endsRunningTurn: false)), "Stopped")
    }

    func testAFinishedCallSaysItsStateAndTime() {
        XCTAssertEqual(ToolWords.finished(.done, exitCode: nil, seconds: 0.8), "0.8s")
        XCTAssertEqual(ToolWords.finished(.done, exitCode: nil, seconds: 0.02), "<0.1s")
        XCTAssertEqual(ToolWords.finished(.failed, exitCode: 1, seconds: 3.0), "exit 1 · 3.0s")
        XCTAssertEqual(ToolWords.finished(.stopped, exitCode: nil, seconds: 4.25), "Stopped · 4.2s")
        XCTAssertEqual(ToolWords.finished(.stopped, exitCode: nil, seconds: nil), "Stopped")
        XCTAssertEqual(ToolWords.percent(41.6), "42%")
        XCTAssertEqual(ToolWords.steps(6), "6 steps")
    }

    func testACardsGlyphFollowsWhatTheCallDoes() {
        XCTAssertEqual(ToolGlyph.of(name: "terminal", kind: .shell), .shell)
        XCTAssertEqual(ToolGlyph.of(name: "execute_code", kind: .code), .code)
        XCTAssertEqual(ToolGlyph.of(name: "read_file", kind: .generic), .file)
        XCTAssertEqual(ToolGlyph.of(name: "delegate_task", kind: .generic), .delegation)
        XCTAssertEqual(ToolGlyph.of(name: "todo", kind: .generic), .todos)
        XCTAssertEqual(ToolGlyph.of(name: "web_search", kind: .generic), .generic)
    }

    // MARK: Thread layout and actions (R7)

    /// The orb sits beside a turn's first part; parts of one turn sit closer than turns; notices
    /// are centred; the actions row goes under the reply that ends a finished turn, and Retry
    /// under the newest one only.
    func testTurnsLeadWithTheOrbAndEndWithTheActionsRow() {
        let entries: [TimelineEntry] = [
            .message(user("one", rowId: 1)),
            .message(thought("hm")),
            .message(reply("first", rowId: 2)),
            .notice(Notice(kind: .info, text: "Model changed")),
            .message(user("two", rowId: 3)),
            .tool(tool()),
            .message(reply("second", rowId: 4)),
            .notice(Notice(kind: .stopped, text: Notice.stoppedText)),
        ]
        let items = TimelineEntry.grouped(entries)
        let rows = ChatThreadLayout.rows(items, running: false)
        XCTAssertEqual(rows.map(\.side), [.user, .assistant, .assistant, .centred, .user, .assistant, .assistant, .centred])
        XCTAssertEqual(rows.map(\.gap), [.none, .turn, .part, .turn, .turn, .turn, .part, .turn])
        XCTAssertEqual(rows.map(\.leadsTurn), [false, true, false, false, false, true, false, false])
        XCTAssertEqual(rows.map(\.endsTurn), [false, false, true, false, false, false, true, false],
                       "a notice after the reply does not take its actions row")
        XCTAssertEqual(rows.map(\.newestReply), [false, false, false, false, false, false, true, false])
        XCTAssertEqual(ChatRowLayout.Gap.turn.points, 18)
        XCTAssertEqual(ChatRowLayout.Gap.part.points, 10)
    }

    func testTheRunningTurnHasNoActionsRowYet() {
        let items = TimelineEntry.grouped([.message(user("go")), .message(reply("working on it")), .tool(tool(status: .running))])
        let rows = ChatThreadLayout.rows(items, running: true)
        XCTAssertEqual(rows.map(\.live), [false, true, true])
        XCTAssertEqual(rows.map(\.endsTurn), [false, false, false])
        XCTAssertFalse(ChatThreadLayout.trailingRowLeadsTurn(items), "the live row continues the turn")
        XCTAssertTrue(ChatThreadLayout.trailingRowLeadsTurn(TimelineEntry.grouped([.message(user("go"))])))
        XCTAssertTrue(ChatThreadLayout.trailingRowLeadsTurn([]))
        let live = ChatThreadLayout.trailingRow(leads: false, first: false, live: true)
        XCTAssertEqual(live.gap, .part)
        XCTAssertEqual(ChatThreadLayout.trailingRow(leads: true, first: false, live: true).gap, .turn)
        XCTAssertEqual(ChatThreadLayout.trailingRow(leads: true, first: true, live: true).gap, .none)
        let approval = ApprovalRequest(ref: ref, promptId: "p", command: "ls", description: "", choices: ["once"])
        XCTAssertTrue(TimelineItem.entry(.approval(approval)).isPendingPrompt)
        XCTAssertFalse(items[1].isPendingPrompt)
    }

    func testAMessageOffersCopyRewindRetryAndBranchWhenTheyApply() {
        let own = user("hi", rowId: 1)
        XCTAssertEqual(ChatMessageActions.offered(for: own, newestReply: false, idle: true, connected: true), [.copy, .rewind, .branch])
        XCTAssertEqual(ChatMessageActions.offered(for: user("hi"), newestReply: false, idle: true, connected: true), [.copy],
                       "a streamed message has no row id yet")
        let newest = reply("done", rowId: 2)
        XCTAssertEqual(ChatMessageActions.offered(for: newest, newestReply: true, idle: true, connected: true), [.copy, .retry, .branch])
        XCTAssertEqual(ChatMessageActions.offered(for: newest, newestReply: false, idle: true, connected: true), [.copy, .branch])
        XCTAssertEqual(ChatMessageActions.offered(for: newest, newestReply: true, idle: false, connected: true), [.copy],
                       "nothing but Copy while a turn runs")
        XCTAssertEqual(ChatMessageActions.offered(for: newest, newestReply: true, idle: true, connected: false), [.copy])
        XCTAssertEqual(ChatMessageActions.title(.rewind, inMenu: true), "Rewind to here…")
        XCTAssertEqual(ChatMessageActions.title(.branch, inMenu: true), "Branch from here")
        XCTAssertEqual(ChatMessageActions.title(.branch, inMenu: false), "Branch")
    }

    // MARK: R9 prompt toast (replaces pending-prompt bar)

    func testPromptToastOrdersThreadPromptsOldestFirstAndUsesCoreWords() {
        let approval = ApprovalRequest(ref: ref, promptId: "p1", command: "ls", description: "", choices: ["once", "deny"])
        var answered = ApprovalRequest(ref: ref, promptId: "p0", command: "pwd", description: "", choices: ["once"])
        answered.resolution = "once"
        let question = ClarifyRequest(ref: ref, requestId: "c1", questions: [ClarifyQuestion(qid: "q", question: "Which?", choices: ["a"], multiSelect: false)], batch: false)
        let sudo = SecureInputRequest(ref: ref, requestId: "srq", kind: .sudo(command: "sudo ls"))
        let prompts = ChatPendingPrompts.prompts(
            entries: [.approval(answered), .approval(approval), .clarify(question)], secureInputs: [sudo]
        )
        XCTAssertEqual(prompts.map(\.id), ["approval-p1", "clarify-c1", "srq"], "answered prompts are not waiting")

        XCTAssertNil(ChatPendingPrompts.toast([], minimised: false))
        let multi = ChatPendingPrompts.toast(prompts, minimised: false)
        XCTAssertEqual(multi?.prompt.id, "approval-p1", "oldest waiting prompt is shown first")
        XCTAssertEqual(multi?.toast.kind, .approval)
        XCTAssertEqual(multi?.toast.target, 0)
        XCTAssertEqual(multi?.toast.count, 3)
        XCTAssertEqual(multi.flatMap { ChatPendingPrompts.countWords($0.toast) }, "1 of 3")
        XCTAssertEqual(multi.map { ChatPendingPrompts.pillWords($0.toast) }, "3 waiting for you")

        let one = ChatPendingPrompts.prompts(entries: [.clarify(question)], secureInputs: [])
        let single = ChatPendingPrompts.toast(one, minimised: false)
        XCTAssertEqual(single.map { ChatPendingPrompts.title($0.toast.kind) }, "Hermes asked a question")
        XCTAssertNil(single.flatMap { ChatPendingPrompts.countWords($0.toast) })
        XCTAssertEqual(single.map { ChatPendingPrompts.pillWords($0.toast) }, "Hermes asked a question")
    }

    // MARK: R8 approvals, R11 clarify, secure prompts

    func testApprovalButtonsPutRejectFirstAndAllowOnceAsThePrimary() {
        let buttons = ApprovalWords.buttons(["once", "session", "always", "deny"])
        XCTAssertEqual(buttons.map(\.kind), [.deny, .once, .session, .always], "the phone's 2 × 2 grid, row by row")
        XCTAssertEqual(buttons.map(\.role), [.destructive, .primary, .secondary, .secondary])
        XCTAssertEqual(buttons.map { ApprovalWords.label($0.kind) }, ["Reject", "Allow once", "Allow for session", "Always allow"])
        XCTAssertEqual(ApprovalWords.buttons(["once", "deny"]).map(\.choice), ["deny", "once"], "only what the gateway offers")
        XCTAssertEqual(ApprovalWords.resolved("once"), "Allowed once")
        XCTAssertEqual(ApprovalWords.resolved(ApprovalRequest.settled), "Answered elsewhere")
        XCTAssertEqual(ApprovalWords.foldedLines, 4)
    }

    func testOneSingleChoiceQuestionWithNothingSavedIsAQuickPick() {
        let single = ClarifyQuestion(qid: "q1", question: "Which channel?", choices: ["1", "6"], multiSelect: false)
        var request = ClarifyRequest(ref: ref, requestId: "c1", questions: [single], batch: false)
        XCTAssertTrue(ClarifyWords.isQuickPick(request))
        XCTAssertEqual(ClarifyWords.subtitle(request), "1 question · a choice answers it")
        request.locked = ["q1": "1"]
        XCTAssertFalse(ClarifyWords.isQuickPick(request), "an answer already saved needs Submit")
        let free = ClarifyQuestion(qid: "q2", question: "Why?", choices: [], multiSelect: false)
        let batch = ClarifyRequest(ref: ref, requestId: "c2", questions: [single, free, free], batch: true)
        XCTAssertFalse(ClarifyWords.isQuickPick(batch))
        XCTAssertEqual(ClarifyWords.subtitle(batch), "3 questions")
    }

    func testSecurePromptCardsSayWhatTheyAskFor() {
        let sudo = SecureInputRequest(ref: ref, requestId: "s", kind: .sudo(command: "sudo ls"))
        let secret = SecureInputRequest(ref: ref, requestId: "k", kind: .secret(envVar: "TAVILY_API_KEY", prompt: ""))
        XCTAssertEqual(SecurePromptWords.title(sudo), "Sudo password required")
        XCTAssertEqual(SecurePromptWords.enter(sudo), "Enter password…")
        XCTAssertEqual(SecurePromptWords.title(secret), "Credential required")
        XCTAssertEqual(SecurePromptWords.enter(secret), "Enter credential…")
        XCTAssertEqual(SecurePromptWords.detail(secret), "TAVILY_API_KEY")
    }

    func testADiffSaysWhichFileItChangesAndWhichLinesItAddsOrRemoves() {
        let diff = "--- a/etc/config/wireless\n+++ b/etc/config/wireless\n@@ -1 +1 @@\n-\toption channel 'auto'\n+\toption channel '36'\n \toption band '5g'"
        XCTAssertEqual(DiffWords.label(diff), "Changes · etc/config/wireless")
        XCTAssertEqual(DiffWords.label("@@ -1 +1 @@\n-a\n+b"), "Changes")
        XCTAssertEqual(MarkdownBlock.splitLines(diff).map(DiffWords.change), [.context, .context, .context, .removed, .added, .context])
        XCTAssertTrue(DiffWords.isMeta("@@ -1 +1 @@"))
        XCTAssertEqual(DiffWords.path(of: "--- /dev/null\n+++ b/new.txt\t2026-12-11"), "new.txt")
    }

    // MARK: R6 to-dos, R10 processes, words

    func testToDosCountWhatIsDoneAndNameWhatIsInProgress() {
        let todos = [
            TodoItem(id: "1", content: "Read the log", status: "completed"),
            TodoItem(id: "2", content: "Survey channels", status: "completed"),
            TodoItem(id: "3", content: "Check the mesh", status: "in_progress"),
            TodoItem(id: "4", content: "Pin a channel", status: "pending"),
        ]
        let header = TodoWords.header(todos)
        XCTAssertEqual(header.title, "To-dos 2/4")
        XCTAssertEqual(header.current, "Check the mesh")
        XCTAssertNil(TodoWords.header([TodoItem(id: "1", content: "x", status: "pending")]).current)
    }

    func testTheProcessesRowSaysWhatRuns() {
        XCTAssertEqual(ProcessesWords.summary(processes: 1, agents: 0), "1 process running")
        XCTAssertEqual(ProcessesWords.summary(processes: 2, agents: 1), "2 processes · 1 agent running")
        XCTAssertNil(ProcessesWords.summary(processes: 0, agents: 0))
        XCTAssertEqual(ProcessesWords.shortName("/usr/sbin/tcpdump -i wlan1"), "tcpdump")
        XCTAssertEqual(ProcessesWords.lead(name: "tcpdump", seconds: 14.7), "tcpdump · 14s")
    }

    func testTheEmptyChatGreetsByTheHour() {
        XCTAssertEqual(ChatWords.greeting(hour: 8), "Good morning")
        XCTAssertEqual(ChatWords.greeting(hour: 14), "Good afternoon")
        XCTAssertEqual(ChatWords.greeting(hour: 21), "Good evening")
        XCTAssertEqual(ChatWords.greeting(hour: 2), "Good evening")
        XCTAssertEqual(ChatWords.placeholder, "Message Hermes")
        XCTAssertEqual(ChatWords.firstMessage(profile: "default"), "Your first message starts a chat on the “default” profile.")
    }

    // MARK: R12 notices, Stop

    func testReviewSummarySitsUnderReplyAndKeepsActions() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.notice(level: "review.summary", text: "💾 Saved: one: two"))
        guard case .notice(let note)? = state.entries.first else { return XCTFail("Missing summary") }
        XCTAssertEqual(note.kind, .reviewSummary)
        XCTAssertEqual(note.text, "Saved · one: two")
        let rows = ChatThreadLayout.rows([.entry(.message(reply("Done"))), .entry(.notice(note))], running: false)
        XCTAssertTrue(rows.first?.endsTurn == true)
        XCTAssertEqual(rows.last?.gap.points, 6)
    }

    func testANoticesLevelComesFromTheGatewaysWord() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.notice(level: "WARN", text: "Slow provider"))
        state.apply(.notice(level: "error", text: "Failed"))
        state.apply(.notice(level: "debug", text: "Hello"))
        let kinds = state.entries.compactMap { entry -> Notice.Kind? in
            if case .notice(let notice) = entry { return notice.kind }
            return nil
        }
        XCTAssertEqual(kinds, [.warning, .error, .info])
    }

    func testStoppingATurnLeavesAStoppedNoticeAndStopsItsCalls() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        state.apply(.toolStart(toolId: "c1", name: "terminal", context: nil, arguments: #"{"command": "sleep 9"}"#, preview: nil))
        state.abandonTurn(note: Notice.stoppedText, kind: .stopped)
        guard case .tool(let call) = state.entries.first, case .notice(let notice) = state.entries.last else {
            return XCTFail("expected the call then the notice")
        }
        XCTAssertEqual(call.callState, .stopped)
        XCTAssertEqual(notice.kind, .stopped)
        XCTAssertEqual(notice.text, "Stopped")
    }

    // MARK: R5 following and "New messages"

    func testRowsArrivingWhileScrolledUpTurnTheButtonIntoNewMessages() {
        var state = ChatScrollState()
        XCTAssertFalse(state.rowsAdded(), "a following chat has nothing unseen")
        XCTAssertFalse(state.unseenRows)

        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(300)
        state.scrollPhaseChanged(isUserScrolling: false)
        XCTAssertFalse(state.follows)
        XCTAssertTrue(state.rowsAdded())
        XCTAssertTrue(state.unseenRows)
        XCTAssertFalse(state.rowsAdded(), "already unseen")

        _ = state.scrollToBottomRequested()
        XCTAssertTrue(state.follows)
        XCTAssertFalse(state.unseenRows)

        // Scrolling back to the end by hand clears it too.
        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(300)
        _ = state.rowsAdded()
        state.updateBottomDistance(10)
        XCTAssertTrue(state.follows)
        XCTAssertFalse(state.unseenRows)
    }

    func testTheBounceAtTheEndDoesNotLetGo() {
        var state = ChatScrollState()
        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(-30)
        state.updateBottomDistance(0)
        XCTAssertTrue(state.follows)
        // Any real scroll back lets go.
        state.updateBottomDistance(6)
        XCTAssertFalse(state.follows)
    }
}

/// The chat surface's model actions against the recording client: the per-chat "Show reasoning"
/// (R14), an approval's pressed and failed states (R8), and a sudo sheet put away and brought back.
@MainActor
final class ChatSurfaceModelTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-chat-surface-tests-\(UUID().uuidString)"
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
    }

    private func open(_ sessionId: String) async -> SessionRef {
        let ref = SessionRef(gatewayId: "g1", sessionId: sessionId)
        model.openSession(gatewayId: "g1", sessionId: sessionId, profile: "default", title: nil)
        await eventually("\(sessionId) loaded") { model.sessions[ref]?.historyLoaded == true }
        return ref
    }

    /// The chat's ⋯ menu reads and sets the session's own flag, never the global setting.
    func testShowReasoningIsTheChatsOwnFlag() async throws {
        try await connect()
        let ref = await open("s1")
        await model.loadShowReasoning(ref)
        XCTAssertEqual(model.chatShowsReasoning[ref], true)
        await model.setShowReasoning(ref, shown: false)
        XCTAssertEqual(model.chatShowsReasoning[ref], false)
        XCTAssertEqual(fake.calls.filter { $0.lowercased().contains("reasoning") }, ["sessionShowReasoning", "setSessionShowReasoning false"],
                       "only the session's flag, never the global display.show_reasoning")

        fake.fail["setSessionShowReasoning"] = .Connection(message: "closed")
        await model.setShowReasoning(ref, shown: true)
        XCTAssertEqual(model.chatShowsReasoning[ref], false, "a refused change keeps what the chat had")
        XCTAssertNotNil(model.lastError)
    }

    /// A pressed approval shows its ring until the gateway confirms; a send that fails says so on
    /// the card and can be retried.
    func testAnApprovalAnswerIsSendingThenSettledOrFailed() async throws {
        try await connect()
        let ref = await open("s1")
        model.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "p1", executionGeneration: 1, command: "rm -rf build", description: "Clean", choices: ["once", "deny"], replayed: false
        ))))
        let request = try XCTUnwrap(model.sessions[ref]?.entries.compactMap { entry -> ApprovalRequest? in
            if case .approval(let approval) = entry { return approval }
            return nil
        }.first)

        fake.fail["respondApproval"] = .Connection(message: "closed")
        model.respondApproval(request, choice: "once")
        XCTAssertEqual(model.approvalAnswers[request.id], .sending("once"))
        await eventually("the failure is on the card") { model.approvalAnswers[request.id] == .failed("once") }
        XCTAssertNil(model.lastError, "said on the card, not in a banner")

        fake.fail["respondApproval"] = nil
        model.respondApproval(request, choice: "once")
        await eventually("settled") {
            model.sessions[ref]?.entries.contains { entry in
                if case .approval(let approval) = entry { return approval.resolution == "once" }
                return false
            } == true
        }
        XCTAssertNil(model.approvalAnswers[request.id])
    }

    /// A sudo sheet swiped away keeps the prompt waiting (its card and the pending bar), and
    /// "Enter password…" brings the sheet back.
    func testASudoSheetPutAwayKeepsItsPromptAndComesBack() async throws {
        try await connect()
        let ref = await open("s1")
        let tab = try XCTUnwrap(model.tabs.first { $0.ref == ref }).id
        model.showingChats([tab], onScreen: tab, window: "main")
        model.apply(.session(ref, .sudoRequested(prompt: SudoPrompt(requestId: "srq", command: "sudo ls", replayed: false))))
        let request = try XCTUnwrap(model.presentedSecureInput)

        model.hideSecureInput(request)
        XCTAssertNil(model.presentedSecureInput)
        XCTAssertEqual(model.sessionBox(for: ref)?.pendingSecureInputs.map(\.requestId), ["srq"], "its card stays")
        XCTAssertEqual(model.sessionBox(for: ref)?.hiddenSecureInputs, ["srq"])
        let prompts = ChatPendingPrompts.prompts(entries: [], secureInputs: model.sessionBox(for: ref)?.pendingSecureInputs ?? [])
        XCTAssertEqual(ChatPendingPrompts.toast(prompts, minimised: false).map { ChatPendingPrompts.title($0.toast.kind) },
                       "Password requested")

        model.showSecureInput(request)
        XCTAssertEqual(model.presentedSecureInput?.requestId, "srq")
        XCTAssertEqual(model.sessionBox(for: ref)?.hiddenSecureInputs, [])
    }
}
