import HermesCore
import SwiftUI

/// Bot attribution for assistant replies in a known bot's chat (spec §4).
struct ChatBotAttribution: Equatable {
    let bot: RosterBot
    let waiting: Bool
    let error: Bool
}

extension EnvironmentValues {
    @Entry var chatBotAttribution: ChatBotAttribution? = nil
}

/// One row of a chat's timeline that is not a run of tool calls (those are `ToolGroupCard`).
struct TimelineEntryView: View {
    let entry: TimelineEntry
    /// The chat has settled: a message sent from now on springs up (§7.9).
    var chatSettled = false
    /// Where the row sits in its turn: a reply that ends a finished turn gets the actions row.
    var layout: ChatRowLayout?

    var body: some View {
        switch entry {
        case .message(let message):
            MessageView(message: message, chatSettled: chatSettled, layout: layout)
        case .tool(let tool):
            ToolCallCard(tool: tool)
        case .approval(let request):
            ApprovalCard(request: request)
        case .clarify(let request):
            ClarifyCard(request: request)
        case .notice(let notice):
            NoticeRow(notice: notice, chatSettled: chatSettled)
        case .usage(let report):
            UsageReportCard(report: report)
        case .sideTask(let answer):
            SideTaskRow(answer: answer)
        }
    }
}

/// A turn starts with the owner's name above its full-width content.
struct ThreadRow<Content: View>: View {
    let layout: ChatRowLayout
    var loading: SessionBox? = nil
    @ViewBuilder let content: () -> Content

    var body: some View {
        Group {
            switch layout.side {
            case .user:
                content()
            case .centred:
                content()
                    .frame(maxWidth: .infinity)
            case .assistant:
                VStack(alignment: .leading, spacing: 8) {
                    if layout.leadsTurn { TurnMark(layout: layout, loading: loading) }
                    if loading == nil { content() }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.top, CGFloat(layout.gap.points))
    }
}

struct TurnMark: View {
    @Environment(\.chatBotAttribution) private var attribution
    let layout: ChatRowLayout
    let loading: SessionBox?

    var body: some View {
        if let attribution {
            let phase = turnPhase(running: layout.live, waiting: layout.latestTurn && attribution.waiting, hasContent: loading == nil)
            HStack(spacing: 6) {
                BotAvatar(bot: attribution.bot, size: 22,
                          status: BotRowStatus(working: phase == .loading || phase == .streaming,
                                               needsYou: phase == .waiting, error: layout.latestTurn && attribution.error))
                Text(BotRules.displayName(attribution.bot, remote: false))
                if phase == .waiting {
                    Text("· Waiting for you")
                } else if phase == .loading, let loading {
                    Text("·")
                    ShimmerText(text: ThinkingLabel.thinking).fixedSize()
                    if let start = loading.thinkingClock.startedAt { ElapsedText(start: start).fixedSize() }
                    if let status = loading.statusLine {
                        Text(status).opacity(0.7).layoutPriority(-1)
                    }
                }
            }
            .font(AppFont.subheadline)
            .foregroundStyle(AppTheme.muted)
            .lineLimit(1)
            .accessibilityElement(children: .combine)
        }
    }
}

// MARK: - Messages

/// The owner's turns in a bubble on the trailing side; Hermes's replies across the width, as
/// Markdown.
struct MessageView: View {
    let message: ChatMessage
    var chatSettled = false
    var layout: ChatRowLayout?

    var body: some View {
        switch message.role {
        case .user: UserBubble(message: message, chatSettled: chatSettled)
        case .assistant: AssistantMessage(message: message, layout: layout)
        }
    }
}

/// The owner's turn (§7.3, README §2 User message): SURFACE_ALT, radius 22 with the bottom-trailing
/// corner at 8 (bottom-leading in RTL), plain text as typed, leaving 48 at the leading edge; what
/// was attached above it as cards. A long press offers Copy · Rewind to here… · Branch from here
/// (rule R7; the bubble is not selectable text, so the press is free). Just sent from this device,
/// it springs up out of the composer (§7.9).
private struct UserBubble: View {
    @Environment(\.messageActions) private var actions
    let message: ChatMessage
    let chatSettled: Bool

    private static let shape = UnevenRoundedRectangle(
        topLeadingRadius: CGFloat(ShapeTokens.bubbleRadius),
        bottomLeadingRadius: CGFloat(ShapeTokens.bubbleRadius),
        bottomTrailingRadius: CGFloat(ShapeTokens.bubbleTailRadius),
        topTrailingRadius: CGFloat(ShapeTokens.bubbleRadius),
        style: .continuous
    )

    var body: some View {
        let offered = ChatMessageActions.offered(
            for: message, newestReply: false, idle: actions?.idle ?? false, connected: actions?.connected ?? false
        )
        VStack(alignment: .trailing, spacing: 8) {
            if !message.attachments.isEmpty {
                ForEach(message.attachments, id: \.self) { name in
                    SentAttachmentCard(name: name)
                }
            }
            if !message.files.isEmpty {
                MessageFileList(files: message.files, alignment: .trailing)
            }
            if !message.text.isEmpty || message.files.isEmpty {
                Text(message.text)
                    .font(AppFont.chat)
                    .foregroundStyle(AppTheme.text)
                    .padding(.horizontal, 15)
                    .padding(.vertical, 11)
                    .background(AppTheme.surfaceAlt, in: Self.shape)
                    .contentShape(.contextMenuPreview, Self.shape)
                    .contextMenu {
                        ForEach(offered, id: \.self) { action in
                            Button(ChatMessageActions.title(action, inMenu: true), systemImage: Self.symbol(action)) {
                                perform(action)
                            }
                        }
                    }
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.leading, CGFloat(ChatThreadLayout.bubbleInset))
        .accessibilityElement(children: .combine)
        .accessibilityLabel("You: \(message.text)")
        .arrival(.send, animates: ArrivalPolicy.userBubbleSprings(
            sentHere: message.sentHere, chatSettled: chatSettled, sentAt: message.date, now: .now
        ))
    }

    private func perform(_ action: ChatMessageAction) {
        switch action {
        case .copy: UIPasteboard.general.string = message.text
        case .rewind: actions?.rewind(message)
        case .branch: actions?.branch(message)
        case .retry: actions?.retry()
        }
    }

    static func symbol(_ action: ChatMessageAction) -> String {
        switch action {
        case .copy: "doc.on.doc"
        case .rewind: "arrow.uturn.backward"
        case .retry: "arrow.clockwise"
        case .branch: "arrow.triangle.branch"
        }
    }
}

/// A file the owner sent from this device, above the bubble (README §2 Files): a card on SURFACE in
/// a BORDER frame r12, a 36 tile with the file's glyph, and its name. Only the name is kept once
/// it is sent, so a picture shows as its name too.
private struct SentAttachmentCard: View {
    let name: String

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        HStack(spacing: 10) {
            Image(systemName: Self.isPicture(name) ? "photo" : "doc.text")
                .font(AppFont.symbol(.subheadline))
                .foregroundStyle(AppTheme.text)
                .frame(width: 36, height: 36)
                .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                .accessibilityHidden(true)
            Text(name)
                .font(AppFont.ui(.subheadline, .medium))
                .foregroundStyle(AppTheme.text)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 0)
        }
        .padding(.leading, 8)
        .padding(.trailing, 12)
        .padding(.vertical, 8)
        .frame(maxWidth: 260)
        .background(AppTheme.surface, in: shape)
        .overlay(shape.strokeBorder(AppTheme.border, lineWidth: 1))
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Attached \(name)")
    }

    private static func isPicture(_ name: String) -> Bool {
        let ext = (name as NSString).pathExtension.lowercased()
        return ["png", "jpg", "jpeg", "heic", "gif", "webp"].contains(ext)
    }
}

/// Hermes's reply on WINDOW, no bubble (README §2 Assistant reply): a cron report's label above it,
/// its reasoning folded, the Markdown and its files; under the reply that ends a finished turn, the
/// actions row.
private struct AssistantMessage: View {
    let message: ChatMessage
    var layout: ChatRowLayout?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let job = message.cronJob {
                Label {
                    Text("Cron · \(job)")
                } icon: {
                    Image(systemName: "clock")
                }
                .font(AppFont.caption)
                .foregroundStyle(AppTheme.muted)
                .lineLimit(1)
            }
            if let reasoning = message.reasoning, !reasoning.isEmpty {
                ReasoningBlock(text: reasoning, isStreaming: false, thoughtFor: message.thoughtFor)
            }
            if !message.text.isEmpty {
                MarkdownView(text: message.text).equatable()
            }
            if !message.files.isEmpty {
                MessageFileList(files: message.files)
            }
            if let layout, layout.endsTurn, !message.text.isEmpty {
                ReplyActionsRow(message: message, newestReply: layout.newestReply)
                    .padding(.top, -2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The actions under a finished turn's last reply (README §2): words
/// only, 36 high: Copy · Retry (the newest reply, sending `/retry`) · Branch, then the time in
/// FAINT. What each message offers is the core's rule R7.
private struct ReplyActionsRow: View {
    @Environment(\.messageActions) private var actions
    let message: ChatMessage
    let newestReply: Bool
    @State private var copied = false

    var body: some View {
        let offered = ChatMessageActions.offered(
            for: message, newestReply: newestReply, idle: actions?.idle ?? false, connected: actions?.connected ?? false
        )
        HStack(spacing: 2) {
            ForEach(offered, id: \.self) { action in
                Button {
                    perform(action)
                } label: {
                    Text(action == .copy && copied ? "Copied" : ChatMessageActions.title(action, inMenu: false))
                        .font(AppFont.footnote)
                        .foregroundStyle(action == .copy && copied ? AppTheme.text : AppTheme.muted)
                        .padding(.horizontal, 8)
                        .frame(minHeight: 36)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            Text(message.date, format: .dateTime.hour().minute())
                .font(AppFont.caption.monospacedDigit())
                .foregroundStyle(AppTheme.faint)
                .padding(.horizontal, 8)
        }
        .padding(.leading, -8)
        .sensoryFeedback(.success, trigger: copied) { _, new in new }
    }

    private func perform(_ action: ChatMessageAction) {
        switch action {
        case .copy:
            UIPasteboard.general.string = message.text
            copied = true
            Task {
                try? await Task.sleep(for: .seconds(1.5))
                copied = false
            }
        case .retry: actions?.retry()
        case .branch: actions?.branch(message)
        case .rewind: actions?.rewind(message)
        }
    }
}

/// A line from the app or the gateway between messages (README §2 Notices): a centred capsule on
/// SURFACE in caption, a glyph and the words. Info: MUTED ⓘ; warning: WARNING △ with MUTED words;
/// error: DANGER octagon and words; stopped: the MUTED square and "Stopped". With details: r14, a
/// chevron, and the details in JetBrains Mono when opened.
struct NoticeRow: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let notice: Notice
    var chatSettled = false
    @State private var open = false

    var body: some View {
        if let card = notice.failure {
            TurnFailureCard(card: card)
        } else if notice.kind == .reviewSummary {
            Button { open.toggle() } label: {
                HStack(alignment: .top, spacing: 6) {
                    glyph.padding(.top, 2)
                    Text(notice.text)
                        .font(AppFont.caption)
                        .multilineTextAlignment(.leading)
                        .lineLimit(open ? nil : 1)
                        .truncationMode(.tail)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .foregroundStyle(AppTheme.muted)
                .frame(minHeight: 24, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            .transaction { $0.animation = nil }
            .arrival(.fade, animates: ArrivalPolicy.reviewFades(arrivedAt: notice.arrivedAt, chatSettled: chatSettled, now: .now))
        } else if let details = notice.details {
            VStack(alignment: .leading, spacing: 0) {
                Button {
                    withAnimation(reduceMotion ? nil : Motion.spring) { open.toggle() }
                } label: {
                    HStack(spacing: 7) {
                        label
                        DisclosureChevron(open: open, style: .caption2)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 5)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint(open ? "Hides the details" : "Shows the details")
                if open {
                    Text(details)
                        .font(AppFont.mono(.caption2))
                        .foregroundStyle(AppTheme.muted)
                        .lineSpacing(3)
                        .textSelection(.enabled)
                        .padding(.horizontal, 12)
                        .padding(.bottom, 9)
                        .environment(\.layoutDirection, .leftToRight)
                        .transition(.opacity)
                }
            }
            .background(AppTheme.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            .frame(maxWidth: .infinity)
        } else {
            label
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(AppTheme.surface, in: Capsule())
                .frame(maxWidth: .infinity)
        }
    }

    private var label: some View {
        HStack(alignment: .firstTextBaseline, spacing: 7) {
            glyph
            Text(notice.text)
                .multilineTextAlignment(.leading)
        }
        .font(AppFont.caption)
        .foregroundStyle(notice.kind == .error ? AppTheme.danger : AppTheme.muted)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var glyph: some View {
        switch notice.kind {
        case .reviewSummary:
            Image(systemName: "sparkles").symbolRenderingMode(.monochrome).font(AppFont.symbol(size: 12))
        case .info:
            Image(systemName: "info.circle").font(AppFont.symbol(.caption))
        case .warning:
            Image(systemName: "exclamationmark.triangle").font(AppFont.symbol(.caption)).foregroundStyle(AppTheme.warning)
        case .error:
            Image(systemName: "xmark.octagon").font(AppFont.symbol(.caption))
        case .stopped:
            StopSquare(size: 9)
        }
    }
}

/// Reasoning, folded unless opened (README §2 Reasoning): while it streams, "Thinking" with a light
/// sweep, the seconds so far and its newest line in FAINT on one line (so the chat does not grow
/// and shrink as thinking turns into the reply); then "Thought for 4.2s", or "Thought" for a reply
/// from history whose length nobody measured. Both come from the model's `ThinkingClock`. Opened:
/// the text in MUTED behind a 2 pt ACCENT_LINE bar at the leading edge, no fill (it reads neither
/// as a quote nor as a card). 44 high to tap.
struct ReasoningBlock: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let text: String
    let isStreaming: Bool
    /// When the live segment began (`ThinkingClock.startedAt`): what the seconds count from.
    var startedAt: Date?
    /// How long it thought: the live segment's `ThinkingClock.thought`, or a committed reply's
    /// `ChatMessage.thoughtFor`.
    var thoughtFor: TimeInterval?
    @State private var isExpanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : Motion.spring) { isExpanded.toggle() }
            } label: {
                HStack(spacing: 6) {
                    if isStreaming {
                        ShimmerText(text: ThinkingLabel.thinking)
                            .font(AppFont.ui(.subheadline, .medium))
                        if let startedAt {
                            ElapsedText(start: startedAt)
                        }
                    } else {
                        Text(ThinkingLabel.thought(for: thoughtFor))
                            .font(AppFont.ui(.subheadline, .medium))
                            .monospacedDigit()
                    }
                    DisclosureChevron(open: isExpanded, style: .caption2)
                    if isStreaming, !isExpanded {
                        Text(latestReasoningLine(text: text))
                            .foregroundStyle(AppTheme.faint)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                    Spacer(minLength: 0)
                }
                .font(AppFont.subheadline)
                .foregroundStyle(AppTheme.muted)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")
            if isExpanded {
                Text(text)
                    .font(AppFont.footnote)
                    .foregroundStyle(AppTheme.muted)
                    .lineSpacing(4)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.leading, 12)
                    .overlay(alignment: .leading) {
                        Rectangle()
                            .fill(AppTheme.accentLine)
                            .frame(width: 2)
                    }
                    .padding(.top, 4)
                    .padding(.bottom, 6)
                    .transition(.opacity)
            }
        }
    }
}

// MARK: - The reply being streamed

/// Watches only the streamed text, so a chunk redraws this row and not the whole timeline. Before
/// the first content arrives, the turn header owns the loading state.
struct LiveReplyRow: View {
    let session: SessionBox
    /// The chat has settled: the row rises in, and new streamed paragraphs fade in from their
    /// first chunk.
    var chatSettled = false

    var body: some View {
        // One container for every state, so the arrival runs once, not again on each switch
        // between the placeholder and the streamed reply.
        VStack(alignment: .leading, spacing: 0) {
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .arrival(.rise, animates: chatSettled)
    }

    @ViewBuilder
    private var content: some View {
        if session.hasStreamingContent {
            VStack(alignment: .leading, spacing: 10) {
                StreamingReasoningRow(session: session)
                StreamingText(session: session, chatSettled: chatSettled)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

private struct StreamingReasoningRow: View {
    let session: SessionBox

    var body: some View {
        if !session.streamingReasoning.isEmpty {
            ReasoningBlock(
                text: session.streamingReasoning,
                isStreaming: !session.hasStreamingText,
                startedAt: session.thinkingClock.startedAt,
                thoughtFor: session.thinkingClock.thought
            )
        }
    }
}

/// The finished blocks as Markdown, drawn as the finished message draws them (so the end of the
/// reply does not move the chat), and the block still being written as plain text when it is a
/// paragraph. Splitting settled vs tail into separate views means `@Observable` only invalidates
/// the settled Markdown when a block actually finishes, not on every streamed token.
private struct StreamingText: View {
    let session: SessionBox
    let chatSettled: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: session.streamingSettledBlocks.isEmpty || !session.hasStreamingTail ? 0 : session.streamingSpacing) {
            StreamingSettledBlocksView(session: session)
            StreamingTailView(session: session, chatSettled: chatSettled)
        }
    }
}

private struct StreamingSettledBlocksView: View {
    let session: SessionBox

    var body: some View {
        let blocks = session.streamingSettledBlocks
        if !blocks.isEmpty {
            MarkdownView(blocks: blocks).equatable()
        }
    }
}

/// The block being written: a paragraph as fading text, anything else as Markdown. It keeps the
/// streamed text's fade state (`StreamReveal`) itself, in a container that stays while the tail
/// changes kind, so a paragraph that turns into Markdown for a moment (a line that could start a
/// list or a table) and back does not fade in again; only text it has not shown does (§7.7).
private struct StreamingTailView: View {
    let session: SessionBox
    @State private var reveal: StreamReveal

    /// `chatSettled`: the view comes while the chat is live (a new segment after a tool), so its
    /// first chunk fades in too; as the chat opens mid-reply, what is there is shown at once.
    init(session: SessionBox, chatSettled: Bool) {
        self.session = session
        _reveal = State(initialValue: StreamReveal(
            opening: session.streamingTail, fades: chatSettled, at: Date.now.timeIntervalSinceReferenceDate
        ))
    }

    var body: some View {
        let tail = session.streamingTail
        VStack(alignment: .leading, spacing: 0) {
            if session.hasStreamingTail {
                if session.streamingTailIsParagraph {
                    StreamingParagraph(tail: tail, reveal: reveal)
                } else {
                    MarkdownView(blocks: session.streamingTailBlocks).equatable()
                }
            }
        }
        .onChange(of: tail) { _, new in
            reveal.register(new, at: Date.now.timeIntervalSinceReferenceDate)
        }
        // Once the last chunk has faded, nothing is left to draw each frame.
        .task(id: reveal.lastArrival) {
            guard let last = reveal.lastArrival else { return }
            let wait = last + MotionTokens.word + 0.02 - Date.now.timeIntervalSinceReferenceDate
            if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
            guard !Task.isCancelled else { return }
            reveal.prune(at: Date.now.timeIntervalSinceReferenceDate)
        }
    }
}

/// The paragraph being written, then the caret. Each new chunk fades in and sharpens from a blur
/// over `word` (§7.7, `StreamReveal`, kept by `StreamingTailView`); what was already shown never
/// animates again. Reduce Motion: the text as it comes.
private struct StreamingParagraph: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let tail: String
    let reveal: StreamReveal

    var body: some View {
        Group {
            if reduceMotion {
                paragraph(tail, segments: nil, now: 0)
            } else {
                // Every frame while a chunk fades; twice a second for the caret once all is shown.
                TimelineView(.animation(minimumInterval: reveal.isSettled ? 0.5 : nil)) { context in
                    paragraph(tail, segments: reveal.segments(of: tail), now: context.date.timeIntervalSinceReferenceDate)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// The caret's blink: shown for the first half of each second (CSS `steps(2)`).
    static func caretShown(at now: Double) -> Bool {
        now.truncatingRemainder(dividingBy: 1) < 0.5
    }

    private func paragraph(_ tail: String, segments: [StreamReveal.Segment]?, now: Double) -> some View {
        var text = Text(verbatim: "")
        if let segments {
            let utf8 = tail.utf8
            for segment in segments {
                let lower = utf8.index(utf8.startIndex, offsetBy: segment.start)
                let upper = utf8.index(utf8.startIndex, offsetBy: segment.end)
                let piece = Text(verbatim: String(decoding: utf8[lower..<upper], as: UTF8.self))
                if let arrivedAt = segment.arrivedAt {
                    text = text + piece.customAttribute(FreshText(arrivedAt: arrivedAt))
                } else {
                    text = text + piece
                }
            }
        } else {
            text = Text(verbatim: tail)
        }
        // The caret ends the text: a block, TEXT at .8, blinking once a second (still under
        // Reduce Motion).
        let caretShown = reduceMotion || Self.caretShown(at: now)
        return (text + Text(verbatim: " ▌").foregroundColor(AppTheme.text.opacity(caretShown ? 0.8 : 0.15)))
            .font(AppFont.chat)
            .foregroundStyle(AppTheme.text)
            .textRenderer(FreshTextRenderer(now: now))
    }
}

// MARK: - Other rows

/// A `/btw` answer or a finished `/bg` task: a header, then the text.
struct SideTaskRow: View {
    let answer: SideTaskAnswer

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !answer.header.isEmpty {
                Label(answer.header, systemImage: answer.kind == "btw" ? "bubble.left.and.text.bubble.right" : "clock.arrow.2.circlepath")
                    .font(AppFont.ui(.caption, .semibold))
                    .foregroundStyle(AppTheme.muted)
            }
            MarkdownView(text: answer.text).equatable()
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .monoCard(radius: ShapeTokens.toolCardRadius)
    }
}

/// A `/usage` answer: its text, with each quota as a bar.
struct UsageReportCard: View {
    let report: UsageReport

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(report.segments.enumerated()), id: \.offset) { _, segment in
                switch segment {
                case .markdown(let blocks):
                    MarkdownView(blocks: blocks)
                case .quota(let quota):
                    quotaRow(quota)
                }
            }
        }
        .font(AppFont.callout)
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .monoCard(radius: ShapeTokens.toolCardRadius)
        .contextMenu {
            Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = report.text }
        }
    }

    private func quotaRow(_ quota: UsageReport.Quota) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline) {
                Text(quota.label).font(AppFont.ui(.callout, .medium))
                Spacer(minLength: 12)
                Text("\(quota.remaining) remaining").monospacedDigit()
            }
            ProgressView(value: quota.remainingFraction)
                .tint(AppTheme.accent)
            Text(["\(quota.used) used", quota.reset].compactMap { $0 }.joined(separator: " · "))
                .font(AppFont.caption)
                .foregroundStyle(AppTheme.muted)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Loading

/// The shape of a chat while its history loads: the owner's bubbles on the right and replies'
/// lines on the left, pulsing, at the bottom where the newest messages will land.
struct ChatSkeleton: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var dim = false

    /// Each reply's line widths, as fractions of the width.
    private static let replies: [[CGFloat]] = [[0.92, 0.85, 0.6], [0.95, 0.9, 0.88, 0.4], [0.8, 0.55]]
    private static let bubbles: [CGFloat] = [0.55, 0.4, 0.62]

    private static let bubbleShape = UnevenRoundedRectangle(
        topLeadingRadius: CGFloat(ShapeTokens.bubbleRadius),
        bottomLeadingRadius: CGFloat(ShapeTokens.bubbleRadius),
        bottomTrailingRadius: CGFloat(ShapeTokens.bubbleTailRadius),
        topTrailingRadius: CGFloat(ShapeTokens.bubbleRadius),
        style: .continuous
    )

    /// Loading bars follow the same full-width margins as replies, pulsing 1 ↔ .45 over 1.8 s; still under
    /// Reduce Motion.
    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width - 32
            VStack(alignment: .leading, spacing: 22) {
                Spacer(minLength: 0)
                ForEach(0..<3, id: \.self) { turn in
                    Self.bubbleShape
                        .fill(AppTheme.surface)
                        .frame(width: max(0, width * Self.bubbles[turn]), height: 40)
                        .frame(maxWidth: .infinity, alignment: .trailing)
                    VStack(alignment: .leading, spacing: 9) {
                        ForEach(Array(Self.replies[turn].enumerated()), id: \.offset) { _, fraction in
                            bar(width: width * fraction, height: 12, radius: 6)
                        }
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        }
        .opacity(dim ? 0.45 : 1)
        .onAppear {
            guard !reduceMotion else { return }
            withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) { dim = true }
        }
        .accessibilityElement()
        .accessibilityLabel("Loading messages")
    }

    private func bar(width: CGFloat, height: CGFloat, radius: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: radius, style: .continuous)
            .fill(AppTheme.surface)
            .frame(width: max(0, width), height: height)
    }
}

private struct TurnFailureCard: View {
    @Environment(\.messageActions) private var actions
    let card: TurnFailure
    @State private var now = Int64(Date.now.timeIntervalSince1970)

    var body: some View {
        let tint = card.retryable || card.kind == .rateLimit ? AppTheme.warning : AppTheme.danger
        return VStack(alignment: .leading, spacing: 5) {
            Text(card.title).font(AppFont.ui(.caption, .semibold)).foregroundStyle(tint)
            if let body = card.body { Text(body).foregroundStyle(AppTheme.muted) }
            if let reset = card.resetsAt {
                Text(turnResetLine(clock: clock(reset), resetsAt: reset, now: now)).monospacedDigit()
            }
            if card.actions.contains(.addFallback) {
                Text("Add a fallback with `hermes fallback add`").foregroundStyle(AppTheme.muted)
            }
            if let actions, card.actions.contains(.switchModel) {
                Button("Switch model", action: actions.switchModel)
                    .disabled(!actions.connected || !actions.idle)
                    .buttonStyle(.bordered)
            }
        }
        .font(AppFont.caption)
        .padding(12)
        .background(AppTheme.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(tint.opacity(0.4)))
        .task(id: card.resetsAt) {
            guard let reset = card.resetsAt else { return }
            while !Task.isCancelled {
                let current = Date.now.timeIntervalSince1970
                now = Int64(current)
                let remaining = TimeInterval(reset) - current
                guard remaining > 0 else { return }
                do { try await Task.sleep(for: .seconds(min(60, remaining))) }
                catch { return }
            }
        }
    }

    private func clock(_ epoch: Int64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(epoch))
        let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
        return String(format: "%02d:%02d", parts.hour ?? 0, parts.minute ?? 0)
    }
}
