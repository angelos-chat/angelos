package tech.route.angelos.android.platform

import android.graphics.Bitmap
import android.graphics.Color
import tech.route.angelos.android.core.ScreenPixelFormat
import tech.route.angelos.android.model.ScreenCanvas
import java.nio.ByteBuffer

/**
 * Bot Screen's picture as a [Bitmap] (the Android counterpart of macOS `ScreenCanvasImage.swift`).
 * The core hands over pixels already in the bitmap's memory order ([nativeFormat]: `R G B A` on
 * Android devices), so each frame is one `copyPixelsFromBuffer` into a single mutable bitmap:
 * no per-pixel work in Kotlin, and a new bitmap only when the screen is resized.
 */
class ScreenFrameRenderer {
    /** The bitmap the last [render] painted (reused while the size holds). */
    var bitmap: Bitmap? = null
        private set

    /** Bitmaps created so far: one per frame size, never one per frame. */
    var allocations: Int = 0
        private set

    /** The canvas as it is now, or null before its first frame. */
    fun render(canvas: ScreenCanvas): Bitmap? {
        val width = canvas.width
        val height = canvas.height
        if (width <= 0 || height <= 0) return null
        val target = bitmap?.takeIf { it.width == width && it.height == height }
            ?: Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also {
                // Every pixel's alpha is 0xFF: the screen is opaque.
                it.setHasAlpha(false)
                bitmap = it
                allocations += 1
            }
        target.copyPixelsFromBuffer(ByteBuffer.wrap(canvas.pixels, 0, width * height * 4))
        return target
    }

    companion object {
        /**
         * The byte order an `ARGB_8888` bitmap keeps in memory, which `copyPixelsFromBuffer` takes
         * unchanged: `R G B A` on Android devices (Skia's N32 there), `B G R A` where Skia's N32 is
         * BGRA (the host graphics Robolectric runs). Read once from a 1 × 1 bitmap, so the core is
         * asked for the right order instead of it being assumed.
         */
        val nativeFormat: ScreenPixelFormat by lazy {
            val probe = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)
            probe.setPixel(0, 0, Color.RED)
            val bytes = ByteBuffer.allocate(4)
            probe.copyPixelsToBuffer(bytes)
            probe.recycle()
            if (bytes.get(0) == 0xFF.toByte()) ScreenPixelFormat.RGBA else ScreenPixelFormat.BGRA
        }
    }
}
