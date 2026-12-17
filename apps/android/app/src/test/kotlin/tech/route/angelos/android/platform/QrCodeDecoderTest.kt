package tech.route.angelos.android.platform

import tech.route.angelos.android.core.parseP2pPairLink
import tech.route.angelos.android.core.parseP2pPairingInput
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import java.awt.Image
import java.awt.image.BufferedImage
import java.io.File
import java.nio.ByteBuffer
import javax.imageio.ImageIO
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure-JVM ZXing round-trip tests against the CLI-generated QR fixtures (`core/tests/fixtures/qr/`).
 *
 * Verifies plain, inverted, scaled, rotated, cropped, and strided-YUV frames through the exact
 * same [QrCodeDecoder] pipeline used by CameraX `ImageAnalysis` and [QrPhotoImporter] (D8 / D11).
 */
class QrCodeDecoderTest {
    private val fixtureNames = listOf("minimal", "unicode-name", "bootstrap", "version-15")

    private fun fixturesDir(): File {
        val candidates = listOf(
            File("../../../core/tests/fixtures/qr").canonicalFile,
            File("core/tests/fixtures/qr").canonicalFile,
        )
        return candidates.firstOrNull { it.isDirectory }
            ?: error("Could not locate core/tests/fixtures/qr; searched: ${candidates.joinToString()}")
    }

    private fun readPngArgb(file: File): Triple<IntArray, Int, Int> {
        val img = ImageIO.read(file) ?: error("Could not decode PNG: ${file.path}")
        val w = img.width
        val h = img.height
        val argb = IntArray(w * h)
        img.getRGB(0, 0, w, h, argb, 0, w)
        return Triple(argb, w, h)
    }

    private fun scaleImage(file: File, scale: Double): Triple<IntArray, Int, Int> {
        val src = ImageIO.read(file) ?: error("Could not decode PNG: ${file.path}")
        val targetW = (src.width * scale).toInt().coerceAtLeast(1)
        val targetH = (src.height * scale).toInt().coerceAtLeast(1)
        val dst = BufferedImage(targetW, targetH, BufferedImage.TYPE_INT_ARGB)
        val g = dst.createGraphics()
        try {
            g.drawImage(src.getScaledInstance(targetW, targetH, Image.SCALE_AREA_AVERAGING), 0, 0, null)
        } finally {
            g.dispose()
        }
        val argb = IntArray(targetW * targetH)
        dst.getRGB(0, 0, targetW, targetH, argb, 0, targetW)
        return Triple(argb, targetW, targetH)
    }

    private fun invertFrame(frame: QrLuminanceFrame): QrLuminanceFrame {
        val inverted = ByteArray(frame.luma.size) { i ->
            (255 - (frame.luma[i].toInt() and 0xFF)).toByte()
        }
        return QrLuminanceFrame(inverted, frame.width, frame.height)
    }

    /**
     * Rotates [frame] counter-clockwise by [ccwDegrees] (so clockwise [ccwDegrees] restores it),
     * then embeds it into a larger YUV Y-plane with non-zero crop margins, extra [rowStride]
     * padding, and arbitrary [pixelStride] to exercise the real CameraX Y-plane extraction path.
     */
    private fun buildPaddedRotatedYPlane(
        frame: QrLuminanceFrame,
        clockwiseUndoDegrees: Int,
        padLeft: Int,
        padTop: Int,
        padRight: Int,
        padBottom: Int,
        extraRowStride: Int,
        pixelStride: Int,
    ): YuvFixture {
        val rotW = if (clockwiseUndoDegrees == 90 || clockwiseUndoDegrees == 270) frame.height else frame.width
        val rotH = if (clockwiseUndoDegrees == 90 || clockwiseUndoDegrees == 270) frame.width else frame.height
        val rotated = ByteArray(rotW * rotH)
        for (y in 0 until frame.height) {
            for (x in 0 until frame.width) {
                val v = frame.luma[y * frame.width + x]
                // Place so clockwise rotation by clockwiseUndoDegrees restores (x, y).
                val (rx, ry) = when (clockwiseUndoDegrees) {
                    90 -> y to (frame.width - 1 - x)
                    180 -> (frame.width - 1 - x) to (frame.height - 1 - y)
                    270 -> (frame.height - 1 - y) to x
                    else -> x to y
                }
                rotated[ry * rotW + rx] = v
            }
        }
        val fullW = padLeft + rotW + padRight
        val fullH = padTop + rotH + padBottom
        val rowStride = fullW * pixelStride + extraRowStride
        // Omit trailing padding after the last pixel of the last row (common Camera2 HAL layout).
        val totalSize = (fullH - 1) * rowStride + (fullW - 1) * pixelStride + 1
        val plane = ByteArray(totalSize) { 0x7F.toByte() }
        for (y in 0 until rotH) {
            for (x in 0 until rotW) {
                val idx = (padTop + y) * rowStride + (padLeft + x) * pixelStride
                plane[idx] = rotated[y * rotW + x]
            }
        }
        return YuvFixture(
            bytes = plane,
            dataWidth = fullW,
            dataHeight = fullH,
            rowStride = rowStride,
            pixelStride = pixelStride,
            cropLeft = padLeft,
            cropTop = padTop,
            cropWidth = rotW,
            cropHeight = rotH,
            rotationDegrees = clockwiseUndoDegrees,
        )
    }

    private data class YuvFixture(
        val bytes: ByteArray,
        val dataWidth: Int,
        val dataHeight: Int,
        val rowStride: Int,
        val pixelStride: Int,
        val cropLeft: Int,
        val cropTop: Int,
        val cropWidth: Int,
        val cropHeight: Int,
        val rotationDegrees: Int,
    )

    @Test
    fun zxingDecodesEveryCliFixturePlainInvertedAndScaled() {
        val dir = fixturesDir()
        val decoder = QrCodeDecoder()

        for (name in fixtureNames) {
            val pngFile = File(dir, "$name.png")
            val linkFile = File(dir, "$name.link.txt")
            assertTrue("missing fixture PNG: $name", pngFile.isFile)
            assertTrue("missing fixture link: $name", linkFile.isFile)
            val expectedLink = linkFile.readText().trim()
            val expectedPayloadBody = expectedLink.substringAfter("hermes-p2p-v1:").substringBeforeLast('.')

            // 1. Plain PNG via both camera frame and photo-import paths
            val (argb, w, h) = readPngArgb(pngFile)
            val frame = QrCodeDecoder.argbToLuminanceFrame(argb, w, h)

            val cameraPlain = decoder.decodeCameraFrame(frame)
            assertTrue("$name plain camera decode failed: $cameraPlain", cameraPlain is QrDecodeResult.Found)
            assertEquals("$name plain camera link mismatch", expectedLink, (cameraPlain as QrDecodeResult.Found).text)
            // Verify redacted toString on Found
            assertTrue("<redacted>" in cameraPlain.toString())
            assertFalse(expectedPayloadBody in cameraPlain.toString())

            val photoPlain = QrPhotoImporter.importFromArgb(argb, w, h, decoder = decoder)
            assertTrue("$name plain photo import failed: $photoPlain", photoPlain is QrPhotoImportResult.Parsed)
            val parsedPhoto = (photoPlain as QrPhotoImportResult.Parsed).input
            assertTrue(parsedPhoto.fromLink)
            assertEquals(parseP2pPairLink(expectedLink).preview, parsedPhoto.preview)
            assertTrue("<redacted>" in photoPlain.toString())
            assertFalse(expectedPayloadBody in photoPlain.toString())

            // 2. Inverted luminance (dark-background / inverted terminal QR) via both paths
            val invertedFrame = invertFrame(frame)
            val cameraInverted = decoder.decodeCameraFrame(invertedFrame)
            assertTrue("$name inverted camera decode failed: $cameraInverted", cameraInverted is QrDecodeResult.Found)
            assertEquals("$name inverted camera link mismatch", expectedLink, (cameraInverted as QrDecodeResult.Found).text)

            val imageInverted = decoder.decodeImageFrame(invertedFrame)
            assertTrue("$name inverted image decode failed: $imageInverted", imageInverted is QrDecodeResult.Found)
            assertEquals("$name inverted image link mismatch", expectedLink, (imageInverted as QrDecodeResult.Found).text)

            // 3. Scaled PNGs (downscaled 0.5x and upscaled 1.5x)
            for (scale in listOf(0.5, 1.5)) {
                val (sArgb, sw, sh) = scaleImage(pngFile, scale)
                val sFrame = QrCodeDecoder.argbToLuminanceFrame(sArgb, sw, sh)
                val decoded = decoder.decodeCameraFrame(sFrame)
                assertTrue("$name scale=$scale decode failed: $decoded", decoded is QrDecodeResult.Found)
                assertEquals("$name scale=$scale link mismatch", expectedLink, (decoded as QrDecodeResult.Found).text)
            }

            // 4. End-to-end core parse matches parseP2pPairLink
            val parsed = parseP2pPairingInput(cameraPlain.text)
            assertEquals(parseP2pPairLink(expectedLink).preview, parsed.preview)
        }
    }

    @Test
    fun cameraYPlaneExtractorHandlesStrideCropAndAllRotations() {
        val dir = fixturesDir()
        val decoder = QrCodeDecoder()
        val pngFile = File(dir, "bootstrap.png")
        val expectedLink = File(dir, "bootstrap.link.txt").readText().trim()
        val (argb, w, h) = readPngArgb(pngFile)
        val baseFrame = QrCodeDecoder.argbToLuminanceFrame(argb, w, h)

        for (rotation in listOf(0, 90, 180, 270)) {
            for (pixelStride in listOf(1, 2)) {
                val yuv = buildPaddedRotatedYPlane(
                    frame = baseFrame,
                    clockwiseUndoDegrees = rotation,
                    padLeft = 13,
                    padTop = 17,
                    padRight = 19,
                    padBottom = 11,
                    extraRowStride = 37,
                    pixelStride = pixelStride,
                )
                // ByteArray path
                val extractedArray = QrCodeDecoder.extractYPlaneToLuminanceFrame(
                    yBytes = yuv.bytes,
                    dataWidth = yuv.dataWidth,
                    dataHeight = yuv.dataHeight,
                    rowStride = yuv.rowStride,
                    pixelStride = yuv.pixelStride,
                    cropLeft = yuv.cropLeft,
                    cropTop = yuv.cropTop,
                    cropWidth = yuv.cropWidth,
                    cropHeight = yuv.cropHeight,
                    rotationDegrees = yuv.rotationDegrees,
                )
                assertNotNull("extract array failed rot=$rotation ps=$pixelStride", extractedArray)
                val resArray = decoder.decodeCameraFrame(extractedArray!!)
                assertTrue("decode array failed rot=$rotation ps=$pixelStride", resArray is QrDecodeResult.Found)
                assertEquals(expectedLink, (resArray as QrDecodeResult.Found).text)

                // Direct ByteBuffer path (exact CameraX ImageProxy.PlaneProxy path)
                val directBuf = ByteBuffer.allocateDirect(yuv.bytes.size + 8)
                directBuf.position(8)
                directBuf.put(yuv.bytes)
                directBuf.position(8)
                val extractedBuf = QrCodeDecoder.extractYPlaneFromBuffer(
                    yBuffer = directBuf,
                    dataWidth = yuv.dataWidth,
                    dataHeight = yuv.dataHeight,
                    rowStride = yuv.rowStride,
                    pixelStride = yuv.pixelStride,
                    cropLeft = yuv.cropLeft,
                    cropTop = yuv.cropTop,
                    cropWidth = yuv.cropWidth,
                    cropHeight = yuv.cropHeight,
                    rotationDegrees = yuv.rotationDegrees,
                )
                assertEquals("buffer position must not be mutated", 8, directBuf.position())
                assertNotNull("extract buffer failed rot=$rotation ps=$pixelStride", extractedBuf)
                val resBuf = decoder.decodeCameraFrame(extractedBuf!!)
                assertTrue("decode buffer failed rot=$rotation ps=$pixelStride", resBuf is QrDecodeResult.Found)
                assertEquals(expectedLink, (resBuf as QrDecodeResult.Found).text)
            }
        }
    }

    @Test
    fun photoImportRejectsMultipleQrsNonHermesQrAndBlankImages() {
        val dir = fixturesDir()
        val (argbA, wA, hA) = readPngArgb(File(dir, "minimal.png"))
        val (argbB, wB, hB) = readPngArgb(File(dir, "bootstrap.png"))

        // Stitch two distinct QR fixtures side-by-side with a white gap
        val gap = 48
        val combinedW = wA + gap + wB
        val combinedH = maxOf(hA, hB)
        val combined = IntArray(combinedW * combinedH) { 0xFFFFFFFF.toInt() }
        for (y in 0 until hA) {
            System.arraycopy(argbA, y * wA, combined, y * combinedW, wA)
        }
        for (y in 0 until hB) {
            System.arraycopy(argbB, y * wB, combined, y * combinedW + wA + gap, wB)
        }
        assertEquals(
            QrPhotoImportResult.MultipleQrCodes,
            QrPhotoImporter.importFromArgb(combined, combinedW, combinedH),
        )

        // Non-Hermes QR code returns NotHermesQr without echoing its content
        val matrix = QRCodeWriter().encode("https://example.com/secret-path", BarcodeFormat.QR_CODE, 256, 256)
        val nonHermesArgb = IntArray(256 * 256) { idx ->
            val x = idx % 256
            val y = idx / 256
            if (matrix.get(x, y)) 0xFF000000.toInt() else 0xFFFFFFFF.toInt()
        }
        val nonHermesResult = QrPhotoImporter.importFromArgb(nonHermesArgb, 256, 256)
        assertEquals(QrPhotoImportResult.NotHermesQr, nonHermesResult)
        assertFalse("example.com" in nonHermesResult.toString())

        // Blank white image returns NoQrFound
        val blank = IntArray(200 * 200) { 0xFFFFFFFF.toInt() }
        assertEquals(QrPhotoImportResult.NoQrFound, QrPhotoImporter.importFromArgb(blank, 200, 200))

        // Bounded target size helper respects downsampling & decompression-bomb limits
        assertEquals(480 to 480, QrPhotoImporter.computeBoundedTargetSize(480, 480))
        assertEquals(2048 to 1536, QrPhotoImporter.computeBoundedTargetSize(4096, 3072))
        assertEquals(1024 to 2048, QrPhotoImporter.computeBoundedTargetSize(3000, 6000))
        assertNull(QrPhotoImporter.computeBoundedTargetSize(0, 100))
        assertNull(QrPhotoImporter.computeBoundedTargetSize(20_000, 100))
    }

    @Test
    fun invertedMultiQrDetectedAndCooperativeCancellationAndFallbackErrorWork() {
        val dir = fixturesDir()
        val decoder = QrCodeDecoder()
        val (argbA, wA, hA) = readPngArgb(File(dir, "minimal.png"))
        val (argbB, wB, hB) = readPngArgb(File(dir, "bootstrap.png"))

        // Stitch two QR fixtures side-by-side and invert the whole image (tests multiReader inverted pass).
        val gap = 48
        val combinedW = wA + gap + wB
        val combinedH = maxOf(hA, hB)
        val combined = IntArray(combinedW * combinedH) { 0xFFFFFFFF.toInt() }
        for (y in 0 until hA) {
            System.arraycopy(argbA, y * wA, combined, y * combinedW, wA)
        }
        for (y in 0 until hB) {
            System.arraycopy(argbB, y * wB, combined, y * combinedW + wA + gap, wB)
        }
        val invertedMultiFrame = invertFrame(QrCodeDecoder.argbToLuminanceFrame(combined, combinedW, combinedH))
        assertEquals(QrDecodeResult.MultipleCodes, decoder.decodeImageFrame(invertedMultiFrame))

        // Cooperative cancellation exits promptly without decoding.
        val plainFrame = QrCodeDecoder.argbToLuminanceFrame(argbA, wA, hA)
        assertEquals(QrDecodeResult.NotFound, decoder.decodeImageFrame(plainFrame, isCancelled = { true }))
        assertEquals(
            QrPhotoImportResult.UnreadablePhoto,
            QrPhotoImporter.importFromArgb(argbA, wA, hA, decoder = decoder, isCancelled = { true }),
        )

        // Unexpected parser failure maps to localized-in-UI InvalidPairingFallback without echoing secret.
        val fallback = QrPhotoImporter.parseDecodedQrText("raw-secret-payload") {
            throw IllegalStateException("echo raw-secret-payload")
        }
        assertEquals(QrPhotoImportResult.InvalidPairingFallback, fallback)
        assertFalse("raw-secret-payload" in fallback.toString())
    }
}
