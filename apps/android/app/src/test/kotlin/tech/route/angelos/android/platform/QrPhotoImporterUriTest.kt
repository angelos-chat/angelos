package tech.route.angelos.android.platform

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.parseP2pPairLink
import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.coroutines.CoroutineContext
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Runnable
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowContentResolver

/**
 * Robolectric URI-path tests for [QrPhotoImporter.importFromUri] (codex 3, claude 4, agy 5).
 *
 * Covers non-content scheme rejection, real `content://` PNG decode, prompt [Bitmap] recycling
 * prior to ZXing decode, `OpenableColumns.SIZE` pre-check, streaming byte cap against lying
 * providers, prompt timeout + stream closure on stalled providers, and caller cancellation.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class QrPhotoImporterUriTest {
    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    private fun fixturesDir(): File {
        val candidates = listOf(
            File("../../../core/tests/fixtures/qr").canonicalFile,
            File("core/tests/fixtures/qr").canonicalFile,
        )
        return candidates.firstOrNull { it.isDirectory }
            ?: error("Could not locate core/tests/fixtures/qr")
    }

    private class FakeSizeProvider(
        private val declaredSize: Long?,
        private val onOpenFile: () -> Unit = {},
    ) : ContentProvider() {
        override fun onCreate(): Boolean = true

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): Cursor {
            val cursor = MatrixCursor(arrayOf(OpenableColumns.SIZE))
            if (declaredSize != null) {
                cursor.addRow(arrayOf<Any>(declaredSize))
            } else {
                cursor.addRow(arrayOf<Any?>(null))
            }
            return cursor
        }

        override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? {
            onOpenFile()
            return null
        }

        override fun getType(uri: Uri): String = "image/png"
        override fun insert(uri: Uri, values: ContentValues?): Uri? = null
        override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
        override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0
    }

    @Test
    fun importFromUriRejectsNonContentSchemes() = runBlocking {
        val fileUri = Uri.parse("file:///tmp/invite.png")
        val httpUri = Uri.parse("https://example.com/invite.png")
        assertEquals(QrPhotoImportResult.UnreadablePhoto, QrPhotoImporter.importFromUri(app, fileUri))
        assertEquals(QrPhotoImportResult.UnreadablePhoto, QrPhotoImporter.importFromUri(app, httpUri))
    }

    @Test
    fun importFromUriDecodesRealFixturePngAndRecyclesBitmapBeforeParsing() = runBlocking {
        val dir = fixturesDir()
        val pngBytes = File(dir, "bootstrap.png").readBytes()
        val expectedLink = File(dir, "bootstrap.link.txt").readText().trim()
        val authority = "tech.route.angelos.android.test.qrvalid"
        val uri = Uri.parse("content://$authority/bootstrap.png")

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = pngBytes.size.toLong()),
        )
        shadowOf(app.contentResolver).registerInputStream(uri, ByteArrayInputStream(pngBytes))

        // 1. Default ImageDecoder path through real content:// URI.
        val defaultResult = QrPhotoImporter.importFromUri(app, uri)
        assertTrue("expected Parsed, got $defaultResult", defaultResult is QrPhotoImportResult.Parsed)
        val parsed = (defaultResult as QrPhotoImportResult.Parsed).input
        assertTrue(parsed.fromLink)
        assertEquals(parseP2pPairLink(expectedLink).preview, parsed.preview)
        parsed.secret.destroy()

        // 2. Verify Bitmap is recycled BEFORE ZXing/parser runs.
        shadowOf(app.contentResolver).registerInputStream(uri, ByteArrayInputStream(pngBytes))
        val decodedBitmapRef = AtomicReference<Bitmap?>(null)
        val bitmapRecycledDuringParse = AtomicBoolean(false)
        val resultWithCheck = QrPhotoImporter.importFromUri(
            context = app,
            uri = uri,
            parser = { text ->
                bitmapRecycledDuringParse.set(decodedBitmapRef.get()?.isRecycled == true)
                tech.route.angelos.android.core.parseP2pPairingInput(text)
            },
            bitmapDecoder = { bytes, _ ->
                val src = android.graphics.ImageDecoder.createSource(java.nio.ByteBuffer.wrap(bytes))
                android.graphics.ImageDecoder.decodeBitmap(src) { decoder, _, _ ->
                    decoder.allocator = android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
                    decoder.memorySizePolicy = android.graphics.ImageDecoder.MEMORY_POLICY_LOW_RAM
                }.also { decodedBitmapRef.set(it) }
            },
        )
        assertTrue(resultWithCheck is QrPhotoImportResult.Parsed)
        assertNotNull(decodedBitmapRef.get())
        assertTrue(
            "Bitmap must be recycled promptly before ZXing/parser finishes",
            bitmapRecycledDuringParse.get(),
        )
        (resultWithCheck as QrPhotoImportResult.Parsed).input.secret.destroy()
    }

    @Test
    fun importFromUriRejectsOversizedDeclaredSizeWithoutOpeningStream() = runBlocking {
        val authority = "tech.route.angelos.android.test.qroversized"
        val uri = Uri.parse("content://$authority/huge.png")
        val opened = AtomicBoolean(false)

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(
                declaredSize = QrPhotoImporter.MAX_INPUT_BYTES + 1L,
                onOpenFile = { opened.set(true) },
            ),
        )

        val result = QrPhotoImporter.importFromUri(app, uri)
        assertEquals(QrPhotoImportResult.UnreadablePhoto, result)
        assertFalse("Provider stream must not be opened when OpenableColumns.SIZE exceeds limit", opened.get())
    }

    @Test
    fun importFromUriCapsStreamingReadWhenProviderLiesAboutSize() = runBlocking {
        val authority = "tech.route.angelos.android.test.qrlying"
        val uri = Uri.parse("content://$authority/lying.png")
        val bytesServed = AtomicInteger(0)

        // Provider claims 64 bytes via OpenableColumns.SIZE, then tries to stream endlessly.
        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = 64L),
        )
        val endlessStream = object : InputStream() {
            override fun read(): Int = 0
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                val chunk = len.coerceAtMost(256)
                bytesServed.addAndGet(chunk)
                return chunk
            }
        }
        shadowOf(app.contentResolver).registerInputStream(uri, endlessStream)

        val cap = 1024L
        val result = QrPhotoImporter.importFromUri(app, uri, maxInputBytes = cap)
        assertEquals(QrPhotoImportResult.UnreadablePhoto, result)
        assertTrue(
            "Streaming read must stop promptly once exceeding cap (served=${bytesServed.get()})",
            bytesServed.get() <= cap + 512,
        )
    }

    @Test
    fun importFromUriTimesOutPromptlyOnStalledProviderAndClosesStream() = runBlocking {
        val authority = "tech.route.angelos.android.test.qrstall"
        val uri = Uri.parse("content://$authority/stalled.png")
        val streamEntered = CountDownLatch(1)
        val streamClosed = CountDownLatch(1)
        val releaseBlock = CountDownLatch(1)

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = null),
        )
        val stalledStream = object : InputStream() {
            override fun read(): Int {
                streamEntered.countDown()
                try {
                    releaseBlock.await(30, TimeUnit.SECONDS)
                } catch (_: InterruptedException) {
                    throw IOException("interrupted")
                }
                throw IOException("closed")
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int = read()

            override fun close() {
                streamClosed.countDown()
                releaseBlock.countDown()
            }
        }
        shadowOf(app.contentResolver).registerInputStream(uri, stalledStream)

        val testExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "test-qr-stall").apply { isDaemon = true }
        }
        try {
            val startNs = System.nanoTime()
            val result = QrPhotoImporter.importFromUri(
                context = app,
                uri = uri,
                timeoutMs = 200L,
                executor = testExecutor,
            )
            val elapsedMs = (System.nanoTime() - startNs) / 1_000_000L
            assertEquals(QrPhotoImportResult.UnreadablePhoto, result)
            assertTrue("stalled read should have started", streamEntered.await(2, TimeUnit.SECONDS))
            assertTrue("stalled stream must be closed on timeout", streamClosed.await(2, TimeUnit.SECONDS))
            assertTrue("timeout must return promptly (took ${elapsedMs}ms)", elapsedMs < 3_000L)
        } finally {
            releaseBlock.countDown()
            testExecutor.shutdownNow()
        }
    }

    @Test
    fun importFromUriPropagatesCallerCancellationAndClosesStream() = runBlocking {
        val authority = "tech.route.angelos.android.test.qrcancel"
        val uri = Uri.parse("content://$authority/cancel.png")
        val streamEntered = CountDownLatch(1)
        val streamClosed = CountDownLatch(1)
        val releaseBlock = CountDownLatch(1)

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = null),
        )
        val stalledStream = object : InputStream() {
            override fun read(): Int {
                streamEntered.countDown()
                try {
                    releaseBlock.await(30, TimeUnit.SECONDS)
                } catch (_: InterruptedException) {
                    throw IOException("interrupted")
                }
                throw IOException("closed")
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int = read()

            override fun close() {
                streamClosed.countDown()
                releaseBlock.countDown()
            }
        }
        shadowOf(app.contentResolver).registerInputStream(uri, stalledStream)

        val testExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "test-qr-cancel").apply { isDaemon = true }
        }
        try {
            val deferred = async(Dispatchers.Default) {
                QrPhotoImporter.importFromUri(
                    context = app,
                    uri = uri,
                    timeoutMs = 10_000L,
                    executor = testExecutor,
                )
            }
            assertTrue("stalled read must start", streamEntered.await(2, TimeUnit.SECONDS))
            deferred.cancel()
            delay(50)
            assertTrue("caller cancellation must close stream", streamClosed.await(2, TimeUnit.SECONDS))
            var caughtCancellation = false
            try {
                deferred.await()
            } catch (_: CancellationException) {
                caughtCancellation = true
            }
            assertTrue("CancellationException must not be swallowed", caughtCancellation)
        } finally {
            releaseBlock.countDown()
            testExecutor.shutdownNow()
        }
    }

    @Test
    fun importFromUriTimeoutReturnsPromptlyWhenStreamCloseBlocksAndInterruptsWorkerFirst() = runBlocking {
        val authority = "tech.route.angelos.android.test.qrblockingclose"
        val uri = Uri.parse("content://$authority/blocking-close.png")
        val readEntered = CountDownLatch(1)
        val readInterrupted = CountDownLatch(1)
        val closeEntered = CountDownLatch(1)
        val releaseClose = CountDownLatch(1)
        val closeThreadName = AtomicReference<String?>(null)

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = null),
        )
        val blockingCloseStream = object : InputStream() {
            override fun read(): Int {
                readEntered.countDown()
                try {
                    CountDownLatch(1).await(30, TimeUnit.SECONDS)
                } catch (_: InterruptedException) {
                    readInterrupted.countDown()
                    throw IOException("interrupted")
                }
                return -1
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int = read()

            override fun close() {
                closeThreadName.set(Thread.currentThread().name)
                closeEntered.countDown()
                releaseClose.await(30, TimeUnit.SECONDS)
            }
        }
        shadowOf(app.contentResolver).registerInputStream(uri, blockingCloseStream)

        val testExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "test-qr-blocking-close-worker").apply { isDaemon = true }
        }
        val callerThreadName = Thread.currentThread().name
        try {
            val startNs = System.nanoTime()
            val result = QrPhotoImporter.importFromUri(
                context = app,
                uri = uri,
                timeoutMs = 200L,
                executor = testExecutor,
            )
            val elapsedMs = (System.nanoTime() - startNs) / 1_000_000L
            assertEquals(QrPhotoImportResult.UnreadablePhoto, result)
            assertTrue("stalled read should have started", readEntered.await(2, TimeUnit.SECONDS))
            assertTrue(
                "200ms timeout must not block on InputStream.close() (took ${elapsedMs}ms)",
                elapsedMs < 1_000L,
            )
            assertTrue("worker thread must be interrupted promptly", readInterrupted.await(2, TimeUnit.SECONDS))
            assertTrue("InputStream.close() must still run asynchronously on IO dispatcher", closeEntered.await(2, TimeUnit.SECONDS))
            assertNotEquals("InputStream.close() must not run on caller thread", callerThreadName, closeThreadName.get())
        } finally {
            releaseClose.countDown()
            testExecutor.shutdownNow()
        }
    }

    @Test
    fun importFromUriCallerCancellationDoesNotBlockOnBlockingStreamClose() = runBlocking {
        val authority = "tech.route.angelos.android.test.qrcancelblockingclose"
        val uri = Uri.parse("content://$authority/cancel-blocking-close.png")
        val readEntered = CountDownLatch(1)
        val readInterrupted = CountDownLatch(1)
        val closeEntered = CountDownLatch(1)
        val releaseClose = CountDownLatch(1)
        val closeThreadName = AtomicReference<String?>(null)

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = null),
        )
        val blockingCloseStream = object : InputStream() {
            override fun read(): Int {
                readEntered.countDown()
                try {
                    CountDownLatch(1).await(30, TimeUnit.SECONDS)
                } catch (_: InterruptedException) {
                    readInterrupted.countDown()
                    throw IOException("interrupted")
                }
                return -1
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int = read()

            override fun close() {
                closeThreadName.set(Thread.currentThread().name)
                closeEntered.countDown()
                releaseClose.await(30, TimeUnit.SECONDS)
            }
        }
        shadowOf(app.contentResolver).registerInputStream(uri, blockingCloseStream)

        val testExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "test-qr-cancel-blocking-close").apply { isDaemon = true }
        }
        try {
            val deferred = async(Dispatchers.Default) {
                QrPhotoImporter.importFromUri(
                    context = app,
                    uri = uri,
                    timeoutMs = 10_000L,
                    executor = testExecutor,
                )
            }
            assertTrue("stalled read must start", readEntered.await(2, TimeUnit.SECONDS))
            val cancellingThreadName = Thread.currentThread().name
            val cancelStartNs = System.nanoTime()
            deferred.cancel()
            val cancelElapsedMs = (System.nanoTime() - cancelStartNs) / 1_000_000L
            assertTrue(
                "cancelling thread must never block on InputStream.close() (took ${cancelElapsedMs}ms)",
                cancelElapsedMs < 500L,
            )
            assertTrue("worker must be interrupted immediately", readInterrupted.await(2, TimeUnit.SECONDS))
            assertTrue("stream close must be dispatched asynchronously", closeEntered.await(2, TimeUnit.SECONDS))
            assertNotEquals("close must not execute on cancelling thread", cancellingThreadName, closeThreadName.get())
            var caughtCancellation = false
            try {
                deferred.await()
            } catch (_: CancellationException) {
                caughtCancellation = true
            }
            assertTrue("CancellationException must propagate", caughtCancellation)
        } finally {
            releaseClose.countDown()
            testExecutor.shutdownNow()
        }
    }

    @Test
    fun importFromUriDestroysParsedSecretWhenCancelledRacingWithContinuationResume() = runBlocking {
        val dir = fixturesDir()
        val pngBytes = File(dir, "bootstrap.png").readBytes()
        val authority = "tech.route.angelos.android.test.qrresumerace"
        val uri = Uri.parse("content://$authority/bootstrap.png")

        ShadowContentResolver.registerProviderInternal(
            authority,
            FakeSizeProvider(declaredSize = pngBytes.size.toLong()),
        )
        shadowOf(app.contentResolver).registerInputStream(uri, ByteArrayInputStream(pngBytes))

        val parsedRef = AtomicReference<P2pPairingInput?>(null)
        val resumeQueued = CountDownLatch(1)
        val queuedResumes = LinkedBlockingQueue<Runnable>()
        val dispatchCount = AtomicInteger(0)
        // First dispatch starts importFromUri; subsequent dispatches (cont.resume) are queued so
        // we can cancel the coroutine AFTER cont.resume(outcome) was invoked and before resumption runs.
        val gatedDispatcher = object : CoroutineDispatcher() {
            override fun dispatch(context: CoroutineContext, block: Runnable) {
                if (dispatchCount.incrementAndGet() == 1) {
                    Dispatchers.Default.dispatch(context, block)
                } else {
                    queuedResumes.add(block)
                    resumeQueued.countDown()
                }
            }
        }
        val testExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "test-qr-resume-race").apply { isDaemon = true }
        }
        try {
            val deferred = async(gatedDispatcher) {
                QrPhotoImporter.importFromUri(
                    context = app,
                    uri = uri,
                    parser = { raw ->
                        tech.route.angelos.android.core.parseP2pPairingInput(raw).also { parsedRef.set(it) }
                    },
                    timeoutMs = 10_000L,
                    executor = testExecutor,
                )
            }
            // Wait until decode finished and cont.resume(outcome) queued resumption on gatedDispatcher.
            assertTrue("cont.resume must dispatch resumption", resumeQueued.await(5, TimeUnit.SECONDS))
            val parsed = requireNotNull(parsedRef.get())

            // Cancel BEFORE the queued resumption runs -> onCancellation in cont.resume(outcome) { ... }
            // MUST destroy the parsed secret deterministically.
            deferred.cancel()
            while (true) {
                val next = queuedResumes.poll(100, TimeUnit.MILLISECONDS) ?: break
                next.run()
            }
            var caughtCancellation = false
            try {
                deferred.await()
            } catch (_: CancellationException) {
                caughtCancellation = true
            }
            assertTrue(caughtCancellation)

            var destroyed = false
            try {
                parsed.secret.reveal()
            } catch (_: IllegalStateException) {
                destroyed = true
            }
            assertTrue("parsed secret must be destroyed when cancellation races with cont.resume", destroyed)
        } finally {
            while (true) {
                val next = queuedResumes.poll() ?: break
                runCatching { next.run() }
            }
            testExecutor.shutdownNow()
        }
    }

    @Test
    fun readBoundedBytesHandlesPreSizedDeclaredSizeShorterLongerAndExactCap() {
        val payload = ByteArray(40_000) { idx -> (idx * 31 + 7).toByte() }

        // 1. Exact declared size -> pre-sized exact buffer returned with identical bytes.
        val exact = QrPhotoImporter.readBoundedBytes(
            stream = ByteArrayInputStream(payload),
            maxInputBytes = 64_000L,
            declaredSize = payload.size.toLong(),
        )
        assertArrayEquals(payload, exact)

        // 2. Exact cap boundary (payload.size == maxInputBytes), both with declaredSize and null.
        val atCapDeclared = QrPhotoImporter.readBoundedBytes(
            stream = ByteArrayInputStream(payload),
            maxInputBytes = payload.size.toLong(),
            declaredSize = payload.size.toLong(),
        )
        assertArrayEquals(payload, atCapDeclared)
        val atCapUnknown = QrPhotoImporter.readBoundedBytes(
            stream = ByteArrayInputStream(payload),
            maxInputBytes = payload.size.toLong(),
            declaredSize = null,
        )
        assertArrayEquals(payload, atCapUnknown)

        // 3. Exceeding cap by 1 byte -> returns null regardless of declaredSize.
        assertNull(
            QrPhotoImporter.readBoundedBytes(
                stream = ByteArrayInputStream(payload),
                maxInputBytes = payload.size.toLong() - 1L,
                declaredSize = payload.size.toLong() - 1L,
            ),
        )
        assertNull(
            QrPhotoImporter.readBoundedBytes(
                stream = ByteArrayInputStream(payload),
                maxInputBytes = payload.size.toLong() - 1L,
                declaredSize = null,
            ),
        )

        // 4. Provider declares larger size than actual stream (within cap) -> trimmed cleanly.
        val shorter = QrPhotoImporter.readBoundedBytes(
            stream = ByteArrayInputStream(payload),
            maxInputBytes = 64_000L,
            declaredSize = 60_000L,
        )
        assertArrayEquals(payload, shorter)

        // 5. Provider declares smaller size than actual stream (within cap) -> grows cleanly up to cap.
        val longer = QrPhotoImporter.readBoundedBytes(
            stream = ByteArrayInputStream(payload),
            maxInputBytes = 64_000L,
            declaredSize = 128L,
        )
        assertArrayEquals(payload, longer)

        // 6. Non-positive declared sizes (-1, 0) fall back safely.
        assertArrayEquals(
            payload,
            QrPhotoImporter.readBoundedBytes(ByteArrayInputStream(payload), 64_000L, declaredSize = -1L),
        )
        assertArrayEquals(
            payload,
            QrPhotoImporter.readBoundedBytes(ByteArrayInputStream(payload), 64_000L, declaredSize = 0L),
        )
    }
}
