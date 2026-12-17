package tech.route.angelos.android.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.compose.ui.graphics.asAndroidPath
import tech.route.angelos.android.designsystem.generated.BotMarkPaths
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.GraphicsMode

/**
 * Design spec §3: an uploaded avatar is clipped to the ball's true silhouette (the core's
 * [BotMarkPaths] table, as desktop and iOS clip it), not a circle or rounded square. Real
 * rasterisation (Robolectric's native graphics): an opaque picture through [botSilhouette].
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class BotMarkClipTest {
    /** An opaque red 100 × 100 px picture clipped by the avatar's shape for [shape]. */
    private fun clipped(shape: String): Bitmap {
        val path = botSilhouette(shape).asAndroidPath()
        val bitmap = Bitmap.createBitmap(100, 100, Bitmap.Config.ARGB_8888)
        Canvas(bitmap).apply {
            clipPath(path)
            drawColor(android.graphics.Color.RED)
        }
        return bitmap
    }

    private fun Bitmap.alphaAt(x: Int, y: Int) = android.graphics.Color.alpha(getPixel(x, y))

    @Test
    fun uploadedAvatarsAreClippedToTheBallSilhouette() {
        val circle = clipped("circle")
        for (shape in BotMarkPaths.BALLS.keys) {
            val picture = clipped(shape)
            assertEquals("$shape: the centre shows", 255, picture.alphaAt(50, 50))
            assertEquals("$shape: the corner is cut", 0, picture.alphaAt(0, 99))
        }
        assertEquals(0, clipped("triangle").alphaAt(10, 10))
        assertEquals(255, clipped("triangle").alphaAt(50, 80))
        assertEquals(0, clipped("droplet").alphaAt(30, 20))
        assertEquals(255, clipped("squircle").alphaAt(16, 16))
        assertEquals(0, circle.alphaAt(16, 16))
        assertEquals(255, clipped("capsule").alphaAt(7, 50))
        assertEquals(0, circle.alphaAt(7, 50))
        // Anything else clips to the circle, as the mark draws it.
        val unknown = clipped("sigil-3")
        for (x in 0 until 100 step 3) {
            for (y in 0 until 100 step 3) {
                assertEquals("($x, $y)", circle.alphaAt(x, y), unknown.alphaAt(x, y))
            }
        }
        // The circle's area is its r = 41 disc's.
        var covered = 0
        for (x in 0 until 100) for (y in 0 until 100) if (circle.alphaAt(x, y) > 127) covered++
        assertTrue("$covered", kotlin.math.abs(covered - Math.PI * 41 * 41) < 60)
    }
}
