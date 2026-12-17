package tech.route.angelos.android.designsystem

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import tech.route.angelos.android.designsystem.generated.BotMarkCmd
import tech.route.angelos.android.designsystem.generated.BotMarkPaths
import tech.route.angelos.android.designsystem.generated.FaceEye
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.floor
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.sin

/**
 * Where a replayed bot-mark path goes: a Compose [Path] when drawing ([addBotMarkPath]), a
 * recorder in tests.
 */
interface BotMarkPathSink {
    fun moveTo(x: Float, y: Float)
    fun lineTo(x: Float, y: Float)
    fun quadraticTo(x1: Float, y1: Float, x: Float, y: Float)
    fun cubicTo(x1: Float, y1: Float, x2: Float, y2: Float, x: Float, y: Float)
    fun close()
}

/** The mark's 100 × 100 box in a view: the largest centred square, [scale] px per unit. */
data class BotMarkFrame(val x: Float, val y: Float, val scale: Float) {
    /** A point of the box, in the view. */
    fun point(x: Float, y: Float): Offset = Offset(this.x + x * scale, this.y + y * scale)

    companion object {
        fun fit(width: Float, height: Float): BotMarkFrame {
            val side = minOf(width, height).coerceAtLeast(0f)
            return BotMarkFrame((width - side) / 2f, (height - side) / 2f, side / 100f)
        }
    }
}

/**
 * Replays [path], one of the core's [BotMarkPaths] tables, into [sink], placed in [frame]: one
 * command in, one call out.
 */
fun replayBotMarkPath(path: List<BotMarkCmd>, frame: BotMarkFrame, sink: BotMarkPathSink) {
    fun x(v: Float) = frame.x + v * frame.scale
    fun y(v: Float) = frame.y + v * frame.scale
    for (command in path) {
        when (command) {
            is BotMarkCmd.Move -> sink.moveTo(x(command.x), y(command.y))
            is BotMarkCmd.Line -> sink.lineTo(x(command.x), y(command.y))
            is BotMarkCmd.Quad -> sink.quadraticTo(x(command.x1), y(command.y1), x(command.x), y(command.y))
            is BotMarkCmd.Cubic -> sink.cubicTo(
                x(command.x1), y(command.y1), x(command.x2), y(command.y2), x(command.x), y(command.y),
            )
            BotMarkCmd.Close -> sink.close()
        }
    }
}

/** Adds [path] to this Compose path, placed in [frame]. */
fun Path.addBotMarkPath(path: List<BotMarkCmd>, frame: BotMarkFrame): Path {
    val target = this
    replayBotMarkPath(
        path,
        frame,
        object : BotMarkPathSink {
            override fun moveTo(x: Float, y: Float) = target.moveTo(x, y)
            override fun lineTo(x: Float, y: Float) = target.lineTo(x, y)
            override fun quadraticTo(x1: Float, y1: Float, x: Float, y: Float) = target.quadraticTo(x1, y1, x, y)
            override fun cubicTo(x1: Float, y1: Float, x2: Float, y2: Float, x: Float, y: Float) =
                target.cubicTo(x1, y1, x2, y2, x, y)
            override fun close() = target.close()
        },
    )
    return this
}

fun faceClockActive(visible: Boolean, reduceMotion: Boolean) = visible && !reduceMotion

/** Snapshot for a Canvas. The outer rotation also applies to an uploaded picture. */
data class FacePose(
    val sx: Float, val sy: Float, val oy: Float, val roll: Float, val rotation: Float,
    val eyes: List<PosedEye>, val arcWidth: Float,
) {
    fun project(x: Double, y: Double): Offset {
        val r = Math.toRadians(roll.toDouble())
        val dx = x - 50
        val dy = y - oy
        return Offset(
            (50 + (dx * cos(r) - dy * sin(r)) * sx).toFloat(),
            (oy + (dx * sin(r) + dy * cos(r)) * sy).toFloat(),
        )
    }
}

data class PosedEye(val center: Offset, val tilt: Float, val params: FaceEye)

private fun FaceEye.mix(target: FaceEye, k: Double): FaceEye {
    fun step(a: Double, b: Double) = a + (b - a) * k
    return FaceEye(
        step(w, target.w), step(h, target.h), step(lid, target.lid), step(lidAngle, target.lidAngle),
        step(arc, target.arc), step(hl, target.hl), step(dy, target.dy), step(look, target.look),
    )
}

/** Per mark interpolation state. Time comes from the window, never from a native call. */
class FaceAnimation {
    private var last: Double? = null
    private var blend = 0.0
    private var current: List<FaceEye>? = null

    fun pose(
        shape: String, seed: Long, gaze: Int, expression: String, working: Boolean,
        time: Double, reduce: Boolean, points: Float,
    ): FacePose {
        val dt = (time - (last ?: time)).coerceIn(0.0, 0.05)
        val snap = reduce || last == null
        last = time
        blend = if (snap) {
            if (working) 1.0 else 0.0
        } else (blend + (if (working) dt else -dt) / 0.45).coerceIn(0.0, 1.0)
        val target = BotMarkPaths.EXPRESSIONS[expression] ?: BotMarkPaths.EXPRESSIONS.getValue("neutral")
        val previous = current
        val eyes = if (snap || previous == null) target else target.mapIndexed { i, eye ->
            previous[i].mix(eye, 1 - exp(-dt / 0.08))
        }
        current = eyes
        val w = when {
            reduce -> 0.0
            blend < 0.5 -> 4 * blend * blend * blend
            else -> 1 - (-2 * blend + 2).pow(3) / 2
        }
        val t = if (reduce) 0.0 else time + (seed % 997) / 97.0
        val life = if (reduce) 0.0 else 1 - w
        val br = sin(t * 1.7) * life
        val turn = (-14 + sin(t * 1.3) * 16) * w
        val tilt = sin(t * 1.1) * 12 * w
        val pose = FacePose(
            ((0.72 + 0.28 * abs(cos(Math.toRadians(turn)))) * (1 + 0.018 * br)).toFloat(),
            ((0.82 + 0.18 * abs(cos(Math.toRadians(tilt)))) * (1 - 0.03 * br)).toFloat(),
            (55 + 30 * life).toFloat(), (sin(t * 1.7) * 7 * w).toFloat(), (sin(t * 1.1) * 5 * w).toFloat(),
            emptyList(), if (points < 30) 5.5f else 4.2f,
        )
        val (eyeY, factor) = BotMarkPaths.METRICS[shape] ?: Pair(48.0, 1.0)
        val (x, y) = BotMarkPaths.GAZES[gaze.coerceIn(0, BotMarkPaths.GAZES.lastIndex)]
        val look = (eyes[0].look + eyes[1].look) / 2
        var gx = x * factor * look
        var gy = y * factor * look
        val period = 6 + seed % 5
        val u = t % period
        val ramp = min(u, 1.25 - u).times(4).coerceIn(0.0, 1.0)
        val idle = expression == "neutral"
        val glance = if (idle) 0.0 else ramp * ramp * (3 - 2 * ramp) * life
        val dir = if ((floor(t / period).toLong() + seed) % 2 == 1L) 1 else -1
        gx += (dir * 10 * factor - gx * 0.7) * glance
        gy -= 2 * glance
        gx += (11 * sin(t * 1.3) * factor - gx) * w
        gy += ((-6 + 5 * sin(t * 0.9)) * factor - gy) * w
        val interval = if (idle) {
            BotMarkPaths.IDLE_BLINK_MIN_SECS +
                (seed % BotMarkPaths.IDLE_BLINK_BUCKETS) * BotMarkPaths.IDLE_BLINK_STEP_SECS
        } else if (working) 2.1 else 3.7
        val blink = !reduce && t % interval > interval - (if (idle) 0.15 else 0.14)
        val scale = if (points < 32) 1.3 else if (points < 48) 1.12 else 1.0
        return pose.copy(eyes = eyes.mapIndexed { i, eye ->
            PosedEye(
                pose.project(50 + gx + (if (i == 0) -10.5 else 10.5), eyeY + gy + eye.dy),
                (-1.1 * gx).toFloat(),
                eye.copy(w = eye.w * scale * (1 - 0.012 * abs(gx)), h = eye.h * scale, lid = if (blink) 1.0 else eye.lid),
            )
        })
    }
}
