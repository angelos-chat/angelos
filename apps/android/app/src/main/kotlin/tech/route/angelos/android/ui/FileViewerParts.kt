package tech.route.angelos.android.ui

import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** An image the viewer decodes off the main thread. */
internal sealed interface ImageDecode {
    data object Decoding : ImageDecode
    data class Done(val bitmap: ImageBitmap) : ImageDecode
    data object Failed : ImageDecode
}

/** Fitted to the viewer; pinch to zoom (up to 5×) and drag, double-tap to zoom in or back out. */
@Composable
internal fun ZoomableImage(bitmap: ImageBitmap, description: String, modifier: Modifier = Modifier) {
    var scale by remember(bitmap) { mutableFloatStateOf(1f) }
    var offset by remember(bitmap) { mutableStateOf(Offset.Zero) }
    var size by remember { mutableStateOf(IntSize.Zero) }
    // The image never slides past its edges.
    fun clamped(value: Offset, zoom: Float): Offset {
        val safeZoom = if (zoom.isFinite()) zoom.coerceIn(1f, 5f) else 1f
        val x = maxOf(0f, size.width * (safeZoom - 1f) / 2f)
        val y = maxOf(0f, size.height * (safeZoom - 1f) / 2f)
        val vx = if (value.x.isFinite()) value.x else 0f
        val vy = if (value.y.isFinite()) value.y else 0f
        return Offset(vx.coerceIn(-x, x), vy.coerceIn(-y, y))
    }
    Box(
        modifier
            .clipToBounds()
            .onSizeChanged { size = it }
            .transformable(
                state = rememberTransformableState { zoom, pan, _ ->
                    if (!zoom.isFinite() || zoom <= 0f) return@rememberTransformableState
                    val next = (scale * zoom).let { if (it.isFinite()) it.coerceIn(1f, 5f) else 1f }
                    val safePan = if (pan.x.isFinite() && pan.y.isFinite()) pan else Offset.Zero
                    offset = clamped(offset + safePan, next)
                    scale = next
                },
                canPan = { scale > 1f },
            )
            .pointerInput(bitmap) {
                detectTapGestures(onDoubleTap = {
                    scale = if (scale > 1f) 1f else 2.5f
                    offset = Offset.Zero
                })
            }
            .testTag("zoomable-image"),
    ) {
        Image(
            bitmap,
            contentDescription = description,
            contentScale = ContentScale.Fit,
            modifier = Modifier.fillMaxSize().graphicsLayer {
                scaleX = scale
                scaleY = scale
                translationX = offset.x
                translationY = offset.y
            },
        )
    }
}

/** A PDF's pages, rendered as they scroll into view, off the main thread, as wide as the viewer. */
@Composable
internal fun PdfPages(data: ByteArray, name: String, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    // PdfRenderer reads a file: a private copy lives as long as the pages show.
    val document by produceState<Pair<File?, Int>?>(null, data) {
        val file = withContext(Dispatchers.IO) {
            try {
                File.createTempFile("chat-preview-", ".pdf", context.cacheDir).apply { writeBytes(data) }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }
        }
        value = file to (file?.let { pdfLock.withLock { withContext(Dispatchers.IO) { pdfPageCount(it) } } } ?: 0)
        awaitDispose { file?.delete() }
    }
    BoxWithConstraints(modifier.testTag("pdf-pages"), contentAlignment = Alignment.Center) {
        val widthPx = constraints.maxWidth
        val (file, pages) = document ?: (null to -1)
        when {
            pages < 0 -> CircularProgressIndicator()
            file == null || pages == 0 -> Text(
                "Could not open the PDF. It may be damaged or password-protected.",
                Modifier.padding(24.dp),
                color = MaterialTheme.colorScheme.error,
            )
            else -> LazyColumn(
                Modifier.fillMaxSize(),
                contentPadding = PaddingValues(12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                items(pages) { index -> PdfPage(file, index, widthPx, "$name, ${index + 1}/$pages") }
            }
        }
    }
}

@Composable
private fun PdfPage(file: File, index: Int, widthPx: Int, description: String) {
    val page by produceState<ImageBitmap?>(null, file, index, widthPx) {
        value = pdfLock.withLock { withContext(Dispatchers.IO) { renderPdfFilePage(file, widthPx, index) } }
    }
    val bitmap = page
    val aspect = bitmap?.let {
        val w = it.width.coerceAtLeast(1).toFloat()
        val h = it.height.coerceAtLeast(1).toFloat()
        (w / h).takeIf { r -> r.isFinite() && r > 0f }
    } ?: 0.7071f
    Box(
        Modifier
            .fillMaxWidth()
            .aspectRatio(aspect)
            .background(Color.White),
        contentAlignment = Alignment.Center,
    ) {
        if (bitmap != null) {
            Image(bitmap, contentDescription = description, modifier = Modifier.fillMaxSize())
        } else {
            CircularProgressIndicator()
        }
    }
}

/** [android.graphics.pdf.PdfRenderer] is not thread-safe: the app's PDF pages render one at a time. */
internal val pdfLock = Mutex()
