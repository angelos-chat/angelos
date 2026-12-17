package tech.route.angelos.android.ui

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.DateRange
import androidx.compose.material.icons.filled.Email
import androidx.compose.material.icons.filled.Face
import androidx.compose.material.icons.filled.Info
import androidx.compose.ui.res.painterResource
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.BotRowStatus
import tech.route.angelos.android.core.ChatRowMark
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.ShareBotDestination
import tech.route.angelos.android.core.ShareChatDestination
import tech.route.angelos.android.core.ShareItemKind
import tech.route.angelos.android.core.SharePayload
import tech.route.angelos.android.core.SharePreviewItem
import tech.route.angelos.android.core.ShareProjectDestination
import tech.route.angelos.android.core.chatRowMark
import tech.route.angelos.android.core.shareAllProjects
import tech.route.angelos.android.core.shareDestinationsWithProjects
import tech.route.angelos.android.core.shareProjectChats
import tech.route.angelos.android.core.shareProjectTagText
import tech.route.angelos.android.designsystem.AngelosTheme

private const val SHARE_PICKER_MAX_RECENT = 30u
private const val SHARE_PICKER_MAX_PROJECTS = 3u

private sealed interface SharePickerPage {
    data object Root : SharePickerPage
    data object AllProjects : SharePickerPage
    data class Project(val project: ShareProjectDestination) : SharePickerPage
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SharePickerSheet(
    gatewayName: String?,
    payload: SharePayload,
    sessions: List<SessionSummary>,
    bots: List<RosterBot>,
    projects: List<ProjectNode> = emptyList(),
    onSelectChat: (ShareChatDestination) -> Unit,
    onSelectBot: (ShareBotDestination) -> Unit,
    onSelectNewChat: (profile: String?) -> Unit,
    onSelectNewChatInProject: (profile: String?, project: ShareProjectDestination) -> Unit = { profile, _ -> onSelectNewChat(profile) },
    onOpenToPair: () -> Unit,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = AngelosTheme.colors.surface,
    ) {
        SharePickerContent(
            gatewayName = gatewayName,
            payload = payload,
            sessions = sessions,
            bots = bots,
            projects = projects,
            onSelectChat = onSelectChat,
            onSelectBot = onSelectBot,
            onSelectNewChat = onSelectNewChat,
            onSelectNewChatInProject = onSelectNewChatInProject,
            onOpenToPair = onOpenToPair,
            onDismiss = onDismiss,
        )
    }
}

@Composable
internal fun SharePickerContent(
    gatewayName: String?,
    payload: SharePayload,
    sessions: List<SessionSummary>,
    bots: List<RosterBot>,
    projects: List<ProjectNode> = emptyList(),
    onSelectChat: (ShareChatDestination) -> Unit,
    onSelectBot: (ShareBotDestination) -> Unit,
    onSelectNewChat: (profile: String?) -> Unit,
    onSelectNewChatInProject: (profile: String?, project: ShareProjectDestination) -> Unit = { profile, _ -> onSelectNewChat(profile) },
    onOpenToPair: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = AngelosTheme.colors
    var query by remember { mutableStateOf("") }
    var projectQuery by remember { mutableStateOf("") }
    var allProjectsQuery by remember { mutableStateOf("") }
    var chooseBotExpanded by remember { mutableStateOf(false) }
    var page by remember { mutableStateOf<SharePickerPage>(SharePickerPage.Root) }

    val botByProfile = remember(bots) {
        bots.associateBy { it.profile.name.lowercase() }
    }
    val sessionById = remember(sessions) {
        sessions.associateBy { it.sessionId }
    }
    val projectNodeById = remember(projects) {
        projects.associateBy { it.id }
    }
    val defaultBot = remember(bots) {
        bots.firstOrNull { it.profile.isDefault || it.profile.name.equals("default", ignoreCase = true) }
            ?: syntheticDefaultBot()
    }
    val destinations = remember(sessions, bots, projects, query) {
        shareDestinationsWithProjects(sessions, bots, projects, query, SHARE_PICKER_MAX_RECENT, SHARE_PICKER_MAX_PROJECTS)
    }
    val allBots = remember(sessions, bots, projects) {
        shareDestinationsWithProjects(sessions, bots, projects, "", SHARE_PICKER_MAX_RECENT, SHARE_PICKER_MAX_PROJECTS).bots
    }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(bottom = 12.dp)
            .testTag("share-picker-root"),
    ) {
        // Header: default face + "Add to Angelos" + gateway pill (label only) + close
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(30.dp)
                    .clip(RoundedCornerShape(9.dp))
                    .background(colors.surfaceAlt),
                contentAlignment = Alignment.Center,
            ) {
                BotMark(bot = defaultBot, size = 22.dp)
            }
            Text(
                text = stringResource(R.string.share_picker_title),
                style = MaterialTheme.typography.titleMedium,
                color = colors.text,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (gatewayName != null) {
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = colors.surfaceAlt,
                    modifier = Modifier.testTag("share-picker-gateway-pill"),
                ) {
                    Text(
                        text = gatewayName,
                        style = MaterialTheme.typography.labelMedium,
                        color = colors.muted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    )
                }
            }
            IconButton(
                onClick = onDismiss,
                modifier = Modifier.testTag("share-picker-close"),
            ) {
                Icon(
                    imageVector = Icons.Default.Close,
                    contentDescription = stringResource(R.string.share_picker_close),
                    tint = colors.muted,
                )
            }
        }

        if (gatewayName == null) {
            // Not paired / no active gateway empty state
            val isLinkOnly = payload.previewItems.isNotEmpty() &&
                payload.previewItems.all { it.kind == ShareItemKind.LINK }
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 28.dp, vertical = 24.dp)
                    .testTag("share-picker-empty"),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(56.dp)
                        .clip(CircleShape)
                        .background(colors.surfaceAlt),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = Icons.Default.Warning,
                        contentDescription = null,
                        tint = colors.muted,
                        modifier = Modifier.size(24.dp),
                    )
                }
                Text(
                    text = stringResource(R.string.share_picker_empty_title),
                    style = MaterialTheme.typography.titleMedium,
                    color = colors.text,
                    fontWeight = FontWeight.SemiBold,
                    textAlign = TextAlign.Center,
                )
                Text(
                    text = stringResource(
                        if (isLinkOnly) R.string.share_picker_empty_body_link
                        else R.string.share_picker_empty_body_file,
                    ),
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.muted,
                    textAlign = TextAlign.Center,
                )
                Spacer(Modifier.height(4.dp))
                Button(
                    onClick = onOpenToPair,
                    modifier = Modifier.testTag("share-picker-pair-button"),
                ) {
                    Text(stringResource(R.string.share_picker_open_to_pair))
                }
            }
            return
        }

        // Compact preview of shared items
        SharePreviewCard(
            payload = payload,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 6.dp),
        )

        // Error banner when one or more items exceed the 25 MB limit
        payload.errorBanner?.let { banner ->
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 4.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.danger.copy(alpha = 0.14f))
                    .padding(horizontal = 12.dp, vertical = 9.dp)
                    .testTag("share-picker-error-banner"),
                verticalAlignment = Alignment.Top,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Warning,
                    contentDescription = null,
                    tint = colors.danger,
                    modifier = Modifier.size(16.dp),
                )
                Text(
                    text = banner,
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.danger,
                )
            }
        }

        // If nothing sendable remains, stop here (no destination taps).
        if (!payload.hasSendableContent) {
            Spacer(Modifier.height(12.dp))
            return
        }

        when (val currentPage = page) {
            is SharePickerPage.AllProjects -> {
                val allProjects = remember(projects, allProjectsQuery) {
                    shareAllProjects(projects, allProjectsQuery)
                }
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp, vertical = 4.dp)
                        .testTag("share-picker-all-projects-header"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    IconButton(
                        onClick = { allProjectsQuery = ""; page = SharePickerPage.Root },
                        modifier = Modifier.testTag("share-picker-back"),
                    ) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back", tint = colors.text)
                    }
                    Icon(painter = painterResource(R.drawable.ic_sidebar_folder), contentDescription = null, tint = colors.muted, modifier = Modifier.size(18.dp))
                    Text(
                        text = "All projects",
                        style = MaterialTheme.typography.titleSmall,
                        color = colors.text,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
                OutlinedTextField(
                    value = allProjectsQuery,
                    onValueChange = { allProjectsQuery = it },
                    placeholder = { Text("Filter projects") },
                    leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, tint = colors.muted) },
                    singleLine = true,
                    shape = RoundedCornerShape(22.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 4.dp)
                        .testTag("share-picker-all-projects-search"),
                )
                LazyColumn(
                    modifier = Modifier.fillMaxWidth().heightIn(max = 380.dp).testTag("share-picker-all-projects-list"),
                    contentPadding = PaddingValues(vertical = 4.dp),
                ) {
                    items(allProjects, key = { "allproj:${it.projectId}" }) { proj ->
                        ShareProjectRow(
                            project = proj,
                            onClick = { projectQuery = ""; page = SharePickerPage.Project(proj) },
                        )
                    }
                }
                return
            }

            is SharePickerPage.Project -> {
                val proj = currentPage.project
                val projNode = projectNodeById[proj.projectId]
                val projectChats = remember(projNode, sessions, bots, projectQuery) {
                    if (projNode != null) shareProjectChats(projNode, sessions, bots, projectQuery) else emptyList()
                }
                var projChooseBotExpanded by remember(proj.projectId) { mutableStateOf(false) }
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp, vertical = 4.dp)
                        .testTag("share-picker-project-header"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    IconButton(
                        onClick = { projectQuery = ""; page = SharePickerPage.Root },
                        modifier = Modifier.testTag("share-picker-project-back"),
                    ) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back", tint = colors.text)
                    }
                    Icon(painter = painterResource(R.drawable.ic_sidebar_folder), contentDescription = null, tint = colors.muted, modifier = Modifier.size(18.dp))
                    Text(
                        text = proj.name,
                        style = MaterialTheme.typography.titleSmall,
                        color = colors.text,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                OutlinedTextField(
                    value = projectQuery,
                    onValueChange = { projectQuery = it },
                    placeholder = { Text("Search in ${proj.name}") },
                    leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, tint = colors.muted) },
                    singleLine = true,
                    shape = RoundedCornerShape(22.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 4.dp)
                        .testTag("share-picker-project-search"),
                )
                LazyColumn(
                    modifier = Modifier.fillMaxWidth().heightIn(max = 380.dp).testTag("share-picker-project-list"),
                    contentPadding = PaddingValues(vertical = 4.dp),
                ) {
                    item(key = "share-new-chat-in-project") {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { onSelectNewChatInProject(null, proj) }
                                .padding(horizontal = 16.dp, vertical = 8.dp)
                                .testTag("share-picker-new-chat-in-project"),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Box(
                                modifier = Modifier.size(34.dp).clip(CircleShape).background(colors.surfaceAlt),
                                contentAlignment = Alignment.Center,
                            ) {
                                Icon(Icons.Default.Add, contentDescription = null, tint = colors.text, modifier = Modifier.size(18.dp))
                            }
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "New chat in ${proj.name}",
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = colors.text,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = stringResource(R.string.share_picker_with_bot, "Hermes"),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.muted,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            if (allBots.size > 1) {
                                Box {
                                    Surface(
                                        shape = RoundedCornerShape(999.dp),
                                        color = colors.surfaceAlt,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(999.dp))
                                            .clickable { projChooseBotExpanded = true }
                                            .testTag("share-picker-project-choose-bot"),
                                    ) {
                                        Row(
                                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                                        ) {
                                            Icon(Icons.Default.Face, contentDescription = null, tint = colors.muted, modifier = Modifier.size(14.dp))
                                            Text(stringResource(R.string.share_picker_choose_bot), style = MaterialTheme.typography.labelMedium, color = colors.text)
                                            Icon(Icons.Default.KeyboardArrowDown, contentDescription = null, tint = colors.muted, modifier = Modifier.size(14.dp))
                                        }
                                    }
                                    DropdownMenu(
                                        expanded = projChooseBotExpanded,
                                        onDismissRequest = { projChooseBotExpanded = false },
                                    ) {
                                        allBots.forEach { botDest ->
                                            DropdownMenuItem(
                                                text = { Text(botDest.label) },
                                                onClick = {
                                                    projChooseBotExpanded = false
                                                    onSelectNewChatInProject(botDest.profile, proj)
                                                },
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if (projectChats.isEmpty()) {
                        item(key = "share-project-empty") {
                            Text(
                                text = "No chats in ${proj.name} yet.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = colors.muted,
                                modifier = Modifier.padding(horizontal = 16.dp, vertical = 14.dp).testTag("share-picker-project-empty"),
                            )
                        }
                    } else {
                        items(projectChats, key = { "pchat:${it.sessionId}" }) { chat ->
                            ShareChatRow(
                                chat = chat,
                                source = sessionById[chat.sessionId]?.source,
                                bot = botByProfile[chat.profile.lowercase()] ?: defaultBot,
                                showProjectTag = false,
                                onClick = { onSelectChat(chat) },
                            )
                        }
                    }
                }
                return
            }

            SharePickerPage.Root -> Unit
        }

        // Search field
        OutlinedTextField(
            value = query,
            onValueChange = { query = it },
            placeholder = {
                Text(
                    text = stringResource(R.string.share_picker_search_placeholder),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            leadingIcon = {
                Icon(Icons.Default.Search, contentDescription = null, tint = colors.muted)
            },
            trailingIcon = if (query.isNotEmpty()) {
                {
                    IconButton(onClick = { query = "" }) {
                        Icon(
                            Icons.Default.Close,
                            contentDescription = stringResource(R.string.chat_clear_search),
                            tint = colors.muted,
                        )
                    }
                }
            } else {
                null
            },
            singleLine = true,
            shape = RoundedCornerShape(22.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 4.dp)
                .testTag("share-picker-search"),
        )

        // Destination list (Variant A)
        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 420.dp)
                .testTag("share-picker-list"),
            contentPadding = PaddingValues(vertical = 4.dp),
        ) {
            if (!destinations.isSearch) {
                // New chat row: Hermes + "Choose bot ▾"
                item(key = "share-new-chat") {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable { onSelectNewChat(null) }
                            .padding(horizontal = 16.dp, vertical = 8.dp)
                            .testTag("share-picker-new-chat"),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(34.dp)
                                .clip(CircleShape)
                                .background(colors.surfaceAlt)
                                .testTag("share-picker-new-chat-icon"),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Default.Add,
                                contentDescription = null,
                                tint = colors.text,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = stringResource(R.string.share_picker_new_chat),
                                style = MaterialTheme.typography.bodyLarge,
                                color = colors.text,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = stringResource(R.string.share_picker_with_bot, "Hermes"),
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.muted,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (destinations.bots.size > 1) {
                            Box {
                                Surface(
                                    shape = RoundedCornerShape(999.dp),
                                    color = colors.surfaceAlt,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(999.dp))
                                        .clickable { chooseBotExpanded = true }
                                        .testTag("share-picker-choose-bot"),
                                ) {
                                    Row(
                                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                                    ) {
                                        Icon(
                                            imageVector = Icons.Default.Face,
                                            contentDescription = null,
                                            tint = colors.muted,
                                            modifier = Modifier.size(14.dp),
                                        )
                                        Text(
                                            text = stringResource(R.string.share_picker_choose_bot),
                                            style = MaterialTheme.typography.labelMedium,
                                            color = colors.text,
                                        )
                                        Icon(
                                            imageVector = Icons.Default.KeyboardArrowDown,
                                            contentDescription = null,
                                            tint = colors.muted,
                                            modifier = Modifier.size(14.dp),
                                        )
                                    }
                                }
                                DropdownMenu(
                                    expanded = chooseBotExpanded,
                                    onDismissRequest = { chooseBotExpanded = false },
                                ) {
                                    destinations.bots.forEach { botDest ->
                                        DropdownMenuItem(
                                            text = { Text(botDest.label) },
                                            onClick = {
                                                chooseBotExpanded = false
                                                onSelectNewChat(botDest.profile)
                                            },
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                // Recent chats section
                if (destinations.recent.isNotEmpty()) {
                    item(key = "share-sec-recent") {
                        ShareSectionHeader(
                            title = stringResource(R.string.share_picker_recent),
                            trailing = if (destinations.totalRecentCount > destinations.recent.size.toUInt()) {
                                "${destinations.totalRecentCount} chats"
                            } else {
                                null
                            },
                        )
                    }
                    items(destinations.recent, key = { "chat:${it.sessionId}" }) { chat ->
                        ShareChatRow(
                            chat = chat,
                            source = sessionById[chat.sessionId]?.source,
                            bot = botByProfile[chat.profile.lowercase()] ?: defaultBot,
                            onClick = { onSelectChat(chat) },
                        )
                    }
                }

                // Projects section (P1: up to 3 by last activity + "All projects")
                if (destinations.projects.isNotEmpty()) {
                    item(key = "share-sec-projects") {
                        ShareSectionHeader(title = "Projects")
                    }
                    items(destinations.projects, key = { "proj:${it.projectId}" }) { proj ->
                        ShareProjectRow(
                            project = proj,
                            onClick = { projectQuery = ""; page = SharePickerPage.Project(proj) },
                        )
                    }
                    if (destinations.hasMoreProjects) {
                        item(key = "share-all-projects") {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clickable { allProjectsQuery = ""; page = SharePickerPage.AllProjects }
                                    .padding(horizontal = 16.dp, vertical = 10.dp)
                                    .testTag("share-picker-all-projects"),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                Icon(painter = painterResource(R.drawable.ic_sidebar_folder), contentDescription = null, tint = colors.muted, modifier = Modifier.size(18.dp))
                                Text(
                                    text = "All projects",
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = colors.text,
                                    fontWeight = FontWeight.Medium,
                                    modifier = Modifier.weight(1f),
                                )
                                Text(
                                    text = destinations.totalProjectCount.toString(),
                                    style = MaterialTheme.typography.labelMedium,
                                    color = colors.muted,
                                )
                                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = colors.muted, modifier = Modifier.size(18.dp))
                            }
                        }
                    }
                }

                // Bots row of faces
                if (destinations.bots.isNotEmpty()) {
                    item(key = "share-sec-bots") {
                        ShareSectionHeader(title = stringResource(R.string.share_picker_bots))
                    }
                    item(key = "share-bots-row") {
                        LazyRow(
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.testTag("share-picker-bots-row"),
                        ) {
                            items(destinations.bots, key = { "bot:${it.profile}" }) { botDest ->
                                val bot = botByProfile[botDest.profile.lowercase()] ?: defaultBot
                                Column(
                                    modifier = Modifier
                                        .width(64.dp)
                                        .clip(RoundedCornerShape(14.dp))
                                        .clickable { onSelectBot(botDest) }
                                        .padding(vertical = 6.dp)
                                        .testTag("share-bot-${botDest.profile}"),
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    verticalArrangement = Arrangement.spacedBy(5.dp),
                                ) {
                                    BotMark(bot = bot, size = 44.dp)
                                    Text(
                                        text = botDest.label,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = colors.muted,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                        }
                    }
                }
            } else {
                // Search results: matching Projects, Bots, then Chats
                if (destinations.projects.isNotEmpty()) {
                    item(key = "share-search-projects") {
                        ShareSectionHeader(title = "Projects")
                    }
                    items(destinations.projects, key = { "sproj:${it.projectId}" }) { proj ->
                        ShareProjectRow(
                            project = proj,
                            onClick = { projectQuery = ""; page = SharePickerPage.Project(proj) },
                        )
                    }
                }
                if (destinations.bots.isNotEmpty()) {
                    item(key = "share-search-bots") {
                        ShareSectionHeader(title = stringResource(R.string.share_picker_bots))
                    }
                    items(destinations.bots, key = { "sbot:${it.profile}" }) { botDest ->
                        val bot = botByProfile[botDest.profile.lowercase()] ?: defaultBot
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { onSelectBot(botDest) }
                                .padding(horizontal = 16.dp, vertical = 8.dp)
                                .testTag("share-bot-${botDest.profile}"),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            BotMark(bot = bot, size = 34.dp)
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = botDest.label,
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = colors.text,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = "Bot Chat",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.muted,
                                )
                            }
                        }
                    }
                }
                if (destinations.recent.isNotEmpty()) {
                    item(key = "share-search-chats") {
                        ShareSectionHeader(
                            title = stringResource(R.string.share_picker_chats),
                            trailing = destinations.recent.size.toString(),
                        )
                    }
                    items(destinations.recent, key = { "schat:${it.sessionId}" }) { chat ->
                        ShareChatRow(
                            chat = chat,
                            source = sessionById[chat.sessionId]?.source,
                            bot = botByProfile[chat.profile.lowercase()] ?: defaultBot,
                            onClick = { onSelectChat(chat) },
                        )
                    }
                }
                if (destinations.projects.isEmpty() && destinations.bots.isEmpty() && destinations.recent.isEmpty()) {
                    item(key = "share-search-empty") {
                        Text(
                            text = stringResource(R.string.share_picker_no_matches),
                            style = MaterialTheme.typography.bodyMedium,
                            color = colors.muted,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 16.dp),
                        )
                    }
                }
            }
        }

        // Privacy reassurance footer
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp, vertical = 8.dp),
            verticalAlignment = Alignment.Top,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(
                imageVector = Icons.Default.Lock,
                contentDescription = null,
                tint = colors.muted,
                modifier = Modifier.size(14.dp),
            )
            Text(
                text = stringResource(R.string.share_picker_footer),
                style = MaterialTheme.typography.labelSmall,
                color = colors.muted,
            )
        }
    }
}

@Composable
private fun SharePreviewCard(
    payload: SharePayload,
    modifier: Modifier = Modifier,
) {
    val colors = AngelosTheme.colors
    val showIndividualRows = payload.rejectedCount > 0u || payload.previewItems.size == 1
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = colors.surfaceAlt,
        modifier = modifier.testTag("share-picker-preview"),
    ) {
        if (showIndividualRows) {
            Column(
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                payload.previewItems.forEach { item ->
                    SharePreviewRow(item)
                }
            }
        } else {
            Row(
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                val firstKind = payload.previewItems.firstOrNull()?.kind ?: ShareItemKind.OTHER_FILE
                ShareItemBadge(kind = firstKind, tooLarge = false)
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = payload.summaryTitle,
                        style = MaterialTheme.typography.bodyMedium,
                        color = colors.text,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (payload.summarySubtitle.isNotEmpty()) {
                        Text(
                            text = payload.summarySubtitle,
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.muted,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SharePreviewRow(item: SharePreviewItem) {
    val colors = AngelosTheme.colors
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .testTag("share-preview-item-${item.id}"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ShareItemBadge(kind = item.kind, tooLarge = item.tooLarge)
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = item.displayName,
                style = MaterialTheme.typography.bodyMedium,
                color = if (item.tooLarge) colors.muted else colors.text,
                fontWeight = FontWeight.Medium,
                textDecoration = if (item.tooLarge) TextDecoration.LineThrough else TextDecoration.None,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = item.rejectedReason ?: item.subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = if (item.tooLarge) colors.danger else colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun ShareItemBadge(kind: ShareItemKind, tooLarge: Boolean) {
    val colors = AngelosTheme.colors
    val icon = when (kind) {
        ShareItemKind.IMAGE -> Icons.Default.Share
        ShareItemKind.DOCUMENT -> Icons.Default.Info
        ShareItemKind.OTHER_FILE -> Icons.Default.Info
        ShareItemKind.LINK -> Icons.Default.Share
        ShareItemKind.TEXT -> Icons.Default.Info
    }
    Box(
        modifier = Modifier
            .size(40.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(if (tooLarge) colors.danger.copy(alpha = 0.12f) else colors.window),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = if (tooLarge) colors.danger else colors.muted,
            modifier = Modifier.size(20.dp),
        )
    }
}

@Composable
private fun ShareSectionHeader(title: String, trailing: String? = null) {
    val colors = AngelosTheme.colors
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.labelMedium,
            color = colors.muted,
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier.weight(1f),
        )
        if (trailing != null) {
            Text(
                text = trailing,
                style = MaterialTheme.typography.labelMedium,
                color = colors.muted,
            )
        }
    }
}

@Composable
private fun ShareProjectRow(
    project: ShareProjectDestination,
    onClick: () -> Unit,
) {
    val colors = AngelosTheme.colors
    val relativeTime = remember(project.lastActive) {
        project.lastActive?.let { seconds ->
            DateUtils.getRelativeTimeSpanString(
                seconds.toLong() * 1000L,
                System.currentTimeMillis(),
                DateUtils.MINUTE_IN_MILLIS,
                DateUtils.FORMAT_ABBREV_RELATIVE,
            ).toString()
        }
    }
    val subtitle = if (relativeTime != null) "${project.countLabel} · $relativeTime" else project.countLabel
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 9.dp)
            .testTag("share-project-${project.projectId}"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_sidebar_folder),
            contentDescription = null,
            tint = colors.muted,
            modifier = Modifier.size(20.dp),
        )
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(
                text = project.name,
                style = MaterialTheme.typography.bodyLarge,
                color = colors.text,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Icon(
            imageVector = Icons.AutoMirrored.Filled.KeyboardArrowRight,
            contentDescription = null,
            tint = colors.muted,
            modifier = Modifier.size(18.dp),
        )
    }
}

@Composable
private fun ShareChatRow(
    chat: ShareChatDestination,
    source: String?,
    bot: RosterBot,
    onClick: () -> Unit,
    showProjectTag: Boolean = true,
) {
    val colors = AngelosTheme.colors
    val status = BotRowStatus(working = chat.running)
    val mark = chatRowMark(chat.profile, source, status, false)
    val relativeTime = remember(chat.updatedAt) {
        chat.updatedAt?.let { seconds ->
            DateUtils.getRelativeTimeSpanString(
                seconds.toLong() * 1000L,
                System.currentTimeMillis(),
                DateUtils.MINUTE_IN_MILLIS,
                DateUtils.FORMAT_ABBREV_RELATIVE,
            ).toString()
        }
    }
    val subtitle = if (relativeTime != null) "${chat.botLabel} · $relativeTime" else chat.botLabel
    val projectTag = if (showProjectTag) shareProjectTagText(chat.projectName) else null
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 8.dp)
            .testTag("share-chat-${chat.sessionId}"),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            when (mark) {
                ChatRowMark.FACE -> BotMark(
                    bot = bot,
                    size = 16.dp,
                    modifier = Modifier.testTag("share-chat-face-${chat.sessionId}"),
                    status = status,
                )
                ChatRowMark.CALENDAR -> Icon(
                    imageVector = Icons.Filled.DateRange,
                    contentDescription = null,
                    tint = colors.muted,
                    modifier = Modifier
                        .size(16.dp)
                        .testTag("share-chat-calendar-${chat.sessionId}"),
                )
                ChatRowMark.MAIL -> Icon(
                    imageVector = Icons.Filled.Email,
                    contentDescription = null,
                    tint = colors.muted,
                    modifier = Modifier
                        .size(16.dp)
                        .testTag("share-chat-mail-${chat.sessionId}"),
                )
                ChatRowMark.PLAIN -> Unit
            }
            Text(
                text = chat.title,
                style = MaterialTheme.typography.bodyLarge,
                color = colors.text,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (projectTag != null) {
                Surface(
                    shape = RoundedCornerShape(6.dp),
                    color = if (chat.projectMatched) colors.accentSoft else colors.surfaceAlt,
                    modifier = Modifier.testTag("share-chat-project-tag-${chat.sessionId}"),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_sidebar_folder),
                            contentDescription = null,
                            tint = if (chat.projectMatched) colors.accent else colors.muted,
                            modifier = Modifier.size(11.dp),
                        )
                        Text(
                            text = projectTag,
                            style = MaterialTheme.typography.labelSmall,
                            color = if (chat.projectMatched) colors.accent else colors.muted,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

private fun syntheticDefaultBot(): RosterBot = RosterBot(
    gatewayId = "",
    gatewayName = "",
    profile = ProfileSummary(
        name = "default",
        displayName = "Hermes",
        isDefault = true,
        model = null,
        provider = null,
    ),
)
