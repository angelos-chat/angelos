package tech.route.angelos.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.core.Artifact
import tech.route.angelos.android.core.ArtifactKind
import tech.route.angelos.android.core.FilePreviewKind
import tech.route.angelos.android.core.PreviewLinkAccess
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.classifyFilePreview
import tech.route.angelos.android.model.ActivityPane
import tech.route.angelos.android.model.DelegationCluster
import tech.route.angelos.android.model.GitWrite
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.PreviewProvenance
import tech.route.angelos.android.model.ReviewPane
import tech.route.angelos.android.model.ReviewScope
import tech.route.angelos.android.model.RollbackPane
import tech.route.angelos.android.model.SessionTarget
import tech.route.angelos.android.model.WorkspaceRailController
import tech.route.angelos.android.model.isRunning
import tech.route.angelos.android.model.commandLine
import tech.route.angelos.android.model.displayStatus
import tech.route.angelos.android.model.sameEntryAs
import tech.route.angelos.android.core.ArtifactScan
import kotlinx.coroutines.launch

@Composable
private fun PaneHeader(title: String, connected: Boolean, onRefresh: () -> Unit, tag: String) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            title,
            style = MaterialTheme.typography.labelLarge,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        IconButton(onClick = onRefresh, enabled = connected, modifier = Modifier.testTag(tag)) {
            Icon(Icons.Filled.Refresh, contentDescription = "Refresh $title")
        }
    }
    HorizontalDivider()
}

@Composable
private fun ErrorWithRetry(message: String, connected: Boolean, onRetry: () -> Unit) {
    Column(
        modifier = Modifier.fillMaxWidth().padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(message, color = MaterialTheme.colorScheme.error)
        Spacer(Modifier.height(8.dp))
        Button(onClick = onRetry, enabled = connected) { Text("Retry") }
    }
}

@Composable
private fun Loading() {
    Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
        CircularProgressIndicator()
    }
}

// MARK: - Review & ship bar

@Composable
private fun ReviewDiffPane(
    target: SessionTarget,
    pane: ReviewPane,
    selected: ReviewFile,
    rail: WorkspaceRailController,
) {
    BackHandler { rail.clearReviewSelection(target.ref) }
    Column(Modifier.fillMaxSize().testTag("review-diff-pane")) {
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp, vertical = 2.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            TextButton(onClick = { rail.clearReviewSelection(target.ref) }, modifier = Modifier.testTag("review-diff-back")) {
                Text("Back")
            }
            Text(
                selected.path + if (selected.staged) " · staged" else "",
                fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.labelMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (pane.allowsWrites) {
                if (selected.staged) {
                    TextButton(onClick = { rail.requestGitWrite(target, GitWrite.Unstage, selected.path) }) { Text("Unstage") }
                } else {
                    TextButton(onClick = { rail.requestGitWrite(target, GitWrite.Stage, selected.path) }) { Text("Stage") }
                }
                TextButton(onClick = { rail.requestGitWrite(target, GitWrite.Revert, selected.path) }) {
                    Text("Revert", color = MaterialTheme.colorScheme.error)
                }
            }
        }
        HorizontalDivider()
        when (val diff = pane.diff) {
            null, LoadState.Loading -> Loading()
            is LoadState.Failed -> Text(diff.message, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
            is LoadState.Loaded -> DiffCodeView(
                documentKey = "review:${pane.scope}:${selected.staged}:${selected.path}",
                lines = diff.value,
                copyLabel = selected.path,
                modifier = Modifier.weight(1f).fillMaxWidth(),
            )
        }
    }
}

@Composable
internal fun ReviewPaneContent(
    target: SessionTarget,
    pane: ReviewPane?,
    rail: WorkspaceRailController,
    connected: Boolean,
) {
    val scope = rememberCoroutineScope()
    var message by remember(target.ref) { mutableStateOf("") }
    Column(Modifier.fillMaxSize().testTag("review-pane")) {
        val status = pane?.status
        PaneHeader(
            title = when {
                pane == null -> "Review"
                !pane.isRepo -> "Review"
                else -> listOfNotNull(
                    status?.branch,
                    status?.let { "${it.staged} staged · ${it.unstaged} unstaged · ${it.untracked} untracked" },
                ).joinToString(" — ").ifEmpty { "Review" }
            },
            connected = connected,
            onRefresh = { scope.launch { rail.refreshReview(target) } },
            tag = "review-refresh",
        )
        if (pane == null) {
            Loading()
            return@Column
        }
        val selectedFile = pane.selected
        if (selectedFile != null) {
            ReviewDiffPane(target, pane, selectedFile, rail)
            return@Column
        }
        Row(
            Modifier.padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            for (option in ReviewScope.entries) {
                FilterChip(
                    selected = pane.scope == option,
                    onClick = { scope.launch { rail.setReviewScope(target, option) } },
                    label = { Text(option.label) },
                )
            }
        }
        LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            when (val files = pane.files) {
                LoadState.Loading -> item { Loading() }
                is LoadState.Failed -> item {
                    ErrorWithRetry(files.message, connected) { scope.launch { rail.refreshReview(target) } }
                }
                is LoadState.Loaded -> {
                    if (!pane.isRepo) {
                        item {
                            Text(
                                "This folder is not a git repository.",
                                modifier = Modifier.padding(16.dp).testTag("review-not-a-repo"),
                            )
                        }
                    } else if (files.value.isEmpty()) {
                        item { Text("No changes.", modifier = Modifier.padding(16.dp)) }
                    }
                    items(files.value, key = { "${it.staged}:${it.path}" }) { file ->
                        val isSelected = pane.selected?.sameEntryAs(file) == true
                        Column(
                            Modifier.fillMaxWidth()
                                .clickable { scope.launch { rail.selectReviewFile(target, file) } }
                                .padding(horizontal = 16.dp, vertical = 6.dp),
                        ) {
                            Text(
                                "${file.status}  ${file.path}",
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodyMedium,
                                color = if (isSelected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                            )
                            Text(
                                "+${file.added} −${file.removed}" + if (file.staged) " · staged" else "",
                                style = MaterialTheme.typography.labelSmall,
                            )
                        }
                    }
                }
            }
        }
        if (pane.isRepo && pane.repo != null) {
            HorizontalDivider()
            ShipBar(target, pane, rail, connected, message) { message = it }
        }
    }
}

@Composable
private fun ShipBar(
    target: SessionTarget,
    pane: ReviewPane,
    rail: WorkspaceRailController,
    connected: Boolean,
    message: String,
    onMessage: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val busy = pane.shipping || !connected
    val shipInfo = pane.shipInfo?.value
    Column(
        Modifier.fillMaxWidth().padding(12.dp).testTag("ship-bar"),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        OutlinedTextField(
            value = message,
            onValueChange = onMessage,
            label = { Text("Commit message") },
            modifier = Modifier.fillMaxWidth().testTag("commit-message"),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.horizontalScroll(rememberScrollState())) {
            Button(
                onClick = { rail.requestGitCommit(target, message, push = false) },
                enabled = !busy,
                modifier = Modifier.testTag("ship-commit"),
            ) { Text("Commit") }
            OutlinedButton(
                onClick = { rail.requestGitCommit(target, message, push = true) },
                enabled = !busy,
            ) { Text("Commit & push") }
            OutlinedButton(onClick = { rail.requestGitPush(target) }, enabled = !busy) { Text("Push") }
            val pr = shipInfo?.pr
            if (pr != null) {
                Text(
                    "PR #${pr.number ?: "?"} ${pr.state.orEmpty()}",
                    modifier = Modifier.align(Alignment.CenterVertically),
                    style = MaterialTheme.typography.labelMedium,
                )
            } else {
                OutlinedButton(
                    onClick = { rail.requestGitCreatePr(target) },
                    enabled = !busy && shipInfo?.ghReady == true,
                ) { Text("Create PR") }
            }
            TextButton(onClick = { scope.launch { rail.loadCommitContext(target) } }, enabled = !busy) {
                Text("Context")
            }
        }
        when (val ctx = pane.commitContext) {
            LoadState.Loading -> Text("Loading context…", style = MaterialTheme.typography.labelSmall)
            is LoadState.Failed -> Text(ctx.message, color = MaterialTheme.colorScheme.error)
            is LoadState.Loaded -> Text(
                ctx.value.recent,
                fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.bodySmall,
                maxLines = 6,
            )
            null -> Unit
        }
    }
}

// MARK: - Artifacts

@Composable
internal fun ArtifactsPaneContent(
    target: SessionTarget,
    state: LoadState<ArtifactScan>?,
    rail: WorkspaceRailController,
    connected: Boolean,
) {
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize().testTag("artifacts-pane")) {
        PaneHeader("Artifacts", connected, { scope.launch { rail.refreshArtifacts(target) } }, "artifacts-refresh")
        when (state) {
            null, LoadState.Loading -> Loading()
            is LoadState.Failed -> ErrorWithRetry(state.message, connected) { scope.launch { rail.refreshArtifacts(target) } }
            is LoadState.Loaded -> {
                if (state.value.artifacts.isEmpty()) {
                    Text("No files, images or links in this conversation yet.", modifier = Modifier.padding(16.dp))
                }
                LazyColumn(Modifier.fillMaxSize()) {
                    items(state.value.artifacts, key = { "${it.kind}:${it.value}" }) { artifact ->
                        val previewPath = WorkspaceRailController.artifactPath(artifact)
                            ?.takeIf { classifyFilePreview(it) in listOf(FilePreviewKind.WEB_DOCUMENT, FilePreviewKind.MARKDOWN) }
                        // A gateway's own API/dashboard link is never offered for preview.
                        val linkAccess = rail.artifactLinkAccess(target.ref, artifact)
                        val reserved = linkAccess == PreviewLinkAccess.GatewayReserved
                        val open = { scope.launch { rail.openArtifact(target, artifact) }; Unit }
                        ArtifactRow(
                            artifact = artifact,
                            onOpen = open.takeUnless { reserved },
                            onPreview = when {
                                previewPath != null -> {
                                    {
                                        rail.openPreview(
                                            ref = target.ref,
                                            source = previewPath,
                                            label = artifact.label,
                                            reveal = true,
                                            provenance = PreviewProvenance.File,
                                        )
                                    }
                                }
                                linkAccess == PreviewLinkAccess.Openable ||
                                    linkAccess is PreviewLinkAccess.P2pNotForwardedByDefault -> open
                                else -> null
                            },
                            notDefaultP2pPort = linkAccess is PreviewLinkAccess.P2pNotForwardedByDefault,
                            onInsert = { rail.insertArtifact(target, artifact) },
                        )
                    }
                    if (!state.value.complete) {
                        item {
                            Text(
                                "Older messages were not scanned.",
                                style = MaterialTheme.typography.labelSmall,
                                modifier = Modifier.padding(16.dp),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ArtifactRow(
    artifact: Artifact,
    onOpen: (() -> Unit)?,
    onPreview: (() -> Unit)? = null,
    notDefaultP2pPort: Boolean = false,
    onInsert: () -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .then(if (onOpen != null) Modifier.clickable(onClick = onOpen) else Modifier)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(artifact.label, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(
                when (artifact.kind) {
                    ArtifactKind.IMAGE -> "Image"
                    ArtifactKind.FILE -> "File"
                    ArtifactKind.LINK -> "Link"
                } + " · " + artifact.value,
                style = MaterialTheme.typography.labelSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (notDefaultP2pPort) {
                Text(
                    "Not a default P2P port",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("artifact-not-default-p2p-port"),
                )
            }
        }
        if (onPreview != null) {
            TextButton(onClick = onPreview, modifier = Modifier.testTag("artifact-open-preview")) {
                Text("Preview")
            }
        }
        TextButton(onClick = onInsert) { Text("Insert") }
    }
}

// MARK: - Agents & Processes

@Composable
internal fun ActivityPaneContent(
    target: SessionTarget,
    pane: ActivityPane?,
    rail: WorkspaceRailController,
    connected: Boolean,
) {
    val scope = rememberCoroutineScope()
    var terminalFor by remember(target.ref) { mutableStateOf<String?>(null) }
    // The desktop polls every 5 s while the pane is on screen.
    LaunchedEffect(target.ref, connected) {
        while (connected) {
            kotlinx.coroutines.delay(5_000)
            rail.refreshActivity(target)
        }
    }
    Column(Modifier.fillMaxSize().testTag("activity-pane")) {
        PaneHeader(
            pane?.runningSummary ?: "Agents & Processes",
            connected,
            { scope.launch { rail.refreshActivity(target) } },
            "activity-refresh",
        )
        val streamId = terminalFor
        if (streamId != null && pane != null) {
            TerminalStreamView(streamId, pane, onClose = { terminalFor = null })
            return@Column
        }
        LazyColumn(Modifier.fillMaxSize()) {
            item {
                Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("Agents", style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f))
                }
            }
            val rosterError = pane?.roster?.error
            if (rosterError != null) item { Text(rosterError, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp)) }
            val clusters = DelegationCluster.group(pane?.subagents.orEmpty())
            if (clusters.isEmpty()) item { Text("No subagents.", modifier = Modifier.padding(16.dp)) }
            for (cluster in clusters) {
                if (cluster.isBatch) {
                    item(key = "c-${cluster.id}") {
                        Text(
                            "Delegation · ${cluster.activeCount} active · ${cluster.completedCount} done · ${cluster.failedCount} failed",
                            style = MaterialTheme.typography.labelMedium,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                        )
                    }
                }
                items(cluster.nodes, key = { "n-${cluster.id}-${it.id}" }) { node ->
                    Column(Modifier.fillMaxWidth().padding(start = (16 + node.level * 16).dp, end = 16.dp, top = 4.dp, bottom = 4.dp)) {
                        Text(node.row.goal, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        Text(
                            node.row.status + (node.row.currentTool?.let { " · $it" } ?: ""),
                            style = MaterialTheme.typography.labelSmall,
                        )
                        if (!node.row.isTerminal) {
                            TextButton(onClick = { rail.requestInterrupt(target, node.row) }) { Text("Stop") }
                        }
                    }
                }
            }
            item {
                HorizontalDivider(Modifier.padding(vertical = 8.dp))
                Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("Processes", style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f))
                    if (pane?.processes?.value?.any { it.isRunning } == true) {
                        TextButton(onClick = { rail.requestStopAll(target) }) { Text("Stop all") }
                    }
                }
            }
            when (val processes = pane?.processes) {
                null, LoadState.Loading -> item { Loading() }
                is LoadState.Failed -> item { Text(processes.message, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp)) }
                is LoadState.Loaded -> {
                    if (processes.value.isEmpty()) item { Text("No background processes.", modifier = Modifier.padding(16.dp)) }
                    items(processes.value, key = { "p-${it.processId}" }) { process ->
                        Row(
                            Modifier.fillMaxWidth().clickable { terminalFor = process.processId }.padding(horizontal = 16.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(Modifier.weight(1f)) {
                                Text("$ ${process.commandLine}", fontFamily = FontFamily.Monospace, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                Text(process.displayStatus, style = MaterialTheme.typography.labelSmall)
                            }
                            if (process.isRunning) {
                                TextButton(onClick = { rail.requestKill(target, process) }) { Text("Kill") }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** A scrolling, bounded, auto-following log of one process's terminal stream. */
@Composable
private fun TerminalStreamView(processId: String, pane: ActivityPane, onClose: () -> Unit) {
    val fallback = pane.processes?.value?.firstOrNull { it.processId == processId }?.outputTail.orEmpty()
    val text = pane.terminalStreams.displayText(processId, fallback).replace("\r\n", "\n")
    val closed = pane.terminalStreams.isClosed(processId)
    val lines = remember(text) { text.split('\n') }
    val listState = rememberLazyListState()
    // Follow the tail as chunks arrive.
    LaunchedEffect(lines.size) {
        if (lines.isNotEmpty()) listState.scrollToItem(lines.size - 1)
    }
    Column(Modifier.fillMaxSize().testTag("terminal-stream")) {
        Row(Modifier.padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            TextButton(onClick = onClose) { Text("Back") }
            Text(if (closed) "Closed" else "Live", style = MaterialTheme.typography.labelMedium)
        }
        LazyColumn(state = listState, modifier = Modifier.fillMaxSize().padding(horizontal = 8.dp)) {
            items(lines.size) { index ->
                Text(lines[index], fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

// MARK: - Checkpoints

@Composable
internal fun CheckpointsPaneContent(
    target: SessionTarget,
    pane: RollbackPane?,
    rail: WorkspaceRailController,
    connected: Boolean,
) {
    val scope = rememberCoroutineScope()
    var file by remember(target.ref) { mutableStateOf("") }
    Column(Modifier.fillMaxSize().testTag("checkpoints-pane")) {
        PaneHeader("Checkpoints", connected, { scope.launch { rail.refreshCheckpoints(target) } }, "checkpoints-refresh")
        when (val listing = pane?.listing) {
            null, LoadState.Loading -> Loading()
            is LoadState.Failed -> ErrorWithRetry(listing.message, connected) { scope.launch { rail.refreshCheckpoints(target) } }
            is LoadState.Loaded -> {
                if (!listing.value.enabled) {
                    Text("This session keeps no checkpoints.", modifier = Modifier.padding(16.dp))
                } else if (listing.value.checkpoints.isEmpty()) {
                    Text("No checkpoints yet.", modifier = Modifier.padding(16.dp))
                }
                LazyColumn(Modifier.fillMaxSize()) {
                    items(listing.value.checkpoints, key = { it.hash }) { checkpoint ->
                        val selected = pane.selected == checkpoint.hash
                        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp)) {
                            Column(Modifier.fillMaxWidth().clickable { scope.launch { rail.selectCheckpoint(target, checkpoint.hash) } }) {
                                Text(
                                    checkpoint.message.ifEmpty { checkpoint.hash.take(8) },
                                    color = if (selected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                                )
                                Text(checkpoint.timestamp, style = MaterialTheme.typography.labelSmall)
                            }
                            if (selected) {
                                pane.stat?.let { Text(it, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall) }
                                when (val diff = pane.diff) {
                                    LoadState.Loading -> Loading()
                                    is LoadState.Failed -> Text(diff.message, color = MaterialTheme.colorScheme.error)
                                    is LoadState.Loaded -> DiffCodeView(
                                        documentKey = "checkpoint:${checkpoint.hash}",
                                        lines = diff.value,
                                        copyLabel = checkpoint.message.ifEmpty { checkpoint.hash.take(8) },
                                        modifier = Modifier.fillMaxWidth().heightIn(min = 160.dp, max = 320.dp),
                                    )
                                    null -> Unit
                                }
                                OutlinedTextField(
                                    value = file,
                                    onValueChange = { file = it },
                                    label = { Text("File (optional)") },
                                    modifier = Modifier.fillMaxWidth(),
                                )
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    OutlinedButton(
                                        onClick = { rail.requestRestore(target, checkpoint, file = file) },
                                        enabled = connected && file.isNotBlank(),
                                    ) { Text("Restore file") }
                                    Button(
                                        onClick = { rail.requestRestore(target, checkpoint, all = true) },
                                        enabled = connected,
                                    ) { Text("Restore all") }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
