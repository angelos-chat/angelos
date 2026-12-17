import Foundation
import HermesCore
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

enum MarkdownTableAlignment: Equatable, Sendable {
    case leading
    case center
    case trailing
}

struct MarkdownTable: Equatable, Sendable {
    let header: [String]
    let alignments: [MarkdownTableAlignment]
    let rows: [[String]]
}

/// Column widths for a reply's table, in points (auto table layout, CSS `table-layout: auto`
/// style, delegated to core's `markdownTableColumnWidths`). Each column has a `min` width (its
/// widest unbreakable word, padding included, capped at 45% of `available`) and a `max` width (its
/// widest cell on one line, padding included), both at least 44 pt.
/// - `sum(max) <= available`: columns grow proportionally to fill the message column (`scrolls == false`).
/// - `sum(min) < available < sum(max)`: columns fit `available` exactly and cells wrap (`scrolls == false`).
/// - `sum(min) >= available`: columns keep `min` widths and scroll sideways inside the frame (`scrolls == true`).
enum MarkdownTableLayout {
    static func columnWidths(min: [Double], max: [Double], available: Double) -> TableWidths {
        markdownTableColumnWidths(min: min, max: max, available: available)
    }
}

/// Block-level split of assistant Markdown. Inline syntax (bold, code spans, links) is left to
/// `AttributedString(markdown:)` per block; this handles what that parser flattens: fenced code,
/// headings, list items, quotes, and pipe tables.
enum MarkdownBlock: Equatable {
    case paragraph(String)
    case heading(level: Int, text: String)
    case code(language: String?, code: String)
    case listItem(marker: String, text: String, indent: Int)
    case quote(String)
    case rule
    case table(MarkdownTable)

    static func parse(_ text: String) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var fence: (markerScalar: UInt32, language: String?, lines: [String])?
        var activeTable: (header: [String], alignments: [MarkdownTableAlignment], rows: [[String]])?

        func flushParagraph() {
            let joined = Self.trimmingWhitespaceAndNewlines(paragraph.joined(separator: "\n"))
            if !joined.isEmpty { blocks.append(.paragraph(joined)) }
            paragraph = []
        }

        func flushTable() {
            if let table = activeTable {
                blocks.append(.table(MarkdownTable(header: table.header, alignments: table.alignments, rows: table.rows)))
                activeTable = nil
            }
        }

        for line in Self.splitLines(text) {
            let trimmed = Self.trimmingHorizontalWhitespace(line)

            if let open = fence {
                if Self.isClosingFence(trimmed, markerScalar: open.markerScalar) {
                    blocks.append(.code(language: open.language, code: open.lines.joined(separator: "\n")))
                    fence = nil
                } else {
                    fence?.lines.append(line)
                }
                continue
            }

            if var table = activeTable {
                if !Self.trimmingWhitespaceAndNewlines(line).isEmpty,
                   !Self.scalarPrefix(trimmed, matches: "```"),
                   !Self.scalarPrefix(trimmed, matches: "~~~"),
                   Self.heading(trimmed) == nil,
                   !Self.isRule(trimmed),
                   trimmed.unicodeScalars.first != ">",
                   Self.isTableRow(trimmed) {
                    table.rows.append(Self.normalizeTableRow(Self.splitTableRow(trimmed), columnCount: table.header.count))
                    activeTable = table
                    continue
                }
                flushTable()
            }

            if Self.scalarPrefix(trimmed, matches: "```") || Self.scalarPrefix(trimmed, matches: "~~~") {
                flushParagraph()
                let markerScalar = trimmed.unicodeScalars.first!.value
                let info = Self.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst(3)))
                fence = (markerScalar, info.isEmpty ? nil : info, [])
                continue
            }
            if Self.trimmingWhitespaceAndNewlines(line).isEmpty {
                flushParagraph()
                continue
            }
            if let headerLine = paragraph.last,
               Self.isTableRow(headerLine),
               let alignments = Self.parseTableDelimiter(trimmed) {
                let headerCells = Self.splitTableRow(headerLine)
                if headerCells.count == alignments.count {
                    paragraph.removeLast()
                    flushParagraph()
                    activeTable = (headerCells, alignments, [])
                    continue
                }
            }
            if let heading = Self.heading(trimmed) {
                flushParagraph()
                blocks.append(heading)
                continue
            }
            if Self.isRule(trimmed) {
                flushParagraph()
                blocks.append(.rule)
                continue
            }
            if let item = Self.listItem(line) {
                flushParagraph()
                blocks.append(item)
                continue
            }
            if trimmed.unicodeScalars.first == ">" {
                flushParagraph()
                let body = Self.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst()))
                if case .quote(let previous) = blocks.last {
                    blocks[blocks.count - 1] = .quote(previous + "\n" + body)
                } else {
                    blocks.append(.quote(body))
                }
                continue
            }
            // A lazy continuation line of a list item.
            if paragraph.isEmpty, Self.scalarPrefix(line, matches: "  "), case .listItem(let marker, let text, let indent) = blocks.last {
                blocks[blocks.count - 1] = .listItem(marker: marker, text: text + " " + trimmed, indent: indent)
                continue
            }
            paragraph.append(line)
        }

        if let open = fence {
            // Unterminated (e.g. mid-stream): still show it as code.
            blocks.append(.code(language: open.language, code: open.lines.joined(separator: "\n")))
        }
        flushTable()
        flushParagraph()
        return blocks
    }

    /// Split `text` explicitly on the `"\n"` Unicode scalar so Apple and Linux Foundation agree
    /// inside `"\r\n"`, and strip at most one trailing `"\r"` scalar per line.
    static func splitLines(_ text: String) -> [String] {
        text.unicodeScalars.split(separator: "\n", omittingEmptySubsequences: false).map { lineScalars in
            if lineScalars.last == "\r" {
                return String(lineScalars.dropLast())
            }
            return String(lineScalars)
        }
    }

    /// Count lines by scanning `"\n"` Unicode scalars so CRLF (`"\r\n"`, one Swift `Character`
    /// grapheme cluster) counts every line break accurately for shell/code block heights.
    static func lineCount(of text: String) -> Int {
        text.unicodeScalars.reduce(into: 1) { count, scalar in
            if scalar == "\n" { count += 1 }
        }
    }

    fileprivate static func isHorizontalWhitespace(_ scalar: Unicode.Scalar) -> Bool {
        let v = scalar.value
        if v < 0x80 { return v == 0x20 || v == 0x09 }
        return CharacterSet.whitespaces.contains(scalar)
    }

    fileprivate static func isWhitespaceOrNewline(_ scalar: Unicode.Scalar) -> Bool {
        let v = scalar.value
        if v < 0x80 { return v == 0x20 || (v >= 0x09 && v <= 0x0D) }
        return CharacterSet.whitespacesAndNewlines.contains(scalar)
    }

    fileprivate static func isNumberScalar(_ scalar: Unicode.Scalar) -> Bool {
        let v = scalar.value
        if v < 0x80 { return v >= 0x30 && v <= 0x39 }
        return scalar.properties.numericType != nil
    }

    fileprivate static func trimmingHorizontalWhitespace(_ text: String) -> String {
        trimmingScalars(text, where: isHorizontalWhitespace)
    }

    fileprivate static func trimmingWhitespaceAndNewlines(_ text: String) -> String {
        trimmingScalars(text, where: isWhitespaceOrNewline)
    }

    private static func trimmingScalars(_ text: String, where predicate: (Unicode.Scalar) -> Bool) -> String {
        let scalars = text.unicodeScalars
        var start = scalars.startIndex
        while start < scalars.endIndex, predicate(scalars[start]) {
            start = scalars.index(after: start)
        }
        var end = scalars.endIndex
        while end > start {
            let prev = scalars.index(before: end)
            if predicate(scalars[prev]) {
                end = prev
            } else {
                break
            }
        }
        if start == scalars.startIndex && end == scalars.endIndex { return text }
        return String(scalars[start..<end])
    }

    fileprivate static func scalarPrefix(_ text: String, matches prefix: String) -> Bool {
        let s = text.unicodeScalars
        let p = prefix.unicodeScalars
        var si = s.startIndex
        var pi = p.startIndex
        while pi < p.endIndex {
            guard si < s.endIndex, s[si] == p[pi] else { return false }
            si = s.index(after: si)
            pi = p.index(after: pi)
        }
        return true
    }

    private static func isClosingFence(_ trimmed: String, markerScalar: UInt32) -> Bool {
        var count = 0
        for s in trimmed.unicodeScalars {
            guard s.value == markerScalar else { return false }
            count += 1
        }
        return count >= 3
    }

    /// `---`, `***`, `___` (ASCII spaces allowed between the marker scalars).
    fileprivate static func isRule(_ line: String) -> Bool {
        var marker: UInt32?
        var count = 0
        for s in line.unicodeScalars {
            let v = s.value
            if v == 0x20 { continue }
            if let m = marker {
                guard v == m else { return false }
            } else {
                guard v == 0x2D || v == 0x2A || v == 0x5F else { return false }
                marker = v
            }
            count += 1
        }
        return count >= 3
    }

    fileprivate static func heading(_ line: String) -> MarkdownBlock? {
        let scalars = line.unicodeScalars
        var idx = scalars.startIndex
        var hashes = 0
        while idx < scalars.endIndex, scalars[idx].value == 0x23 {
            hashes += 1
            idx = scalars.index(after: idx)
        }
        guard (1...6).contains(hashes), idx < scalars.endIndex, scalars[idx].value == 0x20 else { return nil }
        let rest = String(scalars[scalars.index(after: idx)...])
        return .heading(level: hashes, text: Self.trimmingHorizontalWhitespace(rest))
    }

    fileprivate static func listItem(_ line: String) -> MarkdownBlock? {
        let lineScalars = line.unicodeScalars
        var leadingSpaces = 0
        for s in lineScalars {
            if s.value == 0x20 { leadingSpaces += 1 } else { break }
        }
        let indent = leadingSpaces / 2
        let trimmed = Self.trimmingHorizontalWhitespace(line)
        let scalars = trimmed.unicodeScalars
        guard let first = scalars.first else { return nil }
        let secondIdx = scalars.index(after: scalars.startIndex)
        if (first.value == 0x2D || first.value == 0x2A || first.value == 0x2B),
           secondIdx < scalars.endIndex, scalars[secondIdx].value == 0x20 {
            let bodyScalars = scalars[scalars.index(after: secondIdx)...]
            var marker = "•"
            var textStart = bodyScalars.startIndex
            if textStart < bodyScalars.endIndex, bodyScalars[textStart].value == 0x5B {
                let i1 = bodyScalars.index(after: textStart)
                if i1 < bodyScalars.endIndex {
                    let c1 = bodyScalars[i1].value
                    let i2 = bodyScalars.index(after: i1)
                    if i2 < bodyScalars.endIndex, bodyScalars[i2].value == 0x5D {
                        let i3 = bodyScalars.index(after: i2)
                        if i3 < bodyScalars.endIndex, bodyScalars[i3].value == 0x20 {
                            if c1 == 0x20 {
                                marker = "☐"
                                textStart = bodyScalars.index(after: i3)
                            } else if c1 == 0x78 || c1 == 0x58 {
                                marker = "☑"
                                textStart = bodyScalars.index(after: i3)
                            }
                        }
                    }
                }
            }
            return .listItem(marker: marker, text: String(bodyScalars[textStart...]), indent: indent)
        }
        var idx = scalars.startIndex
        var digitCount = 0
        while idx < scalars.endIndex, Self.isNumberScalar(scalars[idx]) {
            digitCount += 1
            idx = scalars.index(after: idx)
        }
        if digitCount >= 1, digitCount <= 3, idx < scalars.endIndex,
           (scalars[idx].value == 0x2E || scalars[idx].value == 0x29) {
            let afterPunct = scalars.index(after: idx)
            if afterPunct < scalars.endIndex, scalars[afterPunct].value == 0x20 {
                let digits = String(scalars[scalars.startIndex..<idx])
                let body = String(scalars[scalars.index(after: afterPunct)...])
                return .listItem(marker: "\(digits).", text: body, indent: indent)
            }
        }
        return nil
    }

    /// True when `line` contains at least one unescaped `|` character.
    fileprivate static func isTableRow(_ line: String) -> Bool {
        var escaped = false
        for s in line.unicodeScalars {
            if escaped {
                escaped = false
                continue
            }
            if s.value == 0x5C {
                escaped = true
                continue
            }
            if s.value == 0x7C {
                return true
            }
        }
        return false
    }

    /// Splits a GFM pipe-table row into trimmed cell strings, respecting `\|` escapes.
    fileprivate static func splitTableRow(_ line: String) -> [String] {
        let trimmed = trimmingHorizontalWhitespace(line)
        var cells: [String] = []
        var current = String.UnicodeScalarView()
        var escaped = false
        for s in trimmed.unicodeScalars {
            if escaped {
                if s.value == 0x7C {
                    current.append(s)
                } else {
                    current.append("\\")
                    current.append(s)
                }
                escaped = false
            } else if s.value == 0x5C {
                escaped = true
            } else if s.value == 0x7C {
                cells.append(trimmingHorizontalWhitespace(String(current)))
                current.removeAll(keepingCapacity: true)
            } else {
                current.append(s)
            }
        }
        if escaped {
            current.append("\\")
        }
        cells.append(trimmingHorizontalWhitespace(String(current)))
        if cells.first == "" { cells.removeFirst() }
        if cells.last == "" { cells.removeLast() }
        return cells
    }

    fileprivate static func normalizeTableRow(_ cells: [String], columnCount: Int) -> [String] {
        guard columnCount > 0 else { return [] }
        if cells.count == columnCount { return cells }
        if cells.count > columnCount { return Array(cells.prefix(columnCount)) }
        return cells + Array(repeating: "", count: columnCount - cells.count)
    }

    /// Parses a GFM delimiter row (e.g. `| :--- | :---: | ---: |`) or returns `nil`.
    fileprivate static func parseTableDelimiter(_ line: String) -> [MarkdownTableAlignment]? {
        guard isTableRow(line) else { return nil }
        let cells = splitTableRow(line)
        guard !cells.isEmpty else { return nil }
        var alignments: [MarkdownTableAlignment] = []
        alignments.reserveCapacity(cells.count)
        for cell in cells {
            guard !cell.isEmpty else { return nil }
            let scalars = Array(cell.unicodeScalars)
            let leadingColon = scalars.first == ":"
            let trailingColon = scalars.last == ":" && scalars.count > 1
            let start = leadingColon ? 1 : 0
            let end = trailingColon ? scalars.count - 1 : scalars.count
            guard start < end else { return nil }
            for i in start..<end where scalars[i] != "-" {
                return nil
            }
            switch (leadingColon, trailingColon) {
            case (true, true): alignments.append(.center)
            case (false, true): alignments.append(.trailing)
            default: alignments.append(.leading)
            }
        }
        return alignments
    }
}

/// Incremental O(1)-per-scalar line classifier matching `MarkdownBlock.parse` exactly without
/// rescanning accumulated text on every chunk.
private struct PendingLineClassifier: Equatable, Sendable {
    enum FencePhase: Equatable, Sendable {
        case start
        case matching(UInt32, Int)
        case matched(UInt32)
        case failed
    }

    enum HeadingPhase: Equatable, Sendable {
        case start
        case hashes(Int)
        case afterSpace(level: Int, hasNonWS: Bool)
        case failed
    }

    enum RulePhase: Equatable, Sendable {
        case start
        case matching(UInt32, count: Int, sawNonSpaceWS: Bool)
        case failed
    }

    enum ListPhase: Equatable, Sendable {
        case start
        case bullet
        case digits(Int)
        case afterPunct
        case afterSpace(hasNonWS: Bool, isBullet: Bool)
        case failed
    }

    enum CloseFencePhase: Equatable, Sendable {
        case start
        case matching(UInt32, count: Int, sawWS: Bool)
        case failed
    }

    var utf8Count = 0
    var leadingAsciiSpaces = 0
    var inLeadingAsciiSpaces = true
    var firstNonWSOffset: Int? = nil
    var afterLastNonWSOffset = 0
    var firstNonWSAndNLOffset: Int? = nil
    var afterLastNonWSAndNLOffset = 0
    var nonWSScalarCount = 0

    var fencePhase: FencePhase = .start
    var headingPhase: HeadingPhase = .start
    var rulePhase: RulePhase = .start
    var listPhase: ListPhase = .start
    var closeFencePhase: CloseFencePhase = .start
    var isQuote = false
    var containsPipe = false

    /// Scalars recorded immediately after `"- "` / `"* "` / `"+ "` to tell whether a checkbox
    /// (`[ ] ` / `[x] `) might still be forming (at most 5 scalars).
    var afterBulletScalarCount = 0
    var afterBulletStartsWithBracket = false

    static func isWhitespace(_ scalar: Unicode.Scalar) -> Bool {
        MarkdownBlock.isHorizontalWhitespace(scalar)
    }

    static func isWhitespaceOrNewline(_ scalar: Unicode.Scalar) -> Bool {
        MarkdownBlock.isWhitespaceOrNewline(scalar)
    }

    private static func isNumberScalar(_ scalar: Unicode.Scalar) -> Bool {
        MarkdownBlock.isNumberScalar(scalar)
    }

    var isBlank: Bool { firstNonWSOffset == nil }
    var hasNonWSAndNL: Bool { firstNonWSAndNLOffset != nil }

    var isFenceOpener: Bool {
        if case .matched = fencePhase { return true }
        return false
    }

    var isHeading: Bool {
        if case .afterSpace(_, true) = headingPhase { return true }
        return false
    }

    var isRule: Bool {
        if case .matching(_, let count, _) = rulePhase { return count >= 3 }
        return false
    }

    var isListItem: Bool {
        if case .afterSpace(true, _) = listPhase { return true }
        return false
    }

    func isClosingFence(_ markerScalar: UInt32) -> Bool {
        if case .matching(let c, let count, _) = closeFencePhase {
            return c == markerScalar && count >= 3
        }
        return false
    }

    /// True once no future scalars on this line can turn it into a blank line or any non-paragraph
    /// block starter (fence, heading, rule, list item, quote).
    var isDefinitelyParagraph: Bool {
        firstNonWSOffset != nil
            && fencePhase == .failed
            && headingPhase == .failed
            && rulePhase == .failed
            && listPhase == .failed
            && !isQuote
            && !containsPipe
    }

    /// True once a bullet/numbered list item cannot become a rule or change checkbox marker.
    var isListPromotionReady: Bool {
        guard rulePhase == .failed, case .afterSpace(true, let isBullet) = listPhase else { return false }
        if !isBullet { return true }
        if !afterBulletStartsWithBracket { return afterBulletScalarCount >= 1 }
        return afterBulletScalarCount >= 5
    }

    var startsNonParagraphBlock: Bool {
        guard !isBlank else { return false }
        return isFenceOpener || isHeading || isRule || isListItem || isQuote
    }

    mutating func feed(_ scalar: Unicode.Scalar) {
        let offset = utf8Count
        let width = scalar.utf8.count
        utf8Count += width
        let v = scalar.value
        let ws = Self.isWhitespace(scalar)
        let wsnl = ws || Self.isWhitespaceOrNewline(scalar)

        if inLeadingAsciiSpaces {
            if v == 0x20 {
                leadingAsciiSpaces += 1
            } else {
                inLeadingAsciiSpaces = false
            }
        }
        if !wsnl {
            if firstNonWSAndNLOffset == nil { firstNonWSAndNLOffset = offset }
            afterLastNonWSAndNLOffset = utf8Count
        }
        if !ws {
            if firstNonWSOffset == nil { firstNonWSOffset = offset }
            afterLastNonWSOffset = utf8Count
            nonWSScalarCount += 1
        } else if firstNonWSOffset == nil {
            return
        }

        if v == 0x7C {
            containsPipe = true
        }

        // Fast path: once classified as definitely paragraph, no marker state can revive.
        if isDefinitelyParagraph { return }

        // Quote: first non-whitespace scalar is `>`.
        if nonWSScalarCount == 1 && !ws && v == 0x3E {
            isQuote = true
        }

        // Fence opener (` ``` ` or `~~~`).
        switch fencePhase {
        case .start:
            if v == 0x60 || v == 0x7E {
                fencePhase = .matching(v, 1)
            } else {
                fencePhase = .failed
            }
        case .matching(let c, let count):
            if !ws && v == c {
                if count + 1 == 3 {
                    fencePhase = .matched(c)
                } else {
                    fencePhase = .matching(c, count + 1)
                }
            } else {
                fencePhase = .failed
            }
        case .matched, .failed:
            break
        }

        // Closing fence (` ``` ` or `~~~`, >= 3 identical marker scalars, only trailing ws).
        switch closeFencePhase {
        case .start:
            if v == 0x60 || v == 0x7E {
                closeFencePhase = .matching(v, count: 1, sawWS: false)
            } else {
                closeFencePhase = .failed
            }
        case .matching(let c, let count, let sawWS):
            if ws {
                closeFencePhase = .matching(c, count: count, sawWS: true)
            } else if !sawWS && v == c {
                closeFencePhase = .matching(c, count: count + 1, sawWS: false)
            } else {
                closeFencePhase = .failed
            }
        case .failed:
            break
        }

        // Heading (`1...6` `#` + ASCII space + at least one non-ws scalar).
        switch headingPhase {
        case .start:
            headingPhase = (v == 0x23) ? .hashes(1) : .failed
        case .hashes(let count):
            if v == 0x23 {
                headingPhase = count < 6 ? .hashes(count + 1) : .failed
            } else if v == 0x20 {
                headingPhase = .afterSpace(level: count, hasNonWS: false)
            } else {
                headingPhase = .failed
            }
        case .afterSpace(let level, let hasNonWS):
            if !hasNonWS, !ws {
                headingPhase = .afterSpace(level: level, hasNonWS: true)
            }
        case .failed:
            break
        }

        // Horizontal rule (`---`, `***`, `___`, ASCII spaces allowed between scalars, trailing ws trimmed).
        switch rulePhase {
        case .start:
            if v == 0x2D || v == 0x2A || v == 0x5F {
                rulePhase = .matching(v, count: 1, sawNonSpaceWS: false)
            } else {
                rulePhase = .failed
            }
        case .matching(let c, let count, let sawNonSpaceWS):
            if v == 0x20 {
                break
            } else if ws {
                rulePhase = .matching(c, count: count, sawNonSpaceWS: true)
            } else if !sawNonSpaceWS && v == c {
                rulePhase = .matching(c, count: count + 1, sawNonSpaceWS: false)
            } else {
                rulePhase = .failed
            }
        case .failed:
            break
        }

        // List item (`- `, `* `, `+ `, or `1...3` digits + `. ` / `) `, plus at least one non-ws scalar).
        switch listPhase {
        case .start:
            if v == 0x2D || v == 0x2A || v == 0x2B {
                listPhase = .bullet
            } else if Self.isNumberScalar(scalar) {
                listPhase = .digits(1)
            } else {
                listPhase = .failed
            }
        case .bullet:
            if v == 0x20 {
                listPhase = .afterSpace(hasNonWS: false, isBullet: true)
            } else {
                listPhase = .failed
            }
        case .digits(let count):
            if Self.isNumberScalar(scalar) {
                listPhase = count < 3 ? .digits(count + 1) : .failed
            } else if v == 0x2E || v == 0x29 {
                listPhase = .afterPunct
            } else {
                listPhase = .failed
            }
        case .afterPunct:
            if v == 0x20 {
                listPhase = .afterSpace(hasNonWS: false, isBullet: false)
            } else {
                listPhase = .failed
            }
        case .afterSpace(let hasNonWS, let isBullet):
            if isBullet && afterBulletScalarCount < 6 {
                if afterBulletScalarCount == 0 {
                    afterBulletStartsWithBracket = (v == 0x5B)
                }
                afterBulletScalarCount += 1
            }
            if !hasNonWS, !ws {
                listPhase = .afterSpace(hasNonWS: true, isBullet: isBullet)
            }
        case .failed:
            break
        }
    }
}

/// Incremental streaming Markdown parser that processes incoming text in O(new text) amortized.
///
/// Keeps the open block (paragraph, fence, quote, or list item) as a single append-only buffer with
/// O(1) incremental line classification so neither `append(_:)` nor `SessionBox` publication rescans
/// the settled prefix or rebuilds the open block on every chunk. Matches `MarkdownBlock.parse` across
/// all inputs, including blank lines after quotes and list items.
struct StreamingMarkdownState: Equatable, Sendable {
    private enum TailKind: Equatable, Sendable {
        case none
        case paragraph
        case listItem(marker: String, indent: Int)
        case quote
        case fence(marker: String, markerScalar: UInt32, language: String?)
        case table(header: [String], alignments: [MarkdownTableAlignment], rows: [[String]])
    }

    private(set) var settledBlocks: [MarkdownBlock] = []
    private(set) var settledRevision = 0
    /// Monotonic counter of scalar/byte work units performed by parsing/updating (for scaling tests).
    internal private(set) var workUnits = 0

    private var tailKind: TailKind = .none
    /// Append-only buffer for the currently open block (uniquely owned for O(delta) mutation).
    private var tailBuffer = ""
    /// Unfinished line buffer used only while a line's block type is not yet absorbed into `tailBuffer`.
    private var pendingLine = ""
    private var lineClass = PendingLineClassifier()

    // Open-block append-only metadata (all O(1) maintained).
    private var tailLeadingTrimUTF8 = 0
    private var tailTrailingTrimUTF8 = 0
    private var tailHasPendingNewline = false
    private var tailAbsorbedCurrentLine = false
    private var quoteTrimmingLeadingWS = false
    private var fenceHasCompletedLine = false
    private var fenceCurrentLineStartUTF8 = 0
    /// Holds a single trailing `"\r"` at the end of a chunk until the next scalar decides whether
    /// it terminates a `"\r\n"` line (dropped) or is an interior bare `"\r"` (flushed).
    private var pendingTrailingCR = false

    private var totalUTF8Count = 0
    /// Full snapshot retained only for callers of `update(with:)`; cleared by `append(_:)`.
    private var trackedText: String?

    var hasTail: Bool {
        switch tailKind {
        case .none:
            return lineClass.hasNonWSAndNL || lineClass.startsNonParagraphBlock
        case .paragraph:
            return tailLeadingTrimUTF8 < tailTrailingTrimUTF8 || lineClass.hasNonWSAndNL || lineClass.startsNonParagraphBlock
        case .listItem, .quote, .fence, .table:
            return true
        }
    }

    var tailIsParagraph: Bool {
        switch tailKind {
        case .none:
            return !lineClass.startsNonParagraphBlock
        case .paragraph:
            if tailAbsorbedCurrentLine {
                return provisionalAbsorbedTable() == nil
            }
            if lineClass.startsNonParagraphBlock {
                return false
            }
            if !pendingLine.isEmpty && lineClass.hasNonWSAndNL {
                let pendingTrimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                if let alignments = MarkdownBlock.parseTableDelimiter(pendingTrimmed),
                   provisionalTable(alignments: alignments) != nil {
                    return false
                }
            }
            return true
        case .listItem, .quote, .fence, .table:
            return false
        }
    }

    var tail: String {
        switch tailKind {
        case .none:
            return (lineClass.hasNonWSAndNL || lineClass.startsNonParagraphBlock) ? pendingLine : ""
        case .paragraph:
            if tailAbsorbedCurrentLine || pendingLine.isEmpty {
                return tailBuffer
            }
            return tailBuffer + "\n" + pendingLine
        case .listItem, .quote:
            if tailAbsorbedCurrentLine || pendingLine.isEmpty {
                return tailBuffer
            }
            return tailBuffer + "\n" + pendingLine
        case .fence(_, let markerScalar, _):
            if lineClass.isClosingFence(markerScalar) {
                return closedFenceBody()
            }
            return tailBuffer
        case .table:
            return ""
        }
    }

    var tailBlocks: [MarkdownBlock] {
        switch tailKind {
        case .none:
            guard !pendingLine.isEmpty else { return [] }
            return Self.pendingLineBlocks(pendingLine, lineClass: lineClass)

        case .paragraph:
            if tailAbsorbedCurrentLine {
                if let blocks = provisionalAbsorbedTable() {
                    return blocks
                }
                return trimmedParagraphBlock().map { [$0] } ?? []
            }
            if pendingLine.isEmpty || !lineClass.hasNonWSAndNL {
                return trimmedParagraphBlock().map { [$0] } ?? []
            }
            if lineClass.startsNonParagraphBlock {
                var blocks: [MarkdownBlock] = []
                if let p = trimmedParagraphBlock() { blocks.append(p) }
                blocks.append(contentsOf: Self.pendingLineBlocks(pendingLine, lineClass: lineClass))
                return blocks
            }
            let pendingTrimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
            if let alignments = MarkdownBlock.parseTableDelimiter(pendingTrimmed),
               let blocks = provisionalTable(alignments: alignments) {
                return blocks
            }
            let joined = MarkdownBlock.trimmingWhitespaceAndNewlines(tailBuffer + "\n" + pendingLine)
            return joined.isEmpty ? [] : [.paragraph(joined)]

        case .listItem(let marker, let indent):
            if tailAbsorbedCurrentLine {
                return [.listItem(marker: marker, text: trimmedTailBuffer(), indent: indent)]
            }
            if pendingLine.isEmpty || !lineClass.hasNonWSAndNL {
                return [.listItem(marker: marker, text: tailBuffer, indent: indent)]
            }
            if !lineClass.startsNonParagraphBlock, lineClass.leadingAsciiSpaces >= 2 {
                let pendingTrimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                return [.listItem(marker: marker, text: tailBuffer + " " + pendingTrimmed, indent: indent)]
            }
            var blocks: [MarkdownBlock] = [.listItem(marker: marker, text: tailBuffer, indent: indent)]
            blocks.append(contentsOf: Self.pendingLineBlocks(pendingLine, lineClass: lineClass))
            return blocks

        case .quote:
            if tailAbsorbedCurrentLine {
                return [.quote(trimmedTailBuffer())]
            }
            if pendingLine.isEmpty || !lineClass.hasNonWSAndNL {
                return [.quote(tailBuffer)]
            }
            if lineClass.isQuote {
                let pendingTrimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                let body = MarkdownBlock.trimmingHorizontalWhitespace(String(pendingTrimmed.unicodeScalars.dropFirst()))
                return [.quote(tailBuffer + "\n" + body)]
            }
            var blocks: [MarkdownBlock] = [.quote(tailBuffer)]
            blocks.append(contentsOf: Self.pendingLineBlocks(pendingLine, lineClass: lineClass))
            return blocks

        case .fence(_, let markerScalar, let language):
            if lineClass.isClosingFence(markerScalar) {
                return [.code(language: language, code: closedFenceBody())]
            }
            return [.code(language: language, code: tailBuffer)]

        case .table(let header, let alignments, var rows):
            if !pendingLine.isEmpty, lineClass.hasNonWSAndNL {
                let pendingTrimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                if !lineClass.isFenceOpener && !lineClass.isHeading && !lineClass.isRule && !lineClass.isQuote && MarkdownBlock.isTableRow(pendingTrimmed) {
                    rows.append(MarkdownBlock.normalizeTableRow(MarkdownBlock.splitTableRow(pendingTrimmed), columnCount: header.count))
                    return [.table(MarkdownTable(header: header, alignments: alignments, rows: rows))]
                }
                var blocks: [MarkdownBlock] = [.table(MarkdownTable(header: header, alignments: alignments, rows: rows))]
                blocks.append(contentsOf: Self.pendingLineBlocks(pendingLine, lineClass: lineClass))
                return blocks
            }
            return [.table(MarkdownTable(header: header, alignments: alignments, rows: rows))]
        }
    }

    var spacing: CGFloat {
        guard case .listItem = settledBlocks.last else { return 8 }
        let tailStartsWithItem: Bool
        switch tailKind {
        case .listItem:
            tailStartsWithItem = true
        case .none:
            tailStartsWithItem = !lineClass.isFenceOpener && !lineClass.isHeading && !lineClass.isRule && lineClass.isListItem
        case .paragraph, .quote, .fence, .table:
            tailStartsWithItem = false
        }
        return tailStartsWithItem ? 3 : 8
    }

    mutating func reset() {
        let hadSettled = !settledBlocks.isEmpty
        settledBlocks = []
        if hadSettled { settledRevision &+= 1 }
        tailKind = .none
        tailBuffer = ""
        pendingLine = ""
        lineClass = PendingLineClassifier()
        tailLeadingTrimUTF8 = 0
        tailTrailingTrimUTF8 = 0
        tailHasPendingNewline = false
        tailAbsorbedCurrentLine = false
        quoteTrimmingLeadingWS = false
        fenceHasCompletedLine = false
        fenceCurrentLineStartUTF8 = 0
        pendingTrailingCR = false
        totalUTF8Count = 0
        trackedText = nil
    }

    /// Consume only newly appended text in O(delta.utf8.count) amortized, never touching prior bytes.
    mutating func append(_ delta: String) {
        trackedText = nil
        appendDelta(delta)
    }

    /// Replace the entire stream (new turn, resync, or non-append edit) and re-parse from scratch.
    mutating func replace(with text: String) {
        reset()
        appendDelta(text)
    }

    /// Update from a full accumulated snapshot. When `text` extends the previous snapshot, only
    /// the newly appended suffix is parsed; otherwise the parser resets and parses `text`.
    mutating func update(with text: String) {
        if text.isEmpty {
            if totalUTF8Count > 0 || !settledBlocks.isEmpty || hasTail {
                reset()
            }
            return
        }
        if let prev = trackedText {
            let prevLen = prev.utf8.count
            let nextLen = text.utf8.count
            if nextLen == prevLen, utf8PrefixEqual(text, prev, length: prevLen) {
                return
            }
            if nextLen > prevLen, utf8PrefixEqual(text, prev, length: prevLen) {
                let start = text.utf8.index(text.utf8.startIndex, offsetBy: prevLen)
                appendDelta(String(decoding: text.utf8[start...], as: UTF8.self))
                trackedText = text
                return
            }
        }
        replace(with: text)
        trackedText = text
    }

    private mutating func appendDelta(_ delta: String) {
        guard !delta.isEmpty else { return }
        totalUTF8Count += delta.utf8.count
        let utf8 = delta.utf8
        var cursor = utf8.startIndex

        // Resolve a trailing `\r` held from the end of the previous chunk.
        if pendingTrailingCR {
            pendingTrailingCR = false
            if utf8[cursor] == 0x0A {
                workUnits += 1
                finishCurrentLine()
                cursor = utf8.index(after: cursor)
            } else {
                // Not followed by `\n`: flush the held `\r` as part of the current line
                // (its work unit was already counted when held).
                workUnits -= 1
                appendLineSegment("\r")
            }
        }

        while cursor < utf8.endIndex {
            // Split strictly on the `\n` scalar (0x0A) and strip at most one trailing `\r` (0x0D)
            // per line, matching `MarkdownBlock.splitLines` on both Apple and Linux.
            var splitIndex: String.UTF8View.Index?
            var search = cursor
            while search < utf8.endIndex {
                if utf8[search] == 0x0A {
                    splitIndex = search
                    break
                }
                search = utf8.index(after: search)
            }
            if let nl = splitIndex {
                let segEnd: String.UTF8View.Index
                if nl > cursor, utf8[utf8.index(before: nl)] == 0x0D {
                    segEnd = utf8.index(before: nl)
                    workUnits += 1
                } else {
                    segEnd = nl
                }
                if cursor < segEnd {
                    appendLineSegment(String(decoding: utf8[cursor..<segEnd], as: UTF8.self))
                }
                workUnits += 1
                finishCurrentLine()
                cursor = utf8.index(after: nl)
            } else {
                let lastIdx = utf8.index(before: utf8.endIndex)
                let segEnd: String.UTF8View.Index
                if utf8[lastIdx] == 0x0D {
                    segEnd = lastIdx
                    pendingTrailingCR = true
                    workUnits += 1
                } else {
                    segEnd = utf8.endIndex
                }
                if cursor < segEnd {
                    appendLineSegment(String(decoding: utf8[cursor..<segEnd], as: UTF8.self))
                }
                break
            }
        }
    }

    /// Append a newline-free segment to the current open block or pending line in O(segment).
    private mutating func appendLineSegment(_ segment: String) {
        guard !segment.isEmpty else { return }
        workUnits += segment.unicodeScalars.count

        // Fast path 1: inside an open code fence — append directly to `tailBuffer`.
        if case .fence = tailKind {
            tailBuffer.append(segment)
            for scalar in segment.unicodeScalars {
                lineClass.feed(scalar)
            }
            return
        }

        // Fast path 2: current line is already absorbed directly into `tailBuffer`.
        if tailAbsorbedCurrentLine {
            switch tailKind {
            case .paragraph:
                let base = tailBuffer.utf8.count
                tailBuffer.append(segment)
                var pos = base
                for scalar in segment.unicodeScalars {
                    let scalarStart = pos
                    pos += scalar.utf8.count
                    if !PendingLineClassifier.isWhitespaceOrNewline(scalar) {
                        if tailLeadingTrimUTF8 >= tailTrailingTrimUTF8 {
                            tailLeadingTrimUTF8 = scalarStart
                        }
                        tailTrailingTrimUTF8 = pos
                    }
                }
                return

            case .quote:
                for scalar in segment.unicodeScalars {
                    if quoteTrimmingLeadingWS {
                        if PendingLineClassifier.isWhitespace(scalar) { continue }
                        quoteTrimmingLeadingWS = false
                    }
                    tailBuffer.unicodeScalars.append(scalar)
                    if !PendingLineClassifier.isWhitespace(scalar) {
                        tailTrailingTrimUTF8 = tailBuffer.utf8.count
                    }
                }
                return

            case .listItem:
                let base = tailBuffer.utf8.count
                tailBuffer.append(segment)
                var pos = base
                for scalar in segment.unicodeScalars {
                    pos += scalar.utf8.count
                    if !PendingLineClassifier.isWhitespace(scalar) {
                        tailTrailingTrimUTF8 = pos
                    }
                }
                return

            case .none, .fence, .table:
                break
            }
        }

        // Otherwise classify scalar-by-scalar until this line can promote into `tailBuffer`.
        let scalars = segment.unicodeScalars
        var idx = scalars.startIndex
        while idx < scalars.endIndex {
            let scalar = scalars[idx]
            pendingLine.unicodeScalars.append(scalar)
            lineClass.feed(scalar)
            idx = scalars.index(after: idx)
            if tryPromotePendingLine() {
                if idx < scalars.endIndex {
                    let rest = String(scalars[idx...])
                    // Don't double-count scalars already counted above.
                    workUnits -= rest.unicodeScalars.count
                    appendLineSegment(rest)
                }
                return
            }
        }
    }

    /// Promote `pendingLine` into `tailBuffer` once its line kind is irrevocably decided, so all
    /// remaining characters on a long line append directly in O(delta).
    private mutating func tryPromotePendingLine() -> Bool {
        // Promote only on a non-whitespace scalar once at least one non-whitespace/newline scalar
        // is present (so vertical-whitespace-only lines stay blank until finished).
        guard lineClass.afterLastNonWSOffset == lineClass.utf8Count, lineClass.hasNonWSAndNL else { return false }

        switch tailKind {
        case .none:
            if lineClass.isDefinitelyParagraph {
                tailKind = .paragraph
                tailBuffer = pendingLine
                pendingLine = ""
                tailLeadingTrimUTF8 = lineClass.firstNonWSAndNLOffset ?? 0
                tailTrailingTrimUTF8 = lineClass.afterLastNonWSAndNLOffset
                tailHasPendingNewline = false
                tailAbsorbedCurrentLine = true
                lineClass = PendingLineClassifier()
                return true
            }
            if lineClass.isQuote {
                let trimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                let body = MarkdownBlock.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst()))
                tailKind = .quote
                tailBuffer = body
                pendingLine = ""
                tailLeadingTrimUTF8 = 0
                tailTrailingTrimUTF8 = tailBuffer.utf8.count
                tailAbsorbedCurrentLine = true
                quoteTrimmingLeadingWS = body.isEmpty
                lineClass = PendingLineClassifier()
                return true
            }
            if lineClass.isListPromotionReady,
               case .listItem(let marker, let text, let indent) = MarkdownBlock.listItem(pendingLine) {
                tailKind = .listItem(marker: marker, indent: indent)
                tailBuffer = text
                pendingLine = ""
                tailLeadingTrimUTF8 = 0
                tailTrailingTrimUTF8 = tailBuffer.utf8.count
                tailAbsorbedCurrentLine = true
                lineClass = PendingLineClassifier()
                return true
            }
            return false

        case .paragraph:
            if lineClass.isDefinitelyParagraph {
                if tailHasPendingNewline {
                    tailBuffer.append("\n")
                    tailHasPendingNewline = false
                }
                let base = tailBuffer.utf8.count
                tailBuffer.append(pendingLine)
                if let nonWSNL = lineClass.firstNonWSAndNLOffset {
                    if tailLeadingTrimUTF8 >= tailTrailingTrimUTF8 {
                        tailLeadingTrimUTF8 = base + nonWSNL
                    }
                    tailTrailingTrimUTF8 = base + lineClass.afterLastNonWSAndNLOffset
                }
                pendingLine = ""
                tailAbsorbedCurrentLine = true
                lineClass = PendingLineClassifier()
                return true
            }
            return false

        case .quote:
            if lineClass.isQuote {
                let trimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                let body = MarkdownBlock.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst()))
                tailBuffer.append("\n")
                tailBuffer.append(body)
                pendingLine = ""
                tailTrailingTrimUTF8 = tailBuffer.utf8.count
                tailAbsorbedCurrentLine = true
                quoteTrimmingLeadingWS = body.isEmpty
                lineClass = PendingLineClassifier()
                return true
            }
            return false

        case .listItem:
            if lineClass.isDefinitelyParagraph && lineClass.leadingAsciiSpaces >= 2 {
                let trimmed = sliceUTF8(pendingLine, from: lineClass.firstNonWSOffset ?? 0, to: lineClass.afterLastNonWSOffset)
                tailBuffer.append(" ")
                tailBuffer.append(trimmed)
                pendingLine = ""
                tailTrailingTrimUTF8 = tailBuffer.utf8.count
                tailAbsorbedCurrentLine = true
                lineClass = PendingLineClassifier()
                return true
            }
            return false

        case .fence, .table:
            return false
        }
    }

    private mutating func finishCurrentLine() {
        // 1. Inside an open code fence.
        if case .fence(_, let markerScalar, let language) = tailKind {
            if lineClass.isClosingFence(markerScalar) {
                let code = closedFenceBody()
                clearTail()
                appendSettled(.code(language: language, code: code))
            } else {
                tailBuffer.append("\n")
                fenceHasCompletedLine = true
                fenceCurrentLineStartUTF8 = tailBuffer.utf8.count
                lineClass = PendingLineClassifier()
            }
            return
        }

        // 2. Current line was already absorbed into `tailBuffer`.
        if tailAbsorbedCurrentLine {
            switch tailKind {
            case .paragraph:
                if tryPromoteAbsorbedTable() {
                    tailAbsorbedCurrentLine = false
                    lineClass = PendingLineClassifier()
                    return
                }
                tailHasPendingNewline = true
                tailAbsorbedCurrentLine = false
                lineClass = PendingLineClassifier()
                return
            case .quote, .listItem:
                truncateTailBufferToTrailingTrim()
                tailAbsorbedCurrentLine = false
                quoteTrimmingLeadingWS = false
                lineClass = PendingLineClassifier()
                return
            case .none, .fence, .table:
                break
            }
        }

        // 3. Complete `pendingLine` using the O(1) classifier metadata.
        let line = pendingLine
        let cls = lineClass
        pendingLine = ""
        lineClass = PendingLineClassifier()

        if case .table(let header, let alignments, var rows) = tailKind {
            if cls.hasNonWSAndNL {
                let trimmed = sliceUTF8(line, from: cls.firstNonWSOffset ?? 0, to: cls.afterLastNonWSOffset)
                if !cls.isFenceOpener && !cls.isHeading && !cls.isRule && !cls.isQuote && MarkdownBlock.isTableRow(trimmed) {
                    rows.append(MarkdownBlock.normalizeTableRow(MarkdownBlock.splitTableRow(trimmed), columnCount: header.count))
                    tailKind = .table(header: header, alignments: alignments, rows: rows)
                    return
                }
            }
            settleActiveTail()
        }

        // Blank line (including vertical-whitespace-only lines like `\r`, `\u{0B}`, `\u{0C}`):
        // flushes an open paragraph, but keeps `.quote` and `.listItem` mergeable
        // (matching `MarkdownBlock.parse` across blank lines).
        if !cls.hasNonWSAndNL {
            if case .paragraph = tailKind {
                settleActiveTail()
            }
            return
        }

        let trimmed = sliceUTF8(line, from: cls.firstNonWSOffset ?? 0, to: cls.afterLastNonWSOffset)

        if case .paragraph = tailKind,
           !cls.isFenceOpener && !cls.isHeading && !cls.isRule && !cls.isQuote,
           let alignments = MarkdownBlock.parseTableDelimiter(trimmed),
           promoteLastParagraphLineToTable(alignments: alignments) {
            return
        }

        if cls.isFenceOpener, let (marker, markerScalar, language) = Self.fenceOpener(trimmed) {
            settleActiveTail()
            tailKind = .fence(marker: marker, markerScalar: markerScalar, language: language)
            tailBuffer = ""
            fenceHasCompletedLine = false
            fenceCurrentLineStartUTF8 = 0
            return
        }
        if cls.isHeading, let heading = MarkdownBlock.heading(trimmed) {
            settleActiveTail()
            appendSettled(heading)
            return
        }
        if cls.isRule {
            settleActiveTail()
            appendSettled(.rule)
            return
        }
        if cls.isListItem, case .listItem(let marker, let text, let indent) = MarkdownBlock.listItem(line) {
            settleActiveTail()
            tailKind = .listItem(marker: marker, indent: indent)
            tailBuffer = text
            tailLeadingTrimUTF8 = 0
            tailTrailingTrimUTF8 = tailBuffer.utf8.count
            return
        }
        if cls.isQuote {
            let body = MarkdownBlock.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst()))
            if case .quote = tailKind {
                tailBuffer.append("\n")
                tailBuffer.append(body)
                tailTrailingTrimUTF8 = tailBuffer.utf8.count
            } else {
                settleActiveTail()
                tailKind = .quote
                tailBuffer = body
                tailLeadingTrimUTF8 = 0
                tailTrailingTrimUTF8 = tailBuffer.utf8.count
            }
            return
        }
        if cls.leadingAsciiSpaces >= 2, case .listItem = tailKind {
            tailBuffer.append(" ")
            tailBuffer.append(trimmed)
            tailTrailingTrimUTF8 = tailBuffer.utf8.count
            return
        }
        if case .paragraph = tailKind {
            if tailHasPendingNewline {
                tailBuffer.append("\n")
                tailHasPendingNewline = false
            }
            let base = tailBuffer.utf8.count
            tailBuffer.append(line)
            if let nonWSNL = cls.firstNonWSAndNLOffset {
                if tailLeadingTrimUTF8 >= tailTrailingTrimUTF8 {
                    tailLeadingTrimUTF8 = base + nonWSNL
                }
                tailTrailingTrimUTF8 = base + cls.afterLastNonWSAndNLOffset
            }
            tailHasPendingNewline = true
        } else {
            settleActiveTail()
            tailKind = .paragraph
            tailBuffer = line
            tailLeadingTrimUTF8 = cls.firstNonWSAndNLOffset ?? 0
            tailTrailingTrimUTF8 = cls.afterLastNonWSAndNLOffset
            tailHasPendingNewline = true
        }
    }

    private mutating func truncateTailBufferToTrailingTrim() {
        let excess = tailBuffer.utf8.count - tailTrailingTrimUTF8
        guard excess > 0 else { return }
        let idx = tailBuffer.utf8.index(tailBuffer.utf8.endIndex, offsetBy: -excess)
        tailBuffer.removeSubrange(idx...)
    }

    private mutating func settleActiveTail() {
        switch tailKind {
        case .none:
            return
        case .paragraph:
            if let block = trimmedParagraphBlock() {
                appendSettled(block)
            }
        case .listItem(let marker, let indent):
            appendSettled(.listItem(marker: marker, text: trimmedTailBuffer(), indent: indent))
        case .quote:
            appendSettled(.quote(trimmedTailBuffer()))
        case .fence(_, _, let language):
            appendSettled(.code(language: language, code: tailBuffer))
        case .table(let header, let alignments, let rows):
            appendSettled(.table(MarkdownTable(header: header, alignments: alignments, rows: rows)))
        }
        clearTail()
    }

    private func provisionalTable(alignments: [MarkdownTableAlignment]) -> [MarkdownBlock]? {
        let headerLine: String
        let prefix: String
        if let lastNL = tailBuffer.lastIndex(of: "\n") {
            prefix = String(tailBuffer[..<lastNL])
            headerLine = String(tailBuffer[tailBuffer.index(after: lastNL)...])
        } else {
            prefix = ""
            headerLine = tailBuffer
        }
        guard MarkdownBlock.isTableRow(headerLine) else { return nil }
        let headerCells = MarkdownBlock.splitTableRow(headerLine)
        guard headerCells.count == alignments.count else { return nil }
        var blocks: [MarkdownBlock] = []
        let trimmedPrefix = MarkdownBlock.trimmingWhitespaceAndNewlines(prefix)
        if !trimmedPrefix.isEmpty {
            blocks.append(.paragraph(trimmedPrefix))
        }
        blocks.append(.table(MarkdownTable(header: headerCells, alignments: alignments, rows: [])))
        return blocks
    }

    private func provisionalAbsorbedTable() -> [MarkdownBlock]? {
        guard let lastNL = tailBuffer.lastIndex(of: "\n") else { return nil }
        let delimiterLine = MarkdownBlock.trimmingHorizontalWhitespace(String(tailBuffer[tailBuffer.index(after: lastNL)...]))
        guard let alignments = MarkdownBlock.parseTableDelimiter(delimiterLine) else { return nil }
        let beforeDelimiter = String(tailBuffer[..<lastNL])
        let headerLine: String
        let prefix: String
        if let prevNL = beforeDelimiter.lastIndex(of: "\n") {
            prefix = String(beforeDelimiter[..<prevNL])
            headerLine = String(beforeDelimiter[beforeDelimiter.index(after: prevNL)...])
        } else {
            prefix = ""
            headerLine = beforeDelimiter
        }
        guard MarkdownBlock.isTableRow(headerLine) else { return nil }
        let headerCells = MarkdownBlock.splitTableRow(headerLine)
        guard headerCells.count == alignments.count else { return nil }
        var blocks: [MarkdownBlock] = []
        let trimmedPrefix = MarkdownBlock.trimmingWhitespaceAndNewlines(prefix)
        if !trimmedPrefix.isEmpty {
            blocks.append(.paragraph(trimmedPrefix))
        }
        blocks.append(.table(MarkdownTable(header: headerCells, alignments: alignments, rows: [])))
        return blocks
    }

    private mutating func promoteLastParagraphLineToTable(alignments: [MarkdownTableAlignment]) -> Bool {
        let headerLine: String
        let prefix: String
        if let lastNL = tailBuffer.lastIndex(of: "\n") {
            prefix = String(tailBuffer[..<lastNL])
            headerLine = String(tailBuffer[tailBuffer.index(after: lastNL)...])
        } else {
            prefix = ""
            headerLine = tailBuffer
        }
        guard MarkdownBlock.isTableRow(headerLine) else { return false }
        let headerCells = MarkdownBlock.splitTableRow(headerLine)
        guard headerCells.count == alignments.count else { return false }
        let trimmedPrefix = MarkdownBlock.trimmingWhitespaceAndNewlines(prefix)
        if !trimmedPrefix.isEmpty {
            appendSettled(.paragraph(trimmedPrefix))
        }
        clearTail()
        tailKind = .table(header: headerCells, alignments: alignments, rows: [])
        return true
    }

    private mutating func tryPromoteAbsorbedTable() -> Bool {
        guard let lastNL = tailBuffer.lastIndex(of: "\n") else { return false }
        let delimiterLine = MarkdownBlock.trimmingHorizontalWhitespace(String(tailBuffer[tailBuffer.index(after: lastNL)...]))
        guard let alignments = MarkdownBlock.parseTableDelimiter(delimiterLine) else { return false }
        let beforeDelimiter = String(tailBuffer[..<lastNL])
        let headerLine: String
        let prefix: String
        if let prevNL = beforeDelimiter.lastIndex(of: "\n") {
            prefix = String(beforeDelimiter[..<prevNL])
            headerLine = String(beforeDelimiter[beforeDelimiter.index(after: prevNL)...])
        } else {
            prefix = ""
            headerLine = beforeDelimiter
        }
        guard MarkdownBlock.isTableRow(headerLine) else { return false }
        let headerCells = MarkdownBlock.splitTableRow(headerLine)
        guard headerCells.count == alignments.count else { return false }
        let trimmedPrefix = MarkdownBlock.trimmingWhitespaceAndNewlines(prefix)
        if !trimmedPrefix.isEmpty {
            appendSettled(.paragraph(trimmedPrefix))
        }
        clearTail()
        tailKind = .table(header: headerCells, alignments: alignments, rows: [])
        return true
    }

    private mutating func clearTail() {
        tailKind = .none
        tailBuffer = ""
        lineClass = PendingLineClassifier()
        tailLeadingTrimUTF8 = 0
        tailTrailingTrimUTF8 = 0
        tailHasPendingNewline = false
        tailAbsorbedCurrentLine = false
        quoteTrimmingLeadingWS = false
        fenceHasCompletedLine = false
        fenceCurrentLineStartUTF8 = 0
    }

    private func trimmedParagraphBlock() -> MarkdownBlock? {
        guard tailLeadingTrimUTF8 < tailTrailingTrimUTF8 else { return nil }
        if tailLeadingTrimUTF8 == 0 && tailTrailingTrimUTF8 == tailBuffer.utf8.count {
            return .paragraph(tailBuffer)
        }
        return .paragraph(sliceUTF8(tailBuffer, from: tailLeadingTrimUTF8, to: tailTrailingTrimUTF8))
    }

    private func trimmedTailBuffer() -> String {
        if tailLeadingTrimUTF8 == 0 && tailTrailingTrimUTF8 == tailBuffer.utf8.count {
            return tailBuffer
        }
        guard tailLeadingTrimUTF8 < tailTrailingTrimUTF8 else { return "" }
        return sliceUTF8(tailBuffer, from: tailLeadingTrimUTF8, to: tailTrailingTrimUTF8)
    }

    private func closedFenceBody() -> String {
        guard fenceHasCompletedLine else { return "" }
        let end = max(0, fenceCurrentLineStartUTF8 - 1)
        if end == 0 { return "" }
        return sliceUTF8(tailBuffer, from: 0, to: end)
    }

    private func sliceUTF8(_ string: String, from startOffset: Int, to endOffset: Int) -> String {
        if startOffset == 0 && endOffset == string.utf8.count { return string }
        guard startOffset < endOffset else { return "" }
        let start = string.utf8.index(string.utf8.startIndex, offsetBy: startOffset)
        let end = string.utf8.index(string.utf8.startIndex, offsetBy: endOffset)
        return String(decoding: string.utf8[start..<end], as: UTF8.self)
    }

    private mutating func appendSettled(_ block: MarkdownBlock) {
        settledBlocks.append(block)
        settledRevision &+= 1
    }

    private static func fenceOpener(_ trimmed: String) -> (marker: String, markerScalar: UInt32, language: String?)? {
        if MarkdownBlock.scalarPrefix(trimmed, matches: "```") {
            let info = MarkdownBlock.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst(3)))
            return ("```", 0x60, info.isEmpty ? nil : info)
        }
        if MarkdownBlock.scalarPrefix(trimmed, matches: "~~~") {
            let info = MarkdownBlock.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst(3)))
            return ("~~~", 0x7E, info.isEmpty ? nil : info)
        }
        return nil
    }

    private static func pendingLineBlocks(_ line: String, lineClass cls: PendingLineClassifier) -> [MarkdownBlock] {
        guard cls.hasNonWSAndNL else { return [] }
        let start = line.utf8.index(line.utf8.startIndex, offsetBy: cls.firstNonWSOffset ?? 0)
        let end = line.utf8.index(line.utf8.startIndex, offsetBy: cls.afterLastNonWSOffset)
        let trimmed = (cls.firstNonWSOffset == 0 && cls.afterLastNonWSOffset == line.utf8.count)
            ? line : String(decoding: line.utf8[start..<end], as: UTF8.self)
        if cls.isFenceOpener, let (_, _, language) = fenceOpener(trimmed) {
            return [.code(language: language, code: "")]
        }
        if cls.isHeading, let heading = MarkdownBlock.heading(trimmed) { return [heading] }
        if cls.isRule { return [.rule] }
        if cls.isListItem, let item = MarkdownBlock.listItem(line) { return [item] }
        if cls.isQuote {
            return [.quote(MarkdownBlock.trimmingHorizontalWhitespace(String(trimmed.unicodeScalars.dropFirst())))]
        }
        guard let wsStart = cls.firstNonWSAndNLOffset, wsStart < cls.afterLastNonWSAndNLOffset else { return [] }
        if wsStart == 0 && cls.afterLastNonWSAndNLOffset == line.utf8.count {
            return [.paragraph(line)]
        }
        let pStart = line.utf8.index(line.utf8.startIndex, offsetBy: wsStart)
        let pEnd = line.utf8.index(line.utf8.startIndex, offsetBy: cls.afterLastNonWSAndNLOffset)
        return [.paragraph(String(decoding: line.utf8[pStart..<pEnd], as: UTF8.self))]
    }

    private mutating func utf8PrefixEqual(_ a: String, _ b: String, length: Int) -> Bool {
        if length == 0 { return true }
        workUnits += length
        let fast: Bool? = a.utf8.withContiguousStorageIfAvailable { abuf in
            b.utf8.withContiguousStorageIfAvailable { bbuf in
                guard abuf.count >= length, bbuf.count >= length,
                      let ap = abuf.baseAddress, let bp = bbuf.baseAddress else { return false }
                return memcmp(ap, bp, length) == 0
            }
        } ?? nil
        if let fast { return fast }
        let aEnd = a.utf8.index(a.utf8.startIndex, offsetBy: length)
        let bEnd = b.utf8.index(b.utf8.startIndex, offsetBy: length)
        return a.utf8[..<aEnd].elementsEqual(b.utf8[..<bEnd])
    }
}

enum MarkdownLinkDestination: Equatable, Sendable {
    case web(URL), previewFile(String), previewAddress(String)
}

/// Validates and sanitizes links parsed from untrusted Markdown (`MarkdownView`) and message files.
/// Safe `http(s)` links stay verbatim; safe gateway paths, `#media:<path>`, and `#preview:<target>`
/// survive sanitization under the unregistered `angelos-md` scheme for `MarkdownLinkPolicy` (D7).
enum MarkdownLinks {
    static let maxLength = 4096
    static let internalScheme = "angelos-md"

    static func safeURL(from raw: String) -> URL? {
        guard !raw.isEmpty, raw.utf8.count <= maxLength else { return nil }
        for scalar in raw.unicodeScalars {
            let v = scalar.value
            if v <= 0x20 || v == 0x7F || (v >= 0x80 && v <= 0x9F) || v == 0x5C
                || CharacterSet.whitespacesAndNewlines.contains(scalar)
                || CharacterSet.controlCharacters.contains(scalar) { return nil }
        }
        guard let sep = raw.range(of: "://") else { return nil }
        let scheme = raw[..<sep.lowerBound].lowercased()
        guard scheme == "http" || scheme == "https" else { return nil }
        let rest = raw[sep.upperBound...]
        guard let first = rest.first, first != "/", first != "\\" else { return nil }
        let authorityEnd = rest.firstIndex(where: { $0 == "/" || $0 == "?" || $0 == "#" }) ?? rest.endIndex
        let authority = rest[..<authorityEnd]
        guard !authority.isEmpty, !authority.contains("@") else { return nil }
        guard let c = URLComponents(string: raw),
              let s = c.scheme?.lowercased(), s == "http" || s == "https",
              let host = c.host, !host.isEmpty,
              c.user == nil, c.password == nil, c.percentEncodedUser == nil, c.percentEncodedPassword == nil
        else { return nil }
        return URL(string: raw)
    }

    static func isAllowed(_ url: URL) -> Bool { safeURL(from: url.absoluteString) != nil }

    static func isLoopbackWebURL(_ url: URL) -> Bool {
        guard let safe = safeURL(from: url.absoluteString),
              let host = URLComponents(url: safe, resolvingAgainstBaseURL: false)?.host?
                  .trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased(),
              !host.isEmpty else { return false }
        if host == "localhost" || host == "::1" || host == "0.0.0.0"
            || (host.hasSuffix(".localhost") && host.count > 10) { return true }
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        return parts.count == 4 && parts[0] == "127" && parts.allSatisfy { p in
            !p.isEmpty && (p.count == 1 || !p.hasPrefix("0"))
                && p.allSatisfy({ $0 >= "0" && $0 <= "9" }) && (Int(p).map { (0...255).contains($0) } ?? false)
        }
    }

    static func destination(for raw: String) -> MarkdownLinkDestination? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.utf8.count <= maxLength,
              !trimmed.unicodeScalars.contains(where: { $0.value < 0x20 || $0.value == 0x7F || (0x80...0x9F).contains($0.value) || $0.value == 0x5C })
        else { return nil }
        if let web = safeURL(from: trimmed) { return .web(web) }
        if trimmed.hasPrefix("#media:") {
            guard let decoded = decodePercentStrict(String(trimmed.dropFirst(7))), isSafeGatewayFileLink(decoded) else { return nil }
            return .previewFile(decoded)
        }
        if trimmed.hasPrefix("#preview:") {
            guard let decoded = decodePercentStrict(String(trimmed.dropFirst(9)))?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !decoded.isEmpty else { return nil }
            let lower = decoded.lowercased()
            guard !["file:", "javascript:", "data:", "about:"].contains(where: lower.hasPrefix) else { return nil }
            return .previewAddress(decoded)
        }
        let lower = trimmed.lowercased()
        let blocked = ["file:", "javascript:", "data:", "mailto:", "tel:", "sms:", "facetime:", "shortcuts:", "itms-services:"]
        guard !trimmed.hasPrefix("#"), !trimmed.contains("://"), !trimmed.contains(where: \.isWhitespace),
              !blocked.contains(where: lower.hasPrefix) else { return nil }
        let bare = String(trimmed.prefix { $0 != "?" && $0 != "#" })
        let name = bare.split(separator: "/", omittingEmptySubsequences: false).last.map(String.init) ?? bare
        guard let dot = name.lastIndex(of: "."), dot > name.startIndex else { return nil }
        let extLen = name.distance(from: name.index(after: dot), to: name.endIndex)
        return (1...10).contains(extLen) && isSafeGatewayFileLink(trimmed) ? .previewFile(trimmed) : nil
    }

    static func encodeInternalLink(_ dest: MarkdownLinkDestination) -> URL? {
        var c = URLComponents(); c.scheme = internalScheme
        switch dest {
        case .web(let url): return url
        case .previewFile(let path): c.host = "file"; c.queryItems = [URLQueryItem(name: "target", value: path)]
        case .previewAddress(let raw): c.host = "preview"; c.queryItems = [URLQueryItem(name: "target", value: raw)]
        }
        return c.url
    }

    static func decodeInternalLink(_ url: URL) -> MarkdownLinkDestination? {
        guard url.scheme?.lowercased() == internalScheme,
              let c = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let target = c.queryItems?.first(where: { $0.name == "target" })?.value, !target.isEmpty else { return nil }
        switch c.host?.lowercased() {
        case "file": return isSafeGatewayFileLink(target) ? .previewFile(target) : nil
        case "preview": return .previewAddress(target)
        default: return nil
        }
    }

    static func stripDisallowedLinks(_ input: AttributedString) -> AttributedString {
        var parsed = input
        var updates: [(Range<AttributedString.Index>, URL?)] = []
        for run in parsed.runs {
            if run.link == nil, let image = run.imageURL,
               case .previewFile(let path) = destination(for: image.absoluteString) {
                updates.append((run.range, encodeInternalLink(.previewFile(path))))
                continue
            }
            guard let url = run.link, safeURL(from: url.absoluteString) == nil else { continue }
            updates.append((run.range, destination(for: url.absoluteString).flatMap(encodeInternalLink)))
        }
        for (range, replacement) in updates { parsed[range].link = replacement }
        return parsed
    }

    static func sanitizeInline(_ text: String) -> AttributedString {
        #if canImport(Darwin)
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return stripDisallowedLinks((try? AttributedString(markdown: text, options: options)) ?? AttributedString(text))
        #else
        return stripDisallowedLinks(AttributedString(text))
        #endif
    }

    private static func isSafeGatewayFileLink(_ path: String) -> Bool {
        switch classifyMessageFilePath(path: path) {
        case .gatewayAbsolute: workspaceContains(root: "/", path: path)
        case .gatewayRelative: true
        case .externalUrl, .unsafe: false
        }
    }

    private static func decodePercentStrict(_ raw: String) -> String? {
        let bytes = Array(raw.utf8)
        var out: [UInt8] = []; out.reserveCapacity(bytes.count); var i = 0
        while i < bytes.count {
            if bytes[i] == 0x25 {
                guard i + 2 < bytes.count,
                      Character(UnicodeScalar(bytes[i + 1])).isHexDigit,
                      Character(UnicodeScalar(bytes[i + 2])).isHexDigit,
                      let v = UInt8(String(decoding: bytes[(i + 1)...(i + 2)], as: UTF8.self), radix: 16) else { return nil }
                out.append(v); i += 3
            } else {
                out.append(bytes[i]); i += 1
            }
        }
        return String(bytes: out, encoding: .utf8)
    }
}
