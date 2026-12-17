package tech.route.angelos.android.designsystem

import androidx.compose.ui.geometry.Offset
import tech.route.angelos.android.designsystem.generated.BotMarkCmd
import tech.route.angelos.android.designsystem.generated.BotMarkPaths
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

/**
 * Design spec §3 on Android: the bot mark's paths are the core's (generated into [BotMarkPaths];
 * their geometry is tested in `core/tests/design_bot_mark.rs`). Here: the replay draws exactly
 * those commands, placed in the view.
 */
class BotMarkReplayTest {
    /** Records what a replay asks of its sink. */
    private class Recorder : BotMarkPathSink {
        val calls = mutableListOf<String>()
        override fun moveTo(x: Float, y: Float) { calls += "M $x $y" }
        override fun lineTo(x: Float, y: Float) { calls += "L $x $y" }
        override fun quadraticTo(x1: Float, y1: Float, x: Float, y: Float) { calls += "Q $x1 $y1 $x $y" }
        override fun cubicTo(x1: Float, y1: Float, x2: Float, y2: Float, x: Float, y: Float) {
            calls += "C $x1 $y1 $x2 $y2 $x $y"
        }
        override fun close() { calls += "Z" }
        val kinds: String get() = calls.joinToString("") { it.take(1) }
    }

    private fun replay(path: List<BotMarkCmd>, frame: BotMarkFrame) =
        Recorder().also { replayBotMarkPath(path, frame, it) }

    @Test
    fun replayEmitsOneCallPerCoreCommandPlacedInTheFrame() {
        val frame = BotMarkFrame.fit(60f, 40f)
        assertEquals(Offset(10f, 0f), frame.point(0f, 0f))
        for (path in BotMarkPaths.BALLS.values) {
            assertEquals("M" + "C".repeat(120) + "Z", replay(path, frame).kinds)
        }
        val placed = replay(BotMarkPaths.ball("circle"), BotMarkFrame(10f, 20f, .5f))
        assertEquals("M 35.0 24.5", placed.calls.first())
        assertEquals(8, BotMarkPaths.BALLS.size)
        assertEquals(11, BotMarkPaths.EXPRESSIONS.size)
        assertSame(BotMarkPaths.ball("circle"), BotMarkPaths.ball("unknown"))
    }

    @Test
    fun idleFacesBlinkIndependently() {
        fun eye(seed: Long, reduce: Boolean = false) =
            FaceAnimation().pose("circle", seed, 0, "neutral", false, 3.15, reduce, 48f).eyes.first()
        assertEquals(12, BotMarkPaths.PRESETS.size)
        assertEquals(0f, eye(0).tilt, 0f)
        assertEquals(1.0, eye(0).params.lid, 0.0)
        assertEquals(0.0, eye(7).params.lid, 0.0)
        assertEquals(0.0, eye(0, true).params.lid, 0.0)
        // seed 31 reaches the 6.3 s upper bound (t + 31/97 ≈ 6.2695 > 6.15).
        assertEquals(1.0, FaceAnimation().pose("circle", 31L, 0, "neutral", false, 5.95, false, 48f).eyes.first().params.lid, 0.0)
        assertEquals(0.0, FaceAnimation().pose("circle", 31L, 0, "neutral", false, 5.5, false, 48f).eyes.first().params.lid, 0.0)
    }

    @Test
    fun reduceMotionStopsClockAndStillChangesExpression() {
        assertEquals(false, faceClockActive(true, true))
        assertEquals(false, faceClockActive(false, false))
        assertEquals(true, faceClockActive(true, false))
        val animation = FaceAnimation()
        fun at(t: Double, expression: String) = animation.pose("circle", 0L, 0, expression, true, t, true, 26f)
        assertEquals(at(0.0, "attentive"), at(2.0, "attentive"))
        assertEquals(1.0, at(2.0, "happy").eyes.first().params.arc, 0.0)
        assertEquals(5.5f, at(2.0, "happy").arcWidth)
        val working = FaceAnimation().pose("circle", 0L, 0, "attentive", true, 2.0, false, 48f)
        assertEquals(4.042482f, working.rotation, .00001f)
        assertEquals(1.0, working.eyes.first().params.lid, 0.0)
    }

    @Test
    fun unknownShapeExpressionOrGazeFallsBackWithoutThrowing() {
        val animation = FaceAnimation()
        val pose = animation.pose("unknown-shape", 42L, 99, "unknown-expr", false, 1.0, false, 48f)
        assertEquals(2, pose.eyes.size)
        val negGaze = animation.pose("", 0L, -5, "", true, 2.0, true, 24f)
        assertEquals(2, negGaze.eyes.size)
    }
}
