package tech.route.angelos.android.model

import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.core.UsageInfo
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.update

// What fills a session's context window and what the profile's plan has left (macOS
// `ContextGauge`, `ContextBreakdownView`, `HermesAppModel.swift:2357-2375`).

/** `12.3k`, `200k`, `850`: a token count as the composer's gauge and the breakdown print it. */
fun shortTokens(n: ULong): String =
    if (n >= 1000uL) String.format(Locale.ROOT, "%.1f", n.toDouble() / 1000).removeSuffix(".0") + "k" else n.toString()

/** The composer's chip: tokens in the context, against the window when the gateway reported one. */
data class ContextGauge(val used: ULong, val total: ULong?) {
    /** `null` while the window is unknown: nothing to fill. */
    val fraction: Float?
        get() = total?.takeIf { it > 0uL }?.let { (used.toDouble() / it.toDouble()).coerceAtMost(1.0).toFloat() }

    val nearlyFull: Boolean get() = (fraction ?: 0f) > 0.85f
    val usedText: String get() = shortTokens(used)
    val totalText: String? get() = total?.takeIf { it > 0uL }?.let(::shortTokens)
}

/** `null` until the session reports how many tokens its context holds (the chip then reads just "Context"). */
fun contextGauge(usage: UsageInfo?, info: SessionInfoUpdate): ContextGauge? =
    usage?.contextTokens?.let { ContextGauge(it, usage.contextLength ?: info.contextLength) }

/** One slice of the context bar: its share of the window (or of the counted tokens, when those exceed it). */
data class ContextSegment(val label: String, val color: String, val tokens: ULong, val fraction: Float)

fun ContextBreakdown.segments(): List<ContextSegment> {
    val total = maxOf(contextMax, categories.sumOf { it.tokens }, 1uL).toDouble()
    return categories.map { ContextSegment(it.label, it.color, it.tokens, (it.tokens.toDouble() / total).toFloat()) }
}

/** Whether the profile has plan usage to show (`available == false`: no account, or it could not be read). */
val UsageBars.hasBars: Boolean get() = available && (planBar != null || topupBar != null)

/**
 * Read what fills [ref]'s context window. Never from a connection that is down: the sheet then
 * shows the failure with Retry rather than a spinner that never ends. A reading that began before
 * the context changed is about a context that is gone: it is never shown, and the context is read
 * again (one more read per change, so it ends).
 */
suspend fun ChatController.loadContextBreakdown(ref: SessionRef) {
    val session = sessions.value[ref] ?: return
    if (!isConnected(ref.gatewayId)) {
        _contextBreakdowns.update { it + (ref to LoadState.Failed(HermesException.NotConnected().chatMessage())) }
        return
    }
    while (true) {
        val epoch = contextEpoch
        _contextBreakdowns.update { it + (ref to LoadState.Loading) }
        val result: LoadState<ContextBreakdown> = try {
            LoadState.Loaded(client.contextBreakdown(ref.gatewayId, ref.sessionId, session.profile))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            LoadState.Failed(e.chatMessage())
        }
        if (sessions.value[ref] !== session) return
        if (epoch == contextEpoch) {
            _contextBreakdowns.update { it + (ref to result) }
            return
        }
    }
}

fun ChatController.launchLoadContextBreakdown(ref: SessionRef): Job = onModel { loadContextBreakdown(ref) }

/** Read [scope]'s plan and top-up usage. */
suspend fun ChatController.loadUsage(scope: ProfileScope) {
    if (!isConnected(scope.gatewayId)) {
        _usage.update { it + (scope to LoadState.Failed(HermesException.NotConnected().chatMessage())) }
        return
    }
    _usage.update { it + (scope to LoadState.Loading) }
    val result: LoadState<UsageBars> = try {
        LoadState.Loaded(client.usageBars(scope.gatewayId, scope.profile))
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        LoadState.Failed(e.chatMessage())
    }
    _usage.update { it + (scope to result) }
}

fun ChatController.launchLoadUsage(scope: ProfileScope): Job = onModel { loadUsage(scope) }

/** The session's context changed (compressed, undone, rewound, branched): the next look reads it again. */
internal fun ChatController.invalidateContext(ref: SessionRef) {
    contextEpoch++
    _contextBreakdowns.update { it - ref }
}
