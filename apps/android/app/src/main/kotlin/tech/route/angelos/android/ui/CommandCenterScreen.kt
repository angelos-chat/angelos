package tech.route.angelos.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.EmptyState
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CommandCenterState
import tech.route.angelos.android.model.CommandCenterTab
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.ForeignSessionSourceFilter
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.OpsScopeOption
import tech.route.angelos.android.model.ProfileScope
import java.util.Locale
import kotlinx.coroutines.launch

/**
 * The Command Center destination (`CommandCenterView.swift`, desktop `app/command-center/`):
 * connector-only status, host stats, logs and usage (the curator is Settings ▸ Memory & curator).
 * Host lifecycle, doctor, backup, security audit and self-update are listed as omitted, never
 * offered. It opens from Settings ▸ Status & usage; [onBack] is its top bar's way back there.
 */
@Composable
fun CommandCenterScreen(model: AppModel, onBack: (() -> Unit)? = null) {
    val ops = model.commandCenter
    val state by ops.commandCenter.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val recent by model.chat.recent.collectAsStateWithLifecycle()
    val anyConnected = connections.values.any { it == ConnectionState.Connected }
    val scope = rememberCoroutineScope()

    // A destination rather than a sheet: shown while on screen, closed (stale loads dropped) on leaving.
    LaunchedEffect(anyConnected) {
        if (anyConnected && !ops.commandCenter.value.shown) ops.showCommandCenter()
    }
    DisposableEffect(ops) {
        onDispose { ops.closeCommandCenter() }
    }
    // A scope whose gateway went away falls back to another one.
    val options = remember(connections, recent) { ops.scopeOptions }
    LaunchedEffect(options) {
        val current = ops.commandCenter.value.scope
        if (state.shown && current != null && options.none { it.scope == current }) {
            ops.setCommandCenterScope(options.firstOrNull()?.scope)
        }
    }

    DestinationScaffold(
        title = stringResource(R.string.destination_command_center),
        navigationIcon = { onBack?.let { BackToSettingsButton(it) } },
        actions = {
            if (state.shown) {
                TextButton(
                    onClick = { ops.showSessionImport(state.scope) },
                    modifier = Modifier.testTag("command-center-import"),
                ) { Text("Import Sessions…") }
                IconButton(onClick = { scope.launch { ops.loadCommandCenterTab(state.tab, force = true) } }) {
                    Icon(Icons.Filled.Refresh, contentDescription = "Refresh")
                }
            }
        },
    ) { padding ->
        if (!state.shown) {
            EmptyState(
                icon = ImageVector.vectorResource(R.drawable.ic_destination_command_center),
                text = stringResource(R.string.empty_command_center),
                modifier = Modifier.padding(padding),
            )
            return@DestinationScaffold
        }
        Column(Modifier.padding(padding).fillMaxSize()) {
            ScopePicker(options, state.scope, onSelect = ops::setCommandCenterScope, modifier = Modifier.padding(horizontal = 16.dp))
            PrimaryScrollableTabRow(selectedTabIndex = state.tab.ordinal, edgePadding = 16.dp) {
                CommandCenterTab.entries.forEach { tab ->
                    Tab(
                        selected = state.tab == tab,
                        onClick = { ops.selectCommandCenterTab(tab) },
                        text = { Text(tab.title) },
                        modifier = Modifier.testTag("command-center-tab-${tab.name}"),
                    )
                }
            }
            Box(Modifier.weight(1f).fillMaxWidth()) {
                when (state.tab) {
                    CommandCenterTab.Overview -> OverviewTab(state) { scope.launch { ops.loadCommandCenterTab(it, force = true) } }
                    CommandCenterTab.Logs -> LogsTab(model, state)
                    CommandCenterTab.Usage -> UsageTab(model, state)
                    CommandCenterTab.System -> SystemTab(state) { scope.launch { ops.loadCommandCenterTab(it, force = true) } }
                }
            }
        }
    }
}

/** The profile the Command Center reads: Build 6's selector, as Capabilities' "Profile". */
@Composable
private fun ScopePicker(
    options: List<OpsScopeOption>,
    selected: ProfileScope?,
    onSelect: (ProfileScope) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (options.isEmpty()) return
    SelectorField(
        label = "Profile",
        options = options,
        selected = options.firstOrNull { it.scope == selected } ?: options.first(),
        optionLabel = { it.label },
        onSelect = { onSelect(it.scope) },
        modifier = modifier.fillMaxWidth().padding(bottom = 4.dp),
        fieldTag = "ops-scope-picker",
    )
}

/** A gateway read: a spinner, an error with Retry, or [content] (`RailLoadView`). */
@Composable
private fun <T> LoadView(state: LoadState<T>?, onRetry: () -> Unit, content: @Composable (T) -> Unit) {
    when (state) {
        null, LoadState.Loading -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        is LoadState.Failed -> Column(
            Modifier.fillMaxSize().padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Text(state.message, color = MaterialTheme.colorScheme.error)
            TextButton(onClick = onRetry) { Text(stringResource(R.string.chat_retry)) }
        }
        is LoadState.Loaded -> content(state.value)
    }
}

@Composable
private fun Section(title: String, content: @Composable () -> Unit) {
    Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainer), modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(title, style = MaterialTheme.typography.titleSmall)
            content()
        }
    }
}

@Composable
private fun Field(label: String, value: String) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(120.dp))
        SelectionContainer(Modifier.weight(1f)) { Text(value, style = MaterialTheme.typography.bodyMedium) }
    }
}

@Composable
private fun OverviewTab(state: CommandCenterState, reload: (CommandCenterTab) -> Unit) {
    LoadView(state.status, onRetry = { reload(CommandCenterTab.Overview) }) { status ->
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (status.sharedProfileWarning) {
                Text(
                    "This profile shares a multiplexed gateway process with: ${status.gatewaySharedWith.joinToString(", ")}.",
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
            Section("Gateway Runtime") {
                Field("Status", if (status.gatewayRunning) "Running" else status.gatewayState ?: "Stopped")
                Field("Hermes Version", "${status.version} (${status.releaseDate})")
                Field("Active Sessions", status.activeSessions.toString())
                status.gatewayPid?.let { Field("PID", it.toString()) }
                status.gatewayHeartbeatStaleS?.let { Field("Heartbeat Stale", String.format(Locale.ROOT, "%.1f s", it)) }
                Field("Home", status.hermesHome)
                Field("Config", "${status.configPath} (v${status.configVersion}/v${status.latestConfigVersion})")
                status.gatewayExitReason?.let { Field("Last Exit Reason", it) }
            }
            Section("Messaging Platforms") {
                if (status.platforms.isEmpty()) {
                    Text("No messaging platforms configured.", color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                status.platforms.forEach { platform ->
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(platform.name.replaceFirstChar { it.titlecase(Locale.ROOT) }, fontWeight = FontWeight.Medium, modifier = Modifier.weight(1f))
                        (platform.errorMessage ?: platform.errorCode)?.let {
                            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.tertiary)
                        }
                        Text(
                            platform.state,
                            style = MaterialTheme.typography.labelMedium,
                            color = if (platform.state == "connected") MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
            Section("Host Actions Omitted (Connector Policy)") {
                CommandCenterState.droppedCapabilities.forEach { note ->
                    Column {
                        Text(note.title, fontWeight = FontWeight.Medium)
                        Text(note.reason, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
        }
    }
}

@Composable
private fun LogsTab(model: AppModel, state: CommandCenterState) {
    val ops = model.commandCenter
    val scope = rememberCoroutineScope()
    val apply: () -> Unit = { scope.launch { ops.refreshCommandCenterLogs() } }
    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            SelectorField(
                label = "Log",
                options = CommandCenterState.logFiles,
                selected = CommandCenterState.logFiles.firstOrNull { it.first == state.logFile } ?: (state.logFile to state.logFile),
                optionLabel = { it.second },
                onSelect = { ops.setLogFile(it.first) },
                modifier = Modifier.weight(1f),
            )
            SelectorField(
                label = "Level",
                options = CommandCenterState.logLevels,
                selected = state.logLevel,
                optionLabel = { if (it == "ALL") "All" else it },
                onSelect = { ops.setLogLevel(it) },
                modifier = Modifier.weight(1f),
            )
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedTextField(
                value = state.logSearch,
                onValueChange = ops::setLogSearch,
                label = { Text("Filter text…") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            Button(onClick = apply) { Text("Apply") }
        }
        HorizontalDivider(Modifier.padding(top = 8.dp))
        LoadView(state.logs, onRetry = apply) { response ->
            when {
                !response.exists -> EmptyNote("Log File Not Present", "No entries found yet for “${response.file}”.")
                response.lines.isEmpty() -> EmptyNote("No Matching Lines", "Try widening the level or search filter.")
                else -> SelectionContainer {
                    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 14.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        itemsIndexed(response.lines) { _, line ->
                            Text(line, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun EmptyNote(title: String, detail: String) {
    Column(
        Modifier.fillMaxSize().padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Text(title, style = MaterialTheme.typography.titleMedium)
        Text(detail, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun UsageTab(model: AppModel, state: CommandCenterState) {
    val ops = model.commandCenter
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            CommandCenterState.analyticsWindows.forEach { days ->
                FilterChip(
                    selected = state.analyticsDays == days,
                    onClick = { scope.launch { ops.loadCommandCenterAnalytics(days, force = true) } },
                    label = { Text("$days days") },
                )
            }
        }
        HorizontalDivider()
        LoadView(state.analytics, onRetry = { scope.launch { ops.loadCommandCenterAnalytics(state.analyticsDays, force = true) } }) { data ->
            Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Metric("Sessions", data.totals.totalSessions.toString(), Modifier.weight(1f))
                    Metric("API Calls", data.totals.totalApiCalls?.toString() ?: "—", Modifier.weight(1f))
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Metric("Estimated Cost", money(data.totals.estimatedCost), Modifier.weight(1f))
                    Metric("Actual Cost", money(data.totals.actualCost), Modifier.weight(1f))
                }
                if (data.byModel.isNotEmpty()) {
                    Section("Models") {
                        data.byModel.forEach { row ->
                            Row(Modifier.fillMaxWidth()) {
                                Text(row.model, fontFamily = FontFamily.Monospace, modifier = Modifier.weight(1f))
                                Text("${row.apiCalls} calls · ${money(row.estimatedCost)}", style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
                if (data.tools.isNotEmpty()) {
                    Section("Top Tools") {
                        data.tools.take(12).forEach { tool ->
                            Row(Modifier.fillMaxWidth()) {
                                Text(tool.tool, fontFamily = FontFamily.Monospace, modifier = Modifier.weight(1f))
                                Text("${tool.count} (${String.format(Locale.ROOT, "%.1f", tool.percentage)}%)", style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            }
        }
    }
}

private fun money(value: Double) = String.format(Locale.ROOT, "$%.2f", value)

@Composable
private fun Metric(title: String, value: String, modifier: Modifier = Modifier) {
    Card(modifier, colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerHigh)) {
        Column(Modifier.padding(10.dp)) {
            Text(title, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(value, style = MaterialTheme.typography.titleMedium)
        }
    }
}

@Composable
private fun SystemTab(state: CommandCenterState, reload: (CommandCenterTab) -> Unit) {
    LoadView(state.systemStats, onRetry = { reload(CommandCenterTab.System) }) { stats ->
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Section("Gateway Host") {
                Field("Hostname", stats.hostname)
                Field("Platform", "${stats.os} ${stats.osRelease} (${stats.arch})")
                Field("Hermes", stats.hermesVersion)
                Field("Python", "${stats.pythonVersion} (${stats.pythonImpl})")
                stats.cpuCount?.let { Field("CPU Cores", it.toString()) }
                stats.cpuPercent?.let { Field("CPU Load", String.format(Locale.ROOT, "%.1f%%", it)) }
                if (stats.loadAvg.isNotEmpty()) {
                    Field("Load Avg", stats.loadAvg.joinToString(", ") { String.format(Locale.ROOT, "%.2f", it) })
                }
                stats.uptimeSeconds?.let { Field("Host Uptime", "${it / 3600u}h ${(it % 3600u) / 60u}m") }
            }
            stats.memory?.let { mem ->
                Section("Memory") { Field("Usage", "${bytes(mem.used)} / ${bytes(mem.total)} (${String.format(Locale.ROOT, "%.1f%%", mem.percent)})") }
            }
            stats.disk?.let { disk ->
                Section("Disk") { Field("Usage", "${bytes(disk.used)} / ${bytes(disk.total)} (${String.format(Locale.ROOT, "%.1f%%", disk.percent)})") }
            }
            stats.process?.let { proc ->
                Section("Gateway Server Process") {
                    Field("PID", proc.pid.toString())
                    Field("Resident Memory", bytes(proc.rss))
                    Field("Threads", proc.numThreads.toString())
                }
            }
        }
    }
}

/** Binary units, as macOS's `ByteCountFormatter` `.memory` style. */
private fun bytes(value: ULong): String {
    val units = listOf("bytes", "KB", "MB", "GB", "TB", "PB")
    var v = value.toDouble()
    var i = 0
    while (v >= 1024 && i < units.lastIndex) {
        v /= 1024
        i++
    }
    return if (i == 0) "$value bytes" else String.format(Locale.ROOT, "%.1f %s", v, units[i])
}

/**
 * Browse and import Claude Code / Codex sessions from the gateway host (`SessionImportView.swift`):
 * the list, then the selected row's bounded preview with Import (or Open, once imported).
 */
@Composable
fun SessionImportOverlay(model: AppModel) {
    val ops = model.commandCenter
    val state by ops.sessionImport.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    AngelosDialog(onDismissRequest = ops::closeSessionImport, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize().testTag("session-import")) {
            Column(Modifier.fillMaxSize()) {
                Row(Modifier.fillMaxWidth().padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text("Import External Sessions", style = MaterialTheme.typography.titleLarge)
                        Text(
                            "Reading from ${state.host ?: "gateway host"} · Importing into profile “${state.scope?.profile ?: "default"}”",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton(onClick = { scope.launch { ops.refreshForeignSessions() } }) {
                        Icon(Icons.Filled.Refresh, contentDescription = "Refresh")
                    }
                    TextButton(onClick = ops::closeSessionImport) { Text("Done") }
                }
                ScopePicker(ops.scopeOptions, state.scope, onSelect = ops::setSessionImportScope, modifier = Modifier.padding(horizontal = 16.dp))
                HorizontalDivider()
                val selected = state.selectedRow
                if (selected == null) {
                    ImportList(model)
                } else {
                    Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        IconButton(onClick = { ops.selectForeignSession(null) }) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back to list")
                        }
                        Column(Modifier.weight(1f)) {
                            Text(selected.title.ifEmpty { selected.label }, style = MaterialTheme.typography.titleMedium)
                            Text("${selected.label} · ${selected.turnCount} messages", style = MaterialTheme.typography.bodySmall)
                        }
                        val alreadyImported = state.preview?.value?.alreadyImported != null
                        Button(
                            onClick = { scope.launch { ops.importOrOpenSelectedForeignSession() } },
                            enabled = !state.importing,
                            modifier = Modifier.testTag("session-import-action"),
                        ) {
                            Text(
                                when {
                                    alreadyImported -> "Open Imported Session"
                                    state.importing -> "Importing…"
                                    else -> "Import Session"
                                },
                            )
                        }
                    }
                    state.error?.let {
                        Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 16.dp))
                    }
                    HorizontalDivider()
                    LoadView(state.preview, onRetry = { scope.launch { ops.loadForeignSessionPreview(selected.id) } }) { preview ->
                        LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                            if (preview.truncated) {
                                item { Text("Preview truncated to recent turns (total: ${preview.total}).", style = MaterialTheme.typography.bodySmall) }
                            }
                            itemsIndexed(preview.messages) { _, turn ->
                                val user = turn.role == "user"
                                Card(
                                    colors = CardDefaults.cardColors(
                                        containerColor = if (user) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainer,
                                    ),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Column(Modifier.padding(10.dp)) {
                                        Text(if (user) stringResource(R.string.chat_you) else selected.label, style = MaterialTheme.typography.labelMedium)
                                        SelectionContainer { Text(turn.content) }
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

@Composable
private fun ImportList(model: AppModel) {
    val ops = model.commandCenter
    val state by ops.sessionImport.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ForeignSessionSourceFilter.entries.forEach { source ->
                FilterChip(
                    selected = state.source == source,
                    onClick = { ops.setSessionImportSource(source) },
                    label = { Text(source.title) },
                )
            }
        }
        OutlinedTextField(
            value = state.search,
            onValueChange = ops::setSessionImportSearch,
            label = { Text("Search imported candidates…") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
        )
        Box(Modifier.weight(1f)) {
            LoadView(state.listLoad, onRetry = { scope.launch { ops.refreshForeignSessions() } }) {
                val rows = state.filteredRows
                if (rows.isEmpty()) {
                    EmptyNote(
                        if (state.search.isEmpty()) "No External Sessions Found" else "No Matches",
                        if (state.search.isEmpty()) "No Claude Code or Codex sessions were found on the gateway host."
                        else "No sessions matched your search query.",
                    )
                } else {
                    LazyColumn(Modifier.fillMaxSize()) {
                        items(rows, key = { it.id }) { row ->
                            Column(
                                Modifier.fillMaxWidth()
                                    .clickable { ops.selectForeignSession(row.id) }
                                    .padding(horizontal = 16.dp, vertical = 8.dp)
                                    .testTag("session-import-row-${row.id}"),
                            ) {
                                Row {
                                    Text(row.label, style = MaterialTheme.typography.labelSmall, modifier = Modifier.weight(1f))
                                    Text("${row.turnCount} turns", style = MaterialTheme.typography.labelSmall)
                                }
                                Text(row.title.ifEmpty { row.id }, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                                (row.cwd ?: row.excerpt.ifEmpty { null })?.let {
                                    Text(
                                        it,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.MiddleEllipsis,
                                    )
                                }
                            }
                            HorizontalDivider()
                        }
                    }
                }
            }
        }
        if (state.unreadable > 0u) {
            Text(
                "Skipped ${state.unreadable} unreadable log(s).",
                style = MaterialTheme.typography.labelSmall,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
            )
        }
        if (state.nextOffset != null) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
                TextButton(onClick = { scope.launch { ops.loadMoreForeignSessions() } }, enabled = !state.loadingMore) {
                    Text(if (state.loadingMore) "Loading…" else "Load More")
                }
            }
        }
        Spacer(Modifier.padding(4.dp))
    }
}
