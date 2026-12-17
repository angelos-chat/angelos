package tech.route.angelos.android.ui

import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import tech.route.angelos.android.core.BotMarkPalette
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.designsystem.FaceAnimation
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.GraphicsMode

/**
 * Idle faces look at the viewer (never sleepy), and the themed Hermes face is solid like every
 * other bot: body in the theme text colour, eyes in the window colour, no gradient or sheen.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class BotFaceTest {
    private val text = Color(0xFFF4F4F5)
    private val window = Color(0xFF141416)
    private fun palette(themed: Boolean) =
        BotMarkPalette(body = 0x3b82f6u, eye = 0xffffffu, themed = themed, shape = "pebble", seed = 7u, gaze = 4u)

    @Test
    fun statesPickTheirFacesAndIdleIsTheLookingAtYouPose() {
        assertEquals("neutral", botFaceExpression(BotRowStatus(), done = false))
        // No inactivity input exists: a bot idle for hours keeps the idle pose.
        assertEquals("neutral", botFaceExpression(BotRowStatus(activityMs = 1L), done = false))
        assertEquals("excited", botFaceExpression(BotRowStatus(unread = true), done = false))
        assertEquals("happy", botFaceExpression(BotRowStatus(unread = true), done = true))
        assertEquals("sad", botFaceExpression(BotRowStatus(error = true), done = true))
        assertEquals("attentive", botFaceExpression(BotRowStatus(working = true, error = true), done = false))
        assertEquals("confused", botFaceExpression(BotRowStatus(working = true, needsYou = true), done = false))
    }

    @Test
    fun themedHermesUsesTheThemeTextBodyAndWindowEyes() {
        assertEquals(text to window, botFaceColors(palette(themed = true), text, window))
        assertEquals(
            Color(0xFF3B82F6) to Color.White,
            botFaceColors(palette(themed = false), text, window),
        )
    }

    @Test
    fun theThemedFaceRendersSolidWithFullContrastEyes() {
        for ((body, eye) in listOf(text to window, window to text)) {
            val pose = FaceAnimation().pose("pebble", 7, 4, "neutral", false, 0.0, true, 48f)
            val bitmap = ImageBitmap(100, 100)
            CanvasDrawScope().draw(Density(1f), LayoutDirection.Ltr, Canvas(bitmap), Size(100f, 100f)) {
                drawFace(botSilhouette("pebble"), pose, body, eye)
            }
            val pixels = bitmap.toPixelMap()
            // The body is one flat colour from top-left to bottom-right: no shading.
            for ((x, y) in listOf(30 to 30, 50 to 20, 70 to 75, 50 to 82, 25 to 60, 78 to 55)) {
                assertEquals("body at $x,$y", body.toArgb(), pixels[x, y].toArgb())
            }
            // Each eye is the window colour at full opacity.
            for (posed in pose.eyes) {
                val (x, y) = posed.center.x.toInt() to posed.center.y.toInt()
                assertEquals("eye at $x,$y", eye.toArgb(), pixels[x, y].toArgb())
            }
        }
    }
}
