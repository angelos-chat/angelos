import HermesCore
import SwiftUI
import UIKit

/// Display mode for `CodeViewerView`: a highlighted file (Files / Preview Source) or a unified diff (Changes).
enum CodeViewerMode {
    case file(text: FsTextFile, code: CodeDocument, gutterMarks: [DiffGutterMark])
    case diff(rows: [DiffLine], copyText: String)

    var isDiff: Bool { if case .diff = self { true } else { false } }
    var lineCount: Int { switch self { case .file(_, let c, _): c.lineCount; case .diff(let r, _): r.count } }
    var languageLabel: String { switch self { case .file(_, let c, _): c.languageLabel; case .diff: "Diff" } }
    var copyText: String { switch self { case .file(let t, _, _): t.text; case .diff(_, let s): s } }
    var searchableText: String { switch self { case .file(let t, _, _): t.text; case .diff(let r, _): CodeViewerModel.searchableText(forDiffRows: r) } }
    var isTruncated: Bool { if case .file(let t, _, _) = self { t.truncated } else { false } }
    var isLossyUtf8: Bool { if case .file(_, let c, _) = self { c.isLossyUtf8 } else { false } }
    var gutterMarks: [DiffGutterMark] { if case .file(_, _, let m) = self { m } else { [] } }
    func lineUTF16Length(at index: Int) -> Int {
        switch self {
        case .file(_, let c, _): c.lines.indices.contains(index) ? c.lines[index].text.utf16.count : 0
        case .diff(let r, _): r.indices.contains(index) ? r[index].text.utf16.count : 0
        }
    }
}

/// Shared read-only IDE-style code and diff viewer (D4, D6, D7, D9).
struct CodeViewerView: View {
    let documentKey: String
    let mode: CodeViewerMode
    var onCopyNotice: (() -> Void)? = nil

    @State private var viewer = CodeViewerModel()
    @State private var scrollTarget: Int?
    @State private var scrollAnchor = UnitPoint(x: 0, y: 0.5)
    @State private var scrollIsMatch = false
    @State private var scrollToken = 0
    @State private var findTask: Task<Void, Never>?
    @State private var viewportWidth: CGFloat = 0
    @FocusState private var focusedField: Field?
    private enum Field: Hashable { case find, goTo }
    private static let activeMatchAnchorID = "code-viewer-active-match"

    var body: some View {
        VStack(spacing: 0) {
            controlBar; Divider()
            if viewer.isFindOpen { findBar; Divider() }
            else if !mode.isDiff && viewer.isGoToLineOpen { goToBar; Divider() }
            scrollBody
            if mode.isTruncated { footerBanner("Showing the start of the file only.") }
            else if mode.isLossyUtf8 { footerBanner("Read-only: file contains invalid UTF-8 bytes.") }
        }
        .onAppear { syncDocument() }
        .onChange(of: documentKey) { _, _ in syncDocument() }
        .onChange(of: mode.gutterMarks) { _, marks in _ = viewer.applyGutterMarks(marks, forRevision: viewer.documentRevision) }
        .onDisappear { findTask?.cancel() }
    }

    private var controlBar: some View {
        HStack(spacing: 10) {
            Text(verbatim: mode.languageLabel).font(AppFont.mono(.caption)).foregroundStyle(AppTheme.muted).lineLimit(1)
            Spacer(minLength: 4)
            Button { viewer.toggleWrap() } label: {
                Text("Wrap").font(AppFont.ui(.caption, viewer.wrap ? .semibold : .regular))
                    .foregroundStyle(viewer.wrap ? AppTheme.accent : AppTheme.muted)
                    .padding(.horizontal, 6).padding(.vertical, 3)
                    .background(viewer.wrap ? AppTheme.accentSoft : Color.clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            }.accessibilityLabel(viewer.wrap ? "Disable Line Wrap" : "Enable Line Wrap")
            Button { if viewer.isFindOpen { closeFind() } else { viewer.openFind(); focusedField = .find } } label: {
                Image(systemName: "magnifyingglass").foregroundStyle(viewer.isFindOpen ? AppTheme.accent : AppTheme.muted)
            }.keyboardShortcut("f", modifiers: .command).accessibilityLabel("Find")
            if !mode.isDiff {
                Button {
                    if viewer.isGoToLineOpen { viewer.closeGoToLine(); focusedField = nil } else { findTask?.cancel(); viewer.openGoToLine(); focusedField = .goTo }
                } label: {
                    Image(systemName: "number").foregroundStyle(viewer.isGoToLineOpen ? AppTheme.accent : AppTheme.muted)
                }.keyboardShortcut("l", modifiers: .command).accessibilityLabel("Go to Line")
            }
            Button { UIPasteboard.general.string = mode.copyText; onCopyNotice?() } label: {
                Image(systemName: "doc.on.doc").foregroundStyle(AppTheme.muted)
            }.accessibilityLabel(mode.isDiff ? "Copy Diff" : "Copy File")
        }
        .buttonStyle(.borderless).font(AppFont.callout).padding(.horizontal, 12).padding(.vertical, 6).background(.bar)
    }

    private var findBar: some View {
        let queryBinding = Binding(get: { viewer.findQuery }, set: { scheduleFind(query: $0, caseSensitive: viewer.findCaseSensitive) })
        return HStack(spacing: 8) {
            TextField("Find…", text: queryBinding)
                .focused($focusedField, equals: .find).font(AppFont.mono(.footnote))
                .textInputAutocapitalization(.never).autocorrectionDisabled().submitLabel(.search)
                .onSubmit { stepMatch(forward: true) }
                .onKeyPress(.escape) { closeFind(); return .handled }
            if !viewer.findCountLabel.isEmpty { Text(verbatim: viewer.findCountLabel).font(AppFont.mono(.caption)).foregroundStyle(AppTheme.muted) }
            Button { scheduleFind(query: viewer.findQuery, caseSensitive: !viewer.findCaseSensitive) } label: {
                Text("Aa").font(AppFont.mono(.caption, viewer.findCaseSensitive ? .bold : .regular))
                    .foregroundStyle(viewer.findCaseSensitive ? AppTheme.accent : AppTheme.muted)
                    .padding(.horizontal, 5).padding(.vertical, 2)
                    .background(viewer.findCaseSensitive ? AppTheme.accentSoft : Color.clear, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
            }.accessibilityLabel(viewer.findCaseSensitive ? "Match Case On" : "Match Case Off")
            Button { stepMatch(forward: false) } label: { Image(systemName: "chevron.up") }
                .disabled(viewer.matches.isEmpty).keyboardShortcut("g", modifiers: [.command, .shift]).accessibilityLabel("Previous Match")
            Button { stepMatch(forward: true) } label: { Image(systemName: "chevron.down") }
                .disabled(viewer.matches.isEmpty).keyboardShortcut("g", modifiers: .command).accessibilityLabel("Next Match")
            Button { closeFind() } label: { Image(systemName: "xmark") }.accessibilityLabel("Close Find")
        }
        .buttonStyle(.borderless).padding(.horizontal, 12).padding(.vertical, 6).background(AppTheme.surface)
    }

    private var goToBar: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                TextField("Line 1–\(max(1, mode.lineCount))", text: $viewer.goToInput)
                    .focused($focusedField, equals: .goTo).font(AppFont.mono(.footnote))
                    .keyboardType(.numberPad).submitLabel(.go).onSubmit { submitGoTo() }
                    .onKeyPress(.escape) { viewer.closeGoToLine(); focusedField = nil; return .handled }
                Button("Go") { submitGoTo() }.font(AppFont.ui(.caption, .semibold))
                Button { viewer.closeGoToLine(); focusedField = nil } label: { Image(systemName: "xmark") }.accessibilityLabel("Close Go to Line")
            }.buttonStyle(.borderless)
            if let error = viewer.goToError { Text(error).font(AppFont.caption).foregroundStyle(AppTheme.danger) }
        }
        .padding(.horizontal, 12).padding(.vertical, 6).background(AppTheme.surface)
    }

    private var rowMinWidth: CGFloat? { viewer.wrap ? nil : max(0, viewportWidth) }

    private var scrollBody: some View {
        let axes: Axis.Set = viewer.wrap ? .vertical : [.horizontal, .vertical]
        return ScrollViewReader { proxy in
            ScrollView(axes) {
                LazyVStack(alignment: .leading, spacing: 0) { rowsContent }
                    .frame(minWidth: rowMinWidth, maxWidth: viewer.wrap ? .infinity : nil, alignment: .leading)
                    .padding(.vertical, 8)
            }
            .defaultScrollAnchor(.topLeading)
            .environment(\.layoutDirection, .leftToRight)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { w in if abs(viewportWidth - w) > 0.5 { viewportWidth = w } }
            .onChange(of: scrollToken) { _, token in
                guard let target = scrollTarget else { return }
                let rowAnchor = UnitPoint(x: 0, y: 0.5)
                let matchAnchor = scrollAnchor
                let useMatchAnchor = scrollIsMatch && !viewer.wrap
                proxy.scrollTo(target, anchor: rowAnchor)
                Task { @MainActor in
                    await Task.yield()
                    guard scrollToken == token else { return }
                    if useMatchAnchor { proxy.scrollTo(Self.activeMatchAnchorID, anchor: matchAnchor) }
                    else { proxy.scrollTo(target, anchor: rowAnchor) }
                }
            }
        }
    }

    @ViewBuilder
    private var rowsContent: some View {
        switch mode {
        case .file(_, let code, _):
            let digits = code.lineNumberDigits, hasGutter = !viewer.gutterByLine.isEmpty, last = max(0, code.lines.count - 1)
            ForEach(0..<code.lines.count, id: \.self) { i in fileRow(index: i, line: code.lines[i], digits: digits, hasGutter: hasGutter, lastIndex: last) }
        case .diff(let rows, _):
            let digits = DiffLine.gutterDigits(rows)
            ForEach(0..<rows.count, id: \.self) { i in diffRow(index: i, line: rows[i], digits: digits) }
        }
    }

    private func fileRow(index: Int, line: CodeLine, digits: Int, hasGutter: Bool, lastIndex: Int) -> some View {
        let active = viewer.activeMatch.flatMap { Int($0.line) == index ? $0 : nil }
        let runs = CodeViewerModel.styledRuns(lineText: line.text, spans: line.spans, matches: viewer.matches(onLine: index), activeMatch: active)
        return HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(verbatim: CodeViewerModel.formatLineNumber(index, digits: digits))
                .font(AppFont.mono(.footnote)).foregroundStyle(AppTheme.faint).accessibilityHidden(true)
            Text(Self.attributed(runs, fontStyle: .footnote)).font(AppFont.mono(.footnote))
                .fixedSize(horizontal: !viewer.wrap, vertical: viewer.wrap)
                .frame(maxWidth: viewer.wrap ? .infinity : nil, alignment: .leading).textSelection(.enabled)
        }
        .padding(.leading, hasGutter ? 12 : 10).padding(.trailing, 10).padding(.vertical, 1)
        .background { if active != nil { Color.clear.id(Self.activeMatchAnchorID) } }
        .frame(minWidth: rowMinWidth, maxWidth: .infinity, alignment: .leading)
        .background(viewer.highlightedLine == index ? AppTheme.accentSoft : Color.clear)
        .overlay(alignment: .leading) { if hasGutter, let mark = viewer.gutterByLine[index] { gutterMark(mark, isLastLine: index == lastIndex) } }
        .id(index)
    }

    @ViewBuilder
    private func gutterMark(_ kind: DiffGutterKind, isLastLine: Bool) -> some View {
        switch kind {
        case .added: Rectangle().fill(AppTheme.success).frame(width: 3).padding(.leading, 2)
        case .modified: Rectangle().fill(AppTheme.warning).frame(width: 3).padding(.leading, 2)
        case .deleted:
            VStack(spacing: 0) {
                if isLastLine { Spacer(minLength: 0) }
                Rectangle().fill(AppTheme.danger).frame(width: 3, height: 5)
                if !isLastLine { Spacer(minLength: 0) }
            }.padding(.leading, 2)
        }
    }

    @ViewBuilder
    private func diffRow(index: Int, line: DiffLine, digits: Int) -> some View {
        let active = viewer.activeMatch.flatMap { Int($0.line) == index ? $0 : nil }
        let runs = CodeViewerModel.styledRuns(lineText: line.text, spans: [], matches: viewer.matches(onLine: index), activeMatch: active)
        switch line.kind {
        case .hunk:
            Text(Self.attributed(runs, fontStyle: .caption, defaultColor: AppTheme.accent)).font(AppFont.mono(.caption))
                .fixedSize(horizontal: !viewer.wrap, vertical: viewer.wrap)
                .padding(.horizontal, 12).padding(.vertical, 4)
                .background { if active != nil { Color.clear.id(Self.activeMatchAnchorID) } }
                .frame(minWidth: rowMinWidth, maxWidth: .infinity, alignment: .leading)
                .background(AppTheme.accentSoft).padding(.top, 6).textSelection(.enabled).id(index)
        case .file, .meta:
            Text(Self.attributed(runs, fontStyle: .caption2, defaultColor: AppTheme.muted)).font(AppFont.mono(.caption2))
                .fixedSize(horizontal: !viewer.wrap, vertical: viewer.wrap)
                .padding(.horizontal, 12).padding(.vertical, 2)
                .background { if active != nil { Color.clear.id(Self.activeMatchAnchorID) } }
                .frame(minWidth: rowMinWidth, maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled).id(index)
        case .context, .added, .removed:
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(verbatim: line.gutter(digits: digits)).foregroundStyle(AppTheme.faint)
                Text(verbatim: line.marker).foregroundStyle(line.kind == .added ? AppTheme.success : line.kind == .removed ? AppTheme.danger : AppTheme.muted)
                Text(Self.attributed(runs, fontStyle: .caption, defaultColor: AppTheme.text))
                    .fixedSize(horizontal: !viewer.wrap, vertical: viewer.wrap)
                    .frame(maxWidth: viewer.wrap ? .infinity : nil, alignment: .leading).textSelection(.enabled)
            }
            .font(AppFont.mono(.caption)).padding(.horizontal, 12).padding(.vertical, 1)
            .background { if active != nil { Color.clear.id(Self.activeMatchAnchorID) } }
            .frame(minWidth: rowMinWidth, maxWidth: .infinity, alignment: .leading)
            .background(line.kind == .added ? AppTheme.added : line.kind == .removed ? AppTheme.removed : Color.clear)
            .accessibilityElement(children: .ignore).accessibilityLabel(Self.spokenDiffLine(line)).id(index)
        }
    }

    private func footerBanner(_ message: String) -> some View {
        Text(message).font(AppFont.caption).foregroundStyle(.secondary).padding(8).frame(maxWidth: .infinity).background(.bar)
    }

    private func syncDocument() {
        let changed = viewer.syncDocument(key: documentKey, lineCount: mode.lineCount, isDiffMode: mode.isDiff)
        _ = viewer.applyGutterMarks(mode.gutterMarks, forRevision: viewer.documentRevision)
        if changed {
            findTask?.cancel()
            if viewer.isFindOpen && !viewer.findQuery.isEmpty { scheduleFind(query: viewer.findQuery, caseSensitive: viewer.findCaseSensitive) }
        }
    }

    private func scheduleFind(query: String, caseSensitive: Bool) {
        findTask?.cancel()
        let token = viewer.beginFind(query: query, caseSensitive: caseSensitive)
        guard !query.isEmpty else { return }
        let buffer = mode.searchableText
        findTask = Task { @MainActor in
            let found = await CodeViewerModel.findOffMain(text: buffer, query: query, caseSensitive: caseSensitive)
            guard !Task.isCancelled else { return }
            if viewer.applyFindMatches(found, forDocumentRevision: token.docRev, findRevision: token.findRev),
               let first = viewer.activeMatch { scrollTo(match: first) }
        }
    }

    private func stepMatch(forward: Bool) { if let m = forward ? viewer.nextMatch() : viewer.previousMatch() { scrollTo(match: m) } }
    private func closeFind() { findTask?.cancel(); viewer.closeFind(); focusedField = nil }
    private func submitGoTo() { if case .jumped(let line) = viewer.submitGoToLine(viewer.goToInput) { focusedField = nil; scrollTo(line: line) } }
    private func scrollTo(line: Int, anchor: UnitPoint = UnitPoint(x: 0, y: 0.5), isMatch: Bool = false) {
        scrollTarget = line; scrollAnchor = anchor; scrollIsMatch = isMatch; scrollToken &+= 1
    }
    private func scrollTo(match: CodeMatch) {
        let line = Int(match.line)
        let x = CodeViewerModel.horizontalScrollAnchor(matchStart: Int(match.start), lineUTF16Length: mode.lineUTF16Length(at: line))
        scrollTo(line: line, anchor: UnitPoint(x: CGFloat(x), y: 0.5), isMatch: true)
    }

    private static func spokenDiffLine(_ line: DiffLine) -> String {
        switch line.kind {
        case .added: "Added line \(line.newLine ?? 0): \(line.text)"
        case .removed: "Removed line \(line.oldLine ?? 0): \(line.text)"
        default: "Line \(line.newLine ?? 0): \(line.text)"
        }
    }

    /// Map all 18 `CodeTokenKind`s onto Mono theme tokens (D9) and overlay Find match tints.
    private static func attributed(_ runs: [StyledCodeRun], fontStyle: AppTextStyle, defaultColor: Color = AppTheme.text) -> AttributedString {
        guard !runs.isEmpty else { return AttributedString(" ") }
        var out = AttributedString()
        for run in runs {
            var part = AttributedString(run.text)
            if run.isTruncationTail { part.foregroundColor = AppTheme.faint } else {
                switch run.kind {
                case .keyword, .variableBuiltin, .tag: part.foregroundColor = AppTheme.keyword
                case .string: part.foregroundColor = AppTheme.string
                case .number, .constant: part.foregroundColor = AppTheme.number
                case .comment: part.foregroundColor = AppTheme.muted
                case .heading, .strong:
                    part.foregroundColor = defaultColor; part[AttributeScopes.SwiftUIAttributes.FontAttribute.self] = AppFont.mono(fontStyle, .bold)
                case .emphasis:
                    part.foregroundColor = defaultColor; part[AttributeScopes.SwiftUIAttributes.FontAttribute.self] = AppFont.mono(fontStyle, italic: true)
                case .link:
                    part.foregroundColor = AppTheme.accent; part[AttributeScopes.SwiftUIAttributes.UnderlineStyleAttribute.self] = .single
                case .plain, .type, .function, .operator, .punctuation, .property, .attribute: part.foregroundColor = defaultColor
                }
            }
            if run.match == .match { part[AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = AppTheme.selection }
            else if run.match == .active { part[AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = AppTheme.warning.opacity(0.35) }
            out += part
        }
        return out
    }
}
