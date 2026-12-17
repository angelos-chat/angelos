import Foundation
import HermesCore

/// Bounded FIFO queue connecting synchronous `sendIpc` with the async single-writer task.
/// Kept outside `#if canImport(BareKit)` so the Linux Swift harness compiles and tests it directly.
final class P2pBoundedFrameQueue: @unchecked Sendable {
    private enum EnqueueAction {
        case resume(CheckedContinuation<Data?, Never>)
        case result(Result<Void, P2pTransportError>)
    }

    private enum WaitAction {
        case ready(Data, Bool)
        case closed
        case parked
    }

    private let lock = NSLock()
    private let capacity: Int
    private var buffer: [Data] = []
    private var head = 0
    private var closed = false
    private var backpressured = false
    private var consumerWaiter: CheckedContinuation<Data?, Never>?

    init(capacity: Int) {
        self.capacity = max(1, capacity)
        self.buffer.reserveCapacity(self.capacity)
    }

    private var countLocked: Int { buffer.count - head }

    func tryEnqueue(_ data: Data) -> Result<Void, P2pTransportError> {
        let action: EnqueueAction = lock.withLock {
            if closed { return .result(.failure(.Closed)) }
            if let waiter = consumerWaiter {
                consumerWaiter = nil
                return .resume(waiter)
            }
            if countLocked >= capacity {
                backpressured = true
                return .result(.failure(.Backpressure))
            }
            buffer.append(data)
            return .result(.success(()))
        }
        switch action {
        case .resume(let waiter):
            waiter.resume(returning: data)
            return .success(())
        case .result(let res):
            return res
        }
    }

    func next() async -> (frame: Data, shouldSignalWritable: Bool)? {
        while true {
            let immediate: (Data, Bool)? = lock.withLock {
                if head < buffer.count {
                    let item = buffer[head]
                    head += 1
                    if head == buffer.count {
                        buffer.removeAll(keepingCapacity: true)
                        head = 0
                    } else if head > capacity {
                        buffer.removeFirst(head)
                        head = 0
                    }
                    let signal = backpressured && countLocked < capacity
                    if signal { backpressured = false }
                    return (item, signal)
                }
                return nil
            }
            if let immediate {
                return immediate
            }
            if lock.withLock({ closed }) {
                return nil
            }
            var immediateSignal = false
            let waited: Data? = await withCheckedContinuation { cont in
                let action: WaitAction = lock.withLock {
                    if head < buffer.count {
                        let item = buffer[head]
                        head += 1
                        if head == buffer.count {
                            buffer.removeAll(keepingCapacity: true)
                            head = 0
                        }
                        let signal = backpressured && countLocked < capacity
                        if signal { backpressured = false }
                        return .ready(item, signal)
                    }
                    if closed {
                        return .closed
                    }
                    consumerWaiter = cont
                    return .parked
                }
                switch action {
                case .ready(let item, let signal):
                    immediateSignal = signal
                    cont.resume(returning: item)
                case .closed:
                    cont.resume(returning: nil)
                case .parked:
                    break
                }
            }
            guard let frame = waited else { return nil }
            let signal = immediateSignal || lock.withLock {
                let s = backpressured && countLocked < capacity
                if s { backpressured = false }
                return s
            }
            return (frame, signal)
        }
    }

    func finish() {
        let waiter: CheckedContinuation<Data?, Never>? = lock.withLock {
            closed = true
            buffer.removeAll()
            head = 0
            let w = consumerWaiter
            consumerWaiter = nil
            return w
        }
        waiter?.resume(returning: nil)
    }
}

/// Platform-neutral worklet handle seam so the transport state machine
/// (generation fencing, backpressure, writable signalling, `terminate`, crash backoff with 30 s
/// uptime reset, and writer `.closed` teardown) is compiled and unit-tested in the Linux Swift harness.
protocol P2pWorkletHandle: AnyObject, Sendable {
    /// Pulls the next chunk from `Bare.IPC`, returning `nil` when the stream ends or is closed.
    /// Pull-based iteration preserves `Bare.IPC`'s native read backpressure instead of buffering
    /// unbounded chunks in an intermediate `AsyncStream`.
    func readNextChunk() async -> Data?
    func writeIpc(_ data: Data) async throws
    func closeIpc()
    func suspend(lingerMs: Int32)
    func resume()
    func terminate()
    func waitExit() async -> Int32
}

enum P2pWorkletIpcWriteError: Error, Equatable {
    case closed
    case peerClosed
    case failed(String)
}

/// Pure Swift worklet lifecycle and IPC transport shared by the iOS adapter and Linux tests.
class P2pWorkletTransportCore: P2pTransport, @unchecked Sendable {
    static let defaultOutboundQueueCapacity = 256
    static let suspendLingerMs: Int32 = 1_000
    static let initialCrashBackoffSec: TimeInterval = 0.25
    static let maxCrashBackoffSec: TimeInterval = 5.0
    static let crashBackoffResetUptimeSec: TimeInterval = 30.0

    private final class RunningWorklet: @unchecked Sendable {
        let generation: UInt64
        let handle: any P2pWorkletHandle
        let outbound: P2pBoundedFrameQueue
        let startedAt: Date
        var writerTask: Task<Void, Never>?
        var readerTask: Task<Void, Never>?
        var exitTask: Task<Void, Never>?
        var intentionalStop = false
        var ipcClosed = false
        var crashRecorded = false
        var closedEmitted = false

        init(generation: UInt64, handle: any P2pWorkletHandle, outbound: P2pBoundedFrameQueue, startedAt: Date) {
            self.generation = generation
            self.handle = handle
            self.outbound = outbound
            self.startedAt = startedAt
        }
    }

    private let lock = NSLock()
    private let factory: @Sendable () throws -> any P2pWorkletHandle
    private let queueCapacity: Int
    private let clock: @Sendable () -> Date
    private var sink: P2pInboundSink?
    private var writableCallback: (@Sendable (UInt64) -> Void)?
    private var bytesCallback: (@Sendable (UInt64, Data) -> Void)?
    private var closedCallback: (@Sendable (UInt64, String?) -> Void)?
    private var running: RunningWorklet?
    private var nextGeneration: UInt64 = 0
    private var shutDown = false
    private var consecutiveCrashes = 0
    private var nextStartAllowedAt = Date.distantPast

    init(
        queueCapacity: Int = defaultOutboundQueueCapacity,
        clock: @escaping @Sendable () -> Date = { Date() },
        factory: @escaping @Sendable () throws -> any P2pWorkletHandle
    ) {
        self.queueCapacity = max(1, queueCapacity)
        self.clock = clock
        self.factory = factory
    }

    func attachSink(sink: P2pInboundSink) {
        lock.withLock { self.sink = sink }
    }

    /// Test hook so Linux XCTests can observe `onIpcBytes`, `onIpcWritable`, and `onWorkletClosed`
    /// without needing to construct an internal UniFFI `P2pInboundSink` handle.
    func attachTestCallbacks(
        onBytes: @escaping @Sendable (UInt64, Data) -> Void,
        onWritable: @escaping @Sendable (UInt64) -> Void,
        onClosed: @escaping @Sendable (UInt64, String?) -> Void
    ) {
        lock.withLock {
            self.bytesCallback = onBytes
            self.writableCallback = onWritable
            self.closedCallback = onClosed
        }
    }

    private func emitBytes(generation: UInt64, data: Data) {
        let (s, cb) = lock.withLock { (sink, bytesCallback) }
        s?.onIpcBytes(generation: generation, data: data)
        cb?(generation, data)
    }

    private func emitWritable(generation: UInt64) {
        let (s, cb) = lock.withLock { (sink, writableCallback) }
        s?.onIpcWritable(generation: generation)
        cb?(generation)
    }

    private func emitClosed(generation: UInt64, reason: String?) {
        let (s, cb) = lock.withLock { (sink, closedCallback) }
        s?.onWorkletClosed(generation: generation, reason: reason)
        cb?(generation, reason)
    }

    func ensureStarted() throws -> UInt64 {
        return try lock.withLock {
            if shutDown { throw P2pTransportError.Closed }
            if let current = running { return current.generation }

            let now = clock()
            let backoffDelay = nextStartAllowedAt.timeIntervalSince(now)
            if backoffDelay > 0 {
                // Never Thread.sleep on a Rust/Tokio worker; let P2pHub sleep asynchronously under timeout.
                let retryMs = max(UInt64(1), UInt64((backoffDelay * 1000.0).rounded(.up)))
                throw P2pTransportError.Backoff(retryAfterMs: retryMs)
            }

            let generation = nextGeneration &+ 1
            nextGeneration = generation

            let handle: any P2pWorkletHandle
            do {
                handle = try factory()
            } catch let transportErr as P2pTransportError {
                // A permanent missing/damaged bundle (`Unavailable`) must not be masked by crash
                // backoff on subsequent attempts.
                if case .Unavailable = transportErr {
                    throw transportErr
                }
                recordCrashLocked(uptimeSec: 0, now: now)
                throw transportErr
            } catch {
                recordCrashLocked(uptimeSec: 0, now: now)
                throw P2pTransportError.Unavailable(
                    message: "Failed to start P2P runtime: \(error.localizedDescription)"
                )
            }

            let outbound = P2pBoundedFrameQueue(capacity: queueCapacity)
            let instance = RunningWorklet(
                generation: generation,
                handle: handle,
                outbound: outbound,
                startedAt: now
            )
            running = instance

            // Single FIFO writer task: preserves exact binary frame ordering on Bare.IPC,
            // signals `onIpcWritable` as soon as a queue slot frees up after backpressure,
            // and atomically tears down the generation on `.closed` / write errors so `ensureStarted`
            // never hands back a dying generation (Items 8, 17).
            instance.writerTask = Task.detached(priority: .userInitiated) { [weak self] in
                while let (frame, shouldSignal) = await outbound.next() {
                    if shouldSignal, let self {
                        self.emitWritable(generation: generation)
                    }
                    do {
                        try await handle.writeIpc(frame)
                    } catch {
                        if let self {
                            self.failGeneration(instance, reason: "P2P IPC write failed: \(error)")
                        } else {
                            outbound.finish()
                            handle.terminate()
                        }
                        break
                    }
                }
            }

            // Reader task: pulls chunks directly from the worklet's IPC iterator (preserving
            // Bare.IPC backpressure) and forwards raw bytes straight to Rust's P2pInboundSink.
            instance.readerTask = Task.detached(priority: .userInitiated) { [weak self] in
                while !Task.isCancelled, let chunk = await handle.readNextChunk() {
                    guard !chunk.isEmpty, let self else { continue }
                    self.emitBytes(generation: generation, data: chunk)
                }
                // If IPC ended unexpectedly while not intentionally stopped, atomically clear
                // `running`, close IPC, terminate the worklet, and emit closed (Item 8).
                if let self {
                    let unexpected = self.lock.withLock {
                        !instance.intentionalStop && !self.shutDown
                    }
                    if unexpected {
                        self.failGeneration(instance, reason: "P2P IPC stream closed unexpectedly")
                    }
                }
            }

            // Exit watcher: clears running state, applies uptime-gated crash backoff once, notifies Rust hub.
            instance.exitTask = Task.detached(priority: .utility) { [weak self] in
                let exitCode = await handle.waitExit()
                guard let self else { return }
                let (intentional, wasShutDown) = self.lock.withLock {
                    (instance.intentionalStop, self.shutDown)
                }
                let reason = (intentional || wasShutDown)
                    ? "P2P runtime shut down"
                    : "P2P runtime exited unexpectedly (code \(exitCode))"
                self.failGeneration(instance, reason: reason)
            }

            return generation
        }
    }

    /// Idempotent atomic teardown of a failing or exiting generation: clears `running` immediately
    /// so `ensureStarted` never hands back a dying generation, records crash backoff at most once,
    /// closes IPC, terminates the handle if still active, and emits `onWorkletClosed` once (Item 8).
    private func failGeneration(_ instance: RunningWorklet, reason: String) {
        let action: (shouldCloseIpc: Bool, shouldTerminate: Bool, shouldEmitClosed: Bool) = lock.withLock {
            let wasRunning = (self.running === instance)
            if wasRunning {
                self.running = nil
            }
            let isIntentional = instance.intentionalStop || self.shutDown
            if !instance.crashRecorded && !isIntentional {
                instance.crashRecorded = true
                let now = self.clock()
                let uptime = max(0, now.timeIntervalSince(instance.startedAt))
                self.recordCrashLocked(uptimeSec: uptime, now: now)
            }
            let closeNow = !instance.ipcClosed
            instance.ipcClosed = true
            let emitNow = !instance.closedEmitted
            instance.closedEmitted = true
            return (closeNow, wasRunning && !isIntentional, emitNow)
        }
        instance.outbound.finish()
        if action.shouldCloseIpc { instance.handle.closeIpc() }
        if action.shouldTerminate { instance.handle.terminate() }
        instance.writerTask?.cancel()
        instance.readerTask?.cancel()
        if action.shouldEmitClosed {
            self.emitClosed(generation: instance.generation, reason: reason)
        }
    }

    func sendIpc(generation: UInt64, data: Data) throws {
        let instance: RunningWorklet = try lock.withLock {
            if shutDown { throw P2pTransportError.Closed }
            guard let current = running else { throw P2pTransportError.Closed }
            guard current.generation == generation else { throw P2pTransportError.StaleGeneration }
            return current
        }
        try instance.outbound.tryEnqueue(data).get()
    }

    /// Called by the Rust hub (`kill_generation`) when a running worklet reports a fatal error,
    /// corrupts framing, or fails IPC, or when a late start races `shutdown`. Marks
    /// `intentionalStop` so the Swift reader/exit tasks do not emit a duplicate `onWorkletClosed`,
    /// and records crash backoff unless the transport is already shutting down.
    func terminate(generation: UInt64) {
        let teardown: (RunningWorklet, Bool)? = lock.withLock {
            guard let current = running, current.generation == generation else { return nil }
            running = nil
            current.intentionalStop = true
            if !current.crashRecorded && !shutDown {
                current.crashRecorded = true
                let now = clock()
                let uptime = max(0, now.timeIntervalSince(current.startedAt))
                recordCrashLocked(uptimeSec: uptime, now: now)
            }
            let closeNow = !current.ipcClosed
            current.ipcClosed = true
            current.closedEmitted = true
            return (current, closeNow)
        }
        guard let (instance, shouldCloseIpc) = teardown else { return }
        // Non-blocking teardown (safe to invoke from inside `onIpcBytes` on the reader task).
        instance.outbound.finish()
        if shouldCloseIpc { instance.handle.closeIpc() }
        instance.handle.terminate()
        instance.writerTask?.cancel()
        instance.readerTask?.cancel()
        instance.exitTask?.cancel()
    }

    func suspend() {
        let handle = lock.withLock { running?.handle }
        handle?.suspend(lingerMs: Self.suspendLingerMs)
    }

    func resume() {
        let handle = lock.withLock { running?.handle }
        handle?.resume()
    }

    func shutdown() {
        let teardown: (RunningWorklet, Bool)? = lock.withLock {
            shutDown = true
            guard let current = running else { return nil }
            running = nil
            current.intentionalStop = true
            current.closedEmitted = true
            let closeNow = !current.ipcClosed
            current.ipcClosed = true
            return (current, closeNow)
        }
        guard let (instance, shouldCloseIpc) = teardown else { return }
        instance.outbound.finish()
        if shouldCloseIpc { instance.handle.closeIpc() }
        instance.handle.terminate()
        instance.writerTask?.cancel()
        instance.readerTask?.cancel()
        instance.exitTask?.cancel()
    }

    private func recordCrashLocked(uptimeSec: TimeInterval, now: Date) {
        if uptimeSec >= Self.crashBackoffResetUptimeSec {
            consecutiveCrashes = 0
        }
        consecutiveCrashes = min(consecutiveCrashes + 1, 6)
        let delay = min(Self.initialCrashBackoffSec * pow(2.0, Double(consecutiveCrashes - 1)), Self.maxCrashBackoffSec)
        nextStartAllowedAt = now.addingTimeInterval(delay)
    }
}

/// Reads `p2p-worklet.bundle` and checks its structure before Bare Kit gets it. Bare Kit reports
/// success from `start` and then aborts the whole process when it cannot read a bundle, so neither
/// Swift nor the handlers in `index.cjs` could catch a missing, empty, cut-short or garbage file.
/// Kept outside `#if canImport(BareKit)` so the Linux Swift harness compiles and tests it directly.
///
/// Layout (`bare-bundle`): a decimal length, that many bytes of JSON header (its leading newline
/// included), then the file contents the header points into.
enum P2pWorkletBundle {
    /// The checked bytes. Start the worklet from these, not from the path: the file may be replaced
    /// or deleted (an app update or rebuild) after the check.
    static func load(from url: URL) throws -> Data {
        let data: Data
        do {
            data = try Data(contentsOf: url)
        } catch {
            throw P2pTransportError.Unavailable(
                message: "The P2P runtime file cannot be read. Reinstall the app. (\(error.localizedDescription))"
            )
        }
        if let problem = problem(in: data) {
            throw P2pTransportError.Unavailable(
                message: "The P2P runtime file is damaged: \(problem). Reinstall the app."
            )
        }
        return data
    }

    /// What is wrong with `data`, or `nil` if its structure is complete.
    static func problem(in data: Data) -> String? {
        let start = data.startIndex
        let maxDigitsEnd = data.index(start, offsetBy: min(10, data.count))
        var digitEnd = start
        while digitEnd < maxDigitsEnd {
            let byte = data[digitEnd]
            guard byte >= UInt8(ascii: "0"), byte <= UInt8(ascii: "9") else { break }
            digitEnd = data.index(after: digitEnd)
        }
        let digitCount = data.distance(from: start, to: digitEnd)
        guard digitCount > 0, let headerLength = Int(String(decoding: data[start..<digitEnd], as: UTF8.self)) else {
            return "no header"
        }
        guard headerLength <= data.count - digitCount else { return "the header is cut short" }
        let contentStart = data.index(digitEnd, offsetBy: headerLength)
        guard let json = try? JSONSerialization.jsonObject(with: data[digitEnd..<contentStart]),
              let header = json as? [String: Any],
              let main = header["main"] as? String,
              let files = header["files"] as? [String: Any]
        else { return "the header is not valid" }
        guard files[main] != nil else { return "the main file is missing" }

        let contentLength = data.distance(from: contentStart, to: data.endIndex)
        for entry in files.values {
            guard let entry = entry as? [String: Any],
                  let offset = entry["offset"] as? Int, let length = entry["length"] as? Int,
                  offset >= 0, length >= 0
            else { return "the header is not valid" }
            guard offset <= contentLength, length <= contentLength - offset else {
                return "the contents are cut short"
            }
        }
        return nil
    }
}
