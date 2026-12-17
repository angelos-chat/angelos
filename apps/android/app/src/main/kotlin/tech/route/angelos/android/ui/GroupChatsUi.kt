package tech.route.angelos.android.ui

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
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
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GroupAttachment
import tech.route.angelos.android.core.GroupEvent
import tech.route.angelos.android.core.GroupEventRole
import tech.route.angelos.android.core.GroupMember
import tech.route.angelos.android.core.GroupPause
import tech.route.angelos.android.core.GroupPendingAction
import tech.route.angelos.android.core.groupPauses
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ChatAttachmentChip
import tech.route.angelos.android.model.ChatAttachmentDraft
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.GroupChats
import tech.route.angelos.android.model.GroupFile
import tech.route.angelos.android.model.GroupRoomListing
import tech.route.angelos.android.model.GroupRoomRef
import tech.route.angelos.android.model.GroupRoomScreen
import tech.route.angelos.android.model.GroupsState
import tech.route.angelos.android.model.botDisplayName
import tech.route.angelos.android.model.id
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/*
 * Group chats the gateway runs (`GroupViews.swift`; desktop `canonical-group-*.tsx`): the Bots
 * destination's "Group Chats" section, the room in place of the roster, its details (a side pane
 * on wide windows, a sheet on phones) and the New Group Chat dialog. Everything here reads
 * `chat.groups` (`GroupChats.kt`).
 */

/** `MAX_ROOM_NOTES_BYTES`. */
private const val MAX_ROOM_NOTES_BYTES = 4096
private const val MAX_PURPOSE_CHARS = 500
private const val MAX_FILES_PER_PICK = 8

// MARK: - The section

/** The rooms on the listed, connected gateways, newest change first, and New Group Chat. */
internal fun LazyListScope.groupChatsSection(
    chat: ChatController,
    listings: List<GroupRoomListing>,
    hosts: List<GatewayConfig>,
    groups: GroupsState,
    showGatewayNames: Boolean,
) {
    if (hosts.isEmpty() && listings.isEmpty()) return
    item(key = "group-chats-header") {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Group Chats",
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.weight(1f),
            )
            TextButton(
                onClick = chat.groups::requestNewGroupChat,
                enabled = hosts.isNotEmpty() && chat.opensSheetsNow,
                modifier = Modifier.testTag("group-new-button"),
            ) {
                Icon(Icons.Filled.Add, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(4.dp))
                Text("New Group Chat")
            }
        }
    }
    items(listings, key = { "group-row-${it.id}" }) { listing ->
        GroupRoomRow(chat, listing, groups.screens[listing.ref] ?: GroupRoomScreen(), groups.open == listing.ref, showGatewayNames)
    }
    item(key = "group-chats-divider") { HorizontalDivider(Modifier.padding(vertical = 6.dp)) }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun GroupRoomRow(
    chat: ChatController,
    listing: GroupRoomListing,
    screen: GroupRoomScreen,
    isOpen: Boolean,
    showGatewayName: Boolean,
) {
    var menu by remember { mutableStateOf(false) }
    var confirmDisband by remember { mutableStateOf(false) }
    var disbandError by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val age = remember(listing.room.updatedAt) { relativeTime(listing.room.updatedAt)?.toString() }
    val subtitle = listOfNotNull("${listing.room.members.size} bots", age, listing.gatewayName.takeIf { showGatewayName })
        .joinToString(" · ")
    Box {
        Surface(
            color = if (isOpen) MaterialTheme.colorScheme.secondaryContainer else MaterialTheme.colorScheme.surfaceContainerLow,
            shape = MaterialTheme.shapes.medium,
            modifier = Modifier
                .fillMaxWidth()
                .combinedClickable(onClick = { chat.groups.launchOpenRoom(listing.ref) }, onLongClick = { menu = true })
                .testTag("group-row-${listing.ref.roomId}"),
        ) {
            Row(
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                InitialsAvatar(listing.room.name, own = false)
                Column(Modifier.weight(1f)) {
                    Text(listing.room.name, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(
                        subtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
                when {
                    screen.working -> BusyRing(size = 16.dp)
                    screen.driver?.pendingActions?.isNotEmpty() == true -> Icon(
                        Icons.Filled.Info,
                        contentDescription = "Needs you",
                        tint = MaterialTheme.colorScheme.tertiary,
                    )
                }
            }
        }
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            DropdownMenuItem(text = { Text("Open") }, onClick = {
                menu = false
                chat.groups.launchOpenRoom(listing.ref)
            })
            HorizontalDivider()
            DropdownMenuItem(text = { Text("Disband…", color = MaterialTheme.colorScheme.error) }, onClick = {
                menu = false
                confirmDisband = true
            })
        }
    }
    if (confirmDisband) {
        DisbandDialog(listing.room.name, onDismiss = { confirmDisband = false }) {
            confirmDisband = false
            scope.launch { disbandError = chat.groups.disband(listing.ref) }
        }
    }
    disbandError?.let { DisbandFailedDialog(it) { disbandError = null } }
}

@Composable
private fun DisbandDialog(name: String, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Disband “$name”?") },
        text = { Text("Its bots stop and the group chat ends for everyone. Its history stays on the gateway.") },
        confirmButton = {
            TextButton(onClick = onConfirm, modifier = Modifier.testTag("group-disband-confirm")) {
                Text("Disband", color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun DisbandFailedDialog(message: String, onDismiss: () -> Unit) {
    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Could not disband") },
        text = { Text(message) },
        confirmButton = { TextButton(onClick = onDismiss) { Text("OK") } },
    )
}

@Composable
private fun InitialsAvatar(name: String, own: Boolean) {
    val initials = name.split(' ', '-', '_').filter { it.isNotEmpty() }.take(2).joinToString("") { it.take(1).uppercase() }
    Box(
        modifier = Modifier
            .size(32.dp)
            .background(if (own) MaterialTheme.colorScheme.surfaceVariant else MaterialTheme.colorScheme.primaryContainer, CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            if (own) "You".take(1) else initials.ifEmpty { "?" },
            style = MaterialTheme.typography.labelMedium,
            color = if (own) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onPrimaryContainer,
        )
    }
}

// MARK: - The room

/** An open room: header, the log as a chat, what waits on you, and the composer; Back closes it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun GroupRoomView(chat: ChatController, ref: GroupRoomRef, modifier: Modifier = Modifier) {
    BindSafFileSaver(chat)
    // Attachments open with an app the user picks, or are shared, as a chat's files are.
    BindFileSharer(chat)
    UnopenableFileDialog(chat)
    OpenLinkDialog(chat.trustedLinks, chat::postNotice)
    VideoPlayerOverlay(chat)
    val groups by chat.groups.state.collectAsStateWithLifecycle()
    val screen = groups.screens[ref] ?: GroupRoomScreen()
    BackHandler(onBack = chat.groups::closeRoom)
    BoxWithConstraints(modifier.fillMaxSize().testTag("group-room")) {
        val wide = maxWidth >= 720.dp
        Row(Modifier.fillMaxSize()) {
            Column(Modifier.weight(1f).fillMaxHeight()) {
                GroupRoomHeader(chat, ref, screen)
                HorizontalDivider()
                GroupRoomNotices(chat, ref, screen)
                GroupTimeline(chat, screen, Modifier.weight(1f))
                GroupComposer(chat, ref, screen)
            }
            if (wide && screen.detailsOpen) {
                VerticalDivider()
                GroupDetails(chat, ref, screen, Modifier.width(300.dp).fillMaxHeight())
            }
        }
        if (!wide && screen.detailsOpen) {
            ModalBottomSheet(onDismissRequest = { chat.groups.toggleDetails(ref) }, scrimColor = AngelosTheme.colors.scrim) {
                GroupDetails(chat, ref, screen, Modifier.fillMaxWidth().heightIn(max = 560.dp))
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GroupRoomHeader(chat: ChatController, ref: GroupRoomRef, screen: GroupRoomScreen) {
    var menu by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf<String?>(null) }
    var confirmDisband by remember { mutableStateOf(false) }
    var disbandError by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val name = chat.groups.name(ref)
    Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(onClick = chat.groups::closeRoom, modifier = Modifier.testTag("group-room-back")) {
            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back to bots")
        }
        Column(Modifier.weight(1f)) {
            Text(name, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val lead = screen.state?.context?.leadMemberId
            FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (member in screen.members) {
                    Text(
                        GroupChats.memberName(member) + if (member.memberId == lead) " (lead)" else "",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        if (screen.working || screen.busy || screen.stopping) {
            OutlinedButton(
                onClick = { chat.groups.launchStop() },
                enabled = !screen.stopping && screen.driver != null,
                modifier = Modifier.testTag("group-stop"),
            ) {
                Text(if (screen.stopping) "Stopping…" else "Stop")
            }
        }
        IconButton(onClick = { chat.groups.toggleDetails(ref) }, modifier = Modifier.testTag("group-details-toggle")) {
            Icon(Icons.Filled.Info, contentDescription = "Members and room settings")
        }
        Box {
            IconButton(onClick = { menu = true }) { Icon(Icons.Filled.MoreVert, contentDescription = "More") }
            DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                DropdownMenuItem(text = { Text("Rename…") }, onClick = {
                    menu = false
                    renaming = name
                })
                DropdownMenuItem(text = { Text("Refresh") }, onClick = {
                    menu = false
                    chat.groups.launchReadRoom(ref)
                })
                HorizontalDivider()
                DropdownMenuItem(text = { Text("Disband…", color = MaterialTheme.colorScheme.error) }, onClick = {
                    menu = false
                    confirmDisband = true
                })
            }
        }
    }
    renaming?.let { draft ->
        AngelosAlertDialog(
            onDismissRequest = { renaming = null },
            title = { Text("Rename group chat") },
            text = { OutlinedTextField(value = draft, onValueChange = { renaming = it }, singleLine = true, label = { Text("Name") }) },
            confirmButton = {
                TextButton(enabled = draft.isNotBlank(), onClick = {
                    renaming = null
                    scope.launch { chat.groups.rename(draft) }
                }) { Text("Rename") }
            },
            dismissButton = { TextButton(onClick = { renaming = null }) { Text("Cancel") } },
        )
    }
    if (confirmDisband) {
        DisbandDialog(name, onDismiss = { confirmDisband = false }) {
            confirmDisband = false
            scope.launch { disbandError = chat.groups.disband(ref) }
        }
    }
    disbandError?.let { DisbandFailedDialog(it) { disbandError = null } }
}

@Composable
private fun GroupRoomNotices(chat: ChatController, ref: GroupRoomRef, screen: GroupRoomScreen) {
    Column(Modifier.padding(horizontal = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        screen.readError?.let { error ->
            Notice(error, MaterialTheme.colorScheme.tertiaryContainer) {
                TextButton(onClick = { chat.groups.launchReadRoom(ref) }) { Text("Refresh") }
            }
        }
        if (screen.state != null && screen.driver == null) {
            Notice(
                "This group chat is not available. Update or reconnect the gateway that runs it.",
                MaterialTheme.colorScheme.tertiaryContainer,
            )
        }
        screen.error?.let { Notice(it, MaterialTheme.colorScheme.errorContainer) }
        if (screen.stopNotice) {
            Notice(
                "Stop requested. Turns waiting to be confirmed stay visible; use Retry or Discard where offered.",
                MaterialTheme.colorScheme.secondaryContainer,
            )
        }
    }
}

@Composable
private fun Notice(text: String, color: androidx.compose.ui.graphics.Color, action: @Composable () -> Unit = {}) {
    Surface(color = color, shape = MaterialTheme.shapes.small, modifier = Modifier.fillMaxWidth().padding(top = 6.dp)) {
        Row(Modifier.padding(horizontal = 10.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(text, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
            action()
        }
    }
}

/** The log as a chat thread, anchored to the composer, then the typing lines and the cards that wait on you. */
@Composable
private fun GroupTimeline(chat: ChatController, screen: GroupRoomScreen, modifier: Modifier) {
    val visible = screen.events.filter { it.role != GroupEventRole.HIDDEN }
    val pauses = remember(screen.events, screen.driver?.maxContinues) {
        groupPauses(screen.events, (screen.driver?.maxContinues ?: 0L).coerceAtLeast(0L).toUInt()).associateBy { it.seq }
    }
    val working = screen.driver?.memberActivity.orEmpty().filter { it.status == "running" || it.status == "queued" }
    val actions = screen.driver?.pendingActions.orEmpty()
    val list = rememberLazyListState()
    val count = visible.size + working.size + actions.size
    LaunchedEffect(count) { if (count > 0) list.animateScrollToItem(count - 1) }
    LazyColumn(
        state = list,
        modifier = modifier.fillMaxWidth().testTag("group-timeline"),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (visible.isEmpty() && screen.state == null && screen.readError == null) {
            item(key = "loading") { ThreadSkeleton(contentPadding = PaddingValues(0.dp)) }
        }
        if (visible.isEmpty() && screen.state != null) {
            item(key = "empty") {
                Text(
                    "No messages yet. @mention a bot to give it the turn, or write to everyone.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 40.dp),
                )
            }
        }
        items(visible, key = { "event-${it.seq}" }) { event -> GroupEventRow(chat, event, screen, pauses[event.seq]) }
        items(working, key = { "working-${it.memberId}" }) { activity ->
            val name = screen.member(activity.memberId)?.let(GroupChats::memberName) ?: activity.memberId
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                BusyRing(size = 12.dp)
                Text(
                    activity.tool?.let { "$name is working ($it)…" } ?: "$name is working…",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        items(actions, key = { "action-${it.taskId}" }) { GroupPendingCard(chat, it, screen) }
    }
}

@Composable
private fun GroupEventRow(chat: ChatController, event: GroupEvent, screen: GroupRoomScreen, pause: GroupPause?) {
    val names = event.memberIds.mapNotNull { id -> screen.member(id)?.let(GroupChats::memberName) }
    when (event.role) {
        GroupEventRole.MESSAGE -> GroupMessage(chat, event, screen)
        GroupEventRole.NOTICE -> {
            val title = when (event.kind) {
                "turn.failed" -> "Turn failed"
                "turn.cancelled" -> "Turn cancelled"
                "turn.deferred" -> "Turn deferred"
                "member.unavailable" -> "Member unavailable"
                "room.stop_requested" -> "Stop requested"
                "room.disbanded" -> "Group disbanded"
                "authority.lost" -> "Group ownership changed"
                else -> event.kind
            }
            val who = screen.member(event.memberId)?.let(GroupChats::memberName)
            val detail = if (event.reason == "member_unavailable") "the bot did not answer in time" else event.reason
            EventLine(listOfNotNull(who, title + (detail?.let { ": $it" } ?: "")).joinToString(" · "))
        }
        GroupEventRole.PAUSED -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            EventLine("Group work limit reached" + (pause?.takeIf { it.count > 0u }?.let { " after ${it.count} messages" } ?: ""))
            val discussion = event.discussionEventId
            if (pause?.actionable == true && discussion != null) {
                Row(Modifier.padding(start = 40.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = { chat.groups.launchContinue(discussion) }, enabled = !screen.busy) { Text("Continue") }
                    TextButton(onClick = { chat.groups.launchStop() }, enabled = !screen.stopping) { Text("Stop") }
                }
            }
        }
        GroupEventRole.ASSIGNED, GroupEventRole.ROUTED -> EventLine(
            if (names.isEmpty()) {
                if (event.role == GroupEventRole.ASSIGNED) "The lead assigned the turn" else "The room picked who answers"
            } else {
                "Assigned to ${names.joinToString(", ")}"
            },
        )
        GroupEventRole.CONTINUED -> EventLine("Continued")
        GroupEventRole.HIDDEN -> Unit
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun GroupMessage(chat: ChatController, event: GroupEvent, screen: GroupRoomScreen) {
    val member = screen.member(event.memberId)
    val author = when {
        event.own -> "You"
        member != null && event.actorKind == "member" -> event.actorDisplayName ?: GroupChats.memberName(member)
        else -> event.actorDisplayName ?: member?.let(GroupChats::memberName) ?: event.actorId
    }
    val context = LocalContext.current
    val time = remember(event.createdAt) { messageTime(context, event.createdAt) }
    val downloads = chat.groups.state.value.open?.gatewayId?.let { chat.groups.supports(it, "groups.attachment.download") } ?: true
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth().testTag("group-event-${event.seq}")) {
        InitialsAvatar(author, own = event.own)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(author, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
                if (event.scheduled) Text("Scheduled", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.secondary)
                time?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                Spacer(Modifier.weight(1f))
                if (!event.own) {
                    TextButton(onClick = { chat.groups.replyTo(event) }, modifier = Modifier.testTag("group-reply-${event.seq}")) {
                        Text("Reply", style = MaterialTheme.typography.labelSmall)
                    }
                }
            }
            if (event.text.isNotEmpty()) SelectionContainer { Text(event.text, style = MaterialTheme.typography.bodyMedium) }
            for (attachment in event.attachments) {
                GroupAttachmentRow(chat, attachment, event, downloads)
            }
        }
    }
}

/**
 * An attachment, as a chat's file: a tap downloads it to the device with a ring around its icon
 * (a second tap cancels) and opens it with an app; once on the device it opens at once. Save still
 * copies it where the user picks.
 */
@Composable
private fun GroupAttachmentRow(chat: ChatController, attachment: GroupAttachment, event: GroupEvent, downloads: Boolean) {
    val files = chat.messageFiles
    val key = remember(attachment, event) { chat.groups.attachmentKey(attachment, event) }.orEmpty()
    LaunchedEffect(key) { chat.groups.findAttachment(attachment, event) }
    val transfer by remember(key) { files.transfers.map { it[key] }.distinctUntilChanged() }
        .collectAsStateWithLifecycle(files.transfers.value[key])
    val local by remember(key) { files.downloaded.map { it[key] }.distinctUntilChanged() }
        .collectAsStateWithLifecycle(files.downloaded.value[key])
    val label = when {
        transfer != null -> stringResource(R.string.chat_file_cancel_download, attachment.name)
        local != null -> stringResource(R.string.chat_file_open, attachment.name)
        else -> stringResource(R.string.chat_file_download, attachment.name)
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        OutlinedButton(
            onClick = { chat.groups.launchOpenAttachment(attachment, event) },
            enabled = downloads || local != null || transfer != null,
            modifier = Modifier.testTag("group-attachment"),
        ) {
            FileTile(
                painterResource(
                    when {
                        transfer != null -> R.drawable.ic_chat_stop
                        local != null -> R.drawable.ic_chat_open
                        else -> R.drawable.ic_chat_save
                    },
                ),
                progress = transfer,
            )
            Text(label, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(start = 10.dp))
        }
        TextButton(onClick = { chat.groups.launchSaveAttachment(attachment, event) }, enabled = downloads) {
            Text(stringResource(R.string.chat_file_save_action), style = MaterialTheme.typography.labelMedium)
        }
    }
}

@Composable
private fun EventLine(text: String) {
    SelectionContainer {
        Text(
            text,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(start = 40.dp),
        )
    }
}

/** An approval, or a turn to Retry or Discard (`CanonicalPendingCard`). */
@Composable
private fun GroupPendingCard(chat: ChatController, action: GroupPendingAction, screen: GroupRoomScreen) {
    var confirmDiscard by remember { mutableStateOf(false) }
    val name = screen.member(action.memberId)?.let(GroupChats::memberName) ?: action.memberId
    Surface(
        shape = MaterialTheme.shapes.medium,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.tertiary),
        modifier = Modifier.fillMaxWidth().testTag("group-action-${action.taskId}"),
    ) {
        Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            when (action.kind) {
                "approval" -> {
                    Text("$name wants to run:", style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                    action.command?.let {
                        SelectionContainer {
                            Surface(color = MaterialTheme.colorScheme.surfaceVariant, shape = MaterialTheme.shapes.small) {
                                Text(it, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall, modifier = Modifier.fillMaxWidth().padding(6.dp))
                            }
                        }
                    }
                    action.description?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        if ("once" in action.choices && action.reviewable) {
                            Button(onClick = { chat.groups.launchAct(action, "once") }, enabled = !screen.busy) { Text("Allow Once") }
                        }
                        if ("deny" in action.choices) {
                            OutlinedButton(onClick = { chat.groups.launchAct(action, "deny") }, enabled = !screen.busy) { Text("Deny") }
                        }
                        if (!action.reviewable && action.command == null) {
                            Text("Action details are unavailable. Refresh before allowing this.", style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                            TextButton(onClick = { chat.groups.state.value.open?.let(chat.groups::launchReadRoom) }) { Text("Refresh") }
                        }
                    }
                }
                "retry" -> {
                    Text("$name’s turn did not finish.", style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                    OutlinedButton(onClick = { chat.groups.launchAct(action) }, enabled = !screen.busy) { Text("Retry") }
                }
                "discard" -> {
                    Text("$name’s turn may not have finished.", style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                    OutlinedButton(onClick = { confirmDiscard = true }, enabled = !screen.busy) { Text("Discard Turn…") }
                }
                else -> Text("$name is waiting (${action.kind}).", style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
    if (confirmDiscard) {
        AngelosAlertDialog(
            onDismissRequest = { confirmDiscard = false },
            title = { Text("Discard $name’s turn?") },
            text = { Text("It may already have done things. Discarding does not undo them.") },
            confirmButton = {
                TextButton(onClick = {
                    confirmDiscard = false
                    chat.groups.launchAct(action)
                }) { Text("Discard", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirmDiscard = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun GroupComposer(chat: ChatController, ref: GroupRoomRef, screen: GroupRoomScreen) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isEmpty()) return@rememberLauncherForActivityResult
        scope.launch {
            val files = withContext(Dispatchers.IO) {
                uris.take(MAX_FILES_PER_PICK).mapNotNull { uri -> readPicked(context, uri) }
            }
            chat.groups.attach(files)
        }
    }
    GroupComposerBar(
        screen = screen,
        uploads = chat.groups.supports(ref.gatewayId, "groups.attachment.upload"),
        onDraftChange = chat.groups::setDraft,
        onSend = { chat.groups.launchSend() },
        onAttach = { picker.launch(arrayOf("*/*")) },
        onRemoveAttachment = chat.groups::removeAttachment,
        onCancelReply = chat.groups::cancelReply,
    )
}

/**
 * The room's composer: the one-to-one chat's (Build 6 `ChatComposerBox`), with the room's own
 * rules. The reply it continues sits above it; files picked for the next message are its tiles;
 * Send reads Retry while the room's last send is unconfirmed, and typing waits until it is. Stop
 * stays in the room's header, where it covers the room's work and a send in flight.
 */
@Composable
internal fun GroupComposerBar(
    screen: GroupRoomScreen,
    uploads: Boolean,
    onDraftChange: (String) -> Unit,
    onSend: () -> Unit,
    onAttach: () -> Unit,
    onRemoveAttachment: (String) -> Unit,
    onCancelReply: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().testTag("group-composer-bar")) {
        screen.reply?.let { reply ->
            Row(
                Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text("Replying to ${reply.name}", style = MaterialTheme.typography.labelMedium)
                Text(reply.quote, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                IconButton(onClick = onCancelReply) { Icon(Icons.Filled.Close, contentDescription = "Cancel Reply") }
            }
        }
        val notes = listOfNotNull(
            "An unconfirmed send was restored. Retry it before sending another message.".takeIf { screen.restoredPending },
            screen.sendHint,
        )
        for (note in notes) {
            Text(
                note, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 20.dp, vertical = 2.dp),
            )
        }
        val actions = ComposerActions(
            canSend = screen.canSend,
            showSend = true,
            send = when {
                screen.pending != null -> ComposerActions.SendKind.Retry
                screen.busy -> ComposerActions.SendKind.Sending
                else -> ComposerActions.SendKind.Send
            },
            showStop = false,
            showCancelUpload = false,
            cancelEnabled = false,
            attachEnabled = !screen.composerLocked && !screen.uploading && uploads,
            attachmentsEditable = !screen.composerLocked,
        )
        ChatComposerBox(
            draft = screen.draft,
            onDraftChange = onDraftChange,
            actions = actions,
            onSend = onSend,
            onStop = {},
            onCancelUpload = {},
            placeholder = "Message the group — @mention to assign",
            fieldTag = "group-composer",
            enabled = !screen.composerLocked,
            attachButton = {
                if (screen.uploading) {
                    Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
                        BusyRing(size = 18.dp)
                    }
                } else {
                    IconButton(onClick = onAttach, enabled = actions.attachEnabled) {
                        Icon(Icons.Filled.Add, contentDescription = if (uploads) "Attach files" else "This gateway does not take files in group chats")
                    }
                }
            },
            attachments = {
                // Uploaded already: the gateway holds them, so each tile is a name card (no local thumbnail).
                val tiles = ChatAttachmentDraft(
                    screen.attachments.map {
                        ChatAttachmentChip(
                            it.attachmentId, it.name, ChatAttachmentChip.Stage.Uploaded,
                            bytes = it.size?.toLong() ?: 0,
                        )
                    },
                )
                ChatAttachmentTiles(
                    draft = tiles,
                    editable = actions.attachmentsEditable,
                    connected = true,
                    chooseAgain = false,
                    onRemove = onRemoveAttachment,
                    onRetry = null,
                )
            },
        )
    }
}

/** A picked document's name, bytes and type, or null when it cannot be read. */
private fun readPicked(context: android.content.Context, uri: Uri): GroupFile? = runCatching {
    val resolver = context.contentResolver
    val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) cursor.getString(0) else null
    } ?: uri.lastPathSegment ?: "file"
    val data = resolver.openInputStream(uri)?.use { it.readBytes() } ?: return null
    GroupFile(name, data, resolver.getType(uri))
}.getOrNull()

// MARK: - Details

/**
 * Members (and whether each peer has joined) and the room's settings
 * (`canonical-group-details.tsx`, `canonical-group-room-settings.tsx`).
 */
@Composable
private fun GroupDetails(chat: ChatController, ref: GroupRoomRef, screen: GroupRoomScreen, modifier: Modifier) {
    val context = screen.state?.context
    val loadedFor = "${ref.id}:${context?.purpose}:${context?.notes}:${context?.routing}:${context?.leadMemberId}"
    var purpose by rememberSaveable(loadedFor) { mutableStateOf(context?.purpose.orEmpty()) }
    var notes by rememberSaveable(loadedFor) { mutableStateOf(context?.notes.orEmpty()) }
    var routing by rememberSaveable(loadedFor) {
        val lead = context?.leadMemberId
        mutableStateOf(if (context?.routing == "lead" && lead != null) "lead:$lead" else context?.routing ?: "everyone")
    }
    var saved by remember(loadedFor) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val noteBytes = notes.trim().toByteArray(Charsets.UTF_8).size
    Column(
        modifier.verticalScroll(rememberScrollState()).padding(14.dp).testTag("group-details"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Members", style = MaterialTheme.typography.titleSmall)
        for (member in screen.members) GroupMemberRow(chat, member, screen)
        HorizontalDivider()
        Text("Room Settings", style = MaterialTheme.typography.titleSmall)
        OutlinedTextField(
            value = purpose,
            onValueChange = {
                purpose = it
                saved = false
            },
            label = { Text("Purpose") },
            placeholder = { Text("What this group is for") },
            supportingText = { Text("${purpose.length}/$MAX_PURPOSE_CHARS") },
            isError = purpose.length > MAX_PURPOSE_CHARS,
            maxLines = 3,
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = notes,
            onValueChange = {
                notes = it
                saved = false
            },
            label = { Text("Shared notes") },
            supportingText = { Text("$noteBytes/$MAX_ROOM_NOTES_BYTES bytes") },
            isError = noteBytes > MAX_ROOM_NOTES_BYTES,
            minLines = 3,
            modifier = Modifier.fillMaxWidth(),
        )
        Text("Who answers", style = MaterialTheme.typography.labelMedium)
        val options = buildList {
            add("everyone" to "Everyone")
            if (screen.driver?.routingModes?.contains("auto") == true) add("auto" to "Auto (the room picks)")
            for (member in screen.members) add("lead:${member.memberId}" to "Lead: ${GroupChats.memberName(member)}")
        }
        for ((tag, label) in options) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                androidx.compose.material3.RadioButton(selected = routing == tag, onClick = {
                    routing = tag
                    saved = false
                })
                Text(label, style = MaterialTheme.typography.bodyMedium)
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                enabled = !screen.busy && purpose.length <= MAX_PURPOSE_CHARS && noteBytes <= MAX_ROOM_NOTES_BYTES,
                onClick = {
                    val lead = routing.removePrefix("lead:").takeIf { routing.startsWith("lead:") }
                    scope.launch { saved = chat.groups.saveContext(purpose, notes, if (lead == null) routing else "lead", lead) }
                },
            ) { Text("Save") }
            if (saved) Text("Saved", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        SelectionContainer {
            Text("Scheduled jobs can post here as room:${ref.roomId}.", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** A member, and for a peer on another gateway whether it has joined, with Retry when it has not. */
@Composable
private fun GroupMemberRow(chat: ChatController, member: GroupMember, screen: GroupRoomScreen) {
    val peer = screen.state?.peers?.firstOrNull { it.memberId == member.memberId }
    Column(Modifier.testTag("group-member-${member.memberId}"), verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            InitialsAvatar(GroupChats.memberName(member), own = false)
            Column(Modifier.weight(1f)) {
                Text(GroupChats.memberName(member), style = MaterialTheme.typography.bodyMedium, maxLines = 1)
                Text(
                    "@${member.handle}" + if (member.peer != null) " · another computer" else "",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
            if (peer != null) {
                Text(
                    GroupChats.peerStatus(peer.status),
                    style = MaterialTheme.typography.labelSmall,
                    color = if (peer.status == "ready") MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.tertiary,
                )
            }
        }
        screen.unjoined[member.memberId]?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (peer != null && peer.status != "ready") {
            val joining = member.memberId in screen.rejoining
            OutlinedButton(onClick = { chat.groups.launchRejoinPeer(member.memberId) }, enabled = !joining) {
                Text(if (joining) "Joining…" else "Retry")
            }
        }
    }
}

// MARK: - New Group Chat

/** Pick a host, two to six bots (another gateway's too when the host seats peers) and a name. */
@Composable
internal fun GroupCreateDialog(chat: ChatController, hosts: List<GatewayConfig>) {
    val groups by chat.groups.state.collectAsStateWithLifecycle()
    val bots by chat.bots.collectAsStateWithLifecycle()
    var hostId by rememberSaveable { mutableStateOf("") }
    LaunchedEffect(hosts) {
        if (hostId.isEmpty() || hosts.none { it.id == hostId }) {
            hostId = hosts.firstOrNull { it.isActive }?.id ?: hosts.firstOrNull()?.id.orEmpty()
        }
    }
    var picked by rememberSaveable(hostId) { mutableStateOf(listOf<String>()) }
    var name by rememberSaveable { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val candidates = remember(groups, bots, hostId) { if (hostId.isEmpty()) emptyList() else chat.groups.candidates(hostId) }
    val chosen = candidates.filter { it.id in picked }
    AngelosAlertDialog(
        onDismissRequest = chat.groups::dismissNewGroupChat,
        modifier = Modifier.testTag("group-create-dialog"),
        title = { Text("New Group Chat") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (hosts.size > 1) {
                    Text("Runs on", style = MaterialTheme.typography.labelMedium)
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        for (host in hosts) {
                            FilterChip(selected = host.id == hostId, onClick = { hostId = host.id }, label = { Text(host.name) })
                        }
                    }
                }
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    singleLine = true,
                    label = { Text("Name") },
                    placeholder = { Text(if (chosen.isEmpty()) "Group name" else chat.groups.defaultName(chosen, hostId)) },
                    modifier = Modifier.fillMaxWidth(),
                )
                Text("Pick two to six bots", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                LazyColumn(Modifier.heightIn(max = 280.dp)) {
                    items(candidates, key = { it.id }) { bot ->
                        val on = bot.id in picked
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.fillMaxWidth().testTag("group-pick-${bot.id}"),
                        ) {
                            Checkbox(checked = on, onCheckedChange = { checked ->
                                picked = if (checked) (if (picked.size < 6) picked + bot.id else picked) else picked - bot.id
                            })
                            Text(chat.botDisplayName(bot), modifier = Modifier.weight(1f))
                            if (bot.gatewayId != hostId) {
                                Text("from ${bot.gatewayName}", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }
                }
                if (candidates.isEmpty()) {
                    Text("No bots here can join a group chat.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                error?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            TextButton(
                enabled = hosts.any { it.id == hostId } && chosen.size in 2..6 && !groups.createBusy,
                onClick = { scope.launch { error = chat.groups.create(hostId, name, chosen) } },
                modifier = Modifier.testTag("group-create-confirm"),
            ) { Text(if (groups.createBusy) "Creating…" else "Create") }
        },
        dismissButton = { TextButton(onClick = chat.groups::dismissNewGroupChat) { Text("Cancel") } },
    )
}
