package tech.route.angelos.android.ui

import android.content.Context
import android.text.format.DateUtils

/**
 * Gateway times are Unix seconds. One before 2001-09-09 (10⁹ s) is not a real chat or message time
 * but a missing one (0, or a placeholder a gateway or fixture sent), and one from year 2286 on is
 * milliseconds sent as seconds: either would read as "January 1, 1970" or a far-off year.
 */
private const val EARLIEST_SECONDS = 1_000_000_000.0
private const val LATEST_SECONDS = 10_000_000_000.0

/** Milliseconds for a gateway time in Unix seconds; `null` when it is missing or not a real time. */
internal fun timestampMillis(seconds: Double?): Long? =
    seconds?.takeIf { it.isFinite() && it >= EARLIEST_SECONDS && it < LATEST_SECONDS }?.let { (it * 1_000).toLong() }

internal fun timestampMillis(seconds: ULong?): Long? = seconds?.let { timestampMillis(it.toDouble()) }

/** "5 min. ago", "Yesterday", "Nov 3": when a chat last changed, else when it started; `null` with neither. */
internal fun relativeSessionTime(
    updatedAt: ULong?,
    startedAt: ULong?,
    nowMillis: Long = System.currentTimeMillis(),
): CharSequence? = (timestampMillis(updatedAt) ?: timestampMillis(startedAt))?.let {
    DateUtils.getRelativeTimeSpanString(it, nowMillis, DateUtils.MINUTE_IN_MILLIS, DateUtils.FORMAT_ABBREV_RELATIVE)
}

/** As [relativeSessionTime], for a time in fractional seconds (a group room's). */
internal fun relativeTime(seconds: Double?, nowMillis: Long = System.currentTimeMillis()): CharSequence? =
    timestampMillis(seconds)?.let {
        DateUtils.getRelativeTimeSpanString(it, nowMillis, DateUtils.MINUTE_IN_MILLIS, DateUtils.FORMAT_ABBREV_RELATIVE)
    }

/** "9:41 AM": when a message was sent; `null` without a real time. */
internal fun messageTime(context: Context, seconds: Double?): String? =
    timestampMillis(seconds)?.let { DateUtils.formatDateTime(context, it, DateUtils.FORMAT_SHOW_TIME) }
