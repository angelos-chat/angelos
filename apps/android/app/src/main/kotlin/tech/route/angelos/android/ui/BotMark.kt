package tech.route.angelos.android.ui

import android.view.View
import androidx.compose.animation.core.withInfiniteAnimationFrameNanos
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Matrix
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tech.route.angelos.android.core.BotMarkPalette
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.botMarkPalette
import tech.route.angelos.android.core.isStockDefaultBot
import tech.route.angelos.android.designsystem.BotMarkFrame
import tech.route.angelos.android.designsystem.FaceAnimation
import tech.route.angelos.android.designsystem.FacePose
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.addBotMarkPath
import tech.route.angelos.android.designsystem.faceClockActive
import tech.route.angelos.android.designsystem.generated.BotMarkPaths
import tech.route.angelos.android.model.BotRules
import tech.route.angelos.android.model.id
import java.util.WeakHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

// Shared by visible marks in one window. The last detach cancels the frame request.
// The infinite-animation wrapper around withFrameNanos also honours Compose test clocks.
private class FaceClock {
    var seconds by mutableDoubleStateOf(0.0)
    private var users = 0
    private var job: Job? = null

    suspend fun subscribe() {
        if (users++ == 0) {
            job = CoroutineScope(currentCoroutineContext().minusKey(Job)).launch {
                while (isActive) withInfiniteAnimationFrameNanos { seconds = it / 1e9 }
            }
        }
        try {
            awaitCancellation()
        } finally {
            if (--users == 0) {
                job?.cancel()
                job = null
            }
        }
    }
}

private val clocks = WeakHashMap<View, FaceClock>()

/**
 * The face for a bot's state, matching the core `expression`. Inactivity never changes it: an
 * idle bot keeps the centred, alert "neutral" pose (looking at you), however long it has been.
 */
internal fun botFaceExpression(status: BotRowStatus, done: Boolean): String = when {
    status.needsYou -> "confused"
    status.working -> "attentive"
    status.error -> "sad"
    done -> "happy"
    status.unread -> "excited"
    else -> "neutral"
}

/**
 * Body and eye colours. Every face is solid: the themed Hermes face is the theme text colour
 * with eyes in the window colour, at full opacity, with no gradient or sheen.
 */
internal fun botFaceColors(palette: BotMarkPalette, text: Color, window: Color): Pair<Color, Color> =
    if (palette.themed) text to window
    else Color(0xff000000L or palette.body.toLong()) to Color(0xff000000L or palette.eye.toLong())

@Composable
private fun faceExpression(id: String, status: BotRowStatus): String {
    var running by remember(id) { mutableStateOf(status.working) }
    var finished by remember(id) { mutableLongStateOf(0L) }
    var done by remember(id) { mutableStateOf(false) }
    LaunchedEffect(id, status.working) {
        if (running && !status.working) finished = System.currentTimeMillis()
        running = status.working
        done = !running && finished > 0
        if (done) {
            delay(1600)
            done = false
        }
    }
    return botFaceExpression(status, done)
}

@Composable
internal fun BotMark(
    bot: RosterBot,
    size: Dp,
    modifier: Modifier = Modifier,
    status: BotRowStatus = BotRowStatus(),
) {
    val appearance = remember(bot.profile.name, bot.profile.isDefault, bot.profile.botMeta) {
        BotRules.appearance(bot)
    }
    // The colours, silhouette and eyes, resolved by the core when the look changes.
    val palette = remember(bot.id, appearance, bot.profile.isDefault, bot.profile.botMeta?.custom) {
        botMarkPalette(appearance, isStockDefaultBot(bot))
    }
    val root = LocalView.current.rootView
    val clock = remember(root) { clocks.getOrPut(root) { FaceClock() } }
    var visible by remember { mutableStateOf(false) }
    val reduce = AngelosTheme.reduceMotion
    val active = faceClockActive(visible, reduce)
    if (active) LaunchedEffect(clock) { clock.subscribe() }
    val expression = faceExpression(bot.id, status)
    val animation = remember(bot.id, active) { FaceAnimation() }
    val (body, eye) = botFaceColors(palette, AngelosTheme.colors.text, AngelosTheme.colors.window)
    val outline = remember(palette.shape) { botSilhouette(palette.shape) }
    val points = size.value
    val canvas = modifier.size(size).onGloballyPositioned { visible = !it.boundsInWindow().isEmpty }
    Canvas(canvas) {
        val pose = animation.pose(
            palette.shape, palette.seed.toLong(), palette.gaze.toInt(), expression, status.working,
            if (active) clock.seconds else 0.0, reduce, points,
        )
        scale(this.size.minDimension / 100f, pivot = Offset.Zero) {
            rotate(pose.rotation, Offset(50f, 75f)) {
                drawFace(outline, pose, body, eye)
            }
        }
    }
}

/** Add the unread dot and waiting badge without changing the face. */
@Composable
internal fun BotBallWithStatus(
    bot: RosterBot,
    size: Dp,
    status: BotRowStatus,
    bgCutout: Color,
    modifier: Modifier = Modifier,
) {
    val textColor = AngelosTheme.colors.text
    Box(
        modifier = modifier.size(size),
        contentAlignment = Alignment.Center,
    ) {
        BotMark(
            bot = bot,
            size = size,
            status = status,
        )

        if (status.unread) {
            Box(
                Modifier
                    .align(Alignment.TopEnd)
                    .offset(x = 2.dp, y = (-1).dp)
                    .size(12.dp)
                    .background(textColor, CircleShape)
                    .border(2.5.dp, bgCutout, CircleShape)
                    .testTag("bot-badge-unread-${bot.id}"),
            )
        }

        if (status.needsYou) {
            Box(
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .offset(x = 6.dp, y = 4.dp)
                    .background(textColor, CircleShape)
                    .border(2.dp, bgCutout, CircleShape)
                    .padding(horizontal = 5.dp, vertical = 1.dp)
                    .testTag("bot-badge-needs-you-${bot.id}"),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = "?",
                    color = AngelosTheme.colors.window,
                    fontSize = 10.sp,
                    lineHeight = 12.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        }
    }
}

internal fun botSilhouette(shape: String) = Path().addBotMarkPath(BotMarkPaths.ball(shape), BotMarkFrame(0f, 0f, 1f))

internal fun DrawScope.drawFace(outline: Path, pose: FacePose, body: Color, eye: Color) {
    val silhouette = Path().apply {
        addPath(outline)
        transform(Matrix().apply {
            translate(50f, pose.oy)
            scale(pose.sx, pose.sy)
            rotateZ(pose.roll)
            translate(-50f, -pose.oy)
        })
    }
    drawPath(silhouette, body)
    for ((center, tilt, params) in pose.eyes) {
        translate(center.x, center.y) {
            rotate(tilt, Offset.Zero) {
                val w = params.w.toFloat()
                val h = params.h.toFloat()
                val open = 1f - params.arc.toFloat()
                val radius = minOf(w, h) / 2
                drawRoundRect(eye, Offset(-w / 2, -h / 2), Size(w, h), CornerRadius(radius), alpha = open)
                if (params.hl > 0) drawCircle(body, 1.9f * params.hl.toFloat(), Offset(-w * .2f, -h * .22f), alpha = open)
                if (params.lid > .001) {
                    val x = w / 2 + 2
                    val y = h * (params.lid.toFloat() - .5f)
                    val slope = x * kotlin.math.tan(Math.toRadians(params.lidAngle)).toFloat()
                    drawPath(Path().apply {
                        moveTo(-x, -h)
                        lineTo(x, -h)
                        lineTo(x, y + slope)
                        lineTo(-x, y - slope)
                        close()
                    }, body, alpha = open)
                }
                if (params.arc > 0) {
                    drawPath(Path().apply {
                        moveTo(-w * .75f, 2f)
                        quadraticTo(0f, -h * .62f, w * .75f, 2f)
                    }, eye, alpha = params.arc.toFloat(), style = Stroke(width = pose.arcWidth, cap = StrokeCap.Round))
                }
            }
        }
    }
}
