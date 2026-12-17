import Foundation
import HermesCore

// The Mono chat surface's decisions that are not drawing (sketch-chat README, owner decisions
// 2026-12-12): how the thread lays out turns, which actions a message offers, the pending-prompt
// bar, and the words the cards use. The rules shared with desktop and Android are the core's
// (`core/src/design/{duration,tool_runs,chat}.rs`); this file only feeds them and words them.
// Plain values, so the Linux harness tests them.

// MARK: - Thread layout

/// Where a row of the thread sits and what goes with it (README §1 Thread, §2 Assistant reply).
struct ChatRowLayout: Equatable, Sendable {
    enum Side: Equatable, Sendable {
        /// The owner's bubble, at the trailing edge.
        case user
        /// A part of Hermes's turn, full width.
        case assistant
        /// A notice, centred.
        case centred
    }

    enum Gap: Equatable, Sendable {
        /// The first row of the thread.
        case none
        /// Between turns (and around notices): 18 on iOS.
        case turn
        /// Between the parts of one turn: 10 on iOS.
        case part
        case review

        var points: Double {
            switch self {
            case .none: 0
            case .turn: ChatThreadLayout.turnGap
            case .part: ChatThreadLayout.partGap
            case .review: 6
            }
        }
    }

    let side: Side
    let gap: Gap
    /// The first assistant row of its turn: the owner header sits above it.
    let leadsTurn: Bool
    /// In the turn still running.
    let live: Bool
    /// A reply that ends its finished turn: the actions row (Copy · Retry · Branch · time) goes
    /// under it.
    let endsTurn: Bool
    /// The chat's newest reply: Retry is offered under it only.
    let newestReply: Bool
    var latestTurn = true
}

enum ChatThreadLayout {
    /// iOS: gap between turns / between parts of a turn (README §1).
    static let turnGap = 18.0
    static let partGap = 10.0
    static let assistantIndent = 0.0
    /// The space the owner's bubble leaves at the leading edge.
    static let bubbleInset = 48.0

    /// Each item's layout, in order. `running`: the chat's last turn is still running.
    static func rows(_ items: [TimelineItem], running: Bool) -> [ChatRowLayout] {
        let lastUser = items.lastIndex { $0.isUserMessage }
        let newestReply = items.lastIndex { $0.isReply }
        var layouts: [ChatRowLayout] = []
        layouts.reserveCapacity(items.count)
        var turnHasAssistantRow = false
        for (index, item) in items.enumerated() {
            let live = running && index > (lastUser ?? -1)
            let side = item.side
            var leads = false
            let gap: ChatRowLayout.Gap
            switch side {
            case .user:
                turnHasAssistantRow = false
                gap = .turn
            case .centred:
                if case .entry(.notice(let note)) = item, note.kind == .reviewSummary { gap = .review }
                else { gap = .turn }
            case .assistant:
                leads = !turnHasAssistantRow
                turnHasAssistantRow = true
                gap = leads ? .turn : .part
            }
            let endsTurn = item.isReply && !live && !hasLaterPart(items, after: index)
            layouts.append(ChatRowLayout(
                side: side, gap: index == 0 ? .none : gap, leadsTurn: leads, live: live,
                endsTurn: endsTurn, newestReply: index == newestReply, latestTurn: index > (lastUser ?? -1)
            ))
        }
        return layouts
    }

    /// A row added after the items (a waiting sudo card, the live reply): an assistant part of the
    /// last turn. `leads`: it is the turn's first part; `first`: the thread's first row.
    static func trailingRow(leads: Bool, first: Bool, live: Bool) -> ChatRowLayout {
        ChatRowLayout(side: .assistant, gap: first ? .none : (leads ? .turn : .part), leadsTurn: leads, live: live,
                      endsTurn: false, newestReply: false)
    }

    /// Whether a row added after `items` (the live reply, a waiting sudo card) is the first part of
    /// its turn, so the orb sits beside it.
    static func trailingRowLeadsTurn(_ items: [TimelineItem]) -> Bool {
        for item in items.reversed() {
            switch item.side {
            case .user: return true
            case .assistant: return false
            case .centred: continue
            }
        }
        return true
    }

    /// An assistant row after `index` and before the next owner's message.
    private static func hasLaterPart(_ items: [TimelineItem], after index: Int) -> Bool {
        var next = index + 1
        while next < items.count {
            switch items[next].side {
            case .user: return false
            case .assistant: return true
            case .centred: next += 1
            }
        }
        return false
    }
}

extension TimelineItem {
    var side: ChatRowLayout.Side {
        switch self {
        case .toolGroup: return .assistant
        case .entry(let entry):
            switch entry {
            case .message(let message): return message.role == .user ? .user : .assistant
            case .notice: return .centred
            case .tool, .approval, .clarify, .usage, .sideTask: return .assistant
            }
        }
    }

    /// An approval or a question still waiting: its state drives the prompt toast and header status.
    var isPendingPrompt: Bool {
        if case .entry(let entry) = self { return entry.isPendingRequest }
        return false
    }

    var isUserMessage: Bool {
        if case .entry(.message(let message)) = self { return message.role == .user }
        return false
    }

    /// A reply with words in it (not only reasoning or files).
    var isReply: Bool {
        if case .entry(.message(let message)) = self {
            return message.role == .assistant && !message.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return false
    }
}

// MARK: - Message actions (rule R7)

enum ChatMessageActions {
    /// What `message` offers: Copy (it has text); Rewind (the owner's stored message); Retry (the
    /// newest reply); Branch (a stored message), the last three while the chat is idle and
    /// connected.
    static func offered(for message: ChatMessage, newestReply: Bool, idle: Bool, connected: Bool) -> [ChatMessageAction] {
        messageActions(message: MessageActionsInput(
            role: message.role == .user ? .user : .assistant,
            hasText: !message.text.isEmpty,
            stored: message.rowId != nil,
            newestReply: newestReply,
            idle: idle,
            connected: connected
        ))
    }

    /// The words on the reply's actions row and in the bubble's menu (the approved mockups).
    static func title(_ action: ChatMessageAction, inMenu: Bool) -> String {
        switch action {
        case .copy: "Copy"
        case .rewind: "Rewind to here…"
        case .retry: "Retry"
        case .branch: inMenu ? "Branch from here" : "Branch"
        }
    }
}

// MARK: - Prompt toast (replaces rule R9 pending-prompt bar)

/// An unanswered prompt the turn waits on, in the thread's order.
struct ChatPendingPrompt: Equatable, Sendable {
    enum Content: Equatable, Sendable {
        case approval(ApprovalRequest)
        case clarify(ClarifyRequest)
        case secure(SecureInputRequest)
    }

    /// The card's row id (`approval-…`, `clarify-…`), or the sudo / secret request id.
    let id: String
    /// Unique arrival identity (includes approval occurrence and execution generation so a
    /// re-sent approval with the same `promptId` is recognised as a new prompt).
    let identity: String
    let kind: PendingPromptKind
    let content: Content
}

enum ChatPendingPrompts {
    /// The chat's unanswered prompts across all four kinds (approval, clarify, sudo, secret) in
    /// one shared arrival order, oldest first. Prompts constructed without an arrival sequence
    /// (`arrivalOrder == 0`, e.g. static fixtures) keep entries order followed by secure inputs.
    static func prompts(entries: [TimelineEntry], secureInputs: [SecureInputRequest]) -> [ChatPendingPrompt] {
        var collected: [(order: UInt64, index: Int, prompt: ChatPendingPrompt)] = []
        for entry in entries {
            switch entry {
            case .approval(let request) where request.resolution == nil:
                collected.append((
                    order: request.arrivalOrder,
                    index: collected.count,
                    prompt: ChatPendingPrompt(
                        id: request.id,
                        identity: request.toastIdentity,
                        kind: .approval,
                        content: .approval(request)
                    )
                ))
            case .clarify(let request) where request.resolution == nil:
                collected.append((
                    order: request.arrivalOrder,
                    index: collected.count,
                    prompt: ChatPendingPrompt(
                        id: request.id,
                        identity: "clarify:\(request.requestId)",
                        kind: .clarify,
                        content: .clarify(request)
                    )
                ))
            default:
                break
            }
        }
        for request in secureInputs {
            let kind: PendingPromptKind = switch request.kind {
            case .sudo: .sudo
            case .secret: .secret
            }
            collected.append((
                order: request.arrivalOrder,
                index: collected.count,
                prompt: ChatPendingPrompt(
                    id: request.requestId,
                    identity: "secure:\(request.requestId)",
                    kind: kind,
                    content: .secure(request)
                )
            ))
        }
        collected.sort { lhs, rhs in
            let lKey = lhs.order == 0 ? UInt64.max : lhs.order
            let rKey = rhs.order == 0 ? UInt64.max : rhs.order
            if lKey != rKey { return lKey < rKey }
            return lhs.index < rhs.index
        }
        return collected.map(\.prompt)
    }

    /// The top prompt toast for the open chat's unanswered prompts (oldest first), or nil when
    /// nothing waits.
    static func toast(_ prompts: [ChatPendingPrompt], minimised: Bool) -> (toast: PromptToast, prompt: ChatPendingPrompt)? {
        guard let resolved = promptToast(prompts: prompts.map(\.kind), minimised: minimised),
              prompts.indices.contains(Int(resolved.target))
        else { return nil }
        return (resolved, prompts[Int(resolved.target)])
    }

    /// Head-row title for `kind` (and minimised pill title when `count == 1`).
    static func title(_ kind: PendingPromptKind) -> String {
        promptToastTitle(kind: kind)
    }

    /// "1 of N" when more than one prompt waits; nil when one.
    static func countWords(_ toast: PromptToast) -> String? {
        promptToastCountWords(toast: toast)
    }

    /// "N waiting for you" when more than one waits, or the kind's title when one waits.
    static func pillWords(_ toast: PromptToast) -> String {
        promptToastPillWords(toast: toast)
    }

    /// Whether the toast stays minimised after the open count changes (a new prompt expands it).
    static func minimisedAfter(previousCount: Int, count: Int, minimised: Bool) -> Bool {
        promptToastMinimisedAfter(
            previousCount: UInt32(clamping: previousCount),
            count: UInt32(clamping: count),
            minimised: minimised
        )
    }

    /// The SF Symbol for `kind` inside the toast's warning glyph badge and compact transcript row.
    static func symbol(_ kind: PendingPromptKind) -> String {
        switch kind {
        case .approval: "shield"
        case .clarify: "questionmark.circle"
        case .sudo, .secret: "lock"
        }
    }
}

// MARK: - Approval (rule R8)

/// An approval answer sent from this app that the gateway has not confirmed yet.
enum ApprovalAnswer: Equatable, Sendable {
    /// On its way: the pressed button shows a ring.
    case sending(String)
    /// It did not go: the card says so and offers Retry.
    case failed(String)

    var sendingChoice: String? {
        if case .sending(let choice) = self { return choice }
        return nil
    }

    var failedChoice: String? {
        if case .failed(let choice) = self { return choice }
        return nil
    }
}

enum ApprovalWords {
    static let title = "Approval required"
    static func subtitle(owner: String) -> String { "\(owner) wants to run a command that needs your permission." }
    static let notSent = "Your answer was not sent."
    static let showFull = "Show full request"

    /// The phone's 2 × 2 grid (R8): Reject · Allow once / Allow for session · Always allow, only
    /// the choices the gateway offers; Allow once is the primary.
    static func buttons(_ choices: [String]) -> [ApprovalButton] {
        approvalButtons(choices: choices, layout: .grid)
    }

    static func label(_ kind: ApprovalChoiceKind) -> String {
        switch kind {
        case .once: "Allow once"
        case .session: "Allow for session"
        case .always: "Always allow"
        case .deny: "Reject"
        }
    }

    /// The settled row's words.
    static func resolved(_ choice: String) -> String {
        switch choice {
        case "once": "Allowed once"
        case "session": "Allowed for this session"
        case "always": "Always allowed"
        case "deny": "Rejected"
        case ApprovalRequest.settled: "Answered elsewhere"
        default: "Answered: \(choice)"
        }
    }

    /// Lines the command shows before it folds behind "Show full request" (rule R5).
    static var foldedLines: Int { Int(approvalCommandFoldedLines()) }
}

// MARK: - Clarify (rule R11)

enum ClarifyWords {
    static let title = "Hermes needs more information"
    static let other = "Something else…"
    static let placeholder = "Your answer"

    /// One question, single choice, with choices and nothing saved: a tap on a choice answers it.
    static func isQuickPick(_ request: ClarifyRequest) -> Bool {
        clarifyQuickPick(questions: request.questions, anyLocked: !request.locked.isEmpty)
    }

    /// "1 question · a choice answers it", "1 question", "3 questions".
    static func subtitle(_ request: ClarifyRequest) -> String {
        let count = request.questions.count
        if isQuickPick(request) { return "1 question · a choice answers it" }
        return count == 1 ? "1 question" : "\(count) questions"
    }
}

/// Platform-free draft state for answering a `ClarifyRequest`.
struct ClarifyDraft: Equatable, Sendable {
    enum PickOutcome: Equatable, Sendable {
        case none
        case submit([String: String])
        case lock(questionId: String, answer: String)
    }

    var selections: [String: Set<String>] = [:]
    var texts: [String: String] = [:]
    /// Choice questions whose "Something else…" field is open.
    var other: Set<String> = []

    mutating func restoreLocked(from request: ClarifyRequest) {
        for (qid, answer) in request.locked where texts[qid] == nil && selections[qid] == nil {
            let question = request.questions.first { $0.qid == qid }
            if question?.choices.isEmpty ?? true {
                texts[qid] = answer
            } else {
                selections[qid] = Set(answer.components(separatedBy: ", "))
            }
        }
    }

    mutating func pick(question: ClarifyQuestion, choice: String, in request: ClarifyRequest) -> PickOutcome {
        if question.multiSelect {
            var set = selections[question.qid] ?? []
            if set.contains(choice) { set.remove(choice) } else { set.insert(choice) }
            selections[question.qid] = set
            return .none
        }
        selections[question.qid] = [choice]
        other.remove(question.qid)
        if ClarifyWords.isQuickPick(request) {
            return .submit([question.qid: choice])
        } else if request.batch {
            return .lock(questionId: question.qid, answer: choice)
        }
        return .none
    }

    mutating func toggleOther(question: ClarifyQuestion) {
        if other.contains(question.qid) {
            other.remove(question.qid)
        } else {
            other.insert(question.qid)
            if !question.multiSelect { selections[question.qid] = [] }
        }
    }

    func answers(for request: ClarifyRequest) -> [String: String] {
        var out: [String: String] = [:]
        for question in request.questions {
            if let saved = request.locked[question.qid] {
                out[question.qid] = saved
            } else if question.choices.isEmpty || (other.contains(question.qid) && !question.multiSelect) {
                let trimmed = texts[question.qid]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                if !trimmed.isEmpty { out[question.qid] = trimmed }
            } else {
                // The gateway's order, not the set's; "Something else…" words last.
                var picked = question.choices.filter { selections[question.qid]?.contains($0) == true }
                if other.contains(question.qid),
                   let typed = texts[question.qid]?.trimmingCharacters(in: .whitespacesAndNewlines),
                   !typed.isEmpty {
                    picked.append(typed)
                }
                if !picked.isEmpty { out[question.qid] = picked.joined(separator: ", ") }
            }
        }
        return out
    }

    func isComplete(for request: ClarifyRequest) -> Bool {
        let given = answers(for: request)
        return request.questions.allSatisfy { given[$0.qid]?.isEmpty == false }
    }
}

// MARK: - Sudo and secrets

enum SecurePromptWords {
    static func title(_ request: SecureInputRequest) -> String {
        switch request.kind {
        case .sudo: "Sudo password required"
        case .secret: "Credential required"
        }
    }

    /// One line on where the value goes.
    static func detail(_ request: SecureInputRequest) -> String {
        switch request.kind {
        case .sudo: "It is sent to the agent running this command and cached for this session."
        case .secret(let envVar, let prompt):
            prompt.isEmpty ? (envVar.isEmpty ? "Hermes needs a credential to continue." : envVar) : prompt
        }
    }

    static func enter(_ request: SecureInputRequest) -> String {
        switch request.kind {
        case .sudo: "Enter password…"
        case .secret: "Enter credential…"
        }
    }
}

// MARK: - Tool cards

/// The kind glyph leading a tool card (README §2 Tool calls): `>_` a shell command, `</>` code, a
/// file, a fork for a delegated task, a checklist for the to-do list, a wrench otherwise.
enum ToolGlyph: Equatable, Sendable {
    case shell, code, file, delegation, todos, generic

    static func of(name: String, kind: ToolKind) -> ToolGlyph {
        switch kind {
        case .shell: return .shell
        case .code: return .code
        case .generic: break
        }
        switch name {
        case "delegate_task": return .delegation
        case "todo": return .todos
        case "read_file", "write_file", "patch", "edit_file", "search_files": return .file
        default: return .generic
        }
    }
}

enum ToolWords {
    /// "N steps" on a run's header.
    static func steps(_ count: Int) -> String { count == 1 ? "1 step" : "\(count) steps" }
    static let background = "background"

    /// A finished call's state words beside its glyph: "0.8s"; "exit 1 · 3.0s"; "Stopped · 4.2s".
    static func finished(_ state: ToolCallState, exitCode: Int64?, seconds: TimeInterval?) -> String {
        let time = seconds.map { ChatDuration.text($0, style: .finished) }
        switch state {
        case .running, .done:
            return time ?? ""
        case .failed:
            let exit = exitCode.map { "exit \($0)" }
            return [exit, time].compactMap { $0 }.joined(separator: " · ")
        case .stopped:
            return ["Stopped", time].compactMap { $0 }.joined(separator: " · ")
        }
    }

    /// A finished run's state words: "4.2s"; "1 failed · 9.2s"; "Stopped".
    static func run(_ header: ToolRunHeader) -> String {
        let total = header.totalSeconds.map { ChatDuration.text($0, style: .finished) }
        switch header.state {
        case .running, .done: return total ?? ""
        case .failed: return ["\(header.failed) failed", total].compactMap { $0 }.joined(separator: " · ")
        case .stopped: return "Stopped"
        }
    }

    /// "42%" while a running call reports progress.
    static func percent(_ value: Double) -> String { "\(Int(value.rounded()))%" }
}

/// An edit's diff in a tool card: "Changes · path" over its lines, each added, removed or as it was.
enum DiffWords {
    enum Change: Equatable, Sendable {
        case added
        case removed
        case context
    }

    /// "Changes · /etc/config/wireless", from the diff's `+++` line (else `---`), or "Changes".
    static func label(_ diff: String) -> String {
        guard let path = path(of: diff) else { return "Changes" }
        return "Changes · \(path)"
    }

    static func path(of diff: String) -> String? {
        let lines = MarkdownBlock.splitLines(diff)
        for prefix in ["+++ ", "--- "] {
            guard let line = lines.first(where: { $0.hasPrefix(prefix) }) else { continue }
            var path = String(line.dropFirst(prefix.count)).trimmingCharacters(in: .whitespaces)
            if let tab = path.firstIndex(of: "\t") { path = String(path[..<tab]) }
            if path.hasPrefix("a/") || path.hasPrefix("b/") { path = String(path.dropFirst(2)) }
            if !path.isEmpty, path != "/dev/null" { return path }
        }
        return nil
    }

    /// `@@`, `---` and `+++` lines: MUTED.
    static func isMeta(_ line: String) -> Bool {
        line.hasPrefix("@@") || line.hasPrefix("---") || line.hasPrefix("+++")
    }

    static func change(_ line: String) -> Change {
        if isMeta(line) { return .context }
        if line.hasPrefix("+") { return .added }
        if line.hasPrefix("-") { return .removed }
        return .context
    }
}

// MARK: - To-dos (rule R6)

enum TodoWords {
    /// "To-dos 2/4" and, folded, the item in progress.
    static func header(_ todos: [TodoItem]) -> (title: String, current: String?) {
        let progress = todoProgress(todos: todos)
        let current = progress.current.flatMap { todos.indices.contains(Int($0)) ? todos[Int($0)].content : nil }
        return ("To-dos \(progress.done)/\(progress.total)", current)
    }
}

// MARK: - Processes row (rule R10)

enum ProcessesWords {
    /// "1 process running", "2 processes · 1 agent running" (the core's `format_running_summary`).
    static func summary(processes: Int, agents: Int) -> String? {
        formatRunningSummary(
            processes: UInt32(processes), subagents: UInt32(agents),
            processNoun: "process", processPlural: "processes", agentNoun: "agent", agentPlural: "agents"
        )
    }

    /// The first process's short name and its time, whole seconds: "tcpdump · 14s".
    static func lead(name: String, seconds: TimeInterval?) -> String {
        guard let seconds else { return name }
        return "\(name) · \(ChatDuration.text(seconds, style: .whole))"
    }

    /// A command's program name: its first word, without a path.
    static func shortName(_ command: String) -> String {
        let first = command.split(whereSeparator: { $0 == " " || $0 == "\t" }).first.map(String.init) ?? command
        return first.split(separator: "/").last.map(String.init) ?? first
    }
}

// MARK: - Composer and empty chat

enum ChatWords {
    static let placeholder = "Message Hermes"
    static let runningPlaceholder = "Steer or queue…"
    static let newMessages = "New messages"
    static let emptyAsk = "What should we look at?"

    /// "Good morning", "Good afternoon" or "Good evening" by the hour.
    static func greeting(hour: Int) -> String {
        switch hour {
        case 5..<12: "Good morning"
        case 12..<18: "Good afternoon"
        default: "Good evening"
        }
    }

    /// "Your first message starts a chat on the “default” profile."
    static func firstMessage(profile: String) -> String {
        "Your first message starts a chat on the “\(profile)” profile."
    }
}
