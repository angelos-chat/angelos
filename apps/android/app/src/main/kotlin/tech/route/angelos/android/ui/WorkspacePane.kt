package tech.route.angelos.android.ui

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.key
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.ArrowForward
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.core.CodeHighlight
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.CodeSpan
import tech.route.angelos.android.core.DiffGutterKind
import tech.route.angelos.android.core.DiffLine
import tech.route.angelos.android.core.DiffLineKind
import tech.route.angelos.android.core.FilePreviewKind
import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.PreviewOriginMode
import tech.route.angelos.android.core.PreviewTarget
import tech.route.angelos.android.core.classifyFilePreview
import tech.route.angelos.android.core.codeLanguageLabel
import tech.route.angelos.android.core.findInCode
import tech.route.angelos.android.core.previewFileEntryUrl
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.BackgroundActivity
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.CODE_DISPLAY_LINE_CAP
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.ChatSession
import tech.route.angelos.android.model.CodeViewState
import tech.route.angelos.android.model.FileContent
import tech.route.angelos.android.model.FileTransfer
import tech.route.angelos.android.model.FilesPane
import tech.route.angelos.android.model.IndexedCodeMatch
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.OpenFile
import tech.route.angelos.android.model.PreviewMode
import tech.route.angelos.android.model.PreviewPane
import tech.route.angelos.android.model.PreviewProvenance
import tech.route.angelos.android.model.PreviewTab
import tech.route.angelos.android.model.ProfileScope
import tech.route.angelos.android.model.ProjectRoot
import tech.route.angelos.android.model.RailPane
import tech.route.angelos.android.R
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.SessionMarks
import tech.route.angelos.android.model.SessionTarget
import tech.route.angelos.android.model.WorkspaceRailController
import tech.route.angelos.android.model.capDisplayLine
import tech.route.angelos.android.model.diffCopyText
import tech.route.angelos.android.model.diffSearchText
import tech.route.angelos.android.model.gutterDigits
import tech.route.angelos.android.model.projectFolderLabels
import tech.route.angelos.android.platform.copyToClipboard
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The tabs the Android workspace offers (Routines belongs to Bots mode, a later phase). */
internal val workspaceTabs: List<RailPane> = RailPane.pass1Panes + RailPane.pass2Panes

/**
 * Workspace pane: Details, Files (tree, viewer, editor), Preview (Pass 1), Review with the ship
 * bar, Artifacts, Agents & Processes and Checkpoints (Pass 2). Files and Review show only for a
 * chat in a stored project, rooted at its folders.
 */
@Composable
internal fun WorkspacePaneOverlay(
    session: ChatSession,
    marks: SessionMarks,
    chat: ChatController,
    connected: Boolean,
    paused: Boolean = false,
    onResume: () -> Unit = {},
) {
    val rail = chat.rail
    val prefs by rail.railPreferences.collectAsStateWithLifecycle()
    val railState by rail.state.collectAsStateWithLifecycle()
    val projectTrees by chat.projectTrees.collectAsStateWithLifecycle()
    val storedProjects by chat.storedProjects.collectAsStateWithLifecycle()
    val target = SessionTarget(
        ref = session.ref,
        profile = session.profile,
        title = chat.titleFor(session.ref, marks.title),
    )
    val profileScope = ProfileScope(session.ref.gatewayId, session.profile)
    val projectRoot = railState.projectRoots[session.ref]
    val offeredTabs = remember(prefs.sidebarMode, projectRoot != null) {
        RailPane.offered(prefs.sidebarMode, inProject = projectRoot != null)
    }
    // Outside a project the owner's Files or Review waits for the next project chat.
    val selectedPane = prefs.railPane.takeIf { it in offeredTabs } ?: RailPane.Details

    LaunchedEffect(session.ref, connected) {
        if (connected) rail.loadProject(target)
    }
    // A rename, a folder taken out, an archive or a move re-roots Files and Review.
    LaunchedEffect(session.ref, projectTrees[profileScope], storedProjects[profileScope]) {
        rail.syncProject(target)
    }
    LaunchedEffect(selectedPane, session.ref, connected, projectRoot?.folder) {
        if (connected) {
            rail.loadRailPane(selectedPane)
        }
    }

    BackHandler { rail.closeRail() }

    Surface(
        color = MaterialTheme.colorScheme.background,
        modifier = Modifier.fillMaxSize().testTag("workspace-pane"),
    ) {
        DestinationScaffold(
            title = "Workspace",
            navigationIcon = {
                IconButton(onClick = { rail.closeRail() }) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Close workspace")
                }
            },
        ) { padding ->
            Column(Modifier.fillMaxSize().padding(padding)) {
                val selectedIndex = offeredTabs.indexOf(selectedPane).coerceAtLeast(0)
                PrimaryScrollableTabRow(selectedTabIndex = selectedIndex, edgePadding = 0.dp) {
                    for (pane in offeredTabs) {
                        Tab(
                            selected = pane == selectedPane,
                            onClick = { rail.showRail(pane) },
                            text = { Text(pane.title) },
                        )
                    }
                }
                if (selectedPane in RailPane.projectPanes) {
                    ProjectFolderPicker(projectRoot) { rail.chooseProjectFolder(target, it) }
                }
                when (selectedPane) {
                    RailPane.Details -> DetailsPaneContent(session, marks, target)
                    RailPane.Files -> FilesPaneContent(
                        target = target,
                        pane = railState.files[session.ref],
                        rail = rail,
                        connected = connected,
                    )
                    RailPane.Preview -> PreviewPaneContent(
                        target = target,
                        pane = railState.previews[session.ref],
                        chat = chat,
                        rail = rail,
                        connected = connected,
                        paused = paused,
                        onResume = onResume,
                    )
                    RailPane.Review -> ReviewPaneContent(target, railState.reviews[session.ref], rail, connected)
                    RailPane.Artifacts -> ArtifactsPaneContent(target, railState.artifacts[session.ref], rail, connected)
                    RailPane.Activity -> ActivityPaneContent(target, railState.activity[session.ref], rail, connected)
                    RailPane.Rollback -> CheckpointsPaneContent(target, railState.rollback[session.ref], rail, connected)
                    RailPane.Routines -> RoutinesPaneContent(chat)
                }
            }
        }
    }
}

/** The project's folders for Files and Review to show, when it has more than one. */
@Composable
private fun ProjectFolderPicker(root: ProjectRoot?, onChoose: (String) -> Unit) {
    val folders = root?.project?.folders.orEmpty()
    if (folders.size < 2) return
    val labels = remember(folders) { projectFolderLabels(folders) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 16.dp)
            .testTag("project-folder-picker"),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        folders.forEachIndexed { index, folder ->
            FilterChip(
                selected = folder == root?.folder,
                onClick = { onChoose(folder) },
                label = { Text(labels[index], maxLines = 1, overflow = TextOverflow.Ellipsis) },
            )
        }
    }
}

@Composable
private fun DetailsPaneContent(
    session: ChatSession,
    marks: SessionMarks,
    target: SessionTarget,
) {
    val info = marks.info
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        DetailRow("Session", target.title)
        DetailRow("Profile", target.profile)
        DetailRow("Session ID", session.ref.sessionId)
        info.model?.takeIf { it.isNotBlank() }?.let { DetailRow("Model", it) }
        info.provider?.takeIf { it.isNotBlank() }?.let { DetailRow("Provider", it) }
        info.cwd?.takeIf { it.isNotBlank() }?.let { DetailRow("Working Folder", it) }
        info.approvalMode?.takeIf { it.isNotBlank() }?.let { DetailRow("Approval Mode", it) }
        marks.usage?.let { usage ->
            DetailRow("Tokens", "${usage.inputTokens ?: 0uL} in / ${usage.outputTokens ?: 0uL} out")
        }
    }
}

@Composable
private fun DetailRow(label: String, value: String) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        SelectionContainer {
            Text(value, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

@Composable
private fun FilesPaneContent(
    target: SessionTarget,
    pane: FilesPane?,
    rail: WorkspaceRailController,
    connected: Boolean,
) {
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize()) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = pane?.rootPath ?: "Files",
                style = MaterialTheme.typography.labelLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            IconButton(
                onClick = { scope.launch { rail.refreshFiles(target) } },
                enabled = connected,
            ) {
                Icon(Icons.Filled.Refresh, contentDescription = "Refresh files")
            }
        }
        HorizontalDivider()
        when (val rootState = pane?.root) {
            null, LoadState.Loading -> {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator()
                }
            }
            is LoadState.Failed -> {
                Column(
                    modifier = Modifier.fillMaxSize().padding(24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    Text(rootState.message, color = MaterialTheme.colorScheme.error)
                    Spacer(Modifier.height(8.dp))
                    Button(onClick = { scope.launch { rail.refreshFiles(target) } }, enabled = connected) {
                        Text("Retry")
                    }
                }
            }
            is LoadState.Loaded -> {
                val rows = remember(pane, rootState.value) {
                    flattenVisibleTree(pane, rootState.value, depth = 0)
                }
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(vertical = 8.dp),
                ) {
                    items(rows, key = { it.key }) { row ->
                        when (row) {
                            is FileTreeRow.Entry -> {
                                val expanded = row.entry.path in pane.expanded
                                val selected = pane.selected == row.entry.path
                                Surface(
                                    color = if (selected) {
                                        MaterialTheme.colorScheme.secondaryContainer
                                    } else {
                                        Color.Transparent
                                    },
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clickable {
                                            if (row.entry.isDirectory) {
                                                scope.launch { rail.toggleFolder(target, row.entry.path) }
                                            } else if (classifyFilePreview(row.entry.path) == FilePreviewKind.MARKDOWN) {
                                                rail.openPreview(target.ref, row.entry.path, reveal = true, provenance = PreviewProvenance.File)
                                            } else {
                                                rail.launchOpenFile(target, row.entry.path)
                                            }
                                        },
                                ) {
                                    Row(
                                        modifier = Modifier
                                            .padding(start = (16 + row.depth * 16).dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Text(
                                            text = when {
                                                row.entry.isDirectory && expanded -> "▾ ${row.entry.name}"
                                                row.entry.isDirectory -> "▸ ${row.entry.name}"
                                                else -> row.entry.name
                                            },
                                            style = MaterialTheme.typography.bodyMedium,
                                            modifier = Modifier.weight(1f),
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        if (!row.entry.isDirectory && classifyFilePreview(row.entry.path) in listOf(FilePreviewKind.WEB_DOCUMENT, FilePreviewKind.MARKDOWN)) {
                                            TextButton(
                                                onClick = {
                                                    rail.openPreview(
                                                        ref = target.ref,
                                                        source = row.entry.path,
                                                        label = row.entry.name,
                                                        reveal = true,
                                                        provenance = PreviewProvenance.File,
                                                    )
                                                },
                                                modifier = Modifier.testTag("file-open-preview"),
                                            ) {
                                                Text("Preview")
                                            }
                                        }
                                        TextButton(
                                            onClick = {
                                                rail.insertReference(target, row.entry.path, row.entry.isDirectory)
                                                rail.closeRail()
                                            },
                                        ) {
                                            Text("@ref")
                                        }
                                    }
                                }
                            }
                            is FileTreeRow.Status -> {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(start = (16 + row.depth * 16).dp, end = 16.dp, top = 4.dp, bottom = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Text(
                                        text = row.message,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = if (row.isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                                        modifier = Modifier.weight(1f),
                                    )
                                    if (row.isError) {
                                        TextButton(onClick = { scope.launch { rail.loadFolder(target, row.folderPath) } }) {
                                            Text("Retry")
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

private sealed interface FileTreeRow {
    val key: String

    data class Entry(val entry: FsEntry, val depth: Int) : FileTreeRow {
        override val key: String get() = "entry:${entry.path}"
    }

    data class Status(
        val folderPath: String,
        val depth: Int,
        val message: String,
        val isError: Boolean,
    ) : FileTreeRow {
        override val key: String get() = "status:$folderPath:$message"
    }
}

private fun flattenVisibleTree(pane: FilesPane, folderPath: String, depth: Int): List<FileTreeRow> {
    val listing = pane.listings[folderPath]
    return when (listing) {
        null, LoadState.Loading -> listOf(FileTreeRow.Status(folderPath, depth, "Loading…", isError = false))
        is LoadState.Failed -> listOf(FileTreeRow.Status(folderPath, depth, listing.message, isError = true))
        is LoadState.Loaded -> buildList {
            for (entry in listing.value) {
                add(FileTreeRow.Entry(entry, depth))
                if (entry.isDirectory && entry.path in pane.expanded) {
                    addAll(flattenVisibleTree(pane, entry.path, depth + 1))
                }
            }
        }
    }
}

/**
 * Full-screen overlay for viewing/editing an [OpenFile], opened either from the Files tree
 * or by tapping a file in a chat message. [onSave] copies the file where the user picks,
 * [onShare] offers it to another app; a large one's download shows from [transfers] under
 * [transferKey], with Cancel.
 */
@Composable
internal fun FileViewerOverlay(
    openFile: OpenFile,
    rail: WorkspaceRailController,
    connected: Boolean,
    onSave: (() -> Unit)? = null,
    onShare: (() -> Unit)? = null,
    transfers: StateFlow<Map<String, FileTransfer>>? = null,
    transferKey: String = "",
    onCancelTransfer: (String) -> Unit = {},
) {
    BackHandler { rail.closeOpenFile() }
    val transfer = transfers?.collectAsStateWithLifecycle()?.value?.get(transferKey)

    Surface(
        color = MaterialTheme.colorScheme.background,
        modifier = Modifier.fillMaxSize().testTag("file-viewer-overlay"),
    ) {
        DestinationScaffold(
            title = openFile.name,
            navigationIcon = {
                IconButton(onClick = { rail.closeOpenFile() }) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Close file")
                }
            },
            actions = {
                if (openFile.isEditing) {
                    TextButton(
                        onClick = { rail.cancelEditingOpenFile() },
                        enabled = !openFile.saving,
                    ) {
                        Text("Cancel")
                    }
                    Button(
                        onClick = { rail.requestSaveOpenFile(openFile.draftText) },
                        enabled = !openFile.saving && connected,
                        modifier = Modifier.padding(end = 8.dp),
                    ) {
                        Text(if (openFile.saving) "Saving…" else "Save")
                    }
                } else {
                    if (classifyFilePreview(openFile.path) != FilePreviewKind.SOURCE_ONLY) {
                        TextButton(
                            onClick = {
                                rail.closeOpenFile()
                                rail.openPreview(
                                    ref = openFile.ref,
                                    source = openFile.path,
                                    label = openFile.name,
                                    reveal = true,
                                    provenance = PreviewProvenance.File,
                                )
                            },
                            modifier = Modifier.testTag("file-viewer-open-preview"),
                        ) {
                            Text("Preview")
                        }
                    }
                    if (openFile.isEditable) {
                        TextButton(onClick = { rail.beginEditingOpenFile() }) {
                            Text("Edit")
                        }
                    }
                    if (transfer != null) {
                        IconButton(onClick = { onCancelTransfer(transferKey) }, modifier = Modifier.testTag("file-viewer-cancel")) {
                            Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.chat_file_cancel_download, openFile.name))
                        }
                    } else {
                        if (onShare != null) {
                            IconButton(onClick = onShare, enabled = connected, modifier = Modifier.testTag("file-viewer-share")) {
                                Icon(painterResource(R.drawable.ic_chat_share), contentDescription = stringResource(R.string.chat_file_share, openFile.name))
                            }
                        }
                        if (onSave != null) {
                            IconButton(onClick = onSave, enabled = connected, modifier = Modifier.testTag("file-viewer-save")) {
                                Icon(painterResource(R.drawable.ic_chat_save), contentDescription = stringResource(R.string.chat_file_save, openFile.name))
                            }
                        }
                    }
                    IconButton(onClick = { rail.launchReloadOpenFile() }, enabled = connected) {
                        Icon(Icons.Filled.Refresh, contentDescription = "Reload file")
                    }
                }
            },
        ) { padding ->
            Column(Modifier.fillMaxSize().padding(padding)) {
                Text(
                    text = openFile.path,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                )
                transfer?.let { TransferProgress(it, Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) }
                openFile.saveError?.let { error ->
                    Surface(
                        color = MaterialTheme.colorScheme.errorContainer,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
                    ) {
                        Text(
                            text = error,
                            color = MaterialTheme.colorScheme.onErrorContainer,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                }
                HorizontalDivider()
                OpenFileBody(
                    openFile = openFile,
                    onDraftChange = rail::updateOpenFileDraft,
                    onRetry = { rail.launchReloadOpenFile() },
                    modifier = Modifier.weight(1f).fillMaxWidth(),
                )
            }
        }
    }
}

@Composable
internal fun OpenFileBody(
    openFile: OpenFile,
    onDraftChange: (String) -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    when (val content = openFile.content) {
        LoadState.Loading -> {
            Box(modifier, contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
        }
        is LoadState.Failed -> {
            Column(
                modifier = modifier.padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Text(content.message, color = MaterialTheme.colorScheme.error)
                Spacer(Modifier.height(8.dp))
                Button(onClick = onRetry) { Text("Retry") }
            }
        }
        is LoadState.Loaded -> {
            when (val fileContent = content.value) {
                is FileContent.Image -> {
                    // Decoded off the main thread, at most twice the screen's size: room to zoom in.
                    val screen = LocalConfiguration.current
                    val maxPx = with(LocalDensity.current) { (maxOf(screen.screenWidthDp, screen.screenHeightDp).dp * 2).roundToPx() }.coerceAtLeast(1)
                    val decoded by produceState<ImageDecode>(ImageDecode.Decoding, fileContent.image.data, maxPx) {
                        value = decodePreview(fileContent.image.data, maxPx, maxPx)?.let(ImageDecode::Done) ?: ImageDecode.Failed
                    }
                    Box(modifier, contentAlignment = Alignment.Center) {
                        when (val image = decoded) {
                            ImageDecode.Decoding -> CircularProgressIndicator()
                            is ImageDecode.Done -> if (isAnimatedGif(fileContent.image.data)) {
                                AnimatedGifPreview(fileContent.image.data, image.bitmap, openFile.name, Modifier.fillMaxSize())
                            } else {
                                ZoomableImage(image.bitmap, openFile.name, Modifier.fillMaxSize())
                            }
                            ImageDecode.Failed -> Text(
                                "Could not decode image (${fileContent.image.mimeType}).",
                                Modifier.padding(16.dp),
                            )
                        }
                    }
                }
                is FileContent.Pdf -> PdfPages(fileContent.file.data, openFile.name, modifier)
                is FileContent.Text -> {
                    Column(modifier) {
                        if (fileContent.file.truncated) {
                            ReadOnlyNoticeBanner("File is truncated (${fileContent.file.byteSize} bytes) and opened read-only.")
                        } else if (openFile.hasLossyUtf8) {
                            ReadOnlyNoticeBanner("File contains non-UTF-8 bytes and is opened read-only.")
                        }
                        if (openFile.isEditing) {
                            OutlinedTextField(
                                value = openFile.draftText,
                                onValueChange = onDraftChange,
                                modifier = Modifier
                                    .fillMaxSize()
                                    .padding(12.dp)
                                    .testTag("file-editor-field"),
                                textStyle = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            )
                        } else {
                            SyntaxHighlightedCodeView(
                                documentKey = "${openFile.id}:${openFile.path}",
                                revision = openFile.revision,
                                fullText = fileContent.file.text,
                                code = fileContent.code,
                                language = fileContent.language,
                                gutterMarks = openFile.gutterMarks,
                                copyLabel = openFile.name,
                                modifier = Modifier.weight(1f).fillMaxWidth(),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ReadOnlyNoticeBanner(message: String) {
    Surface(
        color = MaterialTheme.colorScheme.secondaryContainer,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
    ) {
        Text(
            text = message,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSecondaryContainer,
            modifier = Modifier.padding(10.dp),
        )
    }
}

@Composable
internal fun SyntaxHighlightedCodeView(
    documentKey: String,
    revision: Long,
    fullText: String,
    code: CodeHighlight,
    language: CodeLanguage?,
    modifier: Modifier = Modifier,
    gutterMarks: Map<Int, DiffGutterKind> = emptyMap(),
    copyLabel: String = "File",
) {
    val syntax = ChatSyntax.current
    val colors = AngelosTheme.colors
    val lines = code.lines
    val label = remember(language) { language?.let(::codeLanguageLabel) }
    val digits = remember(lines.size) { gutterDigits(lines.size) }
    val maxChars = remember(code) { lines.maxOfOrNull { it.text.length.coerceAtMost(CODE_DISPLAY_LINE_CAP) } ?: 0 }
    CodeViewerShell(documentKey, revision, fullText, fullText, copyLabel, lines.size, label, true, maxChars, digits + 2, "code-view-list", modifier) { state, rowMod, style, charDp, matchBg, activeBg ->
        val numWidth = charDp * digits + 10.dp
        val activeMatches = if (state.revision == revision) state.matchesByLine else emptyMap()
        items(count = lines.size, key = { it }) { index ->
            val line = lines[index]
            val mark = gutterMarks[index]
            val gutterColor = when (mark) {
                DiffGutterKind.ADDED -> colors.success
                DiffGutterKind.MODIFIED -> colors.warning
                DiffGutterKind.DELETED -> colors.danger
                null -> Color.Transparent
            }
            val annotated = buildViewerLineText(line.text, line.spans, activeMatches[index], state.activeMatchIndex, syntax, colors.muted, matchBg, activeBg)
            Row(
                rowMod
                    .background(if (state.highlightedLine == index) colors.accentSoft else Color.Transparent)
                    .drawBehind {
                        if (mark != null) drawRect(gutterColor, Offset.Zero, Size(3.dp.toPx(), if (mark == DiffGutterKind.DELETED) 6.dp.toPx().coerceAtMost(size.height) else size.height))
                    }
                    .padding(start = 6.dp, end = 12.dp, top = 1.dp, bottom = 1.dp)
                    .testTag("code-line-${index + 1}"),
            ) {
                DisableSelection {
                    val markTag = mark?.let { Modifier.testTag("code-gutter-${index + 1}-${it.name.lowercase()}") } ?: Modifier
                    Text("${index + 1}", style = style.copy(color = colors.muted, textAlign = TextAlign.End), softWrap = false, modifier = markTag.width(numWidth).padding(end = 10.dp))
                }
                Text(annotated, style = style, softWrap = state.wrap)
            }
        }
    }
}

@Composable
internal fun DiffCodeView(documentKey: String, lines: List<DiffLine>, modifier: Modifier = Modifier, copyLabel: String = "Diff") {
    val syntax = ChatSyntax.current
    val colors = AngelosTheme.colors
    val revision = remember(lines) { System.identityHashCode(lines).toLong() }
    val searchText = remember(lines) { diffSearchText(lines) }
    val copyText = remember(lines) { diffCopyText(lines) }
    val oldDigits = remember(lines) { gutterDigits(lines.mapNotNull { it.oldLine?.toInt() }.maxOrNull() ?: 1) }
    val newDigits = remember(lines) { gutterDigits(lines.mapNotNull { it.newLine?.toInt() }.maxOrNull() ?: 1) }
    val maxChars = remember(lines) { lines.maxOfOrNull { it.text.length.coerceAtMost(CODE_DISPLAY_LINE_CAP) } ?: 0 }
    CodeViewerShell(documentKey, revision, searchText, copyText, copyLabel, lines.size, null, false, maxChars, oldDigits + newDigits + 4, "diff-view-list", modifier) { state, rowMod, style, charDp, matchBg, activeBg ->
        val oldW = charDp * oldDigits + 6.dp
        val newW = charDp * newDigits + 6.dp
        val activeMatches = if (state.revision == revision) state.matchesByLine else emptyMap()
        items(count = lines.size, key = { it }) { index ->
            val line = lines[index]
            val bg = when (line.kind) {
                DiffLineKind.ADDED -> syntax.added
                DiffLineKind.REMOVED -> syntax.removed
                DiffLineKind.HUNK -> colors.accentSoft
                DiffLineKind.FILE, DiffLineKind.META, DiffLineKind.CONTEXT -> Color.Transparent
            }
            val ink = if (line.kind in setOf(DiffLineKind.FILE, DiffLineKind.META, DiffLineKind.HUNK)) colors.muted else colors.text
            val marker = when (line.kind) {
                DiffLineKind.ADDED -> "+"
                DiffLineKind.REMOVED -> "-"
                DiffLineKind.CONTEXT -> " "
                DiffLineKind.FILE, DiffLineKind.META, DiffLineKind.HUNK -> ""
            }
            val annotated = buildViewerLineText(line.text, emptyList(), activeMatches[index], state.activeMatchIndex, syntax, colors.muted, matchBg, activeBg)
            Row(rowMod.background(bg).padding(horizontal = 8.dp, vertical = 1.dp).testTag("diff-row-$index")) {
                DisableSelection {
                    val numStyle = style.copy(color = colors.muted, textAlign = TextAlign.End)
                    Text(line.oldLine?.toString().orEmpty(), style = numStyle, softWrap = false, modifier = Modifier.width(oldW).padding(end = 6.dp))
                    Text(line.newLine?.toString().orEmpty(), style = numStyle, softWrap = false, modifier = Modifier.width(newW).padding(end = 6.dp))
                    Text(marker, style = style.copy(color = ink), softWrap = false, modifier = Modifier.width(charDp + 4.dp))
                }
                Text(annotated, style = style.copy(color = ink), softWrap = state.wrap)
            }
        }
    }
}

@Composable
private fun CodeViewerShell(
    documentKey: String, revision: Long, searchText: String, copyText: String, copyLabel: String,
    lineCount: Int, languageLabel: String?, allowGoTo: Boolean, maxVisibleChars: Int, gutterChars: Int,
    listTag: String, modifier: Modifier,
    rows: LazyListScope.(CodeViewState, Modifier, TextStyle, Dp, Color, Color) -> Unit,
) {
    val colors = AngelosTheme.colors
    val listState = rememberLazyListState()
    val hScroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    var state by remember(documentKey) { mutableStateOf(CodeViewState(documentKey = documentKey, revision = revision)) }
    LaunchedEffect(documentKey, revision) { state = state.forDocument(documentKey, revision) }
    LaunchedEffect(state.wrap) { if (state.wrap) hScroll.scrollTo(0) }
    LaunchedEffect(state.documentKey, state.revision, state.findRevision, searchText) {
        if (state.revision != revision) return@LaunchedEffect
        val q = state.query
        val qRev = state.findRevision
        if (q.isEmpty() || '\n' in q) return@LaunchedEffect
        val found = withContext(Dispatchers.Default) { findInCode(searchText, q, state.caseSensitive) }
        state = state.applyFindResults(state.documentKey, revision, qRev, found)
    }
    val codeStyle = monoStyle(MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp, lineHeight = 20.sp), colors.text)
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val charPx = remember(measurer, codeStyle, density) { measurer.measure("0", style = codeStyle).size.width.coerceAtLeast(1) }
    val charDp = with(density) { charPx.toDp() }
    val matchBg = colors.accentLine
    val activeBg = colors.warning.copy(alpha = if (colors.isDark) 0.40f else 0.30f)
    BackHandler(enabled = state.findOpen || state.gotoOpen) { state = if (state.findOpen) state.closeFind() else state.closeGoTo() }
    Column(modifier) {
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp, vertical = 2.dp).testTag("code-view-bar"),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            languageLabel?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = colors.muted, modifier = Modifier.padding(horizontal = 6.dp).testTag("code-view-language")) }
            FilterChip(selected = state.wrap, onClick = { state = state.toggleWrap() }, label = { Text("Wrap") }, modifier = Modifier.testTag("code-view-wrap"))
            IconButton(onClick = { state = if (state.findOpen) state.closeFind() else state.openFind() }, modifier = Modifier.size(36.dp).testTag("code-view-find")) {
                Icon(Icons.Filled.Search, contentDescription = "Find")
            }
            if (allowGoTo) TextButton(onClick = { state = if (state.gotoOpen) state.closeGoTo() else state.openGoTo() }, modifier = Modifier.testTag("code-view-goto")) { Text("Go to") }
            CopyButton(copyText, copyLabel, labelled = false, modifier = Modifier.testTag("code-view-copy"))
        }
        if (state.findOpen) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp).testTag("code-find-bar"), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                OutlinedTextField(
                    value = state.query, onValueChange = { state = state.setQuery(it) }, placeholder = { Text("Find") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search), keyboardActions = KeyboardActions(onSearch = { state = state.nextMatch() }),
                    modifier = Modifier.weight(1f).testTag("code-find-input"),
                )
                if (state.matchCountLabel.isNotEmpty()) Text(state.matchCountLabel, style = MaterialTheme.typography.labelSmall, color = colors.muted, modifier = Modifier.testTag("code-find-count"))
                FilterChip(selected = state.caseSensitive, onClick = { state = state.toggleCaseSensitive() }, label = { Text("Aa") }, modifier = Modifier.testTag("code-find-case"))
                IconButton(onClick = { state = state.previousMatch() }, enabled = state.matches.isNotEmpty(), modifier = Modifier.size(32.dp).testTag("code-find-prev")) { Icon(Icons.Filled.KeyboardArrowUp, "Previous match") }
                IconButton(onClick = { state = state.nextMatch() }, enabled = state.matches.isNotEmpty(), modifier = Modifier.size(32.dp).testTag("code-find-next")) { Icon(Icons.Filled.KeyboardArrowDown, "Next match") }
                IconButton(onClick = { state = state.closeFind() }, modifier = Modifier.size(32.dp).testTag("code-find-close")) { Icon(Icons.Filled.Close, "Close find") }
            }
        }
        if (allowGoTo && state.gotoOpen) {
            val submit = {
                val (next, lineIdx) = state.submitGoTo(lineCount)
                state = next
                if (lineIdx != null) scope.launch {
                    listState.scrollToItem(lineIdx)
                    hScroll.scrollTo(0)
                }
            }
            Column(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp).testTag("code-goto-bar")) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    OutlinedTextField(
                        value = state.gotoInput, onValueChange = { state = state.setGoToInput(it) }, placeholder = { Text("Line 1–${lineCount.coerceAtLeast(1)}") },
                        isError = state.gotoError != null, singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Go),
                        keyboardActions = KeyboardActions(onGo = { submit() }), modifier = Modifier.weight(1f).testTag("code-goto-input"),
                    )
                    TextButton(onClick = submit, modifier = Modifier.testTag("code-goto-submit")) { Text("Go") }
                    IconButton(onClick = { state = state.closeGoTo() }, modifier = Modifier.size(32.dp).testTag("code-goto-close")) { Icon(Icons.Filled.Close, "Close go to line") }
                }
                state.gotoError?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(top = 2.dp).testTag("code-goto-error")) }
            }
        }
        HorizontalDivider()
        CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
            BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                val maxRowMinWidth = with(density) { 200_000.toDp() }
                val contentMinWidth = maxOf(maxWidth, charDp * (maxVisibleChars + gutterChars) + 32.dp)
                    .coerceAtMost(maxRowMinWidth)
                val viewportPx = constraints.maxWidth
                LaunchedEffect(state.activeMatch, state.wrap) {
                    val match = state.activeMatch ?: return@LaunchedEffect
                    listState.scrollToItem(match.line.toInt().coerceIn(0, (lineCount - 1).coerceAtLeast(0)))
                    if (!state.wrap) hScroll.scrollTo((match.start.toInt().coerceAtMost(CODE_DISPLAY_LINE_CAP) * charPx - viewportPx / 3).coerceAtLeast(0))
                }
                val rowMod = if (state.wrap) Modifier.fillMaxWidth() else Modifier.widthIn(min = contentMinWidth)
                val listMod = if (state.wrap) Modifier.fillMaxSize() else Modifier.fillMaxSize().horizontalScroll(hScroll)
                SelectionContainer(Modifier.fillMaxSize()) {
                    LazyColumn(state = listState, modifier = listMod.testTag(listTag), contentPadding = PaddingValues(vertical = 8.dp)) {
                        rows(state, rowMod, codeStyle, charDp, matchBg, activeBg)
                    }
                }
            }
        }
    }
}

private fun buildViewerLineText(
    text: String, spans: List<CodeSpan>, matches: List<IndexedCodeMatch>?, activeIndex: Int,
    syntax: ChatSyntax, muted: Color, matchBg: Color, activeBg: Color,
): AnnotatedString = buildAnnotatedString {
    val displayed = capDisplayLine(text)
    val len = displayed.text.length
    append(displayed.text)
    for (span in spans) {
        val s = span.start.toInt().coerceIn(0, len)
        val e = span.end.toInt().coerceIn(s, len)
        if (s < e) codeTokenSpanStyle(span.kind, syntax, muted)?.let { addStyle(it, s, e) }
    }
    matches?.forEach { item ->
        val s = item.match.start.toInt().coerceIn(0, len)
        val e = item.match.end.toInt().coerceIn(s, len)
        if (s < e) addStyle(SpanStyle(background = if (item.index == activeIndex) activeBg else matchBg), s, e)
    }
    if (displayed.isTruncated) {
        val tailStart = length
        append("  ${displayed.tailLabel}")
        addStyle(SpanStyle(color = muted, fontStyle = FontStyle.Italic), tailStart, length)
    }
}

// MARK: - Preview

@Composable
private fun PreviewPaneContent(
    target: SessionTarget,
    pane: PreviewPane?,
    chat: ChatController,
    rail: WorkspaceRailController,
    connected: Boolean,
    paused: Boolean,
    onResume: () -> Unit,
) {
    val selected = pane?.selected
    val logicalAddress = selected?.displayAddress.orEmpty()
    var addressInput by remember(target.ref, selected?.id, logicalAddress) {
        mutableStateOf(logicalAddress)
    }
    val appActive by chat.appActive.collectAsState()
    val context = LocalContext.current
    val webController = remember(selected?.id) { PreviewWebViewController() }

    val openExternalViaTrustedLinks: (String) -> Unit = remember(chat, context) {
        { url ->
            chat.trustedLinks.request(url) {
                runCatching {
                    context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url).normalizeScheme()))
                }
            }
        }
    }

    Column(Modifier.fillMaxSize().testTag("preview-pane")) {
        // Compact browser bar: Back, Forward, Reload, Copy logical address, and Preview/Source toggle (D7).
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            IconButton(
                onClick = { webController.goBack() },
                enabled = selected?.usesWebView == true && webController.canGoBack,
                modifier = Modifier.size(36.dp).testTag("preview-back"),
            ) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
            }
            IconButton(
                onClick = { webController.goForward() },
                enabled = selected?.usesWebView == true && webController.canGoForward,
                modifier = Modifier.size(36.dp).testTag("preview-forward"),
            ) {
                Icon(Icons.AutoMirrored.Filled.ArrowForward, contentDescription = "Forward")
            }
            IconButton(
                onClick = { selected?.let { rail.reloadPreview(target.ref, it.id) } },
                enabled = selected != null && !paused,
                modifier = Modifier.size(36.dp).testTag("preview-reload"),
            ) {
                Icon(Icons.Filled.Refresh, contentDescription = "Reload preview")
            }
            TextButton(
                onClick = {
                    val addr = selected?.displayAddress?.takeIf { it.isNotBlank() } ?: return@TextButton
                    copyToClipboard(context, "Address", addr)
                    chat.postNotice("Address copied.")
                },
                enabled = selected != null && logicalAddress.isNotBlank(),
                modifier = Modifier.testTag("preview-copy"),
            ) {
                Text("Copy")
            }
            Spacer(Modifier.weight(1f))
            if (selected?.canToggleSource == true) {
                val markdown = selected.fileKind == FilePreviewKind.MARKDOWN
                FilterChip(
                    selected = selected.mode == PreviewMode.Preview,
                    onClick = { rail.setPreviewMode(target.ref, selected.id, PreviewMode.Preview) },
                    label = { Text(if (markdown) "Formatted" else "Preview") },
                    modifier = Modifier.testTag("preview-mode-preview"),
                )
                Spacer(Modifier.width(4.dp))
                FilterChip(
                    selected = selected.mode == PreviewMode.Source,
                    onClick = { rail.setPreviewMode(target.ref, selected.id, PreviewMode.Source) },
                    label = { Text(if (markdown) "Raw" else "Source") },
                    modifier = Modifier.testTag("preview-mode-source"),
                )
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = addressInput,
                onValueChange = { addressInput = it },
                placeholder = { Text("URL or file path") },
                supportingText = rail.previewAddressHint(target.ref)?.let { hint ->
                    { Text(hint, modifier = Modifier.testTag("preview-address-hint")) }
                },
                singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                keyboardActions = KeyboardActions(
                    onGo = {
                        if (addressInput.isNotBlank()) {
                            rail.openPreview(target.ref, addressInput, reveal = false)
                        }
                    },
                ),
                modifier = Modifier.weight(1f).testTag("preview-address-input"),
            )
            OutlinedButton(
                onClick = {
                    if (addressInput.isNotBlank()) {
                        rail.openPreview(target.ref, addressInput, reveal = false)
                    }
                },
                modifier = Modifier.testTag("preview-address-open"),
            ) {
                Text("Open")
            }
        }
        val tabs = pane?.tabs.orEmpty()
        if (tabs.isNotEmpty()) {
            LazyRow(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                items(tabs, key = { it.id }) { tab ->
                    FilterChip(
                        selected = tab.id == selected?.id,
                        onClick = { rail.selectPreviewTab(target.ref, tab.id) },
                        label = {
                            Text(tab.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        },
                        trailingIcon = {
                            IconButton(
                                onClick = { rail.closePreviewTab(target.ref, tab.id) },
                                modifier = Modifier.size(18.dp),
                            ) {
                                Icon(Icons.Filled.Close, contentDescription = "Close preview tab")
                            }
                        },
                    )
                }
            }
        }
        if (selected?.isExactFile == true && !selected.showsSource) {
            ReadOnlyNoticeBanner("Only this file is shown (outside project folders).")
        }
        HorizontalDivider()
        val selectedLoadError = selected?.loadError
        if (selected == null) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text("No previews open.", color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        } else if (paused) {
            PreviewMessageCard(
                message = "Gateway paused — Resume to load Preview.",
                actionLabel = "Resume",
                onAction = onResume,
                modifier = Modifier.weight(1f).fillMaxWidth().testTag("preview-paused-card"),
            )
        } else if (!connected && (selected.isFile || (selected.target as? PreviewTarget.Web)?.forwardPort != null)) {
            PreviewMessageCard(
                message = "Gateway disconnected. Preview will reload once it reconnects.",
                actionLabel = null,
                onAction = null,
                modifier = Modifier.weight(1f).fillMaxWidth().testTag("preview-disconnected-card"),
            )
        } else if (selected.crashed) {
            PreviewMessageCard(
                message = "Preview stopped.",
                actionLabel = "Reload",
                onAction = { rail.reloadPreview(target.ref, selected.id) },
                modifier = Modifier.weight(1f).fillMaxWidth().testTag("preview-crashed-card"),
            )
        } else if (selectedLoadError != null && selected.usesWebView) {
            PreviewMessageCard(
                message = selectedLoadError,
                actionLabel = "Reload",
                onAction = { rail.reloadPreview(target.ref, selected.id) },
                modifier = Modifier.weight(1f).fillMaxWidth().testTag("preview-error-card"),
            )
        } else {
            PreviewTabBody(
                chat = chat,
                ref = target.ref,
                tab = selected,
                file = pane.files[selected.id],
                appActive = appActive,
                controller = webController,
                rail = rail,
                onReload = { rail.reloadPreview(target.ref, selected.id) },
                onOpenInBrowser = openExternalViaTrustedLinks,
                onDownloadBlocked = {
                    chat.postNotice("Downloads inside Preview are blocked. Use Save from the chat instead.")
                },
                modifier = Modifier.weight(1f).fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun PreviewTabBody(
    chat: ChatController,
    ref: SessionRef,
    tab: PreviewTab,
    file: OpenFile?,
    appActive: Boolean,
    controller: PreviewWebViewController,
    rail: WorkspaceRailController,
    onReload: () -> Unit,
    onOpenInBrowser: (String) -> Unit,
    onDownloadBlocked: () -> Unit,
    modifier: Modifier = Modifier,
) {
    when (val previewTarget = tab.target) {
        is PreviewTarget.Unreachable -> {
            PreviewMessageCard(
                message = previewTarget.reason,
                actionLabel = null,
                onAction = null,
                modifier = modifier,
            )
        }
        is PreviewTarget.External -> {
            PreviewMessageCard(
                message = previewTarget.reason,
                actionLabel = "Open in Browser",
                onAction = { onOpenInBrowser(previewTarget.url) },
                modifier = modifier,
            )
        }
        is PreviewTarget.Unsupported -> {
            PreviewMessageCard(
                message = previewTarget.reason,
                actionLabel = null,
                onAction = null,
                modifier = modifier,
            )
        }
        is PreviewTarget.File -> {
            if (tab.usesWebView) {
                val root = tab.fileRoot
                val token = tab.fileToken
                val origin = tab.origin
                val entryUrl = if (root != null && token != null) {
                    previewFileEntryUrl(root, token, PreviewOriginMode.SYNTHETIC_HTTPS)
                } else {
                    null
                }
                val bindingProvider = remember(rail, token) {
                    { token?.let(rail::previewFileBinding) }
                }
                when (val page = tab.page) {
                    null, LoadState.Loading -> {
                        Box(modifier, contentAlignment = Alignment.Center) {
                            CircularProgressIndicator()
                        }
                    }
                    is LoadState.Failed -> {
                        PreviewMessageCard(
                            message = page.message,
                            actionLabel = "Reload",
                            onAction = onReload,
                            modifier = modifier,
                        )
                    }
                    is LoadState.Loaded -> {
                        if (origin == null || entryUrl == null || token == null) {
                            Box(modifier, contentAlignment = Alignment.Center) {
                                CircularProgressIndicator()
                            }
                        } else {
                            PreviewWebView(
                                tabId = tab.id,
                                url = page.value,
                                origin = origin,
                                reloadToken = tab.reloadToken,
                                appActive = appActive,
                                controller = controller,
                                bindingProvider = bindingProvider,
                                fileReader = rail::readPreviewFile,
                                onOpenInBrowser = onOpenInBrowser,
                                onPageFinished = { loadedUrl ->
                                    rail.onPreviewPageFinished(ref, tab.id, loadedUrl)
                                },
                                onLoadError = { isEntry, message ->
                                    if (isEntry) rail.onPreviewEntryError(ref, tab.id, message)
                                },
                                onRenderProcessGone = {
                                    rail.onPreviewRenderProcessGone(ref, tab.id)
                                },
                                onDownloadBlocked = onDownloadBlocked,
                                modifier = modifier,
                            )
                        }
                    }
                }
            } else {
                if (file == null) {
                    Box(modifier, contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                } else if (tab.fileKind == FilePreviewKind.MARKDOWN && file.content.value is FileContent.Text) {
                    val text = (file.content.value as FileContent.Text).file.text
                    if (!tab.showsSource) {
                        val uriHandler = LocalUriHandler.current
                        val actions = remember(chat, ref, file.path, uriHandler) {
                            TimelineActions(onOpenLink = { openMarkdownLink(chat, ref, it, uriHandler, file.path) })
                        }
                        CompositionLocalProvider(LocalTimelineActions provides actions) {
                            key(tab.id) {
                                Column(modifier.verticalScroll(rememberScrollState()).padding(12.dp)) {
                                    ChatMarkdownReply(if (file.isEditing) file.draftText else text, streaming = false)
                                }
                            }
                        }
                    } else {
                        Column(modifier) {
                            if (file.isEditable) {
                                Row {
                                    if (file.isEditing) {
                                        TextButton(onClick = { rail.editMarkdown(ref, tab.id, null) }, enabled = !file.saving) {
                                            Text("Cancel")
                                        }
                                        Button(onClick = { rail.requestSaveMarkdown(ref, tab.id) }, enabled = !file.saving) {
                                            Text(if (file.saving) "Saving…" else "Save")
                                        }
                                    } else {
                                        TextButton(onClick = { rail.editMarkdown(ref, tab.id, text) }) { Text("Edit") }
                                    }
                                }
                            }
                            file.saveError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                            OpenFileBody(file, { rail.editMarkdown(ref, tab.id, it) }, onReload, Modifier.weight(1f).fillMaxWidth())
                        }
                    }
                } else {
                    OpenFileBody(
                        openFile = file,
                        onDraftChange = {},
                        onRetry = onReload,
                        modifier = modifier,
                    )
                }
            }
        }
        is PreviewTarget.Web -> {
            when (val page = tab.page) {
                null, LoadState.Loading -> {
                    Box(modifier, contentAlignment = Alignment.Center) {
                        CircularProgressIndicator()
                    }
                }
                is LoadState.Failed -> {
                    PreviewMessageCard(
                        message = page.message,
                        actionLabel = "Retry",
                        onAction = onReload,
                        modifier = modifier,
                    )
                }
                is LoadState.Loaded -> {
                    val origin = tab.origin ?: previewTarget.origin
                    PreviewWebView(
                        tabId = tab.id,
                        url = page.value,
                        origin = origin,
                        reloadToken = tab.reloadToken,
                        appActive = appActive,
                        controller = controller,
                        bindingProvider = remember { { null } },
                        fileReader = rail::readPreviewFile,
                        onOpenInBrowser = onOpenInBrowser,
                        onPageFinished = { loadedUrl ->
                            rail.onPreviewPageFinished(ref, tab.id, loadedUrl)
                        },
                        onLoadError = { _, _ -> },
                        onRenderProcessGone = {
                            rail.onPreviewRenderProcessGone(ref, tab.id)
                        },
                        onDownloadBlocked = onDownloadBlocked,
                        modifier = modifier,
                    )
                }
            }
        }
    }
}

@Composable
private fun PreviewMessageCard(
    message: String,
    actionLabel: String?,
    onAction: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier = modifier.padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Text(message, style = MaterialTheme.typography.bodyMedium)
        if (actionLabel != null && onAction != null) {
            Spacer(Modifier.height(12.dp))
            Button(onClick = onAction) {
                Text(actionLabel)
            }
        }
    }
}
