import Foundation
import HermesCore
import XCTest
@testable import Angelos

final class TextSelectionTests: XCTestCase {
    func testUsageReportGroupsAdjacentMarkdownIntoContinuousSegments() throws {
        let text = """
        # Usage

        Provider: test-provider
        - Model A
        - Model B

        Gemini (Weekly): 80% remaining (20% used)

        Tail note
        Tail second line
        """
        let report = UsageReport(text: text)
        XCTAssertEqual(report.segments.count, 3)

        guard case .markdown(let leadingBlocks) = report.segments[0] else {
            return XCTFail("Expected leading markdown segment")
        }
        XCTAssertEqual(leadingBlocks, [
            .heading(level: 1, text: "Usage"),
            .paragraph("Provider: test-provider"),
            .listItem(marker: "•", text: "Model A", indent: 0),
            .listItem(marker: "•", text: "Model B", indent: 0),
        ])

        guard case .quota(let quota) = report.segments[1] else {
            return XCTFail("Expected middle quota segment")
        }
        XCTAssertEqual(quota.label, "Gemini (Weekly)")

        guard case .markdown(let trailingBlocks) = report.segments[2] else {
            return XCTFail("Expected trailing markdown segment")
        }
        XCTAssertEqual(trailingBlocks, [
            .paragraph("Tail note\nTail second line"),
        ])
    }
}
