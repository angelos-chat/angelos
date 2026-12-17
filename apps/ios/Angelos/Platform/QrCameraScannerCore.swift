import Foundation
import HermesCore

/// Camera authorization / hardware availability state for the in-app QR scanner (D7).
enum QrCameraAuthStatus: Equatable, Sendable {
    case notDetermined
    case authorized
    case denied
    case restricted
    case unavailable
}

/// Memory and pixel bounds enforced before decoding any user-selected photo for QR codes (D3 / D7 / D12).
enum QrImageDecodeBounds {
    /// Maximum compressed photo size accepted (16 MiB).
    static let maxCompressedBytes = 16 * 1024 * 1024
    /// Maximum source pixel count accepted before allocating any decoded bitmap (50 MP — allows
    /// 48 MP iPhone photos such as 8064×6048 while ImageIO subsampling bounds decoded memory).
    static let maxSourcePixels = 50_000_000
    /// Maximum per-axis source dimension (pixels), blocking pathological extreme aspect ratios.
    static let maxSourceDimension = 16_384
    /// Maximum edge length (pixels) used when decoding/downsampling a photo for Vision QR detection.
    static let maxDecodePixelSize = 2560

    enum Rejection: Error, Equatable, Sendable {
        case tooLargeBytes
        case tooManyPixels
        case unreadable
        case unsupportedType
    }

    static func validateCompressedSize(_ byteCount: Int) -> Rejection? {
        guard byteCount > 0 else { return .unreadable }
        return byteCount <= maxCompressedBytes ? nil : .tooLargeBytes
    }

    static func validateSourceDimensions(width: Int, height: Int) -> Rejection? {
        guard width > 0, height > 0 else { return .unreadable }
        if width > maxSourceDimension || height > maxSourceDimension {
            return .tooManyPixels
        }
        let (pixels, overflow) = width.multipliedReportingOverflow(by: height)
        if overflow || pixels > maxSourcePixels {
            return .tooManyPixels
        }
        return nil
    }

    /// Computes a safe `kCGImageSourceSubsampleFactor` (2, 4, or 8) when the source's longest edge
    /// significantly exceeds `maxDecodePixelSize`, reducing decoder memory for large JPEG/HEIF photos
    /// without ever down-sampling below `maxDecodePixelSize`.
    static func subsampleFactor(width: Int, height: Int) -> Int? {
        guard width > 0, height > 0 else { return nil }
        let longest = max(width, height)
        guard longest > maxDecodePixelSize else { return nil }
        let ratio = longest / maxDecodePixelSize
        if ratio >= 8 { return 8 }
        if ratio >= 4 { return 4 }
        if ratio >= 2 { return 2 }
        return nil
    }

    /// Validates an image file's metadata via `URLResourceValues` (falling back to
    /// `FileManager.attributesOfItem`) BEFORE opening or reading any bytes into memory
    /// (Claude 4 / Codex 1 / Codex 3).
    static func validateImageFile(at url: URL) -> Result<Int, Rejection> {
        guard url.isFileURL else { return .failure(.unreadable) }
        let resolved = url.resolvingSymlinksInPath()
        let size64: Int64
        if let values = try? resolved.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
           let isRegular = values.isRegularFile,
           let fileSize = values.fileSize {
            guard isRegular else { return .failure(.unreadable) }
            size64 = Int64(fileSize)
        } else if let attrs = try? FileManager.default.attributesOfItem(atPath: resolved.path),
                  let type = attrs[.type] as? FileAttributeType,
                  type == .typeRegular,
                  let sizeNumber = attrs[.size] as? NSNumber {
            size64 = sizeNumber.int64Value
        } else {
            return .failure(.unreadable)
        }
        guard size64 > 0 else { return .failure(.unreadable) }
        if size64 > Int64(maxCompressedBytes) {
            return .failure(.tooLargeBytes)
        }
        return .success(Int(size64))
    }

    /// Reads an image file in bounded chunks up to `maxCompressedBytes`, rejecting oversized files
    /// via metadata before opening AND enforcing the byte ceiling while streaming in case a file's
    /// size metadata is inaccurate or grows concurrently.
    static func readBoundedBytes(from url: URL, chunkSize: Int = 64 * 1024) -> Result<Data, Rejection> {
        let expectedSize: Int
        switch validateImageFile(at: url) {
        case .success(let size):
            expectedSize = size
        case .failure(let rejection):
            return .failure(rejection)
        }
        let resolved = url.resolvingSymlinksInPath()
        guard let handle = try? FileHandle(forReadingFrom: resolved) else {
            return .failure(.unreadable)
        }
        defer { try? handle.close() }

        let step = max(1, chunkSize)
        var buffer = Data()
        buffer.reserveCapacity(min(expectedSize, maxCompressedBytes))
        while true {
            let chunk: Data
            do {
                guard let read = try handle.read(upToCount: step), !read.isEmpty else { break }
                chunk = read
            } catch {
                return .failure(.unreadable)
            }
            if buffer.count + chunk.count > maxCompressedBytes {
                return .failure(.tooLargeBytes)
            }
            buffer.append(chunk)
        }
        guard !buffer.isEmpty else { return .failure(.unreadable) }
        return .success(buffer)
    }

    /// Evaluates normal-pass QR payloads and runs `detectInverted` whenever the normal pass yields
    /// no valid Hermes pairing candidate (including when an unrelated non-Hermes QR is present),
    /// merging both passes through `P2pQrBatchEvaluator` (Agy 8).
    static func evaluateWithInvertedFallback(
        normalPayloads: [String],
        now: Date? = nil,
        detectInverted: () throws -> [String]
    ) rethrows -> QrImageDecodeOutcome {
        let normalBatch = P2pQrBatchEvaluator.evaluate(
            payloads: normalPayloads,
            source: .photoImport,
            now: now
        )
        switch normalBatch {
        case .single, .multiple:
            return QrImageDecodeOutcome(batch: normalBatch)
        case .noCodesFound, .invalid:
            let invertedPayloads = try detectInverted()
            if invertedPayloads.isEmpty {
                return QrImageDecodeOutcome(batch: normalBatch)
            }
            let merged = P2pQrBatchEvaluator.evaluate(
                payloads: normalPayloads + invertedPayloads,
                source: .photoImport,
                now: now
            )
            return QrImageDecodeOutcome(batch: merged)
        }
    }

    static func message(for rejection: Rejection) -> String {
        switch rejection {
        case .tooLargeBytes:
            "This photo is too large to scan (maximum 16 MB)."
        case .tooManyPixels:
            "This photo's dimensions are too large to scan."
        case .unreadable:
            "This photo could not be read."
        case .unsupportedType:
            "This photo format is not supported for QR scanning. Try a JPEG, HEIF, or PNG photo, or paste the invite code."
        }
    }
}

/// Outcome of decoding a user-picked photo for Hermes pairing QR codes.
/// Never carries raw QR strings; valid candidates hold only core's opaque `P2pInviteSecret`.
enum QrImageDecodeOutcome: Equatable, CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    case noCodesFound
    case single(P2pParsedPairing)
    case multiple([P2pParsedPairing])
    case failed(String)

    init(batch: P2pQrBatchResult) {
        switch batch {
        case .noCodesFound:
            self = .noCodesFound
        case .single(let parsed):
            self = .single(parsed)
        case .multiple(let candidates):
            self = .multiple(candidates)
        case .invalid(let message):
            self = .failed(message)
        }
    }

    var description: String {
        switch self {
        case .noCodesFound: "QrImageDecodeOutcome.noCodesFound"
        case .single(let parsed): "QrImageDecodeOutcome.single(\(parsed))"
        case .multiple(let items): "QrImageDecodeOutcome.multiple(\(items.count) items: \(items))"
        case .failed(let message): "QrImageDecodeOutcome.failed(\(message))"
        }
    }

    var debugDescription: String { description }
}

/// Event emitted by `QrCameraScanGate` when evaluating a camera metadata frame.
enum QrCameraScanEvent: Equatable, CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    /// Exactly one distinct valid Hermes pairing invite was detected; camera capture must stop.
    case foundSingle(P2pParsedPairing)
    /// Multiple distinct valid Hermes pairing invites appeared in one frame; camera capture pauses
    /// and asks the user to choose one (never guesses).
    case foundMultiple([P2pParsedPairing])
    /// Debounced, sanitized guidance for non-Hermes or invalid QR codes in view (never echoes payload).
    case hint(String)

    var requiresCaptureStop: Bool {
        switch self {
        case .foundSingle, .foundMultiple: true
        case .hint: false
        }
    }

    var description: String {
        switch self {
        case .foundSingle(let parsed): "QrCameraScanEvent.foundSingle(\(parsed))"
        case .foundMultiple(let items): "QrCameraScanEvent.foundMultiple(\(items.count) items: \(items))"
        case .hint(let message): "QrCameraScanEvent.hint(\(message))"
        }
    }

    var debugDescription: String { description }
}

/// A camera scan event stamped with the lifecycle generation under which it was accepted so any
/// late delivery arriving after backgrounding, pause, rescan, or dismiss is discarded (Codex 2).
struct QrCameraScanDelivery: Equatable, CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    let event: QrCameraScanEvent
    let generation: UInt64

    var requiresCaptureStop: Bool {
        event.requiresCaptureStop
    }

    var description: String {
        "QrCameraScanDelivery(generation: \(generation), event: \(event))"
    }

    var debugDescription: String { description }
}

/// Thread-safe, pure-Foundation state machine governing `QrCameraScannerUIKit`:
/// - Stops accepting frames immediately once a valid code (or multi-QR choice) is found, when
///   backgrounded/inactive, or when dismissed.
/// - Stamps every event with a monotonic lifecycle generation (`QrCameraScanDelivery`) so late
///   callbacks queued across `sessionQueue` / `@MainActor` are discarded if the app backgrounds or
///   the sheet dismisses before UI delivery completes.
/// - Commits terminal completion only when the UI actually receives the delivery, so discarding an
///   in-flight result on backgrounding never permanently bricks scanning on foreground return.
/// - Deduplicates identical QRs and debounces repeated non-Hermes/malformed QR hints on a monotonic
///   clock.
final class QrCameraScanGate: @unchecked Sendable {
    private let lock = NSLock()
    private let hintDebounceInterval: TimeInterval
    private let clock: @Sendable () -> TimeInterval
    private var isActive = false
    private var hasCompleted = false
    private var isDismissed = false
    private var pendingCompletionGeneration: UInt64?
    private var generation: UInt64 = 0
    private var rescanEpoch: UInt64 = 0
    private var lastHintMessage: String?
    private var lastHintAt: TimeInterval?

    init(
        hintDebounceInterval: TimeInterval = 2.0,
        clock: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    ) {
        self.hintDebounceInterval = hintDebounceInterval
        self.clock = clock
    }

    var isAcceptingFrames: Bool {
        lock.withLock { isActive && !hasCompleted && !isDismissed && pendingCompletionGeneration == nil }
    }

    var currentGeneration: UInt64 {
        lock.withLock { generation }
    }

    var currentRescanEpoch: UInt64 {
        lock.withLock { rescanEpoch }
    }

    /// Enable or pause scanning (e.g. `scenePhase == .active` vs `.inactive`/`.background`, or
    /// pausing while `PhotosPicker` is open). Pausing bumps the delivery generation and invalidates
    /// any in-flight undelivered result; never restarts after a confirmed completion or `dismiss()`.
    func setActive(_ active: Bool) {
        lock.withLock {
            guard !isDismissed else { return }
            if !active {
                isActive = false
                pendingCompletionGeneration = nil
                generation &+= 1
            } else if !hasCompleted && pendingCompletionGeneration == nil {
                isActive = true
            }
        }
    }

    /// Permanently stop accepting frames and invalidate all pending deliveries (sheet torn down).
    func dismiss() {
        lock.withLock {
            isActive = false
            hasCompleted = true
            isDismissed = true
            pendingCompletionGeneration = nil
            generation &+= 1
        }
    }

    /// Re-arm scanning after the user cancels an in-sheet multi-QR choice and taps "Scan Again".
    func resetForRescan() {
        lock.withLock {
            guard !isDismissed else { return }
            hasCompleted = false
            pendingCompletionGeneration = nil
            isActive = true
            lastHintMessage = nil
            lastHintAt = nil
            generation &+= 1
            rescanEpoch &+= 1
        }
    }

    /// Evaluate all QR string payloads detected in one camera frame.
    /// Returns `nil` when inactive, completed, pending delivery, empty, or debounced.
    func processFrame(
        payloads: [String],
        at uptime: TimeInterval? = nil,
        clockForParser: Date? = nil
    ) -> QrCameraScanDelivery? {
        let startState: (canProceed: Bool, startGen: UInt64) = lock.withLock {
            (isActive && !hasCompleted && !isDismissed && pendingCompletionGeneration == nil, generation)
        }
        guard startState.canProceed else { return nil }

        let batch = P2pQrBatchEvaluator.evaluate(
            payloads: payloads,
            source: .cameraScan,
            now: clockForParser
        )
        let nowUptime = uptime ?? clock()

        return lock.withLock {
            guard isActive,
                  !hasCompleted,
                  !isDismissed,
                  pendingCompletionGeneration == nil,
                  generation == startState.startGen
            else { return nil }
            switch batch {
            case .noCodesFound:
                return nil
            case .single(let parsed):
                isActive = false
                pendingCompletionGeneration = startState.startGen
                return QrCameraScanDelivery(event: .foundSingle(parsed), generation: startState.startGen)
            case .multiple(let candidates):
                isActive = false
                pendingCompletionGeneration = startState.startGen
                return QrCameraScanDelivery(event: .foundMultiple(candidates), generation: startState.startGen)
            case .invalid(let message):
                if lastHintMessage == message,
                   let lastHintAt,
                   nowUptime - lastHintAt < hintDebounceInterval {
                    return nil
                }
                lastHintMessage = message
                lastHintAt = nowUptime
                return QrCameraScanDelivery(event: .hint(message), generation: startState.startGen)
            }
        }
    }

    /// Non-mutating check (e.g. on `sessionQueue` after `stopRunning()`) verifying whether
    /// `delivery` is still valid under the current lifecycle generation.
    func canDeliver(_ delivery: QrCameraScanDelivery) -> Bool {
        lock.withLock {
            guard !isDismissed, delivery.generation == generation else { return false }
            if delivery.requiresCaptureStop {
                return !hasCompleted && pendingCompletionGeneration == delivery.generation
            }
            return isActive && !hasCompleted && pendingCompletionGeneration == nil
        }
    }

    /// Final delivery commit called on `@MainActor` AFTER the UI accepts `delivery` (Codex 3 /
    /// Agy 2 / Claude 2). Atomically commits `hasCompleted = true` for terminal events.
    func confirmDelivery(_ delivery: QrCameraScanDelivery) -> Bool {
        lock.withLock {
            guard !isDismissed, delivery.generation == generation else { return false }
            if delivery.requiresCaptureStop {
                guard !hasCompleted, pendingCompletionGeneration == delivery.generation else { return false }
                pendingCompletionGeneration = nil
                hasCompleted = true
                isActive = false
                return true
            }
            return isActive && !hasCompleted && pendingCompletionGeneration == nil
        }
    }

    /// Commits a terminal delivery that the UI just accepted on `@MainActor`, even if the UI
    /// synchronously paused capture (`setActive(false)`) during its acceptance callback without
    /// triggering a rescan.
    func commitAcceptedDelivery(_ delivery: QrCameraScanDelivery, rescanEpochAtStart: UInt64) {
        lock.withLock {
            guard !isDismissed, delivery.requiresCaptureStop else { return }
            if delivery.generation == generation,
               !hasCompleted,
               pendingCompletionGeneration == delivery.generation {
                pendingCompletionGeneration = nil
                hasCompleted = true
                isActive = false
                return
            }
            if !hasCompleted, rescanEpoch == rescanEpochAtStart {
                pendingCompletionGeneration = nil
                hasCompleted = true
                isActive = false
            }
        }
    }

    /// Releases an in-flight terminal delivery after the UI rejected it (e.g., `PhotosPicker`
    /// opened or `scenePhase` became `.inactive` before `updateUIView` ran). Keeps
    /// `hasCompleted == false` and bumps `generation` so the rejected delivery cannot be committed
    /// late while allowing scanning to resume once `setActive(true)` is called again.
    func rejectDelivery(_ delivery: QrCameraScanDelivery) {
        lock.withLock {
            guard !isDismissed, delivery.generation == generation else { return }
            if delivery.requiresCaptureStop, pendingCompletionGeneration == delivery.generation {
                pendingCompletionGeneration = nil
                isActive = false
                generation &+= 1
            }
        }
    }
}

/// Thread-safe, pure-Foundation lifecycle controller shared across `@MainActor`, `sessionQueue`,
/// and `metadataQueue` inside `QrCameraScannerView.Coordinator` (Agy 1, Agy 2, Codex 2).
/// - Evaluates live `SessionDirective` on `sessionQueue` (never a stale `@MainActor` snapshot).
/// - Tracks `desiredScanning` so transient resign-active -> become-active transitions reconcile cleanly.
/// - Enforces strict stop-capture-before-UI-delivery ordering with generation re-validation at every hop.
final class QrCameraLifecycleCore: @unchecked Sendable {
    struct SessionDirective: Equatable, Sendable {
        let shouldRun: Bool
        let wantTorch: Bool
    }

    let gate: QrCameraScanGate
    private let lock = NSLock()
    private var desiredScanning = false
    private var desiredTorch = false
    private var lifecyclePaused = false
    private var tornDown = false
    private var lastScanGeneration = 0

    init(gate: QrCameraScanGate = QrCameraScanGate()) {
        self.gate = gate
    }

    var isTornDown: Bool {
        lock.withLock { tornDown }
    }

    /// Update desired scanning/torch state from SwiftUI (`updateUIView`).
    func update(isScanning: Bool, torchOn: Bool, scanGeneration: Int) {
        var shouldResetGate = false
        let shouldActivateGate: Bool = lock.withLock {
            guard !tornDown else { return false }
            if scanGeneration != lastScanGeneration {
                lastScanGeneration = scanGeneration
                if isScanning {
                    shouldResetGate = true
                }
            }
            desiredScanning = isScanning
            desiredTorch = torchOn && isScanning
            return desiredScanning && !lifecyclePaused
        }
        if shouldResetGate {
            gate.resetForRescan()
        }
        gate.setActive(shouldActivateGate)
    }

    /// App resigned active or entered background (`willResignActive` / `didEnterBackground`).
    func pauseForLifecycle() {
        lock.withLock {
            lifecyclePaused = true
        }
        gate.setActive(false)
    }

    /// App became active again (`didBecomeActive`): reconciles against `desiredScanning`.
    func resumeFromLifecycle() {
        let shouldActivate: Bool = lock.withLock {
            guard !tornDown else { return false }
            lifecyclePaused = false
            return desiredScanning
        }
        gate.setActive(shouldActivate)
    }

    /// Terminal teardown (`dismantleUIView`): marks torn down immediately and dismisses gate.
    func beginTeardown() {
        lock.withLock {
            tornDown = true
            desiredScanning = false
            desiredTorch = false
        }
        gate.dismiss()
    }

    /// Current live session directive evaluated directly on `sessionQueue` (never a stale snapshot).
    func currentSessionDirective() -> SessionDirective {
        let (canAttemptRun, wantTorch) = lock.withLock {
            (!tornDown && desiredScanning && !lifecyclePaused, desiredTorch)
        }
        let shouldRun = canAttemptRun && gate.isAcceptingFrames
        return SessionDirective(shouldRun: shouldRun, wantTorch: shouldRun && wantTorch)
    }

    /// Evaluates one camera metadata frame and enforces strict stop-before-deliver and
    /// accept-before-commit ordering (Codex 2 / Codex 3 / Agy 2 / Claude 2):
    /// 1. For `.foundSingle` / `.foundMultiple`, executes `scheduleStopAndThen` so capture & torch
    ///    stop FIRST on `sessionQueue`, re-checks `gate.canDeliver(delivery)` after stop, and only
    ///    then dispatches `deliverOnMain`. On `@MainActor`, re-checks `gate.canDeliver(delivery)`,
    ///    invokes `onEvent(delivery.event)`, and marks the scan complete ONLY if `onEvent` returns
    ///    `true`; a rejected delivery (`false`) releases the gate so capture can resume cleanly.
    /// 2. For `.hint`, dispatches `deliverOnMain` and validates `gate.canDeliver(delivery)` before
    ///    invoking `onEvent`.
    func handleFrame(
        payloads: [String],
        at uptime: TimeInterval? = nil,
        clockForParser: Date? = nil,
        scheduleStopAndThen: (@escaping @Sendable () -> Void) -> Void,
        deliverOnMain: @escaping @Sendable (@escaping @MainActor @Sendable () -> Void) -> Void,
        onEvent: @escaping @MainActor @Sendable (QrCameraScanEvent) -> Bool
    ) {
        guard !isTornDown, gate.isAcceptingFrames else { return }
        guard let delivery = gate.processFrame(
            payloads: payloads,
            at: uptime,
            clockForParser: clockForParser
        ) else { return }

        if delivery.requiresCaptureStop {
            scheduleStopAndThen { [weak self] in
                guard let self, !self.isTornDown, self.gate.canDeliver(delivery) else { return }
                deliverOnMain { [weak self] in
                    guard let self, !self.isTornDown, self.gate.canDeliver(delivery) else { return }
                    let rescanEpoch = self.gate.currentRescanEpoch
                    if onEvent(delivery.event) {
                        self.gate.commitAcceptedDelivery(delivery, rescanEpochAtStart: rescanEpoch)
                    } else {
                        self.gate.rejectDelivery(delivery)
                    }
                }
            }
        } else {
            deliverOnMain { [weak self] in
                guard let self, !self.isTornDown, self.gate.canDeliver(delivery) else { return }
                if onEvent(delivery.event) {
                    _ = self.gate.confirmDelivery(delivery)
                }
            }
        }
    }
}
