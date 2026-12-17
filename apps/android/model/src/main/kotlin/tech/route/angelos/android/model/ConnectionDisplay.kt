package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig

/** Timing metadata tracked per gateway across a Connecting/Reconnecting phase. */
data class ConnectionTiming(
    val startedAtMs: Long,
    val delayMs: Long? = null,
)

/**
 * Debounced display state for a gateway's connection chrome (chat screen and chat list):
 * - 0–1.5s of Connecting/Reconnecting (attempt < 2) while online -> [Hidden] (no flicker)
 * - 1.5s–5s (attempt < 2) -> [Quiet]
 * - >= 5s or attempt >= 2 -> [Escalated] with optional reason and retry delay
 * - OS reports no network (while not Connected) -> [Offline]
 * - [ConnectionState.Disconnected] -> [Disconnected] (Connect, never a spinner)
 * - [ConnectionState.Failed] -> [Failed] with the gateway failure message, and whether the app
 *   lacks local network access the gateway may need (then the reason shown is that, with "Allow")
 */
sealed interface ConnectionBanner {
    data object Hidden : ConnectionBanner
    data object Paused : ConnectionBanner
    data object Offline : ConnectionBanner
    data class Quiet(val isConnecting: Boolean) : ConnectionBanner
    data class Escalated(
        val isConnecting: Boolean,
        val attempt: Int,
        val reason: String?,
        val delaySeconds: Int?,
        val transportHint: TransportHint? = null,
    ) : ConnectionBanner

    data object Disconnected : ConnectionBanner
    data object SignedOut : ConnectionBanner
    data class Failed(val message: String, val needsLocalNetwork: Boolean = false, val needsSignIn: Boolean = false) : ConnectionBanner

    enum class TransportHint { Ssh, P2p }
}

object ConnectionDisplay {
    const val QUIET_DELAY_MS: Long = 1_500L
    const val ESCALATION_DELAY_MS: Long = 5_000L

    fun resolve(
        state: ConnectionState,
        isOnline: Boolean,
        elapsedMs: Long,
        delayMs: Long? = null,
        isRunning: Boolean = false,
        transportHint: ConnectionBanner.TransportHint? = null,
        paused: Boolean = false,
        /** Local network access is not granted and this gateway may need it (an app-side check). */
        localNetworkMissing: Boolean = false,
        /** Signed-out password gateway (D8): Failed/Disconnected prompt Sign in instead of Retry. */
        signedOutPassword: Boolean = false,
    ): ConnectionBanner {
        if (paused) return ConnectionBanner.Paused
        if (state == ConnectionState.Connected) return ConnectionBanner.Hidden
        if (!isOnline) return ConnectionBanner.Offline
        return when (state) {
            ConnectionState.Connected -> ConnectionBanner.Hidden
            ConnectionState.Disconnected -> if (signedOutPassword) ConnectionBanner.SignedOut else ConnectionBanner.Disconnected
            is ConnectionState.Failed -> ConnectionBanner.Failed(state.message, localNetworkMissing && !signedOutPassword, signedOutPassword)
            ConnectionState.Connecting -> when {
                elapsedMs >= ESCALATION_DELAY_MS -> ConnectionBanner.Escalated(
                    isConnecting = true,
                    attempt = 0,
                    reason = null,
                    delaySeconds = null,
                    transportHint = transportHint,
                )
                elapsedMs >= QUIET_DELAY_MS -> ConnectionBanner.Quiet(isConnecting = true)
                else -> ConnectionBanner.Hidden
            }
            is ConnectionState.Reconnecting -> {
                val reason = state.message?.trim()?.takeIf { it.isNotEmpty() }
                val delaySeconds = delayMs?.takeIf { it > 0L }?.let { ((it + 999L) / 1000L).toInt() }
                when {
                    elapsedMs >= ESCALATION_DELAY_MS || state.attempt >= 2 -> ConnectionBanner.Escalated(
                        isConnecting = false,
                        attempt = state.attempt,
                        reason = reason,
                        delaySeconds = delaySeconds,
                        transportHint = transportHint,
                    )
                    elapsedMs >= QUIET_DELAY_MS -> ConnectionBanner.Quiet(isConnecting = false)
                    else -> ConnectionBanner.Hidden
                }
            }
        }
    }

    /** Milliseconds until [resolve] can advance to the next tier, or `null` if already settled. */
    fun nextThresholdDelayMs(
        state: ConnectionState,
        isOnline: Boolean,
        elapsedMs: Long,
        paused: Boolean = false,
    ): Long? {
        if (paused || !isOnline) return null
        return when (state) {
            ConnectionState.Connecting -> when {
                elapsedMs < QUIET_DELAY_MS -> QUIET_DELAY_MS - elapsedMs
                elapsedMs < ESCALATION_DELAY_MS -> ESCALATION_DELAY_MS - elapsedMs
                else -> null
            }
            is ConnectionState.Reconnecting -> when {
                state.attempt >= 2 -> null
                elapsedMs < QUIET_DELAY_MS -> QUIET_DELAY_MS - elapsedMs
                elapsedMs < ESCALATION_DELAY_MS -> ESCALATION_DELAY_MS - elapsedMs
                else -> null
            }
            else -> null
        }
    }
}

fun GatewayConfig.transportHint(): ConnectionBanner.TransportHint? = when {
    isSsh -> ConnectionBanner.TransportHint.Ssh
    isP2p -> ConnectionBanner.TransportHint.P2p
    else -> null
}
