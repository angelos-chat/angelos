import Foundation
import HermesCore
import Observation

/// What a session's title, tab and sidebar row show (`HermesAppModel.sessionMarks`): unlike
/// `SessionState`, it stays equal while a reply streams, so those views don't redraw per chunk.
struct SessionMark: Equatable, Sendable {
    var title: String?
    var isRunning: Bool
    var endsInError: Bool
    var pendingRequests: Int
    var unread: Bool
    /// The sudo / secret prompt to show, held back while a stopped turn winds down (`interrupted`).
    var secureInput: SecureInputRequest?

    init(_ state: SessionState) {
        title = state.title
        isRunning = state.isRunning
        if case .notice(let notice)? = state.entries.last { endsInError = notice.kind == .error }
        else { endsInError = false }
        pendingRequests = state.pendingRequestCount
        unread = state.unread
        secureInput = state.interrupted ? nil : state.shownSecureInputs.first
    }
}

/// Per-session observable projection for SwiftUI views. Because `@Observable` tracks property
/// reads on this reference type independently, mutating `streamingText` or `streamingReasoning`
/// invalidates only the streaming bubble—leaving the transcript `ForEach`, tool cards, composer,
/// status bar, and split panes untouched.
@MainActor
@Observable
final class SessionBox {
    let ref: SessionRef
    var profile: String
    var title: String?
    var entries: [TimelineEntry]
    var groupedItems: [TimelineItem]
    var hasRunningTools: Bool
    var streamingReasoning: String
    /// Incremental streaming Markdown state split into settled blocks (changed only when a block
    /// closes) and the active tail (tracked by O(1) revision counters so chunk ingestion never
    /// rebuilds or compares `tail`/`tailBlocks` or aliases `SessionState.streamingText`).
    var streamingSettledBlocks: [MarkdownBlock] = []
    var streamingTailIsParagraph = true
    var hasStreamingTail = false
    var streamingSpacing: CGFloat = 8
    /// Flips only when streaming text transitions between empty and non-empty.
    var hasStreamingText: Bool
    /// Flips only when streaming text/reasoning transitions between empty and non-empty, so
    /// `ChatView` can check it without subscribing to every streamed chunk.
    var hasStreamingContent: Bool
    /// The segment's thinking clock (`SessionState.thinkingClock`): changes only at a segment's
    /// start, its first reply text and its commit.
    var thinkingClock: ThinkingClock
    /// O(1) revision counters observed by computed `streamingText`, `streamingTail`, and
    /// `streamingTailBlocks` getters so SwiftUI only pulls the open block on render frames.
    private(set) var streamingTextRevision: UInt64 = 0
    private(set) var streamingTailRevision: UInt64 = 0

    var streamingText: String {
        _ = streamingTextRevision
        return streamingTextBuffer
    }

    var streamingTail: String {
        _ = streamingTailRevision
        return streamingMarkdown.tail
    }

    var streamingTailBlocks: [MarkdownBlock] {
        _ = streamingTailRevision
        return streamingMarkdown.tailBlocks
    }

    /// Cumulative streaming-parser work units for O(chunk) regression tests.
    internal var streamingWorkUnits: Int {
        streamingMarkdown.workUnits
    }
    var isRunning: Bool
    var info: SessionInfoUpdate
    var usage: UsageInfo?
    var pending: [PendingSubmission]
    var queued: [PendingSubmission]
    var todos: [TodoItem]
    var statusLine: String?
    var historyLoaded: Bool
    var historyLoading: Bool
    var historyLoadError: String?
    var lastLocalPromptId: String?
    var olderCursor: String?
    var unansweredRequests: [UnansweredRequest]
    /// Sudo / secret prompts waiting, as their cards show them (none while a stopped turn winds
    /// down, `SessionState.interrupted`).
    var pendingSecureInputs: [SecureInputRequest]
    /// Those whose sheet the owner put away.
    var hiddenSecureInputs: Set<String>

    @ObservationIgnored private var syncedEntriesRevision: UInt64
    @ObservationIgnored private var syncedStreamingRevision: UInt64
    @ObservationIgnored private var syncedStreamingResetGeneration: UInt64
    @ObservationIgnored private var syncedStreamingUTF8Count: Int
    @ObservationIgnored private var syncedSettledRevision = 0
    @ObservationIgnored private var syncedSettledCount = 0
    @ObservationIgnored private var streamingMarkdown = StreamingMarkdownState()
    /// Append-only local copy of streamed text so `SessionState.streamingText` remains uniquely
    /// referenced (preventing O(N) copy-on-write on every `.messageDelta`).
    @ObservationIgnored private var streamingTextBuffer = ""

    init(_ state: SessionState) {
        ref = state.ref
        profile = state.profile
        title = state.title
        entries = state.entries
        groupedItems = state.groupedItems
        hasRunningTools = state.hasRunningTools
        streamingReasoning = state.streamingReasoning
        hasStreamingText = !state.streamingText.isEmpty
        hasStreamingContent = !state.streamingText.isEmpty || !state.streamingReasoning.isEmpty
        thinkingClock = state.thinkingClock
        isRunning = state.isRunning
        info = state.info
        usage = state.usage
        pending = state.pending
        queued = state.queued
        todos = state.todos
        statusLine = state.statusLine
        historyLoaded = state.historyLoaded
        historyLoading = state.historyLoading
        historyLoadError = state.historyLoadError
        lastLocalPromptId = state.lastLocalPromptId
        olderCursor = state.olderCursor
        unansweredRequests = state.unansweredRequests
        pendingSecureInputs = state.interrupted ? [] : state.secureInputs
        hiddenSecureInputs = state.hiddenSecureInputs
        syncedEntriesRevision = state.entriesRevision
        syncedStreamingRevision = state.streamingRevision
        syncedStreamingResetGeneration = state.streamingResetGeneration
        syncedStreamingUTF8Count = state.streamingText.utf8.count
        if !state.streamingText.isEmpty {
            // Materialize an independent buffer so `state.streamingText` keeps refcount == 1.
            streamingTextBuffer = String(decoding: state.streamingText.utf8, as: UTF8.self)
            streamingMarkdown.replace(with: state.streamingText)
        }
        publishStreamingMarkdown(tailChanged: !state.streamingText.isEmpty, resetSettled: true)
    }

    private func syncStreamingText(from state: SessionState) {
        guard syncedStreamingRevision != state.streamingRevision else { return }
        syncedStreamingRevision = state.streamingRevision
        streamingTextRevision &+= 1
        let nextHasText = !state.streamingText.isEmpty
        if hasStreamingText != nextHasText { hasStreamingText = nextHasText }
        let newCount = state.streamingText.utf8.count
        var didReset = false
        if syncedStreamingResetGeneration == state.streamingResetGeneration,
           newCount >= syncedStreamingUTF8Count,
           let start = state.streamingText.utf8.index(
               state.streamingText.utf8.startIndex,
               offsetBy: syncedStreamingUTF8Count,
               limitedBy: state.streamingText.utf8.endIndex
           ) {
            if newCount > syncedStreamingUTF8Count {
                let delta = String(decoding: state.streamingText.utf8[start...], as: UTF8.self)
                streamingTextBuffer.append(delta)
                streamingMarkdown.append(delta)
            }
        } else {
            didReset = true
            syncedStreamingResetGeneration = state.streamingResetGeneration
            streamingTextBuffer = state.streamingText.isEmpty
                ? "" : String(decoding: state.streamingText.utf8, as: UTF8.self)
            streamingMarkdown.replace(with: state.streamingText)
        }
        syncedStreamingUTF8Count = newCount
        publishStreamingMarkdown(tailChanged: true, resetSettled: didReset)
    }

    private func publishStreamingMarkdown(tailChanged: Bool, resetSettled: Bool) {
        if resetSettled {
            syncedSettledRevision = streamingMarkdown.settledRevision
            if streamingMarkdown.settledBlocks.isEmpty {
                if !streamingSettledBlocks.isEmpty { streamingSettledBlocks = [] }
            } else {
                streamingSettledBlocks = Array(streamingMarkdown.settledBlocks)
            }
            syncedSettledCount = streamingSettledBlocks.count
        } else if syncedSettledRevision != streamingMarkdown.settledRevision {
            syncedSettledRevision = streamingMarkdown.settledRevision
            let count = streamingMarkdown.settledBlocks.count
            if count < syncedSettledCount {
                streamingSettledBlocks = Array(streamingMarkdown.settledBlocks)
            } else if count > syncedSettledCount {
                streamingSettledBlocks.append(contentsOf: streamingMarkdown.settledBlocks[syncedSettledCount..<count])
            }
            syncedSettledCount = count
        }
        let nextHasTail = streamingMarkdown.hasTail
        if hasStreamingTail != nextHasTail { hasStreamingTail = nextHasTail }
        let nextTailIsParagraph = streamingMarkdown.tailIsParagraph
        if streamingTailIsParagraph != nextTailIsParagraph { streamingTailIsParagraph = nextTailIsParagraph }
        let nextSpacing = streamingMarkdown.spacing
        if streamingSpacing != nextSpacing { streamingSpacing = nextSpacing }
        if tailChanged {
            streamingTailRevision &+= 1
        }
    }

    func sync(from state: SessionState) {
        if profile != state.profile { profile = state.profile }
        if title != state.title { title = state.title }
        if syncedEntriesRevision != state.entriesRevision {
            syncedEntriesRevision = state.entriesRevision
            entries = state.entries
            groupedItems = state.groupedItems
            hasRunningTools = state.hasRunningTools
        }
        syncStreamingText(from: state)
        if streamingReasoning != state.streamingReasoning { streamingReasoning = state.streamingReasoning }
        let nextHasStreaming = !state.streamingText.isEmpty || !state.streamingReasoning.isEmpty
        if hasStreamingContent != nextHasStreaming { hasStreamingContent = nextHasStreaming }
        if thinkingClock != state.thinkingClock { thinkingClock = state.thinkingClock }
        if isRunning != state.isRunning { isRunning = state.isRunning }
        if info != state.info { info = state.info }
        if usage != state.usage { usage = state.usage }
        if pending != state.pending {
            pending = state.pending
            queued = state.queued
        }
        if todos != state.todos { todos = state.todos }
        if statusLine != state.statusLine { statusLine = state.statusLine }
        if historyLoaded != state.historyLoaded { historyLoaded = state.historyLoaded }
        if historyLoading != state.historyLoading { historyLoading = state.historyLoading }
        if historyLoadError != state.historyLoadError { historyLoadError = state.historyLoadError }
        if lastLocalPromptId != state.lastLocalPromptId { lastLocalPromptId = state.lastLocalPromptId }
        if olderCursor != state.olderCursor { olderCursor = state.olderCursor }
        if unansweredRequests != state.unansweredRequests { unansweredRequests = state.unansweredRequests }
        let secure = state.interrupted ? [] : state.secureInputs
        if pendingSecureInputs != secure { pendingSecureInputs = secure }
        if hiddenSecureInputs != state.hiddenSecureInputs { hiddenSecureInputs = state.hiddenSecureInputs }
    }

    func syncStreamingOnly(from state: SessionState) {
        syncStreamingText(from: state)
        if streamingReasoning != state.streamingReasoning { streamingReasoning = state.streamingReasoning }
        let nextHasStreaming = !state.streamingText.isEmpty || !state.streamingReasoning.isEmpty
        if hasStreamingContent != nextHasStreaming { hasStreamingContent = nextHasStreaming }
        if thinkingClock != state.thinkingClock { thinkingClock = state.thinkingClock }
        if isRunning != state.isRunning { isRunning = state.isRunning }
    }
}

/// Everything the app knows about one session: its transcript, the turn being streamed, and the
/// live settings the gateway reports. `apply(_:)` folds the core's typed events into it; several
/// of these stream at once (one per open session, on any gateway).
struct SessionState: Sendable {
    let ref: SessionRef
    var profile: String
    var title: String?
    var entries: [TimelineEntry] = [] {
        didSet {
            entriesRevision &+= 1
            groupedItems = TimelineEntry.grouped(entries)
            var pendingCount = 0
            var anyRunningTool = false
            for entry in entries {
                if entry.isPendingRequest { pendingCount += 1 }
                if case .tool(let t) = entry, t.status == .running { anyRunningTool = true }
            }
            pendingEntryRequestCount = pendingCount
            hasRunningTools = anyRunningTool
        }
    }
    /// Monotonically bumped on every mutation to `entries` for O(1) change detection.
    private(set) var entriesRevision: UInt64 = 0
    /// Cached coalesced timeline items; updated only when `entries` mutates.
    private(set) var groupedItems: [TimelineItem] = []
    /// Cached count of `.approval` / `.clarify` entries awaiting resolution.
    private var pendingEntryRequestCount = 0
    /// Cached flag for whether any tool card in `entries` is currently `.running`.
    private(set) var hasRunningTools = false
    /// Assistant text of the segment being streamed, not yet committed to `entries`.
    private(set) var streamingText = ""
    /// Monotonically incremented whenever `streamingText` changes (appends or replacements).
    private(set) var streamingRevision: UInt64 = 0
    /// Incremented only when `streamingText` is reset or replaced (not on `.messageDelta` appends),
    /// letting `SessionBox` feed only the appended delta into `StreamingMarkdownState`.
    private(set) var streamingResetGeneration: UInt64 = 0
    /// Reasoning / thinking streamed for the current segment.
    var streamingReasoning = ""

    private mutating func appendStreamingText(_ delta: String) {
        guard !delta.isEmpty else { return }
        streamingText += delta
        streamingRevision &+= 1
    }

    private mutating func resetStreamingText(to text: String = "") {
        if text.isEmpty && streamingText.isEmpty { return }
        streamingText = text
        streamingRevision &+= 1
        streamingResetGeneration &+= 1
    }
    /// A turn is executing (from `message.start` to `message.complete`, or the owner's `running`).
    var isRunning = false
    var info = SessionInfoUpdate.empty
    /// The gateway's stored id for the session, when it reported one (project trees may list it).
    var storedSessionId: String?
    var usage: UsageInfo?
    /// The owner's pending admissions as it lists them, the running one (`started`) included.
    var pending: [PendingSubmission] = []
    /// The queue as shown: admissions still waiting behind the running turn. The one that has
    /// `started` is that turn, not a queued prompt (desktop `store/pending-submissions.ts`,
    /// `projectQueue`, drops `started` rows the same way). A prompt sent to an idle session is
    /// listed `queued` for a moment before it starts; with no `started` turn ahead of it nothing
    /// waits, and showing it flashed the queue panel open and shut under the chat on every send.
    var queued: [PendingSubmission] {
        guard pending.contains(where: { $0.status == "started" }) else { return [] }
        return pending.filter { $0.status != "started" && $0.status != "terminal" }
    }
    var todos: [TodoItem] = []
    /// The latest `status.update` / `tool.generating` line while a turn runs.
    var statusLine: String?
    /// The transcript was loaded from the gateway (`session.resume` with messages).
    var historyLoaded = false
    /// A history read (`resume` / `resync`) is currently in flight.
    var historyLoading = false
    /// Non-nil when `session.resume` failed while the gateway was connected, so `ChatView` can
    /// dismiss the skeleton and offer Retry instead of hanging.
    var historyLoadError: String?
    /// Only a local append changes this identity. Peer prompts and history leave it alone.
    var lastLocalPromptId: String?
    /// Cursor for older transcript pages (`session.transcript`).
    var olderCursor: String?
    /// Events were lost (replay gap): resume for an authoritative snapshot.
    var needsResync = false
    /// Something arrived while this session was not on screen.
    var unread = false
    /// Sudo / secret prompts waiting for an answer, oldest first (desktop parks them per session,
    /// `store/prompts.ts`; the sheet shows the first while the session is on screen).
    var secureInputs: [SecureInputRequest] = []
    /// Prompts whose sheet the owner put away (swiped down) without answering: their card stays in
    /// the thread and the pending bar brings the sheet back (README "Sudo password and secrets").
    var hiddenSecureInputs: Set<String> = []
    /// The prompts whose sheet may show: waiting and not put away.
    var shownSecureInputs: [SecureInputRequest] {
        hiddenSecureInputs.isEmpty ? secureInputs : secureInputs.filter { !hiddenSecureInputs.contains($0.requestId) }
    }
    /// Requests the turn waits on that this app cannot answer (`vault.*`, `preview.*`, …): shown
    /// as a notice, never answered, gone with their `request.cancel`.
    var unansweredRequests: [UnansweredRequest] = []
    /// The user pressed Stop and the stopped turn is not over yet (desktop's `interrupted`): sudo /
    /// secret prompts are kept but not shown, as the owner withdraws the stopped turn's at once
    /// (`session_server_requests.py:181-185`; desktop declines it, `server-requests.ts:286-294`).
    /// Lifted by `message.start`, `message.complete`, `running: false`, a snapshot and a send.
    var interrupted = false
    /// Whether the current turn streamed assistant text (so `message.complete`'s full text
    /// would duplicate it).
    private var turnStreamedText = false
    /// When the segment began and its reply text began: the live Thinking row counts from it and
    /// its committed message keeps how long it thought (in memory only).
    private(set) var thinkingClock = ThinkingClock()
    /// Monotonic counter shared across approvals, clarifies, and secure prompts so the toast
    /// always shows waiting prompts in true arrival order, oldest first.
    private var nextPromptArrivalOrder: UInt64 = 0

    private mutating func takePromptArrivalOrder() -> UInt64 {
        nextPromptArrivalOrder &+= 1
        return nextPromptArrivalOrder
    }

    init(ref: SessionRef, profile: String, title: String? = nil) {
        self.ref = ref
        self.profile = profile
        self.title = title
    }

    var pendingRequestCount: Int {
        pendingEntryRequestCount + secureInputs.count
    }

    var pendingNotificationCount: Int {
        pendingEntryRequestCount + (interrupted ? 0 : secureInputs.count)
    }

    var runningTools: [ToolCall] {
        guard hasRunningTools else { return [] }
        return entries.compactMap { entry -> ToolCall? in
            guard case .tool(let t) = entry, t.status == .running else { return nil }
            return t
        }
    }

    var lastFailure: TurnFailure? {
        guard case .notice(let notice)? = entries.last else { return nil }
        return notice.failure
    }

    private static func sameFailedTurn(_ old: [TimelineEntry], _ live: [TimelineEntry], boundary: Bool) -> Bool {
        func prompt(_ entries: [TimelineEntry]) -> ChatMessage? {
            for case .message(let message) in entries.reversed() where message.role == .user { return message }
            return nil
        }
        guard let before = prompt(old), let after = prompt(live) else {
            return boundary && prompt(old) == nil && prompt(live) == nil
        }
        if let row = before.rowId { return row == after.rowId }
        // A live send has no durable id yet. The adopted id distinguishes
        // repeated identical prompts when both are in the snapshot.
        return before.id == after.id || (before.text != after.text && !before.text.isEmpty && carries(after.text, before.text))
    }

    // MARK: - Snapshots

    /// Replace the transcript with the gateway's (opening a session, or a resync).
    mutating func load(_ snapshot: SessionSnapshot, includesMessages: Bool) {
        if includesMessages {
            lastLocalPromptId = nil
            let live = Self.entries(from: snapshot.messages, ref: ref)
            var restored = TimelineEntry.adoptingIds(from: entries, into: live)
            // A retry elsewhere can close the same prompt with a normal reply.
            // Only a failed_turn boundary or an open tail can retain its card.
            let tail = snapshot.messages.last
            let boundary = tail?.displayKind == "failed_turn"
            let answered = tail?.role == "assistant" && !boundary
                && tail?.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
            if case .notice(let note)? = entries.last, note.failure != nil,
               !answered, !snapshot.running, snapshot.profile == profile,
               Self.sameFailedTurn(entries, restored, boundary: boundary) {
                restored.append(.notice(note))
            }
            entries = restored
            historyLoaded = true
            historyLoadError = nil
            resetStreamingText()
            streamingReasoning = ""
            turnStreamedText = false
            thinkingClock = ThinkingClock()
        }
        profile = snapshot.profile
        if let stored = snapshot.storedSessionId, !stored.isEmpty { storedSessionId = stored }
        pending = snapshot.pending
        info = info.merged(with: snapshot.info)
        if let title = snapshot.info.title { self.title = title }
        isRunning = snapshot.running
        needsResync = false
        // The owner's own account of the session: whatever was stopped, a turn it lists now (and
        // its prompts) is not the stopped one's.
        interrupted = false
        // The history replaced the rows, cards included, and the core gives a card only once:
        // the ones the gateway still lists come back from the snapshot.
        if includesMessages {
            for event in snapshot.openPrompts { apply(event) }
        }
    }

    /// Older rows (a `session.transcript` page) go before what is shown.
    mutating func prepend(_ messages: [TranscriptMessage], cursor: String?) {
        entries.insert(contentsOf: Self.entries(from: messages, ref: ref), at: 0)
        olderCursor = cursor
    }

    static func entries(from messages: [TranscriptMessage], ref: SessionRef) -> [TimelineEntry] {
        var out: [TimelineEntry] = []
        out.reserveCapacity(messages.count)
        var usedToolIds = Set<String>()
        for row in messages {
            if row.displayKind == "hidden" { continue }
            if row.displayKind == "compaction" {
                out.append(.notice(Notice(kind: .info, text: "Earlier messages were compacted.")))
                continue
            }
            // What the gateway wrote itself (a process ended, the model changed, …) is neither the
            // owner speaking nor a reply.
            if row.role != "tool", let notice = gatewayNotice(message: row) {
                out.append(.notice(Notice(kind: .info, text: notice.title,
                                          details: notice.details.isEmpty ? nil : notice.details)))
                continue
            }
            let date = row.timestamp.map { Date(timeIntervalSince1970: $0) } ?? Date()
            switch row.role {
            case "user":
                // A cron job's report is the job's Markdown, not the owner speaking.
                if let report = cronReport(text: row.text) {
                    out.append(.message(ChatMessage(role: .assistant, text: report.text, date: date, rowId: row.rowId,
                                                    cronJob: report.jobName).pullingFiles()))
                } else {
                    out.append(.message(ChatMessage(role: .user, text: row.text, date: date, rowId: row.rowId).pullingFiles()))
                }
            case "assistant":
                guard !row.text.isEmpty || row.reasoning?.isEmpty == false else { continue }
                out.append(.message(ChatMessage(role: .assistant, text: row.text, reasoning: row.reasoning, date: date, rowId: row.rowId).pullingFiles()))
            case "tool":
                let id = uniqueToolEntryId("tool-\(row.toolCallId ?? UUID().uuidString)", used: &usedToolIds)
                var tool = ToolCall(
                    id: id,
                    toolId: row.toolCallId ?? "",
                    name: row.toolName ?? "tool",
                    arguments: row.toolArgs ?? "{}"
                )
                tool.context = row.toolContext
                tool.inlineDiff = row.inlineDiff
                if row.text.isEmpty && row.inlineDiff == nil {
                    tool.resultNotStored = true
                } else {
                    tool.output = row.text
                }
                tool.status = .completed
                tool.finishedAt = date
                out.append(.tool(tool))
            default:
                continue
            }
        }
        return out
    }

    /// `base`, or `base` with a counter when an entry already uses it (timeline ids must be unique).
    static func uniqueToolEntryId(_ base: String, in entries: [TimelineEntry]) -> String {
        var used = Set<String>()
        for entry in entries {
            if case .tool(let t) = entry { used.insert(t.id) }
        }
        return uniqueToolEntryId(base, used: &used)
    }

    private static func uniqueToolEntryId(_ base: String, used: inout Set<String>) -> String {
        if used.insert(base).inserted { return base }
        var n = 2
        while true {
            let candidate = "\(base)-\(n)"
            if used.insert(candidate).inserted { return candidate }
            n += 1
        }
    }

    // MARK: - Local actions

    /// Returns the new entry's id, so a send the gateway then refuses can take it back.
    @discardableResult
    mutating func appendUserMessage(_ text: String, operatorName: String?, attachments: [String]) -> String {
        var message = ChatMessage(role: .user, text: text, operatorName: operatorName, attachments: attachments)
        message.sentHere = true
        let entry = TimelineEntry.message(message)
        entries.append(entry)
        lastLocalPromptId = entry.id
        return entry.id
    }

    /// How often the gateway has the owner's message `text`: in the transcript, and waiting (queued,
    /// or started and not written there yet; `unknown` is a started one after the gateway's restart).
    func copies(of text: String) -> (written: Int, waiting: Int) {
        let owned = entries.compactMap { entry -> String? in
            guard case .message(let message) = entry, message.role == .user else { return nil }
            return message.text
        }
        // The gateway's own notes to the agent are stored as the owner's rows too.
        let startedIsWritten = owned.last { !$0.hasPrefix("[System:") }.map { Self.carries($0, text) } ?? false
        let waiting = pending.filter { prompt in
            guard prompt.status != "terminal", Self.carries(prompt.text, text) else { return false }
            return prompt.status == "queued" || !startedIsWritten
        }
        return (owned.filter { Self.carries($0, text) }.count, waiting.count)
    }

    /// What the gateway adds after a message it stores: where its pictures are
    /// (`agent/image_routing.py`) and what its `@` references hold (`agent/context_references.py`).
    private static let storedTails = [
        "\n\n[Image attached at: ", "\n\n[Image attached: ", "\n\n--- Context Warnings ---", "\n\n--- Attached Context ---",
    ]

    /// Whether `stored` is the message `text`: as sent, after the references of its files (`submit`
    /// puts them first), or before what the gateway adds. An empty `text` (files alone) matches any.
    static func carries(_ stored: String, _ text: String) -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        func matches(_ shown: some StringProtocol) -> Bool {
            let shown = shown.trimmingCharacters(in: .whitespacesAndNewlines)
            return shown == text || shown.hasSuffix("\n\n" + text)
        }
        if text.isEmpty || matches(stored) { return true }
        guard let tail = storedTails.compactMap({ stored.range(of: $0)?.lowerBound }).min() else { return false }
        return matches(stored[..<tail])
    }

    mutating func removeEntry(id: String) {
        guard let index = entries.lastIndex(where: { $0.id == id }) else { return }
        entries.remove(at: index)
        if lastLocalPromptId == id { lastLocalPromptId = nil }
    }

    mutating func appendNotice(_ text: String, kind: Notice.Kind = .info) {
        entries.append(.notice(Notice(kind: kind, text: text, arrivedAt: .now)))
    }

    /// Resolves only the exact captured approval row (`id`, `occurrence`, and
    /// `executionGeneration`) so a delayed response for an older generation can never settle a
    /// replacement row that reused the same `promptId`.
    @discardableResult
    mutating func resolveApproval(id: String, occurrence: Int, executionGeneration: Int64?, choice: String) -> Bool {
        guard let index = entries.firstIndex(where: { entry in
            guard case .approval(let a) = entry else { return false }
            return a.id == id && a.occurrence == occurrence && a.executionGeneration == executionGeneration
        }), case .approval(var a) = entries[index], a.resolution == nil else {
            return false
        }
        a.resolution = choice
        entries[index] = .approval(a)
        return true
    }

    mutating func resolveClarify(requestId: String, _ resolution: ClarifyRequest.Resolution) {
        update(id: "clarify-\(requestId)") { entry in
            if case .clarify(var c) = entry {
                c.resolution = resolution
                entry = .clarify(c)
            }
        }
    }

    mutating func lockClarify(requestId: String, questionId: String, answer: String) {
        update(id: "clarify-\(requestId)") { entry in
            if case .clarify(var c) = entry {
                c.locked[questionId] = answer
                entry = .clarify(c)
            }
        }
    }

    /// End the turn locally without waiting for `message.complete` (Stop, a lost connection).
    mutating func abandonTurn(note: String?, kind: Notice.Kind = .info) {
        flushStreaming()
        markRunningTools(.interrupted)
        isRunning = false
        statusLine = nil
        if let note { appendNotice(note, kind: kind) }
    }

    // MARK: - Stream events

    mutating func apply(_ event: SessionEvent) {
        switch event {
        case .messageStart:
            flushStreaming()
            thinkingClock.begin(at: Date())
            isRunning = true
            interrupted = false
            turnStreamedText = false
            statusLine = nil

        case .messageDelta(let text):
            isRunning = true
            if !text.isEmpty { thinkingClock.streamed(isText: true, at: Date()) }
            appendStreamingText(text)
            turnStreamedText = true

        case .reasoning(let channel, let text):
            if !text.isEmpty { thinkingClock.streamed(isText: false, at: Date()) }
            if channel == "available" {
                // The complete reasoning of the segment (a provider that does not stream it).
                streamingReasoning = text
            } else {
                streamingReasoning += text
            }

        case .messageInterim(let text, let alreadyStreamed):
            if alreadyStreamed {
                adoptStreamingText(reconcileStreamedReply(streamed: streamingText, finalText: text))
                flushStreaming()
            } else if adoptStreamingText(reconcileUnstreamedInterim(streamed: streamingText, interim: text)) {
                // The gateway counted none of it as streamed, yet it is the segment shown here.
                flushStreaming()
            } else if !text.isEmpty {
                flushStreaming()
                entries.append(.message(ChatMessage(role: .assistant, text: text).pullingFiles()))
                turnStreamedText = true
            }

        case .messageComplete(let text, let status, let reasoning, let error, let surface, _, let reason):
            interrupted = false
            var finalShown = false
            if !turnStreamedText, let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                resetStreamingText(to: text)
                finalShown = true
            } else if let text {
                finalShown = adoptStreamingText(reconcileStreamedReply(streamed: streamingText, finalText: text))
            }
            if streamingReasoning.isEmpty, let reasoning, !reasoning.isEmpty {
                streamingReasoning = reasoning
            }
            flushStreaming()
            if status == "interrupted" || status == "cancelled" {
                markRunningTools(.interrupted)
            }
            if status == "error" || error?.isEmpty == false || reason != nil {
                if !finalShown, let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    entries.append(.message(ChatMessage(role: .assistant, text: text).pullingFiles()))
                }
                let card = turnFailure(error: error, errorSurface: surface, failureReason: reason, text: text)
                let summary = card.body == error ? (card.body ?? card.title) : card.title
                entries.append(.notice(Notice(kind: .error, text: summary, arrivedAt: .now, failure: card)))
            }
            isRunning = false
            turnStreamedText = false
            statusLine = nil

        case .toolGenerating(let name):
            statusLine = name.isEmpty ? "Preparing a tool call…" : "Preparing \(name)…"

        case let .toolStart(toolId, name, context, arguments, preview):
            flushStreaming()
            isRunning = true
            statusLine = nil
            let base = "tool-\(toolId.isEmpty ? UUID().uuidString : toolId)"
            // A replayed start of a call already shown is ignored; a provider reusing the id of a
            // finished call (ids repeat across turns) gets a card of its own.
            if entries.contains(where: { if case .tool(let t) = $0 { t.id == base && t.status == .running } else { false } }) { return }
            var tool = ToolCall(
                id: Self.uniqueToolEntryId(base, in: entries),
                toolId: toolId,
                name: name,
                arguments: arguments
            )
            tool.context = context
            tool.preview = preview
            entries.append(.tool(tool))

        case let .toolProgress(toolId, name, message, percent):
            updateTool(toolId: toolId, name: name) { tool in
                if let message { tool.progressMessage = message }
                if let percent { tool.percent = percent }
            }

        case let .toolComplete(toolId, name, output, summary, inlineDiff, durationS, todos):
            updateTool(toolId: toolId, name: name) { tool in
                tool.output = output
                tool.summary = summary
                tool.inlineDiff = inlineDiff
                tool.todos = todos
                tool.status = .completed
                tool.finishedAt = Date()
                tool.reportedDuration = durationS
            }
            if let todos { self.todos = todos }
            // The last running tool is done: the next segment's thinking starts now.
            if isRunning, !hasRunningTools, streamingText.isEmpty, streamingReasoning.isEmpty {
                thinkingClock.begin(at: Date())
            }

        case .todoUpdated(let todos):
            self.todos = todos

        case .status(_, let text):
            statusLine = text.isEmpty ? nil : text

        case .title(let title):
            if !title.isEmpty { self.title = title }

        case .usage(let usage):
            self.usage = usage

        case .info(let update):
            info = info.merged(with: update)
            if let title = update.title, !title.isEmpty { self.title = title }
            if let running = update.running {
                if !running && isRunning {
                    flushStreaming()
                    statusLine = nil
                }
                // Nothing runs: the stopped turn is over.
                if !running { interrupted = false }
                isRunning = running
            }

        case .queueUpdated(let pending):
            self.pending = pending.filter { $0.status != "terminal" }

        case .otherClientPrompt(_, let text):
            // Another app sent it. Not flushed: a reply already streaming stays below it.
            entries.append(.message(ChatMessage(role: .user, text: text).pullingFiles()))

        case .approvalRequested(let prompt):
            var nextOccurrence = 0
            var replacing: (index: Int, order: UInt64)?
            if let existingIndex = entries.lastIndex(where: { entry in
                if case .approval(let a) = entry { return a.promptId == prompt.promptId }
                return false
            }), case .approval(let existing) = entries[existingIndex] {
                if existing.executionGeneration == prompt.executionGeneration
                    || ApprovalRequest.isStaleGeneration(prompt.executionGeneration, comparedTo: existing.executionGeneration) {
                    return
                }
                if existing.resolution == nil {
                    replacing = (existingIndex, existing.arrivalOrder)
                }
                nextOccurrence = existing.occurrence + 1
            }
            let request = ApprovalRequest(
                ref: ref,
                promptId: prompt.promptId,
                executionGeneration: prompt.executionGeneration,
                occurrence: nextOccurrence,
                arrivalOrder: replacing?.order ?? takePromptArrivalOrder(),
                command: prompt.command,
                description: prompt.description,
                choices: prompt.choices
            )
            if let replacing {
                entries[replacing.index] = .approval(request)
            } else {
                flushStreaming()
                entries.append(.approval(request))
            }

        case .clarifyRequested(let prompt):
            let request = ClarifyRequest(
                ref: ref, requestId: prompt.requestId, questions: prompt.questions,
                batch: prompt.batch, locked: prompt.answers, arrivalOrder: takePromptArrivalOrder()
            )
            guard !entries.contains(where: { $0.id == request.id }) else { return }
            flushStreaming()
            entries.append(.clarify(request))

        // Kept even after Stop (`interrupted`): the stopped turn's prompt goes with its
        // `request.cancel` within ~0.25 s, while a new turn's (re-delivered by a re-attach before
        // its `message.start`) must wait to be shown, not be lost. `presentedSecureInput` holds
        // them back while `interrupted`.
        case .sudoRequested(let prompt):
            addSecureInput(SecureInputRequest(
                ref: ref, requestId: prompt.requestId, kind: .sudo(command: prompt.command),
                arrivalOrder: takePromptArrivalOrder()
            ))

        case .secretRequested(let prompt):
            addSecureInput(SecureInputRequest(
                ref: ref, requestId: prompt.requestId, kind: .secret(envVar: prompt.envVar, prompt: prompt.prompt),
                arrivalOrder: takePromptArrivalOrder()
            ))

        case .serverRequestUnsupported(let requestId, let method):
            guard !unansweredRequests.contains(where: { $0.requestId == requestId }) else { return }
            unansweredRequests.append(UnansweredRequest(requestId: requestId, method: method))

        case .sideTaskComplete(let kind, let taskId, let question, let text):
            flushStreaming()
            entries.append(.sideTask(SideTaskAnswer(kind: kind, taskId: taskId, question: question, text: text)))

        case .promptSettled(let promptId):
            secureInputs.removeAll { $0.requestId == promptId }
            hiddenSecureInputs.remove(promptId)
            unansweredRequests.removeAll { $0.requestId == promptId }
            for index in entries.indices {
                if case .approval(var a) = entries[index], a.promptId == promptId, a.resolution == nil {
                    a.resolution = ApprovalRequest.settled
                    entries[index] = .approval(a)
                }
            }
            update(id: "clarify-\(promptId)") { entry in
                if case .clarify(var c) = entry, c.resolution == nil {
                    c.resolution = .settled
                    entry = .clarify(c)
                }
            }

        case .replayGap:
            needsResync = true

        case .notice(let level, let text):
            guard !text.isEmpty else { return }
            // The core reads the gateway's level (rule R12).
            let kind: Notice.Kind = switch noticeLevel(level: level) {
            case .error: .error
            case .warning: .warning
            case .reviewSummary: .reviewSummary
            case .info, .stopped: .info
            }
            let copy = kind == .reviewSummary ? reviewSummaryText(text: text).display : text
            if !copy.isEmpty { appendNotice(copy, kind: kind) }

        case .error(let message):
            flushStreaming()
            appendNotice(message, kind: .error)

        case .modelConfirmationRequired, .other:
            break

        case .subagent, .previewOpen, .previewClose, .agentTerminalOutput, .terminalClose:
            // The right rail's (`HermesAppModel.railDidReceive`), not the transcript's.
            break
        }
    }

    // MARK: - Helpers

    /// A re-delivered prompt (reconnect, re-attach) is the same card, not a second one.
    private mutating func addSecureInput(_ request: SecureInputRequest) {
        guard !secureInputs.contains(where: { $0.requestId == request.requestId }) else { return }
        secureInputs.append(request)
    }

    /// The gateway's own text of the segment being streamed, from the core's rule
    /// (`reconcileStreamedReply`): whitespace the stream lost comes back. Whether there was one.
    @discardableResult
    private mutating func adoptStreamingText(_ whole: String?) -> Bool {
        guard let whole else { return false }
        if whole != streamingText { resetStreamingText(to: whole) }
        return true
    }

    /// Commit the streamed segment (and its reasoning) as an assistant message.
    private mutating func flushStreaming() {
        let text = streamingText
        let reasoning = streamingReasoning
        resetStreamingText()
        streamingReasoning = ""
        let hasText = !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let hasReasoning = !reasoning.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        // Always, so the clock starts over for the next segment.
        let thoughtFor = thinkingClock.commit(hasReasoning: hasReasoning, at: Date())
        guard hasText || hasReasoning else { return }
        var message = ChatMessage(role: .assistant, text: hasText ? text : "", reasoning: hasReasoning ? reasoning : nil)
        message.thoughtFor = thoughtFor
        entries.append(.message(message.pullingFiles()))
    }

    private mutating func markRunningTools(_ status: ToolCall.Status) {
        entries = entries.map { entry in
            if case .tool(var t) = entry, t.status == .running {
                t.status = status
                t.finishedAt = Date()
                return .tool(t)
            }
            return entry
        }
    }

    /// Update the tool card for `toolId` (or, without an id, the newest running `name`).
    private mutating func updateTool(toolId: String, name: String, _ transform: (inout ToolCall) -> Void) {
        let index = entries.lastIndex { entry in
            guard case .tool(let t) = entry else { return false }
            return toolId.isEmpty ? (t.status == .running && (name.isEmpty || t.name == name)) : t.toolId == toolId
        }
        guard let index, case .tool(var tool) = entries[index] else { return }
        transform(&tool)
        entries[index] = .tool(tool)
    }

    private mutating func update(id: String, _ transform: (inout TimelineEntry) -> Void) {
        guard let index = entries.firstIndex(where: { $0.id == id }) else { return }
        transform(&entries[index])
    }
}
