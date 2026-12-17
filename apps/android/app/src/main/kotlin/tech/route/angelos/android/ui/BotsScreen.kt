package tech.route.angelos.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.imePadding
import androidx.compose.material.icons.filled.Lock
import tech.route.angelos.android.model.matching
import tech.route.angelos.android.core.botAvatarShapes
import tech.route.angelos.android.core.botShapePick
import tech.route.angelos.android.core.botPresetColor
import tech.route.angelos.android.core.botAutoColor
import tech.route.angelos.android.designsystem.generated.BotMarkPaths
import tech.route.angelos.android.platform.SecureWindow
import androidx.compose.foundation.selection.selectable
import androidx.compose.runtime.key
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.input.KeyboardCapitalization
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Face
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.BotScreenActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.BotCapabilityKind
import tech.route.angelos.android.core.BotCapabilityPicks
import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.model.botRowStatusFor
import tech.route.angelos.android.core.CapabilityPick
import tech.route.angelos.android.core.CompletionItem
import tech.route.angelos.android.core.McpCatalogEntry
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.RoutineAction
import tech.route.angelos.android.core.RoutineJob
import tech.route.angelos.android.core.SkillHubHit
import tech.route.angelos.android.core.botProfileSlug
import tech.route.angelos.android.core.routineIsLegacyDelegated
import tech.route.angelos.android.core.routineTitle
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.EmptyState
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BotEditorRequest
import tech.route.angelos.android.model.BotForm
import tech.route.angelos.android.model.BotRules
import tech.route.angelos.android.model.BotSaveResult
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.botDetails
import tech.route.angelos.android.model.botCapabilityPicksFrom
import tech.route.angelos.android.model.botDisplayName
import tech.route.angelos.android.model.botGatewayOptions
import tech.route.angelos.android.model.botHubInstall
import tech.route.angelos.android.model.botHubSearch
import tech.route.angelos.android.model.botMcpCatalog
import tech.route.angelos.android.model.botRoster
import tech.route.angelos.android.model.botRosterErrors
import tech.route.angelos.android.model.botRosterLoading
import tech.route.angelos.android.model.botSections
import tech.route.angelos.android.model.botsPaneShown
import tech.route.angelos.android.model.createBot
import tech.route.angelos.android.model.dismissBotEditor
import tech.route.angelos.android.model.id
import tech.route.angelos.android.model.isDefault
import tech.route.angelos.android.model.isHidden
import tech.route.angelos.android.model.isPinned
import tech.route.angelos.android.model.launchDuplicateBot
import tech.route.angelos.android.model.launchLoadModelOptions
import tech.route.angelos.android.model.launchLoadRoutines
import tech.route.angelos.android.model.launchOpenBotChat
import tech.route.angelos.android.model.launchRefreshBotRoster
import tech.route.angelos.android.model.launchRefreshBotRosters
import tech.route.angelos.android.model.launchRoutineAction
import tech.route.angelos.android.model.launchSetBotHidden
import tech.route.angelos.android.model.launchSetBotPinned
import tech.route.angelos.android.model.loadBotCapabilityPicks
import tech.route.angelos.android.model.meta
import tech.route.angelos.android.model.name
import tech.route.angelos.android.model.requestBotEditor
import tech.route.angelos.android.model.requestDeleteBot
import tech.route.angelos.android.model.requestDeleteRoutine
import tech.route.angelos.android.model.routinesOwner
import tech.route.angelos.android.model.saveBot
import tech.route.angelos.android.model.scope
import tech.route.angelos.android.model.selectBot
import tech.route.angelos.android.model.selectedBot
import tech.route.angelos.android.model.setBotQuery
import tech.route.angelos.android.model.setShowHiddenBots
import tech.route.angelos.android.model.setUpBotMcp
import tech.route.angelos.android.model.visibleToolsets
import tech.route.angelos.android.model.withSet
import kotlinx.coroutines.launch

/**
 * Top-level Bots destination (`BotsViews.swift`):
 * - Roster across connected gateways (pinned first, search filter, hidden bots section, unread/busy dots)
 * - Bot Chat launch (`openBotChat`)
 * - Create/Edit Bot page with live face preview, capability picks, Skills Hub, MCP setup
 * - Per-bot Routines sheet/pane
 */
@Composable
internal fun AllBotsScreen(
    model: AppModel,
    onBack: () -> Unit,
) {
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val activeGateway by model.activeGateway.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val gatewaySelectionPending by model.gatewaySelectionPending.collectAsStateWithLifecycle()
    val showAllGateways = model.chat.listLayout.collectAsStateWithLifecycle().value.showAllGateways
    val listedGateways = remember(gateways, activeGateway, showAllGateways) { model.chat.listedGateways }
    val botGateway = listedGateways.firstOrNull { connections[it.id] == ConnectionState.Connected }

    DestinationScaffold(
        title = stringResource(R.string.bot_row_all_bots),
        titleMaxLines = 1,
        navigationIcon = {
            IconButton(onClick = onBack, modifier = Modifier.testTag("all-bots-back")) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.chat_back_to_sessions))
            }
        },
        actions = {
            TextButton(
                onClick = { botGateway?.let { model.chat.requestBotEditor(BotEditorRequest.Create(it.id)) } },
                enabled = botGateway != null && !gatewaySelectionPending,
                modifier = Modifier.testTag("bots-new-button"),
            ) { Text(stringResource(R.string.chat_new_bot)) }
            CommandPaletteButton(model.chat)
        },
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            BotsPane(model)
        }
    }
}

@Composable
internal fun BotsPane(model: AppModel) {
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val botsState by model.chat.bots.collectAsStateWithLifecycle()
    val attention by model.chat.attention.collectAsStateWithLifecycle()
    val railPrefs by model.chat.rail.railPreferences.collectAsStateWithLifecycle()
    val activeGateway by model.activeGateway.collectAsStateWithLifecycle()
    val chat = model.chat
    val showAllGateways = chat.listLayout.collectAsStateWithLifecycle().value.showAllGateways
    val listedGateways = remember(gateways, activeGateway, showAllGateways) { chat.listedGateways }
    val listedIds = remember(listedGateways) { listedGateways.mapTo(HashSet()) { it.id } }

    val connectedGateways = remember(listedGateways, connections) {
        listedGateways.filter { connections[it.id] == ConnectionState.Connected }
    }
    val roster = remember(botsState, gateways, connections, listedIds) {
        chat.botRoster.filter { it.gatewayId in listedIds }
    }
    val sections = remember(botsState, gateways, connections, listedGateways, activeGateway) {
        chat.botSections()
    }
    val rosterErrors = remember(botsState, listedGateways, connections) {
        chat.botRosterErrors
    }
    val rosterLoading = remember(botsState, listedGateways, connections) {
        chat.botRosterLoading
    }
    val selectedBot = remember(botsState, railPrefs.selectedBot, gateways, connections) {
        chat.selectedBot
    }
    var routinesDialogShown by remember { mutableStateOf(false) }
    val groupsState by chat.groups.state.collectAsStateWithLifecycle()
    val groupListings = remember(groupsState, listedGateways, connections) { chat.groups.listings }
    val groupHosts = remember(groupsState, listedGateways, connections) { chat.groups.hosts }

    DisposableEffect(chat) {
        chat.botsPaneShown(true)
        onDispose { chat.botsPaneShown(false) }
    }

    LaunchedEffect(chat) {
        chat.groups.refreshAllRooms()
    }

    if (groupsState.creating) {
        GroupCreateDialog(chat, groupHosts)
    }


    if (routinesDialogShown) {
        BotRoutinesDialog(chat = chat, onDismiss = { routinesDialogShown = false })
    }

    val openRoom = groupsState.open
    if (openRoom != null) {
        GroupRoomView(chat, openRoom)
    } else if (gateways.isEmpty() || (connectedGateways.isEmpty() && roster.isEmpty() && rosterErrors.isEmpty())) {
        EmptyState(
            icon = Icons.Filled.Face,
            text = stringResource(R.string.empty_bots),
        )
    } else {
        Column(Modifier.fillMaxSize()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = botsState.query,
                    onValueChange = chat::setBotQuery,
                    modifier = Modifier
                        .weight(1f)
                        .testTag("filter-bots-field"),
                    placeholder = { Text(stringResource(R.string.chat_search_bots)) },
                    singleLine = true,
                    leadingIcon = { Icon(Icons.Filled.Search, contentDescription = null) },
                    trailingIcon = if (botsState.query.isNotEmpty()) {
                        {
                            IconButton(onClick = { chat.setBotQuery("") }) {
                                Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.chat_clear_search))
                            }
                        }
                    } else null,
                )
                IconButton(
                    onClick = { chat.launchRefreshBotRosters() },
                    enabled = connectedGateways.isNotEmpty(),
                ) {
                    Icon(Icons.Filled.Refresh, contentDescription = "Refresh bots")
                }
                if (selectedBot != null) {
                    TextButton(
                        onClick = { routinesDialogShown = true },
                        modifier = Modifier.testTag("bots-routines-button"),
                    ) { Text("Routines") }
                }
            }

            LazyColumn(
                modifier = Modifier.fillMaxSize().testTag("bots-roster-list"),
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                groupChatsSection(
                    chat = chat,
                    listings = groupListings,
                    hosts = groupHosts,
                    groups = groupsState,
                    showGatewayNames = listedGateways.size > 1,
                )
                for (failure in rosterErrors) {
                    val gwName = gateways.firstOrNull { it.id == failure.gatewayId }?.name ?: failure.gatewayId
                    item(key = "bot-err-${failure.id}") {
                        Surface(
                            color = MaterialTheme.colorScheme.errorContainer,
                            shape = MaterialTheme.shapes.small,
                            modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
                        ) {
                            Row(
                                modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        text = gwName,
                                        style = MaterialTheme.typography.labelMedium,
                                        color = MaterialTheme.colorScheme.onErrorContainer,
                                    )
                                    Text(
                                        text = failure.message,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onErrorContainer,
                                    )
                                }
                                TextButton(onClick = { chat.launchRefreshBotRoster(failure.gatewayId) }) {
                                    Text("Retry")
                                }
                            }
                        }
                    }
                }

                if (sections.visible.isEmpty() && sections.hidden.isEmpty()) {
                    if (rosterLoading) {
                        item(key = "bots-loading") {
                            Row(
                                modifier = Modifier.padding(16.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                                Text("Loading bots…", style = MaterialTheme.typography.bodyMedium)
                            }
                        }
                    } else if (roster.isEmpty()) {
                        item(key = "bots-empty") {
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 32.dp, horizontal = 16.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    text = stringResource(R.string.empty_bots),
                                    style = MaterialTheme.typography.titleMedium,
                                )
                                Text(
                                    text = "Create a bot profile to give an agent its own instructions, model, and look.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    textAlign = TextAlign.Center,
                                )
                                if (connectedGateways.isNotEmpty()) {
                                    Button(
                                        onClick = {
                                            connectedGateways.firstOrNull()?.let { gw ->
                                                chat.requestBotEditor(BotEditorRequest.Create(gw.id))
                                            }
                                        },
                                    ) {
                                        Text(stringResource(R.string.chat_new_bot))
                                    }
                                }
                            }
                        }
                    } else {
                        item(key = "bots-no-match") {
                            Text(
                                text = "No bots match “${botsState.query}”.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(16.dp),
                            )
                        }
                    }
                } else {
                    for (section in sections.visible) {
                        section.title?.let { sectionTitle ->
                            item(key = "bot-section-header-${section.id}") {
                                Text(
                                    text = sectionTitle,
                                    style = MaterialTheme.typography.labelLarge,
                                    color = MaterialTheme.colorScheme.primary,
                                    modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp),
                                )
                            }
                        }
                        items(section.bots, key = { "bot-row-${it.id}" }) { bot ->
                            BotRowView(
                                bot = bot,
                                displayName = chat.botDisplayName(bot),
                                faceStatus = botRowStatusFor(bot, botsState, railPrefs.selectedBot, null, attention),
                                isSelected = railPrefs.selectedBot == bot.id,
                                isUnread = bot.id in botsState.unread,
                                isOpening = bot.id in botsState.opening,
                                isBusy = bot.id in botsState.busy,
                                chat = chat,
                                onInspectRoutines = {
                                    chat.selectBot(bot)
                                    routinesDialogShown = true
                                },
                            )
                        }
                    }

                    if (sections.hidden.isNotEmpty()) {
                        item(key = "bots-hidden-header") {
                            TextButton(
                                onClick = { chat.setShowHiddenBots(!botsState.showHidden) },
                                modifier = Modifier.testTag("bots-hidden-toggle"),
                            ) {
                                Text(
                                    text = if (botsState.showHidden) {
                                        "▾ Hidden (${sections.hidden.size})"
                                    } else {
                                        "▸ Hidden (${sections.hidden.size})"
                                    },
                                    style = MaterialTheme.typography.labelMedium,
                                )
                            }
                        }
                        if (botsState.showHidden) {
                            items(sections.hidden, key = { "bot-hidden-${it.id}" }) { bot ->
                                BotRowView(
                                    bot = bot,
                                    displayName = chat.botDisplayName(bot),
                                    faceStatus = botRowStatusFor(bot, botsState, railPrefs.selectedBot, null, attention),
                                    isSelected = railPrefs.selectedBot == bot.id,
                                    isUnread = bot.id in botsState.unread,
                                    isOpening = bot.id in botsState.opening,
                                    isBusy = bot.id in botsState.busy,
                                    chat = chat,
                                    onInspectRoutines = {
                                        chat.selectBot(bot)
                                        routinesDialogShown = true
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun BotRowView(
    bot: RosterBot,
    displayName: String,
    faceStatus: BotRowStatus,
    isSelected: Boolean,
    isUnread: Boolean,
    isOpening: Boolean,
    isBusy: Boolean,
    chat: ChatController,
    onInspectRoutines: () -> Unit,
) {
    var menuExpanded by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val subtitle = remember(bot) { BotRules.subtitle(bot) }
    val handle = remember(bot) { BotRules.handle(bot) }

    Box {
        Surface(
            color = if (isSelected) {
                MaterialTheme.colorScheme.secondaryContainer
            } else {
                MaterialTheme.colorScheme.surfaceContainerLow
            },
            shape = MaterialTheme.shapes.medium,
            modifier = Modifier
                .fillMaxWidth()
                .combinedClickable(
                    onClick = { chat.launchOpenBotChat(bot) },
                    onLongClick = {
                        chat.selectBot(bot)
                        menuExpanded = true
                    },
                )
                .testTag("bot-row-${bot.id}"),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                BotBallWithStatus(
                    bgCutout = MaterialTheme.colorScheme.surface,
                    bot = bot,
                    status = faceStatus.copy(unread = isUnread || faceStatus.unread, working = faceStatus.working || isOpening || isBusy),
                    size = 36.dp,
                )
                Column(Modifier.weight(1f)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = displayName,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = if (isSelected || isUnread) FontWeight.SemiBold else FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (bot.isPinned) {
                            Text(
                                text = "Pinned",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.primary,
                            )
                        }
                    }
                    Text(
                        text = subtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                IconButton(
                    onClick = {
                        chat.selectBot(bot)
                        menuExpanded = true
                    },
                    modifier = Modifier.testTag("bot-menu-${bot.id}"),
                ) {
                    Icon(Icons.Filled.MoreVert, contentDescription = "Actions for $displayName")
                }
            }
        }

        BotContextMenu(
            bot = bot,
            expanded = menuExpanded,
            onDismiss = { menuExpanded = false },
            chat = chat,
            onInspectRoutines = onInspectRoutines,
        )
    }
}

@Composable
internal fun BotRoutinesDialog(
    chat: ChatController,
    onDismiss: () -> Unit,
) {
    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.bot_action_routines)) },
        text = {
            Box(Modifier.fillMaxWidth().heightIn(min = 240.dp, max = 460.dp)) {
                RoutinesPaneContent(chat = chat)
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text(stringResource(R.string.action_done))
            }
        },
    )
}

@Composable
internal fun BotContextMenu(
    bot: RosterBot,
    expanded: Boolean,
    onDismiss: () -> Unit,
    chat: ChatController,
    onInspectRoutines: () -> Unit,
) {
    val context = LocalContext.current
    val handle = remember(bot) { BotRules.handle(bot) }
    val name = chat.botDisplayName(bot)
    var recent by remember(bot.id) { mutableStateOf(false) }
    if (recent) {
        BotChatsPage(bot, chat, name, { recent = false }, onInspectRoutines)
    }
    DropdownMenu(
        expanded = expanded,
        onDismissRequest = onDismiss,
    ) {
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_open_chat)) },
            onClick = {
                onDismiss()
                chat.launchOpenBotChat(bot)
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.chat_new_chat_with, name)) },
            onClick = { onDismiss(); chat.newSession(bot.gatewayId, profile = bot.name, select = true) },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_recent_chats)) },
            onClick = { onDismiss(); recent = true },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_edit)) },
            onClick = {
                onDismiss()
                chat.requestBotEditor(BotEditorRequest.Edit(bot))
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_routines_ellipsis)) },
            onClick = {
                onDismiss()
                onInspectRoutines()
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_open_screen)) },
            onClick = {
                onDismiss()
                context.startActivity(BotScreenActivity.intent(context, chat.screens.key(bot)))
            },
            modifier = Modifier.testTag("bot-open-screen-${bot.id}"),
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_duplicate)) },
            onClick = {
                onDismiss()
                chat.launchDuplicateBot(bot)
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(if (bot.isPinned) R.string.bot_action_unpin else R.string.bot_action_pin)) },
            onClick = {
                onDismiss()
                chat.launchSetBotPinned(bot, !bot.isPinned)
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(if (bot.isHidden) R.string.bot_action_show_in_roster else R.string.bot_action_hide_from_roster)) },
            onClick = {
                onDismiss()
                chat.launchSetBotHidden(bot, !bot.isHidden)
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.bot_action_copy_handle)) },
            onClick = {
                onDismiss()
                val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                clipboard?.setPrimaryClip(ClipData.newPlainText("Bot handle", handle))
            },
        )
        if (!bot.isDefault) {
            HorizontalDivider()
            DropdownMenuItem(
                text = { Text(stringResource(R.string.bot_action_delete), color = MaterialTheme.colorScheme.error) },
                onClick = {
                    onDismiss()
                    chat.requestDeleteBot(bot)
                },
            )
        }
    }
}

// MARK: - Bot Avatar & Vector Shapes (`BotsViews.swift:269-413`)

@Composable
internal fun BotAvatarView(
    bot: RosterBot,
    size: Dp = 28.dp,
    modifier: Modifier = Modifier,
) {
    BotMark(
        bot = bot,
        size = size,
        modifier = modifier,
    )
}

// MARK: - Bot Chat Empty State (`BotsViews.swift:684-702`)

@Composable
private fun BotChatsPage(bot: RosterBot, chat: ChatController, name: String, close: () -> Unit, routines: () -> Unit) {
    val recent by chat.recent.collectAsStateWithLifecycle()
    val groups = recent[bot.gatewayId]?.rawGroups
    val rows = remember(bot, groups) {
        tech.route.angelos.android.core.botOtherChats(bot, groups.orEmpty()
            .firstOrNull { it.profile.name == bot.name }?.sessions.orEmpty())
    }
    var all by remember(bot.id) { mutableStateOf(false) }
    androidx.compose.ui.window.Dialog(onDismissRequest = close,
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) {
            LazyColumn(Modifier.fillMaxSize().padding(20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                item {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        BotMark(bot, 56.dp)
                        Text(name, Modifier.weight(1f).padding(12.dp), style = MaterialTheme.typography.titleLarge)
                        TextButton(onClick = close) { Text(stringResource(R.string.bot_recent_close)) }
                    }
                    Row {
                        Button(onClick = { close(); chat.launchOpenBotChat(bot) }) { Text(stringResource(R.string.bot_action_open_chat)) }
                        TextButton(onClick = { close(); chat.newSession(bot.gatewayId, profile = bot.name, select = true) }) {
                            Text(stringResource(R.string.chat_new_chat_label))
                        }
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(stringResource(R.string.destination_chats), Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                        if (!all) TextButton(onClick = { all = true }) { Text(stringResource(R.string.bot_recent_show_all, rows.size + 1)) }
                    }
                    TextButton(onClick = { close(); chat.launchOpenBotChat(bot) }) { Text(stringResource(R.string.bot_recent_main_chat)) }
                }
                items(if (all) rows else rows.take(3)) { session ->
                    Row(Modifier.fillMaxWidth().clickable { close(); chat.open(bot.gatewayId, session) }.padding(vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        if (tech.route.angelos.android.core.isCronSession(session)) {
                            Icon(androidx.compose.ui.res.painterResource(R.drawable.ic_mono_clock), stringResource(R.string.bot_recent_routine_run), Modifier.size(18.dp))
                        }
                        Column {
                            Text(session.title ?: stringResource(R.string.chat_untitled), maxLines = 1, overflow = TextOverflow.Ellipsis)
                            session.preview?.let { Text(it, maxLines = 1, overflow = TextOverflow.Ellipsis,
                                color = MaterialTheme.colorScheme.onSurfaceVariant) }
                        }
                    }
                }
                item {
                    Text(stringResource(R.string.bot_recent_context_note),
                        style = MaterialTheme.typography.bodySmall)
                    TextButton(onClick = { close(); routines() }) { Text(stringResource(R.string.bot_action_routines)) }
                    TextButton(onClick = { close(); chat.requestBotEditor(BotEditorRequest.Edit(bot)) }) { Text(stringResource(R.string.bot_action_edit)) }
                }
            }
        }
    }
}

@Composable
internal fun BotChatEmptyView(
    bot: RosterBot,
    displayName: String,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(24.dp)
            .testTag("bot-chat-empty"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        BotAvatarView(bot = bot, size = 56.dp)
        Spacer(Modifier.height(10.dp))
        Text(
            text = displayName,
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
        )
        val desc = bot.profile.description ?: bot.meta?.description
        if (!desc.isNullOrBlank()) {
            Spacer(Modifier.height(4.dp))
            Text(
                text = desc,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        }
        Spacer(Modifier.height(8.dp))
        Text(
            text = BotRules.chatEmptyText,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

// MARK: - Composer `@bot` & `/` Completion Popup (`ComposerView.swift`)

@Composable
internal fun ComposerCompletionPopup(
    items: List<CompletionItem>,
    onSelect: (CompletionItem) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (items.isEmpty()) return
    Surface(
        tonalElevation = 4.dp,
        shadowElevation = 6.dp,
        shape = MaterialTheme.shapes.medium,
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp)
            .heightIn(max = 200.dp)
            .testTag("composer-completions"),
    ) {
        LazyColumn(contentPadding = PaddingValues(vertical = 4.dp)) {
            items(items.take(12), key = { "${it.kind.orEmpty()}:${it.display ?: it.text}" }) { item ->
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { onSelect(item) }
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = item.display ?: item.text,
                        style = MaterialTheme.typography.bodyMedium,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Medium,
                    )
                    val meta = item.meta.orEmpty()
                    if (meta.isNotBlank()) {
                        Text(
                            text = meta,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(start = 12.dp),
                        )
                    }
                }
            }
        }
    }
}

// MARK: - Bot Editor (`BotsViews.swift:417-582` & `CapabilitiesViews.swift:1034-1172`)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun BotEditorPage(
    request: BotEditorRequest,
    chat: ChatController,
) {
    val modelOptionsMap by chat.modelOptions.collectAsStateWithLifecycle()
    val gateways = remember(request.id) { chat.botGatewayOptions() }
    val existing = (request as? BotEditorRequest.Edit)?.bot
    val initialGatewayId = when (request) {
        is BotEditorRequest.Create -> request.gatewayId
        is BotEditorRequest.Edit -> request.bot.gatewayId
    }

    var form by remember(request.id) {
        mutableStateOf(
            if (existing != null) {
                BotForm(
                    gatewayId = existing.gatewayId,
                    name = chat.botDisplayName(existing),
                    description = existing.profile.description ?: existing.meta?.description.orEmpty(),
                    model = existing.profile.model.orEmpty(),
                    provider = existing.profile.provider.orEmpty(),
                    color = existing.meta?.color?.let(::botPresetColor),
                    shape = existing.meta?.shape?.let(::botShapePick),
                )
            } else {
                BotForm(gatewayId = initialGatewayId)
            },
        )
    }
    var original by remember(request.id) { mutableStateOf(form) }
    var saving by remember(request.id) { mutableStateOf(false) }
    var detailsLoading by remember(request.id) { mutableStateOf(true) }
    var errorMessage by remember(request.id) { mutableStateOf<String?>(null) }
    var confirmPrompt by remember(request.id) { mutableStateOf<String?>(null) }

    val scope = rememberCoroutineScope()
    suspend fun reloadCapabilities(gatewayId: String, profile: String) {
        val loaded = chat.loadBotCapabilityPicks(gatewayId, profile)
        form = form.copy(capabilities = loaded)
        original = original.copy(capabilities = loaded)
    }

    LaunchedEffect(request.id, form.gatewayId) {
        detailsLoading = true
        chat.launchLoadModelOptions(form.gatewayId, sessionId = null, profile = existing?.name ?: "default")
        if (existing != null) {
            val details = chat.botDetails(existing)
            val picks = details?.let { botCapabilityPicksFrom(it) }
                ?: chat.loadBotCapabilityPicks(existing.gatewayId, existing.name)
            val loaded = form.copy(
                description = details?.description ?: form.description,
                soul = details?.soul ?: form.soul,
                model = details?.model?.takeIf { it.isNotEmpty() } ?: form.model,
                provider = details?.modelProvider?.takeIf { it.isNotEmpty() } ?: form.provider,
                capabilities = picks,
            )
            original = loaded.copy(name = original.name, color = original.color, shape = original.shape)
            form = loaded
        } else {
            reloadCapabilities(form.gatewayId, "default")
        }
        detailsLoading = false
    }

    suspend fun submit(confirmModel: Boolean) {
        saving = true
        errorMessage = null
        val result = if (existing != null) {
            chat.saveBot(existing, form, original, confirmModel = confirmModel)
        } else {
            chat.createBot(form)
        }
        saving = false
        when (result) {
            BotSaveResult.Done -> chat.dismissBotEditor()
            is BotSaveResult.ConfirmModel -> {
                confirmPrompt = result.message
            }
            is BotSaveResult.Failed -> {
                errorMessage = result.message
            }
        }
    }

    confirmPrompt?.let { prompt ->
        ModelSwitchNoticeDialog(
            message = prompt,
            targetModel = form.model,
            onDismiss = { confirmPrompt = null },
            onConfirm = {
                confirmPrompt = null
                scope.launch { submit(confirmModel = true) }
            },
        )
    }

    val slug = remember(form.name, existing) {
        existing?.name ?: botProfileSlug(form.name)
    }
    val previewBot = remember(form, slug) {
        val profileName = slug
        val meta = BotMeta(
            shape = form.shape,
            description = form.description.ifEmpty { null },
            color = form.color,
            custom = existing?.meta?.custom == true || form.color != null || form.shape != null,
        )
        RosterBot(
            gatewayId = form.gatewayId,
            gatewayName = "",
            profile = ProfileSummary(
                name = profileName,
                displayName = null,
                isDefault = profileName == "default",
                model = form.model.ifEmpty { null },
                provider = form.provider.ifEmpty { null },
                description = form.description.ifEmpty { null },
                path = null,
                hasAvatar = false,
                previousNames = emptyList(),
                canonicalSession = null,
                lastSession = null,
                botMeta = meta,
                uiMetaJson = null,
                botMetaRevision = null,
            ),
        )
    }

    val hideNous by chat.hideNousModels.collectAsStateWithLifecycle()
    val options = modelOptionsMap[form.gatewayId]
    val choices = remember(options, hideNous) { options?.matching("", hideNous).orEmpty() }
    var page by remember(request.id) { mutableStateOf("") }
    var menu by remember { mutableStateOf(false) }
    val back = { if (!saving) { if (page.isEmpty()) chat.dismissBotEditor() else page = "" } }
    SecureWindow()
    BackHandler { back() }
    Surface(Modifier.fillMaxSize().testTag("bot-editor-page")) {
        Column(Modifier.safeDrawingPadding().imePadding()) {
            Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = back, modifier = Modifier.testTag("bot-editor-back")) {
                    if (page.isEmpty()) Icon(Icons.Filled.Close, "Cancel") else Text("‹", style = MaterialTheme.typography.headlineMedium)
                }
                Text(page.ifEmpty { existing?.let { "Edit ${chat.botDisplayName(it)}" } ?: "New Bot" },
                    Modifier.weight(1f), style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (detailsLoading) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                if (page.isEmpty()) Button(
                    enabled = !saving && !detailsLoading && (existing != null || slug.isNotEmpty()),
                    onClick = { scope.launch { submit(confirmModel = false) } },
                    modifier = Modifier.testTag("bot-editor-save"),
                ) { Text(if (existing == null) "Create" else "Save") }
            }
            errorMessage?.let { Text(it, Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.error) }
            val mainScroll = rememberScrollState()
            val subScroll = rememberScrollState()
            Column(Modifier.fillMaxWidth().weight(1f).verticalScroll(if (page.isEmpty()) mainScroll else subScroll)
                .padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                when (page) {
                    "Instructions" -> OutlinedTextField(
                        value = form.soul, onValueChange = { form = form.copy(soul = it) },
                        label = { Text("SOUL.md") }, minLines = 15,
                        modifier = Modifier.fillMaxWidth().testTag("bot-editor-soul"),
                    )
                    "Capabilities" -> {
                        // Capability Picks (Toolsets, Skills, MCP)
                        BotCapabilityPicksSection(
                            picks = form.capabilities,
                            loading = detailsLoading,
                            onChange = { form = form.copy(capabilities = it) },
                        )

                        // Per-bot Skills Hub & MCP Setup when editing an existing bot
                        if (existing != null) {
                            BotSkillsHubSection(
                                bot = existing,
                                chat = chat,
                                onInstalled = {
                                    scope.launch { reloadCapabilities(existing.gatewayId, existing.name) }
                                },
                            )
                            BotMcpSetupSection(
                                bot = existing,
                                chat = chat,
                                onConfigured = {
                                    scope.launch { reloadCapabilities(existing.gatewayId, existing.name) }
                                },
                            )
                        }

                    }
                    else -> {
                        val gateway = gateways.firstOrNull { it.id == form.gatewayId }?.name ?: form.gatewayId
                        Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                            BotMark(previewBot, 112.dp)
                            Text(form.name.ifBlank { existing?.let { chat.botDisplayName(it) } ?: "New Bot" }, style = MaterialTheme.typography.titleLarge)
                            Text(form.description.ifBlank { "New bot on $gateway" }, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        val name = previewBot.profile.name
                        val shape = form.shape ?: if (name == "default") "circle" else BotRules.defaultShape(name)
                        val auto = remember(name) { botAutoColor(name) }
                        val colour = if (name == "default" && form.color == null) "Hermes" else
                            BotMarkPaths.PRESETS.firstOrNull { it.a.equals(form.color ?: auto, ignoreCase = true) }?.name ?: "Auto"
                        val availableShapes = remember { botAvatarShapes() }
                        EditorPick("Shape", shape.replaceFirstChar { it.uppercase() }, form.shape == null) {
                            for (pick in listOf<String?>(null) + availableShapes) {
                                key(pick ?: "auto") {
                                    val selected = form.shape == pick
                                    val tile = RoundedCornerShape(12.dp)
                                    Box(Modifier.size(48.dp).clip(tile)
                                        .background(if (selected) MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.45f) else Color.Transparent, tile)
                                        .border(2.dp, if (selected) MaterialTheme.colorScheme.primary else Color.Transparent, tile)
                                        .selectable(selected = selected, role = Role.RadioButton) { form = form.copy(shape = pick) }
                                        .semantics { contentDescription = pick ?: "Auto shape" }
                                        .testTag("bot-shape-${pick ?: "auto"}"), contentAlignment = Alignment.Center) {
                                        if (pick == null) Text("Auto", style = MaterialTheme.typography.labelSmall)
                                        else BotMark(
                                            previewBot.copy(
                                                profile = previewBot.profile.copy(
                                                    botMeta = previewBot.profile.botMeta?.copy(
                                                        shape = pick,
                                                        custom = true,
                                                    ),
                                                ),
                                            ),
                                            34.dp,
                                        )
                                    }
                                }
                            }
                        }
                        EditorPick("Colour", colour, form.color == null) {
                            for (pick in listOf(null) + BotMarkPaths.PRESETS) {
                                key(pick?.id ?: "auto") {
                                    val selected = form.color == pick?.a
                                    Box(Modifier.size(44.dp).clip(CircleShape)
                                        .border(2.dp, if (selected) MaterialTheme.colorScheme.primary else Color.Transparent, CircleShape)
                                        .selectable(selected = selected, role = Role.RadioButton) { form = form.copy(color = pick?.a) }
                                        .semantics { contentDescription = pick?.name ?: "Auto colour" }
                                        .testTag("bot-colour-${pick?.id ?: "auto"}"), contentAlignment = Alignment.Center) {
                                        if (pick == null) Text("Auto", style = MaterialTheme.typography.labelSmall)
                                        else {
                                            val swatchColor = remember(pick.a) {
                                                runCatching { Color(android.graphics.Color.parseColor(pick.a)) }.getOrDefault(Color.Transparent)
                                            }
                                            Box(Modifier.size(30.dp).background(swatchColor, CircleShape))
                                        }
                                    }
                                }
                            }
                        }
                        OutlinedTextField(
                            value = form.name,
                            onValueChange = { form = form.copy(name = it) },
                            readOnly = existing?.isDefault == true,
                            label = { Text("Name") },
                            singleLine = true,
                            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words),
                            trailingIcon = { if (existing?.isDefault == true) Icon(Icons.Filled.Lock, "Profile name is fixed") },
                            modifier = Modifier.fillMaxWidth().testTag("bot-editor-name"),
                        )
                        if (slug.isNotEmpty()) Text("Profile: $slug · mention as @$slug", style = MaterialTheme.typography.bodySmall)
                        OutlinedTextField(form.description, { form = form.copy(description = it) },
                            label = { Text("Description (optional)") }, modifier = Modifier.fillMaxWidth().testTag("bot-editor-description"))
                        if (existing == null && gateways.size > 1) {
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                for (gw in gateways) FilterChip(selected = form.gatewayId == gw.id, onClick = {
                                    if (form.gatewayId != gw.id) form = form.copy(gatewayId = gw.id, model = "", provider = "", capabilities = null)
                                }, label = { Text(gw.name) })
                            }
                        }
                        Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surfaceContainer) {
                            Column {
                                EditorLink("Instructions", "SOUL.md") { page = "Instructions" }
                                HorizontalDivider()
                                val counts = form.capabilities?.let { p ->
                                    "${p.skills.count { it.enabled }} skills · ${p.visibleToolsets.count { it.enabled }} tools · ${p.mcp.count { it.enabled }} MCP"
                                }
                                EditorLink("Capabilities", counts.orEmpty()) { page = "Capabilities" }
                                HorizontalDivider()
                                Box {
                                    EditorLink("Model", form.model.ifEmpty { "Gateway default" }) { menu = true }
                                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                                        // profiles.configure cannot clear a bot's model, so an edited bot that
                                        // has one cannot go back to the gateway's default here.
                                        DropdownMenuItem(enabled = existing == null || original.model.isEmpty(),
                                            text = { Text((if (form.model.isEmpty()) "✓ " else "") + "Gateway default" +
                                            (options?.model?.let { " ($it)" } ?: "")) }, onClick = {
                                            form = form.copy(model = "", provider = "")
                                            menu = false
                                        })
                                        for ((provider, models) in choices) {
                                            Text(provider.name, Modifier.padding(12.dp), style = MaterialTheme.typography.labelMedium)
                                            for (model in models) {
                                                val checked = form.model == model && (form.provider.isEmpty() || form.provider == provider.slug)
                                                DropdownMenuItem(text = { Text(if (checked) "✓ $model" else model) }, onClick = {
                                                    form = form.copy(model = model, provider = provider.slug)
                                                    menu = false
                                                })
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
}

@Composable
private fun EditorPick(label: String, value: String, auto: Boolean, content: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        Text(label, style = MaterialTheme.typography.titleSmall)
        Text((if (auto) "Auto · " else "") + value, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) { content() }
}

@Composable
private fun EditorLink(label: String, value: String, action: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(onClick = action).padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(label, style = MaterialTheme.typography.titleSmall)
        Spacer(Modifier.width(10.dp))
        Text(value, Modifier.weight(1f), color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
        Text(if (label == "Model") "⌄" else "›")
    }
}

@Composable
private fun BotCapabilityPicksSection(
    picks: BotCapabilityPicks?,
    loading: Boolean,
    onChange: (BotCapabilityPicks) -> Unit,
) {
    var selectedKind by remember { mutableStateOf(BotCapabilityKind.TOOLSETS) }
    var filter by remember { mutableStateOf("") }

    Column(
        modifier = Modifier.fillMaxWidth().testTag("bot-capability-picks"),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Capabilities", style = MaterialTheme.typography.titleSmall)
            if (picks != null) {
                val tabs = listOf(
                    Triple(BotCapabilityKind.TOOLSETS, "Tools", picks.visibleToolsets),
                    Triple(BotCapabilityKind.SKILLS, "Skills", picks.skills),
                    Triple(BotCapabilityKind.MCP, "MCP", picks.mcp),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    for ((kind, label, list) in tabs) {
                        val onCount = list.count { it.enabled }
                        FilterChip(
                            selected = selectedKind == kind,
                            onClick = { selectedKind = kind },
                            label = { Text("$label ($onCount/${list.size})") },
                        )
                    }
                }
            }
        }

        if (loading && picks == null) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                Text("Loading capabilities…", style = MaterialTheme.typography.bodySmall)
            }
        } else if (picks != null) {
            val allItems: List<CapabilityPick> = when (selectedKind) {
                BotCapabilityKind.TOOLSETS -> picks.visibleToolsets
                BotCapabilityKind.SKILLS -> picks.skills
                BotCapabilityKind.MCP -> picks.mcp
            }
            if (allItems.size > 6) {
                OutlinedTextField(
                    value = filter,
                    onValueChange = { filter = it },
                    placeholder = { Text("Filter capabilities") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            val visibleItems = remember(allItems, filter) {
                val q = filter.trim().lowercase()
                if (q.isEmpty()) {
                    allItems
                } else {
                    allItems.filter {
                        it.name.lowercase().contains(q) || it.label.lowercase().contains(q)
                    }
                }
            }
            if (visibleItems.isEmpty()) {
                Text(
                    text = "None listed.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (item in visibleItems) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable {
                                    onChange(picks.withSet(selectedKind, item.name, !item.enabled))
                                }
                                .padding(vertical = 2.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Checkbox(
                                checked = item.enabled,
                                onCheckedChange = { next ->
                                    onChange(picks.withSet(selectedKind, item.name, next))
                                },
                            )
                            Column(Modifier.weight(1f)) {
                                Text(
                                    text = item.label.ifEmpty { item.name },
                                    style = MaterialTheme.typography.bodyMedium,
                                )
                                if (item.label.isNotEmpty() && item.label != item.name) {
                                    Text(
                                        text = item.name,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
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
private fun BotSkillsHubSection(
    bot: RosterBot,
    chat: ChatController,
    onInstalled: () -> Unit,
) {
    var query by remember(bot.id) { mutableStateOf("") }
    var hits by remember(bot.id) { mutableStateOf<List<SkillHubHit>>(emptyList()) }
    var searching by remember(bot.id) { mutableStateOf(false) }
    var installing by remember(bot.id) { mutableStateOf<String?>(null) }
    var message by remember(bot.id) { mutableStateOf<String?>(null) }
    var isError by remember(bot.id) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    Column(
        modifier = Modifier.fillMaxWidth().testTag("bot-skills-hub"),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text("Install Skill from Hub", style = MaterialTheme.typography.titleSmall)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = query,
                onValueChange = { query = it },
                placeholder = { Text("Search Skills Hub…") },
                singleLine = true,
                modifier = Modifier.weight(1f).testTag("bot-hub-search-field"),
            )
            OutlinedButton(
                enabled = query.isNotBlank() && !searching,
                onClick = {
                    searching = true
                    scope.launch {
                        hits = chat.botHubSearch(bot.gatewayId, query)
                        searching = false
                    }
                },
            ) {
                Text("Search")
            }
        }
        for (hit in hits.take(6)) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(hit.name, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                    if (hit.description.isNotBlank()) {
                        Text(
                            text = hit.description,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                if (installing == hit.name) {
                    CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                } else {
                    TextButton(
                        enabled = installing == null,
                        onClick = {
                            installing = hit.name
                            message = null
                            scope.launch {
                                val res = chat.botHubInstall(bot, hit.name)
                                installing = null
                                res.fold(
                                    onSuccess = { text ->
                                        isError = false
                                        message = "Installed $text."
                                        onInstalled()
                                    },
                                    onFailure = { err ->
                                        isError = true
                                        message = err.message ?: "Install failed."
                                    },
                                )
                            }
                        },
                    ) {
                        Text("Install")
                    }
                }
            }
        }
        message?.let { msg ->
            Text(
                text = msg,
                style = MaterialTheme.typography.bodySmall,
                color = if (isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun BotMcpSetupSection(
    bot: RosterBot,
    chat: ChatController,
    onConfigured: () -> Unit,
) {
    var catalog by remember(bot.id) { mutableStateOf<List<McpCatalogEntry>>(emptyList()) }
    var activeEntry by remember(bot.id) { mutableStateOf<McpCatalogEntry?>(null) }
    val keys = remember(bot.id) { mutableStateMapOf<String, String>() }
    var busy by remember(bot.id) { mutableStateOf(false) }
    var status by remember(bot.id) { mutableStateOf<Pair<Boolean, String>?>(null) }
    val scope = rememberCoroutineScope()

    LaunchedEffect(bot.id) {
        catalog = chat.botMcpCatalog(bot)
    }

    if (catalog.isEmpty() && status == null) return

    Column(
        modifier = Modifier.fillMaxWidth().testTag("bot-mcp-setup"),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text("Add MCP Server from Catalog", style = MaterialTheme.typography.titleSmall)
        for (entry in catalog) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(MaterialTheme.colorScheme.surfaceContainerLow, MaterialTheme.shapes.small)
                    .padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(entry.name, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                        Text(
                            text = entry.description,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (activeEntry?.name != entry.name) {
                        OutlinedButton(
                            enabled = !busy,
                            onClick = {
                                if (entry.requires.isEmpty()) {
                                    busy = true
                                    scope.launch {
                                        val res = chat.setUpBotMcp(bot, entry, emptyMap())
                                        busy = false
                                        status = res
                                        if (res.first) onConfigured()
                                    }
                                } else {
                                    keys.clear()
                                    activeEntry = entry
                                }
                            },
                        ) {
                            Text(if (entry.requires.isEmpty()) "Add" else "Set Up…")
                        }
                    }
                }
                if (activeEntry?.name == entry.name) {
                    for (envVar in entry.requires) {
                        NoPersonalizedLearning {
                            OutlinedTextField(
                                value = keys[envVar].orEmpty(),
                                onValueChange = { keys[envVar] = it },
                                label = { Text(envVar) },
                                singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                keyboardOptions = KeyboardOptions(
                                    keyboardType = KeyboardType.Password,
                                    autoCorrectEnabled = false,
                                ),
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(
                            enabled = !busy,
                            onClick = {
                                busy = true
                                scope.launch {
                                    val res = chat.setUpBotMcp(bot, entry, keys.toMap())
                                    busy = false
                                    status = res
                                    if (res.first) {
                                        activeEntry = null
                                        keys.clear()
                                        onConfigured()
                                    }
                                }
                            },
                        ) {
                            Text("Connect & Test")
                        }
                        TextButton(
                            enabled = !busy,
                            onClick = {
                                activeEntry = null
                                keys.clear()
                            },
                        ) {
                            Text("Cancel")
                        }
                        if (busy) {
                            CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                        }
                    }
                }
            }
        }
        status?.let { (ok, msg) ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(
                    imageVector = if (ok) Icons.Filled.Check else Icons.Filled.Warning,
                    contentDescription = null,
                    tint = if (ok) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.error,
                    modifier = Modifier.size(16.dp),
                )
                Text(
                    text = msg,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (ok) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.error,
                )
            }
        }
    }
}

// MARK: - Routines Rail Pane (`BotsViews.swift:586-682`)

@Composable
internal fun RoutinesPaneContent(
    chat: ChatController,
    modifier: Modifier = Modifier,
) {
    val botsState by chat.bots.collectAsStateWithLifecycle()
    val railPrefs by chat.rail.railPreferences.collectAsStateWithLifecycle()
    val selectedSession by chat.selected.collectAsStateWithLifecycle()
    val owner = remember(botsState, railPrefs.selectedBot, railPrefs.sidebarMode, selectedSession) {
        chat.routinesOwner ?: chat.selectedBot
    }

    if (owner == null) {
        Box(modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text("No Bot Selected", style = MaterialTheme.typography.titleMedium)
                Spacer(Modifier.height(4.dp))
                Text(
                    text = "Select a bot to inspect its routines.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        return
    }

    val state = botsState.routines[owner.id]

    LaunchedEffect(owner.id) {
        if (state == null) {
            chat.launchLoadRoutines(owner)
        }
    }

    Column(modifier.fillMaxSize().testTag("routines-pane")) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                BotAvatarView(
                    bot = owner,
                    size = 20.dp,
                )
                Text(
                    text = chat.botDisplayName(owner),
                    style = MaterialTheme.typography.titleSmall,
                )
            }
            IconButton(onClick = { chat.launchLoadRoutines(owner) }) {
                Icon(Icons.Filled.Refresh, contentDescription = "Refresh routines")
            }
        }
        HorizontalDivider()

        when (state) {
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
                    Text(state.message, color = MaterialTheme.colorScheme.error)
                    Spacer(Modifier.height(8.dp))
                    Button(onClick = { chat.launchLoadRoutines(owner) }) {
                        Text("Retry")
                    }
                }
            }
            is LoadState.Loaded -> {
                val jobs = state.value
                val ownerTitle = chat.botDisplayName(owner)
                if (jobs.isEmpty()) {
                    Column(
                        modifier = Modifier.fillMaxSize().padding(24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Text(
                            text = "No routines for $ownerTitle",
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = "Ask $ownerTitle in Bot Chat to schedule a recurring routine.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                    }
                } else {
                    val hasLegacy = jobs.any { routineIsLegacyDelegated(it) }
                    LazyColumn(
                        modifier = Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(12.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (hasLegacy) {
                            item(key = "routines-legacy-banner") {
                                Surface(
                                    color = MaterialTheme.colorScheme.secondaryContainer,
                                    shape = MaterialTheme.shapes.small,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Row(
                                        modifier = Modifier.padding(10.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    ) {
                                        Icon(Icons.Filled.Warning, contentDescription = null)
                                        Text(
                                            text = "One or more routines were created with an older schedule format. Recreate them in Bot Chat if they stop running under this bot.",
                                            style = MaterialTheme.typography.bodySmall,
                                        )
                                    }
                                }
                            }
                        }
                        items(jobs, key = { it.jobId }) { job ->
                            RoutineRowView(
                                bot = owner,
                                job = job,
                                isBusy = job.jobId in botsState.routinesBusy,
                                chat = chat,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun RoutineRowView(
    bot: RosterBot,
    job: RoutineJob,
    isBusy: Boolean,
    chat: ChatController,
) {
    val active = BotRules.routineActive(job)
    val issue = remember(job) { BotRules.routineIssue(job) }
    val title = remember(job) { routineTitle(job) }
    var showDetail by remember { mutableStateOf(false) }

    if (showDetail) {
        AngelosAlertDialog(
            onDismissRequest = { showDetail = false },
            title = { Text(title) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        text = job.schedule,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (job.promptPreview.isNotBlank()) {
                        Text(
                            text = job.promptPreview,
                            style = MaterialTheme.typography.bodySmall,
                            fontFamily = FontFamily.Monospace,
                        )
                    }
                    if (!job.lastStatus.isNullOrBlank()) {
                        Text(
                            text = "Last status: ${job.lastStatus}",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    issue?.let {
                        Text(
                            text = it,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { showDetail = false }) {
                    Text("Close")
                }
            },
        )
    }

    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        shape = MaterialTheme.shapes.small,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Column(Modifier.weight(1f)) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                val scheduleText = listOfNotNull(
                    job.schedule.takeIf { it.isNotEmpty() },
                    job.nextRunAt?.let { "next $it" },
                ).joinToString(" · ")
                if (scheduleText.isNotEmpty()) {
                    Text(
                        text = scheduleText,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            if (job.promptPreview.isNotBlank() || issue != null) {
                IconButton(onClick = { showDetail = true }) {
                    Icon(Icons.Filled.Info, contentDescription = "Routine details")
                }
            }
            Switch(
                checked = active,
                enabled = !isBusy,
                onCheckedChange = { next ->
                    chat.launchRoutineAction(
                        scope = bot.scope,
                        jobId = job.jobId,
                        action = if (next) RoutineAction.RESUME else RoutineAction.PAUSE,
                    )
                },
            )
            IconButton(
                enabled = !isBusy,
                onClick = { chat.requestDeleteRoutine(bot, job) },
            ) {
                Icon(
                    imageVector = Icons.Filled.Delete,
                    contentDescription = "Delete routine",
                    tint = MaterialTheme.colorScheme.error,
                )
            }
        }
    }
}
