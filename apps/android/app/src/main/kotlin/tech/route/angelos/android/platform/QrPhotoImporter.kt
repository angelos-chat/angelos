package tech.route.angelos.android.platform

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.OpenableColumns
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pPairingInputException
import tech.route.angelos.android.core.parseP2pPairingInput
import tech.route.angelos.android.model.formatUserError
import java.io.InputStream
import java.nio.ByteBuffer
import java.util.concurrent.ExecutorService
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.SynchronousQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.resume
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Outcome of importing a pairing QR code from a user-selected photo via `PickVisualMedia` (D8/D12).
 *
 * Every variant's [toString] is secret-free.
 */
sealed interface QrPhotoImportResult {
    class Parsed(val input: P2pPairingInput) : QrPhotoImportResult {
        override fun toString(): String =
            "QrPhotoImportResult.Parsed(inviteId=${input.preview.inviteId}, fromLink=${input.fromLink}, secret=<redacted>)"
    }

    data object NoQrFound : QrPhotoImportResult
    data object MultipleQrCodes : QrPhotoImportResult
    data object NotHermesQr : QrPhotoImportResult
    data class InvalidPairingInput(val message: String) : QrPhotoImportResult
    data object InvalidPairingFallback : QrPhotoImportResult
    data object UnreadablePhoto : QrPhotoImportResult
}

/**
 * Decodes a QR code from an image picked via `PickVisualMedia` entirely in memory with strict
 * byte-size, dimension, allocation, and time bounds (D8 / D12).
 *
 * - Never writes the photo to disk or requests persistent URI permissions.
 * - Pre-checks `OpenableColumns.SIZE` and enforces a streaming byte cap ([MAX_INPUT_BYTES]).
 * - Runs blocking provider/ImageDecoder/ZXing work on a bounded daemon executor inside a
 *   cancellable coroutine so timeouts return promptly, close any open [InputStream], interrupt the
 *   worker, and discard/destroy any late result.
 * - Uses `ImageDecoder` with `ALLOCATOR_SOFTWARE` + `MEMORY_POLICY_LOW_RAM`, downsamples to
 *   <= [MAX_DECODE_DIMENSION] px, and recycles the [Bitmap] immediately after extracting pixels.
 * - Feeds the resulting luminance frame through the same [QrCodeDecoder] and `parseP2pPairingInput`
 *   pipeline as the live camera scanner.
 */
object QrPhotoImporter {
    const val MAX_INPUT_BYTES: Long = 32L * 1024L * 1024L
    const val MAX_SOURCE_DIMENSION: Int = 16_384
    const val MAX_DECODE_DIMENSION: Int = 2_048
    const val DECODE_TIMEOUT_MS: Long = 10_000L
    private const val STREAM_BUFFER_SIZE: Int = 16 * 1024

    private class ImageOutOfBoundsException : RuntimeException("Image dimensions exceed safety bounds")

    private val workerCounter = AtomicInteger(0)

    /**
     * Bounded daemon worker pool for blocking content-provider / ImageDecoder / ZXing work so a
     * stalled provider cannot spawn unbounded threads or block coroutine timeout completion.
     */
    private val decodeExecutor: ExecutorService = ThreadPoolExecutor(
        0,
        2,
        30L,
        TimeUnit.SECONDS,
        SynchronousQueue(),
    ) { runnable ->
        Thread(runnable, "angelos-qr-photo-${workerCounter.incrementAndGet()}").apply { isDaemon = true }
    }

    /**
     * Detached cleanup scope so closing a potentially blocking content-provider [InputStream] on
     * cancellation or timeout never blocks the cancelling or calling thread.
     */
    private val closeScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private fun destroyIfParsed(result: QrPhotoImportResult) {
        if (result is QrPhotoImportResult.Parsed) {
            runCatching { result.input.secret.destroy() }
        }
    }

    /**
     * Computes target decode dimensions fitting proportionally inside [maxDimension]x[maxDimension]
     * without upscaling smaller images. Returns `null` when source dimensions are invalid or exceed
     * [maxSourceDimension].
     */
    fun computeBoundedTargetSize(
        sourceWidth: Int,
        sourceHeight: Int,
        maxDimension: Int = MAX_DECODE_DIMENSION,
        maxSourceDimension: Int = MAX_SOURCE_DIMENSION,
    ): Pair<Int, Int>? {
        if (sourceWidth <= 0 || sourceHeight <= 0) return null
        if (sourceWidth > maxSourceDimension || sourceHeight > maxSourceDimension) return null
        val longest = max(sourceWidth, sourceHeight)
        if (longest <= maxDimension) return sourceWidth to sourceHeight
        val scale = maxDimension.toDouble() / longest.toDouble()
        val targetW = (sourceWidth * scale).roundToInt().coerceIn(1, maxDimension)
        val targetH = (sourceHeight * scale).roundToInt().coerceIn(1, maxDimension)
        return targetW to targetH
    }

    /**
     * Imports and validates a pairing QR from a `content://` [uri] returned by `PickVisualMedia`.
     *
     * Respects cooperative coroutine cancellation (rethrows [CancellationException] if the caller
     * cancels) and returns [QrPhotoImportResult.UnreadablePhoto] promptly when [timeoutMs] expires.
     */
    suspend fun importFromUri(
        context: Context,
        uri: Uri,
        parser: (String) -> P2pPairingInput = ::parseP2pPairingInput,
        timeoutMs: Long = DECODE_TIMEOUT_MS,
        maxInputBytes: Long = MAX_INPUT_BYTES,
        executor: ExecutorService = decodeExecutor,
        ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
        bitmapDecoder: (ByteArray, () -> Boolean) -> Bitmap? = ::decodeBoundedBitmap,
    ): QrPhotoImportResult {
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) {
            return QrPhotoImportResult.UnreadablePhoto
        }
        val cancelled = AtomicBoolean(false)
        val activeStream = AtomicReference<InputStream?>(null)
        fun closeStreamOnIo(stream: InputStream) {
            runCatching {
                closeScope.launch(ioDispatcher) {
                    runCatching { stream.close() }
                }
            }
        }
        val result = withTimeoutOrNull(timeoutMs) {
            suspendCancellableCoroutine<QrPhotoImportResult> { cont ->
                val future = try {
                    executor.submit {
                        val isCancelled: () -> Boolean = {
                            cancelled.get() || Thread.currentThread().isInterrupted
                        }
                        val outcome = try {
                            decodeUriBlocking(
                                contentResolver = context.contentResolver,
                                uri = uri,
                                parser = parser,
                                maxInputBytes = maxInputBytes,
                                isCancelled = isCancelled,
                                activeStream = activeStream,
                                onCancelledStreamClose = ::closeStreamOnIo,
                                bitmapDecoder = bitmapDecoder,
                            )
                        } catch (_: CancellationException) {
                            QrPhotoImportResult.UnreadablePhoto
                        } catch (_: Throwable) {
                            QrPhotoImportResult.UnreadablePhoto
                        }
                        if (cancelled.get() || !cont.isActive) {
                            destroyIfParsed(outcome)
                            return@submit
                        }
                        cont.resume(outcome) { _, value, _ ->
                            destroyIfParsed(value)
                        }
                    }
                } catch (_: RejectedExecutionException) {
                    cont.resume(QrPhotoImportResult.UnreadablePhoto)
                    return@suspendCancellableCoroutine
                }
                cont.invokeOnCancellation {
                    cancelled.set(true)
                    val streamToClose = activeStream.getAndSet(null)
                    // Interrupt the worker first and offload InputStream.close() to the IO
                    // dispatcher so a blocking close() can never stall cancellation/timeout
                    // or pin a decodeExecutor worker thread.
                    future.cancel(true)
                    if (streamToClose != null) {
                        closeStreamOnIo(streamToClose)
                    }
                }
            }
        }
        if (result == null) {
            cancelled.set(true)
            activeStream.getAndSet(null)?.let(::closeStreamOnIo)
            return QrPhotoImportResult.UnreadablePhoto
        }
        return result
    }

    private fun decodeUriBlocking(
        contentResolver: ContentResolver,
        uri: Uri,
        parser: (String) -> P2pPairingInput,
        maxInputBytes: Long,
        isCancelled: () -> Boolean,
        activeStream: AtomicReference<InputStream?>,
        onCancelledStreamClose: (InputStream) -> Unit,
        bitmapDecoder: (ByteArray, () -> Boolean) -> Bitmap?,
    ): QrPhotoImportResult {
        if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto

        val declaredSize = queryDeclaredSize(contentResolver, uri)
        if (declaredSize != null && declaredSize > maxInputBytes) {
            return QrPhotoImportResult.UnreadablePhoto
        }
        if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto

        val stream = contentResolver.openInputStream(uri) ?: return QrPhotoImportResult.UnreadablePhoto
        activeStream.set(stream)
        val encodedBytes = try {
            if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto
            readBoundedBytes(
                stream = stream,
                maxInputBytes = maxInputBytes,
                isCancelled = isCancelled,
                declaredSize = declaredSize,
            ) ?: return QrPhotoImportResult.UnreadablePhoto
        } finally {
            if (activeStream.compareAndSet(stream, null)) {
                if (isCancelled()) {
                    onCancelledStreamClose(stream)
                } else {
                    runCatching { stream.close() }
                }
            }
        }
        if (encodedBytes.isEmpty() || isCancelled()) {
            return QrPhotoImportResult.UnreadablePhoto
        }

        var bitmap: Bitmap? = null
        val pixels: IntArray
        val w: Int
        val h: Int
        try {
            bitmap = bitmapDecoder(encodedBytes, isCancelled) ?: return QrPhotoImportResult.UnreadablePhoto
            if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto
            w = bitmap.width
            h = bitmap.height
            if (w <= 0 || h <= 0 || w > MAX_DECODE_DIMENSION || h > MAX_DECODE_DIMENSION) {
                return QrPhotoImportResult.UnreadablePhoto
            }
            pixels = IntArray(w * h)
            bitmap.getPixels(pixels, 0, w, 0, 0, w, h)
        } finally {
            // Release Bitmap backing memory immediately before luminance conversion and ZXing decode.
            bitmap?.recycle()
            bitmap = null
        }

        if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto
        return importFromArgb(
            argb = pixels,
            width = w,
            height = h,
            parser = parser,
            isCancelled = isCancelled,
        )
    }

    private fun queryDeclaredSize(contentResolver: ContentResolver, uri: Uri): Long? = try {
        contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
            if (!cursor.moveToFirst()) return@use null
            val idx = cursor.getColumnIndex(OpenableColumns.SIZE)
            if (idx < 0 || cursor.isNull(idx)) null else cursor.getLong(idx)
        }
    } catch (e: CancellationException) {
        throw e
    } catch (_: Throwable) {
        // Fall through to the streaming byte cap when a provider does not expose OpenableColumns.SIZE.
        null
    }

    internal fun readBoundedBytes(
        stream: InputStream,
        maxInputBytes: Long,
        isCancelled: () -> Boolean = { false },
        declaredSize: Long? = null,
    ): ByteArray? {
        if (maxInputBytes <= 0L) return null
        val maxInt = maxInputBytes.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
        val initialCapacity = when {
            declaredSize != null && declaredSize in 1L..maxInt.toLong() -> declaredSize.toInt()
            else -> STREAM_BUFFER_SIZE.coerceAtMost(maxInt)
        }
        var out = ByteArray(initialCapacity)
        var total = 0
        val scratch = ByteArray(STREAM_BUFFER_SIZE.coerceAtMost(maxInt))
        while (true) {
            if (isCancelled()) return null
            val read = if (total < out.size) {
                stream.read(out, total, (out.size - total).coerceAtMost(STREAM_BUFFER_SIZE))
            } else {
                stream.read(scratch, 0, scratch.size)
            }
            if (read < 0) break
            if (read == 0) continue
            val nextTotal = total.toLong() + read.toLong()
            if (nextTotal > maxInputBytes || nextTotal > maxInt.toLong()) return null
            if (total >= out.size) {
                val newCapacity = minOf(
                    maxInt.toLong(),
                    maxOf(nextTotal, out.size.toLong() * 2L),
                ).toInt()
                out = out.copyOf(newCapacity)
                System.arraycopy(scratch, 0, out, total, read)
            }
            total = nextTotal.toInt()
        }
        if (isCancelled()) return null
        return if (total == out.size) out else out.copyOf(total)
    }

    private fun decodeBoundedBitmap(bytes: ByteArray, isCancelled: () -> Boolean): Bitmap? {
        if (bytes.isEmpty() || isCancelled()) return null
        val source = ImageDecoder.createSource(ByteBuffer.wrap(bytes))
        return ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
            if (isCancelled()) throw CancellationException("Photo decode cancelled")
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.memorySizePolicy = ImageDecoder.MEMORY_POLICY_LOW_RAM
            decoder.isMutableRequired = false
            val bounded = computeBoundedTargetSize(info.size.width, info.size.height)
                ?: throw ImageOutOfBoundsException()
            if (bounded.first != info.size.width || bounded.second != info.size.height) {
                decoder.setTargetSize(bounded.first, bounded.second)
            }
        }
    }

    /**
     * Pure-JVM entry point sharing the exact [QrCodeDecoder] + `parseP2pPairingInput` path used by
     * [importFromUri].
     */
    fun importFromArgb(
        argb: IntArray,
        width: Int,
        height: Int,
        decoder: QrCodeDecoder = QrCodeDecoder(),
        parser: (String) -> P2pPairingInput = ::parseP2pPairingInput,
        isCancelled: () -> Boolean = { false },
    ): QrPhotoImportResult {
        if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto
        val frame = try {
            QrCodeDecoder.argbToLuminanceFrame(argb, width, height, isCancelled = isCancelled)
        } catch (_: CancellationException) {
            return QrPhotoImportResult.UnreadablePhoto
        } catch (_: Throwable) {
            return QrPhotoImportResult.UnreadablePhoto
        }
        if (isCancelled()) return QrPhotoImportResult.UnreadablePhoto
        return when (val decoded = decoder.decodeImageFrame(frame, isCancelled = isCancelled)) {
            QrDecodeResult.NotFound -> {
                if (isCancelled()) QrPhotoImportResult.UnreadablePhoto else QrPhotoImportResult.NoQrFound
            }
            QrDecodeResult.MultipleCodes -> QrPhotoImportResult.MultipleQrCodes
            is QrDecodeResult.Found -> {
                if (isCancelled()) QrPhotoImportResult.UnreadablePhoto else parseDecodedQrText(decoded.text, parser)
            }
        }
    }

    internal fun parseDecodedQrText(
        rawText: String,
        parser: (String) -> P2pPairingInput = ::parseP2pPairingInput,
    ): QrPhotoImportResult = try {
        QrPhotoImportResult.Parsed(parser(rawText))
    } catch (_: P2pPairingInputException.NotHermes) {
        QrPhotoImportResult.NotHermesQr
    } catch (e: P2pPairingInputException) {
        QrPhotoImportResult.InvalidPairingInput(formatUserError(e))
    } catch (_: Throwable) {
        QrPhotoImportResult.InvalidPairingFallback
    }
}
