import Foundation
import HermesCore

/// A hardware-keyboard shortcut handled by the prompt toast container (iPad).
enum PromptToastKeyCommand: Equatable, Sendable {
    /// Return when the toast container itself is focused: opens the noticed chat.
    case primary
    /// Escape inside the toast: collapses the toast to its top pill.
    case minimise
}

/// Width and compactness layout for the centred minimised pill so it never eats into the
/// navigation bar's Back or trailing toolbar clearance on narrow widths.
struct PromptToastPillLayout: Equatable, Sendable {
    /// Strict maximum width remaining between leading and trailing toolbar clearances.
    let maxWidth: Double
    /// True when the available slot is too narrow for full pill copy, shrinking the pill to
    /// glyph + count.
    let compact: Bool
}

/// Pure, platform-free state machine and layout/input decisions for the top prompt notice toast.
/// Ports desktop's `ToastMotion` safety rules to SwiftUI:
/// - Tracks minimised state via core's `promptToastMinimisedAfter`, treating newly arrived prompt
///   identities (including a re-sent approval with the same `promptId` and a new execution
///   generation) as arrivals that re-expand the toast.
/// - Gates opening while any entry, expand-from-pill, or normal-motion swap transition is running
///   (including Reduce Motion fade entry and expand); Reduce Motion in-place swaps are immediate.
/// - Preserves outstanding deadlines across minimise/re-expand so collapsing during a swap cannot
///   bypass the gate.
/// - Emits one-shot arrival announcements per unique prompt identity.
/// - Maps hardware-keyboard events while rejecting held/repeated keys.
struct PromptToastState: Equatable, Sendable {
    enum Phase: Equatable, Sendable {
        case hidden
        /// Entering from above (or fading in under Reduce Motion); opening unlocks at `settlesAt`.
        case entering(settlesAt: TimeInterval)
        /// Expanding from the minimised pill; opening unlocks at `settlesAt`.
        case expanding(settlesAt: TimeInterval)
        /// Swapping notices in place under normal motion; opening unlocks at `settlesAt`.
        case swapping(settlesAt: TimeInterval)
        /// Fully visible and settled; opening is allowed.
        case settled
    }

    private(set) var phase: Phase = .hidden
    private(set) var activePrompt: ChatPendingPrompt?
    private(set) var activeToast: PromptToast?
    private(set) var minimised = false
    private(set) var preferredMinimised = false
    private(set) var previousCount = 0
    private(set) var knownIdentities: [String] = []
    private(set) var announcedIdentity: String?
    /// Monotonic token incremented whenever a visibility-gate timer needs to be scheduled.
    private(set) var gateToken = 0

    /// True whenever at least one prompt notice is shown.
    var isShown: Bool { activePrompt != nil && activeToast != nil }

    /// The timestamp when the current enter, expand, or swap visibility gate expires, if any.
    var gateDeadline: TimeInterval? {
        switch phase {
        case .entering(let deadline), .expanding(let deadline), .swapping(let deadline): deadline
        case .hidden, .settled: nil
        }
    }

    /// True only when an active notice is fully visible (entry/expand/swap finished) and expanded.
    var canAnswer: Bool {
        guard activePrompt != nil, !minimised else { return false }
        return phase == .settled
    }

    /// True when `identity` is the currently rendered, expanded notice and has passed its
    /// visibility gate.
    func canAnswer(identity: String) -> Bool {
        canAnswer && activePrompt?.identity == identity
    }

    /// True while a normal-motion in-place swap gate is active.
    var isSwapping: Bool {
        if case .swapping = phase { return true }
        return false
    }

    /// Collapses the toast to its top pill while preserving any outstanding visibility deadline
    /// so immediate re-expansion cannot bypass an unfinished swap or entry gate.
    mutating func minimise() {
        minimised = true
        if case .swapping(let deadline) = phase {
            phase = .entering(settlesAt: deadline)
        }
        if let toast = activeToast {
            activeToast = PromptToast(kind: toast.kind, target: toast.target, count: toast.count, minimised: true)
        }
    }

    /// Expands the toast from its pill or compact transcript row (navigation: allowed even while
    /// an answer is in flight). Gates answering until the expand animation completes (and never
    /// unlocks earlier than an already-outstanding deadline).
    mutating func expand(
        at now: TimeInterval,
        reduceMotion: Bool,
        duration: TimeInterval? = nil
    ) {
        guard minimised else { return }
        minimised = false
        if let toast = activeToast {
            activeToast = PromptToast(kind: toast.kind, target: toast.target, count: toast.count, minimised: false)
        }
        let expandDuration = duration ?? (reduceMotion ? MotionTokens.reducedFade : MotionTokens.move)
        let existingDeadline = gateDeadline ?? now
        let targetDeadline = max(existingDeadline, now + expandDuration)
        if targetDeadline > now {
            phase = .expanding(settlesAt: targetDeadline)
            gateToken &+= 1
        } else {
            phase = .settled
        }
    }

    /// Reconciles the toast state against the open chat's current `prompts` at time `now`
    /// (seconds). Returns a one-shot announcement string when a newly arriving prompt identity
    /// becomes active.
    @discardableResult
    mutating func sync(
        prompts: [ChatPendingPrompt],
        now: TimeInterval,
        reduceMotion: Bool,
        preferMinimised: Bool = false,
        enterDuration: TimeInterval = MotionTokens.move,
        reducedEnterDuration: TimeInterval = MotionTokens.reducedFade,
        swapDuration: TimeInterval = MotionTokens.quick
    ) -> String? {
        let wasMinimised = minimised
        let wasPreferredMinimised = preferredMinimised
        preferredMinimised = preferMinimised
        let identities = prompts.map(\.identity)
        let count = identities.count
        let hasNewArrival = identities.contains { !knownIdentities.contains($0) }
        let effectivePrevious = (hasNewArrival && count > 0 && count <= previousCount)
            ? max(0, count - 1)
            : previousCount
        let wasHidden = (phase == .hidden || activePrompt == nil)
        if count == 0 {
            minimised = false
        } else if wasHidden {
            minimised = preferMinimised
        } else if preferMinimised && !wasPreferredMinimised {
            minimised = true
            if case .swapping(let deadline) = phase {
                phase = .entering(settlesAt: deadline)
            }
        } else if !preferMinimised {
            minimised = ChatPendingPrompts.minimisedAfter(
                previousCount: effectivePrevious,
                count: count,
                minimised: minimised
            )
        }
        previousCount = count
        knownIdentities = identities

        guard let resolved = ChatPendingPrompts.toast(prompts, minimised: minimised) else {
            phase = .hidden
            activePrompt = nil
            activeToast = nil
            announcedIdentity = nil
            return nil
        }

        let previousActive = activePrompt
        let idChanged = previousActive?.identity != resolved.prompt.identity
        let reExpanded = wasMinimised && !minimised
        let activeEnterDuration = reduceMotion ? reducedEnterDuration : enterDuration

        activeToast = resolved.toast
        activePrompt = resolved.prompt

        if wasHidden {
            if activeEnterDuration > 0 {
                phase = .entering(settlesAt: now + activeEnterDuration)
                gateToken &+= 1
            } else {
                phase = .settled
            }
        } else if reExpanded {
            // Expanding from the minimised pill on a new arrival animates the container: gate
            // until the expand animation completes (preserving any later outstanding deadline).
            let existingDeadline = gateDeadline ?? now
            let expandDeadline = max(existingDeadline, now + activeEnterDuration)
            if expandDeadline > now {
                phase = .expanding(settlesAt: expandDeadline)
                gateToken &+= 1
            } else {
                phase = .settled
            }
        } else if reduceMotion {
            // Under Reduce Motion, in-place swaps are instantaneous.
            // Preserve any still-active entry/expand fade deadline (clamped to reducedEnterDuration).
            switch phase {
            case .swapping:
                phase = .settled
            case .entering(let deadline):
                let capped = min(deadline, now + reducedEnterDuration)
                if now >= capped {
                    phase = .settled
                } else {
                    phase = .entering(settlesAt: capped)
                }
            case .expanding(let deadline):
                let capped = min(deadline, now + reducedEnterDuration)
                if now >= capped {
                    phase = .settled
                } else {
                    phase = .expanding(settlesAt: capped)
                }
            case .hidden, .settled:
                phase = .settled
            }
        } else if idChanged && !minimised {
            // In-place swap to next notice without re-entry slide. Never unlock earlier than an
            // in-flight entry/expand deadline.
            let existingDeadline = gateDeadline ?? now
            let swapDeadline = max(existingDeadline, now + swapDuration)
            if swapDuration > 0 || swapDeadline > now {
                phase = .swapping(settlesAt: swapDeadline)
                gateToken &+= 1
            } else {
                phase = .settled
            }
        } else {
            settle(at: now)
        }

        if announcedIdentity != resolved.prompt.identity {
            announcedIdentity = resolved.prompt.identity
            return ChatPendingPrompts.title(resolved.toast.kind)
        }
        return nil
    }

    /// Advances an in-flight entry, expand, or swap gate if `now` has reached its deadline.
    mutating func settle(at now: TimeInterval) {
        switch phase {
        case .entering(let deadline) where now >= deadline:
            phase = .settled
        case .expanding(let deadline) where now >= deadline:
            phase = .settled
        case .swapping(let deadline) where now >= deadline:
            phase = .settled
        default:
            break
        }
    }

    // MARK: - Pure layout & input helpers

    /// Number of stacked lips peeking beneath the card (0 for 1 prompt, 1 for 2, 2 for 3+).
    static func lipCount(_ count: Int) -> Int {
        min(max(count - 1, 0), 2)
    }

    /// Horizontal clearance reserved on each side of the centred minimised pill so it never covers
    /// the navigation bar's Back button or trailing `+` / `⋯` buttons.
    static let pillToolbarClearancePhone: Double = 96.0
    static let pillToolbarClearancePad: Double = 112.0
    /// Minimum clear slot width required to show full pill words; narrower slots shrink to glyph + count.
    static let pillFullWordsMinWidth: Double = 148.0

    /// Layout for the centred minimised pill within `containerWidth`. Never clamps above the
    /// space remaining between toolbar clearances, shrinking to glyph + count on narrow widths.
    static func minimisedPillLayout(containerWidth: Double, isPhone: Bool) -> PromptToastPillLayout {
        let clearance = isPhone ? pillToolbarClearancePhone : pillToolbarClearancePad
        let available = min(max(containerWidth - clearance * 2, 0), ShapeTokens.toastMaxWidth)
        return PromptToastPillLayout(
            maxWidth: available,
            compact: available < pillFullWordsMinWidth
        )
    }

    /// Whether an upward drag gesture on the head row or bottom handle should collapse to the pill.
    static func shouldMinimiseDrag(
        translationX: Double,
        translationY: Double,
        predictedEndTranslationY: Double
    ) -> Bool {
        guard translationY < 0 else { return false }
        guard abs(translationY) > abs(translationX) else { return false }
        return translationY <= -36 || predictedEndTranslationY <= -72
    }

    /// Maps a hardware-keyboard event inside the toast (iPad).
    /// - Rejects key repeats (`isRepeat == true`) so holding Return never opens consecutive notices.
    /// - Rejects modified keys (`hasModifiers == true`).
    /// - Never matches Space, and only matches Return when `containerFocused` is true (a focused
    ///   button inside the toast already activates itself on Return/Space).
    static func interpretKey(
        key: String,
        hasModifiers: Bool,
        isRepeat: Bool,
        containerFocused: Bool
    ) -> PromptToastKeyCommand? {
        if hasModifiers || isRepeat { return nil }
        if key == "escape" { return .minimise }
        if key == "enter" && containerFocused { return .primary }
        return nil
    }
}
