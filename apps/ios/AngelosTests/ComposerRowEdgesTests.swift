import XCTest
@testable import Angelos

final class ComposerRowEdgesTests: XCTestCase {
    func testFadesOnlyWhereMoreContentRemains() {
        for width: CGFloat in [320, 430] {
            for (offset, start, end): (CGFloat, Bool, Bool) in [
                (-20, false, true), (0, false, true), (50, true, true), (100, true, false), (120, true, false)
            ] {
                let edges = ComposerRowEdges(offset: offset, content: width + 100, viewport: width)
                XCTAssertEqual(edges.leading, start)
                XCTAssertEqual(edges.trailing, end)
            }
            XCTAssertEqual(ComposerRowEdges(offset: 10, content: width, viewport: width), ComposerRowEdges())
        }
    }
}
