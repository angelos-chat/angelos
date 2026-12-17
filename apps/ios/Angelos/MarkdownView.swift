import HermesCore
import SwiftUI
import UIKit

/// A reply's Markdown (`MarkdownBlock.parse`): paragraphs, headings, lists and quotes with inline
/// styles and links, code fences as code blocks. Each block is its own text, so a long press
/// copies one block; Copy on the message takes all of it.
struct MarkdownView: View, Equatable {
    let blocks: [MarkdownBlock]

    @MainActor
    init(text: String) {
        blocks = Self.cachedBlocks(for: text)
    }

    init(blocks: [MarkdownBlock]) {
        self.blocks = blocks
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                blockView(block)
                    .padding(.top, index == 0 ? 0 : spacing(before: index))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(MarkdownLinkPolicy())
    }

    /// README §2 Assistant reply: blocks 10 apart, list items 4, a heading 2 more above.
    private func spacing(before index: Int) -> CGFloat {
        if case .listItem = blocks[index], case .listItem = blocks[index - 1] { return 4 }
        if case .heading = blocks[index] { return 12 }
        return 10
    }

    @ViewBuilder
    private func blockView(_ block: MarkdownBlock) -> some View {
        switch block {
        case .paragraph(let text):
            Text(Self.inline(text))
                .font(AppFont.chat)
                .foregroundStyle(AppTheme.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        case let .heading(level, text):
            let heading = AppFont.headingStyle(level: level)
            Text(Self.inline(text, style: heading.style, weight: heading.weight))
                .font(AppFont.heading(level: level))
                .foregroundStyle(AppTheme.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        case let .code(language, code):
            // "text" when the fence names no language (README).
            CodeBlock(title: language?.isEmpty == false ? language! : "text", text: code, language: language)
        case let .listItem(marker, text, indent):
            // The marker hangs in its own 20 pt column, MUTED and tabular; 20 pt per level.
            HStack(alignment: .firstTextBaseline, spacing: 0) {
                Text(marker)
                    .font(AppFont.chat.monospacedDigit())
                    .foregroundStyle(AppTheme.muted)
                    .frame(minWidth: 20, alignment: .leading)
                Text(Self.inline(text))
                    .font(AppFont.chat)
                    .foregroundStyle(AppTheme.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.leading, CGFloat(indent) * 20)
        case .quote(let text):
            // A 3 pt ACCENT_LINE bar at the leading edge, 12 in, MUTED; no fill (it would read as
            // a card).
            Text(Self.inline(text))
                .font(AppFont.chat)
                .foregroundStyle(AppTheme.muted)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.leading, 15)
                .overlay(alignment: .leading) {
                    RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                        .fill(AppTheme.accentLine)
                        .frame(width: 3)
                }
                .fixedSize(horizontal: false, vertical: true)
        case .rule:
            Divider()
                .overlay(AppTheme.border)
        case .table(let table):
            MarkdownTableView(table: table)
        }
    }

    private final class MarkdownBlocksBox {
        let value: [MarkdownBlock]
        init(_ value: [MarkdownBlock]) { self.value = value }
    }

    @MainActor private static let blocksCache: NSCache<NSString, MarkdownBlocksBox> = {
        let cache = NSCache<NSString, MarkdownBlocksBox>()
        cache.countLimit = 256
        return cache
    }()

    @MainActor
    static func cachedBlocks(for text: String) -> [MarkdownBlock] {
        let key = text as NSString
        if let cached = blocksCache.object(forKey: key) { return cached.value }
        let parsed = MarkdownBlock.parse(text)
        blocksCache.setObject(MarkdownBlocksBox(parsed), forKey: key)
        return parsed
    }

    private final class InlineAttributedBox {
        let value: AttributedString
        init(_ value: AttributedString) { self.value = value }
    }

    @MainActor private static let inlineCache: NSCache<NSString, InlineAttributedBox> = {
        let cache = NSCache<NSString, InlineAttributedBox>()
        cache.countLimit = 512
        return cache
    }()

    /// Bold, italics, inline code and sanitized http(s) links, with the line breaks kept, in text
    /// of `style` at `weight` (the style's own when nil): a heading's or a header cell's runs follow
    /// its size and weight. Cached to avoid re-parsing identical Markdown blocks across streaming
    /// redraws.
    @MainActor
    static func inline(_ text: String, style: AppTextStyle = AppFont.chatStyle, weight: AppFontWeight? = nil) -> AttributedString {
        let key = "\(style.rawValue) \(weight?.rawValue ?? 0)\n\(text)" as NSString
        if let cached = inlineCache.object(forKey: key) { return cached.value }
        let parsed = monoStyled(MarkdownLinks.sanitizeInline(text), style: style, weight: weight ?? style.defaultWeight)
        inlineCache.setObject(InlineAttributedBox(parsed), forKey: key)
        return parsed
    }

    /// Grok Mono (§7.10, §1): links take the text colour (the tint), so they are underlined;
    /// inline code sits on CODE. Each styled run gets its own face: strong text semibold, emphasis
    /// italic, inline code in JetBrains Mono (`AppFontSpec.inlineCode`). The intents those replace
    /// are dropped, so SwiftUI does not bolden or swap the face again (its `.code` is SF Mono).
    private static func monoStyled(_ text: AttributedString, style: AppTextStyle, weight: AppFontWeight) -> AttributedString {
        var styled = text
        let links = styled.runs.filter { $0.link != nil }.map(\.range)
        for range in links {
            styled[range][AttributeScopes.SwiftUIAttributes.UnderlineStyleAttribute.self] = .single
        }
        let intents = styled.runs.compactMap { run in run.inlinePresentationIntent.map { (run.range, $0) } }
        for (range, intent) in intents {
            let font: Font
            if intent.contains(.code) {
                styled[range][AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = AppTheme.code
                font = AppFont.font(.inlineCode(in: style))
            } else if intent.contains(.stronglyEmphasized) || intent.contains(.emphasized) {
                let strong = intent.contains(.stronglyEmphasized)
                font = AppFont.ui(style, strong ? AppFontSpec.strongWeight(over: weight) : weight, italic: intent.contains(.emphasized))
            } else {
                continue
            }
            styled[range][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = font
            let rest = intent.subtracting([.code, .stronglyEmphasized, .emphasized])
            styled[range].inlinePresentationIntent = rest.isEmpty ? nil : rest
        }
        return styled
    }
}

extension EnvironmentValues {
    @Entry var markdownDocument: String?
}

/// Routes tapped Markdown links: preview files (`#media:`, gateway paths) and `#preview:` /
/// loopback targets open in Workspace Preview (with non-loopback `#preview:` gated by
/// `openChatLink`); ordinary external `http`/`https` links go through the trusted-link prompt to
/// Safari. A modifier, so `MarkdownView` keeps its `Equatable` synthesis.
private struct MarkdownLinkPolicy: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.markdownDocument) private var document
    @Environment(\.chatTarget) private var chatTarget
    /// The system's action, from outside the one this sets.
    @Environment(\.openURL) private var openURL

    func body(content: Content) -> some View {
        content.environment(\.openURL, OpenURLAction { url in
            if let internalDest = MarkdownLinks.decodeInternalLink(url) {
                guard let target = chatTarget else { return .discarded }
                switch internalDest {
                case .previewFile(let path):
                    let source: String
                    if let document {
                        guard let resolved = resolveMarkdownFileLink(document: document, link: path) else { return .discarded }
                        source = resolved
                    } else { source = path }
                    model.openPreview(target.ref, source: source, reveal: true, provenance: .file)
                case .previewAddress(let raw):
                    model.openMarkdownPreviewAddress(target.ref, raw: raw)
                case .web(let webUrl):
                    model.openChatLink(webUrl) { openURL($0) }
                }
                return .handled
            }
            guard let safe = MarkdownLinks.safeURL(from: url.absoluteString) else { return .discarded }
            if MarkdownLinks.isLoopbackWebURL(safe), let target = chatTarget {
                model.openPreview(target.ref, source: safe.absoluteString, reveal: true, provenance: .address)
                return .handled
            }
            model.openChatLink(safe) { openURL($0) }
            return .handled
        })
    }
}

/// A GFM pipe table (README §2 Assistant reply): a BORDER frame r12, the header row on SURFACE_ALT
/// in SemiBold, rules between rows only, cells 7 × 12, each column aligned as its `:--:` row says
/// (numbers to the trailing edge, tabular). Column widths use CSS `table-layout: auto` via
/// `MarkdownTableLayout`: narrow tables fill the message column, wide tables wrap cells onto
/// multiple lines without scrolling, and tables with too many columns to fit their minimum widths
/// fall back to scrolling sideways inside the frame.
private struct MarkdownTableView: View {
    let table: MarkdownTable
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    /// The message column's width; 0 until first measured.
    @State private var available: CGFloat = 0

    private static let padding = EdgeInsets(top: 7, leading: 12, bottom: 7, trailing: 12)
    private static let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)

    var body: some View {
        let layout = tableLayout()
        let content = VStack(alignment: .leading, spacing: 0) {
            row(table.header, widths: layout.widths, isHeader: true)
                .background(AppTheme.surfaceAlt)
            ForEach(Array(table.rows.enumerated()), id: \.offset) { _, cells in
                Rectangle()
                    .fill(AppTheme.border)
                    .frame(height: 1)
                row(cells, widths: layout.widths, isHeader: false)
            }
        }
        Group {
            if layout.scrolls {
                ScrollView(.horizontal, showsIndicators: false) {
                    content
                }
                .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            } else {
                content
            }
        }
        // `minWidth: 0` keeps the measured width the column's, not the fixed-width cells' (which
        // would lock a wrapped table at its old width after a rotation); ignore sub-point jitter.
        .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width in
            if abs(available - width) > 0.5 { available = width }
        }
        .clipShape(Self.shape)
        .overlay(Self.shape.strokeBorder(AppTheme.border, lineWidth: 1))
    }

    private func row(_ cells: [String], widths: [CGFloat], isHeader: Bool) -> some View {
        HStack(alignment: .top, spacing: 0) {
            ForEach(Array(widths.enumerated()), id: \.offset) { col, width in
                cellText(col < cells.count ? cells[col] : "", column: col, isHeader: isHeader)
                    .frame(width: width, alignment: alignment(for: col).frame)
            }
        }
    }

    private func cellText(_ raw: String, column: Int, isHeader: Bool) -> some View {
        let weight: AppFontWeight? = isHeader ? .semibold : nil
        let align = alignment(for: column)
        let numeric = align.frame == .trailing
        return Text(MarkdownView.inline(raw, style: AppFont.chatTableStyle, weight: weight))
            .font(numeric ? AppFont.ui(AppFont.chatTableStyle, weight).monospacedDigit() : AppFont.ui(AppFont.chatTableStyle, weight))
            .foregroundStyle(AppTheme.text)
            .multilineTextAlignment(align.text)
            .lineLimit(nil)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .padding(Self.padding)
    }

    /// Each column's laid-out width and whether the table must scroll sideways: measures each
    /// column's widest unbreakable word (`min`) and widest single-line cell (`max`) in the cells'
    /// font at the current Dynamic Type size, then delegates to `MarkdownTableLayout`.
    private func tableLayout() -> (widths: [CGFloat], scrolls: Bool) {
        let category = UIContentSizeCategory(dynamicTypeSize)
        let regular = Self.cellFont(bold: false, category: category)
        let bold = Self.cellFont(bold: true, category: category)
        let horizontalPadding = Self.padding.leading + Self.padding.trailing
        var minWidths: [Double] = []
        var maxWidths: [Double] = []
        minWidths.reserveCapacity(table.header.count)
        maxWidths.reserveCapacity(table.header.count)
        for col in table.header.indices {
            var widestWord = Self.maxWordWidth(of: table.header[col], font: bold)
            var widestLine = Self.lineWidth(of: table.header[col], font: bold)
            for row in table.rows where col < row.count {
                widestWord = max(widestWord, Self.maxWordWidth(of: row[col], font: regular))
                widestLine = max(widestLine, Self.lineWidth(of: row[col], font: regular))
            }
            // Inline bold or code in a cell is a little wider than plain text.
            minWidths.append(Double(ceil(widestWord * 1.04) + horizontalPadding))
            maxWidths.append(Double(ceil(widestLine * 1.04) + horizontalPadding))
        }
        let result = MarkdownTableLayout.columnWidths(min: minWidths, max: maxWidths, available: Double(available))
        return (result.widths.map { CGFloat($0) }, result.scrolls)
    }

    private static func cellFont(bold: Bool, category: UIContentSizeCategory) -> UIFont {
        let traits = UITraitCollection(preferredContentSizeCategory: category)
        return AppFont.uiFont(AppFontSpec(AppFont.chatTableStyle, weight: bold ? .semibold : nil), compatibleWith: traits)
    }

    private static func lineWidth(of raw: String, font: UIFont) -> CGFloat {
        let plain = String(MarkdownView.inline(raw, style: AppFont.chatTableStyle).characters)
        return (plain as NSString).size(withAttributes: [.font: font]).width
    }

    private static func maxWordWidth(of raw: String, font: UIFont) -> CGFloat {
        let plain = String(MarkdownView.inline(raw, style: AppFont.chatTableStyle).characters)
        var widest: CGFloat = 0
        for word in plain.split(whereSeparator: \.isWhitespace) {
            let w = (String(word) as NSString).size(withAttributes: [.font: font]).width
            if w > widest { widest = w }
        }
        return widest
    }

    private func alignment(for column: Int) -> (frame: Alignment, text: TextAlignment) {
        let colAlign = column < table.alignments.count ? table.alignments[column] : .leading
        switch colAlign {
        case .center: return (.center, .center)
        case .trailing: return (.trailing, .trailing)
        case .leading: return (.leading, .leading)
        }
    }
}

/// A code block (README §2 Assistant reply): SURFACE_ALT in a BORDER frame r12; its header names
/// the language (MUTED caption, "text" when none) beside Copy, with no divider; the body in
/// JetBrains Mono 13/19, keywords, strings and numbers in the palette's tints and comments MUTED,
/// up to 240 high and then scrolling both ways. Always left to right, whatever the language around
/// it. Copy takes `copyText` when the box shows only part of it.
struct CodeBlock: View {
    let title: String
    let text: String
    var copyText: String?
    var tint: Color?
    /// The fence's language, for its tints.
    var language: String?
    @ScaledMetric(relativeTo: .footnote) private var lineHeight: CGFloat = 19

    static let maxHeight: CGFloat = 240
    private static let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Text(title)
                    .font(AppFont.caption)
                    .foregroundStyle(tint ?? AppTheme.muted)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 8)
                CopyButton(text: copyText ?? text)
            }
            .padding(.leading, 12)
            .padding(.trailing, 4)
            .padding(.top, 3)
            ScrollView([.horizontal, .vertical]) {
                Text(SyntaxPalette.attributed(text, language: language))
                    .font(AppFont.code)
                    .foregroundStyle(AppTheme.text)
                    .lineSpacing(3)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: true, vertical: true)
                    .padding(.horizontal, 12)
                    .padding(.top, 2)
                    .padding(.bottom, 12)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(height: min(Self.maxHeight, height(of: text)))
        }
        .background(AppTheme.surfaceAlt, in: Self.shape)
        .overlay(Self.shape.strokeBorder(AppTheme.border, lineWidth: 1))
        .environment(\.layoutDirection, .leftToRight)
    }

    /// About one line of footnote text per line, plus the padding (scales with Dynamic Type).
    private func height(of text: String) -> CGFloat {
        CGFloat(MarkdownBlock.lineCount(of: text)) * lineHeight + 14
    }
}

/// Code's tints from the core's highlighter (`SyntaxHighlighter`): KEYWORD, STRING and NUMBER from
/// desktop's palette, comments MUTED, the rest as it is. Text without a language, or very long,
/// stays plain.
enum SyntaxPalette {
    static let maxHighlightedBytes = 40_000

    static func attributed(_ text: String, language: String?) -> AttributedString {
        guard let language, !language.isEmpty, text.utf8.count <= maxHighlightedBytes else { return AttributedString(text) }
        var out = AttributedString()
        for (index, line) in SyntaxHighlighter.highlight(text, language: language).enumerated() {
            if index > 0 { out += AttributedString("\n") }
            for token in line {
                var part = AttributedString(token.text)
                switch token.kind {
                case .keyword: part.foregroundColor = AppTheme.keyword
                case .string: part.foregroundColor = AppTheme.string
                case .number: part.foregroundColor = AppTheme.number
                case .comment: part.foregroundColor = AppTheme.muted
                case .plain: break
                }
                out += part
            }
        }
        return out
    }
}

/// A labelled box inside an opened tool card (README §2 Tool calls): "Label ··· Copy", then the
/// text on SURFACE_ALT r10 in JetBrains Mono, up to 180 high and then scrolling both ways, left to
/// right.
struct ToolDetailBlock: View {
    let label: String
    let text: String
    var copyText: String?
    var language: String?
    @ScaledMetric(relativeTo: .footnote) private var lineHeight: CGFloat = 19

    static let maxHeight: CGFloat = 180

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            DetailLabel(label: label, copy: copyText ?? text)
            ScrollView([.horizontal, .vertical]) {
                Text(SyntaxPalette.attributed(text, language: language))
                    .font(AppFont.code)
                    .foregroundStyle(AppTheme.text)
                    .lineSpacing(3)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: true, vertical: true)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(height: min(Self.maxHeight, CGFloat(MarkdownBlock.lineCount(of: text)) * lineHeight + 18))
            .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .environment(\.layoutDirection, .leftToRight)
        }
    }
}

/// "Label ··· Copy" over a detail box.
private struct DetailLabel: View {
    let label: String
    let copy: String

    var body: some View {
        HStack(spacing: 6) {
            Text(label)
                .font(AppFont.caption)
                .foregroundStyle(AppTheme.muted)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 8)
            CopyButton(text: copy, labelled: false)
        }
    }
}

/// An edit's unified diff (README §2 Tool calls): "Changes · path", then `+` lines on ADDED and
/// `−` lines on REMOVED with their words in TEXT (MUTED on the tints would fail contrast), and the
/// `@@` / `---` / `+++` lines MUTED; up to 180 high, scrolling, left to right.
struct DiffBlock: View {
    let diff: String
    @ScaledMetric(relativeTo: .footnote) private var lineHeight: CGFloat = 19

    var body: some View {
        let lines = MarkdownBlock.splitLines(diff)
        VStack(alignment: .leading, spacing: 5) {
            DetailLabel(label: DiffWords.label(diff), copy: diff)
            ScrollView([.horizontal, .vertical]) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                        Text(line.isEmpty ? " " : line)
                            .font(AppFont.code)
                            .foregroundStyle(DiffWords.isMeta(line) ? AppTheme.muted : AppTheme.text)
                            .padding(.horizontal, 12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Self.background(of: line))
                    }
                }
                .fixedSize(horizontal: true, vertical: true)
                .padding(.vertical, 9)
            }
            .frame(height: min(ToolDetailBlock.maxHeight, CGFloat(lines.count) * lineHeight + 18))
            .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            .environment(\.layoutDirection, .leftToRight)
        }
    }

    private static func background(of line: String) -> Color {
        switch DiffWords.change(line) {
        case .added: AppTheme.added
        case .removed: AppTheme.removed
        case .context: .clear
        }
    }
}

/// Copies `text` and says so for 1.5 s: the copy glyph and "Copy" turn into a ✓ that pops (Reduce
/// Motion: it fades) and "Copied", in TEXT (no SUCCESS tint). `labelled: false` shows the glyph
/// only (a detail box's label row).
struct CopyButton: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let text: String
    var labelled = true
    @State private var copied = false

    var body: some View {
        Button {
            UIPasteboard.general.string = text
            copied = true
            Task {
                try? await Task.sleep(for: .seconds(1.5))
                copied = false
            }
        } label: {
            HStack(spacing: 5) {
                if copied {
                    Image(systemName: "checkmark")
                        .font(AppFont.symbol(.caption2, .bold))
                        .transition(Motion.pop(reduceMotion: reduceMotion))
                } else {
                    Image(systemName: "doc.on.doc")
                        .font(AppFont.symbol(.caption2))
                }
                if labelled {
                    Text(copied ? "Copied" : "Copy")
                }
            }
            .font(AppFont.caption)
            .foregroundStyle(copied ? AppTheme.text : AppTheme.muted)
            .padding(.horizontal, 8)
            .frame(minWidth: 32, minHeight: 32)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .animation(Motion.reduced(reduceMotion, Motion.bounce), value: copied)
        .accessibilityLabel(copied ? "Copied" : "Copy")
        .sensoryFeedback(.success, trigger: copied) { _, new in new }
    }
}
