package tech.route.angelos.android.ui

import android.graphics.ImageFormat
import android.graphics.Rect
import android.media.Image
import android.os.Looper
import androidx.camera.core.ImageInfo
import androidx.camera.core.ImageProxy
import androidx.camera.core.SurfaceRequest
import androidx.camera.core.impl.TagBundle
import androidx.camera.core.impl.utils.ExifData
import androidx.camera.viewfinder.core.ImplementationMode
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.platform.QrCodeDecoder
import tech.route.angelos.android.platform.QrLuminanceFrame
import tech.route.angelos.android.platform.QrScanFrameOutcome
import tech.route.angelos.android.platform.QrScanSessionController
import java.io.File
import java.nio.ByteBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import javax.imageio.ImageIO
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Robolectric lifecycle, binding, viewfinder-mode, executor-shutdown, and button-label tests for
 * [QrCameraScanner] (codex 2, agy 2/3/4, claude 6/8).
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class QrCameraScannerTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private class FakeLifecycleOwner(initial: Lifecycle.State) : LifecycleOwner {
        val registry = LifecycleRegistry(this).apply { currentState = initial }
        override val lifecycle: Lifecycle get() = registry
    }

    private fun loadFixtureFrame(name: String): QrLuminanceFrame {
        val dir = listOf(
            File("../../../core/tests/fixtures/qr").canonicalFile,
            File("core/tests/fixtures/qr").canonicalFile,
        ).firstOrNull { it.isDirectory }
            ?: error("Could not locate core/tests/fixtures/qr")
        val img = ImageIO.read(File(dir, "$name.png"))
        val argb = IntArray(img.width * img.height)
        img.getRGB(0, 0, img.width, img.height, argb, 0, img.width)
        return QrCodeDecoder.argbToLuminanceFrame(argb, img.width, img.height)
    }

    private fun fakeImageProxy(
        frame: QrLuminanceFrame,
        closedFlag: AtomicBoolean = AtomicBoolean(false),
    ): ImageProxy {
        val buffer = ByteBuffer.allocateDirect(frame.luma.size).apply {
            put(frame.luma)
            rewind()
        }
        val plane = object : ImageProxy.PlaneProxy {
            override val rowStride: Int get() = frame.width
            override val pixelStride: Int get() = 1
            override val buffer: ByteBuffer get() = buffer
        }
        val info = object : ImageInfo {
            override fun getTagBundle(): TagBundle = TagBundle.emptyBundle()
            override fun getTimestamp(): Long = 0L
            override fun getRotationDegrees(): Int = 0
            override fun populateExifData(exifBuilder: ExifData.Builder) = Unit
        }
        return object : ImageProxy {
            private var crop = Rect(0, 0, frame.width, frame.height)
            override fun close() { closedFlag.set(true) }
            override val cropRect: Rect get() = crop
            override fun setCropRect(rect: Rect?) { if (rect != null) crop = rect }
            override val format: Int get() = ImageFormat.YUV_420_888
            override val height: Int get() = frame.height
            override val width: Int get() = frame.width
            override fun getPlanes(): Array<ImageProxy.PlaneProxy> = arrayOf(plane)
            override fun getImageInfo(): ImageInfo = info
            @androidx.camera.core.ExperimentalGetImage
            override fun getImage(): Image? = null
        }
    }

    @Test
    fun viewfinderUsesEmbeddedModeForFlagSecureDialog() {
        assertEquals(
            "CameraXViewfinder must use EMBEDDED (TextureView) inside the FLAG_SECURE dialog",
            ImplementationMode.EMBEDDED,
            QR_VIEWFINDER_IMPLEMENTATION_MODE,
        )
    }

    @Test
    fun scannerRequestsProviderOnceBindsOnceReusesOnResumeAndRelabelsManualButton() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val providerRequestCount = AtomicInteger(0)
        val bindCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val closed = AtomicBoolean(false)
        var shown by mutableStateOf(true)

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle {
                bindCount.incrementAndGet()
                return object : QrCameraBoundHandle {
                    override val hasFlashUnit: Boolean = false
                    override fun enableTorch(enabled: Boolean) = Unit
                    override fun unbind() { unbindCount.incrementAndGet() }
                }
            }

            override fun unbindAll() = Unit
        }

        val requester = QrCameraProviderRequester { _, onReady, _ ->
            providerRequestCount.incrementAndGet()
            // Simulate ProcessCameraProvider.getInstance asynchronous MainExecutor callback.
            compose.activity.mainExecutor.execute { onReady(fakeProvider) }
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {},
                                        onChoosePhoto = {},
                                        onClose = {
                                            closed.set(true)
                                            shown = false
                                        },
                                        providerRequester = requester,
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()

        // 1. Opening when already RESUMED requests provider ONCE and binds ONCE (no double bind!).
        assertEquals("provider must be requested exactly once on open", 1, providerRequestCount.get())
        assertEquals("camera must be bound exactly once on open", 1, bindCount.get())

        // 2. Background (ON_PAUSE -> ON_STOP) unbinds; resume re-binds using cached provider without re-requesting.
        compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.STARTED }
        compose.waitForIdle()
        assertTrue("background pause must unbind camera", unbindCount.get() >= 1)

        compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.CREATED }
        compose.waitForIdle()

        compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.RESUMED }
        compose.waitForIdle()
        assertEquals("resume must reuse cached provider without requesting again", 1, providerRequestCount.get())
        assertEquals("resume must bind camera once more", 2, bindCount.get())

        // 3. Manual entry button has accurate label ("Enter manually", not "Paste code") and closes scanner.
        val enterManuallyLabel = compose.activity.getString(R.string.gateway_p2p_qr_enter_manually)
        assertEquals("Enter manually", enterManuallyLabel)
        compose.onNodeWithText(enterManuallyLabel).assertIsDisplayed().performClick()
        compose.waitForIdle()
        assertTrue("tapping Enter manually must close scanner", closed.get())
    }

    @Test
    fun queuedMainThreadScanDeliveryIsDroppedIfDismissedBeforeMainLooperRuns() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val scannedCount = AtomicInteger(0)
        val controllerRef = AtomicReference<QrScanSessionController?>(null)
        val parsedRef = AtomicReference<P2pPairingInput?>(null)
        var shown by mutableStateOf(true)
        val frame = loadFixtureFrame("minimal")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle = object : QrCameraBoundHandle {
                override val hasFlashUnit: Boolean = false
                override fun enableTorch(enabled: Boolean) = Unit
                override fun unbind() = Unit
            }

            override fun unbindAll() = Unit
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = { scannedCount.incrementAndGet() },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        sessionControllerFactory = { onValid, onUnbind ->
                                            QrScanSessionController(
                                                parser = { raw ->
                                                    tech.route.angelos.android.core.parseP2pPairingInput(raw)
                                                        .also { parsedRef.set(it) }
                                                },
                                                onValidInput = onValid,
                                                onUnbindCamera = onUnbind,
                                            ).also { controllerRef.set(it) }
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()

        val controller = requireNotNull(controllerRef.get())
        val backDispatcher = compose.activity.onBackPressedDispatcher

        // Run a valid scan on a background thread so onValidInput posts to mainHandler without running immediately.
        val worker = Thread { controller.processFrame(frame) }
        worker.start()
        worker.join(5_000)

        // Synchronously trigger BackHandler dismiss on the main thread BEFORE the main Looper drains
        // the queued scan callback (capturing backDispatcher earlier avoids ActivityScenario idling).
        backDispatcher.onBackPressed()
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()

        assertEquals("queued scan result must be dropped after Back dismiss", 0, scannedCount.get())
        // Undelivered secret must also have been destroyed.
        val parsed = requireNotNull(parsedRef.get())
        var destroyed = false
        try {
            parsed.secret.reveal()
        } catch (_: IllegalStateException) {
            destroyed = true
        }
        assertTrue("dropped scan secret must be destroyed", destroyed)
    }

    @Test
    fun queuedMainThreadScanDeliveryIsDroppedIfPausedBeforeMainLooperRuns() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val scannedCount = AtomicInteger(0)
        val controllerRef = AtomicReference<QrScanSessionController?>(null)
        val parsedRef = AtomicReference<P2pPairingInput?>(null)
        var shown by mutableStateOf(true)
        val frame = loadFixtureFrame("minimal")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle = object : QrCameraBoundHandle {
                override val hasFlashUnit: Boolean = false
                override fun enableTorch(enabled: Boolean) = Unit
                override fun unbind() = Unit
            }

            override fun unbindAll() = Unit
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = { scannedCount.incrementAndGet() },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        sessionControllerFactory = { onValid, onUnbind ->
                                            QrScanSessionController(
                                                parser = { raw ->
                                                    tech.route.angelos.android.core.parseP2pPairingInput(raw)
                                                        .also { parsedRef.set(it) }
                                                },
                                                onValidInput = onValid,
                                                onUnbindCamera = onUnbind,
                                            ).also { controllerRef.set(it) }
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()

        val controller = requireNotNull(controllerRef.get())
        val worker = Thread { controller.processFrame(frame) }
        worker.start()
        worker.join(5_000)

        // Synchronously fire ON_PAUSE on the main thread BEFORE the main Looper runs the queued callback.
        fakeOwner.registry.currentState = Lifecycle.State.STARTED
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()

        assertEquals("queued scan result must be dropped after ON_PAUSE", 0, scannedCount.get())
        val parsed = requireNotNull(parsedRef.get())
        var destroyed = false
        try {
            parsed.secret.reveal()
        } catch (_: IllegalStateException) {
            destroyed = true
        }
        assertTrue("dropped paused scan secret must be destroyed", destroyed)
        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
    }

    @Test
    fun disposeShutsDownExecutorGracefullyWithoutInterruptingInFlightAndClosesQueuedImageProxy() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        var shown by mutableStateOf(true)
        val analyzeCallbackRef = AtomicReference<((ImageProxy) -> Unit)?>(null)
        val executorRef = AtomicReference<ExecutorService?>(null)
        val inFlightStarted = CountDownLatch(1)
        val releaseInFlight = CountDownLatch(1)
        val inFlightFinished = CountDownLatch(1)
        val inFlightInterrupted = AtomicBoolean(false)

        val testExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "test-qr-graceful").apply { isDaemon = true }
        }.also { executorRef.set(it) }

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle {
                analyzeCallbackRef.set(onAnalyzeImageProxy)
                return object : QrCameraBoundHandle {
                    override val hasFlashUnit: Boolean = false
                    override fun enableTorch(enabled: Boolean) = Unit
                    override fun unbind() = Unit
                }
            }

            override fun unbindAll() = Unit
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {},
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        analysisExecutorFactory = { testExecutor },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()

        val analyzer = requireNotNull(analyzeCallbackRef.get())
        val queuedClosed = AtomicBoolean(false)
        val queuedProxy = fakeImageProxy(loadFixtureFrame("minimal"), closedFlag = queuedClosed)

        // 1. Occupy the single analyzer thread with an in-flight task, and queue a second ImageProxy behind it.
        testExecutor.execute {
            inFlightStarted.countDown()
            try {
                assertTrue(releaseInFlight.await(5, TimeUnit.SECONDS))
            } catch (_: InterruptedException) {
                inFlightInterrupted.set(true)
            } finally {
                inFlightFinished.countDown()
            }
        }
        testExecutor.execute { analyzer(queuedProxy) }
        assertTrue(inFlightStarted.await(5, TimeUnit.SECONDS))

        // 2. Dispose QrCameraScanner -> must call graceful shutdown(), NOT shutdownNow().
        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
        assertTrue("executor must be shut down on dispose", testExecutor.isShutdown)

        // Release in-flight task and verify it was NOT interrupted AND queued ImageProxy was still closed!
        releaseInFlight.countDown()
        assertTrue(inFlightFinished.await(5, TimeUnit.SECONDS))
        assertTrue("executor must terminate cleanly after draining", testExecutor.awaitTermination(5, TimeUnit.SECONDS))
        assertFalse("in-flight analyzer frame must NOT be interrupted by shutdownNow", inFlightInterrupted.get())
        assertTrue("queued ImageProxy must still have close() invoked during graceful shutdown", queuedClosed.get())
    }

    @Test
    fun validScanDeliversOnceOnMainThreadWhenScannerRemainsActiveAndResumed() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val scanned = AtomicReference<P2pPairingInput?>(null)
        val scannedCount = AtomicInteger(0)
        val controllerRef = AtomicReference<QrScanSessionController?>(null)
        var shown by mutableStateOf(true)
        val frame = loadFixtureFrame("bootstrap")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle = object : QrCameraBoundHandle {
                override val hasFlashUnit: Boolean = false
                override fun enableTorch(enabled: Boolean) = Unit
                override fun unbind() = Unit
            }

            override fun unbindAll() = Unit
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {
                                            scannedCount.incrementAndGet()
                                            scanned.set(it)
                                        },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        sessionControllerFactory = { onValid, onUnbind ->
                                            QrScanSessionController(
                                                onValidInput = onValid,
                                                onUnbindCamera = onUnbind,
                                            ).also { controllerRef.set(it) }
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()

        val controller = requireNotNull(controllerRef.get())
        val worker = Thread { controller.processFrame(frame) }
        worker.start()
        worker.join(5_000)
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()

        assertEquals("active resumed scanner must deliver valid scan exactly once", 1, scannedCount.get())
        assertNotNull(scanned.get())
        scanned.get()!!.secret.destroy()
        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
    }

    @Test
    fun analyzeImageProxyDropsFrameCapturedBeforeBackgroundResumeDuringPixelExtraction() {
        val frame = loadFixtureFrame("minimal")
        val validCount = AtomicInteger(0)
        val closedFlag = AtomicBoolean(false)
        val extractionEntered = CountDownLatch(1)
        val releaseExtraction = CountDownLatch(1)
        val outcomeRef = AtomicReference<QrScanFrameOutcome?>(null)
        val controller = QrScanSessionController(
            onValidInput = { validCount.incrementAndGet() },
            onUnbindCamera = {},
        )

        val buffer = ByteBuffer.allocateDirect(frame.luma.size).apply {
            put(frame.luma)
            rewind()
        }
        val plane = object : ImageProxy.PlaneProxy {
            override val rowStride: Int get() = frame.width
            override val pixelStride: Int get() = 1
            override val buffer: ByteBuffer
                get() {
                    // Pause right after activeGeneration() was captured, during pixel extraction.
                    extractionEntered.countDown()
                    assertTrue(releaseExtraction.await(5, TimeUnit.SECONDS))
                    return buffer
                }
        }
        val info = object : ImageInfo {
            override fun getTagBundle(): TagBundle = TagBundle.emptyBundle()
            override fun getTimestamp(): Long = 0L
            override fun getRotationDegrees(): Int = 0
            override fun populateExifData(exifBuilder: ExifData.Builder) = Unit
        }
        val pausedProxy = object : ImageProxy {
            private var crop = Rect(0, 0, frame.width, frame.height)
            override fun close() { closedFlag.set(true) }
            override val cropRect: Rect get() = crop
            override fun setCropRect(rect: Rect?) { if (rect != null) crop = rect }
            override val format: Int get() = ImageFormat.YUV_420_888
            override val height: Int get() = frame.height
            override val width: Int get() = frame.width
            override fun getPlanes(): Array<ImageProxy.PlaneProxy> = arrayOf(plane)
            override fun getImageInfo(): ImageInfo = info
            @androidx.camera.core.ExperimentalGetImage
            override fun getImage(): Image? = null
        }

        val worker = Thread {
            analyzeImageProxy(pausedProxy, controller) { _, outcome ->
                outcomeRef.set(outcome)
            }
        }
        worker.start()
        assertTrue("pixel extraction must start", extractionEntered.await(5, TimeUnit.SECONDS))

        // Background + resume while pixel extraction is paused -> generation advances to a new session!
        controller.onBackground()
        assertTrue(controller.onForegroundResume())

        // Release old frame -> MUST be dropped and ImageProxy MUST still be closed.
        releaseExtraction.countDown()
        worker.join(5_000)

        assertEquals(QrScanFrameOutcome.Dropped, outcomeRef.get())
        assertEquals("late frame from previous session must never deliver", 0, validCount.get())
        assertFalse(controller.isCompleted)
        assertTrue("ImageProxy must still be closed", closedFlag.get())
    }

    @Test
    fun scannerRebindsAndRestartsAnalysisOnResumeAfterOnPauseDropsUndeliveredScan() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val bindCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val scannedCount = AtomicInteger(0)
        val delivered = AtomicReference<P2pPairingInput?>(null)
        val controllerRef = AtomicReference<QrScanSessionController?>(null)
        val firstParsedRef = AtomicReference<P2pPairingInput?>(null)
        var shown by mutableStateOf(true)
        val frameA = loadFixtureFrame("minimal")
        val frameB = loadFixtureFrame("bootstrap")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle {
                bindCount.incrementAndGet()
                return object : QrCameraBoundHandle {
                    override val hasFlashUnit: Boolean = false
                    override fun enableTorch(enabled: Boolean) = Unit
                    override fun unbind() { unbindCount.incrementAndGet() }
                }
            }

            override fun unbindAll() = Unit
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {
                                            scannedCount.incrementAndGet()
                                            delivered.set(it)
                                        },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        sessionControllerFactory = { onValid, onUnbind ->
                                            QrScanSessionController(
                                                parser = { raw ->
                                                    tech.route.angelos.android.core.parseP2pPairingInput(raw).also {
                                                        firstParsedRef.compareAndSet(null, it)
                                                    }
                                                },
                                                onValidInput = onValid,
                                                onUnbindCamera = onUnbind,
                                            ).also { controllerRef.set(it) }
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()
        assertEquals("initial bind", 1, bindCount.get())

        val controller = requireNotNull(controllerRef.get())
        // 1. Analyzer latches a valid scan and posts main-thread delivery.
        val worker1 = Thread { controller.processFrame(frameA) }
        worker1.start()
        worker1.join(5_000)

        // 2. ON_PAUSE fires BEFORE the main-thread delivery runs -> drops undelivered scan and unbinds.
        fakeOwner.registry.currentState = Lifecycle.State.STARTED
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()
        assertEquals("undelivered scan dropped on ON_PAUSE", 0, scannedCount.get())
        assertTrue("camera must unbind on ON_PAUSE", unbindCount.get() >= 1)
        val droppedFirst = requireNotNull(firstParsedRef.get())
        var firstDestroyed = false
        try {
            droppedFirst.secret.reveal()
        } catch (_: IllegalStateException) {
            firstDestroyed = true
        }
        assertTrue("dropped scan secret must be destroyed", firstDestroyed)

        // 3. ON_RESUME MUST rebind camera and restart analysis (never stay stuck black!).
        compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.RESUMED }
        compose.waitForIdle()
        assertEquals("scanner must rebind on ON_RESUME after ON_PAUSE dropped undelivered scan", 2, bindCount.get())

        // 4. Fresh scan after resume delivers cleanly.
        val worker2 = Thread { controller.processFrame(frameB) }
        worker2.start()
        worker2.join(5_000)
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()
        assertEquals("fresh scan after resume must deliver", 1, scannedCount.get())
        val deliveredInput = requireNotNull(delivered.get())
        deliveredInput.secret.destroy()
        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
    }

    @Test
    fun delayedCompletionUnbindMustNotDetachResumedCamera() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val completionEntered = CountDownLatch(1)
        val releaseCompletion = CountDownLatch(1)
        val bindCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val unbindAllCount = AtomicInteger(0)
        val scannedCount = AtomicInteger(0)
        val delivered = AtomicReference<P2pPairingInput?>(null)
        val controllerRef = AtomicReference<QrScanSessionController?>(null)
        val firstParsedRef = AtomicReference<P2pPairingInput?>(null)
        var shown by mutableStateOf(true)
        val frameA = loadFixtureFrame("minimal")
        val frameB = loadFixtureFrame("bootstrap")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle {
                bindCount.incrementAndGet()
                return object : QrCameraBoundHandle {
                    override val hasFlashUnit: Boolean = false
                    override fun enableTorch(enabled: Boolean) = Unit
                    override fun unbind() { unbindCount.incrementAndGet() }
                }
            }

            override fun unbindAll() { unbindAllCount.incrementAndGet() }
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {
                                            scannedCount.incrementAndGet()
                                            delivered.set(it)
                                        },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        sessionControllerFactory = { onValid, onUnbind ->
                                            QrScanSessionController(
                                                parser = { raw ->
                                                    tech.route.angelos.android.core.parseP2pPairingInput(raw).also {
                                                        firstParsedRef.compareAndSet(null, it)
                                                    }
                                                },
                                                onValidInput = onValid,
                                                onUnbindCamera = { generation ->
                                                    if (Thread.currentThread().name == "delayed-completion") {
                                                        completionEntered.countDown()
                                                        check(releaseCompletion.await(10, TimeUnit.SECONDS))
                                                    }
                                                    onUnbind(generation)
                                                },
                                            ).also { controllerRef.set(it) }
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()
        assertEquals("initial bind", 1, bindCount.get())

        val controller = requireNotNull(controllerRef.get())
        val worker = Thread({ controller.processFrame(frameA) }, "delayed-completion")
        try {
            worker.start()
            assertTrue("completion unbind callback must enter before pause/resume", completionEntered.await(5, TimeUnit.SECONDS))

            // Pause then resume while the prior completion worker is still paused before unbinding.
            compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.STARTED }
            compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.RESUMED }
            compose.waitForIdle()
            assertEquals("resume must bind a fresh camera", 2, bindCount.get())
            val unbindsAfterResume = unbindCount.get()
            val unbindAllsAfterResume = unbindAllCount.get()
            assertEquals("only the pre-pause camera should have been unbound", 1, unbindsAfterResume)

            // Release the delayed completion worker; its stale teardown must NOT detach the resumed camera.
            releaseCompletion.countDown()
            worker.join(5_000)
            shadowOf(Looper.getMainLooper()).idle()
            compose.waitForIdle()
            assertEquals("old completion must not deliver", 0, scannedCount.get())
            assertEquals(
                "old completion must not unbind the fresh resumed camera",
                unbindsAfterResume,
                unbindCount.get(),
            )
            assertEquals(
                "old completion must not invoke unbindAll after resume",
                unbindAllsAfterResume,
                unbindAllCount.get(),
            )
            val droppedFirst = requireNotNull(firstParsedRef.get())
            var firstDestroyed = false
            try {
                droppedFirst.secret.reveal()
            } catch (_: IllegalStateException) {
                firstDestroyed = true
            }
            assertTrue("dropped pre-pause scan secret must be destroyed", firstDestroyed)

            // Fresh scan on the resumed camera still completes and delivers cleanly.
            val worker2 = Thread { controller.processFrame(frameB) }
            worker2.start()
            worker2.join(5_000)
            shadowOf(Looper.getMainLooper()).idle()
            compose.waitForIdle()
            assertEquals("fresh scan after resume must deliver", 1, scannedCount.get())
            requireNotNull(delivered.get()).secret.destroy()
        } finally {
            releaseCompletion.countDown()
            worker.join(5_000)
            compose.runOnUiThread { shown = false }
            compose.waitForIdle()
        }
    }

    @Test
    fun delayedCompletionUnbindFromEarlierGenerationDoesNotTouchSubsequentStoppedSession() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val gen1Entered = CountDownLatch(1)
        val releaseGen1 = CountDownLatch(1)
        val gen2Entered = CountDownLatch(1)
        val releaseGen2 = CountDownLatch(1)
        val bindCount = AtomicInteger(0)
        val unbindCount = AtomicInteger(0)
        val unbindAllCount = AtomicInteger(0)
        val scannedCount = AtomicInteger(0)
        val delivered = AtomicReference<P2pPairingInput?>(null)
        val controllerRef = AtomicReference<QrScanSessionController?>(null)
        var shown by mutableStateOf(true)
        val frameA = loadFixtureFrame("minimal")
        val frameB = loadFixtureFrame("bootstrap")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle {
                bindCount.incrementAndGet()
                return object : QrCameraBoundHandle {
                    override val hasFlashUnit: Boolean = false
                    override fun enableTorch(enabled: Boolean) = Unit
                    override fun unbind() { unbindCount.incrementAndGet() }
                }
            }

            override fun unbindAll() { unbindAllCount.incrementAndGet() }
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {
                                            scannedCount.incrementAndGet()
                                            delivered.set(it)
                                        },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                        sessionControllerFactory = { onValid, onUnbind ->
                                            QrScanSessionController(
                                                onValidInput = onValid,
                                                onUnbindCamera = { generation ->
                                                    when (Thread.currentThread().name) {
                                                        "delayed-completion-gen1" -> {
                                                            gen1Entered.countDown()
                                                            check(releaseGen1.await(10, TimeUnit.SECONDS))
                                                        }
                                                        "delayed-completion-gen2" -> {
                                                            gen2Entered.countDown()
                                                            check(releaseGen2.await(10, TimeUnit.SECONDS))
                                                        }
                                                    }
                                                    onUnbind(generation)
                                                },
                                            ).also { controllerRef.set(it) }
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()
        assertEquals(1, bindCount.get())

        val controller = requireNotNull(controllerRef.get())
        val worker1 = Thread({ controller.processFrame(frameA) }, "delayed-completion-gen1")
        val worker2 = Thread({ controller.processFrame(frameB) }, "delayed-completion-gen2")
        try {
            // 1. Gen 1 latches completion and pauses before posting its teardown.
            worker1.start()
            assertTrue(gen1Entered.await(5, TimeUnit.SECONDS))

            // 2. Pause -> resume binds camera #2 on a newer generation.
            compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.STARTED }
            compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.RESUMED }
            compose.waitForIdle()
            assertEquals(2, bindCount.get())
            val unbindsBeforeGen2 = unbindCount.get()
            val unbindAllsBeforeGen2 = unbindAllCount.get()

            // 3. Gen 2 latches completion (so controller.isStopped == true) and pauses before unbinding.
            worker2.start()
            assertTrue(gen2Entered.await(5, TimeUnit.SECONDS))
            assertTrue("controller is stopped on generation N+1", controller.isStopped)

            // 4. Release Gen 1's stale teardown: generation token mismatch must prevent it from touching camera #2
            //    even though controller.isStopped is true.
            releaseGen1.countDown()
            worker1.join(5_000)
            shadowOf(Looper.getMainLooper()).idle()
            compose.waitForIdle()
            assertEquals(
                "teardown from generation N must not unbind camera of stopped generation N+1",
                unbindsBeforeGen2,
                unbindCount.get(),
            )
            assertEquals(
                "teardown from generation N must not call unbindAll on stopped generation N+1",
                unbindAllsBeforeGen2,
                unbindAllCount.get(),
            )

            // 5. Release Gen 2's own teardown: matching generation unbinds camera #2 and delivers frameB.
            releaseGen2.countDown()
            worker2.join(5_000)
            shadowOf(Looper.getMainLooper()).idle()
            compose.waitForIdle()
            assertEquals(unbindsBeforeGen2 + 1, unbindCount.get())
            assertEquals(1, scannedCount.get())
            requireNotNull(delivered.get()).secret.destroy()
        } finally {
            releaseGen1.countDown()
            releaseGen2.countDown()
            worker1.join(5_000)
            worker2.join(5_000)
            compose.runOnUiThread { shown = false }
            compose.waitForIdle()
        }
    }

    @Test
    fun queuedAnalyzerTaskFromPriorBindMustNotCrossPauseResumeIntoNewSession() {
        val fakeOwner = FakeLifecycleOwner(Lifecycle.State.RESUMED)
        val bindCount = AtomicInteger(0)
        val scannedCount = AtomicInteger(0)
        val delivered = AtomicReference<P2pPairingInput?>(null)
        val analyzers = java.util.concurrent.CopyOnWriteArrayList<(ImageProxy) -> Unit>()
        var shown by mutableStateOf(true)
        val frameA = loadFixtureFrame("minimal")
        val frameB = loadFixtureFrame("bootstrap")

        val fakeProvider = object : QrCameraProviderHandle {
            override fun bind(
                lifecycleOwner: LifecycleOwner,
                executor: ExecutorService,
                shouldRejectSurface: () -> Boolean,
                onSurfaceRequest: (SurfaceRequest) -> Unit,
                onAnalyzeImageProxy: (ImageProxy) -> Unit,
            ): QrCameraBoundHandle {
                bindCount.incrementAndGet()
                analyzers.add(onAnalyzeImageProxy)
                return object : QrCameraBoundHandle {
                    override val hasFlashUnit: Boolean = false
                    override fun enableTorch(enabled: Boolean) = Unit
                    override fun unbind() = Unit
                }
            }

            override fun unbindAll() = Unit
        }

        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            if (shown) {
                                CompositionLocalProvider(LocalLifecycleOwner provides fakeOwner) {
                                    QrCameraScanner(
                                        isCompact = false,
                                        onScanned = {
                                            scannedCount.incrementAndGet()
                                            delivered.set(it)
                                        },
                                        onChoosePhoto = {},
                                        onClose = { shown = false },
                                        providerRequester = QrCameraProviderRequester { _, onReady, _ ->
                                            onReady(fakeProvider)
                                        },
                                    )
                                }
                            }
                        }
                    }
                },
            )
        }
        compose.waitForIdle()
        assertEquals("initial bind", 1, bindCount.get())
        assertEquals(1, analyzers.size)
        val bind1Analyzer = analyzers[0]

        // Pause and resume so camera rebinds on a fresh generation (Bind #2).
        compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.STARTED }
        compose.runOnUiThread { fakeOwner.registry.currentState = Lifecycle.State.RESUMED }
        compose.waitForIdle()
        assertEquals("resume must rebind camera", 2, bindCount.get())
        assertEquals(2, analyzers.size)
        val bind2Analyzer = analyzers[1]

        // A task already queued on analysisExecutor from Bind #1 starts running AFTER ON_RESUME:
        // it must short-circuit BEFORE pixel extraction, still close its ImageProxy, and NOT deliver.
        val staleClosed = AtomicBoolean(false)
        val stalePlanesAccessed = AtomicBoolean(false)
        val staleBase = fakeImageProxy(frameA, closedFlag = staleClosed)
        val staleProxy = object : ImageProxy by staleBase {
            override fun getPlanes(): Array<ImageProxy.PlaneProxy> {
                stalePlanesAccessed.set(true)
                return staleBase.planes
            }
        }
        val staleWorker = Thread { bind1Analyzer(staleProxy) }
        staleWorker.start()
        staleWorker.join(5_000)
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()

        assertTrue("stale ImageProxy must still be closed", staleClosed.get())
        assertFalse(
            "queued prior-bind analyzer must short-circuit before pixel extraction",
            stalePlanesAccessed.get(),
        )
        assertEquals("queued prior-bind frame must not deliver into resumed session", 0, scannedCount.get())

        // Bind #2's own analyzer callback still decodes and delivers cleanly.
        val freshClosed = AtomicBoolean(false)
        val freshProxy = fakeImageProxy(frameB, closedFlag = freshClosed)
        val freshWorker = Thread { bind2Analyzer(freshProxy) }
        freshWorker.start()
        freshWorker.join(5_000)
        shadowOf(Looper.getMainLooper()).idle()
        compose.waitForIdle()

        assertTrue("fresh ImageProxy must be closed", freshClosed.get())
        assertEquals("resumed bind analyzer must deliver fresh frame", 1, scannedCount.get())
        requireNotNull(delivered.get()).secret.destroy()
        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
    }
}
