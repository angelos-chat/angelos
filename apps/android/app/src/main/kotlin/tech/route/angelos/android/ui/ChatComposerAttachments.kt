package tech.route.angelos.android.ui

import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import android.text.format.Formatter
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.model.ChatAttachmentChip
import tech.route.angelos.android.model.ChatAttachmentChip.Stage
import tech.route.angelos.android.model.ChatAttachmentDraft
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.ChatSession
import tech.route.angelos.android.model.beginAttachmentPick
import tech.route.angelos.android.model.cancelAttachmentPick
import tech.route.angelos.android.model.cancelComposerWork
import tech.route.angelos.android.model.restoreAttachmentPick
import tech.route.angelos.android.model.stageAttachment
import java.io.File
import java.util.Locale
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
internal fun ChatAttachmentButton(
    chat: ChatController,
    session: ChatSession,
    enabled: Boolean,
    onChooseAgainChanged: (Boolean) -> Unit,
) {
    val context = LocalContext.current.applicationContext
    var open by remember { mutableStateOf(false) }
    // Save only the opaque pick identity. The model owns the live scope and temporary files.
    var pendingId by rememberSaveable { mutableStateOf<String?>(null) }
    var chooseAgain by rememberSaveable { mutableStateOf(false) }
    val interrupted = pendingId?.let { chat.restoreAttachmentPick(session, it) == null } == true
    fun result(uri: Uri?) {
        val id = pendingId ?: return
        pendingId = null
        val pick = chat.restoreAttachmentPick(session, id)
        when {
            pick == null -> chooseAgain = uri != null
            uri == null -> chat.cancelAttachmentPick(pick)
            else -> chat.stageAttachment(pick) { readChatAttachment(context, uri) }
        }
    }
    var launcherEpoch by rememberSaveable { mutableStateOf(0) }
    val document = key(launcherEpoch) {
        rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument(), ::result)
    }
    val photo = key(launcherEpoch) {
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia(), ::result)
    }
    LaunchedEffect(chooseAgain, interrupted) { onChooseAgainChanged(chooseAgain || interrupted) }
    DisposableEffect(chat, session) {
        onDispose {
            // A configuration change can replace the launcher while the picker still owns focus.
            // Navigation and disconnect already invalidate the model token.
            if (pendingId == null) chat.cancelComposerWork(session)
        }
    }
    fun launch(picker: () -> Unit) {
        open = false
        val pick = chat.beginAttachmentPick(session) ?: return
        chooseAgain = false
        pendingId = pick.id
        try {
            picker()
        } catch (_: android.content.ActivityNotFoundException) {
            pendingId = null
            chat.cancelAttachmentPick(pick, unavailable = true)
        }
    }
    val scope = rememberCoroutineScope()
    // Asked as the menu opens, from the clip's description: reading the clip itself is the paste.
    var clipHasImage by remember { mutableStateOf(false) }
    Box {
        IconButton(
            onClick = {
                if (interrupted) {
                    // Retire the old registration before issuing a replacement request.
                    pendingId = null
                    launcherEpoch++
                    chooseAgain = true
                }
                clipHasImage = clipboardImage(context) != ClipboardImage.None
                open = true
            },
            enabled = enabled && (pendingId == null || interrupted),
            modifier = Modifier.testTag("composer-attach"),
        ) {
            Icon(Icons.Filled.Add, contentDescription = stringResource(R.string.chat_attachment_add))
        }
        DropdownMenu(expanded = open && enabled, onDismissRequest = { open = false }) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_attachment_document)) },
                onClick = { launch { document.launch(arrayOf("*/*")) } },
            )
            DropdownMenuItem(
                text = { Text(stringResource(R.string.chat_attachment_photo)) },
                onClick = { launch { photo.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)) } },
            )
            if (clipHasImage) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_attachment_paste)) },
                    onClick = {
                        open = false
                        pasteClipboardImages(chat, session, context, scope)
                    },
                )
            }
        }
    }
}

/** What the clipboard holds, read from its description only (no paste notice). */
internal enum class ClipboardImage { None, Only, WithText }

internal fun clipboardImage(context: Context): ClipboardImage {
    val description = context.getSystemService(ClipboardManager::class.java)?.primaryClipDescription ?: return ClipboardImage.None
    if (!description.hasMimeType("image/*")) return ClipboardImage.None
    return if (description.hasMimeType("text/*")) ClipboardImage.WithText else ClipboardImage.Only
}

/**
 * Stage the clipboard's images in [session]'s draft (macOS's paste into the composer), one after
 * another as the picker stages one. `false` when the clip holds no image a provider can open.
 */
internal fun pasteClipboardImages(chat: ChatController, session: ChatSession, context: Context, scope: CoroutineScope): Boolean {
    val clip = context.getSystemService(ClipboardManager::class.java)?.primaryClip ?: return false
    val uris = (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
        .filter { it.scheme == android.content.ContentResolver.SCHEME_CONTENT }
    if (uris.isEmpty()) return false
    scope.launch {
        for (uri in uris) {
            val pick = chat.beginAttachmentPick(session) ?: break
            chat.stageAttachment(pick) { readChatAttachment(context, uri) }.join()
        }
    }
    return true
}

/**
 * Staged files inside the composer container, above the field: images as rounded thumbnail
 * tiles, other files as compact cards (icon, name, type and size or page count). Each has a
 * corner remove badge with a full 48dp touch target; uploads show a thin progress bar; failures
 * tint the tile and list what went wrong, with [onRetry] when the send can be retried as is.
 */
@Composable
internal fun ChatAttachmentTiles(
    draft: ChatAttachmentDraft,
    editable: Boolean,
    connected: Boolean,
    chooseAgain: Boolean,
    onRemove: (String) -> Unit,
    onRetry: (() -> Unit)?,
) {
    if (draft.items.isNotEmpty()) {
        // At most 20 files: a plain scrolling row keeps every tile reachable by TalkBack and tests.
        Row(
            Modifier.fillMaxWidth().composerScroll().padding(start = 12.dp, end = 12.dp, top = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            for (item in draft.items) {
                key(item.id) { AttachmentTile(item, editable, connected, onRemove) }
            }
        }
    }
    val fallback = stringResource(R.string.chat_attachment_file)
    val problems = draft.items.mapNotNull { item -> item.error?.let { "${item.name ?: fallback}: $it" } } +
        listOfNotNull(draft.error, if (chooseAgain) stringResource(R.string.chat_attachment_choose_again) else null)
    if (problems.isNotEmpty()) {
        Row(
            Modifier.fillMaxWidth().padding(start = 18.dp, end = 8.dp, top = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite }) {
                for (problem in problems) {
                    Text(problem, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }
            if (onRetry != null) TextButton(onClick = onRetry) { Text(stringResource(R.string.chat_retry)) }
        }
    }
}

private val TILE_SHAPE = RoundedCornerShape(14.dp)

/** Room the corner badge overhangs the tile by. */
private val BADGE_INSET = 8.dp

@Composable
private fun AttachmentTile(item: ChatAttachmentChip, editable: Boolean, connected: Boolean, onRemove: (String) -> Unit) {
    val name = item.name ?: stringResource(R.string.chat_attachment_file)
    val failed = item.stage == Stage.Failed || item.stage == Stage.RemovalFailed || item.stage == Stage.UploadUnconfirmed
    val status = when (item.stage) {
        Stage.Reading -> stringResource(R.string.chat_attachment_reading)
        Stage.Ready -> stringResource(R.string.chat_attachment_ready)
        Stage.Uploading -> stringResource(R.string.chat_attachment_uploading, item.uploaded, item.total)
        Stage.Uploaded -> stringResource(R.string.chat_attachment_uploaded)
        Stage.Removing -> stringResource(R.string.chat_attachment_removing)
        Stage.Failed, Stage.RemovalFailed, Stage.UploadUnconfirmed -> stringResource(R.string.chat_attachment_failed)
    }
    val image = item.mime?.startsWith("image/") == true
    Box {
        val tile = Modifier.padding(top = BADGE_INSET, end = BADGE_INSET)
            .semantics(mergeDescendants = true) {
                if (image) contentDescription = name
                stateDescription = status
                liveRegion = LiveRegionMode.Polite
            }
            .clip(TILE_SHAPE)
            .then(if (failed) Modifier.border(2.dp, MaterialTheme.colorScheme.error, TILE_SHAPE) else Modifier)
        if (image) ImageTile(item, tile) else DocumentCard(item, name, status, failed, tile)
        val action = when (item.stage) {
            Stage.Reading -> R.string.chat_attachment_cancel_read
            Stage.RemovalFailed -> R.string.chat_attachment_retry_remove
            else -> R.string.chat_attachment_remove
        }
        RemoveBadge(
            label = stringResource(action, name),
            retry = item.stage == Stage.RemovalFailed,
            enabled = editable && item.stage != Stage.Removing &&
                (connected || (item.uploaded == 0 && item.stage != Stage.RemovalFailed)),
            onClick = { onRemove(item.id) },
            modifier = Modifier.align(Alignment.TopEnd),
        )
    }
}

@Composable
private fun ImageTile(item: ChatAttachmentChip, modifier: Modifier) {
    val sizePx = with(LocalDensity.current) { 64.dp.roundToPx() }
    val thumbnail by produceState<ImageBitmap?>(null, item.preview, sizePx) {
        value = item.preview?.let { decodeThumbnail(it, sizePx) }
    }
    Box(modifier.size(64.dp).background(MaterialTheme.colorScheme.surfaceContainerHighest), contentAlignment = Alignment.Center) {
        val bitmap = thumbnail
        if (bitmap != null) {
            Image(bitmap, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize())
        } else {
            Icon(
                ImageVector.vectorResource(R.drawable.ic_chat_document), contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        TileProgress(item)
    }
}

@Composable
private fun DocumentCard(item: ChatAttachmentChip, name: String, status: String, failed: Boolean, modifier: Modifier) {
    val context = LocalContext.current
    val detail = when (item.stage) {
        Stage.Ready, Stage.Uploaded -> listOfNotNull(
            item.name?.substringAfterLast('.', "")?.takeIf { it.length in 1..5 }?.uppercase(Locale.ROOT),
            when {
                item.pages > 0 -> pluralStringResource(R.plurals.chat_attachment_pages, item.pages, item.pages)
                item.bytes > 0 -> Formatter.formatShortFileSize(context, item.bytes)
                else -> null
            },
        ).joinToString(" · ")
        else -> status
    }
    val colors = MaterialTheme.colorScheme
    Box(modifier.background(if (failed) colors.errorContainer else colors.surfaceContainerHighest)) {
        Row(
            Modifier.heightIn(min = 56.dp).widthIn(min = 150.dp, max = 220.dp)
                .padding(start = 8.dp, end = 16.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Box(
                Modifier.size(36.dp).clip(RoundedCornerShape(8.dp)).background(if (failed) colors.error else colors.primary),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    ImageVector.vectorResource(R.drawable.ic_chat_document), contentDescription = null,
                    tint = if (failed) colors.onError else colors.onPrimary, modifier = Modifier.size(20.dp),
                )
            }
            Column(Modifier.weight(1f, fill = false)) {
                Text(
                    name, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    color = if (failed) colors.onErrorContainer else colors.onSurface,
                )
                if (detail.isNotEmpty()) {
                    Text(
                        detail, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        color = if (failed) colors.onErrorContainer else colors.onSurfaceVariant,
                    )
                }
            }
        }
        TileProgress(item)
    }
}

/**
 * A thin bar along the tile's bottom edge: determinate while uploading, indeterminate while busy.
 * It takes the tile's size after the tile is measured, so it never widens a card.
 */
@Composable
private fun BoxScope.TileProgress(item: ChatAttachmentChip) {
    val uploading = item.stage == Stage.Uploading && item.total > 0
    if (!uploading && item.stage != Stage.Reading && item.stage != Stage.Removing) return
    Box(Modifier.matchParentSize(), contentAlignment = Alignment.BottomCenter) {
        val bar = Modifier.fillMaxWidth().height(3.dp)
        if (uploading) {
            LinearProgressIndicator(progress = { item.uploaded.toFloat() / item.total }, modifier = bar, drawStopIndicator = {})
        } else {
            LinearProgressIndicator(bar)
        }
    }
}

@Composable
private fun RemoveBadge(label: String, retry: Boolean, enabled: Boolean, onClick: () -> Unit, modifier: Modifier) {
    Box(
        modifier.size(48.dp)
            .clickable(
                interactionSource = null,
                indication = ripple(bounded = false, radius = 18.dp),
                enabled = enabled,
                role = Role.Button,
                onClick = onClick,
            )
            .semantics { contentDescription = label },
        contentAlignment = Alignment.TopEnd,
    ) {
        val colors = MaterialTheme.colorScheme
        Surface(
            shape = CircleShape,
            color = if (enabled) colors.inverseSurface else colors.surfaceVariant,
            contentColor = if (enabled) colors.inverseOnSurface else colors.onSurfaceVariant.copy(alpha = 0.6f),
            border = BorderStroke(1.5.dp, colors.surfaceContainerHigh),
            modifier = Modifier.size(22.dp),
        ) {
            Box(contentAlignment = Alignment.Center) {
                Icon(if (retry) Icons.Filled.Refresh else Icons.Filled.Close, contentDescription = null, modifier = Modifier.size(14.dp))
            }
        }
    }
}

/** A tile-sized, upright thumbnail of the private copy, or `null` when it can't be read. */
private suspend fun decodeThumbnail(file: File, sizePx: Int): ImageBitmap? = withContext(Dispatchers.IO) {
    try {
        val path = file.absolutePath
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(path, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@withContext null
        var sample = 1
        while (minOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= sizePx) sample *= 2
        val bitmap = BitmapFactory.decodeFile(path, BitmapFactory.Options().apply { inSampleSize = sample })
            ?: return@withContext null
        val degrees = runCatching {
            when (ExifInterface(path).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
                ExifInterface.ORIENTATION_ROTATE_90 -> 90f
                ExifInterface.ORIENTATION_ROTATE_180 -> 180f
                ExifInterface.ORIENTATION_ROTATE_270 -> 270f
                else -> 0f
            }
        }.getOrDefault(0f)
        val upright = if (degrees == 0f) bitmap else {
            Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, Matrix().apply { postRotate(degrees) }, true)
        }
        upright.asImageBitmap()
    } catch (_: Exception) {
        null
    }
}
