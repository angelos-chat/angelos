import Foundation
import HermesCore
import XCTest
@testable import Angelos

final class FormattingTests: XCTestCase {
    func testUsageReportKeepsGatewayDetailsAndExtractsOnlyQuotaRows() throws {
        let text = """
        📊 **Session Info**
        _(Detailed usage available after the first agent response)_

        Provider: antigravity-subscription-directsdk
        Gemini (Weekly): 88% remaining (12% used) · resets in 2d 0h (2026-11-14 00:52 WET)
        Claude/GPT (5h): 100% remaining (0% used)
        Gemini 4 Argon (Weekly): 0% remaining (100% used)
        Unavailable: unknown
        """
        let report = UsageReport(text: text)
        XCTAssertEqual(report.text, text)
        XCTAssertEqual(report.rows.count, 6)
        XCTAssertEqual(report.rows.first, .markdown(.paragraph("📊 **Session Info**\n_(Detailed usage available after the first agent response)_")))
        let quotas = report.rows.compactMap { row -> UsageReport.Quota? in
            if case .quota(let quota) = row { return quota }
            return nil
        }
        XCTAssertEqual(quotas.map(\.remainingFraction), [0.88, 1, 0])
        let weekly = try XCTUnwrap(quotas.first)
        XCTAssertEqual(weekly.label, "Gemini (Weekly)")
        XCTAssertEqual(weekly.used, "12%")
        XCTAssertEqual(weekly.reset, "resets in 2d 0h (2026-11-14 00:52 WET)")
        XCTAssertNil(quotas.last?.reset)
        XCTAssertEqual(report.rows.last, .markdown(.paragraph("Unavailable: unknown")))
    }

    private var calendar: Calendar = {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "UTC")!
        return c
    }()

    private func date(_ text: String) -> Date {
        ISO8601DateFormatter().date(from: text)!
    }

    func testRelativeTimeStrings() {
        let now = date("2026-11-12T15:00:00Z")  // a Thursday
        let s = { (d: String) in RelativeTime.string(for: self.date(d), now: now, calendar: self.calendar, locale: Locale(identifier: "en_US")) }
        XCTAssertEqual(s("2026-11-12T14:59:30Z"), "Just now")
        XCTAssertEqual(s("2026-11-12T14:55:00Z"), "5m ago")
        XCTAssertEqual(s("2026-11-12T12:00:00Z"), "3h ago")
        XCTAssertEqual(s("2026-11-11T23:00:00Z"), "Yesterday")
        XCTAssertEqual(s("2026-11-09T10:00:00Z"), "Monday")
        XCTAssertEqual(s("2026-03-04T10:00:00Z"), "Mar 4")
        XCTAssertEqual(s("2025-03-04T10:00:00Z"), "Mar 4, 2025")
    }

    func testSessionBuckets() {
        let now = date("2026-11-12T15:00:00Z")
        let b = { (d: String?) in RelativeTime.bucket(for: d.map(self.date), now: now, calendar: self.calendar) }
        XCTAssertEqual(b(nil), .today)
        XCTAssertEqual(b("2026-11-12T01:00:00Z"), .today)
        XCTAssertEqual(b("2026-11-11T01:00:00Z"), .yesterday)
        XCTAssertEqual(b("2026-11-06T01:00:00Z"), .lastWeek)
        XCTAssertEqual(b("2026-10-01T01:00:00Z"), .older)
    }

    func testMarkdownBlocks() {
        let text = """
        # Plan
        Run **this**:

        ```sh
        ls -la

        echo hi
        ```
        - first
          continued
        2. second
        - [x] done
        > quoted
        > more
        ---
        tail
        """
        XCTAssertEqual(MarkdownBlock.parse(text), [
            .heading(level: 1, text: "Plan"),
            .paragraph("Run **this**:"),
            .code(language: "sh", code: "ls -la\n\necho hi"),
            .listItem(marker: "•", text: "first continued", indent: 0),
            .listItem(marker: "2.", text: "second", indent: 0),
            .listItem(marker: "☑", text: "done", indent: 0),
            .quote("quoted\nmore"),
            .rule,
            .paragraph("tail"),
        ])
    }

    func testUnterminatedFenceStillRendersAsCode() {
        XCTAssertEqual(MarkdownBlock.parse("text\n```py\nprint(1)"), [
            .paragraph("text"),
            .code(language: "py", code: "print(1)"),
        ])
    }

    func testMarkdownTablesParseWithAlignmentsEscapedPipesAndStreamingParity() {
        let source = """
        Summary:
        | Feature | Status | Notes |
        | :--- | :---: | ---: |
        | Tables | **Ready** | `v1` \\| fast |
        | Fonts | Done | |
        After table
        """
        let expected: [MarkdownBlock] = [
            .paragraph("Summary:"),
            .table(MarkdownTable(
                header: ["Feature", "Status", "Notes"],
                alignments: [.leading, .center, .trailing],
                rows: [
                    ["Tables", "**Ready**", "`v1` | fast"],
                    ["Fonts", "Done", ""],
                ]
            )),
            .paragraph("After table"),
        ]
        XCTAssertEqual(MarkdownBlock.parse(source), expected)

        var acc = ""
        var streaming = StreamingMarkdownState()
        for ch in source {
            acc.append(ch)
            streaming.append(String(ch))
            XCTAssertEqual(streaming.settledBlocks + streaming.tailBlocks, MarkdownBlock.parse(acc))
        }
        XCTAssertEqual(streaming.settledBlocks + streaming.tailBlocks, expected)
    }

    /// A streaming reply settles every immutable block (paragraphs after a blank line, headings,
    /// rules, closed code fences, earlier list items) while keeping only the active tail mutable.
    func testStreamingMarkdownStateSplitsSettledBlocksAndTail() {
        var opening = StreamingMarkdownState()
        opening.update(with: "The first")
        XCTAssertTrue(opening.settledBlocks.isEmpty)
        XCTAssertEqual(opening.tail, "The first")
        XCTAssertTrue(opening.hasTail)
        XCTAssertTrue(opening.tailIsParagraph)

        var paragraphs = StreamingMarkdownState()
        paragraphs.update(with: "## Title\n\nOne line.\n\nTwo li")
        XCTAssertEqual(paragraphs.settledBlocks, [.heading(level: 2, text: "Title"), .paragraph("One line.")])
        XCTAssertEqual(paragraphs.tail, "Two li")
        XCTAssertTrue(paragraphs.tailIsParagraph)
        XCTAssertEqual(paragraphs.spacing, 8)

        var list = StreamingMarkdownState()
        list.update(with: "Steps:\n\n- one\n- tw")
        XCTAssertEqual(list.settledBlocks, [.paragraph("Steps:")])
        XCTAssertEqual(list.tailBlocks, [.listItem(marker: "•", text: "one", indent: 0), .listItem(marker: "•", text: "tw", indent: 0)])
        XCTAssertFalse(list.tailIsParagraph, "a list is drawn as Markdown")

        var fence = StreamingMarkdownState()
        fence.update(with: "Run:\n\n```sh\nls\n\npwd")
        XCTAssertEqual(fence.settledBlocks, [.paragraph("Run:")])
        XCTAssertEqual(fence.tailBlocks, [.code(language: "sh", code: "ls\n\npwd")], "the blank line is inside the fence")
        XCTAssertFalse(fence.tailIsParagraph)

        var closed = StreamingMarkdownState()
        closed.update(with: "```sh\nls\n```\nAfter")
        XCTAssertEqual(closed.settledBlocks, [.code(language: "sh", code: "ls")])
        XCTAssertEqual(closed.tail, "After")
        XCTAssertTrue(closed.tailIsParagraph)

        var items = StreamingMarkdownState()
        items.update(with: "- one\n- two\n\n- three")
        XCTAssertEqual(items.spacing, 3, "list items stay as close as the finished message draws them")

        var done = StreamingMarkdownState()
        done.update(with: "All done.\n\n")
        XCTAssertEqual(done.settledBlocks, [.paragraph("All done.")])
        XCTAssertFalse(done.hasTail)
        XCTAssertEqual(done.tail, "")
    }

    func testTheReasoningHeaderShowsItsLatestLine() {
        XCTAssertEqual(latestReasoningLine(text: "First I read it.\nThen I check  \n\n"), "Then I check")
        XCTAssertEqual(latestReasoningLine(text: ""), "")
    }

    func testIncrementalStreamingMarkdownReusesSettledBlocksAndMatchesFullParse() {
        var state = StreamingMarkdownState()
        let full = """
        ## Plan

        First paragraph.

        ```swift
        let x = 1

        let y = 2
        ```
        - item one
          continued
        - item two
        > quote one
        > quote two
        ---
        Second paragraph with **bold**.
        """
        var acc = ""
        var midParagraphRevisions: [Int] = []
        for ch in full {
            acc.append(ch)
            state.update(with: acc)
            XCTAssertEqual(state.settledBlocks + state.tailBlocks, MarkdownBlock.parse(acc), "mismatch at prefix length \(acc.count)")
            if acc.hasSuffix("Second") || acc.contains("---\nSecond") {
                midParagraphRevisions.append(state.settledRevision)
            }
        }
        XCTAssertEqual(state.settledBlocks + state.tailBlocks, MarkdownBlock.parse(full))
        XCTAssertFalse(midParagraphRevisions.isEmpty)
        XCTAssertEqual(Set(midParagraphRevisions).count, 1, "appending tokens inside the tail paragraph must not re-parse settled blocks")

        // Non-extending replacement (`canExtend == false`) resets settled blocks and re-parses accurately.
        let prevRev = state.settledRevision
        state.update(with: "# Replaced\n\nCompletely different content.")
        XCTAssertNotEqual(state.settledRevision, prevRev)
        XCTAssertEqual(state.settledBlocks + state.tailBlocks, MarkdownBlock.parse("# Replaced\n\nCompletely different content."))

        // Resetting to empty or a fresh turn clears cleanly.
        state.update(with: "")
        XCTAssertTrue(state.settledBlocks.isEmpty)
        XCTAssertFalse(state.hasTail)
        XCTAssertEqual(state.tail, "")
        state.update(with: "New turn")
        XCTAssertEqual(state.settledBlocks + state.tailBlocks, [.paragraph("New turn")])
    }

    func testStreamingMarkdownAppendIsLinearOverLargeSettledPrefixesOpenFencesAndLists() {
        // 1) Appending single-character deltas after a 256 KiB settled prefix stays O(delta).
        var settledState = StreamingMarkdownState()
        let block = "Paragraph line with **markdown** and `code`.\n\n"
        let prefix = String(repeating: block, count: 6000) // ~276 KiB
        settledState.append(prefix)
        let start = Date()
        for i in 0..<2000 {
            settledState.append(i % 80 == 79 ? "\n" : "a")
        }
        let elapsedSettled = Date().timeIntervalSince(start)
        XCTAssertLessThan(elapsedSettled, 2.0, "2000 single-char appends after 256 KiB settled prefix must stay linear")

        // 2) Appending 1000 lines inside an unclosed code fence stays O(delta), not O(N^2).
        var fenceState = StreamingMarkdownState()
        fenceState.append("```swift\n")
        let fenceStart = Date()
        for i in 0..<1000 {
            fenceState.append("let v\(i) = \(i)\n")
        }
        let elapsedFence = Date().timeIntervalSince(fenceStart)
        XCTAssertLessThan(elapsedFence, 2.0, "unclosed code fence streaming must stay linear")
        XCTAssertEqual(fenceState.tailBlocks.count, 1)

        // 3) Appending a 1000-item list settles earlier items so tail stays O(1).
        var listState = StreamingMarkdownState()
        let listStart = Date()
        for i in 0..<1000 {
            listState.append("- item \(i)\n")
        }
        let elapsedList = Date().timeIntervalSince(listStart)
        XCTAssertLessThan(elapsedList, 2.0, "long list streaming must stay linear")
        XCTAssertEqual(listState.settledBlocks.count, 999)
        XCTAssertEqual(listState.tailBlocks, [.listItem(marker: "•", text: "item 999", indent: 0)])

        // 4) Snapshot update(with:) over a 256 KiB prefix also stays fast (memcmp fast path).
        var snapshotState = StreamingMarkdownState()
        var acc = prefix
        snapshotState.update(with: acc)
        let snapStart = Date()
        for _ in 0..<20 {
            acc.append("x")
            snapshotState.update(with: acc)
        }
        let elapsedSnap = Date().timeIntervalSince(snapStart)
        XCTAssertLessThan(elapsedSnap, 1.0, "20 snapshot updates over 256 KiB must not do quadratic UTF-8 scanning")
    }

    @MainActor
    func testSessionBoxIncrementalStreamingWiringAndSpacing() async {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        var state = SessionState(ref: ref, profile: "default")
        let box = SessionBox(state)

        state.apply(.messageDelta(text: "- first\n- second\n\n"))
        box.syncStreamingOnly(from: state)
        // `second` stays mergeable across the blank line in case an indented continuation follows.
        XCTAssertEqual(box.streamingSettledBlocks, [
            .listItem(marker: "•", text: "first", indent: 0),
        ])
        XCTAssertEqual(box.streamingTailBlocks, [
            .listItem(marker: "•", text: "second", indent: 0),
        ])
        XCTAssertEqual(box.streamingSettledBlocks + box.streamingTailBlocks, MarkdownBlock.parse(state.streamingText))
        XCTAssertTrue(box.hasStreamingTail)
        XCTAssertTrue(box.hasStreamingText)
        XCTAssertEqual(box.streamingSpacing, 3)

        state.apply(.messageDelta(text: "- third\n"))
        box.syncStreamingOnly(from: state)
        XCTAssertEqual(box.streamingSettledBlocks, [
            .listItem(marker: "•", text: "first", indent: 0),
            .listItem(marker: "•", text: "second", indent: 0),
        ])
        XCTAssertTrue(box.hasStreamingTail)
        XCTAssertFalse(box.streamingTailIsParagraph)
        XCTAssertEqual(box.streamingSpacing, 3)
        XCTAssertEqual(box.streamingTailBlocks, [.listItem(marker: "•", text: "third", indent: 0)])
        XCTAssertEqual(box.streamingSettledBlocks + box.streamingTailBlocks, MarkdownBlock.parse(state.streamingText))

        state.apply(.messageComplete(text: nil, status: "done", reasoning: nil, error: nil))
        box.sync(from: state)
        XCTAssertTrue(box.streamingSettledBlocks.isEmpty)
        XCTAssertFalse(box.hasStreamingTail)
        XCTAssertFalse(box.hasStreamingText)
        XCTAssertEqual(box.streamingTail, "")
        XCTAssertTrue(box.streamingTailBlocks.isEmpty)
    }

    func testStreamingMarkdownMatchesFullParseAcrossBlankLinesAndRandomChunkings() {
        let edgeCases = [
            "- item\n\n  continuation",
            "- item\n\n\n  continuation\n  more",
            "> quote\n\n> next",
            "> quote\n\n\n> next\n\npara",
            "- a\n\n  - nested\n\n  nested cont",
            "- a\n\npara\n  not cont",
            "```sh\n\n```",
            "```sh\n\n",
            "```sh\n\n\n```",
            "```sh\nls\n```",
            "```sh\nls\n````   \nafter",
            "~~~py\nprint(1)\n~~~\nnext",
            "---\n- - -\n- - - a\n---\t\n---\t-\n***   ",
            "#   \n# a   \n###### deep\n####### seven\n#\ttab",
            "- [ ] todo\n- [x] done\n- [X] upper\n- [ ] \n-   \n1. one\n123) max\n1234. para",
            "  hello  \n  world  \n\n   ",
            "\r\nhello",
            "\rhello",
            "\r",
            "a\r\n# h",
            "a\r\r\nb",
            "```swift\r\nlet x = 1\r\n```\r\nAfter\r\n",
            "```sh\r\nls\r\n```\r",
            "```sh\r\nls\r\n```\rx",
            ">\u{200D}",
            ">\u{200D} quoted",
            ">\u{0301} quote\n#\u{0301} nothead\n# \u{0301}head\n- \u{0301}list\n- [ ] \u{0301}task\n123. \u{0301}b\n1.  \u{0301}a\n```\u{0301}lang\nx\n```",
            "- item\n  \u{0301}cont",
            "Hello\n- \n  cont",
            "```swift\nlet a = 1\n```notclose\nlet b = 2\n```",
        ]

        // 1. Every edge case matches `MarkdownBlock.parse` at every 1-scalar prefix via `append`.
        for sample in edgeCases {
            var state = StreamingMarkdownState()
            var prefix = ""
            for scalar in sample.unicodeScalars {
                let piece = String(scalar)
                prefix.append(piece)
                state.append(piece)
                XCTAssertEqual(
                    state.settledBlocks + state.tailBlocks,
                    MarkdownBlock.parse(prefix),
                    "1-scalar mismatch for sample \(sample.debugDescription) at prefix \(prefix.debugDescription)"
                )
            }
        }

        // 2. Property-style differential test with deterministic PRNG over diverse documents & random chunkings.
        struct SplitMix64 {
            var state: UInt64
            mutating func next() -> UInt64 {
                state &+= 0x9E3779B97F4A7C15
                var z = state
                z = (z ^ (z >> 30)) &* 0xBF58476D1CE4E5B9
                z = (z ^ (z >> 27)) &* 0x94D049BB133111EB
                return z ^ (z >> 31)
            }
            mutating func int(in range: ClosedRange<Int>) -> Int {
                let span = UInt64(range.upperBound - range.lowerBound + 1)
                return range.lowerBound + Int(next() % span)
            }
        }

        let fragments = [
            "Paragraph text with **bold** and `code`.",
            "  indented line  ",
            "",
            "   ",
            "# Heading",
            "### Subheading  ",
            "---",
            "- - -",
            "- - - tail",
            "- bullet item",
            "- [ ] unchecked",
            "- [x] checked",
            "  - nested item",
            "12. numbered item",
            "  lazy continuation",
            "> quote line",
            ">   spaced quote",
            ">",
            "```swift",
            "~~~",
            "```",
            "let x = 1",
            "café 🚀 naïve",
            "e\u{0301} 👩‍💻",
            "\r",
            "\r\r",
            "\u{0B}",
            "\u{0C}",
            "  \u{0C}",
            "line\r",
            ">\u{200D} zwj",
            "123. \u{0301}num",
            "   #   ",
            "   -   ",
        ]

        var rng = SplitMix64(state: 0xC0FFEE_2026_1204)
        for docIndex in 0..<60 {
            let lineCount = rng.int(in: 4...18)
            var lines: [String] = []
            lines.reserveCapacity(lineCount)
            for _ in 0..<lineCount {
                lines.append(fragments[rng.int(in: 0...(fragments.count - 1))])
            }
            let doc = lines.joined(separator: "\n") + (rng.int(in: 0...1) == 1 ? "\n" : "")
            let scalars = Array(doc.unicodeScalars)
            let expectedFinal = MarkdownBlock.parse(doc)

            for trial in 0..<3 {
                var state = StreamingMarkdownState()
                var pos = 0
                var prefix = ""
                while pos < scalars.count {
                    let step = trial == 0 ? 1 : rng.int(in: 1...13)
                    let end = min(scalars.count, pos + step)
                    let chunk = String(String.UnicodeScalarView(scalars[pos..<end]))
                    pos = end
                    prefix.append(chunk)
                    state.append(chunk)
                    XCTAssertEqual(
                        state.settledBlocks + state.tailBlocks,
                        MarkdownBlock.parse(prefix),
                        "mismatch doc=\(docIndex) trial=\(trial) prefix=\(prefix.debugDescription)"
                    )
                }
                XCTAssertEqual(state.settledBlocks + state.tailBlocks, expectedFinal)
            }
        }
    }

    @MainActor
    func testStreamingMarkdownPerChunkWorkIsBoundedRegardlessOfBlockLength() async {
        func measurePerChunkWork(seed: String, chunk: String, count: Int) -> (work: Int, elapsed: TimeInterval, box: SessionBox) {
            let ref = SessionRef(gatewayId: "g1", sessionId: "perf")
            var state = SessionState(ref: ref, profile: "default")
            state.apply(.messageDelta(text: seed))
            let box = SessionBox(state)
            let workBefore = box.streamingWorkUnits
            let start = Date()
            for _ in 0..<count {
                state.apply(.messageDelta(text: chunk))
                box.syncStreamingOnly(from: state)
            }
            return (box.streamingWorkUnits - workBefore, Date().timeIntervalSince(start), box)
        }

        // 1. Long unfinished single-line paragraph (1 KiB vs 32 KiB): per-chunk work must stay constant.
        let paraSmall = measurePerChunkWork(seed: String(repeating: "a", count: 1024), chunk: "x", count: 200)
        let paraLarge = measurePerChunkWork(seed: String(repeating: "a", count: 32768), chunk: "x", count: 200)
        XCTAssertEqual(paraSmall.work, 200, "each 1-scalar paragraph delta should do O(1) work")
        XCTAssertEqual(paraLarge.work, paraSmall.work, "per-chunk paragraph work must not grow with block length")
        XCTAssertEqual(paraLarge.box.streamingTail.utf8.count, 32768 + 200)
        XCTAssertLessThan(paraLarge.elapsed, 1.0)

        // 2. Long multi-line paragraph (50 lines vs 1500 lines): per-chunk work must stay constant.
        let multiSmall = measurePerChunkWork(seed: String(repeating: "hello world\n", count: 50) + "tail", chunk: "x", count: 200)
        let multiLarge = measurePerChunkWork(seed: String(repeating: "hello world\n", count: 1500) + "tail", chunk: "x", count: 200)
        XCTAssertEqual(multiLarge.work, multiSmall.work, "multi-line paragraph per-chunk work must not grow with block length")

        // 3. Long unclosed code fence (1 KiB vs 32 KiB, multi-line): per-chunk work must stay constant.
        let fenceSmall = measurePerChunkWork(seed: "```swift\n" + String(repeating: "let x = 1\n", count: 100), chunk: "a", count: 200)
        let fenceLarge = measurePerChunkWork(seed: "```swift\n" + String(repeating: "let x = 1\n", count: 3200), chunk: "a", count: 200)
        XCTAssertEqual(fenceSmall.work, 200)
        XCTAssertEqual(fenceLarge.work, fenceSmall.work, "unclosed fence per-chunk work must not grow with fence length")
        XCTAssertEqual(fenceLarge.box.streamingTailBlocks.count, 1)
        XCTAssertLessThan(fenceLarge.elapsed, 1.0)

        // 4. Long open quote & list item (1 KiB vs 32 KiB): per-chunk work must stay constant.
        let quoteSmall = measurePerChunkWork(seed: "> " + String(repeating: "q", count: 1024), chunk: "z", count: 200)
        let quoteLarge = measurePerChunkWork(seed: "> " + String(repeating: "q", count: 32768), chunk: "z", count: 200)
        XCTAssertEqual(quoteLarge.work, quoteSmall.work, "open quote per-chunk work must not grow with quote length")

        let listSmall = measurePerChunkWork(seed: "- " + String(repeating: "i", count: 1024), chunk: "z", count: 200)
        let listLarge = measurePerChunkWork(seed: "- " + String(repeating: "i", count: 32768), chunk: "z", count: 200)
        XCTAssertEqual(listLarge.work, listSmall.work, "open list item per-chunk work must not grow with item length")

        // 5. Large settled prefix (100 vs 2000 settled blocks): per-chunk work must stay constant.
        let settledSmall = measurePerChunkWork(seed: String(repeating: "Block.\n\n", count: 100) + "open", chunk: "y", count: 200)
        let settledLarge = measurePerChunkWork(seed: String(repeating: "Block.\n\n", count: 2000) + "open", chunk: "y", count: 200)
        XCTAssertEqual(settledLarge.work, settledSmall.work, "settled prefix must never be rescanned on new chunks")

        // 6. Interleaving frame-rate tail reads with deltas keeps both work units and wall time bounded.
        let ref = SessionRef(gatewayId: "g1", sessionId: "perf-render")
        var renderState = SessionState(ref: ref, profile: "default")
        renderState.apply(.messageDelta(text: String(repeating: "a", count: 32768)))
        let renderBox = SessionBox(renderState)
        let renderWorkBefore = renderBox.streamingWorkUnits
        let renderStart = Date()
        var lastLen = 0
        for i in 0..<200 {
            renderState.apply(.messageDelta(text: "x"))
            renderBox.syncStreamingOnly(from: renderState)
            if i % 16 == 15 {
                lastLen = renderBox.streamingTail.utf8.count
            }
        }
        XCTAssertEqual(renderBox.streamingWorkUnits - renderWorkBefore, 200)
        XCTAssertEqual(lastLen, 32768 + 192)
        XCTAssertLessThan(Date().timeIntervalSince(renderStart), 1.0)
    }

    func testMarkdownCRLFLineSplittingAndFences() {
        // Explicit scalar `\n` splitting + single trailing `\r` stripping matches on both Apple and Linux.
        XCTAssertEqual(
            MarkdownBlock.parse("a\r\n# h"),
            [.paragraph("a"), .heading(level: 1, text: "h")]
        )
        XCTAssertEqual(
            MarkdownBlock.parse("```swift\r\nlet x = 1\r\nlet y = 2\r\n```\r\nAfter\r\n"),
            [.code(language: "swift", code: "let x = 1\nlet y = 2"), .paragraph("After")]
        )
        XCTAssertEqual(
            MarkdownBlock.parse("```sh\r\nls\r\n```\r"),
            [.code(language: "sh", code: "ls")]
        )
        XCTAssertEqual(latestReasoningLine(text: "First\r\nSecond  \r\n\r\n"), "Second")

        // Streaming split directly between `\r` and `\n` matches final parse at every chunk.
        let crlfChunks = ["a\r", "\n# h\r", "\n```swift\r", "\nlet x = 1\r", "\n```\r", "\nAfter\r", "\n"]
        var state = StreamingMarkdownState()
        var acc = ""
        for chunk in crlfChunks {
            acc += chunk
            state.append(chunk)
            XCTAssertEqual(
                state.settledBlocks + state.tailBlocks,
                MarkdownBlock.parse(acc),
                "CRLF chunk mismatch at \(acc.debugDescription)"
            )
        }
        XCTAssertEqual(state.settledBlocks + state.tailBlocks, [
            .paragraph("a"),
            .heading(level: 1, text: "h"),
            .code(language: "swift", code: "let x = 1"),
            .paragraph("After"),
        ])

        // CodeBlock line count uses Unicode scalars so CRLF breaks count every line accurately.
        XCTAssertEqual(MarkdownBlock.lineCount(of: ""), 1)
        XCTAssertEqual(MarkdownBlock.lineCount(of: "single"), 1)
        XCTAssertEqual(MarkdownBlock.lineCount(of: "a\r\nb\r\nc"), 3)
        XCTAssertEqual(MarkdownBlock.lineCount(of: "a\nb\r\nc\n"), 4)

        // Vertical-whitespace-only lines (`\r\r\n`, `\u{0B}`, `\u{0C}`) behave as blank in both parsers.
        let verticalWhitespaceDocs = [
            "1.  \u{0301}a\n\n\r\r\n\r\n  -",
            ">\n\n\u{0C}\r\n>",
            "> first\n\u{0B}\n> second",
            "para 1\n\u{0C}\npara 2",
            "- item\n  \u{0C}\n  cont",
        ]
        for doc in verticalWhitespaceDocs {
            var vState = StreamingMarkdownState()
            var vAcc = ""
            for scalar in doc.unicodeScalars {
                let s = String(scalar)
                vAcc += s
                vState.append(s)
                XCTAssertEqual(
                    vState.settledBlocks + vState.tailBlocks,
                    MarkdownBlock.parse(vAcc),
                    "vertical whitespace mismatch for \(doc.debugDescription) at \(vAcc.debugDescription)"
                )
            }
        }

        // UsageReport also splits CRLF paragraphs consistently on Apple and Linux.
        let report = UsageReport(text: "Intro\r\nGemini (Weekly): 88% remaining (12% used)\r\nTail")
        XCTAssertEqual(report.rows.count, 3)
        if case .quota(let q) = report.rows[1] {
            XCTAssertEqual(q.label, "Gemini (Weekly)")
            XCTAssertEqual(q.remaining, "88%")
        } else {
            XCTFail("expected quota row from CRLF UsageReport, got \(report.rows)")
        }
    }

    func testStreamingMarkdownMatchesFullParseAcrossUnicodeGraphemeBoundaries() {
        // Explicit chunk-boundary splits right before ZWJ and combining marks must match final parse.
        let chunkedCases: [[String]] = [
            [">", "\u{200D}"],
            [">", "\u{200D}", " hello"],
            [">", "\u{0301}", " accent"],
            ["123. ", "\u{0301}", "b"],
            ["1.  ", "\u{0301}", "a"],
            ["- ", "\u{0301}", "item"],
            ["- [ ] ", "\u{0301}", "task"],
            ["# ", "\u{0301}", "title"],
            ["#", "\u{0301}", " nothead"],
            ["```", "\u{0301}", "swift\nlet e", "\u{0301}", " = 1\n```"],
            ["- item\n  ", "\u{0301}", "cont"],
            ["👩", "\u{200D}", "💻 para\n\n> ", "e", "\u{0301}"],
        ]
        for chunks in chunkedCases {
            var state = StreamingMarkdownState()
            var acc = ""
            for chunk in chunks {
                acc += chunk
                state.append(chunk)
                XCTAssertEqual(
                    state.settledBlocks + state.tailBlocks,
                    MarkdownBlock.parse(acc),
                    "Unicode boundary mismatch for chunks \(chunks) at \(acc.debugDescription)"
                )
            }
        }
        // Confirm specific scalar semantics for ZWJ and numbered list combining marks.
        XCTAssertEqual(MarkdownBlock.parse(">\u{200D}"), [.quote("\u{200D}")])
        XCTAssertEqual(MarkdownBlock.parse("123. \u{0301}b"), [.listItem(marker: "123.", text: "\u{0301}b", indent: 0)])
        XCTAssertEqual(MarkdownBlock.parse("1.  \u{0301}a"), [.listItem(marker: "1.", text: " \u{0301}a", indent: 0)])
    }
}
