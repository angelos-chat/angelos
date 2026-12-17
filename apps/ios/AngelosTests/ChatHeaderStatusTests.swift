import Foundation
import XCTest
@testable import Angelos

/// The chat header's status line (job spec §8): the shared vectors every app checks. Plain values:
/// no main actor, so these also run in the Linux harness.
final class ChatHeaderStatusTests: XCTestCase {
    /// §8 phone vectors (iOS calls it with `includeEffort: false`).
    func testPhoneVectors() {
        func phone(_ model: String?, _ effort: String?, includeEffort: Bool = true) -> String? {
            ChatHeaderStatus.line(busy: true, model: model, effort: effort, runningTools: 0, elapsed: 0,
                                  platform: .phone, includeEffort: includeEffort)
        }
        XCTAssertEqual(phone("opus", "high"), "Running · opus · high")
        XCTAssertEqual(phone("opus", nil), "Running · opus")
        XCTAssertEqual(phone(nil, nil), "Running")
        XCTAssertEqual(phone("opus", "high", includeEffort: false), "Running · opus")
        // Tools and time are the desktop's; a phone line never names them.
        XCTAssertEqual(ChatHeaderStatus.line(busy: true, model: "opus", effort: nil, runningTools: 3, elapsed: 65,
                                             platform: .phone, includeEffort: false), "Running · opus")
        // No model: just running; blanks count as nothing; the parts are shown trimmed (the core's
        // rule, shared with Android).
        XCTAssertEqual(phone(nil, "high"), "Running")
        XCTAssertEqual(phone("  ", "high"), "Running")
        XCTAssertEqual(phone("opus", ""), "Running · opus")
        XCTAssertEqual(phone(" opus ", "high\n"), "Running · opus · high")
    }

    /// Idle, a phone shows the connection only as the app already words it, else nothing (iOS has
    /// no short wording, so it passes none); the desktop shows nothing.
    func testIdleShowsTheConnectionWordingOrNothing() {
        XCTAssertNil(ChatHeaderStatus.line(busy: false, model: "opus", effort: "high", runningTools: 0, elapsed: 0,
                                           platform: .phone, includeEffort: false))
        XCTAssertEqual(ChatHeaderStatus.line(busy: false, model: nil, effort: nil, runningTools: 0, elapsed: 0,
                                             platform: .phone, idleConnection: "casa · P2P"), "casa · P2P")
        XCTAssertNil(ChatHeaderStatus.line(busy: false, model: nil, effort: nil, runningTools: 0, elapsed: 0,
                                           platform: .phone, idleConnection: "  "))
        XCTAssertNil(ChatHeaderStatus.line(busy: false, model: nil, effort: nil, runningTools: 0, elapsed: 0,
                                           platform: .desktop, idleConnection: "casa · P2P"))
    }

    /// §8 desktop vectors, so the function stays the one every app shares.
    func testDesktopVectors() {
        func desktop(_ tools: Int, _ elapsed: TimeInterval) -> String? {
            ChatHeaderStatus.line(busy: true, model: "opus", effort: "high", runningTools: tools, elapsed: elapsed, platform: .desktop)
        }
        XCTAssertEqual(desktop(0, 4.04), "Running · 4.0s")
        XCTAssertEqual(desktop(1, 6.1), "Running · 1 tool · 6.1s")
        XCTAssertEqual(desktop(3, 65), "Running · 3 tools · 1m 05s")
        XCTAssertNil(ChatHeaderStatus.line(busy: false, model: "opus", effort: "high", runningTools: 0, elapsed: 4, platform: .desktop))
    }

    /// Rounded down to the tenth (the core's `formatElapsed`): a timer never shows time that has
    /// not passed yet.
    func testElapsedText() {
        XCTAssertEqual(ChatHeaderStatus.elapsedText(0), "0.0s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(0.05), "0.0s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(6.1), "6.1s", "6.1 × 10 is not floored to 60")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(6.15), "6.1s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(59.94), "59.9s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(59.96), "59.9s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(59.99), "59.9s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(60), "1m 00s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(61), "1m 01s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(125.7), "2m 05s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(3_661.25), "61m 01s")
        XCTAssertEqual(ChatHeaderStatus.elapsedText(-2), "0.0s")
    }

    /// The dot leading the line: 6 pt, with a 4 pt ring at the mockup's 14 % (dark) / 10 % (light).
    func testStatusDot() {
        XCTAssertEqual(ShapeTokens.statusDot, 6)
        XCTAssertEqual(ShapeTokens.statusDotRing, 4)
        XCTAssertEqual(ShapeTokens.statusDotRingOpacity(dark: true), 0.14)
        XCTAssertEqual(ShapeTokens.statusDotRingOpacity(dark: false), 0.10)
    }
}
