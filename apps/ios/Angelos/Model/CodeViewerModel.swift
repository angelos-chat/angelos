import Foundation
import HermesCore

/// A highlighted text document cached on an open file or Preview Source (`code_view.rs`).
struct CodeDocument: Equatable, Sendable {
    let highlight: CodeHighlight
    let language: CodeLanguage?
    let isEditable: Bool
    let isLossyUtf8: Bool

    var lines: [CodeLine] { highlight.lines }
    var engine: CodeHighlightEngine { highlight.engine }
    var lineCount: Int { highlight.lines.count }
    var lineNumberDigits: Int { max(1, String(max(1, lineCount)).count) }
    var languageLabel: String { language.map { codeLanguageLabel(language: $0) } ?? "Plain text" }

    /// Detect the language from `path` (and optional gateway hint) and highlight off the main thread.
    static func highlightOffMain(
        text: String, path: String, gatewayLanguage: String?,
        isEditable: Bool = false, isLossyUtf8: Bool = false
    ) async -> CodeDocument {
        let hint = gatewayLanguage.flatMap { $0.isEmpty ? nil : $0 }
        return await Task.detached(priority: .userInitiated) {
            let lang = detectCodeLanguage(path: path, gatewayLanguage: hint)
            return CodeDocument(
                highlight: highlightCode(text: text, language: lang),
                language: lang, isEditable: isEditable, isLossyUtf8: isLossyUtf8
            )
        }.value
    }

    /// Highlight an `FsTextFile` off the main thread, computing editability and lossy-UTF-8 flags once.
    static func highlightOffMain(file: FsTextFile, path: String) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) {
            let hint = file.language.isEmpty ? nil : file.language
            let lang = detectCodeLanguage(path: path, gatewayLanguage: hint)
            return CodeDocument(
                highlight: highlightCode(text: file.text, language: lang),
                language: lang,
                isEditable: fileIsEditable(file: file),
                isLossyUtf8: fileHasLossyUtf8(file: file)
            )
        }.value
    }
}

enum CodeMatchHighlight: Equatable, Sendable { case none, match, active }

struct StyledCodeRun: Equatable, Sendable {
    let text: String
    let kind: CodeTokenKind
    var match: CodeMatchHighlight = .none
    var isTruncationTail: Bool = false
}

enum GoToLineResult: Equatable, Sendable { case jumped(Int), error(String) }

/// Pure Foundation state and row helpers for `CodeViewerView` (Linux-testable).
struct CodeViewerModel: Equatable, Sendable {
    static let maxFindMatches = 10_000
    static let maxDisplayUTF16Units = 10_000

    var wrap = false
    private(set) var documentKey = ""
    private(set) var documentRevision: UInt64 = 0
    private(set) var lineCount = 0
    private(set) var isDiffMode = false
    private(set) var gutterByLine: [Int: DiffGutterKind] = [:]

    var isFindOpen = false
    var findQuery = ""
    var findCaseSensitive = false
    private(set) var findRevision: UInt64 = 0
    private(set) var matches: [CodeMatch] = []
    private(set) var matchesByLine: [Int: [CodeMatch]] = [:]
    private(set) var activeMatchIndex: Int?

    var isGoToLineOpen = false
    var goToInput = ""
    var goToError: String?
    var highlightedLine: Int?

    init() {}

    var activeMatch: CodeMatch? { activeMatchIndex.flatMap { matches.indices.contains($0) ? matches[$0] : nil } }
    var isFindCapped: Bool { matches.count >= Self.maxFindMatches }

    var findCountLabel: String {
        guard !findQuery.isEmpty else { return "" }
        guard !matches.isEmpty else { return "0/0" }
        return "\((activeMatchIndex ?? 0) + 1)/\(isFindCapped ? "10,000+" : "\(matches.count)")"
    }

    mutating func toggleWrap() { wrap.toggle() }

    @discardableResult
    mutating func syncDocument(key: String, lineCount: Int, isDiffMode: Bool) -> Bool {
        let clamped = max(0, lineCount)
        guard key != documentKey || clamped != self.lineCount || isDiffMode != self.isDiffMode else { return false }
        documentKey = key; self.lineCount = clamped; self.isDiffMode = isDiffMode
        documentRevision &+= 1; findRevision &+= 1
        gutterByLine = [:]; matches = []; matchesByLine = [:]; activeMatchIndex = nil
        highlightedLine = nil; goToError = nil
        if isDiffMode { isGoToLineOpen = false }
        return true
    }

    @discardableResult
    mutating func applyGutterMarks(_ marks: [DiffGutterMark], forRevision rev: UInt64) -> Bool {
        guard rev == documentRevision, !isDiffMode else { return false }
        gutterByLine = Self.mapGutterMarks(marks, lineCount: lineCount)
        return true
    }

    static func mapGutterMarks(_ marks: [DiffGutterMark], lineCount: Int) -> [Int: DiffGutterKind] {
        guard lineCount > 0 else { return [:] }
        var map: [Int: DiffGutterKind] = [:]
        for mark in marks where mark.line < UInt32(lineCount) { map[Int(mark.line)] = mark.kind }
        return map
    }

    mutating func openFind() { isGoToLineOpen = false; goToError = nil; isFindOpen = true }
    mutating func closeFind() { isFindOpen = false; findQuery = ""; findRevision &+= 1; matches = []; matchesByLine = [:]; activeMatchIndex = nil }
    mutating func openGoToLine() { guard !isDiffMode else { return }; closeFind(); goToError = nil; isGoToLineOpen = true }
    mutating func closeGoToLine() { isGoToLineOpen = false; goToError = nil }

    mutating func beginFind(query: String, caseSensitive: Bool) -> (docRev: UInt64, findRev: UInt64) {
        findQuery = query; findCaseSensitive = caseSensitive; findRevision &+= 1
        if query.isEmpty { matches = []; matchesByLine = [:]; activeMatchIndex = nil }
        return (documentRevision, findRevision)
    }

    @discardableResult
    mutating func applyFindMatches(_ found: [CodeMatch], forDocumentRevision docRev: UInt64, findRevision fRev: UInt64) -> Bool {
        guard docRev == documentRevision, fRev == findRevision else { return false }
        matches = found; matchesByLine = Dictionary(grouping: found) { Int($0.line) }
        activeMatchIndex = found.isEmpty ? nil : 0
        return true
    }

    mutating func runFind(in text: String, query: String, caseSensitive: Bool? = nil) {
        let cs = caseSensitive ?? findCaseSensitive
        let token = beginFind(query: query, caseSensitive: cs)
        guard !query.isEmpty else { return }
        _ = applyFindMatches(findInCode(text: text, query: query, caseSensitive: cs), forDocumentRevision: token.docRev, findRevision: token.findRev)
    }

    static func findOffMain(text: String, query: String, caseSensitive: Bool) async -> [CodeMatch] {
        guard !query.isEmpty else { return [] }
        return await Task.detached(priority: .userInitiated) { findInCode(text: text, query: query, caseSensitive: caseSensitive) }.value
    }

    @discardableResult
    mutating func nextMatch() -> CodeMatch? {
        guard !matches.isEmpty else { return nil }
        activeMatchIndex = activeMatchIndex.map { ($0 + 1) % matches.count } ?? 0
        return activeMatch
    }
    @discardableResult
    mutating func previousMatch() -> CodeMatch? {
        guard !matches.isEmpty else { return nil }
        activeMatchIndex = activeMatchIndex.map { ($0 - 1 + matches.count) % matches.count } ?? (matches.count - 1)
        return activeMatch
    }
    @discardableResult
    mutating func submitGoToLine(_ raw: String) -> GoToLineResult {
        guard !isDiffMode else { let msg = "Go to line is available for files only."; goToError = msg; return .error(msg) }
        let maxLine = max(1, lineCount)
        guard let parsed = Int(raw.trimmingCharacters(in: .whitespacesAndNewlines)), parsed >= 1, parsed <= maxLine else {
            let msg = "Enter a line between 1 and \(maxLine)."; goToError = msg; return .error(msg)
        }
        goToError = nil; highlightedLine = parsed - 1; isGoToLineOpen = false
        return .jumped(parsed - 1)
    }

    func matches(onLine line: Int) -> [CodeMatch] { matchesByLine[line] ?? [] }
    static func formatLineNumber(_ zeroBasedIndex: Int, digits: Int) -> String {
        let s = String(zeroBasedIndex + 1); return String(repeating: " ", count: max(0, digits - s.count)) + s
    }
    static func searchableText(forDiffRows rows: [DiffLine]) -> String { rows.map(\.text).joined(separator: "\n") }
    static func horizontalScrollAnchor(matchStart: Int, lineUTF16Length: Int) -> Double {
        let len = max(1, min(lineUTF16Length, maxDisplayUTF16Units))
        return min(1, max(0, Double(matchStart) / Double(len)))
    }

    /// Compute the per-line display cap cutoff, keeping surrogate pairs and short grapheme clusters intact.
    static func displayCutoff(in line: String, maxUTF16: Int = maxDisplayUTF16Units) -> (index: String.Index, utf16Limit: Int, omittedChars: Int) {
        let utf16 = line.utf16, total = utf16.count
        guard maxUTF16 >= 0, total > maxUTF16 else { return (line.endIndex, total, 0) }
        var idx = utf16.index(utf16.startIndex, offsetBy: maxUTF16), count = maxUTF16, steps = 0
        while idx > utf16.startIndex && idx.samePosition(in: line) == nil && steps < 16 {
            idx = utf16.index(before: idx); count -= 1; steps += 1
        }
        if let pos = idx.samePosition(in: line) { return (pos, count, line[pos...].count) }
        idx = utf16.index(utf16.startIndex, offsetBy: maxUTF16); count = maxUTF16
        if idx.samePosition(in: line.unicodeScalars) == nil, idx > utf16.startIndex { idx = utf16.index(before: idx); count -= 1 }
        let pos = idx.samePosition(in: line.unicodeScalars) ?? line.startIndex
        return (pos, count, line[pos...].count)
    }

    static func utf16ScalarIndex(in line: String, utf16Offset: Int) -> String.Index {
        let utf16 = line.utf16
        let idx = utf16.index(utf16.startIndex, offsetBy: min(max(0, utf16Offset), utf16.count))
        return idx.samePosition(in: line.unicodeScalars) ?? utf16.index(after: idx).samePosition(in: line.unicodeScalars) ?? line.endIndex
    }

    /// Slice `lineText` into non-overlapping styled runs combining syntax `spans`, Find `matches`, and the display cap.
    static func styledRuns(
        lineText: String, spans: [CodeSpan], matches: [CodeMatch] = [],
        activeMatch: CodeMatch? = nil, maxUTF16: Int = maxDisplayUTF16Units
    ) -> [StyledCodeRun] {
        guard !lineText.isEmpty else { return [] }
        let cutoff = displayCutoff(in: lineText, maxUTF16: maxUTF16), limit = cutoff.utf16Limit
        var runs: [StyledCodeRun] = []
        if matches.isEmpty && spans.isEmpty {
            if limit > 0 { runs.append(StyledCodeRun(text: String(lineText[..<cutoff.index]), kind: .plain)) }
        } else {
            var cuts = [0, limit]
            for s in spans { let a = min(max(Int(s.start), 0), limit), b = min(max(Int(s.end), a), limit); if b > a { cuts.append(a); cuts.append(b) } }
            for m in matches { let a = min(max(Int(m.start), 0), limit), b = min(max(Int(m.end), a), limit); if b > a { cuts.append(a); cuts.append(b) } }
            cuts.sort()
            var si = 0, mi = 0, prev = 0
            for cut in cuts where cut > prev {
                let a = prev, b = cut; prev = cut
                while si < spans.count && Int(spans[si].end) <= a { si += 1 }
                let kind: CodeTokenKind = (si < spans.count && Int(spans[si].start) <= a) ? spans[si].kind : .plain
                while mi < matches.count && Int(matches[mi].end) <= a { mi += 1 }
                let mState: CodeMatchHighlight = if let act = activeMatch, Int(act.start) <= a, b <= Int(act.end) { .active }
                    else if mi < matches.count && Int(matches[mi].start) <= a && b <= Int(matches[mi].end) { .match }
                    else { .none }
                appendRun(&runs, lineText, a, b, kind, mState)
            }
        }
        if cutoff.omittedChars > 0 {
            runs.append(StyledCodeRun(text: " … \(cutoff.omittedChars) more chars", kind: .comment, isTruncationTail: true))
        }
        return runs
    }

    private static func appendRun(
        _ runs: inout [StyledCodeRun], _ lineText: String, _ start: Int, _ end: Int, _ kind: CodeTokenKind, _ match: CodeMatchHighlight
    ) {
        let lo = utf16ScalarIndex(in: lineText, utf16Offset: start), hi = utf16ScalarIndex(in: lineText, utf16Offset: end)
        guard lo < hi else { return }
        let slice = String(lineText[lo..<hi])
        if let last = runs.last, !last.isTruncationTail, last.kind == kind, last.match == match {
            runs[runs.count - 1] = StyledCodeRun(text: last.text + slice, kind: kind, match: match)
        } else {
            runs.append(StyledCodeRun(text: slice, kind: kind, match: match))
        }
    }
}
