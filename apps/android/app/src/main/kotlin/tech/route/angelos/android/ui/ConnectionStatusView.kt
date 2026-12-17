package tech.route.angelos.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.model.ConnectionBanner
import tech.route.angelos.android.model.ConnectionDisplay
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.ConnectionTiming
import kotlinx.coroutines.delay

@Composable
fun ConnectionState.dotColor(): Color = when (this) {
    is ConnectionState.Connected -> MaterialTheme.colorScheme.primary
    is ConnectionState.Connecting,
    is ConnectionState.Reconnecting -> MaterialTheme.colorScheme.tertiary
    is ConnectionState.Failed -> MaterialTheme.colorScheme.error
    is ConnectionState.Disconnected -> MaterialTheme.colorScheme.outline
}

fun ConnectionState.label(): String = when (this) {
    is ConnectionState.Disconnected -> "Disconnected"
    is ConnectionState.Connecting -> "Connecting…"
    is ConnectionState.Connected -> "Connected"
    is ConnectionState.Reconnecting -> when {
        !message.isNullOrBlank() -> "Reconnecting: $message"
        attempt > 0 -> "Reconnecting (attempt $attempt)…"
        else -> "Reconnecting…"
    }
    is ConnectionState.Failed -> "Failed: $message"
}

@Composable
internal fun ConnectionState.displayLabel(paused: Boolean, signedOutPassword: Boolean = false): String = when {
    paused -> stringResource(R.string.gateway_status_paused)
    signedOutPassword && this is ConnectionState.Disconnected -> stringResource(R.string.gateway_status_signed_out)
    signedOutPassword && this is ConnectionState.Failed -> message
    else -> label()
}

internal fun Modifier.dimIfPaused(paused: Boolean): Modifier =
    if (paused) alpha(0.65f) else this

@Composable
fun StatusDot(state: ConnectionState, modifier: Modifier = Modifier, paused: Boolean = false) {
    Box(
        modifier = modifier
            .size(10.dp)
            .clip(CircleShape)
            .background(
                if (paused) MaterialTheme.colorScheme.outline.copy(alpha = 0.65f)
                else state.dotColor(),
            ),
    )
}

@Composable
fun GatewayStatusPill(
    name: String,
    state: ConnectionState,
    modifier: Modifier = Modifier,
    paused: Boolean = false,
) {
    Row(
        modifier = modifier.dimIfPaused(paused),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        StatusDot(state, paused = paused)
        Text(
            text = name,
            style = MaterialTheme.typography.labelMedium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (paused) {
            Text(
                text = stringResource(R.string.gateway_status_paused),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
internal fun rememberConnectionBanner(
    state: ConnectionState,
    isOnline: Boolean,
    timing: ConnectionTiming?,
    nowMs: () -> Long = { System.currentTimeMillis() },
    transportHint: ConnectionBanner.TransportHint? = null,
    waitingForReconnect: Boolean = false,
    paused: Boolean = false,
    localNetworkMissing: Boolean = false,
    signedOutPassword: Boolean = false,
): ConnectionBanner {
    val effectiveState = if (state == ConnectionState.Connected && waitingForReconnect) {
        ConnectionState.Reconnecting(0, null)
    } else {
        state
    }
    var activePhaseStartMs by remember { mutableLongStateOf(0L) }
    val inPhase = !paused && (effectiveState == ConnectionState.Connecting || effectiveState is ConnectionState.Reconnecting)
    if (inPhase) {
        val candidate = timing?.startedAtMs ?: nowMs()
        if (activePhaseStartMs == 0L) {
            activePhaseStartMs = candidate
        } else if (timing != null && timing.startedAtMs < activePhaseStartMs) {
            activePhaseStartMs = timing.startedAtMs
        }
    } else {
        activePhaseStartMs = 0L
    }
    val startedAtMs = activePhaseStartMs
    var tickNowMs by remember(inPhase, startedAtMs) { mutableLongStateOf(nowMs()) }
    val elapsedMs = if (inPhase && startedAtMs > 0L) (tickNowMs - startedAtMs).coerceAtLeast(0L) else 0L
    val banner = ConnectionDisplay.resolve(
        state = effectiveState,
        isOnline = isOnline,
        elapsedMs = elapsedMs,
        delayMs = timing?.delayMs,
        transportHint = transportHint,
        paused = paused,
        localNetworkMissing = localNetworkMissing,
        signedOutPassword = signedOutPassword,
    )
    val nextWaitMs = ConnectionDisplay.nextThresholdDelayMs(effectiveState, isOnline, elapsedMs, paused = paused)
    LaunchedEffect(effectiveState, isOnline, startedAtMs, nextWaitMs, paused) {
        if (nextWaitMs != null && nextWaitMs > 0L) {
            delay(nextWaitMs)
            tickNowMs = nowMs()
        }
    }
    return banner
}

@Composable
internal fun escalatedTitle(banner: ConnectionBanner.Escalated): String = when {
    banner.isConnecting -> stringResource(R.string.chat_connecting)
    banner.attempt > 0 -> stringResource(R.string.chat_reconnecting_attempt, banner.attempt)
    else -> stringResource(R.string.chat_reconnecting)
}

@Composable
internal fun escalatedDetail(banner: ConnectionBanner.Escalated): String? {
    val reasonText = banner.reason ?: when (banner.transportHint) {
        ConnectionBanner.TransportHint.P2p -> stringResource(R.string.chat_connecting_p2p)
        ConnectionBanner.TransportHint.Ssh -> stringResource(R.string.chat_connecting_ssh)
        null -> null
    }
    val delayText = banner.delaySeconds?.let { stringResource(R.string.chat_reconnecting_delay, it) }
    return listOfNotNull(reasonText, delayText).takeIf { it.isNotEmpty() }?.joinToString(" · ")
}
