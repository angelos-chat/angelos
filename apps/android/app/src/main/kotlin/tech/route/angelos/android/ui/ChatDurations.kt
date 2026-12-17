package tech.route.angelos.android.ui

import android.content.res.Resources
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.DurationForm
import tech.route.angelos.android.core.DurationParts
import tech.route.angelos.android.core.DurationStyle
import tech.route.angelos.android.core.formatDuration
import kotlinx.coroutines.delay

// One duration format for every time a chat shows (core rule R1): the core splits the seconds,
// the app writes the units in the reader's language ("4.2s", "1m 05s", "1h 02m"; "2.4 ث").

/** [parts] in the reader's words. */
internal fun durationText(resources: Resources, parts: DurationParts): String = when (parts.form) {
    DurationForm.SECONDS -> parts.tenths?.let { tenths ->
        // Already rounded down by the core: one decimal shows it as it is.
        resources.getString(R.string.chat_duration_tenths, parts.seconds.toDouble() + tenths.toDouble() / 10)
    } ?: resources.getString(R.string.chat_duration_seconds, parts.seconds.toInt())
    DurationForm.MINUTES -> resources.getString(R.string.chat_duration_minutes, parts.minutes.toInt(), parts.seconds.toInt())
    DurationForm.HOURS -> resources.getString(R.string.chat_duration_hours, parts.hours.toLong(), parts.minutes.toInt())
    DurationForm.UNDER_TENTH -> resources.getString(R.string.chat_duration_under_tenth)
}

internal fun durationText(resources: Resources, seconds: Double, style: DurationStyle): String =
    durationText(resources, formatDuration(seconds, style))

/** A finished time ("Thought for 2.8s", a call's "0.8s", a run's total). */
@Composable
internal fun finishedDuration(seconds: Double): String {
    val resources = LocalContext.current.resources
    return remember(seconds, resources) { durationText(resources, seconds, DurationStyle.FINISHED) }
}

/**
 * The time since [sinceMs] in [style], ticking while the screen is started (ten times a second
 * for tenths, once a second for whole seconds): nothing runs with the app in the background.
 * Tabular figures, so the row does not jitter.
 */
@Composable
internal fun LiveDuration(
    sinceMs: Long,
    style: DurationStyle,
    color: Color,
    modifier: Modifier = Modifier,
    textStyle: TextStyle = LocalTextStyle.current,
) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val tick = if (style == DurationStyle.WHOLE) 1_000L else 100L
    val now by produceState(System.currentTimeMillis(), sinceMs, lifecycle, tick) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                value = System.currentTimeMillis()
                delay(tick - value % tick)
            }
        }
    }
    val resources = LocalContext.current.resources
    Text(
        durationText(resources, (now - sinceMs).coerceAtLeast(0) / 1000.0, style),
        modifier,
        style = textStyle.copy(fontFeatureSettings = "tnum"),
        color = color,
        maxLines = 1,
    )
}
