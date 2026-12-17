import Foundation
import HermesCore

/// A session on one gateway. Session ids are only unique per gateway (two gateways may both
/// have an `s1`), so every session-scoped thing is keyed by this pair.
struct SessionRef: Hashable, Sendable {
    let gatewayId: String
    let sessionId: String
}

struct ChatMessage: Identifiable, Equatable, Sendable {
    enum Role: Sendable {
        case user
        case assistant
    }

    var id = UUID()
    let role: Role
    var text: String
    /// Reasoning / thinking that preceded this assistant segment (shown collapsed).
    var reasoning: String?
    /// Operator the user turn is attributed to (sent as the canonical `turn_author`).
    var operatorName: String?
    /// Labels of the files and images sent with a user turn.
    var attachments: [String] = []
    var date = Date()
    /// The durable transcript row (from a snapshot): what Rewind and Branch name. A message
    /// streamed live has none until the session is reloaded.
    var rowId: Int64?
    /// Files the text named, shown as files: a reply's `MEDIA:` tags, a messaging user's
    /// "[The user sent a document …]" notes (`pullingFiles`).
    var files: [MessageFile] = []
    /// A cron job's report the gateway copied into this chat (`cron_report` in the core): the
    /// job's name. Shown as a reply, since it is the job's Markdown, not the owner speaking.
    var cronJob: String?
    /// The owner sent it from this device in this session (`appendUserMessage`): only such a
    /// message springs up from the composer. In memory only: never persisted or sent.
    var sentHere = false
    /// How long the segment thought before its reply ("Thought for 4.2s"), measured while it
    /// streamed (`ThinkingClock`). In memory only: never persisted or sent; history has none.
    var thoughtFor: TimeInterval?
}

extension ChatMessage {
    /// The message with the files its text names taken out into `files` (`assistant_message_files`
    /// / `user_message_files` in the core).
    func pullingFiles() -> ChatMessage {
        let found = role == .assistant ? assistantMessageFiles(text: text) : userMessageFiles(text: text)
        guard !found.files.isEmpty else { return self }
        var message = self
        message.text = found.text
        message.files = found.files
        return message
    }
}

struct ToolCall: Identifiable, Equatable, Sendable {
    enum Status: Sendable {
        case running
        case completed
        case interrupted
    }

    let id: String
    /// The gateway's `tool_id` (empty when it sent none).
    let toolId: String
    let name: String
    let arguments: String
    var context: String?
    var preview: String?
    var progressMessage: String?
    var percent: Double?
    var output: String?
    var summary: String?
    /// Unified diff of a file edit (`tool.complete.inline_diff`).
    var inlineDiff: String?
    var todos: [TodoItem]?
    var status: Status = .running
    let startedAt = Date()
    var finishedAt: Date?
    /// The gateway's own measurement, when it sent one.
    var reportedDuration: TimeInterval?
    /// Loaded from history, where the gateway kept the call but not its result (the socket's
    /// display rows keep results of edit tools only; `session_history.py:342`).
    var resultNotStored = false

    var duration: TimeInterval? {
        reportedDuration ?? finishedAt.map { $0.timeIntervalSince(startedAt) }
    }
}

struct ApprovalRequest: Identifiable, Equatable, Sendable {
    let ref: SessionRef
    /// Canonical `prompt_id` (or a server request's id): what `respondApproval` names.
    let promptId: String
    /// Gateway execution generation, distinguishing a re-sent approval that reuses `promptId`.
    let executionGeneration: Int64?
    /// Per-session occurrence counter when a newer generation reuses `promptId`.
    let occurrence: Int
    /// Shared per-session arrival sequence across approvals, clarifies, and secure prompts.
    let arrivalOrder: UInt64
    let command: String
    let description: String
    /// Choices offered by the gateway (`once` / `session` / `always` / `deny`).
    let choices: [String]
    /// The choice sent back, `settled` when it was answered elsewhere or withdrawn.
    var resolution: String?

    init(
        ref: SessionRef,
        promptId: String,
        executionGeneration: Int64? = nil,
        occurrence: Int = 0,
        arrivalOrder: UInt64 = 0,
        command: String,
        description: String,
        choices: [String],
        resolution: String? = nil
    ) {
        self.ref = ref
        self.promptId = promptId
        self.executionGeneration = executionGeneration
        self.occurrence = occurrence
        self.arrivalOrder = arrivalOrder
        self.command = command
        self.description = description
        self.choices = choices
        self.resolution = resolution
    }

    var id: String { occurrence == 0 ? "approval-\(promptId)" : "approval-\(promptId)-\(occurrence)" }

    /// Unique arrival identity for the top prompt toast, including `occurrence` and
    /// `executionGeneration` so a re-sent approval with the same `promptId` is recognised as new.
    var toastIdentity: String {
        "approval:\(occurrence):\(promptId):\(executionGeneration.map(String.init) ?? "none")"
    }

    /// True when `incoming` is older than (or missing relative to) `current` and must be dropped.
    static func isStaleGeneration(_ incoming: Int64?, comparedTo current: Int64?) -> Bool {
        switch (current, incoming) {
        case (let cur?, let inc?): inc < cur
        case (.some, nil): true
        default: false
        }
    }

    static let settled = "settled"
}

struct ClarifyRequest: Identifiable, Equatable, Sendable {
    enum Resolution: Equatable, Sendable {
        case submitted([String: String])
        case cancelled
        /// Answered elsewhere, timed out or withdrawn.
        case settled
    }

    let ref: SessionRef
    let requestId: String
    let questions: [ClarifyQuestion]
    /// A batch form (answers locked per question, then submitted together).
    let batch: Bool
    /// Answers already locked on the gateway.
    var locked: [String: String] = [:]
    var resolution: Resolution?
    /// Shared per-session arrival sequence across approvals, clarifies, and secure prompts.
    var arrivalOrder: UInt64 = 0

    var id: String { "clarify-\(requestId)" }
}

/// A masked one-value prompt the turn waits on: the terminal tool's sudo password or a skill's
/// missing credential (`sudo` / `secret` server requests). Desktop shows each as a dialog for the
/// session on screen (`components/prompt-overlays.tsx` `SudoDialog`, `SecretDialog`); Cancel answers
/// an empty value.
struct SecureInputRequest: Identifiable, Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        /// The redacted command; empty when the agent named none.
        case sudo(command: String)
        case secret(envVar: String, prompt: String)
    }

    let ref: SessionRef
    let requestId: String
    let kind: Kind
    /// Shared per-session arrival sequence across approvals, clarifies, and secure prompts.
    var arrivalOrder: UInt64 = 0

    var id: String { "secure-\(requestId)" }

    /// Desktop's copy (`i18n/en.ts` `prompts.sudoTitle` … `secretPlaceholder`).
    var title: String {
        switch kind {
        case .sudo: "Administrator password"
        case .secret(let envVar, _): envVar.isEmpty ? "Secret required" : envVar
        }
    }

    var message: String {
        switch kind {
        case .sudo:
            "Review the command before entering your sudo password. Your password is sent to the agent running it and cached for this session."
        case .secret(_, let prompt): prompt.isEmpty ? "Hermes needs a credential to continue." : prompt
        }
    }

    var placeholder: String {
        switch kind {
        case .sudo: "sudo password"
        case .secret(let envVar, _): envVar.isEmpty ? "secret value" : envVar
        }
    }

    /// The command a sudo prompt is for (`nil` for a secret); "" when the agent named none.
    var command: String? {
        if case .sudo(let command) = kind { return command.trimmingCharacters(in: .whitespacesAndNewlines) }
        return nil
    }

    static let commandUnavailable = "This agent did not provide the command. Cancel if you cannot verify it in the conversation."

    /// Desktop lets a sudo password be sent empty (the gateway then runs nothing) but not a secret
    /// (`SecretDialog`: Send disabled while the value is empty).
    func canSend(_ value: String) -> Bool {
        if case .secret = kind { return !value.isEmpty }
        return true
    }
}

/// A server request this app has no way to answer. Nothing is sent back (another viewer, Hermes
/// Desktop, may answer it); the chat says what the turn waits for.
struct UnansweredRequest: Identifiable, Equatable, Sendable {
    let requestId: String
    let method: String
    var id: String { requestId }

    var message: String {
        "Hermes is waiting for a \(method) answer this app can't give; open the chat in Hermes Desktop or Stop."
    }
}

/// A `/btw` answer or a finished `/bg` task, as desktop's system row (`gateway-event/status.ts`
/// `btw.complete` / `background.complete`): a header, then the text.
struct SideTaskAnswer: Identifiable, Equatable, Sendable {
    var id = UUID()
    /// `btw` or `background`.
    let kind: String
    let taskId: String
    let question: String?
    let text: String
    var date = Date()

    /// `[btw "question" (task)]` / `[bg task]`, as desktop writes it.
    var header: String {
        if kind == "btw" {
            return "[btw\(question.map { " \"\($0)\"" } ?? "")\(taskId.isEmpty ? "" : " (\(taskId))")]"
        }
        return taskId.isEmpty ? "" : "[bg \(taskId)]"
    }
}

struct Notice: Identifiable, Equatable, Sendable {
    /// How it looks (rule R12): info (MUTED ⓘ), warning (WARNING △, MUTED words), error (DANGER
    /// octagon and words), stopped (MUTED square: the owner pressed Stop).
    enum Kind: Hashable, Sendable {
        case info
        case warning
        case error
        case stopped
        case reviewSummary
    }

    /// The notice the app leaves where the owner stopped a turn.
    static let stoppedText = "Stopped"

    var id = UUID()
    let kind: Kind
    let text: String
    /// What follows a gateway notice's first line (the command, its output), shown on a tap.
    var details: String?
    /// When the notice arrived live (nil for history), used by the review-summary arrival fade.
    var arrivedAt: Date? = nil
    var failure: TurnFailure? = nil
}

enum TimelineEntry: Identifiable, Equatable, Sendable {
    case message(ChatMessage)
    case tool(ToolCall)
    case approval(ApprovalRequest)
    case clarify(ClarifyRequest)
    case notice(Notice)
    case usage(UsageReport)
    case sideTask(SideTaskAnswer)

    var id: String {
        switch self {
        case .message(let m): "message-\(m.id.uuidString)"
        case .tool(let t): t.id
        case .approval(let a): a.id
        case .clarify(let c): c.id
        case .notice(let n): "notice-\(n.id.uuidString)"
        case .usage(let report): "usage-\(report.id.uuidString)"
        case .sideTask(let answer): "side-\(answer.id.uuidString)"
        }
    }

    var isPendingRequest: Bool {
        switch self {
        case .approval(let a): a.resolution == nil
        case .clarify(let c): c.resolution == nil
        default: false
        }
    }
}

extension ChatMessage {
    /// Reasoning with no reply text and no files of its own: between two calls it is a step of
    /// their run (rule R2).
    var isThought: Bool {
        role == .assistant && cronJob == nil && files.isEmpty
            && text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && reasoning?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
    }
}

extension ToolCall {
    /// What the card shows (rule R4): running, done, failed (an error or a non-zero exit) or
    /// stopped (the owner pressed Stop).
    var callState: ToolCallState {
        let view = ToolPresentation.cached(self)
        let status: ToolCallStatus = switch self.status {
        case .running: .running
        case .completed: .completed
        case .interrupted: .interrupted
        }
        return toolCallState(status: status, exitCode: view.exitCode, errorText: view.errorText)
    }

    /// How long the call took, when something measured it. History keeps no times (its calls are
    /// dated by their row, not their start), so those have none.
    var measuredDuration: TimeInterval? {
        guard !resultNotStored, let duration, duration > 0 else { return nil }
        return duration
    }
}

/// One step of a run of calls: a call, or a thought between two of its calls (rule R2).
enum ToolRunPart: Identifiable, Equatable, Sendable {
    case tool(ToolCall)
    case thought(ChatMessage)

    var id: String {
        switch self {
        case .tool(let tool): tool.id
        case .thought(let message): "message-\(message.id.uuidString)"
        }
    }
}

/// A run of consecutive tool calls (and the thoughts between them) as one collapsible card, or a
/// lone call as its own card (rules R2, R3). The core decides which parts make a run.
struct ToolCallGroup: Identifiable, Equatable, Sendable {
    /// The run's steps in order: its calls and the thoughts between them.
    let parts: [ToolRunPart]
    /// The run's calls in order.
    let tools: [ToolCall]

    init(parts: [ToolRunPart]) {
        self.parts = parts
        tools = parts.compactMap { part -> ToolCall? in
            if case .tool(let tool) = part { return tool }
            return nil
        }
    }

    init(tools: [ToolCall]) {
        self.init(parts: tools.map(ToolRunPart.tool))
    }

    /// Keyed by the first tool's id so subsequent tools joining the same contiguous run update the
    /// existing row in place instead of recreating it.
    var id: String { "tool-group-\(tools.first?.id ?? "")" }
    var latest: ToolCall { tools[tools.count - 1] }
    /// Calls in the run ("N steps").
    var count: Int { tools.count }
    var isRunning: Bool { tools.contains { $0.status == .running } }
    var isInterrupted: Bool { !isRunning && tools.contains { $0.status == .interrupted } }

    var totalDuration: TimeInterval? {
        guard !isRunning else { return nil }
        let durations = tools.compactMap { $0.resultNotStored ? nil : $0.duration }
        guard !durations.isEmpty else { return nil }
        return durations.reduce(0, +)
    }

    /// What the run's header shows (rule R3): the call it names (the newest running one, else the
    /// last), its state (running › stopped › failed › done), how many failed, and the total.
    /// `endsRunningTurn`: the run is the last row of a turn still running, so it stays live.
    func header(endsRunningTurn: Bool) -> ToolRunHeader {
        toolRunHeader(
            calls: tools.map { ToolRunStep(state: $0.callState, durationSeconds: $0.measuredDuration, percent: $0.percent) },
            endsRunningTurn: endsRunningTurn
        )
    }

    /// The call the header names.
    func lead(_ header: ToolRunHeader) -> ToolCall {
        let index = Int(header.lead)
        return tools.indices.contains(index) ? tools[index] : latest
    }
}

/// A rendered chat timeline row: either a single non-tool entry or a coalesced run of tool calls.
enum TimelineItem: Identifiable, Equatable, Sendable {
    case entry(TimelineEntry)
    case toolGroup(ToolCallGroup)

    var id: String {
        switch self {
        case .entry(let entry): entry.id
        case .toolGroup(let group): group.id
        }
    }

    var isToolGroup: Bool {
        if case .toolGroup = self { true } else { false }
    }
}

extension TimelineEntry {
    /// What the core's run grouping sees of this entry (rule R2).
    var runPartKind: TimelinePartKind {
        switch self {
        case .tool: return .toolCall
        case .message(let message) where message.isThought: return .thought
        default: return .other
        }
    }

    /// The thread's rows (the core's `timeline_rows`, rule R2): two or more consecutive calls,
    /// with the thoughts between them, are one run; a lone call is its own card; every other entry
    /// is a row of its own, in order.
    static func grouped(_ entries: [TimelineEntry]) -> [TimelineItem] {
        guard !entries.isEmpty else { return [] }
        let rows = timelineRows(parts: entries.map(\.runPartKind))
        var items: [TimelineItem] = []
        items.reserveCapacity(rows.count)
        for row in rows {
            let first = Int(row.first)
            let end = min(entries.count, first + Int(row.count))
            guard first < end else { continue }
            if row.kind == .toolRun {
                let parts = entries[first..<end].compactMap { entry -> ToolRunPart? in
                    switch entry {
                    case .tool(let tool): return .tool(tool)
                    case .message(let message): return .thought(message)
                    default: return nil
                    }
                }
                items.append(.toolGroup(ToolCallGroup(parts: parts)))
            } else if case .tool(let tool) = entries[first] {
                items.append(.toolGroup(ToolCallGroup(tools: [tool])))
            } else {
                items.append(.entry(entries[first]))
            }
        }
        return items
    }

    /// Keep existing row identities when a history snapshot replaces the timeline (`resync`,
    /// cached open), mirroring Android's `adoptingIds`. Live content and ordering always win.
    static func adoptingIds(from previous: [TimelineEntry], into live: [TimelineEntry]) -> [TimelineEntry] {
        guard !previous.isEmpty, !live.isEmpty else { return live }
        var byRow: [MessageRowKey: ChatMessage] = [:]
        var byText: [EntryTextKey: [TimelineEntry]] = [:]
        var byTextHead: [EntryTextKey: Int] = [:]

        func appendPool(_ key: EntryTextKey, _ entry: TimelineEntry) {
            byText[key, default: []].append(entry)
        }
        func popPool(_ key: EntryTextKey) -> TimelineEntry? {
            guard let list = byText[key] else { return nil }
            let idx = byTextHead[key, default: 0]
            guard idx < list.count else { return nil }
            byTextHead[key] = idx + 1
            return list[idx]
        }

        for entry in previous {
            switch entry {
            case .message(let m):
                if let rowId = m.rowId {
                    let key = MessageRowKey(isUser: m.role == .user, rowId: rowId)
                    if byRow[key] == nil { byRow[key] = m }
                } else {
                    appendPool(.message(isUser: m.role == .user, text: m.text), entry)
                }
            case .notice(let n):
                appendPool(.notice(n.kind, n.text), entry)
            case .sideTask(let s):
                appendPool(.sideTask(s.taskId, s.text), entry)
            case .tool, .approval, .clarify, .usage:
                break
            }
        }

        var adopted: [TimelineEntry] = []
        adopted.reserveCapacity(live.count)
        for entry in live {
            switch entry {
            case .message(var m):
                let matchByRow: ChatMessage? = m.rowId.flatMap {
                    byRow.removeValue(forKey: MessageRowKey(isUser: m.role == .user, rowId: $0))
                }
                if let prev = matchByRow {
                    m.id = prev.id
                    adopted.append(.message(m))
                } else if case .message(let prev)? = popPool(.message(isUser: m.role == .user, text: m.text)) {
                    m.id = prev.id
                    adopted.append(.message(m))
                } else {
                    adopted.append(entry)
                }
            case .notice(var n):
                if case .notice(let prev)? = popPool(.notice(n.kind, n.text)) {
                    n.id = prev.id
                    adopted.append(.notice(n))
                } else {
                    adopted.append(entry)
                }
            case .sideTask(var s):
                if case .sideTask(let prev)? = popPool(.sideTask(s.taskId, s.text)) {
                    s.id = prev.id
                    adopted.append(.sideTask(s))
                } else {
                    adopted.append(entry)
                }
            case .tool, .approval, .clarify, .usage:
                adopted.append(entry)
            }
        }

        var seenIds = Set<String>()
        seenIds.reserveCapacity(adopted.count)
        for entry in adopted {
            if !seenIds.insert(entry.id).inserted {
                return live
            }
        }
        return adopted
    }
}

private struct MessageRowKey: Hashable {
    let isUser: Bool
    let rowId: Int64
}

private enum EntryTextKey: Hashable {
    case message(isUser: Bool, text: String)
    case notice(Notice.Kind, String)
    case sideTask(String, String)
}

enum JSONText {
    /// Pretty-printed form of a JSON object/array; anything else is returned unchanged.
    static func pretty(_ text: String) -> String {
        guard let object = try? JSONSerialization.jsonObject(with: Data(text.utf8)),
              let formatted = pretty(object: object)
        else { return text }
        return formatted
    }

    /// Pretty-prints an already-parsed JSON object/array without re-parsing its source string.
    static func pretty(object: Any) -> String? {
        guard JSONSerialization.isValidJSONObject(object),
              let data = try? JSONSerialization.data(
                  withJSONObject: object,
                  options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
              )
        else { return nil }
        return String(data: data, encoding: .utf8)
    }
}
