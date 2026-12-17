import XCTest
@testable import Angelos

/// `ChatScrollState` is a plain value: no main actor, so these also run in the Linux harness.
final class ChatScrollStateTests: XCTestCase {
    func testNeedsSkeletonOnlyForActiveUncachedLoad() {
        XCTAssertTrue(ChatScrollState.needsSkeleton(
            hasSessionId: true,
            historyLoaded: false,
            loadFailed: false,
            offlineUnloaded: false
        ))
        XCTAssertFalse(ChatScrollState.needsSkeleton(
            hasSessionId: false,
            historyLoaded: false,
            loadFailed: false,
            offlineUnloaded: false
        ))
        XCTAssertFalse(ChatScrollState.needsSkeleton(
            hasSessionId: true,
            historyLoaded: true,
            loadFailed: false,
            offlineUnloaded: false
        ))
        XCTAssertFalse(ChatScrollState.needsSkeleton(
            hasSessionId: true,
            historyLoaded: false,
            loadFailed: true,
            offlineUnloaded: false
        ))
        XCTAssertFalse(ChatScrollState.needsSkeleton(
            hasSessionId: true,
            historyLoaded: false,
            loadFailed: false,
            offlineUnloaded: true
        ))
        XCTAssertFalse(ChatScrollState.needsSkeleton(
            hasSessionId: true,
            historyLoaded: false,
            hasEntries: true,
            loadFailed: false,
            offlineUnloaded: false
        ))
    }

    func testAFollowingChatKeepsToTheBottomAsTheReplyGrows() {
        var state = ChatScrollState()
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 400, settled: true), .bottom)
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 900, settled: true), .bottom)
        // Not before the history settles.
        var loading = ChatScrollState()
        XCTAssertEqual(loading.updateScrollGeometry(viewportHeight: 700, contentHeight: 400, settled: false), .none)
    }

    func testSubpixelJitterDoesNotTriggerAutoScroll() {
        var state = ChatScrollState()
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 500, settled: true), .bottom)
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700.4, contentHeight: 500.6, settled: true), .none)
    }

    func testUserScrollingUpStopsFollowingContentGrowth() {
        var state = ChatScrollState()
        _ = state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1000, settled: true)

        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(200)
        state.scrollPhaseChanged(isUserScrolling: false)

        XCTAssertFalse(state.follows)
        XCTAssertFalse(state.nearBottom)
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1200, settled: true), .none)

        // Scrolling back down to the bottom follows again.
        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(10)
        state.scrollPhaseChanged(isUserScrolling: false)
        XCTAssertTrue(state.follows)
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1400, settled: true), .bottom)
    }

    func testLocalPromptResumesFollowOnlyForNewIdentity() {
        var state = ChatScrollState()
        _ = state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1000, settled: true)
        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(400)
        state.scrollPhaseChanged(isUserScrolling: false)
        state.rowsAdded()
        XCTAssertEqual(state.localPromptChanged(from: "seed", to: "seed"), .none)
        XCTAssertEqual(state.localPromptChanged(from: "seed", to: nil), .none)
        XCTAssertFalse(state.follows)
        XCTAssertTrue(state.unseenRows)
        XCTAssertEqual(state.localPromptChanged(from: "seed", to: "new"), .bottom)
        XCTAssertTrue(state.follows)
        XCTAssertFalse(state.unseenRows)
        XCTAssertFalse(state.nearBottom)
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1000, settled: true), .none)
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1100, settled: true), .bottom)
    }

    func testLocalPromptDoesNotDuplicateFollowingScrollOrInterruptDrag() {
        var state = ChatScrollState()
        XCTAssertEqual(state.localPromptChanged(from: nil, to: "first"), .none)
        XCTAssertTrue(state.follows)
        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(300)
        XCTAssertFalse(state.follows)
        XCTAssertEqual(state.localPromptChanged(from: "first", to: "second"), .none)
        XCTAssertTrue(state.follows)
    }

    func testJumpButtonScrollsToTheBottom() {
        var state = ChatScrollState()
        _ = state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1000, settled: true)
        state.scrollPhaseChanged(isUserScrolling: true)
        state.updateBottomDistance(400)
        state.scrollPhaseChanged(isUserScrolling: false)

        XCTAssertEqual(state.scrollToBottomRequested(), .bottom)
        XCTAssertTrue(state.follows)
        XCTAssertTrue(state.nearBottom)
        // The reply that follows is followed at the bottom.
        XCTAssertEqual(state.updateScrollGeometry(viewportHeight: 700, contentHeight: 1100, settled: true), .bottom)
    }
}
