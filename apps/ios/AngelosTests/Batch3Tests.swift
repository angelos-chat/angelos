import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 3: the main window's first size, messaging-platform conversations in the sidebar, and
/// what the agent runs (commands, code, output, background processes, subagents) in the chat.
final class WindowAndToolPresentationTests: XCTestCase {
    // MARK: Window

    /// Desktop's `windowSize('normal', workArea)` (`window-state.ts:121-141`): 88 % of the usable
    /// screen, at least 1280 × 820, at most 1760 × 1100, never larger than the screen.
    func testTheDefaultWindowFollowsDesktopsShareAndFitsSmallScreens() {
        // 13" MacBook Air at its default 1440 × 900 (menu bar and Dock take ~25 + ~0 pt).
        let air = MainWindowGeometry.defaultSize(visible: WindowSize(width: 1440, height: 875))
        XCTAssertEqual(air, WindowSize(width: 1280, height: 820))
        XCTAssertLessThanOrEqual(air.height + 52, 875, "title bar and toolbar included, it fits the screen")
        // An older 13" at 1280 × 800 with the Dock shown: the height gives way, never past the
        // screen once the title bar and toolbar (52 pt) are added.
        let small = MainWindowGeometry.defaultSize(visible: WindowSize(width: 1280, height: 720))
        XCTAssertEqual(small, WindowSize(width: 1280, height: 668))
        XCTAssertEqual(small.height + 52, 720)
        // A 27" 2560 × 1440: capped at desktop's ceiling.
        XCTAssertEqual(MainWindowGeometry.defaultSize(visible: WindowSize(width: 2560, height: 1415)), WindowSize(width: 1760, height: 1100))
        // Much larger than the old 820 × 520 minimum, which stays the resize floor.
        XCTAssertGreaterThan(air.width, MainWindowGeometry.minimum.width)
        XCTAssertEqual(MainWindowGeometry.defaultSize(visible: nil), MainWindowGeometry.fallback)
    }

    func testWindowMinimumFitsEverySingleStageConfigurationWithoutSqueezingColumns() {
        let minWidth = MainWindowGeometry.minimum.width
        // At 820 pt minimum width: sidebar + single pane fits, split detail alone fits, and
        // single pane + inspector fits (with buffer).
        XCTAssertGreaterThanOrEqual(minWidth, MainWindowLayout.sidebarThreshold(hasSplit: false))
        XCTAssertGreaterThanOrEqual(minWidth, MainWindowGeometry.splitDetailMinWidth + MainWindowGeometry.collapseBuffer)
        XCTAssertGreaterThanOrEqual(minWidth, MainWindowLayout.railThreshold(hasSplit: false, sidebarVisible: false))
        // 1280 default fits single-pane and split-pane ideals when sidebar + rail are open.
        let idealTotalSingle = MainWindowGeometry.sidebarIdealWidth
            + MainWindowGeometry.singlePaneDetailIdealWidth
            + MainWindowGeometry.inspectorIdealWidth
        let idealTotalSplit = MainWindowGeometry.sidebarIdealWidth
            + MainWindowGeometry.splitDetailIdealWidth
            + MainWindowGeometry.inspectorIdealWidth
        XCTAssertLessThanOrEqual(idealTotalSingle, MainWindowGeometry.fallback.width)
        XCTAssertLessThanOrEqual(idealTotalSplit, MainWindowGeometry.fallback.width)
    }

    func testColumnLayoutSuppressesRailBeforeCollapsingSidebarAndRestoresOnWiden() {
        // Non-positive width during initial measure keeps state intact.
        let initial = MainWindowLayout.resolve(windowWidth: 0, hasSplit: false, sidebarVisible: true, sidebarAutoCollapsed: false)
        XCTAssertFalse(initial.suppressesRail)
        XCTAssertTrue(initial.sidebarVisible)

        // Single pane: thresholds are 870 (rail+sidebar+detail) and 610 (sidebar+detail).
        let singleWide = MainWindowLayout.resolve(windowWidth: 900, hasSplit: false, sidebarVisible: true, sidebarAutoCollapsed: false)
        XCTAssertFalse(singleWide.suppressesRail)
        XCTAssertTrue(singleWide.sidebarVisible)
        XCTAssertEqual(singleWide.detailMinWidth, MainWindowGeometry.singlePaneDetailMinWidth)

        let singleSuppressesRailFirst = MainWindowLayout.resolve(windowWidth: 820, hasSplit: false, sidebarVisible: true, sidebarAutoCollapsed: false)
        XCTAssertTrue(singleSuppressesRailFirst.suppressesRail)
        XCTAssertTrue(singleSuppressesRailFirst.sidebarVisible, "sidebar stays visible at 820 while rail yields first")
        XCTAssertFalse(singleSuppressesRailFirst.sidebarAutoCollapsed)

        // Split pane: thresholds are 1120 (rail+sidebar+split), 860 (sidebar+split), 890 (split+rail).
        let splitWide = MainWindowLayout.resolve(windowWidth: 1140, hasSplit: true, sidebarVisible: true, sidebarAutoCollapsed: false)
        XCTAssertFalse(splitWide.suppressesRail)
        XCTAssertTrue(splitWide.sidebarVisible)
        XCTAssertEqual(splitWide.detailMinWidth, MainWindowGeometry.splitDetailMinWidth)

        let splitSuppressesRailFirst = MainWindowLayout.resolve(windowWidth: 1000, hasSplit: true, sidebarVisible: true, sidebarAutoCollapsed: false)
        XCTAssertTrue(splitSuppressesRailFirst.suppressesRail)
        XCTAssertTrue(splitSuppressesRailFirst.sidebarVisible, "between 860 and 1120, rail yields before sidebar")

        let splitCollapsesSidebar = MainWindowLayout.resolve(windowWidth: 820, hasSplit: true, sidebarVisible: true, sidebarAutoCollapsed: false)
        XCTAssertTrue(splitCollapsesSidebar.suppressesRail)
        XCTAssertFalse(splitCollapsesSidebar.sidebarVisible, "below 860 with split open, sidebar collapses")
        XCTAssertTrue(splitCollapsesSidebar.sidebarAutoCollapsed)
        XCTAssertTrue(MainWindowLayout.shouldCloseSplitToShowSidebar(windowWidth: 820, hasSplit: true))

        // Widening to 950 re-expands only an auto-collapsed sidebar while keeping rail suppressed until 1120.
        let widenedPartway = MainWindowLayout.resolve(
            windowWidth: 950,
            hasSplit: true,
            sidebarVisible: splitCollapsesSidebar.sidebarVisible,
            sidebarAutoCollapsed: splitCollapsesSidebar.sidebarAutoCollapsed
        )
        XCTAssertTrue(widenedPartway.sidebarVisible)
        XCTAssertFalse(widenedPartway.sidebarAutoCollapsed)
        XCTAssertTrue(widenedPartway.suppressesRail)

        // A user-hidden sidebar allows rail alongside split at 950 and stays closed on widen.
        let userHiddenSidebar = MainWindowLayout.resolve(windowWidth: 950, hasSplit: true, sidebarVisible: false, sidebarAutoCollapsed: false)
        XCTAssertFalse(userHiddenSidebar.sidebarVisible)
        XCTAssertFalse(userHiddenSidebar.suppressesRail)
        XCTAssertFalse(MainWindowLayout.resolve(windowWidth: 1200, hasSplit: true, sidebarVisible: false, sidebarAutoCollapsed: false).sidebarVisible)
    }

    // MARK: Tool cards

    private func tool(_ name: String, args: String, output: String?, status: ToolCall.Status = .completed, context: String? = nil) -> ToolCall {
        var t = ToolCall(id: "tool-\(UUID().uuidString)", toolId: "c1", name: name, arguments: args)
        t.output = output
        t.status = status
        t.context = context
        return t
    }

    /// A generic tool's card names what it was given in words, never as escaped JSON: a clarify
    /// call showed `{"questions":[{"choices":[…` in the chat.
    func testAToolsArgumentsReadAsWordsNotJSON() {
        let clarify = tool("clarify", args: #"{"questions":[{"choices":["Delete it","Keep it"],"question":"What should happen to the phone copy?"}]}"#, output: nil)
        XCTAssertEqual(ToolPresentation.argumentPreview(for: clarify), "What should happen to the phone copy?")
        let single = tool("clarify", args: #"{"question":"Which one?","choices":["a","b"]}"#, output: nil)
        XCTAssertEqual(ToolPresentation.argumentPreview(for: single), "Which one?")
        // Values in the order they were sent; objects and lists are left out.
        let vision = tool("vision_analyze", args: #"{"image_url":"/tmp/shot.png","question":"What is on screen?\nBe brief.","detail":{"x":1},"max":3,"fast":true}"#, output: nil)
        XCTAssertEqual(ToolPresentation.argumentPreview(for: vision), "/tmp/shot.png · What is on screen? · 3 · true")
        // A flag stays a flag and a number a number, 0 and 1 included.
        let flags = tool("search_files", args: #"{"pattern":"TODO","limit":1,"offset":0,"regex":false,"hidden":true}"#, output: nil)
        XCTAssertEqual(ToolPresentation.argumentPreview(for: flags), "TODO · 1 · 0 · false · true")
        XCTAssertNil(ToolPresentation.argumentPreview(for: tool("todo", args: "{}", output: nil)))
        XCTAssertEqual(ToolPresentation.argumentPreview(for: tool("odd", args: "not\njson", output: nil)), "not json")
        let long = tool("write", args: "{\"text\":\"\(String(repeating: "a", count: 300))\"}", output: nil)
        XCTAssertEqual(ToolPresentation.argumentPreview(for: long)?.count, 160)
        // The gateway's own preview of a call can be the arguments' JSON: it reads as words too.
        var skill = tool("skill_view", args: #"{"name":"igal-android-app"}"#, output: nil)
        skill.preview = #"{"name":"igal-android-app"}"#
        XCTAssertEqual(ToolPresentation.preview(for: skill), "igal-android-app")
        skill.summary = "Read the skill"
        XCTAssertEqual(ToolPresentation.preview(for: skill), "Read the skill")
    }

    func testACommandShowsWhatRanItsOutputAndExitCode() {
        let ran = ToolPresentation(tool("terminal", args: #"{"command": "ls -la /srv/app", "timeout": 30}"#,
                                        output: #"{"output": "total 8\na.txt", "exit_code": 0, "error": null}"#))
        XCTAssertEqual(ran.kind, .shell)
        XCTAssertEqual(ran.title, "Ran a command")
        XCTAssertEqual(ran.command, "ls -la /srv/app")
        XCTAssertEqual(ran.output, "total 8\na.txt")
        XCTAssertEqual(ran.exitCode, 0)
        XCTAssertNil(ran.errorText)
        XCTAssertNil(ran.backgroundProcessId)

        // grep finding nothing exits 1 with output: not an error (desktop `index.ts:688-697`).
        let grep = ToolPresentation(tool("terminal", args: #"{"command": "grep x f"}"#, output: #"{"output": "f: no match", "exit_code": 1}"#))
        XCTAssertEqual(grep.exitCode, 1)
        XCTAssertNil(grep.errorText)
        let failed = ToolPresentation(tool("terminal", args: #"{"command": "false"}"#, output: #"{"output": "", "exit_code": 2, "error": null}"#))
        XCTAssertEqual(failed.errorText, "Exited with code 2.")
        let refused = ToolPresentation(tool("terminal", args: #"{"command": "rm -rf /"}"#, output: #"{"output": "", "exit_code": -1, "error": "Command denied"}"#))
        XCTAssertEqual(refused.errorText, "Command denied")
        // A boolean is never an exit code.
        XCTAssertNil(ToolPresentation(tool("terminal", args: "{}", output: #"{"output": "x", "exit_code": true}"#)).exitCode)

        // Running: the command is known from tool.start, before any output.
        let running = ToolPresentation(tool("terminal", args: #"{"command": "npm test"}"#, output: nil, status: .running))
        XCTAssertEqual(running.title, "Running a command…")
        XCTAssertEqual(running.command, "npm test")
        XCTAssertNil(running.output)
        // History over the socket: no arguments kept for an old row, the context still names it.
        XCTAssertEqual(ToolPresentation(tool("terminal", args: "{}", output: nil, context: "make build")).command, "make build")
    }

    func testCodeAndBackgroundProcessesAreRecognised() {
        let code = ToolPresentation(tool("execute_code", args: #"{"code": "print(1+1)"}"#, output: #"{"stdout": "2\n", "stderr": "warn"}"#))
        XCTAssertEqual(code.kind, .code)
        XCTAssertEqual(code.title, "Ran code")
        XCTAssertEqual(code.command, "print(1+1)")
        XCTAssertEqual(code.codeLanguage, "python")
        XCTAssertEqual(code.output, "2\n")
        XCTAssertEqual(code.stderr, "warn")

        let spawned = ToolPresentation(tool("terminal", args: #"{"command": "npm run dev", "background": true}"#,
                                            output: #"{"output": "Background process started", "session_id": "proc_42", "pid": 7, "exit_code": 0}"#))
        XCTAssertEqual(spawned.backgroundProcessId, "proc_42")
        XCTAssertEqual(spawned.title, "Started a background command")
        let yielded = ToolPresentation(tool("terminal", args: #"{"command": "make all"}"#,
                                            output: #"{"output": "…", "status": "yielded_to_background", "session_id": "proc_7", "exit_code": null}"#))
        XCTAssertEqual(yielded.backgroundProcessId, "proc_7")
        XCTAssertNil(ToolPresentation(tool("process_manage", args: #"{"session_id": "proc_42"}"#, output: #"{"session_id": "proc_42"}"#)).backgroundProcessId)

        let generic = ToolPresentation(tool("web_search", args: #"{"query": "swift"}"#, output: #"{"data": {"web": []}}"#))
        XCTAssertEqual(generic.kind, .generic)
        XCTAssertTrue(generic.output?.contains("\"web\"") == true, "a generic result is shown pretty-printed")
    }

    func testALongOutputShowsItsTailAndCopyKeepsAll() {
        let body = (1...20_000).map { "line \($0)" }.joined(separator: "\n")
        let json = String(data: try! JSONSerialization.data(withJSONObject: ["output": body, "exit_code": 0]), encoding: .utf8)!
        let view = ToolPresentation(tool("terminal", args: #"{"command": "seq"}"#, output: json))
        XCTAssertEqual(view.output?.count, ToolPresentation.maxOutputCharacters)
        XCTAssertTrue(view.output?.hasSuffix("line 20000") == true, "the tail is what shows")
        XCTAssertEqual(Int(view.omittedCharacters), body.count - ToolPresentation.maxOutputCharacters)
        XCTAssertEqual(view.fullOutput, body)
    }

    /// Review P1: output blocks scroll vertically too inside their height bound (a horizontal-only
    /// scroll view clipped everything past ~14 lines). The view reads this layout; the scroll view
    /// itself is macOS-unverified.
    func testOutputBlocksScrollBothWaysWithinTheirBound() {
        XCTAssertTrue(OutputBlockLayout.scrollsVertically)
        XCTAssertTrue(OutputBlockLayout.scrollsHorizontally)
        XCTAssertEqual(OutputBlockLayout.maxHeight, 280)
    }

    /// Review P3: stderr is bounded like the output, and Copy keeps all of it.
    func testALongStderrShowsItsTailAndCopyKeepsAll() {
        let noise = String(repeating: "warning: deprecated\n", count: 5_000)
        let json = String(data: try! JSONSerialization.data(withJSONObject: ["stdout": "ok", "stderr": noise]), encoding: .utf8)!
        let view = ToolPresentation(tool("execute_code", args: #"{"code": "run()"}"#, output: json))
        XCTAssertEqual(view.stderr?.count, ToolPresentation.maxOutputCharacters)
        XCTAssertEqual(view.fullStderr, noise)
    }

    // MARK: Transcript

    private func row(_ role: String, _ text: String, tool: String? = nil, id: String? = nil, args: String? = nil,
                     context: String? = nil, diff: String? = nil) -> TranscriptMessage {
        TranscriptMessage(role: role, text: text, reasoning: nil, toolName: tool, toolCallId: id, toolArgs: args, timestamp: 1000,
                          rowId: nil, displayKind: nil, toolContext: context, inlineDiff: diff)
    }

    func testHistoryToolRowsKeepTheirCommandAndSayWhenTheGatewayKeptNoOutput() {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let entries = SessionState.entries(from: [
            row("user", "build it"),
            row("tool", "", tool: "terminal", id: "c1", args: #"{"command": "make"}"#, context: "make"),
            row("tool", #"{"success": true}"#, tool: "patch", id: "c2", diff: "-a\n+b"),
            row("tool", #"{"output": "ok", "exit_code": 0}"#, tool: "terminal", id: "c1"),
        ], ref: ref)
        let tools = entries.compactMap { entry -> ToolCall? in if case .tool(let t) = entry { t } else { nil } }
        XCTAssertEqual(tools.count, 3)
        XCTAssertTrue(tools[0].resultNotStored)
        XCTAssertNil(tools[0].output)
        XCTAssertEqual(tools[0].context, "make")
        XCTAssertEqual(ToolPresentation(tools[0]).command, "make")
        XCTAssertEqual(tools[1].inlineDiff, "-a\n+b")
        XCTAssertFalse(tools[1].resultNotStored)
        XCTAssertEqual(ToolPresentation(tools[2]).output, "ok")
        XCTAssertEqual(Set(entries.map(\.id)).count, entries.count, "a repeated call id still gives every card its own id")
    }

    func testACronDeliveryInTheHistoryShowsAsAReport() {
        let entries = SessionState.entries(from: [
            row("user", "[Cron delivery: Signup watch]\n**Approve:**\n- 9318"),
            row("user", "hello"),
        ], ref: SessionRef(gatewayId: "g1", sessionId: "s1"))
        let messages = entries.compactMap { entry -> ChatMessage? in if case .message(let m) = entry { m } else { nil } }
        XCTAssertEqual(messages.map(\.role), [.assistant, .user])
        XCTAssertEqual(messages[0].text, "**Approve:**\n- 9318")
        XCTAssertEqual(messages[0].cronJob, "Signup watch")
        XCTAssertNil(messages[1].cronJob)
    }

    func testAGatewayNoticeShowsAsANoticeNotTheOwnersTurn() {
        let text = "[IMPORTANT: Background process p1 completed normally (exit code 0).\nCommand: make\nOutput:\n]\n\n"
            + "[INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user.]"
        let entries = SessionState.entries(from: [row("user", text)], ref: SessionRef(gatewayId: "g1", sessionId: "s1"))
        guard case .notice(let notice)? = entries.first, entries.count == 1 else { return XCTFail("\(entries)") }
        XCTAssertEqual(notice.text, "Background process p1 completed normally (exit code 0)")
        XCTAssertEqual(notice.details, "Command: make")

        var failed = row("assistant", "Your request was not processed.")
        failed.displayKind = "failed_turn"
        let failedEntries = SessionState.entries(from: [failed], ref: SessionRef(gatewayId: "g1", sessionId: "s1"))
        guard case .notice(let failure)? = failedEntries.first else { return XCTFail("\(failedEntries)") }
        XCTAssertEqual(failure.text, "Your request was not processed")
        XCTAssertNil(failure.details)
    }

    func testAToolCallIdReusedInALaterTurnGetsItsOwnCard() {
        var state = SessionState(ref: SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default")
        state.apply(.toolStart(toolId: "c1", name: "terminal", context: "ls", arguments: #"{"command": "ls"}"#, preview: nil))
        state.apply(.toolStart(toolId: "c1", name: "terminal", context: "ls", arguments: #"{"command": "ls"}"#, preview: nil))
        state.apply(.toolComplete(toolId: "c1", name: "terminal", output: #"{"output": "a"}"#, summary: nil, inlineDiff: nil, durationS: 0.2, todos: nil))
        state.apply(.toolStart(toolId: "c1", name: "terminal", context: "pwd", arguments: #"{"command": "pwd"}"#, preview: nil))
        state.apply(.toolComplete(toolId: "c1", name: "terminal", output: #"{"output": "/srv"}"#, summary: nil, inlineDiff: nil, durationS: 0.1, todos: nil))
        let tools = state.entries.compactMap { entry -> ToolCall? in if case .tool(let t) = entry { t } else { nil } }
        XCTAssertEqual(tools.map { ToolPresentation($0).command }, ["ls", "pwd"], "a replayed start of a running call is ignored")
        XCTAssertEqual(tools.map { ToolPresentation($0).output }, ["a", "/srv"])
        XCTAssertEqual(Set(tools.map(\.id)).count, 2)
    }

    func testConsecutiveToolCallsAreGroupedPreservingOrderAndStableGroupId() {
        var t1 = tool("terminal", args: #"{"command": "ls"}"#, output: #"{"output": "a", "exit_code": 0}"#)
        t1.reportedDuration = 0.4
        var t2 = tool("execute_code", args: #"{"code": "print(1)"}"#, output: #"{"stdout": "1"}"#)
        t2.reportedDuration = 0.6
        let t3 = tool("web_search", args: #"{"query": "hermes"}"#, output: nil, status: .running)
        var t4 = tool("terminal", args: #"{"command": "pwd"}"#, output: nil, status: .interrupted)
        t4.reportedDuration = 0.2
        var t5 = tool("terminal", args: #"{"command": "whoami"}"#, output: nil)
        t5.resultNotStored = true
        t5.reportedDuration = 1.0

        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let userMsg = TimelineEntry.message(ChatMessage(role: .user, text: "run commands"))
        let approval = TimelineEntry.approval(ApprovalRequest(
            ref: ref, promptId: "p1", command: "echo ok", description: "Echo", choices: ["once", "deny"]
        ))
        let assistantMsg = TimelineEntry.message(ChatMessage(role: .assistant, text: "all done"))

        // Growing a contiguous tool run preserves the group's id.
        let oneToolItems = TimelineEntry.grouped([userMsg, .tool(t1)])
        XCTAssertEqual(oneToolItems.count, 2)
        guard case .toolGroup(let initialGroup) = oneToolItems[1] else {
            return XCTFail("expected tool group")
        }
        XCTAssertEqual(initialGroup.id, "tool-group-\(t1.id)")
        XCTAssertEqual(initialGroup.count, 1)
        XCTAssertEqual(initialGroup.latest, t1)
        XCTAssertFalse(initialGroup.isRunning)
        XCTAssertFalse(initialGroup.isInterrupted)
        XCTAssertEqual(initialGroup.totalDuration ?? -1, 0.4, accuracy: 0.001)

        let threeToolItems = TimelineEntry.grouped([userMsg, .tool(t1), .tool(t2), .tool(t3)])
        XCTAssertEqual(threeToolItems.count, 2)
        guard case .toolGroup(let runningGroup) = threeToolItems[1] else {
            return XCTFail("expected running tool group")
        }
        XCTAssertEqual(runningGroup.id, initialGroup.id, "group id remains anchored to the first tool")
        XCTAssertEqual(runningGroup.count, 3)
        XCTAssertEqual(runningGroup.latest, t3)
        XCTAssertTrue(runningGroup.isRunning)
        XCTAssertFalse(runningGroup.isInterrupted)
        XCTAssertNil(runningGroup.totalDuration, "running group has no final total duration yet")

        // Non-tool entries split tool runs while keeping exact order.
        var t3Done = t3
        t3Done.status = .completed
        t3Done.reportedDuration = 0.5
        let mixedItems = TimelineEntry.grouped([
            userMsg,
            .tool(t1),
            .tool(t2),
            approval,
            .tool(t3Done),
            .tool(t4),
            assistantMsg,
            .tool(t5),
        ])
        XCTAssertEqual(mixedItems.count, 6)
        XCTAssertEqual(mixedItems[0], .entry(userMsg))
        XCTAssertEqual(mixedItems[2], .entry(approval))
        XCTAssertEqual(mixedItems[4], .entry(assistantMsg))

        guard case .toolGroup(let firstRun) = mixedItems[1],
              case .toolGroup(let secondRun) = mixedItems[3],
              case .toolGroup(let historyOnlyRun) = mixedItems[5]
        else {
            return XCTFail("expected grouped tools in positions 1, 3, and 5")
        }
        XCTAssertEqual(firstRun.tools, [t1, t2])
        XCTAssertEqual(firstRun.latest, t2)
        XCTAssertFalse(firstRun.isRunning)
        XCTAssertFalse(firstRun.isInterrupted)
        XCTAssertEqual(firstRun.totalDuration ?? -1, 1.0, accuracy: 0.001)

        XCTAssertEqual(secondRun.tools, [t3Done, t4])
        XCTAssertEqual(secondRun.latest, t4)
        XCTAssertFalse(secondRun.isRunning)
        XCTAssertTrue(secondRun.isInterrupted)
        XCTAssertEqual(secondRun.totalDuration ?? -1, 0.7, accuracy: 0.001)

        XCTAssertEqual(historyOnlyRun.tools, [t5])
        XCTAssertNil(historyOnlyRun.totalDuration, "resultNotStored calls do not report a duration")
    }

    // MARK: Messaging sections

    private func summary(_ id: String, source: String?, updated: UInt64, profile: String = "default") -> SessionSummary {
        SessionSummary(sessionId: id, profile: profile, title: id.uppercased(), updatedAt: updated, startedAt: 1, messageCount: 2,
                       running: false, preview: "last words", model: nil, source: source)
    }

    func testCronRunsAreSeparateFromConversationsAcrossProfiles() {
        let groups = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [
                summary("chat", source: nil, updated: 500),
                summary("cron-old", source: "cron", updated: 100),
                summary("terminal", source: "cli", updated: 400),
            ], error: nil),
            ProfileSessions(profile: FakeGatewayClient.profile("work"), sessions: [
                summary("cron-new", source: " CRON\n", updated: 300, profile: "work"),
                summary("named-cron", source: "desktop", updated: 200, profile: "work"),
            ], error: nil),
        ]
        XCTAssertEqual(groups.flatMap(\.conversationSessions).map(\.sessionId), ["chat", "terminal", "named-cron"])
        let cron = CronSessionRow.rows(groups)
        XCTAssertEqual(cron.map(\.id), ["cron-new", "cron-old"])
        XCTAssertEqual(cron.map(\.profile), ["work", "default"])
        XCTAssertTrue(CronSessionRow.rows([]).isEmpty)
        XCTAssertEqual(Set(cron.map(\.id)).intersection(groups.flatMap(\.conversationSessions).map(\.sessionId)), [])
    }

    func testMessagingConversationsGroupByPlatformWithDesktopsLabelsNewestFirst() {
        let groups = [
            ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil,
                            messaging: [summary("tg1", source: "telegram", updated: 100), summary("dc1", source: "discord", updated: 300),
                                        summary("tg2", source: " Telegram", updated: 200), summary("odd", source: "gui", updated: 999)],
                            messagingError: nil),
            ProfileSessions(profile: FakeGatewayClient.profile("work"), sessions: [], error: nil,
                            messaging: [summary("wa1", source: "whatsapp", updated: 50, profile: "work"),
                                        summary("im1", source: "bluebubbles", updated: 10, profile: "work")],
                            messagingError: nil),
        ]
        let sections = MessagingSection.sections(groups)
        XCTAssertEqual(sections.map(\.label), ["Discord", "Telegram", "WhatsApp", "iMessage"], "newest platform first; a non-platform row is left out")
        XCTAssertEqual(sections[1].rows.map(\.id), ["tg2", "tg1"], "rows newest first within a platform")
        XCTAssertEqual(sections[2].rows.first?.profile, "work")
    }

    /// Cron Jobs lists one row per job (newest run first), each run named by when it ran.
    func testCronRunsGroupByJobNewestJobFirst() {
        func run(_ id: String, _ title: String, _ at: UInt64) -> CronSessionRow {
            CronSessionRow(profile: "default", session: SessionSummary(
                sessionId: id, profile: "default", title: title, updatedAt: at, startedAt: at, messageCount: 1,
                running: false, preview: nil, model: nil, source: "cron"))
        }
        let rows = [run("c", "Price watch · Nov 11 20:10", 30), run("b", "Backup · Nov 11 20:05", 20),
                    run("a", "Price watch · Nov 11 20:00", 10), run("d", "cron j9", 5)]
        let groups = CronJobGroup.groups(rows)
        XCTAssertEqual(groups.map(\.name), ["Price watch", "Backup", "cron j9"])
        XCTAssertEqual(groups[0].runs.map(\.id), ["c", "a"])
        XCTAssertEqual(CronJobGroup.split("Price watch · Nov 11 20:10").when, "Nov 11 20:10")
        XCTAssertEqual(CronJobGroup.split("A · B · Nov 11 20:10").job, "A · B", "only the last part is the time")
        XCTAssertNil(CronJobGroup.split("Plain · title").when, "a title without a time is its own job")
    }

    func testTelegramConversationsSplitBotDMsGroupsAndTopicsShowingFullSessionHistory() {
        let dmSession1 = SessionSummary(
            sessionId: "tg-dm-1", profile: "default", title: "DM Old", updatedAt: 100, startedAt: 90,
            messageCount: 5, running: false, preview: "old dm", model: nil, source: "telegram",
            chatId: "111", chatType: "dm", chatName: "Alice", threadId: nil, threadName: nil
        )
        let dmSession2 = SessionSummary(
            sessionId: "tg-dm-2", profile: "default", title: "DM New", updatedAt: 200, startedAt: 190,
            messageCount: 3, running: false, preview: "new dm", model: nil, source: "telegram",
            chatId: "111", chatType: "dm", chatName: "Alice", threadId: nil, threadName: nil
        )
        let groupSession1 = SessionSummary(
            sessionId: "tg-grp-1", profile: "default", title: "Group Session 1", updatedAt: 150, startedAt: 140,
            messageCount: 10, running: false, preview: "grp 1", model: nil, source: "telegram",
            chatId: "-1001", chatType: "group", chatName: "Hermes Dev", threadId: nil, threadName: nil
        )
        let groupSession2 = SessionSummary(
            sessionId: "tg-grp-2", profile: "default", title: "Group Session 2", updatedAt: 250, startedAt: 240,
            messageCount: 8, running: false, preview: "grp 2", model: nil, source: "telegram",
            chatId: "-1001", chatType: "group", chatName: "Hermes Dev", threadId: nil, threadName: nil
        )
        let topicGeneral1 = SessionSummary(
            sessionId: "tg-forum-gen-1", profile: "default", title: "General 1", updatedAt: 120, startedAt: 110,
            messageCount: 4, running: false, preview: "gen 1", model: nil, source: "telegram",
            chatId: "-1002", chatType: "supergroup", chatName: "Hermes Community", threadId: "1", threadName: "General"
        )
        let topicSupport1 = SessionSummary(
            sessionId: "tg-forum-sup-1", profile: "default", title: "Support Old", updatedAt: 130, startedAt: 125,
            messageCount: 6, running: false, preview: "sup 1", model: nil, source: "telegram",
            chatId: "-1002", chatType: "supergroup", chatName: "Hermes Community", threadId: "42", threadName: "Support"
        )
        let topicSupport2 = SessionSummary(
            sessionId: "tg-forum-sup-2", profile: "default", title: "Support New", updatedAt: 300, startedAt: 290,
            messageCount: 2, running: false, preview: "sup 2", model: nil, source: "telegram",
            chatId: "-1002", chatType: "supergroup", chatName: "Hermes Community", threadId: "42", threadName: "Support"
        )

        let groups = [
            ProfileSessions(
                profile: FakeGatewayClient.profile("default"),
                sessions: [],
                error: nil,
                messaging: [dmSession1, dmSession2, groupSession1, groupSession2, topicGeneral1, topicSupport1, topicSupport2],
                messagingError: nil
            )
        ]

        let sections = MessagingSection.sections(groups)
        XCTAssertEqual(sections.count, 1)
        let telegram = sections[0]
        XCTAssertEqual(telegram.source, "telegram")
        XCTAssertEqual(telegram.label, "Telegram")
        XCTAssertEqual(telegram.rows.count, 7)

        // 3 conversation groups: Forum Group (newest activity at 300), Regular Group (250), Bot DM (200)
        XCTAssertEqual(telegram.conversations.count, 3)

        // 1. Forum Group
        let forumGroup = telegram.conversations[0]
        XCTAssertEqual(forumGroup.title, "Hermes Community")
        XCTAssertEqual(forumGroup.kind, .forumGroup)
        XCTAssertEqual(forumGroup.rows.map(\.id), ["tg-forum-sup-2", "tg-forum-sup-1", "tg-forum-gen-1"])
        XCTAssertEqual(forumGroup.topics.count, 2)

        // Topics inside Forum Group
        let supportTopic = forumGroup.topics[0]
        XCTAssertEqual(supportTopic.title, "Support")
        XCTAssertEqual(supportTopic.id, "42")
        XCTAssertEqual(supportTopic.rows.map(\.id), ["tg-forum-sup-2", "tg-forum-sup-1"], "full session history inside topic")

        let generalTopic = forumGroup.topics[1]
        XCTAssertEqual(generalTopic.title, "General")
        XCTAssertEqual(generalTopic.id, "1")
        XCTAssertEqual(generalTopic.rows.map(\.id), ["tg-forum-gen-1"])

        // 2. Regular Group without topics
        let devGroup = telegram.conversations[1]
        XCTAssertEqual(devGroup.title, "Hermes Dev")
        XCTAssertEqual(devGroup.kind, .group)
        XCTAssertEqual(devGroup.rows.map(\.id), ["tg-grp-2", "tg-grp-1"], "full session history inside group")
        XCTAssertTrue(devGroup.topics.isEmpty)

        // 3. Bot DM
        let dm = telegram.conversations[2]
        XCTAssertEqual(dm.title, "Alice")
        XCTAssertEqual(dm.kind, .direct)
        XCTAssertEqual(dm.rows.map(\.id), ["tg-dm-2", "tg-dm-1"], "full session history inside bot DM")
        XCTAssertTrue(dm.topics.isEmpty)
    }
}

/// The model's side of batch 3, through the recording client double.
@MainActor
final class Batch3ModelTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch3-tests-\(UUID().uuidString)"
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

    func testAMessagingConversationIsListedByPlatformAndOpensWithItsHistory() async throws {
        let telegram = SessionSummary(sessionId: "tg1", profile: "default", title: nil, updatedAt: 2000, startedAt: 1000, messageCount: 4,
                                      running: false, preview: "sent from my phone", model: "claude-fable-5-2", source: "telegram")
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [FakeGatewayClient.summary("app")],
                                                  error: nil, messaging: [telegram], messagingError: nil)]
        fake.resumeText = "hello from Telegram"
        try await connect()
        let sections = model.messagingSections(gatewayId: "g1")
        XCTAssertEqual(sections.map(\.label), ["Telegram"])
        XCTAssertEqual(model.sidebar["g1"]?.first?.sessions.map(\.sessionId), ["app"], "the platform's rows are not among the profile's own")

        let ref = await open("tg1")
        XCTAssertEqual(fake.calls("resumeSession"), ["resumeSession g1 tg1"], "an ordinary resume, with its history")
        let texts = model.sessions[ref]?.entries.compactMap { entry -> String? in if case .message(let m) = entry { m.text } else { nil } }
        XCTAssertEqual(texts, ["hello from Telegram"])
        XCTAssertEqual(model.sessions[ref]?.info.model, "claude-fable-5-2",
                       "the snapshot of a messaging chat names no model; the sidebar row does")
        XCTAssertEqual(model.messagingPlatform(for: ref), "Telegram")
        XCTAssertNil(model.messagingPlatform(for: SessionRef(gatewayId: "g1", sessionId: "app")))
    }

    func testAnOpenMessagingConversationReloadsWhenItsChatMovesOnButNotMidTurn() async throws {
        func listing(updated: UInt64, count: UInt32) -> [ProfileSessions] {
            let telegram = SessionSummary(sessionId: "tg1", profile: "default", title: nil, updatedAt: updated, startedAt: 1000,
                                          messageCount: count, running: false, preview: nil, model: nil, source: "telegram")
            return [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [FakeGatewayClient.summary("app")],
                                    error: nil, messaging: [telegram], messagingError: nil)]
        }
        func texts(_ ref: SessionRef) -> [String] {
            model.sessions[ref]?.entries.compactMap { entry -> String? in if case .message(let m) = entry { m.text } else { nil } } ?? []
        }
        fake.sidebarRows["g1"] = listing(updated: 2000, count: 4)
        try await connect()
        let ref = await open("tg1")
        _ = await open("app")
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertEqual(fake.calls("resumeSession g1 tg1").count, 1, "nothing moved in the chat: no reload")

        fake.sidebarRows["g1"] = listing(updated: 2100, count: 6)
        fake.resumeText = "a reply sent in Telegram"
        await model.refreshSidebar(gatewayId: "g1")
        await eventually("tg1 reloaded") { texts(ref) == ["a reply sent in Telegram"] }
        await eventually("new messages in a chat not on screen are unread") { model.sessions[ref]?.unread == true }
        XCTAssertEqual(fake.calls("resumeSession g1 tg1").count, 2)

        // A turn streaming here is not replaced; the refresh after it ends reloads the chat.
        model.apply(.session(ref, .messageStart(turnId: nil)))
        fake.sidebarRows["g1"] = listing(updated: 2200, count: 8)
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertEqual(fake.calls("resumeSession g1 tg1").count, 2, "mid-turn: left alone")
        model.apply(.session(ref, .messageComplete(text: "done", status: "complete", reasoning: nil, error: nil)))
        await eventually("tg1 reloaded after its turn") { fake.calls("resumeSession g1 tg1").count == 3 }

        // A closed chat is forgotten: reopening it starts from what the sidebar says then.
        model.closeTab(try XCTUnwrap(model.tabs.first { $0.ref == ref }).id)
        XCTAssertNil(model.messagingSeen[ref])
    }

    func testBackgroundProcessesAndSubagentsShowWhileTheyRunAndAreReadAgainWhenTheyMayHaveChanged() async throws {
        try await connect()
        fake.processes["s1"] = [FakeGatewayClient.process("p1"), FakeGatewayClient.process("old", running: false)]
        let ref = await open("s1")
        await eventually("read when the session opened") { !model.backgroundActivity(ref).isEmpty }
        XCTAssertEqual(model.backgroundActivity(ref).summary, "1 process running", "README: the processes row's words")
        XCTAssertEqual(model.backgroundActivity(ref).lead().map { $0.hasPrefix("npm") }, true)
        XCTAssertEqual(model.backgroundActivity(ref).lines, ["$ npm run p1"])
        XCTAssertTrue(fake.calls("subagentList").isEmpty, "the pane itself was not loaded")

        // A terminal call may have started or reaped one (`gateway-event/tools.ts:197-202`).
        fake.processes["s1"] = [FakeGatewayClient.process("p1", running: false)]
        model.apply(.session(ref, .toolComplete(toolId: "t1", name: "terminal", output: "{}", summary: nil, inlineDiff: nil, durationS: nil, todos: nil)))
        await eventually("re-read after the terminal call") { model.backgroundActivity(ref).isEmpty }

        // The gateway's process notice (`gateway-event/status.ts:149-152`).
        fake.processes["s1"] = [FakeGatewayClient.process("p2")]
        model.apply(.session(ref, .status(kind: "process", text: "p2 matched a watch pattern")))
        await eventually("re-read after the notice") { model.backgroundActivity(ref).processes.map(\.processId) == ["p2"] }

        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: SubagentUpdate(
            subagentId: "a", parentId: nil, delegationId: "d1", childSessionId: nil, goal: "review the diff", taskIndex: 0, taskCount: 1,
            depth: 0, model: nil, status: "running", toolName: "read_file", toolPreview: nil, text: nil, summary: nil, toolCount: nil,
            durationSeconds: nil, filesWritten: []))))
        XCTAssertEqual(model.backgroundActivity(ref).summary, "1 process · 1 agent running")
        XCTAssertEqual(model.backgroundActivity(ref).lines.last, "review the diff — read_file")
        model.showRail(.activity)
        await eventually("the pane loads its roster") { !fake.calls("subagentList").isEmpty }
    }

    /// Review P3: a subagent event for a session with no open tab creates no pane.
    func testASubagentEventForAClosedSessionCreatesNoPane() async throws {
        try await connect()
        let closed = SessionRef(gatewayId: "g1", sessionId: "gone")
        model.railDidReceive(closed, .subagent(eventType: "subagent.start", update: SubagentUpdate(
            subagentId: "a", parentId: nil, delegationId: nil, childSessionId: nil, goal: "late", taskIndex: 0, taskCount: 1,
            depth: nil, model: nil, status: "running", toolName: nil, toolPreview: nil, text: nil, summary: nil, toolCount: nil,
            durationSeconds: nil, filesWritten: [])))
        XCTAssertNil(model.rail.activity[closed])
    }

    /// A Telegram forum topic is called by the name Hermes's settings keep for it, read once per
    /// connection; renaming it saves there and shows at once.
    func testATopicIsCalledByTheNameHermesKeepsAndARenameSavesThere() async throws {
        let row = SessionSummary(sessionId: "tg1", profile: "default", title: "Docker alternatives", updatedAt: 2000, startedAt: 1000,
                                 messageCount: 3, running: false, preview: nil, model: nil, source: "telegram",
                                 chatId: "-1003", chatType: "group", chatName: "Forum", threadId: "779", threadName: nil)
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [], error: nil,
                                                  messaging: [row], messagingError: nil)]
        fake.storedTopicNames["g1"] = [TopicName(chatId: "-1003", threadId: "779", name: "Sandboxing")]
        func topic() -> MessagingTopic? { model.messagingSections(gatewayId: "g1").first?.conversations.first?.topics.first }
        try await connect()
        await eventually("the saved name") { topic()?.title == "Sandboxing" }
        XCTAssertEqual(topic()?.named, true)
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertEqual(fake.calls("topicNames").count, 1, "read once per connection")

        let target = TopicTarget(gatewayId: "g1", profile: "default", chatId: "-1003", threadId: "779", name: "Sandboxing")
        let saved = await model.commitRename(.topic(target), to: "PDF sandbox")
        XCTAssertTrue(saved)
        XCTAssertEqual(topic()?.title, "PDF sandbox")
        XCTAssertEqual(fake.calls("setTopicName"), ["setTopicName g1 -1003 779 PDF sandbox"])

        _ = await model.commitRename(.topic(target), to: " ")
        XCTAssertEqual(topic()?.title, "Topic #779", "a cleared name falls back")
        XCTAssertEqual(topic()?.named, false)
    }

    /// A cron run is listed in the chat its job posts to (as well as under Cron Jobs): its title
    /// names the job, and the job's targets come from the gateway's cron jobs.
    func testACronRunIsListedInTheTopicItsJobPostsTo() async throws {
        let topicRow = SessionSummary(sessionId: "tg1", profile: "default", title: "Prices", updatedAt: 1000, startedAt: 900,
                                      messageCount: 3, running: false, preview: nil, model: nil, source: "telegram",
                                      chatId: "-1003", chatType: "group", chatName: "Forum", threadId: "1678", threadName: nil)
        let run = SessionSummary(sessionId: "local-abc", profile: "default", title: "Price watch · Nov 11 20:05",
                                 updatedAt: 2000, startedAt: 1990, messageCount: 2, running: false, preview: nil, model: nil, source: "cron")
        let other = SessionSummary(sessionId: "local-def", profile: "default", title: "Something else · Nov 11 20:06",
                                   updatedAt: 2100, startedAt: 2090, messageCount: 2, running: false, preview: nil, model: nil, source: "cron")
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"), sessions: [run, other], error: nil,
                                                  messaging: [topicRow], messagingError: nil)]
        fake.storedCronJobs["g1"] = [Self.job("a1", "Price watch", next: nil, deliveries: [
            CronDelivery(jobId: "a1", jobName: "Price watch", titleBase: "Price watch",
                         platform: "telegram", chatId: "-1003", threadId: "1678")])]
        func topic() -> MessagingTopic? { model.messagingSections(gatewayId: "g1").first?.conversations.first?.topics.first }
        try await connect()
        await eventually("the run in its topic") { topic()?.rows.map(\.id) == ["local-abc", "tg1"] }
        XCTAssertEqual(topic()?.rows.first?.detail(showsProfile: false), "Cron")
        XCTAssertEqual(model.messagingSections(gatewayId: "g1").first?.conversations.first?.title, "Forum", "a run does not rename the chat")
        XCTAssertEqual(CronSessionRow.rows(model.sidebar["g1"] ?? []).map(\.id), ["local-def", "local-abc"], "still under Cron Jobs too")
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertEqual(fake.calls("cronJobs").count, 1, "asked once while no new unknown run appears")
    }

    private static func job(_ id: String, _ name: String, next: String?, state: String = "scheduled", scriptOnly: Bool = false,
                            deliveries: [CronDelivery] = []) -> CronJob {
        CronJob(id: id, title: name, titleBase: name, state: state, enabled: state != "disabled", schedule: "0 0 * * *",
                nextRunAt: next, lastRunAt: nil, lastStatus: nil, scriptOnly: scriptOnly, deliveries: deliveries)
    }

    /// A job's menu runs it now, pauses and resumes it, and deletes it once confirmed; the
    /// listed job follows each answer.
    func testACronJobsActionsChangeTheListedJob() async throws {
        fake.storedCronJobs["g1"] = [Self.job("b", "nightly-backup", next: nil, scriptOnly: true)]
        try await connect()
        await eventually("the job") { model.cronJobEntries(gatewayId: "g1")?.count == 1 }
        func entry() -> CronJobEntry? { model.cronJobEntries(gatewayId: "g1")?.first }
        await model.cronJobAction(gatewayId: "g1", entry()!, .pause)
        XCTAssertEqual(entry()?.job.state, "paused")
        await model.cronJobAction(gatewayId: "g1", entry()!, .resume)
        await model.cronJobAction(gatewayId: "g1", entry()!, .runNow)
        XCTAssertEqual(entry()?.job.lastRunAt, "2026-11-12T01:00:00+00:00")
        XCTAssertEqual(model.lastNotice, "“nightly-backup” ran (ok).")
        XCTAssertTrue(model.cronJobsBusy.isEmpty)
        await model.confirm(PendingConfirmation(kind: .deleteCronJob(ProfileScope(gatewayId: "g1", profile: "default"),
                                                                     jobId: "b", title: "nightly-backup")))
        XCTAssertEqual(model.cronJobEntries(gatewayId: "g1")?.count, 0)
        XCTAssertEqual(fake.calls("cronJobAction").count, 4)
    }

    /// Cron Jobs lists the gateway's jobs as desktop does, a script-only job included (it has no
    /// run sessions): the soonest next run first, jobs with none last; a job's runs are read on
    /// demand, five at a time.
    func testCronJobsAreListedSoonestFirstWithTheirRunsReadOnDemand() async throws {
        fake.storedCronJobs["g1"] = [
            Self.job("p", "Paused one", next: nil, state: "paused"),
            Self.job("b", "nightly-backup", next: "2026-11-13T00:00:00+00:00", scriptOnly: true),
            Self.job("c", "Price watch", next: "2026-11-12T00:05:00.5+00:00", scriptOnly: true),
        ]
        fake.storedCronRuns["b"] = (1...7).map { CronRun(id: "cron_output:b:\($0)", sessionId: nil, title: nil, preview: "ok \($0)", status: nil, at: Double($0)) }
        try await connect()
        await eventually("the jobs") { model.cronJobEntries(gatewayId: "g1")?.count == 3 }
        XCTAssertEqual(model.cronJobEntries(gatewayId: "g1")?.map(\.job.id), ["c", "b", "p"])
        let runs = await model.cronJobRuns(gatewayId: "g1", profile: "default", jobId: "b")
        XCTAssertEqual(runs?.map(\.preview), ["ok 1", "ok 2", "ok 3", "ok 4", "ok 5"])
        let now = CronSchedule.date("2026-11-12T00:00:00+00:00")!
        XCTAssertEqual(CronSchedule.meta(Self.job("c", "x", next: "2026-11-12T00:05:00.5+00:00"), now: now), "in 5m")
        XCTAssertEqual(CronSchedule.meta(Self.job("p", "x", next: nil, state: "paused"), now: now), "Paused")
        XCTAssertEqual(CronSchedule.meta(Self.job("o", "x", next: "2026-11-11T23:00:00+00:00"), now: now), "overdue")
    }

    func testMessagePDFUsesTheGatewayCacheAndSkipsExternalReferences() async throws {
        try await connect()
        let target = model.target(SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default", title: nil)
        let file = MessageFile(path: "/srv/page.pdf", name: "page.pdf", kind: .document)
        let bytes = Data("%PDF".utf8)
        fake.previewFiles[file.path] = FsImage(path: file.path, mimeType: "application/pdf", data: bytes)
        let first = await model.messagePDF(target, file)
        let again = await model.messagePDF(target, file)
        XCTAssertEqual(first, bytes)
        XCTAssertEqual(again, bytes)
        XCTAssertEqual(model.messageFileSize(target, file), bytes.count)
        XCTAssertEqual(fake.calls("fsReadFile g1 / /srv/page.pdf").count, 1)
        let external = MessageFile(path: "https://example.com/page.pdf", name: "page.pdf", kind: .document)
        let absent = await model.messagePDF(target, external)
        XCTAssertNil(absent)
        XCTAssertFalse(fake.calls.contains { $0.contains("example.com/page.pdf") })
    }

    /// A file a message names that the gateway no longer has (Hermes clears its cache of files sent
    /// in chats) is told apart once, and opening it says so instead of failing.
    func testAFileTheGatewayNoLongerHasIsToldApartOnce() async throws {
        try await connect()
        fake.textFiles["/srv/plans/study.md"] = "# Study"
        let target = model.target(SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default", title: nil)
        let kept = MessageFile(path: "/srv/plans/study.md", name: "study.md", kind: .document)
        let gone = MessageFile(path: "/c/documents/a.eml", name: "a.eml", kind: .document)
        let isGoneKept = await model.messageFileIsGone(target, kept)
        XCTAssertEqual(model.messageFileSize(target, kept), 7)
        let isGone = await model.messageFileIsGone(target, gone)
        let again = await model.messageFileIsGone(target, gone)
        XCTAssertEqual([isGoneKept, isGone, again], [false, true, true])
        XCTAssertEqual(fake.calls("fsReadText g1 / /c/documents/a.eml").count, 1, "asked once")
        let opened = await model.openMessageFile(target, gone)
        XCTAssertEqual(opened, .gone)
        XCTAssertNil(model.lastError, "a missing file is not an error banner")
    }

    /// Download saves a copy of a message's file where the user picks, under its own name. The core
    /// streams it to a temporary folder first (any size, not read into memory), which goes once the
    /// user saved or cancelled. A gone file or a web address saves nothing.
    func testAMessagesFileIsDownloadedWhereTheUserPicks() async throws {
        try await connect()
        let saver = FakeFileSaver()
        model.fileSaver = saver
        fake.images["/srv/out/report.pdf"] = Data("%PDF".utf8)
        let target = model.target(SessionRef(gatewayId: "g1", sessionId: "s1"), profile: "default", title: nil)
        let report = MessageFile(path: "/srv/out/report.pdf", name: "report.pdf", kind: .document)

        let gone = await model.downloadMessageFile(target, report)
        XCTAssertFalse(gone)
        XCTAssertEqual(fake.calls("fsDownload g1 / /srv/out/report.pdf").count, 1)
        XCTAssertTrue(fake.calls("fsReadFile").isEmpty, "the bytes are not read into memory")
        XCTAssertEqual(saver.exported, ["report.pdf"])
        let saved = try XCTUnwrap(saver.location?.appendingPathComponent("report.pdf"))
        XCTAssertEqual(try Data(contentsOf: saved), Data("%PDF".utf8))
        XCTAssertEqual(model.lastNotice, "Saved “report.pdf”")
        let downloads = FileManager.default.temporaryDirectory.appendingPathComponent("Hermes Downloads").path
        XCTAssertEqual((try? FileManager.default.contentsOfDirectory(atPath: downloads)) ?? [], [], "the temporary copy goes")

        model.lastNotice = nil
        let place = saver.location
        saver.location = nil
        await model.downloadMessageFile(target, report)
        XCTAssertNil(model.lastNotice, "cancelling the picker saves nothing")
        XCTAssertNil(model.lastError)
        saver.location = place

        fake.fail["fsDownload"] = .Unavailable(message: "disk full")
        await model.downloadMessageFile(target, report)
        XCTAssertEqual(model.lastError, "Could not download “report.pdf”: disk full")
        fake.fail["fsDownload"] = nil

        model.lastError = nil
        let missing = MessageFile(path: "/c/documents/a.eml", name: "a.eml", kind: .document)
        let isGone = await model.downloadMessageFile(target, missing)
        XCTAssertTrue(isGone)
        XCTAssertNil(model.lastError, "a missing file is not an error banner")
        let web = MessageFile(path: "https://example.com/a.png", name: "a.png", kind: .image)
        XCTAssertFalse(HermesAppModel.canDownload(web))
        await model.downloadMessageFile(target, web)
        XCTAssertEqual(saver.exported.count, 2, "a failed, gone or web file reaches no picker")
        if let place { try? FileManager.default.removeItem(at: place) }
    }

    /// A1: message files adopt core's `classifyMessageFilePath` / `MessageFileReference` so
    /// `file://` and other unsafe references are refused, external `http(s)` URLs are never
    /// auto-fetched or downloaded (only opened on explicit user action), and gateway paths
    /// (absolute, or relative with session `cwd`) route through the gateway.
    func testMessageFilesAdoptCoreClassificationRefusingUnsafeAndNeverAutoFetchingExternalUrls() async throws {
        try await connect()
        let saver = FakeFileSaver()
        model.fileSaver = saver
        let ref = await open("s1")
        let target = model.target(ref, profile: "default", title: "S1")

        let unsafeRefs = [
            MessageFile(path: "file:///etc/passwd", name: "passwd", kind: .document),
            MessageFile(path: "FILE:///Users/me/secret.png", name: "secret.png", kind: .image),
            MessageFile(path: "javascript:alert(1)", name: "alert", kind: .document),
            MessageFile(path: "data:image/png;base64,AA==", name: "inline.png", kind: .image),
            MessageFile(path: "http:///etc/passwd", name: "bad-url", kind: .document),
            MessageFile(path: "//evil.example/share/a.png", name: "a.png", kind: .image),
            MessageFile(path: "../secret.png", name: "secret.png", kind: .image),
            MessageFile(path: "/srv/../etc/passwd", name: "passwd", kind: .document),
            MessageFile(path: "/srv/%2e%2e/etc/passwd", name: "passwd", kind: .document),
            MessageFile(path: "~root/.ssh/id_rsa", name: "id_rsa", kind: .document),
            MessageFile(path: "sub\\file.txt", name: "file.txt", kind: .document),
        ]
        for bad in unsafeRefs {
            XCTAssertEqual(bad.reference, .unsafe, bad.path)
            XCTAssertFalse(bad.isExternalUrl, bad.path)
            XCTAssertFalse(bad.isGatewayPath, bad.path)
            XCTAssertFalse(HermesAppModel.canDownload(bad), bad.path)
            XCTAssertNil(HermesAppModel.externalMessageFileURL(bad), bad.path)
            XCTAssertNil(model.resolvedGatewayPath(target, bad), bad.path)

            let imageData = await model.messageImage(target, bad)
            let isGone = await model.messageFileIsGone(target, bad)
            XCTAssertNil(imageData, bad.path)
            XCTAssertFalse(isGone, bad.path)

            model.lastError = nil
            let opened = await model.openMessageFile(target, bad)
            XCTAssertEqual(opened, .failed, bad.path)
            XCTAssertTrue(model.lastError?.contains("cannot be opened") == true, bad.path)

            model.lastError = nil
            let dlGone = await model.downloadMessageFile(target, bad)
            XCTAssertFalse(dlGone, bad.path)
            XCTAssertTrue(model.lastError?.contains("cannot be downloaded") == true, bad.path)
        }
        XCTAssertNil(model.rail.openFile, "unsafe refs must never open the file viewer")
        XCTAssertTrue((model.rail.previews[ref]?.tabs ?? []).isEmpty, "unsafe refs must never open preview")
        XCTAssertNil(model.pendingChatLink, "unsafe refs never ask to open")
        XCTAssertTrue(saver.exported.isEmpty, "unsafe refs must never be exported")

        // External http(s) URLs (including uppercase scheme) are never auto-fetched or downloaded,
        // and only open on explicit user action.
        let externalImg = MessageFile(path: "HTTPS://EXAMPLE.COM/pic.png", name: "pic.png", kind: .image)
        XCTAssertEqual(externalImg.reference, .externalUrl)
        XCTAssertTrue(externalImg.isExternalUrl)
        XCTAssertFalse(externalImg.isGatewayPath)
        XCTAssertFalse(HermesAppModel.canDownload(externalImg))
        XCTAssertEqual(HermesAppModel.externalMessageFileURL(externalImg)?.absoluteString, "HTTPS://EXAMPLE.COM/pic.png")
        XCTAssertNil(model.resolvedGatewayPath(target, externalImg))

        let extPreview = await model.messageImage(target, externalImg)
        let extGone = await model.messageFileIsGone(target, externalImg)
        XCTAssertNil(extPreview, "external http(s) image must never be auto-fetched")
        XCTAssertFalse(extGone)
        model.lastError = nil
        await model.downloadMessageFile(target, externalImg)
        XCTAssertTrue(saver.exported.isEmpty)
        XCTAssertNil(model.lastError)

        for method in ["fsReadImage", "fsReadFile", "fsReadText", "fsDownload"] {
            XCTAssertTrue(fake.calls(method).isEmpty, "unexpected gateway call \(method) for unsafe/external refs")
        }

        // A tap asks first ("Open Link?"); the owner's yes opens the Preview pane.
        let extOpened = await model.openMessageFile(target, externalImg)
        XCTAssertEqual(extOpened, .shown)
        XCTAssertTrue((model.rail.previews[ref]?.tabs ?? []).isEmpty, "an untrusted link waits for the popup")
        let asked = try XCTUnwrap(model.pendingChatLink)
        XCTAssertEqual(asked.url.absoluteString, "HTTPS://EXAMPLE.COM/pic.png")
        XCTAssertEqual(asked.site, "example.com")
        model.openPendingChatLink(asked)
        XCTAssertNil(model.pendingChatLink)
        XCTAssertEqual(model.rail.previews[ref]?.tabs.map(\.source), ["HTTPS://EXAMPLE.COM/pic.png"])
        for method in ["fsReadImage", "fsReadFile", "fsReadText", "fsDownload"] {
            XCTAssertTrue(fake.calls(method).isEmpty, "opening external URL must not hit gateway \(method)")
        }

        // Gateway paths (absolute, and relative resolved against session cwd) route through the gateway.
        let relImg = MessageFile(path: "out/chart.png", name: "chart.png", kind: .image)
        XCTAssertEqual(relImg.reference, .gatewayRelative)
        XCTAssertTrue(relImg.isGatewayPath)
        XCTAssertTrue(HermesAppModel.canDownload(relImg))
        XCTAssertNil(HermesAppModel.externalMessageFileURL(relImg))
        XCTAssertNil(model.resolvedGatewayPath(target, relImg), "relative path requires session cwd")
        let relNoCwd = await model.openMessageFile(target, relImg)
        XCTAssertEqual(relNoCwd, .failed)

        model.apply(.session(ref, .info(info: SessionInfoUpdate(
            model: nil, provider: nil, reasoningEffort: nil, fast: nil, serviceTier: nil,
            approvalMode: nil, yolo: nil, running: nil, title: nil, cwd: "/srv/proj/",
            profileName: nil, contextLength: nil
        ))))
        XCTAssertEqual(model.resolvedGatewayPath(target, relImg), "/srv/proj/out/chart.png")
        fake.images["/srv/proj/out/chart.png"] = Data([0x89, 0x50, 0x4E, 0x47])
        let relBytes = await model.messageImage(target, relImg)
        XCTAssertEqual(relBytes, Data([0x89, 0x50, 0x4E, 0x47]))
        XCTAssertEqual(fake.calls("fsReadImage g1 / /srv/proj/out/chart.png").count, 1)

        // Missing gateway image records gone (404) so MessageFileCard reflects gone state.
        let missingImg = MessageFile(path: "/srv/proj/missing.png", name: "missing.png", kind: .image)
        XCTAssertEqual(missingImg.reference, .gatewayAbsolute)
        let missingBytes = await model.messageImage(target, missingImg)
        XCTAssertNil(missingBytes)
        XCTAssertTrue(model.isMessageFileKnownGone(target, missingImg))
        let missingOpen = await model.openMessageFile(target, missingImg)
        XCTAssertEqual(missingOpen, .gone)
        if let place = saver.location { try? FileManager.default.removeItem(at: place) }
    }

    /// A web link from a chat asks before it opens on every gateway, a P2P one as a direct one,
    /// and opens at once on both once its site is trusted.
    func testChatLinksAskFirstOnEveryGatewayAndMarkdownStripsUnsafeSchemes() async throws {
        try await connect()
        let p2pGateway = GatewayConfig(
            id: "p2p1", name: "P2P", endpoint: "p2p://abcdef12", authToken: nil, operatorName: "ops",
            isActive: true, mode: "p2p", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token",
            p2pServerKey: String(repeating: "a", count: 64),
            p2pDeviceKeyId: "k1"
        )
        try model.addGateway(p2pGateway)
        let link = MessageFile(path: "https://example.com/report", name: "report", kind: .document)
        XCTAssertEqual(HermesAppModel.externalMessageFileURL(link)?.absoluteString, "https://example.com/report")
        let targets = ["g1", "p2p1"].map {
            SessionTarget(ref: SessionRef(gatewayId: $0, sessionId: "s1"), profile: "default", title: "Chat")
        }

        for target in targets {
            let gatewayId = target.ref.gatewayId
            model.lastNotice = nil
            let outcome = await model.openMessageFile(target, link)
            XCTAssertEqual(outcome, .shown, gatewayId)
            XCTAssertNil(model.lastNotice, gatewayId)
            XCTAssertTrue((model.rail.previews[target.ref]?.tabs ?? []).isEmpty, "\(gatewayId): asks before Preview")
            let asked = try XCTUnwrap(model.pendingChatLink, gatewayId)
            XCTAssertEqual(asked.url.absoluteString, "https://example.com/report", gatewayId)
            XCTAssertEqual(asked.site, "example.com", gatewayId)
            model.pendingChatLink = nil // Cancel
        }

        model.trustLinkSite("example.com")
        for target in targets {
            let gatewayId = target.ref.gatewayId
            let outcome = await model.openMessageFile(target, link)
            XCTAssertEqual(outcome, .shown, gatewayId)
            XCTAssertNil(model.pendingChatLink, "\(gatewayId): a trusted site does not ask")
            XCTAssertEqual(model.rail.previews[target.ref]?.tabs.map(\.source), ["https://example.com/report"], gatewayId)
        }

        // MarkdownLinks allows only http(s) URLs with a host and no userinfo / control chars.
        for good in [
            "https://example.com/docs?q=1#top",
            "http://127.0.0.1:8080/health",
            "HTTPS://DOCS.EXAMPLE.ORG/guide",
        ] {
            let safe = try XCTUnwrap(MarkdownLinks.safeURL(from: good), "expected allowed: \(good)")
            XCTAssertTrue(MarkdownLinks.isAllowed(safe), good)
        }
        for bad in [
            "tel:+15551234567",
            "sms:+15551234567",
            "facetime:alice@example.com",
            "shortcuts://run-shortcut?name=x",
            "itms-services://?action=download-manifest",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "http:///etc/passwd",
            "https://user:pass@example.com/secret",
            "https://@example.com/",
            "https://example.com/a\\b",
        ] {
            XCTAssertNil(MarkdownLinks.safeURL(from: bad), "expected rejected: \(bad)")
            if let raw = URL(string: bad), raw.absoluteString == bad {
                XCTAssertFalse(MarkdownLinks.isAllowed(raw), bad)
                var opened: [URL] = []
                model.openChatLink(raw) { opened.append($0) }
                XCTAssertTrue(opened.isEmpty, "never opens: \(bad)")
                XCTAssertNil(model.pendingChatLink, "never asks: \(bad)")
            }
        }

        // AttributedString link sanitization strips disallowed links while keeping safe https links.
        var combined = AttributedString()
        for (label, raw) in [
            ("good", "https://example.com"),
            ("call", "tel:+15551234567"),
            ("creds", "https://user:pass@example.com"),
            ("file", "file:///etc/passwd"),
            ("shortcut", "shortcuts://run"),
        ] {
            var part = AttributedString(label + " ")
            part.link = URL(string: raw)
            combined.append(part)
        }
        let stripped = MarkdownLinks.stripDisallowedLinks(combined)
        let keptStrippedLinks = stripped.runs.compactMap { $0.link?.absoluteString }
        XCTAssertEqual(keptStrippedLinks, ["https://example.com"])

        #if canImport(Darwin)
        // Inline Markdown sanitization strips disallowed links while keeping safe https links.
        let md = "[good](https://example.com) [call](tel:+15551234567) [creds](https://user:pass@example.com) [file](file:///etc/passwd) [shortcut](shortcuts://run)"
        let sanitized = MarkdownLinks.sanitizeInline(md)
        let keptLinks = sanitized.runs.compactMap { $0.link?.absoluteString }
        XCTAssertEqual(keptLinks, ["https://example.com"])
        #endif
    }

    /// "Open" opens a link once; "Always Open" trusts its site on this device, so the site's links
    /// (its subdomains too) open at once, also after a relaunch; removing the site makes them ask
    /// again.
    func testTrustingALinksSiteOpensItsLinksWithoutAskingUntilRemoved() async throws {
        var opened: [URL] = []
        let report = try XCTUnwrap(URL(string: "https://www.Example.com/report"))
        let docs = try XCTUnwrap(URL(string: "https://docs.example.com/guide"))
        XCTAssertEqual(model.trustedLinkSites, [])

        model.openChatLink(report) { opened.append($0) }
        XCTAssertTrue(opened.isEmpty, "an untrusted link waits for the popup")
        let asked = try XCTUnwrap(model.pendingChatLink)
        XCTAssertEqual(asked.url, report)
        XCTAssertEqual(asked.site, "example.com")

        model.openPendingChatLink(asked)
        XCTAssertEqual(opened, [report], "Open opens it once")
        XCTAssertNil(model.pendingChatLink)
        XCTAssertEqual(model.trustedLinkSites, [], "Open trusts nothing")
        model.openChatLink(report) { opened.append($0) }
        XCTAssertEqual(opened, [report], "so the next tap asks again")

        model.openPendingChatLink(try XCTUnwrap(model.pendingChatLink), trustSite: true)
        XCTAssertEqual(opened, [report, report])
        XCTAssertEqual(model.trustedLinkSites, ["example.com"])
        XCTAssertEqual(defaults.stringArray(forKey: "trustedLinkSites"), ["example.com"])

        model.openChatLink(docs) { opened.append($0) }
        XCTAssertEqual(opened, [report, report, docs], "a trusted site's subdomain opens at once")
        XCTAssertNil(model.pendingChatLink)
        let other = try XCTUnwrap(URL(string: "https://badexample.com/"))
        model.openChatLink(other) { opened.append($0) }
        XCTAssertEqual(opened.count, 3, "another site still asks")
        XCTAssertEqual(model.pendingChatLink?.site, "badexample.com")
        model.pendingChatLink = nil // Cancel

        let nextConfigDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: nextConfigDir) }
        let next = HermesAppModel(manager: try MultiGatewayManager(configDir: nextConfigDir.path), client: FakeGatewayClient(), defaults: defaults)
        XCTAssertEqual(next.trustedLinkSites, ["example.com"], "kept for the next launch")
        next.shutdown()

        model.trustLinkSite("github.com")
        model.trustLinkSite("aaa.example")
        XCTAssertEqual(model.trustedLinkSites, ["aaa.example", "example.com", "github.com"], "sorted")
        model.removeTrustedLinkSite("example.com")
        XCTAssertEqual(model.trustedLinkSites, ["aaa.example", "github.com"])
        XCTAssertEqual(defaults.stringArray(forKey: "trustedLinkSites"), ["aaa.example", "github.com"])
        model.openChatLink(docs) { opened.append($0) }
        XCTAssertEqual(opened.count, 3, "removed: its links ask again")
        XCTAssertEqual(model.pendingChatLink?.url, docs)
    }

    func testTheBackgroundPollRereadsOnlyWhileAProcessRuns() async throws {
        try await connect()
        fake.processes["s1"] = [FakeGatewayClient.process("p1")]
        let ref = await open("s1")
        await eventually("running") { !model.backgroundActivity(ref).processes.isEmpty }
        let poll = Task { await model.pollBackgroundProcesses(ref, every: .milliseconds(20)) }
        let before = fake.calls("processList").count
        await eventually("polled") { fake.calls("processList").count >= before + 2 }
        fake.processes["s1"] = []
        await eventually("finished") { model.backgroundActivity(ref).isEmpty }
        try? await Task.sleep(for: .milliseconds(30))
        let settled = fake.calls("processList").count
        try? await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(fake.calls("processList").count, settled, "nothing running: no more reads")
        poll.cancel()
        await poll.value
    }
}
