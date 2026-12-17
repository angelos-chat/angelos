package tech.route.angelos.android.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** Design spec §8: every phone vector, the same in each app's tests. */
class ChatHeaderStatusTest {
    @Test
    fun aRunningTurnShowsTheModelAndEffortTheComposerPillsShow() {
        assertEquals("Running · opus · high", ChatHeaderStatus.line(busy = true, model = "opus", effort = "high", includeEffort = true))
        assertEquals("Running · opus", ChatHeaderStatus.line(busy = true, model = "opus", effort = null))
        assertEquals("Running", ChatHeaderStatus.line(busy = true, model = null, effort = null))
        assertEquals("Running · opus", ChatHeaderStatus.line(busy = true, model = "opus", effort = "high", includeEffort = false))
    }

    @Test
    fun withoutAModelItIsJustRunningAndBlanksCountAsNothing() {
        assertEquals("Running", ChatHeaderStatus.line(busy = true, model = null, effort = "high"))
        assertEquals("Running", ChatHeaderStatus.line(busy = true, model = "  ", effort = "high"))
        assertEquals("Running · opus", ChatHeaderStatus.line(busy = true, model = "opus", effort = ""))
        // The app's own word for it, in the reader's language.
        assertEquals("يعمل · opus", ChatHeaderStatus.line(busy = true, model = "opus", effort = null, running = "يعمل"))
        // The parts are shown trimmed (the core's rule, shared with iOS).
        assertEquals("Running · opus · high", ChatHeaderStatus.line(busy = true, model = " opus ", effort = "high\n"))
    }

    @Test
    fun idleShowsTheConnectionIndicatorsWordsOrNothing() {
        assertNull(ChatHeaderStatus.line(busy = false, model = "opus", effort = "high"))
        assertEquals("casa", ChatHeaderStatus.line(busy = false, model = "opus", effort = "high", idle = "casa"))
        assertNull(ChatHeaderStatus.line(busy = false, model = null, effort = null, idle = " "))
        assertEquals("casa", ChatHeaderStatus.idleWords("casa", paused = false))
        assertEquals("casa · Paused", ChatHeaderStatus.idleWords("casa", paused = true))
        assertNull(ChatHeaderStatus.idleWords(null, paused = true))
        assertNull(ChatHeaderStatus.idleWords("", paused = false))
    }

}
