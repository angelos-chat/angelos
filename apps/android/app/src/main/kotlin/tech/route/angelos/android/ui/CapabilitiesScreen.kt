package tech.route.angelos.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.BackendPlugin
import tech.route.angelos.android.core.HubSkill
import tech.route.angelos.android.core.SkillRow
import tech.route.angelos.android.core.TerminalBackend
import tech.route.angelos.android.core.TerminalBackends
import tech.route.angelos.android.core.ToolsetRow
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.EmptyState
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CapabilitiesController
import tech.route.angelos.android.model.CapabilitiesState
import tech.route.angelos.android.model.CapabilityScopeOption
import tech.route.angelos.android.model.CapabilityTab
import tech.route.angelos.android.model.HubActionState
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.PluginInstallReview
import tech.route.angelos.android.model.PluginInstallSheetState
import tech.route.angelos.android.model.ProfileScope

/**
 * The Capabilities destination (ANDROID-PLAN §6.7; `CapabilitiesViews.swift`): one gateway profile
 * at a time, with Skills (installed and the Hub), Plugins (backend, Python) and Tools (toolsets
 * and the terminal backend) as tabs. Phones show a tab's list, then its detail full screen;
 * tablets show list and detail side by side. Connectors and MCP servers arrive in A10 Pass 2.
 * It opens from Settings ▸ Capabilities; [onBack] is its top bar's way back there.
 */
@Composable
fun CapabilitiesScreen(model: AppModel, onBack: (() -> Unit)? = null) {
    val caps = model.capabilities
    val state by caps.state.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val recent by model.chat.recent.collectAsStateWithLifecycle()
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val isCompact = currentNavigationLayout() == NavigationLayout.BottomBar
    val options = remember(connections, recent, gateways) { caps.scopeOptions }

    // Read on entry, and again when the chosen scope stops being offered (a gateway connects or drops).
    LaunchedEffect(options) {
        val now = caps.state.value
        if (!now.shown || options.none { it.scope == now.scope }) caps.enter()
    }
    DisposableEffect(caps) { onDispose { caps.close() } }

    DestinationScaffold(
        title = stringResource(R.string.destination_capabilities),
        navigationIcon = { onBack?.let { BackToSettingsButton(it) } },
        actions = {
            if (state.scope != null) {
                IconButton(onClick = { caps.launch { loadTab(state.tab) } }, modifier = Modifier.testTag("capabilities-refresh")) {
                    Icon(Icons.Filled.Refresh, contentDescription = "Refresh")
                }
            }
        },
    ) { padding ->
        val scope = state.scope
        if (scope == null) {
            EmptyState(
                icon = ImageVector.vectorResource(R.drawable.ic_destination_capabilities),
                text = if (options.isEmpty()) stringResource(R.string.empty_capabilities) else "Answer the open prompt first.",
                modifier = Modifier.padding(padding),
            )
            return@DestinationScaffold
        }
        Column(Modifier.padding(padding).fillMaxSize().testTag("capabilities-screen")) {
            ScopeSelector(options, scope, caps::setScope)
            // Scrollable, so every label keeps its full width on a narrow phone or at large text.
            PrimaryScrollableTabRow(selectedTabIndex = state.tab.ordinal, edgePadding = 8.dp) {
                for (tab in CapabilityTab.entries) {
                    Tab(
                        selected = tab == state.tab,
                        onClick = { caps.selectTab(tab) },
                        text = { Text(tab.title, maxLines = 1) },
                        modifier = Modifier.testTag("capabilities-tab-${tab.name}"),
                    )
                }
            }
            state.error?.let { Banner(it, error = true, onDismiss = caps::clearError) }
                ?: state.notice?.let { Banner(it, error = false, onDismiss = caps::clearNotice) }
            val unavailable = caps.tabUnavailable(state.tab)
            Box(Modifier.weight(1f).fillMaxWidth()) {
                if (unavailable != null) {
                    CenteredNote(unavailable)
                } else {
                    when (state.tab) {
                        CapabilityTab.Skills -> SkillsTab(caps, state, isCompact)
                        CapabilityTab.Plugins -> PluginsTab(caps, state)
                        CapabilityTab.Toolsets -> ToolsetsTab(caps, state, isCompact)
                        CapabilityTab.Connectors -> Unit
                    }
                }
            }
            HorizontalDivider()
            Text(
                "Changes apply to new sessions.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            )
        }
    }

    state.confirmation?.let { confirmation ->
        AngelosAlertDialog(
            onDismissRequest = caps::dismissConfirmation,
            title = { Text(confirmation.question) },
            confirmButton = {
                TextButton(
                    onClick = { caps.launch { confirm(confirmation) } },
                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    modifier = Modifier.testTag("capability-confirm"),
                ) { Text(confirmation.actionTitle) }
            },
            dismissButton = { TextButton(onClick = caps::dismissConfirmation) { Text("Cancel") } },
        )
    }
    if (state.hubPreview != null) HubPreviewDialog(caps, state)
    state.pluginInstall?.let { PluginInstallDialog(caps, it, isCompact) }
}

// MARK: - Shell

/** `scope-selector.tsx`: which profile's capabilities to edit, on which gateway. */
@Composable
private fun ScopeSelector(options: List<CapabilityScopeOption>, scope: ProfileScope, onSelect: (ProfileScope) -> Unit) {
    SelectorField(
        label = "Profile",
        options = options,
        selected = options.firstOrNull { it.scope == scope } ?: CapabilityScopeOption(scope, scope.profile),
        optionLabel = { it.label },
        onSelect = { onSelect(it.scope) },
        modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 8.dp),
        fieldTag = "capabilities-scope",
        optionTag = { "capabilities-scope-${it.scope.profile}" },
    )
}

@Composable
private fun Banner(text: String, error: Boolean, onDismiss: () -> Unit) {
    Surface(
        color = if (error) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.secondaryContainer,
        modifier = Modifier.fillMaxWidth().testTag(if (error) "capabilities-error" else "capabilities-notice"),
    ) {
        Row(Modifier.padding(start = 16.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(if (error) Icons.Filled.Warning else Icons.Filled.CheckCircle, contentDescription = null, modifier = Modifier.size(18.dp))
            SelectionContainer(Modifier.weight(1f).padding(horizontal = 8.dp)) {
                Text(text, style = MaterialTheme.typography.bodySmall)
            }
            IconButton(onClick = onDismiss) { Icon(Icons.Filled.Close, contentDescription = "Dismiss") }
        }
    }
}

@Composable
private fun CenteredNote(text: String, modifier: Modifier = Modifier) {
    Box(modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
        Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** A one-line field; with [onSearch], the keyboard's Search key and an inline button run it. */
@Composable
private fun SearchField(
    value: String,
    label: String,
    onChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    onSearch: (() -> Unit)? = null,
    searchTag: String? = null,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis) },
        singleLine = true,
        trailingIcon = onSearch?.let { search ->
            {
                IconButton(
                    onClick = search,
                    enabled = value.isNotBlank(),
                    modifier = if (searchTag != null) Modifier.testTag(searchTag) else Modifier,
                ) { Icon(Icons.Filled.Search, contentDescription = "Search") }
            }
        },
        keyboardOptions = if (onSearch != null) KeyboardOptions(imeAction = ImeAction.Search) else KeyboardOptions.Default,
        keyboardActions = KeyboardActions(onSearch = { if (value.isNotBlank()) onSearch?.invoke() }),
        modifier = modifier,
    )
}

/** Loading / error with Retry / empty / content, as one list section (`LoadStateView`). */
private fun <T> LazyListScope.loadState(
    state: LoadState<T>?,
    isEmpty: (T) -> Boolean,
    emptyText: String,
    retry: () -> Unit,
    content: LazyListScope.(T) -> Unit,
) {
    when (state) {
        null, LoadState.Loading -> item { Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) { CircularProgressIndicator() } }
        is LoadState.Failed -> item {
            Column(Modifier.fillMaxWidth().padding(16.dp)) {
                Text(state.message, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                TextButton(onClick = retry) { Text("Retry") }
            }
        }
        is LoadState.Loaded -> if (isEmpty(state.value)) {
            item { Text(emptyText, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(16.dp)) }
        } else {
            content(state.value)
        }
    }
}

private fun LazyListScope.sectionHeader(title: String, action: (@Composable () -> Unit)? = null) = item {
    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(title, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary, modifier = Modifier.weight(1f))
        action?.invoke()
    }
}

/**
 * A tab's list and its detail: side by side on tablets; on phones the detail replaces the list
 * while [detailShown], and Back returns to it.
 */
@Composable
private fun ListDetail(
    isCompact: Boolean,
    detailShown: Boolean,
    detailTitle: String,
    onCloseDetail: () -> Unit,
    list: @Composable () -> Unit,
    detail: @Composable ColumnScope.() -> Unit,
    emptyDetail: String,
) {
    if (isCompact) {
        if (detailShown) {
            BackHandler(onBack = onCloseDetail)
            Column(Modifier.fillMaxSize()) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = onCloseDetail) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back") }
                    Text(detailTitle, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                HorizontalDivider()
                detail()
            }
        } else {
            list()
        }
    } else {
        Row(Modifier.fillMaxSize()) {
            Box(Modifier.weight(1f).fillMaxHeight()) { list() }
            VerticalDivider()
            Column(Modifier.width(360.dp).fillMaxHeight()) {
                if (detailShown) detail() else CenteredNote(emptyDetail)
            }
        }
    }
}

// MARK: - Skills (`skills-tab.tsx`)

@Composable
private fun SkillsTab(caps: CapabilitiesController, state: CapabilitiesState, isCompact: Boolean) {
    val selected = state.selectedSkill?.let { name -> state.skills?.value?.firstOrNull { it.name == name } }
    ListDetail(
        isCompact = isCompact,
        detailShown = selected != null,
        detailTitle = selected?.name.orEmpty(),
        onCloseDetail = { caps.launch { selectSkill(null) } },
        list = { SkillsList(caps, state) },
        detail = { selected?.let { SkillDetail(caps, state, it) } },
        emptyDetail = "Select a skill to see its SKILL.md.",
    )
}

@Composable
private fun SkillsList(caps: CapabilitiesController, state: CapabilitiesState) {
    val busy = "skills" in state.busy
    val rows = state.skills?.value.orEmpty()
    var allMenu by remember { mutableStateOf(false) }
    var officialExpanded by rememberSaveable { mutableStateOf(false) }
    LazyColumn(Modifier.fillMaxSize().testTag("skills-list"), contentPadding = PaddingValues(bottom = 16.dp)) {
        item {
            SearchField(state.query, "Filter installed skills", caps::setQuery, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp))
        }
        // The bulk switches act on the installed list, so they sit on its header, behind an overflow.
        sectionHeader("Installed") {
            Box {
                IconButton(
                    onClick = { allMenu = true },
                    enabled = !busy && state.skills?.value != null,
                    modifier = Modifier.testTag("skills-bulk-actions"),
                ) { Icon(Icons.Filled.MoreVert, contentDescription = "Bulk actions") }
                DropdownMenu(expanded = allMenu, onDismissRequest = { allMenu = false }) {
                    DropdownMenuItem(text = { Text("Turn All On") }, onClick = {
                        allMenu = false
                        caps.launch { setSkillsEnabled(rows.filter { !it.enabled }.map { it.name }, true) }
                    })
                    DropdownMenuItem(text = { Text("Turn All Off") }, onClick = {
                        allMenu = false
                        caps.launch { setSkillsEnabled(rows.filter { it.enabled }.map { it.name }, false) }
                    })
                    // `disableUnused` (`skills-tab.tsx:238-250`).
                    DropdownMenuItem(text = { Text("Turn Off Unused") }, onClick = {
                        allMenu = false
                        caps.launch { setSkillsEnabled(rows.filter { it.enabled && it.usage == 0u }.map { it.name }, false) }
                    })
                }
            }
        }
        loadState(
            state.skills,
            isEmpty = { caps.filteredSkills.isEmpty() },
            emptyText = if (state.query.isEmpty()) "No skills installed." else "No skill matches.",
            retry = { caps.launch { loadTab(CapabilityTab.Skills) } },
        ) {
            items(caps.filteredSkills, key = { "skill:${it.name}" }) { skill -> SkillRowItem(caps, skill, busy) }
        }
        hubSection(caps, state, officialExpanded) { officialExpanded = !officialExpanded }
    }
}

@Composable
private fun SkillRowItem(caps: CapabilitiesController, skill: SkillRow, busy: Boolean) {
    ListItem(
        headlineContent = { Text(skill.name, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis) },
        overlineContent = { Text(skill.provenance, maxLines = 1, overflow = TextOverflow.Ellipsis) },
        supportingContent = if (skill.description.isNotEmpty()) {
            { Text(skill.description, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        } else {
            null
        },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (skill.locked) {
                    Icon(Icons.Filled.Lock, contentDescription = "Locked", modifier = Modifier.padding(end = 8.dp).size(18.dp))
                }
                Switch(
                    checked = skill.enabled,
                    onCheckedChange = { on -> caps.launch { setSkillsEnabled(listOf(skill.name), on) } },
                    enabled = !busy,
                    modifier = Modifier.testTag("skill-switch-${skill.name}"),
                )
            }
        },
        modifier = Modifier.clickable { caps.launch { selectSkill(skill.name) } }.testTag("skill-row-${skill.name}"),
    )
}

@Composable
private fun ColumnScope.SkillDetail(caps: CapabilitiesController, state: CapabilitiesState, skill: SkillRow) {
    Column(Modifier.padding(16.dp)) {
        Text(skill.name, style = MaterialTheme.typography.titleMedium)
        if (skill.usage > 0u) Text("Used ${skill.usage} times", style = MaterialTheme.typography.bodySmall)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(top = 8.dp)) {
            OutlinedButton(onClick = { caps.launch { setSkillLocked(skill.name, !skill.locked) } }) {
                Text(if (skill.locked) "Unlock" else "Lock")
            }
            // A Hub skill is uninstalled through the Hub (`uninstallHubSkill`); asked first.
            if (skill.provenance == "hub") {
                OutlinedButton(
                    onClick = { caps.requestUninstallSkill(skill.name) },
                    enabled = state.hubActions[skill.name]?.running != true,
                    colors = ButtonDefaults.outlinedButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    modifier = Modifier.testTag("skill-uninstall"),
                ) { Text("Uninstall…") }
            }
        }
    }
    HorizontalDivider()
    when (val content = state.skillContents[skill.name]) {
        is LoadState.Loaded -> SelectionContainer(Modifier.weight(1f).fillMaxWidth()) {
            Text(
                content.value.content,
                fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.verticalScroll(rememberScrollState()).padding(16.dp).testTag("skill-md"),
            )
        }
        is LoadState.Failed -> Text(content.message, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
        else -> Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) { CircularProgressIndicator() }
    }
}

/** The Hub inside the Skills tab: search, preview, install; the official skills not installed yet. */
private fun LazyListScope.hubSection(
    caps: CapabilitiesController,
    state: CapabilitiesState,
    officialExpanded: Boolean,
    onToggleOfficial: () -> Unit,
) {
    sectionHeader("Skills Hub")
    item {
        SearchField(
            state.hubQuery, "Search the Hub", caps::setHubQuery,
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp).testTag("hub-search-field"),
            onSearch = { caps.launch { searchHub() } },
            searchTag = "hub-search-button",
        )
    }
    state.hubResults?.let { results ->
        loadState(results, isEmpty = { it.results.isEmpty() }, emptyText = "Nothing found.", retry = { caps.launch { searchHub() } }) { found ->
            items(found.results, key = { "hub:${it.identifier}" }) { HubSkillRow(caps, it, state.hubActions[it.identifier]) }
            if (found.timedOut.isNotEmpty()) {
                item {
                    Text(
                        "No answer from: ${found.timedOut.joinToString(", ")}",
                        style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.padding(horizontal = 16.dp),
                    )
                }
            }
        }
    }
    val official = caps.availableOfficialSkills
    if (official.isNotEmpty()) {
        item(key = "official-header") {
            CollapsibleHeader(
                title = "Official skills to install",
                expanded = officialExpanded,
                onToggle = onToggleOfficial,
                count = official.size,
                modifier = Modifier.animateItem().testTag("hub-official-toggle"),
            )
        }
        if (officialExpanded) {
            items(official, key = { "official:${it.identifier}" }) {
                HubSkillRow(caps, it, state.hubActions[it.identifier], Modifier.animateItem())
            }
        }
    }
}

/**
 * A Hub skill: its name (two lines at most) and source, trust and description underneath, with
 * one action at the end so the text keeps most of a narrow row. Tapping the row shows its details.
 */
@Composable
private fun HubSkillRow(caps: CapabilitiesController, skill: HubSkill, action: HubActionState?, modifier: Modifier = Modifier) {
    ListItem(
        headlineContent = { Text(skill.name, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis) },
        overlineContent = { Text("${skill.source} · ${skill.trustLevel}", maxLines = 1, overflow = TextOverflow.Ellipsis) },
        supportingContent = if (skill.description.isNotEmpty() || action?.failure != null) {
            {
                Column {
                    if (skill.description.isNotEmpty()) Text(skill.description, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    action?.failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
            }
        } else {
            null
        },
        trailingContent = {
            when {
                skill.installed || (action?.kind == HubActionState.Kind.Install && action.succeeded) ->
                    Text("Installed", style = MaterialTheme.typography.labelMedium, modifier = Modifier.testTag("hub-installed-${skill.name}"))
                action?.running == true -> CircularProgressIndicator(Modifier.size(20.dp).testTag("hub-installing-${skill.name}"))
                else -> FilledTonalButton(
                    onClick = { caps.launch { installHubSkill(skill.identifier) } },
                    contentPadding = ButtonDefaults.ButtonWithIconContentPadding,
                    modifier = Modifier.testTag("hub-install-${skill.name}"),
                ) { Text("Install") }
            }
        },
        modifier = modifier
            .clickable(onClickLabel = "Details") { caps.launch { previewHubSkill(skill.identifier) } }
            .testTag("hub-row-${skill.name}"),
    )
}

@Composable
private fun HubPreviewDialog(caps: CapabilitiesController, state: CapabilitiesState) {
    val close = { caps.launch { previewHubSkill(null) } }
    AngelosAlertDialog(
        onDismissRequest = { close() },
        confirmButton = { TextButton(onClick = { close() }) { Text("Done") } },
        title = { Text((state.hubPreview as? LoadState.Loaded)?.value?.skill?.name ?: "Skill") },
        text = {
            when (val preview = state.hubPreview) {
                is LoadState.Loaded -> Column(Modifier.heightIn(max = 420.dp)) {
                    val skill = preview.value.skill
                    Text("${skill.identifier} · ${skill.trustLevel}", style = MaterialTheme.typography.bodySmall)
                    Text("Files: ${preview.value.files.joinToString(", ")}", style = MaterialTheme.typography.bodySmall)
                    SelectionContainer(Modifier.padding(top = 8.dp)) {
                        Text(
                            preview.value.skillMd,
                            fontFamily = FontFamily.Monospace,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.verticalScroll(rememberScrollState()),
                        )
                    }
                }
                is LoadState.Failed -> Text(preview.message, color = MaterialTheme.colorScheme.error)
                else -> CircularProgressIndicator()
            }
        },
        modifier = Modifier.testTag("hub-preview"),
    )
}

// MARK: - Tools (`toolsets-tab.tsx`, `toolset-detail.tsx`)

@Composable
private fun ToolsetsTab(caps: CapabilitiesController, state: CapabilitiesState, isCompact: Boolean) {
    val selected = state.selectedToolset?.let { name -> state.toolsets?.value?.firstOrNull { it.name == name } }
    ListDetail(
        isCompact = isCompact,
        detailShown = selected != null,
        detailTitle = selected?.label.orEmpty(),
        onCloseDetail = { caps.selectToolset(null) },
        list = {
            LazyColumn(Modifier.fillMaxSize().testTag("toolsets-list"), contentPadding = PaddingValues(bottom = 16.dp)) {
                item {
                    SearchField(state.query, "Filter tools (names of tools too)", caps::setQuery, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp))
                }
                loadState(
                    state.toolsets,
                    isEmpty = { caps.filteredToolsets.isEmpty() },
                    emptyText = "No tools match.",
                    retry = { caps.launch { loadTab(CapabilityTab.Toolsets) } },
                ) {
                    items(caps.filteredToolsets, key = { it.name }) { ToolsetRowItem(caps, it, "toolset:${it.name}" in state.busy) }
                }
            }
        },
        detail = { selected?.let { ToolsetDetail(caps, state, it) } },
        emptyDetail = "Select a tool set to see its tools.",
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ToolsetRowItem(caps: CapabilitiesController, toolset: ToolsetRow, busy: Boolean) {
    ListItem(
        headlineContent = {
            // The badge follows a short name on its line and wraps under a long one; it never
            // shares the toggle's space.
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                Text(toolset.label.ifEmpty { toolset.name }, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (!toolset.configured) Pill("Needs keys", MaterialTheme.colorScheme.error)
            }
        },
        supportingContent = if (toolset.description.isNotEmpty()) {
            { Text(toolset.description, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        } else {
            null
        },
        trailingContent = {
            Switch(
                checked = toolset.enabled,
                onCheckedChange = { on -> caps.launch { setToolsetEnabled(toolset.name, on) } },
                enabled = !busy,
                modifier = Modifier.testTag("toolset-switch-${toolset.name}"),
            )
        },
        modifier = Modifier.clickable { caps.selectToolset(toolset.name) }.testTag("toolset-row-${toolset.name}"),
    )
}

@Composable
private fun ToolsetDetail(caps: CapabilitiesController, state: CapabilitiesState, toolset: ToolsetRow) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(toolset.label.ifEmpty { toolset.name }, style = MaterialTheme.typography.titleMedium)
        if (toolset.description.isNotEmpty()) Text(toolset.description, style = MaterialTheme.typography.bodyMedium)
        if (toolset.tools.isNotEmpty()) {
            Text(toolset.tools.joinToString(" · "), fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
        }
        if (toolset.name == CapabilitiesController.TERMINAL_TOOLSET) TerminalBackendPicker(caps, state)
        if (toolset.name == CapabilitiesController.COMPUTER_USE_TOOLSET) {
            // Owner decision: the TCC permission grant (`/api/tools/computer-use/…`) is a prompt on
            // the gateway host and stays out of scope; turning the toolset on and off matches desktop.
            Row {
                Icon(Icons.Filled.Info, contentDescription = null, modifier = Modifier.padding(end = 8.dp).size(18.dp))
                Text(
                    "Granting computer-use permissions on the gateway host isn’t available from this app. " +
                        "Grant Screen Recording and Accessibility directly on the gateway host.",
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
    }
}

/**
 * `TerminalBackendPanel`: a backend that needs setup can be picked; the menu says what each one
 * is missing, and the field repeats it for the active backend.
 */
@Composable
private fun TerminalBackendPicker(caps: CapabilitiesController, state: CapabilitiesState) {
    when (val terminal: LoadState<TerminalBackends>? = state.terminal) {
        is LoadState.Loaded -> {
            val backends = terminal.value.backends
            val active = backends.firstOrNull { it.name == terminal.value.active }
            fun status(backend: TerminalBackend) =
                listOfNotNull(backend.status.replace('_', ' '), backend.detail?.takeIf { it.isNotBlank() }).joinToString(" · ")
            SelectorField(
                label = "Terminal backend",
                options = backends,
                selected = active,
                optionLabel = { it.label.ifEmpty { it.name } },
                onSelect = { backend -> caps.launch { selectTerminalBackend(backend.name) } },
                modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                optionDetail = ::status,
                supportingText = active?.takeIf { it.status != "ready" }?.let(::status),
                supportingColor = MaterialTheme.colorScheme.error,
                fieldTag = "terminal-backend",
                optionTag = { "terminal-backend-${it.name}" },
            )
        }
        is LoadState.Failed -> Column {
            Text("Terminal backend", style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(top = 8.dp))
            Text(terminal.message, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
            TextButton(onClick = { state.scope?.let { scope -> caps.launch { loadTerminalBackends(scope) } } }) { Text("Retry") }
        }
        else -> Row(Modifier.padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Terminal backend", style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(end = 8.dp))
            CircularProgressIndicator(Modifier.size(20.dp))
        }
    }
}

// MARK: - Plugins (`plugins-tab.tsx`, Agent column)

@Composable
private fun PluginsTab(caps: CapabilitiesController, state: CapabilitiesState) {
    LazyColumn(Modifier.fillMaxSize().testTag("plugins-list"), contentPadding = PaddingValues(bottom = 16.dp)) {
        sectionHeader("Agent plugins") {
            Button(
                onClick = { caps.launch { requestPluginInstall() } },
                enabled = caps.canOpenPluginInstall,
                modifier = Modifier.testTag("plugin-install-open"),
            ) { Text("Install Plugin…") }
        }
        loadState(
            state.plugins,
            isEmpty = { it.isEmpty() },
            emptyText = "No plugins on this gateway.",
            retry = { caps.launch { loadTab(CapabilityTab.Plugins) } },
        ) { plugins ->
            items(plugins, key = { it.key }) { PluginRowItem(caps, it, "plugin:${it.key}" in state.busy) }
        }
        item {
            Text(
                "Python plugins on the gateway. Desktop UI plugins are not hosted or installed by this app.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(16.dp),
            )
        }
    }
}

@Composable
private fun PluginRowItem(caps: CapabilitiesController, plugin: BackendPlugin, busy: Boolean) {
    ListItem(
        headlineContent = { Text(plugin.name, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis) },
        overlineContent = {
            Text(
                "${plugin.version} · ${plugin.source}" + if (plugin.updateAvailable) " · Update available" else "",
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        },
        supportingContent = if (plugin.description.isNotEmpty()) {
            { Text(plugin.description, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        } else {
            null
        },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Switch(
                    checked = plugin.status == "enabled",
                    onCheckedChange = { on -> caps.launch { setBackendPluginEnabled(plugin, on) } },
                    enabled = !busy,
                    modifier = Modifier.testTag("plugin-switch-${plugin.name}"),
                )
                // Removing is rarer than toggling and asks first: it waits behind the row's overflow.
                if (caps.canRemove(plugin)) {
                    var menu by remember { mutableStateOf(false) }
                    Box {
                        IconButton(onClick = { menu = true }, modifier = Modifier.testTag("plugin-actions-${plugin.name}")) {
                            Icon(Icons.Filled.MoreVert, contentDescription = "Actions for ${plugin.name}")
                        }
                        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                            DropdownMenuItem(
                                text = { Text("Remove…", color = MaterialTheme.colorScheme.error) },
                                onClick = {
                                    menu = false
                                    caps.requestRemoveBackendPlugin(plugin)
                                },
                                modifier = Modifier.testTag("plugin-remove-${plugin.name}"),
                            )
                        }
                    }
                }
            }
        },
    )
}

/**
 * The two-step Install Plugin flow (`PluginInstallSheet`, `plugin-install-modal.tsx`): full
 * screen on phones, a dialog on tablets. It cannot be dismissed while the install runs (Back and
 * Cancel both go through [CapabilitiesController.closePluginInstall], which refuses mid-install).
 */
@Composable
private fun PluginInstallDialog(caps: CapabilitiesController, sheet: PluginInstallSheetState, isCompact: Boolean) {
    AngelosDialog(
        onDismissRequest = caps::closePluginInstall,
        properties = DialogProperties(usePlatformDefaultWidth = !isCompact, dismissOnClickOutside = false),
    ) {
        Surface(
            modifier = (if (isCompact) Modifier.fillMaxSize() else Modifier.widthIn(max = 560.dp).heightIn(max = 680.dp))
                .testTag("plugin-install-dialog"),
            shape = if (isCompact) MaterialTheme.shapes.extraSmall else MaterialTheme.shapes.extraLarge,
            tonalElevation = 6.dp,
        ) {
            Column {
                Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = caps::closePluginInstall, enabled = !sheet.isInstalling) {
                        Icon(Icons.Filled.Close, contentDescription = "Close")
                    }
                    Column(Modifier.weight(1f)) {
                        Text("Install plugin", style = MaterialTheme.typography.titleLarge)
                        Text(
                            "Review what this repository contains before installing anything.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                HorizontalDivider()
                Column(
                    Modifier.weight(1f, fill = isCompact).verticalScroll(rememberScrollState()).padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    when (val step = sheet.step) {
                        PluginInstallSheetState.Step.EnterSource -> PluginSourceStep(caps, sheet)
                        is PluginInstallSheetState.Step.Review -> PluginReviewStep(caps, step.review)
                    }
                }
                HorizontalDivider()
                PluginInstallFooter(caps, sheet)
            }
        }
    }
}

@Composable
private fun PluginSourceStep(caps: CapabilitiesController, sheet: PluginInstallSheetState) {
    val git = sheet.sourceKind == PluginInstallSheetState.SourceKind.Git
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        FilterChip(
            selected = git,
            onClick = { caps.updatePluginInstall { it.copy(sourceKind = PluginInstallSheetState.SourceKind.Git, sourceError = null) } },
            label = { Text("Git repository") },
        )
        FilterChip(
            selected = !git,
            onClick = { caps.updatePluginInstall { it.copy(sourceKind = PluginInstallSheetState.SourceKind.Catalog, sourceError = null) } },
            label = { Text("Catalog entry") },
            modifier = Modifier.testTag("plugin-install-catalog-kind"),
        )
    }
    OutlinedTextField(
        value = sheet.sourceInput,
        onValueChange = { text -> caps.updatePluginInstall { it.copy(sourceInput = text) } },
        label = { Text(if (git) "Repository" else "Catalog name") },
        placeholder = { Text(if (git) "https://github.com/owner/repo or owner/repo" else "Curated catalog entry name") },
        singleLine = true,
        isError = sheet.sourceError != null,
        supportingText = sheet.sourceError?.let { { Text(it) } },
        modifier = Modifier.fillMaxWidth().testTag("plugin-install-source"),
    )
    Text(
        "Only gateway (agent) plugins are installed. Repositories that only include a Desktop UI plugin cannot be installed here.",
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
private fun PluginReviewStep(caps: CapabilitiesController, review: PluginInstallReview) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        SelectionContainer(Modifier.weight(1f, fill = false)) {
            Text(review.repo, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodyMedium)
        }
        review.catalogName?.let { Pill(it, MaterialTheme.colorScheme.onSurfaceVariant) }
        TrustBadgePill(review.trustBadge)
    }

    if (review.probing) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            CircularProgressIndicator(Modifier.size(18.dp))
            Text("Inspecting repository…", modifier = Modifier.padding(start = 8.dp))
        }
    } else {
        review.probeError?.let { error ->
            Text(error, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("plugin-install-probe-error"))
            if (review.probeRetryable) TextButton(onClick = { caps.launch { probePluginInstall() } }) { Text("Retry") }
        }
    }

    val probe = review.probe
    if (probe == null || !probe.ok || !probe.agent) return
    if (review.sourceMoved) {
        val commit = review.reviewedCommit?.let { "commit ${it.take(12)}" } ?: "the new version"
        Text(
            "The repository changed since you reviewed it. Review $commit before installing it.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
        )
    }
    if (probe.warnings.isEmpty()) {
        Text("Install only from sources you trust.", style = MaterialTheme.typography.bodySmall)
    } else {
        for (warning in probe.warnings) Text(warning, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
    }

    Card(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("This package includes", style = MaterialTheme.typography.titleSmall)
            Text("Agent plugin${probe.agentName?.let { " ($it)" }.orEmpty()}", fontWeight = FontWeight.Medium)
            Text("Installs into the ${review.profile} backend", style = MaterialTheme.typography.bodySmall)
            if (review.hasMixedDesktopHalf) {
                Text("Desktop UI${probe.desktopName?.let { " ($it)" }.orEmpty()}", fontWeight = FontWeight.Medium)
                Text("Not installed: Desktop UI plugins are not hosted by this app.", style = MaterialTheme.typography.bodySmall)
            }
        }
    }

    val profiles = caps.pluginInstallProfileOptions
    if (profiles.size > 1) {
        SelectorField(
            label = "Install for profile",
            options = profiles,
            selected = review.profile,
            optionLabel = { it },
            onSelect = { name -> caps.updatePluginReview { it.copy(profile = name) } },
            modifier = Modifier.fillMaxWidth(),
            enabled = !review.installing,
            fieldTag = "plugin-install-profile",
            optionTag = { "plugin-install-profile-$it" },
        )
    }

    review.reviewedCommit?.let { sha ->
        Row {
            Text(if (review.catalogName != null) "Reviewed pin" else "Latest commit", style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
            Text(sha.take(12), fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
        }
    }

    CollapsibleHeader(
        title = "Advanced",
        expanded = review.advancedExpanded,
        onToggle = { caps.updatePluginReview { it.copy(advancedExpanded = !it.advancedExpanded) } },
        modifier = Modifier.testTag("plugin-install-advanced"),
        contentPadding = PaddingValues(vertical = 4.dp),
    )
    AnimatedVisibility(visible = review.advancedExpanded, enter = expandVertically() + fadeIn(), exit = shrinkVertically() + fadeOut()) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) { PluginAdvancedOptions(caps, review) }
    }

    if (review.needsLegacyConfirm) {
        Text(
            "This backend cannot hold the install to the reviewed commit: if the repository changed since, the newer version installs instead.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
        )
        OutlinedButton(onClick = { caps.launch { runPluginInstall(withoutReviewedCommit = true) } }) { Text("Install anyway") }
    } else {
        review.installError?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("plugin-install-error"))
        }
    }
    if (review.installing) {
        LinearProgressIndicator(Modifier.fillMaxWidth())
        Text(
            "Installing on the gateway. This can take up to two minutes; it can’t be left until it answers.",
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.testTag("plugin-install-progress"),
        )
    }
}

/** Force reinstall and the commit pin, revealed under the review's Advanced header. */
@Composable
private fun PluginAdvancedOptions(caps: CapabilitiesController, review: PluginInstallReview) {
    if (review.showForceOption) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Force reinstall (replace if already installed)", modifier = Modifier.weight(1f))
            Switch(
                checked = review.force,
                onCheckedChange = { on -> caps.updatePluginReview { it.copy(force = on) } },
                enabled = !review.installing,
                modifier = Modifier.testTag("plugin-install-force"),
            )
        }
    }
    OutlinedTextField(
        value = review.refSha,
        onValueChange = { text -> caps.updatePluginReview { it.copy(refSha = text) } },
        label = { Text("Pin to commit (optional)") },
        placeholder = { Text("Full 40-character commit SHA") },
        singleLine = true,
        enabled = review.catalogName == null && !review.installing,
        isError = review.refValidationError != null,
        supportingText = { Text(review.refValidationError ?: "Leave empty for the latest commit.") },
        modifier = Modifier.fillMaxWidth().testTag("plugin-install-pin"),
    )
}

@Composable
private fun PluginInstallFooter(caps: CapabilitiesController, sheet: PluginInstallSheetState) {
    Row(Modifier.fillMaxWidth().padding(12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        val review = sheet.review
        if (review != null) {
            TextButton(onClick = caps::pluginInstallBack, enabled = !review.probing && !review.installing) { Text("Back") }
        }
        Spacer(Modifier.weight(1f))
        TextButton(
            onClick = caps::closePluginInstall,
            enabled = !sheet.isInstalling,
            modifier = Modifier.testTag("plugin-install-cancel"),
        ) { Text("Cancel") }
        if (review == null) {
            Button(
                onClick = { caps.launch { submitPluginInstallSource() } },
                enabled = !sheet.lookingUpCatalog && sheet.sourceInput.isNotBlank(),
                modifier = Modifier.testTag("plugin-install-review"),
            ) { Text(if (sheet.lookingUpCatalog) "Looking up…" else "Review repository") }
        } else {
            Button(
                onClick = { caps.launch { runPluginInstall() } },
                enabled = review.canInstall,
                modifier = Modifier.testTag("plugin-install-run"),
            ) { Text(if (review.installing) "Installing…" else "Install") }
        }
    }
}

@Composable
private fun TrustBadgePill(badge: PluginInstallReview.TrustBadge) {
    val color = when (badge.tone) {
        PluginInstallReview.TrustTone.Warning -> MaterialTheme.colorScheme.error
        PluginInstallReview.TrustTone.Muted -> MaterialTheme.colorScheme.onSurfaceVariant
        PluginInstallReview.TrustTone.Success -> MaterialTheme.colorScheme.primary
    }
    Pill(badge.label, color, Modifier.testTag("plugin-trust-badge"))
}

@Composable
private fun Pill(text: String, color: Color, modifier: Modifier = Modifier) {
    Surface(color = color.copy(alpha = 0.12f), contentColor = color, shape = MaterialTheme.shapes.small, modifier = modifier) {
        Text(text, style = MaterialTheme.typography.labelSmall, modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp))
    }
}
