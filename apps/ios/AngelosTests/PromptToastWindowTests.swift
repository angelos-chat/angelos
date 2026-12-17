#if canImport(UIKit)
import UIKit
import XCTest
@testable import Angelos

/// What counts as covering the prompt toast, on real windows (UIKit, so not in the Linux harness):
/// its buttons are off while a window above owns the input, and only then.
@MainActor
final class PromptToastWindowTests: XCTestCase {
    private var window: UIWindow!
    private let tracker = OwningWindowPresentationTracker()

    override func setUp() async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        window = UIWindow(windowScene: scene)
        window.rootViewController = UIViewController()
        window.makeKeyAndVisible()
        tracker.window = window
    }

    override func tearDown() async throws {
        window.isHidden = true
        window = nil
    }

    /// Windows UIKit shows above ours: its text window, once a field had the focus.
    private var windowsAbove: [UIWindow] {
        (window.windowScene?.windows ?? []).filter {
            $0 !== window && !$0.isHidden && $0.windowLevel > window.windowLevel
        }
    }

    /// Typing (a message, or a question's own answer) must not turn the prompt's buttons off, with
    /// the keyboard open or closed again.
    func testTheKeyboardDoesNotCoverTheToast() async throws {
        let field = UITextField(frame: CGRect(x: 0, y: 100, width: 200, height: 40))
        window.rootViewController?.view.addSubview(field)
        XCTAssertTrue(field.becomeFirstResponder())
        for _ in 0..<50 where windowsAbove.isEmpty { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertFalse(windowsAbove.isEmpty, "UIKit shows no text window: this test no longer tests anything")
        XCTAssertFalse(tracker.isCoveredNow)

        XCTAssertTrue(field.resignFirstResponder())
        try await Task.sleep(for: .seconds(1))
        XCTAssertFalse(tracker.isCoveredNow)
    }

    func testAWindowThatTakesTheInputCoversTheToastUntilItHides() throws {
        let alert = UIWindow(windowScene: try XCTUnwrap(window.windowScene))
        alert.rootViewController = UIViewController()
        alert.windowLevel = .alert
        alert.makeKeyAndVisible()
        XCTAssertTrue(tracker.isCoveredNow)

        alert.isHidden = true
        XCTAssertFalse(tracker.isCoveredNow)
    }

    func testAPresentedScreenCoversTheToast() throws {
        let root = try XCTUnwrap(window.rootViewController)
        root.present(UIViewController(), animated: false)
        XCTAssertTrue(tracker.isCoveredNow)
        root.dismiss(animated: false)
    }
}
#endif
