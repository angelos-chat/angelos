package tech.route.angelos.android.platform

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.LuminanceSource
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.multi.qrcode.QRCodeMultiReader
import java.nio.ByteBuffer
import kotlin.coroutines.cancellation.CancellationException

/**
 * Tightly packed 8-bit grayscale luminance frame shared by CameraX `ImageAnalysis`, photo import
 * (`ImageDecoder`), and JVM fixture tests (D8).
 *
 * `toString()` omits pixel buffers.
 */
class QrLuminanceFrame(
    val luma: ByteArray,
    val width: Int,
    val height: Int,
) {
    init {
        require(width > 0 && height > 0) { "Invalid luminance frame dimensions: ${width}x$height" }
        require(luma.size >= width * height) {
            "Luminance buffer too small (${luma.size} < ${width * height})"
        }
    }

    override fun toString(): String = "QrLuminanceFrame(${width}x$height)"
}

/**
 * Result of QR decoding via [QrCodeDecoder].
 *
 * `Found.toString()` is redacted so raw QR payloads (which may contain live invite bearer tokens)
 * can never leak through string interpolation or logs (D3).
 */
sealed interface QrDecodeResult {
    /** Subset of decode outcomes returned by single-code camera scanning (never [MultipleCodes]). */
    sealed interface Camera : QrDecodeResult

    class Found(val text: String) : Camera {
        override fun toString(): String = "QrDecodeResult.Found(<redacted>)"
    }

    data object MultipleCodes : QrDecodeResult
    data object NotFound : Camera
}

/**
 * Pure-Java ZXing 3.5.x QR decoder backed by `PlanarYUVLuminanceSource` and a `MultiFormatReader`
 * restricted strictly to `BarcodeFormat.QR_CODE` with `TRY_HARDER` + `ALSO_INVERTED` (D8).
 *
 * Not thread-safe: use one instance per analyzer thread or per single-shot image decode.
 */
class QrCodeDecoder {
    private val hints: Map<DecodeHintType, Any> = mapOf(
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
        DecodeHintType.TRY_HARDER to true,
        DecodeHintType.ALSO_INVERTED to true,
    )

    /** `QRCodeMultiReader` ignores `ALSO_INVERTED`, so multi-QR detection runs explicit inverted passes. */
    private val multiHints: Map<DecodeHintType, Any> = mapOf(
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
        DecodeHintType.TRY_HARDER to true,
    )

    private val reader = MultiFormatReader().apply { setHints(hints) }
    private val multiReader = QRCodeMultiReader()

    /**
     * Decodes a single QR code from a camera [QrLuminanceFrame] using `PlanarYUVLuminanceSource`
     * -> `MultiFormatReader` (`TRY_HARDER` + `ALSO_INVERTED`).
     */
    fun decodeCameraFrame(frame: QrLuminanceFrame): QrDecodeResult.Camera {
        val source = PlanarYUVLuminanceSource(
            frame.luma,
            frame.width,
            frame.height,
            0,
            0,
            frame.width,
            frame.height,
            false,
        )
        val text = decodeSingleWithFallback(source)
        return if (text != null) QrDecodeResult.Found(text) else QrDecodeResult.NotFound
    }

    /**
     * Decodes a static photo/image [QrLuminanceFrame]: rejects images containing multiple distinct
     * QR codes (e.g. terminal scrollback screenshots with two invites), then falls back to the
     * exact same `PlanarYUVLuminanceSource` -> `MultiFormatReader` pipeline as [decodeCameraFrame].
     *
     * Checks [isCancelled] cooperatively between binarizer/reader passes.
     */
    fun decodeImageFrame(
        frame: QrLuminanceFrame,
        isCancelled: () -> Boolean = { false },
    ): QrDecodeResult {
        if (isCancelled()) return QrDecodeResult.NotFound
        val source = PlanarYUVLuminanceSource(
            frame.luma,
            frame.width,
            frame.height,
            0,
            0,
            frame.width,
            frame.height,
            false,
        )
        val multiTexts = detectMultipleDistinctCodes(source, isCancelled)
        if (isCancelled()) return QrDecodeResult.NotFound
        if (multiTexts.size > 1) {
            return QrDecodeResult.MultipleCodes
        }
        if (multiTexts.size == 1) {
            return QrDecodeResult.Found(multiTexts.first())
        }
        val single = decodeSingleWithFallback(source, isCancelled)
        if (isCancelled()) return QrDecodeResult.NotFound
        return if (single != null) QrDecodeResult.Found(single) else QrDecodeResult.NotFound
    }

    private fun decodeSingleWithFallback(
        source: LuminanceSource,
        isCancelled: () -> Boolean = { false },
    ): String? {
        if (isCancelled()) return null
        // MultiFormatReader with ALSO_INVERTED already retries inverted polarity on each binarizer.
        tryDecodeSingle(BinaryBitmap(HybridBinarizer(source)))?.let { return it }
        if (isCancelled()) return null
        tryDecodeSingle(BinaryBitmap(GlobalHistogramBinarizer(source)))?.let { return it }
        return null
    }

    private fun tryDecodeSingle(bitmap: BinaryBitmap): String? = try {
        reader.decodeWithState(bitmap).text?.takeIf { it.isNotEmpty() }
    } catch (_: ReaderException) {
        null
    } finally {
        reader.reset()
    }

    private fun detectMultipleDistinctCodes(
        source: LuminanceSource,
        isCancelled: () -> Boolean = { false },
    ): LinkedHashSet<String> {
        val found = LinkedHashSet<String>()
        val inverted = source.invert()
        val candidates = listOf(
            BinaryBitmap(HybridBinarizer(source)),
            BinaryBitmap(GlobalHistogramBinarizer(source)),
            BinaryBitmap(HybridBinarizer(inverted)),
            BinaryBitmap(GlobalHistogramBinarizer(inverted)),
        )
        for (bitmap in candidates) {
            if (isCancelled()) return found
            try {
                val results = multiReader.decodeMultiple(bitmap, multiHints)
                for (result in results) {
                    val text = result.text
                    if (!text.isNullOrEmpty()) {
                        found.add(text)
                    }
                }
                if (found.size > 1) return found
            } catch (_: ReaderException) {
                // Continue trying remaining binarizer / polarity passes.
            }
        }
        return found
    }

    companion object {
        /**
         * Extracts a tightly packed, upright [QrLuminanceFrame] from a YUV_420_888 Y-plane
         * [ByteArray], respecting arbitrary [rowStride], [pixelStride], crop rectangle, and
         * clockwise [rotationDegrees] (0, 90, 180, 270).
         */
        fun extractYPlaneToLuminanceFrame(
            yBytes: ByteArray,
            dataWidth: Int,
            dataHeight: Int,
            rowStride: Int,
            pixelStride: Int,
            cropLeft: Int = 0,
            cropTop: Int = 0,
            cropWidth: Int = dataWidth,
            cropHeight: Int = dataHeight,
            rotationDegrees: Int = 0,
        ): QrLuminanceFrame? = extractYPlaneInternal(
            totalBytes = yBytes.size,
            dataWidth = dataWidth,
            dataHeight = dataHeight,
            rowStride = rowStride,
            pixelStride = pixelStride,
            cropLeft = cropLeft,
            cropTop = cropTop,
            cropWidth = cropWidth,
            cropHeight = cropHeight,
            rotationDegrees = rotationDegrees,
            readByte = { idx -> yBytes[idx] },
            copyRow = { srcOffset, dst, dstOffset, len ->
                System.arraycopy(yBytes, srcOffset, dst, dstOffset, len)
            },
        )

        /**
         * Extracts a tightly packed, upright [QrLuminanceFrame] directly from a CameraX
         * `ImageProxy` Y-plane [ByteBuffer] without mutating the caller's buffer position.
         */
        fun extractYPlaneFromBuffer(
            yBuffer: ByteBuffer,
            dataWidth: Int,
            dataHeight: Int,
            rowStride: Int,
            pixelStride: Int,
            cropLeft: Int = 0,
            cropTop: Int = 0,
            cropWidth: Int = dataWidth,
            cropHeight: Int = dataHeight,
            rotationDegrees: Int = 0,
        ): QrLuminanceFrame? {
            val dup = yBuffer.duplicate()
            val basePos = dup.position()
            val total = dup.remaining()
            return extractYPlaneInternal(
                totalBytes = total,
                dataWidth = dataWidth,
                dataHeight = dataHeight,
                rowStride = rowStride,
                pixelStride = pixelStride,
                cropLeft = cropLeft,
                cropTop = cropTop,
                cropWidth = cropWidth,
                cropHeight = cropHeight,
                rotationDegrees = rotationDegrees,
                readByte = { idx -> dup.get(basePos + idx) },
                copyRow = { srcOffset, dst, dstOffset, len ->
                    dup.position(basePos + srcOffset)
                    dup.get(dst, dstOffset, len)
                },
            )
        }

        private inline fun extractYPlaneInternal(
            totalBytes: Int,
            dataWidth: Int,
            dataHeight: Int,
            rowStride: Int,
            pixelStride: Int,
            cropLeft: Int,
            cropTop: Int,
            cropWidth: Int,
            cropHeight: Int,
            rotationDegrees: Int,
            readByte: (Int) -> Byte,
            copyRow: (srcOffset: Int, dst: ByteArray, dstOffset: Int, len: Int) -> Unit,
        ): QrLuminanceFrame? {
            if (dataWidth <= 0 || dataHeight <= 0 || rowStride <= 0 || pixelStride <= 0 || totalBytes <= 0) {
                return null
            }
            val left = cropLeft.coerceIn(0, dataWidth)
            val top = cropTop.coerceIn(0, dataHeight)
            val right = (cropLeft + cropWidth).coerceIn(left, dataWidth)
            val bottom = (cropTop + cropHeight).coerceIn(top, dataHeight)
            val cw = right - left
            val ch = bottom - top
            if (cw <= 0 || ch <= 0) return null

            val normalizedRotation = ((rotationDegrees % 360) + 360) % 360
            val outWidth = if (normalizedRotation == 90 || normalizedRotation == 270) ch else cw
            val outHeight = if (normalizedRotation == 90 || normalizedRotation == 270) cw else ch
            val out = ByteArray(outWidth * outHeight)

            // Fast contiguous row copy when upright and tightly packed along columns.
            if (normalizedRotation == 0 && pixelStride == 1) {
                for (y in 0 until ch) {
                    val srcOffset = (top + y) * rowStride + left
                    if (srcOffset < 0 || srcOffset >= totalBytes) break
                    val avail = (totalBytes - srcOffset).coerceAtMost(cw)
                    if (avail > 0) {
                        copyRow(srcOffset, out, y * cw, avail)
                    }
                }
                return QrLuminanceFrame(out, outWidth, outHeight)
            }

            for (y in 0 until ch) {
                val rowBase = (top + y) * rowStride
                for (x in 0 until cw) {
                    val srcIndex = rowBase + (left + x) * pixelStride
                    if (srcIndex !in 0 until totalBytes) continue
                    val value = readByte(srcIndex)
                    val dstIndex = when (normalizedRotation) {
                        90 -> x * outWidth + (ch - 1 - y)
                        180 -> (ch - 1 - y) * outWidth + (cw - 1 - x)
                        270 -> (cw - 1 - x) * outWidth + y
                        else -> y * outWidth + x
                    }
                    out[dstIndex] = value
                }
            }
            return QrLuminanceFrame(out, outWidth, outHeight)
        }

        /**
         * Converts ARGB_8888 pixels into an 8-bit grayscale [QrLuminanceFrame], compositing
         * translucent pixels over white so transparent PNG QRs keep dark-on-light contrast.
         */
        fun argbToLuminanceFrame(
            argb: IntArray,
            width: Int,
            height: Int,
            isCancelled: () -> Boolean = { false },
        ): QrLuminanceFrame {
            require(width > 0 && height > 0) { "Invalid ARGB dimensions: ${width}x$height" }
            require(argb.size >= width * height) {
                "ARGB buffer too small (${argb.size} < ${width * height})"
            }
            val count = width * height
            val luma = ByteArray(count)
            for (y in 0 until height) {
                if ((y and 63) == 0 && isCancelled()) {
                    throw CancellationException("QR luminance conversion cancelled")
                }
                val rowStart = y * width
                for (x in 0 until width) {
                    val i = rowStart + x
                    val px = argb[i]
                    val a = (px ushr 24) and 0xFF
                    var r = (px ushr 16) and 0xFF
                    var g = (px ushr 8) and 0xFF
                    var b = px and 0xFF
                    if (a < 255) {
                        val invA = 255 - a
                        r = (r * a + 255 * invA) / 255
                        g = (g * a + 255 * invA) / 255
                        b = (b * a + 255 * invA) / 255
                    }
                    // Rec.601 integer luminance approximation (306 + 601 + 117 = 1024).
                    luma[i] = ((306 * r + 601 * g + 117 * b + 512) ushr 10).coerceIn(0, 255).toByte()
                }
            }
            return QrLuminanceFrame(luma, width, height)
        }
    }
}
