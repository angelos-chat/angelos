package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.SessionEvent
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ReceiveChannel

/** A session scoped to its owning gateway. */
data class SessionRef(
    val gatewayId: String,
    val sessionId: String,
)

/**
 * One callback from the Rust core, as a value that crosses from tokio threads onto the model's
 * dispatcher. Every case names its gateway; session events name their session too.
 */
sealed interface BridgeEvent {
    data class Connection(val gatewayId: String, val status: ConnectionStatus) : BridgeEvent
    data class Session(val ref: SessionRef, val event: SessionEvent) : BridgeEvent
    data class Gateway(val gatewayId: String, val type: String, val payloadJson: String) : BridgeEvent
}

/**
 * [GatewayListener] handed to `HermesClient`. Rust calls it from tokio threads, so it only
 * enqueues into an unbounded [Channel] that [AppModel] drains on its dispatcher, preserving
 * arrival order per session. Callbacks never throw; failures are counted without logging payloads.
 */
class StreamBridge : GatewayListener {
    private val channel = Channel<BridgeEvent>(Channel.UNLIMITED)
    val events: ReceiveChannel<BridgeEvent> = channel

    private val failureCounter = AtomicLong(0)
    val droppedCount: Long get() = failureCounter.get()

    override fun onConnectionState(gatewayId: String, status: ConnectionStatus) {
        enqueue(BridgeEvent.Connection(gatewayId, status))
    }

    override fun onSessionEvent(gatewayId: String, sessionId: String, event: SessionEvent) {
        enqueue(BridgeEvent.Session(SessionRef(gatewayId, sessionId), event))
    }

    override fun onGatewayEvent(gatewayId: String, eventType: String, payloadJson: String) {
        enqueue(BridgeEvent.Gateway(gatewayId, eventType, payloadJson))
    }

    fun close() {
        channel.close()
    }

    private fun enqueue(event: BridgeEvent) {
        try {
            if (!channel.trySend(event).isSuccess) {
                failureCounter.incrementAndGet()
            }
        } catch (_: Throwable) {
            failureCounter.incrementAndGet()
        }
    }
}
