package tech.route.angelos.android.model

import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.ContextCategory
import tech.route.angelos.android.core.UsageBar
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.core.UsageInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatContextUsageTest {
    private fun usage(used: ULong?, length: ULong? = null) = UsageInfo(null, null, null, null, used, length, null)

    @Test
    fun tokenCountsReadAsTheMacGaugeDoesWithoutATrailingZero() {
        assertEquals("0", shortTokens(0uL))
        assertEquals("850", shortTokens(850uL))
        assertEquals("1k", shortTokens(1_000uL))
        assertEquals("12.3k", shortTokens(12_300uL))
        assertEquals("200k", shortTokens(200_000uL))
        assertEquals("1000k", shortTokens(1_000_000uL))
    }

    @Test
    fun theGaugeNeedsTheTokensInTheContextAndTakesTheWindowFromUsageOrTheModelInfo() {
        val info = emptySessionInfo
        assertNull(contextGauge(null, info))
        assertNull(contextGauge(usage(null, 200_000uL), info))
        assertEquals(ContextGauge(12_300uL, 200_000uL), contextGauge(usage(12_300uL, 200_000uL), info))
        assertEquals(ContextGauge(12_300uL, 128_000uL), contextGauge(usage(12_300uL), info.copy(contextLength = 128_000uL)))
        assertEquals(ContextGauge(12_300uL, null), contextGauge(usage(12_300uL), info))
    }

    @Test
    fun aGaugeKnowsItsFractionOnlyWhenTheWindowIsKnownAndWarnsNearlyFull() {
        assertNull(ContextGauge(500uL, null).fraction)
        assertNull(ContextGauge(500uL, 0uL).fraction)
        assertNull(ContextGauge(500uL, 0uL).totalText)
        assertEquals("200k", ContextGauge(500uL, 200_000uL).totalText)
        assertEquals(0.5f, ContextGauge(100_000uL, 200_000uL).fraction)
        assertEquals(1f, ContextGauge(250_000uL, 200_000uL).fraction)
        assertFalse(ContextGauge(170_000uL, 200_000uL).nearlyFull)
        assertTrue(ContextGauge(180_000uL, 200_000uL).nearlyFull)
        assertFalse(ContextGauge(180_000uL, null).nearlyFull)
    }

    @Test
    fun theBarSplitsTheWindowByCategoryAndNeverOverflowsWhenTheCountExceedsIt() {
        fun breakdown(max: ULong, vararg tokens: ULong) = ContextBreakdown(
            tokens.mapIndexed { i, t -> ContextCategory("c$i", "Category $i", "#00000$i", t) },
            tokens.sum(), max, 0u, 0uL, false, "provider", "model", emptyList(),
        )
        assertEquals(listOf(0.25f, 0.5f), breakdown(1000uL, 250uL, 500uL).segments().map { it.fraction })
        assertEquals(listOf(0.25f, 0.75f), breakdown(0uL, 250uL, 750uL).segments().map { it.fraction })
        assertEquals(listOf(0.5f, 0.5f), breakdown(100uL, 500uL, 500uL).segments().map { it.fraction })
        assertEquals(emptyList<ContextSegment>(), breakdown(1000uL).segments())
    }

    @Test
    fun planUsageShowsOnlyWhenAvailableWithABar() {
        val bar = UsageBar("plan", "$12", "$20", "$8", 40L, 0.4)
        val shown = UsageBars(true, null, "Pro", "Dec 1", "$20", bar, null)
        assertTrue(shown.hasBars)
        assertTrue(shown.copy(planBar = null, topupBar = bar.copy(kind = "topup")).hasBars)
        assertFalse(shown.copy(available = false).hasBars)
        assertFalse(shown.copy(planBar = null).hasBars)
    }
}
