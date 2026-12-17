import XCTest
@testable import Angelos

/// `MarkdownView`'s block cache (a SwiftUI view, so main-actor and Apple-only).
@MainActor
final class MarkdownViewCacheTests: XCTestCase {
    func testMarkdownViewCachedBlocksMatchesParse() {
        let sample = """
        # Heading

        Paragraph with **bold** and `code`.

        - Item one
        - Item two

        ```swift
        let x = 1
        ```
        """
        let expected = MarkdownBlock.parse(sample)
        XCTAssertEqual(MarkdownView.cachedBlocks(for: sample), expected)
        XCTAssertEqual(MarkdownView.cachedBlocks(for: sample), expected)
    }
}
