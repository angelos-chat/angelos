package tech.route.angelos.android.ui

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Chat and message times: a missing or placeholder time shows nothing, never "January 1, 1970". */
@RunWith(RobolectricTestRunner::class)
class ChatDatesTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()
    private val now = 1_764_000_000_000L // 2025-11-24
    private val recent = 1_763_990_000uL // under three hours before [now]

    @Test
    fun onlyARealTimeConvertsToMilliseconds() {
        assertNull(timestampMillis(null as Double?))
        assertNull(timestampMillis(0.0))
        assertNull(timestampMillis(1.0))
        assertNull(timestampMillis(-5.0))
        assertNull(timestampMillis(Double.NaN))
        assertNull(timestampMillis(999_999_999.0))
        // Milliseconds sent as seconds would be thousands of years away.
        assertNull(timestampMillis(1_764_000_000_000.0))
        assertNull(timestampMillis(0uL))
        assertEquals(1_764_000_000_500L, timestampMillis(1_764_000_000.5))
        assertEquals(1_764_000_000_000L, timestampMillis(1_764_000_000uL))
    }

    @Test
    fun aChatWithoutARealTimeShowsNoDate() {
        assertNull(relativeSessionTime(null, null, now))
        assertNull(relativeSessionTime(0uL, 0uL, now))
        assertNull(relativeSessionTime(1uL, null, now))
        // A zero update time falls back to when the chat started.
        val started = relativeSessionTime(0uL, recent, now)
        assertNotNull(started)
        assertEquals(relativeSessionTime(recent, null, now).toString(), started.toString())
        assertFalse(started.toString().contains("1970"))
        assertNull(relativeTime(0.0, now))
        assertNotNull(relativeTime(recent.toDouble(), now))
    }

    @Test
    fun aMessageWithoutARealTimeShowsNoTime() {
        assertNull(messageTime(context, null))
        assertNull(messageTime(context, 0.0))
        assertNotNull(messageTime(context, recent.toDouble()))
    }
}
