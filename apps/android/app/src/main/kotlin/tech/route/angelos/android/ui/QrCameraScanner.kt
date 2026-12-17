package tech.route.angelos.android.ui

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Size
import androidx.activity.compose.BackHandler
import androidx.camera.compose.CameraXViewfinder
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.SurfaceRequest
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.viewfinder.core.ImplementationMode
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.compose.LocalLifecycleOwner
import tech.route.angelos.android.R
import tech.route.angelos.android.core.P2pInviteSecret
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.platform.QrCodeDecoder
import tech.route.angelos.android.platform.QrLuminanceFrame
import tech.route.angelos.android.platform.QrScanFrameOutcome
import tech.route.angelos.android.platform.QrScanSessionController
import tech.route.angelos.android.platform.SecureWindow
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicReference

internal const val QR_SCANNER_VIEW_TAG = "p2p-qr-scanner"
internal const val QR_SCANNER_STATUS_TAG = "p2p-qr-scanner-status"

/**
 * Use [ImplementationMode.EMBEDDED] (`TextureView`) so the camera preview renders inside the
 * Dialog's own `FLAG_SECURE` window surface (and respects rounded-corner clipping on tablets)
 * rather than a separate `SurfaceView` layer created with `setSecure(false)`.
 */
internal val QR_VIEWFINDER_IMPLEMENTATION_MODE: ImplementationMode = ImplementationMode.EMBEDDED

internal interface QrCameraBoundHandle {
    val hasFlashUnit: Boolean
    fun enableTorch(enabled: Boolean)
    fun unbind()
}

internal interface QrCameraProviderHandle {
    fun bind(
        lifecycleOwner: LifecycleOwner,
        executor: ExecutorService,
        shouldRejectSurface: () -> Boolean,
        onSurfaceRequest: (SurfaceRequest) -> Unit,
        onAnalyzeImageProxy: (ImageProxy) -> Unit,
    ): QrCameraBoundHandle?

    fun unbindAll()
}

internal fun interface QrCameraProviderRequester {
    fun request(
        appContext: Context,
        onReady: (QrCameraProviderHandle) -> Unit,
        onError: () -> Unit,
    )
}

internal object DefaultQrCameraProviderRequester : QrCameraProviderRequester {
    override fun request(
        appContext: Context,
        onReady: (QrCameraProviderHandle) -> Unit,
        onError: () -> Unit,
    ) {
        val future = try {
            ProcessCameraProvider.getInstance(appContext)
        } catch (_: Throwable) {
            onError()
            return
        }
        future.addListener(
            {
                val provider = try {
                    future.get()
                } catch (_: Throwable) {
                    onError()
                    return@addListener
                }
                onReady(ProcessCameraProviderHandle(provider))
            },
            ContextCompat.getMainExecutor(appContext),
        )
    }
}

private class ProcessCameraProviderHandle(
    private val provider: ProcessCameraProvider,
) : QrCameraProviderHandle {
    private var activeAnalysis: ImageAnalysis? = null

    override fun bind(
        lifecycleOwner: LifecycleOwner,
        executor: ExecutorService,
        shouldRejectSurface: () -> Boolean,
        onSurfaceRequest: (SurfaceRequest) -> Unit,
        onAnalyzeImageProxy: (ImageProxy) -> Unit,
    ): QrCameraBoundHandle? {
        val selector = chooseCameraSelector(provider) ?: return null
        val preview = Preview.Builder().build().apply {
            setSurfaceProvider { request ->
                if (shouldRejectSurface()) {
                    request.willNotProvideSurface()
                } else {
                    onSurfaceRequest(request)
                }
            }
        }
        val resolutionSelector = ResolutionSelector.Builder()
            .setResolutionStrategy(
                ResolutionStrategy(
                    Size(1280, 720),
                    ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                ),
            )
            .build()
        val imageAnalysis = ImageAnalysis.Builder()
            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
            .setResolutionSelector(resolutionSelector)
            .build()
        imageAnalysis.setAnalyzer(executor, onAnalyzeImageProxy)

        activeAnalysis?.clearAnalyzer()
        activeAnalysis = null
        provider.unbindAll()
        return try {
            val camera: Camera = provider.bindToLifecycle(lifecycleOwner, selector, preview, imageAnalysis)
            activeAnalysis = imageAnalysis
            object : QrCameraBoundHandle {
                override val hasFlashUnit: Boolean get() = camera.cameraInfo.hasFlashUnit()
                override fun enableTorch(enabled: Boolean) {
                    runCatching { camera.cameraControl.enableTorch(enabled) }
                }
                override fun unbind() {
                    activeAnalysis?.clearAnalyzer()
                    activeAnalysis = null
                    runCatching { provider.unbindAll() }
                }
            }
        } catch (_: Throwable) {
            imageAnalysis.clearAnalyzer()
            null
        }
    }

    override fun unbindAll() {
        activeAnalysis?.clearAnalyzer()
        activeAnalysis = null
        runCatching { provider.unbindAll() }
    }
}

/**
 * Extracts luminance from a CameraX [ImageProxy], runs [sessionController], and guarantees
 * `imageProxy.close()` on every exit path—including when the session is already stopped,
 * [expectedGeneration] is no longer active, or the scanner is shutting down gracefully.
 */
internal fun analyzeImageProxy(
    imageProxy: ImageProxy,
    sessionController: QrScanSessionController,
    expectedGeneration: Long? = null,
    onFrameOutcome: (generation: Long, outcome: QrScanFrameOutcome) -> Unit,
) {
    try {
        val generation = expectedGeneration ?: sessionController.activeGeneration() ?: return
        if (!sessionController.isGenerationActive(generation)) return
        val yPlane = imageProxy.planes.firstOrNull() ?: return
        val crop = imageProxy.cropRect
        val frame = QrCodeDecoder.extractYPlaneFromBuffer(
            yBuffer = yPlane.buffer,
            dataWidth = imageProxy.width,
            dataHeight = imageProxy.height,
            rowStride = yPlane.rowStride,
            pixelStride = yPlane.pixelStride,
            cropLeft = crop.left,
            cropTop = crop.top,
            cropWidth = crop.width(),
            cropHeight = crop.height(),
            rotationDegrees = imageProxy.imageInfo.rotationDegrees,
        ) ?: return
        val outcome = sessionController.processFrame(frame, expectedGeneration = generation)
        onFrameOutcome(generation, outcome)
    } finally {
        imageProxy.close()
    }
}

/**
 * In-app CameraX + ZXing QR code scanner embedded inside the gateway editor's `FLAG_SECURE` dialog (D8).
 *
 * - Runs `ImageAnalysis` (`STRATEGY_KEEP_ONLY_LATEST`) -> `PlanarYUVLuminanceSource` ->
 *   `MultiFormatReader` restricted to `QR_CODE` (`TRY_HARDER` + `ALSO_INVERTED`).
 * - Renders the viewfinder in [ImplementationMode.EMBEDDED] (`TextureView`) so `FLAG_SECURE`
 *   protection from the dialog window covers the preview surface.
 * - Requests the camera provider and binds once per active foreground lifecycle; unbinds
 *   immediately on a valid code, dismiss/Back, or background (`ON_PAUSE` / `ON_STOP`) and drops
 *   any late or stale-generation results.
 * - Never displays or logs decoded QR content.
 */
@Composable
internal fun QrCameraScanner(
    isCompact: Boolean,
    onScanned: (P2pPairingInput) -> Unit,
    onChoosePhoto: () -> Unit,
    onClose: () -> Unit,
    providerRequester: QrCameraProviderRequester = DefaultQrCameraProviderRequester,
    analysisExecutorFactory: () -> ExecutorService = ::defaultQrAnalysisExecutor,
    sessionControllerFactory: (
        onValidInput: (P2pPairingInput) -> Unit,
        onUnbindCamera: (generation: Long) -> Unit,
    ) -> QrScanSessionController = ::defaultQrSessionController,
) {
    // Defense-in-depth alongside GatewayEditorDialog's SecureWindow + SecureFlagPolicy.SecureOn.
    SecureWindow()

    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val onScannedLatest by rememberUpdatedState(onScanned)
    val onCloseLatest by rememberUpdatedState(onClose)

    val notHermesMessage = stringResource(R.string.gateway_p2p_qr_not_hermes)
    val invalidInputMessage = stringResource(R.string.gateway_p2p_invalid_input)
    val cameraUnavailableMessage = stringResource(R.string.gateway_p2p_qr_camera_unavailable)

    var surfaceRequest by remember { mutableStateOf<SurfaceRequest?>(null) }
    var statusMessage by remember { mutableStateOf<String?>(null) }
    var isErrorStatus by remember { mutableStateOf(false) }
    var boundCamera by remember { mutableStateOf<QrCameraBoundHandle?>(null) }
    var torchEnabled by remember { mutableStateOf(false) }

    val analysisExecutor: ExecutorService = remember { analysisExecutorFactory() }

    var cameraProviderRef by remember { mutableStateOf<QrCameraProviderHandle?>(null) }
    var providerRequestInFlight by remember { mutableStateOf(false) }
    var cameraBound by remember { mutableStateOf(false) }
    var disposed by remember { mutableStateOf(false) }
    var dismissed by remember { mutableStateOf(false) }

    val pendingDeliverySecret = remember { AtomicReference<P2pInviteSecret?>(null) }
    val sessionControllerRef = remember { AtomicReference<QrScanSessionController?>(null) }

    fun cancelPendingMainCallbacks() {
        mainHandler.removeCallbacksAndMessages(null)
        pendingDeliverySecret.getAndSet(null)?.let { runCatching { it.destroy() } }
    }

    fun unbindOnMain(expectedGeneration: Long? = null) {
        val task = Runnable {
            if (expectedGeneration != null) {
                val controller = sessionControllerRef.get()
                if (controller == null || !controller.isUnbindGenerationCurrent(expectedGeneration)) {
                    return@Runnable
                }
            }
            boundCamera?.unbind()
            cameraProviderRef?.unbindAll()
            boundCamera = null
            cameraBound = false
            torchEnabled = false
            surfaceRequest = null
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            task.run()
        } else {
            mainHandler.post(task)
        }
    }

    val sessionController = remember {
        sessionControllerFactory(
            { parsed ->
                val controller = sessionControllerRef.get()
                val deliveryGen = controller?.activeDeliveryGeneration()
                if (deliveryGen == null) {
                    runCatching { parsed.secret.destroy() }
                    return@sessionControllerFactory
                }
                pendingDeliverySecret.getAndSet(parsed.secret)?.let { previous ->
                    if (previous !== parsed.secret) runCatching { previous.destroy() }
                }
                mainHandler.post {
                    val activeController = sessionControllerRef.get()
                    if (!disposed && !dismissed &&
                        lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED) &&
                        activeController != null &&
                        activeController.tryConsumeDelivery(deliveryGen)
                    ) {
                        pendingDeliverySecret.compareAndSet(parsed.secret, null)
                        onScannedLatest(parsed)
                    } else {
                        pendingDeliverySecret.compareAndSet(parsed.secret, null)
                        runCatching { parsed.secret.destroy() }
                    }
                }
            },
            { generation -> unbindOnMain(expectedGeneration = generation) },
        ).also { sessionControllerRef.set(it) }
    }

    fun dismissScanner(andThen: () -> Unit) {
        if (dismissed) return
        dismissed = true
        sessionController.onDismiss()
        cancelPendingMainCallbacks()
        unbindOnMain()
        andThen()
    }

    fun handleFrameOutcome(generation: Long, outcome: QrScanFrameOutcome) {
        when (outcome) {
            QrScanFrameOutcome.Dropped,
            QrScanFrameOutcome.NoCode,
            QrScanFrameOutcome.DuplicateInvalidSuppressed,
            is QrScanFrameOutcome.Valid -> Unit
            QrScanFrameOutcome.NotHermes -> mainHandler.post {
                if (!disposed && !dismissed && sessionController.isGenerationActive(generation)) {
                    statusMessage = notHermesMessage
                    isErrorStatus = true
                }
            }
            is QrScanFrameOutcome.InvalidPairing -> mainHandler.post {
                if (!disposed && !dismissed && sessionController.isGenerationActive(generation)) {
                    statusMessage = outcome.message
                    isErrorStatus = true
                }
            }
            QrScanFrameOutcome.InvalidFallback -> mainHandler.post {
                if (!disposed && !dismissed && sessionController.isGenerationActive(generation)) {
                    statusMessage = invalidInputMessage
                    isErrorStatus = true
                }
            }
        }
    }

    fun bindCamera(provider: QrCameraProviderHandle) {
        if (disposed || dismissed || sessionController.isStopped || cameraBound) return
        val bindGeneration = sessionController.activeGeneration() ?: return
        val bound = provider.bind(
            lifecycleOwner = lifecycleOwner,
            executor = analysisExecutor,
            shouldRejectSurface = { disposed || dismissed || !sessionController.isGenerationActive(bindGeneration) },
            onSurfaceRequest = { request ->
                if (!disposed && !dismissed && sessionController.isGenerationActive(bindGeneration)) {
                    surfaceRequest = request
                } else {
                    request.willNotProvideSurface()
                }
            },
            onAnalyzeImageProxy = { imageProxy ->
                analyzeImageProxy(
                    imageProxy = imageProxy,
                    sessionController = sessionController,
                    expectedGeneration = bindGeneration,
                    onFrameOutcome = ::handleFrameOutcome,
                )
            },
        )
        if (bound == null) {
            statusMessage = cameraUnavailableMessage
            isErrorStatus = true
            return
        }
        boundCamera = bound
        cameraBound = true
        torchEnabled = false
        isErrorStatus = false
    }

    fun ensureCameraBound(appContext: Context) {
        if (disposed || dismissed || sessionController.isStopped || cameraBound) return
        val existingProvider = cameraProviderRef
        if (existingProvider != null) {
            bindCamera(existingProvider)
            return
        }
        if (providerRequestInFlight) return
        providerRequestInFlight = true
        providerRequester.request(
            appContext = appContext,
            onReady = { provider ->
                providerRequestInFlight = false
                if (disposed || dismissed || sessionController.isCompleted) return@request
                cameraProviderRef = provider
                if (!cameraBound &&
                    lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED) &&
                    !sessionController.isStopped
                ) {
                    bindCamera(provider)
                }
            },
            onError = {
                providerRequestInFlight = false
                if (!disposed && !dismissed) {
                    statusMessage = cameraUnavailableMessage
                    isErrorStatus = true
                }
            },
        )
    }

    BackHandler {
        dismissScanner { onCloseLatest() }
    }

    DisposableEffect(lifecycleOwner, context) {
        val appContext = context.applicationContext
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP -> {
                    sessionController.onBackground()
                    cancelPendingMainCallbacks()
                    unbindOnMain()
                }
                Lifecycle.Event.ON_RESUME -> {
                    if (!disposed && !dismissed && sessionController.onForegroundResume()) {
                        ensureCameraBound(appContext)
                    }
                }
                else -> Unit
            }
        }
        // Adding the observer synchronously replays up to the current lifecycle state, so ON_RESUME
        // triggers a single provider request and single camera bind when already resumed.
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            disposed = true
            dismissed = true
            lifecycleOwner.lifecycle.removeObserver(observer)
            sessionController.onDismiss()
            cancelPendingMainCallbacks()
            unbindOnMain()
            // Graceful shutdown lets any active or queued analyzer runnable exit cleanly and
            // execute `finally { imageProxy.close() }` without interrupting JNA/UniFFI mid-call.
            analysisExecutor.shutdown()
        }
    }

    val hasFlash = boundCamera?.hasFlashUnit == true
    val scannerDescription = stringResource(R.string.gateway_p2p_qr_scanner_a11y)

    Scaffold(
        modifier = (if (isCompact) Modifier.fillMaxSize() else Modifier.fillMaxWidth().heightIn(min = 500.dp, max = 680.dp))
            .testTag(QR_SCANNER_VIEW_TAG),
        topBar = {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                IconButton(
                    onClick = { dismissScanner(onClose) },
                ) {
                    Icon(
                        imageVector = Icons.Filled.Close,
                        contentDescription = stringResource(R.string.gateway_p2p_qr_close),
                    )
                }
                Text(
                    text = stringResource(R.string.gateway_p2p_qr_title),
                    style = MaterialTheme.typography.titleLarge,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (hasFlash) {
                    TextButton(
                        onClick = {
                            val next = !torchEnabled
                            torchEnabled = next
                            boundCamera?.enableTorch(next)
                        },
                    ) {
                        Text(
                            stringResource(
                                if (torchEnabled) R.string.gateway_p2p_qr_torch_off
                                else R.string.gateway_p2p_qr_torch_on,
                            ),
                        )
                    }
                }
            }
        },
        bottomBar = {
            Surface(tonalElevation = 2.dp) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(
                        text = stringResource(R.string.gateway_p2p_qr_hint),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                    ) {
                        OutlinedButton(
                            onClick = { dismissScanner(onChoosePhoto) },
                        ) {
                            Text(stringResource(R.string.gateway_p2p_choose_photo))
                        }
                        TextButton(
                            onClick = { dismissScanner(onClose) },
                        ) {
                            Text(stringResource(R.string.gateway_p2p_qr_enter_manually))
                        }
                    }
                }
            }
        },
    ) { padding ->
        Box(
            modifier = Modifier
                .padding(padding)
                .fillMaxSize()
                .background(Color.Black)
                .semantics { contentDescription = scannerDescription },
            contentAlignment = Alignment.Center,
        ) {
            surfaceRequest?.let { req ->
                CameraXViewfinder(
                    surfaceRequest = req,
                    implementationMode = QR_VIEWFINDER_IMPLEMENTATION_MODE,
                    modifier = Modifier.fillMaxSize(),
                )
            }

            // Visual alignment guide frame.
            Surface(
                modifier = Modifier
                    .padding(32.dp)
                    .widthIn(max = 280.dp)
                    .fillMaxWidth(0.75f)
                    .aspectRatio(1f),
                shape = RoundedCornerShape(16.dp),
                color = Color.Transparent,
                border = BorderStroke(
                    width = 2.dp,
                    color = if (isErrorStatus) MaterialTheme.colorScheme.error else Color.White.copy(alpha = 0.85f),
                ),
            ) {}

            statusMessage?.let { msg ->
                Card(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .padding(16.dp)
                        .fillMaxWidth()
                        .testTag(QR_SCANNER_STATUS_TAG)
                        .semantics { liveRegion = LiveRegionMode.Polite },
                    colors = CardDefaults.cardColors(
                        containerColor = if (isErrorStatus) {
                            MaterialTheme.colorScheme.errorContainer
                        } else {
                            MaterialTheme.colorScheme.surfaceContainerHigh
                        },
                        contentColor = if (isErrorStatus) {
                            MaterialTheme.colorScheme.onErrorContainer
                        } else {
                            MaterialTheme.colorScheme.onSurface
                        },
                    ),
                ) {
                    Text(
                        text = msg,
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.padding(12.dp),
                    )
                }
            }
        }
    }
}

private fun defaultQrAnalysisExecutor(): ExecutorService =
    Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "angelos-qr-analyzer").apply { isDaemon = true }
    }

private fun defaultQrSessionController(
    onValidInput: (P2pPairingInput) -> Unit,
    onUnbindCamera: (generation: Long) -> Unit,
): QrScanSessionController = QrScanSessionController(
    decoder = QrCodeDecoder(),
    onValidInput = onValidInput,
    onUnbindCamera = onUnbindCamera,
    clockMs = SystemClock::elapsedRealtime,
)

private fun chooseCameraSelector(provider: ProcessCameraProvider): CameraSelector? = when {
    runCatching { provider.hasCamera(CameraSelector.DEFAULT_BACK_CAMERA) }.getOrDefault(false) ->
        CameraSelector.DEFAULT_BACK_CAMERA
    runCatching { provider.hasCamera(CameraSelector.DEFAULT_FRONT_CAMERA) }.getOrDefault(false) ->
        CameraSelector.DEFAULT_FRONT_CAMERA
    else -> null
}
