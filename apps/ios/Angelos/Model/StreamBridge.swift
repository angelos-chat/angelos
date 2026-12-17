import Foundation
import HermesCore

/// One callback from the Rust core, as a value that can cross into the main actor. Every case
/// names its gateway; session events name their session too.
enum BridgeEvent: Sendable, Equatable {
    case connection(gatewayId: String, status: ConnectionStatus)
    case session(SessionRef, SessionEvent)
    /// Session-less gateway events (`sessions.changed`, `skin.changed`, …).
    case gateway(gatewayId: String, type: String, payloadJson: String)
}

/// `GatewayListener` handed to `HermesClient`. Rust calls it from its background tasks, so it
/// only enqueues; `events` is drained on the main actor by `HermesAppModel`. A single ordered
/// stream (rather than one `Task` per callback) keeps each session's tokens in arrival order.
///
/// Rapid `messageDelta` and streaming `reasoning` chunks for the same session are coalesced
/// over a ~16 ms (~60 Hz) window before crossing to the main actor, and flushed immediately
/// whenever any non-delta event arrives for that session so strict ordering is preserved.
final class StreamBridge: GatewayListener, @unchecked Sendable {
    let events: AsyncStream<BridgeEvent>
    private let continuation: AsyncStream<BridgeEvent>.Continuation
    private let lock = NSLock()
    private let flushQueue = DispatchQueue(label: "hermes.stream-bridge.flush", qos: .userInitiated)
    private let coalesceInterval: DispatchTimeInterval = .milliseconds(16)

    private enum PendingChunk {
        case delta(String)
        case reasoning(channel: String, text: String)
    }

    private var pending: [SessionRef: PendingChunk] = [:]
    private var flushOrder: [SessionRef] = []
    private var flushScheduled = false
    private var finished = false

    init() {
        (events, continuation) = AsyncStream.makeStream(of: BridgeEvent.self, bufferingPolicy: .unbounded)
    }

    func finish() {
        lock.lock()
        flushAllLocked()
        finished = true
        lock.unlock()
        continuation.finish()
    }

    func onConnectionState(gatewayId: String, status: ConnectionStatus) {
        lock.lock()
        let isFinished = finished
        lock.unlock()
        guard !isFinished else { return }
        continuation.yield(.connection(gatewayId: gatewayId, status: status))
    }

    func onSessionEvent(gatewayId: String, sessionId: String, event: SessionEvent) {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        lock.lock()
        defer { lock.unlock() }
        guard !finished else { return }

        switch event {
        case .messageDelta(let text):
            if case .delta(var existing) = pending[ref] {
                existing += text
                pending[ref] = .delta(existing)
            } else {
                flushLocked(ref)
                pending[ref] = .delta(text)
                flushOrder.append(ref)
            }
            scheduleFlushLocked()

        case .reasoning(let channel, let text) where channel != "available":
            if case .reasoning(let existingChannel, var existingText) = pending[ref],
               existingChannel == channel {
                existingText += text
                pending[ref] = .reasoning(channel: channel, text: existingText)
            } else {
                flushLocked(ref)
                pending[ref] = .reasoning(channel: channel, text: text)
                flushOrder.append(ref)
            }
            scheduleFlushLocked()

        default:
            flushLocked(ref)
            continuation.yield(.session(ref, event))
        }
    }

    func onGatewayEvent(gatewayId: String, eventType: String, payloadJson: String) {
        lock.lock()
        let isFinished = finished
        lock.unlock()
        guard !isFinished else { return }
        continuation.yield(.gateway(gatewayId: gatewayId, type: eventType, payloadJson: payloadJson))
    }

    private func scheduleFlushLocked() {
        guard !flushScheduled else { return }
        flushScheduled = true
        flushQueue.asyncAfter(deadline: .now() + coalesceInterval) { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.flushScheduled = false
            self.flushAllLocked()
            self.lock.unlock()
        }
    }

    private func flushLocked(_ ref: SessionRef) {
        guard let chunk = pending.removeValue(forKey: ref) else { return }
        if let idx = flushOrder.firstIndex(of: ref) {
            flushOrder.remove(at: idx)
        }
        yieldChunkLocked(ref: ref, chunk: chunk)
    }

    private func flushAllLocked() {
        guard !flushOrder.isEmpty else { return }
        let refs = flushOrder
        flushOrder.removeAll(keepingCapacity: true)
        for ref in refs {
            if let chunk = pending.removeValue(forKey: ref) {
                yieldChunkLocked(ref: ref, chunk: chunk)
            }
        }
    }

    private func yieldChunkLocked(ref: SessionRef, chunk: PendingChunk) {
        switch chunk {
        case .delta(let text):
            continuation.yield(.session(ref, .messageDelta(text: text)))
        case .reasoning(let channel, let text):
            continuation.yield(.session(ref, .reasoning(channel: channel, text: text)))
        }
    }
}
