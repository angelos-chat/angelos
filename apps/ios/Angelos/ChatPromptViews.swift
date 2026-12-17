import HermesCore
import SwiftUI

/// A card the turn waits on (README §2 Approval, Clarify, Sudo): SURFACE r15 with a 1 pt edge in
/// its colour, a glyph, a title in SemiBold and one MUTED line under it.
private struct PromptCardHeader: View {
    let systemImage: String
    var tint: Color = AppTheme.text
    let title: String
    let subtitle: String

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: systemImage)
                .font(AppFont.symbol(size: 18, weight: .medium))
                .foregroundStyle(tint)
                .frame(width: 20)
                .padding(.top, 1)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(AppFont.ui(.subheadline, .semibold))
                    .foregroundStyle(AppTheme.text)
                Text(subtitle)
                    .font(AppFont.caption)
                    .foregroundStyle(AppTheme.muted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}

/// A command in a prompt: `$ …` in JetBrains Mono on CODE r10, wrapping at spaces, left to right,
/// with Copy; past four lines it folds behind "Show full request" (rule R5).
struct PromptCommandBox: View {
    let command: String
    var copies = true
    @State private var expanded = false
    @ScaledMetric(relativeTo: .footnote) private var charWidth: CGFloat = 7.8

    var body: some View {
        let folds = Self.lineEstimate(command, width: 300 / max(charWidth, 1)) > ApprovalWords.foldedLines
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top, spacing: 8) {
                Text(SyntaxPalette.attributed("$ " + command, language: "sh"))
                    .font(AppFont.code)
                    .foregroundStyle(AppTheme.text)
                    .lineSpacing(3)
                    .lineLimit(folds && !expanded ? ApprovalWords.foldedLines : nil)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if copies {
                    CopyButton(text: command, labelled: false)
                        .padding(.top, -6)
                }
            }
            .padding(.leading, 10)
            .padding(.trailing, 8)
            .padding(.vertical, 8)
            .background(AppTheme.code, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .environment(\.layoutDirection, .leftToRight)
            if folds {
                Button(expanded ? "Show less" : ApprovalWords.showFull) { expanded.toggle() }
                    .font(AppFont.ui(.caption, .semibold))
                    .foregroundStyle(AppTheme.muted)
                    .buttonStyle(.plain)
            }
        }
    }

    /// Lines the command takes, its own line breaks plus wrapping at about `width` characters.
    static func lineEstimate(_ text: String, width: CGFloat) -> Int {
        let perLine = max(Int(width), 1)
        return text.split(separator: "\n", omittingEmptySubsequences: false)
            .reduce(0) { $0 + max(1, Int(ceil(Double($1.count + 2) / Double(perLine)))) }
    }
}

/// A settled prompt's one line (README §2 Approval, Clarify): BORDER r12, a MUTED ✓ or ×, its words,
/// then the command in JetBrains Mono, cut in the middle.
private struct PromptSettledRow: View {
    let systemImage: String
    let words: Text
    var command: String?

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: systemImage)
                .font(AppFont.symbol(.footnote, .semibold))
                .foregroundStyle(AppTheme.muted)
                .accessibilityHidden(true)
            words
                .font(AppFont.subheadline)
                .foregroundStyle(AppTheme.text)
                .lineLimit(1)
                .layoutPriority(1)
            if let command, !command.isEmpty {
                Text("$ " + command)
                    .font(AppFont.mono(.caption))
                    .foregroundStyle(AppTheme.muted)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .environment(\.layoutDirection, .leftToRight)
            } else {
                Spacer(minLength: 0)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(AppTheme.border, lineWidth: 1))
        .accessibilityElement(children: .combine)
    }
}

/// An approval the turn waits on (README §2 Approval): WARNING shield, "Approval required", the
/// description and the command; the gateway's choices in the phone's 2 × 2 grid (Reject · Allow
/// once / Allow for session · Always allow; Allow once ACCENT-filled, Reject in DANGER words, no
/// green or red fills, rule R8). A pressed button shows a ring until the answer settles; an answer
/// that did not go says so, with Retry. Settled: one line, a MUTED ✓ or ×. Each button answers the
/// request drawn here (`respondApproval` captures its generation, §4): a newer one is refused with
/// "This request changed. Review it again." instead of being approved unseen.
struct ApprovalCard: View {
    @Environment(\.chatBotAttribution) private var owner
    @Environment(HermesAppModel.self) private var model
    let request: ApprovalRequest

    var body: some View {
        if let resolution = request.resolution {
            PromptSettledRow(
                systemImage: resolution == "deny" ? "xmark" : "checkmark",
                words: Text(ApprovalWords.resolved(resolution)),
                command: request.command
            )
        } else {
            pending
        }
    }

    private var pending: some View {
        let answer = model.approvalAnswers[request.id]
        let sending = answer?.sendingChoice
        let buttons = ApprovalWords.buttons(request.choices)
        return VStack(alignment: .leading, spacing: 12) {
            PromptCardHeader(systemImage: "shield", tint: AppTheme.warning,
                             title: ApprovalWords.title, subtitle: ApprovalWords.subtitle(
                                owner: owner.map { BotRules.displayName($0.bot, remote: false) } ?? "Hermes"))
            if !request.description.isEmpty {
                Text(request.description)
                    .font(AppFont.subheadline)
                    .foregroundStyle(AppTheme.text)
                    .textSelection(.enabled)
            }
            if !request.command.isEmpty {
                PromptCommandBox(command: request.command)
                    .id(request.id)
            }
            LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible(), spacing: 8)], spacing: 8) {
                ForEach(buttons, id: \.choice) { button in
                    Button {
                        model.respondApproval(request, choice: button.choice)
                    } label: {
                        HStack(spacing: 7) {
                            if sending == button.choice {
                                BusyRing(size: 14)
                            }
                            Text(ApprovalWords.label(button.kind))
                        }
                    }
                    .buttonStyle(ChatCardButtonStyle(role: Self.role(button.role)))
                    .disabled(sending != nil)
                }
            }
            if let choice = answer?.failedChoice {
                HStack(spacing: 8) {
                    Text(ApprovalWords.notSent)
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.danger)
                    Spacer(minLength: 8)
                    Button("Retry") { model.respondApproval(request, choice: choice) }
                        .font(AppFont.ui(.caption, .semibold))
                        .foregroundStyle(AppTheme.text)
                        .buttonStyle(.plain)
                }
            }
        }
        .padding(14)
        .promptCardSurface(edge: AppTheme.warning.opacity(0.6))
    }

    private static func role(_ role: ApprovalButtonRole) -> ChatCardButtonStyle.Role {
        switch role {
        case .primary: .primary
        case .secondary: .secondary
        case .destructive: .destructive
        }
    }
}

/// Questions the turn waits on (README §2 Clarify): a "?" card edged in ACCENT_LINE, "Hermes needs
/// more information" and how many questions. Choices are r12 buttons (selected: SURFACE_ALT with a
/// TEXT ring), always ending with "Something else…", which opens a field. One single-choice
/// question with nothing saved is a quick pick: a tap answers it (rule R11). Several picks of one
/// question are joined with ", "; a batch saves each answer as it is given (a lock and the answer,
/// MUTED) and sends them with Submit. The draft's rules are `ClarifyDraft`'s. Settled: "Answered:
/// …", "Skipped" or "Answered elsewhere".
struct ClarifyCard: View {
    @Environment(HermesAppModel.self) private var model
    let request: ClarifyRequest
    @State private var draft = ClarifyDraft()

    var body: some View {
        switch request.resolution {
        case .submitted(let answers):
            PromptSettledRow(
                systemImage: "checkmark",
                words: answers.isEmpty
                    ? Text("Answered")
                    : Text("Answered: ") + Text(summary(answers)).font(AppFont.ui(.subheadline, .semibold))
            )
        case .cancelled:
            PromptSettledRow(systemImage: "xmark", words: Text("Skipped"))
        case .settled:
            PromptSettledRow(systemImage: "checkmark", words: Text("Answered elsewhere"))
        case nil:
            pending
        }
    }

    private var pending: some View {
        let quickPick = ClarifyWords.isQuickPick(request)
        let submitting = model.clarifySubmitting.contains(request.id)
        return VStack(alignment: .leading, spacing: 12) {
            PromptCardHeader(systemImage: "questionmark.circle", title: ClarifyWords.title, subtitle: ClarifyWords.subtitle(request))
            ForEach(request.questions) { question in
                questionView(question)
                    .disabled(submitting || model.clarifyLocking.contains(
                        model.clarifyLockKey(requestId: request.id, questionId: question.qid)
                    ))
            }
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                if submitting {
                    BusyRing(size: 14)
                }
                Button("Skip") { model.respondClarify(request, answers: nil) }
                    .buttonStyle(ChatCardButtonStyle(role: .ghost, fills: false))
                    .disabled(submitting)
                if !quickPick || !draft.other.isEmpty {
                    Button("Submit") { model.respondClarify(request, answers: draft.answers(for: request)) }
                        .buttonStyle(ChatCardButtonStyle(role: .primary, fills: false))
                        .disabled(submitting || !draft.isComplete(for: request))
                }
            }
        }
        .padding(14)
        .promptCardSurface(edge: AppTheme.accentLine)
        .onAppear { draft.restoreLocked(from: request) }
    }

    @ViewBuilder
    private func questionView(_ question: ClarifyQuestion) -> some View {
        let saved = request.locked[question.qid]
        VStack(alignment: .leading, spacing: 8) {
            Text(question.question)
                .font(AppFont.ui(.body, .medium))
                .foregroundStyle(AppTheme.text)
                .textSelection(.enabled)
            if let saved {
                HStack(spacing: 6) {
                    Image(systemName: "lock")
                        .font(AppFont.symbol(.caption))
                        .accessibilityLabel("Answer saved")
                    Text(saved)
                }
                .font(AppFont.subheadline)
                .foregroundStyle(AppTheme.muted)
            } else if question.choices.isEmpty {
                answerField(question)
            } else {
                FlowLayout(spacing: 8) {
                    ForEach(question.choices, id: \.self) { choice in
                        choiceButton(question, choice)
                    }
                    otherButton(question)
                }
                if draft.other.contains(question.qid) {
                    answerField(question)
                }
            }
        }
    }

    /// "Your answer": WINDOW in a BORDER frame r12.
    private func answerField(_ question: ClarifyQuestion) -> some View {
        TextField(ClarifyWords.placeholder, text: textBinding(question.qid), axis: .vertical)
            .font(AppFont.subheadline)
            .submitLabel(.done)
            .onSubmit { submitText(question) }
            .padding(.horizontal, 12)
            .frame(minHeight: 44)
            .background(AppTheme.window, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(AppTheme.border, lineWidth: 1))
    }

    private func choiceButton(_ question: ClarifyQuestion, _ choice: String) -> some View {
        let selected = draft.selections[question.qid]?.contains(choice) == true
        return Button {
            switch draft.pick(question: question, choice: choice, in: request) {
            case .none:
                break
            case .submit(let answers):
                model.respondClarify(request, answers: answers)
            case .lock(let qid, let answer):
                model.lockClarifyAnswer(request, questionId: qid, answer: answer)
            }
        } label: {
            ChoiceLabel(text: choice, selected: selected, checkbox: question.multiSelect)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func otherButton(_ question: ClarifyQuestion) -> some View {
        let open = draft.other.contains(question.qid)
        return Button {
            draft.toggleOther(question: question)
        } label: {
            ChoiceLabel(text: ClarifyWords.other, selected: open, checkbox: false)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(open ? .isSelected : [])
    }

    private func submitText(_ question: ClarifyQuestion) {
        guard !model.clarifySubmitting.contains(request.id) else { return }
        let answers = draft.answers(for: request)
        if request.batch, let answer = answers[question.qid], !answer.isEmpty {
            model.lockClarifyAnswer(request, questionId: question.qid, answer: answer)
        }
        if draft.isComplete(for: request) { model.respondClarify(request, answers: answers) }
    }

    private func summary(_ answers: [String: String]) -> String {
        request.questions.compactMap { answers[$0.qid] }.joined(separator: "; ")
    }

    private func textBinding(_ qid: String) -> Binding<String> {
        Binding(get: { draft.texts[qid] ?? "" }, set: { draft.texts[qid] = $0 })
    }
}

/// A choice in a clarify card: r12, SURFACE with a BORDER hairline; selected, SURFACE_ALT with a
/// 1.5 TEXT ring inside; a checkbox glyph for a question that takes several.
private struct ChoiceLabel: View {
    let text: String
    let selected: Bool
    let checkbox: Bool

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        HStack(spacing: 7) {
            if checkbox {
                Image(systemName: selected ? "checkmark.square.fill" : "square")
                    .font(AppFont.symbol(.subheadline))
            }
            Text(text)
                .multilineTextAlignment(.leading)
        }
        .font(AppFont.subheadline)
        .foregroundStyle(AppTheme.text)
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .frame(minHeight: 44)
        .background(selected ? AppTheme.surfaceAlt : AppTheme.surface, in: shape)
        .overlay {
            shape.strokeBorder(selected ? AppTheme.text : AppTheme.border, lineWidth: selected ? 1.5 : 1)
        }
        .contentShape(shape)
    }
}

/// A sudo password or a credential the turn waits on, in the thread (README §2 Sudo password and
/// secrets): a lock card like a question's, one line on where the value goes, the command, then
/// Skip (an empty answer) and "Enter password…", which opens the secure sheet again when it was put
/// away. The value itself is only ever typed in the sheet.
struct SecurePromptCard: View {
    @Environment(HermesAppModel.self) private var model
    let request: SecureInputRequest

    var body: some View {
        let busy = model.secureInputsBusy.contains(request.requestId)
        VStack(alignment: .leading, spacing: 12) {
            PromptCardHeader(systemImage: "lock", title: SecurePromptWords.title(request), subtitle: SecurePromptWords.detail(request))
            if let command = request.command {
                if command.isEmpty {
                    Text(SecureInputRequest.commandUnavailable)
                        .font(AppFont.caption)
                        .foregroundStyle(AppTheme.muted)
                } else {
                    PromptCommandBox(command: command, copies: false)
                }
            }
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                Button("Skip") {
                    Task { await model.respondSecureInput(request, value: "") }
                }
                .buttonStyle(ChatCardButtonStyle(role: .ghost, fills: false))
                Button(SecurePromptWords.enter(request)) { model.showSecureInput(request) }
                    .buttonStyle(ChatCardButtonStyle(role: .primary, fills: false))
            }
            .disabled(busy)
        }
        .padding(14)
        .promptCardSurface(edge: AppTheme.accentLine)
    }
}

/// A sudo password or a skill's missing secret the turn waits on: the secure sheet (medium
/// detent, Cancel · title · Send, covered while the app is not in front). Cancel answers an empty
/// value, as desktop's dialogs do; a swipe puts it away.
struct SecureInputSheet: View {
    @Environment(HermesAppModel.self) private var model
    let request: SecureInputRequest
    @State private var value = ""
    @FocusState private var focused: Bool

    private var busy: Bool { model.secureInputsBusy.contains(request.requestId) }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text(request.message)
                    if let command = request.command {
                        Text(command.isEmpty ? SecureInputRequest.commandUnavailable : "$ " + command)
                            .font(command.isEmpty ? AppFont.callout : AppFont.mono(.callout))
                            .foregroundStyle(command.isEmpty ? AppTheme.muted : AppTheme.text)
                            .textSelection(.enabled)
                    }
                }
                Section {
                    SecureField(request.placeholder, text: $value)
                        .textContentType(.password)
                        .privacySensitive()
                        .focused($focused)
                        .submitLabel(.send)
                        .onSubmit(send)
                }
            }
            .disabled(busy)
            .navigationTitle(request.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { answer("") }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if busy {
                        ProgressView()
                    } else {
                        Button("Send", action: send).disabled(!request.canSend(value))
                    }
                }
            }
        }
        // Swiped down, the sheet is put away, not answered: its card stays in the thread, and its
        // "Enter password…" brings the sheet back (`HermesAppModel.dismissActiveModalByUser`).
        .presentationDetents([.medium, .large])
        .modifier(AdminPrivacyCovered())
        .onAppear { focused = true }
        .onDisappear { value = "" }
    }

    private func send() {
        guard request.canSend(value) else { return }
        let secret = value
        value = ""
        answer(secret)
    }

    private func answer(_ text: String) {
        value = ""
        Task { await model.respondSecureInput(request, value: text) }
    }
}

/// Lays its views out in rows, wrapping to a new row when one is full.
struct FlowLayout: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
        let width = rows.map(\.width).max() ?? 0
        let height = rows.map(\.height).reduce(0, +) + CGFloat(max(rows.count - 1, 0)) * spacing
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in arrange(width: bounds.width, subviews: subviews) {
            var x = bounds.minX
            for index in row.indices {
                let size = subviews[index].sizeThatFits(ProposedViewSize(width: bounds.width, height: nil))
                subviews[index].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(width: min(size.width, bounds.width), height: size.height))
                x += min(size.width, bounds.width) + spacing
            }
            y += row.height + spacing
        }
    }

    private struct Row {
        var indices: [Int] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func arrange(width: CGFloat, subviews: Subviews) -> [Row] {
        var rows: [Row] = []
        var row = Row()
        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(ProposedViewSize(width: width, height: nil))
            let itemWidth = min(size.width, width)
            if !row.indices.isEmpty, row.width + spacing + itemWidth > width {
                rows.append(row)
                row = Row()
            }
            row.width += (row.indices.isEmpty ? 0 : spacing) + itemWidth
            row.height = max(row.height, size.height)
            row.indices.append(index)
        }
        if !row.indices.isEmpty { rows.append(row) }
        return rows
    }
}

private extension View {
    /// A card the turn waits on: SURFACE r15 with a 1 pt edge.
    func promptCardSurface(edge: Color) -> some View {
        frame(maxWidth: .infinity, alignment: .leading)
            .background(AppTheme.surface, in: RoundedRectangle(cornerRadius: CGFloat(ShapeTokens.toolCardRadius), style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: CGFloat(ShapeTokens.toolCardRadius), style: .continuous)
                    .strokeBorder(edge, lineWidth: 1)
            }
    }
}
