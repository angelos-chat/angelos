import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// The per-session reducer: what each stream event does to the transcript.
final class SessionStateTests: XCTestCase {
    private let ref = SessionRef(gatewayId: "g1", sessionId: "s1")

    func testRateLimitCardAndDiskCache() throws {
        let prose = "Limit resets at 19:23 (in 1h 27m). This turn did not complete."
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageComplete(text: prose, status: "error", reasoning: nil, error: "rate_limit",
                                     errorSurface: nil, recoverable: true, failureReason: nil))
        XCTAssertEqual(kinds(state), ["assistant:" + prose, "notice:Usage limit reached"])
        let card = try XCTUnwrap(state.lastFailure)
        XCTAssertEqual(card.kind, .rateLimit)
        XCTAssertNotNil(card.resetsAt)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let cache = LocalCacheStore(directory: dir)
        cache.saveFailedTurn(state, failure: card)
        cache.flush()
        let hit = try XCTUnwrap(LocalCacheStore(directory: dir).loadChat(ref))
        XCTAssertEqual(hit.failure, card)
        XCTAssertEqual(hit.snapshot.messages.last?.text, prose)
        cache.saveSession(hit.snapshot, for: ref) // An older entry has no failure key.
        cache.flush()
        let old = try XCTUnwrap(LocalCacheStore(directory: dir).loadChat(ref))
        XCTAssertNil(old.failure)
        XCTAssertEqual(old.snapshot.messages.last?.text, prose)
    }

    func testFailureAfterToolKeepsSafetyText() {
        var state = SessionState(ref: ref, profile: "default")
        let safety = "This turn did not complete. Some actions may already have run; verify their effects before resending."
        state.apply(.messageStart(turnId: "t"))
        state.apply(.messageInterim(text: "Checking", alreadyStreamed: false))
        state.apply(.toolStart(toolId: "c1", name: "shell", context: nil, arguments: "{}", preview: nil))
        state.apply(.messageComplete(text: safety, status: "error", reasoning: nil, error: "rate_limit"))
        XCTAssertEqual(Array(kinds(state).suffix(2)), ["assistant:" + safety, "notice:Usage limit reached"])
    }

    func testSuccessfulReplyOnReloadClearsFailureForSamePrompt() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let cache = LocalCacheStore(directory: dir)
        var state = SessionState(ref: ref, profile: "default")
        state.appendUserMessage("Check", operatorName: nil, attachments: [])
        state.apply(.messageComplete(text: nil, status: "error", reasoning: nil, error: "SESSION_OWNER_UNCONFIRMED"))
        cache.saveFailedTurn(state, failure: try XCTUnwrap(state.lastFailure))
        var snapshot = try XCTUnwrap(cache.loadChat(ref)?.snapshot)
        snapshot.messages.append(TranscriptMessage(role: "assistant", text: "Done", reasoning: nil,
            toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 2, rowId: 2, displayKind: nil))

        state.load(snapshot, includesMessages: true)
        XCTAssertEqual(kinds(state), ["user:Check", "assistant:Done"])
        XCTAssertNil(state.lastFailure)
        cache.saveSession(snapshot, for: ref, failure: state.lastFailure)
        cache.flush()
        XCTAssertNil(cache.loadChat(ref)?.failure)
        let disk = try XCTUnwrap(LocalCacheStore(directory: dir).loadChat(ref))
        XCTAssertNil(disk.failure)
        XCTAssertEqual(disk.snapshot.messages.last?.text, "Done")
    }

    func testFailureReloadMatchesPromptDespiteBoundaryOrAbsentProse() {
        for prose in [nil, "Provider failed"] as [String?] {
            var state = SessionState(ref: ref, profile: "default")
            state.appendUserMessage("Check", operatorName: nil, attachments: [])
            state.apply(.messageComplete(text: prose, status: "error", reasoning: nil, error: "rate_limit"))
            let prompt = TranscriptMessage(role: "user", text: "Check", reasoning: nil, toolName: nil,
                toolCallId: nil, toolArgs: nil, timestamp: 1, rowId: 1, displayKind: nil)
            let boundary = TranscriptMessage(role: "assistant", text: "Your request was not processed. Send it again if you still want me to carry it out.",
                reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 2, rowId: 2, displayKind: "failed_turn")
            var snapshot = SessionSnapshot(sessionId: "s1", storedSessionId: "s1", profile: "default",
                running: false, revision: 1, executionGeneration: 1, messageCount: nil,
                messages: prose == nil ? [prompt] : [prompt, boundary], pending: [], info: .empty)
            state.load(snapshot, includesMessages: true)
            XCTAssertEqual(state.lastFailure?.kind, .rateLimit)
            var later = prompt
            later.rowId = 3
            snapshot.messages.append(later)
            state.load(snapshot, includesMessages: true)
            XCTAssertNil(state.lastFailure)
        }
    }

    func testSuccessOrNewPromptClearsCachedFailure() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let cache = LocalCacheStore(directory: dir)
        for event in [SessionEvent.messageStart(turnId: "new"),
                      .messageComplete(text: "Done", status: "complete", reasoning: nil, error: nil)] {
            var state = SessionState(ref: ref, profile: "default")
            state.appendUserMessage("Check", operatorName: nil, attachments: [])
            let failed = SessionEvent.messageComplete(text: nil, status: "error", reasoning: nil, error: "rate_limit")
            state.apply(failed)
            cache.updateFailure(after: failed, state: state)
            XCTAssertNotNil(cache.loadChat(ref)?.failure)
            state.apply(event)
            cache.updateFailure(after: event, state: state)
            cache.flush()
            XCTAssertNil(cache.loadChat(ref)?.failure)
            let disk = try XCTUnwrap(LocalCacheStore(directory: dir).loadChat(ref))
            XCTAssertNil(disk.failure)
        }
    }

    private func kinds(_ state: SessionState) -> [String] {
        state.entries.map { entry in
            switch entry {
            case .message(let m): "\(m.role):\(m.text)\(m.reasoning.map { " [\($0)]" } ?? "")"
            case .tool(let t): "tool:\(t.name):\(t.status)"
            case .approval(let a): "approval:\(a.resolution ?? "open")"
            case .clarify(let c): "clarify:\(c.batch ? "batch" : "single")"
            case .notice(let n): "notice:\(n.text)"
            case .usage(let report): "usage:\(report.text)"
            case .sideTask(let answer): "side:\(answer.header) \(answer.text)"
            }
        }
    }

    func testAStreamingTurnInterleavesTextReasoningToolsAndPrompts() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        XCTAssertTrue(state.isRunning)
        state.apply(.reasoning(channel: "thinking", text: "Look at "))
        state.apply(.reasoning(channel: "thinking", text: "files"))
        state.apply(.messageDelta(text: "Hel"))
        state.apply(.messageDelta(text: "lo"))
        XCTAssertEqual(state.streamingText, "Hello")
        XCTAssertEqual(state.streamingReasoning, "Look at files")

        state.apply(.toolGenerating(name: "shell"))
        XCTAssertEqual(state.statusLine, "Preparing shell…")
        state.apply(.toolStart(toolId: "c1", name: "shell", context: "ls", arguments: #"{"cmd":"ls"}"#, preview: nil))
        XCTAssertEqual(state.streamingText, "", "a tool call commits the streamed segment")
        state.apply(.toolProgress(toolId: "c1", name: "shell", message: "listing", percent: 50))
        XCTAssertEqual(state.runningTools.first?.percent, 50)
        state.apply(.approvalRequested(prompt: ApprovalPrompt(promptId: "p1", executionGeneration: 1, command: "rm", description: "", choices: ["once", "deny"], replayed: false)))
        let todo = TodoItem(id: "1", content: "write tests", status: "in_progress")
        state.apply(.toolComplete(toolId: "c1", name: "shell", output: "a\nb", summary: "2 files", inlineDiff: "-a\n+b", durationS: 0.5, todos: [todo]))
        XCTAssertTrue(state.runningTools.isEmpty)
        XCTAssertEqual(state.todos, [todo])
        state.apply(.clarifyRequested(prompt: ClarifyPrompt(requestId: "c9", questions: [], batch: true, answers: [:], replayed: false)))
        state.apply(.messageDelta(text: " world"))
        state.apply(.messageComplete(text: "Hello world", status: "complete", reasoning: nil, error: nil))

        XCTAssertFalse(state.isRunning)
        XCTAssertEqual(kinds(state), [
            "assistant:Hello [Look at files]", "tool:shell:completed", "approval:open", "clarify:batch", "assistant: world",
        ], "message.complete's full text must not duplicate streamed segments")
        guard case .tool(let tool) = state.entries[1] else { return XCTFail("expected the tool card") }
        XCTAssertEqual(tool.inlineDiff, "-a\n+b")
        XCTAssertEqual(tool.duration, 0.5)
        XCTAssertEqual(state.pendingRequestCount, 2)
    }

    func testAnotherAppsPromptShowsAsTheUsersMessageAboveTheReply() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        state.apply(.messageDelta(text: "On it"))
        state.apply(.otherClientPrompt(admissionId: "a1", text: "from the phone"))
        XCTAssertEqual(kinds(state), ["user:from the phone"])
        XCTAssertEqual(state.streamingText, "On it", "the streaming reply stays below it")
        state.apply(.messageComplete(text: "On it", status: "complete", reasoning: nil, error: nil))
        XCTAssertEqual(kinds(state), ["user:from the phone", "assistant:On it"])
    }

    func testCompleteTextIsUsedWhenNothingStreamed() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: nil))
        state.apply(.messageComplete(text: "Final answer", status: "complete", reasoning: "because", error: nil))
        XCTAssertEqual(kinds(state), ["assistant:Final answer [because]"])
    }

    func testInterimMessagesAndErrors() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: nil))
        state.apply(.messageInterim(text: "Working on it", alreadyStreamed: false))
        state.apply(.messageDelta(text: "streamed"))
        state.apply(.messageInterim(text: "streamed", alreadyStreamed: true))
        state.apply(.messageComplete(text: nil, status: "error", reasoning: nil, error: "Provider failed"))
        XCTAssertEqual(kinds(state), ["assistant:Working on it", "assistant:streamed", "notice:Provider failed"])
    }

    /// A reply as the gateway stored it (state.db, a history load; the core's
    /// `core/tests/fixtures/streamed-reply-stored.md`): every newline is there.
    private static let storedReply = #"""
    I fixed the conflict on [!76](https://gitlab.com/acmeco/hermes-native/-/merge_requests/76): GitLab now shows it as **mergeable**, at commit `25b87be` with `main` merged in. You've marked it ready, so it can merge.

    - **Text conflicts:** three files had two new module declarations side by side, one from !76 and one from !72. I kept both in each.
    - **Hidden break:** !72 changed `Settings::new` to take the Mac's device settings instead of `true`/`false`, and two of !76's desktop tests still passed `false`. I updated them to pass device settings, the same way !72's tests do.

    All checks pass on the merged code:

    | Check | Result |
    |---|---|
    | Core | 824 passed, 0 failed |
    | Bindings | up to date |
    | Desktop tests | 281 passed, 0 failed |
    | macOS type-check | 16 warnings (same as before), 0 errors |
    | iOS harness | 873 passed, 0 failed |
    | Android | 1,110 passed, 0 failed |

    The Angelos 0.2.11 (Build 41) APK is still building. I'll send it when it's signed.
    """#

    /// `text` streamed with no delta that was only newlines: the gateway sends none while no viewer
    /// has taken a delta (`agent/stream_delivery.py` `_fire_stream_delta`).
    private func streamWithoutNewlines(_ state: inout SessionState, _ text: String) {
        for line in text.split(separator: "\n") {
            state.apply(.messageDelta(text: String(line)))
        }
    }

    /// List items and table body rows, as the reply's parser reads them.
    private func listItemsAndTableRows(_ text: String) -> (items: Int, rows: Int) {
        MarkdownBlock.parse(text).reduce(into: (items: 0, rows: 0)) { counts, block in
            switch block {
            case .listItem: counts.items += 1
            case .table(let table): counts.rows += table.rows.count
            default: break
            }
        }
    }

    func testAReplyStreamedWithoutItsNewlinesReadsAsStoredWhenTheTurnEnds() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        streamWithoutNewlines(&state, Self.storedReply)
        XCTAssertTrue(state.streamingText.contains("so it can merge.- **Text conflicts:**"))
        XCTAssertEqual(listItemsAndTableRows(state.streamingText).rows, 0)
        state.apply(.messageComplete(text: Self.storedReply, status: "complete", reasoning: "Checked.", error: nil))
        XCTAssertEqual(kinds(state), ["assistant:\(Self.storedReply) [Checked.]"])
        guard case .message(let reply) = state.entries.first else { return XCTFail("expected the reply") }
        let parsed = listItemsAndTableRows(reply.text)
        XCTAssertEqual(parsed.items, 2)
        XCTAssertEqual(parsed.rows, 6)
    }

    func testInterimToolsAndFinalRepairEachSegmentAndRepeatNone() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: "t1"))
        let interim = "Checking the merge request first:\n\n- the conflicts\n- the checks"
        streamWithoutNewlines(&state, interim)
        // The gateway counted none of those deltas as streamed, so it says the interim was not.
        state.apply(.messageInterim(text: interim, alreadyStreamed: false))
        state.apply(.toolStart(toolId: "c1", name: "shell", context: nil, arguments: "{}", preview: nil))
        state.apply(.toolComplete(toolId: "c1", name: "shell", output: "", summary: nil, inlineDiff: nil, durationS: nil, todos: nil))
        // The first text after a tool round opens with the gateway's paragraph break.
        let lines = Self.storedReply.split(separator: "\n", maxSplits: 1)
        state.apply(.messageDelta(text: "\n\n" + String(lines[0])))
        streamWithoutNewlines(&state, String(lines[1]))
        state.apply(.messageComplete(text: Self.storedReply, status: "complete", reasoning: nil, error: nil))
        XCTAssertEqual(kinds(state), [
            "assistant:\(interim)", "tool:shell:completed", "assistant:\n\n\(Self.storedReply)",
        ])
        guard case .message(let reply) = state.entries.last else { return XCTFail("expected the reply") }
        let parsed = listItemsAndTableRows(reply.text)
        XCTAssertEqual(parsed.items, 2)
        XCTAssertEqual(parsed.rows, 6)
    }

    func testAnInterimCountedAsStreamedRepairsItsSegment() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: nil))
        streamWithoutNewlines(&state, "Rows:\n\n| a | b |\n|---|---|\n| 1 | 2 |")
        state.apply(.messageInterim(text: "Rows:\n\n| a | b |\n|---|---|\n| 1 | 2 |", alreadyStreamed: true))
        XCTAssertEqual(kinds(state), ["assistant:Rows:\n\n| a | b |\n|---|---|\n| 1 | 2 |"])
    }

    func testGatewayTextWithOtherWordsLeavesTheStreamedReplyAlone() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: nil))
        state.apply(.messageDelta(text: "Looking."))
        state.apply(.messageInterim(text: "Something else.", alreadyStreamed: false))
        state.apply(.messageDelta(text: "Done."))
        state.apply(.messageComplete(text: "Done, and more.", status: "complete", reasoning: nil, error: nil))
        XCTAssertEqual(kinds(state), ["assistant:Looking.", "assistant:Something else.", "assistant:Done."])
    }

    func testInterruptedTurnsMarkRunningTools() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.messageStart(turnId: nil))
        state.apply(.toolStart(toolId: "t", name: "sleep", context: nil, arguments: "{}", preview: nil))
        state.apply(.messageComplete(text: nil, status: "interrupted", reasoning: nil, error: nil))
        XCTAssertEqual(kinds(state), ["tool:sleep:interrupted"])
    }

    func testSettledPromptsAreClosedAndInfoUpdatesSettings() {
        var state = SessionState(ref: ref, profile: "default")
        state.apply(.approvalRequested(prompt: ApprovalPrompt(promptId: "p1", executionGeneration: 1, command: "x", description: "", choices: ["once"], replayed: true)))
        state.apply(.promptSettled(promptId: "p1"))
        XCTAssertEqual(kinds(state), ["approval:settled"])

        var update = SessionInfoUpdate.empty
        update.model = "big"
        update.running = true
        update.title = "Renamed"
        state.apply(.info(info: update))
        XCTAssertEqual(state.info.model, "big")
        XCTAssertEqual(state.title, "Renamed")
        XCTAssertTrue(state.isRunning)
        var idle = SessionInfoUpdate.empty
        idle.running = false
        state.apply(.info(info: idle))
        XCTAssertFalse(state.isRunning)
        XCTAssertEqual(state.info.model, "big", "frames only carry what changed")

        state.apply(.queueUpdated(pending: [
            PendingSubmission(admissionId: "a1", status: "queued", text: "next", inputId: nil, controls: ["steer", "replace"]),
            PendingSubmission(admissionId: "a0", status: "terminal", text: "done", inputId: nil, controls: []),
        ]))
        XCTAssertEqual(state.pending.map(\.admissionId), ["a1"])
        XCTAssertEqual(state.queued.map(\.admissionId), [], "nothing runs ahead of it: it is about to start")
        state.apply(.queueUpdated(pending: [
            PendingSubmission(admissionId: "a1", status: "started", text: "now", inputId: nil, controls: []),
            PendingSubmission(admissionId: "a2", status: "queued", text: "next", inputId: nil, controls: ["steer"]),
        ]))
        XCTAssertEqual(state.queued.map(\.admissionId), ["a2"])
        state.apply(.replayGap)
        XCTAssertTrue(state.needsResync)
    }

    func testHistoryMapsTranscriptRows() {
        var state = SessionState(ref: ref, profile: "default")
        let rows = [
            TranscriptMessage(role: "user", text: "hi", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 10, rowId: 1, displayKind: nil),
            TranscriptMessage(role: "assistant", text: "", reasoning: "thinking", toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 2, displayKind: nil),
            TranscriptMessage(role: "tool", text: "ok", reasoning: nil, toolName: "shell", toolCallId: "c1", toolArgs: #"{"cmd":"ls"}"#, timestamp: nil, rowId: 3, displayKind: nil),
            TranscriptMessage(role: "user", text: "secret", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 4, displayKind: "hidden"),
            TranscriptMessage(role: "system", text: "", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 5, displayKind: "compaction"),
        ]
        var info = SessionInfoUpdate.empty
        info.title = "Old chat"
        let snapshot = SessionSnapshot(
            sessionId: "s1", storedSessionId: "s1", profile: "work", running: false, revision: 3, executionGeneration: 2,
            messageCount: 5, messages: rows, pending: [], info: info
        )
        state.load(snapshot, includesMessages: true)
        XCTAssertEqual(kinds(state), ["user:hi", "assistant: [thinking]", "tool:shell:completed", "notice:Earlier messages were compacted."])
        XCTAssertEqual(state.title, "Old chat")
        XCTAssertEqual(state.profile, "work")
        XCTAssertTrue(state.historyLoaded)
    }

    /// Files a message names leave its text and show as files: a reply's `MEDIA:` lines, a
    /// messaging user's "[The user sent a document …]" note.
    func testHistoryTakesFilesOutOfMessageText() {
        var state = SessionState(ref: ref, profile: "default")
        let note = "[The user sent a document: 'a.pdf'. It is saved at: /c/docs/a.pdf. Its text is not inlined here.]\n\nRead it"
        let rows = [
            TranscriptMessage(role: "user", text: note, reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 1, displayKind: nil),
            TranscriptMessage(role: "assistant", text: "Done.\n\nMEDIA:/srv/out/chart.png", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 2, displayKind: nil),
        ]
        let snapshot = SessionSnapshot(
            sessionId: "s1", storedSessionId: "s1", profile: "default", running: false, revision: 1, executionGeneration: 1,
            messageCount: 2, messages: rows, pending: [], info: .empty
        )
        state.load(snapshot, includesMessages: true)
        let messages = state.entries.compactMap { entry -> ChatMessage? in if case .message(let m) = entry { m } else { nil } }
        XCTAssertEqual(messages.map(\.text), ["Read it", "Done."])
        XCTAssertEqual(messages.map { $0.files.map(\.path) }, [["/c/docs/a.pdf"], ["/srv/out/chart.png"]])
        XCTAssertEqual(messages[1].files.first?.kind, .image)
    }

    func testComposerTriggersAndAttachments() {
        XCTAssertEqual(CompletionTrigger.detect(in: "/mo"), .slash("/mo"))
        XCTAssertNil(CompletionTrigger.detect(in: "/model big"), "arguments are not completed as commands")
        XCTAssertEqual(CompletionTrigger.detect(in: "look at @src/ma"), .path("src/ma"))
        XCTAssertNil(CompletionTrigger.detect(in: "plain text"))
        XCTAssertEqual(CompletionTrigger.apply("src/main.rs", to: "look at @src/ma", trigger: .path("src/ma")), "look at @src/main.rs")
        XCTAssertEqual(CompletionTrigger.apply("/model", to: "/mo", trigger: .slash("/mo")), "/model ")
        XCTAssertEqual(CompletionTrigger.apply("usage", to: "/us", trigger: .slash("/us")), "/usage ",
                       "complete.slash names a command without its slash; the typed one stays")

        XCTAssertEqual(ComposerAttachment(filename: "shot.PNG", data: Data([1])).kind, .image)
        XCTAssertEqual(ComposerAttachment(filename: "paper.pdf", data: Data([1])).kind, .pdf)
        let notes = ComposerAttachment(filename: "notes.md", data: Data("hi".utf8))
        XCTAssertEqual(notes.kind, .file)
        XCTAssertEqual(notes.dataURL, "data:text/plain;base64,aGk=")
    }

    func testReloadAdoptsExistingMessageIdsAndDropsRemovedEntries() {
        var state = SessionState(ref: ref, profile: "default")
        let initialRows = [
            TranscriptMessage(role: "user", text: "Hello", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 1, rowId: 1, displayKind: nil),
            TranscriptMessage(role: "assistant", text: "Hi there", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 2, rowId: 2, displayKind: nil),
            TranscriptMessage(role: "user", text: "Deleted later", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 3, rowId: 3, displayKind: nil),
        ]
        let initialSnapshot = SessionSnapshot(
            sessionId: "s1", storedSessionId: "s1", profile: "default", running: false, revision: 1,
            executionGeneration: 1, messageCount: 3, messages: initialRows, pending: [], info: .empty
        )
        state.load(initialSnapshot, includesMessages: true)
        _ = state.appendUserMessage("Local prompt", operatorName: nil, attachments: [])
        state.appendNotice("Info line")
        let firstIds = state.entries.map(\.id)
        XCTAssertEqual(firstIds.count, 5)

        // Reload: row 1 kept, row 2 edited, row 3 deleted, local prompt now has rowId 9, plus a new reply.
        let reloadedRows = [
            TranscriptMessage(role: "user", text: "Hello", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 1, rowId: 1, displayKind: nil),
            TranscriptMessage(role: "assistant", text: "Hi there (edited)", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 2, rowId: 2, displayKind: nil),
            TranscriptMessage(role: "user", text: "Local prompt", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 4, rowId: 9, displayKind: nil),
            TranscriptMessage(role: "assistant", text: "Brand new", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: 5, rowId: 10, displayKind: nil),
        ]
        let reloadSnapshot = SessionSnapshot(
            sessionId: "s1", storedSessionId: "s1", profile: "default", running: false, revision: 2,
            executionGeneration: 1, messageCount: 4, messages: reloadedRows, pending: [], info: .empty
        )
        state.load(reloadSnapshot, includesMessages: true)

        XCTAssertEqual(state.entries.count, 4)
        XCTAssertEqual(state.entries[0].id, firstIds[0])
        XCTAssertEqual(state.entries[1].id, firstIds[1])
        XCTAssertEqual(state.entries[2].id, firstIds[3])
        XCTAssertNotEqual(state.entries[3].id, firstIds[2])
        if case .message(let edited) = state.entries[1] {
            XCTAssertEqual(edited.text, "Hi there (edited)")
        } else {
            XCTFail("expected edited assistant message")
        }
    }
}
