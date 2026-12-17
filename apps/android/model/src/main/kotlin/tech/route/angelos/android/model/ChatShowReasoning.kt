package tech.route.angelos.android.model

import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.update

// A chat's own "Show reasoning" (core rule R14): the session's `show_reasoning` flag, read and set
// with `config.get` / `config.set` and the chat's session, never the global `display.show_reasoning`.

/** Reads whether [session] streams its reasoning; the chat's menu shows the answer as its toggle. */
fun ChatController.loadShowReasoning(session: ChatSession): Job = onModel {
    val ref = session.ref
    if (sessions.value[ref] !== session || !isConnected(ref.gatewayId)) return@onModel
    val shown = try {
        client.sessionShowReasoning(ref.gatewayId, ref.sessionId, session.profile)
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        return@onModel
    }
    _showReasoning.update { it + (ref to shown) }
}

/**
 * Shows or hides [session]'s reasoning. The toggle moves at once and goes back, with the gateway's
 * error, if the gateway refuses.
 */
fun ChatController.setShowReasoning(session: ChatSession, shown: Boolean): Job = onModel {
    val ref = session.ref
    if (sessions.value[ref] !== session || !isConnected(ref.gatewayId)) return@onModel
    val before = _showReasoning.value[ref]
    _showReasoning.update { it + (ref to shown) }
    try {
        val now = client.setSessionShowReasoning(ref.gatewayId, ref.sessionId, session.profile, shown)
        _showReasoning.update { it + (ref to now) }
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        _showReasoning.update { if (before == null) it - ref else it + (ref to before) }
        _lastError.value = e.chatMessage()
    }
}
