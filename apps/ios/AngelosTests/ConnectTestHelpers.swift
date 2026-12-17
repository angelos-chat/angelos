import Foundation
@testable import Angelos

/// Deterministic controllable monotonic clock for tests (`model.attachTestClock(clock)`).
/// Advances `now()` synchronously and wakes registered timeout deadlines with zero wall-clock sleep.
@MainActor
final class TestClock {
    private(set) var current: ContinuousClock.Instant = .now
    private var deadlines: [(id: UUID, deadline: ContinuousClock.Instant, onWake: @MainActor () -> Void)] = []

    func advance(by duration: Duration) {
        current = current.advanced(by: duration)
        let due = deadlines.filter { $0.deadline <= current }
        deadlines.removeAll { $0.deadline <= current }
        for entry in due {
            entry.onWake()
        }
    }

    fileprivate func registerDeadline(
        _ deadline: ContinuousClock.Instant,
        onWake: @escaping @MainActor () -> Void
    ) -> UUID {
        let id = UUID()
        if current >= deadline {
            onWake()
            return id
        }
        deadlines.append((id: id, deadline: deadline, onWake: onWake))
        return id
    }

    fileprivate func cancelDeadline(_ id: UUID) {
        deadlines.removeAll { $0.id == id }
    }
}

/// Deterministic rendezvous gate for async connect / network-check tests.
actor StepGate {
    private var enteredCount = 0
    private var enterWaiters: [(target: Int, continuation: CheckedContinuation<Void, Never>)] = []
    private var releaseLimit = 0
    private var releaseWaiters: [(call: Int, continuation: CheckedContinuation<Void, Never>)] = []

    func enter() async {
        enteredCount += 1
        let call = enteredCount
        let ready = enterWaiters.filter { $0.target <= call }
        enterWaiters.removeAll { $0.target <= call }
        ready.forEach { $0.continuation.resume() }
        if call <= releaseLimit { return }
        await withCheckedContinuation { continuation in
            releaseWaiters.append((call: call, continuation: continuation))
        }
    }

    func waitForEntry(_ count: Int = 1) async {
        if enteredCount >= count { return }
        await withCheckedContinuation { continuation in
            enterWaiters.append((target: count, continuation: continuation))
        }
    }

    func releaseNext(_ count: Int = 1) {
        if releaseLimit < Int.max - count {
            releaseLimit += count
        } else {
            releaseLimit = Int.max
        }
        let ready = releaseWaiters.filter { $0.call <= releaseLimit }
        releaseWaiters.removeAll { $0.call <= releaseLimit }
        ready.forEach { $0.continuation.resume() }
    }

    func releaseAll() {
        releaseLimit = Int.max
        let all = releaseWaiters
        releaseWaiters.removeAll()
        all.forEach { $0.continuation.resume() }
    }
}

enum ConnectQueueWaitError: Error, Equatable, CustomStringConvertible {
    case timedOut(gatewayId: String, timeout: Duration)
    case shutDown(gatewayId: String)

    var description: String {
        switch self {
        case let .timedOut(gatewayId, timeout):
            return "Timed out after \(timeout) waiting for a connect task to be queued for '\(gatewayId)'"
        case let .shutDown(gatewayId):
            return "Model shut down while waiting for a connect task to be queued for '\(gatewayId)'"
        }
    }
}

@MainActor
private enum TestClockRegistry {
    private final class WeakBox {
        weak var clock: TestClock?
        init(_ clock: TestClock) { self.clock = clock }
    }

    private static var clocksByModel: [ObjectIdentifier: WeakBox] = [:]

    static func attach(_ clock: TestClock, to model: HermesAppModel) {
        clocksByModel = clocksByModel.filter { $0.value.clock != nil }
        clocksByModel[ObjectIdentifier(model)] = WeakBox(clock)
    }

    static func clock(for model: HermesAppModel) -> TestClock? {
        clocksByModel[ObjectIdentifier(model)]?.clock
    }
}

@MainActor
private enum ConnectQueueWaitRegistry {
    private struct Waiter {
        let id: UUID
        let gatewayId: String
        let previousToken: UUID?
        let resume: @MainActor (Result<Void, any Error>) -> Void
    }

    private static var waitersByModel: [ObjectIdentifier: [Waiter]] = [:]

    static func add(
        model: HermesAppModel,
        id: UUID,
        gatewayId: String,
        previousToken: UUID?,
        resume: @escaping @MainActor (Result<Void, any Error>) -> Void
    ) {
        let key = ObjectIdentifier(model)
        if waitersByModel[key] == nil {
            model.connectQueueObserverForTesting = { [weak model] event in
                guard let model else { return }
                notify(model: model, event: event)
            }
        }
        waitersByModel[key, default: []].append(
            Waiter(id: id, gatewayId: gatewayId, previousToken: previousToken, resume: resume)
        )
    }

    static func remove(model: HermesAppModel, id: UUID) {
        let key = ObjectIdentifier(model)
        waitersByModel[key]?.removeAll { $0.id == id }
        if waitersByModel[key]?.isEmpty == true {
            waitersByModel.removeValue(forKey: key)
            model.connectQueueObserverForTesting = nil
        }
    }

    private static func notify(model: HermesAppModel, event: (String, UUID)?) {
        let key = ObjectIdentifier(model)
        guard var waiters = waitersByModel[key] else { return }
        guard let event else {
            waitersByModel.removeValue(forKey: key)
            model.connectQueueObserverForTesting = nil
            for waiter in waiters {
                waiter.resume(.failure(ConnectQueueWaitError.shutDown(gatewayId: waiter.gatewayId)))
            }
            return
        }
        var matched: [Waiter] = []
        waiters.removeAll { waiter in
            if waiter.gatewayId == event.0 && event.1 != waiter.previousToken {
                matched.append(waiter)
                return true
            }
            return false
        }
        if waiters.isEmpty {
            waitersByModel.removeValue(forKey: key)
            model.connectQueueObserverForTesting = nil
        } else {
            waitersByModel[key] = waiters
        }
        for waiter in matched {
            waiter.resume(.success(()))
        }
    }
}

@MainActor
private final class ConnectQueueWaitState {
    private let model: HermesAppModel
    private let waiterId: UUID
    private weak var clock: TestClock?
    private var clockWaiterId: UUID?
    private var fallbackTask: Task<Void, Never>?
    private var continuation: CheckedContinuation<Void, any Error>?
    private var pendingResult: Result<Void, any Error>?
    private(set) var isFinished = false

    init(model: HermesAppModel, waiterId: UUID, clock: TestClock?) {
        self.model = model
        self.waiterId = waiterId
        self.clock = clock
    }

    func attach(continuation: CheckedContinuation<Void, any Error>) {
        if let pendingResult {
            self.pendingResult = nil
            continuation.resume(with: pendingResult)
        } else {
            self.continuation = continuation
        }
    }

    func setClockWaiter(_ id: UUID) {
        if isFinished {
            clock?.cancelDeadline(id)
        } else {
            clockWaiterId = id
        }
    }

    func setFallbackTask(_ task: Task<Void, Never>) {
        if isFinished {
            task.cancel()
        } else {
            fallbackTask = task
        }
    }

    func finish(_ result: Result<Void, any Error>) {
        guard !isFinished else { return }
        isFinished = true
        ConnectQueueWaitRegistry.remove(model: model, id: waiterId)
        if let clockWaiterId {
            clock?.cancelDeadline(clockWaiterId)
            self.clockWaiterId = nil
        }
        fallbackTask?.cancel()
        fallbackTask = nil
        if let continuation {
            self.continuation = nil
            continuation.resume(with: result)
        } else {
            pendingResult = result
        }
    }
}

extension HermesAppModel {
    /// Inject a controllable `TestClock` into `model.now` and associate it with test waiters so
    /// `waitForConnectQueued` times out deterministically when the clock advances.
    func attachTestClock(_ clock: TestClock) {
        now = { clock.current }
        TestClockRegistry.attach(clock, to: self)
    }

    /// Awaits until every connect task for `gatewayId` — including invalidated in-flight attempts
    /// unwinding after disconnect/removal and any spawned retries — has completely finished.
    func waitForConnectSettled(gatewayId: String) async {
        while true {
            if let task = connectTasks[gatewayId] {
                await task.value
                continue
            }
            if let lingering = activeConnectTasks[gatewayId]?.values.first {
                await lingering.value
                continue
            }
            return
        }
    }

    /// Awaits only the current connect task slot for `gatewayId` (not previously invalidated
    /// lingering tasks).
    func waitForCurrentConnect(gatewayId: String) async {
        await connectTasks[gatewayId]?.value
    }

    /// Awaits until every connect task across all gateways has completely finished.
    func waitForAllConnectsSettled() async {
        while true {
            if let task = connectTasks.values.first {
                await task.value
                continue
            }
            if let lingering = activeConnectTasks.values.lazy.flatMap(\.values).first {
                await lingering.value
                continue
            }
            return
        }
    }

    /// Awaits until a connect task with a token distinct from `previousToken` is queued for
    /// `gatewayId`. Fails with `ConnectQueueWaitError.timedOut` if `timeout` elapses on the
    /// injected clock (or real clock when no `TestClock` is attached), instead of hanging.
    func waitForConnectQueued(
        gatewayId: String,
        after previousToken: UUID?,
        clock: TestClock? = nil,
        timeout: Duration = .seconds(5),
        wallClockFallback: Duration? = .seconds(5)
    ) async throws {
        if let current = connectTokens[gatewayId], current != previousToken { return }
        if isShutDown { throw ConnectQueueWaitError.shutDown(gatewayId: gatewayId) }
        let deadline = now().advanced(by: timeout)
        if now() >= deadline {
            throw ConnectQueueWaitError.timedOut(gatewayId: gatewayId, timeout: timeout)
        }

        let effectiveClock = clock ?? TestClockRegistry.clock(for: self)
        let waiterId = UUID()
        let state = ConnectQueueWaitState(model: self, waiterId: waiterId, clock: effectiveClock)

        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
                state.attach(continuation: continuation)
                if Task.isCancelled {
                    state.finish(.failure(CancellationError()))
                    return
                }
                ConnectQueueWaitRegistry.add(
                    model: self,
                    id: waiterId,
                    gatewayId: gatewayId,
                    previousToken: previousToken
                ) { result in
                    state.finish(result)
                }
                if let effectiveClock {
                    let clockWaiterId = effectiveClock.registerDeadline(deadline) {
                        state.finish(.failure(ConnectQueueWaitError.timedOut(gatewayId: gatewayId, timeout: timeout)))
                    }
                    state.setClockWaiter(clockWaiterId)
                    if !state.isFinished, let wallClockFallback {
                        let task = Task { @MainActor in
                            do {
                                try await ContinuousClock().sleep(for: wallClockFallback)
                            } catch {
                                return
                            }
                            state.finish(.failure(ConnectQueueWaitError.timedOut(gatewayId: gatewayId, timeout: timeout)))
                        }
                        state.setFallbackTask(task)
                    }
                } else {
                    let remaining = max(.zero, deadline - self.now())
                    let task = Task { @MainActor in
                        do {
                            try await ContinuousClock().sleep(for: remaining)
                        } catch {
                            return
                        }
                        state.finish(.failure(ConnectQueueWaitError.timedOut(gatewayId: gatewayId, timeout: timeout)))
                    }
                    state.setFallbackTask(task)
                }
            }
        } onCancel: {
            Task { @MainActor in
                state.finish(.failure(CancellationError()))
            }
        }
    }
}
