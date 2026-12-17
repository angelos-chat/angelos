package tech.route.angelos.android.ui

import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.platform.SharedFiles
import kotlinx.coroutines.launch

/**
 * Settings ▸ Storage: what the encrypted chat cache takes on this device, and Clear
 * cached chats, which deletes every copy and its key and says how much it freed. What is on screen
 * stays; chats are kept again as they are opened. Downloaded files follow ([DownloadedFilesSection]).
 */
@Composable
internal fun CachedChatsSection(model: AppModel) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var size by remember { mutableStateOf<Long?>(null) }
    var freed by remember { mutableStateOf<Long?>(null) }
    var clearing by remember { mutableStateOf(false) }
    LaunchedEffect(model) { size = model.chatCacheSize() }
    // On Settings ▸ Storage, whose title names it.
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(stringResource(R.string.settings_cached_chats), style = MaterialTheme.typography.bodyLarge)
        Text(
            stringResource(R.string.settings_cached_chats_description),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        size?.let {
            Text(
                stringResource(R.string.settings_cached_chats_size, Formatter.formatShortFileSize(context, it)),
                style = MaterialTheme.typography.labelMedium,
                modifier = Modifier.testTag("cached-chats-size"),
            )
        }
        OutlinedButton(
            onClick = {
                clearing = true
                scope.launch {
                    try {
                        freed = model.clearChatCache()
                        size = model.chatCacheSize()
                    } finally {
                        clearing = false
                    }
                }
            },
            enabled = !clearing,
            modifier = Modifier.testTag("clear-cached-chats"),
        ) {
            Text(stringResource(R.string.settings_cached_chats_clear))
        }
        freed?.let {
            Text(
                stringResource(R.string.settings_cached_chats_cleared, Formatter.formatShortFileSize(context, it)),
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("cached-chats-cleared").semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
        DownloadedFilesSection(model)
    }
}

/**
 * Settings ▸ Storage: what the message files downloaded to this device take, and Clear
 * downloaded files, which stops downloads on their way, deletes every download and says how much
 * it freed. Copies saved to the device's Downloads are the user's, and stay.
 */
@Composable
private fun DownloadedFilesSection(model: AppModel) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var size by remember { mutableStateOf<Long?>(null) }
    var freed by remember { mutableStateOf<Long?>(null) }
    var clearing by remember { mutableStateOf(false) }
    LaunchedEffect(model) {
        SharedFiles.bindStorage(model.chat, context)
        size = model.downloadedFilesSize()
    }
    Text(
        stringResource(R.string.settings_downloaded_files),
        style = MaterialTheme.typography.bodyLarge,
        modifier = Modifier.padding(top = 8.dp),
    )
    Text(
        stringResource(R.string.settings_downloaded_files_description),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    size?.let {
        Text(
            stringResource(R.string.settings_downloaded_files_size, Formatter.formatShortFileSize(context, it)),
            style = MaterialTheme.typography.labelMedium,
            modifier = Modifier.testTag("downloaded-files-size"),
        )
    }
    OutlinedButton(
        onClick = {
            clearing = true
            scope.launch {
                try {
                    freed = model.clearDownloadedFiles()
                    size = model.downloadedFilesSize()
                } finally {
                    clearing = false
                }
            }
        },
        enabled = !clearing,
        modifier = Modifier.testTag("clear-downloaded-files"),
    ) {
        Text(stringResource(R.string.settings_downloaded_files_clear))
    }
    freed?.let {
        Text(
            stringResource(R.string.settings_downloaded_files_cleared, Formatter.formatShortFileSize(context, it)),
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.testTag("downloaded-files-cleared").semantics { liveRegion = LiveRegionMode.Polite },
        )
    }
}
