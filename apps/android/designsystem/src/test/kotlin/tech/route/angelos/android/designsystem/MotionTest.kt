package tech.route.angelos.android.designsystem

import tech.route.angelos.android.designsystem.generated.MonoTokens
import kotlin.math.pow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Design spec §2 on Android: the motion tokens are the core's (generated into [MonoTokens]; their
 * values and the ω ↔ stiffness rounding are tested in `core/tests/design_tokens.rs`).
 */
class MotionTest {
    @Test
    fun springAndBounceAreTheGeneratedCoreValues() {
        val spring = Motion.spring<Float>()
        assertEquals(MonoTokens.SPRING_DAMPING, spring.dampingRatio)
        assertEquals(MonoTokens.SPRING_STIFFNESS, spring.stiffness)
        val bounce = Motion.bounce<Float>()
        assertEquals(MonoTokens.BOUNCE_DAMPING, bounce.dampingRatio)
        assertEquals(MonoTokens.BOUNCE_STIFFNESS, bounce.stiffness)
        // As Motion.kt wrote them by hand before.
        assertEquals(0.88f, spring.dampingRatio)
        assertEquals(750f, spring.stiffness)
        assertEquals(0.62f, bounce.dampingRatio)
        assertEquals(958f, bounce.stiffness)
    }

    @Test
    fun durationsAreTheGeneratedCoreValues() {
        assertEquals(
            listOf(MonoTokens.MICRO_MS, MonoTokens.QUICK_MS, MonoTokens.MOVE_MS, MonoTokens.HERO_MS, MonoTokens.WORD_MS,
                MonoTokens.REDUCED_MS, MonoTokens.BUSY_TURN_MS, MonoTokens.SHIMMER_MS, MonoTokens.PULSE_MS, MonoTokens.STAGGER_MS),
            listOf(Motion.MICRO_MS, Motion.QUICK_MS, Motion.MOVE_MS, Motion.HERO_MS, Motion.WORD_MS, Motion.REDUCED_MS,
                Motion.BUSY_TURN_MS, Motion.SHIMMER_MS, Motion.PULSE_MS, Motion.STAGGER_MS),
        )
        assertTrue(Motion.REDUCED_MS <= 150)
        assertEquals(Motion.QUICK_MS, Motion.smooth<Float>().durationMillis)
        assertEquals(Motion.REDUCED_MS, Motion.reducedFade<Float>().durationMillis)
    }

    @Test
    fun smoothIsAQuarticEaseOut() {
        val easing = Motion.SmoothEasing
        assertEquals(0f, easing.transform(0f), 1e-4f)
        assertEquals(1f, easing.transform(1f), 1e-4f)
        // cubic-bezier(0.25, 1, 0.5, 1) stays within a few percent of 1 − (1 − t)⁴.
        for (i in 1..9) {
            val t = i / 10f
            assertEquals(1 - (1 - t).toDouble().pow(4), easing.transform(t).toDouble(), 0.06)
        }
    }

    @Test
    fun reduceMotionIsAnAnimatorScaleOfZero() {
        assertTrue(Motion.isReduced(0f))
        assertFalse(Motion.isReduced(1f))
        assertFalse(Motion.isReduced(0.5f))
        assertFalse(Motion.isReduced(10f))
    }
}
