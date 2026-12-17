package tech.route.angelos.android.platform

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.WriterException
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel

/**
 * A QR code's modules, dark or light, row by row, with a quiet zone of [QUIET_ZONE] modules
 * around them. `toString()` omits the payload: Telegram's setup code is a pairing secret.
 */
class QrModules(val size: Int, private val dark: BooleanArray) {
    fun isDark(x: Int, y: Int): Boolean = dark[y * size + x]

    override fun toString(): String = "QrModules(${size}x$size)"

    companion object {
        const val QUIET_ZONE = 2
    }
}

/**
 * Encodes [payload] as a QR code at error correction M, as iOS's `CIQRCodeGenerator` does for
 * Telegram's setup (`AdminQRCode`); `null` for an empty payload or one too long for a QR code.
 */
fun encodeQrCode(payload: String): QrModules? {
    if (payload.isEmpty()) return null
    val hints = mapOf(
        EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M,
        EncodeHintType.CHARACTER_SET to "UTF-8",
        EncodeHintType.MARGIN to QrModules.QUIET_ZONE,
    )
    val matrix = try {
        QRCodeWriter().encode(payload, BarcodeFormat.QR_CODE, 0, 0, hints)
    } catch (_: WriterException) {
        return null
    } catch (_: IllegalArgumentException) {
        return null
    }
    val size = matrix.width
    return QrModules(size, BooleanArray(size * size) { matrix.get(it % size, it / size) })
}

/** [payload] drawn as a square QR code: one pixel per module, scaled without smoothing so it stays sharp at any size. */
@Composable
fun QrCodeImage(payload: String, contentDescription: String?, modifier: Modifier = Modifier) {
    val bitmap = remember(payload) {
        encodeQrCode(payload)?.let { modules ->
            val pixels = IntArray(modules.size * modules.size) { i ->
                if (modules.isDark(i % modules.size, i / modules.size)) android.graphics.Color.BLACK else android.graphics.Color.WHITE
            }
            Bitmap.createBitmap(pixels, modules.size, modules.size, Bitmap.Config.ARGB_8888).asImageBitmap()
        }
    } ?: return
    Image(
        bitmap = bitmap,
        contentDescription = contentDescription,
        filterQuality = FilterQuality.None,
        contentScale = ContentScale.Fit,
        modifier = modifier.aspectRatio(1f),
    )
}
