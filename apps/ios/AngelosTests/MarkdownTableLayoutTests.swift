import HermesCore
import XCTest
@testable import Angelos

/// `MarkdownTableLayout` (auto table layout via core's `markdownTableColumnWidths`):
/// narrow tables grow to fill the message column, wide tables wrap cells to fit without scrolling,
/// and tables with too many columns to fit their minimum widths fall back to horizontal scrolling.
final class MarkdownTableLayoutTests: XCTestCase {
    func testANarrowTableFillsTheColumnEachColumnByItsShare() {
        let result = MarkdownTableLayout.columnWidths(min: [30, 60, 50], max: [40, 120, 90], available: 340)
        // 40 is raised to the 44 minimum, then 254 grows to 340.
        XCTAssertFalse(result.scrolls)
        XCTAssertEqual(result.widths.count, 3)
        XCTAssertEqual(result.widths.reduce(0, +), 340, accuracy: 0.001)
        XCTAssertEqual(result.widths[0] / result.widths[1], 44.0 / 120.0, accuracy: 0.0001)
        XCTAssertEqual(result.widths[2] / result.widths[1], 90.0 / 120.0, accuracy: 0.0001)
    }

    func testAWideTableWrapsToFitAvailableWidthWithoutScrolling() {
        // min = [60, 80, 60] (sum 200), max = [100, 400, 100] (sum 600), available = 360 -> k = 0.4
        let result = MarkdownTableLayout.columnWidths(min: [60, 80, 60], max: [100, 400, 100], available: 360)
        XCTAssertFalse(result.scrolls)
        XCTAssertEqual(result.widths.count, 3)
        XCTAssertEqual(result.widths[0], 76, accuracy: 0.001)
        XCTAssertEqual(result.widths[1], 208, accuracy: 0.001)
        XCTAssertEqual(result.widths[2], 76, accuracy: 0.001)
        XCTAssertEqual(result.widths.reduce(0, +), 360, accuracy: 0.001)

        // Single very wide column wraps to available width.
        let single = MarkdownTableLayout.columnWidths(min: [300], max: [900], available: 340)
        XCTAssertFalse(single.scrolls)
        XCTAssertEqual(single.widths.count, 1)
        XCTAssertEqual(single.widths[0], 340, accuracy: 0.001)
    }

    func testLongUnbreakableWordCapsAt45PercentSoTableWrapsWithoutScrolling() {
        // available = 360 -> 45% cap = 162; eff_min = [60, 162, 60] (sum 282 < 360).
        let result = MarkdownTableLayout.columnWidths(min: [60, 320, 60], max: [80, 320, 80], available: 360)
        XCTAssertFalse(result.scrolls)
        XCTAssertEqual(result.widths.reduce(0, +), 360, accuracy: 0.001)
        let k = 78.0 / 198.0
        XCTAssertEqual(result.widths[0], 60 + 20 * k, accuracy: 0.001)
        XCTAssertEqual(result.widths[1], 162 + 158 * k, accuracy: 0.001)
        XCTAssertEqual(result.widths[2], 60 + 20 * k, accuracy: 0.001)
    }

    func testManyColumnsFallBackToMinimumWidthsAndScroll() {
        let mins = Array(repeating: 50.0, count: 12)
        let maxs = Array(repeating: 120.0, count: 12)
        let result = MarkdownTableLayout.columnWidths(min: mins, max: maxs, available: 360)
        XCTAssertTrue(result.scrolls)
        XCTAssertEqual(result.widths, mins)
    }

    func testNoRoomMeasuredYetKeepsTheOneLineWidthsAndScrolls() {
        let unmeasured = MarkdownTableLayout.columnWidths(min: [10, 80], max: [10, 500], available: 0)
        XCTAssertTrue(unmeasured.scrolls)
        XCTAssertEqual(unmeasured.widths, [44, 500])

        let empty = MarkdownTableLayout.columnWidths(min: [], max: [], available: 340)
        XCTAssertFalse(empty.scrolls)
        XCTAssertEqual(empty.widths, [])
    }
}
