package tech.route.angelos.android.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color as UiColor
import androidx.compose.ui.window.DialogProperties
import tech.route.angelos.android.core.mediaPairRatio
import tech.route.angelos.android.core.mediaPreviewRatio
import tech.route.angelos.android.core.mediaPreviewUsesContain
import androidx.compose.material3.LocalContentColor
import androidx.compose.runtime.CompositionLocalProvider
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.pdf.PdfRenderer
import android.media.ExifInterface
import android.os.ParcelFileDescriptor
import android.text.format.Formatter
import android.widget.ImageView
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.material3.CircularWavyProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialShapes
import androidx.compose.material3.toPath
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Matrix as ComposeMatrix
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.graphics.shapes.Morph
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.DownloadedFile
import tech.route.angelos.android.model.FileFacts
import tech.route.angelos.android.model.FileTransfer
import tech.route.angelos.android.model.SentAttachment
import tech.route.angelos.android.model.isGatewayFile
import tech.route.angelos.android.model.isLink
import tech.route.angelos.android.model.isPdf
import tech.route.angelos.android.model.isPreviewable
import java.io.File
import java.nio.ByteBuffer
import java.util.Locale
import kotlin.math.max
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * What a chat's message files can do (`ChatController.messageFiles`): their preview bytes, whether
 * the gateway still has them, the card's tap ([open]: the viewer, or download and Open with),
 * Save to Downloads, Save as…, Share and Delete download, and the downloads on their way or done.
 * The defaults do nothing, for a timeline with no chat.
 */
@Stable
internal class MessageFileActions(
    val key: (MessageFile) -> String = { it.path },
    val isReadable: (MessageFile) -> Boolean = { it.isGatewayFile },
    val gone: StateFlow<Set<String>> = MutableStateFlow(emptySet()),
    val preview: suspend (MessageFile) -> ByteArray? = { null },
    val checkGone: suspend (MessageFile) -> Boolean = { false },
    val facts: (MessageFile) -> FileFacts = { FileFacts(null, null) },
    /** Looks for the file's download on the device (off the main thread), so it shows as downloaded at once. */
    val findDownload: suspend (MessageFile) -> Unit = {},
    val open: (MessageFile) -> Job? = { null },
    val openInPreview: (MessageFile) -> Job? = { null },
    val save: (MessageFile) -> Job? = { null },
    val saveToDownloads: (MessageFile) -> Job? = { null },
    val share: (MessageFile) -> Job? = { null },
    val deleteDownload: (MessageFile) -> Job? = { null },
    val transfers: StateFlow<Map<String, FileTransfer>> = MutableStateFlow(emptyMap()),
    val downloaded: StateFlow<Map<String, DownloadedFile>> = MutableStateFlow(emptyMap()),
    val failed: StateFlow<Set<String>> = MutableStateFlow(emptySet()),
    val cancelTransfer: (String) -> Unit = {},
)

/**
 * Previews decoded for the open chat, so a card scrolling back draws at once. Bounded by the
 * bitmaps' bytes; main thread only.
 */
internal class MessagePreviewCache(private val limitBytes: Long = 24L * 1024 * 1024) {
    class Entry(val bitmap: ImageBitmap, val fileBytes: Int, val animatedBytes: ByteArray? = null, val badge: String? = null)

    private val entries = LinkedHashMap<String, Entry>(16, 0.75f, true)
    private var bytes = 0L

    operator fun get(key: String): Entry? = entries[key]

    operator fun set(key: String, entry: Entry) {
        entries.put(key, entry)?.let { bytes -= it.size }
        bytes += entry.size
        val eldest = entries.entries.iterator()
        while (bytes > limitBytes && entries.size > 1 && eldest.hasNext()) {
            bytes -= eldest.next().value.size
            eldest.remove()
        }
    }

    private val Entry.size get() = bitmap.width.toLong() * bitmap.height * 4 + (animatedBytes?.size ?: 0)
}

internal val LocalMessagePreviews = staticCompositionLocalOf<MessagePreviewCache?> { null }

private val CARD_SHAPE = RoundedCornerShape(14.dp)
private val PREVIEW_MAX_WIDTH = 340.dp
private val PREVIEW_MAX_HEIGHT = 425.dp

// MARK: - Files a message names (macOS `MessageFileList`, `MessageFileCard`)

/** The files a message names, one card each, at the side of the message they belong to. */
@Composable
internal fun MessageFileList(files: List<MessageFile>, alignEnd: Boolean = false) {
    val actions = LocalTimelineActions.current.files
    val pictures = files.filter { it.kind == MessageFileKind.IMAGE && it.isGatewayFile && actions.isReadable(it) &&
        !it.path.endsWith(".svg", ignoreCase = true) }
    var selected by remember(pictures) { mutableStateOf<Int?>(null) }
    val cache = LocalMessagePreviews.current
    val widthPx = with(LocalDensity.current) { PREVIEW_MAX_WIDTH.roundToPx() }
    val pairSizes = remember(pictures, cache, widthPx) {
        androidx.compose.runtime.mutableStateMapOf<String, Pair<Int, Int>>().apply {
            if (cache != null) {
                for (image in pictures.take(2)) {
                    val bmp = cache["${actions.key(image)}@$widthPx"]?.bitmap
                    if (bmp != null) put(image.path, bmp.width to bmp.height)
                }
            }
        }
    }
    val pairRatio = if (pictures.size >= 2) {
        val first = pairSizes[pictures[0].path]
        val second = pairSizes[pictures[1].path]
        if (first != null && second != null) {
            mediaPairRatio(
                first.first.toDouble(), first.second.toDouble(),
                second.first.toDouble(), second.second.toDouble(),
            ).toFloat()
        } else null
    } else null
    selected?.let { PictureViewer(pictures, it) { selected = null } }
    Column(
        Modifier.fillMaxWidth(),
        horizontalAlignment = if (alignEnd) Alignment.End else Alignment.Start,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        for (file in files) key(file.path) {
            when {
                file !in pictures -> MessageFileCard(file)
                pictures.size == 1 -> MessageFileCard(file, show = { selected = 0 })
                file == pictures.firstOrNull() -> Row(Modifier.widthIn(max = PREVIEW_MAX_WIDTH).fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    pictures.take(2).forEachIndexed { index, image ->
                        Box(Modifier.weight(1f)) {
                            MessageFileCard(
                                image,
                                grid = true,
                                pairRatio = pairRatio,
                                onDimensions = { w, h ->
                                    val size = w to h
                                    if (pairSizes[image.path] != size) pairSizes[image.path] = size
                                },
                                extra = if (index == 1) pictures.size - 2 else 0,
                                show = { selected = index },
                            )
                        }
                    }
                }
            }
        }
    }
}

private suspend fun imageDimensions(bytes: ByteArray): String? = withContext(Dispatchers.Default) {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    if (bounds.outWidth > 0) "${bounds.outWidth} × ${bounds.outHeight}" else null
}

/** Resolve one aspect ratio before layout. All drawing is clipped to this measured slot. */
@Composable
internal fun PreviewPicture(
    bitmap: ImageBitmap, badge: String?, gif: ByteArray? = null, grid: Boolean = false,
    extra: Int = 0, video: Boolean = false, sent: Boolean = false, pairRatio: Float? = null,
) {
    val ratio = remember(bitmap, pairRatio) {
        val raw = pairRatio ?: mediaPreviewRatio(bitmap.width.toDouble(), bitmap.height.toDouble()).toFloat()
        raw.takeIf { it.isFinite() && it > 0f } ?: 1f
    }
    val tall = bitmap.height * .8f > bitmap.width
    val pdf = badge != null && !badge.contains("×")
    val contain = pdf || video || mediaPreviewUsesContain(
        bitmap.width.toDouble(), bitmap.height.toDouble(), ratio.toDouble(),
    )
    Box(Modifier.widthIn(max = PREVIEW_MAX_WIDTH).fillMaxWidth().aspectRatio(ratio)
        .clip(CARD_SHAPE).border(1.dp, MaterialTheme.colorScheme.outlineVariant, CARD_SHAPE)
        .testTag(if (sent) "sent-file-preview" else "message-file-preview"), contentAlignment = Alignment.Center) {
        if (gif != null && !LocalReduceMotion.current) {
            AnimatedGifPreview(gif, bitmap, contentDescription = null, modifier = Modifier.fillMaxSize())
        } else {
            Image(bitmap, null, Modifier.fillMaxSize(),
                alignment = if (contain) Alignment.Center else Alignment.TopCenter,
                contentScale = if (contain) ContentScale.Fit else ContentScale.Crop)
        }
        if (tall && !pdf) Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(64.dp)
            .background(Brush.verticalGradient(listOf(UiColor.Transparent, UiColor.Black.copy(alpha = .46f)))))
        val label = when {
            extra > 0 -> "+$extra"
            pdf -> badge
            tall && !grid -> badge ?: "${bitmap.width} × ${bitmap.height}"
            else -> null
        }
        if (label != null) Text(label, Modifier.align(Alignment.BottomEnd).padding(10.dp)
            .background(UiColor.Black.copy(alpha = .64f), RoundedCornerShape(8.dp)).padding(horizontal = 8.dp, vertical = 4.dp),
            color = UiColor.White, style = MaterialTheme.typography.labelSmall)
        if (video) PlayMark()
    }
}

@Composable
private fun PictureViewer(pictures: List<MessageFile>, start: Int, close: () -> Unit) {
    if (pictures.isEmpty()) {
        LaunchedEffect(Unit) { close() }
        return
    }
    val initialPage = start.coerceIn(0, pictures.lastIndex)
    var closed by remember(pictures, initialPage) { mutableStateOf(false) }
    val dismiss = {
        if (!closed) {
            closed = true
            close()
        }
    }
    val actions = LocalTimelineActions.current.files
    val pager = rememberPagerState(initialPage = initialPage) { pictures.size }
    val currentIndex = pager.currentPage.coerceIn(0, pictures.lastIndex)
    val current = pictures[currentIndex]
    val context = LocalContext.current
    val sizes = remember(pictures) { androidx.compose.runtime.mutableStateMapOf<String, Int>() }
    val downloads by actions.downloaded.collectAsStateWithLifecycle()
    val transfers by actions.transfers.collectAsStateWithLifecycle()
    val key = actions.key(current)
    AngelosDialog(
        onDismissRequest = dismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        CompositionLocalProvider(LocalContentColor provides UiColor.White) {
            Column(Modifier.fillMaxSize().background(UiColor.Black).safeDrawingPadding().testTag("picture-viewer")) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = dismiss, modifier = Modifier.testTag("picture-viewer-close")) {
                        Icon(Icons.Filled.Close, "Close file")
                    }
                    Column(Modifier.weight(1f)) {
                        Text(current.name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                        Text(listOfNotNull("${currentIndex + 1} of ${pictures.size}", extensionLabel(current.name),
                            sizes[current.path]?.let { Formatter.formatShortFileSize(context, it.toLong()) }).joinToString(" · "),
                            style = MaterialTheme.typography.bodySmall)
                    }
                    TextButton(onClick = { actions.share(current) }) { Text("Share", color = UiColor.White) }
                    TextButton(onClick = { actions.save(current) }, modifier = Modifier.testTag("file-viewer-save")) {
                        Text("Save", color = UiColor.White)
                    }
                    FileActionsMenu(current.name, true, key in downloads,
                        onSaveToDownloads = { actions.saveToDownloads(current) }, onSaveAs = { actions.save(current) },
                        onShare = { actions.share(current) }, onDelete = { actions.deleteDownload(current) })
                }
                transfers[key]?.let { TransferProgress(it) }
                HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f)) { index ->
                    val file = pictures.getOrNull(index) ?: return@HorizontalPager
                    var loaded by remember(file) { mutableStateOf(false) }
                    val bitmap by produceState<ImageBitmap?>(null, file) {
                        val bytes = actions.preview(file)
                        if (!isActive) return@produceState
                        if (bytes != null) {
                            sizes[file.path] = bytes.size
                            val decoded = decodePreview(bytes, 3072, 3072)
                            if (!isActive) return@produceState
                            value = decoded
                        }
                        if (isActive) loaded = true
                    }
                    val image = bitmap
                    if (image != null) ZoomableImage(image, file.name, Modifier.fillMaxSize())
                    else if (loaded) TextButton(onClick = { dismiss(); actions.open(file) }) { Text("Open ${file.name}", color = UiColor.White) }
                    else BusyRing(size = 22.dp)
                }
            }
        }
    }
}

/**
 * One file, as Telegram shows it: an image or a PDF shows a preview above its name, and a tap on
 * it (or on text) opens the viewer. A tap on any other file downloads it to the device, the ring
 * around its icon showing how far with the percent, a second tap cancelling; once downloaded its
 * icon says it opens, its size shows, and a tap opens it with an app the user picks, offline too.
 * The ⋮ menu has Save to Downloads, Save as…, Share and, once downloaded, Delete download. It shows
 * its name, kind and size, never where it is on the gateway host. A file the gateway no longer has
 * says so, and only its download, if any, still opens.
 */
@Composable
private fun MessageFileCard(
    file: MessageFile,
    grid: Boolean = false,
    pairRatio: Float? = null,
    onDimensions: ((Int, Int) -> Unit)? = null,
    extra: Int = 0,
    show: (() -> Unit)? = null,
) {
    val actions = LocalTimelineActions.current
    val files = actions.files
    val connected = actions.connected
    val cache = LocalMessagePreviews.current
    val context = LocalContext.current
    val density = LocalDensity.current
    val widthPx = with(density) { PREVIEW_MAX_WIDTH.roundToPx() }
    val heightPx = with(density) { PREVIEW_MAX_HEIGHT.roundToPx() }
    val fileKey = files.key(file)
    val readable = files.isReadable(file)
    val cacheKey = "$fileKey@$widthPx"
    val goneFiles by files.gone.collectAsStateWithLifecycle()
    val gone = fileKey in goneFiles
    var facts by remember(fileKey, readable) { mutableStateOf(files.facts(file)) }
    // On the device already: shown as downloaded as soon as the disk says so, connected or not.
    LaunchedEffect(fileKey, readable) { if (readable) files.findDownload(file) }
    val preview by produceState(cache?.get(cacheKey), cacheKey, connected, readable) {
        if (value != null || !connected || !readable) return@produceState
        if (file.kind == MessageFileKind.IMAGE || file.isPdf) {
            val bytes = files.preview(file) ?: return@produceState
            var pages = 0
            val bitmap = if (file.isPdf) renderPdfPage(context.cacheDir, bytes, widthPx, onPages = { pages = it })
                else decodePreview(bytes, widthPx, heightPx)
            val badge = if (pages > 0) context.resources.getQuantityString(R.plurals.chat_attachment_pages, pages, pages)
                else imageDimensions(bytes)
            val animatedBytes = bytes.takeIf { !file.isPdf && isAnimatedGif(bytes) }
            val entry = MessagePreviewCache.Entry(bitmap ?: return@produceState, bytes.size, animatedBytes, badge)
            cache?.set(cacheKey, entry)
            value = entry
        } else {
            files.checkGone(file)
            facts = files.facts(file)
        }
    }
    val currentOnDimensions by rememberUpdatedState(onDimensions)
    LaunchedEffect(preview) {
        val bmp = preview?.bitmap ?: return@LaunchedEffect
        currentOnDimensions?.invoke(bmp.width, bmp.height)
    }
    val scope = rememberCoroutineScope()
    var saving by remember { mutableStateOf(false) }
    val busy = { job: Job? ->
        if (job != null) {
            saving = true
            scope.launch {
                job.join()
                saving = false
            }
        }
    }
    // Only this file's state: the other cards do not redraw as it progresses.
    val transfer by remember(files, fileKey) {
        files.transfers.map { it[fileKey] }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = files.transfers.value[fileKey])
    val local by remember(files, fileKey) {
        files.downloaded.map { it[fileKey] }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = files.downloaded.value[fileKey])
    val failed by remember(files, fileKey) {
        files.failed.map { fileKey in it }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = fileKey in files.failed.value)
    val viewable = facts.viewable == true
    val downloaded = local
    val video = file.kind == MessageFileKind.VIDEO
    // A video's first frame, once it is on the device: a tap plays it.
    val frame by produceState(cache?.get("$cacheKey#frame")?.bitmap, cacheKey, downloaded?.file) {
        val path = downloaded?.file
        if (!video || path == null) {
            value = null
            return@produceState
        }
        if (value != null) return@produceState
        val bitmap = withContext(Dispatchers.IO) { videoFrame(path, widthPx, heightPx) } ?: return@produceState
        cache?.set("$cacheKey#frame", MessagePreviewCache.Entry(bitmap, 0))
        value = bitmap
    }
    val kind = fileKindLabel(file)
    val activeTransfer = transfer
    val detail = when {
        activeTransfer != null -> downloadingLabel(activeTransfer)
        gone && downloaded == null -> stringResource(R.string.chat_file_gone)
        failed -> stringResource(R.string.chat_file_download_failed)
        else -> listOfNotNull(
            extensionLabel(file.name)?.takeUnless { file.isLink } ?: kind,
            (downloaded?.size ?: preview?.fileBytes?.toLong() ?: facts.size)?.let { Formatter.formatShortFileSize(context, it) },
        ).joinToString(" · ")
    }
    val tapLabel = when {
        transfer != null -> stringResource(R.string.chat_file_cancel_download, file.name)
        file.isLink -> stringResource(R.string.chat_file_open, file.name)
        viewable && connected && !gone -> stringResource(R.string.chat_file_open, file.name)
        downloaded != null && video -> stringResource(R.string.chat_file_play, file.name)
        downloaded != null -> stringResource(R.string.chat_file_open, file.name)
        !connected -> stringResource(R.string.chat_file_offline)
        else -> stringResource(R.string.chat_file_download, file.name)
    }
    val tappable = file.isLink || transfer != null || downloaded != null || (readable && connected && !gone)
    val picture = preview?.bitmap ?: frame
    Surface(
        shape = CARD_SHAPE,
        color = if (picture == null) MaterialTheme.colorScheme.surfaceContainerHigh else UiColor.Transparent,
        modifier = Modifier
            .widthIn(max = if (picture != null) PREVIEW_MAX_WIDTH else 300.dp)
            .semantics { contentDescription = "$kind ${file.name}" + if (gone || transfer != null || failed) ", $detail" else "" }
            .clickable(enabled = tappable, onClickLabel = tapLabel, role = Role.Button) {
                if (show != null && preview != null && transfer == null && !gone) show() else files.open(file)
            }
            .testTag("message-file"),
    ) {
        Column {
            picture?.let { bitmap ->
                PreviewPicture(
                    bitmap,
                    preview?.badge,
                    preview?.animatedBytes,
                    grid,
                    extra,
                    video = frame != null,
                    pairRatio = pairRatio,
                )
            }
            FileCardRow(
                icon = when {
                    transfer != null -> rememberVectorPainter(Icons.Filled.Close)
                    downloaded != null && video -> rememberVectorPainter(Icons.Filled.PlayArrow)
                    downloaded != null && !viewable -> painterResource(R.drawable.ic_chat_open)
                    // Not on the device yet, and a tap downloads it (known once its one read says).
                    facts.viewable == false && !gone && readable -> painterResource(R.drawable.ic_chat_save)
                    else -> fileIcon(file)
                },
                name = file.name,
                detail = detail,
                dimmed = (gone && downloaded == null) || (!file.isLink && !readable),
                progress = transfer,
                caption = picture != null,
            ) {
                // Keep later pictures reachable when the second preview cannot be decoded.
                if (extra > 0 && picture == null && show != null) {
                    TextButton(onClick = show) { Text("+$extra") }
                }
                if (saving) {
                    BusyRing(Modifier.padding(horizontal = 14.dp), size = 18.dp)
                } else if (readable && (!gone || downloaded != null)) {
                    FileActionsMenu(
                        name = file.name,
                        // A file the gateway lost can only be deleted from the device.
                        reachable = !gone && (connected || downloaded != null),
                        downloaded = downloaded != null,
                        canOpenInPreview = !gone && connected && file.isPreviewable,
                        onOpenInPreview = { files.openInPreview(file) },
                        onSaveToDownloads = { busy(files.saveToDownloads(file)) },
                        onSaveAs = { busy(files.save(file)) },
                        onShare = { busy(files.share(file)) },
                        onDelete = { files.deleteDownload(file) },
                    )
                }
            }
        }
    }
}

/** "Downloading… 45%", or how much when the size is not known yet. */
@Composable
private fun downloadingLabel(transfer: FileTransfer): String {
    val context = LocalContext.current
    return transfer.fraction?.let { stringResource(R.string.chat_file_downloading_percent, (it * 100).toInt()) }
        ?: stringResource(R.string.chat_file_downloading, Formatter.formatShortFileSize(context, transfer.written))
}

/** A file card's ⋮ menu: Save to Downloads, Save as…, Share and, once on the device, Delete download. */
@Composable
private fun FileActionsMenu(
    name: String,
    reachable: Boolean,
    downloaded: Boolean,
    canOpenInPreview: Boolean = false,
    onOpenInPreview: () -> Unit = {},
    onSaveToDownloads: () -> Unit,
    onSaveAs: () -> Unit,
    onShare: () -> Unit,
    onDelete: () -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { expanded = true }, modifier = Modifier.testTag("message-file-menu")) {
            Icon(Icons.Filled.MoreVert, stringResource(R.string.chat_file_more, name))
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            if (canOpenInPreview) {
                DropdownMenuItem(
                    text = { Text("Open in Preview") },
                    onClick = { expanded = false; onOpenInPreview() },
                    modifier = Modifier.testTag("message-file-open-preview"),
                )
            }
            if (reachable) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_file_save_to_downloads)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_chat_save), null) },
                    onClick = { expanded = false; onSaveToDownloads() },
                    modifier = Modifier.testTag("message-file-save-downloads"),
                )
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_file_save_as)) },
                    onClick = { expanded = false; onSaveAs() },
                    modifier = Modifier.testTag("message-file-save-as"),
                )
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_file_share_action)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_chat_share), null) },
                    onClick = { expanded = false; onShare() },
                    modifier = Modifier.testTag("message-file-share"),
                )
            }
            if (downloaded) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_file_delete_download)) },
                    leadingIcon = { Icon(Icons.Filled.Delete, null) },
                    onClick = { expanded = false; onDelete() },
                    modifier = Modifier.testTag("message-file-delete-download"),
                )
            }
        }
    }
}

/**
 * A downloaded file no app on the device opens ([MessageFiles.unopenable]): the chat says so and
 * offers Share instead. An APK that this app may not hand to the installer (the manifest leaves out
 * REQUEST_INSTALL_PACKAGES) is offered Save to Downloads, from where the Files app installs it.
 */
@Composable
internal fun UnopenableFileDialog(chat: ChatController) {
    val download by chat.messageFiles.unopenable.collectAsStateWithLifecycle()
    val file = download ?: return
    AngelosAlertDialog(
        onDismissRequest = chat.messageFiles::dismissUnopenable,
        text = { Text(stringResource(if (file.isApk) R.string.chat_file_apk_install else R.string.chat_file_no_app, file.name)) },
        confirmButton = {
            if (file.isApk) {
                TextButton(
                    onClick = { chat.messageFiles.launchSaveUnopenableToDownloads() },
                    modifier = Modifier.testTag("unopenable-save-downloads"),
                ) {
                    Text(stringResource(R.string.chat_file_save_to_downloads))
                }
            } else {
                TextButton(onClick = { chat.messageFiles.launchShareUnopenable() }, modifier = Modifier.testTag("unopenable-share")) {
                    Text(stringResource(R.string.chat_file_share_action))
                }
            }
        },
        dismissButton = {
            TextButton(onClick = chat.messageFiles::dismissUnopenable) { Text(stringResource(android.R.string.ok)) }
        },
        modifier = Modifier.testTag("unopenable-file"),
    )
}

/** How far a large file's download is: a bar (indeterminate while its size is unknown) and its bytes. */
@Composable
internal fun TransferProgress(transfer: FileTransfer, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val written = Formatter.formatShortFileSize(context, transfer.written)
    val label = transfer.expected?.let {
        stringResource(R.string.chat_file_downloading_of, written, Formatter.formatShortFileSize(context, it))
    } ?: stringResource(R.string.chat_file_downloading, written)
    Column(modifier.semantics(mergeDescendants = true) {}.testTag("file-transfer"), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        val fraction = transfer.fraction
        if (fraction != null) {
            LinearProgressIndicator(progress = { fraction }, modifier = Modifier.fillMaxWidth())
        } else {
            LinearProgressIndicator(Modifier.fillMaxWidth())
        }
        Text(label, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** A file this app sent: the image's thumbnail while the chat is open, else its name and type. */
@Composable
internal fun SentAttachmentCard(sent: SentAttachment) {
    val context = LocalContext.current
    val cache = LocalMessagePreviews.current
    val widthPx = with(LocalDensity.current) { PREVIEW_MAX_WIDTH.roundToPx() }
    val heightPx = with(LocalDensity.current) { PREVIEW_MAX_HEIGHT.roundToPx() }
    val file = sent.preview
    val cacheKey = file?.let { "sent:${it.absolutePath}@$widthPx" }
    val preview by produceState(cacheKey?.let { cache?.get(it) }, cacheKey) {
        if (value != null || file == null || cacheKey == null) return@produceState
        val bitmap = decodeFilePreview(file, widthPx, heightPx) ?: return@produceState
        MessagePreviewCache.Entry(bitmap, sent.bytes.toInt()).also {
            cache?.set(cacheKey, it)
            value = it
        }
    }
    val image = sent.mime.startsWith("image/")
    val detail = listOfNotNull(
        extensionLabel(sent.name),
        when {
            sent.pages > 0 -> pluralStringResource(R.plurals.chat_attachment_pages, sent.pages, sent.pages)
            sent.bytes > 0 -> Formatter.formatShortFileSize(context, sent.bytes)
            else -> null
        },
    ).joinToString(" · ")
    val kind = stringResource(if (image) R.string.chat_file_image else R.string.chat_file_document)
    Surface(
        shape = CARD_SHAPE,
        color = if (preview == null) MaterialTheme.colorScheme.surfaceContainerHigh else UiColor.Transparent,
        modifier = Modifier
            .widthIn(max = PREVIEW_MAX_WIDTH)
            .semantics(mergeDescendants = true) { contentDescription = "$kind ${sent.name}" }
            .testTag("sent-file"),
    ) {
        val entry = preview
        if (entry != null) {
            Column {
                PreviewPicture(entry.bitmap, if (sent.pages > 0) detail else entry.badge, sent = true)
                FileCardRow(painterResource(R.drawable.ic_chat_image), sent.name, detail, caption = true) {}
            }
        } else {
            FileCardRow(
                icon = painterResource(
                    when {
                        image -> R.drawable.ic_chat_image
                        sent.mime == "application/pdf" -> R.drawable.ic_chat_pdf
                        else -> R.drawable.ic_chat_document
                    },
                ),
                name = sent.name,
                detail = detail,
            ) {}
        }
    }
}

/** A name-only card for a file sent before this app kept details (history, tests). */
@Composable
internal fun SentNameCard(name: String) {
    Surface(shape = CARD_SHAPE, color = MaterialTheme.colorScheme.surfaceContainerHigh, modifier = Modifier.widthIn(max = 320.dp)) {
        FileCardRow(painterResource(R.drawable.ic_chat_document), name, extensionLabel(name).orEmpty()) {}
    }
}

/**
 * Build 6's document card look: a tinted icon tile, the name, a detail line, and a trailing action.
 * A download on its way ([progress]) rings the tile, as far as it has come when its size is known.
 */
@Composable
internal fun FileCardRow(
    icon: Painter,
    name: String,
    detail: String,
    dimmed: Boolean = false,
    progress: FileTransfer? = null,
    caption: Boolean = false,
    trailing: @Composable () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    if (caption) {
        Row(Modifier.fillMaxWidth().heightIn(min = 36.dp).padding(start = 4.dp).testTag("media-caption"),
            verticalAlignment = Alignment.CenterVertically) {
            // Name and detail share the line; the actions keep the trailing edge.
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                Text(name, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                if (detail.isNotEmpty()) Text(" · $detail", style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            trailing()
        }
        progress?.let { TransferProgress(it) }
        return
    }
    Row(
        Modifier.heightIn(min = 56.dp).padding(start = 8.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        FileTile(icon, dimmed, progress)
        Column(Modifier.weight(1f, fill = false).widthIn(min = 96.dp)) {
            Text(
                name, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                color = if (dimmed) colors.onSurfaceVariant else colors.onSurface,
            )
            if (detail.isNotEmpty()) {
                Text(detail, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis, color = colors.onSurfaceVariant)
            }
        }
        trailing()
    }
}

/**
 * A file's tinted icon tile. While it downloads ([progress]) the tile morphs from its rounded
 * square into a circle (Material 3 Expressive shape morph, on the shared [Motion.spring]) so the
 * cancel ✕ sits in a round button, and a wavy ring goes around it, filling as far as it has come
 * (turning while the size is unknown). The ring is drawn outside the tile, so nothing moves; it
 * springs in and out, and the icon swaps with a quick scale-and-fade.
 */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
internal fun FileTile(icon: Painter, dimmed: Boolean = false, progress: FileTransfer? = null) {
    val colors = MaterialTheme.colorScheme
    // The shared motion tokens; under reduce motion shapes and sizes change at once and only fade.
    val reduce = LocalReduceMotion.current
    fun <T> spatial(): FiniteAnimationSpec<T> = if (reduce) snap() else Motion.spring()
    fun <T> effects(millis: Int): FiniteAnimationSpec<T> = if (reduce) Motion.reducedFade() else Motion.smooth(millis)
    val downloading = progress != null
    val round by animateFloatAsState(
        targetValue = if (downloading) 1f else 0f,
        animationSpec = spatial(),
        label = "file-tile-morph",
    )
    // The circle also settles a little smaller, leaving the wavy ring room to move around it.
    val scale by animateFloatAsState(
        targetValue = if (downloading) 0.84f else 1f,
        animationSpec = spatial(),
        label = "file-tile-scale",
    )
    val morph = remember { Morph(MaterialShapes.Square, MaterialShapes.Circle) }
    val shape = remember(round) { MorphShape(morph, round) }
    // The last known transfer, so the ring can spring out after the download ends or is cancelled.
    var shown by remember { mutableStateOf(progress) }
    if (progress != null) shown = progress
    Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) {
        Box(
            Modifier
                .fillMaxSize()
                .graphicsLayer { scaleX = scale; scaleY = scale }
                .clip(shape)
                .background(if (dimmed) colors.surfaceVariant else colors.surfaceContainerHighest),
            contentAlignment = Alignment.Center,
        ) {
            AnimatedContent(
                targetState = icon,
                transitionSpec = {
                    (fadeIn(effects(Motion.MICRO_MS)) + scaleIn(spatial(), initialScale = 0.6f)) togetherWith
                        (fadeOut(effects(Motion.MICRO_MS)) + scaleOut(spatial(), targetScale = 0.6f))
                },
                label = "file-tile-icon",
            ) { painter ->
                Icon(painter, null, Modifier.size(20.dp), tint = colors.onSurfaceVariant)
            }
        }
        AnimatedVisibility(
            visible = downloading,
            // As large as the ring: its fade draws in a layer this size, which would crop a bigger child.
            modifier = Modifier.requiredSize(48.dp),
            enter = fadeIn(effects(Motion.QUICK_MS)) + scaleIn(spatial(), initialScale = 0.9f),
            exit = fadeOut(effects(Motion.MICRO_MS)) + scaleOut(spatial(), targetScale = 0.9f),
        ) {
            val ring = Modifier
                .fillMaxSize()
                .then(if (downloading) Modifier.testTag("message-file-ring") else Modifier)
            val stroke = Stroke(width = with(LocalDensity.current) { 3.dp.toPx() }, cap = StrokeCap.Round)
            val fraction = shown?.fraction
            if (fraction != null) {
                val animated by animateFloatAsState(fraction, effects(Motion.MOVE_MS), label = "file-tile-ring")
                CircularWavyProgressIndicator(
                    progress = { animated },
                    modifier = ring,
                    stroke = stroke,
                    trackStroke = stroke,
                    wavelength = 10.dp,
                )
            } else {
                CircularWavyProgressIndicator(modifier = ring, stroke = stroke, trackStroke = stroke, wavelength = 10.dp)
            }
        }
    }
}

/** [morph] at [progress] (0 = start shape, 1 = end shape), scaled from its unit square to the size. */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
private class MorphShape(private val morph: Morph, private val progress: Float) : Shape {
    override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density): Outline {
        val path = morph.toPath(progress)
        path.transform(ComposeMatrix().apply { scale(size.width, size.height) })
        return Outline.Generic(path)
    }
}

@Composable
private fun fileIcon(file: MessageFile): Painter = painterResource(
    when {
        file.kind == MessageFileKind.IMAGE -> R.drawable.ic_chat_image
        file.kind == MessageFileKind.AUDIO -> R.drawable.ic_chat_audio
        file.kind == MessageFileKind.VIDEO -> R.drawable.ic_chat_video
        file.isPdf -> R.drawable.ic_chat_pdf
        else -> R.drawable.ic_chat_document
    },
)

@Composable
private fun fileKindLabel(file: MessageFile): String = stringResource(
    when {
        file.isLink -> R.string.chat_file_link
        file.kind == MessageFileKind.IMAGE -> R.string.chat_file_image
        file.kind == MessageFileKind.AUDIO -> R.string.chat_file_audio
        file.kind == MessageFileKind.VIDEO -> R.string.chat_file_video
        else -> R.string.chat_file_document
    },
)

/** "PDF", "PNG": a short extension, as the composer's cards show it. */
private fun extensionLabel(name: String): String? =
    name.substringAfterLast('.', "").takeIf { it.length in 1..5 }?.uppercase(Locale.ROOT)

// MARK: - Decoding, off the main thread

internal fun isAnimatedGif(bytes: ByteArray): Boolean {
    if (bytes.size < 6) return false
    return bytes[0] == 'G'.code.toByte() &&
        bytes[1] == 'I'.code.toByte() &&
        bytes[2] == 'F'.code.toByte() &&
        bytes[3] == '8'.code.toByte() &&
        (bytes[4] == '7'.code.toByte() || bytes[4] == '9'.code.toByte()) &&
        bytes[5] == 'a'.code.toByte()
}

@Composable
internal fun AnimatedGifPreview(
    bytes: ByteArray,
    fallback: ImageBitmap,
    contentDescription: String?,
    modifier: Modifier = Modifier,
) {
    val animated by produceState<AnimatedImageDrawable?>(null, bytes) {
        value = withContext(Dispatchers.Default) {
            try {
                ImageDecoder.decodeDrawable(ImageDecoder.createSource(ByteBuffer.wrap(bytes))) as? AnimatedImageDrawable
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }
        }
    }
    val drawable = animated
    if (drawable != null) {
        DisposableEffect(drawable) {
            drawable.start()
            onDispose { drawable.stop() }
        }
        AndroidView(
            factory = { ctx ->
                ImageView(ctx).apply {
                    scaleType = ImageView.ScaleType.FIT_CENTER
                    adjustViewBounds = true
                }
            },
            update = { view ->
                if (view.drawable !== drawable) {
                    view.setImageDrawable(drawable)
                }
                view.contentDescription = contentDescription
                if (!drawable.isRunning) {
                    drawable.start()
                }
            },
            onRelease = { view ->
                view.setImageDrawable(null)
            },
            modifier = modifier,
        )
    } else {
        Image(
            fallback,
            contentDescription = contentDescription,
            contentScale = ContentScale.Fit,
            modifier = modifier,
        )
    }
}

/** A preview no larger than about twice [maxWidth] × [maxHeight], upright, or `null` when it can't be read. */
internal suspend fun decodePreview(bytes: ByteArray, maxWidth: Int, maxHeight: Int): ImageBitmap? = withContext(Dispatchers.Default) {
    try {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@withContext null
        val options = BitmapFactory.Options().apply { inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, maxWidth, maxHeight) }
        val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options) ?: return@withContext null
        val degrees = runCatching { orientation(ExifInterface(bytes.inputStream())) }.getOrDefault(0f)
        upright(bitmap, degrees).asImageBitmap()
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    } catch (_: OutOfMemoryError) {
        null
    }
}

private suspend fun decodeFilePreview(file: File, maxWidth: Int, maxHeight: Int): ImageBitmap? = withContext(Dispatchers.IO) {
    try {
        val path = file.absolutePath
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(path, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@withContext null
        val options = BitmapFactory.Options().apply { inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, maxWidth, maxHeight) }
        val bitmap = BitmapFactory.decodeFile(path, options) ?: return@withContext null
        upright(bitmap, runCatching { orientation(ExifInterface(path)) }.getOrDefault(0f)).asImageBitmap()
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    } catch (_: OutOfMemoryError) {
        null
    }
}

/** The largest power of two that keeps the decoded image at least as large as it shows fitted in the box. */
internal fun sampleSize(width: Int, height: Int, maxWidth: Int, maxHeight: Int): Int {
    if (width <= 0 || height <= 0 || maxWidth <= 0 || maxHeight <= 0) return 1
    val scale = minOf(maxWidth.toDouble() / width, maxHeight.toDouble() / height)
    if (!scale.isFinite() || scale <= 0.0) return 1
    var sample = 1
    while (sample <= Int.MAX_VALUE / 2 && 1.0 / (sample * 2) >= scale) sample *= 2
    return sample
}

private fun orientation(exif: ExifInterface): Float = when (exif.getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
    ExifInterface.ORIENTATION_ROTATE_90 -> 90f
    ExifInterface.ORIENTATION_ROTATE_180 -> 180f
    ExifInterface.ORIENTATION_ROTATE_270 -> 270f
    else -> 0f
}

private fun upright(bitmap: Bitmap, degrees: Float): Bitmap =
    if (degrees == 0f) bitmap else Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, Matrix().apply { postRotate(degrees) }, true)

/**
 * Page [index] of a PDF, [widthPx] wide (within a 2048-square envelope, so a hostile media box cannot
 * allocate a huge bitmap), on white; `null` when it can't be rendered. The bytes go through a private
 * temporary file ([PdfRenderer] reads a file), deleted at once.
 */
internal suspend fun renderPdfPage(cacheDir: File, bytes: ByteArray, widthPx: Int, index: Int = 0, onPages: ((Int) -> Unit)? = null): ImageBitmap? = withContext(Dispatchers.IO) {
    val file = try {
        File.createTempFile("chat-preview-", ".pdf", cacheDir).apply { writeBytes(bytes) }
    } catch (_: Exception) {
        return@withContext null
    }
    try {
        onPages?.invoke(pdfPageCount(file))
        pdfLock.withLock { renderPdfFilePage(file, widthPx, index) }
    } finally {
        file.delete()
    }
}

/** Page [index] of the PDF in [file], as [renderPdfPage]. Call off the main thread. */
internal fun renderPdfFilePage(file: File, widthPx: Int, index: Int): ImageBitmap? = try {
    ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { descriptor ->
        PdfRenderer(descriptor).use { renderer ->
            if (index !in 0 until renderer.pageCount) return null
            renderer.openPage(index).use { page ->
                if (page.width <= 0 || page.height <= 0) return null
                val scale = minOf(widthPx.toDouble() / page.width, 2048.0 / max(page.width, page.height))
                val width = (page.width * scale).toInt().coerceAtLeast(1)
                val height = (page.height * scale).toInt().coerceAtLeast(1)
                val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                Canvas(bitmap).drawColor(Color.WHITE)
                page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                bitmap.asImageBitmap()
            }
        }
    }
} catch (_: Exception) {
    null
} catch (_: OutOfMemoryError) {
    null
} catch (_: LinkageError) {
    // No PDF renderer in this runtime: the card keeps its icon.
    null
}

/** How many pages the PDF in [file] has, or 0 when it can't be read. Call off the main thread. */
internal fun pdfPageCount(file: File): Int = try {
    ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { descriptor ->
        PdfRenderer(descriptor).use { it.pageCount }
    }
} catch (_: Exception) {
    0
} catch (_: LinkageError) {
    0
}
