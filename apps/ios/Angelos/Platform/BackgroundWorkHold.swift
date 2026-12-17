import Foundation

/// Platform-free state machine for iOS background connection grace holds and real background work,
/// compiled and unit-tested on both Linux and iOS.
///
/// Honest platform limit: iOS gives apps no way to keep sockets alive past the `beginBackgroundTask`
/// grace (~30 seconds) without push or VoIP background modes, which Angelos does not use.
/// Holding a `beginBackgroundTask` grace even when idle lets quick app switches return with zero
/// redial and zero status flicker, while still suspending P2P cleanly before iOS freezes the app.
/// The single OS background task stays held through `p2pSuspend()` and is only ended once suspend
/// finishes (or if iOS fires expiration or the app returns to foreground), eliminating any handoff
/// gap where the background task count drops to zero before P2P sleeps.
@MainActor
final class BackgroundWorkHoldCore {
    enum State: Equatable {
        case foreground
        case holdingWork
        case holdingGrace
        case suspending
        case suspended
    }

    /// Target idle background grace hold (~25 s, leaving a safety margin inside iOS's ~30 s budget).
    nonisolated static let defaultGraceDuration: TimeInterval = 25
    /// Safety margin subtracted from `backgroundTimeRemaining` so `p2pSuspend()` can finish before
    /// iOS freezes the process.
    nonisolated static let safetyMargin: TimeInterval = 5

    /// Computes how long to hold an idle background grace before proactively suspending P2P.
    nonisolated static func graceDuration(
        backgroundTimeRemaining: TimeInterval?,
        safetyMargin: TimeInterval = BackgroundWorkHoldCore.safetyMargin,
        defaultGrace: TimeInterval = BackgroundWorkHoldCore.defaultGraceDuration
    ) -> TimeInterval {
        guard let remaining = backgroundTimeRemaining,
              remaining.isFinite,
              remaining > 0,
              remaining < 3600 else {
            return defaultGrace
        }
        return max(0, min(defaultGrace, remaining - safetyMargin))
    }

    private let beginTask: () -> Bool
    private let endTask: () -> Void
    private let backgroundTimeRemaining: () -> TimeInterval?
    private let scheduleGrace: (TimeInterval, @escaping @MainActor () -> Void) -> (() -> Void)
    private let suspendP2p: (@escaping @MainActor () -> Void) -> Void
    private let graceSafetyMargin: TimeInterval
    private let defaultGrace: TimeInterval

    private(set) var state: State = .foreground
    private(set) var isHoldingTask = false
    /// True after leaving background iff sockets and DHT stayed alive for the entire background
    /// stay (no P2P suspend and no OS expiration), so returning within the grace needs no overlay.
    private(set) var keptP2pAliveThroughLastBackground = false
    private var graceTimerCancel: (() -> Void)?
    private var suspendToken: UInt64 = 0

    var inBackground: Bool { state != .foreground }
    var isGraceTimerActive: Bool { graceTimerCancel != nil }
    var shouldWatchWork: Bool { state == .holdingWork || state == .holdingGrace }

    init(
        safetyMargin: TimeInterval = BackgroundWorkHoldCore.safetyMargin,
        defaultGrace: TimeInterval = BackgroundWorkHoldCore.defaultGraceDuration,
        beginTask: @escaping () -> Bool,
        endTask: @escaping () -> Void,
        backgroundTimeRemaining: @escaping () -> TimeInterval?,
        scheduleGrace: @escaping (TimeInterval, @escaping @MainActor () -> Void) -> (() -> Void),
        suspendP2p: @escaping (@escaping @MainActor () -> Void) -> Void
    ) {
        self.graceSafetyMargin = safetyMargin
        self.defaultGrace = defaultGrace
        self.beginTask = beginTask
        self.endTask = endTask
        self.backgroundTimeRemaining = backgroundTimeRemaining
        self.scheduleGrace = scheduleGrace
        self.suspendP2p = suspendP2p
    }

    /// Every window left the screen (`inBackground == true`), or left background (`false`).
    func follow(inBackground: Bool, hasBackgroundWork: Bool, isP2pAlreadySuspended: Bool = false) {
        if !inBackground {
            if state != .foreground {
                keptP2pAliveThroughLastBackground = (state == .holdingWork || state == .holdingGrace)
            }
            cancelGraceTimer()
            suspendToken &+= 1
            releaseTask()
            state = .foreground
            return
        }

        if state == .foreground {
            if isP2pAlreadySuspended && !hasBackgroundWork {
                state = .suspended
                return
            }
        }

        evaluate(hasBackgroundWork: hasBackgroundWork)
    }

    /// Called whenever `model.hasBackgroundWork` changes while in the background.
    func update(hasBackgroundWork: Bool) {
        guard state != .foreground else { return }
        evaluate(hasBackgroundWork: hasBackgroundWork)
    }

    /// Called by UIKit's `beginBackgroundTask` expiration handler on the main actor.
    /// UIKit requires ending the expired task before this handler returns.
    func handleExpiration() {
        cancelGraceTimer()
        suspendToken &+= 1
        let alreadySuspendingOrSuspended = (state == .suspending || state == .suspended)
        let wasInBackground = (state != .foreground)
        releaseTask()
        guard wasInBackground else { return }
        state = .suspended
        if !alreadySuspendingOrSuspended {
            suspendP2p({})
        }
    }

    private func evaluate(hasBackgroundWork: Bool) {
        switch state {
        case .suspending, .suspended:
            return
        case .foreground, .holdingWork, .holdingGrace:
            break
        }

        if hasBackgroundWork {
            // Real background work owns the full OS background budget; cancel any idle grace timer.
            cancelGraceTimer()
            if ensureTaskHeld() {
                state = .holdingWork
            } else {
                beginSuspendWhileHoldingTask()
            }
            return
        }

        // No active work: keep holding the same OS task for the idle grace window.
        if state == .holdingGrace {
            return
        }
        guard ensureTaskHeld() else {
            beginSuspendWhileHoldingTask()
            return
        }
        let duration = Self.graceDuration(
            backgroundTimeRemaining: backgroundTimeRemaining(),
            safetyMargin: graceSafetyMargin,
            defaultGrace: defaultGrace
        )
        if duration <= 0 {
            beginSuspendWhileHoldingTask()
        } else {
            state = .holdingGrace
            graceTimerCancel = scheduleGrace(duration) { [weak self] in
                guard let self, self.state == .holdingGrace else { return }
                self.graceTimerCancel = nil
                self.beginSuspendWhileHoldingTask()
            }
        }
    }

    /// Begins `p2pSuspend()` while keeping the existing OS background task active (if held),
    /// ending it only once suspend finishes (or on OS expiration / return to foreground).
    private func beginSuspendWhileHoldingTask() {
        cancelGraceTimer()
        guard state != .suspending, state != .suspended else { return }
        state = .suspending
        suspendToken &+= 1
        let token = suspendToken
        suspendP2p { [weak self] in
            guard let self, self.state == .suspending, self.suspendToken == token else { return }
            self.state = .suspended
            self.releaseTask()
        }
    }

    private func ensureTaskHeld() -> Bool {
        if isHoldingTask { return true }
        let started = beginTask()
        isHoldingTask = started
        return started
    }

    private func releaseTask() {
        guard isHoldingTask else { return }
        isHoldingTask = false
        endTask()
    }

    private func cancelGraceTimer() {
        graceTimerCancel?()
        graceTimerCancel = nil
    }
}

#if canImport(UIKit)
import Observation
import UIKit

/// Asks iOS for the little time it gives an app that leaves the screen (`beginBackgroundTask`,
/// about half a minute):
/// - While a chat works or waits on the owner (`HermesAppModel.hasBackgroundWork`), holds for the
///   full OS budget so notifications stay live and answered requests clear elsewhere.
/// - Even with no active work, holds a short grace (`backgroundTimeRemaining` minus a safety margin,
///   about 25 s) so switching apps briefly keeps sockets and the DHT up with zero redial or status
///   flicker. Once the grace ends, the SAME OS task stays held while `p2pSuspend()` finishes and
///   only ends afterward (or on OS expiration), eliminating any gap before P2P sleeps.
///
/// iOS gives no way to keep sockets alive past this ~30 s grace without push or VoIP background
/// modes, which Angelos does not use.
@MainActor
final class BackgroundWorkHold {
    private weak var model: HermesAppModel?
    private var task: UIBackgroundTaskIdentifier = .invalid
    private var watching = false
    private lazy var core: BackgroundWorkHoldCore = BackgroundWorkHoldCore(
        beginTask: { [weak self] in self?.beginOsTask() ?? false },
        endTask: { [weak self] in self?.endOsTask() },
        backgroundTimeRemaining: {
            UIApplication.shared.backgroundTimeRemaining
        },
        scheduleGrace: { duration, onFire in
            let timerTask = Task { @MainActor in
                try? await Task.sleep(for: .seconds(duration))
                guard !Task.isCancelled else { return }
                onFire()
            }
            return { timerTask.cancel() }
        },
        suspendP2p: { [weak self] onComplete in
            guard let self, let model = self.model, let suspending = model.suspendP2pInBackground() else {
                onComplete()
                return
            }
            Task { @MainActor in
                await suspending.value
                onComplete()
            }
        }
    )

    /// True after returning from background iff sockets and DHT stayed up throughout (within the
    /// background grace or active-work hold without suspending P2P or expiring).
    var keptP2pAliveThroughLastBackground: Bool {
        core.keptP2pAliveThroughLastBackground
    }

    /// Every window of the app left the screen (`true`), or one came back (`false`).
    func follow(_ model: HermesAppModel, inBackground: Bool) {
        self.model = model
        core.follow(
            inBackground: inBackground,
            hasBackgroundWork: model.hasBackgroundWork,
            isP2pAlreadySuspended: model.isP2pSuspended
        )
        if core.shouldWatchWork {
            watch(model)
        }
    }

    private func beginOsTask() -> Bool {
        guard task == .invalid else { return true }
        task = UIApplication.shared.beginBackgroundTask(withName: "Hermes chats") { [weak self] in
            // Called on the main thread as the time runs out; the task must end before it returns.
            MainActor.assumeIsolated {
                self?.core.handleExpiration()
            }
        }
        return task != .invalid
    }

    private func endOsTask() {
        guard task != .invalid else { return }
        UIApplication.shared.endBackgroundTask(task)
        task = .invalid
    }

    /// The next change to the work, wherever it comes from (a turn ending, a request answered).
    private func watch(_ model: HermesAppModel) {
        guard !watching else { return }
        watching = true
        withObservationTracking {
            _ = model.hasBackgroundWork
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.watching = false
                self.core.update(hasBackgroundWork: model.hasBackgroundWork)
                if self.core.shouldWatchWork {
                    self.watch(model)
                }
            }
        }
    }
}
#endif
