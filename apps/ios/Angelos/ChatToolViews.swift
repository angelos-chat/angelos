import HermesCore
import SwiftUI

extension EnvironmentValues {
    /// Opens the chat's "Agents & processes" sheet (a background call's Processes link).
    @Entry var openProcesses: (() -> Void)? = nil
}

/// A run of tool calls in one card, or a lone call as its own card (rules R2, R3). Folded, a run
/// names the step running now (else the last) with its glyph and title, "N steps" and its state:
/// a live dot and the time since the run began (or its percent), ✓ and the total, "1 failed ·
/// total", or "Stopped"; under it, the step's progress line, else its command or preview. Opened:
/// every step in order, numbered, each opening like a card.
struct ToolGroupCard: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let group: ToolCallGroup
    /// The turn's status line, shown under the last card while the turn works past it.
    var trailingStatusLine: String?
    /// The card is the last row of a turn that still runs: it stays live.
    var turnIsRunning = false
    /// The chat has settled: a call starting from now on rises in (§7.9).
    var chatSettled = false
    @State private var isExpanded = false

    var body: some View {
        // A real container around the switch: a modifier on a `Group` would go to each branch, so
        // the card would arrive again when its second step joins.
        VStack(spacing: 0) {
            if group.count == 1 {
                ToolCallCard(tool: group.latest, trailingStatusLine: trailingStatusLine, turnIsRunning: turnIsRunning)
            } else {
                run
            }
        }
        .arrival(.rise, animates: ArrivalPolicy.toolRises(startedAt: group.tools[0].startedAt, running: group.isRunning, chatSettled: chatSettled, now: .now))
    }

    private var run: some View {
        let header = group.header(endsRunningTurn: turnIsRunning)
        let lead = group.lead(header)
        let view = ToolPresentation.cached(lead)
        return VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : Motion.spring) { isExpanded.toggle() }
            } label: {
                VStack(alignment: .leading, spacing: 0) {
                    ToolHeaderRow(
                        glyph: ToolGlyph.of(name: lead.name, kind: view.kind),
                        title: view.title,
                        tag: ToolWords.steps(group.count),
                        open: isExpanded
                    ) {
                        ToolStateMark(mark: runMark(header))
                    }
                    if !isExpanded, let line = subline(lead, view, header) {
                        ToolSubline(text: line.text, mono: line.mono)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")

            if isExpanded {
                steps
                    .transition(.opacity)
            }
        }
        .monoCard(radius: ShapeTokens.toolCardRadius)
    }

    /// The opened run: its steps, BORDER rules between them (indented after the first).
    private var steps: some View {
        var numbers: [String: Int] = [:]
        for (index, tool) in group.tools.enumerated() { numbers[tool.id] = index + 1 }
        return VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(group.parts.enumerated()), id: \.element.id) { index, part in
                Rectangle()
                    .fill(AppTheme.border)
                    .frame(height: 1)
                    .padding(.leading, index == 0 ? 0 : 13)
                switch part {
                case .tool(let tool):
                    ToolCallCard(tool: tool, stepNumber: numbers[tool.id], embedded: true)
                case .thought(let message):
                    ReasoningBlock(text: message.reasoning ?? "", isStreaming: false, thoughtFor: message.thoughtFor)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 4)
                }
            }
        }
    }

    private func runMark(_ header: ToolRunHeader) -> ToolStateMark.Mark {
        switch header.state {
        case .running: .running(start: group.tools[0].startedAt, percent: header.percent)
        case .stopped: .stopped(ToolWords.run(header))
        case .failed: .failed(ToolWords.run(header))
        case .done: .done(ToolWords.run(header))
        }
    }

    /// Folded: the lead's progress while it runs, the turn's status line while the turn works past
    /// the run, else the lead's command or preview.
    private func subline(_ lead: ToolCall, _ view: ToolPresentation, _ header: ToolRunHeader) -> (text: String, mono: Bool)? {
        if lead.status == .running, let message = lead.progressMessage, !message.isEmpty { return (message, false) }
        if header.state == .running, !group.isRunning, let status = trailingStatusLine?.trimmingCharacters(in: .whitespacesAndNewlines), !status.isEmpty {
            return (status, false)
        }
        if let command = view.command { return (ToolCallCard.commandLine(view, command), true) }
        if view.kind == .generic, let preview = ToolPresentation.preview(for: lead) { return (preview, true) }
        return nil
    }
}

/// One tool call (README §2 Tool calls). Folded: its glyph, title, state and time, and what it
/// ran; while it runs, its progress line under the header. Opened: labelled boxes (Command,
/// Arguments, Changes, Output or Result, Standard error), the error leading them, the to-do rows,
/// and a call left in the background.
struct ToolCallCard: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let tool: ToolCall
    var stepNumber: Int?
    /// A step inside a run's card: a row, not a card of its own.
    var embedded = false
    var trailingStatusLine: String?
    var turnIsRunning = false
    @State private var isExpanded = false

    var body: some View {
        let view = ToolPresentation.cached(tool)
        let state = tool.callState
        let content = VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : Motion.spring) { isExpanded.toggle() }
            } label: {
                VStack(alignment: .leading, spacing: 0) {
                    ToolHeaderRow(
                        stepNumber: stepNumber,
                        glyph: ToolGlyph.of(name: tool.name, kind: view.kind),
                        title: view.title,
                        tag: view.backgroundProcessId != nil ? ToolWords.background : nil,
                        open: isExpanded,
                        compact: embedded
                    ) {
                        ToolStateMark(mark: mark(state, view))
                    }
                    if let caption = caption(state) {
                        ToolSubline(text: caption, mono: false, numbered: stepNumber != nil)
                    } else if !isExpanded, !embedded, let command = view.command {
                        ToolSubline(text: Self.commandLine(view, command), mono: true)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")
            .accessibilityHint(isExpanded ? "Hides the details" : "Shows the command and its output")

            if isExpanded {
                ToolDetails(tool: tool, view: view, state: state)
                    .padding(.horizontal, 14)
                    .padding(.top, 2)
                    .padding(.bottom, 14)
                    .transition(.opacity)
            }
        }
        if embedded {
            // An open step gets HOVER; a failed one keeps a WARNING bar at its leading edge.
            content
                .background(isExpanded ? AppTheme.hover : Color.clear)
                .overlay(alignment: .leading) {
                    if state == .failed {
                        Rectangle()
                            .fill(AppTheme.warning.opacity(0.7))
                            .frame(width: 2)
                    }
                }
        } else {
            content.monoCard(radius: ShapeTokens.toolCardRadius)
        }
    }

    private func mark(_ state: ToolCallState, _ view: ToolPresentation) -> ToolStateMark.Mark {
        // A lone call that ends a turn still running stays live while the turn works past it.
        if state == .running || (turnIsRunning && state == .done) {
            return .running(start: tool.startedAt, percent: state == .running ? tool.percent : nil)
        }
        let words = ToolWords.finished(state, exitCode: view.exitCode, seconds: tool.measuredDuration)
        switch state {
        case .failed: return .failed(words)
        case .stopped: return .stopped(words)
        case .running, .done: return .done(words)
        }
    }

    /// The caption under the header: the call's progress while it runs, or the turn's status line
    /// while the turn works past it.
    private func caption(_ state: ToolCallState) -> String? {
        if state == .running, let message = tool.progressMessage, !message.isEmpty { return message }
        if turnIsRunning, state == .done, let status = trailingStatusLine?.trimmingCharacters(in: .whitespacesAndNewlines), !status.isEmpty {
            return status
        }
        return nil
    }

    static func commandLine(_ view: ToolPresentation, _ command: String) -> String {
        let first = command.split(whereSeparator: \.isNewline).first.map(String.init) ?? command
        return view.kind == .shell ? "$ \(first)" : first
    }
}

/// What an opened call shows, in the README's order.
private struct ToolDetails: View {
    @Environment(\.openProcesses) private var openProcesses
    let tool: ToolCall
    let view: ToolPresentation
    let state: ToolCallState

    var body: some View {
        let shown = hasContent
        VStack(alignment: .leading, spacing: 10) {
            if let error = view.errorText, state == .failed {
                DetailLine(text: error) {
                    Image(systemName: "exclamationmark.triangle")
                        .foregroundStyle(AppTheme.warning)
                }
            }
            if let todos = tool.todos, !todos.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(todos) { TodoRow(todo: $0) }
                }
            }
            if let context = tool.context, !context.isEmpty, view.kind == .generic {
                Text(context)
                    .font(AppFont.subheadline)
                    .foregroundStyle(AppTheme.muted)
                    .textSelection(.enabled)
            }
            if let command = view.command {
                if view.kind == .shell {
                    ToolDetailBlock(label: "Command", text: "$ " + command, copyText: command, language: "sh")
                } else {
                    ToolDetailBlock(label: "Code", text: command, language: view.codeLanguage)
                }
            }
            if view.kind == .generic || view.command == nil {
                ToolDetailBlock(label: "Arguments", text: view.arguments)
            }
            if let diff = tool.inlineDiff, !diff.isEmpty {
                DiffBlock(diff: diff)
            }
            if let output = view.output, state != .running {
                if view.omittedCharacters > 0 {
                    Text("Showing the last \(ToolPresentation.maxOutputCharacters.formatted()) characters; \(view.omittedCharacters.formatted()) earlier ones are in Copy.")
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                }
                ToolDetailBlock(label: ToolGlyph.of(name: tool.name, kind: view.kind) == .delegation ? "Result" : "Output",
                                text: output, copyText: view.fullOutput)
            }
            if let stderr = view.stderr {
                ToolDetailBlock(label: "Standard error", text: stderr, copyText: view.fullStderr)
            }
            if view.backgroundProcessId != nil {
                HStack(spacing: 8) {
                    PulsingDot()
                    Text("Running in the background")
                        .font(AppFont.subheadline)
                        .foregroundStyle(AppTheme.text)
                    Spacer(minLength: 8)
                    if let openProcesses {
                        Button("Processes", action: openProcesses)
                            .font(AppFont.ui(.subheadline, .medium))
                            .foregroundStyle(AppTheme.text)
                            .underline()
                            .buttonStyle(.plain)
                    }
                }
            }
            if state == .stopped {
                DetailLine(text: "Stopped by you before it finished. No output was kept.") {
                    StopSquare(size: 11)
                }
            }
            if tool.resultNotStored {
                Text("The gateway's history keeps this call but not its output.")
                    .font(AppFont.caption)
                    .foregroundStyle(AppTheme.muted)
            } else if state == .done, view.output == nil, view.stderr == nil, tool.inlineDiff == nil {
                Text("No output")
                    .font(AppFont.caption)
                    .foregroundStyle(AppTheme.faint)
            }
            if state == .running, !shown {
                HStack(spacing: 8) {
                    PulsingDot()
                    Text("Running…")
                }
                .font(AppFont.subheadline)
                .foregroundStyle(AppTheme.muted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// Something to show beyond "Running…".
    private var hasContent: Bool {
        view.command != nil || view.kind == .generic || tool.inlineDiff != nil || tool.todos?.isEmpty == false
            || view.stderr != nil || view.backgroundProcessId != nil
    }
}

/// A glyph and a line in a call's details: the error leading them, or why it stopped.
private struct DetailLine<Glyph: View>: View {
    let text: String
    @ViewBuilder let glyph: () -> Glyph

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            glyph()
                .font(AppFont.symbol(.footnote, .semibold))
            Text(text)
                .font(AppFont.subheadline)
                .foregroundStyle(AppTheme.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// A tool card's header (README §2): its number in a run, the kind glyph (MUTED), the title in
/// JetBrains Mono, an optional tag ("background", "6 steps"), the state and time, and the chevron;
/// at least 44 high, 10 × 14.
private struct ToolHeaderRow<Trailing: View>: View {
    var stepNumber: Int?
    let glyph: ToolGlyph
    let title: String
    var tag: String?
    let open: Bool
    /// A step inside a run: a little tighter.
    var compact = false
    @ViewBuilder let state: () -> Trailing

    var body: some View {
        HStack(spacing: 9) {
            if let stepNumber {
                Text("\(stepNumber)")
                    .font(AppFont.ui(.caption2, .semibold).monospacedDigit())
                    .foregroundStyle(AppTheme.muted)
                    .frame(width: 18, height: 18)
                    .background(AppTheme.surfaceAlt, in: Circle())
                    .accessibilityLabel("Step \(stepNumber)")
            }
            ToolGlyphView(glyph: glyph)
            Text(title)
                .font(AppFont.toolTitle)
                .foregroundStyle(AppTheme.text)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let tag {
                Text(tag)
                    .font(AppFont.ui(.caption2, .medium))
                    .foregroundStyle(AppTheme.muted)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 1)
                    .background(AppTheme.surfaceAlt, in: Capsule())
                    .lineLimit(1)
                    .fixedSize()
            }
            state()
                .layoutPriority(1)
            DisclosureChevron(open: open)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, compact ? 7 : 10)
        .frame(minHeight: compact ? 40 : 44)
    }
}

/// The kind glyph: `>_` a command, `</>` code, a file, a fork for a delegated task, a checklist for
/// the to-do list, a wrench otherwise. MUTED, 15.
private struct ToolGlyphView: View {
    let glyph: ToolGlyph

    var body: some View {
        Image(systemName: symbol)
            .font(AppFont.symbol(.subheadline))
            .foregroundStyle(AppTheme.muted)
            .frame(width: 18)
            .accessibilityHidden(true)
    }

    private var symbol: String {
        switch glyph {
        case .shell: "terminal"
        case .code: "chevron.left.forwardslash.chevron.right"
        case .file: "doc"
        case .delegation: "arrow.triangle.branch"
        case .todos: "checklist"
        case .generic: "wrench.and.screwdriver"
        }
    }
}

/// The line under a folded header: a progress caption, or a command or preview in JetBrains Mono.
private struct ToolSubline: View {
    let text: String
    let mono: Bool
    /// Under a numbered step: past the number too.
    var numbered = false

    var body: some View {
        Text(text)
            .font(mono ? AppFont.mono(.caption) : AppFont.caption)
            .foregroundStyle(AppTheme.muted)
            .lineLimit(1)
            .truncationMode(.tail)
            .frame(maxWidth: .infinity, alignment: .leading)
            // In line with the title: past the 14 padding, the 18 glyph and the 9 gap.
            .padding(.leading, 14 + 18 + 9 + (numbered ? 18 + 9 : 0))
            .padding(.trailing, 14)
            .padding(.bottom, 9)
            .padding(.top, -3)
    }
}

/// A call's or a run's state beside its time (README §2, §7.4): a pulsing TEXT dot with the live
/// time or the percent; ✓ popping in (`bounce`, only when it finished on screen) and the duration;
/// the WARNING triangle with "exit 1 · 3.0s"; the MUTED stop square with "Stopped · 4.2s". Reduce
/// Motion: the dot stands still and the ✓ fades in.
struct ToolStateMark: View {
    enum Mark: Equatable {
        case running(start: Date, percent: Double?)
        case done(String)
        case failed(String)
        case stopped(String)

        var isDone: Bool {
            if case .done = self { return true }
            return false
        }

        var isRunning: Bool {
            if case .running = self { return true }
            return false
        }
    }

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let mark: Mark

    var body: some View {
        HStack(spacing: 6) {
            switch mark {
            case .running(let start, let percent):
                PulsingDot(label: "Running")
                    .transition(.opacity)
                if let percent {
                    Text(ToolWords.percent(percent))
                } else {
                    ElapsedText(start: start)
                }
            case .done(let time):
                Image(systemName: "checkmark")
                    .font(AppFont.symbol(.caption, .bold))
                    .foregroundStyle(AppTheme.text)
                    .accessibilityLabel("Done")
                    .transition(Motion.pop(reduceMotion: reduceMotion))
                if !time.isEmpty { Text(time) }
            case .failed(let words):
                Image(systemName: "exclamationmark.triangle")
                    .font(AppFont.symbol(.caption, .semibold))
                    .foregroundStyle(AppTheme.warning)
                    .accessibilityLabel("Failed")
                Text(words)
            case .stopped(let words):
                StopSquare()
                Text(words)
            }
        }
        .font(AppFont.caption.monospacedDigit())
        .foregroundStyle(AppTheme.muted)
        .lineLimit(1)
        .fixedSize()
        .animation(Motion.reduced(reduceMotion, Motion.bounce), value: mark.isDone)
        .animation(Motion.reduced(reduceMotion, Motion.smooth), value: mark.isRunning)
    }
}

/// A step of the agent's to-do list (README §2 Over the composer, To-dos): done = MUTED
/// check-circle and struck through; in progress = a small ring turning, TEXT; pending = a FAINT
/// hollow circle; cancelled = × and struck through.
struct TodoRow: View {
    let todo: TodoItem

    var body: some View {
        let state = todoItemState(status: todo.status)
        let closed = state == .completed || state == .cancelled
        HStack(alignment: .firstTextBaseline, spacing: 9) {
            glyph(state)
                .frame(width: 16, height: 16)
                .alignmentGuide(.firstTextBaseline) { d in d.height * 0.8 }
            Text(todo.content)
                .strikethrough(closed, color: AppTheme.muted.opacity(0.7))
                .foregroundStyle(state == .inProgress ? AppTheme.text : AppTheme.muted)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(AppFont.subheadline)
        .accessibilityElement(children: .combine)
        .accessibilityValue(Self.stateWords(state))
    }

    @ViewBuilder
    private func glyph(_ state: TodoItemState) -> some View {
        switch state {
        case .completed:
            Image(systemName: "checkmark.circle")
                .font(AppFont.symbol(.subheadline))
                .foregroundStyle(AppTheme.muted)
        case .inProgress:
            BusyRing(size: 12)
        case .cancelled:
            Image(systemName: "xmark.circle")
                .font(AppFont.symbol(.subheadline))
                .foregroundStyle(AppTheme.muted)
        case .pending:
            Circle()
                .strokeBorder(AppTheme.faint, lineWidth: 1.5)
                .frame(width: 12, height: 12)
        }
    }

    private static func stateWords(_ state: TodoItemState) -> String {
        switch state {
        case .completed: "Done"
        case .inProgress: "In progress"
        case .cancelled: "Cancelled"
        case .pending: "Pending"
        }
    }
}
