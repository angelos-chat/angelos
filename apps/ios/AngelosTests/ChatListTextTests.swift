// The rows under test are SwiftUI views, so this suite only builds where SwiftUI exists (Xcode).
#if canImport(SwiftUI)
import SwiftUI
import XCTest
@testable import Angelos

/// Text the chat list builds from what the gateway sends: search matches in bold, and a script
/// run's title only when it adds something to its output.
final class ChatListTextTests: XCTestCase {
    func testSearchMatchesLoseTheirMarkersAndTurnBold() {
        let text = SearchHitRow.marked("ssh >>>hostname<<< and >>>port<<<")
        XCTAssertEqual(String(text.characters), "ssh hostname and port")
        let bold = text.runs.filter { $0.inlinePresentationIntent == .stronglyEmphasized }
            .map { String(text[$0.range].characters) }
        XCTAssertEqual(bold, ["hostname", "port"])
    }

    func testAnUnclosedMarkerIsDroppedAndTheRestKept() {
        XCTAssertEqual(String(SearchHitRow.marked("a >>>b c").characters), "a b c")
    }

    func testARunTitleThatRepeatsItsOutputIsLeftOut() {
        let preview = "# Cron Job: CPU alert\n**Mode:** script --- HOT: 76°C; ha…"
        XCTAssertNil(CronJobDetailView.distinctTitle("# Cron Job: CPU alert **Mode:** script --- HOT: 76°C; ha...", preview: preview))
        XCTAssertNil(CronJobDetailView.distinctTitle("", preview: preview))
        XCTAssertNil(CronJobDetailView.distinctTitle(nil, preview: preview))
        XCTAssertEqual(CronJobDetailView.distinctTitle("FAILED · Script exited with code 1", preview: preview),
                       "FAILED · Script exited with code 1")
    }
}
#endif
