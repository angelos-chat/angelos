package tech.route.angelos.android.ui

import android.media.ThumbnailUtils
import android.net.Uri
import android.util.Size
import android.widget.MediaController
import android.widget.VideoView
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.ChatController
import java.io.File

/**
 * The chat's video player ([tech.route.angelos.android.model.MessageFiles.playing]): the whole
 * screen, black, with the platform's controls (play and pause, seeking) a tap away. It starts at
 * once; Back or Close stops it, and Open with hands it to another app.
 */
@Composable
internal fun VideoPlayerOverlay(chat: ChatController) {
    val playing by chat.messageFiles.playing.collectAsStateWithLifecycle()
    val download = playing ?: return
    var failed by remember(download.file) { mutableStateOf(false) }
    AngelosDialog(
        onDismissRequest = chat.messageFiles::closePlayer,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        Box(Modifier.fillMaxSize().background(Color.Black).testTag("video-player")) {
            if (failed) {
                Text(
                    stringResource(R.string.chat_video_failed),
                    color = Color.White,
                    textAlign = TextAlign.Center,
                    modifier = Modifier.align(Alignment.Center).padding(32.dp),
                )
            } else {
                AndroidView(
                    factory = { context ->
                        VideoView(context).apply {
                            val controller = MediaController(context)
                            controller.setAnchorView(this)
                            setMediaController(controller)
                            setOnPreparedListener { start() }
                            setOnErrorListener { _, _, _ ->
                                failed = true
                                true
                            }
                            setVideoURI(Uri.fromFile(download.file))
                        }
                    },
                    onRelease = { it.stopPlayback() },
                    modifier = Modifier.align(Alignment.Center),
                )
            }
            Row(
                Modifier
                    .fillMaxWidth()
                    .background(Color.Black.copy(alpha = 0.45f))
                    .safeDrawingPadding()
                    .padding(horizontal = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconButton(onClick = chat.messageFiles::closePlayer, modifier = Modifier.testTag("video-close")) {
                    Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.chat_video_close), tint = Color.White)
                }
                Text(
                    download.name,
                    color = Color.White,
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                IconButton(onClick = { chat.messageFiles.launchOpenPlayingElsewhere() }, modifier = Modifier.testTag("video-open-with")) {
                    Icon(
                        painterResource(R.drawable.ic_chat_open),
                        contentDescription = stringResource(R.string.chat_file_open_with),
                        tint = Color.White,
                    )
                }
            }
        }
    }
}

/** A video's first frame, no larger than [maxWidth] × [maxHeight]; `null` when it can't be read. Call off the main thread. */
internal fun videoFrame(file: File, maxWidth: Int, maxHeight: Int): ImageBitmap? = try {
    ThumbnailUtils.createVideoThumbnail(file, Size(maxWidth, maxHeight), null).asImageBitmap()
} catch (_: Exception) {
    null
}

/** The round play mark drawn over a video's frame. */
@Composable
internal fun PlayMark(modifier: Modifier = Modifier) {
    Box(
        modifier.size(52.dp).background(Color.Black.copy(alpha = 0.55f), CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        Icon(Icons.Filled.PlayArrow, contentDescription = null, tint = Color.White, modifier = Modifier.size(30.dp))
    }
}
