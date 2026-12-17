package tech.route.angelos.android.designsystem

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.progressSemantics
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.designsystem.generated.MonoTokens

/** The ring's line, as a share of its diameter (the mockups' orb mask). */
private const val RING_LINE = MonoTokens.RING_LINE_FRACTION

/**
 * The one busy indicator (spec §7.5): a conic ring, TEXT fading to transparent, one turn every
 * [Motion.BUSY_TURN_MS]. Replaces the generic spinners in the thread, the chat header and the chat
 * list. Reduce motion: a still, solid ring. Read as an indeterminate progress indicator. A ring
 * means something is running: where nothing is (the chat header between turns, spec §8), there
 * is no ring, not a still one.
 */
@Composable
fun BusyRing(
    modifier: Modifier = Modifier,
    size: Dp = 16.dp,
    color: Color = AngelosTheme.colors.text,
) {
    val turn = if (LocalReduceMotion.current) {
        null
    } else {
        rememberInfiniteTransition(label = "busy-ring").animateFloat(
            0f, 360f, infiniteRepeatable(tween(Motion.BUSY_TURN_MS, easing = LinearEasing)), label = "turn",
        )
    }
    // Read while drawing, so a turn never recomposes the row it sits in.
    Canvas(modifier.progressSemantics().size(size)) {
        val line = this.size.minDimension * RING_LINE
        val radius = (this.size.minDimension - line) / 2
        if (turn == null) {
            drawCircle(color, radius, style = Stroke(line))
        } else {
            val conic = Brush.sweepGradient(listOf(color.copy(alpha = 0f), color), center)
            rotate(turn.value) { drawCircle(conic, radius, style = Stroke(line)) }
        }
    }
}

/** CSS `ease-in-out`. */
private val EaseInOut = CubicBezierEasing(0.42f, 0f, 0.58f, 1f)

/**
 * A live dot (a running tool, background work): a TEXT dot whose halo swells and fades once
 * per [Motion.PULSE_MS]. The halo draws outside the dot's own [size]. Reduce motion: the dot alone.
 */
@Composable
fun PulseDot(
    modifier: Modifier = Modifier,
    size: Dp = 7.dp,
    color: Color = AngelosTheme.colors.text,
) {
    val swell = if (LocalReduceMotion.current) {
        null
    } else {
        rememberInfiniteTransition(label = "pulse-dot").animateFloat(
            0f, 1f, infiniteRepeatable(tween(Motion.PULSE_MS / 2, easing = EaseInOut), RepeatMode.Reverse), label = "swell",
        )
    }
    Canvas(modifier.size(size)) {
        val radius = this.size.minDimension / 2
        swell?.value?.let { s ->
            drawCircle(color.copy(alpha = color.alpha * 0.55f * (1 - s)), radius + 5.dp.toPx() * s)
        }
        drawCircle(color, radius)
    }
}

/**
 * Text with a light sweeping across it (the "Thinking" row, spec §7.6): [base] with a [highlight]
 * band passing from the start to the end once per [Motion.SHIMMER_MS]. Not [active], or under
 * reduce motion, it is plain [base] text.
 */
@Composable
fun ShimmerText(
    text: String,
    base: Color,
    highlight: Color,
    modifier: Modifier = Modifier,
    style: TextStyle = LocalTextStyle.current,
    active: Boolean = true,
) {
    val sweep = if (active && !LocalReduceMotion.current) {
        rememberInfiniteTransition(label = "shimmer").animateFloat(
            0f, 1f, infiniteRepeatable(tween(Motion.SHIMMER_MS, easing = LinearEasing)), label = "sweep",
        )
    } else {
        null
    }
    val shine = if (sweep == null) {
        Modifier
    } else {
        Modifier
            .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen)
            .drawWithContent {
                drawContent()
                val width = size.width
                if (width <= 0f) return@drawWithContent
                // The mockup's gradient: a band 62 % of the text wide, entering before the start
                // and leaving past the end (CSS background-position 100 % → −60 % at 260 % size).
                val centre = width * (-0.3f + 2.56f * sweep.value)
                val x = if (layoutDirection == LayoutDirection.Rtl) width - centre else centre
                val half = width * 0.312f
                drawRect(
                    Brush.horizontalGradient(
                        0f to base, 0.5f to highlight, 1f to base,
                        startX = x - half, endX = x + half,
                    ),
                    blendMode = BlendMode.SrcIn,
                )
            }
    }
    Text(text, modifier.then(shine), color = base, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
}
