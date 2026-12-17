#if canImport(CoreGraphics)
import CoreGraphics
#endif
import Foundation
import HermesCore

/// Pure scroll and skeleton state for `ChatView`: the chat follows the bottom of the transcript
/// until the owner scrolls up (the core's `timeline_follow`, rule R5: scrolling back by any amount
/// lets go; only the end, the scroll button or the owner's own message takes it up again). New
/// rows never move a reader who scrolled up: they turn the scroll button into "New messages". A
/// sent message scrolls to the bottom like any new row; it is not pinned to the top of the screen
/// with empty space below it.
///
/// Kept outside `@Observable` / SwiftUI `@State` value-diffing so high-frequency geometry updates
/// during streaming and scrolling do not invalidate `ChatView.body` on every frame.
struct ChatScrollState: Equatable, Sendable {
    enum AutoScrollTarget: Equatable, Sendable {
        case none
        case bottom
    }

    private(set) var follow = TimelineFollowState(following: true, unseenRows: false)
    private(set) var revealingPrompt = false
    var nearBottom = true
    var ownerScrolling = false
    var viewportHeight: CGFloat = 0
    var lastContentHeight: CGFloat = 0
    /// How far the content ran past the bottom at the last scroll (never below 0, so the bounce
    /// at the end does not read as scrolling back).
    private var lastDistance: CGFloat = 0

    /// New rows and text pull the thread down to its end.
    var follows: Bool { follow.following }
    /// Rows arrived while the reader was away from the end.
    var unseenRows: Bool { follow.unseenRows }

    /// Show the loading skeleton only when opening an uncached session that is actively loading.
    static func needsSkeleton(
        hasSessionId: Bool,
        historyLoaded: Bool,
        hasEntries: Bool = false,
        loadFailed: Bool,
        offlineUnloaded: Bool
    ) -> Bool {
        hasSessionId && !historyLoaded && !hasEntries && !loadFailed && !offlineUnloaded
    }

    mutating func scrollPhaseChanged(isUserScrolling: Bool) {
        ownerScrolling = isUserScrolling
    }

    /// Updates bottom-proximity flags; while the owner scrolls, following stops away from the
    /// bottom and resumes at it. Returns `true` when `nearBottom` changed.
    @discardableResult
    mutating func updateBottomDistance(_ distance: CGFloat) -> Bool {
        let oldNear = nearBottom
        let oldUnseen = follow.unseenRows
        nearBottom = distance < 80
        let clamped = max(0, distance)
        if ownerScrolling {
            follow = timelineFollow(state: follow, event: .readerScrolled(
                towardEarlier: clamped > lastDistance + 0.5, atEnd: clamped < 24
            ))
        }
        lastDistance = clamped
        return nearBottom != oldNear || follow.unseenRows != oldUnseen
    }

    /// Rows were added to the thread (not text growing in a row). Returns whether the scroll
    /// button's words changed.
    @discardableResult
    mutating func rowsAdded() -> Bool {
        let old = follow.unseenRows
        follow = timelineFollow(state: follow, event: .rowsAdded)
        return follow.unseenRows != old
    }

    /// Suspends automatic bottom-following while revealing a tapped prompt notice.
    mutating func beginPromptReveal() {
        revealingPrompt = true
        follow = timelineFollow(state: follow, event: .readerScrolled(towardEarlier: true, atEnd: false))
    }

    /// Ends a prompt reveal once its target row is visible (or gone), resuming follow only at bottom.
    mutating func finishPromptReveal(atBottom: Bool) {
        guard revealingPrompt else { return }
        revealingPrompt = false
        if atBottom {
            follow = timelineFollow(state: follow, event: .readerScrolled(towardEarlier: false, atEnd: true))
        }
    }

    /// Processes scroll viewport/content size changes with a 1 pt jitter threshold: a following
    /// chat keeps to the bottom as the reply grows.
    mutating func updateScrollGeometry(
        viewportHeight nextViewport: CGFloat,
        contentHeight nextContent: CGFloat,
        settled: Bool
    ) -> AutoScrollTarget {
        let viewportChanged = abs(nextViewport - viewportHeight) >= 1.0
        let contentChanged = abs(nextContent - lastContentHeight) >= 1.0
        if viewportChanged { viewportHeight = nextViewport }
        if contentChanged { lastContentHeight = nextContent }
        guard !ownerScrolling, !revealingPrompt, settled, contentChanged || viewportChanged, follows else {
            return .none
        }
        return .bottom
    }

    /// Resuming follow can happen after layout, with no further size changes to observe.
    mutating func localPromptChanged(from previous: String?, to current: String?) -> AutoScrollTarget {
        guard let current, current != previous else { return .none }
        revealingPrompt = false
        let wasFollowing = follows
        follow = timelineFollow(state: follow, event: .ownMessageAdded)
        return !wasFollowing && follows && !ownerScrolling ? .bottom : .none
    }

    /// The owner tapped the jump-to-bottom button.
    mutating func scrollToBottomRequested() -> AutoScrollTarget {
        revealingPrompt = false
        follow = timelineFollow(state: follow, event: .jumpedToLatest)
        nearBottom = true
        lastDistance = 0
        return .bottom
    }
}
