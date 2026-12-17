package tech.route.angelos.android.model

import tech.route.angelos.android.core.HeaderPlatform
import tech.route.angelos.android.core.HeaderState
import tech.route.angelos.android.core.HeaderStatusInput
import tech.route.angelos.android.core.chatHeaderStatus

/**
 * The line under a chat's title on a phone (design spec §8). While a turn runs: "Running", the
 * model the composer's model pill shows, then its effort pill's label (iOS's narrow bar leaves the
 * effort out: [includeEffort] false); no model, just "Running". Idle: the gateway connection as
 * the app's connection indicator already words it ([idle]), or nothing. No data the gateway does
 * not already send. Which parts show is the core's (`chatHeaderStatus`); the words are the app's.
 */
object ChatHeaderStatus {
    const val SEPARATOR = " · "

    fun line(
        busy: Boolean,
        model: String?,
        effort: String?,
        includeEffort: Boolean = true,
        running: String = "Running",
        idle: String? = null,
    ): String? {
        val status = chatHeaderStatus(
            HeaderStatusInput(
                busy = busy,
                platform = HeaderPlatform.PHONE,
                model = model,
                effort = effort,
                includeEffort = includeEffort,
                idleConnection = idle,
            ),
        )
        return when (status.state) {
            HeaderState.HIDDEN -> null
            HeaderState.IDLE -> status.connection
            HeaderState.RUNNING -> listOfNotNull(running, status.model, status.effort).joinToString(SEPARATOR)
        }
    }

    /** The connection indicator's words for an idle chat: the gateway's name, and "Paused" while it is. */
    fun idleWords(gatewayName: String?, paused: Boolean, pausedWord: String = "Paused"): String? {
        val name = gatewayName?.takeIf { it.isNotBlank() } ?: return null
        return if (paused) name + SEPARATOR + pausedWord else name
    }
}
